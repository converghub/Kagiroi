#!/usr/bin/env python3
"""Read-only native process birth identity, shared by the native owner readers.

This module holds only the observation and its judgement: the Linux
`/proc/<pid>/stat` + boot id reads, the Darwin `KERN_PROC_PID` kinfo_proc read
cross-checked with libproc `PROC_PIDTBSDINFO`, the start token
`sha256(pid NUL birth...)`, and the `ProcessIdentityV1` / `ProcessMatchV1`
responses.  It signals nothing, owns no session and writes nothing.

The functions were extracted byte-for-byte from the bash custody helper,
which was removed at the standard-entry switch.  The response schema and
contract names keep their original `build_process_custodian` spelling so that
every response stays identical to the recorded ones.
The Mac VZ native binding verifier loads this module instead of the custodian.

The output is diagnostic only: acceptance_eligible=false, release_proof=false.
"""

from __future__ import annotations

import argparse
import ctypes
import errno
import hashlib
import json
import os
import select
import sys
from pathlib import Path
from typing import Any, Dict, Optional, Sequence, Tuple


CONTRACT = "BuildProcessCustodianV1"
PROCESS_IDENTITY_SCHEMA = "kagiroi.build_process_custodian.process_identity.v1"
PROCESS_MATCH_SCHEMA = "kagiroi.build_process_custodian.process_match.v1"
PROOF_FIELDS = {"acceptance_eligible": False, "release_proof": False}


def canonical_json(value: Any) -> bytes:
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def sha256_bytes(payload: bytes) -> str:
    return "sha256:" + hashlib.sha256(payload).hexdigest()


def linux_transient_disagreement(
    before: Tuple[str, int, int, int, str],
    after: Tuple[str, int, int, int, str],
    boot_id_before: str,
    boot_id_after: str,
) -> bool:
    """One boot and one birth in one session and group; only ppid differs."""
    return (
        bool(boot_id_before)
        and boot_id_before == boot_id_after
        and before[0] == after[0]
        and before[1] == after[1]
        and before[2] == after[2]
        and before[3] != after[3]
    )


def linux_process_start_detail(
    pid: int,
) -> Tuple[Optional[Tuple[str, int, int, int, bool]], bool]:
    def snapshot() -> Tuple[str, int, int, int, str]:
        raw = Path("/proc").joinpath(str(pid), "stat").read_text(encoding="utf-8")
        close = raw.rfind(")")
        fields = raw[close + 2 :].split()
        return fields[19], int(fields[2]), int(fields[3]), int(fields[1]), fields[0]

    try:
        before = snapshot()
        try:
            boot_id_before = Path(
                "/proc/sys/kernel/random/boot_id"
            ).read_text(encoding="ascii").strip()
        except OSError:
            return None, False
        after = snapshot()
        try:
            boot_id_after = Path(
                "/proc/sys/kernel/random/boot_id"
            ).read_text(encoding="ascii").strip()
        except OSError:
            return None, False
        if before[:4] != after[:4] or not boot_id_before or boot_id_before != boot_id_after:
            return None, linux_transient_disagreement(
                before, after, boot_id_before, boot_id_after
            )
        start_ticks, pgid, sid, parent_pid, process_state = before
        token = sha256_bytes(
            (str(pid) + "\0" + start_ticks + "\0" + boot_id_before).encode()
        )
        return (
            token,
            pgid,
            sid,
            parent_pid,
            process_state in {"Z", "X"} or after[4] in {"Z", "X"},
        ), False
    except (OSError, ValueError, IndexError):
        return None, False


