use alloc::vec::Vec;
use core::mem::size_of;

use abi::bootinfo::{
    BOOTREC_CAP_ARRAY, BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1, BootRecordHeader, BootRecordIter,
    ExoAbiHeaderV1, validate_bootinfo_blob_structure_v1,
};
use abi::capability::CapToken;
use abi::proof::Digest256;
use abi::protected_endpoint::{
    PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1, PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
    PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1, ProducerIsolatedSpscBootGrantV1,
    ProducerIsolatedSpscLocalRoleV1, ProtectedEndpointRegionRoleV1,
    encode_producer_isolated_spsc_boot_grant_v1, producer_isolated_spsc_local_projection_digest_v1,
    protected_endpoint_eventtx_rights_are_exact_v1, protected_endpoint_region_rights_are_exact_v1,
};
use sha2::{Digest, Sha256};

use crate::cap::resid::ResId;

pub(crate) const BOOTINFO_SEAL_PAGE_SIZE_V1: u64 = 4096;
const BOOTINFO_CONTENT_DIGEST_DOMAIN_V1: &[u8] = b"kagiroi.bootinfo-seal.content.v1\0";
const BOOTINFO_PROTECTED_ENDPOINT_WRITE_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.bootinfo.protected-endpoint-write.v1\0";
const BOOTINFO_SEAL_BINDING_DIGEST_DOMAIN_V1: &[u8] = b"kagiroi.bootinfo-seal.binding.v1\0";
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "T1b retains the strong write-to-seal digest domain before the Phase 6 pair compositor becomes the production caller"
    )
)]
const PROTECTED_ENDPOINT_BOOTINFO_SEAL_BINDING_DIGEST_DOMAIN_V1: &[u8] =
    b"kagiroi.protected-endpoint.bootinfo-seal-binding.v1\0";
const PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1: usize = size_of::<CapToken>();
const PROTECTED_ENDPOINT_GRANT_BYTES_V1: usize = PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1 as usize;
const PROTECTED_ENDPOINT_CAP_COUNT_V1: usize = PRODUCER_ISOLATED_SPSC_TARGET_CAPS_PER_ENDPOINT_V1;

const _: [(); 16] = [(); PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1];
const _: [(); 160] = [(); PROTECTED_ENDPOINT_GRANT_BYTES_V1];
const _: [(); 6] = [(); PROTECTED_ENDPOINT_CAP_COUNT_V1];

/// Compute the exact digest consumed by both architecture BootInfo seals.
///
/// This helper does not grant mutation or sealing authority. Architecture
/// adapters still own the unpublished backing allocation and exact page-table
/// transition.
pub(crate) fn bootinfo_content_digest_bytes_v1(blob: &[u8]) -> Option<Digest256> {
    if blob.is_empty() || blob.len() > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 {
        return None;
    }
    let content_len = u64::try_from(blob.len()).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(BOOTINFO_CONTENT_DIGEST_DOMAIN_V1);
    hasher.update(content_len.to_le_bytes());
    hasher.update(blob);
    let digest = Digest256::from_bytes(hasher.finalize().into());
    (!digest.is_zero()).then_some(digest)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Compare every leaf of one 512-entry BootInfo table, including zero leaves
/// outside the sealed content. This comparison grants no mapping authority:
/// the architecture caller must retain and validate both actual owners before
/// supplying physical reads and its canonical RO/NX descriptor constructor.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn bootinfo_leaf_table_512_is_exact_v1(
    first: usize,
    page_count: u32,
    mut expected_leaf: impl FnMut(u32) -> Option<u64>,
    mut read_leaf: impl FnMut(usize) -> Option<u64>,
) -> bool {
    let Some(end) = first.checked_add(page_count as usize) else {
        return false;
    };
    if page_count == 0 || first >= 512 || end > 512 {
        return false;
    }
    for index in 0..512 {
        let expected = if (first..end).contains(&index) {
            let Some(descriptor) = expected_leaf((index - first) as u32) else {
                return false;
            };
            if descriptor == 0 {
                return false;
            }
            descriptor
        } else {
            0
        };
        if read_leaf(index) != Some(expected) {
            return false;
        }
    }
    true
}

pub(crate) fn published_abi_feature_words(
    arch_id: u8,
) -> [u64; abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1] {
    let words = abi::version::exo_abi_feature_words_for_arch(arch_id);
    #[cfg(all(target_arch = "aarch64", not(test)))]
    if arch_id == abi::version::EXO_ABI_ARCH_AARCH64 {
        let configured =
            abi::version::configured_feature_word(arch_id, cfg!(kagiroi_linux_personality_active));
        return [configured | crate::arch::aarch64::cpu::boot_el0_feature_word()];
    }
    words
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BootInfoProtectedEndpointWriteRejectV1 {
    InvalidIdentity,
    InvalidGrant,
    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86 maps root/storage loss to this typed rejection; AArch64 validates its allocation identity directly"
        )
    )]
    StorageInvalid,
    StructuralInvalid,
    MissingCapArray,
    MissingGrantRecord,
    GrantEntryOutOfRange,
    CapRangeInvalid,
    ReservationOccupied,
    ContentChanged,
    SnapshotAllocationFailed,
}

/// Exact target-local bytes to install into one unpublished BootInfo draft.
///
/// This is a copyable plan, not authority. Applying it still requires mutable
/// access held inside an unpublished architecture owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BootInfoProtectedEndpointWriteRequestV1 {
    full_pid: u32,
    grant_entry_index: u16,
    grant: ProducerIsolatedSpscBootGrantV1,
    ordered_tokens: [CapToken; PROTECTED_ENDPOINT_CAP_COUNT_V1],
}

impl BootInfoProtectedEndpointWriteRequestV1 {
    pub(crate) fn try_new(
        full_pid: u32,
        grant_entry_index: u16,
        grant: ProducerIsolatedSpscBootGrantV1,
        ordered_tokens: [CapToken; PROTECTED_ENDPOINT_CAP_COUNT_V1],
    ) -> Result<Self, BootInfoProtectedEndpointWriteRejectV1> {
        let ranges = protected_endpoint_grant_ranges_v1(grant);
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || grant.local_pid != full_pid
            || !abi::proc::exact_pid_identity_is_valid_v1(grant.peer_pid)
            || grant.peer_pid == full_pid
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidIdentity);
        }
        if grant.version != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1
            || grant.size != PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1
            || !matches!(
                grant.local_role,
                value if value == ProducerIsolatedSpscLocalRoleV1::Producer as u16
                    || value == ProducerIsolatedSpscLocalRoleV1::Consumer as u16
            )
            || grant.flags != 0
            || grant.endpoint_generation == 0
            || grant.local_window_uva == 0
            || grant.window_bytes == 0
            || grant.local_window_uva % BOOTINFO_SEAL_PAGE_SIZE_V1 != 0
            || grant.window_bytes % BOOTINFO_SEAL_PAGE_SIZE_V1 != 0
            || grant
                .local_window_uva
                .checked_add(grant.window_bytes)
                .is_none()
            || grant.endpoint_digest.is_zero()
            || grant.local_projection_digest.is_zero()
            || grant.reserved0 != [0; 8]
            || ranges.iter().enumerate().any(|(index, range)| {
                range.count != 1 || (index != 0 && ranges[index - 1].offset >= range.offset)
            })
            || !protected_endpoint_local_tokens_are_exact_v1(grant.local_role, &ordered_tokens)
            || producer_isolated_spsc_local_projection_digest_v1(grant, ordered_tokens)
                != grant.local_projection_digest
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::InvalidGrant);
        }
        Ok(Self {
            full_pid,
            grant_entry_index,
            grant,
            ordered_tokens,
        })
    }

    pub(crate) const fn full_pid(self) -> u32 {
        self.full_pid
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "T1b retains the canonical grant projection for the pending active runtime verifier"
        )
    )]
    pub(crate) const fn grant(self) -> ProducerIsolatedSpscBootGrantV1 {
        self.grant
    }

    #[cfg(test)]
    pub(crate) const fn grant_entry_index(self) -> u16 {
        self.grant_entry_index
    }

    #[cfg(test)]
    pub(crate) const fn ordered_tokens(self) -> [CapToken; PROTECTED_ENDPOINT_CAP_COUNT_V1] {
        self.ordered_tokens
    }
}

fn protected_endpoint_local_tokens_are_exact_v1(
    local_role: u16,
    ordered_tokens: &[CapToken; PROTECTED_ENDPOINT_CAP_COUNT_V1],
) -> bool {
    for (index, token) in ordered_tokens.iter().copied().enumerate() {
        let resource = ResId::new(token.res_id);
        if resource.payload() == 0
            || token.mac == 0
            || ordered_tokens[..index]
                .iter()
                .any(|prior| prior.res_id == token.res_id)
        {
            return false;
        }
        let exact = if index < 4 {
            resource.ty() == abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1
                && protected_endpoint_region_rights_are_exact_v1(
                    token.rights,
                    (index + 1) as u16,
                    local_role,
                )
        } else {
            let direction = if index == 4 {
                ProtectedEndpointRegionRoleV1::RequestData
            } else {
                ProtectedEndpointRegionRoleV1::ResponseData
            };
            resource.ty() == abi::capability::EVENT_TX_RESOURCE_TYPE_V1
                && protected_endpoint_eventtx_rights_are_exact_v1(
                    token.rights,
                    direction as u16,
                    local_role,
                )
        };
        if !exact {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BootInfoProtectedEndpointWriteReservationV1 {
    full_pid: u32,
    content_len: usize,
    grant_payload_offset: usize,
    grant_entry_index: u16,
    cap_payload_offset: usize,
    cap_offsets: [u32; PROTECTED_ENDPOINT_CAP_COUNT_V1],
    pre_content_digest: Digest256,
}

/// Mutation-zero result of locating and validating one fixed reservation.
#[must_use = "prepared BootInfo bytes must be written under unpublished storage custody"]
#[derive(Debug)]
pub(crate) struct PreparedBootInfoProtectedEndpointWriteV1 {
    request: BootInfoProtectedEndpointWriteRequestV1,
    reservation: BootInfoProtectedEndpointWriteReservationV1,
    snapshot: Vec<u8>,
}

/// Fixed preimage journal for the only seven byte ranges a protected endpoint
/// grant may change.
///
/// The journal is captured before `render_exact` mutates its private snapshot,
/// so architecture pair compositors need no allocation after the first live
/// BootInfo byte. It deliberately retains neither a whole-image duplicate nor
/// storage authority.
#[cfg_attr(
    all(not(test), target_arch = "x86_64"),
    allow(
        dead_code,
        reason = "Phase 5 retains the exact N=2 rollback journal until the Phase 6 production origin"
    )
)]
struct BootInfoProtectedEndpointWriteRollbackV1 {
    grant_offset: usize,
    grant_bytes: [u8; PROTECTED_ENDPOINT_GRANT_BYTES_V1],
    cap_offsets: [usize; PROTECTED_ENDPOINT_CAP_COUNT_V1],
    cap_bytes: [[u8; PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1]; PROTECTED_ENDPOINT_CAP_COUNT_V1],
}

#[must_use = "rendered BootInfo segments must be copied into the exact unpublished owner or discarded"]
pub(crate) struct RenderedBootInfoProtectedEndpointWriteV1 {
    request: BootInfoProtectedEndpointWriteRequestV1,
    reservation: BootInfoProtectedEndpointWriteReservationV1,
    snapshot: Vec<u8>,
    receipt: BootInfoProtectedEndpointWriteReceiptV1,
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "Phase 5 retains the exact N=2 rollback journal until the Phase 6 production origin"
        )
    )]
    rollback: BootInfoProtectedEndpointWriteRollbackV1,
}

