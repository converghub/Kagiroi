//! What became of a program the shell asked for: the pure part.
//!
//! A launch is a request to OrchestratorOS that is answered later: with a
//! process, with a refusal, late or never. Each is kept here with the
//! terminal that asked, so that what becomes of it is said there, whichever
//! terminal has the keyboard by then. Nothing here touches the system: the
//! caller brings the answers and the exit statuses and says the lines.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Launches kept: those that wait or run, and the last that ended (so that
/// `ps` and `kill` can still name them).
pub const LAUNCHES: usize = 32;
/// A running program's exit status is asked for this often.
pub const POLL_MS: u64 = 250;
/// Exit statuses asked for in one tick.
pub const POLLS_PER_TICK: usize = 4;

/// Pages a program with a window is opened with: one of GTK takes about
/// 16,500, and those that are open need some to go on. Without them the new
/// one falls over as it opens, and one with unsaved work may fall with it.
pub const WINDOW_PAGES: u64 = 24 << 10;
/// Pages a program in a terminal is started with.
pub const PROGRAM_PAGES: u64 = 8 << 10;
/// After this long a program has taken most of the pages it needs.
const SETTLED_MS: u64 = 4_000;

/// The programs that were let start and do not have their pages yet.
pub struct Opening(heapless::Deque<(u64, u64), 16>);

impl Opening {
    pub const fn new() -> Self {
        Self(heapless::Deque::new())
    }

    /// Lets `name` start when `free` pages, less what the programs that are
    /// just starting will take, hold the `need` pages it is started with.
    pub fn admit(&mut self, name: &str, need: u64, free: u64, now_ms: u64) -> Result<(), String> {
        while let Some((began, _)) = self.0.front()
            && now_ms.saturating_sub(*began) >= SETTLED_MS
        {
            let _ = self.0.pop_front();
        }
        let spoken_for: u64 = self.0.iter().map(|(_, pages)| pages).sum();
        let left = free.saturating_sub(spoken_for);
        if left < need {
            return Err(format!(
                "メモリが足りず、{name} を開けません。使っていない窓を閉じてください（空き {} MB）",
                left >> 8
            ));
        }
        // About two thirds of them are for itself; the rest is a margin.
        let _ = self.0.push_back((now_ms, need / 3 * 2));
        Ok(())
    }
}

/// A terminal, named so that another one opened in its place is not it
/// (`host::pty`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub session: u8,
    pub generation: u32,
}

/// Who tells the person what becomes of a launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    /// This table: every step is a line in the terminal that asked.
    Lines,
    /// The launch is part of something that tells its own story (`run`, the
    /// helper of `kill`): only its phase is kept for that.
    Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No answer yet; `overdue` once that has been said.
    Waiting {
        overdue: bool,
    },
    Running {
        pid: u32,
        next_poll_ms: u64,
    },
    /// It ended; without a status when none could be had.
    Ended {
        pid: u32,
        status: Option<i32>,
    },
    Refused {
        status: u32,
        reason: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub trace_id: u64,
    pub origin: Origin,
    pub label: String,
    pub voice: Voice,
    pub phase: Phase,
    /// The line that opens it again, for a program with a window of its own:
    /// nobody may look at the terminal that started it.
    pub again: Option<String>,
    /// A person asked for its end.
    pub stopped: bool,
    /// The last line a program with a window wrote of errors before it fell.
    pub last_words: Option<String>,
}

/// Which of `programs` a line opens: what each is called and its own line.
pub fn opened_by<'a>(
    line: &str,
    mut programs: impl Iterator<Item = (&'a str, &'a str)>,
) -> Option<(&'a str, &'a str)> {
    programs.find(|(_, command)| {
        line.strip_prefix(command)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    })
}

/// What had its window open before the restart, to be opened again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reopen {
    /// What the person is asked.
    pub text: String,
    /// What they are called.
    pub names: String,
    /// The line that opens them, one after another.
    pub line: String,
    /// Every one of them is a program the system has.
    pub whole: bool,
}

