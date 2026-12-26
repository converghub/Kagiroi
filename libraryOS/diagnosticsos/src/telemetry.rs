use core::sync::atomic::Ordering;

use kagiroi_compat_rt as lc;
use libos_common::bootinfo::BootInfo;
use libos_common::cap::Perm;
use libos_common::diagnostics;
use libos_common::telemetry_ring as ring;
use libos_common::xchan::{DoorbellDecision, DoorbellGovernor, DoorbellReason};

use crate::serial::serial_println;

pub const TELEMETRY_PROC_ENTRIES: usize = 32;
const TELEMETRY_POLL_INTERVAL: u64 = 8;
const TELEMETRY_TICK_INTERVAL: u64 = if cfg!(target_arch = "aarch64") { 50 } else { 5 };
/// AArch64 telemetry period in ms: the scheduler tick is 1 ms there, so this
/// is `TELEMETRY_TICK_INTERVAL` expressed as the deadline the loop waits on.
#[cfg(target_arch = "aarch64")]
pub(crate) const TELEMETRY_PERIOD_MS: u64 = TELEMETRY_TICK_INTERVAL;
const TELEMETRY_BACKOFF_SAMPLES: u64 = 32;

#[derive(Clone, Copy, Debug)]
pub struct TelemetryStream {
    next_sample: u64,
    backoff_until: u64,
    last_ticks: u64,
    last_wayland_hint_seq: u64,
    log_count: u32,
    err_count: u32,
}

impl TelemetryStream {
    pub const fn new() -> Self {
        Self {
            next_sample: 0,
            backoff_until: 0,
            last_ticks: 0,
            last_wayland_hint_seq: 0,
            log_count: 0,
            err_count: 0,
        }
    }

    pub fn should_poll(&self, sample: u64) -> bool {
        sample >= self.next_sample
    }

    pub fn arm_next(&mut self, sample: u64) {
        self.next_sample = sample.saturating_add(TELEMETRY_POLL_INTERVAL);
    }

    pub fn in_backoff(&self, sample: u64) -> bool {
        sample < self.backoff_until
    }

    pub fn backoff(&mut self, sample: u64) {
        self.backoff_until = sample.saturating_add(TELEMETRY_BACKOFF_SAMPLES);
    }

    pub fn should_emit(&self, ticks: u64, ops: Option<&ring::OpsStatusV1>) -> bool {
        self.last_ticks == 0
            || ticks >= self.last_ticks.saturating_add(TELEMETRY_TICK_INTERVAL)
            || Self::wayland_hint_seq(ops) > self.last_wayland_hint_seq
    }

    pub fn record_emit(&mut self, ticks: u64, ops: Option<&ring::OpsStatusV1>) {
        self.last_ticks = ticks;
        let hint_seq = Self::wayland_hint_seq(ops);
        if hint_seq > self.last_wayland_hint_seq {
            self.last_wayland_hint_seq = hint_seq;
        }
    }

    pub fn log_ok(&mut self) -> bool {
        Self::log_gate(&mut self.log_count)
    }

    pub fn log_err(&mut self) -> bool {
        Self::log_gate(&mut self.err_count)
    }

    fn log_gate(counter: &mut u32) -> bool {
        log_gate(counter)
    }

    fn wayland_hint_seq(ops: Option<&ring::OpsStatusV1>) -> u64 {
        ops.and_then(|status| status.wayland_hint().map(|(seq, _)| seq))
            .unwrap_or(0)
    }
}

pub struct TelemetryProducer {
    #[cfg(all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    ))]
    pub(crate) handoff: crate::resident_control::Control,
    mapped: bool,
    base_uva: usize,
    layout_v1: ring::TelemetryRingLayout,
    layout_v2: ring::TelemetryRingLayoutV2,
    doorbell: Option<libos_common::cap::Capability>,
    doorbell_gov: DoorbellGovernor,
    machine: ring::TelemetryRingMachine,
    ready_wait_streak: u32,
    emit_ok_log_count: u32,
    emit_err_log_count: u32,
    #[cfg(target_arch = "aarch64")]
    hello_hotload: libos_common::hello_hotload::DiagnosticsProducer,
    #[cfg(target_arch = "aarch64")]
    hello_hotload_pid: Option<u32>,
}

