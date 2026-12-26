//! Receives HostView V1 from the UART under the kernel's exclusive lease,
//! and keeps what it says. A host test drives it with a fake UART.

use libos_common::host_view::{
    HOST_VIEW_MAX_ROWS, HostViewDecoderV1, HostViewFactsV1, HostViewFrameV1, HostViewHeaderV1,
    HostViewKindV1, HostViewSourceV1, HostViewStepV1,
};

use super::words;
use super::{ShellMacChangeV1, ShellMacLaneV1, ShellMacNoticeV1, ShellMacV1};

/// Bytes read in one step, so that one step of the shell loop stays short.
pub const HOST_VIEW_READ_MAX: usize = 512;
/// How often the UART is looked at: between frames, and inside one.
const IDLE_MS: u64 = 250;
const OPEN_MS: u64 = 4;
/// A frame that began this long ago and did not end is dropped.
const PARTIAL_MS: u64 = 3_000;
/// The legacy keyboard poller may be reading at the moment of the request:
/// asked again a few times, then never.
const ACQUIRE_TRIES: u8 = 40;
const ACQUIRE_MS: u64 = 25;
const LATE_MS: u64 = 6_000;
const LOST_MS: u64 = 30_000;
/// How long the sheet says that the server was started again.
const RESTARTED_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostViewIoErrorV1 {
    /// Not now; asking again is sensible.
    WouldBlock,
    Failed,
}

/// The UART lease, and the line that tells the launcher to begin.
pub trait HostViewIoV1 {
    fn available(&mut self) -> bool;
    fn acquire(&mut self) -> Result<u32, HostViewIoErrorV1>;
    fn read(&mut self, token: u32, out: &mut [u8]) -> Result<usize, HostViewIoErrorV1>;
    fn release(&mut self, token: u32);
}

/// What a step came to, for the structured record of this boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostViewEventV1 {
    /// The first frame was accepted for display.
    First,
    /// The copy stopped being renewed.
    Stale,
    /// Frames of another run arrived and are not taken.
    Refused,
}

#[derive(Clone, Copy)]
enum Phase {
    Unstarted,
    Acquiring(u8),
    Open(u32),
    /// Holds the lease and reads nothing any more.
    Stopped(u32),
    Closed(ShellMacLaneV1),
}

pub struct HostViewReceiverV1 {
    phase: Phase,
    due_ms: u64,
    decoder: HostViewDecoderV1,
    opened_ms: u64,
    /// The run and session of this boot, from the first valid frame.
    pin: Option<([u8; 16], [u8; 16])>,
    header: Option<HostViewHeaderV1>,
    last_frame_ms: u64,
    ended: bool,
    /// The facts of the newest snapshot, and since when they are a baseline
    /// that the next snapshot's changes are told against.
    facts: Option<HostViewFactsV1>,
    /// Which server, and which start of it, answered last.
    server: Option<([u8; 8], [u8; 8])>,
    shown: bool,
    change: ShellMacChangeV1,
    changed_ms: u64,
    stale_told: bool,
    ending_told: bool,
    hidden: bool,
    notice: Option<ShellMacNoticeV1>,
    /// When the owner began to be waited for, and when each row's
    /// connection and record went on (`ShellMacV1`).
    asked_ms: u64,
    rung_ms: [u64; HOST_VIEW_MAX_ROWS],
    contact_ms: [u64; HOST_VIEW_MAX_ROWS],
    /// Frames and bytes that were not taken.
    pub refused: u32,
}

impl Default for HostViewReceiverV1 {
    fn default() -> Self {
        Self::new()
    }
}

impl HostViewReceiverV1 {
    pub const fn new() -> Self {
        Self {
            phase: Phase::Unstarted,
            due_ms: 0,
            decoder: HostViewDecoderV1::new(),
            opened_ms: 0,
            pin: None,
            header: None,
            last_frame_ms: 0,
            ended: false,
            facts: None,
            server: None,
            shown: false,
            change: ShellMacChangeV1::None,
            changed_ms: 0,
            stale_told: false,
            ending_told: false,
            hidden: false,
            notice: None,
            asked_ms: 0,
            rung_ms: [0; HOST_VIEW_MAX_ROWS],
            contact_ms: [0; HOST_VIEW_MAX_ROWS],
            refused: 0,
        }
    }

