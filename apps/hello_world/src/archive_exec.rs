//! Exercise the boot filesystem, a dynamic exec, the archive custody denial
//! and the record of refused calls from one ordinary Linux process.
use super::self_host_child::{close, observe, syscall};

const AT_FDCWD: usize = (-100isize) as usize;
const NR_UNLINKAT: usize = 35;
const NR_OPENAT: usize = 56;
const NR_PREAD64: usize = 67;
const NOT_RUN: i32 = i32::MAX;
const BASE_BYTES: usize = 88 + 4 * namespace::WORD_COUNT;
/// Room for more rows than `refusals` causes: another one shows.
const ROWS_BYTES: usize = 5 * 64;

#[path = "archive_exec_namespace.rs"]
mod namespace;

/// Two calls of one program that must be refused, a read to an address it
/// cannot write and the exec of a file that is no program, and the rows its
/// libOS wrote about them (`linux_libos::refusal`).
fn refusals(rows: &mut [u8]) -> usize {
    let python = c"/usr/bin/python3.11";
    let script = cr#"
import ctypes, os
name = "/tmp/kg-refused"
fd = os.open(name, os.O_RDWR | os.O_CREAT, 0o700)
os.write(fd, b"x")
ctypes.CDLL(None).pread(fd, 8, 1, 0)
os.close(fd)
try:
    os.execv(name, ["x"])
except OSError:
    os.unlink(name)
"#;
    let argv = [
        python.as_ptr(),
        c"-ISc".as_ptr(),
        script.as_ptr(),
        core::ptr::null(),
    ];
    let env = [
        c"KAGIROI_REFUSALS=/tmp/kg-refusals".as_ptr(),
        core::ptr::null(),
    ];
    observe(python, &argv, &env, &mut [NOT_RUN; 7], &mut [0; 32]);
    let name = c"/tmp/kg-refusals".as_ptr() as usize;
    let fd = unsafe { syscall(NR_OPENAT, AT_FDCWD, name, 0, 0) };
    if fd < 0 {
        return 0;
    }
    let read = unsafe {
        syscall(
            NR_PREAD64,
            fd as usize,
            rows.as_mut_ptr() as usize,
            rows.len(),
            0,
        )
    };
    close(fd as usize);
    unsafe { syscall(NR_UNLINKAT, AT_FDCWD, name, 0, 0) };
    read.max(0) as usize
}

pub(super) fn run() -> i32 {
    let pid = linux_compat::sys_getpid().unwrap_or(0) as u32;
    let refused = linux_compat::workspace_client::boot_archive_catalog_size() as i32;
    let loader = c"/lib/ld-linux-aarch64.so.1";
    let fd = unsafe { syscall(NR_OPENAT, AT_FDCWD, loader.as_ptr() as usize, 0, 0) };
    let mut magic = [0; 4];
    let (read, closed) = if fd < 0 {
        (fd as i32, NOT_RUN)
    } else {
        let fd = fd as usize;
        let read = unsafe { syscall(NR_PREAD64, fd, magic.as_mut_ptr() as usize, magic.len(), 0) };
        (read as i32, close(fd) as i32)
    };

    let bash = c"/bin/bash";
    let argv = [
        bash.as_ptr(),
        c"--noprofile".as_ptr(),
        c"--norc".as_ptr(),
        c"-c".as_ptr(),
        c"printf KG-ARCHIVE-EXEC; exit 23".as_ptr(),
        core::ptr::null(),
    ];
    let mut steps = [NOT_RUN; 7];
    let mut child_output = [0; 32];
    observe(
        bash,
        &argv,
        &[core::ptr::null()],
        &mut steps,
        &mut child_output,
    );

    let mut frame = [0; BASE_BYTES + ROWS_BYTES];
    // Before this process gives up its identity and installs a filter.
    let rows = refusals(&mut frame[BASE_BYTES..]);
    let namespace = namespace::observe();
    frame[..8].copy_from_slice(b"KGEXE03\0");
    for (slot, word) in frame[8..56].chunks_exact_mut(4).zip(
        [
            pid,
            refused as u32,
            read as u32,
            closed as u32,
            u32::from_le_bytes(magic),
        ]
        .into_iter()
        .chain(steps.map(|step| step as u32)),
    ) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    frame[56..88].copy_from_slice(&child_output);
    for (field, word) in frame[88..].chunks_exact_mut(4).zip(namespace) {
        field.copy_from_slice(&word.to_le_bytes());
    }
    super::write_stdout(&frame[..BASE_BYTES + rows])
}
