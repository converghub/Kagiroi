//! Bound the edited service separately from every bootable product.
use crate::{TargetArch, cmd::kex};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

pub(super) const HEADER: usize = 20;
pub(super) const MAX_BYTES: u64 = (5 << 20) + HEADER as u64;
pub(super) const EXPORT_FILES: [(&str, u64); 3] = [
    ("diagnosticsos.elf", 2 << 20),
    ("diagnosticsos.kex", 2 << 20),
    ("build-steps.json", 1 << 20),
];
const STACK_PAGES: usize = 128;

pub(super) struct VerifiedService<'a> {
    files: [(&'static str, &'static str, &'a [u8]); 3],
    pub(super) report: Value,
}

pub(super) fn verify<'a>(bundle: &'a [u8], observed: &Value) -> Result<VerifiedService<'a>> {
    ensure!(
        (HEADER..=MAX_BYTES as usize).contains(&bundle.len())
            && bundle.starts_with(b"K501SVC1")
            && observed["bundle_bytes"] == bundle.len()
            && observed["bundle_sha256"] == hex::encode(Sha256::digest(bundle)),
        "GUEST_EDIT_BUNDLE"
    );
    let n = |pos: usize| u32::from_le_bytes(bundle[pos..pos + 4].try_into().unwrap()) as usize;
    let (elf_len, kex_len, journal_len) = (n(8), n(12), n(16));
    ensure!(
        (64..=2 << 20).contains(&elf_len)
            && (64..=2 << 20).contains(&kex_len)
            && (1..=1 << 20).contains(&journal_len)
            && HEADER + elf_len + kex_len + journal_len == bundle.len(),
        "GUEST_EDIT_EXTENTS"
    );
    let (elf, rest) = bundle[HEADER..].split_at(elf_len);
    let (signed, journal) = rest.split_at(kex_len);
    let files = [
        ("diagnosticsos.elf", "elf_sha256", elf),
        ("diagnosticsos.kex", "kex_sha256", signed),
        ("build-steps.json", "journal_sha256", journal),
    ];
    let file = kex::KexFile::hash(signed)?;
    ensure!(
        observed["elf_sha256"] == hex::encode(Sha256::digest(elf))
            && observed["kex_sha256"] == hex::encode(file.file_sha256()?)
            && observed["journal_sha256"] == hex::encode(Sha256::digest(journal)),
        "GUEST_EDIT_DIGEST"
    );
    let steps: Vec<Value> = serde_json::from_slice(journal)?;
    super::guest_boot_image::validate_edit_steps(&steps, observed)?;
    let arch = TargetArch::Aarch64;
    let (digest, verified_cas) = file.verify(arch)?;
    // An otherwise short ELF can demand excessive alignment or repeated
    // copies of the same segment. Bound those before invoking the packer.
    use object::read::elf::{ElfFile64, ProgramHeader};
    let parsed = ElfFile64::<object::Endianness>::parse(elf)?;
    let endian = parsed.endian();
    let segments = parsed.elf_program_headers();
    ensure!(segments.len() <= 64, "GUEST_EDIT_ELF_HEADERS");
    let mut budget = signed.len() as u64;
    for segment in segments {
        if segment.p_type(endian) == object::elf::PT_LOAD {
            let align: u64 = segment.p_align(endian);
            let size: u64 = segment.p_filesz(endian);
            ensure!(align <= 65536 && size <= budget, "GUEST_EDIT_ELF_PAYLOAD");
            budget -= size;
        }
    }
    let (projection, cas) =
        kex::signed_kex_projection(Path::new("diagnosticsos"), elf, arch, STACK_PAGES)?;
    ensure!(
        signed == projection && cas == hex::encode(verified_cas),
        "GUEST_EDIT_KEX_PROJECTION"
    );

    let report = json!({
        "elf":"service/diagnosticsos.elf", "kex":"service/diagnosticsos.kex",
        "journal":"service/build-steps.json", "build_steps":steps.len(),
        "elf_sha256":observed["elf_sha256"], "kex_sha256":observed["kex_sha256"],
        "journal_sha256":observed["journal_sha256"], "signed_digest":hex::encode(digest.0),
        "cas_hash":cas, "source_tree_sha256":steps[22]["source_tree_sha256"],
        "edit_elapsed_ms":steps[23]["edit_elapsed_ms"], "retained_pairs":14,
        "acceptance_eligible":false, "release_proof":false
    });
    Ok(VerifiedService { files, report })
}

/// Reassemble the exact wire once, from files published after the VMM
/// stopped. A different byte, length or path cannot become a Task artifact.
pub(crate) fn retained_bundle(root: &Path, disk: &Value) -> Result<Vec<u8>> {
    use kagiroi_artifact_stream_host::rooted_io::RootedDir;
    let directory = RootedDir::open(root)?;
    let mut bytes = Vec::from(*b"K501SVC1");
    bytes.resize(HEADER, 0);
    for (i, (name, limit)) in EXPORT_FILES.into_iter().enumerate() {
        let part = directory.read_limited(&root.join("service").join(name), limit)?;
        let start = 8 + 4 * i;
        bytes[start..start + 4].copy_from_slice(&(part.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&part);
    }
    ensure!(
        disk["bytes"] == bytes.len() && disk["sha256"] == hex::encode(Sha256::digest(&bytes)),
        "GUEST_EDIT_RETAINED_BUNDLE_CHANGED"
    );
    Ok(bytes)
}

impl VerifiedService<'_> {
    pub(super) fn publish(&self, directory: &Path) -> Result<()> {
        self.publish_reusing(directory, None).map(|_| ())
    }

    pub(super) fn publish_reusing(
        &self,
        directory: &Path,
        previous: Option<&Path>,
    ) -> Result<Value> {
        // Publish only after all comparisons, under one non-replacing rename.
        // Keep the three original extents; the wire header is not a fourth file.
        let pending = tempfile::Builder::new()
            .prefix(".guest-edit-")
            .tempdir_in(directory)?;
        // Only open the directory the caller explicitly supplied. A prior
        // generation's journal is never a source for this generation.
        #[cfg(target_os = "macos")]
        let source = previous.and_then(|path| {
            File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .ok()
        });
        #[cfg(target_os = "macos")]
        let mut cloned = Vec::<&str>::new();
        #[cfg(not(target_os = "macos"))]
        let cloned = Vec::<&str>::new();
        let mut written = 0u64;
        for (name, _, bytes) in self.files {
            #[cfg(target_os = "macos")]
            if name != "build-steps.json"
                && let Some(dir) = &source
                && kagiroi_task_runtime::guest_build::clone_service_product(
                    dir,
                    pending.path(),
                    name,
                    bytes,
                )?
            {
                cloned.push(name);
                continue;
            }
            let mut file = File::options()
                .create_new(true)
                .write(true)
                .mode(0o400)
                .open(pending.path().join(name))?;
            file.write_all(bytes)?;
            file.sync_all()?;
            written += bytes.len() as u64;
        }
        File::open(pending.path())?.sync_all()?;
        kagiroi_task_runtime::guest_build::publish_boot_artifacts(
            pending.path(),
            &directory.join("service"),
        )?;
        Ok(json!({
            "reuse_requested": previous.is_some(),
            "cloned_files": cloned,
            "written_bytes": written,
        }))
    }
}
