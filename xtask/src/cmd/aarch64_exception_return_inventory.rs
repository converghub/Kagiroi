use crate::paths::out_paths;
use crate::util::host_sha256::HostSha256;
use anyhow::{Context, Result, bail};
use object::{
    Architecture, BinaryFormat, Endianness, Object, ObjectKind, ObjectSection, ObjectSymbol,
    SectionFlags, SymbolFlags, SymbolKind, SymbolSection,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const INVENTORY_SCHEMA_V1: &str = "kagiroi.aarch64.exception_return_inventory.v1";
const ARTIFACT_DIRECTORY_V1: &str = "review/execution-user-access-gate-v1";
const ERET_WORD_V1: u32 = 0xd69f_03e0;
const ERETAA_WORD_V1: u32 = 0xd69f_0bff;
const ERETAB_WORD_V1: u32 = 0xd69f_0fff;
const ELF64_HEADER_SIZE_V1: usize = 64;
const ELF64_PROGRAM_HEADER_SIZE_V1: usize = 56;
const ELF_PT_LOAD_V1: u32 = 1;
const ELF_PF_X_V1: u32 = 1;
const RESERVED_RETURN_FRONTIER_PREFIX_V1: &[u8] = b"__kagiroi_el0_eret_";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VerificationOriginV1 {
    CacheHit,
    FreshBuild,
}

impl VerificationOriginV1 {
    const fn as_str(self) -> &'static str {
        match self {
            Self::CacheHit => "cache_hit",
            Self::FreshBuild => "fresh_build",
        }
    }
}

#[derive(Clone, Copy)]
struct ExpectedReturnFrontierV1 {
    symbol: &'static str,
    instruction: &'static str,
    word: u32,
}

const EXPECTED_RETURN_FRONTIERS_V1: [ExpectedReturnFrontierV1; 3] = [
    ExpectedReturnFrontierV1 {
        symbol: "__kagiroi_el0_eret_boot_v1",
        instruction: "eret",
        word: ERET_WORD_V1,
    },
    ExpectedReturnFrontierV1 {
        symbol: "__kagiroi_el0_eret_irq_v1",
        instruction: "eret",
        word: ERET_WORD_V1,
    },
    ExpectedReturnFrontierV1 {
        symbol: "__kagiroi_el0_eret_sync_frame_v1",
        instruction: "eret",
        word: ERET_WORD_V1,
    },
];

#[derive(Debug, Serialize)]
struct ExceptionReturnSiteV1 {
    address: String,
    section: String,
    section_index: usize,
    instruction: String,
    word: String,
    frontier_symbol: Option<String>,
    frontier_symbol_kind: Option<String>,
    frontier_symbol_size: Option<u64>,
}

#[derive(Debug, Serialize)]
struct ExceptionReturnInventoryV1 {
    schema: &'static str,
    role: &'static str,
    status: &'static str,
    blocking_reason: &'static str,
    target_arch: &'static str,
    profile: String,
    verification_origin: String,
    elf_path: String,
    elf_sha256: String,
    scan_complete: bool,
    complete: bool,
    valid: bool,
    executable_segment_count: usize,
    executable_section_count: usize,
    expected_site_count: usize,
    sites: Vec<ExceptionReturnSiteV1>,
    issues: Vec<String>,
    acceptance_eligible: bool,
    release_proof: bool,
    runtime_execution_proof: bool,
}

struct InspectionV1 {
    scan_complete: bool,
    executable_segment_count: usize,
    executable_section_count: usize,
    sites: Vec<ExceptionReturnSiteV1>,
    issues: Vec<String>,
}

#[derive(Clone, Debug)]
struct ExecutableLoadSegmentV1 {
    program_header_index: usize,
    file_offset: u64,
    file_size: u64,
    virtual_address: u64,
    memory_size: u64,
}

#[derive(Clone, Debug)]
struct ExecutableSectionV1 {
    index: usize,
    name: String,
    file_offset: u64,
    size: u64,
    address: u64,
}

#[derive(Clone, Debug)]
struct SymbolObservationV1 {
    address: u64,
    size: u64,
    kind: SymbolKind,
    elf_binding: u8,
    elf_type: u8,
    elf_other: u8,
    section_class: SymbolSectionClassV1,
    section_index: Option<usize>,
    is_definition: bool,
    is_global: bool,
    table_occurrences: BTreeMap<SymbolTableOriginV1, SymbolTableOccurrencesV1>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SymbolTableOriginV1 {
    Symtab,
    Dynsym,
}

impl SymbolTableOriginV1 {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Symtab => "symtab",
            Self::Dynsym => "dynsym",
        }
    }
}

#[derive(Clone, Debug, Default)]
struct SymbolTableOccurrencesV1 {
    indices: BTreeSet<usize>,
    count: usize,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SymbolSectionClassV1 {
    Unknown,
    None,
    Undefined,
    Absolute,
    Common,
    Section,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct SymbolSemanticDefinitionV1 {
    address: u64,
    size: u64,
    elf_binding: u8,
    elf_type: u8,
    elf_other: u8,
    section_class: SymbolSectionClassV1,
    section_index: Option<usize>,
    is_definition: bool,
    is_global: bool,
}

impl SymbolObservationV1 {
    fn semantic_definition(&self) -> SymbolSemanticDefinitionV1 {
        SymbolSemanticDefinitionV1 {
            address: self.address,
            size: self.size,
            elf_binding: self.elf_binding,
            elf_type: self.elf_type,
            elf_other: self.elf_other,
            section_class: self.section_class,
            section_index: self.section_index,
            is_definition: self.is_definition,
            is_global: self.is_global,
        }
    }
}

fn symbol_section_class(section: SymbolSection) -> SymbolSectionClassV1 {
    match section {
        SymbolSection::Unknown => SymbolSectionClassV1::Unknown,
        SymbolSection::None => SymbolSectionClassV1::None,
        SymbolSection::Undefined => SymbolSectionClassV1::Undefined,
        SymbolSection::Absolute => SymbolSectionClassV1::Absolute,
        SymbolSection::Common => SymbolSectionClassV1::Common,
        SymbolSection::Section(_) => SymbolSectionClassV1::Section,
        _ => SymbolSectionClassV1::Unknown,
    }
}

type FrontierSymbolInventoryV1 =
    BTreeMap<String, BTreeMap<SymbolSemanticDefinitionV1, SymbolObservationV1>>;

fn expected_frontier_for_name_bytes(name: &[u8]) -> Option<&'static ExpectedReturnFrontierV1> {
    EXPECTED_RETURN_FRONTIERS_V1
        .iter()
        .find(|frontier| frontier.symbol.as_bytes() == name)
}

fn render_symbol_name_bytes(name: &[u8]) -> String {
    name.iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

fn insert_frontier_symbol_observation(
    symbols: &mut FrontierSymbolInventoryV1,
    name: &str,
    table_origin: SymbolTableOriginV1,
    symbol_index: usize,
    observation: SymbolObservationV1,
) {
    let stored = symbols
        .entry(name.to_string())
        .or_default()
        .entry(observation.semantic_definition())
        .or_insert(observation);
    let occurrences = stored.table_occurrences.entry(table_origin).or_default();
    occurrences.count += 1;
    occurrences.indices.insert(symbol_index);
}

fn exception_return_instruction(word: u32) -> Option<&'static str> {
    match word {
        ERET_WORD_V1 => Some("eret"),
        ERETAA_WORD_V1 => Some("eretaa"),
        ERETAB_WORD_V1 => Some("eretab"),
        _ => None,
    }
}

fn symbol_kind_name(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Unknown => "unknown",
        SymbolKind::Text => "text",
        SymbolKind::Data => "data",
        SymbolKind::Section => "section",
        SymbolKind::File => "file",
        SymbolKind::Label => "label",
        SymbolKind::Tls => "tls",
        _ => "unsupported",
    }
}

