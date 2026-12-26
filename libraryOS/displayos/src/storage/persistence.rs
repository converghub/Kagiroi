//! DisplayOS's single producer for the BootInfo-projected named-file channel.

use abi::klog2::{
    KlogStorageFileCompletedV1, KlogStorageFileRejectedV1, KlogStorageReaderObservedV1,
};
use abi::storage::reader::{
    INVALID_PROGRAM, MAX_MODULE_BYTES, ReaderOutcomeV1, ReaderStateV1, STALE_GENERATION,
    module_command_digest,
};
#[cfg(test)]
use abi::storage_channel::STORAGE_CHANNEL_PAGE_BYTES_V1;
use abi::storage_channel::STORAGE_CHANNEL_REASON_REQUEST_INVALID_V1;
use abi::storage_channel::STORAGE_CHANNEL_SERVER_UNATTACHED;
use abi::storage_channel::{
    STORAGE_CHANNEL_FILE_NAME_MAX_V1, STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1,
    STORAGE_CHANNEL_MAGIC_V1, STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1,
    STORAGE_CHANNEL_PAGES_V1, STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1,
    STORAGE_CHANNEL_SERVER_ATTACHED, STORAGE_CHANNEL_SLOT_COMPLETED, STORAGE_CHANNEL_SLOT_COUNT_V1,
    STORAGE_CHANNEL_SLOT_DATA_BYTES_V1, STORAGE_CHANNEL_SLOT_EMPTY, STORAGE_CHANNEL_SLOT_SUBMITTED,
    STORAGE_CHANNEL_SLOT_WRITING, STORAGE_CHANNEL_VERSION_V1, StorageChannelHeaderV1,
    StorageChannelSlotV1, StorageFileRejectionV1, file_name_digest, file_payload_digest,
    storage_channel_slot_data_offset_v1, storage_channel_slot_for_seq_v1,
    storage_channel_slot_offset_v1,
};
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
#[cfg(any(test, all(target_os = "none", feature = "live-source")))]
#[path = "live_source.rs"]
mod live_source;
#[cfg(all(test, debug_assertions, feature = "reader-restart"))]
#[path = "../ui/shell/reader_model.rs"]
mod reader_model;
#[cfg(any(test, all(target_os = "none", debug_assertions)))]
#[path = "reader_source.rs"]
mod reader_source;
#[cfg(all(target_os = "none", debug_assertions, feature = "reader-restart"))]
use crate::ui::shell::reader_model;
#[cfg(all(
    any(test, target_os = "none"),
    debug_assertions,
    feature = "reader-restart"
))]
#[path = "reader_monitor.rs"]
mod reader_monitor;
#[cfg(all(target_os = "none", debug_assertions, feature = "reader-restart"))]
static STUDY: spin::Mutex<reader_monitor::Monitor> =
    spin::Mutex::new(reader_monitor::Monitor::new());

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const CHANNEL_UVA: usize = 0x0000_0003_2500_0000;
#[cfg(all(not(target_arch = "aarch64"), target_os = "none"))]
const CHANNEL_UVA: usize = 0x1900_4000_0000;
#[path = "transfers.rs"]
pub(crate) mod transfers;
const REQUEST_TIMEOUT_MS: u64 = 30_000;
/// How long a `pkg` line waits for the requests before it.
const SETTLE_MS: u64 = 5_000;
#[cfg(target_os = "none")]
static CLIENT: spin::Mutex<Option<Client>> = spin::Mutex::new(None);
/// What the last answered request said about the disk (`answer_code`).
#[cfg(target_os = "none")]
static LAST_ANSWER: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    NotMapped,
    NotAttached,
    Busy,
    InvalidInput,
    /// StorageOS does not serve these sectors, for one because the disk ends
    /// before them.
    OutOfRange,
    InvalidChannel,
    InvalidCompletion,
    UnknownOutcome,
}