/// Typed evidence that one exact grant and its six local tokens were read back
/// from a complete unpublished BootInfo image.
///
/// The receipt is not authority. A retained architecture seal owner must
/// revalidate its post-write content digest before a generation cohort can
/// consume it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BootInfoProtectedEndpointWriteReceiptV1 {
    full_pid: u32,
    content_len: usize,
    grant_entry_index: u16,
    cap_offsets: [u32; PROTECTED_ENDPOINT_CAP_COUNT_V1],
    endpoint_digest: Digest256,
    local_projection_digest: Digest256,
    pre_content_digest: Digest256,
    post_content_digest: Digest256,
    write_digest: Digest256,
}

impl BootInfoProtectedEndpointWriteReceiptV1 {
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "T1b keeps exact target identity evidence for pair-compositor diagnostics"
        )
    )]
    pub(crate) const fn full_pid(self) -> u32 {
        self.full_pid
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "T1b keeps exact whole-image length evidence for pair-compositor diagnostics"
        )
    )]
    pub(crate) const fn content_len(self) -> usize {
        self.content_len
    }

    pub(crate) const fn endpoint_digest(self) -> Digest256 {
        self.endpoint_digest
    }

    pub(crate) const fn local_projection_digest(self) -> Digest256 {
        self.local_projection_digest
    }

    pub(crate) const fn post_content_digest(self) -> Digest256 {
        self.post_content_digest
    }

    pub(crate) const fn write_digest(self) -> Digest256 {
        self.write_digest
    }

    pub(crate) fn matches_request_exact(
        self,
        request: BootInfoProtectedEndpointWriteRequestV1,
    ) -> bool {
        self.full_pid == request.full_pid
            && self.grant_entry_index == request.grant_entry_index
            && self.cap_offsets
                == protected_endpoint_grant_ranges_v1(request.grant).map(|range| range.offset)
            && self.endpoint_digest == request.grant.endpoint_digest
            && self.local_projection_digest == request.grant.local_projection_digest
            && !self.pre_content_digest.is_zero()
            && !self.post_content_digest.is_zero()
            && self.pre_content_digest != self.post_content_digest
            && !self.write_digest.is_zero()
    }

    #[cfg(test)]
    pub(crate) const fn grant_entry_index(self) -> u16 {
        self.grant_entry_index
    }

    #[cfg(test)]
    pub(crate) const fn cap_offsets(self) -> [u32; PROTECTED_ENDPOINT_CAP_COUNT_V1] {
        self.cap_offsets
    }

    #[cfg(test)]
    pub(crate) const fn pre_content_digest(self) -> Digest256 {
        self.pre_content_digest
    }
}

fn protected_endpoint_grant_ranges_v1(
    grant: ProducerIsolatedSpscBootGrantV1,
) -> [abi::bootinfo::BootCapRangeV1; PROTECTED_ENDPOINT_CAP_COUNT_V1] {
    [
        grant.request_data,
        grant.request_control,
        grant.response_data,
        grant.response_control,
        grant.request_eventtx,
        grant.response_eventtx,
    ]
}

fn protected_endpoint_reserved_grant_bytes_v1() -> [u8; PROTECTED_ENDPOINT_GRANT_BYTES_V1] {
    encode_producer_isolated_spsc_boot_grant_v1(ProducerIsolatedSpscBootGrantV1 {
        version: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
        size: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
        ..ProducerIsolatedSpscBootGrantV1::default()
    })
}

/// Build the canonical unpublished BootInfo preimage consumed by the N=2
/// initial-generation compositor.
///
/// The six capability slots and one grant entry are explicit zero/reserved
/// bytes.  Only the endpoint-bound pair writer may replace them before the
/// architecture seal.  This helper creates data only; it carries no mapping,
/// sealing, selector, or publication authority.
pub(crate) fn reserved_protected_endpoint_initial_bootinfo_draft_v1(
    arch_id: u8,
) -> Option<Vec<u8>> {
    if !matches!(
        arch_id,
        abi::version::EXO_ABI_ARCH_X86_64 | abi::version::EXO_ABI_ARCH_AARCH64
    ) {
        return None;
    }
    let callconv = match arch_id {
        abi::version::EXO_ABI_ARCH_X86_64 => abi::version::EXO_ABI_CALLCONV_SYSV64,
        abi::version::EXO_ABI_ARCH_AARCH64 => abi::version::EXO_ABI_CALLCONV_AAPCS64,
        _ => return None,
    };
    let feature_words = published_abi_feature_words(arch_id);
    let header_len = size_of::<ExoAbiHeaderV1>()
        .checked_add(feature_words.len().checked_mul(size_of::<u64>())?)?;
    let mut blob = Vec::new();
    blob.try_reserve_exact(
        header_len
            .checked_add(size_of::<BootRecordHeader>())?
            .checked_add(
                PROTECTED_ENDPOINT_CAP_COUNT_V1
                    .checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)?,
            )?
            .checked_add(size_of::<BootRecordHeader>())?
            .checked_add(PROTECTED_ENDPOINT_GRANT_BYTES_V1)?
            .checked_add(size_of::<BootRecordHeader>())?
            .checked_add(3 * abi::bootinfo::BOOTINFO_ALIGN)?,
    )
    .ok()?;
    blob.resize(header_len, 0);
    let mut push_record = |record_type: u16, payload: &[u8]| -> Option<()> {
        let header = BootRecordHeader {
            record_type,
            version: abi::bootinfo::BOOTREC_VERSION_V1,
            len: u32::try_from(payload.len()).ok()?,
        };
        let header_bytes = unsafe {
            core::slice::from_raw_parts(
                (&header as *const BootRecordHeader).cast::<u8>(),
                size_of::<BootRecordHeader>(),
            )
        };
        blob.extend_from_slice(header_bytes);
        blob.extend_from_slice(payload);
        let aligned = abi::bootinfo::align_up(blob.len(), abi::bootinfo::BOOTINFO_ALIGN);
        blob.resize(aligned, 0);
        Some(())
    };
    let empty_caps = [0u8; PROTECTED_ENDPOINT_CAP_COUNT_V1 * PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1];
    push_record(BOOTREC_CAP_ARRAY, &empty_caps)?;
    push_record(
        BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1,
        &protected_endpoint_reserved_grant_bytes_v1(),
    )?;
    push_record(abi::bootinfo::BOOTREC_END, &[])?;
    let header = ExoAbiHeaderV1 {
        magic: abi::version::EXO_ABI_MAGIC,
        abi_major: abi::version::EXO_ABI_MAJOR,
        abi_minor: abi::version::EXO_ABI_MINOR,
        header_len: u16::try_from(header_len).ok()?,
        arch_id,
        endian: abi::version::EXO_ABI_ENDIAN_LE,
        ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
        callconv,
        feature_bits_len: u16::try_from(feature_words.len()).ok()?,
        reserved0: 0,
        bootinfo_len: u32::try_from(blob.len()).ok()?,
    };
    unsafe {
        core::ptr::write_unaligned(blob.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
        core::ptr::copy_nonoverlapping(
            feature_words.as_ptr().cast::<u8>(),
            blob.as_mut_ptr().add(size_of::<ExoAbiHeaderV1>()),
            feature_words.len() * size_of::<u64>(),
        );
    }
    validate_bootinfo_blob_structure_v1(&blob).ok()?;
    Some(blob)
}

/// Data-only extension of the canonical pair preimage. The first six slots
/// remain reserved for the existing endpoint writer. IRQ tokens become usable
/// only after the installed member's separate actual CAP/RES publication.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) fn reserved_initial_bootinfo_with_firmware_irqs_v1(
    arch_id: u8,
    capabilities: &[CapToken],
    entries: &[abi::pci_irq::Entry],
    status: abi::pci_irq::DiscoveryStatus,
) -> Option<Vec<u8>> {
    if !status.valid()
        || status.source_owner != status.target_pid
        || usize::try_from(status.routed).ok()? != entries.len()
        || capabilities.len() > abi::pci_irq::MAX_ENTRIES
        || (entries.is_empty() != capabilities.is_empty())
        || (!entries.is_empty() && status.code != abi::pci_irq::DISCOVERY_READY)
        || capabilities.iter().enumerate().any(|(i, cap)| {
            cap.res_id >> 28 != 1
                || !(32..256).contains(&(cap.res_id & 0x0fff_ffff))
                || cap.rights != abi::pci_irq::RIGHTS
                || cap.mac == 0
                || capabilities[..i].iter().any(|old| old.res_id == cap.res_id)
                || !entries.iter().any(|entry| entry.capability == *cap)
        })
        || entries
            .iter()
            .any(|entry| !capabilities.contains(&entry.capability))
    {
        return None;
    }
    let irq_header = if entries.is_empty() {
        None
    } else {
        Some(abi::pci_irq::Header::new(
            status.source_owner,
            status.target_pid,
            1,
            status.firmware_digest,
            entries,
        )?)
    };
    let base = reserved_protected_endpoint_initial_bootinfo_draft_v1(arch_id)?;
    let mut header = unsafe { core::ptr::read_unaligned(base.as_ptr().cast::<ExoAbiHeaderV1>()) };
    let header_len = usize::from(header.header_len);
    let extra_len = capabilities
        .len()
        .checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)?
        .checked_add(
            entries
                .len()
                .checked_mul(size_of::<abi::pci_irq::Entry>())?,
        )?
        .checked_add(size_of::<abi::pci_irq::Header>())?
        .checked_add(size_of::<abi::pci_irq::DiscoveryStatus>())?
        .checked_add(3 * (size_of::<BootRecordHeader>() + abi::bootinfo::BOOTINFO_ALIGN))?;
    let capacity = base.len().checked_add(extra_len)?;
    if capacity > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 {
        return None;
    }
    let mut blob = Vec::new();
    blob.try_reserve_exact(capacity).ok()?;
    blob.extend_from_slice(&base[..header_len]);
    let mut push = |record_type: u16, payload: &[u8]| -> Option<()> {
        blob.extend_from_slice(&record_type.to_le_bytes());
        blob.extend_from_slice(&abi::bootinfo::BOOTREC_VERSION_V1.to_le_bytes());
        blob.extend_from_slice(&u32::try_from(payload.len()).ok()?.to_le_bytes());
        blob.extend_from_slice(payload);
        blob.resize(
            abi::bootinfo::align_up(blob.len(), abi::bootinfo::BOOTINFO_ALIGN),
            0,
        );
        Some(())
    };
    let records = &base[header_len..];
    let mut ended = false;
    for record in unsafe { BootRecordIter::new(records.as_ptr(), records.len()) } {
        match record.header.record_type {
            BOOTREC_CAP_ARRAY => {
                let mut caps = Vec::new();
                caps.try_reserve_exact(
                    record.payload.len().checked_add(
                        capabilities
                            .len()
                            .checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)?,
                    )?,
                )
                .ok()?;
                caps.extend_from_slice(record.payload);
                for cap in capabilities {
                    caps.extend_from_slice(&encode_cap_token_v1(*cap));
                }
                push(BOOTREC_CAP_ARRAY, &caps)?;
            }
            abi::bootinfo::BOOTREC_END => {
                if let Some(irq_header) = irq_header {
                    let mut payload = Vec::new();
                    payload
                        .try_reserve_exact(
                            size_of::<abi::pci_irq::Header>().checked_add(
                                entries
                                    .len()
                                    .checked_mul(size_of::<abi::pci_irq::Entry>())?,
                            )?,
                        )
                        .ok()?;
                    payload.extend_from_slice(unsafe {
                        core::slice::from_raw_parts(
                            (&irq_header as *const abi::pci_irq::Header).cast::<u8>(),
                            size_of::<abi::pci_irq::Header>(),
                        )
                    });
                    for entry in entries {
                        payload.extend_from_slice(unsafe {
                            core::slice::from_raw_parts(
                                (entry as *const abi::pci_irq::Entry).cast::<u8>(),
                                size_of::<abi::pci_irq::Entry>(),
                            )
                        });
                    }
                    push(abi::bootinfo::BOOTREC_PCI_IRQ_GRANTS_V1, &payload)?;
                }
                push(abi::bootinfo::BOOTREC_PCI_IRQ_DISCOVERY_V1, unsafe {
                    core::slice::from_raw_parts(
                        (&status as *const abi::pci_irq::DiscoveryStatus).cast::<u8>(),
                        size_of::<abi::pci_irq::DiscoveryStatus>(),
                    )
                })?;
                push(abi::bootinfo::BOOTREC_END, &[])?;
                ended = true;
                break;
            }
            record_type => push(record_type, record.payload)?,
        }
    }
    if !ended || blob.len() > abi::bootinfo::BOOTINFO_MAX_BYTES_V1 {
        return None;
    }
    header.bootinfo_len = u32::try_from(blob.len()).ok()?;
    unsafe { core::ptr::write_unaligned(blob.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header) };
    validate_bootinfo_blob_structure_v1(&blob).ok()?;
    Some(blob)
}

