// ---- Orchestrator spawn client (shared-mem ring + doorbell) -------------------

use kagiroi_compat_rt as lc_spawn;

const SPAWN_TIMEOUT_MS_DEFAULT: u64 = 12_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrchestratorSpawnReceipt {
    pub request_seq: u64,
    pub trace_id: u64,
    pub response: SpawnResponseV2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrchestratorSpawnReceiptError {
    Submit(Error),
    Response(Error),
    ResponseTimeout { request_seq: u64, trace_id: u64 },
}

struct SpawnClientState {
    req_ring: Option<SpawnRing>,
    resp_ring: Option<SpawnRing>,
    req_doorbell: Option<Capability>,
    resp_doorbell: Option<Capability>,
    req_governor: DoorbellGovernor,
    mapping: libos_common::spawn_transport::SpawnRingCpuMappingV1,
}

impl SpawnClientState {
    const fn new() -> Self {
        Self {
            req_ring: None,
            resp_ring: None,
            req_doorbell: None,
            resp_doorbell: None,
            req_governor: DoorbellGovernor::new(DoorbellGovernorConfig::conservative()),
            mapping: libos_common::spawn_transport::SpawnRingCpuMappingV1::new(),
        }
    }
}

static SPAWN_CLIENT: Mutex<SpawnClientState> = Mutex::new(SpawnClientState::new());
static SPAWN_TRACE_SEQ: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnTraceSequenceError {
    Exhausted,
}

fn allocate_spawn_trace_id(
    sequence: &core::sync::atomic::AtomicU64,
) -> core::result::Result<u64, SpawnTraceSequenceError> {
    let mut current = sequence.load(Ordering::Acquire);
    loop {
        let next = current
            .checked_add(1)
            .filter(|trace_id| *trace_id != 0)
            .ok_or(SpawnTraceSequenceError::Exhausted)?;
        match sequence.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Ok(next),
            Err(observed) => current = observed,
        }
    }
}

fn next_spawn_trace_id() -> core::result::Result<u64, SpawnTraceSequenceError> {
    allocate_spawn_trace_id(&SPAWN_TRACE_SEQ)
}

fn log_spawn_trace_mismatch(req_seq: u64, expected_trace_id: u64, actual_trace_id: u64) {
    let msg = alloc::format!(
        "[IOOS][SPAWN][TRACE] resp trace mismatch req_seq={} expected={} actual={}\n",
        req_seq,
        expected_trace_id,
        actual_trace_id
    );
    let _ = ::kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, msg.as_bytes());
}

fn log_spawn_response_same_owner_orphan(
    target_seq: u64,
    target_trace_id: u64,
    orphan_req_seq: u64,
    orphan_trace_id: u64,
) {
    let msg = alloc::format!(
        "[IOOS][SPAWN][RESP_OWNER] phase=same_owner_orphan target_seq={} target_trace_id={} orphan_req_seq={} orphan_trace_id={} owner={} action=pop_diagnostic role=spawn_response_owner acceptance_eligible=0 direct_merge=0 release_proof=0\n",
        target_seq,
        target_trace_id,
        orphan_req_seq,
        orphan_trace_id,
        SPAWN_RING_OWNER_IOOS
    );
    let _ = ::kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, msg.as_bytes());
}

fn spawn_submit_error_kind(err: Error) -> &'static str {
    match err {
        Error::InvalidArgument => "invalid_argument",
        Error::PermissionDenied => "permission_denied",
        Error::NotFound => "not_found",
        Error::WouldBlock => "would_block",
        Error::IOError => "io_error",
    }
}

fn log_spawn_submit_stage(
    phase: &str,
    seq: Option<u64>,
    trace_id: Option<u64>,
    fill_before: Option<u32>,
    fill_after: Option<u32>,
    idx: Option<u32>,
    signaled: Option<bool>,
) {
    let msg = alloc::format!(
        "[IOOS][SPAWN_SUBMIT] phase={} seq={} trace_id={} fill_before={} fill_after={} idx={} signaled={} role=ioos_spawn_submit acceptance_eligible=0 direct_merge=0 release_proof=0\n",
        phase,
        seq.map(|v| alloc::format!("{v}"))
            .unwrap_or_else(|| "-".into()),
        trace_id
            .map(|v| alloc::format!("{v}"))
            .unwrap_or_else(|| "-".into()),
        fill_before
            .map(|v| alloc::format!("{v}"))
            .unwrap_or_else(|| "-".into()),
        fill_after
            .map(|v| alloc::format!("{v}"))
            .unwrap_or_else(|| "-".into()),
        idx.map(|v| alloc::format!("{v}"))
            .unwrap_or_else(|| "-".into()),
        signaled.map(|v| if v { "1" } else { "0" }).unwrap_or("-")
    );
    let _ = ::kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, msg.as_bytes());
}