    /// One step. When to come again, and what happened.
    pub fn tick<I: HostViewIoV1>(
        &mut self,
        now_ms: u64,
        io: &mut I,
    ) -> (Option<u64>, Option<HostViewEventV1>) {
        if now_ms < self.due_ms {
            return (Some(self.due_ms), None);
        }
        let mut event = None;
        let wait = match self.phase {
            Phase::Unstarted if !io.available() => {
                self.phase = Phase::Closed(ShellMacLaneV1::Off);
                None
            }
            Phase::Unstarted => self.acquire(0, io),
            Phase::Acquiring(tries) => self.acquire(tries, io),
            Phase::Open(token) => self.receive(token, now_ms, io, &mut event),
            Phase::Stopped(_) | Phase::Closed(_) => None,
        };
        if event.is_none() {
            event = self.note_stale(now_ms);
        }
        let due = wait.map(|ms| now_ms.saturating_add(ms));
        self.due_ms = due.unwrap_or(0);
        (due, event)
    }

    fn acquire<I: HostViewIoV1>(&mut self, tries: u8, io: &mut I) -> Option<u64> {
        match io.acquire() {
            Ok(token) => {
                self.phase = Phase::Open(token);
                Some(OPEN_MS)
            }
            Err(HostViewIoErrorV1::WouldBlock) if tries < ACQUIRE_TRIES => {
                self.phase = Phase::Acquiring(tries + 1);
                Some(ACQUIRE_MS)
            }
            Err(_) => {
                self.phase = Phase::Closed(ShellMacLaneV1::Busy);
                None
            }
        }
    }

    fn receive<I: HostViewIoV1>(
        &mut self,
        token: u32,
        now_ms: u64,
        io: &mut I,
        event: &mut Option<HostViewEventV1>,
    ) -> Option<u64> {
        let mut bytes = [0u8; HOST_VIEW_READ_MAX];
        let read = match io.read(token, &mut bytes) {
            Ok(read) => read.min(bytes.len()),
            Err(HostViewIoErrorV1::WouldBlock) => 0,
            Err(HostViewIoErrorV1::Failed) => {
                self.phase = Phase::Closed(ShellMacLaneV1::Busy);
                return None;
            }
        };
        let was_open = self.decoder.is_open();
        for byte in &bytes[..read] {
            match self.decoder.push(*byte) {
                None => {}
                Some(Err(_)) => self.refused = self.refused.saturating_add(1),
                Some(Ok(frame)) => {
                    if let Some(happened) = self.take(&frame, now_ms) {
                        *event = Some(happened);
                    }
                    if let Phase::Stopped(_) = self.phase {
                        self.decoder.reset();
                        return None;
                    }
                }
            }
        }
        if !self.decoder.is_open() {
            return Some(if read == bytes.len() {
                OPEN_MS
            } else {
                IDLE_MS
            });
        }
        if !was_open {
            self.opened_ms = now_ms;
        } else if now_ms.saturating_sub(self.opened_ms) >= PARTIAL_MS {
            self.decoder.reset();
            self.refused = self.refused.saturating_add(1);
            return Some(IDLE_MS);
        }
        Some(OPEN_MS)
    }

