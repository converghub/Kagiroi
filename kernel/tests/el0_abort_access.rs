//! EL0 abort classification (`kernel/src/arch/aarch64/syscall/el0_abort_access.rs`).
#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[path = "../src/arch/aarch64/syscall/el0_abort_access.rs"]
mod el0_abort_access;
use el0_abort_access::{el0_abort_pf_code_v1, resume_after_fault};

const USER: u32 = 1 << 2;
const WRITE: u32 = 1 << 1;
const PROTECTION: u32 = 1;

#[test]
fn cache_maintenance_on_an_unmapped_page_is_a_read_fault() {
    // Observed: `ic ivau` on a lazily mapped RX memfd page, ESR 0x92000147
    // (data abort from EL0, CM = 1, WnR = 1, translation fault level 3).
    assert_eq!(el0_abort_pf_code_v1(0x24, 0x9200_0147), USER);
}

#[test]
fn plain_stores_and_loads_keep_their_direction() {
    // WnR = 1 without CM: a store into an unmapped page.
    assert_eq!(el0_abort_pf_code_v1(0x24, 0x9200_0047), USER | WRITE);
    // WnR = 0: a load.
    assert_eq!(el0_abort_pf_code_v1(0x24, 0x9200_0007), USER);
    // Permission fault level 3 on a store.
    assert_eq!(
        el0_abort_pf_code_v1(0x24, 0x9200_004f),
        USER | WRITE | PROTECTION
    );
}

#[test]
fn instruction_aborts_are_never_writes() {
    // Instruction abort from EL0; bit 6 has no WnR meaning there.
    assert_eq!(el0_abort_pf_code_v1(0x20, 0x8200_0047), USER);
    assert_eq!(el0_abort_pf_code_v1(0x20, 0x8200_000f), USER | PROTECTION);
}

/// A process that gives up the work a fault stopped names where it goes on.
#[test]
fn a_fault_upcall_ends_at_the_access_or_where_the_process_says() {
    assert_eq!(resume_after_fault(0, 0, 0), Ok(None));
    // What x2 holds says nothing about where to go on.
    assert_eq!(resume_after_fault(0, 0, 7), Ok(None));
    let (pc, sp) = (0x1000_0040, 0x7fff_0010);
    assert_eq!(resume_after_fault(pc, sp, 9), Ok(Some((pc, sp, 9))));
    for (pc, sp) in [(pc, 0), (0, sp), (pc + 2, sp), (pc, sp + 8)] {
        assert_eq!(resume_after_fault(pc, sp, 0), Err(abi::errno::EINVAL));
    }
}

/// An EL0 synchronous exception of a user process that no handler took ends
/// that process's thread group as a kill. A core stop parks the core with
/// interrupts masked, and every later Linux thread-group exit waits for it
/// forever: only reserved services (and no current process) reach it.
#[test]
fn unhandled_el0_sync_exceptions_end_the_process_before_any_core_stop() {
    let trap = include_str!("../src/arch/aarch64/syscall/trap_entry.rs");
    let tail = trap.split_once("\"[EXC] el0 sync ec=").unwrap().1;
    let handled = tail.find("handle_user_fault(").unwrap();
    let stop = tail
        .find("crate::stop::kernel_stop_with(&request)")
        .unwrap();
    assert!(handled < stop && tail[handled..stop].contains("return;"));

    let bridge = include_str!("../src/arch/aarch64/syscall/el0_abort_access.rs");
    let dispatch = bridge
        .split_once("pub(super) fn handle_user_fault(")
        .unwrap()
        .1;
    let dispatch = dispatch.split_once("\n}\n").unwrap().0;
    assert_eq!(dispatch.matches("return false").count(), 1);
    in_order(
        "arch/aarch64/syscall/el0_abort_access.rs",
        "pub(super) fn handle_user_fault(",
        &[
            "if pid == 0 || crate::proc::is_reserved_pid(pid) { return false; }",
            "0x3c if crate::proc::resident_task::linux_proc_image_enrolled(pid) =>",
            "_ => None",
            "crate::proc::event_upcall::synchronous(pid, tf, elr, spsr, cause)",
            "(SIGKILL as u8, \"SIGKILL\")",
            "crate::proc::thread_exit::force_exit_group_from_fault(",
        ],
    );
}

