//! Fixed hello capsule delivery, execution and baseline restore.
use crate::util::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use libos_common::hello_hotload as wire;
use sha2::{Digest, Sha256};

mod memory;
#[used]
#[unsafe(no_mangle)]
static KAGIROI_HELLO_HOTLOAD_MAILBOX_V1: u64 = wire::MAILBOX_UVA;
static STATE: Mutex<Option<State>> = Mutex::new(None);
static ATTEMPTED: AtomicBool = AtomicBool::new(false);
const PHASE_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Copy)]
enum Phase {
    WaitingInput,
    Running { phase: u32, trace: u64 },
    WaitingDiagnostics,
    Finished,
    Invalid,
}
struct State {
    request_digest: [u8; 32],
    request: Option<wire::Request>,
    phase: Phase,
    deadline: u64,
    capsule: Vec<u8>,
    phases: [wire::PhaseObserved; 3],
    // Allocator ownership is retained until process retirement; no reset/remap.
    _memory: memory::InputCustody,
}
fn mailbox_base() -> usize {
    (unsafe { core::ptr::read_volatile(core::ptr::addr_of!(KAGIROI_HELLO_HOTLOAD_MAILBOX_V1)) })
        as usize
}
fn now() -> u64 {
    crate::orchestrator::monotonic_ms()
}
fn request_digest(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let nibble = |byte| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut value = [0; 32];
    for (out, pair) in value.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        *out = nibble(pair[0])? * 16 + nibble(pair[1])?;
    }
    (value != [0; 32]).then_some(value)
}
fn emit<T: libos_common::trace::klog2::KlogPod>(
    event: abi::klog2::KlogEventId,
    request: &[u8; 32],
    payload: &T,
) -> bool {
    crate::trace::klog2::emit_hello_hotload(event, request, payload)
}

fn try_reserve_attempt() -> bool {
    ATTEMPTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

pub(crate) fn start(text: &str) -> bool {
    let Some(request_digest) = request_digest(text) else {
        return false;
    };
    // Reserve before the first effect, including unknown preparation outcomes.
    if !try_reserve_attempt() {
        return false;
    }
    let reject = |reason, detail| {
        let _ = emit(
            abi::klog2::KlogEventId::HelloHotloadInvalidated,
            &request_digest,
            &wire::Invalidation {
                request_digest,
                reason,
                phase: 0,
                detail,
            },
        );
        false
    };
    let Some(boot) = (unsafe {
        libos_common::bootinfo::BootInfo::from_ptr(
            libos_common::bootinfo::BOOTINFO_UVA as *const u8,
        )
    })
    .filter(|boot| boot.is_valid_tlv()) else {
        return reject(10, 0);
    };
    let Ok(pid) = kagiroi_rt::process::getpid() else {
        return reject(11, 0);
    };
    if pid != libos_common::spawn_policy::DISPLAYOS_PID {
        return reject(12, i64::from(pid));
    }
    if !boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1) {
        return reject(18, 0);
    }
    crate::trace::klog2::emit_app_effect_observed(
        wire::request_ticket(&request_digest),
        0x4d04_0002,
        0,
        pid,
        wire::MAILBOX_PAGES as u32,
    );
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
    let (custody, ready) = match memory::prepare(request_digest, pid) {
        Ok(value) => value,
        Err((reason, detail)) => return reject(reason, detail),
    };
    let mut state = STATE.lock();
    *state = Some(State {
        request_digest,
        request: None,
        phase: Phase::Invalid,
        deadline: now().saturating_add(PHASE_TIMEOUT_MS),
        capsule: Vec::new(),
        phases: [wire::PhaseObserved::default(); 3],
        _memory: custody,
    });
    let current = state.as_mut().unwrap();
    if !emit(
        abi::klog2::KlogEventId::HelloHotloadMailboxReady,
        &request_digest,
        &ready,
    ) {
        current.invalidate(1);
        return false;
    }
    current.phase = Phase::WaitingInput;
    true
}

