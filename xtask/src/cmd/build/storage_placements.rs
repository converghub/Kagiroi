//! Verify actual loadable guest image placements for the standard storage
//! profile. The compiler-unit/dep-info proof is a separate requirement.
use super::*;
use anyhow::ensure;
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol, SectionFlags, SegmentFlags};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::io::{Seek, SeekFrom};

use super::storage_units::{DISPLAY_CHILDREN, ORCHESTRATOR_CHILDREN};

fn digest(bytes: &[u8]) -> Result<String> {
    let mut hash = HostSha256::new("STORAGE_GUEST_IMAGE")?;
    hash.update(bytes)?;
    Ok(hex::encode(hash.finalize()?))
}

pub(crate) fn find_bytes(data: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || data.len() < needle.len() {
        return None;
    }
    // SAFETY: memmem reads the two live slices and returns null or a
    // pointer into the first. This module is only built on macOS/Linux.
    let ptr = unsafe {
        libc::memmem(
            data.as_ptr().cast(),
            data.len(),
            needle.as_ptr().cast(),
            needle.len(),
        )
    };
    (!ptr.is_null()).then(|| ptr as usize - data.as_ptr() as usize)
}

fn placement(
    parent: &[u8],
    needle: &[u8],
    size: usize,
    verify: impl Fn(&[u8]) -> Result<bool>,
) -> Result<Option<u64>> {
    ensure!(
        !needle.is_empty() && size >= needle.len(),
        "GUEST_IMAGE_PLACEMENT_EMPTY"
    );
    let elf = object::File::parse(parent)?;
    ensure!(
        elf.is_little_endian() && elf.architecture() == object::Architecture::Aarch64,
        "GUEST_IMAGE_CONTAINER_ABI_INVALID"
    );
    let mut result = None;
    for segment in elf.segments() {
        let data = segment.data()?;
        let mut start = 0;
        while let Some(tail) = data.get(start..).filter(|s| s.len() >= needle.len()) {
            let Some(index) = find_bytes(tail, needle) else {
                break;
            };
            let relative = start + index;
            if let Some(contents) = relative
                .checked_add(size)
                .and_then(|end| data.get(relative..end))
                && verify(contents)?
            {
                let offset = segment
                    .file_range()
                    .0
                    .checked_add(relative as u64)
                    .context("GUEST_IMAGE_ADDRESS_OVERFLOW")?;
                ensure!(
                    result.replace(offset).is_none(),
                    "GUEST_IMAGE_PLACEMENT_AMBIGUOUS"
                );
            }
            start = relative + 1;
        }
    }
    Ok(result)
}

fn loadable_offset(parent: &[u8], image: &[u8]) -> Result<u64> {
    placement(parent, image, image.len(), |_| Ok(true))?.context("GUEST_IMAGE_PLACEMENT_MISSING")
}

fn display_slot(display: &[u8], program: &str, kex: &[u8]) -> Result<Option<u64>> {
    let slot = placement(display, kex, kex.len(), |_| Ok(true))?;
    ensure!(
        slot.is_some() == DISPLAY_CHILDREN.contains(&program),
        "GUEST_IMAGE_DISPLAY_PLACEMENT_MISMATCH: {program}"
    );
    Ok(slot)
}

const LINKED_BOOT_STORE: &str = ".kagiroi_linux_compat_archive";
const NATIVE_BOOT_STORE: &str = ".kagiroi_guest_rootfs";

