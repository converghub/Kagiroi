//! Fixed initial-export observations and bounded capture under the actual RAM owner.
//! No observation here is a capability, fence lease, or acceptance verdict.

use crate::InitialExportExecution;
use crate::backend::{HostRamBackendGeneration, read_generation_bytes_at};
use abi::initial_image_export::*;
use abi::klog2::{ArtifactAckV1, ArtifactStreamControlPageV1, KLOG2_DEFAULT_CHUNK_SIZE};
use anyhow::{Context, Result, bail, ensure};
use libos_common::artifact_stream::{
    ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 as CURSOR, ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2 as LOSS,
    ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 as PAGE, ArtifactStreamRecordKind, ArtifactStreamRecordV1,
    ArtifactStreamSplitRecordBytesV2, ArtifactStreamSplitRingBindingV2,
    ArtifactStreamSplitRingErrorV2 as RingError, ArtifactStreamSplitRingKindV2 as RingKind,
    ArtifactStreamSplitRingSnapshotV2, init_split_ring_consumer_page_v2,
    init_split_ring_producer_page_v2,
};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const RAM_BASE: u64 = 0x4000_0000;

/// Move-only loan made by the cleanup owner and confined to its joined worker.
/// The cleanup owner keeps the lifecycle lock until that worker has joined.
pub struct InitialExportRamReaderCustodyV1 {
    backend: File,
    parent: File,
    generation_leaf: PathBuf,
    generation: HostRamBackendGeneration,
    generation_bytes: Vec<u8>,
    uid: u32,
    mode: u32,
}

impl InitialExportRamReaderCustodyV1 {
    /// The cleanup owner retains its lifecycle exclusion until this loan and
    /// all mappings have been dropped by the joined worker.
    pub fn from_retained(
        backend: File,
        parent: File,
        generation_leaf: PathBuf,
        generation: HostRamBackendGeneration,
        generation_bytes: Vec<u8>,
        uid: u32,
        mode: u32,
    ) -> Result<Self> {
        let mut components = generation_leaf.components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
            || !parent.metadata()?.is_dir()
        {
            bail!("INITIAL_EXPORT_GENERATION_LEAF_OR_PARENT_INVALID");
        }
        let custody = Self {
            backend,
            parent,
            generation_leaf,
            generation,
            generation_bytes,
            uid,
            mode,
        };
        custody.validate_retained_identity()?;
        Ok(custody)
    }
}

impl InitialExportRamReaderCustodyV1 {
    pub fn validate_retained_identity(&self) -> Result<()> {
        let metadata = self.backend.metadata()?;
        if !metadata.is_file()
            || (
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.uid(),
                metadata.mode(),
                metadata.nlink(),
            ) != (
                self.generation.backend_dev,
                self.generation.backend_ino,
                self.generation.backend_len,
                self.uid,
                self.mode,
                1,
            )
            || read_generation_bytes_at(&self.parent, &self.generation_leaf)?
                != self.generation_bytes
        {
            bail!("INITIAL_EXPORT_RETAINED_RAM_GENERATION_CHANGED");
        }
        Ok(())
    }

    /// Read only the fixed exec observer from a loaded kernel through this retained loan.
    pub fn image_replacement_observation(
        &self,
        loaded: &dyn crate::LoadedInitialExport,
    ) -> Result<Vec<u8>> {
        self.read_image_record(loaded, |elf| {
            (
                elf.image_replacement_observer_physical_address(),
                abi::image_replacement_observer::BYTES,
            )
        })
    }

    /// Read only the fixed exec and clone timing records from a loaded kernel through this retained loan.
    pub fn image_replacement_timing(
        &self,
        loaded: &dyn crate::LoadedInitialExport,
    ) -> Result<Vec<u8>> {
        self.read_image_record(loaded, |elf| {
            (
                elf.image_replacement_timing_physical_address(),
                abi::image_replacement_timing::BYTES,
            )
        })
    }

    /// Read the fixed fork rejection records from this loaded kernel and retained RAM.
    pub fn fork_rejection(&self, loaded: &dyn crate::LoadedInitialExport) -> Result<Vec<u8>> {
        self.read_image_record(loaded, |elf| {
            (
                elf.fork_rejection_physical_address(),
                abi::fork_rejection::BYTES,
            )
        })
    }

    /// Read the kernel's fixed stop record through the same retained RAM loan.
    pub fn stop_record(&self, loaded: &dyn crate::LoadedInitialExport) -> Result<Vec<u8>> {
        self.read_image_record(loaded, |elf| {
            (elf.stop_record_physical_address(), abi::stop_record::BYTES)
        })
    }

    /// Read the fixed EL0 fault failure record from the loaded kernel.
    pub fn fatal_page_fault_failure(
        &self,
        loaded: &dyn crate::LoadedInitialExport,
    ) -> Result<Vec<u8>> {
        self.read_image_record(loaded, |elf| {
            (
                elf.fatal_page_fault_failure_physical_address(),
                abi::fatal_page_fault_failure::BYTES,
            )
        })
    }

    fn read_image_record(
        &self,
        loaded: &dyn crate::LoadedInitialExport,
        symbol: impl FnOnce(
            &crate::initial_export_authority::InitialExportAuthorityElfV1,
        ) -> (Option<u64>, usize),
    ) -> Result<Vec<u8>> {
        self.validate_retained_identity()?;
        loaded.validate_retained_ram_identity((
            self.generation.backend_dev,
            self.generation.backend_ino,
            self.generation.backend_len,
            self.uid,
            self.mode,
            1,
        ))?;
        let elf = loaded
            .image_replacement_observer_elf()
            .context("IMAGE_REPLACEMENT_OBSERVER_ELF_UNAVAILABLE")?;
        ensure!(
            elf.kernel_sha256() == loaded.kernel_sha256(),
            "IMAGE_REPLACEMENT_OBSERVER_ELF_CHANGED"
        );
        let (address, length) = symbol(elf);
        let address = address.context("IMAGE_REPLACEMENT_OBSERVER_SYMBOL_UNAVAILABLE")?;
        let offset = address
            .checked_sub(RAM_BASE)
            .context("IMAGE_REPLACEMENT_OBSERVER_RAM_ADDRESS_INVALID")?;
        let end = offset
            .checked_add(length as u64)
            .context("IMAGE_REPLACEMENT_OBSERVER_RAM_OVERFLOW")?;
        ensure!(
            end <= self.generation.backend_len,
            "IMAGE_REPLACEMENT_OBSERVER_RAM_RANGE_INVALID"
        );
        let mut bytes = vec![0; length];
        self.backend.read_exact_at(&mut bytes, offset)?;
        self.validate_retained_identity()?;
        Ok(bytes)
    }

