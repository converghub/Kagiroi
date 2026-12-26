//! The launching parent's side of process IPC on the native target.
//!
//! An app whose launch contract grants `ipc.notify.parent` (`app_launch`)
//! answers one request of its parent in a page they share and then notifies
//! it. This is the creator's part, and only the creator can do it: it alone
//! holds the child's root. There is one page and one EventTx, so one such
//! launch at a time: a request claims them when it is admitted, its
//! `Admission` travels with its pending launch, and the claim ends when that
//! launch is prepared or given up. A later request never takes a claim that
//! is still held. Before the child may run the creator
//!
//! 1. registers the request with the same receiver the browser target uses
//!    (`proc_ipc_receiver`),
//! 2. writes the request and a notify-only projection of its own EventTx
//!    into one page and maps that page at the child's fixed IPC address.
//!
//! A notification says only "look at the page again": each loop pass does,
//! and the receiver adopts the matching reply once. When the child has ended
//! the parent's observation goes to the requester once, as data, and the
//! child's capability is withdrawn. The Kernel owns the capability check, the
//! page protection and the EventTx; nothing here is a protection decision.
#![allow(unsafe_code)]
use crate::proc_ipc_observation::{ParentObservationV1, RESPONSE_KIND};
use crate::proc_ipc_receiver::{ProcIpcReceiverV1, ProcIpcRecheckV1};
use abi::capability::{CapToken, ClaimDispositionV1, ClaimReceiptV1, Rights};
use abi::proc_ipc::{PROC_IPC_MAGIC, PROC_IPC_VERSION_V1, ProcIpcSharedV1};

/// Where the parent sees the page. The child's own address is the fixed
/// `PROC_IPC_SHARED_UVA`, which lies inside this service's ring window.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const PARENT_VA: usize = 0x0000_0003_3f00_8000;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const PAGE: usize = 4096;

struct Resources {
    page: CapToken,
    event: CapToken,
}

struct Launch {
    pid: u32,
    root: CapToken,
    child: CapToken,
    epoch: u64,
    signals_before: u64,
    publication_confirmed: bool,
    /// Counts and bytes only: the capabilities never leave this module.
    observation: ParentObservationV1,
}

/// Which request holds the parent's page between its admission and its
/// preparation. It is held by one request and only that request ends it.
struct Claim(Option<u64>);

impl Claim {
    const fn new() -> Self {
        Self(None)
    }

    #[cfg(test)]
    fn held(&self) -> bool {
        self.0.is_some()
    }

    /// `seq` takes the page when no request holds it.
    fn take(&mut self, seq: u64) -> bool {
        if seq == 0 || self.0.is_some() {
            return false;
        }
        self.0 = Some(seq);
        true
    }

    /// The holder begins its preparation: the claim is over either way.
    /// False when `seq` is not the holder, and then nothing changes.
    fn begin(&mut self, seq: u64) -> bool {
        if self.0 != Some(seq) {
            return false;
        }
        self.0 = None;
        true
    }

    /// The holder gives the page up without having prepared.
    fn release(&mut self, seq: u64) {
        if self.0 == Some(seq) {
            self.0 = None;
        }
    }
}

struct State {
    /// The request admitted and not prepared yet.
    claim: Claim,
    resources: Option<Resources>,
    launch: Option<Launch>,
    /// The ended launch's observation, until the requester's lane takes it.
    report: Option<ParentObservationV1>,
    receiver: ProcIpcReceiverV1,
    /// An effect of unknown outcome was seen: nothing further is launched.
    quarantined: bool,
}

impl State {
    const fn new() -> Self {
        Self {
            claim: Claim::new(),
            resources: None,
            launch: None,
            report: None,
            receiver: ProcIpcReceiverV1::new(),
            quarantined: false,
        }
    }

    /// `seq` claims the page for its launch. Refused while anything of an
    /// earlier request is outstanding: its claim, its launch or its report.
    fn admit(&mut self, seq: u64) -> Result<(), isize> {
        if self.quarantined
            || self.launch.is_some()
            || self.report.is_some()
            || !self.claim.take(seq)
        {
            return Err(-abi::errno::EBUSY);
        }
        Ok(())
    }
}

