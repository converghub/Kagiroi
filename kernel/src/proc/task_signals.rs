//! Pending notifications and the one selected delivery of each task.
use abi::errno::{EBUSY, ESTALE};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use abi::signal_upcall::{SIGCHLD, TakenV1};

/// A group-directed event may be offered to multiple tasks, but belongs
/// to exactly one task after successful consumption.
pub(crate) struct Notice {
    info: TakenV1,
    claimed: AtomicBool,
}

impl Notice {
    pub(crate) fn new(record: abi::child_exit::RecordV1, uid: u32) -> Self {
        Self {
            info: TakenV1 {
                signo: SIGCHLD,
                code: record.kind as i32,
                pid: record.pid,
                uid,
                status: record.status,
                reserved: 0,
            },
            claimed: AtomicBool::new(false),
        }
    }

    pub(crate) fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn info(&self) -> TakenV1 {
        self.info
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PendingSignal {
    Fatal(u32),
    Handler {
        sig: u32,
        mask: u64,
        child: Option<TakenV1>,
    },
}

#[derive(Clone, Copy)]
struct Suspension<I> {
    identity: I,
    restore: u64,
    pending: Option<PendingSignal>,
}

/// Fate of an offered event after checking admission on the live state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    Queued,
    Discarded,
    Fatal,
}

/// Linux supplies its admissible signal set, default disposition and which
/// number carries a child event. The task owns the actual pending state,
/// temporary mask and selected delivery bound to its execution identity.
#[derive(Clone)]
pub(crate) struct TaskSignals<I> {
    mask: u64,
    handled: u64,
    ignored: u64,
    pending: u64,
    notice: Option<Arc<Notice>>,
    suspension: Option<Suspension<I>>,
}

impl<I: Copy + Eq> TaskSignals<I> {
    pub(crate) fn new() -> Self {
        Self {
            mask: 0,
            handled: 0,
            ignored: 0,
            pending: 0,
            notice: None,
            suspension: None,
        }
    }

    pub(crate) fn mask(&self) -> u64 {
        self.mask
    }

    pub(crate) fn replace_mask(&mut self, mask: u64) -> u64 {
        core::mem::replace(&mut self.mask, mask)
    }

    pub(crate) fn disposition_masks(&self) -> (u64, u64) {
        (self.handled, self.ignored)
    }

    pub(crate) fn reset_caught(&mut self) {
        self.handled = 0;
    }

    pub(crate) fn after_clone(&mut self) {
        self.pending = 0;
        self.notice = None;
        self.suspension = None;
    }

    pub(crate) fn set_disposition(
        &mut self,
        bit: u64,
        has_handler: bool,
        ignored: bool,
        discard: bool,
        carries_notice: bool,
    ) {
        self.handled = (self.handled & !bit) | if has_handler { bit } else { 0 };
        self.ignored = (self.ignored & !bit) | if ignored { bit } else { 0 };
        if discard {
            self.pending &= !bit;
            if carries_notice {
                self.notice = None;
            }
        }
    }

    pub(crate) fn handler_mask(&self, bit: u64) -> Option<u64> {
        (self.mask & bit == 0 && self.handled & bit != 0).then_some(self.mask)
    }

    /// Authorize against the same disposition and mask that will own the
    /// notification. A blocked event remains pending even if ignored now.
    pub(crate) fn offer(
        &mut self,
        bit: u64,
        forced: bool,
        default_fatal: bool,
        admit: impl FnOnce(bool) -> Result<(), isize>,
    ) -> Result<Offer, isize> {
        let handled = self.handled & bit != 0;
        admit(handled)?;
        if forced {
            return Ok(Offer::Fatal);
        }
        if handled || self.mask & bit != 0 {
            self.queue(bit);
            Ok(Offer::Queued)
        } else if self.ignored & bit != 0 || !default_fatal {
            Ok(Offer::Discarded)
        } else {
            Ok(Offer::Fatal)
        }
    }

    pub(crate) fn queue(&mut self, bit: u64) {
        self.pending |= bit;
    }

