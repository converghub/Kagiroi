//! One anonymous, developer-only comparison. The slot protocol validates
//! completions; here we also bind their order, channel, exact sample, serving
//! image and generation to the button that started the trial.
use super::reader_model::{Action, Entry, Phase, Press, Reason, Report};
use super::{
    Attachment, Client, Completion, Error, ReaderOutcomeV1 as Outcome, ReaderStateV1 as State,
    Recipient, STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1 as NS, file_name_digest, file_payload_digest,
    module_command_digest, reader_source,
};
use abi::storage::reader::{ResidentTurnV1 as Turn, selection as wire};
use abi::storage_channel::STORAGE_CHANNEL_OP_FILE_LOAD_V1 as LOAD;
use alloc::{format, string::String};

const READS: u8 = wire::MIN_READS as u8;
const START_LIMIT_MS: u64 = 3_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Status,
    Inspect,
    CheckFile,
    CheckAgain,
    Apply,
    Read(usize),
    Score(usize),
    UndoBase,
    Install,
    Keep,
    ConfirmSaved,
    Undo,
    Retire,
    VerifyRead,
    VerifyStatus,
    VerifyOff,
}

#[derive(Clone, Copy)]
struct Ticket {
    step: Step,
    seq: u64,
    digest: [u8; 32],
    attachment: Attachment,
}

pub(super) struct Monitor {
    pub(super) report: Report,
    next: Option<Step>,
    started: u64,
    issued: Option<Ticket>,
    channel: Option<Attachment>,
    sequence: u64,
    last: Option<State>,
    owner: Option<u64>,
    images: [[u8; 32]; 2],
    cancel: Phase,
}

impl Monitor {
    pub(super) const fn new() -> Self {
        Self {
            report: Report::EMPTY,
            next: None,
            started: 0,
            issued: None,
            channel: None,
            sequence: 0,
            last: None,
            owner: None,
            images: [[0; 32]; 2],
            cancel: Phase::Closed,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.next.is_some() || self.issued.is_some()
    }

    fn queue(&mut self, step: Step, now: u64) {
        self.next = Some(step);
        self.started = now;
    }

    fn change(&mut self, phase: Phase, now: u64) {
        self.report.phase = phase;
        self.report.revision = self.report.revision.saturating_add(1);
        if let Some(generation) = self.report.generation
            && matches!(
                phase,
                Phase::Ready
                    | Phase::Compare
                    | Phase::Retained
                    | Phase::Restored
                    | Phase::Withdrawn
                    | Phase::Stopped
            )
        {
            let history = &mut self.report.history;
            if !history[0].is_some_and(|r| r.phase == phase && r.generation == generation) {
                history.rotate_right(1);
                history[0] = Some(Entry {
                    phase,
                    generation,
                    at_ms: now,
                });
            }
        }
    }

    pub(super) fn open(&mut self, text: &str, now: u64) -> bool {
        let Ok(tag) = <[u8; 16]>::try_from(text.as_bytes()) else {
            return false;
        };
        if !tag.iter().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
            || self.busy()
            || (self.owner.is_some() && tag != self.report.tag)
            || self.report.revision == u64::MAX
        {
            return false;
        }
        if tag != self.report.tag {
            let rev = self.report.revision;
            *self = Self::new();
            self.report.revision = rev;
            self.report.tag = tag;
        }
        self.report.reason = Reason::None;
        self.change(Phase::Checking, now);
        self.queue(Step::Status, now);
        true
    }

    pub(super) fn press(&mut self, input: Press, now: u64) -> bool {
        if self.busy()
            || self.report.revision == u64::MAX
            || input.revision != self.report.revision
            || !self.report.actions().contains(&Some(input.action))
        {
            return false;
        }
        match input.action {
            Action::Refresh => {
                let tag = self.report.tag;
                return core::str::from_utf8(&tag).is_ok_and(|text| self.open(text, now));
            }
            Action::Compare => {
                self.report.reason = Reason::None;
                self.report.verified_original = false;
                self.report.reads = [0; 2];
                self.report.transfers = [None; 2];
                self.change(Phase::Baseline, now);
                self.queue(Step::CheckAgain, now);
            }
            Action::Keep => {
                self.cancel = self.report.phase;
                self.change(Phase::ConfirmKeep, now);
            }
            Action::Retire => {
                self.cancel = self.report.phase;
                self.change(Phase::ConfirmRetire, now);
            }
            Action::Confirm if self.report.phase == Phase::ConfirmKeep => {
                self.change(Phase::Saving, now);
                self.queue(Step::Keep, now);
            }
            Action::Confirm => {
                let saved = matches!(self.cancel, Phase::Retained | Phase::Withdrawn);
                self.change(Phase::Restoring, now);
                self.queue(if saved { Step::Retire } else { Step::Undo }, now);
            }
            Action::Cancel => self.change(self.cancel, now),
        }
        true
    }

    fn stop(&mut self, why: Reason, now: u64) {
        self.next = None;
        self.issued = None;
        self.report.reason = why;
        self.change(Phase::Stopped, now);
    }

    fn request<'a>(
        &self,
        step: Step,
        buffer: &'a mut [u8; super::MAX_MODULE_BYTES],
    ) -> Result<(String, Option<&'a [u8]>, bool), Error> {
        use Step::*;
        let tag = core::str::from_utf8(&self.report.tag).map_err(|_| Error::InvalidInput)?;
        let name = format!("reader-{tag}");
        let epoch = self.report.generation.unwrap_or(0);
        let command = match step {
            CheckFile | CheckAgain | Read(_) | VerifyRead => return Ok((name, None, false)),
            Status | Score(_) | VerifyStatus => String::from("status"),
            Inspect | ConfirmSaved | VerifyOff => format!("retained {tag}"),
            Apply => format!("apply {epoch} 21 {name}"),
            UndoBase | Undo => format!("undo {epoch}"),
            Install => {
                let (key, module) =
                    reader_source::compile(&format!("{epoch} {name} REMAIN"), buffer)?;
                if module != wire::MODULE {
                    return Err(Error::InvalidInput);
                }
                return Ok((key, Some(module), true));
            }
            Keep => format!("keep {epoch} {tag}"),
            Retire => format!("retire {epoch} {tag}"),
        };
        Ok((command, None, true))
    }

