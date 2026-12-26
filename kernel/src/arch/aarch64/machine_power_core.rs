//! Admission of the one machine power operation. The caller passes nothing but
//! the operation: who may ask is the Kernel's own observation of the current
//! process, so no token, PID or pointer from user space grants it.

use abi::errno::{EINVAL, ENOSYS, EPERM};
use abi::syscall::{MACHINE_POWER_OP_OFF_V1, MACHINE_POWER_OP_RESTART_V1};

/// How this machine reaches its PSCI firmware. EL0 can use neither conduit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PsciConduitV1 {
    Hvc,
    Smc,
}

pub(super) const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;
pub(super) const PSCI_SYSTEM_RESET: u64 = 0x8400_0009;

/// What the Kernel knows about the process that entered it.
#[derive(Clone, Copy)]
pub(super) struct MachinePowerCallerV1 {
    pub(super) pid: Option<u32>,
    /// The process is a current member of a published execution generation.
    /// It says that this PID is live and published, not who it is: programs
    /// have such an admission too. Who it is follows from the reserved PID.
    pub(super) generation_admitted: bool,
}

/// The firmware function and conduit of an admitted request, else an errno.
pub(super) fn admit(
    operation: u64,
    reserved: [u64; 5],
    caller: MachinePowerCallerV1,
    lifecycle_owner_pid: u32,
    conduit: Option<PsciConduitV1>,
) -> Result<(u64, PsciConduitV1), isize> {
    // Authority first: a caller without it learns nothing about the arguments.
    if caller.pid != Some(lifecycle_owner_pid) || !caller.generation_admitted {
        return Err(-EPERM);
    }
    if reserved != [0; 5] {
        return Err(-EINVAL);
    }
    let function = match operation {
        MACHINE_POWER_OP_OFF_V1 => PSCI_SYSTEM_OFF,
        MACHINE_POWER_OP_RESTART_V1 => PSCI_SYSTEM_RESET,
        _ => return Err(-EINVAL),
    };
    Ok((function, conduit.ok_or(-ENOSYS)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: u32 = 1;
    const OWNER_CALLER: MachinePowerCallerV1 = MachinePowerCallerV1 {
        pid: Some(OWNER),
        generation_admitted: true,
    };

    #[test]
    fn only_the_admitted_lifecycle_owner_reaches_the_firmware() {
        let ask = |pid, generation_admitted| {
            admit(
                MACHINE_POWER_OP_OFF_V1,
                [0; 5],
                MachinePowerCallerV1 {
                    pid,
                    generation_admitted,
                },
                OWNER,
                Some(PsciConduitV1::Hvc),
            )
        };
        assert_eq!(
            ask(Some(OWNER), true),
            Ok((PSCI_SYSTEM_OFF, PsciConduitV1::Hvc))
        );
        assert_eq!(ask(Some(OWNER), false), Err(-EPERM));
        assert_eq!(ask(None, true), Err(-EPERM));
        // Services, the LinuxCompat server and Linux programs are not the owner,
        // also when they belong to the same published generation.
        for pid in [0, 2, 3, 4, 5, 4102, (1 << abi::proc::PID_INDEX_BITS_V1) | 1] {
            assert_eq!(ask(Some(pid), true), Err(-EPERM), "pid={pid}");
            assert_eq!(ask(Some(pid), false), Err(-EPERM), "pid={pid}");
        }
    }

    #[test]
    fn each_operation_names_one_firmware_function_and_nothing_else_is_accepted() {
        let ask = |operation, reserved| {
            admit(
                operation,
                reserved,
                OWNER_CALLER,
                OWNER,
                Some(PsciConduitV1::Smc),
            )
        };
        assert_eq!(
            ask(MACHINE_POWER_OP_OFF_V1, [0; 5]),
            Ok((PSCI_SYSTEM_OFF, PsciConduitV1::Smc))
        );
        assert_eq!(
            ask(MACHINE_POWER_OP_RESTART_V1, [0; 5]),
            Ok((PSCI_SYSTEM_RESET, PsciConduitV1::Smc))
        );
        for operation in [0, 3, PSCI_SYSTEM_OFF, u64::MAX] {
            assert_eq!(ask(operation, [0; 5]), Err(-EINVAL));
        }
        for index in 0..5 {
            let mut reserved = [0; 5];
            reserved[index] = 1;
            assert_eq!(ask(MACHINE_POWER_OP_OFF_V1, reserved), Err(-EINVAL));
        }
    }
}