class DarwinProcBsdInfo(ctypes.Structure):
    _fields_ = [
        ("pbi_flags", ctypes.c_uint32),
        ("pbi_status", ctypes.c_uint32),
        ("pbi_xstatus", ctypes.c_uint32),
        ("pbi_pid", ctypes.c_uint32),
        ("pbi_ppid", ctypes.c_uint32),
        ("pbi_uid", ctypes.c_uint32),
        ("pbi_gid", ctypes.c_uint32),
        ("pbi_ruid", ctypes.c_uint32),
        ("pbi_rgid", ctypes.c_uint32),
        ("pbi_svuid", ctypes.c_uint32),
        ("pbi_svgid", ctypes.c_uint32),
        ("pbi_rfu_1", ctypes.c_uint32),
        ("pbi_comm", ctypes.c_char * 16),
        ("pbi_name", ctypes.c_char * 32),
        ("pbi_nfiles", ctypes.c_uint32),
        ("pbi_pgid", ctypes.c_uint32),
        ("pbi_pjobc", ctypes.c_uint32),
        ("e_tdev", ctypes.c_uint32),
        ("e_tpgid", ctypes.c_uint32),
        ("pbi_nice", ctypes.c_int32),
        ("pbi_start_tvsec", ctypes.c_uint64),
        ("pbi_start_tvusec", ctypes.c_uint64),
    ]


# 64-bit Darwin `struct kinfo_proc` from <sys/sysctl.h> / <sys/proc.h>.  Only
# the birth (`p_starttime`), `p_stat`, `p_pid`, `e_ppid` and `e_pgid` are read;
# every other member is declared solely so the layout is exact.  The pointer
# members are kernel addresses that are never dereferenced.
class DarwinTimeval(ctypes.Structure):
    _fields_ = [("tv_sec", ctypes.c_int64), ("tv_usec", ctypes.c_int32)]


class DarwinItimerval(ctypes.Structure):
    _fields_ = [("it_interval", DarwinTimeval), ("it_value", DarwinTimeval)]


class DarwinExternProc(ctypes.Structure):
    _fields_ = [
        # `p_un` is a union of two queue pointers and `__p_starttime`; both
        # arms are 16 bytes, and a KERN_PROC export fills the start time.
        ("p_starttime", DarwinTimeval),
        ("p_vmspace", ctypes.c_void_p),
        ("p_sigacts", ctypes.c_void_p),
        ("p_flag", ctypes.c_int32),
        ("p_stat", ctypes.c_int8),
        ("p_pid", ctypes.c_int32),
        ("p_oppid", ctypes.c_int32),
        ("p_dupfd", ctypes.c_int32),
        ("user_stack", ctypes.c_void_p),
        ("exit_thread", ctypes.c_void_p),
        ("p_debugger", ctypes.c_int32),
        ("sigwait", ctypes.c_int32),
        ("p_estcpu", ctypes.c_uint32),
        ("p_cpticks", ctypes.c_int32),
        ("p_pctcpu", ctypes.c_uint32),
        ("p_wchan", ctypes.c_void_p),
        ("p_wmesg", ctypes.c_void_p),
        ("p_swtime", ctypes.c_uint32),
        ("p_slptime", ctypes.c_uint32),
        ("p_realtimer", DarwinItimerval),
        ("p_rtime", DarwinTimeval),
        ("p_uticks", ctypes.c_uint64),
        ("p_sticks", ctypes.c_uint64),
        ("p_iticks", ctypes.c_uint64),
        ("p_traceflag", ctypes.c_int32),
        ("p_tracep", ctypes.c_void_p),
        ("p_siglist", ctypes.c_int32),
        ("p_textvp", ctypes.c_void_p),
        ("p_holdcnt", ctypes.c_int32),
        ("p_sigmask", ctypes.c_uint32),
        ("p_sigignore", ctypes.c_uint32),
        ("p_sigcatch", ctypes.c_uint32),
        ("p_priority", ctypes.c_uint8),
        ("p_usrpri", ctypes.c_uint8),
        ("p_nice", ctypes.c_int8),
        ("p_comm", ctypes.c_char * 17),
        ("p_pgrp", ctypes.c_void_p),
        ("p_addr", ctypes.c_void_p),
        ("p_xstat", ctypes.c_uint16),
        ("p_acflag", ctypes.c_uint16),
        ("p_ru", ctypes.c_void_p),
    ]


