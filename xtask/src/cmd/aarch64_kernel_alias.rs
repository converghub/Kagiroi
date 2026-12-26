//! Host artifact check for the Kernel's linker-bounded executable identity.
//! This is an ELF diagnostic, not actual PTE/DMA or guest acceptance proof.
use super::aarch64_exception_return_inventory::VerifiedKernelElfV1;
use anyhow::{Context, Result, bail};
use object::read::elf::{ElfFile64, ProgramHeader};
use object::{
    Architecture, Endianness, Object, ObjectKind, ObjectSection, ObjectSymbol, SectionFlags,
};
use serde::Serialize;
#[cfg(test)]
use sha2::{Digest, Sha256};

#[derive(Debug, Serialize)]
struct ExecSection {
    name: String,
    vma: u64,
    lma: u64,
    byte_len: u64,
}

#[derive(Debug)]
struct LoadSegment {
    vma: u64,
    physical: u64,
    file_offset: u64,
    file_len: u64,
    memory_len: u64,
    flags: u32,
}

fn actual_file_slice(bytes: &[u8], offset: u64, len: u64) -> Result<&[u8]> {
    let end = offset
        .checked_add(len)
        .context("AARCH64_KERNEL_EXEC_FILE_RANGE_OVERFLOW")?;
    bytes
        .get(usize::try_from(offset)?..usize::try_from(end)?)
        .context("AARCH64_KERNEL_EXEC_FILE_RANGE_OUTSIDE_BYTES")
}