fn log_spawn_submit_error(phase: &str, err: Error) {
    let msg = alloc::format!(
        "[IOOS][SPAWN_SUBMIT] phase={} error_kind={} role=ioos_spawn_submit acceptance_eligible=0 direct_merge=0 release_proof=0\n",
        phase,
        spawn_submit_error_kind(err)
    );
    let _ = ::kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, msg.as_bytes());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpawnSubmitBackpressureSnapshot {
    head: u32,
    tail: u32,
    fill: u32,
    entry_count: u32,
    full: bool,
    head_status: u32,
    head_kind: u32,
    head_owner: u32,
    head_seq: u64,
    head_trace_id: u64,
    head_payload_len: u32,
    head_abi_version: u32,
}

fn spawn_submit_backpressure_snapshot_from_head_tail(
    head: u32,
    tail: u32,
    entry_count: u32,
) -> core::result::Result<SpawnSubmitBackpressureSnapshot, SpawnRingError> {
    let lane_capacity = (entry_count / 2).max(1);
    let fill = tail.checked_sub(head).ok_or(SpawnRingError::Corrupt)?;
    let physical_head = 1 + 2 * (head % lane_capacity);
    Ok(SpawnSubmitBackpressureSnapshot {
        head: physical_head,
        tail,
        fill,
        entry_count: lane_capacity,
        full: fill >= lane_capacity,
        head_status: 0,
        head_kind: 0,
        head_owner: SPAWN_RING_OWNER_UNKNOWN,
        head_seq: 0,
        head_trace_id: 0,
        head_payload_len: 0,
        head_abi_version: 0,
    })
}

#[cfg(target_arch = "aarch64")]
fn spawn_req_ring_entry_offset(idx: u32) -> usize {
    SPAWN_RING_HEADER_BYTES + idx as usize * SPAWN_RING_ENTRY_STRIDE
}

#[cfg(target_arch = "aarch64")]
fn peek_req_ring_entry_snapshot(
    state: &SpawnClientState,
    idx: u32,
) -> Option<SpawnSubmitBackpressureSnapshot> {
    let req_ring = state.req_ring.as_ref()?;
    let entry_off = spawn_req_ring_entry_offset(idx);
    let entry_ptr = (spawn_request_base() + entry_off) as *const abi::spawn::SpawnRingEntryV2;
    let status = unsafe { (*entry_ptr).status.load(Ordering::Acquire) };
    let kind = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).kind)) };
    let flags = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).flags)) };
    let seq = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).seq)) };
    let trace_id = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).reserved1)) };
    let payload_len =
        unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*entry_ptr).payload_len)) };
    let abi_version = if kind == SPAWN_MSG_KIND_REQUEST
        && payload_len as usize >= core::mem::size_of::<u32>()
        && payload_len as usize <= req_ring.payload_capacity()
    {
        let payload_ptr = (spawn_request_base()
            + entry_off
            + core::mem::size_of::<abi::spawn::SpawnRingEntryV2>())
            as *const u32;
        unsafe { core::ptr::read_unaligned(payload_ptr) }
    } else {
        0
    };
    Some(SpawnSubmitBackpressureSnapshot {
        head: idx % SPAWN_RING_ENTRY_COUNT,
        tail: 0,
        fill: 0,
        entry_count: SPAWN_RING_ENTRY_COUNT,
        full: false,
        head_status: status,
        head_kind: kind,
        head_owner: abi::spawn::spawn_ring_entry_owner(flags),
        head_seq: seq,
        head_trace_id: trace_id,
        head_payload_len: payload_len,
        head_abi_version: abi_version,
    })
}

fn log_spawn_submit_backpressure_wait(
    phase: &str,
    turn: u32,
    snapshot: Option<SpawnSubmitBackpressureSnapshot>,
    wait_ok: Option<bool>,
) {
    let msg = alloc::format!(
        "[IOOS][SPAWN_SUBMIT] phase={} turn={} head={} tail={} fill={} entry_count={} full={} waited={} role=ioos_spawn_submit_backpressure_wait acceptance_eligible=0 direct_merge=0 release_proof=0\n",
        phase,
        turn,
        snapshot
            .map(|v| alloc::format!("{}", v.head))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.tail))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.fill))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.entry_count))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| if v.full { "1" } else { "0" })
            .unwrap_or("-"),
        wait_ok.map(|v| if v { "1" } else { "0" }).unwrap_or("-")
    );
    let _ = ::kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, msg.as_bytes());
}