pub(crate) enum Completion {
    Reader(KlogStorageReaderObservedV1),
    WorkspaceAttached,
    File {
        receipt: KlogStorageFileCompletedV1,
        content: Option<Vec<u8>>,
    },
    Rejected {
        reason: u32,
        receipt: Option<KlogStorageFileRejectedV1>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Attachment {
    generation: u64,
    receipt_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recipient {
    WorkspaceAttach,
    OwnerFile {
        job: u64,
    },
    Service {
        trace: u64,
    },
    Command,
    #[cfg(all(target_os = "none", feature = "live-source"))]
    LiveSource(live_source::Request, Option<live_source::RepairWatch>),
    #[cfg(all(target_os = "none", feature = "live-source"))]
    ArmRepair(live_source::RepairWatch, [u8; 32]),
    #[cfg(all(target_os = "none", feature = "live-source"))]
    InspectRepair(live_source::Request, [u8; 32]),
    #[cfg(all(target_os = "none", feature = "live-source"))]
    SaveRepair,
    ReaderControl {
        origin: (u8, u32),
    },
    #[cfg(all(debug_assertions, feature = "reader-restart"))]
    Study {
        control: bool,
    },
    BuildVolume,
    Composition {
        generation: u64,
    },
    /// The document store (`storage::documents`). `report`: a person asked
    /// for this file's content, so its receipt is a storage event.
    Document {
        report: bool,
    },
    /// The lines typed at the prompt (`shell::history_store`).
    History,
}

impl Recipient {
    fn reader(self) -> bool {
        #[cfg(all(debug_assertions, feature = "reader-restart"))]
        if let Self::Study { control } = self {
            return control;
        }
        matches!(self, Self::ReaderControl { .. })
    }

    fn opcode(self, saving: bool) -> u32 {
        if self.reader() {
            return if saving {
                abi::storage_channel::STORAGE_CHANNEL_OP_READER_MODULE_V1
            } else {
                abi::storage_channel::STORAGE_CHANNEL_OP_READER_V1
            };
        }
        match (self, saving) {
            (Self::WorkspaceAttach, _) => abi::storage::workspace_pages::ATTACH,
            (Self::OwnerFile { .. }, true) => abi::storage::owner_file::SAVE,
            (Self::OwnerFile { .. }, false) => abi::storage::owner_file::LOAD,
            (Self::BuildVolume, true) => abi::storage::build_volume::COPY,
            (Self::BuildVolume, false) => abi::storage::build_volume::VERIFY,
            (_, true) => STORAGE_CHANNEL_OP_FILE_SAVE_V1,
            (_, false) => STORAGE_CHANNEL_OP_FILE_LOAD_V1,
        }
    }
}

struct Pending {
    native: bool,
    recipient: Recipient,
    attachment: Attachment,
    seq: u64,
    opcode: u32,
    name_digest: [u8; 32],
    payload_digest: Option<[u8; 32]>,
    content_len: u32,
    deadline_ms: u64,
    timed_out: bool,
}

struct WaitingCommand {
    recipient: Recipient,
    attachment: Attachment,
    name: Vec<u8>,
    content: Option<Vec<u8>>,
}

struct Client {
    traffic: transfers::Meter,
    /// A retained, writable mapping of exactly `STORAGE_CHANNEL_PAGES_V1` pages.
    base: usize,
    pending: Option<Pending>,
    waiting_command: Option<WaitingCommand>,
    /// Raw reads of `pkg` still in flight after a span stopped early (its
    /// first request timed out or one answered wrongly): released as they
    /// complete, dropped when the channel is attached anew.
    strays: Vec<(u64, Attachment)>,
    /// Answers that [`Client::settle`] took from the channel, for whoever
    /// asked: [`Client::poll_routed`] hands them on.
    answers: VecDeque<(Recipient, Result<Completion, Error>)>,
}

fn file_request_valid(name: &[u8], content_len: usize) -> bool {
    !name.is_empty()
        && name.len() <= STORAGE_CHANNEL_FILE_NAME_MAX_V1
        && !name.contains(&0)
        && content_len <= STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 - 2 - name.len()
}

impl Client {
    fn header(&self) -> &StorageChannelHeaderV1 {
        // SAFETY: this can only be called after the exact region was mapped.
        unsafe { &*(self.base as *const StorageChannelHeaderV1) }
    }

    fn attachment(&self) -> Result<Attachment, Error> {
        let header = self.header();
        if header.server_state.load(SeqCst) != STORAGE_CHANNEL_SERVER_ATTACHED {
            return Err(Error::NotAttached);
        }
        let generation = header.generation.load(Acquire);
        let mut receipt_digest = [0; 32];
        for (bytes, word) in receipt_digest
            .chunks_exact_mut(8)
            .zip(&header.attach_receipt_digest)
        {
            bytes.copy_from_slice(&word.load(Relaxed).to_le_bytes());
        }
        if generation == 0
            || header.magic.load(Relaxed) != STORAGE_CHANNEL_MAGIC_V1
            || header.version.load(Relaxed) != STORAGE_CHANNEL_VERSION_V1
            || header.page_count.load(Relaxed) as usize != STORAGE_CHANNEL_PAGES_V1
            || header.slot_count.load(Relaxed) as usize != STORAGE_CHANNEL_SLOT_COUNT_V1
            || header.slot_data_bytes.load(Relaxed) as usize != STORAGE_CHANNEL_SLOT_DATA_BYTES_V1
            || receipt_digest == [0; 32]
        {
            return Err(Error::InvalidChannel);
        }
        if header.generation.load(Acquire) != generation
            || header.server_state.load(SeqCst) != STORAGE_CHANNEL_SERVER_ATTACHED
        {
            return Err(Error::NotAttached);
        }
        Ok(Attachment {
            generation,
            receipt_digest,
        })
    }

    /// Reject reads known to cross the disk end before reserving a slot.
    /// A desktop without a package store ends exactly at the periodic probe.
    /// A size from a different attachment must never suppress a real read.
    fn check_read_end(&self, attachment: Attachment, end: Option<u64>) -> Result<(), Error> {
        let header = self.header();
        if header.capacity_generation.load(Acquire) == attachment.generation {
            let sectors = header.primary_sectors.load(Acquire);
            if sectors != 0 && end.is_none_or(|limit| limit > sectors) {
                if self.attachment()? != attachment {
                    return Err(Error::NotAttached);
                }
                return Err(Error::OutOfRange);
            }
        }
        Ok(())
    }

    fn slot(&self, seq: u64) -> Result<(&StorageChannelSlotV1, *mut u8), Error> {
        let index = storage_channel_slot_for_seq_v1(seq).ok_or(Error::InvalidChannel)?;
        let offset = storage_channel_slot_offset_v1(index).ok_or(Error::InvalidChannel)?;
        let data = storage_channel_slot_data_offset_v1(index).ok_or(Error::InvalidChannel)?;
        // SAFETY: ABI offsets are bounded by the channel layout and the slot is aligned.
        let descriptor = unsafe { &*((self.base + offset) as *const StorageChannelSlotV1) };
        Ok((descriptor, (self.base + data) as *mut u8))
    }

    #[cfg(test)]
    fn submit(&mut self, name: &[u8], content: Option<&[u8]>, now: u64) -> Result<(), Error> {
        self.submit_command_for(name, content, now, Recipient::Command)
    }

    fn submit_command_for(
        &mut self,
        name: &[u8],
        content: Option<&[u8]>,
        now: u64,
        recipient: Recipient,
    ) -> Result<(), Error> {
        let result = self.submit_for(name, content, now, recipient, None);
        if result != Err(Error::Busy) || self.waiting_command.is_some() {
            return result;
        }
        let Some(pending) = self.pending.as_ref() else {
            return result;
        };
        if pending.timed_out
            || !matches!(
                pending.recipient,
                Recipient::Composition { .. } | Recipient::Document { .. } | Recipient::History
            )
        {
            return result;
        }
        if self.attachment()? != pending.attachment {
            return Err(Error::NotAttached);
        }
        // A boot-time read, or a document being read or saved, is transparent
        // to the first foreground command. Only one bounded, as-yet-unpublished
        // request can wait behind it.
        self.waiting_command = Some(WaitingCommand {
            recipient,
            attachment: pending.attachment,
            name: name.to_vec(),
            content: content.map(<[u8]>::to_vec),
        });
        Ok(())
    }

    fn submit_for(
        &mut self,
        name: &[u8],
        content: Option<&[u8]>,
        now: u64,
        recipient: Recipient,
        expected_attachment: Option<Attachment>,
    ) -> Result<(), Error> {
        let data = content.unwrap_or_default();
        #[cfg(all(debug_assertions, feature = "reader-restart"))]
        if recipient == (Recipient::Study { control: false }) && content.is_some() {
            return Err(Error::InvalidInput);
        }
        let module = recipient.reader() && content.is_some();
        let selection =
            recipient.reader() && (name.starts_with(b"keep ") || name.starts_with(b"retire "));
        if selection
            && (!cfg!(any(test, all(debug_assertions, feature = "reader-restart")))
                || module
                || abi::storage::reader::selection::Request::parse(name).is_none())
        {
            return Err(Error::InvalidInput);
        }
        let native = recipient.reader() && name.starts_with(b"native ");
        if (native && !cfg!(all(debug_assertions, feature = "reader-page")))
            || (recipient.reader() && (name.starts_with(b"wasm ") || native) != module)
            || (module && !(1..=MAX_MODULE_BYTES).contains(&data.len()))
            || !file_request_valid(name, data.len())
        {
            return Err(Error::InvalidInput);
        }
        if self.waiting_command.is_some() {
            return Err(Error::Busy);
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.timed_out)
        {
            let _ = self.poll(now);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        let attachment = self.attachment()?;
        if expected_attachment.is_some_and(|expected| expected != attachment) {
            return Err(Error::NotAttached);
        }
        let seq = self.header().next_seq.load(Acquire);
        if seq == u64::MAX {
            return Err(Error::InvalidChannel);
        }
        let (slot, payload) = self.slot(seq)?;
        slot.state
            .compare_exchange(
                STORAGE_CHANNEL_SLOT_EMPTY,
                STORAGE_CHANNEL_SLOT_WRITING,
                SeqCst,
                Relaxed,
            )
            .map_err(|_| Error::Busy)?;
        let opcode = if selection {
            abi::storage_channel::STORAGE_CHANNEL_OP_READER_SELECTION_V1
        } else {
            recipient.opcode(content.is_some())
        };
        let digest = if module {
            use sha2::{Digest, Sha256};
            Some(Sha256::digest(data).into())
        } else {
            content.map(file_payload_digest)
        };
        let name_len = (name.len() as u16).to_le_bytes();
        // SAFETY: only this producer writes an unpublished payload. Recovery
        // may revoke the reservation, but never reads its descriptor or data.
        unsafe {
            core::ptr::copy_nonoverlapping(name_len.as_ptr(), payload, 2);
            core::ptr::copy_nonoverlapping(name.as_ptr(), payload.add(2), name.len());
            core::ptr::copy_nonoverlapping(data.as_ptr(), payload.add(2 + name.len()), data.len());
        }
        slot.opcode.store(opcode, Relaxed);
        slot.namespace_id
            .store(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, Relaxed);
        slot.block_count.store(0, Relaxed);
        slot.seq.store(seq, Relaxed);
        slot.lba.store(0, Relaxed);
        slot.user_token.store(seq, Relaxed);
        slot.payload_len
            .store((2 + name.len() + data.len()) as u32, Relaxed);
        slot.completion_error.store(0, Relaxed);
        slot.completion_reason.store(0, Relaxed);
        slot.reserved0.store(0, Relaxed);
        slot.generation.store(attachment.generation, Relaxed);
        self.publish_submission(slot, attachment)?;
        self.pending = Some(Pending {
            native,
            recipient,
            attachment,
            seq,
            opcode,
            name_digest: if module {
                module_command_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name, data)
            } else {
                file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name)
            },
            payload_digest: digest,
            content_len: data.len() as u32,
            deadline_ms: now.saturating_add(if recipient == Recipient::BuildVolume {
                1_800_000
            } else {
                REQUEST_TIMEOUT_MS
            }),
            timed_out: false,
        });
        Ok(())
    }

    fn publish_submission(
        &self,
        slot: &StorageChannelSlotV1,
        attachment: Attachment,
    ) -> Result<(), Error> {
        // Paired with the server closing admission before scanning each slot.
        // The SeqCst order handles a reservation taken after the scan. The CAS
        // handles a server revoking an earlier reservation after this check.
        let current = self.attachment();
        if current != Ok(attachment) {
            let _ = slot.state.compare_exchange(
                STORAGE_CHANNEL_SLOT_WRITING,
                STORAGE_CHANNEL_SLOT_EMPTY,
                Release,
                Relaxed,
            );
            return Err(current.err().unwrap_or(Error::NotAttached));
        }
        let ticket = transfers::Ticket::read(slot);
        slot.state
            .compare_exchange(
                STORAGE_CHANNEL_SLOT_WRITING,
                STORAGE_CHANNEL_SLOT_SUBMITTED,
                Release,
                Relaxed,
            )
            .map_err(|_| Error::NotAttached)?;
        self.traffic.published(attachment, ticket);
        Ok(())
    }

    fn poll_routed(&mut self, now: u64) -> Option<(Recipient, Result<Completion, Error>)> {
        self.answers.pop_front().or_else(|| self.poll_next(now))
    }

    /// Lets what is in flight finish before a raw request of a `pkg` line:
    /// the desktop saves on its own (what is open, the lines typed), and a
    /// line that comes at that moment is not to find the disk gone. `Busy`
    /// when that takes longer than a person waits for a line.
    fn settle(
        &mut self,
        now: &mut dyn FnMut() -> u64,
        wait: &mut dyn FnMut(),
    ) -> Result<(), Error> {
        let mut until = None;
        loop {
            let at = now();
            let answer = self.poll_next(at);
            self.answers.extend(answer);
            let slow = match &self.pending {
                Some(pending) => pending.recipient == Recipient::BuildVolume,
                None if self.waiting_command.is_none() && self.strays.is_empty() => return Ok(()),
                None => false,
            };
            if slow || at >= *until.get_or_insert(at.saturating_add(SETTLE_MS)) {
                return Err(Error::Busy);
            }
            wait();
        }
    }

    fn poll_next(&mut self, now: u64) -> Option<(Recipient, Result<Completion, Error>)> {
        self.reap_strays();
        if let Some(pending) = &self.pending {
            let recipient = pending.recipient;
            if pending.timed_out
                && let Some(queued) = self.waiting_command.take()
            {
                return Some((queued.recipient, Err(Error::Busy)));
            }
            return self.poll(now).map(|result| (recipient, result));
        }
        let queued = self.waiting_command.take()?;
        let content = queued.content.as_deref();
        let error = self
            .submit_for(
                &queued.name,
                content,
                now,
                queued.recipient,
                Some(queued.attachment),
            )
            .err()?;
        let result = not_submitted_receipt(queued.recipient, &queued.name, content, error)
            .map(|receipt| Completion::Rejected {
                reason: receipt.reason as u32,
                receipt: Some(receipt),
            })
            .ok_or(error);
        Some((queued.recipient, result))
    }

    fn poll(&mut self, now: u64) -> Option<Result<Completion, Error>> {
        let pending = self.pending.as_ref()?;
        let (slot, buffer) = self.slot(pending.seq).ok()?;
        if slot.state.load(Acquire) != STORAGE_CHANNEL_SLOT_COMPLETED {
            if !pending.timed_out && now >= pending.deadline_ms {
                self.pending.as_mut()?.timed_out = true;
                return Some(Err(Error::UnknownOutcome));
            }
            return None;
        }
        // Do not consume a completion belonging to another request.
        if slot.generation.load(Relaxed) != pending.attachment.generation
            || slot.seq.load(Relaxed) != pending.seq
            || slot.user_token.load(Relaxed) != pending.seq
            || slot.opcode.load(Relaxed) != pending.opcode
            || slot.namespace_id.load(Relaxed) != STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1
        {
            self.traffic.clear();
            self.pending = None;
            return Some(Err(Error::InvalidCompletion));
        }
        let completion = if self.attachment() == Ok(pending.attachment)
            && self.header().next_seq.load(Acquire) == pending.seq + 1
        {
            let result = read_completion(slot, buffer, pending);
            if self.attachment() == Ok(pending.attachment) {
                result
            } else {
                Err(Error::UnknownOutcome)
            }
        } else {
            Err(Error::UnknownOutcome)
        };
        self.observe_reply(pending.seq, slot, completion.is_ok());
        let report = !pending.timed_out;
        if matches!(pending.recipient, Recipient::OwnerFile { .. }) {
            // Still the client's exclusive completed slot. Erase the private
            // request or reply before returning the page for other clients.
            unsafe { core::ptr::write_bytes(buffer, 0, STORAGE_CHANNEL_SLOT_DATA_BYTES_V1) };
        }
        slot.state.store(STORAGE_CHANNEL_SLOT_EMPTY, Release);
        self.pending = None;
        report.then_some(completion)
    }
}

impl Client {
    /// Releases the slots of stray raw reads that have completed.
    fn reap_strays(&mut self) {
        if self.strays.is_empty() {
            return;
        }
        let current = self.attachment().ok();
        let mut strays = core::mem::take(&mut self.strays);
        strays.retain(|&(seq, attachment)| {
            if current != Some(attachment) {
                self.traffic.clear();
                return false;
            }
            let Ok((slot, _)) = self.slot(seq) else {
                self.traffic.clear();
                return false;
            };
            if slot.state.load(Acquire) == STORAGE_CHANNEL_SLOT_COMPLETED
                && slot.seq.load(Relaxed) == seq
            {
                self.observe_reply(seq, slot, false);
                slot.state.store(STORAGE_CHANNEL_SLOT_EMPTY, Release);
                return false;
            }
            true
        });
        self.strays = strays;
    }

    /// Reads `sectors` sectors at `lba` for `pkg` as raw reads of at most
    /// `STORAGE_CHANNEL_MAX_BLOCKS_V1` sectors, up to one per slot in flight.
    /// StorageOS takes requests strictly in sequence order, so request `k` of
    /// the span carries sequence `first + k` in that sequence's slot, and is
    /// read and released before request `k + slots` goes into the same slot.
    /// Like [`Self::block_request`], it runs only when nothing else is in
    /// flight. A request that does not complete within
    /// [`REQUEST_TIMEOUT_MS`] of its submission is left to `poll`; the later
    /// ones still in flight are released by `poll` as they complete.
    fn block_read_span(
        &mut self,
        lba: u64,
        sectors: u64,
        now: &mut dyn FnMut() -> u64,
        wait: &mut dyn FnMut(),
    ) -> Result<Vec<u8>, Error> {
        use abi::storage_channel::{STORAGE_CHANNEL_BLOCK_BYTES_V1, STORAGE_CHANNEL_MAX_BLOCKS_V1};
        const SLOTS: u64 = STORAGE_CHANNEL_SLOT_COUNT_V1 as u64;
        let per = u64::from(STORAGE_CHANNEL_MAX_BLOCKS_V1);
        if sectors == 0 {
            return Ok(Vec::new());
        }
        self.reap_strays();
        if self.pending.is_some() || self.waiting_command.is_some() || !self.strays.is_empty() {
            return Err(Error::Busy);
        }
        let total = usize::try_from(sectors)
            .ok()
            .and_then(|n| n.checked_mul(STORAGE_CHANNEL_BLOCK_BYTES_V1))
            .ok_or(Error::InvalidInput)?;
        let end = lba.checked_add(sectors).ok_or(Error::InvalidInput)?;
        let attachment = self.attachment()?;
        self.check_read_end(attachment, Some(end))?;
        let mut out = Vec::new();
        out.try_reserve_exact(total)
            .map_err(|_| Error::InvalidInput)?;
        out.resize(total, 0);
        let first = self.header().next_seq.load(Acquire);
        let count = sectors.div_ceil(per);
        if first.checked_add(count).is_none_or(|end| end == u64::MAX) {
            return Err(Error::InvalidChannel);
        }
        let opcode = abi::storage::StorageOpcode::Read as u32;
        let blocks_of = |k: u64| (sectors - k * per).min(per);
        let mut deadlines = [0u64; STORAGE_CHANNEL_SLOT_COUNT_V1];
        let (mut sent, mut done) = (0u64, 0u64);
        while done < count {
            while sent < count && sent - done < SLOTS {
                let seq = first + sent;
                let (slot, _) = self.slot(seq)?;
                if slot
                    .state
                    .compare_exchange(
                        STORAGE_CHANNEL_SLOT_EMPTY,
                        STORAGE_CHANNEL_SLOT_WRITING,
                        SeqCst,
                        Relaxed,
                    )
                    .is_err()
                {
                    if sent == done {
                        return Err(Error::Busy);
                    }
                    break;
                }
                slot.opcode.store(opcode, Relaxed);
                slot.namespace_id
                    .store(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, Relaxed);
                slot.block_count.store(blocks_of(sent) as u32, Relaxed);
                slot.seq.store(seq, Relaxed);
                slot.lba.store(lba + sent * per, Relaxed);
                slot.user_token.store(seq, Relaxed);
                slot.payload_len.store(0, Relaxed);
                slot.completion_error.store(0, Relaxed);
                slot.completion_reason.store(0, Relaxed);
                slot.reserved0.store(0, Relaxed);
                slot.generation.store(attachment.generation, Relaxed);
                if let Err(error) = self.publish_submission(slot, attachment) {
                    self.strays
                        .extend((first + done..first + sent).map(|seq| (seq, attachment)));
                    return Err(error);
                }
                deadlines[(sent % SLOTS) as usize] = now().saturating_add(REQUEST_TIMEOUT_MS);
                sent += 1;
            }
            let seq = first + done;
            let deadline = deadlines[(done % SLOTS) as usize];
            let mut spins = 0u32;
            loop {
                let (slot, _) = self.slot(seq)?;
                if slot.state.load(Acquire) == STORAGE_CHANNEL_SLOT_COMPLETED {
                    break;
                }
                if spins < 20_000 {
                    spins += 1;
                    core::hint::spin_loop();
                    continue;
                }
                if now() >= deadline {
                    self.pending = Some(Pending {
                        native: false,
                        recipient: Recipient::Command,
                        attachment,
                        seq,
                        opcode,
                        name_digest: [0; 32],
                        payload_digest: None,
                        content_len: 0,
                        deadline_ms: deadline,
                        timed_out: true,
                    });
                    self.strays
                        .extend((seq + 1..first + sent).map(|seq| (seq, attachment)));
                    return Err(Error::UnknownOutcome);
                }
                wait();
            }
            let (slot, buffer) = self.slot(seq)?;
            let bytes = blocks_of(done) as usize * STORAGE_CHANNEL_BLOCK_BYTES_V1;
            let matches = slot.generation.load(Relaxed) == attachment.generation
                && slot.seq.load(Relaxed) == seq
                && slot.user_token.load(Relaxed) == seq
                && slot.opcode.load(Relaxed) == opcode
                && slot.namespace_id.load(Relaxed) == STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1;
            let result = if !matches {
                Err(Error::InvalidCompletion)
            } else if slot.completion_error.load(Relaxed) != 0 {
                Err(Error::InvalidInput)
            } else if slot.payload_len.load(Relaxed) as usize != bytes {
                Err(Error::InvalidCompletion)
            } else {
                let at = (done * per) as usize * STORAGE_CHANNEL_BLOCK_BYTES_V1;
                // SAFETY: the client owns the completed slot until releasing it to EMPTY.
                unsafe {
                    core::ptr::copy_nonoverlapping(buffer, out[at..at + bytes].as_mut_ptr(), bytes)
                };
                Ok(())
            };
            self.observe_reply(seq, slot, false);
            slot.state.store(STORAGE_CHANNEL_SLOT_EMPTY, Release);
            done += 1;
            if let Err(error) = result {
                self.strays
                    .extend((first + done..first + sent).map(|seq| (seq, attachment)));
                return Err(error);
            }
        }
        Ok(out)
    }

    /// One raw block request of `pkg` (the package store image on the desktop
    /// disk): `data` to write, or `None` to read `blocks` sectors. It runs only
    /// when no named-file request is in flight and waits for its completion,
    /// calling `wait` between looks. A request that does not complete within
    /// [`REQUEST_TIMEOUT_MS`] is left to the main loop's `poll` to drain.
    fn block_request(
        &mut self,
        lba: u64,
        blocks: u32,
        data: Option<&[u8]>,
        now: &mut dyn FnMut() -> u64,
        wait: &mut dyn FnMut(),
    ) -> Result<Vec<u8>, Error> {
        use abi::storage_channel::{STORAGE_CHANNEL_BLOCK_BYTES_V1, STORAGE_CHANNEL_MAX_BLOCKS_V1};
        let bytes = blocks as usize * STORAGE_CHANNEL_BLOCK_BYTES_V1;
        if !(1..=STORAGE_CHANNEL_MAX_BLOCKS_V1).contains(&blocks)
            || data.is_some_and(|d| d.len() != bytes)
        {
            return Err(Error::InvalidInput);
        }
        self.reap_strays();
        if self.pending.is_some() || self.waiting_command.is_some() || !self.strays.is_empty() {
            return Err(Error::Busy);
        }
        let attachment = self.attachment()?;
        if data.is_none() {
            self.check_read_end(attachment, lba.checked_add(u64::from(blocks)))?;
        }
        let seq = self.header().next_seq.load(Acquire);
        if seq == u64::MAX {
            return Err(Error::InvalidChannel);
        }
        let opcode = if data.is_some() {
            abi::storage::StorageOpcode::Write as u32
        } else {
            abi::storage::StorageOpcode::Read as u32
        };
        {
            let (slot, payload) = self.slot(seq)?;
            slot.state
                .compare_exchange(
                    STORAGE_CHANNEL_SLOT_EMPTY,
                    STORAGE_CHANNEL_SLOT_WRITING,
                    SeqCst,
                    Relaxed,
                )
                .map_err(|_| Error::Busy)?;
            if let Some(data) = data {
                // SAFETY: only this producer writes an unpublished payload.
                unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), payload, data.len()) };
            }
            slot.opcode.store(opcode, Relaxed);
            slot.namespace_id
                .store(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, Relaxed);
            slot.block_count.store(blocks, Relaxed);
            slot.seq.store(seq, Relaxed);
            slot.lba.store(lba, Relaxed);
            slot.user_token.store(seq, Relaxed);
            slot.payload_len
                .store(data.map_or(0, <[u8]>::len) as u32, Relaxed);
            slot.completion_error.store(0, Relaxed);
            slot.completion_reason.store(0, Relaxed);
            slot.reserved0.store(0, Relaxed);
            slot.generation.store(attachment.generation, Relaxed);
            self.publish_submission(slot, attachment)?;
        }
        let deadline = now().saturating_add(REQUEST_TIMEOUT_MS);
        // StorageOS usually answers from another CPU within microseconds:
        // look a while before giving the CPU away.
        let mut spins = 0u32;
        loop {
            let (slot, _) = self.slot(seq)?;
            if slot.state.load(Acquire) == STORAGE_CHANNEL_SLOT_COMPLETED {
                break;
            }
            if spins < 20_000 {
                spins += 1;
                core::hint::spin_loop();
                continue;
            }
            if now() >= deadline {
                // Leave it to `poll`, which drains a timed-out request.
                self.pending = Some(Pending {
                    native: false,
                    recipient: Recipient::Command,
                    attachment,
                    seq,
                    opcode,
                    name_digest: [0; 32],
                    payload_digest: None,
                    content_len: 0,
                    deadline_ms: deadline,
                    timed_out: true,
                });
                return Err(Error::UnknownOutcome);
            }
            wait();
        }
        let (slot, buffer) = self.slot(seq)?;
        let matches = slot.generation.load(Relaxed) == attachment.generation
            && slot.seq.load(Relaxed) == seq
            && slot.user_token.load(Relaxed) == seq
            && slot.opcode.load(Relaxed) == opcode
            && slot.namespace_id.load(Relaxed) == STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1;
        let error = slot.completion_error.load(Relaxed);
        let length = slot.payload_len.load(Relaxed) as usize;
        let result = if !matches {
            Err(Error::InvalidCompletion)
        } else if error != 0 {
            let reason = slot.completion_reason.load(Relaxed);
            Err(
                if reason == u32::from(STORAGE_CHANNEL_REASON_REQUEST_INVALID_V1) {
                    Error::OutOfRange
                } else {
                    Error::InvalidInput
                },
            )
        } else if data.is_none() && length != bytes {
            Err(Error::InvalidCompletion)
        } else {
            let mut out = vec![0u8; if data.is_none() { bytes } else { 0 }];
            // SAFETY: the client owns the completed slot until releasing it to EMPTY.
            unsafe { core::ptr::copy_nonoverlapping(buffer, out.as_mut_ptr(), out.len()) };
            Ok(out)
        };
        self.observe_reply(seq, slot, false);
        slot.state.store(STORAGE_CHANNEL_SLOT_EMPTY, Release);
        result
    }
}

