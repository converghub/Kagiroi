//! One private-mount Linux process that keeps a counted record under `/home`.
//! Every boot reports what it found before it replaces the record, so a
//! sequence of boots on one disk shows what survived each restart.
use core::ffi::CStr;

const NR_CLOSE: usize = 57;
const NR_READ: usize = 63;
const NR_WRITE: usize = 64;

unsafe fn syscall(nr: usize, a: usize, b: usize, c: usize, d: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!("svc 0", in("x8") nr, inlateout("x0") a => ret,
            in("x1") b, in("x2") c, in("x3") d, in("x4") 0usize, in("x5") 0usize,
            clobber_abi("C"), options(nostack));
    }
    ret
}

fn close(fd: usize) -> isize {
    unsafe { syscall(NR_CLOSE, fd, 0, 0, 0) }
}

const AT_FDCWD: usize = (-100isize) as usize;
const NOT_RUN: i32 = i32::MAX;
const DIRECTORY: &CStr = c"/home/k-home-probe";
const RECORD: &CStr = c"/home/k-home-probe/record";
const STAGED: &CStr = c"/home/k-home-probe/record.new";
const OUTSIDE: &CStr = c"/tmp/k-home-probe-record";

const NR_MKDIRAT: usize = 34;
const NR_RENAMEAT: usize = 38;
const NR_OPENAT: usize = 56;
const NR_FSYNC: usize = 82;

/// Two pages and a partial third, so a record never fits one device write.
pub(super) const RECORD_BYTES: usize = 9000;
const MAGIC: &[u8; 8] = b"KGHOME01";