fn executable_elf_section(flags: SectionFlags) -> bool {
    let required = u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR);
    matches!(
        flags,
        SectionFlags::Elf { sh_flags }
            if sh_flags & required == required
    )
}

fn nonallocated_elf_executable_section(flags: SectionFlags) -> bool {
    matches!(
        flags,
        SectionFlags::Elf { sh_flags }
            if sh_flags & u64::from(object::elf::SHF_EXECINSTR) != 0
                && sh_flags & u64::from(object::elf::SHF_ALLOC) == 0
    )
}

fn read_elf_u16(bytes: &[u8], offset: usize, field: &str) -> Result<u16> {
    let end = offset
        .checked_add(2)
        .with_context(|| format!("ELF field offset overflows: {field}"))?;
    let value = bytes
        .get(offset..end)
        .with_context(|| format!("ELF field is out of file: {field}"))?;
    Ok(u16::from_le_bytes(
        value.try_into().expect("two-byte ELF field"),
    ))
}

fn read_elf_u32(bytes: &[u8], offset: usize, field: &str) -> Result<u32> {
    let end = offset
        .checked_add(4)
        .with_context(|| format!("ELF field offset overflows: {field}"))?;
    let value = bytes
        .get(offset..end)
        .with_context(|| format!("ELF field is out of file: {field}"))?;
    Ok(u32::from_le_bytes(
        value.try_into().expect("four-byte ELF field"),
    ))
}

fn read_elf_u64(bytes: &[u8], offset: usize, field: &str) -> Result<u64> {
    let end = offset
        .checked_add(8)
        .with_context(|| format!("ELF field offset overflows: {field}"))?;
    let value = bytes
        .get(offset..end)
        .with_context(|| format!("ELF field is out of file: {field}"))?;
    Ok(u64::from_le_bytes(
        value.try_into().expect("eight-byte ELF field"),
    ))
}

fn parse_executable_load_segments(bytes: &[u8]) -> Result<Vec<ExecutableLoadSegmentV1>> {
    if bytes.len() < ELF64_HEADER_SIZE_V1 {
        bail!("ELF64 header is truncated: bytes={}", bytes.len());
    }
    if bytes.get(0..4) != Some(b"\x7fELF")
        || bytes[4] != object::elf::ELFCLASS64
        || bytes[5] != object::elf::ELFDATA2LSB
        || bytes[6] != object::elf::EV_CURRENT as u8
    {
        bail!("ELF identification is not ELF64 little-endian current-version");
    }
    if read_elf_u16(bytes, 16, "e_type")? != object::elf::ET_EXEC
        || read_elf_u16(bytes, 18, "e_machine")? != object::elf::EM_AARCH64
    {
        bail!("ELF header is not an AArch64 executable");
    }
    if read_elf_u32(bytes, 20, "e_version")? != u32::from(object::elf::EV_CURRENT) {
        bail!("ELF header version is not current");
    }
    if usize::from(read_elf_u16(bytes, 52, "e_ehsize")?) != ELF64_HEADER_SIZE_V1 {
        bail!("ELF64 header size is not canonical");
    }

    let program_header_offset = usize::try_from(read_elf_u64(bytes, 32, "e_phoff")?)
        .context("ELF program-header offset does not fit host usize")?;
    let program_header_entry_size = usize::from(read_elf_u16(bytes, 54, "e_phentsize")?);
    let program_header_count = usize::from(read_elf_u16(bytes, 56, "e_phnum")?);
    if program_header_count == 0 || program_header_count == usize::from(object::elf::PN_XNUM) {
        bail!("ELF has no directly enumerable program-header table");
    }
    if program_header_entry_size != ELF64_PROGRAM_HEADER_SIZE_V1 {
        bail!("ELF64 program-header entry size is not canonical: {program_header_entry_size}");
    }
    let program_header_table_size = program_header_count
        .checked_mul(program_header_entry_size)
        .context("ELF program-header table size overflows")?;
    let program_header_table_end = program_header_offset
        .checked_add(program_header_table_size)
        .context("ELF program-header table range overflows")?;
    if program_header_offset < ELF64_HEADER_SIZE_V1 || program_header_table_end > bytes.len() {
        bail!(
            "ELF program-header table is outside the file: offset={program_header_offset} end={program_header_table_end} bytes={}",
            bytes.len()
        );
    }

    let mut executable_segments = Vec::new();
    for program_header_index in 0..program_header_count {
        let header_offset = program_header_offset
            .checked_add(
                program_header_index
                    .checked_mul(program_header_entry_size)
                    .context("ELF program-header index overflows")?,
            )
            .context("ELF program-header offset overflows")?;
        let program_type = read_elf_u32(bytes, header_offset, "p_type")?;
        let flags = read_elf_u32(bytes, header_offset + 4, "p_flags")?;
        if program_type != ELF_PT_LOAD_V1 || flags & ELF_PF_X_V1 == 0 {
            continue;
        }
        let file_offset = read_elf_u64(bytes, header_offset + 8, "p_offset")?;
        let virtual_address = read_elf_u64(bytes, header_offset + 16, "p_vaddr")?;
        let file_size = read_elf_u64(bytes, header_offset + 32, "p_filesz")?;
        let memory_size = read_elf_u64(bytes, header_offset + 40, "p_memsz")?;
        let alignment = read_elf_u64(bytes, header_offset + 48, "p_align")?;
        if file_size == 0 || memory_size < file_size {
            bail!(
                "executable PT_LOAD has an invalid file/memory size: phdr={program_header_index} file={file_size} memory={memory_size}"
            );
        }
        if file_offset % 4 != 0 || virtual_address % 4 != 0 || file_size % 4 != 0 {
            bail!(
                "executable PT_LOAD is not a complete aligned AArch64 instruction stream: phdr={program_header_index} offset=0x{file_offset:x} address=0x{virtual_address:x} bytes={file_size}"
            );
        }
        if alignment > 1
            && (!alignment.is_power_of_two()
                || file_offset % alignment != virtual_address % alignment)
        {
            bail!(
                "executable PT_LOAD has invalid alignment: phdr={program_header_index} offset=0x{file_offset:x} address=0x{virtual_address:x} align={alignment}"
            );
        }
        let file_end = file_offset
            .checked_add(file_size)
            .context("executable PT_LOAD file range overflows")?;
        let _memory_end = virtual_address
            .checked_add(memory_size)
            .context("executable PT_LOAD memory range overflows")?;
        if file_end > bytes.len() as u64 {
            bail!(
                "executable PT_LOAD file range is outside the ELF: phdr={program_header_index} end=0x{file_end:x} bytes=0x{:x}",
                bytes.len()
            );
        }
        executable_segments.push(ExecutableLoadSegmentV1 {
            program_header_index,
            file_offset,
            file_size,
            virtual_address,
            memory_size,
        });
    }
    if executable_segments.is_empty() {
        bail!("final AArch64 kernel ELF has no file-backed executable PT_LOAD segment");
    }
    for (index, segment) in executable_segments.iter().enumerate() {
        let segment_file_end = segment.file_offset + segment.file_size;
        let segment_memory_end = segment.virtual_address + segment.memory_size;
        for other in executable_segments.iter().skip(index + 1) {
            let other_file_end = other.file_offset + other.file_size;
            let other_memory_end = other.virtual_address + other.memory_size;
            if segment.file_offset < other_file_end && other.file_offset < segment_file_end {
                bail!(
                    "file-backed executable PT_LOAD ranges overlap: phdr={} and phdr={}",
                    segment.program_header_index,
                    other.program_header_index
                );
            }
            if segment.virtual_address < other_memory_end
                && other.virtual_address < segment_memory_end
            {
                bail!(
                    "executable PT_LOAD memory ranges overlap: phdr={} and phdr={}",
                    segment.program_header_index,
                    other.program_header_index
                );
            }
        }
    }
    Ok(executable_segments)
}

