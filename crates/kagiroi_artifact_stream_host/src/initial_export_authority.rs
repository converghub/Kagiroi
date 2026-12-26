//! Exact ELF/load projections. RAM access stays in the retained backend owner.

use anyhow::{Context, Result, bail};
use object::read::elf::{ElfFile64, ProgramHeader};
use object::{
    Architecture, BinaryFormat, Endianness, Object, ObjectKind, ObjectSection, ObjectSymbol,
    SectionFlags, SymbolFlags, SymbolKind, elf,
};

const SYMBOLS: [&str; 8] = [
    "KAGIROI_INITIAL_IMAGE_EXPORT_ANCHOR_V1",
    "KAGIROI_EXECUTION_ADDRESS_IDENTITIES_V1",
    "KAGIROI_EXECUTION_RETIREMENT_V1",
    abi::fork_rejection::SYMBOL,
    abi::image_replacement_observer::SYMBOL,
    abi::fatal_page_fault_failure::SYMBOL,
    abi::image_replacement_timing::SYMBOL,
    abi::stop_record::SYMBOL,
];

#[derive(Clone, Copy, Debug)]
struct ObjectRange {
    start: u64,
    end: u64,
    load_start: u64,
    load_end: u64,
}

/// Constructed only from the already content-verified Kernel ELF bytes.
/// Owner sizes come from that exact ELF, not a guess at private Rust layout.
#[derive(Debug)]
pub struct InitialExportAuthorityElfV1 {
    kernel_sha256: [u8; 32],
    image_base: u64,
    objects: [ObjectRange; 3],
    fork_rejection: Option<ObjectRange>,
    image_replacement_observer: Option<ObjectRange>,
    fatal_page_fault_failure: Option<ObjectRange>,
    image_replacement_timing: Option<ObjectRange>,
    stop_record: Option<ObjectRange>,
}

impl InitialExportAuthorityElfV1 {
    pub fn stop_record_physical_address(&self) -> Option<u64> {
        self.stop_record.map(|range| range.start)
    }

    pub fn fork_rejection_physical_address(&self) -> Option<u64> {
        self.fork_rejection.map(|r| r.start)
    }

    pub fn image_replacement_observer_physical_address(&self) -> Option<u64> {
        self.image_replacement_observer.map(|r| r.start)
    }

    pub fn fatal_page_fault_failure_physical_address(&self) -> Option<u64> {
        self.fatal_page_fault_failure.map(|range| range.start)
    }

    pub fn image_replacement_timing_physical_address(&self) -> Option<u64> {
        self.image_replacement_timing.map(|range| range.start)
    }

    pub fn validate_loaded_binding(&self, kernel_sha256: [u8; 32], loaded_base: u64) -> Result<()> {
        if self.kernel_sha256 != kernel_sha256 || self.image_base != loaded_base {
            bail!("INITIAL_EXPORT_AUTHORITY_LOADED_IMAGE_BINDING_MISMATCH");
        }
        for object in self
            .objects
            .into_iter()
            .chain(self.fork_rejection)
            .chain(self.image_replacement_observer)
            .chain(self.fatal_page_fault_failure)
            .chain(self.image_replacement_timing)
            .chain(self.stop_record)
        {
            if object.start < loaded_base
                || object.start < object.load_start
                || object.end > object.load_end
                || object.start >= object.end
            {
                bail!("INITIAL_EXPORT_AUTHORITY_LOADED_OBJECT_RANGE_INVALID");
            }
        }
        Ok(())
    }

    pub fn validate_scalar_cells(
        &self,
        cells: abi::initial_image_export::InitialImageExportScalarCellsV1,
    ) -> Result<()> {
        let fixed = [
            (cells.creation_admission_pa, 8, self.objects[2]),
            (cells.proc_pid_pa, 4, self.objects[1]),
            (cells.proc_root_pa, 8, self.objects[1]),
            (cells.proc_address_revision_pa, 8, self.objects[1]),
        ];
        let mut ranges = [(0_u64, 0_u64); 4];
        for (index, (start, width, owner)) in fixed.into_iter().enumerate() {
            let end = start
                .checked_add(width)
                .context("INITIAL_EXPORT_AUTHORITY_SCALAR_OVERFLOW")?;
            if start % width != 0
                || start < owner.start
                || end > owner.end
                || ranges[..index]
                    .iter()
                    .any(|(other_start, other_end)| start < *other_end && *other_start < end)
            {
                bail!("INITIAL_EXPORT_AUTHORITY_SCALAR_OWNER_OR_ALIGNMENT_INVALID");
            }
            ranges[index] = (start, end);
        }
        Ok(())
    }
}