impl Reopen {
    /// For `lines`, with the programs there are. None when there is nothing
    /// to open.
    pub fn new<'a>(
        lines: &[String],
        programs: impl Iterator<Item = (&'a str, &'a str)> + Clone,
        room: usize,
    ) -> Option<Self> {
        let mut found: Vec<(&str, &str)> = Vec::new();
        let mut whole = true;
        for line in lines {
            match opened_by(line, programs.clone()) {
                Some(program) if !found.contains(&program) => found.push(program),
                Some(_) => {}
                None => whole = false,
            }
        }
        let mut line = String::new();
        let mut names: Vec<&str> = Vec::new();
        for (name, command) in found {
            let joint = if line.is_empty() { "" } else { "; " };
            if line.chars().count() + joint.len() + command.chars().count() <= room {
                line.push_str(joint);
                line.push_str(command);
                names.push(name);
            }
        }
        let more = names.len().saturating_sub(3);
        let told = &names[..names.len() - more];
        let named = told.join("、");
        let quoted: String = told.iter().map(|name| format!("「{name}」")).collect();
        let (text, names) = match (names.len(), more) {
            (0, _) => return None,
            (_, 0) => (format!("前回開いていた{quoted}を開き直せます"), named),
            _ => (
                format!("前回開いていた{quoted}と、ほか {more} つを開き直せます"),
                format!("{named} ほか {more}"),
            ),
        };
        Some(Self {
            text,
            names,
            line,
            whole,
        })
    }
}

/// What is told of the data of a program `called` so, from what its runner
/// `said` of them (`keep` in `run_job_wrapper.py`), and whether it can be
/// opened again with those of the version that runs.
pub fn data_words(said: &str, called: &str) -> Option<(String, bool)> {
    let (name, version) = said.get(1..)?.split_once(' ')?;
    let text = match said.as_bytes()[0] {
        b'=' => format!(
            "{called} {version} を開きました。前に {version} を使っていたときのデータにも戻せます"
        ),
        b'<' => format!(
            "{called} を、前に {version} を使っていたときのデータで開きました。戻す前のデータも残っています"
        ),
        b'?' => format!(
            "前に {version} を使っていたときのデータは残っていません。{called} をいまのデータで開きました"
        ),
        b'!' => format!("{called} のデータの控えを取れませんでした（/home/.apps/{name}）"),
        _ => return None,
    };
    Some((text, said.starts_with('=')))
}

/// The line that opens a package's program again with the data of its
/// version, from the one that opens it.
pub fn old_data_line(again: &str) -> Option<String> {
    let rest = again.strip_prefix("pkg run ")?;
    Some(format!("pkg run --old-data {rest}"))
}

/// What the spawn transport saw of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Response {
        trace_id: u64,
        status: u32,
        reason: u32,
        pid: u32,
    },
    Overdue {
        trace_id: u64,
    },
}

/// A line for a terminal, and what a card tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub origin: Origin,
    pub text: String,
    /// The same in the words of whoever only opened it, when they have to
    /// know.
    pub card: Option<String>,
    /// How a program ended that can be opened again.
    pub end: Option<WindowEnd>,
}

/// The end of a program with a window ([`Launch::again`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowEnd {
    pub launch: u64,
    /// Why, for one that fell.
    pub fell: Option<String>,
}

/// Why a request was refused, in words.
pub fn refusal_words(status: u32, reason: u32) -> &'static str {
    use abi::spawn::*;
    match (status, reason) {
        (SPAWN_RESP_STATUS_TIMEOUT, _) => "待っても返事がありませんでした",
        (_, SPAWN_REASON_BAD_REQUEST) => "開き方の指定が正しくありません",
        (_, SPAWN_REASON_BAD_IMAGE) => "ここで動く形のプログラムではありません",
        (_, SPAWN_REASON_BAD_INTEGRITY) => "ファイルを読めないか、中身が記録と違います",
        (_, SPAWN_REASON_POLICY_DENY) => "開くことが許されていないプログラムです",
        (_, SPAWN_REASON_INTERNAL) => "システムがプログラムを用意できませんでした",
        (_, SPAWN_REASON_RESOURCE_EXHAUSTED) => {
            "動いているプログラムが多すぎます。どれかを閉じてからもう一度どうぞ"
        }
        (SPAWN_RESP_STATUS_DENIED, _) => "理由なしに断られました",
        (SPAWN_RESP_STATUS_INVALID, _) => "開き方の指定が正しくありません",
        _ => "理由の分からない失敗です",
    }
}

