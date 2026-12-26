//! Bell pairs (FD-table migration stage 4c-1, `abi::poll_arm`): a doorbell
//! without bytes. A pair has two ends. Each end counts the descriptor-table
//! entries holding it (fork, dup, SCM_RIGHTS and exec keep them; close, exec
//! close-on-exec and exit drop them), the rings its peer sent that it has
//! not acknowledged, and the threads enrolled on it. Ringing an end raises
//! its peer's count and names the peer's enrolled threads to wake;
//! acknowledging an end takes its count. An end whose peer no table holds
//! reports a hang-up, and the peer's last release names the end's enrolled
//! threads to wake. Only a holder of an end rings or acknowledges it (the
//! adapter looks the end up in the caller's own table). What a ring means
//! (an eventfd's counter, a ring buffer's room) is the libOS's: no byte,
//! page or Linux value is read here. A ring may also set the peer's levels
//! (a network socket's readiness as NetworkOS publishes it, stage B4-2d):
//! the peer then reports those bits instead of its count, and its rings are
//! counted as edges. An end may be watched (a network socket's group end,
//! stage B4): the last release of a watched end is noted once for the
//! Kernel's own sweep (`take_watched_release`), which then learns which
//! bell it was from its own table.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// A watched end lost its last holder since the last look.
static WATCHED_RELEASE: AtomicBool = AtomicBool::new(false);

/// Whether a watched end lost its last holder since the last call.
pub(crate) fn take_watched_release() -> bool {
    WATCHED_RELEASE.swap(false, Ordering::AcqRel)
}

/// Note a watched release again (a sweep that could not finish).
pub(crate) fn note_watched_release() {
    WATCHED_RELEASE.store(true, Ordering::Release);
}

/// One end of a pair: the first and second numbers its creation returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    First,
    Second,
}

impl End {
    const fn index(self) -> usize {
        match self {
            Self::First => 0,
            Self::Second => 1,
        }
    }

    pub(crate) const fn peer(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }
}

#[derive(Debug, Default)]
struct Side {
    holders: usize,
    pending: u32,
    waiters: Vec<u32>,
    /// The readiness bits the peer last set (`abi::compat_connection::LEVEL_*_V1`).
    levels: Option<u32>,
    /// Rings that reached this end (wrapping): one edge each.
    rings: u32,
}

/// A pair of ends (the object both ends' descriptors share).
#[derive(Debug, Default)]
pub(crate) struct Bell {
    sides: [Side; 2],
    /// The end whose last release is noted.
    watched: Option<End>,
}

/// What an end reports to a judgment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Readiness {
    /// A ring of the peer not yet acknowledged.
    pub(crate) rung: bool,
    /// No table holds the peer.
    pub(crate) hung_up: bool,
    /// The levels the peer set, if any.
    pub(crate) levels: Option<u32>,
    /// Rings that reached the end (wrapping).
    pub(crate) rings: u32,
}

impl Readiness {
    /// A level publisher overrides the ring count, even with zero levels.
    /// Closing the last peer independently hangs up the retained end.
    pub(crate) fn poll_bits(self) -> u16 {
        use abi::compat_connection::{
            LEVEL_ERR_V1, LEVEL_HUP_V1, LEVEL_IN_V1, LEVEL_OUT_V1, LEVEL_RDHUP_V1,
        };
        use abi::poll_arm::{
            READY_ERR_V1, READY_HUP_V1, READY_READ_END_V1, READY_READ_V1, READY_WRITE_V1,
        };
        let mut bits = if self.hung_up { READY_HUP_V1 } else { 0 };
        if let Some(levels) = self.levels {
            for (level, fact) in [
                (LEVEL_IN_V1, READY_READ_V1),
                (LEVEL_OUT_V1, READY_WRITE_V1),
                (LEVEL_ERR_V1, READY_ERR_V1),
                (LEVEL_HUP_V1, READY_HUP_V1),
                (LEVEL_RDHUP_V1, READY_READ_END_V1),
            ] {
                if levels & level != 0 {
                    bits |= fact;
                }
            }
        } else if self.rung {
            bits |= READY_READ_V1;
        }
        bits
    }
}

