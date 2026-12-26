use crate::{ControlPageReadError, ControlPageReadErrorKind, ReadResult};
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
const GENERATION_JSON_MAX_BYTES: u64 = 64 * 1024;
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostRamBackendGeneration {
    pub generation_id: [u8; 32],
    pub generation_digest: [u8; 32],
    pub backend_dev: u64,
    pub backend_ino: u64,
    pub backend_len: u64,
}

#[cfg(unix)]
pub fn read_generation_bytes_at(parent: &File, leaf: &Path) -> ReadResult<Vec<u8>> {
    let leaf = std::ffi::CString::new(leaf.as_os_str().as_bytes()).map_err(|error| {
        generation_error(format!("backend generation leaf contains NUL: {error}"))
    })?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(generation_error(format!(
            "open backend generation through retained parent: {}",
            std::io::Error::last_os_error()
        )));
    }
    read_bounded_generation_file(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn read_bounded_generation_file(file: File) -> ReadResult<Vec<u8>> {
    let len = file
        .metadata()
        .map(|metadata| metadata.len())
        .map_err(|error| {
            ControlPageReadError::new(
                ControlPageReadErrorKind::BackendGenerationInvalid,
                format!("backend generation metadata: {error}"),
            )
        })?;
    if len == 0 || len > GENERATION_JSON_MAX_BYTES {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::BackendGenerationInvalid,
            "backend generation JSON has an invalid bounded length",
        ));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(GENERATION_JSON_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            ControlPageReadError::new(
                ControlPageReadErrorKind::BackendGenerationInvalid,
                format!("read backend generation JSON: {error}"),
            )
        })?;
    if bytes.len() as u64 != len {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::BackendGenerationInvalid,
            "backend generation JSON changed during bounded read",
        ));
    }
    Ok(bytes)
}

fn generation_error(detail: impl Into<String>) -> ControlPageReadError {
    ControlPageReadError::new(ControlPageReadErrorKind::BackendGenerationInvalid, detail)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_a_bounded_regular_generation_file_is_read_and_a_fifo_does_not_block() {
        let dir = tempfile::tempdir().unwrap();
        let parent = File::open(dir.path()).unwrap();
        let read = |name: &str| read_generation_bytes_at(&parent, Path::new(name));
        std::fs::write(dir.path().join("good"), b"{}").unwrap();
        std::fs::write(dir.path().join("empty"), b"").unwrap();
        let oversized = vec![b' '; GENERATION_JSON_MAX_BYTES as usize + 1];
        std::fs::write(dir.path().join("oversized"), oversized).unwrap();
        std::os::unix::fs::symlink("good", dir.path().join("link")).unwrap();
        let fifo = std::ffi::CString::new(dir.path().join("fifo").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

        assert_eq!(read("good").unwrap(), b"{}");
        let start = std::time::Instant::now();
        for name in ["empty", "oversized", "link", "fifo", "missing"] {
            assert_eq!(
                read(name).unwrap_err().kind,
                ControlPageReadErrorKind::BackendGenerationInvalid,
                "{name}"
            );
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
    }
}
