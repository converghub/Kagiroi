//! A fresh guest executable that transforms the current build's challenge.
use std::env;

#[cfg(target_os = "linux")]
fn check_shared_description(path: &std::path::Path) {
    use std::ffi::{c_int, c_void};
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;

    unsafe extern "C" {
        fn mmap(
            at: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut u8;
        fn msync(at: *mut u8, len: usize, flags: c_int) -> c_int;
        fn mprotect(at: *mut u8, len: usize, prot: c_int) -> c_int;
        fn munmap(at: *mut u8, len: usize) -> c_int;
    }
    const PAGE: usize = 4096;
    // Kagiroi's AArch64 VA extension starting at 14 GiB is private to each process.
    const PRIVATE_HINT: usize = 14 << 30;
    let create = || {
        OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(path)
            .unwrap()
    };
    let writer = create();
    writer.set_len((2 * PAGE) as u64).unwrap();
    let reader = File::open(path).unwrap();
    // Raw mmap keeps no userspace duplicate of the supplied descriptor.
    let (rw, ro) = unsafe {
        (
            mmap(std::ptr::null_mut(), 2 * PAGE, 3, 1, writer.as_raw_fd(), 0),
            mmap(
                PRIVATE_HINT as *mut c_void,
                PAGE,
                1,
                1,
                reader.as_raw_fd(),
                PAGE as i64,
            ),
        )
    };
    assert_ne!(rw as isize, -1, "read/write mmap");
    assert_ne!(ro as isize, -1, "read-only alias");
    assert!(
        (ro as usize) < PRIVATE_HINT,
        "shared alias in private window"
    );
    drop(writer);
    drop(reader);
    unsafe {
        assert_eq!(
            mprotect(ro, PAGE, 3),
            -1,
            "read-only description admitted a write"
        );
        assert!(matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(1 | 13)
        ));
        rw.add(PAGE + 19).write_volatile(0x97);
        assert_eq!(ro.add(19).read_volatile(), 0x97);
        assert_eq!(munmap(rw, PAGE), 0);
        assert_eq!(
            msync(rw.add(PAGE), PAGE, 4),
            0,
            "msync after close and partial unmap"
        );
        assert_eq!(
            msync(rw, 2 * PAGE, 4),
            -1,
            "msync included an unmapped page"
        );
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(12));
    }
    let previous = File::open(path).unwrap();
    let mut value = [0];
    previous
        .read_exact_at(&mut value, (PAGE + 19) as u64)
        .unwrap();
    assert_eq!(value, [0x97]);
    std::fs::remove_file(path).unwrap();
    let next = create();
    next.set_len((2 * PAGE) as u64).unwrap();
    unsafe {
        rw.add(PAGE + 19).write_volatile(0x43);
        assert_eq!(msync(rw.add(PAGE), PAGE, 4), 0);
        assert_eq!(munmap(ro, PAGE), 0);
        assert_eq!(munmap(rw.add(PAGE), PAGE), 0);
    }
    previous
        .read_exact_at(&mut value, (PAGE + 19) as u64)
        .unwrap();
    assert_eq!(value, [0x43]);
    next.read_exact_at(&mut value, (PAGE + 19) as u64).unwrap();
    assert_eq!(value, [0], "old mapping modified replacement inode");
    std::fs::remove_file(path).unwrap();
}