fn encode_cap_token_v1(token: CapToken) -> [u8; PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1] {
    let mut bytes = [0; PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1];
    bytes[0..4].copy_from_slice(&token.res_id.to_le_bytes());
    bytes[4..8].copy_from_slice(&token.rights.to_le_bytes());
    bytes[8..16].copy_from_slice(&token.mac.to_le_bytes());
    bytes
}

pub(crate) fn prepare_bootinfo_protected_endpoint_write_exact_v1(
    blob: &[u8],
    request: BootInfoProtectedEndpointWriteRequestV1,
) -> Result<PreparedBootInfoProtectedEndpointWriteV1, BootInfoProtectedEndpointWriteRejectV1> {
    validate_bootinfo_blob_structure_v1(blob)
        .map_err(|_| BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    let header = unsafe { core::ptr::read_unaligned(blob.as_ptr() as *const ExoAbiHeaderV1) };
    let records_offset = usize::from(header.header_len);
    let records_len = blob
        .len()
        .checked_sub(records_offset)
        .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    let mut cap_payload = None;
    let mut grant_payload = None;
    let records_base = unsafe { blob.as_ptr().add(records_offset) };
    for record in unsafe { BootRecordIter::new(records_base, records_len) } {
        let payload_offset = records_offset
            .checked_add(record.offset)
            .and_then(|offset| offset.checked_add(size_of::<BootRecordHeader>()))
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
        match record.header.record_type {
            BOOTREC_CAP_ARRAY => {
                if cap_payload
                    .replace((payload_offset, record.payload.len()))
                    .is_some()
                {
                    return Err(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid);
                }
            }
            BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1 => {
                if grant_payload
                    .replace((payload_offset, record.payload.len()))
                    .is_some()
                {
                    return Err(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid);
                }
            }
            _ => {}
        }
    }
    let (cap_payload_offset, cap_payload_len) =
        cap_payload.ok_or(BootInfoProtectedEndpointWriteRejectV1::MissingCapArray)?;
    let (grant_payload_offset, grant_payload_len) =
        grant_payload.ok_or(BootInfoProtectedEndpointWriteRejectV1::MissingGrantRecord)?;
    let grant_count = grant_payload_len
        .checked_div(PROTECTED_ENDPOINT_GRANT_BYTES_V1)
        .filter(|count| {
            *count != 0
                && count.checked_mul(PROTECTED_ENDPOINT_GRANT_BYTES_V1) == Some(grant_payload_len)
        })
        .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    let grant_index = usize::from(request.grant_entry_index);
    if grant_index >= grant_count {
        return Err(BootInfoProtectedEndpointWriteRejectV1::GrantEntryOutOfRange);
    }
    let cap_count = cap_payload_len
        .checked_div(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)
        .filter(|count| {
            count.checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1) == Some(cap_payload_len)
        })
        .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    let ranges = protected_endpoint_grant_ranges_v1(request.grant);
    if ranges.iter().any(|range| {
        usize::try_from(range.offset)
            .ok()
            .is_none_or(|offset| offset >= cap_count)
    }) {
        return Err(BootInfoProtectedEndpointWriteRejectV1::CapRangeInvalid);
    }
    let grant_offset = grant_payload_offset
        .checked_add(
            grant_index
                .checked_mul(PROTECTED_ENDPOINT_GRANT_BYTES_V1)
                .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?,
        )
        .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    let grant_end = grant_offset
        .checked_add(PROTECTED_ENDPOINT_GRANT_BYTES_V1)
        .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    if blob.get(grant_offset..grant_end) != Some(&protected_endpoint_reserved_grant_bytes_v1()) {
        return Err(BootInfoProtectedEndpointWriteRejectV1::ReservationOccupied);
    }
    for range in ranges {
        let cap_offset = cap_payload_offset
            .checked_add(
                usize::try_from(range.offset)
                    .ok()
                    .and_then(|offset| offset.checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1))
                    .ok_or(BootInfoProtectedEndpointWriteRejectV1::CapRangeInvalid)?,
            )
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::CapRangeInvalid)?;
        let cap_end = cap_offset
            .checked_add(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)
            .ok_or(BootInfoProtectedEndpointWriteRejectV1::CapRangeInvalid)?;
        if blob
            .get(cap_offset..cap_end)
            .is_none_or(|bytes| bytes.iter().any(|byte| *byte != 0))
        {
            return Err(BootInfoProtectedEndpointWriteRejectV1::ReservationOccupied);
        }
    }
    let pre_content_digest = bootinfo_content_digest_bytes_v1(blob)
        .ok_or(BootInfoProtectedEndpointWriteRejectV1::StructuralInvalid)?;
    let mut snapshot = Vec::new();
    snapshot
        .try_reserve_exact(blob.len())
        .map_err(|_| BootInfoProtectedEndpointWriteRejectV1::SnapshotAllocationFailed)?;
    snapshot.extend_from_slice(blob);
    Ok(PreparedBootInfoProtectedEndpointWriteV1 {
        request,
        reservation: BootInfoProtectedEndpointWriteReservationV1 {
            full_pid: request.full_pid,
            content_len: blob.len(),
            grant_payload_offset,
            grant_entry_index: request.grant_entry_index,
            cap_payload_offset,
            cap_offsets: ranges.map(|range| range.offset),
            pre_content_digest,
        },
        snapshot,
    })
}

impl PreparedBootInfoProtectedEndpointWriteV1 {
    /// Render only the preflighted 160-byte grant and six 16-byte capabilities
    /// into an owned snapshot.
    ///
    /// The returned value still has no mutation authority. Architecture code
    /// may copy only its fixed segments while retaining the unpublished
    /// storage/root owner, then must pass a fresh whole-image snapshot to
    /// `verify_readback_exact`.
    pub(crate) fn render_exact(mut self) -> RenderedBootInfoProtectedEndpointWriteV1 {
        let blob = self.snapshot.as_mut_slice();
        let grant_bytes = encode_producer_isolated_spsc_boot_grant_v1(self.request.grant);
        let grant_offset = self
            .reservation
            .grant_payload_offset
            .checked_add(
                usize::from(self.reservation.grant_entry_index)
                    .checked_mul(PROTECTED_ENDPOINT_GRANT_BYTES_V1)
                    .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop()),
            )
            .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop());
        let cap_offsets = self.reservation.cap_offsets.map(|cap_offset| {
            self.reservation
                .cap_payload_offset
                .checked_add(
                    usize::try_from(cap_offset)
                        .ok()
                        .and_then(|offset| {
                            offset.checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)
                        })
                        .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop()),
                )
                .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop())
        });
        let mut grant_rollback_bytes = [0; PROTECTED_ENDPOINT_GRANT_BYTES_V1];
        grant_rollback_bytes.copy_from_slice(
            blob.get(grant_offset..grant_offset + PROTECTED_ENDPOINT_GRANT_BYTES_V1)
                .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop()),
        );
        let cap_rollback_bytes = core::array::from_fn(|index| {
            let offset = cap_offsets[index];
            let mut bytes = [0; PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1];
            bytes.copy_from_slice(
                blob.get(offset..offset + PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)
                    .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop()),
            );
            bytes
        });
        blob[grant_offset..grant_offset + PROTECTED_ENDPOINT_GRANT_BYTES_V1]
            .copy_from_slice(&grant_bytes);
        for (byte_offset, token) in cap_offsets.into_iter().zip(self.request.ordered_tokens) {
            blob[byte_offset..byte_offset + PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1]
                .copy_from_slice(&encode_cap_token_v1(token));
        }
        if blob.get(grant_offset..grant_offset + PROTECTED_ENDPOINT_GRANT_BYTES_V1)
            != Some(grant_bytes.as_slice())
            || self
                .reservation
                .cap_offsets
                .into_iter()
                .zip(self.request.ordered_tokens)
                .any(|(cap_offset, token)| {
                    let byte_offset = self.reservation.cap_payload_offset
                        + usize::try_from(cap_offset).unwrap_or(usize::MAX)
                            * PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1;
                    blob.get(byte_offset..byte_offset + PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)
                        != Some(encode_cap_token_v1(token).as_slice())
                })
            || validate_bootinfo_blob_structure_v1(blob).is_err()
        {
            bootinfo_protected_endpoint_write_fail_stop();
        }
        let post_content_digest = bootinfo_content_digest_bytes_v1(blob)
            .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop());
        if post_content_digest == self.reservation.pre_content_digest {
            bootinfo_protected_endpoint_write_fail_stop();
        }
        let mut write = Sha256::new();
        write.update(BOOTINFO_PROTECTED_ENDPOINT_WRITE_DIGEST_DOMAIN_V1);
        write.update(self.request.full_pid.to_le_bytes());
        write.update((self.reservation.content_len as u64).to_le_bytes());
        write.update(self.request.grant_entry_index.to_le_bytes());
        write.update((self.reservation.grant_payload_offset as u64).to_le_bytes());
        write.update((self.reservation.cap_payload_offset as u64).to_le_bytes());
        for offset in self.reservation.cap_offsets {
            write.update(offset.to_le_bytes());
        }
        write.update(grant_bytes);
        for token in self.request.ordered_tokens {
            write.update(encode_cap_token_v1(token));
        }
        write.update(self.reservation.pre_content_digest.as_bytes());
        write.update(post_content_digest.as_bytes());
        let write_digest = Digest256::from_bytes(write.finalize().into());
        if write_digest.is_zero() {
            bootinfo_protected_endpoint_write_fail_stop();
        }
        let receipt = BootInfoProtectedEndpointWriteReceiptV1 {
            full_pid: self.request.full_pid,
            content_len: self.reservation.content_len,
            grant_entry_index: self.request.grant_entry_index,
            cap_offsets: self.reservation.cap_offsets,
            endpoint_digest: self.request.grant.endpoint_digest,
            local_projection_digest: self.request.grant.local_projection_digest,
            pre_content_digest: self.reservation.pre_content_digest,
            post_content_digest,
            write_digest,
        };
        RenderedBootInfoProtectedEndpointWriteV1 {
            request: self.request,
            reservation: self.reservation,
            snapshot: self.snapshot,
            receipt,
            rollback: BootInfoProtectedEndpointWriteRollbackV1 {
                grant_offset,
                grant_bytes: grant_rollback_bytes,
                cap_offsets,
                cap_bytes: cap_rollback_bytes,
            },
        }
    }
}