static STATE: spin::Mutex<State> = spin::Mutex::new(State::new());

/// The exact embedded image whose launch contract grants the notification.
pub(super) fn posture_allowed(request: &abi::spawn::SpawnRequestRefV2<'_>) -> bool {
    super::hello_sink_admission::allows_proc_ipc_demo(
        request,
        super::linked_boot_kex(&super::PROC_IPC_DEMO_KEX),
    )
}

/// One request's claim on the parent's page and EventTx. It is made when the
/// request is admitted and travels with the request's pending launch, which
/// hands it back for the preparation. Dropping it without preparing (the
/// request was refused later, or its start failed before the preparation)
/// releases the claim.
pub(super) struct Admission {
    seq: u64,
    trace: u64,
    holds_claim: bool,
}

impl Admission {
    /// `Ok(None)` when the request is not that image. `Ok(Some(_))` when it
    /// is and its contract resolves to the grant: the page is then claimed
    /// for it. `Err` when it is that image but cannot be prepared now: the
    /// request is then refused, never started without its page.
    pub(super) fn from_exact_request(
        request: &abi::spawn::SpawnRequestRefV2<'_>,
        seq: u64,
        trace: u64,
    ) -> Result<Option<Self>, isize> {
        if !posture_allowed(request) {
            return Ok(None);
        }
        let granted = crate::app_launch::app_launch_grants("proc_ipc_demo")
            .is_some_and(|grants| grants.notify_parent);
        if !granted {
            return Err(-abi::errno::EPERM);
        }
        Self::claim(seq, trace).map(Some)
    }

    fn claim(seq: u64, trace: u64) -> Result<Self, isize> {
        STATE.lock().admit(seq)?;
        Ok(Self {
            seq,
            trace,
            holds_claim: true,
        })
    }

    /// After the child's commit and before it can run: the request, the page
    /// and the notification capability. A failure names its step: the child
    /// is then not published, and the reason is not folded into the generic
    /// spawn failure. `seq` is the pending launch's own sequence; an
    /// admission of another request is refused here, never skipped.
    pub(super) fn prepare_before_publish(
        mut self,
        seq: u64,
        proc: &ioos::proc::ProcCap,
    ) -> Result<PreparedLaunch, PrepareFailureV1> {
        let result = prepare(&mut self, seq, proc);
        if let Err(failure) = result {
            crate::serial::serial_println!(
                "[ORCH][IPC] prepare failed seq={} pid={} step={} status={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                seq,
                proc.pid(),
                failure.step,
                failure.status
            );
        }
        result
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if self.holds_claim {
            STATE.lock().claim.release(self.seq);
        }
    }
}

/// Only the pending endpoint that prepared this exact child can confirm or
/// cancel it. An unknown scheduler publication retains this owner until the
/// cleanup ledger proves the initial activation closed.
#[must_use]
pub(super) struct PreparedLaunch {
    seq: u64,
    trace: u64,
    pid: u32,
}

impl PreparedLaunch {
    fn matches(&self, launch: &Launch) -> bool {
        launch.pid == self.pid
            && launch.observation.spawn_seq == self.seq
            && launch.observation.spawn_trace == self.trace
    }

    pub(super) fn confirm(self) {
        self.confirm_in(&mut STATE.lock());
    }

    fn confirm_in(self, state: &mut State) {
        if let Some(launch) = &mut state.launch
            && self.matches(launch)
        {
            launch.publication_confirmed = true;
        } else {
            state.quarantined = true;
        }
    }

    pub(super) fn cancel(self) {
        self.cancel_in(&mut STATE.lock(), End::BeforeStart);
    }

    pub(super) fn release_after_cleanup(self) {
        self.cancel_in(&mut STATE.lock(), End::ClosedByCleanup);
    }