fn fill(counter: u32, out: &mut [u8; RECORD_BYTES]) {
    out[..8].copy_from_slice(MAGIC);
    out[8..12].copy_from_slice(&counter.to_le_bytes());
    for (index, byte) in out.iter_mut().enumerate().skip(12) {
        *byte = (index as u32)
            .wrapping_mul(31)
            .wrapping_add(counter.wrapping_mul(7)) as u8;
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn open(path: &CStr, flags: usize) -> isize {
    unsafe { syscall(NR_OPENAT, AT_FDCWD, path.as_ptr() as usize, flags, 0o600) }
}

fn read_all(fd: usize, out: &mut [u8]) -> isize {
    let mut done = 0;
    while done < out.len() {
        let count = unsafe {
            syscall(
                NR_READ,
                fd,
                out[done..].as_mut_ptr() as usize,
                out.len() - done,
                0,
            )
        };
        if count < 0 {
            return count;
        }
        if count == 0 {
            break;
        }
        done += count as usize;
    }
    done as isize
}

fn write_all(fd: usize, bytes: &[u8]) -> isize {
    let mut done = 0;
    while done < bytes.len() {
        let count = unsafe {
            syscall(
                NR_WRITE,
                fd,
                bytes[done..].as_ptr() as usize,
                bytes.len() - done,
                0,
            )
        };
        if count <= 0 {
            return if count < 0 { count } else { -5 };
        }
        done += count as usize;
    }
    done as isize
}

#[derive(Clone, Copy)]
struct Seen {
    status: i32,
    counter: u32,
    length: i32,
    digest: u64,
    intact: u32,
}

fn observe(path: &CStr, buffer: &mut [u8; RECORD_BYTES + 1]) -> Seen {
    let mut seen = Seen {
        status: NOT_RUN,
        counter: 0,
        length: NOT_RUN,
        digest: 0,
        intact: 0,
    };
    let fd = open(path, 0);
    if fd < 0 {
        seen.status = fd as i32;
        return seen;
    }
    seen.status = 0;
    let length = read_all(fd as usize, buffer);
    close(fd as usize);
    seen.length = length as i32;
    if length < 12 {
        return seen;
    }
    let bytes = &buffer[..length as usize];
    seen.digest = fnv(bytes);
    seen.counter = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let mut expected = [0; RECORD_BYTES];
    fill(seen.counter, &mut expected);
    seen.intact = u32::from(bytes == expected);
    seen
}

pub(super) fn run() -> i32 {
    static mut BUFFER: [u8; RECORD_BYTES + 1] = [0; RECORD_BYTES + 1];
    static mut NEXT: [u8; RECORD_BYTES] = [0; RECORD_BYTES];
    // SAFETY: this single-threaded process is the only user of both arrays.
    let (buffer, next) = unsafe { (&mut *(&raw mut BUFFER), &mut *(&raw mut NEXT)) };
    let attach = match linux_compat::workspace_client::attach() {
        Ok(()) => 0,
        Err(errno) => errno as i32,
    };
    let mut steps = [NOT_RUN; 9];
    let mut found = Seen {
        status: NOT_RUN,
        counter: 0,
        length: NOT_RUN,
        digest: 0,
        intact: 0,
    };
    let mut stored = found;
    let mut written = 0u32;
    let mut denied = NOT_RUN;
    let mut crossing = NOT_RUN;
    if attach == 0 {
        // Only the workspace service may publish a route.
        denied =
            linux_compat::workspace_client::register_mount_route(2, b"/home/k-home-probe") as i32;
        steps[0] =
            unsafe { syscall(NR_MKDIRAT, AT_FDCWD, DIRECTORY.as_ptr() as usize, 0o700, 0) } as i32;
        found = observe(RECORD, buffer);
        if found.status == 0 || found.status == -2 {
            written = if found.status == 0 && found.intact == 1 {
                found.counter.wrapping_add(1)
            } else {
                1
            };
            fill(written, next);
            let fd = open(STAGED, 1 | 0o100 | 0o1000); // O_WRONLY | O_CREAT | O_TRUNC
            steps[1] = fd as i32;
            if fd >= 0 {
                steps[2] = write_all(fd as usize, next) as i32;
                steps[3] = unsafe { syscall(NR_FSYNC, fd as usize, 0, 0, 0) } as i32;
                steps[4] = close(fd as usize) as i32;
            }
            if steps[2] == RECORD_BYTES as i32 && steps[3] == 0 && steps[4] == 0 {
                steps[5] = unsafe {
                    syscall(
                        NR_RENAMEAT,
                        AT_FDCWD,
                        STAGED.as_ptr() as usize,
                        AT_FDCWD,
                        RECORD.as_ptr() as usize,
                    )
                } as i32;
                let directory = open(DIRECTORY, 0o40000); // O_DIRECTORY on AArch64
                steps[6] = directory as i32;
                if directory >= 0 {
                    steps[7] = unsafe { syscall(NR_FSYNC, directory as usize, 0, 0, 0) } as i32;
                    steps[8] = close(directory as usize) as i32;
                }
                stored = observe(RECORD, buffer);
                // The two mounts are separate devices to a Linux program.
                crossing = unsafe {
                    syscall(
                        NR_RENAMEAT,
                        AT_FDCWD,
                        RECORD.as_ptr() as usize,
                        AT_FDCWD,
                        OUTSIDE.as_ptr() as usize,
                    )
                } as i32;
            }
        }
    }
    let pid = linux_compat::sys_getpid().unwrap_or(0) as i32;
    let mut frame = [0u8; 120];
    frame[..8].copy_from_slice(b"KGHOMEP\x01");
    let mut at = 8;
    let mut put = |bytes: &[u8]| {
        frame[at..at + bytes.len()].copy_from_slice(bytes);
        at += bytes.len();
    };
    for value in [pid, attach, denied, crossing] {
        put(&value.to_le_bytes());
    }
    for seen in [found, stored] {
        put(&seen.status.to_le_bytes());
        put(&seen.counter.to_le_bytes());
        put(&seen.length.to_le_bytes());
        put(&seen.intact.to_le_bytes());
        put(&seen.digest.to_le_bytes());
    }
    put(&written.to_le_bytes());
    for step in steps {
        put(&step.to_le_bytes());
    }
    // 8 + 16 + 48 + 4 + 36 = 112; the tail stays zero.
    super::write_stdout(&frame)
}
