//! Fixed hello apply/restore wire contract. It grants no execution authority.
//! The guest consumes one immutable copy and OrchestratorOS pins the image.

use sha2::{Digest, Sha256};

pub const REQUEST_BYTES: usize = 248;
pub const CAPSULE_MAX_BYTES: usize = 256 * 1024;
pub const MANIFEST_MAX_BYTES: usize = 16 * 1024;
pub const MAILBOX_HEADER_BYTES: usize = 4096;
pub const MANIFEST_OFFSET: usize = MAILBOX_HEADER_BYTES + CAPSULE_MAX_BYTES;
pub const MAILBOX_BYTES: usize = MANIFEST_OFFSET + MANIFEST_MAX_BYTES;
pub const MAILBOX_UVA: u64 = 0x0000_0003_3600_0000;
pub const MAILBOX_PAGES: usize = MAILBOX_BYTES / 4096;
pub const MAILBOX_COMMITTED: u64 = 2;
pub const PHASE_BASELINE: u32 = 1;
pub const PHASE_CANDIDATE: u32 = 2;
pub const PHASE_RESTORED: u32 = 3;
pub const BASELINE_OUTPUT: &[u8] = b"Hello from Kagiroi User Space!\n";
pub const CANDIDATE_OUTPUT: &[u8] = b"Hello from Kagiroi M04 candidate!\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub capsule_len: u64,
    pub manifest_len: u64,
    pub source: [u8; 32],
    pub run: [u8; 32],
    pub nonce: [u8; 32],
    pub capsule: [u8; 32],
    pub manifest: [u8; 32],
    pub candidate_image: [u8; 32],
    pub baseline_image: [u8; 32],
}

impl Request {
    pub fn encode(&self) -> [u8; REQUEST_BYTES] {
        let mut bytes = [0; REQUEST_BYTES];
        bytes[..4].copy_from_slice(&1u32.to_le_bytes());
        bytes[4..8].copy_from_slice(
            &u32::from(abi::dev_hotload::DEV_HOTLOAD_SERVICE_HELLO_WORLD).to_le_bytes(),
        );
        bytes[8..16].copy_from_slice(&self.capsule_len.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.manifest_len.to_le_bytes());
        for (slot, value) in bytes[24..].chunks_exact_mut(32).zip([
            self.source,
            self.run,
            self.nonce,
            self.capsule,
            self.manifest,
            self.candidate_image,
            self.baseline_image,
        ]) {
            slot.copy_from_slice(&value);
        }
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REQUEST_BYTES
            || u32::from_le_bytes(bytes[..4].try_into().ok()?) != 1
            || u32::from_le_bytes(bytes[4..8].try_into().ok()?)
                != u32::from(abi::dev_hotload::DEV_HOTLOAD_SERVICE_HELLO_WORLD)
        {
            return None;
        }
        let capsule_len = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        let manifest_len = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
        if !(128..=CAPSULE_MAX_BYTES as u64).contains(&capsule_len)
            || !(1..=MANIFEST_MAX_BYTES as u64).contains(&manifest_len)
        {
            return None;
        }
        let mut fields = [[0; 32]; 7];
        for (field, value) in fields.iter_mut().zip(bytes[24..].chunks_exact(32)) {
            field.copy_from_slice(value);
            if *field == [0; 32] {
                return None;
            }
        }
        if fields[5] == fields[6] {
            return None;
        }
        Some(Self {
            capsule_len,
            manifest_len,
            source: fields[0],
            run: fields[1],
            nonce: fields[2],
            capsule: fields[3],
            manifest: fields[4],
            candidate_image: fields[5],
            baseline_image: fields[6],
        })
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"kagiroi.hello_hotload.request.v1\0");
        digest.update(self.encode());
        digest.finalize().into()
    }
}

pub fn request_ticket(request_digest: &[u8; 32]) -> u64 {
    let mut low = [0; 8];
    low.copy_from_slice(&request_digest[..8]);
    u64::from_le_bytes(low).max(1)
}