class DarwinPcred(ctypes.Structure):
    _fields_ = [
        ("pc_lock", ctypes.c_char * 72),
        ("pc_ucred", ctypes.c_void_p),
        ("p_ruid", ctypes.c_uint32),
        ("p_svuid", ctypes.c_uint32),
        ("p_rgid", ctypes.c_uint32),
        ("p_svgid", ctypes.c_uint32),
        ("p_refcnt", ctypes.c_int32),
    ]


class DarwinUcred(ctypes.Structure):
    _fields_ = [
        ("cr_ref", ctypes.c_int32),
        ("cr_uid", ctypes.c_uint32),
        ("cr_ngroups", ctypes.c_int16),
        ("cr_groups", ctypes.c_uint32 * 16),
    ]


class DarwinVmspace(ctypes.Structure):
    _fields_ = [
        ("dummy", ctypes.c_int32),
        ("dummy2", ctypes.c_void_p),
        ("dummy3", ctypes.c_int32 * 5),
        ("dummy4", ctypes.c_void_p * 3),
    ]


class DarwinEproc(ctypes.Structure):
    _fields_ = [
        ("e_paddr", ctypes.c_void_p),
        ("e_sess", ctypes.c_void_p),
        ("e_pcred", DarwinPcred),
        ("e_ucred", DarwinUcred),
        ("e_vm", DarwinVmspace),
        ("e_ppid", ctypes.c_int32),
        ("e_pgid", ctypes.c_int32),
        ("e_jobc", ctypes.c_int16),
        ("e_tdev", ctypes.c_int32),
        ("e_tpgid", ctypes.c_int32),
        ("e_tsess", ctypes.c_void_p),
        ("e_wmesg", ctypes.c_char * 8),
        ("e_xsize", ctypes.c_int32),
        ("e_xrssize", ctypes.c_int16),
        ("e_xccount", ctypes.c_int16),
        ("e_xswrss", ctypes.c_int16),
        ("e_flag", ctypes.c_int32),
        ("e_login", ctypes.c_char * 12),
        ("e_spare", ctypes.c_int32 * 4),
    ]


class DarwinKinfoProc(ctypes.Structure):
    _fields_ = [("kp_proc", DarwinExternProc), ("kp_eproc", DarwinEproc)]


DARWIN_SZOMB = 5
DARWIN_KINFO_PROC_SIZE = 648
DARWIN_PROC_BSDINFO_SIZE = 136
DARWIN_PROC_PIDTBSDINFO = 3
DARWIN_CTL_KERN = 1
DARWIN_KERN_PROC = 14
DARWIN_KERN_PROC_PID = 1
DARWIN_KINFO_LAYOUT_EXACT = (
    ctypes.sizeof(DarwinKinfoProc) == DARWIN_KINFO_PROC_SIZE
    and ctypes.sizeof(DarwinProcBsdInfo) == DARWIN_PROC_BSDINFO_SIZE
    and DarwinKinfoProc.kp_eproc.offset == 296
    and DarwinExternProc.p_starttime.offset == 0
    and DarwinTimeval.tv_usec.offset == 8
    and DarwinExternProc.p_stat.offset == 36
    and DarwinExternProc.p_pid.offset == 40
    and DarwinEproc.e_ppid.offset == 264
    and DarwinEproc.e_pgid.offset == 268
)


