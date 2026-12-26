//! Verified boot-image reads and the bound LinuxCompat server's image builder.
//! The caller owns the unpublished image and commits it through the kernel.

extern crate alloc;

#[cfg(test)]
use crate::elf::ResolvedLinuxElfSnapshot;
use crate::elf::{self, LinuxElfImageTargetV1, LinuxStackLayout};
use crate::mem::PagePerm;
use abi::image_replacement as wire;
use alloc::{string::String, vec::Vec};
use libos_common::process_image_consumer_diagnostic::{Collector, Group};
use libos_common::{Error, Result};
#[cfg(test)]
use sha2::{Digest, Sha256};

mod public_boot_path;
mod public_image;
pub use public_image::BootImage;
use public_image::PublicImage;
pub(crate) use public_image::{boot_facts as public_boot_facts, read_bound_at};
mod server_built;
pub use server_built::build_server_image;

type MechanismResult<T> = core::result::Result<T, i32>;

/// Clock of the replacement timing records. The staging loop samples it for
/// every step, so it must not leave the guest: the virtual counter where the
/// kernel publishes it at EL0, the physical counter otherwise.
fn replacement_timing_counter() -> Option<libos_common::control_retirement_probe::Counter> {
    #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
    if kagiroi_rt::aarch64_el0_features() & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
        != 0
    {
        return libos_common::control_retirement_probe::sample_virtual_counter();
    }
    libos_common::control_retirement_probe::sample_counter()
}

/// Lexical relative resolution against captured cwd. Parent traversal is
/// explicitly unsupported: collapsing it could bypass a symlink component.
/// Reject paths which the existing native reader would silently trim.
fn resolve_exec_path(path: &str, cwd: &str) -> MechanismResult<String> {
    if path.is_empty()
        || !cwd.starts_with('/')
        || cwd.trim() != cwd
        || path.as_bytes().contains(&0)
        || cwd.as_bytes().contains(&0)
        || (path.ends_with('/') && path != "/")
    {
        return Err(abi::errno::EINVAL as i32);
    }
    let combined = if path.starts_with('/') {
        String::from(path)
    } else {
        let mut value = String::from(cwd);
        if !value.ends_with('/') {
            value.push('/');
        }
        value.push_str(path);
        value
    };
    if combined.trim() != combined {
        return Err(abi::errno::EINVAL as i32);
    }
    let mut result = String::from("/");
    for component in combined.split('/') {
        match component {
            "" | "." => {}
            ".." => return Err(abi::errno::EINVAL as i32),
            component => {
                if result.len() > 1 {
                    result.push('/');
                }
                result.push_str(component);
            }
        }
    }
    if result.len() > wire::MAX_PATH_BYTES_V1 || result.trim() != result {
        return Err(abi::errno::EINVAL as i32);
    }
    Ok(result)
}

struct PendingImageBatchV1 {
    bytes: Vec<u8>,
    encoder: wire::ImageBatchEncoderV1,
}
impl PendingImageBatchV1 {
    fn new() -> MechanismResult<Self> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(wire::MAX_IMAGE_BATCH_BYTES_V1)
            .map_err(|_| abi::errno::ENOMEM as i32)?;
        bytes.resize(wire::MAX_IMAGE_BATCH_BYTES_V1, 0);
        let encoder =
            wire::ImageBatchEncoderV1::new(&mut bytes).map_err(|_| abi::errno::EINVAL as i32)?;
        Ok(Self { bytes, encoder })
    }
}

fn errno_from_error(error: Error) -> i32 {
    match error {
        Error::InvalidArgument => abi::errno::EINVAL as i32,
        Error::PermissionDenied => abi::errno::EACCES as i32,
        Error::NotFound => abi::errno::ENOENT as i32,
        Error::WouldBlock => abi::errno::EAGAIN as i32,
        Error::IOError => abi::errno::EIO as i32,
    }
}

fn error_from_errno(errno: i32) -> Error {
    match errno {
        x if x == abi::errno::EINVAL as i32 => Error::InvalidArgument,
        x if x == abi::errno::EACCES as i32 => Error::PermissionDenied,
        x if x == abi::errno::ENOENT as i32 => Error::NotFound,
        x if x == abi::errno::EAGAIN as i32 => Error::WouldBlock,
        _ => Error::IOError,
    }
}