/// Caller-owned SharedData RAM, retained for the process lifetime. This is
/// allocation metadata, never a claim that the sealed mapping-lease API ran.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MailboxReady {
    pub version: u32,
    pub flags: u32,
    pub request_digest: [u8; 32],
    pub owner_pid: u32,
    pub page_count: u32,
    pub start_va: u64,
    pub physical_base: u64,
    pub first_resource: u32,
    pub rights: u32,
    pub claims_digest: [u8; 32],
}
const _: [(); 104] = [(); core::mem::size_of::<MailboxReady>()];
impl MailboxReady {
    pub fn valid(&self, expected_request: &[u8; 32], expected_pid: u32) -> bool {
        self.version == 1
            && self.flags == 0
            && expected_pid != 0
            && self.owner_pid == expected_pid
            && self.request_digest == *expected_request
            && *expected_request != [0; 32]
            && self.page_count as usize == MAILBOX_PAGES
            && self.start_va == MAILBOX_UVA
            && self.first_resource != 0
            && self.first_resource >> 28 == 0
            && self
                .first_resource
                .checked_add(self.page_count - 1)
                .is_some_and(|last| last >> 28 == 0)
            && self.physical_base == u64::from(self.first_resource) << 12
            && self.rights == abi::syscall::UnmappedRamModeV1::SharedData.rights()
            && self.claims_digest != [0; 32]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PhaseObserved {
    pub request_digest: [u8; 32],
    pub phase: u32,
    pub reserved: u32,
    pub active_image_digest: abi::proof::Digest256,
    pub execution: abi::klog2::KlogHelloWorldProcessObservedV1,
}

impl PhaseObserved {
    pub fn valid(&self, request: &Request) -> bool {
        let (image, output) = match self.phase {
            PHASE_BASELINE | PHASE_RESTORED => (request.baseline_image, BASELINE_OUTPUT),
            PHASE_CANDIDATE => (request.candidate_image, CANDIDATE_OUTPUT),
            _ => return false,
        };
        self.reserved == 0
            && self.request_digest == request.digest()
            && self.active_image_digest.0 == image
            && abi::klog2::hello_world_observation_shape_valid_v1(&self.execution)
            && self.execution.exit_status == 0
            && self.execution.image_digest.0 == image
            && self.execution.output_len as usize == output.len()
            && self.execution.output.get(..output.len()) == Some(output)
            && crate::trace::klog2::hello_world_observation_digest_v1(&self.execution)
                == Some(self.execution.output_digest)
    }
}

// This extra delegated page is separate from the four-page telemetry queue.
// Display owns the input half; Diagnostics owns the response half. Each side
// publishes exactly once per fresh boot, and no failure resets the page.
const DIAGNOSTICS_MAGIC: u64 = 0x3144_344d_4947_414b;
const DIAGNOSTICS_INPUT_OFFSET: usize = 64;
const DIAGNOSTICS_RESPONSE_OFFSET: usize = 3072;
const PHASE_BYTES: usize = core::mem::size_of::<PhaseObserved>();
const _: [(); 680] = [(); PHASE_BYTES];
const _: () = {
    assert!(
        DIAGNOSTICS_INPUT_OFFSET + REQUEST_BYTES + 3 * PHASE_BYTES <= DIAGNOSTICS_RESPONSE_OFFSET
    );
    assert!(
        DIAGNOSTICS_RESPONSE_OFFSET + core::mem::size_of::<DiagnosticsReceipt>()
            <= crate::diagnostic_turn::OFFSET
    );
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticsReceipt {
    pub request_digest: [u8; 32],
    pub phases_digest: [u8; 32],
    pub producer_pid: u32,
    pub status: u32,
    pub consumed_sequence: u64,
}
const _: [(); 80] = [(); core::mem::size_of::<DiagnosticsReceipt>()];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Invalidation {
    pub request_digest: [u8; 32],
    pub reason: u32,
    pub phase: u32,
    pub detail: i64,
}

pub fn phases_digest(request: &Request, phases: &[PhaseObserved; 3]) -> Option<[u8; 32]> {
    if Request::decode(&request.encode()) != Some(*request) {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"kagiroi.hello_hotload.phases.v1\0");
    digest.update(request.digest());
    for (index, phase) in phases.iter().enumerate() {
        if phase.phase != index as u32 + 1
            || !phase.valid(request)
            || phases[..index].iter().any(|prior| {
                prior.execution.spawn_trace_id == phase.execution.spawn_trace_id
                    || prior.execution.spawn_req_seq == phase.execution.spawn_req_seq
                    || prior.execution.pid == phase.execution.pid
            })
        {
            return None;
        }
        let mut bytes = [0; PHASE_BYTES];
        crate::trace::klog2::KlogPod::encode_le(phase, &mut bytes);
        digest.update(bytes);
    }
    Some(digest.finalize().into())
}

unsafe fn read_bytes<const N: usize>(address: usize) -> [u8; N] {
    let mut bytes = [0; N];
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = unsafe { core::ptr::read_volatile((address + offset) as *const u8) };
    }
    bytes
}
unsafe fn write_bytes(address: usize, bytes: &[u8]) {
    for (offset, &byte) in bytes.iter().enumerate() {
        unsafe { core::ptr::write_volatile((address + offset) as *mut u8, byte) };
    }
}
unsafe fn sequence(address: usize) -> u64 {
    unsafe {
        (&*(address as *const core::sync::atomic::AtomicU64))
            .load(core::sync::atomic::Ordering::Acquire)
    }
}
unsafe fn publish(address: usize, value: u64) {
    unsafe {
        (&*(address as *const core::sync::atomic::AtomicU64))
            .store(value, core::sync::atomic::Ordering::Release)
    };
}

/// # Safety
/// `base` is one fresh, mapped, page-aligned delegated page owned by Display.
/// Diagnostics does not access it before the magic publication.
pub unsafe fn initialize_diagnostics_page(base: usize) -> bool {
    if base == 0 || base % 4096 != 0 {
        return false;
    }
    if unsafe { read_bytes::<4096>(base) }
        .iter()
        .any(|byte| *byte != 0)
    {
        return false;
    }
    unsafe { publish(base + 16, DIAGNOSTICS_MAGIC) };
    true
}

/// # Safety
/// The initialized delegated page remains mapped. Only Display writes input;
/// Diagnostics writes response. This function is called once, without retry.
pub unsafe fn submit_diagnostics(
    base: usize,
    request: &Request,
    phases: &[PhaseObserved; 3],
) -> bool {
    if base == 0
        || base % 4096 != 0
        || Request::decode(&request.encode()) != Some(*request)
        || phases_digest(request, phases).is_none()
        || unsafe { sequence(base + 16) } != DIAGNOSTICS_MAGIC
        || unsafe { sequence(base) } != 0
        || unsafe { sequence(base + 8) } != 0
    {
        return false;
    }
    unsafe { write_bytes(base + DIAGNOSTICS_INPUT_OFFSET, &request.encode()) };
    for (index, phase) in phases.iter().enumerate() {
        let bytes = unsafe {
            core::slice::from_raw_parts((phase as *const PhaseObserved).cast::<u8>(), PHASE_BYTES)
        };
        unsafe {
            write_bytes(
                base + DIAGNOSTICS_INPUT_OFFSET + REQUEST_BYTES + index * PHASE_BYTES,
                bytes,
            )
        };
    }
    unsafe { publish(base, 1) };
    true
}

pub struct DiagnosticsProducer {
    attempted: bool,
}
impl DiagnosticsProducer {
    pub const fn new() -> Self {
        Self { attempted: false }
    }

    /// # Safety
    /// The full delegated page is mapped for this actual Diagnostics process.
    /// `actual_pid` is obtained from its native process syscall, not page input.
    pub unsafe fn poll(&mut self, base: usize, actual_pid: u32) -> Option<DiagnosticsReceipt> {
        if self.attempted
            || base == 0
            || base % 4096 != 0
            || actual_pid != crate::spawn_policy::DIAGNOSTICSOS_PID
            || unsafe { sequence(base + 16) } != DIAGNOSTICS_MAGIC
            || unsafe { sequence(base) } != 1
        {
            return None;
        }
        self.attempted = true;
        let wire = unsafe { read_bytes::<REQUEST_BYTES>(base + DIAGNOSTICS_INPUT_OFFSET) };
        let phases: [PhaseObserved; 3] = core::array::from_fn(|index| {
            let bytes = unsafe {
                read_bytes::<PHASE_BYTES>(
                    base + DIAGNOSTICS_INPUT_OFFSET + REQUEST_BYTES + index * PHASE_BYTES,
                )
            };
            unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<PhaseObserved>()) }
        });
        let request = Request::decode(&wire);
        let digest = request
            .as_ref()
            .and_then(|request| phases_digest(request, &phases));
        let valid = digest.is_some()
            && unsafe { sequence(base) } == 1
            && unsafe { sequence(base + 8) } == 0;
        let receipt = DiagnosticsReceipt {
            request_digest: request.map_or([0; 32], |request| request.digest()),
            phases_digest: digest.unwrap_or([0; 32]),
            producer_pid: actual_pid,
            status: if valid { 0 } else { 1 },
            consumed_sequence: 1,
        };
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (&receipt as *const DiagnosticsReceipt).cast::<u8>(),
                core::mem::size_of::<DiagnosticsReceipt>(),
            )
        };
        unsafe {
            write_bytes(base + DIAGNOSTICS_RESPONSE_OFFSET, bytes);
            publish(base + 8, 1);
        }
        Some(receipt)
    }
}
impl Default for DiagnosticsProducer {
    fn default() -> Self {
        Self::new()
    }
}

