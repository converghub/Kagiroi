//! The QMP address of a QEMU that outlives the process that started it.
//!
//! QMP can start programs on this computer (`migrate exec:`), so whoever
//! reaches it acts as the developer. A TCP port on 127.0.0.1 is reached by
//! every local user, and by web pages through the developer's browser. This
//! address is a Unix socket in a directory only its owner can enter.
//!
//! A QEMU that lives only as long as its owner needs no address at all: see
//! `run_parts/desktop_channels.rs`.
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const DIRECTORY_PREFIX: &str = "kagiroi-qmp-";
const SOCKET_NAME: &str = "qmp.sock";
/// `sun_path` holds 104 bytes on macOS and 108 on Linux, with the ending NUL.
const SOCKET_PATH_MAX: usize = 103;

#[derive(Debug)]
pub struct QmpEndpoint {
    socket: PathBuf,
    /// This process made the directory and has not handed it to a session.
    owned: bool,
}

impl QmpEndpoint {
    /// An endpoint somebody recorded or named. Dropping it leaves it in place.
    pub fn recorded(socket: PathBuf) -> Self {
        Self {
            socket,
            owned: false,
        }
    }

    /// Makes a new private directory for one QEMU. Dropping the endpoint
    /// removes it, until `hand_over`.
    ///
    /// Not under `out/`: macOS can mount another volume without owners, and
    /// there the directory's mode keeps nobody out.
    pub fn create() -> Result<Self> {
        let own = std::env::temp_dir();
        let base = if own.is_absolute() && socket_path_fits(&own) {
            own
        } else {
            PathBuf::from("/tmp")
        };
        Self::create_in(&base)
    }

    fn create_in(base: &Path) -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let directory = loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let directory = base.join(format!("{DIRECTORY_PREFIX}{}-{number}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => break directory,
                // Left behind by an earlier process with this number.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "QMP_SOCKET_DIRECTORY_CREATE_FAILED: {}",
                            directory.display()
                        )
                    });
                }
            }
        };
        let endpoint = Self {
            socket: directory.join(SOCKET_NAME),
            owned: true,
        };
        endpoint.require_private_directory()?;
        Ok(endpoint)
    }

    /// QEMU's `-qmp` value.
    pub fn arg(&self) -> String {
        format!(
            "unix:{},server=on,wait=off",
            self.describe().replace(',', ",,")
        )
    }

    pub fn describe(&self) -> String {
        self.socket.display().to_string()
    }

    pub fn transport(&self) -> &'static str {
        "unix"
    }

    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }

    /// The directory now belongs to the target session that records it.
    pub fn hand_over(&mut self) {
        self.owned = false;
    }

    /// Refuses a directory another user of this computer could enter or swap.
    pub(crate) fn require_private_directory(&self) -> Result<()> {
        ensure!(
            self.socket.is_absolute() && self.socket.as_os_str().len() <= SOCKET_PATH_MAX,
            "QMP_SOCKET_PATH_UNUSABLE: {}",
            self.socket.display()
        );
        let directory = self.directory()?;
        let found = fs::symlink_metadata(directory)
            .with_context(|| format!("QMP_SOCKET_DIRECTORY_MISSING: {}", directory.display()))?;
        ensure!(
            found.is_dir() && found.uid() == current_user() && found.mode() & 0o077 == 0,
            "QMP_SOCKET_DIRECTORY_NOT_PRIVATE: {} must be a directory of this user with mode 0700",
            directory.display()
        );
        Ok(())
    }

    /// The same for the socket. An `Err` here can mean QEMU has not made it yet.
    pub(crate) fn require_own_socket(&self) -> Result<()> {
        let found = fs::symlink_metadata(&self.socket)
            .with_context(|| format!("QMP_SOCKET_MISSING: {}", self.socket.display()))?;
        ensure!(
            found.file_type().is_socket() && found.uid() == current_user(),
            "QMP_SOCKET_NOT_OWNED: {}",
            self.socket.display()
        );
        Ok(())
    }

    /// Removes the socket and directory of a QEMU that is gone. An endpoint
    /// `create` did not make is somebody else's and stays.
    pub fn remove(&self) -> Result<()> {
        let directory = self.directory()?;
        let made_here = directory
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(DIRECTORY_PREFIX))
            && self.socket.file_name() == Some(SOCKET_NAME.as_ref());
        if !made_here {
            return Ok(());
        }
        if let Err(error) = fs::symlink_metadata(directory)
            && error.kind() == io::ErrorKind::NotFound
        {
            return Ok(());
        }
        self.require_private_directory()?;
        match fs::remove_file(&self.socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(error).with_context(|| self.describe());
            }
            _ => {}
        }
        fs::remove_dir(directory).with_context(|| directory.display().to_string())
    }

    fn directory(&self) -> Result<&Path> {
        match self.socket.parent() {
            Some(directory) if !directory.as_os_str().is_empty() => Ok(directory),
            _ => bail!("QMP_SOCKET_PATH_UNUSABLE: {}", self.socket.display()),
        }
    }
}

