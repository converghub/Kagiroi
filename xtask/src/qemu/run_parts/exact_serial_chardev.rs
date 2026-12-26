use std::fmt;
use std::io;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::unix::net::UnixStream;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::unix::process::CommandExt as _;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::{MutexGuard, TryLockError};

pub(super) const EXACT_PRIMARY_SERIAL_CHILD_FD_V1: i32 = 196;
const BUILD_BROKER_RESERVED_FD_V1: i32 = 7;
const RAM_BACKEND_RESERVED_FD_V1: i32 = 194;
const EXACT_LOAD_QMP_RESERVED_FD_V1: i32 = 195;
const QEMU_EXECUTABLE_RESERVED_FD_V1: i32 = 197;
const QEMU_KERNEL_RESERVED_FD_V1: i32 = 198;
const RETIRED_AUTH_RESERVED_FD_V1: i32 = 199;
const FIRST_PRIVATE_ENDPOINT_FD_V1: i32 = RETIRED_AUTH_RESERVED_FD_V1 + 1;
const EXACT_PRIMARY_SERIAL_CHARDEV_ID_V1: &str = "kagiroi-serial-ring";
const MAX_SERIAL_WRITE_BYTES_V1: usize = 128 * 1024;
const MAX_SERIAL_WRITE_TIMEOUT_V1: Duration = Duration::from_secs(5);
const SERIAL_WRITE_LOCK_POLL_V1: Duration = Duration::from_millis(1);

const EXACT_PRIMARY_SERIAL_QEMU_ARGS_V1: [&str; 4] = [
    "-chardev",
    "socket,id=kagiroi-serial-ring,fd=196",
    "-serial",
    "chardev:kagiroi-serial-ring",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExactSerialEndpointRoleV1 {
    Child,
    HostPeer,
}

#[derive(Debug)]
pub(crate) enum ExactPrimarySerialChardevErrorV1 {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    UnsupportedHost,
    ReservedEndpointDescriptor {
        role: ExactSerialEndpointRoleV1,
        descriptor: i32,
    },
    TargetDescriptorCollision,
    TargetDescriptorAllocationDrift {
        actual: i32,
    },
    EndpointDescriptorNotCloseOnExec {
        role: ExactSerialEndpointRoleV1,
    },
    EndpointIdentityAlias,
    EndpointIdentityDrift {
        role: ExactSerialEndpointRoleV1,
    },
    ManagedArgumentCollision {
        index: usize,
    },
    ExactArgumentsAlreadyAppended,
    ExactArgumentsMissingFromCommand,
    ExactArgumentsDuplicatedInCommand,
    BindBeforeArgumentsAppended,
    AlreadyBound,
    InvalidInternalState,
    NonUtf8CommandArgument {
        index: usize,
    },
    WritePayloadTooLarge {
        actual: usize,
        maximum: usize,
    },
    WriteTimeoutOutOfRange,
    WriteLockTimedOut,
    WriteLockPoisoned,
    RuntimeAlreadyStarted,
    RuntimeStartIdentityInvalid,
    RuntimeWaitTimedOut,
    RuntimeStopped,
    Io(io::Error),
}

impl fmt::Display for ExactPrimarySerialChardevErrorV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            Self::UnsupportedHost => formatter
                .write_str("exact primary-serial descriptor custody requires macOS or Linux"),
            Self::ReservedEndpointDescriptor { role, descriptor } => write!(
                formatter,
                "exact primary-serial {role:?} endpoint occupied reserved descriptor {descriptor}"
            ),
            Self::TargetDescriptorCollision => write!(
                formatter,
                "exact primary-serial target descriptor {EXACT_PRIMARY_SERIAL_CHILD_FD_V1} is occupied"
            ),
            Self::TargetDescriptorAllocationDrift { actual } => write!(
                formatter,
                "exact primary-serial target allocation drifted: expected={} actual={actual}",
                EXACT_PRIMARY_SERIAL_CHILD_FD_V1
            ),
            Self::EndpointDescriptorNotCloseOnExec { role } => write!(
                formatter,
                "exact primary-serial {role:?} endpoint is not CLOEXEC"
            ),
            Self::EndpointIdentityAlias => {
                formatter.write_str("exact primary-serial child and host endpoint identities alias")
            }
            Self::EndpointIdentityDrift { role } => write!(
                formatter,
                "exact primary-serial {role:?} endpoint identity drifted"
            ),
            Self::ManagedArgumentCollision { index } => write!(
                formatter,
                "exact primary-serial managed QEMU argument collision at index {index}"
            ),
            Self::ExactArgumentsAlreadyAppended => {
                formatter.write_str("exact primary-serial QEMU arguments were already appended")
            }
            Self::ExactArgumentsMissingFromCommand => {
                formatter.write_str("exact primary-serial QEMU arguments are missing from Command")
            }
            Self::ExactArgumentsDuplicatedInCommand => {
                formatter.write_str("exact primary-serial QEMU arguments are duplicated in Command")
            }
            Self::BindBeforeArgumentsAppended => {
                formatter.write_str("exact primary-serial binding requires appended QEMU arguments")
            }
            Self::AlreadyBound => {
                formatter.write_str("exact primary-serial plan was already bound")
            }
            Self::InvalidInternalState => {
                formatter.write_str("exact primary-serial plan state is invalid")
            }
            Self::NonUtf8CommandArgument { index } => write!(
                formatter,
                "exact primary-serial Command argument at index {index} is not UTF-8"
            ),
            Self::WritePayloadTooLarge { actual, maximum } => write!(
                formatter,
                "exact primary-serial write is too large: actual={actual} maximum={maximum}"
            ),
            Self::WriteTimeoutOutOfRange => formatter.write_str(
                "exact primary-serial write timeout must be positive and at most five seconds",
            ),
            Self::WriteLockTimedOut => {
                formatter.write_str("exact primary-serial write serialization timed out")
            }
            Self::WriteLockPoisoned => {
                formatter.write_str("exact primary-serial write serialization was poisoned")
            }
            Self::RuntimeAlreadyStarted => {
                formatter.write_str("exact primary-serial runtime was already started")
            }
            Self::RuntimeStartIdentityInvalid => formatter
                .write_str("exact primary-serial runtime process-start identity is invalid"),
            Self::RuntimeWaitTimedOut => {
                formatter.write_str("exact primary-serial runtime start wait timed out")
            }
            Self::RuntimeStopped => {
                formatter.write_str("exact primary-serial runtime was stopped before start")
            }
            Self::Io(error) => write!(formatter, "exact primary-serial I/O failed: {error}"),
        }
    }
}

