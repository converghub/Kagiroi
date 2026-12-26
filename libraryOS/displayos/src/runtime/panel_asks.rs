//! The requests of programs started with `run --panels`: how a panel is
//! made and what it can show, a panel to be shown for a try, and what the
//! person said of it (`ui::shell::requests`).
//!
//! They come over the socket of `run`, where the program connects by itself
//! with `kagiroi-panel` (`panel_tool.py`). Who is at the other end is what
//! the Kernel says of the connection (its process), and the runner of a
//! program that was allowed to ask then says whether that process is its
//! program or one that program started, and whether the program still runs.
//! The runner is already the one that says how the program ended; it is
//! asked nothing about what a process may do, and its word reaches no
//! further than its own program. So neither a program run without
//! `--panels`, nor a service, nor a child left behind can ask.
//!
//! The answers are given outside `run_job`'s lock, a few connections at a
//! time and a bounded part of each a step.

use super::panel_ask_core::{Heard, Talk, Went};
use super::run_job::hang_up;
use crate::ui::shell::{
    self, SHELL_ASK_TEXT_MAX, SHELL_PROGRAM_MODULE_MAX, ShellAskDeskV1, ShellAskedV1, ShellAskerV1,
    ShellAsksV1, ShellConfigV1, ShellPanelKindV1, ShellTriedWatchV1, ShellTryV1,
};
use crate::util::sync::Mutex;
use alloc::string::String;
use alloc::vec::Vec;
use kagiroi_compat_rt::unix_socket;
use libos_common::Error;

/// The tool a program asks with. It comes from the desktop, so that both
/// speak the same way whatever the system image holds.
pub(super) const TOOL: &str = include_str!("panel_tool.py");

const SLOTS: usize = crate::ui::terminal::MAX_SESSIONS;
/// Requests followed at once, and the least time between two taken up.
const TALKS: usize = 4;
const MEET_EVERY_MS: u64 = 100;
/// A request that is not over by then is ended.
const TALK_MS: u64 = 5_000;
/// How long the program has to take its answer.
const TAKE_MS: u64 = 1_000;
/// Read of one request in one step.
const STEP_BYTES: usize = 16 * 1024;

const STRANGER: &str = "頼めるのは、人が端末で run --panels を付けて始めた、\
     いま動いているプログラムだけです";

struct Ask {
    fd: i32,
    pid: u32,
    since_ms: u64,
    /// The terminals whose runner is still to be asked about it, and those
    /// whose runner has not answered.
    unasked: u32,
    unsaid: u32,
    /// The terminal its program runs in, and which run of it.
    of: Option<(usize, u32)>,
    talk: Talk,
}

struct State {
    runs: u32,
    allowed: [Option<ShellAsksV1>; SLOTS],
    asks: heapless::Vec<Ask, TALKS>,
    met_ms: u64,
    /// The composition last looked at.
    generation: u64,
    watch: ShellTriedWatchV1,
}

static STATE: Mutex<State> = Mutex::new(State {
    runs: 0,
    allowed: [const { None }; SLOTS],
    asks: heapless::Vec::new(),
    met_ms: 0,
    generation: 0,
    watch: ShellTriedWatchV1::EMPTY,
});

/// A program starts in terminal `slot`. It may ask until it ends when the
/// person said so; `name` is what they call it then.
pub(super) fn begin(slot: usize, name: Option<&str>) {
    let mut state = STATE.lock();
    state.runs = state.runs.wrapping_add(1);
    let run = state.runs;
    if let Some(allowed) = state.allowed.get_mut(slot) {
        *allowed = name.map(|name| ShellAsksV1::new(name, run));
    }
}

/// The program of terminal `slot` ended or is being stopped.
pub(super) fn end(slot: usize) {
    if let Some(allowed) = STATE.lock().allowed.get_mut(slot) {
        *allowed = None;
    }
}

/// The person wants what `by` has on trial made better, and says how. Err
/// says why it does not hear that.
pub(crate) fn fix(by: ShellAskerV1, word: &str) -> Result<(), String> {
    let mut state = STATE.lock();
    let mut runs = state.allowed.iter_mut().flatten();
    let heard = runs
        .find(|asks| asks.run() == by.run)
        .is_some_and(|asks| asks.fix(word));
    heard.then_some(()).ok_or_else(|| {
        alloc::format!(
            "{} はもう終わっているので、伝えられません",
            by.name.as_str()
        )
    })
}

/// Whether some program may ask.
pub(super) fn any() -> bool {
    STATE.lock().allowed.iter().any(Option::is_some)
}

/// Whether a request is being answered.
pub(super) fn busy() -> bool {
    !STATE.lock().asks.is_empty()
}