    fn cancel_in(self, state: &mut State, end: End) {
        if state
            .launch
            .as_ref()
            .is_some_and(|launch| self.matches(launch))
        {
            finish_launch(state, end);
        }
    }
}

/// The admitted request `admitted` begins the preparation of the pending
/// launch `seq`. Both must be the request that holds the claim.
fn begin(state: &mut State, admitted: u64, seq: u64) -> Result<(), PrepareFailureV1> {
    let refused = |step| PrepareFailureV1 {
        step,
        status: -abi::errno::EPERM,
    };
    if admitted != seq {
        return Err(refused("admission_sequence"));
    }
    if !state.claim.begin(seq) {
        return Err(refused("admission_claim"));
    }
    Ok(())
}

fn native3(number: usize, a: usize, b: usize, c: usize) -> isize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe { kagiroi_rt::sys::raw_syscall3(number, a, b, c) }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (number, a, b, c);
        -abi::errno::ENOSYS
    }
}

/// The parent's page and EventTx, made once and kept: every launch gets the
/// same page, cleared, and its own projection of the same EventTx.
fn resources() -> Result<Resources, isize> {
    let allocated = native3(
        abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
        1,
        abi::syscall::UnmappedRamModeV1::SharedData as usize,
        0,
    );
    let Some(resource) = u32::try_from(allocated)
        .ok()
        .filter(|resource| *resource != 0 && *resource >> 28 == 0)
    else {
        return Err(if allocated < 0 {
            allocated
        } else {
            -abi::errno::EIO
        });
    };
    let rights = abi::syscall::UnmappedRamModeV1::SharedData.rights();
    let mut receipt = ClaimReceiptV1::default();
    let status = native3(
        abi::syscall::SYS_EXO_CLAIM,
        resource as usize,
        rights as usize,
        &mut receipt as *mut ClaimReceiptV1 as usize,
    );
    if status != 0
        || receipt.validate() != Ok(ClaimDispositionV1::AlreadyOwnedByCaller)
        || receipt.capability.res_id != resource
        || receipt.capability.rights != rights
    {
        return Err(if status < 0 { status } else { -abi::errno::EIO });
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    kagiroi_compat_rt::map_caps_slice(
        &[receipt.capability],
        PARENT_VA,
        libos_common::cap::Perm::R | libos_common::cap::Perm::W,
    )
    .map_err(|error| super::gpu_progress::libos_status(&Err(error)))?;
    let mut event = CapToken::default();
    // Owner and target are this service: a notification wakes its loop.
    libos_common::eventtx::event_create(&mut event, 1, 8, 0)
        .map_err(|error| super::gpu_progress::libos_status(&Err(error)))?;
    Ok(Resources {
        page: receipt.capability,
        event,
    })
}

fn signals_total(event: &CapToken) -> Option<u64> {
    libos_common::eventtx::event_observe(event)
        .ok()
        .map(|reply| reply.stats.signals_total)
}

fn read_page() -> ProcIpcSharedV1 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        unsafe { core::ptr::read_volatile(PARENT_VA as *const ProcIpcSharedV1) }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        ProcIpcSharedV1::default()
    }
}

fn write_page(page: &ProcIpcSharedV1) {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        core::ptr::write_bytes(PARENT_VA as *mut u8, 0, PAGE);
        core::ptr::write_volatile(PARENT_VA as *mut ProcIpcSharedV1, *page);
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = page;
    }
}

/// The step of a preparation that failed, and the status it failed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PrepareFailureV1 {
    pub step: &'static str,
    pub status: isize,
}

