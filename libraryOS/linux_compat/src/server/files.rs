//! Kind Files (stage 5c, `abi::compat_connection`): the ordinary file names
//! of the Linux groups that have no private workspace and unchanged
//! credentials, below `/tmp`, `/root` and `/home`, are this server's, in one
//! mount all such groups share.
//!
//! A group opens its own files connection; the Kernel stamps it and admits
//! only that group's rings on it. A name request (mkdir, open, stat, rename,
//! link, unlink, symlink, readlink, chmod, access) is served on the files
//! mount, relative to its root or to a directory the server issued on that
//! connection. An open registers a reference for the description on the
//! connection, issues it to the Kernel (which binds the reference there and
//! keeps it for the group's descriptor) and answers it with the regular
//! file's inode. The descriptor's operations, adoptions and retirement are
//! those of a workspace description (`direct_read`), with this mount's own
//! custody. A link, a rename or an unlink changes names only: a description
//! keeps its file, and an unlinked file lives until its last description is
//! retired.
//!
//! The mount is the upper layer of an overlay over the read-only boot
//! archive (`abi::compat_connection::OPEN_MERGED_V1`): its root is `/`, it
//! answers `RESULT_LOWER_V1` for a name it lacks where it merges with the
//! lower layer. LinuxCompat reads the boot index for metadata of a stable
//! lower name. The caller's libOS still combines routes for followed links
//! that can cross back to the upper layer. The server keeps
//! whiteouts for removed lower names and directories that hide the lower
//! ones, and publishes the directories whose names it changed in every
//! connection's control page, so that a name of none of them is looked up
//! below without asking here.
//!
//! Below `/opt/kagiroi/pkg` the groups read the package store (`store_mount`)
//! through a mount of their own beside the overlay: installed programs find
//! their files, and nobody changes them (EROFS). Its descriptions carry the
//! store's mount number; the prefix counts as a changed directory, so names
//! below it are asked here. `/home` is the persistent volume's
//! (`persistent_home`) in the same way, when this machine has a disk for it:
//! what these programs save there is there after a restart.
use super::direct_read::Direct;
use super::file_position::named_length;
use super::node_secret;
use super::persistent_home;
use super::private_workspace::mount::WorkspaceMount;
use super::reopen_wire;
use super::store_mount;
use super::vfs_mount::{BackendMount, FOLDERS};
use super::watch::{Target, Watches};
use super::watch_wire;
use crate::workspace_client::mapped_boot_index;
use abi::boot_view::{self as boot, View};
use abi::compat_connection::{self as ring, FilesNameRequestV1};
use abi::linux_workspace::{
    self as wire, WorkspaceIdentity, WorkspaceOperation as Op, WorkspaceRequest,
    WorkspaceRequestHeader,
};
use abi::vfs_mount::{mount_of_token, mount_root_token};
use abi::withheld::{self, Place};
use alloc::vec::Vec;

/// The files mount's bounds: nodes, bytes and open descriptions. A `git
/// clone` or `npm install` reaches tens of thousands of files, so the node cap
/// is high. All of it lies in the server's own heap, 64 MiB in the smallest
/// images, and `MAX_BYTES` counts everything the mount keeps there: 65,536
/// empty files with short names are about 16 MiB and leave 28 MiB for bytes.
/// Past it a program is told ENOSPC, before the heap has no block to give
/// (which would end the server for everybody). The other 20 MiB are the
/// server's: 8 MiB for the work of a request, the rest for the watches
/// (`watch.rs`), the tree of `/home` and the connections.
const MAX_NODES: usize = 65536;
const MAX_BYTES: usize = 44 << 20;
const MAX_OPEN: usize = 1024;
/// The namespace word of the mount's identity, which is the server's own.
const FILES_NAMESPACE: u32 = 1;

