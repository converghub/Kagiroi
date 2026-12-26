//! Reconcile the service bytes in a guest-built image with its cold Cargo journal.
use super::*;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::cmd::build::storage_placements::find_bytes;
use crate::cmd::kex::KexFile;
use crate::util::host_sha256::HostSha256;
use object::{Object, ObjectSegment};
use std::io::Read;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

// rust-lld writes the section header table at the end of each guest executable.
// A proposed extent only becomes a match after hashing its complete contents.
fn elf_bytes(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"\x7fELF\x02\x01\x01")
        || (u16_at(bytes, 16)?, u16_at(bytes, 18)?, u32_at(bytes, 20)?) != (2, 183, 1)
        || u16_at(bytes, 58)? != 64
    {
        return None;
    }
    let count = u16_at(bytes, 60)?;
    if count == 0 || u16_at(bytes, 62)? >= count {
        return None;
    }
    let table = usize::try_from(u64::from_le_bytes(bytes.get(40..48)?.try_into().ok()?)).ok()?;
    table.checked_add(usize::from(count) * 64)
}

fn kex_bytes(bytes: &[u8]) -> Option<usize> {
    use abi::spawn::{KEX_MAGIC, KEX_SIG_LEN_ML_DSA_87, KEX_VERSION_V2, KexArch, KexHeaderV1};
    if u32_at(bytes, 0)? != KEX_MAGIC
        || u16_at(bytes, 4)? != KEX_VERSION_V2
        || u16_at(bytes, 6)? != KexArch::AARCH64.0
        || u32_at(bytes, 12)? as usize != size_of::<KexHeaderV1>()
        || u32_at(bytes, std::mem::offset_of!(KexHeaderV1, sig_len))? != KEX_SIG_LEN_ML_DSA_87
    {
        return None;
    }
    (u32_at(bytes, std::mem::offset_of!(KexHeaderV1, sig_off))? as usize)
        .checked_add(KEX_SIG_LEN_ML_DSA_87 as usize)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn find_bytes(data: &[u8], needle: &[u8]) -> Option<usize> {
    (!needle.is_empty()).then(|| data.windows(needle.len()).position(|w| w == needle))?
}

fn file_digest(bytes: &[u8]) -> Result<[u8; 32]> {
    let mut hash = HostSha256::new("SELF_HOST_PLACEMENT")?;
    hash.update(bytes)?;
    hash.finalize()
}

fn find_image<'a>(
    contents: &'a [u8],
    magic: &[u8],
    size: fn(&[u8]) -> Option<usize>,
    digest: &[u8; 32],
) -> Result<Option<(usize, &'a [u8])>> {
    find_unique_image(contents, magic, size, |image| {
        Ok((file_digest(image)? == *digest).then_some(image))
    })
}

fn find_display<'a>(contents: &'a [u8], digest: &[u8; 32]) -> Result<Option<(usize, KexFile<'a>)>> {
    find_unique_image(contents, b"KEX1", kex_bytes, |image| {
        let candidate = KexFile::hash(image)?;
        Ok((candidate.file_sha256()? == *digest).then_some(candidate))
    })
}

fn find_unique_image<'a, T>(
    contents: &'a [u8],
    magic: &[u8],
    size: fn(&[u8]) -> Option<usize>,
    select: impl Fn(&'a [u8]) -> Result<Option<T>>,
) -> Result<Option<(usize, T)>> {
    let mut found = None;
    let mut budget = contents.len().saturating_mul(4);
    let mut cursor = 0;
    while let Some(index) = find_bytes(&contents[cursor..], magic) {
        let offset = cursor + index;
        cursor = offset + 1;
        let start = &contents[offset..];
        let Some(image) = size(start).and_then(|len| start.get(..len)) else {
            continue;
        };
        budget = budget
            .checked_sub(image.len())
            .context("SELF_HOST_PLACEMENT_SEARCH_LIMIT")?;
        if let Some(selected) = select(image)? {
            ensure!(found.is_none(), "SELF_HOST_PLACEMENT_AMBIGUOUS");
            found = Some((offset, selected));
        }
    }
    Ok(found)
}