impl std::error::Error for ExactPrimarySerialChardevErrorV1 {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ExactPrimarySerialChardevErrorV1 {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ExactSerialEndpointObjectIdentityV1 {
    device: i128,
    inode: u128,
    socket_type: u64,
}

/// A one-shot primary-serial plan. It is intentionally neither `Clone` nor
/// `Copy`: appending its argv and binding its endpoint are consuming state
/// transitions even though the object remains available to reject reuse.
pub(super) struct ExactPrimarySerialChardevPlanV1 {
    arguments_appended: bool,
    bound: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    child_endpoint: Option<UnixStream>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    host_peer: Option<UnixStream>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    child_identity: ExactSerialEndpointObjectIdentityV1,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    host_peer_identity: ExactSerialEndpointObjectIdentityV1,
}

/// Parent-owned exact peer. The peer remains CLOEXEC, identity checked, and
/// serialized for all writes. No auth or framing meaning is attached here.
pub(super) struct ExactPrimarySerialHostSessionV1 {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    host_peer: Mutex<UnixStream>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    host_peer_identity: ExactSerialEndpointObjectIdentityV1,
    endpoint_binding_digest: [u8; 32],
}

struct ExactPrimarySerialRuntimeStateV1 {
    started: Option<ExactPrimarySerialStartedV1>,
    stopped: bool,
}

/// Shared rendezvous between the QEMU runner and the threads that watch the
/// run. It retains the exact parent-side serial session, the optional consumed
/// Kernel/RAM load projection and digests.
pub(crate) struct ExactPrimarySerialRuntimeV1 {
    state: Mutex<ExactPrimarySerialRuntimeStateV1>,
    changed: Condvar,
    live: Arc<AtomicBool>,
}

/// Ensures every runner exit (including spawn/verification failures) wakes
/// waiters and permanently closes this one-shot runtime.
pub(super) struct ExactPrimarySerialRuntimeRunGuardV1 {
    runtime: Arc<ExactPrimarySerialRuntimeV1>,
}

#[derive(Clone)]
pub(crate) struct ExactPrimarySerialStartedV1 {
    session: Arc<ExactPrimarySerialHostSessionV1>,
    live: Arc<AtomicBool>,
    execution_epoch: Instant,
    pub(crate) process_id: u32,
    pub(crate) process_start_identity_digest: [u8; 32],
    pub(crate) endpoint_binding_digest: [u8; 32],
    pub(crate) mapped_executable_identity_verified: bool,
    #[cfg(unix)]
    initial_export_authority: Option<Arc<super::InitialExportAuthorityLoadedV1>>,
}

impl fmt::Debug for ExactPrimarySerialRuntimeV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let started = self
            .state
            .lock()
            .map(|state| state.started.is_some())
            .unwrap_or(false);
        formatter
            .debug_struct("ExactPrimarySerialRuntimeV1")
            .field("started", &started)
            .finish_non_exhaustive()
    }
}

