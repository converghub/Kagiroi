//! Reads, from the RAM of a stopped guest, how far the Orchestrator's main loop
//! got. The image is found inside the kernel that was loaded, so its symbols
//! belong to that run; the RAM owner supplies the bytes.
use anyhow::{Context, Result, ensure};
use object::read::elf::{ElfFile64, ProgramHeader};
use object::{
    Architecture, BinaryFormat, Endianness, Object, ObjectKind, ObjectSection, ObjectSymbol,
    SectionFlags, SymbolKind, elf,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const MAX_READ_BYTES: usize = 512 * 1024;
pub const MAX_READ_CALLS: usize = 512;
pub const MAX_TABLE_WORDS: usize = 512;
const RAM_BASE: u64 = 0x4000_0000;
const RAM_END: u64 = RAM_BASE + 2 * 1024 * 1024 * 1024;
const PAGE: u64 = 4096;
const MIRROR: &str = "KAGIROI_EXECUTION_ADDRESS_IDENTITIES_V1";
const LAYOUT: &str = "KAGIROI_EXECUTION_ADDRESS_IDENTITY_LAYOUT_V1";

#[derive(Clone, Debug)]
struct Load {
    va: u64,
    pa: u64,
    off: usize,
    files: usize,
    memory: u64,
    flags: u32,
}
fn loads(bytes: &[u8]) -> Result<Vec<Load>> {
    let f = object::File::parse(bytes)?;
    ensure!(
        f.format() == BinaryFormat::Elf
            && f.architecture() == Architecture::Aarch64
            && f.endianness() == Endianness::Little
            && f.is_64()
            && f.kind() == ObjectKind::Executable,
        "GUEST_READ_ELF_CONTRACT"
    );
    let f = ElfFile64::<Endianness>::parse(bytes)?;
    let e = f.endian();
    let mut out = Vec::new();
    for h in f.elf_program_headers() {
        if h.p_type(e) != elf::PT_LOAD {
            continue;
        }
        let l = Load {
            va: h.p_vaddr(e),
            pa: h.p_paddr(e),
            off: usize::try_from(h.p_offset(e))?,
            files: usize::try_from(h.p_filesz(e))?,
            memory: h.p_memsz(e),
            flags: h.p_flags(e),
        };
        ensure!(
            l.memory > 0
                && l.files as u64 <= l.memory
                && l.va.checked_add(l.memory).is_some()
                && l.off.checked_add(l.files).is_some_and(|n| n <= bytes.len()),
            "GUEST_READ_LOAD_RANGE"
        );
        ensure!(
            out.iter()
                .all(|o: &Load| l.va + l.memory <= o.va || o.va + o.memory <= l.va),
            "GUEST_READ_LOAD_OVERLAP"
        );
        out.push(l);
    }
    ensure!(!out.is_empty() && out.len() <= 16, "GUEST_READ_LOAD_COUNT");
    out.sort_by_key(|l| l.va);
    Ok(out)
}
fn u16at(b: &[u8], o: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        b.get(o..o + 2).context("GUEST_READ_U16")?.try_into()?,
    ))
}
fn u32at(b: &[u8], o: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        b.get(o..o + 4).context("GUEST_READ_U32")?.try_into()?,
    ))
}
fn u64at(b: &[u8], o: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(
        b.get(o..o + 8).context("GUEST_READ_U64")?.try_into()?,
    ))
}
#[derive(Clone, Debug)]
struct Symbol {
    va: u64,
    size: u64,
}
fn symbol(
    bytes: &[u8],
    name: &str,
    size: Option<u64>,
    align: u64,
    writable: bool,
) -> Result<Symbol> {
    let f = object::File::parse(bytes)?;
    let mut found = None;
    for sym in f.symbols().chain(f.dynamic_symbols()) {
        if sym.name().ok() != Some(name) {
            continue;
        }
        ensure!(
            found.is_none()
                && sym.is_definition()
                && sym.is_global()
                && sym.kind() == SymbolKind::Data
                && sym.address() % align == 0
                && sym.size() > 0
                && size.is_none_or(|n| n == sym.size()),
            "GUEST_READ_SYMBOL_TYPE_SIZE: {name}"
        );
        let end = sym
            .address()
            .checked_add(sym.size())
            .context("GUEST_READ_SYMBOL_OVERFLOW")?;
        let sec = f.section_by_index(sym.section_index().context("GUEST_READ_SYMBOL_SECTION")?)?;
        let SectionFlags::Elf { sh_flags } = sec.flags() else {
            anyhow::bail!("GUEST_READ_SECTION_TYPE")
        };
        ensure!(
            sh_flags & u64::from(elf::SHF_ALLOC) != 0
                && sec.align() >= align
                && (sh_flags & u64::from(elf::SHF_WRITE) != 0) == writable
                && sh_flags & u64::from(elf::SHF_EXECINSTR | elf::SHF_TLS) == 0
                && sym.address() >= sec.address()
                && end
                    <= sec
                        .address()
                        .checked_add(sec.size())
                        .context("GUEST_READ_SECTION_OVERFLOW")?,
            "GUEST_READ_SYMBOL_SECTION: {name}"
        );
        let covered = loads(bytes)?
            .into_iter()
            .filter(|l| {
                sym.address() >= l.va
                    && end <= l.va + l.memory
                    && l.flags
                        == if writable {
                            elf::PF_R | elf::PF_W
                        } else {
                            elf::PF_R
                        }
            })
            .count();
        ensure!(covered == 1, "GUEST_READ_SYMBOL_LOAD: {name}");
        found = Some(Symbol {
            va: sym.address(),
            size: sym.size(),
        });
    }
    found.with_context(|| format!("GUEST_READ_SYMBOL_MISSING: {name}"))
}
fn file_range<'a>(bytes: &'a [u8], va: u64, size: u64) -> Result<&'a [u8]> {
    let l = loads(bytes)?
        .into_iter()
        .find(|l| {
            va >= l.va
                && va
                    .checked_add(size)
                    .is_some_and(|end| end <= l.va + l.files as u64)
        })
        .context("GUEST_READ_FILE_RANGE")?;
    let start = l.off + usize::try_from(va - l.va)?;
    Ok(&bytes[start..start + usize::try_from(size)?])
}
/// Binary equality inside one immutable PT_LOAD, not a text-log predicate or a
/// Rust fat-pointer interpretation. Stale candidate files cannot match by name.
pub fn embedded_offset(container: &[u8], image: &[u8]) -> Result<usize> {
    ensure!(image.len() >= 64, "GUEST_READ_EMBED_SMALL");
    let mut found = None;
    for at in memchr::memmem::find_iter(container, image) {
        ensure!(found.is_none(), "GUEST_READ_EMBED_DUPLICATE");
        found = Some(at);
    }
    let at = found.context("GUEST_READ_EMBED_MISSING")?;
    ensure!(
        loads(container)?
            .iter()
            .filter(|l| l.flags == elf::PF_R
                && at >= l.off
                && at
                    .checked_add(image.len())
                    .is_some_and(|end| end <= l.off + l.files))
            .count()
            == 1,
        "GUEST_READ_EMBED_NOT_RO_LOAD"
    );
    Ok(at)
}
#[derive(Clone, Debug)]
struct IdentityLayout {
    base: u64,
    offsets: [u64; 4],
    strides: [u64; 4],
    writer: u64,
}
impl IdentityLayout {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let descriptor = symbol(bytes, LAYOUT, Some(96), 1, false)?;
        let mirror = symbol(bytes, MIRROR, None, 8, true)?;
        let b = file_range(bytes, descriptor.va, 96)?;
        ensure!(
            &b[..8] == b"KAEIDL01"
                && u16at(b, 8)? == 1
                && u16at(b, 10)? == 96
                && u32at(b, 12)? as usize == abi::proc::PID_SLOT_COUNT_V1
                && u64at(b, 16)? == mirror.size
                && u64at(b, 56)? == 4
                && u64at(b, 64)? == 8
                && u64at(b, 72)? == 1u64 << 63
                && b[80..].iter().all(|v| *v == 0),
            "GUEST_READ_IDENTITY_LAYOUT"
        );
        let offsets = [u64at(b, 24)?, u64at(b, 32)?, u64at(b, 40)?, u64at(b, 48)?];
        let strides = [4, 8, 8, 8];
        let mut ranges = Vec::new();
        for (o, step) in offsets.into_iter().zip(strides) {
            let end = o
                .checked_add(step * abi::proc::PID_SLOT_COUNT_V1 as u64)
                .context("GUEST_READ_LAYOUT_OVERFLOW")?;
            ensure!(
                o % step == 0
                    && end <= mirror.size
                    && ranges.iter().all(|&(a, z)| end <= a || z <= o),
                "GUEST_READ_LAYOUT_ARRAY"
            );
            ranges.push((o, end));
        }
        // This fixed boot image uses identity-addressed Kernel load segments.
        ensure!(
            loads(bytes)?.iter().all(|l| l.va == l.pa),
            "GUEST_READ_KERNEL_NOT_IDENTITY_LOAD"
        );
        Ok(Self {
            base: mirror.va,
            offsets,
            strides,
            writer: 1u64 << 63,
        })
    }
}
impl IdentityLayout {
    fn identity(
        &self,
        pid: u32,
        r: &mut BoundedReader<impl FnMut(u64, &mut [u8]) -> Result<()>>,
    ) -> Result<IdentityV1> {
        let index = (pid as usize & (abi::proc::PID_SLOT_COUNT_V1 - 1)) as u64;
        let at = |i: usize| self.base + self.offsets[i] + index * self.strides[i];
        let control = r.scalar(at(3), 8)?;
        let revision = r.scalar(at(2), 8)?;
        let full_pid = r.scalar(at(0), 4)? as u32;
        let root = r.scalar(at(1), 8)?;
        let revision_after = r.scalar(at(2), 8)?;
        let control_after = r.scalar(at(3), 8)?;
        ensure!(
            full_pid == pid
                && root >= RAM_BASE
                && root <= RAM_END - PAGE
                && root % PAGE == 0
                && revision != 0
                && revision == revision_after
                && control == control_after
                && control & self.writer == 0,
            "GUEST_READ_SERVICE_IDENTITY_UNSTABLE"
        );
        Ok(IdentityV1 {
            full_pid,
            root,
            address_revision: revision,
            control,
        })
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct IdentityV1 {
    pub full_pid: u32,
    pub root: u64,
    pub address_revision: u64,
    pub control: u64,
}
/// Reads with a fixed budget: a damaged table cannot keep the host busy.
struct BoundedReader<F> {
    read: F,
    bytes: usize,
    calls: usize,
    words: BTreeMap<u64, u64>,
}
impl<F: FnMut(u64, &mut [u8]) -> Result<()>> BoundedReader<F> {
    fn physical(&mut self, pa: u64, bytes: &mut [u8]) -> Result<()> {
        ensure!(
            !bytes.is_empty()
                && pa >= RAM_BASE
                && pa
                    .checked_add(bytes.len() as u64)
                    .is_some_and(|end| end <= RAM_END)
                && self
                    .bytes
                    .checked_add(bytes.len())
                    .is_some_and(|n| n <= MAX_READ_BYTES)
                && self.calls < MAX_READ_CALLS,
            "GUEST_READ_READ_BUDGET_OR_RANGE"
        );
        self.bytes += bytes.len();
        self.calls += 1;
        (self.read)(pa, bytes)
    }
    fn scalar(&mut self, pa: u64, n: usize) -> Result<u64> {
        let mut b = [0u8; 8];
        self.physical(pa, &mut b[..n])?;
        Ok(u64::from_le_bytes(b))
    }
    fn word(&mut self, pa: u64) -> Result<u64> {
        if let Some(value) = self.words.get(&pa) {
            return Ok(*value);
        }
        ensure!(
            self.words.len() < MAX_TABLE_WORDS,
            "GUEST_READ_TABLE_WORD_LIMIT"
        );
        let value = self.scalar(pa, 8)?;
        self.words.insert(pa, value);
        Ok(value)
    }
    fn snapshot_read(
        &mut self,
        object: &Symbol,
        root: u64,
        mut va: u64,
        mut out: &mut [u8],
    ) -> Result<()> {
        ensure!(
            va >= object.va
                && va
                    .checked_add(out.len() as u64)
                    .is_some_and(|end| end <= object.va + object.size),
            "GUEST_READ_SNAPSHOT_READ_OUTSIDE_SYMBOL"
        );
        while !out.is_empty() {
            let page = initial_image_snapshot_page(root, va & !(PAGE - 1), |pa| self.word(pa))?;
            let offset = va & (PAGE - 1);
            let len = out.len().min((PAGE - offset) as usize);
            self.physical(page + offset, &mut out[..len])?;
            va += len as u64;
            out = &mut out[len..];
        }
        Ok(())
    }
}

/// Translate one page of the first user image. The kernel maps that image with
/// 2 MiB blocks (`entry::load_fresh_initial_user_elf_exact_v1` and
/// `paging::block_2m_desc`), so only that exact descriptor is accepted.
fn initial_image_snapshot_page(
    root: u64,
    va: u64,
    mut read: impl FnMut(u64) -> Result<u64>,
) -> Result<u64> {
    const PAGE_MASK: u64 = 0x0000_ffff_ffff_f000;
    const BLOCK_MASK: u64 = 0x0000_ffff_ffe0_0000;
    const BLOCK_BYTES: u64 = 0x20_0000;
    const EXPECTED: u64 = (1 << 53) | (1 << 10) | (3 << 8) | (1 << 6) | 1;
    ensure!(
        root >= RAM_BASE
            && root <= RAM_END - PAGE
            && root % PAGE == 0
            && va < 0x4000_0000
            && va % PAGE == 0,
        "GUEST_READ_INITIAL_IMAGE_ROOT_OR_VA"
    );
    let mut table = root;
    for shift in [39, 30] {
        let entry = read(table + ((va >> shift) & 511) * 8)?;
        ensure!(
            entry & !PAGE_MASK == 3,
            "GUEST_READ_INITIAL_IMAGE_TABLE_FLAGS"
        );
        table = entry & PAGE_MASK;
        ensure!(
            table >= RAM_BASE && table <= RAM_END - PAGE,
            "GUEST_READ_INITIAL_IMAGE_TABLE_RANGE"
        );
    }
    let entry = read(table + ((va >> 21) & 511) * 8)?;
    ensure!(
        entry & !BLOCK_MASK == EXPECTED,
        "GUEST_READ_INITIAL_IMAGE_BLOCK_FLAGS"
    );
    let physical = entry & BLOCK_MASK;
    ensure!(
        physical >= RAM_BASE && physical <= RAM_END - BLOCK_BYTES,
        "GUEST_READ_INITIAL_IMAGE_BLOCK_RANGE"
    );
    Ok(physical | (va & (BLOCK_BYTES - 1)))
}
/// The image a sealed Kernel embeds that defines `symbol_name`: the unique ELF
/// header found inside a read-only Kernel load whose image defines that data
/// symbol. The candidate's extent comes from its own ELF tables and is then
/// bound by `embedded_offset` (one exact match in one read-only load). No Rust
/// fat pointer is interpreted; anything ambiguous or missing fails closed.
pub fn embedded_image_defining<'a>(kernel: &'a [u8], symbol_name: &str) -> Result<&'a [u8]> {
    const MAGIC: &[u8] = b"\x7fELF\x02\x01\x01";
    let mut found: Option<&'a [u8]> = None;
    for load in loads(kernel)?.into_iter().filter(|l| l.flags == elf::PF_R) {
        let body = &kernel[load.off..load.off + load.files];
        for at in memchr::memmem::find_iter(body, MAGIC) {
            let start = load.off + at;
            if start == 0 {
                continue;
            }
            let Some(extent) = elf_extent(&kernel[start..load.off + load.files]) else {
                continue;
            };
            let image = &kernel[start..start + extent];
            let defines = object::File::parse(image).is_ok_and(|f| {
                f.symbols()
                    .any(|s| s.name().ok() == Some(symbol_name) && s.is_definition())
            });
            if defines {
                ensure!(found.is_none(), "EMBEDDED_IMAGE_AMBIGUOUS: {symbol_name}");
                found = Some(image);
            }
        }
    }
    let image = found.with_context(|| format!("EMBEDDED_IMAGE_MISSING: {symbol_name}"))?;
    embedded_offset(kernel, image)?;
    Ok(image)
}

