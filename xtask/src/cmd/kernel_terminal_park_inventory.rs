//! Sealed-ELF guard for the unified stop record: a terminal park (a `wfi` or
//! `wfe` closed by a short unconditional back edge, or a self-branch `b .`) may
//! exist only inside the stop primitive, the fixed idle entry and the
//! documented asm parks that run before any record can be written. Any other
//! site fails the AArch64 Kernel build. Diagnostic gate, not acceptance.
use super::aarch64_exception_return_inventory::VerifiedKernelElfV1;
use crate::paths::out_paths;
use anyhow::{Context, Result, bail};
use kagiroi_artifact_stream_host::stop_verdict::{approximate_symbol_path, function_symbols};
use object::{Object, ObjectSection, SectionFlags};
use serde_json::json;
use std::fs;
use std::path::PathBuf;

const SCHEMA: &str = "kagiroi.aarch64.terminal_park_inventory.v1";
const ARTIFACT_DIRECTORY: &str = "review/kernel-terminal-park-inventory-v1";
const WFI: u32 = 0xd503_207f;
const WFE: u32 = 0xd503_205f;
const B_SELF: u32 = 0x1400_0000;
/// A back edge longer than this is a loop with other work, not a park.
const PARK_BACK_EDGE_BYTES: u64 = 16;

/// (symbol or readable path prefix, why it may park).
pub(crate) const ALLOWED_PARKS: [(&str, &str); 5] = [
    ("kagiroi_kernel::stop::", "single stop primitive park"),
    ("__kagiroi_secondary_idle_loop", "fixed idle entry"),
    (
        "__kagiroi_el1_fatal_unavailable_v1",
        "EL1 fatal vector park before a stack or slot exists",
    ),
    (
        "__aarch64_secondary_entry",
        "secondary entry park before a stack exists",
    ),
    ("_start", "boot entry after the non-returning Kernel entry"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParkSiteV1 {
    pub address: u64,
    pub kind: &'static str,
    pub symbol: Option<String>,
    pub allowed_by: Option<&'static str>,
}

fn allowed(symbol: &str) -> Option<&'static str> {
    let path = approximate_symbol_path(symbol);
    ALLOWED_PARKS.iter().find_map(|(name, reason)| {
        (symbol == *name || symbol.starts_with(&format!("{name}_")) || path.starts_with(name))
            .then_some(*reason)
    })
}

/// Every terminal park in the executable sections of an AArch64 ELF.
pub(crate) fn inspect(elf: &[u8]) -> Result<Vec<ParkSiteV1>> {
    let file = object::File::parse(elf).context("parse AArch64 Kernel ELF")?;
    let symbols = function_symbols(elf)?;
    let mut sites = Vec::new();
    for section in file.sections() {
        let SectionFlags::Elf { sh_flags } = section.flags() else {
            continue;
        };
        if sh_flags & u64::from(object::elf::SHF_EXECINSTR) == 0 {
            continue;
        }
        sites.extend(scan(section.address(), section.data()?, &symbols));
    }
    Ok(sites)
}

/// Terminal parks in one executable range; `symbols` is sorted by address.
fn scan(base: u64, code: &[u8], symbols: &[(u64, u64, String)]) -> Vec<ParkSiteV1> {
    let containing = |address: u64| {
        let index = symbols.partition_point(|(start, _, _)| *start <= address);
        symbols[..index]
            .iter()
            .rev()
            .find(|(start, size, _)| *size == 0 || address < start + size)
            .map(|(_, _, name)| name.clone())
    };
    let words: Vec<u32> = code
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect();
    let mut sites = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let address = base + index as u64 * 4;
        let kind = if *word == B_SELF {
            Some("self_branch")
        } else if *word == WFI || *word == WFE {
            words[index + 1..words.len().min(index + 4)]
                .iter()
                .enumerate()
                .find_map(|(offset, next)| {
                    if next >> 26 != 0b000101 {
                        return None;
                    }
                    let imm = i64::from(((next & 0x03ff_ffff) << 6) as i32 >> 6) * 4;
                    let branch = address + (offset as u64 + 1) * 4;
                    let target = branch.wrapping_add_signed(imm);
                    (target <= address && address - target <= PARK_BACK_EDGE_BYTES)
                        .then_some("wait_back_edge")
                })
        } else {
            None
        };
        if let Some(kind) = kind {
            let symbol = containing(address);
            let allowed_by = symbol.as_deref().and_then(allowed);
            sites.push(ParkSiteV1 {
                address,
                kind,
                symbol,
                allowed_by,
            });
        }
    }
    sites
}