def load_darwin_process_calls() -> Optional[Tuple[Any, Any]]:
    """Bind `sysctl` and `proc_pidinfo` once, when this module is loaded.

    Re-opening the libraries and re-declaring the prototypes on every read
    widened the interval between the birth reads of one observation.  The
    reads and their judgement are unchanged; an unavailable binding makes every
    read fail, which the judgement treats as an unavailable observation.
    """
    if sys.platform != "darwin":
        return None
    try:
        system = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
        libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
        sysctl = system.sysctl
        sysctl.argtypes = [
            ctypes.POINTER(ctypes.c_int),
            ctypes.c_uint,
            ctypes.c_void_p,
            ctypes.POINTER(ctypes.c_size_t),
            ctypes.c_void_p,
            ctypes.c_size_t,
        ]
        sysctl.restype = ctypes.c_int
        proc_pidinfo = libproc.proc_pidinfo
        proc_pidinfo.argtypes = [
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_uint64,
            ctypes.c_void_p,
            ctypes.c_int,
        ]
        proc_pidinfo.restype = ctypes.c_int
    except (OSError, AttributeError):
        return None
    # The library objects stay referenced for the life of the module.
    return (system, sysctl), (libproc, proc_pidinfo)


DARWIN_PROCESS_CALLS = load_darwin_process_calls()
DARWIN_KINFO_NAME = ctypes.c_int * 4


def darwin_read_kinfo(pid: int) -> Dict[str, int]:
    """Read the raw `KERN_PROC_PID` record; every judgement is made later.

    Unlike libproc, the kernel exports this record for processes with other
    or changed credentials (for example a running setuid-root `/bin/ps`).
    """
    failed = {"rc": -1, "size": 0, "pid": 0, "sec": 0, "usec": 0, "stat": 0, "ppid": 0, "pgid": 0}
    if not DARWIN_KINFO_LAYOUT_EXACT or DARWIN_PROCESS_CALLS is None:
        return failed
    try:
        name = DARWIN_KINFO_NAME(
            DARWIN_CTL_KERN, DARWIN_KERN_PROC, DARWIN_KERN_PROC_PID, pid
        )
        info = DarwinKinfoProc()
        size = ctypes.c_size_t(DARWIN_KINFO_PROC_SIZE)
        rc = DARWIN_PROCESS_CALLS[0][1](
            name, 4, ctypes.byref(info), ctypes.byref(size), None, 0
        )
    except (OSError, AttributeError, ctypes.ArgumentError, OverflowError):
        return failed
    return {
        "rc": int(rc),
        "size": int(size.value),
        "pid": int(info.kp_proc.p_pid),
        "sec": int(info.kp_proc.p_starttime.tv_sec),
        "usec": int(info.kp_proc.p_starttime.tv_usec),
        "stat": int(info.kp_proc.p_stat),
        "ppid": int(info.kp_eproc.e_ppid),
        "pgid": int(info.kp_eproc.e_pgid),
    }


def darwin_read_libproc(pid: int) -> Dict[str, int]:
    """Read the raw libproc `PROC_PIDTBSDINFO` record and its errno."""
    failed = {"size": -1, "errno": 0, "pid": 0, "sec": 0, "usec": 0, "status": 0, "ppid": 0, "pgid": 0}
    if DARWIN_PROCESS_CALLS is None:
        return failed
    try:
        info = DarwinProcBsdInfo()
        ctypes.set_errno(0)
        observed = DARWIN_PROCESS_CALLS[1][1](
            pid, DARWIN_PROC_PIDTBSDINFO, 0, ctypes.byref(info), DARWIN_PROC_BSDINFO_SIZE
        )
        error_number = ctypes.get_errno()
    except (OSError, AttributeError, ctypes.ArgumentError, OverflowError):
        return failed
    return {
        "size": int(observed),
        "errno": int(error_number) if observed <= 0 else 0,
        "pid": int(info.pbi_pid),
        "sec": int(info.pbi_start_tvsec),
        "usec": int(info.pbi_start_tvusec),
        "status": int(info.pbi_status),
        "ppid": int(info.pbi_ppid),
        "pgid": int(info.pbi_pgid),
    }


