#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(
    all(
        not(test),
        any(target_os = "none", all(target_arch = "wasm32", target_os = "unknown"))
    ),
    no_main
)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;
use linux_compat::{sys_exit, sys_write};

#[cfg(all(
    feature = "archive-exec-probe",
    target_arch = "aarch64",
    target_os = "none"
))]
mod archive_exec;

#[cfg(all(
    feature = "self-host-s0-probe",
    target_arch = "aarch64",
    target_os = "none",
    not(feature = "hello-hotload-candidate")
))]
mod self_host_s0;

#[cfg(all(
    feature = "home-persist-probe",
    target_arch = "aarch64",
    target_os = "none"
))]
mod home_persist;
#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    any(
        feature = "archive-exec-probe",
        feature = "self-host-m0b-probe",
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    )
))]
mod self_host_child;
#[cfg(all(
    feature = "self-host-m0b-probe",
    target_arch = "aarch64",
    target_os = "none"
))]
mod self_host_m0b;

#[cfg(all(
    any(feature = "self-host-s1b-probe", feature = "self-host-s2a-probe"),
    target_arch = "aarch64",
    target_os = "none"
))]
mod self_host_custody;
#[cfg(all(
    any(
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    ),
    target_arch = "aarch64",
    target_os = "none"
))]
mod self_host_driver;

#[cfg(all(
    target_os = "none",
    any(
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    ),
    any(
        feature = "self-host-s0-probe",
        feature = "self-host-m0b-probe",
        feature = "hello-hotload-candidate"
    )
))]
compile_error!("select a single fixed hello operation");

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "archive-exec-probe",
    any(
        feature = "bignum-proof-probe",
        feature = "hello-hotload-candidate",
        feature = "home-persist-probe",
        feature = "self-host-s0-probe",
        feature = "self-host-m0b-probe",
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    )
))]
compile_error!("select a single fixed hello operation");

#[cfg(all(
    target_os = "none",
    feature = "self-host-s1a-probe",
    any(feature = "self-host-s1b-probe", feature = "self-host-s2a-probe")
))]
compile_error!("select a single fixed hello operation");

#[cfg(all(
    target_os = "none",
    feature = "self-host-m0b-probe",
    any(feature = "self-host-s0-probe", feature = "hello-hotload-candidate")
))]
compile_error!("select a single fixed hello operation");

#[cfg(all(
    target_os = "none",
    feature = "self-host-s1b-probe",
    feature = "self-host-s2a-probe"
))]
compile_error!("select a single fixed hello operation");

#[cfg(all(
    target_os = "none",
    feature = "home-persist-probe",
    any(
        feature = "hello-hotload-candidate",
        feature = "self-host-s0-probe",
        feature = "self-host-m0b-probe",
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    )
))]
compile_error!("select a single fixed hello operation");

#[cfg(all(
    feature = "el1-handoff-probe",
    any(
        feature = "linux-child-stdio",
        feature = "hello-hotload-candidate",
        feature = "archive-exec-probe",
        feature = "bignum-proof-probe",
        feature = "home-persist-probe",
        feature = "self-host-s0-probe",
        feature = "self-host-m0b-probe",
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    )
))]
compile_error!("select only the EL1 handoff workload");

#[cfg(all(
    feature = "el1-handoff-probe",
    target_arch = "aarch64",
    target_os = "none"
))]
fn check_namespace_continuity() -> i32 {
    // Each successful copyout is consumed by the same EL0 program.
    let Ok(initial) = linux_compat::exo_namespace_query(0) else {
        return 1;
    };
    let fault = cfg!(feature = "el1-handoff-error");
    for i in 1..if fault { 73 } else { 129 } {
        // After 64 calls on A and 8 on B, request a nonexistent PID.
        // The next two valid calls must run on the restored A.
        if fault && i == 72 && linux_compat::exo_namespace_query(u32::MAX).is_ok() {
            return 4;
        }
        if linux_compat::exo_namespace_query(0).ok() != Some(initial) {
            return 2;
        }
    }
    if linux_compat::exo_namespace_query(0).ok() == Some(initial) {
        write_stdout(GREETING)
    } else {
        3
    }
}

