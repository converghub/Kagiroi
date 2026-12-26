//! PSCI SYSTEM_OFF and SYSTEM_RESET as one authenticated Kernel operation.
//!
//! EL0 cannot issue HVC or SMC, so a libOS cannot end the machine by itself.
//! When to end it, what to save first and whom to ask stay outside the Kernel:
//! it only admits the one process that owns the machine's lifecycle.

use super::fdt::PsciMethod;
#[cfg(feature = "aarch64-live-kernel")]
use super::machine_power_core::PSCI_SYSTEM_RESET;
use super::machine_power_core::{MachinePowerCallerV1, PsciConduitV1, admit};
use core::sync::atomic::{AtomicU8, Ordering};

const CONDUIT_HVC: u8 = 1;
const CONDUIT_SMC: u8 = 2;

static PSCI_CONDUIT: AtomicU8 = AtomicU8::new(0);

/// Boot reports the conduit it read from the device tree, and again when a
/// CPU_ON showed that the other one is the working one.
pub(super) fn set_psci_conduit(method: PsciMethod) {
    let value = match method {
        PsciMethod::Hvc => CONDUIT_HVC,
        PsciMethod::Smc => CONDUIT_SMC,
    };
    PSCI_CONDUIT.store(value, Ordering::Release);
}

fn conduit() -> Option<PsciConduitV1> {
    match PSCI_CONDUIT.load(Ordering::Acquire) {
        CONDUIT_HVC => Some(PsciConduitV1::Hvc),
        CONDUIT_SMC => Some(PsciConduitV1::Smc),
        _ => None,
    }
}

/// Returns only when the request was refused or the firmware did not perform it.
pub(super) fn sys_exo_machine_power_v1(operation: u64, reserved: [u64; 5]) -> isize {
    let pid = crate::proc::current_pid();
    let caller = MachinePowerCallerV1 {
        pid,
        generation_admitted: pid.is_some_and(|pid| {
            crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_exact(
                pid,
            )
            .is_some()
        }),
    };
    let (function, conduit) = match admit(
        operation,
        reserved,
        caller,
        crate::storage::ORCHESTRATOROS_PID,
        conduit(),
    ) {
        Ok(admitted) => admitted,
        Err(error) => return error,
    };
    // SAFETY: a function that ends the machine or changes nothing.
    unsafe { firmware(function, conduit) };
    // A performed request ends this machine. Whatever came back is a refusal.
    -abi::errno::EIO
}

/// Starts the machine again, for a Kernel that stopped. Returns only when the
/// firmware did not.
#[cfg(feature = "aarch64-live-kernel")]
pub(super) fn restart() {
    if let Some(conduit) = conduit() {
        // SAFETY: as above; nothing of this Kernel is to go on.
        unsafe { firmware(PSCI_SYSTEM_RESET, conduit) };
    }
}

unsafe fn firmware(function: u64, conduit: PsciConduitV1) {
    // SAFETY: the conduit is the one this machine's firmware answers on.
    unsafe {
        match conduit {
            PsciConduitV1::Hvc => core::arch::asm!(
                "dsb sy",
                "hvc #0",
                inlateout("x0") function => _,
                out("x1") _, out("x2") _, out("x3") _,
                options(nostack, preserves_flags)
            ),
            PsciConduitV1::Smc => core::arch::asm!(
                "dsb sy",
                "smc #0",
                inlateout("x0") function => _,
                out("x1") _, out("x2") _, out("x3") _,
                options(nostack, preserves_flags)
            ),
        }
    }
}
