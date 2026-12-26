//! KLog2 binary evidence stream ABI.
//!
//! This module is deliberately `no_std` and contains only stable numeric
//! identifiers plus fixed-layout POD records shared by Kernel, libOS, and
//! host-side tooling.

use crate::proof::{Correlation128, Digest256, TraceId128};

mod display_image;
mod reader_stream;
mod storage_reader;
pub use display_image::KlogDisplayImageV1;
pub use reader_stream::KlogReaderStreamV1;
pub use storage_reader::KlogStorageReaderObservedV1;

pub const KLOG2_MAGIC: [u8; 4] = *b"KLG2";
pub const KLOG2_INDEX_MAGIC: [u8; 4] = *b"KIX2";
pub const KLOG2_VERSION: u16 = 1;
pub const KLOG2_EVENT_HEADER_VERSION_V2: u16 = 2;
pub const KLOG2_CHUNK_FLAG_EVENT_HEADER_V2: u16 = 1 << 0;
pub const KLOG2_INDEX_VERSION: u16 = 1;
pub const KLOG2_ENDIAN_LITTLE: u8 = 1;
pub const KLOG2_POINTER_WIDTH_64: u8 = 8;
pub const KLOG2_DEFAULT_CHUNK_SIZE: u32 = 64 * 1024;
pub const KLOG2_ARTIFACT_STREAM_RING_MAGIC: u32 = u32::from_le_bytes(*b"KAS1");
pub const KLOG2_ARTIFACT_STREAM_RING_VERSION_V1: u32 = 1;
pub const ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1: u16 = 1 << 0;
pub const ARTIFACT_STREAM_DESCRIPTOR_FLAGS_V1: u16 =
    ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1;
pub const ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1: [u8; 8] = *b"KACPv1\0\0";
pub const ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1: u16 = 1;
pub const ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1: usize = 4096;
pub const ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1: usize = 8;
pub const ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1: u16 = 64;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1: u16 = 448;
pub const ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1: u16 = 576;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETE: u32 = 1 << 0;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED: u32 = 1 << 1;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_BACKPRESSURE: u32 = 1 << 2;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_DEFERRED: u32 = 1 << 3;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_COMPLETION_ALLOWED: u32 = 1 << 4;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_SLOT_IDENTITIES_PENDING: u32 = 1 << 5;
pub const ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_FORCE_FREEZE_PENDING: u32 = 1 << 6;
pub const ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED: u32 = 1 << 0;