fn copy_region(offset: usize, len: usize) -> Option<Vec<u8>> {
    if offset.checked_add(len)? > wire::MAILBOX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).ok()?;
    for index in 0..len {
        bytes.push(unsafe {
            core::ptr::read_volatile((mailbox_base() + offset + index) as *const u8)
        });
    }
    Some(bytes)
}
impl State {
    fn invalidate(&mut self, reason: u32) {
        let phase = match self.phase {
            Phase::WaitingInput => 0,
            Phase::Running { phase, .. } => phase,
            Phase::WaitingDiagnostics => 4,
            Phase::Finished => 5,
            Phase::Invalid => 6,
        };
        self.phase = Phase::Invalid;
        let payload = wire::Invalidation {
            request_digest: self.request_digest,
            reason,
            phase,
            detail: 0,
        };
        let _ = emit(
            abi::klog2::KlogEventId::HelloHotloadInvalidated,
            &self.request_digest,
            &payload,
        );
    }
    fn consume_input(&mut self) -> Option<()> {
        let sequence = unsafe { &*(mailbox_base() as *const AtomicU64) };
        if sequence.load(Ordering::Acquire) != wire::MAILBOX_COMMITTED {
            return None;
        }
        let request = wire::Request::decode(&copy_region(8, wire::REQUEST_BYTES)?)?;
        if request.digest() != self.request_digest {
            return None;
        }
        let baseline = ioos::kex::parse_kex(super::HELLO_BIN)
            .ok()?
            .verified_image_digest()
            .ok()?;
        if baseline != request.baseline_image {
            return None;
        }
        let capsule = copy_region(wire::MAILBOX_HEADER_BYTES, request.capsule_len as usize)?;
        let manifest = copy_region(wire::MANIFEST_OFFSET, request.manifest_len as usize)?;
        if sequence.load(Ordering::Acquire) != wire::MAILBOX_COMMITTED
            || Sha256::digest(&capsule).as_slice() != request.capsule
            || Sha256::digest(&manifest).as_slice() != request.manifest
        {
            return None;
        }
        let (_, image_digest) =
            super::hello_world_process::candidate_image(&capsule, &request.capsule)?;
        if image_digest != request.candidate_image {
            return None;
        }
        if !emit(
            abi::klog2::KlogEventId::HelloHotloadCapsuleCopied,
            &self.request_digest,
            &request,
        ) {
            return None;
        }
        self.request = Some(request);
        self.capsule = capsule;
        let trace = super::hello_world_process::start_baseline()?;
        self.phase = Phase::Running {
            phase: wire::PHASE_BASELINE,
            trace,
        };
        self.deadline = now().saturating_add(PHASE_TIMEOUT_MS);
        Some(())
    }
    fn observe_execution(&mut self, phase: u32, trace: u64) -> Option<()> {
        let execution = match super::hello_world_process::poll(trace) {
            super::hello_world_process::TrackedHelloPoll::Pending => return Some(()),
            super::hello_world_process::TrackedHelloPoll::Invalid => return None,
            super::hello_world_process::TrackedHelloPoll::Complete(record) => record,
        };
        let request = self.request?;
        let observed = wire::PhaseObserved {
            request_digest: self.request_digest,
            phase,
            reserved: 0,
            execution,
            active_image_digest: abi::proof::Digest256(
                super::hello_world_process::current_image_digest()?,
            ),
        };
        if !observed.valid(&request)
            || !emit(
                abi::klog2::KlogEventId::HelloHotloadPhaseObserved,
                &self.request_digest,
                &observed,
            )
        {
            return None;
        }
        self.phases[phase as usize - 1] = observed;
        let next = match phase {
            wire::PHASE_BASELINE => Some((
                wire::PHASE_CANDIDATE,
                super::hello_world_process::start_candidate(&self.capsule, &request.capsule)?,
            )),
            wire::PHASE_CANDIDATE => Some((
                wire::PHASE_RESTORED,
                super::hello_world_process::start_baseline()?,
            )),
            wire::PHASE_RESTORED => None,
            _ => return None,
        };
        if let Some((phase, trace)) = next {
            self.phase = Phase::Running { phase, trace };
        } else {
            if !crate::log::diagnostics_ring::diagnostics_doorbell_snapshot().ready
                || !unsafe {
                    wire::submit_diagnostics(
                        libos_common::telemetry_ring::HELLO_HOTLOAD_DIAGNOSTICS_PAGE_UVA,
                        &request,
                        &self.phases,
                    )
                }
            {
                return None;
            }
            self.phase = Phase::WaitingDiagnostics;
        }
        self.deadline = now().saturating_add(PHASE_TIMEOUT_MS);
        Some(())
    }
    fn tick(&mut self, now_ms: u64) {
        if matches!(self.phase, Phase::Finished | Phase::Invalid) {
            return;
        }
        if now_ms >= self.deadline {
            self.invalidate(2);
            return;
        }
        match self.phase {
            Phase::WaitingInput => {
                let seq =
                    unsafe { (&*(mailbox_base() as *const AtomicU64)).load(Ordering::Acquire) };
                if seq == 0 {
                    return;
                }
                if self.consume_input().is_none() {
                    self.invalidate(3);
                }
            }
            Phase::Running { phase, trace } => {
                if self.observe_execution(phase, trace).is_none() {
                    self.invalidate(4);
                }
            }
            Phase::WaitingDiagnostics => {
                let Some(receipt) = (unsafe {
                    wire::read_diagnostics_receipt(
                        libos_common::telemetry_ring::HELLO_HOTLOAD_DIAGNOSTICS_PAGE_UVA,
                    )
                }) else {
                    return;
                };
                let valid = self
                    .request
                    .as_ref()
                    .and_then(|request| wire::phases_digest(request, &self.phases))
                    == Some(receipt.phases_digest)
                    && receipt.request_digest == self.request_digest
                    && receipt.status == 0
                    && receipt.consumed_sequence == 1
                    && receipt.producer_pid == libos_common::spawn_policy::DIAGNOSTICSOS_PID;
                if !valid
                    || !emit(
                        abi::klog2::KlogEventId::HelloHotloadDiagnosticsReceipt,
                        &self.request_digest,
                        &receipt,
                    )
                {
                    self.invalidate(5);
                    return;
                }
                self.phase = Phase::Finished;
            }
            Phase::Finished | Phase::Invalid => {}
        }
    }
}
pub(crate) fn tick(now_ms: u64) {
    // A temporarily leased state is in progress, never available to restart.
    let Some(mut state) = STATE.lock().take() else {
        return;
    };
    state.tick(now_ms);
    *STATE.lock() = Some(state);
}
