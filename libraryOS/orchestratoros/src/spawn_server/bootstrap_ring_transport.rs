use kagiroi_compat_rt as lc;

const MIN_PENDING_RESPONSE_BACKLOG: usize = 8;
const MAX_PENDING_RESPONSES_PER_LANE: usize =
    if (SPAWN_RING_ENTRY_COUNT as usize) * 4 > MIN_PENDING_RESPONSE_BACKLOG {
        (SPAWN_RING_ENTRY_COUNT as usize) * 4
    } else {
        MIN_PENDING_RESPONSE_BACKLOG
    };
const MAX_PENDING_RESPONSES_TOTAL: usize = MAX_PENDING_RESPONSES_PER_LANE * 2;

#[inline]
fn pending_response_backpressure_active(state: &SpawnServerState, lane: SpawnRingLaneV2) -> bool {
    state
        .pending_responses
        .iter()
        .filter(|pending| {
            SpawnRingLaneV2::from_owner_flags(pending.packet.owner_flags) == Some(lane)
        })
        .count()
        >= MAX_PENDING_RESPONSES_PER_LANE
}

// The reserved service kind selects the immutable KEX embedded in Root.
// The request owns only its argv and header; the receiver verifies the KEX.
fn build_bootstrap_request(
    kind: SandboxServiceKind,
    label: &str,
) -> Result<Vec<u8>, SpawnBuildError> {
    let mut request = libos_common::spawn_request::SpawnRequestBuilder::new();
    request.set_sandbox_service(kind).add_arg(label);
    request.build()
}

unsafe fn read_unaligned<T: Copy>(buf: &[u8], off: usize) -> T {
    unsafe {
        let ptr = buf.as_ptr().add(off) as *const T;
        core::ptr::read_unaligned(ptr)
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
fn spawn_ring_entry_offset(idx: u32) -> usize {
    SPAWN_RING_HEADER_BYTES + idx as usize * SPAWN_RING_ENTRY_STRIDE
}

const MAX_CONSUMER_OWNED_SPAWN_PAYLOAD: usize = SPAWN_RING_ENTRY_STRIDE
    - core::mem::size_of::<abi::spawn::SpawnRingEntryV2>()
    - (SPAWN_RING_HEADER_BYTES % SPAWN_RING_PAGE_SIZE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnRequestBindingError {
    PayloadTooLarge,
    PayloadSnapshotUnavailable,
    EndpointUnbound,
    EndpointBinding,
    EndpointBindFailed,
    EndpointOutcomeUnknown,
    EndpointLeaseInvalid,
    PrivateSequenceExhausted,
}

impl SpawnRequestBindingError {
    const fn retryable(self) -> bool {
        matches!(
            self,
            Self::PayloadSnapshotUnavailable | Self::EndpointUnbound | Self::EndpointBinding
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnRequestConsumeError {
    Transport(SpawnRingError),
    Binding(SpawnRequestBindingError),
}

impl SpawnRequestConsumeError {
    const fn invalidated_entry(self) -> bool {
        match self {
            Self::Transport(_) => false,
            Self::Binding(error) => !error.retryable(),
        }
    }
}

struct SpawnTransportRequestSnapshot {
    kind: u32,
    flags: u32,
    transport_seq: u64,
    trace_id: u64,
    transport_endpoint_generation: Option<core::num::NonZeroU32>,
    payload: Vec<u8>,
}

impl Drop for SpawnTransportRequestSnapshot {
    fn drop(&mut self) {
        for byte in self.payload.iter_mut() {
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
        self.payload.clear();
    }
}

impl SpawnTransportRequestSnapshot {
    fn copy_once(entry: SpawnRingEntryView<'_>) -> Result<Self, SpawnRequestBindingError> {
        if entry.payload.len() > MAX_CONSUMER_OWNED_SPAWN_PAYLOAD {
            return Err(SpawnRequestBindingError::PayloadTooLarge);
        }
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(entry.payload.len())
            .map_err(|_| SpawnRequestBindingError::PayloadSnapshotUnavailable)?;
        payload.extend_from_slice(entry.payload);
        Ok(Self {
            kind: entry.kind,
            flags: entry.flags,
            transport_seq: entry.seq,
            trace_id: entry.trace_id,
            transport_endpoint_generation: entry.transport_endpoint_generation,
            payload,
        })
    }
}

/// Orchestrator-private authority attached only after the shared payload has
/// been copied. This type is intentionally non-Copy: a raw ring view cannot
/// acquire or reproduce it.
struct ConsumerEndpointRequestContext {
    endpoint_lease: abi::proc::SpawnEndpointLeaseV1,
    request_sequence: u64,
}

/// Owned request at the Orchestrator policy boundary. Transport facts and
/// consumer authority remain separate fields and are never projected back
/// into the public ring view.
struct ConsumerBoundSpawnRequest {
    transport: SpawnTransportRequestSnapshot,
    endpoint: Option<ConsumerEndpointRequestContext>,
    #[cfg(feature = "gtk-cold-search119")]
    cold_trace: Option<libos_common::gtk_cold_capture::TracePair>,
}

/// Consumes the real private ingress. Correlation data never constructs this
/// owner, a GPU job, a host admission, or a Kernel capability.
struct GpuControlIngress {
    control: libos_common::virtio::gpu_probe::control::ControlV1,
    sequence: u64,
    trace: u64,
    _context: ConsumerEndpointRequestContext,
}

impl ConsumerBoundSpawnRequest {
    fn transport_view(&self) -> SpawnRingEntryView<'_> {
        SpawnRingEntryView {
            kind: self.transport.kind,
            flags: self.transport.flags,
            seq: self.transport.transport_seq,
            trace_id: self.transport.trace_id,
            transport_endpoint_generation: self.transport.transport_endpoint_generation,
            payload: &self.transport.payload,
        }
    }

    fn take_endpoint_context(&mut self) -> Option<ConsumerEndpointRequestContext> {
        self.endpoint.take()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpawnEndpointBindingState {
    Unbound,
    Bound(abi::proc::SpawnEndpointLeaseV1),
    Binding {
        expected_pid: u32,
        previous_generation: Option<u64>,
    },
    OutcomeUnknown,
}

struct SpawnEndpointAuthority {
    state: SpawnEndpointBindingState,
    request_sequence: u64,
}

impl SpawnEndpointAuthority {
    const fn new() -> Self {
        Self {
            state: SpawnEndpointBindingState::Unbound,
            request_sequence: 0,
        }
    }

    fn lease(&self) -> Result<abi::proc::SpawnEndpointLeaseV1, SpawnRequestBindingError> {
        match self.state {
            SpawnEndpointBindingState::Bound(lease) => Ok(lease),
            SpawnEndpointBindingState::Unbound => Err(SpawnRequestBindingError::EndpointUnbound),
            SpawnEndpointBindingState::Binding { .. } => {
                Err(SpawnRequestBindingError::EndpointBinding)
            }
            SpawnEndpointBindingState::OutcomeUnknown => {
                Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
            }
        }
    }

    fn bind_snapshot(
        &mut self,
        transport: SpawnTransportRequestSnapshot,
    ) -> Result<ConsumerBoundSpawnRequest, SpawnRequestBindingError> {
        let lease = self.lease()?;
        let next = self
            .request_sequence
            .checked_add(1)
            .filter(|sequence| *sequence != 0)
            .ok_or(SpawnRequestBindingError::PrivateSequenceExhausted)?;
        self.request_sequence = next;
        Ok(ConsumerBoundSpawnRequest {
            transport,
            #[cfg(feature = "gtk-cold-search119")]
            cold_trace: None,
            endpoint: Some(ConsumerEndpointRequestContext {
                endpoint_lease: lease,
                request_sequence: next,
            }),
        })
    }

    fn bootstrap_initial_image_admission(
        &self,
        holder_pid: u32,
        expected_reserved_pid: u32,
    ) -> Result<abi::proc::BootstrapInitialImageAdmissionV1, SpawnRequestBindingError> {
        let endpoint_lease = self.lease()?;
        let admission = abi::proc::BootstrapInitialImageAdmissionV1 {
            version: abi::proc::BOOTSTRAP_INITIAL_IMAGE_ADMISSION_VERSION_V1,
            size: abi::proc::BOOTSTRAP_INITIAL_IMAGE_ADMISSION_SIZE_V1,
            holder_pid,
            expected_reserved_pid,
            endpoint_lease,
            ..abi::proc::BootstrapInitialImageAdmissionV1::default()
        };
        abi::proc::validate_bootstrap_initial_image_admission_v1(&admission)
            .map_err(|_| SpawnRequestBindingError::EndpointLeaseInvalid)?;
        Ok(admission)
    }
}

static SPAWN_ENDPOINT_AUTHORITY: Mutex<SpawnEndpointAuthority> =
    Mutex::new(SpawnEndpointAuthority::new());

/// One admitted bind. The mutex is released before the syscall, but the old
/// lease remains inaccessible until this ticket publishes an exact result.
/// Failure or unwinding is sticky: the syscall may already have rotated RES.
struct SpawnEndpointBinding<'a> {
    authority: &'a Mutex<SpawnEndpointAuthority>,
    binding: SpawnEndpointBindingState,
    completed: bool,
}

impl<'a> SpawnEndpointBinding<'a> {
    fn begin(
        authority: &'a Mutex<SpawnEndpointAuthority>,
        expected_pid: u32,
    ) -> Result<Self, SpawnRequestBindingError> {
        let mut current = authority.lock();
        let previous_generation = match current.state {
            SpawnEndpointBindingState::Unbound => None,
            SpawnEndpointBindingState::Bound(lease) if lease.endpoint_pid == expected_pid => {
                Some(lease.generation)
            }
            SpawnEndpointBindingState::Bound(_) => {
                return Err(SpawnRequestBindingError::EndpointLeaseInvalid);
            }
            SpawnEndpointBindingState::Binding { .. } => {
                return Err(SpawnRequestBindingError::EndpointBinding);
            }
            SpawnEndpointBindingState::OutcomeUnknown => {
                return Err(SpawnRequestBindingError::EndpointOutcomeUnknown);
            }
        };
        if !abi::proc::exact_pid_identity_is_valid_v1(expected_pid) {
            return Err(SpawnRequestBindingError::EndpointLeaseInvalid);
        }
        let binding = SpawnEndpointBindingState::Binding {
            expected_pid,
            previous_generation,
        };
        current.state = binding;
        Ok(Self {
            authority,
            binding,
            completed: false,
        })
    }

    fn finish(
        mut self,
        status: isize,
        lease: abi::proc::SpawnEndpointLeaseV1,
    ) -> Result<abi::proc::SpawnEndpointLeaseV1, SpawnRequestBindingError> {
        let mut current = self.authority.lock();
        let result = match self.binding {
            SpawnEndpointBindingState::Binding {
                expected_pid,
                previous_generation,
            } if current.state == self.binding => {
                if status != 0 {
                    Err(SpawnRequestBindingError::EndpointBindFailed)
                } else if !spawn_endpoint_lease_is_exact(&lease, expected_pid)
                    || previous_generation.is_some_and(|generation| lease.generation <= generation)
                {
                    Err(SpawnRequestBindingError::EndpointLeaseInvalid)
                } else {
                    Ok(lease)
                }
            }
            _ => Err(SpawnRequestBindingError::EndpointOutcomeUnknown),
        };
        current.state = match result {
            Ok(lease) => {
                // Restart only after a validated Kernel-monotonic rotation.
                current.request_sequence = 0;
                SpawnEndpointBindingState::Bound(lease)
            }
            Err(_) => SpawnEndpointBindingState::OutcomeUnknown,
        };
        self.completed = true;
        result
    }
}

impl Drop for SpawnEndpointBinding<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.authority.lock().state = SpawnEndpointBindingState::OutcomeUnknown;
        }
    }
}

fn spawn_endpoint_lease_is_exact(
    lease: &abi::proc::SpawnEndpointLeaseV1,
    expected_pid: u32,
) -> bool {
    abi::proc::validate_spawn_endpoint_lease_v1(lease, expected_pid).is_ok()
}

fn bind_spawn_endpoint_authority_with<F>(
    expected_pid: u32,
    bind: F,
) -> Result<abi::proc::SpawnEndpointLeaseV1, SpawnRequestBindingError>
where
    F: FnOnce(&mut abi::proc::SpawnEndpointLeaseV1) -> isize,
{
    bind_spawn_endpoint_authority_in(&SPAWN_ENDPOINT_AUTHORITY, expected_pid, bind)
}

fn bind_spawn_endpoint_authority_in<F>(
    authority: &Mutex<SpawnEndpointAuthority>,
    expected_pid: u32,
    bind: F,
) -> Result<abi::proc::SpawnEndpointLeaseV1, SpawnRequestBindingError>
where
    F: FnOnce(&mut abi::proc::SpawnEndpointLeaseV1) -> isize,
{
    let binding = SpawnEndpointBinding::begin(authority, expected_pid)?;
    let mut lease = abi::proc::SpawnEndpointLeaseV1::default();
    let status = bind(&mut lease);
    binding.finish(status, lease)
}

fn bind_spawn_endpoint_authority(
    expected_pid: u32,
) -> Result<abi::proc::SpawnEndpointLeaseV1, SpawnRequestBindingError> {
    bind_spawn_endpoint_authority_with(expected_pid, kagiroi_rt::spawn::exo_spawn_endpoint_bind)
}

fn bind_consumer_owned_spawn_request(
    transport: SpawnTransportRequestSnapshot,
) -> Result<ConsumerBoundSpawnRequest, SpawnRequestBindingError> {
    SPAWN_ENDPOINT_AUTHORITY.lock().bind_snapshot(transport)
}

fn snapshot_bootstrap_initial_image_admission(
    expected_reserved_pid: u32,
) -> Result<abi::proc::BootstrapInitialImageAdmissionV1, SpawnRequestBindingError> {
    let holder_pid = kagiroi_rt::process::getpid()
        .map_err(|_| SpawnRequestBindingError::EndpointLeaseInvalid)?;
    SPAWN_ENDPOINT_AUTHORITY
        .lock()
        .bootstrap_initial_image_admission(holder_pid, expected_reserved_pid)
}

fn response_req_seq(pkt: &SpawnResponsePacket) -> Option<u64> {
    if pkt.payload.len() < size_of::<SpawnResponseV2>() {
        return None;
    }
    let resp: SpawnResponseV2 = unsafe { read_unaligned(&pkt.payload, 0) };
    Some(resp.req_seq)
}

fn bind_response_owner(mut packet: SpawnResponsePacket, request_flags: u32) -> SpawnResponsePacket {
    packet.owner_flags = request_flags;
    packet
}

fn response_wire_payload_v1(
    packet: &SpawnResponsePacket,
    trace: u64,
    bytes: &mut [u8],
) -> libos_common::Result<(u32, usize)> {
    let prefix_len = size_of::<SpawnResponseV2>();
    bytes
        .get_mut(..prefix_len)
        .ok_or(libos_common::Error::InvalidArgument)?
        .copy_from_slice(&packet.payload);
    #[cfg(any(
        test,
        all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "resident-images"
        )
    ))]
    if let Some(SpawnResponseDiagnostic::Supervisor(row)) = packet.diagnostic.as_deref() {
        let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
        if abi::spawn::spawn_ring_entry_owner(packet.owner_flags)
            != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
            || response.status != SPAWN_RESP_STATUS_OK
            || response.reason != SPAWN_REASON_NONE
            || response.cap_count != 0
            || response.pid != row.endpoint
            || response.req_seq != row.sequence
            || trace != row.trace
            || row.pid != libos_common::spawn_policy::ORCHESTRATOROS_PID
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let tail = row.encode().ok_or(libos_common::Error::InvalidArgument)?;
        let len = prefix_len + tail.len();
        bytes
            .get_mut(prefix_len..len)
            .ok_or(libos_common::Error::InvalidArgument)?
            .copy_from_slice(&tail);
        return Ok((abi::supervisor_turn::RESPONSE_KIND, len));
    }
    if let Some(SpawnResponseDiagnostic::LinuxCompatReady(ready)) = packet.diagnostic.as_deref() {
        let tail = ready.encode().ok_or(libos_common::Error::InvalidArgument)?;
        let len = prefix_len + tail.len();
        bytes
            .get_mut(prefix_len..len)
            .ok_or(libos_common::Error::InvalidArgument)?
            .copy_from_slice(&tail);
        return Ok((abi::spawn::SPAWN_MSG_KIND_LINUX_COMPAT_READY_V1, len));
    }
    if let Some(SpawnResponseDiagnostic::GioIdentity(draft)) = packet.diagnostic.as_deref() {
        let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
        if abi::spawn::spawn_ring_entry_owner(packet.owner_flags)
            != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
            || response.status != SPAWN_RESP_STATUS_OK
            || response.reason != SPAWN_REASON_NONE
            || response.cap_count != 0
            || response.pid != draft.pid
            || response.req_seq != draft.request_seq
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        let tail = draft
            .bind_trace(trace)
            .and_then(|v| v.encode())
            .ok_or(libos_common::Error::PermissionDenied)?;
        let len = prefix_len + tail.len();
        bytes
            .get_mut(prefix_len..len)
            .ok_or(libos_common::Error::InvalidArgument)?
            .copy_from_slice(&tail);
        return Ok((libos_common::gio_probe::IDENTITY_RESPONSE_KIND, len));
    }
    let Some(SpawnResponseDiagnostic::InitialActivationFailure(draft)) =
        packet.diagnostic.as_deref()
    else {
        return Ok((SPAWN_MSG_KIND_RESPONSE, prefix_len));
    };
    let mut observed = *draft;
    // This observation is owned by the Display response lane. IOOS retains its
    // ordinary failed response contract; no diagnostic/authority is inferred.
    if abi::spawn::spawn_ring_entry_owner(packet.owner_flags)
        != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
    {
        return Ok((SPAWN_MSG_KIND_RESPONSE, prefix_len));
    }
    let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
    if response.status != SPAWN_RESP_STATUS_ERROR
        || response.reason != SPAWN_REASON_INTERNAL
        || response.pid != 0
        || response.cap_count != 0
        || response.req_seq != observed.request_seq
        || observed.request_trace != 0
    {
        return Err(libos_common::Error::PermissionDenied);
    }
    // Bind the actual owner trace once, before publication. Protocol flags are
    // retained in the ring header; this field is the ABI trace identity value.
    observed.request_trace = trace & abi::spawn::SPAWN_TRACE_ID_VALUE_MASK;
    let tail = observed
        .encode()
        .ok_or(libos_common::Error::PermissionDenied)?;
    let len = prefix_len + tail.len();
    bytes
        .get_mut(prefix_len..len)
        .ok_or(libos_common::Error::InvalidArgument)?
        .copy_from_slice(&tail);
    Ok((
        abi::spawn::SPAWN_MSG_KIND_INITIAL_ACTIVATION_FAILURE_V1,
        len,
    ))
}

