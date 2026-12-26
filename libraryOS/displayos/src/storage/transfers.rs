//! Aggregate traffic at the DisplayOS end of the StorageOS channel.
//! Count publication and matched, terminal replies, including replies drained
//! after a timeout. These are transport observations, not evidence of delivery
//! to an application, of a durable save, or of DMA/interrupt traffic.

use super::{
    Acquire, Attachment, Client, Relaxed, STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1,
    STORAGE_CHANNEL_SLOT_COMPLETED, STORAGE_CHANNEL_SLOT_COUNT_V1, STORAGE_CHANNEL_SLOT_SUBMITTED,
    StorageChannelSlotV1, storage_channel_slot_for_seq_v1,
};
use abi::storage::StorageOpcode;
use abi::storage_channel::{
    STORAGE_CHANNEL_BLOCK_BYTES_V1, STORAGE_CHANNEL_MAX_BLOCKS_V1, STORAGE_CHANNEL_SLOT_PROCESSING,
};
use core::cell::Cell;
use core::sync::atomic::AtomicU64;

/// A single continuous observation window in this DisplayOS instance. Compare
/// cumulative values only within one generation, never across a missing sample
/// or a different boot. Inflight can decrease. All counts are in requests.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Transfers {
    pub(crate) generation: u64,
    pub(crate) sent: u64,
    pub(crate) received: u64,
    pub(crate) completed: u64,
    pub(crate) failed: u64,
    /// Subset of failed: typed missing-file replies to load or verify.
    /// Does not distinguish an expected first use from unexpected data loss.
    pub(crate) not_found: u64,
    pub(crate) inflight: u64,
}

/// From the render path only. No waits, allocation, poll, clock or I/O.
/// None before the first publication or without a coherent sample.
pub(crate) fn recent_transfers() -> Option<Transfers> {
    #[cfg(target_os = "none")]
    {
        sample(&super::CLIENT)
    }
    #[cfg(not(target_os = "none"))]
    {
        None
    }
}

fn sample(client: &spin::Mutex<Option<Client>>) -> Option<Transfers> {
    client.try_lock()?.as_ref()?.transfer_sample()
}

// One allocator for all client instances. Neither channel identifiers nor
// counters from a previous client are passed to the renderer.
static LAST: AtomicU64 = AtomicU64::new(0);

fn allocate(last: &AtomicU64) -> Option<u64> {
    let old = last
        .fetch_update(Relaxed, Relaxed, |n| n.checked_add(1))
        .ok()?;
    old.checked_add(1)
}

/// Captured before the publication CAS. No name, address, block position,
/// content, command or digest. Only the aggregate Transfers leaves this module.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Ticket {
    seq: u64,
    opcode: u32,
    blocks: u32,
}

enum Reply {
    Completed,
    Failed,
    FileNotFound,
}

impl Ticket {
    pub(super) fn read(slot: &StorageChannelSlotV1) -> Self {
        Self {
            seq: slot.seq.load(Relaxed),
            opcode: slot.opcode.load(Relaxed),
            blocks: slot.block_count.load(Relaxed),
        }
    }

    fn matches(self, slot: &StorageChannelSlotV1, generation: u64) -> bool {
        self.seq != 0
            && slot.generation.load(Relaxed) == generation
            && slot.user_token.load(Relaxed) == self.seq
            && slot.namespace_id.load(Relaxed) == STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1
            && self == Self::read(slot)
    }

    // Named replies must have passed read_completion, including typed
    // rejections. Raw reads can drain out of order after a span times out.
    // They have their own wire shape, even on the delayed poll path.
    fn terminal(self, slot: &StorageChannelSlotV1, named_accepted: bool) -> Option<Reply> {
        let error = slot.completion_error.load(Relaxed);
        let reason = slot.completion_reason.load(Relaxed);
        let len = slot.payload_len.load(Relaxed) as usize;
        // StorageOS core/completion.rs encodes five nonzero as_flag values
        // and a u16 reason. An unknown shape invalidates the whole sample.
        if error > 5 || reason > u32::from(u16::MAX) || (error == 0) != (reason == 0) {
            return None;
        }
        let outcome = if error == 0 {
            Reply::Completed
        } else {
            Reply::Failed
        };
        if !matches!(
            StorageOpcode::from_raw(self.opcode),
            Some(StorageOpcode::Read | StorageOpcode::Write)
        ) {
            if !named_accepted || self.blocks != 0 || (error != 0 && len != 0) {
                return None;
            }
            // A missing device or backend shares the status. A missing
            // reader canary shares the reason but has a control opcode.
            let missing = abi::storage_channel::StorageFileRejectionV1::FileNotFound;
            if reason == missing as u32 && missing.matches_completion(self.opcode, error) {
                return Some(Reply::FileNotFound);
            }
            return Some(outcome);
        }
        if !(1..=STORAGE_CHANNEL_MAX_BLOCKS_V1).contains(&self.blocks) {
            return None;
        }
        let expected = if error == 0 && self.opcode == StorageOpcode::Read as u32 {
            self.blocks as usize * STORAGE_CHANNEL_BLOCK_BYTES_V1
        } else {
            0
        };
        (len == expected).then_some(outcome)
    }
}