/// Takes up the connection of a process nothing else is known of. False
/// when it is not: no program may ask, or there are too many at once.
pub(super) fn meets(fd: i32, pid: u32, now_ms: u64) -> bool {
    let mut state = STATE.lock();
    let mut may = 0;
    for (slot, allowed) in state.allowed.iter().enumerate() {
        may |= u32::from(allowed.is_some()) << slot;
    }
    if may == 0 || pid == 0 || now_ms.saturating_sub(state.met_ms) < MEET_EVERY_MS {
        return false;
    }
    let ask = Ask {
        fd,
        pid,
        since_ms: now_ms,
        unasked: may,
        unsaid: may,
        of: None,
        talk: Talk::new((SHELL_ASK_TEXT_MAX, SHELL_PROGRAM_MODULE_MAX)),
    };
    let taken = state.asks.push(ask).is_ok();
    if taken {
        state.met_ms = now_ms;
    }
    taken
}

/// A process the runner of terminal `slot` is to be asked about, once each.
pub(super) fn question(slot: usize) -> Option<u32> {
    let mut state = STATE.lock();
    let ask = state
        .asks
        .iter_mut()
        .find(|ask| ask.unasked >> slot & 1 == 1)?;
    ask.unasked &= !(1 << slot);
    Some(ask.pid)
}

/// What the runner of terminal `slot` said of process `pid`.
pub(super) fn said(slot: usize, pid: u32, own: bool) {
    let mut state = STATE.lock();
    let State { allowed, asks, .. } = &mut *state;
    let Some(run) = allowed.get(slot).and_then(Option::as_ref) else {
        return;
    };
    for ask in asks.iter_mut().filter(|ask| ask.pid == pid) {
        if ask.unsaid >> slot & 1 == 1 {
            ask.unsaid &= !(1 << slot);
            if own && ask.of.is_none() {
                ask.of = Some((slot, run.run()));
                ask.talk.go_on();
            }
        }
    }
}

/// Once per shell step, outside `run_job`'s lock.
pub(crate) fn step(now_ms: u64) {
    let mut state = STATE.lock();
    let State {
        allowed,
        asks,
        generation,
        watch,
        ..
    } = &mut *state;
    let generation_now = shell::shell_config_generation();
    if *generation != generation_now {
        *generation = generation_now;
        let cfg = shell::shell_config();
        for asks in allowed.iter_mut().flatten() {
            asks.follow(&cfg, now_ms);
        }
        // What the person kept is theirs from here on: its program is a
        // file like any other.
        if let Some(panel) = watch.follow(&cfg)
            && let Some(module) = shell::shell_program(panel.code)
        {
            crate::ui::shell_programs::put_back(panel.program.as_str(), &module);
        }
    }
    let mut at = 0;
    while at < asks.len() {
        if asks[at].step(allowed, now_ms) {
            at += 1;
        } else {
            hang_up(asks.swap_remove(at).fd);
        }
    }
}

impl Ask {
    /// Moves one request on. False when it is over.
    fn step(&mut self, allowed: &mut [Option<ShellAsksV1>; SLOTS], now_ms: u64) -> bool {
        let age = now_ms.saturating_sub(self.since_ms);
        if !self.talk.is_answered() {
            let run = self
                .of
                .and_then(|(slot, run)| allowed[slot].as_mut().filter(|asks| asks.run() == run));
            match run {
                Some(run) if age <= TALK_MS => self.hear(run, now_ms),
                Some(_) => self
                    .talk
                    .answer(Went::Wait, "時間内に頼みが届きませんでした"),
                // Nobody's, or its program ended meanwhile.
                None if self.of.is_some() || self.unsaid == 0 || age > TALK_MS => {
                    self.talk.answer(Went::Stranger, STRANGER);
                }
                None => {
                    // Runners that ended have nothing to say any more.
                    for (slot, allowed) in allowed.iter().enumerate() {
                        self.unsaid &= !(u32::from(allowed.is_none()) << slot);
                    }
                }
            }
            if self.talk.is_answered() {
                self.since_ms = now_ms;
            }
        }
        let fd = self.fd;
        let there = self.talk.flush(|bytes| match unix_socket::send(fd, bytes) {
            Err(Error::WouldBlock) => Ok(0),
            other => other,
        });
        if !there {
            return false;
        }
        if !self.talk.is_answered() {
            return true;
        }
        // The program closes its end once it has the answer.
        let took = self.talk.is_over()
            && !matches!(
                unix_socket::recv(fd, &mut [0; 64]),
                Err(Error::WouldBlock) | Ok(1..)
            );
        !took && now_ms.saturating_sub(self.since_ms) <= TAKE_MS
    }

