use core::cell::Cell;
use core::mem::{align_of, size_of};
use core::str;
use core::sync::atomic::{AtomicU32, AtomicU64};

use crate::capability::CapabilityDomain;
pub use crate::kex_wire::*;
use crate::namespace::NamespaceId;

pub const SPAWN_REQUEST_ABI_V1: u32 = 1;
pub const SPAWN_REQUEST_ABI_V2: u32 = 2;
pub const SPAWN_REQUEST_ABI_V3: u32 = 3;
/// V2 carries one fixed, final opaque private-file consumer capability. The
/// capability is mechanism-only; application policy remains with the producer.
pub const SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1: u32 = 1 << 0;
pub const SPAWN_CONTROL_REQUEST_ABI_V1: u32 = 0x4354_4c31; // 'CTL1'
const HASH_ALG_SHA256: u16 = 1;

pub const SPAWN_RING_MAGIC: u32 = 0x5350_524e; // 'SPRN'
/// Breaking producer-lane transport revision.
///
/// Numeric and source ABI V2 deliberately reject every legacy mixed-producer
/// ring image. No source alias is retained for the removed layout.
pub const SPAWN_RING_VERSION_V2: u32 = 2;
pub const SPAWN_MSG_KIND_REQUEST: u32 = 1;
pub const SPAWN_MSG_KIND_RESPONSE: u32 = 2;
/// Diagnostic progress, never a final SpawnResponseV2.
pub const SPAWN_MSG_KIND_GPU_PROGRESS: u32 = 3;
pub const SPAWN_MSG_KIND_GPU_ARMED: u32 = 4;
/// Atomic failed SpawnResponseV2 prefix followed by FailureObservationV1.
/// Diagnostic only: never a successful spawn, admission, or CPU-service proof.
pub const SPAWN_MSG_KIND_INITIAL_ACTIVATION_FAILURE_V1: u32 = 5;
/// Exact SpawnResponseV2 prefix and the acknowledged LinuxCompat descriptor.
pub const SPAWN_MSG_KIND_LINUX_COMPAT_READY_V1: u32 = 7;
pub const SPAWN_RING_ENTRY_STRIDE_V2: usize = 8 * 1024 * 1024;
pub const SPAWN_RING_ENTRY_COUNT_V2: u32 = 2;

/// OrchestratorOS-owned scratch arena used only while materializing embedded
/// service KEX spawn requests on AArch64. The 64 MiB window is disjoint from
/// every fixed arena mapped into OrchestratorOS. NetworkOS uses the same
/// numerical base for its PCI MMIO alias, which is safe because each libOS has
/// a distinct address space; this constant never authorizes cross-process
/// aliasing.
#[cfg(target_pointer_width = "64")]
pub const SPAWN_BOOTSTRAP_SCRATCH_BASE_UVA_AARCH64: usize = 0x0000_0003_0800_0000;
pub const SPAWN_BOOTSTRAP_SCRATCH_WINDOW_BYTES_AARCH64: usize = 64 * 1024 * 1024;

pub const SPAWN_RING_OWNER_MASK: u32 = 0x0000_000f;
pub const SPAWN_RING_OWNER_PID_SHIFT: u32 = 4;
pub const SPAWN_RING_OWNER_PID_MASK: u32 = 0xffff_fff0;
pub const SPAWN_RING_OWNER_UNKNOWN: u32 = 0;
pub const SPAWN_RING_OWNER_DISPLAYOS: u32 = 1;
pub const SPAWN_RING_OWNER_IOOS: u32 = 2;

#[inline]
pub const fn spawn_ring_owner_flags(owner: u32) -> u32 {
    owner & SPAWN_RING_OWNER_MASK
}

#[inline]
pub const fn spawn_ring_owner_pid_flags(owner: u32, pid: u32) -> u32 {
    spawn_ring_owner_flags(owner)
        | ((pid << SPAWN_RING_OWNER_PID_SHIFT) & SPAWN_RING_OWNER_PID_MASK)
}

#[inline]
pub const fn spawn_ring_entry_owner(flags: u32) -> u32 {
    flags & SPAWN_RING_OWNER_MASK
}

#[inline]
pub const fn spawn_ring_entry_owner_pid(flags: u32) -> u32 {
    (flags & SPAWN_RING_OWNER_PID_MASK) >> SPAWN_RING_OWNER_PID_SHIFT
}

pub const SPAWN_ENTRY_STATUS_EMPTY: u32 = 0;
pub const SPAWN_ENTRY_STATUS_READY: u32 = 1;
pub const SPAWN_ENTRY_STATUS_RESERVED: u32 = 2;
pub const SPAWN_ENTRY_STATUS_CONSUMING: u32 = 3;
pub const SPAWN_ENTRY_STATUS_INVALIDATED: u32 = 4;

pub const SPAWN_RESP_STATUS_OK: u32 = 0;
pub const SPAWN_RESP_STATUS_DENIED: u32 = 1;
pub const SPAWN_RESP_STATUS_INVALID: u32 = 2;
pub const SPAWN_RESP_STATUS_ERROR: u32 = 3;
pub const SPAWN_RESP_STATUS_TIMEOUT: u32 = 4;

pub const SPAWN_REASON_NONE: u32 = 0;
pub const SPAWN_REASON_BAD_REQUEST: u32 = 1;
pub const SPAWN_REASON_BAD_IMAGE: u32 = 2;
pub const SPAWN_REASON_BAD_INTEGRITY: u32 = 3;
pub const SPAWN_REASON_POLICY_DENY: u32 = 4;
pub const SPAWN_REASON_INTERNAL: u32 = 5;
/// A bounded table the child needs (such as its runqueue slot) is full. The
/// request is refused before the Kernel creates anything, so it may succeed
/// once another process exits.
pub const SPAWN_REASON_RESOURCE_EXHAUSTED: u32 = 6;

pub const SPAWN_CTRL_OP_MARK_SPAWNED: u32 = 1;
pub const SPAWN_CTRL_OP_HEARTBEAT: u32 = 2;
pub const SPAWN_CTRL_OP_ORCH_EVENT: u32 = 3;
pub const SPAWN_CTRL_OP_GRANT_REQ_DOORBELL: u32 = 4;
/// Bind one explicitly tracked spawn to a registered kernel LogSink.
///
/// The control packet and the matching spawn request carry the same trace id.
/// Only entries carrying the DisplayOS transport-owner label may use this
/// operation, and the binding is consumed exactly once by OrchestratorOS before
/// creating the child process. Strict paths carry a kernel-issued,
/// owner/generation-bound LogSink capability in the V2 payload.
pub const SPAWN_CTRL_OP_BIND_STDOUT_SINK: u32 = 5;
/// Exact-build MMIO receiver report; data selectors only, no new capability.
pub const SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT: u32 = 6;
/// Power off or restart the machine. The control request carries the
/// `MACHINE_POWER_OP_*` in `node`, zero in `pid`, and in `reserved0/1` the
/// monotonic time (ms, low word first) after which it is no longer wanted.
/// A performed request ends the machine, so only a refusal is ever answered.
pub const SPAWN_CTRL_OP_MACHINE_POWER: u32 = 7;
/// Experimental (`WAYLAND_SESSION_FLAG_CHANNEL_V1`): DisplayOS binds the
/// capability tokens of the Wayland channel pages it delegated to the creator
/// to the spawn request with the same trace id. The creator holds the
/// delegated pages but cannot claim them (claim returns only an owner's own
/// token), so the tokens travel here, in a typed payload, never in the spawn
/// request or the child's environment. Consumed exactly once.
pub const SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1: u32 = 8;
/// Read the creator's protected LinuxCompat handoff state. Creates no process.
pub const SPAWN_CTRL_OP_LINUX_COMPAT_READY_V1: u32 = 9;
const MACHINE_POWER_REFUSAL_BASE: u32 = 0x5057_0000; // 'PW'
/// Response reason of a refused power request, and the errno it carries.
pub const fn machine_power_refusal_reason(errno: isize) -> u32 {
    MACHINE_POWER_REFUSAL_BASE | (errno as u32 & 0xffff)
}
pub const fn machine_power_refusal_errno(reason: u32) -> Option<isize> {
    if reason & 0xffff_0000 == MACHINE_POWER_REFUSAL_BASE {
        Some((reason & 0xffff) as isize)
    } else {
        None
    }
}
/// Trace ids carrying this bit require a preceding stdout-sink binding control
/// packet.  Existing untracked spawn trace ids keep the bit clear.
pub const SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED: u64 = 1 << 63;
pub const SPAWN_TRACE_ID_VALUE_MASK: u64 = !SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED;
pub const SPAWN_CTRL_NODE_STORAGE: u32 = 1;
pub const SPAWN_CTRL_NODE_DISPLAY_CORE: u32 = 2;
pub const SPAWN_CTRL_NODE_DISPLAY_INTERACTIVE: u32 = 3;
pub const SPAWN_CTRL_NODE_WAYLAND_SESSION: u32 = 4;
pub const SPAWN_CTRL_NODE_NETWORK: u32 = 5;
pub const SPAWN_CTRL_NODE_DIAGNOSTICS: u32 = 6;
pub const SPAWN_CTRL_NODE_AGENTWORKSPACEOS_BROKER: u32 = 7;
pub const SPAWN_CTRL_EVENT_STORAGE_PHASE: u32 = 1;
pub const SPAWN_CTRL_EVENT_STORAGE_READY: u32 = 2;
pub const SPAWN_CTRL_EVENT_IDENTIFY_COMPLETE: u32 = 3;
pub const SPAWN_CTRL_EVENT_MOUNT_COMPLETE: u32 = 4;
pub const SPAWN_CTRL_EVENT_RUNTIME_UNLOCKED: u32 = 5;
pub const SPAWN_CTRL_EVENT_FAILURE: u32 = 6;
pub const SPAWN_CTRL_EVENT_RECOVERY_START: u32 = 7;
pub const SPAWN_CTRL_EVENT_RECOVERY_COMPLETE: u32 = 8;

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeId(pub u32);

impl RuntimeId {
    pub const NATIVE: RuntimeId = RuntimeId(0);
    pub const LINUX: RuntimeId = RuntimeId(1);
    pub const WINDOWS: RuntimeId = RuntimeId(2);
    pub const WASI: RuntimeId = RuntimeId(3);
    pub const CUSTOM: RuntimeId = RuntimeId(0xFF);
}