fn require_spawn_transport_success(ok: bool) -> Result<(), SpawnRingError> {
    if ok {
        return Ok(());
    }
    SPAWN_TRANSPORT_POISONED.store(true, Ordering::Release);
    Err(SpawnRingError::BadLayout)
}

#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy)]
struct SpawnRingEntrySnapshot {
    kind: u32,
    flags: u32,
    seq: u64,
    trace_id: u64,
    response_req_seq: Option<u64>,
}

#[cfg(target_arch = "aarch64")]
fn peek_spawn_ring_entry_snapshot(
    base: usize,
    idx: u32,
    capacity: usize,
) -> SpawnRingEntrySnapshot {
    let entry_off = spawn_ring_entry_offset(idx);
    let entry_ptr = (base + entry_off) as *const SpawnRingEntryV2;
    let kind = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).kind)) };
    let flags = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).flags)) };
    let seq = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).seq)) };
    let payload_len =
        unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).payload_len)) as usize }
            .min(capacity);
    let trace_id = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).reserved1)) };
    let response_req_seq =
        if kind == SPAWN_MSG_KIND_RESPONSE && payload_len >= size_of::<SpawnResponseV2>() {
            let payload_ptr =
                (base + entry_off + size_of::<SpawnRingEntryV2>()) as *const SpawnResponseV2;
            let resp = unsafe { core::ptr::read_unaligned(payload_ptr) };
            Some(resp.req_seq)
        } else {
            None
        };
    SpawnRingEntrySnapshot {
        kind,
        flags,
        seq,
        trace_id,
        response_req_seq,
    }
}
fn spawn_transport_init(
    state: &mut SpawnServerState,
    boot_info_ptr: *const BootInfo,
) -> Result<(), SpawnRingError> {
    let boot_info = unsafe { BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) }
        .ok_or(SpawnRingError::BadLayout)?;
    let caps =
        select_spawn_ring_caps_from_bootinfo(boot_info).map_err(|_| SpawnRingError::BadLayout)?;
    if SPAWN_CAPS_LOGGED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        if let (Some(req0), Some(resp0)) = (caps.req.first(), caps.resp.first()) {
            let req_res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(req0.res_id)) };
            let resp_res_id =
                unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(resp0.res_id)) };
            serial_println!(
                "[ORCH][SPAWN] caps side=orchestrator req0=0x{:08x} resp0=0x{:08x}",
                req_res_id,
                resp_res_id
            );
        }
    }
    let mapping = state.mapping.map_once_with(caps, |batch, address, bits| {
        let perm = Perm::from_bits(bits).ok_or(SpawnRingError::BadLayout)?;
        lc::map_caps_slice(batch, address, perm).map_err(|_| SpawnRingError::BadLayout)
    });
    require_spawn_transport_success(mapping.is_ok())?;
    let req_ring = SpawnRing::new(
        spawn_request_base(),
        SPAWN_RING_ENTRY_COUNT,
        SPAWN_RING_ENTRY_STRIDE as u32,
    );
    let resp_ring = SpawnRing::new(
        spawn_response_base(),
        SPAWN_RING_ENTRY_COUNT,
        SPAWN_RING_ENTRY_STRIDE as u32,
    );
    let req_header = unsafe { &*req_ring.header_ptr() };
    if !spawn_ring_header_ready(req_header) {
        unsafe {
            req_ring.init()?;
        }
    }
    let resp_header = unsafe { &*resp_ring.header_ptr() };
    if !spawn_ring_header_ready(resp_header) {
        unsafe {
            resp_ring.init()?;
        }
    }
    let req_header = unsafe { &*req_ring.header_ptr() };
    let resp_header = unsafe { &*resp_ring.header_ptr() };
    if !spawn_ring_header_ready(req_header) || !spawn_ring_header_ready(resp_header) {
        return Err(SpawnRingError::BadLayout);
    }

    let pid = kagiroi_rt::process::getpid().map_err(|_| SpawnRingError::BadLayout)?;
    let endpoint_lease = bind_spawn_endpoint_authority(pid).map_err(|error| {
        serial_println!(
            "[ORCH][SPAWN] endpoint authority bind failed error={:?} action=fail_closed role=spawn_endpoint_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
            error
        );
        SpawnRingError::BadLayout
    })?;
    unsafe {
        req_ring.publish_request_endpoint_diagnostic_generation(endpoint_lease.generation)?;
    }
    let mut req_doorbell = None;
    let mut cap = Capability::default();
    if eventtx::event_create(&mut cap, 1, 8, pid).is_ok() {
        // DisplayOS has only a reserved PID here. Keep the exact EventTx
        // for resolve_service_grants_into_plan, which delivers it at image
        // creation. The header is a mirror for the eventual recipient.
        unsafe {
            publish_doorbell_cap(req_ring.header_ptr(), &cap);
        }
        req_doorbell = Some(cap);
    }

    let resp_doorbell = unsafe { try_load_doorbell_cap(resp_ring.header_ptr()) };
    state.req_ring = Some(req_ring);
    state.resp_ring = Some(resp_ring);
    state.response_drain = [None; 2];
    state.req_doorbell = req_doorbell;
    state.resp_doorbell = resp_doorbell;
    state.initialized = true;
    Ok(())
}

fn native_spawn_transport_doorbell_v1(
    state: &SpawnServerState,
) -> Result<Capability, SpawnRingError> {
    if !state.initialized || state.req_ring.is_none() || state.resp_ring.is_none() {
        return Err(SpawnRingError::BadLayout);
    }
    // This is the exact token retained by EventTx initialization, not a token
    // reconstructed from a numeric id or a public ring header.
    state.req_doorbell.ok_or(SpawnRingError::BadLayout)
}

fn prepare_native_spawn_transport_v1(
    _boot_info: &BootInfo,
) -> Result<Capability, native_bootstrap::NativeBootstrapStopV1> {
    let failure = native_bootstrap::NativeBootstrapStopV1::TransportUnavailable;
    if SPAWN_TRANSPORT_POISONED.load(Ordering::Acquire)
        || EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire)
    {
        return Err(failure);
    }
    let source = bootinfo_lite::native_resource_source().map_err(|_| failure)?;
    let boot_info = source.boot_info().map_err(|_| failure)?;
    let mut state = SPAWN_STATE.lock();
    // The native driver owns this single attempt. Partial mappings, endpoint
    // custody and doorbells remain in their existing owners on failure.
    spawn_transport_init(&mut state, boot_info).map_err(|_| failure)?;
    native_spawn_transport_doorbell_v1(&state).map_err(|_| failure)
}

fn service_native_spawn_transport_v1(boot_info: &BootInfo) -> Result<(), SpawnRingError> {
    if SPAWN_TRANSPORT_POISONED.load(Ordering::Acquire)
        || EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire)
    {
        return Err(SpawnRingError::BadLayout);
    }
    let mut state = SPAWN_STATE.lock();
    native_spawn_transport_doorbell_v1(&state)?;
    service_spawn_transport_v1(&mut state, boot_info)
}

fn refresh_resp_doorbell(state: &mut SpawnServerState) -> Result<(), SpawnRingError> {
    let Some(resp_ring) = state.resp_ring.as_ref() else {
        return Ok(());
    };
    let hdr = unsafe { &*resp_ring.header_ptr() };
    if hdr.doorbell_ready.load(Ordering::Acquire) == 0 {
        state.resp_doorbell = None;
        return Ok(());
    }
    let next = unsafe { try_load_doorbell_cap(resp_ring.header_ptr()) };
    if next.is_none() {
        // Force re-sync from DisplayOS on corrupted/cleared header.
        hdr.doorbell_ready.store(0, Ordering::Release);
        state.resp_doorbell = None;
        return Ok(());
    }
    if next.is_some() && !cap_eq(next.as_ref(), state.resp_doorbell.as_ref()) {
        state.resp_doorbell = next;
    }
    Ok(())
}

fn refresh_req_doorbell(state: &mut SpawnServerState) -> Result<(), SpawnRingError> {
    let Some(req_ring) = state.req_ring.as_ref() else {
        return Err(SpawnRingError::BadLayout);
    };
    let next = unsafe { try_load_doorbell_cap(req_ring.header_ptr()) };
    validate_req_doorbell_mirror(state, next)
}

fn validate_req_doorbell_mirror(
    state: &SpawnServerState,
    next: Option<Capability>,
) -> Result<(), SpawnRingError> {
    // The request ring mirrors the EventTx token retained at initialization.
    // Missing or changed public bytes cannot replace or recreate authority;
    // the caller poisons this transport before polling another request.
    if state.req_doorbell.is_none() || !cap_eq(next.as_ref(), state.req_doorbell.as_ref()) {
        return Err(SpawnRingError::BadLayout);
    }
    Ok(())
}

enum SpawnRequestBindingAction {
    Retry,
    Invalidate(SpawnResponsePacket),
}

enum PreparedSpawnRequestV1 {
    Bound {
        request: ConsumerBoundSpawnRequest,
        request_flags: u32,
        trace_id: u64,
    },
    Rejection(PendingSpawnResponse),
}

fn binding_failure_action(seq: u64, error: SpawnRequestBindingError) -> SpawnRequestBindingAction {
    let (status, reason) = match error {
        SpawnRequestBindingError::PayloadTooLarge
        | SpawnRequestBindingError::EndpointLeaseInvalid => {
            (SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_REQUEST)
        }
        SpawnRequestBindingError::PrivateSequenceExhausted
        | SpawnRequestBindingError::EndpointBindFailed
        | SpawnRequestBindingError::EndpointOutcomeUnknown => {
            (SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL)
        }
        SpawnRequestBindingError::PayloadSnapshotUnavailable
        | SpawnRequestBindingError::EndpointUnbound
        | SpawnRequestBindingError::EndpointBinding => {
            return SpawnRequestBindingAction::Retry;
        }
    };
    SpawnRequestBindingAction::Invalidate(build_response_packet(seq, status, reason, 0, 0))
}

fn poll_requests(
    state: &mut SpawnServerState,
    boot_info_ptr: *const BootInfo,
) -> Result<(), SpawnRingError> {
    let Some(req_ring) = state.req_ring.take() else {
        return Ok(());
    };

    for lane in [SpawnRingLaneV2::DisplayOs, SpawnRingLaneV2::IoOs] {
        if EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire) {
            state.req_ring = Some(req_ring);
            return Err(SpawnRingError::BadLayout);
        }
        if state.pending_responses.len() >= state.pending_responses.capacity() {
            serial_println!(
                "[ORCH][SPAWN] req lane={:?} blocked=backlog_capacity len={} capacity={} action=retry_without_consume role=orchestrator_spawn_request_consume acceptance_eligible=0 direct_merge=0 release_proof=0",
                lane,
                state.pending_responses.len(),
                state.pending_responses.capacity()
            );
            break;
        }
        if pending_response_backpressure_active(state, lane) {
            continue;
        }

        let mut consume_error = None;
        let mut prepared_requests = SpawnRingConsumeSinkV2::<PreparedSpawnRequestV1, 1>::new();
        #[cfg(feature = "mac-graphics-interaction12")]
        let mut gtk_startup_request_seq = 0;
        let callback = |entry: SpawnRingEntryView<'_>| {
            let request_trace_id = entry.trace_id;
            let request_flags = entry.flags;
            let request_seq = entry.seq;
            let snapshot = match SpawnTransportRequestSnapshot::copy_once(entry) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    consume_error = Some(SpawnRequestConsumeError::Binding(error));
                    return match binding_failure_action(request_seq, error) {
                        SpawnRequestBindingAction::Retry => SpawnRingConsumeDecisionV2::Retry,
                        SpawnRequestBindingAction::Invalidate(packet) => {
                            SpawnRingConsumeDecisionV2::Invalidate(
                                PreparedSpawnRequestV1::Rejection(PendingSpawnResponse {
                                    packet: bind_response_owner(packet, request_flags),
                                    trace_id: request_trace_id,
                                    #[cfg(feature = "gtk-cold-search119")]
                                    cold_trace: None,
                                    gtk_startup_request_seq: 0,
                                }),
                            )
                        }
                    };
                }
            };
            match bind_consumer_owned_spawn_request(snapshot) {
                Ok(request) => {
                    #[cfg(feature = "mac-graphics-interaction12")]
                    {
                        gtk_startup_request_seq = startup_wait_observation::candidate_request_seq(
                            request.transport.kind,
                            request_flags,
                            request.transport.transport_seq,
                            request_trace_id,
                            &request.transport.payload,
                        );
                        retirement_observation::configure_candidate(gtk_startup_request_seq);
                    }
                    SpawnRingConsumeDecisionV2::Commit(PreparedSpawnRequestV1::Bound {
                        request,
                        request_flags,
                        trace_id: request_trace_id,
                    })
                }
                Err(error) => {
                    consume_error = Some(SpawnRequestConsumeError::Binding(error));
                    match binding_failure_action(request_seq, error) {
                        SpawnRequestBindingAction::Retry => SpawnRingConsumeDecisionV2::Retry,
                        SpawnRequestBindingAction::Invalidate(packet) => {
                            SpawnRingConsumeDecisionV2::Invalidate(
                                PreparedSpawnRequestV1::Rejection(PendingSpawnResponse {
                                    packet: bind_response_owner(packet, request_flags),
                                    trace_id: request_trace_id,
                                    #[cfg(feature = "gtk-cold-search119")]
                                    cold_trace: None,
                                    gtk_startup_request_seq: 0,
                                }),
                            )
                        }
                    }
                }
            }
        };
        #[cfg(feature = "mac-graphics-interaction12")]
        let result = retirement_observation::PROBE.consume_bound(
            &req_ring,
            lane,
            &mut prepared_requests,
            callback,
            |decision| match decision {
                SpawnRingConsumeDecisionV2::Commit(PreparedSpawnRequestV1::Bound {
                    request,
                    ..
                }) => request.endpoint.as_ref().map(|c| {
                    (
                        c.endpoint_lease.endpoint_pid,
                        c.endpoint_lease.generation,
                        c.request_sequence,
                    )
                }),
                _ => None,
            },
            libos_common::control_retirement_probe::sample_counter,
        );
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let result = req_ring.try_consume_on_lane_with_sink(lane, &mut prepared_requests, callback);

        #[cfg(feature = "mac-graphics-interaction12")]
        startup_wait_observation::consumer_result(&result);
        if let Err(error) = result {
            consume_error = Some(SpawnRequestConsumeError::Transport(error));
        }

        if let Some(prepared) = prepared_requests.remove(0) {
            if state.pending_responses.len() >= state.pending_responses.capacity() {
                state.req_ring = Some(req_ring);
                return Err(SpawnRingError::SinkFull);
            }
            let pending = match prepared {
                PreparedSpawnRequestV1::Bound {
                    mut request,
                    request_flags,
                    trace_id,
                } => {
                    let progress = gpu_handler_progress_identity(&request);
                    let mut publish = |value: &abi::gpu_progress::ProgressV1| {
                        publish_gpu_progress(state.resp_ring.as_ref(), state.resp_doorbell, value)
                    };
                    if let Some(id) = progress {
                        gpu_progress::emit(
                            id,
                            gpu_progress::Point::enter(abi::gpu_progress::HANDLER, 0),
                            &mut publish,
                        );
                    }
                    let mut observe = |point| {
                        if let Some(id) = progress {
                            gpu_progress::emit(id, point, &mut publish);
                        }
                    };
                    let packet = handle_spawn_request(
                        &mut request,
                        boot_info_ptr,
                        &mut state.diag_state,
                        state.req_doorbell,
                        &mut observe,
                    );
                    if let Some(id) = progress {
                        gpu_progress::emit(
                            id,
                            gpu_progress::Point::returned(abi::gpu_progress::HANDLER, 0, 0),
                            &mut |value| {
                                publish_gpu_progress(
                                    state.resp_ring.as_ref(),
                                    state.resp_doorbell,
                                    value,
                                )
                            },
                        );
                    }
                    #[cfg(feature = "gtk-cold-search119")]
                    let cold_trace = request.cold_trace;
                    #[cfg(feature = "gtk-cold-search119")]
                    if cold_trace.is_some_and(|pair| pair.transport() == trace_id) {
                        gtk_startup_request_seq = request.transport.transport_seq;
                    }
                    // The deferred packet initially has a zero response prefix.
                    // Keep the validated request candidate until actual publication.
                    #[cfg(not(feature = "mac-graphics-interaction12"))]
                    let gtk_startup_request_seq = 0;
                    PendingSpawnResponse {
                        packet: bind_response_owner(packet, request_flags),
                        trace_id,
                        gtk_startup_request_seq,
                        #[cfg(feature = "gtk-cold-search119")]
                        cold_trace,
                    }
                }
                PreparedSpawnRequestV1::Rejection(pending) => pending,
            };
            if state.pending_responses.try_enqueue(pending).is_err() {
                SPAWN_TRANSPORT_POISONED.store(true, Ordering::Release);
                state.req_ring = Some(req_ring);
                return Err(SpawnRingError::SinkFull);
            }
        }
        if EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire) {
            state.req_ring = Some(req_ring);
            return Err(SpawnRingError::BadLayout);
        }

        if let Some(error) = consume_error {
            serial_println!(
                "[ORCH][SPAWN] req lane={:?} consume={:?} invalidated={} action={} role=orchestrator_spawn_request_consume acceptance_eligible=0 direct_merge=0 release_proof=0",
                lane,
                error,
                if error.invalidated_entry() { 1 } else { 0 },
                if error.invalidated_entry() {
                    "typed_rejection"
                } else {
                    "retry"
                }
            );
        }
    }
    state.req_ring = Some(req_ring);
    Ok(())
}

// The reply lane has a single slot. While the receiver copies the reply
// and clears the slot, it can legitimately remain full across many polls.
// Track each receiver independently. Never wait with SPAWN_STATE locked.
#[derive(Clone, Copy)]
struct ResponseDrain {
    head: u32,
    since: u64,
    last_attempt: u64,
}

impl ResponseDrain {
    // One second of an unmoving consumer on the Arm timer. The x86
    // scheduler counts interrupts across CPUs, so this is a tick budget.
    const STALL_TICKS: u64 = if cfg!(target_arch = "aarch64") {
        1000
    } else {
        100
    };