def darwin_read_snapshot(pid: int) -> Dict[str, Any]:
    def session_of(target: int) -> int:
        try:
            return os.getsid(target)
        except OSError:
            return -1

    def group_of(target: int) -> int:
        try:
            return os.getpgid(target)
        except OSError:
            return -1

    sid_before = session_of(pid)
    kinfo = darwin_read_kinfo(pid)
    libproc = darwin_read_libproc(pid)
    sid_after = session_of(pid)
    return {
        "sid_before": sid_before,
        "kinfo": kinfo,
        "libproc": libproc,
        "sid_after": sid_after,
        "pgid": group_of(pid),
    }


def darwin_snapshot_birth(
    pid: int, snapshot: Dict[str, Any]
) -> Optional[Tuple[int, int, int, int, int, bool]]:
    """Judge one raw snapshot; `None` is never evidence of death.

    kinfo_proc is the birth source.  When libproc can also read the process,
    every shared value must agree.  The only accepted libproc failure is
    EPERM (credentials it will not expose); kinfo still carries the same
    kernel `p_start`.  Any other libproc failure, a short read, or any
    disagreement is an unavailable observation.
    """
    kinfo = snapshot["kinfo"]
    libproc = snapshot["libproc"]
    sid_before = snapshot["sid_before"]
    sid_after = snapshot["sid_after"]
    pgid = snapshot["pgid"]
    if sid_before < 0 or sid_after < 0 or sid_before != sid_after or pgid < 0:
        return None
    if kinfo["rc"] != 0 or kinfo["size"] != DARWIN_KINFO_PROC_SIZE:
        return None
    if (
        kinfo["pid"] != pid
        or kinfo["pgid"] != pgid
        or kinfo["sec"] <= 0
        or not 0 <= kinfo["usec"] < 1_000_000
    ):
        return None
    terminal = kinfo["stat"] == DARWIN_SZOMB
    if libproc["size"] == DARWIN_PROC_BSDINFO_SIZE:
        if (
            libproc["pid"],
            libproc["sec"],
            libproc["usec"],
            libproc["pgid"],
            libproc["ppid"],
        ) != (pid, kinfo["sec"], kinfo["usec"], kinfo["pgid"], kinfo["ppid"]):
            return None
        terminal = terminal or libproc["status"] == DARWIN_SZOMB
    elif not (libproc["size"] <= 0 and libproc["errno"] == errno.EPERM):
        return None
    return (
        kinfo["sec"],
        kinfo["usec"],
        pgid,
        sid_after,
        kinfo["ppid"],
        terminal,
    )


def darwin_birth_from_snapshots(
    pid: int, before: Dict[str, Any], after: Dict[str, Any]
) -> Optional[Tuple[str, int, int, int, bool]]:
    first = darwin_snapshot_birth(pid, before)
    second = darwin_snapshot_birth(pid, after)
    if first is None or second is None or first[:5] != second[:5]:
        return None
    token = sha256_bytes(
        (str(pid) + "\0" + str(first[0]) + "\0" + str(first[1])).encode()
    )
    return (token, first[2], first[3], first[4], first[5] or second[5])


def darwin_transient_disagreement(
    pid: int, before: Dict[str, Any], after: Dict[str, Any]
) -> bool:
    """Whether an unavailable observation is a parent or state transition.

    Every read must succeed and agree on the pid, the birth, the session and
    the group; only ppid (between snapshots, or kinfo against libproc) and the
    process state may differ.  libproc may be unreadable only with EPERM, or
    with ESRCH while kinfo already reports a zombie.  The shape never makes
    the process observable and is never evidence of life or death.
    """

    def scope(snapshot: Dict[str, Any]) -> Optional[Tuple[int, int, int, int]]:
        kinfo = snapshot["kinfo"]
        libproc = snapshot["libproc"]
        if (
            snapshot["sid_before"] < 0
            or snapshot["sid_before"] != snapshot["sid_after"]
            or snapshot["pgid"] < 0
            or kinfo["rc"] != 0
            or kinfo["size"] != DARWIN_KINFO_PROC_SIZE
            or kinfo["pid"] != pid
            or kinfo["pgid"] != snapshot["pgid"]
            or kinfo["sec"] <= 0
            or not 0 <= kinfo["usec"] < 1_000_000
        ):
            return None
        if libproc["size"] == DARWIN_PROC_BSDINFO_SIZE:
            if (
                libproc["pid"],
                libproc["sec"],
                libproc["usec"],
                libproc["pgid"],
            ) != (pid, kinfo["sec"], kinfo["usec"], kinfo["pgid"]):
                return None
        elif libproc["size"] > 0 or not (
            libproc["errno"] == errno.EPERM
            or (libproc["errno"] == errno.ESRCH and kinfo["stat"] == DARWIN_SZOMB)
        ):
            return None
        return (kinfo["sec"], kinfo["usec"], snapshot["sid_after"], snapshot["pgid"])

    first = scope(before)
    return (
        first is not None
        and first == scope(after)
        and darwin_birth_from_snapshots(pid, before, after) is None
    )


