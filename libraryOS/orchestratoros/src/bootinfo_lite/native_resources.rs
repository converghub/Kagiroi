//! Process-generation custody for the native bootstrap's real RAM supply.
//! Policy stays here; syscall 636 and exact claim observations provide authority.

use super::*;
use abi::capability::{ClaimDispositionV1, ClaimReceiptV1};
use abi::syscall::UnmappedRamModeV1;
use alloc::sync::Arc;

const RING_PAGES: usize = libos_common::spawn_transport::SPAWN_RING_PAGE_COUNT;
const MAX_BATCH: usize = abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1;
// A spawn ring stays the two allocations it has always been, whatever one
// allocation may now hold.
const RING_BATCH: usize = 4096;
const _: () = assert!(RING_BATCH <= MAX_BATCH && RING_BATCH < RING_PAGES);
// Native pools include input evidence, storage requests, and network socket channels.
const MAX_BATCHES: usize = 14;

#[derive(Clone, Copy)]
enum Use {
    Dma(u32),
    CpuCoherentSpawn,
    SharedData,
}

struct Batch {
    count: usize,
    offset: usize,
    usage: Use,
    result: Option<isize>,
}

impl Batch {
    fn mode(&self) -> UnmappedRamModeV1 {
        match self.usage {
            Use::Dma(_) => UnmappedRamModeV1::Transferable,
            Use::CpuCoherentSpawn => UnmappedRamModeV1::SharedData,
            Use::SharedData => UnmappedRamModeV1::SharedData,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Reserved,
    Allocating,
    Observing,
    Ready,
    Failed,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailureStage {
    Allocation = 1,
    ClaimObservation = 2,
    SourceConstruction = 3,
}

struct Failure {
    _stage: FailureStage,
    _batch: usize,
    _syscall_result: isize,
}

// Word storage gives BootInfo an actual Rust alignment guarantee, including
// when an allocator chooses only the minimum alignment requested by a Vec.
pub(crate) struct NativeSource {
    words: Vec<u64>,
}

impl NativeSource {
    fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe {
            core::slice::from_raw_parts_mut(self.words.as_mut_ptr().cast(), self.words.len() * 8)
        }
    }

    pub(crate) fn boot_info(&self) -> Result<&BootInfo, BootInfoLiteError> {
        let boot = unsafe { BootInfo::from_ptr(self.words.as_ptr().cast()) }
            .ok_or(BootInfoLiteError::BadLayout)?;
        boot.is_valid_tlv()
            .then_some(boot)
            .ok_or(BootInfoLiteError::BadLayout)
    }
}

struct Custody {
    phase: Phase,
    failure: Option<Failure>,
    batches: Vec<Batch>,
    caps: Vec<Capability>,
    receipts: Vec<ClaimReceiptV1>,
    results: Vec<Option<isize>>,
    preserved: Vec<u8>,
    source: Arc<NativeSource>,
    framebuffer: Option<(u32, u32, usize)>,
    spawn: Option<BootSpawnRingCapsV1>,
    telemetry: Option<BootCapRangeV1>,
    log: Option<BootCapRangeV1>,
    storage_channel: Option<BootCapRangeV1>,
    home_channel: Option<BootCapRangeV1>,
    input_evidence: Option<BootCapRangeV1>,
    net_socket: Option<BootCapRangeV1>,
    grants: Vec<BootDmaPoolGrantV1>,
    header: ExoAbiHeaderV1,
}

pub(super) struct NativeResources {
    inner: Mutex<Custody>,
}

fn reserve<T>(count: usize) -> Result<Vec<T>, BootInfoLiteError> {
    let mut value = Vec::new();
    value
        .try_reserve_exact(count)
        .map_err(|_| BootInfoLiteError::BadLayout)?;
    Ok(value)
}

fn dimension(value: Option<&str>, default: u32) -> Result<u32, BootInfoLiteError> {
    match value {
        None => Ok(default),
        Some(value) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => value
            .parse::<u32>()
            .ok()
            .filter(|v| *v != 0)
            .ok_or(BootInfoLiteError::BadLayout),
        _ => Err(BootInfoLiteError::BadLayout),
    }
}

impl NativeResources {
    #[cfg(test)]
    pub(super) fn reserve(
        boot: &BootInfo,
        targets: &[BootInfoLiteTargetV1],
        owner: u32,
        width: Option<&str>,
        height: Option<&str>,
    ) -> Result<Arc<Self>, BootInfoLiteError> {
        Self::reserve_with_input_channels(boot, targets, owner, width, height, false)
    }
    pub(super) fn reserve_with_input_channels(
        boot: &BootInfo,
        targets: &[BootInfoLiteTargetV1],
        owner: u32,
        width: Option<&str>,
        height: Option<&str>,
        input_channels: bool,
    ) -> Result<Arc<Self>, BootInfoLiteError> {
        if owner != libos_common::spawn_policy::ORCHESTRATOROS_PID
            || !boot.is_valid_tlv()
            || !boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1)
            || !boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1)
            || (input_channels
                && (!targets.iter().any(|t| {
                    matches!(
                        t.role,
                        BootInfoLiteRoleV1::Display | BootInfoLiteRoleV1::CpuDisplay
                    )
                }) || !targets
                    .iter()
                    .any(|t| t.role == BootInfoLiteRoleV1::Diagnostics)))
            || targets.is_empty()
            || targets.len() > 4
            || targets.iter().enumerate().any(|(i, t)| {
                !t.is_valid()
                    || targets[..i]
                        .iter()
                        .any(|old| old.target_pid == t.target_pid)
            })
        {
            return Err(BootInfoLiteError::BadLayout);
        }
        // This is an explicit native supply entry, never fallback from a
        // malformed or already supplied DMA/ring source. Preserve all other
        // input records byte-for-byte, including unknown future record types.
        let header = unsafe { core::ptr::read(boot as *const BootInfo as *const ExoAbiHeaderV1) };
        let input = unsafe {
            core::slice::from_raw_parts(
                boot as *const BootInfo as *const u8,
                header.bootinfo_len as usize,
            )
        };
        let mut preserved = reserve(input.len())?;
        preserved.extend_from_slice(&input[..header.header_len as usize]);
        let records = &input[header.header_len as usize..];
        for record in unsafe { BootRecordIter::new(records.as_ptr(), records.len()) } {
            match record.header.record_type {
                BOOTREC_DMA_POOL_GRANTS
                | BOOTREC_SPAWN_RING_CAPS
                | BOOTREC_TELEMETRY_RING_CAPS
                | BOOTREC_LOG_RING_CAPS
                | abi::bootinfo::BOOTREC_HOME_PAGE_CAPS_V1
                | BOOTREC_STORAGE_CAPS
                | abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1
                | abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1 => {
                    return Err(BootInfoLiteError::BadLayout);
                }
                BOOTREC_FB => {
                    if record.payload.iter().any(|byte| *byte != 0) {
                        return Err(BootInfoLiteError::BadLayout);
                    }
                }
                BOOTREC_CAP_ARRAY | abi::bootinfo::BOOTREC_END => {}
                _ => {
                    let end = record.offset + record_total_len(record.payload.len());
                    preserved.extend_from_slice(&records[record.offset..end]);
                }
            }
        }
        let original = unsafe { boot.cap_array() };
        let mut batches = reserve(MAX_BATCHES)?;
        let mut total = original.len();
        let mut push = |count: usize, usage: Use| -> Result<usize, BootInfoLiteError> {
            if !(1..=MAX_BATCH).contains(&count) || batches.len() == MAX_BATCHES {
                return Err(BootInfoLiteError::BadLayout);
            }
            let offset = total;
            total = total
                .checked_add(count)
                .ok_or(BootInfoLiteError::BadLayout)?;
            batches.push(Batch {
                count,
                offset,
                usage,
                result: None,
            });
            Ok(offset)
        };
        let display = targets
            .iter()
            .any(|t| t.role == BootInfoLiteRoleV1::Display);
        let framebuffer = if display {
            // These are the existing product dimensions, now owned by libOS.
            // Invalid overrides fail before any RAM effect, without clamping.
            let default = libos_common::display_size::DisplaySize::DEFAULT;
            let width = dimension(width, default.width)?;
            let height = dimension(height, default.height)?;
            let pitch = width.checked_mul(4).ok_or(BootInfoLiteError::BadLayout)?;
            let pages = (u64::from(pitch) * u64::from(height))
                .checked_add(4095)
                .and_then(|n| usize::try_from(n / 4096).ok())
                .ok_or(BootInfoLiteError::BadLayout)?;
            let pid = libos_common::spawn_policy::DISPLAYOS_PID;
            let offset = push(pages, Use::Dma(pid))?;
            push(18, Use::Dma(pid))?;
            push(1024, Use::Dma(pid))?;
            Some((width, height, offset))
        } else {
            None
        };
        let net_socket = if targets
            .iter()
            .any(|t| t.role == BootInfoLiteRoleV1::Network)
        {
            push(12, Use::Dma(libos_common::spawn_policy::NETWORKOS_PID))?;
            let count = abi::net::NET_XCHAN_V1_SLOT_COUNT * abi::net::NET_XCHAN_V1_PAGES_PER_SLOT;
            Some(BootCapRangeV1 {
                offset: push(count, Use::SharedData)? as u32,
                count: count as u32,
            })
        } else {
            None
        };
        // The transport is always needed by the native service owner, even
        // when a caller's selected products contain no Display projection.
        let mut ring = || -> Result<BootCapRangeV1, BootInfoLiteError> {
            let offset = push(RING_BATCH, Use::CpuCoherentSpawn)?;
            push(
                RING_PAGES
                    .checked_sub(RING_BATCH)
                    .ok_or(BootInfoLiteError::BadLayout)?,
                Use::CpuCoherentSpawn,
            )?;
            Ok(BootCapRangeV1 {
                offset: offset as u32,
                count: RING_PAGES as u32,
            })
        };
        let spawn = Some(BootSpawnRingCapsV1 {
            req: ring()?,
            resp: ring()?,
        });
        let telemetry = if targets
            .iter()
            .any(|target| BootInfoProjectionPolicyV1::for_target(*target).telemetry)
        {
            let count = libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT;
            Some(BootCapRangeV1 {
                offset: push(count, Use::SharedData)? as u32,
                count: count as u32,
            })
        } else {
            None
        };
        let log = if targets
            .iter()
            .any(|target| BootInfoProjectionPolicyV1::for_target(*target).log)
        {
            let count = libos_common::log_ring::LOG_RING_PAGE_COUNT;
            Some(BootCapRangeV1 {
                offset: push(count, Use::SharedData)? as u32,
                count: count as u32,
            })
        } else {
            None
        };
        // storage.request_channel.v1: one SharedData run owned by this
        // allocator, projected unchanged to StorageOS and its client. Only a
        // selected StorageOS target creates a channel; clients never do.
        let storage_channel = if targets
            .iter()
            .any(|target| target.role == BootInfoLiteRoleV1::Storage)
        {
            let count = abi::storage_channel::STORAGE_CHANNEL_PAGES_V1;
            Some(BootCapRangeV1 {
                offset: push(count, Use::SharedData)? as u32,
                count: count as u32,
            })
        } else {
            None
        };
        // The /home channel, then the package store read window in the same
        // run and record (`abi::storage::store_pages::HOME_RECORD_PAGES`).
        let home_channel = if storage_channel.is_some() {
            let count = abi::storage::store_pages::HOME_RECORD_PAGES;
            Some(BootCapRangeV1 {
                offset: push(count, Use::SharedData)? as u32,
                count: count as u32,
            })
        } else {
            None
        };
        let input_evidence = if input_channels {
            Some(BootCapRangeV1 {
                offset: push(abi::input_evidence::TOTAL_PAGES as usize, Use::SharedData)? as u32,
                count: abi::input_evidence::TOTAL_PAGES,
            })
        } else {
            None
        };
        let mut caps = reserve(total)?;
        caps.extend_from_slice(original);
        let mut receipts = reserve(total)?;
        receipts.resize(total, ClaimReceiptV1::default());
        let mut results = reserve(total)?;
        results.resize(total, None);
        let grants = reserve(4)?;
        let source_size = preserved
            .len()
            .checked_add(record_total_len(
                total
                    .checked_mul(size_of::<Capability>())
                    .ok_or(BootInfoLiteError::BadLayout)?,
            ))
            .and_then(|n| {
                n.checked_add(record_total_len(
                    size_of::<BootDmaPoolGrantsHeaderV1>() + 4 * size_of::<BootDmaPoolGrantV1>(),
                ))
            })
            .and_then(|n| {
                n.checked_add(
                    record_total_len(size_of::<BootFbInfo>())
                        + record_total_len(size_of::<BootSpawnRingCapsV1>())
                        + (usize::from(telemetry.is_some())
                            + usize::from(log.is_some())
                            + usize::from(storage_channel.is_some())
                            + usize::from(home_channel.is_some()))
                            * record_total_len(size_of::<BootCapRangeV1>())
                        + usize::from(net_socket.is_some())
                            * record_total_len(abi::net::BootNetSocketCapsV1::BYTES)
                        + usize::from(input_evidence.is_some())
                            * record_total_len(core::mem::size_of::<abi::input_evidence::Grant>())
                        + record_total_len(0),
                )
            })
            .filter(|n| *n <= BOOTINFO_BLOCK_BYTES)
            .ok_or(BootInfoLiteError::BadLayout)?;
        let mut words = reserve(source_size.div_ceil(8))?;
        words.resize(source_size.div_ceil(8), 0);
        // Every durable storage allocation precedes the first syscall. The
        // publication owner retains this Arc during success, failure, unwind.
        Ok(Arc::new(Self {
            inner: Mutex::new(Custody {
                phase: Phase::Reserved,
                failure: None,
                batches,
                caps,
                receipts,
                results,
                preserved,
                source: Arc::new(NativeSource { words }),
                framebuffer,
                spawn,
                telemetry,
                log,
                storage_channel,
                home_channel,
                input_evidence,
                net_socket,
                grants,
                header,
            }),
        }))
    }