#[cfg(all(not(test), target_os = "none"))]
struct NoAlloc;

#[cfg(all(not(test), target_os = "none"))]
unsafe impl GlobalAlloc for NoAlloc {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        core::ptr::null_mut()
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[cfg(all(not(test), target_os = "none"))]
#[global_allocator]
static GLOBAL: NoAlloc = NoAlloc;

#[cfg(all(not(test), not(target_os = "none"), not(target_arch = "wasm32")))]
fn main() {}

#[cfg(all(
    not(feature = "hello-hotload-candidate"),
    not(all(
        any(
            feature = "archive-exec-probe",
            feature = "home-persist-probe",
            feature = "self-host-s0-probe",
            feature = "self-host-m0b-probe",
            feature = "self-host-s1a-probe",
            feature = "self-host-s1b-probe",
            feature = "self-host-s2a-probe"
        ),
        target_arch = "aarch64",
        target_os = "none"
    ))
))]
#[cfg(not(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "bignum-proof-probe"
)))]
const GREETING: &[u8] = b"Hello from Kagiroi User Space!\n";
#[cfg(feature = "hello-hotload-candidate")]
const GREETING: &[u8] = b"Hello from Kagiroi M04 candidate!\n";

fn output_exit_status(
    mut remaining: &[u8],
    mut write: impl FnMut(&[u8]) -> Result<usize, ()>,
) -> i32 {
    while !remaining.is_empty() {
        match write(remaining) {
            Ok(written) if written > 0 && written <= remaining.len() => {
                remaining = &remaining[written..];
            }
            _ => return 1,
        }
    }
    0
}

fn write_stdout(bytes: &[u8]) -> i32 {
    output_exit_status(bytes, |bytes| {
        // The default AArch64 image runs as KEX and owns its launcher-bound output.
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if !cfg!(any(
            feature = "el1-handoff-probe",
            feature = "linux-child-stdio",
            feature = "archive-exec-probe",
            feature = "bignum-proof-probe",
            feature = "hello-hotload-candidate",
            feature = "home-persist-probe",
            feature = "self-host-s0-probe",
            feature = "self-host-m0b-probe",
            feature = "self-host-s1a-probe",
            feature = "self-host-s1b-probe",
            feature = "self-host-s2a-probe"
        )) {
            return linux_compat::write_spawn_stdout(bytes).map_err(|_| ());
        }
        sys_write(1, bytes.as_ptr(), bytes.len()).map_err(|_| ())
    })
}

// The supervisor keeps the request number across changes of worker. Echo
// the fixed-width number with the actual compiled greeting, so an earlier
// reply cannot stand in for a successful request to a new image.
#[cfg(feature = "dawn-live-batch")]
const LIVE_REPLY: [u8; 8 + GREETING.len()] = {
    let mut frame = [0; 8 + GREETING.len()];
    let mut i = 0;
    while i < GREETING.len() {
        frame[8 + i] = GREETING[i];
        i += 1;
    }
    frame
};

#[cfg(feature = "dawn-live")]
fn serve() -> i32 {
    #[cfg(not(feature = "dawn-live-batch"))]
    let mut request = [0u8; 8];
    #[cfg(feature = "dawn-live-batch")]
    let mut frame = LIVE_REPLY;
    loop {
        // The batched worker reads straight into the prefix of its reply.
        #[cfg(feature = "dawn-live-batch")]
        let request = &mut frame[..8];
        let mut used = 0;
        while used < request.len() {
            let rest = &mut request[used..];
            match linux_compat::sys_read(0, rest.as_mut_ptr(), rest.len()) {
                Ok(0) if used == 0 => return 0,
                Ok(n) if n > 0 && n <= rest.len() => used += n,
                _ => return 1,
            }
        }
        #[cfg(feature = "dawn-live-batch")]
        let failed = write_stdout(&frame) != 0;
        #[cfg(not(feature = "dawn-live-batch"))]
        let failed = write_stdout(&request) != 0 || write_stdout(GREETING) != 0;
        if failed {
            return 1;
        }
    }
}

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "bignum-proof-probe"
))]
#[path = "bignum/probe.rs"]
mod bignum;
#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "bignum-proof-probe",
    any(
        feature = "hello-hotload-candidate",
        feature = "home-persist-probe",
        feature = "self-host-s0-probe",
        feature = "self-host-m0b-probe",
        feature = "self-host-s1a-probe",
        feature = "self-host-s1b-probe",
        feature = "self-host-s2a-probe"
    )
))]
compile_error!("select one fixed hello operation");

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "bignum-proof-probe"
))]
#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    sys_exit(bignum::run());
}

