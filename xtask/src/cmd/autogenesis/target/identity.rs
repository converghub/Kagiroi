// Shared target file ownership and process identity checks for xtask and the controller.
fn target_owned_open_file_matches(file: &fs::File, expected: &Value) -> bool {
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    if !metadata.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        expected.get("device").and_then(Value::as_u64) == Some(metadata.dev())
            && expected.get("inode").and_then(Value::as_u64) == Some(metadata.ino())
    }
    #[cfg(not(unix))]
    {
        expected.get("size_bytes").and_then(Value::as_u64) == Some(metadata.len())
    }
}

#[cfg(unix)]
fn open_target_parent_directory(path: &Path, create_missing: bool) -> Result<(fs::File, CString)> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .context("target-owned path missing file name")?;
    let name = os_str_cstring(name)?;
    Ok((
        open_target_directory_no_symlinks(parent, create_missing)?,
        name,
    ))
}

#[cfg(unix)]
fn open_target_directory_no_symlinks(path: &Path, create_missing: bool) -> Result<fs::File> {
    let normalized_path = normalize_trusted_top_level_symlink(path);
    let path = normalized_path.as_path();
    let start = if path.is_absolute() { "/" } else { "." };
    let start = CString::new(start).expect("static path has no NUL");
    let raw_fd = unsafe {
        libc::open(
            start.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error()).context("open target directory anchor");
    }
    let mut current = unsafe { fs::File::from_raw_fd(raw_fd) };
    for component in path.components() {
        let normal = match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(component) => component,
            Component::ParentDir => {
                bail!(
                    "TARGET_PARENT_COMPONENT_REJECTED:{}:parent_dir",
                    path.display()
                )
            }
            Component::Prefix(_) => {
                bail!("TARGET_PARENT_COMPONENT_REJECTED:{}:prefix", path.display())
            }
        };
        let component = os_str_cstring(normal)?;
        let mut next_fd = unsafe {
            libc::openat(
                current.as_raw_fd(),
                component.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if next_fd < 0
            && create_missing
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound
        {
            let mkdir_result =
                unsafe { libc::mkdirat(current.as_raw_fd(), component.as_ptr(), 0o700) };
            if mkdir_result < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(err).with_context(|| {
                        format!(
                            "mkdirat target parent component {}",
                            normal.to_string_lossy()
                        )
                    });
                }
            }
            next_fd = unsafe {
                libc::openat(
                    current.as_raw_fd(),
                    component.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
        }
        if next_fd < 0 {
            let err = std::io::Error::last_os_error();
            bail!(
                "TARGET_PARENT_COMPONENT_REJECTED:{}:{}:{err}",
                path.display(),
                normal.to_string_lossy()
            );
        }
        current = unsafe { fs::File::from_raw_fd(next_fd) };
    }
    Ok(current)
}

#[cfg(unix)]
fn normalize_trusted_top_level_symlink(path: &Path) -> PathBuf {
    if !path.is_absolute() {
        return path.to_path_buf();
    }
    let mut components = path.components();
    if components.next() != Some(Component::RootDir) {
        return path.to_path_buf();
    }
    let Some(Component::Normal(first)) = components.next() else {
        return path.to_path_buf();
    };
    let top_level = Path::new("/").join(first);
    let is_symlink = fs::symlink_metadata(&top_level)
        .ok()
        .is_some_and(|metadata| metadata.file_type().is_symlink());
    if !is_symlink {
        return path.to_path_buf();
    }
    let Ok(mut normalized) = top_level.canonicalize() else {
        return path.to_path_buf();
    };
    normalized.extend(components.map(Component::as_os_str));
    normalized
}

#[cfg(unix)]
fn os_str_cstring(value: &OsStr) -> Result<CString> {
    CString::new(value.as_bytes()).context("target-owned path component contains NUL")
}

#[cfg(unix)]
fn target_entry_kind_at(parent: &fs::File, name: &CString) -> Result<Option<&'static str>> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
        return Err(err).context("fstatat target-owned entry");
    }
    let mode = unsafe { stat.assume_init().st_mode } & libc::S_IFMT;
    Ok(Some(if mode == libc::S_IFLNK {
        "symlink"
    } else if mode == libc::S_IFREG {
        "regular_file"
    } else {
        "non_regular"
    }))
}

