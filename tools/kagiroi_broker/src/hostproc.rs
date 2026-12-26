//! Host process facts: birth identities, liveness, process groups and
//! sessions, the `ps` snapshot the singleflight guard parses, clocks and
//! randomness.
//!
//! The birth identity matches `scripts/kagiroi_process_identity.py`
//! (`process-identity` / `process-matches`). On macOS it uses the
//! `KERN_PROC_PID` kinfo_proc start time in microseconds, cross-checked with
//! libproc `PROC_PIDTBSDINFO` whenever libproc can read the process. On Linux
//! it uses the `/proc` start ticks bound to the boot ID. Python and Rust
//! agree on the `pid_identity` stored in ActiveV2. The shared corpus
//! `scripts/tests/fixtures/process-birth-identity-darwin-v1.json` pins the
//! Darwin judgement for both implementations.

use sha2::{Digest, Sha256};
#[cfg(target_os = "macos")]
use std::ffi::OsString;
use std::fs;
use std::io;
use std::io::Read;
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// `pid_matches_identity` exit codes of the bash broker.
pub const IDENTITY_MATCHED: i32 = 0;
pub const IDENTITY_STALE: i32 = 75;
pub const IDENTITY_INDETERMINATE: i32 = 78;

/// One exact native observation of a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub pid: i32,
    /// `sha256:<hex>` exactly as the custodian prints it.
    pub start_token: String,
    pub process_group_id: i32,
    pub session_id: i32,
    pub parent_pid: i32,
    pub terminal_state: bool,
}

fn sha256_token(payload: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(payload)))
}

/// `(start_token, process_group_id, session_id, parent_pid, terminal_state)`.
type NativeStart = (String, i32, i32, i32, bool);

/// `SZOMB` in `<sys/proc.h>`.
#[cfg(any(target_os = "macos", test))]
pub(crate) const DARWIN_SZOMB: i64 = 5;
/// `sizeof(struct kinfo_proc)` on 64-bit Darwin.
#[cfg(any(target_os = "macos", test))]
pub(crate) const DARWIN_KINFO_PROC_SIZE: i64 = 648;
/// `sizeof(struct proc_bsdinfo)`.
#[cfg(any(target_os = "macos", test))]
pub(crate) const DARWIN_PROC_BSDINFO_SIZE: i64 = 136;
#[cfg(any(target_os = "macos", test))]
const DARWIN_EPERM: i64 = 1;
#[cfg(any(target_os = "macos", test))]
const DARWIN_ESRCH: i64 = 3;
/// `SSTOP` in `<sys/proc.h>`.
#[cfg(target_os = "macos")]
pub(crate) const DARWIN_SSTOP: i64 = 4;

/// Raw `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_PID, pid)` result. The values
/// are meaningful only when `rc == 0` and `size` is the exact record size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg(any(target_os = "macos", test))]
pub(crate) struct KinfoRead {
    pub rc: i64,
    pub size: i64,
    pub pid: i64,
    pub sec: i64,
    pub usec: i64,
    pub stat: i64,
    pub ppid: i64,
    pub pgid: i64,
}

/// Raw libproc `PROC_PIDTBSDINFO` result; `errno` is kept only for a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg(any(target_os = "macos", test))]
pub(crate) struct LibprocRead {
    pub size: i64,
    pub errno: i64,
    pub pid: i64,
    pub sec: i64,
    pub usec: i64,
    pub status: i64,
    pub ppid: i64,
    pub pgid: i64,
}

/// One raw Darwin observation in read order: `getsid`, kinfo, libproc,
/// `getsid`, `getpgid` (`-1` for a failed id call).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg(any(target_os = "macos", test))]
pub(crate) struct DarwinSnapshot {
    pub sid_before: i64,
    pub kinfo: KinfoRead,
    pub libproc: LibprocRead,
    pub sid_after: i64,
    pub pgid: i64,
}

/// `darwin_snapshot_birth` of the custodian. kinfo_proc is the birth source;
/// when libproc can also read the process every shared value must agree. The
/// only accepted libproc failure is EPERM (credentials it will not expose,
/// e.g. a running setuid-root `/bin/ps`); kinfo still carries the same kernel
/// `p_start`. Any other failure, short read or disagreement is `None`, which
/// is never evidence of death.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn darwin_snapshot_birth(
    pid: i32,
    snapshot: &DarwinSnapshot,
) -> Option<(i64, i64, i32, i32, i32, bool)> {
    let pid = i64::from(pid);
    let kinfo = &snapshot.kinfo;
    let libproc = &snapshot.libproc;
    if snapshot.sid_before < 0
        || snapshot.sid_after < 0
        || snapshot.sid_before != snapshot.sid_after
        || snapshot.pgid < 0
    {
        return None;
    }
    if kinfo.rc != 0 || kinfo.size != DARWIN_KINFO_PROC_SIZE {
        return None;
    }
    if kinfo.pid != pid
        || kinfo.pgid != snapshot.pgid
        || kinfo.sec <= 0
        || !(0..1_000_000).contains(&kinfo.usec)
    {
        return None;
    }
    let mut terminal = kinfo.stat == DARWIN_SZOMB;
    if libproc.size == DARWIN_PROC_BSDINFO_SIZE {
        if (
            libproc.pid,
            libproc.sec,
            libproc.usec,
            libproc.pgid,
            libproc.ppid,
        ) != (pid, kinfo.sec, kinfo.usec, kinfo.pgid, kinfo.ppid)
        {
            return None;
        }
        terminal = terminal || libproc.status == DARWIN_SZOMB;
    } else if !(libproc.size <= 0 && libproc.errno == DARWIN_EPERM) {
        return None;
    }
    Some((
        kinfo.sec,
        kinfo.usec,
        i32::try_from(snapshot.pgid).ok()?,
        i32::try_from(snapshot.sid_after).ok()?,
        i32::try_from(kinfo.ppid).ok()?,
        terminal,
    ))
}

/// `darwin_birth_from_snapshots` of the custodian.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn darwin_birth(
    pid: i32,
    before: &DarwinSnapshot,
    after: &DarwinSnapshot,
) -> Option<NativeStart> {
    let first = darwin_snapshot_birth(pid, before)?;
    let second = darwin_snapshot_birth(pid, after)?;
    if (first.0, first.1, first.2, first.3, first.4)
        != (second.0, second.1, second.2, second.3, second.4)
    {
        return None;
    }
    let token = sha256_token(format!("{pid}\0{}\0{}", first.0, first.1).as_bytes());
    Some((token, first.2, first.3, first.4, first.5 || second.5))
}

/// `darwin_transient_disagreement` of the custodian: whether an unavailable
/// observation is only a parent or state transition of one unchanged birth.
/// Every read must succeed and agree on the pid, the birth, the session and
/// the group; only `ppid` (between snapshots, or kinfo against libproc) and
/// the process state may differ. libproc may be unreadable only with EPERM,
/// or with ESRCH while kinfo already reports a zombie. Anything else (a
/// failed or short read, another errno, a moved session or group, another
/// birth) is not this shape.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn darwin_transient(pid: i32, before: &DarwinSnapshot, after: &DarwinSnapshot) -> bool {
    let pid = i64::from(pid);
    let scope = |snapshot: &DarwinSnapshot| -> Option<(i64, i64, i64, i64)> {
        let kinfo = &snapshot.kinfo;
        let libproc = &snapshot.libproc;
        if snapshot.sid_before < 0
            || snapshot.sid_before != snapshot.sid_after
            || snapshot.pgid < 0
            || kinfo.rc != 0
            || kinfo.size != DARWIN_KINFO_PROC_SIZE
            || kinfo.pid != pid
            || kinfo.pgid != snapshot.pgid
            || kinfo.sec <= 0
            || !(0..1_000_000).contains(&kinfo.usec)
        {
            return None;
        }
        if libproc.size == DARWIN_PROC_BSDINFO_SIZE {
            if (libproc.pid, libproc.sec, libproc.usec, libproc.pgid)
                != (pid, kinfo.sec, kinfo.usec, kinfo.pgid)
            {
                return None;
            }
        } else if libproc.size > 0
            || !(libproc.errno == DARWIN_EPERM
                || (libproc.errno == DARWIN_ESRCH && kinfo.stat == DARWIN_SZOMB))
        {
            return None;
        }
        Some((kinfo.sec, kinfo.usec, snapshot.sid_after, snapshot.pgid))
    };
    matches!((scope(before), scope(after)), (Some(first), Some(second)) if first == second)
        && darwin_birth(pid as i32, before, after).is_none()
}

/// The Linux shape of `darwin_transient`: one boot and one birth in one
/// session and group whose parent alone differs between the two reads.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn linux_transient(before: &LinuxStat, after: &LinuxStat) -> bool {
    before.boot_id == after.boot_id
        && before.start_ticks == after.start_ticks
        && before.session_id == after.session_id
        && before.process_group_id == after.process_group_id
        && before.parent_pid != after.parent_pid
}

