//! Private one-shot QMP custody for the strict direct-QEMU load gate.

use anyhow::{Context, Result, bail};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::process::Command;
use std::time::Duration;

use crate::qemu::qmp::QmpConnection;

pub(super) const EXACT_LOAD_QMP_CHILD_FD_V1: RawFd = 195;
const FIRST_PRIVATE_ENDPOINT_FD_V1: RawFd = 200;
const EXACT_LOAD_QMP_CHARDEV_ID_V1: &str = "kagiroi-load-qmp";
// One absolute startup budget covers both the greeting and capabilities ACK while QEMU
// initializes the 2 GiB RAM backend. The caller rechecks child/cancellation state every 250 ms.
const EXACT_LOAD_QMP_HANDSHAKE_TIMEOUT_V1: Duration = Duration::from_secs(120);
const EXACT_LOAD_QMP_ARGS_V1: [&str; 6] = [
    "-no-user-config",
    "-S",
    "-chardev",
    "socket,id=kagiroi-load-qmp,fd=195,server=off",
    "-mon",
    "chardev=kagiroi-load-qmp,mode=control",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EndpointIdentityV1 {
    device: i128,
    inode: u128,
    socket_type: u64,
}

pub(super) struct ExactLoadQmpPlanV1 {
    arguments_appended: bool,
    bound: bool,
    child_endpoint: Option<UnixStream>,
    host_peer: Option<UnixStream>,
    child_identity: EndpointIdentityV1,
    host_identity: EndpointIdentityV1,
}

pub(super) struct ExactLoadQmpHostV1 {
    host_peer: UnixStream,
    host_identity: EndpointIdentityV1,
}

impl ExactLoadQmpPlanV1 {
    pub(super) fn new() -> Result<Self> {
        if descriptor_is_open(EXACT_LOAD_QMP_CHILD_FD_V1)? {
            bail!("EXACT_LOAD_QMP_TARGET_FD_OCCUPIED");
        }
        let (child_endpoint, host_peer) = UnixStream::pair()?;
        set_close_on_exec(child_endpoint.as_raw_fd())?;
        set_close_on_exec(host_peer.as_raw_fd())?;
        let child_endpoint = relocate_endpoint(child_endpoint)?;
        let host_peer = relocate_endpoint(host_peer)?;
        let child_identity = endpoint_identity(child_endpoint.as_raw_fd())?;
        let host_identity = endpoint_identity(host_peer.as_raw_fd())?;
        if child_identity == host_identity {
            bail!("EXACT_LOAD_QMP_ENDPOINT_IDENTITY_ALIAS");
        }
        Ok(Self {
            arguments_appended: false,
            bound: false,
            child_endpoint: Some(child_endpoint),
            host_peer: Some(host_peer),
            child_identity,
            host_identity,
        })
    }

    pub(super) fn append_qemu_args(&mut self, arguments: &mut Vec<String>) -> Result<()> {
        if self.bound || self.arguments_appended {
            bail!("EXACT_LOAD_QMP_PLAN_REUSED");
        }
        for (index, argument) in arguments.iter().enumerate() {
            if managed_argument_collision(argument) {
                bail!("EXACT_LOAD_QMP_MANAGED_ARGUMENT_COLLISION: index={index}");
            }
        }
        arguments.extend(
            EXACT_LOAD_QMP_ARGS_V1
                .iter()
                .map(|argument| (*argument).to_string()),
        );
        self.arguments_appended = true;
        Ok(())
    }

    pub(super) fn bind_to_command(&mut self, command: &mut Command) -> Result<ExactLoadQmpHostV1> {
        if self.bound {
            bail!("EXACT_LOAD_QMP_PLAN_ALREADY_BOUND");
        }
        if !self.arguments_appended {
            bail!("EXACT_LOAD_QMP_ARGUMENTS_NOT_APPENDED");
        }
        validate_exact_command_arguments(command)?;
        if descriptor_is_open(EXACT_LOAD_QMP_CHILD_FD_V1)? {
            bail!("EXACT_LOAD_QMP_TARGET_FD_OCCUPIED");
        }
        let child_endpoint = self
            .child_endpoint
            .take()
            .context("EXACT_LOAD_QMP_CHILD_ENDPOINT_MISSING")?;
        let duplicated = unsafe {
            libc::fcntl(
                child_endpoint.as_raw_fd(),
                libc::F_DUPFD_CLOEXEC,
                EXACT_LOAD_QMP_CHILD_FD_V1,
            )
        };
        if duplicated < 0 {
            self.child_endpoint = Some(child_endpoint);
            return Err(io::Error::last_os_error()).context("EXACT_LOAD_QMP_FD_RESERVE_FAILED");
        }
        let reserved_target = unsafe { OwnedFd::from_raw_fd(duplicated) };
        if duplicated != EXACT_LOAD_QMP_CHILD_FD_V1 {
            self.child_endpoint = Some(child_endpoint);
            bail!(
                "EXACT_LOAD_QMP_TARGET_FD_ALLOCATION_DRIFT: expected={} actual={duplicated}",
                EXACT_LOAD_QMP_CHILD_FD_V1
            );
        }
        drop(child_endpoint);
        verify_endpoint_identity(EXACT_LOAD_QMP_CHILD_FD_V1, self.child_identity)?;
        verify_close_on_exec(EXACT_LOAD_QMP_CHILD_FD_V1)?;

        let host_peer = self
            .host_peer
            .take()
            .context("EXACT_LOAD_QMP_HOST_ENDPOINT_MISSING")?;
        verify_endpoint_identity(host_peer.as_raw_fd(), self.host_identity)?;
        verify_close_on_exec(host_peer.as_raw_fd())?;
        let host_peer_fd = host_peer.as_raw_fd();
        let child_identity = self.child_identity;
        let host_identity = self.host_identity;
        unsafe {
            command.pre_exec(move || {
                if reserved_target.as_raw_fd() != EXACT_LOAD_QMP_CHILD_FD_V1 {
                    return Err(io::Error::from_raw_os_error(libc::EBADF));
                }
                verify_endpoint_identity_for_pre_exec(EXACT_LOAD_QMP_CHILD_FD_V1, child_identity)?;
                verify_endpoint_identity_for_pre_exec(host_peer_fd, host_identity)?;
                let child_flags = libc::fcntl(EXACT_LOAD_QMP_CHILD_FD_V1, libc::F_GETFD);
                let host_flags = libc::fcntl(host_peer_fd, libc::F_GETFD);
                if child_flags < 0 || host_flags < 0 {
                    return Err(io::Error::last_os_error());
                }
                if child_flags & libc::FD_CLOEXEC == 0 || host_flags & libc::FD_CLOEXEC == 0 {
                    return Err(io::Error::from_raw_os_error(libc::ESTALE));
                }
                if libc::fcntl(
                    EXACT_LOAD_QMP_CHILD_FD_V1,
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
        Ok(ExactLoadQmpHostV1 {
            host_peer,
            host_identity: self.host_identity,
        })
    }
}

impl ExactLoadQmpHostV1 {
    pub(super) fn into_connection_with_tick<F>(self, tick: F) -> Result<QmpConnection>
    where
        F: FnMut() -> Result<()>,
    {
        verify_endpoint_identity(self.host_peer.as_raw_fd(), self.host_identity)?;
        verify_close_on_exec(self.host_peer.as_raw_fd())?;
        QmpConnection::from_connected_unix_with_timeout_and_tick(
            self.host_peer,
            EXACT_LOAD_QMP_HANDSHAKE_TIMEOUT_V1,
            tick,
        )
        .context("EXACT_LOAD_QMP_HANDSHAKE_FAILED")
    }
}

fn managed_argument_collision(argument: &str) -> bool {
    matches!(
        argument,
        "-S" | "-qmp" | "-qmp-pretty" | "-monitor" | "-mon" | "-readconfig" | "-incoming"
    ) || argument == "-no-user-config"
        || argument.contains(EXACT_LOAD_QMP_CHARDEV_ID_V1)
        || argument
            .split(',')
            .any(|field| field == "fd=195" || field.ends_with("=fd=195"))
}

fn validate_exact_command_arguments(command: &Command) -> Result<()> {
    let arguments = command
        .get_args()
        .enumerate()
        .map(|(index, argument)| {
            argument
                .to_str()
                .map(str::to_string)
                .with_context(|| format!("EXACT_LOAD_QMP_NON_UTF8_ARGUMENT: index={index}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let exact = EXACT_LOAD_QMP_ARGS_V1
        .iter()
        .map(|argument| (*argument).to_string())
        .collect::<Vec<_>>();
    let starts = arguments
        .windows(exact.len())
        .enumerate()
        .filter_map(|(index, window)| (window == exact.as_slice()).then_some(index))
        .collect::<Vec<_>>();
    let exact_start = match starts.as_slice() {
        [start] => *start,
        [] => bail!("EXACT_LOAD_QMP_ARGUMENTS_MISSING"),
        _ => bail!("EXACT_LOAD_QMP_ARGUMENTS_DUPLICATED"),
    };
    for (index, argument) in arguments.iter().enumerate() {
        if (exact_start..exact_start + exact.len()).contains(&index) {
            continue;
        }
        if managed_argument_collision(argument) {
            bail!("EXACT_LOAD_QMP_MANAGED_ARGUMENT_COLLISION: index={index}");
        }
    }
    Ok(())
}

fn relocate_endpoint(endpoint: UnixStream) -> Result<UnixStream> {
    let identity = endpoint_identity(endpoint.as_raw_fd())?;
    let duplicated = unsafe {
        libc::fcntl(
            endpoint.as_raw_fd(),
            libc::F_DUPFD_CLOEXEC,
            FIRST_PRIVATE_ENDPOINT_FD_V1,
        )
    };
    if duplicated < 0 {
        return Err(io::Error::last_os_error()).context("EXACT_LOAD_QMP_RELOCATION_FAILED");
    }
    let relocated = unsafe { UnixStream::from_raw_fd(duplicated) };
    drop(endpoint);
    verify_endpoint_identity(relocated.as_raw_fd(), identity)?;
    verify_close_on_exec(relocated.as_raw_fd())?;
    Ok(relocated)
}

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

fn verify_close_on_exec(descriptor: RawFd) -> Result<()> {
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error()).context("EXACT_LOAD_QMP_FD_FLAGS_FAILED");
    }
    if flags & libc::FD_CLOEXEC == 0 {
        bail!("EXACT_LOAD_QMP_FD_NOT_CLOEXEC");
    }
    Ok(())
}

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

fn endpoint_identity(descriptor: RawFd) -> io::Result<EndpointIdentityV1> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(descriptor, stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    let socket_type = (stat.st_mode as u64) & (libc::S_IFMT as u64);
    if socket_type != libc::S_IFSOCK as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "exact load QMP descriptor is not a socket",
        ));
    }
    Ok(EndpointIdentityV1 {
        device: stat.st_dev as i128,
        inode: stat.st_ino as u128,
        socket_type,
    })
}

fn verify_endpoint_identity(descriptor: RawFd, expected: EndpointIdentityV1) -> Result<()> {
    if endpoint_identity(descriptor)? != expected {
        bail!("EXACT_LOAD_QMP_ENDPOINT_IDENTITY_CHANGED");
    }
    Ok(())
}

fn verify_endpoint_identity_for_pre_exec(
    descriptor: RawFd,
    expected: EndpointIdentityV1,
) -> io::Result<()> {
    if endpoint_identity(descriptor)? != expected {
        return Err(io::Error::from_raw_os_error(libc::ESTALE));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_qmp_plan_rejects_alternate_monitor_and_reuse() {
        let _guard = super::super::STRICT_FD_TEST_LOCK
            .lock()
            .expect("strict fixed-FD test lock");
        let mut collision = ExactLoadQmpPlanV1::new().expect("exact QMP plan");
        let mut arguments = vec!["-qmp".to_string(), "stdio".to_string()];
        assert!(collision.append_qemu_args(&mut arguments).is_err());

        let mut exact = ExactLoadQmpPlanV1::new().expect("exact QMP plan");
        let mut arguments = vec!["-machine".to_string(), "virt".to_string()];
        exact
            .append_qemu_args(&mut arguments)
            .expect("append exact QMP arguments");
        assert!(exact.append_qemu_args(&mut arguments).is_err());
        assert_eq!(
            arguments
                .windows(EXACT_LOAD_QMP_ARGS_V1.len())
                .filter(|window| {
                    window
                        .iter()
                        .map(String::as_str)
                        .eq(EXACT_LOAD_QMP_ARGS_V1.iter().copied())
                })
                .count(),
            1
        );
    }

    #[test]
    fn exact_qmp_plan_binds_one_private_socket_and_releases_parent_target() {
        let _guard = super::super::STRICT_FD_TEST_LOCK
            .lock()
            .expect("strict fixed-FD test lock");
        let mut plan = ExactLoadQmpPlanV1::new().expect("exact QMP plan");
        let mut arguments = vec!["-machine".to_string(), "virt".to_string()];
        plan.append_qemu_args(&mut arguments)
            .expect("append exact QMP args");
        let mut command = Command::new("/usr/bin/true");
        command.args(&arguments);
        let host = plan
            .bind_to_command(&mut command)
            .expect("bind exact QMP pair");
        verify_endpoint_identity(EXACT_LOAD_QMP_CHILD_FD_V1, plan.child_identity)
            .expect("reserved child endpoint identity");
        verify_close_on_exec(EXACT_LOAD_QMP_CHILD_FD_V1).expect("parent target remains CLOEXEC");
        verify_endpoint_identity(host.host_peer.as_raw_fd(), host.host_identity)
            .expect("host peer identity");
        assert_ne!(
            endpoint_identity(EXACT_LOAD_QMP_CHILD_FD_V1).expect("child identity"),
            endpoint_identity(host.host_peer.as_raw_fd()).expect("host identity"),
        );
        drop(command);
        drop(host);
        assert!(!descriptor_is_open(EXACT_LOAD_QMP_CHILD_FD_V1).expect("target closed"));
    }

    #[test]
    fn exact_qmp_pre_exec_identity_fence_allows_unchanged_endpoints() {
        let _guard = super::super::STRICT_FD_TEST_LOCK
            .lock()
            .expect("strict fixed-FD test lock");
        let mut plan = ExactLoadQmpPlanV1::new().expect("exact QMP plan");
        let mut arguments = vec!["-machine".to_string(), "virt".to_string()];
        plan.append_qemu_args(&mut arguments)
            .expect("append exact QMP args");
        let mut command = Command::new("/usr/bin/true");
        command.args(&arguments);
        let host = plan
            .bind_to_command(&mut command)
            .expect("bind exact QMP pair");
        let status = command.status().expect("pass exact QMP pre-exec fence");
        assert!(status.success());
        drop(host);
    }
}