fn boot_store_location(kernel: &[u8], size: u64) -> Result<(&'static str, u64, u64)> {
    use object::elf::{PF_R, SHF_ALLOC, SHF_EXECINSTR, SHF_WRITE};
    let elf = object::File::parse(kernel)?;
    ensure!(
        size != 0 && elf.is_little_endian() && elf.architecture() == object::Architecture::Aarch64,
        "GUEST_IMAGE_ROOTFS_CONTAINER_INVALID"
    );
    let mut found = None;
    for section in elf.sections().filter(|section| section.size() != 0) {
        let name = match section.name()? {
            LINKED_BOOT_STORE => LINKED_BOOT_STORE,
            NATIVE_BOOT_STORE => NATIVE_BOOT_STORE,
            _ => continue,
        };
        let (offset, bytes) = section
            .file_range()
            .context("GUEST_IMAGE_ROOTFS_NOT_FILE_BACKED")?;
        ensure!(
            section.size() == size
                && bytes == size
                && section.address().is_multiple_of(4096)
                && matches!(section.flags(), SectionFlags::Elf { sh_flags }
                    if sh_flags & u64::from(SHF_ALLOC | SHF_EXECINSTR | SHF_WRITE) == u64::from(SHF_ALLOC)),
            "GUEST_IMAGE_ROOTFS_SECTION_INVALID"
        );
        let addr = section.address();
        let end = addr
            .checked_add(size)
            .context("GUEST_IMAGE_ADDRESS_OVERFLOW")?;
        // An exact single non-executable read-only PT_LOAD must provide the
        // bytes at that address. A section header alone carries no custody.
        // Reject any second segment that overlaps even part of the extent.
        let mut owner = false;
        for segment in elf.segments() {
            let va = segment.address();
            let limit = va
                .checked_add(segment.size())
                .context("GUEST_IMAGE_ADDRESS_OVERFLOW")?;
            if addr >= limit || end <= va {
                continue;
            }
            let (begin, filesz) = segment.file_range();
            ensure!(
                !owner
                    && va <= addr
                    && end <= limit
                    && matches!(segment.flags(), SegmentFlags::Elf { p_flags } if p_flags == PF_R)
                    && addr - va <= filesz
                    && size <= filesz - (addr - va)
                    && begin.checked_add(addr - va) == Some(offset),
                "GUEST_IMAGE_ROOTFS_LOAD_INVALID"
            );
            owner = true;
        }
        ensure!(owner, "GUEST_IMAGE_ROOTFS_NOT_LOADED");
        ensure!(
            found.replace((name, offset, addr)).is_none(),
            "GUEST_IMAGE_ROOTFS_PLACEMENT_AMBIGUOUS"
        );
    }
    found.context("GUEST_IMAGE_ROOTFS_PLACEMENT_MISSING")
}

fn rootfs_placement<'a>(
    kernel: &'a [u8],
    raw_sha256: Option<&str>,
) -> Result<(Value, Cow<'a, [u8]>)> {
    use crate::util::boot_archive::RawArchive;

    let expected = env::var(BROKER_EXTERNAL_COMPILE_INPUT_SHA256)?;
    let path = compat_rootfs_compile_input_path(
        &workspace_root(),
        env::var_os(BROKER_EXTERNAL_COMPILE_INPUT_PATH).as_deref(),
    )?;
    validate_external_compile_input_projection(&path, &expected)?;
    let size = fs::metadata(path)?.len();

    let (section, offset, address, parent, bytes) =
        if let Some(extent) = RawArchive::from_elf(&object::File::parse(kernel)?)? {
            ensure!(
                extent.contract.len == size
                    && format!("sha256:{}", hex::encode(extent.contract.sha256)) == expected,
                "GUEST_IMAGE_BOOT_ARCHIVE_CONTRACT_MISMATCH"
            );
            let raw = out_paths::resolve_images_dir().join("uefi-aarch64.bin");
            let expected_raw = raw_sha256.context("GUEST_IMAGE_RAW_ARCHIVE_BINDING_MISSING")?;
            ensure!(
                sha256_file_hex(&raw)? == expected_raw,
                "GUEST_IMAGE_BOOT_RAW_MISMATCH"
            );
            let mut image = fs::File::open(raw)?;
            image.seek(SeekFrom::Start(extent.offset))?;
            let mut bytes = vec![0; usize::try_from(size)?];
            image.read_exact(&mut bytes)?;
            (
                NATIVE_BOOT_STORE,
                extent.offset,
                extent.address,
                "uefi-aarch64.bin",
                Cow::Owned(bytes),
            )
        } else {
            let (section, offset, address) = boot_store_location(kernel, size)?;
            let first = usize::try_from(offset)?;
            let end = usize::try_from(
                offset
                    .checked_add(size)
                    .context("GUEST_IMAGE_ADDRESS_OVERFLOW")?,
            )?;
            let bytes = kernel
                .get(first..end)
                .context("GUEST_IMAGE_ROOTFS_OUT_OF_FILE")?;
            (
                section,
                offset,
                address,
                "kagiroi_kernel",
                Cow::Borrowed(bytes),
            )
        };
    ensure!(
        format!("sha256:{}", digest(&bytes)?) == expected,
        "GUEST_IMAGE_ROOTFS_DIGEST_MISMATCH"
    );
    Ok((
        json!({
            "parent": parent,
            "role": "linux_compat_boot_store",
            "producer": "linux_compat",
            "section": section,
            "address": address,
            "sha256": expected,
            "offset": offset,
            "size": size
        }),
        bytes,
    ))
}

