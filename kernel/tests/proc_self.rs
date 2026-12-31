//! Process facts for the libOS's `/proc` (stages 5d-1 and 5d-2,
//! `abi::proc_self`, native 674): the Kernel answers for the caller, and of
//! another process only whether the caller sees it with its ids and what it
//! published. It creates read-only content and may retain the existing
//! direction of a held byte stream. The adapter's checks are verified in
//! its sources. Host only: no guest progress is established.

#![feature(allocator_api)]

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;

#[test]
fn every_operation_acts_on_the_caller_alone_and_refuses_unused_registers() {
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn syscall(",
        &[
            "crate::proc::is_reserved_pid(*pid)",
            "wire::OP_GROUP_V1 if a[3] | a[4] | a[5] == 0 => TASKS.group(pid,",
            "wire::OP_REOPEN_MEMORY_V1 if a[3] | a[4] | a[5] == 0 =>",
            "wire::OP_REOPEN_STREAM_V1 if a[3] | a[4] | a[5] == 0 =>",
            "_ => Err(-abi::errno::EINVAL)",
        ],
    );
    for operation in [
        "wire::OP_REGIONS_V1 if a[4] | a[5] == 0 => regions(",
        "wire::OP_PUBLISH_V1 if a[3] | a[4] | a[5] == 0 => TASKS.publish(pid,",
        "wire::OP_IMAGE_RECORD_V1 if a[4] | a[5] == 0 => image_record(pid, a[1], a[2], a[3])",
        "wire::OP_DATA_LIMIT_V1 if a[3] | a[4] | a[5] == 0 => { crate::memory::data_ceiling::set_data_limit(pid, a[1], a[2])",
        "wire::OP_CREATE_USER_DOMAIN_V1 if a[1] | a[2] | a[3] | a[4] | a[5] == 0 => { TASKS.create_user_domain(pid)",
    ] {
        in_order(
            "proc/view_output.rs",
            "pub(crate) fn syscall(",
            &[operation],
        );
    }
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn regions(",
        &["current_user_regions()"],
    );
    assert_eq!(
        abi::native_scope::native_class_v1(abi::syscall::SYS_EXO_PROC_SELF_V1),
        abi::native_scope::NATIVE_CLASS_SELF_V1
    );
}