/// What a signal of this number does, for an exit status of 128 and more.
fn signal_words(signal: i32) -> &'static str {
    match signal {
        1 => "接続が切れた",
        2 => "中断",
        3 => "強制終了",
        4 => "実行できない命令",
        5 => "トラップ",
        6 => "自分で中止",
        7 => "メモリの読み書きの失敗",
        8 => "計算の失敗",
        9 => "強制的に止められた",
        11 => "使えないメモリに触れた",
        13 => "出力の相手が閉じた",
        14 => "時間切れ",
        15 => "止められた",
        _ => "シグナル",
    }
}

/// 「終了 0」, 「終了 139（使えないメモリに触れた。または自分で決めた番号）」. A status
/// of 128 and more may be a signal's or the program's own: both are said.
pub fn exit_words(status: i32) -> String {
    let code = status & 0xff;
    if (129..=192).contains(&code) {
        format!(
            "終了 {code}（{}。または自分で決めた番号）",
            signal_words(code - 128)
        )
    } else {
        format!("終了 {code}")
    }
}

/// Whether a status says the program did not end by its own will or by a
/// person's: a fault, an abort.
pub fn is_crash(status: i32) -> bool {
    matches!((status & 0xff) - 128, 4..=8 | 11)
}

/// Whether a program with a window ended although nobody closed it or asked
/// for its end. One that ends by itself says 0; an error of its own, a fault
/// and an end forced on it say something else.
pub fn is_fall(status: i32, stopped: bool) -> bool {
    !stopped && !matches!(status & 0xff, 0 | 129 | 130 | 143)
}

/// Why a program with a window fell, for the card that says so. What it wrote
/// `last` says more than a number it chose or that it gave up by itself, and
/// stands in marks: these are the program's words, not the desktop's.
pub fn fall_words(status: i32, last: Option<&str>) -> String {
    let code = status & 0xff;
    let by_itself = !(129..=192).contains(&code) || matches!(code - 128, 5 | 6);
    if let Some(line) = last.filter(|_| by_itself) {
        format!("最後の言葉「{line}」")
    } else if (129..=192).contains(&code) {
        String::from(signal_words(code - 128))
    } else {
        format!("エラー {code}")
    }
}

/// What was observed of a process' end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observed {
    /// No end published.
    Running,
    Ended(i32),
    /// The status cannot be had (already taken, or not permitted).
    Unavailable,
}

pub struct Launches {
    kept: Vec<Launch>,
    /// Where the next round of exit statuses starts, so that many running
    /// programs all get their turn.
    turn: usize,
}

impl Launches {
    pub const fn new() -> Self {
        Self {
            kept: Vec::new(),
            turn: 0,
        }
    }

    /// Keeps a launch that is about to be requested. False when as many as
    /// can be followed are waiting or running.
    pub fn register(&mut self, trace_id: u64, origin: Origin, label: &str, voice: Voice) -> bool {
        if self.kept.len() >= LAUNCHES {
            let Some(old) = self.kept.iter().position(|launch| {
                matches!(launch.phase, Phase::Ended { .. } | Phase::Refused { .. })
            }) else {
                return false;
            };
            self.kept.remove(old);
        }
        self.kept.push(Launch {
            trace_id,
            origin,
            label: String::from(label),
            voice,
            phase: Phase::Waiting { overdue: false },
            again: None,
            stopped: false,
            last_words: None,
        });
        true
    }

    /// `line` opens the program of this launch again.
    pub fn opens_with(&mut self, trace_id: u64, line: &str) {
        if let Some(launch) = self.kept.iter_mut().find(|l| l.trace_id == trace_id) {
            launch.again = Some(String::from(line));
        }
    }

    /// Whether process `pid` is a program with a window, started from here.
    pub fn is_window(&self, pid: u32) -> bool {
        self.of_pid(pid)
            .is_some_and(|launch| launch.again.is_some())
    }

    /// Whether a program with a window runs.
    pub fn windows_run(&self) -> bool {
        self.kept
            .iter()
            .any(|launch| launch.again.is_some() && matches!(launch.phase, Phase::Running { .. }))
    }

    /// The programs with a window that wait for their answer or run: the
    /// launch, what it is called, the line that opens it again, and whether
    /// it runs already.
    pub fn opened(&self) -> Vec<(u64, String, String, bool)> {
        self.kept
            .iter()
            .filter_map(|launch| {
                let runs = match launch.phase {
                    Phase::Waiting { .. } => false,
                    Phase::Running { .. } => true,
                    _ => return None,
                };
                Some((
                    launch.trace_id,
                    launch.label.clone(),
                    launch.again.clone()?,
                    runs,
                ))
            })
            .collect()
    }