impl ExactPrimarySerialRuntimeV1 {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ExactPrimarySerialRuntimeStateV1 {
                started: None,
                stopped: false,
            }),
            changed: Condvar::new(),
            live: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(super) fn install_started(
        &self,
        session: ExactPrimarySerialHostSessionV1,
        process_id: u32,
        process_start_identity: &str,
        mapped_executable_identity_verified: bool,
        #[cfg(unix)] initial_export_authority: Option<super::InitialExportAuthorityLoadedV1>,
    ) -> Result<Instant, ExactPrimarySerialChardevErrorV1> {
        if process_id == 0
            || process_start_identity.is_empty()
            || !mapped_executable_identity_verified
        {
            return Err(ExactPrimarySerialChardevErrorV1::RuntimeStartIdentityInvalid);
        }
        #[cfg(unix)]
        if initial_export_authority
            .as_ref()
            .is_some_and(|authority| !authority.matches_process(process_id, process_start_identity))
        {
            return Err(ExactPrimarySerialChardevErrorV1::RuntimeStartIdentityInvalid);
        }
        let process_start_identity_digest = Sha256::new()
            .chain_update(b"kagiroi.qemu.process_start_identity.v1\0")
            .chain_update((process_start_identity.len() as u64).to_le_bytes())
            .chain_update(process_start_identity.as_bytes())
            .finalize()
            .into();
        let endpoint_binding_digest = session.endpoint_binding_digest();
        let mut state = self
            .state
            .lock()
            .map_err(|_| ExactPrimarySerialChardevErrorV1::WriteLockPoisoned)?;
        if state.started.is_some() {
            return Err(ExactPrimarySerialChardevErrorV1::RuntimeAlreadyStarted);
        }
        if state.stopped {
            return Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped);
        }
        let execution_epoch = Instant::now();
        self.live.store(true, Ordering::SeqCst);
        state.started = Some(ExactPrimarySerialStartedV1 {
            session: Arc::new(session),
            live: Arc::clone(&self.live),
            execution_epoch,
            process_id,
            process_start_identity_digest,
            endpoint_binding_digest,
            mapped_executable_identity_verified,
            #[cfg(unix)]
            initial_export_authority: initial_export_authority.map(Arc::new),
        });
        self.changed.notify_all();
        Ok(execution_epoch)
    }

    pub(crate) fn mark_stopped(&self) {
        self.live.store(false, Ordering::SeqCst);
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        state.stopped = true;
        let session = state
            .started
            .as_ref()
            .map(|started| Arc::clone(&started.session));
        self.changed.notify_all();
        drop(state);
        if let Some(session) = session {
            session.synchronize_stopped();
        }
    }

    pub(crate) fn wait_started(
        &self,
        deadline: Instant,
        stop: &AtomicBool,
    ) -> Result<ExactPrimarySerialStartedV1, ExactPrimarySerialChardevErrorV1> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ExactPrimarySerialChardevErrorV1::WriteLockPoisoned)?;
        loop {
            if state.stopped || stop.load(Ordering::SeqCst) {
                return Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped);
            }
            if let Some(started) = state.started.as_ref() {
                return Ok(started.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(ExactPrimarySerialChardevErrorV1::RuntimeWaitTimedOut);
            }
            let remaining = deadline.saturating_duration_since(now);
            let slice = remaining.min(Duration::from_millis(50));
            let (next, _) = self
                .changed
                .wait_timeout(state, slice)
                .map_err(|_| ExactPrimarySerialChardevErrorV1::WriteLockPoisoned)?;
            state = next;
        }
    }
}

impl ExactPrimarySerialRuntimeRunGuardV1 {
    pub(super) fn new(runtime: Arc<ExactPrimarySerialRuntimeV1>) -> Self {
        Self { runtime }
    }
}