    /// Takes one whole frame, or leaves it.
    fn take(&mut self, frame: &HostViewFrameV1, now_ms: u64) -> Option<HostViewEventV1> {
        let header = frame.header;
        let pin = (header.run_tag, header.view_session);
        match self.pin {
            Some(known) if known != pin => {
                if let Phase::Open(token) = self.phase {
                    self.phase = Phase::Stopped(token);
                }
                self.facts = None;
                self.asked_ms = 0;
                self.notice = None;
                return Some(HostViewEventV1::Refused);
            }
            // An old frame, or one that was seen already.
            Some(_) if self.header.is_some_and(|last| header.seq <= last.seq) => {
                self.refused = self.refused.saturating_add(1);
                return None;
            }
            _ => {}
        }
        let first = self.pin.is_none();
        if let Some(old) = self.header {
            if header.boot_epoch < old.boot_epoch {
                return None;
            }
            if header.boot_epoch > old.boot_epoch {
                self.facts = None;
                self.asked_ms = 0;
                self.notice = None;
                self.server = None;
                self.ending_told = false;
                self.shown = false;
            }
        }
        self.pin = Some(pin);
        let gap_ms = now_ms.saturating_sub(self.last_frame_ms);
        self.header = Some(header);
        self.last_frame_ms = now_ms;
        self.ended = header.kind == HostViewKindV1::Bye;
        if !self.ended {
            self.stale_told = false;
        }
        if let Some(facts) = frame.facts {
            self.take_facts(facts, gap_ms, now_ms);
        }
        self.note_ending(now_ms);
        first.then_some(HostViewEventV1::First)
    }

    fn take_facts(&mut self, facts: HostViewFactsV1, gap_ms: u64, now_ms: u64) {
        let before = self.facts.replace(facts);
        self.note_steps(before.as_ref(), &facts, now_ms);
        if facts.source != HostViewSourceV1::Reachable {
            return;
        }
        let server = (facts.installation_tag, facts.generation_tag);
        let same = match self.server.replace(server) {
            Some((installation, _)) if installation != server.0 => {
                self.change = ShellMacChangeV1::OtherServer;
                false
            }
            Some((_, generation)) if generation != server.1 => {
                if self.change != ShellMacChangeV1::OtherServer {
                    self.change = ShellMacChangeV1::Restarted;
                    self.changed_ms = now_ms;
                }
                false
            }
            known => known.is_some(),
        };
        self.ending_told &= same;
        // The first frame, one after a long gap or after an answer that was
        // none, and one of another server or start set what later changes
        // are told against, and tell none themselves.
        let baseline = before
            .filter(|last| same && gap_ms <= LOST_MS && last.source == HostViewSourceV1::Reachable);
        if let Some(last) = baseline
            && let Some(notice) = words::notice_between(&last, &facts, now_ms)
        {
            self.notice = Some(notice);
        }
        self.shown = words::something_to_show(&facts);
    }

    /// Once per start of the server: that it ends soon.
    /// When the owner began to be waited for, and which rows came a step
    /// further or went on with their record, between two snapshots.
    fn note_steps(
        &mut self,
        before: Option<&HostViewFactsV1>,
        after: &HostViewFactsV1,
        now_ms: u64,
    ) {
        let reachable = |facts: &&HostViewFactsV1| facts.source == HostViewSourceV1::Reachable;
        let before = before.filter(reachable);
        let asked_before = before.is_some_and(words::asks);
        self.asked_ms = match (asked_before, reachable(&after) && words::asks(after)) {
            (_, false) => 0,
            (false, true) => now_ms,
            (true, true) => self.asked_ms,
        };
        let (old_rung, old_contact) = (self.rung_ms, self.contact_ms);
        self.rung_ms = [0; HOST_VIEW_MAX_ROWS];
        self.contact_ms = [0; HOST_VIEW_MAX_ROWS];
        let Some(before) = before else {
            return;
        };
        for (at, row) in after.rows().iter().enumerate() {
            let was = before
                .rows()
                .iter()
                .position(|old| row.row_key != [0; 8] && old.row_key == row.row_key);
            let Some(was) = was else {
                // A permit that came while the copy was watched: it came a
                // step further, from nothing.
                self.rung_ms[at] = now_ms;
                continue;
            };
            let old = &before.rows()[was];
            self.rung_ms[at] = if row.rung > old.rung {
                now_ms
            } else {
                old_rung[was]
            };
            self.contact_ms[at] = if row.rung > old.rung || row.sequence > old.sequence {
                now_ms
            } else {
                old_contact[was]
            };
        }
    }

