mod custody;
mod direct_read;
pub mod fd_io;
pub(crate) mod fido_sysfs;
mod file_position;
#[cfg(any(
    test,
    all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    )
))]
mod file_trial;
mod files;
pub(crate) mod image_build;
pub mod ipc;
mod lent_pages;
mod node_secret;
pub(crate) mod persistent_home;
pub mod private_workspace;
mod record_locks;
#[path = "../../../linux_libos/src/reopen.rs"]
mod reopen_wire;
#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
mod resident;
#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
pub use resident::resident_turn;
#[cfg(any(test, all(target_os = "none", target_arch = "aarch64")))]
mod shared_backend;
mod stat_owner;
pub(crate) mod store_mount;
pub(crate) mod store_window;
pub mod syscalls;
mod token_map;
pub mod vfs_mount;
mod watch;
#[path = "../../../linux_libos/src/watch.rs"]
mod watch_wire;
mod workspace_names;

use crate::linux_forward::exo_linux_waitset_wait;
use crate::{Error, Result};
use abi::waitset::{WAITSET_EXECUTION_LIFECYCLE, WAITSET_IPC_STOR, WAITSET_TIMER0};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

const SERVER_WAITSET_MASK: u64 = WAITSET_IPC_STOR | WAITSET_TIMER0 | WAITSET_EXECUTION_LIFECYCLE;
const SERVER_WAIT_TIMEOUT_NS: u64 = 5_000_000;
const SERVER_WAITSET_ERROR_RETRY_LIMIT: u32 = 8;
const SERVER_QUEUE_COUNT: usize = 3;
/// Resident polls between two exit observations of the custody table.
const CUSTODY_SWEEP_ROUNDS: u32 = 256;
/// Subjects whose exit one sweep may observe.
const CUSTODY_SWEEP_BUDGET: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxCompatServerConfig {
    pub wait_timeout_ns: u64,
    pub waitset_error_retry_limit: u32,
}

impl Default for LinuxCompatServerConfig {
    fn default() -> Self {
        Self {
            wait_timeout_ns: SERVER_WAIT_TIMEOUT_NS,
            waitset_error_retry_limit: SERVER_WAITSET_ERROR_RETRY_LIMIT,
        }
    }
}

pub struct LinuxCompatServer {
    workspace: Mutex<
        Option<(
            abi::linux_workspace::WorkspaceIdentity,
            private_workspace::mount::WorkspaceMount,
        )>,
    >,

    server_pid: u32,
    config: LinuxCompatServerConfig,
    execution_lifecycle: Mutex<LinuxCompatExecutionLifecycleServerStateV1>,
    bridge_admission_failed: AtomicBool,
    diagnostic_phase: AtomicU32,
    workspace_transport_errno: core::sync::atomic::AtomicI32,
    /// Stage 5-0 observation of the Kernel-authorized workspace requests.
    /// It answers nothing; only its diagnostic report leaves the server.
    custody: Mutex<custody::Custody>,
    custody_rounds: AtomicU32,
    /// Retired tokens no mount of this server held (diagnostic).
    unreleased_retirements: AtomicU32,
    /// Stage 5a: references bound on the Kernel's compatibility connections
    /// and the pages of those connections.
    direct: Mutex<direct_read::Direct>,
    /// Stage 5c: the files mount of the groups without a workspace, made on
    /// the first event of a files connection.
    files: Mutex<Option<files::Files>>,
    /// Stage 5c-1: the route generation every workspace connection was told.
    published_routes: AtomicU64,
}

enum LinuxCompatExecutionLifecycleServerStateV1 {
    DiagnosticOnly,
    Active(crate::process_lifecycle::descriptor_handoff::LinuxCompatExecutionLifecycleProductionV1),
}

fn await_bridge_admission_v1(
    mut drive: impl FnMut() -> Result<bool>,
    mut wait: impl FnMut() -> Result<()>,
) -> Result<()> {
    loop {
        if drive()? {
            return Ok(());
        }
        // Pending has one causal exit: the exact descriptor ACK completion.
        // A timer wake merely permits another observation; it cannot admit
        // the service or retry a bridge control effect.
        match wait() {
            Ok(()) | Err(Error::WouldBlock) => {}
            Err(error) => return Err(error),
        }
    }
}

/// The temporary mount of workspace `identity`, made the first time a
/// request of it arrives: a different minted generation retires the
/// preceding mount. A stale reply can never select it: the Kernel validates
/// both ends. `hint`: the Kernel announced its larger frames; the receiver
/// must own `frame_capacity` bytes before it invites a larger write.
fn ensure_workspace_mount(
    owner: &mut Option<(
        abi::linux_workspace::WorkspaceIdentity,
        private_workspace::mount::WorkspaceMount,
    )>,
    identity: abi::linux_workspace::WorkspaceIdentity,
    hint: bool,
    frame_capacity: usize,
) -> core::result::Result<(), isize> {
    use crate::linux_forward::workspace_channel;
    use abi::linux_workspace as wire;
    if owner.as_ref().is_some_and(|(known, _)| *known == identity) {
        return Ok(());
    }
    let limit = workspace_byte_limit(hint, frame_capacity, |window, read_window| {
        workspace_channel(
            wire::BYTE_LIMIT,
            identity.root_pid as usize,
            identity.generation as usize,
            window,
            read_window,
        )
    });
    if limit < 0 {
        return Err(limit);
    }
    if !wire::admissible_byte_limit(limit as usize) {
        return Err(-abi::errno::EINVAL);
    }
    let volume = if limit as usize == wire::DISK_WORKSPACE_BYTES {
        #[cfg(all(target_os = "none", target_arch = "aarch64"))]
        {
            Some(private_workspace::native::connect(identity)?)
        }
        #[cfg(not(all(target_os = "none", target_arch = "aarch64")))]
        {
            return Err(-abi::errno::ENOSYS);
        }
    } else {
        None
    };
    let mount = private_workspace::mount::WorkspaceMount::with_volume(
        identity,
        if volume.is_some() { 32768 } else { 512 },
        limit as usize,
        256,
        volume,
    )?;
    *owner = Some((identity, mount));
    Ok(())
}

fn workspace_byte_limit(
    hint: bool,
    capacity: usize,
    mut query: impl FnMut(usize, usize) -> isize,
) -> isize {
    use abi::linux_workspace as wire;
    if !hint {
        return query(0, 0);
    }
    if capacity >= wire::HEADER_SIZE + wire::BULK_FILE_WRITE_WINDOW {
        let reply = query(
            wire::BULK_FILE_WRITE_WINDOW,
            wire::BULK_FILE_AND_DIRECTORY_READ_OFFER,
        );
        if reply != -abi::errno::EINVAL {
            return reply;
        }
    }
    let write = if capacity >= wire::HEADER_SIZE + wire::FILE_WRITE_WINDOW {
        wire::FILE_WRITE_WINDOW
    } else {
        0
    };
    for read in [
        wire::BULK_FILE_AND_DIRECTORY_READ_OFFER,
        wire::FILE_AND_DIRECTORY_READ_OFFER,
        wire::FILE_READ_WINDOW,
    ] {
        let reply = query(write, read);
        if reply != -abi::errno::EINVAL {
            return reply;
        }
    }
    query(write, 0)
}

