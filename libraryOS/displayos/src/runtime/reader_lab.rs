//! The compiler never controls the shell. An explicit host score must
//! equal the deltas between the two actual StorageOS replies on this
//! terminal. Each reply can advance exactly one of the three exchanges.
use abi::klog2::{KlogReaderStreamV1 as Mark, KlogStorageReaderObservedV1 as Control};
use abi::storage::reader::{ReaderOutcomeV1, ReaderStateV1, ResidentTurnV1};
use abi::storage::reader_lab::{Kind, Reply, Score};
use abi::storage_channel::{STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1 as NS, file_name_digest};
use alloc::{format, string::String, vec::Vec};
use sha2::{Digest, Sha256};

#[derive(Default)]
pub(super) struct Session {
    channel: Option<(u64, [u8; 32])>,
    base: Option<ReaderStateV1>,
    latest: Option<ReaderStateV1>,
    previous_turn: Option<ResidentTurnV1>,
    images: [[u8; 32]; 2],
    last_seq: u64,
    stale: bool,
    awaiting: Option<Score>,
    prior: Option<Reply>,
    unreported: bool,
    failed: bool,
}

impl Session {
    pub(super) fn observe(&mut self, row: &Control) -> bool {
        let ok = self.observe_inner(row);
        self.failed |= !ok;
        ok
    }
    fn observe_inner(&mut self, row: &Control) -> bool {
        let channel = (row.channel_generation, row.attach_receipt_digest);
        if self.failed
            || self.awaiting.is_some()
            || self.unreported
            || channel.0 == 0
            || channel.1 == [0; 32]
            || self.channel.is_some_and(|v| v != channel)
            || !(1..u64::MAX).contains(&row.request_seq)
            || self.last_seq >= row.request_seq
        {
            return false;
        }
        self.last_seq = row.request_seq;
        self.channel = Some(channel);
        self.latest = None;
        let ReaderOutcomeV1::State(state) = row.outcome else {
            let Some(g) = self.base.map(|b| b.generation) else {
                return false;
            };
            return match (row.outcome, g) {
                (ReaderOutcomeV1::Stale, 1 | 3)
                    if !self.stale
                        && row.command_digest
                            == file_name_digest(NS, if g == 1 { b"undo 0" } else { b"undo 2" }) =>
                {
                    self.stale = true;
                    true
                }
                (ReaderOutcomeV1::Missing | ReaderOutcomeV1::InvalidProgram, 2 | 4) => true,
                _ => false,
            };
        };
        if state.faults != 0
            || state.page.is_some()
            || !self.observe_image(row.request_seq, state.resident)
            || state.widths != [0; 8]
            || state.generation > 4
        {
            return false;
        }
        let status = row.command_digest == file_name_digest(NS, b"status");
        if let Some(base) = self.base {
            if state.generation == base.generation {
                if !status || state.module_digest != base.module_digest {
                    return false;
                }
                self.latest = Some(state);
                return true;
            }
            let stage = match state.generation {
                1 => 0,
                2 | 3 => 1,
                4 => 3,
                _ => return false,
            };
            let Some(reply) = self.prior else {
                return false;
            };
            if status || state.generation != base.generation + 1 || reply.score.generation != stage
            {
                return false;
            }
            if state.generation % 2 == 1 {
                let expected: [u8; 32] = Sha256::digest(reply.module()).into();
                if reply.kind != Kind::Candidate || state.module_digest != expected {
                    return false;
                }
            } else if state.module_digest != [0; 32] {
                return false;
            }
        } else if !status || state.generation != 0 || state.module_digest != [0; 32] {
            return false;
        }
        self.stale = false;
        self.base = Some(state);
        true
    }

    /// A switch is served by the outgoing image. Account for every request
    /// since that reply, including commands with no successful state.
    fn observe_image(&mut self, seq: u64, turn: Option<ResidentTurnV1>) -> bool {
        if let Some(base) = self.base
            && base.resident.is_some() != turn.is_some()
        {
            return false;
        }
        let Some(current) = turn else {
            return true;
        };
        let slot = self.base.map_or(0, |base| (base.generation % 2) as usize);
        let previous = self.previous_turn.unwrap_or_default();
        let mut counts = previous.dispatched;
        let Some(value) = seq
            .checked_sub(previous.request_seq)
            .filter(|&v| v != 0)
            .and_then(|n| counts[slot].checked_add(n))
        else {
            return false;
        };
        counts[slot] = value;
        if current.pid != libos_common::spawn_policy::STORAGEOS_PID
            || current.image as usize != slot + 1
            || current.request_seq != seq
            || current.dispatched != counts
            || current.text_digest == [0; 32]
            || current.text_digest == self.images[1 - slot]
            || (self.images[slot] != [0; 32] && self.images[slot] != current.text_digest)
        {
            return false;
        }
        self.previous_turn = Some(current);
        self.images[slot] = current.text_digest;
        true
    }