impl Default for RuntimeId {
    fn default() -> Self {
        RuntimeId::NATIVE
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageKind(pub u32);

impl ImageKind {
    pub const KEX: ImageKind = ImageKind(1);
    pub const ELF: ImageKind = ImageKind(2);
    pub const PE: ImageKind = ImageKind(3);
    pub const OCI: ImageKind = ImageKind(4);
}

impl Default for ImageKind {
    fn default() -> Self {
        ImageKind::KEX
    }
}

/// `ImageRefV1.data` carries a NUL-free guest path instead of embedded image bytes.
///
/// This is a bounded image transport contract, not a proof boundary by itself:
/// callers must still bind the referenced file through the integrity policy.
pub const IMAGE_REF_FLAG_PATH_REF: u32 = 1 << 0;
pub const IMAGE_REF_FLAGS_KNOWN_MASK: u32 = IMAGE_REF_FLAG_PATH_REF;
/// V3-only explicit OCI source envelope. Parsing this flag does not admit
/// its source, namespace, executable or launch policy; libOS owns admission.
pub const IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1: u32 = 1 << 1;
const IMAGE_REF_FLAGS_V3_KNOWN_MASK: u32 =
    IMAGE_REF_FLAGS_KNOWN_MASK | IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AbiStr {
    pub off: u32,
    pub len: u32,
}

impl AbiStr {
    pub const fn empty() -> Self {
        Self { off: 0, len: 0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AbiSlice<T> {
    pub off: u32,
    pub len: u32,
    _marker: core::marker::PhantomData<T>,
}

impl<T> AbiSlice<T> {
    pub const fn empty() -> Self {
        Self {
            off: 0,
            len: 0,
            _marker: core::marker::PhantomData,
        }
    }

    pub const fn new(off: u32, len: u32) -> Self {
        Self {
            off,
            len,
            _marker: core::marker::PhantomData,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageRefV1 {
    pub kind: ImageKind,
    pub flags: u32,
    pub data: AbiSlice<u8>,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryKind(pub u32);

impl EntryKind {
    pub const NATIVE: EntryKind = EntryKind(0);
    pub const LIBOS: EntryKind = EntryKind(1);
    pub const SERVER: EntryKind = EntryKind(2);
}

impl Default for EntryKind {
    fn default() -> Self {
        EntryKind::LIBOS
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntryPolicyV1 {
    pub kind: EntryKind,
    pub flags: u32,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventRingKind(pub u32);

impl EventRingKind {
    pub const RING_V1_PTRLEN: EventRingKind = EventRingKind(1);
    pub const RING_V2_UVA3: EventRingKind = EventRingKind(2);
}

impl Default for EventRingKind {
    fn default() -> Self {
        EventRingKind::RING_V1_PTRLEN
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventRingSpecV1 {
    pub kind: EventRingKind,
    pub flags: u32,
    pub ring_ptr: u64,
    pub ring_len: u32,
    pub reserved0: u32,
    pub uva3: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DomainPolicyV1 {
    pub entry: EntryPolicyV1,
    pub event_rings: AbiSlice<EventRingSpecV1>,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BudgetSpecV1 {
    pub cpu_weight: u32,
    pub cpu_max_usec: u32,
    pub mem_bytes: u64,
    pub io_bytes_per_sec: u64,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapSpecV1 {
    pub res_id: u32,
    pub rights: u32,
    pub domain: CapabilityDomain,
    pub flags: u16,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapsPolicyV1 {
    pub flags: u32,
    pub required: AbiSlice<CapSpecV1>,
    pub optional: AbiSlice<CapSpecV1>,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootFsKind(pub u32);

impl RootFsKind {
    pub const NONE: RootFsKind = RootFsKind(0);
    pub const PATH: RootFsKind = RootFsKind(1);
}

impl Default for RootFsKind {
    fn default() -> Self {
        RootFsKind::NONE
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RootFsSpecV1 {
    pub kind: RootFsKind,
    pub flags: u32,
    pub source: AbiStr,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MountKind(pub u32);

impl MountKind {
    pub const NONE: MountKind = MountKind(0);
    pub const BIND: MountKind = MountKind(1);
    pub const TMPFS: MountKind = MountKind(2);
    pub const PROC: MountKind = MountKind(3);
}

impl Default for MountKind {
    fn default() -> Self {
        MountKind::NONE
    }
}

pub const MOUNT_FLAG_RO: u32 = 1 << 0;
pub const MOUNT_FLAG_NOEXEC: u32 = 1 << 1;
pub const MOUNT_FLAG_NOSUID: u32 = 1 << 2;
pub const MOUNT_FLAG_NODEV: u32 = 1 << 3;
pub const MOUNT_FLAG_RELATIME: u32 = 1 << 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MountSpecV1 {
    pub kind: u32,
    pub flags: u32,
    pub source: AbiStr,
    pub target: AbiStr,
    pub fstype: AbiStr,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RootFsSpecV2 {
    pub kind: RootFsKind,
    pub flags: u32,
    pub source: AbiStr,
    pub options: AbiStr,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MountSpecV2 {
    pub kind: MountKind,
    pub flags: u32,
    pub source: AbiStr,
    pub target: AbiStr,
    pub fstype: AbiStr,
    pub options: AbiStr,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppRuntimeProfile(pub u32);

impl AppRuntimeProfile {
    pub const NONE: AppRuntimeProfile = AppRuntimeProfile(0);
    pub const GTK4_STRICT: AppRuntimeProfile = AppRuntimeProfile(1);
    pub const GTK4_RELAXED: AppRuntimeProfile = AppRuntimeProfile(2);
}

impl Default for AppRuntimeProfile {
    fn default() -> Self {
        AppRuntimeProfile::NONE
    }
}

pub const WAYLAND_SESSION_FLAG_REQUIRED: u32 = 1 << 0;
/// Experimental: the requester connects this app's Wayland session through
/// shared-page rings instead of AF_UNIX. The request then carries exactly
/// [`WAYLAND_CHANNEL_PAGES_V1`] optional capability specs marked
/// [`CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1`]: pages the requester allocated,
/// formatted and granted to the creator. The creator maps them, in order, at
/// [`WAYLAND_CHANNEL_CHILD_UVA_V1`] in the child before it runs.
pub const WAYLAND_SESSION_FLAG_CHANNEL_V1: u32 = 1 << 1;
pub const WAYLAND_SESSION_FLAGS_KNOWN_MASK: u32 =
    WAYLAND_SESSION_FLAG_REQUIRED | WAYLAND_SESSION_FLAG_CHANNEL_V1;
/// Marks a [`CapSpecV1`] as one page of the Wayland channel (not a manifest
/// capability of the image).
pub const CAP_SPEC_FLAG_WAYLAND_CHANNEL_PAGE_V1: u16 = 1 << 0;
/// Two rings of two pages each, then one pool page. The requester (the
/// compositor) sends on pages 0-1 and receives on pages 2-3; page 4 is the
/// wl_shm pool the client draws into.
pub const WAYLAND_CHANNEL_PAGES_V1: usize = 5;
pub const WAYLAND_CHANNEL_RING_BYTES_V1: usize = 2 * 4096;
pub const WAYLAND_CHANNEL_POOL_PAGE_V1: usize = 4;
/// Capability record kind meaning "this channel's pool page" (the record
/// names no other resource).
pub const WAYLAND_CHANNEL_RECORD_POOL_V1: u32 = 1;

#[cfg(target_arch = "aarch64")]
pub const WAYLAND_CHANNEL_CHILD_UVA_V1: u64 = 0x0000_0003_3401_0000;
#[cfg(not(target_arch = "aarch64"))]
pub const WAYLAND_CHANNEL_CHILD_UVA_V1: u64 = 0x0000_6FFF_6001_0000;
pub const WAYLAND_SESSION_EXT_RESERVED0_APP_SOCKET_OVERRIDE: u32 = 1 << 0;
pub const WAYLAND_SESSION_RESERVED0_ALLOWED_MASK: u32 =
    WAYLAND_SESSION_EXT_RESERVED0_APP_SOCKET_OVERRIDE;
pub const DBUS_POLICY_FLAG_INTERNAL_BUS: u32 = 1 << 0;
pub const PORTAL_POLICY_FLAG_BRIDGE: u32 = 1 << 0;
pub const IME_POLICY_FLAG_ENABLED: u32 = 1 << 0;

pub const APP_PACKAGE_STORE_NONE: u32 = 0;
pub const APP_PACKAGE_STORE_NIX: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaylandSessionSpec {
    pub flags: u32,
    pub socket_name: AbiStr,
    pub app_id: AbiStr,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DbusPolicySpec {
    pub flags: u32,
    pub allow_services: AbiSlice<AbiStr>,
    pub deny_services: AbiSlice<AbiStr>,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortalPolicySpec {
    pub flags: u32,
    pub allowed_interfaces: AbiSlice<AbiStr>,
    pub reserved0: u32,
    pub reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImePolicySpec {
    pub flags: u32,
    pub method: AbiStr,
    pub reserved0: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppPackageRef {
    pub store_kind: u32,
    pub flags: u32,
    pub app_id: AbiStr,
    pub ref_name: AbiStr,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntegrityPolicy(pub u32);

impl IntegrityPolicy {
    pub const ALLOW_UNSIGNED: IntegrityPolicy = IntegrityPolicy(0);
    pub const REQUIRE_HASH: IntegrityPolicy = IntegrityPolicy(1);
    pub const REQUIRE_HASH_AND_SIG: IntegrityPolicy = IntegrityPolicy(2);
}

impl Default for IntegrityPolicy {
    fn default() -> Self {
        IntegrityPolicy::ALLOW_UNSIGNED
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IntegritySpecV1 {
    pub policy: IntegrityPolicy,
    pub hash_alg: u16,
    pub flags: u16,
    pub hash: AbiSlice<u8>,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SandboxServiceKind(pub u32);

impl SandboxServiceKind {
    pub const USER: SandboxServiceKind = SandboxServiceKind(0);
    pub const DISPLAY: SandboxServiceKind = SandboxServiceKind(1);
    pub const STORAGE: SandboxServiceKind = SandboxServiceKind(2);
    pub const NETWORK: SandboxServiceKind = SandboxServiceKind(3);
    pub const DIAGNOSTICS: SandboxServiceKind = SandboxServiceKind(4);
    /// Dynamic, policy-owned AgentWorkspaceOS process-image broker service.
    /// Unlike reserved boot services, this role receives a generation-bearing
    /// dynamic PID and an exact OrchestratorOS initial-image plan.
    pub const AGENTWORKSPACEOS_BROKER: SandboxServiceKind = SandboxServiceKind(5);

    pub const fn is_known(self) -> bool {
        matches!(
            self,
            Self::USER
                | Self::DISPLAY
                | Self::STORAGE
                | Self::NETWORK
                | Self::DIAGNOSTICS
                | Self::AGENTWORKSPACEOS_BROKER
        )
    }
}

impl Default for SandboxServiceKind {
    fn default() -> Self {
        SandboxServiceKind::USER
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandboxSpecV1 {
    pub flags: u32,
    pub service_kind: SandboxServiceKind,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnRequestV1 {
    pub abi_version: u32,
    pub flags: u32,
    pub total_len: u32,
    pub reserved0: u32,
    pub runtime: RuntimeId,
    pub image: ImageRefV1,
    pub argv: AbiSlice<AbiStr>,
    pub env: AbiSlice<AbiStr>,
    pub cwd: AbiStr,
    pub domain: DomainPolicyV1,
    pub caps: CapsPolicyV1,
    pub budget: BudgetSpecV1,
    pub rootfs: RootFsSpecV1,
    pub mounts: AbiSlice<MountSpecV1>,
    pub integrity: IntegritySpecV1,
    pub sandbox: SandboxSpecV1,
    pub namespace_hint: NamespaceId,
    pub reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnRequestV2 {
    pub abi_version: u32,
    pub flags: u32,
    pub total_len: u32,
    pub reserved0: u32,
    pub runtime: RuntimeId,
    pub image: ImageRefV1,
    pub argv: AbiSlice<AbiStr>,
    pub env: AbiSlice<AbiStr>,
    pub cwd: AbiStr,
    pub domain: DomainPolicyV1,
    pub caps: CapsPolicyV1,
    pub budget: BudgetSpecV1,
    pub rootfs: RootFsSpecV2,
    pub mounts: AbiSlice<MountSpecV2>,
    pub integrity: IntegritySpecV1,
    pub sandbox: SandboxSpecV1,
    pub namespace_hint: NamespaceId,
    pub reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnRequestV3 {
    pub abi_version: u32,
    pub flags: u32,
    pub total_len: u32,
    pub reserved0: u32,
    pub runtime: RuntimeId,
    pub image: ImageRefV1,
    pub argv: AbiSlice<AbiStr>,
    pub env: AbiSlice<AbiStr>,
    pub cwd: AbiStr,
    pub domain: DomainPolicyV1,
    pub caps: CapsPolicyV1,
    pub budget: BudgetSpecV1,
    pub rootfs: RootFsSpecV2,
    pub mounts: AbiSlice<MountSpecV2>,
    pub integrity: IntegritySpecV1,
    pub sandbox: SandboxSpecV1,
    pub namespace_hint: NamespaceId,
    pub reserved1: u32,
    pub runtime_profile: AppRuntimeProfile,
    pub wayland: WaylandSessionSpec,
    pub dbus: DbusPolicySpec,
    pub portal: PortalPolicySpec,
    pub ime: ImePolicySpec,
    pub package_ref: AppPackageRef,
}

/// SpawnRequest producer-laned ring header (shared memory + doorbell).
#[repr(C)]
pub struct SpawnRingHeaderV2 {
    pub magic: u32,
    pub version: u32,
    pub entry_count: u32,
    pub entry_stride: u32,
    /// DisplayOS lane consumer cursor. Entries for this lane occupy even
    /// physical slots.
    pub head: AtomicU32,
    /// DisplayOS lane producer cursor.
    pub tail: AtomicU32,
    pub seq: AtomicU64,
    pub doorbell_ready: AtomicU32,
    /// Consumer-owned diagnostic projection of the private request endpoint
    /// generation. This shared value never authorizes, binds, orders, accepts,
    /// or rejects a request.
    pub request_endpoint_generation: AtomicU32,
    pub doorbell_packed: u64,
    pub doorbell_mac: u64,
    /// IOOS lane consumer cursor. Entries for this lane occupy odd physical
    /// slots. Paired with `io_tail` to preserve the 64-byte wire layout.
    pub io_head: AtomicU32,
    /// IOOS lane producer cursor.
    pub io_tail: AtomicU32,
}

impl SpawnRingHeaderV2 {
    pub const fn empty() -> Self {
        Self {
            magic: 0,
            version: 0,
            entry_count: 0,
            entry_stride: 0,
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            seq: AtomicU64::new(0),
            doorbell_ready: AtomicU32::new(0),
            request_endpoint_generation: AtomicU32::new(0),
            doorbell_packed: 0,
            doorbell_mac: 0,
            io_head: AtomicU32::new(0),
            io_tail: AtomicU32::new(0),
        }
    }
}

impl Default for SpawnRingHeaderV2 {
    fn default() -> Self {
        Self::empty()
    }
}

/// SpawnRequest producer-laned ring entry header.
#[repr(C)]
pub struct SpawnRingEntryV2 {
    pub status: AtomicU32,
    pub kind: u32,
    pub flags: u32,
    pub seq: u64,
    pub payload_len: u32,
    /// Diagnostic snapshot of the shared endpoint-generation projection.
    /// This field is never an authorization, freshness, replay, or readiness
    /// source.
    pub request_endpoint_generation: u32,
    pub reserved1: u64,
}

impl SpawnRingEntryV2 {
    pub const fn empty() -> Self {
        Self {
            status: AtomicU32::new(SPAWN_ENTRY_STATUS_EMPTY),
            kind: 0,
            flags: 0,
            seq: 0,
            payload_len: 0,
            request_endpoint_generation: 0,
            reserved1: 0,
        }
    }
}

impl Default for SpawnRingEntryV2 {
    fn default() -> Self {
        Self::empty()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnResponseV2 {
    pub status: u32,
    pub reason: u32,
    pub pid: u32,
    pub cap_count: u32,
    pub req_seq: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnControlRequestV1 {
    pub abi_version: u32,
    pub op: u32,
    pub node: u32,
    pub pid: u32,
    pub reserved0: u32,
    pub reserved1: u32,
}

pub const LINUX_COMPAT_READY_WIRE_BYTES_V1: usize = 72;

/// The descriptor recorded by OrchestratorOS after delivery of its exact
/// protected ACK. The enclosing response carries the full PID and request
/// sequence, and the transport owns the request trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxCompatReadyV1 {
    pub binding_generation: u64,
    pub endpoint_role_digest: crate::proof::Digest256,
    pub handoff_digest: crate::proof::Digest256,
}

impl LinuxCompatReadyV1 {
    pub fn is_valid(self) -> bool {
        self.binding_generation != 0
            && !self.endpoint_role_digest.is_zero()
            && !self.handoff_digest.is_zero()
    }

    pub fn encode(self) -> Option<[u8; LINUX_COMPAT_READY_WIRE_BYTES_V1]> {
        if !self.is_valid() {
            return None;
        }
        let mut bytes = [0; LINUX_COMPAT_READY_WIRE_BYTES_V1];
        bytes[..8].copy_from_slice(&self.binding_generation.to_le_bytes());
        bytes[8..40].copy_from_slice(&self.endpoint_role_digest.0);
        bytes[40..].copy_from_slice(&self.handoff_digest.0);
        Some(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; LINUX_COMPAT_READY_WIRE_BYTES_V1] = bytes.try_into().ok()?;
        let ready = Self {
            binding_generation: u64::from_le_bytes(bytes[..8].try_into().ok()?),
            endpoint_role_digest: crate::proof::Digest256(bytes[8..40].try_into().ok()?),
            handoff_digest: crate::proof::Digest256(bytes[40..].try_into().ok()?),
        };
        ready.is_valid().then_some(ready)
    }
}

/// Strict capability-bearing payload for [`SPAWN_CTRL_OP_BIND_STDOUT_SINK`].
///
/// The outer control ABI remains `CTL1`; the exact payload length and the
/// kernel-authenticated capability form one fail-closed contract. `capability`
/// must never be logged or copied into proof artifacts because it contains an
/// authentication MAC.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnStdoutSinkBindRequestV2 {
    pub abi_version: u32,
    pub op: u32,
    pub capability: crate::log::LogSinkCapabilityV1,
    pub spawn_trace_id: u64,
}

const _: [(); 48] = [(); size_of::<SpawnStdoutSinkBindRequestV2>()];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnStdoutSinkBindValidateError {
    BufferTooSmall,
    BadLength,
    BadVersion,
    BadOp,
    InvalidCapability,
    MissingTrace,
    TraceMismatch,
}

/// Strict capability-bearing payload for
/// [`SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1`]. `pages` are the requester's
/// delegated channel pages in channel order; they contain authentication MACs
/// and must never be logged or copied into proof artifacts.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpawnWaylandChannelBindRequestV1 {
    pub abi_version: u32,
    pub op: u32,
    pub spawn_trace_id: u64,
    pub pages: [crate::capability::CapToken; WAYLAND_CHANNEL_PAGES_V1],
}

const _: [(); 16 + 16 * WAYLAND_CHANNEL_PAGES_V1] =
    [(); size_of::<SpawnWaylandChannelBindRequestV1>()];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnWaylandChannelBindValidateError {
    BadLength,
    BadVersion,
    BadOp,
    MissingTrace,
    TraceMismatch,
    InvalidPage,
    DuplicatePage,
}

/// Validates the structure of a Wayland channel binding: exact length,
/// version, operation, the entry's own trace id, and pages that are shared
/// data pages with a MAC, each named once. Authenticity and the holder are
/// left to the Kernel when the creator maps the pages.
pub fn validate_spawn_wayland_channel_bind_request_v1(
    buf: &[u8],
    entry_trace_id: u64,
) -> Result<SpawnWaylandChannelBindRequestV1, SpawnWaylandChannelBindValidateError> {
    use SpawnWaylandChannelBindValidateError as E;
    if buf.len() != size_of::<SpawnWaylandChannelBindRequestV1>() {
        return Err(E::BadLength);
    }
    let req =
        read_unaligned::<SpawnWaylandChannelBindRequestV1>(buf, 0).map_err(|_| E::BadLength)?;
    if req.abi_version != SPAWN_CONTROL_REQUEST_ABI_V1 {
        return Err(E::BadVersion);
    }
    if req.op != SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1 {
        return Err(E::BadOp);
    }
    if req.spawn_trace_id & SPAWN_TRACE_ID_VALUE_MASK == 0 {
        return Err(E::MissingTrace);
    }
    if req.spawn_trace_id != entry_trace_id {
        return Err(E::TraceMismatch);
    }
    let rights = crate::syscall::UnmappedRamModeV1::SharedData.rights();
    for (index, page) in req.pages.iter().enumerate() {
        let (res_id, page_rights, mac) = (page.res_id, page.rights, page.mac);
        if res_id == 0 || page_rights != rights || mac == 0 {
            return Err(E::InvalidPage);
        }
        if req.pages[..index].iter().any(|other| {
            let other_res = other.res_id;
            other_res == res_id
        }) {
            return Err(E::DuplicatePage);
        }
    }
    Ok(req)
}

#[inline]
pub const fn spawn_trace_requires_stdout_sink_binding(trace_id: u64) -> bool {
    (trace_id & SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED) != 0
        && (trace_id & SPAWN_TRACE_ID_VALUE_MASK) != 0
}

/// Validates only the transport-visible structure of a strict LogSink
/// capability binding.  Capability authenticity, current ownership, and
/// generation freshness are intentionally left to the kernel at bind time.
pub fn validate_spawn_stdout_sink_bind_request_v2(
    buf: &[u8],
    entry_trace_id: u64,
) -> Result<SpawnStdoutSinkBindRequestV2, SpawnStdoutSinkBindValidateError> {
    if buf.len() < size_of::<SpawnStdoutSinkBindRequestV2>() {
        return Err(SpawnStdoutSinkBindValidateError::BufferTooSmall);
    }
    if buf.len() != size_of::<SpawnStdoutSinkBindRequestV2>() {
        return Err(SpawnStdoutSinkBindValidateError::BadLength);
    }
    let req = read_unaligned::<SpawnStdoutSinkBindRequestV2>(buf, 0)
        .map_err(|_| SpawnStdoutSinkBindValidateError::BufferTooSmall)?;
    if req.abi_version != SPAWN_CONTROL_REQUEST_ABI_V1 {
        return Err(SpawnStdoutSinkBindValidateError::BadVersion);
    }
    if req.op != SPAWN_CTRL_OP_BIND_STDOUT_SINK {
        return Err(SpawnStdoutSinkBindValidateError::BadOp);
    }
    if !req.capability.is_structurally_valid_strict() {
        return Err(SpawnStdoutSinkBindValidateError::InvalidCapability);
    }
    if !spawn_trace_requires_stdout_sink_binding(req.spawn_trace_id) {
        return Err(SpawnStdoutSinkBindValidateError::MissingTrace);
    }
    if req.spawn_trace_id != entry_trace_id {
        return Err(SpawnStdoutSinkBindValidateError::TraceMismatch);
    }
    Ok(req)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnValidateError {
    BufferTooSmall,
    BadVersion,
    BadTotalLen,
    BadFlags,
    BadAlignment,
    BadRange,
    BadUtf8,
    BadImage,
    BadEventRing,
    BadIntegrity,
    BadOverlap,
}

pub struct SpawnRequestRef<'a> {
    pub header: SpawnRequestV1,
    buf: &'a [u8],
    total_len: usize,
    argv: AbiSlice<AbiStr>,
    env: AbiSlice<AbiStr>,
    mounts: AbiSlice<MountSpecV1>,
    caps_required: AbiSlice<CapSpecV1>,
    caps_optional: AbiSlice<CapSpecV1>,
    image: AbiSlice<u8>,
    event_rings: AbiSlice<EventRingSpecV1>,
    integrity_hash: AbiSlice<u8>,
}

pub struct SpawnRequestRefV2<'a> {
    pub header: SpawnRequestV2,
    buf: &'a [u8],
    total_len: usize,
    argv: AbiSlice<AbiStr>,
    env: AbiSlice<AbiStr>,
    mounts: AbiSlice<MountSpecV2>,
    caps_required: AbiSlice<CapSpecV1>,
    caps_optional: AbiSlice<CapSpecV1>,
    image: AbiSlice<u8>,
    event_rings: AbiSlice<EventRingSpecV1>,
    integrity_hash: AbiSlice<u8>,
    ephemeral_private_file_consumer: Cell<
        Option<crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1>,
    >,
}

impl Drop for SpawnRequestRefV2<'_> {
    fn drop(&mut self) {
        drop(self.ephemeral_private_file_consumer.take());
    }
}

pub struct SpawnRequestRefV3<'a> {
    pub header: SpawnRequestV3,
    buf: &'a [u8],
    total_len: usize,
    argv: AbiSlice<AbiStr>,
    env: AbiSlice<AbiStr>,
    mounts: AbiSlice<MountSpecV2>,
    caps_required: AbiSlice<CapSpecV1>,
    caps_optional: AbiSlice<CapSpecV1>,
    image: AbiSlice<u8>,
    event_rings: AbiSlice<EventRingSpecV1>,
    integrity_hash: AbiSlice<u8>,
    dbus_allow_services: AbiSlice<AbiStr>,
    dbus_deny_services: AbiSlice<AbiStr>,
    portal_allowed_interfaces: AbiSlice<AbiStr>,
}

impl<'a> SpawnRequestRef<'a> {
    pub fn argv(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.argv, self.total_len)
    }

    pub fn env(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.env, self.total_len)
    }

    pub fn mounts(&self) -> AbiSliceIter<'a, MountSpecV1> {
        AbiSliceIter::new(self.buf, self.mounts, self.total_len)
    }

    pub fn caps_required(&self) -> AbiSliceIter<'a, CapSpecV1> {
        AbiSliceIter::new(self.buf, self.caps_required, self.total_len)
    }

    pub fn caps_optional(&self) -> AbiSliceIter<'a, CapSpecV1> {
        AbiSliceIter::new(self.buf, self.caps_optional, self.total_len)
    }

    pub fn event_rings(&self) -> AbiSliceIter<'a, EventRingSpecV1> {
        AbiSliceIter::new(self.buf, self.event_rings, self.total_len)
    }

    pub fn image_bytes(&self) -> &'a [u8] {
        self.bytes_slice(self.image)
    }

    pub fn integrity_hash_bytes(&self) -> &'a [u8] {
        self.bytes_slice(self.integrity_hash)
    }

    pub fn str_slice(&self, s: AbiStr) -> &'a str {
        if s.len == 0 {
            return "";
        }
        match slice_range(s.off, s.len, 1, self.total_len) {
            Ok((start, end)) => core::str::from_utf8(&self.buf[start..end]).unwrap_or(""),
            Err(_) => "",
        }
    }

    fn bytes_slice(&self, slice: AbiSlice<u8>) -> &'a [u8] {
        if slice.len == 0 {
            return &[];
        }
        match slice_range(slice.off, slice.len, 1, self.total_len) {
            Ok((start, end)) => &self.buf[start..end],
            Err(_) => {
                debug_assert!(false, "validated slice became invalid");
                &[]
            }
        }
    }
}

impl<'a> SpawnRequestRefV2<'a> {
    pub fn wire_bytes(&self) -> &'a [u8] {
        &self.buf[..self.total_len]
    }

    pub fn argv(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.argv, self.total_len)
    }

    pub fn env(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.env, self.total_len)
    }

    pub fn mounts(&self) -> AbiSliceIter<'a, MountSpecV2> {
        AbiSliceIter::new(self.buf, self.mounts, self.total_len)
    }

    pub fn caps_required(&self) -> AbiSliceIter<'a, CapSpecV1> {
        AbiSliceIter::new(self.buf, self.caps_required, self.total_len)
    }

    pub fn caps_optional(&self) -> AbiSliceIter<'a, CapSpecV1> {
        AbiSliceIter::new(self.buf, self.caps_optional, self.total_len)
    }

    pub fn event_rings(&self) -> AbiSliceIter<'a, EventRingSpecV1> {
        AbiSliceIter::new(self.buf, self.event_rings, self.total_len)
    }

    pub fn image_bytes(&self) -> &'a [u8] {
        self.bytes_slice(self.image)
    }

    pub fn integrity_hash_bytes(&self) -> &'a [u8] {
        self.bytes_slice(self.integrity_hash)
    }

    /// The validated V2 envelope after any one-shot authority trailer has
    /// moved into semantic custody and been erased from transport storage.
    pub fn validated_payload(&self) -> &'a [u8] {
        &self.buf[..self.total_len]
    }

    /// Linear consumer-permit handoff. Owner authority never enters a spawn
    /// request, and no POD permit escapes this method.
    pub fn take_owned_ephemeral_private_file_consumer(
        &self,
    ) -> Option<crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1>
    {
        self.ephemeral_private_file_consumer.take()
    }

    pub fn str_slice(&self, s: AbiStr) -> &'a str {
        if s.len == 0 {
            return "";
        }
        match slice_range(s.off, s.len, 1, self.total_len) {
            Ok((start, end)) => core::str::from_utf8(&self.buf[start..end]).unwrap_or(""),
            Err(_) => "",
        }
    }

    fn bytes_slice(&self, slice: AbiSlice<u8>) -> &'a [u8] {
        if slice.len == 0 {
            return &[];
        }
        match slice_range(slice.off, slice.len, 1, self.total_len) {
            Ok((start, end)) => &self.buf[start..end],
            Err(_) => {
                debug_assert!(false, "validated slice became invalid");
                &[]
            }
        }
    }
}

impl<'a> SpawnRequestRefV3<'a> {
    pub fn argv(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.argv, self.total_len)
    }

    pub fn env(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.env, self.total_len)
    }

    pub fn mounts(&self) -> AbiSliceIter<'a, MountSpecV2> {
        AbiSliceIter::new(self.buf, self.mounts, self.total_len)
    }

    pub fn caps_required(&self) -> AbiSliceIter<'a, CapSpecV1> {
        AbiSliceIter::new(self.buf, self.caps_required, self.total_len)
    }

    pub fn caps_optional(&self) -> AbiSliceIter<'a, CapSpecV1> {
        AbiSliceIter::new(self.buf, self.caps_optional, self.total_len)
    }

    pub fn event_rings(&self) -> AbiSliceIter<'a, EventRingSpecV1> {
        AbiSliceIter::new(self.buf, self.event_rings, self.total_len)
    }

    pub fn dbus_allow_services(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.dbus_allow_services, self.total_len)
    }

    pub fn dbus_deny_services(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.dbus_deny_services, self.total_len)
    }

    pub fn portal_allowed_interfaces(&self) -> AbiSliceIter<'a, AbiStr> {
        AbiSliceIter::new(self.buf, self.portal_allowed_interfaces, self.total_len)
    }

    pub fn image_bytes(&self) -> &'a [u8] {
        self.bytes_slice(self.image)
    }

    pub fn integrity_hash_bytes(&self) -> &'a [u8] {
        self.bytes_slice(self.integrity_hash)
    }

    pub fn str_slice(&self, s: AbiStr) -> &'a str {
        if s.len == 0 {
            return "";
        }
        match slice_range(s.off, s.len, 1, self.total_len) {
            Ok((start, end)) => core::str::from_utf8(&self.buf[start..end]).unwrap_or(""),
            Err(_) => "",
        }
    }

    fn bytes_slice(&self, slice: AbiSlice<u8>) -> &'a [u8] {
        if slice.len == 0 {
            return &[];
        }
        match slice_range(slice.off, slice.len, 1, self.total_len) {
            Ok((start, end)) => &self.buf[start..end],
            Err(_) => {
                debug_assert!(false, "validated slice became invalid");
                &[]
            }
        }
    }
}