/// End of one ELF64 little-endian image from its program/section tables.
fn elf_extent(bytes: &[u8]) -> Option<usize> {
    let header = bytes.get(..64)?;
    if &header[..7] != b"\x7fELF\x02\x01\x01" {
        return None;
    }
    let u16le = |o: usize| u16::from_le_bytes(header[o..o + 2].try_into().unwrap()) as usize;
    let u64le = |b: &[u8], o: usize| -> Option<usize> {
        usize::try_from(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?)).ok()
    };
    let (phoff, shoff) = (u64le(header, 32)?, u64le(header, 40)?);
    let (phentsize, phnum, shentsize, shnum) = (u16le(54), u16le(56), u16le(58), u16le(60));
    if phentsize != 56 || shentsize != 64 {
        return None;
    }
    let mut end = 64usize;
    end = end.max(phoff.checked_add(phentsize.checked_mul(phnum)?)?);
    end = end.max(shoff.checked_add(shentsize.checked_mul(shnum)?)?);
    for i in 0..phnum {
        let ph = bytes.get(phoff + i * phentsize..phoff + (i + 1) * phentsize)?;
        end = end.max(u64le(ph, 8)?.checked_add(u64le(ph, 32)?)?);
    }
    for i in 0..shnum {
        let sh = bytes.get(shoff + i * shentsize..shoff + (i + 1) * shentsize)?;
        // SHT_NOBITS occupies no file bytes.
        if u32::from_le_bytes(sh.get(4..8)?.try_into().ok()?) != elf::SHT_NOBITS {
            end = end.max(u64le(sh, 24)?.checked_add(u64le(sh, 32)?)?);
        }
    }
    (end <= bytes.len()).then_some(end)
}