    pub fn bind<E: InitialExportExecution>(
        self,
        started: E,
    ) -> Result<Option<InitialExportRamReaderV1<E>>> {
        self.validate_retained_identity()?;
        if !started.initial_export_observation_is_live() {
            bail!("INITIAL_EXPORT_RUN_ALREADY_STOPPED");
        }
        let Some(loaded) = started.initial_export_authority() else {
            // An old Kernel has no projection. This is not an surface-capture fallback.
            return Ok(None);
        };
        loaded.validate_retained_ram_identity((
            self.generation.backend_dev,
            self.generation.backend_ino,
            self.generation.backend_len,
            self.uid,
            self.mode,
            1,
        ))?;
        let anchor = FixedReadMapping::new(
            &self.backend,
            self.generation.backend_len,
            loaded.initial_export_anchor_physical_address(),
            INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1,
        )?;
        Ok(Some(InitialExportRamReaderV1 {
            custody: self,
            started,
            mappings: [Some(anchor), None, None, None, None, None],
            authority: None,
        }))
    }
}

/// Addresses and widths are selected internally from the sealed ELF/page only.
/// No public FD, pointer, mutable slice or arbitrary range operation exists.
struct FixedReadMapping {
    base: NonNull<libc::c_void>,
    mapped_len: usize,
    delta: usize,
    width: usize,
    writable: bool,
}

impl FixedReadMapping {
    fn new(backend: &File, backend_len: u64, physical: u64, width: usize) -> Result<Self> {
        Self::map(backend, backend_len, physical, width, false)
    }

    // Writable users are the fixed ACK constructor and the independently
    // page-table-checked hello-hotload input transaction. No raw address API escapes.
    fn map(
        backend: &File,
        backend_len: u64,
        physical: u64,
        width: usize,
        writable: bool,
    ) -> Result<Self> {
        if !cfg!(target_endian = "little") || width == 0 {
            bail!("INITIAL_EXPORT_ATOMIC_PLATFORM_OR_WIDTH_INVALID");
        }
        let offset = physical
            .checked_sub(RAM_BASE)
            .context("INITIAL_EXPORT_ADDRESS_BELOW_RAM")?;
        let end = offset
            .checked_add(u64::try_from(width)?)
            .context("INITIAL_EXPORT_RANGE_OVERFLOW")?;
        if end > backend_len {
            bail!("INITIAL_EXPORT_RANGE_OUTSIDE_RETAINED_RAM");
        }
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page_size <= 0 {
            bail!("INITIAL_EXPORT_HOST_PAGE_SIZE_INVALID");
        }
        let page_size = u64::try_from(page_size)?;
        let map_offset = offset / page_size * page_size;
        let delta = usize::try_from(offset - map_offset)?;
        let mapped_len = delta
            .checked_add(width)
            .context("INITIAL_EXPORT_MAP_SIZE_OVERFLOW")?;
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                mapped_len,
                libc::PROT_READ | if writable { libc::PROT_WRITE } else { 0 },
                libc::MAP_SHARED,
                backend.as_raw_fd(),
                libc::off_t::try_from(map_offset)?,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error()).context("INITIAL_EXPORT_MAP_FAILED");
        }
        let Some(base) = NonNull::new(base) else {
            unsafe {
                libc::munmap(base, mapped_len);
            }
            bail!("INITIAL_EXPORT_MAP_NULL");
        };
        Ok(Self {
            base,
            mapped_len,
            delta,
            width,
            writable,
        })
    }

    fn atomic_u64(&self, ordering: Ordering) -> Result<u64> {
        let pointer = unsafe { self.base.as_ptr().cast::<u8>().add(self.delta) };
        if self.width < 8 || pointer as usize % std::mem::align_of::<AtomicU64>() != 0 {
            bail!("INITIAL_EXPORT_ATOMIC_U64_UNALIGNED");
        }
        Ok(unsafe { (&*pointer.cast::<AtomicU64>()).load(ordering) })
    }

    fn atomic_u32(&self) -> Result<u32> {
        let pointer = unsafe { self.base.as_ptr().cast::<u8>().add(self.delta) };
        if self.width != 4 || pointer as usize % std::mem::align_of::<AtomicU32>() != 0 {
            bail!("INITIAL_EXPORT_ATOMIC_U32_UNALIGNED");
        }
        Ok(unsafe { (&*pointer.cast::<AtomicU32>()).load(Ordering::Acquire) })
    }

    /// Called only for the immutable body after the anchor release is acquired.
    fn copy_immutable(&self, skip: usize, output: &mut [u8]) -> Result<()> {
        if skip.checked_add(output.len()) != Some(self.width) {
            bail!("INITIAL_EXPORT_IMMUTABLE_COPY_WIDTH_INVALID");
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.base.as_ptr().cast::<u8>().add(self.delta + skip),
                output.as_mut_ptr(),
                output.len(),
            );
        }
        Ok(())
    }

    fn pointer_at(&self, offset: usize, width: usize) -> Result<*mut u8> {
        if offset.checked_add(width).is_none_or(|end| end > self.width) {
            bail!("INITIAL_EXPORT_FIXED_WINDOW_OVERFLOW");
        }
        Ok(unsafe { self.base.as_ptr().cast::<u8>().add(self.delta + offset) })
    }

    fn word64(&self, offset: usize) -> Result<&AtomicU64> {
        let pointer = self.pointer_at(offset, 8)?;
        if pointer as usize % 8 != 0 {
            bail!("INITIAL_EXPORT_WORD_UNALIGNED");
        }
        Ok(unsafe { &*pointer.cast::<AtomicU64>() })
    }

    fn word32(&self, offset: usize) -> Result<&AtomicU32> {
        let pointer = self.pointer_at(offset, 4)?;
        if pointer as usize % 4 != 0 {
            bail!("INITIAL_EXPORT_WORD_UNALIGNED");
        }
        Ok(unsafe { &*pointer.cast::<AtomicU32>() })
    }

    fn copy_volatile(&self, offset: usize, output: &mut [u8]) -> Result<()> {
        let pointer = self.pointer_at(offset, output.len())?;
        for (index, byte) in output.iter_mut().enumerate() {
            *byte = unsafe { std::ptr::read_volatile(pointer.add(index)) };
        }
        Ok(())
    }

    fn write_volatile(&self, offset: usize, bytes: &[u8]) -> Result<()> {
        if !self.writable {
            bail!("INITIAL_EXPORT_GUEST_OWNED_WRITE_FORBIDDEN");
        }
        let pointer = self.pointer_at(offset, bytes.len())?;
        for (index, byte) in bytes.iter().enumerate() {
            unsafe {
                std::ptr::write_volatile(pointer.add(index), *byte);
            }
        }
        Ok(())
    }
}