pub struct AbiSliceIter<'a, T> {
    buf: &'a [u8],
    off: usize,
    len: usize,
    idx: usize,
    _marker: core::marker::PhantomData<T>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    start: usize,
    end: usize,
}

fn ranges_overlap(a: Range, b: Range) -> bool {
    a.start < b.end && b.start < a.end
}

fn validate_no_overlapping_ranges<const N: usize>(
    ranges: &[Option<Range>; N],
) -> Result<(), SpawnValidateError> {
    for (i, a) in ranges.iter().enumerate() {
        let Some(a) = *a else { continue };
        for b in ranges.iter().skip(i + 1).flatten() {
            if ranges_overlap(a, *b) {
                return Err(SpawnValidateError::BadOverlap);
            }
        }
    }
    Ok(())
}

fn range_for_slice<T>(
    slice: AbiSlice<T>,
    total_len: usize,
) -> Result<Option<Range>, SpawnValidateError> {
    if slice.len == 0 {
        return Ok(None);
    }
    let (start, end) = slice_range(slice.off, slice.len, size_of::<T>(), total_len)?;
    Ok(Some(Range { start, end }))
}

impl<'a, T: Copy> AbiSliceIter<'a, T> {
    fn new(buf: &'a [u8], slice: AbiSlice<T>, total_len: usize) -> Self {
        let len = slice.len as usize;
        let off = slice.off as usize;
        if len == 0 {
            return Self {
                buf,
                off: 0,
                len: 0,
                idx: 0,
                _marker: core::marker::PhantomData,
            };
        }
        let expected_bytes = len.saturating_mul(size_of::<T>());
        debug_assert!(off < total_len);
        debug_assert!(off + expected_bytes <= total_len);
        Self {
            buf,
            off,
            len,
            idx: 0,
            _marker: core::marker::PhantomData,
        }
    }
}

