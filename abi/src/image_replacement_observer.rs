//! Bounded observations, never replacement authority or release evidence.
//! The paused collector binds these bytes to the exact loaded Kernel ELF/RAM.
//! EL0 observations come from actual SVC entry, before temporary TTBR scopes.

use crate::image_replacement::{CommitReceiptV1, RawInputDeliveryV2};

pub const SYMBOL: &str = "KAGIROI_IMAGE_REPLACEMENT_OBSERVER_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"KXEXEC01");
pub const VERSION: u64 = 4;
pub const HEADER_BYTES: usize = 4096;
pub const RECORD_BYTES: usize = 640;
pub const CAPACITY: usize = 32;
pub const BYTES: usize = HEADER_BYTES + CAPACITY * RECORD_BYTES;
pub const REQUESTED: u64 = 1;
pub const RECEIVED: u64 = 2;
pub const COMMITTED: u64 = 4;
pub const FIRST_EL0_SVC: u64 = 8;
pub const EXIT_COMPLETED: u64 = 16;
pub const ABORT_COMPLETED: u64 = 32;
pub const PHASE_MASK: u64 = 63;

/// Header words 0..12: magic/version/bytes/header/record/capacity/claimed/
/// loss/invalid/overflow/reserved/publication revision, then fixed per-row
/// tagged preparation details and a zero reserved tail.
/// An odd revision is a writer in progress, including a paused writer.
pub const REVISION_WORD: usize = 11;
pub const CLAIMED_WORD: usize = 6;
pub const LOSS_WORD: usize = 7;
pub const INVALID_WORD: usize = 8;
pub const OVERFLOW_WORD: usize = 9;

/// Per-row decision details occupy former header reserve. They share the
/// header/row odd-even publication and never change capacity or object size.
pub const CREATION_DETAIL_OFFSET: usize = 96;
pub const CREATION_DETAIL_BYTES: usize = 120;
pub const CREATION_DETAIL_END: usize = CREATION_DETAIL_OFFSET + CAPACITY * CREATION_DETAIL_BYTES;
/// V4 assigns the final row word to the explicit detail union tag. The fixed
/// header, payload size, slot count and original Creation payload stay intact.
pub const DETAIL_TAG_OFFSET_V4: usize = 632;