fn prepare(
    admission: &mut Admission,
    seq: u64,
    proc: &ioos::proc::ProcCap,
) -> Result<PreparedLaunch, PrepareFailureV1> {
    let at = |step: &'static str| move |status: isize| PrepareFailureV1 { step, status };
    let mut state = STATE.lock();
    // From here the claim is over: a failure below leaves nothing held.
    begin(&mut state, admission.seq, seq)?;
    admission.holds_claim = false;
    let spawn_trace = admission.trace;
    let target = proc
        .bind_exact_mapping_target(proc.pid())
        .map_err(|_| at("bind_target")(-abi::errno::EPERM))?;
    target
        .revalidate_exact()
        .map_err(|_| at("revalidate_target")(-abi::errno::EPERM))?;
    let (pid, root) = (target.pid(), *target.root_authority());
    if state.resources.is_none() {
        state.resources = Some(resources().map_err(at("resources"))?);
    }
    let (page_cap, event) = {
        let held = state
            .resources
            .as_ref()
            .ok_or(at("resources")(-abi::errno::EIO))?;
        (held.page, held.event)
    };
    // A notify-only capability in the child's table, bound to its root.
    let request = abi::eventtx::EventTxProjectionRequestV1 {
        version: 1,
        size: 56,
        operation: abi::eventtx::PROJECTION_PUBLISH_V1,
        rights: Rights::W.bits(),
        source: event,
        target_root: root,
        ..Default::default()
    };
    let reply = match libos_common::eventtx::invoke_event_projection(&request) {
        libos_common::eventtx::EventTxProjectionEffectV1::Complete(Some(reply))
            if reply.capability.rights == Rights::W.bits() =>
        {
            reply
        }
        libos_common::eventtx::EventTxProjectionEffectV1::Rejected(status) => {
            return Err(at("publish_capability")(status));
        }
        _ => {
            state.quarantined = true;
            return Err(at("publish_capability_unknown")(-abi::errno::EIO));
        }
    };
    // The request is chosen and registered here, before the child exists as
    // a runnable process; the page then carries exactly what was registered.
    let ready = (|| -> Result<_, PrepareFailureV1> {
        let trace = (super::authority_now_ms() << 20) ^ (u64::from(pid) << 32) ^ seq;
        let nonce = (seq as u32).rotate_left(7) ^ pid | 1;
        let Some(token) = state.receiver.expect(pid, trace, nonce) else {
            return Err(at("register_request")(-abi::errno::EBUSY));
        };
        let mut page = ProcIpcSharedV1 {
            magic: PROC_IPC_MAGIC,
            version: PROC_IPC_VERSION_V1,
            doorbell_res_id: reply.capability.res_id,
            doorbell_rights: reply.capability.rights,
            doorbell_mac: reply.capability.mac,
            ..Default::default()
        };
        let meta = unsafe { kagiroi_rt::proc_ipc::write_trace_meta(&mut page, trace, nonce) };
        if meta.request_token != token {
            state.receiver.forget(pid);
            return Err(at("request_token")(-abi::errno::EIO));
        }
        write_page(&page);
        let signals_before = signals_total(&event).unwrap_or(0);
        if let Err(error) = ioos::proc::map_page(
            proc,
            &page_cap,
            kagiroi_rt::proc_ipc::PROC_IPC_SHARED_UVA as *mut u8,
            ioos::mem::PagePerm::R | ioos::mem::PagePerm::W,
        ) {
            state.receiver.forget(pid);
            return Err(at("map_page")(super::gpu_progress::libos_status(&Err(
                error,
            ))));
        }
        Ok((signals_before, meta.trace_tag))
    })();
    let (signals_before, trace_tag) = prepare_or_withdraw(ready, &mut state.quarantined, || {
        withdraw(
            event,
            root,
            reply.capability.rights,
            reply.publication_epoch,
        )
    })?;
    state.launch = Some(Launch {
        pid,
        root,
        child: reply.capability,
        epoch: reply.publication_epoch,
        signals_before,
        publication_confirmed: false,
        observation: ParentObservationV1::new(spawn_trace, seq, pid, trace_tag),
    });
    Ok(PreparedLaunch {
        seq,
        trace: spawn_trace,
        pid,
    })
}

/// Whether `pid` has ended: its exit status is published, or already taken.
/// A non-consuming look; the requester takes the status.
fn ended(pid: u32) -> bool {
    matches!(
        kagiroi_compat_rt::observe_exit_status(pid),
        Ok(Some(_)) | Err(libos_common::Error::NotFound)
    )
}