impl<'a, T: Copy> Iterator for AbiSliceIter<'a, T> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        if self.idx >= self.len {
            return None;
        }
        let elem_size = size_of::<T>();
        let off = self.off + (self.idx * elem_size);
        self.idx += 1;
        let value = read_unaligned::<T>(self.buf, off).ok()?;
        Some(value)
    }
}

fn slice_range(
    off: u32,
    len: u32,
    elem_size: usize,
    total_len: usize,
) -> Result<(usize, usize), SpawnValidateError> {
    let off = off as usize;
    let len = len as usize;
    let bytes = len
        .checked_mul(elem_size)
        .ok_or(SpawnValidateError::BadRange)?;
    let end = off.checked_add(bytes).ok_or(SpawnValidateError::BadRange)?;
    if end > total_len {
        return Err(SpawnValidateError::BadRange);
    }
    Ok((off, end))
}

fn read_unaligned<T: Copy>(buf: &[u8], off: usize) -> Result<T, SpawnValidateError> {
    if off + size_of::<T>() > buf.len() {
        return Err(SpawnValidateError::BadRange);
    }
    let ptr = unsafe { buf.as_ptr().add(off) as *const T };
    Ok(unsafe { core::ptr::read_unaligned(ptr) })
}

fn volatile_zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Moves one fixed-layout, non-`Copy` trailer into linear semantic custody and
/// erases the source before any subsequent validation can fail.
fn read_unaligned_owned_and_zeroize<T>(
    buf: &mut [u8],
    off: usize,
) -> Result<T, SpawnValidateError> {
    let end = off
        .checked_add(size_of::<T>())
        .ok_or(SpawnValidateError::BadRange)?;
    if end > buf.len() {
        return Err(SpawnValidateError::BadRange);
    }
    let ptr = unsafe { buf.as_ptr().add(off).cast::<T>() };
    let value = unsafe { core::ptr::read_unaligned(ptr) };
    volatile_zeroize_bytes(&mut buf[off..end]);
    Ok(value)
}

fn validate_slice<T>(
    _buf: &[u8],
    slice: AbiSlice<T>,
    total_len: usize,
    min_off: usize,
) -> Result<AbiSlice<T>, SpawnValidateError> {
    if slice.len == 0 {
        return Ok(AbiSlice::empty());
    }
    if (slice.off as usize) < min_off {
        return Err(SpawnValidateError::BadRange);
    }
    let (start, _end) = slice_range(slice.off, slice.len, size_of::<T>(), total_len)?;
    if start % align_of::<T>() != 0 {
        return Err(SpawnValidateError::BadAlignment);
    }
    Ok(slice)
}

fn validate_str(
    buf: &[u8],
    s: AbiStr,
    total_len: usize,
    min_off: usize,
) -> Result<&str, SpawnValidateError> {
    if s.len == 0 {
        return Ok("");
    }
    if (s.off as usize) < min_off {
        return Err(SpawnValidateError::BadRange);
    }
    let (start, end) = slice_range(s.off, s.len, 1, total_len)?;
    let bytes = &buf[start..end];
    str::from_utf8(bytes).map_err(|_| SpawnValidateError::BadUtf8)
}