def darwin_process_start_detail(
    pid: int,
) -> Tuple[Optional[Tuple[str, int, int, int, bool]], bool]:
    """Read a microsecond process birth identity from kinfo_proc.

    `ps` start time is intentionally not an authority fallback: its one-second
    precision cannot distinguish fast PID reuse.  The second value is the
    transient shape of an unavailable observation.
    """
    try:
        before = darwin_read_snapshot(pid)
        after = darwin_read_snapshot(pid)
        birth = darwin_birth_from_snapshots(pid, before, after)
        if birth is not None:
            return birth, False
        return None, darwin_transient_disagreement(pid, before, after)
    except (OSError, KeyError, TypeError, ValueError):
        return None, False


def process_observation(pid: int) -> Optional[Dict[str, Any]]:
    return process_observation_detail(pid)[0]


def process_observation_detail(pid: int) -> Tuple[Optional[Dict[str, Any]], bool]:
    """`process_observation` and the transient shape of an unavailable one."""
    if sys.platform.startswith("linux"):
        observation, shape = linux_process_start_detail(pid)
    elif sys.platform == "darwin":
        observation, shape = darwin_process_start_detail(pid)
    else:
        observation, shape = None, False
    if observation is None:
        return None, shape
    token, pgid, sid, parent_pid, terminal_state = observation
    return {
        "pid": pid,
        "start_token": token,
        "process_group_id": pgid,
        "session_id": sid,
        "parent_pid": parent_pid,
        "terminal_state": terminal_state,
    }, False


def classify_unavailable_process(pid: int) -> Tuple[str, int]:
    """Classify a missing native birth observation without inventing identity.

    Signal permission is not a birth-token authority.  A signal-0 probe is
    used only to prove that an unreadable PID no longer exists; every live,
    permission-denied, or otherwise ambiguous observation remains
    indeterminate and cannot authorize stale-owner recovery.
    """
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return "process_proven_dead", 75
    except (PermissionError, OSError):
        return "process_identity_indeterminate", 78
    if sys.platform == "darwin":
        queue = select.kqueue()
        try:
            event = select.kevent(
                pid,
                filter=select.KQ_FILTER_PROC,
                flags=select.KQ_EV_ADD | select.KQ_EV_ENABLE,
                fflags=select.KQ_NOTE_EXIT,
            )
            observed = queue.control([event], 1, 0)
            if any(
                item.ident == pid
                and item.fflags & select.KQ_NOTE_EXIT
                for item in observed
            ):
                return "process_terminal_state", 75
        except ProcessLookupError:
            pass
        except (OSError, ValueError):
            return "process_identity_indeterminate", 78
        finally:
            queue.close()
    return "process_identity_indeterminate", 78


