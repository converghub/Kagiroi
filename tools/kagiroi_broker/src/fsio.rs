//! File publication primitives of the bash broker, with the same identity
//! checks, modes and durability edges.
//!
//! * `reserve_receipt_path` / `publish_receipt`: BuildFlightBrokerV1 receipts
//!   (`reserve_broker_receipt_path`, `publish_broker_receipt_json`).
//! * `publish_fixed`: the no-replace write-stage -> stage -> destination
//!   hardlink chain of `publish_owner_authority_json` and the TerminalV2 /
//!   native diagnostic materializer.
//! * `reserve_singleflight_evidence` / `publish_singleflight_evidence`: the
//!   singleflight child receipt.
//! * `atomic_write`: the best-effort diagnostic writer (`atomic_write`).
//! * `canonical_json`: `json.dumps(value, sort_keys=True,
//!   separators=(",", ":"))` including Python's ASCII escaping.

use crate::hostproc;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub const MAX_RECEIPT_BYTES: usize = 16 * 1024 * 1024;

mod temporary;
pub use temporary::{DocgenStage, anonymous_gate_spool};

pub fn sha256_hex(payload: &[u8]) -> String {
    hex::encode(Sha256::digest(payload))
}

pub fn sha256_label(payload: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(payload))
}

fn invalid(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.to_string())
}

/// bash `json_escape`: only backslash, quote, LF, CR and TAB are escaped.
pub fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn python_string(text: &str, out: &mut String) {
    out.push('"');
    // Keys, digests and most path components are entirely printable ASCII.
    // Copy their plain prefix as one slice. The first exceptional byte is
    // always a UTF-8 boundary, including the start of a multibyte scalar.
    let bytes = text.as_bytes();
    let mut plain = 0;
    while plain < bytes.len() && matches!(bytes[plain], b' '..=b'!' | b'#'..=b'[' | b']'..=b'~') {
        plain += 1;
    }
    out.push_str(&text[..plain]);
    for character in text[plain..].chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn python_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => python_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                python_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                python_string(key, out);
                out.push(':');
                python_value(item, out);
            }
            out.push('}');
        }
    }
}

/// `json.dumps(value, sort_keys=True, separators=(",", ":"))`.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    python_value(value, &mut out);
    out
}

pub(crate) fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

/// How strongly `sync_file` makes a file's data, or a directory's
/// entries, durable. The program point, order, error propagation, count and
/// fault injection of every call are the same for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStrength {
    /// `File::sync_all`: `F_FULLFSYNC` on macOS (the drive's cache
    /// flushed), `fsync` elsewhere. Every production process, and always
    /// the installed standard entry (`standard-entry`).
    Full,
    /// A plain `fsync(2)`: test processes only. No test removes power, and
    /// `F_FULLFSYNC` is serialized over the whole host, so parallel tests
    /// waited on each other's drive-cache flushes (#239). A failure is still
    /// an error; it is never a no-op.
    PlainFsyncTestOnly,
}

/// The exact environment entry with which a test harness asks a broker
/// binary of a test build (`test-plain-fsync`, without `standard-entry`) for
/// `PlainFsyncTestOnly`. Every binary of this package decides on it once, as
/// the first statement of its `main`, before any entry branch
/// ([`enforce_test_durability_request`]); every other build refuses to start
/// while it is set.
pub const TEST_DURABILITY_ENV: &str = "KAGIROI_TEST_DURABILITY";
/// The one accepted value of [`TEST_DURABILITY_ENV`].
pub const TEST_DURABILITY_PLAIN: &str = "plain-fsync";
/// The exit status of a binary that refuses [`TEST_DURABILITY_ENV`].
pub const TEST_DURABILITY_REFUSED_EXIT: i32 = 64;

/// Whether this build can select `PlainFsyncTestOnly` at all: only a test
/// build (`test-plain-fsync`, which only dev-dependencies turn on) without
/// `standard-entry`. `standard-entry` always wins: a test build of the
/// standard entry (`cargo test --features standard-entry`, or any build in
/// which Cargo unifies both features) keeps `Full`, and the installed entry
/// is built without dev-dependencies, so it never has `test-plain-fsync`
/// (its installer and entry lock also require the feature set to be exactly
/// `standard-entry`). The functions below exist in every build; where this
/// is false they cannot weaken anything.
pub const PLAIN_FSYNC_SELECTABLE: bool = cfg!(all(
    feature = "test-plain-fsync",
    not(feature = "standard-entry")
));

/// `PlainFsyncTestOnly` selected for this process. This crate's unit tests
/// start selected where the build can select it; nothing else sets it
/// except [`select_plain_fsync_for_tests`], which sets it only where the
/// build can select it.
static PLAIN_FOR_TESTS: AtomicBool = AtomicBool::new(cfg!(test) && PLAIN_FSYNC_SELECTABLE);

/// The strength `sync_file` uses now.
pub fn sync_strength() -> SyncStrength {
    if PLAIN_FSYNC_SELECTABLE && PLAIN_FOR_TESTS.load(Ordering::SeqCst) {
        SyncStrength::PlainFsyncTestOnly
    } else {
        SyncStrength::Full
    }
}

/// Test harnesses only: in a build that can select it
/// ([`PLAIN_FSYNC_SELECTABLE`]), every later `sync_file` of this process is
/// a plain `fsync`; in every other build (`standard-entry`, or no
/// `test-plain-fsync`) it does nothing and the process keeps `Full`.
/// Integration test processes call it before their first effect;
/// [`enforce_test_durability_request`] calls it when a binary is started
/// with exactly `KAGIROI_TEST_DURABILITY=plain-fsync`. With `announce`, the
/// first selection writes one line to standard error (not through the
/// libtest capture), so a test log says its durability was weakened.
/// Returns whether this call made the selection (always false where the
/// build cannot select). The source guard
/// `plain_fsync_selection_has_only_test_callers` keeps every caller in test
/// files and in this module's entry decision.
#[doc(hidden)]
pub fn select_plain_fsync_for_tests(announce: bool) -> bool {
    if !PLAIN_FSYNC_SELECTABLE {
        return false;
    }
    let selected = !PLAIN_FOR_TESTS.swap(true, Ordering::SeqCst);
    if selected && announce {
        let _ = io::stderr().write_all(
            b"kagiroi durability: plain fsync for this test process, not F_FULLFSYNC (diagnostic only)\n",
        );
    }
    selected
}

/// What a binary does with the [`TEST_DURABILITY_ENV`] entries of its
/// environment ([`decide_test_durability`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestDurabilityRequest {
    /// No entry: nothing changes.
    Absent,
    /// A build that can select it, exactly one entry, exactly the accepted
    /// value: consumed, and `PlainFsyncTestOnly` is selected.
    Plain,
    /// A build that can select it, another value or a repeated name:
    /// consumed, and the process keeps `Full`.
    KeepFull,
    /// A build that cannot select it, any value: the binary refuses to
    /// start (exit [`TEST_DURABILITY_REFUSED_EXIT`]), so a weakening asked
    /// of a build that cannot honour it is never silent.
    Refused,
}

