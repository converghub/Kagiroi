#![no_std]

use kagiroi_rt::ipc::{DoorbellDecision, DoorbellGovernor, DoorbellGovernorConfig, DoorbellReason};
use kagiroi_rt::waitset::{without_cancel, WaitSetFlags};

#[allow(dead_code)]
pub fn verify_ipc_waitset_no_std_surface() {
    let mut governor = DoorbellGovernor::new(DoorbellGovernorConfig::conservative());
    let decision = governor.on_write(0, 1, 64);
    let _reason = match decision {
        DoorbellDecision::Signal { reason } => reason,
        DoorbellDecision::Noop => DoorbellReason::MaxWrites,
    };

    let _filtered = without_cancel(WaitSetFlags::EVENTFD | WaitSetFlags::CANCEL);
    governor.on_signal_result(true);
}
