//! What a program of the guest may ask about custom panels.
//!
//! `run --panels <program>` lets that program, while it runs, ask for a
//! panel to be shown for a try (`trial.rs`), and read three things: how a
//! panel is made (`guide.rs`), what one can show (`shell sources --json`),
//! and how its last one did. Nothing else has a name here. Whether the panel
//! stays, what is saved and every setting is for the person at the screen,
//! who can also ask for another version of it, with a word on how. The
//! connection the asking goes over, and who is at its other end, is
//! `runtime::panel_asks`' part; this module decides on plain values.
//!
//! A definition from a program passes what a typed one passes, and more. Its
//! words may come from anywhere, so they are kept to characters that show as
//! what they are, and no title may be another panel's. While the panel is on
//! trial the shell itself writes beside it that it is, and who asked. The
//! trial of a person or of another program is never replaced, and what a
//! program changed a moment ago cannot be kept yet
//! (`ShellConfigV1::keeps_unseen`).

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::config::{ShellConfigV1, ShellPanelKindV1};
use super::custom::{ShellCustomPanelV1, ShellNameV1, parse_shell_custom_panel};
use super::programs::{SHELL_PROGRAM_SAVED_MAX, ShellCodeV1};
use super::snapshot::ShellSnapshotV1;

/// The most a request's words may take: an id and a definition as long as
/// one can be.
pub const SHELL_ASK_TEXT_MAX: usize = 640;
/// Between two requests of one run, and between two panels it shows.
pub const SHELL_ASK_EVERY_MS: u64 = 500;
pub const SHELL_TRY_EVERY_MS: u64 = 2_000;
/// After the person dropped what a program showed, this long nothing of it
/// is shown again.
pub const SHELL_TRY_DROPPED_MS: u64 = 10_000;
/// The desktop stands still while it looks into a module. One that takes
/// longer than this is not shown, and the next waits so many times as long.
pub const SHELL_LOAD_MAX_MS: u64 = 200;
const LOAD_REST: u64 = 20;
/// The requests one run may make. Hearing how its panel did is not one: a
/// person may take their time.
pub const SHELL_ASKS_MAX: u16 = 300;
/// The bytes of what the person says a program is to make better.
pub const SHELL_FIX_MAX: usize = 240;

/// Refusals that name no part of the definition, as `guide.rs` explains
/// them.
pub(super) const TITLE_TAKEN: &str = "は別のパネルの題名です。ほかの題名にしてください";
pub(super) const ON_TRIAL: &str = "いま試しに出しているのは ";
pub(super) const OTHERS_TRIAL: &str = "人かほかのプログラムが、別のパネルを試しています。";
pub(super) const DROPPED: &str = "さきほどのパネルは、人が捨てました。";
pub(super) const TOO_OFTEN: &str = "続けて頼みすぎです。";
pub(super) const NO_ROOM: &str = "画面にパネルを置く場所がないので、出していません。";

/// What a program asks, before any of it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellAskedV1 {
    /// How a panel is made.
    Guide,
    /// What a panel can show.
    Sources,
    /// How the panel it showed last did, and what the person said.
    Result,
    /// A panel to be shown.
    Try,
}

impl ShellAskedV1 {
    /// What the letter of a request asks (`runtime::panel_ask_core`).
    pub const fn of(letter: u8) -> Option<Self> {
        Some(match letter {
            b'g' => Self::Guide,
            b's' => Self::Sources,
            b'r' => Self::Result,
            b't' => Self::Try,
            _ => return None,
        })
    }
}

/// The program that asked for a trial.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellAskerV1 {
    pub name: ShellNameV1,
    /// Which run of it this is: the next run of the same program is another.
    pub run: u32,
    /// When it last changed what is on trial.
    pub at_ms: u64,
}

/// Why a request is not granted, in words the program can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellAskRefusedV1 {
    /// The same request may be granted later.
    pub wait: bool,
    pub why: String,
}

fn no(why: impl Into<String>) -> ShellAskRefusedV1 {
    ShellAskRefusedV1 {
        wait: false,
        why: why.into(),
    }
}

fn later(why: impl Into<String>) -> ShellAskRefusedV1 {
    ShellAskRefusedV1 {
        wait: true,
        why: why.into(),
    }
}

/// A panel a program asks to be shown; without a program of its own
/// `module` is empty.
#[derive(Clone, Copy, Debug)]
pub struct ShellTryV1<'a> {
    pub id: &'a str,
    pub definition: &'a str,
    pub module: &'a [u8],
}

/// What the decision needs to know of the desktop.
pub trait ShellAskDeskV1 {
    /// Whether a panel can run `module`, which the definition names `file`;
    /// why not, when it cannot. And how many ms it took to find out.
    fn runs(&self, file: &str, module: &[u8]) -> (Result<(), String>, u64);
    /// The program the desktop has under that name.
    fn file(&self, name: &str) -> Option<Vec<u8>>;
    /// Whether that panel would be on the screen.
    fn shows(&self, cfg: &ShellConfigV1, kind: ShellPanelKindV1) -> bool;
}