    pub(super) fn prepare_with(
        &self,
        mut allocate: impl FnMut(usize, UnmappedRamModeV1) -> isize,
        mut observe: impl FnMut(u32, u32, &mut ClaimReceiptV1) -> isize,
    ) -> Result<(), BootInfoLiteError> {
        let count = {
            let mut inner = self.inner.lock();
            if inner.phase != Phase::Reserved {
                return Err(BootInfoLiteError::PreparationInProgress);
            }
            inner.phase = Phase::Allocating;
            inner.batches.len()
        };
        for index in 0..count {
            let (pages, offset, mode) = {
                let mut inner = self.inner.lock();
                inner.phase = Phase::Allocating;
                let batch = &inner.batches[index];
                (batch.count, batch.offset, batch.mode())
            };
            // No publication/custody lock crosses either syscall.
            let result = allocate(pages, mode);
            let first = {
                let mut inner = self.inner.lock();
                inner.batches[index].result = Some(result);
                let range = u32::try_from(result).ok().and_then(|first| {
                    let end = first.checked_add(pages as u32)?;
                    (first != 0 && first >> 28 == 0 && (end - 1) >> 28 == 0).then_some((first, end))
                });
                let valid = range.filter(|(first, end)| {
                    !inner
                        .caps
                        .iter()
                        .any(|c| c.res_id >= *first && c.res_id < *end)
                });
                let Some((first, _)) = valid else {
                    return Err(inner.fail(FailureStage::Allocation, index, result));
                };
                inner.phase = Phase::Observing;
                first
            };
            for ordinal in 0..pages {
                let resource = first + ordinal as u32;
                let mut receipt = ClaimReceiptV1::default();
                let result = observe(resource, mode.rights(), &mut receipt);
                let mut inner = self.inner.lock();
                inner.receipts[offset + ordinal] = receipt;
                inner.results[offset + ordinal] = Some(result);
                if result != 0
                    || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
                    || receipt.capability.res_id != resource
                    || receipt.capability.rights != mode.rights()
                {
                    return Err(inner.fail(FailureStage::ClaimObservation, index, result));
                }
                inner.caps.push(receipt.capability);
            }
        }
        let mut inner = self.inner.lock();
        if inner.publish_source().is_err() {
            return Err(inner.fail(FailureStage::SourceConstruction, count, 0));
        }
        inner.phase = Phase::Ready;
        Ok(())
    }

    pub(super) fn prepare(&self) -> Result<(), BootInfoLiteError> {
        self.prepare_with(
            |count, mode| unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                    count,
                    mode as usize,
                    0,
                )
            },
            |resource, rights, receipt| unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_CLAIM,
                    resource as usize,
                    rights as usize,
                    receipt as *mut ClaimReceiptV1 as usize,
                )
            },
        )?;
        let inner = self.inner.lock();
        if let Some(range) = inner.home_channel {
            let start = range.offset as usize;
            let pair = inner
                .caps
                .get(start..start + 2)
                .and_then(|slice| <[Capability; 2]>::try_from(slice).ok())
                .ok_or(BootInfoLiteError::BadLayout)?;
            let mut known = super::HOME_PAGE_GRANTS.lock();
            if known.is_some_and(|old| old != pair) {
                return Err(BootInfoLiteError::BadLayout);
            }
            *known = Some(pair);
            let window = inner
                .caps
                .get(start + 2..start + range.count as usize)
                .filter(|window| window.len() == abi::storage::store_pages::CHANNEL_PAGES)
                .ok_or(BootInfoLiteError::BadLayout)?;
            let mut store = super::STORE_PAGE_GRANTS.lock();
            if store.as_deref().is_some_and(|old| old != window) {
                return Err(BootInfoLiteError::BadLayout);
            }
            *store = Some(window.to_vec());
        }
        Ok(())
    }

    pub(super) fn source(&self) -> Result<Arc<NativeSource>, BootInfoLiteError> {
        let inner = self.inner.lock();
        if inner.phase != Phase::Ready {
            return Err(BootInfoLiteError::PreparationInProgress);
        }
        Ok(Arc::clone(&inner.source))
    }
}