/// One loop pass. A notification asks for no more than this look; it is
/// taken every pass because the wake bit is shared by every EventTx here.
pub(super) fn poll() {
    look(&mut STATE.lock());
}

fn look(state: &mut State) {
    let State {
        launch,
        resources,
        receiver,
        ..
    } = state;
    let (Some(launch), Some(resources)) = (launch.as_mut(), resources.as_ref()) else {
        return;
    };
    if !launch.publication_confirmed {
        return;
    }
    if let Some(total) = signals_total(&resources.event) {
        launch.observation.signals =
            u32::try_from(total.saturating_sub(launch.signals_before)).unwrap_or(u32::MAX);
    }
    if receiver.waits_on(launch.pid)
        && receiver.recheck(launch.pid, &read_page()) == ProcIpcRecheckV1::Adopted
        && let Some(adopted) = receiver.adopted(launch.pid)
    {
        let reply = adopted.reply();
        launch.observation.adopted = 1;
        launch.observation.reply_len = reply.len() as u32;
        launch.observation.reply[..reply.len()].copy_from_slice(reply);
    }
}

fn withdrawal_confirmed(
    effect: libos_common::eventtx::EventTxProjectionEffectV1,
    target_closed: bool,
) -> bool {
    use libos_common::eventtx::EventTxProjectionEffectV1;
    match effect {
        EventTxProjectionEffectV1::Complete(None) => true,
        EventTxProjectionEffectV1::Rejected(_) => target_closed,
        _ => false,
    }
}

fn prepare_or_withdraw<T>(
    ready: Result<T, PrepareFailureV1>,
    quarantine: &mut bool,
    withdraw: impl FnOnce() -> libos_common::eventtx::EventTxProjectionEffectV1,
) -> Result<T, PrepareFailureV1> {
    if ready.is_err() {
        *quarantine |= !withdrawal_confirmed(withdraw(), false);
    }
    ready
}

#[derive(Clone, Copy)]
enum End {
    BeforeStart,
    ClosedByCleanup,
    PublishedChildExit,
}

fn finish_launch(state: &mut State, end: End) {
    let Some(launch) = state.launch.take() else {
        return;
    };
    state.receiver.forget(launch.pid);
    if matches!(end, End::PublishedChildExit) {
        state.report = Some(launch.observation);
    }
    if let Some(resources) = state.resources.as_ref() {
        let effect = withdraw(
            resources.event,
            launch.root,
            launch.child.rights,
            launch.epoch,
        );
        state.quarantined |= !withdrawal_confirmed(effect, !matches!(end, End::BeforeStart));
    }
}

fn withdraw(
    event: CapToken,
    root: CapToken,
    rights: u32,
    epoch: u64,
) -> libos_common::eventtx::EventTxProjectionEffectV1 {
    libos_common::eventtx::invoke_event_projection(&abi::eventtx::EventTxProjectionRequestV1 {
        version: 1,
        size: 56,
        operation: abi::eventtx::PROJECTION_WITHDRAW_V1,
        rights,
        source: event,
        target_root: root,
        publication_epoch: epoch,
        ..Default::default()
    })
}

/// A sent error response is not a published child. Keep an unknown start
/// until its pending lifecycle proves cleanup, even if the PID has exited.
fn finish_after_response(state: &mut State, answered: bool, ended: impl FnOnce(u32) -> bool) {
    if state
        .launch
        .as_ref()
        .is_some_and(|launch| launch.publication_confirmed && answered && ended(launch.pid))
    {
        look(state);
        finish_launch(state, End::PublishedChildExit);
    }
}