impl RenderedBootInfoProtectedEndpointWriteV1 {
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "AArch64 rechecks the rendered PID against its allocation owner; x86 retains the full generation identity in its prepared root-bound plan"
        )
    )]
    pub(crate) const fn full_pid(&self) -> u32 {
        self.request.full_pid
    }

    pub(crate) const fn content_len(&self) -> usize {
        self.reservation.content_len
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86 binds its prevalidated root snapshot explicitly; AArch64 revalidates through the owned allocation bytes"
        )
    )]
    pub(crate) const fn pre_content_digest(&self) -> Digest256 {
        self.reservation.pre_content_digest
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86 checks the streaming post-write digest explicitly; AArch64 verifies whole-image readback through the rendered receipt"
        )
    )]
    pub(crate) const fn post_content_digest(&self) -> Digest256 {
        self.receipt.post_content_digest
    }

    pub(crate) fn preimage_matches_exact(&self, snapshot: &[u8]) -> bool {
        snapshot.len() == self.reservation.content_len
            && validate_bootinfo_blob_structure_v1(snapshot).is_ok()
            && bootinfo_content_digest_bytes_v1(snapshot)
                == Some(self.reservation.pre_content_digest)
    }

    pub(crate) fn grant_write_exact(&self) -> (usize, [u8; PROTECTED_ENDPOINT_GRANT_BYTES_V1]) {
        let offset = self
            .reservation
            .grant_payload_offset
            .checked_add(
                usize::from(self.reservation.grant_entry_index)
                    .checked_mul(PROTECTED_ENDPOINT_GRANT_BYTES_V1)
                    .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop()),
            )
            .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop());
        (
            offset,
            encode_producer_isolated_spsc_boot_grant_v1(self.request.grant),
        )
    }

    pub(crate) fn cap_writes_exact(
        &self,
    ) -> [(usize, [u8; PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1]); PROTECTED_ENDPOINT_CAP_COUNT_V1]
    {
        core::array::from_fn(|index| {
            let offset = self
                .reservation
                .cap_payload_offset
                .checked_add(
                    usize::try_from(self.reservation.cap_offsets[index])
                        .ok()
                        .and_then(|offset| {
                            offset.checked_mul(PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1)
                        })
                        .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop()),
                )
                .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop());
            (
                offset,
                encode_cap_token_v1(self.request.ordered_tokens[index]),
            )
        })
    }

    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "Phase 5 retains the exact N=2 grant rollback until the Phase 6 production origin"
        )
    )]
    pub(crate) fn grant_rollback_exact(&self) -> (usize, [u8; PROTECTED_ENDPOINT_GRANT_BYTES_V1]) {
        (self.rollback.grant_offset, self.rollback.grant_bytes)
    }

    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "Phase 5 retains the exact N=2 capability rollback until the Phase 6 production origin"
        )
    )]
    pub(crate) fn cap_rollbacks_exact(
        &self,
    ) -> [(usize, [u8; PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1]); PROTECTED_ENDPOINT_CAP_COUNT_V1]
    {
        core::array::from_fn(|index| {
            (
                self.rollback.cap_offsets[index],
                self.rollback.cap_bytes[index],
            )
        })
    }

    /// Apply only the fixed seven segments to one contiguous unpublished
    /// BootInfo allocation.
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "Phase 5 retains the exact N=2 contiguous apply harness until the Phase 6 production origin"
        )
    )]
    pub(crate) fn apply_to_contiguous_snapshot_exact(
        &self,
        snapshot: &mut [u8],
    ) -> Option<BootInfoProtectedEndpointWriteReceiptV1> {
        if !self.preimage_matches_exact(snapshot) {
            return None;
        }
        let (grant_offset, grant_bytes) = self.grant_write_exact();
        let cap_writes = self.cap_writes_exact();
        if snapshot
            .get(grant_offset..grant_offset + grant_bytes.len())
            .is_none()
            || cap_writes
                .iter()
                .any(|(offset, bytes)| snapshot.get(*offset..*offset + bytes.len()).is_none())
        {
            return None;
        }
        snapshot[grant_offset..grant_offset + grant_bytes.len()].copy_from_slice(&grant_bytes);
        for (offset, token_bytes) in cap_writes {
            snapshot[offset..offset + token_bytes.len()].copy_from_slice(&token_bytes);
        }
        let receipt = self
            .verify_readback_exact(snapshot)
            .unwrap_or_else(|| bootinfo_protected_endpoint_write_fail_stop());
        if receipt != self.receipt {
            bootinfo_protected_endpoint_write_fail_stop();
        }
        Some(receipt)
    }

    /// Restore the fixed seven segments in reverse effect order and verify the
    /// complete original image digest. A false result means the caller must
    /// retain custody and fail-stop; it must not report a retryable rollback.
    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "Phase 5 retains the exact N=2 contiguous rollback until the Phase 6 production origin"
        )
    )]
    pub(crate) fn rollback_contiguous_snapshot_exact(&self, snapshot: &mut [u8]) -> bool {
        if self.verify_readback_exact(snapshot) != Some(self.receipt) {
            return false;
        }
        let (grant_offset, grant_bytes) = self.grant_rollback_exact();
        let cap_rollbacks = self.cap_rollbacks_exact();
        if snapshot
            .get(grant_offset..grant_offset + grant_bytes.len())
            .is_none()
            || cap_rollbacks
                .iter()
                .any(|(offset, bytes)| snapshot.get(*offset..*offset + bytes.len()).is_none())
        {
            return false;
        }
        for (offset, token_bytes) in cap_rollbacks.into_iter().rev() {
            snapshot[offset..offset + token_bytes.len()].copy_from_slice(&token_bytes);
        }
        snapshot[grant_offset..grant_offset + grant_bytes.len()].copy_from_slice(&grant_bytes);
        if !self.rollback_preimage_matches_exact(snapshot) {
            bootinfo_protected_endpoint_write_fail_stop();
        }
        true
    }

    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "Phase 5 retains the exact N=2 rollback verifier until the Phase 6 production origin"
        )
    )]
    pub(crate) fn rollback_preimage_matches_exact(&self, snapshot: &[u8]) -> bool {
        self.preimage_matches_exact(snapshot)
            && snapshot.get(
                self.rollback.grant_offset
                    ..self.rollback.grant_offset + self.rollback.grant_bytes.len(),
            ) == Some(self.rollback.grant_bytes.as_slice())
            && self
                .rollback
                .cap_offsets
                .iter()
                .copied()
                .zip(self.rollback.cap_bytes.iter())
                .all(|(offset, expected)| {
                    snapshot.get(offset..offset + expected.len()) == Some(expected.as_slice())
                })
    }

    pub(crate) const fn receipt(&self) -> BootInfoProtectedEndpointWriteReceiptV1 {
        self.receipt
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86 streams exact page chunks after its first write; AArch64 owns one directly addressable allocation snapshot"
        )
    )]
    pub(crate) fn expected_snapshot_chunk_exact(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        self.snapshot.get(offset..end)
    }

    #[cfg_attr(
        all(not(test), target_arch = "x86_64"),
        allow(
            dead_code,
            reason = "AArch64 verifies one contiguous whole-image readback; x86 performs allocation-free page-stream readback after its first write"
        )
    )]
    pub(crate) fn verify_readback_exact(
        &self,
        snapshot: &[u8],
    ) -> Option<BootInfoProtectedEndpointWriteReceiptV1> {
        (snapshot == self.snapshot.as_slice()
            && validate_bootinfo_blob_structure_v1(snapshot).is_ok()
            && bootinfo_content_digest_bytes_v1(snapshot) == Some(self.receipt.post_content_digest)
            && self.receipt.matches_request_exact(self.request))
        .then_some(self.receipt)
    }
}

#[cold]
#[track_caller]
fn bootinfo_protected_endpoint_write_fail_stop() -> ! {
    #[cfg(test)]
    panic!("protected endpoint BootInfo write/readback invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::BootinfoEndpointWrite,
        &[],
    );
}

#[cfg(any(target_arch = "aarch64", test))]
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum ExactLeafPrefixApplyErrorV1<InstallError> {
    InstallRejected {
        error: InstallError,
        rolled_back_count: u32,
    },
    RollbackInvariant,
}

/// Apply one exact, contiguous leaf prefix and reverse every installed leaf
/// when any later install is rejected.
///
/// Architecture adapters supply the descriptor CAS operations. The helper
/// owns only the order invariant, so it neither interprets page-table policy
/// nor turns a failed rollback into a retryable result.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn apply_exact_leaf_prefix_v1<InstallError>(
    page_count: u32,
    mut install: impl FnMut(u32) -> Result<(), InstallError>,
    mut rollback: impl FnMut(u32) -> bool,
) -> Result<(), ExactLeafPrefixApplyErrorV1<InstallError>> {
    let mut installed = 0u32;
    while installed < page_count {
        match install(installed) {
            Ok(()) => installed += 1,
            Err(error) => {
                let rolled_back_count = installed;
                while installed != 0 {
                    installed -= 1;
                    if !rollback(installed) {
                        return Err(ExactLeafPrefixApplyErrorV1::RollbackInvariant);
                    }
                }
                return Err(ExactLeafPrefixApplyErrorV1::InstallRejected {
                    error,
                    rolled_back_count,
                });
            }
        }
    }
    Ok(())
}