fn put_record(
    out: &mut [u8],
    cursor: &mut usize,
    kind: u16,
    payload: &[u8],
) -> Result<(), BootInfoLiteError> {
    let size = record_total_len(payload.len());
    let end = cursor
        .checked_add(size)
        .filter(|n| *n <= out.len())
        .ok_or(BootInfoLiteError::BadLayout)?;
    let header = BootRecordHeader {
        record_type: kind,
        version: BOOTREC_VERSION_V1,
        len: payload.len() as u32,
    };
    out[*cursor..*cursor + size_of::<BootRecordHeader>()].copy_from_slice(as_bytes(&header));
    out[*cursor + size_of::<BootRecordHeader>()
        ..*cursor + size_of::<BootRecordHeader>() + payload.len()]
        .copy_from_slice(payload);
    *cursor = end;
    Ok(())
}

impl Custody {
    // A bounded, nonsecret failure record belongs to the existing owner. Keep
    // this cold transition observable in a debug=1 guest without reading any
    // capability field. It is diagnostic state, never acceptance evidence.
    #[inline(never)]
    fn fail(
        &mut self,
        stage: FailureStage,
        batch: usize,
        syscall_result: isize,
    ) -> BootInfoLiteError {
        self.phase = Phase::Failed;
        self.failure = Some(Failure {
            _stage: stage,
            _batch: batch,
            _syscall_result: syscall_result,
        });
        BootInfoLiteError::BadLayout
    }