impl Drop for ExactPrimarySerialRuntimeRunGuardV1 {
    fn drop(&mut self) {
        self.runtime.mark_stopped();
    }
}

impl ExactPrimarySerialStartedV1 {
    #[cfg(unix)]
    pub(crate) fn initial_export_authority(
        &self,
    ) -> Option<&super::InitialExportAuthorityLoadedV1> {
        self.initial_export_authority.as_deref()
    }

    #[cfg(unix)]
    pub(crate) fn initial_export_observation_is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }
    pub(crate) fn execution_epoch(&self) -> Instant {
        self.execution_epoch
    }

    pub(crate) fn write_serial_bounded(
        &self,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<(), ExactPrimarySerialChardevErrorV1> {
        if !self.live.load(Ordering::SeqCst) {
            return Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped);
        }
        self.session
            .write_serial_bounded_while_live(payload, timeout, &self.live)
    }
}

impl ExactPrimarySerialChardevPlanV1 {
    pub(super) fn new() -> Result<Self, ExactPrimarySerialChardevErrorV1> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let (child_endpoint, host_peer) = UnixStream::pair()?;
            set_close_on_exec(child_endpoint.as_raw_fd())?;
            set_close_on_exec(host_peer.as_raw_fd())?;
            let child_endpoint =
                relocate_new_endpoint_v1(child_endpoint, ExactSerialEndpointRoleV1::Child)?;
            let host_peer =
                relocate_new_endpoint_v1(host_peer, ExactSerialEndpointRoleV1::HostPeer)?;
            validate_endpoint_descriptor_v1(
                child_endpoint.as_raw_fd(),
                ExactSerialEndpointRoleV1::Child,
            )?;
            validate_endpoint_descriptor_v1(
                host_peer.as_raw_fd(),
                ExactSerialEndpointRoleV1::HostPeer,
            )?;
            if host_peer.as_raw_fd() == EXACT_PRIMARY_SERIAL_CHILD_FD_V1
                || (child_endpoint.as_raw_fd() != EXACT_PRIMARY_SERIAL_CHILD_FD_V1
                    && descriptor_is_open(EXACT_PRIMARY_SERIAL_CHILD_FD_V1)?)
            {
                return Err(ExactPrimarySerialChardevErrorV1::TargetDescriptorCollision);
            }
            let child_identity = endpoint_object_identity_v1(child_endpoint.as_raw_fd())?;
            let host_peer_identity = endpoint_object_identity_v1(host_peer.as_raw_fd())?;
            if child_identity == host_peer_identity {
                return Err(ExactPrimarySerialChardevErrorV1::EndpointIdentityAlias);
            }
            Ok(Self {
                arguments_appended: false,
                bound: false,
                child_endpoint: Some(child_endpoint),
                host_peer: Some(host_peer),
                child_identity,
                host_peer_identity,
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            Err(ExactPrimarySerialChardevErrorV1::UnsupportedHost)
        }
    }

    pub(super) fn append_qemu_args(
        &mut self,
        qemu_args: &mut Vec<String>,
    ) -> Result<(), ExactPrimarySerialChardevErrorV1> {
        if self.bound {
            return Err(ExactPrimarySerialChardevErrorV1::AlreadyBound);
        }
        if self.arguments_appended {
            return Err(ExactPrimarySerialChardevErrorV1::ExactArgumentsAlreadyAppended);
        }
        validate_no_managed_argument_collision_v1(qemu_args)?;
        qemu_args.extend(
            EXACT_PRIMARY_SERIAL_QEMU_ARGS_V1
                .iter()
                .map(|argument| (*argument).to_string()),
        );
        self.arguments_appended = true;
        Ok(())
    }

