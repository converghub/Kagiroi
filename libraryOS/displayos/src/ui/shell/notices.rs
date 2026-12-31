//! Notices: short messages about something that happened, shown in the
//! bottom bar so that nobody has to watch for it.
//!
//! The newest notice stands in the bar until a newer one replaces it or the
//! notices are cleared; it is drawn in full ink while it is fresh and stays
//! readable, dimmer, with its age afterwards. The last few are kept, newest
//! first. Where notices come from is the caller's business (`ui::shell_feed`):
//! the `notify` command, windows opening and closing, and the shell itself.

extern crate alloc;

use alloc::vec::Vec;
use core::fmt;

use super::format::{self, ShellText};
use super::snapshot::ShellWindowV1;
use super::theme::{ShellRgbV1, ShellThemeV1};

/// Notices kept.
pub const SHELL_MAX_NOTICES: usize = 4;
/// How long a notice counts as fresh.
pub const SHELL_NOTICE_FRESH_MS: u64 = 8_000;

/// Bytes of a notice's words: 48 Japanese characters, the two lines of a
/// card (`toasts.rs`). At 72 a sentence of the Mac's was cut in the store
/// and its card showed one line where two were meant.
const TEXT_CAPACITY: usize = 144;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellNoticeKindV1 {
    Info,
    Ok,
    Attention,
}

impl ShellNoticeKindV1 {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Ok => "ok",
            Self::Attention => "warn",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Info, Self::Ok, Self::Attention]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    /// The color it is told in; `live` is that of what is live.
    pub(super) fn color(self, th: &ShellThemeV1, live: ShellRgbV1) -> ShellRgbV1 {
        match self {
            Self::Info => live,
            Self::Ok => th.ok,
            Self::Attention => th.attention,
        }
    }
}

/// The words of a notice. Longer text is cut at a character boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellNoticeTextV1 {
    len: u8,
    bytes: [u8; TEXT_CAPACITY],
}

impl ShellNoticeTextV1 {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; TEXT_CAPACITY],
    };

    /// The text with control characters dropped and blanks at its ends
    /// removed, cut to the capacity: a cut text ends with "…".
    pub fn new(s: &str) -> Self {
        const MORE: &str = "…";
        let mut out = Self::EMPTY;
        let mut cut = false;
        for ch in s.trim().chars().filter(|ch| !ch.is_control()) {
            let mut utf8 = [0u8; 4];
            let encoded = ch.encode_utf8(&mut utf8).as_bytes();
            let used = out.len as usize;
            if used + encoded.len() > TEXT_CAPACITY {
                cut = true;
                break;
            }
            out.bytes[used..used + encoded.len()].copy_from_slice(encoded);
            out.len += encoded.len() as u8;
        }
        if cut {
            // Room for the mark, at a character boundary.
            let mut len = out.len as usize;
            while len + MORE.len() > TEXT_CAPACITY
                || (len > 0 && len < TEXT_CAPACITY && out.bytes[len] & 0xC0 == 0x80)
            {
                len -= 1;
            }
            out.bytes[len..len + MORE.len()].copy_from_slice(MORE.as_bytes());
            out.len = (len + MORE.len()) as u8;
        }
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl fmt::Debug for ShellNoticeTextV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// Where "開く" on a notice's card goes: the view or the sheet that says
/// more about what happened. `Nothing` for a notice that has no such place;
/// its card holds the words alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellNoticeOpenV1 {
    #[default]
    Nothing,
    /// The copy of what the Mac recorded about the external AIs.
    Mac,
    /// The settings view.
    Settings,
    /// The updates view: what arrived and what became of it.
    Update,
    /// The update that waits under this confirmation goes in ("入れる").
    UpdateApply(u64),
    /// A window, by its id: it comes to the front with the keyboard.
    Window(u16),
    /// A program that fell, by its launch: it opens again. `back` is the
    /// generation before the one that brought this version of it (true: of
    /// the person's own packages), when nothing else changed with it.
    Again {
        launch: u64,
        back: Option<(bool, u64)>,
    },
    /// What had its window open before the restart opens again.
    Reopen,
    /// A program, by its launch: it opens again with the data its version had.
    OldData(u64),
    /// The last picture of the screen, among the person's files.
    Picture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellNoticeV1 {
    pub kind: ShellNoticeKindV1,
    pub text: ShellNoticeTextV1,
    /// When it happened, on the clock of `ShellSnapshotV1::uptime_ms`.
    pub at_ms: u64,
    /// What its card opens.
    pub open: ShellNoticeOpenV1,
}

impl ShellNoticeV1 {
    pub const EMPTY: Self = Self {
        kind: ShellNoticeKindV1::Info,
        text: ShellNoticeTextV1::EMPTY,
        at_ms: 0,
        open: ShellNoticeOpenV1::Nothing,
    };

    pub fn new(kind: ShellNoticeKindV1, text: &str, at_ms: u64) -> Self {
        Self {
            kind,
            text: ShellNoticeTextV1::new(text),
            at_ms,
            open: ShellNoticeOpenV1::Nothing,
        }
    }

    /// The notice with `open` as what its card opens.
    pub const fn opening(mut self, open: ShellNoticeOpenV1) -> Self {
        self.open = open;
        self
    }

    /// True while the notice is new enough to be drawn in full ink.
    pub const fn is_fresh(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.at_ms) < SHELL_NOTICE_FRESH_MS
    }
}

