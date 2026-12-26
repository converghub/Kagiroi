//! Observe the caller's UID/GID maps through the Linux API.
use core::ffi::CStr;

use super::super::self_host_child::{NR_READ, NR_WRITE, close, syscall};
use super::{AT_FDCWD, NOT_RUN, NR_OPENAT};

pub(super) const WORD_COUNT: usize = 24;
const CLOEXEC: usize = 0o2000000;
const RDWR: usize = 2;
const DATA: &[u8] = b"0 1000 1\n";
const UID: &CStr = c"/proc/self/uid_map";
const GID: &CStr = c"/proc/self/gid_map";
const GROUPS: &CStr = c"/proc/self/setgroups";

fn open(name: &CStr, flags: usize) -> isize {
    unsafe {
        syscall(
            NR_OPENAT,
            AT_FDCWD,
            name.as_ptr() as usize,
            flags | CLOEXEC,
            0,
        )
    }
}

fn write(fd: isize, bytes: &[u8]) -> i32 {
    unsafe {
        syscall(
            NR_WRITE,
            fd as usize,
            bytes.as_ptr() as usize,
            bytes.len(),
            0,
        ) as i32
    }
}

fn matches_words(path: &CStr, expected: &[&[u8]]) -> i32 {
    let fd = open(path, 0);
    if fd < 0 {
        return fd as i32;
    }
    let mut bytes = [0u8; 64];
    let got = unsafe {
        syscall(
            NR_READ,
            fd as usize,
            bytes.as_mut_ptr() as usize,
            bytes.len(),
            0,
        )
    };
    let closed = close(fd as usize);
    if got < 0 {
        return got as i32;
    }
    if closed < 0 {
        return closed as i32;
    }
    let Some(bytes) = bytes.get(..got as usize) else {
        return -5;
    };
    i32::from(
        bytes
            .split(u8::is_ascii_whitespace)
            .filter(|word| !word.is_empty())
            .eq(expected.iter().copied()),
    )
}

#[repr(C)]
struct Instruction {
    code: u16,
    yes: u8,
    no: u8,
    operand: u32,
}

#[repr(C)]
struct Filter {
    count: u16,
    padding: [u8; 6],
    code: *const Instruction,
}

fn restrict_write(fd: isize) -> (i32, i32) {
    let insn = |code, yes, no, operand| Instruction {
        code,
        yes,
        no,
        operand,
    };
    let code = [
        insn(0x20, 0, 0, 0),               // Load the syscall number.
        insn(0x15, 0, 3, NR_WRITE as u32), // All other calls are allowed.
        insn(0x20, 0, 0, 16),              // Load the descriptor.
        insn(0x15, 0, 1, fd as u32),
        insn(6, 0, 0, 0x0005_0000 | 13), // EACCES for this descriptor.
        insn(6, 0, 0, 0x7fff_0000),
    ];
    let program = Filter {
        count: code.len() as u16,
        padding: [0; 6],
        code: code.as_ptr(),
    };
    let lock = unsafe { syscall(167, 38, 1, 0, 0) } as i32;
    let install = if lock == 0 {
        (unsafe { syscall(167, 22, 2, &raw const program as usize, 0) }) as i32
    } else {
        NOT_RUN
    };
    (lock, install)
}

pub(super) fn observe() -> [i32; WORD_COUNT] {
    let mut words = [NOT_RUN; WORD_COUNT];
    let set_gid = unsafe { syscall(149, 1000, 1000, 1000, 0) } as i32;
    let set_uid = unsafe { syscall(147, 1000, 1000, 1000, 0) } as i32;
    let unshare = unsafe { syscall(97, 0x1000_0000, 0, 0, 0) } as i32;
    words[..3].copy_from_slice(&[set_gid, set_uid, unshare]);
    if words[..3] != [0, 0, 0] {
        return words;
    }
    let uid = open(UID, RDWR);
    let alias = unsafe { syscall(23, uid as usize, 0, 0, 0) };
    let gid = open(GID, RDWR);
    let groups = open(GROUPS, RDWR);
    let readonly = open(UID, 0);
    words[3..8].copy_from_slice(&[uid, alias, gid, groups, readonly].map(|fd| fd as i32));
    if [uid, alias, gid, groups, readonly].iter().any(|&fd| fd < 3) {
        return words;
    }
    words[8] = write(alias, b"0 1000 2\n");
    words[9] = write(readonly, DATA);
    words[10] = matches_words(UID, &[]);
    let (lock, install) = restrict_write(uid);
    words[11] = lock;
    words[12] = install;
    if install != 0 {
        return words;
    }
    words[13] = write(uid, DATA);
    words[14] = matches_words(UID, &[]);
    words[15] = write(alias, DATA);
    words[16] = matches_words(UID, &[b"0", b"1000", b"1"]);
    words[17] = write(alias, DATA);
    words[18] = write(groups, b"deny\n");
    words[19] = matches_words(GROUPS, &[b"deny"]);
    words[20] = write(gid, DATA);
    words[21] = matches_words(GID, &[b"0", b"1000", b"1"]);
    words[22] = unsafe { syscall(167, 21, 0, 0, 0) } as i32;
    words[23] = unsafe { syscall(167, 39, 0, 0, 0) } as i32;
    words
}
