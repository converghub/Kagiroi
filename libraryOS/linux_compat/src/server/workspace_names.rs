//! Stage 5c-1 (`abi::compat_connection`): the names of a private workspace,
//! asked by its group on its own workspace connection.
//!
//! The group's libOS writes a name request (`FilesNameRequestV1`) into a
//! slot of its connection and rings it; the Kernel admits the ring only for
//! the group's own live connection of the attached workspace and reports it
//! here. A name relative to the request's root (`/`) is this server's when
//! it lies below one of the routes this server published: the route's mount
//! answers it relative to the mount's root, as the Kernel's projection of
//! the same call ran it. A route for FIDO subjects is admitted only for the
//! ringing thread that holds the Kernel's FIDO grant. A name below no such
//! route is answered `RESULT_LOWER_V1`: it is not the workspace's, and the
//! ordinary call answers it. A name relative to a directory the server
//! issued on the connection is that directory's mount's. An open's
//! description is registered on the connection and issued to the Kernel,
//! which binds it once to a new descriptor of the group's table; its fd
//! operations are the connection's (`direct_read`). The stat of a name of a
//! writable mount carries the connection's stamped owner, as the Kernel's
//! completion wrote it. The routes themselves are asked with
//! `NAME_ROUTES_V1`; their generation is kept in every connection's control
//! page.
use super::direct_read::{self, Direct};
use super::file_position::named_length;
use super::private_workspace::mount::WorkspaceMount;
use super::{fido_sysfs, persistent_home, stat_owner, store_mount};
use abi::compat_connection::{self as ring, FilesNameRequestV1};
use abi::linux_workspace::{
    self as wire, WorkspaceIdentity, WorkspaceOperation as Op, WorkspaceRequest,
    WorkspaceRequestHeader,
};
use abi::withheld::Place;
use alloc::vec::Vec;

/// The operations a workspace name request may ask for. `Getcwd` names the
/// open directory `directory`; `Chmod` changes the mode of the open
/// description `directory` (fchmod) and `SetTimes` its times (futimens).
/// `BindSocket` makes an AF_UNIX socket's
/// node in the workspace and `ConnectSocket` resolves one (stage U-3): the
/// libOS keys the socket's name by the node's secret, and the Kernel keeps
/// that key in the workspace's own table of names. The libOS sends a name
/// request to whichever connection its process has, so this list and the
/// shared mount's (`files::NAME_OPERATIONS`) differ only where the tests
/// below say.
const NAME_OPERATIONS: [Op; 18] = [
    Op::Getcwd,
    Op::Chmod,
    Op::Mkdir,
    Op::Mkfifo,
    Op::Open,
    Op::Truncate,
    Op::Rename,
    Op::Unlink,
    Op::StatAt,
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

type Owner = Option<(WorkspaceIdentity, WorkspaceMount)>;

/// One answered name request: the result word and its bytes.
struct Answer {
    result: i64,
    data: Vec<u8>,
}

impl Answer {
    fn value(result: i64) -> Self {
        Self {
            result,
            data: Vec::new(),
        }
    }

    fn errno(errno: isize) -> Self {
        Self::value(errno as i64)
    }
}

/// The Kernel's service call.
fn service(op: u64, a: [usize; 5]) -> isize {
    unsafe {
        crate::arch::kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
            op as usize,
            a[0],
            a[1],
            a[2],
            a[3],
            a[4],
        )
    }
}

/// Learn `connection` from the Kernel when its window or its workspace is
/// not known here yet. False when the Kernel no longer describes it.
pub(super) fn know(direct: &mut Direct, connection: u64) -> bool {
    if let Some((workspace, _)) = direct.stamp_of(connection)
        && direct.workspace() == Some(workspace)
    {
        return true;
    }
    let mut info = ring::ConnectInfoV1::default();
    let rc = service(
        ring::SERVICE_OP_DESCRIBE_FILES_V1,
        [
            connection as usize,
            (&raw mut info) as usize,
            ring::CONNECT_INFO_BYTES_V1,
            0,
            0,
        ],
    );
    if rc != 0 || info.connection != connection {
        return false;
    }
    direct.bind_workspace(WorkspaceIdentity {
        root_pid: info.root_pid,
        fs_namespace: info.fs_namespace,
        generation: info.workspace,
    });
    direct.learn_connection(&info)
}