struct Window {
    attachment: Attachment,
    next: u64,
    cursor: u64,
    totals: Transfers,
    open: [Ticket; STORAGE_CHANNEL_SLOT_COUNT_V1],
}

impl Window {
    fn begin(attachment: Attachment, first: u64) -> Option<Self> {
        Some(Self {
            attachment,
            next: first,
            cursor: first,
            totals: Transfers {
                generation: allocate(&LAST)?,
                ..Transfers::default()
            },
            open: [Ticket::default(); STORAGE_CHANNEL_SLOT_COUNT_V1],
        })
    }

    fn sent(mut self, ticket: Ticket) -> Option<Self> {
        let slot = &mut self.open[storage_channel_slot_for_seq_v1(ticket.seq)?];
        if slot.seq != 0 || ticket.seq != self.next {
            return None;
        }
        *slot = ticket;
        self.next = self.next.checked_add(1)?;
        self.totals.sent = self.totals.sent.checked_add(1)?;
        self.totals.inflight = self.totals.inflight.checked_add(1)?;
        Some(self)
    }

    fn current(mut self, client: &Client) -> Option<Self> {
        let cursor = client.header().next_seq.load(Acquire);
        if cursor < self.cursor
            || cursor > self.next
            || self.attachment != client.attachment().ok()?
        {
            return None;
        }
        self.cursor = cursor;
        Some(self)
    }

    fn received(
        mut self,
        slot: &StorageChannelSlotV1,
        seq: u64,
        named_accepted: bool,
    ) -> Option<Self> {
        let ticket = &mut self.open[storage_channel_slot_for_seq_v1(seq)?];
        if seq != ticket.seq
            || seq >= self.cursor
            || slot.state.load(Acquire) != STORAGE_CHANNEL_SLOT_COMPLETED
            || !ticket.matches(slot, self.attachment.generation)
        {
            return None;
        }
        let count = match ticket.terminal(slot, named_accepted)? {
            Reply::Completed => &mut self.totals.completed,
            Reply::Failed => &mut self.totals.failed,
            Reply::FileNotFound => {
                self.totals.not_found = self.totals.not_found.checked_add(1)?;
                &mut self.totals.failed
            }
        };
        *count = count.checked_add(1)?;
        self.totals.received = self.totals.received.checked_add(1)?;
        self.totals.inflight = self.totals.inflight.checked_sub(1)?;
        *ticket = Ticket::default();
        Some(self)
    }
}

// The sole producer already holds CLIENT. Cell lets the publication and
// release sites update private counters while holding shared slot references.
// No new lock, callback into the renderer, or write to the shared channel.
#[derive(Default)]
pub(super) struct Meter(Cell<Option<Window>>);

impl Meter {
    pub(super) fn clear(&self) {
        self.0.set(None);
    }

    pub(super) fn published(&self, attachment: Attachment, ticket: Ticket) {
        let window = match self.0.take() {
            Some(w) if w.attachment == attachment => Some(w),
            Some(w) if w.attachment.generation >= attachment.generation => None,
            _ => Window::begin(attachment, ticket.seq),
        };
        self.0.set(window.and_then(|w| w.sent(ticket)));
    }
}

impl Client {
    pub(super) fn observe_reply(
        &self,
        seq: u64,
        slot: &StorageChannelSlotV1,
        named_accepted: bool,
    ) {
        let window = self.traffic.0.take().and_then(|w| w.current(self));
        self.traffic
            .0
            .set(window.and_then(|w| w.received(slot, seq, named_accepted)));
    }