    fn observe(slot: &mut Option<Self>, head: u32, tick: Option<u64>) -> bool {
        let Some(tick) = tick else {
            return false;
        };
        let wait = slot.get_or_insert(Self {
            head,
            since: tick,
            last_attempt: tick,
        });
        if wait.head != head {
            *wait = Self {
                head,
                since: tick,
                last_attempt: tick,
            };
        }
        if tick < wait.last_attempt || tick - wait.since >= Self::STALL_TICKS {
            return false;
        }
        wait.last_attempt = tick;
        true
    }
}

fn response_clock() -> Option<u64> {
    ioos::sched::telemetry_snapshot().map(|sample| sample.scheduler_ticks)
}

fn flush_pending_responses(state: &mut SpawnServerState) -> Result<(), SpawnRingError> {
    flush_responses_with_clock(state, response_clock)
}

fn flush_responses_with_clock(
    state: &mut SpawnServerState,
    now: impl Fn() -> Option<u64>,
) -> Result<(), SpawnRingError> {
    if EXACT_EPHEMERAL_PRIVATE_FILE_ROLLBACK_POISONED.load(Ordering::Acquire) {
        return Err(SpawnRingError::BadLayout);
    }
    let Some(resp_ring) = state.resp_ring.as_ref() else {
        return Ok(());
    };
    let mut display_blocked = false;
    let mut io_blocked = false;
    loop {
        let candidate = state.pending_responses.iter().position(|pending| {
            pending.packet.deferred_endpoint_bound.is_none()
                && match SpawnRingLaneV2::from_owner_flags(pending.packet.owner_flags) {
                    Some(SpawnRingLaneV2::DisplayOs) => !display_blocked,
                    Some(SpawnRingLaneV2::IoOs) => !io_blocked,
                    None => true,
                }
        });
        let Some(candidate) = candidate else {
            break;
        };
        let pending = state
            .pending_responses
            .get(candidate)
            .expect("pending response candidate exists");
        let pkt = &pending.packet;
        let Some(lane) = SpawnRingLaneV2::from_owner_flags(pkt.owner_flags) else {
            serial_println!(
                "[ORCH][SPAWN] resp invalidate reason=unknown_owner flags=0x{:x} role=orchestrator_spawn_response_push acceptance_eligible=0 direct_merge=0 release_proof=0",
                pkt.owner_flags
            );
            let _ = state.pending_responses.remove(candidate);
            continue;
        };
        let fill_before = match resp_ring.lane_fill_len(lane) {
            Ok(fill) => fill,
            Err(err) => {
                serial_println!(
                    "[ORCH][SPAWN] resp lane corrupt lane={:?} err={:?} role=orchestrator_spawn_response_push acceptance_eligible=0 direct_merge=0 release_proof=0",
                    lane,
                    err
                );
                match lane {
                    SpawnRingLaneV2::DisplayOs => display_blocked = true,
                    SpawnRingLaneV2::IoOs => io_blocked = true,
                }
                continue;
            }
        };
        let drain = &mut state.response_drain[lane.physical_offset() as usize];
        let full = fill_before == resp_ring.lane_capacity();
        if !full {
            *drain = None;
        } else if drain.is_some_and(|wait| now() == Some(wait.last_attempt)) {
            // The first flush already saw the sole slot being consumed in
            // this tick. Keep the pending packet and service the other lane.
            match lane {
                SpawnRingLaneV2::DisplayOs => display_blocked = true,
                SpawnRingLaneV2::IoOs => io_blocked = true,
            }
            continue;
        }
        let req_seq = response_req_seq(pkt).unwrap_or(0);
        let trace_id = pending.trace_id;
        let mut payload =
            [0; size_of::<SpawnResponseV2>() + libos_common::gio_probe::SpawnIdentityV1::BYTES];
        let (kind, payload_len) = response_wire_payload_v1(pkt, trace_id, &mut payload)
            .map_err(|_| SpawnRingError::BadLayout)?;
        match resp_ring.try_push_on_lane_with_trace(
            lane,
            kind,
            pkt.owner_flags,
            trace_id,
            &payload[..payload_len],
        ) {
            Ok(_receipt) => {
                *drain = None;
                #[cfg(all(
                    target_arch = "aarch64",
                    target_os = "none",
                    feature = "resident-images"
                ))]
                if let Some(SpawnResponseDiagnostic::Supervisor(row)) = pkt.diagnostic.as_deref() {
                    resident::published(*row);
                }
                #[cfg(feature = "mac-graphics-interaction12")]
                retirement_observation::producer(
                    libos_common::control_retirement_probe::Stage::Published,
                    lane,
                    kind,
                    pkt.owner_flags,
                    trace_id,
                    _receipt.sequence,
                    &payload[..payload_len],
                    resp_ring.payload_capacity(),
                );
                let pending = state
                    .pending_responses
                    .remove(candidate)
                    .expect("pending response candidate exists");
                // Arm only after the actual Release publication.
                // Failed/deferred/backpressured responses cannot start a probe.
                #[cfg(feature = "gtk-cold-search119")]
                let observation_trace = pending.cold_trace.map_or(trace_id, |pair| {
                    if pair.transport() == trace_id {
                        pair.functional()
                    } else {
                        0
                    }
                });
                #[cfg(all(
                    feature = "mac-graphics-interaction12",
                    not(feature = "gtk-cold-search119")
                ))]
                let observation_trace = trace_id;
                #[cfg(feature = "mac-graphics-interaction12")]
                startup_wait_observation::arm_published(
                    pending.gtk_startup_request_seq,
                    pending.packet.owner_flags,
                    kind,
                    payload_len,
                    observation_trace,
                    unsafe { read_unaligned(&pending.packet.payload, 0) },
                );
                #[cfg(feature = "mac-graphics-interaction12")]
                retirement_observation::published(
                    pending.gtk_startup_request_seq,
                    pending.packet.owner_flags,
                    kind,
                    payload_len,
                    observation_trace,
                    unsafe { read_unaligned(&pending.packet.payload, 0) },
                );
                let pkt = pending.packet;
                let fill_after = resp_ring.lane_fill_len(lane).unwrap_or(fill_before);
                if pkt.payload.len() >= size_of::<SpawnResponseV2>() {
                    let sample = SPAWN_RESP_PUSH_LOG.fetch_add(1, Ordering::Relaxed);
                    if sample < 4 || sample.is_power_of_two() {
                        let resp: SpawnResponseV2 = unsafe { read_unaligned(&pkt.payload, 0) };
                        serial_println!(
                            "[ORCH][SPAWN] resp push seq={} trace_id={} status={} pid={} caps={}",
                            resp.req_seq,
                            trace_id,
                            resp.status,
                            resp.pid,
                            resp.cap_count
                        );
                    }
                }
                let decision = state.resp_governor.on_write(
                    fill_before,
                    fill_after,
                    resp_ring.lane_capacity(),
                );
                if let DoorbellDecision::Signal { .. } = decision {
                    if let Some(cap) = state.resp_doorbell {
                        let ok = eventtx::event_signal(&cap).is_ok();
                        state.resp_governor.on_signal_result(ok);
                    }
                }
            }
            Err(SpawnRingError::Full) => {
                // A receiver can return the same entry for another attempt.
                // Only a changed head or free slot proves progress.
                #[cfg(feature = "mac-graphics-interaction12")]
                retirement_observation::producer(
                    libos_common::control_retirement_probe::Stage::Full,
                    lane,
                    kind,
                    pkt.owner_flags,
                    trace_id,
                    0,
                    &payload[..payload_len],
                    resp_ring.payload_capacity(),
                );
                match lane {
                    SpawnRingLaneV2::DisplayOs => display_blocked = true,
                    SpawnRingLaneV2::IoOs => io_blocked = true,
                }
                let sample = SPAWN_RESP_PUSH_LOG.fetch_add(1, Ordering::Relaxed);
                if sample < 16 || sample.is_power_of_two() {
                    let hdr = unsafe { &*resp_ring.header_ptr() };
                    let (head, tail) = match lane {
                        SpawnRingLaneV2::DisplayOs => (
                            hdr.head.load(Ordering::Acquire),
                            hdr.tail.load(Ordering::Acquire),
                        ),
                        SpawnRingLaneV2::IoOs => (
                            hdr.io_head.load(Ordering::Acquire),
                            hdr.io_tail.load(Ordering::Acquire),
                        ),
                    };
                    #[cfg(target_arch = "aarch64")]
                    {
                        let head_idx = resp_ring.front_slot(lane).ok().flatten().unwrap_or(0);
                        let snapshot = peek_spawn_ring_entry_snapshot(
                            spawn_response_base(),
                            head_idx,
                            resp_ring.payload_capacity(),
                        );
                        serial_println!(
                            "[ORCH][SPAWN] resp push phase=full req_seq={} trace_id={} fill_before={} head={} tail={} pending={} head_kind={} head_owner={} head_seq={} head_trace_id={} head_response_req_seq={} role=orchestrator_spawn_response_push acceptance_eligible=0 direct_merge=0 release_proof=0",
                            req_seq,
                            trace_id,
                            fill_before,
                            head,
                            tail,
                            state.pending_responses.len(),
                            snapshot.kind,
                            abi::spawn::spawn_ring_entry_owner(snapshot.flags),
                            snapshot.seq,
                            snapshot.trace_id,
                            snapshot.response_req_seq.unwrap_or(0),
                        );
                    }
                    #[cfg(not(target_arch = "aarch64"))]
                    serial_println!(
                        "[ORCH][SPAWN] resp push phase=full req_seq={} trace_id={} fill_before={} head={} tail={} pending={} role=orchestrator_spawn_response_push acceptance_eligible=0 direct_merge=0 release_proof=0",
                        req_seq,
                        trace_id,
                        fill_before,
                        head,
                        tail,
                        state.pending_responses.len()
                    );
                }
            }
            Err(err) => {
                if full && err == SpawnRingError::ConsumerStalled {
                    // The mapped header remains owned by state for this flush.
                    let header = unsafe { &*resp_ring.header_ptr() };
                    let head = match lane {
                        SpawnRingLaneV2::DisplayOs => &header.head,
                        SpawnRingLaneV2::IoOs => &header.io_head,
                    }
                    .load(Ordering::Acquire);
                    let first = drain.is_none_or(|wait| wait.head != head);
                    if ResponseDrain::observe(drain, head, now()) {
                        if first {
                            serial_println!(
                                "[ORCH][SPAWN] resp push phase=draining req_seq={} trace_id={} head={} role=orchestrator_spawn_response_push acceptance_eligible=0 direct_merge=0 release_proof=0",
                                req_seq,
                                trace_id,
                                head
                            );
                        }
                        match lane {
                            SpawnRingLaneV2::DisplayOs => display_blocked = true,
                            SpawnRingLaneV2::IoOs => io_blocked = true,
                        }
                        continue;
                    }
                }
                serial_println!(
                    "[ORCH][SPAWN] resp push phase=error req_seq={} trace_id={} err={:?} role=orchestrator_spawn_response_push acceptance_eligible=0 direct_merge=0 release_proof=0",
                    req_seq,
                    trace_id,
                    err
                );
                match lane {
                    SpawnRingLaneV2::DisplayOs => display_blocked = true,
                    SpawnRingLaneV2::IoOs => io_blocked = true,
                }
            }
        }
    }
    Ok(())
}

/// Borrowed real publisher. Never reacquires SPAWN_STATE or pending manager.
fn publish_gpu_progress(
    ring: Option<&SpawnRing>,
    doorbell: Option<Capability>,
    value: &abi::gpu_progress::ProgressV1,
) -> gpu_progress::Publication {
    use gpu_progress::{Notification, Publication, Unpublished};
    if SPAWN_TRANSPORT_POISONED.load(Ordering::Acquire) {
        return Publication::KnownUnpublished(Unpublished::Unavailable);
    }
    let Some(ring) = ring else {
        return Publication::KnownUnpublished(Unpublished::Unavailable);
    };
    let bytes = value.encode();
    let _receipt = match ring.try_push_on_lane_with_trace(
        SpawnRingLaneV2::DisplayOs,
        abi::spawn::SPAWN_MSG_KIND_GPU_PROGRESS,
        abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        value.trace,
        &bytes,
    ) {
        Ok(receipt) => receipt,
        Err(SpawnRingError::Full | SpawnRingError::ConsumerStalled) => {
            return Publication::KnownUnpublished(Unpublished::Capacity);
        }
        Err(_) => return Publication::KnownUnpublished(Unpublished::Unavailable),
    };
    // The optional doorbell is a wakeup hint, not payload publication. Once
    // the entry Release frontier is known, even a failed notification cannot retry it.
    let notification = match doorbell {
        None => Notification::NotRequested,
        Some(cap) if eventtx::event_signal(&cap).is_ok() => Notification::Sent,
        Some(_) => Notification::Failed,
    };
    Publication::Published(notification)
}

fn publish_gpu_armed(
    ring: Option<&SpawnRing>,
    doorbell: Option<Capability>,
    value: &libos_common::virtio::gpu_probe::observation::GpuObservationV3,
) -> gpu_progress::Publication {
    use gpu_progress::{Notification, Publication, Unpublished};
    if SPAWN_TRANSPORT_POISONED.load(Ordering::Acquire) {
        return Publication::KnownUnpublished(Unpublished::Unavailable);
    }
    let Some(ring) = ring else {
        return Publication::KnownUnpublished(Unpublished::Unavailable);
    };
    let (encoded, len) = value.encode();
    let bytes = &encoded[..len];
    let _receipt = match ring.try_push_on_lane_with_trace(
        SpawnRingLaneV2::DisplayOs,
        abi::spawn::SPAWN_MSG_KIND_GPU_ARMED,
        abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        value.armed().spawn_trace,
        bytes,
    ) {
        Ok(receipt) => receipt,
        Err(SpawnRingError::Full | SpawnRingError::ConsumerStalled) => {
            return Publication::KnownUnpublished(Unpublished::Capacity);
        }
        Err(_) => return Publication::KnownUnpublished(Unpublished::Unavailable),
    };
    Publication::Published(match doorbell {
        None => Notification::NotRequested,
        Some(cap) if eventtx::event_signal(&cap).is_ok() => Notification::Sent,
        Some(_) => Notification::Failed,
    })
}

fn gpu_handler_progress_identity(
    request: &ConsumerBoundSpawnRequest,
) -> Option<gpu_progress::Identity> {
    if request.endpoint.is_none()
        || abi::spawn::spawn_ring_entry_owner(request.transport.flags)
            != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(request.transport.trace_id)
    {
        return None;
    }
    let req = abi::spawn::validate_spawn_request_v2(&request.transport.payload).ok()?;
    if !hello_sink_admission::allows_virtio_gpu_probe(&req, linked_boot_kex(&VIRTIO_GPU_PROBE_KEX)) {
        return None;
    }
    Some(gpu_progress::Identity {
        pid: 0,
        trace: request.transport.trace_id,
        seq: request.transport.transport_seq,
        image: req.integrity_hash_bytes().try_into().ok()?,
    })
}

fn drive_pending_endpoint_bound_responses_v1(state: &mut SpawnServerState) {
    let _fault_result = gpu_endpoint::drive_registered_fault();
    gpu_armed::flush(&mut |value| {
        publish_gpu_armed(state.resp_ring.as_ref(), state.resp_doorbell, value)
    });
    // One retained diagnostic publication attempt; never waits or grants spawn.
    gpu_progress::flush_pending(&mut |value| {
        if !gpu_armed::parent_terminal_ready(value) {
            return gpu_progress::Publication::KnownUnpublished(
                gpu_progress::Unpublished::Capacity,
            );
        }
        publish_gpu_progress(state.resp_ring.as_ref(), state.resp_doorbell, value)
    });
    let len = state.pending_responses.len();
    for index in 0..len {
        let pending = state
            .pending_responses
            .get_mut(index)
            .expect("pending endpoint-bound candidate exists");
        let owner_flags = pending.packet.owner_flags;
        let Some(handle) = pending.packet.deferred_endpoint_bound else {
            continue;
        };
        let mut publish = |value: &abi::gpu_progress::ProgressV1| {
            publish_gpu_progress(state.resp_ring.as_ref(), state.resp_doorbell, value)
        };
        match execution_lifecycle_production::poll_deferred_endpoint_bound_packet_v1(
            handle,
            &mut publish,
        ) {
            Ok(Some(mut packet)) => {
                packet.owner_flags = owner_flags;
                pending.packet = packet;
            }
            Ok(None) => {}
            Err(error) => {
                serial_println!(
                    "[ORCH][SPAWN] deferred endpoint-bound owner invalid seq={} error={:?} action=typed_rejection role=execution_lifecycle_v1 acceptance_eligible=0 release_proof=0",
                    handle.request_sequence(),
                    error
                );
                pending.packet = bind_response_owner(
                    build_response_packet(
                        handle.request_sequence(),
                        SPAWN_RESP_STATUS_ERROR,
                        SPAWN_REASON_INTERNAL,
                        0,
                        0,
                    ),
                    owner_flags,
                );
            }
        }
    }
}

const SPAWN_STDOUT_SINK_BINDING_CAP: usize = 8;
const SPAWN_STDOUT_SINK_BINDING_RECENT_CAP: usize = 64;
const SPAWN_STDOUT_SINK_TRACE_REORDER_WINDOW: u64 = SPAWN_STDOUT_SINK_BINDING_RECENT_CAP as u64;
const SPAWN_STDOUT_SINK_BINDING_MAX_SEQ_GAP: u64 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpawnStdoutSinkBinding {
    trace_id: u64,
    capability: abi::log::LogSinkCapabilityV1,
    control_seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnStdoutSinkBindingError {
    WrongOwner,
    WrongCapabilityOwner,
    InvalidControl,
    DuplicateOrStale,
    Conflict,
    RegistryFull,
    Missing,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnStdoutSinkBindingLookup {
    None,
    Bound(SpawnStdoutSinkBinding),
    Reject(SpawnStdoutSinkBindingError),
}

struct SpawnStdoutSinkBindingRegistry {
    pending: VecDeque<SpawnStdoutSinkBinding>,
    recent: VecDeque<SpawnStdoutSinkBinding>,
    max_trace_value: u64,
}

impl SpawnStdoutSinkBindingRegistry {
    const fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            recent: VecDeque::new(),
            max_trace_value: 0,
        }
    }

    fn remember(&mut self, binding: SpawnStdoutSinkBinding) {
        if self.recent.len() >= SPAWN_STDOUT_SINK_BINDING_RECENT_CAP {
            let _ = self.recent.pop_front();
        }
        self.recent.push_back(binding);
    }

    fn prune_stale(&mut self, current_seq: u64) {
        let mut idx = 0usize;
        while idx < self.pending.len() {
            let binding = self.pending[idx];
            let stale = current_seq <= binding.control_seq
                || current_seq.saturating_sub(binding.control_seq)
                    > SPAWN_STDOUT_SINK_BINDING_MAX_SEQ_GAP;
            if stale {
                let binding = self
                    .pending
                    .remove(idx)
                    .expect("stdout sink binding index exists");
                self.remember(binding);
            } else {
                idx += 1;
            }
        }
    }
}

