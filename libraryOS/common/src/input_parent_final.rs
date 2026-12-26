//! Parent-owned immutable Final observation in the already RW receiver source
//! page. This is data, never retirement, process or ACK authority.
use crate::input_target_window as w;
use abi::proof::Digest256;
use core::sync::atomic::{AtomicU64, Ordering};
use sha2::{Digest, Sha256};

pub const OFFSET: usize = 3328;
pub const BYTES: usize = 704;
pub const EVENT_ID: u32 = 0x0042_0011;
const MAGIC: u64 = u64::from_le_bytes(*b"KGINPF01");
const _: () = assert!(
    crate::input_create_diagnostic::OFFSET + crate::input_create_diagnostic::BYTES <= OFFSET
);
const _: () = assert!(OFFSET + BYTES <= 4096);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub mode: w::ExpectedStoppedMode,
    pub lease_generation: u64,
    pub pages_digest: Digest256,
    pub parent_digest: Digest256,
    pub parent: w::ParentClosed,
}
impl Receipt {
    pub fn valid(&self) -> bool {
        let p = self.parent;
        let request = abi::eventtx::EventTxObserveRequestV1::new(p.grant.completion_read);
        self.lease_generation != 0
            && self.lease_generation == p.scope.grant_generation
            && self.pages_digest == p.scope.pages_digest
            && !self.pages_digest.is_zero()
            && p.scope.valid()
            && p.grant.canonical()
            && p.grant.grantor_pid == crate::spawn_policy::ORCHESTRATOROS_PID
            && p.grant.target_pid == p.scope.target_pid
            && p.grant.target_namespace == p.scope.namespace
            && !p.stopped_digest.is_zero()
            && p.baseline.canonical_for(&request)
            && p.completion.canonical_for(&request)
            && p.baseline.stats.owner_pid == p.grant.grantor_pid
            && p.completion.stats.owner_pid == p.grant.grantor_pid
            && p.baseline.stats.signals_total == 0
            && p.completion.stats.signals_total == 1
            && p.baseline.resource_incarnation == p.completion.resource_incarnation
            && p.baseline.publication_epoch == p.completion.publication_epoch
            && self.parent_digest
                == w::record_digest(w::FINAL_SEQUENCE, w::PARENT_CLOSED, &p.encode())
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..8].copy_from_slice(&MAGIC.to_le_bytes());
        b[8..10].copy_from_slice(&1u16.to_le_bytes());
        b[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        b[12..16].copy_from_slice(&crate::spawn_policy::ORCHESTRATOROS_PID.to_le_bytes());
        b[16..20].copy_from_slice(
            &match self.mode {
                w::ExpectedStoppedMode::Cpu2d => 1u32,
                w::ExpectedStoppedMode::Virgl => 2,
            }
            .to_le_bytes(),
        );
        b[20..24].copy_from_slice(&1u32.to_le_bytes()); // actual Final, after consumed ACK9
        b[24..32].copy_from_slice(&w::FINAL_SEQUENCE.to_le_bytes());
        b[32..40].copy_from_slice(&self.lease_generation.to_le_bytes());
        b[40..72].copy_from_slice(self.pages_digest.as_bytes());
        b[72..104].copy_from_slice(self.parent_digest.as_bytes());
        b[104..664].copy_from_slice(&self.parent.encode());
        let digest = Sha256::digest(&b[..672]);
        b[672..].copy_from_slice(&digest);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || b[..8] != MAGIC.to_le_bytes()
            || b[8..10] != 1u16.to_le_bytes()
            || b[10..12] != (BYTES as u16).to_le_bytes()
            || b[12..16] != crate::spawn_policy::ORCHESTRATOROS_PID.to_le_bytes()
            || b[20..24] != 1u32.to_le_bytes()
            || b[24..32] != w::FINAL_SEQUENCE.to_le_bytes()
            || b[664..672] != [0; 8]
            || Sha256::digest(&b[..672])[..] != b[672..]
        {
            return None;
        }
        let value = Self {
            mode: match u32::from_le_bytes(b[16..20].try_into().ok()?) {
                1 => w::ExpectedStoppedMode::Cpu2d,
                2 => w::ExpectedStoppedMode::Virgl,
                _ => return None,
            },
            lease_generation: u64::from_le_bytes(b[32..40].try_into().ok()?),
            pages_digest: Digest256(b[40..72].try_into().ok()?),
            parent_digest: Digest256(b[72..104].try_into().ok()?),
            parent: w::ParentClosed::decode(&b[104..664])?,
        };
        value.valid().then_some(value)
    }
}
/// Sole parent writer, after the real Final transition, with retained RW
/// receiver mapping. Never clear, overwrite or retry an unknown publication.
/// # Safety
/// `base` is that live Root-writer page; all other regions stay untouched.
pub unsafe fn publish_once(base: usize, receipt: Receipt) -> Result<(), ()> {
    if base == 0
        || base % 4096 != 0
        || !receipt.valid()
        || !(OFFSET..OFFSET + BYTES)
            .all(|i| unsafe { core::ptr::read_volatile((base + i) as *const u8) } == 0)
    {
        return Err(());
    }
    let bytes = receipt.encode();
    for (i, v) in bytes[8..].iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + OFFSET + 8 + i) as *mut u8, *v);
        }
    }
    unsafe { &*((base + OFFSET) as *const AtomicU64) }.store(MAGIC.to_le(), Ordering::Release);
    Ok(())
}
/// # Safety
/// Retained peer R mapping. The marker is released once; a zero marker means
/// unpublished, including an in-progress body, and cannot imply Final.
pub unsafe fn read(base: usize) -> Result<Option<Receipt>, ()> {
    if base == 0 || base % 4096 != 0 {
        return Err(());
    }
    let marker = unsafe { &*((base + OFFSET) as *const AtomicU64) };
    let first = u64::from_le(marker.load(Ordering::Acquire));
    if first == 0 {
        return Ok(None);
    }
    if first != MAGIC {
        return Err(());
    }
    let mut bytes = [0; BYTES];
    bytes[..8].copy_from_slice(&first.to_le_bytes());
    for (i, v) in bytes[8..].iter_mut().enumerate() {
        *v = unsafe { core::ptr::read_volatile((base + OFFSET + 8 + i) as *const u8) };
    }
    if marker.load(Ordering::Acquire) != first.to_le() {
        return Err(());
    }
    Receipt::decode(&bytes).map(Some).ok_or(())
}
