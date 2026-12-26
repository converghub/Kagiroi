// Shared by xtask and the standalone guest image packer. Both supply a
// SHA-256 implementation for their native build host.
use kex_wire::{
    KEX_MAGIC, KEX_SEG_KIND_CODE, KEX_SEG_KIND_DATA, KEX_SEG_KIND_RODATA, KEX_SEG_PERM_R,
    KEX_SEG_PERM_W, KEX_SEG_PERM_X, KEX_SIG_LEN_ML_DSA_87, KEX_VERSION_V2, KexArch, KexHashDescV1,
    KexHeaderV1, KexSegmentDesc,
};

const EI_CLASS: usize = 4;
const EI_DATA: usize = 5;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;
const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;
const DEV_KEX_SIGNING_SEED: [u8; 32] = [
    100, 244, 130, 164, 99, 232, 22, 32, 215, 167, 80, 144, 160, 132, 73, 22, 15, 153, 43, 35, 218,
    208, 228, 149, 24, 183, 23, 47, 93, 131, 215, 75,
];

fn read_u16_le(bytes: &[u8], off: usize) -> Result<u16> {
    if off + 2 > bytes.len() {
        bail!("ELF header truncated");
    }
    Ok(u16::from_le_bytes([bytes[off], bytes[off + 1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32> {
    if off + 4 > bytes.len() {
        bail!("ELF header truncated");
    }
    Ok(u32::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
    ]))
}

fn read_u64_le(bytes: &[u8], off: usize) -> Result<u64> {
    if off + 8 > bytes.len() {
        bail!("ELF header truncated");
    }
    Ok(u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ]))
}

fn align_up(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    (value + align - 1) & !(align - 1)
}

fn log2_align(value: u64) -> u8 {
    if value == 0 || !value.is_power_of_two() {
        return 12;
    }
    value.trailing_zeros() as u8
}

// The offline guest starts here to search the source and compile its
// own alternatives. The regular builder only needs this code in tests.
kex_descriptor_seed! {
use kex_wire::KexTlsDesc;

fn push_u16_le(buf: &mut Vec<u8>, value: u16) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u32_le(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u64_le(buf: &mut Vec<u8>, value: u64) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn encode_tls_desc(buf: &mut Vec<u8>, tls_desc: &KexTlsDesc) {
    push_u64_le(buf, tls_desc.tdata_vaddr);
    push_u32_le(buf, tls_desc.tdata_filesz);
    push_u32_le(buf, tls_desc.tdata_memsz);
    push_u32_le(buf, tls_desc.tdata_align);
    push_u32_le(buf, tls_desc.reserved);
}

fn encode_header(header: &KexHeaderV1) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(core::mem::size_of::<KexHeaderV1>());
    push_u32_le(&mut bytes, header.magic);
    push_u16_le(&mut bytes, header.version);
    push_u16_le(&mut bytes, header.arch.0);
    push_u32_le(&mut bytes, header.flags);
    push_u32_le(&mut bytes, header.header_len);
    push_u64_le(&mut bytes, header.entry_vaddr);
    push_u32_le(&mut bytes, header.initial_stack_size);
    push_u32_le(&mut bytes, header.reserved0);
    encode_tls_desc(&mut bytes, &header.tls_desc);
    push_u32_le(&mut bytes, header.seg_table_off);
    push_u16_le(&mut bytes, header.seg_count);
    push_u16_le(&mut bytes, header.reserved1);
    push_u32_le(&mut bytes, header.import_table_off);
    push_u16_le(&mut bytes, header.import_count);
    push_u16_le(&mut bytes, header.reserved2);
    push_u32_le(&mut bytes, header.cap_manifest_off);
    push_u16_le(&mut bytes, header.cap_count);
    push_u16_le(&mut bytes, header.reserved3);
    push_u32_le(&mut bytes, header.str_table_off);
    push_u32_le(&mut bytes, header.str_table_len);
    push_u32_le(&mut bytes, header.hash_desc_off);
    push_u32_le(&mut bytes, header.sig_off);
    push_u32_le(&mut bytes, header.sig_len);
    bytes.resize(core::mem::size_of::<KexHeaderV1>(), 0);
    bytes
}

fn encode_segment_desc(segment: &KexSegmentDesc) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(core::mem::size_of::<KexSegmentDesc>());
    push_u64_le(&mut bytes, segment.vaddr);
    push_u64_le(&mut bytes, segment.memsz);
    push_u64_le(&mut bytes, segment.filesz);
    push_u64_le(&mut bytes, segment.fileoff);
    bytes.push(segment.perm);
    bytes.push(segment.kind);
    bytes.push(segment.align_log2);
    bytes.push(segment.flags);
    push_u32_le(&mut bytes, segment.reserved);
    bytes
}

fn encode_hash_desc(hash_desc: &KexHashDescV1) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(core::mem::size_of::<KexHashDescV1>());
    push_u16_le(&mut bytes, hash_desc.alg);
    push_u16_le(&mut bytes, hash_desc.flags);
    push_u32_le(&mut bytes, hash_desc.digest_off);
    push_u32_le(&mut bytes, hash_desc.digest_len);
    bytes
}
}