fn artifact_path(profile: &str) -> PathBuf {
    out_paths::resolve_out_dir()
        .join(ARTIFACT_DIRECTORY)
        .join(format!("aarch64-{profile}.json"))
}

/// Runs on every AArch64 Kernel build beside the exception-return inventory.
pub(super) fn verify_built(elf: &VerifiedKernelElfV1, profile: &str) -> Result<PathBuf> {
    let sites = inspect(elf.bytes())?;
    let rejected: Vec<_> = sites
        .iter()
        .filter(|site| site.allowed_by.is_none())
        .collect();
    let artifact = artifact_path(profile);
    if let Some(parent) = artifact.parent() {
        fs::create_dir_all(parent)?;
    }
    let report = json!({
        "schema": SCHEMA,
        "elf": elf.path().display().to_string(),
        "elf_sha256": elf.sha256(),
        "profile": profile,
        "allowed": ALLOWED_PARKS.iter().map(|(name, reason)| json!({"symbol": name, "reason": reason})).collect::<Vec<_>>(),
        "sites": sites.iter().map(|site| json!({
            "address": format!("{:#x}", site.address),
            "kind": site.kind,
            "symbol": site.symbol,
            "path": site.symbol.as_deref().map(approximate_symbol_path),
            "allowed_by": site.allowed_by,
        })).collect::<Vec<_>>(),
        "rejected": rejected.len(),
        "status": if rejected.is_empty() { "pass" } else { "fail" },
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    });
    fs::write(&artifact, serde_json::to_vec_pretty(&report)?)?;
    if !rejected.is_empty() {
        bail!(
            "KERNEL_TERMINAL_PARK_OUTSIDE_STOP_PRIMITIVE: {} site(s); artifact={}",
            rejected.len(),
            artifact.display()
        );
    }
    Ok(artifact)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_aarch64_branch(from: u64, to: u64) -> u32 {
        let delta = ((to as i64 - from as i64) / 4) as i32 as u32 & 0x03ff_ffff;
        0x1400_0000 | delta
    }

    #[test]
    fn parks_inside_the_stop_primitive_and_idle_entry_pass_and_any_other_fails() {
        let nop = 0xd503_201f;
        let code = [
            WFI,
            encode_aarch64_branch(4, 0), // stop primitive park
            WFI,
            encode_aarch64_branch(12, 8), // idle entry
            nop,
            WFI,
            nop,
            encode_aarch64_branch(28, 20), // foreign park with a short body
            nop,
            WFI,
            nop,
            nop,
            nop,
            nop,
            encode_aarch64_branch(56, 32), // long loop: not a park
            B_SELF,                        // foreign self-branch
            WFE,
            encode_aarch64_branch(68, 64), // foreign event-wait park
        ];
        let bytes: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
        let symbols = [
            (0, 8, "_RNvNtCs1_14kagiroi_kernel4stop16kernel_stop_with"),
            (8, 8, "__kagiroi_secondary_idle_loop"),
            (16, 56, "_RNvNtCs1_14kagiroi_kernel4proc9fail_stop"),
        ]
        .map(|(start, size, name)| (start, size, name.to_owned()));
        let sites = scan(0, &bytes, &symbols);
        let summary: Vec<_> = sites
            .iter()
            .map(|site| (site.address, site.kind, site.allowed_by.is_some()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (0, "wait_back_edge", true),
                (8, "wait_back_edge", true),
                (20, "wait_back_edge", false),
                (60, "self_branch", false),
                (64, "wait_back_edge", false),
            ]
        );
        assert_eq!(
            sites[2].symbol.as_deref(),
            Some("_RNvNtCs1_14kagiroi_kernel4proc9fail_stop")
        );
    }

    #[test]
    fn allowlist_matches_exact_asm_labels_and_stop_module_paths_only() {
        assert!(allowed("__kagiroi_secondary_idle_loop_begin").is_some());
        assert!(allowed("__kagiroi_el1_fatal_unavailable_v1").is_some());
        assert!(allowed("_RNvNtNtCs4_14kagiroi_kernel4stop4arch4park").is_some());
        assert!(allowed("_RNvNtCs4_14kagiroi_kernel5sched4idle").is_none());
        assert!(allowed("_start_secondary_copy").is_some());
        assert!(allowed("__kagiroi_secondary").is_none());
    }
}