impl Drop for FixedReadMapping {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.base.as_ptr(), self.mapped_len);
        }
    }
}

pub enum InitialExportAuthorityObservationV1 {
    Unpublished,
    ClosedOrChanging,
    Observed(InitialImageExportAuthorityPageV1),
}

impl InitialExportAuthorityObservationV1 {
    pub fn diagnostic(&self) -> serde_json::Value {
        let (state, identity) = match self {
            Self::Unpublished => ("unpublished", serde_json::Value::Null),
            Self::ClosedOrChanging => ("closed_or_changing", serde_json::Value::Null),
            Self::Observed(page) => (
                "observed",
                serde_json::json!({
                    "target_full_pid": page.target_full_pid,
                    "target_root": page.target_root,
                    "root_generation": page.root_generation,
                    "address_revision": page.address_revision,
                    "export_generation": page.export_generation,
                }),
            ),
        };
        serde_json::json!({
            "state": state, "identity": identity,
            "point_observation_only": true,
            "acceptance_eligible": false, "release_proof": false,
        })
    }
}

pub struct InitialExportRamReaderV1<E: InitialExportExecution> {
    custody: InitialExportRamReaderCustodyV1,
    started: E,
    // Drop all mappings inside the worker, before its owner publishes joined.
    mappings: [Option<FixedReadMapping>; 6],
    authority: Option<InitialImageExportAuthorityPageV1>,
}

impl<E: InitialExportExecution> InitialExportRamReaderV1<E> {
    fn revalidate(&self) -> Result<()> {
        self.custody.validate_retained_identity()?;
        if !self.started.initial_export_observation_is_live() {
            bail!("INITIAL_EXPORT_RUN_STOPPED");
        }
        Ok(())
    }

    fn mapping(&self, index: usize) -> Result<&FixedReadMapping> {
        self.mappings
            .get(index)
            .and_then(Option::as_ref)
            .context("INITIAL_EXPORT_FIXED_MAPPING_MISSING")
    }

    pub fn observe(&mut self) -> Result<InitialExportAuthorityObservationV1> {
        self.revalidate()?;
        let publication = self.mapping(0)?.atomic_u64(Ordering::Acquire)?;
        if publication == 0 {
            self.revalidate()?;
            return Ok(InitialExportAuthorityObservationV1::Unpublished);
        }
        if publication != INITIAL_IMAGE_EXPORT_AUTHORITY_PUBLISHED_V1 {
            bail!("INITIAL_EXPORT_ANCHOR_PUBLICATION_INVALID");
        }
        if self.authority.is_none() {
            let mut bytes = [0; INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1];
            bytes[..8].copy_from_slice(&publication.to_le_bytes());
            self.mapping(0)?.copy_immutable(8, &mut bytes[8..])?;
            if self.mapping(0)?.atomic_u64(Ordering::Acquire)? != publication {
                bail!("INITIAL_EXPORT_ANCHOR_PUBLICATION_CHANGED");
            }
            let anchor = parse_initial_image_export_authority_anchor_v1(&bytes)
                .map_err(|error| anyhow::anyhow!("INITIAL_EXPORT_ANCHOR_INVALID: {error:?}"))?;
            self.mappings[1] = Some(FixedReadMapping::new(
                &self.custody.backend,
                self.custody.generation.backend_len,
                anchor.authority_page_pa,
                INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1,
            )?);
            let mut bytes = [0; INITIAL_IMAGE_EXPORT_AUTHORITY_PAGE_SIZE_V1];
            self.mapping(1)?.copy_immutable(0, &mut bytes)?;
            let page = parse_initial_image_export_authority_page_v1(&bytes)
                .map_err(|error| anyhow::anyhow!("INITIAL_EXPORT_PAGE_INVALID: {error:?}"))?;
            validate_initial_image_export_authority_binding_v1(&anchor, &page).map_err(
                |error| anyhow::anyhow!("INITIAL_EXPORT_PAGE_BINDING_INVALID: {error:?}"),
            )?;
            self.started
                .initial_export_authority()
                .context("INITIAL_EXPORT_LOADED_PROJECTION_MISSING")?
                .validate_initial_export_page_owners(&page)?;
            for (index, (physical, width)) in [
                (page.scalar_cells.creation_admission_pa, 8),
                (page.scalar_cells.proc_pid_pa, 4),
                (page.scalar_cells.proc_root_pa, 8),
                (page.scalar_cells.proc_address_revision_pa, 8),
            ]
            .into_iter()
            .enumerate()
            {
                self.mappings[index + 2] = Some(FixedReadMapping::new(
                    &self.custody.backend,
                    self.custody.generation.backend_len,
                    physical,
                    width,
                )?);
            }
            self.authority = Some(page);
        }
        let page = self
            .authority
            .as_ref()
            .context("INITIAL_EXPORT_PAGE_MISSING")?;
        let admission_before = self.mapping(2)?.atomic_u64(Ordering::SeqCst)?;
        let revision_before = self.mapping(5)?.atomic_u64(Ordering::Acquire)?;
        let pid = self.mapping(3)?.atomic_u32()?;
        let root = self.mapping(4)?.atomic_u64(Ordering::Acquire)?;
        let revision_after = self.mapping(5)?.atomic_u64(Ordering::Acquire)?;
        let admission_after = self.mapping(2)?.atomic_u64(Ordering::SeqCst)?;
        let coherent = scalar_observation_matches(
            page,
            [admission_before, admission_after],
            [revision_before, revision_after],
            pid,
            root,
        );
        if self.mapping(0)?.atomic_u64(Ordering::Acquire)? != publication {
            bail!("INITIAL_EXPORT_ANCHOR_PUBLICATION_CHANGED");
        }
        self.revalidate()?;
        Ok(if coherent {
            InitialExportAuthorityObservationV1::Observed(*page)
        } else {
            InitialExportAuthorityObservationV1::ClosedOrChanging
        })
    }