pub fn validate_spawn_request_v1(buf: &[u8]) -> Result<SpawnRequestRef<'_>, SpawnValidateError> {
    if buf.len() < size_of::<SpawnRequestV1>() {
        return Err(SpawnValidateError::BufferTooSmall);
    }
    let hdr = read_unaligned::<SpawnRequestV1>(buf, 0)?;
    if hdr.abi_version != SPAWN_REQUEST_ABI_V1 {
        return Err(SpawnValidateError::BadVersion);
    }
    if hdr.total_len as usize > buf.len() || (hdr.total_len as usize) < size_of::<SpawnRequestV1>()
    {
        return Err(SpawnValidateError::BadTotalLen);
    }
    let total_len = hdr.total_len as usize;
    if hdr.flags != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    if !hdr.sandbox.service_kind.is_known() {
        return Err(SpawnValidateError::BadFlags);
    }

    let payload_min = size_of::<SpawnRequestV1>();
    let argv = validate_slice::<AbiStr>(buf, hdr.argv, total_len, payload_min)?;
    let env = validate_slice::<AbiStr>(buf, hdr.env, total_len, payload_min)?;
    let mounts = validate_slice::<MountSpecV1>(buf, hdr.mounts, total_len, payload_min)?;
    let caps_required =
        validate_slice::<CapSpecV1>(buf, hdr.caps.required, total_len, payload_min)?;
    let caps_optional =
        validate_slice::<CapSpecV1>(buf, hdr.caps.optional, total_len, payload_min)?;
    let event_rings =
        validate_slice::<EventRingSpecV1>(buf, hdr.domain.event_rings, total_len, payload_min)?;

    let image = validate_slice::<u8>(buf, hdr.image.data, total_len, payload_min)?;
    let integrity_hash = validate_slice::<u8>(buf, hdr.integrity.hash, total_len, payload_min)?;
    if hdr.image.kind != ImageKind::KEX
        && hdr.image.kind != ImageKind::ELF
        && hdr.image.kind != ImageKind::PE
    {
        return Err(SpawnValidateError::BadImage);
    }
    if hdr.image.flags != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    let allow_empty_image = image.len == 0
        && hdr.image.kind == ImageKind::KEX
        && matches!(
            hdr.sandbox.service_kind,
            SandboxServiceKind::STORAGE
                | SandboxServiceKind::NETWORK
                | SandboxServiceKind::DIAGNOSTICS
                | SandboxServiceKind::DISPLAY
                | SandboxServiceKind::AGENTWORKSPACEOS_BROKER
        );
    if image.len == 0 && !allow_empty_image {
        return Err(SpawnValidateError::BadImage);
    }

    match hdr.integrity.policy {
        IntegrityPolicy::ALLOW_UNSIGNED
        | IntegrityPolicy::REQUIRE_HASH
        | IntegrityPolicy::REQUIRE_HASH_AND_SIG => {}
        _ => return Err(SpawnValidateError::BadIntegrity),
    }
    if integrity_hash.len == 0 {
        if hdr.integrity.hash_alg != 0 {
            return Err(SpawnValidateError::BadIntegrity);
        }
        if matches!(
            hdr.integrity.policy,
            IntegrityPolicy::REQUIRE_HASH | IntegrityPolicy::REQUIRE_HASH_AND_SIG
        ) && hdr.image.kind != ImageKind::KEX
        {
            return Err(SpawnValidateError::BadIntegrity);
        }
    } else {
        if hdr.integrity.hash_alg != HASH_ALG_SHA256 || integrity_hash.len != 32 {
            return Err(SpawnValidateError::BadIntegrity);
        }
    }

    if event_rings.len > 1 {
        return Err(SpawnValidateError::BadEventRing);
    }

    let mut ranges = [None; 8];
    ranges[0] = range_for_slice::<AbiStr>(argv, total_len)?;
    ranges[1] = range_for_slice::<AbiStr>(env, total_len)?;
    ranges[2] = range_for_slice::<MountSpecV1>(mounts, total_len)?;
    ranges[3] = range_for_slice::<CapSpecV1>(caps_required, total_len)?;
    ranges[4] = range_for_slice::<CapSpecV1>(caps_optional, total_len)?;
    ranges[5] = range_for_slice::<u8>(image, total_len)?;
    ranges[6] = range_for_slice::<EventRingSpecV1>(event_rings, total_len)?;
    ranges[7] = range_for_slice::<u8>(integrity_hash, total_len)?;
    validate_no_overlapping_ranges(&ranges)?;

    let check_str_overlap = |s: AbiStr| -> Result<(), SpawnValidateError> {
        let _ = validate_str(buf, s, total_len, payload_min)?;
        if s.len == 0 {
            return Ok(());
        }
        let (start, end) = slice_range(s.off, s.len, 1, total_len)?;
        let r = Range { start, end };
        for slot in ranges.iter() {
            if let Some(range) = *slot {
                if ranges_overlap(range, r) {
                    return Err(SpawnValidateError::BadOverlap);
                }
            }
        }
        Ok(())
    };

    for s in AbiSliceIter::<AbiStr>::new(buf, argv, total_len) {
        check_str_overlap(s)?;
    }
    for s in AbiSliceIter::<AbiStr>::new(buf, env, total_len) {
        check_str_overlap(s)?;
    }
    check_str_overlap(hdr.cwd)?;
    for m in AbiSliceIter::<MountSpecV1>::new(buf, mounts, total_len) {
        check_str_overlap(m.source)?;
        check_str_overlap(m.target)?;
        check_str_overlap(m.fstype)?;
    }
    for ring in AbiSliceIter::<EventRingSpecV1>::new(buf, event_rings, total_len) {
        match ring.kind {
            EventRingKind::RING_V1_PTRLEN => {
                if ring.ring_len == 0 {
                    return Err(SpawnValidateError::BadEventRing);
                }
            }
            EventRingKind::RING_V2_UVA3 => {}
            _ => return Err(SpawnValidateError::BadEventRing),
        }
    }

    Ok(SpawnRequestRef {
        header: hdr,
        buf,
        total_len,
        argv,
        env,
        mounts,
        caps_required,
        caps_optional,
        image,
        event_rings,
        integrity_hash,
    })
}

/// Validates authority-free V2 payloads. Authority-bearing V2 must use the
/// mutable one-shot entrypoint so its bearer trailer cannot remain replayable.
pub fn validate_spawn_request_v2(buf: &[u8]) -> Result<SpawnRequestRefV2<'_>, SpawnValidateError> {
    validate_spawn_request_v2_with_owned_authority(buf, None)
}

/// Moves an authority-bearing V2 trailer out of owned transport storage,
/// volatile-zeroizes the source immediately, and then validates the envelope.
/// A second parse of the same authority-bearing buffer therefore fails closed.
pub fn validate_spawn_request_v2_owned(
    buf: &mut [u8],
) -> Result<SpawnRequestRefV2<'_>, SpawnValidateError> {
    let ephemeral_private_file_consumer =
        take_spawn_request_v2_ephemeral_private_file_consumer(buf)?;
    validate_spawn_request_v2_with_owned_authority(buf, ephemeral_private_file_consumer)
}

fn take_spawn_request_v2_ephemeral_private_file_consumer(
    buf: &mut [u8],
) -> Result<
    Option<(
        crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        Range,
    )>,
    SpawnValidateError,
> {
    use crate::linux_compat_ephemeral::{
        LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
        LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
    };

    if buf.len() < size_of::<SpawnRequestV2>() {
        return Err(SpawnValidateError::BufferTooSmall);
    }
    let hdr = read_unaligned::<SpawnRequestV2>(buf, 0)?;
    if hdr.abi_version != SPAWN_REQUEST_ABI_V2 {
        return Err(SpawnValidateError::BadVersion);
    }
    if (hdr.flags & SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1) == 0 {
        return Ok(None);
    }
    if hdr.total_len as usize > buf.len() || (hdr.total_len as usize) < size_of::<SpawnRequestV2>()
    {
        // A V2 envelope that claims authority but cannot identify its exact
        // trailer is terminally consumed as a whole.
        volatile_zeroize_bytes(buf);
        return Err(SpawnValidateError::BadTotalLen);
    }

    let total_len = hdr.total_len as usize;
    let trailer_len = size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>();
    let start = match total_len.checked_sub(trailer_len) {
        Some(start) => start,
        None => {
            volatile_zeroize_bytes(&mut buf[..total_len]);
            return Err(SpawnValidateError::BadRange);
        }
    };
    if start < size_of::<SpawnRequestV2>() {
        volatile_zeroize_bytes(&mut buf[..total_len]);
        return Err(SpawnValidateError::BadAlignment);
    }

    let aligned = start % align_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>() == 0;
    let mut source = read_unaligned_owned_and_zeroize::<
        LinuxCompatEphemeralPrivateFileConsumerPermitWireV1,
    >(&mut buf[..total_len], start)?;
    if !aligned {
        return Err(SpawnValidateError::BadAlignment);
    }
    let capability =
        LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1::take_from_wire(&mut source)
            .map_err(|_| SpawnValidateError::BadFlags)?;
    Ok(Some((
        capability,
        Range {
            start,
            end: total_len,
        },
    )))
}

fn validate_spawn_request_v2_with_owned_authority<'a>(
    buf: &'a [u8],
    ephemeral_private_file_consumer: Option<(
        crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileOwnedConsumerPermitV1,
        Range,
    )>,
) -> Result<SpawnRequestRefV2<'a>, SpawnValidateError> {
    if buf.len() < size_of::<SpawnRequestV2>() {
        return Err(SpawnValidateError::BufferTooSmall);
    }
    let hdr = read_unaligned::<SpawnRequestV2>(buf, 0)?;
    if hdr.abi_version != SPAWN_REQUEST_ABI_V2 {
        return Err(SpawnValidateError::BadVersion);
    }
    if hdr.total_len as usize > buf.len() || (hdr.total_len as usize) < size_of::<SpawnRequestV2>()
    {
        return Err(SpawnValidateError::BadTotalLen);
    }
    let total_len = hdr.total_len as usize;
    if (hdr.flags & !SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1) != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    if ((hdr.flags & SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1) != 0)
        != ephemeral_private_file_consumer.is_some()
    {
        return Err(SpawnValidateError::BadFlags);
    }
    if !hdr.sandbox.service_kind.is_known() {
        return Err(SpawnValidateError::BadFlags);
    }

    let payload_min = size_of::<SpawnRequestV2>();
    let argv = validate_slice::<AbiStr>(buf, hdr.argv, total_len, payload_min)?;
    let env = validate_slice::<AbiStr>(buf, hdr.env, total_len, payload_min)?;
    let mounts = validate_slice::<MountSpecV2>(buf, hdr.mounts, total_len, payload_min)?;
    let caps_required =
        validate_slice::<CapSpecV1>(buf, hdr.caps.required, total_len, payload_min)?;
    let caps_optional =
        validate_slice::<CapSpecV1>(buf, hdr.caps.optional, total_len, payload_min)?;
    let event_rings =
        validate_slice::<EventRingSpecV1>(buf, hdr.domain.event_rings, total_len, payload_min)?;

    let image = validate_slice::<u8>(buf, hdr.image.data, total_len, payload_min)?;
    let integrity_hash = validate_slice::<u8>(buf, hdr.integrity.hash, total_len, payload_min)?;
    if hdr.image.kind != ImageKind::KEX
        && hdr.image.kind != ImageKind::ELF
        && hdr.image.kind != ImageKind::PE
        && hdr.image.kind != ImageKind::OCI
    {
        return Err(SpawnValidateError::BadImage);
    }
    if (hdr.image.flags & !IMAGE_REF_FLAGS_KNOWN_MASK) != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    if (hdr.image.flags & IMAGE_REF_FLAG_PATH_REF) != 0 && hdr.image.kind != ImageKind::ELF {
        return Err(SpawnValidateError::BadImage);
    }
    let allow_empty_image = image.len == 0
        && hdr.image.kind == ImageKind::KEX
        && matches!(
            hdr.sandbox.service_kind,
            SandboxServiceKind::STORAGE
                | SandboxServiceKind::NETWORK
                | SandboxServiceKind::DIAGNOSTICS
                | SandboxServiceKind::DISPLAY
                | SandboxServiceKind::AGENTWORKSPACEOS_BROKER
        );
    if image.len == 0 && !allow_empty_image {
        return Err(SpawnValidateError::BadImage);
    }

    match hdr.integrity.policy {
        IntegrityPolicy::ALLOW_UNSIGNED
        | IntegrityPolicy::REQUIRE_HASH
        | IntegrityPolicy::REQUIRE_HASH_AND_SIG => {}
        _ => return Err(SpawnValidateError::BadIntegrity),
    }
    if integrity_hash.len == 0 {
        if hdr.integrity.hash_alg != 0 {
            return Err(SpawnValidateError::BadIntegrity);
        }
        if matches!(
            hdr.integrity.policy,
            IntegrityPolicy::REQUIRE_HASH | IntegrityPolicy::REQUIRE_HASH_AND_SIG
        ) && hdr.image.kind != ImageKind::KEX
        {
            return Err(SpawnValidateError::BadIntegrity);
        }
    } else {
        if hdr.integrity.hash_alg != HASH_ALG_SHA256 || integrity_hash.len != 32 {
            return Err(SpawnValidateError::BadIntegrity);
        }
    }

    if event_rings.len > 1 {
        return Err(SpawnValidateError::BadEventRing);
    }

    let mut ranges = [None; 9];
    ranges[0] = range_for_slice::<AbiStr>(argv, total_len)?;
    ranges[1] = range_for_slice::<AbiStr>(env, total_len)?;
    ranges[2] = range_for_slice::<MountSpecV2>(mounts, total_len)?;
    ranges[3] = range_for_slice::<CapSpecV1>(caps_required, total_len)?;
    ranges[4] = range_for_slice::<CapSpecV1>(caps_optional, total_len)?;
    ranges[5] = range_for_slice::<u8>(image, total_len)?;
    ranges[6] = range_for_slice::<EventRingSpecV1>(event_rings, total_len)?;
    ranges[7] = range_for_slice::<u8>(integrity_hash, total_len)?;
    ranges[8] = ephemeral_private_file_consumer
        .as_ref()
        .map(|(_, range)| *range);
    validate_no_overlapping_ranges(&ranges)?;

    let check_str_overlap = |s: AbiStr| -> Result<(), SpawnValidateError> {
        let _ = validate_str(buf, s, total_len, payload_min)?;
        if s.len == 0 {
            return Ok(());
        }
        let (start, end) = slice_range(s.off, s.len, 1, total_len)?;
        let r = Range { start, end };
        for slot in ranges.iter() {
            if let Some(range) = *slot {
                if ranges_overlap(range, r) {
                    return Err(SpawnValidateError::BadOverlap);
                }
            }
        }
        Ok(())
    };

    for s in AbiSliceIter::<AbiStr>::new(buf, argv, total_len) {
        check_str_overlap(s)?;
    }
    for s in AbiSliceIter::<AbiStr>::new(buf, env, total_len) {
        check_str_overlap(s)?;
    }
    check_str_overlap(hdr.cwd)?;
    check_str_overlap(hdr.rootfs.source)?;
    check_str_overlap(hdr.rootfs.options)?;
    match hdr.rootfs.kind {
        RootFsKind::NONE | RootFsKind::PATH => {}
        _ => return Err(SpawnValidateError::BadFlags),
    }
    let rootfs_known_flags = MOUNT_FLAG_RO
        | MOUNT_FLAG_NOEXEC
        | MOUNT_FLAG_NOSUID
        | MOUNT_FLAG_NODEV
        | MOUNT_FLAG_RELATIME;
    if (hdr.rootfs.flags & !rootfs_known_flags) != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    for m in AbiSliceIter::<MountSpecV2>::new(buf, mounts, total_len) {
        check_str_overlap(m.source)?;
        check_str_overlap(m.target)?;
        check_str_overlap(m.fstype)?;
        check_str_overlap(m.options)?;
        match m.kind {
            MountKind::BIND | MountKind::TMPFS | MountKind::PROC => {}
            _ => return Err(SpawnValidateError::BadFlags),
        }
        let known_flags = MOUNT_FLAG_RO
            | MOUNT_FLAG_NOEXEC
            | MOUNT_FLAG_NOSUID
            | MOUNT_FLAG_NODEV
            | MOUNT_FLAG_RELATIME;
        if (m.flags & !known_flags) != 0 {
            return Err(SpawnValidateError::BadFlags);
        }
    }
    for ring in AbiSliceIter::<EventRingSpecV1>::new(buf, event_rings, total_len) {
        match ring.kind {
            EventRingKind::RING_V1_PTRLEN => {
                if ring.ring_len == 0 {
                    return Err(SpawnValidateError::BadEventRing);
                }
            }
            EventRingKind::RING_V2_UVA3 => {}
            _ => return Err(SpawnValidateError::BadEventRing),
        }
    }

    Ok(SpawnRequestRefV2 {
        header: hdr,
        buf,
        total_len,
        argv: hdr.argv,
        env: hdr.env,
        mounts: hdr.mounts,
        caps_required: hdr.caps.required,
        caps_optional: hdr.caps.optional,
        image: hdr.image.data,
        event_rings: hdr.domain.event_rings,
        integrity_hash: hdr.integrity.hash,
        ephemeral_private_file_consumer: Cell::new(
            ephemeral_private_file_consumer.map(|(capability, _)| capability),
        ),
    })
}

