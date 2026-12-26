//! Bounded data queue. Callers authenticate the actual transport/job before
//! insertion; this queue cannot mint a request or resource authority.
use alloc::collections::VecDeque;
pub(super) struct Channel {
    pub(super) progress: VecDeque<abi::gpu_progress::ProgressV1>,
    pub(super) armed: Option<abi::gpu_arm::Observation>,
    pub(super) arm_consumed: bool,
    pub(super) original: Option<abi::gpu_arm::Observation>,
    pub(super) fault: Option<libos_common::virtio::gpu_probe::observation::FaultObserved>,
    pub(super) isolation: Option<libos_common::virtio::gpu_probe::observation::IsolationClosed>,
    pub(super) fault_consumed: bool,
    pub(super) isolation_consumed: bool,
    pub(super) fault_delivered: bool,
    pub(super) isolation_delivered: bool,
    pub(super) poisoned: bool,
    pub(super) failure: Option<libos_common::virtio::gpu_probe::observation::FaultFailure>,
}
impl Channel {
    pub(super) const fn new() -> Self {
        Self {
            progress: VecDeque::new(),
            armed: None,
            arm_consumed: false,
            original: None,
            fault: None,
            isolation: None,
            fault_consumed: false,
            isolation_consumed: false,
            fault_delivered: false,
            isolation_delivered: false,
            poisoned: false,
            failure: None,
        }
    }
    pub(super) fn poison(&mut self) {
        self.poisoned = true;
        self.armed = None;
        self.original = None;
        self.progress.clear();
        self.fault = None;
        self.isolation = None;
    }
    pub(super) fn take_armed(&mut self, trace: u64) -> Option<abi::gpu_arm::Observation> {
        if self.poisoned || self.armed.as_ref()?.spawn_trace != trace {
            return None;
        }
        self.armed.take()
    }
    pub(super) fn take_progress(&mut self, trace: u64) -> Option<abi::gpu_progress::ProgressV1> {
        if self.poisoned {
            return None;
        }
        let index = self.progress.iter().position(|v| v.trace == trace)?;
        self.progress.remove(index)
    }
    pub(super) fn take_fault(
        &mut self,
        trace: u64,
    ) -> Option<libos_common::virtio::gpu_probe::observation::FaultObserved> {
        let value = self.fault?;
        if self.poisoned || self.fault_delivered || value.armed.spawn_trace != trace {
            return None;
        }
        self.fault_delivered = true;
        Some(value)
    }
    pub(super) fn take_isolation(
        &mut self,
        trace: u64,
    ) -> Option<libos_common::virtio::gpu_probe::observation::IsolationClosed> {
        let value = self.isolation?;
        if self.poisoned || self.isolation_delivered || value.fault.armed.spawn_trace != trace {
            return None;
        }
        self.isolation_delivered = true;
        Some(value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejection_after_queued_parent_terminal_is_sticky_and_clears_all_positive_data() {
        let trace = (1 << 63) | 7;
        let arm = abi::gpu_arm::Observation {
            pid: 0x1007,
            spawn_trace: trace,
            spawn_seq: 8,
            image: [3; 32],
            arm_trace: trace + 1,
            arm_seq: 10,
            nonce: 1,
            backend_incarnation: 2,
            projection_generation: 3,
            guard_iova: 0x1000,
            endpoint: 24,
        };
        let terminal = abi::gpu_progress::ProgressV1 {
            pid: arm.pid,
            trace,
            request_seq: 8,
            image: arm.image,
            stage: abi::gpu_progress::PARENT_RETIRED,
            transition: abi::gpu_progress::RETURNED,
            ordinal: 9,
            completed: 10,
            status: 0,
            monotonic_ms: 1,
            sample_seq: 1,
            loss: 0,
        };
        assert!(arm.canonical() && terminal.canonical());
        let mut queue = Channel::new();
        queue.armed = Some(arm);
        queue.arm_consumed = true;
        queue.progress.push_back(terminal);
        // Production rejects both duplicate and wrong-binding ARM through this
        // exact poison operation, even after terminal enqueue consumed binding.
        queue.poison();
        assert!(queue.take_armed(trace).is_none());
        assert!(queue.take_progress(trace).is_none());
        assert!(queue.poisoned && queue.arm_consumed);
        queue.progress.push_back(terminal);
        queue.armed = Some(arm);
        assert!(queue.take_armed(trace).is_none());
        assert!(queue.take_progress(trace).is_none());
    }
}