fn inspect_aarch64_elf(bytes: &[u8]) -> Result<InspectionV1> {
    let object = object::File::parse(bytes).context("parse final kernel ELF")?;
    let mut scan_complete = true;
    let mut issues = Vec::new();
    if object.format() != BinaryFormat::Elf {
        scan_complete = false;
        issues.push("final kernel artifact is not ELF".to_string());
    }
    if object.architecture() != Architecture::Aarch64 {
        scan_complete = false;
        issues.push(format!(
            "final kernel ELF architecture is not AArch64: {:?}",
            object.architecture()
        ));
    }
    if object.endianness() != Endianness::Little {
        scan_complete = false;
        issues.push(format!(
            "final AArch64 kernel ELF is not little-endian: {:?}",
            object.endianness()
        ));
    }
    if !object.is_64() {
        scan_complete = false;
        issues.push("final AArch64 kernel ELF is not ELF64".to_string());
    }
    if object.kind() != ObjectKind::Executable {
        scan_complete = false;
        issues.push(format!(
            "final AArch64 kernel ELF is not an executable image: {:?}",
            object.kind()
        ));
    }

    let mut executable_sections = BTreeSet::new();
    let mut executable_section_descriptors = Vec::new();
    let mut sites_by_address = BTreeMap::new();
    let mut executable_ranges: Vec<(u64, u64, usize, String)> = Vec::new();
    let mut executable_segments = Vec::new();
    if object.format() == BinaryFormat::Elf
        && object.architecture() == Architecture::Aarch64
        && object.endianness() == Endianness::Little
        && object.is_64()
        && object.kind() == ObjectKind::Executable
    {
        match parse_executable_load_segments(bytes) {
            Ok(segments) => executable_segments = segments,
            Err(error) => {
                scan_complete = false;
                issues.push(format!("executable PT_LOAD inventory failed: {error:#}"));
            }
        }
        for section in object.sections() {
            if nonallocated_elf_executable_section(section.flags()) {
                scan_complete = false;
                issues.push(format!(
                    "executable ELF section is not loadable: {}[{}]",
                    section.name().unwrap_or("<non-utf8>"),
                    section.index().0
                ));
                continue;
            }
            if !executable_elf_section(section.flags()) {
                continue;
            }
            executable_sections.insert(section.index().0);
            let section_name = section.name().unwrap_or("<non-utf8>").to_string();
            let Some(section_end) = section.address().checked_add(section.size()) else {
                scan_complete = false;
                issues.push(format!(
                    "executable section address range overflows: {section_name}"
                ));
                continue;
            };
            if section.size() != 0 {
                for (other_start, other_end, other_index, other_name) in &executable_ranges {
                    if section.address() < *other_end && *other_start < section_end {
                        scan_complete = false;
                        issues.push(format!(
                            "executable ELF sections overlap: {section_name}[{}]=0x{:x}..0x{:x} and {other_name}[{other_index}]=0x{other_start:x}..0x{other_end:x}",
                            section.index().0,
                            section.address(),
                            section_end
                        ));
                    }
                }
                executable_ranges.push((
                    section.address(),
                    section_end,
                    section.index().0,
                    section_name.clone(),
                ));
            }
            let Some((file_offset, file_size)) = section.file_range() else {
                scan_complete = false;
                issues.push(format!(
                    "executable section has no file-backed range: {section_name}"
                ));
                continue;
            };
            if section.address() % 4 != 0 || file_offset % 4 != 0 || file_size % 4 != 0 {
                scan_complete = false;
                issues.push(format!(
                    "executable section is not a complete aligned AArch64 instruction stream: {section_name} address=0x{:x} offset=0x{file_offset:x} bytes={file_size}",
                    section.address()
                ));
            }
            if section.size() != file_size {
                scan_complete = false;
                issues.push(format!(
                    "executable section memory/file size differs: {section_name} memory={} file={file_size}",
                    section.size()
                ));
            }
            let Some(file_end) = file_offset.checked_add(file_size) else {
                scan_complete = false;
                issues.push(format!(
                    "executable section file range overflows: {section_name}"
                ));
                continue;
            };
            if file_end > bytes.len() as u64 {
                scan_complete = false;
                issues.push(format!(
                    "executable section file range is outside the ELF: {section_name} end=0x{file_end:x} bytes=0x{:x}",
                    bytes.len()
                ));
                continue;
            }
            let covering_segments: Vec<_> = executable_segments
                .iter()
                .filter(|segment| {
                    let segment_file_end = segment.file_offset + segment.file_size;
                    let Some(relative_offset) = file_offset.checked_sub(segment.file_offset) else {
                        return false;
                    };
                    file_end <= segment_file_end
                        && segment
                            .virtual_address
                            .checked_add(relative_offset)
                            .is_some_and(|mapped| mapped == section.address())
                })
                .collect();
            if covering_segments.len() != 1 {
                scan_complete = false;
                issues.push(format!(
                    "executable section is not covered exactly once by a congruent executable PT_LOAD: {section_name} count={}",
                    covering_segments.len()
                ));
            }
            executable_section_descriptors.push(ExecutableSectionV1 {
                index: section.index().0,
                name: section_name,
                file_offset,
                size: file_size,
                address: section.address(),
            });
        }

        for segment in &executable_segments {
            let file_start = usize::try_from(segment.file_offset)
                .context("executable PT_LOAD file offset does not fit host usize")?;
            let file_end = usize::try_from(segment.file_offset + segment.file_size)
                .context("executable PT_LOAD file end does not fit host usize")?;
            let data = bytes
                .get(file_start..file_end)
                .context("read validated executable PT_LOAD file range")?;
            for (index, instruction) in data.chunks_exact(4).enumerate() {
                let word = u32::from_le_bytes(instruction.try_into().expect("four-byte chunk"));
                let Some(kind) = exception_return_instruction(word) else {
                    continue;
                };
                let instruction_offset = (index as u64) * 4;
                let address = segment.virtual_address + instruction_offset;
                let file_offset = segment.file_offset + instruction_offset;
                let matching_sections: Vec<_> = executable_section_descriptors
                    .iter()
                    .filter(|section| {
                        section.address <= address
                            && address + 4 <= section.address + section.size
                            && section.file_offset <= file_offset
                            && file_offset + 4 <= section.file_offset + section.size
                    })
                    .collect();
                let (section, section_index) = match matching_sections.as_slice() {
                    [] => (
                        format!("<pf_x_unsectioned_phdr_{}>", segment.program_header_index),
                        usize::MAX,
                    ),
                    [section] => (section.name.clone(), section.index),
                    _ => {
                        scan_complete = false;
                        issues.push(format!(
                            "exception-return address is covered by multiple executable sections: 0x{address:016x}"
                        ));
                        (
                            format!("<pf_x_ambiguous_phdr_{}>", segment.program_header_index),
                            usize::MAX,
                        )
                    }
                };
                if sites_by_address.contains_key(&address) {
                    scan_complete = false;
                    issues.push(format!(
                        "duplicate exception-return address in executable PT_LOAD segments: 0x{address:016x}"
                    ));
                    continue;
                }
                sites_by_address.insert(
                    address,
                    ExceptionReturnSiteV1 {
                        address: format!("0x{address:016x}"),
                        section,
                        section_index,
                        instruction: kind.to_string(),
                        word: format!("0x{word:08x}"),
                        frontier_symbol: None,
                        frontier_symbol_kind: None,
                        frontier_symbol_size: None,
                    },
                );
            }
        }
    }
    if executable_sections.is_empty() {
        issues.push(
            "final AArch64 kernel ELF has no allocated executable sections for frontier-symbol bijection"
                .to_string(),
        );
    }

    let mut symbols: FrontierSymbolInventoryV1 = BTreeMap::new();
    for (symbol_table, symbol) in object
        .symbols()
        .map(|symbol| (SymbolTableOriginV1::Symtab, symbol))
        .chain(
            object
                .dynamic_symbols()
                .map(|symbol| (SymbolTableOriginV1::Dynsym, symbol)),
        )
    {
        let symbol_table_name = symbol_table.as_str();
        let symbol_index = symbol.index().0;
        let name_bytes = match symbol.name_bytes() {
            Ok(name) => name,
            Err(error) => {
                scan_complete = false;
                issues.push(format!(
                    "{symbol_table_name} symbol name is malformed or st_name is out of range: index={symbol_index} error={error}"
                ));
                continue;
            }
        };
        if std::str::from_utf8(name_bytes).is_err() {
            scan_complete = false;
            issues.push(format!(
                "{symbol_table_name} symbol name is non-UTF8: index={symbol_index} bytes={}",
                render_symbol_name_bytes(name_bytes)
            ));
        }
        let expected_frontier = expected_frontier_for_name_bytes(name_bytes);
        if name_bytes.starts_with(RESERVED_RETURN_FRONTIER_PREFIX_V1) && expected_frontier.is_none()
        {
            issues.push(format!(
                "unknown reserved exception-return frontier symbol: table={symbol_table_name} index={symbol_index} bytes={}",
                render_symbol_name_bytes(name_bytes)
            ));
            continue;
        }
        let Some(expected_frontier) = expected_frontier else {
            continue;
        };
        let (elf_binding, elf_type, elf_other) = match symbol.flags() {
            SymbolFlags::Elf { st_info, st_other } => (st_info >> 4, st_info & 0x0f, st_other),
            _ => (u8::MAX, u8::MAX, u8::MAX),
        };
        insert_frontier_symbol_observation(
            &mut symbols,
            expected_frontier.symbol,
            symbol_table,
            symbol_index,
            SymbolObservationV1 {
                address: symbol.address(),
                size: symbol.size(),
                kind: symbol.kind(),
                elf_binding,
                elf_type,
                elf_other,
                section_class: symbol_section_class(symbol.section()),
                section_index: symbol.section_index().map(|index| index.0),
                is_definition: symbol.is_definition(),
                is_global: symbol.is_global(),
                table_occurrences: BTreeMap::new(),
            },
        );
    }

    let mut expected_addresses = BTreeSet::new();
    for expected in EXPECTED_RETURN_FRONTIERS_V1 {
        let Some(observations) = symbols.get(expected.symbol) else {
            issues.push(format!(
                "missing stable exception-return frontier symbol: {}",
                expected.symbol
            ));
            continue;
        };
        let mut same_table_duplicate_found = false;
        for symbol in observations.values() {
            for (table_origin, occurrences) in &symbol.table_occurrences {
                if occurrences.count > 1 {
                    scan_complete = false;
                    same_table_duplicate_found = true;
                    issues.push(format!(
                        "stable exception-return frontier has a same-table exact duplicate: {} table={} count={} indices={:?}",
                        expected.symbol,
                        table_origin.as_str(),
                        occurrences.count,
                        occurrences.indices
                    ));
                }
            }
        }
        if same_table_duplicate_found {
            continue;
        }
        if observations.len() != 1 {
            issues.push(format!(
                "stable exception-return frontier symbol is not unique: {} count={}",
                expected.symbol,
                observations.len()
            ));
            continue;
        }
        let symbol = observations
            .values()
            .next()
            .expect("one semantic frontier observation");
        if !symbol.is_definition
            || !symbol.is_global
            || symbol.kind != SymbolKind::Text
            || symbol.elf_binding != object::elf::STB_GLOBAL
            || symbol.elf_type != object::elf::STT_FUNC
            || symbol.size != 4
            || symbol.section_class != SymbolSectionClassV1::Section
            || symbol
                .section_index
                .is_none_or(|index| !executable_sections.contains(&index))
        {
            issues.push(format!(
                "frontier symbol has wrong definition/binding/type/size/section: {} definition={} global={} binding={} type={} other={} kind={} size={} section_class={:?} section={:?}",
                expected.symbol,
                symbol.is_definition,
                symbol.is_global,
                symbol.elf_binding,
                symbol.elf_type,
                symbol.elf_other,
                symbol_kind_name(symbol.kind),
                symbol.size,
                symbol.section_class,
                symbol.section_index
            ));
            continue;
        }
        if !expected_addresses.insert(symbol.address) {
            issues.push(format!(
                "stable return frontiers alias one address: {} at 0x{:016x}",
                expected.symbol, symbol.address
            ));
        }
        let Some(site) = sites_by_address.get_mut(&symbol.address) else {
            issues.push(format!(
                "frontier symbol does not address a decoded exception return: {} at 0x{:016x}",
                expected.symbol, symbol.address
            ));
            continue;
        };
        if symbol.section_index != Some(site.section_index) {
            issues.push(format!(
                "frontier symbol and decoded return belong to different executable sections: {} symbol_section={:?} return_section={}",
                expected.symbol, symbol.section_index, site.section_index
            ));
        }
        if site.instruction != expected.instruction
            || site.word != format!("0x{:08x}", expected.word)
        {
            issues.push(format!(
                "frontier symbol addresses the wrong exception return: {} instruction={} word={}",
                expected.symbol, site.instruction, site.word
            ));
        }
        site.frontier_symbol = Some(expected.symbol.to_string());
        site.frontier_symbol_kind = Some(symbol_kind_name(symbol.kind).to_string());
        site.frontier_symbol_size = Some(symbol.size);
    }

    let actual_addresses: BTreeSet<_> = sites_by_address.keys().copied().collect();
    if actual_addresses != expected_addresses {
        issues.push(format!(
            "decoded exception-return addresses differ from the exact stable frontier set: decoded={actual_addresses:?} expected={expected_addresses:?}"
        ));
    }
    issues.sort();
    issues.dedup();
    Ok(InspectionV1 {
        scan_complete,
        executable_segment_count: executable_segments.len(),
        executable_section_count: executable_sections.len(),
        sites: sites_by_address.into_values().collect(),
        issues,
    })
}

