pub mod semantic_model {
    use abi::waitset::WaitSetFlags;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum StoragePhase {
        Idle,
        HaveUsed,
        AckPending,
        Rebuild,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct RateOutcomeRef {
        pub allowed: bool,
        pub masked_until_ms: u64,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct StorageQueueRefState {
        present: bool,
        phase: StoragePhase,
        window_ms: u64,
        budget: u32,
        used: u32,
        window_start_ms: u64,
        masked_until_ms: u64,
        last_seq: u64,
    }

    impl Default for StorageQueueRefState {
        fn default() -> Self {
            Self::new()
        }
    }

    impl StorageQueueRefState {
        pub const fn new() -> Self {
            Self {
                present: false,
                phase: StoragePhase::Rebuild,
                window_ms: 8,
                budget: 32,
                used: 0,
                window_start_ms: 0,
                masked_until_ms: 0,
                last_seq: 0,
            }
        }

        pub fn mark_present(&mut self, now_ms: u64) {
            self.present = true;
            self.phase = StoragePhase::Idle;
            self.used = 0;
            self.window_start_ms = now_ms;
            self.masked_until_ms = 0;
        }

        pub fn mark_missing(&mut self) {
            self.present = false;
            self.phase = StoragePhase::Rebuild;
        }

        pub fn record_used(&mut self, seq: u64) {
            if self.present {
                self.phase = StoragePhase::HaveUsed;
                self.last_seq = seq;
            }
        }

        pub fn record_ack(&mut self) {
            if self.present && matches!(self.phase, StoragePhase::HaveUsed) {
                self.phase = StoragePhase::AckPending;
            }
        }

        pub fn record_irq(&mut self, now_ms: u64) -> RateOutcomeRef {
            if now_ms.wrapping_sub(self.window_start_ms) >= self.window_ms {
                self.used = 0;
                self.window_start_ms = now_ms;
                self.masked_until_ms = 0;
            }
            self.used = self.used.saturating_add(1);
            if self.used > self.budget {
                self.masked_until_ms = now_ms.saturating_add(self.window_ms);
                self.phase = StoragePhase::AckPending;
                RateOutcomeRef {
                    allowed: false,
                    masked_until_ms: self.masked_until_ms,
                }
            } else {
                RateOutcomeRef {
                    allowed: true,
                    masked_until_ms: self.masked_until_ms,
                }
            }
        }

        pub fn wait_hint(&self, now_ms: u64) -> WaitSetFlags {
            let mut ws = WaitSetFlags::IPC_STOR;
            let masked = now_ms < self.masked_until_ms;
            if !self.present || matches!(self.phase, StoragePhase::Rebuild) || masked {
                ws |= WaitSetFlags::TIMER0;
            }
            ws
        }

        pub fn phase(&self) -> StoragePhase {
            self.phase
        }

        pub fn invariant_holds(&self) -> bool {
            self.present || matches!(self.phase, StoragePhase::Rebuild)
        }

        pub fn last_seq(&self) -> u64 {
            self.last_seq
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum RingPhase {
        Idle,
        Emitting,
        Full,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TelemetryRingRefState {
        present: bool,
        phase: RingPhase,
        last_seq: u64,
        drops: u64,
    }

    impl Default for TelemetryRingRefState {
        fn default() -> Self {
            Self::new()
        }
    }

    impl TelemetryRingRefState {
        pub const fn new() -> Self {
            Self {
                present: false,
                phase: RingPhase::Idle,
                last_seq: 0,
                drops: 0,
            }
        }

        pub fn mark_present(&mut self) {
            self.present = true;
            self.phase = RingPhase::Idle;
        }

        pub fn mark_missing(&mut self) {
            self.present = false;
            self.phase = RingPhase::Full;
        }

        pub fn record_emit(&mut self, seq: u64) {
            if self.present {
                self.phase = RingPhase::Emitting;
                self.last_seq = seq;
            }
        }

        pub fn record_drop(&mut self) {
            if self.present {
                self.phase = RingPhase::Full;
                self.drops = self.drops.saturating_add(1);
            }
        }

        pub fn wait_hint(&self) -> WaitSetFlags {
            let mut ws = WaitSetFlags::TIMER0;
            if matches!(self.phase, RingPhase::Full) || !self.present {
                ws |= WaitSetFlags::TIMER0;
            }
            ws
        }

        pub fn phase(&self) -> RingPhase {
            self.phase
        }

        pub fn invariant_holds(&self) -> bool {
            self.present || matches!(self.phase, RingPhase::Full)
        }

        pub fn last_seq(&self) -> u64 {
            self.last_seq
        }

        pub fn drops(&self) -> u64 {
            self.drops
        }
    }
}