fn log_spawn_submit_backpressure_head(
    phase: &str,
    turn: u32,
    snapshot: Option<SpawnSubmitBackpressureSnapshot>,
) {
    let msg = alloc::format!(
        "[IOOS][SPAWN_SUBMIT] phase={} turn={} head_status={} head_kind={} head_owner={} head_seq={} head_trace_id={} head_payload_len={} head_abi_version={} role=ioos_spawn_submit_backpressure_head acceptance_eligible=0 direct_merge=0 release_proof=0\n",
        phase,
        turn,
        snapshot
            .map(|v| alloc::format!("{}", v.head_status))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.head_kind))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.head_owner))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.head_seq))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.head_trace_id))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.head_payload_len))
            .unwrap_or_else(|| "-".into()),
        snapshot
            .map(|v| alloc::format!("{}", v.head_abi_version))
            .unwrap_or_else(|| "-".into()),
    );
    let _ = ::kagiroi_rt::io::write(libos_common::STDOUT_FD as usize, msg.as_bytes());
}

fn ensure_resp_doorbell(
    header_ptr: *mut abi::spawn::SpawnRingHeaderV2,
    state: &mut SpawnClientState,
) {
    if header_ptr.is_null() {
        return;
    }
    let hdr = unsafe { &*header_ptr };
    if hdr.doorbell_ready.load(Ordering::Acquire) != 0 {
        state.resp_doorbell = unsafe { try_load_doorbell_cap(header_ptr as *const _) };
        return;
    }
    let mut doorbell = Capability::default();
    if eventtx::event_create(&mut doorbell, 1, 8, 0).is_ok() {
        let _ = lc_spawn::exo_grant(spawn_policy::ORCHESTRATOROS_PID, &doorbell);
        unsafe {
            publish_doorbell_cap(header_ptr, &doorbell);
        }
        state.resp_doorbell = Some(doorbell);
    }
}

fn init_spawn_rings(state: &mut SpawnClientState) -> Result<()> {
    if state.req_ring.is_some() && state.resp_ring.is_some() {
        return Ok(());
    }
    let boot_info =
        unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) }.ok_or(Error::NotFound)?;
    let caps = select_spawn_ring_caps_from_bootinfo(boot_info)?;
    state
        .mapping
        .map_once_with(caps, |batch, address, bits| {
            let perm = Perm::from_bits(bits).ok_or(Error::InvalidArgument)?;
            for (index, cap) in batch.iter().enumerate() {
                lc_spawn::exo_page_map_rootless(cap, address + index * SPAWN_RING_PAGE_SIZE, perm)?;
            }
            Ok::<_, Error>(())
        })
        .map_err(spawn_ring_err_to_error)?;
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
    let resp_header = unsafe { &*resp_ring.header_ptr() };
    if !spawn_ring_header_ready(req_header) || !spawn_ring_header_ready(resp_header) {
        return Err(Error::NotFound);
    }
    if state.resp_doorbell.is_none() {
        ensure_resp_doorbell(resp_ring.header_ptr(), state);
    }
    state.req_ring = Some(req_ring);
    state.resp_ring = Some(resp_ring);
    if state.req_doorbell.is_none() {
        state.req_doorbell = unsafe { try_load_doorbell_cap(req_header as *const _) };
    }
    Ok(())
}

fn spawn_ring_err_to_error(err: SpawnRingError) -> Error {
    match err {
        SpawnRingError::Full => Error::WouldBlock,
        SpawnRingError::BadLayout => Error::NotFound,
        _ => Error::IOError,
    }
}