/// Reads OrchestratorOS's loop heartbeat and its Parent service record. PID 1 is
/// bound through the kernel's identity mirror. The loop record is decoded only
/// when the sequence is the same even value before, inside and after the copied
/// body; there is no retry, and an unstable record is kept as raw bytes. The
/// Parent service fields are point observations. Diagnostic only.
#[derive(Clone, Debug)]
pub struct OrchestratorLoopReaderV1 {
    kernel_sha256: [u8; 32],
    layout: IdentityLayout,
    loop_symbol: Symbol,
    parent_symbol: Option<Symbol>,
    parent_error: Option<String>,
    bindings: serde_json::Value,
}

#[derive(Debug)]
pub struct OrchestratorLoopReadV1 {
    pub identity: IdentityV1,
    pub loop_bytes: Vec<u8>,
    pub loop_observation: std::result::Result<
        libos_common::orchestrator_loop_observation::ObservationV1,
        &'static str,
    >,
    pub parent_bytes: Option<Vec<u8>>,
    pub parent_error: Option<String>,
    pub read_bytes: usize,
    pub read_calls: usize,
}

impl OrchestratorLoopReaderV1 {
    pub fn from_kernel(kernel: &[u8]) -> Result<Self> {
        use libos_common::input_parent_service_diagnostic as d;
        use libos_common::orchestrator_loop_observation as o;
        let orchestrator = embedded_image_defining(kernel, o::SYMBOL)?;
        let orchestrator_offset = embedded_offset(kernel, orchestrator)?;
        let layout = IdentityLayout::parse(kernel)?;
        let loop_symbol = symbol(
            orchestrator,
            o::SYMBOL,
            Some(o::BYTES as u64),
            o::ALIGN as u64,
            true,
        )?;
        ensure!(
            loop_symbol.va + loop_symbol.size <= 0x4000_0000,
            "ORCHESTRATOR_LOOP_INITIAL_IMAGE_RANGE"
        );
        ensure!(
            file_range(orchestrator, loop_symbol.va, loop_symbol.size)?
                == o::Memory::new().snapshot(),
            "ORCHESTRATOR_LOOP_INITIAL_BYTES"
        );
        let parent: Result<Symbol> = (|| {
            let parent = symbol(
                orchestrator,
                d::SYMBOL,
                Some(d::BYTES as u64),
                d::ALIGN as u64,
                true,
            )?;
            ensure!(
                parent.va + parent.size <= 0x4000_0000
                    && (parent.va + parent.size <= loop_symbol.va
                        || loop_symbol.va + loop_symbol.size <= parent.va),
                "PARENT_SERVICE_INITIAL_IMAGE_RANGE"
            );
            ensure!(
                file_range(orchestrator, parent.va, parent.size)? == d::Memory::new().snapshot(),
                "PARENT_SERVICE_INITIAL_BYTES"
            );
            Ok(parent)
        })();
        let (parent, parent_error) = match parent {
            Ok(parent) => (Some(parent), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        let bindings = serde_json::json!({
            "kernel_sha256":hex::encode(Sha256::digest(kernel)),
            "orchestrator_elf_sha256":hex::encode(Sha256::digest(orchestrator)),
            "orchestrator_kernel_file_offset":orchestrator_offset,
            "orchestrator_located_by":"unique embedded ELF in a read-only Kernel load defining the loop symbol",
            "loop_symbol":o::SYMBOL,"loop_va":loop_symbol.va,"loop_bytes":loop_symbol.size,
            "parent_service_symbol":parent.as_ref().map(|_| d::SYMBOL),
            "parent_service_va":parent.as_ref().map(|s| s.va),
            "parent_service_error":parent_error,
            "full_pid":libos_common::spawn_policy::ORCHESTRATOROS_PID,
            "kernel_layout_symbol":LAYOUT,
            "orchestrator_mapping_contract":"fixed_D4_initial_image_2MiB_user_RW_AF_PXN_executable_NormalWB_ISH_exact_descriptor",
            "reads_may_run_while_guest_runs":true,"repeated_equal_read_required":false,
            "loop_sequence_contract":"uncached before/body/after sequence values must be equal and even; no retry",
            "parent_service_consistency":"point_observation_not_coherent_snapshot",
            "counter_meaning":"how far the single PID 1 writer got; not progress, acceptance or release",
        });
        Ok(Self {
            kernel_sha256: Sha256::digest(kernel).into(),
            layout,
            loop_symbol,
            parent_symbol: parent,
            parent_error,
            bindings,
        })
    }

    pub fn bindings(&self) -> &serde_json::Value {
        &self.bindings
    }

    pub fn kernel_sha256(&self) -> [u8; 32] {
        self.kernel_sha256
    }

    pub fn read(
        &self,
        read: impl FnMut(u64, &mut [u8]) -> Result<()>,
    ) -> Result<OrchestratorLoopReadV1> {
        use libos_common::orchestrator_loop_observation as o;
        let mut reader = BoundedReader {
            read,
            bytes: 0,
            calls: 0,
            words: BTreeMap::new(),
        };
        let before = self
            .layout
            .identity(libos_common::spawn_policy::ORCHESTRATOROS_PID, &mut reader)?;
        let sequence_va = self.loop_symbol.va + o::SEQUENCE_BYTE_OFFSET as u64;
        let mut sequence_before = [0; 8];
        reader.snapshot_read(
            &self.loop_symbol,
            before.root,
            sequence_va,
            &mut sequence_before,
        )?;
        let mut loop_bytes = vec![0; o::BYTES];
        reader.snapshot_read(
            &self.loop_symbol,
            before.root,
            self.loop_symbol.va,
            &mut loop_bytes,
        )?;
        let mut sequence_after = [0; 8];
        reader.snapshot_read(
            &self.loop_symbol,
            before.root,
            sequence_va,
            &mut sequence_after,
        )?;
        let mut parent_error = self.parent_error.clone();
        let parent_bytes = self.parent_symbol.as_ref().and_then(|parent| {
            let mut bytes = vec![0; parent.size as usize];
            match reader.snapshot_read(parent, before.root, parent.va, &mut bytes) {
                Ok(()) => Some(bytes),
                Err(error) => {
                    parent_error = Some(format!("{error:#}"));
                    None
                }
            }
        });
        let after = self
            .layout
            .identity(libos_common::spawn_policy::ORCHESTRATOROS_PID, &mut reader)?;
        ensure!(before == after, "ORCHESTRATOR_LOOP_IDENTITY_CHANGED");
        let sequence_before = u64::from_le_bytes(sequence_before);
        let sequence_after = u64::from_le_bytes(sequence_after);
        let loop_observation = o::decode(&loop_bytes).and_then(|observation| {
            if sequence_before & 1 != 0 || sequence_after & 1 != 0 {
                Err("ORCHESTRATOR_LOOP_WRITING")
            } else if sequence_before != observation.sequence
                || sequence_after != observation.sequence
            {
                Err("ORCHESTRATOR_LOOP_SEQUENCE_CHANGED")
            } else {
                Ok(observation)
            }
        });
        Ok(OrchestratorLoopReadV1 {
            identity: before,
            loop_bytes,
            loop_observation,
            parent_bytes,
            parent_error,
            read_bytes: reader.bytes,
            read_calls: reader.calls,
        })
    }
}

/// Compare only decoded loop samples from the same PID/address identity.
/// Missing or invalid samples cannot imply either progress or a stall.
pub fn orchestrator_loop_passes_advanced(
    first: &serde_json::Value,
    second: &serde_json::Value,
) -> Option<bool> {
    let sample = |value: &serde_json::Value| -> Option<(IdentityV1, u64)> {
        if value["status"] != "read" || value["loop"]["status"] != "decoded" {
            return None;
        }
        let identity = &value["identity"];
        Some((
            IdentityV1 {
                full_pid: u32::try_from(identity["full_pid"].as_u64()?).ok()?,
                root: identity["root"].as_u64()?,
                address_revision: identity["address_revision"].as_u64()?,
                control: identity["control"].as_u64()?,
            },
            value["loop"]["passes"].as_u64()?,
        ))
    };
    let (before, first_passes) = sample(first)?;
    let (after, second_passes) = sample(second)?;
    (before == after).then_some(second_passes > first_passes)
}

/// Host JSON of one decoded D4 loop record (diagnostic data only).
pub fn orchestrator_loop_json(
    o: &libos_common::orchestrator_loop_observation::ObservationV1,
) -> serde_json::Value {
    let notice = |n: &Option<libos_common::orchestrator_loop_observation::StopNoticeV1>| {
        n.as_ref().map(|n| {
            serde_json::json!({"kind":n.kind.map(|k| k.name()),"kind_code":n.kind_code,
                "pass":n.pass,"now_ms":n.now_ms,"reason_debug_text":n.reason})
        })
    };
    serde_json::json!({
        "status":"decoded","sequence":o.sequence,"passes":o.passes,
        "stage":o.stage.map(|s| s.name()),"stage_code":o.stage_code,"stage_pass":o.stage_pass,
        "lifecycle":o.lifecycle,"input":o.input,
        "cleanup_ready":o.cleanup_ready,"cleanup_skipped":o.cleanup_skipped,
        "bootstrap_drive":o.bootstrap_drive,"bootstrap_service":o.bootstrap_service,
        "wait_enter":o.wait_enter,"wait_return":o.wait_return,"wait_errors":o.wait_errors,
        "wait_last_errno":o.wait_last_errno,
        "wait_first_error":o.wait_first_error.map(|(errno, pass)| serde_json::json!({"errno":errno,"pass":pass})),
        "cleanup_now_ms":o.cleanup_now_ms,"stop_notices":o.stop_notices,
        "first_stop":notice(&o.first_stop),"last_stop":notice(&o.last_stop),
    })
}

#[cfg(test)]
#[path = "orchestrator_loop_tests.rs"]
mod tests;
