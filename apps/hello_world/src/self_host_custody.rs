//! Exercise the fixed workspace census with a child that outlives its parent.
use super::self_host_child::{NR_CLONE, NR_PIPE2, NR_READ, NR_WAIT4, NR_WRITE, close, syscall};
use linux_compat::workspace_client::subject_count;

fn pipe() -> Result<[i32; 2], i32> {
    let mut pipe = [-1; 2];
    let result = unsafe { syscall(NR_PIPE2, pipe.as_mut_ptr() as usize, 0, 0, 0) };
    if result != 0 {
        return Err(result as i32);
    }
    Ok(pipe)
}

fn read_word(fd: i32) -> Result<Option<i32>, i32> {
    let mut bytes = [0u8; 4];
    let result = unsafe { syscall(NR_READ, fd as usize, bytes.as_mut_ptr() as usize, 4, 0) };
    match result {
        0 => Ok(None),
        4 => Ok(Some(i32::from_le_bytes(bytes))),
        _ => Err(result as i32),
    }
}

fn write_word(fd: i32, word: i32) -> bool {
    let bytes = word.to_le_bytes();
    unsafe {
        syscall(
            NR_WRITE,
            fd as usize,
            bytes.as_ptr() as usize,
            bytes.len(),
            0,
        ) == 4
    }
}

fn fork() -> i32 {
    // SIGCHLD, no shared address space or descriptors.
    unsafe { syscall(NR_CLONE, 17, 0, 0, 0) as i32 }
}

fn intermediate(observe: i32, release: i32) -> ! {
    let pid = fork();
    if pid == 0 {
        // A scoped descendant lacks the root's census capability. It holds
        // the endpoint until its real exit. The root controls the release.
        let denied = subject_count() == Err(-1);
        let released = read_word(release) == Ok(Some(237));
        linux_compat::sys_exit(if denied && released && write_word(observe, 1) {
            0
        } else {
            2
        });
    }
    linux_compat::sys_exit(if pid > 0 && write_word(observe, pid) {
        19
    } else {
        2
    });
}

pub(super) fn exercise() -> Result<[i32; 5], (i32, i32)> {
    let observe = pipe().map_err(|n| (1, n))?;
    let release = pipe().map_err(|n| (2, n))?;
    let parent = fork();
    if parent == 0 {
        close(observe[0] as usize);
        close(release[1] as usize);
        intermediate(observe[1], release[0]);
    }
    close(observe[1] as usize);
    close(release[0] as usize);
    if parent < 0 {
        return Err((3, parent));
    }
    let mut status = -1;
    let waited = unsafe { syscall(NR_WAIT4, parent as usize, (&raw mut status) as usize, 0, 0) };
    if waited != parent as isize || status != 19 << 8 {
        return Err((4, if waited < 0 { waited as i32 } else { status }));
    }
    let orphan = read_word(observe[0]).map_err(|n| (5, n))?.ok_or((5, 0))?;
    let retained = subject_count().map_err(|n| (6, n as i32))?;
    if orphan <= 0 || orphan == parent || retained != 2 {
        return Err((6, retained as i32));
    }
    if !write_word(release[1], 237) || close(release[1] as usize) != 0 {
        return Err((7, 0));
    }
    if read_word(observe[0]) != Ok(Some(1)) || read_word(observe[0]) != Ok(None) {
        return Err((8, 0));
    }
    close(observe[0] as usize);
    let remaining = subject_count().map_err(|n| (9, n as i32))?;
    if remaining != 1 {
        return Err((9, remaining as i32));
    }
    Ok([parent, orphan, status, retained as i32, remaining as i32])
}
