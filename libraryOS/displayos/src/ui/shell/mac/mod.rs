//! What the desktop shows of the external AIs that take part on the Mac: a
//! one-way copy of what the Mac's work server recorded.
//!
//! `lane` receives it, `words` says it and `draw` shows it. Everything here
//! is a pure function of the received facts and a clock. Nothing on this
//! side decides, approves or stops anything, and nothing is made up between
//! two frames: a copy that gets old is shown as old.

mod draw;
mod lane;
mod words;
pub(super) use words::provider_line as provider_label;

use super::format::{self, ShellText};
use super::snapshot::ShellSnapshotV1;
use libos_common::host_view::{HOST_VIEW_MAX_ROWS, HostViewFactsV1, HostViewSourceV1};

pub use draw::{
    ShellSeatFormV1, shell_mac_mark_pattern, shell_mac_mark_points, shell_mac_seat_form,
    shell_mac_wire,
};
pub(super) use draw::{
    draw_lamp, draw_mark, draw_sheet, fit, lamp_rect, sheet_last_first, sheet_rect,
};
pub use lane::{
    HOST_VIEW_READ_MAX, HostViewEventV1, HostViewIoErrorV1, HostViewIoV1, HostViewReceiverV1,
};
pub use words::{
    Ladder, Mark, Rung, Seat, SeatState, Seats, shell_mac_ask_note, shell_mac_ladder,
    shell_mac_lines, shell_mac_seats, shell_mac_sentence, shell_mac_shutdown_note,
};

/// True in a desktop that is built with the receiver (`run --desktop
/// --workbench`): only there does the top bar keep room for the mark.
pub const SHELL_MAC_LANE: bool =
    cfg!(not(target_arch = "wasm32")) && option_env!("KAGIROI_DESKTOP_HOST_VIEW").is_some();

/// Where the copy stands. Each state has one sentence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellMacLaneV1 {
    /// This desktop was started without the lane.
    #[default]
    Off,
    /// Another feature has the only way in.
    Busy,
    /// Nothing came yet.
    Listening,
    /// The newest frame is under 6 seconds old.
    Live,
    /// 6 to 30 seconds.
    Late,
    /// Over 30 seconds, or the sender said it ends.
    Lost,
    /// Frames of another run arrived: nothing more is taken this boot.
    OtherBoot,
}

/// What changed about the sender between two frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellMacChangeV1 {
    #[default]
    None,
    /// The same server was started again.
    Restarted,
    /// Another work server answers now.
    OtherServer,
}

/// The newest change the Mac recorded, in the bottom bar. Kept apart from
/// the desktop's own notices: what happened here and what the Mac recorded
/// never mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellMacNoticeV1 {
    pub text: MacText<96>,
    pub attention: bool,
    pub mark: Mark,
    /// When it was seen here, on the clock of `ShellSnapshotV1::uptime_ms`.
    pub at_ms: u64,
}

/// What the shell knows of the Mac's side when a snapshot is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellMacV1 {
    pub lane: ShellMacLaneV1,
    /// The user took the mark and the bottom bar's words away (`ai hide`).
    pub hidden: bool,
    /// Age of the newest frame.
    pub age_s: u32,
    /// Four characters that tell one run from another.
    pub run_code: u16,
    /// Where the Mac's page answers (`localhost:PORT`).
    pub port: u16,
    /// The Mac's clock at the newest frame, and its offset from UTC.
    pub host_unix_ms: u64,
    pub tz_offset_min: i16,
    /// When the Mac ends this desktop; 0 is unknown.
    pub session_ends_unix_ms: u64,
    pub change: ShellMacChangeV1,
    /// There was something to show the last time the server answered.
    pub shown: bool,
    pub facts: HostViewFactsV1,
    pub notice: Option<ShellMacNoticeV1>,
    /// When the newest frame came, on the clock of
    /// `ShellSnapshotV1::uptime_ms`; 0 before the first. The line of the
    /// copy's freshness runs down from here.
    pub frame_ms: u64,
    /// When something began to wait for the owner (`HostViewFactsV1::
    /// pending_applications` or `owner_step`) after nothing did; 0 when
    /// not seen arriving. The application's card comes up from here.
    pub asked_ms: u64,
    /// For each row of `facts`, when its connection came a step further
    /// (`HostViewRowV1::rung` rose), and when its record went on
    /// (`sequence` or `rung` rose); 0 when not seen happening.
    pub rung_ms: [u64; HOST_VIEW_MAX_ROWS],
    pub contact_ms: [u64; HOST_VIEW_MAX_ROWS],
}