    fn publish_source(&mut self) -> Result<(), BootInfoLiteError> {
        for batch in &self.batches {
            if let Use::Dma(pid) = batch.usage {
                let caps = &self.caps[batch.offset..batch.offset + batch.count];
                let digest = boot_dma_capability_digest(caps);
                self.grants.push(BootDmaPoolGrantV1 {
                    grant_id: boot_dma_grant_id(
                        pid,
                        abi::bootinfo::BOOT_DMA_POOL_GRANT_GENERATION_V1,
                        batch.offset as u32,
                        batch.count as u32,
                        digest,
                    ),
                    owner_pid: pid,
                    generation: abi::bootinfo::BOOT_DMA_POOL_GRANT_GENERATION_V1,
                    offset: batch.offset as u32,
                    count: batch.count as u32,
                    capability_digest: digest,
                });
            }
        }
        let source = Arc::get_mut(&mut self.source).ok_or(BootInfoLiteError::AlreadyInitialized)?;
        let out = source.bytes_mut();
        out[..self.preserved.len()].copy_from_slice(&self.preserved);
        let mut cursor = self.preserved.len();
        put_record(
            out,
            &mut cursor,
            BOOTREC_CAP_ARRAY,
            as_bytes_slice(&self.caps),
        )?;
        // Empty DMA records are invalid; a storage/diagnostics-only source needs none.
        if !self.grants.is_empty() {
            let digest = boot_dma_pool_canonical_digest(&self.grants);
            let header = BootDmaPoolGrantsHeaderV1 {
                schema_version: BOOT_DMA_POOL_GRANT_SCHEMA_V1,
                entry_size: size_of::<BootDmaPoolGrantV1>() as u16,
                entry_count: self.grants.len() as u16,
                reserved0: 0,
                abi_major: self.header.abi_major,
                abi_minor: self.header.abi_minor,
                arch_id: self.header.arch_id,
                reserved1: [0; 3],
                grantor_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
                reserved2: 0,
                record_identity: boot_dma_pool_record_identity(
                    self.header.abi_major,
                    self.header.abi_minor,
                    self.header.arch_id,
                    libos_common::spawn_policy::ORCHESTRATOROS_PID,
                    digest,
                ),
                canonical_digest: digest,
            };
            // Write one typed record directly into preallocated aligned storage.
            let payload_len = size_of::<BootDmaPoolGrantsHeaderV1>()
                + self.grants.len() * size_of::<BootDmaPoolGrantV1>();
            let record = BootRecordHeader {
                record_type: BOOTREC_DMA_POOL_GRANTS,
                version: BOOTREC_VERSION_V1,
                len: payload_len as u32,
            };
            for bytes in [
                as_bytes(&record),
                as_bytes(&header),
                as_bytes_slice(&self.grants),
            ] {
                let end = cursor
                    .checked_add(bytes.len())
                    .filter(|n| *n <= out.len())
                    .ok_or(BootInfoLiteError::BadLayout)?;
                out[cursor..end].copy_from_slice(bytes);
                cursor = end;
            }
            cursor = align_up(cursor, BOOTINFO_ALIGN);
        }
        if let Some((width, height, offset)) = self.framebuffer {
            let fb = BootFbInfo {
                width,
                height,
                pitch: width * 4,
                bpp: 32,
                fb_range_cap: abi::bootinfo::BootCapability {
                    res_id: self.caps[offset].res_id,
                    rights: self.caps[offset].rights,
                    mac: self.caps[offset].mac,
                },
            };
            put_record(out, &mut cursor, BOOTREC_FB, as_bytes(&fb))?;
        }
        if let Some(spawn) = self.spawn {
            put_record(out, &mut cursor, BOOTREC_SPAWN_RING_CAPS, as_bytes(&spawn))?;
        }
        for (kind, range) in [
            (BOOTREC_TELEMETRY_RING_CAPS, self.telemetry),
            (BOOTREC_LOG_RING_CAPS, self.log),
            (BOOTREC_STORAGE_CAPS, self.storage_channel),
            (abi::bootinfo::BOOTREC_HOME_PAGE_CAPS_V1, self.home_channel),
        ] {
            if let Some(range) = range {
                put_record(out, &mut cursor, kind, as_bytes(&range))?;
            }
        }
        if let Some(range) = self.net_socket {
            let channels = abi::net::BootNetSocketCapsV1::new(
                0,
                abi::net::NET_XCHAN_V1_SLOT_COUNT as u16,
                range.offset,
                &self.caps,
            )
            .ok_or(BootInfoLiteError::BadLayout)?;
            put_record(
                out,
                &mut cursor,
                abi::bootinfo::BOOTREC_NET_SOCKET_CAPS_V1,
                &channels.encode(),
            )?;
        }
        if let Some(range) = self.input_evidence {
            let grant = abi::input_evidence::Grant::new(
                abi::input_evidence::CONTROLLER,
                libos_common::spawn_policy::ORCHESTRATOROS_PID,
                libos_common::spawn_policy::ORCHESTRATOROS_PID,
                1,
                range,
                &self.caps,
            )
            .ok_or(BootInfoLiteError::BadLayout)?;
            put_record(
                out,
                &mut cursor,
                abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1,
                as_bytes(&grant),
            )?;
        }
        put_record(out, &mut cursor, abi::bootinfo::BOOTREC_END, &[])?;
        self.header.bootinfo_len = cursor as u32;
        out[..size_of::<ExoAbiHeaderV1>()].copy_from_slice(&encode_bootinfo_header(&self.header));
        let boot = source.boot_info()?;
        if !self.grants.is_empty() {
            unsafe { boot.dma_pool_grants_view() }.map_err(|_| BootInfoLiteError::BadLayout)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use core::cell::Cell;

    // Host-only stand-ins for syscall outputs; never guest evidence or MAC
    // authentication. The real projector/parser consume the resulting bytes.
    fn input() -> Vec<u64> {
        let arch = if cfg!(target_arch = "aarch64") {
            abi::version::EXO_ABI_ARCH_AARCH64
        } else {
            abi::version::EXO_ABI_ARCH_X86_64
        };
        let mut header = ExoAbiHeaderV1 {
            magic: abi::version::EXO_ABI_MAGIC,
            abi_major: abi::version::EXO_ABI_MAJOR,
            abi_minor: abi::version::EXO_ABI_MINOR,
            header_len: 32,
            arch_id: arch,
            endian: abi::version::EXO_ABI_ENDIAN_LE,
            ptr_width: 64,
            callconv: if cfg!(target_arch = "aarch64") {
                abi::version::EXO_ABI_CALLCONV_AAPCS64
            } else {
                abi::version::EXO_ABI_CALLCONV_SYSV64
            },
            feature_bits_len: 1,
            reserved0: 0,
            bootinfo_len: 0,
        };
        let mut bytes = encode_bootinfo_header(&header).to_vec();
        let features = abi::version::exo_abi_feature_word_for_arch(arch)
            | abi::version::EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1
            | abi::version::EXO_ABI_FEATURE_SHARED_UNMAPPED_RAM_V1
            | abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1;
        bytes.extend_from_slice(&features.to_le_bytes());
        push_record(
            &mut bytes,
            BOOTREC_CAP_ARRAY,
            as_bytes_slice(&[Capability::default(); 6]),
        );
        push_record(&mut bytes, BOOTREC_MEM_TOTAL, &0x80000000u64.to_le_bytes());
        push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
        header.bootinfo_len = bytes.len() as u32;
        bytes[..size_of::<ExoAbiHeaderV1>()].copy_from_slice(&encode_bootinfo_header(&header));
        bytes
            .chunks_exact(8)
            .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
            .collect()
    }

    fn boot(words: &[u64]) -> &BootInfo {
        unsafe { BootInfo::from_ptr(words.as_ptr().cast()).unwrap() }
    }

    fn selected() -> [BootInfoLiteTargetV1; 4] {
        [
            BootInfoLiteTargetV1::storage(3),
            BootInfoLiteTargetV1::display(2),
            BootInfoLiteTargetV1::network(4),
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        ]
    }

    fn owner(words: &[u64]) -> Arc<NativeResources> {
        NativeResources::reserve(
            boot(words),
            &selected(),
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            None,
            None,
        )
        .unwrap()
    }

    fn observe(resource: u32, rights: u32, receipt: &mut ClaimReceiptV1) -> isize {
        *receipt = ClaimReceiptV1::new(
            Capability {
                res_id: resource,
                rights,
                mac: u64::from(resource) + 19,
            },
            ClaimDispositionV1::AlreadyOwnedByCaller,
        );
        0
    }

    #[test]
    fn cpu_display_real_native_supply_projection_readonly_and_exact_request_plan() {
        cpu_display_native_plan_fixture(Capability {
            res_id: ResId::make(abi::capability::EVENT_TX_RESOURCE_TYPE_V1, 0x451).0,
            rights: (Rights::R | Rights::W | Rights::D | Rights::S).bits(),
            mac: 0x4510,
        });
    }

    pub(crate) fn cpu_display_native_plan_fixture(doorbell: Capability) {
        use abi::capability::CapabilityDomain;
        use libos_common::namespace_plan::NamespaceProvisioningPlan;
        let words = input();
        let cpu = BootInfoLiteTargetV1::cpu_display(2);
        let targets = [cpu, BootInfoLiteTargetV1::diagnostics(5)];
        let owner = NativeResources::reserve_with_input_channels(
            boot(&words),
            &targets,
            1,
            None,
            None,
            true,
        )
        .unwrap();
        let mut next = 0x10000;
        let mut batches = Vec::new();
        owner
            .prepare_with(
                |count, mode| {
                    batches.push((count, mode));
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        assert_eq!(batches.len(), 7);
        assert!(
            batches
                .iter()
                .all(|(_, mode)| *mode == UnmappedRamModeV1::SharedData)
        );
        let source = owner.source().unwrap();
        let bundle = build_bootinfo_lite_bundle(source.boot_info().unwrap(), &targets).unwrap();
        let projection = &bundle.exact_service_projections[0];
        assert_eq!(projection.readonly_sources.len(), 1);
        assert!(
            projection
                .readonly_sources
                .iter()
                .all(|s| cpu_data_capability(s.source))
        );
        let projected_words: Vec<u64> = projection
            .state
            .bytes
            .chunks_exact(8)
            .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
            .collect();
        assert!(libos_common::gio_cpu_bootinfo::valid_display(
            boot(&projected_words),
            2
        ));
        assert!(!libos_common::gio_cpu_bootinfo::valid_display(
            boot(&projected_words),
            18
        ));
        // The standard TLV parser accepts a well-formed physical storage
        // transport. Its presence alone disqualifies this CPU-only display.
        let proposal = abi::virtio_pci_bootinfo::StorageTransportV1::new(
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
            libos_common::spawn_policy::DISPLAYOS_PID,
            2,
            abi::virtio_pci_bootinfo::StorageTransportEntryV1 {
                binding: abi::capability::CapToken {
                    res_id: 0xf000_0302,
                    rights: 3,
                    mac: 19,
                },
                endpoint: 40,
                endpoint_resource: 0xf000_0102,
                endpoint_incarnation: 12,
                virtual_start: 0x0000_0003_3602_0000,
                byte_len: 16384,
                common_offset: 0,
                common_len: 56,
                notify_offset: 4096,
                notify_len: 128,
                notify_multiplier: 4,
                isr_offset: 8192,
                isr_len: 1,
                device_offset: 12288,
                device_len: 8,
            },
        )
        .unwrap();
        let proposed = super::super::capability_delivery::append_proposal_record(
            &projection.state.bytes,
            abi::bootinfo::BOOTREC_STORAGE_TRANSPORT_V1,
            &proposal.encode(),
        )
        .unwrap();
        let with_storage = proposed
            .chunks_exact(8)
            .map(|word| u64::from_ne_bytes(word.try_into().unwrap()))
            .collect::<Vec<_>>();
        assert!(boot(&with_storage).is_valid_tlv());
        assert!(!libos_common::gio_cpu_bootinfo::valid_display(
            boot(&with_storage),
            libos_common::spawn_policy::DISPLAYOS_PID
        ));
        let publication = Mutex::new(BootInfoLitePublicationV1::Ready(bundle));
        let prepared = || {
            prepare_for_creation_from(
                &publication,
                BootInfoCreationTargetV1::ExactReserved(cpu),
                None,
                &[],
            )
            .unwrap()
        };
        let plan = |cap| {
            let mut plan = NamespaceProvisioningPlan::root();
            plan.select_bootstrap_reserved_target(2).unwrap();
            plan.add_capability_for_domain(CapabilityDomain::GENERIC, cap)
                .unwrap();
            plan
        };
        let mut correct = plan(doorbell);
        let bound = prepared()
            .with_cpu_request_doorbell(doorbell)
            .unwrap()
            .bind_plan(&mut correct)
            .unwrap();
        assert!(correct.iommu_bindings().is_empty());
        assert_eq!(
            correct
                .capabilities()
                .iter()
                .filter(|g| !cpu_data_capability(g.capability))
                .count(),
            1
        );
        assert!(
            correct
                .capabilities()
                .iter()
                .filter_map(|g| g.readonly_target)
                .all(|preview| cpu_data_capability(preview.capability))
        );
        // Same resource is insufficient: the full resident token is private.
        for foreign in [
            Capability {
                mac: doorbell.mac + 1,
                ..doorbell
            },
            Capability {
                res_id: doorbell.res_id + 1,
                ..doorbell
            },
        ] {
            assert!(
                prepared()
                    .with_cpu_request_doorbell(doorbell)
                    .unwrap()
                    .bind_plan(&mut plan(foreign))
                    .is_err()
            );
        }
        let mut extra = plan(doorbell);
        extra
            .add_capability(Capability {
                res_id: 0x8000,
                rights: 0x63,
                mac: 8,
            })
            .unwrap();
        assert!(
            prepared()
                .with_cpu_request_doorbell(doorbell)
                .unwrap()
                .bind_plan(&mut extra)
                .is_err()
        );
        assert!(prepared().bind_plan(&mut plan(doorbell)).is_err());
        let effects = Cell::new(0);
        bound
            .create_with(&correct, |image| {
                let words: Vec<u64> = image
                    .as_bytes()
                    .chunks_exact(8)
                    .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
                    .collect();
                assert!(libos_common::gio_cpu_bootinfo::valid_display(
                    boot(&words),
                    2
                ));
                effects.set(effects.get() + 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(effects.get(), 1);
    }

    #[test]
    fn cpu_display_mixed_pid_roles_reject_before_native_allocation_or_projection() {
        let words = input();
        let cpu = BootInfoLiteTargetV1::cpu_display(2);
        let display = BootInfoLiteTargetV1::display(2);
        for targets in [[cpu, display], [display, cpu]] {
            assert!(
                NativeResources::reserve_with_input_channels(
                    boot(&words),
                    &targets,
                    1,
                    None,
                    None,
                    false,
                )
                .is_err()
            );
            assert!(build_bootinfo_lite_bundle(boot(&words), &targets).is_err());
        }
    }

    #[test]
    fn cpu_display_rejects_required_cpu_range_aliasing_same_pid_dma_or_irq() {
        let words = input();
        let owner = NativeResources::reserve_with_input_channels(
            boot(&words),
            &selected(),
            1,
            None,
            None,
            true,
        )
        .unwrap();
        let mut next = 0x10000;
        owner
            .prepare_with(
                |count, _| {
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        let source = owner.source().unwrap();
        let parent = source.boot_info().unwrap();
        let caps = unsafe { parent.cap_array() };
        let spawn = unsafe { parent.spawn_ring_caps() }.unwrap();
        let grant = unsafe { parent.dma_pool_grants_view() }.unwrap().entries[0];
        assert_eq!(grant.owner_pid, 2);
        let dma = caps[grant.offset as usize];
        let irq = Capability {
            res_id: 0x1000_0023,
            rights: abi::pci_irq::RIGHTS,
            mac: 73,
        };
        let cap_offset = caps.as_ptr() as usize - source.words.as_ptr() as usize;
        for alias in [dma, irq] {
            let mut changed = source.words.clone();
            let at = cap_offset + spawn.req.offset as usize * size_of::<Capability>();
            unsafe {
                core::ptr::write_unaligned(
                    changed
                        .as_mut_ptr()
                        .cast::<u8>()
                        .add(at)
                        .cast::<Capability>(),
                    alias,
                )
            };
            assert!(
                build_bootinfo_lite_bundle(
                    boot(&changed),
                    &[
                        BootInfoLiteTargetV1::cpu_display(2),
                        BootInfoLiteTargetV1::diagnostics(5),
                    ]
                )
                .is_err()
            );
        }
    }

    #[test]
    fn native_irq_grants_preserve_exact_transfer_rights_for_display_and_storage() {
        let words = input();
        let mut bytes = as_bytes_slice(&words).to_vec();
        let cap = Capability {
            res_id: 0x10000023,
            rights: abi::pci_irq::RIGHTS,
            mac: 27,
        };
        let other = Capability {
            res_id: 0x10000024,
            mac: 28,
            ..cap
        };
        let storage_irq = Capability {
            res_id: 0x10000026,
            mac: 30,
            ..cap
        };
        let entry = abi::pci_irq::Entry {
            endpoint: 24,
            intid: 35,
            trigger: 4,
            controller: 9,
            bus: 0,
            device: 3,
            function: 0,
            pin: 1,
            vendor_id: 0x1af4,
            device_id: 0x1052,
            capability: cap,
        };
        let block = abi::pci_irq::Entry {
            endpoint: 40,
            device: 5,
            intid: 38,
            device_id: 0x1042,
            capability: storage_irq,
            ..entry
        };
        let entries = [
            entry,
            abi::pci_irq::Entry {
                endpoint: 32,
                device: 4,
                ..entry
            },
            abi::pci_irq::Entry {
                endpoint: 8,
                device: 1,
                intid: 36,
                device_id: 0x1050,
                capability: other,
                ..entry
            },
            block,
        ];
        let mut header =
            unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let start = header.header_len as usize + size_of::<BootRecordHeader>();
        bytes[start..start + 16].copy_from_slice(as_bytes(&cap));
        bytes[start + 16..start + 32].copy_from_slice(as_bytes(&other));
        bytes[start + 32..start + 48].copy_from_slice(as_bytes(&storage_irq));
        bytes.truncate(bytes.len() - record_total_len(0));
        let irq = abi::pci_irq::Header::new(
            1,
            1,
            1,
            abi::proof::Digest256::from_bytes([7; 32]),
            &entries,
        )
        .unwrap();
        let mut payload = as_bytes(&irq).to_vec();
        let status = abi::pci_irq::DiscoveryStatus {
            version: 1,
            size: 56,
            code: abi::pci_irq::DISCOVERY_READY,
            source_owner: 1,
            target_pid: 1,
            discovered: 4,
            routed: 4,
            firmware_digest: irq.firmware_digest,
        };
        push_record(
            &mut bytes,
            abi::bootinfo::BOOTREC_PCI_IRQ_DISCOVERY_V1,
            as_bytes(&status),
        );
        payload.extend_from_slice(as_bytes_slice(&entries));
        push_record(
            &mut bytes,
            abi::bootinfo::BOOTREC_PCI_IRQ_GRANTS_V1,
            &payload,
        );
        push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
        header.bootinfo_len = bytes.len() as u32;
        bytes[..size_of::<ExoAbiHeaderV1>()].copy_from_slice(&encode_bootinfo_header(&header));
        let words: Vec<u64> = bytes
            .chunks_exact(8)
            .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
            .collect();
        let owner = owner(&words);
        let mut next = 0x10000isize;
        owner
            .prepare_with(
                |n, _| {
                    let p = next;
                    next += n as isize + 1;
                    p
                },
                observe,
            )
            .unwrap();
        let source = owner.source().unwrap();
        let root = source.boot_info().unwrap();
        let display = selected()
            .into_iter()
            .find(|target| target.role == BootInfoLiteRoleV1::Display)
            .unwrap();
        let mut excess = entries.to_vec();
        excess.push(abi::pci_irq::Entry {
            endpoint: 16,
            device: 2,
            intid: 37,
            capability: Capability {
                res_id: 0x10000025,
                mac: 29,
                ..other
            },
            ..entries[2]
        });
        assert!(project_pci_irq_cohort_entries(excess, display).is_err());
        let mut excess_input = entries.to_vec();
        excess_input.push(abi::pci_irq::Entry {
            endpoint: 16,
            device: 2,
            ..entry
        });
        assert!(project_pci_irq_cohort_entries(excess_input, display).is_err());
        let mut unknown = entries.to_vec();
        unknown.push(abi::pci_irq::Entry {
            endpoint: 16,
            device: 2,
            intid: 37,
            device_id: 0x1042,
            capability: Capability {
                res_id: 0x10000025,
                mac: 29,
                ..other
            },
            ..entries[2]
        });
        assert_eq!(
            project_pci_irq_cohort_entries(unknown, display)
                .unwrap()
                .len(),
            3
        );
        for target in selected() {
            let (projected, _) =
                build_bootinfo_lite_projection(root, target, Some(block.endpoint)).unwrap();
            let storage: Vec<u64> = projected
                .chunks_exact(8)
                .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
                .collect();
            let boot = boot(&storage);
            let view = boot.pci_irq_grants_for_target(target.target_pid).unwrap();
            if target.role == BootInfoLiteRoleV1::Display {
                let view = view.unwrap();
                assert_eq!(view.header.count, 3);
                assert_eq!(
                    view.iter()
                        .filter(|entry| entry.device_id == 0x1052 && entry.capability == cap)
                        .count(),
                    2
                );
                assert_eq!(
                    view.iter()
                        .filter(|entry| entry.device_id == 0x1050 && entry.capability == other)
                        .count(),
                    1
                );
                assert!(
                    view.iter()
                        .all(|entry| entry.capability.rights == abi::pci_irq::RIGHTS)
                );
                let caps = unsafe { boot.cap_array() };
                assert_eq!(caps.iter().filter(|c| c.res_id == cap.res_id).count(), 1);
                assert_eq!(
                    caps.iter().filter(|cap| cap.res_id == other.res_id).count(),
                    1
                );
                assert!(
                    boot.pci_irq_grants_for_target(target.target_pid + 1)
                        .is_err()
                );
            } else if target.role == BootInfoLiteRoleV1::Storage {
                assert_eq!(view.unwrap().iter().collect::<Vec<_>>(), [block]);
                let mut backing = vec![0u8; projected.len() + abi::bootinfo::BOOTINFO_ALIGN];
                let offset = backing.as_ptr().align_offset(abi::bootinfo::BOOTINFO_ALIGN) + 1;
                let unaligned = &mut backing[offset..offset + projected.len()];
                unaligned.copy_from_slice(&projected);
                assert!(unsafe { BootInfo::from_ptr(unaligned.as_ptr()) }.is_none());
                let read = super::super::capability_delivery::storage_irq_for_target;
                assert_eq!(
                    read(unaligned, target.target_pid, status.source_owner),
                    Ok(block)
                );
                assert_eq!(
                    read(unaligned, target.target_pid + 1, status.source_owner),
                    Err(libos_common::Error::PermissionDenied)
                );
                assert_eq!(
                    read(unaligned, target.target_pid, status.source_owner + 1),
                    Err(libos_common::Error::PermissionDenied)
                );
                assert_eq!(
                    read(
                        &unaligned[..unaligned.len() - 1],
                        target.target_pid,
                        status.source_owner
                    ),
                    Err(libos_common::Error::InvalidArgument)
                );

                assert_eq!(
                    boot.pci_irq_discovery_for_target(target.target_pid),
                    Ok(Some(abi::pci_irq::DiscoveryStatus {
                        target_pid: target.target_pid,
                        ..status
                    }))
                );
                assert!(unsafe { boot.virtio_devices() }.is_empty());
                let caps = unsafe { boot.cap_array() };
                assert!(caps.contains(&storage_irq));
                assert!(!caps.contains(&cap));
                assert!(!caps.contains(&other));
            } else {
                assert!(view.is_none());
                assert!(
                    unsafe { boot.cap_array() }
                        .iter()
                        .all(|c| c.res_id >> 28 != 1)
                );
            }
        }
    }
    #[test]
    fn native_ram_supplies_real_projection_and_same_ring_caps_without_reallocation() {
        let words = input();
        let owner = owner(&words);
        let mut next = 0x10000isize;
        let mut batches = Vec::new();
        owner
            .prepare_with(
                |count, mode| {
                    batches.push((count, mode));
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        assert_eq!(
            batches.iter().map(|x| x.0).collect::<Vec<_>>(),
            [
                900,
                18,
                1024,
                12,
                abi::net::NET_XCHAN_V1_PAGES_PER_SLOT * 4,
                4096,
                1,
                4096,
                1,
                libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT,
                libos_common::log_ring::LOG_RING_PAGE_COUNT,
                abi::storage_channel::STORAGE_CHANNEL_PAGES_V1,
                abi::storage::store_pages::HOME_RECORD_PAGES
            ]
        );
        assert!(
            batches[..4]
                .iter()
                .all(|x| x.1 == UnmappedRamModeV1::Transferable)
        );
        assert!(
            batches[4..8]
                .iter()
                .all(|x| x.1 == UnmappedRamModeV1::SharedData)
        );
        assert!(
            batches[8..]
                .iter()
                .all(|x| x.1 == UnmappedRamModeV1::SharedData)
        );
        let source = owner.source().unwrap();
        let parent = source.boot_info().unwrap();
        let parent_rings =
            libos_common::spawn_transport::select_spawn_ring_caps_from_bootinfo(parent).unwrap();
        let bundle = build_bootinfo_lite_bundle(parent, &selected()).unwrap();
        let display = bundle
            .exact_service_projections
            .iter()
            .find(|p| p.target.role == BootInfoLiteRoleV1::Display)
            .unwrap();
        let display = unsafe { BootInfo::from_ptr(display.state.bytes.as_ptr()).unwrap() };
        assert!(display.is_valid_tlv());
        assert_eq!(
            display.cap_count() as usize,
            abi::net::NET_XCHAN_V1_PAGES_PER_SLOT + 900 + 18
                + 1024
                + 8194
                + libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT
                // storage.request_channel.v1 client pages.
                + abi::storage_channel::STORAGE_CHANNEL_PAGES_V1
                + if BootInfoProjectionPolicyV1::for_target(BootInfoLiteTargetV1::display(2)).log {
                    libos_common::log_ring::LOG_RING_PAGE_COUNT
                } else {
                    0
                }
        );
        let grants = unsafe { display.dma_pool_grants_view() }.unwrap();
        assert_eq!(
            grants.entries.iter().map(|g| g.count).collect::<Vec<_>>(),
            [900, 18, 1024]
        );
        assert!(grants.entries.iter().all(|g| g.owner_pid == 2));
        let rings =
            libos_common::spawn_transport::select_spawn_ring_caps_from_bootinfo(display).unwrap();
        assert_eq!(as_bytes_slice(parent_rings.req), as_bytes_slice(rings.req));
        assert_eq!(
            as_bytes_slice(parent_rings.resp),
            as_bytes_slice(rings.resp)
        );
        assert!(
            rings
                .req
                .iter()
                .chain(rings.resp)
                .all(|c| c.rights == UnmappedRamModeV1::SharedData.rights())
        );
        // Same producer -> claim -> parent/projection tokens: CPU-only RAM
        // has no DMA authority and shares no PFN with any DMA grant.
        assert_eq!(UnmappedRamModeV1::SharedData.rights(), 0x63);
        let inventory = unsafe { display.cap_array() };
        for grant in grants.entries {
            for dma in &inventory[grant.offset as usize..(grant.offset + grant.count) as usize] {
                assert!(
                    rings
                        .req
                        .iter()
                        .chain(rings.resp)
                        .all(|ring| ring.res_id != dma.res_id)
                );
            }
        }
        assert_eq!(unsafe { display.fb_info() }.width, 1280);
        assert_eq!(unsafe { display.fb_info() }.height, 720);
        for target in [
            BootInfoLiteTargetV1::storage(3),
            BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
        ] {
            let p = bundle
                .exact_service_projections
                .iter()
                .find(|p| p.target == target)
                .unwrap();
            let projected = unsafe { BootInfo::from_ptr(p.state.bytes.as_ptr()).unwrap() };
            assert_eq!(
                projected.cap_count() as usize,
                if target.role == BootInfoLiteRoleV1::Diagnostics {
                    libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT
                        + libos_common::log_ring::LOG_RING_PAGE_COUNT
                        + abi::net::NET_XCHAN_V1_PAGES_PER_SLOT
                } else {
                    // StorageOS receives its request channel, the two pages
                    // of the home-volume channel and the package store read
                    // window behind them, nothing else.
                    abi::storage_channel::STORAGE_CHANNEL_PAGES_V1
                        + abi::storage::store_pages::HOME_RECORD_PAGES
                }
            );
            // No other service's BootInfo names the home-volume pages.
            let home = unsafe { projected.home_page_caps() };
            if target.role == BootInfoLiteRoleV1::Diagnostics {
                assert!(home.is_empty());
            } else {
                assert_eq!(home.len(), abi::storage::store_pages::HOME_RECORD_PAGES);
                let (first, second) = (home[0].res_id, home[1].res_id);
                assert_eq!(first + 1, second);
                assert!(
                    home.iter()
                        .all(|cap| cap.rights == UnmappedRamModeV1::SharedData.rights())
                );
                let parent_home = unsafe { parent.home_page_caps() };
                assert_eq!(as_bytes_slice(parent_home), as_bytes_slice(home));
            }
        }
        assert!(unsafe { display.home_page_caps() }.is_empty());
        let diag = bundle
            .exact_service_projections
            .iter()
            .find(|p| p.target.role == BootInfoLiteRoleV1::Diagnostics)
            .unwrap();
        assert_eq!(diagnostics_ring_rejection(&diag.state.bytes), Ok(None));
        let diag_boot = unsafe { BootInfo::from_ptr(diag.state.bytes.as_ptr()).unwrap() };
        let display_log =
            unsafe { libos_common::log_ring::select_ring_caps_from_bootinfo(display) };
        let diag_log =
            unsafe { libos_common::log_ring::select_ring_caps_from_bootinfo(diag_boot) }.unwrap();
        let expects_log =
            BootInfoProjectionPolicyV1::for_target(BootInfoLiteTargetV1::display(2)).log;
        assert_eq!(display_log.is_ok(), expects_log);
        if expects_log {
            assert_eq!(display_log.unwrap(), diag_log);
        } else {
            assert_eq!(display_log, Err(libos_common::Error::NotFound));
        }
        assert_eq!(
            unsafe { libos_common::telemetry_ring::select_ring_caps_from_bootinfo(display) }
                .unwrap(),
            unsafe { libos_common::telemetry_ring::select_ring_caps_from_bootinfo(diag_boot) }
                .unwrap()
        );
        assert!(
            owner
                .prepare_with(|_, _| panic!("allocation replay"), observe)
                .is_err()
        );
        assert!(Arc::ptr_eq(&source, &owner.source().unwrap()));
    }

    #[test]
    fn network_supply_projects_exact_shared_slots_and_net_domain_without_dma_alias() {
        use abi::capability::CapabilityDomain;
        use libos_common::namespace_plan::NamespaceProvisioningPlan;
        let words = input();
        let owner = owner(&words);
        let mut next = 0x10000isize;
        owner
            .prepare_with(
                |count, _| {
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        let source = owner.source().unwrap();
        let parent = source.boot_info().unwrap();
        let parent_caps = unsafe { parent.cap_array() };
        let descriptor = unsafe { parent.net_socket_channels() }.unwrap().unwrap();
        assert_eq!((descriptor.first_slot, descriptor.slot_count), (0, 4));
        let parent_dma = unsafe { parent.dma_pool_grants_view() }.unwrap();
        for slot in 0..4 {
            for cap in descriptor.slot_caps(parent_caps, slot).unwrap() {
                assert_eq!({ cap.rights }, UnmappedRamModeV1::SharedData.rights());
                for grant in parent_dma.entries {
                    assert!(
                        !parent_caps[grant.offset as usize..(grant.offset + grant.count) as usize]
                            .iter()
                            .any(|dma| dma.res_id == cap.res_id)
                    );
                }
            }
        }
        let bundle = build_bootinfo_lite_bundle(parent, &selected()).unwrap();
        for projection in &bundle.exact_service_projections {
            let child = unsafe { BootInfo::from_ptr(projection.state.bytes.as_ptr()).unwrap() };
            let channels = unsafe { child.net_socket_channels() }.unwrap();
            let expected = match projection.target.role {
                BootInfoLiteRoleV1::Network => Some((0, 4)),
                BootInfoLiteRoleV1::Display => {
                    Some((abi::net::NET_XCHAN_V1_SLOT_NETWORK as u16, 1))
                }
                BootInfoLiteRoleV1::Diagnostics => Some((2, 1)),
                _ => None,
            };
            assert_eq!(channels.map(|r| (r.first_slot, r.slot_count)), expected);
            if let Some(channels) = channels {
                for slot in channels.first_slot..channels.first_slot + channels.slot_count {
                    assert_eq!(
                        channels.slot_caps(unsafe { child.cap_array() }, slot as usize),
                        descriptor.slot_caps(parent_caps, slot as usize)
                    );
                }
            }
        }
        let publication = Mutex::new(BootInfoLitePublicationV1::Ready(bundle));
        let target = BootInfoLiteTargetV1::network(4);
        let prepared = prepare_for_creation_from(
            &publication,
            BootInfoCreationTargetV1::ExactReserved(target),
            None,
            &[],
        )
        .unwrap();
        let mut plan = NamespaceProvisioningPlan::root();
        plan.select_bootstrap_reserved_target(4).unwrap();
        let bound = prepared.bind_plan(&mut plan).unwrap();
        let grants: Vec<_> = plan
            .capabilities()
            .iter()
            .filter(|g| g.domain == CapabilityDomain::NET)
            .map(|g| g.capability)
            .collect();
        assert_eq!(
            grants,
            parent_caps[descriptor.range.offset as usize
                ..(descriptor.range.offset + descriptor.range.count) as usize]
        );
        assert_eq!(grants.len(), abi::net::NET_XCHAN_V1_PAGES_PER_SLOT * 4);
        bound
            .create_with(&plan, |image| {
                assert!(
                    unsafe { BootInfo::from_ptr(image.as_bytes().as_ptr()).unwrap() }
                        .is_valid_tlv()
                );
                Ok(())
            })
            .unwrap();
        assert!(Arc::ptr_eq(&source, &owner.source().unwrap()));
    }

    #[test]
    fn native_ram_data_rings_follow_selected_consumers_and_require_exact_feature() {
        let telemetry_pages = libos_common::telemetry_ring::TELEMETRY_RING_PAGE_COUNT;
        let log_pages = libos_common::log_ring::LOG_RING_PAGE_COUNT;
        let channel_pages = abi::storage_channel::STORAGE_CHANNEL_PAGES_V1;
        // (target, telemetry, log, storage channel)
        for (target, telemetry, log, channel) in [
            (BootInfoLiteTargetV1::storage(3), false, false, true),
            (BootInfoLiteTargetV1::network(4), true, false, false),
            (BootInfoLiteTargetV1::display(2), true, true, false),
            (
                BootInfoLiteTargetV1::diagnostics(libos_common::spawn_policy::DIAGNOSTICSOS_PID),
                true,
                true,
                false,
            ),
        ] {
            let log = log && BootInfoProjectionPolicyV1::for_target(target).log;
            let mut expected = Vec::new();
            if telemetry {
                expected.push(telemetry_pages);
            }
            if log {
                expected.push(log_pages);
            }
            if channel {
                expected.push(channel_pages);
                // The home-volume channel and the store window exist exactly
                // with the storage service.
                expected.push(abi::storage::store_pages::HOME_RECORD_PAGES);
            }
            let mut words = input();
            words[3] &= !abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1;
            let missing = NativeResources::reserve(boot(&words), &[target], 1, None, None);
            assert!(missing.is_err(), "spawn RAM always requires SharedData");
            words[3] |= abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1;
            let owner = NativeResources::reserve(boot(&words), &[target], 1, None, None).unwrap();
            let mut data_counts = Vec::new();
            let mut next = 0x10000isize;
            owner
                .prepare_with(
                    |count, mode| {
                        if mode == UnmappedRamModeV1::SharedData {
                            data_counts.push(count);
                        }
                        let first = next;
                        next += count as isize + 1;
                        first
                    },
                    observe,
                )
                .unwrap();
            let mut expected_counts = Vec::new();
            if target.role == BootInfoLiteRoleV1::Network {
                expected_counts.push(
                    abi::net::NET_XCHAN_V1_SLOT_COUNT * abi::net::NET_XCHAN_V1_PAGES_PER_SLOT,
                );
            }
            expected_counts.extend_from_slice(&[4096, 1, 4096, 1]);
            expected_counts.extend_from_slice(&expected);
            assert_eq!(data_counts, expected_counts);
            let source = owner.source().unwrap();
            let boot = source.boot_info().unwrap();
            build_bootinfo_lite_bundle(boot, &[target]).unwrap();
            assert_eq!(unsafe { boot.telemetry_ring_caps() }.is_some(), telemetry);
            assert_eq!(unsafe { boot.log_ring_caps() }.is_some(), log);
            assert_eq!(
                unsafe { boot.storage_caps() }.len(),
                if channel { channel_pages } else { 0 }
            );
        }
    }

    #[test]
    fn storage_channel_is_projected_unchanged_to_storageos_and_its_client_only() {
        let words = input();
        let owner = owner(&words);
        let mut next = 0x10000isize;
        owner
            .prepare_with(
                |count, _| {
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        let source = owner.source().unwrap();
        let boot = source.boot_info().unwrap();
        let channel = unsafe { boot.storage_caps() }.to_vec();
        assert_eq!(
            channel.len(),
            abi::storage_channel::STORAGE_CHANNEL_PAGES_V1
        );
        let shared_data = UnmappedRamModeV1::SharedData.rights();
        for cap in &channel {
            let (res_id, rights) = (cap.res_id, cap.rights);
            assert_eq!(ResId(res_id).ty(), 0);
            assert_eq!(rights, shared_data);
        }
        let targets = selected();
        let bundle = build_bootinfo_lite_bundle(boot, &targets).unwrap();
        for (target, projection) in targets.iter().zip(bundle.exact_service_projections.iter()) {
            let projected = unsafe { BootInfo::from_ptr(projection.state.bytes.as_ptr()) }.unwrap();
            let caps = unsafe { projected.storage_caps() };
            match target.role {
                BootInfoLiteRoleV1::Storage | BootInfoLiteRoleV1::Display => {
                    assert_eq!(caps, channel.as_slice(), "{:?}", target.role)
                }
                _ => assert!(caps.is_empty(), "{:?}", target.role),
            }
        }
    }

    #[test]
    fn storage_channel_requires_a_selected_storageos_target() {
        let words = input();
        let display = BootInfoLiteTargetV1::display(2);
        let owner = NativeResources::reserve(boot(&words), &[display], 1, None, None).unwrap();
        let mut next = 0x10000isize;
        owner
            .prepare_with(
                |count, _| {
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        let source = owner.source().unwrap();
        let boot = source.boot_info().unwrap();
        assert!(unsafe { boot.storage_caps() }.is_empty());
        let bundle = build_bootinfo_lite_bundle(boot, &[display]).unwrap();
        let projected =
            unsafe { BootInfo::from_ptr(bundle.exact_service_projections[0].state.bytes.as_ptr()) }
                .unwrap();
        assert!(unsafe { projected.storage_caps() }.is_empty());
    }

    #[test]
    fn native_ram_rejects_preexisting_data_ring_records_before_allocation() {
        for kind in [
            BOOTREC_TELEMETRY_RING_CAPS,
            BOOTREC_LOG_RING_CAPS,
            BOOTREC_STORAGE_CAPS,
        ] {
            let words = input();
            let mut bytes = as_bytes_slice(&words).to_vec();
            bytes.truncate(bytes.len() - record_total_len(0));
            push_record(
                &mut bytes,
                kind,
                as_bytes(&BootCapRangeV1 {
                    offset: 0,
                    count: 1,
                }),
            );
            push_record(&mut bytes, abi::bootinfo::BOOTREC_END, &[]);
            let mut header = unsafe { core::ptr::read(words.as_ptr().cast::<ExoAbiHeaderV1>()) };
            header.bootinfo_len = bytes.len() as u32;
            bytes[..size_of::<ExoAbiHeaderV1>()].copy_from_slice(&encode_bootinfo_header(&header));
            let words: Vec<u64> = bytes
                .chunks_exact(8)
                .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
                .collect();
            assert!(NativeResources::reserve(boot(&words), &selected(), 1, None, None).is_err());
        }
    }

    #[test]
    fn a_large_framebuffer_is_one_batch_and_the_spawn_rings_keep_their_two() {
        let batches = |width, height| {
            let words = input();
            let owner =
                NativeResources::reserve(boot(&words), &selected(), 1, width, height).unwrap();
            let mut next = 0x10000isize;
            let mut calls = Vec::new();
            owner
                .prepare_with(
                    |count, mode| {
                        calls.push((count, mode));
                        let first = next;
                        next += count as isize + 1;
                        first
                    },
                    observe,
                )
                .unwrap();
            calls
        };
        let base = batches(None, None);
        let large = batches(Some("3840"), Some("2160"));
        // The framebuffer is the first batch; nothing else depends on its size.
        assert_eq!(base[0].0, 900);
        assert_eq!(large[0].0, 8100);
        assert_eq!(base[1..], large[1..]);
        // Each ring is 4096 pages and one more, whatever one batch may hold.
        let counts: Vec<_> = large.iter().map(|(count, _)| *count).collect();
        assert!(counts.windows(4).any(|run| run == [4096, 1, 4096, 1]));
        let words = input();
        assert!(
            NativeResources::reserve(boot(&words), &selected(), 1, Some("8192"), Some("8192"))
                .is_err()
        );
    }

    #[test]
    fn input_evidence_has_one_explicit_batch_exact_target_projection_and_no_log_alias() {
        let words = input();
        let owner = NativeResources::reserve_with_input_channels(
            boot(&words),
            &selected(),
            1,
            None,
            None,
            true,
        )
        .unwrap();
        let before = {
            let s = owner.inner.lock();
            (
                s.caps.capacity(),
                s.receipts.capacity(),
                s.results.capacity(),
                s.source.words.capacity(),
            )
        };
        let mut next = 0x10000isize;
        let mut calls = Vec::new();
        owner
            .prepare_with(
                |count, mode| {
                    calls.push((count, mode));
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        assert_eq!(calls.len(), MAX_BATCHES);
        assert_eq!(
            calls[MAX_BATCHES - 3],
            (
                abi::storage_channel::STORAGE_CHANNEL_PAGES_V1,
                UnmappedRamModeV1::SharedData
            )
        );
        assert_eq!(
            calls[MAX_BATCHES - 2],
            (
                abi::storage::store_pages::HOME_RECORD_PAGES,
                UnmappedRamModeV1::SharedData
            )
        );
        assert_eq!(calls[MAX_BATCHES - 1], (6, UnmappedRamModeV1::SharedData));
        let after = {
            let s = owner.inner.lock();
            (
                s.caps.capacity(),
                s.receipts.capacity(),
                s.results.capacity(),
                s.source.words.capacity(),
            )
        };
        assert_eq!(before, after);
        let source = owner.source().unwrap();
        let root = source.boot_info().unwrap();
        let (grant, root_caps) =
            unsafe { root.input_evidence_caps(1, abi::input_evidence::CONTROLLER) }
                .unwrap()
                .unwrap();
        assert_eq!(root_caps.len(), 6);
        let log = unsafe { root.log_ring_caps() }.unwrap();
        assert!(
            root_caps
                .iter()
                .all(|c| log.iter().all(|l| l.res_id != c.res_id))
        );
        for target in selected() {
            let bytes = build_bootinfo_lite(root, target).unwrap();
            let storage: Vec<u64> = bytes
                .chunks_exact(8)
                .map(|b| u64::from_ne_bytes(b.try_into().unwrap()))
                .collect();
            let projected = boot(&storage);
            let purpose = match target.role {
                BootInfoLiteRoleV1::Display => Some(abi::input_evidence::DISPLAY),
                BootInfoLiteRoleV1::Diagnostics => Some(abi::input_evidence::DIAGNOSTICS),
                _ => None,
            };
            if let Some(purpose) = purpose {
                let (g, caps) =
                    unsafe { projected.input_evidence_caps(target.target_pid, purpose) }
                        .unwrap()
                        .unwrap();
                assert_eq!(g.generation, grant.generation);
                let expected = if purpose == abi::input_evidence::DISPLAY {
                    &root_caps[4..]
                } else {
                    root_caps
                };
                for (index, (actual, source)) in caps.iter().zip(expected).enumerate() {
                    let rights = abi::input_evidence::expected_rights(purpose, index).unwrap();
                    let expected_cap = if rights == source.rights {
                        *source
                    } else {
                        readonly_source_preview(*source).unwrap().capability
                    };
                    assert_eq!(*actual, expected_cap);
                }
                assert!(
                    unsafe { projected.input_evidence_caps(target.target_pid + 16, purpose) }
                        .is_err()
                );
                let log = unsafe { projected.log_ring_caps() };
                assert_eq!(
                    log.is_some(),
                    BootInfoProjectionPolicyV1::for_target(target).log
                );
                if let Some(log) = log {
                    assert!(
                        caps.iter()
                            .all(|c| log.iter().all(|l| l.res_id != c.res_id))
                    );
                }
            } else {
                assert!(
                    unsafe {
                        projected
                            .input_evidence_caps(target.target_pid, abi::input_evidence::DISPLAY)
                    }
                    .unwrap()
                    .is_none()
                );
            }
        }
        // Even a valid digest cannot relabel the actual log range as proof pages.
        let all = unsafe { root.cap_array() };
        let offset = range_from_slice(all, log).unwrap().unwrap().0;
        let forged = abi::input_evidence::Grant::new(
            abi::input_evidence::CONTROLLER,
            1,
            1,
            1,
            BootCapRangeV1 { offset, count: 6 },
            all,
        )
        .unwrap();
        let mut changed = source.words.clone();
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(changed.as_mut_ptr().cast::<u8>(), changed.len() * 8)
        };
        let h = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ExoAbiHeaderV1>()) };
        let rec = unsafe {
            BootRecordIter::new(
                bytes.as_ptr().add(h.header_len as usize),
                h.bootinfo_len as usize - h.header_len as usize,
            )
        }
        .find(|r| r.header.record_type == abi::bootinfo::BOOTREC_INPUT_EVIDENCE_CHANNELS_V1)
        .unwrap();
        let pos = h.header_len as usize + rec.offset + size_of::<BootRecordHeader>();
        bytes[pos..pos + 64].copy_from_slice(as_bytes(&forged));
        assert!(!boot(&changed).is_valid_tlv());
    }
    #[test]
    fn native_ram_partial_allocation_failure_retains_every_return_and_never_retries() {
        for failing in 0..MAX_BATCHES {
            let words = input();
            let owner = NativeResources::reserve_with_input_channels(
                boot(&words),
                &selected(),
                1,
                None,
                None,
                true,
            )
            .unwrap();
            assert_eq!(owner.inner.lock().batches.len(), MAX_BATCHES);
            let calls = Cell::new(0);
            assert!(
                owner
                    .prepare_with(
                        |count, _| {
                            let n = calls.get();
                            calls.set(n + 1);
                            if n == failing {
                                -12
                            } else {
                                0x10000 + n as isize * 0x2000 + count as isize
                            }
                        },
                        observe
                    )
                    .is_err()
            );
            assert_eq!(calls.get(), failing + 1);
            let inner = owner.inner.lock();
            assert_eq!(inner.phase, Phase::Failed);
            let failure = inner.failure.as_ref().unwrap();
            assert_eq!(failure._stage, FailureStage::Allocation);
            assert_eq!(failure._batch, failing);
            assert_eq!(failure._syscall_result, -12);
            assert!(inner.batches[..=failing].iter().all(|b| b.result.is_some()));
            assert!(
                inner.batches[failing + 1..]
                    .iter()
                    .all(|b| b.result.is_none())
            );
            assert_eq!(
                inner.caps.len(),
                6 + inner.batches[..failing]
                    .iter()
                    .map(|b| b.count)
                    .sum::<usize>()
            );
            drop(inner);
            assert!(owner.source().is_err());
            assert!(
                owner
                    .prepare_with(|_, _| panic!("retry failed allocation"), observe)
                    .is_err()
            );
        }
    }

    #[test]
    fn native_ram_rejects_bad_observation_and_keeps_untrusted_receipt() {
        for mutation in 0..6 {
            let words = input();
            let owner = owner(&words);
            assert!(
                owner
                    .prepare_with(
                        |_, _| 0x10000,
                        |resource, rights, receipt| {
                            observe(resource, rights, receipt);
                            match mutation {
                                0 => receipt.capability.res_id += 1,
                                1 => receipt.capability.rights ^= 1,
                                2 => receipt.version = 0,
                                3 => {
                                    *receipt = ClaimReceiptV1::new(
                                        receipt.capability,
                                        ClaimDispositionV1::NewlyAcquired,
                                    )
                                }
                                4 => receipt.reserved0 = 1,
                                _ => return -1,
                            }
                            0
                        }
                    )
                    .is_err()
            );
            let inner = owner.inner.lock();
            assert_eq!(inner.phase, Phase::Failed);
            assert!(inner.results[6].is_some());
            assert_eq!(inner.caps.len(), 6);
            drop(inner);
            assert!(
                owner
                    .prepare_with(|_, _| panic!("receipt retry"), observe)
                    .is_err()
            );
        }
    }

    #[test]
    fn native_ram_rejects_overlapping_or_invalid_allocation_ranges() {
        for first in [-1, 0, 0x10000000, isize::MAX] {
            let words = input();
            let owner = owner(&words);
            assert!(
                owner
                    .prepare_with(|_, _| first, |_, _, _| panic!("invalid first resource"))
                    .is_err()
            );
        }
        let words = input();
        let owner = owner(&words);
        let calls = Cell::new(0);
        assert!(
            owner
                .prepare_with(
                    |_, _| {
                        calls.set(calls.get() + 1);
                        0x10000
                    },
                    observe
                )
                .is_err()
        );
        assert_eq!(calls.get(), 2);
        assert_eq!(owner.inner.lock().batches[1].result, Some(0x10000));
    }

    #[test]
    fn native_ram_preconditions_fail_before_effect_and_publication_retains_interruption() {
        let mut words = input();
        for (w, h) in [
            (Some("0"), None),
            (Some("-1"), None),
            (Some("4294967296"), None),
            (None, Some("999999")),
        ] {
            assert!(NativeResources::reserve(boot(&words), &selected(), 1, w, h).is_err());
        }
        assert!(NativeResources::reserve(boot(&words), &selected(), 99, None, None).is_err());
        assert!(
            NativeResources::reserve(boot(&words), &[selected()[1]; 2], 1, None, None).is_err()
        );
        words[3] &= !abi::version::EXO_ABI_FEATURE_SHARED_DATA_RAM_V1;
        assert!(NativeResources::reserve(boot(&words), &selected(), 1, None, None).is_err());
        let words = input();
        let owner = owner(&words);
        let weak = Arc::downgrade(&owner);
        let publication = Mutex::new(BootInfoLitePublicationV1::Empty);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                publish_bootinfo_lite_with_custody(&publication, Some(Arc::clone(&owner)), || {
                    owner.prepare_with(
                        |_, _| panic!("possible unobserved allocation effect"),
                        observe,
                    )?;
                    unreachable!()
                })
                .unwrap();
            }))
            .is_err()
        );
        assert_eq!(owner.inner.lock().phase, Phase::Allocating);
        drop(owner);
        assert!(weak.upgrade().is_some());
        assert_eq!(
            publish_bootinfo_lite_once(&publication, || panic!("reentry")),
            Err(BootInfoLiteError::PreparationInProgress)
        );
    }

    #[test]
    fn native_ram_supplied_input_and_failed_projection_cannot_replace_custody() {
        let words = input();
        let owner = owner(&words);
        let mut next = 0x10000isize;
        owner
            .prepare_with(
                |count, _| {
                    let first = next;
                    next += count as isize + 1;
                    first
                },
                observe,
            )
            .unwrap();
        let source = owner.source().unwrap();
        assert!(
            NativeResources::reserve(source.boot_info().unwrap(), &selected(), 1, None, None)
                .is_err()
        );
        let weak = Arc::downgrade(&owner);
        let publication = Mutex::new(BootInfoLitePublicationV1::Empty);
        assert_eq!(
            publish_bootinfo_lite_with_custody(&publication, Some(Arc::clone(&owner)), || Err(
                BootInfoLiteError::BadLayout
            )),
            Err(BootInfoLiteError::BadLayout)
        );
        drop(source);
        drop(owner);
        assert!(weak.upgrade().is_some());
        assert_eq!(
            publish_bootinfo_lite_once(&publication, || panic!("failed projection retry")),
            Err(BootInfoLiteError::BadLayout)
        );
    }
}
