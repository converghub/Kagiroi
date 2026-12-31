//! Own the live tables, shared windows and server offers for admitted connections.
use super::compat_connection::{Stamp, Table};
use super::compat_connection_active::{self as connection_runtime, WindowMap, WindowPages, epoch};
use super::compat_service_binding as endpoint;
use super::execution_address_identity::{
    PinnedProcRootGenerationV1, ProcExecutionAddressIdentityV1,
    pin_proc_execution_address_identity_exact, proc_execution_address_identity_for_pid,
};
use super::own_image_custody::{BootBuildSourceV1, ServerBuildOriginV1, image_build_grant};
use super::resident_descriptors::{FdEntry, FdKind, FdTable, ShmObject, pipe_signal_waiters};
use super::resident_task::{ResidentFiles, ResidentTask, TASKS, with_fds, with_state_mut};
use super::ring_request::{self, submit_ring};
use super::task_resources::Registry;
use super::{call_filter_active, directory_context, thread_membership};
use crate::cap::credential_custody;
use crate::cap::credentials::Credentials;
use crate::ipc::network_transport::{self, NetworkTable};
use crate::ipc::{
    bell,
    socket_lending::{self, GROUP_END},
};
use crate::memory::file_window;
use crate::memory::{file_window::Loan, io_copy, shared_mapping_install};
use crate::storage::file_offers::{FILE_OFFERS, FileOffer, FileOffers, OfferDomain};
use crate::storage::retained_tokens::RetainedTokens;
use crate::storage::{service_file::ServiceFile, workspace_runtime as workspace};
use crate::sync::Mutex;
use abi::compat_connection::{self as wire, RingAdmissionV1};
use abi::linux_workspace::WorkspaceIdentity;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

type WorkspaceMappedDescription = Loan<ServiceFile>;
type Maps = WindowMap<WorkspaceMappedDescription>;
type Pages = WindowPages<WorkspaceMappedDescription>;
/// Whom a connection of names is of: its group's credentials and the bits it
/// withholds from itself. A task that gave up more asks on another one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Subject {
    creds: Credentials,
    withheld: u32,
}

impl Subject {
    /// Whether this is `then` after it gave up more, or as much.
    fn narrows(&self, then: &Self) -> bool {
        self.creds == then.creds && then.withheld & !self.withheld == 0
    }
}

pub(crate) type Caller = Stamp<Subject>;

static TABLE: Mutex<Table<Subject, Pages>> = Mutex::new(Table::within(1, FILES_FIRST_ID));

/// Kind Files (stage 5c) connection numbers: past every workspace
/// connection's and below every network one's (the server keys its custody
/// by 32-bit numbers).
const FILES_FIRST_ID: u64 = 1 << 31;
pub(crate) static FILES: Mutex<Table<Subject, Pages>> =
    Mutex::new(Table::within(FILES_FIRST_ID, NETWORK_FIRST_ID));

pub(crate) fn is_files(id: u64) -> bool {
    (FILES_FIRST_ID..NETWORK_FIRST_ID).contains(&id)
}

/// The two kinds whose descriptions are workspace descriptions of the
/// caller's table: those of its private workspace, and those of the files
/// mount for a group that has none (kind Files).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Workspace,
    Files,
}

pub(crate) fn table(kind: Kind) -> &'static Mutex<Table<Subject, Pages>> {
    match kind {
        Kind::Workspace => &TABLE,
        Kind::Files => &FILES,
    }
}

pub(crate) fn table_of(id: u64) -> &'static Mutex<Table<Subject, Pages>> {
    table(if is_files(id) {
        Kind::Files
    } else {
        Kind::Workspace
    })
}

/// The bound server the files generation was taken for, and the generation.
static FILES_GENERATION: Mutex<(u32, u64)> = Mutex::new((0, 0));

/// The scope of the files kind's descriptions for the bound server: its
/// namespace word is the root namespace, which no workspace has.
pub(crate) fn files_scope() -> Option<abi::linux_workspace::WorkspaceIdentity> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let server = endpoint::server();
    if server == 0 {
        return None;
    }
    let generation = {
        let mut current = FILES_GENERATION.lock();
        if current.0 != server {
            *current = (server, NEXT.fetch_add(1, Ordering::AcqRel));
        }
        current.1
    };
    Some(abi::linux_workspace::WorkspaceIdentity {
        root_pid: server,
        fs_namespace: abi::namespace::NAMESPACE_ROOT,
        generation,
    })
}

pub(crate) fn is_files_scope(scope: abi::linux_workspace::WorkspaceIdentity) -> bool {
    scope.fs_namespace == abi::namespace::NAMESPACE_ROOT
}

/// Take the offers guard before the connection and file-retention leaves.
static FILES_BOUND: Mutex<RetainedTokens<ServiceFile>> = Mutex::new(RetainedTokens::new());

/// The rest of the identity of the workspace a connection of `table` with
/// scope word `scope` belongs to: (root PID, filesystem namespace).
fn identity_words(files: bool, server: u32, scope: u64) -> Result<(u32, u32), isize> {
    if files {
        return Ok((server, abi::namespace::NAMESPACE_ROOT));
    }
    workspace::live_identity()
        .filter(|identity| identity.generation == scope)
        .map(|identity| (identity.root_pid, identity.fs_namespace))
        .ok_or(-abi::errno::ESTALE)
}

/// Kind Network: the group's credentials and, for a credential-confined
/// group, the leader of the browser grant that authorizes it (zero: the
/// group holds the slot pages itself).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct NetworkIdentity {
    pub(crate) creds: Credentials,
    pub(crate) holder: u32,
}

pub(crate) type NetworkCaller = Stamp<NetworkIdentity>;
/// Network connection numbers start here, past any workspace connection's.
const NETWORK_FIRST_ID: u64 = 1 << 32;
pub(crate) static NETWORK: NetworkTable<NetworkIdentity, WorkspaceMappedDescription> =
    Mutex::new(Table::starting_at(NETWORK_FIRST_ID));
pub(crate) fn is_network(id: u64) -> bool {
    id >= NETWORK_FIRST_ID
}
/// Rings admitted per operation since boot (diagnostic). The host reads this
/// table by symbol, beside `LINUX_ROUTE_COUNTS_V2`; it carries no authority.
#[unsafe(no_mangle)]
static COMPAT_RING_COUNTS_V1: [AtomicU32; wire::OPS_V1] =
    [const { AtomicU32::new(0) }; wire::OPS_V1];