fn segment_payload_range(
    offset: usize,
    seg_align_log2: u8,
    length: usize,
) -> Result<core::ops::Range<usize>> {
    let align = 1usize
        .checked_shl(seg_align_log2 as u32)
        .context("KEX segment align_log2 is too large")?;
    let start = offset
        .checked_add(align - 1)
        .context("KEX payload offset overflow")?
        & !(align - 1);
    let end = start
        .checked_add(length)
        .context("KEX payload length overflow")?;
    Ok(start..end)
}

// KEX offsets are u32 even when packaging on a 64-bit machine. Check the
// complete layout, including the detached signature, before allocating it.
fn signed_image_len(base: usize, segments: &[KexSegmentDesc]) -> Result<usize> {
    let mut end = base;
    for seg in segments {
        let length = usize::try_from(seg.filesz).context("ELF segment filesz overflows usize")?;
        end = segment_payload_range(end, seg.align_log2, length)?.end;
    }
    let desc = end.checked_add(7).context("KEX payload end overflow")? & !7;
    let sig = desc
        .checked_add(core::mem::size_of::<KexHashDescV1>() + 32)
        .context("KEX digest offset overflow")?;
    u32::try_from(sig).context("KEX signature offset exceeds the wire format")?;
    sig.checked_add(KEX_SIG_LEN_ML_DSA_87 as usize)
        .context("KEX image length overflow")
}

fn append_aligned_segment_payload(
    out: &mut Vec<u8>,
    seg_align_log2: u8,
    data: &[u8],
) -> Result<u64> {
    let range = segment_payload_range(out.len(), seg_align_log2, data.len())?;
    let dst_off = range.start;
    let growth = range.end - out.len();
    out.try_reserve(growth)
        .context("KEX segment exceeds available memory")?;
    out.resize(dst_off, 0);
    out.extend_from_slice(data);
    u64::try_from(dst_off).context("KEX payload offset overflows u64")
}

fn pad_payload_end_to_hash_desc_alignment(
    out: &mut Vec<u8>,
    segments: &mut [KexSegmentDesc],
) -> Result<usize> {
    let hash_desc_off = out
        .len()
        .checked_add(7)
        .context("KEX payload end overflow")?
        & !7;
    let pad_len = hash_desc_off - out.len();
    if pad_len == 0 {
        return Ok(hash_desc_off);
    }
    let last = segments
        .last_mut()
        .context("KEX has no segment for trailing payload padding")?;
    let pad_len_u64 = u64::try_from(pad_len).context("KEX trailing padding overflows u64")?;
    last.filesz = last
        .filesz
        .checked_add(pad_len_u64)
        .context("KEX segment filesz overflows after trailing padding")?;
    last.memsz = last
        .memsz
        .checked_add(pad_len_u64)
        .context("KEX segment memsz overflows after trailing padding")?;
    out.resize(hash_desc_off, 0);
    Ok(hash_desc_off)
}