    fn note_ending(&mut self, now_ms: u64) {
        let (Some(header), Some(facts)) = (self.header, self.facts) else {
            return;
        };
        if self.ending_told || facts.source != HostViewSourceV1::Reachable {
            return;
        }
        let Some(left_ms) = facts
            .generation_ends_unix_ms
            .checked_sub(header.host_unix_ms)
        else {
            return;
        };
        // Told between five minutes and one, so that a server that was
        // already about to end when the desktop started tells nothing late.
        if (60_000..=300_000).contains(&left_ms) {
            self.ending_told = true;
            self.notice = Some(words::ending_notice(left_ms, now_ms));
        }
    }

    /// Once per silence: that nothing comes any more.
    fn note_stale(&mut self, now_ms: u64) -> Option<HostViewEventV1> {
        if self.stale_told || self.lane(now_ms) != ShellMacLaneV1::Lost {
            return None;
        }
        self.stale_told = true;
        if self.shown {
            self.notice = Some(words::stale_notice(now_ms));
        }
        Some(HostViewEventV1::Stale)
    }

    fn lane(&self, now_ms: u64) -> ShellMacLaneV1 {
        match self.phase {
            Phase::Closed(lane) => return lane,
            Phase::Stopped(_) => return ShellMacLaneV1::OtherBoot,
            Phase::Unstarted | Phase::Acquiring(_) | Phase::Open(_) => {}
        }
        if self.facts.is_none() {
            return ShellMacLaneV1::Listening;
        }
        match now_ms.saturating_sub(self.last_frame_ms) {
            _ if self.ended => ShellMacLaneV1::Lost,
            age if age < LATE_MS => ShellMacLaneV1::Live,
            age if age <= LOST_MS => ShellMacLaneV1::Late,
            _ => ShellMacLaneV1::Lost,
        }
    }

    /// Gives the UART back to a feature that needs it. The copy ends for
    /// this boot.
    pub fn hand_over<I: HostViewIoV1>(&mut self, io: &mut I) {
        if let Phase::Open(token) | Phase::Stopped(token) = self.phase {
            io.release(token);
        }
        if !matches!(self.phase, Phase::Closed(_)) {
            *self = Self {
                phase: Phase::Closed(ShellMacLaneV1::Busy),
                refused: self.refused,
                ..Self::new()
            };
        }
    }

    /// Takes the mark and the bottom bar's words away, or brings them back.
    /// For this boot only; what is received goes on.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    /// What the shell shows now.
    pub fn view(&self, now_ms: u64) -> ShellMacV1 {
        let lane = self.lane(now_ms);
        let Some(header) = self.header else {
            return ShellMacV1 {
                lane,
                hidden: self.hidden,
                ..ShellMacV1::OFF
            };
        };
        let age_ms = now_ms.saturating_sub(self.last_frame_ms);
        let restarted_long_ago = self.change == ShellMacChangeV1::Restarted
            && now_ms.saturating_sub(self.changed_ms) >= RESTARTED_MS;
        ShellMacV1 {
            lane,
            hidden: self.hidden,
            age_s: (age_ms / 1000).min(u64::from(u32::MAX)) as u32,
            run_code: header.run_code(),
            port: header.workbench_port,
            host_unix_ms: header.host_unix_ms,
            tz_offset_min: header.tz_offset_min,
            session_ends_unix_ms: header.session_ends_unix_ms,
            change: if restarted_long_ago {
                ShellMacChangeV1::None
            } else {
                self.change
            },
            shown: self.shown,
            facts: self.facts.unwrap_or(ShellMacV1::OFF.facts),
            notice: self.notice,
            frame_ms: self.last_frame_ms,
            asked_ms: self.asked_ms,
            rung_ms: self.rung_ms,
            contact_ms: self.contact_ms,
        }
    }
}

/// The steps that mean the owner has something to look at on the Mac. That
/// the server ends is told apart.
pub(super) const fn waits(step: HostViewStepV1) -> bool {
    !matches!(
        step,
        HostViewStepV1::None | HostViewStepV1::GenerationEnding
    )
}
