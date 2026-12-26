//! One-shot ordinary-spawn binding for the fixed Mac graphics workload.
//! A spawn receipt is an identity binding, never a GTK surface/render verdict.
use abi::spawn::{
    SPAWN_MSG_KIND_RESPONSE, SPAWN_REASON_NONE, SPAWN_RESP_STATUS_OK, SPAWN_RING_OWNER_DISPLAYOS,
    SPAWN_TRACE_ID_VALUE_MASK, SpawnResponseV2,
};

pub(crate) const SOURCE: &str = "mac_graphics_gtk_oci_v3";
/// Shared by the actual publication and response routes. A diagnostic bind
/// control is never a GTK User receipt, even if its source label is malformed.
pub(crate) fn dispatch_main_transport<R>(
    source: &str,
    user: bool,
    receive: impl FnOnce() -> R,
) -> Option<R> {
    (source == SOURCE && (!cfg!(feature = "gtk-cold-search119") || user)).then(receive)
}
#[cfg(any(feature = "gtk-cold-search119", test))]
pub(crate) fn tracked_stdout_control_source(source: &'static str) -> &'static str {
    if source == SOURCE {
        "gtk_cold_search119_stdout_bind"
    } else {
        source
    }
}
pub(crate) use ioos::oci::sealed_kernel_config::{
    GTK_APP_ID as APP_ID, GTK_ENTRY_PATH as ENTRY_PATH, GTK_ENTRY_SHA256 as ENTRY_SHA256,
};
pub(crate) const RESPONSE_BUDGET_MS: u64 = 12_000;
// Stage allocation inside the independently enforced 180s guest budget.
// This new startup wait is not a user-granted extension of the guest deadline.
pub(crate) const SURFACE_BUDGET_MS: u64 = 120_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StartupCpuKey {
    pub pid: u32,
    pub request_seq: u64,
    pub request_trace: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupCpuEnd {
    FirstOwnedSurface,
    SurfaceDeadline,
    BootstrapTransportFailure,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StartupPeerCpu {
    pub pid: u32,
    pub linux_tgid: u32,
    pub total_ticks: u64,
    pub last_run_tick: u64,
    pub state: u32,
    pub current_core: i16,
}
impl StartupPeerCpu {
    pub const EMPTY: Self = Self {
        pid: 0,
        linux_tgid: 0,
        total_ticks: 0,
        last_run_tick: 0,
        state: 0,
        current_core: 0,
    };
    pub fn delta_from(self, other: Self) -> Option<u64> {
        if self.pid == 0 || self.pid != other.pid || self.linux_tgid != other.linux_tgid {
            return None;
        }
        self.total_ticks.checked_sub(other.total_ticks)
    }
}
pub(crate) const STARTUP_PEERS_MAX: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StartupCpuSample {
    pub scheduler_ticks: u64,
    pub total_ticks: u64,
    pub last_run_tick: u64,
    pub state: u32,
    pub current_core: i16,
    pub active_count: u32,
    pub returned_count: u32,
    pub truncated_count: u32,
    pub peer_count: u32,
    pub peer_dropped: u32,
    pub peers: [StartupPeerCpu; STARTUP_PEERS_MAX],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupOutcome {
    Progressed,
    Deferred,
    Rejected,
    Throttle,
    Busy,
    Error,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartupHandoffCounts {
    pub planned_main: u64,
    pub redirected_main: u64,
    pub no_request_main: u64,
    pub requested_main: u64,
    pub outcomes: [u64; 6],
    pub overflowed: bool,
}
pub(crate) struct StartupCpuProbe {
    key: Option<StartupCpuKey>,
    retained: bool,
    end: Option<StartupCpuEnd>,
    start: Option<StartupCpuSample>,
    start_status: &'static str,
    controller_ms: Option<u64>,
    real_clock_ms: Option<u64>,
    auth: libos_common::mac_graphics_startup::AuthMidpointV2,
    auth_reserved: bool,
    auth_retained: bool,
    handoffs: StartupHandoffCounts,
    terminal: Option<libos_common::mac_graphics_startup::StartupV3>,
    terminal_retained: bool,
    span: Option<libos_common::mac_graphics_bootstrap_span::Probe>,
    span_terminal: Option<libos_common::mac_graphics_bootstrap_span::Snapshot>,
    service: Option<libos_common::mac_graphics_service_gap::Probe>,
    service_terminal: Option<libos_common::mac_graphics_service_gap::SummaryV3>,
    milestone_attempted: u32,
    milestone_retained: u32,
    milestone_connection: u32,
    milestone_wayland_tag: u32,
    milestone_samples: [Option<u64>; 4],
    milestone_frozen: bool,
    milestone_loss: bool,
}
impl StartupCpuProbe {
    pub const fn new() -> Self {
        Self {
            key: None,
            retained: false,
            end: None,
            start: None,
            start_status: "not_queried",
            controller_ms: None,
            real_clock_ms: None,
            auth: libos_common::mac_graphics_startup::AuthMidpointV2::missing(
                libos_common::mac_graphics_startup::AuthMidpointStatusV2::NotObserved,
            ),
            auth_reserved: false,
            auth_retained: false,
            terminal: None,
            terminal_retained: false,
            span: None,
            span_terminal: None,
            service: None,
            service_terminal: None,
            milestone_attempted: 0,
            milestone_retained: 0,
            milestone_connection: 0,
            milestone_wayland_tag: 0,
            milestone_samples: [None; 4],
            milestone_frozen: false,
            milestone_loss: false,
            handoffs: StartupHandoffCounts {
                planned_main: 0,
                redirected_main: 0,
                no_request_main: 0,
                requested_main: 0,
                outcomes: [0; 6],
                overflowed: false,
            },
        }
    }
    pub fn reserve_start(&mut self, key: StartupCpuKey) -> bool {
        if self.key.is_some()
            || !abi::proc::is_dynamic_pid_v1(key.pid)
            || key.request_seq == 0
            || key.request_trace == 0
            || key.request_trace & !SPAWN_TRACE_ID_VALUE_MASK != 0
        {
            return false;
        }
        self.key = Some(key);
        true
    }
    pub fn retain_start(
        &mut self,
        key: StartupCpuKey,
        sample: Option<StartupCpuSample>,
        status: &'static str,
        controller_ms: u64,
        real_clock_ms: Option<u64>,
    ) {
        if self.key == Some(key) && !self.retained && self.end.is_none() {
            self.start = sample;
            self.start_status = status;
            self.controller_ms = Some(controller_ms);
            self.real_clock_ms = real_clock_ms;
            self.retained = true;
            self.span = libos_common::mac_graphics_bootstrap_span::Probe::new(
                key.pid,
                key.request_seq,
                key.request_trace,
            );
            self.service = Some(libos_common::mac_graphics_service_gap::Probe::new(
                real_clock_ms,
            ));
        }
    }
    pub fn reserve_auth(&mut self, peer_pid: u32) -> Option<StartupCpuKey> {
        let key = self.key?;
        if peer_pid != key.pid || !self.retained || self.end.is_some() || self.auth_reserved {
            return None;
        }
        self.auth_reserved = true;
        self.auth = libos_common::mac_graphics_startup::AuthMidpointV2::missing(
            libos_common::mac_graphics_startup::AuthMidpointStatusV2::ClockUnavailable,
        );
        Some(key)
    }
    pub fn retain_auth(&mut self, key: StartupCpuKey, real_auth_ms: Option<u64>) {
        if self.key != Some(key) || !self.auth_reserved || self.auth_retained || self.end.is_some()
        {
            return;
        }
        self.auth_retained = true;
        self.auth = libos_common::mac_graphics_startup::AuthMidpointV2::from_clocks(
            self.real_clock_ms,
            real_auth_ms,
        );
    }
    pub fn auth_at_terminal(
        &self,
        real_after_ms: Option<u64>,
    ) -> libos_common::mac_graphics_startup::AuthMidpointV2 {
        self.auth.at_terminal(self.real_clock_ms, real_after_ms)
    }
    pub fn reserve_end(&mut self, key: StartupCpuKey, end: StartupCpuEnd) -> bool {
        if self.key != Some(key) || !self.retained || self.end.is_some() {
            return false;
        }
        self.end = Some(end);
        self.freeze_milestones();
        true
    }
    pub fn start(
        &self,
    ) -> (
        Option<StartupCpuSample>,
        &'static str,
        Option<u64>,
        Option<u64>,
    ) {
        (
            self.start,
            self.start_status,
            self.controller_ms,
            self.real_clock_ms,
        )
    }
    pub fn retain_terminal(
        &mut self,
        key: StartupCpuKey,
        value: Option<libos_common::mac_graphics_startup::StartupV3>,
    ) {
        if self.key == Some(key) && self.end.is_some() && !self.terminal_retained {
            self.terminal_retained = true;
            self.terminal =
                value.filter(|v| v.matches_key(key.pid, key.request_seq, key.request_trace));
        }
    }
    pub fn terminal(&self) -> Option<libos_common::mac_graphics_startup::StartupV3> {
        self.terminal
    }
    pub fn span_wanted(&self, target: u32) -> bool {
        self.end.is_none() && self.span.as_ref().is_some_and(|p| p.wants(target))
    }
    /// Identity only: no new clock at AUTH. Keep the first qualifying connection.
    pub fn note_milestone_auth(&mut self, pid: u32, connection: u32) -> bool {
        if self.key.is_some_and(|key| key.pid == pid)
            && self.retained
            && self.end.is_none()
            && !self.milestone_frozen
            && self.milestone_connection == 0
            && connection != 0
        {
            self.milestone_connection = connection;
            return true;
        }
        false
    }
    pub fn reserve_milestone(
        &mut self,
        pid: u32,
        identity: u32,
        stage: usize,
    ) -> Option<StartupCpuKey> {
        let key = self.key?;
        if !self.retained
            || key.pid != pid
            || stage >= 4
            || self.end.is_some()
            || self.milestone_frozen
            || self.milestone_attempted & (1 << stage) != 0
        {
            return None;
        }
        if stage == 0 {
            if identity == 0 || identity != self.milestone_connection {
                return None;
            }
        } else {
            if identity == 0 {
                return None;
            }
            if self.milestone_attempted & (1 << (stage - 1)) == 0 {
                self.milestone_loss = true;
                return None;
            }
            if stage == 1 {
                self.milestone_wayland_tag = identity;
            } else if identity != self.milestone_wayland_tag {
                return None;
            }
        }
        self.milestone_attempted |= 1 << stage; // consume before query, None never retries
        Some(key)
    }
    pub fn retain_milestone(&mut self, key: StartupCpuKey, stage: usize, clock: Option<u64>) {
        if stage >= 4
            || self.key != Some(key)
            || self.milestone_attempted & (1 << stage) == 0
            || self.milestone_retained & (1 << stage) != 0
        {
            return;
        }
        if self.milestone_frozen {
            return; // freeze already retained any in-flight loss; immutable thereafter
        }
        if self.end.is_some() {
            self.milestone_loss = true;
            return;
        }
        self.milestone_samples[stage] = clock;
        self.milestone_retained |= 1 << stage;
        if stage == 3 {
            self.freeze_milestones();
        }
    }
    pub fn freeze_milestones(&mut self) {
        if self.milestone_frozen {
            return;
        }
        self.milestone_loss |= self.milestone_attempted != self.milestone_retained;
        self.milestone_frozen = true;
    }
    pub fn milestones_for(
        &self,
        surface: &libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
    ) -> Option<libos_common::mac_graphics_interaction::StartupMilestonesV2> {
        let key = self.key?;
        if !self.retained
            || !self.milestone_frozen
            || key.pid != surface.pid
            || key.request_seq != surface.request_seq
            || key.request_trace != surface.request_trace
        {
            return None;
        }
        Some(
            libos_common::mac_graphics_interaction::StartupMilestonesV2 {
                connection_id: self.milestone_connection,
                wayland_client_tag: self.milestone_wayland_tag,
                attempted_mask: self.milestone_attempted,
                samples_ms: self.milestone_samples,
                loss: self.milestone_loss,
            },
        )
    }
    pub fn span_enter(&mut self, target: u32, progress: u32, clock: Option<u64>) -> Option<u32> {
        if !self.span_wanted(target) {
            return None;
        }
        let token = self.span.as_mut()?.enter(target, progress, clock)?;
        if let Some(service) = self.service.as_mut() {
            service.request_enter(token, clock);
        }
        Some(token)
    }
    pub fn span_return_wanted(&self, token: u32) -> bool {
        self.end.is_none() && self.span.as_ref().is_some_and(|p| p.wants_return(token))
    }
    pub fn span_return(&mut self, token: u32, result: u32, clock: Option<u64>) {
        if self.span_return_wanted(token) {
            self.span.as_mut().unwrap().returned(token, result, clock);
            if let Some(service) = self.service.as_mut() {
                service.request_return(token, clock);
            }
        }
    }
    pub fn span_freeze(&mut self, key: StartupCpuKey, clock: Option<u64>) {
        if self.key == Some(key) && self.end.is_some() && self.span_terminal.is_none() {
            self.span_terminal = self.span.as_mut().map(|p| p.freeze(clock));
            self.service_terminal = self.service.as_ref().map(|p| p.snapshot(clock));
        }
    }
    pub fn span_terminal(&self) -> Option<libos_common::mac_graphics_bootstrap_span::Snapshot> {
        self.span_terminal
    }
    pub fn service_terminal(&self) -> Option<libos_common::mac_graphics_service_gap::SummaryV3> {
        self.service_terminal
    }
    pub fn reserve_control_entry(&mut self) -> Option<(StartupCpuKey, u16)> {
        let key = self.key?;
        if !self.retained || self.end.is_some() {
            return None;
        }
        Some((key, self.service.as_mut()?.reserve_control_entry()?))
    }
    pub fn retain_control_entry(&mut self, key: StartupCpuKey, token: u16, clock: Option<u64>) {
        if self.key != Some(key) || !self.retained || self.end.is_some() {
            return;
        }
        if let Some(service) = self.service.as_mut() {
            service.retain_control_entry(token, clock);
        }
    }
    pub fn note_handoff(
        &mut self,
        planned: u32,
        actual: Option<u32>,
        requested: bool,
        outcome: StartupOutcome,
    ) {
        let Some(key) = self.key else {
            return;
        };
        if !self.retained || self.end.is_some() {
            return;
        }
        let inc = |value: &mut u64| -> bool {
            if let Some(next) = value.checked_add(1) {
                *value = next;
                true
            } else {
                false
            }
        };
        if planned == key.pid {
            self.handoffs.overflowed |= !inc(&mut self.handoffs.planned_main);
        }
        if planned == key.pid && actual.is_some_and(|pid| pid != key.pid) {
            self.handoffs.overflowed |= !inc(&mut self.handoffs.redirected_main);
        }
        if planned == key.pid && !requested {
            self.handoffs.overflowed |= !inc(&mut self.handoffs.no_request_main);
        }
        if actual == Some(key.pid) && requested {
            self.handoffs.overflowed |= !inc(&mut self.handoffs.requested_main);
            let index = match outcome {
                StartupOutcome::Progressed => 0,
                StartupOutcome::Deferred => 1,
                StartupOutcome::Rejected => 2,
                StartupOutcome::Throttle => 3,
                StartupOutcome::Busy => 4,
                StartupOutcome::Error => 5,
            };
            self.handoffs.overflowed |= !inc(&mut self.handoffs.outcomes[index]);
        }
    }
    pub fn handoffs(&self) -> StartupHandoffCounts {
        self.handoffs
    }
}

/// Reserve before calling the sole real clock. Drop the probe lock across the
/// query; a concurrent terminal freezes the provisional typed missing value.
pub(crate) fn observe_auth_midpoint(
    probe: &spin::Mutex<StartupCpuProbe>,
    peer_pid: u32,
    read_clock: impl FnOnce() -> Option<u64>,
) {
    let Some(key) = probe.lock().reserve_auth(peer_pid) else {
        return;
    };
    let real_auth_ms = read_clock();
    probe.lock().retain_auth(key, real_auth_ms);
}

/// Sole actual Core control-plane entry hook. Query outside the STARTUP guard,
/// with an already consumed bounded reservation; terminal races remain missing.
pub(crate) fn observe_control_entry(
    probe: &spin::Mutex<StartupCpuProbe>,
    read_clock: impl FnOnce() -> Option<u64>,
) {
    let reservation = { probe.lock().reserve_control_entry() };
    let Some((key, token)) = reservation else {
        return;
    };
    let clock = read_clock();
    probe.lock().retain_control_entry(key, token, clock);
}

pub(crate) fn observe_startup_milestone(
    probe: &spin::Mutex<StartupCpuProbe>,
    pid: u32,
    connection: u32,
    stage: usize,
    read_clock: impl FnOnce() -> Option<u64>,
) {
    let reservation = { probe.lock().reserve_milestone(pid, connection, stage) };
    let Some(key) = reservation else {
        return;
    };
    let clock = read_clock();
    probe.lock().retain_milestone(key, stage, clock);
}

/// Projection of already collected values. No scheduler/stat/clock query here.
pub(crate) fn startup_projection(
    key: StartupCpuKey,
    end: StartupCpuEnd,
    before: Option<StartupCpuSample>,
    before_status: &str,
    after: Option<StartupCpuSample>,
    after_status: &str,
    real_before_ms: Option<u64>,
    real_after_ms: Option<u64>,
    counts: StartupHandoffCounts,
    auth: libos_common::mac_graphics_startup::AuthMidpointV2,
    service: Option<libos_common::mac_graphics_service_gap::SummaryV3>,
) -> Option<libos_common::mac_graphics_startup::StartupV3> {
    use libos_common::mac_graphics_startup as w;
    let project = |sample: Option<StartupCpuSample>| -> Option<Option<w::Sample>> {
        Some(match sample {
            None => None,
            Some(s) => Some(w::Sample {
                scheduler_ticks: s.scheduler_ticks,
                total_ticks: s.total_ticks,
                last_run_tick: s.last_run_tick,
                state: u16::try_from(s.state).ok()?,
                current_core: s.current_core,
                active_count: s.active_count,
                returned_count: s.returned_count,
                truncated_count: s.truncated_count,
            }),
        })
    };
    let value = w::StartupV3 {
        pid: key.pid,
        request_seq: key.request_seq,
        request_trace: key.request_trace,
        end: match end {
            StartupCpuEnd::FirstOwnedSurface => w::FIRST_SURFACE,
            StartupCpuEnd::SurfaceDeadline => w::SURFACE_DEADLINE,
            StartupCpuEnd::BootstrapTransportFailure => w::TRANSPORT_FAILURE,
        },
        before_status: w::capture_status(before_status)?,
        after_status: w::capture_status(after_status)?,
        real_before_ms,
        real_after_ms,
        auth: auth.at_terminal(real_before_ms, real_after_ms),
        before: project(before)?,
        after: project(after)?,
        handoffs: core::array::from_fn(|i| {
            if i == 0 {
                counts.requested_main
            } else {
                counts.outcomes[i - 1]
            }
        }),
        counts_overflowed: counts.overflowed,
        service: service?,
    };
    value.valid().then_some(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfigureCpuKey {
    pub pid: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    pub client: u32,
    pub xdg_surface: u32,
    pub serial: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConfigureCpuSample {
    pub scheduler_ticks: u64,
    pub total_ticks: u64,
    pub last_run_tick: u64,
    pub state: u32,
}
pub(crate) struct ConfigureCpuProbe {
    key: Option<ConfigureCpuKey>,
    finished: bool,
    retained: bool,
    flush: Option<ConfigureCpuSample>,
}
/// Production scope decision with only the state-reader adapter substituted
/// by native fixtures. No unavailable read is retried or treated as zero.
pub(crate) fn read_configure_progress(
    pid: u32,
    binding: SpawnBinding,
    key: Result<Option<ConfigureCpuKey>, ()>,
    reader: impl FnOnce(ConfigureCpuKey) -> libos_common::mac_graphics_gtk_progress::ProgressV1,
) -> libos_common::mac_graphics_gtk_progress::ProgressV1 {
    use libos_common::mac_graphics_gtk_progress as p;
    let unavailable = |status| {
        p::ProgressV1::unavailable(pid, binding.request_seq, binding.request_trace, status)
    };
    match key {
        Err(()) => unavailable(p::BUSY),
        Ok(None) => unavailable(p::NO_CONFIGURE_KEY),
        Ok(Some(key))
            if key.pid == pid
                && key.request_seq == binding.request_seq
                && key.request_trace == binding.request_trace =>
        {
            let value = reader(key);
            if value.valid()
                && value.pid == pid
                && value.request_seq == binding.request_seq
                && value.request_trace == binding.request_trace
                && (value.client == 0
                    || (value.client == key.client
                        && value.xdg_surface == key.xdg_surface
                        && value.key_serial == key.serial))
            {
                value
            } else {
                unavailable(p::FOREIGN_OR_STALE)
            }
        }
        Ok(Some(_)) => unavailable(p::FOREIGN_OR_STALE),
    }
}
pub(crate) fn read_gtk_lifecycle(
    pid: u32,
    binding: SpawnBinding,
    observer: impl FnOnce(u32) -> libos_common::Result<Option<i32>>,
) -> Option<libos_common::mac_graphics_gtk_lifecycle::LifecycleV1> {
    use libos_common::mac_graphics_gtk_lifecycle::LifecycleV1;
    if !LifecycleV1::from_observation(pid, binding.request_seq, binding.request_trace, Ok(None))
        .valid()
    {
        return None;
    }
    let value = LifecycleV1::from_observation(
        pid,
        binding.request_seq,
        binding.request_trace,
        observer(pid),
    );
    value.valid().then_some(value)
}
impl ConfigureCpuProbe {
    pub const fn new() -> Self {
        Self {
            key: None,
            finished: false,
            retained: false,
            flush: None,
        }
    }
    pub fn reserve_flush(&mut self, key: ConfigureCpuKey) -> bool {
        if self.key.is_some()
            || key.pid == 0
            || key.request_seq == 0
            || key.request_trace == 0
            || key.client == 0
            || key.xdg_surface == 0
            || key.serial == 0
        {
            return false;
        }
        self.key = Some(key);
        true
    }
    pub fn retain_flush(&mut self, key: ConfigureCpuKey, sample: Option<ConfigureCpuSample>) {
        if self.key == Some(key) && !self.finished && !self.retained {
            self.flush = sample;
            self.retained = true;
        }
    }
    pub fn reserve_ack(&mut self, key: ConfigureCpuKey) -> bool {
        if self.key != Some(key) || self.finished || !self.retained {
            return false;
        }
        self.finished = true;
        true
    }
    pub fn flush(&self) -> Option<ConfigureCpuSample> {
        self.flush
    }
    pub fn key(&self) -> Option<ConfigureCpuKey> {
        self.key
    }
}

pub(crate) fn app_id_diagnostic_json(value: &str) -> (alloc::string::String, bool) {
    use core::fmt::Write;
    let mut escaped = alloc::string::String::from("\"");
    let mut truncated = false;
    for (offset, c) in value.char_indices() {
        if offset + c.len_utf8() > 256 {
            truncated = true;
            break;
        }
        match c {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(escaped, "\\u{:04x}", c as u32);
            }
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    (escaped, truncated)
}

pub(crate) fn entry_identity_valid<'a>(
    image_kind: abi::spawn::ImageKind,
    argv: impl Iterator<Item = &'a str>,
    digest: &[u8; 32],
) -> bool {
    let mut argv = argv;
    image_kind == abi::spawn::ImageKind::ELF
        && argv.next() == Some(ENTRY_PATH)
        && argv.next().is_none()
        && digest == &ENTRY_SHA256
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LaunchIdentity {
    /// Namespace of the admitted OCI source. The child owns a separately
    /// allocated canonical dynamic namespace; this is not child membership.
    pub(crate) namespace: u32,
    pub(crate) launch_digest: [u8; 32],
    pub(crate) entry_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpawnBinding {
    pub(crate) request_seq: u64,
    pub(crate) request_trace: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpawnReceipt {
    pub(crate) identity: LaunchIdentity,
    pub(crate) binding: SpawnBinding,
    pub(crate) response_trace: u64,
    pub(crate) response_owner: u32,
    pub(crate) response: SpawnResponseV2,
}

pub(crate) fn surface_matches_spawn(
    surface: &libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
    spawn: &SpawnReceipt,
) -> bool {
    surface.valid()
        && surface.pid == spawn.response.pid
        && surface.source_namespace == spawn.identity.namespace
        && surface.request_seq == spawn.binding.request_seq
        && surface.request_trace == spawn.binding.request_trace
        && surface.launch_digest == spawn.identity.launch_digest
        && surface.entry_digest == spawn.identity.entry_digest
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    ClockOverflow = 1,
    Preparation = 2,
    InvalidIdentity = 3,
    EnqueueUnknown = 4,
    PublicationIdentity = 5,
    PublicationReplay = 6,
    ResponseShape = 7,
    ResponseIdentity = 8,
    ResponseOutcome = 9,
    ResponsePid = 10,
    ResponseReplay = 11,
    Deadline = 12,
    OrphanResponse = 13,
    SurfaceDeadline = 14,
    SurfaceCopy = 15,
    SurfaceGone = 16,
    SurfaceIdentity = 17,
    SeatTransport = 18,
}

pub(crate) struct SurfaceState {
    deadline: Option<u64>,
    receipt: Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1>,
    failure: Option<Failure>,
}
impl SurfaceState {
    pub(crate) const fn new() -> Self {
        Self {
            deadline: None,
            receipt: None,
            failure: None,
        }
    }
    pub(crate) fn begin_after_spawn(&mut self, now: u64) -> Result<(), Failure> {
        if self.deadline.is_some() || self.failure.is_some() {
            return self.invalidate(Failure::SurfaceIdentity);
        }
        let Some(deadline) = now.checked_add(SURFACE_BUDGET_MS) else {
            return self.invalidate(Failure::ClockOverflow);
        };
        self.deadline = Some(deadline);
        Ok(())
    }
    pub(crate) fn original_receipt(
        &self,
    ) -> Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1> {
        self.receipt
    }
    pub(crate) fn invalidate<T>(&mut self, failure: Failure) -> Result<T, Failure> {
        Err(*self.failure.get_or_insert(failure))
    }
    pub(crate) fn poll(
        &mut self,
        now: u64,
    ) -> Result<Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1>, Failure> {
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        if self.receipt.is_none() && self.deadline.is_some_and(|deadline| now >= deadline) {
            return self.invalidate(Failure::SurfaceDeadline);
        }
        Ok(self.receipt)
    }
    pub(crate) fn committed(
        &mut self,
        mut surface: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
        spawn: &SpawnReceipt,
        now: u64,
    ) -> Result<(), Failure> {
        self.poll(now)?;
        if self.deadline.is_none() || !surface_matches_spawn(&surface, spawn) {
            return self.invalidate(Failure::SurfaceIdentity);
        }
        if let Some(prior) = self.receipt {
            if !surface.same_source(&prior) {
                return Ok(());
            }
            if surface.commit_sequence <= prior.commit_sequence {
                return self.invalidate(Failure::SurfaceIdentity);
            }
            let Some(revision) = prior.owned_revision.checked_add(1) else {
                return self.invalidate(Failure::SurfaceIdentity);
            };
            surface.owned_revision = revision;
        } else {
            surface.owned_revision = 1;
        }
        self.receipt = Some(surface);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Dormant,
    Preparing,
    Queued,
    Published,
    Spawned,
    Invalidated,
}

pub(crate) struct LaunchState {
    tracked_stdout: bool,
    phase: Phase,
    deadline_ms: u64,
    identity: Option<LaunchIdentity>,
    binding: Option<SpawnBinding>,
    receipt: Option<SpawnReceipt>,
    activation_failure: Option<abi::initial_image_activation::FailureObservationV1>,
    failure: Option<Failure>,
}

impl LaunchState {
    pub(crate) const fn new() -> Self {
        Self {
            tracked_stdout: false,
            phase: Phase::Dormant,
            deadline_ms: 0,
            identity: None,
            binding: None,
            receipt: None,
            activation_failure: None,
            failure: None,
        }
    }

    #[cfg(any(feature = "gtk-cold-search119", test))]
    pub(crate) const fn new_with_tracked_stdout() -> Self {
        let mut state = Self::new();
        state.tracked_stdout = true;
        state
    }
    fn transport_matches(&self, tracked: bool, trace: u64) -> bool {
        let sink = abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED;
        tracked == self.tracked_stdout
            && trace & SPAWN_TRACE_ID_VALUE_MASK != 0
            && if self.tracked_stdout {
                trace & sink != 0 && trace & !(SPAWN_TRACE_ID_VALUE_MASK | sink) == 0
            } else {
                trace & !SPAWN_TRACE_ID_VALUE_MASK == 0
            }
    }

    pub(crate) fn begin(&mut self, now_ms: u64) -> bool {
        if self.phase != Phase::Dormant {
            return false;
        }
        self.phase = Phase::Preparing; // before preparation or enqueue effects
        let Some(deadline) = now_ms.checked_add(RESPONSE_BUDGET_MS) else {
            self.invalidate(Failure::ClockOverflow);
            return false;
        };
        self.deadline_ms = deadline;
        true
    }

    pub(crate) fn prepared(&mut self, identity: LaunchIdentity) -> bool {
        if self.phase != Phase::Preparing {
            self.invalidate(Failure::PublicationReplay);
            return false;
        }
        if identity.namespace != libos_common::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID
            || identity.namespace == abi::namespace::NAMESPACE_ROOT
            || identity.namespace == abi::namespace::NAMESPACE_UNBOUND
            || identity.launch_digest == [0; 32]
            || identity.entry_digest != ENTRY_SHA256
        {
            self.invalidate(Failure::InvalidIdentity);
            return false;
        }
        self.identity = Some(identity);
        self.phase = Phase::Queued;
        true
    }

    pub(crate) fn published(
        &mut self,
        source: &str,
        user: bool,
        tracked: bool,
        trace: u64,
        seq: u64,
    ) -> bool {
        if self.phase != Phase::Queued {
            self.invalidate(Failure::PublicationReplay);
            return false;
        }
        if source != SOURCE || !user || !self.transport_matches(tracked, trace) || seq == 0 {
            self.invalidate(Failure::PublicationIdentity);
            return false;
        }
        self.binding = Some(SpawnBinding {
            request_seq: seq,
            request_trace: trace,
        });
        self.phase = Phase::Published;
        true
    }

    pub(crate) fn remaining_ms(&mut self, now_ms: u64) -> Result<u64, Failure> {
        self.poll(now_ms)?;
        self.deadline_ms
            .checked_sub(now_ms)
            .filter(|remaining| *remaining != 0)
            .ok_or(Failure::Deadline)
    }

    /// Admission and the actual ring push share the same owner lock. A
    /// deferred request is rejected before the writer closure after expiry.
    pub(crate) fn publish_on_ring(
        &mut self,
        source: &str,
        user: bool,
        tracked: bool,
        trace: u64,
        now_ms: u64,
        write: impl FnOnce() -> Result<
            libos_common::spawn_transport::SpawnRingPushReceiptV2,
            libos_common::spawn_transport::SpawnRingError,
        >,
    ) -> Result<
        libos_common::spawn_transport::SpawnRingPushReceiptV2,
        libos_common::spawn_transport::SpawnRingError,
    > {
        use libos_common::spawn_transport::SpawnRingError;
        if self.poll(now_ms).is_err() {
            return Err(SpawnRingError::BadLayout);
        }
        if self.phase != Phase::Queued {
            self.invalidate(Failure::PublicationReplay);
            return Err(SpawnRingError::BadLayout);
        }
        if source != SOURCE || !user || !self.transport_matches(tracked, trace) {
            self.invalidate(Failure::PublicationIdentity);
            return Err(SpawnRingError::BadLayout);
        }
        let receipt = match write() {
            Ok(receipt) => receipt,
            Err(error @ (SpawnRingError::Full | SpawnRingError::ConsumerStalled)) => {
                return Err(error);
            }
            Err(error) => {
                self.invalidate(Failure::EnqueueUnknown);
                return Err(error);
            }
        };
        // The actual effect is already published; never erase this identity
        // or return a retryable ring error after receiving the receipt.
        let valid = self.published(source, user, tracked, trace, receipt.sequence);
        if !valid {
            self.binding = Some(SpawnBinding {
                request_seq: receipt.sequence,
                request_trace: trace,
            });
        }
        Ok(receipt)
    }

    pub(crate) fn response(
        &mut self,
        source: &str,
        user: bool,
        tracked: bool,
        inflight: SpawnBinding,
        kind: u32,
        payload_len: usize,
        entry_trace: u64,
        owner: u32,
        response: SpawnResponseV2,
        now_ms: u64,
        activation: Option<abi::initial_image_activation::FailureObservationV1>,
    ) -> bool {
        if self.phase != Phase::Published {
            self.invalidate(Failure::ResponseReplay);
            return false;
        }
        if now_ms >= self.deadline_ms {
            self.invalidate(Failure::Deadline);
            return false;
        }
        let prefix_len = core::mem::size_of::<SpawnResponseV2>();
        let shape_valid = match activation {
            None => kind == SPAWN_MSG_KIND_RESPONSE && payload_len == prefix_len,
            Some(observed) => {
                kind == abi::spawn::SPAWN_MSG_KIND_INITIAL_ACTIVATION_FAILURE_V1
                    && payload_len
                        == prefix_len + abi::initial_image_activation::FailureObservationV1::BYTES
                    && observed.valid()
                    && observed.request_seq == inflight.request_seq
                    && observed.request_trace == inflight.request_trace
                    && response.status == abi::spawn::SPAWN_RESP_STATUS_ERROR
                    && response.reason == abi::spawn::SPAWN_REASON_INTERNAL
                    && response.pid == 0
                    && response.cap_count == 0
            }
        };
        if !shape_valid {
            self.invalidate(Failure::ResponseShape);
            return false;
        }
        if source != SOURCE
            || !user
            || !self.transport_matches(tracked, inflight.request_trace)
            || self.binding != Some(inflight)
            || entry_trace != inflight.request_trace
            || response.req_seq != inflight.request_seq
            || owner != SPAWN_RING_OWNER_DISPLAYOS
        {
            self.invalidate(Failure::ResponseIdentity);
            return false;
        }
        // Preserve the actual response even on a denied/invalid outcome. A
        // possible PID stays available for later owned cleanup, never adoption.
        let Some(identity) = self.identity else {
            self.invalidate(Failure::InvalidIdentity);
            return false;
        };
        self.receipt = Some(SpawnReceipt {
            identity,
            binding: inflight,
            response_trace: entry_trace,
            response_owner: owner,
            response,
        });
        self.activation_failure = activation;
        if response.status != SPAWN_RESP_STATUS_OK
            || response.reason != SPAWN_REASON_NONE
            || response.cap_count != 0
        {
            self.invalidate(Failure::ResponseOutcome);
            return false;
        }
        if !abi::proc::is_dynamic_pid_v1(response.pid) {
            self.invalidate(Failure::ResponsePid);
            return false;
        }
        self.phase = Phase::Spawned;
        true
    }

    pub(crate) fn activation_failure_observation(
        &self,
    ) -> Result<Option<abi::initial_image_activation::FailureObservationV1>, Failure> {
        let Some(observed) = self.activation_failure else {
            return Ok(None);
        };
        if observed.valid()
            && self.failure == Some(Failure::ResponseOutcome)
            && self.receipt.is_some_and(|r| {
                r.binding.request_seq == observed.request_seq
                    && r.binding.request_trace == observed.request_trace
                    && r.response.status == abi::spawn::SPAWN_RESP_STATUS_ERROR
                    && r.response.reason == abi::spawn::SPAWN_REASON_INTERNAL
                    && r.response.pid == 0
                    && r.response.cap_count == 0
            })
        {
            Ok(Some(observed))
        } else {
            Err(Failure::ResponseIdentity)
        }
    }

    pub(crate) fn malformed(&mut self, trace: u64) {
        if self
            .binding
            .is_some_and(|binding| binding.request_trace == trace)
        {
            self.invalidate(Failure::ResponseShape);
        }
    }

    pub(crate) fn orphan(&mut self, trace: u64, seq: u64) {
        if self
            .binding
            .is_some_and(|binding| binding.request_trace == trace || binding.request_seq == seq)
        {
            self.invalidate(if self.phase == Phase::Spawned {
                Failure::ResponseReplay
            } else {
                Failure::OrphanResponse
            });
        }
    }

    pub(crate) fn invalidate(&mut self, failure: Failure) {
        if self.failure.is_none() {
            self.failure = Some(failure);
        }
        self.phase = Phase::Invalidated;
    }

    /// Retained publication identity for diagnostics/cleanup only. Callers
    /// must use poll for admission; invalidation never erases an effect.
    pub(crate) fn original_binding(&self) -> Option<SpawnBinding> {
        self.binding
    }

    #[cfg(any(feature = "gtk-cold-search119", test))]
    pub(crate) fn transport_receipt(&self) -> Option<SpawnReceipt> {
        (self.tracked_stdout && self.phase == Phase::Spawned)
            .then_some(self.receipt)
            .flatten()
    }
    fn functional_receipt(&self, mut receipt: SpawnReceipt) -> Option<SpawnReceipt> {
        if self.tracked_stdout {
            let pair =
                libos_common::gtk_cold_capture::TracePair::new(receipt.binding.request_trace)?;
            if receipt.response_trace != pair.transport() {
                return None;
            }
            receipt.binding.request_trace = pair.functional();
        }
        Some(receipt)
    }

    /// Only the actual authenticated Wayland peer of an accepted spawn may
    /// report a pre-surface transport failure. The first failure is retained.
    pub(crate) fn seat_bootstrap_failed(
        &mut self,
        peer_pid: u32,
        client: u32,
        keyboard: u32,
    ) -> Option<SpawnReceipt> {
        if self.phase != Phase::Spawned || client == 0 || keyboard == 0 {
            return None;
        }
        let receipt = self.receipt?;
        if receipt.response.pid != peer_pid {
            return None;
        }
        self.invalidate(Failure::SeatTransport);
        self.functional_receipt(receipt)
    }

    pub(crate) fn failure_observation(
        &self,
    ) -> Option<libos_common::mac_graphics_frame::GtkLaunchFailureV1> {
        let failure = self.failure?;
        Some(libos_common::mac_graphics_frame::GtkLaunchFailureV1 {
            cause: failure as u32,
            request_seq: self.binding.map_or(0, |v| v.request_seq),
            request_trace: self.binding.map_or(0, |v| v.request_trace),
            response: self.receipt.map(|v| v.response),
        })
    }

    pub(crate) fn poll(&mut self, now_ms: u64) -> Result<Option<SpawnReceipt>, Failure> {
        if matches!(
            self.phase,
            Phase::Preparing | Phase::Queued | Phase::Published
        ) && now_ms >= self.deadline_ms
        {
            self.invalidate(Failure::Deadline);
        }
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        Ok(if self.phase == Phase::Spawned {
            self.receipt
                .and_then(|receipt| self.functional_receipt(receipt))
        } else {
            None
        })
    }
}