#[cfg(test)]
#[test]
fn workspace_offers_only_reserved_frames_and_retries_only_unsupported_versions() {
    use abi::linux_workspace::{
        BULK_FILE_AND_DIRECTORY_READ_OFFER as BULK, BULK_FILE_WRITE_WINDOW as LARGE,
        FILE_AND_DIRECTORY_READ_OFFER as BOTH, FILE_READ_WINDOW as FILE,
        FILE_WRITE_WINDOW as WRITE, HEADER_SIZE,
    };
    for (hint, size, allowed) in [
        (
            true,
            LARGE,
            &[
                (LARGE, BULK),
                (WRITE, BULK),
                (WRITE, BOTH),
                (WRITE, FILE),
                (WRITE, 0),
            ][..],
        ),
        (
            true,
            WRITE,
            &[(WRITE, BULK), (WRITE, BOTH), (WRITE, FILE), (WRITE, 0)][..],
        ),
        (true, 4096, &[(0, BULK), (0, BOTH), (0, FILE), (0, 0)][..]),
        (false, LARGE, &[(0, 0)][..]),
    ] {
        for i in 0..allowed.len() {
            for terminal in [17, -abi::errno::ESTALE] {
                let mut issued = alloc::vec::Vec::new();
                assert_eq!(
                    workspace_byte_limit(hint, HEADER_SIZE + size, |w, r| {
                        issued.push((w, r));
                        if issued.len() - 1 == i {
                            terminal
                        } else {
                            -abi::errno::EINVAL
                        }
                    }),
                    terminal
                );
                assert_eq!(issued, &allowed[..=i]);
            }
        }
    }
}

impl LinuxCompatServer {
    /// Host diagnostics have no protected lifecycle admission.
    pub fn new(server_pid: u32, config: LinuxCompatServerConfig) -> Self {
        Self {
            workspace: Mutex::new(None),
            server_pid,
            config,
            execution_lifecycle: Mutex::new(
                LinuxCompatExecutionLifecycleServerStateV1::DiagnosticOnly,
            ),
            bridge_admission_failed: AtomicBool::new(false),
            diagnostic_phase: AtomicU32::new(0),
            workspace_transport_errno: core::sync::atomic::AtomicI32::new(0),
            custody: Mutex::new(custody::Custody::observing()),
            custody_rounds: AtomicU32::new(0),
            unreleased_retirements: AtomicU32::new(0),
            direct: Mutex::new(direct_read::Direct::new()),
            files: Mutex::new(None),
            published_routes: AtomicU64::new(0),
        }
    }

    /// Activate the protected LinuxCompat lifecycle before serving any work.
    pub fn new_with_execution_lifecycle(
        server_pid: u32,
        config: LinuxCompatServerConfig,
    ) -> Result<Self> {
        let runtime = crate::process_lifecycle::descriptor_handoff::
            LinuxCompatExecutionLifecycleProductionV1::activate(server_pid)?;
        Ok(Self {
            workspace: Mutex::new(None),
            server_pid,
            config,
            execution_lifecycle: Mutex::new(LinuxCompatExecutionLifecycleServerStateV1::Active(
                runtime,
            )),
            bridge_admission_failed: AtomicBool::new(false),
            diagnostic_phase: AtomicU32::new(0),
            workspace_transport_errno: core::sync::atomic::AtomicI32::new(0),
            custody: Mutex::new(custody::Custody::observing()),
            custody_rounds: AtomicU32::new(0),
            unreleased_retirements: AtomicU32::new(0),
            direct: Mutex::new(direct_read::Direct::new()),
            files: Mutex::new(None),
            published_routes: AtomicU64::new(0),
        })
    }

    fn await_kernel_bridge_admission(&self) -> Result<()> {
        if self.bridge_admission_failed.load(Ordering::Acquire) {
            return Err(Error::InvalidArgument);
        }
        let result = await_bridge_admission_v1(
            || {
                self.diagnostic_phase.store(1, Ordering::Release);
                let mut state = self.execution_lifecycle.lock();
                let LinuxCompatExecutionLifecycleServerStateV1::Active(runtime) = &mut *state
                else {
                    return Err(Error::InvalidArgument);
                };
                match runtime.serve_once() {
                    Ok(_) | Err(Error::WouldBlock) => {}
                    Err(error) => return Err(error),
                }
                Ok(runtime.descriptor_handoff_complete())
            },
            || {
                self.diagnostic_phase.store(2, Ordering::Release);
                exo_linux_waitset_wait(SERVER_WAITSET_MASK, self.config.wait_timeout_ns).map(|_| ())
            },
        );
        if result.is_err() {
            // Preserve failure on reentry. Neither a wakeup nor a second
            // serve_loop call may reconstruct an admission after failure.
            self.bridge_admission_failed.store(true, Ordering::Release);
        }
        result
    }

    pub fn serve_once(&self) -> Result<()> {
        self.serve_forward_request_once()
    }

    fn require_kernel_bridge_admission(&self) -> Result<()> {
        if self.bridge_admission_failed.load(Ordering::Acquire) {
            return Err(Error::InvalidArgument);
        }
        let state = self.execution_lifecycle.lock();
        match &*state {
            LinuxCompatExecutionLifecycleServerStateV1::Active(runtime)
                if runtime.descriptor_handoff_complete() =>
            {
                Ok(())
            }
            _ => Err(Error::WouldBlock),
        }
    }

    /// Stages 5a, 5b-1 and 5b-2: serve the rings the Kernel admitted and
    /// forget the connections it ended. No call is made while no connection
    /// and no private workspace exist: a group's adopting query may create
    /// a connection this server learns of only from its first ring.
    fn serve_direct_once(&self) -> Result<()> {
        let files = self.serve_files_once();
        if let Err(error) = files
            && error != Error::WouldBlock
        {
            return Err(error);
        }
        let workspace = self.serve_workspace_direct_once();
        if files.is_ok() || workspace.is_ok() {
            Ok(())
        } else {
            Err(Error::WouldBlock)
        }
    }