pub(super) struct Files {
    identity: WorkspaceIdentity,
    pub(super) mount: WorkspaceMount,
    /// The package store, once it is served.
    pub(super) store: Option<BackendMount>,
    /// The persistent `/home`, from the first name below it on.
    pub(super) home: Option<BackendMount>,
    /// The same disk, as the one folder that is a program's own
    /// (`abi::withheld::own`).
    pub(super) own: Option<BackendMount>,
    /// What the group of the request being served may not do with names.
    withheld: u32,
    pub(super) direct: Direct,
    /// Who hears of the changes here, and of the home's.
    pub(super) watches: Watches,
    #[cfg(any(
        test,
        all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        )
    ))]
    pub(super) trial: super::file_trial::Trial,
    input: Vec<u8>,
    output: Vec<u8>,
    /// The generation of the changed directories every known connection
    /// was given.
    published: u64,
}

/// Times one name may go from a mount to another (Linux follows 40 links).
const MAX_HOPS: usize = 40;

/// A name request's answer: the result word and its bytes.
pub(super) struct Answer {
    pub result: i64,
    pub data: Vec<u8>,
}

impl Files {
    /// The files mount of the Kernel's files `generation`, served by `server`.
    pub(super) fn new(server: u32, generation: u64) -> Option<Self> {
        let identity = WorkspaceIdentity {
            root_pid: server,
            fs_namespace: FILES_NAMESPACE,
            generation,
        };
        let mount = WorkspaceMount::files(identity, MAX_NODES, MAX_BYTES, MAX_OPEN).ok()?;
        Some(Self {
            identity,
            mount,
            store: None,
            home: None,
            own: None,
            withheld: 0,
            direct: Direct::for_files(identity),
            watches: Watches::new(crate::api::unix_socket::channels()),
            #[cfg(any(
                test,
                all(
                    feature = "resident-images",
                    target_arch = "aarch64",
                    target_os = "none"
                )
            ))]
            trial: super::file_trial::Trial::default(),
            input: Vec::new(),
            output: Vec::new(),
            published: 0,
        })
    }

    /// Bind the protected alias for this server's address space.
    pub(super) fn bind_boot_index(&mut self) {
        self.mount.boot = self.mount.boot.or_else(mapped_boot_index);
    }

    /// Give every known connection the changed directories' table, when it
    /// changed since (or `always`, for a connection just learned).
    pub(super) fn publish_changed(&mut self, always: bool) {
        let (generation, bits) = self.mount.changed();
        if always || generation != self.published {
            self.direct.publish_changed(generation, bits);
            self.published = generation;
        }
    }

    /// Shows the package store at its prefix once it is served.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub(super) fn show_store(&mut self) {
        if self.store.is_none()
            && let Some(store) = store_mount::for_files(self.identity)
        {
            self.put_store(store);
        }
    }

    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    pub(super) fn put_store(&mut self, store: BackendMount) {
        self.store = Some(store);
        self.mount.claim(store_mount::PREFIX.as_bytes());
        self.publish_changed(false);
    }

    pub(super) fn put_home(&mut self, [home, own]: [BackendMount; 2]) {
        self.mount.home_inode = Some(home.root_inode());
        self.home = Some(home);
        self.own = Some(own);
    }

    /// Whether the group has a folder of its own, which its mount then shows.
    fn stands_in_own(&mut self) -> bool {
        withheld::own_of(self.withheld)
            .zip(self.own.as_mut())
            .is_some_and(|(number, own)| own.stand(number).is_ok())
    }

    /// What of `name`, below the home, lies in the folder that is the group's
    /// own.
    fn in_own_folder<'a>(&mut self, name: &'a [u8]) -> Option<&'a [u8]> {
        let number = withheld::own_of(self.withheld)?;
        let name = name.strip_prefix(FOLDERS)?.strip_prefix(b"/")?;
        let folder = self.own.as_mut()?.stand(number).ok()?;
        let mut inside = name.strip_prefix(folder)?;
        if !inside.is_empty() && !inside.starts_with(b"/") {
            return None;
        }
        while let Some(rest) = inside.strip_prefix(b"/") {
            inside = rest;
        }
        Some(if inside.is_empty() { b"." } else { inside })
    }

    /// The mount beside the overlay a description or directory `token` is of.
    pub(super) fn beside(&mut self, token: u64) -> Option<&mut BackendMount> {
        match mount_of_token(token) {
            store_mount::MOUNT => self.store.as_mut(),
            persistent_home::HOME => self.home.as_mut(),
            persistent_home::OWN => self.own.as_mut(),
            _ => None,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.identity.generation
    }

    /// The access mode of a description this mount holds (an adoption).
    pub(super) fn held(&mut self, token: u64) -> Option<(WorkspaceIdentity, u32)> {
        let flags = match mount_of_token(token) {
            0 => self.mount.access_mode(token),
            _ => self.beside(token)?.access_mode(token),
        };
        flags.ok().map(|flags| (self.identity, flags))
    }

    /// Closes the description `token` in the mount that opened it.
    fn release(&mut self, token: u64) {
        let _ = match self.beside(token) {
            Some(mount) => mount.release(token),
            None => self.mount.release(token),
        };
    }

    /// The directory and name for `name` relative to `directory` (a token, or
    /// zero: the root), when it lies in a mount beside the overlay.
    fn placed<'a>(&mut self, directory: u64, name: &'a [u8]) -> Option<Placed<'a>> {
        if mount_of_token(directory) != 0 {
            return self.beside(directory).map(|_| Ok((directory, name)));
        }
        let mut name = name;
        if directory != 0 {
            // An open root is the place every absolute name starts from.
            if !self.mount.is_root(directory) {
                return None;
            }
            while let Some(rest) = [&b"/"[..], b"./", b"../"]
                .iter()
                .find_map(|step| name.strip_prefix(*step))
            {
                name = rest;
            }
        }
        let below = |prefix: &str| match name.strip_prefix(&prefix.as_bytes()[1..])? {
            b"" => Some(&b"."[..]),
            rest => rest.strip_prefix(b"/"),
        };
        if let Some(rest) = below(persistent_home::PREFIX) {
            if self.home.is_none() {
                match home_of(self.identity) {
                    Ok(Some(home)) => self.put_home(home),
                    Ok(None) => return None,
                    Err(errno) => return Some(Err(errno)),
                }
            }
            let (mount, rest) = match self.in_own_folder(rest) {
                Some(inside) => (persistent_home::OWN, inside),
                None => (persistent_home::HOME, rest),
            };
            return Some(Ok((mount_root_token(mount), rest)));
        }
        self.store.as_ref()?;
        let rest = below(store_mount::PREFIX)?;
        Some(Ok((mount_root_token(store_mount::MOUNT), rest)))
    }

    /// `placed`, for an operation on directory entries when `entries`. A
    /// mount's root, asked for by the name it has in the directory above it,
    /// is no entry of the mount: the mount is asked with no name left.
    /// `home/.` stays a name, which Linux refuses otherwise.
    fn placed_entry<'a>(
        &mut self,
        entries: bool,
        directory: u64,
        name: &'a [u8],
    ) -> Option<Placed<'a>> {
        Some(self.placed(directory, name)?.map(|(directory, left)| {
            let root = entries && left == b"." && !name.ends_with(b".");
            (directory, if root { &b""[..] } else { left })
        }))
    }

    /// The description `token` no descriptor holds any more.
    pub(super) fn retire(&mut self, token: u64) {
        #[cfg(any(
            test,
            all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            )
        ))]
        self.trial.close(&mut self.mount, token);
        self.direct.retired(token);
        self.release(token);
    }

    /// Serve the name ring on `slot` of `connection`, once. `issue` is
    /// `SERVICE_OP_ISSUE_FILE_V1` (reference, token, inode, flags). Returns
    /// whether a request was answered.
    pub(super) fn serve_name(
        &mut self,
        connection: u64,
        slot: usize,
        issue: impl FnOnce(u64, u64, u64, u32) -> isize,
    ) -> bool {
        let mut input = core::mem::take(&mut self.input);
        let Some(request) = self.direct.take_name_request(connection, slot, &mut input) else {
            self.input = input;
            return false;
        };
        let answer = if request.op != ring::FILES_OP_NAME_V1 || request.reference != 0 {
            Answer {
                result: ring::RESULT_REFUSED_V1,
                data: Vec::new(),
            }
        } else {
            self.name((connection, slot), &input, issue)
        };
        self.input = input;
        self.direct
            .answer_name(connection, slot, &request, answer.result, &answer.data);
        if answer.data.capacity() > self.output.capacity() {
            self.output = answer.data;
        }
        true
    }

    /// One name request of a connection slot.
    pub(super) fn name(
        &mut self,
        at: (u64, usize),
        frame: &[u8],
        issue: impl FnOnce(u64, u64, u64, u32) -> isize,
    ) -> Answer {
        self.withheld = self.direct.withheld(at.0);
        self.mount.withhold(self.withheld);
        let answer = self.admitted_name(at.0, frame, issue);
        self.mount.withhold(0);
        self.watches.tell();
        answer
    }

    /// `name`, with what the connection's group withholds from itself told to
    /// the mounts.
    fn admitted_name(
        &mut self,
        connection: u64,
        frame: &[u8],
        issue: impl FnOnce(u64, u64, u64, u32) -> isize,
    ) -> Answer {
        let fail = |errno: isize| Answer {
            result: errno as i64,
            data: Vec::new(),
        };
        let Some((request, first, second)) = FilesNameRequestV1::parse(frame) else {
            return fail(-abi::errno::EINVAL);
        };
        // Ordinary names are relative. Do not reinterpret empty name opens.
        if first == reopen_wire::NAME && request.operation == Op::Open as u32 {
            if request.directory == 0
                || request.flags & !(abi::proc_self::O_CLOEXEC | abi::proc_self::O_LARGEFILE) != 0
                || frame != reopen_wire::frame(request.directory, request.flags)
            {
                return fail(-abi::errno::EINVAL);
            }
            let Some(base) = self.direct.readable_token(connection, request.directory) else {
                return fail(-abi::errno::EBADF);
            };
            if mount_of_token(base) != 0 {
                return fail(-abi::errno::ENOENT);
            }
            return match self.mount.reopen_reader(base, request.flags) {
                Ok((token, inode)) => self.issue(
                    connection,
                    token,
                    &inode.to_le_bytes(),
                    request.flags,
                    issue,
                ),
                Err(errno) => fail(errno),
            };
        }
        if request.operation == Op::SyncMapped as u32 {
            let synced = self.sync_mapped(connection, request.directory, frame);
            return Answer {
                result: synced.map_or_else(|errno| errno as i64, |()| 0),
                data: Vec::new(),
            };
        }
        if request.operation == Op::Link as u32 && second == watch_wire::NAME {
            let watched = self.watch(connection, &request, first);
            return Answer {
                result: watched.unwrap_or_else(|errno| errno as i64),
                data: Vec::new(),
            };
        }
        let Some(op) = u16::try_from(request.operation)
            .ok()
            .and_then(|op| Op::try_from(op).ok())
            .filter(|op| NAME_OPERATIONS.contains(op))
        else {
            return fail(-abi::errno::EINVAL);
        };
        let (Some(directory), Some(other_directory)) = (
            self.direct.directory_token(connection, request.directory),
            self.direct
                .directory_token(connection, request.other_directory),
        ) else {
            return fail(-abi::errno::EBADF);
        };
        let output_limit = match op {
            Op::Open => wire::INODE_BYTES as u32,
            _ => request.output_limit,
        };
        // The name of an open directory and fchmod: the description is the
        // handle.
        let (handle, directory) = if matches!(op, Op::Getcwd | Op::Chmod | Op::SetTimes) {
            if request.directory == 0 {
                return fail(-abi::errno::EBADF);
            }
            (directory, 0)
        } else {
            (0, directory)
        };
        if output_limit as usize > op.inline_output_limit() {
            return fail(-abi::errno::EINVAL);
        }
        // The libOS's facts about the lower layer ride in the high half of
        // the mode (`ring::FILES_MODE_*`).
        self.mount.overlay_facts(request.mode);
        let (offset, flags) = match op {
            Op::Truncate => (named_length(request.flags, request.mode), 0),
            _ => (request.mode & 0xffff_ffff, request.flags),
        };
        let header = WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: op as u16,
            subject_pid: self.identity.root_pid,
            workspace: self.identity,
            request_id: 1,
            handle,
            offset,
            flags,
            first_len: first.len() as u16,
            second_len: second.len() as u16,
            input_len: 0,
            output_limit,
            directory,
            other_directory,
        };
        let mut output = core::mem::take(&mut self.output);
        output.clear();
        if output.try_reserve(output_limit as usize).is_err() {
            self.output = output;
            return fail(-abi::errno::ENOMEM);
        }
        output.resize(output_limit as usize, 0);
        // A link may lead from the overlay into a mount beside it, and from
        // there anywhere: the rest of the name is asked again from the root.
        let mut on: Option<Vec<u8>> = None;
        let mut hops = 0;
        let value = loop {
            let (header, name) = match &on {
                Some(path) => (
                    WorkspaceRequestHeader {
                        directory: 0,
                        first_len: path.len() as u16,
                        ..header
                    },
                    path.as_slice(),
                ),
                None => (header, first),
            };
            let (value, next) = match self.beside_overlay(
                header,
                op,
                name,
                second,
                &mut output,
                request.can_resume_open(),
            ) {
                Some(answered) => answered,
                None => {
                    if on.is_some() {
                        // What the libOS found below was found at another name.
                        self.mount.overlay_facts(0);
                    }
                    let request = WorkspaceRequest {
                        header,
                        operation: op,
                        first: name,
                        second,
                        input: &[],
                    };
                    let value = self.mount.dispatch(request, &mut output);
                    let lower = value.is_err_and(|errno| errno as i64 == ring::RESULT_LOWER_V1);
                    let below = lower.then(|| self.mount.lower_path().to_vec());
                    let beside = below.filter(|path| {
                        path.strip_prefix(b"/")
                            .is_some_and(|path| self.placed(0, path).is_some())
                    });
                    (value, beside)
                }
            };
            let Some(next) = next.filter(|_| !matches!(op, Op::Rename | Op::Link)) else {
                if let Some(path) = &on {
                    // The name to look up below is not the asked one any more.
                    let mut below = self.mount.lower_path();
                    if below.is_empty() {
                        below.push(b'/');
                        below.extend_from_slice(path);
                    }
                }
                break value;
            };
            hops += 1;
            if hops > MAX_HOPS {
                break Err(-abi::errno::ELOOP);
            }
            on = Some(match next.strip_prefix(b"/") {
                Some(b"") | None => b".".to_vec(),
                Some(name) => name.to_vec(),
            });
        };
        let answer = match (op, value) {
            (_, Err(errno)) if errno as i64 == ring::RESULT_LOWER_V1 => {
                let name = self.mount.lower_path();
                let path = if name.is_empty() && directory == 0 {
                    first
                } else {
                    name.strip_prefix(b"/").unwrap_or_default()
                };
                let resolved = self
                    .mount
                    .boot
                    .as_ref()
                    .and_then(|view| lower_metadata(view, path, &header, op, &mut output));
                match resolved {
                    Some(n) => Self::answer_bytes(n, &mut output),
                    None => {
                        let mut data = name.to_vec();
                        data.push(0);
                        Answer {
                            result: ring::RESULT_LOWER_V1,
                            data,
                        }
                    }
                }
            }
            (_, Err(errno)) => fail(errno),
            (Op::Open, Ok(token)) => {
                let answer = self.issue(connection, token as u64, &output, request.flags, issue);
                #[cfg(any(
                    test,
                    all(
                        feature = "resident-images",
                        target_arch = "aarch64",
                        target_os = "none"
                    )
                ))]
                if answer.result > 0 && mount_of_token(token as u64) == 0 {
                    self.trial.opened(
                        &mut self.mount,
                        header,
                        first,
                        (connection, answer.result as u64, token as u64),
                    );
                }
                answer
            }
            (Op::ReadlinkAt | Op::StatAt | Op::StatxAt | Op::Getcwd, Ok(length)) => {
                match usize::try_from(length) {
                    Ok(n) if n <= output.len() => Self::answer_bytes(n, &mut output),
                    _ => fail(-abi::errno::EIO),
                }
            }
            // Only the overlay has sockets.
            (Op::BindSocket | Op::ConnectSocket, Ok(number)) => self.meeting(0, number as u64, 0),
            (_, Ok(value)) => Answer {
                result: value,
                data: Vec::new(),
            },
        };
        self.output = output;
        self.publish_changed(false);
        answer
    }

    /// One of the calls of inotify (`watch_wire`).
    fn watch(
        &mut self,
        connection: u64,
        request: &FilesNameRequestV1,
        name: &[u8],
    ) -> Result<i64, isize> {
        let (what, slot) = watch_wire::ask_of(request.other_directory);
        if what == watch_wire::INIT {
            return self.watches.init(name, request.mode, request.flags);
        }
        if !self.watches.holds(slot, request.mode) {
            return Err(-abi::errno::EBADF);
        }
        if what == watch_wire::REMOVE {
            return self.watches.remove(slot, request.flags as i32);
        }
        if what != watch_wire::ADD {
            return Err(-abi::errno::EINVAL);
        }
        let (journal, target) = if request.directory != 0 {
            let token = self
                .direct
                .directory_token(connection, request.directory)
                .ok_or(-abi::errno::EBADF)?;
            if self.held(token).is_none_or(|(_, access)| access == 1) {
                return Err(-abi::errno::EACCES);
            }
            let (journal, node) = match self.beside(token) {
                Some(mount) => mount.watched(token)?,
                None => self.mount.watched(token)?,
            };
            (journal.clone(), Target::Node(node))
        } else {
            Place::of(name).admits(self.withheld, false)?;
            match self.mount.watched_name(name) {
                Ok((journal, node)) => (journal.clone(), Target::Node(node)),
                Err(errno) if errno as i64 == ring::RESULT_LOWER_V1 => {
                    (self.mount.journal().clone(), Target::Lower(name.to_vec()))
                }
                Err(errno) => return Err(errno),
            }
        };
        let asked = (slot, request.flags);
        self.watches.add(asked, self.withheld, &journal, target)
    }

    /// msync of pages mapped from the description `reference` of
    /// `connection`, which may have no descriptor any more.
    fn sync_mapped(&mut self, connection: u64, reference: u64, frame: &[u8]) -> Result<(), isize> {
        let token =
            super::workspace_names::mapped_token(&self.direct, connection, reference, frame)?;
        let input = token.to_le_bytes();
        let request = WorkspaceRequest {
            header: WorkspaceRequestHeader {
                version: wire::VERSION,
                operation: Op::SyncMapped as u16,
                subject_pid: self.identity.root_pid,
                workspace: self.identity,
                request_id: 1,
                handle: 0,
                offset: 0,
                flags: 0,
                first_len: 0,
                second_len: 0,
                input_len: input.len() as u32,
                output_limit: 0,
                directory: 0,
                other_directory: 0,
            },
            operation: Op::SyncMapped,
            first: &[],
            second: &[],
            input: &input,
        };
        match self.beside(token) {
            Some(mount) => mount.dispatch(request, &mut []),
            None => self.mount.dispatch(request, &mut []),
        }
        .map(drop)
    }

    /// The answer to a request that names something in a mount beside the
    /// overlay, and the absolute path its name goes on with when it leaves
    /// that mount.
    fn beside_overlay(
        &mut self,
        mut header: WorkspaceRequestHeader,
        op: Op,
        first: &[u8],
        second: &[u8],
        output: &mut [u8],
        progress: bool,
    ) -> Option<(Result<i64, isize>, Option<Vec<u8>>)> {
        let (mut name, mut other) = (first, second);
        let entries = matches!(
            op,
            Op::Mkdir | Op::Mkfifo | Op::SymlinkAt | Op::Link | Op::Unlink | Op::Rename
        );
        if header.handle == 0 {
            let from = self.placed_entry(entries, header.directory, first);
            if matches!(op, Op::Rename | Op::Link) {
                match (
                    from,
                    self.placed_entry(entries, header.other_directory, second),
                ) {
                    (None, None) => return None,
                    (Some(Err(errno)), _) | (_, Some(Err(errno))) => {
                        return Some((Err(errno), None));
                    }
                    (Some(Ok(from)), Some(Ok(to)))
                        if mount_of_token(from.0) == mount_of_token(to.0) =>
                    {
                        (header.directory, name) = from;
                        (header.other_directory, other) = to;
                    }
                    _ => return Some((Err(-super::vfs_mount::EXDEV), None)),
                }
            } else {
                (header.directory, name) = match from? {
                    Ok(from) => from,
                    Err(errno) => return Some((Err(errno), None)),
                };
                header.other_directory = header.directory;
            }
        }
        header.first_len = name.len() as u16;
        header.second_len = other.len() as u16;
        let request = WorkspaceRequest {
            header,
            operation: op,
            first: name,
            second: other,
            input: &[],
        };
        let token = header.handle | header.directory;
        let withheld = self.withheld;
        let place = match mount_of_token(token) {
            persistent_home::HOME => Some(Place::Home),
            // Its own whatever else it may not have.
            persistent_home::OWN if self.stands_in_own() => None,
            persistent_home::OWN => return Some((Err(-abi::errno::EACCES), None)),
            _ => Some(Place::System),
        };
        let admits = |writes| place.map_or(Ok(()), |place| place.admits(withheld, writes));
        // That there is a home is no secret, nor, to a program that has a
        // folder of its own, where that is: a path is made plain by asking of
        // each folder on the way whether it is a link.
        let way = token == mount_root_token(persistent_home::HOME)
            && matches!(op, Op::StatAt | Op::StatxAt | Op::ReadlinkAt)
            && (name == b"." || name == FOLDERS && self.stands_in_own());
        let mount = self.beside(token)?;
        if let Err(errno) = admits(false)
            && !way
        {
            return Some((Err(errno), None));
        }
        mount.look_only = admits(true).is_err();
        mount.veiled = withheld & withheld::OWN != 0 && !way;
        let value = mount.dispatch_name(request, output, progress);
        mount.look_only = false;
        mount.veiled = false;
        let left = match value {
            Err(errno) if errno == -super::vfs_mount::EXDEV => mount.left(),
            _ => None,
        };
        Some((value, left))
    }

    fn answer_bytes(length: usize, output: &mut Vec<u8>) -> Answer {
        output.truncate(length);
        Answer {
            result: length as i64,
            data: core::mem::take(output),
        }
    }

    /// The answer to a program that may meet others at node `number` of
    /// `mount`: `result` and the node's secret.
    fn meeting(&self, mount: u16, number: u64, result: i64) -> Answer {
        match node_secret::of(self.identity, mount, number) {
            Ok(data) => Answer { result, data },
            Err(errno) => Answer {
                result: errno as i64,
                data: Vec::new(),
            },
        }
    }

    /// The open's description `token` (inode in `inode`): a reference on
    /// `connection`, issued to the Kernel; on any failure the description
    /// goes away and the open fails. A pipe has none: its openers meet under
    /// its secret in the Kernel's table of names, as those of a socket do.
    fn issue(
        &mut self,
        connection: u64,
        token: u64,
        inode: &[u8],
        flags: u32,
        issue: impl FnOnce(u64, u64, u64, u32) -> isize,
    ) -> Answer {
        let inode = inode
            .get(..8)
            .map_or(0, |raw| u64::from_le_bytes(raw.try_into().unwrap()));
        if token & wire::FIFO_DESCRIPTION != 0 {
            self.release(token);
            // The overlay's token has its number, the home's answer.
            let (mount, number) = match wire::fifo_inode(token) {
                Some(number) => (0, number),
                None => (persistent_home::HOME, inode),
            };
            return self.meeting(mount, number, ring::RESULT_FIFO_V1);
        }
        let Some(reference) = self.direct.register_open(connection, token, flags) else {
            self.release(token);
            return Answer {
                result: -(abi::errno::EMFILE as i64),
                data: Vec::new(),
            };
        };
        let rc = issue(reference, token, inode, flags);
        if rc != 0 {
            self.direct.release_reference(connection, reference);
            self.release(token);
            return Answer {
                result: if rc < 0 {
                    rc as i64
                } else {
                    -(abi::errno::EIO as i64)
                },
                data: Vec::new(),
            };
        }
        // The inode and whether this directory merges with the lower layer.
        let mut data = inode.to_le_bytes().to_vec();
        let merged = if mount_of_token(token) == 0 && self.mount.merged_directory(token) {
            ring::OPEN_MERGED_V1
        } else {
            0
        };
        data.extend_from_slice(&merged.to_le_bytes());
        Answer {
            result: reference as i64,
            data,
        }
    }
}

