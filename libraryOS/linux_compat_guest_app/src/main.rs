#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(any(target_os = "none", target_arch = "wasm32"), no_main)]
#![cfg_attr(target_os = "none", feature(alloc_error_handler))]

#[cfg(any(target_os = "none", target_arch = "wasm32"))]
extern crate alloc;

#[cfg(target_os = "none")]
use core::alloc::Layout;
#[cfg(target_os = "none")]
use core::panic::PanicInfo;
#[cfg(target_os = "none")]
use linux_compat::server::{LinuxCompatServer, LinuxCompatServerConfig};
#[cfg(target_os = "none")]
#[path = "diagnostic.rs"]
mod guest_failure_diagnostic;

// Both links compile this same entry. Only the kernel's primary _start
// performs admission; the companion exports a single round of service.
#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
mod paired {
    #[cfg(any(
        not(debug_assertions),
        feature = "self-build-workspace",
        feature = "codex-guest-image"
    ))]
    compile_error!("resident pair requires the isolated development profile");

    #[cfg(not(feature = "resident-peer"))]
    libos_common::resident_entry!(primary, linux_compat::server::resident_turn);
    #[cfg(feature = "resident-peer")]
    libos_common::resident_entry!(secondary, linux_compat::server::resident_turn);
}

// Process-image replacement retains an immutable main ELF plus its interpreter.
// The seed Cargo is over 38 MiB. Use the bounded native-service window and
// map only the pages actually admitted by the existing Kernel page allocator.
#[cfg(all(
    target_os = "none",
    not(any(feature = "self-build-workspace", feature = "codex-guest-image"))
))]
#[cfg_attr(
    feature = "resident-images",
    unsafe(export_name = "KAGIROI_LINUX_COMPAT_ALLOCATOR")
)]
#[global_allocator]
static ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::NATIVE_SERVICE_HEAP_MAX },
> = kagiroi_rt::service_heap::NativeServiceHeap::new();

#[cfg(all(target_os = "none", feature = "codex-guest-image"))]
#[global_allocator]
#[cfg(not(feature = "dawn-browser-image"))]
static ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::CODEX_SERVICE_HEAP_BYTES },
    { kagiroi_rt::service_heap::BUILD_SERVICE_HEAP_BASE },
> = kagiroi_rt::service_heap::NativeServiceHeap::new();

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "dawn-browser-image"
))]
#[global_allocator]
static ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::BROWSER_SERVICE_HEAP_BYTES },
    { kagiroi_rt::service_heap::BROWSER_SERVICE_HEAP_BASE },
> = kagiroi_rt::service_heap::NativeServiceHeap::new();

#[cfg(all(
    target_os = "none",
    feature = "self-build-workspace",
    not(feature = "codex-guest-image")
))]
#[global_allocator]
static ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::BUILD_SERVICE_HEAP_BYTES },
    { kagiroi_rt::service_heap::BUILD_SERVICE_HEAP_BASE },
> = kagiroi_rt::service_heap::NativeServiceHeap::new();

#[cfg(target_os = "none")]
fn write_stderr(message: &[u8]) {
    // This resident image enters the native Kagiroi ABI, including before
    // the Linux personality's forwarding service has been bound.
    let _ = kagiroi_rt::io::write(2, message);
}

#[cfg(target_os = "none")]
#[alloc_error_handler]
fn alloc_error_handler(_layout: Layout) -> ! {
    write_stderr(b"[LINUX_COMPAT_GUEST] allocation failure\n");
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic_handler(_info: &PanicInfo) -> ! {
    write_stderr(b"[LINUX_COMPAT_GUEST] panic\n");
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    if ALLOCATOR.initialize().is_err() {
        write_stderr(b"[LINUX_COMPAT_GUEST] native service heap unavailable\n");
        loop {
            core::hint::spin_loop();
        }
    }
    let pid = kagiroi_rt::process::getpid().unwrap_or_else(|_| {
        write_stderr(b"[LINUX_COMPAT_GUEST] getpid failed\n");
        loop {
            core::hint::spin_loop();
        }
    });
    let server =
        LinuxCompatServer::new_with_execution_lifecycle(pid, LinuxCompatServerConfig::default())
            .unwrap_or_else(|_| {
                write_stderr(
                    b"[LINUX_COMPAT_GUEST] lifecycle transport unavailable before activation\n",
                );
                loop {
                    core::hint::spin_loop();
                }
            });
    // `/opt/kagiroi/pkg` (read only): IOOS reads the package store image
    // through the window LinuxCompat receives with the /home pages.
    linux_compat::workspace_client::install_store_mount(ioos::pkg_mount::shared_backend);
    // exec whose image the server builds (the browser's network service):
    // IOOS's loader on the owner's unpublished image.
    linux_compat::workspace_client::install_image_builder(
        ioos::process_image_replacement::build_server_image,
    );
    // serve_loop drives the protected descriptor/ACK admission before receive.
    // Bridge control belongs to the verified Orchestrator directory owner.
    if let Err(error) = server.serve_loop() {
        write_stderr(b"[LINUX_COMPAT_GUEST] serve loop failed\n");
        let data = server.terminal_failure_diagnostic();
        // One diagnostic observation of the original terminal state. Keep
        // the fail-hold below unchanged even if formatting/output fails.
        if let Ok(detail) = guest_failure_diagnostic::format_terminal_detail(
            data[0],
            server.workspace_transport_errno(),
            server.lifecycle_call_diagnostic(),
            None,
        ) {
            write_stderr(detail.as_bytes());
        }
        if let Ok(line) = guest_failure_diagnostic::format_failure(error as i64, data) {
            write_stderr(line.as_bytes());
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("2:","yield","b 2b",in("x0")u64::from_le_bytes(*b"LCFAIL01"),in("x1")error as i64 as u64,in("x2")data[0],in("x3")data[1],in("x4")data[2],in("x5")data[3],in("x6")data[4],options(noreturn));
        }
        #[cfg(not(target_arch = "aarch64"))]
        loop {
            core::hint::black_box((error, data));
            core::hint::spin_loop();
        }
    }
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(any(target_os = "none", target_arch = "wasm32")))]
fn main() {}

#[cfg(target_arch = "wasm32")]
include!("browser/rootfs.rs");