    /// Stage 5c: the files connections' events and the retired files
    /// descriptions. The poll is one call while nothing happens.
    fn serve_files_once(&self) -> Result<()> {
        use abi::compat_connection as ring;
        let service = |op: u64, a: [usize; 5]| unsafe {
            crate::arch::kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                op as usize,
                a[0],
                a[1],
                a[2],
                a[3],
                a[4],
            )
        };
        let describe = |connection: u64| {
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
            (rc == 0).then_some(info)
        };
        let mut events = [ring::EventV1::default(); direct_read::EVENTS];
        let count = service(
            ring::SERVICE_OP_POLL_FILES_V1,
            [events.as_mut_ptr() as usize, events.len(), 0, 0, 0],
        );
        let events = &events[..usize::try_from(count).unwrap_or(0).min(events.len())];
        let mut files = self.files.lock();
        let mut progressed = !events.is_empty();
        // Retired descriptions, a bounded number per round.
        if let Some(mount) = files.as_mut() {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            mount.show_store();
            for _ in 0..64 {
                let token = service(ring::SERVICE_OP_TAKE_RETIRED_FILES_V1, [0; 5]);
                if token <= 0 {
                    break;
                }
                mount.retire(token as u64);
                progressed = true;
            }
            progressed |= mount.watches.round();
        }
        for event in events {
            if event.kind == ring::EVENT_RUNG_V1 && event.operation == ring::FILES_OP_IMAGE_BUILD_V1
            {
                if let Some(info) = describe(event.connection) {
                    image_build::serve_ring(self.server_pid, event, &info);
                }
                for _ in 0..SERVER_WAITSET_ERROR_RETRY_LIMIT {
                    let rc = service(
                        ring::SERVICE_OP_WAKE_V1,
                        [event.connection as usize, 0, event.reference as usize, 0, 0],
                    );
                    if rc != -abi::errno::EAGAIN {
                        break;
                    }
                    let _ = exo_linux_waitset_wait(WAITSET_TIMER0, 1_000_000);
                }
                continue;
            }
            if event.kind == ring::EVENT_RUNG_V1
                && files
                    .as_ref()
                    .is_none_or(|mount| !mount.direct.knows(event.connection))
            {
                if let Some(info) = describe(event.connection) {
                    if files
                        .as_ref()
                        .is_none_or(|mount| mount.generation() != info.workspace)
                    {
                        #[cfg(all(
                            feature = "resident-images",
                            target_arch = "aarch64",
                            target_os = "none"
                        ))]
                        resident::select(false);
                        *files = files::Files::new(self.server_pid, info.workspace);
                    }
                    if let Some(mount) = files.as_mut() {
                        mount.bind_boot_index();
                        mount.direct.learn_connection(&info);
                        // The new connection learns the overlay's changed
                        // directories before its first answer.
                        mount.publish_changed(true);
                    }
                }
            }
            let Some(mount) = files.as_mut() else {
                continue;
            };
            let wake = |connection: u64, slot: u64| {
                service(
                    ring::SERVICE_OP_WAKE_V1,
                    [connection as usize, slot as usize, 0, 0, 0],
                );
            };
            if event.kind == ring::EVENT_RUNG_V1 && event.operation == ring::FILES_OP_NAME_V1 {
                let slot = usize::try_from(event.slot).unwrap_or(usize::MAX);
                let connection = event.connection;
                mount.serve_name(connection, slot, |reference, token, inode, flags| {
                    service(
                        ring::SERVICE_OP_ISSUE_FILE_V1,
                        [
                            connection as usize,
                            reference as usize,
                            token as usize,
                            inode as usize,
                            flags as usize,
                        ],
                    )
                });
                wake(event.connection, event.slot);
                continue;
            }
            let held = (event.kind == ring::EVENT_RUNG_V1 && event.operation == ring::OP_ADOPT_V1)
                .then(|| mount.held(event.reference))
                .flatten();
            let files::Files {
                mount: fs,
                store,
                home,
                own,
                direct,
                watches,
                #[cfg(all(
                    feature = "resident-images",
                    target_arch = "aarch64",
                    target_os = "none"
                ))]
                trial,
                ..
            } = mount;
            #[cfg(all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            ))]
            if event.kind == ring::EVENT_REVOKED_V1 {
                trial.revoked(fs, event.connection);
            }
            #[cfg(all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            ))]
            let mut observed = None;
            direct.events(
                core::slice::from_ref(event),
                |header, input, output| {
                    let request = header.parse(input)?;
                    let beside = match abi::vfs_mount::mount_of_token(header.handle) {
                        store_mount::MOUNT => Some(&mut *store),
                        persistent_home::HOME => Some(&mut *home),
                        persistent_home::OWN => Some(&mut *own),
                        _ => None,
                    };
                    if let Some(mount) = beside {
                        let result = mount.as_mut()?.dispatch(request, output);
                        watches.tell();
                        return Some(result);
                    }
                    let result = fs.dispatch_with_reply_hint(request, output, &mut false);
                    watches.tell();
                    #[cfg(all(
                        feature = "resident-images",
                        target_arch = "aarch64",
                        target_os = "none"
                    ))]
                    if trial.observes(event, header) {
                        let bytes = (result == Ok(abi::compat_turn::BLOCK as i64))
                            .then(|| <[u8; abi::compat_turn::BLOCK]>::try_from(&*output).ok())
                            .flatten();
                        observed = Some((header, bytes));
                    }
                    Some(result)
                },
                |_| held,
                |connection, slot, reference| {
                    let mut info = ring::ConnectInfoV1::default();
                    let rc = service(
                        ring::SERVICE_OP_ADOPT_V1,
                        [
                            connection as usize,
                            slot as usize,
                            reference as usize,
                            (&raw mut info) as usize,
                            ring::CONNECT_INFO_BYTES_V1,
                        ],
                    );
                    (rc, info)
                },
                wake,
            );
            #[cfg(all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            ))]
            if let Some((header, bytes)) = observed {
                resident::select(trial.published(fs, header, bytes, resident::execution()));
            }
        }
        if progressed {
            Ok(())
        } else {
            Err(Error::WouldBlock)
        }
    }

    fn serve_workspace_direct_once(&self) -> Result<()> {
        use abi::compat_connection as ring;
        // Stage 5c-1: a group's first name ring may come on a connection
        // this server has not learned yet, before any workspace mount exists;
        // the poll is one call while nothing happens.
        let mut events = [ring::EventV1::default(); direct_read::EVENTS];
        let count = unsafe {
            crate::arch::kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                ring::SERVICE_OP_POLL_V1 as usize,
                events.as_mut_ptr() as usize,
                events.len(),
                0,
                0,
                0,
            )
        };
        let count = usize::try_from(count).unwrap_or(0);
        let events = &events[..count.min(events.len())];
        // An ended connection's window is gone from this server once the
        // Kernel reported it: forget it before anything writes to windows.
        self.direct.lock().forget_revoked(events);
        let (_, generation) = crate::workspace_client::routes();
        if self.published_routes.swap(generation, Ordering::AcqRel) != generation {
            self.direct.lock().publish_routes(generation);
        }
        if events.is_empty() {
            return Err(Error::WouldBlock);
        }
        let revocation = events.iter().any(|e| e.kind == ring::EVENT_REVOKED_V1);
        let mut workspace = self.workspace.lock();
        // The descriptions callers asked to adopt, as the mount that holds
        // them knows them: one this server binds on an open, with the access
        // mode it was opened with.
        let held: [_; direct_read::EVENTS] = core::array::from_fn(|i| match events.get(i) {
            Some(e) if e.kind == ring::EVENT_RUNG_V1 && e.operation == ring::OP_ADOPT_V1 => {
                let known = match abi::vfs_mount::mount_of_token(e.reference) {
                    _ if !direct_bindable(e.reference) => None,
                    0 => workspace.as_ref().and_then(|(scope, mount)| {
                        mount
                            .access_mode(e.reference)
                            .ok()
                            .map(|flags| (*scope, flags))
                    }),
                    number => mount_held(number, e.reference),
                };
                (e.reference, known)
            }
            _ => (0, None),
        });
        let mut direct = self.direct.lock();
        // Name rings (stage 5c-1) are served here, in the order they came.
        let mut rest = [ring::EventV1::default(); direct_read::EVENTS];
        let mut others = 0;
        for event in events {
            if event.kind == ring::EVENT_RUNG_V1 && event.operation == ring::FILES_OP_NAME_V1 {
                let slot = usize::try_from(event.slot).unwrap_or(usize::MAX);
                self.serve_workspace_name(&mut workspace, &mut direct, event.connection, slot);
                unsafe {
                    crate::arch::kagiroi_exo_syscall6(
                        abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                        ring::SERVICE_OP_WAKE_V1 as usize,
                        event.connection as usize,
                        event.slot as usize,
                        0,
                        0,
                        0,
                    );
                }
            } else {
                rest[others] = *event;
                others += 1;
            }
        }
        let events = &rest[..others];
        direct.events(
            events,
            |header, input, output| {
                // The same mount operation the Kernel's projection runs; a
                // request of another workspace generation is not served.
                let request = header.parse(input)?;
                match abi::vfs_mount::mount_of_token(header.handle) {
                    0 => {
                        let (scope, mount) = workspace.as_mut()?;
                        if *scope != header.workspace {
                            return None;
                        }
                        Some(mount.dispatch_with_reply_hint(request, output, &mut false))
                    }
                    // Stage 5b-5: the persistent home's and the FIDO view's
                    // descriptions, as their projection serves them (the
                    // temporary mount need not exist yet); each checks the
                    // generation itself.
                    number => mount_dispatch(number, request, output),
                }
            },
            |token| {
                held.iter()
                    .find(|(t, _)| *t == token)
                    .and_then(|(_, known)| *known)
            },
            |connection, slot, reference| {
                let mut info = ring::ConnectInfoV1::default();
                let rc = unsafe {
                    crate::arch::kagiroi_exo_syscall6(
                        abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                        ring::SERVICE_OP_ADOPT_V1 as usize,
                        connection as usize,
                        slot as usize,
                        reference as usize,
                        (&raw mut info) as usize,
                        ring::CONNECT_INFO_BYTES_V1,
                    )
                };
                (rc, info)
            },
            |connection, slot| unsafe {
                crate::arch::kagiroi_exo_syscall6(
                    abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                    ring::SERVICE_OP_WAKE_V1 as usize,
                    connection as usize,
                    slot as usize,
                    0,
                    0,
                    0,
                );
            },
        );
        drop(workspace);
        if direct.report_due(revocation) {
            let c = direct.counters;
            let connections = direct.connections();
            let (busy, abandoned) = direct.client_counters();
            drop(direct);
            let o = c.served_ops;
            serial_println!(
                "[LINUX_COMPAT][compat_connection] reason=serve connections={} bound={} connect_failed={} adopted={} adopt_declined={} served={} refused={} revoked={} read={} pread={} write={} pwrite={} seek={} stat={} list={} truncate={} sync={} datasync={} client_busy={} client_abandoned={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                connections,
                c.bound,
                c.connect_failed,
                c.adopted,
                c.adopt_declined,
                c.served,
                c.refused,
                c.revoked,
                o[ring::OP_READ_V1 as usize],
                o[ring::OP_PREAD_V1 as usize],
                o[ring::OP_WRITE_V1 as usize],
                o[ring::OP_PWRITE_V1 as usize],
                o[ring::OP_SEEK_V1 as usize],
                o[ring::OP_STAT_V1 as usize],
                o[ring::OP_LIST_V1 as usize],
                o[ring::OP_TRUNCATE_V1 as usize],
                o[ring::OP_SYNC_V1 as usize],
                o[ring::OP_DATASYNC_V1 as usize],
                busy,
                abandoned
            );
        }
        Ok(())
    }

    fn serve_execution_lifecycle_once(&self) -> Result<()> {
        crate::arch::begin_lifecycle_poll_diagnostic();
        let mut state = self.execution_lifecycle.lock();
        match &mut *state {
            LinuxCompatExecutionLifecycleServerStateV1::DiagnosticOnly => Err(Error::WouldBlock),
            LinuxCompatExecutionLifecycleServerStateV1::Active(runtime) => {
                // A swapped image's own lifecycle offers follow its record.
                let swapped = take_image_swaps(runtime)?;
                if runtime.serve_once()? + swapped == 0 {
                    Err(Error::WouldBlock)
                } else {
                    Ok(())
                }
            }
        }
    }

    fn reap_workspace_descriptions(&self) -> Result<()> {
        use crate::linux_forward::workspace_channel;
        let mut current = self.workspace.lock();
        let Some((scope, owner)) = current.as_mut() else {
            return Ok(());
        };
        let (root, generation) = (scope.root_pid as usize, scope.generation as usize);
        let reaped = reap_retired(
            || workspace_channel(abi::linux_workspace::TAKE_RETIRED, root, generation, 0, 0),
            |token| {
                self.custody.lock().observe_retired(token);
                self.direct.lock().retired(token);
                release_retired(
                    owner,
                    token,
                    |token| {
                        if abi::vfs_mount::mount_of_token(token) == store_mount::MOUNT {
                            store_mount::release(token)
                        } else {
                            persistent_home::release(token)
                        }
                    },
                    fido_sysfs::release,
                )
            },
        );
        match reaped {
            Reaped::Drained { unreleased } => {
                drop(current);
                if unreleased != 0 {
                    self.unreleased_retirements
                        .fetch_add(unreleased, Ordering::Relaxed);
                }
                self.sweep_custody();
                Ok(())
            }
            Reaped::Stale => {
                *current = None;
                drop(current);
                self.end_custody_generation();
                Ok(())
            }
            Reaped::Failed => Err(Error::InvalidArgument),
        }
    }

    fn sweep_custody(&self) {
        let rounds = self.custody_rounds.fetch_add(1, Ordering::Relaxed);
        if rounds % CUSTODY_SWEEP_ROUNDS != CUSTODY_SWEEP_ROUNDS - 1 {
            return;
        }
        let mut custody = self.custody.lock();
        if custody.connection_count() != 0 {
            // While observing, the Kernel alone closes descriptions.
            let _ = custody.sweep(CUSTODY_SWEEP_BUDGET, crate::syscall::observe_exit_status);
        }
    }

    fn end_custody_generation(&self) {
        let mut custody = self.custody.lock();
        if custody.workspace().is_none() {
            return;
        }
        let report = self.custody_report(&custody);
        custody.bind(None);
        drop(custody);
        self.emit_custody_report("retired", report, None);
    }

    fn custody_report(&self, custody: &custody::Custody) -> CustodyReport {
        CustodyReport {
            generation: custody.workspace(),
            counters: custody.counters,
            references: custody.reference_count(),
            connections: custody.connection_count(),
            descriptions: custody.description_count(0),
            // Mount 1 is the persistent home (persistent_home's HOME).
            home_descriptions: custody.description_count(1),
            disabled: custody.disabled(),
        }
    }

    fn emit_custody_report(&self, reason: &str, report: CustodyReport, mount_open: Option<usize>) {
        let c = report.counters;
        let generation = report.generation.map_or(0, |scope| scope.generation);
        // mount0_open equals descriptions0 while every Kernel retirement and
        // every granted description has been observed.
        match mount_open {
            Some(open) => serial_println!(
                "[LINUX_COMPAT][custody] reason={} generation={} registered={} retired={} retired_unknown={} inherited={} unknown_use={} access_disagree={} exited={} sweeps={} exit_pending={} exit_unknown={} overflow={} references={} connections={} descriptions0={} mount0_open={} descriptions_home={} disabled={} unreleased_retired={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                reason,
                generation,
                c.registered,
                c.retired,
                c.retired_unknown,
                c.inherited,
                c.unknown_use,
                c.access_disagree,
                c.exited,
                c.sweeps,
                c.exit_pending,
                c.exit_unknown,
                c.overflow,
                report.references,
                report.connections,
                report.descriptions,
                open,
                report.home_descriptions,
                u8::from(report.disabled),
                self.unreleased_retirements.load(Ordering::Relaxed)
            ),
            None => serial_println!(
                "[LINUX_COMPAT][custody] reason={} generation={} registered={} retired={} retired_unknown={} inherited={} unknown_use={} access_disagree={} exited={} sweeps={} exit_pending={} exit_unknown={} overflow={} references={} connections={} descriptions0={} mount0_open=na descriptions_home={} disabled={} unreleased_retired={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                reason,
                generation,
                c.registered,
                c.retired,
                c.retired_unknown,
                c.inherited,
                c.unknown_use,
                c.access_disagree,
                c.exited,
                c.sweeps,
                c.exit_pending,
                c.exit_unknown,
                c.overflow,
                report.references,
                report.connections,
                report.descriptions,
                report.home_descriptions,
                u8::from(report.disabled),
                self.unreleased_retirements.load(Ordering::Relaxed)
            ),
        }
    }
    /// The forwarding queue's turn: the descriptions no descriptor holds any
    /// more go back to their mounts. The Kernel forwards and projects no
    /// Linux call (stage 5c-4); a workspace's calls come on its rings.
    fn serve_forward_request_once(&self) -> Result<()> {
        self.reap_workspace_descriptions()?;
        self.require_kernel_bridge_admission()?;
        Err(Error::WouldBlock)
    }

    /// Token-free failed-run observation only. Drains the already retained
    /// diagnostic events; it cannot change admission or retry an effect.
    /// Terminal-only diagnostic, using the native channel's original signed errno.
    pub fn lifecycle_call_diagnostic(&self) -> (isize, u64) {
        crate::arch::lifecycle_call_diagnostic()
    }

    pub fn workspace_transport_errno(&self) -> i32 {
        self.workspace_transport_errno.load(Ordering::Acquire)
    }

    pub fn terminal_failure_diagnostic(&self) -> [u64; 5] {
        let mut data = [
            u64::from(self.diagnostic_phase.load(Ordering::Acquire)),
            crate::linux_forward::last_waitset_result() as u64,
            0,
            0,
            0,
        ];
        let mut state = self.execution_lifecycle.lock();
        if let LinuxCompatExecutionLifecycleServerStateV1::Active(runtime) = &mut *state {
            // Index 2 is reserved zero; private handoff state is not exported.
            while let Some(event) = runtime.take_transport_event() {
                data[3] = u64::from(event.kind) | u64::from(event.runtime_reason) << 32;
                data[4] = event.event_sequence;
            }
        }
        data
    }
    pub fn serve_loop(&self) -> Result<()> {
        self.await_kernel_bridge_admission()?;
        let mut first_queue = 0;
        #[cfg(all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        ))]
        let mut driver = resident::Driver::new()?;
        run_server_loop_v1(
            || {
                #[cfg(all(
                    feature = "resident-images",
                    target_arch = "aarch64",
                    target_os = "none"
                ))]
                let polled = driver.poll(self, &mut first_queue);
                #[cfg(not(all(
                    feature = "resident-images",
                    target_arch = "aarch64",
                    target_os = "none"
                )))]
                let polled = self.serve_round(&mut first_queue);
                polled
            },
            || {
                self.diagnostic_phase.store(4, Ordering::Release);
                exo_linux_waitset_wait(SERVER_WAITSET_MASK, self.config.wait_timeout_ns)
            },
            self.config.waitset_error_retry_limit,
        )
    }

    fn serve_round(&self, first_queue: &mut usize) -> Result<bool> {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            persistent_home::register_if_ready();
            persistent_home::settle();
            fido_sysfs::register_route();
            fido_sysfs::report_registration();
            #[cfg(feature = "resident-images")]
            resident::probe();
            #[cfg(not(feature = "resident-images"))]
            store_window::probe_once();
            store_mount::register_if_ready();
        }
        self.diagnostic_phase.store(3, Ordering::Release);
        let polls: [(u32, fn(&Self) -> Result<()>); SERVER_QUEUE_COUNT] = [
            (0x10, Self::serve_once),
            (0x12, Self::serve_execution_lifecycle_once),
            (0x13, Self::serve_direct_once),
        ];
        poll_server_round_v1(first_queue, |index| {
            let (failure_phase, poll) = polls[index];
            let result = poll(self);
            if result.is_err_and(|error| error != Error::WouldBlock) {
                self.diagnostic_phase
                    .store(failure_phase, Ordering::Release);
            }
            result
        })
    }
}