fn prepare_kex(
    elf_path: &std::path::Path,
    elf: &[u8],
    arch: KexArch,
    stack_pages: usize,
) -> Result<(Vec<u8>, String)> {
    if elf.len() < 64 {
        bail!("ELF too small: {}", elf_path.display());
    }
    if &elf[0..4] != b"\x7FELF" {
        bail!("ELF magic mismatch: {}", elf_path.display());
    }
    if elf[EI_CLASS] != ELFCLASS64 || elf[EI_DATA] != ELFDATA2LSB {
        bail!("ELF class/data mismatch: {}", elf_path.display());
    }
    let e_type = read_u16_le(elf, 16)?;
    if e_type != ET_EXEC && e_type != ET_DYN {
        bail!("ELF type unsupported: {}", elf_path.display());
    }
    let machine = match arch {
        KexArch::AARCH64 => EM_AARCH64,
        KexArch::X86_64 => EM_X86_64,
        _ => bail!("unsupported KEX architecture"),
    };
    if read_u16_le(elf, 18)? != machine {
        bail!("KEX_ELF_MACHINE_MISMATCH: {}", elf_path.display());
    }
    let e_entry = read_u64_le(elf, 24)?;
    let e_phoff = usize::try_from(read_u64_le(elf, 32)?)
        .context("ELF program header offset overflows usize")?;
    let e_phentsize = read_u16_le(elf, 54)? as usize;
    let e_phnum = read_u16_le(elf, 56)? as usize;
    if e_phentsize != 56
        || e_phnum == 0
        || e_phoff < 64
        || e_phoff
            .checked_add(e_phnum * e_phentsize)
            .is_none_or(|end| end > elf.len())
    {
        bail!("KEX_ELF_PROGRAM_HEADERS_INVALID: {}", elf_path.display());
    }

    // Until the payload is copied, fileoff names the validated input range.
    // Reuse this same table for the final KEX offsets.
    let mut segments = Vec::new();
    for i in 0..e_phnum {
        let off = e_phoff + i * e_phentsize;
        let p_type = read_u32_le(elf, off)?;
        if p_type != PT_LOAD {
            continue;
        }
        let p_flags = read_u32_le(elf, off + 4)?;
        let p_offset = read_u64_le(elf, off + 8)?;
        let p_vaddr = read_u64_le(elf, off + 16)?;
        let p_filesz = read_u64_le(elf, off + 32)?;
        let p_memsz = read_u64_le(elf, off + 40)?;
        let p_align = read_u64_le(elf, off + 48)?;
        if p_filesz > p_memsz {
            bail!("KEX_ELF_SEGMENT_FILESZ_INVALID: {}", elf_path.display());
        }

        let mut perm = 0u8;
        if (p_flags & PF_R) != 0 {
            perm |= KEX_SEG_PERM_R;
        }
        if (p_flags & PF_W) != 0 {
            perm |= KEX_SEG_PERM_W;
        }
        if (p_flags & PF_X) != 0 {
            perm |= KEX_SEG_PERM_X;
        }
        let kind = if (perm & KEX_SEG_PERM_X) != 0 {
            KEX_SEG_KIND_CODE
        } else if (perm & KEX_SEG_PERM_W) != 0 {
            KEX_SEG_KIND_DATA
        } else {
            KEX_SEG_KIND_RODATA
        };
        if p_offset
            .checked_add(p_filesz)
            .is_none_or(|end| end > elf.len() as u64)
        {
            bail!(
                "ELF segment out of range: off=0x{:x} len=0x{:x} file={}",
                p_offset,
                p_filesz,
                elf_path.display()
            );
        }
        segments.push(KexSegmentDesc {
            vaddr: p_vaddr,
            memsz: p_memsz,
            filesz: p_filesz,
            fileoff: p_offset,
            perm,
            kind,
            align_log2: log2_align(p_align),
            flags: 0,
            reserved: 0,
        });
    }

    if segments.is_empty() {
        bail!("ELF has no PT_LOAD segments: {}", elf_path.display());
    }
    segments.sort_by_key(|s| s.vaddr);

    let header_len = core::mem::size_of::<KexHeaderV1>();
    let seg_table_off = align_up(header_len, 8);
    let seg_table_len = segments.len() * core::mem::size_of::<KexSegmentDesc>();
    let payload_base = align_up(seg_table_off + seg_table_len, 8);

    // Reserve once for PT_LOAD bytes, alignment gaps, digest and signature.
    // Do not zero or copy debug sections that are absent from the image.
    let planned = signed_image_len(payload_base, &segments)?;
    let mut out = Vec::new();
    out.try_reserve_exact(planned)
        .context("KEX image exceeds available memory")?;
    out.resize(payload_base, 0);
    for seg in &mut segments {
        // The source end was checked against elf.len() before the allocation.
        let start = seg.fileoff as usize;
        let data = &elf[start..start + seg.filesz as usize];
        seg.fileoff = append_aligned_segment_payload(&mut out, seg.align_log2, data)?;
    }
    let hash_desc_off = pad_payload_end_to_hash_desc_alignment(&mut out, &mut segments)?;
    let stride = core::mem::size_of::<KexSegmentDesc>();
    for (slot, segment) in out[seg_table_off..seg_table_off + seg_table_len]
        .chunks_exact_mut(stride)
        .zip(&segments)
    {
        slot.copy_from_slice(&encode_segment_desc(segment));
    }

    debug_assert_eq!(out.len(), hash_desc_off);
    let hash_desc = KexHashDescV1 {
        alg: 1,
        flags: 0,
        digest_off: (hash_desc_off + core::mem::size_of::<KexHashDescV1>()) as u32,
        digest_len: 32,
    };
    out.extend_from_slice(&encode_hash_desc(&hash_desc));
    let digest_off = hash_desc.digest_off as usize;
    if out.len() < digest_off {
        out.resize(digest_off, 0);
    }
    out.resize(digest_off + 32, 0);
    let sig_off = digest_off + 32;
    debug_assert_eq!(planned, sig_off + KEX_SIG_LEN_ML_DSA_87 as usize);

    let header = KexHeaderV1 {
        magic: KEX_MAGIC,
        version: KEX_VERSION_V2,
        arch,
        flags: 0,
        header_len: header_len as u32,
        entry_vaddr: e_entry,
        initial_stack_size: (stack_pages * 4096) as u32,
        reserved0: 0,
        tls_desc: Default::default(),
        seg_table_off: seg_table_off as u32,
        seg_count: segments.len() as u16,
        reserved1: 0,
        import_table_off: 0,
        import_count: 0,
        reserved2: 0,
        cap_manifest_off: 0,
        cap_count: 0,
        reserved3: 0,
        str_table_off: 0,
        str_table_len: 0,
        hash_desc_off: hash_desc_off as u32,
        sig_off: sig_off as u32,
        sig_len: KEX_SIG_LEN_ML_DSA_87,
    };
    let header_bytes = encode_header(&header);
    out[0..header_bytes.len()].copy_from_slice(&header_bytes);

    // The CAS input is the exact content prefix followed by its embedded digest.
    let (digest, cas_digest) = hash_kex_content_and_cas(&out[..digest_off])?;
    out[digest_off..digest_off + 32].copy_from_slice(&digest);
    Ok((out, hex::encode(cas_digest)))
}

