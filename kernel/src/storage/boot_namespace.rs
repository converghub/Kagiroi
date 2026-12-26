//! Own the immutable boot catalog and live namespace overrides.
#[cfg(not(test))]
use super::{
    boot_files::{FsNode, FsNodeData, FsNodeKind, FsNodes},
    path_reservations::PathReservations,
};
#[cfg(test)]
use crate::{boot_files::FsNodes, path_reservations::PathReservations};
#[cfg(not(test))]
use alloc::{
    string::{String, ToString},
    vec::Vec,
};

pub(crate) struct BootNamespace {
    pub(crate) nodes: FsNodes,
    pub(crate) private_names: PathReservations,
}

impl BootNamespace {
    pub(crate) const fn new(observer: fn(&str)) -> Self {
        Self {
            nodes: FsNodes::with_observer(observer),
            private_names: PathReservations::new(),
        }
    }
}

#[cfg(not(test))]
mod resident {
    use super::super::{
        boot_files::{FsNode, FsNodeData, FsNodeKind},
        published_boot_index::PublishedBootIndex,
        service_file::ServiceFile,
    };
    use super::{BootNamespace, FsNodes};
    use crate::memory::file_window::Loan;
    use crate::sync::Mutex;
    use alloc::{string::String, vec::Vec};
    use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    pub(crate) type Published = PublishedBootIndex<Loan<ServiceFile>>;
    static PUBLISHED: spin::Once<Published> = spin::Once::new();
    static FS_INIT: AtomicBool = AtomicBool::new(false);
    pub(crate) static FS: Mutex<BootNamespace> = Mutex::new(BootNamespace::new(note_change));

    /// Diagnostic counters. Rows 0–6 are the personality's map and open results.
    #[unsafe(no_mangle)]
    pub(crate) static BOOT_VIEW_COUNTS_V1: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];
    const BUILD: usize = 7;

    pub(crate) fn published() -> Option<&'static Published> {
        PUBLISHED.get()
    }

    pub(crate) fn initialized() -> bool {
        FS_INIT.load(Ordering::Acquire)
    }

    fn fs_ensure_parent_dirs(fs: &mut BootNamespace, path: &str) -> Vec<String> {
        let mut added = Vec::new();
        let Some((parent, _name)) = path.rsplit_once('/') else {
            return added;
        };
        if parent.is_empty() {
            return added;
        }
        let mut current = String::new();
        for part in parent.split('/') {
            if part.is_empty() {
                continue;
            }
            current.push('/');
            current.push_str(part);
            // Firmware parents had priority over fallback-only names before
            // LinuxCompat began producing those names in the catalog.
            if fs
                .nodes
                .get(&current)
                .is_none_or(|node| matches!(node.data, FsNodeData::Builtin(_)))
            {
                fs.nodes.insert(
                    current.clone(),
                    FsNode {
                        kind: FsNodeKind::Dir,
                        data: FsNodeData::Inline(Vec::new()),
                        mode: 0o755,
                    },
                );
                added.push(current.clone());
            }
        }
        added
    }

    fn materialize_fw_cfg_linux_compat_boot_file0(fs: &mut BootNamespace) -> Vec<String> {
        let Some((path, data)) = crate::iommu::fw_cfg::read_linux_compat_boot_file0() else {
            return Vec::new();
        };
        let data_len = data.len();
        let mut changed = fs_ensure_parent_dirs(fs, path.as_str());
        fs.nodes.insert(
            path.clone(),
            FsNode {
                kind: FsNodeKind::File,
                data: FsNodeData::Inline(data),
                mode: 0o600,
            },
        );
        let _ = core::fmt::Write::write_fmt(
            &mut crate::arch::aarch64::UartWriter,
            format_args!(
                "[LINUX][BOOTFILE] materialized path={} bytes={} source=fw_cfg content_redacted=1\n",
                path, data_len
            ),
        );
        changed.push(path);
        changed
    }

    pub(crate) fn initialize() {
        if FS_INIT.load(Ordering::Acquire) {
            return;
        }
        let mut fs = FS.lock();
        if FS_INIT.load(Ordering::Acquire) {
            return;
        }
        let archive = crate::boot_archive_backing::archive();
        let catalog = crate::boot_archive_backing::CATALOG;
        let digest = crate::cap::sha256_accel::digest(archive);
        fs.nodes
            .mount_archive(archive, catalog, digest)
            .expect("boot archive and catalog must match");
        let overrides = materialize_fw_cfg_linux_compat_boot_file0(&mut fs);
        if !archive.is_empty() {
            let index = include_bytes!(concat!(env!("OUT_DIR"), "/boot-archive-index.bin"));
            let slots = include_bytes!(concat!(env!("OUT_DIR"), "/boot-archive-slots.bin"));
            publish(index, slots, &fs.nodes, &overrides);
        }
        FS_INIT.store(true, Ordering::Release);
    }

    /// Publish the sealed index while holding FS, including marks for boot overrides.
    fn publish(index: &[u8], slots: &'static [u8], nodes: &FsNodes, overrides: &[String]) {
        let start = crate::arch::aarch64::timer::read_cntvct();
        let built = PUBLISHED
            .try_call_once(|| Published::prepare(index, slots, nodes, overrides).ok_or(()));
        let elapsed = crate::arch::aarch64::timer::read_cntvct().wrapping_sub(start);
        let micros =
            elapsed.saturating_mul(1_000_000) / crate::arch::aarch64::timer::read_cntfrq().max(1);
        match built {
            Ok(published) => {
                let bytes = published.pages.view().len();
                let entries = published.pages.view().entries();
                BOOT_VIEW_COUNTS_V1[BUILD].store(1, Ordering::Relaxed);
                let _ = core::fmt::Write::write_fmt(
                    &mut crate::arch::aarch64::UartWriter,
                    format_args!(
                        "[LINUX][BOOT_VIEW] entries={} bytes={} overrides={} publish_us={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0\n",
                        entries,
                        bytes,
                        overrides.len(),
                        micros
                    ),
                );
            }
            Err(()) => {
                BOOT_VIEW_COUNTS_V1[BUILD].store(2, Ordering::Relaxed);
                let _ = core::fmt::Write::write_fmt(
                    &mut crate::arch::aarch64::UartWriter,
                    format_args!(
                        "[LINUX][BOOT_VIEW] built=0 publish_us={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0\n",
                        micros
                    ),
                );
            }
        }
    }

    /// A change of the boot filesystem's node map (`FsNodes`), `FS` held.
    fn note_change(path: &str) {
        if let Some(p) = published() {
            p.note_change(path);
        }
    }

    /// Workspace attachment or effective scope changed: check mapped indexes again.
    pub(crate) fn attachment_changed() {
        if let Some(p) = published() {
            p.invalidate();
        }
    }
}