impl Drop for QmpEndpoint {
    fn drop(&mut self) {
        if self.owned
            && let Err(error) = self.remove()
        {
            println!("⚠️ QMP のソケットを片付けられませんでした: {error:#}");
        }
    }
}

fn current_user() -> u32 {
    unsafe { libc::geteuid() }
}

fn socket_path_fits(base: &Path) -> bool {
    // The longest name `create_in` makes: two 10-digit numbers.
    let name = DIRECTORY_PREFIX.len() + 10 + 1 + 10;
    base.as_os_str().len() + 1 + name + 1 + SOCKET_NAME.len() <= SOCKET_PATH_MAX
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::os::unix::net::UnixListener;

    fn checked(endpoint: &QmpEndpoint) -> Result<()> {
        endpoint.require_private_directory()?;
        endpoint.require_own_socket()
    }

    #[test]
    fn qmp_gets_a_private_socket_and_never_a_port() {
        let endpoint = QmpEndpoint::create().unwrap();
        let directory = endpoint.socket().parent().unwrap().to_path_buf();
        let mode = fs::symlink_metadata(&directory).unwrap().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(endpoint.describe().len() <= SOCKET_PATH_MAX);
        assert!(endpoint.arg().starts_with("unix:/"));
        assert!(!endpoint.arg().contains("tcp"));

        assert!(checked(&endpoint).is_err(), "no socket yet");
        let listener = UnixListener::bind(endpoint.socket()).unwrap();
        checked(&endpoint).unwrap();
        let recorded = QmpEndpoint::recorded(endpoint.socket().to_path_buf());
        checked(&recorded).unwrap();
        drop(recorded);
        checked(&endpoint).unwrap();

        drop(listener);
        drop(endpoint);
        assert!(!directory.exists());
    }

    #[test]
    fn a_session_keeps_the_directory_until_its_qemu_is_gone() {
        let mut endpoint = QmpEndpoint::create().unwrap();
        let socket = endpoint.socket().to_path_buf();
        let listener = UnixListener::bind(&socket).unwrap();
        endpoint.hand_over();
        drop(endpoint);
        assert!(socket.exists());
        drop(listener);
        let recorded = QmpEndpoint::recorded(socket.clone());
        recorded.remove().unwrap();
        assert!(!socket.parent().unwrap().exists());
        recorded.remove().unwrap();
    }

    #[test]
    fn a_socket_others_can_reach_or_replace_is_refused() {
        let place = tempfile::tempdir().unwrap();
        let open = place.path().join("open");
        fs::create_dir(&open).unwrap();
        let _listener = UnixListener::bind(open.join("s")).unwrap();
        for mode in [0o755, 0o710, 0o701, 0o770] {
            fs::set_permissions(&open, fs::Permissions::from_mode(mode)).unwrap();
            let error = checked(&QmpEndpoint::recorded(open.join("s"))).unwrap_err();
            assert!(format!("{error:#}").contains("NOT_PRIVATE"), "{mode:o}");
        }
        fs::set_permissions(&open, fs::Permissions::from_mode(0o700)).unwrap();
        checked(&QmpEndpoint::recorded(open.join("s"))).unwrap();

        let link = place.path().join("link");
        symlink(&open, &link).unwrap();
        assert!(checked(&QmpEndpoint::recorded(link.join("s"))).is_err());
        fs::write(open.join("file"), "").unwrap();
        symlink(open.join("s"), open.join("alias")).unwrap();
        for name in ["file", "alias", "missing"] {
            assert!(checked(&QmpEndpoint::recorded(open.join(name))).is_err());
        }
        assert!(checked(&QmpEndpoint::recorded(PathBuf::from("s"))).is_err());

        // Somebody else's socket is not this module's to delete.
        QmpEndpoint::recorded(open.join("s")).remove().unwrap();
        assert!(open.join("s").exists());
    }

    #[test]
    fn a_long_temporary_directory_does_not_lengthen_the_socket_path() {
        assert!(socket_path_fits(Path::new("/tmp")));
        assert!(!socket_path_fits(Path::new(&format!(
            "/{}",
            "t".repeat(80)
        ))));
    }
}
