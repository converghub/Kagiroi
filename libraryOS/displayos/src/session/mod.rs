extern crate alloc;

use abi::native_display::{
    NativeDisplayAuthority, NativeDisplayAuthorityEvent, NativeDisplayAuthorityEventKind,
    NativeDisplayConfigureSerialId, NativeDisplaySessionId, NativeDisplaySurfaceId,
    NativeDisplayWindowRole,
};
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use core::fmt::{self, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SessionId(u64);

impl SessionId {
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub(crate) const fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SurfaceId(u64);

impl SurfaceId {
    pub(crate) const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub(crate) const fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowRole {
    Toplevel,
    Popup,
    Subsurface,
    ShellSurface,
}

impl WindowRole {
    fn is_window_candidate(self) -> bool {
        matches!(self, Self::Toplevel)
    }

    const fn klog2_code(self) -> u16 {
        match self {
            Self::Toplevel => 1,
            Self::Popup => 2,
            Self::Subsurface => 3,
            Self::ShellSurface => 4,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Toplevel => "toplevel",
            Self::Popup => "popup",
            Self::Subsurface => "subsurface",
            Self::ShellSurface => "shell_surface",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub surface_id: SurfaceId,
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
}

impl Frame {
    pub(crate) const fn new(surface_id: SurfaceId, sequence: u64, width: u32, height: u32) -> Self {
        Self {
            surface_id,
            sequence,
            width,
            height,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Commit {
    pub sequence: u64,
    pub has_buffer: bool,
    pub frame: Option<Frame>,
}

impl Commit {
    pub(crate) const fn new(sequence: u64, has_buffer: bool) -> Self {
        Self {
            sequence,
            has_buffer,
            frame: None,
        }
    }

    pub(crate) const fn with_frame(sequence: u64, has_buffer: bool, frame: Frame) -> Self {
        Self {
            sequence,
            has_buffer,
            frame: Some(frame),
        }
    }

    fn is_presentable(&self) -> bool {
        self.has_buffer || self.frame.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InputRoute {
    pub target: Option<SurfaceId>,
    pub generation: u64,
}

impl InputRoute {
    pub(crate) fn route_to(&mut self, surface_id: SurfaceId) {
        self.target = Some(surface_id);
        self.generation = self.generation.saturating_add(1);
    }

    pub(crate) fn clear(&mut self) {
        self.target = None;
        self.generation = self.generation.saturating_add(1);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Visibility {
    #[default]
    Hidden,
    Visible,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Focus {
    #[default]
    Unfocused,
    Focused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CloseRequest {
    pub requested: bool,
    pub serial: u64,
}

impl CloseRequest {
    pub(crate) fn request(&mut self, serial: u64) {
        self.requested = true;
        self.serial = serial;
    }

    pub(crate) fn clear(&mut self) {
        self.requested = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadinessState {
    Empty,
    SurfaceReady,
    XdgSurfaceCreated,
    RoleAssigned,
    Configured,
    ConfigureAcked,
    PresentableSurfaceReady,
}

impl ReadinessState {
    const fn klog2_level(self) -> u16 {
        match self {
            Self::Empty => 0,
            Self::SurfaceReady => 1,
            Self::XdgSurfaceCreated => 2,
            Self::RoleAssigned => 3,
            Self::Configured => 4,
            Self::ConfigureAcked => 5,
            Self::PresentableSurfaceReady => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisplayAuthorityEventKind {
    SurfaceReady,
    RoleAssigned,
    Configure,
    AckConfigure,
    CommitAfterAck,
    PresentableSurfaceReady,
    FirstFrameReady,
}

impl DisplayAuthorityEventKind {
    const fn klog2_event_id(self) -> abi::klog2::KlogEventId {
        match self {
            Self::SurfaceReady => abi::klog2::KlogEventId::SurfaceCreated,
            Self::RoleAssigned => abi::klog2::KlogEventId::WindowRoleAssigned,
            Self::Configure => abi::klog2::KlogEventId::ConfigureSent,
            Self::AckConfigure => abi::klog2::KlogEventId::AckConfigureSeen,
            Self::CommitAfterAck => abi::klog2::KlogEventId::CommitAfterAckSeen,
            Self::PresentableSurfaceReady => abi::klog2::KlogEventId::PresentableSurfaceReady,
            Self::FirstFrameReady => abi::klog2::KlogEventId::FirstFrameReady,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::SurfaceReady => "surface_ready",
            Self::RoleAssigned => "role_assigned",
            Self::Configure => "configure",
            Self::AckConfigure => "ack_configure",
            Self::CommitAfterAck => "commit_after_ack",
            Self::PresentableSurfaceReady => "presentable_surface_ready",
            Self::FirstFrameReady => "first_frame_ready",
        }
    }
}

impl From<DisplayAuthorityEventKind> for NativeDisplayAuthorityEventKind {
    fn from(kind: DisplayAuthorityEventKind) -> Self {
        match kind {
            DisplayAuthorityEventKind::SurfaceReady => Self::SurfaceReady,
            DisplayAuthorityEventKind::RoleAssigned => Self::RoleAssigned,
            DisplayAuthorityEventKind::Configure => Self::Configure,
            DisplayAuthorityEventKind::AckConfigure => Self::AckConfigure,
            DisplayAuthorityEventKind::CommitAfterAck => Self::CommitAfterAck,
            DisplayAuthorityEventKind::PresentableSurfaceReady => Self::WindowReady,
            DisplayAuthorityEventKind::FirstFrameReady => Self::FirstFrameReady,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DisplayAuthorityEvent {
    pub session_id: SessionId,
    pub surface_id: SurfaceId,
    pub kind: DisplayAuthorityEventKind,
    pub role: Option<WindowRole>,
    pub serial: Option<u32>,
    pub commit_sequence: Option<u64>,
    pub frame_sequence: Option<u64>,
}

impl DisplayAuthorityEvent {
    pub(crate) const fn proof_authority(self) -> &'static str {
        "display_observed"
    }

    pub(crate) const fn proof_source(self) -> &'static str {
        "structured"
    }

    pub(crate) const fn proof_status(self) -> &'static str {
        match self.kind {
            DisplayAuthorityEventKind::AckConfigure => "matched",
            _ => "observed",
        }
    }

    pub(crate) fn write_native_proof_line(self, app_id: &str, out: &mut impl Write) -> fmt::Result {
        write!(
            out,
            "[APP][NATIVE] app_id={} event={} session_id={} surface_id={} proof_source={} proof_status={} proof_authority={}",
            app_id,
            self.kind.label(),
            self.session_id.raw(),
            self.surface_id.raw(),
            self.proof_source(),
            self.proof_status(),
            self.proof_authority()
        )?;
        if let Some(role) = self.role {
            write!(out, " role={}", role.label())?;
        }
        if let Some(serial) = self.serial {
            write!(out, " serial={}", serial)?;
        }
        if let Some(commit_sequence) = self.commit_sequence {
            write!(out, " commit_sequence={}", commit_sequence)?;
        }
        if let Some(frame_sequence) = self.frame_sequence {
            write!(
                out,
                " frame_id={} frame_sequence={}",
                frame_sequence, frame_sequence
            )?;
        }
        Ok(())
    }

    pub(crate) fn native_proof_line(self, app_id: &str) -> String {
        let mut line = String::new();
        let _ = self.write_native_proof_line(app_id, &mut line);
        line
    }

    pub(crate) fn native_display_event(self) -> NativeDisplayAuthorityEvent {
        NativeDisplayAuthorityEvent::from(self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DisplaySessionRegistry {
    sessions: BTreeMap<SessionId, DisplaySession>,
}

impl DisplaySessionRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            sessions: BTreeMap::new(),
        }
    }

    pub(crate) fn create_session(
        &mut self,
        session_id: SessionId,
    ) -> Result<&DisplaySession, SessionError> {
        if self.sessions.contains_key(&session_id) {
            return Err(SessionError::DuplicateSession);
        }
        self.sessions
            .insert(session_id, DisplaySession::new(session_id));
        self.sessions
            .get(&session_id)
            .ok_or(SessionError::UnknownSession)
    }

    pub(crate) fn ensure_session(&mut self, session_id: SessionId) -> &mut DisplaySession {
        self.sessions
            .entry(session_id)
            .or_insert_with(|| DisplaySession::new(session_id))
    }

    pub(crate) fn session(&self, session_id: SessionId) -> Option<&DisplaySession> {
        self.sessions.get(&session_id)
    }

    pub(crate) fn session_mut(&mut self, session_id: SessionId) -> Option<&mut DisplaySession> {
        self.sessions.get_mut(&session_id)
    }

    pub(crate) fn session_count(&self) -> usize {
        self.sessions.len()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SurfaceRegistry {
    owners: BTreeMap<SurfaceId, SessionId>,
}

impl SurfaceRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            owners: BTreeMap::new(),
        }
    }

    pub(crate) fn register(
        &mut self,
        session_id: SessionId,
        surface_id: SurfaceId,
    ) -> Result<(), SessionError> {
        match self.owners.get(&surface_id).copied() {
            Some(current) if current == session_id => Ok(()),
            Some(_) => Err(SessionError::DuplicateSurface),
            None => {
                self.owners.insert(surface_id, session_id);
                Ok(())
            }
        }
    }

    pub(crate) fn session_for(&self, surface_id: SurfaceId) -> Option<SessionId> {
        self.owners.get(&surface_id).copied()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FocusRegistry {
    focused: Option<(SessionId, SurfaceId)>,
    generation: u64,
}

impl FocusRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            focused: None,
            generation: 0,
        }
    }

    pub(crate) fn focus(&mut self, session_id: SessionId, surface_id: SurfaceId) {
        self.focused = Some((session_id, surface_id));
        self.generation = self.generation.saturating_add(1);
    }

    pub(crate) fn clear(&mut self) {
        self.focused = None;
        self.generation = self.generation.saturating_add(1);
    }

    pub(crate) const fn focused(&self) -> Option<(SessionId, SurfaceId)> {
        self.focused
    }

    pub(crate) const fn generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InputRouteRegistry {
    routes: BTreeMap<SessionId, InputRoute>,
}

impl InputRouteRegistry {
    pub(crate) const fn new() -> Self {
        Self {
            routes: BTreeMap::new(),
        }
    }

    pub(crate) fn route_to(&mut self, session_id: SessionId, surface_id: SurfaceId) {
        self.routes
            .entry(session_id)
            .or_default()
            .route_to(surface_id);
    }

    pub(crate) fn clear(&mut self, session_id: SessionId) {
        self.routes.entry(session_id).or_default().clear();
    }

    pub(crate) fn route(&self, session_id: SessionId) -> Option<InputRoute> {
        self.routes.get(&session_id).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrameCommitRecord {
    pub session_id: SessionId,
    pub surface_id: SurfaceId,
    pub commit_sequence: u64,
    pub frame_sequence: Option<u64>,
    pub presentable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FrameCommitLedger {
    records: Vec<FrameCommitRecord>,
}

impl FrameCommitLedger {
    pub(crate) const fn new() -> Self {
        Self {
            records: Vec::new(),
        }
    }

    pub(crate) fn record(&mut self, session_id: SessionId, surface_id: SurfaceId, commit: Commit) {
        self.records.push(FrameCommitRecord {
            session_id,
            surface_id,
            commit_sequence: commit.sequence,
            frame_sequence: commit.frame.map(|frame| frame.sequence),
            presentable: commit.is_presentable(),
        });
    }

    pub(crate) fn latest(&self, surface_id: SurfaceId) -> Option<FrameCommitRecord> {
        self.records
            .iter()
            .rev()
            .copied()
            .find(|record| record.surface_id == surface_id)
    }

    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }
}

impl From<WindowRole> for NativeDisplayWindowRole {
    fn from(role: WindowRole) -> Self {
        match role {
            WindowRole::Toplevel => Self::Toplevel,
            WindowRole::Popup => Self::Popup,
            WindowRole::Subsurface => Self::Subsurface,
            WindowRole::ShellSurface => Self::ShellSurface,
        }
    }
}

impl From<DisplayAuthorityEvent> for NativeDisplayAuthorityEvent {
    fn from(event: DisplayAuthorityEvent) -> Self {
        let mut native = NativeDisplayAuthorityEvent::new(
            event.kind.into(),
            NativeDisplayAuthority::DisplayObserved,
        )
        .with_session_id(NativeDisplaySessionId::new(event.session_id.raw()))
        .with_surface_id(NativeDisplaySurfaceId::new(event.surface_id.raw()));
        if let Some(role) = event.role {
            native = native.with_role(role.into());
        }
        if let Some(serial) = event.serial {
            native = native.with_configure_serial(NativeDisplayConfigureSerialId::new(serial));
        }
        if let Some(commit_sequence) = event.commit_sequence {
            native = native.with_commit_sequence(commit_sequence);
        }
        if let Some(frame_sequence) = event.frame_sequence {
            native = native.with_frame_sequence(frame_sequence);
        }
        native
    }
}

#[cfg(not(any(test, target_arch = "wasm32")))]
fn emit_display_authority_klog2(event: DisplayAuthorityEvent, readiness: ReadinessState) {
    crate::trace::klog2::emit_display_authority_event(crate::trace::klog2::DisplayAuthorityEvent {
        event: event.kind.klog2_event_id(),
        session_id: event.session_id.raw(),
        surface_id: event.surface_id.raw(),
        serial: event.serial,
        role: event.role.map(WindowRole::klog2_code).unwrap_or(0),
        readiness_level: readiness.klog2_level(),
        commit_sequence: event.commit_sequence,
        frame_sequence: event.frame_sequence,
        flags: 0,
    });
}

#[cfg(any(test, target_arch = "wasm32"))]
fn emit_display_authority_klog2(event: DisplayAuthorityEvent, readiness: ReadinessState) {
    let _ = event;
    let _ = readiness;
}

#[cfg(not(any(test, target_arch = "wasm32")))]
fn emit_display_session_created_klog2(session_id: SessionId) {
    crate::trace::klog2::emit_display_session_created(session_id.raw());
}

#[cfg(any(test, target_arch = "wasm32"))]
fn emit_display_session_created_klog2(session_id: SessionId) {
    let _ = session_id;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WindowReadinessFsm {
    surface_created: bool,
    xdg_surface_created: bool,
    role: Option<WindowRole>,
    configured_serial: u32,
    acked_serial: u32,
    last_seen_ack_serial: u32,
    invalid_ack_count: u64,
    acked_current_configure: bool,
    commit_count: u64,
    commit_after_ack_count: u64,
    window_ready_reached: bool,
}

impl WindowReadinessFsm {
    pub(crate) const fn new() -> Self {
        Self {
            surface_created: false,
            xdg_surface_created: false,
            role: None,
            configured_serial: 0,
            acked_serial: 0,
            last_seen_ack_serial: 0,
            invalid_ack_count: 0,
            acked_current_configure: false,
            commit_count: 0,
            commit_after_ack_count: 0,
            window_ready_reached: false,
        }
    }

    pub(crate) fn note_surface_created(&mut self) {
        self.surface_created = true;
    }

    pub(crate) fn note_xdg_surface_created(&mut self) {
        self.xdg_surface_created = true;
    }

    pub(crate) fn assign_role(&mut self, role: WindowRole) -> Result<(), SessionError> {
        match self.role {
            Some(current) if current == role => Ok(()),
            Some(current) => Err(SessionError::ConflictingRole {
                current,
                requested: role,
            }),
            None => {
                self.role = Some(role);
                Ok(())
            }
        }
    }

    pub(crate) fn note_configure(&mut self, serial: u32) {
        self.configured_serial = serial;
        self.acked_serial = 0;
        self.acked_current_configure = false;
        self.window_ready_reached = false;
    }

    pub(crate) fn ack_configure(&mut self, serial: u32) -> bool {
        self.last_seen_ack_serial = serial;
        if self.configured_serial != 0 && serial == self.configured_serial {
            self.acked_serial = serial;
            self.acked_current_configure = true;
            true
        } else {
            self.invalid_ack_count = self.invalid_ack_count.saturating_add(1);
            self.acked_current_configure = false;
            false
        }
    }

    pub(crate) fn note_commit(&mut self, commit: Commit) -> bool {
        self.commit_count = self.commit_count.saturating_add(1);
        let role_is_window_candidate = match self.role {
            Some(role) => role.is_window_candidate(),
            None => false,
        };
        let accepted = self.surface_created
            && self.xdg_surface_created
            && role_is_window_candidate
            && self.acked_current_configure
            && commit.is_presentable();
        if accepted {
            self.commit_after_ack_count = self.commit_after_ack_count.saturating_add(1);
            self.window_ready_reached = true;
        }
        accepted
    }

    pub(crate) const fn surface_ready(&self) -> bool {
        self.surface_created
    }

    pub(crate) const fn xdg_surface_created(&self) -> bool {
        self.xdg_surface_created
    }

    pub(crate) const fn window_ready(&self) -> bool {
        self.window_ready_reached
    }

    pub(crate) const fn role(&self) -> Option<WindowRole> {
        self.role
    }

    pub(crate) const fn configured_serial(&self) -> u32 {
        self.configured_serial
    }

    pub(crate) const fn acked_serial(&self) -> u32 {
        self.acked_serial
    }

    pub(crate) const fn last_seen_ack_serial(&self) -> u32 {
        self.last_seen_ack_serial
    }

    pub(crate) const fn invalid_ack_count(&self) -> u64 {
        self.invalid_ack_count
    }

    pub(crate) const fn commit_count(&self) -> u64 {
        self.commit_count
    }

    pub(crate) const fn commit_after_ack_count(&self) -> u64 {
        self.commit_after_ack_count
    }

    pub(crate) const fn state(&self) -> ReadinessState {
        if self.window_ready_reached {
            ReadinessState::PresentableSurfaceReady
        } else if self.acked_current_configure {
            ReadinessState::ConfigureAcked
        } else if self.configured_serial != 0 {
            ReadinessState::Configured
        } else if self.role.is_some() {
            ReadinessState::RoleAssigned
        } else if self.xdg_surface_created {
            ReadinessState::XdgSurfaceCreated
        } else if self.surface_created {
            ReadinessState::SurfaceReady
        } else {
            ReadinessState::Empty
        }
    }

    fn authority_events(
        &self,
        session_id: SessionId,
        surface_id: SurfaceId,
        latest_commit: Option<Commit>,
        latest_frame: Option<Frame>,
    ) -> alloc::vec::Vec<DisplayAuthorityEvent> {
        let mut events = alloc::vec::Vec::new();
        if self.surface_created {
            events.push(DisplayAuthorityEvent {
                session_id,
                surface_id,
                kind: DisplayAuthorityEventKind::SurfaceReady,
                role: None,
                serial: None,
                commit_sequence: None,
                frame_sequence: None,
            });
        }
        if let Some(role) = self.role {
            events.push(DisplayAuthorityEvent {
                session_id,
                surface_id,
                kind: DisplayAuthorityEventKind::RoleAssigned,
                role: Some(role),
                serial: None,
                commit_sequence: None,
                frame_sequence: None,
            });
        }
        if self.configured_serial != 0 {
            events.push(DisplayAuthorityEvent {
                session_id,
                surface_id,
                kind: DisplayAuthorityEventKind::Configure,
                role: self.role,
                serial: Some(self.configured_serial),
                commit_sequence: None,
                frame_sequence: None,
            });
        }
        if self.acked_serial != 0 {
            events.push(DisplayAuthorityEvent {
                session_id,
                surface_id,
                kind: DisplayAuthorityEventKind::AckConfigure,
                role: self.role,
                serial: Some(self.acked_serial),
                commit_sequence: None,
                frame_sequence: None,
            });
        }
        if self.commit_after_ack_count != 0 {
            events.push(DisplayAuthorityEvent {
                session_id,
                surface_id,
                kind: DisplayAuthorityEventKind::CommitAfterAck,
                role: self.role,
                serial: Some(self.acked_serial),
                commit_sequence: latest_commit.map(|commit| commit.sequence),
                frame_sequence: latest_frame.map(|frame| frame.sequence),
            });
        }
        if self.window_ready_reached {
            events.push(DisplayAuthorityEvent {
                session_id,
                surface_id,
                kind: DisplayAuthorityEventKind::PresentableSurfaceReady,
                role: self.role,
                serial: Some(self.acked_serial),
                commit_sequence: latest_commit.map(|commit| commit.sequence),
                frame_sequence: latest_frame.map(|frame| frame.sequence),
            });
        }
        if self.window_ready_reached {
            if let Some(frame) = latest_frame {
                events.push(DisplayAuthorityEvent {
                    session_id,
                    surface_id,
                    kind: DisplayAuthorityEventKind::FirstFrameReady,
                    role: self.role,
                    serial: Some(self.acked_serial),
                    commit_sequence: latest_commit.map(|commit| commit.sequence),
                    frame_sequence: Some(frame.sequence),
                });
            }
        }
        events
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Surface {
    pub id: SurfaceId,
    pub xdg_surface_created: bool,
    pub role: Option<WindowRole>,
    pub latest_commit: Option<Commit>,
    pub latest_frame: Option<Frame>,
    pub input_route: InputRoute,
    pub visibility: Visibility,
    pub focus: Focus,
    pub close_request: CloseRequest,
    readiness: WindowReadinessFsm,
}

impl Surface {
    pub(crate) fn new(id: SurfaceId) -> Self {
        let mut readiness = WindowReadinessFsm::new();
        readiness.note_surface_created();
        Self {
            id,
            xdg_surface_created: false,
            role: None,
            latest_commit: None,
            latest_frame: None,
            input_route: InputRoute::default(),
            visibility: Visibility::Hidden,
            focus: Focus::Unfocused,
            close_request: CloseRequest::default(),
            readiness,
        }
    }

    pub(crate) fn note_xdg_surface_created(&mut self) {
        self.xdg_surface_created = true;
        self.readiness.note_xdg_surface_created();
    }

    pub(crate) fn assign_role(&mut self, role: WindowRole) -> Result<(), SessionError> {
        self.readiness.assign_role(role)?;
        self.role = Some(role);
        Ok(())
    }

    pub(crate) fn note_configure(&mut self, serial: u32) {
        self.readiness.note_configure(serial);
    }

    pub(crate) fn ack_configure(&mut self, serial: u32) -> bool {
        self.readiness.ack_configure(serial)
    }

    pub(crate) fn commit(&mut self, commit: Commit) -> bool {
        self.latest_frame = commit.frame;
        self.latest_commit = Some(commit);
        self.readiness.note_commit(commit)
    }

    pub(crate) const fn readiness(&self) -> &WindowReadinessFsm {
        &self.readiness
    }

    pub(crate) const fn surface_ready(&self) -> bool {
        self.readiness.surface_ready()
    }

    pub(crate) const fn xdg_surface_created(&self) -> bool {
        self.readiness.xdg_surface_created()
    }

    pub(crate) const fn window_ready(&self) -> bool {
        self.readiness.window_ready()
    }

    pub(crate) fn authority_events(
        &self,
        session_id: SessionId,
    ) -> alloc::vec::Vec<DisplayAuthorityEvent> {
        self.readiness
            .authority_events(session_id, self.id, self.latest_commit, self.latest_frame)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionError {
    DuplicateSession,
    UnknownSession,
    DuplicateSurface,
    UnknownSurface,
    ConflictingRole {
        current: WindowRole,
        requested: WindowRole,
    },
    InvalidConfigureAck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExitClassification {
    UnknownSurface,
    ExitedBeforePresentableSurfaceReady(ReadinessState),
    ExitedAfterPresentableSurfaceReady,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisplaySession {
    pub id: SessionId,
    surfaces: BTreeMap<SurfaceId, Surface>,
}

impl DisplaySession {
    pub(crate) fn new(id: SessionId) -> Self {
        emit_display_session_created_klog2(id);
        Self {
            id,
            surfaces: BTreeMap::new(),
        }
    }

    pub(crate) fn create_surface(
        &mut self,
        surface_id: SurfaceId,
    ) -> Result<&Surface, SessionError> {
        if self.surfaces.contains_key(&surface_id) {
            return Err(SessionError::DuplicateSurface);
        }
        self.surfaces.insert(surface_id, Surface::new(surface_id));
        emit_display_authority_klog2(
            DisplayAuthorityEvent {
                session_id: self.id,
                surface_id,
                kind: DisplayAuthorityEventKind::SurfaceReady,
                role: None,
                serial: None,
                commit_sequence: None,
                frame_sequence: None,
            },
            ReadinessState::SurfaceReady,
        );
        self.surfaces
            .get(&surface_id)
            .ok_or(SessionError::UnknownSurface)
    }

    pub(crate) fn surface(&self, surface_id: SurfaceId) -> Option<&Surface> {
        self.surfaces.get(&surface_id)
    }

    pub(crate) fn assign_role(
        &mut self,
        surface_id: SurfaceId,
        role: WindowRole,
    ) -> Result<(), SessionError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SessionError::UnknownSurface)?;
        surface.assign_role(role)?;
        emit_display_authority_klog2(
            DisplayAuthorityEvent {
                session_id: self.id,
                surface_id,
                kind: DisplayAuthorityEventKind::RoleAssigned,
                role: Some(role),
                serial: None,
                commit_sequence: None,
                frame_sequence: None,
            },
            surface.readiness().state(),
        );
        Ok(())
    }

    pub(crate) fn note_xdg_surface_created(
        &mut self,
        surface_id: SurfaceId,
    ) -> Result<(), SessionError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SessionError::UnknownSurface)?;
        surface.note_xdg_surface_created();
        Ok(())
    }

    pub(crate) fn note_configure(
        &mut self,
        surface_id: SurfaceId,
        serial: u32,
    ) -> Result<(), SessionError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SessionError::UnknownSurface)?;
        surface.note_configure(serial);
        emit_display_authority_klog2(
            DisplayAuthorityEvent {
                session_id: self.id,
                surface_id,
                kind: DisplayAuthorityEventKind::Configure,
                role: surface.role,
                serial: Some(serial),
                commit_sequence: None,
                frame_sequence: None,
            },
            surface.readiness().state(),
        );
        Ok(())
    }

    pub(crate) fn ack_configure(
        &mut self,
        surface_id: SurfaceId,
        serial: u32,
    ) -> Result<(), SessionError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SessionError::UnknownSurface)?;
        if surface.ack_configure(serial) {
            emit_display_authority_klog2(
                DisplayAuthorityEvent {
                    session_id: self.id,
                    surface_id,
                    kind: DisplayAuthorityEventKind::AckConfigure,
                    role: surface.role,
                    serial: Some(serial),
                    commit_sequence: None,
                    frame_sequence: None,
                },
                surface.readiness().state(),
            );
            Ok(())
        } else {
            Err(SessionError::InvalidConfigureAck)
        }
    }

    pub(crate) fn commit_surface(
        &mut self,
        surface_id: SurfaceId,
        commit: Commit,
    ) -> Result<bool, SessionError> {
        let surface = self
            .surfaces
            .get_mut(&surface_id)
            .ok_or(SessionError::UnknownSurface)?;
        let was_window_ready = surface.window_ready();
        let window_ready = surface.commit(commit);
        if window_ready {
            emit_display_authority_klog2(
                DisplayAuthorityEvent {
                    session_id: self.id,
                    surface_id,
                    kind: DisplayAuthorityEventKind::CommitAfterAck,
                    role: surface.role,
                    serial: Some(surface.readiness().acked_serial()),
                    commit_sequence: Some(commit.sequence),
                    frame_sequence: commit.frame.map(|frame| frame.sequence),
                },
                surface.readiness().state(),
            );
            if !was_window_ready {
                emit_display_authority_klog2(
                    DisplayAuthorityEvent {
                        session_id: self.id,
                        surface_id,
                        kind: DisplayAuthorityEventKind::PresentableSurfaceReady,
                        role: surface.role,
                        serial: Some(surface.readiness().acked_serial()),
                        commit_sequence: Some(commit.sequence),
                        frame_sequence: commit.frame.map(|frame| frame.sequence),
                    },
                    surface.readiness().state(),
                );
            }
            if let Some(frame) = commit.frame {
                emit_display_authority_klog2(
                    DisplayAuthorityEvent {
                        session_id: self.id,
                        surface_id,
                        kind: DisplayAuthorityEventKind::FirstFrameReady,
                        role: surface.role,
                        serial: Some(surface.readiness().acked_serial()),
                        commit_sequence: Some(commit.sequence),
                        frame_sequence: Some(frame.sequence),
                    },
                    surface.readiness().state(),
                );
            }
        }
        Ok(window_ready)
    }

    pub(crate) fn surface_ready(&self, surface_id: SurfaceId) -> bool {
        self.surface(surface_id)
            .map(|surface| surface.surface_ready())
            .unwrap_or(false)
    }

    pub(crate) fn xdg_surface_created(&self, surface_id: SurfaceId) -> bool {
        self.surface(surface_id)
            .map(|surface| surface.xdg_surface_created())
            .unwrap_or(false)
    }

    pub(crate) fn window_ready(&self, surface_id: SurfaceId) -> bool {
        self.surface(surface_id)
            .map(|surface| surface.window_ready())
            .unwrap_or(false)
    }

    pub(crate) fn classify_exit(&self, surface_id: SurfaceId) -> ExitClassification {
        match self.surface(surface_id) {
            Some(surface) if surface.window_ready() => {
                ExitClassification::ExitedAfterPresentableSurfaceReady
            }
            Some(surface) => {
                ExitClassification::ExitedBeforePresentableSurfaceReady(surface.readiness().state())
            }
            None => ExitClassification::UnknownSurface,
        }
    }

    pub(crate) fn surface_count(&self) -> usize {
        self.surfaces.len()
    }

    pub(crate) fn authority_events(
        &self,
        surface_id: SurfaceId,
    ) -> Result<alloc::vec::Vec<DisplayAuthorityEvent>, SessionError> {
        self.surface(surface_id)
            .map(|surface| surface.authority_events(self.id))
            .ok_or(SessionError::UnknownSurface)
    }
}
