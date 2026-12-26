//! The producer-only seal frontier. A 0400 receipt is never made writable
//! again. Re-entry checks exact expected bytes and the signed original inode;
//! it never interprets a foreign file as an unfinished publication.
use super::{
    Binding, DIRECTORY, FILE, PLAN_DIRECTORY, PLAN_FILE,
    namespace::{self, Check},
};
use crate::{fsio, native_resources::PreparedFile, protected_data as data};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
    time::UNIX_EPOCH,
};

fn namespace(binding: &PreparedFile) -> io::Result<()> {
    if !binding.directory.unchanged(true) {
        return Err(data::invalid(
            "containerization_producer_reservation_directory_changed",
        ));
    }
    for entry in fs::read_dir(&binding.directory.path)? {
        if entry?.path() != binding.path {
            return Err(data::invalid(
                "containerization_producer_unknown_reservation_entry",
            ));
        }
    }
    Ok(())
}

pub(super) fn reserve(owner: &Path) -> io::Result<PreparedFile> {
    reserve_exact(owner, DIRECTORY, FILE)
}

pub(super) fn reserve_plan(owner: &Path) -> io::Result<PreparedFile> {
    reserve_exact(owner, PLAN_DIRECTORY, PLAN_FILE)
}

fn reserve_exact(owner: &Path, directory: &str, name: &str) -> io::Result<PreparedFile> {
    let original = data::Directory::private(owner)?;
    let directory = owner.join(directory);
    fs::DirBuilder::new().mode(0o700).create(&directory)?;
    fsio::fsync_dir(owner)?;
    let path = directory.join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(&path)?;
    crate::fsio::sync_file(&file)?;
    fsio::fsync_dir(&directory)?;
    let binding = PreparedFile::observe(&path, &file)?;
    verify_empty(&binding)?;
    if !original.unchanged() {
        return Err(data::invalid("containerization_producer_owner_changed"));
    }
    Ok(binding)
}

pub(super) fn verify_empty(binding: &PreparedFile) -> io::Result<()> {
    namespace(binding)?;
    let identity = binding.identity_at(&binding.path, &[1])?;
    if identity.size != 0 {
        return Err(data::invalid(
            "containerization_producer_reservation_not_empty",
        ));
    }
    Ok(())
}

fn object_at(
    binding: &PreparedFile,
    path: &Path,
    links: u64,
    mode: u32,
) -> io::Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    let created = u64::try_from(
        m.created()?
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos(),
    )
    .map_err(io::Error::other)?;
    if !m.is_file()
        || m.file_type().is_symlink()
        || m.dev() != binding.identity.device
        || m.ino() != binding.identity.inode
        || m.uid() != binding.identity.uid
        || m.mode() & 0o7777 != mode
        || m.nlink() != links
        || created != binding.created_unix_ns
    {
        return Err(data::invalid(
            "containerization_producer_reserved_inode_changed",
        ));
    }
    Ok(m)
}

#[derive(PartialEq, Eq)]
struct View {
    mask: u8,
    mode: u32,
    bytes: Vec<u8>,
    identity: data::Identity,
}
impl View {
    fn unchanged(
        &self,
        binding: &PreparedFile,
        destination: &Path,
        expected: &[u8],
        final_mode: u32,
    ) -> io::Result<()> {
        if inspect(binding, destination, expected, final_mode)? != *self {
            return Err(data::invalid("containerization_producer_version_changed"));
        }
        Ok(())
    }
    fn descriptor_matches(&self, descriptor: &File) -> io::Result<()> {
        if data::Identity::from(&descriptor.metadata()?) != self.identity {
            return Err(data::invalid(
                "containerization_producer_descriptor_changed",
            ));
        }
        Ok(())
    }
}