fn ipc_poll_spawn_response(
    state: &mut SpawnClientState,
    target_seq: u64,
    target_trace_id: u64,
) -> Result<Option<SpawnResponseV2>> {
    let Some(resp_ring) = state.resp_ring.as_ref() else {
        return Ok(None);
    };
    let mut out = None;
    loop {
        let mut invalid = None;
        let mut consume_sink =
            libos_common::spawn_transport::SpawnRingConsumeSinkV2::<(), 1>::new();
        let res = resp_ring.try_consume_on_lane_with_sink(
            libos_common::spawn_transport::SpawnRingLaneV2::IoOs,
            &mut consume_sink,
            |entry| {
                if entry.kind != SPAWN_MSG_KIND_RESPONSE
                    || entry.payload.len() < core::mem::size_of::<SpawnResponseV2>()
                {
                    invalid = Some(Error::IOError);
                    return libos_common::spawn_transport::SpawnRingConsumeDecisionV2::Invalidate(
                        (),
                    );
                }
                let resp = unsafe {
                    core::ptr::read_unaligned(entry.payload.as_ptr() as *const SpawnResponseV2)
                };
                if resp.req_seq != target_seq {
                    log_spawn_response_same_owner_orphan(
                        target_seq,
                        target_trace_id,
                        resp.req_seq,
                        entry.trace_id,
                    );
                    return libos_common::spawn_transport::SpawnRingConsumeDecisionV2::Commit(());
                }
                if entry.trace_id != target_trace_id {
                    log_spawn_trace_mismatch(target_seq, target_trace_id, entry.trace_id);
                    invalid = Some(Error::IOError);
                    return libos_common::spawn_transport::SpawnRingConsumeDecisionV2::Invalidate(
                        (),
                    );
                }
                out = Some(resp);
                libos_common::spawn_transport::SpawnRingConsumeDecisionV2::Commit(())
            },
        );
        match res {
            Ok(libos_common::spawn_transport::SpawnRingConsumeResultV2::Committed { .. })
            | Ok(libos_common::spawn_transport::SpawnRingConsumeResultV2::Invalidated { .. }) => {
                if let Some(err) = invalid {
                    return Err(err);
                }
                if out.is_some() {
                    return Ok(out);
                }
                continue;
            }
            Ok(libos_common::spawn_transport::SpawnRingConsumeResultV2::Empty { .. })
            | Ok(libos_common::spawn_transport::SpawnRingConsumeResultV2::Retried { .. }) => break,
            Err(err) => {
                return Err(spawn_ring_err_to_error(err));
            }
        }
    }
    Ok(out)
}

fn ipc_submit_spawn_request(state: &mut SpawnClientState, payload: &[u8]) -> Result<(u64, u64)> {
    log_spawn_submit_stage("init_start", None, None, None, None, None, None);
    if let Err(err) = init_spawn_rings(state) {
        log_spawn_submit_error("init_error", err);
        return Err(err);
    }
    log_spawn_submit_stage("init_ok", None, None, None, None, None, None);
    let trace_id = next_spawn_trace_id().map_err(|_| Error::IOError)?;
    let (seq, fill_before, fill_after, idx) = {
        let req_ring = state.req_ring.as_ref().ok_or(Error::NotFound)?;
        let fill_before = req_ring
            .lane_fill_len(libos_common::spawn_transport::SpawnRingLaneV2::IoOs)
            .map_err(spawn_ring_err_to_error)?;
        let owner_pid = ::kagiroi_rt::process::getpid().map_err(|_| Error::PermissionDenied)?;
        let owner_flags = abi::spawn::spawn_ring_owner_pid_flags(SPAWN_RING_OWNER_IOOS, owner_pid);
        let receipt = match req_ring.try_push_on_lane_with_trace(
            libos_common::spawn_transport::SpawnRingLaneV2::IoOs,
            SPAWN_MSG_KIND_REQUEST,
            owner_flags,
            trace_id,
            payload,
        ) {
            Ok(receipt) => receipt,
            Err(err) => {
                let mapped = spawn_ring_err_to_error(err);
                log_spawn_submit_error("push_error", mapped);
                return Err(mapped);
            }
        };
        let fill_after = req_ring
            .lane_fill_len(libos_common::spawn_transport::SpawnRingLaneV2::IoOs)
            .map_err(spawn_ring_err_to_error)?;
        (receipt.sequence, fill_before, fill_after, receipt.slot)
    };
    log_spawn_submit_stage(
        "push_ok",
        Some(seq),
        Some(trace_id),
        Some(fill_before),
        Some(fill_after),
        Some(idx),
        None,
    );
    log_spawn_submit_stage(
        "entry_published",
        Some(seq),
        Some(trace_id),
        Some(fill_before),
        Some(fill_after),
        Some(idx),
        None,
    );
    log_spawn_submit_stage(
        "tail_published",
        Some(seq),
        Some(trace_id),
        Some(fill_before),
        Some(fill_after),
        Some(idx),
        None,
    );
    let decision = state
        .req_governor
        .on_write(fill_before, fill_after, SPAWN_RING_ENTRY_COUNT / 2);
    if let DoorbellDecision::Signal { .. } = decision {
        if let Some(cap) = state.req_doorbell {
            let signal_result = eventtx::event_signal(&cap);
            let ok = signal_result.is_ok();
            state.req_governor.on_signal_result(ok);
            log_spawn_submit_stage(
                "doorbell",
                Some(seq),
                Some(trace_id),
                Some(fill_before),
                Some(fill_after),
                Some(idx),
                Some(ok),
            );
            if let Err(err) = signal_result {
                log_spawn_submit_error("doorbell_error", err);
            }
        }
    }
    log_spawn_submit_stage(
        "return",
        Some(seq),
        Some(trace_id),
        Some(fill_before),
        Some(fill_after),
        Some(idx),
        None,
    );
    Ok((seq, trace_id))
}

