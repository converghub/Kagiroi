//! Only an admitted reader trial may hold up the middle of a fixed command.
//! Bind the pause to one status on the same channel after eight new reads.
use abi::klog2::{KlogReaderStreamV1 as Mark, KlogStorageReaderObservedV1 as Control};
use abi::storage::reader::{ReaderOutcomeV1, ReaderStateV1};
use abi::storage_channel::{STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1 as NS, file_name_digest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub(crate) generation: u8,
    pub(crate) job: u64,
    pub(crate) child: u32,
    pub(crate) nonce: [u8; 16],
    pub(crate) request_seq: u64,
}

#[derive(Default)]
pub(super) struct Screen {
    binding: Option<(u64, [u8; 32])>,
    baseline: Option<ReaderStateV1>,
    last: u64,
    pending: Option<Ticket>,
    releases: u32,
    failed: bool,
}

impl Screen {
    pub(super) fn observe(
        &mut self,
        row: &Control,
        g: u32,
        first: Option<Mark>,
        waiting: bool,
    ) -> bool {
        if self.failed || g >= 4 {
            return false;
        }
        let channel = (row.channel_generation, row.attach_receipt_digest);
        if !waiting
            || first.is_none()
            || channel.0 == 0
            || channel.1 == [0; 32]
            || self.binding.is_some_and(|saved| saved != channel)
            || row.request_seq <= self.last
            || self.pending.is_some()
        {
            self.failed = true;
            return false;
        }
        self.binding = Some(channel);
        self.last = row.request_seq;
        let ReaderOutcomeV1::State(state) = row.outcome else {
            return false;
        };
        let status = row.command_digest == file_name_digest(NS, b"status");
        if state.faults != 0 || (state.module_digest != [0; 32]) != (state.generation % 2 == 1) {
            self.failed = true;
            return false;
        }
        if self.baseline.is_none() && status && g == 0 && state.generation == 0 {
            self.baseline = Some(state);
            return false;
        }
        let Some(base) = self.baseline else {
            self.failed = true;
            return false;
        };
        if status
            && state.generation == u64::from(g)
            && self.releases == g
            && state.generation == base.generation
            && state.module_digest == base.module_digest
            && state.original_reads.checked_sub(base.original_reads)
                == Some(if g % 2 == 0 { 8 } else { 0 })
            && state.candidate_reads.checked_sub(base.candidate_reads)
                == Some(if g % 2 == 1 { 8 } else { 0 })
        {
            if let Some(mark) = first {
                self.pending = Some(Ticket {
                    job: mark.job,
                    child: mark.pid,
                    nonce: mark.nonce,
                    generation: g as u8 + 1,
                    request_seq: row.request_seq,
                });
            }
            return false;
        }
        if !status && state.generation == u64::from(g) + 1 && self.releases == g + 1 {
            self.baseline = Some(state);
            return true;
        }
        self.failed = true;
        false
    }

    pub(super) fn ticket(&self) -> Option<Ticket> {
        (!self.failed).then_some(self.pending).flatten()
    }

    pub(super) fn complete(&mut self, t: Ticket) -> bool {
        if self.ticket() != Some(t) || self.releases + 1 != u32::from(t.generation) {
            return false;
        }
        self.pending = None;
        self.releases += 1;
        true
    }

    pub(super) fn finished(&self) -> bool {
        self.releases == 4 && !self.failed && self.pending.is_none()
    }
}