/// Whether an executable image is held whole or read in windows, for exec
/// here and for spawn in OrchestratorOS. One rule for every application: no
/// path has a budget of its own.
///
/// A file of a file system has no length limit (decision of 2026-12-08: the
/// boot image's 1 GiB broker input limit stays, files on disk have none). The
/// limits here bound what the service holds at once, not how long a file is:
/// a whole read holds the file in the service's memory, a windowed read holds
/// one window of `abi::rootfs::MAX_IMAGE_READ_BYTES` (1 MiB) bound to the
/// file's digest and maps or copies it into the new image.
pub mod image_budget {
    const MIB: usize = 1024 * 1024;
    /// Held whole in the service: a workspace executable, an interpreter, and
    /// any image up to this length. Bounds the service's memory per exec.
    pub const WHOLE_BYTES: usize = 48 * MIB;
    /// A boot-archive executable longer than `WHOLE_BYTES` that the public
    /// view does not show (no windowed read) is held whole up to this length.
    /// Builds provisioned for the guest CLI and browser images hold more
    /// memory for it. Bounds the service's memory per exec.
    pub const INSTALLED_WHOLE_BYTES: usize = if cfg!(feature = "dawn-browser-image") {
        288 * MIB
    } else if cfg!(feature = "codex-guest-image") {
        200 * MIB
    } else {
        WHOLE_BYTES
    };
    /// What a windowed read holds at once.
    pub const WINDOW_BYTES: usize = abi::rootfs::MAX_IMAGE_READ_BYTES;

    /// Whether a public boot-archive executable of `len` bytes is read in
    /// windows rather than held whole. Its length is not otherwise limited.
    pub const fn reads_in_windows(len: u64) -> bool {
        len > WHOLE_BYTES as u64
    }

    /// The whole-read budget for `path`: a mounted workspace executable keeps
    /// `WHOLE_BYTES`; an installed boot-archive file has the installed budget.
    pub fn whole_budget_for(path: &str) -> usize {
        if path == "/tmp" || path.starts_with("/tmp/") {
            WHOLE_BYTES
        } else {
            INSTALLED_WHOLE_BYTES
        }
    }
}
#[cfg(test)]
const MAX_SNAPSHOT_BYTES: usize = image_budget::WHOLE_BYTES;

#[cfg(test)]
fn resolve_snapshot_with(
    exact_path: &str,
    read: impl FnMut(&str, usize) -> MechanismResult<Vec<u8>>,
) -> MechanismResult<ResolvedLinuxElfSnapshot> {
    resolve_snapshot_observed(
        exact_path,
        read,
        &Collector::new(None, replacement_timing_counter),
    )
}
#[cfg(test)]
fn resolve_snapshot_observed(
    exact_path: &str,
    mut read: impl FnMut(&str, usize) -> MechanismResult<Vec<u8>>,
    observation: &Collector<'_>,
) -> MechanismResult<ResolvedLinuxElfSnapshot> {
    // Installed images at their absolute boot-rootfs path share one budget.
    // Mounted workspace executables keep their usual limit.
    let budget = image_budget::whole_budget_for(exact_path);
    let main = read(exact_path, budget)?;
    let remaining = budget
        .checked_sub(main.len())
        .ok_or(abi::errno::E2BIG as i32)?;
    let interp = elf::parse_linux_interp_path(&main).map_err(|_| abi::errno::ENOEXEC as i32)?;
    let interp = match interp {
        Some(path) => {
            let bytes = read(&path, remaining)?;
            if bytes.len() > remaining {
                return Err(abi::errno::E2BIG as i32);
            }
            Some((path, bytes))
        }
        None => None,
    };
    observation
        .measure(
            Group::Snapshot,
            || elf::ResolvedLinuxElfSnapshot::from_exact_owned_parts(main, interp),
            |_| 0,
        )
        .map_err(|_| abi::errno::ENOEXEC as i32)
}

pub fn read_exact_rootfs_file(path: &str, limit: usize) -> MechanismResult<Vec<u8>> {
    read_verified_rootfs_image(path, limit).map(|(bytes, _)| bytes)
}

/// The digest belongs to these owned bytes and was checked against this
/// exact boot file's metadata before publication.
pub fn read_verified_rootfs_image(
    path: &str,
    limit: usize,
) -> MechanismResult<(Vec<u8>, [u8; 32])> {
    read_exact_exec_file_in_view(
        wire::ROOTFS_VIEW_KERNEL_GLOBAL_V1,
        path,
        limit,
        native_rootfs_metadata,
        |path, facts, offset, bytes| {
            (
                kagiroi_compat_rt::linux_fs::rootfs_read_snapshot(path, facts, offset, bytes)
                    .map_err(errno_from_error),
                None,
            )
        },
        &Collector::new(None, replacement_timing_counter),
    )
}

