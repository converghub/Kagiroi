//! The private descriptors of a QEMU that lives no longer than this process:
//! its QMP connection and, with `run --desktop --workbench`, the input side of
//! the serial console.
//!
//! Both are inherited by the QEMU this process starts and have no name: no
//! port and no path another local process could open. QMP can type into the
//! guest, and it can start programs on this computer, so it must not listen on
//! 127.0.0.1. A QEMU that outlives its starter: `crate::qemu::private_qmp`.

use anyhow::{Context, Result};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Command;

const QMP_CHARDEV: &str = "kagiroi-qmp";
const SERIAL_CHARDEV: &str = "kagiroi-desktop-serial";

pub(super) struct PrivateChannels {
    qmp_child: UnixStream,
    qmp_host: UnixStream,
    serial_input: Option<OwnedFd>,
}

impl PrivateChannels {
    /// The connected pair for QMP. Both ends are close-on-exec until
    /// `bind_to_command` lets QEMU, and only QEMU, inherit its end.
    pub(super) fn new() -> Result<Self> {
        let (qmp_child, qmp_host) = UnixStream::pair().context("QMP_SOCKETPAIR_FAILED")?;
        Ok(Self {
            qmp_child,
            qmp_host,
            serial_input: None,
        })
    }

    pub(super) fn qmp_args(&self) -> [String; 4] {
        [
            "-chardev".to_owned(),
            format!(
                "socket,id={QMP_CHARDEV},fd={},server=off",
                self.qmp_child.as_raw_fd()
            ),
            "-mon".to_owned(),
            format!("chardev={QMP_CHARDEV},mode=control"),
        ]
    }

    /// The serial console as a file that also reads from a pipe. What the
    /// guest writes goes to `log` as with `-serial file:`; what is written
    /// into the returned end arrives at the guest's UART.
    pub(super) fn open_serial_input(&mut self, log: &Path) -> Result<([String; 4], File)> {
        let mut ends = [-1 as RawFd; 2];
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error()).context("DESKTOP_SERIAL_PIPE_FAILED");
        }
        let [read, write] = ends.map(|end| unsafe { OwnedFd::from_raw_fd(end) });
        for end in [&read, &write] {
            set_flag(
                end.as_raw_fd(),
                libc::F_GETFD,
                libc::F_SETFD,
                libc::FD_CLOEXEC,
            )
            .context("DESKTOP_SERIAL_PIPE_FLAGS_FAILED")?;
        }
        // The writer must never wait for the guest. Only this end: the other
        // one is QEMU's to configure.
        set_flag(
            write.as_raw_fd(),
            libc::F_GETFL,
            libc::F_SETFL,
            libc::O_NONBLOCK,
        )
        .context("DESKTOP_SERIAL_PIPE_FLAGS_FAILED")?;
        let args = [
            "-chardev".to_owned(),
            format!(
                "file,id={SERIAL_CHARDEV},path={},input-path=/dev/fd/{}",
                log.display().to_string().replace(',', ",,"),
                read.as_raw_fd()
            ),
            "-serial".to_owned(),
            format!("chardev:{SERIAL_CHARDEV}"),
        ];
        self.serial_input = Some(read);
        Ok((args, File::from(write)))
    }

    /// Lets the process `command` starts inherit its ends, and returns the
    /// host's end of QMP. The ends of the child are closed in this process
    /// when the command is dropped.
    pub(super) fn bind_to_command(self, command: &mut Command) -> UnixStream {
        let child_ends: Vec<OwnedFd> = [self.qmp_child.into()]
            .into_iter()
            .chain(self.serial_input)
            .collect();
        unsafe {
            command.pre_exec(move || {
                for end in &child_ends {
                    let flags = libc::fcntl(end.as_raw_fd(), libc::F_GETFD);
                    if flags < 0
                        || libc::fcntl(end.as_raw_fd(), libc::F_SETFD, flags & !libc::FD_CLOEXEC)
                            < 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        self.qmp_host
    }
}

fn set_flag(
    fd: RawFd,
    get: libc::c_int,
    set: libc::c_int,
    flag: libc::c_int,
) -> std::io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, get) };
    if flags < 0 || unsafe { libc::fcntl(fd, set, flags | flag) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::process::Stdio;

    /// A child that uses its ends the way QEMU does: the socket by its
    /// number, the pipe by opening `/dev/fd/N`. Not every `sh` can redirect to
    /// a descriptor above 9.
    fn child(channels: &PrivateChannels) -> Command {
        let mut command = Command::new("/bin/bash");
        let qmp = channels.qmp_child.as_raw_fd();
        let serial = channels.serial_input.as_ref().map(AsRawFd::as_raw_fd);
        let script = match serial {
            Some(serial) => format!("head -c 5 /dev/fd/{serial} >&{qmp}"),
            None => format!("printf hello >&{qmp}"),
        };
        command.arg("-c").arg(script).stdin(Stdio::null());
        command
    }

    #[test]
    fn qmp_has_no_address_and_reaches_only_the_started_process() {
        let channels = PrivateChannels::new().unwrap();
        let args = channels.qmp_args();
        assert!(
            args.iter()
                .all(|arg| !arg.contains("tcp") && !arg.contains("path=") && !arg.contains("127"))
        );
        assert!(args[1].ends_with("server=off"));
        let mut command = child(&channels);
        let mut host = channels.bind_to_command(&mut command);
        assert!(command.status().unwrap().success());
        drop(command);
        let mut text = String::new();
        host.read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
    }

    #[test]
    fn serial_input_arrives_through_the_inherited_pipe_and_never_blocks() {
        let mut channels = PrivateChannels::new().unwrap();
        let (args, mut lane) = channels
            .open_serial_input(Path::new("out/logs/a,b.log"))
            .unwrap();
        assert!(args[1].starts_with("file,id=kagiroi-desktop-serial,path=out/logs/a,,b.log,"));
        assert!(args[1].contains(",input-path=/dev/fd/"));
        assert_eq!(args[3], "chardev:kagiroi-desktop-serial");
        // A full pipe refuses instead of holding the writer.
        let mut accepted = 0;
        let full = loop {
            match lane.write(&[0x80; 4096]) {
                Ok(count) => accepted += count,
                Err(error) => break error,
            }
        };
        assert!(accepted > 0);
        assert_eq!(full.kind(), std::io::ErrorKind::WouldBlock);
        let mut command = child(&channels);
        let mut host = channels.bind_to_command(&mut command);
        assert!(command.status().unwrap().success());
        drop(command);
        let mut bytes = Vec::new();
        host.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, [0x80; 5]);
    }
}