impl TelemetryProducer {
    pub fn new() -> Self {
        let cfg = libos_common::kxps_generated::CH_DIAGNOSTICS_TO_DISPLAY.doorbell_governor;
        Self {
            #[cfg(all(
                feature = "resident-images",
                target_os = "none",
                target_arch = "aarch64"
            ))]
            handoff: crate::resident_control::Control::default(),
            mapped: false,
            base_uva: ring::TELEMETRY_RING_BASE_UVA,
            layout_v1: ring::TelemetryRingLayout::new(),
            layout_v2: ring::TelemetryRingLayoutV2::new(),
            doorbell: None,
            doorbell_gov: DoorbellGovernor::new(cfg),
            machine: ring::TelemetryRingMachine::default(),
            ready_wait_streak: 0,
            emit_ok_log_count: 0,
            emit_err_log_count: 0,
            #[cfg(target_arch = "aarch64")]
            hello_hotload: libos_common::hello_hotload::DiagnosticsProducer::new(),
            #[cfg(target_arch = "aarch64")]
            hello_hotload_pid: None,
        }
    }

    pub fn ensure_mapped(&mut self, boot_info: &BootInfo) -> libos_common::Result<()> {
        if self.mapped {
            return Ok(());
        }
        let caps = unsafe { ring::select_ring_caps_from_bootinfo(boot_info as *const _) }?;
        for (idx, cap) in caps.iter().enumerate() {
            let vaddr = self.base_uva + idx * ring::TELEMETRY_RING_PAGE_SIZE;
            // Map the exact delegated token; ownership remains with the allocator.
            lc::exo_page_map_rootless(cap, vaddr, Perm::R | Perm::W)?;
        }
        ring::mark_mapped();
        self.mapped = true;
        let _ = self.machine.mark_present();
        serial_println!(
            "[DIAG][telemetry] ring mapped pages={}",
            ring::TELEMETRY_RING_PAGE_COUNT
        );
        let _ = ring::diag_flags_sync(self.base_uva);
        Ok(())
    }

    pub fn ensure_ready(&mut self) -> bool {
        let ready = ring::ring_ready(self.base_uva);
        if ready {
            self.ready_wait_streak = 0;
            #[cfg(target_arch = "aarch64")]
            {
                let pid = *self
                    .hello_hotload_pid
                    .get_or_insert_with(|| kagiroi_rt::process::getpid().unwrap_or(0));
                // An unavailable native identity never manufactures a producer.
                // This is the existing delegated local channel, not RemoteOps.
                let _ = unsafe {
                    self.hello_hotload
                        .poll(ring::HELLO_HOTLOAD_DIAGNOSTICS_PAGE_UVA, pid)
                };
            }
        } else {
            self.ready_wait_streak = self.ready_wait_streak.saturating_add(1);
        }
        ready
    }

    pub fn mapped(&self) -> bool {
        self.mapped
    }

    pub fn ready_wait_streak(&self) -> u32 {
        self.ready_wait_streak
    }

    pub fn should_log_ready_wait(&self) -> bool {
        let streak = self.ready_wait_streak;
        streak > 0 && (streak <= 4 || streak.is_power_of_two())
    }

    pub fn ring_version_label(&self) -> &'static str {
        ring_version_label(self.base_uva)
    }

    pub fn load_doorbell(&mut self) {
        if self.doorbell.is_some() {
            return;
        }
        if let Some(cap) = ring::try_load_doorbell_cap(self.base_uva) {
            self.doorbell = Some(cap);
            serial_println!(
                "[DIAG][telemetry] ring doorbell loaded event_id={}",
                libos_common::eventtx::event_id_of(&cap)
            );
        }
    }

    pub fn emit_summary(
        &mut self,
        summary: diagnostics::TelemetrySummaryV1,
        ops: Option<ring::OpsStatusV1>,
    ) -> libos_common::Result<()> {
        let ticks = summary.telemetry.scheduler_ticks;
        let ops_hint = ops.and_then(|status| status.wayland_hint().map(|(seq, _)| seq));
        let mut frame =
            ring::TelemetryFrameV2::new(0, ticks, summary.telemetry, summary.proc_header);
        if let Some(db) = summary.doorbell {
            frame = frame.with_doorbell(db);
        }
        if let Some(ops) = ops {
            frame = frame.with_ops(ops);
        }

        let hdr = unsafe { &*ring::header_ptr(self.base_uva) };
        let capacity = hdr.entry_count.max(1);
        let head = hdr.head.load(Ordering::Acquire) % capacity;
        let tail = hdr.tail.load(Ordering::Acquire) % capacity;
        let fill_before = ring::ring_dist(tail, head, capacity);

        match ring::push_frame_any(self.base_uva, self.layout_v1, self.layout_v2, &frame) {
            Ok(seq) => {
                let w = self.machine.mark_present();
                self.machine.record_emit(w, seq);
                #[cfg(all(
                    feature = "resident-images",
                    target_os = "none",
                    target_arch = "aarch64"
                ))]
                self.handoff.observe(libos_common::diagnostic_turn::sample(
                    &frame,
                    seq,
                    ring::drops_total(self.base_uva),
                ));
                let fill_after = ring::ring_dist((tail + 1) % capacity, head, capacity);
                if let Some(cap) = self.doorbell {
                    let decision = {
                        let gov = &mut self.doorbell_gov;
                        gov.on_write(fill_before, fill_after, capacity)
                    };
                    if let DoorbellDecision::Signal { .. } = decision {
                        let ok = libos_common::eventtx::event_signal(&cap).is_ok();
                        self.doorbell_gov.on_signal_result(ok);
                        if ok {
                            log_doorbell(decision, fill_after, capacity);
                        }
                    }
                }
                if log_gate(&mut self.emit_ok_log_count) {
                    serial_println!(
                        "[DIAG][telemetry] ring emit ok seq={} version={} flags=0x{:x} ops_hint_seq={} ops_ready={} ops_ver={}",
                        seq,
                        self.ring_version_label(),
                        frame.flags,
                        ops_hint.unwrap_or(0),
                        frame.ops.ready,
                        frame.ops.version
                    );
                }
            }
            Err(ring::TelemetryRingError::Full) => {
                let w = self.machine.mark_present();
                self.machine.record_drop(w);
                let drops = ring::drops_total(self.base_uva);
                if drops < 8 || drops.is_power_of_two() {
                    serial_println!("[DIAG][telemetry] ring full drops={}", drops);
                }
            }
            Err(ring::TelemetryRingError::NotReady) => {
                if log_gate(&mut self.emit_err_log_count) {
                    serial_println!(
                        "[DIAG][telemetry] ring emit err=NotReady mapped={} version={} flags=0x{:x} ops_hint_seq={}",
                        self.mapped as u8,
                        self.ring_version_label(),
                        frame.flags,
                        ops_hint.unwrap_or(0)
                    );
                }
            }
            Err(ring::TelemetryRingError::Invalid | ring::TelemetryRingError::Empty) => {
                if log_gate(&mut self.emit_err_log_count) {
                    serial_println!(
                        "[DIAG][telemetry] ring emit err=Invalid mapped={} version={} flags=0x{:x} ops_hint_seq={}",
                        self.mapped as u8,
                        self.ring_version_label(),
                        frame.flags,
                        ops_hint.unwrap_or(0)
                    );
                }
            }
        }
        Ok(())
    }

    pub fn wait_hint(&self) -> libos_common::task::WaitSet {
        self.machine.wait_hint()
    }
}