fn read_completion(
    slot: &StorageChannelSlotV1,
    buffer: *const u8,
    pending: &Pending,
) -> Result<Completion, Error> {
    let length = slot.payload_len.load(Relaxed) as usize;
    let error = slot.completion_error.load(Relaxed);
    let reason = slot.completion_reason.load(Relaxed);
    let reader = |outcome| {
        Ok(Completion::Reader(KlogStorageReaderObservedV1 {
            request_seq: pending.seq,
            channel_generation: pending.attachment.generation,
            attach_receipt_digest: pending.attachment.receipt_digest,
            command_digest: pending.name_digest,
            outcome,
        }))
    };
    let control = pending.recipient.reader();
    let module = pending.opcode == abi::storage_channel::STORAGE_CHANNEL_OP_READER_MODULE_V1;
    let selection = pending.opcode == abi::storage_channel::STORAGE_CHANNEL_OP_READER_SELECTION_V1;
    if control
        != matches!(
            pending.opcode,
            abi::storage_channel::STORAGE_CHANNEL_OP_READER_V1
                | abi::storage_channel::STORAGE_CHANNEL_OP_READER_MODULE_V1
                | abi::storage_channel::STORAGE_CHANNEL_OP_READER_SELECTION_V1
        )
        || (control && module != pending.payload_digest.is_some())
    {
        return Err(Error::InvalidCompletion);
    }
    if error != 0 {
        if length != 0 || reason == 0 {
            return Err(Error::InvalidCompletion);
        }
        if control {
            if let Some(outcome) = ReaderOutcomeV1::rejection(error, reason) {
                if (outcome == ReaderOutcomeV1::InvalidProgram && !module)
                    || (outcome == ReaderOutcomeV1::NotReady && !selection)
                {
                    return Err(Error::InvalidCompletion);
                }
                return reader(outcome);
            }
            if reason == StorageFileRejectionV1::DeviceUnavailable as u32
                && error == u32::from(abi::storage_channel::STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1)
            {
                return Ok(Completion::Rejected {
                    reason,
                    receipt: None,
                });
            }
        }
        if matches!(
            reason,
            STALE_GENERATION | INVALID_PROGRAM | abi::storage::reader::selection::NOT_READY
        ) {
            return Err(Error::InvalidCompletion);
        }
        let receipt = match StorageFileRejectionV1::from_code(reason)
            .filter(|rejection| !rejection.before_submit())
        {
            Some(rejection) if rejection.matches_completion(pending.opcode, error) => {
                Some(KlogStorageFileRejectedV1 {
                    request_seq: pending.seq,
                    channel_generation: pending.attachment.generation,
                    opcode: pending.opcode,
                    reason: rejection,
                    attach_receipt_digest: pending.attachment.receipt_digest,
                    name_digest: pending.name_digest,
                    payload_digest: pending.payload_digest.unwrap_or_default(),
                })
            }
            Some(_) => return Err(Error::InvalidCompletion),
            None => None,
        };
        return Ok(Completion::Rejected { reason, receipt });
    }
    if reason != 0 || length > STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 {
        return Err(Error::InvalidCompletion);
    }
    if control {
        if !ReaderStateV1::wire_length(length) {
            return Err(Error::InvalidCompletion);
        }
        // SAFETY: the completed slot remains exclusively ours for this bounded read.
        let bytes = unsafe { core::slice::from_raw_parts(buffer, length) };
        let state = ReaderStateV1::decode(bytes).ok_or(Error::InvalidCompletion)?;
        if (selection && state.resident.is_none())
            || (state.page.is_some() && !cfg!(all(debug_assertions, feature = "reader-page")))
            || (module && pending.native != state.page.is_some_and(|page| !page.retired))
        {
            return Err(Error::InvalidCompletion);
        }
        if state.resident.is_some_and(|turn| {
            turn.request_seq != pending.seq || turn.pid != libos_common::spawn_policy::STORAGEOS_PID
        }) {
            return Err(Error::InvalidCompletion);
        }
        if module
            && (state.module_digest == [0; 32]
                || pending.payload_digest != Some(state.module_digest))
        {
            return Err(Error::InvalidCompletion);
        }
        return reader(ReaderOutcomeV1::State(state));
    }
    let mut output = vec![0; length];
    // SAFETY: the caller owns the completed slot until releasing it to EMPTY.
    unsafe { core::ptr::copy_nonoverlapping(buffer, output.as_mut_ptr(), length) };
    if pending.recipient == Recipient::WorkspaceAttach {
        return if output.is_empty() {
            Ok(Completion::WorkspaceAttached)
        } else {
            Err(Error::InvalidCompletion)
        };
    }
    let (payload_digest, save_receipt_digest, content, byte_len) = match pending.payload_digest {
        Some(digest)
            if length == STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1
                && output[..32] == digest
                && output[32..].iter().any(|byte| *byte != 0) =>
        {
            let digest_bytes: [u8; 32] = output[32..]
                .try_into()
                .map_err(|_| Error::InvalidCompletion)?;
            (digest, digest_bytes, None, pending.content_len)
        }
        Some(_) => return Err(Error::InvalidCompletion),
        None => (
            file_payload_digest(&output),
            [0; 32],
            Some(output),
            length as u32,
        ),
    };
    Ok(Completion::File {
        receipt: KlogStorageFileCompletedV1 {
            request_seq: pending.seq,
            channel_generation: pending.attachment.generation,
            opcode: pending.opcode,
            byte_len,
            attach_receipt_digest: pending.attachment.receipt_digest,
            name_digest: pending.name_digest,
            payload_digest,
            save_receipt_digest,
        },
        content,
    })
}