    pub(crate) fn queue_notice(&mut self, bit: u64, event: Option<&Arc<Notice>>) {
        if self.pending & bit == 0
            || self
                .notice
                .as_ref()
                .is_some_and(|n| n.claimed.load(Ordering::Acquire))
        {
            self.notice = event.cloned();
        }
        self.queue(bit);
    }

    pub(crate) fn discard_unrecorded(&mut self, bit: u64) {
        if self.notice.is_none() {
            self.pending &= !bit;
        }
    }

    pub(crate) fn peek(&self, set: u64) -> Option<u32> {
        let pending = self.pending & set;
        (pending != 0).then(|| pending.trailing_zeros() + 1)
    }

    pub(crate) fn take(
        &mut self,
        set: u64,
        notice_signo: u32,
    ) -> Option<(u32, Option<Arc<Notice>>)> {
        let sig = self.peek(set)?;
        self.pending &= !(1u64 << (sig - 1));
        let notice = if sig == notice_signo {
            self.notice.take()
        } else {
            None
        };
        Some((sig, notice))
    }

    /// A failed write must restore the pending bit. A newer notice installed
    /// while the lock was released must keep its place.
    pub(crate) fn restore(&mut self, sig: u32, notice: Option<Arc<Notice>>) {
        self.queue(1u64 << (sig - 1));
        if self.notice.is_none() {
            self.notice = notice;
        }
    }

    fn select_pending(
        &mut self,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> Option<PendingSignal> {
        while let Some((sig, notice)) = self.take(!self.mask & active, notice_signo) {
            let child = match notice {
                Some(notice) if notice.claim() => Some(notice.info()),
                Some(_) => continue,
                None => None,
            };
            let bit = 1u64 << (sig - 1);
            if self.handled & bit != 0 {
                return Some(PendingSignal::Handler {
                    sig,
                    mask: self.mask,
                    child,
                });
            }
            if self.ignored & bit == 0 && default_fatal(sig) {
                return Some(PendingSignal::Fatal(sig));
            }
        }
        None
    }

    pub(crate) fn suspend(
        &mut self,
        identity: I,
        begin_mask: Option<u64>,
        cancel: bool,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> Result<bool, isize> {
        if let Some(mask) = begin_mask {
            if self.suspension.is_some() {
                return Err(-EBUSY);
            }
            self.suspension = Some(Suspension {
                identity,
                restore: self.mask,
                pending: None,
            });
            self.mask = mask;
        }
        let mut wait = self
            .suspension
            .filter(|wait| wait.identity == identity)
            .ok_or(-ESTALE)?;
        if cancel {
            if wait.pending.is_some() {
                return Err(-EBUSY);
            }
            self.mask = wait.restore;
            self.suspension = None;
            return Ok(false);
        }
        if wait.pending.is_none() {
            wait.pending = self.select_pending(active, notice_signo, default_fatal);
            self.suspension = Some(wait);
        }
        Ok(wait.pending.is_some())
    }

    pub(crate) fn interrupt(
        &mut self,
        identity: I,
        restore: Option<u64>,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> bool {
        if let Some(wait) = self.suspension.filter(|wait| wait.identity == identity) {
            return wait.pending.is_some();
        }
        let Some(pending) = self.select_pending(active, notice_signo, default_fatal) else {
            return false;
        };
        self.suspension = Some(Suspension {
            identity,
            restore: restore.unwrap_or(self.mask),
            pending: Some(pending),
        });
        true
    }

    pub(crate) fn dequeue(
        &mut self,
        identity: I,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> Option<(PendingSignal, Option<u64>)> {
        let Some(wait) = self.suspension.filter(|wait| wait.identity == identity) else {
            return self
                .select_pending(active, notice_signo, default_fatal)
                .map(|event| (event, None));
        };
        let pending = wait
            .pending
            .or_else(|| self.select_pending(active, notice_signo, default_fatal))?;
        self.suspension = None;
        self.mask = wait.restore;
        Some((pending, Some(wait.restore)))
    }
}