fn address_offset(elf: &object::File<'_>, address: u64, size: u64) -> Result<usize> {
    let end = address
        .checked_add(size)
        .context("GUEST_IMAGE_ADDRESS_OVERFLOW")?;
    let mut result = None;
    for segment in elf.segments() {
        let (offset, len) = segment.file_range();
        if address >= segment.address()
            && segment
                .address()
                .checked_add(len)
                .is_some_and(|limit| end <= limit)
        {
            let file_offset = offset
                .checked_add(address - segment.address())
                .and_then(|v| usize::try_from(v).ok())
                .context("GUEST_IMAGE_ADDRESS_OVERFLOW")?;
            ensure!(
                result.replace(file_offset).is_none(),
                "GUEST_IMAGE_ADDRESS_AMBIGUOUS"
            );
        }
    }
    result.context("GUEST_IMAGE_ADDRESS_NOT_LOADED")
}

fn orchestrator_slot_suffix(program: &str) -> String {
    let name = format!("{}_KEX", program.to_ascii_uppercase());
    // The large DisplayOS image is compiled in its own crate and imported
    // by spawn_server. The other bootstrap slots are defined in that module.
    let owner = if program == "displayos" {
        "26orchestratoros_display_kex"
    } else {
        "14orchestratoros12spawn_server"
    };
    format!("{owner}{}{name}", name.len())
}

/// Resolve the named slice, retaining both file offsets for a consumer
/// which must distinguish identical KEX copies in nested services.
pub(crate) fn orchestrator_image<'a>(
    source: &[u8],
    embedded: &'a [u8],
    program: &str,
) -> Result<(usize, usize, &'a [u8])> {
    let elf = object::File::parse(source)?;
    let suffix = orchestrator_slot_suffix(program);
    let mut symbols = elf.symbols().filter(|s| {
        s.is_definition() && s.size() == 16 && s.name().is_ok_and(|n| n.ends_with(&suffix))
    });
    let symbol = symbols
        .next()
        .context("GUEST_IMAGE_ORCHESTRATOR_SLOT_MISSING")?;
    ensure!(
        symbols.next().is_none(),
        "GUEST_IMAGE_ORCHESTRATOR_SLOT_AMBIGUOUS"
    );
    let stripped = object::File::parse(embedded)?;
    let slot = address_offset(&stripped, symbol.address(), 16)?;
    let reference = slot
        .checked_add(16)
        .and_then(|end| embedded.get(slot..end))
        .context("GUEST_IMAGE_ORCHESTRATOR_SLOT_TRUNCATED")?;
    let address = u64::from_le_bytes(reference[..8].try_into()?);
    let size = u64::from_le_bytes(reference[8..].try_into()?);
    let offset = address_offset(&stripped, address, size)?;
    let image = offset
        .checked_add(usize::try_from(size)?)
        .and_then(|end| embedded.get(offset..end))
        .context("GUEST_IMAGE_ORCHESTRATOR_SLOT_BYTES")?;
    Ok((slot, offset, image))
}