    // Busy is retryable only while the operation has not been published.
    // No command is enqueued behind an older request.
    fn submit(&mut self, client: &mut Client, step: Step, now: u64) -> Result<(), Error> {
        let mut buf = [0; super::MAX_MODULE_BYTES];
        let (name, module, control) = self.request(step, &mut buf)?;
        let digest = if let Some(code) = module {
            module_command_digest(NS, name.as_bytes(), code)
        } else {
            file_name_digest(NS, name.as_bytes())
        };
        client.submit_for(
            name.as_bytes(),
            module,
            now,
            Recipient::Study { control },
            self.channel,
        )?;
        let sent = client.pending.as_ref().ok_or(Error::InvalidChannel)?;
        self.issued = Some(Ticket {
            step,
            seq: sent.seq,
            digest,
            attachment: sent.attachment,
        });
        self.next = None;
        Ok(())
    }

    pub(super) fn pump(&mut self, client: Option<&mut Client>, now: u64) {
        let Some(step) = self.next else { return };
        if now.saturating_sub(self.started) > START_LIMIT_MS {
            self.stop(Reason::Busy, now);
            return;
        }
        match client
            .ok_or(Error::NotAttached)
            .and_then(|c| self.submit(c, step, now))
        {
            Ok(()) | Err(Error::Busy) => (),
            Err(_) => self.stop(Reason::Unknown, now),
        }
    }