    /// Only the explicit local capture route consumes the reader into a writer.
    /// The ordinary collaboration observer never initializes or changes RAM.
    pub fn into_capture(mut self) -> Result<InitialExportRamCaptureV1<E>> {
        let InitialExportAuthorityObservationV1::Observed(export) = self.observe()? else {
            bail!("INITIAL_EXPORT_CAPTURE_NOT_ADMITTED");
        };
        crate::validate::validate_initial_export_policy(&export)?;
        let map = |index: usize, writable| {
            let region = &export.regions[index];
            FixedReadMapping::map(
                &self.custody.backend,
                self.custody.generation.backend_len,
                region.physical_base,
                usize::try_from(region.byte_len)?,
                writable,
            )
        };
        // The actual Kernel page, not guest status or a caller-provided PA,
        // chooses these windows. Only host-owned regions 2 and 3 are writable.
        let regions = [
            map(0, false)?,
            map(1, false)?,
            map(2, true)?,
            map(3, true)?,
            map(4, false)?,
            map(5, false)?,
        ];
        let mut capture = InitialExportRamCaptureV1 {
            reader: self,
            export,
            regions,
            record_producer: 0,
            record_consumer: 0,
            ack_producer: 0,
            ack_consumer: 0,
            ack_record_seq: 1,
            record_ready: false,
            ack_ready: false,
            last_status: None,
            pending_status_observations: 0,
            unpublished_status_observations: 0,
        };
        for (index, kind, producer) in [
            (2, RingKind::Records, false),
            (3, RingKind::Acknowledgements, true),
        ] {
            capture.ensure_current()?;
            let mut bytes = [0u8; PAGE];
            capture.regions[index].copy_volatile(0, &mut bytes)?;
            let binding = capture.binding(kind);
            if producer {
                init_split_ring_producer_page_v2(&mut bytes, binding)
            } else {
                init_split_ring_consumer_page_v2(&mut bytes, binding)
            }
            .map_err(ring_error)?;
            capture.regions[index].write_volatile(4, &bytes[4..])?;
            // The peer acquires magic before reading the immutable envelope.
            capture.regions[index].word32(0)?.store(
                u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                Ordering::Release,
            );
            capture.ensure_current()?;
        }
        Ok(capture)
    }
}

/// One joined capture owns all mappings; no FD, pointer, or arbitrary range API
/// escapes. The retained RAM cleanup lease outlives this value and its worker.
pub struct InitialExportRamCaptureV1<E: InitialExportExecution> {
    reader: InitialExportRamReaderV1<E>,
    export: InitialImageExportAuthorityPageV1,
    regions: [FixedReadMapping; 6],
    record_producer: u64,
    record_consumer: u64,
    ack_producer: u64,
    ack_consumer: u64,
    ack_record_seq: u64,
    record_ready: bool,
    ack_ready: bool,
    last_status: Option<ArtifactStreamControlPageV1>,
    pending_status_observations: u64,
    unpublished_status_observations: u64,
}

// Match the production AArch64 mapping-lease walker, including table-level
// permissions. A peer's physical address claim is never sufficient for writes.
pub(crate) fn hello_hotload_rw_nx_page(
    root: u64,
    va: u64,
    mut read: impl FnMut(u64) -> Result<u64>,
) -> Result<u64> {
    const MASK: u64 = 0x0000_ffff_ffff_f000;
    ensure!(
        va < 1u64 << 47 && va % 4096 == 0,
        "HELLO_HOTLOAD_INPUT_VIRTUAL_RANGE_INVALID"
    );
    let mut table = root & MASK;
    ensure!(table != 0, "HELLO_HOTLOAD_INPUT_ROOT_MISSING");
    let mut table_nx = false;
    for (level, shift) in [39u32, 30, 21, 12].into_iter().enumerate() {
        let entry = read(table + ((va >> shift) & 511) * 8)?;
        let kind = entry & 3;
        if level < 3 && kind == 3 {
            ensure!(
                entry & ((1u64 << 61) | (1u64 << 62)) == 0,
                "HELLO_HOTLOAD_INPUT_TABLE_DENIES_USER_WRITE"
            );
            table_nx |= entry & (1u64 << 60) != 0;
            table = entry & MASK;
            ensure!(table != 0, "HELLO_HOTLOAD_INPUT_NEXT_TABLE_MISSING");
            continue;
        }
        ensure!(
            (level == 3 && kind == 3) || ((level == 1 || level == 2) && kind == 1),
            "HELLO_HOTLOAD_INPUT_PTE_KIND_INVALID"
        );
        ensure!(
            entry & (1 << 10) != 0
                && entry & (3 << 6) == 1 << 6
                && (table_nx || entry & (1u64 << 54) != 0),
            "HELLO_HOTLOAD_INPUT_PTE_NOT_USER_RW_NX"
        );
        let offset_mask = (1u64 << shift) - 1;
        return Ok((entry & MASK & !offset_mask) | (va & offset_mask));
    }
    bail!("HELLO_HOTLOAD_INPUT_PTE_WALK_INCOMPLETE")
}