impl super::LinuxCompatServer {
    /// Serve the name ring on `slot` of workspace `connection`, once.
    pub(super) fn serve_workspace_name(
        &self,
        owner: &mut Owner,
        direct: &mut Direct,
        connection: u64,
        slot: usize,
    ) {
        if !know(direct, connection) {
            return;
        }
        let mut input = Vec::new();
        let Some(request) = direct.take_name_request(connection, slot, &mut input) else {
            return;
        };
        let answer = if request.op != ring::FILES_OP_NAME_V1 || request.reference != 0 {
            Answer::value(ring::RESULT_REFUSED_V1)
        } else {
            name(owner, direct, (connection, slot), &input)
        };
        direct.answer_name(connection, slot, &request, answer.result, &answer.data);
    }
}

/// Whether the mount of description or root `token` is a read-only route.
fn read_only_mount(token: u64) -> bool {
    let (routes, _) = crate::workspace_client::routes();
    routes
        .by_mount(abi::vfs_mount::mount_of_token(token))
        .is_some_and(|route| route.read_only())
}

/// Where one name lies: the directory token it is relative to, the name
/// below it and whether its mount is read-only; `Err` is the answer (a name
/// below no route the ring's thread may use is `RESULT_LOWER_V1`).
fn locate(
    direct: &Direct,
    (connection, slot): (u64, usize),
    directory: u64,
    name: &[u8],
) -> Result<(u64, Vec<u8>, bool), Answer> {
    if directory != 0 {
        let token = direct
            .directory_token(connection, directory)
            .ok_or(Answer::errno(-abi::errno::EBADF))?;
        return Ok((token, name.to_vec(), read_only_mount(token)));
    }
    let mut path = Vec::with_capacity(name.len() + 1);
    path.push(b'/');
    path.extend_from_slice(name);
    let lower = || Answer::value(ring::RESULT_LOWER_V1);
    let absolute = core::str::from_utf8(&path).map_err(|_| lower())?;
    let (routes, _) = crate::workspace_client::routes();
    let selected = routes
        .select_for(absolute, || {
            fido_sysfs::ring_granted(connection, slot as u64)
        })
        .ok_or_else(lower)?;
    Ok((
        abi::vfs_mount::mount_root_token(selected.route.mount()),
        selected.relative.as_bytes().to_vec(),
        selected.route.read_only(),
    ))
}

/// The flags of `route` as a client reads them.
fn route_flags(route: &abi::vfs_mount::MountRoute) -> u16 {
    let mut flags = 0;
    if route.read_only() {
        flags |= abi::vfs_mount::ROUTE_READ_ONLY;
    }
    if route.fido_subject() {
        flags |= abi::vfs_mount::ROUTE_FIDO_SUBJECT;
    }
    flags
}

/// The route table, with its generation published to every connection.
fn routes(direct: &Direct) -> Answer {
    let (routes, generation) = crate::workspace_client::routes();
    let mut table = alloc::vec![0u8; ring::ROUTES_BYTES_V1];
    let Some(len) = ring::routes_encode_v1(
        generation,
        routes
            .iter()
            .map(|route| (route.prefix().as_bytes(), route_flags(route))),
        &mut table,
    ) else {
        return Answer::errno(-abi::errno::EIO);
    };
    table.truncate(len);
    direct.publish_routes(generation);
    Answer {
        result: len as i64,
        data: table,
    }
}

/// A reference to pages the workspace lent. Unlike name operations, this
/// never selects a route by path. Only an exact, empty frame naming one
/// reference on the ringing connection is admitted. The client never
/// supplies a mount token (even in a trailing body).
pub(super) fn mapped_token(
    direct: &Direct,
    connection: u64,
    reference: u64,
    frame: &[u8],
) -> Result<u64, isize> {
    let expected = FilesNameRequestV1 {
        operation: Op::SyncMapped as u32,
        directory: reference,
        ..Default::default()
    };
    if frame != expected.to_bytes() || reference == 0 {
        return Err(-abi::errno::EINVAL);
    }
    let token = direct
        .directory_token(connection, reference)
        .ok_or(-abi::errno::EBADF)?;
    if token == 0 {
        return Err(-abi::errno::EBADF);
    }
    Ok(token)
}