#[cfg(not(test))]
pub(crate) use resident::{
    BOOT_VIEW_COUNTS_V1, FS, Published, attachment_changed, initialize, initialized, published,
};

#[cfg(not(test))]
/// Bind a public executable already held by a grant to its published entry.
pub(crate) fn pinned_entry(path: &str, bytes: &'static [u8]) -> Option<u32> {
    published()?.pinned_entry(&FS.lock().nodes, path, bytes)
}

#[cfg(not(test))]
/// Read one component from the same protected snapshot used by indexed opens.
pub(crate) fn public_component(
    coordinate: u64,
    name: &str,
) -> Result<
    (
        abi::rootfs::PublicComponentV2,
        super::boot_index_view::ComponentPayload<'static>,
    ),
    isize,
> {
    if name.is_empty() || matches!(name, "." | "..") || name.as_bytes().contains(&b'/') {
        return Err(-abi::errno::EINVAL);
    }
    initialize();
    let p = published().ok_or(-abi::errno::ENOSYS)?;
    let fs = FS.lock();
    p.public_component(&fs.nodes, coordinate, name)
}

#[cfg(not(test))]
fn read_node(path: &str) -> Result<FsNode, isize> {
    let clean = path.trim();
    if clean.is_empty() || clean.as_bytes().contains(&0) {
        return Err(-abi::errno::EINVAL);
    }
    initialize();
    let fs = FS.lock();
    let resolved = super::name_walk::resolve_path_components_with_fs_mode(
        &fs.nodes, "/", clean, true, 8, false,
    )?;
    fs.nodes
        .get(&resolved)
        .map(alloc::borrow::Cow::into_owned)
        .ok_or(-abi::errno::ENOENT)
}

#[cfg(not(test))]
pub(crate) fn rootfs_metadata_path(path: &str) -> Result<abi::rootfs::MetadataV2, isize> {
    let node = read_node(path)?;
    // The retrieved node owns a stable data snapshot; mutable global FS may
    // change afterwards. The libOS must match bytes to this digest.
    let kind = match node.kind {
        FsNodeKind::File => abi::rootfs::KIND_FILE_V1,
        FsNodeKind::Dir => abi::rootfs::KIND_DIRECTORY_V1,
        FsNodeKind::Symlink => abi::rootfs::KIND_SYMLINK_V1,
    };
    let archive_member = match node.data {
        FsNodeData::InitramfsRange { slot, .. } if node.kind == FsNodeKind::File => slot + 1,
        _ => 0,
    };
    let (byte_len, content_digest) = super::rootfs_metadata_digest::metadata_bytes(&node.data);
    abi::rootfs::MetadataV2::build(abi::rootfs::MetadataValuesV2 {
        kind,
        mode: node.mode,
        archive_member,
        byte_len: byte_len as u64,
        view: abi::rootfs::GLOBAL_VIEW_V1,
        content_digest,
    })
    .map_err(|_| -abi::errno::EINVAL)
}

