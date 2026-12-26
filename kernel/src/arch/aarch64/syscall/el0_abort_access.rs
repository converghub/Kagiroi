//! How an instruction or data abort taken from EL0 reads to the page-fault
//! path, as x86-like #PF bits: bit 0 protection (1) or translation (0),
//! bit 1 write, bit 2 user.
//!
//! A data abort raised by a cache-maintenance instruction (`dc cvau`,
//! `ic ivau`, ...) sets ISS.CM and reports WnR = 1, but the instruction only
//! needs the page to be readable. It is therefore not a write: a libOS that
//! maintains the instruction cache over a lazily mapped executable page must
//! get the page mapped, not a SIGSEGV for writing to read-only memory.

const EC_DATA_ABORT_LOWER: u64 = 0x24;
const EC_DATA_ABORT_SAME: u64 = 0x25;
const ISS_WNR: u64 = 1 << 6;
const ISS_CM: u64 = 1 << 8;

pub fn el0_abort_pf_code_v1(ec: u64, esr: u64) -> u32 {
    let iss = esr & 0x01ff_ffff;
    let fsc = iss & 0x3f;
    let mut code = 1 << 2;
    if matches!(ec, EC_DATA_ABORT_LOWER | EC_DATA_ABORT_SAME)
        && iss & ISS_WNR != 0
        && iss & ISS_CM == 0
    {
        code |= 1 << 1;
    }
    if !matches!(fsc, 0b000100..=0b000111) {
        code |= 1;
    }
    code
}

/// Where a process goes on when it ends its page-fault upcall: `None` at the
/// faulting access, or at the `(pc, sp, x0)` it names. It could jump there
/// itself in EL0; only the end of the upcall needs the Kernel.
pub fn resume_after_fault(pc: u64, sp: u64, value: u64) -> Result<Option<(u64, u64, u64)>, isize> {
    if (pc, sp) == (0, 0) {
        return Ok(None);
    }
    if pc == 0 || sp == 0 || pc & 3 != 0 || sp & 15 != 0 {
        return Err(abi::errno::EINVAL);
    }
    Ok(Some((pc, sp, value)))
}

/// Bind the failure to this exact trap before sampling the remaining
/// registers. The PC is the one captured for the original memory attempt.
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(super) fn bind_failure(
    record: Option<abi::fatal_page_fault_failure::Record>,
    pid: u32,
    far: u64,
    code: u32,
    elr: u64,
    esr: u64,
    registers: impl FnOnce() -> (u64, u64),
) -> Option<abi::fatal_page_fault_failure::Record> {
    let mut failure = record
        .filter(|failure| failure.pid == pid && failure.address == far && failure.code == code)?;
    failure.elr = elr;
    failure.esr = esr;
    (failure.ttbr0_root, failure.spsr) = registers();
    Some(failure)
}

/// Only a lower-EL A64 data access with a valid FAR. Exclude table walks,
/// cache maintenance, external errors and non-translation/permission faults.
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(super) fn precise_data_access(esr: u64) -> bool {
    (esr >> 26) & 63 == EC_DATA_ABORT_LOWER
        && esr & (1 << 25) != 0
        && esr & (1 << 10 | 1 << 9 | ISS_CM | 1 << 7) == 0
        && matches!(esr & 63, 4..=7 | 12..=15)
}

/// Only an unresolved protection failure bound to the original trap can
/// be offered to a data-abort receiver.
#[cfg(kagiroi_linux_personality_active)]
pub(super) enum UserFault {
    Memory(Option<abi::fatal_page_fault_failure::Record>),
    Instruction(u64),
}

#[cfg(kagiroi_linux_personality_active)]
pub(super) fn handle_user_fault(
    tf: &mut crate::arch::aarch64::usermode::TrapFrame,
    pid: u32,
    far: u64,
    esr: u64,
    elr: u64,
    fault: UserFault,
) -> bool {
    use abi::signal_upcall::{InstructionSignalV1, SIGKILL, SIGSEGV, SyncCauseV1};
    if pid == 0 || crate::proc::is_reserved_pid(pid) {
        return false;
    }
    if let UserFault::Memory(Some(ref r)) = fault
        && r.site == abi::fatal_page_fault_failure::Site::VmaProtection
        && precise_data_access(esr)
        && crate::proc::event_upcall::data_abort(tf, r)
    {
        return true;
    }
    let (signal, require_row, failure) = match fault {
        UserFault::Memory(record) => (SIGSEGV as u8, far >= 0x1000, record),
        UserFault::Instruction(spsr) => {
            let ec = (esr >> 26) & 0x3f;
            let instruction = match ec {
                0 | 0x1d => Some(InstructionSignalV1::Illegal),
                0x3c if crate::proc::resident_task::linux_proc_image_enrolled(pid) => {
                    Some(InstructionSignalV1::Breakpoint)
                }
                _ => None,
            };
            let (signal, name) = if let Some(signal) = instruction {
                let cause = SyncCauseV1::Instruction {
                    signal,
                    address: elr,
                    esr,
                };
                if crate::proc::event_upcall::synchronous(pid, tf, elr, spsr, cause) {
                    return true;
                }
                (signal as u8, signal.diagnostic_name())
            } else {
                (SIGKILL as u8, "SIGKILL")
            };
            crate::serial_println!(
                "[LINUX][{}] terminate pid={} ec=0x{:x} esr=0x{:x} far=0x{:x} elr=0x{:x} status={}",
                name,
                pid,
                ec,
                esr,
                far,
                elr,
                crate::proc::exit_completion_value::ExitReason::Signal(signal)
            );
            (signal, false, None)
        }
    };
    crate::proc::thread_exit::force_exit_group_from_fault(tf, pid, signal, require_row, failure)
}