    /// The lines that open those of `programs` whose windows are open, each
    /// once. What the person typed behind one is not in them: these go to
    /// the disk, and it may be what must not.
    pub fn open_lines<'a>(
        &self,
        programs: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    ) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for launch in &self.kept {
            if let (Some(line), Phase::Running { .. }, false) =
                (&launch.again, launch.phase, launch.stopped)
                && let Some((_, line)) = opened_by(line, programs.clone())
                && !lines.iter().any(|kept| kept == line)
            {
                lines.push(String::from(line));
            }
        }
        lines
    }

    /// The program with a window that is process `pid` fell and wrote `line`
    /// last.
    pub fn said_last(&mut self, pid: u32, line: &str) {
        let launch = self.kept.iter_mut().rev().find(|launch| {
            launch.again.is_some()
                && matches!(launch.phase, Phase::Running { pid: p, .. } if p == pid)
        });
        let line: String = line.chars().filter(|ch| !ch.is_control()).collect();
        if let Some(launch) = launch
            && !line.trim().is_empty()
        {
            launch.last_words = Some(String::from(line.trim()));
        }
    }

    /// A person asked for the end of process `pid`.
    pub fn stops(&mut self, pid: u32) {
        for launch in &mut self.kept {
            if matches!(launch.phase, Phase::Running { pid: p, .. } if p == pid) {
                launch.stopped = true;
            }
        }
    }

    /// The request was not sent after all.
    pub fn forget(&mut self, trace_id: u64) {
        self.kept.retain(|launch| launch.trace_id != trace_id);
    }

    /// Whether a launch waits for its answer or runs.
    pub fn any_open(&self) -> bool {
        self.kept
            .iter()
            .any(|launch| matches!(launch.phase, Phase::Waiting { .. } | Phase::Running { .. }))
    }

    pub fn phase(&self, trace_id: u64) -> Option<Phase> {
        self.of(trace_id).map(|launch| launch.phase)
    }

    pub fn of(&self, trace_id: u64) -> Option<&Launch> {
        self.kept.iter().find(|launch| launch.trace_id == trace_id)
    }

    /// The newest launch that became process `pid`.
    pub fn of_pid(&self, pid: u32) -> Option<&Launch> {
        self.kept.iter().rev().find(|launch| {
            matches!(launch.phase, Phase::Running { pid: p, .. } | Phase::Ended { pid: p, .. } if p == pid)
        })
    }

    /// The transport saw something of a request. What nobody registered is
    /// left alone, and a second answer to the same request changes nothing.
    pub fn note(&mut self, seen: Seen, now_ms: u64) -> Option<Said> {
        let (Seen::Response { trace_id, .. } | Seen::Overdue { trace_id }) = seen;
        let launch = self
            .kept
            .iter_mut()
            .find(|launch| launch.trace_id == trace_id)?;
        let Phase::Waiting { overdue } = &mut launch.phase else {
            return None;
        };
        let (text, card) = match seen {
            Seen::Overdue { .. } => {
                if core::mem::replace(overdue, true) {
                    return None;
                }
                (format!("{} はまだ起動しています", launch.label), None)
            }
            Seen::Response {
                status: abi::spawn::SPAWN_RESP_STATUS_OK,
                pid,
                ..
            } if pid != 0 => {
                launch.phase = Phase::Running {
                    pid,
                    next_poll_ms: now_ms.saturating_add(POLL_MS),
                };
                (format!("{} を始めました（pid {pid}）", launch.label), None)
            }
            // A service can be ready without a process of its own.
            Seen::Response {
                status: abi::spawn::SPAWN_RESP_STATUS_OK,
                ..
            } => {
                launch.phase = Phase::Ended {
                    pid: 0,
                    status: None,
                };
                (format!("{} は使えます", launch.label), None)
            }
            Seen::Response { status, reason, .. } => {
                launch.phase = Phase::Refused { status, reason };
                let (label, why) = (&launch.label, refusal_words(status, reason));
                (
                    format!("{label} を起動できません: {why}"),
                    Some(format!("{label} を開けませんでした（{why}）")),
                )
            }
        };
        (launch.voice == Voice::Lines).then_some(Said {
            origin: launch.origin,
            text,
            card,
            end: None,
        })
    }

    /// Asks `observe` for the end of the programs whose turn it is, and
    /// returns what there is to say about those that ended.
    pub fn poll(
        &mut self,
        now_ms: u64,
        mut observe: impl FnMut(u32) -> Observed,
    ) -> heapless::Vec<Said, POLLS_PER_TICK> {
        let mut said = heapless::Vec::new();
        let (len, mut asked) = (self.kept.len(), 0);
        for _ in 0..len {
            if asked >= POLLS_PER_TICK {
                break;
            }
            self.turn = (self.turn + 1) % len;
            let launch = &mut self.kept[self.turn];
            let Phase::Running { pid, next_poll_ms } = launch.phase else {
                continue;
            };
            if now_ms < next_poll_ms {
                continue;
            }
            asked += 1;
            let status = match observe(pid) {
                Observed::Running => {
                    launch.phase = Phase::Running {
                        pid,
                        next_poll_ms: now_ms.saturating_add(POLL_MS),
                    };
                    continue;
                }
                Observed::Ended(status) => Some(status),
                Observed::Unavailable => None,
            };
            launch.phase = Phase::Ended { pid, status };
            if launch.voice == Voice::Lines {
                let text = match status {
                    Some(status) => {
                        let last = launch.last_words.as_ref();
                        format!(
                            "{} が終わりました（{}）{}",
                            launch.label,
                            exit_words(status),
                            last.map_or_else(String::new, |line| format!("最後の言葉: {line}"))
                        )
                    }
                    None => format!(
                        "{}（pid {pid}）の終わり方は分かりませんでした",
                        launch.label
                    ),
                };
                let _ = said.push(Said {
                    origin: launch.origin,
                    text,
                    card: status.filter(|status| is_crash(*status)).map(|status| {
                        let why = fall_words(status, launch.last_words.as_deref());
                        format!("{} が止まりました（{why}）", launch.label)
                    }),
                    end: status
                        .filter(|_| launch.again.is_some())
                        .map(|status| WindowEnd {
                            launch: launch.trace_id,
                            fell: is_fall(status, launch.stopped)
                                .then(|| fall_words(status, launch.last_words.as_deref())),
                        }),
                });
            }
        }
        said
    }
}