/// A granted trial: the composition with it, what the program is told, and
/// what the person is told when a trial begins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellShownV1 {
    pub cfg: ShellConfigV1,
    pub answer: String,
    pub notice: Option<String>,
}

/// What became of the panel a run showed last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    OnTrial,
    Kept,
    Dropped,
    /// The person went on with a definition of their own.
    Changed,
}

/// The requests of one run of a program.
pub struct ShellAsksV1 {
    by: ShellAskerV1,
    left: u16,
    next_ms: u64,
    next_try_ms: u64,
    last: Option<(ShellCustomPanelV1, Fate)>,
    /// What the person wants made better about it, and whether the program
    /// has read that.
    fix: Option<(String, bool)>,
}

impl ShellAsksV1 {
    /// `name` is what the person called the program.
    pub fn new(name: &str, run: u32) -> Self {
        Self {
            by: ShellAskerV1 {
                name: asker_name(name),
                run,
                at_ms: 0,
            },
            left: SHELL_ASKS_MAX,
            next_ms: 0,
            next_try_ms: 0,
            last: None,
            fix: None,
        }
    }

    pub const fn run(&self) -> u32 {
        self.by.run
    }

    /// Follows what became of the panel it showed last.
    pub fn follow(&mut self, cfg: &ShellConfigV1, now_ms: u64) {
        let Some((panel, fate @ Fate::OnTrial)) = &mut self.last else {
            return;
        };
        let by = cfg.trial.and_then(|trial| trial.by());
        if by.is_some_and(|by| by.run == self.by.run) {
            return;
        }
        *fate = if cfg.is_tried(panel.id.as_str()) {
            Fate::Changed
        } else if cfg.custom.contains(panel) {
            Fate::Kept
        } else {
            self.next_try_ms = now_ms.saturating_add(SHELL_TRY_DROPPED_MS);
            Fate::Dropped
        };
    }

    /// Whether another request may be made now, before any of it is read.
    pub fn admit(&mut self, asked: ShellAskedV1, now_ms: u64) -> Result<(), ShellAskRefusedV1> {
        let tries = asked == ShellAskedV1::Try;
        let counts = asked != ShellAskedV1::Result;
        if counts && self.left == 0 {
            return Err(no(format!(
                "1 回の実行で頼めるのは {SHELL_ASKS_MAX} 回までです。\
                 続けるには、人にもう一度始めてもらってください"
            )));
        }
        let due = if tries {
            self.next_ms.max(self.next_try_ms)
        } else {
            self.next_ms
        };
        if now_ms < due {
            let seconds = (due - now_ms).div_ceil(1000);
            let why = match self.last {
                Some((_, Fate::Dropped)) if tries => DROPPED,
                _ => TOO_OFTEN,
            };
            return Err(later(format!("{why}{seconds} 秒待ってから頼んでください")));
        }
        self.left -= u16::from(counts);
        self.next_ms = now_ms.saturating_add(SHELL_ASK_EVERY_MS);
        Ok(())
    }

    /// What a panel can show, and how this run's last one did.
    pub fn sources(&self, cfg: &ShellConfigV1, snap: &ShellSnapshotV1) -> String {
        let last = self.last.as_ref().map(|(panel, _)| panel.id.as_str());
        super::describe::shell_sources_for_asker(cfg, snap, last.zip(self.state()))
    }