/// Legal masks are private-only, both links, and public-only. A sealed
/// public link always has the final mode and all expected bytes.
fn inspect(
    binding: &PreparedFile,
    destination: &Path,
    expected: &[u8],
    final_mode: u32,
) -> io::Result<View> {
    namespace(binding)?;
    if !matches!(final_mode, 0o400 | 0o600) || expected.is_empty() || expected.len() > 16 << 20 {
        return Err(data::invalid("containerization_producer_payload_invalid"));
    }
    let paths = [&binding.path, destination];
    let mask = (u8::from(fsio::lexists(paths[0]))) | (u8::from(fsio::lexists(paths[1])) << 1);
    if !matches!(mask, 1..=3) {
        return Err(data::invalid("containerization_producer_topology_invalid"));
    }
    let count = mask.count_ones() as u64;
    let primary = if mask & 1 != 0 { paths[0] } else { paths[1] };
    let mode = fs::symlink_metadata(primary)?.mode() & 0o7777;
    if (mask & 2 != 0 || mode != 0o600) && mode != final_mode {
        return Err(data::invalid("containerization_producer_seal_mode_invalid"));
    }
    let mut observed = None;
    let mut identity = None;
    for (i, path) in paths.into_iter().enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let before = object_at(binding, path, count, mode)?;
        if before.len() > expected.len() as u64 {
            return Err(data::invalid("containerization_producer_payload_changed"));
        }
        let bytes = fsio::stable_read(path, expected.len(), &[count], Some(mode))?;
        let before = data::Identity::from(&before);
        if data::Identity::from(&object_at(binding, path, count, mode)?) != before
            || identity
                .as_ref()
                .is_some_and(|previous| *previous != before)
        {
            return Err(data::invalid("containerization_producer_version_changed"));
        }
        identity = Some(before);
        if !expected.starts_with(&bytes)
            || (mask & 2 != 0 || mode == 0o400) && bytes != expected
            || observed.as_ref().is_some_and(|prior| *prior != bytes)
        {
            return Err(data::invalid("containerization_producer_payload_changed"));
        }
        observed = Some(bytes);
    }
    namespace(binding)?;
    Ok(View {
        mask,
        mode,
        bytes: observed.unwrap(),
        identity: identity.unwrap(),
    })
}

pub(super) fn verify_published(
    binding: &PreparedFile,
    destination: &Path,
    expected: &[u8],
    final_mode: u32,
) -> io::Result<()> {
    if inspect(binding, destination, expected, final_mode)?.mask & 2 == 0 {
        return Err(data::invalid(
            "containerization_producer_publication_incomplete",
        ));
    }
    Ok(())
}

pub(super) fn verify_closed(
    binding: &PreparedFile,
    destination: &Path,
    expected: &[u8],
    final_mode: u32,
) -> io::Result<()> {
    if inspect(binding, destination, expected, final_mode)?.mask != 2 {
        return Err(data::invalid(
            "containerization_producer_private_link_not_retired",
        ));
    }
    Ok(())
}

/// The caller has already validated the signed producer kind, exact
/// destination, current owner/source and durable publication plan. Every
/// effect rechecks that fence and the exact held version observed before it.
pub(super) fn publish(
    binding: &PreparedFile,
    destination: &Path,
    expected: &[u8],
    final_mode: u32,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    publish_inner(
        binding,
        destination,
        expected,
        final_mode,
        None,
        &mut |_| fence(),
    )
}

