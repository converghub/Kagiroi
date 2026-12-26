//! Display owns one fixed delegate/control exchange; the enrolled Linux child
//! owns all keymap descriptors. Control descriptors remain resident-owned,
//! because this native process has no supported Linux close57 route.
use super::mac_graphics_keymap_contract::{Owner, Phase, Receipt};
use crate::util::sync::Mutex;
use abi::spawn::*;
use kagiroi_compat_rt::{Error, unix_socket};
use libos_common::{input_target_window::Scope, mac_graphics_keymap as wire};
use sha2::{Digest, Sha256};
use wire::control::{Operation, ProgressV1, error_result};
pub(crate) const SOURCE: &str = "mac_graphics_seat_keymap_relay_v1";
const SPAWN_BUDGET_MS: u64 = 12_000;
const EXCHANGE_BUDGET_MS: u64 = 12_000;
struct State {
    owner: Owner,
    scope: Option<Scope>,
    socket: Option<i32>,
    listener: Option<i32>,
    control: Option<i32>,
    deadline_ms: u64,
    forward_observed: bool,
    failure_noted: bool,
    accepting: bool,
    receiving: bool,
    observing_exit: bool,
}
static STATE: Mutex<State> = Mutex::new(State {
    owner: Owner::new(),
    scope: None,
    socket: None,
    listener: None,
    control: None,
    deadline_ms: 0,
    forward_observed: false,
    failure_noted: false,
    accepting: false,
    receiving: false,
    observing_exit: false,
});
fn report_failure() {
    let observed = {
        let mut s = STATE.lock();
        if s.failure_noted {
            return;
        }
        s.failure_noted = true;
        s.owner.request.zip(s.owner.error)
    };
    if let Some((r, stage)) = observed {
        super::mac_graphics_gtk::note_seat_bootstrap_failure(
            r.gtk_pid,
            r.client_tag,
            r.keyboard_object,
            stage,
            None,
            None,
        );
    }
}
fn fail<T>(stage: &'static str) -> Result<T, ()> {
    let _ = STATE.lock().owner.fail::<()>(stage);
    report_failure();
    Err(())
}
pub(crate) fn initialize(scope: Scope) -> Result<(), ()> {
    let mut s = STATE.lock();
    if !scope.valid() || s.scope.is_some() || s.owner.phase != Phase::Empty {
        return s.owner.fail("scope");
    }
    s.scope = Some(scope);
    Ok(())
}
pub(crate) fn queue(
    gtk_pid: u32,
    client: u32,
    keyboard: u32,
    socket: i32,
    start: u64,
) -> Result<wire::RequestV1, ()> {
    let result = queue_inner(gtk_pid, client, keyboard, socket, start);
    if result.is_err() {
        let _ = fail::<()>("helper_prepare");
    }
    result
}
fn queue_inner(
    gtk_pid: u32,
    client: u32,
    keyboard: u32,
    socket: i32,
    start: u64,
) -> Result<wire::RequestV1, ()> {
    let r = {
        let mut s = STATE.lock();
        let scope = s.scope.ok_or(())?;
        let r = wire::RequestV1::new(
            Sha256::digest(scope.encode()).into(),
            1,
            gtk_pid,
            client,
            keyboard,
            start,
        )
        .ok_or(())?;
        s.owner.queue(r)?;
        s.socket = Some(socket);
        let now = crate::orchestrator::monotonic_ms();
        let deadline = s.owner.deadline(now, SPAWN_BUDGET_MS)?;
        s.deadline_ms = deadline;
        if let Some(p) = s.owner.spawn_progress.as_mut() {
            p.queued(now, deadline);
        }
        r
    };
    // One read of actual typed forwarding state. Unknown is not LegacyOnly;
    // this adapter never writes mode/mask or retries a primitive effect.
    let state = kagiroi_rt::linux_forward::get_state();
    {
        let mut s = STATE.lock();
        if s.forward_observed {
            return s.owner.fail("forward_state_replay");
        }
        s.forward_observed = true;
    }
    match state {
        Ok(v) => crate::serial_println!(
            "[GTK_KEYMAP_BACKEND] {{\"schema\":\"kagiroi.mac_graphics.keymap_backend.v1\",\"role\":\"diagnostic_fallback\",\"scope_digest\":{:?},\"mode\":{},\"mask\":{},\"server_pid\":{},\"mode_mutated\":false,\"acceptance_eligible\":false,\"release_proof\":false}}",
            r.run_scope_digest,
            v.mode,
            v.forward_mask,
            v.bound_server_pid
        ),
        Err(e) => {
            crate::serial_println!(
                "[GTK_KEYMAP_BACKEND] {{\"schema\":\"kagiroi.mac_graphics.keymap_backend.v1\",\"role\":\"diagnostic_fallback\",\"mode\":null,\"errno\":{},\"mode_mutated\":false,\"acceptance_eligible\":false,\"release_proof\":false}}",
                e.errno
            );
            return fail("forward_state");
        }
    }
    let listener = match unix_socket::socket_stream(true, true) {
        Ok(fd) => fd,
        Err(_) => return fail("control_socket"),
    };
    STATE.lock().listener = Some(listener); // resident custody before bind/listen effects
    if unix_socket::bind(listener, wire::CONTROL_SOCKET_PATH).is_err() {
        return fail("control_bind");
    }
    if unix_socket::listen(listener, 1).is_err() {
        return fail("control_listen");
    }
    let image = super::WAYLAND_SEAT_KEYMAP_RELAY_BIN;
    let digest = ioos::kex::parse_kex(image)
        .and_then(|view| view.verified_image_digest())
        .map_err(|_| ())?;
    let mut builder = libos_common::spawn_request::SpawnRequestBuilder::new();
    builder
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&digest)
        .set_image(ImageKind::KEX, image);
    let payload = builder.build().map_err(|_| ())?;
    if !crate::orchestrator::spawn::spawn_enqueue_payload(payload, SOURCE, Some(SPAWN_BUDGET_MS)) {
        return fail("enqueue");
    }
    Ok(r)
}
pub(crate) fn publish_on_ring(
    source: &str,
    user: bool,
    tracked: bool,
    trace: u64,
    write: impl FnOnce() -> Result<
        libos_common::spawn_transport::SpawnRingPushReceiptV2,
        libos_common::spawn_transport::SpawnRingError,
    >,
) -> Result<
    libos_common::spawn_transport::SpawnRingPushReceiptV2,
    libos_common::spawn_transport::SpawnRingError,