/// The fields of one `/proc/<pid>/stat` read used by the birth observation.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinuxStat {
    pub start_ticks: String,
    pub process_group_id: i32,
    pub session_id: i32,
    pub parent_pid: i32,
    pub state: String,
    pub boot_id: String,
}

/// 64-bit Darwin `struct kinfo_proc` (`<sys/sysctl.h>`, `<sys/proc.h>`). Only
/// the birth, `p_stat`, `p_pid`, `e_ppid` and `e_pgid` are read; pointer
/// members are kernel addresses kept as integers and never dereferenced.
#[cfg(target_os = "macos")]
mod darwin_kinfo {
    #[repr(C)]
    pub struct Timeval {
        pub tv_sec: i64,
        pub tv_usec: i32,
    }

    #[repr(C)]
    pub struct ExternProc {
        // `p_un`: two queue pointers or `__p_starttime`, both 16 bytes.
        pub p_starttime: Timeval,
        pub p_vmspace: usize,
        pub p_sigacts: usize,
        pub p_flag: i32,
        pub p_stat: i8,
        pub p_pid: i32,
        pub p_oppid: i32,
        pub p_dupfd: i32,
        pub user_stack: usize,
        pub exit_thread: usize,
        pub p_debugger: i32,
        pub sigwait: i32,
        pub p_estcpu: u32,
        pub p_cpticks: i32,
        pub p_pctcpu: u32,
        pub p_wchan: usize,
        pub p_wmesg: usize,
        pub p_swtime: u32,
        pub p_slptime: u32,
        pub p_realtimer: [Timeval; 2],
        pub p_rtime: Timeval,
        pub p_uticks: u64,
        pub p_sticks: u64,
        pub p_iticks: u64,
        pub p_traceflag: i32,
        pub p_tracep: usize,
        pub p_siglist: i32,
        pub p_textvp: usize,
        pub p_holdcnt: i32,
        pub p_sigmask: u32,
        pub p_sigignore: u32,
        pub p_sigcatch: u32,
        pub p_priority: u8,
        pub p_usrpri: u8,
        pub p_nice: i8,
        pub p_comm: [u8; 17],
        pub p_pgrp: usize,
        pub p_addr: usize,
        pub p_xstat: u16,
        pub p_acflag: u16,
        pub p_ru: usize,
    }

    #[repr(C)]
    pub struct Pcred {
        pub pc_lock: [u8; 72],
        pub pc_ucred: usize,
        pub p_ruid: u32,
        pub p_svuid: u32,
        pub p_rgid: u32,
        pub p_svgid: u32,
        pub p_refcnt: i32,
    }

    #[repr(C)]
    pub struct Ucred {
        pub cr_ref: i32,
        pub cr_uid: u32,
        pub cr_ngroups: i16,
        pub cr_groups: [u32; 16],
    }

    #[repr(C)]
    pub struct Vmspace {
        pub dummy: i32,
        pub dummy2: usize,
        pub dummy3: [i32; 5],
        pub dummy4: [usize; 3],
    }

    #[repr(C)]
    pub struct Eproc {
        pub e_paddr: usize,
        pub e_sess: usize,
        pub e_pcred: Pcred,
        pub e_ucred: Ucred,
        pub e_vm: Vmspace,
        pub e_ppid: i32,
        pub e_pgid: i32,
        pub e_jobc: i16,
        pub e_tdev: i32,
        pub e_tpgid: i32,
        pub e_tsess: usize,
        pub e_wmesg: [u8; 8],
        pub e_xsize: i32,
        pub e_xrssize: i16,
        pub e_xccount: i16,
        pub e_xswrss: i16,
        pub e_flag: i32,
        pub e_login: [u8; 12],
        pub e_spare: [i32; 4],
    }

    #[repr(C)]
    pub struct KinfoProc {
        pub kp_proc: ExternProc,
        pub kp_eproc: Eproc,
    }

    const _: () = assert!(std::mem::size_of::<KinfoProc>() == 648);
    const _: () = assert!(std::mem::offset_of!(KinfoProc, kp_eproc) == 296);
    const _: () = assert!(std::mem::offset_of!(ExternProc, p_starttime) == 0);
    const _: () = assert!(std::mem::offset_of!(Timeval, tv_usec) == 8);
    const _: () = assert!(std::mem::offset_of!(ExternProc, p_stat) == 36);
    const _: () = assert!(std::mem::offset_of!(ExternProc, p_pid) == 40);
    const _: () = assert!(std::mem::offset_of!(Eproc, e_ppid) == 264);
    const _: () = assert!(std::mem::offset_of!(Eproc, e_pgid) == 268);
    const _: () = assert!(std::mem::size_of::<libc::proc_bsdinfo>() == 136);
}

#[cfg(target_os = "macos")]
fn darwin_read_kinfo(pid: i32) -> KinfoRead {
    let mut name = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    // SAFETY: `KinfoProc` is plain old data made of integers.
    let mut info: darwin_kinfo::KinfoProc = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<darwin_kinfo::KinfoProc>();
    // SAFETY: `name` holds 4 ints and `info` is valid for `size` bytes for
    // the whole call; no new value is written.
    let rc = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            4,
            (&mut info as *mut darwin_kinfo::KinfoProc).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    KinfoRead {
        rc: i64::from(rc),
        size: i64::try_from(size).unwrap_or(-1),
        pid: i64::from(info.kp_proc.p_pid),
        sec: info.kp_proc.p_starttime.tv_sec,
        usec: i64::from(info.kp_proc.p_starttime.tv_usec),
        stat: i64::from(info.kp_proc.p_stat),
        ppid: i64::from(info.kp_eproc.e_ppid),
        pgid: i64::from(info.kp_eproc.e_pgid),
    }
}