    pub(super) fn bind_to_command(
        &mut self,
        command: &mut Command,
    ) -> Result<ExactPrimarySerialHostSessionV1, ExactPrimarySerialChardevErrorV1> {
        if self.bound {
            return Err(ExactPrimarySerialChardevErrorV1::AlreadyBound);
        }
        if !self.arguments_appended {
            return Err(ExactPrimarySerialChardevErrorV1::BindBeforeArgumentsAppended);
        }
        validate_exact_command_arguments_v1(command)?;

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let child_endpoint = self
                .child_endpoint
                .as_ref()
                .ok_or(ExactPrimarySerialChardevErrorV1::InvalidInternalState)?;
            let host_peer = self
                .host_peer
                .as_ref()
                .ok_or(ExactPrimarySerialChardevErrorV1::InvalidInternalState)?;
            validate_endpoint_descriptor_v1(
                child_endpoint.as_raw_fd(),
                ExactSerialEndpointRoleV1::Child,
            )?;
            validate_endpoint_descriptor_v1(
                host_peer.as_raw_fd(),
                ExactSerialEndpointRoleV1::HostPeer,
            )?;
            verify_close_on_exec_v1(child_endpoint.as_raw_fd(), ExactSerialEndpointRoleV1::Child)?;
            verify_close_on_exec_v1(host_peer.as_raw_fd(), ExactSerialEndpointRoleV1::HostPeer)?;
            verify_endpoint_identity_v1(
                child_endpoint.as_raw_fd(),
                self.child_identity,
                ExactSerialEndpointRoleV1::Child,
            )?;
            verify_endpoint_identity_v1(
                host_peer.as_raw_fd(),
                self.host_peer_identity,
                ExactSerialEndpointRoleV1::HostPeer,
            )?;

            let child_endpoint = self
                .child_endpoint
                .take()
                .ok_or(ExactPrimarySerialChardevErrorV1::InvalidInternalState)?;
            let child_source_fd = child_endpoint.as_raw_fd();
            let reserved_target = if child_source_fd == EXACT_PRIMARY_SERIAL_CHILD_FD_V1 {
                unsafe { OwnedFd::from_raw_fd(child_endpoint.into_raw_fd()) }
            } else {
                let duplicated = unsafe {
                    libc::fcntl(
                        child_source_fd,
                        libc::F_DUPFD_CLOEXEC,
                        EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
                    )
                };
                if duplicated < 0 {
                    self.child_endpoint = Some(child_endpoint);
                    return Err(io::Error::last_os_error().into());
                }
                let reserved = unsafe { OwnedFd::from_raw_fd(duplicated) };
                if duplicated != EXACT_PRIMARY_SERIAL_CHILD_FD_V1 {
                    self.child_endpoint = Some(child_endpoint);
                    return Err(
                        ExactPrimarySerialChardevErrorV1::TargetDescriptorAllocationDrift {
                            actual: duplicated,
                        },
                    );
                }
                drop(child_endpoint);
                reserved
            };
            verify_close_on_exec_v1(
                reserved_target.as_raw_fd(),
                ExactSerialEndpointRoleV1::Child,
            )?;
            verify_endpoint_identity_v1(
                reserved_target.as_raw_fd(),
                self.child_identity,
                ExactSerialEndpointRoleV1::Child,
            )?;

            let host_peer = self
                .host_peer
                .take()
                .ok_or(ExactPrimarySerialChardevErrorV1::InvalidInternalState)?;
            let host_peer_fd = host_peer.as_raw_fd();
            let child_identity = self.child_identity;
            let host_peer_identity = self.host_peer_identity;
            let endpoint_binding_digest =
                endpoint_binding_digest_v1(child_identity, host_peer_identity);
            unsafe {
                command.pre_exec(move || {
                    if reserved_target.as_raw_fd() != EXACT_PRIMARY_SERIAL_CHILD_FD_V1 {
                        return Err(io::Error::from_raw_os_error(libc::EBADF));
                    }
                    verify_endpoint_identity_for_pre_exec_v1(
                        EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
                        child_identity,
                    )?;
                    verify_endpoint_identity_for_pre_exec_v1(host_peer_fd, host_peer_identity)?;

                    let child_flags = libc::fcntl(EXACT_PRIMARY_SERIAL_CHILD_FD_V1, libc::F_GETFD);
                    if child_flags < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if child_flags & libc::FD_CLOEXEC == 0 {
                        return Err(io::Error::from_raw_os_error(libc::EPERM));
                    }
                    let host_flags = libc::fcntl(host_peer_fd, libc::F_GETFD);
                    if host_flags < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if host_flags & libc::FD_CLOEXEC == 0 {
                        return Err(io::Error::from_raw_os_error(libc::EPERM));
                    }
                    if libc::fcntl(
                        EXACT_PRIMARY_SERIAL_CHILD_FD_V1,
                        libc::F_SETFD,
                        child_flags & !libc::FD_CLOEXEC,
                    ) < 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            self.bound = true;
            return Ok(ExactPrimarySerialHostSessionV1 {
                host_peer: Mutex::new(host_peer),
                host_peer_identity,
                endpoint_binding_digest,
            });
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = command;
            Err(ExactPrimarySerialChardevErrorV1::UnsupportedHost)
        }
    }
}

impl ExactPrimarySerialHostSessionV1 {
    pub(super) const fn endpoint_binding_digest(&self) -> [u8; 32] {
        self.endpoint_binding_digest
    }

    /// Writes exactly `payload.len()` bytes, never a prefix-only success. Calls
    /// are serialized and the complete lock-plus-write operation is bounded by
    /// `timeout`. The module adds no framing or trailing bytes.
    pub(super) fn write_serial_bounded(
        &self,
        payload: &[u8],
        timeout: Duration,
    ) -> Result<(), ExactPrimarySerialChardevErrorV1> {
        self.write_serial_bounded_inner(payload, timeout, None)
    }

    fn write_serial_bounded_while_live(
        &self,
        payload: &[u8],
        timeout: Duration,
        live: &AtomicBool,
    ) -> Result<(), ExactPrimarySerialChardevErrorV1> {
        self.write_serial_bounded_inner(payload, timeout, Some(live))
    }

    fn write_serial_bounded_inner(
        &self,
        payload: &[u8],
        timeout: Duration,
        live: Option<&AtomicBool>,
    ) -> Result<(), ExactPrimarySerialChardevErrorV1> {
        if payload.len() > MAX_SERIAL_WRITE_BYTES_V1 {
            return Err(ExactPrimarySerialChardevErrorV1::WritePayloadTooLarge {
                actual: payload.len(),
                maximum: MAX_SERIAL_WRITE_BYTES_V1,
            });
        }
        if timeout.is_zero() || timeout > MAX_SERIAL_WRITE_TIMEOUT_V1 {
            return Err(ExactPrimarySerialChardevErrorV1::WriteTimeoutOutOfRange);
        }
        if payload.is_empty() {
            return Ok(());
        }

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let deadline = Instant::now()
                .checked_add(timeout)
                .ok_or(ExactPrimarySerialChardevErrorV1::WriteTimeoutOutOfRange)?;
            let mut host_peer = lock_host_peer_until_v1(&self.host_peer, deadline)?;
            if live.is_some_and(|live| !live.load(Ordering::SeqCst)) {
                return Err(ExactPrimarySerialChardevErrorV1::RuntimeStopped);
            }
            verify_close_on_exec_v1(host_peer.as_raw_fd(), ExactSerialEndpointRoleV1::HostPeer)?;
            verify_endpoint_identity_v1(
                host_peer.as_raw_fd(),
                self.host_peer_identity,
                ExactSerialEndpointRoleV1::HostPeer,
            )?;
            let previous_timeout = host_peer.write_timeout()?;
            let write_result =
                write_all_until_v1(&mut *host_peer, payload, deadline, |stream, left| {
                    stream.set_write_timeout(Some(left))
                });
            let restore_result = host_peer.set_write_timeout(previous_timeout);
            match (write_result, restore_result) {
                (Err(error), _) => Err(error.into()),
                (Ok(()), Err(error)) => Err(error.into()),
                (Ok(()), Ok(())) => Ok(()),
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (payload, timeout);
            let _ = live;
            Err(ExactPrimarySerialChardevErrorV1::UnsupportedHost)
        }
    }

    fn synchronize_stopped(&self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let _guard = match self.host_peer.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }

    /// Produces a CLOEXEC reader for the same exact parent endpoint. This is
    /// intended for the ordinary serial capture loop; it does not create a
    /// second transport identity.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn try_clone_reader(&self) -> Result<UnixStream, ExactPrimarySerialChardevErrorV1> {
        let host_peer = self
            .host_peer
            .lock()
            .map_err(|_| ExactPrimarySerialChardevErrorV1::WriteLockPoisoned)?;
        verify_close_on_exec_v1(host_peer.as_raw_fd(), ExactSerialEndpointRoleV1::HostPeer)?;
        verify_endpoint_identity_v1(
            host_peer.as_raw_fd(),
            self.host_peer_identity,
            ExactSerialEndpointRoleV1::HostPeer,
        )?;
        let reader = host_peer.try_clone()?;
        set_close_on_exec(reader.as_raw_fd())?;
        verify_endpoint_identity_v1(
            reader.as_raw_fd(),
            self.host_peer_identity,
            ExactSerialEndpointRoleV1::HostPeer,
        )?;
        Ok(reader)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub(super) fn try_clone_reader(&self) -> Result<(), ExactPrimarySerialChardevErrorV1> {
        Err(ExactPrimarySerialChardevErrorV1::UnsupportedHost)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn endpoint_binding_digest_v1(
    child: ExactSerialEndpointObjectIdentityV1,
    host_peer: ExactSerialEndpointObjectIdentityV1,
) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"kagiroi.exact_primary_serial.endpoint_binding.v1\0");
    for identity in [child, host_peer] {
        digest.update(identity.device.to_le_bytes());
        digest.update(identity.inode.to_le_bytes());
        digest.update(identity.socket_type.to_le_bytes());
    }
    digest.finalize().into()
}

fn validate_no_managed_argument_collision_v1(
    arguments: &[String],
) -> Result<(), ExactPrimarySerialChardevErrorV1> {
    for (index, argument) in arguments.iter().enumerate() {
        if is_managed_argument_collision_v1(argument) {
            return Err(ExactPrimarySerialChardevErrorV1::ManagedArgumentCollision { index });
        }
    }
    Ok(())
}

fn validate_exact_command_arguments_v1(
    command: &Command,
) -> Result<(), ExactPrimarySerialChardevErrorV1> {
    let mut arguments = Vec::new();
    for (index, argument) in command.get_args().enumerate() {
        let argument = argument
            .to_str()
            .ok_or(ExactPrimarySerialChardevErrorV1::NonUtf8CommandArgument { index })?;
        arguments.push(argument);
    }
    let exact_starts = arguments
        .windows(EXACT_PRIMARY_SERIAL_QEMU_ARGS_V1.len())
        .enumerate()
        .filter_map(|(index, window)| {
            (window == EXACT_PRIMARY_SERIAL_QEMU_ARGS_V1.as_slice()).then_some(index)
        })
        .collect::<Vec<_>>();
    let exact_start = match exact_starts.as_slice() {
        [] => return Err(ExactPrimarySerialChardevErrorV1::ExactArgumentsMissingFromCommand),
        [exact_start] => *exact_start,
        _ => {
            return Err(ExactPrimarySerialChardevErrorV1::ExactArgumentsDuplicatedInCommand);
        }
    };
    for (index, argument) in arguments.iter().enumerate() {
        if (exact_start..exact_start + EXACT_PRIMARY_SERIAL_QEMU_ARGS_V1.len()).contains(&index) {
            continue;
        }
        if is_managed_argument_collision_v1(argument) {
            return Err(ExactPrimarySerialChardevErrorV1::ManagedArgumentCollision { index });
        }
    }
    Ok(())
}

fn is_managed_argument_collision_v1(argument: &str) -> bool {
    argument == "-serial"
        || argument == "--serial"
        || argument.starts_with("-serial=")
        || argument.starts_with("--serial=")
        || argument == EXACT_PRIMARY_SERIAL_CHARDEV_ID_V1
        || argument.contains("id=kagiroi-serial-ring")
        || argument.contains("chardev:kagiroi-serial-ring")
        || argument
            .split(',')
            .any(|field| field == "fd=196" || field.ends_with("=fd=196"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn validate_endpoint_descriptor_v1(
    descriptor: RawFd,
    role: ExactSerialEndpointRoleV1,
) -> Result<(), ExactPrimarySerialChardevErrorV1> {
    if role == ExactSerialEndpointRoleV1::HostPeer && descriptor == EXACT_PRIMARY_SERIAL_CHILD_FD_V1
    {
        return Err(ExactPrimarySerialChardevErrorV1::TargetDescriptorCollision);
    }
    if matches!(
        descriptor,
        BUILD_BROKER_RESERVED_FD_V1
            | RAM_BACKEND_RESERVED_FD_V1
            | EXACT_LOAD_QMP_RESERVED_FD_V1
            | QEMU_EXECUTABLE_RESERVED_FD_V1
            | QEMU_KERNEL_RESERVED_FD_V1
            | RETIRED_AUTH_RESERVED_FD_V1
    ) {
        return Err(
            ExactPrimarySerialChardevErrorV1::ReservedEndpointDescriptor { role, descriptor },
        );
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn relocate_new_endpoint_v1(
    endpoint: UnixStream,
    role: ExactSerialEndpointRoleV1,
) -> Result<UnixStream, ExactPrimarySerialChardevErrorV1> {
    let source_identity = endpoint_object_identity_v1(endpoint.as_raw_fd())?;
    let duplicated = unsafe {
        libc::fcntl(
            endpoint.as_raw_fd(),
            libc::F_DUPFD_CLOEXEC,
            FIRST_PRIVATE_ENDPOINT_FD_V1,
        )
    };
    if duplicated < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let relocated = unsafe { UnixStream::from_raw_fd(duplicated) };
    validate_endpoint_descriptor_v1(relocated.as_raw_fd(), role)?;
    verify_close_on_exec_v1(relocated.as_raw_fd(), role)?;
    verify_endpoint_identity_v1(relocated.as_raw_fd(), source_identity, role)?;
    drop(endpoint);
    Ok(relocated)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn descriptor_is_open(descriptor: RawFd) -> io::Result<bool> {
    if unsafe { libc::fcntl(descriptor, libc::F_GETFD) } >= 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EBADF) {
        Ok(false)
    } else {
        Err(error)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn set_close_on_exec(descriptor: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(descriptor, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verify_close_on_exec_v1(
    descriptor: RawFd,
    role: ExactSerialEndpointRoleV1,
) -> Result<(), ExactPrimarySerialChardevErrorV1> {
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error().into());
    }
    if flags & libc::FD_CLOEXEC == 0 {
        return Err(ExactPrimarySerialChardevErrorV1::EndpointDescriptorNotCloseOnExec { role });
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn endpoint_object_identity_v1(
    descriptor: RawFd,
) -> io::Result<ExactSerialEndpointObjectIdentityV1> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(descriptor, stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    // Permissions on Darwin sockets can change when a peer closes. File type,
    // device, and inode identify the kernel socket object across that change.
    let socket_type = (stat.st_mode as u64) & (libc::S_IFMT as u64);
    if socket_type != libc::S_IFSOCK as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "exact primary-serial descriptor is not a socket",
        ));
    }
    Ok(ExactSerialEndpointObjectIdentityV1 {
        device: stat.st_dev as i128,
        inode: stat.st_ino as u128,
        socket_type,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verify_endpoint_identity_v1(
    descriptor: RawFd,
    expected: ExactSerialEndpointObjectIdentityV1,
    role: ExactSerialEndpointRoleV1,
) -> Result<(), ExactPrimarySerialChardevErrorV1> {
    if endpoint_object_identity_v1(descriptor)? != expected {
        return Err(ExactPrimarySerialChardevErrorV1::EndpointIdentityDrift { role });
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verify_endpoint_identity_for_pre_exec_v1(
    descriptor: RawFd,
    expected: ExactSerialEndpointObjectIdentityV1,
) -> io::Result<()> {
    if endpoint_object_identity_v1(descriptor)? != expected {
        return Err(io::Error::from_raw_os_error(libc::ESTALE));
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn lock_host_peer_until_v1<'a>(
    peer: &'a Mutex<UnixStream>,
    deadline: Instant,
) -> Result<MutexGuard<'a, UnixStream>, ExactPrimarySerialChardevErrorV1> {
    loop {
        match peer.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(_)) => {
                return Err(ExactPrimarySerialChardevErrorV1::WriteLockPoisoned);
            }
            Err(TryLockError::WouldBlock) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(ExactPrimarySerialChardevErrorV1::WriteLockTimedOut);
                }
                std::thread::sleep(
                    SERIAL_WRITE_LOCK_POLL_V1.min(deadline.saturating_duration_since(now)),
                );
            }
        }
    }
}

fn write_all_until_v1<W, F>(
    writer: &mut W,
    payload: &[u8],
    deadline: Instant,
    mut configure_write: F,
) -> io::Result<()>
where
    W: io::Write,
    F: FnMut(&mut W, Duration) -> io::Result<()>,
{
    let mut written = 0usize;
    while written < payload.len() {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "exact primary-serial write timed out after {written}/{} bytes",
                    payload.len()
                ),
            ));
        }
        configure_write(writer, deadline.saturating_duration_since(now))?;
        match writer.write(&payload[written..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    format!(
                        "exact primary-serial write stopped after {written}/{} bytes",
                        payload.len()
                    ),
                ));
            }
            Ok(count) => written += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "exact primary-serial write timed out after {written}/{} bytes",
                            payload.len()
                        ),
                    ));
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(super) static EXACT_SERIAL_TEST_LOCK_V1: Mutex<()> = Mutex::new(());