pub(crate) fn note_ring(operation: u64) {
    COMPAT_RING_COUNTS_V1[operation as usize].fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn claim_file(
    kind: Kind,
    caller: &Caller,
    scope: WorkspaceIdentity,
    id: u64,
    reference: u64,
) -> Result<(FileOffer, Arc<ServiceFile>), isize> {
    let claim = FileOffers::claim(&FILE_OFFERS, id, reference, scope.generation, || {
        table(kind).lock().admit(id, caller).map(drop)
    })?;
    claim.retain(
        |issued| {
            Arc::try_new(ServiceFile {
                scope,
                token: issued.token,
                regular_inode: (issued.inode != 0).then_some(issued.inode),
            })
            .map_err(|_| -abi::errno::ENOMEM)
        },
        |file| match kind {
            Kind::Files => FILES_BOUND.lock().record(file.token, file),
            Kind::Workspace => workspace::record_file(file),
        },
    )
}

pub(crate) fn abort_image_build(pid: u32, maps: impl FnOnce() -> Maps) {
    connection_runtime::abort_image_build(&FILES, pid, maps);
}

/// An image replacement of `pid` ends every connection stamped before it.
/// The exec commit holds the process state; the table is a leaf lock.
pub(crate) fn note_exec(pid: u32) {
    if pid != 0 {
        withdraw_ring(pid);
        connection_runtime::advance_epoch(pid);
        TABLE.lock().revoke_leader(pid);
        FILES.lock().revoke_leader(pid);
        NETWORK.lock().revoke_leader(pid);
    }
}

/// The exit of `pid` ends the connections of the group it leads; each
/// server is told to collect them.
pub(crate) fn retire(pid: u32) {
    if pid == 0 {
        return;
    }
    withdraw_ring(pid);
    let ended = TABLE.lock().revoke_leader(pid) + FILES.lock().revoke_leader(pid);
    if ended != 0 {
        let server = endpoint::server();
        if server != 0 {
            crate::sched::waitset::signal(server, abi::waitset::WAITSET_IPC_STOR);
        }
    }
    if NETWORK.lock().revoke_leader(pid) != 0 {
        crate::sched::waitset::signal(
            crate::storage::NETWORKOS_PID,
            abi::waitset::WAITSET_IPC_STOR,
        );
    }
}

/// Mark connections that can no longer be admitted: another server, an
/// exited leader, an image replacement or another workspace (or files)
/// generation.
fn sweep(kind: Kind) {
    connection_runtime::sweep(table(kind), || {
        let server = endpoint::server();
        let binding = endpoint::generation();
        let generation = match kind {
            Kind::Workspace => workspace::live_generation(),
            Kind::Files => files_scope().map_or(0, |scope| scope.generation),
        };
        move |stamp: connection_runtime::Lifetime| {
            stamp.server != server
                || stamp.scope != generation
                || epoch(stamp.leader) != stamp.epoch
                || !endpoint::alive(stamp.leader)
                || stamp
                    .exact_binding
                    .is_some_and(|observed| observed != binding)
        }
    });
}

fn allocate(
    server: u32,
    scope: WorkspaceIdentity,
    kind: Kind,
    maps: impl FnOnce(u32) -> Maps,
) -> Result<(Pages, u64), isize> {
    let origin = proc_execution_address_identity_for_pid(server).ok_or(-abi::errno::ESTALE)?;
    let maps = maps(origin.pid);
    const WORKSPACE_PAGE_LIMIT: usize = abi::linux_workspace::DISK_WORKSPACE_BYTES
        .div_ceil(crate::memory::page_backing::PAGE_BYTES);
    let scoped = (kind == Kind::Workspace).then_some((scope, WORKSPACE_PAGE_LIMIT));
    connection_runtime::allocate_window(origin, &maps, scoped)
}

pub(crate) fn unmap_server_window(server: u32, window: u64, maps: impl FnOnce(u32) -> Maps) {
    if window == 0 || !endpoint::alive(server) {
        return;
    }
    // The range is another connection's from here on: a program on another
    // core may have opened one there already.
    let _ = shared_mapping_install::withdraw(server, window, wire::RING_BYTES_V1, &maps(server));
}

/// `SYS_EXO_COMPAT_CONNECTION_SERVICE_V1` of the bound server, or of
/// NetworkOS for its network connections only.
pub(crate) fn service(pid: Option<u32>, a: [u64; 6]) -> isize {
    if pid == Some(crate::storage::NETWORKOS_PID) {
        return network_transport::service(
            &NETWORK,
            crate::storage::NETWORKOS_PID,
            a,
            |identity| effective_ids(identity.creds),
            |server, address| unmap_server_window(server, address, maps),
            pipe_signal_waiters,
        )
        .unwrap_or_else(|errno| errno);
    }
    let Some(server) = pid.filter(|pid| *pid != 0 && *pid == endpoint::server()) else {
        return -abi::errno::EPERM;
    };
    let result = match a[0] {
        wire::SERVICE_OP_POLL_V1 if a[3] | a[4] | a[5] == 0 => {
            poll(server, a[1], a[2], Kind::Workspace, maps)
        }
        wire::SERVICE_OP_POLL_FILES_V1 if a[3] | a[4] | a[5] == 0 => {
            poll(server, a[1], a[2], Kind::Files, maps)
        }
        wire::SERVICE_OP_DESCRIBE_FILES_V1 if a[4] | a[5] == 0 => {
            describe_files(server, a[1], a[2], a[3])
        }
        wire::SERVICE_OP_ISSUE_FILE_V1 => issue_file(server, a[1], a[2], a[3], a[4], a[5]),
        wire::SERVICE_OP_TAKE_RETIRED_FILES_V1 if a[1..].iter().all(|word| *word == 0) => {
            Ok(take_retired_file() as isize)
        }
        wire::SERVICE_OP_WAKE_V1 if a[4] | a[5] == 0 => {
            let slot = usize::try_from(a[2]).unwrap_or(usize::MAX);
            let waiter = if a[3] == 0 {
                table_of(a[1]).lock().wake(a[1], slot, server)
            } else if slot == 0 && is_files(a[1]) {
                endpoint::lock().and_then(|(_binding, bound, generation)| {
                    if server != bound {
                        return Err(-abi::errno::ESTALE);
                    }
                    FILES
                        .lock()
                        .wake_image_build(a[1], server, generation, a[3])
                })
            } else {
                Err(-abi::errno::EINVAL)
            };
            waiter.map(|waiter| {
                // The answer is in the slot before the waiter can run.
                if waiter != 0 {
                    crate::sched::waitset::signal_and_publish(waiter);
                }
                0
            })
        }
        wire::SERVICE_OP_ADOPT_V1 => adopt(server, a[1], a[2], a[3], a[4], a[5]),
        wire::SERVICE_OP_RING_FIDO_FACTS_V1
            if a[4] == abi::linux_fido_sysfs::SUBJECT_FACTS_BYTES as u64 && a[5] == 0 =>
        {
            ring_fido_facts(server, a[1], a[2], a[3])
        }
        _ => Err(-abi::errno::EINVAL),
    };
    result.unwrap_or_else(|errno| errno)
}

/// The FIDO facts of the thread whose ring on `slot` of `server`'s own
/// connection `id` waits for its answer (stage 5b-5): the grant is the
/// Kernel's record, looked up for the slot's waiter.
fn ring_fido_facts(server: u32, id: u64, slot: u64, out: u64) -> Result<isize, isize> {
    let slot = usize::try_from(slot).map_err(|_| -abi::errno::EINVAL)?;
    let waiter = TABLE.lock().ringing(id, slot, server)?;
    let facts = crate::arch::aarch64::fido_device::subject_facts(waiter)?;
    // No guard is held and nothing changed: wait for a writer of the
    // server's address space instead of a refusal for a moment (12-10).
    io_copy::write_current(
        abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
        out,
        &facts,
    )?;
    Ok(0)
}

/// Recheck the slot while claiming, after all fallible user copies.
/// The caller already holds the image table. The Files table is a leaf.
pub(crate) fn with_image_build_waiter(
    server: u32,
    id: u64,
    ticket: u64,
    waiter: u32,
    claim: impl FnOnce() -> Result<(), isize>,
) -> Result<(), isize> {
    let table = FILES.lock();
    if table.image_build_waiter(id, server, ticket)?.leader != waiter {
        return Err(-abi::errno::ESTALE);
    }
    claim()
}

/// The server answers the adoption pending on `slot` of connection `id`:
/// only the token the Kernel recorded from the caller's own table is bound,
/// and only on that caller's connection of the live workspace generation.
fn adopt(
    server: u32,
    id: u64,
    slot: u64,
    reference: u64,
    out: u64,
    size: u64,
) -> Result<isize, isize> {
    if size != wire::CONNECT_INFO_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    let slot = usize::try_from(slot).map_err(|_| -abi::errno::EINVAL)?;
    let live = if is_files(id) {
        files_scope().map_or(0, |scope| scope.generation)
    } else {
        workspace::live_generation()
    };
    // An adoption binds only on generation `live` (the stamp's scope), so its
    // identity is read first: under the prepared output (a MappingLease
    // reader) only the connection table's own lock is taken.
    let identity = identity_words(is_files(id), server, live);
    connection_runtime::adopt(
        table_of(id),
        (id, slot, reference),
        server,
        live,
        out,
        identity,
        owner_words,
    )
}

/// The caller's own connection, created for its adopting query when its
/// group has none: the stamp is the caller's own, never the server's word.
pub(crate) fn open_own(
    caller: &Caller,
    scope: WorkspaceIdentity,
    kind: Kind,
    maps: impl Fn(u32) -> Maps,
) -> Result<u64, isize> {
    sweep(kind);
    connection_runtime::open_prepared(
        table(kind),
        caller,
        |then, now| now.narrows(then),
        allocate(caller.server, scope, kind, &maps)?,
        |server, address| unmap_server_window(server, address, &maps),
    )
}

fn poll(
    server: u32,
    out: u64,
    capacity: u64,
    kind: Kind,
    maps: impl Fn(u32) -> Maps,
) -> Result<isize, isize> {
    static POLLS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    connection_runtime::poll_periodically(
        table(kind),
        server,
        out,
        capacity,
        &POLLS[kind as usize],
        || sweep(kind),
        |entry| {
            if entry.stamp.server == server {
                unmap_server_window(server, entry.server_window, &maps);
            }
            FILE_OFFERS.lock().end_connection(entry.id);
        },
    )
}

pub(crate) fn copy_query_info(
    out: u64,
    scope: WorkspaceIdentity,
    id: u64,
    reference: u64,
    client_window: u64,
    rings: u64,
) -> Result<isize, isize> {
    use abi::linux_workspace::WorkspaceOperation as Op;
    // A files description's transfer is bounded by the slot's window only.
    let window = |op| {
        if is_files_scope(scope) {
            wire::SLOT_DATA_BYTES_V1 as u64
        } else {
            workspace::file_window(scope, op) as u64
        }
    };
    let info = wire::QueryInfoV1 {
        connection: id,
        reference,
        client_window,
        pages: wire::RING_PAGES_V1 as u64,
        rings,
        read_window: window(Op::Read),
        write_window: window(Op::Write),
        list_window: window(Op::List),
    };
    // SAFETY: plain repr(C) integers.
    let bytes = unsafe {
        core::slice::from_raw_parts((&raw const info).cast::<u8>(), wire::QUERY_INFO_BYTES_V1)
    };
    // Both QUERY paths released the process and connection guards. Let an
    // address-space writer on a sibling thread finish before copying.
    io_copy::write_current(abi::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1, out, bytes)?;
    Ok(0)
}

pub(crate) fn collect_ring(pid: u32, cancel: bool) -> Result<isize, isize> {
    let answered = ring_request::collect(
        pid,
        cancel,
        |id, slot, pid| {
            if is_network(id) {
                NETWORK.lock().settle(id, slot, pid)
            } else {
                table_of(id).lock().settle(id, slot, pid)
            }
        },
        |id, server| {
            let bound = if is_network(id) {
                crate::storage::NETWORKOS_PID
            } else {
                endpoint::server()
            };
            server == bound && endpoint::alive(server)
        },
        withdraw_connection_slot,
    )?;
    Ok(if answered { 0 } else { wire::RING_PENDING_V1 })
}

pub(crate) fn withdraw_ring(pid: u32) {
    ring_request::withdraw(pid, withdraw_connection_slot);
}

fn withdraw_connection_slot(id: u64, slot: usize, pid: u32) {
    if is_network(id) {
        NETWORK.lock().withdraw(id, slot, pid);
    } else {
        table_of(id).lock().withdraw(id, slot, pid);
    }
}

/// A retired description of workspace generation `workspace` is bound on
/// no connection.
pub(crate) fn forget_token(workspace: u64, token: u64) {
    TABLE.lock().forget_token(workspace, token);
}

/// `SERVICE_OP_DESCRIBE_FILES_V1`: the window and stamp of the live files
/// or workspace connection `id` of `server`, with the identity of its
/// workspace.
fn describe_files(server: u32, id: u64, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::CONNECT_INFO_BYTES_V1 as u64 || is_network(id) {
        return Err(-abi::errno::EINVAL);
    }
    connection_runtime::describe(
        table_of(id),
        id,
        server,
        out,
        |generation| identity_words(is_files(id), server, generation),
        owner_words,
    )
}

fn effective_ids(creds: Credentials) -> (u32, u32) {
    (creds.uid.effective, creds.gid.effective)
}

/// What the server of names is told of a connection's subject.
fn owner_words(subject: Subject) -> (u32, u32, u32) {
    let (uid, gid) = effective_ids(subject.creds);
    (uid, gid, subject.withheld)
}

/// `SERVICE_OP_ISSUE_FILE_V1`: the server answers a name request of
/// connection `id`'s group with the description `token` as `reference`. A
/// workspace connection takes it only in the live workspace generation.
fn issue_file(
    server: u32,
    id: u64,
    reference: u64,
    token: u64,
    inode: u64,
    flags: u64,
) -> Result<isize, isize> {
    let flags = u32::try_from(flags).map_err(|_| -abi::errno::EINVAL)?;
    if is_network(id) || reference == 0 || token == 0 {
        return Err(-abi::errno::EINVAL);
    }
    let mut offers = FILE_OFFERS.lock();
    let (domain, generation, held) = if is_files(id) {
        let generation = files_scope().ok_or(-abi::errno::ESTALE)?.generation;
        (
            OfferDomain::Files,
            generation,
            FILES_BOUND.lock().has_record(token),
        )
    } else {
        let live = workspace::live_generation();
        (
            OfferDomain::Workspace,
            live,
            workspace::has_recorded_file(token),
        )
    };
    connection_runtime::issue_file(
        table_of(id),
        &mut offers,
        server,
        FileOffer {
            connection: id,
            reference,
            token,
            inode,
            flags,
        },
        domain,
        generation,
        held,
    )
}

/// `SERVICE_OP_TAKE_RETIRED_FILES_V1`: a token no descriptor holds any more
/// (or never will), forgotten on every files connection; zero when none.
fn take_retired_file() -> u64 {
    let Some(scope) = files_scope() else {
        return 0;
    };
    let unbound = FILE_OFFERS
        .lock()
        .take_returned(OfferDomain::Files, scope.generation);
    let token = unbound.or_else(|| {
        FILES_BOUND
            .lock()
            .take_retired(&crate::storage::service_file::FILES_DROPPED)
    });
    let Some(token) = token else {
        return 0;
    };
    FILES.lock().forget_token(scope.generation, token);
    token
}

type Origin = ProcExecutionAddressIdentityV1;
pub(crate) type CallerView = (Caller, WorkspaceIdentity, Origin, Kind);

/// The registry binds the workspace to a task's exact credential generation.
/// Invalidate mapped views under the same guard that publishes the scope.
impl<R, G> Registry<R, G> {
    pub(crate) fn install_workspace_scope(
        &self,
        pid: u32,
        scope: WorkspaceIdentity,
    ) -> Result<(), isize> {
        let mut states = self.lock();
        let state = states.get_mut(&pid).ok_or(-abi::errno::ESRCH)?;
        if state.workspace_scope.is_some_and(|prior| prior != scope) {
            return Err(-abi::errno::ESTALE);
        }
        if state.workspace_scope.is_some() && state.workspace_creds != state.creds {
            return Err(-abi::errno::EPERM);
        }
        let prior_scope = state.scope();
        state.workspace_creds = state.creds;
        state.workspace_scope = Some(scope);
        if state.scope() != prior_scope {
            crate::storage::boot_namespace::attachment_changed();
        }
        Ok(())
    }

    pub(crate) fn workspace_subject_count(&self, scope: WorkspaceIdentity) -> Result<isize, isize> {
        let states = self.lock();
        if states
            .get(&scope.root_pid)
            .and_then(|state| state.workspace_scope)
            != Some(scope)
        {
            return Err(-abi::errno::ESTALE);
        }
        Ok(states
            .values()
            .filter(|state| state.workspace_scope == Some(scope))
            .count() as isize)
    }
}

/// A file, build or network connection always names the calling address
/// space, the leader's current incarnation and one authenticated endpoint.
fn connection_stamp<C>(leader: u32, root: u64, scope: u64, creds: C, server: u32) -> Stamp<C> {
    Stamp {
        leader,
        root,
        epoch: epoch(leader),
        scope,
        creds,
        server,
        image_build_origin: None,
    }
}

/// The exact thread waiting for this build, with the stamp still current.
pub(crate) fn image_build_waiter(
    server: u32,
    id: u64,
    slot: u64,
    ticket: u64,
) -> Result<(u32, ServerBuildOriginV1), isize> {
    if slot != 0 || !is_files(id) {
        return Err(-abi::errno::EINVAL);
    }
    let stamped = FILES.lock().image_build_waiter(id, server, ticket)?;
    let (current, _, _, origin) = image_build_stamp(stamped.leader)?;
    if stamped != current {
        return Err(-abi::errno::ESTALE);
    }
    Ok((stamped.leader, origin))
}

/// Stage 5c-1: a caller's workspace is usable for its names only while it is
/// the attached generation in the caller's own filesystem namespace, as the
/// Kernel's projection admitted it (`ESTALE` otherwise), and never from a
/// changed root: a jailed caller's names are its jail's (`EPERM`).
fn workspace_live(pid: u32, scope: WorkspaceIdentity) -> Result<(), isize> {
    if directory_context::jailed(pid) {
        return Err(-abi::errno::EPERM);
    }
    if workspace::stale(pid, scope) {
        return Err(-abi::errno::ESTALE);
    }
    Ok(())
}

/// The caller may ask its names on a connection of its own: a live private
/// workspace, or the files kind's admission.
fn names_admitted(pid: u32) -> Result<(), isize> {
    match workspace::process_workspace_scope(pid) {
        Some(scope) => workspace_live(pid, scope),
        None => files_admitted(pid).map(drop),
    }
}

/// The process a caller asks as (stage 5c-1): a vfork child asks as its
/// parked parent's group until its exec, only in its parent's address space
/// and with its parent's workspace and credentials; any other caller asks
/// as itself.
fn asks_as(pid: u32) -> u32 {
    let Some(parent) = crate::sched::execution_clone_origin::vfork_parent_of_v1(pid) else {
        return pid;
    };
    let facts = |p: u32| {
        let root = proc_execution_address_identity_for_pid(p)?.root;
        let states = TASKS.lock();
        let state = states.get(&p)?;
        Some((root, state.scope(), subject_of(state)))
    };
    match facts(pid) {
        Some(child)
            if crate::proc::compat_connection::vfork_child_asks_as_parent(child, facts(parent)) =>
        {
            parent
        }
        _ => pid,
    }
}

/// The caller's own stamp and workspace, as of now: its private workspace,
/// or the files scope for a caller the files kind admits. A vfork child's
/// stamp is its parent's group's (`asks_as`); the identity is its own (its
/// wait, its table).
fn caller_stamp(pid: u32) -> Result<CallerView, isize> {
    let identity = proc_execution_address_identity_for_pid(pid).ok_or(-abi::errno::ESTALE)?;
    let asker = asks_as(pid);
    let (scope, kind) = match workspace::process_workspace_scope(asker) {
        // A changed root names nothing of a workspace (stage 5c-2r).
        Some(_) if directory_context::jailed(pid) => return Err(-abi::errno::ESTALE),
        Some(scope) => (scope, Kind::Workspace),
        None => (
            files_admitted(asker).map_err(|_| -abi::errno::ESTALE)?,
            Kind::Files,
        ),
    };
    let (leader, creds) = subject(asker)?;
    let stamp = connection_stamp(
        leader,
        identity.root,
        scope.generation,
        creds,
        endpoint::server(),
    );
    Ok((stamp, scope, identity, kind))
}

/// The boot-image builder uses its own window on the Files transport. Its
/// stamp cannot match one for ordinary names or descriptions.
pub(crate) fn image_build_stamp(pid: u32) -> Result<BuildView, isize> {
    TASKS.require_unfiltered(pid)?;
    if let Some(scope) = workspace::process_workspace_scope(pid) {
        workspace_live(pid, scope)?;
    }
    let (_, main_digest, source) = image_build_grant(pid).ok_or(-abi::errno::EPERM)?;
    let identity = proc_execution_address_identity_for_pid(pid).ok_or(-abi::errno::ESTALE)?;
    // A shared vfork keeps the parent's membership while it is parked.
    if crate::memory::mapping_lease::root_shared_with_another_member(pid, identity.root)
        != Some(false)
    {
        return Err(-abi::errno::EPERM);
    }
    let pin = pin_proc_execution_address_identity_exact(identity).ok_or(-abi::errno::ESTALE)?;
    let generation = match pin
        .root_generation_for_scope_exact()
        .map_err(|()| -abi::errno::ESTALE)?
    {
        PinnedProcRootGenerationV1::PublishedAtAcquisition(generation) => generation,
        PinnedProcRootGenerationV1::VerifiedUncohorted => 0,
    };
    drop(pin);
    let (leader, creds) = subject(pid)?;
    if leader != pid {
        return Err(-abi::errno::EPERM);
    }
    let (_binding, server, server_generation) = endpoint::lock()?;
    let scope = files_scope().ok_or(-abi::errno::EAGAIN)?;
    let origin = ServerBuildOriginV1 {
        server,
        server_generation,
        root: identity.root,
        revision: identity.address_revision,
        generation,
        main_digest,
        source,
    };
    let mut stamp = connection_stamp(pid, origin.root, scope.generation, creds, server);
    stamp.image_build_origin = Some((origin.revision, origin.generation, origin.server_generation));
    Ok((stamp, scope, identity, origin))
}

// All users operate on the same resident table. Borrow the descriptor or
// pin the exact mapping object before leaving the registry.
impl super::descriptor_io::Tables for ResidentFiles {
    fn with_fds<R>(pid: u32, apply: impl FnOnce(&mut FdTable) -> R) -> R {
        with_fds(pid, apply)
    }
}

pub(super) fn maps(pid: u32) -> Maps {
    with_state_mut(pid, |state| state.shm_maps.clone())
}

fn subject(pid: u32) -> Result<(u32, Subject), isize> {
    let states = TASKS.lock();
    let state = states.get(&pid).ok_or(-abi::errno::ESRCH)?;
    Ok((state.leader(pid), subject_of(state)))
}

fn subject_of(state: &ResidentTask) -> Subject {
    Subject {
        creds: state.creds,
        withheld: state.restriction.withheld,
    }
}

fn files_admitted(pid: u32) -> Result<WorkspaceIdentity, isize> {
    if credential_custody::changed(pid)
        || workspace::process_workspace_scope(pid).is_some()
        || directory_context::jailed(pid)
    {
        return Err(-abi::errno::EPERM);
    }
    files_scope().ok_or(-abi::errno::EAGAIN)
}

fn held(pid: u32, fd: u64, scope: WorkspaceIdentity) -> Result<u64, isize> {
    let fd = i32::try_from(fd).map_err(|_| -abi::errno::EBADF)?;
    with_fds(pid, |fds| match fds.get(fd) {
        Some(FdEntry {
            kind: FdKind::Workspace { file },
            ..
        }) if file.scope == scope => Ok(file.token),
        Some(_) => Err(-abi::errno::ENOENT),
        None => Err(-abi::errno::EBADF),
    })
}

const UNFILTERED_ONLY: RingAdmissionV1 = RingAdmissionV1::UNFILTERED;

/// The binding of descriptor `fd` of the caller on the caller's own live
/// connection: (connection, reference).
fn descriptor_binding(
    pid: u32,
    fd: u64,
    caller: &Caller,
    scope: WorkspaceIdentity,
    kind: Kind,
) -> Result<(u64, u64), isize> {
    let token = held(pid, fd, scope)?;
    table(kind).lock().binding(caller, token)
}

/// Map the client window of the caller's own connection `id` into the
/// caller's address space (`identity`), once.
fn map_own(id: u64, caller: &Caller, identity: Origin, kind: Kind) -> Result<(), isize> {
    connection_runtime::map_client(table(kind), id, caller, identity, Arc::clone, || {
        maps(identity.pid)
    })
}

/// `adopt`: the caller will adopt a description its connection does not
/// bind; its connection is created when the group has none.
pub(crate) fn query(
    pid: u32,
    fd: u64,
    out: u64,
    size: u64,
    adopt: bool,
    operation: u64,
) -> Result<isize, isize> {
    if size != wire::QUERY_INFO_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    if operation != 0 {
        return query_mapped(pid, fd, out, adopt, operation);
    }
    TASKS.require_unfiltered(pid)?;
    let (caller, scope, _, kind) = caller_stamp(pid)?;
    let (id, reference) = match descriptor_binding(pid, fd, &caller, scope, kind) {
        Err(errno) if adopt && errno == -abi::errno::ENOENT => {
            // Only a description the caller holds; its own connection only.
            held(pid, fd, scope)?;
            let own = table(kind).lock().own(&caller)?;
            let id = match own {
                Some(id) => id,
                None => open_own(&caller, scope, kind, maps)?,
            };
            (id, 0)
        }
        other => other?,
    };
    let identity = proc_execution_address_identity_for_pid(pid).ok_or(-abi::errno::ESTALE)?;
    map_own(id, &caller, identity, kind)?;
    let (client_window, rings) = {
        let mut table = table(kind).lock();
        let entry = table.admit(id, &caller)?;
        (entry.client_window, entry.rings)
    };
    copy_query_info(out, scope, id, reference, client_window, rings)
}

/// Return information for a descriptor already in the caller's workspace on
/// the caller's mapped window. Filter installation, exec and lookup of the
/// connection cannot interleave with the final admission. Stage 5b-4: an
/// adopting caller whose filter proves the operation opens and maps its own
/// connection as an unfiltered one does (the window carries nothing until a
/// ring proves its own operation), so its descriptions need no Kernel
/// projection.
fn query_mapped(pid: u32, fd: u64, out: u64, adopt: bool, operation: u64) -> Result<isize, isize> {
    let request = RingAdmissionV1::adoption(operation, fd).ok_or(-abi::errno::EINVAL)?;
    TASKS.check_filtered(pid, request)?;
    let (caller, scope, origin, kind) = caller_stamp(pid)?;
    let token = held(pid, fd, scope)?;
    if adopt {
        // The table guard ends before `open_own`, which sweeps the table.
        let own = table(kind).lock().own(&caller)?;
        let id = match own {
            Some(id) => id,
            None => open_own(&caller, scope, kind, maps)?,
        };
        map_own(id, &caller, origin, kind)?;
    }
    let (id, reference, client_window, rings) = TASKS.record_filtered(origin, request, || {
        connection_runtime::query_mapped(table(kind), &caller, token, adopt)
    })?;
    copy_query_info(out, scope, id, reference, client_window, rings)
}

pub(crate) fn ring(
    pid: u32,
    fd: u64,
    buffer: u64,
    length: u64,
    word: u64,
    name: u64,
) -> Result<(), isize> {
    use wire::BufferUse;
    let (op, slot) = wire::ring_parts_v1(word).ok_or(-abi::errno::EINVAL)?;
    let length = wire::ring_length_v1(length).ok_or(-abi::errno::EINVAL)?;
    let usage = wire::buffer_use_v1(op).ok_or(-abi::errno::EINVAL)?;
    // An empty transfer is asked too: the description answers it (its
    // access mode, a directory).
    let shaped = match usage {
        BufferUse::None => buffer == 0 && length == 0,
        BufferUse::Output | BufferUse::Input => true,
    };
    if !shaped {
        return Err(-abi::errno::EINVAL);
    }
    let request =
        RingAdmissionV1::ring(op, fd, buffer, length as u64, name).ok_or(-abi::errno::EINVAL)?;
    TASKS.check_filtered(pid, request)?;
    let (caller, scope, origin, kind) = caller_stamp(pid)?;
    if op == wire::OP_ADOPT_V1 {
        // A workspace description of the caller's own table, recorded for
        // the server on the caller's own connection only.
        let token = held(pid, fd, scope)?;
        let id = table(kind)
            .lock()
            .own(&caller)?
            .ok_or(-abi::errno::ENOENT)?;
        return submit_ring(origin, (id, slot), caller.server, || {
            TASKS.record_filtered(origin, request, || {
                table(kind)
                    .lock()
                    .ring_adopt(id, slot, token, &caller, pid)?;
                note_ring(op);
                Ok(())
            })
        });
    }
    let (id, reference) = descriptor_binding(pid, fd, &caller, scope, kind)?;
    connection_runtime::prepare_transfer(
        table(kind),
        &caller,
        pid,
        (id, slot, reference),
        connection_runtime::Transfer {
            address: buffer,
            len: length,
            empty_name: name,
            direction: usage,
        },
    )?;
    submit_ring(origin, (id, slot), caller.server, || {
        TASKS.record_filtered(origin, request, || {
            table(kind)
                .lock()
                .ring(id, slot, reference, op, &caller, pid)?;
            note_ring(op);
            Ok(())
        })
    })
}

/// `SELF_OP_RING_FILES_V1`: a name request on the caller's own files or
/// workspace connection `id`, for an unfiltered caller with an equal stamp
/// (a workspace caller in its live workspace); then the caller waits for
/// the server's answer as a descriptor ring does.
pub(crate) fn ring_files(pid: u32, id: u64, slot: u64, operation: u64) -> Result<(), isize> {
    if operation != wire::FILES_OP_NAME_V1 || slot >= wire::RING_SLOTS_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    TASKS.check_filtered(pid, UNFILTERED_ONLY)?;
    let (caller, scope, origin, kind) = caller_stamp(pid)?;
    if kind == Kind::Workspace {
        workspace_live(pid, scope)?;
    }
    submit_ring(origin, (id, slot as usize), caller.server, || {
        TASKS.record_filtered(origin, UNFILTERED_ONLY, || {
            table(kind)
                .lock()
                .ring_connection(id, slot as usize, operation, &caller, pid)
                .map(drop)
        })
    })
}

/// The issuer and any delegated network role are tied to this exact boot
/// image, not to a reusable task number.
#[derive(Clone)]
pub(crate) struct NetworkSource {
    pub(crate) main_digest: abi::proof::Digest256,
    pub(crate) source: BootBuildSourceV1,
}
pub(crate) type NetworkGrant = crate::cap::image_grant::ImageGrant<Credentials, NetworkSource>;

/// Revoke the exact subject before its PID is removed from the registry.
pub(crate) fn retire_actor(pid: u32, task: &ResidentTask) {
    // Group exit may retire a thread between submission and collection.
    // Release its exact request before the execution slot can be reused.
    withdraw_ring(pid);
    task.grants.browser_net.retire(pid);
}

fn judged(pid: u32) -> Result<Option<(u32, u64)>, isize> {
    call_filter_active::admit_call(pid, &wire::NETWORK_LINUX_CALLS_V1, None)
        .map(|judgment| judgment.map(|judged| (judged.nr, judged.args[0])))
}

/// A restricted caller must still hold its active grant, including the
/// issuing group's grant for a delegate. No grant is used by other callers.
fn grant_holder(pid: u32) -> Result<Option<u32>, isize> {
    if !credential_custody::changed(pid) {
        return Ok(None);
    }
    let leader = thread_membership::leader(pid);
    let states = TASKS.lock();
    let state = states.get(&pid).ok_or(-abi::errno::EACCES)?;
    state
        .grants
        .browser_net
        .holder(
            leader,
            |grant| state.permits(grant),
            |owner| {
                let issuer = states.get(&owner)?;
                Some((issuer.creds, &issuer.grants.browser_net))
            },
        )
        .map(Some)
        .ok_or(-abi::errno::EACCES)
}

fn network_authority(pid: u32) -> Result<(u32, u32), isize> {
    use abi::net::{NET_XCHAN_V1_SLOT_DAWN_BROWSER, NET_XCHAN_V1_SLOT_USER_APP};
    let delegated = grant_holder(pid)?;
    let (holder, first, fallback) = match delegated {
        Some(holder) => (holder, NET_XCHAN_V1_SLOT_DAWN_BROWSER, None),
        None => (
            pid,
            NET_XCHAN_V1_SLOT_USER_APP,
            Some(NET_XCHAN_V1_SLOT_DAWN_BROWSER),
        ),
    };
    let (slot, namespace) =
        socket_lending::authorize_slot(holder, crate::storage::NETWORKOS_PID, first, fallback)?;
    if delegated.is_some()
        && crate::namespace::binding(pid).is_none_or(|task| task.net != namespace)
    {
        return Err(-abi::errno::EACCES);
    }
    Ok((slot, namespace.raw()))
}

fn network_stamp(pid: u32) -> Result<(NetworkCaller, Origin), isize> {
    let identity = proc_execution_address_identity_for_pid(pid).ok_or(-abi::errno::ESTALE)?;
    let holder = grant_holder(pid)?.unwrap_or(0);
    let (leader, Subject { creds, .. }) = subject(pid)?;
    let stamp = connection_stamp(
        leader,
        identity.root,
        u64::from(crate::namespace::binding_or_unbound(pid).net.raw()),
        NetworkIdentity { creds, holder },
        crate::storage::NETWORKOS_PID,
    );
    Ok((stamp, identity))
}

/// `SELF_OP_OPEN_NETWORK_V1`: the caller's group's connection to NetworkOS.
pub(crate) fn open_network(pid: u32, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::NETWORK_INFO_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    // A filtered caller opens it within a network call its filter admitted.
    judged(pid)?;
    // The network authority: the holder's NET slot pages authenticated
    // against NetworkOS's own, and for a confined caller its grant and net
    // namespace. Made once, for the connection.
    let (slot, namespace) = network_authority(pid)?;
    let (caller, origin) = network_stamp(pid)?;
    let info = network_transport::open_client(
        &NETWORK,
        caller,
        origin,
        (slot, namespace),
        maps,
        |server, address| unmap_server_window(server, address, maps),
    )?;
    // SAFETY: plain repr(C) integers.
    let bytes = unsafe {
        core::slice::from_raw_parts((&raw const info).cast::<u8>(), wire::NETWORK_INFO_BYTES_V1)
    };
    io_copy::write_current(abi::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1, out, bytes)?;
    Ok(0)
}

/// `SELF_OP_RING_NETWORK_V1`: the caller's own network connection `id`,
/// with an equal stamp, for an unfiltered caller; then the caller waits for
/// NetworkOS's answer as a ring of a workspace connection does.
pub(crate) fn ring_network(pid: u32, id: u64, slot: u64, operation: u64) -> Result<(), isize> {
    let slot = wire::network_ring_v1(slot, operation).ok_or(-abi::errno::EINVAL)?;
    let judged = judged(pid)?;
    let (caller, origin) = network_stamp(pid)?;
    // The socket the connection names the ticket's descriptor by.
    let bell = judged.and_then(|(_, fd)| held_bell(pid, fd).ok());
    submit_ring(origin, (id, slot), caller.server, || {
        network_record(origin, judged, || {
            socket_lending::record_ring(
                &mut NETWORK.lock(),
                &caller,
                (pid, id, slot),
                operation,
                judged.map(|(nr, _)| (nr, bell.as_ref())),
            )
        })
    })
}

/// Record a network ring: an unfiltered caller's admission is checked again
/// under the filter's process-state lock; a filtered one's stands on its
/// ticket (F1).
fn network_record(
    origin: ProcExecutionAddressIdentityV1,
    judged: Option<(u32, u64)>,
    record: impl FnOnce() -> Result<(), isize>,
) -> Result<(), isize> {
    match judged {
        None => TASKS.record_filtered(origin, UNFILTERED_ONLY, record),
        Some(_) => record(),
    }
}

/// The bell whose group end descriptor `fd` of the caller's own table holds:
/// the Kernel's fact of possession (`EBADF` for no such number, `ENOTSOCK`
/// for another object).
fn held_bell(pid: u32, fd: u64) -> Result<Arc<Mutex<bell::Bell>>, isize> {
    let fd = i32::try_from(fd).map_err(|_| -abi::errno::EBADF)?;
    with_fds(pid, |fds| match fds.get(fd).map(|entry| &entry.kind) {
        Some(FdKind::Bell { bell, end }) if *end == GROUP_END => Ok(Arc::clone(bell)),
        Some(_) => Err(-abi::errno::ENOTSOCK),
        None => Err(-abi::errno::EBADF),
    })
}

/// `SELF_OP_ADOPT_SOCKET_V1`: the socket whose bell descriptor `fd` of the
/// caller's table holds, adopted on the caller's own network connection
/// `id`. The socket is found by the bell itself; the adoption is recorded
/// with the ring, and the caller waits for NetworkOS's answer as a ring does.
pub(crate) fn adopt_socket(pid: u32, id: u64, slot: u64, fd: u64) -> Result<(), isize> {
    let slot = usize::try_from(slot)
        .ok()
        .filter(|slot| *slot < wire::RING_SLOTS_V1)
        .ok_or(-abi::errno::EINVAL)?;
    // A filtered caller adopts only the descriptor its judged call names.
    let judged = judged(pid)?;
    if judged.is_some_and(|(_, judged_fd)| judged_fd != fd) {
        return Err(-abi::errno::EPERM);
    }
    let (caller, origin) = network_stamp(pid)?;
    let bell = held_bell(pid, fd)?;
    if !socket_lending::has_issuer(&mut NETWORK.lock(), &bell) {
        return Err(-abi::errno::ENOTSOCK);
    }
    submit_ring(origin, (id, slot), caller.server, || {
        network_record(origin, judged, || {
            socket_lending::record_adoption(
                &mut NETWORK.lock(),
                &caller,
                (pid, id, slot),
                &bell,
                judged.map_or(0, |(nr, _)| nr),
            )
        })
    })
}

pub(crate) type BuildView = (
    Caller,
    WorkspaceIdentity,
    Origin,
    super::own_image_custody::ServerBuildOriginV1,
);

fn workspace_backing_by_key(server: u32, key: u64) -> Result<(i32, Arc<Mutex<ShmObject>>), isize> {
    with_fds(server, |fds| {
        fds.entries().find_map(|(fd, entry)| match &entry.kind {
            FdKind::Shm { obj } if entry.resource_id == key => Some((*fd, obj.clone())),
            _ => None,
        })
    })
    .ok_or(-abi::errno::ESTALE)
}

pub(crate) fn retired_workspace_backing_scope(
    server: u32,
    key: u64,
    generation: u64,
) -> Option<WorkspaceIdentity> {
    let (_, object) = workspace_backing_by_key(server, key).ok()?;
    object.lock().scope().filter(|s| s.generation == generation)
}

pub(crate) fn workspace_backing_control(
    server: u32,
    scope: WorkspaceIdentity,
    op: u64,
    key: u64,
    arg: u64,
    length: u64,
) -> Result<isize, isize> {
    use super::resident_descriptors::next_fd_resource_id;
    use abi::linux_workspace as wire;
    if op == wire::CREATE_SHARED_BACKING {
        // `key` is the file's inode, which a client's description must name.
        if arg | length != 0 {
            return Err(-abi::errno::EINVAL);
        }
        let inode = key;
        let key = next_fd_resource_id();
        let result = isize::try_from(key).map_err(|_| -abi::errno::ENOSPC)?;
        let object = ShmObject::new_scoped(scope, inode);
        let mut entry = FdEntry::fresh(
            FdKind::Shm {
                obj: Arc::new(Mutex::new(object)),
            },
            2 | abi::linux_descriptor::MARK,
        );
        entry.resource_id = key;
        let fd = with_fds(server, |fds| fds.alloc(entry));
        return if fd < 0 { Err(fd as isize) } else { Ok(result) };
    }
    let (fd, object) = workspace_backing_by_key(server, key)?;
    file_window::control(server, scope, object, op, (arg, length), maps, || {
        let entry = with_fds(server, |fds| {
            fds.take_if(fd, |entry| entry.resource_id == key)
        })
        .ok_or(-abi::errno::ESTALE)?;
        entry.finish();
        Ok(())
    })
}

/// `SYS_EXO_COMPAT_CONNECTION_SELF_V1`: the caller's own connection.
pub(crate) fn own(pid: Option<u32>, a: [u64; 6]) -> isize {
    let Some(pid) = pid.filter(|pid| *pid != 0) else {
        return -abi::errno::EPERM;
    };
    let result = match a[0] {
        wire::SELF_OP_QUERY_V1 if a[4] <= wire::QUERY_ADOPT_V1 => {
            query(pid, a[1], a[2], a[3], a[4] == wire::QUERY_ADOPT_V1, a[5])
        }
        wire::SELF_OP_RING_V1 => ring(pid, a[1], a[2], a[3], a[4], a[5]).map(|()| 0),
        wire::SELF_OP_OPEN_NETWORK_V1 if a[3] | a[4] | a[5] == 0 => open_network(pid, a[1], a[2]),
        wire::SELF_OP_BIND_SOCKET_V1 if a[4] | a[5] == 0 => bind_socket(pid, a[1], a[2], a[3]),
        wire::SELF_OP_RING_NETWORK_V1 if a[4] | a[5] == 0 => {
            ring_network(pid, a[1], a[2], a[3]).map(|()| 0)
        }
        wire::SELF_OP_ADOPT_SOCKET_V1 if a[4] | a[5] == 0 => {
            adopt_socket(pid, a[1], a[2], a[3]).map(|()| 0)
        }
        wire::SELF_OP_OPEN_FILES_V1 if a[3] | a[4] | a[5] == 0 => open_files(pid, a[1], a[2]),
        // Stage 5c-1: which kind the caller's names would have; nothing made.
        wire::SELF_OP_OPEN_FILES_V1
            if a[3] == wire::FILES_PROBE_V1 && a[1] | a[2] | a[4] | a[5] == 0 =>
        {
            TASKS
                .require_unfiltered(pid)
                .and_then(|()| names_admitted(pid))
                .map(|()| {
                    if workspace::process_workspace_scope(pid).is_some() {
                        wire::FILES_KIND_WORKSPACE_V1 as isize
                    } else {
                        wire::FILES_KIND_SHARED_V1 as isize
                    }
                })
        }
        wire::SELF_OP_RING_FILES_V1 if a[4] | a[5] == 0 => {
            ring_files(pid, a[1], a[2], a[3]).map(|()| 0)
        }
        wire::SELF_OP_BIND_FILE_V1 if a[4] | a[5] == 0 => bind_file(pid, a[1], a[2], a[3]),
        wire::SELF_OP_MAP_SHARED_V1 => map_shared(pid, a[1], a[2], a[3], a[4], a[5]),
        wire::SELF_OP_OPEN_IMAGE_BUILD_V1 if a[4] | a[5] == 0 => {
            open_image_build(pid, a[1], a[2], a[3])
        }
        wire::SELF_OP_RING_IMAGE_BUILD_V1 if a[3] | a[4] | a[5] == 0 => {
            ring_image_build(pid, a[1], a[2]).map(|()| 0)
        }
        wire::SELF_OP_COLLECT_RING_V1
            if a[1] <= wire::RING_WITHDRAW_V1 && a[2..].iter().all(|w| *w == 0) =>
        {
            collect_ring(pid, a[1] == wire::RING_WITHDRAW_V1)
        }
        _ => Err(-abi::errno::EINVAL),
    };
    result.unwrap_or_else(|errno| errno)
}

/// `SELF_OP_MAP_SHARED_V1` (stage 5c-4): the pages of the shared backing
/// `key` mapped for descriptor `fd` (the low word of `word`, the protection
/// the high one) of the caller's own table: a description of the caller's
/// live workspace, or of the files of the programs without one, with a
/// protection its access mode allows. The backing is the bound server's, made
/// for that description's file there.
fn map_shared(
    pid: u32,
    word: u64,
    address: u64,
    length: u64,
    offset: u64,
    key: u64,
) -> Result<isize, isize> {
    use abi::linux_memory::{PROT_READ, PROT_WRITE};
    let fd = word as i32;
    let prot = u32::try_from(word >> 32).map_err(|_| -abi::errno::EINVAL)?;
    let scope = match workspace::process_workspace_scope(pid) {
        Some(scope) => workspace_live(pid, scope).map(|()| scope)?,
        None => files_admitted(pid)?,
    };
    let (file, max_prot) = with_fds(pid, |fds| {
        let entry = fds.get(fd).ok_or(-abi::errno::EBADF)?;
        let FdKind::Workspace { file } = &entry.kind else {
            return Err(-abi::errno::EBADF);
        };
        if file.scope != scope {
            return Err(-abi::errno::ESTALE);
        }
        // A name-only reference carries no data rights, even when another
        // description of this inode already has a shared backing.
        if entry.name_only() {
            return Err(-abi::errno::EBADF);
        }
        let access = entry.flags & abi::linux_descriptor::ACCESS;
        if access == 1 || prot & PROT_WRITE != 0 && access == 0 {
            return Err(-abi::errno::EACCES);
        }
        let max = if access != 0 {
            PROT_READ | PROT_WRITE
        } else {
            PROT_READ
        };
        Ok((file.clone(), max))
    })?;
    let request = file_window::Span {
        address,
        offset: usize::try_from(offset).map_err(|_| -abi::errno::EINVAL)?,
        len: usize::try_from(length).map_err(|_| -abi::errno::EINVAL)?,
        prot,
        max_prot,
    };
    let origin =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
            .ok_or(-abi::errno::ESTALE)?;
    let server = crate::proc::compat_service_binding::server();
    file_window::lend(
        origin,
        scope,
        request,
        file,
        || workspace_backing_by_key(server, key).map(|(_, object)| object),
        maps,
    )
    .map(|at| at as isize)
}

/// `SELF_OP_OPEN_FILES_V1`: the caller's group's connection for its names,
/// made and mapped in the caller on first use: its files connection (stage
/// 5c), or its workspace connection while its workspace is the live one
/// (stage 5c-1). Only an unfiltered caller can request this operation.
fn open_files(pid: u32, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::FILES_INFO_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    TASKS.require_unfiltered(pid)?;
    names_admitted(pid)?;
    let (caller, scope, origin, kind) = caller_stamp(pid)?;
    open_files_window(&caller, scope, origin, kind, out)
}

fn open_image_build(pid: u32, ticket: u64, out: u64, size: u64) -> Result<isize, isize> {
    if size != wire::FILES_INFO_BYTES_V1 as u64 {
        return Err(-abi::errno::EINVAL);
    }
    let (caller, scope, identity, origin) = image_build_stamp(pid)?;
    super::own_image_custody::admit_server_ring(pid, ticket, origin)?;
    open_files_window(&caller, scope, identity, Kind::Files, out)
}

fn open_files_window(
    caller: &Caller,
    scope: WorkspaceIdentity,
    origin: Origin,
    kind: Kind,
    out: u64,
) -> Result<isize, isize> {
    let route = match (kind, caller.image_build_origin.is_some()) {
        (Kind::Files, true) => wire::FILES_KIND_IMAGE_BUILD_V1,
        (Kind::Files, false) => wire::FILES_KIND_SHARED_V1,
        (Kind::Workspace, _) => wire::FILES_KIND_WORKSPACE_V1,
    };
    connection_runtime::open_files_window(
        table(kind),
        caller,
        origin,
        || caller.image_build_origin.is_none() && asks_as(origin.pid) != origin.pid,
        || open_own(caller, scope, kind, maps),
        || maps(origin.pid),
        route,
        out,
    )
}

fn ring_image_build(pid: u32, id: u64, ticket: u64) -> Result<(), isize> {
    if !is_files(id) || ticket == 0 {
        return Err(-abi::errno::EINVAL);
    }
    let (caller, _, identity, origin) = image_build_stamp(pid)?;
    submit_ring(identity, (id, 0), caller.server, || {
        TASKS.record_filtered(identity, UNFILTERED_ONLY, || {
            super::own_image_custody::ring_server(pid, ticket, origin, || {
                FILES.lock().ring_image_build(id, ticket, &caller).map(drop)
            })
        })
    })
}

/// `SELF_OP_BIND_FILE_V1`: the description the server issued as `reference`
/// on the caller's own files or workspace connection `id`, bound once to a
/// new descriptor of the caller's table with the flags of its open: a
/// workspace description of the caller's scope (for a FIFO of the
/// workspace, a named pipe that keeps it).
fn bind_file(pid: u32, id: u64, reference: u64, flags: u64) -> Result<isize, isize> {
    if flags & !wire::BIND_CLOEXEC_V1 != 0 || reference == 0 {
        return Err(-abi::errno::EINVAL);
    }
    TASKS.check_filtered(pid, UNFILTERED_ONLY)?;
    let (caller, scope, _, kind) = caller_stamp(pid)?;
    if kind == Kind::Workspace {
        workspace_live(pid, scope)?;
    }
    let (issued, file) = claim_file(kind, &caller, scope, id, reference)?;
    let cloexec = if flags & wire::BIND_CLOEXEC_V1 != 0 {
        abi::linux_descriptor::MARK
    } else {
        0
    };
    const KEPT: u32 = abi::linux_descriptor::ACCESS
        | abi::linux_descriptor::WRITABLE
        | abi::boot_view::O_DIRECTORY
        | abi::boot_view::O_LARGEFILE
        | abi::boot_view::O_NOFOLLOW
        | abi::boot_view::O_PATH;
    let fd = with_fds(pid, |fds| {
        fds.alloc(FdEntry::fresh(
            FdKind::Workspace { file },
            issued.flags & KEPT | cloexec,
        ))
    });
    // A refused descriptor dropped the only reference: the token retires.
    if fd < 0 {
        return Err(fd as isize);
    }
    Ok(fd as isize)
}

/// `SELF_OP_BIND_SOCKET_V1`: socket `sock` NetworkOS issued on the caller's
/// own network connection `id`, bound once to a new descriptor of the
/// caller's table: the waiting end of a bell whose other end the Kernel
/// holds. The descriptor is in the table before a kept ring reaches it.
fn bind_socket(pid: u32, id: u64, sock: u64, flags: u64) -> Result<isize, isize> {
    let sock = wire::socket_id_v1(sock).ok_or(-abi::errno::EINVAL)?;
    if flags & !wire::BIND_CLOEXEC_V1 != 0 {
        return Err(-abi::errno::EINVAL);
    }
    judged(pid)?;
    let (caller, _) = network_stamp(pid)?;
    let cloexec = if flags & wire::BIND_CLOEXEC_V1 != 0 {
        abi::linux_descriptor::MARK
    } else {
        0
    };
    socket_lending::bind_socket(
        &NETWORK,
        &caller,
        id,
        sock,
        |bell, end| {
            with_fds(pid, |fds| {
                fds.alloc(FdEntry::fresh(FdKind::Bell { bell, end }, cloexec))
            })
        },
        pipe_signal_waiters,
    )
}