/// Swap records taken in one round of the resident loop.
const SWAPS_PER_ROUND: usize = 8;

/// exec in the libOS: the Kernel's records of completed swaps (652
/// TAKE_SWAPPED, `image_build::take_swapped`), each consumed by the
/// lifecycle as a committed image was, once the descriptor handoff is
/// complete. A record that is not one ends the loop, as an invalid commit
/// receipt did.
fn take_image_swaps(
    runtime: &mut crate::process_lifecycle::descriptor_handoff::LinuxCompatExecutionLifecycleProductionV1,
) -> Result<usize> {
    if !runtime.descriptor_handoff_complete() {
        return Ok(0);
    }
    let mut taken = 0;
    while taken < SWAPS_PER_ROUND {
        match image_build::take_swapped() {
            Ok(Some(swap)) => runtime.consume_image_swapped(swap)?,
            Ok(None) => break,
            Err(()) => return Err(Error::InvalidArgument),
        }
        taken += 1;
    }
    Ok(taken)
}

#[derive(Clone, Copy)]
struct CustodyReport {
    generation: Option<abi::linux_workspace::WorkspaceIdentity>,
    counters: custody::Counters,
    references: usize,
    connections: usize,
    descriptions: usize,
    home_descriptions: usize,
    disabled: bool,
}