fn not_submitted_receipt(
    recipient: Recipient,
    name: &[u8],
    content: Option<&[u8]>,
    error: Error,
) -> Option<KlogStorageFileRejectedV1> {
    let reason = match error {
        Error::NotMapped => StorageFileRejectionV1::QueueNotMapped,
        Error::NotAttached => StorageFileRejectionV1::QueueNotAttached,
        _ => return None,
    };
    if !file_request_valid(name, content.unwrap_or_default().len()) {
        return None;
    }
    let opcode = recipient.opcode(content.is_some());
    let payload_digest = content.map(file_payload_digest).unwrap_or([0; 32]);
    Some(KlogStorageFileRejectedV1 {
        request_seq: 0,
        channel_generation: 0,
        opcode,
        reason,
        attach_receipt_digest: [0; 32],
        name_digest: file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, name),
        payload_digest,
    })
}

/// What DisplayOS has seen of the disk StorageOS serves on this channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Disk {
    /// This boot projected no channel (only the native boot does).
    NoChannel,
    /// StorageOS has not attached the channel yet.
    Unattached,
    /// Attached; no request has been answered yet.
    Attached,
    /// StorageOS answered from a disk.
    Present,
    /// StorageOS answered that this run has no disk.
    Absent,
    /// The disk had no room for a save.
    Full,
    /// A request failed on the disk, its outcome is unknown, or the channel
    /// left service.
    Failed,
}

/// Only primary file operations observe the disk used by the desktop.
fn disk_of_answer(recipient: Recipient, completion: &Result<Completion, Error>) -> Option<Disk> {
    if !matches!(
        recipient,
        Recipient::Command
            | Recipient::Composition { .. }
            | Recipient::Document { .. }
            | Recipient::History
    ) {
        return None;
    }
    Some(match completion {
        Ok(Completion::WorkspaceAttached | Completion::Reader(_)) => return None,
        Ok(Completion::File { .. }) => Disk::Present,
        Ok(Completion::Rejected { reason, .. }) => match StorageFileRejectionV1::from_code(*reason)
        {
            Some(StorageFileRejectionV1::DeviceUnavailable) => Disk::Absent,
            // It looked and found no such file: the disk answered.
            Some(StorageFileRejectionV1::FileNotFound) => Disk::Present,
            Some(StorageFileRejectionV1::CapacityExhausted) => Disk::Full,
            _ => Disk::Failed,
        },
        Err(_) => Disk::Failed,
    })
}

/// The disk through the channel (`None`: not projected): a channel out of
/// service has failed; an attached (or re-attaching) one says what its last
/// answer said.
pub(crate) fn disk_of_channel(server_state: Option<u32>, answer: Option<Disk>) -> Disk {
    match server_state {
        None => Disk::NoChannel,
        Some(STORAGE_CHANNEL_SERVER_ATTACHED) => answer.unwrap_or(Disk::Attached),
        Some(STORAGE_CHANNEL_SERVER_UNATTACHED) => answer.unwrap_or(Disk::Unattached),
        Some(_) => Disk::Failed,
    }
}

fn answer_code(disk: Disk) -> u8 {
    match disk {
        Disk::Present => 1,
        Disk::Absent => 2,
        Disk::Full => 3,
        _ => 4,
    }
}

fn answer_of_code(code: u8) -> Option<Disk> {
    match code {
        0 => None,
        1 => Some(Disk::Present),
        2 => Some(Disk::Absent),
        3 => Some(Disk::Full),
        _ => Some(Disk::Failed),
    }
}

/// Whether this boot projected the channel (only the native boot does).
#[cfg(target_os = "none")]
pub(crate) fn channel_mapped() -> bool {
    CLIENT.lock().is_some()
}

/// The disk the desktop saves to, as the channel shows it now.
#[cfg(target_os = "none")]
pub(crate) fn disk_state() -> Disk {
    let state = CLIENT
        .lock()
        .as_ref()
        .map(|client| client.header().server_state.load(SeqCst));
    disk_of_channel(state, answer_of_code(LAST_ANSWER.load(Acquire)))
}

#[cfg(target_os = "none")]
pub(crate) fn init(boot: &libos_common::bootinfo::BootInfo) {
    use libos_common::cap::Perm;

    // StorageOS and this client are the only recipients of these caps.
    let caps = unsafe { boot.storage_caps() };
    if !abi::storage_channel::storage_channel_caps_valid_v1(caps) {
        return;
    }
    let mut client = CLIENT.lock();
    if client.is_some() {
        return;
    }
    if kagiroi_compat_rt::map_caps_slice(caps, CHANNEL_UVA, Perm::R | Perm::W).is_err() {
        return;
    }
    *client = Some(Client {
        traffic: transfers::Meter::default(),
        base: CHANNEL_UVA,
        pending: None,
        waiting_command: None,
        strays: Vec::new(),
        answers: VecDeque::new(),
    });
}

/// The shell accepts a single hex module. No file lookup, path expansion or
/// decoding of a command supplied by the program is involved.
fn reader_module<'a, 'b>(
    command: &'a str,
    out: &'b mut [u8; MAX_MODULE_BYTES],
) -> Result<(&'a str, Option<&'b [u8]>), Error> {
    if !command.starts_with("wasm ")
        && !(cfg!(all(debug_assertions, feature = "reader-page")) && command.starts_with("native "))
    {
        return Ok((command, None));
    }
    let (name, hex) = command.rsplit_once(' ').ok_or(Error::InvalidInput)?;
    if hex.is_empty() || hex.len() % 2 != 0 || hex.len() > 2 * out.len() {
        return Err(Error::InvalidInput);
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(Error::InvalidInput),
    };
    for (dst, pair) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        *dst = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Ok((name, Some(&out[..hex.len() / 2])))
}

#[cfg(target_os = "none")]
pub(crate) fn submit_reader_control(command: &str) -> Result<(), Error> {
    // No deferred change behind a background request. On Busy the operator
    // can read status and choose whether to submit again.
    let mut buf = [0; MAX_MODULE_BYTES];
    #[cfg(debug_assertions)]
    let name;
    #[cfg(debug_assertions)]
    let (command, module) = if let Some(source) = command.strip_prefix("build ") {
        let (key, bytes) = reader_source::compile(source, &mut buf)?;
        name = key;
        (name.as_str(), Some(bytes))
    } else {
        reader_module(command, &mut buf)?
    };
    #[cfg(not(debug_assertions))]
    let (command, module) = reader_module(command, &mut buf)?;
    let origin = crate::pty::origin();
    CLIENT.lock().as_mut().ok_or(Error::NotMapped)?.submit_for(
        command.as_bytes(),
        module,
        crate::orchestrator::monotonic_ms(),
        Recipient::ReaderControl { origin },
        None,
    )
}

#[cfg(target_os = "none")]
pub(crate) fn submit_build_volume(name: &str, content: Option<&str>) -> Result<(), Error> {
    if name.len() != 32
        || !name.bytes().all(|b| b.is_ascii_hexdigit())
        || content.is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(Error::InvalidInput);
    }
    submit_cli(Recipient::BuildVolume, name, content)
}

#[cfg(target_os = "none")]
pub(crate) fn submit_command(name: &str, content: Option<&str>) -> Result<(), Error> {
    #[cfg(feature = "live-source")]
    if content.is_some() && name.starts_with("el1.") {
        return Err(Error::InvalidInput);
    }
    if content.is_some() && (name.starts_with("tool.") || name.starts_with("job.")) {
        return Err(Error::InvalidInput);
    }
    submit_cli(Recipient::Command, name, content)
}

#[cfg(all(target_os = "none", feature = "live-source"))]
pub(crate) fn evolve(parent: u32, next: u32, token: &str) -> Result<(), Error> {
    let (request, watch) = if token.starts_with('g') {
        if !cfg!(target_arch = "aarch64") || REPAIR.lock().is_some() {
            return Err(Error::InvalidInput);
        }
        let (request, watch) =
            live_source::RepairWatch::arm(parent, next, token).ok_or(Error::InvalidInput)?;
        (request, Some(watch))
    } else {
        let request = live_source::Request::new(parent, next, token).ok_or(Error::InvalidInput)?;
        (request, None)
    };
    if parent == 0 {
        return save_source(request, &[], None);
    }
    submit_cli(
        Recipient::LiveSource(request, watch),
        &alloc::format!("el1.{parent}"),
        None,
    )
}

#[cfg(all(target_os = "none", feature = "live-source"))]
fn save_source(
    request: live_source::Request,
    source: &[u8],
    watch: Option<live_source::RepairWatch>,
) -> Result<(), Error> {
    let (name, output) = request.build(source).ok_or(Error::InvalidInput)?;
    let who = match watch {
        None => Recipient::Command,
        Some(watch) => Recipient::ArmRepair(watch, live_source::fingerprint(output.as_bytes())),
    };
    submit_cli(who, &name, Some(&output))
}

#[cfg(all(target_os = "none", feature = "live-source"))]
struct ArmedRepair {
    watch: live_source::RepairWatch,
    hash: [u8; 32],
    until: u64,
    poll_at: u64,
}

#[cfg(all(target_os = "none", feature = "live-source"))]
static REPAIR: spin::Mutex<Option<ArmedRepair>> = spin::Mutex::new(None);

// Called from the sole owner of the terminal event loop. An incomplete
// observation is read-only. Consume a settled observation before dispatch,
// even on error: there is never a second, ambiguous write. No lock held
// over telemetry, StorageOS, or source generation.
#[cfg(all(target_os = "none", target_arch = "aarch64", feature = "live-source"))]
fn check_repair(now: u64) {
    let mut armed = {
        let mut slot = REPAIR.lock();
        let Some(armed) = slot.as_ref() else {
            return;
        };
        if now >= armed.until {
            *slot = None;
            return;
        }
        if now < armed.poll_at {
            return;
        }
        slot.take().unwrap()
    };
    match libos_common::live_rollback_observation() {
        Ok(None) => {
            armed.poll_at = now.saturating_add(40);
            *REPAIR.lock() = Some(armed);
        }
        Ok(Some(facts)) => {
            if let Some((name, request)) = armed.watch.observe(facts) {
                let _ = submit_cli(Recipient::InspectRepair(request, armed.hash), &name, None);
            }
        }
        Err(_) => {}
    }
}

#[cfg(target_os = "none")]
fn submit_cli(recipient: Recipient, name: &str, content: Option<&str>) -> Result<(), Error> {
    let name = name.as_bytes();
    let content = content.map(str::as_bytes);
    let outcome = CLIENT
        .lock()
        .as_mut()
        .map_or(Err(Error::NotMapped), |client| {
            client.submit_command_for(
                name,
                content,
                crate::orchestrator::monotonic_ms(),
                recipient,
            )
        });
    if let Err(error) = outcome
        && let Some(receipt) = not_submitted_receipt(recipient, name, content, error)
    {
        crate::trace::klog2::emit_storage_file_rejected(&receipt);
    }
    outcome
}

/// Reads `blocks` (1..=8) sectors of the desktop disk at `lba` for `pkg`,
/// waiting for the answer, and first for the requests before it
/// ([`Client::settle`]).
#[cfg(target_os = "none")]
pub(crate) fn read_disk_blocks(lba: u64, blocks: u32) -> Result<Vec<u8>, Error> {
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.settle(&mut crate::orchestrator::monotonic_ms, &mut || {
        crate::ui::runtime::yield_once()
    })?;
    client.block_request(
        lba,
        blocks,
        None,
        &mut crate::orchestrator::monotonic_ms,
        &mut || crate::ui::runtime::yield_once(),
    )
}

/// Reads `sectors` sectors of the desktop disk at `lba` for `pkg`, up to
/// four raw reads of 8 sectors in flight, after the requests before it.
#[cfg(target_os = "none")]
pub(crate) fn read_disk_span(lba: u64, sectors: u64) -> Result<Vec<u8>, Error> {
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.settle(&mut crate::orchestrator::monotonic_ms, &mut || {
        crate::ui::runtime::yield_once()
    })?;
    client.block_read_span(
        lba,
        sectors,
        &mut crate::orchestrator::monotonic_ms,
        &mut || crate::ui::runtime::yield_once(),
    )
}

