//! The child's Parent phase after its STOPPED record: one step and the first
//! refusal it met. A refusal record is diagnostic data only. It grants no
//! retry, completion or exit, and a missing record proves nothing.
use crate::input_lifecycle::{ChildPhaseV1, ChildPollFailureKindV1, ChildPollFailureV1};
use crate::input_target_window::{ParentClosed, Scope};
use abi::{
    eventtx::EventTxObserveReplyV1, input_lifecycle::InputLifecycleGrantV1, proof::Digest256,
};
use sha2::{Digest, Sha256};

pub const BYTES: usize = 384;
pub const VERSION: u16 = 1;
const MAGIC: &[u8; 8] = b"KIPCF001";
/// FAILED render stage whose capture reason is a `SiteV1` code.
pub const STAGE: u32 = 16;

/// Where the Parent step refused. The code is the FAILED capture reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SiteV1 {
    StopAckFirst = 430,
    CompletionPhase = 431,
    CompletionGrantMissing = 432,
    CompletionBaselineMissing = 433,
    CompletionObserve = 434,
    CompletionNonCanonical = 435,
    CompletionIncarnation = 436,
    CompletionEpoch = 437,
    CompletionOwner = 438,
    CompletionSignalCount = 439,
    CompletionEvidenceMissing = 440,
    StopAckRecheckError = 441,
    StopAckRecheckNotAcked = 442,
    ScopeMissing = 443,
    StoppedDigestMissing = 444,
    FinalPublication = 445,
}
impl SiteV1 {
    pub const ALL: [Self; 16] = [
        Self::StopAckFirst,
        Self::CompletionPhase,
        Self::CompletionGrantMissing,
        Self::CompletionBaselineMissing,
        Self::CompletionObserve,
        Self::CompletionNonCanonical,
        Self::CompletionIncarnation,
        Self::CompletionEpoch,
        Self::CompletionOwner,
        Self::CompletionSignalCount,
        Self::CompletionEvidenceMissing,
        Self::StopAckRecheckError,
        Self::StopAckRecheckNotAcked,
        Self::ScopeMissing,
        Self::StoppedDigestMissing,
        Self::FinalPublication,
    ];
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|s| *s as u32 == code)
    }
    pub const fn label(self) -> &'static str {
        match self {
            Self::StopAckFirst => "parent_stop_ack_first_check_error",
            Self::CompletionPhase => "parent_completion_poll_phase",
            Self::CompletionGrantMissing => "parent_completion_grant_missing",
            Self::CompletionBaselineMissing => "parent_completion_baseline_missing",
            Self::CompletionObserve => "parent_completion_observe_error",
            Self::CompletionNonCanonical => "parent_completion_reply_noncanonical",
            Self::CompletionIncarnation => "parent_completion_incarnation_mismatch",
            Self::CompletionEpoch => "parent_completion_epoch_mismatch",
            Self::CompletionOwner => "parent_completion_owner_mismatch",
            Self::CompletionSignalCount => "parent_completion_signal_count",
            Self::CompletionEvidenceMissing => "parent_completion_evidence_missing",
            Self::StopAckRecheckError => "parent_stop_ack_recheck_error",
            Self::StopAckRecheckNotAcked => "parent_stop_ack_recheck_not_acked",
            Self::ScopeMissing => "parent_scope_missing",
            Self::StoppedDigestMissing => "parent_stopped_digest_missing",
            Self::FinalPublication => "parent_closed_publication_failed",
        }
    }
    fn acks(self) -> bool {
        matches!(self, Self::StopAckFirst | Self::StopAckRecheckError)
    }
    /// Sites the completion poll itself returned.
    fn polled(self) -> bool {
        (Self::CompletionPhase as u32..=Self::CompletionSignalCount as u32).contains(&(self as u32))
    }
    /// Sites where the poll handed back an actual observe reply.
    fn replied(self) -> bool {
        (Self::CompletionNonCanonical as u32..=Self::CompletionSignalCount as u32)
            .contains(&(self as u32))
    }
    fn from_poll(kind: ChildPollFailureKindV1) -> Self {
        use ChildPollFailureKindV1 as K;
        match kind {
            K::Phase => Self::CompletionPhase,
            K::GrantMissing => Self::CompletionGrantMissing,
            K::BaselineMissing => Self::CompletionBaselineMissing,
            K::Observe(_) => Self::CompletionObserve,
            K::NonCanonical => Self::CompletionNonCanonical,
            K::Incarnation => Self::CompletionIncarnation,
            K::Epoch => Self::CompletionEpoch,
            K::Owner => Self::CompletionOwner,
            K::SignalCount => Self::CompletionSignalCount,
        }
    }
}