impl LinuxCompatServer {
    fn with_workspace<T>(
        &self,
        generation: u64,
        namespace: u32,
        read: impl FnOnce(&private_workspace::mount::WorkspaceMount) -> core::result::Result<T, isize>,
    ) -> core::result::Result<T, i32> {
        let guard = self.workspace.lock();
        let (scope, mount) = guard.as_ref().ok_or(abi::errno::ENOENT as i32)?;
        if scope.generation != generation || scope.fs_namespace != namespace {
            return Err(abi::errno::ESTALE as i32);
        }
        read(mount).map_err(|e| (-e) as i32)
    }
}
impl crate::workspace_client::WorkspaceImageSource for LinuxCompatServer {
    fn bytes(
        &self,
        generation: u64,
        namespace: u32,
        relative: &str,
        limit: usize,
    ) -> core::result::Result<alloc::vec::Vec<u8>, i32> {
        self.with_workspace(generation, namespace, |mount| {
            mount.image_bytes(relative.as_bytes(), limit)
        })
    }
    fn directory(
        &self,
        generation: u64,
        namespace: u32,
        token: u64,
    ) -> core::result::Result<alloc::string::String, i32> {
        self.with_workspace(generation, namespace, |mount| mount.directory_path(token))
    }
}

/// A description the direct path binds (stages 5a, 5b-2 and 5b-5): one of
/// the temporary mount that is not a FIFO, one of the persistent home, of the
/// read-only FIDO `/sys` view or of the read-only package store. The Kernel
/// projects no fd operation of a workspace description any more.
fn direct_bindable(token: u64) -> bool {
    match abi::vfs_mount::mount_of_token(token) {
        0 => abi::linux_workspace::fifo_inode(token).is_none(),
        HOME_MOUNT | fido_sysfs::MOUNT | store_mount::MOUNT => true,
        _ => false,
    }
}

