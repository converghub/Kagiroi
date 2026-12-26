#[path = "../src/log/diagnostics_map.rs"]
mod diagnostics_map;

#[path = "../src/session/mod.rs"]
#[allow(dead_code)]
mod session;

#[allow(dead_code)]
#[path = "../src/runtime/tasks/wayland_runtime/scheduler_candidate.rs"]
mod scheduler_candidate;

use session::{
    Commit, DisplayAuthorityEventKind, DisplaySession, DisplaySessionRegistry, ExitClassification,
    FocusRegistry, Frame, FrameCommitLedger, InputRouteRegistry, ReadinessState, SessionError,
    SessionId, SurfaceId, SurfaceRegistry, WindowRole,
};

fn surface_id() -> SurfaceId {
    SurfaceId::from_raw(100)
}

fn session() -> DisplaySession {
    DisplaySession::new(SessionId::from_raw(9))
}

#[test]
fn display_session_registries_track_session_surface_focus_input_and_frames() {
    let session_id = SessionId::from_raw(44);
    let surface_id = SurfaceId::from_raw(4400);
    let mut sessions = DisplaySessionRegistry::new();
    let mut surfaces = SurfaceRegistry::new();
    let mut focus = FocusRegistry::new();
    let mut input = InputRouteRegistry::new();
    let mut frames = FrameCommitLedger::new();

    sessions.create_session(session_id).unwrap();
    assert_eq!(sessions.session_count(), 1);
    sessions
        .session_mut(session_id)
        .unwrap()
        .create_surface(surface_id)
        .unwrap();
    surfaces.register(session_id, surface_id).unwrap();
    assert_eq!(surfaces.session_for(surface_id), Some(session_id));

    focus.focus(session_id, surface_id);
    input.route_to(session_id, surface_id);
    assert_eq!(focus.focused(), Some((session_id, surface_id)));
    assert_eq!(input.route(session_id).unwrap().target, Some(surface_id));

    let frame = Frame::new(surface_id, 7, 800, 600);
    let commit = Commit::with_frame(9, true, frame);
    frames.record(session_id, surface_id, commit);
    let latest = frames.latest(surface_id).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(latest.commit_sequence, 9);
    assert_eq!(latest.frame_sequence, Some(7));
    assert!(latest.presentable);
}

#[test]
fn display_session_role_assignment_is_immutable() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();

    session
        .assign_role(surface_id, WindowRole::Toplevel)
        .unwrap();
    assert_eq!(
        session.assign_role(surface_id, WindowRole::Toplevel),
        Ok(())
    );
    assert_eq!(
        session.assign_role(surface_id, WindowRole::Popup),
        Err(SessionError::ConflictingRole {
            current: WindowRole::Toplevel,
            requested: WindowRole::Popup,
        })
    );

    let surface = session.surface(surface_id).unwrap();
    assert_eq!(surface.role, Some(WindowRole::Toplevel));
    assert_eq!(surface.readiness().role(), Some(WindowRole::Toplevel));
}

#[test]
fn display_session_presentable_surface_ready_requires_configure_ack_commit() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();
    session.note_xdg_surface_created(surface_id).unwrap();
    session
        .assign_role(surface_id, WindowRole::Toplevel)
        .unwrap();
    session.note_configure(surface_id, 12).unwrap();

    assert!(
        !session
            .commit_surface(surface_id, Commit::new(1, true))
            .unwrap()
    );
    assert_eq!(
        session.ack_configure(surface_id, 11),
        Err(SessionError::InvalidConfigureAck)
    );
    let readiness = session.surface(surface_id).unwrap().readiness();
    assert_eq!(readiness.acked_serial(), 0);
    assert_eq!(readiness.last_seen_ack_serial(), 11);
    assert_eq!(readiness.invalid_ack_count(), 1);
    assert!(!session.window_ready(surface_id));

    session.ack_configure(surface_id, 12).unwrap();
    assert_eq!(
        session.surface(surface_id).unwrap().readiness().state(),
        ReadinessState::ConfigureAcked
    );
    assert!(
        !session
            .commit_surface(surface_id, Commit::new(2, false))
            .unwrap()
    );
    assert!(!session.window_ready(surface_id));

    assert!(
        session
            .commit_surface(surface_id, Commit::new(3, true))
            .unwrap()
    );
    assert!(session.window_ready(surface_id));
    assert_eq!(
        session
            .surface(surface_id)
            .unwrap()
            .readiness()
            .commit_after_ack_count(),
        1
    );
}