#[cfg(target_os = "linux")]
fn check_overlapping_spawn() {
    use std::ffi::{c_char, c_int, c_void};
    use std::io::{Read, Write, pipe};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileTypeExt;
    use std::thread;

    unsafe extern "C" {
        fn clone(
            entry: extern "C" fn(*mut c_void) -> c_int,
            sp: *mut c_void,
            flags: c_int,
            arg: *mut c_void,
            ...
        ) -> c_int;
        fn read(fd: c_int, out: *mut u8, len: usize) -> isize;
        fn write(fd: c_int, src: *const u8, len: usize) -> isize;
        fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
        fn openat(dirfd: c_int, name: *const c_char, flags: c_int, ...) -> c_int;
        fn pread(fd: c_int, out: *mut u8, len: usize, offset: i64) -> isize;
        #[cfg(target_arch = "aarch64")]
        fn syscall(nr: i64, ...) -> i64;
    }
    // The child shares the VM, but has a private descriptor table. Use
    // only stack buffers and plain libc calls until it exits.
    extern "C" fn held_child(raw: *mut c_void) -> c_int {
        let fds = unsafe { &*raw.cast::<[c_int; 2]>() };
        let mut message = [0u8; 5];
        if unsafe { write(fds[0], b"r".as_ptr(), 1) } != 1
            || unsafe { read(fds[1], message.as_mut_ptr(), 5) } != 5
            || message[0] != b'x'
        {
            return 1;
        }
        // The parent's next free number now names /dev/null. The child's
        // same number must be a regular executable, including for pread.
        let fd = unsafe { openat(-100, c"/opt/kagiroi/rust/bin/rustc".as_ptr(), 0) };
        if fd < 0 || fd.to_ne_bytes() != message[1..] {
            return 2;
        }
        #[cfg(target_arch = "aarch64")]
        {
            let mut st = [0u64; 16];
            // Linux AArch64 fstat, the same operation the image loader uses.
            if unsafe { syscall(80, fd, st.as_mut_ptr()) } != 0 {
                return 3;
            }
            if (st[2] as u32) & 0o170000 != 0o100000 {
                return 4;
            }
        }
        let mut magic = [0u8; 4];
        if unsafe { pread(fd, magic.as_mut_ptr(), magic.len(), 0) } != 4 || magic != *b"\x7fELF" {
            return 5;
        }
        0
    }
    let program = std::env::args_os().next().unwrap();
    let (mut ready, announce) = pipe().unwrap();
    let (wait, mut release) = pipe().unwrap();
    let (mut trigger, mut start) = pipe().unwrap();
    let (mut entering, mut notify) = pipe().unwrap();
    thread::scope(|scope| {
        // Both calling threads already exist when the first child takes the root.
        let second = scope.spawn(move || {
            trigger.read_exact(&mut [0]).unwrap();
            notify.write_all(b"s").unwrap();
            std::process::Command::new(program)
                .arg("--spawn-probe-child")
                .status()
        });
        let first = scope.spawn(move || {
            let mut stack = vec![0u128; 4096];
            let top = stack
                .as_mut_ptr()
                .wrapping_add(stack.len())
                .cast::<c_void>();
            let mut fds = [announce.as_raw_fd(), wait.as_raw_fd()];
            const CLONE_VM_VFORK_SIGCHLD: c_int = 0x0100 | 0x4000 | 17;
            let pid = unsafe {
                clone(
                    held_child,
                    top,
                    CLONE_VM_VFORK_SIGCHLD,
                    fds.as_mut_ptr().cast(),
                )
            };
            assert!(pid > 0, "held clone: {}", std::io::Error::last_os_error());
            let mut status = -1;
            assert_eq!(unsafe { waitpid(pid, &mut status, 0) }, pid);
            assert_eq!(status, 0, "shared VM child reused a parent descriptor");
        });
        let active = ready.read_exact(&mut [0]).is_ok();
        // Allocate after clone, before the second thread can open anything.
        // Keep this number live through both child checks.
        let device = std::fs::File::open("/dev/null");
        let number = device.as_ref().map_or(-1, AsRawFd::as_raw_fd);
        start.write_all(b"s").unwrap();
        entering.read_exact(&mut [0]).unwrap();
        // Allow the sibling to enter spawn; then release the first child
        // independently of the second child's admission or exit.
        std::thread::sleep(std::time::Duration::from_millis(150));
        let mut message = [b'x'; 5];
        message[1..].copy_from_slice(&number.to_ne_bytes());
        let released = release.write_all(&message).is_ok();
        first.join().unwrap();
        let mut device = device.unwrap();
        assert!(device.metadata().unwrap().file_type().is_char_device());
        assert_eq!(device.read(&mut [0]).unwrap(), 0);
        let status = second
            .join()
            .unwrap()
            .expect("spawn while a sibling vfork is active");
        assert!(active && released && status.success());
    });
}

fn main() {
    let mut args = env::args();
    let challenge = args.nth(1).expect("build challenge");
    if challenge == "--spawn-probe-child" {
        return;
    }
    #[cfg(target_os = "linux")]
    if challenge == "--spawn-overlap" {
        check_overlapping_spawn();
        println!("overlapping spawn passed");
        return;
    }
    #[cfg(target_os = "linux")]
    if challenge == "--shared-file" {
        let path = args.next().expect("shared file test path");
        check_shared_description(std::path::Path::new(&path));
        println!("shared file checks passed");
        return;
    }
    assert!(challenge.len() == 32 && challenge.bytes().all(|c| c.is_ascii_hexdigit()));
    println!(
        "guest-build:{}",
        challenge.chars().rev().collect::<String>()
    );
}