use persistent_home::HOME as HOME_MOUNT;

/// A description of the persistent home, the FIDO view or the package store
/// as its mount knows it (stage 5b-5): its workspace generation and access
/// mode; `None` for another mount or one the mount does not hold.
fn mount_held(mount: u16, token: u64) -> Option<(abi::linux_workspace::WorkspaceIdentity, u32)> {
    if mount == fido_sysfs::MOUNT {
        return fido_sysfs::held(token).ok();
    }
    if mount != HOME_MOUNT && mount != store_mount::MOUNT {
        return None;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        if mount == store_mount::MOUNT {
            return store_mount::held(token).ok();
        }
        persistent_home::held(token).ok()
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = token;
        None
    }
}

/// A direct request on a description of the persistent home, the FIDO view
/// or the package store (stage 5b-5): the same mount operation its projection
/// ran. `None` for another mount.
fn mount_dispatch(
    mount: u16,
    request: abi::linux_workspace::WorkspaceRequest<'_>,
    output: &mut [u8],
) -> Option<core::result::Result<i64, isize>> {
    if mount == fido_sysfs::MOUNT {
        return Some(fido_sysfs::dispatch_ring(request, output));
    }
    if mount != HOME_MOUNT && mount != store_mount::MOUNT {
        return None;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        if mount == store_mount::MOUNT {
            return Some(store_mount::dispatch_bound(request, output));
        }
        Some(persistent_home::dispatch_bound(request, output))
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (request, output);
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Reaped {
    /// The transport has no retired token left. `unreleased` tokens were
    /// taken but no mount of this server held them.
    Drained { unreleased: u32 },
    /// The workspace generation ended.
    Stale,
    /// The transport refused the request.
    Failed,
}

/// Take retired tokens until the transport has none. A token is already
/// gone from the Kernel once taken; one this server cannot close leaves a
/// description open, so it is counted and never stops the server.
fn reap_retired(
    mut take: impl FnMut() -> isize,
    mut release: impl FnMut(u64) -> core::result::Result<(), isize>,
) -> Reaped {
    let mut unreleased = 0u32;
    loop {
        match take() {
            0 => return Reaped::Drained { unreleased },
            n if n == -abi::errno::ESTALE => return Reaped::Stale,
            n if n < 0 => return Reaped::Failed,
            token => {
                if release(token as u64).is_err() {
                    unreleased = unreleased.saturating_add(1);
                }
            }
        }
    }
}

/// The mount a retired token names closes it: the temporary mount its own
/// descriptions, a backend mount (the persistent home, mount 1, and the
/// package store, mount 3) its own, and the FIDO `/sys` view (mount 2) its own.
fn release_retired(
    temporary: &mut private_workspace::mount::WorkspaceMount,
    token: u64,
    home: impl FnOnce(u64) -> core::result::Result<(), isize>,
    sysfs: impl FnOnce(u64) -> core::result::Result<(), isize>,
) -> core::result::Result<(), isize> {
    match abi::vfs_mount::mount_of_token(token) {
        0 => temporary.release(token),
        1 | store_mount::MOUNT => home(token),
        fido_sysfs::MOUNT => sysfs(token),
        _ => Err(-abi::errno::ENODEV),
    }
}

// A bounded round visits every queue. Start with the first queue that had
// work in the previous active round. An empty round keeps that starting point
// across the wait, so an active queue is tried first when work resumes.
fn poll_server_round_v1(
    first: &mut usize,
    mut poll: impl FnMut(usize) -> Result<()>,
) -> Result<bool> {
    let start = *first;
    let mut progressed = false;
    for offset in 0..SERVER_QUEUE_COUNT {
        let index = (start + offset) % SERVER_QUEUE_COUNT;
        match poll(index) {
            Ok(()) => {
                if !progressed {
                    *first = index;
                    progressed = true;
                }
            }
            Err(Error::WouldBlock) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(progressed)
}

// Receive operations remain nonblocking. Only the waitset owns the task's
// suspension/resume frontier; a wait error cannot authorize another wait ABI.
fn run_server_loop_v1(
    mut poll: impl FnMut() -> Result<bool>,
    mut wait: impl FnMut() -> Result<usize>,
    waitset_error_retry_limit: u32,
) -> Result<()> {
    let retry_limit = waitset_error_retry_limit.max(1);
    let mut waitset_error_streak = 0u32;
    loop {
        if poll()? {
            waitset_error_streak = 0;
            continue;
        }
        match wait() {
            Ok(_) | Err(Error::WouldBlock) => waitset_error_streak = 0,
            Err(Error::IOError) => {
                waitset_error_streak = waitset_error_streak.saturating_add(1);
                if waitset_error_streak >= retry_limit {
                    return Err(Error::IOError);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod bridge_admission_tests {
    #[test]
    fn terminal_diagnostic_preserves_failed_admission_without_retry() {
        let server = super::LinuxCompatServer::new(4102, super::LinuxCompatServerConfig::default());
        assert_eq!(server.serve_loop(), Err(super::Error::InvalidArgument));
        let data = server.terminal_failure_diagnostic();
        assert_eq!(data[0], 1);
        assert_eq!(&data[2..], &[0, 0, 0]);
        assert_eq!(server.serve_loop(), Err(super::Error::InvalidArgument));
        assert_eq!(server.terminal_failure_diagnostic(), data);
    }

    use super::*;
    use core::cell::Cell;

    #[test]
    fn pending_wakes_cannot_admit_without_descriptor_completion() {
        let observations = Cell::new(0);
        let waits = Cell::new(0);
        await_bridge_admission_v1(
            || {
                observations.set(observations.get() + 1);
                Ok(observations.get() == 4)
            },
            || {
                waits.set(waits.get() + 1);
                Err(Error::WouldBlock)
            },
        )
        .unwrap();
        assert_eq!(observations.get(), 4);
        assert_eq!(waits.get(), 3);
    }

    #[test]
    fn admission_failure_stops_before_wait_or_receive_and_does_not_retry() {
        let waits = Cell::new(0);
        assert_eq!(
            await_bridge_admission_v1(
                || Err(Error::InvalidArgument),
                || {
                    waits.set(waits.get() + 1);
                    Ok(())
                },
            ),
            Err(Error::InvalidArgument)
        );
        assert_eq!(waits.get(), 0);
        let observations = Cell::new(0);
        assert_eq!(
            await_bridge_admission_v1(
                || {
                    observations.set(observations.get() + 1);
                    Ok(false)
                },
                || Err(Error::IOError),
            ),
            Err(Error::IOError)
        );
        assert_eq!(observations.get(), 1);
    }

    #[test]
    fn diagnostic_server_never_receives_before_admission_even_on_reentry() {
        let server = LinuxCompatServer::new(3, LinuxCompatServerConfig::default());
        assert_eq!(server.serve_once(), Err(Error::WouldBlock));
        assert_eq!(
            server.require_kernel_bridge_admission(),
            Err(Error::WouldBlock)
        );
        assert_eq!(server.serve_loop(), Err(Error::InvalidArgument));
        assert!(server.bridge_admission_failed.load(Ordering::Acquire));
        assert_eq!(server.serve_once(), Err(Error::InvalidArgument));
        assert_eq!(server.serve_loop(), Err(Error::InvalidArgument));
    }
}

#[cfg(test)]
mod server_wait_tests {
    #[test]
    fn busy_queues_do_not_starve_lifecycle_permit_poll() {
        let mut first = 0;
        let mut visits = alloc::vec::Vec::new();
        for _ in 0..3 {
            assert_eq!(
                super::poll_server_round_v1(&mut first, |index| {
                    visits.push(index);
                    if index == 0 || index == 2 {
                        Ok(())
                    } else {
                        Err(crate::Error::WouldBlock)
                    }
                }),
                Ok(true)
            );
        }
        assert_eq!(visits, alloc::vec![0, 1, 2, 0, 1, 2, 0, 1, 2]);
    }
    #[test]
    fn server_round_waits_only_when_all_idle_and_keeps_fatal_errors_terminal() {
        let mut first = 0;
        assert_eq!(
            super::poll_server_round_v1(&mut first, |_| Err(crate::Error::WouldBlock)),
            Ok(false)
        );
        let mut visits = alloc::vec::Vec::new();
        assert_eq!(
            super::poll_server_round_v1(&mut first, |index| {
                visits.push(index);
                if index == 1 {
                    Err(crate::Error::PermissionDenied)
                } else {
                    Ok(())
                }
            }),
            Err(crate::Error::PermissionDenied)
        );
        assert_eq!(visits, alloc::vec![0, 1]);
    }

    #[test]
    fn active_direct_queue_leads_after_idle_and_all_queues_still_run() {
        let mut first = 0;
        let mut visits = alloc::vec::Vec::new();
        for reported in [Some(2), None, Some(0)] {
            assert_eq!(
                super::poll_server_round_v1(&mut first, |index| {
                    visits.push(index);
                    if reported == Some(index) {
                        Ok(())
                    } else {
                        Err(crate::Error::WouldBlock)
                    }
                }),
                Ok(reported.is_some())
            );
        }
        assert_eq!(visits, alloc::vec![0, 1, 2, 2, 0, 1, 2, 0, 1]);
        assert_eq!(first, 0);
    }

    use super::*;
    use core::cell::Cell;

    #[test]
    fn empty_wakes_return_to_nonblocking_polling() {
        let polls = Cell::new(0);
        let waits = Cell::new(0);
        assert_eq!(
            run_server_loop_v1(
                || {
                    polls.set(polls.get() + 1);
                    match polls.get() {
                        1 | 2 => Ok(false),
                        3 => Ok(true),
                        _ => Err(Error::InvalidArgument),
                    }
                },
                || {
                    waits.set(waits.get() + 1);
                    match waits.get() {
                        1 => Err(Error::WouldBlock),
                        2 => Ok(0),
                        _ => panic!("successful work must not wait"),
                    }
                },
                2,
            ),
            Err(Error::InvalidArgument)
        );
        assert_eq!(polls.get(), 4);
        assert_eq!(waits.get(), 2);
    }

    #[test]
    fn unavailable_waitset_exits_at_the_configured_bound() {
        for limit in [0, 1, 3] {
            let polls = Cell::new(0);
            let waits = Cell::new(0);
            assert_eq!(
                run_server_loop_v1(
                    || {
                        polls.set(polls.get() + 1);
                        Ok(false)
                    },
                    || {
                        waits.set(waits.get() + 1);
                        Err(Error::IOError)
                    },
                    limit,
                ),
                Err(Error::IOError)
            );
            assert_eq!(waits.get(), limit.max(1));
            assert_eq!(polls.get(), waits.get());
        }
    }

    #[test]
    fn successful_work_resets_the_wait_error_streak() {
        let polls = Cell::new(0);
        let waits = Cell::new(0);
        assert_eq!(
            run_server_loop_v1(
                || {
                    polls.set(polls.get() + 1);
                    Ok(polls.get() == 2)
                },
                || {
                    waits.set(waits.get() + 1);
                    Err(Error::IOError)
                },
                2,
            ),
            Err(Error::IOError)
        );
        assert_eq!(polls.get(), 4);
        assert_eq!(waits.get(), 3);
    }

    #[test]
    fn successful_or_empty_wait_resets_the_wait_error_streak() {
        for wake in [Ok(1), Err(Error::WouldBlock)] {
            let waits = Cell::new(0);
            assert_eq!(
                run_server_loop_v1(
                    || Ok(false),
                    || {
                        waits.set(waits.get() + 1);
                        if waits.get() == 2 {
                            wake
                        } else {
                            Err(Error::IOError)
                        }
                    },
                    2,
                ),
                Err(Error::IOError)
            );
            assert_eq!(waits.get(), 4);
        }
    }

    #[test]
    fn nonretryable_errors_stop_without_another_effect() {
        assert_eq!(
            run_server_loop_v1(
                || Err(Error::InvalidArgument),
                || panic!("receive failure must stop before waiting"),
                8,
            ),
            Err(Error::InvalidArgument)
        );
        let polls = Cell::new(0);
        assert_eq!(
            run_server_loop_v1(
                || {
                    polls.set(polls.get() + 1);
                    Ok(false)
                },
                || Err(Error::InvalidArgument),
                8,
            ),
            Err(Error::InvalidArgument)
        );
        assert_eq!(polls.get(), 1);
    }
}

#[cfg(test)]
mod retirement_tests {
    use super::*;
    use abi::linux_workspace::{VERSION, WorkspaceIdentity, WorkspaceOperation as Op};
    use private_workspace::mount::WorkspaceMount;

    fn open(mount: &mut WorkspaceMount, name: &[u8]) -> u64 {
        let header = abi::linux_workspace::WorkspaceRequestHeader {
            version: VERSION,
            operation: Op::Open as u16,
            subject_pid: mount_identity().root_pid,
            workspace: mount_identity(),
            request_id: 1,
            handle: 0,
            offset: 0o600,
            flags: 0o102, // O_RDWR | O_CREAT
            first_len: name.len() as u16,
            second_len: 0,
            input_len: 0,
            output_limit: 8,
            directory: 0,
            other_directory: 0,
        };
        let mut out = [0u8; 8];
        mount
            .dispatch(header.parse(name).unwrap(), &mut out)
            .unwrap() as u64
    }

    fn mount_identity() -> WorkspaceIdentity {
        WorkspaceIdentity {
            root_pid: 4103,
            fs_namespace: 3,
            generation: 9,
        }
    }

    /// Stage 5b-5: the direct path binds the temporary mount's descriptions
    /// that are not FIFOs, the persistent home's, the FIDO view's and the
    /// package store's (the Kernel projects no fd operation of a workspace
    /// description); never another mount's.
    #[test]
    fn the_direct_path_binds_the_temporary_mount_the_home_and_the_fido_view() {
        let shift = abi::vfs_mount::DESCRIPTION_MOUNT_SHIFT;
        assert!(super::direct_bindable(3));
        assert!(super::direct_bindable(
            (u64::from(super::HOME_MOUNT) << shift) | 3
        ));
        assert!(super::direct_bindable(
            (u64::from(fido_sysfs::MOUNT) << shift) | 3
        ));
        assert!(super::direct_bindable(
            (u64::from(store_mount::MOUNT) << shift) | 3
        ));
        // Off the guest no store is mounted: nothing to adopt.
        assert_eq!(
            super::mount_held(
                store_mount::MOUNT,
                (u64::from(store_mount::MOUNT) << shift) | 3
            ),
            None
        );
        assert!(!super::direct_bindable((7u64 << shift) | 3));
        let fifo = abi::linux_workspace::fifo_description(7, 5).unwrap();
        assert_eq!(abi::linux_workspace::fifo_inode(fifo), Some(7));
        assert!(!super::direct_bindable(fifo));
        assert_eq!(super::mount_held(0, 3), None);
        assert_eq!(super::mount_held(7, 3), None);
        // A token the view does not hold is not adopted.
        assert_eq!(
            super::mount_held(
                fido_sysfs::MOUNT,
                (u64::from(fido_sysfs::MOUNT) << shift) | 3
            ),
            None
        );
    }

    #[test]
    fn a_retired_home_token_is_closed_by_the_home_and_never_stops_the_server() {
        let mut mount = WorkspaceMount::new(mount_identity(), 20, 4096, 8).unwrap();
        let private = open(&mut mount, b"held");
        let home = (1u64 << abi::vfs_mount::DESCRIPTION_MOUNT_SHIFT) | 3;
        assert_eq!(abi::vfs_mount::mount_of_token(home), 1);
        // The reported failure: the temporary mount never held a home token.
        // Its refusal became the reap's error, which ends the server loop.
        assert_eq!(mount.release(home), Err(-abi::errno::EBADF));
        assert_eq!(
            run_server_loop_v1(|| Err(Error::InvalidArgument), || Ok(0), 8),
            Err(Error::InvalidArgument)
        );

        let sysfs = (u64::from(fido_sysfs::MOUNT) << abi::vfs_mount::DESCRIPTION_MOUNT_SHIFT) | 4;
        let mut queue = alloc::vec![private as isize, home as isize, sysfs as isize, 0];
        queue.reverse();
        let mut homes = alloc::vec::Vec::new();
        let mut views = alloc::vec::Vec::new();
        let reaped = reap_retired(
            || queue.pop().unwrap(),
            |token| {
                release_retired(
                    &mut mount,
                    token,
                    |token| {
                        homes.push(token);
                        Ok(())
                    },
                    |token| {
                        views.push(token);
                        Ok(())
                    },
                )
            },
        );
        assert_eq!(reaped, Reaped::Drained { unreleased: 0 });
        assert_eq!(homes, [home]);
        assert_eq!(views, [sysfs]);
        // The temporary mount closed its own description exactly once.
        assert_eq!(mount.release(private), Err(-abi::errno::EBADF));

        // A token no mount holds is counted; the loop goes on to the end.
        let unknown_mount = (5u64 << abi::vfs_mount::DESCRIPTION_MOUNT_SHIFT) | 1;
        let mut queue = alloc::vec![0, home as isize, unknown_mount as isize, private as isize];
        let reaped = reap_retired(
            || queue.pop().unwrap(),
            |token| {
                release_retired(
                    &mut mount,
                    token,
                    |_| Err(-abi::errno::ENODEV),
                    |_| Err(-abi::errno::ENODEV),
                )
            },
        );
        assert_eq!(reaped, Reaped::Drained { unreleased: 3 });
        assert!(queue.is_empty());

        let mut stale = alloc::vec![-abi::errno::ESTALE];
        assert_eq!(
            reap_retired(|| stale.pop().unwrap(), |_| Ok(())),
            Reaped::Stale
        );
        let mut failed = alloc::vec![-abi::errno::EINVAL];
        assert_eq!(
            reap_retired(|| failed.pop().unwrap(), |_| Ok(())),
            Reaped::Failed
        );
    }
}