    fn transfer_sample(&self) -> Option<Transfers> {
        // No owner can modify the private data while this guard is held.
        // Losing a ticket, unlike missing the lock, ends this window.
        let w = self.traffic.0.take()?;
        let c = w.totals;
        let pending = self.pending.as_ref().map(|p| (p.seq, p.attachment));
        let n = self
            .strays
            .len()
            .checked_add(usize::from(pending.is_some()))?;
        if n > STORAGE_CHANNEL_SLOT_COUNT_V1
            || c.inflight != n as u64
            || c.received.checked_add(c.inflight)? != c.sent
            || c.completed.checked_add(c.failed)? != c.received
            || c.not_found > c.failed
        {
            return None;
        }
        let mut seen = [false; STORAGE_CHANNEL_SLOT_COUNT_V1];
        for (seq, attachment) in pending.into_iter().chain(self.strays.iter().copied()) {
            let index = storage_channel_slot_for_seq_v1(seq)?;
            let ticket = w.open[index];
            let (slot, _) = self.slot(seq).ok()?;
            if seen[index]
                || ticket.seq != seq
                || attachment != w.attachment
                || !matches!(
                    slot.state.load(Acquire),
                    STORAGE_CHANNEL_SLOT_SUBMITTED
                        | STORAGE_CHANNEL_SLOT_PROCESSING
                        | STORAGE_CHANNEL_SLOT_COMPLETED
                )
                || !ticket.matches(slot, attachment.generation)
            {
                return None;
            }
            seen[index] = true;
        }
        self.traffic.0.set(Some(w.current(self)?));
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{complete, serve_reads, setup};
    use super::super::{
        Completion, Error, REQUEST_TIMEOUT_MS, Recipient, Release, STORAGE_CHANNEL_SERVER_ATTACHED,
        StorageFileRejectionV1,
    };
    use super::*;
    use abi::storage_channel::{
        STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1, STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1,
    };

    #[cfg(not(target_os = "none"))]
    #[test]
    fn a_host_does_not_claim_an_attachment_to_the_guest_channel() {
        assert_eq!(recent_transfers(), None);
    }

    fn attach(client: &Client) {
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
    }

    fn peer(client: &Client) -> Client {
        Client {
            traffic: Meter::default(),
            base: client.base,
            pending: None,
            waiting_command: None,
            strays: alloc::vec::Vec::new(),
            answers: alloc::collections::VecDeque::new(),
        }
    }

    fn expect(client: &Client, sent: u64, completed: u64, failed: u64) -> u64 {
        let s = client.transfer_sample().expect("live channel");
        assert_ne!(s.generation, 0);
        assert_eq!(s.sent, sent);
        assert_eq!(s.completed, completed);
        assert_eq!(s.failed, failed);
        assert!(s.not_found <= s.failed);
        assert_eq!(s.received, completed + failed);
        assert_eq!(s.inflight, sent - s.received);
        s.generation
    }

    #[test]
    fn a_typed_miss_is_still_a_failure_and_resets_with_the_attachment() {
        let (_pages, mut c) = setup();
        attach(&c);
        let missing = StorageFileRejectionV1::FileNotFound as u32;
        let status = u32::from(STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1);
        let mut misses = 0;
        for (i, (recipient, reason)) in [
            (Recipient::Command, missing),
            (
                Recipient::History,
                StorageFileRejectionV1::DeviceUnavailable as u32,
            ),
            (Recipient::Document { report: false }, 401), // BackendNotFound
            (Recipient::BuildVolume, missing),
            (Recipient::OwnerFile { job: 7 }, missing),
            (Recipient::Command, u32::from(u16::MAX)),
        ]
        .into_iter()
        .enumerate()
        {
            let seq = i as u64 + 1;
            c.submit_for(b"item", None, seq, recipient, None).unwrap();
            complete(&c, seq, &[], status, reason);
            assert_eq!(c.transfer_sample().unwrap().not_found, misses);
            assert!(matches!(c.poll(seq), Some(Ok(Completion::Rejected { .. }))));
            misses += u64::from(reason == missing);
            expect(&c, seq, 0, seq);
            assert_eq!(c.transfer_sample().unwrap().not_found, misses);
        }
        let g = expect(&c, 6, 0, 6);
        assert_eq!(misses, 3);
        c.header().generation.store(2, Release);
        c.submit(b"item", None, 7).unwrap();
        assert_ne!(expect(&c, 1, 0, 0), g);
    }

    #[test]
    fn a_missing_canary_and_a_raw_read_are_not_file_rejections() {
        let (_pages, mut c) = setup();
        attach(&c);
        let status = u32::from(STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1);
        let reason = StorageFileRejectionV1::FileNotFound as u32;
        let recipient = Recipient::ReaderControl { origin: (1, 17) };
        c.submit_for(b"apply 2 21 absent", None, 1, recipient, None)
            .unwrap();
        complete(&c, 1, &[], status, reason);
        assert!(matches!(c.poll(1), Some(Ok(Completion::Reader(_)))));
        let server = peer(&c);
        let raw = c.block_request(0, 1, None, &mut || 0, &mut || {
            complete(&server, 2, &[], status, reason);
        });
        assert_eq!(raw, Err(Error::InvalidInput));
        expect(&c, 2, 0, 2);
        assert_eq!(c.transfer_sample().unwrap().not_found, 0);
    }

    #[test]
    fn an_invalid_file_rejection_ends_the_window_instead_of_reporting_a_miss() {
        for change in 0..3 {
            let (_pages, mut c) = setup();
            attach(&c);
            let save = (change == 0).then_some(&b"save"[..]);
            c.submit(b"item", save, 1).unwrap();
            let status = if change == 1 {
                STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1
            } else {
                STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1
            };
            let body: &[u8] = if change == 2 { b"x" } else { &[] };
            complete(
                &c,
                1,
                body,
                status.into(),
                StorageFileRejectionV1::FileNotFound as u32,
            );
            assert!(matches!(c.poll(2), Some(Err(Error::InvalidCompletion))));
            assert_eq!(c.transfer_sample(), None);
        }
    }

    #[test]
    fn a_late_miss_counts_once_and_a_broken_subset_discards_the_sample() {
        let (_pages, mut c) = setup();
        attach(&c);
        c.submit(b"item", None, 0).unwrap();
        assert!(matches!(
            c.poll(REQUEST_TIMEOUT_MS),
            Some(Err(Error::UnknownOutcome))
        ));
        let g = expect(&c, 1, 0, 0);
        complete(
            &c,
            1,
            &[],
            STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1.into(),
            StorageFileRejectionV1::FileNotFound as u32,
        );
        assert!(c.poll(REQUEST_TIMEOUT_MS + 1).is_none());
        assert!(c.poll(REQUEST_TIMEOUT_MS + 2).is_none());
        assert_eq!(expect(&c, 1, 0, 1), g);
        assert_eq!(c.transfer_sample().unwrap().not_found, 1);
        let mut w = c.traffic.0.take().unwrap();
        w.totals.not_found = 2;
        c.traffic.0.set(Some(w));
        assert_eq!(c.transfer_sample(), None);
        assert_eq!(c.transfer_sample(), None);
    }

    #[test]
    fn queues_approval_and_server_progress_are_not_round_trips() {
        let (_pages, mut c) = setup();
        assert_eq!(c.transfer_sample(), None);
        assert_eq!(c.submit(b"note", None, 1), Err(Error::NotAttached));
        attach(&c);
        assert_eq!(c.transfer_sample(), None);
        c.submit_for(b"prefs", None, 2, Recipient::History, None)
            .unwrap();
        let g = expect(&c, 1, 0, 0);
        c.submit(b"note", Some(b"text"), 3).unwrap();
        assert_eq!(c.submit(b"extra", None, 4), Err(Error::Busy));
        assert_eq!(expect(&c, 1, 0, 0), g);
        complete(&c, 1, b"ok", 0, 0);
        assert_eq!(expect(&c, 1, 0, 0), g);
        assert!(matches!(
            c.poll_routed(5),
            Some((Recipient::History, Ok(_)))
        ));
        assert_eq!(expect(&c, 1, 1, 0), g);
        assert!(c.poll_routed(6).is_none());
        assert_eq!(expect(&c, 2, 1, 0), g);
        complete(
            &c,
            2,
            &[],
            STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1.into(),
            StorageFileRejectionV1::CapacityExhausted as u32,
        );
        assert!(matches!(c.poll(7), Some(Ok(Completion::Rejected { .. }))));
        assert!(c.poll(8).is_none());
        assert_eq!(expect(&c, 2, 1, 1), g);
        let slot = c.slot(3).unwrap().0;
        let a = c.attachment().unwrap();
        assert_eq!(c.publish_submission(slot, a), Err(Error::NotAttached));
        assert_eq!(expect(&c, 2, 1, 1), g);
    }

    #[test]
    fn no_guess_on_contention_and_never_join_two_clients() {
        let (_pages, mut c) = setup();
        attach(&c);
        c.submit(b"note", None, 0).unwrap();
        complete(&c, 1, b"ok", 0, 0);
        c.poll(1).unwrap().unwrap();
        let g = expect(&c, 1, 1, 0);
        let cell = spin::Mutex::new(None);
        assert_eq!(sample(&cell), None);
        let mut guard = cell.lock();
        *guard = Some(c);
        assert_eq!(sample(&cell), None);
        drop(guard);
        assert_eq!(sample(&cell).unwrap().generation, g);
        let original = cell.lock().take().unwrap();
        let mut new = peer(&original);
        assert_eq!(new.transfer_sample(), None);
        new.submit(b"note", None, 2).unwrap();
        complete(&new, 2, b"ok", 0, 0);
        new.poll(3).unwrap().unwrap();
        assert_ne!(expect(&new, 1, 1, 0), g);
        assert_eq!(original.transfer_sample(), None);
        assert_eq!(allocate(&AtomicU64::new(u64::MAX)), None);
        let tail = AtomicU64::new(u64::MAX - 1);
        assert_eq!(allocate(&tail), Some(u64::MAX));
        assert_eq!(allocate(&tail), None);
    }

    #[test]
    fn a_late_reply_is_observed_once_without_republishing_it() {
        let (_pages, mut c) = setup();
        attach(&c);
        c.submit(b"note", None, 0).unwrap();
        let g = expect(&c, 1, 0, 0);
        assert!(matches!(
            c.poll(REQUEST_TIMEOUT_MS),
            Some(Err(Error::UnknownOutcome))
        ));
        assert_eq!(expect(&c, 1, 0, 0), g);
        complete(&c, 1, b"ok", 0, 0);
        assert!(c.poll(REQUEST_TIMEOUT_MS + 1).is_none());
        assert!(c.poll(REQUEST_TIMEOUT_MS + 2).is_none());
        assert_eq!(expect(&c, 1, 1, 0), g);
    }

    #[test]
    fn corrupted_mismatched_or_reattached_replies_end_the_window() {
        for change in 0..9 {
            let (_pages, mut c) = setup();
            attach(&c);
            c.submit(b"note", Some(b"text"), 0).unwrap();
            let g = expect(&c, 1, 0, 0);
            let mut proof = [1; 64];
            proof[..32].copy_from_slice(&super::super::file_payload_digest(b"text"));
            if change == 0 {
                proof[0] ^= 1;
            }
            complete(&c, 1, &proof, 0, 0);
            let (slot, _) = c.slot(1).unwrap();
            match change {
                0 => {}
                1 => slot.user_token.store(2, Relaxed),
                2 => slot.generation.store(2, Relaxed),
                3 => slot.opcode.store(0, Relaxed),
                4 => slot.seq.store(2, Relaxed),
                5 => slot.namespace_id.store(u32::MAX, Relaxed),
                6 => c.header().attach_receipt_digest[1].store(1, Release),
                7 => c.header().generation.store(2, Release),
                _ => c.header().next_seq.store(3, Release),
            }
            assert!(matches!(c.poll(1), Some(Err(_))));
            assert_eq!(c.transfer_sample(), None);
            c.submit(b"next", None, 2).unwrap();
            assert_ne!(expect(&c, 1, 0, 0), g);
        }
    }

    #[test]
    fn no_window_across_rebinding_or_a_regressing_cursor() {
        let (_pages, mut c) = setup();
        attach(&c);
        c.submit(b"note", None, 0).unwrap();
        complete(&c, 1, b"ok", 0, 0);
        c.poll(1).unwrap().unwrap();
        let g = expect(&c, 1, 1, 0);
        c.header().generation.store(2, Release);
        c.submit(b"test", None, 2).unwrap();
        let fresh = expect(&c, 1, 0, 0);
        assert_ne!(fresh, g);
        complete(&c, 2, b"ok", 0, 0);
        assert_eq!(expect(&c, 1, 0, 0), fresh);
        c.header().next_seq.store(2, Release);
        assert_eq!(c.transfer_sample(), None);
        c.header().next_seq.store(3, Release);
        c.poll(3).unwrap().unwrap();
        assert_eq!(c.transfer_sample(), None);
        c.submit(b"test", None, 4).unwrap();
        assert_ne!(expect(&c, 1, 0, 0), fresh);
    }

    #[test]
    fn raw_reads_wrap_and_drain_after_timeout_in_their_own_order() {
        let (_pages, mut c) = setup();
        attach(&c);
        let server = peer(&c);
        let mut clock = 0;
        let first = c.block_read_span(
            0,
            64,
            &mut || {
                clock += REQUEST_TIMEOUT_MS;
                clock
            },
            &mut || panic!("the first request times out"),
        );
        assert_eq!(first, Err(Error::UnknownOutcome));
        let g = expect(&c, 4, 0, 0);
        assert_eq!(serve_reads(&server), 4);
        c.reap_strays();
        assert_eq!(expect(&c, 4, 3, 0), g);
        assert!(c.poll_routed(clock + 1).is_none());
        assert_eq!(expect(&c, 4, 4, 0), g);
        c.block_read_span(0, 37, &mut || 0, &mut || {
            assert!(serve_reads(&server) > 0);
        })
        .unwrap();
        assert_eq!(expect(&c, 9, 9, 0), g);
        c.block_request(0, 1, Some(&[0; 512]), &mut || 0, &mut || {
            complete(&server, 10, &[], 0, 0);
        })
        .unwrap();
        assert_eq!(expect(&c, 10, 10, 0), g);
        let rejected = c.block_request(0, 1, None, &mut || 0, &mut || {
            complete(&server, 11, &[], 4, 403);
        });
        assert_eq!(rejected, Err(Error::InvalidInput));
        assert_eq!(expect(&c, 11, 10, 1), g);
        let past_the_end = c.block_request(u64::MAX, 1, None, &mut || 0, &mut || {
            complete(&server, 12, &[], 1, 502);
        });
        assert_eq!(past_the_end, Err(Error::OutOfRange));
    }

    #[test]
    fn the_raw_path_needs_a_matching_ticket_and_response_size() {
        for change in 0..4 {
            let (_pages, mut c) = setup();
            attach(&c);
            let server = peer(&c);
            let mut clock = 0;
            let _ = c.block_read_span(
                0,
                64,
                &mut || {
                    clock += REQUEST_TIMEOUT_MS;
                    clock
                },
                &mut || panic!(),
            );
            expect(&c, 4, 0, 0);
            assert_eq!(serve_reads(&server), 4);
            let slot = server.slot(3).unwrap().0;
            match change {
                0 => slot.generation.store(2, Relaxed),
                1 => slot.user_token.store(19, Relaxed),
                2 => slot.payload_len.store(2, Relaxed),
                _ => slot.block_count.store(1, Relaxed),
            }
            c.reap_strays();
            assert_eq!(c.transfer_sample(), None);
        }
    }

    #[test]
    fn a_missing_ticket_or_an_invalid_header_cannot_look_like_an_idle_link() {
        for change in 0..5 {
            let (_pages, mut c) = setup();
            attach(&c);
            c.submit(b"note", None, 0).unwrap();
            let old = expect(&c, 1, 0, 0);
            match change {
                0 => c.header().generation.store(0, Release),
                1 => c.header().server_state.store(0, Release),
                2 => c.slot(1).unwrap().0.user_token.store(0, Release),
                3 => c.header().attach_receipt_digest[0].store(0, Release),
                _ => c.pending.as_mut().unwrap().seq = 2,
            }
            assert_eq!(c.transfer_sample(), None);
            c.header().generation.store(1, Release);
            attach(&c);
            c.slot(1).unwrap().0.user_token.store(1, Release);
            c.header().attach_receipt_digest[0].store(1, Release);
            c.pending.as_mut().unwrap().seq = 1;
            complete(&c, 1, b"ok", 0, 0);
            c.poll(1).unwrap().unwrap();
            assert_eq!(c.transfer_sample(), None);
            c.submit(b"next", None, 2).unwrap();
            assert_ne!(expect(&c, 1, 0, 0), old);
        }
    }

    #[test]
    fn the_last_publishable_sequence_does_not_wrap() {
        let (_pages, mut c) = setup();
        attach(&c);
        c.header().next_seq.store(u64::MAX - 1, Release);
        c.submit(b"note", None, 0).unwrap();
        let g = expect(&c, 1, 0, 0);
        complete(&c, u64::MAX - 1, b"ok", 0, 0);
        c.poll(1).unwrap().unwrap();
        assert_eq!(c.submit(b"more", None, 2), Err(Error::InvalidChannel));
        assert_eq!(expect(&c, 1, 1, 0), g);
    }
}