/// Where a name lies in a mount beside the overlay, or why that mount does not
/// answer.
type Placed<'a> = Result<(u64, &'a [u8]), isize>;

fn home_of(identity: WorkspaceIdentity) -> Result<Option<[BackendMount; 2]>, isize> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    return persistent_home::for_files(identity);
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = identity;
        Ok(None)
    }
}

/// Resolve metadata when the boot index still owns this exact name. A
/// followed archive link may cross the upper layer and keeps its existing
/// combined lookup. Marked paths likewise keep their current resource owner.
fn lower_metadata(
    view: &View,
    path: &[u8],
    header: &WorkspaceRequestHeader,
    op: Op,
    output: &mut [u8],
) -> Option<usize> {
    let follows = match op {
        Op::StatAt | Op::StatxAt => header.flags & 0x100 == 0,
        Op::ReadlinkAt => false,
        _ => return None,
    };
    // Walk the canonical components once. Intermediate symlinks and
    // changed directories defer to the combined lookup.
    if path.len() >= boot::PATH_MAX_V1 - 1 {
        return None;
    }
    let epoch = view.epoch();
    let mut index = 0;
    for part in path.split(|&byte| byte == b'/') {
        if matches!(part, b"" | b"." | b"..") || view.marks(index) & boot::MARK_SELF != 0 {
            return None;
        }
        index = view.child(index, part)?;
    }
    let entry = view.entry(index)?;
    if (follows && entry.kind == boot::KIND_SYMLINK)
        || view.marks(index) & boot::MARK_SELF != 0
        || view.epoch() != epoch
    {
        return None;
    }
    match op {
        Op::ReadlinkAt if entry.kind == boot::KIND_SYMLINK && !output.is_empty() => {
            let link = view.link(index)?;
            let count = link.len().min(output.len());
            output[..count].copy_from_slice(&link[..count]);
            Some(count)
        }
        Op::StatAt if output.len() == 128 => {
            output.copy_from_slice(&boot::stat_bytes(&entry));
            Some(output.len())
        }
        Op::StatxAt if output.len() == abi::linux_statx::BYTES => {
            output.copy_from_slice(&abi::linux_statx::from_stat(&boot::stat_bytes(&entry)));
            Some(output.len())
        }
        _ => None,
    }
}

/// The operations a name request may ask for. `Getcwd` names the open
/// directory `directory` (fchdir); `Chmod` changes the mode of the open
/// description `directory` (fchmod) and `SetTimes` its times (futimens).
/// `BindSocket` makes an AF_UNIX
/// socket's node and `ConnectSocket` resolves one (stage U-3): the libOS
/// keys the socket's name in the Kernel's table of names by the node's
/// secret (`node_secret`).
pub(super) const NAME_OPERATIONS: [Op; 19] = [
    Op::Getcwd,
    Op::Chmod,
    Op::Mkdir,
    Op::Mkfifo,
    Op::Open,
    Op::Truncate,
    Op::Rename,
    Op::Unlink,
    Op::StatAt,
    Op::StatxAt,
    Op::Access,
    Op::ChmodAt,
    Op::SetTimes,
    Op::SetTimesAt,
    Op::ReadlinkAt,
    Op::Link,
    Op::SymlinkAt,
    Op::BindSocket,
    Op::ConnectSocket,
];

#[cfg(test)]
mod tests;
