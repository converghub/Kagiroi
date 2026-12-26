// Structured input-path counters for paused-guest diagnosis
// (libos_common::vinput_diagnostic). The pump copies values it already
// computed. The only extra reads are guest ring-memory indices and the device
// status in the config window; neither has a device side effect, and both are
// taken only for a device still Running under the pump's RUNTIME guard. The
// ISR is never read here: the recorded value is the driver's own read.
use libos_common::vinput_diagnostic as vdiag;

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "mac-graphics-interaction12"
))]
#[used]
#[unsafe(no_mangle)]
static KAGIROI_VINPUT_DIAGNOSTIC_V1: vdiag::Memory = vdiag::Memory::new();

static VINPUT_DIAG_STATE: crate::util::sync::Mutex<vdiag::Snapshot> = crate::util::sync::Mutex::new(vdiag::Snapshot::ZERO);

/// One pump's diagnostic view. Dropping it (on every return path) stores and
/// publishes exactly one complete record.
struct VinputDiagScope {
    snap: vdiag::Snapshot,
}

impl VinputDiagScope {
    fn begin() -> Self {
        let mut snap = *VINPUT_DIAG_STATE.lock();
        snap.pump_calls = snap.pump_calls.saturating_add(1);
        if snap.pump_calls % vdiag::RING_EVERY == 1 {
            snap.last_pump_ms = crate::orchestrator::monotonic_ms();
        }
        Self { snap }
    }
    fn not_ready(&mut self) {
        self.snap.pump_not_ready = self.snap.pump_not_ready.saturating_add(1);
    }
    fn line(&mut self, line: usize) -> Option<&mut vdiag::Line> {
        self.snap.lines.get_mut(line)
    }
    fn failure(&mut self, line: usize, code: u32) {
        if let Some(l) = self.line(line) {
            l.last_failure = code;
        }
    }
    fn device(&mut self, dev_idx: usize) -> Option<&mut vdiag::Device> {
        self.snap.devices.get_mut(dev_idx)
    }
    fn isr(&mut self, dev_idx: usize, isr: u8) {
        if let Some(d) = self.device(dev_idx) {
            d.isr_reads = d.isr_reads.saturating_add(1);
            d.last_isr = u32::from(isr);
            if isr & 1 != 0 {
                d.isr_queue_bit = d.isr_queue_bit.saturating_add(1);
            }
        }
    }
    fn batch(&mut self, dev_idx: usize, events: u64, last_used_idx: u16) {
        if let Some(d) = self.device(dev_idx) {
            d.validated_batches = d.validated_batches.saturating_add(1);
            d.raw_events = d.raw_events.saturating_add(events);
            d.last_used_idx = u32::from(last_used_idx);
            d.last_raw_ms = crate::orchestrator::monotonic_ms();
        }
    }
    /// Line state, busy count and every device's identity/ring view.
    fn finish_lines(&mut self) {
        for line in 0..BOUND_IRQ_COUNT.load(Ordering::Acquire).min(vdiag::LINES) {
            let state = BOUND_IRQS[line].diag_state_bits();
            let busy = BOUND_IRQS[line].busy_refusals();
            if let Some(l) = self.line(line) {
                l.state = state;
                l.busy_refusals = busy;
            }
        }
    }
    /// Called with `rt` borrowed from the held RUNTIME guard.
    fn sample_device(&mut self, rt: &InputRuntime) {
        let (ring, status) = vdiag::sample_plan(
            self.snap.pump_calls,
            rt.lifecycle == InputDeviceLifecycleV1::Running,
        );
        let Some(d) = self.snap.devices.get_mut(rt.dev_idx) else {
            return;
        };
        d.line = rt.bound_irq.map_or(0, |irq| irq.slot as u32 + 1);
        d.lifecycle = match rt.lifecycle {
            InputDeviceLifecycleV1::Running => 1,
            InputDeviceLifecycleV1::StopIndeterminate => 2,
            InputDeviceLifecycleV1::Quiesced => 3,
        };
        d.queue_size = u32::from(rt.queue_size);
        d.last_used_idx = u32::from(rt.last_used_idx);
        d.disabled_reason = vdiag::disabled_reason_code(rt.disabled_reason);
        if ring && !rt.used_uva.is_null() && !rt.avail_uva.is_null() {
            invalidate_used_header(rt);
            device_rmb();
            d.used_idx_sampled = u32::from(unsafe {
                u16::from_le(ptr::read_volatile(addr_of!((*rt.used_uva).idx)))
            });
            d.avail_idx_sampled = u32::from(unsafe {
                u16::from_le(ptr::read_volatile(addr_of!((*rt.avail_uva).idx)))
            });
            d.ring_samples = d.ring_samples.saturating_add(1);
        }
        if status && !rt.common.is_null() {
            d.device_status =
                u32::from(unsafe { ptr::read_volatile(addr_of!((*rt.common).device_status)) });
            d.status_samples = d.status_samples.saturating_add(1);
        }
    }
}

impl Drop for VinputDiagScope {
    fn drop(&mut self) {
        self.finish_lines();
        *VINPUT_DIAG_STATE.lock() = self.snap;
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "mac-graphics-interaction12"
        ))]
        {
            let _ = KAGIROI_VINPUT_DIAGNOSTIC_V1.publish(&self.snap);
        }
    }
}