impl Default for Launches {
    fn default() -> Self {
        Self::new()
    }
}

// ---- stopping a program ---------------------------------------------------------

/// How often the helper is sent: two requests to end, then one that cannot
/// be refused by the program.
pub const STOP_TRIES: u8 = 3;
/// After the helper ended, how long the program has to end.
pub const STOP_GRACE_MS: u64 = 2_000;
/// How long one helper may take, its own start included.
pub const STOP_HELPER_MS: u64 = 20_000;

/// A program being stopped by a helper process. The helper saying "done" is
/// not taken for it: only the program's observed end is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub pid: u32,
    pub origin: Origin,
    pub label: String,
    tries: u8,
    phase: StopPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopPhase {
    /// The next helper is to be sent.
    Due,
    /// The helper with this trace is on its way or at work.
    Helper { trace_id: u64, until_ms: u64 },
    /// The helper is done; the program has until then to end.
    Grace { until_ms: u64 },
}

/// What the caller does next for a stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopStep {
    Wait,
    /// Send the helper with this signal and report its trace (`sent`), or
    /// that it could not be sent (`unsent`).
    Send(&'static str),
    /// Over: the line to say. The flag is whether the program ended.
    Over(String, bool),
}

impl Stop {
    pub fn new(pid: u32, origin: Origin, label: &str) -> Self {
        Self {
            pid,
            origin,
            label: String::from(label),
            tries: 0,
            phase: StopPhase::Due,
        }
    }

    pub fn sent(&mut self, trace_id: u64, now_ms: u64) {
        self.tries += 1;
        self.phase = StopPhase::Helper {
            trace_id,
            until_ms: now_ms.saturating_add(STOP_HELPER_MS),
        };
    }

