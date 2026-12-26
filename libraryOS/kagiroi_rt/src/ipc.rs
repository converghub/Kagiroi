#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorbellGovernorConfig {
    pub min_writes_between_signals: u32,
    pub max_writes_no_signal: u32,
    pub signal_threshold_permille: u16,
}

impl DoorbellGovernorConfig {
    pub const fn conservative() -> Self {
        Self {
            min_writes_between_signals: 8,
            max_writes_no_signal: 64,
            signal_threshold_permille: 200,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorbellReason {
    Refresh,
    EmptyToNonEmpty,
    Threshold,
    MaxWrites,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorbellDecision {
    Noop,
    Signal { reason: DoorbellReason },
}

#[derive(Debug, Clone)]
pub struct DoorbellGovernor {
    cfg: DoorbellGovernorConfig,
    writes_since_signal: u32,
    force_signal_next_write: bool,
    refresh_pending: bool,
}

impl DoorbellGovernor {
    pub const fn new(cfg: DoorbellGovernorConfig) -> Self {
        Self {
            cfg,
            writes_since_signal: 0,
            force_signal_next_write: false,
            refresh_pending: false,
        }
    }

    pub fn cfg(&self) -> DoorbellGovernorConfig {
        self.cfg
    }

    pub fn writes_since_signal(&self) -> u32 {
        self.writes_since_signal
    }

    pub fn arm_signal_next_write(&mut self) {
        self.force_signal_next_write = true;
    }

    pub fn note_refresh_pending(&mut self) {
        self.refresh_pending = true;
    }

    pub fn take_refresh_pending(&mut self) -> bool {
        core::mem::take(&mut self.refresh_pending)
    }

    pub fn on_write(
        &mut self,
        fill_len_before: u32,
        fill_len_after: u32,
        capacity: u32,
    ) -> DoorbellDecision {
        if capacity == 0 {
            return DoorbellDecision::Noop;
        }
        let fill_len_before = fill_len_before.min(capacity);
        let fill_len_after = fill_len_after.min(capacity);

        self.writes_since_signal = self.writes_since_signal.saturating_add(1);

        if self.force_signal_next_write {
            self.force_signal_next_write = false;
            return DoorbellDecision::Signal {
                reason: DoorbellReason::Refresh,
            };
        }

        if fill_len_before == 0 && fill_len_after != 0 {
            return DoorbellDecision::Signal {
                reason: DoorbellReason::EmptyToNonEmpty,
            };
        }

        if self.cfg.min_writes_between_signals != 0
            && self.writes_since_signal < self.cfg.min_writes_between_signals
        {
            return DoorbellDecision::Noop;
        }

        let threshold = self.cfg.signal_threshold_permille.min(1000) as u32;
        let fill_permille = fill_len_after.saturating_mul(1000) / capacity.max(1);
        if threshold != 0 && fill_permille >= threshold {
            return DoorbellDecision::Signal {
                reason: DoorbellReason::Threshold,
            };
        }

        if self.cfg.max_writes_no_signal != 0
            && self.writes_since_signal >= self.cfg.max_writes_no_signal
        {
            return DoorbellDecision::Signal {
                reason: DoorbellReason::MaxWrites,
            };
        }

        DoorbellDecision::Noop
    }

    pub fn on_signal_result(&mut self, ok: bool) {
        if ok {
            self.writes_since_signal = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_to_nonempty_signals_immediately() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig {
            min_writes_between_signals: 64,
            max_writes_no_signal: 0,
            signal_threshold_permille: 0,
        });
        let d = g.on_write(0, 1, 64);
        assert_eq!(
            d,
            DoorbellDecision::Signal {
                reason: DoorbellReason::EmptyToNonEmpty
            }
        );
    }

    #[test]
    fn signal_result_resets_only_on_ok() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig::conservative());
        let _ = g.on_write(1, 1, 64);
        assert!(g.writes_since_signal() > 0);
        g.on_signal_result(false);
        assert!(g.writes_since_signal() > 0);
        g.on_signal_result(true);
        assert_eq!(g.writes_since_signal(), 0);
    }

    #[test]
    fn refresh_signal_forces_next_write_once() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig {
            min_writes_between_signals: 64,
            max_writes_no_signal: 0,
            signal_threshold_permille: 0,
        });
        g.arm_signal_next_write();
        assert_eq!(
            g.on_write(0, 1, 64),
            DoorbellDecision::Signal {
                reason: DoorbellReason::Refresh
            }
        );
        assert_eq!(g.on_write(1, 1, 64), DoorbellDecision::Noop);
    }

    #[test]
    fn refresh_pending_is_consumed_once() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig::conservative());
        g.note_refresh_pending();
        assert!(g.take_refresh_pending());
        assert!(!g.take_refresh_pending());
    }

    #[test]
    fn threshold_signal_waits_for_min_writes_budget() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig {
            min_writes_between_signals: 3,
            max_writes_no_signal: 0,
            signal_threshold_permille: 100,
        });

        assert_eq!(g.on_write(1, 8, 8), DoorbellDecision::Noop);
        assert_eq!(g.on_write(2, 8, 8), DoorbellDecision::Noop);
        assert_eq!(
            g.on_write(3, 8, 8),
            DoorbellDecision::Signal {
                reason: DoorbellReason::Threshold
            }
        );
    }

    #[test]
    fn max_writes_signal_fires_when_threshold_disabled() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig {
            min_writes_between_signals: 0,
            max_writes_no_signal: 3,
            signal_threshold_permille: 0,
        });

        assert_eq!(g.on_write(1, 1, 64), DoorbellDecision::Noop);
        assert_eq!(g.on_write(1, 1, 64), DoorbellDecision::Noop);
        assert_eq!(
            g.on_write(1, 1, 64),
            DoorbellDecision::Signal {
                reason: DoorbellReason::MaxWrites
            }
        );
    }

    #[test]
    fn capacity_zero_returns_noop_without_counting_write() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig::conservative());
        assert_eq!(g.on_write(0, 1, 0), DoorbellDecision::Noop);
        assert_eq!(g.writes_since_signal(), 0);
    }

    #[test]
    fn threshold_permille_and_fill_len_are_clamped() {
        let mut g = DoorbellGovernor::new(DoorbellGovernorConfig {
            min_writes_between_signals: 1,
            max_writes_no_signal: 0,
            signal_threshold_permille: 5000,
        });
        assert_eq!(
            g.on_write(1, 999, 8),
            DoorbellDecision::Signal {
                reason: DoorbellReason::Threshold
            }
        );
    }
}
