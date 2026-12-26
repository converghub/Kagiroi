//! Exercise a blocked waiter and a disk-backed overwrite in one Linux process tree.
use super::{close, open, syscall};
use crate::self_host_child::{NR_CLONE, NR_WAIT4};

const FUTEX: usize = 98;
const PAGE: usize = 4096;

unsafe fn syscall5(nr: usize, args: [usize; 5]) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!("svc 0", in("x8") nr, inlateout("x0") args[0] => ret,
            in("x1") args[1], in("x2") args[2], in("x3") args[3], in("x4") args[4],
            in("x5") 0usize, clobber_abi("C"), options(nostack));
    }
    ret
}

fn observe_waiter() -> Option<[i32; 7]> {
    // Both words belong to one shared, initially zero mapping inherited across fork.
    let map = unsafe { syscall5(222, [0, PAGE, 3, 0x21, usize::MAX]) };
    if map <= 0 {
        return None;
    }
    let src = map as usize;
    let dst = src + 4;
    let child = unsafe { syscall(NR_CLONE, 17, 0, 0, 0) };
    if child == 0 {
        let timeout = [10i64, 0];
        let waited = unsafe { syscall(FUTEX, src, 0, 0, timeout.as_ptr() as usize) };
        linux_compat::sys_exit(if waited == 0 { 0 } else { 1 });
    }
    let observation = (child > 0).then(|| {
        let mut moved = 0;
        for _ in 0..65536 {
            moved = unsafe { syscall5(FUTEX, [src, 4, 0, 1, dst]) };
            if moved != 0 {
                break;
            }
            unsafe { syscall(124, 0, 0, 0, 0) };
        }
        let source_wake = unsafe { syscall(FUTEX, src, 1, 1, 0) };
        let dest_wake = unsafe { syscall(FUTEX, dst, 1, 1, 0) };
        let mut status = -1i32;
        let reaped = unsafe { syscall(NR_WAIT4, child as usize, (&raw mut status) as usize, 0, 0) };
        [
            linux_compat::sys_getpid().unwrap_or(0) as i32,
            child as i32,
            moved as i32,
            source_wake as i32,
            dest_wake as i32,
            reaped as i32,
            status,
        ]
    });
    let unmap = unsafe { syscall(215, src, PAGE, 0, 0) };
    observation.filter(|_| unmap == 0)
}

pub(super) fn run() -> bool {
    let Some(words) = observe_waiter() else {
        return false;
    };
    let fd = open(c"futex-workspace", 2 | 0o100 | 0o200);
    if fd < 0 {
        return false;
    }
    let mut prefix = *b"initWS01............................";
    for (slot, word) in prefix[8..].chunks_exact_mut(4).zip(words) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
    let mut page = [0xddu8; PAGE];
    let fd = fd as usize;
    let write = |data: &[u8]| unsafe { syscall(68, fd, data.as_ptr() as usize, data.len(), 0) };
    let updated = write(&page) == PAGE as isize
        && unsafe { syscall(46, fd, prefix.len(), 0, 0) } == 0
        && unsafe { syscall(46, fd, PAGE, 0, 0) } == 0
        && write(&prefix) == prefix.len() as isize
        && write(b"FUTX") == 4
        && unsafe { syscall(82, fd, 0, 0, 0) } == 0
        && unsafe { syscall(67, fd, page.as_mut_ptr() as usize, PAGE, 0) } == PAGE as isize;
    let closed = close(fd) == 0;
    prefix[..4].copy_from_slice(b"FUTX");
    updated && closed && page.starts_with(&prefix) && page[prefix.len()..].iter().all(|b| *b == 0)
}