pub(super) fn target_owned_file_identity(path: &Path) -> Result<Value> {
    #[cfg(unix)]
    {
        let (parent, name) = open_target_parent_directory(path, false)?;
        return target_owned_file_identity_at(path, &parent, &name);
    }
    #[cfg(not(unix))]
    {
        let file = fs::File::open(path)
            .with_context(|| format!("open target-owned file {}", path.display()))?;
        target_owned_open_file_identity(path, &file)
    }
}

#[cfg(unix)]
fn target_owned_file_identity_at(path: &Path, parent: &fs::File, name: &CString) -> Result<Value> {
    let raw_fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("openat target-owned file {}", path.display()));
    }
    let file = unsafe { fs::File::from_raw_fd(raw_fd) };
    target_owned_open_file_identity(path, parent, &file)
}

#[cfg(unix)]
fn target_owned_open_file_identity(
    path: &Path,
    parent: &fs::File,
    file: &fs::File,
) -> Result<Value> {
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() {
        bail!("TARGET_RESOURCE_NOT_REGULAR_FILE:{}", path.display());
    }
    let parent_metadata = parent.metadata()?;
    Ok(json!({
        "platform": "unix_openat_dev_inode",
        "device": metadata.dev(),
        "inode": metadata.ino(),
        "parent_device": parent_metadata.dev(),
        "parent_inode": parent_metadata.ino(),
        "file_name": path.file_name().map(|name| name.to_string_lossy().into_owned()),
    }))
}

#[cfg(not(unix))]
fn target_owned_open_file_identity(path: &Path, file: &fs::File) -> Result<Value> {
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() {
        bail!("TARGET_RESOURCE_NOT_REGULAR_FILE:{}", path.display());
    }
    Ok(json!({
        "platform": "regular_file_metadata",
        "size_bytes": metadata.len(),
        "file_name": path.file_name().map(|name| name.to_string_lossy().into_owned()),
    }))
}

pub(super) fn target_owned_directory_identity(path: &Path) -> Result<Value> {
    #[cfg(unix)]
    {
        let directory = open_target_directory_no_symlinks(path, false)?;
        let metadata = directory.metadata()?;
        return Ok(json!({
            "platform": "unix_openat_directory_dev_inode",
            "device": metadata.dev(),
            "inode": metadata.ino(),
        }));
    }
    #[cfg(not(unix))]
    {
        let metadata = fs::metadata(path)?;
        if !metadata.is_dir() {
            bail!("TARGET_OWNER_ROOT_NOT_DIRECTORY:{}", path.display());
        }
        Ok(json!({
            "platform": "directory_metadata",
            "canonical_path": path.canonicalize().ok().map(|path| path_str(&path)),
        }))
    }
}

pub(super) fn target_owned_file_identity_matches(path: &Path, expected: &Value) -> bool {
    target_owned_file_identity(path)
        .ok()
        .is_some_and(|observed| observed == *expected)
}

pub(super) fn target_owned_parent_identity_matches(path: &Path, expected: &Value) -> bool {
    #[cfg(unix)]
    {
        let Ok((parent, _)) = open_target_parent_directory(path, false) else {
            return false;
        };
        let Ok(metadata) = parent.metadata() else {
            return false;
        };
        return expected.get("parent_device").and_then(Value::as_u64) == Some(metadata.dev())
            && expected.get("parent_inode").and_then(Value::as_u64) == Some(metadata.ino())
            && expected.get("file_name").and_then(Value::as_str)
                == path.file_name().and_then(|name| name.to_str());
    }
    #[cfg(not(unix))]
    {
        expected.get("file_name").and_then(Value::as_str)
            == path.file_name().and_then(|name| name.to_str())
    }
}

