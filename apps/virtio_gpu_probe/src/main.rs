#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(any(
    target_os = "none",
    test,
    all(target_arch = "wasm32", target_os = "unknown")
))]
mod command;
#[cfg(any(
    target_os = "none",
    test,
    all(target_arch = "wasm32", target_os = "unknown")
))]
mod cursor;
#[cfg(any(
    target_os = "none",
    test,
    all(target_arch = "wasm32", target_os = "unknown")
))]
mod driver;
#[cfg(any(
    target_os = "none",
    test,
    all(target_arch = "wasm32", target_os = "unknown")
))]
mod negative;
#[cfg(any(
    target_os = "none",
    test,
    all(target_arch = "wasm32", target_os = "unknown")
))]
mod scanout;
#[cfg(any(
    target_os = "none",
    test,
    all(target_arch = "wasm32", target_os = "unknown")
))]
mod stage_wait;

/// Exact-image non-root GPU receiver. Mapped mode prepares/publishes one
/// command while parent-owned BME is off, and notifies once after its actual
/// ARMED stage. Notification is not itself proof of the DMA start time.
#[cfg(any(target_os = "none", all(target_arch = "wasm32", target_os = "unknown")))]
mod guest {
    #[cfg(target_os = "none")]
    use core::alloc::{GlobalAlloc, Layout};
    use libos_common::virtio::gpu_probe::{self as data, ExecutionDataV3};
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
    struct NativeIo {
        common: u64,
    }
    struct NativeStageWait {
        command: super::command::Command<NativeIo>,
        projection: u64,
    }
    impl super::stage_wait::Io for NativeStageWait {
        fn observed_armed(
            &mut self,
            data: &ExecutionDataV3,
            nonce: u64,
            guard: u64,
            child_deadline: u64,
        ) -> Result<(), super::stage_wait::Error> {
            if data.mode == abi::gpu_arm::Mode::NegativeFaultClose {
                self.command
                    .publish_negative_after_arm(guard, child_deadline)
                    .map_err(|_| super::stage_wait::Error::Snapshot)?;
                write(
                    &data::observation::NegativeAttempt {
                        pid: data.pid,
                        trace: data.spawn_trace,
                        seq: data.spawn_seq,
                        nonce,
                        projection: self.projection,
                        guard,
                    }
                    .encode(),
                ); // Attempt data only; parent actual fault is mandatory.
            }
            if data.mode.has_mapped_command() {
                let now = super::driver::Io::now_ms(&mut self.command.io)
                    .map_err(|_| super::stage_wait::Error::Clock)?;
                let deadline = now
                    .checked_add(8000)
                    .ok_or(super::stage_wait::Error::Clock)?
                    .min(child_deadline);
                let record = self
                    .command
                    .after_actual_arm(nonce, self.projection, deadline)
                    .map_err(|_| super::stage_wait::Error::Snapshot)?;
                write(&record.encode());
                if data.mode.has_scanout() {
                    let scanout = self
                        .command
                        .after_mapped_display_info(nonce, self.projection, deadline)
                        .map_err(|_| super::stage_wait::Error::Snapshot)?;
                    write(&scanout.encode());
                }
            }
            Ok(())
        }
        fn now_ms(&mut self) -> Result<u64, super::stage_wait::Error> {
            super::driver::Io::now_ms(&mut NativeIo { common: 0 })
                .map_err(|_| super::stage_wait::Error::Clock)
        }
        fn snapshot(&mut self) -> (u64, [u64; data::stage::WORDS], u64) {
            let page = unsafe {
                &*(data::stage::CHILD_VA
                    as *const [core::sync::atomic::AtomicU64; data::stage::WORDS])
            };
            super::stage_wait::snapshot_atomic(page)
        }
        fn park_ms(&mut self, ms: u64) -> Result<(), super::stage_wait::Error> {
            #[repr(C)]
            struct Timespec {
                sec: i64,
                nsec: i64,
            }
            let ts = Timespec {
                sec: 0,
                nsec: (ms * 1_000_000) as i64,
            };
            #[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
            const SLEEP: usize = 101;
            #[cfg(target_arch = "x86_64")]
            const SLEEP: usize = 35;
            let status =
                unsafe { kagiroi_rt::sys::raw_syscall3(SLEEP, &ts as *const _ as usize, 0, 0) };
            if status == 0 {
                Ok(())
            } else {
                Err(super::stage_wait::Error::Park)
            }
        }
        fn query_projection(&mut self, generation: u64) -> isize {
            let mut descriptor = abi::endpoint_mmio::Descriptor::default();
            unsafe {
                kagiroi_rt::sys::raw_syscall3(
                    abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                    abi::endpoint_mmio::QUERY_SELF,
                    generation as usize,
                    &mut descriptor as *mut _ as usize,
                )
            }
        }
    }
    impl super::driver::Io for NativeIo {
        fn read8(&mut self, o: u64) -> u8 {
            unsafe { core::ptr::read_volatile((self.common + o) as *const u8) }
        }
        fn read16(&mut self, o: u64) -> u16 {
            unsafe { core::ptr::read_volatile((self.common + o) as *const u16) }
        }
        fn read32(&mut self, o: u64) -> u32 {
            unsafe { core::ptr::read_volatile((self.common + o) as *const u32) }
        }
        fn write8(&mut self, o: u64, v: u8) {
            unsafe { core::ptr::write_volatile((self.common + o) as *mut u8, v) }
        }
        fn write16(&mut self, o: u64, v: u16) {
            unsafe { core::ptr::write_volatile((self.common + o) as *mut u16, v) }
        }
        fn write32(&mut self, o: u64, v: u32) {
            unsafe { core::ptr::write_volatile((self.common + o) as *mut u32, v) }
        }
        fn clear_ram(&mut self, o: u64, len: u64) {
            for n in (0..len).step_by(8) {
                unsafe { core::ptr::write_volatile((data::RAM_VA + o + n) as *mut u64, 0) };
            }
        }
        fn barrier(&mut self) {
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst)
        }
        fn now_ms(&mut self) -> Result<u64, super::driver::Error> {
            #[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
            const CLOCK: usize = 113;
            #[cfg(target_arch = "x86_64")]
            const CLOCK: usize = 228;
            let mut ts = [0i64; 2];
            let status =
                unsafe { kagiroi_rt::sys::raw_syscall3(CLOCK, 1, ts.as_mut_ptr() as usize, 0) };
            if status != 0 || ts[0] < 0 || !(0..1_000_000_000).contains(&ts[1]) {
                return Err(super::driver::Error::Clock);
            }
            (ts[0] as u64)
                .checked_mul(1000)
                .and_then(|secs| secs.checked_add(ts[1] as u64 / 1_000_000))
                .ok_or(super::driver::Error::Clock)
        }
    }
    impl super::command::Io for NativeIo {
        fn ram_read8(&mut self, offset: u64) -> u8 {
            unsafe { core::ptr::read_volatile((data::RAM_VA + offset) as *const u8) }
        }
        fn ram_write8(&mut self, offset: u64, value: u8) {
            unsafe { core::ptr::write_volatile((data::RAM_VA + offset) as *mut u8, value) }
        }
        fn notify16(&mut self, offset: u64, value: u16) {
            unsafe { core::ptr::write_volatile((data::MMIO_VA + offset) as *mut u16, value) }
        }
        fn park_ms(&mut self, ms: u64) -> Result<(), ()> {
            #[repr(C)]
            struct Timespec {
                sec: i64,
                nsec: i64,
            }
            let ts = Timespec {
                sec: 0,
                nsec: (ms * 1000000) as i64,
            };
            #[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
            const SLEEP: usize = 101;
            #[cfg(target_arch = "x86_64")]
            const SLEEP: usize = 35;
            let status =
                unsafe { kagiroi_rt::sys::raw_syscall3(SLEEP, &ts as *const _ as usize, 0, 0) };
            if status == 0 { Ok(()) } else { Err(()) }
        }
    }
    fn exit(status: i32) -> ! {
        #[cfg(target_arch = "aarch64")]
        const EXIT: usize = 93;
        #[cfg(any(target_arch = "x86_64", target_arch = "wasm32"))]
        const EXIT: usize = abi::syscall::SYS_EXIT;
        unsafe {
            kagiroi_rt::sys::raw_syscall3(EXIT, status as usize, 0, 0);
        }
        loop {
            core::hint::spin_loop();
        }
    }
    fn write(bytes: &[u8]) {
        let mut remaining = bytes;
        while !remaining.is_empty() {
            match linux_compat::sys_write(1, remaining.as_ptr(), remaining.len()) {
                Ok(n) if n > 0 && n <= remaining.len() => remaining = &remaining[n..],
                _ => exit(2),
            }
        }
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn _start(_: *const u8) -> ! {
        let Ok(pid) = linux_compat::sys_getpid() else {
            exit(1)
        };
        let mut descriptor = abi::endpoint_mmio::Descriptor::default();
        let status = unsafe {
            kagiroi_rt::sys::raw_syscall3(
                abi::syscall::SYS_EXO_ENDPOINT_MMIO_V1,
                abi::endpoint_mmio::QUERY_SELF,
                0,
                &mut descriptor as *mut abi::endpoint_mmio::Descriptor as usize,
            )
        };
        if status != 0 || !descriptor.canonical() || descriptor.permissions != 3 {
            exit(1)
        }
        let mut bytes = [0u8; data::BYTE_LEN];
        for (offset, byte) in bytes.iter_mut().enumerate() {
            *byte =
                unsafe { core::ptr::read_volatile((data::CONFIG_VA + offset as u64) as *const u8) };
        }
        let Some(config) = ExecutionDataV3::decode(&bytes) else {
            exit(1)
        };
        if !config.matches_self(pid, &descriptor) {
            exit(1)
        }
        let mut device = super::driver::Device::new(NativeIo {
            common: data::MMIO_VA + u64::from(config.common),
        });
        let prepared = match device.prepare(&config) {
            Ok(prepared) => prepared,
            Err(error) => {
                write(&data::control::PreparationFailureV1::from_data(&config, error).encode());
                exit(4)
            }
        };
        // Actual self descriptor + common feature readback. No copied config
        // is reported as GPU behavior, and no bit grants DMA/acceptance.
        let report = data::control::ReadyV1 {
            pid,
            endpoint: descriptor.endpoint,
            endpoint_resource: descriptor.endpoint_resource,
            projection_generation: descriptor.generation,
            endpoint_incarnation: descriptor.endpoint_incarnation,
            address_space_incarnation: descriptor.address_space_incarnation,
            offered: prepared.offered,
            config_generation: prepared.config_generation,
            ram_mapping_generation: prepared.ram_mapping_generation,
            notify_offsets: [
                prepared.queues[0].notify_offset,
                prepared.queues[1].notify_offset,
            ],
            queue_iovas: [
                config.ram_iova + prepared.queues[0].ram_offset,
                config.ram_iova + prepared.queues[1].ram_offset,
            ],
        };
        if !report.matches(&config) {
            exit(4)
        }
        let Ok(io) = device.into_ready_io() else {
            exit(4)
        };
        let mut command = super::command::Command::new(io, config, prepared);
        if config.mode.has_mapped_command() && command.prepare_before_fence().is_err() {
            exit(4);
        }
        write(&report.encode());
        let mut wait = NativeStageWait {
            command,
            projection: descriptor.generation,
        };
        let Ok(closed) =
            super::stage_wait::wait_for_close(&mut wait, &config, descriptor.generation)
        else {
            exit(6)
        };
        write(&closed.encode());
        // This exit means CPU close observation only, never GPU/DMA success.
        exit(0);
    }
    #[cfg(target_os = "none")]
    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
        exit(3)
    }
}
#[cfg(not(target_os = "none"))]
fn main() {}