/// A ring of an end whose peer no table holds: nothing changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PeerGone;

impl Bell {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn side(&self, end: End) -> &Side {
        &self.sides[end.index()]
    }

    fn side_mut(&mut self, end: End) -> &mut Side {
        &mut self.sides[end.index()]
    }

    /// One more table entry holds `end`.
    pub(crate) fn retain(&mut self, end: End) {
        let side = self.side_mut(end);
        side.holders = side.holders.saturating_add(1);
    }

    /// Note the last release of `end` from now on.
    pub(crate) fn watch(&mut self, end: End) {
        self.watched = Some(end);
    }

    /// One table entry of `end` less. When it was the last, the threads
    /// enrolled on the peer are returned to be woken: the peer now reports a
    /// hang-up. They stay enrolled (a copy is returned), as for a ring.
    pub(crate) fn release(&mut self, end: End) -> Vec<u32> {
        let side = self.side_mut(end);
        let was = side.holders;
        side.holders = was.saturating_sub(1);
        if was == 1 {
            if self.watched == Some(end) {
                WATCHED_RELEASE.store(true, Ordering::Release);
            }
            self.side(end.peer()).waiters.clone()
        } else {
            Vec::new()
        }
    }

    /// Ring `end`'s peer: one more unacknowledged ring there (saturating),
    /// and the threads enrolled on the peer to wake. Every ring wakes every
    /// enrolled thread, whatever the count holds already.
    pub(crate) fn ring(&mut self, end: End) -> Result<Vec<u32>, PeerGone> {
        self.ring_levels(end, None)
    }

    /// Ring `end`'s peer as `ring` does; with `levels`, the peer reports
    /// those bits from now on.
    pub(crate) fn ring_levels(
        &mut self,
        end: End,
        levels: Option<u32>,
    ) -> Result<Vec<u32>, PeerGone> {
        let peer = self.side_mut(end.peer());
        if peer.holders == 0 {
            return Err(PeerGone);
        }
        peer.pending = peer.pending.saturating_add(1);
        peer.rings = peer.rings.wrapping_add(1);
        if levels.is_some() {
            peer.levels = levels;
        }
        Ok(peer.waiters.clone())
    }

    /// `ring` without allocating (from a timer tick, stage B7-4): the first
    /// `out.len()` threads enrolled on the peer are copied into `out`; their
    /// count is returned.
    // Host test crates that include this file without `uevent.rs` leave it unused.
    pub(crate) fn ring_into(&mut self, end: End, out: &mut [u32]) -> Result<usize, PeerGone> {
        let peer = self.side_mut(end.peer());
        if peer.holders == 0 {
            return Err(PeerGone);
        }
        peer.pending = peer.pending.saturating_add(1);
        peer.rings = peer.rings.wrapping_add(1);
        let n = peer.waiters.len().min(out.len());
        out[..n].copy_from_slice(&peer.waiters[..n]);
        Ok(n)
    }

    /// Take `end`'s unacknowledged rings.
    pub(crate) fn ack(&mut self, end: End) -> u32 {
        core::mem::take(&mut self.side_mut(end).pending)
    }

    pub(crate) fn readiness(&self, end: End) -> Readiness {
        Readiness {
            rung: self.side(end).pending != 0,
            hung_up: self.side(end.peer()).holders == 0,
            levels: self.side(end).levels,
            rings: self.side(end).rings,
        }
    }

    /// Enroll thread `pid` on `end` (once).
    pub(crate) fn register(&mut self, end: End, pid: u32) {
        let waiters = &mut self.side_mut(end).waiters;
        if pid != 0 && !waiters.contains(&pid) {
            waiters.push(pid);
        }
    }

    pub(crate) fn unregister(&mut self, end: End, pid: u32) {
        if pid != 0 {
            self.side_mut(end).waiters.retain(|waiter| *waiter != pid);
        }
    }
}