#[cfg(test)]
fn read_exact_rootfs_file_with(
    path: &str,
    limit: usize,
    metadata: impl FnMut(&str, &mut [u8; abi::rootfs::METADATA_BYTES_V2]) -> MechanismResult<()>,
    mut read: impl FnMut(&str, usize, &mut [u8]) -> MechanismResult<usize>,
) -> MechanismResult<Vec<u8>> {
    read_exact_rootfs_file_observed(
        path,
        limit,
        metadata,
        |path, offset, out| (read(path, offset, out), None),
        &Collector::new(None, replacement_timing_counter),
    )
}
#[cfg(test)]
fn read_exact_rootfs_file_observed(
    path: &str,
    limit: usize,
    metadata: impl FnMut(&str, &mut [u8; abi::rootfs::METADATA_BYTES_V2]) -> MechanismResult<()>,
    mut read: impl FnMut(
        &str,
        usize,
        &mut [u8],
    ) -> (MechanismResult<usize>, Option<abi::rootfs::ReadClockV2>),
    observation: &Collector<'_>,
) -> MechanismResult<Vec<u8>> {
    read_exact_exec_file_in_view(
        wire::ROOTFS_VIEW_KERNEL_GLOBAL_V1,
        path,
        limit,
        metadata,
        |path, _, offset, out| read(path, offset, out),
        observation,
    )
    .map(|(bytes, _)| bytes)
}

fn read_public_boot_image_with_digest(
    path: &str,
    limit: usize,
    observation: &Collector<'_>,
) -> MechanismResult<(Vec<u8>, [u8; 32])> {
    if !path.starts_with('/')
        || path == "/tmp"
        || path.starts_with("/tmp/")
        || path
            .split('/')
            .skip(1)
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(abi::errno::EACCES as i32);
    }
    read_exact_exec_file_in_view(
        abi::rootfs::PUBLIC_EXEC_VIEW_V1,
        path,
        limit,
        |path, out| {
            let facts = public_image::boot_facts(path)?;
            let metadata =
                abi::rootfs::MetadataV2::build(facts).map_err(|_| abi::errno::EIO as i32)?;
            out.copy_from_slice(metadata.bytes());
            Ok(())
        },
        |_, facts, offset, out| (read_bound_at(facts, offset, out).map(|()| out.len()), None),
        observation,
    )
}

fn read_exact_exec_file_in_view(
    required_view: u64,
    path: &str,
    limit: usize,
    mut metadata: impl FnMut(&str, &mut [u8; abi::rootfs::METADATA_BYTES_V2]) -> MechanismResult<()>,
    mut read: impl FnMut(
        &str,
        abi::rootfs::MetadataValuesV2,
        usize,
        &mut [u8],
    ) -> (MechanismResult<usize>, Option<abi::rootfs::ReadClockV2>),
    observation: &Collector<'_>,
) -> MechanismResult<(Vec<u8>, [u8; 32])> {
    // rootfs_read_at itself trims; refuse a spelling it would change, and do
    // not iterate legacy resolver candidates or use global_fs fallback.
    if !path.starts_with('/')
        || path.trim() != path
        || path.len() > wire::MAX_PATH_BYTES_V1
        || path.as_bytes().contains(&0)
    {
        return Err(abi::errno::EINVAL as i32);
    }
    let mut raw = [0u8; abi::rootfs::METADATA_BYTES_V2];
    observation.measure(
        Group::Metadata,
        || metadata(path, &mut raw),
        |r| {
            if r.is_ok() {
                abi::rootfs::METADATA_BYTES_V2 as u64
            } else {
                0
            }
        },
    )?;
    let facts = abi::rootfs::MetadataV2::decode(&raw)
        .map_err(|_| abi::errno::EIO as i32)?
        .values();
    if facts.view != required_view
        || (required_view == abi::rootfs::PUBLIC_EXEC_VIEW_V1
            && (facts.mode & 0o005 != 0o005 || facts.mode & 0o6000 != 0))
        || facts.kind != abi::rootfs::KIND_FILE_V1
        || facts.mode & 0o111 == 0
    {
        return Err(abi::errno::EACCES as i32);
    }
    let (bytes, digest) =
        read_image_bytes(facts.byte_len, limit, observation, |offset, window| {
            read(path, facts, offset, window)
        })?;
    if digest != facts.content_digest {
        return Err(abi::errno::EIO as i32);
    }
    Ok((bytes, digest))
}

