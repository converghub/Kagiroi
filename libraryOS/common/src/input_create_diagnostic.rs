//! Failure-only data in the Root-writer receiver page. Never input authority.
use abi::proof::Digest256;
use sha2::{Digest, Sha256};

pub const OFFSET: usize = 3072;
pub const BYTES: usize = 256;
const MAGIC: u64 = u64::from_le_bytes(*b"KGINCF02");
const _: () = assert!(
    crate::input_bootstrap_export::NORMAL_DMA_MAILBOX_OFFSET
        + abi::iommu_activation::NormalDmaAudit::WIRE_BYTES
        <= OFFSET
        && OFFSET + BYTES <= 4096
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Frontier {
    NativeAttempt = 1,
    RequestEntered = 2,
    CreationPath = 3,
    InputProposal = 4,
    BootInfoPrepare = 5,
    BootInfoBind = 6,
    CleanupCapacity = 7,
    IoosEntered = 8,
    BindingCleanup = 9,
    ProjectionPrepare = 10,
    LifecycleSeal = 11,
    TargetWindowPrepare = 12,
    PreparedValidation = 13,
    CreatedTarget = 14,
    IoosReturned = 15,
    CleanupBound = 16,
    ImageLoad = 17,
    SchedulerPublication = 18,
    LifecycleAvailability = 19,
    LifecycleChannels = 20,
    MmioPublication = 21,
    BindingPublication = 22,
    LifecyclePublication = 23,
    CapabilityDelivery = 24,
    MarkPrepared = 25,
    SchedulerStage = 26,
    AuthorityCommit = 27,
    BootstrapPublication = 28,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum ReturnKind {
    #[default]
    None = 0,
    KernelStatus = 1,
    KernelUnknown = 2,
    LibosError = 3,
}

/// Untrusted diagnostic bytes. Kernel errno and libOS error codes have distinct kinds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Detail {
    pub kind: ReturnKind,
    pub operation: u32,
    pub resource: u32,
    pub rights: u32,
    pub status: i64,
    pub selector: u64,
    pub descriptor: Option<[u8; 64]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub export_generation: u64,
    pub export_identity: Digest256,
    pub target_pid: u32,
    pub request_sequence: u64,
    pub frontier: Frontier,
    /// 0=no typed libOS error; 1..5 are InvalidArgument..IOError.
    pub error: u32,
    /// Exact SpawnResponseV2 bytes plus packet owner flags and deferred flag.
    pub response: Option<([u8; 24], u32, bool)>,
    pub detail: Detail,
}

impl Record {
    pub fn encode(self) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[..8].copy_from_slice(&MAGIC.to_le_bytes());
        b[8..10].copy_from_slice(&2u16.to_le_bytes());
        b[10..12].copy_from_slice(&(BYTES as u16).to_le_bytes());
        b[12..16].copy_from_slice(&(self.frontier as u32).to_le_bytes());
        b[16..24].copy_from_slice(&self.export_generation.to_le_bytes());
        b[24..56].copy_from_slice(self.export_identity.as_bytes());
        b[56..60].copy_from_slice(&self.target_pid.to_le_bytes());
        b[60..64].copy_from_slice(&self.error.to_le_bytes());
        b[64..72].copy_from_slice(&self.request_sequence.to_le_bytes());
        if let Some((payload, flags, deferred)) = self.response {
            b[72..96].copy_from_slice(&payload);
            b[96..100].copy_from_slice(&flags.to_le_bytes());
            b[100..104].copy_from_slice(&u32::from(deferred).to_le_bytes());
            b[104..108].copy_from_slice(&1u32.to_le_bytes());
        }
        b[108..112].copy_from_slice(&(self.detail.kind as u32).to_le_bytes());
        b[112..116].copy_from_slice(&self.detail.operation.to_le_bytes());
        b[116..120].copy_from_slice(&self.detail.resource.to_le_bytes());
        b[120..124].copy_from_slice(&self.detail.rights.to_le_bytes());
        b[124..132].copy_from_slice(&self.detail.status.to_le_bytes());
        b[132..140].copy_from_slice(&self.detail.selector.to_le_bytes());
        if let Some(descriptor) = self.detail.descriptor {
            b[140..144].copy_from_slice(&1u32.to_le_bytes());
            b[144..208].copy_from_slice(&descriptor);
        }
        let digest = Sha256::digest(&b[8..224]);
        b[224..].copy_from_slice(&digest);
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || b[..8] != MAGIC.to_le_bytes()
            || b[8..10] != 2u16.to_le_bytes()
            || b[10..12] != (BYTES as u16).to_le_bytes()
            || b[208..224].iter().any(|v| *v != 0)
            || Sha256::digest(&b[8..224])[..] != b[224..]
        {
            return None;
        }
        let u32at = |i| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let frontier = match u32at(12) {
            1 => Frontier::NativeAttempt,
            2 => Frontier::RequestEntered,
            3 => Frontier::CreationPath,
            4 => Frontier::InputProposal,
            5 => Frontier::BootInfoPrepare,
            6 => Frontier::BootInfoBind,
            7 => Frontier::CleanupCapacity,
            8 => Frontier::IoosEntered,
            9 => Frontier::BindingCleanup,
            10 => Frontier::ProjectionPrepare,
            11 => Frontier::LifecycleSeal,
            12 => Frontier::TargetWindowPrepare,
            13 => Frontier::PreparedValidation,
            14 => Frontier::CreatedTarget,
            15 => Frontier::IoosReturned,
            16 => Frontier::CleanupBound,
            17 => Frontier::ImageLoad,
            18 => Frontier::SchedulerPublication,
            19 => Frontier::LifecycleAvailability,
            20 => Frontier::LifecycleChannels,
            21 => Frontier::MmioPublication,
            22 => Frontier::BindingPublication,
            23 => Frontier::LifecyclePublication,
            24 => Frontier::CapabilityDelivery,
            25 => Frontier::MarkPrepared,
            26 => Frontier::SchedulerStage,
            27 => Frontier::AuthorityCommit,
            28 => Frontier::BootstrapPublication,
            _ => return None,
        };
        let response = match u32at(104) {
            0 if b[72..104].iter().all(|v| *v == 0) => None,
            1 if u32at(100) <= 1 => Some((b[72..96].try_into().ok()?, u32at(96), u32at(100) != 0)),
            _ => return None,
        };
        let kind = match u32at(108) {
            0 if b[112..208].iter().all(|v| *v == 0) => ReturnKind::None,
            1 => ReturnKind::KernelStatus,
            2 => ReturnKind::KernelUnknown,
            3 => ReturnKind::LibosError,
            _ => return None,
        };
        let detail = Detail {
            kind,
            operation: u32at(112),
            resource: u32at(116),
            rights: u32at(120),
            status: i64::from_le_bytes(b[124..132].try_into().ok()?),
            selector: u64::from_le_bytes(b[132..140].try_into().ok()?),
            descriptor: match u32at(140) {
                0 if b[144..208].iter().all(|v| *v == 0) => None,
                1 => Some(b[144..208].try_into().ok()?),
                _ => return None,
            },
        };
        if kind == ReturnKind::LibosError && !(1..=5).contains(&detail.status) {
            return None;
        }
        let r = Self {
            export_generation: u64::from_le_bytes(b[16..24].try_into().ok()?),
            export_identity: Digest256::from_bytes(b[24..56].try_into().ok()?),
            target_pid: u32at(56),
            error: u32at(60),
            request_sequence: u64::from_le_bytes(b[64..72].try_into().ok()?),
            frontier,
            response,
            detail,
        };
        (r.export_generation != 0
            && !r.export_identity.is_zero()
            && r.target_pid == crate::spawn_policy::DISPLAYOS_PID
            && r.request_sequence != 0
            && r.error <= 5)
            .then_some(r)
    }
}