impl ShellMacV1 {
    pub const OFF: Self = Self {
        lane: ShellMacLaneV1::Off,
        hidden: false,
        age_s: 0,
        run_code: 0,
        port: 0,
        host_unix_ms: 0,
        tz_offset_min: 0,
        session_ends_unix_ms: 0,
        change: ShellMacChangeV1::None,
        shown: false,
        facts: HostViewFactsV1::without_answer(HostViewSourceV1::NotRunning),
        notice: None,
        frame_ms: 0,
        asked_ms: 0,
        rung_ms: [0; HOST_VIEW_MAX_ROWS],
        contact_ms: [0; HOST_VIEW_MAX_ROWS],
    };

    /// The Mac's clock now: the newest frame's, and the time since.
    const fn now_unix_ms(&self) -> u64 {
        self.host_unix_ms + self.age_s as u64 * 1000
    }
}

/// Text of at most `N` bytes, cut at a character boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MacText<const N: usize> {
    len: u8,
    bytes: [u8; N],
}

impl<const N: usize> MacText<N> {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; N],
    };

    pub(super) fn of(args: core::fmt::Arguments<'_>) -> Self {
        let mut out = Self::EMPTY;
        let _ = core::fmt::Write::write_fmt(&mut out, args);
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

impl<const N: usize> core::fmt::Write for MacText<N> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for ch in text.chars() {
            let mut utf8 = [0u8; 4];
            let encoded = ch.encode_utf8(&mut utf8).as_bytes();
            let used = self.len as usize;
            if used + encoded.len() > N {
                // Nothing after the cut: the text stays a beginning.
                return Err(core::fmt::Error);
            }
            self.bytes[used..used + encoded.len()].copy_from_slice(encoded);
            self.len += encoded.len() as u8;
        }
        Ok(())
    }
}

impl<const N: usize> core::fmt::Debug for MacText<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// What the seats in the top bar read of a snapshot.
pub(super) fn lamp_state(snap: &ShellSnapshotV1) -> (Option<Seats>, super::widgets::Touch) {
    (
        shell_mac_seats(&snap.mac),
        snap.ui.touch(super::pointer::ShellHitV1::Mac),
    )
}

/// How long the copy's own movements take. A point of a mark lights up
/// when a record goes on; a line between two steps fills when a connection
/// came further; the step waited for beats; the freshness line runs down
/// between two frames, which come every two seconds.
pub(super) const TWINKLE_MS: u64 = 160;
pub(super) const FILL_MS: u64 = 520;
pub(super) const PULSE_MS: u64 = 1_600;
pub(super) const DRAIN_MS: u64 = 2_000;

/// True while something of the copy moves by itself at `now_ms` on the
/// motion clock: a point lights up, or what waits comes up.
pub fn shell_mac_stirs(mac: &ShellMacV1, now_ms: u64) -> bool {
    let within = |at: u64, len: u64| at != 0 && now_ms >= at && now_ms - at < len + 100;
    within(mac.asked_ms, super::motion::SHOW_MS)
        || mac.contact_ms.iter().any(|at| within(*at, TWINKLE_MS))
}

/// True while the seats in the top bar move by themselves.
pub(super) fn lamp_stirs(snap: &ShellSnapshotV1) -> bool {
    snap.anim_ms != 0
        && shell_mac_seats(&snap.mac).is_some()
        && shell_mac_stirs(&snap.mac, snap.anim_ms)
}

/// What the bottom bar reads of a snapshot.
pub(super) fn status_state(
    snap: &ShellSnapshotV1,
) -> (Option<(Mark, MacText<192>)>, Option<ShellMacNoticeV1>) {
    (shell_mac_sentence(&snap.mac), shown_notice(snap))
}

/// The Mac's newest change, while it is newer than the desktop's own newest
/// notice.
pub(super) fn shown_notice(snap: &ShellSnapshotV1) -> Option<ShellMacNoticeV1> {
    let notice = snap.mac.notice.filter(|_| !snap.mac.hidden)?;
    let newer = snap
        .notices
        .newest()
        .is_none_or(|own| notice.at_ms >= own.at_ms);
    newer.then_some(notice)
}

/// A number of seconds as the age of a copy: "12秒".
fn seconds(age_s: u32) -> ShellText {
    format::text(format_args!("{age_s}秒"))
}