#[test]
fn display_session_stale_ack_is_diagnostic_not_proof() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();
    session.note_xdg_surface_created(surface_id).unwrap();
    session
        .assign_role(surface_id, WindowRole::Toplevel)
        .unwrap();
    session.note_configure(surface_id, 21).unwrap();
    session.ack_configure(surface_id, 21).unwrap();

    session.note_configure(surface_id, 22).unwrap();
    assert_eq!(
        session.ack_configure(surface_id, 21),
        Err(SessionError::InvalidConfigureAck)
    );
    assert!(
        !session
            .commit_surface(surface_id, Commit::new(4, true))
            .unwrap()
    );

    let readiness = session.surface(surface_id).unwrap().readiness();
    assert_eq!(readiness.configured_serial(), 22);
    assert_eq!(readiness.acked_serial(), 0);
    assert_eq!(readiness.last_seen_ack_serial(), 21);
    assert_eq!(readiness.invalid_ack_count(), 1);
    assert_eq!(readiness.state(), ReadinessState::Configured);
    assert!(!session.window_ready(surface_id));
}

#[test]
fn resize_requires_a_fresh_ack_and_commit_after_an_already_presented_window() {
    let mut session = session();
    let id = surface_id();
    session.create_surface(id).unwrap();
    session.note_xdg_surface_created(id).unwrap();
    session.assign_role(id, WindowRole::Toplevel).unwrap();
    session.note_configure(id, 21).unwrap();
    session.ack_configure(id, 21).unwrap();
    assert!(session.commit_surface(id, Commit::new(1, true)).unwrap());

    session.note_configure(id, 22).unwrap();
    assert!(!session.window_ready(id));
    assert!(!session.commit_surface(id, Commit::new(2, true)).unwrap());
    assert_eq!(
        session.ack_configure(id, 21),
        Err(SessionError::InvalidConfigureAck)
    );
    assert!(!session.commit_surface(id, Commit::new(3, true)).unwrap());
    assert_eq!(
        session
            .surface(id)
            .unwrap()
            .readiness()
            .commit_after_ack_count(),
        1
    );

    session.ack_configure(id, 22).unwrap();
    assert!(!session.commit_surface(id, Commit::new(4, false)).unwrap());
    assert!(session.commit_surface(id, Commit::new(5, true)).unwrap());
    assert_eq!(session.surface(id).unwrap().readiness().acked_serial(), 22);
    assert_eq!(
        session
            .surface(id)
            .unwrap()
            .readiness()
            .commit_after_ack_count(),
        2
    );
    // Historical readiness cannot make a later non-presentable commit emit
    // a new CommitAfterAck / FirstFrameReady event.
    assert!(!session.commit_surface(id, Commit::new(6, false)).unwrap());
}

#[test]
fn presentable_surface_ready_requires_xdg_surface_created() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();
    session
        .assign_role(surface_id, WindowRole::Toplevel)
        .unwrap();
    session.note_configure(surface_id, 51).unwrap();
    session.ack_configure(surface_id, 51).unwrap();

    assert!(
        !session
            .commit_surface(surface_id, Commit::new(7, true))
            .unwrap()
    );
    assert!(!session.window_ready(surface_id));
    assert_eq!(
        session.surface(surface_id).unwrap().readiness().state(),
        ReadinessState::ConfigureAcked
    );
}

#[test]
fn xdg_surface_without_role_is_not_presentable_surface_ready() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();
    session.note_xdg_surface_created(surface_id).unwrap();
    session.note_configure(surface_id, 71).unwrap();
    session.ack_configure(surface_id, 71).unwrap();

    assert!(
        !session
            .commit_surface(surface_id, Commit::new(9, true))
            .unwrap()
    );
    assert!(!session.window_ready(surface_id));
    assert_eq!(
        session.surface(surface_id).unwrap().readiness().state(),
        ReadinessState::ConfigureAcked
    );
}

#[test]
fn display_session_exit_before_presentable_surface_ready_classified() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();
    session
        .assign_role(surface_id, WindowRole::Toplevel)
        .unwrap();

    assert_eq!(
        session.classify_exit(surface_id),
        ExitClassification::ExitedBeforePresentableSurfaceReady(ReadinessState::RoleAssigned)
    );
}

