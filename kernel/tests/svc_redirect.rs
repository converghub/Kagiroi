//! Experimental SVC redirect registrations (`kernel/src/proc/svc_redirect.rs`).
#[path = "../src/proc/svc_redirect.rs"]
mod svc_redirect;
use abi::svc_redirect::{SVC_REDIRECT_CONFIG_VERSION_V1, SvcRedirectConfigV1};
use svc_redirect::{SignalUpcallV1, SvcRedirectTableV1};

const PID: u32 = 0x0010_0123;
const ROOT: u64 = 0x4000_0000;

fn config() -> SvcRedirectConfigV1 {
    let mut c = SvcRedirectConfigV1 {
        version: SVC_REDIRECT_CONFIG_VERSION_V1,
        handler: 0x1000,
        ..Default::default()
    };
    c.mask[2] = 1 << (172 % 64);
    c
}

#[test]
fn malformed_registrations_and_other_generations_are_refused() {
    let table = SvcRedirectTableV1::<4096>::new();
    let mut bad = config();
    bad.handler = 0;
    assert_eq!(table.register(PID, ROOT, bad), Err(-abi::errno::EINVAL));
    assert_eq!(table.register(PID, 0, config()), Err(-abi::errno::EINVAL));
    assert_eq!(table.register(0, ROOT, config()), Err(-abi::errno::EINVAL));
    table.register(PID, ROOT, config()).unwrap();
    // The same slot under another PID generation sees nothing.
    let other = PID + 0x0010_0000;
    assert_eq!(other as usize % 4096, PID as usize % 4096);
    assert!(!table.maybe_registered(other));
    assert_eq!(table.lookup(other, ROOT), None);
    table.clear(other);
    assert_eq!(table.lookup(PID, ROOT), Some(config()));
    table.clear(PID);
    assert_eq!(table.lookup(PID, ROOT), None);
}

#[test]
fn a_clone_child_inherits_in_its_own_root_and_an_unregistered_parent_clears_the_slot() {
    let table = SvcRedirectTableV1::<4096>::new();
    let child = 0x0020_0456;
    table.register(PID, ROOT, config()).unwrap();
    table.inherit(PID, ROOT, child, ROOT + 0x2000);
    assert_eq!(table.lookup(child, ROOT + 0x2000), Some(config()));
    // A parent without a registration leaves the child without one.
    let stale_parent = 0x0030_0777;
    table.inherit(stale_parent, ROOT, child, ROOT + 0x2000);
    assert_eq!(table.lookup(child, ROOT + 0x2000), None);
}

fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("missing {signature}"));
    let end = start + source[start..].find("\n}\n").expect("function end");
    &source[start..end]
}

/// Observed on 4 cores: a user copy that other cores made unavailable for a
/// moment let one selected getpid run in the Kernel, and made one handler's
/// return call fail so the handler spun. A selected call must be repeated or
/// refused, never run by the Kernel.
#[test]
fn selected_calls_are_repeated_or_refused_never_run_by_the_kernel() {
    let source = include_str!("../src/arch/aarch64/syscall/trap_entry.rs");
    let enter = function_body(source, "fn svc_redirect_enter(");
    let selected = enter.find("if !config.selects(").expect("selection check");
    let after_selection = &enter[selected..];
    let first_exit = after_selection
        .find("return false;")
        .expect("unselected exit");
    assert!(
        !after_selection[first_exit + "return false;".len()..].contains("return false"),
        "a selected call falls through to the Kernel"
    );
    assert!(enter.contains("Err(()) => {\n            restart_trapped_svc();"));
    assert!(enter.contains("copy_bytes_to_user_classified(frame_at, bytes)"));
    assert!(enter.contains(
        "svc_redirect_copy_is_transient(failure, pid) => {\n            restart_trapped_svc();"
    ));
    let ret = function_body(source, "fn svc_redirect_return(");
    assert!(ret.contains("copy_bytes_from_user_classified(frame_at, &mut raw)"));
    assert!(ret.contains("svc_redirect_copy_is_transient(failure, pid) => {"));
    assert!(ret.contains("restart_trapped_svc();"));
    let lookup = include_str!("../src/proc/svc_redirect.rs");
    let current = function_body(lookup, "pub(crate) fn current(");
    assert!(current.contains("Result<Option<SvcRedirectConfigV1>, ()>"));
    assert!(current.contains("Err(())"));
}

/// The one exception: a thread's exit whose redirect frame cannot be written
/// (its own stack unmapped, musl's `__unmapself`) is not redirected.
#[test]
fn only_a_thread_exit_is_left_to_the_kernel_when_its_frame_cannot_be_written() {
    use svc_redirect::{UnwritableFrame, unwritable_frame};
    assert_eq!(svc_redirect::THREAD_EXIT_NR_V1, 93);
    assert_eq!(unwritable_frame(93), UnwritableFrame::Unredirected);
    // Every other call keeps EFAULT, exit_group included.
    for nr in [0, 56, 63, 64, 94, 98, 172, 215, 220, 222, 226, 435, 451] {
        assert_eq!(unwritable_frame(nr), UnwritableFrame::Refused, "{nr}");
    }
}