/// The transport's pass. The child's end is acted on here and only after
/// the launch's own start response has left for the requester: until then
/// the start is not complete, the child's capability table is still the
/// lifecycle's to finish, and a report would reach the requester before the
/// launch it reports. Then the page is looked at once more, the child is
/// retired, and the report goes to the requester's response lane; a full
/// lane keeps it for the next pass.
pub(super) fn flush(
    transport: &mut super::SpawnServerState,
) -> Result<(), kagiroi_rt::spawn::SpawnRingError> {
    use kagiroi_rt::spawn::{SpawnRingError, SpawnRingLaneV2};
    let mut state = STATE.lock();
    if let Some(launch) = state.launch.as_ref() {
        let answered = !transport
            .pending_responses
            .iter()
            .any(|pending| pending.trace_id == launch.observation.spawn_trace);
        // The exit is read before the page: a reply written before the child
        // ended is then always seen by the look that follows.
        finish_after_response(&mut state, answered, ended);
    }
    let Some(report) = state.report else {
        return Ok(());
    };
    let Some(bytes) = report.encode() else {
        // Not a well-formed observation: nothing is reported for the launch.
        state.report = None;
        return Ok(());
    };
    let Some(ring) = transport.resp_ring.as_ref() else {
        return Ok(());
    };
    match ring.try_push_on_lane_with_trace(
        SpawnRingLaneV2::DisplayOs,
        RESPONSE_KIND,
        abi::spawn::SPAWN_RING_OWNER_DISPLAYOS,
        report.spawn_trace,
        &bytes,
    ) {
        Ok(_) => {
            state.report = None;
            // The existing response notification, as a hint to look.
            if let Some(cap) = transport.resp_doorbell {
                let _ = libos_common::eventtx::event_signal(&cap);
            }
            Ok(())
        }
        Err(SpawnRingError::Full | SpawnRingError::ConsumerStalled) => Ok(()),
        Err(error) => Err(error),
    }
}