pub fn validate_spawn_request_v3(buf: &[u8]) -> Result<SpawnRequestRefV3<'_>, SpawnValidateError> {
    if buf.len() < size_of::<SpawnRequestV3>() {
        return Err(SpawnValidateError::BufferTooSmall);
    }
    let hdr = read_unaligned::<SpawnRequestV3>(buf, 0)?;
    if hdr.abi_version != SPAWN_REQUEST_ABI_V3 {
        return Err(SpawnValidateError::BadVersion);
    }
    if hdr.total_len as usize > buf.len() || (hdr.total_len as usize) < size_of::<SpawnRequestV3>()
    {
        return Err(SpawnValidateError::BadTotalLen);
    }
    let total_len = hdr.total_len as usize;
    if hdr.flags != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    if !hdr.sandbox.service_kind.is_known() {
        return Err(SpawnValidateError::BadFlags);
    }

    let payload_min = size_of::<SpawnRequestV3>();
    let argv = validate_slice::<AbiStr>(buf, hdr.argv, total_len, payload_min)?;
    let env = validate_slice::<AbiStr>(buf, hdr.env, total_len, payload_min)?;
    let mounts = validate_slice::<MountSpecV2>(buf, hdr.mounts, total_len, payload_min)?;
    let caps_required =
        validate_slice::<CapSpecV1>(buf, hdr.caps.required, total_len, payload_min)?;
    let caps_optional =
        validate_slice::<CapSpecV1>(buf, hdr.caps.optional, total_len, payload_min)?;
    let event_rings =
        validate_slice::<EventRingSpecV1>(buf, hdr.domain.event_rings, total_len, payload_min)?;
    let dbus_allow_services =
        validate_slice::<AbiStr>(buf, hdr.dbus.allow_services, total_len, payload_min)?;
    let dbus_deny_services =
        validate_slice::<AbiStr>(buf, hdr.dbus.deny_services, total_len, payload_min)?;
    let portal_allowed_interfaces =
        validate_slice::<AbiStr>(buf, hdr.portal.allowed_interfaces, total_len, payload_min)?;

    let image = validate_slice::<u8>(buf, hdr.image.data, total_len, payload_min)?;
    let integrity_hash = validate_slice::<u8>(buf, hdr.integrity.hash, total_len, payload_min)?;
    if hdr.image.kind != ImageKind::KEX
        && hdr.image.kind != ImageKind::ELF
        && hdr.image.kind != ImageKind::PE
        && hdr.image.kind != ImageKind::OCI
    {
        return Err(SpawnValidateError::BadImage);
    }
    if (hdr.image.flags & !IMAGE_REF_FLAGS_V3_KNOWN_MASK) != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    if (hdr.image.flags & IMAGE_REF_FLAG_SEALED_KERNEL_OCI_V1) != 0
        && hdr.image.kind != ImageKind::OCI
    {
        return Err(SpawnValidateError::BadImage);
    }
    if (hdr.image.flags & IMAGE_REF_FLAG_PATH_REF) != 0 && hdr.image.kind != ImageKind::ELF {
        return Err(SpawnValidateError::BadImage);
    }
    let allow_empty_image = image.len == 0
        && hdr.image.kind == ImageKind::KEX
        && matches!(
            hdr.sandbox.service_kind,
            SandboxServiceKind::STORAGE
                | SandboxServiceKind::NETWORK
                | SandboxServiceKind::DIAGNOSTICS
                | SandboxServiceKind::DISPLAY
                | SandboxServiceKind::AGENTWORKSPACEOS_BROKER
        );
    if image.len == 0 && !allow_empty_image {
        return Err(SpawnValidateError::BadImage);
    }

    match hdr.integrity.policy {
        IntegrityPolicy::ALLOW_UNSIGNED
        | IntegrityPolicy::REQUIRE_HASH
        | IntegrityPolicy::REQUIRE_HASH_AND_SIG => {}
        _ => return Err(SpawnValidateError::BadIntegrity),
    }
    if integrity_hash.len == 0 {
        if hdr.integrity.hash_alg != 0 {
            return Err(SpawnValidateError::BadIntegrity);
        }
        if matches!(
            hdr.integrity.policy,
            IntegrityPolicy::REQUIRE_HASH | IntegrityPolicy::REQUIRE_HASH_AND_SIG
        ) && hdr.image.kind != ImageKind::KEX
        {
            return Err(SpawnValidateError::BadIntegrity);
        }
    } else if hdr.integrity.hash_alg != HASH_ALG_SHA256 || integrity_hash.len != 32 {
        return Err(SpawnValidateError::BadIntegrity);
    }

    if event_rings.len > 1 {
        return Err(SpawnValidateError::BadEventRing);
    }

    match hdr.runtime_profile {
        AppRuntimeProfile::NONE
        | AppRuntimeProfile::GTK4_STRICT
        | AppRuntimeProfile::GTK4_RELAXED => {}
        _ => return Err(SpawnValidateError::BadFlags),
    }

    if (hdr.wayland.flags & !WAYLAND_SESSION_FLAGS_KNOWN_MASK) != 0
        || (hdr.dbus.flags & !DBUS_POLICY_FLAG_INTERNAL_BUS) != 0
        || (hdr.portal.flags & !PORTAL_POLICY_FLAG_BRIDGE) != 0
        || (hdr.ime.flags & !IME_POLICY_FLAG_ENABLED) != 0
        || (hdr.wayland.reserved0 & !WAYLAND_SESSION_RESERVED0_ALLOWED_MASK) != 0
        || hdr.dbus.reserved0 != 0
        || hdr.portal.reserved0 != 0
        || hdr.portal.reserved1 != 0
        || hdr.ime.reserved0 != 0
        || hdr.package_ref.flags != 0
    {
        return Err(SpawnValidateError::BadFlags);
    }

    if hdr.package_ref.store_kind != APP_PACKAGE_STORE_NONE
        && hdr.package_ref.store_kind != APP_PACKAGE_STORE_NIX
    {
        return Err(SpawnValidateError::BadFlags);
    }
    if hdr.package_ref.store_kind == APP_PACKAGE_STORE_NONE
        && (hdr.package_ref.app_id.len != 0 || hdr.package_ref.ref_name.len != 0)
    {
        return Err(SpawnValidateError::BadFlags);
    }

    let mut ranges = [None; 11];
    ranges[0] = range_for_slice::<AbiStr>(argv, total_len)?;
    ranges[1] = range_for_slice::<AbiStr>(env, total_len)?;
    ranges[2] = range_for_slice::<MountSpecV2>(mounts, total_len)?;
    ranges[3] = range_for_slice::<CapSpecV1>(caps_required, total_len)?;
    ranges[4] = range_for_slice::<CapSpecV1>(caps_optional, total_len)?;
    ranges[5] = range_for_slice::<u8>(image, total_len)?;
    ranges[6] = range_for_slice::<EventRingSpecV1>(event_rings, total_len)?;
    ranges[7] = range_for_slice::<u8>(integrity_hash, total_len)?;
    ranges[8] = range_for_slice::<AbiStr>(dbus_allow_services, total_len)?;
    ranges[9] = range_for_slice::<AbiStr>(dbus_deny_services, total_len)?;
    ranges[10] = range_for_slice::<AbiStr>(portal_allowed_interfaces, total_len)?;
    validate_no_overlapping_ranges(&ranges)?;

    let check_str_overlap = |s: AbiStr| -> Result<(), SpawnValidateError> {
        let _ = validate_str(buf, s, total_len, payload_min)?;
        if s.len == 0 {
            return Ok(());
        }
        let (start, end) = slice_range(s.off, s.len, 1, total_len)?;
        let r = Range { start, end };
        for slot in ranges.iter() {
            if let Some(range) = *slot {
                if ranges_overlap(range, r) {
                    return Err(SpawnValidateError::BadOverlap);
                }
            }
        }
        Ok(())
    };

    for s in AbiSliceIter::<AbiStr>::new(buf, argv, total_len) {
        check_str_overlap(s)?;
    }
    for s in AbiSliceIter::<AbiStr>::new(buf, env, total_len) {
        check_str_overlap(s)?;
    }
    for s in AbiSliceIter::<AbiStr>::new(buf, dbus_allow_services, total_len) {
        check_str_overlap(s)?;
    }
    for s in AbiSliceIter::<AbiStr>::new(buf, dbus_deny_services, total_len) {
        check_str_overlap(s)?;
    }
    for s in AbiSliceIter::<AbiStr>::new(buf, portal_allowed_interfaces, total_len) {
        check_str_overlap(s)?;
    }
    check_str_overlap(hdr.cwd)?;
    check_str_overlap(hdr.rootfs.source)?;
    check_str_overlap(hdr.rootfs.options)?;
    check_str_overlap(hdr.wayland.socket_name)?;
    check_str_overlap(hdr.wayland.app_id)?;
    check_str_overlap(hdr.ime.method)?;
    check_str_overlap(hdr.package_ref.app_id)?;
    check_str_overlap(hdr.package_ref.ref_name)?;
    match hdr.rootfs.kind {
        RootFsKind::NONE | RootFsKind::PATH => {}
        _ => return Err(SpawnValidateError::BadFlags),
    }
    let rootfs_known_flags = MOUNT_FLAG_RO
        | MOUNT_FLAG_NOEXEC
        | MOUNT_FLAG_NOSUID
        | MOUNT_FLAG_NODEV
        | MOUNT_FLAG_RELATIME;
    if (hdr.rootfs.flags & !rootfs_known_flags) != 0 {
        return Err(SpawnValidateError::BadFlags);
    }
    for m in AbiSliceIter::<MountSpecV2>::new(buf, mounts, total_len) {
        check_str_overlap(m.source)?;
        check_str_overlap(m.target)?;
        check_str_overlap(m.fstype)?;
        check_str_overlap(m.options)?;
        match m.kind {
            MountKind::BIND | MountKind::TMPFS | MountKind::PROC => {}
            _ => return Err(SpawnValidateError::BadFlags),
        }
        let known_flags = MOUNT_FLAG_RO
            | MOUNT_FLAG_NOEXEC
            | MOUNT_FLAG_NOSUID
            | MOUNT_FLAG_NODEV
            | MOUNT_FLAG_RELATIME;
        if (m.flags & !known_flags) != 0 {
            return Err(SpawnValidateError::BadFlags);
        }
    }
    for ring in AbiSliceIter::<EventRingSpecV1>::new(buf, event_rings, total_len) {
        match ring.kind {
            EventRingKind::RING_V1_PTRLEN => {
                if ring.ring_len == 0 {
                    return Err(SpawnValidateError::BadEventRing);
                }
            }
            EventRingKind::RING_V2_UVA3 => {}
            _ => return Err(SpawnValidateError::BadEventRing),
        }
    }

    Ok(SpawnRequestRefV3 {
        header: hdr,
        buf,
        total_len,
        argv: hdr.argv,
        env: hdr.env,
        mounts: hdr.mounts,
        caps_required: hdr.caps.required,
        caps_optional: hdr.caps.optional,
        image: hdr.image.data,
        event_rings: hdr.domain.event_rings,
        integrity_hash: hdr.integrity.hash,
        dbus_allow_services: hdr.dbus.allow_services,
        dbus_deny_services: hdr.dbus.deny_services,
        portal_allowed_interfaces: hdr.portal.allowed_interfaces,
    })
}