/// The kept notices, newest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellNoticesV1 {
    count: u8,
    items: [ShellNoticeV1; SHELL_MAX_NOTICES],
}

impl ShellNoticesV1 {
    pub const EMPTY: Self = Self {
        count: 0,
        items: [ShellNoticeV1::EMPTY; SHELL_MAX_NOTICES],
    };

    /// The notices with `notice` as the newest; the oldest gives way when
    /// all places are taken. A notice without words changes nothing.
    pub fn pushed(mut self, notice: ShellNoticeV1) -> Self {
        if notice.text.is_empty() {
            return self;
        }
        self.items.copy_within(..SHELL_MAX_NOTICES - 1, 1);
        self.items[0] = notice;
        self.count = (self.count + 1).min(SHELL_MAX_NOTICES as u8);
        self
    }

    pub fn as_slice(&self) -> &[ShellNoticeV1] {
        &self.items[..self.count as usize]
    }

    pub fn newest(&self) -> Option<&ShellNoticeV1> {
        self.as_slice().first()
    }
}

/// What a notice tells first, and what it adds to it: a second sentence,
/// what follows a colon, or what stands in brackets at its end. The first
/// is a title, and goes without a full stop.
pub(super) fn told(text: &str) -> (&str, Option<&str>) {
    let text = text.trim();
    let plain = |words: &'_ str| words.trim().trim_end_matches('。').len();
    let mut depth = 0u32;
    // Where the last bracket opened that belongs to nothing around it.
    let mut opened = None;
    for (at, ch) in text.char_indices() {
        let after = at + ch.len_utf8();
        match ch {
            '（' | '「' | '(' => {
                if depth == 0 {
                    opened = (ch == '（').then_some(at);
                }
                depth += 1;
            }
            '）' | '」' | ')' => depth = depth.saturating_sub(1),
            '。' if depth == 0 => {
                let rest = text[after..].trim();
                if !rest.is_empty() {
                    return (&text[..at], Some(rest));
                }
            }
            ':' | '：' if depth == 0 => {
                // A colon inside a time or a path is not one.
                let rest = &text[after..];
                let ends = ch == '：' || rest.starts_with(' ');
                if ends && !rest.trim().is_empty() {
                    return (text[..at].trim(), Some(rest.trim()));
                }
            }
            _ => {}
        }
    }
    if let Some(at) = opened.filter(|at| *at > 0)
        && let Some(inside) = text[at + '（'.len_utf8()..].strip_suffix('）')
        && inside.chars().count() > 3
    {
        return (text[..at].trim(), Some(inside));
    }
    (&text[..plain(text)], None)
}

/// How long ago, in the shortest unit that says it: "4 秒前", "12 分前".
pub(super) fn age(ms: u64) -> ShellText {
    let s = ms / 1000;
    match s {
        0..60 => format::text(format_args!("{s} 秒前")),
        60..3600 => format::text(format_args!("{} 分前", s / 60)),
        _ => format::text(format_args!("{} 時間前", s / 3600)),
    }
}

/// The notices for what changed between two window lists: one for every
/// window that came and one for every window that went, by id. A window
/// without a title is not announced.
pub fn shell_window_notices(
    before: &[ShellWindowV1],
    after: &[ShellWindowV1],
    now_ms: u64,
) -> Vec<ShellNoticeV1> {
    let mut out = Vec::new();
    let mut announce = |what: &str, window: &ShellWindowV1, open: ShellNoticeOpenV1| {
        if !window.title.is_empty() {
            let text = format::text(format_args!("{what}: {}", window.title));
            out.push(
                ShellNoticeV1::new(ShellNoticeKindV1::Info, text.as_str(), now_ms).opening(open),
            );
        }
    };
    // A window that came can be brought to the front; one that went has
    // nothing left to open.
    for window in after {
        if !before.iter().any(|w| w.id == window.id) {
            announce("開きました", window, ShellNoticeOpenV1::Window(window.id));
        }
    }
    for window in before {
        if !after.iter().any(|w| w.id == window.id) {
            announce("閉じました", window, ShellNoticeOpenV1::Nothing);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::told;

    #[test]
    fn a_notice_is_a_title_and_what_it_adds() {
        for (text, first, more) in [
            ("保存しました", "保存しました", None),
            ("保存しました。", "保存しました", None),
            (
                "メモ 2.0 が止まりました（使えないメモリに触れた）",
                "メモ 2.0 が止まりました",
                Some("使えないメモリに触れた"),
            ),
            (
                "メモが止まりました（終了 139（使えないメモリ。または番号））",
                "メモが止まりました",
                Some("終了 139（使えないメモリ。または番号）"),
            ),
            (
                "ドックを隠しました。ホームの何もない所を右クリックすると戻せます",
                "ドックを隠しました",
                Some("ホームの何もない所を右クリックすると戻せます"),
            ),
            (
                "画面を「画面の写し」に残しました: 20261230-2041.png",
                "画面を「画面の写し」に残しました",
                Some("20261230-2041.png"),
            ),
            ("20:41 に始めます", "20:41 に始めます", None),
            ("パネルを置きました（2）", "パネルを置きました（2）", None),
            ("（下書き）を消しました", "（下書き）を消しました", None),
            ("「A。B」を開きました", "「A。B」を開きました", None),
        ] {
            assert_eq!(told(text), (first, more), "{text}");
        }
    }
}