/// Which part of one ACK check refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum AckFailureV1 {
    /// The child's own latest publication is not the checked sequence.
    PublishedMismatch = 1,
    /// The host ACK word could not be read as this or the prior sequence.
    ReadAck = 2,
    /// The host ACK names this sequence with a different digest.
    DigestMismatch = 3,
    ReadConsumed = 4,
    MarkConsumed = 5,
}
impl AckFailureV1 {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::PublishedMismatch,
            2 => Self::ReadAck,
            3 => Self::DigestMismatch,
            4 => Self::ReadConsumed,
            5 => Self::MarkConsumed,
            _ => return None,
        })
    }
    pub const fn label(self) -> &'static str {
        match self {
            Self::PublishedMismatch => "published_sequence_mismatch",
            Self::ReadAck => "read_ack_error",
            Self::DigestMismatch => "ack_digest_mismatch",
            Self::ReadConsumed => "read_ack_consumed_error",
            Self::MarkConsumed => "mark_ack_consumed_error",
        }
    }
}

/// The value the first ACK check of the same step returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FirstAckV1 {
    NotAcked = 1,
    Acked = 2,
    Failed = 3,
}
impl FirstAckV1 {
    fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::NotAcked,
            2 => Self::Acked,
            3 => Self::Failed,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentCloseFailureV1 {
    pub site: SiteV1,
    /// The child's latest own publication when the step refused.
    pub prior_sequence: u64,
    pub scope_digest: Option<Digest256>,
    pub stopped_digest: Option<Digest256>,
    pub first_ack: FirstAckV1,
    pub ack_failure: Option<AckFailureV1>,
    pub child_before: Option<ChildPhaseV1>,
    pub child_after: Option<ChildPhaseV1>,
    pub observe_error: Option<crate::Error>,
    /// Raw return of the observe syscall made by this step, if one was made.
    pub observe_status: Option<i64>,
    pub grantor_pid: Option<u32>,
    pub baseline: Option<EventTxObserveReplyV1>,
    pub reply: Option<EventTxObserveReplyV1>,
}

pub fn scope_digest(scope: &Scope) -> Digest256 {
    Digest256(Sha256::digest(scope.encode()).into())
}

fn error_from_code(code: u32) -> Option<crate::Error> {
    Some(match code {
        1 => crate::Error::InvalidArgument,
        2 => crate::Error::PermissionDenied,
        3 => crate::Error::NotFound,
        4 => crate::Error::WouldBlock,
        5 => crate::Error::IOError,
        _ => return None,
    })
}

impl ParentCloseFailureV1 {
    pub fn matches(&self, scope: &Scope, prior: u64) -> bool {
        self.prior_sequence == prior && self.scope_digest.is_none_or(|d| d == scope_digest(scope))
    }
    fn valid(&self) -> bool {
        let s = self.site;
        (s == SiteV1::StopAckFirst) == (self.first_ack == FirstAckV1::Failed)
            && self.ack_failure.is_some() == s.acks()
            && self.child_before.is_some() == s.polled()
            && self.child_after.is_some() == s.polled()
            && self.observe_error.is_some() == (s == SiteV1::CompletionObserve)
            && self.reply.is_some() == s.replied()
            // A reply is returned only by a syscall that returned 0; before
            // the observe site no syscall was made by this step.
            && match (s as u32).cmp(&(SiteV1::CompletionObserve as u32)) {
                core::cmp::Ordering::Less => self.observe_status.is_none(),
                core::cmp::Ordering::Equal => {
                    self.observe_status != Some(0)
                        || self.observe_error == Some(crate::Error::IOError)
                }
                core::cmp::Ordering::Greater => self.observe_status.is_none_or(|v| v == 0),
            }
            && (!s.replied() || self.observe_status == Some(0))
            && (!s.replied() || (self.baseline.is_some() && self.grantor_pid.is_some()))
            && (s != SiteV1::ScopeMissing || self.scope_digest.is_none())
            && (s != SiteV1::StoppedDigestMissing || self.stopped_digest.is_none())
            && self.scope_digest.is_none_or(|d| !d.is_zero())
            && self.stopped_digest.is_none_or(|d| !d.is_zero())
    }
    pub fn encode(&self) -> Option<[u8; BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0u8; BYTES];
        b[..8].copy_from_slice(MAGIC);
        b[8..10].copy_from_slice(&VERSION.to_le_bytes());
        b[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        let flags = u32::from(self.scope_digest.is_some())
            | (u32::from(self.stopped_digest.is_some()) << 1)
            | (u32::from(self.ack_failure.is_some()) << 2)
            | (u32::from(self.child_before.is_some()) << 3)
            | (u32::from(self.child_after.is_some()) << 4)
            | (u32::from(self.observe_error.is_some()) << 5)
            | (u32::from(self.observe_status.is_some()) << 6)
            | (u32::from(self.grantor_pid.is_some()) << 7)
            | (u32::from(self.baseline.is_some()) << 8)
            | (u32::from(self.reply.is_some()) << 9);
        for (o, v) in [
            (12, self.site as u32),
            (16, flags),
            (20, self.first_ack as u32),
            (24, self.ack_failure.map_or(0, |v| v as u32)),
            (28, self.child_before.map_or(0, ChildPhaseV1::code)),
            (32, self.child_after.map_or(0, ChildPhaseV1::code)),
            (
                36,
                self.observe_error.map_or(0, |e| {
                    crate::input_parent_service_diagnostic::error_code(e) as u32
                }),
            ),
            (56, self.grantor_pid.unwrap_or(0)),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[40..48].copy_from_slice(&self.observe_status.unwrap_or(0).to_le_bytes());
        b[48..56].copy_from_slice(&self.prior_sequence.to_le_bytes());
        if let Some(d) = self.scope_digest {
            b[64..96].copy_from_slice(&d.0);
        }
        if let Some(d) = self.stopped_digest {
            b[96..128].copy_from_slice(&d.0);
        }
        if let Some(v) = self.baseline {
            b[128..240].copy_from_slice(&v.encode());
        }
        if let Some(v) = self.reply {
            b[240..352].copy_from_slice(&v.encode());
        }
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        if b.len() != BYTES
            || &b[..8] != MAGIC
            || b[8..10] != VERSION.to_le_bytes()
            || b[10..12] != (BYTES as u16).to_le_bytes()
            || b[60..64] != [0; 4]
            || b[352..] != [0; BYTES - 352]
        {
            return None;
        }
        let flags = u32_at(16);
        if flags & !1023 != 0 {
            return None;
        }
        let has = |bit: u32| flags & (1 << bit) != 0;
        let digest = |o: usize| Digest256(b[o..o + 32].try_into().unwrap());
        let value = Self {
            site: SiteV1::from_code(u32_at(12))?,
            first_ack: FirstAckV1::from_code(u32_at(20))?,
            ack_failure: if has(2) {
                Some(AckFailureV1::from_code(u32_at(24))?)
            } else {
                None
            },
            child_before: if has(3) {
                Some(ChildPhaseV1::from_code(u32_at(28))?)
            } else {
                None
            },
            child_after: if has(4) {
                Some(ChildPhaseV1::from_code(u32_at(32))?)
            } else {
                None
            },
            observe_error: if has(5) {
                Some(error_from_code(u32_at(36))?)
            } else {
                None
            },
            observe_status: has(6).then(|| i64::from_le_bytes(b[40..48].try_into().unwrap())),
            prior_sequence: u64::from_le_bytes(b[48..56].try_into().unwrap()),
            grantor_pid: has(7).then(|| u32_at(56)),
            scope_digest: has(0).then(|| digest(64)),
            stopped_digest: has(1).then(|| digest(96)),
            baseline: if has(8) {
                Some(crate::input_target_window::decode_eventtx_fields(
                    &b[128..240],
                )?)
            } else {
                None
            },
            reply: if has(9) {
                Some(crate::input_target_window::decode_eventtx_fields(
                    &b[240..352],
                )?)
            } else {
                None
            },
        };
        (value.encode()?.as_slice() == b).then_some(value)
    }
}

/// The effects one Parent step may use. Each method is one actual operation;
/// the step calls each at most as often as the original Parent arm did.
pub trait ParentCloseIoV1 {
    fn acked(&mut self, sequence: u64) -> Result<bool, AckFailureV1>;
    /// The one completion poll and the raw observe syscall return it produced.
    fn poll_completion(&mut self) -> (Result<bool, ChildPollFailureV1>, Option<isize>);
    fn completion_evidence(
        &mut self,
    ) -> Option<(
        InputLifecycleGrantV1,
        EventTxObserveReplyV1,
        EventTxObserveReplyV1,
    )>;
    fn scope(&self) -> Option<Scope>;
    fn stopped_digest(&self) -> Option<Digest256>;
    fn published_sequence(&self) -> u64;
    fn publish_parent_closed(&mut self, parent: &ParentClosed) -> Result<(), ()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepV1 {
    /// No completion yet; the same step runs again on the next service.
    Pending,
    Published,
}

fn refusal(
    io: &impl ParentCloseIoV1,
    site: SiteV1,
    first_ack: FirstAckV1,
    observe_status: Option<i64>,
) -> ParentCloseFailureV1 {
    ParentCloseFailureV1 {
        site,
        prior_sequence: io.published_sequence(),
        scope_digest: io.scope().as_ref().map(scope_digest),
        stopped_digest: io.stopped_digest(),
        first_ack,
        ack_failure: None,
        child_before: None,
        child_after: None,
        observe_error: None,
        observe_status,
        grantor_pid: None,
        baseline: None,
        reply: None,
    }
}

/// The original Parent arm, in the same order: the STOP ACK check (its value
/// ignored), one completion poll, the completion evidence, the STOP ACK check
/// again, then PARENT_CLOSED. A refusal returns where it happened.
pub fn step(
    io: &mut impl ParentCloseIoV1,
    stop_sequence: u64,
) -> Result<StepV1, ParentCloseFailureV1> {
    let first_ack = match io.acked(stop_sequence) {
        Ok(true) => FirstAckV1::Acked,
        Ok(false) => FirstAckV1::NotAcked,
        Err(e) => {
            return Err(ParentCloseFailureV1 {
                ack_failure: Some(e),
                ..refusal(&*io, SiteV1::StopAckFirst, FirstAckV1::Failed, None)
            });
        }
    };
    let (polled, status) = io.poll_completion();
    let observe_status = status.map(|s| s as i64);
    match polled {
        Ok(false) => return Ok(StepV1::Pending),
        Ok(true) => {}
        Err(f) => {
            return Err(ParentCloseFailureV1 {
                child_before: Some(f.phase_before),
                child_after: Some(f.phase_after),
                observe_error: match f.kind {
                    ChildPollFailureKindV1::Observe(e) => Some(e),
                    _ => None,
                },
                grantor_pid: f.grantor_pid,
                baseline: f.baseline,
                reply: f.reply,
                ..refusal(&*io, SiteV1::from_poll(f.kind), first_ack, observe_status)
            });
        }
    }
    let Some((grant, baseline, completion)) = io.completion_evidence() else {
        return Err(refusal(
            &*io,
            SiteV1::CompletionEvidenceMissing,
            first_ack,
            observe_status,
        ));
    };
    match io.acked(stop_sequence) {
        Ok(true) => {}
        Ok(false) => {
            return Err(refusal(
                &*io,
                SiteV1::StopAckRecheckNotAcked,
                first_ack,
                observe_status,
            ));
        }
        Err(e) => {
            return Err(ParentCloseFailureV1 {
                ack_failure: Some(e),
                ..refusal(&*io, SiteV1::StopAckRecheckError, first_ack, observe_status)
            });
        }
    }
    let Some(scope) = io.scope() else {
        return Err(refusal(
            &*io,
            SiteV1::ScopeMissing,
            first_ack,
            observe_status,
        ));
    };
    let Some(stopped_digest) = io.stopped_digest() else {
        return Err(refusal(
            &*io,
            SiteV1::StoppedDigestMissing,
            first_ack,
            observe_status,
        ));
    };
    let parent = ParentClosed {
        scope,
        stopped_digest,
        grant,
        baseline,
        completion,
    };
    if io.publish_parent_closed(&parent).is_err() {
        return Err(refusal(
            &*io,
            SiteV1::FinalPublication,
            first_ack,
            observe_status,
        ));
    }
    Ok(StepV1::Published)
}

#[cfg(test)]
pub(crate) mod test_io {
    use super::*;
    use crate::input_lifecycle::{ChildInputLifecycleV1, ChildPollFailureKindV1 as K};
    extern crate std;
    use std::{vec, vec::Vec};