fn artifact_path(profile: &str) -> PathBuf {
    out_paths::resolve_out_dir()
        .join(ARTIFACT_DIRECTORY_V1)
        .join(format!("aarch64-exception-return-inventory-{profile}.json"))
}

fn make_report(
    elf_path: &Path,
    profile: &str,
    verification_origin: VerificationOriginV1,
    elf_sha256: String,
    scan_complete: bool,
    executable_segment_count: usize,
    executable_section_count: usize,
    sites: Vec<ExceptionReturnSiteV1>,
    mut issues: Vec<String>,
) -> ExceptionReturnInventoryV1 {
    issues.sort();
    issues.dedup();
    let valid = scan_complete && issues.is_empty();
    ExceptionReturnInventoryV1 {
        schema: INVENTORY_SCHEMA_V1,
        role: "local_static_build_verification",
        status: if valid { "done" } else { "awaiting_review" },
        blocking_reason: if valid {
            "not_applicable"
        } else {
            "aarch64_exception_return_inventory_invalid"
        },
        target_arch: "aarch64",
        profile: profile.to_string(),
        verification_origin: verification_origin.as_str().to_string(),
        elf_path: elf_path.display().to_string(),
        elf_sha256,
        scan_complete,
        complete: valid,
        valid,
        executable_segment_count,
        executable_section_count,
        expected_site_count: EXPECTED_RETURN_FRONTIERS_V1.len(),
        sites,
        issues,
        acceptance_eligible: false,
        release_proof: false,
        runtime_execution_proof: false,
    }
}