pub fn spawn_submit_orchestrator(payload: &[u8]) -> Result<u64> {
    log_spawn_submit_stage("enter", None, None, None, None, None, None);
    let mut state = SPAWN_CLIENT.lock();
    log_spawn_submit_stage("locked", None, None, None, None, None, None);
    let (seq, trace_id) = ipc_submit_spawn_request(&mut state, payload)?;
    log_spawn_submit_stage(
        "submit_ok",
        Some(seq),
        Some(trace_id),
        None,
        None,
        None,
        None,
    );
    Ok(seq)
}

fn spawn_submit_backpressure_snapshot(
    state: &mut SpawnClientState,
) -> Result<SpawnSubmitBackpressureSnapshot> {
    init_spawn_rings(state)?;
    let req_ring = state.req_ring.as_ref().ok_or(Error::NotFound)?;
    let hdr = unsafe { &*req_ring.header_ptr() };
    let head = hdr.io_head.load(Ordering::Acquire);
    let tail = hdr.io_tail.load(Ordering::Acquire);
    let snapshot =
        spawn_submit_backpressure_snapshot_from_head_tail(head, tail, SPAWN_RING_ENTRY_COUNT)
            .map_err(spawn_ring_err_to_error)?;
    #[cfg(target_arch = "aarch64")]
    let mut snapshot = snapshot;
    #[cfg(target_arch = "aarch64")]
    if snapshot.full
        && let Some(head_snapshot) = peek_req_ring_entry_snapshot(state, snapshot.head)
    {
        snapshot.head_status = head_snapshot.head_status;
        snapshot.head_kind = head_snapshot.head_kind;
        snapshot.head_owner = head_snapshot.head_owner;
        snapshot.head_seq = head_snapshot.head_seq;
        snapshot.head_trace_id = head_snapshot.head_trace_id;
        snapshot.head_payload_len = head_snapshot.head_payload_len;
        snapshot.head_abi_version = head_snapshot.head_abi_version;
    }
    Ok(snapshot)
}

pub fn spawn_wait_for_submit_space_for_backpressure(max_turns: u32) -> bool {
    let max_turns = max_turns.max(1);
    for turn in 0..max_turns {
        let before = {
            let mut state = SPAWN_CLIENT.lock();
            spawn_submit_backpressure_snapshot(&mut state).ok()
        };
        log_spawn_submit_backpressure_wait("wait_before", turn, before, None);
        if before.is_some_and(|snapshot| snapshot.full) {
            log_spawn_submit_backpressure_head("head_before", turn, before);
        }
        if before.is_some_and(|snapshot| !snapshot.full) {
            return true;
        }
        let waited = lc_spawn::sys_exo_waitset_wait(
            libos_common::task::WaitSet::TIMER0.bits(),
            1_000_000,
            None,
        )
        .is_ok();
        let after = {
            let mut state = SPAWN_CLIENT.lock();
            spawn_submit_backpressure_snapshot(&mut state).ok()
        };
        log_spawn_submit_backpressure_wait("wait_after", turn, after, Some(waited));
        if after.is_some_and(|snapshot| snapshot.full) {
            log_spawn_submit_backpressure_head("head_after", turn, after);
        }
        if after.is_some_and(|snapshot| !snapshot.full) {
            return true;
        }
    }
    false
}

pub fn spawn_request_orchestrator(payload: &[u8], timeout_ms: u64) -> Result<u32> {
    let receipt = spawn_request_orchestrator_receipt(payload, timeout_ms)?;
    spawn_receipt_to_pid(&receipt)
}

