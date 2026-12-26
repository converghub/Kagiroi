//! One immutable, code-defined byte object for post-pause failure recovery.
//! Publication happens only after the original startup cutoffs and freeze.
//! Public correlation and addresses never supply authorization.
extern crate alloc;
use crate::control_retirement_probe::{MAX_REPORT_BYTES, MIN_REPORT_BYTES, Mode, Probe, Report};
use alloc::vec::Vec;
use core::{
    cell::UnsafeCell,
    sync::atomic::{AtomicU64, Ordering},
};
use sha2::{Digest, Sha256};

pub const SYMBOL: &str = "KAGIROI_CONTROL_RETIREMENT_SNAPSHOT_V1";
pub const HEADER_BYTES: usize = 128;
pub const STORAGE_BYTES: usize = (HEADER_BYTES + MAX_REPORT_BYTES).div_ceil(4096) * 4096;
pub const EMPTY: u64 = 0;
pub const WRITING: u64 = 1;
pub const READY: u64 = 2;
pub const UNAVAILABLE: u64 = 3;
const MAGIC: &[u8; 8] = b"KGRSNP01";
const _: () = assert!(STORAGE_BYTES == 139264);

#[repr(C, align(4096))]
pub struct SnapshotMemoryV1 {
    bytes: UnsafeCell<[u8; STORAGE_BYTES]>,
}
// Only the winner of the EMPTY->WRITING CAS writes, then Release publishes
// immutable bytes. Readers never access the body before READY Acquire.
unsafe impl Sync for SnapshotMemoryV1 {}
impl SnapshotMemoryV1 {
    pub const fn new() -> Self {
        Self {
            bytes: UnsafeCell::new([0; STORAGE_BYTES]),
        }
    }
    fn state(&self) -> &AtomicU64 {
        unsafe { &*self.bytes.get().cast::<AtomicU64>() }
    }
    pub fn publish<const N: usize>(&self, probe: &Probe<N>) -> bool {
        if self
            .state()
            .compare_exchange(EMPTY, WRITING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let Some(body) = probe.encode_report() else {
            self.state().store(UNAVAILABLE, Ordering::Release);
            return false;
        };
        let Some(report) = Report::decode(&body) else {
            self.state().store(UNAVAILABLE, Ordering::Release);
            return false;
        };
        let mut header = [0u8; HEADER_BYTES];
        header[8..16].copy_from_slice(MAGIC);
        header[16..18].copy_from_slice(&1u16.to_le_bytes());
        header[18..20].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
        header[20..24].copy_from_slice(&(body.len() as u32).to_le_bytes());
        header[24..28].copy_from_slice(&(report.actor as u32).to_le_bytes());
        header[28..32].copy_from_slice(&(report.mode as u32).to_le_bytes());
        header[32..64].copy_from_slice(&report.scope.0);
        header[64..96].copy_from_slice(&Sha256::digest(&body));
        header[96..100].copy_from_slice(&report.markers.key.pid.to_le_bytes());
        header[104..112].copy_from_slice(&report.markers.key.request_sequence.to_le_bytes());
        header[112..120].copy_from_slice(&report.markers.key.trace.to_le_bytes());
        header[120..124].copy_from_slice(&report.quality.to_le_bytes());
        unsafe {
            let base = self.bytes.get().cast::<u8>();
            core::ptr::copy_nonoverlapping(header[8..].as_ptr(), base.add(8), HEADER_BYTES - 8);
            core::ptr::copy_nonoverlapping(body.as_ptr(), base.add(HEADER_BYTES), body.len());
        }
        self.state().store(READY, Ordering::Release);
        true
    }
    /// Normal tail reuses the exact bytes also available to the paused reader.
    pub fn report_bytes(&self) -> Option<Vec<u8>> {
        if self.state().load(Ordering::Acquire) != READY {
            return None;
        }
        let header = unsafe { &*self.bytes.get().cast::<[u8; HEADER_BYTES]>() };
        let len = body_length(header)?;
        let bytes = unsafe {
            core::slice::from_raw_parts(self.bytes.get().cast::<u8>(), HEADER_BYTES + len)
        };
        let body = decode(bytes)?;
        Some(body.to_vec())
    }
}
impl Default for SnapshotMemoryV1 {
    fn default() -> Self {
        Self::new()
    }
}

fn u32at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
pub fn body_length(header: &[u8]) -> Option<usize> {
    if header.len() != HEADER_BYTES
        || u64at(header, 0)? != READY
        || &header[8..16] != MAGIC
        || header[16..18] != 1u16.to_le_bytes()
        || header[18..20] != (HEADER_BYTES as u16).to_le_bytes()
        || header[100..104]
            .iter()
            .chain(header[124..128].iter())
            .any(|v| *v != 0)
    {
        return None;
    }
    let len = u32at(header, 20)? as usize;
    (len >= MIN_REPORT_BYTES && len <= MAX_REPORT_BYTES).then_some(len)
}
/// The same canonical Report decoder validates both normal-tail and failure bytes.
/// Quality flags remain intact; READY is serialization completion, not clean data.
pub fn decode(bytes: &[u8]) -> Option<&[u8]> {
    let len = body_length(bytes.get(..HEADER_BYTES)?)?;
    if bytes.len() != HEADER_BYTES + len {
        return None;
    }
    let body = &bytes[HEADER_BYTES..];
    if bytes[64..96] != Sha256::digest(body)[..] {
        return None;
    }
    let report = Report::decode(body)?;
    if u32at(bytes, 24)? != report.actor as u32
        || Mode::from_raw(u32at(bytes, 28)?)? != report.mode
        || bytes[32..64] != report.scope.0
        || u32at(bytes, 96)? != report.markers.key.pid
        || u64at(bytes, 104)? != report.markers.key.request_sequence
        || u64at(bytes, 112)? != report.markers.key.trace
        || u32at(bytes, 120)? != report.quality
    {
        return None;
    }
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_retirement_probe::Actor;
    use abi::proof::Digest256;
    #[test]
    fn snapshot_is_immutable_and_reuses_canonical_off_report() {
        let probe = Probe::<2>::new(Actor::Display);
        assert!(probe.configure(Mode::Off, Digest256([5; 32])));
        assert!(probe.freeze());
        let memory = SnapshotMemoryV1::new();
        assert_eq!(core::mem::size_of::<SnapshotMemoryV1>(), STORAGE_BYTES);
        assert_eq!(core::mem::align_of::<SnapshotMemoryV1>(), 4096);
        assert!(memory.publish(&probe));
        assert_eq!(memory.report_bytes(), probe.encode_report());
        assert!(!memory.publish(&probe));
        assert_eq!(memory.report_bytes(), probe.encode_report());
        let raw = unsafe { &*memory.bytes.get() };
        let len = body_length(&raw[..HEADER_BYTES]).unwrap();
        let original = raw[..HEADER_BYTES + len].to_vec();
        for offset in [
            0,
            8,
            16,
            18,
            20,
            24,
            28,
            32,
            64,
            96,
            100,
            104,
            112,
            120,
            124,
            HEADER_BYTES + 16,
        ] {
            let mut changed = original.clone();
            changed[offset] ^= 1;
            assert!(decode(&changed).is_none(), "offset={offset}");
        }
        assert!(raw[HEADER_BYTES + len..].iter().all(|b| *b == 0));
    }
    #[test]
    fn unarmed_unfrozen_and_partial_are_not_clean_ready() {
        let p = Probe::<2>::new(Actor::Orchestrator);
        let empty = SnapshotMemoryV1::new();
        assert!(empty.report_bytes().is_none());
        assert!(!empty.publish(&p));
        assert_eq!(empty.state().load(Ordering::Acquire), UNAVAILABLE);
        let q = Probe::<2>::new(Actor::Orchestrator);
        assert!(q.configure(Mode::Counts, Digest256([6; 32])));
        q.incomplete();
        assert!(q.freeze());
        let partial = SnapshotMemoryV1::new();
        assert!(partial.publish(&q));
        let report = Report::decode(&partial.report_bytes().unwrap()).unwrap();
        assert_ne!(
            report.quality & crate::control_retirement_probe::Q_INCOMPLETE,
            0
        );
        let writing = SnapshotMemoryV1::new();
        writing.state().store(WRITING, Ordering::Release);
        assert!(writing.report_bytes().is_none());
    }
}