    /// Reads what is there of the request and answers it once it is whole.
    fn hear(&mut self, run: &mut ShellAsksV1, now_ms: u64) {
        let mut buf = [0u8; 2048];
        let mut left = STEP_BYTES;
        while left > 0 && self.talk.wants() > 0 {
            let want = buf.len().min(self.talk.wants()).min(left);
            let n = match unix_socket::recv(self.fd, &mut buf[..want]) {
                Ok(n) if n > 0 => n,
                Err(Error::WouldBlock) => return,
                _ => return self.talk.answer(Went::Refused, "頼みが途中で切れました"),
            };
            left -= n.min(left);
            let refused = |why: shell::ShellAskRefusedV1| {
                let went = if why.wait { Went::Wait } else { Went::Refused };
                (went, why.why)
            };
            let (went, text) = match self.talk.feed(&buf[..n]) {
                Ok(None) => continue,
                Ok(Some(Heard::Asks(letter))) => {
                    let Some(asked) = ShellAskedV1::of(letter) else {
                        return self.talk.answer(Went::Refused, "頼みを読めません");
                    };
                    match run.admit(asked, now_ms) {
                        Ok(()) => {
                            let cfg = shell::shell_config();
                            let snap = crate::ui::shell_feed::snapshot();
                            let answer = match asked {
                                ShellAskedV1::Try => {
                                    self.talk.go_on();
                                    continue;
                                }
                                ShellAskedV1::Guide => shell::shell_panel_guide(&snap),
                                ShellAskedV1::Sources => run.sources(&cfg, &snap),
                                ShellAskedV1::Result => run.result(&cfg, &snap),
                            };
                            (Went::Done, answer)
                        }
                        Err(why) => refused(why),
                    }
                }
                Ok(Some(Heard::Whole)) => match show(run, &self.talk, now_ms) {
                    Ok(answer) => (Went::Done, answer),
                    Err(why) => refused(why),
                },
                Err(why) => (Went::Refused, String::from(why)),
            };
            return self.talk.answer(went, &text);
        }
    }
}

/// Shows the panel of a whole request.
fn show(
    run: &mut ShellAsksV1,
    talk: &Talk,
    now_ms: u64,
) -> Result<String, shell::ShellAskRefusedV1> {
    let wait = |why: &str| shell::ShellAskRefusedV1 {
        wait: true,
        why: String::from(why),
    };
    let Some((id, definition, module)) = talk.panel() else {
        return Err(shell::ShellAskRefusedV1 {
            wait: false,
            why: String::from("id と定義を UTF-8 の文字で渡してください"),
        });
    };
    if !crate::ui::shell_feed::shell_active() {
        return Err(wait("デスクトップの画面がまだ出ていません"));
    }
    // What the person is choosing between stays as it is meanwhile.
    let ui = shell::shell_ui();
    if ui.palette.is_some() || ui.edit || ui.pressed != shell::ShellHitV1::None {
        return Err(wait(
            "人がいま画面で選んでいるところです。少し待ってから頼んでください",
        ));
    }
    let cfg = shell::shell_config();
    let what = ShellTryV1 {
        id,
        definition,
        module,
    };
    let shown = run.show(&cfg, what, now_ms, &Desk)?;
    if !shell::apply_shell_request(&cfg, shown.cfg, module, now_ms) {
        return Err(wait(
            "画面の構成がちょうど変わりました。もう一度頼んでください",
        ));
    }
    if let Some(notice) = &shown.notice {
        crate::ui::shell_feed::notify(shell::ShellNoticeKindV1::Info, notice);
    }
    crate::ui::compositor::refresh_shell_composition();
    Ok(shown.answer)
}

struct Desk;

impl ShellAskDeskV1 for Desk {
    fn runs(&self, file: &str, module: &[u8]) -> (Result<(), String>, u64) {
        if !cfg!(feature = "shell-wasm-panels") {
            let why = "このデスクトップは計算プログラムを動かせません。\
                 program: と out0〜out7 を使わない定義にしてください";
            return (Err(String::from(why)), 0);
        }
        let from_ms = crate::orchestrator::monotonic_ms();
        let runs = crate::ui::shell_programs::check_module(file, module);
        let took = crate::orchestrator::monotonic_ms().saturating_sub(from_ms);
        (runs, took)
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        let bytes = crate::ui::shell_programs::read(name)?;
        Some(shell::shell_program_module(&bytes).unwrap_or(bytes))
    }

    fn shows(&self, cfg: &ShellConfigV1, kind: ShellPanelKindV1) -> bool {
        use crate::drivers::framebuffer::{GLYPH_H, GLYPH_W};
        crate::ui::window::shell_shown_size().is_none_or(|(w, h, console)| {
            shell::shell_panel_has_room((w, h), console, (GLYPH_W, GLYPH_H), cfg, kind)
        })
    }
}
