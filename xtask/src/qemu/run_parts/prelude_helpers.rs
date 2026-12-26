use crate::cmd::build::{WindowsLayout, build_aarch64_raw_kernel_image, ensure_fresh_uefi_image};
use crate::env::arch::TargetArch;
use crate::env::build_env::cargo_profile_dir;
use crate::paths::log_paths::{ensure_log_dir, prepare_serial_log_paths};
use crate::paths::out_paths;
use crate::qemu::qmp::{QmpConnection, TimedAction, TimedActionState};
use crate::storage::virtio_blk as storage;
use crate::util::host_sha256::HostSha256;
use anyhow::{Context, Result, bail};
use object::read::elf::{ElfFile64, ProgramHeader};
use object::{
    Architecture, BinaryFormat, Endianness, Object, ObjectKind, ObjectSection, ObjectSymbol,
    SectionFlags, elf,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::net::Shutdown;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
const SERIAL_RINGBUF_ID: &str = "serial0";
const SERIAL_RINGBUF_SIZE: usize = 1 << 20;
pub const DEFAULT_SCREENDUMP_DELAY_SECS: u64 = 15;
const DEFAULT_QEMU_MEMORY: &str = "1G";
const DEFAULT_QMP_ESTABLISH_TIMEOUT_SECS: u64 = 5;
const GFXSTREAM_VULKAN_QMP_ESTABLISH_TIMEOUT_SECS: u64 = 20;
const UNIX_EPOCH_SECONDS_FW_CFG_KEY: &str = "opt/kagiroi/unix_epoch_seconds";
static WARNED_INPUT_DISPLAY_DEFAULT_MACOS: AtomicBool = AtomicBool::new(false);
#[cfg(all(test, unix))]
static STRICT_FD_TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RunMeta {
    pub run_id: String,
    pub boot_id: String,
    pub git_commit: Option<String>,
    pub ts_unix_ms: u128,
    pub arch: String,
    pub qemu_binary: String,
    pub qemu_args: Vec<String>,
    pub serial_log: String,
}

fn git_commit_head() -> Option<String> {
    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .and_then(|output| {
            if output.status.success() {
                Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
            } else {
                None
            }
        })
        .filter(|commit| !commit.is_empty())
}

fn write_run_meta(log_dir: &Path, meta: &RunMeta) {
    let path = log_dir.join("run-meta.json");
    match serde_json::to_value(meta).and_then(|mut value| {
        if let Ok(raw) = std::env::var("KAGIROI_DEV_HOTLOAD_RUN_META_JSON") {
            if !raw.trim().is_empty() {
                let dev_hotload: Value = serde_json::from_str(&raw)?;
                if let Value::Object(map) = &mut value {
                    map.insert("dev_hotload".to_string(), dev_hotload);
                }
            }
        }
        serde_json::to_string_pretty(&value)
    }) {
        Ok(text) => {
            if let Err(err) = fs::write(&path, text) {
                println!(
                    "WARN: failed to write run meta {} ({})",
                    path.display(),
                    err
                );
            }
        }
        Err(err) => {
            println!("WARN: failed to serialize run meta ({})", err);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SerialTraceStopPattern {
    label: String,
    needles: Vec<String>,
}

#[derive(Debug)]
struct SerialTraceStopper {
    patterns: Vec<SerialTraceStopPattern>,
    offset: u64,
    tail: String,
}

impl SerialTraceStopper {
    fn from_env() -> Option<Self> {
        let raw = std::env::var("KAGIROI_SERIAL_TRACE_STOP_PATTERNS").ok()?;
        Self::from_raw(raw.as_str())
    }

    fn from_raw(raw: &str) -> Option<Self> {
        let patterns = parse_serial_trace_stop_patterns(raw);
        (!patterns.is_empty()).then_some(Self {
            patterns,
            offset: 0,
            tail: String::new(),
        })
    }

    fn scan_path(&mut self, path: &Path) -> Result<Option<String>> {
        if !path.exists() {
            return Ok(None);
        }
        let mut file = fs::File::open(path)
            .with_context(|| format!("serial trace stop scan open failed: {}", path.display()))?;
        let len = file
            .metadata()
            .with_context(|| format!("serial trace stop metadata failed: {}", path.display()))?
            .len();
        if self.offset > len {
            self.offset = 0;
            self.tail.clear();
        }
        if self.offset == len {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(self.offset))
            .with_context(|| format!("serial trace stop seek failed: {}", path.display()))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .with_context(|| format!("serial trace stop read failed: {}", path.display()))?;
        self.offset = len;

        let chunk = String::from_utf8_lossy(&bytes);
        let scan_text = format!("{}{}", self.tail, chunk);
        for line in scan_text.lines() {
            if let Some(pattern) = self.patterns.iter().find(|pattern| {
                pattern
                    .needles
                    .iter()
                    .all(|needle| line.contains(needle.as_str()))
            }) {
                return Ok(Some(pattern.label.clone()));
            }
        }
        self.tail = scan_text
            .chars()
            .rev()
            .take(4096)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        Ok(None)
    }
}

fn parse_serial_trace_stop_patterns(raw: &str) -> Vec<SerialTraceStopPattern> {
    raw.lines()
        .flat_map(|line| line.split("||"))
        .filter_map(|spec| {
            let needles: Vec<String> = spec
                .split("&&")
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            if needles.is_empty() {
                None
            } else {
                Some(SerialTraceStopPattern {
                    label: needles.join(" && "),
                    needles,
                })
            }
        })
        .collect()
}

fn stop_qemu_with_reason(
    child: &mut qemu_child::QemuChild,
    qmp_connection: &mut Option<QmpConnection>,
    reason: &str,
) -> Result<Option<ExitStatus>> {
    println!("⏹️ QEMU stop requested: {reason}");
    let mut stopped = None;
    if let Some(conn) = qmp_connection.as_mut() {
        match conn.send_quit() {
            Ok(()) => {
                println!("🛎️ QMP quit を送信しました");
                let grace_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < grace_deadline {
                    if let Some(st) = child.try_wait().context("QEMUの終了待ちに失敗しました")?
                    {
                        stopped = Some(st);
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                if stopped.is_none() {
                    println!("⚠️ QMP quit 応答が間に合いませんでした");
                }
            }
            Err(err) => println!("⚠️ QMP quit の送信に失敗しました: {err}"),
        }
    }
    if stopped.is_none() {
        println!("🛑 QMP で停止できなかったため kill() にフォールバックします");
        stopped = child
            .terminate_and_wait_bounded(Duration::from_secs(3))
            .context("QEMU kill 後のbounded waitに失敗しました")?;
    }
    Ok(stopped)
}

#[derive(Debug, Default)]
pub(crate) struct QemuChildLifecycleObservation {
    qemu_run_attempted: AtomicBool,
    qemu_child_spawned: AtomicBool,
    qemu_child_terminal_observed: AtomicBool,
}

impl QemuChildLifecycleObservation {
    fn mark_run_attempted(&self) {
        self.qemu_run_attempted.store(true, AtomicOrdering::SeqCst);
    }

    fn mark_spawned(&self) {
        self.qemu_child_spawned.store(true, AtomicOrdering::SeqCst);
    }

    fn mark_terminal_observed(&self) {
        self.qemu_child_terminal_observed
            .store(true, AtomicOrdering::SeqCst);
    }

    pub(crate) fn snapshot(&self) -> (bool, bool) {
        (
            self.qemu_child_spawned.load(AtomicOrdering::SeqCst),
            self.qemu_child_terminal_observed
                .load(AtomicOrdering::SeqCst),
        )
    }

    pub(crate) fn run_snapshot(&self) -> (bool, bool, bool) {
        let (qemu_child_spawned, qemu_child_terminal_observed) = self.snapshot();
        (
            self.qemu_run_attempted.load(AtomicOrdering::SeqCst),
            qemu_child_spawned,
            qemu_child_terminal_observed,
        )
    }
}

pub(crate) const fn qemu_child_lifecycle_cleanup_safe(
    qemu_child_spawned: bool,
    qemu_child_terminal_observed: bool,
) -> bool {
    !qemu_child_spawned || qemu_child_terminal_observed
}

#[derive(Debug)]
pub struct QemuRunLifecycleFailure {
    primary: anyhow::Error,
    qemu_child_spawned: bool,
    qemu_child_terminal_observed: bool,
}

impl QemuRunLifecycleFailure {
    pub(crate) fn new(
        primary: anyhow::Error,
        qemu_child_spawned: bool,
        qemu_child_terminal_observed: bool,
    ) -> Self {
        Self {
            primary,
            qemu_child_spawned,
            qemu_child_terminal_observed,
        }
    }
}

impl std::fmt::Display for QemuRunLifecycleFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "QEMU_RUN_LIFECYCLE_FAILURE: qemu_child_spawned={} qemu_child_terminal_observed={} detail={:#}",
            self.qemu_child_spawned, self.qemu_child_terminal_observed, self.primary
        )
    }
}

impl std::error::Error for QemuRunLifecycleFailure {}

fn sanitized_log_sidecar_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("serial.log"));
    path.with_file_name(format!("{file_name}.sanitized"))
}

fn write_sanitized_sidecar(path: &Path) -> Result<Option<(PathBuf, u64)>> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(path)
        .with_context(|| format!("ログファイルを開けませんでした: {}", path.display()))?;
    let mut removed: u64 = 0;
    let mut filtered = Vec::with_capacity(bytes.len());
    for byte in bytes {
        if byte == 0 {
            removed += 1;
        } else {
            filtered.push(byte);
        }
    }
    if removed == 0 {
        let sidecar = sanitized_log_sidecar_path(path);
        let _ = fs::remove_file(sidecar);
        return Ok(None);
    }
    let sidecar = sanitized_log_sidecar_path(path);
    fs::write(&sidecar, &filtered)
        .with_context(|| format!("sanitized sidecar 出力に失敗: {}", sidecar.display()))?;
    Ok(Some((sidecar, removed)))
}

pub(crate) fn sanitized_serial_read_path(path: &Path) -> Result<PathBuf> {
    match write_sanitized_sidecar(path)? {
        Some((sidecar, removed)) => {
            println!(
                "🧹 serial sanitized sidecar: {} -> {} (removed={})",
                path.display(),
                sidecar.display(),
                removed
            );
            Ok(sidecar)
        }
        None => Ok(path.to_path_buf()),
    }
}

fn sanitize_serial_logs(serial_log_path: &Path, fifo_log_path: Option<&Path>) -> Result<()> {
    let _ = sanitized_serial_read_path(serial_log_path)?;
    if let Some(path) = fifo_log_path {
        if path != serial_log_path {
            let _ = sanitized_serial_read_path(path)?;
        }
    }
    Ok(())
}

fn write_without_nul<W: Write>(writer: &mut W, bytes: &[u8]) -> io::Result<usize> {
    let mut start = 0usize;
    let mut written = 0usize;
    for (idx, byte) in bytes.iter().enumerate() {
        if *byte == 0 {
            if start < idx {
                writer.write_all(&bytes[start..idx])?;
                written += idx - start;
            }
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        writer.write_all(&bytes[start..])?;
        written += bytes.len() - start;
    }
    Ok(written)
}

#[cfg(unix)]
struct SerialCaptureGuard {
    stop_sender: Option<UnixStream>,
    worker: Option<thread::JoinHandle<io::Result<()>>>,
}

#[cfg(unix)]
const SERIAL_CAPTURE_STOP_DRAIN_MAX_BYTES: usize = 256 * 1024;
#[cfg(unix)]
const SERIAL_CAPTURE_STOP_DRAIN_MAX_DURATION: Duration = Duration::from_millis(100);

#[cfg(unix)]
impl SerialCaptureGuard {
    fn stop_and_join(&mut self) -> Result<()> {
        if let Some(sender) = self.stop_sender.take() {
            // Peer shutdown wakes poll directly and cannot be delayed by a
            // full data socket buffer.
            let _ = sender.shutdown(Shutdown::Both);
        }
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        match worker.join() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(anyhow::Error::new(err).context("serial capture worker failed")),
            Err(_) => bail!("serial capture worker panicked"),
        }
    }

    fn finish(mut self) -> Result<()> {
        self.stop_and_join()
    }
}

#[cfg(unix)]
impl Drop for SerialCaptureGuard {
    fn drop(&mut self) {
        if let Err(err) = self.stop_and_join() {
            eprintln!("warning: bounded serial capture closeout failed: {err:#}");
        }
    }
}

#[cfg(unix)]
fn poll_serial_capture(serial_fd: i32, stop_fd: i32, timeout_ms: i32) -> io::Result<(i16, i16)> {
    let mut poll_fds = [
        libc::pollfd {
            fd: serial_fd,
            events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
            revents: 0,
        },
        libc::pollfd {
            fd: stop_fd,
            events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
            revents: 0,
        },
    ];
    loop {
        let ready = unsafe {
            libc::poll(
                poll_fds.as_mut_ptr(),
                poll_fds.len() as libc::nfds_t,
                timeout_ms,
            )
        };
        if ready >= 0 {
            return Ok((poll_fds[0].revents, poll_fds[1].revents));
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[cfg(unix)]
fn wait_for_serial_capture_stop(stop_fd: i32, timeout_ms: i32) -> io::Result<bool> {
    let mut poll_fd = libc::pollfd {
        fd: stop_fd,
        events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
        revents: 0,
    };
    loop {
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready >= 0 {
            return Ok(ready > 0
                && poll_fd.revents
                    & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)
                    != 0);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[cfg(unix)]
const SERIAL_CAPTURE_FLUSH_INTERVAL: Duration = Duration::from_millis(10);

#[cfg(unix)]
struct SerialCaptureLogs<W: Write> {
    writers: [Option<io::BufWriter<W>>; 2],
    next_flush: Instant,
}

#[cfg(unix)]
impl<W: Write> SerialCaptureLogs<W> {
    fn new(log: Option<W>, dump: Option<W>) -> Self {
        Self {
            writers: [log, dump]
                .map(|output| output.map(|w| io::BufWriter::with_capacity(32 * 1024, w))),
            next_flush: Instant::now() + SERIAL_CAPTURE_FLUSH_INTERVAL,
        }
    }

    fn write_chunk(&mut self, bytes: &[u8], now: Instant) -> io::Result<()> {
        for writer in self.writers.iter_mut().flatten() {
            write_without_nul(writer, bytes)?;
        }
        self.flush_if_due(now)
    }

    fn flush_if_due(&mut self, now: Instant) -> io::Result<()> {
        if now >= self.next_flush {
            self.flush()?;
            self.next_flush = now + SERIAL_CAPTURE_FLUSH_INTERVAL;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        for writer in self.writers.iter_mut().flatten() {
            writer.flush()?;
        }
        Ok(())
    }

    fn poll_timeout_ms(&self) -> i32 {
        if self
            .writers
            .iter()
            .flatten()
            .any(|w| !w.buffer().is_empty())
        {
            SERIAL_CAPTURE_FLUSH_INTERVAL.as_millis() as i32
        } else {
            100
        }
    }
}

#[cfg(unix)]
fn drain_serial_capture_bytes<R: Read>(
    out_file: &mut R,
    out_path: &Path,
    stop_fd: i32,
    stop_already_requested: bool,
    logs: &mut SerialCaptureLogs<fs::File>,
    chunk_idx: &mut u64,
) -> io::Result<bool> {
    let mut buf = [0u8; 1024];
    let mut stop_requested = stop_already_requested;
    let mut stop_started = stop_requested.then(Instant::now);
    let mut bytes_after_stop = 0usize;
    loop {
        if !stop_requested && wait_for_serial_capture_stop(stop_fd, 0)? {
            stop_requested = true;
            stop_started = Some(Instant::now());
        }
        if stop_requested
            && (bytes_after_stop >= SERIAL_CAPTURE_STOP_DRAIN_MAX_BYTES
                || stop_started.is_some_and(|started| {
                    started.elapsed() >= SERIAL_CAPTURE_STOP_DRAIN_MAX_DURATION
                }))
        {
            return Ok(true);
        }
        match out_file.read(&mut buf) {
            Ok(0) => return Ok(stop_requested),
            Ok(n) => {
                if stop_requested {
                    bytes_after_stop = bytes_after_stop.saturating_add(n);
                }
                *chunk_idx += 1;
                if *chunk_idx <= 8 {
                    let mut preview = String::from_utf8_lossy(&buf[..n]).into_owned();
                    preview = preview.replace('\r', "\\r").replace('\n', "\\n");
                    if preview.len() > 120 {
                        preview.truncate(120);
                        preview.push_str("...");
                    }
                    println!(
                        "📥 serial-fifo: chunk#{} bytes={n} preview=\"{preview}\"",
                        *chunk_idx
                    );
                }
                logs.write_chunk(&buf[..n], Instant::now())?;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                return Ok(stop_requested);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("serial FIFO read failed ({}): {err}", out_path.display()),
                ));
            }
        }
    }
}

#[cfg(unix)]
fn serial_capture_worker<R: Read + AsRawFd>(
    mut out_file: R,
    out_path: PathBuf,
    mut stop_receiver: UnixStream,
    log_path: PathBuf,
    fifo_dump_path: PathBuf,
    require_output_artifacts: bool,
) -> io::Result<()> {
    let log_file = OpenOptions::new().create(true).append(true).open(&log_path);
    let dump_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&fifo_dump_path);
    let log_file = if require_output_artifacts {
        Some(log_file.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "serial capture log open failed ({}): {error}",
                    log_path.display()
                ),
            )
        })?)
    } else {
        log_file.ok()
    };
    let fifo_dump = if require_output_artifacts {
        Some(dump_file.map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "serial capture dump open failed ({}): {error}",
                    fifo_dump_path.display()
                ),
            )
        })?)
    } else {
        dump_file.ok()
    };
    let mut logs = SerialCaptureLogs::new(log_file, fifo_dump);
    let serial_fd = out_file.as_raw_fd();
    let stop_fd = stop_receiver.as_raw_fd();
    let mut chunk_idx = 0u64;
    println!("ℹ️ serial-fifo: reader start ({})", out_path.display());

    loop {
        let (serial_events, stop_events) =
            poll_serial_capture(serial_fd, stop_fd, logs.poll_timeout_ms())?;
        logs.flush_if_due(Instant::now())?;
        let stop_requested =
            stop_events & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
        if serial_events & libc::POLLNVAL != 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "serial FIFO descriptor became invalid",
            ));
        }
        if serial_events & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 || stop_requested {
            // On cancellation, drain bytes already committed by QEMU before
            // acknowledging shutdown so the terminal serial prefix is retained.
            let stop_requested = drain_serial_capture_bytes(
                &mut out_file,
                &out_path,
                stop_fd,
                stop_requested,
                &mut logs,
                &mut chunk_idx,
            )?;
            if stop_requested {
                let mut stop_byte = [0u8; 1];
                let _ = stop_receiver.read(&mut stop_byte);
                logs.flush()?;
                println!(
                    "ℹ️ serial-fifo: stopped ({}) chunks={}",
                    out_path.display(),
                    chunk_idx
                );
                return Ok(());
            }
        }
        if serial_events & (libc::POLLHUP | libc::POLLERR) != 0 {
            logs.flush()?;
            // A FIFO reports HUP continuously while it has no writer. Wait on
            // the stop socket alone to avoid a busy loop, then allow QEMU to
            // connect or reconnect to the same already-open reader.
            if wait_for_serial_capture_stop(stop_fd, 25)? {
                continue;
            }
        }
    }
}

#[cfg(unix)]
fn start_serial_capture(
    out_path: PathBuf,
    log_path: PathBuf,
    fifo_dump_path: PathBuf,
) -> Result<SerialCaptureGuard> {
    let out_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&out_path)
        .with_context(|| format!("serial FIFO reader open failed: {}", out_path.display()))?;
    let (stop_sender, stop_receiver) =
        UnixStream::pair().context("serial FIFO capture stop socket creation failed")?;
    let worker = thread::Builder::new()
        .name("qemu-serial-fifo-capture".to_string())
        .spawn(move || {
            serial_capture_worker(
                out_file,
                out_path,
                stop_receiver,
                log_path,
                fifo_dump_path,
                false,
            )
        })
        .context("serial FIFO capture worker spawn failed")?;
    Ok(SerialCaptureGuard {
        stop_sender: Some(stop_sender),
        worker: Some(worker),
    })
}

#[cfg(unix)]
fn start_exact_serial_capture(
    reader: UnixStream,
    log_path: PathBuf,
    fifo_dump_path: PathBuf,
) -> Result<SerialCaptureGuard> {
    reader
        .set_nonblocking(true)
        .context("exact primary-serial capture reader nonblocking setup failed")?;
    // Exact mode has no linked `.in`/`.out` transport. The diagnostic label is
    // deliberately not a filesystem path; only `log_path` and
    // `fifo_dump_path` are materialized as output artifacts.
    let endpoint_label = PathBuf::from("<exact-primary-serial-fd>");
    let (stop_sender, stop_receiver) =
        UnixStream::pair().context("exact primary-serial capture stop socket creation failed")?;
    let worker = thread::Builder::new()
        .name("qemu-exact-primary-serial-capture".to_string())
        .spawn(move || {
            serial_capture_worker(
                reader,
                endpoint_label,
                stop_receiver,
                log_path,
                fifo_dump_path,
                true,
            )
        })
        .context("exact primary-serial capture worker spawn failed")?;
    Ok(SerialCaptureGuard {
        stop_sender: Some(stop_sender),
        worker: Some(worker),
    })
}

#[cfg(not(unix))]
struct SerialCaptureGuard;

#[cfg(not(unix))]
impl SerialCaptureGuard {
    fn finish(self) -> Result<()> {
        Ok(())
    }
}

#[cfg(not(unix))]
fn start_serial_capture(
    _out_path: PathBuf,
    _log_path: PathBuf,
    _fifo_dump_path: PathBuf,
) -> Result<SerialCaptureGuard> {
    bail!("serial FIFO capture requires a Unix host")
}

#[cfg(not(unix))]
fn start_exact_serial_capture(
    _reader: (),
    _log_path: PathBuf,
    _fifo_dump_path: PathBuf,
) -> Result<SerialCaptureGuard> {
    bail!("exact primary-serial capture requires a Unix host")
}