/// One publication after the page's normal initialization and stage8. The
/// marker is released last; the immutable tail never reuses a sequence.
/// # Safety
/// `base` is a retained Root-writable receiver source page, not its peer page.
/// The caller is its sole writer and has completed normal DMA publication.
pub unsafe fn publish_once(base: usize, record: Record) -> bool {
    if base == 0
        || base % 4096 != 0
        || Record::decode(&record.encode()) != Some(record)
        || !(OFFSET..OFFSET + BYTES)
            .all(|i| unsafe { core::ptr::read_volatile((base + i) as *const u8) == 0 })
    {
        return false;
    }
    let b = record.encode();
    for (i, v) in b[8..].iter().enumerate() {
        unsafe {
            core::ptr::write_volatile((base + OFFSET + 8 + i) as *mut u8, *v);
        }
    }
    unsafe { &*((base + OFFSET) as *const core::sync::atomic::AtomicU64) }
        .store(MAGIC.to_le(), core::sync::atomic::Ordering::Release);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[repr(align(4096))]
    struct Page([u8; 4096]);
    fn record() -> Record {
        Record {
            export_generation: 7,
            export_identity: Digest256::from_bytes([9; 32]),
            target_pid: crate::spawn_policy::DISPLAYOS_PID,
            request_sequence: 3,
            frontier: Frontier::BootInfoBind,
            error: 2,
            response: Some(([4; 24], 8, false)),
            detail: Detail {
                kind: ReturnKind::KernelStatus,
                operation: 1,
                resource: 0xf000_0001,
                rights: 3,
                status: -abi::errno::EPERM as i64,
                selector: 0x336000000,
                descriptor: Some([8; 64]),
            },
        }
    }
    #[test]
    fn create_diagnostic_roundtrip_rejects_corruption_and_unpublished_body() {
        let r = record();
        for frontier in [
            Frontier::MarkPrepared,
            Frontier::SchedulerStage,
            Frontier::AuthorityCommit,
            Frontier::BootstrapPublication,
        ] {
            let next = Record { frontier, ..r };
            assert_eq!(Record::decode(&next.encode()), Some(next));
        }
        let mut b = r.encode();
        assert_eq!(Record::decode(&b), Some(r));
        assert!(Record::decode(&b[..160]).is_none());
        b[72] ^= 1;
        assert!(Record::decode(&b).is_none());
        let mut b = r.encode();
        b[..8].fill(0);
        assert!(Record::decode(&b).is_none());
        assert!(
            Record::decode(
                &Record {
                    target_pid: 99,
                    ..r
                }
                .encode()
            )
            .is_none()
        );
    }
    #[test]
    fn create_diagnostic_publishes_once_without_changing_rpc_or_normal_audit() {
        let mut p = Page([0; 4096]);
        p.0[..OFFSET].fill(17);
        let before = p.0;
        let r = record();
        assert!(unsafe { publish_once(p.0.as_mut_ptr() as usize, r) });
        assert_eq!(p.0[..OFFSET], before[..OFFSET]);
        assert_eq!(p.0[OFFSET + BYTES..], before[OFFSET + BYTES..]);
        assert_eq!(Record::decode(&p.0[OFFSET..OFFSET + BYTES]), Some(r));
        let frozen = p.0;
        assert!(!unsafe { publish_once(p.0.as_mut_ptr() as usize, r) });
        assert_eq!(p.0, frozen);
    }
}