static SPAWN_STDOUT_SINK_BINDINGS: Mutex<SpawnStdoutSinkBindingRegistry> =
    Mutex::new(SpawnStdoutSinkBindingRegistry::new());

fn register_spawn_stdout_sink_binding(
    entry: SpawnRingEntryView<'_>,
) -> Result<SpawnStdoutSinkBinding, SpawnStdoutSinkBindingError> {
    if abi::spawn::spawn_ring_entry_owner(entry.flags) != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS {
        return Err(SpawnStdoutSinkBindingError::WrongOwner);
    }
    let req = abi::spawn::validate_spawn_stdout_sink_bind_request_v2(entry.payload, entry.trace_id)
        .map_err(|_| SpawnStdoutSinkBindingError::InvalidControl)?;
    if req.capability.owner_pid != spawn_policy::DISPLAYOS_PID {
        return Err(SpawnStdoutSinkBindingError::WrongCapabilityOwner);
    }
    let trace_value = req.spawn_trace_id & abi::spawn::SPAWN_TRACE_ID_VALUE_MASK;
    let mut registry = SPAWN_STDOUT_SINK_BINDINGS.lock();
    registry.prune_stale(entry.seq);
    if registry.max_trace_value != 0
        && registry.max_trace_value.saturating_sub(trace_value)
            >= SPAWN_STDOUT_SINK_TRACE_REORDER_WINDOW
    {
        return Err(SpawnStdoutSinkBindingError::DuplicateOrStale);
    }
    if let Some(existing) = registry
        .pending
        .iter()
        .chain(registry.recent.iter())
        .find(|binding| binding.trace_id == req.spawn_trace_id)
    {
        return Err(if existing.capability == req.capability {
            SpawnStdoutSinkBindingError::DuplicateOrStale
        } else {
            SpawnStdoutSinkBindingError::Conflict
        });
    }
    if registry.pending.len() >= SPAWN_STDOUT_SINK_BINDING_CAP {
        return Err(SpawnStdoutSinkBindingError::RegistryFull);
    }
    let binding = SpawnStdoutSinkBinding {
        trace_id: req.spawn_trace_id,
        capability: req.capability,
        control_seq: entry.seq,
    };
    registry.max_trace_value = registry.max_trace_value.max(trace_value);
    registry.pending.push_back(binding);
    Ok(binding)
}

fn take_spawn_stdout_sink_binding(entry: SpawnRingEntryView<'_>) -> SpawnStdoutSinkBindingLookup {
    if !abi::spawn::spawn_trace_requires_stdout_sink_binding(entry.trace_id) {
        return SpawnStdoutSinkBindingLookup::None;
    }
    if abi::spawn::spawn_ring_entry_owner(entry.flags) != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS {
        return SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::WrongOwner);
    }
    let mut registry = SPAWN_STDOUT_SINK_BINDINGS.lock();
    let Some(pos) = registry
        .pending
        .iter()
        .position(|binding| binding.trace_id == entry.trace_id)
    else {
        registry.prune_stale(entry.seq);
        return SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::Missing);
    };
    let binding = registry
        .pending
        .remove(pos)
        .expect("stdout sink binding position exists");
    if entry.seq <= binding.control_seq
        || entry.seq.saturating_sub(binding.control_seq) > SPAWN_STDOUT_SINK_BINDING_MAX_SEQ_GAP
    {
        registry.remember(binding);
        return SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::Stale);
    }
    registry.remember(binding);
    SpawnStdoutSinkBindingLookup::Bound(binding)
}

fn handle_spawn_request(
    request: &mut ConsumerBoundSpawnRequest,
    boot_info_ptr: *const BootInfo,
    diag_state: &mut DiagGrantState,
    req_doorbell: Option<Capability>,
    progress: &mut gpu_progress::Observer<'_>,
) -> SpawnResponsePacket {
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "resident-images"
    ))]
    if request
        .transport
        .payload
        .starts_with(abi::supervisor_turn::REQUEST_MAGIC)
    {
        return handle_supervisor_read(request);
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    if request.transport.payload.get(..8) == Some(b"KGRREQ01") {
        return retirement_observation::request(request);
    }
    if request.transport.payload.get(..4).is_some_and(|magic| {
        magic == libos_common::virtio::gpu_probe::control::CONTROL_MAGIC.to_le_bytes()
    }) {
        return handle_bound_gpu_probe_control(request);
    }
    // This control consumes the private bound ingress before exposing a raw
    // transport view. Its public label/sequence/report never supplies authority.
    if request.transport.payload.get(..8).is_some_and(|header| {
        u32::from_le_bytes(header[0..4].try_into().unwrap())
            == abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1
            && u32::from_le_bytes(header[4..8].try_into().unwrap())
                == abi::spawn::SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT
    }) {
        return handle_bound_mmio_unproject_control(request);
    }
    if request.transport.payload.get(..8).is_some_and(|header| {
        u32::from_le_bytes(header[0..4].try_into().unwrap())
            == abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1
            && u32::from_le_bytes(header[4..8].try_into().unwrap())
                == abi::spawn::SPAWN_CTRL_OP_MACHINE_POWER
    }) {
        return handle_bound_machine_power_control(request);
    }
    if request.transport.payload.get(..8).is_some_and(|header| {
        u32::from_le_bytes(header[0..4].try_into().unwrap())
            == abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1
            && u32::from_le_bytes(header[4..8].try_into().unwrap())
                == abi::spawn::SPAWN_CTRL_OP_LINUX_COMPAT_READY_V1
    }) {
        return handle_bound_linux_compat_ready_control(request);
    }
    let entry = request.transport_view();
    if entry.kind != SPAWN_MSG_KIND_REQUEST {
        serial_println!(
            "[ORCH][SPAWN] unexpected req kind={} trace_id={}",
            entry.kind,
            entry.trace_id
        );
        return bind_response_owner(
            build_response_packet(
                entry.seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            ),
            entry.flags,
        );
    }
    if entry.payload.len() < core::mem::size_of::<u32>() {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} trace_id={} reason=short_payload",
            entry.seq,
            entry.trace_id
        );
        return bind_response_owner(
            build_response_packet(
                entry.seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            ),
            entry.flags,
        );
    }
    let abi_version = unsafe { read_unaligned::<u32>(entry.payload, 0) };
    if abi_version != abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1 {
        serial_println!(
            "[ORCH][SPAWN] req ring pop phase=handler seq={} trace_id={} kind={} payload_len={} abi_version={} role=orchestrator_spawn_request_consume acceptance_eligible=0 direct_merge=0 release_proof=0",
            entry.seq,
            entry.trace_id,
            entry.kind,
            entry.payload.len(),
            abi_version
        );
    }
    let stdout_sink_binding = if abi_version == abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1 {
        SpawnStdoutSinkBindingLookup::None
    } else {
        take_spawn_stdout_sink_binding(entry)
    };
    if let SpawnStdoutSinkBindingLookup::Reject(reason) = stdout_sink_binding {
        serial_println!(
            "[ORCH][SPAWN] reject seq={} trace_id={} reason=stdout_sink_binding_{:?} role=spawn_stdout_sink_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
            entry.seq,
            entry.trace_id,
            reason
        );
        return bind_response_owner(
            build_response_packet(
                entry.seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            ),
            entry.flags,
        );
    }
    let stdout_sink_binding = match stdout_sink_binding {
        SpawnStdoutSinkBindingLookup::Bound(binding) => Some(binding),
        SpawnStdoutSinkBindingLookup::None | SpawnStdoutSinkBindingLookup::Reject(_) => None,
    };
    match abi_version {
        abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1 => {
            bind_response_owner(handle_control_request(entry), entry.flags)
        }
        SPAWN_REQUEST_ABI_V1 => {
            if stdout_sink_binding.is_some() {
                return bind_response_owner(
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_INVALID,
                        SPAWN_REASON_BAD_REQUEST,
                        0,
                        0,
                    ),
                    entry.flags,
                );
            }
            handle_spawn_request_v1(request, boot_info_ptr, diag_state, req_doorbell)
        }
        SPAWN_REQUEST_ABI_V2 => handle_spawn_request_v2(
            request,
            boot_info_ptr,
            diag_state,
            req_doorbell,
            stdout_sink_binding,
            progress,
        ),
        SPAWN_REQUEST_ABI_V3 => handle_spawn_request_v3(
            request,
            boot_info_ptr,
            diag_state,
            req_doorbell,
            stdout_sink_binding,
        ),
        _ => {
            serial_println!(
                "[ORCH][SPAWN] reject seq={} trace_id={} reason=bad_version v={}",
                entry.seq,
                entry.trace_id,
                abi_version
            );
            bind_response_owner(
                build_response_packet(
                    entry.seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_REQUEST,
                    0,
                    0,
                ),
                entry.flags,
            )
        }
    }
}

fn handle_bound_gpu_probe_control(request: &mut ConsumerBoundSpawnRequest) -> SpawnResponsePacket {
    use libos_common::virtio::gpu_probe::control::ControlV1;
    let seq = request.transport.transport_seq;
    let flags = request.transport.flags;
    let context = request.take_endpoint_context();
    let holder = kagiroi_rt::process::getpid().ok();
    let valid = context.as_ref().is_some_and(|ctx| {
        ctx.request_sequence != 0
            && holder.is_some_and(|pid| {
                abi::proc::validate_spawn_endpoint_lease_v1(&ctx.endpoint_lease, pid).is_ok()
            })
    });
    let control = ControlV1::decode(&request.transport.payload);
    let result = if !valid
        || seq == 0
        || request.transport.kind != SPAWN_MSG_KIND_REQUEST
        || abi::spawn::spawn_ring_entry_owner(flags) != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(request.transport.trace_id)
    {
        Err(-abi::errno::EPERM)
    } else if let Some(control) = control {
        if seq <= control.spawn_seq || request.transport.trace_id == control.spawn_trace {
            Err(-abi::errno::EINVAL)
        } else {
            gpu_endpoint::control_from_bound_ingress(GpuControlIngress {
                control,
                sequence: seq,
                trace: request.transport.trace_id,
                _context: context.expect("validated private ingress"),
            })
        }
    } else {
        Err(-abi::errno::EINVAL)
    };
    bind_response_owner(
        build_response_packet(
            seq,
            if result.is_ok() {
                SPAWN_RESP_STATUS_OK
            } else {
                SPAWN_RESP_STATUS_ERROR
            },
            result
                .as_ref()
                .err()
                .map(|error| 0x4750_0000 | ((-*error).min(0xffff) as u32))
                .unwrap_or(SPAWN_REASON_NONE),
            result.unwrap_or(0),
            0,
        ),
        flags,
    )
}

fn handle_bound_mmio_unproject_control(
    request: &mut ConsumerBoundSpawnRequest,
) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    let flags = request.transport.flags;
    let report = abi::endpoint_mmio::UnprojectReportV1::decode(&request.transport.payload);
    let endpoint = request.take_endpoint_context();
    let holder = kagiroi_rt::process::getpid().ok();
    let bound = endpoint.as_ref().is_some_and(|context| {
        context.request_sequence != 0
            && holder.is_some_and(|pid| {
                abi::proc::validate_spawn_endpoint_lease_v1(&context.endpoint_lease, pid).is_ok()
            })
    });
    if !bound
        || seq == 0
        || request.transport.kind != SPAWN_MSG_KIND_REQUEST
        || abi::spawn::spawn_ring_entry_owner(flags) != abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(request.transport.trace_id)
    {
        return bind_response_owner(
            build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            ),
            flags,
        );
    }
    let Some(report) = report else {
        return bind_response_owner(
            build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            ),
            flags,
        );
    };
    if seq <= report.spawn_req_seq || request.transport.trace_id == report.spawn_trace_id {
        return bind_response_owner(
            build_response_packet(
                seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            ),
            flags,
        );
    }
    let result = endpoint_mmio_probe::unproject_from_bound_control(&report);
    bind_response_owner(
        build_response_packet(
            seq,
            if result.is_ok() {
                SPAWN_RESP_STATUS_OK
            } else {
                SPAWN_RESP_STATUS_ERROR
            },
            result.err().unwrap_or(SPAWN_REASON_NONE),
            if result.is_ok() { report.read.pid } else { 0 },
            0,
        ),
        flags,
    )
}

/// Consumes the private bound ingress like the controls above: the public
/// owner label alone never ends the machine. A performed request does not
/// return.
fn handle_bound_machine_power_control(
    request: &mut ConsumerBoundSpawnRequest,
) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    let flags = request.transport.flags;
    let endpoint = request.take_endpoint_context();
    let holder = kagiroi_rt::process::getpid().ok();
    let bound = endpoint.as_ref().is_some_and(|context| {
        context.request_sequence != 0
            && holder.is_some_and(|pid| {
                abi::proc::validate_spawn_endpoint_lease_v1(&context.endpoint_lease, pid).is_ok()
            })
    });
    let facts = machine_power::PowerRequestFactsV1 {
        from_bound_displayos: bound
            && seq != 0
            && request.transport.kind == SPAWN_MSG_KIND_REQUEST
            && abi::spawn::spawn_ring_entry_owner(flags) == abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        creation_pending: execution_lifecycle_production::creation_in_progress_v1(),
        now_ms: authority_now_ms(),
    };
    let (status, reason) = match machine_power::admit(&request.transport.payload, facts) {
        Ok(operation) => {
            serial_println!(
                "[ORCH][POWER] performing operation={} seq={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                operation,
                seq
            );
            machine_power::perform(operation)
        }
        Err(refusal) => refusal,
    };
    serial_println!(
        "[ORCH][POWER] refused seq={} status={} reason=0x{:x} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
        seq,
        status,
        reason
    );
    bind_response_owner(build_response_packet(seq, status, reason, 0, 0), flags)
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "resident-images"
))]
fn handle_supervisor_read(request: &mut ConsumerBoundSpawnRequest) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    let flags = request.transport.flags;
    let trace = request.transport.trace_id;
    let endpoint = request.take_endpoint_context();
    let holder = kagiroi_rt::process::getpid().ok();
    let valid = cfg!(debug_assertions)
        && holder == Some(spawn_policy::ORCHESTRATOROS_PID)
        && endpoint.as_ref().is_some_and(|c| {
            c.request_sequence != 0
                && abi::proc::validate_spawn_endpoint_lease_v1(
                    &c.endpoint_lease,
                    spawn_policy::ORCHESTRATOROS_PID,
                )
                .is_ok()
        })
        && seq != 0
        && trace != 0
        && trace & abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == trace
        && request.transport.kind == SPAWN_MSG_KIND_REQUEST
        && abi::spawn::spawn_ring_entry_owner(flags) == abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        && BOOTSTRAP_DONE.load(Ordering::Acquire);
    let observed = if valid {
        abi::supervisor_turn::Request::decode(&request.transport.payload)
            .and_then(|r| resident::reply(r, holder?, seq, trace))
    } else {
        None
    };
    let Some(row) = observed else {
        return bind_response_owner(
            build_response_packet(
                seq,
                SPAWN_RESP_STATUS_DENIED,
                SPAWN_REASON_POLICY_DENY,
                0,
                0,
            ),
            flags,
        );
    };
    let mut packet = build_response_packet(
        seq,
        SPAWN_RESP_STATUS_OK,
        SPAWN_REASON_NONE,
        row.endpoint,
        0,
    );
    packet.diagnostic = Some(Box::new(SpawnResponseDiagnostic::Supervisor(row)));
    bind_response_owner(packet, flags)
}

fn handle_bound_linux_compat_ready_control(
    request: &mut ConsumerBoundSpawnRequest,
) -> SpawnResponsePacket {
    let seq = request.transport.transport_seq;
    let flags = request.transport.flags;
    let endpoint = request.take_endpoint_context();
    let holder = kagiroi_rt::process::getpid().ok();
    let valid = endpoint.as_ref().is_some_and(|context| {
        context.request_sequence != 0
            && holder.is_some_and(|pid| {
                abi::proc::validate_spawn_endpoint_lease_v1(&context.endpoint_lease, pid).is_ok()
            })
    }) && seq != 0
        && request.transport.kind == SPAWN_MSG_KIND_REQUEST
        && abi::spawn::spawn_ring_entry_owner(flags) == abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
        && request.transport.payload.len() == size_of::<abi::spawn::SpawnControlRequestV1>()
        && request.transport.payload[8..].iter().all(|byte| *byte == 0);
    if !valid {
        return bind_response_owner(
            build_response_packet(seq, SPAWN_RESP_STATUS_DENIED, SPAWN_REASON_POLICY_DENY, 0, 0),
            flags,
        );
    }
    let Some((pid, ready)) = execution_lifecycle_production::linux_compat_ready_v1() else {
        return bind_response_owner(
            build_response_packet(seq, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0),
            flags,
        );
    };
    let mut packet = build_response_packet(seq, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, pid, 0);
    packet.diagnostic = Some(Box::new(SpawnResponseDiagnostic::LinuxCompatReady(ready)));
    bind_response_owner(packet, flags)
}