fn write_report(report: &ExceptionReturnInventoryV1, artifact: &Path) -> Result<()> {
    fs::create_dir_all(
        artifact
            .parent()
            .expect("exception-return inventory artifact parent"),
    )
    .context("create exception-return inventory artifact directory")?;
    let mut encoded = serde_json::to_vec_pretty(report)
        .context("serialize AArch64 exception-return inventory")?;
    encoded.push(b'\n');
    fs::write(artifact, encoded)
        .with_context(|| format!("write exception-return inventory: {}", artifact.display()))
}

fn host_sha256_hex(bytes: &[u8]) -> Result<String> {
    let mut digest = HostSha256::new("AARCH64_EXCEPTION_RETURN_INVENTORY")?;
    digest.update(bytes)?;
    Ok(hex::encode(digest.finalize()?))
}

/// The final Kernel ELF exactly as this inventory read and hashed it. The
/// other final-ELF checks of the same build step inspect these bytes instead
/// of reading and hashing the same gigabyte file again.
pub(super) struct VerifiedKernelElfV1 {
    path: PathBuf,
    bytes: Vec<u8>,
    sha256: String,
}

impl VerifiedKernelElfV1 {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn sha256(&self) -> &str {
        &self.sha256
    }
}

pub(super) fn verify_built_aarch64_kernel_exception_returns(
    elf_path: &Path,
    profile: &str,
    verification_origin: VerificationOriginV1,
) -> Result<VerifiedKernelElfV1> {
    let artifact = artifact_path(profile);
    let bytes = match fs::read(elf_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            let report = make_report(
                elf_path,
                profile,
                verification_origin,
                "unavailable".to_string(),
                false,
                0,
                0,
                Vec::new(),
                vec![format!(
                    "read final AArch64 kernel ELF failed: {}: {error}",
                    elf_path.display()
                )],
            );
            write_report(&report, &artifact)?;
            bail!(
                "final AArch64 kernel exception-return inventory is invalid; artifact={}",
                artifact.display()
            );
        }
    };
    let elf_sha256 = match host_sha256_hex(&bytes) {
        Ok(elf_sha256) => elf_sha256,
        Err(error) => {
            let report = make_report(
                elf_path,
                profile,
                verification_origin,
                "unavailable".to_string(),
                false,
                0,
                0,
                Vec::new(),
                vec![format!(
                    "hash final AArch64 kernel ELF failed: {}: {error:#}",
                    elf_path.display()
                )],
            );
            write_report(&report, &artifact)?;
            bail!(
                "final AArch64 kernel exception-return inventory is invalid; artifact={}",
                artifact.display()
            );
        }
    };
    let inspected = inspect_aarch64_elf(&bytes);
    let (scan_complete, executable_segment_count, executable_section_count, sites, issues) =
        match inspected {
            Ok(inspection) => (
                inspection.scan_complete,
                inspection.executable_segment_count,
                inspection.executable_section_count,
                inspection.sites,
                inspection.issues,
            ),
            Err(error) => (false, 0, 0, Vec::new(), vec![format!("{error:#}")]),
        };
    let report = make_report(
        elf_path,
        profile,
        verification_origin,
        elf_sha256,
        scan_complete,
        executable_segment_count,
        executable_section_count,
        sites,
        issues,
    );
    write_report(&report, &artifact)?;
    if !report.valid {
        bail!(
            "final AArch64 kernel exception-return inventory is invalid; artifact={}",
            artifact.display()
        );
    }
    println!(
        "✅ AArch64 exception-return inventory: sites={} elf_sha256={} artifact={}",
        report.sites.len(),
        report.elf_sha256,
        artifact.display()
    );
    Ok(VerifiedKernelElfV1 {
        path: elf_path.to_owned(),
        bytes,
        sha256: report.elf_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn synthetic_aarch64_elf(segments: &[(u64, u64, u64, u64, u64)], file_size: usize) -> Vec<u8> {
        let mut bytes = vec![0_u8; file_size];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = object::elf::ELFCLASS64;
        bytes[5] = object::elf::ELFDATA2LSB;
        bytes[6] = object::elf::EV_CURRENT as u8;
        put_u16(&mut bytes, 16, object::elf::ET_EXEC);
        put_u16(&mut bytes, 18, object::elf::EM_AARCH64);
        put_u32(&mut bytes, 20, u32::from(object::elf::EV_CURRENT));
        put_u64(
            &mut bytes,
            24,
            segments.first().map_or(0, |segment| segment.1),
        );
        put_u64(&mut bytes, 32, ELF64_HEADER_SIZE_V1 as u64);
        put_u16(&mut bytes, 52, ELF64_HEADER_SIZE_V1 as u16);
        put_u16(&mut bytes, 54, ELF64_PROGRAM_HEADER_SIZE_V1 as u16);
        put_u16(&mut bytes, 56, segments.len() as u16);
        put_u16(&mut bytes, 58, 64);
        for (index, (file_offset, virtual_address, file_size, memory_size, alignment)) in
            segments.iter().copied().enumerate()
        {
            let header = ELF64_HEADER_SIZE_V1 + index * ELF64_PROGRAM_HEADER_SIZE_V1;
            put_u32(&mut bytes, header, ELF_PT_LOAD_V1);
            put_u32(
                &mut bytes,
                header + 4,
                object::elf::PF_R | object::elf::PF_X,
            );
            put_u64(&mut bytes, header + 8, file_offset);
            put_u64(&mut bytes, header + 16, virtual_address);
            put_u64(&mut bytes, header + 24, virtual_address);
            put_u64(&mut bytes, header + 32, file_size);
            put_u64(&mut bytes, header + 40, memory_size);
            put_u64(&mut bytes, header + 48, alignment);
        }
        bytes
    }

    fn add_single_section_table(
        bytes: &mut Vec<u8>,
        section_name: &str,
        section_flags: u64,
        section_size: u64,
    ) {
        const SECTION_TABLE_OFFSET: usize = 0x300;
        const STRING_TABLE_OFFSET: usize = 0x3c0;
        let names = format!("\0{section_name}\0.shstrtab\0");
        bytes.resize(STRING_TABLE_OFFSET + names.len(), 0);
        put_u64(bytes, 40, SECTION_TABLE_OFFSET as u64);
        put_u16(bytes, 58, 64);
        put_u16(bytes, 60, 3);
        put_u16(bytes, 62, 2);

        let section = SECTION_TABLE_OFFSET + 64;
        put_u32(bytes, section, 1);
        put_u32(bytes, section + 4, object::elf::SHT_PROGBITS);
        put_u64(bytes, section + 8, section_flags);
        put_u64(bytes, section + 16, 0x0040_0000);
        put_u64(bytes, section + 24, 0x200);
        put_u64(bytes, section + 32, section_size);
        put_u64(bytes, section + 48, 4);

        let string_table = SECTION_TABLE_OFFSET + 128;
        put_u32(bytes, string_table, (section_name.len() + 2) as u32);
        put_u32(bytes, string_table + 4, object::elf::SHT_STRTAB);
        put_u64(bytes, string_table + 24, STRING_TABLE_OFFSET as u64);
        put_u64(bytes, string_table + 32, names.len() as u64);
        put_u64(bytes, string_table + 48, 1);
        bytes[STRING_TABLE_OFFSET..STRING_TABLE_OFFSET + names.len()]
            .copy_from_slice(names.as_bytes());
    }

    #[allow(clippy::too_many_arguments)]
    fn put_section_header(
        bytes: &mut [u8],
        table_offset: usize,
        index: usize,
        name: u32,
        section_type: u32,
        flags: u64,
        address: u64,
        file_offset: u64,
        size: u64,
        link: u32,
        info: u32,
        alignment: u64,
        entry_size: u64,
    ) {
        let section = table_offset + index * 64;
        put_u32(bytes, section, name);
        put_u32(bytes, section + 4, section_type);
        put_u64(bytes, section + 8, flags);
        put_u64(bytes, section + 16, address);
        put_u64(bytes, section + 24, file_offset);
        put_u64(bytes, section + 32, size);
        put_u32(bytes, section + 40, link);
        put_u32(bytes, section + 44, info);
        put_u64(bytes, section + 48, alignment);
        put_u64(bytes, section + 56, entry_size);
    }

    fn put_symbol(
        bytes: &mut [u8],
        table_offset: usize,
        index: usize,
        name: u32,
        section_index: u16,
        address: u64,
        size: u64,
    ) {
        let symbol = table_offset + index * 24;
        put_u32(bytes, symbol, name);
        bytes[symbol + 4] = (object::elf::STB_GLOBAL << 4) | object::elf::STT_FUNC;
        bytes[symbol + 5] = object::elf::STV_DEFAULT;
        put_u16(bytes, symbol + 6, section_index);
        put_u64(bytes, symbol + 8, address);
        put_u64(bytes, symbol + 16, size);
    }

    const SYMTAB_OFFSET: usize = 0x500;
    const DYNSYM_OFFSET: usize = 0x700;

    fn add_frontier_symbol_tables(
        bytes: &mut Vec<u8>,
        duplicate_symtab_first: bool,
        conflict_dynsym_first: bool,
    ) {
        const SECTION_TABLE_OFFSET: usize = 0x300;
        const STRTAB_OFFSET: usize = 0x600;
        const DYNSTR_OFFSET: usize = 0x800;
        const SHSTRTAB_OFFSET: usize = 0x900;
        const SHSTRTAB: &[u8] = b"\0.text\0.symtab\0.strtab\0.dynsym\0.dynstr\0.shstrtab\0";

        let mut symbol_names = vec![0_u8];
        let mut symbol_name_offsets = Vec::new();
        for frontier in EXPECTED_RETURN_FRONTIERS_V1 {
            symbol_name_offsets.push(symbol_names.len() as u32);
            symbol_names.extend_from_slice(frontier.symbol.as_bytes());
            symbol_names.push(0);
        }
        bytes.resize(SHSTRTAB_OFFSET + SHSTRTAB.len(), 0);
        put_u64(bytes, 40, SECTION_TABLE_OFFSET as u64);
        put_u16(bytes, 58, 64);
        put_u16(bytes, 60, 7);
        put_u16(bytes, 62, 6);
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            1,
            1,
            object::elf::SHT_PROGBITS,
            u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR),
            0x0040_0000,
            0x200,
            16,
            0,
            0,
            4,
            0,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            2,
            7,
            object::elf::SHT_SYMTAB,
            0,
            0,
            SYMTAB_OFFSET as u64,
            if duplicate_symtab_first {
                6 * 24
            } else {
                5 * 24
            },
            3,
            1,
            8,
            24,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            3,
            15,
            object::elf::SHT_STRTAB,
            0,
            0,
            STRTAB_OFFSET as u64,
            symbol_names.len() as u64,
            0,
            0,
            1,
            0,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            4,
            23,
            object::elf::SHT_DYNSYM,
            0,
            0,
            DYNSYM_OFFSET as u64,
            5 * 24,
            5,
            1,
            8,
            24,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            5,
            31,
            object::elf::SHT_STRTAB,
            0,
            0,
            DYNSTR_OFFSET as u64,
            symbol_names.len() as u64,
            0,
            0,
            1,
            0,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            6,
            39,
            object::elf::SHT_STRTAB,
            0,
            0,
            SHSTRTAB_OFFSET as u64,
            SHSTRTAB.len() as u64,
            0,
            0,
            1,
            0,
        );
        bytes[STRTAB_OFFSET..STRTAB_OFFSET + symbol_names.len()].copy_from_slice(&symbol_names);
        bytes[DYNSTR_OFFSET..DYNSTR_OFFSET + symbol_names.len()].copy_from_slice(&symbol_names);
        bytes[SHSTRTAB_OFFSET..SHSTRTAB_OFFSET + SHSTRTAB.len()].copy_from_slice(SHSTRTAB);
        for (index, name_offset) in symbol_name_offsets.into_iter().enumerate() {
            let address = 0x0040_0000 + index as u64 * 4;
            put_symbol(bytes, SYMTAB_OFFSET, index + 1, name_offset, 1, address, 4);
            put_symbol(
                bytes,
                DYNSYM_OFFSET,
                index + 1,
                name_offset,
                1,
                if conflict_dynsym_first && index == 0 {
                    address + 0x40
                } else {
                    address
                },
                4,
            );
            if duplicate_symtab_first && index == 0 {
                put_symbol(bytes, SYMTAB_OFFSET, 5, name_offset, 1, address, 4);
            }
        }
    }

    struct SyntheticSymbolV1 {
        name: Vec<u8>,
        section_index: u16,
        name_offset_override: Option<u32>,
    }

    fn add_single_synthetic_symbol_table(bytes: &mut Vec<u8>, symbols: &[SyntheticSymbolV1]) {
        const SECTION_TABLE_OFFSET: usize = 0x300;
        const STRTAB_OFFSET: usize = 0x700;
        const SHSTRTAB_OFFSET: usize = 0x800;
        const SHSTRTAB: &[u8] = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";

        let mut names = vec![0_u8];
        let mut name_offsets = Vec::new();
        for symbol in symbols {
            name_offsets.push(symbol.name_offset_override.unwrap_or(names.len() as u32));
            names.extend_from_slice(&symbol.name);
            names.push(0);
        }
        bytes.resize(SHSTRTAB_OFFSET + SHSTRTAB.len(), 0);
        put_u64(bytes, 40, SECTION_TABLE_OFFSET as u64);
        put_u16(bytes, 58, 64);
        put_u16(bytes, 60, 5);
        put_u16(bytes, 62, 4);
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            1,
            1,
            object::elf::SHT_PROGBITS,
            u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR),
            0x0040_0000,
            0x200,
            4,
            0,
            0,
            4,
            0,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            2,
            7,
            object::elf::SHT_SYMTAB,
            0,
            0,
            SYMTAB_OFFSET as u64,
            ((symbols.len() + 1) * 24) as u64,
            3,
            1,
            8,
            24,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            3,
            15,
            object::elf::SHT_STRTAB,
            0,
            0,
            STRTAB_OFFSET as u64,
            names.len() as u64,
            0,
            0,
            1,
            0,
        );
        put_section_header(
            bytes,
            SECTION_TABLE_OFFSET,
            4,
            23,
            object::elf::SHT_STRTAB,
            0,
            0,
            SHSTRTAB_OFFSET as u64,
            SHSTRTAB.len() as u64,
            0,
            0,
            1,
            0,
        );
        bytes[STRTAB_OFFSET..STRTAB_OFFSET + names.len()].copy_from_slice(&names);
        bytes[SHSTRTAB_OFFSET..SHSTRTAB_OFFSET + SHSTRTAB.len()].copy_from_slice(SHSTRTAB);
        for (index, (symbol, name_offset)) in symbols.iter().zip(name_offsets).enumerate() {
            put_symbol(
                bytes,
                SYMTAB_OFFSET,
                index + 1,
                name_offset,
                symbol.section_index,
                0,
                4,
            );
        }
    }

    #[test]
    fn exception_return_word_decoder_is_exact() {
        assert_eq!(exception_return_instruction(ERET_WORD_V1), Some("eret"));
        assert_eq!(exception_return_instruction(ERETAA_WORD_V1), Some("eretaa"));
        assert_eq!(exception_return_instruction(ERETAB_WORD_V1), Some("eretab"));
        assert_eq!(exception_return_instruction(0xd503_201f), None);
    }

    #[test]
    fn expected_frontier_contract_is_unique_and_nonaccepting() {
        let names: BTreeSet<_> = EXPECTED_RETURN_FRONTIERS_V1
            .iter()
            .map(|frontier| frontier.symbol)
            .collect();
        assert_eq!(names.len(), EXPECTED_RETURN_FRONTIERS_V1.len());
        assert!(
            EXPECTED_RETURN_FRONTIERS_V1
                .iter()
                .all(|frontier| frontier.word == ERET_WORD_V1)
        );
    }

    fn frontier_elf(duplicate: bool, conflict: bool) -> Vec<u8> {
        let mut elf = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 16, 16, 4)], 0xa00);
        for (index, frontier) in EXPECTED_RETURN_FRONTIERS_V1.iter().enumerate() {
            elf[0x200 + index * 4..0x204 + index * 4].copy_from_slice(&frontier.word.to_le_bytes());
        }
        add_frontier_symbol_tables(&mut elf, duplicate, conflict);
        elf
    }

    #[test]
    fn each_frontier_must_be_a_function_of_one_instruction() {
        for (kind, size) in [(object::elf::STT_OBJECT, 4), (object::elf::STT_FUNC, 8)] {
            let mut elf = frontier_elf(false, false);
            // Change both mirrors to keep the symbol unambiguous.
            for base in [SYMTAB_OFFSET, DYNSYM_OFFSET] {
                let symbol = base + 24;
                elf[symbol + 4] = (object::elf::STB_GLOBAL << 4) | kind;
                put_u64(&mut elf, symbol + 16, size);
            }
            let inspected = inspect_aarch64_elf(&elf).expect("inspect malformed frontier");
            assert!(inspected.issues.iter().any(|issue| {
                issue.contains("wrong definition/binding/type/size/section")
                    && issue.contains(EXPECTED_RETURN_FRONTIERS_V1[0].symbol)
            }));
        }
    }

    #[test]
    fn exact_cross_table_frontier_mirrors_dedupe() {
        let elf = frontier_elf(false, false);

        let inspected = inspect_aarch64_elf(&elf).expect("inspect exact dual-table ELF");
        assert!(inspected.scan_complete);
        assert!(inspected.issues.is_empty(), "{:?}", inspected.issues);
        assert_eq!(inspected.sites.len(), EXPECTED_RETURN_FRONTIERS_V1.len());
        assert!(
            inspected
                .sites
                .iter()
                .all(|site| site.frontier_symbol.is_some())
        );
        let report = make_report(
            Path::new("kernel.elf"),
            "debug",
            VerificationOriginV1::FreshBuild,
            host_sha256_hex(&elf).expect("fixture digest"),
            inspected.scan_complete,
            inspected.executable_segment_count,
            inspected.executable_section_count,
            inspected.sites,
            inspected.issues,
        );
        assert!(report.valid && report.complete);
        assert!(!report.acceptance_eligible);
        assert!(!report.release_proof);
        assert!(!report.runtime_execution_proof);
    }

    #[test]
    fn same_table_exact_duplicate_is_rejected() {
        let elf = frontier_elf(true, false);

        let inspected = inspect_aarch64_elf(&elf).expect("inspect same-table duplicate ELF");
        assert!(!inspected.scan_complete);
        assert!(inspected.issues.iter().any(|issue| {
            issue.contains("same-table exact duplicate")
                && issue.contains("table=symtab")
                && issue.contains("count=2")
                && issue.contains("indices={1, 5}")
        }));
    }

    #[test]
    fn cross_table_conflicting_frontier_remains_nonunique() {
        let elf = frontier_elf(false, true);

        let inspected = inspect_aarch64_elf(&elf).expect("inspect cross-table conflict ELF");
        assert!(inspected.scan_complete);
        assert!(inspected.issues.iter().any(|issue| {
            issue.contains("stable exception-return frontier symbol is not unique")
                && issue.contains("__kagiroi_el0_eret_boot_v1")
                && issue.contains("count=2")
        }));
    }

    #[test]
    fn reserved_prefix_rejects_abs_common_undefined_non_utf8_and_bad_st_name() {
        let mut elf = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 4, 4, 4)], 0x900);
        elf[0x200..0x204].copy_from_slice(&0xd503_201f_u32.to_le_bytes());
        let mut non_utf8 = RESERVED_RETURN_FRONTIER_PREFIX_V1.to_vec();
        non_utf8.push(0xff);
        add_single_synthetic_symbol_table(
            &mut elf,
            &[
                SyntheticSymbolV1 {
                    name: b"__kagiroi_el0_eret_unknown_abs".to_vec(),
                    section_index: object::elf::SHN_ABS,
                    name_offset_override: None,
                },
                SyntheticSymbolV1 {
                    name: b"__kagiroi_el0_eret_unknown_common".to_vec(),
                    section_index: object::elf::SHN_COMMON,
                    name_offset_override: None,
                },
                SyntheticSymbolV1 {
                    name: b"__kagiroi_el0_eret_unknown_undefined".to_vec(),
                    section_index: object::elf::SHN_UNDEF,
                    name_offset_override: None,
                },
                SyntheticSymbolV1 {
                    name: non_utf8,
                    section_index: object::elf::SHN_ABS,
                    name_offset_override: None,
                },
                SyntheticSymbolV1 {
                    name: b"ignored".to_vec(),
                    section_index: object::elf::SHN_ABS,
                    name_offset_override: Some(u32::MAX),
                },
            ],
        );

        let inspected = inspect_aarch64_elf(&elf).expect("inspect invalid symbol-name ELF");
        assert!(!inspected.scan_complete);
        assert_eq!(
            inspected
                .issues
                .iter()
                .filter(
                    |issue| issue.starts_with("unknown reserved exception-return frontier symbol")
                )
                .count(),
            4
        );
        assert!(
            inspected
                .issues
                .iter()
                .any(|issue| issue.contains("symbol name is non-UTF8"))
        );
        assert!(inspected.issues.iter().any(|issue| {
            issue.contains("symbol name is malformed or st_name is out of range")
        }));
    }

    #[test]
    fn executable_flag_and_typed_nonacceptance_are_fail_closed() {
        assert!(executable_elf_section(SectionFlags::Elf {
            sh_flags: u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR),
        }));
        assert!(!executable_elf_section(SectionFlags::Elf { sh_flags: 0 }));
        assert!(!executable_elf_section(SectionFlags::Elf {
            sh_flags: u64::from(object::elf::SHF_EXECINSTR),
        }));
        assert!(nonallocated_elf_executable_section(SectionFlags::Elf {
            sh_flags: u64::from(object::elf::SHF_EXECINSTR),
        }));
        let report = make_report(
            Path::new("kernel.elf"),
            "debug",
            VerificationOriginV1::CacheHit,
            "unavailable".to_string(),
            false,
            0,
            0,
            Vec::new(),
            vec!["synthetic invalid inventory".to_string()],
        );
        assert_eq!(report.verification_origin, "cache_hit");
        assert!(!report.scan_complete);
        assert!(!report.complete);
        assert!(!report.valid);
        assert!(!report.acceptance_eligible);
        assert!(!report.release_proof);
        assert!(!report.runtime_execution_proof);
    }

    #[test]
    fn pf_x_section_gap_rogue_eret_is_scanned_and_rejected() {
        let mut elf = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 8, 8, 4)], 0x400);
        elf[0x200..0x204].copy_from_slice(&0xd503_201f_u32.to_le_bytes());
        elf[0x204..0x208].copy_from_slice(&ERET_WORD_V1.to_le_bytes());
        add_single_section_table(
            &mut elf,
            ".text",
            u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR),
            4,
        );

        let inspected = inspect_aarch64_elf(&elf).expect("inspect synthetic ELF");
        assert!(inspected.scan_complete);
        assert_eq!(inspected.executable_segment_count, 1);
        assert_eq!(inspected.executable_section_count, 1);
        assert_eq!(inspected.sites.len(), 1);
        assert_eq!(inspected.sites[0].address, "0x0000000000400004");
        assert_eq!(inspected.sites[0].instruction, "eret");
        assert!(
            inspected.sites[0]
                .section
                .starts_with("<pf_x_unsectioned_phdr_")
        );
        assert!(inspected.issues.iter().any(|issue| {
            issue.starts_with(
                "decoded exception-return addresses differ from the exact stable frontier set",
            )
        }));
    }

    #[test]
    fn pf_x_non_shf_execinstr_bytes_are_scanned_and_rejected() {
        let mut elf = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 4, 4, 4)], 0x400);
        elf[0x200..0x204].copy_from_slice(&ERETAA_WORD_V1.to_le_bytes());
        add_single_section_table(&mut elf, ".data", u64::from(object::elf::SHF_ALLOC), 4);

        let inspected = inspect_aarch64_elf(&elf).expect("inspect synthetic ELF");
        assert!(inspected.scan_complete);
        assert_eq!(inspected.executable_segment_count, 1);
        assert_eq!(inspected.executable_section_count, 0);
        assert_eq!(inspected.sites.len(), 1);
        assert_eq!(inspected.sites[0].instruction, "eretaa");
        assert!(
            inspected.sites[0]
                .section
                .starts_with("<pf_x_unsectioned_phdr_")
        );
    }

    #[test]
    fn sectionless_pf_x_rogue_eretab_is_scanned_and_rejected() {
        let mut elf = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 4, 4, 4)], 0x300);
        elf[0x200..0x204].copy_from_slice(&ERETAB_WORD_V1.to_le_bytes());

        let inspected = inspect_aarch64_elf(&elf).expect("inspect sectionless synthetic ELF");
        assert!(inspected.scan_complete);
        assert_eq!(inspected.executable_segment_count, 1);
        assert_eq!(inspected.executable_section_count, 0);
        assert_eq!(inspected.sites.len(), 1);
        assert_eq!(inspected.sites[0].instruction, "eretab");
        assert!(
            inspected.sites[0]
                .section
                .starts_with("<pf_x_unsectioned_phdr_")
        );
        assert!(inspected.issues.iter().any(|issue| {
            issue == "final AArch64 kernel ELF has no allocated executable sections for frontier-symbol bijection"
        }));
    }

    #[test]
    fn only_canonical_aarch64_executables_have_inspectable_load_segments() {
        let valid = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 8, 8, 4)], 0x300);
        assert_eq!(parse_executable_load_segments(&valid).unwrap().len(), 1);
        for (offset, replacement) in [
            (4, object::elf::ELFCLASS32),
            (5, object::elf::ELFDATA2MSB),
            (16, object::elf::ET_DYN as u8),
            (18, object::elf::EM_X86_64 as u8),
            (54, 48), // e_phentsize
            (56, 0),  // e_phnum
            (56, 20), // table ends outside the file
            (64, object::elf::PT_NULL as u8),
            (68, object::elf::PF_R as u8),
            (96, 0),  // empty p_filesz
            (104, 4), // p_memsz smaller than p_filesz
        ] {
            let mut elf = valid.clone();
            elf[offset] = replacement;
            assert!(
                parse_executable_load_segments(&elf).is_err(),
                "accepted offset {offset} set to {replacement}"
            );
        }
    }

    #[test]
    fn malformed_executable_segments_fail_closed_before_scan() {
        let file_overlap = synthetic_aarch64_elf(
            &[(0x200, 0x0040_0000, 8, 8, 4), (0x204, 0x0040_0008, 8, 8, 4)],
            0x300,
        );
        assert!(
            parse_executable_load_segments(&file_overlap)
                .expect_err("overlapping executable file ranges must fail")
                .to_string()
                .contains("file-backed executable PT_LOAD ranges overlap")
        );

        let out_of_file = synthetic_aarch64_elf(&[(0x400, 0x0040_0000, 4, 4, 4)], 0x300);
        assert!(
            parse_executable_load_segments(&out_of_file)
                .expect_err("out-of-file executable range must fail")
                .to_string()
                .contains("outside the ELF")
        );

        let misaligned = synthetic_aarch64_elf(&[(0x200, 0x0040_0000, 6, 6, 4)], 0x300);
        assert!(
            parse_executable_load_segments(&misaligned)
                .expect_err("misaligned executable range must fail")
                .to_string()
                .contains("complete aligned AArch64 instruction stream")
        );

        let overlap = synthetic_aarch64_elf(
            &[(0x200, 0x0040_0000, 8, 8, 4), (0x208, 0x0040_0004, 8, 8, 4)],
            0x300,
        );
        assert!(
            parse_executable_load_segments(&overlap)
                .expect_err("overlapping executable memory ranges must fail")
                .to_string()
                .contains("memory ranges overlap")
        );
    }
}
