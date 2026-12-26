//! Invocation-local observations for the two C1 namespace effects. These
//! are neither persisted authority nor a claim about unobserved same-uid
//! interference. The original parent/asset observations are never replaced.
use super::Binding;
use crate::{fsio, protected_data as data};
use std::{
    ffi::{CStr, CString},
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

pub(super) fn birth(metadata: &fs::Metadata) -> io::Result<u64> {
    u64::try_from(
        metadata
            .created()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| data::invalid("containerization_asset_birth_invalid"))?
            .as_nanos(),
    )
    .ok()
    .filter(|value| *value > 0)
    .ok_or_else(|| data::invalid("containerization_asset_birth_invalid"))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    identity: data::Identity,
    birth: u64,
}
fn entry_at(directory: &File, path: &Path, name: &CStr) -> io::Result<Entry> {
    // SAFETY: fstatat only writes the initialized plain stat buffer; the
    // held directory and NUL-terminated single-component name remain live.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let identity = data::Identity {
        device: st.st_dev as u64,
        inode: st.st_ino,
        size: st.st_size as u64,
        nlink: st.st_nlink as u64,
        mode: st.st_mode as u32,
        uid: st.st_uid,
        mtime: (st.st_mtime, st.st_mtime_nsec),
        ctime: (st.st_ctime, st.st_ctime_nsec),
    };
    // Metadata::created provides the same birth-time contract as Asset on
    // each supported host. Its named object must equal the held-FD lookup;
    // the containing directory's exact version is checked around every entry.
    let named = fs::symlink_metadata(path)?;
    if data::Identity::from(&named) != identity {
        return Err(data::invalid("containerization_namespace_entry_rebound"));
    }
    Ok(Entry {
        identity,
        birth: birth(&named)?,
    })
}

struct Stream(*mut libc::DIR);
impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: this stream uniquely owns its directory descriptor.
        unsafe {
            libc::closedir(self.0);
        }
    }
}
#[cfg(target_os = "macos")]
unsafe fn errno() -> *mut libc::c_int {
    unsafe { libc::__error() }
}
#[cfg(not(target_os = "macos"))]
unsafe fn errno() -> *mut libc::c_int {
    unsafe { libc::__errno_location() }
}

/// Only this C1 callback family distinguishes a full input check from the
/// original owner's small fence used while observing a changed namespace.
pub(super) enum Check<W> {
    Full,
    Observe,
    Changed(W),
}

const ROSTER_DOMAIN: &[u8] = b"Kagiroi.C1LocalNamespaceObservationV1\0";
const NAME_OFFSET: usize = std::mem::offset_of!(libc::dirent, d_name);
const NAME_CAPACITY: usize = std::mem::size_of::<libc::dirent>() - NAME_OFFSET;