#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn rollback_exact_leaf_prefix_v1(
    page_count: u32,
    mut rollback: impl FnMut(u32) -> bool,
) -> bool {
    let mut remaining = page_count;
    while remaining != 0 {
        remaining -= 1;
        if !rollback(remaining) {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(
    dead_code,
    reason = "the shared rejection vocabulary is constructed by different architecture adapters"
)]
pub(crate) enum BootInfoSealRejectV1 {
    InvalidIdentity,
    InvalidRange,
    StructuralInvalid,
    MappingMismatch,
    PermissionMismatch,
    DigestMismatch,
    ContentChanged,
    MutationFailed,
    ReceiptInvalid,
}

/// Architecture-neutral identity of one exact unpublished BootInfo seal.
///
/// The architecture adapter owns descriptor mutation and readback. This value
/// can only be created after the adapter has verified the exact full PID/root
/// generation, page-aligned range, content digest, mapping receipt digest, and
/// a non-zero shootdown sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BootInfoSealReceiptV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    bootinfo_uva: u64,
    page_count: u32,
    content_digest: Digest256,
    mapping_receipt_digest: Digest256,
    shootdown_sequence: u64,
}

impl BootInfoSealReceiptV1 {
    pub(crate) fn try_new(
        full_pid: u32,
        root: u64,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
        content_digest: Digest256,
        mapping_receipt_digest: Digest256,
        shootdown_sequence: u64,
    ) -> Result<Self, BootInfoSealRejectV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(full_pid)
            || root == 0
            || root % BOOTINFO_SEAL_PAGE_SIZE_V1 != 0
            || root_generation == 0
            || bootinfo_uva == 0
        {
            return Err(BootInfoSealRejectV1::InvalidIdentity);
        }
        if bootinfo_uva % BOOTINFO_SEAL_PAGE_SIZE_V1 != 0
            || page_count == 0
            || u64::from(page_count)
                .checked_mul(BOOTINFO_SEAL_PAGE_SIZE_V1)
                .and_then(|byte_len| bootinfo_uva.checked_add(byte_len))
                .is_none()
        {
            return Err(BootInfoSealRejectV1::InvalidRange);
        }
        if content_digest.is_zero() || mapping_receipt_digest.is_zero() {
            return Err(BootInfoSealRejectV1::DigestMismatch);
        }
        if shootdown_sequence == 0 {
            return Err(BootInfoSealRejectV1::ReceiptInvalid);
        }
        Ok(Self {
            full_pid,
            root,
            root_generation,
            bootinfo_uva,
            page_count,
            content_digest,
            mapping_receipt_digest,
            shootdown_sequence,
        })
    }

    pub(crate) fn is_valid_for_process_range(
        &self,
        full_pid: u32,
        root: u64,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
    ) -> bool {
        self.full_pid == full_pid
            && self.is_valid_for_root_range(root, root_generation, bootinfo_uva, page_count)
    }

    fn is_valid_for_root_range(
        &self,
        root: u64,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
    ) -> bool {
        root != 0
            && root % BOOTINFO_SEAL_PAGE_SIZE_V1 == 0
            && self.root == root
            && root_generation != 0
            && self.root_generation == root_generation
            && self.bootinfo_uva == bootinfo_uva
            && self.page_count == page_count
            && !self.content_digest.is_zero()
            && !self.mapping_receipt_digest.is_zero()
            && self.shootdown_sequence != 0
    }

    pub(crate) fn matches_exact(
        &self,
        full_pid: u32,
        root: u64,
        root_generation: u64,
        bootinfo_uva: u64,
        page_count: u32,
        content_digest: Digest256,
        mapping_receipt_digest: Digest256,
        shootdown_sequence: u64,
    ) -> bool {
        self.is_valid_for_process_range(full_pid, root, root_generation, bootinfo_uva, page_count)
            && self.content_digest == content_digest
            && self.mapping_receipt_digest == mapping_receipt_digest
            && self.shootdown_sequence == shootdown_sequence
    }

    fn binding_exact(
        self,
        content_len: usize,
        bootinfo_seal_digest: [u8; 32],
    ) -> Option<BootInfoSealBindingV1> {
        let content_len_u64 = u64::try_from(content_len).ok()?;
        let expected_page_count = content_len_u64
            .checked_add(BOOTINFO_SEAL_PAGE_SIZE_V1 - 1)?
            .checked_div(BOOTINFO_SEAL_PAGE_SIZE_V1)
            .and_then(|count| u32::try_from(count).ok())?;
        if content_len == 0
            || content_len > abi::bootinfo::BOOTINFO_MAX_BYTES_V1
            || expected_page_count != self.page_count
            || bootinfo_seal_digest == [0; 32]
        {
            return None;
        }
        let mut hasher = Sha256::new();
        hasher.update(BOOTINFO_SEAL_BINDING_DIGEST_DOMAIN_V1);
        hasher.update(self.full_pid.to_le_bytes());
        hasher.update(self.root.to_le_bytes());
        hasher.update(self.root_generation.to_le_bytes());
        hasher.update(self.bootinfo_uva.to_le_bytes());
        hasher.update(self.page_count.to_le_bytes());
        hasher.update(content_len_u64.to_le_bytes());
        hasher.update(self.content_digest.as_bytes());
        hasher.update(self.mapping_receipt_digest.as_bytes());
        hasher.update(self.shootdown_sequence.to_le_bytes());
        hasher.update(bootinfo_seal_digest);
        let binding_digest: [u8; 32] = hasher.finalize().into();
        (binding_digest != [0; 32]).then_some(BootInfoSealBindingV1 {
            full_pid: self.full_pid,
            root: self.root,
            root_generation: self.root_generation,
            bootinfo_uva: self.bootinfo_uva,
            page_count: self.page_count,
            content_len,
            content_digest: self.content_digest,
            mapping_receipt_digest: self.mapping_receipt_digest,
            shootdown_sequence: self.shootdown_sequence,
            bootinfo_seal_digest,
            binding_digest,
        })
    }
}

mod bootinfo_seal_binding_source_seal {
    pub(super) trait Sealed {}

    #[cfg(all(target_arch = "aarch64", not(test)))]
    impl Sealed for crate::arch::aarch64::paging::UnpublishedBootInfoSealOwnerV1 {}

    #[cfg(all(target_arch = "x86_64", not(test)))]
    impl Sealed for crate::arch::x86_64::paging::BootInfoSealedUnpublishedPageTableRootV1 {}
}

/// Architecture owners expose seal parts only while their move-only custody
/// remains live. The private supertrait prevents a copied receipt or caller
/// scalar from becoming a binding source.
#[allow(private_bounds)]
pub(crate) trait BootInfoSealBindingSourceV1:
    bootinfo_seal_binding_source_seal::Sealed
{
    fn retained_bootinfo_seal_parts_exact(
        &self,
        full_pid: u32,
        root: u64,
        root_generation: u64,
    ) -> Option<(BootInfoSealReceiptV1, usize, [u8; 32])>;
}

pub(crate) fn bootinfo_seal_binding_from_retained_source_exact_v1<
    Source: BootInfoSealBindingSourceV1,
>(
    source: &Source,
    full_pid: u32,
    root: u64,
    root_generation: u64,
) -> Option<BootInfoSealBindingV1> {
    let (receipt, content_len, bootinfo_seal_digest) =
        source.retained_bootinfo_seal_parts_exact(full_pid, root, root_generation)?;
    let binding = receipt.binding_exact(content_len, bootinfo_seal_digest)?;
    binding
        .matches_identity_exact(full_pid, root, root_generation)
        .then_some(binding)
}

/// Read-only exact seal evidence re-derived from a retained architecture owner.
///
/// The value is deliberately copyable evidence, not seal or page-table
/// authority. Cohort preparation must compare it with the same retained owner
/// again before the sole selector CAS.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BootInfoSealBindingV1 {
    full_pid: u32,
    root: u64,
    root_generation: u64,
    bootinfo_uva: u64,
    page_count: u32,
    content_len: usize,
    content_digest: Digest256,
    mapping_receipt_digest: Digest256,
    shootdown_sequence: u64,
    bootinfo_seal_digest: [u8; 32],
    binding_digest: [u8; 32],
}

impl BootInfoSealBindingV1 {
    pub(crate) const fn full_pid(self) -> u32 {
        self.full_pid
    }

    pub(crate) const fn root(self) -> u64 {
        self.root
    }

    pub(crate) const fn root_generation(self) -> u64 {
        self.root_generation
    }

    pub(crate) const fn bootinfo_seal_digest(self) -> [u8; 32] {
        self.bootinfo_seal_digest
    }

    pub(crate) fn matches_identity_exact(
        self,
        full_pid: u32,
        root: u64,
        root_generation: u64,
    ) -> bool {
        self.full_pid == full_pid
            && self.root == root
            && self.root_generation == root_generation
            && self.bootinfo_uva != 0
            && self.page_count != 0
            && self.content_len != 0
            && !self.content_digest.is_zero()
            && !self.mapping_receipt_digest.is_zero()
            && self.shootdown_sequence != 0
            && self.bootinfo_seal_digest != [0; 32]
            && self.binding_digest != [0; 32]
    }

    pub(crate) fn matches_write_receipt_exact(
        self,
        receipt: BootInfoProtectedEndpointWriteReceiptV1,
    ) -> bool {
        self.matches_identity_exact(self.full_pid, self.root, self.root_generation)
            && receipt.full_pid == self.full_pid
            && receipt.content_len == self.content_len
            && receipt.post_content_digest == self.content_digest
            && !receipt.write_digest.is_zero()
    }
}

/// Exact correlation of one retained architecture seal with the fixed
/// protected-endpoint bytes written into that same unpublished BootInfo.
///
/// The only constructor below re-derives the seal from a private-sealed,
/// move-only architecture owner and compares the whole-content digest with the
/// write receipt in the same call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProtectedEndpointBootInfoSealBindingV1 {
    write_receipt: BootInfoProtectedEndpointWriteReceiptV1,
    seal_binding: BootInfoSealBindingV1,
    binding_digest: [u8; 32],
}

impl ProtectedEndpointBootInfoSealBindingV1 {
    pub(crate) const fn write_receipt(self) -> BootInfoProtectedEndpointWriteReceiptV1 {
        self.write_receipt
    }

    pub(crate) const fn seal_binding(self) -> BootInfoSealBindingV1 {
        self.seal_binding
    }

    pub(crate) const fn bootinfo_seal_digest(self) -> [u8; 32] {
        self.seal_binding.bootinfo_seal_digest
    }

    pub(crate) const fn binding_digest(self) -> [u8; 32] {
        self.binding_digest
    }
}

#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "T1b strong binding is consumed by the pending Phase 6 exact pair compositor"
    )
)]
pub(crate) fn bind_protected_endpoint_write_to_retained_seal_exact_v1<
    Source: BootInfoSealBindingSourceV1,
>(
    source: &Source,
    full_pid: u32,
    root: u64,
    root_generation: u64,
    write_receipt: BootInfoProtectedEndpointWriteReceiptV1,
) -> Option<ProtectedEndpointBootInfoSealBindingV1> {
    let seal_binding = bootinfo_seal_binding_from_retained_source_exact_v1(
        source,
        full_pid,
        root,
        root_generation,
    )?;
    if write_receipt.full_pid != full_pid
        || !seal_binding.matches_write_receipt_exact(write_receipt)
    {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(PROTECTED_ENDPOINT_BOOTINFO_SEAL_BINDING_DIGEST_DOMAIN_V1);
    hasher.update(write_receipt.write_digest.as_bytes());
    hasher.update(seal_binding.binding_digest);
    hasher.update(seal_binding.bootinfo_seal_digest);
    let binding_digest: [u8; 32] = hasher.finalize().into();
    (binding_digest != [0; 32]).then_some(ProtectedEndpointBootInfoSealBindingV1 {
        write_receipt,
        seal_binding,
        binding_digest,
    })
}

/// Bind both target-local writes to the two retained architecture seals as one
/// mutation-free pair preflight.
///
/// No endpoint state changes until this function returns both bindings. A
/// missing, stale, mixed, or duplicated side therefore leaves the caller
/// holding all generation and endpoint rollback custody.
#[cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "Phase 5 exposes the exact pair preflight before the Phase 6 lifecycle profile becomes its production origin"
    )
)]
pub(crate) fn bind_protected_endpoint_write_pair_to_retained_seals_exact_v1<
    Source: BootInfoSealBindingSourceV1,
