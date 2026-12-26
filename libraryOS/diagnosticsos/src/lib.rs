#![cfg_attr(not(test), no_std)]
#![feature(alloc_error_handler)]

// `input-bootstrap-export` hands the single initial export to DiagnosticsOS
// for the fixed Mac graphics and GIO diagnostic profiles only. The plain
// input-bootstrap profile was retired with the dedicated input VM capture,
// which now observes the standard build from outside (Display export).
#[cfg(all(
    feature = "input-bootstrap-export",
    not(any(feature = "mac-graphics-workload", feature = "gio-proxy-diagnostic"))
))]
compile_error!(
    "input-bootstrap-export requires mac-graphics-workload or gio-proxy-diagnostic; the plain input bootstrap profile is retired"
);

#[cfg(any(
    test,
    all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    )
))]
mod resident_control;

pub mod causal_graph;
#[cfg(any(test, feature = "input-bootstrap-export"))]
mod input_bootstrap_export;
#[cfg(any(test, target_arch = "aarch64"))]
mod input_receiver;
pub mod klog3;
pub mod klog3_xchan;
pub mod provenance;
pub mod trace_event;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod telemetry;

cfg_if::cfg_if! {
    if #[cfg(target_arch = "x86_64")] {
        #[cfg(test)]
        extern crate std;

        mod remote_ops;
        mod runtime;
        mod serial;

        use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

        use kagiroi_rt::wait::{cooperate as sched_cooperate, wait as wait_for};
        use libos_common::cap::Perm;
        use libos_common::bootinfo::{BootInfo, BOOTINFO_UVA};
        use libos_common::diagnostics;
        use libos_common::spawn_policy;
        use libos_common::log_ring;
        use libos_common::task::WaitSet;
        use kagiroi_compat_rt as lc;
        use abi::bootchk::BootchkOk;

        use crate::remote_ops::security_floor_report_v1;
        use crate::serial::{serial_println, write_bytes_filtered};
        use crate::telemetry::{TelemetryProducer, TelemetryStream, TELEMETRY_PROC_ENTRIES};

        const DISPLAYOS_PID: u32 = spawn_policy::DISPLAYOS_PID;

        static STARTED: AtomicBool = AtomicBool::new(false);
        static SAMPLE: AtomicU64 = AtomicU64::new(0);
        static BOOTCHK_LOGGED: AtomicBool = AtomicBool::new(false);
        const LOG_MESH_DRAIN_RECORDS_PER_POLL: usize = 256;

        struct LogMeshConsumer {
            mapped: bool,
            base_uva: usize,
            log_count: u32,
            binary_drop: u32,
            slog_drop: u32,
        }

        impl LogMeshConsumer {
            fn new() -> Self {
                Self {
                    mapped: false,
                    base_uva: log_ring::LOG_RING_BASE_UVA,
                    log_count: 0,
                    binary_drop: 0,
                    slog_drop: 0,
                }
            }

            fn ensure_mapped(&mut self, boot_info: &BootInfo) -> libos_common::Result<()> {
                if self.mapped {
                    return Ok(());
                }
                let caps =
                    unsafe { log_ring::select_ring_caps_from_bootinfo(boot_info as *const _) }?;
                for (idx, cap) in caps.iter().enumerate() {
                    let vaddr = self.base_uva + idx * log_ring::LOG_RING_PAGE_SIZE;
                    // Map the exact delegated token; ownership remains with the allocator.
                    lc::exo_page_map_rootless(cap, vaddr, Perm::R | Perm::W)?;
                }
                self.mapped = true;
                serial_println!(
                    "[DIAG][log] mesh mapped pages={}",
                    log_ring::LOG_RING_PAGE_COUNT
                );
                Ok(())
            }

            fn drain(&mut self) {
                if !self.mapped || !log_ring::ring_ready(self.base_uva) {
                    return;
                }
                let mut buf = [0u8; 1024];
                for _ in 0..LOG_MESH_DRAIN_RECORDS_PER_POLL {
                    match log_ring::pop_record(self.base_uva, &mut buf) {
                        Ok(len) => {
                            self.handle_record(&buf[..len]);
                        }
                        Err(log_ring::LogRingError::Empty) => break,
                        Err(log_ring::LogRingError::TooLarge) => {
                            self.slog_drop = self.slog_drop.saturating_add(1);
                            if self.should_log(self.slog_drop) {
                                serial_println!("[DIAG][log] record too large; dropped");
                            }
                        }
                        Err(_) => break,
                    }
                }
            }

            fn handle_record(&mut self, bytes: &[u8]) {
                if let Some(parsed) = parse_slog(bytes) {
                    if payload_looks_text(parsed.payload) {
                        write_payload_line(parsed.payload);
                        return;
                    }
                    let ticket = self.slog_drop.saturating_add(1);
                    self.slog_drop = ticket;
                    if self.should_log(ticket) {
                        serial_println!(
                            "[DIAG][log] slog facility={} level={} len={} flags=0x{:02x} seq={:?}",
                            parsed.facility,
                            parsed.level,
                            parsed.payload.len(),
                            parsed.flags,
                            parsed.seq
                        );
                    }
                    return;
                }
                if record_looks_text(bytes) {
                    write_payload_line(bytes);
                    return;
                }
                let ticket = self.binary_drop.saturating_add(1);
                self.binary_drop = ticket;
                if self.should_log(ticket) {
                    serial_println!("[DIAG][log] binary record dropped len={}", bytes.len());
                }
            }

            fn should_log(&mut self, ticket: u32) -> bool {
                let c = self.log_count;
                self.log_count = self.log_count.saturating_add(1);
                ticket < 8 || ticket.is_power_of_two() || c < 8 || c.is_power_of_two()
            }
        }

        struct ParsedSlog<'a> {
            facility: u16,
            level: u8,
            flags: u8,
            seq: Option<u64>,
            payload: &'a [u8],
        }

        fn parse_slog(record: &[u8]) -> Option<ParsedSlog<'_>> {
            use abi::slog::{HeaderV1, HeaderV2, MAGIC, VERSION_1, VERSION_2};
            if record.len() < 6 {
                return None;
            }
            let magic = u32::from_le_bytes([record[0], record[1], record[2], record[3]]);
            if magic != MAGIC {
                return None;
            }
            let version = u16::from_le_bytes([record[4], record[5]]);
            match version {
                VERSION_1 => {
                    if record.len() < core::mem::size_of::<HeaderV1>() {
                        return None;
                    }
                    let mut hdr = HeaderV1 {
                        magic: 0,
                        version: 0,
                        facility: 0,
                        level: 0,
                        reserved: 0,
                        ts_tsc: 0,
                        payload_len: 0,
                    };
                    let hsz = core::mem::size_of::<HeaderV1>();
                    let hb = &record[..hsz];
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            hb.as_ptr(),
                            &mut hdr as *mut _ as *mut u8,
                            hb.len(),
                        );
                    }
                    if hdr.magic != MAGIC || hdr.version != VERSION_1 {
                        return None;
                    }
                    let plen = hdr.payload_len as usize;
                    if hsz + plen != record.len() {
                        return None;
                    }
                    Some(ParsedSlog {
                        facility: hdr.facility,
                        level: hdr.level,
                        flags: 0,
                        seq: None,
                        payload: &record[hsz..hsz + plen],
                    })
                }
                VERSION_2 => {
                    if record.len() < core::mem::size_of::<HeaderV2>() {
                        return None;
                    }
                    let mut hdr = HeaderV2 {
                        magic: 0,
                        version: 0,
                        facility: 0,
                        level: 0,
                        flags: 0,
                        reserved: 0,
                        ts_tsc: 0,
                        seq: 0,
                        payload_len: 0,
                    };
                    let hsz = core::mem::size_of::<HeaderV2>();
                    let hb = &record[..hsz];
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            hb.as_ptr(),
                            &mut hdr as *mut _ as *mut u8,
                            hb.len(),
                        );
                    }
                    if hdr.magic != MAGIC || hdr.version != VERSION_2 {
                        return None;
                    }
                    let plen = hdr.payload_len as usize;
                    if hsz + plen != record.len() {
                        return None;
                    }
                    Some(ParsedSlog {
                        facility: hdr.facility,
                        level: hdr.level,
                        flags: hdr.flags,
                        seq: Some(hdr.seq),
                        payload: &record[hsz..hsz + plen],
                    })
                }
                _ => None,
            }
        }

        fn record_looks_text(bytes: &[u8]) -> bool {
            for &b in bytes {
                match b {
                    0x00 => return false,
                    0x08 => {}
                    b'\n' | b'\r' | b'\t' => {}
                    0x1B => {}
                    0x20..=0x7E => {}
                    _ => {
                        if b < 0x20 {
                            return false;
                        }
                    }
                }
            }
            true
        }

        fn payload_looks_text(payload: &[u8]) -> bool {
            record_looks_text(payload)
        }

        fn write_payload_line(payload: &[u8]) {
            write_bytes_filtered(payload);
            if !payload.ends_with(b"\n") {
                write_bytes_filtered(b"\n");
            }
        }

        /// エントリーポイント
        pub fn entry_main() -> ! {
            runtime::init_heap();
            if STARTED
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                serial_println!("[DIAG] diagnosticsos start");
            }

            let boot_info_ptr = BOOTINFO_UVA as *const BootInfo;
            let boot_info = unsafe { BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) }
                .filter(|boot_info| boot_info.is_valid_tlv());
            if boot_info.is_none() {
                serial_println!("[DIAG] BootInfo unavailable; halt");
                loop {
                    wait_for(WaitSet::TIMER0);
                }
            }
            let boot_info = boot_info.unwrap();
            serial_println!("[DIAG][FS] storage shm queue boot init skipped (lazy)");
            if let Err(err) = libos_common::fs::apply_bootinfo_mounts(boot_info) {
                serial_println!("[DIAG][FS] bootinfo mounts err={:?}", err);
            }

            let mut producer = TelemetryProducer::new();
            let mut stream = TelemetryStream::new();
            let mut log_mesh = LogMeshConsumer::new();
            let _remote_ops_security_floor = security_floor_report_v1();

            loop {
                if let Err(err) = producer.ensure_mapped(boot_info) {
                    serial_println!("[DIAG][telemetry] ring map err={:?}", err);
                    wait_for(WaitSet::TIMER0);
                    continue;
                }
                if !cfg!(feature="input-bootstrap-export") && let Err(err) = log_mesh.ensure_mapped(boot_info) {
                    if stream.log_err() {
                        serial_println!("[DIAG][log] mesh map err={:?}", err);
                    }
                }
                // log mesh の取りこぼしを防ぐため、telemetry emit 可否に関係なく毎ループ drain する。
                if !cfg!(feature="input-bootstrap-export"){log_mesh.drain();}
                if !producer.ensure_ready() {
                    if producer.should_log_ready_wait() {
                        serial_println!(
                            "[DIAG][telemetry] ring wait mapped={} ready=false streak={} version={}",
                            producer.mapped() as u8,
                            producer.ready_wait_streak(),
                            producer.ring_version_label()
                        );
                    }
                    wait_for(WaitSet::TIMER0);
                    continue;
                }
                if BOOTCHK_LOGGED
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    serial_println!(
                        "{}",
                        BootchkOk {
                            phase: "libos-early",
                            mask: abi::bootchk::BOOTCHK_MASK_RING
                                | abi::bootchk::BOOTCHK_MASK_LIBOS
                        }
                    );
                }
                producer.load_doorbell();

                let sample = SAMPLE.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                if !stream.should_poll(sample) {
                    sched_cooperate(Some(DISPLAYOS_PID), producer.wait_hint());
                    continue;
                }
                stream.arm_next(sample);
                if stream.in_backoff(sample) {
                    sched_cooperate(Some(DISPLAYOS_PID), producer.wait_hint());
                    continue;
                }

                let summary = match diagnostics::collect_telemetry_summary(TELEMETRY_PROC_ENTRIES) {
                    Ok(summary) => summary,
                    Err(err) => {
                        if stream.log_err() {
                            serial_println!("[DIAG] telemetry snapshot err={:?}", err);
                        }
                        stream.backoff(sample);
                        sched_cooperate(Some(DISPLAYOS_PID), producer.wait_hint());
                        continue;
                    }
                };
                let ticks = summary.telemetry.scheduler_ticks;
                if !stream.should_emit(ticks, None) {
                    sched_cooperate(Some(DISPLAYOS_PID), producer.wait_hint());
                    continue;
                }
                stream.record_emit(ticks, None);

                if let Err(err) = producer.emit_summary(summary, None) {
                    if stream.log_err() {
                        serial_println!("[DIAG][telemetry] ring emit err={:?}", err);
                    }
                    stream.backoff(sample);
                } else if stream.log_ok() {
                    serial_println!("[DIAG][telemetry] ring emit ok ticks={}", ticks);
                }

                sched_cooperate(Some(DISPLAYOS_PID), producer.wait_hint());
            }
        }

        #[cfg(all(not(test), target_os = "none"))]
        #[alloc_error_handler]
        fn alloc_error_handler(layout: core::alloc::Layout) -> ! {
            runtime::handle_alloc_error(layout)
        }

        #[cfg(all(not(test), target_os = "none"))]
        #[panic_handler]
        fn panic_handler(info: &core::panic::PanicInfo) -> ! {
            runtime::handle_panic(info)
        }
    } else if #[cfg(target_arch = "aarch64")] {
        #[cfg(test)]
        extern crate std;

        mod remote_ops;
        mod runtime;
        mod serial;

        use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

        use abi::bootchk::BootchkOk;
        use kagiroi_rt::wait::wait as wait_for;
        use libos_common::cap::Perm;
        use libos_common::bootinfo::{BootInfo, BOOTINFO_UVA};
        use libos_common::diagnostics;
        use libos_common::log_ring;
        use libos_common::task::WaitSet;
        use kagiroi_compat_rt as lc;

        use crate::remote_ops::security_floor_report_v1;
        use crate::serial::serial_println;
        use crate::telemetry::{
            TelemetryProducer, TelemetryStream, TELEMETRY_PERIOD_MS, TELEMETRY_PROC_ENTRIES,
        };

        static STARTED: AtomicBool = AtomicBool::new(false);
        static SAMPLE: AtomicU64 = AtomicU64::new(0);
        static BOOTCHK_LOGGED: AtomicBool = AtomicBool::new(false);
        const LOG_MESH_DRAIN_RECORDS_PER_POLL: usize = 256;

        struct LogMeshConsumer {
            mapped: bool,
            base_uva: usize,
            log_count: u32,
            binary_drop: u32,
            slog_drop: u32,
        }

        impl LogMeshConsumer {
            fn new() -> Self {
                Self {
                    mapped: false,
                    base_uva: log_ring::LOG_RING_BASE_UVA,
                    log_count: 0,
                    binary_drop: 0,
                    slog_drop: 0,
                }
            }

            fn ensure_mapped(&mut self, boot_info: &BootInfo) -> libos_common::Result<()> {
                if self.mapped {
                    return Ok(());
                }
                let caps =
                    unsafe { log_ring::select_ring_caps_from_bootinfo(boot_info as *const _) }?;
                for (idx, cap) in caps.iter().enumerate() {
                    let vaddr = self.base_uva + idx * log_ring::LOG_RING_PAGE_SIZE;
                    // Map the exact delegated token; ownership remains with the allocator.
                    lc::exo_page_map_rootless(cap, vaddr, Perm::R | Perm::W)?;
                }
                self.mapped = true;
                serial_println!(
                    "[DIAG][log] mesh mapped pages={}",
                    log_ring::LOG_RING_PAGE_COUNT
                );
                Ok(())
            }

            fn drain(&mut self) {
                if !self.mapped || !log_ring::ring_ready(self.base_uva) {
                    return;
                }
                let mut buf = [0u8; 1024];
                for _ in 0..LOG_MESH_DRAIN_RECORDS_PER_POLL {
                    match log_ring::pop_record(self.base_uva, &mut buf) {
                        Ok(len) => {
                            self.handle_record(&buf[..len]);
                        }
                        Err(log_ring::LogRingError::Empty) => break,
                        Err(log_ring::LogRingError::TooLarge) => {
                            self.slog_drop = self.slog_drop.saturating_add(1);
                            if self.should_log(self.slog_drop) {
                                serial_println!("[DIAG][log] record too large; dropped");
                            }
                        }
                        Err(_) => break,
                    }
                }
            }

            fn handle_record(&mut self, bytes: &[u8]) {
                if let Some(parsed) = parse_slog(bytes) {
                    if payload_looks_text(parsed.payload) {
                        return;
                    }
                    let ticket = self.slog_drop.saturating_add(1);
                    self.slog_drop = ticket;
                    if self.should_log(ticket) {
                        serial_println!(
                            "[DIAG][log] slog facility={} level={} len={} flags=0x{:02x} seq={:?}",
                            parsed.facility,
                            parsed.level,
                            parsed.payload.len(),
                            parsed.flags,
                            parsed.seq
                        );
                    }
                    return;
                }
                if record_looks_text(bytes) {
                    return;
                }
                let ticket = self.binary_drop.saturating_add(1);
                self.binary_drop = ticket;
                if self.should_log(ticket) {
                    serial_println!("[DIAG][log] binary record dropped len={}", bytes.len());
                }
            }

            fn should_log(&mut self, ticket: u32) -> bool {
                let c = self.log_count;
                self.log_count = self.log_count.saturating_add(1);
                ticket < 8 || ticket.is_power_of_two() || c < 8 || c.is_power_of_two()
            }
        }

        struct ParsedSlog<'a> {
            facility: u16,
            level: u8,
            flags: u8,
            seq: Option<u64>,
            payload: &'a [u8],
        }

        fn parse_slog(record: &[u8]) -> Option<ParsedSlog<'_>> {
            use abi::slog::{HeaderV1, HeaderV2, MAGIC, VERSION_1, VERSION_2};
            if record.len() < 6 {
                return None;
            }
            let magic = u32::from_le_bytes([record[0], record[1], record[2], record[3]]);
            if magic != MAGIC {
                return None;
            }
            let version = u16::from_le_bytes([record[4], record[5]]);
            match version {
                VERSION_1 => {
                    if record.len() < core::mem::size_of::<HeaderV1>() {
                        return None;
                    }
                    let mut hdr = HeaderV1 {
                        magic: 0,
                        version: 0,
                        facility: 0,
                        level: 0,
                        reserved: 0,
                        ts_tsc: 0,
                        payload_len: 0,
                    };
                    let hsz = core::mem::size_of::<HeaderV1>();
                    let hb = &record[..hsz];
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            hb.as_ptr(),
                            &mut hdr as *mut _ as *mut u8,
                            hb.len(),
                        );
                    }
                    if hdr.magic != MAGIC || hdr.version != VERSION_1 {
                        return None;
                    }
                    let plen = hdr.payload_len as usize;
                    if hsz + plen != record.len() {
                        return None;
                    }
                    Some(ParsedSlog {
                        facility: hdr.facility,
                        level: hdr.level,
                        flags: 0,
                        seq: None,
                        payload: &record[hsz..hsz + plen],
                    })
                }
                VERSION_2 => {
                    if record.len() < core::mem::size_of::<HeaderV2>() {
                        return None;
                    }
                    let mut hdr = HeaderV2 {
                        magic: 0,
                        version: 0,
                        facility: 0,
                        level: 0,
                        flags: 0,
                        reserved: 0,
                        ts_tsc: 0,
                        seq: 0,
                        payload_len: 0,
                    };
                    let hsz = core::mem::size_of::<HeaderV2>();
                    let hb = &record[..hsz];
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            hb.as_ptr(),
                            &mut hdr as *mut _ as *mut u8,
                            hb.len(),
                        );
                    }
                    if hdr.magic != MAGIC || hdr.version != VERSION_2 {
                        return None;
                    }
                    let plen = hdr.payload_len as usize;
                    if hsz + plen != record.len() {
                        return None;
                    }
                    Some(ParsedSlog {
                        facility: hdr.facility,
                        level: hdr.level,
                        flags: hdr.flags,
                        seq: Some(hdr.seq),
                        payload: &record[hsz..hsz + plen],
                    })
                }
                _ => None,
            }
        }

        fn record_looks_text(record: &[u8]) -> bool {
            #[cfg(all(feature="resident-images",target_os="none"))]
            if libos_common::resident::executing()==2 {
                return crate::resident_control::text_blocks(record);
            }
            scalar_text(record)
        }

        fn scalar_text(record: &[u8]) -> bool {
            if record.is_empty() {
                return false;
            }
            for &b in record {
                match b {
                    b'\n' | b'\r' | b'\t' => {}
                    0x20..=0x7E => {}
                    _ => {
                        if b < 0x20 {
                            return false;
                        }
                    }
                }
            }
            true
        }

        fn payload_looks_text(payload: &[u8]) -> bool {
            record_looks_text(payload)
        }

        #[inline(always)]
        fn diag_waitset(waitset: WaitSet) -> WaitSet {
            let mut waitset = if waitset.is_empty() {
                WaitSet::TIMER0
            } else {
                waitset | WaitSet::TIMER0
            };
            // eventtx doorbell は WAITSET_IPC_STOR へ signal されるため、
            // no-op polling ではなく wake で再開できるようにする。
            waitset |= WaitSet::IPC_STOR;
            waitset
        }

        const TELEMETRY_DEADLINE_WAIT: bool = !cfg!(feature = "input-bootstrap-export");

        // The Root writes the next bootstrap command only after receiving our
        // reply. The mailbox has no doorbell. Poll promptly while commands
        // flow, then back off to the normal telemetry interval when idle.
        fn next_receiver_wait_ms(previous_ms: u64, replied: bool) -> u64 {
            if replied {
                1
            } else {
                previous_ms.saturating_mul(2).min(TELEMETRY_PERIOD_MS)
            }
        }

        #[inline(always)]
        fn diag_wait(waitset: WaitSet, wait_ms: u64) {
            if TELEMETRY_DEADLINE_WAIT {
                let _ = kagiroi_rt::wait::try_wait_completion_timeout(
                    diag_waitset(waitset),
                    Some(wait_ms),
                );
            } else {
                // The observation export has its own next-tick frame service.
                wait_for(diag_waitset(waitset));
            }
        }

        #[test]
        fn command_replies_shorten_the_wait_and_an_idle_mailbox_returns_to_telemetry_pacing() {
            let mut delay = TELEMETRY_PERIOD_MS;
            assert_eq!(next_receiver_wait_ms(delay, false), TELEMETRY_PERIOD_MS);
            for (replied, expected) in [
                (true, 1), (true, 1), (false, 2), (false, 4), (true, 1),
                (false, 2), (false, 4), (false, 8), (false, 16), (false, 32),
                (false, TELEMETRY_PERIOD_MS), (false, TELEMETRY_PERIOD_MS),
            ] {
                delay = next_receiver_wait_ms(delay, replied);
                assert_eq!(delay, expected);
            }
        }

        #[test]
        fn diagnostics_wait_preserves_events_and_can_resume_without_a_ready_ring() {
            for requested in [WaitSet::NONE, WaitSet::EVENTFD, WaitSet::IPC_STOR] {
                let actual = diag_waitset(requested);
                assert!(actual.contains(requested | WaitSet::TIMER0 | WaitSet::IPC_STOR));
                assert!(!actual.contains(WaitSet::CANCEL));
            }
        }

        pub fn entry_main() -> ! {
            runtime::init_heap();
            if STARTED
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                serial_println!("[DIAG] diagnosticsos start");
            }

            let boot_info_ptr = BOOTINFO_UVA as *const BootInfo;
            let boot_info = unsafe { BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) }
                .filter(|boot_info| boot_info.is_valid_tlv());
            if boot_info.is_none() {
                serial_println!("[DIAG] BootInfo unavailable; halt");
                loop {
                    wait_for(WaitSet::TIMER0);
                }
            }
            let boot_info = boot_info.unwrap();
            #[cfg(all(feature="input-bootstrap-export",not(test)))]
            let input_export=match unsafe{crate::input_bootstrap_export::start(boot_info)} {
                Ok(value)=>value,
                Err(_)=>loop{wait_for(WaitSet::TIMER0);},
            };
            // Receiver of the Root's input activation: started whenever its
            // command pages were granted, with or without an observation export.
            #[cfg(not(test))]
            let input_receiver = {
                #[cfg(feature="input-bootstrap-export")]
                let observed = Some(input_export.session());
                #[cfg(not(feature="input-bootstrap-export"))]
                let observed = None;
                if cfg!(feature = "gio-proxy-diagnostic") {
                    // GIO maps only its two peer pages; it has no input receiver.
                    None
                } else {
                    match unsafe { crate::input_receiver::start(boot_info, observed) } {
                        Ok(value) => value,
                        Err(reason) => {
                            serial_println!("[DIAG][input] receiver start failed reason={} role=diagnostic_fallback acceptance_eligible=false", reason);
                            loop{wait_for(WaitSet::TIMER0);}
                        }
                    }
                }
            };
            serial_println!("[DIAG][FS] storage shm queue boot init skipped (lazy)");
            if let Err(err) = libos_common::fs::apply_bootinfo_mounts(boot_info) {
                serial_println!("[DIAG][FS] bootinfo mounts err={:?}", err);
            }

            let _remote_ops_security_floor = security_floor_report_v1();
            let mut service = Runtime {
                producer: TelemetryProducer::new(),
                stream: TelemetryStream::new(),
                log_mesh: LogMeshConsumer::new(),
                #[cfg(not(test))]
                input_receiver,
                #[cfg(not(test))]
                input_receiver_failure_logged: false,
                #[cfg(all(feature="input-bootstrap-export", not(test)))]
                input_export,
                interval: TELEMETRY_PERIOD_MS,
            };
            #[cfg(all(feature="resident-images",target_os="none"))]
            if !libos_common::resident::ready() {
                loop { wait_for(WaitSet::TIMER0); }
            }
            loop {
                #[cfg(all(feature="resident-images",target_os="none"))]
                {
                    let next = service.producer.handoff.secondary();
                    // SAFETY: the initial owner retains all producer, input
                    // and log state until this synchronous iteration returns.
                    if !unsafe {
                        libos_common::resident::invoke(
                            next,
                            core::ptr::from_mut(&mut service).cast(),
                            core::ptr::from_ref(boot_info).cast_mut().cast(),
                        )
                    } {
                        loop { wait_for(WaitSet::TIMER0); }
                    }
                }
                #[cfg(not(all(feature="resident-images",target_os="none")))]
                service.step(boot_info);
            }
        }

        /// # Safety
        /// The dispatcher supplies a unique live Runtime and the process's
        /// sealed BootInfo. The two links use the same library and layout.
        #[cfg(all(feature="resident-images",target_os="none"))]
        pub unsafe fn resident_turn(service:*mut (),boot:*mut ()) {
            // SAFETY: see the sole caller and the reborrow contract above.
            let (service, boot) = unsafe {
                (&mut *service.cast::<Runtime>(), &*boot.cast::<BootInfo>())
            };
            service.step(boot);
        }

        struct Runtime {
            producer: TelemetryProducer,
            stream: TelemetryStream,
            log_mesh: LogMeshConsumer,
            #[cfg(not(test))]
            input_receiver: Option<crate::input_receiver::Receiver>,
            #[cfg(not(test))]
            input_receiver_failure_logged: bool,
            #[cfg(all(feature="input-bootstrap-export", not(test)))]
            input_export: crate::input_bootstrap_export::Producer<'static>,
            interval: u64,
        }

        impl Runtime {
            fn step(&mut self, boot_info:&BootInfo) {
                let Self {
                    producer, stream, log_mesh, interval,
                    #[cfg(not(test))]
                    input_receiver,
                    #[cfg(not(test))]
                    input_receiver_failure_logged,
                    #[cfg(all(feature="input-bootstrap-export", not(test)))]
                    input_export,
                } = self;
                #[cfg(not(test))]
                let replied = input_receiver.as_mut().is_some_and(|receiver| {
                    let replied = receiver.service();
                    if let Some(failure) = receiver.failure() {
                        #[cfg(feature="input-bootstrap-export")]
                        input_export.note_receiver_failure(failure);
                        if !*input_receiver_failure_logged {
                            *input_receiver_failure_logged = true;
                            serial_println!("[DIAG][input] receiver stopped failure={:?} role=diagnostic_fallback acceptance_eligible=false", failure);
                        }
                    }
                    replied
                });
                #[cfg(test)]
                let replied = false;
                let wait_ms = next_receiver_wait_ms(*interval, replied);
                *interval = wait_ms;
                #[cfg(all(feature="input-bootstrap-export",not(test)))]
                if input_export.service().is_err(){loop{wait_for(WaitSet::TIMER0);}}
                if let Err(err) = producer.ensure_mapped(boot_info) {
                    serial_println!("[DIAG][telemetry] ring map err={:?}", err);
                    diag_wait(WaitSet::TIMER0, wait_ms);
                    return;
                }
                if !cfg!(feature="input-bootstrap-export") && let Err(err) = log_mesh.ensure_mapped(boot_info) {
                    serial_println!("[DIAG][log] mesh map err={:?}", err);
                }
                // log mesh の取りこぼしを防ぐため、telemetry emit 可否に関係なく毎ループ drain する。
                if !cfg!(feature="input-bootstrap-export"){log_mesh.drain();}
                if !producer.ensure_ready() {
                    if producer.should_log_ready_wait() {
                        serial_println!(
                            "[DIAG][telemetry] ring wait mapped={} ready=false streak={} version={}",
                            producer.mapped() as u8,
                            producer.ready_wait_streak(),
                            producer.ring_version_label()
                        );
                    }
                    diag_wait(producer.wait_hint(), wait_ms);
                    return;
                }
                if BOOTCHK_LOGGED
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    serial_println!(
                        "{}",
                        BootchkOk {
                            phase: "libos-early",
                            mask: abi::bootchk::BOOTCHK_MASK_RING
                                | abi::bootchk::BOOTCHK_MASK_LIBOS
                        }
                    );
                }
                producer.load_doorbell();

                let sample = SAMPLE.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
                let wait_hint = producer.wait_hint();
                // The export polls every tick. The standard path checks on wake;
                // should_emit still gates publication by telemetry ticks.
                if !TELEMETRY_DEADLINE_WAIT && !stream.should_poll(sample) {
                    diag_wait(wait_hint, wait_ms);
                    return;
                }
                stream.arm_next(sample);
                if stream.in_backoff(sample) {
                    diag_wait(wait_hint, wait_ms);
                    return;
                }

                let summary = match diagnostics::collect_telemetry_summary(TELEMETRY_PROC_ENTRIES) {
                    Ok(summary) => summary,
                    Err(err) => {
                        if stream.log_err() {
                            serial_println!("[DIAG] telemetry snapshot err={:?}", err);
                        }
                        stream.backoff(sample);
                        diag_wait(wait_hint, wait_ms);
                        return;
                    }
                };
                let ticks = summary.telemetry.scheduler_ticks;
                if !stream.should_emit(ticks, None) {
                    diag_wait(wait_hint, wait_ms);
                    return;
                }
                stream.record_emit(ticks, None);

                if let Err(err) = producer.emit_summary(summary, None) {
                    if stream.log_err() {
                        serial_println!("[DIAG][telemetry] ring emit err={:?}", err);
                    }
                    stream.backoff(sample);
                } else if stream.log_ok() {
                    serial_println!("[DIAG][telemetry] ring emit ok ticks={}", ticks);
                }

                diag_wait(wait_hint, wait_ms);
            }
        }

        #[cfg(all(not(test), target_os = "none"))]
        #[alloc_error_handler]
        fn alloc_error_handler(layout: core::alloc::Layout) -> ! {
            runtime::handle_alloc_error(layout)
        }

        #[cfg(all(not(test), target_os = "none"))]
        #[panic_handler]
        fn panic_handler(info: &core::panic::PanicInfo) -> ! {
            runtime::handle_panic(info)
        }
    } else if #[cfg(target_arch = "wasm32")] {
        // The browser dispatches lifecycle observations from its Worker event loop.
    } else {
        const DISPLAYOS_PID: u32 = spawn_policy::DISPLAYOS_PID;

        pub fn entry_main() -> ! {
            loop {
                let _ = kagiroi_rt::process::sched_ready_hint(DISPLAYOS_PID);
                let _ = kagiroi_rt::process::yield_to(DISPLAYOS_PID);
            }
        }
    }
}