impl Entry {
    /// Eleven fixed-width words, little endian: device/inode/size/nlink,
    /// mode/uid are u64; mtime(sec,nsec)/ctime(sec,nsec) are i64; birth is
    /// u64. The field order and signedness belong to the domain above.
    fn frame(&self) -> [u8; 88] {
        let i = &self.identity;
        let words = [
            i.device.to_le_bytes(),
            i.inode.to_le_bytes(),
            i.size.to_le_bytes(),
            i.nlink.to_le_bytes(),
            u64::from(i.mode).to_le_bytes(),
            u64::from(i.uid).to_le_bytes(),
            i.mtime.0.to_le_bytes(),
            i.mtime.1.to_le_bytes(),
            i.ctime.0.to_le_bytes(),
            i.ctime.1.to_le_bytes(),
            self.birth.to_le_bytes(),
        ];
        let mut frame = [0; 88];
        for (slot, word) in frame.chunks_exact_mut(8).zip(words) {
            slot.copy_from_slice(&word);
        }
        frame
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Roster {
    other_count: u64,
    other_digest: [u8; 32],
    target_count: u64,
    target: Option<Entry>,
}
impl Roster {
    fn same_others(&self, other: &Self) -> bool {
        self.other_count == other.other_count && self.other_digest == other.other_digest
    }
}

struct RosterBuilder<'a> {
    target_name: &'a CStr,
    digest: sha2::Sha256,
    other_count: u64,
    target_count: u64,
    target: Option<Entry>,
}
impl<'a> RosterBuilder<'a> {
    fn new(target_name: &'a CStr) -> Self {
        use sha2::Digest;
        let mut digest = sha2::Sha256::new();
        digest.update(ROSTER_DOMAIN);
        Self {
            target_name,
            digest,
            other_count: 0,
            target_count: 0,
            target: None,
        }
    }
    fn entry(&mut self, name: &CStr, value: Entry) -> io::Result<()> {
        use sha2::Digest;
        let bytes = name.to_bytes();
        if bytes.is_empty()
            || bytes.len() >= NAME_CAPACITY
            || bytes.contains(&b'/')
            || bytes == b"."
            || bytes == b".."
        {
            return Err(data::invalid(
                "containerization_namespace_entry_name_invalid",
            ));
        }
        if name == self.target_name {
            self.target_count = self
                .target_count
                .checked_add(1)
                .ok_or_else(|| data::invalid("containerization_namespace_count_overflow"))?;
            if self.target_count != 1 {
                return Err(data::invalid("containerization_namespace_duplicate_target"));
            }
            self.target = Some(value);
        } else {
            self.other_count = self
                .other_count
                .checked_add(1)
                .ok_or_else(|| data::invalid("containerization_namespace_count_overflow"))?;
            self.digest.update(b"entry\0");
            self.digest.update((bytes.len() as u64).to_le_bytes());
            self.digest.update(bytes);
            let frame = value.frame();
            self.digest.update((frame.len() as u64).to_le_bytes());
            self.digest.update(frame);
        }
        Ok(())
    }
    fn finish(mut self) -> io::Result<Roster> {
        use sha2::Digest;
        self.other_count
            .checked_add(self.target_count)
            .ok_or_else(|| data::invalid("containerization_namespace_count_overflow"))?;
        self.digest.update(b"end\0");
        self.digest.update(self.other_count.to_le_bytes());
        Ok(Roster {
            other_count: self.other_count,
            other_digest: self.digest.finalize().into(),
            target_count: self.target_count,
            target: self.target,
        })
    }
}

enum Step {
    Skip,
    Entry(CString, Entry),
    End,
}

fn read_roster(
    target: &CStr,
    next: &mut impl FnMut() -> io::Result<Step>,
    observe: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<Roster> {
    observe()?;
    let mut roster = RosterBuilder::new(target);
    loop {
        observe()?;
        let step = next()?;
        let ended = match step {
            Step::Skip => false,
            Step::Entry(name, value) => {
                roster.entry(&name, value)?;
                false
            }
            Step::End => true,
        };
        observe()?;
        if ended {
            break;
        }
    }
    let roster = roster.finish()?;
    observe()?;
    Ok(roster)
}

fn directory_name(bytes: &[u8]) -> io::Result<CString> {
    if bytes.is_empty() || bytes.len() > NAME_CAPACITY {
        return Err(data::invalid(
            "containerization_namespace_partial_directory_entry",
        ));
    }
    CStr::from_bytes_until_nul(bytes)
        .map(CStr::to_owned)
        .map_err(|_| data::invalid("containerization_namespace_partial_directory_entry"))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Snapshot {
    version: data::Identity,
    birth: u64,
    roster: Roster,
}
fn parent_version(file: &File, directory: &data::Directory) -> io::Result<(data::Identity, u64)> {
    let held = file.metadata()?;
    let named = fs::symlink_metadata(&directory.path)?;
    let version = data::Identity::from(&held);
    let created = birth(&held)?;
    if !directory.unchanged()
        || data::Identity::from(&named) != version
        || birth(&named)? != created
    {
        return Err(data::invalid("containerization_namespace_parent_changed"));
    }
    Ok((version, created))
}
impl Snapshot {
    fn read(
        file: &File,
        directory: &data::Directory,
        target: &CStr,
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        observe()?;
        let (version, created) = parent_version(file, directory)?;
        let fd = unsafe {
            libc::openat(
                file.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            let error = io::Error::last_os_error();
            unsafe {
                drop(File::from_raw_fd(fd));
            }
            return Err(error);
        }
        let stream = Stream(stream);
        // A transient name is bounded by the native dirent ABI, not a new
        // roster/node limit. No map, sort vector or directory-sized buffer
        // survives a step. The OS is not assumed to preserve enumeration
        // order: a changed order is an unknown observation and is rejected.
        let roster = read_roster(
            target,
            &mut || {
                unsafe {
                    *errno() = 0;
                }
                let entry = unsafe { libc::readdir(stream.0) };
                if entry.is_null() {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(0) {
                        return Err(error);
                    }
                    return Ok(Step::End);
                }
                let length = (unsafe { (*entry).d_reclen } as usize)
                    .checked_sub(NAME_OFFSET)
                    .filter(|size| *size > 0 && *size <= NAME_CAPACITY)
                    .ok_or_else(|| {
                        data::invalid("containerization_namespace_partial_directory_entry")
                    })?;
                // SAFETY: only this returned record's bounded d_reclen is read,
                // never an unbounded C string or the next directory record.
                let bytes = unsafe {
                    std::slice::from_raw_parts(entry.cast::<u8>().add(NAME_OFFSET), length)
                };
                let name = directory_name(bytes)?;
                if name.to_bytes() == b"." || name.to_bytes() == b".." {
                    return Ok(Step::Skip);
                }
                let value = entry_at(
                    file,
                    &directory
                        .path
                        .join(std::ffi::OsStr::from_bytes(name.to_bytes())),
                    &name,
                )?;
                if parent_version(file, directory)? != (version.clone(), created) {
                    return Err(data::invalid(
                        "containerization_namespace_changed_during_scan",
                    ));
                }
                Ok(Step::Entry(name, value))
            },
            observe,
        )?;
        if parent_version(file, directory)? != (version.clone(), created) {
            return Err(data::invalid(
                "containerization_namespace_changed_during_scan",
            ));
        }
        observe()?;
        if parent_version(file, directory)? != (version.clone(), created) {
            return Err(data::invalid(
                "containerization_namespace_changed_after_scan",
            ));
        }
        Ok(Self {
            version,
            birth: created,
            roster,
        })
    }
}

/// The primitive holds this descriptor before its syscall. Neither a
/// caller-provided metadata refresh nor an existing/no-op frontier can mint
/// a transition from it; the concrete Link/UnlinkWitness types are private
/// to the primitives which perform those successful syscalls.
pub(super) struct Capture {
    directory: data::Directory,
    file: File,
    destination: PathBuf,
    before: Snapshot,
}
impl Capture {
    pub(super) fn open(
        destination: &Path,
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        observe()?;
        let directory = data::Directory::protected(
            destination
                .parent()
                .ok_or_else(|| data::invalid("containerization_namespace_parent_missing"))?,
        )?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&directory.path)?;
        let before = Snapshot::read(&file, &directory, &Self::target_name(destination)?, observe)?;
        Ok(Self {
            directory,
            file,
            destination: destination.into(),
            before,
        })
    }
    pub(super) fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }
    pub(super) fn name(&self) -> io::Result<CString> {
        Self::target_name(&self.destination)
    }
    fn target_name(destination: &Path) -> io::Result<CString> {
        CString::new(
            destination
                .file_name()
                .ok_or_else(|| data::invalid("containerization_namespace_name_missing"))?
                .as_bytes(),
        )
        .map_err(|_| data::invalid("containerization_namespace_name_invalid"))
    }
    pub(super) fn unchanged(&self, observe: &mut dyn FnMut() -> io::Result<()>) -> io::Result<()> {
        if Snapshot::read(&self.file, &self.directory, &self.name()?, observe)? != self.before {
            return Err(data::invalid("containerization_namespace_before_changed"));
        }
        Ok(())
    }
    pub(super) fn linked(
        self,
        identity: &data::Identity,
        created: u64,
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Transition> {
        if self.before.roster.target_count != 0 || self.before.roster.target.is_some() {
            return Err(data::invalid("containerization_namespace_link_not_new"));
        }
        self.finish(
            Some(Entry {
                identity: identity.clone(),
                birth: created,
            }),
            observe,
        )
    }
    pub(super) fn unlinked(
        self,
        identity: &data::Identity,
        created: u64,
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Transition> {
        if self.before.roster.target_count != 1
            || self.before.roster.target
                != Some(Entry {
                    identity: identity.clone(),
                    birth: created,
                })
        {
            return Err(data::invalid(
                "containerization_namespace_unlink_not_original",
            ));
        }
        self.finish(None, observe)
    }
    fn finish(
        self,
        expected: Option<Entry>,
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<Transition> {
        let after = Snapshot::read(&self.file, &self.directory, &self.name()?, observe)?;
        let stable = |v: &data::Identity| (v.device, v.inode, v.mode, v.uid);
        if after.birth != self.before.birth
            || stable(&after.version) != stable(&self.before.version)
            || after.roster.target_count != u64::from(expected.is_some())
            || after.roster.target != expected
            || !after.roster.same_others(&self.before.roster)
            || after.version == self.before.version
        {
            return Err(data::invalid("containerization_namespace_delta_not_exact"));
        }
        Ok(Transition {
            capture: self,
            after,
        })
    }
}

/// No Clone/serde, no durable authority, and no externally constructible
/// fields. A concrete primitive witness is consumed once before this is
/// applied to all original held asset parents in the same Publication.
pub(super) struct Transition {
    capture: Capture,
    after: Snapshot,
}
impl Transition {
    pub(super) fn path(&self) -> &Path {
        &self.capture.directory.path
    }
    pub(super) fn before(&self) -> (&data::Identity, u64) {
        (&self.capture.before.version, self.capture.before.birth)
    }
    pub(super) fn after(&self) -> (&data::Identity, u64) {
        (&self.after.version, self.after.birth)
    }
    pub(super) fn require_current(
        &self,
        observe: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        if Snapshot::read(
            &self.capture.file,
            &self.capture.directory,
            &self.capture.name()?,
            observe,
        )? != self.after
        {
            return Err(data::invalid("containerization_namespace_after_changed"));
        }
        Ok(())
    }
}

/// Exact original signed plan/resource scope; no new key or authority.
pub(super) struct Scope {
    binding: Binding,
    plan: String,
    receipt: String,
}
impl Scope {
    pub(super) fn new(binding: &Binding, plan: &[u8], receipt: &[u8]) -> Self {
        Self {
            binding: binding.clone(),
            plan: fsio::sha256_label(plan),
            receipt: fsio::sha256_label(receipt),
        }
    }
    pub(super) fn matches(&self, binding: &Binding, plan: &[u8], receipt: &[u8]) -> io::Result<()> {
        if self.binding != *binding
            || self.plan != fsio::sha256_label(plan)
            || self.receipt != fsio::sha256_label(receipt)
        {
            return Err(data::invalid(
                "containerization_namespace_witness_scope_mismatch",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