#[cfg(not(test))]
/// Read the inline global-view file the native caller observed.
pub(crate) fn with_global_rootfs_digest<T>(
    path: &str,
    expected: &[u8; 32],
    consume: impl FnOnce(&[u8]) -> Result<T, isize>,
) -> Result<T, isize> {
    let node = read_node(path)?;
    if node.kind != FsNodeKind::File {
        return Err(-abi::errno::EISDIR);
    }
    if matches!(node.data, FsNodeData::InitramfsRange { .. }) {
        return Err(-abi::errno::EINVAL);
    }
    // Inline data is copied into the snapshot before hashing or copying to user memory.
    let (_, actual) = super::rootfs_metadata_digest::metadata_bytes(&node.data);
    if actual != *expected {
        return Err(-abi::errno::ESTALE);
    }
    consume(node.data.as_slice())
}

#[cfg(not(test))]
/// Read the immutable file at the given catalog coordinate. The caller's
/// native scope is checked by the trap dispatcher. The entry has to remain
/// visible through its original directory tree and match the bound digest.
pub(crate) fn archive_member_bytes(
    member: u32,
    expected: &[u8; 32],
) -> Result<&'static [u8], isize> {
    FS.lock().nodes.archive_member_bytes(member, expected)
}

#[cfg(not(test))]
fn proc_image_read_cstr(uva: u64, max_len: usize) -> Option<Vec<u8>> {
    crate::memory::bounded_user_text::read_cstr_with(
        &mut crate::arch::aarch64::usermode::copy_bytes_from_user,
        uva,
        max_len,
    )
}

#[cfg(not(test))]
fn linux_initial_cwd_syntax_valid(raw: &str) -> bool {
    if raw == "/" {
        return true;
    }
    if raw.trim() != raw
        || raw.is_empty()
        || !raw.starts_with('/')
        || raw.as_bytes().contains(&0)
        || raw.bytes().any(|byte| byte.is_ascii_control())
    {
        return false;
    }
    raw[1..]
        .split('/')
        .all(|component| !component.is_empty() && component != "." && component != "..")
}

#[cfg(not(test))]
pub(crate) fn normalize_initial_cwd(raw: &str) -> Result<String, isize> {
    if !linux_initial_cwd_syntax_valid(raw) {
        return Err(-abi::errno::EINVAL);
    }
    let normalized = super::name_walk::normalize_path(raw);
    initialize();
    if !FS.lock().nodes.contains_directory(normalized.as_str()) {
        return Err(-abi::errno::ENOENT);
    }
    Ok(normalized)
}

#[cfg(not(test))]
fn linux_initial_socket_path(ptr: u64) -> Result<String, isize> {
    let bytes = proc_image_read_cstr(ptr, 108).ok_or(-abi::errno::EFAULT)?;
    let raw = core::str::from_utf8(&bytes).map_err(|_| -abi::errno::EINVAL)?;
    if raw.len() <= 1 || !linux_initial_cwd_syntax_valid(raw) {
        return Err(-abi::errno::EINVAL);
    }
    Ok(raw.to_string())
}

#[cfg(not(test))]
pub(crate) fn initial_paths_from_user(
    cwd: u64,
    service: Option<(u32, u64)>,
) -> Result<(Option<String>, Option<(u32, String)>), isize> {
    let cwd = linux_initial_cwd_from_user_ptr(cwd)?;
    let service = service
        .map(|(pid, ptr)| linux_initial_socket_path(ptr).map(|path| (pid, path)))
        .transpose()?;
    Ok((cwd, service))
}

#[cfg(not(test))]
fn linux_initial_cwd_from_user_ptr(cwd_ptr: u64) -> Result<Option<String>, isize> {
    if cwd_ptr == 0 {
        return Ok(None);
    }
    let raw = proc_image_read_cstr(cwd_ptr, 4096).ok_or(-abi::errno::EFAULT)?;
    let raw = core::str::from_utf8(raw.as_slice()).map_err(|_| -abi::errno::EINVAL)?;
    normalize_initial_cwd(raw).map(Some)
}
