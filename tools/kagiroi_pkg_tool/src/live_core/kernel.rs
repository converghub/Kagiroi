//! New code for a Kernel that keeps running (`abi::kernel_code`).
//!
//! The same as for the desktop, with what a Kernel has beside its statics:
//! the marks its linker script sets, which describe the started image and
//! stay as they were, and the few instructions cores sleep in, which the
//! Kernel knows by their address.

use super::elf::Elf;
use super::{
    KEPT, compared, kept_input, no_other_sections, pair, pattern, section, started, statics,
};
use abi::kernel_code::{BLOCK, Head, PAGE, REGION_BYTES, SLOT_BYTES, SLOTS, Segment};
use anyhow::{Context, Result, ensure};
use sha2::{Digest as _, Sha256};
use std::fmt::Write as _;
use std::path::Path;

/// The sections with statics.
const HELD: [&str; 3] = [".data", ".kagiroi_boot_archive_extent", ".bss"];
const PROBE: &str = "kagiroi_live_probe_v1";
const VECTORS: &str = "__vector_table";
const REGION: &str = "__kagiroi_live_code";
/// Where cores sleep, and the marks around it.
const SLEEP: (&str, [&str; 2]) = (
    ".text.secondary_idle_loop",
    [
        "__kagiroi_secondary_idle_loop_begin",
        "__kagiroi_secondary_idle_loop_end",
    ],
);
/// What the started Kernel's linker script says about the image.
pub(super) const MARKS: [&str; 12] = [
    "__kernel_exec_start",
    "__kernel_exec_end",
    "__kernel_image_end",
    "__bss_start",
    "__bss_end",
    "__el1_stacks_start",
    "__el1_stacks_end",
    "__boot_stack_start",
    "__boot_stack_end",
    "__kagiroi_guest_rootfs",
    "__kagiroi_guest_rootfs_end",
    REGION,
];

fn mark(elf: &Elf, name: &str) -> Result<u64> {
    elf.symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .map(|symbol| symbol.address)
        .with_context(|| format!("カーネルに {name} が無い"))
}

/// The linker script for new code in slot number `slot`.
pub fn script(base: &Path, slot: usize) -> Result<String> {
    ensure!(slot < SLOTS, "{slot} 番の場所は無い");
    let base = started(base)?;
    let region = mark(&base, REGION).unwrap_or(0);
    ensure!(
        region != 0,
        "このカーネルは、動かしたままの更新に対応していない"
    );
    let start = region + slot as u64 * SLOT_BYTES;
    let kept = statics(&base, &HELD);
    let (first, last) = (
        kept.first().context("静的変数が無い")?,
        kept.last().context("静的変数が無い")?,
    );
    let mut out = String::from(
        "PHDRS { text PT_LOAD FLAGS(5); rodata PT_LOAD FLAGS(4); data PT_LOAD FLAGS(6); kept PT_NULL; }\n",
    );
    let _ = writeln!(out, "ENTRY({PROBE})");
    for name in MARKS {
        let _ = writeln!(out, "{name} = {:#x};", mark(&base, name)?);
    }
    let _ = write!(
        out,
        "SECTIONS {{
  .kept_code {:#x} (NOLOAD) : {{ *({}) }} :kept
  .kept {:#x} (NOLOAD) : {{
",
        mark(&base, SLEEP.1[0])?,
        SLEEP.0,
        first.address & !(PAGE as u64 - 1)
    );
    for one in &kept {
        let section = &base.sections[one.section].name;
        let _ = write!(out, "    . = MAX(., {:#x}); *(", one.address);
        match (section.as_str(), pattern(one.symbol).as_str()) {
            // Sections of their own, not named after the static.
            (_, "KAGIROI_IMAGE_REPLACEMENT_OBSERVER_V1") => {
                out.push_str(".data.kagiroi_image_replacement_observer");
            }
            (".data" | ".bss", name) => kept_input(&mut out, name),
            (own, _) => out.push_str(own),
        }
        out.push_str(")\n");
    }
    let _ = write!(
        out,
        "    . = MAX(., {:#x});
  }} :kept
  . = {start:#x};
  .text : {{
    KEEP(*(.vectors))
    *(.text .text.* .kagiroi_live_body .kagiroi_live_body.* .kagiroi_resume .kagiroi_handoff)
  }} :text
  .rodata ALIGN(2M) : {{ *(.rodata .rodata.*) }} :rodata
  .data ALIGN(2M) : {{ QUAD(0) *(.data .data.*) *(.got .got.*) }} :data
  .bss : {{ *(.bss .bss.*) *(COMMON) }} :data
  /DISCARD/ : {{ *(.eh_frame*) *(.note*) *(.comment) }}
}}
",
        last.address + last.size
    );
    Ok(out)
}

/// The file the running Kernel takes, without its signature.
pub fn pack(base: &Path, live: &Path) -> Result<super::Report> {
    let (base, live) = pair(base, live)?;
    let mut report = compared(&base, &live, &HELD)?;
    for name in SLEEP.1 {
        ensure!(
            mark(&base, name)? == mark(&live, name)?,
            "{name} が動いた: 眠っている CPU を見分けられなくなる"
        );
    }
    report.bytes = file(&base, &live)?;
    Ok(report)
}

fn file(base: &Elf, live: &Elf) -> Result<Vec<u8>> {
    no_other_sections(live, &[KEPT, ".kept_code"])?;
    let mut started_hash = Sha256::new();
    let mut started = [(0, 0); 2];
    for (range, name) in started.iter_mut().zip([".text", ".vectors"]) {
        *range = section(base, name)?;
        started_hash.update(base.content(base.section(name).context("区画が無い")?));
    }
    let (text, rodata) = (section(live, ".text")?, section(live, ".rodata")?);
    let data = section(live, ".data")?;
    let end = section(live, ".bss").map_or(data.0 + data.1, |(start, size)| start + size);
    let mut contents = Vec::new();
    for name in [".text", ".rodata", ".data"] {
        contents.extend_from_slice(live.content(live.section(name).context("区画が無い")?));
        contents.resize(contents.len().next_multiple_of(PAGE), 0);
    }
    let segment = |(address, file): (u64, u64), size| Segment {
        address,
        file,
        size,
    };
    let head = Head {
        vectors: mark(live, VECTORS)?,
        probe: mark(live, PROBE)?,
        started,
        started_digest: started_hash.finalize().into(),
        segments: [
            segment(text, text.1),
            segment(rodata, rodata.1),
            segment(data, end - data.0),
        ],
        contents: Sha256::digest(&contents).into(),
    };
    let region = mark(base, REGION)?;
    ensure!(
        region.is_multiple_of(BLOCK) && region + REGION_BYTES <= 1 << 31,
        "場所が範囲の外にある"
    );
    ensure!(
        head.slot(region).is_some(),
        "新しいカーネルのコードが 1 つ分の場所に収まらない（{} MiB まで）: {head:x?}",
        SLOT_BYTES >> 20
    );
    ensure!(
        head.file_bytes() == (PAGE + contents.len()) as u64,
        "ファイルの長さが合わない"
    );
    let mut page = [0; PAGE];
    head.encode(&mut page);
    let mut bytes = page.to_vec();
    bytes.append(&mut contents);
    Ok(bytes)
}