#[test]
fn display_session_emits_display_authority_window_chain() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();
    session.note_xdg_surface_created(surface_id).unwrap();
    session
        .assign_role(surface_id, WindowRole::Toplevel)
        .unwrap();
    session.note_configure(surface_id, 91).unwrap();
    session.ack_configure(surface_id, 91).unwrap();
    assert!(
        session
            .commit_surface(
                surface_id,
                Commit::with_frame(11, true, Frame::new(surface_id, 3, 640, 480)),
            )
            .unwrap()
    );

    let events = session.authority_events(surface_id).unwrap();
    let kinds = events.iter().map(|event| event.kind).collect::<Vec<_>>();
    let native_events = events
        .iter()
        .map(|event| event.native_display_event())
        .collect::<Vec<_>>();
    let lines = events
        .iter()
        .map(|event| event.native_proof_line("kagiroi.native_window_probe"))
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            DisplayAuthorityEventKind::SurfaceReady,
            DisplayAuthorityEventKind::RoleAssigned,
            DisplayAuthorityEventKind::Configure,
            DisplayAuthorityEventKind::AckConfigure,
            DisplayAuthorityEventKind::CommitAfterAck,
            DisplayAuthorityEventKind::PresentableSurfaceReady,
            DisplayAuthorityEventKind::FirstFrameReady,
        ]
    );
    assert!(
        events
            .iter()
            .all(|event| event.proof_authority() == "display_observed")
    );
    assert!(native_events.iter().all(|event| {
        event.authority == abi::native_display::NativeDisplayAuthority::DisplayObserved
    }));
    assert_eq!(
        native_events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>(),
        vec![
            abi::native_display::NativeDisplayAuthorityEventKind::SurfaceReady,
            abi::native_display::NativeDisplayAuthorityEventKind::RoleAssigned,
            abi::native_display::NativeDisplayAuthorityEventKind::Configure,
            abi::native_display::NativeDisplayAuthorityEventKind::AckConfigure,
            abi::native_display::NativeDisplayAuthorityEventKind::CommitAfterAck,
            abi::native_display::NativeDisplayAuthorityEventKind::WindowReady,
            abi::native_display::NativeDisplayAuthorityEventKind::FirstFrameReady,
        ]
    );
    assert!(native_events.iter().all(|event| {
        event.session_id == abi::native_display::NativeDisplaySessionId::new(9)
            && event.surface_id == abi::native_display::NativeDisplaySurfaceId::new(100)
    }));
    for (line, kind) in lines.iter().zip(kinds.iter()) {
        assert!(line.contains("app_id=kagiroi.native_window_probe"));
        assert!(line.contains(&format!("event={}", kind.label())));
        assert!(line.contains("session_id=9"));
        assert!(line.contains("surface_id=100"));
        assert!(line.contains("proof_source=structured"));
        assert!(line.contains("proof_authority=display_observed"));
        assert!(!line.contains("self_reported"));
    }
    assert_eq!(
        events
            .iter()
            .find(|event| event.kind == DisplayAuthorityEventKind::CommitAfterAck)
            .unwrap()
            .commit_sequence,
        Some(11)
    );
    let native_commit_after_ack = native_events
        .iter()
        .find(|event| {
            event.kind == abi::native_display::NativeDisplayAuthorityEventKind::CommitAfterAck
        })
        .unwrap();
    assert_eq!(
        native_commit_after_ack.configure_serial,
        abi::native_display::NativeDisplayConfigureSerialId::new(91)
    );
    assert_eq!(native_commit_after_ack.commit_sequence, 11);
    assert_eq!(
        events
            .iter()
            .find(|event| event.kind == DisplayAuthorityEventKind::FirstFrameReady)
            .unwrap()
            .frame_sequence,
        Some(3)
    );
    let native_first_frame = native_events
        .iter()
        .find(|event| {
            event.kind == abi::native_display::NativeDisplayAuthorityEventKind::FirstFrameReady
        })
        .unwrap();
    assert_eq!(native_first_frame.frame_sequence, 3);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("event=role_assigned") && line.contains("role=toplevel"))
    );
    assert!(lines.iter().any(|line| line.contains("event=configure")
        && line.contains("serial=91")
        && line.contains("proof_status=observed")));
    assert!(lines.iter().any(|line| line.contains("event=ack_configure")
        && line.contains("serial=91")
        && line.contains("proof_status=matched")));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("event=commit_after_ack")
                && line.contains("commit_sequence=11"))
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("event=presentable_surface_ready")
                && line.contains("serial=91"))
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("event=first_frame_ready")
                && line.contains("frame_id=3")
                && line.contains("frame_sequence=3"))
    );
}

#[test]
fn display_session_surface_authority_does_not_emit_presentable_surface_ready() {
    let mut session = session();
    let surface_id = surface_id();
    session.create_surface(surface_id).unwrap();

    let events = session.authority_events(surface_id).unwrap();

    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, DisplayAuthorityEventKind::SurfaceReady);
    assert_eq!(events[0].kind.label(), "surface_ready");
    let lines = events
        .iter()
        .map(|event| event.native_proof_line("kagiroi.native_window_probe"))
        .collect::<Vec<_>>();
    assert!(
        !events
            .iter()
            .any(|event| event.kind == DisplayAuthorityEventKind::PresentableSurfaceReady)
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("event=presentable_surface_ready"))
    );
    assert!(!lines.iter().any(|line| line.contains("event=window_ready")));
    assert!(
        lines
            .iter()
            .all(|line| line.contains("proof_authority=display_observed"))
    );
    assert!(lines.iter().all(|line| !line.contains("self_reported")));
}