pub(super) fn remove_target_owned_file_exact(path: &Path, expected: &Value) -> Result<bool> {
    #[cfg(unix)]
    {
        return remove_target_owned_file_exact_unix(path, expected, || {});
    }
    #[cfg(not(unix))]
    {
        match fs::symlink_metadata(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(err) => return Err(err),
            Ok(_) => {}
        }
        if !target_owned_file_identity_matches(path, expected) {
            return Ok(false);
        }
        fs::remove_file(path)?;
        Ok(!path.exists())
    }
}

#[cfg(unix)]
fn remove_target_owned_file_exact_unix(
    path: &Path,
    expected: &Value,
    before_quarantine: impl FnOnce(),
) -> Result<bool> {
    let (parent, name) = match open_target_parent_directory(path, false) {
        Ok(value) => value,
        Err(err) if anyhow_error_is_not_found(&err) => return Ok(false),
        Err(err) => return Err(err),
    };
    if !target_owned_open_parent_identity_matches(path, &parent, expected) {
        return Ok(false);
    }

    let raw_fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        let err = std::io::Error::last_os_error();
        return if err.kind() == std::io::ErrorKind::NotFound {
            // A missing file is a successful prior cleanup only while the exact
            // parent directory identity is still bound to this ownership record.
            Ok(true)
        } else {
            Ok(false)
        };
    }
    let opened = unsafe { fs::File::from_raw_fd(raw_fd) };
    let observed = target_owned_open_file_identity(path, &parent, &opened)?;
    if observed != *expected {
        return Ok(false);
    }

    before_quarantine();
    let quarantine = target_delete_quarantine_name(path)?;
    if let Err(err) = rename_target_entry_noreplace(&parent, &name, &quarantine) {
        return if err.downcast_ref::<std::io::Error>().is_some_and(|error| {
            matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists
            )
        }) {
            Ok(false)
        } else {
            Err(err).with_context(|| {
                format!(
                    "quarantine exact-owned file before unlink {}",
                    path.display()
                )
            })
        };
    }

    let quarantined = target_owned_file_identity_at(path, &parent, &quarantine).ok();
    if quarantined.as_ref() != Some(expected) {
        // The source name was concurrently replaced before rename. Never unlink
        // that foreign inode; restore it only when the original name is still free.
        let _ = rename_target_entry_noreplace(&parent, &quarantine, &name);
        return Ok(false);
    }

    let result = unsafe { libc::unlinkat(parent.as_raw_fd(), quarantine.as_ptr(), 0) };
    if result < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("unlinkat quarantined exact-owned file {}", path.display()));
    }
    let quarantine_removed = target_entry_kind_at(&parent, &quarantine)?.is_none();
    let original_name_free = target_entry_kind_at(&parent, &name)?.is_none();
    Ok(quarantine_removed && original_name_free)
}

#[cfg(unix)]
fn target_owned_open_parent_identity_matches(
    path: &Path,
    parent: &fs::File,
    expected: &Value,
) -> bool {
    let Ok(metadata) = parent.metadata() else {
        return false;
    };
    expected.get("parent_device").and_then(Value::as_u64) == Some(metadata.dev())
        && expected.get("parent_inode").and_then(Value::as_u64) == Some(metadata.ino())
        && expected.get("file_name").and_then(Value::as_str)
            == path.file_name().and_then(|name| name.to_str())
}

#[cfg(unix)]
fn target_delete_quarantine_name(path: &Path) -> Result<CString> {
    let nonce = TARGET_DELETE_QUARANTINE_NONCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("target-resource");
    CString::new(format!(
        ".{file_name}.kagiroi-delete-{}-{nonce}",
        std::process::id()
    ))
    .context("target-owned quarantine name contains NUL")
}