    pub(super) fn completed(&mut self, answer: &Result<Completion, Error>, now: u64) {
        if let Err(reason) = self.resolve(answer, now) {
            self.stop(reason, now)
        }
    }
    fn resolve(&mut self, answer: &Result<Completion, Error>, now: u64) -> Result<(), Reason> {
        let ticket = self.issued.take().ok_or(Reason::Unknown)?;
        if ticket.seq <= self.sequence
            || ticket.seq == u64::MAX
            || ticket.attachment.generation == 0
            || ticket.attachment.receipt_digest == [0; 32]
            || self.channel.is_some_and(|known| known != ticket.attachment)
        {
            return Err(Reason::Changed);
        }
        self.sequence = ticket.seq;
        self.channel = Some(ticket.attachment);
        let identity = (
            ticket.seq,
            ticket.attachment.generation,
            ticket.attachment.receipt_digest,
            ticket.digest,
        );
        let step = ticket.step;
        match answer {
            Ok(Completion::File {
                receipt: r,
                content: Some(bytes),
            }) => {
                let valid = (
                    r.request_seq,
                    r.channel_generation,
                    r.attach_receipt_digest,
                    r.name_digest,
                ) == identity
                    && r.opcode == LOAD
                    && r.byte_len == 2001
                    && r.save_receipt_digest == [0; 32]
                    && bytes.len() == 2001
                    && bytes[2000] == b'\n'
                    && bytes[..2000].chunks_exact(16).all(|b| b == self.report.tag)
                    && r.payload_digest == file_payload_digest(bytes);
                if !valid {
                    return Err(Reason::NoSample);
                }
                let next = match step {
                    Step::CheckFile => {
                        self.change(Phase::Ready, now);
                        return Ok(());
                    }
                    Step::CheckAgain => Step::Apply,
                    Step::VerifyRead => Step::VerifyStatus,
                    Step::Read(i) if i < 2 && self.report.reads[i] < READS => {
                        self.report.reads[i] += 1;
                        self.report.revision = self.report.revision.saturating_add(1);
                        if self.report.reads[i] == READS {
                            Step::Score(i)
                        } else {
                            Step::Read(i)
                        }
                    }
                    _ => return Err(Reason::Changed),
                };
                self.queue(next, now);
            }
            Ok(Completion::Reader(row)) => {
                if (
                    row.request_seq,
                    row.channel_generation,
                    row.attach_receipt_digest,
                    row.command_digest,
                ) != identity
                {
                    return Err(Reason::Changed);
                }
                match row.outcome {
                    Outcome::State(state) => {
                        self.accept(step, state, ticket.seq, now)?;
                        self.last = Some(state);
                    }
                    Outcome::Missing if step == Step::Inspect => {
                        let current = self.last.ok_or(Reason::Changed)?;
                        if current.generation % 2 == 0 && current.faults == 0 {
                            self.owner = None;
                            self.queue(Step::CheckFile, now);
                        } else if self.owner == Some(current.generation) {
                            // A new observation cannot certify earlier samples.
                            // Only withdrawal is available after reinspection.
                            self.change(Phase::Provisional, now);
                        } else {
                            return Err(Reason::Changed);
                        }
                    }
                    Outcome::Missing if step == Step::VerifyOff => {
                        self.report.verified_original = true;
                        self.change(Phase::Restored, now);
                    }
                    Outcome::Stale => return Err(Reason::Changed),
                    _ => return Err(Reason::Fault),
                }
            }
            Ok(Completion::Rejected { .. })
                if matches!(step, Step::CheckFile | Step::CheckAgain) =>
            {
                return Err(Reason::NoSample);
            }
            _ => return Err(Reason::Unknown),
        }
        Ok(())
    }

    fn trace(&mut self, step: Step, seq: u64, turn: Turn) -> Result<(), Reason> {
        if turn.pid != libos_common::spawn_policy::STORAGEOS_PID
            || turn.request_seq != seq
            || !matches!(turn.image, 1 | 2)
            || turn.text_digest == [0; 32]
            || turn.dispatched[0].checked_add(turn.dispatched[1]) != Some(seq)
        {
            return Err(Reason::Changed);
        }
        let slot = turn.image as usize - 1;
        if self.images[1 - slot] == turn.text_digest
            || (self.images[slot] != [0; 32] && self.images[slot] != turn.text_digest)
        {
            return Err(Reason::Changed);
        }
        if step != Step::Status {
            let last = self.last.ok_or(Reason::Changed)?;
            let previous = last.resident.ok_or(Reason::Changed)?;
            if slot != usize::from(last.module_digest != [0; 32])
                || turn.dispatched[1 - slot] != previous.dispatched[1 - slot]
                || seq <= previous.request_seq
            {
                return Err(Reason::Changed);
            }
        }
        self.images[slot] = turn.text_digest;
        Ok(())
    }

