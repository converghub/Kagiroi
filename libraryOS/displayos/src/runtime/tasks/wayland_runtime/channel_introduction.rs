//! Match each shared-ring client to its own spawn response. A prior or
//! unrelated spawn must not lend its PID to a different set of pages.

use alloc::vec::Vec;
use core::num::NonZeroU32;

struct Introduction<T> {
    trace: u64,
    deadline_ms: u64,
    channel: T,
    result: Option<Option<NonZeroU32>>,
}

pub(crate) struct Introductions<T>(Vec<Introduction<T>>);

impl<T> Introductions<T> {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    /// Called before publishing the spawn. The queue supplies a unique trace;
    /// the pre-reserved channel slot bounds the number of entries.
    pub(crate) fn expect(&mut self, trace: u64, deadline_ms: u64, channel: T) {
        self.0.push(Introduction {
            trace,
            deadline_ms,
            channel,
            result: None,
        });
    }

    /// The caller has already validated the exact in-flight spawn response.
    /// A failed response still closes the introduction, without a peer.
    pub(crate) fn complete(&mut self, trace: u64, now_ms: u64, peer: Option<NonZeroU32>) {
        if let Some(entry) = self.0.iter_mut().find(|entry| entry.trace == trace)
            && entry.result.is_none()
        {
            entry.result = Some(if now_ms < entry.deadline_ms {
                peer
            } else {
                None
            });
        }
    }

    /// The Wayland loop adopts or releases the mapping after dropping the
    /// ledger lock, not in the spawn queue's response-processing critical section.
    pub(crate) fn drain(&mut self, now_ms: u64) -> Vec<(T, Option<NonZeroU32>)> {
        self.0
            .extract_if(.., |entry| {
                entry.result.is_some() || now_ms >= entry.deadline_ms
            })
            .map(|entry| (entry.channel, entry.result.flatten()))
            .collect()
    }
}