/// The first rejected operation only. These sites are diagnostic comparisons,
/// never permission, rollback completion, or proof of the stopping request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum PreparationSiteV2 {
    Operation = 1,
    CommitInput = 2,
    LinuxState = 3,
    ImagePrecondition = 4,
    Resident = 5,
    BootInfo = 6,
    GenerationStage = 7,
    Auxiliary = 8,
    Selector = 9,
    ReplacementBind = 10,
    Architecture = 11,
    Context = 12,
    Address = 13,
    Config = 14,
    Waitset = 15,
    Scheduler = 16,
    Creation = 17,
    Capabilities = 18,
    ExecutionAccess = 19,
    RequestWait = 20,
    ProcEntry = 21,
    MutationContext = 22,
    Mapping = 23,
    NewExecutionAccess = 24,
    OldMemory = 25,
    LinuxPreflight = 26,
    SelectorCommit = 27,
    OldMemoryIdentity = 28,
    OldMemoryInventory = 29,
    OldMemoryDependencies = 30,
    OldMemoryAllocatorBinding = 31,
    OldMemoryPaging = 32,
    OldMemoryRecord = 33,
    LinuxNamespace = 34,
    LinuxExecutionIdentity = 35,
    LinuxThreadState = 36,
    LinuxFileState = 37,
}
impl PreparationSiteV2 {
    pub fn decode(raw: u64) -> Option<Self> {
        Some(match raw {
            1 => Self::Operation,
            2 => Self::CommitInput,
            3 => Self::LinuxState,
            4 => Self::ImagePrecondition,
            5 => Self::Resident,
            6 => Self::BootInfo,
            7 => Self::GenerationStage,
            8 => Self::Auxiliary,
            9 => Self::Selector,
            10 => Self::ReplacementBind,
            11 => Self::Architecture,
            12 => Self::Context,
            13 => Self::Address,
            14 => Self::Config,
            15 => Self::Waitset,
            16 => Self::Scheduler,
            17 => Self::Creation,
            18 => Self::Capabilities,
            19 => Self::ExecutionAccess,
            20 => Self::RequestWait,
            21 => Self::ProcEntry,
            22 => Self::MutationContext,
            23 => Self::Mapping,
            24 => Self::NewExecutionAccess,
            25 => Self::OldMemory,
            26 => Self::LinuxPreflight,
            27 => Self::SelectorCommit,
            28 => Self::OldMemoryIdentity,
            29 => Self::OldMemoryInventory,
            30 => Self::OldMemoryDependencies,
            31 => Self::OldMemoryAllocatorBinding,
            32 => Self::OldMemoryPaging,
            33 => Self::OldMemoryRecord,
            34 => Self::LinuxNamespace,
            35 => Self::LinuxExecutionIdentity,
            36 => Self::LinuxThreadState,
            37 => Self::LinuxFileState,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RejectionWitnessV2 {
    pub operation: u64,
    pub site: PreparationSiteV2,
    pub errno: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum CreationRejectionKindV3 {
    SelectorBefore = 1,
    OwnerUnarmed = 2,
    OwnerState = 3,
    OwnerIdentity = 4,
    SuccessorIdentity = 5,
    Slot = 6,
    PendingReservation = 7,
    RootBinding = 8,
    RootGenerationBinding = 9,
    PhaseInput = 10,
    PhaseCompareExchange = 11,
    ActiveIntroductions = 12,
    RestoreCompareExchange = 13,
    WriterRevalidation = 14,
    SelectorAfter = 15,
}
impl CreationRejectionKindV3 {
    fn decode(raw: u64) -> Option<Self> {
        Some(match raw {
            1 => Self::SelectorBefore,
            2 => Self::OwnerUnarmed,
            3 => Self::OwnerState,
            4 => Self::OwnerIdentity,
            5 => Self::SuccessorIdentity,
            6 => Self::Slot,
            7 => Self::PendingReservation,
            8 => Self::RootBinding,
            9 => Self::RootGenerationBinding,
            10 => Self::PhaseInput,
            11 => Self::PhaseCompareExchange,
            12 => Self::ActiveIntroductions,
            13 => Self::RestoreCompareExchange,
            14 => Self::WriterRevalidation,
            15 => Self::SelectorAfter,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum CreationCoreErrorV3 {
    InvalidPid = 1,
    SlotOutOfRange = 2,
    AdmissionMismatch = 3,
    IntroductionsActive = 4,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreationCasObservationV3 {
    pub expected: u64,
    pub desired: u64,
    pub observed: u64,
}

/// Original decision values only. Presence is independent of numeric zero;
/// in particular an unbound cell can really return observed=0 from its CAS.
/// Neither this value nor an active count identifies a guard's holder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreationRejectionV3 {
    pub kind: CreationRejectionKindV3,
    pub core_error: Option<CreationCoreErrorV3>,
    pub acquisition: Option<CreationCasObservationV3>,
    pub active_count: Option<u32>,
    pub restoration: Option<CreationCasObservationV3>,
}
impl CreationRejectionV3 {
    pub const fn before_phase(kind: CreationRejectionKindV3) -> Self {
        Self {
            kind,
            core_error: None,
            acquisition: None,
            active_count: None,
            restoration: None,
        }
    }

    fn valid(self) -> bool {
        use CreationCoreErrorV3 as E;
        use CreationRejectionKindV3 as K;
        let empty =
            self.acquisition.is_none() && self.active_count.is_none() && self.restoration.is_none();
        match self.kind {
            K::SelectorBefore
            | K::OwnerUnarmed
            | K::OwnerState
            | K::OwnerIdentity
            | K::SuccessorIdentity
            | K::Slot
            | K::PendingReservation
            | K::RootBinding
            | K::RootGenerationBinding => self.core_error.is_none() && empty,
            K::PhaseInput => {
                matches!(self.core_error, Some(E::InvalidPid | E::SlotOutOfRange)) && empty
            }
            K::PhaseCompareExchange => {
                self.core_error == Some(E::AdmissionMismatch)
                    && self.acquisition.is_some_and(|c| c.observed != c.expected)
                    && self.active_count.is_none()
                    && self.restoration.is_none()
            }
            K::WriterRevalidation | K::SelectorAfter => {
                self.core_error.is_none()
                    && self.acquisition.is_some_and(|c| c.observed == c.expected)
                    && self.active_count == Some(0)
                    && self.restoration.is_none()
            }
            K::ActiveIntroductions | K::RestoreCompareExchange => {
                let (Some(first), Some(active), Some(restore)) =
                    (self.acquisition, self.active_count, self.restoration)
                else {
                    return false;
                };
                first.observed == first.expected
                    && active != 0
                    && restore.expected == first.desired
                    && restore.desired == first.expected
                    && if self.kind == K::ActiveIntroductions {
                        self.core_error == Some(E::IntroductionsActive)
                            && restore.observed == restore.expected
                    } else {
                        self.core_error == Some(E::AdmissionMismatch)
                            && restore.observed != restore.expected
                    }
            }
        }
    }

    pub fn encode(
        self,
        ordinal: u64,
        delivery_digest: [u8; 32],
    ) -> Result<[u8; CREATION_DETAIL_BYTES], DecodeErrorV1> {
        if !self.valid() || !(1..=CAPACITY as u64).contains(&ordinal) || delivery_digest == [0; 32]
        {
            return Err(DecodeErrorV1::Record);
        }
        let mut b = [0; CREATION_DETAIL_BYTES];
        let mut put =
            |offset: usize, value: u64| b[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        put(0, self.kind as u64);
        put(8, self.core_error.map_or(0, |v| v as u64));
        put(
            16,
            u64::from(self.acquisition.is_some())
                | (u64::from(self.active_count.is_some()) << 1)
                | (u64::from(self.restoration.is_some()) << 2),
        );
        if let Some(c) = self.acquisition {
            put(24, c.expected);
            put(32, c.desired);
            put(40, c.observed);
        }
        if let Some(active) = self.active_count {
            put(48, u64::from(active));
        }
        if let Some(c) = self.restoration {
            put(56, c.expected);
            put(64, c.desired);
            put(72, c.observed);
        }
        put(80, ordinal);
        b[88..120].copy_from_slice(&delivery_digest);
        Ok(b)
    }

    fn decode(
        b: &[u8],
        ordinal: u64,
        delivery_digest: [u8; 32],
    ) -> Result<Option<Self>, DecodeErrorV1> {
        use DecodeErrorV1 as E;
        if b.iter().all(|v| *v == 0) {
            return Ok(None);
        }
        if word(b, 80) != ordinal || b[88..120] != delivery_digest {
            return Err(E::Binding);
        }
        let kind = CreationRejectionKindV3::decode(word(b, 0)).ok_or(E::Record)?;
        let core_error = match word(b, 8) {
            0 => None,
            1 => Some(CreationCoreErrorV3::InvalidPid),
            2 => Some(CreationCoreErrorV3::SlotOutOfRange),
            3 => Some(CreationCoreErrorV3::AdmissionMismatch),
            4 => Some(CreationCoreErrorV3::IntroductionsActive),
            _ => return Err(E::Record),
        };
        let mask = word(b, 16);
        if mask & !7 != 0
            || mask & 1 == 0 && b[24..48].iter().any(|v| *v != 0)
            || mask & 2 == 0 && word(b, 48) != 0
            || mask & 4 == 0 && b[56..80].iter().any(|v| *v != 0)
        {
            return Err(E::Reserved);
        }
        let acquisition = (mask & 1 != 0).then(|| CreationCasObservationV3 {
            expected: word(b, 24),
            desired: word(b, 32),
            observed: word(b, 40),
        });
        let active_count = if mask & 2 != 0 {
            Some(u32::try_from(word(b, 48)).map_err(|_| E::Record)?)
        } else {
            None
        };
        let restoration = (mask & 4 != 0).then(|| CreationCasObservationV3 {
            expected: word(b, 56),
            desired: word(b, 64),
            observed: word(b, 72),
        });
        let result = Self {
            kind,
            core_error,
            acquisition,
            active_count,
            restoration,
        };
        if !result.valid() {
            return Err(E::Record);
        }
        Ok(Some(result))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum WaitsetRejectionKindV4 {
    SelectorBefore = 1,
    OwnerUnarmed = 2,
    OwnerState = 3,
    OwnerIdentity = 4,
    SuccessorPid = 5,
    SuccessorRoot = 6,
    SuccessorCapGeneration = 7,
    SlotIndex = 8,
    SlotOwner = 9,
    SlotPhase = 10,
    RootBinding = 11,
    RootGenerationBinding = 12,
    PhaseCompareExchange = 13,
    ActiveOperations = 14,
    WriterMissing = 15,
    WriterIndex = 16,
    WriterPid = 17,
    WriterOwner = 18,
    WriterPhase = 19,
    WriterActiveOperations = 20,
    ConfigWriter = 21,
    ConfigSequence = 22,
    WriterRoot = 23,
    WriterRootGeneration = 24,
    SelectorAfter = 25,
}
impl WaitsetRejectionKindV4 {
    fn decode(value: u64) -> Option<Self> {
        Some(match value {
            1 => Self::SelectorBefore,
            2 => Self::OwnerUnarmed,
            3 => Self::OwnerState,
            4 => Self::OwnerIdentity,
            5 => Self::SuccessorPid,
            6 => Self::SuccessorRoot,
            7 => Self::SuccessorCapGeneration,
            8 => Self::SlotIndex,
            9 => Self::SlotOwner,
            10 => Self::SlotPhase,
            11 => Self::RootBinding,
            12 => Self::RootGenerationBinding,
            13 => Self::PhaseCompareExchange,
            14 => Self::ActiveOperations,
            15 => Self::WriterMissing,
            16 => Self::WriterIndex,
            17 => Self::WriterPid,
            18 => Self::WriterOwner,
            19 => Self::WriterPhase,
            20 => Self::WriterActiveOperations,
            21 => Self::ConfigWriter,
            22 => Self::ConfigSequence,
            23 => Self::WriterRoot,
            24 => Self::WriterRootGeneration,
            25 => Self::SelectorAfter,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExactComparisonV4 {
    pub expected: u64,
    pub observed: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecisionCasObservationV4 {
    pub expected: u64,
    pub desired: u64,
    pub observed: u64,
}

/// Values from the rejecting load/CAS, never a later state snapshot. Active
/// operations include all admitted participants and do not identify holders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaitsetRejectionV4 {
    pub kind: WaitsetRejectionKindV4,
    pub comparison: Option<ExactComparisonV4>,
    pub phase_acquisition: Option<DecisionCasObservationV4>,
    pub active_operations: Option<u32>,
    pub phase_restoration_observed: Option<u32>,
}
impl WaitsetRejectionV4 {
    pub const fn before_writer(kind: WaitsetRejectionKindV4) -> Self {
        Self {
            kind,
            comparison: None,
            phase_acquisition: None,
            active_operations: None,
            phase_restoration_observed: None,
        }
    }
    pub const fn comparison(kind: WaitsetRejectionKindV4, expected: u64, observed: u64) -> Self {
        Self {
            comparison: Some(ExactComparisonV4 { expected, observed }),
            ..Self::before_writer(kind)
        }
    }
    pub fn with_acquired_writer(mut self, phase: DecisionCasObservationV4, active: u32) -> Self {
        self.phase_acquisition = Some(phase);
        self.active_operations = Some(active);
        self
    }
    fn valid(self) -> bool {
        use WaitsetRejectionKindV4 as K;
        let no_writer = self.phase_acquisition.is_none()
            && self.active_operations.is_none()
            && self.phase_restoration_observed.is_none();
        // Actual waitset constants: ACTIVE=1, IMAGE_FROZEN=5. Unknown phase
        // words invalidate a diagnostic instead of acquiring any authority.
        let phase_valid = self
            .phase_acquisition
            .is_none_or(|c| c.expected == 1 && c.desired == 5 && c.observed <= 5);
        if !phase_valid {
            return false;
        }
        match self.kind {
            K::SelectorBefore | K::SelectorAfter | K::WriterMissing => {
                self.comparison.is_none() && no_writer
            }
            K::PhaseCompareExchange => {
                self.comparison.is_none()
                    && self
                        .phase_acquisition
                        .is_some_and(|c| c.observed != c.expected)
                    && self.active_operations.is_none()
                    && self.phase_restoration_observed.is_none()
            }
            K::ActiveOperations => {
                self.comparison.is_none()
                    && self
                        .phase_acquisition
                        .is_some_and(|c| c.observed == c.expected)
                    && self
                        .active_operations
                        .is_some_and(|a| a != 0 && a & (1 << 31) == 0)
                    && self.phase_restoration_observed == Some(5)
            }
            kind => {
                let Some(c) = self.comparison else {
                    return false;
                };
                let comparison_valid = match kind {
                    K::OwnerUnarmed | K::OwnerIdentity => c.expected == 1 && c.observed == 0,
                    K::OwnerState => c.expected == 2 && c.observed < 2,
                    K::SuccessorRoot => c.expected != 0 && c.expected == c.observed,
                    K::SlotIndex => c.observed >= c.expected,
                    K::SlotPhase => c.expected == 1 && c.observed <= 5 && c.observed != 1,
                    K::WriterPhase => c.expected == 5 && c.observed <= 5 && c.observed != 5,
                    K::ConfigSequence => {
                        c.expected == 0 && c.observed <= u32::MAX as u64 && c.observed & 1 != 0
                    }
                    _ => c.expected != c.observed,
                };
                let held = matches!(
                    kind,
                    K::WriterIndex
                        | K::WriterPid
                        | K::WriterOwner
                        | K::WriterPhase
                        | K::WriterActiveOperations
                        | K::ConfigWriter
                        | K::ConfigSequence
                        | K::WriterRoot
                        | K::WriterRootGeneration
                );
                comparison_valid
                    && if held {
                        self.phase_acquisition
                            .is_some_and(|p| p.observed == p.expected)
                            && self.active_operations == Some(0)
                            && self.phase_restoration_observed.is_none()
                    } else {
                        no_writer
                    }
            }
        }
    }
    pub fn encode(
        self,
        ordinal: u64,
        digest: [u8; 32],
    ) -> Result<[u8; CREATION_DETAIL_BYTES], DecodeErrorV1> {
        if !self.valid() || !(1..=CAPACITY as u64).contains(&ordinal) || digest == [0; 32] {
            return Err(DecodeErrorV1::Record);
        }
        let mut b = [0; CREATION_DETAIL_BYTES];
        let mut put =
            |offset: usize, value: u64| b[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        put(0, self.kind as u64);
        put(
            8,
            u64::from(self.comparison.is_some())
                | (u64::from(self.phase_acquisition.is_some()) << 1)
                | (u64::from(self.active_operations.is_some()) << 2)
                | (u64::from(self.phase_restoration_observed.is_some()) << 3),
        );
        if let Some(c) = self.comparison {
            put(16, c.expected);
            put(24, c.observed);
        }
        if let Some(c) = self.phase_acquisition {
            put(32, c.expected);
            put(40, c.desired);
            put(48, c.observed);
        }
        if let Some(n) = self.active_operations {
            put(56, u64::from(n));
        }
        if let Some(n) = self.phase_restoration_observed {
            put(64, u64::from(n));
        }
        put(80, ordinal);
        b[88..120].copy_from_slice(&digest);
        Ok(b)
    }
    fn decode(b: &[u8], ordinal: u64, digest: [u8; 32]) -> Result<Self, DecodeErrorV1> {
        use DecodeErrorV1 as E;
        if b.len() != CREATION_DETAIL_BYTES {
            return Err(E::Length);
        }
        if word(b, 80) != ordinal || b[88..120] != digest {
            return Err(E::Binding);
        }
        let mask = word(b, 8);
        if mask & !15 != 0
            || word(b, 72) != 0
            || mask & 1 == 0 && b[16..32].iter().any(|v| *v != 0)
            || mask & 2 == 0 && b[32..56].iter().any(|v| *v != 0)
            || mask & 4 == 0 && word(b, 56) != 0
            || mask & 8 == 0 && word(b, 64) != 0
        {
            return Err(E::Reserved);
        }
        let result = Self {
            kind: WaitsetRejectionKindV4::decode(word(b, 0)).ok_or(E::Record)?,
            comparison: (mask & 1 != 0).then(|| ExactComparisonV4 {
                expected: word(b, 16),
                observed: word(b, 24),
            }),
            phase_acquisition: (mask & 2 != 0).then(|| DecisionCasObservationV4 {
                expected: word(b, 32),
                desired: word(b, 40),
                observed: word(b, 48),
            }),
            active_operations: if mask & 4 != 0 {
                Some(u32::try_from(word(b, 56)).map_err(|_| E::Record)?)
            } else {
                None
            },
            phase_restoration_observed: if mask & 8 != 0 {
                Some(u32::try_from(word(b, 64)).map_err(|_| E::Record)?)
            } else {
                None
            },
        };
        if !result.valid() {
            return Err(E::Record);
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreparationRejectionDetailV4 {
    Creation(CreationRejectionV3),
    Waitset(WaitsetRejectionV4),
}
impl PreparationRejectionDetailV4 {
    pub const fn tag(self) -> u64 {
        match self {
            Self::Creation(_) => 1,
            Self::Waitset(_) => 2,
        }
    }
    pub const fn site(self) -> PreparationSiteV2 {
        match self {
            Self::Creation(_) => PreparationSiteV2::Creation,
            Self::Waitset(_) => PreparationSiteV2::Waitset,
        }
    }
    pub fn encode(
        self,
        ordinal: u64,
        digest: [u8; 32],
    ) -> Result<[u8; CREATION_DETAIL_BYTES], DecodeErrorV1> {
        match self {
            Self::Creation(v) => v.encode(ordinal, digest),
            Self::Waitset(v) => v.encode(ordinal, digest),
        }
    }
    fn decode(
        tag: u64,
        b: &[u8],
        ordinal: u64,
        digest: [u8; 32],
    ) -> Result<Option<Self>, DecodeErrorV1> {
        if b.len() != CREATION_DETAIL_BYTES {
            return Err(DecodeErrorV1::Length);
        }
        match tag {
            0 if b.iter().all(|v| *v == 0) => Ok(None),
            1 => CreationRejectionV3::decode(b, ordinal, digest)?
                .map(Self::Creation)
                .ok_or(DecodeErrorV1::Record)
                .map(Some),
            2 => WaitsetRejectionV4::decode(b, ordinal, digest)
                .map(Self::Waitset)
                .map(Some),
            _ => Err(DecodeErrorV1::Record),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeErrorV1 {
    Length,
    Header,
    Reserved,
    Writing,
    Record,
    Binding,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ConsumerWitnessV1 {
    pub root: u64,
    pub root_generation: u64,
    pub incarnation: u64,
    pub entry: u64,
    /// Actual entry-page bytes, for candidate identification against retained
    /// consumer ELFs. This is not a digest of the entire resident image.
    pub entry_page_sha256: [u8; 32],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TrapWitnessV1 {
    /// ELR saved by the actual EL0 SVC vector, i.e. the instruction after SVC.
    pub saved_elr: u64,
    pub ttbr0_root: u64,
    pub syscall: u64,
    pub spsr: u64,
}

pub struct RecordV1 {
    pub revision: u64,
    pub phases: u64,
    pub abort_errno: u64,
    pub ordinal: u64,
    pub delivery: RawInputDeliveryV2,
    pub receipt: Option<CommitReceiptV1>,
    pub consumer: ConsumerWitnessV1,
    pub first_el0: TrapWitnessV1,
    /// The completed Linux exit status after actual Proc release and wait
    /// status publication. A mere exit syscall never sets EXIT_COMPLETED.
    pub exit_status: u64,
    pub exit_saved_elr: u64,
    pub exit_ttbr0_root: u64,
    pub exit_syscall: u64,
    pub first_rejection: Option<RejectionWitnessV2>,
    pub creation_rejection: Option<CreationRejectionV3>,
    pub waitset_rejection: Option<WaitsetRejectionV4>,
}

pub struct SnapshotV1<'a> {
    bytes: &'a [u8],
    pub revision: u64,
    pub claimed: usize,
    pub loss: u64,
    pub invalid: u64,
    pub overflow: u64,
}
fn word(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn root_valid(root: u64) -> bool {
    root != 0 && root & 4095 == 0
}
fn pc_valid(pc: u64) -> bool {
    pc >= 4096 && pc & 3 == 0
}

pub fn decode(bytes: &[u8]) -> Result<SnapshotV1<'_>, DecodeErrorV1> {
    use DecodeErrorV1 as E;
    if bytes.len() != BYTES {
        return Err(E::Length);
    }
    for (i, expected) in [
        MAGIC,
        VERSION,
        BYTES as u64,
        HEADER_BYTES as u64,
        RECORD_BYTES as u64,
        CAPACITY as u64,
    ]
    .into_iter()
    .enumerate()
    {
        if word(bytes, i * 8) != expected {
            return Err(E::Header);
        }
    }
    let claimed = usize::try_from(word(bytes, CLAIMED_WORD * 8)).map_err(|_| E::Header)?;
    if claimed > CAPACITY {
        return Err(E::Header);
    }
    let revision = word(bytes, REVISION_WORD * 8);
    if revision & 1 != 0 {
        return Err(E::Writing);
    }
    if word(bytes, 80) != 0
        || bytes[CREATION_DETAIL_END..HEADER_BYTES]
            .iter()
            .any(|b| *b != 0)
        || bytes[CREATION_DETAIL_OFFSET + claimed * CREATION_DETAIL_BYTES..CREATION_DETAIL_END]
            .iter()
            .any(|b| *b != 0)
        || bytes[HEADER_BYTES + claimed * RECORD_BYTES..]
            .iter()
            .any(|b| *b != 0)
    {
        return Err(E::Reserved);
    }
    let snapshot = SnapshotV1 {
        bytes,
        revision,
        claimed,
        loss: word(bytes, LOSS_WORD * 8),
        invalid: word(bytes, INVALID_WORD * 8),
        overflow: word(bytes, OVERFLOW_WORD * 8),
    };
    for i in 0..claimed {
        snapshot.record(i)?;
    }
    Ok(snapshot)
}

impl SnapshotV1<'_> {
    pub fn record(&self, index: usize) -> Result<RecordV1, DecodeErrorV1> {
        use DecodeErrorV1 as E;
        if index >= self.claimed {
            return Err(E::Record);
        }
        let b = &self.bytes[HEADER_BYTES + index * RECORD_BYTES..][..RECORD_BYTES];
        let revision = word(b, 0);
        let phases = word(b, 8);
        if revision == 0 || revision & 1 != 0 {
            return Err(E::Writing);
        }
        if phases & !PHASE_MASK != 0 || phases & REQUESTED == 0 || word(b, 24) != index as u64 + 1 {
            return Err(E::Record);
        }
        let delivery = RawInputDeliveryV2::decode(&b[32..224]).map_err(|_| E::Binding)?;
        let receipt = if phases & COMMITTED != 0 {
            if phases & RECEIVED == 0 || phases & ABORT_COMPLETED != 0 {
                return Err(E::Record);
            }
            let receipt = CommitReceiptV1::decode(&b[224..480]).map_err(|_| E::Binding)?;
            if receipt.values().binding != delivery.binding() {
                return Err(E::Binding);
            }
            Some(receipt)
        } else {
            if b[224..480].iter().any(|v| *v != 0) {
                return Err(E::Reserved);
            }
            None
        };
        let consumer = ConsumerWitnessV1 {
            root: word(b, 480),
            root_generation: word(b, 488),
            incarnation: word(b, 496),
            entry: word(b, 504),
            entry_page_sha256: b[512..544].try_into().unwrap(),
        };
        if phases & RECEIVED != 0 {
            if !root_valid(consumer.root)
                || consumer.root_generation == 0
                || consumer.incarnation == 0
                || !pc_valid(consumer.entry)
                || consumer.entry_page_sha256 == [0; 32]
            {
                return Err(E::Record);
            }
        } else if b[480..544].iter().any(|v| *v != 0) {
            return Err(E::Reserved);
        }
        let first_el0 = TrapWitnessV1 {
            saved_elr: word(b, 544),
            ttbr0_root: word(b, 552),
            syscall: word(b, 560),
            spsr: word(b, 568),
        };
        if phases & FIRST_EL0_SVC != 0 {
            let receipt = receipt.as_ref().ok_or(E::Record)?;
            if !pc_valid(first_el0.saved_elr)
                || first_el0.spsr & 15 != 0
                || first_el0.ttbr0_root != receipt.values().new_root
            {
                return Err(E::Record);
            }
        } else if b[544..576].iter().any(|v| *v != 0) {
            return Err(E::Reserved);
        }
        let abort_errno = word(b, 16);
        if (phases & ABORT_COMPLETED != 0 && !(1..=4095).contains(&abort_errno))
            || (phases & ABORT_COMPLETED == 0 && abort_errno != 0)
        {
            return Err(E::Record);
        }
        let exit_status = word(b, 576);
        let exit_saved_elr = word(b, 584);
        let exit_ttbr0_root = word(b, 592);
        let exit_syscall = word(b, 600);
        if phases & EXIT_COMPLETED != 0 {
            let receipt = receipt.as_ref().ok_or(E::Record)?;
            if phases & FIRST_EL0_SVC == 0
                || !pc_valid(exit_saved_elr)
                || exit_ttbr0_root != receipt.values().new_root
                || !matches!(exit_syscall, 93 | 94)
            {
                return Err(E::Record);
            }
        } else if exit_status != 0 {
            return Err(E::Reserved);
        }
        // The last three words may hold a real exit SVC observed before its
        // cleanup finishes. Those fields alone never establish normal exit.
        if exit_saved_elr != 0
            && (!pc_valid(exit_saved_elr)
                || receipt
                    .as_ref()
                    .is_none_or(|r| exit_ttbr0_root != r.values().new_root)
                || !matches!(exit_syscall, 93 | 94))
        {
            return Err(E::Record);
        }
        if exit_saved_elr == 0 && (exit_ttbr0_root != 0 || exit_syscall != 0) {
            return Err(E::Reserved);
        }
        let first_rejection = if b[608..632].iter().all(|v| *v == 0) {
            None
        } else {
            let operation = word(b, 608);
            let site = PreparationSiteV2::decode(word(b, 616)).ok_or(E::Record)?;
            let errno = u16::try_from(word(b, 624)).map_err(|_| E::Record)?;
            if !(1..=9).contains(&operation) || !(1..=4095).contains(&errno) {
                return Err(E::Record);
            }
            Some(RejectionWitnessV2 {
                operation,
                site,
                errno,
            })
        };
        let detail_offset = CREATION_DETAIL_OFFSET + index * CREATION_DETAIL_BYTES;
        let detail = PreparationRejectionDetailV4::decode(
            word(b, DETAIL_TAG_OFFSET_V4),
            &self.bytes[detail_offset..detail_offset + CREATION_DETAIL_BYTES],
            index as u64 + 1,
            delivery.binding().delivery_digest,
        )?;
        if detail.is_some_and(|d| {
            first_rejection.is_none_or(|r| {
                r.site != d.site() || r.operation != crate::image_replacement::OP_COMMIT_V1
            }) || phases & COMMITTED != 0
        }) {
            return Err(E::Record);
        }
        let creation_rejection = match detail {
            Some(PreparationRejectionDetailV4::Creation(v)) => Some(v),
            _ => None,
        };
        let waitset_rejection = match detail {
            Some(PreparationRejectionDetailV4::Waitset(v)) => Some(v),
            _ => None,
        };
        Ok(RecordV1 {
            revision,
            phases,
            abort_errno,
            ordinal: index as u64 + 1,
            delivery,
            receipt,
            consumer,
            first_el0,
            exit_status,
            exit_saved_elr,
            exit_ttbr0_root,
            exit_syscall,
            first_rejection,
            creation_rejection,
            waitset_rejection,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn empty() -> [u8; BYTES] {
        let mut b = [0; BYTES];
        for (i, v) in [
            MAGIC,
            VERSION,
            BYTES as u64,
            HEADER_BYTES as u64,
            RECORD_BYTES as u64,
            CAPACITY as u64,
        ]
        .into_iter()
        .enumerate()
        {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    #[test]
    fn empty_writing_loss_and_invalid_are_distinct() {
        let mut bytes = empty();
        let empty = decode(&bytes).unwrap();
        assert_eq!(empty.claimed, 0);
        assert_eq!(empty.loss, 0);
        bytes[REVISION_WORD * 8] = 1;
        assert!(matches!(decode(&bytes), Err(DecodeErrorV1::Writing)));
        bytes[REVISION_WORD * 8] = 2;
        bytes[LOSS_WORD * 8] = 1;
        bytes[INVALID_WORD * 8] = 2;
        let observed = decode(&bytes).unwrap();
        assert_eq!(observed.loss, 1);
        assert_eq!(observed.invalid, 2);
        bytes[HEADER_BYTES] = 1;
        assert!(matches!(decode(&bytes), Err(DecodeErrorV1::Reserved)));
    }

    #[test]
    fn creation_presence_keeps_real_zero_and_rejects_unknown_or_impossible_masks() {
        let detail = CreationRejectionV3 {
            acquisition: Some(CreationCasObservationV3 {
                expected: 3,
                desired: 255,
                observed: 0,
            }),
            core_error: Some(CreationCoreErrorV3::AdmissionMismatch),
            ..CreationRejectionV3::before_phase(CreationRejectionKindV3::PhaseCompareExchange)
        };
        let bytes = detail.encode(1, [7; 32]).unwrap();
        assert_eq!(
            CreationRejectionV3::decode(&bytes, 1, [7; 32]),
            Ok(Some(detail))
        );
        assert_eq!(
            CreationRejectionV3::decode(&[0; CREATION_DETAIL_BYTES], 1, [7; 32]),
            Ok(None)
        );
        for mask in [0_u64, 2, 3, 4, 5, 6, 7, 8] {
            let mut invalid = bytes;
            invalid[16..24].copy_from_slice(&mask.to_le_bytes());
            assert!(CreationRejectionV3::decode(&invalid, 1, [7; 32]).is_err());
        }
        let mut wrong_kind = bytes;
        wrong_kind[0..8].copy_from_slice(&99_u64.to_le_bytes());
        assert!(CreationRejectionV3::decode(&wrong_kind, 1, [7; 32]).is_err());
        assert!(CreationRejectionV3::decode(&bytes, 2, [7; 32]).is_err());
        assert!(CreationRejectionV3::decode(&bytes, 1, [8; 32]).is_err());
        let mut old = empty();
        old[8..16].copy_from_slice(&2_u64.to_le_bytes());
        assert!(matches!(decode(&old), Err(DecodeErrorV1::Header)));
    }
}