/// The decision on the `values` of every [`TEST_DURABILITY_ENV`] entry
/// (repeated names included) of a build where `selectable` is
/// [`PLAIN_FSYNC_SELECTABLE`]. It does not depend on which entry of the
/// binary will run.
pub fn decide_test_durability(
    values: &[std::ffi::OsString],
    selectable: bool,
) -> TestDurabilityRequest {
    if values.is_empty() {
        TestDurabilityRequest::Absent
    } else if !selectable {
        TestDurabilityRequest::Refused
    } else if values.len() == 1 && values[0] == TEST_DURABILITY_PLAIN {
        TestDurabilityRequest::Plain
    } else {
        TestDurabilityRequest::KeepFull
    }
}

/// The one place where a binary of this package takes the test durability
/// request: the first statement of every `main` (`kagiroi-broker` with all
/// of its entries, and the examples), before any
/// argument is looked at. It reads the environment only, opens no
/// descriptor, starts no thread and installs no handler; it refuses
/// ([`TestDurabilityRequest::Refused`]: one fixed line on standard error,
/// exit [`TEST_DURABILITY_REFUSED_EXIT`]) or, in a build that can select,
/// removes every entry from this process's environment, so no entry,
/// captured environment, helper or child sees it, and selects
/// `PlainFsyncTestOnly` for [`TestDurabilityRequest::Plain`]. An entry that
/// is still present after the removal is refused too.
///
/// # Safety
/// The single startup thread of the process, before any other thread,
/// child or environment reader exists (it may remove an environment entry).
pub unsafe fn enforce_test_durability_request(program: &str) {
    let name = std::ffi::OsStr::new(TEST_DURABILITY_ENV);
    let values: Vec<std::ffi::OsString> = std::env::vars_os()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value)
        .collect();
    let decision = decide_test_durability(&values, PLAIN_FSYNC_SELECTABLE);
    match decision {
        TestDurabilityRequest::Absent => return,
        TestDurabilityRequest::Refused => refuse_test_durability(program),
        TestDurabilityRequest::Plain | TestDurabilityRequest::KeepFull => {}
    }
    // SAFETY: the caller guarantees the single startup thread.
    unsafe {
        std::env::remove_var(TEST_DURABILITY_ENV);
    }
    if std::env::vars_os().any(|(key, _)| key == name) {
        // Not consumed: a child could still see it.
        refuse_test_durability(program);
    }
    if decision == TestDurabilityRequest::Plain {
        select_plain_fsync_for_tests(false);
    }
}

fn refuse_test_durability(program: &str) -> ! {
    let _ = writeln!(
        io::stderr().lock(),
        "{program}: {TEST_DURABILITY_ENV} is accepted only by a test build (test-plain-fsync); refusing to start"
    );
    std::process::exit(TEST_DURABILITY_REFUSED_EXIT);
}

/// One plain `fsync(2)` of `file`, its error returned unchanged: the single
/// plain implementation.
fn fsync_plain(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: fsync(2) on a descriptor `file` owns for the whole call.
    if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The strength of [`unit_test_sync`]: plain where the build can select it,
/// otherwise (`standard-entry`, or no `test-plain-fsync`) `Full`.
pub const fn unit_test_strength() -> SyncStrength {
    if PLAIN_FSYNC_SELECTABLE {
        SyncStrength::PlainFsyncTestOnly
    } else {
        SyncStrength::Full
    }
}

/// The sync of the Task runtime's unit tests (the `cfg(test)` branch of its
/// `durable.rs`), present in every build so that crate needs no guess about
/// this crate's features: a plain `fsync` where the build can select it,
/// otherwise `File::sync_all` (`Full`). Not counted and not fault-injected,
/// like the direct sync it replaced.
#[doc(hidden)]
pub fn unit_test_sync(file: &File) -> io::Result<()> {
    match unit_test_strength() {
        SyncStrength::Full => file.sync_all(),
        SyncStrength::PlainFsyncTestOnly => fsync_plain(file),
    }
}

/// Calls and total duration of the durability edge, for diagnostics only.
struct SyncCounter {
    calls: AtomicU64,
    micros: AtomicU64,
}

impl SyncCounter {
    const fn new() -> Self {
        SyncCounter {
            calls: AtomicU64::new(0),
            micros: AtomicU64::new(0),
        }
    }

    /// Exactly one sync of `file` at `strength`, its result returned
    /// unchanged.
    fn sync(&self, file: &File, strength: SyncStrength) -> io::Result<()> {
        let started = std::time::Instant::now();
        let result = match strength {
            SyncStrength::Full => file.sync_all(),
            SyncStrength::PlainFsyncTestOnly => fsync_plain(file),
        };
        let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.micros.fetch_add(micros, Ordering::Relaxed);
        result
    }

    fn read(&self) -> (u64, u64) {
        (
            self.calls.load(Ordering::Relaxed),
            self.micros.load(Ordering::Relaxed) / 1000,
        )
    }
}

static DURABLE: SyncCounter = SyncCounter::new();

/// The one durability edge of every broker file and directory, called
/// exactly once at the caller's program point, as before it was counted:
/// `File::sync_all` (`F_FULLFSYNC` on macOS, `fsync` elsewhere), or a plain
/// `fsync` in a test process ([`sync_strength`]).
/// The count and duration feed the diagnostic `execution.phase_timing_v1`
/// (plan §12.29) and never decide anything.
pub fn sync_file(file: &File) -> io::Result<()> {
    #[cfg(test)]
    if sync_fault::fires() {
        return Err(io::Error::from_raw_os_error(libc::EIO));
    }
    DURABLE.sync(file, sync_strength())
}

/// Test-only injection of one failing durability edge on this thread.
#[cfg(test)]
pub(crate) mod sync_fault {
    use std::cell::Cell;
    thread_local! {
        static COUNTDOWN: Cell<u64> = const { Cell::new(0) };
        static CALLS: Cell<u64> = const { Cell::new(0) };
    }
    /// `sync_file` calls made on this thread so far.
    pub fn calls() -> u64 {
        CALLS.with(Cell::get)
    }
    /// The `n`th `sync_file` from now on this thread fails with EIO (once).
    pub fn fail_nth(n: u64) {
        COUNTDOWN.with(|countdown| countdown.set(n));
    }
    pub fn clear() {
        COUNTDOWN.with(|countdown| countdown.set(0));
    }
    pub(super) fn fires() -> bool {
        CALLS.with(|calls| calls.set(calls.get() + 1));
        COUNTDOWN.with(|countdown| match countdown.get() {
            0 => false,
            1 => {
                countdown.set(0);
                true
            }
            n => {
                countdown.set(n - 1);
                false
            }
        })
    }
}

/// `(calls, total milliseconds)` of `sync_file` in this process so far.
/// Diagnostic only.
pub fn durable_syncs() -> (u64, u64) {
    DURABLE.read()
}

fn fsync_fd(file: &File) -> io::Result<()> {
    sync_file(file)
}

/// fsync of a directory (`os.open(dir, O_RDONLY|O_DIRECTORY)` + fsync).
pub fn fsync_dir(path: &Path) -> io::Result<()> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    sync_file(&directory)
}