/// An exit whose frame can be written is redirected as before; only a frame
/// that cannot be written, and no moment's refusal, reaches the exception,
/// and the exception adds no way of ending a thread of its own.
#[test]
fn a_writable_exit_is_redirected_and_the_exception_reuses_the_ordinary_exit() {
    let source = include_str!("../src/arch/aarch64/syscall/trap_entry.rs");
    let enter = function_body(source, "fn svc_redirect_enter(");
    assert_eq!(
        enter
            .matches("return svc_redirect_unwritable(nr, tf)")
            .count(),
        2
    );
    let address = enter
        .find("let Some(frame_at) = svc_redirect_frame_address_v1(sp) else {")
        .unwrap();
    let copy = enter
        .find("copy_bytes_to_user_classified(frame_at, bytes)")
        .unwrap();
    let transient = enter
        .find("Err(failure) if svc_redirect_copy_is_transient(failure, pid) => {")
        .unwrap();
    let refused = enter
        .find("Err(_) => return svc_redirect_unwritable(nr, tf),")
        .unwrap();
    let handler = enter.find("pc = in(reg) config.handler").unwrap();
    assert!(address < copy && copy < transient && transient < refused && refused < handler);
    // A written frame goes on to the handler: no number is tested there.
    assert!(enter.contains("Ok(()) => {}"));
    assert!(!enter.contains("THREAD_EXIT_NR"));
    let unwritable = function_body(source, "fn svc_redirect_unwritable(");
    assert!(unwritable.contains("UnwritableFrame::Unredirected => false,"));
    assert!(unwritable.contains("tf.set_x(0, (-abi::errno::EFAULT) as u64);"));
    for own_exit in ["exit", "proc_", "futex", "clear_child_tid", "retire"] {
        assert!(
            !unwritable.replace("unwritable", "").contains(own_exit),
            "{own_exit}"
        );
    }
    // `false` reaches the ordinary dispatch, as for an unselected call.
    assert!(source.contains(
        "&& svc_redirect_enter(pid, nr, tf)\n        {\n            return;\n        }\n        crate::stop::stamp_progress("
    ));
}

/// The libOS text of the signal upcall tests (stage B2-1).
const TEXT: (u64, u64) = (0x3_31F0_0000, 0x3_31F4_0000);

fn libos_config() -> SvcRedirectConfigV1 {
    SvcRedirectConfigV1 {
        version: SVC_REDIRECT_CONFIG_VERSION_V1,
        handler: TEXT.0 + 0x40,
        passthrough_lo: TEXT.0,
        passthrough_hi: TEXT.1,
        ..Default::default()
    }
}

fn upcall() -> SignalUpcallV1 {
    SignalUpcallV1 {
        entry: TEXT.0 + 0x80,
        reserve: abi::signal_upcall::RESERVE_MIN_V1,
        synchronous: true,
        data_abort: false,
        guard_lo: 0x5000,
        guard_hi: 0x500c,
    }
}

#[test]
fn the_entry_belongs_to_the_redirect_registration_of_the_same_address_space() {
    let table = SvcRedirectTableV1::<4096>::new();
    // No redirect registration: nothing to name an entry in.
    assert_eq!(
        table.set_signal(PID, ROOT, upcall()),
        Err(-abi::errno::ENOENT)
    );
    table.register(PID, ROOT, libos_config()).unwrap();
    assert_eq!(table.lookup_signal(PID, ROOT), None);
    // The entry must lie in the libOS text (the passthrough range).
    let outside = SignalUpcallV1 {
        entry: TEXT.1,
        ..upcall()
    };
    assert_eq!(
        table.set_signal(PID, ROOT, outside),
        Err(-abi::errno::EINVAL)
    );
    let small = SignalUpcallV1 {
        reserve: 4096,
        ..upcall()
    };
    assert_eq!(table.set_signal(PID, ROOT, small), Err(-abi::errno::EINVAL));
    assert_eq!(
        table.set_signal(PID, ROOT + 0x1000, upcall()),
        Err(-abi::errno::ENOENT)
    );
    assert_eq!(table.set_signal(PID, ROOT, upcall()), Ok(()));
    assert_eq!(
        table.lookup_signal(PID, ROOT),
        Some((libos_config(), upcall()))
    );
    // Another address space (an exec) sees none and drops the registration.
    assert_eq!(table.lookup_signal(PID, ROOT + 0x1000), None);
    assert_eq!(table.lookup(PID, ROOT), None);
    // A new redirect registration drops the entry.
    table.register(PID, ROOT, libos_config()).unwrap();
    table.set_signal(PID, ROOT, upcall()).unwrap();
    table.register(PID, ROOT, libos_config()).unwrap();
    assert_eq!(table.lookup_signal(PID, ROOT), None);
}

