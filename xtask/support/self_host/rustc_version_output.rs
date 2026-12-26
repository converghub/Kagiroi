// This is inserted into the pinned rustc_version crate for the S3 boot seed.
// Keep the exact compiler command, arguments, status, stdout and stderr.
fn kagiroi_version_meta(cmd: Command) -> Result<VersionMeta> {
    let out = kagiroi_version_output(cmd).map_err(Error::CouldNotExecuteCommand)?;
    if !out.status.success() {
        return Err(Error::CommandError {
            stdout: String::from_utf8_lossy(&out.stdout).into(),
            stderr: String::from_utf8_lossy(&out.stderr).into(),
        });
    }
    version_meta_for(str::from_utf8(&out.stdout)?)
}

fn kagiroi_version_output(mut cmd: Command) -> std::io::Result<std::process::Output> {
    use std::fs::OpenOptions;
    use std::io::{Read, Seek};
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn capture(stream: &str, id: usize) -> std::io::Result<std::fs::File> {
        let path = std::env::temp_dir().join(format!(
            "kagiroi-version-{}-{}-{}",
            std::process::id(),
            id,
            stream
        ));
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        // The open descriptions pin these private bytes until both processes close them.
        std::fs::remove_file(path)?;
        Ok(file)
    }

    static QUERY: AtomicUsize = AtomicUsize::new(0);
    let id = QUERY.fetch_add(1, Ordering::Relaxed);
    let mut stdout = capture("out", id)?;
    let mut stderr = capture("err", id)?;
    let mut child = cmd
        .arg("-vV")
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()
        .map_err(|e| std::io::Error::new(e.kind(), format!("start rustc version query: {}", e)))?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("wait for rustc version query: {}", e),
                ));
            }
        }
    };
    let read = |f: &mut std::fs::File| -> std::io::Result<Vec<u8>> {
        f.rewind()?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(std::process::Output {
        status,
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
    })
}