pub fn spawn_request_orchestrator_receipt(
    payload: &[u8],
    timeout_ms: u64,
) -> Result<OrchestratorSpawnReceipt> {
    spawn_request_orchestrator_receipt_detailed(payload, timeout_ms).map_err(|err| match err {
        OrchestratorSpawnReceiptError::Submit(err)
        | OrchestratorSpawnReceiptError::Response(err) => err,
        OrchestratorSpawnReceiptError::ResponseTimeout { .. } => Error::WouldBlock,
    })
}

pub fn spawn_request_orchestrator_receipt_detailed(
    payload: &[u8],
    timeout_ms: u64,
) -> core::result::Result<OrchestratorSpawnReceipt, OrchestratorSpawnReceiptError> {
    let mut state = SPAWN_CLIENT.lock();
    let (seq, trace_id) = ipc_submit_spawn_request(&mut state, payload)
        .map_err(OrchestratorSpawnReceiptError::Submit)?;
    let mut remaining = if timeout_ms == 0 {
        u64::MAX
    } else {
        timeout_ms
    };
    loop {
        if let Some(resp) = ipc_poll_spawn_response(&mut state, seq, trace_id)
            .map_err(OrchestratorSpawnReceiptError::Response)?
        {
            return Ok(OrchestratorSpawnReceipt {
                request_seq: seq,
                trace_id,
                response: resp,
            });
        }
        if remaining == 0 {
            return Err(OrchestratorSpawnReceiptError::ResponseTimeout {
                request_seq: seq,
                trace_id,
            });
        }
        let slice_ms = if remaining == u64::MAX {
            0
        } else {
            remaining.min(10)
        };
        if slice_ms == 0 && remaining != u64::MAX {
            return Err(OrchestratorSpawnReceiptError::ResponseTimeout {
                request_seq: seq,
                trace_id,
            });
        }
        let _ = lc_spawn::sys_exo_waitset_wait(
            (libos_common::task::WaitSet::IPC_STOR | libos_common::task::WaitSet::TIMER0).bits(),
            slice_ms.saturating_mul(1_000_000),
            None,
        );
        if remaining != u64::MAX {
            remaining = remaining.saturating_sub(slice_ms);
        }
    }
}

fn spawn_receipt_to_pid(receipt: &OrchestratorSpawnReceipt) -> Result<u32> {
    if receipt.response.status == SPAWN_RESP_STATUS_OK {
        return Ok(receipt.response.pid);
    }
    if receipt.response.status == SPAWN_RESP_STATUS_TIMEOUT {
        return Err(Error::WouldBlock);
    }
    Err(Error::IOError)
}

#[cfg(test)]
mod spawn_ring_client_tests {
    use super::*;

    fn receipt(status: u32, pid: u32) -> OrchestratorSpawnReceipt {
        OrchestratorSpawnReceipt {
            request_seq: 7,
            trace_id: 11,
            response: SpawnResponseV2 {
                status,
                reason: 0,
                pid,
                cap_count: 0,
                req_seq: 7,
            },
        }
    }

    #[test]
    fn spawn_receipt_to_pid_preserves_legacy_ok_mapping() {
        assert_eq!(
            spawn_receipt_to_pid(&receipt(SPAWN_RESP_STATUS_OK, 41)),
            Ok(41)
        );
    }

    #[test]
    fn spawn_receipt_to_pid_maps_explicit_timeout_to_would_block() {
        assert_eq!(
            spawn_receipt_to_pid(&receipt(SPAWN_RESP_STATUS_TIMEOUT, 0)),
            Err(Error::WouldBlock)
        );
    }

    #[test]
    fn spawn_trace_sequence_is_nonzero_nonwrapping_and_exhaustible() {
        let sequence = core::sync::atomic::AtomicU64::new(0);
        assert_eq!(allocate_spawn_trace_id(&sequence), Ok(1));
        assert_eq!(allocate_spawn_trace_id(&sequence), Ok(2));

        sequence.store(u64::MAX - 1, Ordering::Release);
        assert_eq!(allocate_spawn_trace_id(&sequence), Ok(u64::MAX));
        assert_eq!(
            allocate_spawn_trace_id(&sequence),
            Err(SpawnTraceSequenceError::Exhausted)
        );
        assert_eq!(sequence.load(Ordering::Acquire), u64::MAX);
    }
}