#[test]
fn no_upcall_interrupts_the_libos_text_or_the_guard_range() {
    let (c, u) = (libos_config(), upcall());
    assert!(u.excludes(&c, TEXT.0));
    assert!(u.excludes(&c, TEXT.1 - 4));
    assert!(u.excludes(&c, 0x5008));
    assert!(!u.excludes(&c, TEXT.1));
    assert!(!u.excludes(&c, 0x500c));
    assert!(!u.excludes(&c, 0x40_0000));
}

#[test]
fn data_abort_requires_a_synchronous_entry_bound_to_the_same_root() {
    let table = SvcRedirectTableV1::<4096>::new();
    table.register(PID, ROOT, libos_config()).unwrap();
    let mut receiver = upcall();
    assert!(!receiver.data_abort);
    receiver.data_abort = true;
    receiver.synchronous = false;
    assert_eq!(
        table.set_signal(PID, ROOT, receiver),
        Err(-abi::errno::EINVAL)
    );
    receiver.synchronous = true;
    table.set_signal(PID, ROOT, receiver).unwrap();
    assert!(table.lookup_signal(PID, ROOT).unwrap().1.data_abort);
    table.register(PID, ROOT, libos_config()).unwrap();
    assert_eq!(table.lookup_signal(PID, ROOT), None);
}

#[test]
fn redirect_stacks_are_private_to_an_exact_task_and_registration() {
    use abi::svc_redirect::SvcRedirectStackV1 as Stack;
    let table = SvcRedirectTableV1::<32>::new();
    let area = Stack::new(0x8000, 0x2000).unwrap();
    let child = PID + 1;
    let other = PID + 32;
    assert!(table.set_stack(PID, ROOT, area).is_err());
    table.register(PID, ROOT, config()).unwrap();
    assert!(table.set_stack(other, ROOT, area).is_err());
    assert!(table.set_stack(PID, ROOT + 1, area).is_err());
    table.set_stack(PID, ROOT, area).unwrap();
    assert_eq!(table.target(PID, ROOT), Some((config(), area)));
    for root in [ROOT, ROOT + 0x2000] {
        table.inherit(PID, ROOT, child, root);
        assert_eq!(table.target(child, root), Some((config(), Stack::NONE)));
        table.set_stack(child, root, area).unwrap();
        table.clear(child);
        assert_eq!(table.target(child, root), None);
        assert_eq!(table.target(PID, ROOT), Some((config(), area)));
    }
    table.register(PID, ROOT, config()).unwrap();
    assert_eq!(table.target(PID, ROOT), Some((config(), Stack::NONE)));
    table.set_stack(PID, ROOT, area).unwrap();
    assert_eq!(table.target(PID, ROOT + 1), None);
    assert_eq!(table.target(PID, ROOT), None);
}

#[test]
fn a_redirect_preserves_the_interrupted_sp_and_never_reuses_a_nested_frame() {
    use abi::svc_redirect::{SvcRedirectStackV1 as Stack, svc_redirect_frame_address_v1};
    for (base, len) in [
        (0, 4096),
        (0x1000, 0),
        (0x1001, 4096),
        (0x1000, 4095),
        (0x1000, 544),
        (u64::MAX - 15, 4096),
        (1 << 56, 4096),
    ] {
        assert_eq!(Stack::new(base, len), None);
    }
    let cleared = Stack::new(0, 0).unwrap();
    let area = Stack::new(0x8000, 4096).unwrap();
    assert_eq!(cleared.select(512), Some(512));
    assert_eq!(area.select(512), Some(0x9000));
    assert_eq!(area.select(0x8000), None);
    assert_eq!(area.select(0x8000 + 559), None);
    assert_eq!(area.select(0x8000 + 560), Some(0x8000 + 560));
    for sp in 0x8000..=0x9000 {
        if let Some(top) = area.select(sp) {
            let frame = svc_redirect_frame_address_v1(top).unwrap();
            assert!(frame >= 0x8000 && frame + 560 <= sp);
        } else {
            assert!(sp < 0x8000 + 560);
        }
    }
    let trap = include_str!("../src/arch/aarch64/syscall/trap_entry.rs");
    let enter = function_body(trap, "fn svc_redirect_enter(");
    let mut tail = enter;
    for needle in [
        "current_target(pid)",
        "let interrupted_sp = sp;",
        "stack.select(interrupted_sp).unwrap_or(0)",
        "svc_redirect_frame_address_v1(sp)",
        "sp: interrupted_sp,",
        "copy_bytes_to_user_classified(frame_at, bytes)",
    ] {
        tail = tail.split_once(needle).expect("ordered redirect").1;
    }
    assert!(trap.contains("SVC_REDIRECT_OP_STACK_V1 if (3..6).all(|i| tf.x(i) == 0)"));
    assert!(trap.contains("validate_user_range(base, len as usize)"));
}