> {
    if source != SOURCE || !user || tracked || STATE.lock().owner.phase != Phase::Queued {
        let _ = fail::<()>("publication_identity");
        return Err(libos_common::spawn_transport::SpawnRingError::BadLayout);
    }
    use libos_common::spawn_transport::SpawnRingError;
    if STATE.lock().owner.before_publish(trace).is_err() {
        report_failure();
        return Err(SpawnRingError::BadLayout);
    }
    let receipt = match write() {
        Ok(v) => v,
        Err(e @ (SpawnRingError::Full | SpawnRingError::ConsumerStalled)) => return Err(e),
        Err(e) => {
            let _ = fail::<()>("publication_unknown");
            return Err(e);
        }
    };
    STATE
        .lock()
        .owner
        .retain_actual_publication(trace, receipt.sequence);
    if STATE.lock().owner.error.is_some() {
        report_failure();
    }
    Ok(receipt) // an actual ring effect is never returned as retryable error
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_response(
    source: &str,
    user: bool,
    tracked: bool,
    inflight_seq: u64,
    inflight_trace: u64,
    kind: u32,
    payload_len: usize,
    trace: u64,
    owner: u32,
    response: SpawnResponseV2,
) -> bool {
    if source != SOURCE
        || !user
        || tracked
        || kind != SPAWN_MSG_KIND_RESPONSE
        || payload_len != core::mem::size_of::<SpawnResponseV2>()
        || owner != SPAWN_RING_OWNER_DISPLAYOS
        || inflight_seq != response.req_seq
        || inflight_trace != trace
    {
        let _ = fail::<()>("response_identity");
        return false;
    }
    let mut s = STATE.lock();
    let now = crate::orchestrator::monotonic_ms();
    let spawn_deadline = s.deadline_ms;
    if s.owner
        .accepted(trace, response, now, spawn_deadline)
        .is_err()
    {
        drop(s);
        report_failure();
        return false;
    }
    if let Some(p) = s.owner.spawn_progress.as_mut() {
        p.admitted(response.pid, crate::orchestrator::frame_clock_ms());
    }
    let deadline = s.owner.deadline(now, EXCHANGE_BUDGET_MS);
    match deadline {
        Ok(v) => {
            s.deadline_ms = v;
            if let Some(progress) = s.owner.control_progress.as_mut() {
                progress.deadline_ms = v;
            }
            true
        }
        Err(()) => {
            drop(s);
            report_failure();
            false
        }
    }
}
pub(crate) fn observe(request: wire::RequestV1) -> Result<Option<Receipt>, ()> {
    if STATE.lock().owner.request != Some(request) {
        return fail("request_replay");
    }
    control_progress(|progress| progress.observe_entered());
    let result = observe_inner();
    if result.is_err() {
        report_failure();
    }
    result
}
/// Records at most one non-consuming observer API call per control observation.
/// A missing publication is not proof that the process received CPU or is alive.
fn observe_helper_exit(pid: u32, finish: bool) -> Result<Option<Receipt>, ()> {
    {
        let mut s = STATE.lock();
        if s.observing_exit
            || s.owner.helper_pid != Some(pid)
            || !matches!(
                s.owner.phase,
                Phase::Spawned | Phase::Delegated | Phase::Outcome
            )
        {
            return s.owner.fail("helper_exit_identity");
        }
        s.observing_exit = true;
    }
    let observed = kagiroi_compat_rt::observe_exit_status(pid);
    let mut s = STATE.lock();
    s.observing_exit = false;
    s.owner.record_exit(pid, observed)?;
    if finish {
        s.owner.finish_exit()
    } else {
        Ok(None)
    }
}
pub(crate) fn lifecycle_observation() -> Result<Option<wire::LifecycleV1>, ()> {
    let s = STATE.lock();
    if s.observing_exit || s.owner.lifecycle.is_some_and(|v| !v.valid()) {
        return Err(());
    }
    Ok(s.owner.lifecycle)
}
fn control_progress(observe: impl FnOnce(&mut ProgressV1)) {
    if let Some(progress) = STATE.lock().owner.control_progress.as_mut() {
        observe(progress);
    }
}
pub(crate) fn spawn_progress_observation() -> Option<wire::spawn::ProgressV1> {
    STATE.lock().owner.spawn_progress
}
pub(crate) fn pump_pending_spawn(now_ms: u64) {
    let pending = {
        let s = STATE.lock();
        s.owner.phase == Phase::Published && s.owner.error.is_none()
    };
    if pending {
        crate::orchestrator::spawn::consume_keymap_dependency_responses(now_ms);
    }
}
pub(crate) fn observe_spawn_tick(entered: bool, query: impl FnOnce() -> Option<u64>) {
    let before = STATE
        .lock()
        .owner
        .spawn_progress
        .filter(|p| p.wants_tick_clock(entered));
    let Some(before) = before else {
        return;
    };
    let clock = query(); // actual clock outside STATE; no query for absent/frozen/admitted owner
    if let Some(p) = STATE
        .lock()
        .owner
        .spawn_progress
        .as_mut()
        .filter(|p| **p == before)
    {
        if entered {
            p.tick_enter(clock);
        } else {
            p.tick_exit(clock);
        }
    }
}
pub(crate) fn handoff_clock_scope() -> Option<wire::spawn::ProgressV1> {
    STATE
        .lock()
        .owner
        .spawn_progress
        .filter(|p| p.wants_handoff_clock())
}
pub(crate) fn observe_handoff_enter(
    before: wire::spawn::ProgressV1,
    target: u32,
    progress: u32,
    clock: Option<u64>,
) -> Option<wire::spawn::ProgressV1> {
    if let Some(p) = STATE
        .lock()
        .owner
        .spawn_progress
        .as_mut()
        .filter(|p| **p == before)
    {
        p.handoff_enter(target, progress, clock);
        return Some(*p);
    }
    None
}
pub(crate) fn handoff_return_wanted(token: wire::spawn::ProgressV1) -> bool {
    STATE
        .lock()
        .owner
        .spawn_progress
        .is_some_and(|p| p.matches_handoff(token))
}
pub(crate) fn observe_handoff_exit(
    token: wire::spawn::ProgressV1,
    outcome: crate::runtime::progress::ProgressResult,
    clock: Option<u64>,
) {
    use crate::runtime::progress::ProgressResult;
    let result = match outcome {
        ProgressResult::Progressed => 1,
        ProgressResult::Deferred(_) => 2,
        ProgressResult::Backpressured(_) => 3,
        ProgressResult::Rejected(_) => 4,
        ProgressResult::Error(_) => 5,
    };
    if let Some(p) = STATE
        .lock()
        .owner
        .spawn_progress
        .as_mut()
        .filter(|p| p.matches_handoff(token))
    {
        p.handoff_exit(result, clock);
    }
}
pub(crate) fn control_progress_observation() -> Option<ProgressV1> {
    STATE.lock().owner.control_progress
}
fn observe_inner() -> Result<Option<Receipt>, ()> {
    let (phase, pid, listener, mut control, request, socket, deadline, interrupted) = {
        let s = STATE.lock();
        if s.owner.phase == Phase::Unknown {
            return Err(());
        }
        if let Some(r) = s.owner.receipt() {
            return Ok(Some(r));
        }
        (
            s.owner.phase,
            s.owner.helper_pid,
            s.listener,
            s.control,
            s.owner.request,
            s.socket,
            s.deadline_ms,
            s.accepting || s.receiving || s.observing_exit,
        )
    };
    if interrupted || phase == Phase::Delegating {
        return fail("control_interrupted");
    }
    let now = crate::orchestrator::monotonic_ms();
    control_progress(|progress| progress.observe_clock(now, deadline));
    if let Some(p) = STATE.lock().owner.spawn_progress.as_mut() {
        p.observe(now);
    }
    if now >= deadline {
        if let Some(pid) = pid {
            // Preserve a read-only terminal observation; no late successful
            // delegation or Outcome/exit success is permitted after deadline.
            observe_helper_exit(pid, false)?;
        }
        return fail("deadline");
    }
    let Some(pid) = pid else {
        return Ok(None);
    };
    if control.is_none() {
        let listener = listener.ok_or(())?;
        STATE.lock().accepting = true;
        control_progress(|progress| progress.entered(Operation::Accept));
        let accepted = unix_socket::accept(listener, true, true);
        control_progress(|progress| {
            progress.returned(
                Operation::Accept,
                match accepted {
                    Ok(_) => 2,
                    Err(error) => error_result(error),
                },
            );
        });
        match accepted {
            Ok(fd) => {
                let mut s = STATE.lock();
                s.control = Some(fd);
                s.accepting = false;
                control = Some(fd);
            }
            Err(Error::WouldBlock) => {
                STATE.lock().accepting = false;
                return observe_helper_exit(pid, true);
            }
            Err(_) => {
                STATE.lock().accepting = false;
                observe_helper_exit(pid, false)?;
                return fail("control_accept");
            }
        }
        let control_fd = control.ok_or(())?;
        control_progress(|progress| progress.entered(Operation::Peercred));
        let peer = unix_socket::getsockopt_peercred(control_fd).map(|v| v.0);
        control_progress(|progress| {
            progress.returned(
                Operation::Peercred,
                match peer {
                    Ok(actual) if actual == pid => 2,
                    Ok(_) => 7,
                    Err(error) => error_result(error),
                },
            );
        });
        if peer != Ok(pid) {
            return fail("control_peer");
        }
    }
    let control = control.ok_or(())?;
    if STATE.lock().owner.phase == Phase::Spawned {
        let request = request.ok_or(())?;
        let socket = socket.ok_or(())?;
        STATE.lock().owner.begin_delegate()?;
        control_progress(|progress| progress.entered(Operation::Delegate));
        let delegated = unix_socket::sendmsg_with_fds(control, &request.encode(), &[socket]);
        control_progress(|progress| {
            progress.returned(
                Operation::Delegate,
                match delegated {
                    Ok(written) if written == wire::RequestV1::BYTES => 2,
                    Ok(_) => 8,
                    Err(error) => error_result(error),
                },
            );
        });
        match delegated {
            Ok(written) => STATE.lock().owner.delegated(written)?,
            Err(_) => return fail("delegate_socket"),
        }
    }
    if STATE.lock().owner.phase == Phase::Delegated {
        let mut bytes = [0; wire::OutcomeV1::BYTES];
        STATE.lock().receiving = true;
        let received = unix_socket::recv(control, &mut bytes);
        match received {
            Ok(n) if n == bytes.len() => {
                let Some(outcome) = wire::OutcomeV1::decode(&bytes) else {
                    return fail("outcome_wire");
                };
                let mut s = STATE.lock();
                s.receiving = false;
                s.owner.receive(outcome)?;
            }
            Err(Error::WouldBlock) => {
                STATE.lock().receiving = false;
                return observe_helper_exit(pid, true);
            }
            _ => {
                STATE.lock().receiving = false;
                observe_helper_exit(pid, true)?;
                return fail("outcome_receive");
            }
        }
    }
    if STATE.lock().owner.phase == Phase::Outcome {
        // Any queued Outcome was read first; exit0 alone never proves delivery.
        return observe_helper_exit(pid, true);
    }
    // No native close57 claim. These channels stay in resident custody;
    // childexit0 attests only its control FD and delegated GTK FD copy.
    Ok(STATE.lock().owner.receipt())
}
pub(crate) fn retired(client: u32, pid: u32) {
    let affected = STATE
        .lock()
        .owner
        .request
        .is_some_and(|r| r.client_tag == client && r.gtk_pid == pid);
    if affected && STATE.lock().owner.phase != Phase::Closed {
        let _ = fail::<()>("gtk_retired");
    }
}

pub(crate) fn note_malformed(trace: u64) {
    if trace != 0 && STATE.lock().owner.request_trace == trace {
        let _ = fail::<()>("malformed_response");
    }
}
pub(crate) fn note_orphan(trace: u64, seq: u64) {
    let s = STATE.lock();
    let relevant =
        (trace != 0 && trace == s.owner.request_trace) || (seq != 0 && seq == s.owner.request_seq);
    drop(s);
    if relevant {
        let _ = fail::<()>("orphan_response");
    }
}
