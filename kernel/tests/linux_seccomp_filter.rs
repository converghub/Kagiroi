#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[path = "../src/cap/call_filter.rs"]
mod call_filter;
#[path = "../src/cap/call_filter_proof.rs"]
mod call_filter_proof;
#[path = "../src/proc/filter_program_input.rs"]
mod filter_program_input;
#[path = "../src/proc/call_judgment.rs"]
mod judged_call;
use abi::linux_seccomp as seccomp;
use call_filter_proof::MAX_PATH;
type Chain = call_filter_proof::Chain<{ seccomp::DATA_WORDS }>;
type Program = call_filter_proof::Program<{ seccomp::DATA_WORDS }>;

trait LinuxProofs {
    fn proves_unconditional_execve(&self) -> bool;
    fn proves_compat_ring(&self, op: u64) -> bool;
    fn proves_allow_aarch64_linux(&self, nr: u32, work_limit: usize) -> bool;
}

impl LinuxProofs for Chain {
    fn proves_unconditional_execve(&self) -> bool {
        self.proves_image_replacement()
    }

    fn proves_compat_ring(&self, op: u64) -> bool {
        abi::compat_connection::RingAdmissionV1::adoption(op, 0)
            .and_then(|request| request.proof())
            .is_some_and(|operation| self.proves_operation(operation.get()))
    }

    fn proves_allow_aarch64_linux(&self, nr: u32, work_limit: usize) -> bool {
        (nr as usize) < abi::syscall::SYS_GET_SCANCODE
            && self.proves(&seccomp::observation(nr), seccomp::MAX_INSNS, work_limit)
    }
}

fn program(ops: &[(u16, u8, u8, u32)]) -> Option<Program> {
    let mut wire = Vec::new();
    for &(code, yes, no, k) in ops {
        wire.extend(code.to_le_bytes());
        wire.extend([yes, no]);
        wire.extend(k.to_le_bytes());
    }
    abi::linux_seccomp::normalize_chunk(&mut wire)?;
    Program::decode(&wire)
}

#[test]
fn filters_evaluate_aarch64_words_and_both_conditional_targets() {
    let p = program(&[
        (0x20, 0, 0, 4),
        (0x15, 0, 3, 0xc00000b7),
        (0x20, 0, 0, 20),
        (0x45, 1, 0, 2),
        (0x06, 0, 0, seccomp::ALLOW),
        (0x06, 0, 0, seccomp::ERRNO | 13),
    ])
    .unwrap();
    assert_eq!(p.len(), 6);
    let mut data = [0u32; 16];
    assert_eq!(p.action(&data).errno(), Some(13));
    data[1] = 0xc00000b7;
    assert_eq!(p.action(&data).errno(), None);
    data[5] = 2;
    assert_eq!(p.action(&data).errno(), Some(13));
}

#[test]
fn filters_compare_an_argument_of_one_syscall() {
    let p = program(&[
        (0x20, 0, 0, 0), // syscall number
        (0x15, 0, 4, 198),
        (0x20, 0, 0, 16), // first argument
        (0x54, 0, 0, 3),
        (0x15, 0, 1, 1),
        (0x06, 0, 0, seccomp::ERRNO | 13),
        (0x06, 0, 0, seccomp::ALLOW),
    ])
    .unwrap();
    let chain = Chain::default().append(p).unwrap();
    let mut data = [0u32; 16];
    data[0] = 198;
    data[1] = 0xc000_00b7;
    assert_eq!(chain.action(&data).errno(), None);
    data[4] = 1;
    assert_eq!(chain.action(&data).errno(), Some(13));
}

#[test]
fn allow_proof_uses_exact_aarch64_arch_and_syscall_number() {
    for (arch, expected) in [(0xc000_00b7, true), (0xc000_003e, false)] {
        let filter = program(&[
            (0x20, 0, 0, 4),
            (0x15, 0, 4, arch),
            (0x20, 0, 0, 0),
            (0xa4, 0, 0, 63), // the selected number becomes a constant zero
            (0x15, 0, 1, 0),
            (0x06, 0, 0, seccomp::ALLOW),
            (0x06, 0, 0, seccomp::TRAP),
        ])
        .unwrap();
        let chain = Chain::default().append(filter).unwrap();
        assert_eq!(chain.proves_allow_aarch64_linux(63, MAX_PATH), expected);
        assert!(!chain.proves_allow_aarch64_linux(64, MAX_PATH));
    }
}

