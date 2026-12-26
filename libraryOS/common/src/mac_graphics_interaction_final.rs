//! Root-owned Final data in the existing RW receiver source page. The distinct
//! magic/domain selects interaction12; it grants no process or ACK authority.
use crate::{
    input_target_window as w, mac_graphics_interaction_transport as t,
    mac_graphics_orchestrator_span as span,
};
use abi::proof::Digest256;
use core::sync::atomic::{AtomicU64, Ordering};
use sha2::{Digest, Sha256};
pub const OFFSET: usize = crate::input_parent_final::OFFSET;
pub const BYTES: usize = 768;
pub const EVENT_ID: u32 = 0x0042_0013;
pub const VERSION: u16 = 3;
const MAGIC: u64 = u64::from_le_bytes(*b"KGI12F03");
const SPAN_END: usize = 624 + span::BYTES;
const _: () = assert!(OFFSET == 3328 && OFFSET + BYTES == 4096 && SPAN_END + 32 == BYTES);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub parent_digest: Digest256,
    pub parent: w::ParentClosed,
    pub orchestrator: Option<span::Snapshot>,
}
impl Receipt {
    pub fn valid(&self) -> bool {
        let p = &self.parent;
        let request = abi::eventtx::EventTxObserveRequestV1::new(p.grant.completion_read);
        p.scope.valid()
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
                == t::record_digest(t::FINAL_SEQUENCE, t::PARENT_CLOSED, &p.encode())
            && self
                .orchestrator
                .is_none_or(|s| s.valid() && s.flags & span::FROZEN != 0)
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..8].copy_from_slice(&MAGIC.to_le_bytes());
        b[8..10].copy_from_slice(&VERSION.to_le_bytes());
        b[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        b[12..16].copy_from_slice(&crate::spawn_policy::ORCHESTRATOROS_PID.to_le_bytes());
        b[16..20].copy_from_slice(&crate::mac_graphics_interaction::MODE.to_le_bytes());
        b[20..24]
            .copy_from_slice(&(1u32 | u32::from(self.orchestrator.is_some()) << 1).to_le_bytes());
        b[24..32].copy_from_slice(&t::FINAL_SEQUENCE.to_le_bytes());
        b[32..64].copy_from_slice(&self.parent_digest.0);
        b[64..624].copy_from_slice(&self.parent.encode());
        if let Some(s) = self.orchestrator.and_then(span::Snapshot::encode) {
            b[624..SPAN_END].copy_from_slice(&s);
        }
        let digest = Sha256::digest(&b[..SPAN_END]);
        b[SPAN_END..].copy_from_slice(&digest);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || b[..8] != MAGIC.to_le_bytes()
            || b[8..10] != VERSION.to_le_bytes()
            || b[10..12] != (BYTES as u16).to_le_bytes()
            || b[12..16] != crate::spawn_policy::ORCHESTRATOROS_PID.to_le_bytes()
            || b[16..20] != crate::mac_graphics_interaction::MODE.to_le_bytes()
            || b[24..32] != t::FINAL_SEQUENCE.to_le_bytes()
            || Sha256::digest(&b[..SPAN_END])[..] != b[SPAN_END..]
        {
            return None;
        }
        let orchestrator = match u32::from_le_bytes(b[20..24].try_into().ok()?) {
            1 if b[624..SPAN_END] == [0; span::BYTES] => None,
            3 => Some(span::Snapshot::decode(&b[624..SPAN_END])?),
            _ => return None,
        };
        let v = Self {
            parent_digest: Digest256(b[32..64].try_into().ok()?),
            parent: w::ParentClosed::decode(&b[64..624])?,
            orchestrator,
        };
        v.valid().then_some(v)
    }
}
/// # Safety
/// Exact retained Root-writer receiver page. No clear/overwrite/replay.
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
    for (i, value) in bytes[8..].iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + OFFSET + 8 + i) as *mut u8, *value);
        }
    }
    unsafe { &*((base + OFFSET) as *const AtomicU64) }.store(MAGIC.to_le(), Ordering::Release);
    Ok(())
}
/// # Safety
/// Retained peer read-only mapping. Zero means unpublished, not successful.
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
    for (i, value) in bytes[8..].iter_mut().enumerate() {
        *value = unsafe { core::ptr::read_volatile((base + OFFSET + 8 + i) as *const u8) };
    }
    if marker.load(Ordering::Acquire) != first.to_le() {
        return Err(());
    }
    Receipt::decode(&bytes).map(Some).ok_or(())
}