fn orchestrator_slot(source: &[u8], embedded: &[u8], program: &str, kex: &[u8]) -> Result<u64> {
    let (_, offset, image) = orchestrator_image(source, embedded, program)?;
    ensure!(
        image.len() == kex.len(),
        "GUEST_IMAGE_ORCHESTRATOR_SLOT_LENGTH"
    );
    ensure!(image == kex, "GUEST_IMAGE_ORCHESTRATOR_SLOT_BYTES");
    Ok(offset as u64)
}

/// The build's --strip-debug projection can change ELF section-directory
/// metadata inside a mapped ELF header. Program headers and all executable
/// and data bytes must describe exactly the originating executable.
pub(super) fn same_load_image(original: &[u8], embedded: &[u8]) -> Result<()> {
    let source = object::File::parse(original)?;
    let target = object::File::parse(embedded)?;
    ensure!(
        source.architecture() == object::Architecture::Aarch64
            && target.architecture() == source.architecture()
            && target.is_little_endian()
            && source.is_little_endian()
            && target.entry() == source.entry()
            && target.kind() == source.kind(),
        "GUEST_IMAGE_ELF_ABI_MISMATCH"
    );
    let mut targets = target.segments();
    let mut count = 0;
    for from in source.segments() {
        let to = targets.next().context("GUEST_IMAGE_ELF_SEGMENTS_MISSING")?;
        ensure!(
            from.address() == to.address()
                && from.size() == to.size()
                && from.align() == to.align()
                && from.flags() == to.flags()
                && from.file_range() == to.file_range(),
            "GUEST_IMAGE_ELF_SEGMENT_MISMATCH"
        );
        let a = from.data()?;
        let b = to.data()?;
        let same = if from.file_range().0 == 0 && a.len() >= 64 && b.len() >= 64 {
            a[..40] == b[..40] && a[48..60] == b[48..60] && a[64..] == b[64..]
        } else {
            a == b
        };
        ensure!(same, "GUEST_IMAGE_ELF_BYTES_MISMATCH");
        count += 1;
    }
    ensure!(
        count > 0 && targets.next().is_none(),
        "GUEST_IMAGE_ELF_SEGMENTS_MISMATCH"
    );
    Ok(())
}

/// Follow the linked normal OrchestratorOS service slot into the loadable boot image.
pub(super) fn service_trial(kernel: &[u8], kex: &[u8]) -> Result<Value> {
    let binary = kernel_output_path(TargetArch::Aarch64, false);
    let source = fs::read(binary.with_file_name("orchestratoros"))?;
    let root =
        storage_units::embed_root_from_rule(&fs::read(binary.with_extension("d"))?, &binary)?;
    let embedded = fs::read(root.join("orchestratoros.elf"))?;
    same_load_image(&source, &embedded)?;
    let service_offset = orchestrator_slot(&source, &embedded, "diagnosticsos", kex)?;
    let kernel_offset = loadable_offset(kernel, &embedded)?;
    Ok(
        json!({"kernel_sha256":digest(kernel)?, "orchestrator_elf_sha256":digest(&embedded)?,
        "orchestrator_kernel_offset":kernel_offset, "service_offset_in_orchestrator":service_offset,
        "kex_sha256":digest(kex)?, "kex_bytes":kex.len()}),
    )
}

/// Bind the launched shared-page probe to its source and to the fixed GPU kernel.
pub(crate) fn dawn_shared_probe(kernel: &[u8]) -> Result<Value> {
    let arch = TargetArch::Aarch64;
    let binary = out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join("dev-fast");
    let program = "wayland_probe_xdg_toplevel";
    let source = workspace_root()
        .join("apps")
        .join(program)
        .join("src/main.rs");
    let depinfo = fs::read_to_string(binary.join(format!("{program}.d")))?;
    ensure!(
        depinfo.lines().next().is_some_and(|rule| rule
            .split_whitespace()
            .any(|input| Path::new(input) == source)),
        "DAWN_PROBE_COMPILER_INPUT_MISSING"
    );
    let projection = |name: &str| -> Result<(Vec<u8>, Vec<u8>)> {
        let path = binary.join(name);
        let elf = fs::read(&path)?;
        let (kex, _) = kex::signed_kex_projection(&path, &elf, arch, kex_stack_pages_for(name))?;
        Ok((elf, kex))
    };
    let (probe, probe_kex) = projection(program)?;
    let (display, display_kex) = projection("displayos")?;
    Ok(
        json!({"program":program,"source_sha256":digest(&fs::read(source)?)?,
        "elf_sha256":digest(&probe)?,"probe_kex_sha256":digest(&probe_kex)?,
        "probe_offset_in_display":loadable_offset(&display, &probe_kex)?,
        "display_elf_sha256":digest(&display)?,"display_kex_sha256":digest(&display_kex)?,
        "display_offset_in_kernel":loadable_offset(kernel, &display_kex)?,"kernel_sha256":digest(kernel)?}),
    )
}

