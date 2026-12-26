#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(any(target_os = "none", all(target_arch = "wasm32", target_os = "unknown")))]
mod guest {
    use abi::endpoint_mmio::{self as wire, CpuReadObservationV1, Descriptor};
    #[cfg(target_os = "none")]
    use core::alloc::{GlobalAlloc, Layout};
    #[cfg(target_os = "none")]
    struct NoAlloc;
    #[cfg(target_os = "none")]
    unsafe impl GlobalAlloc for NoAlloc {
        unsafe fn alloc(&self, _: Layout) -> *mut u8 {
            core::ptr::null_mut()
        }
        unsafe fn dealloc(&self, _: *mut u8, _: Layout) {}
    }
    #[cfg(target_os = "none")]
    #[global_allocator]
    static ALLOCATOR: NoAlloc = NoAlloc;

    fn exit(status: i32) -> ! {
        #[cfg(target_arch = "aarch64")]
        const EXIT: usize = 93;
        #[cfg(any(target_arch = "x86_64", target_arch = "wasm32"))]
        const EXIT: usize = abi::syscall::SYS_EXIT;
        unsafe {
            kagiroi_rt::sys::raw_syscall3(EXIT, status as usize, 0, 0);
        }
        // A returned exit is unknown, never permission to reissue or manufacture
        // a terminal. EL0 must not execute privileged WFI in this failure suffix.
        loop {
            core::hint::spin_loop();
        }
    }

    fn observe() -> Option<CpuReadObservationV1> {
        let pid = linux_compat::sys_getpid().ok()?;
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return None;
        }
        let mut descriptor = Descriptor::default();
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                wire::QUERY_SELF,
                0,
                &mut descriptor as *mut Descriptor as usize,
            )
        };
        if status != 0 || !descriptor.canonical() || descriptor.permissions != 1 {
            return None;
        }
        // The receiver uses its Kernel-validated self descriptor. No physical
        // address, root token, or IOMMU capability is reconstructed here.
        let value = unsafe { core::ptr::read_volatile(descriptor.virtual_start as *const u32) };
        Some(CpuReadObservationV1 {
            magic: CpuReadObservationV1::MAGIC,
            version: wire::VERSION,
            size: CpuReadObservationV1::BYTE_LEN as u16,
            pid,
            register_offset: 0,
            descriptor,
            value,
            reserved: 0,
        })
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn _start(_: *const u8) -> ! {
        let Some(observation) = observe() else {
            exit(1);
        };
        write(&observation.encode());
        // Release the EL0 reader while the creator requests the exact writer.
        // This existing Linux parked state is bounded by the same ten seconds.
        if !park_for_unproject() {
            exit(4);
        }
        {
            let mut descriptor = Descriptor::default();
            let status = unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                    wire::QUERY_SELF,
                    observation.descriptor.generation as usize,
                    &mut descriptor as *mut Descriptor as usize,
                )
            };
            if status == -abi::errno::EPERM {
                let removed = wire::UnprojectSelfObservationV1 {
                    magic: wire::UnprojectSelfObservationV1::MAGIC,
                    version: wire::VERSION,
                    size: 24,
                    pid: observation.pid,
                    query_status: status as i32,
                    generation: observation.descriptor.generation,
                };
                write(&removed.encode());
                exit(0);
            }
            exit(5);
        }
    }
    fn write(bytes: &[u8]) {
        let mut remaining = bytes;
        while !remaining.is_empty() {
            match linux_compat::sys_write(1, remaining.as_ptr(), remaining.len()) {
                Ok(count) if count > 0 && count <= remaining.len() => {
                    remaining = &remaining[count..]
                }
                _ => exit(2),
            }
        }
    }
    fn park_for_unproject() -> bool {
        #[repr(C)]
        struct Timespec {
            sec: i64,
            nsec: i64,
        }
        #[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
        const SLEEP: usize = 101;
        #[cfg(target_arch = "x86_64")]
        const SLEEP: usize = 35;
        let ts = Timespec { sec: 10, nsec: 0 };
        let status =
            unsafe { kagiroi_rt::sys::raw_syscall3(SLEEP, &ts as *const Timespec as usize, 0, 0) };
        status == 0
    }
    #[cfg(target_os = "none")]
    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
        exit(3);
    }
}

#[cfg(not(target_os = "none"))]
fn main() {}