/// One name request of the ring `at` (its bytes in `frame`).
fn name(owner: &mut Owner, direct: &mut Direct, at: (u64, usize), frame: &[u8]) -> Answer {
    let (connection, slot) = at;
    let Some((request, first, second)) = FilesNameRequestV1::parse(frame) else {
        return Answer::errno(-abi::errno::EINVAL);
    };
    let Some((workspace, stamped)) = direct.stamp_of(connection) else {
        return Answer::errno(-abi::errno::ESTALE);
    };
    if request.operation == ring::NAME_ROUTES_V1 {
        return routes(direct);
    }
    if request.operation == Op::SyncMapped as u32 {
        let token = match mapped_token(direct, connection, request.directory, frame) {
            Ok(token) if abi::vfs_mount::mount_of_token(token) == 0 => token,
            Ok(_) => return Answer::errno(-abi::errno::EOPNOTSUPP),
            Err(rc) => return Answer::errno(rc),
        };
        let input = token.to_le_bytes();
        let header = WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: Op::SyncMapped as u16,
            subject_pid: workspace.root_pid,
            workspace,
            request_id: direct_read::ring_request_id(connection, slot),
            handle: 0,
            offset: 0,
            flags: 0,
            first_len: 0,
            second_len: 0,
            input_len: input.len() as u32,
            output_limit: 0,
            directory: 0,
            other_directory: 0,
        };
        return match dispatch(
            owner,
            WorkspaceRequest {
                header,
                operation: Op::SyncMapped,
                first: &[],
                second: &[],
                input: &input,
            },
            &mut [],
            direct.withheld(connection),
            false,
        ) {
            Ok(0) => Answer::value(0),
            Ok(_) => Answer::errno(-abi::errno::EIO),
            Err(rc) => Answer::errno(rc),
        };
    }
    let Some(op) = u16::try_from(request.operation)
        .ok()
        .and_then(|op| Op::try_from(op).ok())
        .filter(|op| NAME_OPERATIONS.contains(op))
    else {
        return Answer::errno(-abi::errno::EINVAL);
    };
    // The name of an open directory and fchmod: the description is the
    // handle.
    let held = matches!(op, Op::Getcwd | Op::Chmod | Op::SetTimes);
    if held && request.directory == 0 {
        return Answer::errno(-abi::errno::EBADF);
    }
    let one = locate(direct, at, request.directory, first);
    let (directory, first, read_only, other_directory, second) =
        if matches!(op, Op::Rename | Op::Link) {
            match (one, locate(direct, at, request.other_directory, second)) {
                (Ok((d, f, r)), Ok((o, s, _))) => (d, f, r, o, s),
                // Both outside: the ordinary call; one outside: another
                // filesystem.
                (Err(a), Err(b))
                    if a.result == ring::RESULT_LOWER_V1 && b.result == ring::RESULT_LOWER_V1 =>
                {
                    return a;
                }
                (Err(a), _) | (_, Err(a)) if a.result != ring::RESULT_LOWER_V1 => return a,
                _ => return Answer::errno(-super::vfs_mount::EXDEV),
            }
        } else {
            match one {
                Ok((d, f, r)) => (d, f, r, 0, second.to_vec()),
                Err(answer) => return answer,
            }
        };
    // A link of the workspace leads nowhere else, so a token tells the place.
    let withheld = direct.withheld(connection);
    let named = [directory, other_directory];
    let count = 1 + usize::from(matches!(op, Op::Rename | Op::Link));
    for token in named.into_iter().take(count) {
        let place = match abi::vfs_mount::mount_of_token(token) {
            0 => Place::Tmp,
            persistent_home::HOME => Place::Home,
            _ => Place::System,
        };
        if let Err(errno) = place.admits(withheld, changes(op, request.flags)) {
            return Answer::errno(errno);
        }
    }
    let (handle, directory) = if held { (directory, 0) } else { (0, directory) };
    let output_limit = match op {
        Op::Open => wire::INODE_BYTES as u32,
        Op::StatAt => ring::STAT_BYTES_V1 as u32,
        Op::ReadlinkAt | Op::Getcwd => request.output_limit.min(wire::PATH_MAX as u32),
        _ => 0,
    };
    if output_limit as usize > op.inline_output_limit() {
        return Answer::errno(-abi::errno::EINVAL);
    }
    let (offset, flags) = match op {
        // fchmod: the mode is both words, as the Kernel's projection sent it.
        Op::Chmod => (u64::from(request.flags), request.flags),
        Op::Truncate => (named_length(request.flags, request.mode), 0),
        _ => (request.mode, request.flags),
    };
    let header = WorkspaceRequestHeader {
        version: wire::VERSION,
        operation: op as u16,
        subject_pid: workspace.root_pid,
        workspace,
        // The ring it answers: the FIDO view asks about its thread.
        request_id: direct_read::ring_request_id(connection, slot),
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
    let mut output = alloc::vec![0u8; output_limit as usize];
    let value = dispatch(
        owner,
        WorkspaceRequest {
            header,
            operation: op,
            first: &first,
            second: &second,
            input: &[],
        },
        &mut output,
        withheld,
        request.can_resume_open(),
    );
    match (op, value) {
        (_, Err(errno)) => Answer::errno(errno),
        (Op::Open, Ok(token)) if token > 0 => issue(
            owner,
            direct,
            connection,
            token as u64,
            &output,
            request.flags,
        ),
        (Op::StatAt, Ok(length)) if length == ring::STAT_BYTES_V1 as i64 => {
            if !read_only {
                stat_owner::stamp(op, length, &mut output, stamped);
            }
            Answer {
                result: length,
                data: output,
            }
        }
        (Op::ReadlinkAt | Op::Getcwd, Ok(length)) => match usize::try_from(length) {
            Ok(n) if n <= output.len() => {
                output.truncate(n);
                Answer {
                    result: length,
                    data: output,
                }
            }
            _ => Answer::errno(-abi::errno::EIO),
        },
        (Op::StatAt | Op::Open, Ok(_)) => Answer::errno(-abi::errno::EIO),
        // Only the temporary mount has sockets.
        (Op::BindSocket | Op::ConnectSocket, Ok(node)) => meeting(direct, node as u64, 0),
        (_, Ok(value)) => Answer::value(value),
    }
}