pub(crate) fn record(kernel_step: &Value, origin: &str) -> Result<Value> {
    let source_generation = std::env::var(BROKER_SOURCE_GENERATION)?;
    validate_prefixed_sha256(BROKER_SOURCE_GENERATION, &source_generation)?;
    let arch = TargetArch::Aarch64;
    let binary_dir = out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join("dev-fast");
    let kernel = fs::read(out_paths::out_uefi_path(arch))?;
    let kernel_sha256 = digest(&kernel)?;
    ensure!(
        kernel_step["status"] == "succeeded" && kernel_step["kernel_elf_sha256"] == kernel_sha256,
        "GUEST_IMAGE_KERNEL_PROJECTION_MISMATCH"
    );
    let orchestrator = fs::read(binary_dir.join("orchestratoros"))?;
    let embed_dir = super::storage_units::kernel_embed_root(&kernel_sha256, origin)?;
    let embedded = fs::read(embed_dir.join("orchestratoros.elf"))?;
    same_load_image(&orchestrator, &embedded)?;
    let offset = loadable_offset(&kernel, &embedded)?;
    // The fixed initial-pair branch discards the two standalone boot choices;
    // these services enter the image through the verified KEX placements.
    for name in ["hello_world", "displayos"] {
        let compiled = fs::read(binary_dir.join(name))?;
        let candidate = fs::read(embed_dir.join(format!("{name}.elf")))?;
        same_load_image(&compiled, &candidate)?;
        ensure!(
            placement(&kernel, &candidate, candidate.len(), |_| Ok(true))?.is_none(),
            "GUEST_IMAGE_UNEXPECTED_INITIAL_ELF: {name}"
        );
    }
    let orchestrator_sha256 = digest(&orchestrator)?;
    let embedded_sha256 = digest(&embedded)?;
    let linux = fs::read(binary_dir.join("linux_compat_guest"))?;
    let linux_offset = loadable_offset(&kernel, &linux)?;
    let linux_sha256 = digest(&linux)?;
    let mut placements = vec![
        json!({"program":"orchestratoros","parent":"kagiroi_kernel","parent_sha256":kernel_sha256,"elf_sha256":orchestrator_sha256,"embedded_sha256":embedded_sha256,"offset":offset,"size":embedded.len(),"projection":"strip-debug-load-segments"}),
        json!({"program":"linux_compat_guest","parent":"kagiroi_kernel","parent_sha256":kernel_sha256,"elf_sha256":linux_sha256,"embedded_sha256":linux_sha256,"offset":linux_offset,"size":linux.len(),"projection":"exact-elf"}),
    ];
    let (rootfs, _) = rootfs_placement(&kernel, kernel_step["raw_kernel_sha256"].as_str())?;
    drop(kernel);
    drop(linux);

    let display = fs::read(binary_dir.join("displayos"))?;
    let display_sha256 = digest(&display)?;
    let programs = DISPLAY_CHILDREN
        .iter()
        .chain(ORCHESTRATOR_CHILDREN)
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    for program in programs {
        let path = binary_dir.join(program);
        let elf = fs::read(&path)?;
        let (kex, _) = kex::signed_kex_projection(&path, &elf, arch, kex_stack_pages_for(program))?;
        let published =
            fs::read(kex::kex_dir_for_build(arch, false).join(format!("{program}.kex")))?;
        ensure!(
            kex == published,
            "GUEST_IMAGE_KEX_PROJECTION_MISMATCH: {program}"
        );
        let elf_sha256 = digest(&elf)?;
        let kex_sha256 = digest(&kex)?;
        let display_slot = display_slot(&display, program, &kex)?;
        let orchestrator_slot = ORCHESTRATOR_CHILDREN
            .contains(&program)
            .then(|| orchestrator_slot(&orchestrator, &embedded, program, &kex))
            .transpose()
            .with_context(|| format!("orchestratoros requires {program}"))?;
        for (parent, parent_sha256, offset) in [
            ("displayos", &display_sha256, display_slot),
            ("orchestratoros", &embedded_sha256, orchestrator_slot),
        ] {
            if let Some(offset) = offset {
                placements.push(json!({"program":program,"parent":parent,"parent_sha256":parent_sha256,"elf_sha256":elf_sha256,"embedded_sha256":kex_sha256,"offset":offset,"size":kex.len(),"projection":"signed-kex"}));
            }
        }
    }
    Ok(json!({
        "schema":"kagiroi.build.storage_guest_image_placements.v1",
        "profile":"qemu-aarch64-storage","triple":arch.user_target(),"cargo_profile":"dev-fast",
        "kernel_elf_sha256":kernel_sha256,"raw_kernel_sha256":kernel_step["raw_kernel_sha256"],
        "source_generation":source_generation,"rootfs":rootfs,"placements":placements,"consumer_set_complete":false,
        "blocking_reason":"LIVE_GUEST_BUILD_UNIT_BINDING_MISSING",
        "acceptance_eligible":false,"release_proof":false,
    }))
}