    pub(crate) fn grant() -> InputLifecycleGrantV1 {
        InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: 1,
            target_pid: 2,
            request_signal: crate::cap::Capability {
                res_id: 0xd0000011,
                rights: 2,
                mac: 3,
            },
            completion_read: crate::cap::Capability {
                res_id: 0xd0000012,
                rights: 1,
                mac: 4,
            },
            binding_set_digest: Digest256([7; 32]),
            ..Default::default()
        }
    }
    pub(crate) fn reply(count: u64) -> EventTxObserveReplyV1 {
        EventTxObserveReplyV1 {
            version: 1,
            size: 112,
            capability: grant().completion_read,
            resource_incarnation: 7,
            publication_epoch: 9,
            stats: abi::eventtx::EventTxStatsV1 {
                version: 1,
                event_id: 0x12,
                owner_pid: 1,
                target_pid: 1,
                rate: 1,
                burst: 1,
                tokens: 1,
                active_events: 1,
                signals_total: count,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    pub(crate) enum Poll {
        /// The real lifecycle owner and the one observe result it will see.
        Real(
            ChildInputLifecycleV1,
            Option<(crate::Result<EventTxObserveReplyV1>, Option<isize>)>,
        ),
        /// A refusal the real owner cannot reach from a correct arm.
        Fixed(Result<bool, ChildPollFailureV1>, Option<isize>),
    }
    pub(crate) fn stopped_child() -> ChildInputLifecycleV1 {
        let child = ChildInputLifecycleV1::new();
        child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
        child
            .request_after_local_retirement_with(|_| Ok(()))
            .unwrap();
        child
    }
    pub(crate) struct FakeIo {
        pub acks: Vec<Result<bool, AckFailureV1>>,
        pub poll: Poll,
        pub scope: Option<Scope>,
        pub stopped: Option<Digest256>,
        pub published: u64,
        pub publish: Result<(), ()>,
        pub calls: Vec<&'static str>,
        pub closed: Option<ParentClosed>,
    }
    impl FakeIo {
        pub(crate) fn new(scope: Scope, poll: Poll) -> Self {
            Self {
                acks: Vec::new(),
                poll,
                scope: Some(scope),
                stopped: Some(Digest256([5; 32])),
                published: 38,
                publish: Ok(()),
                calls: Vec::new(),
                closed: None,
            }
        }
    }
    impl ParentCloseIoV1 for FakeIo {
        fn acked(&mut self, sequence: u64) -> Result<bool, AckFailureV1> {
            assert_eq!(sequence, 38);
            self.calls.push("acked");
            self.acks.remove(0)
        }
        fn poll_completion(&mut self) -> (Result<bool, ChildPollFailureV1>, Option<isize>) {
            self.calls.push("poll");
            match &mut self.poll {
                Poll::Real(child, observed) => {
                    let mut status = None;
                    let result = child.poll_completion_observed_with(|cap| {
                        assert_eq!(*cap, grant().completion_read);
                        let (result, raw) = observed.take().expect("one observe per poll");
                        status = raw;
                        result
                    });
                    (result, status)
                }
                Poll::Fixed(result, status) => (*result, *status),
            }
        }
        fn completion_evidence(
            &mut self,
        ) -> Option<(
            InputLifecycleGrantV1,
            EventTxObserveReplyV1,
            EventTxObserveReplyV1,
        )> {
            self.calls.push("evidence");
            match &self.poll {
                Poll::Real(child, _) => child.completion_evidence(),
                Poll::Fixed(..) => None,
            }
        }
        fn scope(&self) -> Option<Scope> {
            self.scope
        }
        fn stopped_digest(&self) -> Option<Digest256> {
            self.stopped
        }
        fn published_sequence(&self) -> u64 {
            self.published
        }
        fn publish_parent_closed(&mut self, parent: &ParentClosed) -> Result<(), ()> {
            self.calls.push("publish");
            self.closed = Some(*parent);
            self.publish
        }
    }

    fn real(observed: crate::Result<EventTxObserveReplyV1>, status: Option<isize>) -> Poll {
        Poll::Real(stopped_child(), Some((observed, status)))
    }
    /// Every refusal site, each produced by one call of the real step.
    pub(crate) fn every_refusal(scope: Scope) -> Vec<(ParentCloseFailureV1, Vec<&'static str>)> {
        let mut out = Vec::new();
        let mut push = |io: FakeIo| {
            let mut io = io;
            let result = step(&mut io, 38);
            let calls = io.calls;
            out.push((result.unwrap_err(), calls));
        };
        let mut io = FakeIo::new(scope, real(Ok(reply(1)), Some(0)));
        io.acks = vec![Err(AckFailureV1::ReadAck)];
        push(io);
        // A poll in the wrong child phase: the owner was never stopped.
        let child = crate::input_lifecycle::ChildInputLifecycleV1::new();
        child.arm_with(grant(), |_| Ok(reply(0))).unwrap();
        let mut io = FakeIo::new(scope, Poll::Real(child, None));
        io.acks = vec![Ok(true)];
        push(io);
        for kind in [K::GrantMissing, K::BaselineMissing] {
            let failure = ChildPollFailureV1 {
                kind,
                phase_before: ChildPhaseV1::AwaitCompletion,
                phase_after: ChildPhaseV1::PollPending,
                grantor_pid: (kind == K::BaselineMissing).then_some(1),
                baseline: (kind == K::GrantMissing).then_some(reply(0)),
                reply: None,
            };
            let mut io = FakeIo::new(scope, Poll::Fixed(Err(failure), None));
            io.acks = vec![Ok(true)];
            push(io);
        }
        let mut io = FakeIo::new(
            scope,
            real(
                Err(crate::Error::PermissionDenied),
                Some(-(abi::errno::EPERM)),
            ),
        );
        io.acks = vec![Ok(false)];
        push(io);
        for bad in [
            EventTxObserveReplyV1 {
                flags: 1,
                ..reply(1)
            },
            EventTxObserveReplyV1 {
                resource_incarnation: 8,
                ..reply(1)
            },
            EventTxObserveReplyV1 {
                publication_epoch: 10,
                ..reply(1)
            },
            EventTxObserveReplyV1 {
                stats: abi::eventtx::EventTxStatsV1 {
                    owner_pid: 3,
                    target_pid: 3,
                    ..reply(1).stats
                },
                ..reply(1)
            },
            reply(2),
        ] {
            let mut io = FakeIo::new(scope, real(Ok(bad), Some(0)));
            io.acks = vec![Ok(true)];
            push(io);
        }
        let mut io = FakeIo::new(scope, Poll::Fixed(Ok(true), Some(0)));
        io.acks = vec![Ok(true)];
        push(io);
        let mut io = FakeIo::new(scope, real(Ok(reply(1)), Some(0)));
        io.acks = vec![Ok(false), Err(AckFailureV1::DigestMismatch)];
        push(io);
        let mut io = FakeIo::new(scope, real(Ok(reply(1)), Some(0)));
        io.acks = vec![Ok(true), Ok(false)];
        push(io);
        let mut io = FakeIo::new(scope, real(Ok(reply(1)), Some(0)));
        io.acks = vec![Ok(true), Ok(true)];
        io.scope = None;
        push(io);
        let mut io = FakeIo::new(scope, real(Ok(reply(1)), Some(0)));
        io.acks = vec![Ok(true), Ok(true)];
        io.stopped = None;
        push(io);
        let mut io = FakeIo::new(scope, real(Ok(reply(1)), Some(0)));
        io.acks = vec![Ok(true), Ok(true)];
        io.publish = Err(());
        push(io);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::test_io::*;
    use super::*;
    extern crate std;
    use std::{vec, vec::Vec};

    fn scope() -> Scope {
        Scope {
            target_pid: 2,
            ..Default::default()
        }
    }
    fn run(mut io: FakeIo) -> (Result<StepV1, ParentCloseFailureV1>, Vec<&'static str>) {
        let result = step(&mut io, 38);
        (result, io.calls)
    }
    fn real(observed: crate::Result<EventTxObserveReplyV1>, status: Option<isize>) -> Poll {
        Poll::Real(stopped_child(), Some((observed, status)))
    }
    fn every_refusal() -> Vec<(ParentCloseFailureV1, Vec<&'static str>)> {
        super::test_io::every_refusal(scope())
    }

    #[test]
    fn pending_and_completion_follow_the_original_order_without_a_record() {
        let mut io = FakeIo::new(scope(), real(Ok(reply(0)), Some(0)));
        io.acks = vec![Ok(false)];
        let (result, calls) = run(io);
        assert_eq!(result, Ok(StepV1::Pending));
        assert_eq!(calls, ["acked", "poll"]);

        let mut io = FakeIo::new(scope(), real(Ok(reply(1)), Some(0)));
        io.acks = vec![Ok(true), Ok(true)];
        assert_eq!(step(&mut io, 38), Ok(StepV1::Published));
        assert_eq!(io.calls, ["acked", "poll", "evidence", "acked", "publish"]);
        let closed = io.closed.unwrap();
        assert_eq!(
            (closed.grant, closed.baseline, closed.completion),
            (grant(), reply(0), reply(1))
        );
        assert_eq!(closed.stopped_digest, Digest256([5; 32]));
    }

    #[test]
    fn each_refusal_names_its_own_site_and_the_values_its_one_call_returned() {
        let refusals = every_refusal();
        let sites: Vec<_> = refusals.iter().map(|(f, _)| f.site).collect();
        assert_eq!(sites, SiteV1::ALL);
        for (failure, calls) in &refusals {
            // No operation is repeated to learn the cause.
            assert!(calls.iter().filter(|c| **c == "poll").count() <= 1);
            assert!(calls.iter().filter(|c| **c == "acked").count() <= 2);
            assert!(calls.iter().filter(|c| **c == "publish").count() <= 1);
            assert_eq!(failure.prior_sequence, 38);
            let decoded = ParentCloseFailureV1::decode(&failure.encode().unwrap()).unwrap();
            assert_eq!(decoded, *failure);
        }
        let by = |site| refusals.iter().find(|(f, _)| f.site == site).unwrap();
        let (first, calls) = by(SiteV1::StopAckFirst);
        assert_eq!(calls, &["acked"]);
        assert_eq!(first.ack_failure, Some(AckFailureV1::ReadAck));
        assert_eq!(first.first_ack, FirstAckV1::Failed);
        let (phase, _) = by(SiteV1::CompletionPhase);
        assert_eq!(phase.child_before, Some(ChildPhaseV1::Armed));
        assert_eq!(phase.observe_status, None);
        let (observe, _) = by(SiteV1::CompletionObserve);
        assert_eq!(observe.observe_error, Some(crate::Error::PermissionDenied));
        assert_eq!(observe.observe_status, Some(-(abi::errno::EPERM) as i64));
        assert_eq!(observe.child_after, Some(ChildPhaseV1::Quarantined));
        assert_eq!(observe.first_ack, FirstAckV1::NotAcked);
        assert_eq!(observe.baseline, Some(reply(0)));
        let (epoch, _) = by(SiteV1::CompletionEpoch);
        assert_eq!(epoch.reply.unwrap().publication_epoch, 10);
        assert_eq!(epoch.baseline.unwrap().publication_epoch, 9);
        let (recheck, calls) = by(SiteV1::StopAckRecheckError);
        assert_eq!(calls, &["acked", "poll", "evidence", "acked"]);
        assert_eq!(recheck.ack_failure, Some(AckFailureV1::DigestMismatch));
        assert_eq!(recheck.observe_status, Some(0));
        assert_eq!(by(SiteV1::ScopeMissing).0.scope_digest, None);
        assert_eq!(by(SiteV1::StoppedDigestMissing).0.stopped_digest, None);
        let (publication, calls) = by(SiteV1::FinalPublication);
        assert_eq!(calls, &["acked", "poll", "evidence", "acked", "publish"]);
        assert_eq!(publication.scope_digest, Some(scope_digest(&scope())));
    }

    #[test]
    fn decoder_rejects_foreign_shapes_and_encoder_rejects_inconsistent_values() {
        let (failure, _) = every_refusal().remove(4);
        assert_eq!(failure.site, SiteV1::CompletionObserve);
        let good = failure.encode().unwrap();
        for (at, value) in [(0usize, b'X'), (8, 2), (60, 1), (383, 1), (17, 4)] {
            let mut bad = good;
            bad[at] ^= value;
            assert!(ParentCloseFailureV1::decode(&bad).is_none(), "byte {at}");
        }
        let mut bad = good;
        bad[12..16].copy_from_slice(&429u32.to_le_bytes());
        assert!(ParentCloseFailureV1::decode(&bad).is_none());
        assert!(ParentCloseFailureV1::decode(&good[..BYTES - 1]).is_none());
        // A reply belongs only to a site that received one.
        let mut wrong = failure;
        wrong.reply = Some(reply(1));
        assert!(wrong.encode().is_none());
        let mut wrong = failure;
        wrong.observe_error = None;
        assert!(wrong.encode().is_none());
        let mut wrong = failure;
        wrong.site = SiteV1::StopAckFirst;
        assert!(wrong.encode().is_none());
        // A zero return is not an observe error unless libOS refused the reply.
        let mut wrong = failure;
        wrong.observe_status = Some(0);
        assert!(wrong.encode().is_none());
        wrong.observe_error = Some(crate::Error::IOError);
        assert!(wrong.encode().is_some());
        for site in SiteV1::ALL {
            assert_eq!(SiteV1::from_code(site as u32), Some(site));
            assert!(site.label().starts_with("parent_"));
        }
        assert!(SiteV1::from_code(446).is_none());
    }
}