#[test]
fn allow_proof_does_not_assume_correlation_after_unknown_branches() {
    let filter = program(&[
        (0x20, 0, 0, 16),
        (0x15, 0, 2, 1),
        (0x15, 1, 0, 1),
        (0x06, 0, 0, seccomp::ERRNO | 1),
        (0x06, 0, 0, seccomp::ALLOW),
    ])
    .unwrap();
    let chain = Chain::default().append(filter).unwrap();
    let mut data = [0; 16];
    data[0] = 63;
    data[1] = 0xc000_00b7;
    for word in [0, 1, u32::MAX] {
        data[4] = word;
        assert_eq!(chain.action(&data).effect, abi::call_filter::Effect::Pass);
    }
    assert!(!chain.proves_allow_aarch64_linux(63, MAX_PATH));
}

#[test]
fn allow_proof_applies_work_limits_and_all_stacked_programs() {
    let p = |action| program(&[(6, 0, 0, action)]).unwrap();
    let empty = Chain::default();
    let always = empty.append(p(seccomp::ALLOW)).unwrap();
    assert!(!always.proves_allow_aarch64_linux(63, 0));
    assert!(always.proves_allow_aarch64_linux(63, 1));
    let stacked = always.append(p(seccomp::ALLOW)).unwrap();
    assert!(!stacked.proves_allow_aarch64_linux(63, 5));
    assert!(stacked.proves_allow_aarch64_linux(63, 6));
    let old_deny = empty.append(p(seccomp::ERRNO | 13)).unwrap();
    assert!(
        !old_deny
            .append(p(seccomp::ALLOW))
            .unwrap()
            .proves_allow_aarch64_linux(63, MAX_PATH)
    );
    assert!(
        !always
            .append(p(seccomp::ERRNO | 13))
            .unwrap()
            .proves_allow_aarch64_linux(63, MAX_PATH)
    );
}

#[test]
fn cached_execve_proof_checks_all_arguments_ips_and_installed_filters() {
    use abi::image_replacement::{NR_EXECVE_V1, NR_EXECVEAT_V1};
    use seccomp::{ALLOW, ERRNO};

    let all = || program(&[(0x06, 0, 0, ALLOW)]).unwrap();
    let base = Chain::default();
    assert!(!base.proves_unconditional_execve());
    assert!(base.append(all()).unwrap().proves_unconditional_execve());
    for offset in [8, 12, 16, 60] {
        let conditional = || {
            program(&[
                (0x20, 0, 0, 0),
                (0x15, 0, 3, NR_EXECVE_V1 as u32),
                (0x20, 0, 0, offset),
                (0x15, 0, 1, 0),
                (0x06, 0, 0, ERRNO | 13),
                (0x06, 0, 0, ALLOW),
            ])
            .unwrap()
        };
        for chain in [
            base.append(conditional()).unwrap().append(all()).unwrap(),
            base.append(all()).unwrap().append(conditional()).unwrap(),
        ] {
            assert!(chain.proves_allow_aarch64_linux(NR_EXECVEAT_V1 as u32, MAX_PATH));
            assert!(!chain.proves_unconditional_execve());
        }
    }
}

#[test]
fn cached_positioned_read_proof_keeps_every_installed_filter() {
    use abi::compat_connection::{
        OP_ADOPT_V1, OP_DATASYNC_V1, OP_PREAD_V1, OP_STAT_V1, OP_SYNC_V1, OP_WRITE_V1,
    };
    use seccomp::{ALLOW, ERRNO};

    let allow = [(0x06, 0, 0, ALLOW)];
    let reject = [(0x06, 0, 0, ERRNO | 13)];
    let number = [(0x20, 0, 0, 0), (0x15, 0, 1, 67), allow[0], reject[0]];
    let argument = [(0x20, 0, 0, 16), (0x15, 0, 1, 0), allow[0], reject[0]];
    let stack = |a, b| {
        Chain::default()
            .append(program(a).unwrap())
            .unwrap()
            .append(program(b).unwrap())
            .unwrap()
    };

    assert!(!Chain::default().proves_compat_ring(OP_PREAD_V1));
    let pread_only = stack(&number, &allow);
    assert!(pread_only.proves_compat_ring(OP_PREAD_V1));
    assert!(!pread_only.proves_compat_ring(OP_WRITE_V1));
    assert!(!stack(&number, &reject).proves_compat_ring(OP_PREAD_V1));
    assert!(!stack(&argument, &allow).proves_compat_ring(OP_PREAD_V1));

    let allows_all = stack(&allow, &allow);
    assert!(allows_all.proves_compat_ring(OP_STAT_V1));
    assert!(allows_all.proves_compat_ring(OP_WRITE_V1));
    assert!(!allows_all.proves_compat_ring(OP_ADOPT_V1));

    let except_statx = [(0x20, 0, 0, 0), (0x15, 0, 1, 291), reject[0], allow[0]];
    let except_fsync = [(0x20, 0, 0, 0), (0x15, 0, 1, 82), reject[0], allow[0]];
    assert!(!stack(&except_statx, &allow).proves_compat_ring(OP_STAT_V1));
    let flush = stack(&except_fsync, &allow);
    assert!(!flush.proves_compat_ring(OP_SYNC_V1));
    assert!(!flush.proves_compat_ring(OP_DATASYNC_V1));
}

