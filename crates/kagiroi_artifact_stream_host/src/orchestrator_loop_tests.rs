//! A hand-made kernel that embeds a hand-made OrchestratorOS, and guest memory
//! with the page tables that map its records.
use super::*;

const ORCHESTRATOR_DATA: u64 = 0x600000;
const KERNEL_RO: u64 = 0x4008_1000;
const KERNEL_DATA: u64 = 0x4800_0000;
const MIRROR_BYTES: u64 = 114_688;
const MIRROR_OFFSETS: [u64; 4] = [0, 16384, 49152, 81920];

fn p16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn p32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn p64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// One read-only and one writable load. A symbol belongs to the load that
/// holds its address.
fn elf_image(ro: (u64, &[u8]), data: (u64, &[u8]), symbols: &[(&str, u64, u64)]) -> Vec<u8> {
    let mut bytes = vec![0u8; 4096];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    p16(&mut bytes, 16, elf::ET_EXEC);
    p16(&mut bytes, 18, elf::EM_AARCH64);
    p32(&mut bytes, 20, 1);
    p64(&mut bytes, 24, ro.0);
    p64(&mut bytes, 32, 64);
    for (at, value) in [(52, 64), (54, 56), (56, 2), (58, 64), (60, 5), (62, 4)] {
        p16(&mut bytes, at, value);
    }
    let mut sections = vec![0u8; 5 * 64];
    for (i, (va, body, flags, section_flags)) in [
        (ro.0, ro.1, elf::PF_R, elf::SHF_ALLOC),
        (
            data.0,
            data.1,
            elf::PF_R | elf::PF_W,
            elf::SHF_ALLOC | elf::SHF_WRITE,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let offset = bytes.len() as u64;
        bytes.extend_from_slice(body);
        bytes.resize(bytes.len().next_multiple_of(4096), 0);
        let o = 64 + i * 56;
        p32(&mut bytes, o, elf::PT_LOAD);
        p32(&mut bytes, o + 4, flags);
        for (n, value) in [offset, va, va, body.len() as u64, body.len() as u64, 4096]
            .into_iter()
            .enumerate()
        {
            p64(&mut bytes, o + 8 + n * 8, value);
        }
        let o = (i + 1) * 64;
        p32(&mut sections, o + 4, elf::SHT_PROGBITS);
        for (n, value) in [u64::from(section_flags), va, offset, body.len() as u64]
            .into_iter()
            .enumerate()
        {
            p64(&mut sections, o + 8 + n * 8, value);
        }
        p64(&mut sections, o + 48, 4096);
    }
    let mut table = vec![0u8; 24];
    let mut names = vec![0u8];
    for &(name, va, size) in symbols {
        let at = table.len();
        table.resize(at + 24, 0);
        p32(&mut table, at, names.len() as u32);
        table[at + 4] = (elf::STB_GLOBAL << 4) | elf::STT_OBJECT;
        p16(&mut table, at + 6, if va < data.0 { 1 } else { 2 });
        p64(&mut table, at + 8, va);
        p64(&mut table, at + 16, size);
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }
    names.resize(names.len().next_multiple_of(8), 0);
    for (i, kind, body, link, info, align, entry) in [
        (3, elf::SHT_SYMTAB, &table, 4, 1, 8, 24),
        (4, elf::SHT_STRTAB, &names, 0, 0, 1, 0),
    ] {
        let o = i * 64;
        p32(&mut sections, o + 4, kind);
        p64(&mut sections, o + 24, bytes.len() as u64);
        p64(&mut sections, o + 32, body.len() as u64);
        p32(&mut sections, o + 40, link);
        p32(&mut sections, o + 44, info);
        p64(&mut sections, o + 48, align);
        p64(&mut sections, o + 56, entry);
        bytes.extend_from_slice(body);
    }
    let table_offset = bytes.len() as u64;
    p64(&mut bytes, 40, table_offset);
    bytes.extend_from_slice(&sections);
    bytes
}

fn images() -> (Vec<u8>, Vec<u8>) {
    use libos_common::{input_parent_service_diagnostic as d, orchestrator_loop_observation as o};
    let loop_offset = d::BYTES.next_multiple_of(o::ALIGN);
    let mut records = d::Memory::new().snapshot().to_vec();
    records.resize(loop_offset, 0);
    records.extend_from_slice(&o::Memory::new().snapshot());
    let orchestrator = elf_image(
        (0x200000, b"orchestrator"),
        (ORCHESTRATOR_DATA, &records),
        &[
            (d::SYMBOL, ORCHESTRATOR_DATA, d::BYTES as u64),
            (
                o::SYMBOL,
                ORCHESTRATOR_DATA + loop_offset as u64,
                o::BYTES as u64,
            ),
        ],
    );
    let mut ro = vec![0u8; 96];
    ro[..8].copy_from_slice(b"KAEIDL01");
    p16(&mut ro, 8, 1);
    p16(&mut ro, 10, 96);
    p32(&mut ro, 12, abi::proc::PID_SLOT_COUNT_V1 as u32);
    p64(&mut ro, 16, MIRROR_BYTES);
    for (i, value) in MIRROR_OFFSETS
        .into_iter()
        .chain([4, 8, 1 << 63])
        .enumerate()
    {
        p64(&mut ro, 24 + i * 8, value);
    }
    ro.extend_from_slice(&orchestrator);
    let kernel = elf_image(
        (KERNEL_RO, &ro),
        (KERNEL_DATA, &vec![0; MIRROR_BYTES as usize]),
        &[(LAYOUT, KERNEL_RO, 96), (MIRROR, KERNEL_DATA, MIRROR_BYTES)],
    );
    (kernel, orchestrator)
}

fn put(mem: &mut BTreeMap<u64, u8>, pa: u64, b: &[u8]) {
    for (i, v) in b.iter().enumerate() {
        mem.insert(pa + i as u64, *v);
    }
}

fn read(mem: &BTreeMap<u64, u8>, pa: u64, out: &mut [u8]) -> Result<()> {
    for (i, v) in out.iter_mut().enumerate() {
        *v = *mem.get(&(pa + i as u64)).context("unmapped model byte")?;
    }
    Ok(())
}

fn loop_model() -> (OrchestratorLoopReaderV1, BTreeMap<u64, u8>, u64, Vec<u8>) {
    const ROOT: u64 = 0x4100_0000;
    const BLOCK: u64 = 0x5040_0000;
    let (kernel, orchestrator) = images();
    let reader = OrchestratorLoopReaderV1::from_kernel(&kernel).unwrap();
    let pid = u64::from(libos_common::spawn_policy::ORCHESTRATOROS_PID);
    let mut mem = BTreeMap::new();
    for (offset, (width, value)) in
        MIRROR_OFFSETS
            .into_iter()
            .zip([(4, pid), (8, ROOT), (8, 9), (8, 0)])
    {
        put(
            &mut mem,
            KERNEL_DATA + offset + pid * width,
            &value.to_le_bytes()[..width as usize],
        );
    }
    let va = reader.loop_symbol.va;
    let (first, second) = (ROOT + PAGE, ROOT + 2 * PAGE);
    let block = BLOCK | (1 << 53) | (1 << 10) | (3 << 8) | (1 << 6) | 1;
    for (table, shift, entry) in [
        (ROOT, 39, first | 3),
        (first, 30, second | 3),
        (second, 21, block),
    ] {
        put(
            &mut mem,
            table + ((va >> shift) & 511) * 8,
            &entry.to_le_bytes(),
        );
    }
    let parent = reader.parent_symbol.as_ref().unwrap().va;
    put(
        &mut mem,
        BLOCK + (parent & 0x1f_ffff),
        &libos_common::input_parent_service_diagnostic::Memory::new().snapshot(),
    );
    let pa = BLOCK + (va & 0x1f_ffff);
    put(
        &mut mem,
        pa,
        &libos_common::orchestrator_loop_observation::Memory::new().snapshot(),
    );
    (reader, mem, pa, orchestrator)
}

#[test]
fn orchestrator_loop_reader_finds_the_embedded_image_and_reads_pid1() {
    use libos_common::orchestrator_loop_observation as o;
    let (reader, mut mem, pa, orchestrator) = loop_model();
    assert_eq!(
        reader.bindings()["orchestrator_elf_sha256"],
        hex::encode(Sha256::digest(&orchestrator))
    );
    assert!(reader.parent_symbol.is_some());
    let live = o::Memory::new();
    live.pass();
    live.stage(o::Stage::Lifecycle);
    live.wait_entered();
    put(&mut mem, pa, &live.snapshot());
    let mut calls = 0;
    let mut bytes = 0;
    let mut loop_reads = Vec::new();
    let got = reader
        .read(|at, b| {
            calls += 1;
            bytes += b.len();
            if (pa..pa + o::BYTES as u64).contains(&at) {
                loop_reads.push((at, b.len()));
            }
            read(&mem, at, b)
        })
        .unwrap();
    let sequence_pa = pa + o::SEQUENCE_BYTE_OFFSET as u64;
    assert_eq!(loop_reads.first(), Some(&(sequence_pa, 8)));
    assert_eq!(loop_reads.last(), Some(&(sequence_pa, 8)));
    assert_eq!(
        loop_reads.iter().map(|(_, n)| n).sum::<usize>(),
        o::BYTES + 16
    );
    assert_eq!((got.read_calls, got.read_bytes), (calls, bytes));
    assert!(calls <= MAX_READ_CALLS && bytes <= MAX_READ_BYTES);
    assert_eq!((got.identity.full_pid, got.identity.root), (1, 0x41000000));
    let observed = got.loop_observation.unwrap();
    assert_eq!(
        (observed.passes, observed.lifecycle, observed.wait_enter),
        (1, 1, 1)
    );
    assert_eq!(observed.stage, Some(o::Stage::WaitEntered));
    assert_eq!(got.loop_bytes, live.snapshot());
    assert_eq!(
        got.parent_bytes.unwrap(),
        libos_common::input_parent_service_diagnostic::Memory::new().snapshot()
    );
    // A writing record keeps its raw bytes and reports why it did not decode.
    put(&mut mem, pa + 16, &1u64.to_le_bytes());
    let got = reader.read(|at, b| read(&mem, at, b)).unwrap();
    assert_eq!(got.loop_observation, Err("ORCHESTRATOR_LOOP_WRITING"));
    assert_eq!(got.loop_bytes[16], 1);
}

#[test]
fn orchestrator_loop_reader_rejects_torn_body_and_sequence_without_retry() {
    use libos_common::orchestrator_loop_observation as o;
    for defect in 0..4 {
        let (reader, mut mem, pa, _) = loop_model();
        let sequence_pa = pa + o::SEQUENCE_BYTE_OFFSET as u64;
        if defect == 2 {
            put(&mut mem, sequence_pa, &1u64.to_le_bytes());
        }
        let mut sequence_reads = 0;
        let mut body_reads = 0;
        let got = reader
            .read(|at, b| {
                read(&mem, at, b)?;
                if at == sequence_pa && b.len() == 8 {
                    sequence_reads += 1;
                    if defect == 2 && sequence_reads == 1 {
                        put(&mut mem, sequence_pa, &2u64.to_le_bytes());
                    }
                }
                if at == pa {
                    body_reads += 1;
                    match defect {
                        // A writer finishes after the copied body.
                        0 => put(&mut mem, sequence_pa, &2u64.to_le_bytes()),
                        // The body itself is from a different publication.
                        1 => p64(b, o::SEQUENCE_BYTE_OFFSET, 2),
                        // The writer was active before the body or starts after it.
                        2 => (),
                        _ => put(&mut mem, sequence_pa, &1u64.to_le_bytes()),
                    }
                }
                Ok(())
            })
            .unwrap();
        assert_eq!((sequence_reads, body_reads), (2, 1));
        assert_eq!(got.loop_bytes.len(), o::BYTES);
        assert_eq!(
            got.loop_observation,
            Err(if defect < 2 {
                "ORCHESTRATOR_LOOP_SEQUENCE_CHANGED"
            } else {
                "ORCHESTRATOR_LOOP_WRITING"
            }),
            "defect {defect}"
        );
    }
}

#[test]
fn embedded_elf_extent_rejects_stubs_wrong_table_sizes_and_truncation() {
    let image = elf_image(
        (0x100000, b"body"),
        (0x200000, b"data"),
        &[("sample", 0x200000, 4)],
    );
    assert_eq!(elf_extent(&image), Some(image.len()));
    for size in 0..64 {
        assert_eq!(elf_extent(&image[..size]), None);
    }
    for (field, correct) in [(54, 56), (58, 64)] {
        for size in [0, 1, 7, correct - 1, correct + 1, u16::MAX] {
            let mut altered = image.clone();
            p16(&mut altered, field, size);
            assert_eq!(elf_extent(&altered), None, "field {field}, size {size}");
        }
    }
    for field in [32, 40] {
        let mut altered = image.clone();
        p64(&mut altered, field, u64::MAX);
        assert_eq!(elf_extent(&altered), None);
    }
    assert_eq!(elf_extent(&image[..image.len() - 1]), None);
    let mut wrong_magic = image.clone();
    wrong_magic[0] = 0;
    assert_eq!(elf_extent(&wrong_magic), None);
}

#[test]
fn orchestrator_loop_comparison_requires_decoded_samples_and_exact_identity() {
    let first = serde_json::json!({"status":"read",
        "identity":{"full_pid":1,"root":0x41000000u64,"address_revision":9,"control":0},
        "loop":{"status":"decoded","passes":4}});
    let mut second = first.clone();
    second["loop"]["passes"] = 5.into();
    assert_eq!(
        orchestrator_loop_passes_advanced(&first, &first),
        Some(false)
    );
    assert_eq!(
        orchestrator_loop_passes_advanced(&first, &second),
        Some(true)
    );
    for field in ["full_pid", "root", "address_revision", "control"] {
        let mut changed = second.clone();
        changed["identity"][field] = (changed["identity"][field].as_u64().unwrap() + 1).into();
        assert_eq!(orchestrator_loop_passes_advanced(&first, &changed), None);
        changed["identity"][field] = serde_json::Value::Null;
        let mut also_missing = first.clone();
        also_missing["identity"][field] = serde_json::Value::Null;
        assert_eq!(
            orchestrator_loop_passes_advanced(&also_missing, &changed),
            None
        );
    }
    for field in ["status", "loop"] {
        let mut invalid = first.clone();
        invalid[field] = serde_json::Value::Null;
        assert_eq!(orchestrator_loop_passes_advanced(&invalid, &second), None);
        assert_eq!(orchestrator_loop_passes_advanced(&second, &invalid), None);
    }
    let mut invalid = first.clone();
    invalid["loop"]["status"] = "invalid".into();
    assert_eq!(orchestrator_loop_passes_advanced(&invalid, &second), None);
    invalid = first.clone();
    invalid["loop"]["passes"] = serde_json::Value::Null;
    assert_eq!(orchestrator_loop_passes_advanced(&invalid, &second), None);
}