/// Reobserve compiler outputs and load placements against the actual paused
/// kernel supplied by the target owner. The live selector consumes this result.
pub(crate) fn verify(
    kernel_step: &Value,
    kernel_elf_sha256: &str,
    source_generation: &str,
    changed_package: &str,
) -> Result<Vec<String>> {
    let recorded = &kernel_step["guest_image_placements"];
    ensure!(
        recorded["kernel_elf_sha256"] == kernel_elf_sha256
            && kernel_step["kernel_elf_sha256"] == kernel_elf_sha256,
        "GUEST_IMAGE_BOOT_KERNEL_MISMATCH"
    );
    let origin = recorded["origin"]
        .as_str()
        .context("GUEST_IMAGE_COMPLETED_ORIGIN_MISSING")?;
    let actual = record(kernel_step, origin)?;
    for key in [
        "schema",
        "profile",
        "triple",
        "cargo_profile",
        "kernel_elf_sha256",
        "raw_kernel_sha256",
        "source_generation",
        "placements",
        "rootfs",
    ] {
        ensure!(
            actual[key] == recorded[key],
            "GUEST_IMAGE_BUILD_OR_PLACEMENT_CHANGED: {key}"
        );
    }
    super::storage_units::revalidate(recorded, source_generation, changed_package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf;

    #[test]
    fn a_boot_store_must_own_one_exact_read_only_loaded_extent() {
        const BASE: u64 = 0x40_0000;
        const PH_FLAGS: usize = 68;
        const TEXT: usize = 0x240;
        const NAMES: usize = 0x180;
        let (mut elf, _) = synthetic_aarch64_elf();
        let shoff = u64::from_le_bytes(elf[40..48].try_into().unwrap()) as usize;
        let sh = shoff + 64;
        let strings = shoff + 3 * 64;
        let read_offset = u64::from_le_bytes(elf[72..80].try_into().unwrap());
        let mut names = vec![0];
        names.extend(LINKED_BOOT_STORE.bytes());
        names.extend(b"\0.data\0.shstrtab\0");
        elf[NAMES..NAMES + names.len()].copy_from_slice(&names);
        elf[strings..strings + 4]
            .copy_from_slice(&((LINKED_BOOT_STORE.len() + 8) as u32).to_le_bytes());
        elf[strings + 32..strings + 40].copy_from_slice(&(names.len() as u64).to_le_bytes());
        elf[shoff + 128..shoff + 132]
            .copy_from_slice(&((LINKED_BOOT_STORE.len() + 2) as u32).to_le_bytes());
        elf[sh + 8..sh + 16].copy_from_slice(&u64::from(object::elf::SHF_ALLOC).to_le_bytes());
        elf[PH_FLAGS..PH_FLAGS + 4].copy_from_slice(&object::elf::PF_R.to_le_bytes());
        assert_eq!(
            boot_store_location(&elf, 4).unwrap(),
            (LINKED_BOOT_STORE, read_offset, BASE)
        );
        assert!(boot_store_location(&elf, 3).is_err());

        let mut writable = elf.clone();
        writable[PH_FLAGS..PH_FLAGS + 4]
            .copy_from_slice(&(object::elf::PF_R | object::elf::PF_W).to_le_bytes());
        assert!(boot_store_location(&writable, 4).is_err());
        let mut misplaced = elf.clone();
        misplaced[sh + 24..sh + 32].copy_from_slice(&(TEXT as u64).to_le_bytes());
        assert_ne!(TEXT as u64, read_offset);
        assert!(boot_store_location(&misplaced, 4).is_err());
        let mut duplicate = elf;
        duplicate.copy_within(sh..sh + 64, sh + 64);
        assert!(boot_store_location(&duplicate, 4).is_err());
    }

    #[test]
    fn linked_display_slot_uses_its_exporting_crate() {
        let display = "_RNvCs5tCUrE8FMRT_26orchestratoros_display_kex13DISPLAYOS_KEX";
        let storage = "_RNvNtCsha3UsILIiFX_14orchestratoros12spawn_server13STORAGEOS_KEX";
        let retired = "_RNvNtCsha3UsILIiFX_14orchestratoros12spawn_server13DISPLAYOS_KEX";
        assert!(display.ends_with(&orchestrator_slot_suffix("displayos")));
        assert!(storage.ends_with(&orchestrator_slot_suffix("storageos")));
        assert!(!retired.ends_with(&orchestrator_slot_suffix("displayos")));
        assert!(!display.ends_with(&orchestrator_slot_suffix("storageos")));
    }

    #[test]
    fn storage_image_checks_the_owner_of_each_bootstrap_service() {
        let (elf, _) = synthetic_aarch64_elf();
        let file = object::File::parse(elf.as_slice()).unwrap();
        let data = file.segments().next().unwrap().data().unwrap();
        assert!(display_slot(&elf, "hello_world", data).unwrap().is_some());
        assert!(ORCHESTRATOR_CHILDREN.contains(&"proc_ipc_demo"));
        assert!(display_slot(&elf, "proc_ipc_demo", data).unwrap().is_some());
        assert!(display_slot(&elf, "proc_ipc_demo", b"absent").is_err());
        assert!(display_slot(&elf, "hello_world", b"absent").is_err());
        for service in ["storageos", "networkos", "diagnosticsos"] {
            assert!(ORCHESTRATOR_CHILDREN.contains(&service));
            assert!(display_slot(&elf, service, data).is_err());
            assert_eq!(display_slot(&elf, service, b"absent").unwrap(), None);
        }
    }

    #[test]
    fn storage_image_does_not_require_the_retired_exec_broker() {
        const RETIRED: &str = "agentworkspaceos_broker";
        assert!(!DISPLAY_CHILDREN.contains(&RETIRED));
        assert!(!ORCHESTRATOR_CHILDREN.contains(&RETIRED));
        assert!(
            super::super::storage_units::PROGRAMS
                .iter()
                .all(|(name, _)| *name != RETIRED)
        );
        let (elf, _) = synthetic_aarch64_elf();
        let loaded = object::File::parse(elf.as_slice())
            .unwrap()
            .segments()
            .next()
            .unwrap()
            .data()
            .unwrap();
        assert_eq!(display_slot(&elf, RETIRED, b"absent").unwrap(), None);
        assert!(display_slot(&elf, RETIRED, loaded).is_err());
    }

    #[test]
    fn storage_placement_requires_loadable_bytes_and_rejects_a_mutated_projection() {
        let (elf, _) = synthetic_aarch64_elf();
        let object = object::File::parse(elf.as_slice()).unwrap();
        let segment = object.segments().next().unwrap();
        let load = segment.data().unwrap();
        assert_eq!(loadable_offset(&elf, load).unwrap(), segment.file_range().0);
        assert!(loadable_offset(&elf, b".shstrtab").is_err());
        assert!(loadable_offset(&elf, &[]).is_err());
        assert!(loadable_offset(&elf, &[0]).is_err());
        let foreign = json!({"kernel_elf_sha256":"other","guest_image_placements":{"kernel_elf_sha256":"other"}});
        assert!(verify(&foreign, "booted", "source", "linux_compat").is_err());
        assert!(same_load_image(&elf, &elf).is_ok());
        let mut altered = elf.clone();
        altered[segment.file_range().0 as usize] ^= 1;
        assert!(same_load_image(&elf, &altered).is_err());
    }
}

/// Re-read the archive bound to the paused boot and bind its executable members.
pub(crate) fn guest_services(kernel_sha256: &str, raw_sha256: Option<&str>) -> Result<Value> {
    let kernel = fs::read(out_paths::out_uefi_path(TargetArch::Aarch64))?;
    ensure!(
        digest(&kernel)? == kernel_sha256,
        "SERVICE_PAUSED_ELF_CHANGED"
    );
    let (placement, bytes) = rootfs_placement(&kernel, raw_sha256)?;
    let members = service_members(&bytes)?;
    Ok(json!({"kernel_sha256":kernel_sha256,"rootfs":placement,"members": members}))
}

fn service_members(cpio: &[u8]) -> Result<Value> {
    let wanted = [
        (
            "usr/bin/kagiroi-service",
            "apps/guest_service/supervisor.py",
        ),
        (
            "usr/bin/kagiroi-file-index",
            "apps/guest_service/file_index.py",
        ),
        ("usr/bin/kagiroi-tools", "apps/guest_service/tools.py"),
        ("usr/bin/kagiroi-live", "apps/guest_service/live.py"),
        (
            "usr/bin/kagiroi-codex-peer",
            "apps/guest_service/codex_peer.py",
        ),
    ];
    let number = |field: &[u8]| -> Result<usize> {
        Ok(usize::from_str_radix(std::str::from_utf8(field)?, 16)?)
    };
    let mut found = serde_json::Map::new();
    let mut pos: usize = 0;
    loop {
        let h = cpio
            .get(pos..)
            .and_then(|r| r.get(..110))
            .context("truncated newc")?;
        ensure!(&h[..6] == b"070701", "invalid newc");
        let count = number(&h[94..102])?;
        let n = pos + 110;
        let field = cpio
            .get(n..)
            .and_then(|r| r.get(..count))
            .and_then(|r| r.strip_suffix(&[0]))
            .context("invalid newc name")?;
        let name = std::str::from_utf8(field)?.trim_start_matches("./");
        let start = (n + count).next_multiple_of(4);
        let body = cpio
            .get(start..)
            .and_then(|r| r.get(..number(&h[54..62]).ok()?))
            .context("invalid member extent")?;
        if name == "TRAILER!!!" {
            ensure!(
                body.is_empty() && cpio[start..].iter().all(|b| *b == 0),
                "trailing newc member"
            );
            break;
        }
        if let Some((_, source)) = wanted.iter().find(|(path, _)| *path == name) {
            let mode = number(&h[14..22])?;
            ensure!(
                mode & 0o170000 == 0o100000
                    && mode & 0o111 != 0
                    && !found.contains_key(*source)
                    && body == fs::read(workspace_root().join(source))?,
                "wrong or duplicate executable {name}"
            );
            found.insert(
                (*source).into(),
                json!({"installed":name,"sha256":digest(body)?}),
            );
        }
        pos = (start + body.len()).next_multiple_of(4);
    }
    ensure!(found.len() == wanted.len(), "missing service member");
    Ok(found.into())
}