#[test]
fn invalid_jumps_loads_actions_and_fallthrough_never_install() {
    let allow = (0x06, 0, 0, seccomp::ALLOW);
    for bad in [
        (0x20, 0, 0, 64),
        (0x20, 0, 0, 2),
        (0x05, 0, 0, 1),
        (0x05, 0, 0, u32::MAX),
        (0x15, 1, 0, 0),
        (0x15, 0, 1, 0),
        (0x06, 0, 0, 0x7fc00000),
        (0x24, 0, 0, 2), // unsupported ALU instruction
        (0xff, 0, 0, 0),
    ] {
        assert!(program(&[bad, allow]).is_none());
    }
    assert!(program(&[]).is_none());
    assert!(program(&[(0x00, 0, 0, 1)]).is_none());
    assert!(program(&vec![allow; seccomp::MAX_INSNS + 1]).is_none());
    assert!(Program::decode(&[0; 7]).is_none());
}

#[test]
fn sync_requires_an_existing_ancestor_and_newest_errno_wins() {
    let make = |err| program(&[(6, 0, 0, seccomp::ERRNO | err)]).unwrap();
    let none = Chain::default();
    let a = none.append(make(13)).unwrap();
    let b = a.append(make(1)).unwrap();
    let other = none.append(make(13)).unwrap();
    assert!(!none.same_installation(&none));
    assert!(a.same_installation(&a.clone()));
    assert!(!a.same_installation(&b));
    assert!(!a.same_installation(&other));
    assert!(none.is_ancestor_of(&a));
    assert!(a.is_ancestor_of(&a.clone()));
    assert!(a.is_ancestor_of(&b));
    assert!(!b.is_ancestor_of(&a));
    assert!(!other.is_ancestor_of(&a));
    assert_eq!(b.action(&[0; 16]).errno(), Some(1));
    assert_eq!(a.action(&[0; 16]).errno(), Some(13));
    assert!(b.installed());
}

#[test]
fn process_and_thread_termination_dominate_later_errno() {
    use abi::call_filter::Effect;
    use seccomp::{ERRNO, KILL_PROCESS, KILL_THREAD};
    let ret = |a| program(&[(6, 0, 0, a)]).unwrap();
    let thread = Chain::default()
        .append(ret(KILL_THREAD))
        .unwrap()
        .append(ret(ERRNO | 13))
        .unwrap();
    assert_eq!(thread.action(&[0; 16]).effect, Effect::StopThread);
    let group = thread
        .append(ret(KILL_PROCESS))
        .unwrap()
        .append(ret(KILL_THREAD))
        .unwrap();
    assert_eq!(group.action(&[0; 16]).effect, Effect::StopGroup);
}
#[test]
fn stacked_program_budget_includes_four_instructions_per_previous_program() {
    let allow = (6, 0, 0, seccomp::ALLOW);
    let full = || program(&vec![allow; seccomp::MAX_INSNS]).unwrap();
    let mut chain = Chain::default();
    for _ in 0..7 {
        chain = chain.append(full()).unwrap();
    }
    assert!(chain.append(full()).is_err());
    let tail = MAX_PATH - 7 * (seccomp::MAX_INSNS + 4);
    assert!(chain.append(program(&vec![allow; tail]).unwrap()).is_ok());
}

