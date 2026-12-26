use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

const KEY: &str = "name=opt/kagiroi/codex_callback_socket,string=";
const DRAWING: &str = "name=opt/kagiroi/drawing_peer_socket,string=";
pub(crate) const FEATURE: &str = "codex-host-callback";

pub(crate) fn selected(args: &[String]) -> Result<Option<PathBuf>> {
    private_socket(args, KEY, "dawn-callback-", "relay.sock")
}

/// This is a different VM profile and protocol from browser sign-in.
/// The socket name is also part of a fixed guestfwd command.
pub(crate) fn drawing_peer(args: &[String]) -> Result<Option<PathBuf>> {
    private_socket(args, DRAWING, "kagiroi-index-", "peer.sock")
}

fn private_socket(args: &[String], key: &str, prefix: &str, file: &str) -> Result<Option<PathBuf>> {
    let mut found = None;
    for pair in args.windows(2) {
        if pair[0] != "-fw_cfg" {
            continue;
        }
        let Some(raw) = pair[1].strip_prefix(key) else {
            continue;
        };
        if found.is_some() {
            bail!("duplicate local callback session");
        }
        let path = Path::new(raw);
        let directory = path.parent().context("callback socket has no parent")?;
        if directory.parent() != Some(Path::new("/tmp"))
            || path.file_name() != Some(file.as_ref())
            || raw
                != format!(
                    "/tmp/{}/{}",
                    directory.file_name().unwrap_or_default().to_string_lossy(),
                    file
                )
            || !directory
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| {
                    s.starts_with(prefix)
                        && s.len() > prefix.len()
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
        {
            bail!("invalid private callback socket location");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let dir = std::fs::symlink_metadata(directory)?;
            let socket = std::fs::symlink_metadata(path)?;
            if !dir.is_dir()
                || dir.uid() != unsafe { libc::geteuid() }
                || dir.mode() & 0o077 != 0
                || !socket.file_type().is_socket()
                || socket.uid() != dir.uid()
                || socket.mode() & 0o077 != 0
                || socket.nlink() != 1
                || (key == DRAWING
                    && (dir.mode() & 0o7777 != 0o700 || socket.mode() & 0o7777 != 0o600))
            {
                bail!("callback endpoint is not private");
            }
        }
        #[cfg(not(unix))]
        bail!("a local Unix socket is required");
        found = Some(path.to_path_buf());
    }
    Ok(found)
}

pub(crate) fn validate_drawing(
    ctx: &crate::cmd::run::RunContext,
    args: &crate::cmd::run::RunCommandArgs,
    login: bool,
    package: bool,
) -> Result<()> {
    let Some(path) = drawing_peer(&args.qemu_extra)? else {
        return Ok(());
    };
    let extras = &args.qemu_extra;
    let monitor = path.with_file_name("monitor");
    let display = format!("vnc=unix:{}", path.with_file_name("vnc").display());
    let qmp = format!("unix:{},server=on,wait=off", monitor.display());
    // The first four arguments are the user's. The desktop appends its
    // regular GPU, reboot policy and one disk. No tracing or host ports.
    let dedicated = matches!(extras.as_slice(),
        [a, b, c, d, dev, gpu, action, reset, drive, disk, dev2, blk]
        if a == "-qmp" && b == &qmp && c == "-fw_cfg" && d.starts_with(DRAWING)
        && dev == "-device" && gpu.starts_with("virtio-gpu-pci,")
        && action == "-action" && reset == "reboot=reset" && drive == "-drive"
        && disk.starts_with("if=none,id=desktop-disk,format=raw,file=/")
        && dev2 == "-device" && blk.starts_with("virtio-blk-pci,drive=desktop-disk,"));
    if !cfg!(debug_assertions)
        || !dedicated
        || login
        || !package
        || !args.desktop
        || !args.with_net
        || args.display_backend.as_deref() != Some(display.as_str())
        || args.release
        || ctx.arch != crate::env::arch::TargetArch::Aarch64
        || ctx.qemu_gdb_capture.is_some()
        || args.qemu_debug
        || args.net_dump.is_some()
        || !args.hostfwd_udp.is_empty()
        || !args.qmp_exec.is_empty()
        || !args.qmp_cmd.is_empty()
        || args.autoscript.is_some()
    {
        bail!(
            "drawing session requires a dedicated development desktop with private local sockets"
        );
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    #[test]
    fn drawing_session_has_one_literal_owner_only_endpoint() {
        let dir = PathBuf::from(format!("/tmp/kagiroi-index-test-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let socket = dir.join("peer.sock");
        let key = |suffix: &str| {
            vec![
                "-fw_cfg".to_owned(),
                format!("{DRAWING}{}{suffix}", dir.display()),
            ]
        };
        let args = key("/peer.sock");
        assert!(drawing_peer(&args).is_err());
        let listener = UnixListener::bind(&socket).unwrap();
        let mode = |n| fs::set_permissions(&socket, fs::Permissions::from_mode(n)).unwrap();
        mode(0o600);
        assert_eq!(drawing_peer(&args).unwrap(), Some(socket.clone()));
        assert!(selected(&args).unwrap().is_none());
        assert!(drawing_peer(&[args.clone(), args.clone()].concat()).is_err());
        for suffix in [
            "/relay.sock",
            "/./peer.sock",
            "//peer.sock",
            "/peer.sock/",
            "/peer.sock,hostfwd=x",
        ] {
            assert!(drawing_peer(&key(suffix)).is_err());
        }
        mode(0o660);
        assert!(drawing_peer(&args).is_err());
        mode(0o600);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o710)).unwrap();
        assert!(drawing_peer(&args).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::rename(&socket, dir.join("old")).unwrap();
        symlink("old", &socket).unwrap();
        assert!(drawing_peer(&args).is_err());
        drop(listener);
        fs::remove_file(socket).unwrap();
        fs::remove_file(dir.join("old")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
