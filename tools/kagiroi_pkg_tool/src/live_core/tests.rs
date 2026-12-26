use super::*;

/// A small ELF: sections (name, address, size) and symbols (name, address,
/// size, kind, section, 0 for a mark without one).
fn small_elf(sections: &[(&str, u64, u64)], symbols: &[(&str, u64, u64, u8, u16)]) -> Vec<u8> {
    let mut names = vec![0u8];
    let mut name = |text: &str| {
        let at = names.len() as u32;
        names.extend_from_slice(text.as_bytes());
        names.push(0);
        at
    };
    let mut table = vec![0u8; 24];
    for &(text, address, size, kind, section) in symbols {
        table.extend_from_slice(&name(text).to_le_bytes());
        table.extend_from_slice(&[kind, 0]);
        let section = if section == 0 { 0xfff1 } else { section };
        table.extend_from_slice(&section.to_le_bytes());
        table.extend_from_slice(&address.to_le_bytes());
        table.extend_from_slice(&size.to_le_bytes());
    }
    let count = sections.len() as u32 + 3;
    // name, kind, address, offset, size, link
    let mut rows = vec![(0, 0u32, 0, 0, 0, 0)];
    for &(text, address, size) in sections {
        rows.push((name(text), 8, address, 0, size, 0));
    }
    rows.push((0, 2, 0, 64, table.len() as u64, count - 1));
    rows.push((0, 3, 0, 64 + table.len() as u64, names.len() as u64, 0));
    let mut out = b"\x7fELF\x02\x01\x01".to_vec();
    out.resize(64, 0);
    out.extend_from_slice(&table);
    out.extend_from_slice(&names);
    let rows_at = out.len() as u64;
    out[0x28..0x30].copy_from_slice(&rows_at.to_le_bytes());
    for (at, value) in [(0x3a, 64), (0x3c, count as u16), (0x3e, count as u16 - 1)] {
        out[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    for (name, kind, address, offset, size, link) in rows {
        let start = out.len();
        out.extend_from_slice(&u32::to_le_bytes(name));
        out.extend_from_slice(&u32::to_le_bytes(kind));
        for value in [0, address, offset, size] {
            out.extend_from_slice(&u64::to_le_bytes(value));
        }
        out.extend_from_slice(&u32::to_le_bytes(link));
        out.resize(start + 64, 0);
    }
    out
}

fn written(bytes: &[u8]) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), bytes).unwrap();
    file
}

const LOCK: &str = "_RNvNtCs1A2b_14kagiroi_kernel3irq4LOCK";

/// A started Kernel whose room for new code begins at `region`.
fn started_kernel(region: u64) -> Vec<u8> {
    let marks = kernel::MARKS.map(|name| match name {
        "__kagiroi_live_code" => (name, region, 0, 0, 0),
        _ => (name, 0x4008_0000, 0, 0, 0),
    });
    let idle = ("__kagiroi_secondary_idle_loop_begin", 0x4008_5678, 0, 0, 1);
    let lock = (LOCK, 0x4100_0010, 8, 1, 2);
    small_elf(
        &[
            (".text", 0x4008_0000, 0x1_0000),
            (".bss", 0x4100_0000, 0x1000),
        ],
        &[&marks[..], &[idle, lock]].concat(),
    )
}

#[test]
fn a_kernels_new_code_keeps_its_statics_and_gets_a_place_of_its_own() {
    let base = written(&started_kernel(0x5f00_0000));
    let text = kernel::script(base.path(), 2).unwrap();
    assert!(text.contains(". = 0x61000000;"), "{text}");
    assert!(text.contains(". = MAX(., 0x41000010); *(.data._RNvNtCs*_14kagiroi_kernel3irq4LOCK "));
    assert!(text.contains(".kept_code 0x40085678 (NOLOAD)"));
    assert!(text.contains("__kernel_exec_start = 0x40080000;"));
    assert!(kernel::script(base.path(), 6).is_err());
    let none = written(&started_kernel(0));
    let why = kernel::script(none.path(), 0).unwrap_err().to_string();
    assert!(why.contains("対応していない"), "{why}");
}

/// Its own addresses are those of the version that ran when it was made.
#[test]
fn a_version_made_to_go_on_is_no_base_for_another() {
    let live = written(&small_elf(
        &[(".kept", 0x20_0000, 16)],
        &[("A", 0x20_0000, 8, 1, 1)],
    ));
    for why in [
        desktop::script(live.path(), 0x1000_0000, &[]).unwrap_err(),
        kernel::script(live.path(), 0).unwrap_err(),
    ] {
        assert!(why.to_string().contains("起動した版ではなく"), "{why}");
    }
}