/// Absence of all three symbols preserves old kernels. A partial or malformed
/// publication contract is rejected, even when surface-capture has not been requested.
pub fn resolve_optional(
    bytes: &[u8],
    kernel_sha256: [u8; 32],
) -> Result<Option<InitialExportAuthorityElfV1>> {
    let file = object::File::parse(bytes).context("INITIAL_EXPORT_AUTHORITY_ELF_PARSE_FAILED")?;
    if file.format() != BinaryFormat::Elf
        || file.architecture() != Architecture::Aarch64
        || file.endianness() != Endianness::Little
        || !file.is_64()
        || file.kind() != ObjectKind::Executable
    {
        bail!("INITIAL_EXPORT_AUTHORITY_ELF_CONTRACT_INVALID");
    }
    let mut found = [None; 8];
    for symbol in file.symbols().chain(file.dynamic_symbols()) {
        let name = symbol
            .name()
            .context("INITIAL_EXPORT_AUTHORITY_SYMBOL_NAME_INVALID")?;
        let Some(index) = SYMBOLS.iter().position(|expected| *expected == name) else {
            continue;
        };
        if found[index].is_some() {
            bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_DUPLICATE: {name}");
        }
        let SymbolFlags::Elf { st_info, .. } = symbol.flags() else {
            bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_FLAGS_INVALID: {name}");
        };
        if !symbol.is_definition()
            || !symbol.is_global()
            || symbol.kind() != SymbolKind::Data
            || st_info >> 4 != elf::STB_GLOBAL
            || st_info & 0xf != elf::STT_OBJECT
        {
            bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_TYPE_INVALID: {name}");
        }
        let start = symbol.address();
        let size = symbol.size();
        let end = start
            .checked_add(size)
            .context("INITIAL_EXPORT_AUTHORITY_SYMBOL_OVERFLOW")?;
        if start % 8 != 0
            || size == 0
            || size % 8 != 0
            || (index == 3 && (size != abi::fork_rejection::BYTES as u64 || start % 4096 != 0))
            || (index == 4
                && (size != abi::image_replacement_observer::BYTES as u64 || start % 4096 != 0))
            || (index == 5
                && (size != abi::fatal_page_fault_failure::BYTES as u64 || start % 4096 != 0))
            || (index == 6
                && (size != abi::image_replacement_timing::BYTES as u64 || start % 4096 != 0))
            || (index == 7
                && (size != abi::stop_record::BYTES as u64
                    || start % abi::stop_record::ALIGN as u64 != 0))
            || (index == 0
                && size
                    != abi::initial_image_export::INITIAL_IMAGE_EXPORT_AUTHORITY_ANCHOR_SIZE_V1
                        as u64)
        {
            bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_SIZE_OR_ALIGNMENT_INVALID: {name}");
        }
        let section = file.section_by_index(
            symbol
                .section_index()
                .context("INITIAL_EXPORT_AUTHORITY_SYMBOL_SECTION_MISSING")?,
        )?;
        let SectionFlags::Elf { sh_flags } = section.flags() else {
            bail!("INITIAL_EXPORT_AUTHORITY_SECTION_FLAGS_INVALID");
        };
        let section_end = section
            .address()
            .checked_add(section.size())
            .context("INITIAL_EXPORT_AUTHORITY_SECTION_OVERFLOW")?;
        if sh_flags & u64::from(elf::SHF_ALLOC | elf::SHF_WRITE)
            != u64::from(elf::SHF_ALLOC | elf::SHF_WRITE)
            || sh_flags & u64::from(elf::SHF_EXECINSTR | elf::SHF_TLS) != 0
            || section.align() < 8
            || (index >= 3 && index != 7 && section.align() < 4096)
            || (index == 7 && section.align() < abi::stop_record::ALIGN as u64)
            || start < section.address()
            || end > section_end
        {
            bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_SECTION_INVALID: {name}");
        }
        if index == 6 {
            let initial = section
                .data_range(start, size)?
                .context("IMAGE_TIMING_INITIAL_BYTES_MISSING")?;
            let header = abi::image_replacement_timing::decode(initial).map_err(|error| {
                anyhow::anyhow!("IMAGE_TIMING_INITIAL_LAYOUT_INVALID: {error:?}")
            })?;
            if header.claimed != 0
                || header.clone_claimed != 0
                || header.revision != 0
                || header.loss != 0
                || header.invalid != 0
                || header.overflow != 0
                || header.thread_group_excluded != 0
            {
                bail!("IMAGE_TIMING_INITIAL_STATE_INVALID");
            }
        }
        if index == 7 {
            // The header is initialized; every stop and progress slot starts
            // empty and no stop has been sequenced.
            let initial = section
                .data_range(start, size)?
                .context("STOP_RECORD_INITIAL_BYTES_MISSING")?;
            let snapshot = abi::stop_record::decode(initial)
                .map_err(|error| anyhow::anyhow!("STOP_RECORD_INITIAL_BYTES_INVALID: {error:?}"))?;
            if snapshot.stop_seq != 0
                || snapshot.counter_frequency.is_some()
                || snapshot.boot_identity.is_some()
                || snapshot.cores.iter().any(|core| {
                    core.stop != abi::stop_record::SlotV1::Empty || core.progress.is_some()
                })
            {
                bail!("STOP_RECORD_INITIAL_BYTES_INVALID");
            }
        }
        found[index] = Some((start, end));
    }
    if found[..3].iter().all(Option::is_none) {
        return Ok(None);
    }
    if found[..3].iter().any(Option::is_none) {
        bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_SET_PARTIAL");
    }

    let elf_file = ElfFile64::<Endianness>::parse(bytes)?;
    let endian = elf_file.endian();
    let mut loads = Vec::new();
    for segment in elf_file.elf_program_headers() {
        if segment.p_type(endian) != elf::PT_LOAD {
            continue;
        }
        let start = segment.p_vaddr(endian);
        let physical = segment.p_paddr(endian);
        let memory_size = segment.p_memsz(endian);
        let file_size = segment.p_filesz(endian);
        let offset = segment.p_offset(endian);
        let alignment = segment.p_align(endian);
        let end = start
            .checked_add(memory_size)
            .context("INITIAL_EXPORT_AUTHORITY_LOAD_OVERFLOW")?;
        let file_end = offset
            .checked_add(file_size)
            .context("INITIAL_EXPORT_AUTHORITY_LOAD_FILE_OVERFLOW")?;
        if start != physical
            || file_size > memory_size
            || file_end > bytes.len() as u64
            || (alignment > 1
                && (!alignment.is_power_of_two() || start % alignment != offset % alignment))
        {
            bail!("INITIAL_EXPORT_AUTHORITY_LOAD_LAYOUT_INVALID");
        }
        loads.push((start, end, segment.p_flags(endian)));
    }
    let mut objects = [ObjectRange {
        start: 0,
        end: 0,
        load_start: 0,
        load_end: 0,
    }; 8];
    for (index, range) in found.into_iter().enumerate() {
        let Some((start, end)) = range else {
            if index >= 3 {
                continue;
            }
            bail!("INITIAL_EXPORT_AUTHORITY_SYMBOL_SET_PARTIAL");
        };
        let mut covering = None;
        for &(load_start, load_end, flags) in &loads {
            if start < load_end && load_start < end {
                if covering.is_some()
                    || start < load_start
                    || end > load_end
                    || flags & (elf::PF_R | elf::PF_W) != (elf::PF_R | elf::PF_W)
                    || flags & elf::PF_X != 0
                {
                    bail!(
                        "INITIAL_EXPORT_AUTHORITY_SYMBOL_LOAD_INVALID: {}",
                        SYMBOLS[index]
                    );
                }
                covering = Some((load_start, load_end));
            }
        }
        let (load_start, load_end) =
            covering.context("INITIAL_EXPORT_AUTHORITY_SYMBOL_LOAD_MISSING")?;
        if objects[..index]
            .iter()
            .any(|other| start < other.end && other.start < end)
        {
            bail!("INITIAL_EXPORT_AUTHORITY_OBJECTS_OVERLAP");
        }
        objects[index] = ObjectRange {
            start,
            end,
            load_start,
            load_end,
        };
    }
    let image_base = file.sections().filter(|section| {
        matches!(section.flags(), SectionFlags::Elf { sh_flags } if sh_flags & u64::from(elf::SHF_ALLOC) != 0)
            && section.size() != 0 && section.file_range().is_some()
    }).map(|section| section.address()).min().context("INITIAL_EXPORT_AUTHORITY_IMAGE_BASE_MISSING")?;
    Ok(Some(InitialExportAuthorityElfV1 {
        kernel_sha256,
        image_base,
        objects: objects[..3].try_into().unwrap(),
        fork_rejection: found[3].map(|_| objects[3]),
        image_replacement_observer: found[4].map(|_| objects[4]),
        fatal_page_fault_failure: found[5].map(|_| objects[5]),
        image_replacement_timing: found[6].map(|_| objects[6]),
        stop_record: found[7].map(|_| objects[7]),
    }))
}

/// Same existing paused-read boundary; no execution/acceptance authority.
pub struct FirstFailureObservationV1 {
    pub raw: Option<Vec<u8>>,
    pub detail: serde_json::Value,
}