/// Fill the retained buffer with bounded, complete reads from one source.
fn read_image_bytes(
    file_len: u64,
    limit: usize,
    observation: &Collector<'_>,
    mut read: impl FnMut(usize, &mut [u8]) -> (MechanismResult<usize>, Option<abi::rootfs::ReadClockV2>),
) -> MechanismResult<(Vec<u8>, [u8; 32])> {
    let len = usize::try_from(file_len).map_err(|_| abi::errno::E2BIG as i32)?;
    if len > limit {
        return Err(abi::errno::E2BIG as i32);
    }
    if len == 0 {
        return Err(abi::errno::ENOEXEC as i32);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| abi::errno::ENOMEM as i32)?;
    bytes.resize(len, 0);
    let mut offset = 0;
    while offset < len {
        let window = abi::rootfs::clocked_read_window(len, offset, len - offset, true);
        let wanted = window.len();
        let count = observation.measure_read(
            offset as u64,
            wanted as u64,
            || read(offset, &mut bytes[window]),
            |r| r.as_ref().copied().unwrap_or(0) as u64,
        )?;
        if count == 0 || count > wanted {
            return Err(abi::errno::EIO as i32);
        }
        offset += count;
    }
    let actual_digest: [u8; 32] = observation.measure(
        Group::Sha,
        || elf::image_sha256::digest_parts(&[&bytes]),
        |_| bytes.len() as u64,
    );
    Ok((bytes, actual_digest))
}

fn native_rootfs_metadata(
    path: &str,
    out: &mut [u8; abi::rootfs::METADATA_BYTES_V2],
) -> MechanismResult<()> {
    native_result(kagiroi_rt::sys::syscall6_with_trace(
        metadata_arguments(path, out.as_mut_ptr() as usize),
        kagiroi_rt::trace::next_trace_id(),
    ))
}

/// Ask the kernel for its digest of a boot archive file, as a launch would.
/// The kernel hashes an archive range once and keeps the digest for its
/// lifetime, so asking ahead of the first launch moves that hash out of it.
/// Nothing is read, mapped or granted, and a launch still compares the digest
/// it expects. `false` when the file is not readable in either view yet.
pub fn warm_boot_file_digest(path: &str) -> bool {
    public_image::boot_facts(path).is_ok() || kernel_view_file_facts(path).is_ok()
}

/// Whether the public boot archive contains an executable with ELF magic.
/// The header is read from the same immutable content named by the metadata.
pub fn is_public_boot_elf(path: &str) -> bool {
    let Ok(facts) = public_image::boot_facts(path) else {
        return false;
    };
    let mut magic = [0; 4];
    read_bound_at(facts, 0, &mut magic).is_ok() && magic == *b"\x7fELF"
}

/// What the kernel reports for the file at `path` in its own global view:
/// the view the native reader uses. The digest is the kernel's digest of the
/// bytes it holds; it names content and is no right to execute.
/// The length of the boot-archive file at `path`, as the public view or else
/// the kernel's global view reports it. `None` where neither has the file.
pub fn boot_image_len(path: &str) -> Option<u64> {
    public_image::boot_facts(path)
        .or_else(|_| kernel_view_file_facts(path))
        .ok()
        .map(|facts| facts.byte_len)
}

pub(crate) fn kernel_view_file_facts(path: &str) -> MechanismResult<abi::rootfs::MetadataValuesV2> {
    let mut raw = [0; abi::rootfs::METADATA_BYTES_V2];
    native_rootfs_metadata(path, &mut raw)?;
    let facts = abi::rootfs::MetadataV2::decode(&raw)
        .map_err(|_| abi::errno::EIO as i32)?
        .values();
    if facts.kind != abi::rootfs::KIND_FILE_V1 {
        return Err(abi::errno::EACCES as i32);
    }
    Ok(facts)
}

fn metadata_arguments(path: &str, out: usize) -> kagiroi_rt::Syscall6Args {
    kagiroi_rt::Syscall6Args::new(
        abi::syscall::SYS_EXO_ROOTFS_METADATA_V1,
        path.as_ptr() as usize,
        path.len(),
        out,
        abi::rootfs::METADATA_BYTES_V2,
        0,
        0,
    )
}

fn native_result(result: kagiroi_rt::RtResult<usize>) -> MechanismResult<()> {
    let value = result.map_err(|status| status.errno)?;
    if value == 0 {
        Ok(())
    } else {
        Err(abi::errno::EIO as i32)
    }
}

#[cfg(test)]
mod tests;