fn handle_control_request(entry: SpawnRingEntryView<'_>) -> SpawnResponsePacket {
    if entry.payload.len() < size_of::<abi::spawn::SpawnControlRequestV1>() {
        serial_println!(
            "[ORCH][SPAWN] control reject seq={} trace_id={} reason=short_payload len={}",
            entry.seq,
            entry.trace_id,
            entry.payload.len()
        );
        return build_response_packet(
            entry.seq,
            SPAWN_RESP_STATUS_INVALID,
            SPAWN_REASON_BAD_REQUEST,
            0,
            0,
        );
    }
    let req = unsafe { read_unaligned::<abi::spawn::SpawnControlRequestV1>(entry.payload, 0) };
    match req.op {
        abi::spawn::SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1 => {
            // The payload carries capability tokens: log the outcome only.
            match wayland_channel::register_binding(
                abi::spawn::spawn_ring_entry_owner(entry.flags)
                    == abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                entry.seq,
                entry.trace_id,
                entry.payload,
            ) {
                Ok(()) => {
                    serial_println!(
                        "[ORCH][SPAWN][WAYLAND_CHANNEL] binding ok seq={} trace_id={} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                        entry.seq,
                        entry.trace_id
                    );
                    build_response_packet(entry.seq, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 0, 0)
                }
                Err(reason) => {
                    serial_println!(
                        "[ORCH][SPAWN][WAYLAND_CHANNEL] binding reject seq={} trace_id={} reason={:?} role=diagnostic_fallback acceptance_eligible=0 direct_merge=0 release_proof=0",
                        entry.seq,
                        entry.trace_id,
                        reason
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_INVALID,
                        SPAWN_REASON_BAD_REQUEST,
                        0,
                        0,
                    )
                }
            }
        }
        abi::spawn::SPAWN_CTRL_OP_BIND_STDOUT_SINK => {
            match register_spawn_stdout_sink_binding(entry) {
                Ok(binding) => {
                    serial_println!(
                        "[ORCH][SPAWN] control stdout_sink_binding ok seq={} trace_id={} sink_id={} owner_pid={} generation={} strict=1 role=spawn_stdout_sink_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
                        entry.seq,
                        binding.trace_id,
                        binding.capability.sink_id,
                        binding.capability.owner_pid,
                        binding.capability.generation
                    );
                    build_response_packet(entry.seq, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 0, 0)
                }
                Err(reason) => {
                    serial_println!(
                        "[ORCH][SPAWN] control stdout_sink_binding reject seq={} trace_id={} reason={:?} role=spawn_stdout_sink_binding acceptance_eligible=0 direct_merge=0 release_proof=0",
                        entry.seq,
                        entry.trace_id,
                        reason
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_INVALID,
                        SPAWN_REASON_BAD_REQUEST,
                        0,
                        0,
                    )
                }
            }
        }
        abi::spawn::SPAWN_CTRL_OP_MARK_SPAWNED
            if req.pid != 0 || control_mark_spawned_allows_pidless(req.node) =>
        {
            match record_control_mark_spawned(req.node, req.pid) {
                Ok(()) => {
                    serial_println!(
                        "[ORCH][SPAWN] control ok seq={} trace_id={} op={} node={} pid={}",
                        entry.seq,
                        entry.trace_id,
                        req.op,
                        req.node,
                        req.pid
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_OK,
                        SPAWN_REASON_NONE,
                        req.pid,
                        0,
                    )
                }
                Err("unknown_node") => {
                    serial_println!(
                        "[ORCH][SPAWN] control reject seq={} trace_id={} op={} node={} pid={} reason=unknown_node",
                        entry.seq,
                        entry.trace_id,
                        req.op,
                        req.node,
                        req.pid
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_INVALID,
                        SPAWN_REASON_BAD_REQUEST,
                        0,
                        0,
                    )
                }
                Err(reason) => {
                    serial_println!(
                        "[ORCH][SPAWN] control err seq={} trace_id={} op={} node={} pid={} reason={}",
                        entry.seq,
                        entry.trace_id,
                        req.op,
                        req.node,
                        req.pid,
                        reason
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_ERROR,
                        SPAWN_REASON_INTERNAL,
                        0,
                        0,
                    )
                }
            }
        }
        abi::spawn::SPAWN_CTRL_OP_HEARTBEAT => {
            let now_ms = control_now_ms(&req);
            match record_control_heartbeat(req.node, now_ms) {
                Ok(()) => {
                    static SUCCESS_LOG_COUNT: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    libos_common::diagnostic_text::emit(
                        &SUCCESS_LOG_COUNT,
                        libos_common::heartbeat_success_log::ordinary_control(&entry, &req),
                        |sample| {
                            if let Some(count) = sample {
                                serial_println!(
                                    "[ORCH][SPAWN] control ok seq={} trace_id={} op={} node={} now_ms={} sampled=true success_count={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                                    entry.seq,
                                    entry.trace_id,
                                    req.op,
                                    req.node,
                                    now_ms,
                                    count
                                );
                            } else {
                                serial_println!(
                                    "[ORCH][SPAWN] control ok seq={} trace_id={} op={} node={} now_ms={}",
                                    entry.seq,
                                    entry.trace_id,
                                    req.op,
                                    req.node,
                                    now_ms
                                );
                            }
                        },
                    );
                    build_response_packet(entry.seq, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 0, 0)
                }
                Err("unknown_node") => {
                    serial_println!(
                        "[ORCH][SPAWN] control reject seq={} trace_id={} op={} node={} now_ms={} reason=unknown_node",
                        entry.seq,
                        entry.trace_id,
                        req.op,
                        req.node,
                        now_ms
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_INVALID,
                        SPAWN_REASON_BAD_REQUEST,
                        0,
                        0,
                    )
                }
                Err(reason) => {
                    serial_println!(
                        "[ORCH][SPAWN] control err seq={} trace_id={} op={} node={} now_ms={} reason={}",
                        entry.seq,
                        entry.trace_id,
                        req.op,
                        req.node,
                        now_ms,
                        reason
                    );
                    build_response_packet(
                        entry.seq,
                        SPAWN_RESP_STATUS_ERROR,
                        SPAWN_REASON_INTERNAL,
                        0,
                        0,
                    )
                }
            }
        }
        abi::spawn::SPAWN_CTRL_OP_ORCH_EVENT => match record_control_orch_event(&req) {
            Ok(()) => {
                serial_println!(
                    "[ORCH][SPAWN] control ok seq={} trace_id={} op={} event={} arg0={}",
                    entry.seq,
                    entry.trace_id,
                    req.op,
                    req.node,
                    req.pid
                );
                build_response_packet(entry.seq, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 0, 0)
            }
            Err("unknown_event" | "bad_failure_stage" | "bad_storage_phase") => {
                serial_println!(
                    "[ORCH][SPAWN] control reject seq={} trace_id={} op={} event={} arg0={} reason=bad_request",
                    entry.seq,
                    entry.trace_id,
                    req.op,
                    req.node,
                    req.pid
                );
                build_response_packet(
                    entry.seq,
                    SPAWN_RESP_STATUS_INVALID,
                    SPAWN_REASON_BAD_REQUEST,
                    0,
                    0,
                )
            }
            Err(reason) => {
                serial_println!(
                    "[ORCH][SPAWN] control err seq={} trace_id={} op={} event={} arg0={} reason={}",
                    entry.seq,
                    entry.trace_id,
                    req.op,
                    req.node,
                    req.pid,
                    reason
                );
                build_response_packet(
                    entry.seq,
                    SPAWN_RESP_STATUS_ERROR,
                    SPAWN_REASON_INTERNAL,
                    0,
                    0,
                )
            }
        },
        _ => {
            serial_println!(
                "[ORCH][SPAWN] control reject seq={} trace_id={} op={} node={} pid={} reason=bad_request",
                entry.seq,
                entry.trace_id,
                req.op,
                req.node,
                req.pid
            );
            build_response_packet(
                entry.seq,
                SPAWN_RESP_STATUS_INVALID,
                SPAWN_REASON_BAD_REQUEST,
                0,
                0,
            )
        }
    }
}

fn control_mark_spawned_allows_pidless(node: u32) -> bool {
    matches!(node, abi::spawn::SPAWN_CTRL_NODE_DISPLAY_INTERACTIVE)
}

#[cfg(test)]
mod bootstrap_ring_transport_tests {
    use super::*;

    #[test]
    fn activation_failure_wire_binds_actual_trace_and_preserves_ordinary_response() {
        use abi::initial_image_activation::{
            FailureObservationV1, FailureOutcomeV1, FailurePhaseV1,
        };
        let mut packet = bind_response_owner(
            build_response_packet(9, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0),
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        );
        let mut bytes = [0; size_of::<SpawnResponseV2>() + FailureObservationV1::BYTES];
        assert_eq!(
            response_wire_payload_v1(&packet, 16, &mut bytes),
            Ok((SPAWN_MSG_KIND_RESPONSE, 24))
        );
        let draft = FailureObservationV1 {
            outcome: FailureOutcomeV1::AttemptedWithoutReceipt,
            request_seq: 9,
            request_trace: 0,
            target_pid: 4103,
            phase: FailurePhaseV1::ActivationIncomplete,
            transaction_generation: 2,
            mirror_generation: 3,
            raw_result: -abi::errno::EFAULT as i64,
            active_error_kind: 0,
            receipt: None,
        };
        packet.diagnostic = Some(Box::new(SpawnResponseDiagnostic::InitialActivationFailure(
            draft,
        )));
        assert_eq!(
            response_wire_payload_v1(&packet, 16, &mut bytes),
            Ok((
                abi::spawn::SPAWN_MSG_KIND_INITIAL_ACTIVATION_FAILURE_V1,
                168
            ))
        );
        let (_, actual) =
            abi::initial_image_activation::decode_failure_response(&bytes, 16).unwrap();
        assert_eq!(actual.request_trace, 16);
        assert_eq!(actual.raw_result, draft.raw_result);
        let prior = bytes;
        assert_eq!(
            response_wire_payload_v1(&packet, 16, &mut bytes).unwrap().1,
            168
        );
        assert_eq!(
            bytes, prior,
            "known-not-published retry keeps the same payload and does not call activation"
        );
        assert_eq!(
            packet.diagnostic.as_deref(),
            Some(&SpawnResponseDiagnostic::InitialActivationFailure(draft))
        );

        for defect in 0..4 {
            let mut malformed = bind_response_owner(
                build_response_packet(
                    9,
                    if defect == 0 {
                        SPAWN_RESP_STATUS_OK
                    } else {
                        SPAWN_RESP_STATUS_ERROR
                    },
                    SPAWN_REASON_INTERNAL,
                    if defect == 1 { 4103 } else { 0 },
                    0,
                ),
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            );
            let mut invalid = draft;
            if defect == 2 {
                invalid.request_seq += 1;
            }
            if defect == 3 {
                invalid.request_trace = 16;
            }
            malformed.diagnostic = Some(Box::new(
                SpawnResponseDiagnostic::InitialActivationFailure(invalid),
            ));
            assert_eq!(
                response_wire_payload_v1(&malformed, 16, &mut bytes),
                Err(libos_common::Error::PermissionDenied),
                "independent defect {defect}"
            );
        }
        assert!(response_wire_payload_v1(&packet, 0, &mut bytes).is_err());
    }

    #[test]
    fn gio_identity_wire_binds_the_actual_full_trace_and_rejects_cross_contract_tail() {
        use libos_common::gio_probe::{self as gio, SpawnIdentityV1};
        let draft = SpawnIdentityV1 {
            request_seq: 9,
            request_trace: 0,
            pid: 4103,
            pid_generation: 1,
            transaction_generation: 2,
            mirror_generation: 3,
            address_root: 0x5000,
            address_space_incarnation: 4,
            address_revision: 5,
            main_load_bias: 0x330000000,
            main_entry: 0x330001000,
            interpreter_load_bias: 0x340000000,
            dispatch_entry: 0x340001000,
            image_digest: [3; 32],
            load_snapshot_digest: [4; 32],
            admitted_receipt_digest: [5; 32],
        };
        let trace = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 16;
        let mut packet = bind_response_owner(
            build_response_packet(9, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 4103, 0),
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        );
        packet.diagnostic = Some(Box::new(SpawnResponseDiagnostic::GioIdentity(draft)));
        let mut bytes = [0; 24 + SpawnIdentityV1::BYTES];
        assert_eq!(
            response_wire_payload_v1(&packet, trace, &mut bytes),
            Ok((gio::IDENTITY_RESPONSE_KIND, bytes.len()))
        );
        let (response, identity) = gio::decode_identity_response(&bytes, trace).unwrap();
        assert_eq!(response.pid, 4103);
        assert_eq!(identity.request_trace, trace);
        assert_eq!(identity.main_load_bias, draft.main_load_bias);
        let prior = bytes;
        response_wire_payload_v1(&packet, trace, &mut bytes).unwrap();
        assert_eq!(bytes, prior);
        assert!(response_wire_payload_v1(&packet, 16, &mut bytes).is_err());
        packet.owner_flags = abi::spawn::SPAWN_RING_OWNER_IOOS;
        assert!(response_wire_payload_v1(&packet, trace, &mut bytes).is_err());
        packet.owner_flags = abi::spawn::SPAWN_RING_OWNER_DISPLAYOS;
        packet.payload =
            build_response_packet(9, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 4104, 0).payload;
        assert!(response_wire_payload_v1(&packet, trace, &mut bytes).is_err());
        assert_eq!(
            packet.diagnostic.as_deref(),
            Some(&SpawnResponseDiagnostic::GioIdentity(draft))
        );
    }

    #[test]
    fn request_doorbell_refresh_requires_owned_request_ring() {
        let mut state = SpawnServerState::new();
        assert_eq!(
            refresh_req_doorbell(&mut state),
            Err(SpawnRingError::BadLayout)
        );
        assert_eq!(state.req_doorbell, None);
    }