#[cfg(test)]
mod serial_runtime_tests {
    use std::env;
    use std::fs;
    #[cfg(unix)]
    use std::io::Write as _;
    #[cfg(unix)]
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    #[cfg(unix)]
    use std::thread;
    #[cfg(unix)]
    use std::time::Duration;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let mut dir = env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|dur| dur.as_nanos())
            .unwrap_or(0);
        dir.push(format!(
            "kagiroi-serial-runtime-{}-{}-{}",
            label,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("temp dir create");
        dir
    }

    #[test]
    fn valid_serial_token_text_has_no_authority_file_effect() {
        let temp = unique_temp_dir("token-text-no-authority");
        let authority_path = temp.join("user-owned-token");
        let serial_path = temp.join("serial.log");
        let authority = b"0123456789abcdef0123456789abcdef\n";
        fs::write(&authority_path, authority).expect("write user-owned token authority");
        let serial_token_text = [
            "[OPS] ",
            "token",
            "=ffffffffffffffffffffffffffffffff status=ready\n",
        ]
        .concat();
        fs::write(&serial_path, serial_token_text).expect("write serial token text");

        let read_path = super::sanitized_serial_read_path(&serial_path).expect("read serial path");
        assert_eq!(read_path, serial_path);
        assert_eq!(
            fs::read(&authority_path).expect("read user-owned token authority"),
            authority
        );
        let retired_derived_token_path = temp
            .join("out/run")
            .join(["remote", "ops", "token.txt"].join("_"));
        assert!(!retired_derived_token_path.exists());

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn sanitized_serial_read_path_preserves_source_and_writes_sidecar() {
        let temp = unique_temp_dir("sanitize-sidecar");
        let serial_path = temp.join("serial.log");
        let original = b"a\0b\n";
        fs::write(&serial_path, original).expect("write serial");

        let sanitized = super::sanitized_serial_read_path(&serial_path).expect("sanitize sidecar");
        assert_ne!(sanitized, serial_path);
        assert_eq!(fs::read(&serial_path).expect("read source"), original);
        assert_eq!(fs::read(&sanitized).expect("read sidecar"), b"ab\n");

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn sanitized_serial_read_path_returns_source_when_clean() {
        let temp = unique_temp_dir("sanitize-clean");
        let serial_path = temp.join("serial.log");
        fs::write(&serial_path, b"clean\n").expect("write serial");

        let sanitized = super::sanitized_serial_read_path(&serial_path).expect("sanitize clean");
        assert_eq!(sanitized, serial_path);
        assert!(!super::sanitized_log_sidecar_path(&serial_path).exists());

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn serial_trace_stop_patterns_parse_disjunctions_and_conjunctions() {
        let patterns = super::parse_serial_trace_stop_patterns(
            "boundary=B7_BOOTSTRAP_PROGRESS_NO_OBSERVABLE_HANDOFF\n\
             [LINUX][APPTRACE][PPOLL_EXIT_PATH] && focus=app_waitset && eventfd_only=1",
        );

        assert_eq!(patterns.len(), 2);
        assert_eq!(
            patterns[0].needles,
            vec!["boundary=B7_BOOTSTRAP_PROGRESS_NO_OBSERVABLE_HANDOFF".to_string()]
        );
        assert_eq!(
            patterns[1].needles,
            vec![
                "[LINUX][APPTRACE][PPOLL_EXIT_PATH]".to_string(),
                "focus=app_waitset".to_string(),
                "eventfd_only=1".to_string()
            ]
        );
    }

    #[test]
    fn serial_trace_stopper_scans_incrementally() {
        let temp = unique_temp_dir("trace-stop");
        let serial_path = temp.join("serial.log");
        fs::write(&serial_path, b"[INIT] boot\n").expect("write serial");
        let mut stopper = super::SerialTraceStopper::from_raw(
            "boundary=B7_BOOTSTRAP_PROGRESS_NO_OBSERVABLE_HANDOFF",
        )
        .expect("stopper");

        assert_eq!(
            stopper
                .scan_path(serial_path.as_path())
                .expect("scan first"),
            None
        );
        fs::write(
            &serial_path,
            b"[INIT] boot\n[WAYLAND][BOOT][PROGRESS] boundary=B7_BOOTSTRAP_PROGRESS_NO_OBSERVABLE_HANDOFF\n",
        )
        .expect("append serial");
        assert_eq!(
            stopper
                .scan_path(serial_path.as_path())
                .expect("scan second"),
            Some("boundary=B7_BOOTSTRAP_PROGRESS_NO_OBSERVABLE_HANDOFF".to_string())
        );

        let _ = fs::remove_dir_all(&temp);
    }

    #[cfg(unix)]
    #[test]
    fn small_serial_chunks_are_coalesced_and_a_timed_flush_keeps_the_exact_prefix() {
        #[derive(Default)]
        struct Sink {
            bytes: Vec<u8>,
            writes: usize,
        }
        impl std::io::Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.writes += 1;
                self.bytes.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut logs = super::SerialCaptureLogs::new(Some(Sink::default()), Some(Sink::default()));
        let deadline = logs.next_flush;
        let start = deadline - super::SERIAL_CAPTURE_FLUSH_INTERVAL;
        for _ in 0..32_768 {
            logs.write_chunk(b"ab\0cd", start).unwrap();
        }
        logs.flush_if_due(deadline).unwrap();
        let expected = b"abcd".repeat(32_768);
        for writer in logs.writers.iter().flatten() {
            let sink = writer.get_ref();
            assert_eq!(sink.bytes, expected);
            assert_eq!(sink.writes, 4);
        }
    }

    #[cfg(unix)]
    #[test]
    fn exact_serial_capture_writes_both_logs_and_stops_under_open_peer() {
        let temp = unique_temp_dir("exact-capture");
        let log_path = temp.join("serial.log");
        let dump_path = temp.join("serial.exact.log");
        let (reader, mut qemu_peer) = UnixStream::pair().expect("exact serial pair");
        let capture =
            super::start_exact_serial_capture(reader, log_path.clone(), dump_path.clone())
                .expect("start exact serial capture");
        qemu_peer
            .write_all(b"[SHELL] shell r\0eady")
            .expect("write partial serial output");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while fs::read(&log_path).unwrap_or_default() != b"[SHELL] shell ready"
            && std::time::Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fs::read(&log_path).unwrap(), b"[SHELL] shell ready");
        qemu_peer.write_all(b"\n").expect("write final serial byte");
        // The peer intentionally remains open: finish must use the bounded
        // stop channel rather than waiting for EOF from QEMU.
        capture.finish().expect("finish exact serial capture");
        assert_eq!(
            fs::read(&log_path).expect("read primary serial log"),
            b"[SHELL] shell ready\n"
        );
        assert_eq!(
            fs::read(&dump_path).expect("read exact serial dump"),
            b"[SHELL] shell ready\n"
        );
        drop(qemu_peer);
        let _ = fs::remove_dir_all(&temp);
    }

    #[cfg(unix)]
    #[test]
    fn exact_serial_capture_closeout_is_bounded_under_reader_flood() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let temp = unique_temp_dir("exact-capture-flood");
        let log_path = temp.join("serial.log");
        let dump_path = temp.join("serial.exact.log");
        let (reader, mut qemu_peer) = UnixStream::pair().expect("exact serial pair");
        qemu_peer
            .set_nonblocking(true)
            .expect("nonblocking flood writer");
        let capture = super::start_exact_serial_capture(reader, log_path, dump_path)
            .expect("start exact serial capture");
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let writer = thread::spawn(move || {
            let chunk = [b'X'; 4096];
            while !writer_stop.load(Ordering::SeqCst) {
                match qemu_peer.write(&chunk) {
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        thread::yield_now();
                    }
                    Err(_) => break,
                }
            }
        });
        thread::sleep(Duration::from_millis(25));
        let closeout_start = std::time::Instant::now();
        capture.finish().expect("bounded exact capture closeout");
        assert!(
            closeout_start.elapsed() < Duration::from_secs(2),
            "capture closeout must not wait for an unbounded producer"
        );
        stop.store(true, Ordering::SeqCst);
        writer.join().expect("join flood writer");
        let _ = fs::remove_dir_all(&temp);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StrictNoBuildArtifactIdentity {
    path: PathBuf,
    device: u64,
    inode: u64,
    uid: u32,
    mode: u32,
    link_count: u64,
    len: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
    sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictNoBuildAarch64ArtifactSnapshot {
    guest_build: bool,
    kernel_elf: StrictNoBuildArtifactIdentity,
    uefi_image: StrictNoBuildArtifactIdentity,
    raw_kernel_image: StrictNoBuildArtifactIdentity,
}

impl StrictNoBuildAarch64ArtifactSnapshot {
    pub(crate) fn kernel_sha256(&self) -> String {
        hex::encode(self.kernel_elf.sha256)
    }

    pub(crate) fn binding_digest_v1(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(b"kagiroi.direct_qemu_codex.strict_no_build_artifacts.v1\0");
        for (label, identity) in [
            (b"kernel_elf".as_slice(), &self.kernel_elf),
            (b"uefi_image".as_slice(), &self.uefi_image),
            (b"raw_kernel_image".as_slice(), &self.raw_kernel_image),
        ] {
            let path = identity.path.to_string_lossy();
            digest.update((label.len() as u64).to_le_bytes());
            digest.update(label);
            digest.update((path.len() as u64).to_le_bytes());
            digest.update(path.as_bytes());
            digest.update(identity.device.to_le_bytes());
            digest.update(identity.inode.to_le_bytes());
            digest.update(identity.uid.to_le_bytes());
            digest.update(identity.mode.to_le_bytes());
            digest.update(identity.link_count.to_le_bytes());
            digest.update(identity.len.to_le_bytes());
            digest.update(identity.modified_seconds.to_le_bytes());
            digest.update(identity.modified_nanoseconds.to_le_bytes());
            digest.update(identity.changed_seconds.to_le_bytes());
            digest.update(identity.changed_nanoseconds.to_le_bytes());
            digest.update(identity.sha256);
        }
        format!("sha256:{:x}", digest.finalize())
    }
}

#[cfg(unix)]
fn strict_no_build_metadata_identity(
    path: &Path,
    metadata: &fs::Metadata,
    sha256: [u8; 32],
) -> StrictNoBuildArtifactIdentity {
    StrictNoBuildArtifactIdentity {
        path: path.to_path_buf(),
        device: metadata.dev(),
        inode: metadata.ino(),
        uid: metadata.uid(),
        mode: metadata.mode(),
        link_count: metadata.nlink(),
        len: metadata.len(),
        modified_seconds: metadata.mtime(),
        modified_nanoseconds: metadata.mtime_nsec(),
        changed_seconds: metadata.ctime(),
        changed_nanoseconds: metadata.ctime_nsec(),
        sha256,
    }
}

#[cfg(unix)]
fn strict_no_build_metadata_matches(
    expected: &StrictNoBuildArtifactIdentity,
    metadata: &fs::Metadata,
) -> bool {
    expected.device == metadata.dev()
        && expected.inode == metadata.ino()
        && expected.uid == metadata.uid()
        && expected.mode == metadata.mode()
        && expected.link_count == metadata.nlink()
        && expected.len == metadata.len()
        && expected.modified_seconds == metadata.mtime()
        && expected.modified_nanoseconds == metadata.mtime_nsec()
        && expected.changed_seconds == metadata.ctime()
        && expected.changed_nanoseconds == metadata.ctime_nsec()
}

#[cfg(unix)]
fn strict_no_build_fd_is_close_on_exec(fd: RawFd) -> io::Result<bool> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & libc::FD_CLOEXEC != 0)
}

#[cfg(unix)]
#[derive(Debug)]
struct OpenStrictNoBuildArtifact {
    file: fs::File,
    identity: StrictNoBuildArtifactIdentity,
}

#[cfg(unix)]
fn open_strict_no_build_artifact(
    path: &Path,
    label: &'static str,
) -> Result<OpenStrictNoBuildArtifact> {
    let path_before = fs::symlink_metadata(path).with_context(|| {
        format!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_MISSING: {label}={}",
            path.display()
        )
    })?;
    if !path_before.file_type().is_file() {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_TYPE_INVALID: {label}={}",
            path.display()
        );
    }
    if path_before.uid() != unsafe { libc::geteuid() }
        || path_before.nlink() != 1
        || path_before.mode() & 0o022 != 0
    {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_CUSTODY_INVALID: {label}={} uid={} euid={} nlink={} mode={:#o}",
            path.display(),
            path_before.uid(),
            unsafe { libc::geteuid() },
            path_before.nlink(),
            path_before.mode(),
        );
    }
    let before_identity = strict_no_build_metadata_identity(path, &path_before, [0u8; 32]);
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .with_context(|| {
            format!(
                "STRICT_NO_BUILD_AARCH64_ARTIFACT_OPEN_FAILED: {label}={}",
                path.display()
            )
        })?;
    if !strict_no_build_fd_is_close_on_exec(file.as_raw_fd())? {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_FD_NOT_CLOEXEC: {label}={}",
            path.display()
        );
    }
    let opened = file.metadata()?;
    if !strict_no_build_metadata_matches(&before_identity, &opened) {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_DURING_OPEN: {label}={}",
            path.display()
        );
    }
    if opened.len() == 0 {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_EMPTY: {label}={}",
            path.display()
        );
    }
    let mut digest = HostSha256::new("STRICT_NO_BUILD_AARCH64_ARTIFACT")?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read])?;
    }
    file.seek(SeekFrom::Start(0))?;
    let identity = strict_no_build_metadata_identity(path, &opened, digest.finalize()?);
    let opened_after = file.metadata()?;
    let path_after = fs::symlink_metadata(path)?;
    if !path_after.file_type().is_file()
        || !strict_no_build_metadata_matches(&identity, &opened_after)
        || !strict_no_build_metadata_matches(&identity, &path_after)
    {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_DURING_READ: {label}={}",
            path.display()
        );
    }
    Ok(OpenStrictNoBuildArtifact { file, identity })
}

#[cfg(not(unix))]
fn strict_no_build_artifact_identity(
    path: &Path,
    label: &'static str,
) -> Result<StrictNoBuildArtifactIdentity> {
    let path_metadata = fs::symlink_metadata(path).with_context(|| {
        format!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_MISSING: {label}={}",
            path.display()
        )
    })?;
    if !path_metadata.file_type().is_file() {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_TYPE_INVALID: {label}={}",
            path.display()
        );
    }
    let mut file = fs::File::open(path).with_context(|| {
        format!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_OPEN_FAILED: {label}={}",
            path.display()
        )
    })?;
    let before = file.metadata()?;
    if before.len() == 0 {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_EMPTY: {label}={}",
            path.display()
        );
    }
    let mut digest = HostSha256::new(label)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read])?;
    }
    let after = file.metadata()?;
    let path_after = fs::symlink_metadata(path)?;
    if !path_after.file_type().is_file()
        || before.len() != after.len()
        || before.modified()? != after.modified()?
        || after.len() != path_after.len()
        || after.modified()? != path_after.modified()?
    {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_DURING_READ: {label}={}",
            path.display()
        );
    }
    Ok(StrictNoBuildArtifactIdentity {
        path: path.to_path_buf(),
        device: 0,
        inode: 0,
        uid: 0,
        mode: 0,
        link_count: 0,
        len: after.len(),
        modified_seconds: after
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64,
        modified_nanoseconds: 0,
        changed_seconds: 0,
        changed_nanoseconds: 0,
        sha256: digest.finalize()?,
    })
}

#[cfg(all(unix, test))]
fn strict_no_build_artifact_identity(
    path: &Path,
    label: &'static str,
) -> Result<StrictNoBuildArtifactIdentity> {
    Ok(open_strict_no_build_artifact(path, label)?.identity)
}

#[cfg(any(not(unix), test))]
fn capture_strict_no_build_aarch64_artifacts_at(
    kernel_elf: &Path,
    uefi_image: &Path,
    raw_kernel_image: &Path,
) -> Result<StrictNoBuildAarch64ArtifactSnapshot> {
    let kernel_elf = strict_no_build_artifact_identity(kernel_elf, "kernel_elf")?;
    let uefi_image = strict_no_build_artifact_identity(uefi_image, "uefi_image")?;
    if (uefi_image.modified_seconds, uefi_image.modified_nanoseconds)
        < (kernel_elf.modified_seconds, kernel_elf.modified_nanoseconds)
    {
        bail!(
            "STRICT_NO_BUILD_AARCH64_UEFI_STALE: uefi={} kernel={}",
            uefi_image.path.display(),
            kernel_elf.path.display()
        );
    }
    if uefi_image.len != kernel_elf.len || uefi_image.sha256 != kernel_elf.sha256 {
        bail!(
            "STRICT_NO_BUILD_AARCH64_UEFI_MUTATED: uefi={} kernel={}",
            uefi_image.path.display(),
            kernel_elf.path.display()
        );
    }
    let raw_kernel_image = strict_no_build_artifact_identity(raw_kernel_image, "raw_kernel_image")?;
    if (
        raw_kernel_image.modified_seconds,
        raw_kernel_image.modified_nanoseconds,
    ) < (uefi_image.modified_seconds, uefi_image.modified_nanoseconds)
    {
        bail!(
            "STRICT_NO_BUILD_AARCH64_RAW_IMAGE_STALE: raw={} uefi={}",
            raw_kernel_image.path.display(),
            uefi_image.path.display()
        );
    }
    Ok(StrictNoBuildAarch64ArtifactSnapshot {
        guest_build: false,
        kernel_elf,
        uefi_image,
        raw_kernel_image,
    })
}

// The current debug kernel embeds large guest payloads. Keep a fixed 512 MiB
// post-image floor below the reserved dev-hotload capsule at the top of the
// canonical 2 GiB direct-QEMU RAM window while allowing the verified load
// projection (currently just over 1 GiB).
const STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES: u64 = 2048 * 1024 * 1024;
const STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES: u64 = 512 * 1024 * 1024;
const STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES: u64 = abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
    - STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS
    - STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES;
const STRICT_NO_BUILD_AARCH64_MAX_PT_LOAD_MEMORY_END: u64 =
    abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
        - STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES;
const STRICT_NO_BUILD_AARCH64_MAX_ALLOC_SECTIONS: usize = 4096;

#[derive(Clone, Copy, Debug)]
struct StrictNoBuildAarch64LoadSegment {
    file_offset: u64,
    virtual_address: u64,
    file_size: u64,
}

#[derive(Clone, Copy, Debug)]
struct StrictNoBuildAarch64ProjectedSection<'data> {
    address: u64,
    data: &'data [u8],
    index: usize,
}

#[cfg(unix)]
fn revalidate_open_strict_no_build_artifact(
    artifact: &OpenStrictNoBuildArtifact,
    label: &'static str,
) -> Result<()> {
    let opened = artifact.file.metadata()?;
    let path_metadata = fs::symlink_metadata(&artifact.identity.path)?;
    if !path_metadata.file_type().is_file()
        || !strict_no_build_metadata_matches(&artifact.identity, &opened)
        || !strict_no_build_metadata_matches(&artifact.identity, &path_metadata)
    {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_AFTER_VERIFY: {label}={}",
            artifact.identity.path.display()
        );
    }
    Ok(())
}

fn ensure_raw_kernel_image(elf: &Path) -> Result<PathBuf> {
    let raw = out_paths::resolve_images_dir().join("uefi-aarch64.bin");
    if raw.is_file() && verify_strict_no_build_aarch64_raw_projection(elf, &raw).is_ok() {
        return Ok(raw);
    }
    build_aarch64_raw_kernel_image(elf)
}

fn verify_strict_no_build_aarch64_raw_projection_files(
    uefi_image: &Path,
    uefi_file: &mut fs::File,
    _raw_kernel_image: &Path,
    raw_kernel_file: &mut fs::File,
) -> Result<()> {
    let uefi_len = uefi_file.metadata()?.len();
    if uefi_len == 0 || uefi_len > STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES {
        bail!(
            "STRICT_NO_BUILD_AARCH64_ELF_SIZE_INVALID: path={} size={uefi_len}",
            uefi_image.display()
        );
    }
    uefi_file.seek(SeekFrom::Start(0))?;
    let mut elf_bytes = Vec::with_capacity(usize::try_from(uefi_len)?);
    uefi_file.read_to_end(&mut elf_bytes).with_context(|| {
        format!(
            "STRICT_NO_BUILD_AARCH64_ELF_READ_FAILED: {}",
            uefi_image.display()
        )
    })?;
    uefi_file.seek(SeekFrom::Start(0))?;
    let object_file = object::File::parse(elf_bytes.as_slice())
        .context("STRICT_NO_BUILD_AARCH64_ELF_PARSE_FAILED")?;
    if object_file.format() != BinaryFormat::Elf
        || object_file.architecture() != Architecture::Aarch64
        || object_file.endianness() != Endianness::Little
        || !object_file.is_64()
        || object_file.kind() != ObjectKind::Executable
    {
        bail!("STRICT_NO_BUILD_AARCH64_ELF_CONTRACT_INVALID");
    }
    let elf_file = ElfFile64::<Endianness>::parse(elf_bytes.as_slice())
        .context("STRICT_NO_BUILD_AARCH64_ELF64_PARSE_FAILED")?;
    let endian = elf_file.endian();
    let mut load_segments = Vec::new();
    for segment in elf_file.elf_program_headers() {
        if segment.p_type(endian) != elf::PT_LOAD {
            continue;
        }
        let file_offset: u64 = segment.p_offset(endian).into();
        let virtual_address: u64 = segment.p_vaddr(endian).into();
        let physical_address: u64 = segment.p_paddr(endian).into();
        let file_size: u64 = segment.p_filesz(endian).into();
        let memory_size: u64 = segment.p_memsz(endian).into();
        let memory_end = virtual_address
            .checked_add(memory_size)
            .context("STRICT_NO_BUILD_AARCH64_PT_LOAD_MEMORY_RANGE_OVERFLOW")?;
        if physical_address != virtual_address
            || file_size > memory_size
            || file_offset.checked_add(file_size).is_none()
            || virtual_address.checked_add(file_size).is_none()
            || file_offset + file_size > elf_bytes.len() as u64
        {
            bail!("STRICT_NO_BUILD_AARCH64_PT_LOAD_LAYOUT_UNSUPPORTED");
        }
        if virtual_address < abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_END
            && memory_end > abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
        {
            bail!("STRICT_NO_BUILD_AARCH64_PT_LOAD_DEV_HOTLOAD_OVERLAP");
        }
        if memory_end > STRICT_NO_BUILD_AARCH64_MAX_PT_LOAD_MEMORY_END {
            bail!("STRICT_NO_BUILD_AARCH64_PT_LOAD_POST_IMAGE_HEADROOM_INSUFFICIENT");
        }
        load_segments.push(StrictNoBuildAarch64LoadSegment {
            file_offset,
            virtual_address,
            file_size,
        });
    }
    if load_segments.is_empty() {
        bail!("STRICT_NO_BUILD_AARCH64_PT_LOAD_MISSING");
    }

    let mut sections = Vec::new();
    for section in object_file.sections() {
        let SectionFlags::Elf { sh_flags } = section.flags() else {
            bail!("STRICT_NO_BUILD_AARCH64_SECTION_FLAGS_INVALID");
        };
        if sh_flags & u64::from(elf::SHF_ALLOC) == 0 || section.size() == 0 {
            continue;
        }
        let Some((section_file_offset, section_file_size)) = section.file_range() else {
            // SHT_NOBITS has no bytes in objcopy -O binary and is intentionally omitted.
            continue;
        };
        if sections.len() >= STRICT_NO_BUILD_AARCH64_MAX_ALLOC_SECTIONS {
            bail!("STRICT_NO_BUILD_AARCH64_ALLOC_SECTION_LIMIT_EXCEEDED");
        }
        let section_address = section.address();
        let section_end = section_address
            .checked_add(section.size())
            .context("STRICT_NO_BUILD_AARCH64_SECTION_ADDRESS_OVERFLOW")?;
        let section_file_end = section_file_offset
            .checked_add(section_file_size)
            .context("STRICT_NO_BUILD_AARCH64_SECTION_FILE_RANGE_OVERFLOW")?;
        if section_file_size != section.size() || section_file_end > elf_bytes.len() as u64 {
            bail!("STRICT_NO_BUILD_AARCH64_SECTION_FILE_RANGE_INVALID");
        }
        let mut owner = None;
        for segment in &load_segments {
            let segment_address_end = segment.virtual_address + segment.file_size;
            if section_address < segment.virtual_address || section_end > segment_address_end {
                continue;
            }
            let expected_file_offset = segment
                .file_offset
                .checked_add(section_address - segment.virtual_address)
                .context("STRICT_NO_BUILD_AARCH64_SECTION_MAPPING_OVERFLOW")?;
            if expected_file_offset != section_file_offset {
                continue;
            }
            if owner.replace(segment).is_some() {
                bail!("STRICT_NO_BUILD_AARCH64_SECTION_HAS_MULTIPLE_PT_LOAD_OWNERS");
            }
        }
        if owner.is_none() {
            bail!("STRICT_NO_BUILD_AARCH64_SECTION_OUTSIDE_PT_LOAD");
        }
        let data = section
            .data()
            .context("STRICT_NO_BUILD_AARCH64_SECTION_DATA_INVALID")?;
        if data.len() as u64 != section.size() {
            bail!("STRICT_NO_BUILD_AARCH64_SECTION_DATA_SIZE_INVALID");
        }
        sections.push(StrictNoBuildAarch64ProjectedSection {
            address: section_address,
            data,
            index: section.index().0,
        });
    }
    if sections.is_empty() {
        bail!("STRICT_NO_BUILD_AARCH64_ALLOC_SECTION_MISSING");
    }
    sections.sort_unstable_by_key(|section| (section.address, section.index));
    let base_address = sections[0].address;
    let mut previous_end = base_address;
    for section in &sections {
        if section.address < previous_end {
            bail!("STRICT_NO_BUILD_AARCH64_ALLOC_SECTION_OVERLAP");
        }
        previous_end = section
            .address
            .checked_add(section.data.len() as u64)
            .context("STRICT_NO_BUILD_AARCH64_PROJECTED_RANGE_OVERFLOW")?;
    }
    let section_bytes = previous_end
        .checked_sub(base_address)
        .context("STRICT_NO_BUILD_AARCH64_PROJECTED_RANGE_INVALID")?;
    let archive = crate::util::boot_archive::RawArchive::from_elf(&object_file)?;
    let expected_raw_len =
        archive.map_or(section_bytes, |extent| extent.offset + extent.contract.len);
    if expected_raw_len == 0 || expected_raw_len > STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES {
        bail!("STRICT_NO_BUILD_AARCH64_PROJECTED_SIZE_INVALID");
    }
    let raw_len = raw_kernel_file.metadata()?.len();
    if raw_len < expected_raw_len {
        bail!(
            "STRICT_NO_BUILD_AARCH64_RAW_IMAGE_TRUNCATED: expected={expected_raw_len} actual={raw_len}"
        );
    }
    if raw_len > expected_raw_len {
        bail!(
            "STRICT_NO_BUILD_AARCH64_RAW_IMAGE_EXTRA_BYTES: expected={expected_raw_len} actual={raw_len}"
        );
    }

    raw_kernel_file.seek(SeekFrom::Start(0))?;
    {
        let mut raw = BufReader::new(&mut *raw_kernel_file);
        let mut raw_offset = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        for section in sections {
            let section_offset = section.address - base_address;
            read_raw_zero_gap(&mut raw, section_offset - raw_offset, &mut buffer)?;
            raw_offset = section_offset;
            for expected in section.data.chunks(buffer.len()) {
                raw.read_exact(&mut buffer[..expected.len()])
                    .map_err(|error| {
                        anyhow::anyhow!(
                            "STRICT_NO_BUILD_AARCH64_RAW_IMAGE_TRUNCATED_IN_SECTION: {error}"
                        )
                    })?;
                if buffer[..expected.len()] != expected[..] {
                    bail!("STRICT_NO_BUILD_AARCH64_RAW_IMAGE_SECTION_BYTES_MISMATCH");
                }
                raw_offset += expected.len() as u64;
            }
        }
        if let Some(extent) = archive {
            read_raw_zero_gap(&mut raw, extent.offset - raw_offset, &mut buffer)?;
            let mut hash = HostSha256::new("STRICT_NO_BUILD_AARCH64_BOOT_ARCHIVE")?;
            let mut remaining = extent.contract.len;
            while remaining != 0 {
                let take = remaining.min(buffer.len() as u64) as usize;
                raw.read_exact(&mut buffer[..take])?;
                hash.update(&buffer[..take])?;
                remaining -= take as u64;
            }
            if hash.finalize()? != extent.contract.sha256 {
                bail!("STRICT_NO_BUILD_AARCH64_BOOT_ARCHIVE_DIGEST_MISMATCH");
            }
            raw_offset = extent.offset + extent.contract.len;
        }
        if raw_offset != expected_raw_len {
            bail!("STRICT_NO_BUILD_AARCH64_RAW_IMAGE_LENGTH_MISMATCH");
        }
        let mut trailing = [0u8; 1];
        if raw.read(&mut trailing)? != 0 {
            bail!("STRICT_NO_BUILD_AARCH64_RAW_IMAGE_EXTRA_BYTES");
        }
    }
    raw_kernel_file.seek(SeekFrom::Start(0))?;
    Ok(())
}