/// Only this successful receipt-link primitive constructs this value. Its
/// fields are private; it cannot be cloned, decoded or used a second time.
pub(super) struct LinkWitness {
    scope: namespace::Scope,
    transition: namespace::Transition,
}
impl LinkWitness {
    pub(super) fn consume(
        self,
        binding: &Binding,
        plan: &[u8],
        receipt: &[u8],
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<namespace::Transition> {
        self.scope.matches(binding, plan, receipt)?;
        self.transition.require_current(observe)?;
        Ok(self.transition)
    }
}

pub(super) fn publish_receipt(
    binding: &Binding,
    plan: &[u8],
    expected: &[u8],
    fence: &mut impl FnMut(Check<LinkWitness>) -> io::Result<()>,
) -> io::Result<()> {
    binding.validate(binding.reservation.directory.path.parent().unwrap())?;
    publish_inner(
        &binding.reservation,
        &binding.destination,
        expected,
        binding.kind.mode(),
        Some(namespace::Scope::new(binding, plan, expected)),
        fence,
    )
}

fn publish_inner(
    binding: &PreparedFile,
    destination: &Path,
    expected: &[u8],
    final_mode: u32,
    mut scope: Option<namespace::Scope>,
    fence: &mut impl FnMut(Check<LinkWitness>) -> io::Result<()>,
) -> io::Result<()> {
    let parent =
        data::Directory::protected(destination.parent().ok_or_else(|| {
            data::invalid("containerization_producer_destination_parent_missing")
        })?)?;
    let mut view = inspect(binding, destination, expected, final_mode)?;
    let primary = if view.mask & 1 != 0 {
        &binding.path
    } else {
        destination
    };
    let descriptor = OpenOptions::new()
        .read(true)
        .write(view.mask == 1 && view.mode == 0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(primary)?;
    view.descriptor_matches(&descriptor)?;
    let check = |view: &View,
                 fence: &mut dyn FnMut(Check<LinkWitness>) -> io::Result<()>|
     -> io::Result<()> {
        view.unchanged(binding, destination, expected, final_mode)?;
        view.descriptor_matches(&descriptor)?;
        fence(Check::Full)?;
        if !parent.unchanged() {
            return Err(data::invalid(
                "containerization_producer_destination_parent_changed",
            ));
        }
        view.unchanged(binding, destination, expected, final_mode)?;
        view.descriptor_matches(&descriptor)
    };
    check(&view, fence)?;
    if view.mask == 1 && view.mode == 0o600 {
        let mut output = &descriptor;
        let mut offset = view.bytes.len();
        output.seek(SeekFrom::Start(offset as u64))?;
        while offset < expected.len() {
            check(&view, fence)?;
            let written = output.write(&expected[offset..expected.len().min(offset + 65536)])?;
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "containerization_producer_write_zero",
                ));
            }
            offset += written;
            let next = inspect(binding, destination, expected, final_mode)?;
            next.descriptor_matches(&descriptor)?;
            if next.mask != 1 || next.mode != 0o600 || next.bytes != expected[..offset] {
                return Err(data::invalid(
                    "containerization_producer_write_frontier_changed",
                ));
            }
            view = next;
        }
        crate::fsio::sync_file(&descriptor)?;
        check(&view, fence)?;
        if final_mode == 0o400 {
            descriptor.set_permissions(fs::Permissions::from_mode(0o400))?;
            crate::fsio::sync_file(&descriptor)?;
            fsio::fsync_dir(&binding.directory.path)?;
            let next = inspect(binding, destination, expected, final_mode)?;
            next.descriptor_matches(&descriptor)?;
            if next.mask != 1
                || next.mode != 0o400
                || next.bytes != view.bytes
                || next.identity.mtime != view.identity.mtime
            {
                return Err(data::invalid(
                    "containerization_producer_seal_frontier_changed",
                ));
            }
            view = next;
        }
        check(&view, fence)?;
    }
    if view.mask == 1 {
        // Also makes a previously observed sealed inode durable on re-entry
        // after a stop between chmod and its original fsync. No chmod rollback.
        crate::fsio::sync_file(&descriptor)?;
        let captured = if scope.is_some() {
            Some(namespace::Capture::open(destination, &mut || {
                fence(Check::Observe)
            })?)
        } else {
            None
        };
        check(&view, fence)?;
        if let Some(capture) = &captured {
            capture.unchanged(&mut || fence(Check::Observe))?;
            let source = std::ffi::CString::new(binding.path.as_os_str().as_bytes())
                .map_err(|_| data::invalid("containerization_producer_reserved_path_invalid"))?;
            let name = capture.name()?;
            // SAFETY: both names and the held destination directory remain
            // live. linkat without flags cannot replace an existing name.
            if unsafe {
                libc::linkat(
                    libc::AT_FDCWD,
                    source.as_ptr(),
                    capture.fd(),
                    name.as_ptr(),
                    0,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
        } else {
            fs::hard_link(&binding.path, destination)?;
        }
        fsio::fsync_dir(&parent.path)?;
        let next = inspect(binding, destination, expected, final_mode)?;
        next.descriptor_matches(&descriptor)?;
        if next.mask != 3
            || next.mode != view.mode
            || next.bytes != view.bytes
            || next.identity.mtime != view.identity.mtime
        {
            return Err(data::invalid(
                "containerization_producer_link_frontier_changed",
            ));
        }
        view = next;
        if let Some(capture) = captured {
            // Failed fsync/frontier/namespace checks never grant a witness.
            // The private+public original links remain available to a fresh
            // recovery, whose entry still performs the full byte read.
            let transition =
                capture.linked(&view.identity, binding.created_unix_ns, &mut || {
                    fence(Check::Observe)
                })?;
            fence(Check::Changed(LinkWitness {
                scope: scope.take().unwrap(),
                transition,
            }))?;
        }
        check(&view, fence)?;
    }
    if view.mask == 3 {
        check(&view, fence)?;
        // A previous owner may have stopped after link but before fsync.
        // Prove the public name durable before retiring the private link.
        crate::fsio::sync_file(&descriptor)?;
        fsio::fsync_dir(&parent.path)?;
        check(&view, fence)?;
        fs::remove_file(&binding.path)?;
        fsio::fsync_dir(&binding.directory.path)?;
        let next = inspect(binding, destination, expected, final_mode)?;
        next.descriptor_matches(&descriptor)?;
        if next.mask != 2
            || next.mode != view.mode
            || next.bytes != view.bytes
            || next.identity.mtime != view.identity.mtime
        {
            return Err(data::invalid(
                "containerization_producer_retire_frontier_changed",
            ));
        }
        view = next;
        check(&view, fence)?;
    }
    if view.mask != 2 {
        return Err(data::invalid(
            "containerization_producer_publication_incomplete",
        ));
    }
    check(&view, fence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture {
        _temp: tempfile::TempDir,
        binding: PreparedFile,
        destination: PathBuf,
    }
    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let owner = root.join("owner");
        fs::DirBuilder::new().mode(0o700).create(&owner).unwrap();
        let output = root.join("output");
        fs::DirBuilder::new().mode(0o700).create(&output).unwrap();
        Fixture {
            binding: reserve(&owner).unwrap(),
            destination: output.join("producer.json"),
            _temp: temp,
        }
    }

    #[test]
    fn the_signed_inode_survives_every_seal_and_publication_frontier() {
        let payload = b"{\"complete\":true}\n";
        for mode in [0o400, 0o600] {
            for frontier in ["written", "sealed", "linked", "unlinked"] {
                if frontier == "sealed" && mode == 0o600 {
                    continue;
                }
                let f = fixture();
                let mut stopped = false;
                let result = publish(&f.binding, &f.destination, payload, mode, &mut || {
                    let private = fs::symlink_metadata(&f.binding.path).ok();
                    let public = fs::symlink_metadata(&f.destination).ok();
                    let reached = match frontier {
                        "written" => {
                            private.as_ref().is_some_and(|m| {
                                m.len() == payload.len() as u64 && m.mode() & 0o777 == 0o600
                            }) && public.is_none()
                        }
                        "sealed" => {
                            private.as_ref().is_some_and(|m| m.mode() & 0o777 == 0o400)
                                && public.is_none()
                        }
                        "linked" => private.is_some() && public.is_some(),
                        "unlinked" => private.is_none() && public.is_some(),
                        _ => unreachable!(),
                    };
                    if reached && !stopped {
                        stopped = true;
                        return Err(io::Error::new(io::ErrorKind::Interrupted, frontier));
                    }
                    Ok(())
                });
                assert!(stopped, "{mode:o} {frontier}");
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
                if frontier == "linked" {
                    verify_published(&f.binding, &f.destination, payload, mode).unwrap();
                    assert!(verify_closed(&f.binding, &f.destination, payload, mode).is_err());
                }
                publish(&f.binding, &f.destination, payload, mode, &mut || Ok(())).unwrap();
                verify_closed(&f.binding, &f.destination, payload, mode).unwrap();
                let metadata = fs::metadata(&f.destination).unwrap();
                assert_eq!(metadata.ino(), f.binding.identity.inode);
                assert_eq!(metadata.nlink(), 1);
                assert_eq!(metadata.mode() & 0o777, mode);
                assert_eq!(fs::read(&f.destination).unwrap(), payload);
                assert!(!fsio::lexists(&f.binding.path));
                publish(&f.binding, &f.destination, payload, mode, &mut || Ok(())).unwrap();
            }
        }
    }

    #[test]
    fn a_version_change_inside_the_effect_fence_never_becomes_the_new_baseline() {
        let payload = b"{\"complete\":true}\n";
        for frontier in ["empty", "written", "sealed", "linked"] {
            let f = fixture();
            let mut changed = false;
            let result = publish(&f.binding, &f.destination, payload, 0o400, &mut || {
                let private = fs::metadata(&f.binding.path)?;
                let reached = match frontier {
                    "empty" => private.len() == 0,
                    "written" => {
                        private.len() == payload.len() as u64 && private.mode() & 0o777 == 0o600
                    }
                    "sealed" => private.mode() & 0o777 == 0o400 && !f.destination.exists(),
                    "linked" => f.destination.exists(),
                    _ => unreachable!(),
                };
                if reached && !changed {
                    let bytes = fs::read(&f.binding.path)?;
                    let original_mode = private.mode() & 0o777;
                    crate::test_files::next_file_time();
                    fs::set_permissions(&f.binding.path, fs::Permissions::from_mode(0o600))?;
                    fs::write(&f.binding.path, &bytes)?;
                    let descriptor = OpenOptions::new().write(true).open(&f.binding.path)?;
                    descriptor.set_times(fs::FileTimes::new().set_modified(private.modified()?))?;
                    fs::set_permissions(
                        &f.binding.path,
                        fs::Permissions::from_mode(original_mode),
                    )?;
                    changed = true;
                }
                Ok(())
            });
            assert!(changed, "{frontier}");
            assert!(result.is_err(), "{frontier}");
            assert!(
                f.binding.path.exists(),
                "private inode must remain at {frontier}"
            );
            assert_eq!(
                fs::metadata(&f.binding.path).unwrap().ino(),
                f.binding.identity.inode
            );
            assert_eq!(f.destination.exists(), frontier == "linked");
        }
    }

    #[test]
    fn rebinding_or_unknown_names_during_the_fence_are_preserved() {
        for mutation in ["replacement", "extra-entry"] {
            let f = fixture();
            let retained = f
                .binding
                .directory
                .path
                .parent()
                .unwrap()
                .join("original-retained.bin");
            let extra = f.binding.directory.path.join("unknown.bin");
            let mut changed = false;
            let result = publish(&f.binding, &f.destination, b"{}\n", 0o400, &mut || {
                if !changed {
                    if mutation == "replacement" {
                        fs::rename(&f.binding.path, &retained)?;
                        fs::write(&f.binding.path, b"")?;
                        fs::set_permissions(&f.binding.path, fs::Permissions::from_mode(0o600))?;
                    } else {
                        fs::write(&extra, b"keep unknown original")?;
                    }
                    changed = true;
                }
                Ok(())
            });
            assert!(result.is_err());
            assert!(!f.destination.exists());
            if mutation == "replacement" {
                assert_eq!(
                    fs::metadata(retained).unwrap().ino(),
                    f.binding.identity.inode
                );
                assert_eq!(fs::read(f.binding.path).unwrap(), b"");
            } else {
                assert_eq!(fs::read(extra).unwrap(), b"keep unknown original");
            }
        }
    }

    #[test]
    fn sealed_partial_bytes_and_foreign_destinations_are_preserved() {
        let payload = b"{\"complete\":true}\n";
        let f = fixture();
        fs::write(&f.binding.path, b"{").unwrap();
        fs::set_permissions(&f.binding.path, fs::Permissions::from_mode(0o400)).unwrap();
        assert!(publish(&f.binding, &f.destination, payload, 0o400, &mut || Ok(())).is_err());
        assert_eq!(fs::read(&f.binding.path).unwrap(), b"{");
        assert_eq!(fs::metadata(&f.binding.path).unwrap().mode() & 0o777, 0o400);
        assert!(!f.destination.exists());
        let f = fixture();
        fs::write(&f.destination, b"foreign").unwrap();
        let before = data::Identity::at(&f.destination).unwrap();
        assert!(publish(&f.binding, &f.destination, payload, 0o400, &mut || Ok(())).is_err());
        assert_eq!(fs::read(&f.destination).unwrap(), b"foreign");
        assert!(before.unchanged(&f.destination));
        verify_empty(&f.binding).unwrap();
    }

    #[test]
    fn a_changed_reservation_or_unknown_namespace_is_never_repaired() {
        for mutation in ["inode", "bytes", "extra-entry"] {
            let f = fixture();
            let parent = f.binding.directory.path.parent().unwrap();
            let saved = parent.join("original.bin");
            match mutation {
                "inode" => {
                    fs::rename(&f.binding.path, &saved).unwrap();
                    fs::write(&f.binding.path, b"").unwrap();
                    fs::set_permissions(&f.binding.path, fs::Permissions::from_mode(0o600))
                        .unwrap();
                }
                "bytes" => fs::write(&f.binding.path, b"foreign").unwrap(),
                "extra-entry" => {
                    fs::write(f.binding.directory.path.join("foreign"), b"keep").unwrap()
                }
                _ => unreachable!(),
            }
            let before = fs::read(&f.binding.path).unwrap();
            assert!(publish(&f.binding, &f.destination, b"{}\n", 0o400, &mut || Ok(())).is_err());
            assert_eq!(fs::read(&f.binding.path).unwrap(), before);
            assert!(!f.destination.exists());
            if mutation == "inode" {
                assert_eq!(fs::metadata(saved).unwrap().ino(), f.binding.identity.inode);
            }
            if mutation == "extra-entry" {
                assert_eq!(
                    fs::read(f.binding.directory.path.join("foreign")).unwrap(),
                    b"keep"
                );
            }
        }
    }
}