pub const KLOG2_SCHEMA_ID_V1: u32 = 1;
pub const KLOG2_EVENT_ID_MASK: u32 = 0x00ff_ffff;
pub const KLOG2_SCHEMA_SHIFT: u32 = 24;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KlogChunkKind {
    Event = 1,
    SchemaDictionary = 2,
    StringDictionary = 3,
    EntityDictionary = 4,
    Index = 5,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KlogIndexKind {
    Entity = 1,
    Correlation = 2,
    Gate = 3,
    Blocker = 4,
    Timeline = 5,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KlogProducerKind {
    Kernel = 1,
    DisplayOS = 2,
    NetworkOS = 3,
    DiagnosticsOS = 4,
    OrchestratorOS = 5,
    App = 6,
    HostCollector = 7,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventClass {
    Proof = 1,
    Diagnostic = 2,
    Perf = 3,
    Emergency = 4,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverflowPolicy {
    LosslessOrInvalidate = 1,
    LossyWithCounter = 2,
    SampledDrop = 3,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorId {
    Kernel = 1,
    DisplayOS = 2,
    NetworkOS = 3,
    DiagnosticsOS = 4,
    OrchestratorOS = 5,
    TraceOS = 6,
    HostCollector = 7,
    AppBase = 0x0001_0000,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateVerdictCode {
    Pass = 1,
    Fail = 2,
    Invalid = 3,
    Skipped = 4,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofAuthority {
    Unknown = 0,
    DisplayObserved = 1,
    OrchestratorObserved = 2,
    DiagnosticsObserved = 3,
    NetworkObserved = 4,
    KernelPrimitive = 5,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonCode {
    None = 0,
    PresentableSurfaceConfigureSentNoAck = 0x0005_1001,
    PresentableSurfaceAckSeenNoCommit = 0x0005_1002,
    PresentableSurfaceCommitAfterAckNoPresentableSurfaceReady = 0x0005_1003,
    PresentableSurfaceInvalidTraceIncomplete = 0x0005_10ff,
    PresentableSurfaceDerivedStateAheadOfEventLog = 0x0005_1101,
    PresentableSurfaceLegacyBootstrapFallbackUsed = 0x0005_1102,
    // Deprecated compatibility-only aliases retained for old B7/WindowReady traces.
    // Strict presentable-surface acceptance must use the PresentableSurface* reason codes above.
    B7ConfigureSentNoAck = 0x0007_0001,
    B7AckSeenNoCommit = 0x0007_0002,
    B7CommitSeenNoMap = 0x0007_0003,
    B7WindowNoFrame = 0x0007_0004,
    B7StaleSessionLingering = 0x0007_0005,
    DisplayInputFocusRouteMissing = 0x0009_0001,
    TraceLossProofCritical = 0x00ff_0001,
    SchemaMismatch = 0x00ff_0002,
    PayloadSizeMismatch = 0x00ff_0003,
    SequenceGap = 0x00ff_0004,
    ChunkRotationLoss = 0x00ff_0005,
    GuestCommandSpawnRejected = 0x000b_1001,
    GuestCommandSpawnTimedOut = 0x000b_1002,
    GuestCommandOutputLoss = 0x000b_1003,
    GuestCommandExitFailure = 0x000b_1004,
    GuestCommandSequenceInvalid = 0x000b_1005,
    GuestCommandProofContextInvalid = 0x000b_1006,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KlogEventId {
    BootStage = 0x0000_0001,
    CapabilityGrant = 0x0001_0001,
    CapabilityReject = 0x0001_0002,
    SpawnPlanCreated = 0x0002_0001,
    ProcessCreated = 0x0002_0002,
    ProcessImageBrokerRequest = 0x0002_0003,
    InitialImageAdmissionReady = 0x0002_0004,
    InitialImageAdmissionInvalidated = 0x0002_0005,
    AppLifecycle = 0x0003_0001,
    DisplaySessionCreated = 0x0004_0001,
    SurfaceCreated = 0x0004_0002,
    WindowRoleAssigned = 0x0004_0003,
    ConfigureSent = 0x0004_0004,
    AckConfigureSeen = 0x0004_0005,
    CommitAfterAckSeen = 0x0004_0006,
    // Deprecated compatibility-only terminal. Strict presentable-surface acceptance requires
    // PresentableSurfaceReady and must not treat WindowReady as a terminal edge.
    WindowReady = 0x0004_0007,
    FirstFrameReady = 0x0004_0008,
    FocusRouteChanged = 0x0004_0009,
    InputEventRouted = 0x0004_000a,
    InputDeviceReady = 0x0004_000b,
    ShellReady = 0x0004_000c,
    PresentableSurfaceReady = 0x0004_000d,
    DisplayFrameDigest = 0x0004_000e,
    DawnBackdropDrawn = 0x0004_000f,
    DawnFrameTiming = 0x0004_0010,
    DawnCompositeFrame = 0x0004_0011,
    DawnAnimationTiming = 0x0004_0012,
    DawnRendererSelected = 0x0004_0013,
    DawnGpuFrame = 0x0004_0014,
    DawnPixelComparison = 0x0004_0015,
    DawnWindowComparison = 0x0004_0016,
    DawnDesktopComparison = 0x0004_0017,
    DawnCellsComparison = 0x0004_0018,
    DawnInkComparison = 0x0004_0019,
    DawnPreparedFrame = 0x0004_001a,
    DawnFrameSubmission = 0x0004_001b,
    DawnSurfaceScanout = 0x0004_001c,
    DawnSharedPageScanout = 0x0004_001d,
    /// The guest owner-file transfer ended. The payload contains no file bytes or digest.
    DawnOwnerFileOutcome = 0x0004_001e,
    WaylandGlobalAdvertised = 0x0005_0001,
    WaylandRegistryBind = 0x0005_0002,
    XdgBound = 0x0005_0003,
    GetXdgSurface = 0x0005_0004,
    GetToplevel = 0x0005_0005,
    WaylandLadder = 0x0005_0006,
    WaylandBlocker = 0x0005_0007,
    XdgGlobalFlushed = 0x0005_0008,
    ClientReadAfterXdgGlobal = 0x0005_0009,
    XdgRegistryBindIntentObserved = 0x0005_000a,
    KernelWriteAfterXdgBindIntent = 0x0005_000b,
    WaylandRuntimeObserved = 0x0005_000c,
    WaylandClientAttached = 0x0005_000d,
    WaylandRegistrySeen = 0x0005_000e,
    WlCompositorAdvertised = 0x0005_000f,
    WlCompositorBound = 0x0005_0010,
    WlSurfaceCreated = 0x0005_0011,
    XdgWmBaseAdvertised = 0x0005_0012,
    XdgGlobalQueued = 0x0005_0013,
    GetXdgSurfaceIntentObserved = 0x0005_0014,
    KernelWriteGetXdgSurface = 0x0005_0015,
    XdgSurfaceCreated = 0x0005_0016,
    GetToplevelIntentObserved = 0x0005_0017,
    KernelWriteGetToplevel = 0x0005_0018,
    XdgToplevelCreated = 0x0005_0019,
    ConfigureReadObserved = 0x0005_001a,
    ConfigureDispatchObserved = 0x0005_001b,
    AckConfigureIntentObserved = 0x0005_001c,
    AckConfigureOutboundQueued = 0x0005_001d,
    AckConfigureFlushIntent = 0x0005_001e,
    KernelWriteAckConfigure = 0x0005_001f,
    ServerDecodedAckConfigure = 0x0005_0020,
    NetworkTransportAuthority = 0x0007_0001,
    LaneFailedClosed = 0x0007_0002,
    NetworkTransportLossObserved = 0x0007_0003,
    NetworkSocketRxQueueOverflow = 0x0007_0004,
    NetworkSocketDatagramDropped = 0x0007_0005,
    NetworkSocketBackpressureEntered = 0x0007_0006,
    NetworkSocketBackpressureExited = 0x0007_0007,
    NetworkSocketReceipt = 0x0007_0008,
    NetworkBackpressureReport = 0x0007_0009,
    NetworkWaitsetReadiness = 0x0007_000a,
    NetworkReplayCursor = 0x0007_000b,
    NetworkSocketRequestConsumed = 0x0007_0010,
    NetworkStreamReadBatch = 0x0007_0011,
    NetworkStreamFlowCounters = 0x0007_0012,
    GateVerdict = 0x0008_0001,
    TraceLoss = 0x0008_0002,
    TraceEpisodeStarted = 0x0008_0003,
    TraceEpisodeEnded = 0x0008_0004,
    RingSnapshotBoundary = 0x0008_0005,
    ProducerHeartbeat = 0x0008_0006,
    SchemaDictionaryPublished = 0x0008_0007,
    EntityDictionaryPublished = 0x0008_0008,
    GateEvaluationStarted = 0x0008_0009,
    GateEvaluationFinished = 0x0008_000a,
    GateCandidateObserved = 0x0008_000b,
    GateEdgeMissing = 0x0008_000c,
    GateInvalidated = 0x0008_000d,
    ReplaySegmentStarted = 0x0008_000e,
    ReplaySegmentDiverged = 0x0008_000f,
    ProbeDecisionIssued = 0x0008_0010,
    PatchHypothesisIssued = 0x0008_0011,
    ArtifactStreamOpened = 0x0008_0012,
    ArtifactStreamDescriptorVerified = 0x0008_0013,
    ArtifactChunkPublished = 0x0008_0014,
    ArtifactChunkAcked = 0x0008_0015,
    ArtifactAckRejected = 0x0008_0016,
    ArtifactStreamCompleted = 0x0008_0017,
    ArtifactStreamInvalidated = 0x0008_0018,
    FdRegistered = 0x0009_0001,
    FdReadinessChanged = 0x0009_0002,
    PpollWaitRegistered = 0x0009_0003,
    PpollWaitResumed = 0x0009_0004,
    EventFdWrite = 0x0009_0005,
    EventFdWake = 0x0009_0006,
    FdIdentityMismatch = 0x0009_0007,
    WaylandFdPolloutReady = 0x0009_0008,
    WaylandFdOmittedFromPpoll = 0x0009_0009,
    KernelReventsMissingForRequestedPollout = 0x0009_000a,
    SchedulerTickSample = 0x000a_0001,
    SchedulerHandoff = 0x000a_0002,
    WaitsetSnapshot = 0x000a_0003,
    WriterCandidateSelected = 0x000a_0004,
    WriterCandidateStarved = 0x000a_0005,
    WriterCandidateBlockedOnFutex = 0x000a_0006,
    /// Diagnostic KlogAppEffectEdge for one libOS registered pid0 wait as
    /// handed to the runtime: line_seq=wait seq, effect_code=requested waitset
    /// bits (bits 0..=30, CANCEL folded into bit 31), status_code=0,
    /// target_entity_id=probe marker (0 normal, 1 cancel probe, 2 re-register
    /// probe), flags=0; aux=requested u64.
    RegisteredWaitArmed = 0x000a_0007,
    /// Diagnostic KlogAppEffectEdge for the return of that exact wait:
    /// line_seq=wait seq, effect_code=requested bits, status_code=errno (0 ok),
    /// target_entity_id=elapsed ms, flags=completion bits (same folding; CANCEL
    /// means the runtime resumed a cancelled wait without parking); aux=u64.
    RegisteredWaitResumed = 0x000a_0008,
    /// Diagnostic KlogAppEffectEdge for the bounded idle window DisplayOS
    /// observes before completing its artifact stream: line_seq=window ms,
    /// effect_code=registered resumes, status_code=event-bit resumes,
    /// target_entity_id=TIMER0-only resumes, flags=nohang boundaries;
    /// entity_id=hinted cooperate waits, correlation=wait-boundary crossings
    /// per second, aux=scheduler ticks in the window.
    IdleWindowObserved = 0x000a_0009,
    /// Diagnostic KlogAppEffectEdge per core service in the same window:
    /// line_seq=window ms, effect_code=pid, status_code=1 when absent,
    /// target_entity_id=total_ticks delta, flags=0; aux=scheduler ticks.
    IdleWindowServiceTicks = 0x000a_000a,
    /// Diagnostic KlogAppEffectEdge for DisplayOS's own work in the same
    /// window: line_seq=window ms, effect_code=ms spent inside registered
    /// waits, status_code=presents, target_entity_id=draw calls,
    /// flags=shell state bits at the end (1 dirty, 2 render pending,
    /// 4 Wayland listener ready, 8 Wayland runtime or clients, 16 SURF v2);
    /// entity_id=waits that carried a task deadline, correlation=sum of
    /// those deadlines in ms, aux=scheduler ticks.
    IdleWindowShellWork = 0x000a_000b,
    /// Diagnostic KlogAppEffectEdge per DisplayOS call site seen in the same
    /// window: line_seq=window ms, effect_code=kind (1 draw_all, 2 render
    /// request, 3 dirty tag, 4 untagged dirty, 5 timer arm),
    /// status_code=calls, target_entity_id=FNV-1a 32 of the reason / tag or
    /// of the caller's file base name, flags=caller line; entity_id=slot,
    /// correlation=calls without a slot, aux=scheduler ticks.
    IdleWindowSite = 0x000a_000c,
    ShellCommandParsed = 0x000b_0001,
    AppEffectObserved = 0x000b_0002,
    GuestCommandPlanned = 0x000b_0003,
    GuestCommandSpawned = 0x000b_0004,
    GuestCommandOutputChunk = 0x000b_0005,
    GuestCommandCompleted = 0x000b_0006,
    GuestCommandInvalidated = 0x000b_0007,
    GuestCommandAgentWorkspaceProvenance = 0x000b_0008,
    GuestCodexTaskLifecycle = 0x000b_0009,
    GuestCodexAuthProjectionLifecycle = 0x000b_000a,
    GuestCommandLinuxCompatProvenance = 0x000b_000b,
    HelloWorldProcessObserved = 0x000b_0010,
    /// Diagnostic KlogAppEffectEdge: line_seq=request seq, effect_code=1
    /// invalidated, status_code=spawn status (u32::MAX if absent),
    /// target_entity_id=known child, flags=spawn reason; V2 correlation=trace.
    HelloWorldProcessInvalidated = 0x000b_0011,
    HelloHotloadMailboxReady = 0x000b_0012,
    HelloHotloadCapsuleCopied = 0x000b_0013,
    HelloHotloadPhaseObserved = 0x000b_0014,
    HelloHotloadInvalidated = 0x000b_0015,
    HelloHotloadDiagnosticsReceipt = 0x000b_0016,
    /// Diagnostic endpoint_mmio::ProcessObservationV1; no activation proof.
    EndpointMmioCpuReadObserved = 0x000b_0017,
    EndpointMmioUnprojectObserved = 0x000b_0018,
    EndpointMmioCycleInvalidated = 0x000b_0019,
    /// Diagnostic GPF1/320-byte CPU-close record; never DMA/retirement proof.
    GpuProbeCpuClosedObserved = 0x000b_001a,
    /// Diagnostic KlogAppEffectEdge invalidation; lossless-or-invalidate.
    GpuProbeCycleInvalidated = 0x000b_001b,
    GpuPrepareProgressObserved = 0x000b_001c,
    /// Read-only actual Kernel proc-stats sample. Diagnostic, never GPU proof.
    GpuProbeParentStateObserved = 0x000b_001d,
    /// Diagnostic actual ARMED observation; no normal DMA/rendering proof.
    GpuProbeArmedObserved = 0x000b_001e,
    GpuMappedCommandCompleted = 0x000b_001f,
    GpuScanoutCompleted = 0x000b_0020,
    GpuFaultObserved = 0x000b_0021,
    GpuIsolationClosed = 0x000b_0022,
    GpuFaultDiagnosticFailure = 0x000b_0023,
    /// DisplayOS shell line-editor transition (`KlogShellLineEditorV1`).
    /// Hashes and lengths come from the shell's own line buffer at the edit
    /// boundary; Enter-select never implies a `ShellCommandParsed` dispatch.
    ShellLineEditorObserved = 0x000b_0024,
    /// DisplayOS shell pointer state on the edit line (`KlogShellPointerV1`):
    /// pointer position and buttons, the edit row's pixel geometry and the
    /// line selection the pointer made. Emitted only when the pointer moved or
    /// a button changed.
    ShellPointerObserved = 0x000b_0025,
    /// S1a diagnostic prefix of an invalidated stdout sink. Never a terminal.
    SelfHostFailedOutputPrefix = 0x000b_0026,
    /// DisplayOS consumed a named-file completion from StorageOS.
    StorageFileCompleted = 0x000b_0029,
    /// Bytes from the stdout of the observed self-build process, in order.
    SelfHostServiceOutput = 0x000b_002a,
    /// DisplayOS consumed a v2 DiagnosticsOS process-statistics frame in a service trial.
    SelfHostServiceTelemetry = 0x000b_002b,
    /// DisplayOS consumed a volatile reader reply. No file or durability effect.
    StorageReaderObserved = 0x000b_002c,
    /// DisplayOS consumed a fixed loopback trial frame from the bound job.
    ReaderStreamObserved = 0x000b_002d,
    NetworkImageObserved = 0x000b_002e,
    NetworkImageFailed = 0x000b_002f,
    /// A telemetry request spanned two measured executors on the same ring.
    DiagnosticsImageObserved = 0x000b_0030,
    /// Output of the fixed in-guest compiler, with the preceding measurement.
    ReaderLabObserved = 0x000b_0031,
    /// A fixed unfinished editor entry seen at a DisplayOS image boundary.
    DisplayImageObserved = 0x000b_0032,
    /// The tracked lifecycle read straddling a supervisor handoff.
    SupervisorImageObserved = 0x000b_0033,
    /// One read from an unlinked file spanning LinuxCompat rounds.
    CompatImageObserved = 0x000b_0034,
    /// A file command was refused before submission or rejected by StorageOS.
    StorageFileRejected = 0x000b_0027,
    /// DisplayOS observed the Root GET_DISPLAY_INFO completion through its
    /// read-only evidence grant. The entity is the OrchestratorOS subject.
    RootGraphicsDisplayInfoObserved = 0x000b_0028,
    MappingLeaseBound = 0x000c_0001,
    MappingLeaseInvalidated = 0x000c_0002,
}

/// Observed Root GET_DISPLAY_INFO completion. Only the fixed wire encoding is
/// shared. The Root, relay and Display verify their own grant and run identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogRootGraphicsDisplayInfoV1 {
    pub generation: u64,
    pub identity: Digest256,
    pub nonce: u64,
    pub backend_incarnation: u64,
    pub endpoint: u32,
    pub endpoint_resource: u32,
    pub endpoint_generation: u64,
    pub mapping_generation: u64,
    pub address_incarnation: u64,
    pub enabled_scanouts: u32,
    pub response_digest: Digest256,
    pub activation_commit_digest: Digest256,
}

impl KlogRootGraphicsDisplayInfoV1 {
    /// Fixed-width little-endian V1 payload, including reserved bytes.
    pub const WIRE_BYTES: usize = 176;
    const MAGIC: u64 = u64::from_le_bytes(*b"KGRGPU01");

    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut b = [0u8; Self::WIRE_BYTES];
        b[0..8].copy_from_slice(&Self::MAGIC.to_le_bytes());
        b[8..16].copy_from_slice(&self.generation.to_le_bytes());
        b[16..48].copy_from_slice(&self.identity.0);
        b[48..56].copy_from_slice(&self.nonce.to_le_bytes());
        b[56..64].copy_from_slice(&self.backend_incarnation.to_le_bytes());
        b[64..68].copy_from_slice(&self.endpoint.to_le_bytes());
        b[68..72].copy_from_slice(&self.endpoint_resource.to_le_bytes());
        b[72..80].copy_from_slice(&self.endpoint_generation.to_le_bytes());
        b[80..88].copy_from_slice(&self.mapping_generation.to_le_bytes());
        b[88..96].copy_from_slice(&self.address_incarnation.to_le_bytes());
        b[96..100].copy_from_slice(&self.enabled_scanouts.to_le_bytes());
        b[104..136].copy_from_slice(&self.response_digest.0);
        b[136..168].copy_from_slice(&self.activation_commit_digest.0);
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::WIRE_BYTES {
            return None;
        }
        let u64at = |i| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let u32at = |i| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        if u64at(0) != Self::MAGIC || u32at(100) != 0 || u64at(168) != 0 {
            return None;
        }
        let r = Self {
            generation: u64at(8),
            identity: Digest256(b[16..48].try_into().ok()?),
            nonce: u64at(48),
            backend_incarnation: u64at(56),
            endpoint: u32at(64),
            endpoint_resource: u32at(68),
            endpoint_generation: u64at(72),
            mapping_generation: u64at(80),
            address_incarnation: u64at(88),
            enabled_scanouts: u32at(96),
            response_digest: Digest256(b[104..136].try_into().ok()?),
            activation_commit_digest: Digest256(b[136..168].try_into().ok()?),
        };
        (r.generation != 0
            && !r.identity.is_zero()
            && r.nonce != 0
            && r.backend_incarnation != 0
            && r.endpoint != 0
            && r.endpoint_resource != 0
            && r.endpoint_generation != 0
            && r.mapping_generation != 0
            && r.address_incarnation != 0
            && (1..=0xffff).contains(&r.enabled_scanouts)
            && !r.response_digest.is_zero()
            && !r.activation_commit_digest.is_zero())
        .then_some(r)
    }
}

/// File identity and payload are represented by digests. A save requires the
/// StorageOS durability receipt. A load carries a digest of the returned bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogStorageFileCompletedV1 {
    pub request_seq: u64,
    pub channel_generation: u64,
    pub opcode: u32,
    pub byte_len: u32,
    pub attach_receipt_digest: [u8; 32],
    pub name_digest: [u8; 32],
    pub payload_digest: [u8; 32],
    pub save_receipt_digest: [u8; 32],
}

const _: () = assert!(core::mem::size_of::<KlogStorageFileCompletedV1>() == 152);

/// A negative file observation. Zero sequence and generation are reserved for
/// failure before publication. Save observations bind the intended data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogStorageFileRejectedV1 {
    pub request_seq: u64,
    pub channel_generation: u64,
    pub opcode: u32,
    pub reason: crate::storage_channel::StorageFileRejectionV1,
    pub attach_receipt_digest: [u8; 32],
    pub name_digest: [u8; 32],
    pub payload_digest: [u8; 32],
}

impl KlogStorageFileRejectedV1 {
    pub const WIRE_BYTES: usize = 120;

    pub fn encode(&self) -> [u8; Self::WIRE_BYTES] {
        let mut bytes = [0; Self::WIRE_BYTES];
        bytes[..8].copy_from_slice(&self.request_seq.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.channel_generation.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.opcode.to_le_bytes());
        bytes[20..24].copy_from_slice(&(self.reason as u32).to_le_bytes());
        bytes[24..56].copy_from_slice(&self.attach_receipt_digest);
        bytes[56..88].copy_from_slice(&self.name_digest);
        bytes[88..120].copy_from_slice(&self.payload_digest);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        use crate::storage_channel::{STORAGE_CHANNEL_OP_FILE_SAVE_V1, StorageFileRejectionV1};
        let bytes: &[u8; Self::WIRE_BYTES] = bytes.try_into().ok()?;
        let value = Self {
            request_seq: u64::from_le_bytes(bytes[..8].try_into().ok()?),
            channel_generation: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            opcode: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
            reason: StorageFileRejectionV1::from_code(u32::from_le_bytes(
                bytes[20..24].try_into().ok()?,
            ))?,
            attach_receipt_digest: bytes[24..56].try_into().ok()?,
            name_digest: bytes[56..88].try_into().ok()?,
            payload_digest: bytes[88..120].try_into().ok()?,
        };
        let channel_matches = if value.reason.before_submit() {
            value.request_seq == 0
                && value.channel_generation == 0
                && value.attach_receipt_digest == [0; 32]
        } else {
            value.request_seq != 0
                && value.request_seq != u64::MAX
                && value.channel_generation != 0
                && value.attach_receipt_digest != [0; 32]
        };
        (channel_matches
            && value.reason.matches_opcode(value.opcode)
            && value.name_digest != [0; 32]
            && (matches!(
                value.opcode,
                STORAGE_CHANNEL_OP_FILE_SAVE_V1 | crate::storage::build_volume::COPY
            ) == (value.payload_digest != [0; 32])))
            .then_some(value)
    }
}

#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogEventHeader {
    /// schema_id: upper 8 bits, event_id: lower 24 bits.
    pub schema_event: u32,
    /// source / level / flags.
    pub meta: u32,
    /// KLog2 v1 writer order sequence within the producer stream.
    ///
    /// Despite the historical field name, this is not wall-clock time. Host
    /// collectors must treat it as an event sequence/order key; clock or
    /// latency data belongs in a separate payload field.
    pub timestamp_delta: u64,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: u64,
    pub payload_len: u16,
    pub payload_version: u8,
    pub event_class: u8,
    /// Small auxiliary value: reason_code, gate_code, serial, or flags.
    pub aux: u64,
}

#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogEventHeaderV2 {
    /// schema_id: upper 8 bits, event_id: lower 24 bits.
    pub schema_event: u32,
    /// source / level / flags.
    pub meta: u32,
    /// Producer-local event sequence. This is the proof order key.
    pub event_seq: u64,
    /// Optional monotonic counter delta for performance analysis only.
    pub monotonic_counter_delta: u64,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: Correlation128,
    pub payload_len: u16,
    pub payload_version: u8,
    pub event_class: u8,
    /// Small auxiliary value: reason_code, gate_code, serial, or flags.
    pub aux: u64,
}

impl KlogEventHeaderV2 {
    pub fn correlation_id_u128(self) -> u128 {
        self.correlation_id.as_u128()
    }
}

#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogTinyEvent {
    pub event_id: u16,
    pub source: u8,
    pub flags: u8,
    pub timestamp_delta: u32,
    pub a: u32,
    pub b: u32,
}

#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub struct KlogChunkHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub chunk_kind: u16,
    pub chunk_seq: u64,
    pub producer_id: u32,
    pub producer_kind: u16,
    pub flags: u16,
    pub base_counter: u64,
    pub write_offset: u32,
    pub committed_offset: u32,
    pub event_count: u32,
    pub dropped_count: u32,
    pub reserved: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogFileHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub endian: u8,
    pub pointer_width: u8,
    pub schema_hash: [u8; 16],
    pub boot_id: u64,
    pub episode_id: u64,
    pub started_counter: u64,
    pub counter_frequency: u64,
    pub chunk_count: u64,
    pub index_offset: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogIndexHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub index_kind: u16,
    pub record_size: u16,
    pub flags: u16,
    pub record_count: u32,
    pub trace_event_count: u32,
    pub reserved: [u8; 12],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogIndexEventRef {
    pub key: u64,
    pub event_id: u32,
    pub actor_id: u32,
    pub entity_id: u32,
    pub flags: u32,
    pub correlation_id: u64,
    pub timestamp_delta: u64,
    pub file_id: u32,
    pub reserved: u32,
    pub offset: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogEntityRecord {
    pub entity_id: u32,
    pub entity_kind: u16,
    pub flags: u16,
    pub parent_entity_id: u32,
    pub name_string_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogGateRecord {
    pub gate_id: u32,
    pub name_string_id: u32,
    pub required_edge_start: u32,
    pub required_edge_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogWaylandWindowReady {
    pub session_id: u32,
    pub client_id: u32,
    pub surface_id: u32,
    pub xdg_surface_id: u32,
    pub xdg_toplevel_id: u32,
    pub configure_serial: u32,
    pub proof_authority: u16,
    pub role: u16,
    pub lifecycle_level: u16,
    pub reserved: u16,
}

pub type KlogWaylandPresentableSurfaceReady = KlogWaylandWindowReady;

/// Bounded VirGL backdrop consumed by the Dawn base renderer. All fields are
/// initialized and the texture has been read back and its resources retired.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KlogDawnBackdropDrawnV2 {
    pub generation: u64,
    pub blit_fence: u64,
    pub readback_fence: u64,
    pub texture_width: u32,
    pub texture_height: u32,
    pub surface_width: u32,
    pub surface_height: u32,
    pub texture_sha256: [u8; 32],
    pub margin_rgb_sha256: [u8; 32],
}
const _: [(); 104] = [(); core::mem::size_of::<KlogDawnBackdropDrawnV2>()];

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KlogDawnCompositeFrameV1 {
    pub generation: u64,
    pub ordinal: u64,
    pub background_draw: u64,
    pub ui_draw: u64,
    pub readback: u64,
    pub flush: u64,
    pub margin_rgb_sha256: [u8; 32],
    pub output_rgb_sha256: [u8; 32],
}

include!("klog2/dawn_animation.rs");

/// Guest counter observations for one successful compositor present submission.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KlogDawnFrameTimingV1 {
    pub ordinal: u64,
    pub service_entry: u64,
    pub draw_start: u64,
    pub present_return: u64,
    pub counter_hz: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogDisplayFrameDigestV1 {
    pub run_id: u64,
    pub frame_id: u64,
    pub surface_id: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub damage_rect_count: u32,
    pub damage_bytes: u64,
    pub present_count: u64,
    pub source: u32,
    pub flags: u32,
    pub frame_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogNetworkTransportAuthority {
    pub service_id: u32,
    pub namespace_id: u32,
    pub request_ring_state: u16,
    pub response_ring_state: u16,
    pub response_doorbell_state: u16,
    pub lane_state: u16,
    pub last_response_seq: u32,
    pub last_signal_seq: u32,
    pub failed_closed_reason: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactStreamDescriptorV1 {
    pub schema_version: u16,
    pub flags: u16,
    pub stream_id: TraceId128,
    pub producer_id: u32,
    pub producer_kind: u16,
    pub chunk_size: u32,
    pub ring_base_res_id: u32,
    pub ring_len: u32,
    pub doorbell_res_id: u32,
    pub ack_doorbell_res_id: u32,
    pub chunk_seq_start: u64,
    pub max_inflight_chunks: u16,
    pub max_fragment_bytes: u16,
    pub xchan2_lane: u16,
    pub xchan2_reserved: u16,
    pub xchan2_ring_magic: u32,
    pub xchan2_ring_version: u32,
    pub descriptor_digest: Digest256,
}

/// Fixed 64-byte header for the host-readable ArtifactStream control page.
/// `publication_seq` is the sole seqlock word: odd means mutation in progress,
/// even means a coherent static/dynamic/slot snapshot.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactStreamControlPageHeaderV1 {
    pub magic: [u8; 8],
    pub version: u16,
    pub header_len: u16,
    pub page_len: u32,
    pub publication_seq: u64,
    pub static_offset: u16,
    pub static_len: u16,
    pub dynamic_offset: u16,
    pub dynamic_len: u16,
    pub slots_offset: u16,
    pub slot_len: u16,
    pub slot_count: u16,
    pub reserved0: u16,
    pub generation: u64,
    pub reserved: [u8; 16],
}

/// Immutable stream authority and physical resource binding for one control
/// producer generation. This contains mechanism facts only; it grants no access.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactStreamControlPageStaticV1 {
    pub descriptor_schema_version: u16,
    pub descriptor_flags: u16,
    pub producer_kind: u16,
    pub xchan2_lane: u16,
    pub producer_id: u32,
    pub ring_base_res_id: u32,
    pub stream_id: TraceId128,
    pub chunk_seq_start: u64,
    pub chunk_size: u32,
    pub ring_len: u32,
    pub doorbell_res_id: u32,
    pub ack_doorbell_res_id: u32,
    pub max_inflight_chunks: u16,
    pub max_fragment_bytes: u16,
    pub xchan2_ring_magic: u32,
    pub xchan2_ring_version: u32,
    pub reserved0: u32,
    pub descriptor_digest: Digest256,
    pub stream_endpoint_descriptor_hash: Digest256,
    pub ack_endpoint_descriptor_hash: Digest256,
    pub stream_ring_base_pa: u64,
    pub stream_ring_len: u32,
    pub stream_ring_page_count: u16,
    pub reserved1: u16,
    pub record_ring_base_pa: u64,
    pub record_ring_len: u32,
    pub reserved2: u32,
    pub ack_ring_base_pa: u64,
    pub ack_ring_len: u32,
    pub lease_id: u64,
    pub address_space_incarnation: u64,
    /// Nonzero Kernel-issued epoch for the pinned static mappings.
    pub mapping_epoch: u64,
    pub mapping_receipt_digest: Digest256,
    pub mapping_spans_digest: Digest256,
    pub control_page_self_pa: u64,
    pub control_page_len: u32,
    pub control_page_version: u16,
    pub control_page_header_len: u16,
    pub producer_generation: u64,
    pub control_page_static_offset: u16,
    pub control_page_static_len: u16,
    pub control_page_dynamic_offset: u16,
    pub control_page_dynamic_len: u16,
    pub control_page_slots_offset: u16,
    pub control_page_slot_len: u16,
    pub control_page_slot_count: u16,
    pub reserved4: u16,
    pub reserved5: u64,
    /// Canonical digest of all non-reserved fields above. The digest field
    /// itself is excluded from its preimage.
    pub static_binding_digest: Digest256,
}

impl Default for ArtifactStreamControlPageStaticV1 {
    fn default() -> Self {
        Self {
            descriptor_schema_version: 0,
            descriptor_flags: 0,
            producer_kind: 0,
            xchan2_lane: 0,
            producer_id: 0,
            ring_base_res_id: 0,
            stream_id: TraceId128::zero(),
            chunk_seq_start: 0,
            chunk_size: 0,
            ring_len: 0,
            doorbell_res_id: 0,
            ack_doorbell_res_id: 0,
            max_inflight_chunks: 0,
            max_fragment_bytes: 0,
            xchan2_ring_magic: 0,
            xchan2_ring_version: 0,
            reserved0: 0,
            descriptor_digest: Digest256::zero(),
            stream_endpoint_descriptor_hash: Digest256::zero(),
            ack_endpoint_descriptor_hash: Digest256::zero(),
            stream_ring_base_pa: 0,
            stream_ring_len: 0,
            stream_ring_page_count: 0,
            reserved1: 0,
            record_ring_base_pa: 0,
            record_ring_len: 0,
            reserved2: 0,
            ack_ring_base_pa: 0,
            ack_ring_len: 0,
            lease_id: 0,
            address_space_incarnation: 0,
            mapping_epoch: 0,
            mapping_receipt_digest: Digest256::zero(),
            mapping_spans_digest: Digest256::zero(),
            control_page_self_pa: 0,
            control_page_len: 0,
            control_page_version: 0,
            control_page_header_len: 0,
            producer_generation: 0,
            control_page_static_offset: 0,
            control_page_static_len: 0,
            control_page_dynamic_offset: 0,
            control_page_dynamic_len: 0,
            control_page_slots_offset: 0,
            control_page_slot_len: 0,
            control_page_slot_count: 0,
            reserved4: 0,
            reserved5: 0,
            static_binding_digest: Digest256::zero(),
        }
    }
}

/// Mutable counters/state copied under the header seqlock. No field is an
/// authorization or policy decision.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactStreamControlPageDynamicV1 {
    pub active_chunk_seq: u64,
    pub active_committed_offset: u32,
    pub frozen_chunk_count: u16,
    pub occupied_slot_count: u16,
    pub last_host_commit_seq: u64,
    pub record_drops: u64,
    pub record_invalid_records: u64,
    pub ack_record_drops: u64,
    pub ack_record_invalid_records: u64,
    pub accepted_ack_progress: u64,
    pub flags: u32,
    pub invalidation_reason: u32,
    pub status_generation: u64,
    pub reserved: [u8; 48],
}

impl Default for ArtifactStreamControlPageDynamicV1 {
    fn default() -> Self {
        Self {
            active_chunk_seq: 0,
            active_committed_offset: 0,
            frozen_chunk_count: 0,
            occupied_slot_count: 0,
            last_host_commit_seq: 0,
            record_drops: 0,
            record_invalid_records: 0,
            ack_record_drops: 0,
            ack_record_invalid_records: 0,
            accepted_ack_progress: 0,
            flags: 0,
            invalidation_reason: 0,
            status_generation: 0,
            reserved: [0; 48],
        }
    }
}

/// One physical frozen-ring slot identity. Array index is the physical slot
/// index used with `stream_ring_base_pa + index * chunk_size`; entries are not
/// compacted. `ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED` is the slot
/// bitmap authority, and dynamic `occupied_slot_count` equals its popcount.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactStreamControlPageSlotV1 {
    pub chunk_seq: u64,
    pub committed_offset: u32,
    pub flags: u32,
    pub event_seq_first: u64,
    pub event_seq_last: u64,
    pub payload_digest: Digest256,
}

impl ArtifactStreamControlPageSlotV1 {
    pub const ZERO: Self = Self {
        chunk_seq: 0,
        committed_offset: 0,
        flags: 0,
        event_seq_first: 0,
        event_seq_last: 0,
        payload_digest: Digest256::zero(),
    };
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactStreamControlPageV1 {
    pub header: ArtifactStreamControlPageHeaderV1,
    pub static_body: ArtifactStreamControlPageStaticV1,
    pub dynamic_body: ArtifactStreamControlPageDynamicV1,
    pub slots: [ArtifactStreamControlPageSlotV1; ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
    pub reserved: [u8; 3008],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactChunkFrameV1 {
    pub stream_id: TraceId128,
    pub producer_id: u32,
    pub chunk_seq: u64,
    pub offset: u32,
    pub len: u32,
    pub total_len: u32,
    pub flags: u32,
    pub event_seq_first: u64,
    pub event_seq_last: u64,
    pub payload_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactAckV1 {
    pub stream_id: TraceId128,
    pub producer_id: u32,
    pub chunk_seq: u64,
    pub committed_offset: u32,
    pub payload_digest: Digest256,
    pub host_commit_seq: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogNetworkSocketLossV1 {
    pub service_id: u32,
    pub sock_id: u32,
    pub local_port: u16,
    pub queue_kind: u16,
    pub queue_depth: u16,
    pub queue_capacity: u16,
    pub dropped_datagrams: u32,
    pub dropped_bytes: u32,
    pub first_drop_seq: u64,
    pub last_drop_seq: u64,
    pub reason: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGateVerdict {
    pub gate_id: u32,
    pub verdict: u16,
    pub blocker_code: u32,
    pub missing_edge_count: u16,
    pub trace_loss_count: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogTraceLoss {
    pub dropped_event_id: u32,
    pub dropped_class: u8,
    pub overflow_policy: u8,
    pub reserved: u16,
    pub dropped_count: u32,
    pub reason_code: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogRingSnapshotBoundary {
    pub old_chunk_seq: u64,
    pub new_chunk_seq: u64,
    pub old_committed_offset: u32,
    pub observed_drain_offset: u32,
    pub lost_bytes: u32,
    pub lost_event_count_estimate: u32,
    pub reason_code: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogWaylandEdge {
    pub session_id: u32,
    pub client_id: u32,
    pub surface_id: u32,
    pub object_id: u32,
    pub serial: u32,
    pub level: u16,
    pub flags: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogPresentableSurfaceProcessEdge {
    pub session_id: u32,
    pub client_id: u32,
    pub tgid: u32,
    pub tid: u32,
    pub fd: i32,
    pub reserved: u32,
    pub endpoint_hash_lo: u64,
    pub resource_id: u64,
    pub aux: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogPresentableSurfaceSchedulerDecision {
    pub session_id: u64,
    pub wayland_endpoint_id: u64,
    pub client_tag: u32,
    pub target_pid: u32,
    pub selected_tid: u32,
    pub progress_target_pid: u32,
    pub lane_state: u16,
    pub reason: u16,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogShellCommandEdge {
    pub line_seq: u64,
    pub command_hash: u64,
    pub command_len: u32,
    pub token_count: u16,
    pub source: u8,
    pub flags: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogAppEffectEdge {
    pub line_seq: u64,
    pub effect_code: u32,
    pub status_code: u32,
    pub target_entity_id: u32,
    pub flags: u32,
}

pub const SHELL_LINE_EDITOR_VERSION_V1: u8 = 1;
/// Ctrl-R reverse history search of the DisplayOS shell.
pub const SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH: u8 = 1;
/// Search entered; line/cursor are the pre-activation edit line.
pub const SHELL_LINE_EDITOR_TRANSITION_ACTIVATED: u8 = 1;
/// Query or preview changed while searching (coalesced per shell step).
pub const SHELL_LINE_EDITOR_TRANSITION_UPDATED: u8 = 2;
/// Enter selected the preview into the editable line without dispatch.
pub const SHELL_LINE_EDITOR_TRANSITION_SELECTED: u8 = 3;
/// Escape restored the pre-activation line and cursor.
pub const SHELL_LINE_EDITOR_TRANSITION_CANCELLED: u8 = 4;
/// The current query has a history match.
pub const SHELL_LINE_EDITOR_FLAG_MATCH: u8 = 1 << 0;
/// The line matched shell redaction; its hash/len/cursor are the sentinel.
pub const SHELL_LINE_EDITOR_FLAG_LINE_REDACTED: u8 = 1 << 1;
/// The DisplayOS image carries a synthetic shell input or marker feature.
pub const SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD: u8 = 1 << 2;
pub const SHELL_LINE_EDITOR_FLAGS_KNOWN: u8 = SHELL_LINE_EDITOR_FLAG_MATCH
    | SHELL_LINE_EDITOR_FLAG_LINE_REDACTED
    | SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD;
pub const SHELL_LINE_EDITOR_REDACTED_HASH: u64 = u64::MAX;

/// Fixed 64-byte proof payload of `ShellLineEditorObserved`.
/// `editor_seq` is the per-boot 1-based editor observation sequence.
/// `submit_seq` / `dispatch_seq` are the current shell Enter-submit and
/// command-dispatch counters (the latter is `ShellCommandParsed.line_seq`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogShellLineEditorV1 {
    pub editor_seq: u64,
    pub submit_seq: u64,
    pub dispatch_seq: u64,
    pub line_hash: u64,
    pub query_hash: u64,
    pub line_len: u32,
    pub cursor: u32,
    pub query_len: u32,
    pub history_len: u32,
    pub transition: u8,
    pub mode: u8,
    pub flags: u8,
    pub version: u8,
    pub reserved: u32,
}

pub const SHELL_POINTER_VERSION_V1: u8 = 1;
/// The pointer moved with no button change.
pub const SHELL_POINTER_TRANSITION_MOVED: u8 = 1;
/// The primary button went down.
pub const SHELL_POINTER_TRANSITION_PRESSED: u8 = 2;
/// The pointer moved while the primary button stayed down.
pub const SHELL_POINTER_TRANSITION_DRAGGED: u8 = 3;
/// The primary button went up.
pub const SHELL_POINTER_TRANSITION_RELEASED: u8 = 4;
/// The pointer is on the edit row (`row_x`/`row_y` describe it).
pub const SHELL_POINTER_FLAG_ON_EDIT_ROW: u8 = 1 << 0;
/// A line selection exists (`selection_lo..selection_hi`).
pub const SHELL_POINTER_FLAG_SELECTION: u8 = 1 << 1;
/// This release copied the selection to the clipboard.
pub const SHELL_POINTER_FLAG_COPIED: u8 = 1 << 2;
/// The line matched shell redaction; line and selection are the sentinel.
pub const SHELL_POINTER_FLAG_LINE_REDACTED: u8 = 1 << 3;
/// The DisplayOS image carries a synthetic shell input or marker feature.
pub const SHELL_POINTER_FLAG_SYNTHETIC_BUILD: u8 = 1 << 4;
pub const SHELL_POINTER_FLAGS_KNOWN: u8 = SHELL_POINTER_FLAG_ON_EDIT_ROW
    | SHELL_POINTER_FLAG_SELECTION
    | SHELL_POINTER_FLAG_COPIED
    | SHELL_POINTER_FLAG_LINE_REDACTED
    | SHELL_POINTER_FLAG_SYNTHETIC_BUILD;
/// `row_x`/`row_y` when the shell has no edit row on screen.
pub const SHELL_POINTER_NO_ROW: u32 = u32::MAX;

/// Fixed 64-byte proof payload of `ShellPointerObserved`. Pixel values are
/// framebuffer coordinates. `row_x` is the left edge of the first line cell
/// (after the prompt), `row_y` the top of the edit row; one line scalar is one
/// `cell_w` x `cell_h` cell. Hashes are FNV-1a over each scalar's u32 LE, as in
/// `ShellCommandParsed`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogShellPointerV1 {
    pub pointer_seq: u64,
    pub line_hash: u64,
    pub selection_hash: u64,
    pub pointer_x: u32,
    pub pointer_y: u32,
    pub row_x: u32,
    pub row_y: u32,
    pub cell_w: u16,
    pub cell_h: u16,
    pub line_len: u16,
    pub cursor: u16,
    pub selection_lo: u16,
    pub selection_hi: u16,
    pub buttons: u8,
    pub transition: u8,
    pub flags: u8,
    pub version: u8,
    pub reserved: u64,
}

pub const GUEST_COMMAND_KIND_VERSION: u16 = 1;
pub const GUEST_COMMAND_KIND_BACKEND_EXEC: u16 = 2;
pub const GUEST_COMMAND_OUTPUT_CHUNK_BYTES: usize = 256;

pub const GUEST_COMMAND_FLAG_OFFICIAL_IMAGE: u32 = 1 << 0;
pub const GUEST_COMMAND_FLAG_WORKSPACE_BOUND: u32 = 1 << 1;
pub const GUEST_COMMAND_FLAG_COMBINED_STDOUT_STDERR: u32 = 1 << 2;
pub const GUEST_COMMAND_FLAG_VERSION_PRECEDED: u32 = 1 << 3;
pub const GUEST_COMMAND_FLAG_OUTPUT_COMPLETE: u32 = 1 << 4;
pub const GUEST_COMMAND_FLAG_OUTPUT_LOSS_FREE: u32 = 1 << 5;
/// The command's combined output route was authorized by a kernel-issued,
/// generation-bound LogSink capability rather than a numeric sink id.
pub const GUEST_COMMAND_FLAG_STRICT_STDOUT_SINK_CAPABILITY: u32 = 1 << 6;

pub const GUEST_COMMAND_BROKER_FLAG_CREATED: u32 = 1 << 0;
pub const GUEST_COMMAND_BROKER_FLAG_IMAGE_LOADED: u32 = 1 << 1;
pub const GUEST_COMMAND_BROKER_FLAG_PROCESS_IMAGE_BOUND: u32 = 1 << 2;
pub const GUEST_COMMAND_BROKER_FLAG_DOORBELL_REQUESTED: u32 = 1 << 3;
pub const GUEST_COMMAND_BROKER_FLAG_SCHEDULED: u32 = 1 << 4;
pub const GUEST_COMMAND_BROKER_FLAGS_READY: u32 = GUEST_COMMAND_BROKER_FLAG_CREATED
    | GUEST_COMMAND_BROKER_FLAG_IMAGE_LOADED
    | GUEST_COMMAND_BROKER_FLAG_PROCESS_IMAGE_BOUND
    | GUEST_COMMAND_BROKER_FLAG_DOORBELL_REQUESTED
    | GUEST_COMMAND_BROKER_FLAG_SCHEDULED;

pub const INITIAL_IMAGE_RUN_ADMISSION_RECORD_VERSION_V1: u16 = 1;
pub const INITIAL_IMAGE_RUN_ADMISSION_RECORD_SIZE_V1: u16 = 160;
pub const INITIAL_IMAGE_RUN_ADMISSION_SUBJECT_BOOTSTRAP_SERVICE_V1: u16 = 1;
pub const INITIAL_IMAGE_RUN_ADMISSION_SUBJECT_DYNAMIC_LOCAL_DIRECT_V1: u16 = 2;
pub const INITIAL_IMAGE_RUN_ADMISSION_BOOTSTRAP_KIND_NONE_V1: u16 = 0;
pub const INITIAL_IMAGE_RUN_ADMISSION_BOOTSTRAP_KIND_SERVICE_V1: u16 = 1;
pub const INITIAL_IMAGE_RUN_ADMISSION_TRANSITION_RESERVED_V1: u16 = 1;
pub const INITIAL_IMAGE_RUN_ADMISSION_TRANSITION_COMMITTED_OWNER_CONSUMED_V1: u16 = 2;
pub const INITIAL_IMAGE_RUN_ADMISSION_TRANSITION_RUN_ADMISSION_OWNER_CONSUMED_V1: u16 = 3;
/// The exact typed Ready composite was consumed and its bounded infallible
/// runnable publication completed.
pub const INITIAL_IMAGE_RUN_ADMISSION_TRANSITION_READY_CONSUMED_AND_RUNNABLE_PUBLISHED_V1: u16 = 4;

/// Non-authoritative structured observation for the single successful
/// bootstrap/LocalDirect initial-image run-admission terminal.
///
/// `target_pid` is the complete generation-tagged PID. Dynamic records bind
/// exactly one creation admission class and a nonzero registration digest;
/// bootstrap records bind the dedicated bootstrap kind and carry a zero
/// dynamic registration digest. Copying this record grants no run authority.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageAdmissionReadyV1 {
    pub version: u16,
    pub size: u16,
    pub subject_kind: u16,
    pub transition: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub target_pid: u32,
    pub admission_class: u32,
    pub target_root: u64,
    pub admission_generation: u64,
    pub bootstrap_kind: u16,
    /// Successful Ready records require `ExecutionLifecycleReasonV1::None`.
    pub reason: u16,
    pub reserved1: u32,
    pub creation_registration_digest: Digest256,
    pub abort_authority_identity_digest: Digest256,
}

/// Non-authoritative structured observation for one post-reservation
/// bootstrap/LocalDirect initial-image run-admission failure.
///
/// Pre-reservation mutation-zero rejection emits neither this record nor a
/// Ready record. `transition` is the last complete typed transition and
/// `reason` is a nonzero `ExecutionLifecycleReasonV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialImageAdmissionInvalidatedV1 {
    pub version: u16,
    pub size: u16,
    pub subject_kind: u16,
    pub transition: u16,
    pub acceptance_eligible: u8,
    pub release_proof: u8,
    pub reserved0: [u8; 6],
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub target_pid: u32,
    pub admission_class: u32,
    pub target_root: u64,
    pub admission_generation: u64,
    pub bootstrap_kind: u16,
    pub reason: u16,
    pub reserved1: u32,
    pub creation_registration_digest: Digest256,
    pub abort_authority_identity_digest: Digest256,
}

/// Stable identity for one command in the guest Codex actual lane.
/// Exact argv/cwd are represented by canonical digests so a host verifier can
/// compare them without trusting text logs or a guest self-report.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCommandPlannedV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_digest: Digest256,
    pub image_digest: Digest256,
    pub workspace_digest: Digest256,
    pub command_seq: u64,
    pub command_kind: u16,
    pub argv_count: u16,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCommandSpawnedV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_digest: Digest256,
    pub image_digest: Digest256,
    pub command_seq: u64,
    pub spawn_trace_id: u64,
    pub spawn_req_seq: u64,
    pub pid: u32,
    pub stdout_sink_id: u32,
    pub stdout_sink_owner_pid: u32,
    pub stdout_sink_generation: u32,
    pub flags: u32,
    pub reserved: u32,
}

/// A bounded fragment of the exact combined stdout/stderr byte stream.
/// `data_len` selects the meaningful prefix of `data`; each fragment is both
/// independently and cumulatively digest-bound.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogGuestCommandOutputChunkV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_digest: Digest256,
    pub command_seq: u64,
    pub chunk_seq: u64,
    pub stream_offset: u64,
    pub data_digest: Digest256,
    pub cumulative_digest: Digest256,
    pub data_len: u16,
    pub flags: u16,
    pub reserved: u32,
    pub data: [u8; GUEST_COMMAND_OUTPUT_CHUNK_BYTES],
}

impl Default for KlogGuestCommandOutputChunkV1 {
    fn default() -> Self {
        Self {
            run_id: TraceId128::zero(),
            source_generation: Digest256::zero(),
            challenge_digest: Digest256::zero(),
            command_digest: Digest256::zero(),
            command_seq: 0,
            chunk_seq: 0,
            stream_offset: 0,
            data_digest: Digest256::zero(),
            cumulative_digest: Digest256::zero(),
            data_len: 0,
            flags: 0,
            reserved: 0,
            data: [0; GUEST_COMMAND_OUTPUT_CHUNK_BYTES],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCommandCompletedV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_digest: Digest256,
    pub image_digest: Digest256,
    pub output_digest: Digest256,
    pub receipt_digest: Digest256,
    pub command_seq: u64,
    pub spawn_trace_id: u64,
    pub spawn_req_seq: u64,
    pub output_bytes: u64,
    pub pid: u32,
    pub exit_status: i32,
    pub output_chunks: u32,
    pub sink_dropped: u32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCommandInvalidatedV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_digest: Digest256,
    pub output_digest: Digest256,
    pub command_seq: u64,
    pub spawn_trace_id: u64,
    pub output_bytes: u64,
    pub pid: u32,
    pub reason_code: u32,
    pub sink_dropped: u32,
    pub flags: u32,
}

pub const HELLO_WORLD_OBSERVATION_VERSION_V1: u16 = 1;
pub const HELLO_WORLD_OBSERVATION_DIAGNOSTIC_V1: u16 = 1;
/// One DiagnosticsOS ELF prefixed by a u32 length.
pub const SELF_HOST_SERVICE_OUTPUT_MAX: usize = 2 * 1024 * 1024 + 4;
pub const SELF_HOST_SERVICE_FRAGMENT_BYTES: usize = 256;

pub struct KlogSelfHostServiceOutputV1 {
    pub offset: u32,
    pub len: u32,
    pub data: [u8; SELF_HOST_SERVICE_FRAGMENT_BYTES],
}

pub const HELLO_WORLD_OBSERVATION_OUTPUT_MAX: usize = 512;

/// DisplayOS-local process observation; never a hotload or Guest Codex receipt.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KlogHelloWorldProcessObservedV1 {
    pub version: u16,
    pub flags: u16,
    pub output_len: u32,
    pub spawn_trace_id: u64,
    pub spawn_req_seq: u64,
    pub pid: u32,
    pub exit_status: i32,
    pub image_digest: Digest256,
    pub output_digest: Digest256,
    pub output: [u8; HELLO_WORLD_OBSERVATION_OUTPUT_MAX],
}

impl Default for KlogHelloWorldProcessObservedV1 {
    fn default() -> Self {
        Self {
            version: HELLO_WORLD_OBSERVATION_VERSION_V1,
            flags: HELLO_WORLD_OBSERVATION_DIAGNOSTIC_V1,
            output_len: 0,
            spawn_trace_id: 0,
            spawn_req_seq: 0,
            pid: 0,
            exit_status: 0,
            image_digest: Digest256::zero(),
            output_digest: Digest256::zero(),
            output: [0; HELLO_WORLD_OBSERVATION_OUTPUT_MAX],
        }
    }
}

pub fn hello_world_observation_shape_valid_v1(value: &KlogHelloWorldProcessObservedV1) -> bool {
    value.version == HELLO_WORLD_OBSERVATION_VERSION_V1
        && value.flags == HELLO_WORLD_OBSERVATION_DIAGNOSTIC_V1
        && crate::spawn::spawn_trace_requires_stdout_sink_binding(value.spawn_trace_id)
        && value.spawn_req_seq != 0
        && crate::proc::is_dynamic_pid_v1(value.pid)
        && !value.image_digest.is_zero()
        && !value.output_digest.is_zero()
        && value.output_len as usize <= HELLO_WORLD_OBSERVATION_OUTPUT_MAX
        && value.output[value.output_len as usize..]
            .iter()
            .all(|byte| *byte == 0)
}

const _: [(); 608] = [(); core::mem::size_of::<KlogHelloWorldProcessObservedV1>()];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCommandAgentWorkspaceProvenanceV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub broker_image_digest: Digest256,
    pub command_seq: u64,
    pub broker_pid: u32,
    pub state_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCommandLinuxCompatProvenanceV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub endpoint_role_digest: Digest256,
    pub handoff_digest: Digest256,
    pub command_seq: u64,
    pub ready_request_seq: u64,
    pub binding_generation: u64,
    pub linux_compat_pid: u32,
    pub reserved: u32,
}

/// Ordered guest-observed states for one exact Codex collaboration command.
///
/// These are observations made by the guest executor while it consumes the
/// strict official Codex JSONL stream. They are not host projections and each
/// `command_seq` starts an independent receipt chain.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestCodexTaskLifecycleTransitionV1 {
    TaskRequestCommitted = 1,
    TaskAccepted = 2,
    BackendResponseProduced = 3,
    GuestResponseConsumed = 4,
    CommandCompleted = 5,
}

/// Digest-chained lifecycle evidence for one collaboration turn (command 2 or
/// command 3). `response_digest` is zero until the exact agent message has
/// been observed. `previous_transition_receipt` is zero only for
/// `TaskRequestCommitted`; `receipt_digest` seals the full record with that
/// field canonicalized to zero. Reserved bytes must remain zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KlogGuestCodexTaskLifecycleV1 {
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub command_seq: u64,
    pub task_id: TraceId128,
    pub request_nonce: TraceId128,
    pub command_digest: Digest256,
    pub response_digest: Digest256,
    pub previous_transition_receipt: Digest256,
    pub receipt_digest: Digest256,
    pub transition: u16,
    pub flags: u16,
    pub reserved: u32,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestCodexAuthProjectionPhaseV1 {
    Ready = 1,
    Installed = 2,
    Revoked = 3,
    Invalidated = 4,
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestCodexAuthProjectionInvalidationReasonV1 {
    FeatureUnavailable = 1,
    LeaseAcquireFailed = 2,
    LeaseReadFailed = 3,
    LeaseReleaseFailed = 4,
    ReceiveTimedOut = 5,
    FrameTruncated = 6,
    FrameOversized = 7,
    FrameAllocationFailed = 8,
    FrameTrailingBytes = 9,
    FrameMalformed = 10,
    FrameBindingMismatch = 11,
    FrameCommitmentMismatch = 12,
    FrameHmacMismatch = 13,
    FrameReplay = 14,
    PublishFailed = 15,
    CommandGateUnavailable = 16,
    CommandGateMismatch = 17,
    CommandGateReplay = 18,
    RevokeFailed = 19,
    EvidenceEmitFailed = 20,
    ContinuationTimedOut = 21,
    RevokeNamespacePoisoned = 22,
}

/// Non-secret lifecycle evidence for the one-shot guest Codex auth projection.
/// Raw payload, key, commitment, path, content digest, frame metadata, and
/// publication generation are intentionally absent.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct KlogGuestCodexAuthProjectionLifecycleV1 {
    pub phase: u16,
    pub reason: u16,
    pub reserved: u32,
    pub transition_sequence: u64,
    pub run_id: TraceId128,
    pub source_generation: Digest256,
    pub challenge_digest: Digest256,
    pub task_id: TraceId128,
    pub turn_one_nonce: TraceId128,
    pub qemu_start_digest: Digest256,
    pub endpoint_digest: Digest256,
    pub projection_id: TraceId128,
    pub auth_metadata_digest: Digest256,
    pub canonical_binding_digest: Digest256,
}

pub const KLOG_EVENT_HEADER_SIZE: usize = core::mem::size_of::<KlogEventHeader>();
pub const KLOG_EVENT_HEADER_V2_SIZE: usize = core::mem::size_of::<KlogEventHeaderV2>();
pub const KLOG_TINY_EVENT_SIZE: usize = core::mem::size_of::<KlogTinyEvent>();
pub const KLOG_CHUNK_HEADER_SIZE: usize = core::mem::size_of::<KlogChunkHeader>();
pub const KLOG_FILE_HEADER_SIZE: usize = core::mem::size_of::<KlogFileHeader>();
pub const KLOG_INDEX_HEADER_SIZE: usize = core::mem::size_of::<KlogIndexHeader>();
pub const KLOG_INDEX_EVENT_REF_SIZE: usize = core::mem::size_of::<KlogIndexEventRef>();

const _: [(); 48] = [(); core::mem::size_of::<KlogEventHeader>()];
const _: [(); 64] = [(); core::mem::size_of::<KlogEventHeaderV2>()];
const _: [(); 16] = [(); core::mem::size_of::<KlogTinyEvent>()];
const _: [(); 64] = [(); core::mem::size_of::<KlogChunkHeader>()];
const _: [(); 32] = [(); core::mem::size_of::<KlogIndexHeader>()];
const _: [(); 56] = [(); core::mem::size_of::<KlogIndexEventRef>()];
const _: [(); 48] = [(); core::mem::size_of::<KlogPresentableSurfaceProcessEdge>()];
const _: [(); 40] = [(); core::mem::size_of::<KlogPresentableSurfaceSchedulerDecision>()];
const _: [(); 96] = [(); core::mem::size_of::<KlogDisplayFrameDigestV1>()];
const _: [(); 160] = [(); core::mem::size_of::<InitialImageAdmissionReadyV1>()];
const _: [(); 160] = [(); core::mem::size_of::<InitialImageAdmissionInvalidatedV1>()];
const _: [(); 192] = [(); core::mem::size_of::<KlogGuestCommandPlannedV1>()];
const _: [(); 192] = [(); core::mem::size_of::<KlogGuestCommandSpawnedV1>()];
const _: [(); 464] = [(); core::mem::size_of::<KlogGuestCommandOutputChunkV1>()];
const _: [(); 264] = [(); core::mem::size_of::<KlogGuestCommandCompletedV1>()];
const _: [(); 184] = [(); core::mem::size_of::<KlogGuestCommandInvalidatedV1>()];
const _: [(); 128] = [(); core::mem::size_of::<KlogGuestCommandAgentWorkspaceProvenanceV1>()];
const _: [(); 176] = [(); core::mem::size_of::<KlogGuestCommandLinuxCompatProvenanceV1>()];
const _: [(); 256] = [(); core::mem::size_of::<KlogGuestCodexTaskLifecycleV1>()];
const _: [(); 272] = [(); core::mem::size_of::<KlogGuestCodexAuthProjectionLifecycleV1>()];
const _: [(); 64] = [(); ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1 as usize];
const _: [(); 448] = [(); ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1 as usize];
const _: [(); 576] = [(); ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1 as usize];
const _: [(); 4096] = [(); ARTIFACT_STREAM_CONTROL_PAGE_BYTES_V1];
const _: [(); 64] = [(); core::mem::size_of::<ArtifactStreamControlPageHeaderV1>()];
const _: [(); 384] = [(); core::mem::size_of::<ArtifactStreamControlPageStaticV1>()];
const _: [(); 128] = [(); core::mem::size_of::<ArtifactStreamControlPageDynamicV1>()];
const _: [(); 64] = [(); core::mem::size_of::<ArtifactStreamControlPageSlotV1>()];
const _: [(); 4096] = [(); core::mem::size_of::<ArtifactStreamControlPageV1>()];
const _: [(); 64] = [(); core::mem::offset_of!(ArtifactStreamControlPageV1, static_body)];
const _: [(); 448] = [(); core::mem::offset_of!(ArtifactStreamControlPageV1, dynamic_body)];
const _: [(); 576] = [(); core::mem::offset_of!(ArtifactStreamControlPageV1, slots)];
const _: [(); 240] =
    [(); core::mem::offset_of!(ArtifactStreamControlPageStaticV1, mapping_receipt_digest)];
const _: [(); 272] =
    [(); core::mem::offset_of!(ArtifactStreamControlPageStaticV1, mapping_spans_digest)];

#[inline(always)]
pub const fn schema_event(event_id: u32) -> u32 {
    (KLOG2_SCHEMA_ID_V1 << KLOG2_SCHEMA_SHIFT) | (event_id & KLOG2_EVENT_ID_MASK)
}

#[inline(always)]
pub const fn event_id_from_schema_event(schema_event: u32) -> u32 {
    schema_event & KLOG2_EVENT_ID_MASK
}

#[inline(always)]
pub const fn schema_id_from_schema_event(schema_event: u32) -> u32 {
    schema_event >> KLOG2_SCHEMA_SHIFT
}

pub const fn event_class_of(event_id: u32) -> EventClass {
    match event_id {
        x if x == KlogEventId::SchedulerTickSample as u32
            || x == KlogEventId::DawnFrameTiming as u32 =>
        {
            EventClass::Perf
        }
        x if x == KlogEventId::DawnAnimationTiming as u32 => EventClass::Perf,
        x if x == KlogEventId::DawnGpuFrame as u32
            || x == KlogEventId::DawnPreparedFrame as u32
            || x == KlogEventId::DawnFrameSubmission as u32 =>
        {
            EventClass::Perf
        }
        x if x == KlogEventId::DawnSurfaceScanout as u32 => EventClass::Proof,
        x if x == KlogEventId::DawnSharedPageScanout as u32 => EventClass::Proof,
        x if x == KlogEventId::DawnOwnerFileOutcome as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::TraceLoss as u32 => EventClass::Emergency,
        x if x == KlogEventId::CapabilityReject as u32 => EventClass::Proof,
        x if x == KlogEventId::SpawnPlanCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::ProcessCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::ProcessImageBrokerRequest as u32 => EventClass::Proof,
        x if x == KlogEventId::InitialImageAdmissionReady as u32 => EventClass::Proof,
        x if x == KlogEventId::InitialImageAdmissionInvalidated as u32 => EventClass::Proof,
        x if x == KlogEventId::AppLifecycle as u32 => EventClass::Proof,
        x if x == KlogEventId::DisplaySessionCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::SurfaceCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::WindowRoleAssigned as u32 => EventClass::Proof,
        x if x == KlogEventId::ConfigureSent as u32 => EventClass::Proof,
        x if x == KlogEventId::AckConfigureSeen as u32 => EventClass::Proof,
        x if x == KlogEventId::CommitAfterAckSeen as u32 => EventClass::Proof,
        x if x == KlogEventId::WindowReady as u32 => EventClass::Proof,
        x if x == KlogEventId::PresentableSurfaceReady as u32 => EventClass::Proof,
        x if x == KlogEventId::FirstFrameReady as u32 => EventClass::Proof,
        x if x == KlogEventId::DisplayFrameDigest as u32
            || x == KlogEventId::DawnBackdropDrawn as u32
            || x == KlogEventId::DawnCompositeFrame as u32 =>
        {
            EventClass::Proof
        }
        x if x == KlogEventId::WaylandGlobalAdvertised as u32 => EventClass::Proof,
        x if x == KlogEventId::WaylandRegistryBind as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgBound as u32 => EventClass::Proof,
        x if x == KlogEventId::GetXdgSurface as u32 => EventClass::Proof,
        x if x == KlogEventId::GetToplevel as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgGlobalFlushed as u32 => EventClass::Proof,
        x if x == KlogEventId::ClientReadAfterXdgGlobal as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgRegistryBindIntentObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::KernelWriteAfterXdgBindIntent as u32 => EventClass::Proof,
        x if x == KlogEventId::WaylandRuntimeObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::WaylandClientAttached as u32 => EventClass::Proof,
        x if x == KlogEventId::WaylandRegistrySeen as u32 => EventClass::Proof,
        x if x == KlogEventId::WlCompositorAdvertised as u32 => EventClass::Proof,
        x if x == KlogEventId::WlCompositorBound as u32 => EventClass::Proof,
        x if x == KlogEventId::WlSurfaceCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgWmBaseAdvertised as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgGlobalQueued as u32 => EventClass::Proof,
        x if x == KlogEventId::GetXdgSurfaceIntentObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::KernelWriteGetXdgSurface as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgSurfaceCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::GetToplevelIntentObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::KernelWriteGetToplevel as u32 => EventClass::Proof,
        x if x == KlogEventId::XdgToplevelCreated as u32 => EventClass::Proof,
        x if x == KlogEventId::ConfigureReadObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::ConfigureDispatchObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::AckConfigureIntentObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::AckConfigureOutboundQueued as u32 => EventClass::Proof,
        x if x == KlogEventId::AckConfigureFlushIntent as u32 => EventClass::Proof,
        x if x == KlogEventId::KernelWriteAckConfigure as u32 => EventClass::Proof,
        x if x == KlogEventId::ServerDecodedAckConfigure as u32 => EventClass::Proof,
        x if x == KlogEventId::FocusRouteChanged as u32 => EventClass::Proof,
        x if x == KlogEventId::InputDeviceReady as u32 => EventClass::Proof,
        x if x == KlogEventId::InputEventRouted as u32 => EventClass::Proof,
        x if x == KlogEventId::ShellReady as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkTransportAuthority as u32 => EventClass::Proof,
        x if x == KlogEventId::LaneFailedClosed as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkTransportLossObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkSocketRxQueueOverflow as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkSocketDatagramDropped as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkSocketBackpressureEntered as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkSocketBackpressureExited as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkSocketReceipt as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkBackpressureReport as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkWaitsetReadiness as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkReplayCursor as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkStreamReadBatch as u32 => EventClass::Perf,
        x if x == KlogEventId::NetworkStreamFlowCounters as u32 => EventClass::Perf,
        x if x == KlogEventId::NetworkSocketRequestConsumed as u32 => EventClass::Proof,
        x if x == KlogEventId::GateVerdict as u32 => EventClass::Proof,
        x if x == KlogEventId::TraceEpisodeStarted as u32 => EventClass::Proof,
        x if x == KlogEventId::TraceEpisodeEnded as u32 => EventClass::Proof,
        x if x == KlogEventId::RingSnapshotBoundary as u32 => EventClass::Proof,
        x if x == KlogEventId::SchemaDictionaryPublished as u32 => EventClass::Proof,
        x if x == KlogEventId::EntityDictionaryPublished as u32 => EventClass::Proof,
        x if x == KlogEventId::GateEvaluationStarted as u32 => EventClass::Proof,
        x if x == KlogEventId::GateEvaluationFinished as u32 => EventClass::Proof,
        x if x == KlogEventId::GateCandidateObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::GateEdgeMissing as u32 => EventClass::Proof,
        x if x == KlogEventId::GateInvalidated as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactStreamOpened as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactStreamDescriptorVerified as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactChunkPublished as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactChunkAcked as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactAckRejected as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactStreamCompleted as u32 => EventClass::Proof,
        x if x == KlogEventId::ArtifactStreamInvalidated as u32 => EventClass::Proof,
        x if x == KlogEventId::FdRegistered as u32 => EventClass::Proof,
        x if x == KlogEventId::FdReadinessChanged as u32 => EventClass::Proof,
        x if x == KlogEventId::PpollWaitRegistered as u32 => EventClass::Proof,
        x if x == KlogEventId::PpollWaitResumed as u32 => EventClass::Proof,
        x if x == KlogEventId::FdIdentityMismatch as u32 => EventClass::Proof,
        x if x == KlogEventId::WaylandFdPolloutReady as u32 => EventClass::Proof,
        x if x == KlogEventId::WaylandFdOmittedFromPpoll as u32 => EventClass::Proof,
        x if x == KlogEventId::KernelReventsMissingForRequestedPollout as u32 => EventClass::Proof,
        x if x == KlogEventId::WaitsetSnapshot as u32 => EventClass::Proof,
        x if x == KlogEventId::WriterCandidateSelected as u32 => EventClass::Proof,
        x if x == KlogEventId::WriterCandidateStarved as u32 => EventClass::Proof,
        x if x == KlogEventId::WriterCandidateBlockedOnFutex as u32 => EventClass::Proof,
        x if x == KlogEventId::ShellCommandParsed as u32 => EventClass::Proof,
        x if x == KlogEventId::AppEffectObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandPlanned as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandSpawned as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandOutputChunk as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandCompleted as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandInvalidated as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandAgentWorkspaceProvenance as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCommandLinuxCompatProvenance as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCodexTaskLifecycle as u32 => EventClass::Proof,
        x if x == KlogEventId::GuestCodexAuthProjectionLifecycle as u32 => EventClass::Proof,
        x if x == KlogEventId::MappingLeaseBound as u32 => EventClass::Proof,
        x if x == KlogEventId::MappingLeaseInvalidated as u32 => EventClass::Proof,
        x if x == KlogEventId::GpuProbeParentStateObserved as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::GpuProbeArmedObserved as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::GpuMappedCommandCompleted as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::GpuScanoutCompleted as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::GpuFaultObserved as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::GpuIsolationClosed as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::GpuFaultDiagnosticFailure as u32 => EventClass::Diagnostic,
        x if x == KlogEventId::ShellLineEditorObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::StorageFileCompleted as u32 => EventClass::Proof,
        x if x == KlogEventId::StorageFileRejected as u32 => EventClass::Proof,
        x if x == KlogEventId::StorageReaderObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::ReaderStreamObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkImageObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::DiagnosticsImageObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::ReaderLabObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::DisplayImageObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::SupervisorImageObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::CompatImageObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::NetworkImageFailed as u32 => EventClass::Proof,
        x if x == KlogEventId::ShellPointerObserved as u32 => EventClass::Proof,
        x if x == KlogEventId::RootGraphicsDisplayInfoObserved as u32 => EventClass::Proof,
        _ => EventClass::Diagnostic,
    }
}

pub const fn overflow_policy_of(event_id: u32) -> OverflowPolicy {
    if event_id == KlogEventId::SelfHostServiceTelemetry as u32
        || event_id == KlogEventId::SelfHostServiceOutput as u32
        || event_id == KlogEventId::HelloWorldProcessObserved as u32
        || event_id == KlogEventId::HelloWorldProcessInvalidated as u32
        || event_id == KlogEventId::HelloHotloadMailboxReady as u32
        || event_id == KlogEventId::HelloHotloadCapsuleCopied as u32
        || event_id == KlogEventId::HelloHotloadPhaseObserved as u32
        || event_id == KlogEventId::HelloHotloadInvalidated as u32
        || event_id == KlogEventId::HelloHotloadDiagnosticsReceipt as u32
        || event_id == KlogEventId::EndpointMmioCpuReadObserved as u32
        || event_id == KlogEventId::EndpointMmioUnprojectObserved as u32
        || event_id == KlogEventId::EndpointMmioCycleInvalidated as u32
        || event_id == KlogEventId::GpuProbeCpuClosedObserved as u32
        || event_id == KlogEventId::GpuProbeCycleInvalidated as u32
        || event_id == KlogEventId::GpuPrepareProgressObserved as u32
        || event_id == KlogEventId::GpuProbeParentStateObserved as u32
        || event_id == KlogEventId::GpuProbeArmedObserved as u32
        || event_id == KlogEventId::GpuMappedCommandCompleted as u32
        || event_id == KlogEventId::GpuScanoutCompleted as u32
        || event_id == KlogEventId::GpuFaultObserved as u32
        || event_id == KlogEventId::GpuIsolationClosed as u32
        || event_id == KlogEventId::GpuFaultDiagnosticFailure as u32
        || event_id == KlogEventId::IdleWindowObserved as u32
        || event_id == KlogEventId::IdleWindowServiceTicks as u32
        || event_id == KlogEventId::IdleWindowShellWork as u32
        || event_id == KlogEventId::IdleWindowSite as u32
    {
        return OverflowPolicy::LosslessOrInvalidate;
    }
    match event_class_of(event_id) {
        EventClass::Proof | EventClass::Emergency => OverflowPolicy::LosslessOrInvalidate,
        EventClass::Diagnostic => OverflowPolicy::LossyWithCounter,
        EventClass::Perf => OverflowPolicy::SampledDrop,
    }
}

pub fn event_name(event_id: u32) -> &'static str {
    match event_id {
        x if x == KlogEventId::BootStage as u32 => "BootStage",
        x if x == KlogEventId::CapabilityGrant as u32 => "CapabilityGrant",
        x if x == KlogEventId::CapabilityReject as u32 => "CapabilityReject",
        x if x == KlogEventId::SpawnPlanCreated as u32 => "SpawnPlanCreated",
        x if x == KlogEventId::ProcessCreated as u32 => "ProcessCreated",
        x if x == KlogEventId::ProcessImageBrokerRequest as u32 => "ProcessImageBrokerRequest",
        x if x == KlogEventId::InitialImageAdmissionReady as u32 => "InitialImageAdmissionReady",
        x if x == KlogEventId::InitialImageAdmissionInvalidated as u32 => {
            "InitialImageAdmissionInvalidated"
        }
        x if x == KlogEventId::AppLifecycle as u32 => "AppLifecycle",
        x if x == KlogEventId::DisplaySessionCreated as u32 => "DisplaySessionCreated",
        x if x == KlogEventId::SurfaceCreated as u32 => "SurfaceCreated",
        x if x == KlogEventId::WindowRoleAssigned as u32 => "WindowRoleAssigned",
        x if x == KlogEventId::ConfigureSent as u32 => "ConfigureSent",
        x if x == KlogEventId::AckConfigureSeen as u32 => "AckConfigureSeen",
        x if x == KlogEventId::CommitAfterAckSeen as u32 => "CommitAfterAckSeen",
        x if x == KlogEventId::WindowReady as u32 => "WindowReady",
        x if x == KlogEventId::PresentableSurfaceReady as u32 => "PresentableSurfaceReady",
        x if x == KlogEventId::FirstFrameReady as u32 => "FirstFrameReady",
        x if x == KlogEventId::DisplayFrameDigest as u32 => "DisplayFrameDigest",
        x if x == KlogEventId::DawnBackdropDrawn as u32 => "DawnBackdropDrawn",
        x if x == KlogEventId::DawnFrameTiming as u32 => "DawnFrameTiming",
        x if x == KlogEventId::DawnAnimationTiming as u32 => "DawnAnimationTiming",
        x if x == KlogEventId::DawnRendererSelected as u32 => "DawnRendererSelected",
        x if x == KlogEventId::DawnGpuFrame as u32 => "DawnGpuFrame",
        x if x == KlogEventId::DawnPixelComparison as u32 => "DawnPixelComparison",
        x if x == KlogEventId::DawnWindowComparison as u32 => "DawnWindowComparison",
        x if x == KlogEventId::DawnDesktopComparison as u32 => "DawnDesktopComparison",
        x if x == KlogEventId::DawnCellsComparison as u32 => "DawnCellsComparison",
        x if x == KlogEventId::DawnInkComparison as u32 => "DawnInkComparison",
        x if x == KlogEventId::DawnPreparedFrame as u32 => "DawnPreparedFrame",
        x if x == KlogEventId::DawnFrameSubmission as u32 => "DawnFrameSubmission",
        x if x == KlogEventId::DawnSurfaceScanout as u32 => "DawnSurfaceScanout",
        x if x == KlogEventId::DawnSharedPageScanout as u32 => "DawnSharedPageScanout",
        x if x == KlogEventId::DawnOwnerFileOutcome as u32 => "DawnOwnerFileOutcome",
        x if x == KlogEventId::DawnCompositeFrame as u32 => "DawnCompositeFrame",
        x if x == KlogEventId::FocusRouteChanged as u32 => "FocusRouteChanged",
        x if x == KlogEventId::InputEventRouted as u32 => "InputEventRouted",
        x if x == KlogEventId::InputDeviceReady as u32 => "InputDeviceReady",
        x if x == KlogEventId::ShellReady as u32 => "ShellReady",
        x if x == KlogEventId::WaylandGlobalAdvertised as u32 => "WaylandGlobalAdvertised",
        x if x == KlogEventId::WaylandRegistryBind as u32 => "WaylandRegistryBind",
        x if x == KlogEventId::XdgBound as u32 => "XdgBound",
        x if x == KlogEventId::GetXdgSurface as u32 => "GetXdgSurface",
        x if x == KlogEventId::GetToplevel as u32 => "GetToplevel",
        x if x == KlogEventId::WaylandLadder as u32 => "WaylandLadder",
        x if x == KlogEventId::WaylandBlocker as u32 => "WaylandBlocker",
        x if x == KlogEventId::XdgGlobalFlushed as u32 => "XdgGlobalFlushed",
        x if x == KlogEventId::ClientReadAfterXdgGlobal as u32 => "ClientReadAfterXdgGlobal",
        x if x == KlogEventId::XdgRegistryBindIntentObserved as u32 => {
            "XdgRegistryBindIntentObserved"
        }
        x if x == KlogEventId::KernelWriteAfterXdgBindIntent as u32 => {
            "KernelWriteAfterXdgBindIntent"
        }
        x if x == KlogEventId::WaylandRuntimeObserved as u32 => "WaylandRuntimeObserved",
        x if x == KlogEventId::WaylandClientAttached as u32 => "WaylandClientAttached",
        x if x == KlogEventId::WaylandRegistrySeen as u32 => "WaylandRegistrySeen",
        x if x == KlogEventId::WlCompositorAdvertised as u32 => "WlCompositorAdvertised",
        x if x == KlogEventId::WlCompositorBound as u32 => "WlCompositorBound",
        x if x == KlogEventId::WlSurfaceCreated as u32 => "WlSurfaceCreated",
        x if x == KlogEventId::XdgWmBaseAdvertised as u32 => "XdgWmBaseAdvertised",
        x if x == KlogEventId::XdgGlobalQueued as u32 => "XdgGlobalQueued",
        x if x == KlogEventId::GetXdgSurfaceIntentObserved as u32 => "GetXdgSurfaceIntentObserved",
        x if x == KlogEventId::KernelWriteGetXdgSurface as u32 => "KernelWriteGetXdgSurface",
        x if x == KlogEventId::XdgSurfaceCreated as u32 => "XdgSurfaceCreated",
        x if x == KlogEventId::GetToplevelIntentObserved as u32 => "GetToplevelIntentObserved",
        x if x == KlogEventId::KernelWriteGetToplevel as u32 => "KernelWriteGetToplevel",
        x if x == KlogEventId::XdgToplevelCreated as u32 => "XdgToplevelCreated",
        x if x == KlogEventId::ConfigureReadObserved as u32 => "ConfigureReadObserved",
        x if x == KlogEventId::ConfigureDispatchObserved as u32 => "ConfigureDispatchObserved",
        x if x == KlogEventId::AckConfigureIntentObserved as u32 => "AckConfigureIntentObserved",
        x if x == KlogEventId::AckConfigureOutboundQueued as u32 => "AckConfigureOutboundQueued",
        x if x == KlogEventId::AckConfigureFlushIntent as u32 => "AckConfigureFlushIntent",
        x if x == KlogEventId::KernelWriteAckConfigure as u32 => "KernelWriteAckConfigure",
        x if x == KlogEventId::ServerDecodedAckConfigure as u32 => "ServerDecodedAckConfigure",
        x if x == KlogEventId::NetworkTransportAuthority as u32 => "NetworkTransportAuthority",
        x if x == KlogEventId::LaneFailedClosed as u32 => "LaneFailedClosed",
        x if x == KlogEventId::NetworkTransportLossObserved as u32 => {
            "NetworkTransportLossObserved"
        }
        x if x == KlogEventId::NetworkSocketRxQueueOverflow as u32 => {
            "NetworkSocketRxQueueOverflow"
        }
        x if x == KlogEventId::NetworkSocketDatagramDropped as u32 => {
            "NetworkSocketDatagramDropped"
        }
        x if x == KlogEventId::NetworkSocketBackpressureEntered as u32 => {
            "NetworkSocketBackpressureEntered"
        }
        x if x == KlogEventId::NetworkSocketBackpressureExited as u32 => {
            "NetworkSocketBackpressureExited"
        }
        x if x == KlogEventId::NetworkSocketReceipt as u32 => "NetworkSocketReceipt",
        x if x == KlogEventId::NetworkBackpressureReport as u32 => "NetworkBackpressureReport",
        x if x == KlogEventId::NetworkWaitsetReadiness as u32 => "NetworkWaitsetReadiness",
        x if x == KlogEventId::NetworkReplayCursor as u32 => "NetworkReplayCursor",
        x if x == KlogEventId::NetworkStreamReadBatch as u32 => "NetworkStreamReadBatch",
        x if x == KlogEventId::NetworkStreamFlowCounters as u32 => "NetworkStreamFlowCounters",
        x if x == KlogEventId::NetworkSocketRequestConsumed as u32 => {
            "NetworkSocketRequestConsumed"
        }
        x if x == KlogEventId::GateVerdict as u32 => "GateVerdict",
        x if x == KlogEventId::TraceLoss as u32 => "TraceLoss",
        x if x == KlogEventId::TraceEpisodeStarted as u32 => "TraceEpisodeStarted",
        x if x == KlogEventId::TraceEpisodeEnded as u32 => "TraceEpisodeEnded",
        x if x == KlogEventId::RingSnapshotBoundary as u32 => "RingSnapshotBoundary",
        x if x == KlogEventId::ProducerHeartbeat as u32 => "ProducerHeartbeat",
        x if x == KlogEventId::SchemaDictionaryPublished as u32 => "SchemaDictionaryPublished",
        x if x == KlogEventId::EntityDictionaryPublished as u32 => "EntityDictionaryPublished",
        x if x == KlogEventId::GateEvaluationStarted as u32 => "GateEvaluationStarted",
        x if x == KlogEventId::GateEvaluationFinished as u32 => "GateEvaluationFinished",
        x if x == KlogEventId::GateCandidateObserved as u32 => "GateCandidateObserved",
        x if x == KlogEventId::GateEdgeMissing as u32 => "GateEdgeMissing",
        x if x == KlogEventId::GateInvalidated as u32 => "GateInvalidated",
        x if x == KlogEventId::ReplaySegmentStarted as u32 => "ReplaySegmentStarted",
        x if x == KlogEventId::ReplaySegmentDiverged as u32 => "ReplaySegmentDiverged",
        x if x == KlogEventId::ProbeDecisionIssued as u32 => "ProbeDecisionIssued",
        x if x == KlogEventId::PatchHypothesisIssued as u32 => "PatchHypothesisIssued",
        x if x == KlogEventId::ArtifactStreamOpened as u32 => "ArtifactStreamOpened",
        x if x == KlogEventId::ArtifactStreamDescriptorVerified as u32 => {
            "ArtifactStreamDescriptorVerified"
        }
        x if x == KlogEventId::ArtifactChunkPublished as u32 => "ArtifactChunkPublished",
        x if x == KlogEventId::ArtifactChunkAcked as u32 => "ArtifactChunkAcked",
        x if x == KlogEventId::ArtifactAckRejected as u32 => "ArtifactAckRejected",
        x if x == KlogEventId::ArtifactStreamCompleted as u32 => "ArtifactStreamCompleted",
        x if x == KlogEventId::ArtifactStreamInvalidated as u32 => "ArtifactStreamInvalidated",
        x if x == KlogEventId::FdRegistered as u32 => "FdRegistered",
        x if x == KlogEventId::FdReadinessChanged as u32 => "FdReadinessChanged",
        x if x == KlogEventId::PpollWaitRegistered as u32 => "PpollWaitRegistered",
        x if x == KlogEventId::PpollWaitResumed as u32 => "PpollWaitResumed",
        x if x == KlogEventId::EventFdWrite as u32 => "EventFdWrite",
        x if x == KlogEventId::EventFdWake as u32 => "EventFdWake",
        x if x == KlogEventId::FdIdentityMismatch as u32 => "FdIdentityMismatch",
        x if x == KlogEventId::WaylandFdPolloutReady as u32 => "WaylandFdPolloutReady",
        x if x == KlogEventId::WaylandFdOmittedFromPpoll as u32 => "WaylandFdOmittedFromPpoll",
        x if x == KlogEventId::KernelReventsMissingForRequestedPollout as u32 => {
            "KernelReventsMissingForRequestedPollout"
        }
        x if x == KlogEventId::SchedulerTickSample as u32 => "SchedulerTickSample",
        x if x == KlogEventId::SchedulerHandoff as u32 => "SchedulerHandoff",
        x if x == KlogEventId::WaitsetSnapshot as u32 => "WaitsetSnapshot",
        x if x == KlogEventId::WriterCandidateSelected as u32 => "WriterCandidateSelected",
        x if x == KlogEventId::WriterCandidateStarved as u32 => "WriterCandidateStarved",
        x if x == KlogEventId::WriterCandidateBlockedOnFutex as u32 => {
            "WriterCandidateBlockedOnFutex"
        }
        x if x == KlogEventId::RegisteredWaitArmed as u32 => "RegisteredWaitArmed",
        x if x == KlogEventId::RegisteredWaitResumed as u32 => "RegisteredWaitResumed",
        x if x == KlogEventId::IdleWindowObserved as u32 => "IdleWindowObserved",
        x if x == KlogEventId::IdleWindowServiceTicks as u32 => "IdleWindowServiceTicks",
        x if x == KlogEventId::IdleWindowShellWork as u32 => "IdleWindowShellWork",
        x if x == KlogEventId::IdleWindowSite as u32 => "IdleWindowSite",
        x if x == KlogEventId::ShellCommandParsed as u32 => "ShellCommandParsed",
        x if x == KlogEventId::AppEffectObserved as u32 => "AppEffectObserved",
        x if x == KlogEventId::HelloWorldProcessObserved as u32 => "HelloWorldProcessObserved",
        x if x == KlogEventId::GpuProbeCpuClosedObserved as u32 => "GpuProbeCpuClosedObserved",
        x if x == KlogEventId::GpuPrepareProgressObserved as u32 => "GpuPrepareProgressObserved",
        x if x == KlogEventId::GpuProbeParentStateObserved as u32 => "GpuProbeParentStateObserved",
        x if x == KlogEventId::GpuProbeArmedObserved as u32 => "GpuProbeArmedObserved",
        x if x == KlogEventId::GpuMappedCommandCompleted as u32 => "GpuMappedCommandCompleted",
        x if x == KlogEventId::GpuScanoutCompleted as u32 => "GpuScanoutCompleted",
        x if x == KlogEventId::GpuFaultObserved as u32 => "GpuFaultObserved",
        x if x == KlogEventId::GpuIsolationClosed as u32 => "GpuIsolationClosed",
        x if x == KlogEventId::GpuFaultDiagnosticFailure as u32 => "GpuFaultDiagnosticFailure",
        x if x == KlogEventId::ShellLineEditorObserved as u32 => "ShellLineEditorObserved",
        x if x == KlogEventId::SelfHostServiceOutput as u32 => "SelfHostServiceOutput",
        x if x == KlogEventId::SelfHostServiceTelemetry as u32 => "SelfHostServiceTelemetry",
        x if x == KlogEventId::StorageFileCompleted as u32 => "StorageFileCompleted",
        x if x == KlogEventId::StorageFileRejected as u32 => "StorageFileRejected",
        x if x == KlogEventId::StorageReaderObserved as u32 => "StorageReaderObserved",
        x if x == KlogEventId::ReaderStreamObserved as u32 => "ReaderStreamObserved",
        x if x == KlogEventId::NetworkImageObserved as u32 => "NetworkImageObserved",
        x if x == KlogEventId::DiagnosticsImageObserved as u32 => "DiagnosticsImageObserved",
        x if x == KlogEventId::ReaderLabObserved as u32 => "ReaderLabObserved",
        x if x == KlogEventId::DisplayImageObserved as u32 => "DisplayImageObserved",
        x if x == KlogEventId::SupervisorImageObserved as u32 => "SupervisorImageObserved",
        x if x == KlogEventId::CompatImageObserved as u32 => "CompatImageObserved",
        x if x == KlogEventId::NetworkImageFailed as u32 => "NetworkImageFailed",
        x if x == KlogEventId::ShellPointerObserved as u32 => "ShellPointerObserved",
        x if x == KlogEventId::RootGraphicsDisplayInfoObserved as u32 => {
            "RootGraphicsDisplayInfoObserved"
        }
        x if x == KlogEventId::GpuProbeCycleInvalidated as u32 => "GpuProbeCycleInvalidated",
        x if x == KlogEventId::EndpointMmioCpuReadObserved as u32 => "EndpointMmioCpuReadObserved",
        x if x == KlogEventId::EndpointMmioUnprojectObserved as u32 => {
            "EndpointMmioUnprojectObserved"
        }
        x if x == KlogEventId::EndpointMmioCycleInvalidated as u32 => {
            "EndpointMmioCycleInvalidated"
        }
        x if x == KlogEventId::HelloHotloadMailboxReady as u32 => "HelloHotloadMailboxReady",
        x if x == KlogEventId::HelloHotloadCapsuleCopied as u32 => "HelloHotloadCapsuleCopied",
        x if x == KlogEventId::HelloHotloadPhaseObserved as u32 => "HelloHotloadPhaseObserved",
        x if x == KlogEventId::HelloHotloadInvalidated as u32 => "HelloHotloadInvalidated",
        x if x == KlogEventId::HelloHotloadDiagnosticsReceipt as u32 => {
            "HelloHotloadDiagnosticsReceipt"
        }
        x if x == KlogEventId::SelfHostFailedOutputPrefix as u32 => "SelfHostFailedOutputPrefix",
        x if x == KlogEventId::HelloWorldProcessInvalidated as u32 => {
            "HelloWorldProcessInvalidated"
        }
        x if x == KlogEventId::GuestCommandPlanned as u32 => "GuestCommandPlanned",
        x if x == KlogEventId::GuestCommandSpawned as u32 => "GuestCommandSpawned",
        x if x == KlogEventId::GuestCommandOutputChunk as u32 => "GuestCommandOutputChunk",
        x if x == KlogEventId::GuestCommandCompleted as u32 => "GuestCommandCompleted",
        x if x == KlogEventId::GuestCommandInvalidated as u32 => "GuestCommandInvalidated",
        x if x == KlogEventId::GuestCommandAgentWorkspaceProvenance as u32 => {
            "GuestCommandAgentWorkspaceProvenance"
        }
        x if x == KlogEventId::GuestCommandLinuxCompatProvenance as u32 => {
            "GuestCommandLinuxCompatProvenance"
        }
        x if x == KlogEventId::GuestCodexTaskLifecycle as u32 => "GuestCodexTaskLifecycle",
        x if x == KlogEventId::GuestCodexAuthProjectionLifecycle as u32 => {
            "GuestCodexAuthProjectionLifecycle"
        }
        x if x == KlogEventId::MappingLeaseBound as u32 => "MappingLeaseBound",
        x if x == KlogEventId::MappingLeaseInvalidated as u32 => "MappingLeaseInvalidated",
        _ => "UnknownEvent",
    }
}

pub fn reason_name(reason_code: u32) -> &'static str {
    match reason_code {
        x if x == ReasonCode::None as u32 => "None",
        x if x == ReasonCode::PresentableSurfaceConfigureSentNoAck as u32 => {
            "PRESENTABLE_SURFACE_CONFIGURE_SENT_NO_ACK"
        }
        x if x == ReasonCode::PresentableSurfaceAckSeenNoCommit as u32 => {
            "PRESENTABLE_SURFACE_ACK_SEEN_NO_COMMIT"
        }
        x if x == ReasonCode::PresentableSurfaceCommitAfterAckNoPresentableSurfaceReady as u32 => {
            "PRESENTABLE_SURFACE_COMMIT_AFTER_ACK_NO_PRESENTABLE_SURFACE_READY"
        }
        x if x == ReasonCode::PresentableSurfaceInvalidTraceIncomplete as u32 => {
            "PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE"
        }
        x if x == ReasonCode::PresentableSurfaceDerivedStateAheadOfEventLog as u32 => {
            "PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG"
        }
        x if x == ReasonCode::PresentableSurfaceLegacyBootstrapFallbackUsed as u32 => {
            "PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_USED"
        }
        x if x == ReasonCode::B7ConfigureSentNoAck as u32 => "B7_CONFIGURE_SENT_NO_ACK",
        x if x == ReasonCode::B7AckSeenNoCommit as u32 => "B7_ACK_SEEN_NO_COMMIT",
        x if x == ReasonCode::B7CommitSeenNoMap as u32 => "B7_COMMIT_SEEN_NO_MAP",
        x if x == ReasonCode::B7WindowNoFrame as u32 => "B7_WINDOW_NO_FRAME",
        x if x == ReasonCode::B7StaleSessionLingering as u32 => "B7_STALE_SESSION_LINGERING",
        x if x == ReasonCode::DisplayInputFocusRouteMissing as u32 => {
            "DISPLAY_INPUT_FOCUS_ROUTE_MISSING"
        }
        x if x == ReasonCode::TraceLossProofCritical as u32 => "TRACE_LOSS_PROOF_CRITICAL",
        x if x == ReasonCode::SchemaMismatch as u32 => "SCHEMA_MISMATCH",
        x if x == ReasonCode::PayloadSizeMismatch as u32 => "PAYLOAD_SIZE_MISMATCH",
        x if x == ReasonCode::SequenceGap as u32 => "SEQUENCE_GAP",
        x if x == ReasonCode::ChunkRotationLoss as u32 => "CHUNK_ROTATION_LOSS",
        x if x == ReasonCode::GuestCommandSpawnRejected as u32 => "GUEST_COMMAND_SPAWN_REJECTED",
        x if x == ReasonCode::GuestCommandSpawnTimedOut as u32 => "GUEST_COMMAND_SPAWN_TIMED_OUT",
        x if x == ReasonCode::GuestCommandOutputLoss as u32 => "GUEST_COMMAND_OUTPUT_LOSS",
        x if x == ReasonCode::GuestCommandExitFailure as u32 => "GUEST_COMMAND_EXIT_FAILURE",
        x if x == ReasonCode::GuestCommandSequenceInvalid as u32 => {
            "GUEST_COMMAND_SEQUENCE_INVALID"
        }
        x if x == ReasonCode::GuestCommandProofContextInvalid as u32 => {
            "GUEST_COMMAND_PROOF_CONTEXT_INVALID"
        }
        _ => "UNKNOWN_REASON",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn artifact_stream_events_are_proof_events() {
        let event_ids = [
            KlogEventId::ArtifactStreamOpened,
            KlogEventId::ArtifactStreamDescriptorVerified,
            KlogEventId::ArtifactChunkPublished,
            KlogEventId::ArtifactChunkAcked,
            KlogEventId::ArtifactAckRejected,
            KlogEventId::ArtifactStreamCompleted,
            KlogEventId::ArtifactStreamInvalidated,
            KlogEventId::NetworkTransportLossObserved,
            KlogEventId::NetworkSocketRxQueueOverflow,
            KlogEventId::NetworkSocketDatagramDropped,
            KlogEventId::NetworkSocketBackpressureEntered,
            KlogEventId::NetworkSocketBackpressureExited,
            KlogEventId::NetworkSocketReceipt,
            KlogEventId::NetworkBackpressureReport,
            KlogEventId::NetworkWaitsetReadiness,
            KlogEventId::NetworkReplayCursor,
            KlogEventId::NetworkSocketRequestConsumed,
            KlogEventId::GuestCodexTaskLifecycle,
            KlogEventId::MappingLeaseBound,
            KlogEventId::MappingLeaseInvalidated,
        ];

        for event_id in event_ids {
            assert_eq!(event_class_of(event_id as u32), EventClass::Proof);
            assert_eq!(
                overflow_policy_of(event_id as u32),
                OverflowPolicy::LosslessOrInvalidate
            );
            assert_ne!(event_name(event_id as u32), "UnknownEvent");
        }
    }

    #[test]
    fn process_image_broker_request_is_lossless_request_event_not_fulfillment() {
        assert_eq!(
            event_class_of(KlogEventId::ProcessImageBrokerRequest as u32),
            EventClass::Proof
        );
        assert_eq!(
            overflow_policy_of(KlogEventId::ProcessImageBrokerRequest as u32),
            OverflowPolicy::LosslessOrInvalidate
        );
        assert_eq!(
            event_name(KlogEventId::ProcessImageBrokerRequest as u32),
            "ProcessImageBrokerRequest"
        );
    }
}