/// A child's end and a full response lane ring no bit: while either is
/// outstanding the loop looks again on the next tick.
pub(super) fn wake_need() -> super::loop_wake::LoopWakeNeedV1 {
    let state = STATE.lock();
    super::loop_wake::LoopWakeNeedV1::unfinished(state.launch.is_some() || state.report.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(seq: u64) -> Launch {
        Launch {
            pid: 4103,
            root: CapToken::default(),
            child: CapToken::default(),
            epoch: 1,
            signals_before: 0,
            publication_confirmed: false,
            observation: ParentObservationV1::new(0x5000 + seq, seq, 4103, 7),
        }
    }

    #[test]
    fn a_waiting_admission_is_not_replaced_by_the_next_request() {
        let mut state = State::new();
        assert_eq!(state.admit(1), Ok(()));
        // The first request has not reached its preparation yet.
        assert_eq!(state.admit(2), Err(-abi::errno::EBUSY));
        assert_eq!(state.admit(1), Err(-abi::errno::EBUSY));
        // The first request still holds the page and prepares with it.
        assert_eq!(begin(&mut state, 1, 1), Ok(()));
        assert!(!state.claim.held());
    }

    #[test]
    fn a_preparation_without_the_claim_is_refused_and_not_skipped() {
        let mut state = State::new();
        assert_eq!(state.admit(1), Ok(()));
        // Another request's admission handed to this launch.
        assert_eq!(
            begin(&mut state, 2, 1).map_err(|failure| failure.step),
            Err("admission_sequence")
        );
        // An admission that is not the one holding the claim.
        assert_eq!(
            begin(&mut state, 2, 2).map_err(|failure| failure.step),
            Err("admission_claim")
        );
        // Neither took the claim away from its holder.
        assert!(state.claim.held());
        assert_eq!(begin(&mut state, 1, 1), Ok(()));
        // The claim was used once.
        assert_eq!(
            begin(&mut state, 1, 1).map_err(|failure| failure.step),
            Err("admission_claim")
        );
    }

    #[test]
    fn a_start_that_failed_gives_back_what_was_held_for_it() {
        let mut state = State::new();
        state.launch = Some(launch(3));
        assert_eq!(state.admit(4), Err(-abi::errno::EBUSY));
        PreparedLaunch {
            seq: 3,
            trace: 0x5004,
            pid: 4103,
        }
        .cancel_in(&mut state, End::BeforeStart);
        assert!(state.launch.is_some());
        PreparedLaunch {
            seq: 3,
            trace: 0x5003,
            pid: 4103,
        }
        .cancel_in(&mut state, End::BeforeStart);
        assert!(state.launch.is_none() && state.report.is_none());
        assert!(!state.receiver.waits_on(4103));
        assert_eq!(state.admit(4), Ok(()));
    }

    #[test]
    fn only_confirmed_publication_can_report_and_exact_cleanup_cancels_an_unknown_start() {
        let mut state = State::new();
        state.launch = Some(launch(3));
        let prepared = || PreparedLaunch {
            seq: 3,
            trace: 0x5003,
            pid: 4103,
        };
        finish_after_response(&mut state, true, |_| {
            panic!("unconfirmed PID must not be polled")
        });
        assert!(state.report.is_none() && state.launch.is_some());
        assert_eq!(state.admit(4), Err(-abi::errno::EBUSY));
        prepared().cancel_in(&mut state, End::ClosedByCleanup);
        assert!(state.launch.is_none() && state.report.is_none());
        assert_eq!(state.admit(4), Ok(()));
        state.claim.release(4);
        state.launch = Some(launch(3));
        prepared().confirm_in(&mut state);
        finish_after_response(&mut state, false, |_| panic!("response still queued"));
        assert!(state.report.is_none() && state.launch.is_some());
        finish_after_response(&mut state, true, |pid| pid == 4103);
        assert!(state.launch.is_none() && state.report.is_some());
        assert!(!state.quarantined);
    }

    #[test]
    fn failed_preparation_withdraws_before_reuse_and_quarantines_ambiguous_effects() {
        use libos_common::eventtx::EventTxProjectionEffectV1::{Complete, Rejected, Unknown};
        let error = PrepareFailureV1 {
            step: "map_page",
            status: -abi::errno::ENOMEM,
        };
        let mut quarantine = false;
        let good = prepare_or_withdraw(Ok(7), &mut quarantine, || panic!("successful setup"));
        assert_eq!(good, Ok(7));
        assert_eq!(
            prepare_or_withdraw(Err::<(), _>(error), &mut quarantine, || Complete(None)),
            Err(error)
        );
        assert!(!quarantine);
        assert_eq!(
            prepare_or_withdraw(Err::<(), _>(error), &mut quarantine, || Rejected(
                -abi::errno::EBUSY
            )),
            Err(error)
        );
        assert!(quarantine);
        assert!(withdrawal_confirmed(Rejected(-abi::errno::EPERM), true));
        assert!(!withdrawal_confirmed(
            Unknown {
                status: -abi::errno::EIO,
                reply: Default::default()
            },
            true
        ));
    }

    #[test]
    fn an_ended_launch_holds_the_page_until_its_report_has_left() {
        let mut state = State::new();
        state.launch = Some(launch(5));
        finish_launch(&mut state, End::PublishedChildExit);
        assert!(state.launch.is_none() && state.report.is_some());
        assert_eq!(state.admit(6), Err(-abi::errno::EBUSY));
        state.report = None;
        assert_eq!(state.admit(6), Ok(()));
        state.quarantined = true;
        state.claim.release(6);
        assert_eq!(state.admit(7), Err(-abi::errno::EBUSY));
    }

    // The one test that uses the service's own state.
    #[test]
    fn an_admission_dropped_before_its_preparation_releases_the_claim() {
        let first = Admission::claim(11, 0x51).expect("the page is free");
        assert_eq!(Admission::claim(12, 0x52).err(), Some(-abi::errno::EBUSY));
        // The refused request's drop did not release the first one's claim.
        assert_eq!(Admission::claim(13, 0x53).err(), Some(-abi::errno::EBUSY));
        drop(first);
        let next = Admission::claim(12, 0x52).expect("released by the drop");
        drop(next);
        let third = Admission::claim(12, 0x53).expect("released before the preparation");
        assert_eq!(Admission::claim(12, 0x54).err(), Some(-abi::errno::EBUSY));
        drop(third);
    }
}
