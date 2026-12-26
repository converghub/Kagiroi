//! Shared retained-RAM initial export reader for native and VM collectors.
//! Runtime origin, process lifetime, immutable load custody and final cleanup
//! remain with each platform owner. Every result here remains diagnostic.
pub mod aarch64_boot_image;
pub mod backend;
pub mod dawn_backdrop;
pub mod dawn_records;
pub mod hello_hotload;
pub mod locator;
pub mod ppm;
#[cfg(unix)]
pub mod reader;
pub mod validate;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlPageReadErrorKind {
    BackendGenerationInvalid,
    BackendGenerationChanged,
    BackendGenerationCacheExhausted,
    BackendIo,
    LocatorMissing,
    LocatorInvalid,
    LocatorConflict,
    ControlPageAddressInvalid,
    ControlPageReadFailed,
    HeaderInvalid,
    PublicationSequenceOdd,
    PublicationSequenceRegression,
    PublicationSequenceMutation,
    StatusGenerationRegression,
    DynamicSequenceRegression,
    LocatorSequenceAhead,
    SeqlockRetryExhausted,
    StaticBindingInvalid,
    DescriptorBindingMismatch,
    EndpointBindingMismatch,
    AuthorityMismatch,
    DynamicStateInvalid,
    SlotIdentitiesPending,
    DynamicStatusUnpublished,
    StreamInvalidated,
    SlotBitmapMismatch,
    SlotIdentityInvalid,
    SlotSequenceDuplicate,
    PhysicalRangeInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlPageReadError {
    pub kind: ControlPageReadErrorKind,
    pub detail: String,
}

impl ControlPageReadError {
    pub fn new(kind: ControlPageReadErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

impl core::fmt::Display for ControlPageReadError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{:?}: {}", self.kind, self.detail)
    }
}

impl std::error::Error for ControlPageReadError {}

pub type ReadResult<T> = std::result::Result<T, ControlPageReadError>;

/// These adapters supply observations from an already retained runtime owner.
/// They do not grant acceptance, execution authority, or cleanup ownership.
pub trait LoadedInitialExport: Send + Sync {
    fn kernel_sha256(&self) -> [u8; 32];
    fn validate_retained_ram_identity(
        &self,
        actual: (u64, u64, u64, u32, u32, u64),
    ) -> anyhow::Result<()>;
    fn initial_export_anchor_physical_address(&self) -> u64;
    /// Optional fixed object in the verified loaded kernel.
    fn image_replacement_observer_elf(
        &self,
    ) -> Option<&initial_export_authority::InitialExportAuthorityElfV1> {
        None
    }
    fn validate_initial_export_page_owners(
        &self,
        page: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
    ) -> anyhow::Result<()>;
}
pub trait InitialExportExecution: Clone {
    fn initial_export_observation_is_live(&self) -> bool;
    fn initial_export_authority(&self) -> Option<&dyn LoadedInitialExport>;
    fn process_id(&self) -> u32;
    fn process_start_identity_digest(&self) -> [u8; 32];
    fn endpoint_binding_digest(&self) -> [u8; 32];
    fn execution_epoch(&self) -> std::time::Instant;
    fn write_serial_bounded(
        &self,
        payload: &[u8],
        timeout: std::time::Duration,
    ) -> anyhow::Result<()>;
    /// Execute exactly one step of a source-fixed input program through the
    /// runtime owner's own input port. The default owner has no such port.
    fn send_fixed_input_step(
        &self,
        _input: &FixedInputStepV1,
        _timeout: std::time::Duration,
    ) -> anyhow::Result<()> {
        anyhow::bail!("INITIAL_EXPORT_FIXED_INPUT_PORT_UNAVAILABLE")
    }
}

/// One released step of a fixed input program: its index and the exact QMP
/// `input-send-event` argument objects. The program's window derives them from
/// its source-fixed table and, for pointer moves, from the edit-row geometry
/// the guest itself reported; the runtime owner adds nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct FixedInputStepV1 {
    pub step: usize,
    pub batches: Vec<serde_json::Value>,
}

pub const QEMU_AARCH64_GUEST_RAM_BASE: u64 = 0x4000_0000;

pub mod initial_export_stream;

pub mod rooted_io;
pub mod shell_keyboard_input;
pub mod stop_verdict;

pub mod initial_export_authority;

pub trait InitialExportRuntime {
    type Started: InitialExportExecution;
    fn wait_started(
        &self,
        deadline: std::time::Instant,
        stop: &std::sync::atomic::AtomicBool,
    ) -> anyhow::Result<Self::Started>;
}

pub mod audit;

#[cfg(unix)]
pub mod orchestrator_loop;