fn ring_error(error: RingError) -> anyhow::Error {
    anyhow::anyhow!("INITIAL_EXPORT_SPLIT_RING_INVALID: {error:?}")
}

#[cfg(test)]
#[test]
fn hello_hotload_mailbox_write_requires_authoritative_user_rw_nx_translation() {
    use std::collections::BTreeMap;
    let root = 0x4000_1000;
    let va = 0x3_7000_0000u64;
    let mut entries = BTreeMap::new();
    let addresses = [
        root + ((va >> 39) & 511) * 8,
        0x4000_2000 + ((va >> 30) & 511) * 8,
        0x4000_3000 + ((va >> 21) & 511) * 8,
        0x4000_4000 + ((va >> 12) & 511) * 8,
    ];
    let values = [
        0x4000_2003,
        0x4000_3003,
        0x4000_4003,
        0x5000_0003 | (1 << 6) | (1 << 10) | (1u64 << 54),
    ];
    for (address, value) in addresses.into_iter().zip(values) {
        entries.insert(address, value);
    }
    let observe = |map: &BTreeMap<u64, u64>| {
        hello_hotload_rw_nx_page(root, va, |address| {
            map.get(&address).copied().context("missing fixture PTE")
        })
    };
    assert_eq!(observe(&entries).unwrap(), 0x5000_0000);
    for (index, value) in [
        (0, values[0] | (1u64 << 61)),
        (1, values[1] | (1u64 << 62)),
        (3, values[3] & !(1u64 << 54)),
        (3, values[3] | (1 << 7)),
        (3, values[3] & !(1 << 10)),
        (0, values[0] & !2),
    ] {
        let mut changed = entries.clone();
        changed.insert(addresses[index], value);
        assert!(observe(&changed).is_err(), "index={index} value={value:x}");
    }
    let mut inherited_nx = entries.clone();
    inherited_nx.insert(addresses[0], values[0] | (1u64 << 60));
    inherited_nx.insert(addresses[3], values[3] & !(1u64 << 54));
    assert_eq!(observe(&inherited_nx).unwrap(), 0x5000_0000);
}

impl<E: InitialExportExecution> InitialExportRamCaptureV1<E> {
    pub(crate) fn publish_hello_hotload_input(
        &mut self,
        input: crate::hello_hotload::MailboxInput<'_>,
    ) -> Result<()> {
        use libos_common::hello_hotload as wire;
        input.inputs.validate()?;
        self.ensure_current()?;
        let ready = input.ready;
        ensure!(
            ready.valid(&input.inputs.request.digest(), self.export.target_full_pid)
                && ready.start_va == input.inputs.mailbox_virtual_address,
            "HELLO_HOTLOAD_INPUT_OWNER_OR_VIRTUAL_IDENTITY_MISMATCH"
        );
        self.validate_hello_hotload_pages(ready)?;
        let end = ready
            .physical_base
            .checked_add(wire::MAILBOX_BYTES as u64)
            .context("HELLO_HOTLOAD_INPUT_PHYSICAL_OVERFLOW")?;
        for region in &self.export.regions {
            let other_end = region
                .physical_base
                .checked_add(region.byte_len)
                .context("HELLO_HOTLOAD_EXPORT_RANGE_OVERFLOW")?;
            ensure!(
                end <= region.physical_base || ready.physical_base >= other_end,
                "HELLO_HOTLOAD_INPUT_ALIASES_ARTIFACT_EXPORT"
            );
        }
        let mapping = FixedReadMapping::map(
            &self.reader.custody.backend,
            self.reader.custody.generation.backend_len,
            ready.physical_base,
            wire::MAILBOX_BYTES,
            true,
        )?;
        let mut observed = vec![0; wire::MAILBOX_BYTES];
        mapping.copy_volatile(0, &mut observed)?;
        ensure!(
            observed.iter().all(|byte| *byte == 0),
            "HELLO_HOTLOAD_INPUT_NOT_FRESH_ZEROED_MEMORY"
        );
        mapping.write_volatile(8, &input.inputs.request.encode())?;
        mapping.write_volatile(wire::MAILBOX_HEADER_BYTES, &input.inputs.capsule)?;
        mapping.write_volatile(wire::MANIFEST_OFFSET, &input.inputs.manifest)?;
        self.ensure_current()?;
        self.validate_hello_hotload_pages(ready)?;
        mapping
            .word64(0)?
            .compare_exchange(
                0,
                wire::MAILBOX_COMMITTED,
                Ordering::Release,
                Ordering::Acquire,
            )
            .map_err(|_| anyhow::anyhow!("HELLO_HOTLOAD_INPUT_PUBLICATION_CHANGED"))?;
        self.ensure_current()?;
        Ok(())
    }

    fn validate_hello_hotload_pages(
        &self,
        ready: &libos_common::hello_hotload::MailboxReady,
    ) -> Result<()> {
        for page in 0..ready.page_count {
            let va = ready.start_va + page as u64 * 4096;
            let actual = hello_hotload_rw_nx_page(self.export.target_root, va, |address| {
                FixedReadMapping::new(
                    &self.reader.custody.backend,
                    self.reader.custody.generation.backend_len,
                    address,
                    8,
                )?
                .atomic_u64(Ordering::Acquire)
            })?;
            ensure!(
                actual == ready.physical_base + page as u64 * 4096,
                "HELLO_HOTLOAD_INPUT_PTE_PHYSICAL_MISMATCH"
            );
        }
        Ok(())
    }

    pub fn unpublished_status_observations(&self) -> u64 {
        self.unpublished_status_observations
    }