fn read_raw_zero_gap(raw: &mut impl Read, mut gap: u64, buffer: &mut [u8]) -> Result<()> {
    while gap != 0 {
        let take = gap.min(buffer.len() as u64) as usize;
        raw.read_exact(&mut buffer[..take]).map_err(|error| {
            anyhow::anyhow!("STRICT_NO_BUILD_AARCH64_RAW_IMAGE_TRUNCATED_IN_GAP: {error}")
        })?;
        if buffer[..take].iter().any(|byte| *byte != 0) {
            bail!("STRICT_NO_BUILD_AARCH64_RAW_IMAGE_NONZERO_GAP");
        }
        gap -= take as u64;
    }
    Ok(())
}

pub(crate) fn verify_strict_no_build_aarch64_raw_projection(
    uefi_image: &Path,
    raw_kernel_image: &Path,
) -> Result<([u8; 32], [u8; 32])> {
    #[cfg(unix)]
    {
        let mut uefi = open_strict_no_build_artifact(uefi_image, "uefi_image")?;
        let mut raw = open_strict_no_build_artifact(raw_kernel_image, "raw_kernel_image")?;
        verify_strict_no_build_aarch64_raw_projection_files(
            uefi_image,
            &mut uefi.file,
            raw_kernel_image,
            &mut raw.file,
        )?;
        revalidate_open_strict_no_build_artifact(&uefi, "uefi_image")?;
        revalidate_open_strict_no_build_artifact(&raw, "raw_kernel_image")?;
        return Ok((uefi.identity.sha256, raw.identity.sha256));
    }
    #[cfg(not(unix))]
    {
        let uefi_before = strict_no_build_artifact_identity(uefi_image, "uefi_image")?;
        let raw_before = strict_no_build_artifact_identity(raw_kernel_image, "raw_kernel_image")?;
        let mut uefi = fs::File::open(uefi_image)?;
        let mut raw = fs::File::open(raw_kernel_image)?;
        verify_strict_no_build_aarch64_raw_projection_files(
            uefi_image,
            &mut uefi,
            raw_kernel_image,
            &mut raw,
        )?;
        if uefi_before != strict_no_build_artifact_identity(uefi_image, "uefi_image")?
            || raw_before
                != strict_no_build_artifact_identity(raw_kernel_image, "raw_kernel_image")?
        {
            bail!("STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_DURING_PROJECTION_VERIFY");
        }
        Ok((uefi_before.sha256, raw_before.sha256))
    }
}

#[cfg(unix)]
fn open_verified_strict_no_build_aarch64_artifacts_at(
    kernel_elf: &Path,
    uefi_image: &Path,
    raw_kernel_image: &Path,
) -> Result<(StrictNoBuildAarch64ArtifactSnapshot, fs::File, fs::File)> {
    let kernel = open_strict_no_build_artifact(kernel_elf, "kernel_elf")?;
    let mut uefi = open_strict_no_build_artifact(uefi_image, "uefi_image")?;
    let mut raw = open_strict_no_build_artifact(raw_kernel_image, "raw_kernel_image")?;
    if (
        uefi.identity.modified_seconds,
        uefi.identity.modified_nanoseconds,
    ) < (
        kernel.identity.modified_seconds,
        kernel.identity.modified_nanoseconds,
    ) {
        bail!(
            "STRICT_NO_BUILD_AARCH64_UEFI_STALE: uefi={} kernel={}",
            uefi.identity.path.display(),
            kernel.identity.path.display()
        );
    }
    if uefi.identity.len != kernel.identity.len || uefi.identity.sha256 != kernel.identity.sha256 {
        bail!(
            "STRICT_NO_BUILD_AARCH64_UEFI_MUTATED: uefi={} kernel={}",
            uefi.identity.path.display(),
            kernel.identity.path.display()
        );
    }
    if (
        raw.identity.modified_seconds,
        raw.identity.modified_nanoseconds,
    ) < (
        uefi.identity.modified_seconds,
        uefi.identity.modified_nanoseconds,
    ) {
        bail!(
            "STRICT_NO_BUILD_AARCH64_RAW_IMAGE_STALE: raw={} uefi={}",
            raw.identity.path.display(),
            uefi.identity.path.display()
        );
    }
    verify_strict_no_build_aarch64_raw_projection_files(
        uefi_image,
        &mut uefi.file,
        raw_kernel_image,
        &mut raw.file,
    )?;
    revalidate_open_strict_no_build_artifact(&kernel, "kernel_elf")?;
    revalidate_open_strict_no_build_artifact(&uefi, "uefi_image")?;
    revalidate_open_strict_no_build_artifact(&raw, "raw_kernel_image")?;
    let snapshot = StrictNoBuildAarch64ArtifactSnapshot {
        guest_build: false,
        kernel_elf: kernel.identity,
        uefi_image: uefi.identity,
        raw_kernel_image: raw.identity,
    };
    Ok((snapshot, raw.file, kernel.file))
}

fn capture_verified_strict_no_build_aarch64_artifacts_at(
    kernel_elf: &Path,
    uefi_image: &Path,
    raw_kernel_image: &Path,
) -> Result<StrictNoBuildAarch64ArtifactSnapshot> {
    #[cfg(unix)]
    {
        return open_verified_strict_no_build_aarch64_artifacts_at(
            kernel_elf,
            uefi_image,
            raw_kernel_image,
        )
        .map(|(snapshot, _raw_file, _kernel_file)| snapshot);
    }
    #[cfg(not(unix))]
    {
        let before =
            capture_strict_no_build_aarch64_artifacts_at(kernel_elf, uefi_image, raw_kernel_image)?;
        verify_strict_no_build_aarch64_raw_projection(uefi_image, raw_kernel_image)?;
        let after =
            capture_strict_no_build_aarch64_artifacts_at(kernel_elf, uefi_image, raw_kernel_image)?;
        if before != after {
            bail!("STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_DURING_PROJECTION_VERIFY");
        }
        Ok(after)
    }
}

#[cfg(test)]
pub(crate) mod strict_no_build_raw_projection_tests {
    use super::{
        STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
        STRICT_NO_BUILD_AARCH64_MAX_PT_LOAD_MEMORY_END, STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES,
        STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES, STRICT_NO_BUILD_AARCH64_RAM_BASE,
        STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
        capture_verified_strict_no_build_aarch64_artifacts_at,
        verify_strict_no_build_aarch64_raw_projection,
    };
    use std::fs::{self, File, FileTimes};
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    const TEXT_OFFSET: usize = 0x100;
    const DATA_OFFSET: usize = 0x110;
    const PROGRAM_HEADER_OFFSET: usize = 0x40;

    fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_section_header(
        bytes: &mut [u8],
        offset: usize,
        name: u32,
        section_type: u32,
        flags: u64,
        address: u64,
        file_offset: u64,
        size: u64,
        alignment: u64,
    ) {
        put_u32(bytes, offset, name);
        put_u32(bytes, offset + 4, section_type);
        put_u64(bytes, offset + 8, flags);
        put_u64(bytes, offset + 16, address);
        put_u64(bytes, offset + 24, file_offset);
        put_u64(bytes, offset + 32, size);
        put_u64(bytes, offset + 48, alignment);
    }

    pub(crate) fn synthetic_aarch64_elf() -> (Vec<u8>, Vec<u8>) {
        const BASE: u64 = 0x0040_0000;
        const SECTION_HEADER_OFFSET: usize = 0x200;
        const SECTION_HEADER_SIZE: usize = 64;
        const SECTION_COUNT: usize = 4;
        const SHSTRTAB_OFFSET: usize = 0x180;
        let mut elf = vec![0u8; SECTION_HEADER_OFFSET + SECTION_HEADER_SIZE * SECTION_COUNT];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = object::elf::ELFCLASS64;
        elf[5] = object::elf::ELFDATA2LSB;
        elf[6] = 1;
        put_u16(&mut elf, 16, object::elf::ET_EXEC);
        put_u16(&mut elf, 18, object::elf::EM_AARCH64);
        put_u32(&mut elf, 20, 1);
        put_u64(&mut elf, 24, BASE);
        put_u64(&mut elf, 32, PROGRAM_HEADER_OFFSET as u64);
        put_u64(&mut elf, 40, SECTION_HEADER_OFFSET as u64);
        put_u16(&mut elf, 52, 64);
        put_u16(&mut elf, 54, 56);
        put_u16(&mut elf, 56, 1);
        put_u16(&mut elf, 58, SECTION_HEADER_SIZE as u16);
        put_u16(&mut elf, 60, SECTION_COUNT as u16);
        put_u16(&mut elf, 62, 3);

        put_u32(&mut elf, PROGRAM_HEADER_OFFSET, object::elf::PT_LOAD);
        put_u32(&mut elf, PROGRAM_HEADER_OFFSET + 4, 5);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 8, TEXT_OFFSET as u64);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 16, BASE);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 24, BASE);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 32, 0x14);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 40, 0x14);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 48, 1);

        elf[TEXT_OFFSET..TEXT_OFFSET + 4].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        elf[DATA_OFFSET..DATA_OFFSET + 4].copy_from_slice(&[1, 2, 3, 4]);
        let names = b"\0.text\0.data\0.shstrtab\0";
        elf[SHSTRTAB_OFFSET..SHSTRTAB_OFFSET + names.len()].copy_from_slice(names);
        put_section_header(
            &mut elf,
            SECTION_HEADER_OFFSET + SECTION_HEADER_SIZE,
            1,
            object::elf::SHT_PROGBITS,
            u64::from(object::elf::SHF_ALLOC | object::elf::SHF_EXECINSTR),
            BASE,
            TEXT_OFFSET as u64,
            4,
            4,
        );
        put_section_header(
            &mut elf,
            SECTION_HEADER_OFFSET + SECTION_HEADER_SIZE * 2,
            7,
            object::elf::SHT_PROGBITS,
            u64::from(object::elf::SHF_ALLOC | object::elf::SHF_WRITE),
            BASE + 0x10,
            DATA_OFFSET as u64,
            4,
            4,
        );
        put_section_header(
            &mut elf,
            SECTION_HEADER_OFFSET + SECTION_HEADER_SIZE * 3,
            13,
            object::elf::SHT_STRTAB,
            0,
            0,
            SHSTRTAB_OFFSET as u64,
            names.len() as u64,
            1,
        );

        let mut raw = vec![0u8; 0x14];
        raw[..4].copy_from_slice(&elf[TEXT_OFFSET..TEXT_OFFSET + 4]);
        raw[0x10..0x14].copy_from_slice(&elf[DATA_OFFSET..DATA_OFFSET + 4]);
        (elf, raw)
    }

    #[test]
    fn archive_projection_requires_exact_bytes_and_read_only_reservation() -> anyhow::Result<()> {
        use abi::boot_archive::{CONTRACT_SECTION, ExtentV1, INPUT_SECTION};
        use object::elf::{PF_R, PF_W, PT_LOAD, SHF_ALLOC, SHT_NOBITS, SHT_PROGBITS};

        const BASE: u64 = 0x0040_0000;
        const STRINGS: usize = 0x180;
        const SECTIONS: usize = 0x200;
        const DESCRIPTOR: usize = 0x120;
        const ARCHIVE_START: u64 = 0x1000;
        const ARCHIVE: &[u8] = b"linux-compat CPIO bytes";
        let (mut elf, mut raw) = synthetic_aarch64_elf();
        elf.resize(SECTIONS + 6 * 64, 0);
        put_u16(&mut elf, 56, 2);
        put_u16(&mut elf, 60, 6);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 32, 0x50);
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 40, 0x50);

        let reserved = PROGRAM_HEADER_OFFSET + 56;
        put_u32(&mut elf, reserved, PT_LOAD);
        put_u32(&mut elf, reserved + 4, PF_R);
        put_u64(&mut elf, reserved + 16, BASE + ARCHIVE_START);
        put_u64(&mut elf, reserved + 24, BASE + ARCHIVE_START);
        put_u64(&mut elf, reserved + 40, ARCHIVE.len() as u64);
        put_u64(&mut elf, reserved + 48, 1);

        let mut names = b"\0.text\0.data\0.shstrtab\0".to_vec();
        let desc_name = names.len() as u32;
        names.extend_from_slice(CONTRACT_SECTION.as_bytes());
        names.push(0);
        let input_name = names.len() as u32;
        names.extend_from_slice(INPUT_SECTION.as_bytes());
        names.push(0);
        elf[STRINGS..STRINGS + names.len()].copy_from_slice(&names);
        put_u64(&mut elf, SECTIONS + 3 * 64 + 32, names.len() as u64);
        let descriptor = ExtentV1 {
            len: ARCHIVE.len() as u64,
            sha256: {
                use sha2::{Digest, Sha256};
                Sha256::digest(ARCHIVE).into()
            },
        }
        .encode();
        elf[DESCRIPTOR..DESCRIPTOR + descriptor.len()].copy_from_slice(&descriptor);
        put_section_header(
            &mut elf,
            SECTIONS + 4 * 64,
            desc_name,
            SHT_PROGBITS,
            u64::from(SHF_ALLOC),
            BASE + 0x20,
            DESCRIPTOR as u64,
            descriptor.len() as u64,
            1,
        );
        put_section_header(
            &mut elf,
            SECTIONS + 5 * 64,
            input_name,
            SHT_NOBITS,
            u64::from(SHF_ALLOC),
            BASE + ARCHIVE_START,
            0,
            ARCHIVE.len() as u64,
            4096,
        );

        let directory = tempfile::tempdir()?;
        let kernel = directory.path().join("kernel");
        let image = directory.path().join("boot.bin");
        let archive = directory.path().join("linux-compat.cpio");
        fs::write(&kernel, &elf)?;
        fs::write(&archive, ARCHIVE)?;
        raw.resize(0x20, 0);
        raw.extend_from_slice(&descriptor);
        fs::write(&image, &raw)?;
        assert!(verify_strict_no_build_aarch64_raw_projection(&kernel, &image).is_err());
        crate::util::boot_archive::from_path(&kernel)?
            .unwrap()
            .stage(&image, &archive)?;
        verify_strict_no_build_aarch64_raw_projection(&kernel, &image)?;

        let mut packed = fs::read(&image)?;
        packed[ARCHIVE_START as usize] ^= 1;
        fs::write(&image, &packed)?;
        assert!(
            format!(
                "{:#}",
                verify_strict_no_build_aarch64_raw_projection(&kernel, &image).unwrap_err()
            )
            .contains("BOOT_ARCHIVE_DIGEST_MISMATCH")
        );
        packed[ARCHIVE_START as usize] ^= 1;
        fs::write(&image, &packed)?;
        put_u32(&mut elf, reserved + 4, PF_R | PF_W);
        fs::write(&kernel, &elf)?;
        assert!(
            format!(
                "{:#}",
                verify_strict_no_build_aarch64_raw_projection(&kernel, &image).unwrap_err()
            )
            .contains("BOOT_ARCHIVE_RESERVED_LOAD_INVALID")
        );
        Ok(())
    }

    fn write_artifact(path: &Path, bytes: &[u8], modified_secs: u64) {
        fs::write(path, bytes).expect("write artifact");
        File::options()
            .write(true)
            .open(path)
            .expect("open artifact")
            .set_times(
                FileTimes::new()
                    .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(modified_secs)),
            )
            .expect("set artifact time");
    }

    #[test]
    fn valid_synthetic_objcopy_projection_is_accepted() {
        let temp = tempfile::tempdir().expect("tempdir");
        let kernel = temp.path().join("kagiroi_kernel");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw_path = temp.path().join("uefi-aarch64.bin");
        let (elf, raw) = synthetic_aarch64_elf();
        write_artifact(&kernel, &elf, 100);
        write_artifact(&uefi, &elf, 200);
        write_artifact(&raw_path, &raw, 300);

        capture_verified_strict_no_build_aarch64_artifacts_at(&kernel, &uefi, &raw_path)
            .expect("exact projection");
    }

    #[test]
    fn raw_projection_cap_preserves_direct_qemu_ram_headroom() {
        assert_eq!(
            STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS
                + STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES
                + STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES,
            abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
        );
        assert_eq!(
            STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES
                - (abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
                    - STRICT_NO_BUILD_AARCH64_RAM_BASE),
            abi::dev_hotload::DEV_HOTLOAD_AARCH64_MAX_BYTES
        );
        assert_eq!(
            STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES,
            512 * 1024 * 1024
        );
        assert_eq!(
            STRICT_NO_BUILD_AARCH64_MAX_PT_LOAD_MEMORY_END
                + STRICT_NO_BUILD_AARCH64_MIN_POST_IMAGE_HEADROOM_BYTES,
            abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE
        );
    }

    #[test]
    fn arbitrary_newer_raw_and_section_byte_mutation_are_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw_path = temp.path().join("uefi-aarch64.bin");
        let (elf, raw) = synthetic_aarch64_elf();
        fs::write(&uefi, &elf).expect("write elf");
        fs::write(&raw_path, vec![0x5a; raw.len()]).expect("write arbitrary raw");
        let arbitrary = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("arbitrary raw must fail");
        assert!(
            arbitrary
                .to_string()
                .contains("RAW_IMAGE_SECTION_BYTES_MISMATCH")
        );

        let mut mutated = raw;
        mutated[1] ^= 0xff;
        fs::write(&raw_path, mutated).expect("write mutated raw");
        let mutation = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("section byte mutation must fail");
        assert!(
            mutation
                .to_string()
                .contains("RAW_IMAGE_SECTION_BYTES_MISMATCH")
        );
    }

    #[test]
    fn nonzero_gap_truncation_and_extra_bytes_are_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw_path = temp.path().join("uefi-aarch64.bin");
        let (elf, raw) = synthetic_aarch64_elf();
        fs::write(&uefi, &elf).expect("write elf");

        let mut nonzero_gap = raw.clone();
        nonzero_gap[7] = 1;
        fs::write(&raw_path, nonzero_gap).expect("write nonzero gap");
        let gap = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("nonzero gap must fail");
        assert!(gap.to_string().contains("RAW_IMAGE_NONZERO_GAP"));

        fs::write(&raw_path, &raw[..raw.len() - 1]).expect("write truncated raw");
        let truncated = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("truncated raw must fail");
        assert!(truncated.to_string().contains("RAW_IMAGE_TRUNCATED"));

        let mut extra = raw;
        extra.push(0);
        fs::write(&raw_path, extra).expect("write raw with extra byte");
        let trailing = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("extra raw byte must fail");
        assert!(trailing.to_string().contains("RAW_IMAGE_EXTRA_BYTES"));
    }

    #[test]
    fn differing_pt_load_physical_address_is_unsupported() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw_path = temp.path().join("uefi-aarch64.bin");
        let (mut elf, raw) = synthetic_aarch64_elf();
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 24, 0x0040_1000);
        fs::write(&uefi, elf).expect("write unsupported elf");
        fs::write(&raw_path, raw).expect("write raw");

        let error = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("p_paddr != p_vaddr must fail");
        assert!(error.to_string().contains("PT_LOAD_LAYOUT_UNSUPPORTED"));
    }

    #[test]
    fn pt_load_memory_range_overlapping_dev_hotload_capsule_is_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw_path = temp.path().join("uefi-aarch64.bin");
        let (mut elf, raw) = synthetic_aarch64_elf();
        let memory_size = abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE - 0x0040_0000 + 1;
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 40, memory_size);
        fs::write(&uefi, elf).expect("write overlapping elf");
        fs::write(&raw_path, raw).expect("write raw");

        let error = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("PT_LOAD memory range overlapping dev-hotload must fail");
        assert!(error.to_string().contains("PT_LOAD_DEV_HOTLOAD_OVERLAP"));
    }

    #[test]
    fn pt_load_bss_growth_cannot_consume_post_image_headroom() {
        let temp = tempfile::tempdir().expect("tempdir");
        let uefi = temp.path().join("uefi-aarch64.img");
        let raw_path = temp.path().join("uefi-aarch64.bin");
        let (mut elf, raw) = synthetic_aarch64_elf();
        let memory_size = STRICT_NO_BUILD_AARCH64_MAX_PT_LOAD_MEMORY_END - 0x0040_0000 + 1;
        put_u64(&mut elf, PROGRAM_HEADER_OFFSET + 40, memory_size);
        fs::write(&uefi, elf).expect("write headroom-consuming elf");
        fs::write(&raw_path, raw).expect("write raw");

        let error = verify_strict_no_build_aarch64_raw_projection(&uefi, &raw_path)
            .expect_err("PT_LOAD BSS growth consuming headroom must fail");
        assert!(
            error
                .to_string()
                .contains("PT_LOAD_POST_IMAGE_HEADROOM_INSUFFICIENT")
        );
    }
}

