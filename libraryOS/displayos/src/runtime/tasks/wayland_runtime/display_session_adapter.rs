use crate::session::{Commit, DisplaySession, SessionError, SessionId, SurfaceId, WindowRole};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WaylandSurfaceRef {
    pub client_tag: u32,
    pub wl_surface_id: u32,
}

impl WaylandSurfaceRef {
    pub(crate) const fn new(client_tag: u32, wl_surface_id: u32) -> Self {
        Self {
            client_tag,
            wl_surface_id,
        }
    }

    pub(crate) const fn to_surface_id(self) -> SurfaceId {
        SurfaceId::from_raw(((self.client_tag as u64) << 32) | self.wl_surface_id as u64)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WaylandReadinessProjection {
    pub surface_id: SurfaceId,
    pub surface_ready: bool,
    pub xdg_surface_created: bool,
    pub xdg_toplevel_role: bool,
    pub window_ready: bool,
}

pub(crate) fn wayland_display_session_id(client_tag: u32) -> SessionId {
    SessionId::from_raw(client_tag as u64)
}

pub(crate) fn wayland_note_wl_surface_created(
    session: &mut DisplaySession,
    surface_ref: WaylandSurfaceRef,
) -> Result<WaylandReadinessProjection, SessionError> {
    let surface_id = surface_ref.to_surface_id();
    match session.create_surface(surface_id) {
        Ok(_) => Ok(wayland_project_readiness(session, surface_id)),
        Err(SessionError::DuplicateSurface) => Ok(wayland_project_readiness(session, surface_id)),
        Err(err) => Err(err),
    }
}

pub(crate) fn wayland_note_xdg_toplevel_role(
    session: &mut DisplaySession,
    surface_ref: WaylandSurfaceRef,
) -> Result<WaylandReadinessProjection, SessionError> {
    let surface_id = surface_ref.to_surface_id();
    if !session.xdg_surface_created(surface_id) {
        return Err(SessionError::UnknownSurface);
    }
    session.assign_role(surface_id, WindowRole::Toplevel)?;
    Ok(wayland_project_readiness(session, surface_id))
}

pub(crate) fn wayland_note_xdg_surface_created(
    session: &mut DisplaySession,
    surface_ref: WaylandSurfaceRef,
) -> Result<WaylandReadinessProjection, SessionError> {
    let surface_id = surface_ref.to_surface_id();
    session.note_xdg_surface_created(surface_id)?;
    Ok(wayland_project_readiness(session, surface_id))
}

pub(crate) fn wayland_note_xdg_configure(
    session: &mut DisplaySession,
    surface_ref: WaylandSurfaceRef,
    serial: u32,
) -> Result<WaylandReadinessProjection, SessionError> {
    let surface_id = surface_ref.to_surface_id();
    session.note_configure(surface_id, serial)?;
    Ok(wayland_project_readiness(session, surface_id))
}

pub(crate) fn wayland_note_xdg_ack_configure(
    session: &mut DisplaySession,
    surface_ref: WaylandSurfaceRef,
    serial: u32,
) -> Result<WaylandReadinessProjection, SessionError> {
    let surface_id = surface_ref.to_surface_id();
    session.ack_configure(surface_id, serial)?;
    Ok(wayland_project_readiness(session, surface_id))
}

pub(crate) fn wayland_note_wl_surface_commit(
    session: &mut DisplaySession,
    surface_ref: WaylandSurfaceRef,
    sequence: u64,
    has_buffer: bool,
) -> Result<WaylandReadinessProjection, SessionError> {
    let surface_id = surface_ref.to_surface_id();
    session.commit_surface(surface_id, Commit::new(sequence, has_buffer))?;
    Ok(wayland_project_readiness(session, surface_id))
}

fn wayland_project_readiness(
    session: &DisplaySession,
    surface_id: SurfaceId,
) -> WaylandReadinessProjection {
    WaylandReadinessProjection {
        surface_id,
        surface_ready: session.surface_ready(surface_id),
        xdg_surface_created: session.xdg_surface_created(surface_id),
        xdg_toplevel_role: session
            .surface(surface_id)
            .and_then(|surface| surface.role)
            .map(|role| role == WindowRole::Toplevel)
            .unwrap_or(false),
        window_ready: session.window_ready(surface_id),
    }
}