/// `mkdir -p` with mode 0700 for every created component (umask 077 in
/// bash).
pub fn create_private_dirs(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Directory owned by the caller, not a symlink, without group/other write.
pub fn protected_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_dir() && metadata.uid() == uid() && metadata.mode() & 0o022 == 0
    })
}

/// Directory owned by the caller with exact mode 0700.
pub fn private_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_dir() && metadata.uid() == uid() && metadata.mode() & 0o7777 == 0o700
    })
}

/// Creates `name` in `parent` with O_CREAT|O_EXCL|O_NOFOLLOW and `mode`.
fn create_exclusive(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(mode)
        .open(path)
}

fn temporary_in(parent: &Path, prefix: &str) -> io::Result<(PathBuf, File)> {
    for _ in 0..128 {
        let token = hostproc::random_hex(6).ok_or_else(|| invalid("urandom unavailable"))?;
        let candidate = parent.join(format!("{prefix}{token}"));
        match create_exclusive(&candidate, 0o600) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid("unable to create a temporary file"))
}

fn write_all_synced(file: &mut File, payload: &[u8]) -> io::Result<()> {
    file.write_all(payload)?;
    fsync_fd(file)
}

/// Exact identity serialized in prebuilt and protected-asset bindings. Compare
/// the native fields on every observation, allocating JSON only for output.
/// Link count remains a separate, mandatory check at the point of use.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct BindingIdentity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl From<&fs::Metadata> for BindingIdentity {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            size: m.size(),
            mtime: m.mtime(),
            mtime_nsec: m.mtime_nsec(),
            ctime: m.ctime(),
            ctime_nsec: m.ctime_nsec(),
        }
    }
}

/// Identity tuple compared across lstat/fstat/lstat.
pub(crate) fn identity(metadata: &fs::Metadata) -> (u64, u64, u64, i64, i64, u64, u32, u32) {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.size(),
        metadata.mtime() * 1_000_000_000 + metadata.mtime_nsec(),
        metadata.ctime() * 1_000_000_000 + metadata.ctime_nsec(),
        metadata.nlink(),
        metadata.uid(),
        metadata.mode() & 0o7777,
    )
}

/// The points of a file read that a test can act on (to fix the order of a
/// substitution race); no effect outside tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadPhase {
    BeforeOpen,
    AfterChunk,
}

#[cfg(test)]
type ReadHook = Box<dyn FnMut(ReadPhase, &Path)>;

#[cfg(test)]
thread_local! {
    static READ_HOOK: std::cell::RefCell<Option<ReadHook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn read_hook(phase: ReadPhase, path: &Path) {
    READ_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(phase, path);
        }
    });
}

#[cfg(not(test))]
fn read_hook(_: ReadPhase, _: &Path) {}

const READ_CHUNK: usize = 64 * 1024;
const HASH_CHUNK: usize = 1 << 20;

/// Opens `path` once, read-only, with `O_NOFOLLOW` (a final symbolic link,
/// live or dangling, is refused) and `O_NONBLOCK` (a FIFO or device swapped
/// in never makes the open wait), then takes the kind from that same
/// descriptor (`fstat`): only a regular file is returned. There is no path
/// check before the open, so nothing checked differs from what is read.
/// The refusals for what the entry is are `InvalidData` with `refusal`;
/// only a missing name is `NotFound`. `O_NONBLOCK` does not change reads of
/// a regular file. Same contract as `read_bounded` of
/// `autogenesis_core::source_context` and of `compiler_wrapper` (#278, #281).
fn open_regular(path: &Path, refusal: &str) -> io::Result<(File, fs::Metadata)> {
    read_hook(ReadPhase::BeforeOpen, path);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            // A symbolic link (O_NOFOLLOW), a socket (EOPNOTSUPP on macOS,
            // ENXIO on Linux) or a device without a driver.
            Some(libc::ELOOP | libc::EOPNOTSUPP | libc::ENXIO) => invalid(refusal),
            _ => error,
        })?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(invalid(refusal));
    }
    Ok((file, opened))
}

/// Feeds `file` to `sink` until its end, never reading more than `limit`
/// bytes in all; returns how many were read.
fn read_capped(
    file: &mut File,
    path: &Path,
    limit: u64,
    chunk: usize,
    mut sink: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<u64> {
    let mut buffer = vec![0u8; chunk.min(usize::try_from(limit).unwrap_or(chunk)).max(1)];
    let mut reader = Read::by_ref(file).take(limit);
    let mut total = 0u64;
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        sink(&buffer[..read])?;
        total += read as u64;
        read_hook(ReadPhase::AfterChunk, path);
    }
    Ok(total)
}

/// The path's identity after a read through `closed`: a name removed while
/// it was read is a change, not an absence (`NotFound` would read as "no
/// file" to a caller that had a readable one).
fn unchanged_after_read(path: &Path, closed: &fs::Metadata, changed: &str) -> io::Result<()> {
    let current = match fs::symlink_metadata(path) {
        Ok(current) => current,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(invalid(changed)),
        Err(error) => return Err(error),
    };
    if identity(closed) != identity(&current) {
        return Err(invalid(changed));
    }
    Ok(())
}

/// Reads a regular, non-symlink file whose identity is stable across the
/// read.  `nlinks` lists the accepted link counts; `mode` the exact mode.
pub fn stable_read(
    path: &Path,
    max_bytes: usize,
    nlinks: &[u64],
    mode: Option<u32>,
) -> io::Result<Vec<u8>> {
    stable_read_identified(path, max_bytes, nlinks, mode).map(|(payload, _)| payload)
}

/// [`stable_read`] with the metadata of the descriptor that was read.
pub(crate) fn stable_read_identified(
    path: &Path,
    max_bytes: usize,
    nlinks: &[u64],
    mode: Option<u32>,
) -> io::Result<(Vec<u8>, fs::Metadata)> {
    const REFUSED: &str = "unstable or unprotected file identity";
    const CHANGED: &str = "file changed during read";
    let (mut file, opened) = open_regular(path, REFUSED)?;
    if opened.uid() != uid()
        || !nlinks.contains(&opened.nlink())
        || mode.is_some_and(|mode| opened.mode() & 0o7777 != mode)
        || opened.size() > max_bytes as u64
    {
        return Err(invalid(REFUSED));
    }
    let mut payload = Vec::with_capacity(opened.size() as usize);
    read_capped(&mut file, path, max_bytes as u64 + 1, READ_CHUNK, |chunk| {
        payload.extend_from_slice(chunk);
        Ok(())
    })?;
    let closed = file.metadata()?;
    if payload.len() > max_bytes
        || payload.len() as u64 != opened.size()
        || identity(&opened) != identity(&closed)
    {
        return Err(invalid(CHANGED));
    }
    unchanged_after_read(path, &closed, CHANGED)?;
    Ok((payload, closed))
}