/// The directory is a transport for detached signatures. Its contents have no
/// authority until verified against the separately provisioned build input.
fn encode_kex(
    elf_path: &std::path::Path,
    elf: &[u8],
    arch: KexArch,
    stack_pages: usize,
) -> Result<(Vec<u8>, String)> {
    let (mut out, cas) = prepare_kex(elf_path, elf, arch, stack_pages)?;
    if kex_wire::kex_external_signing() {
        let path = detached_signature_dir().join(format!("{cas}.sig"));
        let signature = read_signature(&path)?;
        attach_verified_signature(&mut out, kex_wire::kex_verification_key(), &signature)?;
    } else {
        let signing_key = SigningKey::from_seed((&DEV_KEX_SIGNING_SEED).into());
        let signature = signing_key.sign(&out);
        out.extend_from_slice(&signature.encode());
    }
    Ok((out, cas))
}

fn read_signature(path: &std::path::Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut signature = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("missing KEX signature: {}", path.display()))?
        .take(kagiroi_pqc::SIGNATURE_BYTES as u64 + 1)
        .read_to_end(&mut signature)?;
    Ok(signature)
}

fn attach_verified_signature(out: &mut Vec<u8>, public_key: &[u8], signature: &[u8]) -> Result<()> {
    kagiroi_pqc::verify(public_key, out, signature)
        .map_err(|_| anyhow::anyhow!("invalid external KEX signature"))?;
    out.extend_from_slice(signature);
    Ok(())
}