/// The SCTLR_EL1 value `calc_sctlr` returns, read from the product source
/// (the kernel binary is not a host test target): each `const NAME: u64` is
/// the OR of its `1 << N` terms and the final expression ORs named constants.
fn product_sctlr_el1() -> u64 {
    let source = include_str!("../src/arch/aarch64/mmu.rs");
    let body = source
        .split_once("fn calc_sctlr() -> u64 {")
        .unwrap()
        .1
        .split_once("\n}\n")
        .unwrap()
        .0;
    let shifts = |text: &str| -> u64 {
        text.split("1 << ")
            .skip(1)
            .map(|rest| {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                1u64 << digits.parse::<u32>().unwrap()
            })
            .fold(0, |value, bit| value | bit)
    };
    let mut constants = std::collections::HashMap::new();
    let mut expression = String::new();
    for line in body.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("const ") {
            let (name, value) = rest.split_once(": u64 =").unwrap();
            constants.insert(name.to_owned(), shifts(value));
        } else if !line.starts_with("//") {
            expression.push_str(line);
        }
    }
    expression
        .split('|')
        .map(|name| constants[name.trim()])
        .fold(0, |value, constant| value | constant)
}

/// EL0 WFI and WFE stay trapped (SCTLR_EL1.nTWI and nTWE clear) and the trap
/// completes them at the next instruction, before the unhandled-exception
/// end: a process that only waits is neither ended nor able to stop the core,
/// and none sleeps in EL0 where its SIGKILL could stay unfinished.
#[test]
fn el0_wait_hints_trap_and_complete_without_stop_or_end() {
    const NTWI: u64 = 1 << 16;
    const NTWE: u64 = 1 << 18;
    let sctlr = product_sctlr_el1();
    assert_eq!(sctlr & (NTWI | NTWE), 0, "EL0 WFI/WFE must trap");

    let trap = include_str!("../src/arch/aarch64/syscall/trap_entry.rs");
    let generic = trap
        .split_once("// Instruction/Data abort from EL0")
        .unwrap()
        .1;
    let (before, after) = generic.split_once("if ec == 0x01 {").unwrap();
    let (wait, after) = after.split_once("\n    }\n").unwrap();
    assert!(!before.contains("kernel_stop"));
    assert!(wait.contains("\"msr elr_el1, {pc}\", pc = in(reg) pc.wrapping_add(4)"));
    assert!(wait.trim_end().ends_with("return;"));
    for forbidden in ["kernel_stop", "force_exit", "handle_user_fault"] {
        assert!(!wait.contains(forbidden), "{forbidden}");
    }
    assert!(after.contains("handle_user_fault("));
}

#[test]
fn only_a_matching_page_failure_gets_the_actual_trap_registers() {
    use abi::fatal_page_fault_failure::{Record, Site};
    let record = Record {
        pid: 4103,
        address: 0xff0,
        code: 6,
        site: Site::InputRange,
        errno: None,
        authority_site: None,
        allocator_error: None,
        identity: None,
        elr: 0,
        esr: 0,
        ttbr0_root: 0,
        spsr: 0,
    };
    for mismatch in [
        None,
        Some(Record {
            pid: 8199,
            ..record
        }),
        Some(Record {
            address: 0x1000,
            ..record
        }),
        Some(Record { code: 4, ..record }),
    ] {
        assert!(
            el0_abort_access::bind_failure(
                mismatch,
                4103,
                0xff0,
                6,
                0x2000,
                0x92000046,
                || panic!("an unrelated failure must not sample registers"),
            )
            .is_none()
        );
    }
    let bound =
        el0_abort_access::bind_failure(Some(record), 4103, 0xff0, 6, 0x2000, 0x92000046, || {
            (0x9000, 0x40)
        })
        .unwrap();
    assert_eq!(
        bound,
        Record {
            elr: 0x2000,
            esr: 0x92000046,
            ttbr0_root: 0x9000,
            spsr: 0x40,
            ..record
        }
    );
}

#[test]
fn only_precise_el0_access_faults_can_be_offered_for_delivery() {
    use el0_abort_access::precise_data_access;
    for iss in 0..2048 {
        let denied = matches!(iss & 63, 4..=7 | 12..=15) && iss < 128;
        assert_eq!(precise_data_access(0x9200_0000 | iss), denied);
        for other in [0x9000_0000, 0x9600_0000, 0x8200_0000] {
            assert!(!precise_data_access(other | iss));
        }
    }
}