/// sha256 hex of a stable regular file (`hash_file`). No size bound: the
/// read stops one byte past the size at open, and any other byte count
/// than that size (grown or truncated while read) is a change.
pub fn hash_file(path: &Path) -> io::Result<String> {
    const CHANGED: &str = "file changed during hash";
    let (mut file, opened) = open_regular(path, "not a regular file")?;
    let mut hasher = crate::bounded_payload_hash::Hasher::new()?;
    let read = read_capped(
        &mut file,
        path,
        opened.size().saturating_add(1),
        HASH_CHUNK,
        |chunk| hasher.update(chunk),
    )?;
    let closed = file.metadata()?;
    if read != opened.size() || identity(&opened) != identity(&closed) {
        return Err(invalid(CHANGED));
    }
    unchanged_after_read(path, &closed, CHANGED)?;
    Ok(hex::encode(hasher.finalize()?))
}

/// `reserve_broker_receipt_path`.
pub fn reserve_receipt_path(
    receipts: &Path,
    action: &str,
    pid: u32,
    epoch: u64,
    nonce: &str,
) -> io::Result<PathBuf> {
    if !protected_dir(receipts) {
        return Err(invalid("receipts directory is not protected"));
    }
    let action16: String = action.chars().take(16).collect();
    let nonce16: String = nonce.chars().take(16).collect();
    for _ in 0..128 {
        let token = hostproc::random_hex(16).ok_or_else(|| invalid("urandom unavailable"))?;
        let candidate = receipts.join(format!(
            "BuildFlightBrokerV1-{action16}-{pid}-{epoch}-{nonce16}-{token}.json"
        ));
        match create_exclusive(&candidate, 0o600) {
            Ok(file) => {
                fsync_fd(&file)?;
                drop(file);
                fsync_dir(receipts)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid("unable to reserve broker receipt path"))
}

/// The published file's bytes and identity, both from the one descriptor
/// that was read (kind, owner, mode 0600, `nlink` and size included).
fn readback(path: &Path, payload: &[u8], nlink: u64) -> io::Result<(u64, u64)> {
    let (observed, metadata) = stable_read_identified(path, payload.len(), &[nlink], Some(0o600))?;
    if observed != payload {
        return Err(invalid("readback mismatch"));
    }
    Ok((metadata.dev(), metadata.ino()))
}

fn validate_json_payload(payload: &[u8]) -> io::Result<()> {
    if payload.is_empty() || payload.len() > MAX_RECEIPT_BYTES {
        return Err(invalid("payload size invalid"));
    }
    serde_json::from_slice::<Value>(payload)
        .map(|_| ())
        .map_err(|_| invalid("payload is not JSON"))
}

/// `publish_broker_receipt_json` for a reserved, empty destination.
pub fn publish_receipt(destination: &Path, payload: &[u8]) -> io::Result<()> {
    validate_json_payload(payload)?;
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("receipt without parent"))?;
    let parent_metadata = fs::symlink_metadata(parent)?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        return Err(invalid("receipt parent is not a directory"));
    }
    let (temporary, mut file) = temporary_in(parent, ".broker-receipt-")?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        write_all_synced(&mut file, payload)?;
        drop(file);
        fs::rename(&temporary, destination)?;
        let identity = readback(destination, payload, 1)?;
        fsync_dir(parent)?;
        if readback(destination, payload, 1)? != identity {
            return Err(invalid("receipt identity changed after parent fsync"));
        }
        Ok(())
    })();
    if result.is_err() && temporary.exists() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// The fixed-name no-replace chain: `write` (O_EXCL) -> link `stage` ->
/// unlink `write` -> link `destination` -> unlink `stage`, with readback
/// and directory fsyncs between the edges.
pub fn publish_fixed(
    destination: &Path,
    stage: &Path,
    write: &Path,
    payload: &[u8],
) -> io::Result<String> {
    validate_json_payload(payload)?;
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("fixed artifact without parent"))?;
    if stage.parent() != Some(parent) || write.parent() != Some(parent) || !protected_dir(parent) {
        return Err(invalid("fixed artifact parent mismatch"));
    }
    for path in [destination, stage, write] {
        if fs::symlink_metadata(path).is_ok() {
            return Err(invalid("fixed artifact frontier already exists"));
        }
    }
    let mut file = create_exclusive(write, 0o600)?;
    write_all_synced(&mut file, payload)?;
    drop(file);
    readback(write, payload, 1)?;
    fs::hard_link(write, stage)?;
    fs::remove_file(write)?;
    fsync_dir(parent)?;
    if fs::symlink_metadata(destination).is_ok() {
        return Err(invalid("fixed artifact destination appeared"));
    }
    fs::hard_link(stage, destination)?;
    let identity = readback(destination, payload, 2)?;
    fsync_dir(parent)?;
    if readback(destination, payload, 2)? != identity {
        return Err(invalid("fixed artifact changed after parent fsync"));
    }
    fs::remove_file(stage)?;
    fsync_dir(parent)?;
    readback(destination, payload, 1)?;
    Ok(sha256_label(payload))
}

/// bash `atomic_write`: mkdir -p, tempfile, replace, best-effort dir fsync.
pub fn atomic_write(destination: &Path, payload: &[u8], prefix: &str) -> io::Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("atomic write without parent"))?;
    create_private_dirs(parent)?;
    let (temporary, mut file) = temporary_in(parent, prefix)?;
    let result = (|| {
        write_all_synced(&mut file, payload)?;
        drop(file);
        fs::rename(&temporary, destination)?;
        let _ = fsync_dir(parent);
        Ok(())
    })();
    if result.is_err() && temporary.exists() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// `reserve_singleflight_evidence_path`: returns the absolute path.