#[cfg(test)]
fn validate_strict_no_build_aarch64_artifacts_at(
    expected: &StrictNoBuildAarch64ArtifactSnapshot,
    kernel_elf: &Path,
    uefi_image: &Path,
    raw_kernel_image: &Path,
) -> Result<StrictNoBuildAarch64ArtifactSnapshot> {
    let observed =
        capture_strict_no_build_aarch64_artifacts_at(kernel_elf, uefi_image, raw_kernel_image)?;
    if &observed != expected {
        bail!("STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_AFTER_PREFLIGHT");
    }
    Ok(observed)
}

pub fn capture_strict_no_build_aarch64_artifacts(
    arch: TargetArch,
    release: bool,
) -> Result<StrictNoBuildAarch64ArtifactSnapshot> {
    if arch != TargetArch::Aarch64 || release {
        bail!("STRICT_NO_BUILD_AARCH64_CONTRACT_INVALID");
    }
    let profile = cargo_profile_dir(release);
    let kernel_elf = out_paths::resolve_cargo_target_dir()
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel");
    let uefi_image = out_paths::out_uefi_path(arch);
    let raw_kernel_image = out_paths::resolve_images_dir().join("uefi-aarch64.bin");
    capture_verified_strict_no_build_aarch64_artifacts_at(
        &kernel_elf,
        &uefi_image,
        &raw_kernel_image,
    )
}

#[derive(Debug)]
struct StrictNoBuildAarch64ValidatedArtifacts {
    snapshot: StrictNoBuildAarch64ArtifactSnapshot,
    #[cfg(unix)]
    raw_kernel_file: fs::File,
    #[cfg(unix)]
    loader_address: u64,
    #[cfg(unix)]
    initial_export_authority: Option<initial_export_authority::InitialExportAuthorityElfV1>,
}

/// Constructed only after reading the terminal Task's guest build record.
pub(crate) fn capture_guest_boot_artifacts(
    directory: &Path,
    elf_sha: &str,
    raw_sha: &str,
) -> Result<StrictNoBuildAarch64ArtifactSnapshot> {
    let elf = directory.join("kagiroi_kernel.elf");
    let raw = directory.join("uefi-aarch64.bin");
    let mut snapshot = capture_verified_strict_no_build_aarch64_artifacts_at(&elf, &elf, &raw)?;
    anyhow::ensure!(
        snapshot.kernel_sha256() == elf_sha
            && hex::encode(snapshot.raw_kernel_image.sha256) == raw_sha,
        "GUEST_BOOT_TASK_BYTES_MISMATCH"
    );
    snapshot.guest_build = true;
    Ok(snapshot)
}

fn validate_strict_no_build_aarch64_artifacts(
    expected: &StrictNoBuildAarch64ArtifactSnapshot,
    arch: TargetArch,
    release: bool,
) -> Result<StrictNoBuildAarch64ValidatedArtifacts> {
    if arch != TargetArch::Aarch64 || release {
        bail!("STRICT_NO_BUILD_AARCH64_CONTRACT_INVALID");
    }
    let (kernel_elf, uefi_image, raw_kernel_image) = if expected.guest_build {
        (
            expected.kernel_elf.path.clone(),
            expected.uefi_image.path.clone(),
            expected.raw_kernel_image.path.clone(),
        )
    } else {
        let kernel = out_paths::resolve_cargo_target_dir()
            .join(arch.kernel_target())
            .join(cargo_profile_dir(release))
            .join("kagiroi_kernel");
        (
            kernel,
            out_paths::out_uefi_path(arch),
            out_paths::resolve_images_dir().join("uefi-aarch64.bin"),
        )
    };
    #[cfg(unix)]
    {
        let (mut observed, raw_kernel_file, mut kernel_file) =
            open_verified_strict_no_build_aarch64_artifacts_at(
                &kernel_elf,
                &uefi_image,
                &raw_kernel_image,
            )?;
        observed.guest_build = expected.guest_build;
        if &observed != expected {
            bail!("STRICT_NO_BUILD_AARCH64_ARTIFACT_CHANGED_AFTER_PREFLIGHT");
        }
        let (loader_address, initial_export_authority) =
            resolve_strict_spec_hash_loader_addr_from_verified_file(
                &mut kernel_file,
                &observed.kernel_elf,
            )?;
        return Ok(StrictNoBuildAarch64ValidatedArtifacts {
            snapshot: observed,
            raw_kernel_file,
            loader_address,
            initial_export_authority,
        });
    }
    #[cfg(not(unix))]
    {
        let _ = (expected, kernel_elf, uefi_image, raw_kernel_image);
        bail!("STRICT_NO_BUILD_AARCH64_EXACT_FD_UNSUPPORTED_HOST")
    }
}

#[cfg(unix)]
const STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD: RawFd = 194;

const STRICT_NO_BUILD_AARCH64_RAM_BASE: u64 = 0x4000_0000;
const STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS: u64 = 0x4008_0000;

#[cfg(unix)]
fn strict_no_build_fstat_identity_matches(
    expected: &StrictNoBuildArtifactIdentity,
    fd: RawFd,
) -> io::Result<bool> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    let timestamps = (
        stat.st_mtime,
        stat.st_mtime_nsec,
        stat.st_ctime,
        stat.st_ctime_nsec,
    );
    Ok(expected.uid == unsafe { libc::geteuid() } as u32
        && expected.device == stat.st_dev as u64
        && expected.inode == stat.st_ino as u64
        && expected.uid == stat.st_uid as u32
        && expected.mode == stat.st_mode as u32
        && expected.link_count == stat.st_nlink as u64
        && expected.len == stat.st_size as u64
        && expected.modified_seconds == timestamps.0 as i64
        && expected.modified_nanoseconds == timestamps.1 as i64
        && expected.changed_seconds == timestamps.2 as i64
        && expected.changed_nanoseconds == timestamps.3 as i64)
}

#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct StrictNoBuildPrivateSnapshotIdentity {
    device: u64,
    inode: u64,
    uid: u32,
    mode: u32,
    link_count: u64,
    len: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
    filesystem_generation: Option<u32>,
    birth_seconds: Option<i64>,
    birth_nanoseconds: Option<i64>,
    filesystem_flags: Option<u32>,
    sha256: [u8; 32],
}

#[cfg(all(unix, target_os = "macos"))]
fn strict_no_build_private_snapshot_platform_identity(
    metadata: &fs::Metadata,
) -> (Option<u32>, Option<i64>, Option<i64>, Option<u32>) {
    use std::os::macos::fs::MetadataExt as _;

    let generation = metadata.st_gen();
    (
        (generation != 0).then_some(generation),
        Some(metadata.st_birthtime()),
        Some(metadata.st_birthtime_nsec()),
        Some(metadata.st_flags()),
    )
}

#[cfg(all(unix, not(target_os = "macos")))]
fn strict_no_build_private_snapshot_platform_identity(
    _metadata: &fs::Metadata,
) -> (Option<u32>, Option<i64>, Option<i64>, Option<u32>) {
    (None, None, None, None)
}

#[cfg(unix)]
fn strict_no_build_private_snapshot_identity(
    metadata: &fs::Metadata,
    sha256: [u8; 32],
) -> StrictNoBuildPrivateSnapshotIdentity {
    let (filesystem_generation, birth_seconds, birth_nanoseconds, filesystem_flags) =
        strict_no_build_private_snapshot_platform_identity(metadata);
    StrictNoBuildPrivateSnapshotIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        uid: metadata.uid(),
        mode: metadata.mode() & 0o7777,
        link_count: metadata.nlink(),
        len: metadata.len(),
        modified_seconds: metadata.mtime(),
        modified_nanoseconds: metadata.mtime_nsec(),
        changed_seconds: metadata.ctime(),
        changed_nanoseconds: metadata.ctime_nsec(),
        filesystem_generation,
        birth_seconds,
        birth_nanoseconds,
        filesystem_flags,
        sha256,
    }
}

#[cfg(all(unix, target_os = "macos"))]
fn strict_no_build_private_snapshot_platform_fstat_matches(
    expected: &StrictNoBuildPrivateSnapshotIdentity,
    stat: &libc::stat,
) -> bool {
    expected.filesystem_generation == (stat.st_gen != 0).then_some(stat.st_gen)
        && expected.birth_seconds == Some(stat.st_birthtime as i64)
        && expected.birth_nanoseconds == Some(stat.st_birthtime_nsec as i64)
        && expected.filesystem_flags == Some(stat.st_flags)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn strict_no_build_private_snapshot_platform_fstat_matches(
    expected: &StrictNoBuildPrivateSnapshotIdentity,
    _stat: &libc::stat,
) -> bool {
    expected.filesystem_generation.is_none()
        && expected.birth_seconds.is_none()
        && expected.birth_nanoseconds.is_none()
        && expected.filesystem_flags.is_none()
}

#[cfg(unix)]
fn strict_no_build_private_snapshot_fstat_matches(
    expected: &StrictNoBuildPrivateSnapshotIdentity,
    fd: RawFd,
) -> io::Result<bool> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    Ok(
        (stat.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFREG as u32
            && expected.device == stat.st_dev as u64
            && expected.inode == stat.st_ino as u64
            && expected.uid == unsafe { libc::geteuid() }
            && expected.uid == stat.st_uid
            && expected.mode == stat.st_mode as u32 & 0o7777
            && expected.mode == 0o400
            && expected.link_count == stat.st_nlink as u64
            && matches!(expected.link_count, 0 | 1)
            && expected.len == stat.st_size as u64
            && expected.modified_seconds == stat.st_mtime as i64
            && expected.modified_nanoseconds == stat.st_mtime_nsec as i64
            && expected.changed_seconds == stat.st_ctime as i64
            && expected.changed_nanoseconds == stat.st_ctime_nsec as i64
            && strict_no_build_private_snapshot_platform_fstat_matches(expected, &stat),
    )
}

#[cfg(unix)]
fn strict_no_build_private_snapshot_metadata_matches(
    expected: &StrictNoBuildPrivateSnapshotIdentity,
    metadata: &fs::Metadata,
    expected_link_count: u64,
) -> bool {
    let (filesystem_generation, birth_seconds, birth_nanoseconds, filesystem_flags) =
        strict_no_build_private_snapshot_platform_identity(metadata);
    metadata.file_type().is_file()
        && expected.device == metadata.dev()
        && expected.inode == metadata.ino()
        && expected.uid == metadata.uid()
        && expected.mode == metadata.mode() & 0o7777
        && expected.mode == 0o400
        && metadata.nlink() == expected_link_count
        && expected.len == metadata.len()
        && expected.modified_seconds == metadata.mtime()
        && expected.modified_nanoseconds == metadata.mtime_nsec()
        && expected.changed_seconds == metadata.ctime()
        && expected.changed_nanoseconds == metadata.ctime_nsec()
        && expected.filesystem_generation == filesystem_generation
        && expected.birth_seconds == birth_seconds
        && expected.birth_nanoseconds == birth_nanoseconds
        && expected.filesystem_flags == filesystem_flags
}

#[cfg(unix)]
fn strict_no_build_private_snapshot_unlinked_metadata_matches(
    expected: &StrictNoBuildPrivateSnapshotIdentity,
    metadata: &fs::Metadata,
) -> bool {
    let (filesystem_generation, birth_seconds, birth_nanoseconds, filesystem_flags) =
        strict_no_build_private_snapshot_platform_identity(metadata);
    let changed_at_or_after_seal = (metadata.ctime(), metadata.ctime_nsec())
        >= (expected.changed_seconds, expected.changed_nanoseconds);
    metadata.file_type().is_file()
        && expected.device == metadata.dev()
        && expected.inode == metadata.ino()
        && expected.uid == metadata.uid()
        && expected.mode == metadata.mode() & 0o7777
        && expected.mode == 0o400
        && metadata.nlink() == 0
        && expected.len == metadata.len()
        && expected.modified_seconds == metadata.mtime()
        && expected.modified_nanoseconds == metadata.mtime_nsec()
        && changed_at_or_after_seal
        && expected.filesystem_generation == filesystem_generation
        && expected.birth_seconds == birth_seconds
        && expected.birth_nanoseconds == birth_nanoseconds
        && expected.filesystem_flags == filesystem_flags
}

#[cfg(unix)]
fn strict_no_build_fd_is_read_only(fd: RawFd) -> io::Result<bool> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & libc::O_ACCMODE == libc::O_RDONLY)
}

#[cfg(unix)]
#[derive(Debug)]
struct StrictNoBuildLinkedSnapshot {
    directory: tempfile::TempDir,
    path: PathBuf,
    file: fs::File,
    identity: StrictNoBuildPrivateSnapshotIdentity,
    consumed: bool,
}

#[cfg(all(test, unix))]
static STRICT_LINKED_SNAPSHOT_COPY_BYTES_READ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(all(test, unix))]
static STRICT_LINKED_SNAPSHOT_POST_COPY_BYTES_READ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(all(test, unix))]
static STRICT_RAM_VERIFY_BYTES_READ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(all(test, unix))]
fn strict_linked_snapshot_record_copy_read(bytes: u64) {
    STRICT_LINKED_SNAPSHOT_COPY_BYTES_READ.fetch_add(bytes, AtomicOrdering::Relaxed);
}

#[cfg(all(not(test), unix))]
fn strict_linked_snapshot_record_copy_read(_bytes: u64) {}

#[cfg(all(test, unix))]
fn strict_linked_snapshot_record_post_copy_read(bytes: u64) {
    STRICT_LINKED_SNAPSHOT_POST_COPY_BYTES_READ.fetch_add(bytes, AtomicOrdering::Relaxed);
}

#[cfg(all(not(test), unix))]
fn strict_linked_snapshot_record_post_copy_read(_bytes: u64) {}

#[cfg(all(test, unix))]
fn strict_ram_verify_record_read(bytes: u64) {
    STRICT_RAM_VERIFY_BYTES_READ.fetch_add(bytes, AtomicOrdering::Relaxed);
}

#[cfg(all(not(test), unix))]
fn strict_ram_verify_record_read(_bytes: u64) {}

#[cfg(unix)]
fn create_strict_no_build_linked_snapshot<R: Read>(
    source: &mut R,
    expected_len: u64,
    expected_sha256: [u8; 32],
    max_len: u64,
    contract: &'static str,
) -> Result<StrictNoBuildLinkedSnapshot> {
    use std::os::unix::fs::PermissionsExt as _;

    if expected_len == 0 || expected_len > max_len {
        bail!("{contract}_LENGTH_INVALID");
    }
    let directory = tempfile::tempdir().with_context(|| format!("{contract}_TEMP_DIR_FAILED"))?;
    let directory_metadata = fs::symlink_metadata(directory.path())?;
    if !directory_metadata.file_type().is_dir()
        || directory_metadata.uid() != unsafe { libc::geteuid() }
        || directory_metadata.mode() & 0o777 != 0o700
    {
        bail!("{contract}_TEMP_DIR_CUSTODY_INVALID");
    }
    let snapshot_path = directory.path().join("snapshot.bin");
    let mut writer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&snapshot_path)
        .with_context(|| format!("{contract}_CREATE_FAILED"))?;
    if !strict_no_build_fd_is_close_on_exec(writer.as_raw_fd())? {
        bail!("{contract}_WRITER_CLOEXEC_INVALID");
    }

    let mut digest = HostSha256::new(contract)?;
    let mut observed = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        observed = observed
            .checked_add(read as u64)
            .context("strict private snapshot length overflow")?;
        if observed > expected_len || observed > max_len {
            bail!("{contract}_SOURCE_CHANGED_DURING_COPY");
        }
        strict_linked_snapshot_record_copy_read(read as u64);
        writer.write_all(&buffer[..read])?;
        digest.update(&buffer[..read])?;
    }
    buffer.fill(0);
    if observed != expected_len || digest.finalize()? != expected_sha256 {
        bail!("{contract}_SOURCE_DIGEST_OR_LENGTH_INVALID");
    }
    writer.sync_all()?;
    writer.set_permissions(fs::Permissions::from_mode(0o400))?;
    writer.sync_all()?;
    let sealed_identity =
        strict_no_build_private_snapshot_identity(&writer.metadata()?, expected_sha256);
    if !strict_no_build_private_snapshot_fstat_matches(&sealed_identity, writer.as_raw_fd())? {
        bail!("{contract}_SEALED_WRITER_IDENTITY_INVALID");
    }
    drop(writer);

    let snapshot_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&snapshot_path)
        .with_context(|| format!("{contract}_READ_ONLY_REOPEN_FAILED"))?;
    if !strict_no_build_fd_is_close_on_exec(snapshot_file.as_raw_fd())?
        || !strict_no_build_fd_is_read_only(snapshot_file.as_raw_fd())?
    {
        bail!("{contract}_READ_ONLY_FD_INVALID");
    }
    let opened = snapshot_file.metadata()?;
    if !opened.file_type().is_file()
        || opened.uid() != unsafe { libc::geteuid() }
        || opened.mode() & 0o7777 != 0o400
        || opened.nlink() != 1
        || opened.len() != expected_len
    {
        bail!("{contract}_REOPEN_IDENTITY_INVALID");
    }
    if !strict_no_build_private_snapshot_fstat_matches(&sealed_identity, snapshot_file.as_raw_fd())?
        || !strict_no_build_fd_is_close_on_exec(snapshot_file.as_raw_fd())?
        || !strict_no_build_fd_is_read_only(snapshot_file.as_raw_fd())?
    {
        bail!("{contract}_LINKED_FD_IDENTITY_INVALID");
    }
    let path_metadata = fs::symlink_metadata(&snapshot_path)?;
    if !strict_no_build_private_snapshot_metadata_matches(&sealed_identity, &path_metadata, 1) {
        bail!("{contract}_LINKED_PATH_IDENTITY_INVALID");
    }
    Ok(StrictNoBuildLinkedSnapshot {
        directory,
        path: snapshot_path,
        file: snapshot_file,
        identity: sealed_identity,
        consumed: false,
    })
}

#[cfg(unix)]
fn strict_no_build_fixed_fd_reserved(fd: RawFd) -> bool {
    matches!(fd, 7 | 194 | 195 | 196 | 197 | 198 | 199)
}

#[cfg(unix)]
impl StrictNoBuildLinkedSnapshot {
    fn projected_path(&self) -> &Path {
        &self.path
    }

    fn expected_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = vec![0u8; usize::try_from(self.identity.len)?];
        self.file.read_exact_at(&mut bytes, 0)?;
        strict_linked_snapshot_record_post_copy_read(self.identity.len);
        Ok(bytes)
    }

    fn revalidate_linked_identity(&self, contract: &'static str) -> Result<()> {
        if self.consumed {
            bail!("{contract}_LINKED_SNAPSHOT_ALREADY_CONSUMED");
        }
        if !strict_no_build_private_snapshot_fstat_matches(&self.identity, self.file.as_raw_fd())?
            || !strict_no_build_fd_is_close_on_exec(self.file.as_raw_fd())?
            || !strict_no_build_fd_is_read_only(self.file.as_raw_fd())?
        {
            bail!("{contract}_LINKED_FD_IDENTITY_CHANGED");
        }
        let path_metadata = fs::symlink_metadata(&self.path)
            .with_context(|| format!("{contract}_LINKED_PATH_MISSING"))?;
        if !strict_no_build_private_snapshot_metadata_matches(&self.identity, &path_metadata, 1) {
            bail!("{contract}_LINKED_PATH_IDENTITY_CHANGED");
        }
        Ok(())
    }

    fn consume_after_verified_load(
        &mut self,
        witness: StrictNoBuildVerifiedLoadWitness,
        contract: &'static str,
    ) -> Result<()> {
        self.revalidate_linked_identity(contract)?;
        if witness.private_identity != self.identity {
            bail!("{contract}_VERIFIED_LOAD_WITNESS_MISMATCH");
        }
        let StrictNoBuildVerifiedLoadWitness {
            private_identity: _,
            ram_identity: _,
            physical_address: _,
            qemu_process_id: _,
            qemu_process_start_identity: _,
        } = witness;
        self.unlink_after_identity_revalidation(contract)
    }

    fn unlink_after_identity_revalidation(&mut self, contract: &'static str) -> Result<()> {
        self.revalidate_linked_identity(contract)?;
        fs::remove_file(&self.path).with_context(|| format!("{contract}_UNLINK_FAILED"))?;
        fs::File::open(self.directory.path())?
            .sync_all()
            .with_context(|| format!("{contract}_DIRECTORY_FSYNC_FAILED"))?;
        let metadata = self.file.metadata()?;
        if !strict_no_build_private_snapshot_unlinked_metadata_matches(&self.identity, &metadata) {
            bail!("{contract}_UNLINKED_IDENTITY_INVALID");
        }
        self.consumed = true;
        Ok(())
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct StrictNoBuildVerifiedLoadWitness {
    private_identity: StrictNoBuildPrivateSnapshotIdentity,
    ram_identity: StrictNoBuildArtifactIdentity,
    physical_address: u64,
    qemu_process_id: u32,
    qemu_process_start_identity: String,
}

/// Created only by consuming the exact paused-RAM load witness below.
/// It carries no authority to read arbitrary RAM or to accept guest evidence.
#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct InitialExportAuthorityLoadedV1 {
    authority: initial_export_authority::InitialExportAuthorityElfV1,
    ram_identity: StrictNoBuildArtifactIdentity,
    qemu_process_id: u32,
    qemu_process_start_identity: String,
}

#[cfg(unix)]
#[derive(Debug)]
struct StrictNoBuildAarch64LinkedRawKernelBinding {
    private: StrictNoBuildLinkedSnapshot,
    loader_address: u64,
    kernel_elf_sha256: [u8; 32],
    initial_export_authority: Option<initial_export_authority::InitialExportAuthorityElfV1>,
}

#[cfg(unix)]
impl StrictNoBuildAarch64LinkedRawKernelBinding {
    fn prepare(
        validated: StrictNoBuildAarch64ValidatedArtifacts,
    ) -> Result<(StrictNoBuildAarch64ArtifactSnapshot, Self)> {
        let StrictNoBuildAarch64ValidatedArtifacts {
            snapshot,
            mut raw_kernel_file,
            loader_address,
            initial_export_authority,
        } = validated;
        let kernel_elf_sha256 = snapshot.kernel_elf.sha256;
        let expected_identity = snapshot.raw_kernel_image.clone();
        let source_fd = raw_kernel_file.as_raw_fd();
        if !strict_no_build_fd_is_close_on_exec(source_fd)?
            || !strict_no_build_fstat_identity_matches(&expected_identity, source_fd)?
        {
            bail!("STRICT_NO_BUILD_AARCH64_KERNEL_SOURCE_FD_IDENTITY_INVALID");
        }
        raw_kernel_file.seek(SeekFrom::Start(0))?;
        let private = create_strict_no_build_linked_snapshot(
            &mut raw_kernel_file,
            expected_identity.len,
            expected_identity.sha256,
            STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES,
            "STRICT_NO_BUILD_AARCH64_KERNEL",
        )?;
        if !strict_no_build_fstat_identity_matches(&expected_identity, source_fd)? {
            bail!("STRICT_NO_BUILD_AARCH64_KERNEL_SOURCE_CHANGED_DURING_SNAPSHOT");
        }
        Ok((
            snapshot,
            Self {
                private,
                loader_address,
                kernel_elf_sha256,
                initial_export_authority,
            },
        ))
    }

    fn projected_path(&self) -> PathBuf {
        self.private.projected_path().to_path_buf()
    }

    fn loader_address(&self) -> u64 {
        self.loader_address
    }

    fn expected_len(&self) -> u64 {
        self.private.identity.len
    }

    fn private_identity(&self) -> &StrictNoBuildPrivateSnapshotIdentity {
        &self.private.identity
    }

    fn revalidate_linked_identity(&self) -> Result<()> {
        self.private
            .revalidate_linked_identity("STRICT_NO_BUILD_AARCH64_KERNEL")
    }

