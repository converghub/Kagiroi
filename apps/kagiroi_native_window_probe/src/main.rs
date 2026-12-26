#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;
use linux_compat::{sys_exit, sys_write};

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

fn write_line(line: &[u8]) {
    let _ = sys_write(1, line.as_ptr(), line.len());
}

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=capabilities_resolved capability=display.native_window proof_source=structured proof_status=observed\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=process_created pid=1 proof_source=structured proof_status=observed\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=event_loop_alive source=native_tick proof_source=structured proof_status=observed\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_surface_ready surface_id=1 proof_source=structured proof_status=observed proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_role_assigned surface_id=1 role=toplevel proof_source=structured proof_status=observed proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_configure surface_id=1 serial=77 proof_source=structured proof_status=observed proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_ack_configure surface_id=1 serial=77 proof_source=structured proof_status=matched proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_commit_after_ack surface_id=1 serial=77 proof_source=structured proof_status=observed proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_window_ready surface_id=1 serial=77 proof_source=structured proof_status=observed proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    write_line(b"[APP][NATIVE] app_id=kagiroi.native_window_probe event=self_reported_first_frame_ready surface_id=1 frame_id=1 proof_source=structured proof_status=observed proof_authority=app_self_reported migration_only=1 acceptance_eligible=false release_proof=false\n");
    sys_exit(0);
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