    #[test]
    fn cpu_display_native_transport_retained_token_reaches_actual_plan_bind() {
        let retained = Capability {
            res_id: ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x451).0,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 0x4510,
        };
        let mut state = SpawnServerState::new();
        state.req_doorbell = Some(retained);
        assert!(native_spawn_transport_doorbell_v1(&state).is_err());
        // Host fixture supplies ring owners and Kernel output, not EventTx
        // authority. The product getter never reads a public header token.
        let mut req = [0u64; 512];
        let mut resp = [0u64; 512];
        state.req_ring = Some(SpawnRing::new(req.as_mut_ptr() as usize, 1, 64));
        state.resp_ring = Some(SpawnRing::new(resp.as_mut_ptr() as usize, 1, 64));
        state.initialized = true;
        let cap = native_spawn_transport_doorbell_v1(&state).unwrap();
        assert_eq!(cap, retained);
        bootinfo_lite::cpu_display_native_plan_fixture(cap);
    }

    #[test]
    fn request_doorbell_mirror_preserves_the_exact_local_authority() {
        let retained = Capability {
            res_id: ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x451).0,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 0x4510,
        };
        let mut state = SpawnServerState::new();
        state.req_doorbell = Some(retained);
        assert_eq!(validate_req_doorbell_mirror(&state, Some(retained)), Ok(()));
        assert_eq!(state.req_doorbell, Some(retained));

        let mut wrong_resource = retained;
        wrong_resource.res_id ^= 1;
        let mut wrong_rights = retained;
        wrong_rights.rights ^= Rights::W.bits();
        let mut wrong_mac = retained;
        wrong_mac.mac ^= 1;
        for mirror in [
            Some(wrong_resource),
            Some(wrong_rights),
            Some(wrong_mac),
            None,
        ] {
            assert_eq!(
                validate_req_doorbell_mirror(&state, mirror),
                Err(SpawnRingError::BadLayout),
                "a public mirror must not choose or recreate request authority",
            );
            assert_eq!(state.req_doorbell, Some(retained));
        }
        state.req_doorbell = None;
        for mirror in [Some(retained), None] {
            assert_eq!(
                validate_req_doorbell_mirror(&state, mirror),
                Err(SpawnRingError::BadLayout)
            );
            assert_eq!(state.req_doorbell, None);
        }
    }

    #[test]
    fn cpu_mapping_failure_poison_is_fail_closed_without_replay() {
        let _guard = bootstrap_transport_test_guard();
        SPAWN_TRANSPORT_POISONED.store(false, Ordering::Release);
        assert_eq!(require_spawn_transport_success(true), Ok(()));
        let caps: Vec<Capability> = (1..=2 * SPAWN_RING_PAGE_COUNT)
            .map(|pfn| Capability {
                res_id: pfn as u32,
                rights: 0x63,
                mac: pfn as u64 + 1,
            })
            .collect();
        let selected =
            libos_common::spawn_transport::SpawnRingCpuCoherentV1::from_inventory(&caps, 0)
                .unwrap();
        let mut mapping = SpawnRingCpuMappingV1::new();
        let mut calls = 0;
        let result = mapping.map_once_with(selected, |_, _, _| {
            calls += 1;
            Err::<(), _>(17)
        });
        assert_eq!(calls, 1);
        assert!(mapping.failed());
        assert_eq!(
            require_spawn_transport_success(result.is_ok()),
            Err(SpawnRingError::BadLayout)
        );
        assert!(SPAWN_TRANSPORT_POISONED.load(Ordering::Acquire));
        assert!(
            mapping
                .map_once_with(selected, |_, _, _| -> Result<(), ()> {
                    panic!("partial map must not replay")
                })
                .is_err()
        );
        // Only the native fixture resets the process-global flag under its lock.
        SPAWN_TRANSPORT_POISONED.store(false, Ordering::Release);
    }

    fn ranges_overlap(
        left_start: usize,
        left_len: usize,
        right_start: usize,
        right_len: usize,
    ) -> bool {
        let Some(left_end) = left_start.checked_add(left_len) else {
            return true;
        };
        let Some(right_end) = right_start.checked_add(right_len) else {
            return true;
        };
        left_start < right_end && right_start < left_end
    }

    #[test]
    fn aarch64_bootstrap_scratch_is_disjoint_from_fixed_runtime_arenas() {
        const AARCH64_HEAP_BASE_UVA: usize = 0x0000_0003_3000_0000;
        const AARCH64_MMAP_BASE_UVA: usize = 0x0000_0003_3200_0000;
        const AARCH64_USER_LIMIT_UVA: usize = 0x0000_0003_7FFF_F000;
        const AARCH64_LEGACY_NET_RING_BASE_UVA: usize = 0x0000_0003_3000_0000;
        const AARCH64_LEGACY_NET_RING_BYTES: usize = 0x8000;
        const AARCH64_IRQ_RING2_BASE_UVA: usize = 0x0000_0003_3400_0000;
        const AARCH64_IRQ_RING2_WINDOW_BYTES: usize = 0x0200_0000;

        let scratch_base = abi::spawn::SPAWN_BOOTSTRAP_SCRATCH_BASE_UVA_AARCH64;
        let net_v1_window =
            abi::net::NET_XCHAN_V1_SLOT_COUNT * abi::net::NET_SOCK_V1_SLOT_UVA_STRIDE;
        let arenas = [
            ("spawn-request", spawn_request_base(), SPAWN_RING_MAP_BYTES),
            (
                "spawn-response",
                spawn_response_base(),
                SPAWN_RING_MAP_BYTES,
            ),
            (
                "telemetry",
                telemetry_ring::TELEMETRY_RING_BASE_UVA,
                telemetry_ring::TELEMETRY_RING_PAGE_COUNT
                    * telemetry_ring::TELEMETRY_RING_PAGE_SIZE,
            ),
            (
                "log",
                log_ring::LOG_RING_BASE_UVA,
                log_ring::LOG_RING_TOTAL_LEN,
            ),
            (
                "legacy-net",
                AARCH64_LEGACY_NET_RING_BASE_UVA,
                AARCH64_LEGACY_NET_RING_BYTES,
            ),
            (
                "net-v1-request",
                abi::net::NET_SOCK_REQ_RING_BASE_UVA_V1_AARCH64,
                net_v1_window,
            ),
            (
                "net-v1-response",
                abi::net::NET_SOCK_RESP_RING_BASE_UVA_V1_AARCH64,
                net_v1_window,
            ),
            (
                "heap",
                AARCH64_HEAP_BASE_UVA,
                AARCH64_MMAP_BASE_UVA - AARCH64_HEAP_BASE_UVA,
            ),
            (
                "mmap",
                AARCH64_MMAP_BASE_UVA,
                AARCH64_USER_LIMIT_UVA - AARCH64_MMAP_BASE_UVA,
            ),
            (
                "irq-ring2",
                AARCH64_IRQ_RING2_BASE_UVA,
                AARCH64_IRQ_RING2_WINDOW_BYTES,
            ),
        ];

        assert_eq!(scratch_base % SPAWN_RING_PAGE_SIZE, 0);
        assert_eq!(
            SPAWN_BOOTSTRAP_SCRATCH_WINDOW_BYTES_AARCH64 % SPAWN_RING_PAGE_SIZE,
            0
        );
        let scratch_end = scratch_base
            .checked_add(SPAWN_BOOTSTRAP_SCRATCH_WINDOW_BYTES_AARCH64)
            .expect("scratch end");
        let spawn_req_end = spawn_request_base()
            .checked_add(SPAWN_RING_MAP_BYTES)
            .expect("spawn request end");
        let spawn_resp_end = spawn_response_base()
            .checked_add(SPAWN_RING_MAP_BYTES)
            .expect("spawn response end");
        assert_eq!(scratch_end, 0x0000_0003_0C00_0000);
        assert!(spawn_req_end <= spawn_response_base());
        assert!(spawn_resp_end <= scratch_base);

        // `0x3_0800_0000` is also NetworkOS's PCI alias, but NetworkOS has a
        // different page-table root. Only arenas mapped into OrchestratorOS
        // participate in this same-address-space overlap contract.
        for (name, start, len) in arenas {
            assert!(
                !ranges_overlap(
                    scratch_base,
                    SPAWN_BOOTSTRAP_SCRATCH_WINDOW_BYTES_AARCH64,
                    start,
                    len,
                ),
                "bootstrap scratch overlaps {name} arena"
            );
        }
    }

    fn bootstrap_transport_test_guard() -> spin::MutexGuard<'static, ()> {
        let guard = lock_spawn_authority_for_tests();
        *SPAWN_ENDPOINT_AUTHORITY.lock() = SpawnEndpointAuthority::new();
        let mut bindings = SPAWN_STDOUT_SINK_BINDINGS.lock();
        bindings.pending.clear();
        bindings.recent.clear();
        bindings.max_trace_value = 0;
        drop(bindings);
        guard
    }

    fn endpoint_lease(endpoint_pid: u32, generation: u64) -> abi::proc::SpawnEndpointLeaseV1 {
        abi::proc::SpawnEndpointLeaseV1 {
            version: abi::proc::SPAWN_ENDPOINT_LEASE_VERSION_V1,
            size: abi::proc::SPAWN_ENDPOINT_LEASE_SIZE_V1,
            endpoint_pid,
            generation,
            token: abi::capability::CapToken {
                res_id: abi::capability::ResId::make(
                    abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
                    endpoint_pid,
                )
                .0,
                rights: abi::capability::Rights::S.bits(),
                mac: 0xA4_1000_0000 | generation,
            },
        }
    }

    fn bind_test_endpoint_lease(
        authority: &Mutex<SpawnEndpointAuthority>,
        lease: abi::proc::SpawnEndpointLeaseV1,
        expected_pid: u32,
    ) -> Result<abi::proc::SpawnEndpointLeaseV1, SpawnRequestBindingError> {
        bind_spawn_endpoint_authority_in(authority, expected_pid, |out| {
            *out = lease;
            0
        })
    }

    fn raw_transport_request<'a>(
        transport_seq: u64,
        shared_generation: u32,
        payload: &'a [u8],
    ) -> SpawnRingEntryView<'a> {
        SpawnRingEntryView {
            kind: SPAWN_MSG_KIND_REQUEST,
            flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            seq: transport_seq,
            trace_id: 0xA410,
            transport_endpoint_generation: core::num::NonZeroU32::new(shared_generation),
            payload,
        }
    }

    fn bind_test_transport_request(entry: SpawnRingEntryView<'_>) -> ConsumerBoundSpawnRequest {
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 1), pid)
            .expect("test Kernel endpoint lease");
        let snapshot =
            SpawnTransportRequestSnapshot::copy_once(entry).expect("test request payload snapshot");
        authority
            .lock()
            .bind_snapshot(snapshot)
            .expect("test consumer binding")
    }

    #[test]
    fn private_endpoint_binding_ignores_shared_diagnostic_values() {
        let _guard = bootstrap_transport_test_guard();
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 7), pid)
            .expect("Kernel lease fixture");

        let snapshot = SpawnTransportRequestSnapshot::copy_once(raw_transport_request(
            u64::MAX,
            u32::MAX,
            b"fixed-payload",
        ))
        .expect("bounded owned snapshot");
        let mut request = authority
            .lock()
            .bind_snapshot(snapshot)
            .expect("private bind");
        let endpoint = request
            .take_endpoint_context()
            .expect("one-shot endpoint context");
        assert_eq!(endpoint.endpoint_lease, endpoint_lease(pid, 7));
        assert_eq!(endpoint.request_sequence, 1);
        assert!(request.take_endpoint_context().is_none());
        let view = request.transport_view();
        assert_eq!(view.seq, u64::MAX, "transport correlation is preserved");
        assert_eq!(view.transport_endpoint_generation.unwrap().get(), u32::MAX);
        assert_eq!(view.payload, b"fixed-payload");
    }

    #[test]
    fn replayed_transport_bytes_receive_distinct_private_sequences() {
        let _guard = bootstrap_transport_test_guard();
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 8), pid)
            .expect("Kernel lease fixture");

        let mut first =
            SpawnTransportRequestSnapshot::copy_once(raw_transport_request(1, 1, b"same"))
                .and_then(|snapshot| authority.lock().bind_snapshot(snapshot))
                .expect("first private bind");
        assert_eq!(
            first
                .take_endpoint_context()
                .expect("first context")
                .request_sequence,
            1
        );
        let mut replay =
            SpawnTransportRequestSnapshot::copy_once(raw_transport_request(1, 1, b"same"))
                .and_then(|snapshot| authority.lock().bind_snapshot(snapshot))
                .expect("replay cannot choose its private sequence");
        let replay_endpoint = replay.take_endpoint_context().expect("replay context");
        assert_eq!(replay_endpoint.request_sequence, 2);
        assert_eq!(replay_endpoint.endpoint_lease.generation, 8);
    }

    #[test]
    fn private_sequence_and_lease_rotation_fail_closed() {
        let _guard = bootstrap_transport_test_guard();
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid)
            .expect("Kernel lease fixture");
        authority.lock().request_sequence = u64::MAX;
        let exhausted =
            SpawnTransportRequestSnapshot::copy_once(raw_transport_request(2, 1, b"exhausted"))
                .and_then(|snapshot| authority.lock().bind_snapshot(snapshot));
        assert!(matches!(
            exhausted,
            Err(SpawnRequestBindingError::PrivateSequenceExhausted)
        ));
        assert_eq!(authority.lock().request_sequence, u64::MAX);
        assert_eq!(
            bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid),
            Err(SpawnRequestBindingError::EndpointLeaseInvalid)
        );
        assert_eq!(
            bind_test_endpoint_lease(&authority, endpoint_lease(pid, 8), pid),
            Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
        );
    }

    #[test]
    fn endpoint_bind_failure_withholds_prior_lease_and_refuses_retry() {
        let _guard = bootstrap_transport_test_guard();
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        bind_spawn_endpoint_authority_with(pid, |out| {
            *out = endpoint_lease(pid, 7);
            0
        })
        .expect("initial lease");
        assert!(
            bind_spawn_endpoint_authority_with(pid, |out| {
                *out = endpoint_lease(pid, 8);
                -abi::errno::EFAULT
            })
            .is_err()
        );
        assert!(
            SPAWN_ENDPOINT_AUTHORITY
                .lock()
                .bootstrap_initial_image_admission(pid, spawn_policy::DISPLAYOS_PID)
                .is_err(),
            "failed copyout must not expose the old lease"
        );
        assert!(
            bind_spawn_endpoint_authority_with(pid, |_| {
                panic!("a later startup tick must not repeat an uncertain bind")
            })
            .is_err()
        );
    }

    #[test]
    fn endpoint_rebind_withholds_prior_lease_during_callback() {
        let _guard = bootstrap_transport_test_guard();
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        bind_spawn_endpoint_authority_with(pid, |out| {
            *out = endpoint_lease(pid, 7);
            0
        })
        .expect("initial lease");
        let lease = bind_spawn_endpoint_authority_with(pid, |out| {
            let snapshot =
                SpawnTransportRequestSnapshot::copy_once(raw_transport_request(3, 1, b"request"))
                    .unwrap();
            assert!(matches!(
                bind_consumer_owned_spawn_request(snapshot),
                Err(SpawnRequestBindingError::EndpointBinding)
            ));
            assert!(
                SPAWN_ENDPOINT_AUTHORITY
                    .lock()
                    .bootstrap_initial_image_admission(pid, spawn_policy::DISPLAYOS_PID)
                    .is_err(),
                "binding must withhold the old lease"
            );
            assert!(
                bind_spawn_endpoint_authority_with(pid, |_| {
                    panic!("concurrent binding must not enter the Kernel")
                })
                .is_err()
            );
            *out = endpoint_lease(pid, 8);
            0
        })
        .expect("the first binder can still publish its exact result");
        assert_eq!(lease.generation, 8);
    }

    #[test]
    fn endpoint_bind_invalid_refresh_is_sticky_and_never_reuses_sequence() {
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        let mut wrong_token = endpoint_lease(pid, 10);
        wrong_token.token.rights = 0;
        for invalid in [
            endpoint_lease(pid, 9),
            endpoint_lease(pid, 8),
            endpoint_lease(spawn_policy::DISPLAYOS_PID, 10),
            endpoint_lease(pid, 0),
            wrong_token,
        ] {
            let authority = Mutex::new(SpawnEndpointAuthority::new());
            bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid).unwrap();
            authority.lock().request_sequence = 42;
            assert_eq!(
                bind_test_endpoint_lease(&authority, invalid, pid),
                Err(SpawnRequestBindingError::EndpointLeaseInvalid)
            );
            assert_eq!(authority.lock().request_sequence, 42);
            assert_eq!(
                authority.lock().lease(),
                Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
            );
            assert_eq!(
                bind_spawn_endpoint_authority_in(&authority, pid, |_| {
                    panic!("invalid refresh must not be retried")
                }),
                Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
            );
            let snapshot =
                SpawnTransportRequestSnapshot::copy_once(raw_transport_request(3, 1, b"request"))
                    .unwrap();
            assert!(matches!(
                authority.lock().bind_snapshot(snapshot),
                Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
            ));
        }
    }

    #[test]
    fn endpoint_bind_rejected_before_callback_preserves_live_owner() {
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        let lease = bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid).unwrap();
        assert_eq!(
            bind_spawn_endpoint_authority_in(&authority, spawn_policy::DISPLAYOS_PID, |_| {
                panic!("wrong expected owner must not call the Kernel")
            }),
            Err(SpawnRequestBindingError::EndpointLeaseInvalid)
        );
        assert_eq!(authority.lock().lease(), Ok(lease));
    }

    #[test]
    fn endpoint_bind_concurrent_rejection_does_not_poison_first_binder() {
        let authority = std::sync::Arc::new(Mutex::new(SpawnEndpointAuthority::new()));
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid).unwrap();
        let entered = std::sync::Arc::new(std::sync::Barrier::new(2));
        let release = std::sync::Arc::new(std::sync::Barrier::new(2));
        let first = std::thread::spawn({
            let authority = authority.clone();
            let entered = entered.clone();
            let release = release.clone();
            move || {
                bind_spawn_endpoint_authority_in(&authority, pid, |out| {
                    entered.wait();
                    release.wait();
                    *out = endpoint_lease(pid, 10);
                    0
                })
            }
        });
        entered.wait();
        let mut invoked = false;
        let rejected = bind_spawn_endpoint_authority_in(&authority, pid, |_| {
            invoked = true;
            0
        });
        let unavailable = authority.lock().lease();
        release.wait();
        let completed = first.join().unwrap();
        assert!(!invoked);
        assert_eq!(rejected, Err(SpawnRequestBindingError::EndpointBinding));
        assert_eq!(unavailable, Err(SpawnRequestBindingError::EndpointBinding));
        assert_eq!(completed, Ok(endpoint_lease(pid, 10)));
        assert_eq!(authority.lock().lease(), completed);
    }

    #[test]
    fn endpoint_bind_unwind_keeps_unknown_instead_of_old_lease() {
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = bind_spawn_endpoint_authority_in(&authority, pid, |_| {
                panic!("effect outcome lost")
            });
        }));
        assert!(result.is_err());
        assert_eq!(
            authority.lock().lease(),
            Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
        );
        assert_eq!(
            bind_spawn_endpoint_authority_in(&authority, pid, |_| panic!(
                "unwind cannot authorize retry"
            )),
            Err(SpawnRequestBindingError::EndpointOutcomeUnknown)
        );
    }

    #[test]
    fn endpoint_sequence_exhaustion_resets_only_on_successful_explicit_rotation() {
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 9), pid).unwrap();
        authority.lock().request_sequence = u64::MAX - 1;
        let snapshot = || {
            SpawnTransportRequestSnapshot::copy_once(raw_transport_request(3, 1, b"request"))
                .unwrap()
        };
        let mut last = authority.lock().bind_snapshot(snapshot()).unwrap();
        assert_eq!(
            last.take_endpoint_context().unwrap().request_sequence,
            u64::MAX
        );
        assert!(matches!(
            authority.lock().bind_snapshot(snapshot()),
            Err(SpawnRequestBindingError::PrivateSequenceExhausted)
        ));
        assert_eq!(authority.lock().request_sequence, u64::MAX);
        bind_test_endpoint_lease(&authority, endpoint_lease(pid, 10), pid).unwrap();
        let mut first = authority.lock().bind_snapshot(snapshot()).unwrap();
        let context = first.take_endpoint_context().unwrap();
        assert_eq!(context.request_sequence, 1);
        assert_eq!(context.endpoint_lease.generation, 10);
        assert!(last.take_endpoint_context().is_none());
    }

    #[test]
    fn endpoint_bind_requires_exact_zero_status_and_validated_kernel_lease() {
        let _guard = bootstrap_transport_test_guard();
        let pid = spawn_policy::ORCHESTRATOROS_PID;
        assert!(matches!(
            bind_spawn_endpoint_authority_with(pid, |_| 1),
            Err(SpawnRequestBindingError::EndpointBindFailed)
        ));
        *SPAWN_ENDPOINT_AUTHORITY.lock() = SpawnEndpointAuthority::new();
        assert!(matches!(
            bind_spawn_endpoint_authority_with(pid, |out| {
                *out = endpoint_lease(pid, 0);
                0
            }),
            Err(SpawnRequestBindingError::EndpointLeaseInvalid)
        ));
        *SPAWN_ENDPOINT_AUTHORITY.lock() = SpawnEndpointAuthority::new();
        let lease = bind_spawn_endpoint_authority_with(pid, |out| {
            *out = endpoint_lease(pid, 10);
            0
        })
        .expect("exact Kernel lease fixture");
        assert_eq!(lease.endpoint_pid, pid);
        assert_eq!(lease.generation, 10);
    }

    #[test]
    fn bootstrap_admission_snapshots_exact_private_endpoint_authority() {
        let _guard = bootstrap_transport_test_guard();
        let holder = spawn_policy::ORCHESTRATOROS_PID;
        let target = spawn_policy::DISPLAYOS_PID;
        let authority = Mutex::new(SpawnEndpointAuthority::new());
        assert!(matches!(
            authority
                .lock()
                .bootstrap_initial_image_admission(holder, target),
            Err(SpawnRequestBindingError::EndpointUnbound)
        ));
        bind_test_endpoint_lease(&authority, endpoint_lease(holder, 11), holder)
            .expect("exact Kernel endpoint lease");
        let admission = authority
            .lock()
            .bootstrap_initial_image_admission(holder, target)
            .expect("bootstrap admission");
        assert_eq!(admission.holder_pid, holder);
        assert_eq!(admission.expected_reserved_pid, target);
        assert_eq!(admission.endpoint_lease.generation, 11);
        assert_eq!(
            abi::proc::validate_bootstrap_initial_image_admission_v1(&admission),
            Ok(())
        );
        assert!(matches!(
            authority
                .lock()
                .bootstrap_initial_image_admission(target, target),
            Err(SpawnRequestBindingError::EndpointLeaseInvalid)
        ));
    }

    fn stdout_sink_capability(sink_id: u32) -> abi::log::LogSinkCapabilityV1 {
        let generation = sink_id.saturating_add(1);
        abi::log::LogSinkCapabilityV1 {
            version: abi::log::LOG_SINK_CAPABILITY_VERSION_V1,
            flags: abi::log::LOG_SINK_CAPABILITY_FLAG_STRICT,
            sink_id,
            owner_pid: spawn_policy::DISPLAYOS_PID,
            generation,
            token: abi::capability::CapToken {
                res_id: abi::log::log_sink_resource_id(sink_id, generation),
                rights: abi::log::LOG_SINK_CAPABILITY_REQUIRED_RIGHTS,
                mac: 0x1020_3040_5060_7000 | u64::from(sink_id),
            },
        }
    }

    fn stdout_sink_bind_payload(
        trace_id: u64,
        capability: abi::log::LogSinkCapabilityV1,
    ) -> Vec<u8> {
        let req = abi::spawn::SpawnStdoutSinkBindRequestV2 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            op: abi::spawn::SPAWN_CTRL_OP_BIND_STDOUT_SINK,
            capability,
            spawn_trace_id: trace_id,
        };
        let mut payload = alloc::vec![
            0u8;
            size_of::<abi::spawn::SpawnStdoutSinkBindRequestV2>()
        ];
        unsafe {
            core::ptr::write_unaligned(
                payload
                    .as_mut_ptr()
                    .cast::<abi::spawn::SpawnStdoutSinkBindRequestV2>(),
                req,
            );
        }
        payload
    }

    fn removed_numeric_stdout_sink_bind_corpus(trace_id: u64, sink_id: u32) -> [u8; 24] {
        let mut payload = [0u8; 24];
        payload[0..4].copy_from_slice(&abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1.to_le_bytes());
        payload[4..8].copy_from_slice(&abi::spawn::SPAWN_CTRL_OP_BIND_STDOUT_SINK.to_le_bytes());
        payload[8..12].copy_from_slice(&sink_id.to_le_bytes());
        payload[16..24].copy_from_slice(&trace_id.to_le_bytes());
        payload
    }

    fn stdout_sink_entry<'a>(
        seq: u64,
        trace_id: u64,
        owner: u32,
        payload: &'a [u8],
    ) -> SpawnRingEntryView<'a> {
        SpawnRingEntryView {
            kind: SPAWN_MSG_KIND_REQUEST,
            flags: owner,
            seq,
            trace_id,
            transport_endpoint_generation: core::num::NonZeroU32::new(1),
            payload,
        }
    }

    #[test]
    fn stdout_sink_binding_is_displayos_owned_and_consumed_once() {
        let _guard = bootstrap_transport_test_guard();
        let trace_id = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1;
        let capability = stdout_sink_capability(7);
        let payload = stdout_sink_bind_payload(trace_id, capability);
        let control = stdout_sink_entry(
            10,
            trace_id,
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            &payload,
        );
        assert_eq!(
            register_spawn_stdout_sink_binding(control),
            Ok(SpawnStdoutSinkBinding {
                trace_id,
                capability,
                control_seq: 10,
            })
        );

        assert_eq!(
            take_spawn_stdout_sink_binding(stdout_sink_entry(
                11,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_IOOS,
                &[],
            )),
            SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::WrongOwner)
        );

        let spawn = stdout_sink_entry(12, trace_id, abi::spawn::SPAWN_RING_OWNER_DISPLAYOS, &[]);
        assert_eq!(
            take_spawn_stdout_sink_binding(spawn),
            SpawnStdoutSinkBindingLookup::Bound(SpawnStdoutSinkBinding {
                trace_id,
                capability,
                control_seq: 10,
            })
        );
        assert_eq!(
            take_spawn_stdout_sink_binding(spawn),
            SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::Missing)
        );
    }

    #[test]
    fn stdout_sink_binding_rejects_wrong_owner_zero_fields_and_duplicates() {
        let _guard = bootstrap_transport_test_guard();
        let trace_id = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 2;
        let capability = stdout_sink_capability(8);
        let payload = stdout_sink_bind_payload(trace_id, capability);
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                20,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_IOOS,
                &payload,
            )),
            Err(SpawnStdoutSinkBindingError::WrongOwner)
        );

        let wrong_capability_owner = stdout_sink_bind_payload(
            trace_id,
            abi::log::LogSinkCapabilityV1 {
                owner_pid: spawn_policy::DISPLAYOS_PID + 1,
                ..capability
            },
        );
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                20,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &wrong_capability_owner,
            )),
            Err(SpawnStdoutSinkBindingError::WrongCapabilityOwner)
        );

        let removed_numeric = removed_numeric_stdout_sink_bind_corpus(trace_id, capability.sink_id);
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                20,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &removed_numeric,
            )),
            Err(SpawnStdoutSinkBindingError::InvalidControl)
        );

        let zero_sink = stdout_sink_bind_payload(
            trace_id,
            abi::log::LogSinkCapabilityV1 {
                sink_id: 0,
                ..capability
            },
        );
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                21,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &zero_sink,
            )),
            Err(SpawnStdoutSinkBindingError::InvalidControl)
        );
        let zero_generation = stdout_sink_bind_payload(
            trace_id,
            abi::log::LogSinkCapabilityV1 {
                generation: 0,
                ..capability
            },
        );
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                21,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &zero_generation,
            )),
            Err(SpawnStdoutSinkBindingError::InvalidControl)
        );
        let zero_token = stdout_sink_bind_payload(
            trace_id,
            abi::log::LogSinkCapabilityV1 {
                token: abi::capability::CapToken::empty(),
                ..capability
            },
        );
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                21,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &zero_token,
            )),
            Err(SpawnStdoutSinkBindingError::InvalidControl)
        );
        let zero_trace = stdout_sink_bind_payload(0, capability);
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                22,
                0,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &zero_trace,
            )),
            Err(SpawnStdoutSinkBindingError::InvalidControl)
        );

        assert!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                23,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &payload,
            ))
            .is_ok()
        );
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                24,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &payload,
            )),
            Err(SpawnStdoutSinkBindingError::DuplicateOrStale)
        );
        let conflict = stdout_sink_bind_payload(trace_id, stdout_sink_capability(9));
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                25,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &conflict,
            )),
            Err(SpawnStdoutSinkBindingError::Conflict)
        );
    }

    #[test]
    fn stdout_sink_binding_missing_and_stale_requests_fail_closed() {
        let _guard = bootstrap_transport_test_guard();
        let trace_id = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 3;
        let missing = stdout_sink_entry(30, trace_id, abi::spawn::SPAWN_RING_OWNER_DISPLAYOS, &[]);
        assert_eq!(
            take_spawn_stdout_sink_binding(missing),
            SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::Missing)
        );

        let payload = stdout_sink_bind_payload(trace_id, stdout_sink_capability(10));
        register_spawn_stdout_sink_binding(stdout_sink_entry(
            31,
            trace_id,
            abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            &payload,
        ))
        .expect("binding registered");
        let stale_seq = 31 + SPAWN_STDOUT_SINK_BINDING_MAX_SEQ_GAP + 1;
        assert_eq!(
            take_spawn_stdout_sink_binding(stdout_sink_entry(
                stale_seq,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &[],
            )),
            SpawnStdoutSinkBindingLookup::Reject(SpawnStdoutSinkBindingError::Stale)
        );

        assert_eq!(
            take_spawn_stdout_sink_binding(stdout_sink_entry(
                1,
                0x44,
                abi::spawn::SPAWN_RING_OWNER_IOOS,
                &[],
            )),
            SpawnStdoutSinkBindingLookup::None,
            "existing untracked spawn remains unaffected"
        );
    }

    #[test]
    fn stdout_sink_binding_pending_registry_is_bounded() {
        let _guard = bootstrap_transport_test_guard();
        for idx in 0..SPAWN_STDOUT_SINK_BINDING_CAP {
            let trace_id =
                abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | (100 + idx as u64);
            let payload =
                stdout_sink_bind_payload(trace_id, stdout_sink_capability(20 + idx as u32));
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                100 + idx as u64,
                trace_id,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &payload,
            ))
            .expect("binding within capacity");
        }
        let overflow_trace = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 999;
        let overflow_payload = stdout_sink_bind_payload(overflow_trace, stdout_sink_capability(99));
        assert_eq!(
            register_spawn_stdout_sink_binding(stdout_sink_entry(
                100 + SPAWN_STDOUT_SINK_BINDING_CAP as u64,
                overflow_trace,
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                &overflow_payload,
            )),
            Err(SpawnStdoutSinkBindingError::RegistryFull)
        );
    }

    fn issue_control(req: abi::spawn::SpawnControlRequestV1, seq: u64) -> SpawnResponseV2 {
        let payload = unsafe {
            core::slice::from_raw_parts(
                (&req as *const abi::spawn::SpawnControlRequestV1).cast::<u8>(),
                size_of::<abi::spawn::SpawnControlRequestV1>(),
            )
        };
        let packet = handle_control_request(
            SpawnRingEntryView {
                kind: SPAWN_MSG_KIND_REQUEST,
                flags: 0,
                seq,
                trace_id: 0x5500 + seq,
                transport_endpoint_generation: core::num::NonZeroU32::new(1),
                payload,
            },
        );
        unsafe { read_unaligned(&packet.payload, 0) }
    }

    fn issue_event(event: u32, arg0: u32, now_ms: u64, seq: u64) -> SpawnResponseV2 {
        issue_control(
            abi::spawn::SpawnControlRequestV1 {
                abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
                op: abi::spawn::SPAWN_CTRL_OP_ORCH_EVENT,
                node: event,
                pid: arg0,
                reserved0: now_ms as u32,
                reserved1: (now_ms >> 32) as u32,
            },
            seq,
        )
    }

    #[test]
    fn bootstrap_request_uses_strict_integrity_and_unbound_namespace() {
        let payload = build_bootstrap_request(SandboxServiceKind::DISPLAY, "displayos")
            .expect("bootstrap request");
        let req = validate_spawn_request_v1(&payload).expect("valid bootstrap request");
        assert_eq!(req.header.sandbox.service_kind, SandboxServiceKind::DISPLAY);
        assert!(req.image_bytes().is_empty());
        assert_eq!(
            req.argv().map(|s| req.str_slice(s)).collect::<Vec<_>>(),
            ["displayos"]
        );
        assert_eq!(req.header.runtime, RuntimeId::NATIVE);
        assert_eq!(req.header.image.kind, ImageKind::KEX);
        assert_eq!(req.header.domain.entry.kind, EntryKind::LIBOS);
        assert_eq!(req.header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
        assert!(req.header.namespace_hint.is_unbound());
        assert_ne!(req.header.namespace_hint.raw(), NamespaceId::root().raw());
        assert_eq!(req.header.integrity.hash_alg, 0);
        assert!(req.integrity_hash_bytes().is_empty());
    }

    #[test]
    fn a_consuming_display_defers_its_reply_without_blocking_io_or_replaying() {
        let _guard = bootstrap_transport_test_guard();
        let mut state = SpawnServerState::new();
        let mut backing = alloc::vec![0u64; (SPAWN_RING_HEADER_BYTES + 2 * 1024).div_ceil(8)];
        let base = backing.as_mut_ptr() as usize;
        let receiver = SpawnRing::new(base, 2, 1024);
        // Own the entire aligned allocation for the lifetime of both views.
        unsafe { receiver.init().unwrap() };
        state.resp_ring = Some(SpawnRing::new(base, 2, 1024));
        let display = SpawnRingLaneV2::DisplayOs;
        let io = SpawnRingLaneV2::IoOs;
        let flags =
            |lane: SpawnRingLaneV2| abi::spawn::spawn_ring_owner_pid_flags(lane.owner(), 41);
        receiver
            .try_push_on_lane_with_trace(
                display,
                SPAWN_MSG_KIND_RESPONSE,
                flags(display),
                1,
                b"first",
            )
            .unwrap();
        for (lane, trace_id) in [(display, 2), (io, 3)] {
            let packet =
                build_response_packet(trace_id, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 0, 0);
            assert!(
                state
                    .pending_responses
                    .try_enqueue(PendingSpawnResponse {
                        packet: bind_response_owner(packet, flags(lane)),
                        trace_id,
                        #[cfg(feature = "gtk-cold-search119")]
                        cold_trace: None,
                        gtk_startup_request_seq: 0,
                    })
                    .is_ok()
            );
        }
        let mut sink = SpawnRingConsumeSinkV2::<(), 3>::new();
        receiver
            .try_consume_on_lane_with_sink(display, &mut sink, |first| {
                flush_responses_with_clock(&mut state, || Some(10)).unwrap();
                assert!(state.response_drain[0].is_some());
                assert_eq!(state.pending_responses.len(), 1);
                assert_eq!(receiver.lane_fill_len(io), Ok(1));
                flush_responses_with_clock(&mut state, || Some(10)).unwrap();
                assert_eq!(first.payload, b"first");
                SpawnRingConsumeDecisionV2::Retry
            })
            .unwrap();
        // Returning the entry to READY leaves the same reply outstanding.
        // A Full observation between two receives cannot buy a fresh timeout.
        flush_responses_with_clock(&mut state, || Some(11)).unwrap();
        let limit = 10 + ResponseDrain::STALL_TICKS;
        receiver
            .try_consume_on_lane_with_sink(display, &mut sink, |first| {
                flush_responses_with_clock(&mut state, || Some(limit)).unwrap();
                assert_eq!(state.response_drain[0].unwrap().since, 10);
                assert_eq!(state.pending_responses.len(), 1);
                assert_eq!(first.payload, b"first");
                SpawnRingConsumeDecisionV2::Commit(())
            })
            .unwrap();
        // Once free, even a second flush in the same tick must publish.
        flush_responses_with_clock(&mut state, || Some(limit)).unwrap();
        assert!(state.response_drain[0].is_none());
        assert_eq!(state.pending_responses.len(), 0);
        for (lane, trace) in [(display, 2), (io, 3)] {
            assert_eq!(receiver.lane_fill_len(lane), Ok(1));
            receiver
                .try_consume_on_lane_with_sink(lane, &mut sink, |entry| {
                    assert_eq!(entry.trace_id, trace);
                    SpawnRingConsumeDecisionV2::Commit(())
                })
                .unwrap();
        }
        flush_responses_with_clock(&mut state, || Some(limit + 1)).unwrap();
        assert_eq!(receiver.fill_len(), 0);
    }

    #[test]
    fn response_drain_is_bounded_by_the_same_consumers_progress() {
        let mut display = None;
        let mut io = None;
        assert!(!ResponseDrain::observe(&mut display, 1, None));
        assert!(ResponseDrain::observe(&mut display, 1, Some(10)));
        let limit = 10 + ResponseDrain::STALL_TICKS;
        assert!(ResponseDrain::observe(&mut display, 1, Some(limit - 1)));
        assert!(ResponseDrain::observe(&mut io, 2, Some(limit)));
        assert!(!ResponseDrain::observe(&mut display, 1, Some(limit)));
        assert!(!ResponseDrain::observe(&mut display, 1, Some(limit + 1)));
        assert!(ResponseDrain::observe(&mut display, 2, Some(limit + 1)));
        assert!(!ResponseDrain::observe(&mut display, 2, Some(limit)));
        assert!(ResponseDrain::observe(&mut io, 2, Some(limit + 1)));
    }

    #[test]
    fn pending_response_keeps_trace_in_preallocated_queue_item() {
        let _guard = bootstrap_transport_test_guard();
        let pending = PendingSpawnResponse {
            packet: build_response_packet(10, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 0, 0),
            trace_id: 0xaaaa,
            #[cfg(feature = "gtk-cold-search119")]
            cold_trace: None,
            gtk_startup_request_seq: 0,
        };
        assert_eq!(response_req_seq(&pending.packet), Some(10));
        assert_eq!(pending.trace_id, 0xaaaa);
    }

    #[test]
    fn pending_response_backpressure_activates_after_decoupled_backlog() {
        let _guard = bootstrap_transport_test_guard();
        let mut state = SpawnServerState::new();
        assert!(!pending_response_backpressure_active(
            &state,
            SpawnRingLaneV2::DisplayOs
        ));
        assert!(MAX_PENDING_RESPONSES_PER_LANE > SPAWN_RING_ENTRY_COUNT as usize);

        for _ in 0..(MAX_PENDING_RESPONSES_PER_LANE - 1) {
            assert!(
                state
                    .pending_responses
                    .try_enqueue(PendingSpawnResponse {
                        packet: SpawnResponsePacket {
                            payload: [0u8; size_of::<SpawnResponseV2>()],
                            owner_flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                            deferred_endpoint_bound: None,
                            diagnostic: None,
                        },
                        trace_id: 1,
                        #[cfg(feature = "gtk-cold-search119")]
                        cold_trace: None,
                        gtk_startup_request_seq: 0,
                    })
                    .is_ok()
            );
        }

        assert!(!pending_response_backpressure_active(
            &state,
            SpawnRingLaneV2::DisplayOs
        ));
        assert!(
            state
                .pending_responses
                .try_enqueue(PendingSpawnResponse {
                    packet: SpawnResponsePacket {
                        payload: [0u8; size_of::<SpawnResponseV2>()],
                        owner_flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                        deferred_endpoint_bound: None,
                        diagnostic: None,
                    },
                    trace_id: 2,
                    #[cfg(feature = "gtk-cold-search119")]
                    cold_trace: None,
                    gtk_startup_request_seq: 0,
                })
                .is_ok()
        );
        assert!(pending_response_backpressure_active(
            &state,
            SpawnRingLaneV2::DisplayOs
        ));
        assert!(!pending_response_backpressure_active(
            &state,
            SpawnRingLaneV2::IoOs
        ));
        assert_eq!(
            state.pending_responses.len(),
            MAX_PENDING_RESPONSES_PER_LANE
        );
    }

    #[test]
    fn pending_response_sink_is_preallocated_at_construction() {
        let _guard = bootstrap_transport_test_guard();
        let state = SpawnServerState::new();
        assert!(state.pending_responses.is_empty());
        assert_eq!(
            state.pending_responses.capacity(),
            MAX_PENDING_RESPONSES_TOTAL
        );
    }

    #[test]
    fn fixed_pending_response_sink_rejects_overflow_without_allocation() {
        let _guard = bootstrap_transport_test_guard();
        let mut state = SpawnServerState::new();
        let capacity = state.pending_responses.capacity();
        assert_eq!(capacity, MAX_PENDING_RESPONSES_TOTAL);
        for index in 0..MAX_PENDING_RESPONSES_TOTAL {
            let owner_flags = if index.is_multiple_of(2) {
                abi::spawn::SPAWN_RING_OWNER_DISPLAYOS
            } else {
                abi::spawn::spawn_ring_owner_pid_flags(abi::spawn::SPAWN_RING_OWNER_IOOS, 41)
            };
            assert!(
                state
                    .pending_responses
                    .try_enqueue(PendingSpawnResponse {
                        packet: SpawnResponsePacket {
                            payload: [0u8; size_of::<SpawnResponseV2>()],
                            owner_flags,
                            deferred_endpoint_bound: None,
                            diagnostic: None,
                        },
                        trace_id: index as u64 + 1,
                        #[cfg(feature = "gtk-cold-search119")]
                        cold_trace: None,
                        gtk_startup_request_seq: 0,
                    })
                    .is_ok()
            );
        }
        assert_eq!(state.pending_responses.capacity(), capacity);
        assert!(
            state
                .pending_responses
                .try_enqueue(PendingSpawnResponse {
                    packet: SpawnResponsePacket {
                        payload: [0u8; size_of::<SpawnResponseV2>()],
                        owner_flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                        deferred_endpoint_bound: None,
                        diagnostic: None,
                    },
                    trace_id: u64::MAX,
                    #[cfg(feature = "gtk-cold-search119")]
                    cold_trace: None,
                    gtk_startup_request_seq: 0,
                })
                .is_err()
        );
    }

    #[test]
    fn response_packet_echoes_request_owner_flags() {
        let _guard = bootstrap_transport_test_guard();
        let payload = [0u8; 1];
        let mut request = bind_test_transport_request(SpawnRingEntryView {
            kind: SPAWN_MSG_KIND_REQUEST,
            flags: abi::spawn::SPAWN_RING_OWNER_IOOS,
            seq: 44,
            trace_id: 0x4444,
            transport_endpoint_generation: core::num::NonZeroU32::new(1),
            payload: &payload,
        });
        let packet = handle_spawn_request(
            &mut request,
            core::ptr::null(),
            &mut DiagGrantState::new(),
            None,
            &mut |_| {},
        );

        assert_eq!(
            abi::spawn::spawn_ring_entry_owner(packet.owner_flags),
            abi::spawn::SPAWN_RING_OWNER_IOOS
        );
    }

    #[test]
    fn unexpected_ring_kind_returns_typed_invalid_response() {
        let _guard = bootstrap_transport_test_guard();
        let payload = 1u32.to_ne_bytes();
        let mut request = bind_test_transport_request(SpawnRingEntryView {
            kind: SPAWN_MSG_KIND_RESPONSE,
            flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
            seq: 46,
            trace_id: 0x4646,
            transport_endpoint_generation: None,
            payload: &payload,
        });
        let packet = handle_spawn_request(
            &mut request,
            core::ptr::null(),
            &mut DiagGrantState::new(),
            None,
            &mut |_| {},
        );
        let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
        assert_eq!(response.req_seq, 46);
        assert_eq!(response.status, SPAWN_RESP_STATUS_INVALID);
        assert_eq!(response.reason, SPAWN_REASON_BAD_REQUEST);
    }

    #[test]
    fn binding_failure_action_is_retry_or_typed_invalidation() {
        for error in [
            SpawnRequestBindingError::PayloadTooLarge,
            SpawnRequestBindingError::PayloadSnapshotUnavailable,
            SpawnRequestBindingError::EndpointUnbound,
            SpawnRequestBindingError::EndpointBinding,
            SpawnRequestBindingError::EndpointBindFailed,
            SpawnRequestBindingError::EndpointOutcomeUnknown,
            SpawnRequestBindingError::EndpointLeaseInvalid,
            SpawnRequestBindingError::PrivateSequenceExhausted,
        ] {
            assert_eq!(
                error.retryable(),
                matches!(
                    binding_failure_action(49, error),
                    SpawnRequestBindingAction::Retry
                )
            );
        }
        for error in [
            SpawnRequestBindingError::EndpointOutcomeUnknown,
            SpawnRequestBindingError::EndpointBindFailed,
        ] {
            let SpawnRequestBindingAction::Invalidate(packet) = binding_failure_action(49, error)
            else {
                panic!("unknown outcome is terminal")
            };
            let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
            assert_eq!(
                (
                    response.req_seq,
                    response.status,
                    response.reason,
                    response.pid,
                    response.cap_count
                ),
                (49, SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL, 0, 0)
            );
        }
        assert!(matches!(
            binding_failure_action(47, SpawnRequestBindingError::EndpointUnbound),
            SpawnRequestBindingAction::Retry
        ));
        let SpawnRequestBindingAction::Invalidate(packet) =
            binding_failure_action(48, SpawnRequestBindingError::EndpointLeaseInvalid)
        else {
            panic!("irreversible binding failure must carry a response")
        };
        let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
        assert_eq!(response.req_seq, 48);
        assert_eq!(response.status, SPAWN_RESP_STATUS_INVALID);
    }

    #[test]
    fn control_response_packet_echoes_request_owner_flags() {
        let _guard = bootstrap_transport_test_guard();
        let req = abi::spawn::SpawnControlRequestV1 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            op: abi::spawn::SPAWN_CTRL_OP_HEARTBEAT,
            node: abi::spawn::SPAWN_CTRL_NODE_DIAGNOSTICS,
            pid: 0,
            reserved0: 0,
            reserved1: 0,
        };
        let payload = unsafe {
            core::slice::from_raw_parts(
                (&req as *const abi::spawn::SpawnControlRequestV1).cast::<u8>(),
                size_of::<abi::spawn::SpawnControlRequestV1>(),
            )
        };
        let mut request = bind_test_transport_request(SpawnRingEntryView {
            kind: SPAWN_MSG_KIND_REQUEST,
            flags: abi::spawn::SPAWN_RING_OWNER_IOOS,
            seq: 45,
            trace_id: 0x4545,
            transport_endpoint_generation: core::num::NonZeroU32::new(1),
            payload,
        });
        let packet = handle_spawn_request(
            &mut request,
            core::ptr::null(),
            &mut DiagGrantState::new(),
            None,
            &mut |_| {},
        );

        assert_eq!(
            abi::spawn::spawn_ring_entry_owner(packet.owner_flags),
            abi::spawn::SPAWN_RING_OWNER_IOOS
        );
    }

    #[test]
    fn mmio_unproject_public_transport_cannot_replace_private_consumer_context() {
        let _guard = bootstrap_transport_test_guard();
        let report = abi::endpoint_mmio::UnprojectReportV1 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            operation: abi::spawn::SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT,
            spawn_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            spawn_req_seq: 8,
            image_digest: abi::proof::Digest256::from_bytes([7; 32]),
            read: abi::endpoint_mmio::CpuReadObservationV1 {
                magic: abi::endpoint_mmio::CpuReadObservationV1::MAGIC,
                version: 1,
                size: 88,
                pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 7,
                descriptor: abi::endpoint_mmio::Descriptor {
                    version: 1,
                    size: 64,
                    flags: 3,
                    generation: 2,
                    endpoint_resource: 0xf0000002,
                    endpoint: 24,
                    virtual_start: 0x334000000,
                    byte_len: 4096,
                    permissions: 1,
                    page_count: 1,
                    endpoint_incarnation: 3,
                    address_space_incarnation: 4,
                },
                ..Default::default()
            },
        };
        assert!(report.canonical());
        let payload = report.encode();
        for generation in [None, core::num::NonZeroU32::new(1)] {
            let entry = SpawnRingEntryView {
                kind: SPAWN_MSG_KIND_REQUEST,
                flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                seq: 10,
                trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 11,
                transport_endpoint_generation: generation,
                payload: &payload,
            };
            let mut request = ConsumerBoundSpawnRequest {
                #[cfg(feature = "gtk-cold-search119")]
                cold_trace: None,
                transport: SpawnTransportRequestSnapshot::copy_once(entry).unwrap(),
                endpoint: None,
            };
            let packet = handle_spawn_request(
                &mut request,
                core::ptr::null(),
                &mut DiagGrantState::new(),
                None,
                &mut |_| {},
            );
            let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
            assert_eq!(response.status, SPAWN_RESP_STATUS_INVALID);
            assert_eq!(response.reason, SPAWN_REASON_POLICY_DENY);
            assert_eq!(response.pid, 0);
            assert_eq!(response.cap_count, 0);
            let raw = handle_control_request(entry);
            let raw_response: SpawnResponseV2 = unsafe { read_unaligned(&raw.payload, 0) };
            assert_eq!(raw_response.status, SPAWN_RESP_STATUS_INVALID);
            assert_eq!(raw_response.pid, 0);
            assert_eq!(raw_response.cap_count, 0);
        }
    }

    #[test]
    fn gpu_control_raw_transport_and_labels_never_create_private_ingress() {
        use libos_common::virtio::gpu_probe::control::{ControlV1, PREPARE, ReadyV1};
        let _guard = bootstrap_transport_test_guard();
        let control = ControlV1 {
            operation: PREPARE,
            spawn_seq: 8,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            image_digest: [7; 32],
            ready: ReadyV1 {
                pid: 0x1701,
                endpoint: 24,
                endpoint_resource: 0xf0000002,
                projection_generation: 2,
                endpoint_incarnation: 3,
                address_space_incarnation: 4,
                offered: 3 << 32,
                config_generation: 0,
                ram_mapping_generation: 5,
                notify_offsets: [0, 4],
                queue_iovas: [0x40000000, 0x40002000],
            },
        };
        assert!(control.canonical());
        let payload = control.encode();
        for generation in [None, core::num::NonZeroU32::new(1)] {
            let entry = SpawnRingEntryView {
                kind: SPAWN_MSG_KIND_REQUEST,
                flags: abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                seq: 10,
                trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 11,
                transport_endpoint_generation: generation,
                payload: &payload,
            };
            let mut request = ConsumerBoundSpawnRequest {
                #[cfg(feature = "gtk-cold-search119")]
                cold_trace: None,
                transport: SpawnTransportRequestSnapshot::copy_once(entry).unwrap(),
                endpoint: None,
            };
            let packet = handle_spawn_request(
                &mut request,
                core::ptr::null(),
                &mut DiagGrantState::new(),
                None,
                &mut |_| {},
            );
            let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
            assert_eq!(response.status, SPAWN_RESP_STATUS_ERROR);
            assert_eq!(response.pid, 0);
            assert_eq!(response.cap_count, 0);
            let raw = handle_control_request(entry);
            let response: SpawnResponseV2 = unsafe { read_unaligned(&raw.payload, 0) };
            assert_ne!(response.status, SPAWN_RESP_STATUS_OK);
            assert_eq!(response.pid, 0);
        }
    }

    #[test]
    fn retired_broker_doorbell_grant_returns_invalid() {
        let _guard = bootstrap_transport_test_guard();
        let resp = issue_control(
            abi::spawn::SpawnControlRequestV1 {
                abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
                op: abi::spawn::SPAWN_CTRL_OP_GRANT_REQ_DOORBELL,
                node: abi::spawn::SPAWN_CTRL_NODE_AGENTWORKSPACEOS_BROKER,
                pid: 99,
                reserved0: 0,
                reserved1: 0,
            },
            46,
        );
        assert_eq!(resp.status, SPAWN_RESP_STATUS_INVALID);
        assert_eq!(resp.reason, SPAWN_REASON_BAD_REQUEST);
        assert_eq!(resp.pid, 0);
    }

    #[test]
    fn control_mark_spawned_updates_spawn_authority_registry() {
        let _guard = bootstrap_transport_test_guard();
        let resp = issue_control(
            abi::spawn::SpawnControlRequestV1 {
                abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
                op: abi::spawn::SPAWN_CTRL_OP_MARK_SPAWNED,
                node: abi::spawn::SPAWN_CTRL_NODE_DISPLAY_CORE,
                pid: 77,
                reserved0: 0,
                reserved1: 0,
            },
            11,
        );
        assert_eq!(resp.status, SPAWN_RESP_STATUS_OK);
        assert_eq!(resp.pid, 77);
        assert_eq!(resp.req_seq, 11);

        let record =
            spawn_authority_service_record(ORCH_NODE_DISPLAY_CORE).expect("display core record");
        assert_eq!(record.pid, Some(77));
    }

    #[test]
    fn control_mark_spawned_pidless_display_interactive_updates_authority_registry() {
        let _guard = bootstrap_transport_test_guard();
        let resp = issue_control(
            abi::spawn::SpawnControlRequestV1 {
                abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
                op: abi::spawn::SPAWN_CTRL_OP_MARK_SPAWNED,
                node: abi::spawn::SPAWN_CTRL_NODE_DISPLAY_INTERACTIVE,
                pid: 0,
                reserved0: 0,
                reserved1: 0,
            },
            12,
        );
        assert_eq!(resp.status, SPAWN_RESP_STATUS_OK);
        assert_eq!(resp.pid, 0);
        assert_eq!(resp.req_seq, 12);

        let record = spawn_authority_service_record(ORCH_NODE_DISPLAY_INTERACTIVE)
            .expect("display interactive record");
        assert_eq!(record.pid, None);
    }

    #[test]
    fn control_heartbeat_updates_spawn_authority_registry() {
        let _guard = bootstrap_transport_test_guard();
        record_control_mark_spawned(abi::spawn::SPAWN_CTRL_NODE_DIAGNOSTICS, 88)
            .expect("mark spawned");
        let now_ms = 4_321u64;
        let resp = issue_control(
            abi::spawn::SpawnControlRequestV1 {
                abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
                op: abi::spawn::SPAWN_CTRL_OP_HEARTBEAT,
                node: abi::spawn::SPAWN_CTRL_NODE_DIAGNOSTICS,
                pid: 0,
                reserved0: now_ms as u32,
                reserved1: (now_ms >> 32) as u32,
            },
            12,
        );
        assert_eq!(resp.status, SPAWN_RESP_STATUS_OK);
        assert_eq!(resp.pid, 0);
        assert_eq!(resp.req_seq, 12);

        let record =
            spawn_authority_service_record(ORCH_NODE_DIAGNOSTICS).expect("diagnostics record");
        assert_eq!(record.pid, Some(88));
        assert_eq!(record.last_heartbeat_ms, Some(now_ms));
        assert_eq!(record.status, crate::ServiceStatus::Healthy);
    }

    #[test]
    fn sampled_display_heartbeat_still_records_and_replies_every_request() {
        let _guard = bootstrap_transport_test_guard();
        record_control_mark_spawned(abi::spawn::SPAWN_CTRL_NODE_DISPLAY_CORE, 2)
            .expect("mark display");
        for seq in 1..=64 {
            let now_ms = 1_000 + seq;
            let req = abi::spawn::SpawnControlRequestV1 {
                abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
                op: abi::spawn::SPAWN_CTRL_OP_HEARTBEAT,
                node: abi::spawn::SPAWN_CTRL_NODE_DISPLAY_CORE,
                pid: 0,
                reserved0: now_ms as u32,
                reserved1: 0,
            };
            let payload = unsafe {
                core::slice::from_raw_parts(
                    (&req as *const abi::spawn::SpawnControlRequestV1).cast::<u8>(),
                    size_of::<abi::spawn::SpawnControlRequestV1>(),
                )
            };
            let packet = handle_control_request(
                SpawnRingEntryView {
                    kind: SPAWN_MSG_KIND_REQUEST,
                    flags: abi::spawn::spawn_ring_owner_flags(
                        abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
                    ),
                    seq,
                    trace_id: 77 + seq,
                    transport_endpoint_generation: core::num::NonZeroU32::new(1),
                    payload,
                },
            );
            let response: SpawnResponseV2 = unsafe { read_unaligned(&packet.payload, 0) };
            assert_eq!(response.req_seq, seq);
            assert_eq!(response.status, SPAWN_RESP_STATUS_OK);
            assert_eq!(response.reason, SPAWN_REASON_NONE);
            let record = spawn_authority_service_record(ORCH_NODE_DISPLAY_CORE).unwrap();
            assert_eq!(record.pid, Some(2));
            assert_eq!(record.last_heartbeat_ms, Some(now_ms));
            assert_eq!(record.status, crate::ServiceStatus::Healthy);
        }
    }

    #[test]
    fn control_events_drive_the_authority_through_boot_failure_and_recovery() {
        use crate::OrchestratorState as S;
        use abi::spawn as ctl;
        let _guard = bootstrap_transport_test_guard();
        let phase = |phase: crate::StoragePhase| (ctl::SPAWN_CTRL_EVENT_STORAGE_PHASE, phase as u32);
        for (seq, ((event, detail), state)) in [
            (phase(crate::StoragePhase::Mount), Some(S::Mount)),
            (phase(crate::StoragePhase::WaitNamespace), None),
            ((ctl::SPAWN_CTRL_EVENT_STORAGE_READY, 0), Some(S::Identify)),
            ((ctl::SPAWN_CTRL_EVENT_IDENTIFY_COMPLETE, 0), Some(S::Identify)),
            ((ctl::SPAWN_CTRL_EVENT_MOUNT_COMPLETE, 0), Some(S::Mount)),
            ((ctl::SPAWN_CTRL_EVENT_RUNTIME_UNLOCKED, 0), Some(S::Runtime)),
            (
                (ctl::SPAWN_CTRL_EVENT_FAILURE, crate::FailureStage::Mount as u32),
                Some(S::Degraded),
            ),
            ((ctl::SPAWN_CTRL_EVENT_RECOVERY_START, 0), Some(S::Recovery)),
            ((ctl::SPAWN_CTRL_EVENT_RECOVERY_COMPLETE, 0), Some(S::ColdBoot)),
        ]
        .into_iter()
        .enumerate()
        {
            let resp = issue_event(event, detail, 100 + seq as u64, 13 + seq as u64);
            assert_eq!(resp.status, SPAWN_RESP_STATUS_OK, "event {event}");
            assert_eq!(resp.req_seq, 13 + seq as u64);
            if state.is_some() {
                assert_eq!(spawn_authority_state(), state, "event {event}");
            }
            match event {
                ctl::SPAWN_CTRL_EVENT_STORAGE_PHASE if seq == 0 => assert_eq!(
                    spawn_authority_storage_phase(),
                    Some(crate::StoragePhase::Mount)
                ),
                ctl::SPAWN_CTRL_EVENT_IDENTIFY_COMPLETE => {
                    assert_eq!(spawn_authority_identify_status(), Some(0));
                    assert_eq!(spawn_authority_failure_stage(), None);
                }
                ctl::SPAWN_CTRL_EVENT_FAILURE => assert_eq!(
                    spawn_authority_failure_stage(),
                    Some(crate::FailureStage::Mount)
                ),
                ctl::SPAWN_CTRL_EVENT_RECOVERY_COMPLETE => {
                    assert_eq!(
                        spawn_authority_storage_phase(),
                        Some(crate::StoragePhase::Idle)
                    );
                    assert_eq!(spawn_authority_failure_stage(), None);
                }
                _ => {}
            }
        }
    }


    #[test]
    fn control_events_out_of_range_are_bad_requests() {
        let _guard = bootstrap_transport_test_guard();
        for (event, detail) in [
            (0xffff_fffe, 0),
            (abi::spawn::SPAWN_CTRL_EVENT_STORAGE_PHASE, 99),
            (abi::spawn::SPAWN_CTRL_EVENT_FAILURE, 99),
        ] {
            let resp = issue_event(event, detail, 200, 34);
            assert_eq!(resp.status, SPAWN_RESP_STATUS_INVALID);
            assert_eq!(resp.reason, SPAWN_REASON_BAD_REQUEST);
        }
    }

}