#[cfg(target_os = "macos")]
fn darwin_read_libproc(pid: i32) -> LibprocRead {
    // SAFETY: `proc_bsdinfo` is plain old data; libproc writes at most
    // `size_of` bytes into it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is valid for `size` bytes for the whole call.
    let observed = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    let errno = if observed <= 0 {
        std::io::Error::last_os_error()
            .raw_os_error()
            .map_or(0, i64::from)
    } else {
        0
    };
    LibprocRead {
        size: i64::from(observed),
        errno,
        pid: i64::from(info.pbi_pid),
        sec: i64::try_from(info.pbi_start_tvsec).unwrap_or(-1),
        usec: i64::try_from(info.pbi_start_tvusec).unwrap_or(-1),
        status: i64::from(info.pbi_status),
        ppid: i64::from(info.pbi_ppid),
        pgid: i64::from(info.pbi_pgid),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn darwin_read(pid: i32) -> DarwinSnapshot {
    // SAFETY: getsid/getpgid take a pid and only return an id or -1.
    let sid_before = unsafe { libc::getsid(pid) };
    let kinfo = darwin_read_kinfo(pid);
    let libproc = darwin_read_libproc(pid);
    // SAFETY: as above.
    let sid_after = unsafe { libc::getsid(pid) };
    // SAFETY: as above.
    let pgid = unsafe { libc::getpgid(pid) };
    DarwinSnapshot {
        sid_before: i64::from(sid_before),
        kinfo,
        libproc,
        sid_after: i64::from(sid_after),
        pgid: i64::from(pgid),
    }
}

/// A birth observation that could not be made. `transient_shape` is true
/// only for the `darwin_transient` / `linux_transient` shape; it never
/// makes the observation available and is never evidence of life or death.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable {
    pub transient_shape: bool,
}

#[cfg(target_os = "macos")]
fn native_start_with(
    pid: i32,
    mut read: impl FnMut(i32) -> DarwinSnapshot,
) -> Result<NativeStart, Unavailable> {
    let before = read(pid);
    let after = read(pid);
    darwin_birth(pid, &before, &after).ok_or(Unavailable {
        transient_shape: darwin_transient(pid, &before, &after),
    })
}

#[cfg(target_os = "macos")]
fn native_start(pid: i32) -> Result<NativeStart, Unavailable> {
    native_start_with(pid, darwin_read)
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_read(pid: i32) -> Option<LinuxStat> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = raw.rfind(')')?;
    let fields: Vec<&str> = raw.get(close + 2..)?.split_whitespace().collect();
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let boot_id = boot_id.trim().to_string();
    if boot_id.is_empty() {
        return None;
    }
    Some(LinuxStat {
        start_ticks: fields.get(19)?.to_string(),
        process_group_id: fields.get(2)?.parse().ok()?,
        session_id: fields.get(3)?.parse().ok()?,
        parent_pid: fields.get(1)?.parse().ok()?,
        state: fields.first()?.to_string(),
        boot_id,
    })
}

#[cfg(target_os = "linux")]
fn native_start(pid: i32) -> Result<NativeStart, Unavailable> {
    let opaque = Unavailable {
        transient_shape: false,
    };
    let before = linux_read(pid).ok_or(opaque)?;
    let after = linux_read(pid).ok_or(opaque)?;
    linux_native_start(pid, &before, &after)
}

#[cfg(target_os = "linux")]
fn linux_native_start(
    pid: i32,
    before: &LinuxStat,
    after: &LinuxStat,
) -> Result<NativeStart, Unavailable> {
    if (
        &before.start_ticks,
        before.process_group_id,
        before.session_id,
        before.parent_pid,
        &before.boot_id,
    ) != (
        &after.start_ticks,
        after.process_group_id,
        after.session_id,
        after.parent_pid,
        &after.boot_id,
    ) {
        return Err(Unavailable {
            transient_shape: linux_transient(before, after),
        });
    }
    let token =
        sha256_token(format!("{pid}\0{}\0{}", before.start_ticks, before.boot_id).as_bytes());
    let terminal =
        matches!(before.state.as_str(), "Z" | "X") || matches!(after.state.as_str(), "Z" | "X");
    Ok((
        token,
        before.process_group_id,
        before.session_id,
        before.parent_pid,
        terminal,
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn native_start(_pid: i32) -> Result<NativeStart, Unavailable> {
    Err(Unavailable {
        transient_shape: false,
    })
}

fn observation_from(pid: i32, start: Option<NativeStart>) -> Option<Observation> {
    let (start_token, process_group_id, session_id, parent_pid, terminal_state) = start?;
    Some(Observation {
        pid,
        start_token,
        process_group_id,
        session_id,
        parent_pid,
        terminal_state,
    })
}

/// When `pid` started (Unix ms), from the exact kernel record of that
/// process. `None` says nothing about the process.
#[cfg(target_os = "macos")]
pub fn started_unix_ms(pid: i32) -> Option<u64> {
    let kinfo = darwin_read_kinfo(pid);
    if kinfo.rc != 0
        || kinfo.size != DARWIN_KINFO_PROC_SIZE
        || kinfo.pid != i64::from(pid)
        || kinfo.sec <= 0
        || !(0..1_000_000).contains(&kinfo.usec)
    {
        return None;
    }
    (kinfo.sec as u64)
        .checked_mul(1000)?
        .checked_add(kinfo.usec as u64 / 1000)
}

#[cfg(not(target_os = "macos"))]
pub fn started_unix_ms(_pid: i32) -> Option<u64> {
    None
}

/// `process_observation(pid)` of the custodian.
pub fn observe(pid: i32) -> Option<Observation> {
    observe_detail(pid).ok()
}

/// `observe` that keeps the shape of an unavailable observation.
pub fn observe_detail(pid: i32) -> Result<Observation, Unavailable> {
    if pid <= 0 {
        return Err(Unavailable {
            transient_shape: false,
        });
    }
    let start = native_start(pid)?;
    Ok(observation_from(pid, Some(start)).expect("a native start is an observation"))
}

/// `observe_detail` with injected Darwin reads (tests only).
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn observe_detail_with(
    pid: i32,
    read: impl FnMut(i32) -> DarwinSnapshot,
) -> Result<Observation, Unavailable> {
    if pid <= 0 {
        return Err(Unavailable {
            transient_shape: false,
        });
    }
    let start = native_start_with(pid, read)?;
    Ok(observation_from(pid, Some(start)).expect("a native start is an observation"))
}

/// `observe` with injected Darwin reads (tests only).
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn observe_with(
    pid: i32,
    read: impl FnMut(i32) -> DarwinSnapshot,
) -> Option<Observation> {
    observe_detail_with(pid, read).ok()
}

/// One transient unavailable observation (`transient_indeterminate` of the
/// custodian): the birth reads had the transient shape, `kill(pid, 0)`
/// succeeded and no exit was observed. Only bounded cleanup loops may
/// observe again on this error, within their existing deadline; everything
/// else keeps the plain indeterminate error.
#[derive(Debug)]
pub struct TransientIndeterminate {
    pub pid: i32,
    pub reason: &'static str,
}
impl std::fmt::Display for TransientIndeterminate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason)
    }
}
impl std::error::Error for TransientIndeterminate {}

/// The indeterminate error for `pid`: typed transient only for the narrow
/// shape, otherwise the same untyped error as before.
pub fn indeterminate(pid: i32, unavailable: Unavailable, reason: &'static str) -> io::Error {
    indeterminate_with(io::ErrorKind::Other, pid, unavailable, reason)
}

/// `indeterminate` with the caller's existing error kind.
pub fn indeterminate_with(
    kind: io::ErrorKind,
    pid: i32,
    unavailable: Unavailable,
    reason: &'static str,
) -> io::Error {
    if transient_unavailable(pid, unavailable) {
        io::Error::new(kind, TransientIndeterminate { pid, reason })
    } else {
        io::Error::new(kind, reason)
    }
}

/// The pid of a `TransientIndeterminate` error.
pub fn transient_pid(error: &io::Error) -> Option<i32> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<TransientIndeterminate>())
        .map(|transient| transient.pid)
}

fn transient_unavailable(pid: i32, unavailable: Unavailable) -> bool {
    // SAFETY: signal 0 performs only the existence and permission check.
    unavailable.transient_shape
        && pid > 0
        && unsafe { libc::kill(pid, 0) } == 0
        && exit_observed_by_kqueue(pid) == Some(false)
}

/// Whether the exact birth `expected` is currently stopped (`SSTOP`, Linux
/// `T`). A read of another birth or a failed read is "not stopped". This is
/// only a liveness input: a wrong answer can delay or fail recovery closed,
/// it never authorizes a signal.
pub fn stopped_exact(expected: &Observation) -> bool {
    #[cfg(target_os = "macos")]
    {
        let kinfo = darwin_read_kinfo(expected.pid);
        kinfo.rc == 0
            && kinfo.size == DARWIN_KINFO_PROC_SIZE
            && kinfo.pid == i64::from(expected.pid)
            && sha256_token(format!("{}\0{}\0{}", expected.pid, kinfo.sec, kinfo.usec).as_bytes())
                == expected.start_token
            && kinfo.stat == DARWIN_SSTOP
    }
    #[cfg(target_os = "linux")]
    {
        linux_read(expected.pid).is_some_and(|stat| {
            sha256_token(
                format!("{}\0{}\0{}", expected.pid, stat.start_ticks, stat.boot_id).as_bytes(),
            ) == expected.start_token
                && stat.state == "T"
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = expected;
        false
    }
}

/// Raw, unjudged process facts for diagnostics (`role=diagnostic_fallback`).
/// Nothing here is an identity, a liveness verdict or signal authority.
pub fn diagnostic(pid: i32) -> serde_json::Value {
    #[cfg(target_os = "macos")]
    {
        let read = darwin_read(pid);
        serde_json::json!({"pid":pid,"source":"darwin_kinfo_proc","sid":read.sid_after,"getpgid":read.pgid,
            "kinfo_rc":read.kinfo.rc,"kinfo_size":read.kinfo.size,"ppid":read.kinfo.ppid,"pgid":read.kinfo.pgid,
            "p_stat":read.kinfo.stat,"birth_sec":read.kinfo.sec,"birth_usec":read.kinfo.usec,
            "libproc_size":read.libproc.size,"libproc_errno":read.libproc.errno})
    }
    #[cfg(target_os = "linux")]
    {
        match linux_read(pid) {
            Some(stat) => {
                serde_json::json!({"pid":pid,"source":"linux_proc_stat","sid":stat.session_id,
                "ppid":stat.parent_pid,"pgid":stat.process_group_id,"state":stat.state,"start_ticks":stat.start_ticks})
            }
            None => serde_json::json!({"pid":pid,"source":"linux_proc_stat","available":false}),
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        serde_json::json!({"pid":pid,"available":false})
    }
}

/// `pid_identity`: the hex start token of a live, non-terminal process.
pub fn pid_identity(pid: i32) -> Option<String> {
    let observation = observe(pid)?;
    if observation.terminal_state {
        return None;
    }
    observation
        .start_token
        .strip_prefix("sha256:")
        .map(str::to_string)
}

#[cfg(target_os = "macos")]
fn exit_observed_by_kqueue(pid: i32) -> Option<bool> {
    // SAFETY: kqueue() takes no arguments and returns a descriptor or -1.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return None;
    }
    // SAFETY: `kevent` is plain old data.
    let mut change: libc::kevent = unsafe { std::mem::zeroed() };
    change.ident = pid as libc::uintptr_t;
    change.filter = libc::EVFILT_PROC;
    change.flags = libc::EV_ADD | libc::EV_ENABLE;
    change.fflags = libc::NOTE_EXIT;
    // SAFETY: as above.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    let timeout = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: one change and one event slot, both valid for the call.
    let observed = unsafe { libc::kevent(queue, &change, 1, &mut event, 1, &timeout) };
    let errno = std::io::Error::last_os_error().raw_os_error();
    // SAFETY: `queue` is a descriptor this function owns.
    unsafe {
        libc::close(queue);
    }
    if observed < 0 {
        return if errno == Some(libc::ESRCH) {
            Some(false)
        } else {
            None
        };
    }
    Some(
        observed > 0
            && event.ident == pid as libc::uintptr_t
            && event.fflags & libc::NOTE_EXIT != 0,
    )
}

#[cfg(not(target_os = "macos"))]
fn exit_observed_by_kqueue(_pid: i32) -> Option<bool> {
    Some(false)
}

/// `classify_unavailable_process`: 75 only for a proven-dead pid.
fn classify_unavailable(pid: i32) -> i32 {
    // SAFETY: signal 0 performs only the existence and permission check.
    if unsafe { libc::kill(pid, 0) } != 0 {
        let errno = std::io::Error::last_os_error().raw_os_error();
        return if errno == Some(libc::ESRCH) {
            IDENTITY_STALE
        } else {
            IDENTITY_INDETERMINATE
        };
    }
    match exit_observed_by_kqueue(pid) {
        Some(true) => IDENTITY_STALE,
        _ => IDENTITY_INDETERMINATE,
    }
}

/// `pid_matches_identity`: 0 matched, 75 stale (dead, terminal or reused),
/// 78 indeterminate.
pub fn identity_status(pid: i32, expected_hex: &str) -> i32 {
    let valid_token = expected_hex.len() == 64
        && expected_hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if pid <= 0 || !valid_token {
        return IDENTITY_INDETERMINATE;
    }
    status_of(observe(pid), expected_hex, || classify_unavailable(pid))
}

/// The `identity_status` judgement of one observation; `classify` runs only
/// for a missing observation.
pub(crate) fn status_of(
    observation: Option<Observation>,
    expected_hex: &str,
    classify: impl FnOnce() -> i32,
) -> i32 {
    let expected = format!("sha256:{expected_hex}");
    match observation {
        Some(observation) if observation.start_token == expected && !observation.terminal_state => {
            IDENTITY_MATCHED
        }
        Some(_) => IDENTITY_STALE,
        None => classify(),
    }
}

/// `kill -0 pid` (the broker's `pid_is_live`).
pub fn pid_is_live(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 performs only the existence and permission check.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether a SIGCHLD disposition may make the kernel reap children at exit
/// (`SIG_IGN`, or `SA_NOCLDWAIT`): no zombie then keeps a pid allocated. Set
/// in the process itself, either one does. Whether an inherited `SIG_IGN`
/// still does is platform-defined (macOS clears its effect at exec but still
/// reports it, Linux keeps it), so the disposition alone decides.
pub(crate) fn auto_reaps(action: &libc::sigaction) -> bool {
    action.sa_sigaction == libc::SIG_IGN || action.sa_flags & libc::SA_NOCLDWAIT != 0
}

/// The current process's SIGCHLD disposition reaps children automatically.
/// An unreadable disposition counts as auto-reaping (fail closed).
pub fn sigchld_auto_reaps() -> bool {
    // SAFETY: `sigaction` is plain old data; a null new action only reads.
    let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
    // SAFETY: valid out pointer, no new disposition is installed.
    if unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), &mut current) } != 0 {
        return true;
    }
    auto_reaps(&current)
}