    fn revalidate_before_spawn(&self) -> Result<()> {
        // QEMU probes `-kernel` more than once.  On macOS, reopening a
        // `/dev/fd/<n>` pathname can share the original open-file offset and
        // make a later probe observe EOF.  Keep the private 0400 linked path
        // available until the paused-RAM digest proves the exact bytes were
        // loaded, then consume it with the retained-FD identity below.
        self.revalidate_linked_identity()
    }

    fn consume_after_verified_load(
        &mut self,
        witness: StrictNoBuildVerifiedLoadWitness,
        qemu_process_id: u32,
        qemu_process_start_identity: &str,
    ) -> Result<Option<InitialExportAuthorityLoadedV1>> {
        if witness.physical_address != STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS
            || witness.qemu_process_id != qemu_process_id
            || witness.qemu_process_start_identity != qemu_process_start_identity
        {
            bail!("STRICT_NO_BUILD_AARCH64_KERNEL_VERIFIED_LOAD_WITNESS_SCOPE_MISMATCH");
        }
        if let Some(authority) = self.initial_export_authority.as_ref() {
            authority.validate_loaded_binding(self.kernel_elf_sha256, witness.physical_address)?;
        }
        let ram_identity = witness.ram_identity.clone();
        self.private
            .consume_after_verified_load(witness, "STRICT_NO_BUILD_AARCH64_KERNEL")?;
        Ok(self
            .initial_export_authority
            .take()
            .map(|authority| InitialExportAuthorityLoadedV1 {
                authority,
                ram_identity,
                qemu_process_id,
                qemu_process_start_identity: qemu_process_start_identity.to_owned(),
            }))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StrictNoBuildAarch64RamBackendSnapshot {
    identity: StrictNoBuildArtifactIdentity,
    profile: Aarch64VmRam,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Aarch64VmRam {
    #[default]
    Standard,
    DawnDevelopment,
    DawnBrowserWithCli,
    WindowsChrome,
    ColdOsBuild,
}

impl Aarch64VmRam {
    fn development(
        browser: Option<&str>,
        workspace: bool,
        cli: bool,
        windows: WindowsLayout,
    ) -> Self {
        if windows == WindowsLayout::Arm64Chrome {
            // A 4 GiB VM exhausted both RAM banks with the full rootfs,
            // Xwayland and concurrent Wine processes mapping Chrome.
            Self::WindowsChrome
        } else if cli && matches!(browser, Some("chromium" | "chrome" | "all")) {
            Self::DawnBrowserWithCli
        } else if windows == WindowsLayout::Arm64Browser || workspace || browser.is_some() {
            Self::DawnDevelopment
        } else {
            Self::Standard
        }
    }

    pub(crate) const fn mib(self) -> u64 {
        match self {
            Self::Standard => STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES >> 20,
            Self::DawnDevelopment => 4096,
            Self::DawnBrowserWithCli | Self::WindowsChrome => 6144,
            Self::ColdOsBuild => 8192,
        }
    }

    pub(crate) const fn bytes(self) -> u64 {
        self.mib() << 20
    }
}

#[cfg(unix)]
pub(crate) fn capture_strict_no_build_aarch64_ram_backend(
    path: &Path,
) -> Result<StrictNoBuildAarch64RamBackendSnapshot> {
    capture_aarch64_ram_backend_for_profile(path, Aarch64VmRam::Standard)
}

#[cfg(unix)]
pub(crate) fn capture_aarch64_ram_backend_for_profile(
    path: &Path,
    profile: Aarch64VmRam,
) -> Result<StrictNoBuildAarch64RamBackendSnapshot> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let file = options.open(path).with_context(|| {
        format!(
            "STRICT_NO_BUILD_AARCH64_RAM_BACKEND_OPEN_FAILED: {}",
            path.display()
        )
    })?;
    let metadata = file.metadata()?;
    let path_metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file()
        || !path_metadata.file_type().is_file()
        || metadata.dev() != path_metadata.dev()
        || metadata.ino() != path_metadata.ino()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.uid() != path_metadata.uid()
        || metadata.mode() & 0o7777 != 0o600
        || metadata.mode() != path_metadata.mode()
        || metadata.nlink() != 1
        || path_metadata.nlink() != 1
        || metadata.len() != profile.bytes()
        || path_metadata.len() != profile.bytes()
        || !strict_no_build_fd_is_close_on_exec(file.as_raw_fd())?
    {
        bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_IDENTITY_INVALID");
    }
    Ok(StrictNoBuildAarch64RamBackendSnapshot {
        identity: strict_no_build_metadata_identity(path, &metadata, [0; 32]),
        profile,
    })
}

#[cfg(unix)]
#[derive(Debug)]
struct StrictNoBuildAarch64RamBackendBinding {
    snapshot: StrictNoBuildAarch64RamBackendSnapshot,
    retained: fs::File,
    reserved_target: Option<OwnedFd>,
}

#[cfg(unix)]
impl StrictNoBuildAarch64RamBackendBinding {
    fn prepare(snapshot: &StrictNoBuildAarch64RamBackendSnapshot) -> Result<Self> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let mut retained = options.open(&snapshot.identity.path)?;
        if strict_no_build_fixed_fd_reserved(retained.as_raw_fd()) {
            let relocated =
                unsafe { libc::fcntl(retained.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 200) };
            if relocated < 0 {
                return Err(io::Error::last_os_error())
                    .context("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_RELOCATION_FAILED");
            }
            drop(retained);
            retained = unsafe { fs::File::from_raw_fd(relocated) };
        }
        if !strict_no_build_fstat_identity_matches(&snapshot.identity, retained.as_raw_fd())?
            || !strict_no_build_fd_is_close_on_exec(retained.as_raw_fd())?
        {
            bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_CHANGED_AFTER_CAPTURE");
        }
        let path_metadata = fs::symlink_metadata(&snapshot.identity.path)?;
        if !strict_no_build_metadata_matches(&snapshot.identity, &path_metadata) {
            bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_PATH_CHANGED_AFTER_CAPTURE");
        }
        let duplicated = unsafe {
            libc::fcntl(
                retained.as_raw_fd(),
                libc::F_DUPFD_CLOEXEC,
                STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD,
            )
        };
        if duplicated < 0 {
            return Err(io::Error::last_os_error())
                .context("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD_RESERVE_FAILED");
        }
        let reserved_target = unsafe { OwnedFd::from_raw_fd(duplicated) };
        if duplicated != STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD {
            bail!(
                "STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD_TARGET_OCCUPIED: expected={} actual={duplicated}",
                STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD
            );
        }
        if !strict_no_build_fstat_identity_matches(&snapshot.identity, duplicated)?
            || !strict_no_build_fd_is_close_on_exec(duplicated)?
        {
            bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_RESERVED_FD_INVALID");
        }
        Ok(Self {
            snapshot: snapshot.clone(),
            retained,
            reserved_target: Some(reserved_target),
        })
    }

    fn rewrite_qemu_args(&self, arguments: &mut [String]) -> Result<()> {
        let expected = format!("mem-path={}", self.snapshot.identity.path.display());
        let replacement = format!(
            "mem-path=/dev/fd/{}",
            STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD
        );
        let mut replaced = 0usize;
        for argument in arguments.iter_mut() {
            if argument.starts_with("memory-backend-file,") && argument.contains(&expected) {
                *argument = argument.replacen(&expected, &replacement, 1);
                replaced += 1;
            }
        }
        if replaced != 1 {
            bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_ARGUMENT_BINDING_INVALID: count={replaced}");
        }
        Ok(())
    }

    fn bind_to_command(&mut self, command: &mut Command) -> Result<()> {
        let expected = self.snapshot.identity.clone();
        let source = self.retained.try_clone()?;
        let target = self
            .reserved_target
            .take()
            .context("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_TARGET_MISSING")?;
        unsafe {
            command.pre_exec(move || {
                // Keep the cloned open file description owned by this closure
                // until exec. Capturing only its integer fd would close the
                // clone when bind_to_command returns and make the pre-exec
                // identity fence race descriptor reuse.
                let source_fd = source.as_raw_fd();
                if target.as_raw_fd() != STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD
                    || !strict_no_build_fstat_identity_matches(&expected, source_fd)?
                    || !strict_no_build_fstat_identity_matches(
                        &expected,
                        STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD,
                    )?
                {
                    return Err(io::Error::from_raw_os_error(libc::ESTALE));
                }
                let source_flags = libc::fcntl(source_fd, libc::F_GETFD);
                let target_flags =
                    libc::fcntl(STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD, libc::F_GETFD);
                if source_flags < 0 || target_flags < 0 {
                    return Err(io::Error::last_os_error());
                }
                if source_flags & libc::FD_CLOEXEC == 0 || target_flags & libc::FD_CLOEXEC == 0 {
                    return Err(io::Error::from_raw_os_error(libc::ESTALE));
                }
                if libc::fcntl(
                    STRICT_NO_BUILD_AARCH64_RAM_BACKEND_FD,
                    libc::F_SETFD,
                    target_flags & !libc::FD_CLOEXEC,
                ) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }

    fn revalidate_retained(&self) -> Result<()> {
        let metadata = self.retained.metadata()?;
        if !metadata.file_type().is_file()
            || metadata.dev() != self.snapshot.identity.device
            || metadata.ino() != self.snapshot.identity.inode
            || metadata.uid() != self.snapshot.identity.uid
            || metadata.mode() != self.snapshot.identity.mode
            || metadata.nlink() != self.snapshot.identity.link_count
            || metadata.len() != self.snapshot.identity.len
        {
            bail!("STRICT_NO_BUILD_AARCH64_RAM_BACKEND_RETAINED_IDENTITY_CHANGED");
        }
        Ok(())
    }

    #[cfg(test)]
    fn verify_digest_at(
        &self,
        physical_address: u64,
        len: u64,
        expected_sha256: [u8; 32],
        contract: &'static str,
    ) -> Result<()> {
        self.verify_digest_bytes_at(physical_address, len, expected_sha256, contract)?;
        Ok(())
    }

    fn verify_private_load_at(
        &self,
        private_identity: &StrictNoBuildPrivateSnapshotIdentity,
        physical_address: u64,
        qemu_process_id: u32,
        qemu_process_start_identity: &str,
        contract: &'static str,
    ) -> Result<StrictNoBuildVerifiedLoadWitness> {
        if qemu_process_id == 0 || qemu_process_start_identity.trim().is_empty() {
            bail!("{contract}_QEMU_PROCESS_IDENTITY_INVALID");
        }
        self.verify_digest_bytes_at(
            physical_address,
            private_identity.len,
            private_identity.sha256,
            contract,
        )?;
        Ok(StrictNoBuildVerifiedLoadWitness {
            private_identity: private_identity.clone(),
            ram_identity: self.snapshot.identity.clone(),
            physical_address,
            qemu_process_id,
            qemu_process_start_identity: qemu_process_start_identity.to_string(),
        })
    }

    fn verify_digest_bytes_at(
        &self,
        physical_address: u64,
        len: u64,
        expected_sha256: [u8; 32],
        contract: &'static str,
    ) -> Result<()> {
        let offset = physical_address
            .checked_sub(STRICT_NO_BUILD_AARCH64_RAM_BASE)
            .with_context(|| format!("{contract}_ADDRESS_BELOW_RAM"))?;
        let end = offset
            .checked_add(len)
            .with_context(|| format!("{contract}_RANGE_OVERFLOW"))?;
        if len == 0 || end > self.snapshot.identity.len {
            bail!("{contract}_RANGE_OUTSIDE_RAM");
        }
        let mut digest = HostSha256::new(contract)?;
        let mut cursor = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        while cursor < len {
            let take = usize::try_from((len - cursor).min(buffer.len() as u64))?;
            self.retained
                .read_exact_at(&mut buffer[..take], offset + cursor)?;
            strict_ram_verify_record_read(take as u64);
            digest.update(&buffer[..take])?;
            cursor += take as u64;
        }
        buffer.fill(0);
        if digest.finalize()? != expected_sha256 {
            bail!("{contract}_DIGEST_MISMATCH");
        }
        self.revalidate_retained()
    }

    fn verify_bytes_at(
        &self,
        physical_address: u64,
        expected: &[u8],
        contract: &'static str,
    ) -> Result<()> {
        let offset = physical_address
            .checked_sub(STRICT_NO_BUILD_AARCH64_RAM_BASE)
            .with_context(|| format!("{contract}_ADDRESS_BELOW_RAM"))?;
        let end = offset
            .checked_add(expected.len() as u64)
            .with_context(|| format!("{contract}_RANGE_OVERFLOW"))?;
        if expected.is_empty() || end > self.snapshot.identity.len {
            bail!("{contract}_RANGE_OUTSIDE_RAM");
        }
        let mut observed = vec![0u8; expected.len()];
        self.retained.read_exact_at(&mut observed, offset)?;
        if observed != expected {
            observed.fill(0);
            bail!("{contract}_BYTES_MISMATCH");
        }
        observed.fill(0);
        self.revalidate_retained()
    }
}

#[cfg(unix)]
const QEMU_EXECUTABLE_SNAPSHOT_MAX_BYTES: u64 = 512 * 1024 * 1024;

#[cfg(unix)]
const QEMU_EXECUTABLE_SNAPSHOT_CONTRACT: &str = "QemuExecutablePrivateSnapshotV1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QemuExecutableIdentity {
    pub path: PathBuf,
    pub sha256: String,
    pub device: u64,
    pub inode: u64,
    pub uid: u32,
    pub mode: u32,
    pub link_count: u64,
    pub len: u64,
    pub modified_ns: i128,
    pub changed_ns: i128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QemuExecutablePrivateSnapshot {
    pub contract: String,
    pub source: QemuExecutableIdentity,
    pub executable: QemuExecutableIdentity,
}

#[cfg(unix)]
fn qemu_executable_timestamp_ns(seconds: i64, nanoseconds: i64) -> i128 {
    i128::from(seconds)
        .saturating_mul(1_000_000_000)
        .saturating_add(i128::from(nanoseconds))
}

#[cfg(unix)]
fn qemu_executable_identity_from_metadata(
    path: PathBuf,
    metadata: &fs::Metadata,
    sha256: String,
) -> QemuExecutableIdentity {
    QemuExecutableIdentity {
        path,
        sha256,
        device: metadata.dev(),
        inode: metadata.ino(),
        uid: metadata.uid(),
        mode: metadata.mode() & 0o7777,
        link_count: metadata.nlink(),
        len: metadata.len(),
        modified_ns: qemu_executable_timestamp_ns(metadata.mtime(), metadata.mtime_nsec()),
        changed_ns: qemu_executable_timestamp_ns(metadata.ctime(), metadata.ctime_nsec()),
    }
}

#[cfg(unix)]
fn qemu_executable_metadata_matches(
    expected: &QemuExecutableIdentity,
    metadata: &fs::Metadata,
) -> bool {
    metadata.file_type().is_file()
        && expected.device == metadata.dev()
        && expected.inode == metadata.ino()
        && expected.uid == metadata.uid()
        && expected.mode == metadata.mode() & 0o7777
        && expected.link_count == metadata.nlink()
        && expected.len == metadata.len()
        && expected.modified_ns
            == qemu_executable_timestamp_ns(metadata.mtime(), metadata.mtime_nsec())
        && expected.changed_ns
            == qemu_executable_timestamp_ns(metadata.ctime(), metadata.ctime_nsec())
}

#[cfg(unix)]
fn qemu_executable_path_has_no_symlink_components(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.as_os_str().as_bytes().len() > 4096 {
        bail!("QEMU_EXECUTABLE_SOURCE_PATH_INVALID");
    }
    let mut current = PathBuf::from("/");
    for component in path.components() {
        match component {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(component) => {
                current.push(component);
                if fs::symlink_metadata(&current)?.file_type().is_symlink() {
                    bail!("QEMU_EXECUTABLE_SOURCE_SYMLINK_FORBIDDEN");
                }
            }
            _ => bail!("QEMU_EXECUTABLE_SOURCE_PATH_INVALID"),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn qemu_executable_source_metadata_is_valid(expected: &QemuExecutableIdentity) -> bool {
    expected.uid == unsafe { libc::geteuid() }
        && expected.link_count == 1
        && expected.len > 0
        && expected.len <= QEMU_EXECUTABLE_SNAPSHOT_MAX_BYTES
        && expected.mode > 0
        && expected.mode <= 0o777
        && expected.mode & 0o022 == 0
        && expected.mode & 0o100 != 0
}

#[cfg(unix)]
fn qemu_executable_open_verified(
    expected: &QemuExecutableIdentity,
    exact_mode: Option<u32>,
) -> Result<fs::File> {
    qemu_executable_path_has_no_symlink_components(&expected.path)?;
    if !expected
        .sha256
        .strip_prefix("sha256:")
        .is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        || !qemu_executable_source_metadata_is_valid(expected)
        || exact_mode.is_some_and(|mode| expected.mode != mode)
    {
        bail!("QEMU_EXECUTABLE_EXPECTED_IDENTITY_INVALID");
    }
    let before = fs::symlink_metadata(&expected.path)?;
    if !qemu_executable_metadata_matches(expected, &before) {
        bail!("QEMU_EXECUTABLE_SOURCE_IDENTITY_CHANGED");
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&expected.path)?;
    if !strict_no_build_fd_is_close_on_exec(file.as_raw_fd())? {
        bail!("QEMU_EXECUTABLE_SOURCE_FD_CLOEXEC_INVALID");
    }
    let opened = file.metadata()?;
    if !qemu_executable_metadata_matches(expected, &opened) {
        bail!("QEMU_EXECUTABLE_SOURCE_OPEN_IDENTITY_CHANGED");
    }
    let mut digest = HostSha256::new("QEMU_EXECUTABLE_SOURCE")?;
    let mut observed = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        observed = observed.saturating_add(read as u64);
        if observed > QEMU_EXECUTABLE_SNAPSHOT_MAX_BYTES {
            bail!("QEMU_EXECUTABLE_SOURCE_EXCEEDS_BOUND");
        }
        digest.update(&buffer[..read])?;
    }
    let closed = file.metadata()?;
    let after = fs::symlink_metadata(&expected.path)?;
    if observed != expected.len
        || !qemu_executable_metadata_matches(expected, &closed)
        || !qemu_executable_metadata_matches(expected, &after)
        || format!("sha256:{}", hex::encode(digest.finalize()?)) != expected.sha256
    {
        bail!("QEMU_EXECUTABLE_SOURCE_DIGEST_OR_IDENTITY_CHANGED");
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(file)
}

/// Snapshot the fixed native QEMU selected by PATH; no caller-supplied executable or auth.
#[cfg(unix)]
pub(crate) fn prepare_initial_export_qemu_snapshot(
    artifact_dir: &Path,
) -> Result<QemuExecutablePrivateSnapshot> {
    let search = std::env::var_os("PATH").context("INITIAL_EXPORT_QEMU_PATH_MISSING")?;
    let selected = std::env::split_paths(&search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(TargetArch::Aarch64.qemu_binary_default()))
        .find(|path| fs::symlink_metadata(path).is_ok())
        .context("INITIAL_EXPORT_QEMU_NOT_FOUND")?;
    let path = fs::canonicalize(selected)?;
    let expected = initial_export_qemu_source_identity(&path)?;
    prepare_qemu_executable_private_snapshot(
        artifact_dir,
        &expected,
        &fs::canonicalize(artifact_dir)?.join("qemu-executable.snapshot"),
        QEMU_EXECUTABLE_SNAPSHOT_CONTRACT,
    )
}

#[cfg(unix)]
fn initial_export_qemu_source_identity(path: &Path) -> Result<QemuExecutableIdentity> {
    qemu_executable_path_has_no_symlink_components(path)?;
    let before = fs::symlink_metadata(path)?;
    let mut expected =
        qemu_executable_identity_from_metadata(path.to_path_buf(), &before, String::new());
    // Validate the same source policy before opening or hashing any candidate bytes.
    if !before.is_file() || !qemu_executable_source_metadata_is_valid(&expected) {
        bail!("INITIAL_EXPORT_QEMU_SOURCE_METADATA_INVALID");
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    if !strict_no_build_fd_is_close_on_exec(file.as_raw_fd())? {
        bail!("QEMU_EXECUTABLE_SOURCE_FD_CLOEXEC_INVALID");
    }
    let metadata = file.metadata()?;
    if !qemu_executable_metadata_matches(&expected, &metadata) {
        bail!("INITIAL_EXPORT_QEMU_SOURCE_CHANGED");
    }
    let mut digest = HostSha256::new("QEMU_EXECUTABLE_SOURCE")?;
    let mut bytes = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes = bytes
            .checked_add(read as u64)
            .context("INITIAL_EXPORT_QEMU_SIZE_OVERFLOW")?;
        if bytes > expected.len {
            bail!("INITIAL_EXPORT_QEMU_SOURCE_GREW");
        }
        digest.update(&buffer[..read])?;
    }
    if bytes != expected.len
        || !qemu_executable_metadata_matches(&expected, &file.metadata()?)
        || !qemu_executable_metadata_matches(&expected, &fs::symlink_metadata(&path)?)
    {
        bail!("INITIAL_EXPORT_QEMU_SOURCE_CHANGED");
    }
    expected.sha256 = format!("sha256:{}", hex::encode(digest.finalize()?));
    Ok(expected)
}

#[cfg(all(test, unix))]
mod initial_export_qemu_source_tests {
    use super::{
        QEMU_EXECUTABLE_SNAPSHOT_MAX_BYTES, initial_export_qemu_source_identity,
        qemu_executable_identity_from_metadata, qemu_executable_source_metadata_is_valid,
    };
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn initial_export_source_rejects_non_executable_writable_and_linked_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let path = root.join("qemu-system-aarch64");
        fs::write(&path, b"non-secret executable identity fixture").unwrap();
        for mode in [0o600, 0o622, 0o722, 0o4755] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            let error = initial_export_qemu_source_identity(&path).unwrap_err();
            assert_eq!(
                error.to_string(),
                "INITIAL_EXPORT_QEMU_SOURCE_METADATA_INVALID"
            );
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let observed = initial_export_qemu_source_identity(&path).unwrap();
        assert!(observed.sha256.starts_with("sha256:"));
        fs::hard_link(&path, root.join("second-link")).unwrap();
        assert_eq!(
            initial_export_qemu_source_identity(&path)
                .unwrap_err()
                .to_string(),
            "INITIAL_EXPORT_QEMU_SOURCE_METADATA_INVALID"
        );
    }

    #[test]
    fn qemu_executable_snapshots_share_only_verified_bytes() -> anyhow::Result<()> {
        use std::os::unix::fs::MetadataExt;

        let scratch = tempfile::tempdir()?;
        let root = fs::canonicalize(scratch.path())?;
        let path = root.join("qemu");
        let cache = root.join("cache");
        let data = vec![0x61; 1 << 20];
        fs::write(&path, &data)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555))?;
        let source = initial_export_qemu_source_identity(&path)?;
        let snapshot = |run: &str| -> anyhow::Result<std::path::PathBuf> {
            let dir = root.join(run);
            fs::create_dir(&dir)?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
            let output = dir.join("qemu-executable.snapshot");
            super::publish_qemu_snapshot(&dir, &source, &output, Some(&cache))?;
            Ok(output)
        };
        let first = snapshot("first")?;
        let second = snapshot("second")?;
        let blob = cache.join(source.sha256.strip_prefix("sha256:").unwrap());
        assert_eq!(fs::read_dir(&cache)?.count(), 1);
        let mut inodes = std::collections::HashSet::new();
        for (file, mode) in [
            (&path, 0o555),
            (&blob, 0o400),
            (&first, 0o500),
            (&second, 0o500),
        ] {
            let metadata = fs::symlink_metadata(file)?;
            assert!(metadata.is_file() && inodes.insert((metadata.dev(), metadata.ino())));
            assert_eq!(metadata.nlink(), 1);
            assert_eq!(metadata.mode() & 0o7777, mode);
            assert_eq!(fs::read(file)?, data);
        }
        fs::set_permissions(&first, fs::Permissions::from_mode(0o600))?;
        fs::write(&first, b"changed")?;
        assert_eq!(fs::read(&second)?, data);
        assert_eq!(fs::read(&path)?, data);
        assert_eq!(fs::read(&blob)?, data);
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o600))?;
        fs::write(&blob, vec![0x62; data.len()])?;
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o400))?;
        assert!(snapshot("corrupt").is_err());
        assert_eq!(fs::read_dir(root.join("corrupt"))?.count(), 0);
        assert_eq!(fs::read(&second)?, data);
        Ok(())
    }