/// Writes whole sectors of the desktop disk at `lba` for `pkg` (StorageOS
/// holds writes into the package store image to its writer rules).
#[cfg(target_os = "none")]
pub(crate) fn write_disk_blocks(lba: u64, data: &[u8]) -> Result<(), Error> {
    let blocks = u32::try_from(data.len() / 512).map_err(|_| Error::InvalidInput)?;
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.settle(&mut crate::orchestrator::monotonic_ms, &mut || {
        crate::ui::runtime::yield_once()
    })?;
    client
        .block_request(
            lba,
            blocks,
            Some(data),
            &mut crate::orchestrator::monotonic_ms,
            &mut || crate::ui::runtime::yield_once(),
        )
        .map(|_| ())
}

/// Queue a named-file operation on the same authenticated channel as the CLI.
#[cfg(target_os = "none")]
pub(crate) fn submit_owner_file(
    job: u64,
    name: &[u8],
    content: Option<&[u8]>,
) -> Result<(), Error> {
    if !abi::storage::owner_file::permitted_name(true, name) {
        return Err(Error::InvalidInput);
    }
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.submit_for(
        name,
        content,
        crate::orchestrator::monotonic_ms(),
        Recipient::OwnerFile { job },
        None,
    )
}

#[cfg(target_os = "none")]
pub(crate) fn submit_composition(
    name: &str,
    content: Option<&[u8]>,
    generation: u64,
) -> Result<(), Error> {
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.submit_for(
        name.as_bytes(),
        content,
        crate::orchestrator::monotonic_ms(),
        Recipient::Composition { generation },
        None,
    )
}

/// The authenticated terminal supervisor owns this exact file operation.
#[cfg(target_os = "none")]
pub(crate) fn submit_service(name: &str, content: Option<&[u8]>, trace: u64) -> Result<(), Error> {
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.submit_command_for(
        name.as_bytes(),
        content,
        crate::orchestrator::monotonic_ms(),
        Recipient::Service { trace },
    )
}

/// Gives a document's file to the channel. Only the document store calls
/// this, one request at a time.
#[cfg(target_os = "none")]
pub(crate) fn submit_document(
    name: &str,
    content: Option<&[u8]>,
    report: bool,
) -> Result<(), Error> {
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.submit_for(
        name.as_bytes(),
        content,
        crate::orchestrator::monotonic_ms(),
        Recipient::Document { report },
        None,
    )
}

/// Gives the history's file to the channel: read once at boot, then
/// written whole when lines were added. Only `history_store` calls this.
#[cfg(target_os = "none")]
pub(crate) fn submit_history(name: &str, content: Option<&str>) -> Result<(), Error> {
    let mut guard = CLIENT.lock();
    let client = guard.as_mut().ok_or(Error::NotMapped)?;
    client.submit_for(
        name.as_bytes(),
        content.map(str::as_bytes),
        crate::orchestrator::monotonic_ms(),
        Recipient::History,
        None,
    )
}

#[cfg(target_os = "none")]
pub(crate) fn unknown_outcome() -> bool {
    CLIENT
        .lock()
        .as_ref()
        .is_some_and(|client| client.pending.as_ref().is_some_and(|p| p.timed_out))
}

#[cfg(target_os = "none")]
pub(crate) fn has_pending_wait() -> bool {
    #[cfg(all(debug_assertions, feature = "reader-restart"))]
    if STUDY.lock().busy() {
        return true;
    }
    CLIENT.lock().as_ref().is_some_and(|client| {
        client.waiting_command.is_some()
            || !client.answers.is_empty()
            || client
                .pending
                .as_ref()
                .is_some_and(|pending| !pending.timed_out)
    })
}

#[cfg(target_os = "none")]
fn forward_workspace_offer(now: u64) {
    use abi::linux_workspace::{READ_REGION_OFFER, REGION_OFFER_BYTES, RegionOffer};
    use core::sync::atomic::{AtomicU64, Ordering};
    static SENT: AtomicU64 = AtomicU64::new(0);
    if !matches!(
        option_env!("STORAGEOS_FEATURES"),
        Some("self-host-workspace-mount" | "self-host-image-volume")
    ) {
        return;
    }
    if SENT.load(Ordering::Acquire) != 0 {
        return;
    }
    let mut bytes = [0u8; REGION_OFFER_BYTES];
    let found = kagiroi_rt::sys::syscall6(
        abi::syscall::SYS_EXO_LINUX_WORKSPACE_CHANNEL_V1,
        READ_REGION_OFFER as usize,
        bytes.as_mut_ptr() as usize,
        bytes.len(),
        0,
        0,
        0,
    );
    if found != Ok(1) {
        return;
    }
    let Some(offer) = RegionOffer::decode(&bytes) else {
        return;
    };
    let mut guard = CLIENT.lock();
    if let Some(client) = guard.as_mut()
        && client
            .submit_for(
                b"workspace",
                Some(&bytes),
                now,
                Recipient::WorkspaceAttach,
                None,
            )
            .is_ok()
    {
        SENT.store(offer.workspace.generation, Ordering::Release);
    }
}

#[cfg(all(target_os = "none", debug_assertions, feature = "reader-restart"))]
pub(crate) fn reader_report() -> reader_model::Report {
    STUDY.lock().report
}

#[cfg(all(target_os = "none", debug_assertions, feature = "reader-restart"))]
pub(crate) fn reader_open(tag: &str) -> bool {
    let now = crate::orchestrator::monotonic_ms();
    let accepted = STUDY.lock().open(tag, now);
    if accepted {
        crate::ui::shell_feed::request_refresh();
    }
    accepted
}

#[cfg(all(target_os = "none", debug_assertions, feature = "reader-restart"))]
pub(crate) fn reader_press(press: reader_model::Press) {
    let now = crate::orchestrator::monotonic_ms();
    let _ = STUDY.lock().press(press, now);
    crate::ui::shell_feed::request_refresh();
}