>(
    sources: [&Source; 2],
    identities: [crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1; 2],
    write_receipts: [BootInfoProtectedEndpointWriteReceiptV1; 2],
) -> Option<[ProtectedEndpointBootInfoSealBindingV1; 2]> {
    if identities[0] == identities[1]
        || identities[0].full_pid() == identities[1].full_pid()
        || identities[0].root() == identities[1].root()
        || write_receipts[0].endpoint_digest != write_receipts[1].endpoint_digest
        || write_receipts[0].local_projection_digest == write_receipts[1].local_projection_digest
        || write_receipts[0].write_digest == write_receipts[1].write_digest
        || write_receipts[0].post_content_digest == write_receipts[1].post_content_digest
    {
        return None;
    }
    let bindings: [Option<ProtectedEndpointBootInfoSealBindingV1>; 2] =
        core::array::from_fn(|index| {
            bind_protected_endpoint_write_to_retained_seal_exact_v1(
                sources[index],
                identities[index].full_pid(),
                identities[index].root(),
                identities[index].root_generation(),
                write_receipts[index],
            )
        });
    let bindings = [bindings[0]?, bindings[1]?];
    (bindings[0].binding_digest != bindings[1].binding_digest).then_some(bindings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;
    use std::cell::RefCell;
    const FULL_PID: u32 = 2;
    const ROOT: u64 = 0x4000;
    const ROOT_GENERATION: u64 = 7;
    const BOOTINFO_UVA: u64 = 0x2000_0100_0000;

    const PAGE_COUNT: u32 = 2;
    const CONTENT: Digest256 = Digest256::from_bytes([0x11; 32]);
    const MAPPING: Digest256 = Digest256::from_bytes([0x22; 32]);
    const SHOOTDOWN: u64 = 9;

    fn readonly_nx_leaf(ordinal: u32) -> Option<u64> {
        // Exact expected bytes model the architecture constructor's RO/NX
        // leaves. Real physical custody is tested separately in production.
        Some((0x4000 + u64::from(ordinal) * 4096) | (3 << 6) | (1 << 53) | (1 << 54) | 3)
    }

    #[test]
    fn bootinfo_leaf_comparison_reads_all_512_entries_and_requires_outside_zero() {
        let mut leaves = [0u64; 512];
        leaves[8] = readonly_nx_leaf(0).unwrap();
        leaves[9] = readonly_nx_leaf(1).unwrap();
        let reads = std::cell::Cell::new(0);
        assert!(bootinfo_leaf_table_512_is_exact_v1(
            8,
            2,
            readonly_nx_leaf,
            |i| {
                reads.set(reads.get() + 1);
                Some(leaves[i])
            }
        ));
        assert_eq!(reads.get(), 512);
        for index in [0, 7, 10, 511] {
            let mut changed = leaves;
            changed[index] = readonly_nx_leaf(0).unwrap();
            assert!(!bootinfo_leaf_table_512_is_exact_v1(
                8,
                2,
                readonly_nx_leaf,
                |i| Some(changed[i])
            ));
        }
        let mut full = [0u64; 512];
        for (i, leaf) in full.iter_mut().enumerate() {
            *leaf = readonly_nx_leaf(i as u32).unwrap();
        }
        assert!(bootinfo_leaf_table_512_is_exact_v1(
            0,
            512,
            readonly_nx_leaf,
            |i| Some(full[i])
        ));
    }

    #[test]
    fn bootinfo_leaf_comparison_rejects_writable_executable_or_foreign_physical_leaf() {
        let mut leaves = [0u64; 512];
        leaves[8] = readonly_nx_leaf(0).unwrap();
        for descriptor in [
            leaves[8] ^ (1 << 7),
            leaves[8] & !(1 << 54),
            leaves[8] ^ 4096,
        ] {
            let mut changed = leaves;
            changed[8] = descriptor;
            assert!(!bootinfo_leaf_table_512_is_exact_v1(
                8,
                1,
                readonly_nx_leaf,
                |i| Some(changed[i])
            ));
        }
    }

    #[test]
    fn bootinfo_leaf_comparison_rejects_invalid_bounds_and_unreadable_or_missing_leaf() {
        for (first, count) in [(0, 0), (0, 513), (512, 1), (511, 2), (usize::MAX, 1)] {
            let reads = std::cell::Cell::new(0);
            assert!(!bootinfo_leaf_table_512_is_exact_v1(
                first,
                count,
                readonly_nx_leaf,
                |_| {
                    reads.set(reads.get() + 1);
                    Some(0)
                }
            ));
            assert_eq!(reads.get(), 0);
        }
        for missing in [0, 8, 511] {
            assert!(!bootinfo_leaf_table_512_is_exact_v1(
                8,
                1,
                readonly_nx_leaf,
                |i| {
                    if i == missing {
                        None
                    } else if i == 8 {
                        readonly_nx_leaf(0)
                    } else {
                        Some(0)
                    }
                }
            ));
        }
        assert!(!bootinfo_leaf_table_512_is_exact_v1(
            8,
            1,
            |_| None,
            |_| Some(0)
        ));
        assert!(!bootinfo_leaf_table_512_is_exact_v1(
            8,
            1,
            |_| Some(0),
            |_| Some(0)
        ));
    }

    struct TestRetainedBootInfoSealSourceV1 {
        receipt: BootInfoSealReceiptV1,
        content_len: usize,
        bootinfo_seal_digest: [u8; 32],
        active: bool,
    }

    impl bootinfo_seal_binding_source_seal::Sealed for TestRetainedBootInfoSealSourceV1 {}

    impl BootInfoSealBindingSourceV1 for TestRetainedBootInfoSealSourceV1 {
        fn retained_bootinfo_seal_parts_exact(
            &self,
            full_pid: u32,
            root: u64,
            root_generation: u64,
        ) -> Option<(BootInfoSealReceiptV1, usize, [u8; 32])> {
            (self.active
                && self.receipt.full_pid == full_pid
                && self.receipt.root == root
                && self.receipt.root_generation == root_generation)
                .then_some((self.receipt, self.content_len, self.bootinfo_seal_digest))
        }
    }

    fn push_record(blob: &mut Vec<u8>, record_type: u16, payload: &[u8]) {
        blob.extend_from_slice(&record_type.to_le_bytes());
        blob.extend_from_slice(&abi::bootinfo::BOOTREC_VERSION_V1.to_le_bytes());
        blob.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        blob.extend_from_slice(payload);
        let aligned = abi::bootinfo::align_up(blob.len(), abi::bootinfo::BOOTINFO_ALIGN);
        blob.resize(aligned, 0);
    }

    fn protected_endpoint_bootinfo_blob(include_caps: bool, include_grants: bool) -> Vec<u8> {
        let header_len = size_of::<ExoAbiHeaderV1>()
            + abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1 * size_of::<u64>();
        let mut blob = vec![0; header_len];
        if include_caps {
            push_record(
                &mut blob,
                BOOTREC_CAP_ARRAY,
                &vec![0; 12 * PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1],
            );
        }
        if include_grants {
            let placeholder = protected_endpoint_reserved_grant_bytes_v1();
            let mut grants = Vec::new();
            grants.extend_from_slice(&placeholder);
            grants.extend_from_slice(&placeholder);
            push_record(&mut blob, BOOTREC_PRODUCER_ISOLATED_SPSC_GRANTS_V1, &grants);
        }
        push_record(&mut blob, abi::bootinfo::BOOTREC_END, &[]);
        let header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: u16::try_from(header_len).expect("header length"),
            arch_id: abi::version::EXO_ABI_ARCH_X86_64,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
            callconv: abi::version::EXO_ABI_CALLCONV_SYSV64,
            feature_bits_len: u16::try_from(abi::version::EXO_ABI_FEATURE_WORD_COUNT_V1)
                .expect("feature word count"),
            reserved0: 0,
            bootinfo_len: u32::try_from(blob.len()).expect("BootInfo length"),
        };
        unsafe {
            core::ptr::write_unaligned(blob.as_mut_ptr().cast::<ExoAbiHeaderV1>(), header);
        }
        validate_bootinfo_blob_structure_v1(&blob).expect("valid reserved BootInfo draft");
        blob
    }

    fn native_irq_fixture() -> (
        [CapToken; 1],
        [abi::pci_irq::Entry; 2],
        abi::pci_irq::DiscoveryStatus,
    ) {
        // Data-only codec fixture; these bytes supply no actual CAP/RES authority.
        let cap = CapToken {
            res_id: 0x1000_0024,
            rights: abi::pci_irq::RIGHTS,
            mac: 0x1234,
        };
        let first = abi::pci_irq::Entry {
            endpoint: 24,
            intid: 36,
            trigger: 4,
            controller: 1,
            bus: 0,
            device: 3,
            function: 0,
            pin: 1,
            vendor_id: 0x1af4,
            device_id: 0x1052,
            capability: cap,
        };
        let second = abi::pci_irq::Entry {
            endpoint: 32,
            device: 4,
            ..first
        };
        let status = abi::pci_irq::DiscoveryStatus {
            version: 1,
            size: 56,
            code: abi::pci_irq::DISCOVERY_READY,
            source_owner: 1,
            target_pid: 1,
            discovered: 2,
            routed: 2,
            firmware_digest: Digest256([3; 32]),
        };
        ([cap], [first, second], status)
    }

    #[test]
    fn native_irq_draft_survives_actual_reserved_endpoint_writer() {
        let (caps, entries, status) = native_irq_fixture();
        let mut draft = reserved_initial_bootinfo_with_firmware_irqs_v1(
            abi::version::EXO_ABI_ARCH_AARCH64,
            &caps,
            &entries,
            status,
        )
        .unwrap();
        let preimage = draft.clone();
        let header = unsafe { core::ptr::read_unaligned(draft.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let offset = usize::from(header.header_len);
        let records =
            unsafe { BootRecordIter::new(draft.as_ptr().add(offset), draft.len() - offset) }
                .collect::<Vec<_>>();
        let irq_cap_offset = records[0].payload.as_ptr() as usize - draft.as_ptr() as usize + 96;
        let irq_records_offset = offset + records[2].offset;
        let request = protected_endpoint_write_request_for(
            1,
            3,
            ProducerIsolatedSpscLocalRoleV1::Consumer,
            0,
            0,
            1,
        );
        let rendered = prepare_bootinfo_protected_endpoint_write_exact_v1(&draft, request)
            .unwrap()
            .render_exact();
        apply_rendered_write_to_test_snapshot(&mut draft, &rendered);
        assert!(
            rendered
                .verify_readback_exact(&draft)
                .unwrap()
                .matches_request_exact(request)
        );
        assert_eq!(draft.len(), preimage.len());
        assert_eq!(
            &draft[irq_cap_offset..irq_cap_offset + 16],
            &encode_cap_token_v1(caps[0])
        );
        assert_eq!(
            &draft[irq_records_offset..],
            &preimage[irq_records_offset..]
        );
        assert_ne!(draft, preimage);
        validate_bootinfo_blob_structure_v1(&draft).unwrap();
    }

    #[test]
    fn native_irq_draft_rejects_foreign_extra_and_conflicting_cap_sets() {
        let (caps, entries, status) = native_irq_fixture();
        let build = |caps: &[CapToken], entries: &[abi::pci_irq::Entry], status| {
            reserved_initial_bootinfo_with_firmware_irqs_v1(
                abi::version::EXO_ABI_ARCH_AARCH64,
                caps,
                entries,
                status,
            )
        };
        assert!(build(&[caps[0], caps[0]], &entries, status).is_none());
        let mut foreign = status;
        foreign.target_pid = 2;
        assert!(build(&caps, &entries, foreign).is_none());
        let mut wrong = caps;
        wrong[0].rights |= abi::capability::Rights::W.bits();
        assert!(build(&wrong, &entries, status).is_none());
        let extra = CapToken {
            res_id: 0x1000_0025,
            ..caps[0]
        };
        assert!(build(&[caps[0], extra], &entries, status).is_none());
        let mut conflict = entries;
        conflict[1].trigger = 1;
        assert!(build(&caps, &conflict, status).is_none());
        let mut wrong_count = status;
        wrong_count.routed = 1;
        assert!(build(&caps, &entries, wrong_count).is_none());
    }

    fn protected_endpoint_write_request_for(
        full_pid: u32,
        peer_pid: u32,
        local_role: ProducerIsolatedSpscLocalRoleV1,
        grant_entry_index: u16,
        cap_base: u32,
        resource_base: u32,
    ) -> BootInfoProtectedEndpointWriteRequestV1 {
        let local_role = local_role as u16;
        let resources = [
            ResId::make(
                abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                resource_base,
            ),
            ResId::make(
                abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                resource_base + 1,
            ),
            ResId::make(
                abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                resource_base + 2,
            ),
            ResId::make(
                abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
                resource_base + 3,
            ),
            ResId::make(
                abi::capability::EVENT_TX_RESOURCE_TYPE_V1,
                resource_base + 4,
            ),
            ResId::make(
                abi::capability::EVENT_TX_RESOURCE_TYPE_V1,
                resource_base + 5,
            ),
        ];
        let tokens = core::array::from_fn(|index| {
            let rights = if index < 4 {
                abi::protected_endpoint::protected_endpoint_region_rights_v1(
                    (index + 1) as u16,
                    local_role,
                )
                .expect("region rights")
            } else {
                let direction = if index == 4 {
                    ProtectedEndpointRegionRoleV1::RequestData
                } else {
                    ProtectedEndpointRegionRoleV1::ResponseData
                };
                abi::protected_endpoint::protected_endpoint_eventtx_rights_v1(
                    direction as u16,
                    local_role,
                )
                .expect("event rights")
            };
            CapToken {
                res_id: resources[index].0,
                rights,
                mac: 0xA000_0000_0000_0000
                    | (u64::from(full_pid) << 16)
                    | u64::try_from(index + 1).expect("token ordinal"),
            }
        });
        let ranges: [abi::bootinfo::BootCapRangeV1; PROTECTED_ENDPOINT_CAP_COUNT_V1] =
            core::array::from_fn(|index| abi::bootinfo::BootCapRangeV1 {
                offset: cap_base + index as u32,
                count: 1,
            });
        let mut grant = ProducerIsolatedSpscBootGrantV1 {
            version: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_VERSION_V1,
            size: PRODUCER_ISOLATED_SPSC_BOOT_GRANT_SIZE_V1,
            local_role,
            flags: 0,
            endpoint_generation: 19,
            local_pid: full_pid,
            peer_pid,
            local_window_uva: 0x3000_0000 + u64::from(grant_entry_index) * 0x0100_0000,
            window_bytes: 0x0100_0000,
            request_data: ranges[0],
            request_control: ranges[1],
            response_data: ranges[2],
            response_control: ranges[3],
            request_eventtx: ranges[4],
            response_eventtx: ranges[5],
            endpoint_digest: Digest256::from_bytes([0x44; 32]),
            local_projection_digest: Digest256::zero(),
            reserved0: [0; 8],
        };
        grant.local_projection_digest =
            producer_isolated_spsc_local_projection_digest_v1(grant, tokens);
        BootInfoProtectedEndpointWriteRequestV1::try_new(full_pid, grant_entry_index, grant, tokens)
            .expect("valid exact write request")
    }

    fn protected_endpoint_write_request(cap_base: u32) -> BootInfoProtectedEndpointWriteRequestV1 {
        protected_endpoint_write_request_for(
            FULL_PID,
            3,
            ProducerIsolatedSpscLocalRoleV1::Producer,
            1,
            cap_base,
            1,
        )
    }

    #[test]
    fn receipt_binds_every_exact_seal_identity_field() {
        let receipt = BootInfoSealReceiptV1::try_new(
            FULL_PID,
            ROOT,
            ROOT_GENERATION,
            BOOTINFO_UVA,
            PAGE_COUNT,
            CONTENT,
            MAPPING,
            SHOOTDOWN,
        )
        .expect("valid exact seal receipt");
        assert!(receipt.matches_exact(
            FULL_PID,
            ROOT,
            ROOT_GENERATION,
            BOOTINFO_UVA,
            PAGE_COUNT,
            CONTENT,
            MAPPING,
            SHOOTDOWN,
        ));
        assert!(!receipt.matches_exact(
            FULL_PID,
            ROOT + BOOTINFO_SEAL_PAGE_SIZE_V1,
            ROOT_GENERATION,
            BOOTINFO_UVA,
            PAGE_COUNT,
            CONTENT,
            MAPPING,
            SHOOTDOWN,
        ));
        assert!(!receipt.matches_exact(
            FULL_PID,
            ROOT,
            ROOT_GENERATION + 1,
            BOOTINFO_UVA,
            PAGE_COUNT,
            CONTENT,
            MAPPING,
            SHOOTDOWN,
        ));
        assert!(!receipt.matches_exact(
            FULL_PID,
            ROOT,
            ROOT_GENERATION,
            BOOTINFO_UVA,
            PAGE_COUNT,
            Digest256::from_bytes([0x33; 32]),
            MAPPING,
            SHOOTDOWN,
        ));
    }

    fn apply_rendered_write_to_test_snapshot(
        blob: &mut [u8],
        rendered: &RenderedBootInfoProtectedEndpointWriteV1,
    ) {
        assert_eq!(
            rendered.apply_to_contiguous_snapshot_exact(blob),
            Some(rendered.receipt())
        );
    }

    #[test]
    fn producer_isolated_spsc_t1b_fixed_writer_changes_only_reserved_grant_and_six_caps() {
        let mut blob = protected_endpoint_bootinfo_blob(true, true);
        let preimage = blob.clone();
        let request = protected_endpoint_write_request(3);
        let prepared = prepare_bootinfo_protected_endpoint_write_exact_v1(&blob, request)
            .expect("mutation-zero reservation preflight");
        let rendered = prepared.render_exact();
        assert_eq!(rendered.full_pid(), FULL_PID);
        assert_eq!(rendered.content_len(), blob.len());
        assert_eq!(
            rendered.pre_content_digest(),
            bootinfo_content_digest_bytes_v1(&blob).expect("preimage digest")
        );
        assert_ne!(
            rendered.pre_content_digest(),
            rendered.post_content_digest()
        );
        let mut expected = preimage.clone();
        let (grant_offset, grant_bytes) = rendered.grant_write_exact();
        let (grant_rollback_offset, grant_rollback_bytes) = rendered.grant_rollback_exact();
        assert_eq!(grant_rollback_offset, grant_offset);
        assert_eq!(
            grant_rollback_bytes.as_slice(),
            &preimage[grant_offset..grant_offset + grant_rollback_bytes.len()]
        );
        expected[grant_offset..grant_offset + grant_bytes.len()].copy_from_slice(&grant_bytes);
        let cap_writes = rendered.cap_writes_exact();
        let cap_rollbacks = rendered.cap_rollbacks_exact();
        for ((offset, token_bytes), (rollback_offset, rollback_bytes)) in
            cap_writes.into_iter().zip(cap_rollbacks)
        {
            assert_eq!(rollback_offset, offset);
            assert_eq!(
                rollback_bytes.as_slice(),
                &preimage[offset..offset + rollback_bytes.len()]
            );
            expected[offset..offset + token_bytes.len()].copy_from_slice(&token_bytes);
        }
        apply_rendered_write_to_test_snapshot(&mut blob, &rendered);
        assert_eq!(blob, expected);
        assert_eq!(
            rendered.expected_snapshot_chunk_exact(0, blob.len()),
            Some(blob.as_slice())
        );
        let receipt = rendered
            .verify_readback_exact(&blob)
            .expect("whole-image exact readback");
        assert!(receipt.matches_request_exact(request));
        assert_eq!(rendered.receipt(), receipt);
        assert_eq!(receipt.full_pid(), FULL_PID);
        assert_eq!(receipt.content_len(), blob.len());
        assert_eq!(receipt.grant_entry_index(), 1);
        assert_eq!(receipt.cap_offsets(), [3, 4, 5, 6, 7, 8]);
        assert_eq!(receipt.endpoint_digest(), request.grant().endpoint_digest);
        assert_eq!(
            receipt.local_projection_digest(),
            request.grant().local_projection_digest
        );
        assert_ne!(receipt.pre_content_digest(), receipt.post_content_digest());
        assert_ne!(receipt.write_digest(), Digest256::zero());
        validate_bootinfo_blob_structure_v1(&blob).expect("post-write structural validity");

        let mut rolled_back = blob.clone();
        assert!(rendered.rollback_contiguous_snapshot_exact(&mut rolled_back));
        assert_eq!(rolled_back, preimage);
        assert!(rendered.rollback_preimage_matches_exact(&rolled_back));

        let mut drifted = blob.clone();
        drifted[size_of::<ExoAbiHeaderV1>()] ^= 1;
        let drifted_before_rollback = drifted.clone();
        assert!(!rendered.rollback_contiguous_snapshot_exact(&mut drifted));
        assert_eq!(
            drifted, drifted_before_rollback,
            "tampered postimage must not be overwritten into a false rollback"
        );
        assert_ne!(drifted, preimage);
    }

    #[test]
    fn producer_isolated_spsc_t1b_preflight_rejects_missing_or_occupied_reservations_without_mutation()
     {
        let request = protected_endpoint_write_request(3);
        for (mut blob, expected) in [
            (
                protected_endpoint_bootinfo_blob(false, true),
                BootInfoProtectedEndpointWriteRejectV1::MissingCapArray,
            ),
            (
                protected_endpoint_bootinfo_blob(true, false),
                BootInfoProtectedEndpointWriteRejectV1::MissingGrantRecord,
            ),
        ] {
            let before = blob.clone();
            assert_eq!(
                prepare_bootinfo_protected_endpoint_write_exact_v1(&blob, request)
                    .expect_err("missing reservation must reject"),
                expected
            );
            assert_eq!(blob, before);
            blob.clear();
        }

        let mut occupied_grant = protected_endpoint_bootinfo_blob(true, true);
        let reservation =
            prepare_bootinfo_protected_endpoint_write_exact_v1(&occupied_grant, request)
                .expect("reservation")
                .reservation;
        let grant_offset = reservation.grant_payload_offset
            + usize::from(reservation.grant_entry_index) * PROTECTED_ENDPOINT_GRANT_BYTES_V1;
        occupied_grant[grant_offset + 4] = 1;
        let before = occupied_grant.clone();
        assert_eq!(
            prepare_bootinfo_protected_endpoint_write_exact_v1(&occupied_grant, request)
                .expect_err("occupied grant must reject"),
            BootInfoProtectedEndpointWriteRejectV1::ReservationOccupied
        );
        assert_eq!(occupied_grant, before);

        let mut occupied_cap = protected_endpoint_bootinfo_blob(true, true);
        let reservation =
            prepare_bootinfo_protected_endpoint_write_exact_v1(&occupied_cap, request)
                .expect("reservation")
                .reservation;
        let cap_offset = reservation.cap_payload_offset
            + usize::try_from(reservation.cap_offsets[0]).expect("cap offset")
                * PROTECTED_ENDPOINT_CAP_TOKEN_BYTES_V1;
        occupied_cap[cap_offset] = 1;
        let before = occupied_cap.clone();
        assert_eq!(
            prepare_bootinfo_protected_endpoint_write_exact_v1(&occupied_cap, request)
                .expect_err("occupied cap must reject"),
            BootInfoProtectedEndpointWriteRejectV1::ReservationOccupied
        );
        assert_eq!(occupied_cap, before);
    }

    #[test]
    fn producer_isolated_spsc_t1b_rendered_write_rejects_preimage_drift_and_readback_drift() {
        let mut blob = protected_endpoint_bootinfo_blob(true, true);
        let request = protected_endpoint_write_request(3);
        let rendered = prepare_bootinfo_protected_endpoint_write_exact_v1(&blob, request)
            .expect("preflight")
            .render_exact();
        let feature_byte = size_of::<ExoAbiHeaderV1>();
        blob[feature_byte] ^= 1;
        assert!(!rendered.preimage_matches_exact(&blob));
        assert!(rendered.verify_readback_exact(&blob).is_none());

        blob[feature_byte] ^= 1;
        apply_rendered_write_to_test_snapshot(&mut blob, &rendered);
        assert!(rendered.verify_readback_exact(&blob).is_some());
        blob[feature_byte] ^= 1;
        assert!(rendered.verify_readback_exact(&blob).is_none());
    }

    #[test]
    fn producer_isolated_spsc_t1b_request_rejects_wrong_range_type_rights_and_digest() {
        assert_ne!(
            BootInfoProtectedEndpointWriteRejectV1::StorageInvalid,
            BootInfoProtectedEndpointWriteRejectV1::ContentChanged,
            "storage custody loss and byte drift remain distinct"
        );
        let valid = protected_endpoint_write_request(3);
        let mut grant = valid.grant();
        grant.response_eventtx.offset = grant.request_eventtx.offset;
        assert_eq!(
            BootInfoProtectedEndpointWriteRequestV1::try_new(
                valid.full_pid(),
                valid.grant_entry_index(),
                grant,
                valid.ordered_tokens(),
            ),
            Err(BootInfoProtectedEndpointWriteRejectV1::InvalidGrant)
        );

        let mut tokens = valid.ordered_tokens();
        tokens[0].rights ^= 1;
        let mut grant = valid.grant();
        grant.local_projection_digest =
            producer_isolated_spsc_local_projection_digest_v1(grant, tokens);
        assert_eq!(
            BootInfoProtectedEndpointWriteRequestV1::try_new(
                valid.full_pid(),
                valid.grant_entry_index(),
                grant,
                tokens,
            ),
            Err(BootInfoProtectedEndpointWriteRejectV1::InvalidGrant)
        );

        let mut tokens = valid.ordered_tokens();
        tokens[5].res_id = ResId::make(abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1, 9).0;
        let mut grant = valid.grant();
        grant.local_projection_digest =
            producer_isolated_spsc_local_projection_digest_v1(grant, tokens);
        assert_eq!(
            BootInfoProtectedEndpointWriteRequestV1::try_new(
                valid.full_pid(),
                valid.grant_entry_index(),
                grant,
                tokens,
            ),
            Err(BootInfoProtectedEndpointWriteRejectV1::InvalidGrant)
        );

        let mut grant = valid.grant();
        grant.local_projection_digest = Digest256::from_bytes([0x99; 32]);
        assert_eq!(
            BootInfoProtectedEndpointWriteRequestV1::try_new(
                valid.full_pid(),
                valid.grant_entry_index(),
                grant,
                valid.ordered_tokens(),
            ),
            Err(BootInfoProtectedEndpointWriteRejectV1::InvalidGrant)
        );
    }

    #[test]
    fn producer_isolated_spsc_t1b_pair_binding_is_atomic_and_rejects_mixed_or_missing_seals() {
        let identities = [
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                FULL_PID,
                ROOT,
                ROOT_GENERATION,
                u64::from(FULL_PID),
            )
            .expect("producer identity"),
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                3,
                ROOT + 0x4000,
                ROOT_GENERATION + 1,
                3,
            )
            .expect("consumer identity"),
        ];
        let requests = [
            protected_endpoint_write_request_for(
                identities[0].full_pid(),
                identities[1].full_pid(),
                ProducerIsolatedSpscLocalRoleV1::Producer,
                0,
                0,
                1,
            ),
            protected_endpoint_write_request_for(
                identities[1].full_pid(),
                identities[0].full_pid(),
                ProducerIsolatedSpscLocalRoleV1::Consumer,
                1,
                6,
                1,
            ),
        ];
        let mut blobs = [
            protected_endpoint_bootinfo_blob(true, true),
            protected_endpoint_bootinfo_blob(true, true),
        ];
        let rendered = [
            prepare_bootinfo_protected_endpoint_write_exact_v1(&blobs[0], requests[0])
                .expect("producer preflight")
                .render_exact(),
            prepare_bootinfo_protected_endpoint_write_exact_v1(&blobs[1], requests[1])
                .expect("consumer preflight")
                .render_exact(),
        ];
        apply_rendered_write_to_test_snapshot(&mut blobs[0], &rendered[0]);
        apply_rendered_write_to_test_snapshot(&mut blobs[1], &rendered[1]);
        let writes = [
            rendered[0]
                .verify_readback_exact(&blobs[0])
                .expect("producer write"),
            rendered[1]
                .verify_readback_exact(&blobs[1])
                .expect("consumer write"),
        ];
        assert_eq!(writes[0].endpoint_digest(), writes[1].endpoint_digest());
        assert_ne!(
            writes[0].local_projection_digest(),
            writes[1].local_projection_digest()
        );
        let seals = [
            BootInfoSealReceiptV1::try_new(
                identities[0].full_pid(),
                identities[0].root(),
                identities[0].root_generation(),
                BOOTINFO_UVA,
                1,
                writes[0].post_content_digest(),
                Digest256::from_bytes([0x31; 32]),
                31,
            )
            .expect("producer seal"),
            BootInfoSealReceiptV1::try_new(
                identities[1].full_pid(),
                identities[1].root(),
                identities[1].root_generation(),
                BOOTINFO_UVA,
                1,
                writes[1].post_content_digest(),
                Digest256::from_bytes([0x32; 32]),
                32,
            )
            .expect("consumer seal"),
        ];
        let sources = [
            TestRetainedBootInfoSealSourceV1 {
                receipt: seals[0],
                content_len: blobs[0].len(),
                bootinfo_seal_digest: [0x71; 32],
                active: true,
            },
            TestRetainedBootInfoSealSourceV1 {
                receipt: seals[1],
                content_len: blobs[1].len(),
                bootinfo_seal_digest: [0x72; 32],
                active: true,
            },
        ];
        let bindings = bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
            [&sources[0], &sources[1]],
            identities,
            writes,
        )
        .expect("both exact retained seals");
        assert_ne!(bindings[0].binding_digest(), bindings[1].binding_digest());
        assert!(bindings.iter().enumerate().all(|(index, binding)| {
            binding.seal_binding().matches_identity_exact(
                identities[index].full_pid(),
                identities[index].root(),
                identities[index].root_generation(),
            )
        }));

        assert!(
            bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
                [&sources[1], &sources[0]],
                identities,
                writes,
            )
            .is_none(),
            "cross-run/mixed retained seals must not partially bind"
        );
        let mut other_content = seals[1];
        other_content.content_digest = Digest256::from_bytes([0x77; 32]);
        let other_content = TestRetainedBootInfoSealSourceV1 {
            receipt: other_content,
            ..sources[1]
        };
        assert!(
            bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
                [&sources[0], &other_content],
                identities,
                writes,
            )
            .is_none(),
            "a seal over other content must not bind the written content"
        );
        let inactive_second = TestRetainedBootInfoSealSourceV1 {
            receipt: seals[1],
            content_len: blobs[1].len(),
            bootinfo_seal_digest: [0x72; 32],
            active: false,
        };
        assert!(
            bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
                [&sources[0], &inactive_second],
                identities,
                writes,
            )
            .is_none(),
            "one missing retained seal must reject the complete pair"
        );
        assert!(
            bind_protected_endpoint_write_pair_to_retained_seals_exact_v1(
                [&sources[0], &sources[1]],
                [identities[0], identities[0]],
                writes,
            )
            .is_none(),
            "duplicate participants must reject before endpoint state changes"
        );
    }

    #[test]
    fn nth_leaf_install_failure_rolls_back_only_the_exact_prefix_in_reverse() {
        for fail_at in 0..4u32 {
            let leaves = RefCell::new([0xaa, 0, 0, 0, 0, 0xbb]);
            let mut rollback_order = [u32::MAX; 4];
            let mut rollback_count = 0usize;

            let result = apply_exact_leaf_prefix_v1(
                4,
                |page_index| {
                    if page_index == fail_at {
                        return Err(page_index);
                    }
                    leaves.borrow_mut()[1 + page_index as usize] = 0x1000 + u64::from(page_index);
                    Ok(())
                },
                |page_index| {
                    let mut leaves = leaves.borrow_mut();
                    let slot = &mut leaves[1 + page_index as usize];
                    if *slot != 0x1000 + u64::from(page_index) {
                        return false;
                    }
                    *slot = 0;
                    rollback_order[rollback_count] = page_index;
                    rollback_count += 1;
                    true
                },
            );

            assert_eq!(
                result,
                Err(ExactLeafPrefixApplyErrorV1::InstallRejected {
                    error: fail_at,
                    rolled_back_count: fail_at,
                })
            );
            assert_eq!(*leaves.borrow(), [0xaa, 0, 0, 0, 0, 0xbb]);
            let expected: Vec<u32> = (0..fail_at).rev().collect();
            assert_eq!(&rollback_order[..rollback_count], expected.as_slice());
        }
    }

    #[test]
    fn rollback_contradiction_is_not_reported_as_install_rejection() {
        let result = apply_exact_leaf_prefix_v1(
            2,
            |page_index| {
                if page_index == 1 { Err(()) } else { Ok(()) }
            },
            |_page_index| false,
        );
        assert_eq!(result, Err(ExactLeafPrefixApplyErrorV1::RollbackInvariant));
    }

    #[test]
    fn explicit_prefix_rollback_is_reverse_and_bounded() {
        let mut leaves = [1u64, 2, 3, 0xaa];
        let mut order = [u32::MAX; 3];
        let mut count = 0usize;
        assert!(rollback_exact_leaf_prefix_v1(3, |page_index| {
            leaves[page_index as usize] = 0;
            order[count] = page_index;
            count += 1;
            true
        }));
        assert_eq!(leaves, [0, 0, 0, 0xaa]);
        assert_eq!(order, [2, 1, 0]);
    }
}
