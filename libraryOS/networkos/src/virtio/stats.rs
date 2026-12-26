use super::{
    TELEMETRY_STREAM_BACKOFF_SAMPLES, TELEMETRY_STREAM_POLL_INTERVAL,
    TELEMETRY_STREAM_TICK_INTERVAL,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct TelemetryStream {
    next_sample: u64,
    backoff_until: u64,
    last_ticks: u64,
    log_count: u32,
    err_count: u32,
}

impl TelemetryStream {
    pub(crate) const fn new() -> Self {
        Self {
            next_sample: 0,
            backoff_until: 0,
            last_ticks: 0,
            log_count: 0,
            err_count: 0,
        }
    }

    pub(crate) fn next_sample(&self) -> u64 {
        self.next_sample
    }

    pub(crate) fn should_poll(&self, sample: u64) -> bool {
        sample >= self.next_sample
    }

    pub(crate) fn arm_next(&mut self, sample: u64) {
        self.next_sample = sample.saturating_add(TELEMETRY_STREAM_POLL_INTERVAL);
    }

    pub(crate) fn in_backoff(&self, sample: u64) -> bool {
        sample < self.backoff_until
    }

    pub(crate) fn backoff(&mut self, sample: u64) {
        self.backoff_until = sample.saturating_add(TELEMETRY_STREAM_BACKOFF_SAMPLES);
    }

    pub(crate) fn should_emit(&self, ticks: u64) -> bool {
        self.last_ticks == 0
            || ticks
                >= self
                    .last_ticks
                    .saturating_add(TELEMETRY_STREAM_TICK_INTERVAL)
    }

    pub(crate) fn record_emit(&mut self, ticks: u64) {
        self.last_ticks = ticks;
    }

    pub(crate) fn log_ok(&mut self) -> bool {
        Self::log_gate(&mut self.log_count)
    }

    pub(crate) fn log_err(&mut self) -> bool {
        Self::log_gate(&mut self.err_count)
    }

    fn log_gate(counter: &mut u32) -> bool {
        let c = *counter;
        *counter = counter.saturating_add(1);
        c < 4 || c.is_power_of_two()
    }
}
