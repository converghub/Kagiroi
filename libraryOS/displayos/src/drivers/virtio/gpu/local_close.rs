// Every effect starts under an attempted marker. Failed/unwound prefixes cannot
// reissue, and IRQ release alone never authorizes the INPUT parent transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuLifecycleCloseStateV1 {
    Queue,
    DeviceReset,
    BusMaster,
    Interrupt,
    BackingDma,
    BackingMapping,
    ConfigMapping,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GpuLocalCloseV1 {
    state: GpuLifecycleCloseStateV1,
    attempted: bool,
    unknown: bool,
}
impl GpuLocalCloseV1 {
    const fn new() -> Self {
        Self {
            state: GpuLifecycleCloseStateV1::Queue,
            attempted: false,
            unknown: false,
        }
    }
    fn is_initial(self) -> bool {
        self.state == GpuLifecycleCloseStateV1::Queue && !self.attempted && !self.unknown
    }
    fn begin_step(&mut self) -> Result<Option<GpuLifecycleCloseStateV1>, ()> {
        if self.attempted || self.unknown {
            return Err(());
        }
        if self.state == GpuLifecycleCloseStateV1::Complete {
            return Ok(None);
        }
        self.attempted = true;
        Ok(Some(self.state))
    }
    fn finish_step(&mut self, success: bool) {
        if !self.attempted || self.unknown {
            self.unknown = true;
            return;
        }
        if !success {
            self.unknown = true;
            return;
        }
        self.state = match self.state {
            GpuLifecycleCloseStateV1::Queue => GpuLifecycleCloseStateV1::DeviceReset,
            GpuLifecycleCloseStateV1::DeviceReset => GpuLifecycleCloseStateV1::BusMaster,
            GpuLifecycleCloseStateV1::BusMaster => GpuLifecycleCloseStateV1::Interrupt,
            GpuLifecycleCloseStateV1::Interrupt => GpuLifecycleCloseStateV1::BackingDma,
            GpuLifecycleCloseStateV1::BackingDma => GpuLifecycleCloseStateV1::BackingMapping,
            GpuLifecycleCloseStateV1::BackingMapping => GpuLifecycleCloseStateV1::ConfigMapping,
            GpuLifecycleCloseStateV1::ConfigMapping => GpuLifecycleCloseStateV1::Complete,
            GpuLifecycleCloseStateV1::Complete => {
                self.unknown = true;
                GpuLifecycleCloseStateV1::Complete
            }
        };
        self.attempted = false;
    }
    fn input_retirement_permitted(self, irq_released: bool) -> bool {
        irq_released
            && self.state == GpuLifecycleCloseStateV1::Complete
            && !self.attempted
            && !self.unknown
    }
}
#[cfg(test)]
mod gpu_local_close_contract_tests {
    use super::*;
    #[test]
    fn all_close_failure_prefixes_after_irq_including_unregister_unmap_block_input_and_parent() {
        for fail in 0..7 {
            let mut progress = GpuLocalCloseV1::new();
            assert!(progress.is_initial());
            let mut effects = 0;
            let mut irq_released = false;
            while let Some(step) = progress.begin_step().unwrap() {
                let index = effects;
                effects += 1;
                if index == fail {
                    progress.finish_step(false);
                    break;
                }
                if step == GpuLifecycleCloseStateV1::Interrupt {
                    irq_released = true;
                }
                progress.finish_step(true);
            }
            let mut input_stopped = 0;
            let mut parent_requests = 0;
            if progress.input_retirement_permitted(irq_released) {
                input_stopped += 1;
                parent_requests += 1;
            }
            assert_eq!((input_stopped, parent_requests), (0, 0));
            assert!(progress.begin_step().is_err());
            assert_eq!(effects, fail + 1);
            if fail >= 4 {
                assert!(irq_released);
            }
        }
    }
    #[test]
    fn all_known_close_steps_authorize_once_but_attempted_unwind_never_authorizes() {
        let mut progress = GpuLocalCloseV1::new();
        let mut steps = 0;
        while progress.begin_step().unwrap().is_some() {
            steps += 1;
            progress.finish_step(true);
        }
        assert_eq!(steps, 7);
        assert!(!progress.input_retirement_permitted(false));
        assert!(progress.input_retirement_permitted(true));
        assert_eq!(progress.begin_step(), Ok(None));
        for completed_prefix in 0..7 {
            let mut suspended = GpuLocalCloseV1::new();
            for _ in 0..completed_prefix {
                suspended.begin_step().unwrap();
                suspended.finish_step(true);
            }
            suspended.begin_step().unwrap(); // effect unwinds without finish
            assert!(suspended.begin_step().is_err());
            assert!(!suspended.input_retirement_permitted(true));
        }
    }
}
