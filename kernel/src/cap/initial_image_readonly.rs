//! Private commitment captured from the real architecture BootInfo seal.
//! No caller digest or preview can construct a Creating publication owner.
use super::Capability;
use abi::proof::Digest256;
use alloc::vec::Vec;

pub(crate) fn preview(
    creator: u32,
    source: Capability,
    caps: &super::table::ExactCapabilityMutationAuthorityV1,
) -> Option<abi::initial_image_readonly::Preview> {
    if !abi::initial_image_readonly::Request::preview(source).canonical()
        || !caps.input_owned_by(creator, source)
    {
        return None;
    }
    let authority = caps.authority_for(source)?;
    let capability = super::sign_projection_with_pinned_authority(
        source,
        abi::capability::Rights::R.bits(),
        authority,
    )?;
    Some(abi::initial_image_readonly::Preview {
        version: 1,
        size: 32,
        flags: 0,
        capability,
        resource_incarnation: authority.incarnation,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Publication {
    Declared,
    Pending,
    Published(u64),
}
struct Declared {
    capability: Capability,
    publication: Publication,
}
pub(crate) struct SealedReadOnlyCapsV1 {
    pid: u32,
    root: u64,
    root_generation: u64,
    input_digest: Digest256,
    sealed_digest: Digest256,
    _receipt: crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
    declared: Vec<Declared>,
}
impl SealedReadOnlyCapsV1 {
    /// Architecture-only handoff: the caller still owns the real sealed
    /// allocation and verifies its physical bytes and exact RO/NX leaves.
    pub(crate) fn capture_sealed(
        pid: u32,
        root: u64,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
        input_digest: Digest256,
        mapping_digest: Digest256,
        shootdown: u64,
        receipt: crate::proc::bootinfo_seal::BootInfoSealReceiptV1,
        bytes: &[u8],
    ) -> Option<Self> {
        let sealed_digest = abi::bootinfo::bootinfo_content_digest_v1(bytes);
        if input_digest.is_zero()
            || !receipt.matches_exact(
                pid,
                root,
                root_generation,
                bootinfo_uva,
                page_count,
                sealed_digest,
                mapping_digest,
                shootdown,
            )
            || abi::bootinfo::validate_bootinfo_blob_structure_v1(bytes).is_err()
        {
            return None;
        }
        let header = unsafe {
            core::ptr::read_unaligned(bytes.as_ptr().cast::<abi::bootinfo::ExoAbiHeaderV1>())
        };
        let mut cursor = usize::from(header.header_len);
        let mut declared = Vec::new();
        while cursor < bytes.len() {
            let h = unsafe {
                core::ptr::read_unaligned(
                    bytes
                        .as_ptr()
                        .add(cursor)
                        .cast::<abi::bootinfo::BootRecordHeader>(),
                )
            };
            let start =
                cursor.checked_add(core::mem::size_of::<abi::bootinfo::BootRecordHeader>())?;
            let end = start.checked_add(h.len as usize)?;
            if h.record_type == abi::bootinfo::BOOTREC_END {
                break;
            }
            if h.record_type == abi::bootinfo::BOOTREC_CAP_ARRAY {
                for raw in bytes.get(start..end)?.chunks_exact(16) {
                    let cap =
                        unsafe { core::ptr::read_unaligned(raw.as_ptr().cast::<Capability>()) };
                    if cap.res_id != 0
                        && cap.res_id >> 28 == 0
                        && cap.rights == abi::capability::Rights::R.bits()
                    {
                        if cap.mac == 0
                            || declared.len() >= super::table::MAX_RESIDENT_CAPS_PER_PROC_V1
                        {
                            return None;
                        }
                        declared.try_reserve(1).ok()?;
                        declared.push(Declared {
                            capability: cap,
                            publication: Publication::Declared,
                        });
                    }
                }
            }
            cursor = end.checked_add(abi::bootinfo::BOOTINFO_ALIGN - 1)?
                & !(abi::bootinfo::BOOTINFO_ALIGN - 1);
        }
        declared.sort_unstable_by_key(|v| v.capability.res_id);
        if declared
            .windows(2)
            .any(|v| v[0].capability.res_id == v[1].capability.res_id)
        {
            return None;
        }
        Some(Self {
            pid,
            root,
            root_generation,
            input_digest,
            sealed_digest,
            _receipt: receipt,
            declared,
        })
    }
    pub(crate) fn matches_handoff(&self, pid: u32, root: u64) -> bool {
        self.pid == pid && self.root == root && self.root_generation != 0
    }
    pub(crate) fn sealed_digest(&self) -> Digest256 {
        self.sealed_digest
    }
    pub(crate) fn begin(
        &mut self,
        pid: u32,
        root: u64,
        input_digest: Digest256,
        cap: Capability,
    ) -> Option<usize> {
        if !self.matches_handoff(pid, root) || self.input_digest != input_digest {
            return None;
        }
        let resource = cap.res_id;
        let index = self
            .declared
            .binary_search_by_key(&resource, |v| v.capability.res_id)
            .ok()?;
        let entry = &mut self.declared[index];
        if entry.capability != cap || entry.publication != Publication::Declared {
            return None;
        }
        entry.publication = Publication::Pending;
        Some(index)
    }
    pub(crate) fn finish(&mut self, index: usize, publication_epoch: u64) -> bool {
        let Some(entry) = self.declared.get_mut(index) else {
            return false;
        };
        if publication_epoch == 0 || entry.publication != Publication::Pending {
            return false;
        }
        entry.publication = Publication::Published(publication_epoch);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn blob(cap: Capability) -> Vec<u8> {
        use abi::bootinfo::{BOOTINFO_ALIGN, BOOTREC_CAP_ARRAY, BOOTREC_END, BOOTREC_VERSION_V1};
        let header_len = core::mem::size_of::<abi::bootinfo::ExoAbiHeaderV1>()
            + abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 * 8;
        let mut b = alloc::vec![0u8;header_len+32];
        let total = b.len();
        b[..4].copy_from_slice(&abi::version::EXO_ABI_MAGIC.to_le_bytes());
        b[4..6].copy_from_slice(&abi::version::EXO_ABI_MAJOR.to_le_bytes());
        b[6..8].copy_from_slice(&abi::version::EXO_ABI_MINOR.to_le_bytes());
        b[8..10].copy_from_slice(&(header_len as u16).to_le_bytes());
        b[10] = abi::version::EXO_ABI_ARCH_AARCH64;
        b[11] = 1;
        b[12] = 64;
        b[13] = abi::version::EXO_ABI_CALLCONV_AAPCS64;
        b[14..16]
            .copy_from_slice(&(abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 as u16).to_le_bytes());
        b[20..24].copy_from_slice(&(total as u32).to_le_bytes());
        let o = header_len;
        b[o..o + 2].copy_from_slice(&BOOTREC_CAP_ARRAY.to_le_bytes());
        b[o + 2..o + 4].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
        b[o + 4..o + 8].copy_from_slice(&16u32.to_le_bytes());
        b[o + 8..o + 12].copy_from_slice(&cap.res_id.to_le_bytes());
        b[o + 12..o + 16].copy_from_slice(&cap.rights.to_le_bytes());
        b[o + 16..o + 24].copy_from_slice(&cap.mac.to_le_bytes());
        b[o + 24..o + 26].copy_from_slice(&BOOTREC_END.to_le_bytes());
        b[o + 26..o + 28].copy_from_slice(&BOOTREC_VERSION_V1.to_le_bytes());
        assert_eq!(total % BOOTINFO_ALIGN, 0);
        b
    }
    fn commitment() -> (SealedReadOnlyCapsV1, Capability) {
        let cap = Capability {
            res_id: 0x40001,
            rights: abi::capability::Rights::R.bits(),
            mac: 9,
        };
        let b = blob(cap);
        let digest = abi::bootinfo::bootinfo_content_digest_v1(&b);
        let receipt = crate::proc::bootinfo_seal::BootInfoSealReceiptV1::try_new(
            2,
            0x1000,
            7,
            0x300000000,
            1,
            digest,
            Digest256::from_bytes([3; 32]),
            11,
        )
        .unwrap();
        (
            SealedReadOnlyCapsV1::capture_sealed(
                2,
                0x1000,
                7,
                0x300000000,
                1,
                Digest256::from_bytes([2; 32]),
                Digest256::from_bytes([3; 32]),
                11,
                receipt,
                &b,
            )
            .unwrap(),
            cap,
        )
    }
    #[test]
    fn seal_commitment_model_rejects_changed_blob_and_keeps_distinct_input_digest() {
        let (mut owner, cap) = commitment();
        assert!(!owner.sealed_digest().is_zero());
        assert!(owner.begin(2, 0x1000, owner.sealed_digest(), cap).is_none());
        assert!(
            owner
                .begin(3, 0x1000, Digest256::from_bytes([2; 32]), cap)
                .is_none()
        );
        assert!(
            owner
                .begin(2, 0x2000, Digest256::from_bytes([2; 32]), cap)
                .is_none()
        );
        let mut wrong = cap;
        wrong.mac += 1;
        assert!(
            owner
                .begin(2, 0x1000, Digest256::from_bytes([2; 32]), wrong)
                .is_none()
        );
        let mut b = blob(cap);
        b[0] ^= 1;
        assert!(
            SealedReadOnlyCapsV1::capture_sealed(
                2,
                0x1000,
                7,
                0x300000000,
                1,
                Digest256::from_bytes([2; 32]),
                Digest256::from_bytes([3; 32]),
                11,
                owner._receipt,
                &b
            )
            .is_none()
        );
    }
    #[test]
    fn pending_and_published_subset_are_one_use_even_when_output_is_unknown() {
        let (mut owner, cap) = commitment();
        let input = Digest256::from_bytes([2; 32]);
        let index = owner.begin(2, 0x1000, input, cap).unwrap();
        assert!(owner.begin(2, 0x1000, input, cap).is_none());
        assert!(!owner.finish(index, 0));
        assert!(owner.finish(index, 8));
        assert!(owner.begin(2, 0x1000, input, cap).is_none());
        assert!(!owner.finish(index, 9));
    }
}
