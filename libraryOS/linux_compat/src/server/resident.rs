//! A single admitted server owns the file descriptions, all rings, the
//! waitset and the queue cursor. Only a complete polling round is replaceable.
use super::{Error, LinuxCompatServer, Result, store_window};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use libos_common::resident;

static COMPAT_PEER: AtomicBool = AtomicBool::new(false);
static POLLS: AtomicU64 = AtomicU64::new(0);
static SKIPS: AtomicU64 = AtomicU64::new(0);

pub(super) fn execution() -> Option<super::file_trial::Execution> {
    Some(super::file_trial::Execution {
        image: resident::executing() as u8,
        code: resident::text_digest()?,
        polls: POLLS.load(Ordering::Relaxed),
        skipped: SKIPS.load(Ordering::Relaxed),
        probed: store_window::probed(),
    })
}

pub(super) fn select(peer: bool) {
    COMPAT_PEER.store(peer, Ordering::Release);
}

pub(super) struct Driver {
    peer: bool,
}

struct Round<'a> {
    first: &'a mut usize,
    result: Option<Result<bool>>,
}

impl Driver {
    pub(super) fn new() -> Result<Self> {
        if !cfg!(debug_assertions) || !resident::ready() {
            return Err(Error::InvalidArgument);
        }
        Ok(Self { peer: false })
    }

    pub(super) fn poll(&mut self, server: &LinuxCompatServer, first: &mut usize) -> Result<bool> {
        let mut round = Round {
            first,
            result: None,
        };
        // SAFETY: Both binaries use the very same server library. The
        // shared server and this unique round stay borrowed until return.
        if !unsafe {
            resident::invoke(
                self.peer,
                core::ptr::from_ref(server).cast_mut().cast(),
                core::ptr::from_mut(&mut round).cast(),
            )
        } {
            return Err(Error::InvalidArgument);
        }
        let worked = round.result.ok_or(Error::InvalidArgument)??;
        self.peer = COMPAT_PEER.load(Ordering::Acquire);
        Ok(worked)
    }
}

/// # Safety
/// Only the linked Driver may pass these pointers, once per round. The
/// server is shared and read as such, despite the opaque entry signature.
pub unsafe fn resident_turn(owner: *mut (), step: *mut ()) {
    // SAFETY: synchronous reborrows of the two disjoint driver arguments.
    let (server, round) = unsafe {
        (
            &*owner.cast::<LinuxCompatServer>(),
            &mut *step.cast::<Round<'_>>(),
        )
    };
    assert!(round.result.is_none(), "duplicate LinuxCompat round");
    POLLS.fetch_add(1, Ordering::Relaxed);
    round.result = Some(server.serve_round(round.first));
}

/// The window can be offered late. Only the completed one-shot probe can
/// make both mapping locks redundant, never a timeout or an absent offer.
pub(super) fn probe() {
    if resident::executing() == 2 && store_window::probed() {
        SKIPS.fetch_add(1, Ordering::Relaxed);
    } else {
        store_window::probe_once();
    }
}
