//! Domain-local stop reasons. Each enum is one closed `StopDomain`; a new
//! failure branch adds a variant here and nothing else. The host resolves the
//! numbers through `gen/kernel_stop_reasons.json`, generated from this file.
//! Discriminants are never reused: a removed reason leaves a gap.
#![allow(
    dead_code,
    reason = "the registry is shared by both architectures; each build constructs only its own reasons"
)]
use abi::stop_record::StopDomain;

pub(crate) trait StopReasonV1: Copy {
    const DOMAIN: StopDomain;
    fn code(self) -> u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum BootStopReason {
    UserElfMissing = 1,
    UserPageTablesUnavailable = 2,
    UserElfLoadFailed = 3,
    SecondaryRejected = 7,
    ApStaleDescriptor = 8,
    ApPrepareRejected = 9,
    ApTopologyRejected = 10,
    UserProgramMissing = 11,
    PciInventory = 12,
}

impl StopReasonV1 for BootStopReason {
    const DOMAIN: StopDomain = StopDomain::Boot;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum ExceptionStopReason {
    SyncEl1t = 1,
    SyncEl1h = 2,
    AsyncException = 3,
    UserException = 4,
}

impl StopReasonV1 for ExceptionStopReason {
    const DOMAIN: StopDomain = StopDomain::Exception;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum RuntimeStopReason {
    Panic = 1,
    AllocError = 2,
}

impl StopReasonV1 for RuntimeStopReason {
    const DOMAIN: StopDomain = StopDomain::Runtime;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum ProcStopReason {
    GroupExitPreclaimed = 1,
    SharedPidGeneration = 2,
    BootinfoEndpointWrite = 4,
    ExecutionAddressIdentity = 5,
    InitialSpawnEndpoint = 6,
    PageFaultTerminal = 7,
    UnpublishedGenerationOwner = 8,
    FreshAbortInvariant = 9,
}

impl StopReasonV1 for ProcStopReason {
    const DOMAIN: StopDomain = StopDomain::Proc;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum SchedStopReason {
    CreationAdmission = 1,
    CreationAdmissionPhaseDrop = 2,
    HintMailbox = 3,
    HintAdapter = 4,
    ReservationState = 5,
    ConfigTerminal = 6,
    LifecyclePidExit = 7,
    LifecycleWire = 8,
    PidStateTerminal = 9,
    SelectedDispatch = 10,
}

impl StopReasonV1 for SchedStopReason {
    const DOMAIN: StopDomain = StopDomain::Sched;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum ExecutionUserAccessStopReason {
    Production = 1,
    ExceptionTerminal = 2,
    WriterPairQuarantine = 3,
    RootQuarantine = 4,
    ReturnRoot = 5,
    ReturnReserve = 6,
    ReturnPublishAdmission = 7,
    ReturnTopology = 8,
    ReturnIdentityChanged = 9,
    ReturnDeferred = 10,
    EntryRelease = 11,
    ReturnActiveConfirm = 12,
    ReturnIdentityMissing = 13,
    SelectorClosedTeardown = 14,
    UnboundRootTeardown = 15,
}

impl StopReasonV1 for ExecutionUserAccessStopReason {
    const DOMAIN: StopDomain = StopDomain::ExecutionUserAccess;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum WaitsetStopReason {
    Terminal = 1,
    RegisteredWaitInvariant = 2,
}

impl StopReasonV1 for WaitsetStopReason {
    const DOMAIN: StopDomain = StopDomain::Waitset;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum MemoryStopReason {
    RamBacking = 1,
    ProcMemGeneration = 2,
    PageTableMutation = 3,
    ImageFillDiagnostic = 4,
}

impl StopReasonV1 for MemoryStopReason {
    const DOMAIN: StopDomain = StopDomain::Memory;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum MappingLeaseStopReason {
    Terminal = 1,
    ProtectedEndpointMapping = 3,
}

impl StopReasonV1 for MappingLeaseStopReason {
    const DOMAIN: StopDomain = StopDomain::MappingLease;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum PagingStopReason {
    PostEffectAck = 1,
    X86PageTableMutation = 2,
}

impl StopReasonV1 for PagingStopReason {
    const DOMAIN: StopDomain = StopDomain::Paging;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum CapStopReason {
    ResGroupExitTerminal = 2,
    ResOwnerReadPin = 3,
    ResDependencyPin = 4,
    ResContiguousGroupDependencyPin = 5,
    ResClaimPublication = 6,
    TablePublication = 7,
    TableTransfer = 8,
    TableTerminal = 9,
}

impl StopReasonV1 for CapStopReason {
    const DOMAIN: StopDomain = StopDomain::Cap;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum IommuStopReason {
    DmaRegistration = 1,
    RouteLedgerCommit = 2,
}

impl StopReasonV1 for IommuStopReason {
    const DOMAIN: StopDomain = StopDomain::Iommu;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum EventStopReason {
    TxCreation = 1,
    TxTerminal = 2,
    X86IrqBindingTerminal = 3,
}

impl StopReasonV1 for EventStopReason {
    const DOMAIN: StopDomain = StopDomain::Event;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum LogStopReason {
    SinkCapabilityPublication = 1,
    Terminal = 2,
}

impl StopReasonV1 for LogStopReason {
    const DOMAIN: StopDomain = StopDomain::Log;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum NamespaceStopReason {
    Generation = 1,
}

impl StopReasonV1 for NamespaceStopReason {
    const DOMAIN: StopDomain = StopDomain::Namespace;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum ProtectedEndpointStopReason {
    Registry = 1,
    InitialExport = 2,
}

impl StopReasonV1 for ProtectedEndpointStopReason {
    const DOMAIN: StopDomain = StopDomain::ProtectedEndpoint;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum ContextStopReason {
    Terminal = 1,
    ScopedTtbr0Transition = 2,
    DirectDispatch = 3,
    BootInitialDispatch = 4,
}

impl StopReasonV1 for ContextStopReason {
    const DOMAIN: StopDomain = StopDomain::Context;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum IrqStopReason {
    TimerDispatch = 1,
    Lifecycle = 2,
}

impl StopReasonV1 for IrqStopReason {
    const DOMAIN: StopDomain = StopDomain::Irq;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum SyscallStopReason {
    DmaRegisterOutput = 1,
    X86IrqRing2Mapping = 2,
    NativeExitWithoutDispatch = 3,
    UserAbortWithoutResume = 4,
    X86ExitHandoff = 5,
    X86ResumeParent = 6,
}

impl StopReasonV1 for SyscallStopReason {
    const DOMAIN: StopDomain = StopDomain::Syscall;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum LockStopReason {
    WaitBound = 1,
}

impl StopReasonV1 for LockStopReason {
    const DOMAIN: StopDomain = StopDomain::Lock;
    fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum PlatformStopReason {
    X86TopologyLifecycle = 1,
    X86CurrentExecution = 2,
    X86PciBarProbeRestore = 3,
    X86ResumeContextReaders = 4,
    X86BadUserReturn = 5,
    X86PageFaultResumeTarget = 6,
    X86PageFaultWithoutResume = 7,
}

impl StopReasonV1 for PlatformStopReason {
    const DOMAIN: StopDomain = StopDomain::Platform;
    fn code(self) -> u32 {
        self as u32
    }
}