#[cfg(unix)]
fn rename_target_entry_noreplace(parent: &fs::File, from: &CString, to: &CString) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    let result = unsafe {
        libc::renameatx_np(
            parent.as_raw_fd(),
            from.as_ptr(),
            parent.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            parent.as_raw_fd(),
            from.as_ptr(),
            parent.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    {
        let _ = (parent, from, to);
        bail!("TARGET_OWNED_QUARANTINE_RENAME_UNSUPPORTED");
    }
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    {
        if result < 0 {
            return Err(std::io::Error::last_os_error()).context("renameat no-replace quarantine");
        }
        Ok(())
    }
}

#[cfg(unix)]
fn anyhow_error_is_not_found(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    })
}

pub(super) fn replace_target_owned_file_bytes_exact(
    path: &Path,
    expected: &Value,
    bytes: &[u8],
) -> Result<()> {
    #[cfg(unix)]
    {
        let (parent, name) = open_target_parent_directory(path, false)?;
        let raw_fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if raw_fd < 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("openat exact-owned file {}", path.display()));
        }
        let mut file = unsafe { fs::File::from_raw_fd(raw_fd) };
        let observed = target_owned_open_file_identity(path, &parent, &file)?;
        if observed != *expected {
            bail!("TARGET_OWNED_FILE_IDENTITY_MISMATCH:{}", path.display());
        }
        file.set_len(0)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if target_owned_file_identity_at(path, &parent, &name)
            .ok()
            .as_ref()
            != Some(expected)
        {
            bail!(
                "TARGET_OWNED_FILE_PUBLISH_IDENTITY_MISMATCH:{}",
                path.display()
            );
        }
        return Ok(());
    }
    #[cfg(not(unix))]
    {
        if !target_owned_file_identity_matches(path, expected) {
            bail!("TARGET_OWNED_FILE_IDENTITY_MISMATCH:{}", path.display());
        }
        let mut file = fs::OpenOptions::new().write(true).open(path)?;
        file.set_len(0)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }
}

pub(super) fn process_start_identity(pid: u32) -> Result<String> {
    #[cfg(target_vendor = "apple")]
    {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let expected_size = std::mem::size_of::<libc::proc_bsdinfo>();
        let read = unsafe {
            libc::proc_pidinfo(
                i32::try_from(pid).context("pid exceeds macOS proc_pidinfo range")?,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                i32::try_from(expected_size).expect("proc_bsdinfo size fits i32"),
            )
        };
        if usize::try_from(read).ok() != Some(expected_size) {
            bail!("PROCESS_START_IDENTITY_UNAVAILABLE:{pid}:proc_pidinfo={read}");
        }
        let info = unsafe { info.assume_init() };
        if info.pbi_pid != pid {
            bail!("PROCESS_START_IDENTITY_PID_MISMATCH:{pid}:{}", info.pbi_pid);
        }
        return Ok(format!(
            "macos_proc_bsdinfo:{pid}:{}:{}",
            info.pbi_start_tvsec, info.pbi_start_tvusec
        ));
    }
    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat"))
            .with_context(|| format!("read Linux process start identity for pid {pid}"))?;
        let command_end = stat
            .rfind(')')
            .context("Linux process stat missing command terminator")?;
        let fields = stat
            .get(command_end + 1..)
            .context("Linux process stat fields missing")?
            .split_whitespace()
            .collect::<Vec<_>>();
        let start_ticks = fields
            .get(19)
            .context("Linux process stat starttime missing")?;
        let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap_or_else(|_| "boot-id-unavailable".to_string());
        return Ok(format!(
            "linux_proc_stat:{pid}:{}:{}",
            boot_id.trim(),
            start_ticks
        ));
    }
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "linux"))))]
    {
        let output = Command::new("ps")
            .env("LC_ALL", "C")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .output()
            .with_context(|| format!("query OS process start identity for pid {pid}"))?;
        if !output.status.success() {
            bail!("PROCESS_START_IDENTITY_UNAVAILABLE:{pid}");
        }
        let started = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if started.is_empty() {
            bail!("PROCESS_START_IDENTITY_EMPTY:{pid}");
        }
        return Ok(format!("unix_ps_lstart:{pid}:{started}"));
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        bail!("PROCESS_START_IDENTITY_UNSUPPORTED")
    }
}