    #[test]
    fn initial_export_source_metadata_checks_owner_length_and_precedes_byte_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = fs::canonicalize(dir.path())
            .unwrap()
            .join("qemu-system-aarch64");
        fs::write(&path, b"fixture").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let observed = qemu_executable_identity_from_metadata(
            path.clone(),
            &fs::metadata(&path).unwrap(),
            String::new(),
        );
        assert!(qemu_executable_source_metadata_is_valid(&observed));
        let mut foreign = observed.clone();
        foreign.uid ^= 1;
        assert!(!qemu_executable_source_metadata_is_valid(&foreign));
        for len in [0, QEMU_EXECUTABLE_SNAPSHOT_MAX_BYTES + 1] {
            let mut invalid = observed.clone();
            invalid.len = len;
            assert!(!qemu_executable_source_metadata_is_valid(&invalid));
        }
        // The error corpus above must remain a pre-open/pre-read rejection, not a
        // post-hash check that has already read a non-executable private file.
        let source = include_str!("prelude_helpers.rs");
        let body = source
            .split_once("fn initial_export_qemu_source_identity(")
            .unwrap()
            .1
            .split_once("#[cfg(all(test, unix))]")
            .unwrap()
            .0;
        let validate = body
            .find("!qemu_executable_source_metadata_is_valid(&expected)")
            .unwrap();
        let open = body.find(".open(path)?").unwrap();
        let read = body.find("file.read(&mut buffer)?").unwrap();
        assert!(validate < open && open < read);
    }
}

#[cfg(unix)]
pub fn prepare_qemu_executable_private_snapshot(
    private_root: &Path,
    source: &QemuExecutableIdentity,
    expected_snapshot_path: &Path,
    contract: &str,
) -> Result<QemuExecutablePrivateSnapshot> {
    if contract != QEMU_EXECUTABLE_SNAPSHOT_CONTRACT {
        bail!("QEMU_EXECUTABLE_SNAPSHOT_CONTRACT_INVALID");
    }
    let root_metadata = fs::symlink_metadata(private_root)?;
    if !root_metadata.file_type().is_dir()
        || root_metadata.file_type().is_symlink()
        || root_metadata.uid() != unsafe { libc::geteuid() }
        || root_metadata.mode() & 0o777 != 0o700
    {
        bail!("QEMU_EXECUTABLE_SNAPSHOT_ROOT_INVALID");
    }
    let canonical_root = fs::canonicalize(private_root)?;
    let expected_path = canonical_root.join("qemu-executable.snapshot");
    if expected_snapshot_path != expected_path {
        bail!("QEMU_EXECUTABLE_SNAPSHOT_FRONTIER_INVALID");
    }
    match fs::symlink_metadata(&expected_path) {
        Ok(_) => bail!("QEMU_EXECUTABLE_SNAPSHOT_FRONTIER_INVALID"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("QEMU executable snapshot frontier unreadable"),
    }

    // Homebrew and the review tree can be on different volumes. The
    // checkout-local blob makes repeated runs clone on the output volume.
    // Standalone and non-review snapshots keep their original write scope.
    let cache = if cfg!(target_os = "macos")
        && crate::env::env_utils::try_workspace_root()
            .is_ok_and(|root| canonical_root.starts_with(root.join("out/review")))
    {
        let root = crate::env::env_utils::checked_workspace_root()?;
        Some(crate::util::bulk_input::cache_root(&root)?)
    } else {
        None
    };
    publish_qemu_snapshot(&canonical_root, source, &expected_path, cache.as_deref())?;

    let snapshot_metadata = fs::symlink_metadata(&expected_path)?;
    let snapshot = qemu_executable_identity_from_metadata(
        expected_path.clone(),
        &snapshot_metadata,
        source.sha256.clone(),
    );
    let _snapshot_file = qemu_executable_open_verified(&snapshot, Some(0o500))?;
    Ok(QemuExecutablePrivateSnapshot {
        contract: contract.to_string(),
        source: source.clone(),
        executable: snapshot,
    })
}

#[cfg(unix)]
fn copy_qemu_snapshot_bytes(
    canonical_root: &Path,
    source: &QemuExecutableIdentity,
    source_file: &mut fs::File,
) -> Result<tempfile::NamedTempFile> {
    let mut temporary = tempfile::NamedTempFile::new_in(canonical_root)
        .context("QEMU executable snapshot temporary create failed")?;
    let mut digest = HostSha256::new("QEMU_EXECUTABLE_SNAPSHOT")?;
    let mut observed = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = source_file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        observed = observed.saturating_add(read as u64);
        if observed > source.len || observed > QEMU_EXECUTABLE_SNAPSHOT_MAX_BYTES {
            bail!("QEMU_EXECUTABLE_SOURCE_CHANGED_DURING_SNAPSHOT");
        }
        temporary.write_all(&buffer[..read])?;
        digest.update(&buffer[..read])?;
    }
    buffer.fill(0);
    if observed != source.len
        || format!("sha256:{}", hex::encode(digest.finalize()?)) != source.sha256
    {
        bail!("QEMU_EXECUTABLE_SOURCE_CHANGED_DURING_SNAPSHOT");
    }
    Ok(temporary)
}

#[cfg(unix)]
fn publish_qemu_snapshot(
    canonical_root: &Path,
    source: &QemuExecutableIdentity,
    expected_path: &Path,
    cache: Option<&Path>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let mut source_file = qemu_executable_open_verified(source, None)?;
    let staging;
    let temporary = if let Some(cache) = cache {
        // Keep partial files private even on a failed cache or digest check.
        staging = tempfile::tempdir_in(canonical_root)?;
        let path = staging.path().join("snapshot");
        let file = crate::util::bulk_input::copy_pinned_executable(
            &source_file,
            &source.path,
            &path,
            cache,
            source.len,
            &source.sha256,
        )?;
        tempfile::NamedTempFile::from_parts(file, tempfile::TempPath::try_from_path(path)?)
    } else {
        copy_qemu_snapshot_bytes(canonical_root, source, &mut source_file)?
    };
    if !qemu_executable_metadata_matches(source, &source_file.metadata()?)
        || !qemu_executable_metadata_matches(source, &fs::symlink_metadata(&source.path)?)
    {
        bail!("QEMU_EXECUTABLE_SOURCE_CHANGED_DURING_SNAPSHOT");
    }
    temporary.as_file().sync_all()?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o500))?;
    temporary.as_file().sync_all()?;
    let persisted = temporary
        .persist_noclobber(expected_path)
        .map_err(|error| error.error)
        .context("QEMU executable snapshot atomic persist failed")?;
    persisted.sync_all()?;
    drop(persisted);
    fs::File::open(canonical_root)?.sync_all()?;
    Ok(())
}

#[cfg(unix)]
pub fn revalidate_qemu_executable_private_snapshot(
    snapshot: &QemuExecutablePrivateSnapshot,
    actual_command_path: &Path,
) -> Result<()> {
    if snapshot.contract != QEMU_EXECUTABLE_SNAPSHOT_CONTRACT
        || !actual_command_path.is_absolute()
        || actual_command_path != snapshot.executable.path
        || snapshot.source.path == snapshot.executable.path
        || snapshot.source.sha256 != snapshot.executable.sha256
        || snapshot.source.len != snapshot.executable.len
        || snapshot.source.device == snapshot.executable.device
            && snapshot.source.inode == snapshot.executable.inode
        || snapshot.executable.mode != 0o500
        || snapshot.executable.link_count != 1
    {
        bail!("QEMU_EXECUTABLE_TERMINAL_IDENTITY_INVALID");
    }
    let parent = snapshot
        .executable
        .path
        .parent()
        .context("QEMU executable snapshot parent missing")?;
    let parent_metadata = fs::symlink_metadata(parent)?;
    if !parent_metadata.file_type().is_dir()
        || parent_metadata.file_type().is_symlink()
        || parent_metadata.uid() != unsafe { libc::geteuid() }
        || parent_metadata.mode() & 0o777 != 0o700
    {
        bail!("QEMU_EXECUTABLE_TERMINAL_PARENT_CUSTODY_INVALID");
    }
    let _source = qemu_executable_open_verified(&snapshot.source, None)?;
    let _executable = qemu_executable_open_verified(&snapshot.executable, Some(0o500))?;
    Ok(())
}

#[cfg(not(unix))]
pub fn revalidate_qemu_executable_private_snapshot(
    _snapshot: &QemuExecutablePrivateSnapshot,
    _actual_command_path: &Path,
) -> Result<()> {
    bail!("QEMU_EXECUTABLE_TERMINAL_IDENTITY_UNSUPPORTED_HOST")
}