pub fn reserve_singleflight_evidence(
    directory: &Path,
    timestamp: &str,
    scope_component: &str,
    pid: u32,
) -> io::Result<PathBuf> {
    if !protected_dir(directory) {
        return Err(invalid("singleflight evidence directory is not protected"));
    }
    for _ in 0..128 {
        let token = hostproc::random_hex(16).ok_or_else(|| invalid("urandom unavailable"))?;
        let candidate = directory.join(format!("{timestamp}-{token}-{scope_component}-{pid}.json"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(file) => {
                fsync_fd(&file)?;
                drop(file);
                fsync_dir(directory)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid("unable to reserve singleflight evidence path"))
}

/// `publish_singleflight_evidence` into a reserved 0600 path.
pub fn publish_singleflight_evidence(destination: &Path, payload: &[u8]) -> io::Result<()> {
    validate_json_payload(payload)?;
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("evidence without parent"))?;
    if !protected_dir(parent) {
        return Err(invalid("evidence parent is not protected"));
    }
    let reserved = fs::symlink_metadata(destination)?;
    if reserved.file_type().is_symlink()
        || !reserved.is_file()
        || reserved.uid() != uid()
        || reserved.mode() & 0o7777 != 0o600
        || reserved.nlink() != 1
    {
        return Err(invalid("reserved evidence identity invalid"));
    }
    let (temporary, mut file) = temporary_in(parent, ".singleflight-evidence-")?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        write_all_synced(&mut file, payload)?;
        drop(file);
        fs::rename(&temporary, destination)?;
        let identity = readback(destination, payload, 1)?;
        fsync_dir(parent)?;
        if readback(destination, payload, 1)? != identity {
            return Err(invalid("evidence identity changed after parent fsync"));
        }
        Ok(())
    })();
    if result.is_err() && temporary.exists() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// `os.lstat(path)` device and inode.
pub fn device_inode(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

pub fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// `os.path.realpath` for an existing path.
pub fn realpath(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Counting adds nothing to the durability edge: one call is exactly
    /// one sync at the requested strength (`sync_all` or a plain `fsync`),
    /// and its error is returned unchanged.
    #[test]
    fn the_counted_edge_is_one_sync_with_its_own_result() {
        for strength in [SyncStrength::Full, SyncStrength::PlainFsyncTestOnly] {
            let counter = SyncCounter::new();
            let directory = tempfile::tempdir().unwrap();
            let file = File::create(directory.path().join("f")).unwrap();
            counter.sync(&file, strength).unwrap();
            counter
                .sync(&File::open(directory.path()).unwrap(), strength)
                .unwrap();
            assert_eq!(counter.read().0, 2);
            // A pipe cannot be synced: the original outcome comes back,
            // counted.
            let mut fds = [0; 2];
            // SAFETY: a valid two-element array for pipe(2).
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            use std::os::fd::FromRawFd;
            // SAFETY: both descriptors were just created and are owned here.
            let (reader, _writer) =
                unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) };
            let expected = match strength {
                SyncStrength::Full => reader.sync_all(),
                SyncStrength::PlainFsyncTestOnly => fsync_plain(&reader),
            }
            .map_err(|error| error.raw_os_error());
            assert!(expected.is_err(), "{strength:?}");
            assert_eq!(
                counter
                    .sync(&reader, strength)
                    .map_err(|error| error.raw_os_error()),
                expected
            );
            assert_eq!(counter.read().0, 3);
        }
    }

    /// Unit tests of a test build run plain; a test build of the standard
    /// entry (`--features standard-entry`) keeps `Full`. Either strength
    /// keeps the injection and the count: an injected failure is still the
    /// caller's error, and every call is still seen by `sync_fault`.
    #[test]
    fn test_strength_keeps_injection_and_count() {
        let expected = if cfg!(feature = "standard-entry") {
            SyncStrength::Full
        } else {
            assert!(
                cfg!(feature = "test-plain-fsync"),
                "test builds get it from the dev-dependency"
            );
            SyncStrength::PlainFsyncTestOnly
        };
        assert_eq!(sync_strength(), expected);
        assert_eq!(PLAIN_FSYNC_SELECTABLE, !cfg!(feature = "standard-entry"));
        let directory = tempfile::tempdir().unwrap();
        let file = File::create(directory.path().join("f")).unwrap();
        let before = sync_fault::calls();
        sync_fault::fail_nth(2);
        sync_file(&file).unwrap();
        let error = sync_file(&file).unwrap_err();
        sync_fault::clear();
        assert_eq!(error.raw_os_error(), Some(libc::EIO));
        sync_file(&file).unwrap();
        assert_eq!(sync_fault::calls() - before, 3);
    }

    /// `standard-entry` always wins: the
    /// selection API exists in every build, so a crate that calls it (the
    /// Task runtime's tests) compiles whatever features Cargo unifies, and
    /// in a build with `standard-entry` (or without `test-plain-fsync`)
    /// every path stays `Full`: the selection does nothing, `sync_file` and
    /// the Task runtime's unit-test sync are `Full`. Run in each
    /// configuration (plain test build, `--features standard-entry`).
    #[test]
    fn a_build_that_cannot_select_keeps_full_on_every_path() {
        assert_eq!(
            PLAIN_FSYNC_SELECTABLE,
            cfg!(feature = "test-plain-fsync") && !cfg!(feature = "standard-entry")
        );
        if cfg!(feature = "standard-entry") {
            assert!(!PLAIN_FSYNC_SELECTABLE);
        }
        let selected = select_plain_fsync_for_tests(false);
        let expected = if PLAIN_FSYNC_SELECTABLE {
            SyncStrength::PlainFsyncTestOnly
        } else {
            assert!(!selected, "a build that cannot select made a selection");
            SyncStrength::Full
        };
        assert_eq!(sync_strength(), expected);
        assert_eq!(unit_test_strength(), expected);
        let directory = tempfile::tempdir().unwrap();
        let file = File::create(directory.path().join("f")).unwrap();
        unit_test_sync(&file).unwrap();
        assert_eq!(
            decide_test_durability(&[TEST_DURABILITY_PLAIN.into()], PLAIN_FSYNC_SELECTABLE),
            if PLAIN_FSYNC_SELECTABLE {
                TestDurabilityRequest::Plain
            } else {
                TestDurabilityRequest::Refused
            }
        );
    }

    /// The decision depends only on the build and the entries' values, not
    /// on which entry runs: a build that cannot select refuses any value; a
    /// test build takes exactly one exact entry as plain and consumes
    /// anything else keeping `Full`.
    #[test]
    fn the_test_durability_decision_covers_every_value_shape() {
        use TestDurabilityRequest::*;
        use std::ffi::OsString;
        let plain = || OsString::from(TEST_DURABILITY_PLAIN);
        let cases: [(Vec<OsString>, TestDurabilityRequest, TestDurabilityRequest); 6] = [
            (vec![], Absent, Absent),
            (vec![plain()], Refused, Plain),
            (vec!["1".into()], Refused, KeepFull),
            (vec!["".into()], Refused, KeepFull),
            (vec![plain(), plain()], Refused, KeepFull),
            (vec!["plain-fsync ".into()], Refused, KeepFull),
        ];
        for (values, unselectable, selectable) in cases {
            assert_eq!(
                decide_test_durability(&values, false),
                unselectable,
                "{values:?}"
            );
            assert_eq!(
                decide_test_durability(&values, true),
                selectable,
                "{values:?}"
            );
        }
    }

    /// Only test code can weaken durability, checked over the whole
    /// workspace (every source tree; hidden directories other than `.cargo`
    /// and `.github`, and the build outputs `out`, `target`, `dist`,
    /// `node_modules`, are not sources):
    /// - the selection is called only from integration test files (and
    ///   from this module's entry decision);
    /// - `unit_test_sync` is used only by the Task runtime's `durable.rs`
    ///   unit-test branch;
    ///   (that every binary of this package calls the decision first is
    ///   observed by running each of them, `tests/flight.rs`
    ///   `every_entry_takes_the_test_durability_decision_before_its_branch`,
    ///   not by reading their sources);
    /// - the `test-plain-fsync` feature is declared only by this crate and
    ///   enabled only by the dev-dependencies of this crate and of
    ///   kagiroi_task_runtime (a manifest that enabled it anywhere else
    ///   would make an ordinary build able to weaken durability).
    #[test]
    fn plain_fsync_selection_has_only_test_callers() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let workspace = fs::canonicalize(workspace).unwrap();
        fn sources(path: &Path, out: &mut Vec<PathBuf>) {
            let metadata = fs::symlink_metadata(path).unwrap();
            // A link could hide a use from this walk.
            assert!(!metadata.file_type().is_symlink(), "{path:?}");
            if metadata.is_dir() {
                for entry in fs::read_dir(path).unwrap() {
                    let entry = entry.unwrap().path();
                    let name = entry.file_name().unwrap().to_string_lossy().to_string();
                    let hidden = name.starts_with('.') && name != ".cargo" && name != ".github";
                    if !hidden
                        && !matches!(
                            name.as_str(),
                            "target" | "out" | "dist" | "__pycache__" | "node_modules"
                        )
                    {
                        sources(&entry, out);
                    }
                }
            } else if metadata.is_file() {
                let name = path.to_string_lossy();
                if [".rs", ".py", ".sh", ".toml", ".json", ".yml", ".yaml"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
                {
                    out.push(path.to_path_buf());
                }
            }
        }
        let mut files = Vec::new();
        sources(&workspace, &mut files);
        for root in ["apps", "libraryOS", "kernel", "crates", "tools", "xtask"] {
            assert!(
                files
                    .iter()
                    .any(|file| file.starts_with(workspace.join(root))),
                "{root} was not walked"
            );
        }
        // Spelled in pieces so that this test does not match itself.
        let selection = concat!("select_plain_fsync", "_for_tests");
        let unit_sync = concat!("unit_test", "_sync(");
        let feature = concat!("test-plain", "-fsync");
        let names = [
            concat!("KAGIROI_TEST", "_DURABILITY"),
            concat!("TEST_DURABILITY", "_ENV"),
        ];
        let package = workspace.join("tools/kagiroi_broker");
        let fsio = package.join("src/fsio.rs");
        let durable = workspace.join("crates/kagiroi_task_runtime/src/durable.rs");
        let broker_manifest = package.join("Cargo.toml");
        let runtime_manifest = workspace.join("crates/kagiroi_task_runtime/Cargo.toml");
        let in_tests = |path: &Path| {
            path.strip_prefix(&workspace)
                .unwrap()
                .components()
                .any(|part| part.as_os_str() == "tests")
        };
        let mut seen = Vec::new();
        for path in &files {
            // A file that cannot be read is not taken as one without a use.
            let bytes = fs::read(path).unwrap_or_else(|error| panic!("{path:?}: {error}"));
            let text = String::from_utf8_lossy(&bytes);
            let relative = path.strip_prefix(&workspace).unwrap().display().to_string();
            if *path == fsio {
                continue;
            }
            if text.contains(feature) {
                if *path == broker_manifest || *path == runtime_manifest {
                    // Declared in [features] (this crate only) and enabled
                    // only in [dev-dependencies].
                    let mut section = "";
                    for line in text.lines() {
                        let line = line.trim();
                        if line.starts_with('[') {
                            section = line;
                        }
                        if line.starts_with('#') || !line.contains(feature) {
                            continue;
                        }
                        let allowed = section == "[dev-dependencies]"
                            || (*path == broker_manifest
                                && section == "[features]"
                                && line.starts_with(feature));
                        assert!(allowed, "{relative}: {line} in {section}");
                    }
                    seen.push(relative.clone());
                } else if path.extension().is_some_and(|e| e == "toml") {
                    panic!("{relative}: only the broker and Task runtime manifests may name it");
                } else if !in_tests(path) {
                    panic!("{relative}: names the test-only feature");
                }
            }
            if text.contains(unit_sync) {
                assert!(
                    *path == durable,
                    "{relative}: only durable.rs uses unit_test_sync"
                );
                let (before, _) = text.split_once("#[cfg(test)]").unwrap();
                assert!(!before.contains(unit_sync), "durable.rs: outside cfg(test)");
                seen.push(relative.clone());
            }
            if !text.contains(selection) && !names.iter().any(|name| text.contains(name)) {
                continue;
            }
            assert!(
                in_tests(path),
                "{relative}: only integration tests may weaken durability"
            );
            seen.push(relative);
        }
        for expected in [
            "tools/kagiroi_broker/Cargo.toml",
            "crates/kagiroi_task_runtime/Cargo.toml",
            "crates/kagiroi_task_runtime/src/durable.rs",
        ] {
            assert!(seen.iter().any(|s| s == expected), "{expected}: {seen:?}");
        }
    }

    /// Every durability edge of the broker is the counted `sync_file`, so the
    /// diagnostic count is complete and counting moved no edge (plan
    /// §12.29). Test modules and test-only files may sync directly.
    #[test]
    fn every_production_durability_edge_is_the_counted_one() {
        fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = fs::read_to_string(&path).unwrap();
                    out.push((path.display().to_string(), text));
                }
            }
        }
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        assert!(files.len() > 20);
        // Spelled in pieces so that this test does not match itself.
        let raw = [
            concat!(".sync", "_all()"),
            concat!(".sync", "_data()"),
            concat!("libc::", "fsync"),
            concat!("F_FULL", "FSYNC"),
        ];
        let module_tests = concat!("#[cfg(test)]\n", "mod tests {");
        let mut production = 0;
        for (path, text) in &files {
            if path.ends_with("src/fsio.rs") || path.ends_with("tests.rs") {
                continue;
            }
            let code = text.split(module_tests).next().unwrap();
            production += code.matches("sync_file(").count();
            for pattern in raw {
                assert!(!code.contains(pattern), "{path}: {pattern}");
            }
        }
        assert!(production >= 20, "{production} counted edges");
    }

    #[test]
    fn canonical_json_matches_python_json_dumps() {
        let value = json!({"b": [1, true, null], "a": "x\"y\\z\n\u{1}é😀"});
        assert_eq!(
            canonical_json(&value),
            "{\"a\":\"x\\\"y\\\\z\\n\\u0001\\u00e9\\ud83d\\ude00\",\"b\":[1,true,null]}"
        );
    }

    #[test]
    fn canonical_strings_keep_every_ascii_boundary_and_unicode_escape() {
        for byte in 0u8..=127 {
            let ch = char::from(byte);
            let expected = if byte == 127 {
                "\"\\u007f\"".to_string()
            } else {
                serde_json::to_string(&ch.to_string()).unwrap()
            };
            let escaped = &expected[1..expected.len() - 1];
            for prefix in ["", "plain sha256:0123/#]~"] {
                assert_eq!(
                    canonical_json(&json!(format!("{prefix}{ch}あ"))),
                    format!("\"{prefix}{escaped}\\u3042\"")
                );
            }
        }
    }

    #[test]
    fn json_escape_matches_bash() {
        assert_eq!(json_escape("a\"b\\c\nd\te\rf"), "a\\\"b\\\\c\\nd\\te\\rf");
    }

    #[test]
    fn receipts_are_reserved_and_published_exactly() {
        let directory = tempfile::tempdir().unwrap();
        let receipts = directory.path().join("receipts");
        create_private_dirs(&receipts).unwrap();
        let path =
            reserve_receipt_path(&receipts, &"a".repeat(64), 42, 0, &"b".repeat(64)).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        assert!(name.starts_with("BuildFlightBrokerV1-aaaaaaaaaaaaaaaa-42-0-bbbbbbbbbbbbbbbb-"));
        assert_eq!(
            name.len(),
            "BuildFlightBrokerV1-".len() + 16 + 4 + 2 + 17 + 32 + 5
        );
        publish_receipt(&path, b"{\"a\":1}\n").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"a\":1}\n");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert!(publish_receipt(&path, b"not json").is_err());
    }

    #[test]
    fn fixed_chain_refuses_an_existing_frontier() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("owner");
        create_private_dirs(&root).unwrap();
        let (dest, stage, write) = (
            root.join("result.json"),
            root.join(".result.stage.json"),
            root.join(".result.write.json"),
        );
        let digest = publish_fixed(&dest, &stage, &write, b"{}\n").unwrap();
        assert_eq!(digest, sha256_label(b"{}\n"));
        assert!(!lexists(&stage) && !lexists(&write));
        assert_eq!(fs::metadata(&dest).unwrap().nlink(), 1);
        assert!(publish_fixed(&dest, &stage, &write, b"{}\n").is_err());
    }

    /// A failed durability edge never leaves a clean fixed artifact behind
    /// an error, except after the destination link itself was already made
    /// durable: each earlier failure leaves only the write or stage frontier
    /// (or the linked pair, nlink 2), which no reader accepts as a canonical
    /// terminal and which a second publication refuses to overwrite. The
    /// caller sees the error either way (the owner maps it to exit 73).
    #[test]
    fn a_failed_sync_never_publishes_a_clean_fixed_artifact() {
        let clean = |dest: &Path, stage: &Path, write: &Path| {
            fs::symlink_metadata(dest).is_ok_and(|m| m.nlink() == 1)
                && !lexists(stage)
                && !lexists(write)
        };
        // Count the edges of one successful chain.
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("owner");
        create_private_dirs(&root).unwrap();
        let before = sync_fault::calls();
        publish_fixed(
            &root.join("terminal.json"),
            &root.join(".terminal.stage.json"),
            &root.join(".terminal.write.json"),
            b"{}\n",
        )
        .unwrap();
        let edges = sync_fault::calls() - before;
        assert_eq!(
            edges, 4,
            "write, stage link, destination link, stage unlink"
        );
        for failing in 1..=edges {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("owner");
            create_private_dirs(&root).unwrap();
            let (dest, stage, write) = (
                root.join("terminal.json"),
                root.join(".terminal.stage.json"),
                root.join(".terminal.write.json"),
            );
            sync_fault::fail_nth(failing);
            let result = publish_fixed(&dest, &stage, &write, b"{\"terminal\":true}\n");
            sync_fault::clear();
            let error = result.expect_err("a failed sync must not report publication");
            assert_eq!(error.raw_os_error(), Some(libc::EIO), "edge {failing}");
            let frontier = [&dest, &stage, &write]
                .iter()
                .map(|path| {
                    fs::symlink_metadata(path)
                        .map(|m| m.nlink())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>();
            let expected: [u64; 3] = match failing {
                1 => [0, 0, 1],
                2 => [0, 1, 0],
                3 => [2, 2, 0],
                _ => [1, 0, 0],
            };
            assert_eq!(frontier, expected, "edge {failing}");
            // Only the stage unlink, after the destination link's own
            // parent sync succeeded, can fail behind a canonical file.
            assert_eq!(
                clean(&dest, &stage, &write),
                failing == edges,
                "edge {failing}"
            );
            assert!(
                publish_fixed(&dest, &stage, &write, b"{}\n").is_err(),
                "edge {failing}: a held frontier was overwritten"
            );
        }
    }

    #[test]
    fn stable_read_rejects_wrong_mode_and_links() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("f");
        fs::write(&path, b"x").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(stable_read(&path, 10, &[1], Some(0o600)).is_err());
        assert_eq!(stable_read(&path, 10, &[1], None).unwrap(), b"x");
        fs::hard_link(&path, directory.path().join("g")).unwrap();
        assert!(stable_read(&path, 10, &[1], None).is_err());
        assert_eq!(hash_file(&path).unwrap(), sha256_hex(b"x"));
    }

    /// Runs `body` on this thread with `hook` installed at the read phases.
    fn with_hook<T>(hook: impl FnMut(ReadPhase, &Path) + 'static, body: impl FnOnce() -> T) -> T {
        READ_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        let result = body();
        READ_HOOK.with(|slot| *slot.borrow_mut() = None);
        result
    }

    fn mkfifo(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path for mkfifo(2).
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    }

    /// Opens a FIFO for writing without waiting, which releases a reader
    /// blocked in `open`.
    fn release_fifo(path: &Path) {
        let _ = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path);
    }

    /// The readers whose open is fixed in this module, as one signature.
    type Reader = fn(&Path) -> io::Result<Vec<u8>>;
    fn readers() -> [(&'static str, Reader); 2] {
        [
            ("stable_read", |path| {
                stable_read(path, 1024, &[1], Some(0o600))
            }),
            ("hash_file", |path| hash_file(path).map(String::into_bytes)),
        ]
    }

    /// `read` on its own thread, refused or answered within a bound; a
    /// reader still in `open` after the bound is released through `fifo`
    /// and reported as blocked.
    fn bounded(
        name: &str,
        read: Reader,
        path: PathBuf,
        swap: impl FnMut(ReadPhase, &Path) + Send + 'static,
        fifo: Option<PathBuf>,
    ) -> io::Result<Vec<u8>> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = sender.send(with_hook(swap, || read(&path)));
        });
        match receiver.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(result) => {
                worker.join().unwrap();
                result
            }
            Err(_) => {
                if let Some(fifo) = fifo {
                    release_fifo(&fifo);
                }
                panic!("{name}: still waiting in open after 10 s (FIFO swapped in)");
            }
        }
    }

    /// A race between the check and the open: the path is a private regular file
    /// at the last check and a FIFO at the open. The read is refused at
    /// once as not a regular file, instead of waiting for a writer.
    #[test]
    fn swap_before_open_to_a_fifo_is_refused_without_waiting() {
        for (name, read) in readers() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("f");
            fs::write(&path, b"x").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let mut swapped = false;
            let result = bounded(
                name,
                read,
                path.clone(),
                move |phase, path| {
                    if phase == ReadPhase::BeforeOpen && !swapped {
                        swapped = true;
                        fs::remove_file(path).unwrap();
                        mkfifo(path);
                    }
                },
                Some(path.clone()),
            );
            let error = result.expect_err(name);
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}: {error}");
        }
    }

    /// The same race with a symbolic link (to an otherwise acceptable file):
    /// the link is not followed and is refused with the same typed error as
    /// a link that was already there at the check.
    #[test]
    fn swap_before_open_to_a_symlink_is_refused() {
        for (name, read) in readers() {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("f");
            let target = directory.path().join("g");
            for file in [&path, &target] {
                fs::write(file, b"x").unwrap();
                fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
            }
            let mut swapped = false;
            let result = bounded(
                name,
                read,
                path.clone(),
                move |phase, path| {
                    if phase == ReadPhase::BeforeOpen && !swapped {
                        swapped = true;
                        fs::remove_file(path).unwrap();
                        std::os::unix::fs::symlink(&target, path).unwrap();
                    }
                },
                None,
            );
            let error = result.expect_err(name);
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}: {error}");
        }
    }

    /// What is already there at the call: a FIFO, a socket, a directory, a
    /// device, a symbolic link (live or dangling) are refused at once with
    /// InvalidData; only a missing name is NotFound.
    #[test]
    fn non_regular_entries_are_refused_without_waiting_and_only_absence_is_not_found() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let regular = root.join("regular");
        fs::write(&regular, b"x").unwrap();
        fs::set_permissions(&regular, fs::Permissions::from_mode(0o600)).unwrap();
        mkfifo(&root.join("fifo"));
        let _socket = std::os::unix::net::UnixListener::bind(root.join("sock")).unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        std::os::unix::fs::symlink(&regular, root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("missing"), root.join("dangling")).unwrap();
        for (name, read) in readers() {
            for entry in ["fifo", "sock", "dir", "link", "dangling"] {
                let path = root.join(entry);
                let fifo = (entry == "fifo").then(|| path.clone());
                let error = bounded(name, read, path, |_, _| {}, fifo).expect_err(entry);
                assert_eq!(
                    error.kind(),
                    io::ErrorKind::InvalidData,
                    "{name} {entry}: {error}"
                );
            }
            let error = read(&root.join("missing")).expect_err("missing");
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "{name}");
        }
        let error = hash_file(Path::new("/dev/null")).expect_err("device");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    fn private_file(directory: &Path, bytes: &[u8]) -> PathBuf {
        let path = directory.join("f");
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    /// Patterned bytes, so that a misplaced chunk changes the digest.
    fn pattern(length: usize) -> Vec<u8> {
        (0..length).map(|index| (index * 31 % 251) as u8).collect()
    }

    /// Acts on the file once, after the first chunk was read.
    fn after_first_chunk(
        mut act: impl FnMut(&Path) + 'static,
    ) -> impl FnMut(ReadPhase, &Path) + 'static {
        let mut done = false;
        move |phase, path| {
            if phase == ReadPhase::AfterChunk && !done {
                done = true;
                act(path);
            }
        }
    }

    fn append(path: &Path) {
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(b"grown")
            .unwrap();
    }

    fn truncate(path: &Path) {
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(1)
            .unwrap();
    }

    /// The two readers with bounds above the test files (3 hash chunks).
    fn large_readers() -> [(&'static str, Reader); 2] {
        [
            ("stable_read", |path| {
                stable_read(path, 4 * HASH_CHUNK, &[1], Some(0o600))
            }),
            ("hash_file", |path| hash_file(path).map(String::into_bytes)),
        ]
    }

    /// Growing, truncating or removing the file while it is read is a
    /// change for both readers (the stable meaning they had); a removed
    /// name is not reported as NotFound.
    #[test]
    fn growth_truncation_or_removal_while_read_is_a_change() {
        let remove = |path: &Path| fs::remove_file(path).unwrap();
        for (name, read) in large_readers() {
            for (what, act) in [
                ("grown", append as fn(&Path)),
                ("truncated", truncate),
                ("removed", remove),
            ] {
                let directory = tempfile::tempdir().unwrap();
                let path = private_file(directory.path(), &pattern(3 * HASH_CHUNK));
                let error = with_hook(after_first_chunk(act), || read(&path))
                    .expect_err(&format!("{name} {what}"));
                assert_eq!(
                    error.kind(),
                    io::ErrorKind::InvalidData,
                    "{name} {what}: {error}"
                );
            }
        }
    }

    /// A file of exactly `max` bytes that grows past it while read: the read
    /// stops at `max + 1` bytes (it never reads the growth) and is refused.
    #[test]
    fn a_bounded_read_stops_one_byte_past_the_bound() {
        let directory = tempfile::tempdir().unwrap();
        let max = 2 * READ_CHUNK;
        let path = private_file(directory.path(), &pattern(max));
        let chunks = std::rc::Rc::new(std::cell::Cell::new(0u64));
        let seen = chunks.clone();
        let mut grow = after_first_chunk(|path| {
            OpenOptions::new()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(&pattern(4 * READ_CHUNK))
                .unwrap();
        });
        let error = with_hook(
            move |phase, path| {
                if phase == ReadPhase::AfterChunk {
                    seen.set(seen.get() + 1);
                }
                grow(phase, path);
            },
            || stable_read(&path, max, &[1], Some(0o600)),
        )
        .expect_err("grown past the bound");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        // Two full chunks and the one extra byte.
        assert_eq!(chunks.get(), (max / READ_CHUNK) as u64 + 1);
    }

    /// For a regular file nothing changed: the same bytes, the same digest,
    /// the same bound (a file of exactly `max` bytes is read, `max + 1` is
    /// refused), and readback returns the identity of the file read.
    #[test]
    fn regular_files_read_exactly_as_before() {
        let directory = tempfile::tempdir().unwrap();
        for length in [
            0,
            1,
            READ_CHUNK - 1,
            READ_CHUNK,
            READ_CHUNK + 1,
            HASH_CHUNK + 7,
        ] {
            let bytes = pattern(length);
            let path = private_file(directory.path(), &bytes);
            assert_eq!(
                stable_read(&path, length, &[1], Some(0o600)).unwrap(),
                bytes
            );
            assert_eq!(stable_read(&path, length + 1, &[1], None).unwrap(), bytes);
            assert_eq!(hash_file(&path).unwrap(), sha256_hex(&bytes));
            if length > 0 {
                let error = stable_read(&path, length - 1, &[1], None).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            }
            let (dev, ino) = readback(&path, &bytes, 1).unwrap();
            assert_eq!((dev, ino), device_inode(&path).unwrap());
            if length > 0 {
                let mut other = bytes.clone();
                other[0] ^= 1;
                assert!(readback(&path, &other, 1).is_err());
            }
        }
        // Owner, mode and link checks come from the opened descriptor.
        let path = private_file(directory.path(), b"x");
        assert!(stable_read(&path, 1, &[2], None).is_err());
        assert!(readback(&path, b"x", 2).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(readback(&path, b"x", 1).is_err());
        assert_eq!(stable_read(&path, 1, &[1], Some(0o640)).unwrap(), b"x");
    }
}