#[cfg(target_os = "none")]
pub(crate) fn poll_command(now: u64) -> bool {
    #[cfg(all(feature = "live-source", target_arch = "aarch64"))]
    check_repair(now);
    forward_workspace_offer(now);
    #[cfg(all(debug_assertions, feature = "reader-restart"))]
    {
        let mut study = STUDY.lock();
        if study.busy() {
            let revision = study.report.revision;
            study.pump(CLIENT.lock().as_mut(), now);
            if study.report.revision != revision {
                drop(study);
                crate::ui::shell_feed::request_refresh();
            }
        }
    }
    let finished = CLIENT
        .lock()
        .as_mut()
        .and_then(|client| client.poll_routed(now));
    let Some((recipient, completion)) = finished else {
        return false;
    };
    #[cfg(all(debug_assertions, feature = "reader-restart"))]
    if let Recipient::Study { .. } = recipient {
        use crate::trace::klog2;
        match &completion {
            Ok(Completion::Reader(row)) => klog2::emit_storage_reader_observed(row),
            Ok(Completion::File { receipt, .. }) => klog2::emit_storage_file_completed(receipt),
            Ok(Completion::Rejected {
                receipt: Some(row), ..
            }) => klog2::emit_storage_file_rejected(row),
            _ => (),
        }
        STUDY.lock().completed(&completion, now);
        crate::ui::shell_feed::request_refresh();
        return false;
    }
    if let Recipient::ReaderControl { origin } = recipient {
        // A reader status is not a file load or a durability witness.
        use crate::drivers::framebuffer::write_str;
        write_str("\n");
        match &completion {
            Ok(Completion::Reader(row)) => {
                crate::trace::klog2::emit_storage_reader_observed(row);
                crate::runtime::run_job::reader_observed(origin, row);
                match row.outcome {
                    ReaderOutcomeV1::State(state) => write_str(&alloc::format!("{state}")),
                    ReaderOutcomeV1::InvalidProgram => {
                        write_str("reader: rejected (invalid program)")
                    }
                    ReaderOutcomeV1::Stale => write_str("reader: rejected (stale generation)"),
                    ReaderOutcomeV1::NotReady => {
                        write_str("reader: rejected (selection not qualified)")
                    }
                    ReaderOutcomeV1::Missing => write_str("reader: rejected (file not found)"),
                }
            }
            Ok(Completion::Rejected { reason, .. })
                if *reason == StorageFileRejectionV1::DeviceUnavailable as u32 =>
            {
                write_str("reader: rejected (device unavailable)")
            }
            Ok(Completion::Rejected { .. }) => write_str("reader: rejected"),
            _ => write_str("reader: outcome unknown, check status"),
        }
        write_str("\n");
        return true;
    }
    if let Recipient::OwnerFile { job } = recipient {
        crate::runtime::codex_login::owner_store::storage_completed(job, completion);
        return false;
    }
    if recipient == Recipient::Command
        && let Ok(Completion::File {
            receipt,
            content: None,
        }) = &completion
    {
        crate::ui::terminal::tuning::bench::exported(&receipt.name_digest);
    }
    if let Some(disk) = disk_of_answer(recipient, &completion) {
        LAST_ANSWER.store(answer_code(disk), Release);
    }
    if recipient == Recipient::WorkspaceAttach {
        return false;
    }
    if let Recipient::Composition { generation } = recipient {
        crate::ui::shell_store::completed(generation, completion);
        return false;
    }
    if recipient == Recipient::History {
        crate::shell::history_store::completed(completion);
        return false;
    }
    if let Recipient::Document { report } = recipient {
        if report && let Ok(Completion::File { receipt, .. }) = &completion {
            crate::trace::klog2::emit_storage_file_completed(receipt);
        }
        crate::storage::documents::completed(completion);
        return false;
    }
    match &completion {
        Ok(Completion::File { receipt, .. }) => {
            crate::trace::klog2::emit_storage_file_completed(receipt)
        }
        Ok(Completion::Rejected {
            receipt: Some(receipt),
            ..
        }) => crate::trace::klog2::emit_storage_file_rejected(receipt),
        _ => {}
    }
    if let Recipient::Service { trace } = recipient {
        crate::runtime::run_job::storage_completed(trace, completion);
        return false;
    }
    #[cfg(feature = "live-source")]
    if let Recipient::ArmRepair(watch, hash) = recipient {
        if matches!(completion, Ok(Completion::File { content: None, .. })) {
            *REPAIR.lock() = Some(ArmedRepair {
                watch,
                hash,
                poll_at: now,
                until: now.saturating_add(60_000),
            });
        }
        return false;
    }
    #[cfg(feature = "live-source")]
    if let Recipient::InspectRepair(request, hash) = recipient {
        if let Ok(Completion::File {
            content: Some(source),
            ..
        }) = completion
            && live_source::fingerprint(&source) == hash
            && let Some((name, output)) = request.build(&source)
        {
            let _ = submit_cli(Recipient::SaveRepair, &name, Some(&output));
        }
        return false;
    }
    #[cfg(feature = "live-source")]
    if recipient == Recipient::SaveRepair {
        // The ordinary completion witness above and a read of the resulting
        // volume, not a message over the user's editor, prove this write.
        return false;
    }
    #[cfg(feature = "live-source")]
    if let Recipient::LiveSource(request, watch) = recipient {
        if let Ok(Completion::File {
            content: Some(source),
            ..
        }) = completion
            && save_source(request, &source, watch).is_ok()
        {
            return false;
        }
        crate::drivers::framebuffer::write_str("[storage] source update refused\n");
        return true;
    }
    use crate::drivers::framebuffer::write_str;
    write_str("\n");
    match completion {
        Ok(Completion::WorkspaceAttached | Completion::Reader(_)) => return false,
        Ok(Completion::File { content, .. }) => {
            match content.as_deref().map(core::str::from_utf8) {
                None => write_str("[storage] saved\n"),
                Some(Ok(text)) => {
                    write_str(text);
                    write_str("\n");
                }
                Some(Err(_)) => write_str("[storage] invalid UTF-8 in file\n"),
            }
        }
        Ok(Completion::Rejected { reason, .. }) => {
            write_str(&alloc::format!("[storage] Rejected({reason})\n"))
        }
        Err(error) => write_str(&alloc::format!("[storage] {error:?}\n")),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage_channel::{
        STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1, STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1,
    };
    use alloc::boxed::Box;

    #[repr(align(8))]
    pub(super) struct Pages([u8; STORAGE_CHANNEL_PAGES_V1 * STORAGE_CHANNEL_PAGE_BYTES_V1]);

    pub(super) fn setup() -> (Box<Pages>, Client) {
        let mut pages = Box::new(Pages(
            [0; STORAGE_CHANNEL_PAGES_V1 * STORAGE_CHANNEL_PAGE_BYTES_V1],
        ));
        let client = Client {
            traffic: transfers::Meter::default(),
            base: pages.0.as_mut_ptr() as usize,
            pending: None,
            waiting_command: None,
            strays: Vec::new(),
            answers: VecDeque::new(),
        };
        let h = client.header();
        h.magic.store(STORAGE_CHANNEL_MAGIC_V1, Relaxed);
        h.version.store(STORAGE_CHANNEL_VERSION_V1, Relaxed);
        h.page_count.store(STORAGE_CHANNEL_PAGES_V1 as u32, Relaxed);
        h.slot_count
            .store(STORAGE_CHANNEL_SLOT_COUNT_V1 as u32, Relaxed);
        h.slot_data_bytes
            .store(STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 as u32, Relaxed);
        h.generation.store(1, Relaxed);
        h.next_seq.store(1, Relaxed);
        h.attach_receipt_digest[0].store(1, Relaxed);
        (pages, client)
    }

    #[test]
    fn answers_say_whether_a_disk_is_there_and_the_channel_state_comes_first() {
        let rejected = |reason: StorageFileRejectionV1| {
            Ok(Completion::Rejected {
                reason: reason as u32,
                receipt: None,
            })
        };
        let file = |content: Option<Vec<u8>>| {
            Ok(Completion::File {
                receipt: KlogStorageFileCompletedV1 {
                    request_seq: 1,
                    channel_generation: 1,
                    opcode: STORAGE_CHANNEL_OP_FILE_LOAD_V1,
                    byte_len: 0,
                    attach_receipt_digest: [1; 32],
                    name_digest: [2; 32],
                    payload_digest: [3; 32],
                    save_receipt_digest: [0; 32],
                },
                content,
            })
        };
        for (answer, disk) in [
            (file(None), Disk::Present),
            (file(Some(b"side = left".to_vec())), Disk::Present),
            // The boot read on a fresh disk: it looked and found nothing.
            (
                rejected(StorageFileRejectionV1::FileNotFound),
                Disk::Present,
            ),
            (
                rejected(StorageFileRejectionV1::DeviceUnavailable),
                Disk::Absent,
            ),
            (
                rejected(StorageFileRejectionV1::CapacityExhausted),
                Disk::Full,
            ),
            (
                rejected(StorageFileRejectionV1::FileNotCommitted),
                Disk::Failed,
            ),
            (
                Ok(Completion::Rejected {
                    reason: 9999,
                    receipt: None,
                }),
                Disk::Failed,
            ),
            (Err(Error::UnknownOutcome), Disk::Failed),
            (Err(Error::InvalidCompletion), Disk::Failed),
        ] {
            let seen = disk_of_answer(Recipient::Command, &answer).expect("primary file answer");
            assert_eq!(
                disk_of_answer(Recipient::Composition { generation: 1 }, &answer),
                Some(disk)
            );
            // The history's file is on the same disk as the composition.
            assert_eq!(disk_of_answer(Recipient::History, &answer), Some(disk));
            assert_eq!(disk_of_answer(Recipient::BuildVolume, &answer), None);
            assert_eq!(disk_of_answer(Recipient::WorkspaceAttach, &answer), None);
            assert_eq!(seen, disk);
            assert_eq!(answer_of_code(answer_code(seen)), Some(disk));
        }
        assert_eq!(
            disk_of_answer(Recipient::Command, &Ok(Completion::WorkspaceAttached)),
            None
        );
        assert_eq!(answer_of_code(0), None);
        use abi::storage_channel::{
            STORAGE_CHANNEL_SERVER_DETACHED, STORAGE_CHANNEL_SERVER_QUARANTINED,
        };
        assert_eq!(disk_of_channel(None, Some(Disk::Present)), Disk::NoChannel);
        assert_eq!(
            disk_of_channel(Some(STORAGE_CHANNEL_SERVER_UNATTACHED), None),
            Disk::Unattached
        );
        assert_eq!(
            disk_of_channel(Some(STORAGE_CHANNEL_SERVER_ATTACHED), None),
            Disk::Attached
        );
        assert_eq!(
            disk_of_channel(Some(STORAGE_CHANNEL_SERVER_ATTACHED), Some(Disk::Absent)),
            Disk::Absent
        );
        for state in [
            STORAGE_CHANNEL_SERVER_QUARANTINED,
            STORAGE_CHANNEL_SERVER_DETACHED,
            77,
        ] {
            assert_eq!(
                disk_of_channel(Some(state), Some(Disk::Present)),
                Disk::Failed
            );
        }
    }

    pub(super) fn complete(client: &Client, seq: u64, payload: &[u8], error: u32, reason: u32) {
        let (slot, data) = client.slot(seq).unwrap();
        unsafe { core::ptr::copy_nonoverlapping(payload.as_ptr(), data, payload.len()) };
        client.header().next_seq.store(seq + 1, Relaxed);
        slot.payload_len.store(payload.len() as u32, Relaxed);
        slot.completion_error.store(error, Relaxed);
        slot.completion_reason.store(reason, Relaxed);
        slot.state.store(STORAGE_CHANNEL_SLOT_COMPLETED, Release);
    }

    /// A StorageOS stand-in on the same pages: takes every submitted request
    /// in sequence order (as `take_next` does) and answers a raw read with
    /// sector `n` filled with the low byte of `n`. Returns how many were
    /// waiting when it looked.
    pub(super) fn serve_reads(server: &Client) -> usize {
        let header = server.header();
        let waiting = (0..STORAGE_CHANNEL_SLOT_COUNT_V1 as u64)
            .filter(|k| {
                let seq = header.next_seq.load(Acquire) + k;
                server.slot(seq).unwrap().0.state.load(Acquire) == STORAGE_CHANNEL_SLOT_SUBMITTED
            })
            .count();
        loop {
            let seq = header.next_seq.load(Acquire);
            let (slot, data) = server.slot(seq).unwrap();
            if slot.state.load(Acquire) != STORAGE_CHANNEL_SLOT_SUBMITTED {
                return waiting;
            }
            assert_eq!(slot.seq.load(Relaxed), seq);
            assert_eq!(
                slot.opcode.load(Relaxed),
                abi::storage::StorageOpcode::Read as u32
            );
            let lba = slot.lba.load(Relaxed);
            let blocks = slot.block_count.load(Relaxed) as u64;
            assert!((1..=8).contains(&blocks));
            for n in 0..blocks {
                unsafe { core::ptr::write_bytes(data.add(n as usize * 512), (lba + n) as u8, 512) };
            }
            header.next_seq.store(seq + 1, Release);
            slot.payload_len.store((blocks * 512) as u32, Relaxed);
            slot.state.store(STORAGE_CHANNEL_SLOT_COMPLETED, Release);
        }
    }

    #[test]
    fn a_disk_without_a_store_never_submits_a_probe_past_its_last_sector() {
        let (_pages, mut client) = setup();
        let h = client.header();
        h.capacity_generation.store(1, Relaxed);
        h.primary_sectors.store(128, Relaxed);
        h.server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        assert_eq!(
            client.block_read_span(128, 16, &mut || 0, &mut || panic!(
                "sent store probe past EOF"
            )),
            Err(Error::OutOfRange)
        );
        assert_eq!(
            client.block_read_span(120, 16, &mut || 0, &mut || panic!(
                "submitted a partial probe"
            )),
            Err(Error::OutOfRange)
        );
        assert_eq!(
            client.block_request(128, 1, None, &mut || 0, &mut || panic!(
                "sent one sector past EOF"
            )),
            Err(Error::OutOfRange)
        );
        assert_eq!(
            client.block_request(u64::MAX, 1, None, &mut || 0, &mut || panic!("wrapped LBA")),
            Err(Error::OutOfRange)
        );
        assert_eq!(client.header().next_seq.load(Acquire), 1);
        for i in 1..=STORAGE_CHANNEL_SLOT_COUNT_V1 as u64 {
            assert_eq!(
                client.slot(i).unwrap().0.state.load(Acquire),
                STORAGE_CHANNEL_SLOT_EMPTY
            );
        }
        // During reattachment a reader may still hold the old generation.
        // Seeing a smaller size from the next attachment must also reveal
        // the close, even before capacity_generation is published.
        let old = client.attachment().unwrap();
        let h = client.header();
        h.server_state
            .store(STORAGE_CHANNEL_SERVER_UNATTACHED, SeqCst);
        h.primary_sectors.store(64, Release);
        assert_eq!(
            client.check_read_end(old, Some(128)),
            Err(Error::NotAttached)
        );
        h.primary_sectors.store(128, Release);
        h.server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, SeqCst);
        let server = Client {
            traffic: transfers::Meter::default(),
            base: client.base,
            pending: None,
            waiting_command: None,
            strays: Vec::new(),
            answers: VecDeque::new(),
        };
        let mut read = |lba| {
            client
                .block_read_span(lba, 8, &mut || 0, &mut || {
                    serve_reads(&server);
                })
                .unwrap()
        };
        assert_eq!(read(120).len(), 4096);
        // Older servers leave these reserved words unchanged on reattach.
        server.header().generation.store(2, Release);
        assert_eq!(read(128).len(), 4096);
        server.header().primary_sectors.store(0, Relaxed);
        server.header().capacity_generation.store(2, Release);
        assert_eq!(read(136).len(), 4096);
    }

    #[test]
    fn a_span_of_raw_reads_keeps_every_slot_busy_and_comes_back_in_order() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let server = Client {
            traffic: transfers::Meter::default(),
            base: client.base,
            pending: None,
            waiting_command: None,
            strays: Vec::new(),
            answers: VecDeque::new(),
        };
        let mut most = 0;
        let mut clock = 0u64;
        // 37 sectors: four requests of 8 and one of 5.
        let bytes = client
            .block_read_span(
                100,
                37,
                &mut || {
                    clock += 1;
                    clock
                },
                &mut || most = most.max(serve_reads(&server)),
            )
            .unwrap();
        assert_eq!(bytes.len(), 37 * 512);
        for n in 0..37u64 {
            assert!(
                bytes[n as usize * 512..][..512]
                    .iter()
                    .all(|&b| b == (100 + n) as u8)
            );
        }
        assert_eq!(most, STORAGE_CHANNEL_SLOT_COUNT_V1);
        assert_eq!(client.header().next_seq.load(Acquire), 6);
        for seq in 6..10 {
            assert_eq!(
                client.slot(seq).unwrap().0.state.load(Acquire),
                STORAGE_CHANNEL_SLOT_EMPTY
            );
        }
        // A single request after it still works.
        let one = client
            .block_request(7, 1, None, &mut || 0, &mut || {
                serve_reads(&server);
            })
            .unwrap();
        assert!(one.iter().all(|&b| b == 7));
    }

    /// The desktop was saving which programs are open when a button's
    /// `pkg run --old-data` read the disk: the line took the disk for one
    /// without a store.
    #[test]
    fn a_line_lets_the_desktops_own_saving_finish_and_its_answer_is_kept() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let server = Client {
            traffic: transfers::Meter::default(),
            base: client.base,
            pending: None,
            waiting_command: None,
            strays: Vec::new(),
            answers: VecDeque::new(),
        };
        client
            .submit_for(b"lines", None, 0, Recipient::History, None)
            .unwrap();
        assert_eq!(
            client.block_request(0, 1, None, &mut || 0, &mut || {}),
            Err(Error::Busy)
        );
        let mut waits = 0;
        client
            .settle(&mut || 0, &mut || {
                waits += 1;
                if waits == 3 {
                    complete(&server, 1, b"", 0, 0);
                }
            })
            .unwrap();
        assert_eq!(waits, 3);
        let bytes = client
            .block_request(8, 1, None, &mut || 0, &mut || {
                serve_reads(&server);
            })
            .unwrap();
        assert!(bytes.iter().all(|&b| b == 8));
        assert!(matches!(
            client.poll_routed(0),
            Some((Recipient::History, _))
        ));
        assert!(client.poll_routed(0).is_none());

        // One that is not answered is not waited for without end.
        client.submit(b"stuck", None, 0).unwrap();
        let mut clock = 0;
        assert_eq!(
            client.settle(
                &mut || {
                    clock += 100;
                    clock
                },
                &mut || {},
            ),
            Err(Error::Busy)
        );
        assert!((SETTLE_MS..SETTLE_MS + 300).contains(&clock));
        assert!(client.pending.is_some() && client.answers.is_empty());
    }

    #[test]
    fn a_timed_out_span_leaves_its_requests_to_poll_and_then_reads_again() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let server = Client {
            traffic: transfers::Meter::default(),
            base: client.base,
            pending: None,
            waiting_command: None,
            strays: Vec::new(),
            answers: VecDeque::new(),
        };
        let mut clock = 0u64;
        let result = client.block_read_span(
            0,
            64,
            &mut || {
                clock += REQUEST_TIMEOUT_MS;
                clock
            },
            &mut || {},
        );
        assert_eq!(result, Err(Error::UnknownOutcome));
        assert_eq!(client.pending.as_ref().map(|p| p.seq), Some(1));
        assert_eq!(
            client.strays.iter().map(|s| s.0).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        // Nothing new goes out until they are answered.
        assert_eq!(
            client.block_read_span(0, 8, &mut || 0, &mut || {}),
            Err(Error::Busy)
        );
        assert_eq!(
            client.block_request(0, 1, None, &mut || 0, &mut || {}),
            Err(Error::Busy)
        );
        serve_reads(&server);
        // The timed-out one is drained without a report; the strays are released.
        assert!(client.poll_routed(clock).is_none());
        assert!(client.pending.is_none() && client.strays.is_empty());
        let bytes = client
            .block_read_span(8, 16, &mut || 0, &mut || {
                serve_reads(&server);
            })
            .unwrap();
        assert!(bytes[..512].iter().all(|&b| b == 8));
        assert!(bytes[15 * 512..].iter().all(|&b| b == 23));
    }

    #[test]
    fn reattachment_rejects_a_late_reservation_and_a_revoked_publication() {
        let (_pages, mut client) = setup();
        let header = client.header();
        header
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, SeqCst);
        let previous = client.attachment().unwrap();
        header.generation.store(2, Release);
        let current = client.attachment().unwrap();
        let slot = client.slot(1).unwrap().0;
        // The old submitter reserved after the server had scanned this slot.
        slot.state.store(STORAGE_CHANNEL_SLOT_WRITING, SeqCst);
        assert_eq!(
            client.publish_submission(slot, previous),
            Err(Error::NotAttached)
        );
        assert_eq!(slot.state.load(Acquire), STORAGE_CHANNEL_SLOT_EMPTY);
        // No publication without the reservation, even with a matching generation.
        assert_eq!(
            client.publish_submission(slot, current),
            Err(Error::NotAttached)
        );
        client.submit(b"note", Some(b"new generation"), 1).unwrap();
        assert_eq!(client.pending.as_ref().unwrap().attachment.generation, 2);
        assert_eq!(
            client.slot(1).unwrap().0.state.load(Acquire),
            STORAGE_CHANNEL_SLOT_SUBMITTED
        );
    }

    #[test]
    fn native_program_is_never_received_as_a_volatile_schedule_or_an_untyped_string() {
        let mut buf = [0; MAX_MODULE_BYTES];
        let text = "native 0 report 0001";
        let (name, module) = reader_module(text, &mut buf).unwrap();
        let enabled = cfg!(all(debug_assertions, feature = "reader-page"));
        if enabled {
            assert_eq!(name, "native 0 report");
            assert_eq!(module, Some(&[0, 1][..]));
        } else {
            assert_eq!((name, module), (text, None));
        }
        let (_page, mut c) = setup();
        c.header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let recipient = Recipient::ReaderControl { origin: (1, 17) };
        assert_eq!(
            c.submit_for(b"native 0 report", None, 1, recipient, None),
            Err(Error::InvalidInput)
        );
        assert!(c.pending.is_none());
        assert_eq!(
            c.submit_for(b"native 0 report", Some(&[0, 1]), 1, recipient, None)
                .is_ok(),
            enabled
        );
    }

    #[test]
    fn module_control_binds_the_exact_bytes_before_freeing_the_slot() {
        use sha2::{Digest, Sha256};
        let mut buf = [0u8; MAX_MODULE_BYTES];
        for input in [
            "wasm 0 f ",
            "wasm 0 f 0",
            "wasm 0 f GG",
            "wasm 0 f 00\u{20}",
            "wasm 0 f \u{00fe}",
        ] {
            assert_eq!(reader_module(input, &mut buf), Err(Error::InvalidInput));
        }
        let long = alloc::format!("wasm 0 f {}", "ab".repeat(MAX_MODULE_BYTES + 1));
        assert_eq!(reader_module(&long, &mut buf), Err(Error::InvalidInput));
        let (name, data) = reader_module("wasm 0 f 0061736dAa", &mut buf).unwrap();
        assert_eq!((name, data), ("wasm 0 f", Some(b"\0asm\xaa".as_slice())));
        for matches in [true, false] {
            let (_pages, mut client) = setup();
            client
                .header()
                .server_state
                .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
            assert_eq!(
                client.submit_for(
                    b"status",
                    data,
                    1,
                    Recipient::ReaderControl { origin: (1, 17) },
                    None
                ),
                Err(Error::InvalidInput)
            );
            assert_eq!(
                client.submit_for(
                    name.as_bytes(),
                    None,
                    1,
                    Recipient::ReaderControl { origin: (1, 17) },
                    None
                ),
                Err(Error::InvalidInput)
            );
            client
                .submit_for(
                    name.as_bytes(),
                    data,
                    1,
                    Recipient::ReaderControl { origin: (1, 17) },
                    None,
                )
                .unwrap();
            assert_eq!(
                client.slot(1).unwrap().0.opcode.load(Relaxed),
                abi::storage_channel::STORAGE_CHANNEL_OP_READER_MODULE_V1
            );
            let mut state = ReaderStateV1 {
                generation: 1,
                module_digest: Sha256::digest(data.unwrap()).into(),
                ..ReaderStateV1::default()
            };
            if !matches {
                state.module_digest[0] ^= 1;
            }
            complete(
                &client,
                1,
                state.encode(&mut [0; ReaderStateV1::MAX_BYTES]),
                0,
                0,
            );
            let (_, reply) = client.poll_routed(2).unwrap();
            if matches {
                let Ok(Completion::Reader(row)) = reply else {
                    panic!("wrong reader reply");
                };
                assert_eq!(row.outcome, ReaderOutcomeV1::State(state));
                assert_eq!(
                    row.command_digest,
                    module_command_digest(0, name.as_bytes(), data.unwrap())
                );
                assert_ne!(
                    row.command_digest,
                    module_command_digest(0, name.as_bytes(), b"unrelated")
                );
            } else {
                assert!(matches!(reply, Err(Error::InvalidCompletion)));
            }
        }
    }

    #[test]
    fn only_a_well_formed_retention_request_can_report_not_qualified() {
        let recipient = Recipient::ReaderControl { origin: (1, 17) };
        for (command, selection) in [
            ("status", false),
            ("keep 1 0123456789abcdef", true),
            ("retire 3 0123456789abcdef", true),
        ] {
            let (_pages, mut client) = setup();
            client
                .header()
                .server_state
                .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
            assert!(
                client
                    .submit_for(b"keep 1 other", None, 1, recipient, None)
                    .is_err()
            );
            client
                .submit_for(command.as_bytes(), None, 1, recipient, None)
                .unwrap();
            assert_eq!(
                client.slot(1).unwrap().0.opcode.load(Relaxed)
                    == abi::storage_channel::STORAGE_CHANNEL_OP_READER_SELECTION_V1,
                selection
            );
            complete(
                &client,
                1,
                b"",
                1,
                abi::storage::reader::selection::NOT_READY,
            );
            let (_, answer) = client.poll_routed(2).unwrap();
            if selection {
                assert!(matches!(
                    answer,
                    Ok(Completion::Reader(KlogStorageReaderObservedV1 {
                        outcome: ReaderOutcomeV1::NotReady,
                        ..
                    }))
                ));
            } else {
                assert!(matches!(answer, Err(Error::InvalidCompletion)));
            }
        }
    }

    #[test]
    fn reader_canary_rejection_never_implies_a_file_receipt_or_an_unknown_effect() {
        for reason in [
            StorageFileRejectionV1::FileNotFound,
            StorageFileRejectionV1::DeviceUnavailable,
        ] {
            for valid in [true, false] {
                let (_pages, mut client) = setup();
                client
                    .header()
                    .server_state
                    .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
                client
                    .submit_for(
                        b"apply 2 21 absent",
                        None,
                        1,
                        Recipient::ReaderControl { origin: (1, 17) },
                        None,
                    )
                    .unwrap();
                let error = if valid {
                    STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1
                } else {
                    STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1
                };
                complete(&client, 1, b"", error.into(), reason as u32);
                let (recipient, answer) = client.poll_routed(2).unwrap();
                assert_eq!(recipient, Recipient::ReaderControl { origin: (1, 17) });
                if valid && reason == StorageFileRejectionV1::FileNotFound {
                    assert!(matches!(
                        answer,
                        Ok(Completion::Reader(KlogStorageReaderObservedV1 {
                            request_seq: 1,
                            outcome: ReaderOutcomeV1::Missing,
                            ..
                        }))
                    ));
                } else if valid {
                    assert!(
                        matches!(answer,Ok(Completion::Rejected{receipt:None,reason:r}) if r==reason as u32)
                    );
                } else {
                    assert!(matches!(answer, Err(Error::InvalidCompletion)));
                }
                assert!(client.poll_routed(3).is_none());
            }
        }
    }

    #[test]
    fn live_reader_has_a_dedicated_opcode_and_never_claims_a_save() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client
            .submit_for(
                b"apply 0 2 report",
                None,
                1,
                Recipient::ReaderControl { origin: (1, 17) },
                None,
            )
            .unwrap();
        let (slot, _) = client.slot(1).unwrap();
        assert_eq!(
            slot.opcode.load(Relaxed),
            abi::storage_channel::STORAGE_CHANNEL_OP_READER_V1
        );
        let state = ReaderStateV1 {
            generation: 1,
            widths: [2, 0, 0, 0, 0, 0, 0, 0],
            ..ReaderStateV1::default()
        };
        complete(
            &client,
            1,
            state.encode(&mut [0; ReaderStateV1::MAX_BYTES]),
            0,
            0,
        );
        let Some((Recipient::ReaderControl { origin: (1, 17) }, Ok(Completion::Reader(row)))) =
            client.poll_routed(2)
        else {
            panic!("missing dedicated control reply")
        };
        assert_eq!(row.request_seq, 1);
        assert_eq!(row.channel_generation, 1);
        assert_eq!(row.outcome, ReaderOutcomeV1::State(state));
        assert_eq!(
            row.command_digest,
            file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, b"apply 0 2 report")
        );
        assert_eq!(
            KlogStorageReaderObservedV1::decode(
                row.encode(&mut [0; KlogStorageReaderObservedV1::MAX_BYTES])
            ),
            Some(row)
        );
    }

    #[test]
    fn reader_does_not_confuse_truncated_state_or_wrong_error_with_stale() {
        for (data, error, reason, stale) in [
            (b"".as_slice(), 1, STALE_GENERATION, true),
            (b"", 3, STALE_GENERATION, false),
            (b"reader g=1 code=2", 0, 0, false),
            (b"", 0, 0, false),
            (b"unexpected", 1, STALE_GENERATION, false),
        ] {
            let (_pages, mut client) = setup();
            client
                .header()
                .server_state
                .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
            client
                .submit_for(
                    b"undo 0",
                    None,
                    1,
                    Recipient::ReaderControl { origin: (1, 17) },
                    None,
                )
                .unwrap();
            complete(&client, 1, data, error, reason);
            let (_, result) = client.poll_routed(2).unwrap();
            if stale {
                assert!(matches!(
                    result,
                    Ok(Completion::Reader(KlogStorageReaderObservedV1 {
                        outcome: ReaderOutcomeV1::Stale,
                        ..
                    }))
                ));
            } else {
                assert!(matches!(result, Err(Error::InvalidCompletion)));
            }
        }
    }

    #[test]
    fn save_requires_attachment_and_the_exact_payload_digest() {
        let (_pages, mut client) = setup();
        assert_eq!(
            client.submit(b"note", Some(b"text"), 0),
            Err(Error::NotAttached)
        );
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client.submit(b"note", Some(b"text"), 1).unwrap();
        let mut receipt = [1; STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1];
        receipt[..32].copy_from_slice(&file_payload_digest(b"other"));
        complete(&client, 1, &receipt, 0, 0);
        assert!(matches!(
            client.poll(2),
            Some(Err(Error::InvalidCompletion))
        ));

        client.submit(b"note", Some(b"text"), 3).unwrap();
        receipt[..32].copy_from_slice(&file_payload_digest(b"text"));
        complete(&client, 2, &receipt, 0, 0);
        let Completion::File { receipt, content } = client.poll(4).unwrap().unwrap() else {
            panic!("save must complete");
        };
        assert!(content.is_none());
        assert_eq!(receipt.payload_digest, file_payload_digest(b"text"));
        assert_eq!(receipt.save_receipt_digest, [1; 32]);
        assert_eq!(receipt.request_seq, 2);
    }

    #[test]
    fn a_foreground_command_waits_for_the_composition_readback() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let destination = Recipient::Composition { generation: 5 };
        client
            .submit_for(b"shell.conf", None, 0, destination, None)
            .unwrap();
        client.submit(b"other", None, 1).unwrap();
        assert_eq!(client.submit(b"another", None, 1), Err(Error::Busy));
        complete(&client, 1, b"side = left", 0, 0);
        let (recipient, completed) = client.poll_routed(2).unwrap();
        assert_eq!(recipient, destination);
        assert!(
            matches!(completed, Ok(Completion::File { content: Some(bytes), .. }) if bytes == b"side = left")
        );
        assert!(client.poll_routed(3).is_none());
        complete(&client, 2, b"next file", 0, 0);
        assert!(matches!(client.poll_routed(4),
            Some((Recipient::Command, Ok(Completion::File { content: Some(bytes), .. }))) if bytes == b"next file"));
    }

    #[test]
    fn a_timed_out_background_request_never_sends_its_waiting_command() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client
            .submit_for(
                b"shell.conf",
                None,
                0,
                Recipient::Composition { generation: 0 },
                None,
            )
            .unwrap();
        client.submit(b"note", Some(b"data"), 1).unwrap();
        let deadline = client.pending.as_ref().unwrap().deadline_ms;
        assert!(matches!(
            client.poll_routed(deadline),
            Some((Recipient::Composition { .. }, Err(Error::UnknownOutcome)))
        ));
        complete(&client, 1, b"late", 0, 0);
        assert_eq!(
            client.submit(b"other", None, deadline + 1),
            Err(Error::Busy)
        );
        assert!(matches!(
            client.poll_routed(deadline + 2),
            Some((Recipient::Command, Err(Error::Busy)))
        ));
        assert!(client.waiting_command.is_none());
    }

    #[test]
    fn waiting_command_cannot_cross_a_new_attachment() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client
            .submit_for(
                b"shell.conf",
                None,
                0,
                Recipient::Composition { generation: 0 },
                None,
            )
            .unwrap();
        client.submit(b"note", Some(b"data"), 1).unwrap();
        complete(&client, 1, b"old", 0, 0);
        assert!(client.poll_routed(2).is_some());
        client.header().generation.store(2, Release);
        assert!(
            matches!(client.poll_routed(3), Some((Recipient::Command, Ok(Completion::Rejected {reason, ..}))) if reason == StorageFileRejectionV1::QueueNotAttached as u32)
        );
        assert!(client.pending.is_none());
    }

    #[test]
    fn read_accepts_one_completion_and_preserves_capacity_rejection() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client.submit(b"note", None, 0).unwrap();
        assert_eq!(client.submit(b"next", None, 1), Err(Error::Busy));
        complete(&client, 1, b"readback", 0, 0);
        let Completion::File { receipt, content } = client.poll(2).unwrap().unwrap() else {
            panic!("read must complete");
        };
        assert_eq!(content.as_deref(), Some(b"readback".as_slice()));
        assert_eq!(receipt.payload_digest, file_payload_digest(b"readback"));
        assert_eq!(receipt.save_receipt_digest, [0; 32]);
        assert!(client.poll(2).is_none());
        client.submit(b"note", Some(b"new"), 3).unwrap();
        complete(
            &client,
            2,
            &[],
            STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1.into(),
            StorageFileRejectionV1::CapacityExhausted as u32,
        );
        let Completion::Rejected {
            reason,
            receipt: Some(receipt),
        } = client.poll(4).unwrap().unwrap()
        else {
            panic!("capacity rejection must carry a receipt");
        };
        assert_eq!(reason, StorageFileRejectionV1::CapacityExhausted as u32);
        assert_eq!(receipt.reason, StorageFileRejectionV1::CapacityExhausted);
        assert_eq!(receipt.request_seq, 2);
        assert_eq!(receipt.channel_generation, 1);
        assert_eq!(receipt.name_digest, file_name_digest(0, b"note"));
        assert_eq!(receipt.payload_digest, file_payload_digest(b"new"));
        assert_eq!(
            KlogStorageFileRejectedV1::decode(&receipt.encode()),
            Some(receipt)
        );
        assert!(client.poll(5).is_none());
    }

    #[test]
    fn a_known_capacity_reason_with_the_wrong_error_is_an_invalid_completion() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client.submit(b"note", Some(b"text"), 0).unwrap();
        complete(
            &client,
            1,
            &[],
            STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1.into(),
            StorageFileRejectionV1::CapacityExhausted as u32,
        );
        assert!(matches!(
            client.poll(1),
            Some(Err(Error::InvalidCompletion))
        ));
    }

    #[test]
    fn queue_unavailable_receipt_carries_attempt_without_submitted_identity() {
        let (_pages, mut client) = setup();
        let error = client.submit(b"note", Some(b"text"), 0).unwrap_err();
        for (error, expected) in [
            (Error::NotMapped, StorageFileRejectionV1::QueueNotMapped),
            (error, StorageFileRejectionV1::QueueNotAttached),
        ] {
            let receipt =
                not_submitted_receipt(Recipient::Command, b"note", Some(b"text"), error).unwrap();
            assert_eq!(receipt.reason, expected);
            assert_eq!((receipt.request_seq, receipt.channel_generation), (0, 0));
            assert_eq!(receipt.attach_receipt_digest, [0; 32]);
            assert_eq!(receipt.payload_digest, file_payload_digest(b"text"));
            assert_eq!(
                KlogStorageFileRejectedV1::decode(&receipt.encode()),
                Some(receipt)
            );
        }
        assert!(client.pending.is_none());
        assert!(not_submitted_receipt(Recipient::Command, b"", None, Error::NotMapped).is_none());
        assert!(
            not_submitted_receipt(Recipient::Command, b"note", None, Error::UnknownOutcome)
                .is_none()
        );
    }

    #[test]
    fn delayed_poll_delivers_an_already_completed_service_request_once() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let recipient = Recipient::Service { trace: 17 };
        client
            .submit_command_for(b"job.one", None, 0, recipient)
            .unwrap();
        complete(&client, 1, b"checkpoint", 0, 0);
        let (owner, result) = client.poll_routed(REQUEST_TIMEOUT_MS + 1).unwrap();
        assert_eq!(owner, recipient);
        assert!(
            matches!(result, Ok(Completion::File { content: Some(bytes), .. }) if bytes == b"checkpoint")
        );
        assert!(client.poll_routed(REQUEST_TIMEOUT_MS + 2).is_none());
    }

    #[test]
    fn expired_or_restarted_requests_cannot_be_reported_successful() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client.submit(b"note", None, 0).unwrap();
        assert!(matches!(
            client.poll(REQUEST_TIMEOUT_MS),
            Some(Err(Error::UnknownOutcome))
        ));
        complete(&client, 1, b"late", 0, 0);
        assert!(client.poll(REQUEST_TIMEOUT_MS + 1).is_none());
        client
            .submit(b"note", None, REQUEST_TIMEOUT_MS + 2)
            .unwrap();
        complete(&client, 2, b"old generation", 0, 0);
        client.header().generation.store(2, Release);
        assert!(matches!(
            client.poll(REQUEST_TIMEOUT_MS + 3),
            Some(Err(Error::UnknownOutcome))
        ));
    }

    #[test]
    fn a_service_reply_is_delivered_only_to_its_submitting_launch() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        client
            .submit_command_for(b"job.one", None, 0, Recipient::Service { trace: 41 })
            .unwrap();
        complete(
            &client,
            1,
            b"",
            STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1.into(),
            StorageFileRejectionV1::FileNotFound as u32,
        );
        let (recipient, reply) = client.poll_routed(1).unwrap();
        assert_eq!(recipient, Recipient::Service { trace: 41 });
        assert!(matches!(
            reply,
            Ok(Completion::Rejected {
                receipt: Some(_),
                ..
            })
        ));
        assert!(client.poll_routed(2).is_none());
    }

    #[test]
    fn a_document_waits_for_the_channel_and_a_typed_command_waits_behind_it() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let document = |client: &mut Client, report| {
            client.submit_for(b"note.index", None, 1, Recipient::Document { report }, None)
        };
        // While the composition is read the document is not taken: its
        // store offers it again.
        client
            .submit_for(
                b"shell.conf",
                None,
                1,
                Recipient::Composition { generation: 0 },
                None,
            )
            .unwrap();
        assert_eq!(document(&mut client, false), Err(Error::Busy));
        complete(&client, 1, b"theme = paper", 0, 0);
        assert!(client.poll_routed(2).is_some());
        document(&mut client, false).unwrap();
        // A command a person types meanwhile is not refused.
        client
            .submit_command_for(b"memo", Some(b"text"), 3, Recipient::Command)
            .unwrap();
        complete(&client, 2, b"KGNOTES1 1 2\n", 0, 0);
        let (recipient, completion) = client.poll_routed(4).unwrap();
        assert_eq!(recipient, Recipient::Document { report: false });
        let Ok(Completion::File { receipt, content }) = completion else {
            panic!("the list must be loaded");
        };
        assert_eq!(content.as_deref(), Some(&b"KGNOTES1 1 2\n"[..]));
        assert_eq!(
            receipt.name_digest,
            file_name_digest(STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, b"note.index")
        );
        // Then the command goes before the document store's next request.
        assert_eq!(document(&mut client, true), Err(Error::Busy));
        assert!(client.poll_routed(5).is_none());
        assert_eq!(
            client.pending.as_ref().unwrap().recipient,
            Recipient::Command
        );
        let answer = Ok(Completion::File {
            receipt,
            content: None,
        });
        assert_eq!(
            disk_of_answer(Recipient::Document { report: true }, &answer),
            Some(Disk::Present)
        );
    }

    /// The owner's private file (the saved login) goes out under the owner's
    /// own opcodes, comes back to the job that asked, and leaves neither the
    /// request nor the reply in the slot the next client of it will map.
    #[test]
    fn an_owner_file_uses_its_own_opcodes_and_leaves_nothing_in_the_slot() {
        let (_pages, mut client) = setup();
        client
            .header()
            .server_state
            .store(STORAGE_CHANNEL_SERVER_ATTACHED, Release);
        let name = abi::storage::owner_file::chunk_name(0, 0).unwrap();
        let slot_bytes = |client: &Client, seq: u64| {
            let (_, data) = client.slot(seq).unwrap();
            unsafe { core::slice::from_raw_parts(data, STORAGE_CHANNEL_SLOT_DATA_BYTES_V1) }
                .to_vec()
        };

        let secret = [0xa5u8; 200];
        let owner = Recipient::OwnerFile { job: 7 };
        client
            .submit_for(&name, Some(&secret), 0, owner, None)
            .unwrap();
        let (slot, _) = client.slot(1).unwrap();
        assert_eq!(slot.opcode.load(Relaxed), abi::storage::owner_file::SAVE);
        assert!(slot_bytes(&client, 1).windows(8).any(|w| w == [0xa5; 8]));
        let mut receipt = [1; STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1];
        receipt[..32].copy_from_slice(&file_payload_digest(&secret));
        // The receipt is shorter than the request: the rest of it is still there.
        complete(&client, 1, &receipt, 0, 0);
        assert!(slot_bytes(&client, 1).windows(8).any(|w| w == [0xa5; 8]));
        assert!(matches!(
            client.poll_routed(1),
            Some((
                Recipient::OwnerFile { job: 7 },
                Ok(Completion::File { content: None, .. })
            ))
        ));
        assert!(slot_bytes(&client, 1).iter().all(|byte| *byte == 0));
        assert_eq!(
            client.slot(1).unwrap().0.state.load(Acquire),
            STORAGE_CHANNEL_SLOT_EMPTY
        );

        client.submit_for(&name, None, 2, owner, None).unwrap();
        let (slot, _) = client.slot(2).unwrap();
        assert_eq!(slot.opcode.load(Relaxed), abi::storage::owner_file::LOAD);
        complete(&client, 2, &secret, 0, 0);
        assert!(matches!(
            client.poll_routed(3),
            Some((Recipient::OwnerFile { job: 7 }, Ok(Completion::File { content: Some(bytes), .. })))
                if bytes == secret
        ));
        assert!(slot_bytes(&client, 2).iter().all(|byte| *byte == 0));
        // An answer about the owner's file says nothing of the shared disk state.
        assert_eq!(disk_of_answer(owner, &Err(Error::UnknownOutcome)), None);

        // Any other file's reply stays in its slot until the slot is used again.
        client.submit(b"note", None, 4).unwrap();
        complete(&client, 3, b"public text", 0, 0);
        assert!(client.poll_routed(5).is_some());
        assert!(slot_bytes(&client, 3).starts_with(b"public text"));
    }
}