/// # Safety
/// Display retains the initialized delegated page and is the sole consumer.
pub unsafe fn read_diagnostics_receipt(base: usize) -> Option<DiagnosticsReceipt> {
    if base == 0
        || base % 4096 != 0
        || unsafe { sequence(base + 16) } != DIAGNOSTICS_MAGIC
        || unsafe { sequence(base + 8) } != 1
    {
        return None;
    }
    let bytes = unsafe { read_bytes::<80>(base + DIAGNOSTICS_RESPONSE_OFFSET) };
    let receipt = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<DiagnosticsReceipt>()) };
    (unsafe { sequence(base + 8) } == 1).then_some(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Corrupt one byte through the raw address the reader under test uses.
    fn flip_byte(base: usize, offset: usize) {
        unsafe { *(base as *mut u8).add(offset) ^= 1 };
    }

    #[test]
    fn mailbox_metadata_rejects_wrong_owner_range_rights_and_operation() {
        let ready = MailboxReady {
            version: 1,
            flags: 0,
            request_digest: [7; 32],
            owner_pid: 2,
            page_count: MAILBOX_PAGES as u32,
            start_va: MAILBOX_UVA,
            physical_base: 0x50000000,
            first_resource: 0x50000,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            claims_digest: [8; 32],
        };
        assert!(ready.valid(&[7; 32], 2));
        assert!(!ready.valid(&[6; 32], 2));
        assert!(!ready.valid(&[7; 32], 3));
        for case in 0..9 {
            let mut bad = ready;
            match case {
                0 => bad.version = 0,
                1 => bad.flags = 1,
                2 => bad.page_count = 0,
                3 => bad.page_count -= 1,
                4 => bad.start_va += 4096,
                5 => bad.physical_base += 4096,
                6 => bad.first_resource = 0x0fffffff,
                7 => bad.rights ^= 1,
                _ => bad.claims_digest = [0; 32],
            }
            assert!(!bad.valid(&[7; 32], 2), "case {case}");
        }
    }

    fn request() -> Request {
        Request {
            capsule_len: 4096,
            manifest_len: 512,
            source: [1; 32],
            run: [2; 32],
            nonce: [3; 32],
            capsule: [4; 32],
            manifest: [5; 32],
            candidate_image: [6; 32],
            baseline_image: [7; 32],
        }
    }

    fn phases(request: &Request) -> [PhaseObserved; 3] {
        core::array::from_fn(|index| {
            let mut phase = PhaseObserved {
                request_digest: request.digest(),
                phase: index as u32 + 1,
                ..Default::default()
            };
            let (image, output) = if index == 1 {
                (request.candidate_image, CANDIDATE_OUTPUT)
            } else {
                (request.baseline_image, BASELINE_OUTPUT)
            };
            let record = &mut phase.execution;
            phase.active_image_digest = abi::proof::Digest256(image);
            record.spawn_trace_id =
                abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | (index as u64 + 1);
            record.spawn_req_seq = index as u64 + 1;
            record.pid = (1 << abi::proc::PID_INDEX_BITS_V1) | (index as u32 + 8);
            record.image_digest = abi::proof::Digest256(image);
            record.output_len = output.len() as u32;
            record.output[..output.len()].copy_from_slice(output);
            record.output_digest =
                crate::trace::klog2::hello_world_observation_digest_v1(record).unwrap();
            phase
        })
    }

    #[repr(C, align(4096))]
    struct Page([u8; 4096]);

    #[test]
    fn actual_shared_page_roundtrip_requires_diagnostics_identity_and_is_one_shot() {
        let mut page = Page([0; 4096]);
        let base = page.0.as_mut_ptr() as usize;
        let request = request();
        let phases = phases(&request);
        let mut producer = DiagnosticsProducer::new();
        unsafe {
            assert!(initialize_diagnostics_page(base));
            assert!(!initialize_diagnostics_page(base));
            assert!(read_diagnostics_receipt(base).is_none());
            assert!(submit_diagnostics(base, &request, &phases));
            assert!(!submit_diagnostics(base, &request, &phases));
            assert!(
                producer
                    .poll(base, crate::spawn_policy::DISPLAYOS_PID)
                    .is_none()
            );
            assert!(read_diagnostics_receipt(base).is_none());
            let receipt = producer
                .poll(base, crate::spawn_policy::DIAGNOSTICSOS_PID)
                .unwrap();
            assert_eq!(receipt.status, 0);
            assert_eq!(receipt.request_digest, request.digest());
            assert_eq!(
                Some(receipt.phases_digest),
                phases_digest(&request, &phases)
            );
            assert_eq!(read_diagnostics_receipt(base), Some(receipt));
            assert!(
                producer
                    .poll(base, crate::spawn_policy::DIAGNOSTICSOS_PID)
                    .is_none()
            );
            assert!(!submit_diagnostics(base, &request, &phases));
        }
    }

    #[test]
    fn diagnostics_rejects_mutated_input_and_never_reissues_a_receipt() {
        let request = request();
        for offset in [4, 24, REQUEST_BYTES + 32, REQUEST_BYTES + 40 + 96] {
            let mut page = Page([0; 4096]);
            let base = page.0.as_mut_ptr() as usize;
            unsafe {
                assert!(initialize_diagnostics_page(base));
                assert!(submit_diagnostics(base, &request, &phases(&request)));
                flip_byte(base, DIAGNOSTICS_INPUT_OFFSET + offset);
                let mut producer = DiagnosticsProducer::new();
                let receipt = producer
                    .poll(base, crate::spawn_policy::DIAGNOSTICSOS_PID)
                    .unwrap();
                assert_ne!(receipt.status, 0, "offset {offset}");
                assert!(
                    producer
                        .poll(base, crate::spawn_policy::DIAGNOSTICSOS_PID)
                        .is_none()
                );
            }
        }
        let mut phases = phases(&request);
        phases[2] = phases[0];
        phases[2].phase = PHASE_RESTORED;
        assert!(phases_digest(&request, &phases).is_none());
    }

    #[test]
    fn request_identity_binds_every_field_and_rejects_other_service_or_unbounded_input() {
        let request = request();
        let wire = request.encode();
        assert_eq!(Request::decode(&wire), Some(request));
        for field in 0..7 {
            let mut changed = wire;
            changed[24 + field * 32] ^= 1;
            assert_ne!(
                Request::decode(&changed).unwrap().digest(),
                request.digest()
            );
        }
        for field in 0..7 {
            let mut changed = wire;
            changed[24 + field * 32..24 + (field + 1) * 32].fill(0);
            assert!(Request::decode(&changed).is_none());
        }
        let mut changed = wire;
        changed[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(Request::decode(&changed).is_none());
        for len in [0, 127, CAPSULE_MAX_BYTES as u64 + 1, u64::MAX] {
            changed = wire;
            changed[8..16].copy_from_slice(&len.to_le_bytes());
            assert!(Request::decode(&changed).is_none());
        }
        changed = wire;
        changed[216..248].copy_from_slice(&request.candidate_image);
        assert!(Request::decode(&changed).is_none());
        assert!(Request::decode(&wire[..247]).is_none());
    }

    #[test]
    fn phase_requires_real_expected_bytes_and_terminal_not_a_self_asserted_flag() {
        let request = request();
        let mut phase = PhaseObserved {
            request_digest: request.digest(),
            phase: PHASE_CANDIDATE,
            ..Default::default()
        };
        phase.execution.spawn_trace_id = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1;
        phase.execution.spawn_req_seq = 7;
        phase.execution.pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        phase.execution.image_digest = abi::proof::Digest256(request.candidate_image);
        phase.active_image_digest = abi::proof::Digest256(request.candidate_image);
        phase.execution.output[..CANDIDATE_OUTPUT.len()].copy_from_slice(CANDIDATE_OUTPUT);
        phase.execution.output_len = CANDIDATE_OUTPUT.len() as u32;
        phase.execution.output_digest =
            crate::trace::klog2::hello_world_observation_digest_v1(&phase.execution).unwrap();
        assert!(phase.valid(&request));
        phase.phase = PHASE_RESTORED;
        assert!(!phase.valid(&request));
        phase.phase = PHASE_CANDIDATE;
        phase.execution.exit_status = 1;
        assert!(!phase.valid(&request));
        phase.execution.exit_status = 0;
        phase.execution.output[0] ^= 1;
        phase.execution.output_digest =
            crate::trace::klog2::hello_world_observation_digest_v1(&phase.execution).unwrap();
        assert!(!phase.valid(&request));
    }
}