    pub(super) fn challenge(
        &mut self,
        first: Mark,
        tag: &str,
        generation: u32,
        reads: u32,
        transfers: u32,
    ) -> Option<String> {
        let (base, now) = (self.base?, self.latest?);
        let (seen, cost) = if generation == 0 {
            (now.original_reads.checked_sub(base.original_reads)?, 0)
        } else {
            if !self.stale {
                return None;
            }
            (
                now.candidate_reads.checked_sub(base.candidate_reads)?,
                now.candidate_transfers
                    .checked_sub(base.candidate_transfers)?,
            )
        };
        if self.failed
            || self.awaiting.is_some()
            || self.unreported
            || generation as u64 != now.generation
            || first.nonce != tag.as_bytes()
            || reads != 8
            || (u64::from(reads), u64::from(transfers)) != (seen, cost)
            || (generation == 0 && (now.candidate_reads != 0 || now.candidate_transfers != 0))
            || (generation != 0 && now.original_reads != base.original_reads)
        {
            return None;
        }
        let score = Score {
            generation: generation.try_into().ok()?,
            job: first.job,
            nonce: first.nonce,
            request_seq: self.last_seq,
            reads,
            transfers,
            pid: first.pid,
            previous: self.prior.map(Reply::digest).unwrap_or([0; 32]),
        };
        if !score.follows(self.prior) {
            return None;
        }
        self.awaiting = Some(score);
        let op = if now.resident.is_some() {
            "score-merged"
        } else {
            "score"
        };
        Some(format!(
            "{op} {tag} {generation} {} {reads} {transfers} {}\n",
            self.last_seq,
            hex32(score.previous)
        ))
    }
    pub(super) fn pending(&self) -> bool {
        self.awaiting.is_some() && !self.failed
    }

    pub(super) fn receive(&mut self, line: &[u8], pid: u32, job: u64) -> Option<()> {
        let s = self.awaiting.take()?;
        self.failed = true;
        let mut it = core::str::from_utf8(line).ok()?.split(' ');
        if it.next()? != "reply"
            || it.next()?.as_bytes() != s.nonce
            || it.next()?.parse::<u8>().ok()? != s.generation
            || it.next()?.parse::<u64>().ok()? != s.request_seq
            || it.next()?.parse::<u32>().ok()? != s.reads
            || it.next()?.parse::<u32>().ok()? != s.transfers
            || it.next()? != hex32(s.previous)
            || pid != s.pid
            || job != s.job
        {
            return None;
        }
        let kind = match it.next()? {
            "1" => Kind::Candidate,
            "2" => Kind::Review,
            "3" => Kind::Hold,
            _ => return None,
        };
        let predicted = it.next()?.parse().ok()?;
        let source = unhex(it.next()?)?;
        let code = match it.next()? {
            "-" => Vec::new(),
            value => unhex(value)?,
        };
        if it.next().is_some() {
            return None;
        }
        let reply = Reply::new(s, kind, predicted, &source, &code)?;
        self.prior = Some(reply);
        self.failed = false;
        self.unreported = true;
        Some(())
    }
    pub(super) fn take(&mut self) -> Option<Reply> {
        core::mem::take(&mut self.unreported)
            .then_some(self.prior)
            .flatten()
    }
    pub(super) fn finished(&self) -> bool {
        !self.failed
            && !self.unreported
            && self.awaiting.is_none()
            && self.prior.is_some_and(|r| r.score.generation == 3)
            && self.base.is_some_and(|s| s.generation == 4)
    }
}

fn hex32(bytes: [u8; 32]) -> String {
    use core::fmt::Write;
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
fn unhex(input: &str) -> Option<Vec<u8>> {
    fn digit(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    if input.len() > 96 || input.is_empty() || input.len() % 2 != 0 {
        return None;
    }
    input
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| Some(digit(pair[0])? * 16 + digit(pair[1])?))
        .collect()
}
