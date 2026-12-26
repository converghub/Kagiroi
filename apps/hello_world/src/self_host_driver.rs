//! Run the fixed rootfs driver as a child and bind its stdout and consumed exit.
pub(super) fn run(driver: &core::ffi::CStr) -> i32 {
    if let Err(errno) = linux_compat::workspace_client::attach() {
        let mut error = *b"E237S1AW\0\0\0\0";
        error[8..].copy_from_slice(&(errno as i32).to_le_bytes());
        super::write_stdout(&error);
        return 2;
    }
    #[cfg(any(feature = "self-host-s1b-probe", feature = "self-host-s2a-probe"))]
    let custody = match super::self_host_custody::exercise() {
        Ok(value) => value,
        Err((step, value)) => {
            let mut frame = *b"E237CST1\0\0\0\0\0\0\0\0";
            frame[8..12].copy_from_slice(&step.to_le_bytes());
            frame[12..16].copy_from_slice(&value.to_le_bytes());
            super::write_stdout(&frame);
            return 2;
        }
    };
    let python = c"/usr/bin/python3.11";
    let argv = [
        python.as_ptr(),
        c"-I".as_ptr(),
        c"-S".as_ptr(),
        c"-B".as_ptr(),
        driver.as_ptr(),
        if cfg!(feature = "self-host-s3-probe") {
            // The S3 updater experiment replaces only this literal in the
            // private guest checkout. The next boot passes it to a fixed
            // decoder which rejects anything outside the local generator.
            c"KGS3UP1:seed".as_ptr()
        } else if cfg!(feature = "self-host-s2b-candidate-probe") {
            c"candidate".as_ptr()
        } else {
            core::ptr::null()
        },
        core::ptr::null(),
    ];
    let env = [c"LC_ALL=C".as_ptr(), core::ptr::null()];
    let mut steps = [i32::MAX; 7];
    let mut output = [0u8; 448];
    super::self_host_child::observe(python, &argv, &env, &mut steps, &mut output);
    let mut frame = [0u8; 512];
    #[cfg(any(feature = "self-host-s1b-probe", feature = "self-host-s2a-probe"))]
    let (magic, body, subjects) = {
        let subjects = match linux_compat::workspace_client::subject_count() {
            Ok(count) => i32::try_from(count).unwrap_or(i32::MAX),
            Err(error) => error as i32,
        };
        frame[40..44].copy_from_slice(&subjects.to_le_bytes());
        for (slot, value) in frame[44..64].chunks_exact_mut(4).zip(custody) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        (b"K237SUB2", 64, subjects)
    };
    #[cfg(not(any(feature = "self-host-s1b-probe", feature = "self-host-s2a-probe")))]
    let (magic, body, subjects) = (b"K237SUB1", 40, 1);
    let pid = linux_compat::sys_getpid().unwrap_or(0);
    frame[..8].copy_from_slice(magic);
    frame[8..12].copy_from_slice(&pid.to_le_bytes());
    for (slot, value) in frame[12..40].chunks_exact_mut(4).zip(steps) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    let n = usize::try_from(steps[5])
        .ok()
        .filter(|&n| n < output.len())
        .unwrap_or(0);
    frame[body..body + n].copy_from_slice(&output[..n]);
    let wrote = super::write_stdout(&frame[..body + n]);
    if wrote != 0 {
        return wrote;
    }
    if steps[0] == 0
        && steps[1] > 0
        && steps[2] == 0
        && steps[3] == steps[1]
        && steps[4] == 0
        && n > 0
        && steps[6] == 0
        && subjects == 1
    {
        #[cfg(feature = "self-host-s2b-probe")]
        return export_service_file();
        #[cfg(not(feature = "self-host-s2b-probe"))]
        0
    } else {
        2
    }
}

/// The private workspace outlives the driver child until this parent exits.
/// Send only the fixed service file after the child and its descendants have been reaped.
#[cfg(feature = "self-host-s2b-probe")]
fn export_service_file() -> i32 {
    use super::self_host_child::{NR_READ, close, syscall};
    let path = c"/tmp/k237-s2b/diagnosticsos.elf";
    let fd = unsafe { syscall(56, (-100isize) as usize, path.as_ptr() as usize, 0, 0) };
    if fd < 0 {
        return 2;
    }
    let fd = fd as usize;
    let result = (|| {
        let size = unsafe { syscall(62, fd, 0, 2, 0) };
        if !(64..=2 * 1024 * 1024).contains(&size)
            || unsafe { syscall(62, fd, 0, 0, 0) } != 0
            || super::write_stdout(&(size as u32).to_le_bytes()) != 0
        {
            return false;
        }
        let mut buffer = [0u8; 512];
        let mut left = size as usize;
        while left != 0 {
            let wanted = left.min(buffer.len());
            let got = unsafe { syscall(NR_READ, fd, buffer.as_mut_ptr() as usize, wanted, 0) };
            if got <= 0
                || got as usize > wanted
                || super::write_stdout(&buffer[..got as usize]) != 0
            {
                return false;
            }
            left -= got as usize;
            // The bounded sink is drained by the DisplayOS tick. Missing
            // bytes, overflow, or loss still invalidates the entire transfer.
            let delay = [0i64, 20_000_000];
            if unsafe { syscall(101, delay.as_ptr() as usize, 0, 0, 0) } != 0 {
                return false;
            }
        }
        unsafe { syscall(NR_READ, fd, buffer.as_mut_ptr() as usize, 1, 0) == 0 }
    })();
    if close(fd) != 0 || !result {
        return 2;
    }
    0
}