#[cfg(not(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "bignum-proof-probe"
)))]
#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    #[cfg(all(
        feature = "archive-exec-probe",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    let status = archive_exec::run();
    #[cfg(all(
        feature = "self-host-s0-probe",
        target_arch = "aarch64",
        target_os = "none",
        not(feature = "hello-hotload-candidate")
    ))]
    let status = self_host_s0::run();
    #[cfg(all(
        feature = "self-host-m0b-probe",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    let status = self_host_m0b::run();
    #[cfg(all(
        feature = "home-persist-probe",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    let status = home_persist::run();
    #[cfg(all(
        feature = "self-host-s1a-probe",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    let status = self_host_driver::run(c"/opt/kagiroi/self-host-s1a.py");
    #[cfg(all(
        any(feature = "self-host-s1b-probe", feature = "self-host-s2a-probe"),
        target_arch = "aarch64",
        target_os = "none"
    ))]
    let status = self_host_driver::run(if cfg!(feature = "self-host-s3-probe") {
        c"/opt/kagiroi/s3_guest.py"
    } else if cfg!(feature = "self-host-s2b-probe") {
        c"/opt/kagiroi/s2b_guest.py"
    } else if cfg!(feature = "self-host-s2a-probe") {
        c"/opt/kagiroi/s2a_guest.py"
    } else {
        c"/opt/kagiroi/self-host-s1b.py"
    });
    #[cfg(any(
        not(all(
            any(
                feature = "archive-exec-probe",
                feature = "home-persist-probe",
                feature = "self-host-s0-probe",
                feature = "self-host-m0b-probe",
                feature = "self-host-s1a-probe",
                feature = "self-host-s1b-probe",
                feature = "self-host-s2a-probe"
            ),
            target_arch = "aarch64",
            target_os = "none"
        )),
        feature = "hello-hotload-candidate"
    ))]
    let status = {
        #[cfg(feature = "dawn-live")]
        {
            serve()
        }
        #[cfg(not(feature = "dawn-live"))]
        {
            #[cfg(all(
                feature = "el1-handoff-probe",
                target_arch = "aarch64",
                target_os = "none"
            ))]
            {
                check_namespace_continuity()
            }
            #[cfg(not(all(
                feature = "el1-handoff-probe",
                target_arch = "aarch64",
                target_os = "none"
            )))]
            {
                write_stdout(GREETING)
            }
        }
    };
    sys_exit(status);
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::{GREETING, output_exit_status};

    #[test]
    fn short_writes_deliver_the_whole_message_once_in_order() {
        let mut output = Vec::new();
        let mut calls = 0;
        assert_eq!(
            output_exit_status(GREETING, |bytes| {
                calls += 1;
                let count = bytes.len().min(3);
                output.extend_from_slice(&bytes[..count]);
                Ok(count)
            }),
            0
        );
        assert_eq!(output, GREETING);
        assert!(calls > 1 && calls <= GREETING.len());
    }

    #[test]
    fn failure_after_a_prefix_stops_without_repeating_output() {
        let mut calls = 0;
        let mut output = Vec::new();
        let status = output_exit_status(GREETING, |bytes| {
            calls += 1;
            match calls {
                1 => {
                    output.extend_from_slice(&bytes[..4]);
                    Ok(4)
                }
                2 => Err(()),
                _ => panic!("output failure must be terminal"),
            }
        });
        assert_ne!(status, 0);
        assert_eq!(output, &GREETING[..4]);
        assert_eq!(calls, 2);
    }
}