def process_identity_response(pid: int) -> Tuple[Dict[str, Any], int]:
    observation = process_observation(pid) if pid > 0 else None
    if observation is not None and observation["terminal_state"] is False:
        return {
            "schema": PROCESS_IDENTITY_SCHEMA,
            "contract": CONTRACT + ".ProcessIdentityV1",
            "status": "observed",
            "blocking_reason": "not_applicable",
            **{
                key: value
                for key, value in observation.items()
                if key != "terminal_state"
            },
            "complete": True,
            **PROOF_FIELDS,
        }, 0
    if not (sys.platform.startswith("linux") or sys.platform == "darwin"):
        reason, exit_code = "unsupported_platform", 78
    elif pid <= 0:
        reason, exit_code = "invalid_pid", 78
    elif observation is not None and observation["terminal_state"] is True:
        reason, exit_code = "process_terminal_state", 75
    else:
        reason, exit_code = classify_unavailable_process(pid)
    return {
        "schema": PROCESS_IDENTITY_SCHEMA,
        "contract": CONTRACT + ".ProcessIdentityV1",
        "status": "unavailable",
        "blocking_reason": reason,
        "pid": pid,
        "start_token": "",
        "process_group_id": 0,
        "session_id": 0,
        "parent_pid": 0,
        "complete": True,
        **PROOF_FIELDS,
    }, exit_code


def process_match_response(pid: int, start_token: str) -> Tuple[Dict[str, Any], int]:
    token_valid = (
        len(start_token) == 71
        and start_token.startswith("sha256:")
        and all(character in "0123456789abcdef" for character in start_token[7:])
    )
    if not token_valid or pid <= 0:
        return {
            "schema": PROCESS_MATCH_SCHEMA,
            "contract": CONTRACT + ".ProcessMatchV1",
            "status": "rejected",
            "blocking_reason": (
                "invalid_pid" if pid <= 0 else "invalid_start_token"
            ),
            "pid": pid,
            "start_token": start_token,
            "observed_start_token": "",
            "matched": False,
            "complete": True,
            **PROOF_FIELDS,
        }, 78
    observation = process_observation(pid)
    if (
        observation is not None
        and observation["start_token"] == start_token
        and observation["terminal_state"] is False
    ):
        return {
            "schema": PROCESS_MATCH_SCHEMA,
            "contract": CONTRACT + ".ProcessMatchV1",
            "status": "matched",
            "blocking_reason": "not_applicable",
            "pid": pid,
            "start_token": start_token,
            "observed_start_token": observation["start_token"],
            "matched": True,
            "complete": True,
            **PROOF_FIELDS,
        }, 0
    if not (sys.platform.startswith("linux") or sys.platform == "darwin"):
        reason, exit_code = "unsupported_platform", 78
    elif observation is None:
        reason, exit_code = classify_unavailable_process(pid)
    elif (
        observation["start_token"] == start_token
        and observation["terminal_state"] is True
    ):
        reason, exit_code = "process_terminal_state", 75
    else:
        reason, exit_code = "process_identity_reused", 75
    return {
        "schema": PROCESS_MATCH_SCHEMA,
        "contract": CONTRACT + ".ProcessMatchV1",
        "status": "indeterminate" if exit_code == 78 else "stale",
        "blocking_reason": reason,
        "pid": pid,
        "start_token": start_token,
        "observed_start_token": (
            observation["start_token"] if observation is not None else ""
        ),
        "matched": False,
        "complete": True,
        **PROOF_FIELDS,
    }, exit_code


def emit_process_observation(value: Dict[str, Any]) -> None:
    sys.stdout.buffer.write(canonical_json(value))


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    subparsers = parser.add_subparsers(dest="command_name", required=True)
    identity = subparsers.add_parser("process-identity")
    identity.add_argument("--pid", required=True, type=int)
    matches = subparsers.add_parser("process-matches")
    matches.add_argument("--pid", required=True, type=int)
    matches.add_argument("--start-token", required=True)
    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = build_parser().parse_args(argv)
    if args.command_name == "process-identity":
        value, exit_code = process_identity_response(args.pid)
    else:
        value, exit_code = process_match_response(args.pid, args.start_token)
    emit_process_observation(value)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
