//! One cold-boot Linux/aarch64 namespace and child-process observation.
//! The fixed directory must be absent before the run.
use super::self_host_child::{NR_READ, NR_WRITE, close, syscall};
use core::ffi::CStr;

const AT_FDCWD: usize = (-100isize) as usize;
const NOT_RUN: i32 = i32::MAX;
const WORK: &CStr = c"/tmp/k237-m0b";
const SOURCE: &CStr = c"source";
const DEST: &CStr = c"renamed";
const CONTENT: &[u8; 8] = b"237-m0b!";
const CHILD_OUTPUT: &[u8] = b"/tmp/k237-m0b\n";

const NR_MKDIRAT: usize = 34;
const NR_RENAMEAT: usize = 38;
const NR_CHDIR: usize = 49;
const NR_OPENAT: usize = 56;

fn open(path: &CStr, flags: usize) -> isize {
    unsafe { syscall(NR_OPENAT, AT_FDCWD, path.as_ptr() as usize, flags, 0o600) }
}

fn file_probe(
    steps: &mut [i32; 11],
    readback: &mut [u8; 8],
    held: &mut [i32; 3],
    held_bytes: &mut [u8; 8],
) {
    let fd = open(SOURCE, 1 | 0o100 | 0o200); // O_WRONLY | O_CREAT | O_EXCL
    steps[2] = fd as i32;
    if fd < 0 {
        return;
    }
    steps[3] = unsafe {
        syscall(
            NR_WRITE,
            fd as usize,
            CONTENT.as_ptr() as usize,
            CONTENT.len(),
            0,
        )
    } as i32;
    steps[4] = close(fd as usize) as i32;
    if steps[3] != CONTENT.len() as i32 || steps[4] != 0 {
        return;
    }
    let reader = open(SOURCE, 0);
    held[0] = reader as i32;
    if reader < 0 {
        return;
    }
    steps[5] = unsafe {
        syscall(
            NR_RENAMEAT,
            AT_FDCWD,
            SOURCE.as_ptr() as usize,
            AT_FDCWD,
            DEST.as_ptr() as usize,
        )
    } as i32;
    if steps[5] == 0 {
        held[1] = unsafe {
            syscall(
                NR_READ,
                reader as usize,
                held_bytes.as_mut_ptr() as usize,
                held_bytes.len(),
                0,
            )
        } as i32;
    }
    held[2] = close(reader as usize) as i32;
    if steps[5] != 0 {
        return;
    }
    let old = open(SOURCE, 0);
    steps[6] = old as i32;
    if old >= 0 {
        close(old as usize);
    }
    let new = open(DEST, 0);
    steps[7] = new as i32;
    if new < 0 {
        return;
    }
    steps[8] = unsafe {
        syscall(
            NR_READ,
            new as usize,
            readback.as_mut_ptr() as usize,
            readback.len(),
            0,
        )
    } as i32;
    let mut extra = 0u8;
    steps[9] = unsafe { syscall(NR_READ, new as usize, (&raw mut extra) as usize, 1, 0) } as i32;
    steps[10] = close(new as usize) as i32;
}

#[path = "self_host_m0b/futex_workspace.rs"]
mod futex_workspace;

fn private_disk_probe() -> bool {
    let fd = open(c"volume", 2 | 0o100 | 0o200);
    if fd < 0 {
        return false;
    }
    let marker = b"K237/disk-workspace";
    let pos = (128 << 20) + 17;
    let mut recovered = [0xffu8; 20];
    let wrote = unsafe { syscall(68, fd as usize, marker.as_ptr() as usize, marker.len(), pos) };
    let sync = unsafe { syscall(82, fd as usize, 0, 0, 0) };
    let read = unsafe {
        syscall(
            67,
            fd as usize,
            recovered.as_mut_ptr() as usize,
            recovered.len(),
            pos - 1,
        )
    };
    close(fd as usize) == 0
        && wrote == marker.len() as isize
        && sync == 0
        && read == recovered.len() as isize
        && recovered[0] == 0
        && &recovered[1..] == marker
        && futex_workspace::run()
}

pub(super) fn run() -> i32 {
    if let Err(errno) = linux_compat::workspace_client::attach() {
        let mut error = *b"E237M0B1\0\0\0\0";
        error[8..].copy_from_slice(&(errno as i32).to_le_bytes());
        super::write_stdout(&error);
        return 2;
    }
    let mut fs = [NOT_RUN; 11];
    let mut child = [NOT_RUN; 7];
    let mut readback = [0; 8];
    let mut held = [NOT_RUN; 3];
    let mut held_bytes = [0; 8];
    let mut child_bytes = [0; 32];
    fs[0] = unsafe { syscall(NR_MKDIRAT, AT_FDCWD, WORK.as_ptr() as usize, 0o700, 0) } as i32;
    if fs[0] == 0 {
        fs[1] = unsafe { syscall(NR_CHDIR, WORK.as_ptr() as usize, 0, 0, 0) } as i32;
        if fs[1] == 0 {
            file_probe(&mut fs, &mut readback, &mut held, &mut held_bytes);
            if option_env!("STORAGEOS_FEATURES") == Some("self-host-workspace-mount")
                && !private_disk_probe()
            {
                super::write_stdout(b"E237DISK");
                return 2;
            }
            let bash = c"/bin/bash";
            let argv = [
                bash.as_ptr(),
                c"--noprofile".as_ptr(),
                c"--norc".as_ptr(),
                c"-c".as_ptr(),
                c"pwd -P && exit 23".as_ptr(),
                core::ptr::null(),
            ];
            super::self_host_child::observe(
                bash,
                &argv,
                &[core::ptr::null()],
                &mut child,
                &mut child_bytes,
            );
        }
    }
    let pid = linux_compat::sys_getpid().unwrap_or(0) as i32;
    let mut frame = [0u8; 144];
    frame[..8].copy_from_slice(b"K237M0B\x02");
    for (slot, value) in frame[8..84]
        .chunks_exact_mut(4)
        .zip(core::iter::once(pid).chain(fs).chain(child))
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    frame[84..92].copy_from_slice(&readback);
    frame[92..124].copy_from_slice(&child_bytes);
    for (slot, value) in frame[124..136].chunks_exact_mut(4).zip(held) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    frame[136..].copy_from_slice(&held_bytes);
    let wrote = super::write_stdout(&frame);
    let ok = fs[0..2] == [0, 0]
        && fs[2] >= 0
        && fs[3..7] == [8, 0, 0, -2]
        && fs[7] >= 0
        && fs[8..] == [8, 0, 0]
        && held[0] >= 0
        && held[1..] == [8, 0]
        && &held_bytes == CONTENT
        && &readback == CONTENT
        && child[0] == 0
        && child[1] > 0
        && child[1] != pid
        && child[2] == 0
        && child[3] == child[1]
        && child[4] == (23 << 8)
        && child[5] == CHILD_OUTPUT.len() as i32
        && child[6] == 0
        && child_bytes.starts_with(CHILD_OUTPUT);
    if wrote != 0 {
        wrote
    } else if ok {
        0
    } else {
        2
    }
}