fn log_doorbell(decision: DoorbellDecision, fill: u32, capacity: u32) {
    static LOG_COUNT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let ticket = LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket >= 8 && !ticket.is_power_of_two() {
        return;
    }
    let reason = match decision {
        DoorbellDecision::Signal {
            reason: DoorbellReason::Refresh,
        } => "refresh",
        DoorbellDecision::Signal {
            reason: DoorbellReason::EmptyToNonEmpty,
        } => "empty_to_nonempty",
        DoorbellDecision::Signal {
            reason: DoorbellReason::Threshold,
        } => "threshold",
        DoorbellDecision::Signal {
            reason: DoorbellReason::MaxWrites,
        } => "max_writes",
        DoorbellDecision::Noop => "noop",
    };
    serial_println!(
        "[DIAG][telemetry] ring doorbell signal reason={} fill={}/{}",
        reason,
        fill,
        capacity
    );
}

fn log_gate(counter: &mut u32) -> bool {
    let c = *counter;
    *counter = counter.saturating_add(1);
    c < 4 || c.is_power_of_two()
}

fn ring_version_label(base_uva: usize) -> &'static str {
    match ring::ring_version(base_uva) {
        Some(ring::TelemetryRingVersion::V1) => "v1",
        Some(ring::TelemetryRingVersion::V2) => "v2",
        None => "unready",
    }
}

#[cfg(test)]
mod tests {
    use super::TelemetryStream;
    use libos_common::telemetry_ring::OpsStatusV1;

    #[test]
    fn telemetry_stream_emits_when_wayland_hint_seq_advances() {
        let mut stream = TelemetryStream::new();
        let mut ops = OpsStatusV1::new();

        assert!(stream.should_emit(100, Some(&ops)));
        stream.record_emit(100, Some(&ops));
        assert!(!stream.should_emit(101, Some(&ops)));

        assert!(ops.set_wayland_hint(1, "org.gtk.Demo4"));
        assert!(stream.should_emit(101, Some(&ops)));
        stream.record_emit(101, Some(&ops));
        assert!(!stream.should_emit(102, Some(&ops)));

        assert!(ops.set_wayland_hint(2, "org.gtk.Demo4"));
        assert!(stream.should_emit(102, Some(&ops)));
    }

    #[test]
    fn telemetry_stream_does_not_emit_for_invalid_wayland_hint_seq() {
        let mut stream = TelemetryStream::new();
        stream.record_emit(100, None);

        let mut ops = OpsStatusV1::new();
        ops.wayland_hint_seq = 1;
        ops.wayland_hint_app_id_len = 0;

        assert!(!stream.should_emit(101, Some(&ops)));
    }
}