    pub fn pending_status_observations(&self) -> u64 {
        self.pending_status_observations
    }

    pub fn export(&self) -> &InitialImageExportAuthorityPageV1 {
        &self.export
    }

    pub fn diagnostic_binding(&self) -> serde_json::Value {
        let started = &self.reader.started;
        let generation = &self.reader.custody.generation;
        serde_json::json!({
            "qemu_process_id": started.process_id(),
            "qemu_process_start_identity_digest": hex::encode(started.process_start_identity_digest()),
            "endpoint_binding_digest": hex::encode(started.endpoint_binding_digest()),
            "kernel_sha256": started.initial_export_authority().map(|loaded| hex::encode(loaded.kernel_sha256())),
            "host_ram_backend_generation_id": hex::encode(generation.generation_id),
            "host_ram_backend_generation_digest": hex::encode(generation.generation_digest),
            "host_ram_backend_dev": generation.backend_dev,
            "host_ram_backend_ino": generation.backend_ino,
            "host_ram_backend_len": generation.backend_len,
            "export_identity_digest": hex::encode(self.export.export_identity_digest.0),
            "export_generation": self.export.export_generation,
            "target_full_pid": self.export.target_full_pid,
            "mapping_lease_id": self.export.mapping_receipt.lease_id,
            "mapping_receipt_digest": hex::encode(self.export.mapping_receipt.receipt_digest.0),
            "point_observation_only": true,
            "acceptance_eligible": false, "release_proof": false,
        })
    }

    fn ensure_current(&mut self) -> Result<()> {
        match self.reader.observe()? {
            InitialExportAuthorityObservationV1::Observed(page) if page == self.export => Ok(()),
            _ => bail!("INITIAL_EXPORT_CAPTURE_OWNER_CHANGED_OR_CLOSED"),
        }
    }

    fn binding(&self, kind: RingKind) -> ArtifactStreamSplitRingBindingV2 {
        ArtifactStreamSplitRingBindingV2 {
            kind,
            export_generation: self.export.export_generation,
            export_identity_digest: self.export.export_identity_digest,
        }
    }

    /// Read the release-published cursor before copying detached body bytes.
    /// Unconsumed bytes cannot be reused by the peer until our release below.
    fn page_snapshot(&self, index: usize) -> Result<Option<[u8; PAGE]>> {
        let page = &self.regions[index];
        let magic = page.word32(0)?.load(Ordering::Acquire);
        if magic == 0 {
            return Ok(None);
        }
        let cursor = page.word64(CURSOR)?.load(Ordering::Acquire);
        let loss = page.word32(LOSS)?.load(Ordering::Acquire);
        let mut bytes = [0u8; PAGE];
        bytes[..4].copy_from_slice(&magic.to_le_bytes());
        page.copy_volatile(4, &mut bytes[4..CURSOR])?;
        bytes[CURSOR..CURSOR + 8].copy_from_slice(&cursor.to_le_bytes());
        bytes[LOSS..LOSS + 4].copy_from_slice(&loss.to_le_bytes());
        page.copy_volatile(LOSS + 4, &mut bytes[LOSS + 4..])?;
        if page.word32(0)?.load(Ordering::Acquire) != magic
            || page.word32(LOSS)?.load(Ordering::Acquire) != loss
        {
            bail!("INITIAL_EXPORT_SPLIT_RING_PUBLICATION_CHANGED");
        }
        Ok(Some(bytes))
    }