/// Whether the operation changes what its name leads to.
fn changes(op: Op, flags: u32) -> bool {
    match op {
        // O_ACCMODE | O_CREAT | O_TRUNC
        Op::Open => flags & 0o1103 != 0,
        Op::Access => flags & 2 != 0,
        Op::Getcwd | Op::StatAt | Op::StatxAt | Op::ReadlinkAt => false,
        _ => true,
    }
}

/// The request on the mount it names, as the Kernel's projection of the same
/// call ran it.
fn dispatch(
    owner: &mut Owner,
    request: WorkspaceRequest<'_>,
    output: &mut [u8],
    #[cfg_attr(
        not(all(target_arch = "aarch64", target_os = "none")),
        allow(unused_variables)
    )]
    withheld: u32,
    #[cfg_attr(
        not(all(target_arch = "aarch64", target_os = "none")),
        allow(unused_variables)
    )]
    progress: bool,
) -> Result<i64, isize> {
    match persistent_home::selected_mount(request.operation, &request.header)? {
        0 => {
            // The windows the projection's first request offers.
            super::ensure_workspace_mount(
                owner,
                request.header.workspace,
                true,
                wire::HEADER_SIZE + wire::MAX_BODY,
            )?;
            let (_, fs) = owner.as_mut().ok_or(-abi::errno::ESTALE)?;
            fs.dispatch_with_reply_hint(request, output, &mut false)
        }
        fido_sysfs::MOUNT => fido_sysfs::dispatch_name_ring(request, output),
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        store_mount::MOUNT => store_mount::dispatch(request, output, progress),
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        super::HOME_MOUNT => {
            persistent_home::dispatch(request, output, withheld & abi::withheld::OWN != 0)
        }
        _ => Err(-abi::errno::ENODEV),
    }
}

/// The answer to a program that may meet others at node `number` of the
/// temporary mount: `result` and the node's secret.
fn meeting(direct: &Direct, number: u64, result: i64) -> Answer {
    let secret = direct
        .workspace()
        .ok_or(-abi::errno::ESTALE)
        .and_then(|workspace| super::node_secret::of(workspace, 0, number));
    match secret {
        Ok(data) => Answer { result, data },
        Err(errno) => Answer::errno(errno),
    }
}