    /// `target` is the program's own phase, `helper` the helper's.
    pub fn step(
        &mut self,
        now_ms: u64,
        target: Option<Phase>,
        helper: impl FnOnce(u64) -> Option<Phase>,
    ) -> StopStep {
        if let Some(Phase::Ended { status, .. }) = target {
            let how = match status {
                Some(status) => exit_words(status),
                None => String::from("終わり方は不明"),
            };
            return StopStep::Over(
                format!("{}（pid {}）を止めました: {how}", self.label, self.pid),
                true,
            );
        }
        let still = |why: &str| {
            StopStep::Over(
                format!(
                    "{}（pid {}）はまだ動いています: {why}",
                    self.label, self.pid
                ),
                false,
            )
        };
        match self.phase {
            StopPhase::Due if self.tries >= STOP_TRIES => {
                still("終わるように伝えても終わりませんでした")
            }
            StopPhase::Due => StopStep::Send(if self.tries + 1 >= STOP_TRIES {
                "-KILL"
            } else {
                "-TERM"
            }),
            StopPhase::Helper { trace_id, until_ms } => match helper(trace_id) {
                Some(Phase::Refused { status, reason }) => still(&format!(
                    "/bin/kill を起動できませんでした（{}）",
                    refusal_words(status, reason)
                )),
                Some(Phase::Ended { .. }) => {
                    self.phase = StopPhase::Grace {
                        until_ms: now_ms.saturating_add(STOP_GRACE_MS),
                    };
                    StopStep::Wait
                }
                Some(Phase::Waiting { .. } | Phase::Running { .. }) if now_ms < until_ms => {
                    StopStep::Wait
                }
                _ => still("/bin/kill が終わりませんでした"),
            },
            StopPhase::Grace { until_ms } => {
                if now_ms >= until_ms {
                    self.phase = StopPhase::Due;
                }
                StopStep::Wait
            }
        }
    }

    /// The helper could not be sent.
    pub fn unsent(&self) -> String {
        format!(
            "{}（pid {}）はまだ動いています: /bin/kill を起動できませんでした",
            self.label, self.pid
        )
    }
}

/// The login CLI owns a private output sink and takes its own wait status.
/// Only that status permits the next login to reset the sink. The helper's
/// status merely advances the bounded stop, never the login itself.
#[derive(Default)]
pub(crate) struct LoginControl {
    pub exit: Option<i32>,
    stop: LoginStop,
}

#[derive(Default)]
enum LoginStop {
    #[default]
    Active,
    Requested,
    Stopping(Stop),
    // Keep waiting for the exact child, without repeating an uncertain action.
    Held,
}

impl LoginControl {
    pub fn browser_in_use(trace: Option<u64>, phase: impl FnOnce(u64) -> Option<Phase>) -> bool {
        matches!(
            trace.and_then(phase),
            Some(Phase::Waiting { .. } | Phase::Running { .. })
        )
    }

    pub fn cancel(&mut self) {
        if !self.cancelled() {
            self.stop = LoginStop::Requested;
        }
    }

    pub fn cancelled(&self) -> bool {
        !matches!(self.stop, LoginStop::Active)
    }

    pub fn should_save(&self, save_on_success: bool) -> bool {
        save_on_success && self.exit == Some(0) && !self.cancelled()
    }

    pub fn poll(
        &mut self,
        pid: u32,
        origin: Origin,
        now_ms: u64,
        wait: impl FnOnce(u32) -> Observed,
        phase: impl FnOnce(u64) -> Option<Phase>,
        send: impl FnOnce(&str, u32, Origin) -> Option<u64>,
    ) -> Option<String> {
        if self.exit.is_some() {
            return None;
        }
        match wait(pid) {
            Observed::Ended(status) => {
                self.exit = Some(status);
                return None;
            }
            Observed::Unavailable => {
                if matches!(self.stop, LoginStop::Held) {
                    return None;
                }
                self.stop = LoginStop::Held;
                return Some(format!(
                    "Cannot confirm the exit of codex login (pid {pid})."
                ));
            }
            Observed::Running => {}
        }
        if matches!(self.stop, LoginStop::Requested) {
            self.stop = LoginStop::Stopping(Stop::new(pid, origin, "codex login"));
        }
        let LoginStop::Stopping(stop) = &mut self.stop else {
            return None;
        };
        let mut failed = false;
        let step = stop.step(now_ms, None, |trace| {
            let result = phase(trace);
            if let Some(Phase::Ended { status, .. }) = result {
                failed = status != Some(0);
            }
            result
        });
        let message = match step {
            _ if failed => {
                format!("Cannot confirm /bin/kill succeeded for codex login (pid {pid}).")
            }
            StopStep::Wait => return None,
            StopStep::Send(signal) => {
                if let Some(trace) = send(signal, pid, origin) {
                    stop.sent(trace, now_ms);
                    return None;
                }
                stop.unsent()
            }
            StopStep::Over(message, _) => message,
        };
        self.stop = LoginStop::Held;
        Some(message)
    }
}