fn step_digest(steps: &[Value], filter: impl Fn(&Value) -> bool) -> Result<[u8; 32]> {
    let mut candidates = steps.iter().filter(|step| filter(step));
    let step = candidates
        .next()
        .context("SELF_HOST_PLACEMENT_PRODUCER_MISSING")?;
    ensure!(
        candidates.next().is_none(),
        "SELF_HOST_PLACEMENT_PRODUCER_AMBIGUOUS"
    );
    let value = step["sha256"]
        .as_str()
        .context("SELF_HOST_PLACEMENT_PRODUCER_DIGEST")?;
    hex::decode(value)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("SELF_HOST_PLACEMENT_DIGEST_LENGTH"))
}

pub(super) fn verify(guest: &GuestKernel, build: &Path, shared: bool) -> Result<Value> {
    with_placements(guest, build, shared, |_, _, report| Ok(report))
}

/// Keep the producer journal and the exact OrchestratorOS bytes borrowed
/// from the verified raw prefix until the consumer finishes.
pub(super) fn with_placements(
    guest: &GuestKernel,
    build: &Path,
    shared: bool,
    consume: impl FnOnce(&[Value], &[u8], Value) -> Result<Value>,
) -> Result<Value> {
    let capture = fs::read(build.join("initial-export-capture.json"))?;
    ensure!(
        hex::encode(Sha256::digest(&capture)) == guest.capture_sha256,
        "SELF_HOST_PLACEMENT_CAPTURE"
    );
    let capture: Value = serde_json::from_slice(&capture)?;
    let journal = fs::read(build.join("boot/build-steps.json"))?;
    ensure!(
        capture["workspace_disk_readback"]["boot"]["journal_sha256"]
            == hex::encode(Sha256::digest(&journal)),
        "SELF_HOST_PLACEMENT_JOURNAL"
    );
    let steps: Vec<Value> = serde_json::from_slice(&journal)?;
    if shared {
        let observation = &capture["capture"]["milestones"]["self_host_s3_result"]["decoded"];
        ensure!(
            observation["image_built"] == true
                && observation["orchestrator_build_revision"] == 2
                && observation["journal_sha256"]
                    == capture["workspace_disk_readback"]["boot"]["journal_sha256"],
            "SELF_HOST_PLACEMENT_SHARED_JOURNAL"
        );
        crate::storage::guest_boot_image::validate_steps(&steps, observation)?;
    }

    let compiler = |s: &Value, name: &str, package: &str, feature: &str| {
        s["fresh"] == false
            && s["program"] == name
            && s["target"] == "aarch64-unknown-none"
            && s["package_id"]
                .as_str()
                .and_then(|id| id.split_once('#'))
                .is_some_and(|(id, version)| id == package && !version.is_empty())
            && s["features"]
                .as_array()
                .is_some_and(|features| features.iter().any(|item| item == feature))
    };
    let orchestrator = step_digest(&steps, |s| {
        compiler(
            s,
            "orchestratoros",
            "path+file:///tmp/k237-s3/checkout/libraryOS/orchestratoros",
            "embed-display-kex",
        )
    })?;
    let linux = step_digest(&steps, |s| {
        compiler(
            s,
            "linux_compat_guest",
            "path+file:///tmp/k237-s3/checkout/libraryOS/linux_compat_guest_app",
            "self-build-workspace",
        )
    })?;
    let display = step_digest(&steps, |s| {
        s["program"] == "kagiroi_guest_image_pack" && s["output"] == "displayos.kex"
    })?;

    let mut raw = fs::File::open(&guest.raw)?;
    let length = raw.metadata()?.len();
    ensure!(
        length <= abi::storage::build_volume::EXTENT_BYTES,
        "SELF_HOST_PLACEMENT_IMAGE_LIMIT"
    );
    let prefix_length = length
        .checked_sub(guest.rootfs_bytes)
        .context("SELF_HOST_PLACEMENT_ROOTFS_SIZE")?;
    let mut prefix = vec![0; usize::try_from(prefix_length)?];
    raw.read_exact(&mut prefix)?;
    let mut hash = HostSha256::new("SELF_HOST_PLACEMENT")?;
    hash.update(&prefix)?;
    let mut buffer = [0; 65536];
    let mut tail = raw.take(guest.rootfs_bytes + 1);
    loop {
        let n = tail.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n])?;
    }
    ensure!(
        tail.limit() == 1 && hex::encode(hash.finalize()?) == guest.raw_sha256,
        "SELF_HOST_PLACEMENT_RAW_CHANGED"
    );
    let (orch_at, elf) = find_image(&prefix, b"\x7fELF", elf_bytes, &orchestrator)?
        .context("SELF_HOST_ORCHESTRATOR_PLACEMENT")?;
    let (linux_at, _) = find_image(&prefix, b"\x7fELF", elf_bytes, &linux)?
        .context("SELF_HOST_LINUX_COMPAT_PLACEMENT")?;
    let executable = object::File::parse(elf)?;
    let mut display_at = None;
    for segment in executable.segments() {
        if let Some((offset, capsule)) = find_display(segment.data()?, &display)? {
            ensure!(
                display_at.is_none(),
                "SELF_HOST_DISPLAY_PLACEMENT_AMBIGUOUS"
            );
            capsule
                .verify(TargetArch::Aarch64)
                .context("SELF_HOST_DISPLAY_SIGNATURE")?;
            display_at = Some(
                segment
                    .file_range()
                    .0
                    .checked_add(offset as u64)
                    .context("SELF_HOST_DISPLAY_PLACEMENT_OFFSET")?,
            );
        }
    }
    let display_at = display_at.context("SELF_HOST_EMBEDDED_DISPLAY_PLACEMENT")?;
    consume(
        &steps,
        elf,
        serde_json::json!({
            "shared_service_journal_verified":shared,"raw_sha256":guest.raw_sha256, "journal_sha256":hex::encode(Sha256::digest(&journal)),
            "orchestrator_elf":{"raw_offset":orch_at,"sha256":hex::encode(orchestrator)},
            "linux_compat_elf":{"raw_offset":linux_at,"sha256":hex::encode(linux)},
            "display_kex":{"orchestrator_elf_offset":display_at,"sha256":hex::encode(display)}
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kex_search_uses_the_complete_file_and_verifies_the_selected_slice() -> Result<()> {
        let arch = TargetArch::Aarch64;
        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let (image, cas) =
            crate::cmd::kex::signed_kex_projection(Path::new("probe"), &elf, arch, 64)?;
        let mut other = image.clone();
        *other.last_mut().unwrap() ^= 1;
        let digest: [u8; 32] = Sha256::digest(&image).into();
        let corrupt: [u8; 32] = Sha256::digest(&other).into();
        let contents = [other.as_slice(), b"pad", image.as_slice()].concat();
        let (off, file) = find_display(&contents, &digest)?.expect("unique valid image");
        assert_eq!(off, other.len() + 3);
        assert_eq!(hex::encode(file.verify(arch)?.1), cas);
        let (off, file) = find_display(&contents, &corrupt)?.expect("corrupt file by digest");
        assert_eq!(off, 0);
        assert!(file.verify(arch).is_err());
        assert!(find_display(&contents[..contents.len() - 1], &digest)?.is_none());
        assert!(find_display(&[image.as_slice(), image.as_slice()].concat(), &digest).is_err());
        Ok(())
    }

    #[test]
    fn complete_unique_image_in_bound_region_is_required() {
        let image = b"KEX1sample";
        let digest: [u8; 32] = Sha256::digest(image).into();
        let size = |_: &[u8]| Some(10usize);
        let embedded = b"beforeKEX1sampleafterKEX1";
        assert_eq!(
            find_image(embedded, b"KEX1", size, &digest)
                .unwrap()
                .unwrap()
                .0,
            6
        );
        assert!(
            find_image(&embedded[..12], b"KEX1", size, &digest)
                .unwrap()
                .is_none()
        );
        assert!(
            find_image(embedded, b"KEX1", size, &[0; 32])
                .unwrap()
                .is_none()
        );
        assert!(find_image(&[image.as_slice(), image].concat(), b"KEX1", size, &digest).is_err());
        assert!(elf_bytes(b"\x7fELF").is_none() && kex_bytes(image).is_none());
    }
}