#[cfg(test)]
mod wayland_channel_bind_tests {
    use super::*;
    use crate::capability::CapToken;

    fn request(trace: u64) -> SpawnWaylandChannelBindRequestV1 {
        let rights = crate::syscall::UnmappedRamModeV1::SharedData.rights();
        let mut pages = [CapToken::default(); WAYLAND_CHANNEL_PAGES_V1];
        for (index, page) in pages.iter_mut().enumerate() {
            *page = CapToken {
                res_id: 0x100 + index as u32,
                rights,
                mac: 0xabc0 + index as u64,
            };
        }
        SpawnWaylandChannelBindRequestV1 {
            abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
            op: SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1,
            spawn_trace_id: trace,
            pages,
        }
    }

    fn bytes(req: &SpawnWaylandChannelBindRequestV1) -> std::vec::Vec<u8> {
        let mut out = std::vec![0u8; size_of::<SpawnWaylandChannelBindRequestV1>()];
        unsafe { core::ptr::write_unaligned(out.as_mut_ptr().cast(), *req) };
        out
    }

    #[test]
    fn a_well_formed_binding_is_accepted_for_its_own_trace() {
        let req = request(7);
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&req), 7),
            Ok(req)
        );
    }

    #[test]
    fn length_version_op_trace_and_pages_are_checked() {
        use SpawnWaylandChannelBindValidateError as E;
        let req = request(7);
        let good = bytes(&req);
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&good[..good.len() - 1], 7),
            Err(E::BadLength)
        );
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&good, 8),
            Err(E::TraceMismatch)
        );
        let mut bad = req;
        bad.abi_version += 1;
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&bad), 7),
            Err(E::BadVersion)
        );
        let mut bad = req;
        bad.op = SPAWN_CTRL_OP_BIND_STDOUT_SINK;
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&bad), 7),
            Err(E::BadOp)
        );
        let mut bad = req;
        bad.spawn_trace_id = 0;
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&bad), 0),
            Err(E::MissingTrace)
        );
        let mut bad = req;
        bad.pages[2].mac = 0;
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&bad), 7),
            Err(E::InvalidPage)
        );
        let mut bad = req;
        bad.pages[1].rights |= 1 << 4;
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&bad), 7),
            Err(E::InvalidPage)
        );
        let mut bad = req;
        bad.pages[3].res_id = bad.pages[0].res_id;
        assert_eq!(
            validate_spawn_wayland_channel_bind_request_v1(&bytes(&bad), 7),
            Err(E::DuplicatePage)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::namespace::NAMESPACE_ROOT;
    use std::vec;
    use std::vec::Vec;

    fn align_up(value: usize, align: usize) -> usize {
        if align == 0 {
            return value;
        }
        (value + align - 1) & !(align - 1)
    }

    fn write_header_unaligned(buf: &mut [u8], hdr: SpawnRequestV1) {
        assert!(buf.len() >= size_of::<SpawnRequestV1>());
        let ptr = buf.as_mut_ptr() as *mut SpawnRequestV1;
        unsafe {
            core::ptr::write_unaligned(ptr, hdr);
        }
    }

    fn write_header_unaligned_v2(buf: &mut [u8], hdr: SpawnRequestV2) {
        assert!(buf.len() >= size_of::<SpawnRequestV2>());
        let ptr = buf.as_mut_ptr() as *mut SpawnRequestV2;
        unsafe {
            core::ptr::write_unaligned(ptr, hdr);
        }
    }

    fn write_header_unaligned_v3(buf: &mut [u8], hdr: SpawnRequestV3) {
        assert!(buf.len() >= size_of::<SpawnRequestV3>());
        let ptr = buf.as_mut_ptr() as *mut SpawnRequestV3;
        unsafe {
            core::ptr::write_unaligned(ptr, hdr);
        }
    }

    fn strict_stdout_sink_capability() -> crate::log::LogSinkCapabilityV1 {
        crate::log::LogSinkCapabilityV1 {
            version: crate::log::LOG_SINK_CAPABILITY_VERSION_V1,
            flags: crate::log::LOG_SINK_CAPABILITY_FLAG_STRICT,
            sink_id: 3,
            owner_pid: 2,
            generation: 7,
            token: crate::capability::CapToken {
                res_id: crate::log::log_sink_resource_id(3, 7),
                rights: crate::log::LOG_SINK_CAPABILITY_REQUIRED_RIGHTS,
                mac: 0x1122_3344_5566_7788,
            },
        }
    }

    fn stdout_sink_bind_payload_v2(req: SpawnStdoutSinkBindRequestV2) -> [u8; 48] {
        assert_eq!(size_of::<SpawnStdoutSinkBindRequestV2>(), 48);
        let mut payload = [0u8; 48];
        unsafe {
            core::ptr::write_unaligned(
                payload.as_mut_ptr().cast::<SpawnStdoutSinkBindRequestV2>(),
                req,
            );
        }
        payload
    }

    #[test]
    fn strict_stdout_sink_bind_requires_exact_capability_and_trace() {
        let trace_id = SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9;
        let req = SpawnStdoutSinkBindRequestV2 {
            abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
            op: SPAWN_CTRL_OP_BIND_STDOUT_SINK,
            capability: strict_stdout_sink_capability(),
            spawn_trace_id: trace_id,
        };
        let payload = stdout_sink_bind_payload_v2(req);
        assert_eq!(
            validate_spawn_stdout_sink_bind_request_v2(&payload, trace_id),
            Ok(req)
        );

        for invalid_capability in [
            crate::log::LogSinkCapabilityV1 {
                generation: 0,
                ..req.capability
            },
            crate::log::LogSinkCapabilityV1 {
                token: crate::capability::CapToken {
                    mac: 0,
                    ..req.capability.token
                },
                ..req.capability
            },
            crate::log::LogSinkCapabilityV1 {
                flags: 0,
                ..req.capability
            },
        ] {
            let invalid = SpawnStdoutSinkBindRequestV2 {
                capability: invalid_capability,
                ..req
            };
            assert_eq!(
                validate_spawn_stdout_sink_bind_request_v2(
                    &stdout_sink_bind_payload_v2(invalid),
                    trace_id
                ),
                Err(SpawnStdoutSinkBindValidateError::InvalidCapability)
            );
        }

        assert_eq!(
            validate_spawn_stdout_sink_bind_request_v2(&payload, trace_id + 1),
            Err(SpawnStdoutSinkBindValidateError::TraceMismatch)
        );
        assert_eq!(
            validate_spawn_stdout_sink_bind_request_v2(&payload[..47], trace_id),
            Err(SpawnStdoutSinkBindValidateError::BufferTooSmall)
        );
    }

    fn minimal_spawn_request(
        total_len: usize,
        image_off: usize,
        image_len: usize,
    ) -> SpawnRequestV1 {
        SpawnRequestV1 {
            abi_version: SPAWN_REQUEST_ABI_V1,
            flags: 0,
            total_len: total_len as u32,
            reserved0: 0,
            runtime: RuntimeId::NATIVE,
            image: ImageRefV1 {
                kind: ImageKind::KEX,
                flags: 0,
                data: AbiSlice::new(image_off as u32, image_len as u32),
            },
            argv: AbiSlice::empty(),
            env: AbiSlice::empty(),
            cwd: AbiStr::empty(),
            domain: DomainPolicyV1 {
                entry: EntryPolicyV1 {
                    kind: EntryKind::LIBOS,
                    flags: 0,
                },
                event_rings: AbiSlice::empty(),
                flags: 0,
                reserved: 0,
            },
            caps: CapsPolicyV1 {
                flags: 0,
                required: AbiSlice::empty(),
                optional: AbiSlice::empty(),
            },
            budget: BudgetSpecV1::default(),
            rootfs: RootFsSpecV1 {
                kind: RootFsKind::NONE,
                flags: 0,
                source: AbiStr::empty(),
            },
            mounts: AbiSlice::empty(),
            integrity: IntegritySpecV1 {
                policy: IntegrityPolicy::default(),
                hash_alg: 0,
                flags: 0,
                hash: AbiSlice::empty(),
            },
            sandbox: SandboxSpecV1 {
                flags: 0,
                service_kind: SandboxServiceKind::USER,
                reserved: 0,
            },
            namespace_hint: NamespaceId::new(NAMESPACE_ROOT),
            reserved1: 0,
        }
    }

    fn minimal_spawn_request_v3(
        total_len: usize,
        image_off: usize,
        image_len: usize,
    ) -> SpawnRequestV3 {
        SpawnRequestV3 {
            abi_version: SPAWN_REQUEST_ABI_V3,
            flags: 0,
            total_len: total_len as u32,
            reserved0: 0,
            runtime: RuntimeId::LINUX,
            image: ImageRefV1 {
                kind: ImageKind::ELF,
                flags: 0,
                data: AbiSlice::new(image_off as u32, image_len as u32),
            },
            argv: AbiSlice::empty(),
            env: AbiSlice::empty(),
            cwd: AbiStr::empty(),
            domain: DomainPolicyV1 {
                entry: EntryPolicyV1 {
                    kind: EntryKind::LIBOS,
                    flags: 0,
                },
                event_rings: AbiSlice::empty(),
                flags: 0,
                reserved: 0,
            },
            caps: CapsPolicyV1 {
                flags: 0,
                required: AbiSlice::empty(),
                optional: AbiSlice::empty(),
            },
            budget: BudgetSpecV1::default(),
            rootfs: RootFsSpecV2 {
                kind: RootFsKind::NONE,
                flags: 0,
                source: AbiStr::empty(),
                options: AbiStr::empty(),
            },
            mounts: AbiSlice::empty(),
            integrity: IntegritySpecV1 {
                policy: IntegrityPolicy::default(),
                hash_alg: 0,
                flags: 0,
                hash: AbiSlice::empty(),
            },
            sandbox: SandboxSpecV1 {
                flags: 0,
                service_kind: SandboxServiceKind::USER,
                reserved: 0,
            },
            namespace_hint: NamespaceId::new(NAMESPACE_ROOT),
            reserved1: 0,
            runtime_profile: AppRuntimeProfile::GTK4_STRICT,
            wayland: WaylandSessionSpec::default(),
            dbus: DbusPolicySpec::default(),
            portal: PortalPolicySpec::default(),
            ime: ImePolicySpec::default(),
            package_ref: AppPackageRef::default(),
        }
    }

    fn minimal_spawn_request_v2(
        total_len: usize,
        image_off: usize,
        image_len: usize,
    ) -> SpawnRequestV2 {
        SpawnRequestV2 {
            abi_version: SPAWN_REQUEST_ABI_V2,
            flags: 0,
            total_len: total_len as u32,
            reserved0: 0,
            runtime: RuntimeId::LINUX,
            image: ImageRefV1 {
                kind: ImageKind::ELF,
                flags: 0,
                data: AbiSlice::new(image_off as u32, image_len as u32),
            },
            argv: AbiSlice::empty(),
            env: AbiSlice::empty(),
            cwd: AbiStr::empty(),
            domain: DomainPolicyV1 {
                entry: EntryPolicyV1 {
                    kind: EntryKind::LIBOS,
                    flags: 0,
                },
                event_rings: AbiSlice::empty(),
                flags: 0,
                reserved: 0,
            },
            caps: CapsPolicyV1 {
                flags: 0,
                required: AbiSlice::empty(),
                optional: AbiSlice::empty(),
            },
            budget: BudgetSpecV1::default(),
            rootfs: RootFsSpecV2 {
                kind: RootFsKind::NONE,
                flags: 0,
                source: AbiStr::empty(),
                options: AbiStr::empty(),
            },
            mounts: AbiSlice::empty(),
            integrity: IntegritySpecV1 {
                policy: IntegrityPolicy::default(),
                hash_alg: 0,
                flags: 0,
                hash: AbiSlice::empty(),
            },
            sandbox: SandboxSpecV1 {
                flags: 0,
                service_kind: SandboxServiceKind::USER,
                reserved: 0,
            },
            namespace_hint: NamespaceId::new(NAMESPACE_ROOT),
            reserved1: 0,
        }
    }

    fn authority_spawn_request_v2(rootfs_flags: u32, tag: [u8; 32]) -> (Vec<u8>, usize) {
        use crate::linux_compat_ephemeral::LinuxCompatEphemeralPrivateFileConsumerPermitWireV1;

        let trailer_off = align_up(
            size_of::<SpawnRequestV2>(),
            align_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>(),
        );
        let total_len =
            trailer_off + size_of::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>();
        let mut buf = vec![0u8; total_len];
        let mut hdr = minimal_spawn_request_v2(total_len, trailer_off, 0);
        hdr.image.kind = ImageKind::KEX;
        hdr.sandbox.service_kind = SandboxServiceKind::NETWORK;
        hdr.rootfs.flags = rootfs_flags;
        hdr.flags = SPAWN_REQUEST_FLAG_EPHEMERAL_PRIVATE_FILE_CONSUMER_V1;
        write_header_unaligned_v2(&mut buf, hdr);
        let wire = LinuxCompatEphemeralPrivateFileConsumerPermitWireV1::new(17, 3, [0x4c; 32], tag);
        unsafe {
            core::ptr::write_unaligned(
                buf.as_mut_ptr()
                    .add(trailer_off)
                    .cast::<LinuxCompatEphemeralPrivateFileConsumerPermitWireV1>(),
                wire,
            );
        }
        (buf, trailer_off)
    }

    #[test]
    fn validate_rejects_too_small_total_len() {
        let header_size = size_of::<SpawnRequestV1>();
        let image_off = align_up(header_size, 8);
        let image_len = 8;
        let total_len = header_size - 1;
        let mut buf = vec![0u8; image_off + image_len];
        let hdr = minimal_spawn_request(total_len, image_off, image_len);
        write_header_unaligned(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v1(&buf),
            Err(SpawnValidateError::BadTotalLen)
        ));
    }

    #[test]
    fn validate_rejects_bad_integrity_hash_len() {
        let header_size = size_of::<SpawnRequestV1>();
        let image_off = align_up(header_size, 8);
        let image_len = 8;
        let hash_off = align_up(image_off + image_len, 8);
        let hash_len = 4;
        let total_len = hash_off + hash_len;
        let mut buf = vec![0u8; total_len];
        buf[image_off..image_off + image_len].fill(0xAB);
        buf[hash_off..hash_off + hash_len].fill(0xCD);
        let mut hdr = minimal_spawn_request(total_len, image_off, image_len);
        hdr.integrity = IntegritySpecV1 {
            policy: IntegrityPolicy::REQUIRE_HASH,
            hash_alg: HASH_ALG_SHA256,
            flags: 0,
            hash: AbiSlice::new(hash_off as u32, hash_len as u32),
        };
        write_header_unaligned(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v1(&buf),
            Err(SpawnValidateError::BadIntegrity)
        ));
    }

    #[test]
    fn validate_rejects_image_overlapping_header() {
        let header_size = size_of::<SpawnRequestV1>();
        let image_off = header_size.saturating_sub(4);
        let image_len = 8;
        let total_len = header_size + image_len;
        let mut buf = vec![0u8; total_len];
        let hdr = minimal_spawn_request(total_len, image_off, image_len);
        write_header_unaligned(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v1(&buf),
            Err(SpawnValidateError::BadRange)
        ));
    }

    #[test]
    fn validate_rejects_overlapping_slices() {
        let header_size = size_of::<SpawnRequestV1>();
        let image_off = align_up(header_size, 8);
        let image_len = 8;
        let total_len = image_off + image_len;
        let mut buf = vec![0u8; total_len];
        let mut hdr = minimal_spawn_request(total_len, image_off, image_len);
        hdr.argv = AbiSlice::new(image_off as u32, 1);
        write_header_unaligned(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v1(&buf),
            Err(SpawnValidateError::BadOverlap)
        ));
    }

    #[test]
    fn validate_all_abis_accept_empty_kex_for_exact_broker_role() {
        let v1_len = align_up(size_of::<SpawnRequestV1>(), 8);
        let mut v1 = vec![0u8; v1_len];
        let mut v1_hdr = minimal_spawn_request(v1_len, v1_len, 0);
        v1_hdr.image.kind = ImageKind::KEX;
        v1_hdr.sandbox.service_kind = SandboxServiceKind::AGENTWORKSPACEOS_BROKER;
        write_header_unaligned(&mut v1, v1_hdr);
        assert!(validate_spawn_request_v1(&v1).is_ok());

        let v2_len = align_up(size_of::<SpawnRequestV2>(), 8);
        let mut v2 = vec![0u8; v2_len];
        let mut v2_hdr = minimal_spawn_request_v2(v2_len, v2_len, 0);
        v2_hdr.image.kind = ImageKind::KEX;
        v2_hdr.sandbox.service_kind = SandboxServiceKind::AGENTWORKSPACEOS_BROKER;
        write_header_unaligned_v2(&mut v2, v2_hdr);
        assert!(validate_spawn_request_v2(&v2).is_ok());

        let v3_len = align_up(size_of::<SpawnRequestV3>(), 8);
        let mut v3 = vec![0u8; v3_len];
        let mut v3_hdr = minimal_spawn_request_v3(v3_len, v3_len, 0);
        v3_hdr.image.kind = ImageKind::KEX;
        v3_hdr.sandbox.service_kind = SandboxServiceKind::AGENTWORKSPACEOS_BROKER;
        write_header_unaligned_v3(&mut v3, v3_hdr);
        assert!(validate_spawn_request_v3(&v3).is_ok());
    }

    #[test]
    fn validate_all_abis_reject_unknown_service_kind() {
        let unknown = SandboxServiceKind(u32::MAX);

        let v1_len = align_up(size_of::<SpawnRequestV1>(), 8) + 1;
        let mut v1 = vec![0xAA; v1_len];
        let mut v1_hdr = minimal_spawn_request(v1_len, v1_len - 1, 1);
        v1_hdr.sandbox.service_kind = unknown;
        write_header_unaligned(&mut v1, v1_hdr);
        assert!(matches!(
            validate_spawn_request_v1(&v1),
            Err(SpawnValidateError::BadFlags)
        ));

        let v2_len = align_up(size_of::<SpawnRequestV2>(), 8) + 1;
        let mut v2 = vec![0xAA; v2_len];
        let mut v2_hdr = minimal_spawn_request_v2(v2_len, v2_len - 1, 1);
        v2_hdr.sandbox.service_kind = unknown;
        write_header_unaligned_v2(&mut v2, v2_hdr);
        assert!(matches!(
            validate_spawn_request_v2(&v2),
            Err(SpawnValidateError::BadFlags)
        ));

        let v3_len = align_up(size_of::<SpawnRequestV3>(), 8) + 1;
        let mut v3 = vec![0xAA; v3_len];
        let mut v3_hdr = minimal_spawn_request_v3(v3_len, v3_len - 1, 1);
        v3_hdr.sandbox.service_kind = unknown;
        write_header_unaligned_v3(&mut v3, v3_hdr);
        assert!(matches!(
            validate_spawn_request_v3(&v3),
            Err(SpawnValidateError::BadFlags)
        ));
    }

    #[test]
    fn validate_rejects_empty_image_for_user() {
        let header_size = size_of::<SpawnRequestV1>();
        let image_off = align_up(header_size, 8);
        let image_len = 0;
        let total_len = image_off + image_len;
        let mut buf = vec![0u8; total_len];
        let mut hdr = minimal_spawn_request(total_len, image_off, image_len);
        hdr.sandbox.service_kind = SandboxServiceKind::USER;
        write_header_unaligned(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v1(&buf),
            Err(SpawnValidateError::BadImage)
        ));
    }

    #[test]
    fn validate_v2_rejects_require_hash_and_sig_without_hash() {
        let header_size = size_of::<SpawnRequestV2>();
        let image_off = align_up(header_size, 8);
        let image_len = 8usize;
        let total_len = image_off + image_len;
        let mut buf = vec![0u8; total_len];
        buf[image_off..image_off + image_len].fill(0xAA);
        let mut hdr = minimal_spawn_request_v2(total_len, image_off, image_len);
        hdr.integrity.policy = IntegrityPolicy::REQUIRE_HASH_AND_SIG;
        write_header_unaligned_v2(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v2(&buf),
            Err(SpawnValidateError::BadIntegrity)
        ));
    }

    #[test]
    fn validate_v2_immutable_path_rejects_consumer_authority() {
        let (buf, _) = authority_spawn_request_v2(0, [0x6a; 32]);
        assert!(matches!(
            validate_spawn_request_v2(&buf),
            Err(SpawnValidateError::BadFlags)
        ));
    }

    #[test]
    fn validate_v2_ephemeral_private_file_authority_is_take_once() {
        let (mut buf, trailer_off) = authority_spawn_request_v2(0, [0x6a; 32]);
        let parsed = validate_spawn_request_v2_owned(&mut buf).expect("valid authority trailer");
        assert!(
            parsed.validated_payload()[trailer_off..]
                .iter()
                .all(|byte| *byte == 0)
        );
        let permit = parsed
            .take_owned_ephemeral_private_file_consumer()
            .expect("owned consumer permit");
        assert_eq!(permit.generation(), 17);
        assert_eq!(permit.epoch(), 3);
        assert_eq!(permit.binding_context(), &[0x4c; 32]);
        assert!(
            parsed
                .take_owned_ephemeral_private_file_consumer()
                .is_none()
        );
        drop(parsed);
        assert!(matches!(
            validate_spawn_request_v2_owned(&mut buf),
            Err(SpawnValidateError::BadFlags)
        ));
    }

    #[test]
    fn validate_v2_rejects_malformed_ephemeral_private_file_authority() {
        let (mut buf, trailer_off) = authority_spawn_request_v2(0, [0; 32]);
        assert!(matches!(
            validate_spawn_request_v2_owned(&mut buf),
            Err(SpawnValidateError::BadFlags)
        ));
        assert!(buf[trailer_off..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn validate_v2_zeroizes_authority_before_later_validation_failure() {
        let (mut buf, trailer_off) = authority_spawn_request_v2(u32::MAX, [0x6a; 32]);
        assert!(matches!(
            validate_spawn_request_v2_owned(&mut buf),
            Err(SpawnValidateError::BadFlags)
        ));
        assert!(buf[trailer_off..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn validate_v3_rejects_require_hash_and_sig_without_hash() {
        let header_size = size_of::<SpawnRequestV3>();
        let image_off = align_up(header_size, 8);
        let image_len = 8usize;
        let total_len = image_off + image_len;
        let mut buf = vec![0u8; total_len];
        buf[image_off..image_off + image_len].fill(0xAA);
        let mut hdr = minimal_spawn_request_v3(total_len, image_off, image_len);
        hdr.integrity.policy = IntegrityPolicy::REQUIRE_HASH_AND_SIG;
        write_header_unaligned_v3(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v3(&buf),
            Err(SpawnValidateError::BadIntegrity)
        ));
    }

    #[test]
    fn validate_v3_rejects_unknown_runtime_profile() {
        let header_size = size_of::<SpawnRequestV3>();
        let image_off = align_up(header_size, 8);
        let image_len = 8usize;
        let total_len = image_off + image_len;
        let mut buf = vec![0u8; total_len];
        buf[image_off..image_off + image_len].fill(0xAA);
        let mut hdr = minimal_spawn_request_v3(total_len, image_off, image_len);
        hdr.runtime_profile = AppRuntimeProfile(999);
        write_header_unaligned_v3(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v3(&buf),
            Err(SpawnValidateError::BadFlags)
        ));
    }

    #[test]
    fn validate_v3_rejects_wayland_reserved0_unknown_bits() {
        let header_size = size_of::<SpawnRequestV3>();
        let image_off = align_up(header_size, 8);
        let image_len = 8usize;
        let total_len = image_off + image_len;
        let mut buf = vec![0u8; total_len];
        buf[image_off..image_off + image_len].fill(0xAA);
        let mut hdr = minimal_spawn_request_v3(total_len, image_off, image_len);
        hdr.wayland.reserved0 = WAYLAND_SESSION_RESERVED0_ALLOWED_MASK | (1u32 << 31);
        write_header_unaligned_v3(&mut buf, hdr);
        assert!(matches!(
            validate_spawn_request_v3(&buf),
            Err(SpawnValidateError::BadFlags)
        ));
    }
}