    /// How the panel it showed last stands, as its answers say it.
    fn state(&self) -> Option<&'static str> {
        use super::guide::state;
        let (_, fate) = self.last?;
        Some(match fate {
            Fate::OnTrial if self.fix.is_some() => state::FIX,
            Fate::OnTrial => state::ON_TRIAL,
            Fate::Kept => state::KEPT,
            Fate::Dropped => state::DROPPED,
            Fate::Changed => state::CHANGED,
        })
    }

    /// How the panel it showed last did: how it stands, what the person said
    /// of it, and what it shows now while it is on the desktop.
    pub fn result(&mut self, cfg: &ShellConfigV1, snap: &ShellSnapshotV1) -> String {
        let state = self.state();
        let shown = self.last.as_ref().zip(state).map(|((panel, _), state)| {
            let at = cfg.custom.iter().position(|there| there == panel);
            (panel, state, at)
        });
        let word = self.fix.as_mut().map(|(word, read)| {
            *read = true;
            word.as_str()
        });
        let word = word.filter(|_| state == Some(super::guide::state::FIX));
        super::describe::shell_asked_result(snap, shown, word)
    }

    /// The person wants the panel on trial made better, and says how in
    /// `word`; it can be empty. False when this run has none on trial.
    pub fn fix(&mut self, word: &str) -> bool {
        if !matches!(self.last, Some((_, Fate::OnTrial))) {
            return false;
        }
        // What was said before and not read yet is not lost.
        let mut all = match self.fix.take() {
            Some((before, false)) if !before.is_empty() => before + " / ",
            _ => String::new(),
        };
        for ch in word.trim().chars().filter(|ch| !ch.is_control()) {
            if all.len() + ch.len_utf8() > SHELL_FIX_MAX {
                break;
            }
            all.push(ch);
        }
        self.fix = Some((all, false));
        true
    }

    /// The composition with the panel `what` on trial, or why it is not
    /// shown. Its caller puts it into effect together with the module.
    pub fn show(
        &mut self,
        cfg: &ShellConfigV1,
        what: ShellTryV1<'_>,
        now_ms: u64,
        desk: &impl ShellAskDeskV1,
    ) -> Result<ShellShownV1, ShellAskRefusedV1> {
        let mut panel = parse_shell_custom_panel(what.id, what.definition)
            .map_err(|why| no(unread(what.id, what.definition, why)))?;
        self.fits(cfg, &panel)?;
        let going = match cfg.trial.map(|trial| trial.by()) {
            None => false,
            Some(Some(by)) if by.run == self.by.run => {
                let tried = cfg.tried().map_or("", |panel| panel.id.as_str());
                if tried != what.id {
                    return Err(no(format!(
                        "{ON_TRIAL}{tried} です。直すなら同じ id で頼んでください"
                    )));
                }
                true
            }
            Some(_) => {
                return Err(later(format!(
                    "{OTHERS_TRIAL}残すか捨てるかが決まってから頼んでください"
                )));
            }
        };
        let file = panel.program.as_str();
        match (file.is_empty(), what.module.is_empty()) {
            (true, true) => {}
            (true, false) => {
                return Err(no(
                    "計算ファイルを使うには、定義に program: <名前> が要ります",
                ));
            }
            (false, true) => {
                return Err(no(format!(
                    "{file} の中身がありません。--program <ファイル> で一緒に渡してください"
                )));
            }
            (false, false) => {
                // A kept one becomes a file of the desktop (`ShellTriedWatchV1`):
                // it cannot take the name of another kind of file.
                if ![".wasm", ".hex"].iter().any(|end| file.ends_with(end)) {
                    return Err(no("計算ファイルの名前は .wasm か .hex で終えてください"));
                }
                if desk.file(file).is_some_and(|there| there != what.module) {
                    return Err(no(format!(
                        "{file} という名前で、中身の違うファイルがもうあります。\
                         ほかの名前にしてください"
                    )));
                }
                let (runs, took) = desk.runs(file, what.module);
                let rest = took.saturating_mul(LOAD_REST).max(SHELL_TRY_EVERY_MS);
                self.next_try_ms = now_ms.saturating_add(rest);
                runs.map_err(no)?;
                if took > SHELL_LOAD_MAX_MS {
                    return Err(no(format!(
                        "{file} は読み込みに {took} ms かかるので出していません。\
                         {SHELL_LOAD_MAX_MS} ms までに収まるよう、関数とローカル変数を減らしてください"
                    )));
                }
                panel.code = ShellCodeV1::of(what.module);
            }
        }
        let by = ShellAskerV1 {
            at_ms: now_ms,
            ..self.by
        };
        let next = cfg.with_trial_by(panel, Some(by)).map_err(no)?;
        let slot = next.trial.map_or(0, |trial| trial.slot());
        if !desk.shows(&next, ShellPanelKindV1::Custom(slot as u8)) {
            return Err(no(format!(
                "{NO_ROOM}人にパネルを 1 つ隠してもらうか、値を減らしてください"
            )));
        }
        let stood = cfg.custom[slot];
        let over = !going && stood.is_defined();
        let (id, title) = (panel.id.as_str(), panel.title.as_str());
        let mut answer = format!("{id} を試しに出しました。");
        if over {
            answer += &format!(
                "「{}」の場所に出ていて、捨てると元に戻ります。",
                stood.title.as_str()
            );
        }
        if what.module.len() > SHELL_PROGRAM_SAVED_MAX {
            answer += &format!(
                "計算ファイルが {SHELL_PROGRAM_SAVED_MAX} バイトを超えるので、\
                 このままでは残しても shell save で保存できません。"
            );
        }
        answer += "残すか捨てるかは、画面の前の人が決めます。直すなら同じ id でもう一度頼めます";
        // What the person said of the version before is done with, unless
        // the program did not know of it.
        self.fix = self.fix.take().filter(|(_, read)| !read);
        let name = self.by.name.as_str();
        let notice = (!going).then(|| match over {
            true => format!(
                "{name} が「{title}」を「{}」の場所に試しに出しました",
                stood.title.as_str()
            ),
            false => format!("{name} が「{title}」を試しに出しました"),
        });
        self.by = by;
        self.last = Some((panel, Fate::OnTrial));
        let next_try_ms = now_ms.saturating_add(SHELL_TRY_EVERY_MS);
        self.next_try_ms = self.next_try_ms.max(next_try_ms);
        Ok(ShellShownV1 {
            cfg: next,
            answer,
            notice,
        })
    }

    /// Whether the words of `panel` may stand on the screen.
    fn fits(
        &self,
        cfg: &ShellConfigV1,
        panel: &ShellCustomPanelV1,
    ) -> Result<(), ShellAskRefusedV1> {
        let title = panel.title.as_str();
        let labels = panel.values().iter().chain(panel.tag.iter());
        for text in core::iter::once(title).chain(labels.map(|value| value.label.as_str())) {
            if let Some(ch) = text.chars().find(|ch| !shows_as_itself(*ch)) {
                return Err(no(format!(
                    "U+{:04X} は題名とラベルに使えません。\
                     英数字と記号、かな、漢字で書いてください",
                    ch as u32
                )));
            }
        }
        let built_in = ShellPanelKindV1::ALL
            .into_iter()
            .filter(|kind| kind.custom_slot().is_none())
            .map(|kind| cfg.panel_title(kind));
        let others = cfg.custom.iter().filter(|other| other.id != panel.id);
        let mut taken = built_in.chain(others.map(|other| other.title.as_str()));
        if taken.any(|taken| taken == title) {
            return Err(no(format!("「{title}」{TITLE_TAKEN}")));
        }
        Ok(())
    }
}