#[cfg(unix)]
fn qemu_executable_fstat_identity_matches(
    expected: &QemuExecutableIdentity,
    fd: RawFd,
) -> io::Result<bool> {
    let mut value = std::mem::MaybeUninit::<libc::stat>::zeroed();
    if unsafe { libc::fstat(fd, value.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let value = unsafe { value.assume_init() };
    let (mtime_seconds, mtime_nanoseconds, ctime_seconds, ctime_nanoseconds) = (
        value.st_mtime,
        value.st_mtime_nsec,
        value.st_ctime,
        value.st_ctime_nsec,
    );
    Ok(
        (value.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFREG as u32
            && expected.device == value.st_dev as u64
            && expected.inode == value.st_ino as u64
            && expected.uid == value.st_uid
            && expected.mode == (value.st_mode as u32 & 0o7777)
            && expected.link_count == value.st_nlink as u64
            && expected.len == value.st_size as u64
            && expected.modified_ns
                == qemu_executable_timestamp_ns(mtime_seconds, mtime_nanoseconds)
            && expected.changed_ns
                == qemu_executable_timestamp_ns(ctime_seconds, ctime_nanoseconds),
    )
}

#[cfg(unix)]
fn qemu_executable_lstat_identity_matches(
    expected: &QemuExecutableIdentity,
    path: &CString,
) -> io::Result<bool> {
    let mut value = std::mem::MaybeUninit::<libc::stat>::zeroed();
    if unsafe { libc::lstat(path.as_ptr(), value.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let value = unsafe { value.assume_init() };
    let (mtime_seconds, mtime_nanoseconds, ctime_seconds, ctime_nanoseconds) = (
        value.st_mtime,
        value.st_mtime_nsec,
        value.st_ctime,
        value.st_ctime_nsec,
    );
    Ok(
        (value.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFREG as u32
            && expected.device == value.st_dev as u64
            && expected.inode == value.st_ino as u64
            && expected.uid == value.st_uid
            && expected.mode == (value.st_mode as u32 & 0o7777)
            && expected.link_count == value.st_nlink as u64
            && expected.len == value.st_size as u64
            && expected.modified_ns
                == qemu_executable_timestamp_ns(mtime_seconds, mtime_nanoseconds)
            && expected.changed_ns
                == qemu_executable_timestamp_ns(ctime_seconds, ctime_nanoseconds),
    )
}

#[cfg(unix)]
#[derive(Debug)]
struct StrictNoBuildQemuExecutableBinding {
    descriptor: OwnedFd,
    path: CString,
    expected: QemuExecutableIdentity,
}

#[cfg(unix)]
impl StrictNoBuildQemuExecutableBinding {
    fn prepare(snapshot: &QemuExecutablePrivateSnapshot) -> Result<Self> {
        use std::os::fd::IntoRawFd as _;

        if snapshot.contract != QEMU_EXECUTABLE_SNAPSHOT_CONTRACT
            || snapshot.executable.mode != 0o500
        {
            bail!("QEMU_EXECUTABLE_SNAPSHOT_IDENTITY_INVALID");
        }
        let file = qemu_executable_open_verified(&snapshot.executable, Some(0o500))?;
        let raw = file.into_raw_fd();
        let descriptor = if strict_no_build_fixed_fd_reserved(raw) {
            let relocated = unsafe { libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 200) };
            let close_result = unsafe { libc::close(raw) };
            if relocated < 0 {
                return Err(io::Error::last_os_error())
                    .context("QEMU executable snapshot FD relocation failed");
            }
            if close_result < 0 {
                unsafe { libc::close(relocated) };
                return Err(io::Error::last_os_error())
                    .context("QEMU executable snapshot source FD close failed");
            }
            unsafe { OwnedFd::from_raw_fd(relocated) }
        } else {
            unsafe { OwnedFd::from_raw_fd(raw) }
        };
        if strict_no_build_fixed_fd_reserved(descriptor.as_raw_fd())
            || !strict_no_build_fd_is_close_on_exec(descriptor.as_raw_fd())?
            || !qemu_executable_fstat_identity_matches(
                &snapshot.executable,
                descriptor.as_raw_fd(),
            )?
        {
            bail!("QEMU_EXECUTABLE_SNAPSHOT_FD_CUSTODY_INVALID");
        }
        let path = CString::new(snapshot.executable.path.as_os_str().as_bytes())
            .context("QEMU executable snapshot path contains NUL")?;
        Ok(Self {
            descriptor,
            path,
            expected: snapshot.executable.clone(),
        })
    }

    fn bind_to_command(self, command: &mut Command) -> Result<()> {
        let descriptor = self.descriptor;
        let path = self.path;
        let expected = self.expected;
        unsafe {
            command.pre_exec(move || {
                let fd = descriptor.as_raw_fd();
                if strict_no_build_fixed_fd_reserved(fd)
                    || !qemu_executable_fstat_identity_matches(&expected, fd)?
                    || !qemu_executable_lstat_identity_matches(&expected, &path)?
                {
                    return Err(io::Error::from_raw_os_error(libc::ESTALE));
                }
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || flags & libc::FD_CLOEXEC == 0 {
                    return Err(if flags < 0 {
                        io::Error::last_os_error()
                    } else {
                        io::Error::from_raw_os_error(libc::ESTALE)
                    });
                }
                Ok(())
            });
        }
        Ok(())
    }
}

/// Keep soak and desktop on the same PCI input set as the fixed shell keyboard program.
const PCI_IOMMU_INPUT_WORKLOAD_ARGS_V1: [&str; 10] =
    kagiroi_artifact_stream_host::shell_keyboard_input::PCI_INPUT_QEMU_ARGS_V1;

fn pci_iommu_input_reserved_arg(arg: &str) -> bool {
    [
        "virtio-keyboard",
        "virtio-mouse",
        "virtio-tablet",
        "virtio-input-host",
        "virtio-iommu",
    ]
    .iter()
    .any(|model| arg.contains(model))
        || arg.contains("kagiroi/iommu_on")
        || arg.contains("kagiroi/iommu_backend_virtio")
}

pub fn validate_pci_iommu_input_selection(
    arch: TargetArch,
    iommu: bool,
    mixed_mmio_flag: bool,
    protected_profile: bool,
) -> Result<()> {
    if arch != TargetArch::Aarch64 || !iommu || mixed_mmio_flag || protected_profile {
        bail!("PCI_IOMMU_INPUT_SELECTION_INVALID");
    }
    Ok(())
}

pub fn append_pci_iommu_input_workload(
    args: &mut Vec<String>,
    arch: TargetArch,
    iommu: bool,
    mixed_mmio_flag: bool,
    protected_profile: bool,
) -> Result<()> {
    validate_pci_iommu_input_selection(arch, iommu, mixed_mmio_flag, protected_profile)?;
    if args.iter().any(|arg| pci_iommu_input_reserved_arg(arg)) {
        bail!("PCI_IOMMU_INPUT_COMPOSED_OVERRIDE_FORBIDDEN");
    }
    args.extend(
        PCI_IOMMU_INPUT_WORKLOAD_ARGS_V1
            .into_iter()
            .map(str::to_owned),
    );
    Ok(())
}

fn validate_pci_iommu_input_runner_args(
    args: &[String],
    selected: bool,
    protected: bool,
) -> Result<()> {
    if !selected {
        return Ok(());
    }
    validate_pci_iommu_input_selection(TargetArch::Aarch64, true, false, protected)?;
    let expected: Vec<_> = PCI_IOMMU_INPUT_WORKLOAD_ARGS_V1
        .chunks_exact(2)
        .map(|pair| pair[1])
        .collect();
    let actual: Vec<_> = args
        .iter()
        .filter(|arg| pci_iommu_input_reserved_arg(arg))
        .map(String::as_str)
        .collect();
    if actual != expected {
        bail!("PCI_IOMMU_INPUT_RUNNER_ARGUMENT_MISMATCH");
    }
    Ok(())
}

fn automatic_input_transports(
    pci_selected: bool,
    mmio_requested: bool,
    usb_requested: bool,
) -> (bool, bool) {
    (
        !pci_selected && mmio_requested,
        !pci_selected && usb_requested,
    )
}

#[cfg(test)]
mod pci_iommu_input_tests {
    use super::*;

    #[test]
    fn pci_iommu_input_workload_is_explicit_modern_and_has_no_mmio_input() {
        let mut args = vec!["-m".to_string(), "2048".to_string()];
        append_pci_iommu_input_workload(&mut args, TargetArch::Aarch64, true, false, false)
            .unwrap();
        let devices: Vec<_> = args
            .windows(2)
            .filter(|p| p[0] == "-device")
            .map(|p| p[1].as_str())
            .collect();
        assert_eq!(devices.len(), 3);
        assert_eq!(
            devices[0],
            "virtio-iommu-pci,addr=0x2,boot-bypass=off,granule=4k"
        );
        assert_eq!(
            devices[1],
            "virtio-keyboard-pci,id=virtio-kbd0,addr=0x3,iommu_platform=on,disable-legacy=on"
        );
        assert_eq!(
            devices[2],
            "virtio-mouse-pci,id=virtio-mouse0,addr=0x4,iommu_platform=on,disable-legacy=on"
        );
        assert!(
            !args
                .iter()
                .any(|a| a.contains("virtio-mmio") || a.contains("virtio-keyboard-device"))
        );
        assert_eq!(args.iter().filter(|a| a.as_str() == "-fw_cfg").count(), 2);
    }

    #[test]
    fn pci_iommu_input_rejects_wrong_or_protected_selection_without_mutation() {
        for (arch, iommu, mixed, protected) in [
            (TargetArch::X86_64, true, false, false),
            (TargetArch::Aarch64, false, false, false),
            (TargetArch::Aarch64, true, true, false),
            (TargetArch::Aarch64, true, false, true),
        ] {
            let mut args = vec!["-m".to_string(), "2048".to_string()];
            let before = args.clone();
            assert!(
                append_pci_iommu_input_workload(&mut args, arch, iommu, mixed, protected).is_err()
            );
            assert_eq!(args, before);
        }
    }

    #[test]
    fn pci_iommu_input_rejects_composed_or_replayed_workload_without_repair() {
        for value in [
            "virtio-keyboard-device,bus=virtio-mmio-bus.3",
            "virtio-mouse-pci",
            "virtio-tablet-pci",
            "virtio-input-host-pci",
            "virtio-iommu-pci",
            "name=opt/kagiroi/iommu_on,string=1",
            "name=opt/kagiroi/iommu_backend_virtio,string=1",
        ] {
            let mut args = vec!["-device".to_string(), value.to_string()];
            let before = args.clone();
            assert!(
                append_pci_iommu_input_workload(&mut args, TargetArch::Aarch64, true, false, false)
                    .is_err()
            );
            assert_eq!(args, before);
        }
        let mut args = Vec::new();
        append_pci_iommu_input_workload(&mut args, TargetArch::Aarch64, true, false, false)
            .unwrap();
        let before = args.clone();
        assert!(
            append_pci_iommu_input_workload(&mut args, TargetArch::Aarch64, true, false, false)
                .is_err()
        );
        assert_eq!(args, before);
    }

    #[test]
    fn pci_iommu_input_runner_checks_exact_workload_and_rejects_fixed_context() {
        let mut args = Vec::new();
        append_pci_iommu_input_workload(&mut args, TargetArch::Aarch64, true, false, false)
            .unwrap();
        assert!(validate_pci_iommu_input_runner_args(&args, true, false).is_ok());
        assert!(validate_pci_iommu_input_runner_args(&args, true, true).is_err());
        assert!(validate_pci_iommu_input_runner_args(&[], true, false).is_err());
        let mut legacy = args.clone();
        legacy[7] = "virtio-keyboard-pci,id=virtio-kbd0,addr=0x3,iommu_platform=off".to_string();
        assert!(validate_pci_iommu_input_runner_args(&legacy, true, false).is_err());
        let mut duplicate = args.clone();
        duplicate.extend([
            "-device".into(),
            "virtio-keyboard-device,bus=virtio-mmio-bus.3".into(),
        ]);
        assert!(validate_pci_iommu_input_runner_args(&duplicate, true, false).is_err());
        assert!(validate_pci_iommu_input_runner_args(&duplicate, false, false).is_ok());
    }
}

#[derive(Default, Debug, Clone)]
pub struct RunOptions {
    pub(crate) gdb_capture: Option<crate::qemu::gdb_capture::CaptureConfig>,
    pub arch: TargetArch,
    pub qemu_binary: Option<String>,
    pub headless: bool,
    pub timeout: Option<Duration>,
    /// QEMU stderr をファイルへリダイレクトする場合のパス
    pub qemu_stderr_log: Option<PathBuf>,
    pub qmp_event_log: bool,
    /// `--screendump-seq` needs a surface QEMU can copy, even without a window.
    pub screendump_active: bool,
    /// Reads the guest's memory from outside; the loaded kernel is verified before it runs.
    pub(crate) initial_export_capture: bool,
    pub(crate) initial_export_window: crate::cmd::run::InitialExportCaptureWindow,
    pub(crate) initial_export_dawn_visual: bool,
    /// Fixed hello apply/restore profile inside the token-free diagnostic.
    pub(crate) initial_export_hello_hotload: bool,
    /// Fixed two-boot storage diagnostic with its run-owned disk.
    pub(crate) initial_export_storage: bool,
    #[cfg(unix)]
    pub(crate) gpu_visual_capture: Option<Arc<Mutex<gpu_scanout_visual::ScanoutVisuals>>>,
    #[cfg(unix)]
    pub(crate) gpu_probe_run: Option<Arc<gpu_probe_dispatch::GpuProbeRun>>,
    /// Fixed shell keyboard program; serviced only by the run loop's QMP owner.
    #[cfg(unix)]
    pub(crate) fixed_key_input: Option<Arc<fixed_key_input::FixedKeyInputPortV1>>,
    pub strict_no_build_aarch64_artifacts: Option<StrictNoBuildAarch64ArtifactSnapshot>,
    #[cfg(unix)]
    pub strict_no_build_qemu_executable_snapshot: Option<QemuExecutablePrivateSnapshot>,
    pub strict_no_build_aarch64_ram_backend: Option<StrictNoBuildAarch64RamBackendSnapshot>,
    /// Exact primary-serial launch HEAD. Captured before launch and any auth handoff.
    pub prevalidated_workspace_head: Option<String>,
    pub serial_pipe_path: Option<PathBuf>,
    pub serial_fifo_log: Arc<Mutex<Option<PathBuf>>>,
    /// QEMU -display の明示指定（例: sdl, gtk, cocoa, vnc=127.0.0.1:1, egl-headless）
    pub display_backend: Option<String>,
    pub with_net: bool,
    /// `--net-isolated`: the guest has its network card and nothing outside it.
    pub net_isolated: bool,
    pub pci_iommu_input: bool,
    /// `run --desktop`: a person uses this guest, and its QMP has no address.
    pub desktop: bool,
    pub host_view: Option<crate::cmd::desktop_host_view::HostViewOptions>,
    pub hostfwd_udp: Vec<u16>,
    pub net_dump: Option<PathBuf>,
    pub dev_hotload: Option<crate::cmd::dev_hotload::DevHotloadRunConfig>,
}

impl RunOptions {
    fn requires_exact_load(&self) -> bool {
        self.initial_export_capture
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UdpHostForward {
    host_port: u16,
    guest_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct QemuNetworkPlan {
    managed_netdev: bool,
    /// No network card at all.
    without_nic: bool,
    isolated: bool,
    udp_host_forwards: Vec<UdpHostForward>,
}

impl QemuNetworkPlan {
    /// The start of `-netdev`. Without `restrict` the guest reaches whatever
    /// this computer reaches, and at 10.0.2.2 the services on its 127.0.0.1.
    fn user_netdev(&self) -> String {
        let restrict = if self.isolated { ",restrict=on" } else { "" };
        format!("user,id=net0{restrict}")
    }

    /// QEMU adds a network card with full access when nothing names one, so a
    /// run without `--with-net` has to say that it wants none.
    fn no_nic_args(&self) -> &'static [&'static str] {
        if self.without_nic {
            &["-nic", "none"]
        } else {
            &[]
        }
    }

    /// The forwards' part of `-netdev user`. The host side is this machine
    /// only: without an address QEMU listens on every interface.
    fn hostfwd_options(&self) -> String {
        self.udp_host_forwards
            .iter()
            .map(|forward| {
                format!(
                    ",hostfwd=udp:127.0.0.1:{}-:{}",
                    forward.host_port, forward.guest_port
                )
            })
            .collect()
    }
}

fn extra_qemu_args_have_netdev(extra_qemu_args: &[String]) -> bool {
    extra_qemu_args.iter().any(|arg| {
        arg.split_ascii_whitespace()
            .any(|token| token == "-netdev" || token.starts_with("-netdev="))
    })
}

fn extra_qemu_args_have_nic(extra_qemu_args: &[String]) -> bool {
    extra_qemu_args.iter().any(|arg| {
        arg.split_ascii_whitespace().any(|token| {
            matches!(token, "-nic" | "-net")
                || token.starts_with("-nic=")
                || token.starts_with("-net=")
        })
    })
}

fn qemu_network_plan(run_opts: &RunOptions, extra_qemu_args: &[String]) -> Result<QemuNetworkPlan> {
    let custom_netdev = extra_qemu_args_have_netdev(extra_qemu_args);
    if run_opts.net_isolated && !run_opts.hostfwd_udp.is_empty() {
        // QEMU delivers the forwarded packet and drops the guest's answer.
        bail!("NET_ISOLATED_DROPS_HOSTFWD_REPLIES: use hostfwd_udp without net_isolated");
    }
    if !run_opts.with_net {
        if run_opts.net_isolated {
            bail!("NET_ISOLATED_WITH_NET_REQUIRED: net_isolated requires with_net=true");
        }
        if !run_opts.hostfwd_udp.is_empty() {
            bail!("HOSTFWD_WITH_NET_REQUIRED: hostfwd_udp requires with_net=true");
        }
        if run_opts.net_dump.is_some() {
            bail!("NET_DUMP_WITH_NET_REQUIRED: net_dump requires with_net=true");
        }
        if custom_netdev {
            bail!("CUSTOM_NETDEV_WITH_NET_REQUIRED: custom -netdev requires with_net=true");
        }
        return Ok(QemuNetworkPlan {
            managed_netdev: false,
            // The initial-export capture adds and checks its own.
            without_nic: !run_opts.initial_export_capture
                && !extra_qemu_args_have_nic(extra_qemu_args),
            isolated: false,
            udp_host_forwards: Vec::new(),
        });
    }

    if run_opts.hostfwd_udp.contains(&0) {
        bail!("HOSTFWD_PORT_ZERO_INVALID: hostfwd_udp must not contain port 0");
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut forwards = Vec::new();
    for host_port in run_opts.hostfwd_udp.iter().copied() {
        if seen.insert(host_port) {
            forwards.push(UdpHostForward {
                host_port,
                guest_port: host_port,
            });
        }
    }

    if custom_netdev
        && (!forwards.is_empty() || run_opts.net_dump.is_some() || run_opts.net_isolated)
    {
        bail!(
            "CUSTOM_NETDEV_MANAGED_NETWORK_CONFLICT: custom -netdev cannot silently replace managed hostfwd, net_dump or net_isolated configuration"
        );
    }

    Ok(QemuNetworkPlan {
        managed_netdev: !custom_netdev,
        without_nic: false,
        isolated: run_opts.net_isolated,
        udp_host_forwards: forwards,
    })
}

#[cfg(test)]
mod udp_host_forward_tests {
    use super::{QemuNetworkPlan, RunOptions, qemu_network_plan};

    #[test]
    fn host_forwards_listen_on_this_machine_only() {
        let run_opts = RunOptions {
            with_net: true,
            hostfwd_udp: vec![31_599, 31_600, 31_599],
            ..RunOptions::default()
        };
        let plan = qemu_network_plan(&run_opts, &[]).expect("network plan");
        assert_eq!(
            plan.hostfwd_options(),
            ",hostfwd=udp:127.0.0.1:31599-:31599,hostfwd=udp:127.0.0.1:31600-:31600"
        );
    }

    #[test]
    fn a_guest_gets_only_the_network_that_was_asked_for() {
        let none = qemu_network_plan(&RunOptions::default(), &[]).unwrap();
        assert!(!none.managed_netdev);
        assert_eq!(none.no_nic_args(), ["-nic", "none"]);
        // Said already, by the caller or by the desktop profile.
        for named in ["-nic", "-nic=none", "-net none"] {
            let plan = qemu_network_plan(&RunOptions::default(), &[named.to_string()]).unwrap();
            assert!(plan.no_nic_args().is_empty(), "{named}");
        }
        let capture = RunOptions {
            initial_export_capture: true,
            ..RunOptions::default()
        };
        let capture = qemu_network_plan(&capture, &[]).unwrap();
        assert!(capture.no_nic_args().is_empty());

        let open = RunOptions {
            with_net: true,
            ..RunOptions::default()
        };
        let plan = qemu_network_plan(&open, &[]).unwrap();
        assert_eq!(plan.user_netdev(), "user,id=net0");
        assert!(plan.no_nic_args().is_empty());

        let isolated = RunOptions {
            net_isolated: true,
            ..open
        };
        let plan = qemu_network_plan(&isolated, &[]).unwrap();
        assert_eq!(plan.user_netdev(), "user,id=net0,restrict=on");
        let custom = ["-netdev".to_string(), "user,id=custom0".to_string()];
        assert!(qemu_network_plan(&isolated, &custom).is_err());
        for refused in [
            RunOptions {
                with_net: false,
                ..isolated.clone()
            },
            RunOptions {
                hostfwd_udp: vec![31_599],
                ..isolated
            },
        ] {
            assert!(qemu_network_plan(&refused, &[]).is_err());
        }
    }

    #[test]
    fn network_plan_rejects_zero_ports_and_network_options_without_with_net() {
        let zero_scenario = RunOptions {
            with_net: true,
            hostfwd_udp: vec![0],
            ..RunOptions::default()
        };
        assert!(qemu_network_plan(&zero_scenario, &[]).is_err());

        let net_disabled = RunOptions {
            hostfwd_udp: vec![31_599],
            ..RunOptions::default()
        };
        assert!(qemu_network_plan(&net_disabled, &[]).is_err());
    }

    #[test]
    fn custom_netdev_cannot_silently_omit_managed_host_forward() {
        let run_opts = RunOptions {
            with_net: true,
            hostfwd_udp: vec![31_599],
            ..RunOptions::default()
        };
        let custom_netdev = vec!["-netdev".to_string(), "user,id=custom0".to_string()];

        let error = qemu_network_plan(&run_opts, &custom_netdev)
            .expect_err("managed host forward must not be omitted");
        assert!(
            error
                .to_string()
                .contains("CUSTOM_NETDEV_MANAGED_NETWORK_CONFLICT")
        );
    }

    #[test]
    fn custom_netdev_without_managed_network_state_is_arch_independent() {
        let run_opts = RunOptions {
            with_net: true,
            ..RunOptions::default()
        };
        let custom_netdev = vec!["-netdev=user,id=custom0".to_string()];

        assert_eq!(
            qemu_network_plan(&run_opts, &custom_netdev).expect("custom network plan"),
            QemuNetworkPlan {
                managed_netdev: false,
                without_nic: false,
                isolated: false,
                udp_host_forwards: Vec::new(),
            }
        );
    }
}

#[derive(Debug)]
pub struct QemuRunOutcome {
    pub status: Option<ExitStatus>,
    pub timed_out: bool,
    pub duration: Duration,
    pub mapped_executable_identity_verified: bool,
}

fn has_virtio_keyboard_arg(args: &[String]) -> bool {
    args.windows(2).any(|pair| {
        matches!(pair, [flag, value] if flag == "-device" && value.contains("virtio-keyboard"))
    })
}

fn has_spec_hash_fw_cfg_arg(args: &[String]) -> bool {
    args.iter().any(|s| s.contains("kagiroi/spec_hash"))
}

fn has_unix_epoch_seconds_fw_cfg_arg(args: &[String]) -> bool {
    args.iter()
        .any(|s| s.contains("kagiroi/unix_epoch_seconds"))
}

fn host_unix_epoch_seconds() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn inject_unix_epoch_seconds_fw_cfg_arg(qemu_args: &mut Vec<String>, extra_qemu_args: &[String]) {
    inject_unix_epoch_seconds_fw_cfg_arg_with(
        qemu_args,
        extra_qemu_args,
        host_unix_epoch_seconds(),
    );
}

fn inject_unix_epoch_seconds_fw_cfg_arg_with(
    qemu_args: &mut Vec<String>,
    extra_qemu_args: &[String],
    epoch_sec: Option<u64>,
) {
    if has_unix_epoch_seconds_fw_cfg_arg(qemu_args)
        || has_unix_epoch_seconds_fw_cfg_arg(extra_qemu_args)
    {
        return;
    }
    let Some(epoch_sec) = epoch_sec else {
        println!("⚠️ LINUX_REALTIME: host UNIX_EPOCH is unavailable; skip fw_cfg epoch source");
        return;
    };
    println!("🕒 LINUX_REALTIME: fw_cfg {UNIX_EPOCH_SECONDS_FW_CFG_KEY} enabled");
    qemu_args.push("-fw_cfg".to_string());
    qemu_args.push(format!(
        "name={UNIX_EPOCH_SECONDS_FW_CFG_KEY},string={epoch_sec}"
    ));
}

fn has_spec_hash_loader_arg(args: &[String]) -> bool {
    args.iter()
        .any(|s| s.contains("spec_hash_loader.bin") || s.contains("spec_hash_loader"))
        || args
            .iter()
            .any(|s| s.contains("spec_hash.hex") && s.contains("loader"))
}

fn has_fw_cfg_flag(args: &[String], key: &str) -> bool {
    args.iter().any(|s| s.contains(key))
}

fn qemu_args_request_gfxstream_vulkan(args: &[String]) -> bool {
    args.iter().any(|arg| arg.contains("gfxstream-vulkan=on"))
}

fn qmp_establish_timeout_for_args(args: &[String]) -> Duration {
    let default_secs = if qemu_args_request_gfxstream_vulkan(args) {
        GFXSTREAM_VULKAN_QMP_ESTABLISH_TIMEOUT_SECS
    } else {
        DEFAULT_QMP_ESTABLISH_TIMEOUT_SECS
    };
    let secs = std::env::var("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(default_secs);
    Duration::from_secs(secs)
}

#[cfg(test)]
mod qmp_establish_timeout_tests {
    use super::{
        DEFAULT_QMP_ESTABLISH_TIMEOUT_SECS, GFXSTREAM_VULKAN_QMP_ESTABLISH_TIMEOUT_SECS,
        UNIX_EPOCH_SECONDS_FW_CFG_KEY, has_unix_epoch_seconds_fw_cfg_arg,
        inject_unix_epoch_seconds_fw_cfg_arg, qemu_args_request_gfxstream_vulkan,
        qmp_establish_timeout_for_args, write_spec_hash_loader_blob_at,
    };
    use std::time::Duration;
    use std::{env, fs};

    static ENV_TEST_GUARD: crate::env::mutation::TestEnvLock =
        crate::env::mutation::TestEnvLock::new();

    struct EnvGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvGuard {
        fn new(key: &'static str) -> Self {
            Self {
                key,
                prev: env::var(key).ok(),
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(value) = &self.prev {
                crate::env::mutation::set_var(self.key, value);
            } else {
                crate::env::mutation::remove_var(self.key);
            }
        }
    }

    fn lock_env_test_guard() -> crate::env::mutation::TestEnvGuard {
        ENV_TEST_GUARD
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    #[test]
    fn qmp_establish_timeout_keeps_default_for_regular_qemu_args() {
        let _lock = lock_env_test_guard();
        let _guard = EnvGuard::new("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS");
        crate::env::mutation::remove_var("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS");
        let args = vec!["-device".to_string(), "virtio-gpu-device".to_string()];

        assert_eq!(
            qmp_establish_timeout_for_args(&args),
            Duration::from_secs(DEFAULT_QMP_ESTABLISH_TIMEOUT_SECS)
        );
    }

    #[test]
    fn qmp_establish_timeout_extends_for_gfxstream_vulkan() {
        let _lock = lock_env_test_guard();
        let _guard = EnvGuard::new("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS");
        crate::env::mutation::remove_var("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS");
        let args = vec![
            "-device".to_string(),
            "virtio-gpu-rutabaga-device,blob=true,gfxstream-vulkan=on".to_string(),
        ];

        assert!(qemu_args_request_gfxstream_vulkan(&args));
        assert_eq!(
            qmp_establish_timeout_for_args(&args),
            Duration::from_secs(GFXSTREAM_VULKAN_QMP_ESTABLISH_TIMEOUT_SECS)
        );
    }

    #[test]
    fn qmp_establish_timeout_env_override_wins() {
        let _lock = lock_env_test_guard();
        let _guard = EnvGuard::new("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS");
        crate::env::mutation::set_var("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS", "7");
        let args = vec!["virtio-gpu-rutabaga-device,gfxstream-vulkan=on".to_string()];

        assert_eq!(
            qmp_establish_timeout_for_args(&args),
            Duration::from_secs(7)
        );
    }

    #[test]
    fn qmp_establish_timeout_invalid_env_falls_back_to_detected_default() {
        let _lock = lock_env_test_guard();
        let _guard = EnvGuard::new("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS");
        crate::env::mutation::set_var("KAGIROI_QMP_ESTABLISH_TIMEOUT_SECS", "0");
        let args = vec!["virtio-gpu-rutabaga-device,gfxstream-vulkan=on".to_string()];

        assert_eq!(
            qmp_establish_timeout_for_args(&args),
            Duration::from_secs(GFXSTREAM_VULKAN_QMP_ESTABLISH_TIMEOUT_SECS)
        );
    }

    #[test]
    fn unix_epoch_seconds_fw_cfg_is_injected_when_missing() {
        let mut args = vec!["-machine".to_string(), "virt".to_string()];
        inject_unix_epoch_seconds_fw_cfg_arg(&mut args, &[]);

        assert!(has_unix_epoch_seconds_fw_cfg_arg(&args));
        let value = args
            .iter()
            .find_map(|arg| {
                arg.strip_prefix(&format!("name={UNIX_EPOCH_SECONDS_FW_CFG_KEY},string="))
            })
            .expect("injected unix epoch fw_cfg value");
        let epoch = value.parse::<u64>().expect("epoch seconds are decimal");
        assert!(epoch >= 946_684_800);
    }

    #[test]
    fn unix_epoch_seconds_fw_cfg_does_not_override_extra_arg() {
        let mut args = vec!["-machine".to_string(), "virt".to_string()];
        let extra = vec![
            "-fw_cfg".to_string(),
            format!("name={UNIX_EPOCH_SECONDS_FW_CFG_KEY},string=1700000000"),
        ];
        inject_unix_epoch_seconds_fw_cfg_arg(&mut args, &extra);

        assert!(!has_unix_epoch_seconds_fw_cfg_arg(&args));
    }

    #[test]
    fn unix_epoch_seconds_loader_blob_mirrors_fw_cfg_source() {
        let run_dir = env::temp_dir().join(format!(
            "kagiroi-loader-epoch-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time after epoch")
                .as_nanos()
        ));
        let blob = write_spec_hash_loader_blob_at(
            &run_dir,
            None,
            false,
            false,
            Some(1_700_000_000),
            false,
            false,
        )
        .expect("write spec hash loader blob");
        let bytes = fs::read(&blob).expect("read spec hash loader blob");
        let text = String::from_utf8_lossy(&bytes);

        assert!(text.contains("kagiroi_loader=1"));
        assert!(text.contains("unix_epoch_seconds=1700000000"));
        let _ = fs::remove_dir_all(&run_dir);
    }
}

fn kernel_elf_path(arch: TargetArch, release: bool) -> PathBuf {
    let profile = cargo_profile_dir(release);
    out_paths::resolve_cargo_target_dir()
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel")
}

fn is_elf_file(path: &Path) -> bool {
    let mut hdr = [0u8; 4];
    if let Ok(mut f) = fs::File::open(path) {
        if f.read_exact(&mut hdr).is_ok() {
            return &hdr == b"\x7fELF";
        }
    }
    false
}

const AARCH64_BOOT_STACK_MIN_BYTES_V1: u64 = 0x1c_0000;

fn validate_aarch64_el1_stack_symbols_v1<'a>(
    symbols: impl IntoIterator<Item = (&'a str, u64)>,
) -> Result<u64> {
    let names = [
        "__el1_stacks_start",
        "__el1_stacks_end",
        "__boot_stack_start",
        "__boot_stack_end",
        "AARCH64_BOOT_STACK_SIZE",
        "AARCH64_EL1_STACK_SLOT_SIZE",
        "AARCH64_EL1_STACK_CORES",
        "AARCH64_EL1_EMERGENCY_OFFSET",
        "AARCH64_EL1_EMERGENCY_SIZE",
    ];
    let mut found = [None; 9];
    for (name, address) in symbols {
        if let Some(index) = names.iter().position(|expected| *expected == name) {
            if found[index].replace(address).is_some() {
                bail!("AARCH64_EL1_STACK_SYMBOL_DUPLICATE: {name}");
            }
        }
    }
    let values: Vec<u64> = found
        .into_iter()
        .zip(names)
        .map(|(value, name)| {
            value.with_context(|| format!("AARCH64_EL1_STACK_SYMBOL_MISSING: {name}"))
        })
        .collect::<Result<_>>()?;
    let [
        start,
        end,
        boot_start,
        boot_end,
        normal_bytes,
        slot_bytes,
        cores,
        emergency_offset,
        emergency_bytes,
    ]: [u64; 9] = values
        .try_into()
        .map_err(|_| anyhow::anyhow!("AARCH64_EL1_STACK_SYMBOL_SHAPE"))?;
    anyhow::ensure!(
        normal_bytes == AARCH64_BOOT_STACK_MIN_BYTES_V1
            && slot_bytes == 0x20_0000
            && cores == 4
            && emergency_offset == 0x2_0000
            && emergency_bytes == 0x1_0000,
        "AARCH64_EL1_STACK_GEOMETRY_CONSTANTS_INVALID"
    );
    anyhow::ensure!(
        start >= 0x4000_0000
            && start % slot_bytes == 0
            && start.checked_add(0x80_0000) == Some(end)
            && end <= 0x8000_0000
            && end.checked_sub(normal_bytes) == Some(boot_start)
            && boot_end == end,
        "AARCH64_EL1_STACK_RESERVED_BOUNDS_INVALID"
    );
    validate_aarch64_boot_stack_bounds_v1(Some(boot_start), Some(boot_end))
}

fn validate_aarch64_boot_stack_bounds_v1(start: Option<u64>, end: Option<u64>) -> Result<u64> {
    let start = start.context("AARCH64_BOOT_STACK_SYMBOL_MISSING: __boot_stack_start")?;
    let end = end.context("AARCH64_BOOT_STACK_SYMBOL_MISSING: __boot_stack_end")?;
    let byte_len = end
        .checked_sub(start)
        .context("AARCH64_BOOT_STACK_BOUNDS_REVERSED")?;
    if start & 0xfff != 0 || end & 0xfff != 0 {
        bail!("AARCH64_BOOT_STACK_BOUNDS_UNALIGNED");
    }
    if byte_len < AARCH64_BOOT_STACK_MIN_BYTES_V1 {
        bail!(
            "AARCH64_BOOT_STACK_BUDGET_TOO_SMALL: observed=0x{byte_len:x} required=0x{AARCH64_BOOT_STACK_MIN_BYTES_V1:x}"
        );
    }
    Ok(end)
}

fn resolve_spec_hash_loader_addr(kernel_path: &Path) -> Result<u64> {
    let data = fs::read(kernel_path).with_context(|| {
        format!(
            "spec_hash loader シンボル用 ELF 読み込みに失敗: {}",
            kernel_path.display()
        )
    })?;
    let obj = object::File::parse(&*data).with_context(|| {
        format!(
            "spec_hash loader ELF の解析に失敗: {}",
            kernel_path.display()
        )
    })?;
    if obj.architecture() == Architecture::Aarch64 {
        validate_aarch64_el1_stack_symbols_v1(
            obj.symbols()
                .filter_map(|symbol| symbol.name().ok().map(|name| (name, symbol.address()))),
        )?;
    }
    let mut boot_stack_start = None;
    let mut boot_stack_end = None;
    for sym in obj.symbols() {
        if let Ok(name) = sym.name() {
            match name {
                "__boot_stack_start" => boot_stack_start = Some(sym.address()),
                "__boot_stack_end" => boot_stack_end = Some(sym.address()),
                _ => {}
            }
        }
    }
    if boot_stack_start.is_some() || boot_stack_end.is_some() {
        let stack_end = validate_aarch64_boot_stack_bounds_v1(boot_stack_start, boot_stack_end)?;
        return kagiroi_artifact_stream_host::aarch64_boot_image::spec_hash_loader_address(
            &obj, stack_end,
        );
    }
    if let Ok(raw) = std::env::var("KAGIROI_SPEC_HASH_LOADER_ADDR") {
        if let Ok(addr) = parse_u64_hex(&raw) {
            return Ok(addr);
        }
    }
    bail!(
        "spec_hash loader シンボルが見つかりません: {} (__boot_stack_end)",
        kernel_path.display()
    )
}

#[cfg(unix)]
fn resolve_strict_spec_hash_loader_addr_from_verified_file(
    kernel_file: &mut fs::File,
    expected: &StrictNoBuildArtifactIdentity,
) -> Result<(
    u64,
    Option<initial_export_authority::InitialExportAuthorityElfV1>,
)> {
    let fd = kernel_file.as_raw_fd();
    if expected.len == 0
        || expected.len > STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES
        || !strict_no_build_fd_is_close_on_exec(fd)?
        || !strict_no_build_fstat_identity_matches(expected, fd)?
    {
        bail!("STRICT_NO_BUILD_AARCH64_LOADER_ELF_FD_IDENTITY_INVALID");
    }
    kernel_file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::with_capacity(usize::try_from(expected.len)?);
    let mut digest = HostSha256::new("STRICT_NO_BUILD_AARCH64_LOADER_ELF")?;
    let mut observed = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = kernel_file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        observed = observed
            .checked_add(read as u64)
            .context("strict loader ELF length overflow")?;
        if observed > expected.len || observed > STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES {
            bail!("STRICT_NO_BUILD_AARCH64_LOADER_ELF_CHANGED_DURING_READ");
        }
        digest.update(&buffer[..read])?;
        bytes.extend_from_slice(&buffer[..read]);
    }
    buffer.fill(0);
    kernel_file.seek(SeekFrom::Start(0))?;
    if observed != expected.len
        || digest.finalize()? != expected.sha256
        || !strict_no_build_fstat_identity_matches(expected, fd)?
    {
        bail!("STRICT_NO_BUILD_AARCH64_LOADER_ELF_DIGEST_OR_IDENTITY_INVALID");
    }
    let object_file = object::File::parse(bytes.as_slice())
        .context("STRICT_NO_BUILD_AARCH64_LOADER_ELF_PARSE_FAILED")?;
    if object_file.format() != BinaryFormat::Elf
        || object_file.architecture() != Architecture::Aarch64
        || object_file.endianness() != Endianness::Little
        || !object_file.is_64()
        || object_file.kind() != ObjectKind::Executable
    {
        bail!("STRICT_NO_BUILD_AARCH64_LOADER_ELF_CONTRACT_INVALID");
    }
    let boot_stack_end = validate_aarch64_el1_stack_symbols_v1(
        object_file
            .symbols()
            .filter_map(|symbol| symbol.name().ok().map(|name| (name, symbol.address()))),
    )
    .context("STRICT_NO_BUILD_AARCH64_EL1_STACK_CONTRACT_INVALID")?;
    let initial_export_authority =
        initial_export_authority::resolve_optional(&bytes, expected.sha256)?;
    Ok((
        kagiroi_artifact_stream_host::aarch64_boot_image::spec_hash_loader_address(
            &object_file,
            boot_stack_end,
        )?,
        initial_export_authority,
    ))
}

#[cfg(test)]
mod aarch64_boot_stack_contract_tests {
    use super::{AARCH64_BOOT_STACK_MIN_BYTES_V1, validate_aarch64_boot_stack_bounds_v1};

    #[test]
    fn aarch64_boot_stack_accepts_the_exact_initial_pair_budget() {
        let start = 0x8333_f000;
        assert_eq!(
            validate_aarch64_boot_stack_bounds_v1(
                Some(start),
                Some(start + AARCH64_BOOT_STACK_MIN_BYTES_V1),
            )
            .expect("exact boot stack budget"),
            start + AARCH64_BOOT_STACK_MIN_BYTES_V1
        );
    }

    #[test]
    fn aarch64_boot_stack_rejects_under_budget_or_malformed_symbols() {
        let start = 0x8333_f000;
        let under_budget = validate_aarch64_boot_stack_bounds_v1(
            Some(start),
            Some(start + AARCH64_BOOT_STACK_MIN_BYTES_V1 - 0x1000),
        )
        .expect_err("under-budget boot stack");
        assert!(
            under_budget
                .to_string()
                .contains("AARCH64_BOOT_STACK_BUDGET_TOO_SMALL")
        );
        assert!(validate_aarch64_boot_stack_bounds_v1(None, Some(start)).is_err());
        assert!(validate_aarch64_boot_stack_bounds_v1(Some(start), None).is_err());
        assert!(
            validate_aarch64_boot_stack_bounds_v1(Some(start + 1), Some(start + 0x20_0001))
                .is_err()
        );
        assert!(validate_aarch64_boot_stack_bounds_v1(Some(start + 0x1000), Some(start)).is_err());
    }

    #[test]
    fn aarch64_el1_stacks_require_all_cores_reserved_guards_and_loader_after_all_slots() {
        let symbols = [
            ("__el1_stacks_start", 0x6000_0000),
            ("__el1_stacks_end", 0x6080_0000),
            ("__boot_stack_start", 0x6064_0000),
            ("__boot_stack_end", 0x6080_0000),
            ("AARCH64_BOOT_STACK_SIZE", 0x1c_0000),
            ("AARCH64_EL1_STACK_SLOT_SIZE", 0x20_0000),
            ("AARCH64_EL1_STACK_CORES", 4),
            ("AARCH64_EL1_EMERGENCY_OFFSET", 0x2_0000),
            ("AARCH64_EL1_EMERGENCY_SIZE", 0x1_0000),
        ];
        assert_eq!(
            super::validate_aarch64_el1_stack_symbols_v1(symbols).unwrap(),
            0x6080_0000
        );
        for index in 0..symbols.len() {
            let mut bad = symbols;
            bad[index].1 ^= 0x1000;
            assert!(
                super::validate_aarch64_el1_stack_symbols_v1(bad).is_err(),
                "index {index}"
            );
            assert!(
                super::validate_aarch64_el1_stack_symbols_v1(
                    symbols
                        .iter()
                        .enumerate()
                        .filter_map(|(i, row)| (i != index).then_some(*row))
                )
                .is_err()
            );
            assert!(
                super::validate_aarch64_el1_stack_symbols_v1(
                    symbols.into_iter().chain([symbols[index]])
                )
                .is_err()
            );
        }
        let mut old_64k = symbols;
        old_64k[4].1 = 0x1_0000;
        assert!(super::validate_aarch64_el1_stack_symbols_v1(old_64k).is_err());
    }
}

// Keep in sync with kernel/src/arch/aarch64/mod.rs.
const SPEC_HASH_LOADER_LEN: usize = 256;

fn build_spec_hash_loader_blob(
    spec_hex: Option<&str>,
    iommu_on: bool,
    iommu_backend_virtio: bool,
    unix_epoch_seconds: Option<u64>,
    fido_port: bool,
    fido_probe: bool,
    live_key: Option<&str>,
) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    buffer.extend_from_slice(b"kagiroi_loader=1\n");
    if let Some(spec_hex) = spec_hex {
        buffer.extend_from_slice(b"spec_hash=");
        buffer.extend_from_slice(spec_hex.as_bytes());
        buffer.push(b'\n');
    }
    if iommu_on {
        buffer.extend_from_slice(b"iommu_on=1\n");
    }
    if iommu_backend_virtio {
        buffer.extend_from_slice(b"iommu_backend_virtio=1\n");
    }
    if let Some(epoch_sec) = unix_epoch_seconds {
        buffer.extend_from_slice(b"unix_epoch_seconds=");
        buffer.extend_from_slice(epoch_sec.to_string().as_bytes());
        buffer.push(b'\n');
    }
    if fido_port {
        buffer.extend_from_slice(b"fido_transport=mmio6-port1-v1\n");
        if fido_probe {
            buffer.extend_from_slice(b"fido_probe=init-getinfo-v1\n");
        }
    }
    if let Some(key) = live_key {
        // The one value a start can do without: no newer Kernel code then.
        let line = format!("live_key={key}\n");
        if buffer.len() + line.len() <= SPEC_HASH_LOADER_LEN {
            buffer.extend_from_slice(line.as_bytes());
        } else {
            println!("ℹ️ desktop: カーネルを動かしたまま替える鍵を渡す場所がありません");
        }
    }
    if buffer.len() > SPEC_HASH_LOADER_LEN {
        bail!(
            "spec_hash loader の長さが上限を超えています (len={}, max={})",
            buffer.len(),
            SPEC_HASH_LOADER_LEN
        );
    }
    buffer.resize(SPEC_HASH_LOADER_LEN, 0);
    Ok(buffer)
}

#[cfg(unix)]
#[derive(Debug)]
struct StrictNoBuildLinkedSpecHashLoaderBinding {
    private: StrictNoBuildLinkedSnapshot,
}

#[cfg(unix)]
impl StrictNoBuildLinkedSpecHashLoaderBinding {
    fn prepare(
        spec_hex: Option<&str>,
        iommu_on: bool,
        iommu_backend_virtio: bool,
        unix_epoch_seconds: Option<u64>,
    ) -> Result<Self> {
        let bytes = build_spec_hash_loader_blob(
            spec_hex,
            iommu_on,
            iommu_backend_virtio,
            unix_epoch_seconds,
            false,
            false,
            None,
        )?;
        let expected_sha256 = Sha256::digest(&bytes).into();
        let mut source = io::Cursor::new(bytes);
        let private = create_strict_no_build_linked_snapshot(
            &mut source,
            SPEC_HASH_LOADER_LEN as u64,
            expected_sha256,
            SPEC_HASH_LOADER_LEN as u64,
            "STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER",
        )?;
        Ok(Self { private })
    }

    fn projected_path(&self) -> &Path {
        self.private.projected_path()
    }

    fn expected_bytes(&self) -> Result<Vec<u8>> {
        self.private.expected_bytes()
    }

    fn revalidate_linked(&self) -> Result<()> {
        self.private
            .revalidate_linked_identity("STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER")
    }

    fn consume_after_verified_load(&mut self) -> Result<()> {
        self.private
            .revalidate_linked_identity("STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER")?;
        let mut digest = HostSha256::new("STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER")?;
        let bytes = self.private.expected_bytes()?;
        digest.update(&bytes)?;
        if digest.finalize()? != self.private.identity.sha256 {
            bail!("STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER_LINKED_CONTENT_CHANGED");
        }
        self.private
            .unlink_after_identity_revalidation("STRICT_NO_BUILD_AARCH64_SPEC_HASH_LOADER")
    }
}

#[cfg(unix)]
fn strict_linked_spec_hash_loader_arg(
    loader_address: u64,
    binding: &StrictNoBuildLinkedSpecHashLoaderBinding,
) -> String {
    format!(
        "loader,addr=0x{loader_address:x},file={},force-raw=on",
        binding.projected_path().display()
    )
}

fn write_spec_hash_loader_blob(
    spec_hex: Option<&str>,
    iommu_on: bool,
    iommu_backend_virtio: bool,
    unix_epoch_seconds: Option<u64>,
    fido_port: bool,
    fido_probe: bool,
) -> Result<PathBuf> {
    let run_dir = out_paths::resolve_run_dir();
    write_spec_hash_loader_blob_at(
        &run_dir,
        spec_hex,
        iommu_on,
        iommu_backend_virtio,
        unix_epoch_seconds,
        fido_port,
        fido_probe,
    )
}

fn write_spec_hash_loader_blob_at(
    run_dir: &Path,
    spec_hex: Option<&str>,
    iommu_on: bool,
    iommu_backend_virtio: bool,
    unix_epoch_seconds: Option<u64>,
    fido_port: bool,
    fido_probe: bool,
) -> Result<PathBuf> {
    fs::create_dir_all(run_dir).with_context(|| {
        format!(
            "spec_hash loader 出力ディレクトリ作成に失敗: {}",
            run_dir.display()
        )
    })?;
    let path = run_dir.join("spec_hash_loader.bin");
    let buffer = build_spec_hash_loader_blob(
        spec_hex,
        iommu_on,
        iommu_backend_virtio,
        unix_epoch_seconds,
        fido_port,
        fido_probe,
        crate::cmd::live_core::kernel_key(),
    )?;
    fs::write(&path, &buffer)
        .with_context(|| format!("spec_hash loader 出力に失敗: {}", path.display()))?;
    Ok(path)
}

fn parse_u64_hex(raw: &str) -> Result<u64> {
    let trimmed = raw.trim();
    if let Some(s) = trimmed.strip_prefix("0x") {
        u64::from_str_radix(s, 16).context("hex parse")
    } else {
        u64::from_str_radix(trimmed, 16).context("hex parse")
    }
}

pub fn ensure_virtio_keyboard_arg(args: &mut Vec<String>, reason: &str) {
    if has_virtio_keyboard_arg(args) {
        return;
    }
    let iommu_on = args.iter().any(|s| s.contains("virtio-iommu-pci"));
    let host_os = std::env::consts::OS;
    println!(
        "🧪 serial input: virtio-keyboard-pci(id=virtio-kbd0) を自動追加します ({})",
        reason
    );
    args.push("-device".to_string());
    let mut dev = "virtio-keyboard-pci,id=virtio-kbd0".to_string();
    if let Some(suffix) = input_display_suffix() {
        dev.push_str(&suffix);
    }
    if iommu_on && input_iommu_enabled(host_os) {
        dev.push_str(",iommu_platform=on,disable-legacy=on");
    }
    args.push(dev);
}

fn has_virtio_mouse_arg(args: &[String]) -> bool {
    args.windows(2).any(
        |pair| matches!(pair, [flag, value] if flag == "-device" && value.contains("virtio-mouse")),
    )
}

fn has_virtio_tablet_arg(args: &[String]) -> bool {
    args.windows(2).any(
        |pair| matches!(pair, [flag, value] if flag == "-device" && value.contains("virtio-tablet")),
    )
}

fn has_virtio_pointer_arg(args: &[String]) -> bool {
    has_virtio_mouse_arg(args) || has_virtio_tablet_arg(args)
}

fn input_display_id() -> Option<String> {
    let env = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY").ok();
    let host_os = std::env::consts::OS;
    if env.is_none() && host_os == "macos" {
        // macOS/HVF + cocoa は display/head ルーティングで物理キーが落ちるため既定は無効化。
        return None;
    }
    let force_default = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY_FORCE")
        .ok()
        .map(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "1" || v == "on" || v == "true" || v == "yes"
        })
        .unwrap_or(false);
    let default_display = if host_os == "macos" {
        "default"
    } else {
        "video0"
    };
    let display = env.as_deref().unwrap_or(default_display).trim();
    if display.is_empty()
        || display.eq_ignore_ascii_case("none")
        || display.eq_ignore_ascii_case("off")
    {
        None
    } else if host_os == "macos"
        && (display.eq_ignore_ascii_case("default") || display.eq_ignore_ascii_case("auto"))
    {
        if !force_default {
            if env.is_some()
                && !WARNED_INPUT_DISPLAY_DEFAULT_MACOS.swap(true, AtomicOrdering::Relaxed)
            {
                println!(
                    "⚠️ macOS では KAGIROI_QEMU_INPUT_DISPLAY=default/auto を無視します (display/head ルーティングを抑止, force=1 で許可)"
                );
            }
            None
        } else {
            Some("default".to_string())
        }
    } else if display.eq_ignore_ascii_case("default") || display.eq_ignore_ascii_case("auto") {
        // 明示指定時のみ "default" を有効化。
        if env.is_some() {
            Some("default".to_string())
        } else {
            Some(default_display.to_string())
        }
    } else {
        Some(display.to_string())
    }
}

fn input_display_suffix() -> Option<String> {
    input_display_id().map(|id| format!(",display={},head=0", id))
}

fn input_display_suffix_mmio(host_os: &str) -> Option<String> {
    let explicit = std::env::var("KAGIROI_QEMU_INPUT_DISPLAY").ok();
    if let Some(ref raw) = explicit {
        let v = raw.trim();
        if v.is_empty() || v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("off") {
            return None;
        }
    }
    if let Some(id) = input_display_id() {
        return Some(format!(",display={},head=0", id));
    }
    if host_os == "macos" {
        // macOS で display が明示的に無効化された場合は付与しない。
        return None;
    }
    None
}

fn input_iommu_enabled(host_os: &str) -> bool {
    let env = std::env::var("KAGIROI_QEMU_INPUT_IOMMU").ok();
    let default_on = host_os != "macos";
    match env.as_deref() {
        Some("0") | Some("off") | Some("false") | Some("no") => false,
        Some("1") | Some("on") | Some("true") | Some("yes") => true,
        _ => default_on,
    }
}

fn env_flag(key: &str) -> Option<bool> {
    let value = std::env::var(key).ok()?;
    let lowered = value.trim().to_ascii_lowercase();
    if lowered.is_empty() {
        return None;
    }
    match lowered.as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" | "none" => Some(false),
        _ => None,
    }
}

fn virtio_kbd_enabled() -> bool {
    env_flag("KAGIROI_VIRTIO_KBD").unwrap_or(true)
}

fn virtio_pointer_enabled() -> bool {
    if let Some(flag) = env_flag("KAGIROI_VIRTIO_PTR") {
        return flag;
    }
    !matches!(
        std::env::var("KAGIROI_VIRTIO_POINTER").ok().as_deref(),
        Some("none" | "off" | "false" | "0")
    )
}

fn usb_kbd_enabled(base: bool) -> bool {
    env_flag("KAGIROI_USB_KBD").unwrap_or(base)
}

fn usb_ptr_enabled(base: bool) -> bool {
    env_flag("KAGIROI_USB_PTR").unwrap_or(base)
}

fn display_backend_override(run_opts: &RunOptions) -> Option<String> {
    let cli = run_opts.display_backend.as_deref();
    let env = std::env::var("KAGIROI_QEMU_DISPLAY").ok();
    let raw = cli.or(env.as_deref())?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(vnc_on_this_computer(trimmed))
    }
}

/// QEMU takes a VNC display without an address (`vnc=:1`) to mean every network
/// interface, and there is no password. Read it as this computer. An address
/// somebody wrote is theirs, and the WebSocket follows the display's address.
fn vnc_on_this_computer(backend: &str) -> String {
    match backend.strip_prefix("vnc=:") {
        Some(display) => format!("vnc=127.0.0.1:{display}"),
        None => backend.to_string(),
    }
}

#[test]
fn a_vnc_display_without_an_address_stays_on_this_computer() {
    for (given, used) in [
        ("vnc=:1", "vnc=127.0.0.1:1"),
        ("vnc=:1,websocket=5701", "vnc=127.0.0.1:1,websocket=5701"),
        ("vnc=0.0.0.0:1", "vnc=0.0.0.0:1"),
        ("vnc=unix:/tmp/a", "vnc=unix:/tmp/a"),
        ("cocoa,gl=off", "cocoa,gl=off"),
    ] {
        assert_eq!(vnc_on_this_computer(given), used);
    }
}

pub fn virtio_pointer_kind(host_os: &str) -> &'static str {
    let env = std::env::var("KAGIROI_VIRTIO_POINTER").ok();
    let default_kind = if host_os == "macos" {
        // macOS/HVF では tablet 併用で virtio-kbd が死ぬため、既定は mouse に寄せる。
        "mouse"
    } else {
        "mouse"
    };
    match env.as_deref() {
        Some("mouse") => "mouse",
        Some("tablet") => "tablet",
        Some("auto") | None => default_kind,
        Some(_) => default_kind,
    }
}

fn cocoa_display_arg(default_full_grab: bool) -> String {
    let full_grab = std::env::var("KAGIROI_QEMU_FULL_GRAB")
        .ok()
        .map(|v| {
            let val = v.trim().to_ascii_lowercase();
            !(val == "0" || val == "off" || val == "false")
        })
        .unwrap_or(default_full_grab);
    if full_grab {
        "cocoa,full-grab=on".to_string()
    } else {
        "cocoa,full-grab=off".to_string()
    }
}

fn cocoa_display_arg_with_gl(default_full_grab: bool, gl_off: bool) -> String {
    let mut arg = cocoa_display_arg(default_full_grab);
    if gl_off {
        arg.push_str(",gl=off");
    }
    arg
}

fn default_full_grab(host_os: &str, virtio_input_active: bool, usb_input: bool) -> bool {
    if usb_input {
        return true;
    }
    virtio_input_active && virtio_pointer_kind(host_os) == "mouse"
}

fn qemu_edid_enabled(host_os: &str) -> bool {
    let env = std::env::var("KAGIROI_QEMU_EDID").ok();
    let default_on = host_os != "macos";
    match env.as_deref() {
        Some("0") | Some("off") | Some("false") | Some("no") => false,
        Some("1") | Some("on") | Some("true") | Some("yes") => true,
        _ => default_on,
    }
}

fn auto_virtio_input_enabled(_host_os: &str) -> bool {
    let env = std::env::var("KAGIROI_AUTO_VIRTIO_INPUT").ok();
    let default_on = false;
    match env.as_deref() {
        Some("0") | Some("off") | Some("false") | Some("no") => false,
        Some("1") | Some("on") | Some("true") | Some("yes") => true,
        _ => default_on,
    }
}

fn auto_usb_input_enabled(_host_os: &str, _virtio_input_active: bool) -> bool {
    let env = std::env::var("KAGIROI_USB_INPUT").ok();
    // USB キーボード/タブレットは QEMU 側で入力先を奪いやすいため既定は OFF。
    // 必要な場合のみ KAGIROI_USB_INPUT=1 で明示的に有効化する。
    let default_on = false;
    match env.as_deref() {
        Some("0") | Some("off") | Some("false") | Some("no") => false,
        Some("1") | Some("on") | Some("true") | Some("yes") => true,
        _ => default_on,
    }
}

fn stdin_bridge_enabled(host_os: &str, use_gui: bool) -> bool {
    let env = std::env::var("KAGIROI_STDIN_BRIDGE").ok();
    let default_on = host_os == "macos" && use_gui;
    match env.as_deref() {
        Some("0") | Some("off") | Some("false") | Some("no") => false,
        Some("1") | Some("on") | Some("true") | Some("yes") => true,
        _ => default_on,
    }
}

fn has_cpu_arg(args: &[String]) -> bool {
    args.windows(2)
        .any(|pair| matches!(pair, [flag, _] if flag == "-cpu"))
}

fn has_accel_arg(args: &[String]) -> bool {
    args.windows(2)
        .any(|pair| matches!(pair, [flag, _] if flag == "-accel"))
        || args.iter().any(|s| s.contains("accel="))
}

fn detect_qemu_accels(qemu_cmd: &str) -> Vec<String> {
    let output = Command::new(qemu_cmd).args(["-accel", "help"]).output();
    let Ok(out) = output else {
        return Vec::new();
    };
    let mut accels = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("Accelerators supported") {
            continue;
        }
        accels.push(line.to_string());
    }
    accels
}

fn select_qemu_accel(host_os: &str, qemu_cmd: &str) -> Option<String> {
    let env = std::env::var("KAGIROI_QEMU_ACCEL").ok();
    let default = match host_os {
        "macos" => "hvf",
        "linux" => "kvm",
        "windows" => "whpx",
        _ => "tcg",
    };
    match env.as_deref() {
        Some("0") | Some("off") | Some("false") | Some("no") | Some("none") => None,
        Some("auto") | None => {
            let supported = detect_qemu_accels(qemu_cmd);
            if supported.is_empty() {
                return Some(default.to_string());
            }
            if supported.iter().any(|s| s == default) {
                return Some(default.to_string());
            }
            if supported.iter().any(|s| s == "tcg") {
                return Some("tcg".to_string());
            }
            supported.into_iter().next()
        }
        Some(val) => Some(val.to_string()),
    }
}

fn apply_qemu_accel_args(
    args: &mut Vec<String>,
    extra_args: &[String],
    host_os: &str,
    qemu_cmd: &str,
) {
    if has_accel_arg(args) || has_accel_arg(extra_args) {
        return;
    }
    let Some(accel) = select_qemu_accel(host_os, qemu_cmd) else {
        return;
    };
    println!("🧪 QEMU accel: {}", accel);
    args.push("-accel".to_string());
    args.push(accel.clone());

    let cpu_override = std::env::var("KAGIROI_QEMU_CPU").ok();
    let cpu = cpu_override.unwrap_or_else(|| {
        if matches!(accel.as_str(), "kvm" | "hvf" | "whpx") {
            "host".to_string()
        } else {
            "qemu64".to_string()
        }
    });
    if !has_cpu_arg(args) && !has_cpu_arg(extra_args) {
        args.push("-cpu".to_string());
        args.push(cpu);
    }
}

pub fn ensure_virtio_mouse_arg(args: &mut Vec<String>, reason: &str) {
    if has_virtio_pointer_arg(args) {
        return;
    }
    let iommu_on = args.iter().any(|s| s.contains("virtio-iommu-pci"));
    println!(
        "🧪 serial input: virtio-pointer を自動追加します ({})",
        reason
    );
    args.push("-device".to_string());
    let host_os = std::env::consts::OS;
    let kind = virtio_pointer_kind(host_os);
    let mut dev = format!("virtio-{}-pci,id=virtio-{}0", kind, kind);
    if let Some(suffix) = input_display_suffix() {
        dev.push_str(&suffix);
    }
    if iommu_on && input_iommu_enabled(host_os) {
        dev.push_str(",iommu_platform=on,disable-legacy=on");
    }
    args.push(dev);
}

pub fn resolve_smp_value(cli: Option<u8>) -> Option<u8> {
    if let Some(explicit) = cli.filter(|v| *v > 0) {
        return Some(explicit);
    }
    if let Ok(env_val) = std::env::var("KAGIROI_QEMU_SMP") {
        if let Ok(parsed) = env_val.trim().parse::<u8>() {
            if parsed > 0 {
                return Some(parsed);
            }
        }
    }
    Some(2)
}

/// Fixed, token-free loader data for the source-bound surface-capture VM workload.
pub(crate) fn vm_capture_fixed_loader_blob(spec_hex: &str, epoch: u64) -> Result<Vec<u8>> {
    build_spec_hash_loader_blob(
        Some(spec_hex),
        false,
        false,
        Some(epoch),
        false,
        false,
        None,
    )
}