#[test]
fn cpu_selection_and_observation_are_checked_self_operations() {
    in_order(
        "sched/reservation.rs",
        "pub fn update(owner_pid:",
        &[
            "if slot.owner_pid.load(Ordering::Acquire) != owner_pid",
            "super::config::guard_reservation(",
            "apply_spec(slot, spec, now)",
        ],
    );
    in_order(
        "sched/reservation.rs",
        "pub fn attach(owner_pid:",
        &[
            "super::config::guard_reservation(",
            "slot.attached_pid.compare_exchange(",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn select_cpus(",
        &[
            "call_filter_active::admit_call(pid, &wire::SELECT_CPUS_LINUX_CALLS_V1, None)?;",
            "crate::sched::config::select_cpus(pid, requested)",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn running_cpu(pid: u32)",
        &[
            "call_filter_active::admit_call(pid, &wire::RUNNING_CPU_LINUX_CALLS_V1, None)?;",
            "crate::sched::arch::current_core_id()",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn syscall(",
        &[
            "crate::proc::is_reserved_pid(*pid)",
            "wire::OP_SELECT_CPUS_V1 if a[2] | a[3] | a[4] | a[5] == 0 => select_cpus(pid, a[1])",
            "wire::OP_RUNNING_CPU_V1 if a[1] | a[2] | a[3] | a[4] | a[5] == 0 => running_cpu(pid)",
        ],
    );
    in_order(
        "proc/clone_child.rs",
        "pub(crate) fn inherit_resources(",
        &[
            "mask & EXECUTION_CLONE_RESOURCE_INHERIT_SCHED_CONFIG_V1 != 0",
            "crate::sched::config::prepare_affinity_transfer(pid, child_pid).ok_or(-EBUSY)?.commit()",
        ],
    );
    in_order(
        "arch/aarch64/usermode/context.rs",
        "pub(crate) fn retirement_safe_point_before_exception_return(",
        &[
            "before_linux_user_return(",
            "selection_excludes_core(current, core)",
            "|| !save_user_context(current, tf)",
            "crate::sched::arch::wake_pid_with_outcome(current)",
            "WakePublicationV1::Rejected(_)",
            "park_core_with_saved_context(core); return;",
        ],
    );
}

/// Taking in orphans is a word of the caller's own group about itself: a
/// filter may refuse it, a new group starts without it, and an ending group
/// looks it up in its own domain only.
#[test]
fn a_group_asks_for_orphans_only_for_itself_and_passes_the_mark_to_no_clone() {
    in_order(
        "proc/view_output.rs",
        "fn adoption(pid: u32",
        &[
            "wire::adoption_v1(request).ok_or(-abi::errno::EINVAL)?",
            "admit_call(pid, &wire::ADOPTION_LINUX_CALLS_V1, None)?",
            "TASKS.adoption(pid, request)",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn clone_child(",
        &["child.adopts = false;", "child.bind_child("],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn adopt_after_exit<",
        &[
            "if init == Some(pid)",
            "child_completion::adopter(pid, parent, init, states.len()",
            "group.pid_ns.domain_id() == domain",
            "Some((group.proc_image.ppid, same, group.adopts))",
            "child.proc_image.ppid = adopter",
            "child_completion::adopt_children(pid, adopter)",
        ],
    );
}

#[test]
fn one_opaque_record_follows_only_the_committed_successor_and_not_a_clone() {
    in_order(
        "proc/view_output.rs",
        "fn image_record(",
        &[
            "wire::image_record_args_v1(op, address, length)",
            "io_copy::capture_input(NR, address, length as usize)?",
            "core::mem::replace(&mut state.proc_image.outgoing, next)",
            "states.get(&pid).ok_or(-ESRCH)?.proc_image.arrived.clone()",
            "if bytes.len() > length as usize",
            "io_copy::write_current(NR, address, &bytes)?",
            "Arc::ptr_eq(r, &bytes)",
            "*record = None",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn clone_child(",
        &[
            "child.proc_image.outgoing = None",
            "child.proc_image.arrived = None",
            "child.proc_image.tgid = child_group",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn prepare_exchange<A>(",
        &[
            "let states = image_prepare_guard(&self.rows)?",
            "admit(state)?",
            "outgoing: None",
            "arrived: state.proc_image.outgoing.clone()",
            "next: Some((image, maps, attachment))",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn commit_after_selector<T>(",
        &[
            "assert!(self.materialized)",
            "self.next.take()",
            "self.states.get_mut(&self.pid)",
            "state.replace_proc_image(next_image)",
        ],
    );
}

#[test]
fn allocation_bounds_are_checked_and_exchanged_under_the_callers_table_lock() {
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn syscall(",
        &[
            "wire::OP_DESCRIPTOR_BOUNDS_V1 if a[4] | a[5] == 0 =>",
            "descriptor_bounds(pid, a[1], a[2], a[3])",
            "_ => Err(-abi::errno::EINVAL)",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn descriptor_bounds(",
        &[
            "op == wire::BOUNDS_READ_V1 && current | maximum == 0",
            "wire::descriptor_bounds_word_v1(current, maximum).is_none()",
            "vfork_parent_of_v1(pid).is_some()",
            "workspace_runtime::scope_is_stale(pid)",
            "TASKS.with_self_effect(pid, None, |state|",
            "directory_context::confined(state)",
            "let mut table = state.fds.lock()",
            "(Some(old), wire::BOUNDS_INIT_V1) => return result(old)",
            "(None, _) => return Err(-abi::errno::ENOENT)",
            "table.set_bounds(requested)?",
            "result(previous)",
        ],
    );
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn copy_form(",
        &[
            "self.get(fd).ok_or(-abi::errno::EBADF)?",
            "floor.is_some_and(|n| !self.allows_number(n))",
            "return Err(-abi::errno::EINVAL)",
            ".copy_lowest(fd, floor, mark)",
            ".ok_or(-abi::errno::EMFILE)?",
        ],
    );
    in_order(
        "ipc/channel_io.rs",
        "pub(crate) fn deliver<S: Clone, const FIRST: i32>(",
        &[
            "if objects.len() > room { answer.flags |= wire::RECV_DROPPED_V1",
            "let requested = objects.len()",
            "let table = publish(&mut self, objects)",
            "if self.published.len() < requested { answer.flags |= wire::RECV_DROPPED_V1",
            "self.report(&table, info, answer)",
        ],
    );
}

#[test]
fn new_opens_keep_independent_state_but_aliases_use_the_captured_description() {
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn fresh(",
        &[
            "flags: flags & !abi::linux_descriptor::WRITABLE",
            "shared: Arc::new(OpenState",
            "AtomicU32::new(flags & abi::linux_descriptor::WRITABLE)",
            "position: crate::storage::read_cursor::ReadCursor::new()",
        ],
    );
    in_order(
        "proc/descriptor_io.rs",
        "pub(crate) fn apply(",
        &[
            "entry.word() & !form::MARK",
            "entry.set_marked(mark)",
            "entry.set_word(bits)",
        ],
    );
    in_order(
        "proc/descriptor_io.rs",
        "pub(crate) fn transfer_captured<T: Tables>(",
        &[
            "fds.get(fd).cloned()",
            "let append = entry.word() & abi::linux_descriptor::APPEND",
            "shared_object_io::write(obj, &entry.shared.position",
            "shared_object_io::read(obj, &entry.shared.position",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "fn capture(",
        &[
            "table.lock().get(fd).cloned()",
            "entry.word() & !(O_CLOEXEC",
            "entry = FdEntry::fresh(FdKind::WorkspaceSync",
            "subject.can_send(carrier, namespace, &entry)",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "pub(crate) fn end_with_flags(",
        &[
            "table.get(fd)",
            "FdKind::Channel { channel, end }",
            "entry.word()",
        ],
    );
    in_order(
        "arch/aarch64/fido_device.rs",
        "pub(crate) fn held(",
        &["table.get(fd)?", "FdKind::FidoRaw", "entry.word()"],
    );
    in_order(
        "arch/aarch64/fido_events.rs",
        "fn open_events<S: Subjects>(",
        &[
            "flags & !wire::EVENTS_CLOEXEC_V1",
            "S::with_fds(pid",
            "fds.alloc(FdEntry::fresh(FdKind::Bell",
        ],
    );
    in_order(
        "cap/domain_objects.rs",
        "fn install_domain_object(",
        &[
            "FdKind::UserMapping",
            "self.fds.lock().alloc(FdEntry::fresh(kind, flags))",
        ],
    );
    in_order(
        "sched/wait_request.rs",
        "fn bell_create(",
        &[
            "FdEntry::fresh(FdKind::Bell",
            "entry(bell::End::First, O_RDONLY)",
            "entry(bell::End::Second, O_WRONLY)",
            "fds.install_pair(entries",
        ],
    );
}

#[test]
fn implicit_number_floor_changes_only_for_a_live_private_table_and_resets_on_exec() {
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn syscall(",
        &[
            "wire::OP_DESCRIPTOR_FLOOR_V1 if a[2] | a[3] | a[4] | a[5] == 0 =>",
            "descriptor_floor(pid, a[1])",
            "_ => Err(-abi::errno::EINVAL)",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn descriptor_floor(",
        &[
            "vfork_parent_of_v1(pid).is_some()",
            "workspace_runtime::scope_is_stale(pid)",
            "TASKS.with_self_effect(pid, None, |state|",
            "directory_context::confined(state)",
            "Arc::strong_count(&state.fds) != 1",
            "state.fds.lock().set_floor(bound)",
        ],
    );
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn commit(&mut self, fds:",
        &[
            "let mut table = fds.lock()",
            "table.detach_prepared(",
            "table.restore_floor()",
        ],
    );
}

#[test]
fn namespace_objects_require_a_live_scope_and_judgments_follow_the_actual_operation() {
    in_order(
        "proc/view_output.rs",
        "fn namespace_object(",
        &[
            "!credential_custody::changed(pid)",
            "workspace_runtime::scope_is_stale(pid)",
        ],
    );
    in_order(
        "cap/domain_objects.rs",
        "fn open_domain_object(",
        &[
            "flags & ACCESS == ACCESS",
            "let root = judged_root(pid)",
            "let states = self.lock()",
            "directory_context::confined(state)",
            "Use::OpenNamespace",
            "admit_self_effect(pid, state, root, effect)?",
            "state.install_domain_object(object, flags)",
        ],
    );
    in_order(
        "cap/domain_objects.rs",
        "fn with_map",
        &[
            "states.get(&pid)",
            "fds.get(range[0] as i32)",
            "admit_self_effect(pid, state, root, Use::namespace_transfer(writing, range))?",
            "map.owned_by(&state.user_ns)",
            "entry.flags & abi::linux_descriptor::ACCESS",
            "operation(map, entry.resource_id)",
        ],
    );
    in_order(
        "cap/domain_objects.rs",
        "fn domain_authority(",
        &[
            "if !credential_custody::changed(pid)",
            "Use::capability_access(op, header, data, record)",
            "let root = judged_root(pid)",
            "read_current(SELF_NR, record, &mut raw)?",
            "self.update_subject(pid, root, effect, |state|",
            "target != state.pid_ns.local_tid(pid)",
            "state.user_ns.attenuate(",
            "write_current(SELF_NR, record, &raw)?",
        ],
    );
}

#[test]
fn reopening_a_stream_retains_a_live_direction_and_allocates_fresh_status() {
    in_order(
        "proc/view_output.rs",
        "fn reopen_stream(",
        &[
            "wire::reopen_stream_v1(number, word)",
            "vfork_parent_of_v1(pid)",
            "scope_is_stale(pid)",
            "TASKS.with_self_effect(pid, None, |state|",
            "directory_context::confined(state)",
            "credential_custody::changed(pid)",
            "let domain = state.pid_ns.domain_id();",
            "state.fds.lock().reopen_stream(fd, request, domain)",
        ],
    );
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn reopen_stream(",
        &[
            "self.is_companion(fd)",
            "self.get(fd).ok_or(-abi::errno::ENOENT)?",
            "channel_end(entry).ok_or(refused)?",
            "channel.byte_stream(end).ok_or(refused)?",
            "channel.is_named(end)",
            "channel.is_named(end.peer())",
            "channel.reopened(end, domain, |receives, sends|",
            "request.serves(entry.flags, receives, sends)",
            "ok_or(-abi::errno::EACCES)?",
            "channel: channel.clone(), end,",
            "self.alloc(FdEntry::fresh(kind, request.word()))",
        ],
    );
    // Only an unrestricted maker of a byte stream leaves its domain on it.
    in_order(
        "ipc/resident_channel.rs",
        "fn maker_domain(",
        &[
            "credential_custody::changed(pid)",
            "return None;",
            "!directory_context::confined(state)",
            "state.pid_ns.domain_id()",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "pub(crate) fn create(",
        &["if records == 0 { maker_domain(pid) } else { None }"],
    );
}

#[test]
fn memory_reopen_keeps_the_authority_checks_inside_the_resource_owner() {
    in_order(
        "proc/view_output.rs",
        "fn reopen_memory(",
        &[
            "wire::reopen_memory_v1(number, mark)",
            "vfork_parent_of_v1(pid)",
            "scope_is_stale(pid)",
            "TASKS.with_self_effect(pid, None, |state|",
            "directory_context::confined(state)",
            "state.fds.lock().reopen_memory(fd, state.creds, Ok(mark))",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn with_self_effect<T>(",
        &[
            "judged_root(pid)",
            "let states = self.lock()",
            "states.get(&pid)",
            "admit_self_effect(pid, state, root, effect)?",
            "state.restriction.require_live(pid)?",
            "state.restriction.filters.installed()",
            "return Err(-abi::errno::EOPNOTSUPP)",
            "apply(state)",
        ],
    );
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn reopen_memory(",
        &[
            "self.get(fd).ok_or(-abi::errno::ENOENT)?",
            "let FdKind::Shm { obj } = &entry.kind",
            "!abi::linux_descriptor::readable(entry.flags)",
            "!obj.lock().accessible_memfd(subject)",
            "self.alloc(FdEntry::fresh(kind, flags))",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn file_range(",
        &[
            "abi::linux_descriptor::range_command_v1(a[2], &raw)",
            "Use::FileRange",
            "TASKS.with_self_effect(pid, Some(effect)",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "fn directory(",
        &[
            "Use::ExactTransfer",
            "TASKS.with_self_effect(pid, Some(effect)",
        ],
    );
    for op in 0..=4 {
        for cmd in [4, 5, 6, 7, 5 + (1u64 << 32)] {
            let mut raw = [0; abi::proc_self::RANGE_BYTES_V1];
            raw[0] = op;
            let valid = matches!((cmd, op), (5, 1) | (6, 2 | 3));
            assert_eq!(abi::linux_descriptor::range_command_v1(cmd, &raw), valid);
            raw[3] = 1;
            assert!(!abi::linux_descriptor::range_command_v1(cmd, &raw));
        }
    }
}

/// A changed root sees no process; restricted credentials see their own
/// thread group only, by the ABI's rule (tested there and here).
#[test]
fn another_process_is_seen_only_as_the_kernel_decides_and_its_bytes_are_not_read() {
    in_order(
        "proc/view_output.rs",
        "fn viewer(",
        &[
            "if state.fs.lock().rooted { return Err(-abi::errno::ENOENT); }",
            "let restricted = crate::cap::credential_custody::changed(caller);",
        ],
    );
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn capture_peer<",
        &["wire::peer_visible(restricted, own, group, number)"],
    );
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn capture_peers<",
        &["wire::peer_visible(restricted, own, tid, number)"],
    );
    in_order(
        "proc/view_output.rs",
        "pub(crate) fn write_peer(",
        &[
            "if !committed(task) {",
            "wire::PEER_DECLARATION_V1 => declaration.as_deref()",
        ],
    );
    for signature in ["fn peer(", "fn peer_list("] {
        in_order(
            "proc/view_output.rs",
            signature,
            &["Self::viewer(pid, &states)"],
        );
    }
    assert!(!abi::proc_self::peer_visible(false, 10, 20, 0));
    assert!(!abi::proc_self::peer_visible(true, 10, 20, 20));
}

/// The Kernel keeps the fact of a changed root, its admission and what a jail
/// must not reach. Every task sharing the root loses the boot index before
/// chroot returns.
#[test]
fn a_changed_root_is_the_kernels_fact_and_no_name_in_it_is_the_kernels() {
    in_order(
        "proc/directory_context.rs",
        "fn narrow_directory(",
        &[
            "if !state.user_ns.can_chroot() || state.creds.holds_root_id() { return Err(-abi::errno::EPERM);",
            "Arc::ptr_eq(&task.fs, &state.fs)",
            "state.fs.lock().narrow_root(group_threads)?;",
            "for &tid in &holders { tag_jailed(tid); }",
            "drop(states); for tid in holders { revoke(tid); }",
        ],
    );
    in_order(
        "proc/directory_context.rs",
        "fn inherit_directory_context(",
        &[
            "admit_cross_group(",
            "row.fs = next; if confined(row) { tag_jailed(child); }",
        ],
    );
    // A jailed task's name calls are refused before anything else.
    in_order(
        "cap/credential_custody.rs",
        "pub(crate) fn route(",
        &[
            "wire::directory_action(nr, TASKS.rooted_directory(pid), args)",
            "DirectoryAction::Reject(error) => return finish(tf, Completed::Jail, error)",
            "fido_root(pid, nr, tf)",
            "match call {",
        ],
    );
    use abi::linux_entry::{DirectoryAction::Reject, directory_action};
    for (nr, error) in [(221, abi::errno::ENOENT), (56, abi::errno::EACCES)] {
        assert_eq!(directory_action(nr, true, [0; 6]), Reject(-error));
    }
    // No image replacement, no boot index, no files or workspace connection.
    in_order(
        "proc/own_image_custody.rs",
        "fn check_exec_context(",
        &["if super::directory_context::confined(state) { return Err(-abi::errno::ENOENT);"],
    );
    in_order(
        "storage/boot_view_runtime.rs",
        "fn admitted(pid: u32)",
        &["directory_context::jailed(pid) { return Err(-abi::errno::EPERM); }"],
    );
    for signature in [
        "fn files_admitted(",
        "fn workspace_live(",
        "fn caller_stamp(",
    ] {
        in_order(
            "proc/resident_connections.rs",
            signature,
            &["directory_context::jailed(pid)"],
        );
    }
}

/// A filtered caller writes only for the write or writev its filter admitted.
/// A caller with changed credentials reaches its explicit binding alone.
#[test]
fn the_console_op_writes_only_the_callers_bytes_to_its_own_binding_or_the_device() {
    in_order(
        "proc/view_output.rs",
        "fn console(pid: u32,",
        &[
            "call_filter_active::admit_call(pid, &wire::CONSOLE_LINUX_CALLS_V1, Some(fd))?",
            "console_input::write(",
        ],
    );
    in_order(
        "log/console_input.rs",
        "pub(crate) fn write(",
        &[
            "wire::console_device_admits_v1(restricted, has_explicit_stdout_sink(pid))",
            "return Err(-EACCES);",
            "write_device(src, len)",
        ],
    );
    in_order(
        "log/console_input.rs",
        "fn write_route(",
        &["ExplicitStdout::capture(pid).ok_or(-EACCES)"],
    );
    in_order(
        "log/arch/aarch64.rs",
        "pub fn try_push_for_pid(",
        &[
            "begin_runtime_generation_operation(pid)",
            "route_owner_is_exact(pid)",
            "if route != 1",
            "try_push_sink(",
        ],
    );
}

/// A newborn task (a clone's child, an initial image) has its thread metadata
/// before it can run, whatever its first call is. No reader depends on a lazy
/// creation.
#[test]
fn a_task_has_its_thread_metadata_from_birth() {
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn clone_child(",
        &[
            "child.user_ns = domains.user;",
            "child.pid_ns = domains.member;",
            "child.pid_exit = domains.peer;",
            "child.bind_child(child_pid, child_group);",
            "child.proc_image.tgid = child_group;",
            "plan.linux_parent_group_id",
            "thread_membership::birth(child_pid, child_group);",
            "proc_state.insert(child_pid, child)",
            "self.inherit_directory_context(",
        ],
    );
    for (signature, publication) in [
        ("pub(crate) fn register_initial(", "slot.insert(state)"),
        (
            "pub(crate) fn install_image(",
            "entry.replace_proc_image(image)",
        ),
    ] {
        in_order(
            "proc/task_resources.rs",
            signature,
            &[
                ".bind_initial(pid)?;",
                "thread_membership::birth(pid, pid);",
                publication,
            ],
        );
    }
    in_order(
        "proc/thread_exit.rs",
        "pub(crate) fn linux_unregister_thread(pid: u32)",
        &["membership::retire(pid)"],
    );
    in_order(
        "proc/thread_membership.rs",
        "pub(crate) fn retire(",
        &["rows.remove(&pid)"],
    );
    in_order(
        "cap/domain_objects.rs",
        "fn create_user_domain(",
        &[
            "if !credential_custody::changed(pid) { return Err(-abi::errno::EPERM); }",
            "let Some(single_thread) = thread_membership::is_single(pid) else {",
            "if !single_thread { return Err(-abi::errno::EINVAL); }",
            "self.update_subject(pid, root, Use::CreateUserDomain, |state|",
            "state.prepare_user_domain()?; directory_context::detach_for_domain(&mut state.fs)?; state.user_ns = user;",
        ],
    );
}

mod sync {
    pub(crate) use spin::Mutex;
}

#[path = "../src/proc/directory_context.rs"]
mod directory_context;

/// Exercise the same context used for execution birth and root narrowing.
mod fs_context {
    use super::directory_context::{FsContext, SharedFsContext, admit_cross_group, child_context};
    use spin::Mutex;
    use std::sync::Arc;

    fn child_of(
        parent: &SharedFsContext,
        share: bool,
        same_group: bool,
        shared_vm: bool,
        root_ids: bool,
        group_threads: usize,
    ) -> Result<SharedFsContext, isize> {
        child_context(parent, share, same_group, shared_vm, || {
            admit_cross_group(root_ids, group_threads)
        })
    }

    fn context(cwd: &str) -> SharedFsContext {
        Arc::new(Mutex::new(FsContext::new(cwd.to_string())))
    }

    #[test]
    fn domain_change_detaches_cross_group_contexts_without_changing_their_contents() {
        use super::directory_context::detach_for_domain;
        let parent = context("/home");
        let mut own = parent.clone();
        detach_for_domain(&mut own).unwrap();
        assert!(Arc::ptr_eq(&own, &parent));
        let mut other = child_of(&parent, true, false, true, false, 1).unwrap();
        assert!(Arc::ptr_eq(&other, &parent));
        detach_for_domain(&mut other).unwrap();
        assert!(!Arc::ptr_eq(&other, &parent));
        assert_eq!(other.lock().cwd, "/home");
        assert!(other.lock().cross_group);
        other.lock().cwd = "/tmp".to_string();
        assert_eq!(parent.lock().cwd, "/home");
    }

    #[test]
    fn a_clone_without_clone_fs_and_a_fork_keep_their_own_directory() {
        let parent = context("/");
        for (share, same_group, shared_vm) in [
            (false, true, false),  // a thread without CLONE_FS
            (false, false, false), // fork
            (false, false, true),  // vfork without CLONE_FS
            (true, false, false),  // fork with CLONE_FS: not admitted, a copy
        ] {
            let child = child_of(&parent, share, same_group, shared_vm, false, 1).unwrap();
            assert!(!Arc::ptr_eq(&parent, &child));
            child.lock().cwd = "/tmp".to_string();
            assert_eq!(parent.lock().cwd, "/");
            parent.lock().cwd = "/home".to_string();
            assert_eq!(child.lock().cwd, "/tmp");
            parent.lock().cwd = "/".to_string();
        }
        assert!(!parent.lock().cross_group);
    }

    #[test]
    fn sharing_with_a_new_group_is_admitted_for_one_unprivileged_thread() {
        let parent = context("/");
        assert_eq!(
            child_of(&parent, true, false, true, true, 1).err(),
            Some(-abi::errno::EPERM)
        );
        assert_eq!(
            child_of(&parent, true, false, true, false, 2).err(),
            Some(-abi::errno::EBUSY)
        );
        assert!(!parent.lock().cross_group);
        let child = child_of(&parent, true, false, true, false, 1).unwrap();
        assert!(Arc::ptr_eq(&parent, &child) && parent.lock().cross_group);
        // Once admitted, CLONE_FS shares it with any child (no new check),
        // and a fork's copy keeps the mark.
        let thread = child_of(&parent, true, false, false, true, 9).unwrap();
        assert!(Arc::ptr_eq(&parent, &thread));
        let copy = child_of(&parent, false, false, false, false, 9).unwrap();
        assert!(!Arc::ptr_eq(&parent, &copy) && copy.lock().cross_group);
    }

    #[test]
    fn chroot_needs_one_thread_or_an_admitted_context_and_roots_once() {
        let shared = context("/");
        // Shared with another thread of the group and not admitted: EBUSY.
        let _thread = child_of(&shared, true, true, false, false, 2).unwrap();
        assert_eq!(shared.lock().narrow_root(2), Err(-abi::errno::EBUSY));
        let alone = context("/");
        assert_eq!(alone.lock().narrow_root(1), Ok(()));
        assert!({
            let fs = alone.lock();
            fs.rooted && fs.cross_group
        });
        assert_eq!(alone.lock().narrow_root(1), Err(-abi::errno::ENOENT));
        // An admitted context shared across groups may be rooted by a
        // multi-threaded caller: every sharer is jailed with it.
        let admitted = context("/");
        let vforked = child_of(&admitted, true, false, true, false, 1).unwrap();
        assert_eq!(admitted.lock().narrow_root(3), Ok(()));
        assert!(vforked.lock().rooted);
    }

    #[test]
    fn a_fork_child_of_a_jailed_task_is_jailed() {
        let jailed = context("/");
        {
            let mut fs = jailed.lock();
            fs.cross_group = true;
            fs.rooted = true;
        }
        for (share, same_group, shared_vm) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (false, true, false),
        ] {
            let child = child_of(&jailed, share, same_group, shared_vm, false, 1).unwrap();
            assert!(child.lock().rooted, "{share} {same_group} {shared_vm}");
            assert!(child.lock().cross_group);
        }
    }
}