/// `kill -0 -pgid`, with the errno when it is refused (for diagnostics).
pub fn group_liveness(pgid: i32) -> (bool, Option<i32>) {
    if pgid <= 1 {
        return (false, None);
    }
    // SAFETY: signal 0 to a process group performs only the existence check.
    if unsafe { libc::kill(-pgid, 0) } == 0 {
        return (true, None);
    }
    let errno = std::io::Error::last_os_error().raw_os_error();
    (errno == Some(libc::EPERM), errno)
}

pub fn signal_group(pgid: i32, signal: i32) {
    if pgid > 1 {
        // SAFETY: sending a signal has no memory-safety preconditions.
        unsafe {
            libc::kill(-pgid, signal);
        }
    }
}

/// Session id of `pid`, when observable.
#[cfg(test)]
pub(crate) fn session_of(pid: i32) -> Option<i32> {
    // SAFETY: getsid takes a pid and returns an id or -1.
    let sid = unsafe { libc::getsid(pid) };
    (sid >= 0).then_some(sid)
}

/// Every pid currently visible.
#[cfg(target_os = "macos")]
pub fn all_pids() -> io::Result<Vec<i32>> {
    let mut capacity = 4096usize;
    loop {
        let mut buffer = vec![0 as libc::c_int; capacity];
        let bytes = (capacity * std::mem::size_of::<libc::c_int>()) as libc::c_int;
        // SAFETY: the buffer is valid for `bytes` bytes for the whole call.
        let count = unsafe { libc::proc_listallpids(buffer.as_mut_ptr().cast(), bytes) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        let count = count as usize;
        if count < capacity {
            buffer.truncate(count);
            return Ok(buffer.into_iter().filter(|pid| *pid > 0).collect());
        }
        capacity *= 2;
        if capacity > 1 << 22 {
            return Err(io::Error::other("process_enumeration_capacity_exceeded"));
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn all_pids() -> io::Result<Vec<i32>> {
    let mut pids = Vec::new();
    for entry in fs::read_dir("/proc")? {
        if let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
            && pid > 0
        {
            pids.push(pid);
        }
    }
    Ok(pids)
}

/// Live members of session `sid`, excluding `exclude`.
pub fn session_members(sid: i32, exclude: &[i32]) -> io::Result<Vec<Observation>> {
    session_members_with(
        sid,
        exclude,
        all_pids,
        |pid| {
            // SAFETY: getsid only queries this PID's session.
            let sid = unsafe { libc::getsid(pid) };
            if sid >= 0 {
                Ok(Some(sid))
            } else {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ESRCH) {
                    Ok(None)
                } else {
                    Err(error)
                }
            }
        },
        |pid| match observe_detail(pid) {
            Ok(value) => Ok(Some(value)),
            Err(_) if classify_unavailable(pid) == IDENTITY_STALE => Ok(None),
            Err(unavailable) => Err(indeterminate(
                pid,
                unavailable,
                "session_member_identity_unavailable",
            )),
        },
    )
}

pub(crate) fn session_members_with(
    sid: i32,
    exclude: &[i32],
    enumerate: impl FnOnce() -> io::Result<Vec<i32>>,
    mut session: impl FnMut(i32) -> io::Result<Option<i32>>,
    mut observation: impl FnMut(i32) -> io::Result<Option<Observation>>,
) -> io::Result<Vec<Observation>> {
    if sid <= 1 {
        return Err(io::Error::other("session_identity_invalid"));
    }
    let mut members = Vec::new();
    for pid in enumerate()? {
        if exclude.contains(&pid) || session(pid)? != Some(sid) {
            continue;
        }
        if let Some(value) = observation(pid)? {
            if value.session_id != sid {
                return Err(io::Error::other("session_member_identity_changed"));
            }
            if !value.terminal_state {
                members.push(value);
            }
        }
    }
    members.sort_by_key(|member| member.pid);
    Ok(members)
}

/// Recheck the observed birth and session immediately before signaling. A
/// missing process is harmless; an unknown or different process is not ours.
pub fn signal_observed(expected: &Observation, signal: i32) -> io::Result<bool> {
    signal_observed_with(
        expected,
        signal,
        observe_detail,
        classify_unavailable,
        |pid, signal| {
            // SAFETY: no memory access; the caller rechecked the exact
            // observed identity immediately before this call.
            if unsafe { libc::kill(pid, signal) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        },
    )
}

/// `signal_observed` with the observation, the unavailable classification
/// and the signal delivery injected. `kill` is the only signaling edge and
/// runs only for a fresh, exactly matching, non-terminal observation.
pub(crate) fn signal_observed_with(
    expected: &Observation,
    signal: i32,
    observe: impl FnOnce(i32) -> Result<Observation, Unavailable>,
    classify: impl FnOnce(i32) -> i32,
    kill: impl FnOnce(i32, i32) -> io::Result<()>,
) -> io::Result<bool> {
    let current = match observe(expected.pid) {
        Ok(current) => current,
        Err(_) if classify(expected.pid) == IDENTITY_STALE => return Ok(false),
        Err(unavailable) => {
            return Err(indeterminate(
                expected.pid,
                unavailable,
                "signal_process_identity_unavailable",
            ));
        }
    };
    if current.start_token != expected.start_token
        || current.session_id != expected.session_id
        || current.process_group_id != expected.process_group_id
    {
        return Err(io::Error::other("signal_process_identity_changed"));
    }
    if current.terminal_state {
        return Ok(false);
    }
    match kill(current.pid, signal) {
        Ok(()) => Ok(true),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Current working directory of `pid` (`lsof -d cwd` on macOS in bash).
#[cfg(target_os = "macos")]
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    // SAFETY: `proc_vnodepathinfo` is plain old data.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer is valid for `size` bytes for the whole call.
    let observed = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&mut info as *mut libc::proc_vnodepathinfo).cast(),
            size,
        )
    };
    if observed != size {
        return None;
    }
    let raw: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flat_map(|chunk| chunk.iter().map(|byte| *byte as u8))
        .take_while(|byte| *byte != 0)
        .collect();
    (!raw.is_empty()).then(|| PathBuf::from(OsString::from_vec(raw)))
}

#[cfg(not(target_os = "macos"))]
pub fn process_cwd(pid: i32) -> Option<PathBuf> {
    fs::canonicalize(format!("/proc/{pid}/cwd")).ok()
}

/// `LC_ALL=C ps -axww -o pid=,ppid=,lstart=,command=`.
pub fn ps_snapshot(ps: &Path) -> Option<String> {
    let output = Command::new(ps)
        .args(["-axww", "-o", "pid=,ppid=,lstart=,command="])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn clock_ms(clock: libc::clockid_t) -> u64 {
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `value` is a valid, writable timespec.
    unsafe {
        libc::clock_gettime(clock, &mut value);
    }
    (value.tv_sec as u64) * 1000 + (value.tv_nsec as u64) / 1_000_000
}

/// `time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1_000_000`.
pub fn monotonic_ms() -> u64 {
    clock_ms(libc::CLOCK_MONOTONIC)
}

/// `time.time_ns() // 1_000_000`.
pub fn epoch_ms() -> u64 {
    clock_ms(libc::CLOCK_REALTIME)
}

pub fn epoch_secs() -> i64 {
    (epoch_ms() / 1000) as i64
}

/// The identity of the current boot: `kern.bootsessionuuid` on macOS, the
/// kernel boot id on Linux. `None` when it cannot be read.
pub fn boot_session() -> Option<String> {
    #[cfg(target_os = "macos")]
    let text = {
        let name = c"kern.bootsessionuuid";
        let mut size: libc::size_t = 0;
        // SAFETY: a size query with a null buffer for a NUL-terminated name.
        if unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            || size == 0
            || size > 256
        {
            return None;
        }
        let mut buffer = vec![0u8; size];
        // SAFETY: `buffer` is valid for `size` bytes for the whole call.
        if unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
        {
            return None;
        }
        buffer.truncate(size);
        String::from_utf8(buffer).ok()?
    };
    #[cfg(target_os = "linux")]
    let text = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let text = String::new();
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!text.is_empty()
        && text.len() <= 128
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    .then(|| text.to_string())
}

fn utc_fields(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant), proleptic Gregorian, UTC.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    if month <= 2 {
        year += 1;
    }
    (
        year,
        month,
        day,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// `%Y-%m-%dT%H:%M:%SZ` of `secs`.
pub fn utc_iso(secs: i64) -> String {
    let (year, month, day, hour, minute, second) = utc_fields(secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// `date -u +%Y%m%dT%H%M%SZ` of `secs`.
pub fn utc_compact(secs: i64) -> String {
    let (year, month, day, hour, minute, second) = utc_fields(secs);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

pub fn now_utc() -> String {
    utc_iso(epoch_secs())
}

/// `n` bytes from `/dev/urandom`.
pub fn random_bytes(count: usize) -> Option<Vec<u8>> {
    let mut file = fs::File::open("/dev/urandom").ok()?;
    let mut buffer = vec![0u8; count];
    file.read_exact(&mut buffer).ok()?;
    Some(buffer)
}

pub fn random_hex(bytes: usize) -> Option<String> {
    random_bytes(bytes).map(hex::encode)
}

/// Live process scenarios shared by the hostproc and native recovery tests.
#[cfg(all(test, target_os = "macos"))]
pub(crate) mod test_support {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, ChildStdout};
    use std::time::{Duration, Instant};

    /// A pipe whose buffer is already full, so a writer blocks on its first
    /// write and stays alive until the read end is drained or closed.
    fn full_pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` has room for the two descriptors pipe() returns.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: pipe() returned two new descriptors owned by nothing else.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let fd = write.as_raw_fd();
        // SAFETY: fcntl on a descriptor this function owns.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(flags >= 0);
        // SAFETY: as above.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let chunk = [b'x'; 4096];
        // A full-size write can fail while space for a shorter write remains.
        for buffer in [&chunk[..], &chunk[..1]] {
            loop {
                // SAFETY: `buffer` is valid for its length for the whole call.
                let written = unsafe { libc::write(fd, buffer.as_ptr().cast(), buffer.len()) };
                if written < 0 {
                    assert_eq!(
                        io::Error::last_os_error().raw_os_error(),
                        Some(libc::EAGAIN)
                    );
                    break;
                }
            }
        }
        // SAFETY: as above.
        assert_eq!(unsafe { libc::fcntl(fd, libc::F_SETFL, flags) }, 0);
        (read, write)
    }

    fn new_session(command: &mut Command) -> &mut Command {
        // SAFETY: setsid() is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            })
        }
    }

    fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = probe() {
                return value;
            }
            assert!(Instant::now() < deadline, "{what} was not observed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// libproc refuses this pid with EPERM.
    pub fn libproc_denied(pid: i32) -> bool {
        let read = darwin_read_libproc(pid);
        read.size <= 0 && read.errno == DARWIN_EPERM
    }

    /// `/usr/bin/python3 -I -S scripts/kagiroi_process_identity.py`, the
    /// birth identity the Python native readers share (byte-identical to the
    /// custodian's while the custodian exists).
    pub fn custodian(args: &[&str]) -> (i32, serde_json::Value) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let output = Command::new("/usr/bin/python3")
            .args(["-I", "-S"])
            .arg(root.join("scripts/kagiroi_process_identity.py"))
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            serde_json::from_slice(&output.stdout).unwrap(),
        )
    }

    /// A new session: `/bin/sh` leader waiting for the OS setuid-root
    /// `/bin/ps` it started, which is blocked on a full pipe. The scenario
    /// requires the real setuid binary and fails instead of skipping.
    pub struct SetuidSession {
        pub leader: Child,
        pub ps: i32,
        _reader: OwnedFd,
    }

    impl SetuidSession {
        pub fn start() -> Self {
            let metadata = fs::metadata("/bin/ps").unwrap();
            assert_eq!(metadata.uid(), 0, "/bin/ps must be root-owned");
            assert_ne!(metadata.mode() & 0o4000, 0, "/bin/ps must be setuid");
            let (reader, writer) = full_pipe();
            let leader = new_session(
                Command::new("/bin/sh")
                    // Select the session leader even when there is no terminal.
                    .args(["-c", "/bin/ps -p \"$$\" -o pid=; exit 0"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::from(writer))
                    .stderr(Stdio::null()),
            )
            .spawn()
            .unwrap();
            let sid = leader.id() as i32;
            let ps = wait_until("a setuid ps that libproc refuses", || {
                all_pids()
                    .unwrap()
                    .into_iter()
                    .find(|pid| *pid != sid && session_of(*pid) == Some(sid))
                    .filter(|pid| libproc_denied(*pid))
            });
            Self {
                leader,
                ps,
                _reader: reader,
            }
        }

        pub fn session(&self) -> i32 {
            self.leader.id() as i32
        }
    }

    impl Drop for SetuidSession {
        fn drop(&mut self) {
            signal_group(self.session(), libc::SIGKILL);
            let _ = self.leader.wait();
        }
    }

    /// A new session whose `/bin/sh` leader waits for a Python member that
    /// calls setsid() on SIGUSR1.
    pub struct EscapingMember {
        pub leader: Child,
        pub member: i32,
        lines: BufReader<ChildStdout>,
    }

    const ESCAPER: &str = "import os, signal, sys, time\n\
signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGUSR1})\n\
print('ready', flush=True)\n\
signal.sigwait({signal.SIGUSR1})\n\
os.setsid()\n\
print('escaped', os.getsid(0), flush=True)\n\
time.sleep(60)\n";

    impl EscapingMember {
        pub fn start() -> Self {
            let mut leader = new_session(
                Command::new("/bin/sh")
                    .args([
                        "-c",
                        "/usr/bin/python3 -I -S -c \"$1\" & echo \"member $!\"; wait",
                        "sh",
                        ESCAPER,
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null()),
            )
            .spawn()
            .unwrap();
            let mut lines = BufReader::new(leader.stdout.take().unwrap());
            let (mut member, mut ready) = (None, false);
            while member.is_none() || !ready {
                let mut line = String::new();
                assert_ne!(lines.read_line(&mut line).unwrap(), 0, "escaper exited");
                match line.trim().split_once(' ') {
                    Some(("member", pid)) => member = pid.parse().ok(),
                    _ if line.trim() == "ready" => ready = true,
                    _ => panic!("unexpected escaper line {line:?}"),
                }
            }
            Self {
                leader,
                member: member.unwrap(),
                lines,
            }
        }

        pub fn session(&self) -> i32 {
            self.leader.id() as i32
        }

        /// Returns the member's new session id.
        pub fn escape(&mut self) -> i32 {
            // SAFETY: signaling has no memory-safety preconditions.
            assert_eq!(unsafe { libc::kill(self.member, libc::SIGUSR1) }, 0);
            let mut line = String::new();
            assert_ne!(self.lines.read_line(&mut line).unwrap(), 0);
            line.trim()
                .strip_prefix("escaped ")
                .and_then(|sid| sid.parse().ok())
                .unwrap()
        }
    }

    impl Drop for EscapingMember {
        fn drop(&mut self) {
            // SAFETY: signaling has no memory-safety preconditions.
            unsafe {
                libc::kill(self.member, libc::SIGKILL);
            }
            signal_group(self.session(), libc::SIGKILL);
            let _ = self.leader.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus() -> serde_json::Value {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        serde_json::from_slice(
            &fs::read(root.join("scripts/tests/fixtures/process-birth-identity-darwin-v1.json"))
                .unwrap(),
        )
        .unwrap()
    }

    fn corpus_snapshot(value: &serde_json::Value) -> DarwinSnapshot {
        let int = |value: &serde_json::Value, key: &str| value[key].as_i64().unwrap();
        let kinfo = &value["kinfo"];
        let libproc = &value["libproc"];
        DarwinSnapshot {
            sid_before: int(value, "sid_before"),
            kinfo: KinfoRead {
                rc: int(kinfo, "rc"),
                size: int(kinfo, "size"),
                pid: int(kinfo, "pid"),
                sec: int(kinfo, "sec"),
                usec: int(kinfo, "usec"),
                stat: int(kinfo, "stat"),
                ppid: int(kinfo, "ppid"),
                pgid: int(kinfo, "pgid"),
            },
            libproc: LibprocRead {
                size: int(libproc, "size"),
                errno: int(libproc, "errno"),
                pid: int(libproc, "pid"),
                sec: int(libproc, "sec"),
                usec: int(libproc, "usec"),
                status: int(libproc, "status"),
                ppid: int(libproc, "ppid"),
                pgid: int(libproc, "pgid"),
            },
            sid_after: int(value, "sid_after"),
            pgid: int(value, "pgid"),
        }
    }

    #[test]
    fn darwin_birth_corpus_is_shared_with_the_custodian() {
        let corpus = corpus();
        assert_eq!(
            corpus["schema"],
            "kagiroi.build_process_custodian.darwin_birth_corpus.v1"
        );
        let cases = corpus["cases"].as_array().unwrap();
        assert!(cases.len() >= 30);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let pid = case["pid"].as_i64().unwrap() as i32;
            let birth = darwin_birth(
                pid,
                &corpus_snapshot(&case["before"]),
                &corpus_snapshot(&case["after"]),
            );
            let expected = &case["expected"];
            match &birth {
                None => assert!(expected.is_null(), "{name}: {birth:?}"),
                Some((token, pgid, sid, ppid, terminal)) => {
                    assert_eq!(expected["start_token"], token.as_str(), "{name}");
                    assert_eq!(expected["process_group_id"], *pgid, "{name}");
                    assert_eq!(expected["session_id"], *sid, "{name}");
                    assert_eq!(expected["parent_pid"], *ppid, "{name}");
                    assert_eq!(expected["terminal_state"], *terminal, "{name}");
                }
            }
            for matching in case["matches"].as_array().unwrap() {
                let hex = matching["start_token"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("sha256:")
                    .unwrap();
                let mut classified = false;
                let status = status_of(observation_from(pid, birth.clone()), hex, || {
                    classified = true;
                    99
                });
                let expected_status = match matching["status"].as_str().unwrap() {
                    "matched" => IDENTITY_MATCHED,
                    "stale" => IDENTITY_STALE,
                    "unavailable" => 99,
                    other => panic!("{name}: unknown status {other}"),
                };
                assert_eq!(status, expected_status, "{name}");
                assert_eq!(classified, birth.is_none(), "{name}");
            }
        }
    }

    fn transient_corpus() -> serde_json::Value {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        serde_json::from_slice(
            &fs::read(
                root.join("scripts/tests/fixtures/process-observation-transient-darwin-v1.json"),
            )
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn darwin_transient_shape_corpus_is_shared_with_the_custodian() {
        let transient = transient_corpus();
        assert_eq!(
            transient["schema"],
            "kagiroi.build_process_custodian.darwin_transient_corpus.v1"
        );
        assert_eq!(transient["acceptance_eligible"], false);
        let check = |case: &serde_json::Value, expected: bool| {
            let name = case["name"].as_str().unwrap();
            let pid = case["pid"].as_i64().unwrap() as i32;
            let before = corpus_snapshot(&case["before"]);
            let after = corpus_snapshot(&case["after"]);
            assert_eq!(darwin_transient(pid, &before, &after), expected, "{name}");
            if expected {
                assert!(darwin_birth(pid, &before, &after).is_none(), "{name}");
            }
        };
        let base = corpus();
        let expected = transient["base_cases"].as_object().unwrap();
        let cases = base["cases"].as_array().unwrap();
        assert_eq!(expected.len(), cases.len());
        for case in cases {
            check(
                case,
                expected[case["name"].as_str().unwrap()].as_bool().unwrap(),
            );
        }
        let extra = transient["cases"].as_array().unwrap();
        assert!(extra.iter().any(|c| c["transient"] == true));
        assert!(extra.iter().any(|c| c["transient"] == false));
        for case in extra {
            check(case, case["transient"].as_bool().unwrap());
        }
    }

    #[test]
    fn linux_transient_shape_is_a_parent_change_of_one_birth() {
        let stat = |ppid: i32| LinuxStat {
            start_ticks: "4242".into(),
            process_group_id: 4200,
            session_id: 4100,
            parent_pid: ppid,
            state: "S".into(),
            boot_id: "boot".into(),
        };
        assert!(linux_transient(&stat(4200), &stat(1)));
        assert!(!linux_transient(&stat(4200), &stat(4200)));
        for mutate in [
            (|s: &mut LinuxStat| s.start_ticks = "4243".into()) as fn(&mut LinuxStat),
            |s| s.session_id = 4101,
            |s| s.process_group_id = 4201,
            |s| s.boot_id = "other".into(),
        ] {
            let mut after = stat(1);
            mutate(&mut after);
            assert!(!linux_transient(&stat(4200), &after), "{after:?}");
        }
    }

    #[cfg(target_os = "macos")]
    mod darwin_live {
        use super::super::test_support::*;
        use super::super::*;

        fn assert_custodian_agrees(pid: i32) -> Observation {
            let rust = observe(pid).expect("rust observation");
            let (code, python) = custodian(&["process-identity", "--pid", &pid.to_string()]);
            assert_eq!(code, 0, "{python}");
            assert_eq!(python["start_token"], rust.start_token.as_str());
            assert_eq!(python["process_group_id"], rust.process_group_id);
            assert_eq!(python["session_id"], rust.session_id);
            assert_eq!(python["parent_pid"], rust.parent_pid);
            let hex = rust.start_token.strip_prefix("sha256:").unwrap();
            let (code, python) = custodian(&[
                "process-matches",
                "--pid",
                &pid.to_string(),
                "--start-token",
                &rust.start_token,
            ]);
            assert_eq!(code, 0, "{python}");
            assert_eq!(identity_status(pid, hex), IDENTITY_MATCHED);
            rust
        }

        fn forged(pid: i32, sec: i64, usec: i64) -> String {
            hex::encode(Sha256::digest(format!("{pid}\0{sec}\0{usec}").as_bytes()))
        }

        /// A parent that holds one `/bin/sleep 30` child until killed.
        fn parent_with_child() -> (std::process::Child, i32) {
            use std::io::BufRead;
            let mut parent = Command::new("/bin/sh")
                .args(["-c", "/bin/sleep 30 & echo $!; read line"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut line = String::new();
            std::io::BufReader::new(parent.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            (parent, line.trim().parse().unwrap())
        }

        /// The flake of the custodian cleanup, deterministically: the parent
        /// dies between the two reads of one observation of its child.
        #[test]
        fn a_reparent_inside_one_observation_is_the_typed_transient_shape() {
            let (mut parent, child) = parent_with_child();
            let parent_pid = parent.id() as i32;
            let mut reads = 0;
            let observed = observe_detail_with(child, |pid| {
                reads += 1;
                let read = darwin_read(pid);
                if reads == 1 {
                    assert_eq!(read.kinfo.ppid, i64::from(parent_pid));
                    // SAFETY: the test's own child.
                    assert_eq!(unsafe { libc::kill(parent_pid, libc::SIGKILL) }, 0);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while darwin_read_kinfo(pid).ppid == i64::from(parent_pid) {
                        assert!(std::time::Instant::now() < deadline, "no reparent");
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                read
            });
            let unavailable = observed.unwrap_err();
            assert!(unavailable.transient_shape);
            let error = indeterminate(child, unavailable, "session_member_identity_unavailable");
            assert_eq!(error.to_string(), "session_member_identity_unavailable");
            assert_eq!(transient_pid(&error), Some(child));
            // The next observation is consistent again.
            assert_eq!(observe(child).unwrap().parent_pid, 1);
            let _ = parent.wait();
            // SAFETY: the test's own (reparented) grandchild.
            unsafe {
                libc::kill(child, libc::SIGKILL);
            }
            // A dead pid is never transient, whatever the shape said.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            // SAFETY: signal 0 performs only the existence check.
            while unsafe { libc::kill(child, 0) } == 0 {
                assert!(std::time::Instant::now() < deadline, "child survived");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let dead = indeterminate(child, unavailable, "session_member_identity_unavailable");
            assert_eq!(transient_pid(&dead), None);
        }

        /// EPERM from kill(pid, 0) is not the transient shape: a process
        /// this user may not signal (launchd) is never observed again on a
        /// shape alone.
        #[test]
        fn a_process_kill_refuses_is_not_transient() {
            let shape = Unavailable {
                transient_shape: true,
            };
            // SAFETY: signal 0 performs only the permission check.
            assert_eq!(unsafe { libc::kill(1, 0) }, -1);
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));
            let error = indeterminate(1, shape, "signal_process_identity_unavailable");
            assert_eq!(error.to_string(), "signal_process_identity_unavailable");
            assert_eq!(transient_pid(&error), None);
        }

        /// A session change inside one observation is an escape, never the
        /// transient shape.
        #[test]
        fn a_session_change_inside_one_observation_is_not_transient() {
            let mut escaper = EscapingMember::start();
            let member = escaper.member;
            let mut reads = 0;
            let mut escaped = None;
            let observed = observe_detail_with(member, |pid| {
                reads += 1;
                let read = darwin_read(pid);
                if reads == 1 {
                    escaped = Some(escaper.escape());
                }
                read
            });
            assert_eq!(escaped, Some(member));
            assert_eq!(
                observed.unwrap_err(),
                Unavailable {
                    transient_shape: false
                }
            );
        }

        #[test]
        fn kinfo_is_the_birth_source_and_libproc_corroborates_it() {
            let pid = std::process::id() as i32;
            let read = darwin_read(pid);
            assert_eq!(read.kinfo.rc, 0);
            assert_eq!(read.kinfo.size, DARWIN_KINFO_PROC_SIZE);
            assert_eq!(read.libproc.size, DARWIN_PROC_BSDINFO_SIZE);
            assert_eq!(
                (
                    read.kinfo.sec,
                    read.kinfo.usec,
                    read.kinfo.pgid,
                    read.kinfo.ppid
                ),
                (
                    read.libproc.sec,
                    read.libproc.usec,
                    read.libproc.pgid,
                    read.libproc.ppid
                )
            );
            let own = assert_custodian_agrees(pid);
            assert_eq!(
                own.start_token,
                format!("sha256:{}", forged(pid, read.kinfo.sec, read.kinfo.usec))
            );
        }

        #[test]
        fn a_different_birth_at_the_same_pid_is_stale_never_matched() {
            let pid = std::process::id() as i32;
            let read = darwin_read(pid);
            let (sec, usec) = (read.kinfo.sec, read.kinfo.usec);
            assert_eq!(
                identity_status(pid, &forged(pid, sec, usec)),
                IDENTITY_MATCHED
            );
            for (other_sec, other_usec) in [(sec, (usec + 1) % 1_000_000), (sec + 1, usec)] {
                let token = forged(pid, other_sec, other_usec);
                assert_eq!(identity_status(pid, &token), IDENTITY_STALE);
                let (code, python) = custodian(&[
                    "process-matches",
                    "--pid",
                    &pid.to_string(),
                    "--start-token",
                    &format!("sha256:{token}"),
                ]);
                assert_eq!(code, IDENTITY_STALE, "{python}");
                assert_eq!(python["blocking_reason"], "process_identity_reused");
            }
        }

        #[test]
        fn an_exited_unreaped_child_is_never_a_live_identity() {
            let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
            let pid = child.id() as i32;
            let token = pid_identity(pid).expect("live child identity");
            // SAFETY: signaling our own unreaped child.
            assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
            let zombie = darwin_read(pid);
            let zombie = if zombie.kinfo.stat == DARWIN_SZOMB {
                zombie
            } else {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                loop {
                    let read = darwin_read(pid);
                    if read.kinfo.stat == DARWIN_SZOMB {
                        break read;
                    }
                    assert!(std::time::Instant::now() < deadline, "no zombie record");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            };
            assert_eq!(zombie.kinfo.size, DARWIN_KINFO_PROC_SIZE);
            assert!(observe(pid).is_none_or(|observation| observation.terminal_state));
            assert!(pid_identity(pid).is_none());
            assert_eq!(identity_status(pid, &token), IDENTITY_STALE);
            let (code, python) = custodian(&[
                "process-matches",
                "--pid",
                &pid.to_string(),
                "--start-token",
                &format!("sha256:{token}"),
            ]);
            assert_eq!(code, IDENTITY_STALE, "{python}");
            child.wait().unwrap();
            assert_eq!(identity_status(pid, &token), IDENTITY_STALE);
        }

        #[test]
        fn a_live_setuid_member_is_a_member_not_an_unknown() {
            let session = SetuidSession::start();
            let sid = session.session();
            let ps = assert_custodian_agrees(session.ps);
            assert_eq!(ps.session_id, sid);
            assert!(!ps.terminal_state);
            let leader = assert_custodian_agrees(sid);
            let members = session_members(sid, &[]).expect("readable members");
            let mut expected = vec![leader, ps.clone()];
            expected.sort_by_key(|member| member.pid);
            assert_eq!(members, expected);
            assert!(signal_observed(&ps, 0).unwrap());
            drop(session);
            let hex = ps.start_token.strip_prefix("sha256:").unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while identity_status(ps.pid, hex) != IDENTITY_STALE {
                assert!(
                    std::time::Instant::now() < deadline,
                    "setuid ps not retired"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        /// A member that exited but is not reaped (its live parent never
        /// waits) keeps its pid allocated, so no other process can reuse it,
        /// and is not a live member of the session: the enumeration keeps
        /// the live leader and drops the zombie, exactly as it drops the
        /// pinned zombie leader of a supervised session. Once its parent is
        /// gone it is reaped and the session is observed empty.
        #[test]
        fn an_unreaped_member_keeps_its_pid_but_is_not_a_live_member() {
            use std::io::BufRead;
            use std::os::unix::process::CommandExt;
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", "/bin/sleep 1 & echo $!; exec /bin/sleep 60"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            // SAFETY: setsid() is async-signal-safe and touches no Rust state.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let mut leader = command.spawn().unwrap();
            let sid = leader.id() as i32;
            let mut line = String::new();
            std::io::BufReader::new(leader.stdout.take().unwrap())
                .read_line(&mut line)
                .unwrap();
            let zombie: i32 = line.trim().parse().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while darwin_read(zombie).kinfo.stat != DARWIN_SZOMB {
                assert!(std::time::Instant::now() < deadline, "no zombie member");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(observe(zombie).is_none_or(|o| o.terminal_state));
            // SAFETY: signal 0 only checks that the pid is still allocated.
            assert_eq!(unsafe { libc::kill(zombie, 0) }, 0, "zombie pid released");
            let members = session_members(sid, &[]).expect("readable members");
            assert_eq!(
                members.iter().map(|m| m.pid).collect::<Vec<_>>(),
                [sid],
                "only the live leader is a member"
            );
            assert!(!members[0].terminal_state);
            // SAFETY: the test's own child.
            assert_eq!(unsafe { libc::kill(sid, libc::SIGKILL) }, 0);
            leader.wait().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let zombie_record = |pid: i32| {
                let read = darwin_read(pid).kinfo;
                read.rc == 0 && read.size == DARWIN_KINFO_PROC_SIZE && read.stat == DARWIN_SZOMB
            };
            while !session_members(sid, &[]).unwrap().is_empty() || zombie_record(zombie) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "orphaned zombie {zombie} of session {sid} was not reaped"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        #[test]
        fn a_member_that_leaves_the_session_is_never_signaled_as_a_member() {
            let mut escaper = EscapingMember::start();
            let sid = escaper.session();
            let before = assert_custodian_agrees(escaper.member);
            assert_eq!(before.session_id, sid);
            assert!(
                session_members(sid, &[])
                    .unwrap()
                    .iter()
                    .any(|member| member.pid == escaper.member)
            );
            assert_eq!(escaper.escape(), escaper.member);
            let after = assert_custodian_agrees(escaper.member);
            assert_eq!(after.start_token, before.start_token);
            assert_eq!(after.session_id, escaper.member);
            assert!(
                !session_members(sid, &[])
                    .unwrap()
                    .iter()
                    .any(|member| member.pid == escaper.member)
            );
            assert_eq!(
                signal_observed(&before, libc::SIGTERM)
                    .unwrap_err()
                    .to_string(),
                "signal_process_identity_changed"
            );
            assert!(observe(escaper.member).is_some_and(|now| now == after));
        }

        #[test]
        fn a_process_libproc_cannot_read_is_observed_and_never_guessed_dead() {
            assert!(libproc_denied(1), "launchd must be unreadable by libproc");
            let launchd = assert_custodian_agrees(1);
            let hex = launchd
                .start_token
                .strip_prefix("sha256:")
                .unwrap()
                .to_string();
            let sysctl_fails = |pid| {
                let mut read = darwin_read(pid);
                read.kinfo.rc = -1;
                read
            };
            assert!(observe_with(1, sysctl_fails).is_none());
            assert_eq!(
                status_of(
                    observe_with(1, sysctl_fails),
                    &hex,
                    || classify_unavailable(1)
                ),
                IDENTITY_INDETERMINATE
            );
            let own = std::process::id() as i32;
            let own_hex = pid_identity(own).unwrap();
            let disagreeing = |pid| {
                let mut read = darwin_read(pid);
                read.libproc.usec = (read.libproc.usec + 1) % 1_000_000;
                read
            };
            assert!(observe_with(own, disagreeing).is_none());
            assert_eq!(
                status_of(observe_with(own, disagreeing), &own_hex, || {
                    classify_unavailable(own)
                }),
                IDENTITY_INDETERMINATE
            );
        }
    }

    #[test]
    fn own_identity_is_observable_and_matches() {
        let pid = std::process::id() as i32;
        let token = pid_identity(pid).expect("own identity");
        assert_eq!(token.len(), 64);
        assert_eq!(identity_status(pid, &token), IDENTITY_MATCHED);
        let other = "0".repeat(64);
        assert_eq!(identity_status(pid, &other), IDENTITY_STALE);
        assert_eq!(identity_status(pid, "not-hex"), IDENTITY_INDETERMINATE);
    }

    #[test]
    fn a_reaped_child_is_stale() {
        let mut child = Command::new("/bin/sleep").arg("0").spawn().unwrap();
        let pid = child.id() as i32;
        let token = pid_identity(pid);
        child.wait().unwrap();
        if let Some(token) = token {
            assert_eq!(identity_status(pid, &token), IDENTITY_STALE);
        }
    }

    #[test]
    fn utc_formatting_matches_known_instants() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(1_792_882_052), "2026-10-24T22:47:32Z");
        assert_eq!(utc_compact(1_792_882_052), "20261024T224732Z");
        assert_eq!(utc_iso(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn own_cwd_and_session_are_observable() {
        let pid = std::process::id() as i32;
        let cwd = process_cwd(pid).expect("cwd");
        assert_eq!(
            fs::canonicalize(cwd).unwrap(),
            fs::canonicalize(std::env::current_dir().unwrap()).unwrap()
        );
        assert!(session_of(pid).is_some());
        assert!(all_pids().unwrap().contains(&pid));
    }

    #[test]
    fn incomplete_session_observation_never_becomes_an_empty_session() {
        assert!(
            session_members_with(
                20,
                &[],
                || Err(io::Error::other("enumeration")),
                |_| unreachable!(),
                |_| unreachable!()
            )
            .is_err()
        );
        assert!(
            session_members_with(
                20,
                &[],
                || Ok(vec![21]),
                |_| Err(io::Error::other("session")),
                |_| unreachable!()
            )
            .is_err()
        );
        assert!(
            session_members_with(
                20,
                &[],
                || Ok(vec![21]),
                |_| Ok(Some(20)),
                |_| Err(io::Error::other("birth"))
            )
            .is_err()
        );
        assert!(
            session_members_with(20, &[], || Ok(vec![21]), |_| Ok(None), |_| unreachable!())
                .unwrap()
                .is_empty()
        );
        assert!(
            session_members_with(20, &[], || Ok(vec![21]), |_| Ok(Some(20)), |_| Ok(None))
                .unwrap()
                .is_empty()
        );
    }

    fn birth(pid: i32, token: char, terminal_state: bool) -> Observation {
        Observation {
            pid,
            start_token: format!("sha256:{}", token.to_string().repeat(64)),
            process_group_id: pid,
            session_id: pid,
            parent_pid: 1,
            terminal_state,
        }
    }

    /// The exact process-state matrix of the retired custodian
    /// (`exact_process_state` + `signal_exact`), for the one native signaling
    /// edge: only a fresh observation of the same live birth in the same
    /// session and group is signaled. A zombie, a dead pid, a reused pid, a
    /// member that moved, and every unavailable observation (plain,
    /// transient-shaped or unclassified) never reach `kill`.
    #[test]
    fn only_an_exact_live_birth_is_ever_signaled() {
        use std::cell::{Cell, RefCell};
        let expected = birth(424_242, '1', false);
        let plain = Unavailable {
            transient_shape: false,
        };
        let transient = Unavailable {
            transient_shape: true,
        };
        let changed = "signal_process_identity_changed";
        let unavailable = "signal_process_identity_unavailable";
        let cases: Vec<(
            &str,
            Result<Observation, Unavailable>,
            i32,
            Result<bool, &str>,
        )> = vec![
            ("live", Ok(expected.clone()), IDENTITY_MATCHED, Ok(true)),
            (
                "zombie",
                Ok(birth(424_242, '1', true)),
                IDENTITY_MATCHED,
                Ok(false),
            ),
            (
                "reused",
                Ok(birth(424_242, '2', false)),
                IDENTITY_MATCHED,
                Err(changed),
            ),
            (
                "reused zombie",
                Ok(birth(424_242, '2', true)),
                IDENTITY_MATCHED,
                Err(changed),
            ),
            (
                "moved session",
                Ok(Observation {
                    session_id: 7,
                    ..expected.clone()
                }),
                IDENTITY_MATCHED,
                Err(changed),
            ),
            (
                "moved group",
                Ok(Observation {
                    process_group_id: 7,
                    ..expected.clone()
                }),
                IDENTITY_MATCHED,
                Err(changed),
            ),
            ("dead", Err(plain), IDENTITY_STALE, Ok(false)),
            (
                "indeterminate",
                Err(plain),
                IDENTITY_INDETERMINATE,
                Err(unavailable),
            ),
            (
                "transient indeterminate",
                Err(transient),
                IDENTITY_INDETERMINATE,
                Err(unavailable),
            ),
            // A classifier that answers anything but stale for a missing
            // observation is never read as dead.
            (
                "unclassified",
                Err(plain),
                IDENTITY_MATCHED,
                Err(unavailable),
            ),
        ];
        for (name, observation, class, want) in cases {
            let missing = observation.is_err();
            let kills = RefCell::new(Vec::new());
            let classified = Cell::new(false);
            let result = signal_observed_with(
                &expected,
                libc::SIGKILL,
                |pid| {
                    assert_eq!(pid, expected.pid, "{name}");
                    observation
                },
                |pid| {
                    assert_eq!(pid, expected.pid, "{name}");
                    classified.set(true);
                    class
                },
                |pid, signal| {
                    kills.borrow_mut().push((pid, signal));
                    Ok(())
                },
            );
            assert_eq!(classified.get(), missing, "{name}: classification");
            match want {
                Ok(signaled) => {
                    assert_eq!(result.unwrap(), signaled, "{name}");
                    let expected_kills = if signaled {
                        vec![(expected.pid, libc::SIGKILL)]
                    } else {
                        Vec::new()
                    };
                    assert_eq!(*kills.borrow(), expected_kills, "{name}");
                }
                Err(reason) => {
                    assert_eq!(result.unwrap_err().to_string(), reason, "{name}");
                    assert!(kills.borrow().is_empty(), "{name} was signaled");
                }
            }
        }
        // A kill that races the exit is "not signaled"; any other refusal
        // stays an error instead of becoming cleanup success.
        for (errno, want) in [(libc::ESRCH, Ok(false)), (libc::EPERM, Err(libc::EPERM))] {
            let result = signal_observed_with(
                &expected,
                libc::SIGKILL,
                |_| Ok(expected.clone()),
                |_| unreachable!("an observation was made"),
                |_, _| Err(io::Error::from_raw_os_error(errno)),
            );
            assert_eq!(result.map_err(|error| error.raw_os_error().unwrap()), want);
        }
    }

    /// A zombie member is not a live member: its observation is terminal and
    /// the session enumeration drops it (the pinned, unreaped leader of the
    /// supervised session is exactly such a member). A terminal record that
    /// names another session is still a changed identity, never "gone".
    #[test]
    fn a_terminal_member_is_not_counted_and_a_moved_one_is_an_error() {
        let session = 20;
        let observation = |pid: i32| -> io::Result<Option<Observation>> {
            Ok(match pid {
                21 => Some(Observation {
                    session_id: session,
                    ..birth(21, 'a', false)
                }),
                22 => Some(Observation {
                    session_id: session,
                    ..birth(22, 'b', true)
                }),
                _ => None,
            })
        };
        let members = session_members_with(
            session,
            &[],
            || Ok(vec![23, 22, 21]),
            |_| Ok(Some(session)),
            observation,
        )
        .unwrap();
        assert_eq!(members.iter().map(|m| m.pid).collect::<Vec<_>>(), [21]);
        let moved = session_members_with(
            session,
            &[],
            || Ok(vec![22]),
            |_| Ok(Some(session)),
            |pid| Ok(Some(birth(pid, 'b', true))),
        );
        assert_eq!(
            moved.unwrap_err().to_string(),
            "session_member_identity_changed"
        );
    }

    #[test]
    fn signaling_rejects_a_different_birth_without_signaling_the_process() {
        let mut own = observe(std::process::id() as i32).unwrap();
        own.start_token = format!("sha256:{}", "0".repeat(64));
        assert!(signal_observed(&own, 0).is_err());
        assert!(signal_observed(&observe(std::process::id() as i32).unwrap(), 0).unwrap());
    }
}