    pub fn peek_record(&mut self) -> Result<Option<(ArtifactStreamRecordV1, u64)>> {
        self.ensure_current()?;
        let Some(producer) = self.page_snapshot(1)? else {
            if self.record_ready {
                bail!("INITIAL_EXPORT_RECORD_PEER_RESET");
            }
            return Ok(None);
        };
        let consumer = self
            .page_snapshot(2)?
            .context("INITIAL_EXPORT_RECORD_CONSUMER_RESET")?;
        let binding = self.binding(RingKind::Records);
        let ring = ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding)
            .map_err(ring_error)?;
        if ring.producer_cursor() < self.record_producer
            || ring.consumer_cursor() != self.record_consumer
        {
            bail!("INITIAL_EXPORT_RECORD_CURSOR_DRIFT");
        }
        self.record_ready = true;
        self.record_producer = ring.producer_cursor();
        let record = match ring.read_record() {
            Ok(value) => Some(value),
            Err(RingError::Empty) => None,
            Err(error) => return Err(ring_error(error)),
        };
        self.ensure_current()?;
        Ok(record)
    }

    pub fn status(&mut self) -> Result<Option<ArtifactStreamControlPageV1>> {
        self.ensure_current()?;
        let page = &self.regions[5];
        let offset = core::mem::offset_of!(
            abi::klog2::ArtifactStreamControlPageHeaderV1,
            publication_seq
        );
        let before = page.word64(offset)?.load(Ordering::Acquire);
        if before == 0 {
            if self.last_status.is_some() {
                bail!("INITIAL_EXPORT_STATUS_RESET");
            }
            return Ok(None);
        }
        if before & 1 != 0 {
            return Ok(None);
        }
        let mut bytes = [0; PAGE];
        page.copy_volatile(0, &mut bytes[..offset])?;
        bytes[offset..offset + 8].copy_from_slice(&before.to_le_bytes());
        page.copy_volatile(offset + 8, &mut bytes[offset + 8..])?;
        // Prevent body reads from moving after the seqlock's second sample.
        std::sync::atomic::fence(Ordering::Acquire);
        if page.word64(offset)?.load(Ordering::Acquire) != before {
            return Ok(None);
        }
        let decoded = crate::validate::decode_initial_export_status_page(&bytes, &self.export);
        let status = match decoded {
            Ok(status) => status,
            Err(error)
                if error.kind == crate::ControlPageReadErrorKind::DynamicStatusUnpublished =>
            {
                if self.last_status.is_some() {
                    bail!("INITIAL_EXPORT_STATUS_RESET");
                }
                self.unpublished_status_observations = self
                    .unpublished_status_observations
                    .checked_add(1)
                    .context("INITIAL_EXPORT_UNPUBLISHED_OBSERVATION_EXHAUSTED")?;
                self.ensure_current()?;
                return Ok(None);
            }
            Err(error) if error.kind == crate::ControlPageReadErrorKind::SlotIdentitiesPending => {
                self.pending_status_observations = self
                    .pending_status_observations
                    .checked_add(1)
                    .context("INITIAL_EXPORT_PENDING_OBSERVATION_EXHAUSTED")?;
                // Explicit producer transition, like an odd publication: keep
                // the existing deadline and consume neither record nor ACK.
                self.ensure_current()?;
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        if let Some(last) = &self.last_status {
            if status.static_body != last.static_body
                || status.header.publication_seq < last.header.publication_seq
                || (status.header.publication_seq == last.header.publication_seq && status != *last)
                || (status.header.publication_seq > last.header.publication_seq
                    && status.dynamic_body.status_generation <= last.dynamic_body.status_generation)
                || status.dynamic_body.active_chunk_seq < last.dynamic_body.active_chunk_seq
                || status.dynamic_body.last_host_commit_seq < last.dynamic_body.last_host_commit_seq
            {
                bail!("INITIAL_EXPORT_STATUS_IDENTITY_OR_PROGRESS_CHANGED");
            }
        }
        self.ensure_current()?;
        self.last_status = Some(status);
        Ok(Some(status))
    }

    /// Cached observations only: failure closeout must not read RAM after the
    /// guest has stopped. Pending ACK notifications are not a cumulative count.
    pub fn diagnostic_progress(&self) -> serde_json::Value {
        serde_json::json!({
            "binding": self.diagnostic_binding(),
            "record_peer_initialized": self.record_ready,
            "record_producer_cursor": self.record_producer,
            "record_consumer_cursor": self.record_consumer,
            "ack_peer_initialized": self.ack_ready,
            "ack_producer_cursor": self.ack_producer,
            "ack_consumer_cursor": self.ack_consumer,
            "pending_status_observations": self.pending_status_observations,
            "unpublished_status_observations": self.unpublished_status_observations,
            "last_status_publication_seq": self.last_status.map(|s| s.header.publication_seq),
            "last_host_commit_seq": self.last_status.map(|s| s.dynamic_body.last_host_commit_seq),
            // The producer's own counters from the same cached status: a stall
            // with an advancing generation and no frozen chunk is a producer
            // that published nothing; an invalidation reason is a dead stream.
            "last_status_dynamic": self.last_status.map(|s| {
                let d = s.dynamic_body;
                serde_json::json!({
                    "active_chunk_seq": d.active_chunk_seq,
                    "active_committed_offset": d.active_committed_offset,
                    "frozen_chunk_count": d.frozen_chunk_count,
                    "occupied_slot_count": d.occupied_slot_count,
                    "record_drops": d.record_drops,
                    "record_invalid_records": d.record_invalid_records,
                    "ack_record_drops": d.ack_record_drops,
                    "ack_record_invalid_records": d.ack_record_invalid_records,
                    "accepted_ack_progress": d.accepted_ack_progress,
                    "flags": d.flags,
                    "invalidation_reason": d.invalidation_reason,
                    "status_generation": d.status_generation,
                })
            }),
        })
    }

    pub fn frozen_payload(&mut self, slot: usize, len: u32) -> Result<Vec<u8>> {
        if slot >= 8 || len == 0 || len > KLOG2_DEFAULT_CHUNK_SIZE {
            bail!("INITIAL_EXPORT_FROZEN_SLOT_BOUNDS_INVALID");
        }
        self.ensure_current()?;
        let mut bytes = vec![0; len as usize];
        self.regions[0].copy_volatile(slot * KLOG2_DEFAULT_CHUNK_SIZE as usize, &mut bytes)?;
        self.ensure_current()?;
        Ok(bytes)
    }

    /// The caller has durably persisted these exact bytes. Re-read the held
    /// record, publish its exact ACK if needed, then release the record cursor.
    pub fn commit_record(
        &mut self,
        record: &ArtifactStreamRecordV1,
        next: u64,
        ack: Option<&ArtifactAckV1>,
    ) -> Result<Option<u64>> {
        if self.peek_record()? != Some((*record, next)) {
            bail!("INITIAL_EXPORT_HELD_RECORD_CHANGED");
        }
        let ack_cursor = match (record.kind, ack) {
            (ArtifactStreamRecordKind::Descriptor, None) => None,
            (ArtifactStreamRecordKind::ChunkFrame, Some(ack)) => {
                let frame = record
                    .frame()
                    .map_err(|error| anyhow::anyhow!("INITIAL_EXPORT_FRAME_INVALID: {error:?}"))?;
                if ack.stream_id != frame.stream_id
                    || ack.producer_id != frame.producer_id
                    || ack.chunk_seq != frame.chunk_seq
                    || ack.committed_offset != frame.total_len
                    || ack.payload_digest != frame.payload_digest
                    || ack.host_commit_seq != self.ack_record_seq
                {
                    bail!("INITIAL_EXPORT_ACK_DIFFERS_FROM_HELD_FRAME");
                }
                Some(self.publish_ack(ack)?)
            }
            _ => bail!("INITIAL_EXPORT_RECORD_ACK_REQUIRED_OR_UNEXPECTED"),
        };
        self.ensure_current()?;
        self.regions[2]
            .word64(CURSOR)?
            .compare_exchange(
                self.record_consumer,
                next,
                Ordering::Release,
                Ordering::Relaxed,
            )
            .map_err(|_| anyhow::anyhow!("INITIAL_EXPORT_RECORD_CONSUMER_CHANGED"))?;
        self.record_consumer = next;
        self.ensure_current()?;
        Ok(ack_cursor)
    }

    fn ack_pages(&mut self) -> Result<([u8; PAGE], [u8; PAGE])> {
        let producer = self
            .page_snapshot(3)?
            .context("INITIAL_EXPORT_ACK_PRODUCER_RESET")?;
        let consumer = self
            .page_snapshot(4)?
            .context("INITIAL_EXPORT_ACK_CONSUMER_NOT_READY")?;
        let ring = ArtifactStreamSplitRingSnapshotV2::validate(
            &producer,
            &consumer,
            self.binding(RingKind::Acknowledgements),
        )
        .map_err(ring_error)?;
        if ring.producer_cursor() != self.ack_producer || ring.consumer_cursor() < self.ack_consumer
        {
            bail!("INITIAL_EXPORT_ACK_CURSOR_DRIFT");
        }
        self.ack_ready = true;
        self.ack_consumer = ring.consumer_cursor();
        Ok((producer, consumer))
    }

    fn publish_ack(&mut self, ack: &ArtifactAckV1) -> Result<u64> {
        self.ensure_current()?;
        let next_seq = self
            .ack_record_seq
            .checked_add(1)
            .context("INITIAL_EXPORT_ACK_SEQ_EXHAUSTED")?;
        let (producer, consumer) = self.ack_pages()?;
        let ring = ArtifactStreamSplitRingSnapshotV2::validate(
            &producer,
            &consumer,
            self.binding(RingKind::Acknowledgements),
        )
        .map_err(ring_error)?;
        let record = ArtifactStreamSplitRecordBytesV2::ack(self.ack_record_seq, ack);
        let next = ring.producer_cursor_after(&record).map_err(ring_error)?;
        for (offset, bytes) in ring.record_writes(&record).map_err(ring_error)? {
            self.regions[3].write_volatile(offset, bytes)?;
        }
        self.ensure_current()?;
        self.regions[3]
            .word64(CURSOR)?
            .compare_exchange(
                self.ack_producer,
                next,
                Ordering::Release,
                Ordering::Relaxed,
            )
            .map_err(|_| anyhow::anyhow!("INITIAL_EXPORT_ACK_PRODUCER_CHANGED"))?;
        self.ack_producer = next;
        self.ack_record_seq = next_seq;
        self.ensure_current()?;
        Ok(next)
    }

    pub fn ack_consumed(&mut self, published: u64) -> Result<bool> {
        self.ensure_current()?;
        if published != self.ack_producer || published == 0 || !self.ack_ready {
            bail!("INITIAL_EXPORT_ACK_NOT_PUBLISHED");
        }
        self.ack_pages()?;
        self.ensure_current()?;
        Ok(self.ack_consumer == published)
    }
}

fn scalar_observation_matches(
    page: &InitialImageExportAuthorityPageV1,
    admission: [u64; 2],
    revision: [u64; 2],
    pid: u32,
    root: u64,
) -> bool {
    // The phase word may ABA. This checks a point observation, never a fence
    // or continuous introduction/retirement eligibility over this interval.
    let expected = u64::from(page.target_full_pid)
        | (u64::from(abi::proc::ENV_CREATION_PHASE_COMMITTED) << 32);
    admission == [expected; 2]
        && revision == [page.address_revision; 2]
        && page.address_revision != 0
        && pid == page.target_full_pid
        && root == page.target_root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_export_scalar_point_observation_rejects_closed_foreign_and_torn_cells() {
        let page = InitialImageExportAuthorityPageV1 {
            target_full_pid: 0x1002,
            target_root: 0x9000,
            address_revision: 13,
            ..Default::default()
        };
        let committed = u64::from(page.target_full_pid)
            | (u64::from(abi::proc::ENV_CREATION_PHASE_COMMITTED) << 32);
        assert!(scalar_observation_matches(
            &page,
            [committed; 2],
            [13; 2],
            0x1002,
            0x9000
        ));
        for (admission, revision, pid, root) in [
            ([0, committed], [13, 13], 0x1002, 0x9000),
            ([committed, 0], [13, 13], 0x1002, 0x9000),
            ([committed | (1 << 63); 2], [13, 13], 0x1002, 0x9000),
            ([committed; 2], [0, 13], 0x1002, 0x9000),
            ([committed; 2], [13, 14], 0x1002, 0x9000),
            ([committed; 2], [14, 14], 0x1002, 0x9000),
            ([committed; 2], [13, 13], 0x2002, 0x9000),
            ([committed; 2], [13, 13], 0x1002, 0xa000),
        ] {
            assert!(!scalar_observation_matches(
                &page, admission, revision, pid, root
            ));
        }
        // Equal phase words after a close/reopen still prove only these points.
        assert_eq!(
            InitialExportAuthorityObservationV1::Observed(page).diagnostic()["point_observation_only"],
            true
        );
        assert_eq!(
            InitialExportAuthorityObservationV1::Observed(page).diagnostic()["acceptance_eligible"],
            false
        );
    }
    #[test]
    fn initial_export_retained_constructor_confines_generation_to_one_leaf() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let backing = tempfile::NamedTempFile::new_in(dir.path())?;
        backing.as_file().set_len(4096)?;
        let metadata = backing.as_file().metadata()?;
        let bytes = b"opaque retained generation";
        std::fs::write(dir.path().join("generation.json"), bytes)?;
        let generation = HostRamBackendGeneration {
            generation_id: [1; 32],
            generation_digest: [2; 32],
            backend_dev: metadata.dev(),
            backend_ino: metadata.ino(),
            backend_len: metadata.len(),
        };
        let construct = |leaf: PathBuf| {
            InitialExportRamReaderCustodyV1::from_retained(
                backing.as_file().try_clone()?,
                File::open(dir.path())?,
                leaf,
                generation.clone(),
                bytes.to_vec(),
                metadata.uid(),
                metadata.mode(),
            )
        };
        assert!(construct(PathBuf::from("generation.json")).is_ok());
        for leaf in [
            PathBuf::new(),
            PathBuf::from("."),
            PathBuf::from("../generation.json"),
            PathBuf::from("sub/generation.json"),
            dir.path().join("generation.json"),
        ] {
            assert!(construct(leaf).is_err());
        }
        Ok(())
    }
}