/// The open's description `token` (inode in `inode`): a reference on
/// `connection`, issued to the Kernel; on any failure the description goes
/// away and the open fails.
fn issue(
    owner: &mut Owner,
    direct: &mut Direct,
    connection: u64,
    token: u64,
    inode: &[u8],
    flags: u32,
) -> Answer {
    let inode = inode
        .get(..8)
        .map_or(0, |raw| u64::from_le_bytes(raw.try_into().unwrap()));
    let release = |owner: &mut Owner| match owner.as_mut() {
        Some((_, fs)) => {
            let _ = super::release_retired(
                fs,
                token,
                |token| {
                    if abi::vfs_mount::mount_of_token(token) == store_mount::MOUNT {
                        store_mount::release(token)
                    } else {
                        persistent_home::release(token)
                    }
                },
                fido_sysfs::release,
            );
        }
        None => {}
    };
    // A FIFO's node (stage U-4): its openers meet under the node's keys in
    // the Kernel's table of names, scoped to the workspace; nothing is
    // issued, and the description goes (the node's number is never reused).
    if let Some(node) = wire::fifo_inode(token) {
        release(owner);
        return meeting(direct, node, ring::RESULT_FIFO_V1);
    }
    let Some(reference) = direct.register_open(connection, token, flags) else {
        release(owner);
        return Answer::errno(-abi::errno::EMFILE);
    };
    let rc = service(
        ring::SERVICE_OP_ISSUE_FILE_V1,
        [
            connection as usize,
            reference as usize,
            token as usize,
            inode as usize,
            flags as usize,
        ],
    );
    if rc != 0 {
        direct.release_reference(connection, reference);
        release(owner);
        return Answer::errno(if rc < 0 { rc } else { -abi::errno::EIO });
    }
    let mut data = Vec::with_capacity(16);
    data.extend_from_slice(&inode.to_le_bytes());
    data.extend_from_slice(&0u64.to_le_bytes());
    Answer {
        result: reference as i64,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lower(answer: Result<(u64, Vec<u8>, bool), Answer>) -> i64 {
        match answer {
            Ok(_) => 0,
            Err(answer) => answer.result,
        }
    }

    #[test]
    fn a_name_is_the_workspaces_only_below_a_route_its_ring_may_use() {
        let direct = Direct::new();
        // Below the temporary route: its mount's root and the name below.
        let Ok((directory, name, read_only)) = locate(&direct, (1, 0), 0, b"tmp/a/b") else {
            panic!("a name below /tmp is the workspace's");
        };
        assert_eq!(directory, abi::vfs_mount::mount_root_token(0));
        assert_eq!((name.as_slice(), read_only), (&b"a/b"[..], false));
        let Ok((_, root, _)) = locate(&direct, (1, 0), 0, b"tmp") else {
            panic!("the route's root is the workspace's");
        };
        assert_eq!(root, b".");
        // Below no route (the FIDO view is published only on the guest, and
        // only its granted ringer would reach it): the ordinary call's.
        for outside in [&b"usr/lib/x"[..], b"tmpx", b"sys/class/hidraw", b""] {
            assert_eq!(
                lower(locate(&direct, (1, 0), 0, outside)),
                ring::RESULT_LOWER_V1
            );
        }
        // A directory the connection does not hold is no directory.
        assert_eq!(
            lower(locate(&direct, (1, 0), 7, b"x")),
            -(abi::errno::EBADF as i64)
        );
        // The table a client reads back names the same route.
        let answer = routes(&direct);
        let (generation, table) = ring::routes_decode_v1(&answer.data).unwrap();
        assert!(generation >= 1);
        assert_eq!(answer.result as usize, answer.data.len());
        let (route, rest) = ring::route_of_v1(&table, b"/tmp/x").unwrap();
        assert_eq!((route.prefix(), rest), (&b"/tmp"[..], &b"x"[..]));
        assert!(ring::route_of_v1(&table, b"/usr/x").is_none());
    }

    #[test]
    fn a_fifos_open_issues_nothing_and_answers_its_secret() {
        // Stage U-4: the openers of a FIFO meet in the Kernel's table of
        // names under the node's secret; the server issues no description.
        let identity = |generation| WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 3,
            generation,
        };
        let mut direct = Direct::new();
        let mut open = |generation, node, open| {
            direct.bind_workspace(identity(generation));
            let token = wire::fifo_description(node, open).unwrap();
            let answer = issue(&mut None, &mut direct, 1, token, &[0; 8], 0);
            assert_eq!(answer.result, ring::RESULT_FIFO_V1);
            answer.data
        };
        let secret = open(9, 7, 5);
        assert_eq!(secret.len(), abi::channel::KEY_SECRET_BYTES_V1);
        assert_eq!(open(9, 7, 6), secret);
        assert_ne!(open(9, 8, 5), secret);
        assert_ne!(open(10, 7, 5), secret);
    }

    /// 2026-12-10: stage U-3 sent a workspace process's bind to this
    /// connection as `BindSocket`, which only the shared mount's list had:
    /// the bind was EINVAL and Chromium's profile lock failed (exit 21) on
    /// every login. The two stages had not met before their merge.
    #[test]
    fn a_workspace_takes_the_name_operations_the_shared_mount_takes() {
        let shared = &super::super::files::NAME_OPERATIONS[..];
        let only = |a: &[Op], b: &[Op]| -> Vec<Op> {
            a.iter().copied().filter(|op| !b.contains(op)).collect()
        };
        for op in [Op::BindSocket, Op::ConnectSocket] {
            assert!(NAME_OPERATIONS.contains(&op) && shared.contains(&op));
        }
        // The shared mount answers statx itself; the libOS asks a
        // workspace's stat and widens it.
        assert_eq!(only(shared, &NAME_OPERATIONS), [Op::StatxAt]);
        assert_eq!(only(&NAME_OPERATIONS, shared), []);
    }

    #[test]
    fn sync_only_accepts_an_exact_reference_on_its_own_workspace_connection() {
        let mut pages = alloc::vec![0u64;ring::RING_BYTES_V1/8];
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 3,
            generation: 9,
        };
        let info = ring::ConnectInfoV1 {
            connection: 5,
            server_window: pages.as_mut_ptr() as u64,
            pages: ring::RING_PAGES_V1 as u64,
            created: 1,
            owner_uid: 1000,
            owner_gid: 1000,
            workspace: identity.generation,
            root_pid: identity.root_pid,
            fs_namespace: identity.fs_namespace,
            withheld: 0,
            reserved: 0,
        };
        let mut direct = Direct::new();
        direct.bind_workspace(identity);
        assert!(direct.learn_connection(&info));
        let token = 0x8798;
        let reference = direct.register_open(5, token, 2).unwrap();
        let encode = |reference| {
            FilesNameRequestV1 {
                operation: Op::SyncMapped as u32,
                directory: reference,
                ..Default::default()
            }
            .to_bytes()
        };
        let frame = encode(reference);
        assert_eq!(mapped_token(&direct, 5, reference, &frame), Ok(token));
        assert_eq!(
            mapped_token(&direct, 6, reference, &frame),
            Err(-abi::errno::EBADF)
        );
        let rejected =
            |direct: &mut Direct, body: &[u8]| name(&mut None, direct, (5, 0), body).result;
        assert_eq!(
            rejected(&mut direct, &encode(0)),
            -abi::errno::EINVAL as i64
        );
        assert_eq!(
            rejected(&mut direct, &encode(token)),
            -abi::errno::EBADF as i64
        );
        let other = direct
            .register_open(5, token | (1 << abi::vfs_mount::DESCRIPTION_MOUNT_SHIFT), 2)
            .unwrap();
        assert_eq!(
            rejected(&mut direct, &encode(other)),
            -abi::errno::EOPNOTSUPP as i64
        );
        let mut extra = frame.to_vec();
        extra.extend_from_slice(&token.to_le_bytes());
        assert_eq!(rejected(&mut direct, &extra), -abi::errno::EINVAL as i64);
        for offset in [4, 8, 24, 32, 36, 40, 44] {
            let mut bad = frame;
            bad[offset] = 1;
            assert_eq!(rejected(&mut direct, &bad), -abi::errno::EINVAL as i64);
        }
        direct.release_reference(5, reference);
        assert_eq!(rejected(&mut direct, &frame), -abi::errno::EBADF as i64);
    }

    #[test]
    fn neither_kind_of_name_connection_dispatches_an_image_build() {
        let mut pages = alloc::vec![0u64; ring::RING_BYTES_V1 / 8];
        let identity = WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 3,
            generation: 9,
        };
        let info = ring::ConnectInfoV1 {
            connection: 5,
            server_window: pages.as_mut_ptr() as u64,
            pages: ring::RING_PAGES_V1 as u64,
            created: 1,
            owner_uid: 1000,
            owner_gid: 1000,
            workspace: identity.generation,
            root_pid: identity.root_pid,
            fs_namespace: identity.fs_namespace,
            withheld: 0,
            reserved: 0,
        };
        let frame = crate::server::image_build::tests::frame(
            4114,
            libos_common::spawn_policy::DAWN_BROWSER_ELF_PATH,
            &["chromium", "--type=zygote"],
        );
        let einval = -(abi::errno::EINVAL as i64);
        let mut direct = Direct::new();
        direct.bind_workspace(identity);
        assert!(direct.learn_connection(&info));
        assert_eq!(name(&mut None, &mut direct, (5, 0), &frame).result, einval);
        let mut files = super::super::files::Files::new(4102, identity.generation).unwrap();
        assert!(files.direct.learn_connection(&info));
        assert_eq!(files.name((5, 0), &frame, |_, _, _, _| 0).result, einval);
    }
}
