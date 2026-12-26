#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct NativeDisplayAppInstanceId(pub u64);

impl NativeDisplayAppInstanceId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct NativeDisplaySessionId(pub u64);

impl NativeDisplaySessionId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct NativeDisplaySurfaceId(pub u64);

impl NativeDisplaySurfaceId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct NativeDisplayConfigureSerialId(pub u32);

impl NativeDisplayConfigureSerialId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeDisplayWindowRole {
    #[default]
    Unknown = 0,
    Toplevel = 1,
    Popup = 2,
    Subsurface = 3,
    ShellSurface = 4,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeDisplayAuthority {
    #[default]
    Unknown = 0,
    AppSelfReported = 1,
    DisplayObserved = 2,
    OrchestratorObserved = 3,
    Diagnostics = 4,
    Runtime = 5,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeDisplayClientRequestKind {
    #[default]
    Unknown = 0,
    RequestSurface = 1,
    AckConfigure = 2,
    Commit = 3,
    FirstFramePresented = 4,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeDisplayAuthorityEventKind {
    #[default]
    Unknown = 0,
    SurfaceReady = 1,
    RoleAssigned = 2,
    Configure = 3,
    AckConfigure = 4,
    CommitAfterAck = 5,
    WindowReady = 6,
    FirstFrameReady = 7,
}

pub const NATIVE_DISPLAY_HAS_APP_INSTANCE_ID: u32 = 1 << 0;
pub const NATIVE_DISPLAY_HAS_SESSION_ID: u32 = 1 << 1;
pub const NATIVE_DISPLAY_HAS_SURFACE_ID: u32 = 1 << 2;
pub const NATIVE_DISPLAY_HAS_ROLE: u32 = 1 << 3;
pub const NATIVE_DISPLAY_HAS_CONFIGURE_SERIAL: u32 = 1 << 4;
pub const NATIVE_DISPLAY_HAS_COMMIT_SEQUENCE: u32 = 1 << 5;
pub const NATIVE_DISPLAY_HAS_FRAME_SEQUENCE: u32 = 1 << 6;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeDisplayClientRequest {
    pub kind: NativeDisplayClientRequestKind,
    pub app_instance_id: NativeDisplayAppInstanceId,
    pub session_id: NativeDisplaySessionId,
    pub surface_id: NativeDisplaySurfaceId,
    pub role: NativeDisplayWindowRole,
    pub configure_serial: NativeDisplayConfigureSerialId,
    pub commit_sequence: u64,
    pub frame_sequence: u64,
    pub flags: u32,
}

impl NativeDisplayClientRequest {
    pub const fn new(kind: NativeDisplayClientRequestKind) -> Self {
        Self {
            kind,
            app_instance_id: NativeDisplayAppInstanceId(0),
            session_id: NativeDisplaySessionId(0),
            surface_id: NativeDisplaySurfaceId(0),
            role: NativeDisplayWindowRole::Unknown,
            configure_serial: NativeDisplayConfigureSerialId(0),
            commit_sequence: 0,
            frame_sequence: 0,
            flags: 0,
        }
    }

    pub const fn with_app_instance_id(mut self, id: NativeDisplayAppInstanceId) -> Self {
        self.app_instance_id = id;
        self.flags |= NATIVE_DISPLAY_HAS_APP_INSTANCE_ID;
        self
    }

    pub const fn with_session_id(mut self, id: NativeDisplaySessionId) -> Self {
        self.session_id = id;
        self.flags |= NATIVE_DISPLAY_HAS_SESSION_ID;
        self
    }

    pub const fn with_surface_id(mut self, id: NativeDisplaySurfaceId) -> Self {
        self.surface_id = id;
        self.flags |= NATIVE_DISPLAY_HAS_SURFACE_ID;
        self
    }

    pub const fn with_role(mut self, role: NativeDisplayWindowRole) -> Self {
        self.role = role;
        self.flags |= NATIVE_DISPLAY_HAS_ROLE;
        self
    }

    pub const fn with_configure_serial(mut self, serial: NativeDisplayConfigureSerialId) -> Self {
        self.configure_serial = serial;
        self.flags |= NATIVE_DISPLAY_HAS_CONFIGURE_SERIAL;
        self
    }

    pub const fn with_commit_sequence(mut self, sequence: u64) -> Self {
        self.commit_sequence = sequence;
        self.flags |= NATIVE_DISPLAY_HAS_COMMIT_SEQUENCE;
        self
    }

    pub const fn with_frame_sequence(mut self, sequence: u64) -> Self {
        self.frame_sequence = sequence;
        self.flags |= NATIVE_DISPLAY_HAS_FRAME_SEQUENCE;
        self
    }

    pub const fn is_authority_evidence(self) -> bool {
        false
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NativeDisplayAuthorityEvent {
    pub kind: NativeDisplayAuthorityEventKind,
    pub authority: NativeDisplayAuthority,
    pub app_instance_id: NativeDisplayAppInstanceId,
    pub session_id: NativeDisplaySessionId,
    pub surface_id: NativeDisplaySurfaceId,
    pub role: NativeDisplayWindowRole,
    pub configure_serial: NativeDisplayConfigureSerialId,
    pub commit_sequence: u64,
    pub frame_sequence: u64,
    pub flags: u32,
}

impl NativeDisplayAuthorityEvent {
    pub const fn new(
        kind: NativeDisplayAuthorityEventKind,
        authority: NativeDisplayAuthority,
    ) -> Self {
        Self {
            kind,
            authority,
            app_instance_id: NativeDisplayAppInstanceId(0),
            session_id: NativeDisplaySessionId(0),
            surface_id: NativeDisplaySurfaceId(0),
            role: NativeDisplayWindowRole::Unknown,
            configure_serial: NativeDisplayConfigureSerialId(0),
            commit_sequence: 0,
            frame_sequence: 0,
            flags: 0,
        }
    }

    pub const fn with_app_instance_id(mut self, id: NativeDisplayAppInstanceId) -> Self {
        self.app_instance_id = id;
        self.flags |= NATIVE_DISPLAY_HAS_APP_INSTANCE_ID;
        self
    }

    pub const fn with_session_id(mut self, id: NativeDisplaySessionId) -> Self {
        self.session_id = id;
        self.flags |= NATIVE_DISPLAY_HAS_SESSION_ID;
        self
    }

    pub const fn with_surface_id(mut self, id: NativeDisplaySurfaceId) -> Self {
        self.surface_id = id;
        self.flags |= NATIVE_DISPLAY_HAS_SURFACE_ID;
        self
    }

    pub const fn with_role(mut self, role: NativeDisplayWindowRole) -> Self {
        self.role = role;
        self.flags |= NATIVE_DISPLAY_HAS_ROLE;
        self
    }

    pub const fn with_configure_serial(mut self, serial: NativeDisplayConfigureSerialId) -> Self {
        self.configure_serial = serial;
        self.flags |= NATIVE_DISPLAY_HAS_CONFIGURE_SERIAL;
        self
    }

    pub const fn with_commit_sequence(mut self, sequence: u64) -> Self {
        self.commit_sequence = sequence;
        self.flags |= NATIVE_DISPLAY_HAS_COMMIT_SEQUENCE;
        self
    }

    pub const fn with_frame_sequence(mut self, sequence: u64) -> Self {
        self.frame_sequence = sequence;
        self.flags |= NATIVE_DISPLAY_HAS_FRAME_SEQUENCE;
        self
    }

    pub const fn has_surface_id(self) -> bool {
        self.flags & NATIVE_DISPLAY_HAS_SURFACE_ID != 0
    }

    pub const fn has_role(self) -> bool {
        self.flags & NATIVE_DISPLAY_HAS_ROLE != 0
    }

    pub const fn has_configure_serial(self) -> bool {
        self.flags & NATIVE_DISPLAY_HAS_CONFIGURE_SERIAL != 0
    }

    pub const fn has_frame_sequence(self) -> bool {
        self.flags & NATIVE_DISPLAY_HAS_FRAME_SEQUENCE != 0
    }

    pub const fn is_display_observed(self) -> bool {
        matches!(self.authority, NativeDisplayAuthority::DisplayObserved)
    }

    pub const fn is_display_owned_readiness_evidence(self) -> bool {
        self.is_display_observed() && !matches!(self.kind, NativeDisplayAuthorityEventKind::Unknown)
    }

    pub const fn is_window_ready_authority_evidence(self) -> bool {
        self.is_display_observed()
            && matches!(self.kind, NativeDisplayAuthorityEventKind::WindowReady)
    }
}