    fn accept(&mut self, step: Step, state: State, seq: u64, now: u64) -> Result<(), Reason> {
        use Step::*;
        let epoch = state.generation;
        if state.page.is_some() || state.previous_page.is_some() || epoch == u64::MAX {
            return Err(Reason::Changed);
        }
        let turn = state.resident.ok_or(Reason::Changed)?;
        self.trace(step, seq, turn)?;
        let original = epoch % 2 == 0 && state.module_digest == [0; 32] && state.widths == [0; 8];
        let plain = epoch % 2 == 1
            && state.widths == [2, 1, 0, 0, 0, 0, 0, 0]
            && state.module_digest == [0; 32];
        let trial = epoch % 2 == 1
            && state.module_digest == wire::module_digest()
            && state.widths == [0; 8];
        let prior = self.last.unwrap_or_default();
        let same = epoch == prior.generation;
        let changed = prior.generation.checked_add(1) == Some(epoch);
        let stable = state.module_digest == prior.module_digest && state.widths == prior.widths;
        let counters = (state.candidate_reads, state.candidate_transfers)
            == (prior.candidate_reads, prior.candidate_transfers);
        if step != Status
            && (state.faults != prior.faults || (!matches!(step, Score(_)) && !counters))
        {
            return Err(Reason::Changed);
        }
        let next = match step {
            Status if original || trial || plain => {
                if turn.image != if trial { 2 } else { 1 } {
                    return Err(Reason::Changed);
                }
                if self.report.generation != Some(epoch) {
                    self.report.reads = [0; 2];
                    self.report.transfers = [None; 2];
                    self.report.verified_original = false;
                }
                Some(Inspect)
            }
            Inspect if same && stable && (trial || original && state.faults > 0) => {
                self.owner = None;
                self.change(
                    if original {
                        Phase::Withdrawn
                    } else {
                        Phase::Retained
                    },
                    now,
                );
                None
            }
            Apply if changed && plain && state.faults == 0 => {
                self.owner = Some(epoch);
                Some(Read(0))
            }
            Score(i)
                if same
                    && stable
                    && self.owner == Some(epoch)
                    && (i == 0 && plain || i == 1 && trial) =>
            {
                if self.report.reads[i] != READS
                    || state.original_reads != prior.original_reads
                    || state.candidate_reads.checked_sub(prior.candidate_reads)
                        != Some(u64::from(READS))
                {
                    return Err(Reason::Changed);
                }
                let transfers = state
                    .candidate_transfers
                    .checked_sub(prior.candidate_transfers)
                    .filter(|n| (u64::from(READS)..=u64::from(READS) * 8).contains(n))
                    .ok_or(Reason::Changed)? as u8;
                self.report.transfers[i] = Some(transfers);
                if i == 0 {
                    Some(UndoBase)
                } else if transfers < self.report.transfers[0].ok_or(Reason::Changed)? {
                    self.change(Phase::Compare, now);
                    None
                } else {
                    self.report.reason = Reason::NoGain;
                    self.change(Phase::Restoring, now);
                    Some(Undo)
                }
            }
            UndoBase if changed && original && self.owner == Some(prior.generation) => {
                self.owner = None;
                self.change(Phase::Trial, now);
                Some(Install)
            }
            Install if changed && trial && state.faults == 0 => {
                self.owner = Some(epoch);
                Some(Read(1))
            }
            Keep if trial && same && stable && self.owner == Some(epoch) && state.faults == 0 => {
                Some(ConfirmSaved)
            }
            ConfirmSaved if trial && same && stable && self.owner == Some(epoch) => {
                self.owner = None;
                self.change(Phase::Retained, now);
                None
            }
            Undo if changed && original && self.owner == Some(prior.generation) => {
                self.owner = None;
                Some(VerifyRead)
            }
            Retire if original && (changed || same && prior.generation % 2 == 0) => {
                Some(VerifyRead)
            }
            VerifyStatus if same && original && state.original_reads > prior.original_reads => {
                Some(VerifyOff)
            }
            _ => return Err(Reason::Changed),
        };
        self.report.generation = Some(epoch);
        self.report.faults = state.faults;
        if let Some(s) = next {
            self.queue(s, now)
        }
        Ok(())
    }
}