/// Why a definition cannot be read, in the words of the program's own tool:
/// with the part it is about, when that part alone is refused for the same.
fn unread(id: &str, definition: &str, why: &str) -> String {
    let mut parts = definition.split('|').map(str::trim).enumerate();
    let title = parts.next().map_or("", |(_, title)| title);
    let alone = |(_, part): &(usize, &str)| {
        parse_shell_custom_panel(id, &format!("{title} | X: fps | {part}")) == Err(why)
    };
    let part = parts.find(alone).map_or(String::new(), |(at, part)| {
        format!("題名の後の {at} つ目の項目「{part}」: ")
    });
    let why = why.replace("shell sources", "kagiroi-panel sources");
    format!("定義を受け付けません: {part}{why}")
}

/// Whether a character shows as what it is: not one that turns or hides its
/// neighbours, takes no room, or is drawn like the marks and brackets the
/// shell writes itself.
fn shows_as_itself(ch: char) -> bool {
    matches!(ch,
        ' '..='~'
        | 'ぁ'..='ゖ' | 'ゝ' | 'ゞ'
        | 'ァ'..='ヿ'
        | '々' | '〇' | '〜'
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
        | '０'..='９' | 'Ａ'..='Ｚ' | 'ａ'..='ｚ'
        | 'ｦ'..='ﾟ'
        | '％' | '／' | '（' | '）' | '＋' | '−'
        | '°' | '±' | '×' | '÷' | 'µ' | 'μ' | 'Ω' | '²' | '³' | '℃' | '‰'
        | '→' | '←' | '↑' | '↓')
}

/// The name of a program as the shell writes it: a file's name can hold
/// anything.
fn asker_name(name: &str) -> ShellNameV1 {
    let mut out = String::new();
    for ch in name.chars() {
        let plain = shows_as_itself(ch) && !matches!(ch, '|' | ':' | '#');
        let ch = if plain { ch } else { '?' };
        if out.len() + ch.len_utf8() > ShellNameV1::MAX {
            break;
        }
        out.push(ch);
    }
    ShellNameV1::titled(out.trim())
        .or_else(|| ShellNameV1::titled("プログラム"))
        .unwrap_or(ShellNameV1::EMPTY)
}

/// The panels a program showed and the person kept, whose programs the
/// desktop does not have as files yet.
pub struct ShellTriedWatchV1 {
    shown: Option<ShellCustomPanelV1>,
}

impl ShellTriedWatchV1 {
    pub const EMPTY: Self = Self { shown: None };

    /// Follows the composition: the panel with a program that was on trial
    /// for a program of the guest and is kept now.
    pub fn follow(&mut self, cfg: &ShellConfigV1) -> Option<ShellCustomPanelV1> {
        let asked = cfg.trial.is_some_and(|trial| trial.by().is_some());
        let now = cfg.tried().filter(|_| asked).copied();
        let kept = match (self.shown, now) {
            (Some(shown), None) => cfg.custom.contains(&shown).then_some(shown),
            _ => None,
        };
        self.shown = now;
        kept.filter(|panel| !panel.program.is_empty())
    }
}