#[test]
fn native_calls_skip_the_linux_filter_and_follow_the_native_scope() {
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn before_syscall(",
        &[
            "Entry::Denied => return reject(tf, EPERM),",
            "Entry::Active(entry) => Some(entry),",
            "if pid.is_none() || nr >= abi::syscall::SYS_GET_SCANCODE {",
            "if let Some(filter) = &entry && nr == abi::syscall::SYS_EXO_IMAGE_REPLACEMENT_V1",
            "abi::image_replacement::own_arguments_v1(&registers())",
            "&& !filter.permits_reissue(Reissue::Image, return_pc)",
            "if (credential_custody::deny_unscoped_native(pid) || entry.is_some()) && !NATIVE_SCOPES",
            ".admits_confined(pid, nr, registers) { return reject(tf, EPERM); }",
            "return Some(false);",
            "let result = entry.filters.action(&invocation(nr, ip, &args));",
            "Effect::Pass => {",
            "TASKS.retain_pass(pid, &entry.filters, nr, args);",
        ],
    );
    for refusal in [
        "Entry::Fatal => return None,",
        "Effect::StopGroup | Effect::StopThread => { terminate(pid, result.effect == Effect::StopGroup); None }",
        "Effect::Upcall => { trap(tf, pid, nr, result.data, ip); None }",
        "Effect::ReturnError => reject(tf, result.errno().map_or(EPERM, |errno| errno as isize)),",
    ] {
        in_order(
            "proc/call_filter_active.rs",
            "pub(crate) fn before_syscall(",
            &[refusal],
        );
    }
    in_order(
        "proc/call_filter_active.rs",
        "fn permits_reissue(",
        &[
            "Reissue::Image => { let Some(ticket) = self.redirected else { return false; };",
            "u64::from(ticket.nr) != abi::image_replacement::NR_EXECVE_V1 && !self.filters.proves_image_replacement() { return false; }",
            "calls: &abi::image_replacement::JUDGED_EXEC_CALLS_V1, fd: None,",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "fn reject(",
        &["tf.set_x(0, -errno as u64); None"],
    );
    let denied = abi::call_filter::Outcome {
        effect: abi::call_filter::Effect::ReturnError,
        data: u16::MAX,
    };
    assert_eq!(denied.errno(), Some(4095));
    in_order(
        "proc/native_scope.rs",
        "fn admits_confined(",
        &[
            "pid.and_then(|id| self.get(id)).is_some_and(|scope| {",
            "native_scope_admits_confined_call_v1(scope, nr, &registers())",
        ],
    );
    // Installing appends a complete draft under the lock its admission is
    // repeated under, then takes the boot index away.
    in_order(
        "proc/filter_program_install.rs",
        "fn commit_program(",
        &[
            "admitted_draft(pid, state, root)?",
            "draft.token() != token || !draft.complete()",
            "state.restriction.draft.take()",
            "Program::decode(&draft.into_bytes())",
            "context.origin.synchronized()",
            "active::append_program(&mut states, pid, program, sync)?",
            "drop(states);",
            "crate::storage::boot_view_runtime::revoke_address_space(pid);",
        ],
    );
    let installer = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/proc/filter_program_install.rs"
    ))
    .unwrap();
    let install: String = installer
        .split_once("fn commit_program(")
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    let mut rest = install.split_once("Program::decode(").unwrap().1;
    for step in [
        "letroot=current()?;",
        "letmutstates=self.lock();",
        "admit(context,pid,state,root)?;",
        "active::append_program(",
    ] {
        rest = rest.split_once(step).unwrap_or_else(|| panic!("{step}")).1;
    }
    in_order(
        "proc/filter_program_install.rs",
        "fn admit<G>(",
        &[
            "context.root != root || context.programs != restriction.filters.programs_len()",
            "context.origin.effect(context.descriptor)",
            "active::admit_self_effect(pid, state, root, effect)?",
            "if !restriction.no_new_privileges {",
        ],
    );
    // A chunk is admitted before its copy and again before its write.
    in_order(
        "proc/filter_program_install.rs",
        "pub(crate) fn filter_program(",
        &[
            "credential_custody::check_live_scope(pid)?;",
            "admitted_draft(pid, state, root)?.can_write(token, offset, len)?",
            "io_copy::read_current(",
            "admitted_draft(pid, state, root)?;",
            "draft.write(token, offset, bytes)?;",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn filter_state(",
        &[
            "credential_custody::check_live_scope(pid)?;",
            "let root = judged_root(pid)",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn withhold(",
        &["state.restriction.withheld |= bits;"],
    );
}

#[test]
fn native_filter_installation_keeps_the_exact_form_ticket_and_subject() {
    use abi::linux_seccomp::*;
    use judged_call::{Judged, Use, ticketed};

    let descriptor = 0x3000;
    let root = 0x8000;
    for (origin, nr, first, second) in [
        (FilterOriginV1::Prctl, NR_PRCTL, PR_SET_SECCOMP, MODE_FILTER),
        (FilterOriginV1::Local, NR_SECCOMP, SET_MODE_FILTER, 0),
        (FilterOriginV1::Sync, NR_SECCOMP, SET_MODE_FILTER, 1),
    ] {
        let one = Judged {
            nr: nr as u32,
            args: [first, second, descriptor, 0, 0, 0],
            programs: 1,
            root,
        };
        assert!(ticketed(nr as usize));
        assert!(one.covers(1, root, Use::AppendFilter { origin, descriptor }));
        assert!(!one.covers(2, root, Use::AppendFilter { origin, descriptor }));
        assert!(!one.covers(1, root + 4096, Use::AppendFilter { origin, descriptor }));
        assert!(!one.covers(
            1,
            root,
            Use::AppendFilter {
                origin,
                descriptor: descriptor + 16
            }
        ));
        for other in [
            FilterOriginV1::Prctl,
            FilterOriginV1::Local,
            FilterOriginV1::Sync,
        ] {
            assert_eq!(
                one.covers(
                    1,
                    root,
                    Use::AppendFilter {
                        origin: other,
                        descriptor
                    }
                ),
                origin == other
            );
        }
    }
    let mut lock = Judged {
        nr: NR_PRCTL as u32,
        args: [PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0, 0],
        programs: 1,
        root,
    };
    assert!(lock.covers(1, root, Use::LockAuthority));
    lock.args[3] = 1;
    assert!(!lock.covers(1, root, Use::LockAuthority));
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn append_program<",
        &["owner.filters.append(program)", "note_installed();"],
    );
}

/// F1: a ticket is the Kernel's own judgment of one admitted call. It covers
/// that call's descriptor, a part of the transfer it names or its exact
/// arguments, only under the chain that judged it (an install makes it
/// unusable) and in the address space it was judged in (an exec does).
#[test]
fn a_judged_call_ticket_covers_only_its_own_call_chain_and_address_space() {
    use abi::compat_connection as ring;
    use judged_call::{Judged, Use, ticketed};
    // An install makes the chain longer: a ticket names the chain by its
    // length, which only grows.
    let allow = || program(&[(0x06, 0, 0, seccomp::ALLOW)]).unwrap();
    let one = Chain::default().append(allow()).unwrap();
    let two = one.append(allow()).unwrap();
    assert_eq!(
        (
            Chain::default().programs_len(),
            one.programs_len(),
            two.programs_len()
        ),
        (0, 1, 2)
    );
    let read = Judged {
        nr: 63,
        args: [5, 0x1000, 0x100, 0, 0, 0],
        programs: 2,
        root: 0x8000,
    };
    let part = |start, len| Use::Part {
        nr: 63,
        fd: 5,
        start,
        len,
    };
    assert!(read.covers(2, 0x8000, part(0x1000, 0x100)));
    assert!(read.covers(2, 0x8000, part(0x1080, 0x80)));
    assert!(read.covers(2, 0x8000, part(0x1000, 0)));
    assert!(!read.covers(2, 0x8000, part(0x1080, 0x81)));
    assert!(!read.covers(2, 0x8000, part(0xfff, 1)));
    assert!(!read.covers(2, 0x8000, part(u64::MAX, 2)));
    assert!(read.covers(2, 0x8000, Use::Descriptor { nr: 63, fd: 5 }));
    // Another descriptor, another call, another chain, another image.
    assert!(!read.covers(2, 0x8000, Use::Descriptor { nr: 63, fd: 6 }));
    assert!(!read.covers(2, 0x8000, Use::Descriptor { nr: 64, fd: 5 }));
    assert!(!read.covers(3, 0x8000, part(0x1000, 0x100)));
    assert!(!read.covers(2, 0x9000, part(0x1000, 0x100)));
    let unknown = Judged { root: 0, ..read };
    assert!(!unknown.covers(2, 0, part(0x1000, 0x100)));
    let overflow = Judged {
        args: [5, u64::MAX - 4, 0x100, 0, 0, 0],
        ..read
    };
    assert!(!overflow.covers(2, 0x8000, part(u64::MAX - 4, 4)));
    let write = Judged { nr: 64, ..read };
    let map_write = |range| Use::ExactTransfer { nr: 64, range };
    assert!(ticketed(64));
    assert!(write.covers(2, 0x8000, map_write([5, 0x1000, 0x100])));
    assert!(!write.covers(2, 0x8000, map_write([5, 0x1000, 0x80])));
    assert!(!write.covers(2, 0x8000, map_write([5, 0x1001, 0x100])));
    assert!(!write.covers(2, 0x8000, map_write([6, 0x1000, 0x100])));
    assert!(!read.covers(2, 0x8000, map_write([5, 0x1000, 0x100])));
    let fstat = Judged {
        nr: 80,
        args: [5, 0x2000, 0, 0, 0, 0],
        ..read
    };
    let pair = |second| Use::Pair {
        nr: 80,
        fd: 5,
        second,
    };
    assert!(fstat.covers(2, 0x8000, pair(0x2000)));
    assert!(!fstat.covers(2, 0x8000, pair(0x2008)));
    let capget_nr = abi::linux_credentials::NR_CAPGET as u32;
    let capset_nr = abi::linux_credentials::NR_CAPSET as u32;
    assert!(ticketed(capget_nr as usize) && ticketed(capset_nr as usize));
    let capset = Judged {
        nr: capset_nr,
        args: [0x2000, 0x2010, 0, 0, 0, 0],
        ..read
    };
    let effect = |nr, header, data| Use::Pair {
        nr,
        fd: header,
        second: data,
    };
    assert!(capset.covers(2, 0x8000, effect(capset_nr, 0x2000, 0x2010)));
    assert!(!capset.covers(2, 0x8000, effect(capget_nr, 0x2000, 0x2010)));
    assert!(!capset.covers(2, 0x8000, effect(capset_nr, 0x2008, 0x2010)));
    assert!(!capset.covers(2, 0x8000, effect(capset_nr, 0x2000, 0x2018)));
    assert!(!capset.covers(3, 0x8000, effect(capset_nr, 0x2000, 0x2010)));
    // Calls whose effect hides in an offset, a vector or a flag word are not
    // ticketed: pread64, pwrite64, lseek, ftruncate, readv, writev, the stat
    // of a name.
    let file_calls = [57, 61, 63, 64, 80, 82, 83];
    assert_eq!(ring::RING_TICKET_ALIASES_V1.map(|(_, nr)| nr), file_calls);
    assert!(file_calls.into_iter().all(|nr| ticketed(nr as usize)));
    for nr in [46, 62, 67, 68, 79, 291] {
        assert!(!ticketed(nr), "{nr}");
    }
    // Stage U-0: the calls a channel operation stands for are kept too, and
    // such a ticket is used only by its own calls on its own descriptor.
    for nr in [59, 65, 66, 199, 206, 207, 211, 212, 269] {
        assert!(ticketed(nr), "{nr}");
    }
    let writev = Judged {
        nr: 66,
        args: [7, 0x3000, 2, 0, 0, 0],
        ..read
    };
    let send = |fd| Use::Call {
        calls: abi::channel::judged_v1(abi::channel::OP_SEND_V1),
        fd,
    };
    let recv = Use::Call {
        calls: abi::channel::judged_v1(abi::channel::OP_RECV_V1),
        fd: Some(7),
    };
    assert!(writev.covers(2, 0x8000, send(Some(7))));
    assert!(!writev.covers(2, 0x8000, send(Some(8))));
    assert!(!writev.covers(2, 0x8000, recv));
    assert!(!writev.covers(3, 0x8000, send(Some(7))));
    let pipe2 = Judged {
        nr: 59,
        args: [0x4000, 0, 0, 0, 0, 0],
        ..read
    };
    let create = Use::Call {
        calls: abi::channel::judged_v1(abi::channel::OP_CREATE_V1),
        fd: None,
    };
    assert!(pipe2.covers(2, 0x8000, create));
    assert!(!writev.covers(2, 0x8000, create));
    // Stage B3: an mmap, brk or mremap the chain admitted stands for the
    // fixed-form calls the libOS issues for it, and for no other call.
    for nr in [214, 216, 222] {
        assert!(ticketed(nr), "{nr}");
    }
    for nr in [215, 226, 233] {
        assert!(!ticketed(nr), "{nr}");
    }
    let memory = |nr| Use::Memory { nr };
    let brk = Judged {
        nr: 214,
        args: [0x3_3000_1000, 0, 0, 0, 0, 0],
        ..read
    };
    assert!(brk.covers(2, 0x8000, memory(222)));
    assert!(brk.covers(2, 0x8000, memory(215)));
    assert!(!brk.covers(2, 0x8000, memory(216)));
    assert!(!brk.covers(2, 0x8000, memory(226)));
    assert!(!brk.covers(3, 0x8000, memory(222)));
    assert!(!brk.covers(2, 0x9000, memory(222)));
    let mmap = Judged { nr: 222, ..brk };
    assert!(mmap.covers(2, 0x8000, memory(222)));
    assert!(!mmap.covers(2, 0x8000, memory(215)));
    // Bundle 2: an object the Kernel does not map is copied by the libOS
    // into anonymous pages (pread64, then the final protection).
    assert!(mmap.covers(2, 0x8000, memory(67)));
    assert!(mmap.covers(2, 0x8000, memory(226)));
    assert!(!brk.covers(2, 0x8000, memory(67)));
    let mremap = Judged { nr: 216, ..brk };
    assert!(mremap.covers(2, 0x8000, memory(216)));
    assert!(mremap.covers(2, 0x8000, memory(226)));
    assert!(!mremap.covers(2, 0x8000, memory(67)));
    // A transfer's ticket admits no memory call.
    assert!(!read.covers(2, 0x8000, memory(222)));
    assert!(!writev.covers(2, 0x8000, memory(215)));
    // Stage U-3: bind and listen stand for a publication on their socket,
    // connect, a FIFO's openat and a named send for an opening or an offer,
    // accept and accept4 for the receive of a connection.
    for nr in [56, 200, 201, 202, 203, 242] {
        assert!(ticketed(nr), "{nr}");
    }
    let listen = Judged {
        nr: 201,
        args: [5, 16, 0, 0, 0, 0],
        ..read
    };
    let publish = |fd| Use::Call {
        calls: abi::channel::judged_v1(abi::channel::OP_PUBLISH_V1),
        fd,
    };
    let offer = Use::Call {
        calls: abi::channel::judged_v1(abi::channel::OP_OFFER_V1),
        fd: None,
    };
    assert!(listen.covers(2, 0x8000, publish(Some(5))));
    assert!(!listen.covers(2, 0x8000, publish(Some(6))));
    assert!(!listen.covers(2, 0x8000, offer));
    let connect = Judged {
        nr: 203,
        args: [5, 0x5000, 110, 0, 0, 0],
        ..read
    };
    assert!(connect.covers(2, 0x8000, offer));
    assert!(!connect.covers(2, 0x8000, publish(Some(5))));
    let accept = Judged {
        nr: 242,
        args: [5, 0, 0, 0x800, 0, 0],
        ..read
    };
    let take = Use::Call {
        calls: abi::channel::judged_objects_v1(abi::channel::OP_RECV_V1),
        fd: Some(5),
    };
    assert!(accept.covers(2, 0x8000, take));
    assert!(!connect.covers(2, 0x8000, take));
    assert_eq!(ring::ticket_linux_call_v1(ring::OP_READ_V1), Some(63));
    assert_eq!(ring::ticket_linux_call_v1(ring::OP_STAT_V1), Some(80));
    for op in [
        ring::OP_PREAD_V1,
        ring::OP_PWRITE_V1,
        ring::OP_SEEK_V1,
        ring::OP_TRUNCATE_V1,
        ring::OP_ADOPT_V1,
    ] {
        assert_eq!(ring::ticket_linux_call_v1(op), None, "{op}");
    }
}

#[test]
fn a_ticket_is_taken_only_from_an_admitted_call_and_checked_after_the_proof() {
    in_order(
        "proc/call_filter_active.rs",
        "fn retain_pass(",
        &[
            "let root = judged_root(pid);",
            "filter.filters.same_installation(chain)",
            "filter.judged = Some(Judged {",
            "programs: chain.programs_len(),",
        ],
    );
    let active = include_str!("../src/proc/call_filter_active.rs");
    assert_eq!(active.matches("judged = Some(").count(), 1);
    assert_eq!(active.matches(".retain_pass(").count(), 1);
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn bind_child(",
        &["self.end_ticket();"],
    );
    // A memory call the ticket stands for skips the chain only in its fixed
    // form, from the libOS's text, on the ticket of this chain and address
    // space; every other call is judged.
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn before_syscall(",
        &[
            "entry.permits_reissue(Reissue::Memory(nr, &args), || ip)",
            "let result = entry.filters.action(&invocation(nr, ip, &args));",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "fn permits_reissue(",
        &[
            "Reissue::Memory(nr, args) => { let Some(ticket) = self.judged",
            "!abi::linux_memory::reissue_in_fixed_form_v1(nr, args)",
            "(ticket, Use::Memory { nr })",
            "Reissue::Image => { let Some(ticket) = self.redirected",
            "!ticket.covers(self.filters.programs_len(), judged_root(self.pid), used)",
            "let site = return_pc().wrapping_sub(4);",
            "super::svc_redirect::current(self.pid)",
            "config.passthrough_lo <= site && site < config.passthrough_hi",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "fn covered_ticket(",
        &["ticket.covers(self.filters.programs_len(), root, used)"],
    );
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn admit_call(",
        &[
            "if !installed(pid) { return Ok(None); }",
            "let states = TASKS.lock();",
            "filter.require_live(pid)?",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "fn require_live(",
        &["if pending(pid).is_some() || self.terminating_group.is_some()"],
    );
}

#[test]
fn a_native_identity_update_keeps_the_exact_linux_subject_slots_and_bank() {
    use abi::linux_credentials::{NR_SETRESGID, NR_SETRESUID};
    use judged_call::{Judged, Use};

    let root = 0x4000;
    let mut judged = Judged {
        nr: NR_SETRESUID as u32,
        args: [u64::MAX, 1000, 1001, 0, 0, 0],
        programs: 2,
        root,
    };
    assert!(judged_call::ticketed(NR_SETRESUID as usize));
    assert!(judged_call::ticketed(NR_SETRESGID as usize));
    let requested = [None, Some(1000), Some(1001)];
    let uid = Use::IdentityUpdate {
        user: true,
        ids: requested,
    };
    let gid = Use::IdentityUpdate {
        user: false,
        ids: requested,
    };
    assert!(judged.covers(2, root, uid));
    assert!(!judged.covers(2, root, gid));
    assert!(!judged.covers(3, root, uid));
    assert!(!judged.covers(2, 0x5000, uid));
    assert!(!judged.covers(
        2,
        root,
        Use::IdentityUpdate {
            user: true,
            ids: [Some(0), Some(1000), Some(1001)],
        },
    ));
    judged.nr = NR_SETRESGID as u32;
    assert!(judged.covers(2, root, gid));
    assert!(!judged.covers(2, root, uid));
}

#[test]
fn namespace_update_requires_an_exact_write_and_capset_cannot_reuse_capget() {
    use abi::linux_credentials::{NR_CAPGET, NR_CAPSET};
    use abi::proc_self::{CAPABILITIES_ATTENUATE_V1, CAPABILITIES_CHECK_V1, CAPABILITIES_READ_V1};
    use judged_call::Use;

    let args = [7, 0x3000, 32, 0, 0, 0];
    let transfer = |writing, start, len| Use::namespace_transfer(writing, [7, start, len]);
    assert!(transfer(false, 0x3001, 31).matches(63, &args));
    assert!(!transfer(false, 0x3001, 32).matches(63, &args));
    assert!(transfer(true, 0x3000, 32).matches(64, &args));
    assert!(!transfer(true, 0x3000, 31).matches(64, &args));
    assert!(!transfer(true, 0x3000, 32).matches(63, &args));
    assert!(!Use::namespace_transfer(true, [8, 0x3000, 32]).matches(64, &args));

    let request = |op, record| Use::capability_access(op, 7, 0x3000, record);
    let read = request(CAPABILITIES_READ_V1, 0x4000).unwrap();
    let write = request(CAPABILITIES_ATTENUATE_V1, 0x4000).unwrap();
    assert!(read.matches(NR_CAPGET as u32, &args));
    assert!(!read.matches(NR_CAPSET as u32, &args));
    assert!(write.matches(NR_CAPSET as u32, &args));
    assert!(!write.matches(NR_CAPGET as u32, &args));
    assert!(!write.matches(NR_CAPSET as u32, &[7, 0x3010, 32, 0, 0, 0]));
    assert!(!write.matches(NR_CAPSET as u32, &[8, 0x3000, 32, 0, 0, 0]));
    assert_eq!(request(CAPABILITIES_CHECK_V1, 0), Some(write));
    assert!(request(CAPABILITIES_CHECK_V1, 1).is_none());
    assert!(request(u64::MAX, 0).is_none());
}

#[test]
fn opening_a_namespace_requires_the_original_open_call_and_flags() {
    use judged_call::{Judged, Use};

    let root = 0x4000;
    let mut judged = Judged {
        nr: 56,
        args: [u64::MAX, 0x8000, 0o2000000, 0, 0, 0],
        programs: 1,
        root,
    };
    assert!(judged_call::ticketed(56));
    let matching = Use::OpenNamespace {
        directory: u64::MAX,
        name: 0x8000,
        flags: 0o2000000,
    };
    assert!(judged.covers(1, root, matching));
    for wrong in [
        Use::OpenNamespace {
            directory: 0,
            name: 0x8000,
            flags: 0o2000000,
        },
        Use::OpenNamespace {
            directory: u64::MAX,
            name: 0x8001,
            flags: 0o2000000,
        },
        Use::OpenNamespace {
            directory: u64::MAX,
            name: 0x8000,
            flags: 0o2000002,
        },
    ] {
        assert!(!judged.covers(1, root, wrong));
    }
    judged.nr = 48;
    assert!(!judged.covers(1, root, matching));
}

#[test]
fn creating_a_user_domain_keeps_the_judged_unshare_flags_and_root() {
    use abi::linux_credentials::{CLONE_NEWUSER, NR_UNSHARE};
    use judged_call::{Judged, Use};

    let mut judged = Judged {
        nr: NR_UNSHARE as u32,
        args: [CLONE_NEWUSER, 0, 0, 0, 0, 0],
        programs: 1,
        root: 0x4000,
    };
    assert!(judged_call::ticketed(NR_UNSHARE as usize));
    assert!(judged.covers(1, 0x4000, Use::CreateUserDomain));
    assert!(!judged.covers(1, 0x5000, Use::CreateUserDomain));
    assert!(!judged.covers(2, 0x4000, Use::CreateUserDomain));
    judged.args[0] |= 0x200;
    assert!(!judged.covers(1, 0x4000, Use::CreateUserDomain));
    judged.args[0] = CLONE_NEWUSER;
    judged.nr = 220;
    assert!(!judged.covers(1, 0x4000, Use::CreateUserDomain));
}