fn validate_load_segments(bytes: &[u8], segments: &[LoadSegment]) -> Result<()> {
    for (index, segment) in segments.iter().enumerate() {
        actual_file_slice(bytes, segment.file_offset, segment.file_len)?;
        let virtual_end = segment
            .vma
            .checked_add(segment.memory_len)
            .context("AARCH64_KERNEL_EXEC_SEGMENT_OVERFLOW")?;
        let physical_end = segment
            .physical
            .checked_add(segment.memory_len)
            .context("AARCH64_KERNEL_EXEC_SEGMENT_OVERFLOW")?;
        if segment.file_len > segment.memory_len || segment.memory_len == 0 {
            bail!("AARCH64_KERNEL_EXEC_LOAD_LAYOUT_INVALID");
        }
        for other in &segments[..index] {
            let other_physical_end = other
                .physical
                .checked_add(other.memory_len)
                .context("AARCH64_KERNEL_EXEC_SEGMENT_OVERFLOW")?;
            let other_virtual_end = other
                .vma
                .checked_add(other.memory_len)
                .context("AARCH64_KERNEL_EXEC_SEGMENT_OVERFLOW")?;
            if (segment.physical < other_physical_end && other.physical < physical_end)
                || (segment.vma < other_virtual_end && other.vma < virtual_end)
            {
                bail!("AARCH64_KERNEL_EXEC_LOAD_SEGMENT_OVERLAP");
            }
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct Observation {
    schema: &'static str,
    role: &'static str,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
    elf_sha256: String,
    executable_start: u64,
    executable_end: u64,
    sections: Vec<ExecSection>,
}

fn validate_sections(start: u64, end: u64, sections: &[ExecSection]) -> Result<()> {
    if start < 0x4000_0000
        || start >= end
        || end > 0x8000_0000
        || start % 4 != 0
        || end % 4 != 0
        || sections.is_empty()
    {
        bail!("AARCH64_KERNEL_EXEC_EXTENT_INVALID");
    }
    for section in sections {
        let section_end = section
            .vma
            .checked_add(section.byte_len)
            .context("AARCH64_KERNEL_EXEC_SECTION_OVERFLOW")?;
        if section.byte_len == 0
            || section.vma != section.lma
            || section.vma < start
            || section_end > end
        {
            bail!(
                "AARCH64_KERNEL_EXEC_SECTION_OUTSIDE_EXTENT: {}",
                section.name
            );
        }
    }
    Ok(())
}

#[cfg(test)]
fn inspect(bytes: &[u8]) -> Result<Observation> {
    inspect_hashed(bytes, format!("{:x}", Sha256::digest(bytes)))
}

/// `elf_sha256` is the lowercase hexadecimal SHA-256 of `bytes`.
fn inspect_hashed(bytes: &[u8], elf_sha256: String) -> Result<Observation> {
    let object = object::File::parse(bytes)?;
    if object.architecture() != Architecture::Aarch64
        || object.kind() != ObjectKind::Executable
        || object.endianness() != Endianness::Little
        || !object.is_64()
    {
        bail!("AARCH64_KERNEL_EXEC_ELF_CONTRACT_INVALID");
    }
    let mut start = None;
    let mut end = None;
    for symbol in object.symbols().filter(|symbol| !symbol.is_undefined()) {
        let slot = match symbol.name()? {
            "__kernel_exec_start" => &mut start,
            "__kernel_exec_end" => &mut end,
            _ => continue,
        };
        match symbol.section() {
            object::SymbolSection::Absolute => {}
            object::SymbolSection::Section(index) => {
                let section = object
                    .section_by_index(index)
                    .context("AARCH64_KERNEL_EXEC_SYMBOL_SECTION_INVALID")?;
                let section_end = section
                    .address()
                    .checked_add(section.size())
                    .context("AARCH64_KERNEL_EXEC_SYMBOL_SECTION_OVERFLOW")?;
                if symbol.address() < section.address() || symbol.address() > section_end {
                    bail!("AARCH64_KERNEL_EXEC_SYMBOL_OUTSIDE_SECTION");
                }
            }
            _ => bail!("AARCH64_KERNEL_EXEC_SYMBOL_NOT_DEFINED"),
        }
        if slot.replace(symbol.address()).is_some() {
            bail!("AARCH64_KERNEL_EXEC_SYMBOL_DUPLICATE");
        }
    }
    let start = start.context("AARCH64_KERNEL_EXEC_START_MISSING")?;
    let end = end.context("AARCH64_KERNEL_EXEC_END_MISSING")?;
    let elf = ElfFile64::<Endianness>::parse(bytes)?;
    let endian = elf.endian();
    let load_segments: Vec<_> = elf
        .elf_program_headers()
        .iter()
        .filter(|segment| segment.p_type(endian) == object::elf::PT_LOAD)
        .map(|segment| LoadSegment {
            vma: segment.p_vaddr(endian).into(),
            physical: segment.p_paddr(endian).into(),
            file_offset: segment.p_offset(endian).into(),
            file_len: segment.p_filesz(endian).into(),
            memory_len: segment.p_memsz(endian).into(),
            flags: segment.p_flags(endian),
        })
        .collect();
    validate_load_segments(bytes, &load_segments)?;
    let mut sections = Vec::new();
    for section in object.sections() {
        let required = u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR);
        if !matches!(section.flags(), SectionFlags::Elf { sh_flags } if sh_flags & required == required)
        {
            continue;
        }
        let vma = section.address();
        let byte_len = section.size();
        let section_end = vma
            .checked_add(byte_len)
            .context("AARCH64_KERNEL_EXEC_SECTION_OVERFLOW")?;
        let (section_offset, section_file_len) = section
            .file_range()
            .context("AARCH64_KERNEL_EXEC_SECTION_NOT_FILE_BACKED")?;
        if section_file_len != byte_len {
            bail!("AARCH64_KERNEL_EXEC_SECTION_FILE_SIZE_INVALID");
        }
        let actual = actual_file_slice(bytes, section_offset, section_file_len)?;
        if actual != section.data()? {
            bail!("AARCH64_KERNEL_EXEC_SECTION_BYTES_MISMATCH");
        }
        let mut lma = None;
        for segment in &load_segments {
            let base = segment.vma;
            let size = segment.file_len;
            let Some(segment_end) = base.checked_add(size) else {
                bail!("AARCH64_KERNEL_EXEC_SEGMENT_OVERFLOW");
            };
            if vma < base || section_end > segment_end {
                continue;
            }
            let offset = segment.file_offset;
            let physical = segment.physical;
            let displacement = vma - base;
            if offset.checked_add(displacement) != Some(section_offset)
                || segment.flags & object::elf::PF_X == 0
            {
                bail!("AARCH64_KERNEL_EXEC_LOAD_BINDING_INVALID");
            }
            let actual = physical
                .checked_add(displacement)
                .context("AARCH64_KERNEL_EXEC_LMA_OVERFLOW")?;
            if lma.replace(actual).is_some() {
                bail!("AARCH64_KERNEL_EXEC_LOAD_BINDING_DUPLICATE");
            }
        }
        sections.push(ExecSection {
            name: section.name()?.to_owned(),
            vma,
            lma: lma.context("AARCH64_KERNEL_EXEC_LOAD_BINDING_MISSING")?,
            byte_len,
        });
    }
    validate_sections(start, end, &sections)?;
    Ok(Observation {
        schema: "kagiroi.aarch64.kernel_exec_extent_elf.v1",
        role: "diagnostic_fallback",
        acceptance_eligible: false,
        release_proof: false,
        direct_merge: false,
        elf_sha256,
        executable_start: start,
        executable_end: end,
        sections,
    })
}

/// Check the final Kernel ELF that the caller already read and hashed.
pub(super) fn verify_built(elf: &VerifiedKernelElfV1, profile: &str) -> Result<()> {
    let observation = inspect_hashed(elf.bytes(), elf.sha256().to_owned())?;
    let directory = crate::paths::log_paths::resolve_log_dir().join("kernel-exec-extent");
    std::fs::create_dir_all(&directory)?;
    let artifact = directory.join(format!("{profile}-{}.json", observation.elf_sha256));
    let payload = serde_json::to_vec_pretty(&observation)?;
    if artifact.exists() {
        if std::fs::read(&artifact)? != payload {
            bail!("AARCH64_KERNEL_EXEC_OBSERVATION_COLLISION");
        }
    } else {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&artifact)?
            .write_all(&payload)?;
    }
    println!(
        "AArch64 Kernel executable extent ELF diagnostic: {}",
        artifact.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn elf_with_exec_symbols() -> Vec<u8> {
        let (mut bytes, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        bytes.resize(0x500, 0);
        let put16 = |b: &mut [u8], o: usize, v: u16| b[o..o + 2].copy_from_slice(&v.to_le_bytes());
        let put32 = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let put64 = |b: &mut [u8], o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        let base = 0x4008_0000;
        put64(&mut bytes, 24, base);
        put64(&mut bytes, 0x40 + 16, base);
        put64(&mut bytes, 0x40 + 24, base);
        put64(&mut bytes, 0x200 + 64 + 16, base);
        put64(&mut bytes, 0x200 + 128 + 16, base + 0x10);
        put16(&mut bytes, 60, 6);
        let names = b"\0__kernel_exec_start\0__kernel_exec_end\0";
        bytes[0x460..0x460 + names.len()].copy_from_slice(names);
        let symtab = 0x200 + 4 * 64;
        put32(&mut bytes, symtab + 4, object::elf::SHT_SYMTAB);
        put64(&mut bytes, symtab + 24, 0x400);
        put64(&mut bytes, symtab + 32, 72);
        put32(&mut bytes, symtab + 40, 5);
        put32(&mut bytes, symtab + 44, 1);
        put64(&mut bytes, symtab + 48, 8);
        put64(&mut bytes, symtab + 56, 24);
        let strtab = 0x200 + 5 * 64;
        put32(&mut bytes, strtab + 4, object::elf::SHT_STRTAB);
        put64(&mut bytes, strtab + 24, 0x460);
        put64(&mut bytes, strtab + 32, names.len() as u64);
        put64(&mut bytes, strtab + 48, 1);
        put32(&mut bytes, 0x418, 1);
        bytes[0x418 + 4] = 0x10;
        put16(&mut bytes, 0x418 + 6, 1);
        put64(&mut bytes, 0x418 + 8, base);
        let end_name = names
            .windows(b"__kernel_exec_end".len())
            .position(|w| w == b"__kernel_exec_end")
            .unwrap();
        put32(&mut bytes, 0x430, end_name as u32);
        bytes[0x430 + 4] = 0x10;
        put16(&mut bytes, 0x430 + 6, object::elf::SHN_ABS);
        put64(&mut bytes, 0x430 + 8, base + 4);
        bytes
    }
    #[test]
    fn supplied_digest_yields_the_same_observation_as_hashing_here() {
        let elf = elf_with_exec_symbols();
        let hashed_here = inspect(&elf).unwrap();
        assert_eq!(
            hashed_here.elf_sha256,
            format!("{:x}", Sha256::digest(&elf))
        );
        let supplied = inspect_hashed(&elf, hashed_here.elf_sha256.clone()).unwrap();
        assert_eq!(
            serde_json::to_vec(&supplied).unwrap(),
            serde_json::to_vec(&hashed_here).unwrap()
        );
        // The other checks of the bytes still run with a supplied digest.
        assert!(inspect_hashed(b"host echo is not an ELF", "0".repeat(64)).is_err());
    }
    #[test]
    fn raw_elf_bad_symbol_ordinal_and_coordinated_eof_offsets_are_rejected() {
        let good = elf_with_exec_symbols();
        assert!(inspect(&good).is_ok());
        let mut bad = good.clone();
        bad[0x418 + 6..0x418 + 8].copy_from_slice(&7u16.to_le_bytes());
        assert!(inspect(&bad).is_err());
        let mut bad = good;
        bad[0x40 + 8..0x40 + 16].copy_from_slice(&0x800u64.to_le_bytes());
        bad[0x200 + 64 + 24..0x200 + 64 + 32].copy_from_slice(&0x800u64.to_le_bytes());
        assert!(inspect(&bad).is_err());
    }
    #[test]
    fn load_file_eof_and_partial_physical_or_bss_overlap_fail_closed() {
        let bytes = [0u8; 32];
        let segment = || LoadSegment {
            vma: 0x4008_0000,
            physical: 0x4008_0000,
            file_offset: 0,
            file_len: 16,
            memory_len: 32,
            flags: object::elf::PF_X,
        };
        assert!(validate_load_segments(&bytes, &[segment()]).is_ok());
        assert!(actual_file_slice(&bytes, 33, 8).is_err());
        assert!(
            validate_load_segments(
                &bytes,
                &[LoadSegment {
                    file_offset: 33,
                    ..segment()
                }]
            )
            .is_err()
        );
        for second in [
            LoadSegment {
                vma: 0x5000_0000,
                physical: 0x4008_0008,
                ..segment()
            },
            LoadSegment {
                vma: 0x5000_0000,
                physical: 0x4008_0018,
                file_len: 0,
                memory_len: 16,
                ..segment()
            },
        ] {
            assert!(validate_load_segments(&bytes, &[segment(), second]).is_err());
        }
    }
    #[test]
    fn actual_elf_parser_requires_linker_execution_symbols() {
        let (bytes, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        assert_eq!(
            inspect(&bytes).unwrap_err().to_string(),
            "AARCH64_KERNEL_EXEC_START_MISSING"
        );
        assert!(inspect(b"host echo is not an ELF").is_err());
    }
    #[test]
    fn executable_orphan_lma_mismatch_and_overflow_are_rejected() {
        let good = ExecSection {
            name: ".vectors".into(),
            vma: 0x401f_f800,
            lma: 0x401f_f800,
            byte_len: 0x1800,
        };
        assert!(validate_sections(0x4008_0000, 0x4020_1000, &[good]).is_ok());
        for (vma, lma, byte_len) in [
            (0x4040_0000, 0x4040_0000, 4),
            (0x4008_0000, 0x4028_0000, 4),
            (u64::MAX - 3, u64::MAX - 3, 8),
        ] {
            assert!(
                validate_sections(
                    0x4008_0000,
                    0x4020_1000,
                    &[ExecSection {
                        name: ".orphan".into(),
                        vma,
                        lma,
                        byte_len
                    }]
                )
                .is_err()
            );
        }
    }
}