pub fn observe_fatal_page_fault_after_pause(
    pause: &Result<()>,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> FirstFailureObservationV1 {
    use abi::fatal_page_fault_failure as wire;
    use sha2::{Digest, Sha256};
    let pause_error = pause.as_ref().err().map(|error| format!("{error:#}"));
    let (raw, read_error) = if pause_error.is_some() {
        (None, None)
    } else {
        match read() {
            Ok(bytes) => (Some(bytes), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        }
    };
    let decoded = raw.as_deref().map(wire::decode);
    let observation = decoded.as_ref().and_then(|value| value.as_ref().ok());
    let decode_error = decoded
        .as_ref()
        .and_then(|value| value.as_ref().err())
        .copied();
    let (status, record, loss, ignored, overflow) = match observation {
        Some(wire::Observation::Empty) => ("empty", None, Some(0), Some(0), Some(false)),
        Some(wire::Observation::Writing) => ("writing", None, None, None, None),
        Some(wire::Observation::Complete {
            record,
            loss,
            ignored_after_first,
            overflow,
        }) => (
            if *loss == 0 && !*overflow {
                "complete_first_failure"
            } else {
                "incomplete"
            },
            Some(*record),
            Some(*loss),
            Some(*ignored_after_first),
            Some(*overflow),
        ),
        None if decode_error.is_some() => ("invalid", None, None, None, None),
        None => ("unavailable", None, None, None, None),
    };
    let known_capacity_origin = record.is_some_and(|r| {
        matches!(
            r.allocator_error,
            Some(
                wire::AllocatorError::RecordStorageExhausted
                    | wire::AllocatorError::ReturnCreditStorageExhausted
                    | wire::AllocatorError::PhysicalExtentExhausted
            )
        )
    });
    let record = record.map(|record| {
        serde_json::json!({
            "full_pid":record.pid,"fault_address":record.address,"fault_code":record.code,
            "site":format!("{:?}",record.site),"source_errno":record.errno,
            "authority_site":record.authority_site.map(|site|format!("{site:?}")),
            "allocator_error":record.allocator_error.map(|error|format!("{error:?}")),
            "actual_fatal_dispatch_elr":record.elr,"actual_fatal_dispatch_esr":record.esr,
            "actual_fatal_dispatch_ttbr0_root":record.ttbr0_root,"actual_fatal_dispatch_spsr":record.spsr,
            "actual_retained_identity":record.identity.map(|identity|serde_json::json!({
                "root":identity.root,"root_generation":identity.root_generation,
                "incarnation":identity.incarnation,"address_revision":identity.address_revision
            }))
        })
    });
    let detail = serde_json::json!({
        "status":status,"snapshot_decoded":observation.is_some(),"first_failure":record,
        "loss":loss,"ignored_after_first":ignored,"overflow":overflow,
        "pause_error":pause_error,"read_error":read_error,"decode_error":decode_error,
        "raw_bytes":raw.as_ref().map(Vec::len),
        "raw_sha256":raw.as_ref().map(|bytes|hex::encode(Sha256::digest(bytes))),
        "first_only":true,"empty_does_not_prove_operation_success":true,
        "fatal_dispatch_does_not_prove_exit_completion":true,
        "reader_holder_unobserved":true,"capacity_exhaustion_origin_unresolved":!known_capacity_origin,
        "whole_attempt_history_proven":false,"current_identity_reconstructed":false,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false
    });
    FirstFailureObservationV1 { raw, detail }
}

/// One read of `KAGIROI_STOP_V1` after the caller's existing all-CPU pause.
/// The summary names each core's slot and progress state only; the
/// completeness verdict is `stop_verdict::verdict` with the same raw bytes.
pub fn observe_stop_record_after_pause(
    pause: &Result<()>,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> FirstFailureObservationV1 {
    use abi::stop_record as wire;
    use sha2::{Digest, Sha256};
    let pause_error = pause.as_ref().err().map(|error| format!("{error:#}"));
    let (raw, read_error) = if pause_error.is_some() {
        (None, None)
    } else {
        match read() {
            Ok(bytes) => (Some(bytes), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        }
    };
    let decoded = raw.as_deref().map(wire::decode);
    let snapshot = decoded.as_ref().and_then(|value| value.as_ref().ok());
    let decode_error = decoded.as_ref().and_then(|value| value.as_ref().err());
    let writing = snapshot.map(|s| {
        s.cores
            .iter()
            .any(|core| matches!(core.stop, wire::SlotV1::Writing(_)))
    });
    let stopped = snapshot.map(|s| {
        s.cores
            .iter()
            .any(|core| matches!(core.stop, wire::SlotV1::Complete(_)))
    });
    let status = if decode_error.is_some() {
        "invalid"
    } else if writing == Some(true) {
        "incomplete"
    } else if stopped == Some(true) {
        "captured"
    } else if snapshot.is_some() {
        "empty"
    } else {
        "unavailable"
    };
    let cores = snapshot.map(|s| {
        s.cores
            .iter()
            .enumerate()
            .map(|(core, entry)| {
                let stop = match entry.stop {
                    wire::SlotV1::Empty => serde_json::json!({"publication":"empty"}),
                    wire::SlotV1::Writing(words) => serde_json::json!({
                        "publication":"writing","seq":words[wire::slot::SEQ]}),
                    wire::SlotV1::Complete(r) => serde_json::json!({
                        "publication":"complete","seq":r.seq,"class":r.class.name(),
                        "domain":r.domain.name(),"reason_code":r.reason,
                        "file_id":format!("{:#018x}", r.file),"line":r.line,"column":r.column}),
                };
                serde_json::json!({"core":core,"stop":stop,
                    "progress_phase":entry.progress.map(|p| p.phase.name())})
            })
            .collect::<Vec<_>>()
    });
    let detail = serde_json::json!({"status":status,"cores":cores,"stop_present":stopped,
        "stop_seq":snapshot.map(|s| s.stop_seq),"build_flags":snapshot.map(|s| s.build_flags),
        "snapshot_decoded":snapshot.is_some(),"pause_error":pause_error,"read_error":read_error,
        "decode_error":decode_error.map(|error|format!("{error:?}")),
        "raw_bytes":raw.as_ref().map(Vec::len),"raw_sha256":raw.as_ref().map(|bytes|hex::encode(Sha256::digest(bytes))),
        "first_stop_per_core":true,"empty_does_not_prove_no_stop":true,
        "pre_record_asm_parks_unrecorded":true,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    FirstFailureObservationV1 { raw, detail }
}

/// A single bounded read after the caller's existing all-CPU pause. Neither this
/// value nor a stable observer revision grants runtime or release acceptance.
pub struct ImageReplacementObservationV1 {
    pub raw: Option<Vec<u8>>,
    pub detail: serde_json::Value,
}

/// Diagnostics use the same already-paused retained-RAM loan as the original
/// exec observer. Invalid/writing bytes are still returned for preservation.
pub fn observe_image_replacement_timing_after_pause(
    pause: &Result<()>,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> ImageReplacementObservationV1 {
    use abi::image_replacement_timing as w;
    use sha2::{Digest, Sha256};
    let pause_error = pause.as_ref().err().map(|error| format!("{error:#}"));
    let (raw, read_error) = if pause_error.is_some() {
        (None, None)
    } else {
        match read() {
            Ok(bytes) => (Some(bytes), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        }
    };
    let decoded = raw.as_deref().map(w::decode);
    let snapshot = decoded.as_ref().and_then(|r| r.as_ref().ok());
    let decode_error = decoded.as_ref().and_then(|r| r.as_ref().err()).copied();
    let mut requests = Vec::new();
    let mut clones = Vec::new();
    if let Some(s) = snapshot {
        for i in 0..s.claimed {
            let r = s.record(i).expect("decoded immutable timing row");
            let milestones: std::collections::BTreeMap<_, _> = w::Milestone::ALL
                .into_iter()
                .map(|point| (point.name(), r.milestones[point as usize]))
                .collect();
            let operations: std::collections::BTreeMap<_, _> = w::Operation::ALL.into_iter().map(|op| {
                let a = r.operations[op as usize];
                (op.name(), serde_json::json!({"count":a.count,"elapsed_sum_ticks":a.elapsed_sum,"elapsed_max_ticks":a.elapsed_max,"inclusive":true,"pure_cpu_time_proven":false}))
            }).collect();
            requests.push(serde_json::json!({
                "ordinal":r.ordinal,"revision":r.revision,"full_pid":r.full_pid,"frequency":r.frequency,
                "old_identity":r.old.map(|v|serde_json::json!({"root":v.root,"root_generation":v.root_generation,"incarnation":v.incarnation,"address_revision":v.address_revision})),
                "clone_ordinal":r.clone_ordinal,
                "delivery":r.delivery.map(|d| { let b=d.binding(); serde_json::json!({"consumer_pid":b.consumer_pid,"consumer_lease":b.consumer_lease,"request_seq":b.request_seq,"delivery_seq":b.delivery_seq,"request_digest":hex::encode(b.request_digest),"delivery_digest":hex::encode(b.delivery_digest),"raw_delivery_sha256":hex::encode(Sha256::digest(d.bytes()))}) }),
                "milestones":milestones,"operations":operations,"deferred_count":r.deferred_count,
                "attempted_maps":r.attempted_maps,"attempted_writes":r.attempted_writes,"attempted_write_bytes":r.attempted_write_bytes,
                "prequeue_observed_errno":r.first_errno,
                "active_operation":r.active_operation.map(|(op, start)|serde_json::json!({"operation":op.name(),"start_counter":start,"return_observed":false}))
            }));
        }
        for i in 0..s.clone_claimed {
            let c = s.clone_record(i).expect("decoded immutable clone row");
            let work = c.fork_work.map(|work| {
                let milestones: std::collections::BTreeMap<_, _> = w::ForkMilestone::ALL.into_iter()
                    .map(|point| (point.name(),work.milestones[point as usize])).collect();
                let counts: std::collections::BTreeMap<_, _> = w::ForkCount::ALL.into_iter()
                    .map(|count| (count.name(),work.counts[count as usize])).collect();
                let (start,end) = c.fork_copy.expect("strict decoded work has fork pair");
                let points = [Some(start),work.milestones[0],work.milestones[1],work.milestones[2],work.milestones[3],work.milestones[4],work.milestones[5],Some(end)];
                let names = ["setup","metadata_preparation","page_staging","mapping_journal","mapping_apply","handoff","post_memory_return"];
                let mut known = 0u64;
                let intervals: std::collections::BTreeMap<_, _> = names.into_iter().enumerate().map(|(i,name)| {
                    let value = points[i].zip(points[i+1]).map(|(start,end)| {
                        known += end-start;
                        serde_json::json!({"enter_counter":start,"return_counter":end,"elapsed_ticks":end-start,"pure_cpu_time_proven":false})
                    });
                    (name,value)
                }).collect();
                let complete = intervals.values().all(Option::is_some);
                serde_json::json!({"milestones":milestones,"counts":counts,"intervals":intervals,
                    "partition_complete":complete,"observed_intervals_sum_ticks":known,"unpartitioned_elapsed_ticks":end-start-known,
                    "owned_count_meaning":"post-stage allocation owners and mapping entries; not automatically memcpy counts or bytes",
                    "post_memory_return_meaning":"neutral elapsed after memory Result; successful path may include generation publication, Err may propagate without reaching publication",
                    "parent_l3_validation_meaning":"explicit fork parent descriptor reads only; validator-body elapsed excludes pool mutex wait, root-seal checks, other lookups and observer bookkeeping; missing or overflow remains null",
                    "generation_publication_proven_by_interval":false,"pure_cpu_time_proven":false})
            });
            clones.push(serde_json::json!({"ordinal":c.ordinal,"revision":c.revision,"parent_full_tid":c.parent_full_tid,
                "mode":c.mode.map(w::CloneMode::name),"original_flags":c.original_flags,"frequency":c.frequency,
                "entry_counter":c.entry,"child_owned_counter":c.child_owned,"returned_counter":c.returned,"observed_errno":c.errno,
                "fork_work":work,
                "fork_copy_from":c.fork_copy.map(|(start,end)|serde_json::json!({"enter_counter":start,"return_counter":end,"elapsed_ticks":end-start,"pure_cpu_time_proven":false})),
                "child":c.child.map(|v|serde_json::json!({"full_pid":v.full_pid,"root":v.root,"root_generation":v.root_generation,"address_revision":v.address_revision}))}));
        }
    }
    let batch_prologue = snapshot.and_then(|s| s.batch_prologue.map(|p| {
        let mut batches = Some(0u64);
        let mut active = false;
        let mut coherent = true;
        for i in 0..s.claimed {
            let row = s.record(i).expect("decoded timing row");
            let count = row.operations[w::Operation::Batch as usize].count;
            let pending = row.active_operation.is_some_and(|(op,_)|op == w::Operation::Batch);
            if count != 0 || pending {
                coherent &= row.frequency == p.frequency && row.delivery.is_some_and(|d| {
                    let b = d.binding();
                    (b.consumer_pid,b.consumer_lease) == (p.consumer_full_pid,p.consumer_lease)
                });
                batches = batches.and_then(|v|v.checked_add(count));
                active |= pending;
            }
        }
        let complete = p.entries != 0 && p.quality == 0 && s.loss == 0 && s.invalid == 0
            && s.overflow == 0 && coherent && !active && batches == Some(p.entries);
        serde_json::json!({"status":if complete {"count_coherent"} else {"incomplete"},
            "consumer_full_pid":p.consumer_full_pid,"consumer_lease":p.consumer_lease,"frequency":p.frequency,
            "quality":p.quality,"measured_entries":p.entries,"completed_batch_operations":batches,
            "batch_active":active,"all_batch_rows_match_consumer_and_frequency":coherent,
            "counter_aggregate_complete":complete,"same_image_scope_verified":false,"complete":false,
            "same_image_binding_requires_external_received_and_paused_consumer_join":true,
            "root_generation_independently_observed":false,"current_published_selector_verified":false,
            "raw_elapsed_sum_ticks":p.elapsed_sum,"raw_elapsed_max_ticks":p.elapsed_max,
            "elapsed_sum_ticks":complete.then_some(p.elapsed_sum),"elapsed_max_ticks":complete.then_some(p.elapsed_max),
            "runtime_samples":p.runtime_samples,"same_delivery_pairs":p.same_delivery_pairs,
            "raw_charged_ticks_delta":p.charged_ticks_delta,"raw_last_run_tick_changed_pairs":p.last_run_tick_changed_pairs,
            "charged_ticks_delta":complete.then_some(p.charged_ticks_delta),
            "last_run_tick_changed_pairs":complete.then_some(p.last_run_tick_changed_pairs),
            "interval":"sync_el0_rust_entry_to_existing_transport_timing_start",
            "exception_entry_hook_included":false,"return_eret_and_el0_resumption_included":false,
            "request_specific_prologue_available":false,"runtime_pair_is_atomic_snapshot":false,
            "charged_ticks_are_cpu_time_proof":false,"changed_pairs_are_all_switches":false,
            "off_cpu_duration_proven":false,"pure_cpu_time_proven":false})
    }));
    let notification_publication = snapshot.and_then(|s| s.notification_publication.map(|n| {
        use w::NotificationCounter as C;
        serde_json::json!({
            "status":if n.complete() {"count_coherent"} else {"incomplete"},
            "quality":n.counter(C::Quality),"active_updates":n.counter(C::ActiveUpdates),
            "notifications":n.counter(C::Notifications),"recorded":n.counter(C::Recorded),
            "retired_before_record":n.counter(C::RetiredBeforeRecord),"exhausted":n.counter(C::Exhausted),
            "signal_attempts":n.counter(C::SignalAttempts),"signal_rejected":n.counter(C::SignalRejected),
            "publisher_busy":n.counter(C::PublisherBusy),"publication_closed":n.counter(C::PublicationClosed),
            "queued":n.counter(C::Queued),"existing_source":n.counter(C::ExistingSource),
            "deferred":n.counter(C::Deferred),"wake_rejected":n.counter(C::WakeRejected),
            "acknowledged_notifications":n.counter(C::AcknowledgedNotifications),
            "terminal_cancelled_notifications":n.counter(C::TerminalCancelledNotifications),
            "unresolved_notifications":n.unresolved_notifications(),
            "service_calls":n.counter(C::ServiceCalls),"service_items":n.counter(C::ServiceItems),
            "age_covered_handoffs":n.counter(C::AgeCoveredHandoffs),
            "age_unobserved_handoffs":n.counter(C::AgeUnobservedHandoffs),
            "age_samples":n.counter(C::AgeSamples),
            "max_observed_pending_age_lower_bound_ticks":n.max_observed_pending_age_lower_bound_ticks(),
            "age_origin":"first bounded consumer observation since preceding successful handoff; not notification arrival",
            "tick_clock":"existing global scheduler tick; not per-CPU IRQ count",
            "arrival_to_handoff_maximum_available":false,
            "notifier_completion_attempted":false,
            "registered_io_attempts":n.counter(C::IoAttempts),
            "registered_io_body_returned":n.counter(C::IoBodyReturned),
            "registered_io_unavailable":n.counter(C::IoUnavailable),
            "registered_io_completed":n.counter(C::IoCompleted),
            "registered_io_scope":"all actual registered blocking-I/O resumers, independent of notifier; no caller attribution",
            "counter_aggregate_complete":n.complete(),"whole_history_proven":false,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false
        })
    }));
    let timer_maintenance = snapshot.and_then(|s| s.timer_maintenance.map(|n| {
        use w::TimerMaintenanceCounter as C;
        let counters = serde_json::json!({
            "ticks":n.counter(C::Ticks),"slots":n.counter(C::Slots),
            "no_work":n.counter(C::NoWork),"maybe_work":n.counter(C::MaybeWork),"unknown":n.counter(C::Unknown),
            "probe_busy":n.counter(C::ProbeBusy),"probe_changed":n.counter(C::ProbeChanged),
            "writer_attempts":n.counter(C::WriterAttempts),"writers_acquired":n.counter(C::WritersAcquired),
            "writer_errors":n.counter(C::WriterErrors),
            "completed_writer_sequence_steps":n.counter(C::CompletedWriterSequenceSteps),
            "due_under_writer":n.counter(C::DueUnderWriter),"debt_under_writer":n.counter(C::DebtUnderWriter),
            "queued":n.counter(C::Queued),"existing_source":n.counter(C::ExistingSource),
            "deferred":n.counter(C::Deferred),"wake_rejected":n.counter(C::WakeRejected),
            "no_publication":n.counter(C::NoPublication),"drive_errors":n.counter(C::DriveErrors)
            ,"no_work_under_writer":n.counter(C::NoWorkUnderWriter)
        });
        serde_json::json!({"status":if n.complete() {"count_coherent"} else {"incomplete"},
            "quality":n.counter(C::Quality),"active_ticks":n.counter(C::ActiveTicks),
            "counters":n.complete().then_some(counters.clone()),"raw_counters":counters,
            "counter_aggregate_complete":n.complete(),
            "publication":"tick-local counts published together at tick end; active tick means incomplete",
            "sequence_steps_meaning":"two real entry/Drop transitions per completed acquired timer writer guard; excludes other writers",
            "no_work_writer_sequence_steps":n.complete().then(|| n.counter(C::NoWorkUnderWriter).checked_mul(2)).flatten(),
            "timestamp_or_cpu_time":false,"dispatch_authority":false,"whole_history_proven":false,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }));
    let cpu_dispatch = snapshot.and_then(|s| s.cpu_dispatch.map(|cpu| {
        let records: Vec<_> = (0..w::CPU_DISPATCH_CAPACITY).map(|core| {
            let row=cpu.record(core).unwrap();let a=row.words;
            let stable=row.stable();let flags=a[1];
            serde_json::json!({"core":core,"revision":a[0],"stable":stable,"presence":flags,
                "raw_words":a,"mpidr":stable.then_some(a[2]),
                "first_timer_irq_observed":stable.then_some(flags&w::CPU_IRQ_OBSERVED!=0),
                "first_timer_irq_samples":stable.then_some(a[3]),
                "idle_attempts":stable.then_some(a[4]),"idle_switched":stable.then_some(a[5]),
                "selected_prefix_calls_until_first_actual_svc":stable.then_some(a[6]),
                "selected_identity":(stable && flags&w::CPU_SELECTED!=0).then(||serde_json::json!({
                    "full_pid":a[7],"root":a[8],"root_generation":(flags&w::CPU_ROOT_GENERATION!=0).then_some(a[9]),
                    "incarnation":a[10],"address_revision":a[11],
                    "root_generation_origin":"held selected Proc pin provenance; not re-read at actual entry",
                    "provenance":if flags&w::CPU_ROOT_GENERATION!=0 {"published_at_acquisition"}else if flags&w::CPU_VERIFIED_UNCOHORTED!=0 {"verified_uncohorted"}else {"unavailable"}})),
                "actual_entry":(stable && flags&w::CPU_ACTUAL_ENTRY!=0).then(||serde_json::json!({
                    "tick":a[12],"raw_kind":a[13],"elr":a[14],
                    "kind_meaning":match a[13]{0=>"unclassified_irq",1=>"sync",4=>"other_exception",_=>"invalid"},
                    "same_core_pid_root_incarnation_revision":true,
                    "observed_after":"successful real ActiveEL0 release on actual EL0 exception entry"})),
                "actual_svc":(stable && flags&w::CPU_ACTUAL_SVC!=0).then(||serde_json::json!({
                    "tick":a[17],"elr":a[18],"esr":a[19],"esr_exception_class":(a[19]>>26)&63,
                    "same_recorded_core_and_selected_identity":true,
                    "proves_user_svc_instruction_execution":true,"cpu_time_proven":false})),
                "unavailable_selected_projection_prefix":stable.then_some(a[15]),
                "entry_without_selected_match_prefix":stable.then_some(a[16])})
        }).collect();
        serde_json::json!({"status":if cpu.complete(){"coherent"}else{"incomplete"},
            "quality":cpu.quality(),"boot_ready":cpu.boot_ready(),"online_bitmap":cpu.online_bitmap(),
            "online_generation":cpu.online_generation(),"records":records,
            "four_core_entry_complete":cpu.four_core_entry_complete(),
            "four_core_root_generation_known":cpu.four_core_root_generation_known(),
            "four_core_idle_dispatch_complete":cpu.four_core_idle_dispatch_complete(),
            "diagnostic_capacity":w::CPU_DISPATCH_CAPACITY,"scheduler_capacity_changed":false,
            "entry_tick_clock":{"kind":"global_scheduler_tick","unit":"ticks","frequency_hz":1000,"raw_cntpct_counter":false,"cpu_time":false,"cross_core_sum_meaningful":false},
            "actual_entry_proves_el0_context_arrival_only":true,
            "instruction_execution_requires_actual_svc_presence":true,
            "selected_tuple_updates_invalidate_prior_entry_until_first_svc":true,
            "irq_and_selected_counts_are_bounded_prefixes":true,
            "whole_history_proven":false,"dispatch_authority":false,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }));
    let initial_run_commit_failure = snapshot.and_then(|s| s.initial_run_commit_failure.map(|failure| {
        let record=failure.record().map(|record|serde_json::json!({
            "observer_core":record.core,"creator_full_pid":record.creator_pid,"target_full_pid":record.target_pid,
            "root":record.root,"admission_generation":record.admission_generation,
            "site":format!("{:?}",record.site),"reason":format!("{:?}",record.reason),
            "identity_origin":if record.authenticated_owner {"retained_authenticated_owner"}else{"validated_outer_request_only"},
            "reported_pid":record.reported_pid,"actual_error_detail":record.detail,
            "lower_refusal_branch":record.subreason,"rejected_core":record.rejected_core,
            "detail_meaning":"Config phase/count or Hint Busy phase from actual error; never a post-rollback snapshot",
            "lower_branch_codes":{"selection_invalid":1,"selection_core_busy":2,"selection_pid_busy":3,"selection_nonce_exhausted":4,
                "preempted_state_lock_unavailable":16,"hint_core_out_of_range":17,"hint_invalid_pid":18,
                "hint_empty_member_set":19,"hint_unsorted_duplicate_member":20,"hint_nonce_exhausted":21,
                "hint_busy":22,"hint_stale_identity":23,"hint_invalid_control":24},
            "rejected_owner_observed":false,"request_identity_is_authority":false
        }));
        serde_json::json!({"status":match failure.publication(){0=>"empty",1=>"writing",2 if failure.quality()==0=>"captured",_=>"incomplete"},
            "publication":failure.publication(),"quality":failure.quality(),"record":record,"raw_words":failure.raw_words().as_slice(),
            "empty_proves_no_refusal":false,"whole_history_proven":false,"retry_permission":false,
            "refused_branch_proves_whole_syscall_no_effect":false,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }));
    let mutation_quiescence = snapshot.and_then(|s| s.mutation_quiescence.map(|stats| {
        use w::MutationQuiescenceCounter::*;
        let mut counters = serde_json::Map::new();
        for (name, counter) in [("quality", Quality), ("active_calls", ActiveCalls), ("attempts", Attempts),
            ("pending_created", Created), ("promoted", Promoted), ("cancelled", Cancelled),
            ("quarantined", Quarantined), ("other_writer_deferred", Deferred), ("rejected", Rejected),
            ("local_poll_sum", Polls), ("max_observed_readers", MaxReaders), ("active_pending", ActivePending)] {
            counters.insert(name.into(), serde_json::json!(stats.get(counter)));
        }
        let first = stats.first().map(|identity| serde_json::json!({
            "core":identity.core,"full_pid":identity.full_pid,"root":identity.root,
            "incarnation":identity.incarnation,"address_revision":identity.address_revision,
            "gate_generation":identity.gate_generation,"nonce":identity.nonce,"topology_generation":identity.topology_generation,
            "initial_observed_readers":stats.raw_words()[24],
            "outcome":match stats.first_outcome(){Some(1)=>"promoted",Some(2)=>"cancelled",Some(3)=>"quarantined",_=>"unfinished"},
            "local_poll_sum":stats.first_outcome().filter(|v|*v!=0).map(|_|stats.raw_words()[26]),
            "max_observed_readers":stats.first_outcome().filter(|v|*v!=0).map(|_|stats.raw_words()[27]),
            "is_first_created_owner_not_first_contended_owner":true,"identity_is_authority":false,
        }));
        let complete = stats.count_coherent() && stats.unresolved()==Some(0);
        serde_json::json!({"status":if complete {"captured"} else {"incomplete"},
            "count_coherent":stats.count_coherent(),"unresolved":stats.unresolved(),"counters":counters,
            "first_publication":stats.first_publication(),"first":first,"raw_words":stats.raw_words().as_slice(),
            "scope":"explicit_safe_mutation_entry_only","ordinary_usercopy_and_nonwaiting_writers_included":false,
            "poll_counts_are_not_elapsed_time_or_cpu_time":true,"reader_holder_identity_observed":false,
            "progress_requires_peer_safe_point_and_finite_kernel_reader_completion":true,
            "whole_history_proven":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }));
    let execution_rejections = snapshot.and_then(|s| s.execution_rejections.map(|rows| {
        let rows: Vec<_> = rows.into_iter().enumerate().map(|(index, row)| {
            use abi::execution_rejection::{Row, Site};
            let category = ["external_copy_efault", "external_waitset_ebusy", "clone_admission_eagain", "release_admission_refusal", "clone_ebusy"][index];
            match row {
                Row::Empty => serde_json::json!({"category":category,"status":"empty","empty_proves_no_failure":false}),
                Row::Writing => serde_json::json!({"category":category,"status":"incomplete","record":null}),
                Row::Complete(record) => {
                    let words=record.words();
                    let value=|word:usize| (words[3] & (1 << (word-5)) != 0).then_some(words[word]);
                    let site=Site::from_code(words[1]).unwrap();
                    let waitset=matches!(site,Site::WaitsetRegistration | Site::WaitsetCompletion);
                    serde_json::json!({"category":category,"status":"captured","site":format!("{site:?}"),
                        "site_code":words[1],"reason_code":words[2],"core":words[4],
                        "identity_role":if site == Site::ReleaseAdmission {"release_subject"} else if matches!(site, Site::CloneAdmission | Site::CloneBusy) {"clone_parent"} else if waitset {"waitset_caller_request"} else {"copy_target_current_caller_not_observed"},
                        "full_pid":value(5),"root":value(6),"incarnation":value(7),"address_revision":value(8),
                        "gate_generation":value(9),"nonce":value(10),"topology_generation":value(11),
                        "detail0":value(12),"detail1":value(13),
                        "copy_scope_errno":if index==0 && words[2]==12 {value(12).map(|v|v as i64)} else {None},
                        "prefault":(index==0 && words[2]==10).then(|| value(12).filter(|v|*v!=0).map(|v| serde_json::json!({
                            "fault_site_code":v & 0xff,"authority_site_code":(v >> 8) & 0xff,"admission_code":(v >> 16) & 0xff,
                            "namespace":"fatal_page_fault_failure_site_and_authority_site_v1_admission_1_nonwaiting_2_quiescent"}))).flatten(),
                        "external_errno":value(14).map(|v|v as i64),
                        "raw_words":words,
                        "reason_namespace":match site {
                            Site::WaitsetRegistration => "waitset_dispatch_error_code_v1_detail0_wait_mask_detail1_observed_pid_or_phase",
                            Site::WaitsetCompletion => "1_exact_local_dispatch_failure_2_origin_unobserved",
                            Site::ReleaseAdmission => "1_active_introductions_detail0_count_2_phase_not_committed_detail0_observed_phase_3_admission_conflict_4_admission_mismatch_5_other_detail1_proc_phase",
                            Site::CloneAdmission => "1_parent_busy_2_custody_full_3_pid_reservation_4_offer_publish_5_mechanism_6_endpoint_reject_detail0_child_pid_detail1_decision_reason",
                            Site::CloneBusy => "1_identity_2_context_3_wait_4_snapshot_5_build_6_reject_7_shared_gate_8_share_9_commit_10_closed_address_11_child_context_detail0_child_pid_or_zero_detail1_context_stop_detail_or_wait_code_or_build_1_closed_root_2_task_or_decision_reason_or_share_1_identity_2_pin_3_publish_4_memory",
                            _ => "copy_stage_v1_1_to_12_detail0_reader_error_at_stage4_prefault_refusal_at_stage10",
                        }})
                }
            }
        }).collect();
        serde_json::json!({"rows":rows,"whole_history_proven":false,
            "copy_coverage":"poll_initial_futex_input_clone_tid_output_path_bytes_and_unlocked_syscall_input_output",
            "waitset_coverage":"registration_EBUSY_and_local_completion_EBUSY",
            "terminal_stops":"recorded_only_in_KAGIROI_STOP_V1",
            "posthoc_identity_lookup":false,"record_changes_original_result":false,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }));
    let status = match snapshot {
        Some(s) if s.loss != 0 || s.invalid != 0 || s.overflow != 0 => "incomplete",
        Some(s) if s.claimed == 0 && s.clone_claimed == 0 => "empty",
        Some(_) => "captured",
        None if decode_error == Some(w::Error::Writing) => "writing",
        None if decode_error.is_some() => "invalid",
        None => "unavailable",
    };
    let detail = serde_json::json!({"status":status,"wire_version":w::VERSION,
        "snapshot_decoded":snapshot.is_some(),"revision":snapshot.map(|s|s.revision),
        "claimed":snapshot.map(|s|s.claimed),"clone_claimed":snapshot.map(|s|s.clone_claimed),
        "clone_scope":w::CLONE_SCOPE,"thread_group_excluded_count":snapshot.map(|s|s.thread_group_excluded),
        "thread_group_excluded_count_may_undercount":true,
        "clone_scope_returns_observed":snapshot.map(|s|(0..s.clone_claimed).all(|i|s.clone_record(i).is_some_and(|c|c.returned.is_some()))),
        "captured_status_is_scoped_snapshot_not_whole_clone_history":true,
        "loss":snapshot.map(|s|s.loss),"invalid":snapshot.map(|s|s.invalid),"overflow":snapshot.map(|s|s.overflow),
        "counter_meaning":"positive missing-data indicators; contended counter updates may undercount",
        "requests":requests,"clones":clones,"batch_prologue":batch_prologue,
        "notification_publication":notification_publication,"timer_maintenance":timer_maintenance,"cpu_dispatch":cpu_dispatch,"initial_run_commit_failure":initial_run_commit_failure,"mutation_quiescence":mutation_quiescence,"execution_rejections":execution_rejections,"pause_error":pause_error,"read_error":read_error,
        "decode_error":decode_error.map(|e|format!("{e:?}")),
        "raw_bytes":raw.as_ref().map(Vec::len),"raw_sha256":raw.as_ref().map(|b|hex::encode(Sha256::digest(b))),
        "receive_to_begin_includes_unmeasured_ioos_validation_resolve_read_hash":true,
        "clone_join_requires_full_pid_root_generation_and_address_revision":true,
        "cross_core_total_order_proven":false,"pure_cpu_time_proven":false,"whole_history_proven":false,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    ImageReplacementObservationV1 { raw, detail }
}

pub fn observe_image_replacement_after_pause(
    pause: &Result<()>,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> ImageReplacementObservationV1 {
    use abi::image_replacement_observer as o;
    use sha2::{Digest, Sha256};

    let pause_error = pause.as_ref().err().map(|error| format!("{error:#}"));
    let (raw, read_error) = if pause_error.is_some() {
        (None, None)
    } else {
        match read() {
            Ok(bytes) => (Some(bytes), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        }
    };
    let decoded = raw.as_deref().map(o::decode);
    let snapshot = decoded.as_ref().and_then(|value| value.as_ref().ok());
    let decode_error = decoded
        .as_ref()
        .and_then(|value| value.as_ref().err())
        .copied();
    let mut records = Vec::new();
    let mut committed = 0;
    let mut first_el0 = 0;
    let mut exited = 0;
    let mut aborted = 0;
    if let Some(snapshot) = snapshot {
        for index in 0..snapshot.claimed {
            // decode validated every claimed record in these immutable bytes.
            let record = snapshot.record(index).expect("decoded immutable observer");
            committed += usize::from(record.phases & o::COMMITTED != 0);
            first_el0 += usize::from(record.phases & o::FIRST_EL0_SVC != 0);
            exited += usize::from(record.phases & o::EXIT_COMPLETED != 0);
            aborted += usize::from(record.phases & o::ABORT_COMPLETED != 0);
            records.push(image_replacement_record_json(&record));
        }
    }
    let bounded_lossless =
        snapshot.map(|value| value.loss == 0 && value.invalid == 0 && value.overflow == 0);
    let all_terminal =
        snapshot.map(|value| value.claimed != 0 && exited + aborted == value.claimed);
    let status = match snapshot {
        Some(_) if bounded_lossless != Some(true) => "incomplete",
        Some(value) if value.claimed == 0 => "empty",
        Some(_) if all_terminal == Some(true) => "complete",
        Some(_) => "incomplete",
        None if decode_error == Some(o::DecodeErrorV1::Writing) => "writing",
        None if decode_error.is_some() => "invalid",
        None => "unavailable",
    };
    let detail = serde_json::json!({
        "status":status,"snapshot_decoded":snapshot.is_some(),
        "wire_version":o::VERSION,
        "publication_complete":snapshot.is_some(),
        "revision":snapshot.map(|value|value.revision),
        "claimed":snapshot.map(|value|value.claimed),
        "loss":snapshot.map(|value|value.loss),
        "invalid":snapshot.map(|value|value.invalid),
        "overflow":snapshot.map(|value|value.overflow),
        "bounded_snapshot_lossless":bounded_lossless,
        "all_claimed_records_decoded":snapshot.is_some(),
        "all_claimed_attempts_terminal_observed":all_terminal,
        "committed_records":committed,"first_el0_svc_records":first_el0,
        "exit_completed_records":exited,"abort_completed_records":aborted,
        "records":records,"pause_error":pause_error,"read_error":read_error,
        "decode_error":decode_error.map(|value|format!("{value:?}")),
        "raw_bytes":raw.as_ref().map(Vec::len),
        "raw_sha256":raw.as_ref().map(|bytes|hex::encode(Sha256::digest(bytes))),
        "publication_complete_meaning":"strict_even_header_and_all_claimed_record_revisions_only",
        "complete_status_meaning":"all_claimed_attempts_have_exit_or_abort_completion_and_no_reported_loss",
        "ordinal_meaning":"bounded_observer_slot_reservation_order_only",
        "attempt_total_history_proven":false,"resource_free_proven":false,
        "consumer_elf_identity_verified":false,
        "consumer_entry_page_digest_meaning":"actual_consumer_entry_page_only_not_whole_elf",
        "consumer_candidate_match":"not_attempted_no_retained_candidate_projection",
        "receipt_input_snapshot_correlation_verified":false,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    });
    ImageReplacementObservationV1 { raw, detail }
}

fn image_replacement_record_json(
    record: &abi::image_replacement_observer::RecordV1,
) -> serde_json::Value {
    use abi::image_replacement_observer as o;
    use sha2::{Digest, Sha256};

    let binding = record.delivery.binding();
    let receipt = record.receipt.as_ref().map(|receipt| {
        let value = receipt.values();
        serde_json::json!({
            "wire_sha256":hex::encode(Sha256::digest(receipt.bytes())),
            "bound_input_sha256":hex::encode(value.input_digest),
            "old_root":value.old_root,"new_root":value.new_root,
            "old_root_generation":value.old_root_generation,"new_root_generation":value.new_root_generation,
            "old_incarnation":value.old_incarnation,"new_incarnation":value.new_incarnation,
            "old_address_revision":value.old_address_revision,"new_address_revision":value.new_address_revision,
            "old_context_revision":value.old_context_revision,"new_context_revision":value.new_context_revision,
            "shape_and_delivery_binding_valid":true,
            "input_snapshot_correlation_verified":false,
            "el0_or_exit_success_proven_by_receipt":false
        })
    });
    let consumer = (record.phases & o::RECEIVED != 0).then(|| {
        let value = record.consumer;
        serde_json::json!({
            "full_pid":binding.consumer_pid,"pid_generation":abi::proc::pid_generation_v1(binding.consumer_pid),
            "root":value.root,"root_generation":value.root_generation,
            "incarnation":value.incarnation,"entry":value.entry,
            "entry_page_sha256":hex::encode(value.entry_page_sha256),
            "elf_identity_verified":false,"whole_elf_sha256":null,
            "candidate_match":"not_attempted_no_retained_candidate_projection"
        })
    });
    let first_el0 = (record.phases & o::FIRST_EL0_SVC != 0).then(|| {
        let value = record.first_el0;
        serde_json::json!({
            "saved_elr":value.saved_elr,"ttbr0_root":value.ttbr0_root,
            "syscall":value.syscall,"spsr":value.spsr,
            "saved_elr_meaning":"instruction_after_actual_first_observed_el0_svc_not_image_entry"
        })
    });
    serde_json::json!({
        "ordinal":record.ordinal,"revision":record.revision,"phases":record.phases,
        "requested":record.phases & o::REQUESTED != 0,
        "received":record.phases & o::RECEIVED != 0,
        "committed":record.phases & o::COMMITTED != 0,
        "first_el0_svc_observed":record.phases & o::FIRST_EL0_SVC != 0,
        "exit_completed":record.phases & o::EXIT_COMPLETED != 0,
        "abort_completed":record.phases & o::ABORT_COMPLETED != 0,
        "abort_errno":(record.phases & o::ABORT_COMPLETED != 0).then_some(record.abort_errno),
        "first_rejection":record.first_rejection.map(|failure| serde_json::json!({
            "operation":failure.operation,"preparation_site":failure.site as u64,
            "preparation_site_name":format!("{:?}",failure.site),"errno":failure.errno,
            "meaning":"first_recorded_rejection_not_necessarily_stopping_request_or_abort_reason"
        })),
        "creation_rejection":record.creation_rejection.map(|failure| {
            let cas = |value: o::CreationCasObservationV3| serde_json::json!({
                "expected_word":value.expected,"desired_word":value.desired,
                "returned_observed_word":value.observed,
            });
            serde_json::json!({
                "kind":failure.kind as u64,"kind_name":format!("{:?}",failure.kind),
                "core_error":failure.core_error.map(|v| v as u64),
                "core_error_name":failure.core_error.map(|v| format!("{v:?}")),
                "acquisition_cas":failure.acquisition.map(cas),
                "active_count":failure.active_count,"restoration_cas":failure.restoration.map(cas),
                "meaning":"original_decision_cas_returns_and_count_not_post_failure_snapshots",
                "delivery_digest_and_ordinal_valid":true,
                "guard_holder_identity_observed":false,"cached_owner_history_observed":false,
                "self_guard_conflict_proven":false,
            })
        }),
        "waitset_rejection":record.waitset_rejection.map(|failure| {
            serde_json::json!({
                "kind":failure.kind as u64,"kind_name":format!("{:?}",failure.kind),
                "comparison":failure.comparison.map(|c|serde_json::json!({"expected":c.expected,"observed":c.observed})),
                "phase_acquisition_cas":failure.phase_acquisition.map(|c|serde_json::json!({
                    "expected_word":c.expected,"desired_word":c.desired,"returned_observed_word":c.observed,
                })),
                "active_operations_cas":failure.active_operations.map(|n|serde_json::json!({
                    "expected_word":0,"desired_word":1_u32<<31,"returned_observed_word":n,
                })),
                "phase_restoration_cas":failure.phase_restoration_observed.map(|n|serde_json::json!({
                    "expected_word":5,"desired_word":1,"returned_observed_word":n,
                })),
                "meaning":"original_rejecting_comparison_and_cas_returns_not_later_snapshots",
                "owner_identity_comparison_is_boolean":true,
                "config_sequence_expected_zero_means_even_parity":true,
                "guard_holder_identity_observed":false,"self_guard_conflict_proven":false,
                "failstop_may_prevent_publication":true,"delivery_digest_and_ordinal_valid":true,
            })
        }),
        "target_full_pid":binding.full_pid,"target_pid_generation":abi::proc::pid_generation_v1(binding.full_pid),
        "consumer_full_pid":binding.consumer_pid,"consumer_lease":binding.consumer_lease,
        "request_seq":binding.request_seq,"delivery_seq":binding.delivery_seq,
        "request_digest":hex::encode(binding.request_digest),"delivery_digest":hex::encode(binding.delivery_digest),
        "delivery_input_content_sha256":hex::encode(record.delivery.input_digest()),
        "delivery_wire_sha256":hex::encode(Sha256::digest(record.delivery.bytes())),
        "receipt":receipt,"consumer":consumer,"first_el0_svc":first_el0,
        "exit_svc_observed":record.exit_saved_elr!=0,
        "exit_saved_elr":(record.exit_saved_elr!=0).then_some(record.exit_saved_elr),
        "exit_ttbr0_root":(record.exit_saved_elr!=0).then_some(record.exit_ttbr0_root),
        "exit_syscall":(record.exit_saved_elr!=0).then_some(record.exit_syscall),
        "raw_exit_status_argument":(record.phases & o::EXIT_COMPLETED != 0).then_some(record.exit_status),
        "exit_status_meaning":"exit_syscall_argument_i32_projected_through_u32_to_u64_not_wait4_packed_status",
        "exit_completed_meaning":"actual_proc_release_and_wait_status_publication_observed",
        "publication_complete":true,"resource_free_proven":false,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    })
}

#[cfg(test)]
#[path = "initial_export_authority_fixture.rs"]
// xtask's capture tests build their kernels with the ones not used here.
#[allow(dead_code)]
pub(super) mod fixtures;
#[cfg(test)]
mod tests {
    use super::*;

    use super::fixtures::*;

    #[test]
    fn stop_record_elf_object_is_exact_initialized_range_bound_to_loaded_kernel() {
        use sha2::Digest;
        let bytes = fixture_with_stop_record();
        let digest = sha2::Sha256::digest(&bytes).into();
        let authority = resolve_optional(&bytes, digest).unwrap().unwrap();
        assert_eq!(authority.stop_record_physical_address(), Some(STOP_VA));
        authority.validate_loaded_binding(digest, BASE).unwrap();
        assert!(authority.validate_loaded_binding([0; 32], BASE).is_err());
        for (offset, value) in [
            (STOP_SYM + 4 * 24 + 16, abi::stop_record::BYTES as u64 - 8),
            (STOP_SYM + 4 * 24 + 8, STOP_VA + 8),
            (STOP_SH + 4 * 64 + 48, 8),
        ] {
            let mut bad = bytes.clone();
            u64_at(&mut bad, offset, value);
            assert!(resolve_optional(&bad, digest).is_err(), "{offset:#x}");
        }
        // A sequenced or claimed slot in the sealed image is not an initial record.
        let mut claimed = bytes.clone();
        u64_at(
            &mut claimed,
            STOP_DATA + abi::stop_record::stop_slot_word(1) * 8,
            1,
        );
        assert!(resolve_optional(&claimed, digest).is_err());
        let mut sequenced = bytes.clone();
        u64_at(
            &mut sequenced,
            STOP_DATA + abi::stop_record::header::STOP_SEQ * 8,
            1,
        );
        assert!(resolve_optional(&sequenced, digest).is_err());
        let mut magic = bytes.clone();
        magic[STOP_DATA] ^= 1;
        assert!(resolve_optional(&magic, digest).is_err());
        let mut duplicate = bytes.clone();
        duplicate.copy_within(STOP_SYM + 4 * 24..STOP_SYM + 5 * 24, STOP_SYM + 3 * 24);
        assert!(resolve_optional(&duplicate, digest).is_err());
    }

    #[test]
    fn stop_record_pause_decoder_keeps_raw_empty_partial_stop_and_unavailable_separate() {
        use abi::stop_record as w;
        use core::cell::Cell;
        let mut words = [0u64; w::WORDS];
        words[..w::HEADER_WORDS].copy_from_slice(&w::initial_header(0));
        let to_bytes = |words: &[u64; w::WORDS]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_le_bytes()).collect()
        };
        let raw = to_bytes(&words);
        let empty = observe_stop_record_after_pause(&Ok(()), || Ok(raw.clone()));
        assert_eq!(empty.detail["status"], "empty");
        assert_eq!(empty.detail["empty_does_not_prove_no_stop"], true);
        let mut record = w::StopRecordV1::new(
            1,
            w::StopClass::HwException,
            1,
            w::file_id(b"kernel/src/arch/aarch64/exception.rs"),
            40,
            5,
            w::StopDomain::Exception,
            2,
            w::Arch::Aarch64,
        );
        record.hw = [
            Some(0x9600_0046),
            Some(0x600f_fff8),
            Some(0x4010_0000),
            Some(5),
            Some(0x600f_fff0),
            Some(0x4010_0004),
        ];
        words[w::stop_slot_word(1)..w::stop_slot_word(1) + w::STOP_SLOT_WORDS]
            .copy_from_slice(&record.words());
        words[w::header::STOP_SEQ] = 1;
        let raw = to_bytes(&words);
        let complete = observe_stop_record_after_pause(&Ok(()), || Ok(raw.clone()));
        assert_eq!(
            complete.detail["status"], "captured",
            "{:#}",
            complete.detail
        );
        assert_eq!(complete.detail["cores"][1]["stop"]["class"], "HwException");
        assert_eq!(complete.raw.as_deref(), Some(raw.as_slice()));
        assert_eq!(complete.detail["acceptance_eligible"], false);
        let mut writing = words;
        writing[w::stop_slot_word(1)] = 1;
        let partial = observe_stop_record_after_pause(&Ok(()), || Ok(to_bytes(&writing)));
        assert_eq!(partial.detail["status"], "incomplete");
        let mut bad = words;
        bad[w::stop_slot_word(1) + w::slot::CLASS] = 99;
        let invalid = observe_stop_record_after_pause(&Ok(()), || Ok(to_bytes(&bad)));
        assert_eq!(invalid.detail["status"], "invalid");
        let called = Cell::new(false);
        let unpaused = observe_stop_record_after_pause(&Err(anyhow::anyhow!("not paused")), || {
            called.set(true);
            Ok(raw.clone())
        });
        assert_eq!(unpaused.detail["status"], "unavailable");
        assert!(!called.get());
        assert!(unpaused.raw.is_none());
        assert_eq!(
            observe_stop_record_after_pause(&Ok(()), || Err(anyhow::anyhow!("read failed"))).detail
                ["status"],
            "unavailable"
        );
    }

    #[test]
    fn scalar_cells_reject_wrong_owner_alias_overflow_and_alignment() {
        use abi::initial_image_export::InitialImageExportScalarCellsV1;
        let projection = resolve_optional(&fixture(), [7; 32]).unwrap().unwrap();
        let valid = InitialImageExportScalarCellsV1 {
            creation_admission_pa: BASE + 0x200,
            proc_pid_pa: BASE + 0x100,
            proc_root_pa: BASE + 0x108,
            proc_address_revision_pa: BASE + 0x110,
        };
        projection.validate_scalar_cells(valid).unwrap();
        for invalid in [
            InitialImageExportScalarCellsV1 {
                creation_admission_pa: BASE + 0x100,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                creation_admission_pa: BASE + 0x300,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                creation_admission_pa: u64::MAX - 3,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                proc_pid_pa: BASE + 0x101,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                proc_pid_pa: BASE + 0x108,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                proc_root_pa: BASE + 0x104,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                proc_root_pa: BASE + 0x200,
                ..valid
            },
            InitialImageExportScalarCellsV1 {
                proc_address_revision_pa: BASE,
                ..valid
            },
        ] {
            assert!(projection.validate_scalar_cells(invalid).is_err());
        }
    }

    #[test]
    fn absence_is_optional_but_partial_and_duplicate_symbols_are_rejected() {
        let mut absent = fixture();
        u64_at(&mut absent, SH + 128 + 32, 24);
        assert!(resolve_optional(&absent, [7; 32]).unwrap().is_none());
        let mut partial = fixture();
        u64_at(&mut partial, SH + 128 + 32, 3 * 24);
        assert!(resolve_optional(&partial, [7; 32]).is_err());
        let mut duplicate = fixture();
        let name = duplicate[SYM + 24..SYM + 28].to_vec();
        duplicate[SYM + 48..SYM + 52].copy_from_slice(&name);
        assert!(resolve_optional(&duplicate, [7; 32]).is_err());
    }

    #[test]
    fn malformed_symbols_and_load_ownership_reject_before_projection() {
        assert!(resolve_optional(&fixture(), [7; 32]).unwrap().is_some());
        let cases: &[fn(&mut [u8])] = &[
            |b| u16_at(b, 18, elf::EM_X86_64),
            |b| u16_at(b, SYM + 24 + 6, 0),
            |b| b[SYM + 24 + 4] = (elf::STB_GLOBAL << 4) | elf::STT_FUNC,
            |b| b[SYM + 24 + 4] = (elf::STB_WEAK << 4) | elf::STT_OBJECT,
            |b| u64_at(b, SYM + 24 + 16, 120),
            |b| u64_at(b, SYM + 48 + 16, 0),
            |b| u64_at(b, SYM + 48 + 8, BASE + 0x101),
            |b| u64_at(b, SYM + 48 + 16, u64::MAX - 7),
            |b| u64_at(b, SYM + 48 + 8, BASE + 0x40),
            |b| u64_at(b, SYM + 72 + 8, BASE + 0x480),
            |b| u32_at(b, PH + 4, elf::PF_R),
            |b| u32_at(b, PH + 4, elf::PF_R | elf::PF_W | elf::PF_X),
            |b| u64_at(b, PH + 24, BASE + 0x1000),
            |b| u64_at(b, PH + 32, 0x700),
            |b| u64_at(b, PH + 40, 0x280),
            |b| {
                u64_at(b, PH + 32, 0x200);
                u64_at(b, PH + 40, 0x280);
            },
            |b| u64_at(b, SH + 64 + 8, u64::from(elf::SHF_ALLOC)),
            |b| u64_at(b, SH + 64 + 48, 1),
            |b| {
                u16_at(b, 56, 2);
                let copy = b[PH..PH + 56].to_vec();
                b[PH + 56..PH + 112].copy_from_slice(&copy);
            },
        ];
        for (index, mutate) in cases.iter().enumerate() {
            let mut bytes = fixture();
            mutate(&mut bytes);
            assert!(
                resolve_optional(&bytes, [7; 32]).is_err(),
                "accepted mutation {index}"
            );
        }
    }
}

impl InitialExportAuthorityElfV1 {
    pub fn kernel_sha256(&self) -> [u8; 32] {
        self.kernel_sha256
    }
    pub fn anchor_physical_address(&self) -> u64 {
        self.objects[0].start
    }
    pub fn image_base(&self) -> u64 {
        self.image_base
    }
    pub fn validate_initial_export_page_owners(
        &self,
        page: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
    ) -> Result<()> {
        self.validate_scalar_cells(page.scalar_cells)?;
        for region in page.regions {
            let end = region
                .physical_base
                .checked_add(region.byte_len)
                .context("INITIAL_EXPORT_DYNAMIC_REGION_OVERFLOW")?;
            if self
                .objects
                .iter()
                .any(|object| region.physical_base < object.end && object.start < end)
            {
                bail!("INITIAL_EXPORT_DYNAMIC_REGION_ALIASES_STATIC_OWNER");
            }
        }
        Ok(())
    }
}
