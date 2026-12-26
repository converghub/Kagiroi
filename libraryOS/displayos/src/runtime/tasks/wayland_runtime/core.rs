extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use core::cmp::{max, min};
use kagiroi_compat_rt::unix_socket;

use crate::ui::window::Rect;

#[path = "pid_match.rs"]
mod pid_match;
use self::pid_match::{
    ActivationPidMatch, activation_pid_match_with, normalize_runtime_tgid_with,
    related_pid_match_with,
};

const WAYLAND_SOCKET_PATH_DEFAULT: &str = "/run/user/0/wayland-0";
const DBUS_SOCKET_PATH_DEFAULT: &str = "/run/user/0/bus";
pub(crate) const WAYLAND_RUNTIME_STATE_PATH: &str = "ops/wayland.runtime.kv";
const WAYLAND_EXPECTED_APP_ID_HINT_PATH: &str = "orch/wayland.expected_app_id";

const WAYLAND_GLOBAL_COMPOSITOR: u32 = 1;
const WAYLAND_GLOBAL_SHM: u32 = 2;
const WAYLAND_GLOBAL_XDG_WM_BASE: u32 = 3;
const WAYLAND_GLOBAL_SEAT: u32 = 4;
const WAYLAND_GLOBAL_OUTPUT: u32 = 5;
const WAYLAND_GLOBAL_SUBCOMPOSITOR: u32 = 6;
const WAYLAND_GLOBAL_DATA_DEVICE_MANAGER: u32 = 7;
const WAYLAND_GLOBAL_ZXDG_SHELL_V6: u32 = 8;
// Advertised only while the display has a scale other than one.
const WAYLAND_GLOBAL_VIEWPORTER: u32 = 9;
const WAYLAND_GLOBAL_FRACTIONAL_SCALE_MANAGER: u32 = 10;
const WAYLAND_GLOBAL_XDG_OUTPUT_MANAGER: u32 = 11;
const WAYLAND_GLOBAL_TEXT_INPUT_MANAGER: u32 = 12;
const WL_SEAT_CAP_POINTER: u32 = 0x1;
/// From the fifth version on a notch of the wheel is told as one, and the
/// events of the pointer are grouped. The captured workload's bytes are those
/// of the first.
const WL_SEAT_VERSION: u32 = if cfg!(feature = "mac-graphics-workload") {
    1
} else {
    5
};
const PRESENTABLE_SURFACE_RUNTIME_EVENT_RING_CAP: usize = 256;
const PRESENTABLE_SURFACE_RETIRED_REPLAY_CLIENT_CAP: usize = 8;

const WAYLAND_IFACE_COMPOSITOR: &str = "wl_compositor";
const WAYLAND_IFACE_SHM: &str = "wl_shm";
const WAYLAND_IFACE_XDG_WM_BASE: &str = "xdg_wm_base";
const WAYLAND_IFACE_ZXDG_SHELL_V6: &str = "zxdg_shell_v6";
const WAYLAND_IFACE_SEAT: &str = "wl_seat";
const WAYLAND_IFACE_OUTPUT: &str = "wl_output";
const WAYLAND_IFACE_SUBCOMPOSITOR: &str = "wl_subcompositor";
const WAYLAND_IFACE_SUBSURFACE: &str = "wl_subsurface";
const WAYLAND_IFACE_DATA_DEVICE_MANAGER: &str = "wl_data_device_manager";
const WAYLAND_IFACE_DATA_SOURCE: &str = "wl_data_source";
const WAYLAND_IFACE_DATA_DEVICE: &str = "wl_data_device";
const WAYLAND_IFACE_POINTER: &str = "wl_pointer";
const WAYLAND_IFACE_KEYBOARD: &str = "wl_keyboard";
const WAYLAND_IFACE_REGION: &str = "wl_region";
const WAYLAND_IFACE_SURFACE: &str = "wl_surface";
const WAYLAND_IFACE_SHM_POOL: &str = "wl_shm_pool";
const WAYLAND_IFACE_BUFFER: &str = "wl_buffer";
const WAYLAND_IFACE_CALLBACK: &str = "wl_callback";
const WAYLAND_IFACE_XDG_SURFACE: &str = "xdg_surface";
const WAYLAND_IFACE_XDG_TOPLEVEL: &str = "xdg_toplevel";
const WAYLAND_IFACE_XDG_POSITIONER: &str = "xdg_positioner";
const WAYLAND_IFACE_XDG_POPUP: &str = "xdg_popup";
const WAYLAND_IFACE_VIEWPORTER: &str = "wp_viewporter";
const WAYLAND_IFACE_FRACTIONAL_SCALE_MANAGER: &str = "wp_fractional_scale_manager_v1";
const WAYLAND_IFACE_XDG_OUTPUT_MANAGER: &str = "zxdg_output_manager_v1";
const WAYLAND_IFACE_TEXT_INPUT_MANAGER: &str = "zwp_text_input_manager_v3";

const WL_DISPLAY_SYNC: u16 = 0;
const WL_DISPLAY_GET_REGISTRY: u16 = 1;
const WL_DISPLAY_EVT_DELETE_ID: u16 = 1;

const WL_REGISTRY_BIND: u16 = 0;
const WL_REGISTRY_EVT_GLOBAL: u16 = 0;

const WL_COMPOSITOR_CREATE_SURFACE: u16 = 0;
const WL_COMPOSITOR_CREATE_REGION: u16 = 1;

const WL_SHM_CREATE_POOL: u16 = 0;
const WL_SHM_EVT_FORMAT: u16 = 0;
const WL_SHM_FORMAT_ARGB8888: u32 = 0;
const WL_SHM_FORMAT_XRGB8888: u32 = 1;

const WL_SHM_POOL_CREATE_BUFFER: u16 = 0;
const WL_SHM_POOL_DESTROY: u16 = 1;
const WL_SHM_POOL_RESIZE: u16 = 2;

const WL_BUFFER_DESTROY: u16 = 0;
const WL_BUFFER_EVT_RELEASE: u16 = 0;

const WL_SURFACE_DESTROY: u16 = 0;
const WL_SURFACE_ATTACH: u16 = 1;
const WL_SURFACE_DAMAGE: u16 = 2;
const WL_SURFACE_FRAME: u16 = 3;
const WL_SURFACE_SET_INPUT_REGION: u16 = 5;
const WL_SURFACE_COMMIT: u16 = 6;
const WL_SURFACE_DAMAGE_BUFFER: u16 = 9;

const WL_CALLBACK_EVT_DONE: u16 = 0;

const WL_SEAT_GET_POINTER: u16 = 0;
const WL_SEAT_GET_KEYBOARD: u16 = 1;
const WL_SEAT_GET_TOUCH: u16 = 2;
const WL_SEAT_EVT_CAPABILITIES: u16 = 0;
const WL_SEAT_EVT_NAME: u16 = 1;

const WL_OUTPUT_EVT_GEOMETRY: u16 = 0;
const WL_OUTPUT_EVT_MODE: u16 = 1;
const WL_OUTPUT_EVT_DONE: u16 = 2;
const WL_OUTPUT_EVT_SCALE: u16 = 3;
const WL_OUTPUT_MODE_CURRENT: u32 = 0x1;
const WL_OUTPUT_MODE_PREFERRED: u32 = 0x2;

const WL_SUBCOMPOSITOR_DESTROY: u16 = 0;
const WL_SUBCOMPOSITOR_GET_SUBSURFACE: u16 = 1;
const WL_SUBSURFACE_DESTROY: u16 = 0;

const WL_DATA_DEVICE_MANAGER_CREATE_DATA_SOURCE: u16 = 0;
const WL_DATA_DEVICE_MANAGER_GET_DATA_DEVICE: u16 = 1;
const WL_DATA_SOURCE_DESTROY: u16 = 0;
const WL_DATA_DEVICE_RELEASE: u16 = 2;

const XDG_WM_BASE_DESTROY: u16 = 0;
const XDG_WM_BASE_CREATE_POSITIONER: u16 = 1;
const XDG_WM_BASE_GET_XDG_SURFACE: u16 = 2;
const XDG_WM_BASE_PONG: u16 = 3;
const XDG_WM_BASE_EVT_PING: u16 = 0;

const XDG_SURFACE_DESTROY: u16 = 0;
const XDG_SURFACE_GET_TOPLEVEL: u16 = 1;
const XDG_SURFACE_GET_POPUP: u16 = 2;
const XDG_SURFACE_SET_WINDOW_GEOMETRY: u16 = 3;
const XDG_SURFACE_ACK_CONFIGURE: u16 = 4;
const XDG_SURFACE_EVT_CONFIGURE: u16 = 0;

const XDG_TOPLEVEL_DESTROY: u16 = 0;
const XDG_TOPLEVEL_SET_TITLE: u16 = 2;
const XDG_TOPLEVEL_SET_APP_ID: u16 = 3;
const XDG_TOPLEVEL_EVT_CONFIGURE: u16 = 0;
const XDG_TOPLEVEL_EVT_CLOSE: u16 = 1;

const WAYLAND_TITLE: &str = "GTK4 APP";
const WAYLAND_WINDOW_BASE: u16 = 360;
const WAYLAND_WINDOW_W: i32 = 420;
const WAYLAND_WINDOW_H: i32 = 280;
const WAYLAND_WINDOW_CASCADE_PX: i32 = 32;
const WAYLAND_WINDOW_ORIGIN_X: i32 = 40;
const WAYLAND_WINDOW_ORIGIN_Y: i32 = 64;

macro_rules! wayland_log {
    ($($arg:tt)*) => {{
        let line = alloc::format!($($arg)*);
        // Keep the diagnostic record. Structured KLog2 publication is
        // independent of this text sink.
        crate::log_mesh::push_record(line.as_bytes());
    }};
}

const WAYLAND_OUTPUT_W: i32 = 1280;
const WAYLAND_OUTPUT_H: i32 = 720;
const WAYLAND_OUTPUT_REFRESH_MHZ: i32 = 60_000;

const WAYLAND_IO_CHUNK: usize = 8192;
const WAYLAND_RX_MAX: usize = 256 * 1024;
const WAYLAND_PENDING_FD_MAX: usize = 128;
const WAYLAND_STATE_EMIT_MS: u64 = 2000;
const WAYLAND_PROC_REFRESH_MS: u64 = 250;
const WAYLAND_EXPECTED_APP_ID_HINT_POLL_MS: u64 = 200;
const WAYLAND_RUNTIME_BOOTSTRAP_NO_DBUS_MIN_MS: u64 = 8;
const WAYLAND_RUNTIME_BOOTSTRAP_NO_HELLO_MIN_MS: u64 = 12;
const WAYLAND_RUNTIME_BOOTSTRAP_POST_DBUS_MIN_MS: u64 = 50;
const WAYLAND_RUNTIME_BOOTSTRAP_QUANTUM: u32 = 256;
const WAYLAND_RUNTIME_BOOTSTRAP_THREAD_ESCAPE_THROTTLE_STREAK: u32 = 8;
// Raw Linux cold-start before any DBus/Wayland attach needs longer contiguous
// bursts than post-attach bootstrap; tiny quanta just burn cycles on context switches.
// Keep the pre-DBus bootstrap quantum close to the first-DBus-handshake quantum.
// A much larger slice can hold the service loop across the initial connect/clone
// transition on single-core aarch64, which delays DBus accept until the runtime
// has already fallen into its eventfd wait loop.
const WAYLAND_RUNTIME_BOOTSTRAP_NO_DBUS_QUANTUM: u32 = 384;
const WAYLAND_RUNTIME_BOOTSTRAP_NO_HELLO_QUANTUM: u32 = 384;
const WAYLAND_RUNTIME_BOOTSTRAP_DBUS_STALLED_MIN_MS: u64 = 8;
const WAYLAND_RUNTIME_BOOTSTRAP_DBUS_STALLED_QUANTUM: u32 = 4096;
const WAYLAND_RUNTIME_BOOTSTRAP_LOG_INTERVAL: u32 = 64;
const WAYLAND_RUNTIME_BOOTSTRAP_NO_PROGRESS_LIMIT: u32 = 3;
const WAYLAND_COMMIT_WITHOUT_TOPLEVEL_STALL_MS: u64 = 2_000;
const WAYLAND_COMMIT_WITHOUT_TOPLEVEL_LOG_INTERVAL_MS: u64 = 5_000;
const WAYLAND_PROVISIONAL_SURFACE_FOCUS_GRACE_MS: u64 = 10_000;
const WAYLAND_PARSE_LOG_INTERVAL_MS: u64 = 1000;
// Per-request and per-event serial lines of each client. A serial byte costs
// a trap to the device model, so they are written only in a build that asks
// for them with KAGIROI_WAYLAND_TRACE.
const WAYLAND_WIRE_TRACE: bool = option_env!("KAGIROI_WAYLAND_TRACE").is_some();
const WAYLAND_REQ_LOG_BUDGET: u16 = if WAYLAND_WIRE_TRACE { 96 } else { 0 };
const WAYLAND_EVT_LOG_BUDGET: u16 = if WAYLAND_WIRE_TRACE { 128 } else { 0 };
const WAYLAND_APP_ID_MAX: usize = 48;
const WAYLAND_EXPECTED_APP_ID_HINT_MAX_LEN: usize = 128;
const WAYLAND_SNAPSHOT_CLIENT_MAX: usize = 16;
const DBUS_IO_CHUNK: usize = 4096;
const DBUS_RX_MAX: usize = 128 * 1024;
const DBUS_RX_MAX_FDS: usize = 32;
const DBUS_HEADER_MIN: usize = 16;
const DBUS_PROTOCOL_VERSION: u8 = 1;
// DBus message flags (byte 2 in the fixed header)
const DBUS_FLAG_NO_REPLY_EXPECTED: u8 = 0x01;
const DBUS_MAX_MESSAGE_BYTES: usize = 256 * 1024;
const DBUS_MSG_LOG_BUDGET: u16 = 96;
// Deterministic local-bus GUID for this embedded DisplayOS session bus. This is
// protocol identity only; it is never B7 readiness or window/surface proof.
const DBUS_DETERMINISTIC_LOCAL_BUS_GUID_HEX: &str = "0123456789abcdef0123456789abcdef";
const DBUS_BUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_BUS_UNIQUE_NAME: &str = ":1.0";
const DBUS_SYNTHETIC_LAUNCHER_UNIQUE_ID: u32 = 9004;
const DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME: &str = ":1.9004";
const DBUS_BUS_OBJECT_PATH: &str = "/org/freedesktop/DBus";
const DBUS_IFACE_PEER: &str = "org.freedesktop.DBus.Peer";
const DBUS_IFACE_INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const DBUS_IFACE_PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DBUS_PORTAL_DESKTOP_NAME: &str = "org.freedesktop.portal.Desktop";
const DBUS_PORTAL_DESKTOP_UNIQUE_ID: u32 = 9000;
const DBUS_PORTAL_DESKTOP_UNIQUE_NAME: &str = ":1.9000";
const DBUS_PORTAL_DESKTOP_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const DBUS_PORTAL_INHIBIT_IFACE: &str = "org.freedesktop.portal.Inhibit";
const DBUS_PORTAL_INHIBIT_VERSION: u32 = 3;
const DBUS_GNOME_SESSION_MANAGER_NAME: &str = "org.gnome.SessionManager";
const DBUS_GNOME_SESSION_MANAGER_UNIQUE_ID: u32 = 9001;
const DBUS_GNOME_SESSION_MANAGER_UNIQUE_NAME: &str = ":1.9001";
const DBUS_GNOME_SESSION_MANAGER_OBJECT_PATH: &str = "/org/gnome/SessionManager";
const DBUS_GNOME_SESSION_MANAGER_IFACE: &str = "org.gnome.SessionManager";
const DBUS_GNOME_SESSION_CLIENT_IFACE: &str = "org.gnome.SessionManager.ClientPrivate";
const DBUS_XFCE_SESSION_MANAGER_NAME: &str = "org.xfce.SessionManager";
const DBUS_XFCE_SESSION_MANAGER_UNIQUE_ID: u32 = 9002;
const DBUS_XFCE_SESSION_MANAGER_UNIQUE_NAME: &str = ":1.9002";
const DBUS_XFCE_SESSION_MANAGER_OBJECT_PATH: &str = "/org/xfce/SessionManager";
const DBUS_XFCE_SESSION_MANAGER_IFACE: &str = "org.xfce.Session.Manager";
const DBUS_XFCE_SESSION_CLIENT_IFACE: &str = "org.xfce.Session.Client";
const DBUS_GNOME_SCREENSAVER_NAME: &str = "org.gnome.ScreenSaver";
const DBUS_GNOME_SCREENSAVER_UNIQUE_ID: u32 = 9003;
const DBUS_GNOME_SCREENSAVER_UNIQUE_NAME: &str = ":1.9003";
const DBUS_GNOME_SCREENSAVER_OBJECT_PATH: &str = "/org/gnome/ScreenSaver";
const DBUS_GNOME_SCREENSAVER_IFACE: &str = "org.gnome.ScreenSaver";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SyntheticDbusUniqueKind {
    Launcher,
    PortalDesktop,
    GnomeSessionManager,
    XfceSessionManager,
    GnomeScreenSaver,
}

#[derive(Clone, Copy)]
struct SyntheticDbusUniqueSpec {
    kind: SyntheticDbusUniqueKind,
    unique_id: u32,
    unique_name: &'static str,
    b7_readiness_proof: bool,
}

const DBUS_SYNTHETIC_UNIQUE_REGISTRY: [SyntheticDbusUniqueSpec; 5] = [
    SyntheticDbusUniqueSpec {
        kind: SyntheticDbusUniqueKind::PortalDesktop,
        unique_id: DBUS_PORTAL_DESKTOP_UNIQUE_ID,
        unique_name: DBUS_PORTAL_DESKTOP_UNIQUE_NAME,
        b7_readiness_proof: false,
    },
    SyntheticDbusUniqueSpec {
        kind: SyntheticDbusUniqueKind::GnomeSessionManager,
        unique_id: DBUS_GNOME_SESSION_MANAGER_UNIQUE_ID,
        unique_name: DBUS_GNOME_SESSION_MANAGER_UNIQUE_NAME,
        b7_readiness_proof: false,
    },
    SyntheticDbusUniqueSpec {
        kind: SyntheticDbusUniqueKind::XfceSessionManager,
        unique_id: DBUS_XFCE_SESSION_MANAGER_UNIQUE_ID,
        unique_name: DBUS_XFCE_SESSION_MANAGER_UNIQUE_NAME,
        b7_readiness_proof: false,
    },
    SyntheticDbusUniqueSpec {
        kind: SyntheticDbusUniqueKind::GnomeScreenSaver,
        unique_id: DBUS_GNOME_SCREENSAVER_UNIQUE_ID,
        unique_name: DBUS_GNOME_SCREENSAVER_UNIQUE_NAME,
        b7_readiness_proof: false,
    },
    SyntheticDbusUniqueSpec {
        kind: SyntheticDbusUniqueKind::Launcher,
        unique_id: DBUS_SYNTHETIC_LAUNCHER_UNIQUE_ID,
        unique_name: DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME,
        b7_readiness_proof: false,
    },
];

const DBUS_PORTAL_INTROSPECT_XML: &str = "<node>\
<interface name=\"org.freedesktop.DBus.Peer\">\
<method name=\"Ping\"/>\
<method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Introspectable\">\
<method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Properties\">\
<method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\
<method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\
</interface>\
<interface name=\"org.freedesktop.portal.Inhibit\">\
<property name=\"version\" type=\"u\" access=\"read\"/>\
<method name=\"Inhibit\"><arg type=\"o\" direction=\"out\"/></method>\
<method name=\"CreateMonitor\"><arg type=\"o\" direction=\"out\"/></method>\
<method name=\"QueryEndResponse\"/>\
</interface>\
</node>";
const DBUS_SESSION_MANAGER_INTROSPECT_XML: &str = "<node>\
<interface name=\"org.freedesktop.DBus.Peer\">\
<method name=\"Ping\"/>\
<method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Introspectable\">\
<method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Properties\">\
<method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\
<method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\
</interface>\
<interface name=\"org.gnome.SessionManager\">\
<method name=\"RegisterClient\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"o\" direction=\"out\"/></method>\
<method name=\"UnregisterClient\"><arg type=\"o\" direction=\"in\"/></method>\
<method name=\"GetId\"><arg type=\"s\" direction=\"out\"/></method>\
<method name=\"GetActive\"><arg type=\"b\" direction=\"out\"/></method>\
<method name=\"Inhibit\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"Uninhibit\"><arg type=\"u\" direction=\"in\"/></method>\
</interface>\
<interface name=\"org.xfce.Session.Manager\">\
<method name=\"RegisterClient\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"o\" direction=\"out\"/></method>\
<method name=\"UnregisterClient\"><arg type=\"o\" direction=\"in\"/></method>\
<method name=\"GetId\"><arg type=\"s\" direction=\"out\"/></method>\
<method name=\"GetActive\"><arg type=\"b\" direction=\"out\"/></method>\
<method name=\"Inhibit\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"Uninhibit\"><arg type=\"u\" direction=\"in\"/></method>\
</interface>\
</node>";
const DBUS_GNOME_SESSION_CLIENT_INTROSPECT_XML: &str = "<node>\
<interface name=\"org.freedesktop.DBus.Peer\">\
<method name=\"Ping\"/>\
<method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Introspectable\">\
<method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Properties\">\
<method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\
<method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\
</interface>\
<interface name=\"org.gnome.SessionManager.ClientPrivate\">\
<method name=\"EndSessionResponse\"><arg type=\"b\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/></method>\
<method name=\"QueryEndSession\"/>\
<method name=\"CancelEndSession\"/>\
<method name=\"EndSession\"/>\
<method name=\"Stop\"/>\
</interface>\
</node>";
const DBUS_XFCE_SESSION_CLIENT_INTROSPECT_XML: &str = "<node>\
<interface name=\"org.freedesktop.DBus.Peer\">\
<method name=\"Ping\"/>\
<method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Introspectable\">\
<method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Properties\">\
<method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\
<method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\
</interface>\
<interface name=\"org.xfce.Session.Client\">\
<method name=\"EndSessionResponse\"><arg type=\"b\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/></method>\
<method name=\"QueryEndSession\"/>\
<method name=\"CancelEndSession\"/>\
<method name=\"EndSession\"/>\
<method name=\"Stop\"/>\
</interface>\
</node>";
const DBUS_SCREENSAVER_INTROSPECT_XML: &str = "<node>\
<interface name=\"org.freedesktop.DBus.Peer\">\
<method name=\"Ping\"/>\
<method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Introspectable\">\
<method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Properties\">\
<method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\
<method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\
</interface>\
<interface name=\"org.gnome.ScreenSaver\">\
<method name=\"GetActive\"><arg type=\"b\" direction=\"out\"/></method>\
</interface>\
</node>";
const DBUS_AUTH_OK_PREFIX: &[u8] = b"OK ";
const DBUS_AUTH_LINE_SUFFIX: &[u8] = b"\r\n";
const DBUS_AUTH_OK_LINE_LEN: usize = 3 + 32 + 2;
const DBUS_AUTH_REJECTED_LINE: &[u8] = b"REJECTED EXTERNAL\r\n";
const DBUS_AUTH_DATA_LINE: &[u8] = b"DATA\r\n";
const DBUS_AUTH_ERROR_LINE: &[u8] = b"ERROR\r\n";
const DBUS_AUTH_AGREE_UNIX_FD_LINE: &[u8] = b"AGREE_UNIX_FD\r\n";
const DBUS_AUTH_OK_LINE_BYTES: [u8; DBUS_AUTH_OK_LINE_LEN] = dbus_auth_ok_line_bytes();
const DBUS_AUTH_OK_LINE: &[u8] = &DBUS_AUTH_OK_LINE_BYTES;

const fn dbus_auth_ok_line_bytes() -> [u8; DBUS_AUTH_OK_LINE_LEN] {
    let prefix = DBUS_AUTH_OK_PREFIX;
    let guid = DBUS_DETERMINISTIC_LOCAL_BUS_GUID_HEX.as_bytes();
    let suffix = DBUS_AUTH_LINE_SUFFIX;
    let mut out = [0u8; DBUS_AUTH_OK_LINE_LEN];
    let mut out_idx = 0usize;
    let mut idx = 0usize;
    while idx < prefix.len() {
        out[out_idx] = prefix[idx];
        out_idx += 1;
        idx += 1;
    }
    idx = 0;
    while idx < guid.len() {
        out[out_idx] = guid[idx];
        out_idx += 1;
        idx += 1;
    }
    idx = 0;
    while idx < suffix.len() {
        out[out_idx] = suffix[idx];
        out_idx += 1;
        idx += 1;
    }
    out
}
const DBUS_INTROSPECT_XML: &str = "<node>\
<interface name=\"org.freedesktop.DBus\">\
<method name=\"Hello\"><arg type=\"s\" direction=\"out\"/></method>\
<method name=\"RequestName\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"ReleaseName\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"StartServiceByName\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"UpdateActivationEnvironment\"><arg type=\"a{ss}\" direction=\"in\"/></method>\
<method name=\"NameHasOwner\"><arg type=\"s\" direction=\"in\"/><arg type=\"b\" direction=\"out\"/></method>\
<method name=\"ListNames\"><arg type=\"as\" direction=\"out\"/></method>\
<method name=\"ListActivatableNames\"><arg type=\"as\" direction=\"out\"/></method>\
<method name=\"ListQueuedOwners\"><arg type=\"s\" direction=\"in\"/><arg type=\"as\" direction=\"out\"/></method>\
<method name=\"GetNameOwner\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"out\"/></method>\
<method name=\"GetId\"><arg type=\"s\" direction=\"out\"/></method>\
<method name=\"GetConnectionUnixUser\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"GetConnectionUnixProcessID\"><arg type=\"s\" direction=\"in\"/><arg type=\"u\" direction=\"out\"/></method>\
<method name=\"GetConnectionCredentials\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"GetAdtAuditSessionData\"><arg type=\"s\" direction=\"in\"/><arg type=\"ay\" direction=\"out\"/></method>\
<method name=\"GetConnectionSELinuxSecurityContext\"><arg type=\"s\" direction=\"in\"/><arg type=\"ay\" direction=\"out\"/></method>\
<method name=\"GetConnectionAppArmorSecurityContext\"><arg type=\"s\" direction=\"in\"/><arg type=\"ay\" direction=\"out\"/></method>\
<method name=\"AddMatch\"><arg type=\"s\" direction=\"in\"/></method>\
<method name=\"RemoveMatch\"><arg type=\"s\" direction=\"in\"/></method>\
<method name=\"ReloadConfig\"/>\
</interface>\
<interface name=\"org.freedesktop.DBus.Peer\">\
<method name=\"Ping\"/>\
<method name=\"GetMachineId\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Introspectable\">\
<method name=\"Introspect\"><arg type=\"s\" direction=\"out\"/></method>\
</interface>\
<interface name=\"org.freedesktop.DBus.Properties\">\
<method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method>\
<method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{sv}\" direction=\"out\"/></method>\
<method name=\"Set\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"in\"/></method>\
</interface>\
</node>";

const DBUS_MSG_METHOD_CALL: u8 = 1;
const DBUS_MSG_METHOD_RETURN: u8 = 2;
const DBUS_MSG_ERROR: u8 = 3;
const DBUS_MSG_SIGNAL: u8 = 4;
const DBUS_FIELD_PATH: u8 = 1;
const DBUS_FIELD_INTERFACE: u8 = 2;
const DBUS_FIELD_MEMBER: u8 = 3;
const DBUS_FIELD_ERROR_NAME: u8 = 4;
const DBUS_FIELD_REPLY_SERIAL: u8 = 5;
const DBUS_FIELD_DESTINATION: u8 = 6;
const DBUS_FIELD_SENDER: u8 = 7;
const DBUS_FIELD_SIGNATURE: u8 = 8;
const DBUS_FIELD_UNIX_FDS: u8 = 9;
const DBUS_REQUEST_NAME_ALLOW_REPLACEMENT: u32 = 0x1;
const DBUS_REQUEST_NAME_REPLACE_EXISTING: u32 = 0x2;
const DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER: u32 = 1;
const DBUS_REQUEST_NAME_REPLY_EXISTS: u32 = 3;
const DBUS_REQUEST_NAME_REPLY_ALREADY_OWNER: u32 = 4;
const DBUS_RELEASE_NAME_REPLY_RELEASED: u32 = 1;
const DBUS_RELEASE_NAME_REPLY_NON_EXISTENT: u32 = 2;
const DBUS_RELEASE_NAME_REPLY_NOT_OWNER: u32 = 3;
const DBUS_START_REPLY_ALREADY_RUNNING: u32 = 2;

// GApplication / Desktop Entry activation (best-effort).
// Different stacks may implement either of these interfaces; we attempt both.
const DBUS_APP_ACTIVATE_PATH_FDO: &str = "/org/freedesktop/Application";
const DBUS_APP_ACTIVATE_IFACE_FDO: &str = "org.freedesktop.Application";
const DBUS_APP_ACTIVATE_PATH_GTK: &str = "/org/gtk/Application";
const DBUS_APP_ACTIVATE_IFACE_GTK: &str = "org.gtk.Application";
const DBUS_APP_ACTIVATE_PATH_FDO_ANON: &str = "/org/freedesktop/Application/anonymous";
const DBUS_APP_ACTIVATE_PATH_GTK_ANON: &str = "/org/gtk/Application/anonymous";
const DBUS_APP_ACTIVATE_MEMBER: &str = "Activate";
const DBUS_APP_ACTIVATE_SIG: &str = "a{sv}";
const DBUS_APP_ACTIVATE_ACTION_MEMBER: &str = "ActivateAction";
const DBUS_APP_COMMAND_LINE_MEMBER: &str = "CommandLine";
const DBUS_APP_COMMAND_LINE_SIG: &str = "oaaya{sv}";
const DBUS_APP_COMMAND_LINE_OBJECT_PATH: &str = "/org/gtk/Application/CommandLine";
const DBUS_APP_COMMAND_LINE_PRIVATE_IFACE: &str = "org.gtk.private.CommandLine";
const DBUS_BAD_METHOD_MEMBER: &str = "__NoSuchMethod__";
const DBUS_GTK_ACTIONS_IFACE: &str = "org.gtk.Actions";
const DBUS_GTK_ACTIONS_LIST_MEMBER: &str = "List";
const DBUS_GTK_ACTIONS_ACTIVATE_MEMBER: &str = "Activate";
const DBUS_ACTION_ACTIVATE_SIG: &str = "sava{sv}";
const DBUS_PEER_PING_MEMBER: &str = "Ping";
const DBUS_APP_ACTIVATE_SENDER_BUS: Option<&str> = None;
const DBUS_APP_ACTIVATE_SENDER_APP_CALLER: Option<&str> = Some(DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME);
const DBUS_APP_ACTIVATE_SENDER_LAUNCHER: Option<&str> = Some(DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME);
const DBUS_ACTIVATION_MAX_PROBE_PATHS: usize = 64;
const DBUS_ACTIVATION_MAX_NEW_NODES: usize = 24;
const DBUS_ACTIVATION_PROBE_PER_TICK: usize = 8;
const DBUS_ACTIVATION_FALLBACK_ACTIVATE_AFTER_TRIES: u8 = 4;
const DBUS_ACTIVATION_KEEPALIVE_MAX_MS: u64 = 120_000;
const DBUS_ACTIVATION_PING_INTERVAL_MS: u64 = 2_000;
const DBUS_ACTIVATION_FOUND_PROBE_INTERVAL_MS: u64 = 2_000;
const DBUS_ACTIVATION_NO_DBUS_ORPHAN_RETRY_MS: u64 = 2_000;
const DBUS_ACTIVATION_STEP_MIN_INTERVAL_MS: u64 = 500;
const DBUS_ACTIVATION_INFLIGHT_COOLDOWN_MS: u64 = 8_000;
const DBUS_ACTIVATION_ACTIONS_LIST_INTERVAL_MS: u64 = 8_000;
const DBUS_ACTIVATION_ACTION_STEP_INTERVAL_MS: u64 = 4_000;
const DBUS_ACTIVATION_ACTION_STEP_INTERVAL_WINDOW_STALL_MS: u64 = 1_000;
const DBUS_ACTIVATION_ACTION_BURST_WINDOW_STALL: usize = 3;
const DBUS_ACTIVATION_ACTION_START_AFTER_ACTIVATE_MS: u64 = 1_000;
// Before any Wayland shell progress, Actions.List reply latency can still
// justify a heuristic fallback action. After a bare wl_surface appears without
// xdg bind, stale drops are no longer proof; keep recovery reply-backed.
const DBUS_ACTIVATION_ACTION_FALLBACK_AFTER_ACTIONS_LIST_MS: u64 = 250;
const DBUS_ACTIVATION_ACTIONS_LIST_REKICK_MS: u64 = 128;
const DBUS_ACTIVATION_REQUIRE_FOUND_ENDPOINT_RELAX_AFTER_MS: u64 = 8_000;
const DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS: u64 = 4_000;
// Cold GTK startup can resolve DBus endpoint discovery well before it reaches
// the first wayland-0 connect. Keep the first reply-tracked Activate and
// Actions.List alive long enough for that same-run attach to happen.
const DBUS_ACTIVATION_NO_CLIENT_PRE_WINDOW_STALE_MS: u64 =
    DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS * 2;
// Once a Wayland client attached, GTK can spend a few seconds on the initial
// registry/sync handshake before it binds wl_compositor and creates the first
// wl_surface. Re-firing new-window during that window regressed live runs by
// preventing the follow-up bind burst from ever showing up.
const DBUS_ACTIVATION_PRE_SURFACE_HANDSHAKE_GRACE_MS: u64 = 4_500;
// After the first registry/sync round-trip arrives, keep ActionTrigger quiet
// until the client stays idle for a short interval. Live import-oci traces
// showed the follow-up wl_registry.bind -> wl_compositor.create_surface burst
// landing roughly 3s after the initial display.get_registry/display.sync, so a
// 2s quiet window re-entered new-window too early and starved the bind burst.
const DBUS_ACTIVATION_PRE_SURFACE_ACTIVITY_QUIET_MS: u64 = 3_500;
// Some GTK imports finish the registry/sync round-trip and then spend several
// more seconds in XKB/file cold-start before the first wl_registry.bind lands.
// Treat that post-registry pre-bind phase as part of the same startup handshake
// so ActionTrigger does not cut back in before xdg_wm_base/wl_compositor bind.
const DBUS_ACTIVATION_POST_REGISTRY_PRE_BIND_GRACE_MS: u64 = 9_000;
// GTK apps can bootstrap org.gnome.SessionManager immediately after the first
// bare wl_surface. Hold the deterministic post-surface ActionTrigger lane
// briefly so AddMatch -> GetNameOwner can complete before we cut in with
// ActivateAction and perturb that same-run handoff ordering.
const DBUS_ACTIVATION_POST_SURFACE_SESSION_BOOTSTRAP_GRACE_MS: u64 = 1_500;
// In live import-oci runs the first ActionTrigger(new-window) can take almost
// ten seconds before GTK starts the AddMatch -> GetNameOwner bootstrap. Treat
// the post-surface handoff itself as a long quiet lane: once the first
// ActionTrigger lands on a bare wl_surface, stop injecting Ping/ActionTrigger
// pressure until either xdg shell progress appears or the handoff window times
// out. Re-entering earlier kept the socket busy but never reached toplevel.
const DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS: u64 = 10_000;
// After GetNameOwner resolves, keep the post-surface lane quiet a little
// longer so the app can actually drain the method-return before the next
// reply-tracked ActivateAction(new-window) is injected onto the same socket.
const DBUS_ACTIVATION_SESSION_MANAGER_GET_NAME_OWNER_SETTLE_MS: u64 =
    DBUS_ACTIVATION_HELLO_SETTLE_MS;
const DBUS_ACTIVATION_ACTION_MAX_CANDIDATES: usize = 7;
const DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT: usize = 1;
// found endpoint を待たず仕様ベース経路で Activate を送る（introspection 非依存）。
const DBUS_ACTIVATION_REQUIRE_FOUND_ENDPOINT: bool =
    option_env!("KAGIROI_DBUS_ACTIVATE_REQUIRE_FOUND").is_some();
// Introspection 依存の事前 Actions.List は既定で無効化する（必要時のみ opt-in）。
const DBUS_ACTIVATION_PRE_ACTIVATE_ACTIONS_LIST: bool =
    option_env!("KAGIROI_DBUS_ACTIVATE_ACTIONS_LIST").is_some();
const DBUS_ACTIVATION_ENABLE_NEGATIVE_PROBES: bool = false;
const DBUS_INTROSPECT_XML_LOG_HEAD_MAX: usize = 320;
const DBUS_INTROSPECT_XML_LOG_METHOD_MAX: usize = 240;
const DBUS_SERVER_CALL_STUCK_BREAK_MS_INTROSPECT: u64 = 30_000;
const DBUS_SERVER_CALL_STUCK_BREAK_MS_PING: u64 = 30_000;
const DBUS_SERVER_CALL_STUCK_BREAK_MS_ACTIVATE: u64 = 30_000;
const DBUS_SERVER_CALL_STUCK_BREAK_MS_ACTION: u64 = 30_000;
const DBUS_SERVER_CALL_STUCK_BREAK_MS_MAX: u64 = 120_000;
const DBUS_STUCK_DIAG_AFTER_MS: u64 = 5_000;
const DBUS_STUCK_DIAG_INTERVAL_MS: u64 = 30_000;
const DBUS_STUCK_DIAG_MAX_TIDS: usize = 16;
// Fail stale auth-ready/no-hello sessions quickly so activation can retry
// within short verification windows (B5/B7 20s gates).
const DBUS_AUTH_READY_HELLO_TIMEOUT_MS: u64 = 8_000;
const DBUS_NO_HELLO_DIAG_THRESHOLDS_MS: [u64; 5] = [1_000, 5_000, 10_000, 20_000, 30_000];
const DBUS_ACTIVATION_HELLO_SETTLE_MS: u64 = 750;
// Activate は既定で reply を追跡する。UnknownMethod 等を観測して次候補へ収束させる。
// 返信なし運用が必要な場合のみ opt-in で no-reply を有効化する。
const DBUS_ACTIVATION_NO_REPLY_ACTIVATE: bool =
    option_env!("KAGIROI_DBUS_ACTIVATE_NO_REPLY").is_some();
// 既定は進行性優先。strict を有効にした場合のみ Activate reply の inflight を強くブロックする。
const DBUS_ACTIVATION_STRICT_REPLY_TRACKING: bool =
    option_env!("KAGIROI_DBUS_ACTIVATE_STRICT_REPLY_TRACKING").is_some();
// Relaxed モードでは Activate reply 欠落時に短時間で stale 化して進行を止めない。
// 回帰前相当の短い猶予を維持する（長すぎる値は実質 strict 化を招く）。
const DBUS_ACTIVATION_RELAXED_ACTIVATE_STALE_MS: u64 = 1_500;
const DBUS_ACTIVATION_RELAXED_ACTIONS_LIST_STALE_MS: u64 = 1_500;
// CommandLine is a synthetic GTK launcher handoff. Keep the GLib (i) reply
// contract, but do not let a missing reply inherit the 30s Activate surface gate.
const DBUS_ACTIVATION_COMMAND_LINE_STALE_MS: u64 = 2_500;
// Before endpoint resolution the app may still be draining the initial DBus
// backlog; live GTK traces showed that 2.5s can expire before CommandLine is
// even consumed. Keep the relaxed window bounded, but longer than the first
// stream drain.
const DBUS_ACTIVATION_COMMAND_LINE_PRE_ENDPOINT_STALE_MS: u64 = 12_000;
// Reply-tracked ActionTrigger も relaxed では短く stale 化して再送を止めない。
// 30s 抱え込むと surface-only から xdg/toplevel への same-run 収束が著しく鈍る。
const DBUS_ACTIVATION_RELAXED_ACTION_TRIGGER_STALE_MS: u64 = 1_500;
const DBUS_ACTIVATION_ACTIONS_LIST_STALE_DROPS_BEFORE_FALLBACK_ACTION: u8 = 2;
// bare wl_surface 直後は provisional/helper 判定が不安定なので、少し quiet window を置いて
// 本窓生成の自然進行を先に待つ。xdg_wm_base 未 bindの provisional phase は scheduler の
// focus grace と揃えた長めの quiet を使い、quiet 後の retry は single-path/single-action に絞る。
const DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS: u64 = 2_000;
const DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_QUIET_MS: u64 = 256;
const DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_MS: u64 = 512;
const DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_DROPS_BEFORE_FALLBACK_ACTION: u8 = 1;
const DBUS_ACTIVATION_NO_REPLY_ACTION_TRIGGER: bool =
    option_env!("KAGIROI_DBUS_ACTION_TRIGGER_NO_REPLY").is_some();
const DBUS_ALLOW_SYNTHETIC_LAUNCHER_SENDER: bool =
    option_env!("KAGIROI_DBUS_SYNTHETIC_LAUNCHER_SENDER").is_some();
const DBUS_ALLOW_SYNTHETIC_DESKTOP_SERVICES: bool =
    option_env!("KAGIROI_DBUS_SYNTHETIC_DESKTOP_SERVICES").is_some();
// expected 名の合成所有は app の RequestName/Register path を隠すため既定では無効。
// 互換性検証時だけ compile-time opt-in で許可する。
const DBUS_GRANT_EXPECTED_NAME_ON_HELLO: bool =
    option_env!("KAGIROI_DBUS_GRANT_EXPECTED_NAME_ON_HELLO").is_some();
const DBUS_LEGACY_GRANT_EXPECTED_NAME_ON_HELLO: bool =
    option_env!("KAGIROI_DBUS_LEGACY_GRANT_ON_HELLO").is_some();
// Direct-match ownership can race ahead of the app's own register/RequestName path.
// Keep it opt-in so development runs fail closed when the app never owns its name.
const DBUS_GRANT_EXPECTED_NAME_ON_ACTIVATION: bool =
    option_env!("KAGIROI_DBUS_GRANT_EXPECTED_NAME_ON_ACTIVATION").is_some();
const DBUS_AUTH_REJECT_UNIX_FD_NEGOTIATION: bool =
    option_env!("KAGIROI_DBUS_AUTH_REJECT_UNIX_FD").is_some();
static DBUS_SYNTHETIC_REPLY_DIAG_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
// In-flight DBus server calls can be replied-to late on cold or stalled loops.
// Keep them long enough for correlation, but bound memory growth.
const DBUS_SERVER_CALL_TTL_MS: u64 = 120_000;
const DBUS_SERVER_CALL_MAX_INFLIGHT: usize = 2048;
const WAYLAND_DBUS_STALE_SESSION_REAP_AFTER_MS: u64 = 4_000;
const WAYLAND_BOOTSTRAP_FALLBACK_PROC_STATUS_MAX_BYTES: usize = 1024;
const WAYLAND_BOOTSTRAP_PROGRESS_HANDOFF_FALLBACK_ENABLED: bool =
    option_env!("KAGIROI_WAYLAND_BOOTSTRAP_PROGRESS_HANDOFF_FALLBACK_ENABLED").is_some();

// Spawn/import hint: expected application id (typically the bus name).
// This lets the DBus side "kick" GUI apps that wait for Activate before opening Wayland.
#[derive(Clone, Copy)]
struct ExpectedAppIdControl {
    app_id: [u8; WAYLAND_APP_ID_MAX],
    app_id_len: u8,
    seq: u64,
}

impl ExpectedAppIdControl {
    const fn empty() -> Self {
        Self {
            app_id: [0; WAYLAND_APP_ID_MAX],
            app_id_len: 0,
            seq: 0,
        }
    }
}

static EXPECTED_APP_ID_CONTROL: Mutex<ExpectedAppIdControl> =
    Mutex::new(ExpectedAppIdControl::empty());
static EXPECTED_APP_ID_CONTROL_CONTENTION_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_SERVICE_PROCFS_HOTPATH_SKIP_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_BOOT_PLAN_NONE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_BOOT_PLAN_READY_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_BOOT_PREPARE_TRACE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_BOOT_RUNTIME_PID_TRACE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_XDG_BIND_PENDING_BOOT_TRACE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_REGISTRY_BOUND_PRE_SURFACE_BOOT_TRACE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static WAYLAND_POST_XDG_BIND_BOOT_TRACE_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
const EXPECTED_APP_ID_LOCAL_SEED_SEQ: u64 = u64::MAX;

fn validate_expected_app_id_hint(app_id: &str) -> Option<&str> {
    let trimmed = app_id.trim();
    if trimmed.is_empty() || trimmed.len() > WAYLAND_EXPECTED_APP_ID_HINT_MAX_LEN {
        return None;
    }
    if !trimmed.is_ascii() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    Some(trimmed)
}

fn parse_expected_app_id_hint_record(line: &str) -> Option<(u64, &str)> {
    let mut tokens = line.split_ascii_whitespace();
    let seq = tokens.next()?.strip_prefix("seq=")?.parse::<u64>().ok()?;
    let app_id = tokens.next()?.strip_prefix("app_id=")?;
    if tokens.next().is_some() || seq == 0 {
        return None;
    }
    Some((seq, validate_expected_app_id_hint(app_id)?))
}

fn should_grant_expected_name_on_hello(
    expected_app_id_seq: u64,
    _app_id_match: bool,
    bootstrap_fallback: bool,
    legacy_fallback: bool,
) -> bool {
    expected_app_id_seq != 0 && (bootstrap_fallback || legacy_fallback)
}

fn bootstrap_fallback_policy_allows_hello_grant(policy: &str) -> bool {
    matches!(policy, "spawn_last_pid" | "single_hello_pid")
}

fn log_expected_app_id_control_contention() {
    let count =
        EXPECTED_APP_ID_CONTROL_CONTENTION_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if count <= 4 || count.is_power_of_two() {
        wayland_log!(
            "[WAYLAND][DBUS] expected_app_id refresh skipped reason=lock_contended count={}",
            count
        );
    }
}

fn wayland_service_procfs_hotpath_enabled_for_mount_state(_storage_mounted: bool) -> bool {
    false
}

fn wayland_service_procfs_hotpath_enabled() -> bool {
    wayland_service_procfs_hotpath_enabled_for_mount_state(storage::is_global_logfs_mounted())
}

fn log_wayland_service_procfs_hotpath_skip(reason: &'static str) {
    let count =
        WAYLAND_SERVICE_PROCFS_HOTPATH_SKIP_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if count <= 4 || count.is_power_of_two() {
        wayland_log!(
            "[WAYLAND][DIAG] procfs hotpath skipped reason={} count={} mounted=1",
            reason,
            count
        );
    }
}

fn should_sample_wayland_boot(counter: &AtomicU32) -> bool {
    let count = counter.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    count <= 4 || count.is_power_of_two()
}

fn wayland_progress_handoff_outcome_label(
    outcome: crate::runtime::progress::ProgressResult,
) -> &'static str {
    match outcome {
        crate::runtime::progress::ProgressResult::Progressed => "ran",
        crate::runtime::progress::ProgressResult::Backpressured(
            crate::runtime::progress::ProgressBackpressure::KernelThrottle,
        ) => "kernel_throttle",
        crate::runtime::progress::ProgressResult::Backpressured(
            crate::runtime::progress::ProgressBackpressure::KernelBusy,
        ) => "kernel_busy",
        crate::runtime::progress::ProgressResult::Error(_) => "error",
        _ => "other",
    }
}

fn should_trace_wayland_boot_runtime_pid(pid: u32) -> bool {
    pid != 0 && should_sample_wayland_boot(&WAYLAND_BOOT_RUNTIME_PID_TRACE_LOG_COUNT)
}

pub(crate) fn wayland_runtime_notify_expected_app_id(app_id: &str) {
    let Some(validated) = validate_expected_app_id_hint(app_id) else {
        return;
    };
    let bytes = validated.as_bytes();
    let take = min(bytes.len(), WAYLAND_APP_ID_MAX);
    if take == 0 {
        return;
    }
    let mut guard = EXPECTED_APP_ID_CONTROL.lock();
    if guard.app_id_len as usize == take && guard.app_id[..take] == bytes[..take] {
        return;
    }
    guard.app_id = [0; WAYLAND_APP_ID_MAX];
    guard.app_id_len = take as u8;
    guard.seq = guard.seq.wrapping_add(1).max(1);
    guard.app_id[..take].copy_from_slice(&bytes[..take]);
    crate::serial_println!(
        "[WAYLAND][DBUS] expected_app_id notify seq={} app_id={}",
        guard.seq,
        validated
    );
}

fn wayland_runtime_apply_expected_app_id_record(seq: u64, app_id: &str) -> bool {
    let Some(validated) = validate_expected_app_id_hint(app_id) else {
        return false;
    };
    if seq == 0 {
        return false;
    }
    let bytes = validated.as_bytes();
    let take = min(bytes.len(), WAYLAND_APP_ID_MAX);
    if take == 0 {
        return false;
    }
    let mut guard = EXPECTED_APP_ID_CONTROL.lock();
    if seq < guard.seq {
        return false;
    }
    if seq == guard.seq
        && guard.app_id_len as usize == take
        && guard.app_id[..take] == bytes[..take]
    {
        return true;
    }
    guard.app_id = [0; WAYLAND_APP_ID_MAX];
    guard.app_id_len = take as u8;
    guard.seq = seq;
    guard.app_id[..take].copy_from_slice(&bytes[..take]);
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionServicesMode {
    Integrated,
    External,
}

fn parse_session_services_mode(raw: &str) -> SessionServicesMode {
    if raw.eq_ignore_ascii_case("external")
        || raw.eq_ignore_ascii_case("detached")
        || raw.eq_ignore_ascii_case("sessionservices")
    {
        SessionServicesMode::External
    } else {
        SessionServicesMode::Integrated
    }
}

fn configured_session_services_mode() -> SessionServicesMode {
    if let Some(raw) = option_env!("KAGIROI_SESSION_SERVICES_MODE") {
        return parse_session_services_mode(raw);
    }
    if option_env!("KAGIROI_SESSION_SERVICES_EXTERNAL").is_some() {
        return SessionServicesMode::External;
    }
    SessionServicesMode::Integrated
}

fn configured_wayland_socket_path() -> &'static str {
    option_env!("KAGIROI_WAYLAND_SOCKET_PATH").unwrap_or(WAYLAND_SOCKET_PATH_DEFAULT)
}

fn configured_dbus_socket_path() -> &'static str {
    option_env!("KAGIROI_DBUS_SOCKET_PATH").unwrap_or(DBUS_SOCKET_PATH_DEFAULT)
}

fn dbus_activation_introspect_discovery() -> bool {
    // Introspection discovery is enabled by default to avoid getting stuck on
    // incomplete fixed-path activation heuristics.
    if option_env!("KAGIROI_DBUS_ACTIVATION_INTROSPECT").is_some() {
        return true;
    }
    option_env!("KAGIROI_DBUS_ACTIVATION_INTROSPECT_DISABLE").is_none()
}

fn dbus_default_expected_app_id() -> &'static str {
    option_env!("KAGIROI_DBUS_DEFAULT_EXPECTED_APP_ID").unwrap_or_default()
}

fn dbus_activation_hello_settle_ms() -> u64 {
    DBUS_ACTIVATION_HELLO_SETTLE_MS
}

fn dbus_activation_backoff_base_ms(tries: u8) -> u64 {
    match tries {
        1 => 80,
        2 => 150,
        3 => 250,
        4 => 400,
        5 => 650,
        6 => 900,
        _ => 1200,
    }
}

fn dbus_activation_backoff_delay_ms(tries: u8, probe_only: bool) -> u64 {
    let base_ms = if probe_only && tries < DBUS_ACTIVATION_FALLBACK_ACTIVATE_AFTER_TRIES {
        80
    } else {
        dbus_activation_backoff_base_ms(tries)
    };
    max(base_ms, DBUS_ACTIVATION_STEP_MIN_INTERVAL_MS)
}

#[derive(Clone, Copy)]
pub(crate) struct WaylandClientSnapshot {
    pub pid: u32,
    pub state: ProcStateV1,
    pub surface_count: u32,
    pub toplevel_count: u32,
    pub first_xdg_global_queued_ms: u64,
    pub first_xdg_global_flushed_ms: u64,
    pub first_registry_roundtrip_ms: u64,
    pub first_registry_bind_ms: u64,
    pub first_xdg_registry_bind_ms: u64,
    pub xdg_global_queued_count: u32,
    pub xdg_global_flushed_count: u32,
    pub xdg_client_request_after_global_flushed_count: u32,
    pub client_recv_attempt_count: u32,
    pub client_recv_pre_bind_attempt_count: u32,
    pub client_recv_eof_count: u32,
    pub client_recv_error_count: u32,
    pub last_recv_attempt_ms: u64,
    pub client_recv_success_count: u32,
    pub client_recv_bytes_total: u64,
    pub client_recv_buf_before_last: u32,
    pub client_recv_buf_after_last: u32,
    pub client_recv_fd_count_total: u32,
    pub client_recv_pending_fd_last: u32,
    pub client_recv_pre_bind_success_count: u32,
    pub client_recv_wouldblock_pre_bind_count: u32,
    pub client_recv_post_xdg_bind_success_count: u32,
    pub client_recv_wouldblock_post_xdg_bind_count: u32,
    pub parse_complete_header_count: u32,
    pub parse_incomplete_frame_count: u32,
    pub parse_request_decoded_count: u32,
    pub parse_registry_bind_raw_count: u32,
    pub parse_unknown_object_opcode_count: u32,
    pub parse_pre_bind_complete_header_count: u32,
    pub parse_pre_bind_incomplete_frame_count: u32,
    pub parse_pre_bind_request_decoded_count: u32,
    pub parse_pre_bind_registry_bind_raw_count: u32,
    pub parse_pre_bind_unknown_object_opcode_count: u32,
    pub parse_post_xdg_bind_complete_header_count: u32,
    pub parse_post_xdg_bind_request_decoded_count: u32,
    pub parse_post_xdg_bind_unknown_object_opcode_count: u32,
    pub registry_bind_decoded_count: u32,
    pub xdg_registry_bind_decoded_count: u32,
    pub registry_bind_accepted_count: u32,
    pub registry_bind_rejected_count: u32,
    pub xdg_registry_bind_attempt_count: u32,
    pub xdg_registry_bind_accepted_count: u32,
    pub xdg_registry_bind_rejected_count: u32,
    pub xdg_registry_bind_malformed_count: u32,
    pub xdg_get_xdg_surface_attempt_count: u32,
    pub xdg_get_toplevel_attempt_count: u32,
    pub window_ready_proof_count: u32,
    pub last_window_ready_wm_base_id: u32,
    pub last_window_ready_wl_surface_id: u32,
    pub last_window_ready_xdg_surface_id: u32,
    pub last_window_ready_toplevel_id: u32,
    pub last_window_ready_configured_serial: u32,
    pub last_window_ready_acked_serial: u32,
    pub last_window_ready_commit_sequence: u64,
    pub commit_count: u64,
    pub active: bool,
    pub configured: bool,
    pub window_ready: bool,
    pub portal_events: u32,
    pub ime_events: u32,
    pub dbus_events: u32,
    app_id: [u8; WAYLAND_APP_ID_MAX],
    app_id_len: u8,
}

impl WaylandClientSnapshot {
    const fn empty() -> Self {
        Self {
            pid: 0,
            state: ProcStateV1::Unknown,
            surface_count: 0,
            toplevel_count: 0,
            first_xdg_global_queued_ms: 0,
            first_xdg_global_flushed_ms: 0,
            first_registry_roundtrip_ms: 0,
            first_registry_bind_ms: 0,
            first_xdg_registry_bind_ms: 0,
            xdg_global_queued_count: 0,
            xdg_global_flushed_count: 0,
            xdg_client_request_after_global_flushed_count: 0,
            client_recv_attempt_count: 0,
            client_recv_pre_bind_attempt_count: 0,
            client_recv_eof_count: 0,
            client_recv_error_count: 0,
            last_recv_attempt_ms: 0,
            client_recv_success_count: 0,
            client_recv_bytes_total: 0,
            client_recv_buf_before_last: 0,
            client_recv_buf_after_last: 0,
            client_recv_fd_count_total: 0,
            client_recv_pending_fd_last: 0,
            client_recv_pre_bind_success_count: 0,
            client_recv_wouldblock_pre_bind_count: 0,
            client_recv_post_xdg_bind_success_count: 0,
            client_recv_wouldblock_post_xdg_bind_count: 0,
            parse_complete_header_count: 0,
            parse_incomplete_frame_count: 0,
            parse_request_decoded_count: 0,
            parse_registry_bind_raw_count: 0,
            parse_unknown_object_opcode_count: 0,
            parse_pre_bind_complete_header_count: 0,
            parse_pre_bind_incomplete_frame_count: 0,
            parse_pre_bind_request_decoded_count: 0,
            parse_pre_bind_registry_bind_raw_count: 0,
            parse_pre_bind_unknown_object_opcode_count: 0,
            parse_post_xdg_bind_complete_header_count: 0,
            parse_post_xdg_bind_request_decoded_count: 0,
            parse_post_xdg_bind_unknown_object_opcode_count: 0,
            registry_bind_decoded_count: 0,
            xdg_registry_bind_decoded_count: 0,
            registry_bind_accepted_count: 0,
            registry_bind_rejected_count: 0,
            xdg_registry_bind_attempt_count: 0,
            xdg_registry_bind_accepted_count: 0,
            xdg_registry_bind_rejected_count: 0,
            xdg_registry_bind_malformed_count: 0,
            xdg_get_xdg_surface_attempt_count: 0,
            xdg_get_toplevel_attempt_count: 0,
            window_ready_proof_count: 0,
            last_window_ready_wm_base_id: 0,
            last_window_ready_wl_surface_id: 0,
            last_window_ready_xdg_surface_id: 0,
            last_window_ready_toplevel_id: 0,
            last_window_ready_configured_serial: 0,
            last_window_ready_acked_serial: 0,
            last_window_ready_commit_sequence: 0,
            commit_count: 0,
            active: false,
            configured: false,
            window_ready: false,
            portal_events: 0,
            ime_events: 0,
            dbus_events: 0,
            app_id: [0; WAYLAND_APP_ID_MAX],
            app_id_len: 0,
        }
    }

    fn set_app_id(&mut self, app_id: &str) {
        let bytes = app_id.as_bytes();
        let take = min(bytes.len(), self.app_id.len());
        self.app_id[..take].copy_from_slice(&bytes[..take]);
        self.app_id_len = take as u8;
    }

    pub(crate) fn app_id_label(&self) -> &str {
        let len = min(self.app_id_len as usize, self.app_id.len());
        core::str::from_utf8(&self.app_id[..len]).unwrap_or("")
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WaylandRuntimeSnapshot {
    pub listener_ready: bool,
    pub ready_epoch: u64,
    pub ready_set_ms: u64,
    pub ready_signal_count: u64,
    pub runtime_register_attempt_count: u64,
    pub runtime_register_last_err: i32,
    pub attach_attempt_count: u64,
    pub attach_success_count: u64,
    pub attach_fail_count: u64,
    pub attach_last_err: i32,
    pub attach_last_accept_ms: u64,
    pub first_attach_ms: u64,
    pub first_surface_ms: u64,
    pub first_xdg_surface_ms: u64,
    pub first_toplevel_ms: u64,
    pub first_configure_ms: u64,
    pub first_ack_ms: u64,
    pub first_commit_ms: u64,
    pub first_map_ms: u64,
    pub runtime_count: u32,
    pub runtime_stats_fetch_fail_count: u32,
    pub runtime_excluded_reserved_count: u32,
    pub runtime_excluded_non_tgid_count: u32,
    pub spawn_attempt_count: u64,
    pub spawn_inflight: bool,
    pub spawn_last_pid: u32,
    pub lead_pid: u32,
    pub aux_pid: u32,
    pub aux2_pid: u32,
    pub lead_state: ProcStateV1,
    pub total_clients: u32,
    pub dbus_client_peers: u32,
    pub total_surfaces: u32,
    pub total_surfaces_concrete: u32,
    pub total_surfaces_inferred: u32,
    pub total_toplevels: u32,
    pub total_toplevels_concrete: u32,
    pub total_toplevels_inferred: u32,
    pub mapped_surfaces: u32,
    pub total_commits: u64,
    pub configured_clients: u32,
    pub window_progress_clients: u32,
    pub window_ready_clients: u32,
    pub frame_total_us: u64,
    pub frame_p95_us: u32,
    pub frame_p99_us: u32,
    pub portal_sessions: u32,
    pub ime_events: u32,
    pub ime_active: bool,
    pub dbus_sessions: u32,
    pub stale_session_lingering: bool,
    pub dbus_method_calls: u32,
    pub dbus_inflight_calls: u32,
    pub dbus_call_age_p99_ms: u32,
    pub dbus_call_age_max_ms: u32,
    pub session_services_external: bool,
    pub linux_fwd_mode: u8,
    pub linux_fwd_mask: u64,
    pub linux_fwd_bound_pid: u32,
    pub linux_fwd_forwarded_calls: u64,
    pub linux_fwd_fallback_calls: u64,
    pub bootstrap_progress_handoff_total: u64,
    pub bootstrap_progress_handoff_ran: u64,
    pub bootstrap_progress_handoff_throttle: u64,
    pub bootstrap_progress_handoff_busy: u64,
    pub bootstrap_progress_handoff_error: u64,
    pub bootstrap_throttle_streak: u32,
    pub bootstrap_last_pid: u32,
    pub bootstrap_last_outcome: u8,
    pub bootstrap_last_ms: u64,
    pub client_count: u8,
    pub clients: [WaylandClientSnapshot; WAYLAND_SNAPSHOT_CLIENT_MAX],
    lead_app_id: [u8; WAYLAND_APP_ID_MAX],
    lead_app_id_len: u8,
}

impl WaylandRuntimeSnapshot {
    const fn empty() -> Self {
        Self {
            listener_ready: false,
            ready_epoch: 0,
            ready_set_ms: 0,
            ready_signal_count: 0,
            runtime_register_attempt_count: 0,
            runtime_register_last_err: 0,
            attach_attempt_count: 0,
            attach_success_count: 0,
            attach_fail_count: 0,
            attach_last_err: 0,
            attach_last_accept_ms: 0,
            first_attach_ms: 0,
            first_surface_ms: 0,
            first_xdg_surface_ms: 0,
            first_toplevel_ms: 0,
            first_configure_ms: 0,
            first_ack_ms: 0,
            first_commit_ms: 0,
            first_map_ms: 0,
            runtime_count: 0,
            runtime_stats_fetch_fail_count: 0,
            runtime_excluded_reserved_count: 0,
            runtime_excluded_non_tgid_count: 0,
            spawn_attempt_count: 0,
            spawn_inflight: false,
            spawn_last_pid: 0,
            lead_pid: 0,
            aux_pid: 0,
            aux2_pid: 0,
            lead_state: ProcStateV1::Unknown,
            total_clients: 0,
            dbus_client_peers: 0,
            total_surfaces: 0,
            total_surfaces_concrete: 0,
            total_surfaces_inferred: 0,
            total_toplevels: 0,
            total_toplevels_concrete: 0,
            total_toplevels_inferred: 0,
            mapped_surfaces: 0,
            total_commits: 0,
            configured_clients: 0,
            window_progress_clients: 0,
            window_ready_clients: 0,
            frame_total_us: 0,
            frame_p95_us: 0,
            frame_p99_us: 0,
            portal_sessions: 0,
            ime_events: 0,
            ime_active: false,
            dbus_sessions: 0,
            stale_session_lingering: false,
            dbus_method_calls: 0,
            dbus_inflight_calls: 0,
            dbus_call_age_p99_ms: 0,
            dbus_call_age_max_ms: 0,
            session_services_external: false,
            linux_fwd_mode: 0,
            linux_fwd_mask: 0,
            linux_fwd_bound_pid: 0,
            linux_fwd_forwarded_calls: 0,
            linux_fwd_fallback_calls: 0,
            bootstrap_progress_handoff_total: 0,
            bootstrap_progress_handoff_ran: 0,
            bootstrap_progress_handoff_throttle: 0,
            bootstrap_progress_handoff_busy: 0,
            bootstrap_progress_handoff_error: 0,
            bootstrap_throttle_streak: 0,
            bootstrap_last_pid: 0,
            bootstrap_last_outcome: 0,
            bootstrap_last_ms: 0,
            client_count: 0,
            clients: [WaylandClientSnapshot::empty(); WAYLAND_SNAPSHOT_CLIENT_MAX],
            lead_app_id: [0; WAYLAND_APP_ID_MAX],
            lead_app_id_len: 0,
        }
    }

    fn set_lead_app_id(&mut self, app_id: &str) {
        let bytes = app_id.as_bytes();
        let take = min(bytes.len(), self.lead_app_id.len());
        self.lead_app_id[..take].copy_from_slice(&bytes[..take]);
        self.lead_app_id_len = take as u8;
    }

    pub(crate) fn lead_app_id_label(&self) -> &str {
        let len = min(self.lead_app_id_len as usize, self.lead_app_id.len());
        core::str::from_utf8(&self.lead_app_id[..len]).unwrap_or("")
    }
}

const BOOTSTRAP_OUTCOME_NONE: u8 = 0;
const BOOTSTRAP_OUTCOME_RAN: u8 = 1;
const BOOTSTRAP_OUTCOME_THROTTLE: u8 = 2;
const BOOTSTRAP_OUTCOME_BUSY: u8 = 3;
const BOOTSTRAP_OUTCOME_ERROR: u8 = 4;

fn bootstrap_outcome_label(code: u8) -> &'static str {
    match code {
        BOOTSTRAP_OUTCOME_RAN => "ran",
        BOOTSTRAP_OUTCOME_THROTTLE => "throttle",
        BOOTSTRAP_OUTCOME_BUSY => "busy",
        BOOTSTRAP_OUTCOME_ERROR => "error",
        _ => "none",
    }
}

#[inline]
fn first_seen_mark(now_ms: u64) -> u64 {
    now_ms.max(1)
}

#[inline]
fn set_first_seen_ms(slot: &mut u64, now_ms: u64) -> bool {
    if *slot != 0 {
        return false;
    }
    *slot = first_seen_mark(now_ms);
    true
}

#[inline]
fn set_first_seen_from_candidate(slot: &mut u64, candidate_ms: u64) -> bool {
    if *slot != 0 || candidate_ms == 0 {
        return false;
    }
    *slot = candidate_ms;
    true
}

#[inline]
fn min_non_zero_ms(current: u64, candidate: u64) -> u64 {
    if candidate == 0 {
        current
    } else if current == 0 {
        candidate
    } else {
        min(current, candidate)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObjectRole {
    Display,
    Registry,
    Compositor,
    Shm,
    ShmPool,
    Buffer,
    Surface,
    Seat,
    Output,
    Subcompositor,
    Subsurface,
    DataDeviceManager,
    DataSource,
    DataDevice,
    DataOffer,
    Pointer,
    Keyboard,
    Callback,
    XdgWmBase,
    XdgSurface,
    XdgToplevel,
    Region,
    Positioner,
    Popup,
    Viewporter,
    Viewport,
    FractionalScaleManager,
    FractionalScale,
    XdgOutputManager,
    XdgOutput,
    TextInputManager,
    TextInput,
    Unknown,
}

#[derive(Clone, Copy, Default)]
struct SurfaceState {
    pending_buffer: u32,
    pending_has_attach: bool,
    current_buffer: u32,
    has_current_buffer: bool,
    frame_callback: u32,
    has_frame_callback: bool,
    commit_count: u32,
    mapped: bool,
    xdg_surface_id: u32,
    /// The part that takes the pointer, as the last commit left it: nothing
    /// said (`None`), or a rectangle around the region.
    input: Option<Rect>,
    pending_input: Option<Option<Rect>>,
    /// What of the buffer changed since the last commit.
    pending_damage: Option<Rect>,
    /// `wl_surface.set_buffer_scale` as the last commit left it; zero while
    /// the client never said, which counts as one.
    buffer_scale: i32,
    pending_buffer_scale: Option<i32>,
    /// The surface follows the display's scale: its client asked to hear it
    /// (`wp_fractional_scale_v1`), and sizes its buffers with it.
    fractional: bool,
    /// `wp_viewport`: the part of the buffer the surface shows, in whole
    /// pixels of it, as the last commit left it. `None` is all of it.
    source: Option<Rect>,
    pending_source: Option<Option<Rect>>,
    /// `wp_viewport`: the size of the surface in its own units.
    destination: Option<(i32, i32)>,
    pending_destination: Option<Option<(i32, i32)>>,
}

#[derive(Clone, Copy, Default)]
struct XdgSurfaceState {
    wm_base_id: u32,
    wl_surface_id: u32,
    toplevel_id: u32,
    popup_id: u32,
    /// The window within the buffer (`set_window_geometry`).
    geometry: Option<Rect>,
    pending_geometry: Option<Rect>,
    /// The serial of the first configure sent.
    first_serial: u32,
    configured_serial: u32,
    acked_serial: u32,
    last_seen_ack_serial: u32,
    invalid_ack_count: u32,
    configured: bool,
    initial_configure_sent: bool,
    mapped_ready: bool,
    commit_after_ack_seen: bool,
}

#[derive(Clone, Copy, Default)]
struct ToplevelState {
    window: Option<crate::ui::window::ownership::WindowLease>,
    configure_size: Option<crate::ui::window::configure::ConfigureSize>,
    wl_surface_id: u32,
    configured: bool,
    visible: bool,
    parent: u32,
    min_size: (i32, i32),
    max_size: (i32, i32),
    /// A nested display's viewport lasts until it remaps or changes mode.
    legacy_view: crate::ui::window::client_frame::LegacyOutputView,
    /// The states of the last configure sent.
    sent_states: crate::ui::window::configure::ConfigureStates,
    /// A request of the client is answered by a configure even when nothing
    /// changes by it.
    answer: bool,
    /// It asked to be maximized before it was shown.
    maximize: bool,
    /// It was told how large it may be.
    told_bounds: bool,
    /// It opened larger than the work area: the size that fits it.
    fit: Option<crate::ui::window::configure::ConfigureSize>,
    /// The edges of the window are dragged, or the client has not drawn the
    /// last size of that drag: its frame then, and the edges that move.
    resizing: bool,
    anchor: Option<(Rect, bool, bool)>,
}

impl ToplevelState {
    fn window_id(&self) -> u16 {
        self.window.map_or(0, |window| window.id())
    }
}

/// A menu, a tooltip or another popup of a window (`xdg_popup`).
#[derive(Clone, Copy)]
struct PopupState {
    window: Option<crate::ui::window::ownership::WindowLease>,
    wl_surface_id: u32,
    /// The `xdg_surface` it belongs to: a window's or another popup's.
    parent: u32,
    positioner: crate::ui::window::popup_place::Positioner,
    /// Where it was last placed, from the top left of its parent's window.
    place: Rect,
    /// It took the input (`xdg_popup.grab`): a press elsewhere dismisses it.
    grab: bool,
    /// It was dismissed: the client is about to destroy it.
    done: bool,
    visible: bool,
}

#[derive(Clone, Copy, Default)]
struct ShmPoolState {
    fd: i32,
    size: i32,
    map_addr: usize,
    map_len: usize,
    buffer_count: u32,
    destroyed: bool,
}

#[derive(Clone, Copy, Default)]
struct BufferState {
    pool_id: u32,
    offset: i32, // bytes
    width: i32,
    height: i32,
    stride: i32, // bytes per row
    format: u32,
    released_count: u32,
    destroyed: bool,
}

#[derive(Clone, Debug)]
struct AdvertisedGlobal {
    name: u32,
    interface: String,
    version: u32,
    flushed: bool,
    pending_end: usize,
}

#[derive(Clone, Copy)]
struct WaylandWindowReadyProof {
    wm_base_id: u32,
    wl_surface_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
    configured_serial: u32,
    acked_serial: u32,
    commit_sequence: u64,
}

#[derive(Clone)]
struct WaylandClient {
    tag: u32,
    fd: i32,
    /// Experimental: set for a client served from shared-page rings
    /// (`wayland_channel_clients`); `fd` is then `CHANNEL_CLIENT_FD`.
    channel: Option<alloc::sync::Arc<spin::Mutex<wayland_channel_clients::ClientChannelV1>>>,
    peer_pid: u32,
    peer_uid: u32,
    peer_gid: u32,
    pid_hint: u32,
    state_hint: ProcStateV1,
    app_id: [u8; WAYLAND_APP_ID_MAX],
    app_id_len: u8,
    recv_buf: Vec<u8>,
    pending_fds: VecDeque<i32>,
    sendq: Vec<u8>,
    #[cfg(not(feature = "mac-graphics-workload"))]
    keymaps: desktop_keymap::Pending,
    #[cfg(feature = "mac-graphics-workload")]
    mac_seat: MacSeatState,
    objects: BTreeMap<u32, ObjectRole>,
    // Negotiated versions are properties of individual resources on a connection.
    resource_versions: BTreeMap<u32, u32>,
    registry_globals: BTreeMap<u32, AdvertisedGlobal>,
    display_session: crate::session::DisplaySession,
    surfaces: BTreeMap<u32, SurfaceState>,
    xdg_surfaces: BTreeMap<u32, XdgSurfaceState>,
    toplevels: BTreeMap<u32, ToplevelState>,
    shm_pools: BTreeMap<u32, ShmPoolState>,
    buffers: BTreeMap<u32, BufferState>,
    regions: BTreeMap<u32, Option<Rect>>,
    positioners: BTreeMap<u32, crate::ui::window::popup_place::Positioner>,
    popups: BTreeMap<u32, PopupState>,
    /// The scale of the display this client is told and counts with.
    scale: libos_common::display_scale::DisplayScale,
    /// The surface of each `wp_viewport` and `wp_fractional_scale_v1`, and
    /// the output of each `zxdg_output_v1`.
    scale_objects: BTreeMap<u32, u32>,
    text_inputs: BTreeMap<u32, crate::ui::client_seat::text_input::TextInput>,
    preedit_ping: Option<PreeditPing>,
    drag_request: Option<DragRequest>,
    /// The best kind of text each data source offers.
    data_sources: BTreeMap<u32, usize>,
    /// The source a client made its selection, and the serial it named.
    selection_request: Option<(u32, u32)>,
    pastes: VecDeque<Paste>,
    /// The clipboard it was told of last.
    told_clipboard: Option<u32>,
    next_server_object: u32,
    next_serial: u32,
    portal_events: u32,
    ime_events: u32,
    dbus_events: u32,
    commit_total: u64,
    first_attach_ms: u64,
    first_surface_ms: u64,
    first_xdg_surface_ms: u64,
    first_toplevel_ms: u64,
    first_configure_ms: u64,
    first_ack_ms: u64,
    first_commit_ms: u64,
    first_map_ms: u64,
    first_frame_ready_logged: bool,
    pointer_focus: BTreeMap<u32, Option<PointerEnter>>,
    cursor_roles: alloc::collections::BTreeSet<u32>,
    subsurface_roles: subsurfaces::Tree,
    // Each published external pointer is retained until its window takes the next frame.
    composed_frames: BTreeMap<u32, alloc::sync::Arc<subsurfaces::Pixels>>,
    cursor_request: Option<CursorRequest>,
    deferred_frame_callbacks: alloc::collections::VecDeque<DeferredSurfaceFrame>,
    first_registry_roundtrip_ms: u64,
    first_registry_bind_ms: u64,
    first_xdg_registry_bind_ms: u64,
    first_xdg_global_queued_ms: u64,
    first_xdg_global_flushed_ms: u64,
    xdg_global_pending_bytes: u32,
    xdg_global_queued_count: u32,
    xdg_global_flushed_count: u32,
    display_sync_callback_pending_bytes: u32,
    display_sync_callback_pending_object_id: u32,
    display_sync_callback_queued_count: u32,
    display_sync_callback_flushed_count: u32,
    xdg_configure_pending_bytes: u32,
    xdg_configure_pending_serial: u32,
    xdg_configure_pending_xdg_surface_id: u32,
    xdg_configure_pending_toplevel_id: u32,
    xdg_configure_queued_count: u32,
    xdg_configure_flushed_count: u32,
    xdg_client_request_after_global_flushed_count: u32,
    client_recv_attempt_count: u32,
    client_recv_pre_bind_attempt_count: u32,
    client_recv_eof_count: u32,
    client_recv_error_count: u32,
    last_recv_attempt_ms: u64,
    accepted_client_pre_registry_drive_count: u32,
    accepted_client_pre_registry_recv_attempt_count: u32,
    accepted_client_pre_registry_recv_success_count: u32,
    accepted_client_pre_registry_recv_eof_count: u32,
    accepted_client_pre_registry_recv_error_count: u32,
    accepted_client_pre_registry_recv_wouldblock_count: u32,
    accepted_client_pre_registry_parse_no_request_count: u32,
    client_recv_success_count: u32,
    client_recv_bytes_total: u64,
    client_recv_buf_before_last: u32,
    client_recv_buf_after_last: u32,
    client_recv_fd_count_total: u32,
    client_recv_pending_fd_last: u32,
    client_recv_pre_bind_success_count: u32,
    client_recv_wouldblock_pre_bind_count: u32,
    client_recv_post_xdg_bind_success_count: u32,
    client_recv_wouldblock_post_xdg_bind_count: u32,
    parse_complete_header_count: u32,
    parse_incomplete_frame_count: u32,
    parse_request_decoded_count: u32,
    parse_registry_bind_raw_count: u32,
    parse_unknown_object_opcode_count: u32,
    parse_pre_bind_complete_header_count: u32,
    parse_pre_bind_incomplete_frame_count: u32,
    parse_pre_bind_request_decoded_count: u32,
    parse_pre_bind_registry_bind_raw_count: u32,
    parse_pre_bind_unknown_object_opcode_count: u32,
    parse_post_xdg_bind_complete_header_count: u32,
    parse_post_xdg_bind_request_decoded_count: u32,
    parse_post_xdg_bind_unknown_object_opcode_count: u32,
    last_post_xdg_bind_request_object_id: u32,
    last_post_xdg_bind_request_opcode: u16,
    last_post_xdg_bind_request_role: ObjectRole,
    last_post_xdg_bind_request_body_len: u32,
    registry_bind_decoded_count: u32,
    xdg_registry_bind_decoded_count: u32,
    registry_bind_accepted_count: u32,
    registry_bind_rejected_count: u32,
    xdg_registry_bind_attempt_count: u32,
    xdg_registry_bind_accepted_count: u32,
    xdg_registry_bind_rejected_count: u32,
    xdg_registry_bind_malformed_count: u32,
    xdg_get_xdg_surface_attempt_count: u32,
    xdg_get_xdg_surface_accepted_count: u32,
    xdg_get_xdg_surface_malformed_count: u32,
    xdg_get_toplevel_attempt_count: u32,
    xdg_get_toplevel_accepted_count: u32,
    xdg_get_toplevel_malformed_count: u32,
    window_ready_proof_count: u32,
    last_window_ready_wm_base_id: u32,
    last_window_ready_wl_surface_id: u32,
    last_window_ready_xdg_surface_id: u32,
    last_window_ready_toplevel_id: u32,
    last_window_ready_configured_serial: u32,
    last_window_ready_acked_serial: u32,
    last_window_ready_commit_sequence: u64,
    runtime_presentable_surface_events: VecDeque<RuntimePresentableSurfaceEvent>,
    runtime_presentable_surface_next_seq: u64,
    runtime_presentable_surface_artifact_replay_next_snapshot_seq: u64,
    // Once emitted, closure bytes remain in the KLog ring until published/ACKed.
    // A missing snapshot means freeze is waiting for capacity, not permission to re-emit.
    runtime_presentable_surface_closure_pending: Option<(
        u64,
        Option<crate::trace::klog2::ArtifactStreamPublishedChunkIdentity>,
    )>,
    runtime_presentable_surface_artifact_replay_blocked_start_seq: u64,
    runtime_presentable_surface_artifact_replay_blocked_end_seq: u64,
    runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq: u64,
    runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq: u64,
    connected_ms: u64,
    last_active_ms: u64,
    req_log_budget: u16,
    evt_log_budget: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RuntimePresentableSurfaceEventKind {
    #[default]
    RuntimeObserved,
    WaylandClientAttached,
    RegistrySeen,
    WlCompositorAdvertised,
    WlCompositorBound,
    WlSurfaceCreated,
    XdgWmBaseAdvertised,
    XdgGlobalQueued,
    XdgGlobalFlushed,
    ClientReadAfterXdgGlobal,
    XdgRegistryBindIntentObserved,
    KernelWriteAfterXdgBindIntent,
    ServerDecodedXdgWmBaseBind,
    XdgWmBaseBound,
    GetXdgSurfaceIntentObserved,
    KernelWriteGetXdgSurface,
    ServerDecodedGetXdgSurface,
    XdgSurfaceCreated,
    GetToplevelIntentObserved,
    KernelWriteGetToplevel,
    ServerDecodedGetToplevel,
    XdgToplevelCreated,
    ConfigureSent,
    ConfigureReadObserved,
    ConfigureDispatchObserved,
    AckConfigureIntentObserved,
    AckConfigureOutboundQueued,
    AckConfigureFlushIntent,
    KernelWriteAckConfigure,
    ServerDecodedAckConfigure,
    AckConfigureSeen,
    CommitAfterAckSeen,
    PresentableSurfaceReady,
    PpollFdset,
    FdReadinessChanged,
    WaitsetSnapshot,
    PpollWaitResumed,
    WaylandFdPolloutReady,
    WaylandFdOmittedFromPpoll,
    KernelReventsMissingForRequestedPollout,
    FdIdentity,
    FdIdentityMismatch,
    WriterCandidateSelected,
    WriterCandidateStarved,
    WriterCandidateBlockedOnFutex,
}

impl RuntimePresentableSurfaceEventKind {
    const fn label(self) -> &'static str {
        match self {
            Self::RuntimeObserved => "runtime_observed",
            Self::WaylandClientAttached => "wayland_client_attached",
            Self::RegistrySeen => "registry_seen",
            Self::WlCompositorAdvertised => "wl_compositor_advertised",
            Self::WlCompositorBound => "wl_compositor_bound",
            Self::WlSurfaceCreated => "wl_surface_created",
            Self::XdgWmBaseAdvertised => "xdg_wm_base_advertised",
            Self::XdgGlobalQueued => "xdg_global_queued",
            Self::XdgGlobalFlushed => "xdg_global_flushed",
            Self::ClientReadAfterXdgGlobal => "client_read_after_xdg_global",
            Self::XdgRegistryBindIntentObserved => "xdg_registry_bind_intent_observed",
            Self::KernelWriteAfterXdgBindIntent => "kernel_write_after_xdg_bind_intent",
            Self::ServerDecodedXdgWmBaseBind => "server_decoded_xdg_wm_base_bind",
            Self::XdgWmBaseBound => "xdg_wm_base_bound",
            Self::GetXdgSurfaceIntentObserved => "get_xdg_surface_intent_observed",
            Self::KernelWriteGetXdgSurface => "kernel_write_get_xdg_surface",
            Self::ServerDecodedGetXdgSurface => "server_decoded_get_xdg_surface",
            Self::XdgSurfaceCreated => "xdg_surface_created",
            Self::GetToplevelIntentObserved => "get_toplevel_intent_observed",
            Self::KernelWriteGetToplevel => "kernel_write_get_toplevel",
            Self::ServerDecodedGetToplevel => "server_decoded_get_toplevel",
            Self::XdgToplevelCreated => "xdg_toplevel_created",
            Self::ConfigureSent => "configure_sent",
            Self::ConfigureReadObserved => "configure_read_observed",
            Self::ConfigureDispatchObserved => "configure_dispatch_observed",
            Self::AckConfigureIntentObserved => "ack_configure_intent_observed",
            Self::AckConfigureOutboundQueued => "ack_configure_outbound_queued",
            Self::AckConfigureFlushIntent => "ack_configure_flush_intent",
            Self::KernelWriteAckConfigure => "kernel_write_ack_configure",
            Self::ServerDecodedAckConfigure => "server_decoded_ack_configure",
            Self::AckConfigureSeen => "ack_configure_seen",
            Self::CommitAfterAckSeen => "commit_after_ack_seen",
            Self::PresentableSurfaceReady => "presentable_surface_ready",
            Self::PpollFdset => "ppoll_fdset",
            Self::FdReadinessChanged => "fd_readiness_changed",
            Self::WaitsetSnapshot => "waitset_snapshot",
            Self::PpollWaitResumed => "ppoll_wait_resumed",
            Self::WaylandFdPolloutReady => "wayland_fd_pollout_ready",
            Self::WaylandFdOmittedFromPpoll => "wayland_fd_omitted_from_ppoll",
            Self::KernelReventsMissingForRequestedPollout => {
                "kernel_revents_missing_for_requested_pollout"
            }
            Self::FdIdentity => "fd_identity",
            Self::FdIdentityMismatch => "fd_identity_mismatch",
            Self::WriterCandidateSelected => "writer_candidate_selected",
            Self::WriterCandidateStarved => "writer_candidate_starved",
            Self::WriterCandidateBlockedOnFutex => "writer_candidate_blocked_on_futex",
        }
    }

    const fn klog2_event_id(self) -> abi::klog2::KlogEventId {
        match self {
            Self::RuntimeObserved => abi::klog2::KlogEventId::WaylandRuntimeObserved,
            Self::WaylandClientAttached => abi::klog2::KlogEventId::WaylandClientAttached,
            Self::RegistrySeen => abi::klog2::KlogEventId::WaylandRegistrySeen,
            Self::WlCompositorAdvertised => abi::klog2::KlogEventId::WlCompositorAdvertised,
            Self::WlCompositorBound => abi::klog2::KlogEventId::WlCompositorBound,
            Self::WlSurfaceCreated => abi::klog2::KlogEventId::WlSurfaceCreated,
            Self::XdgWmBaseAdvertised => abi::klog2::KlogEventId::XdgWmBaseAdvertised,
            Self::XdgGlobalQueued => abi::klog2::KlogEventId::XdgGlobalQueued,
            Self::XdgGlobalFlushed => abi::klog2::KlogEventId::XdgGlobalFlushed,
            Self::ClientReadAfterXdgGlobal => abi::klog2::KlogEventId::ClientReadAfterXdgGlobal,
            Self::XdgRegistryBindIntentObserved => {
                abi::klog2::KlogEventId::XdgRegistryBindIntentObserved
            }
            Self::KernelWriteAfterXdgBindIntent => {
                abi::klog2::KlogEventId::KernelWriteAfterXdgBindIntent
            }
            Self::ServerDecodedXdgWmBaseBind | Self::XdgWmBaseBound => {
                abi::klog2::KlogEventId::XdgBound
            }
            Self::GetXdgSurfaceIntentObserved => {
                abi::klog2::KlogEventId::GetXdgSurfaceIntentObserved
            }
            Self::KernelWriteGetXdgSurface => abi::klog2::KlogEventId::KernelWriteGetXdgSurface,
            Self::ServerDecodedGetXdgSurface => abi::klog2::KlogEventId::GetXdgSurface,
            Self::XdgSurfaceCreated => abi::klog2::KlogEventId::XdgSurfaceCreated,
            Self::GetToplevelIntentObserved => abi::klog2::KlogEventId::GetToplevelIntentObserved,
            Self::KernelWriteGetToplevel => abi::klog2::KlogEventId::KernelWriteGetToplevel,
            Self::ServerDecodedGetToplevel => abi::klog2::KlogEventId::GetToplevel,
            Self::XdgToplevelCreated => abi::klog2::KlogEventId::XdgToplevelCreated,
            Self::ConfigureSent => abi::klog2::KlogEventId::ConfigureSent,
            Self::ConfigureReadObserved => abi::klog2::KlogEventId::ConfigureReadObserved,
            Self::ConfigureDispatchObserved => abi::klog2::KlogEventId::ConfigureDispatchObserved,
            Self::AckConfigureIntentObserved => abi::klog2::KlogEventId::AckConfigureIntentObserved,
            Self::AckConfigureOutboundQueued => abi::klog2::KlogEventId::AckConfigureOutboundQueued,
            Self::AckConfigureFlushIntent => abi::klog2::KlogEventId::AckConfigureFlushIntent,
            Self::KernelWriteAckConfigure => abi::klog2::KlogEventId::KernelWriteAckConfigure,
            Self::ServerDecodedAckConfigure => abi::klog2::KlogEventId::ServerDecodedAckConfigure,
            Self::AckConfigureSeen => abi::klog2::KlogEventId::AckConfigureSeen,
            Self::CommitAfterAckSeen => abi::klog2::KlogEventId::CommitAfterAckSeen,
            Self::PresentableSurfaceReady => abi::klog2::KlogEventId::PresentableSurfaceReady,
            Self::PpollFdset => abi::klog2::KlogEventId::PpollWaitRegistered,
            Self::FdReadinessChanged => abi::klog2::KlogEventId::FdReadinessChanged,
            Self::WaitsetSnapshot => abi::klog2::KlogEventId::WaitsetSnapshot,
            Self::PpollWaitResumed => abi::klog2::KlogEventId::PpollWaitResumed,
            Self::WaylandFdPolloutReady => abi::klog2::KlogEventId::WaylandFdPolloutReady,
            Self::WaylandFdOmittedFromPpoll => abi::klog2::KlogEventId::WaylandFdOmittedFromPpoll,
            Self::KernelReventsMissingForRequestedPollout => {
                abi::klog2::KlogEventId::KernelReventsMissingForRequestedPollout
            }
            Self::FdIdentity => abi::klog2::KlogEventId::FdRegistered,
            Self::FdIdentityMismatch => abi::klog2::KlogEventId::FdIdentityMismatch,
            Self::WriterCandidateSelected => abi::klog2::KlogEventId::WriterCandidateSelected,
            Self::WriterCandidateStarved => abi::klog2::KlogEventId::WriterCandidateStarved,
            Self::WriterCandidateBlockedOnFutex => {
                abi::klog2::KlogEventId::WriterCandidateBlockedOnFutex
            }
        }
    }
}

const PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_PPOLL_CONTAINS_WAYLAND_FD: u32 = 1 << 0;
const PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_WAYLAND_FD_POLLOUT_READY: u32 = 1 << 1;
const PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_KERNEL_REVENTS_MISSING: u32 = 1 << 2;
const PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_FD_IDENTITY_MISMATCH: u32 = 1 << 3;

fn runtime_presentable_surface_primary_closure_required_edges()
-> &'static [RuntimePresentableSurfaceEventKind] {
    &[
        RuntimePresentableSurfaceEventKind::RuntimeObserved,
        RuntimePresentableSurfaceEventKind::WaylandClientAttached,
        RuntimePresentableSurfaceEventKind::RegistrySeen,
        RuntimePresentableSurfaceEventKind::WlCompositorAdvertised,
        RuntimePresentableSurfaceEventKind::WlCompositorBound,
        RuntimePresentableSurfaceEventKind::WlSurfaceCreated,
        RuntimePresentableSurfaceEventKind::XdgWmBaseAdvertised,
        RuntimePresentableSurfaceEventKind::XdgGlobalQueued,
        RuntimePresentableSurfaceEventKind::XdgGlobalFlushed,
        RuntimePresentableSurfaceEventKind::ClientReadAfterXdgGlobal,
        RuntimePresentableSurfaceEventKind::XdgRegistryBindIntentObserved,
        RuntimePresentableSurfaceEventKind::KernelWriteAfterXdgBindIntent,
        RuntimePresentableSurfaceEventKind::ServerDecodedXdgWmBaseBind,
        RuntimePresentableSurfaceEventKind::XdgWmBaseBound,
        RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved,
        RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface,
        RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface,
        RuntimePresentableSurfaceEventKind::XdgSurfaceCreated,
        RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved,
        RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel,
        RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel,
        RuntimePresentableSurfaceEventKind::XdgToplevelCreated,
        RuntimePresentableSurfaceEventKind::ConfigureSent,
        RuntimePresentableSurfaceEventKind::ConfigureReadObserved,
        RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved,
        RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved,
        RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued,
        RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent,
        RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure,
        RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure,
        RuntimePresentableSurfaceEventKind::AckConfigureSeen,
        RuntimePresentableSurfaceEventKind::CommitAfterAckSeen,
        RuntimePresentableSurfaceEventKind::PresentableSurfaceReady,
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RuntimePresentableSurfaceEvent {
    kind: RuntimePresentableSurfaceEventKind,
    client_tag: u32,
    tgid: u32,
    tid: u32,
    session_id: u64,
    wayland_endpoint_id: u64,
    surface_id: u32,
    object_id: u32,
    serial: u32,
    seq: u64,
    flags: u32,
}

fn presentable_surface_wayland_client_tgid(client: &WaylandClient) -> u32 {
    if client.pid_hint != 0 {
        client.pid_hint
    } else if client.peer_pid != 0 {
        client.peer_pid
    } else {
        client.tag
    }
}

fn emit_presentable_surface_wayland_client_edge(
    client: &WaylandClient,
    event: abi::klog2::KlogEventId,
    object_id: u32,
    aux: u64,
) {
    let tgid = presentable_surface_wayland_client_tgid(client);
    let session_id = client.display_session.id.raw().max(1);
    let endpoint_hash_lo = crate::trace::klog2::presentable_surface_process_endpoint_hash(
        session_id, client.tag, tgid, tgid,
    );
    crate::trace::klog2::emit_presentable_surface_process_edge(
        crate::trace::klog2::PresentableSurfaceProcessEdgeEvent {
            event,
            tgid,
            tid: tgid,
            session_id,
            client_id: client.tag,
            endpoint_hash_lo,
            resource_id: object_id as u64,
            aux,
        },
    );
}

fn runtime_presentable_surface_event_uses_wayland_edge(
    kind: RuntimePresentableSurfaceEventKind,
) -> bool {
    matches!(
        kind,
        RuntimePresentableSurfaceEventKind::RegistrySeen
            | RuntimePresentableSurfaceEventKind::WlCompositorAdvertised
            | RuntimePresentableSurfaceEventKind::WlCompositorBound
            | RuntimePresentableSurfaceEventKind::WlSurfaceCreated
            | RuntimePresentableSurfaceEventKind::XdgWmBaseAdvertised
            | RuntimePresentableSurfaceEventKind::XdgGlobalQueued
            | RuntimePresentableSurfaceEventKind::ServerDecodedXdgWmBaseBind
            | RuntimePresentableSurfaceEventKind::XdgWmBaseBound
            | RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface
            | RuntimePresentableSurfaceEventKind::XdgSurfaceCreated
            | RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel
            | RuntimePresentableSurfaceEventKind::XdgToplevelCreated
            | RuntimePresentableSurfaceEventKind::ConfigureSent
            | RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure
            | RuntimePresentableSurfaceEventKind::AckConfigureSeen
            | RuntimePresentableSurfaceEventKind::CommitAfterAckSeen
    )
}

fn runtime_presentable_surface_event_requires_primary_artifact_publication(
    kind: RuntimePresentableSurfaceEventKind,
) -> bool {
    // Publication frontiers are the coarse ordered lifecycle boundaries that
    // move the strict presentable-surface proof forward without letting early registry/global
    // helper edges consume every in-flight ArtifactStream chunk before host ACK.
    // Full strict closure is still defined by runtime_presentable_surface_primary_closure_required_edges().
    matches!(
        kind,
        RuntimePresentableSurfaceEventKind::WlCompositorBound
            | RuntimePresentableSurfaceEventKind::WlSurfaceCreated
            | RuntimePresentableSurfaceEventKind::XdgRegistryBindIntentObserved
            | RuntimePresentableSurfaceEventKind::KernelWriteAfterXdgBindIntent
            | RuntimePresentableSurfaceEventKind::ServerDecodedXdgWmBaseBind
            | RuntimePresentableSurfaceEventKind::XdgWmBaseBound
            | RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved
            | RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface
            | RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface
            | RuntimePresentableSurfaceEventKind::XdgSurfaceCreated
            | RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved
            | RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel
            | RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel
            | RuntimePresentableSurfaceEventKind::XdgToplevelCreated
            | RuntimePresentableSurfaceEventKind::ConfigureSent
            | RuntimePresentableSurfaceEventKind::ConfigureReadObserved
            | RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved
            | RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved
            | RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued
            | RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent
            | RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure
            | RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure
            | RuntimePresentableSurfaceEventKind::AckConfigureSeen
            | RuntimePresentableSurfaceEventKind::CommitAfterAckSeen
            | RuntimePresentableSurfaceEventKind::PresentableSurfaceReady
    )
}

fn runtime_presentable_surface_event_is_primary_closure_required(
    kind: RuntimePresentableSurfaceEventKind,
) -> bool {
    runtime_presentable_surface_primary_closure_required_edges()
        .iter()
        .any(|required| *required == kind)
}

fn runtime_presentable_surface_process_resource_id(event: &RuntimePresentableSurfaceEvent) -> u64 {
    match event.kind {
        RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved => event.surface_id as u64,
        RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved
        | RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel => event.surface_id as u64,
        RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface
        | RuntimePresentableSurfaceEventKind::ConfigureReadObserved
        | RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued
        | RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent
        | RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure => event.object_id as u64,
        RuntimePresentableSurfaceEventKind::PpollFdset
        | RuntimePresentableSurfaceEventKind::FdReadinessChanged
        | RuntimePresentableSurfaceEventKind::WaitsetSnapshot
        | RuntimePresentableSurfaceEventKind::PpollWaitResumed
        | RuntimePresentableSurfaceEventKind::WaylandFdPolloutReady
        | RuntimePresentableSurfaceEventKind::WaylandFdOmittedFromPpoll
        | RuntimePresentableSurfaceEventKind::KernelReventsMissingForRequestedPollout
        | RuntimePresentableSurfaceEventKind::FdIdentity
        | RuntimePresentableSurfaceEventKind::FdIdentityMismatch => event.wayland_endpoint_id,
        _ => event.object_id as u64,
    }
}

fn runtime_presentable_surface_process_aux(event: &RuntimePresentableSurfaceEvent) -> u64 {
    match event.kind {
        RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved
        | RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved => event.object_id as u64,
        RuntimePresentableSurfaceEventKind::XdgGlobalFlushed
        | RuntimePresentableSurfaceEventKind::ClientReadAfterXdgGlobal
        | RuntimePresentableSurfaceEventKind::KernelWriteAfterXdgBindIntent
        | RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface
        | RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel
        | RuntimePresentableSurfaceEventKind::ConfigureReadObserved
        | RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued
        | RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent
        | RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure => {
            (event.serial as u64).max(1)
        }
        _ => event.seq,
    }
}

fn emit_runtime_presentable_surface_klog2_event(
    client: &WaylandClient,
    event: &RuntimePresentableSurfaceEvent,
) {
    let event_id = event.kind.klog2_event_id();
    if event.kind == RuntimePresentableSurfaceEventKind::PresentableSurfaceReady {
        let xdg_surface_id = runtime_presentable_xdg_surface_id(client, event);
        crate::trace::klog2::emit_wayland_window_ready(
            event.session_id,
            event.client_tag,
            event.surface_id,
            xdg_surface_id,
            event.object_id,
            event.serial,
            1,
        );
        #[cfg(feature = "verify-shell-ux")]
        emit_verify_shell_ux_surface_input_lineage(client, event.surface_id);
        return;
    }
    if runtime_presentable_surface_event_uses_wayland_edge(event.kind) {
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: event_id,
            session_id: event.session_id,
            client_id: event.client_tag,
            surface_id: event.surface_id,
            object_id: event.object_id,
            serial: event.serial,
            level: 1,
            flags: event.flags.min(u16::MAX as u32) as u16,
        });
        return;
    }
    emit_presentable_surface_wayland_client_edge(
        client,
        event_id,
        runtime_presentable_surface_process_resource_id(event).min(u32::MAX as u64) as u32,
        runtime_presentable_surface_process_aux(event),
    );
}

#[cfg(feature = "verify-shell-ux")]
fn emit_verify_shell_ux_surface_input_lineage(client: &WaylandClient, surface_id: u32) {
    let owner_pid = client.peer_pid;
    crate::trace::klog2::emit_focus_route_changed(surface_id, owner_pid);
    crate::trace::klog2::emit_input_event_routed(
        surface_id,
        owner_pid,
        abi::input::INPUT_KIND_KEY,
        0,
    );
}

fn runtime_presentable_xdg_surface_id(
    client: &WaylandClient,
    event: &RuntimePresentableSurfaceEvent,
) -> u32 {
    client
        .xdg_surfaces
        .iter()
        .find(|(_, xdg)| {
            xdg.toplevel_id == event.object_id
                && (event.surface_id == 0 || xdg.wl_surface_id == event.surface_id)
        })
        .map(|(xdg_surface_id, _)| *xdg_surface_id)
        .or_else(|| {
            client
                .xdg_surfaces
                .iter()
                .find(|(_, xdg)| event.surface_id != 0 && xdg.wl_surface_id == event.surface_id)
                .map(|(xdg_surface_id, _)| *xdg_surface_id)
        })
        .or_else(|| {
            (client.last_window_ready_wl_surface_id == event.surface_id
                && client.last_window_ready_toplevel_id == event.object_id)
                .then_some(client.last_window_ready_xdg_surface_id)
        })
        .unwrap_or(0)
}

impl WaylandClient {
    fn new(tag: u32, fd: i32, now_ms: u64, peer_pid: u32, peer_uid: u32, peer_gid: u32) -> Self {
        crate::trace::klog2::defer_artifact_stream_completion_until_ready();
        let mut objects = BTreeMap::new();
        objects.insert(1, ObjectRole::Display);
        let mut client = Self {
            tag,
            fd,
            channel: None,
            peer_pid,
            peer_uid,
            peer_gid,
            pid_hint: 0,
            state_hint: ProcStateV1::Unknown,
            app_id: [0; WAYLAND_APP_ID_MAX],
            app_id_len: 0,
            recv_buf: Vec::new(),
            pending_fds: VecDeque::new(),
            sendq: Vec::new(),
            #[cfg(not(feature = "mac-graphics-workload"))]
            keymaps: desktop_keymap::Pending::default(),
            #[cfg(feature = "mac-graphics-workload")]
            mac_seat: MacSeatState::new(),
            objects,
            resource_versions: BTreeMap::new(),
            registry_globals: BTreeMap::new(),
            display_session: crate::session::DisplaySession::new(wayland_display_session_id(tag)),
            surfaces: BTreeMap::new(),
            xdg_surfaces: BTreeMap::new(),
            toplevels: BTreeMap::new(),
            shm_pools: BTreeMap::new(),
            buffers: BTreeMap::new(),
            regions: BTreeMap::new(),
            positioners: BTreeMap::new(),
            popups: BTreeMap::new(),
            scale: DISPLAY_SCALE,
            scale_objects: BTreeMap::new(),
            text_inputs: BTreeMap::new(),
            preedit_ping: None,
            drag_request: None,
            data_sources: BTreeMap::new(),
            selection_request: None,
            pastes: VecDeque::new(),
            told_clipboard: None,
            next_server_object: 0xff00_0000,
            next_serial: 1,
            portal_events: 0,
            ime_events: 0,
            dbus_events: 0,
            commit_total: 0,
            first_attach_ms: 0,
            first_surface_ms: 0,
            first_xdg_surface_ms: 0,
            first_toplevel_ms: 0,
            first_configure_ms: 0,
            first_ack_ms: 0,
            first_commit_ms: 0,
            first_map_ms: 0,
            first_frame_ready_logged: false,
            pointer_focus: BTreeMap::new(),
            cursor_roles: Default::default(),
            subsurface_roles: Default::default(),
            composed_frames: Default::default(),
            cursor_request: None,
            deferred_frame_callbacks: alloc::collections::VecDeque::new(),
            first_registry_roundtrip_ms: 0,
            first_registry_bind_ms: 0,
            first_xdg_registry_bind_ms: 0,
            first_xdg_global_queued_ms: 0,
            first_xdg_global_flushed_ms: 0,
            xdg_global_pending_bytes: 0,
            xdg_global_queued_count: 0,
            xdg_global_flushed_count: 0,
            display_sync_callback_pending_bytes: 0,
            display_sync_callback_pending_object_id: 0,
            display_sync_callback_queued_count: 0,
            display_sync_callback_flushed_count: 0,
            xdg_configure_pending_bytes: 0,
            xdg_configure_pending_serial: 0,
            xdg_configure_pending_xdg_surface_id: 0,
            xdg_configure_pending_toplevel_id: 0,
            xdg_configure_queued_count: 0,
            xdg_configure_flushed_count: 0,
            xdg_client_request_after_global_flushed_count: 0,
            client_recv_attempt_count: 0,
            client_recv_pre_bind_attempt_count: 0,
            client_recv_eof_count: 0,
            client_recv_error_count: 0,
            last_recv_attempt_ms: 0,
            accepted_client_pre_registry_drive_count: 0,
            accepted_client_pre_registry_recv_attempt_count: 0,
            accepted_client_pre_registry_recv_success_count: 0,
            accepted_client_pre_registry_recv_eof_count: 0,
            accepted_client_pre_registry_recv_error_count: 0,
            accepted_client_pre_registry_recv_wouldblock_count: 0,
            accepted_client_pre_registry_parse_no_request_count: 0,
            client_recv_success_count: 0,
            client_recv_bytes_total: 0,
            client_recv_buf_before_last: 0,
            client_recv_buf_after_last: 0,
            client_recv_fd_count_total: 0,
            client_recv_pending_fd_last: 0,
            client_recv_pre_bind_success_count: 0,
            client_recv_wouldblock_pre_bind_count: 0,
            client_recv_post_xdg_bind_success_count: 0,
            client_recv_wouldblock_post_xdg_bind_count: 0,
            parse_complete_header_count: 0,
            parse_incomplete_frame_count: 0,
            parse_request_decoded_count: 0,
            parse_registry_bind_raw_count: 0,
            parse_unknown_object_opcode_count: 0,
            parse_pre_bind_complete_header_count: 0,
            parse_pre_bind_incomplete_frame_count: 0,
            parse_pre_bind_request_decoded_count: 0,
            parse_pre_bind_registry_bind_raw_count: 0,
            parse_pre_bind_unknown_object_opcode_count: 0,
            parse_post_xdg_bind_complete_header_count: 0,
            parse_post_xdg_bind_request_decoded_count: 0,
            parse_post_xdg_bind_unknown_object_opcode_count: 0,
            last_post_xdg_bind_request_object_id: 0,
            last_post_xdg_bind_request_opcode: 0,
            last_post_xdg_bind_request_role: ObjectRole::Unknown,
            last_post_xdg_bind_request_body_len: 0,
            registry_bind_decoded_count: 0,
            xdg_registry_bind_decoded_count: 0,
            registry_bind_accepted_count: 0,
            registry_bind_rejected_count: 0,
            xdg_registry_bind_attempt_count: 0,
            xdg_registry_bind_accepted_count: 0,
            xdg_registry_bind_rejected_count: 0,
            xdg_registry_bind_malformed_count: 0,
            xdg_get_xdg_surface_attempt_count: 0,
            xdg_get_xdg_surface_accepted_count: 0,
            xdg_get_xdg_surface_malformed_count: 0,
            xdg_get_toplevel_attempt_count: 0,
            xdg_get_toplevel_accepted_count: 0,
            xdg_get_toplevel_malformed_count: 0,
            window_ready_proof_count: 0,
            last_window_ready_wm_base_id: 0,
            last_window_ready_wl_surface_id: 0,
            last_window_ready_xdg_surface_id: 0,
            last_window_ready_toplevel_id: 0,
            last_window_ready_configured_serial: 0,
            last_window_ready_acked_serial: 0,
            last_window_ready_commit_sequence: 0,
            runtime_presentable_surface_events: VecDeque::new(),
            runtime_presentable_surface_next_seq: 1,
            runtime_presentable_surface_artifact_replay_next_snapshot_seq: 1,
            runtime_presentable_surface_closure_pending: None,
            runtime_presentable_surface_artifact_replay_blocked_start_seq: 0,
            runtime_presentable_surface_artifact_replay_blocked_end_seq: 0,
            runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq: 0,
            runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq: 0,
            connected_ms: now_ms,
            last_active_ms: now_ms,
            req_log_budget: WAYLAND_REQ_LOG_BUDGET,
            evt_log_budget: WAYLAND_EVT_LOG_BUDGET,
        };
        client.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::RuntimeObserved,
            0,
            0,
            0,
        );
        client.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::WaylandClientAttached,
            0,
            0,
            0,
        );
        client
    }

    fn inherit_resource_version(&mut self, parent: u32, child: u32) {
        let version = self.resource_versions.get(&parent).copied().unwrap_or(1);
        self.resource_versions.insert(child, version);
    }

    fn runtime_presentable_surface_wayland_endpoint_id(&self) -> u64 {
        if self.fd >= 0 { self.fd as u64 } else { 0 }
    }

    fn runtime_presentable_surface_event_recorded(
        &self,
        kind: RuntimePresentableSurfaceEventKind,
    ) -> bool {
        self.runtime_presentable_surface_events
            .iter()
            .any(|event| event.kind == kind)
    }

    pub(crate) fn record_presentable_surface_wl_compositor_bound_from_authority_object(
        &mut self,
        object_id: u32,
    ) -> bool {
        if object_id == 0
            || self.objects.get(&object_id) != Some(&ObjectRole::Compositor)
            || self.runtime_presentable_surface_event_recorded(
                RuntimePresentableSurfaceEventKind::WlCompositorBound,
            )
        {
            return false;
        }
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::WlCompositorBound,
            0,
            object_id,
            0,
        );
        true
    }

    fn record_presentable_surface_wl_compositor_bound_from_runtime_state(&mut self) -> bool {
        let Some(object_id) = self
            .objects
            .iter()
            .find_map(|(object_id, role)| (*role == ObjectRole::Compositor).then_some(*object_id))
        else {
            return false;
        };
        self.record_presentable_surface_wl_compositor_bound_from_authority_object(object_id)
    }

    pub(crate) fn record_runtime_presentable_surface_event(
        &mut self,
        kind: RuntimePresentableSurfaceEventKind,
        surface_id: u32,
        object_id: u32,
        serial: u32,
    ) {
        self.record_runtime_presentable_surface_event_with_flags(
            kind, surface_id, object_id, serial, 0,
        );
    }

    pub(crate) fn record_runtime_presentable_surface_event_with_flags(
        &mut self,
        kind: RuntimePresentableSurfaceEventKind,
        surface_id: u32,
        object_id: u32,
        serial: u32,
        flags: u32,
    ) {
        while self.runtime_presentable_surface_events.len()
            >= PRESENTABLE_SURFACE_RUNTIME_EVENT_RING_CAP
        {
            let _ = self.runtime_presentable_surface_events.pop_front();
        }
        let tgid = presentable_surface_wayland_client_tgid(self);
        let tid = if self.peer_pid != 0 {
            self.peer_pid
        } else {
            tgid
        };
        let session_id = self.display_session.id.raw();
        let event = RuntimePresentableSurfaceEvent {
            kind,
            client_tag: self.tag,
            tgid,
            tid,
            session_id,
            wayland_endpoint_id: self.runtime_presentable_surface_wayland_endpoint_id(),
            surface_id,
            object_id,
            serial,
            seq: self.runtime_presentable_surface_next_seq,
            flags,
        };
        self.runtime_presentable_surface_next_seq = self
            .runtime_presentable_surface_next_seq
            .saturating_add(1)
            .max(1);
        emit_runtime_presentable_surface_klog2_event(self, &event);
        self.runtime_presentable_surface_events.push_back(event);
        if kind == RuntimePresentableSurfaceEventKind::PresentableSurfaceReady
            && self.runtime_presentable_surface_primary_closure_sequence_complete()
        {
            let _ = self.publish_presentable_surface_closure_primary_artifact_stream_snapshot();
        } else if runtime_presentable_surface_event_requires_primary_artifact_publication(kind) {
            let _ = self.replay_runtime_presentable_surface_events_to_primary_artifact_stream();
        }
    }

    fn runtime_presentable_surface_ring_complete(&self) -> bool {
        self.runtime_presentable_surface_next_seq.saturating_sub(1)
            == self.runtime_presentable_surface_events.len() as u64
    }

    fn runtime_presentable_surface_primary_artifact_replay_pending(&self) -> bool {
        self.runtime_presentable_surface_ring_complete()
            && self.runtime_presentable_surface_next_seq.saturating_sub(1)
                >= self.runtime_presentable_surface_artifact_replay_next_snapshot_seq
    }

    fn runtime_presentable_surface_primary_artifact_replay_retained(&self) -> bool {
        if !self.runtime_presentable_surface_ring_complete() {
            return false;
        }
        if self.runtime_presentable_surface_artifact_replay_blocked_start_seq != 0 {
            return true;
        }
        let latest_seq = self.runtime_presentable_surface_next_seq.saturating_sub(1);
        if latest_seq < self.runtime_presentable_surface_artifact_replay_next_snapshot_seq {
            return false;
        }
        if !self.runtime_presentable_surface_primary_closure_sequence_complete()
            && self.runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq
                == self.runtime_presentable_surface_artifact_replay_next_snapshot_seq
            && self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq != 0
            && latest_seq
                <= self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq
        {
            return false;
        }
        true
    }

    fn runtime_presentable_surface_replay_shadow(&self) -> Self {
        let mut shadow = self.clone();
        shadow.fd = -1;
        shadow.recv_buf.clear();
        shadow.pending_fds.clear();
        shadow.pastes.clear();
        shadow.sendq.clear();
        #[cfg(not(feature = "mac-graphics-workload"))]
        { shadow.keymaps = desktop_keymap::Pending::default(); }
        shadow.registry_globals.clear();
        shadow.shm_pools.clear();
        for toplevel in shadow.toplevels.values_mut() {
            toplevel.window = None;
        }
        shadow
    }

    fn runtime_presentable_surface_primary_closure_sequence_complete(&self) -> bool {
        runtime_presentable_surface_primary_closure_required_edges()
            .iter()
            .all(|kind| self.runtime_presentable_surface_event_recorded(*kind))
    }

    fn runtime_presentable_surface_blocked_range_retains_required_prefix(
        &self,
        replay_start_seq: u64,
        blocked_end_seq: u64,
    ) -> bool {
        if replay_start_seq == 0 || blocked_end_seq < replay_start_seq {
            return false;
        }
        self.runtime_presentable_surface_events.iter().any(|event| {
            event.seq >= replay_start_seq
                && event.seq <= blocked_end_seq
                && runtime_presentable_surface_event_is_primary_closure_required(event.kind)
        })
    }

    fn runtime_presentable_surface_primary_required_prefix_replay_start_seq(
        &self,
        replay_start_seq: u64,
    ) -> u64 {
        if self.runtime_presentable_surface_primary_closure_sequence_complete() {
            return replay_start_seq;
        }

        let required_edges = runtime_presentable_surface_primary_closure_required_edges();
        let mut required_index = 0usize;
        let mut prefix_start_seq = 0u64;
        for event in self.runtime_presentable_surface_events.iter() {
            if required_index >= required_edges.len() {
                break;
            }
            if event.kind != required_edges[required_index] {
                continue;
            }
            if prefix_start_seq == 0 {
                prefix_start_seq = event.seq.max(1);
            }
            required_index = required_index.saturating_add(1);
        }
        if prefix_start_seq == 0 {
            replay_start_seq
        } else {
            replay_start_seq.min(prefix_start_seq)
        }
    }

    fn publish_presentable_surface_closure_primary_artifact_stream_snapshot(
        &mut self,
    ) -> crate::trace::klog2::PresentableSurfaceArtifactPublication {
        if !self.runtime_presentable_surface_ring_complete()
            || !self.runtime_presentable_surface_primary_closure_sequence_complete()
        {
            return crate::trace::klog2::PresentableSurfaceArtifactPublication::default();
        }

        let mut pending = self.runtime_presentable_surface_closure_pending.take();
        let (published_through, publication) =
            crate::trace::klog2::drive_presentable_surface_closure_publication(
                &mut pending,
                self.runtime_presentable_surface_next_seq.saturating_sub(1),
                self.runtime_presentable_surface_artifact_replay_next_snapshot_seq,
                crate::trace::klog2::presentable_surface_artifact_snapshot_ready(),
                || {
                    let mut emitted = 0usize;
                    crate::trace::klog2::emit_display_session_created(
                        self.display_session.id.raw().max(1),
                    );
                    emitted = emitted.saturating_add(1);
                    #[cfg(feature = "verify-shell-ux")]
                    {
                        emit_verify_shell_ux_klog2_markers();
                        emitted = emitted.saturating_add(8);
                    }

                    let mut idx = 0usize;
                    while idx < self.runtime_presentable_surface_events.len() {
                        let Some(event) = self.runtime_presentable_surface_events.get(idx).copied()
                        else {
                            break;
                        };
                        emit_runtime_presentable_surface_klog2_event(self, &event);
                        emitted = emitted.saturating_add(1);
                        if self.runtime_presentable_surface_replay_first_frame_ready(event) {
                            emitted = emitted.saturating_add(1);
                        }
                        idx = idx.saturating_add(1);
                    }

                    emitted
                },
                |snapshot| {
                    match snapshot {
                Some(snapshot) => {
                    crate::trace::klog2::resume_presentable_surface_artifact_stream_snapshot(snapshot)
                }
                None => crate::trace::klog2::publish_presentable_surface_runtime_artifact_stream_snapshot(),
            }
                },
            );
        self.runtime_presentable_surface_closure_pending = pending;
        if let Some(latest_seq) = published_through {
            // Publication transfers these bytes to transport custody; terminal
            // closure still requires the matching host ACK and guest cursor.
            crate::trace::klog2::allow_artifact_stream_completion();
            self.runtime_presentable_surface_artifact_replay_blocked_start_seq = 0;
            self.runtime_presentable_surface_artifact_replay_blocked_end_seq = 0;
            self.runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq = 0;
            self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq = 0;
            self.runtime_presentable_surface_artifact_replay_next_snapshot_seq =
                latest_seq.saturating_add(1).max(1);
        } else if let Some((latest_seq, _)) = self.runtime_presentable_surface_closure_pending {
            self.runtime_presentable_surface_artifact_replay_blocked_start_seq =
                self.runtime_presentable_surface_artifact_replay_next_snapshot_seq;
            self.runtime_presentable_surface_artifact_replay_blocked_end_seq = latest_seq;
        }
        publication
    }

    fn replay_runtime_presentable_surface_events_to_primary_artifact_stream(&mut self) -> usize {
        if !self.runtime_presentable_surface_ring_complete() {
            return 0;
        }

        crate::trace::klog2::defer_artifact_stream_completion_until_ready();
        let latest_seq = self.runtime_presentable_surface_next_seq.saturating_sub(1);
        let replay_start_seq = self.runtime_presentable_surface_artifact_replay_next_snapshot_seq;
        if latest_seq < replay_start_seq {
            return 0;
        }
        let blocked_end_seq = if self.runtime_presentable_surface_artifact_replay_blocked_start_seq
            == replay_start_seq
        {
            self.runtime_presentable_surface_artifact_replay_blocked_end_seq
        } else {
            0
        };
        let blocked_range_retains_required_prefix = self
            .runtime_presentable_surface_blocked_range_retains_required_prefix(
                replay_start_seq,
                blocked_end_seq,
            );
        let emit_start_seq = if blocked_range_retains_required_prefix {
            replay_start_seq
        } else {
            replay_start_seq.max(blocked_end_seq.saturating_add(1))
        };
        let emit_start_seq = self
            .runtime_presentable_surface_primary_required_prefix_replay_start_seq(emit_start_seq);
        if latest_seq < emit_start_seq {
            return 0;
        }
        let closure_publication_required = self
            .runtime_presentable_surface_primary_closure_sequence_complete()
            && self.runtime_presentable_surface_events.iter().any(|event| {
                event.seq >= emit_start_seq
                    && event.kind == RuntimePresentableSurfaceEventKind::PresentableSurfaceReady
            });
        if closure_publication_required {
            return self
                .publish_presentable_surface_closure_primary_artifact_stream_snapshot()
                .emitted;
        }
        let key_publication_min_seq = if !self
            .runtime_presentable_surface_primary_closure_sequence_complete()
            && self.runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq
                == emit_start_seq
            && self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq != 0
        {
            self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq
                .saturating_add(1)
        } else {
            emit_start_seq
        };
        if self.runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq
            == emit_start_seq
            && self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq != 0
            && latest_seq
                <= self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq
        {
            return 0;
        }
        if latest_seq < key_publication_min_seq {
            return 0;
        }
        let key_publication_required =
            self.runtime_presentable_surface_events.iter().any(|event| {
                event.seq >= key_publication_min_seq
                    && runtime_presentable_surface_event_requires_primary_artifact_publication(
                        event.kind,
                    )
            });
        if !key_publication_required {
            return 0;
        }
        // This replay re-emits its whole sequence and can publish it only by
        // freezing a snapshot. While none can be frozen (every frozen slot held
        // for the host ACK, or the stream invalidated or completed), repeating
        // it every pass only fills the active chunk until rotation overwrites
        // unacknowledged proof. Wait for a slot as the closure path does,
        // emitting nothing and leaving every replay cursor where it is.
        if !crate::trace::klog2::presentable_surface_artifact_snapshot_ready() {
            return 0;
        }

        let mut emitted = 0usize;
        crate::trace::klog2::emit_display_session_created(self.display_session.id.raw().max(1));
        emitted = emitted.saturating_add(1);
        #[cfg(feature = "verify-shell-ux")]
        {
            emit_verify_shell_ux_klog2_markers();
            emitted = emitted.saturating_add(8);
        }
        let mut idx = 0usize;
        while idx < self.runtime_presentable_surface_events.len() {
            let Some(event) = self.runtime_presentable_surface_events.get(idx).copied() else {
                break;
            };
            if event.seq >= emit_start_seq {
                emit_runtime_presentable_surface_klog2_event(self, &event);
                emitted = emitted.saturating_add(1);
                if self.runtime_presentable_surface_replay_first_frame_ready(event) {
                    emitted = emitted.saturating_add(1);
                }
            }
            idx = idx.saturating_add(1);
        }
        if emitted == 0 {
            return emitted;
        }
        crate::trace::klog2::request_artifact_stream_snapshot_freeze();
        let publication =
            crate::trace::klog2::publish_presentable_surface_runtime_artifact_stream_snapshot();
        emitted = emitted.saturating_add(publication.emitted);
        let accepted = publication.required_snapshot_published && publication.accepted();
        if !accepted {
            if publication.invalidated {
                self.runtime_presentable_surface_artifact_replay_blocked_start_seq = emit_start_seq;
                self.runtime_presentable_surface_artifact_replay_blocked_end_seq = latest_seq;
            } else {
                self.runtime_presentable_surface_artifact_replay_blocked_start_seq = emit_start_seq;
                self.runtime_presentable_surface_artifact_replay_blocked_end_seq = latest_seq;
            }
            return emitted;
        }
        self.runtime_presentable_surface_artifact_replay_blocked_start_seq = 0;
        self.runtime_presentable_surface_artifact_replay_blocked_end_seq = 0;
        self.runtime_presentable_surface_artifact_replay_accepted_prefix_start_seq = emit_start_seq;
        self.runtime_presentable_surface_artifact_replay_accepted_prefix_end_seq = latest_seq;
        self.runtime_presentable_surface_artifact_replay_next_snapshot_seq =
            if self.runtime_presentable_surface_primary_closure_sequence_complete() {
                latest_seq.saturating_add(1).max(1)
            } else {
                emit_start_seq
            };
        emitted
    }

    fn runtime_presentable_surface_replay_first_frame_ready(
        &self,
        event: RuntimePresentableSurfaceEvent,
    ) -> bool {
        if event.kind != RuntimePresentableSurfaceEventKind::PresentableSurfaceReady {
            return false;
        }
        if !self.runtime_presentable_surface_has_first_frame(event) {
            return false;
        }
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::FirstFrameReady,
            session_id: event.session_id,
            client_id: event.client_tag,
            surface_id: event.surface_id,
            object_id: event.object_id,
            serial: event.serial,
            level: 1,
            flags: 0,
        });
        true
    }

    fn runtime_presentable_surface_has_first_frame(
        &self,
        event: RuntimePresentableSurfaceEvent,
    ) -> bool {
        if event.surface_id == 0 || event.object_id == 0 || !self.first_frame_ready_logged {
            return false;
        }
        let Some(surface) = self.surfaces.get(&event.surface_id) else {
            return false;
        };
        if !surface.mapped || !surface.has_current_buffer || surface.current_buffer == 0 {
            return false;
        }
        let Some(xdg_surface_id) = self
            .xdg_surfaces
            .iter()
            .find(|(_, xdg)| {
                xdg.wl_surface_id == event.surface_id && xdg.toplevel_id == event.object_id
            })
            .map(|(xdg_surface_id, _)| *xdg_surface_id)
        else {
            return false;
        };
        let Some(xdg) = self.xdg_surfaces.get(&xdg_surface_id) else {
            return false;
        };
        if !xdg.mapped_ready {
            return false;
        }
        self.buffers
            .get(&surface.current_buffer)
            .map(|buffer| buffer.width > 0 && buffer.height > 0 && !buffer.destroyed)
            .unwrap_or(false)
    }

    fn record_runtime_presentable_surface_writer_candidate_selected(&mut self, selected_tid: u32) {
        if selected_tid == 0 {
            return;
        }
        if self.runtime_presentable_surface_events.iter().any(|event| {
            event.kind == RuntimePresentableSurfaceEventKind::WriterCandidateSelected
                && event.object_id == selected_tid
        }) {
            return;
        }
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::WriterCandidateSelected,
            0,
            selected_tid,
            0,
        );
    }

    fn next_serial(&mut self) -> u32 {
        let serial = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        serial
    }

    fn set_app_id(&mut self, app_id: &str) {
        self.app_id = [0; WAYLAND_APP_ID_MAX];
        let bytes = app_id.as_bytes();
        let take = min(bytes.len(), self.app_id.len());
        self.app_id[..take].copy_from_slice(&bytes[..take]);
        self.app_id_len = take as u8;
    }

    fn app_id_label(&self) -> &str {
        let len = min(self.app_id_len as usize, self.app_id.len());
        core::str::from_utf8(&self.app_id[..len]).unwrap_or("")
    }

    pub(crate) fn record_phase_attach_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_attach_ms, now_ms)
    }

    pub(crate) fn record_phase_surface_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_surface_ms, now_ms)
    }

    pub(crate) fn record_phase_xdg_surface_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_xdg_surface_ms, now_ms)
    }

    pub(crate) fn record_phase_toplevel_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_toplevel_ms, now_ms)
    }

    pub(crate) fn record_phase_configure_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_configure_ms, now_ms)
    }

    pub(crate) fn record_phase_ack_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_ack_ms, now_ms)
    }

    pub(crate) fn record_phase_commit_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_commit_ms, now_ms)
    }

    pub(crate) fn record_phase_map_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_map_ms, now_ms)
    }

    pub(crate) fn record_registry_roundtrip_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_registry_roundtrip_ms, now_ms)
    }

    pub(crate) fn record_registry_bind_ms(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.first_registry_bind_ms, now_ms)
    }

    fn should_log_client_debug_count(count: u32) -> bool {
        count <= 4 || count.is_power_of_two()
    }

    pub(crate) fn note_client_recv_attempt(&mut self, now_ms: u64, pre_bind: bool) -> bool {
        self.client_recv_attempt_count = self.client_recv_attempt_count.saturating_add(1);
        if pre_bind {
            self.client_recv_pre_bind_attempt_count =
                self.client_recv_pre_bind_attempt_count.saturating_add(1);
        }
        self.last_recv_attempt_ms = first_seen_mark(now_ms);
        Self::should_log_client_debug_count(self.client_recv_attempt_count)
    }

    pub(crate) fn note_client_recv_eof(&mut self) -> bool {
        self.client_recv_eof_count = self.client_recv_eof_count.saturating_add(1);
        Self::should_log_client_debug_count(self.client_recv_eof_count)
    }

    pub(crate) fn note_client_recv_error(&mut self) -> bool {
        self.client_recv_error_count = self.client_recv_error_count.saturating_add(1);
        Self::should_log_client_debug_count(self.client_recv_error_count)
    }

    pub(crate) fn note_client_recv_success(
        &mut self,
        read: usize,
        recv_buf_before: usize,
        recv_buf_after: usize,
        recv_fd_count: usize,
        pre_bind: bool,
        post_xdg_bind: bool,
    ) -> bool {
        self.client_recv_success_count = self.client_recv_success_count.saturating_add(1);
        if pre_bind {
            self.client_recv_pre_bind_success_count =
                self.client_recv_pre_bind_success_count.saturating_add(1);
        }
        if post_xdg_bind {
            self.client_recv_post_xdg_bind_success_count = self
                .client_recv_post_xdg_bind_success_count
                .saturating_add(1);
        }
        self.client_recv_bytes_total = self.client_recv_bytes_total.saturating_add(read as u64);
        self.client_recv_buf_before_last = recv_buf_before.min(u32::MAX as usize) as u32;
        self.client_recv_buf_after_last = recv_buf_after.min(u32::MAX as usize) as u32;
        self.client_recv_fd_count_total = self
            .client_recv_fd_count_total
            .saturating_add(recv_fd_count.min(u32::MAX as usize) as u32);
        self.client_recv_pending_fd_last = self.pending_fds.len().min(u32::MAX as usize) as u32;
        Self::should_log_client_debug_count(self.client_recv_success_count)
    }

    pub(crate) fn note_client_recv_wouldblock_pre_bind(&mut self) -> bool {
        self.client_recv_wouldblock_pre_bind_count =
            self.client_recv_wouldblock_pre_bind_count.saturating_add(1);
        Self::should_log_client_debug_count(self.client_recv_wouldblock_pre_bind_count)
    }

    pub(crate) fn client_pre_bind_trace_active(&self) -> bool {
        self.accepted_client_pre_registry_trace_active()
            || (self.registry_bind_decoded_count == 0
                && (self.first_registry_roundtrip_ms != 0 || self.first_xdg_global_flushed_ms != 0))
    }

    pub(crate) fn accepted_client_pre_registry_trace_active(&self) -> bool {
        self.first_attach_ms != 0
            && self.parse_request_decoded_count == 0
            && self.registry_bind_decoded_count == 0
            && self.registry_bind_accepted_count == 0
            && self.first_registry_roundtrip_ms == 0
    }

    pub(crate) fn note_accepted_client_pre_registry_drive(&mut self) -> bool {
        self.accepted_client_pre_registry_drive_count = self
            .accepted_client_pre_registry_drive_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.accepted_client_pre_registry_drive_count)
    }

    pub(crate) fn note_accepted_client_pre_registry_recv_attempt(&mut self) -> bool {
        self.accepted_client_pre_registry_recv_attempt_count = self
            .accepted_client_pre_registry_recv_attempt_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.accepted_client_pre_registry_recv_attempt_count)
    }

    pub(crate) fn note_accepted_client_pre_registry_recv_success(&mut self) -> bool {
        self.accepted_client_pre_registry_recv_success_count = self
            .accepted_client_pre_registry_recv_success_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.accepted_client_pre_registry_recv_success_count)
    }

    pub(crate) fn note_accepted_client_pre_registry_recv_eof(&mut self) -> bool {
        self.accepted_client_pre_registry_recv_eof_count = self
            .accepted_client_pre_registry_recv_eof_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.accepted_client_pre_registry_recv_eof_count)
    }

    pub(crate) fn note_accepted_client_pre_registry_recv_error(&mut self) -> bool {
        self.accepted_client_pre_registry_recv_error_count = self
            .accepted_client_pre_registry_recv_error_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.accepted_client_pre_registry_recv_error_count)
    }

    pub(crate) fn note_accepted_client_pre_registry_recv_wouldblock(&mut self) -> bool {
        self.accepted_client_pre_registry_recv_wouldblock_count = self
            .accepted_client_pre_registry_recv_wouldblock_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.accepted_client_pre_registry_recv_wouldblock_count)
    }

    pub(crate) fn note_accepted_client_pre_registry_parse_no_request(&mut self) -> bool {
        self.accepted_client_pre_registry_parse_no_request_count = self
            .accepted_client_pre_registry_parse_no_request_count
            .saturating_add(1);
        Self::should_log_client_debug_count(
            self.accepted_client_pre_registry_parse_no_request_count,
        )
    }

    pub(crate) fn client_post_xdg_bind_trace_active(&self) -> bool {
        self.xdg_registry_bind_accepted_count != 0 && self.xdg_get_xdg_surface_attempt_count == 0
    }

    pub(crate) fn note_client_recv_wouldblock_post_xdg_bind(&mut self) -> bool {
        self.client_recv_wouldblock_post_xdg_bind_count = self
            .client_recv_wouldblock_post_xdg_bind_count
            .saturating_add(1);
        Self::should_log_client_debug_count(self.client_recv_wouldblock_post_xdg_bind_count)
    }

    pub(crate) fn note_parse_complete_header(
        &mut self,
        pre_bind: bool,
        post_xdg_bind: bool,
    ) -> bool {
        self.parse_complete_header_count = self.parse_complete_header_count.saturating_add(1);
        if pre_bind {
            self.parse_pre_bind_complete_header_count =
                self.parse_pre_bind_complete_header_count.saturating_add(1);
        }
        if post_xdg_bind {
            self.parse_post_xdg_bind_complete_header_count = self
                .parse_post_xdg_bind_complete_header_count
                .saturating_add(1);
        }
        Self::should_log_client_debug_count(self.parse_complete_header_count)
    }

    pub(crate) fn note_parse_incomplete_frame(&mut self, pre_bind: bool) -> bool {
        self.parse_incomplete_frame_count = self.parse_incomplete_frame_count.saturating_add(1);
        if pre_bind {
            self.parse_pre_bind_incomplete_frame_count =
                self.parse_pre_bind_incomplete_frame_count.saturating_add(1);
        }
        Self::should_log_client_debug_count(self.parse_incomplete_frame_count)
    }

    pub(crate) fn note_parse_request_decoded(
        &mut self,
        pre_bind: bool,
        post_xdg_bind: bool,
    ) -> bool {
        self.parse_request_decoded_count = self.parse_request_decoded_count.saturating_add(1);
        if pre_bind {
            self.parse_pre_bind_request_decoded_count =
                self.parse_pre_bind_request_decoded_count.saturating_add(1);
        }
        if post_xdg_bind {
            self.parse_post_xdg_bind_request_decoded_count = self
                .parse_post_xdg_bind_request_decoded_count
                .saturating_add(1);
        }
        Self::should_log_client_debug_count(self.parse_request_decoded_count)
    }

    pub(crate) fn note_post_xdg_bind_request_decoded(
        &mut self,
        object_id: u32,
        role: ObjectRole,
        opcode: u16,
        body_len: usize,
    ) {
        self.last_post_xdg_bind_request_object_id = object_id;
        self.last_post_xdg_bind_request_role = role;
        self.last_post_xdg_bind_request_opcode = opcode;
        self.last_post_xdg_bind_request_body_len = body_len.min(u32::MAX as usize) as u32;
    }

    pub(crate) fn note_parse_registry_bind_raw(&mut self, pre_bind: bool) -> bool {
        self.parse_registry_bind_raw_count = self.parse_registry_bind_raw_count.saturating_add(1);
        if pre_bind {
            self.parse_pre_bind_registry_bind_raw_count = self
                .parse_pre_bind_registry_bind_raw_count
                .saturating_add(1);
        }
        Self::should_log_client_debug_count(self.parse_registry_bind_raw_count)
    }

    pub(crate) fn note_parse_unknown_object_opcode(
        &mut self,
        pre_bind: bool,
        post_xdg_bind: bool,
    ) -> bool {
        self.parse_unknown_object_opcode_count =
            self.parse_unknown_object_opcode_count.saturating_add(1);
        if pre_bind {
            self.parse_pre_bind_unknown_object_opcode_count = self
                .parse_pre_bind_unknown_object_opcode_count
                .saturating_add(1);
        }
        if post_xdg_bind {
            self.parse_post_xdg_bind_unknown_object_opcode_count = self
                .parse_post_xdg_bind_unknown_object_opcode_count
                .saturating_add(1);
        }
        Self::should_log_client_debug_count(self.parse_unknown_object_opcode_count)
    }

    pub(crate) fn note_registry_bind_decoded(&mut self, interface: &str) {
        self.registry_bind_decoded_count = self.registry_bind_decoded_count.saturating_add(1);
        if interface == WAYLAND_IFACE_XDG_WM_BASE || interface == WAYLAND_IFACE_ZXDG_SHELL_V6 {
            self.xdg_registry_bind_decoded_count =
                self.xdg_registry_bind_decoded_count.saturating_add(1);
        }
    }

    pub(crate) fn record_registry_bind_accepted(
        &mut self,
        now_ms: u64,
        role: ObjectRole,
        interface: &str,
        object_id: u32,
    ) -> bool {
        self.registry_bind_accepted_count = self.registry_bind_accepted_count.saturating_add(1);
        let first_generic = self.record_registry_bind_ms(now_ms);
        if role == ObjectRole::Compositor && interface == WAYLAND_IFACE_COMPOSITOR {
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::WlCompositorBound,
                0,
                object_id,
                0,
            );
        }
        if role == ObjectRole::XdgWmBase
            && (interface == WAYLAND_IFACE_XDG_WM_BASE || interface == WAYLAND_IFACE_ZXDG_SHELL_V6)
        {
            let _ = set_first_seen_ms(&mut self.first_xdg_registry_bind_ms, now_ms);
            self.xdg_registry_bind_accepted_count =
                self.xdg_registry_bind_accepted_count.saturating_add(1);
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::KernelWriteAfterXdgBindIntent,
                0,
                object_id,
                0,
            );
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::ServerDecodedXdgWmBaseBind,
                0,
                object_id,
                0,
            );
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::XdgWmBaseBound,
                0,
                object_id,
                0,
            );
        }
        first_generic
    }

    pub(crate) fn record_registry_bind_rejected(&mut self, interface: &str) {
        self.registry_bind_rejected_count = self.registry_bind_rejected_count.saturating_add(1);
        if interface == WAYLAND_IFACE_XDG_WM_BASE || interface == WAYLAND_IFACE_ZXDG_SHELL_V6 {
            self.xdg_registry_bind_rejected_count =
                self.xdg_registry_bind_rejected_count.saturating_add(1);
        }
    }

    pub(crate) fn note_xdg_global_queued(&mut self, now_ms: u64, q_after: usize) -> u32 {
        let _ = set_first_seen_ms(&mut self.first_xdg_global_queued_ms, now_ms);
        self.xdg_global_queued_count = self.xdg_global_queued_count.saturating_add(1);
        let pending_threshold = q_after.min(u32::MAX as usize) as u32;
        self.xdg_global_pending_bytes = self.xdg_global_pending_bytes.max(pending_threshold);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::XdgGlobalQueued,
            0,
            0,
            0,
        );
        self.xdg_global_pending_bytes
    }

    pub(crate) fn record_registry_global_advertised(
        &mut self,
        name: u32,
        interface: &str,
        version: u32,
        pending_end: usize,
    ) {
        self.registry_globals.insert(
            name,
            AdvertisedGlobal {
                name,
                interface: String::from(interface),
                version,
                flushed: false,
                pending_end,
            },
        );
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::RegistrySeen,
            0,
            name,
            0,
        );
        if interface == WAYLAND_IFACE_COMPOSITOR {
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::WlCompositorAdvertised,
                0,
                name,
                version,
            );
        } else if interface == WAYLAND_IFACE_XDG_WM_BASE || interface == WAYLAND_IFACE_ZXDG_SHELL_V6
        {
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::XdgWmBaseAdvertised,
                0,
                name,
                version,
            );
        }
    }

    pub(crate) fn note_xdg_global_flush_progress(
        &mut self,
        now_ms: u64,
        wrote: usize,
    ) -> Option<(u32, u32)> {
        if wrote == 0 {
            return None;
        }
        for global in self.registry_globals.values_mut() {
            if global.flushed {
                continue;
            }
            if wrote >= global.pending_end {
                global.flushed = true;
                global.pending_end = 0;
            } else {
                global.pending_end = global.pending_end.saturating_sub(wrote);
            }
        }
        if self.xdg_global_pending_bytes == 0 {
            return None;
        }
        let before = self.xdg_global_pending_bytes;
        let drained = min(before as usize, wrote) as u32;
        self.xdg_global_pending_bytes = self.xdg_global_pending_bytes.saturating_sub(drained);
        if before != 0 && self.xdg_global_pending_bytes == 0 {
            let _ = set_first_seen_ms(&mut self.first_xdg_global_flushed_ms, now_ms);
            self.xdg_global_flushed_count = self.xdg_global_flushed_count.saturating_add(1);
            self.record_runtime_presentable_surface_event(
                RuntimePresentableSurfaceEventKind::XdgGlobalFlushed,
                0,
                0,
                0,
            );
            Some((before, self.xdg_global_pending_bytes))
        } else {
            None
        }
    }

    pub(crate) fn note_display_sync_callback_queued(
        &mut self,
        callback_id: u32,
        q_after: usize,
    ) -> (u32, bool) {
        self.display_sync_callback_queued_count =
            self.display_sync_callback_queued_count.saturating_add(1);
        self.display_sync_callback_pending_object_id = callback_id;
        let pending_threshold = q_after.min(u32::MAX as usize) as u32;
        self.display_sync_callback_pending_bytes = self
            .display_sync_callback_pending_bytes
            .max(pending_threshold);
        (
            self.display_sync_callback_pending_bytes,
            Self::should_log_client_debug_count(self.display_sync_callback_queued_count),
        )
    }

    pub(crate) fn note_display_sync_callback_flush_progress(
        &mut self,
        wrote: usize,
    ) -> Option<(u32, u32, u32, u32)> {
        if wrote == 0 || self.display_sync_callback_pending_bytes == 0 {
            return None;
        }
        let callback_id = self.display_sync_callback_pending_object_id;
        let before = self.display_sync_callback_pending_bytes;
        let drained = min(before as usize, wrote) as u32;
        self.display_sync_callback_pending_bytes = self
            .display_sync_callback_pending_bytes
            .saturating_sub(drained);
        if before != 0 && self.display_sync_callback_pending_bytes == 0 {
            self.display_sync_callback_flushed_count =
                self.display_sync_callback_flushed_count.saturating_add(1);
            if Self::should_log_client_debug_count(self.display_sync_callback_flushed_count) {
                Some((
                    callback_id,
                    before,
                    self.display_sync_callback_pending_bytes,
                    self.display_sync_callback_flushed_count,
                ))
            } else {
                None
            }
        } else {
            None
        }
    }

    pub(crate) fn note_xdg_configure_queued(
        &mut self,
        serial: u32,
        xdg_surface_id: u32,
        toplevel_id: u32,
        q_after: usize,
    ) -> (u32, bool) {
        self.xdg_configure_queued_count = self.xdg_configure_queued_count.saturating_add(1);
        self.xdg_configure_pending_serial = serial;
        self.xdg_configure_pending_xdg_surface_id = xdg_surface_id;
        self.xdg_configure_pending_toplevel_id = toplevel_id;
        let pending_threshold = q_after.min(u32::MAX as usize) as u32;
        self.xdg_configure_pending_bytes = self.xdg_configure_pending_bytes.max(pending_threshold);
        (
            self.xdg_configure_pending_bytes,
            Self::should_log_client_debug_count(self.xdg_configure_queued_count),
        )
    }

    pub(crate) fn note_xdg_configure_flush_progress(
        &mut self,
        wrote: usize,
    ) -> Option<(u32, u32, u32, u32, u32, u32, u32)> {
        if wrote == 0 || self.xdg_configure_pending_bytes == 0 {
            return None;
        }
        let serial = self.xdg_configure_pending_serial;
        let xdg_surface_id = self.xdg_configure_pending_xdg_surface_id;
        let toplevel_id = self.xdg_configure_pending_toplevel_id;
        let before = self.xdg_configure_pending_bytes;
        let drained = min(before as usize, wrote) as u32;
        self.xdg_configure_pending_bytes = self.xdg_configure_pending_bytes.saturating_sub(drained);
        if before != 0 && self.xdg_configure_pending_bytes == 0 {
            self.xdg_configure_flushed_count = self.xdg_configure_flushed_count.saturating_add(1);
            if Self::should_log_client_debug_count(self.xdg_configure_flushed_count) {
                Some((
                    serial,
                    xdg_surface_id,
                    toplevel_id,
                    before,
                    self.xdg_configure_pending_bytes,
                    self.xdg_configure_flushed_count,
                    self.xdg_configure_queued_count,
                ))
            } else {
                None
            }
        } else {
            None
        }
    }

    pub(crate) fn note_client_request_after_xdg_global_flushed(&mut self) -> u32 {
        self.xdg_client_request_after_global_flushed_count = self
            .xdg_client_request_after_global_flushed_count
            .saturating_add(1);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::ClientReadAfterXdgGlobal,
            0,
            0,
            0,
        );
        self.xdg_client_request_after_global_flushed_count
    }

    pub(crate) fn note_xdg_registry_bind_attempt(&mut self, object_id: u32, global_name: u32) {
        self.xdg_registry_bind_attempt_count =
            self.xdg_registry_bind_attempt_count.saturating_add(1);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::XdgRegistryBindIntentObserved,
            0,
            object_id,
            global_name,
        );
    }

    pub(crate) fn note_xdg_registry_bind_malformed(&mut self) {
        self.xdg_registry_bind_malformed_count =
            self.xdg_registry_bind_malformed_count.saturating_add(1);
    }

    pub(crate) fn note_xdg_get_xdg_surface_attempt(&mut self, wl_surface_id: u32, object_id: u32) {
        self.xdg_get_xdg_surface_attempt_count =
            self.xdg_get_xdg_surface_attempt_count.saturating_add(1);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved,
            wl_surface_id,
            object_id,
            0,
        );
    }

    pub(crate) fn note_xdg_get_xdg_surface_accepted(&mut self, wl_surface_id: u32, object_id: u32) {
        self.xdg_get_xdg_surface_accepted_count =
            self.xdg_get_xdg_surface_accepted_count.saturating_add(1);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface,
            wl_surface_id,
            object_id,
            0,
        );
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface,
            wl_surface_id,
            object_id,
            0,
        );
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::XdgSurfaceCreated,
            wl_surface_id,
            object_id,
            0,
        );
    }

    pub(crate) fn note_xdg_get_xdg_surface_malformed(&mut self) {
        self.xdg_get_xdg_surface_malformed_count =
            self.xdg_get_xdg_surface_malformed_count.saturating_add(1);
    }

    pub(crate) fn note_xdg_get_toplevel_attempt(&mut self, xdg_surface_id: u32, object_id: u32) {
        self.xdg_get_toplevel_attempt_count = self.xdg_get_toplevel_attempt_count.saturating_add(1);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved,
            xdg_surface_id,
            object_id,
            0,
        );
    }

    pub(crate) fn note_xdg_get_toplevel_accepted(
        &mut self,
        wl_surface_id: u32,
        xdg_surface_id: u32,
        object_id: u32,
    ) {
        self.xdg_get_toplevel_accepted_count =
            self.xdg_get_toplevel_accepted_count.saturating_add(1);
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel,
            xdg_surface_id,
            object_id,
            0,
        );
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel,
            wl_surface_id,
            object_id,
            xdg_surface_id,
        );
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::XdgToplevelCreated,
            wl_surface_id,
            object_id,
            xdg_surface_id,
        );
    }

    pub(crate) fn note_xdg_get_toplevel_malformed(&mut self) {
        self.xdg_get_toplevel_malformed_count =
            self.xdg_get_toplevel_malformed_count.saturating_add(1);
    }

    pub(crate) fn note_window_ready_proof(&mut self, proof: WaylandWindowReadyProof) -> u32 {
        self.window_ready_proof_count = self.window_ready_proof_count.saturating_add(1);
        self.last_window_ready_wm_base_id = proof.wm_base_id;
        self.last_window_ready_wl_surface_id = proof.wl_surface_id;
        self.last_window_ready_xdg_surface_id = proof.xdg_surface_id;
        self.last_window_ready_toplevel_id = proof.toplevel_id;
        self.last_window_ready_configured_serial = proof.configured_serial;
        self.last_window_ready_acked_serial = proof.acked_serial;
        self.last_window_ready_commit_sequence = proof.commit_sequence;
        let _ = self.record_presentable_surface_wl_compositor_bound_from_runtime_state();
        self.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::PresentableSurfaceReady,
            proof.wl_surface_id,
            proof.toplevel_id,
            proof.acked_serial,
        );
        self.window_ready_proof_count
    }

    fn refresh_phase_telemetry_from_state(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        if !self.surfaces.is_empty() {
            changed |= self.record_phase_surface_ms(now_ms);
        }
        let saw_attach = self.surfaces.values().any(|surface| {
            surface.pending_has_attach
                || surface.pending_buffer != 0
                || surface.has_current_buffer
                || surface.current_buffer != 0
                || surface.commit_count != 0
        });
        if saw_attach {
            changed |= self.record_phase_attach_ms(now_ms);
        }
        if !self.xdg_surfaces.is_empty() {
            changed |= self.record_phase_xdg_surface_ms(now_ms);
        }
        if !self.toplevels.is_empty() {
            changed |= self.record_phase_toplevel_ms(now_ms);
        }
        let saw_configure = self
            .xdg_surfaces
            .values()
            .any(|xdg| xdg.initial_configure_sent || xdg.configured_serial != 0 || xdg.configured);
        if saw_configure {
            changed |= self.record_phase_configure_ms(now_ms);
        }
        if self.xdg_surfaces.values().any(|xdg| xdg.acked_serial != 0) {
            changed |= self.record_phase_ack_ms(now_ms);
        }
        if self.commit_total != 0
            || self
                .surfaces
                .values()
                .any(|surface| surface.commit_count != 0)
        {
            changed |= self.record_phase_commit_ms(now_ms);
        }
        if self.surfaces.values().any(|surface| surface.mapped) {
            changed |= self.record_phase_map_ms(now_ms);
        }
        changed
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusAuthState {
    AwaitAuth,
    AwaitData,
    AwaitBegin,
    Ready,
}

struct DbusClient {
    fd: i32,
    peer_pid: u32,
    peer_uid: u32,
    peer_gid: u32,
    recv_buf: Vec<u8>,
    sendq: Vec<u8>,
    auth_state: DbusAuthState,
    unique_id: u32,
    next_serial: u32,
    hello_done: bool,
    bootstrap_completed: bool,
    hello_done_ms: u64,
    unix_fd_negotiated: bool,
    pending_fds: Vec<i32>,
    msg_log_budget: u16,
    last_progress_ms: u64,
    auth_ready_ms: u64,
    idle_loops: u32,
    no_hello_diag_stage: u8,
    post_auth_first_rx_logged: bool,
    action_trace_serial: u32,
    action_trace_pid: u32,
    action_trace_since_ms: u64,
    action_trace_until_ms: u64,
    action_trace_flushed: bool,
    action_trace_recv_seen: bool,
    action_trace_msg_seen: bool,
    srvwire_trace_kind: u8,
    srvwire_trace_serial: u32,
    srvwire_trace_pid: u32,
    srvwire_trace_pending_bytes: u32,
    #[cfg(feature = "mac-graphics-interaction12")]
    hello_probe: Option<libos_common::control_retirement_probe::HelloClient>,
    #[cfg(feature = "mac-graphics-interaction12")]
    hello_probe_request: u32,
    #[cfg(feature = "mac-graphics-interaction12")]
    receive_counter: libos_common::control_retirement_probe::ReceiveCounter,
}

impl DbusClient {
    fn new(
        fd: i32,
        unique_id: u32,
        now_ms: u64,
        peer_pid: u32,
        peer_uid: u32,
        peer_gid: u32,
    ) -> Self {
        Self {
            fd,
            peer_pid,
            peer_uid,
            peer_gid,
            recv_buf: Vec::new(),
            sendq: Vec::new(),
            auth_state: DbusAuthState::AwaitAuth,
            unique_id,
            next_serial: 1,
            hello_done: false,
            bootstrap_completed: false,
            hello_done_ms: 0,
            unix_fd_negotiated: false,
            pending_fds: Vec::new(),
            msg_log_budget: DBUS_MSG_LOG_BUDGET,
            last_progress_ms: now_ms,
            auth_ready_ms: 0,
            idle_loops: 0,
            no_hello_diag_stage: 0,
            post_auth_first_rx_logged: false,
            action_trace_serial: 0,
            action_trace_pid: 0,
            action_trace_since_ms: 0,
            action_trace_until_ms: 0,
            action_trace_flushed: false,
            action_trace_recv_seen: false,
            action_trace_msg_seen: false,
            srvwire_trace_kind: DBUS_SRVWIRE_TRACE_NONE,
            srvwire_trace_serial: 0,
            srvwire_trace_pid: 0,
            srvwire_trace_pending_bytes: 0,
            #[cfg(feature = "mac-graphics-interaction12")]
            hello_probe: None,
            #[cfg(feature = "mac-graphics-interaction12")]
            hello_probe_request: 0,
            #[cfg(feature = "mac-graphics-interaction12")]
            receive_counter: crate::orchestrator::retirement::PROBE.accepted_receive_counter(),
        }
    }

    fn unique_name(&self) -> String {
        alloc::format!(":1.{}", self.unique_id)
    }

    fn next_serial(&mut self) -> u32 {
        let serial = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        serial
    }

    fn action_trace_pending(&self) -> bool {
        self.action_trace_serial != 0
    }

    fn arm_action_trace(&mut self, serial: u32, pid: u32, now_ms: u64) {
        self.action_trace_serial = serial;
        self.action_trace_pid = pid;
        self.action_trace_since_ms = now_ms;
        self.action_trace_until_ms =
            now_ms.saturating_add(DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS);
        self.action_trace_flushed = false;
        self.action_trace_recv_seen = false;
        self.action_trace_msg_seen = false;
    }

    fn clear_action_trace(&mut self) {
        self.action_trace_serial = 0;
        self.action_trace_pid = 0;
        self.action_trace_since_ms = 0;
        self.action_trace_until_ms = 0;
        self.action_trace_flushed = false;
        self.action_trace_recv_seen = false;
        self.action_trace_msg_seen = false;
    }

    fn arm_srvwire_trace(&mut self, kind: u8, serial: u32, pid: u32, pending_bytes: usize) {
        if kind == DBUS_SRVWIRE_TRACE_NONE || serial == 0 || pending_bytes == 0 {
            return;
        }
        self.srvwire_trace_kind = kind;
        self.srvwire_trace_serial = serial;
        self.srvwire_trace_pid = pid;
        self.srvwire_trace_pending_bytes = pending_bytes.min(u32::MAX as usize) as u32;
    }

    fn srvwire_trace_pending(&self) -> bool {
        self.srvwire_trace_kind != DBUS_SRVWIRE_TRACE_NONE && self.srvwire_trace_serial != 0
    }

    fn clear_srvwire_trace(&mut self) {
        self.srvwire_trace_kind = DBUS_SRVWIRE_TRACE_NONE;
        self.srvwire_trace_serial = 0;
        self.srvwire_trace_pid = 0;
        self.srvwire_trace_pending_bytes = 0;
    }
}

const DBUS_SRVWIRE_TRACE_NONE: u8 = 0;
const DBUS_SRVWIRE_TRACE_COMMAND_LINE: u8 = 1;
const DBUS_SRVWIRE_TRACE_ACTIONS_LIST: u8 = 2;
const DBUS_SRVWIRE_TRACE_ACTION_TRIGGER: u8 = 3;

fn dbus_srvwire_trace_kind_label(kind: u8) -> &'static str {
    match kind {
        DBUS_SRVWIRE_TRACE_COMMAND_LINE => "command_line",
        DBUS_SRVWIRE_TRACE_ACTIONS_LIST => "actions_list",
        DBUS_SRVWIRE_TRACE_ACTION_TRIGGER => "action_trigger",
        _ => "none",
    }
}

fn dbus_synthetic_unique_spec_for_name(name: &str) -> Option<SyntheticDbusUniqueSpec> {
    DBUS_SYNTHETIC_UNIQUE_REGISTRY
        .iter()
        .copied()
        .find(|spec| dbus_synthetic_unique_spec_enabled(*spec) && spec.unique_name == name)
}

fn dbus_synthetic_unique_spec_enabled(spec: SyntheticDbusUniqueSpec) -> bool {
    match spec.kind {
        SyntheticDbusUniqueKind::Launcher => DBUS_ALLOW_SYNTHETIC_LAUNCHER_SENDER,
        SyntheticDbusUniqueKind::PortalDesktop
        | SyntheticDbusUniqueKind::GnomeSessionManager
        | SyntheticDbusUniqueKind::XfceSessionManager
        | SyntheticDbusUniqueKind::GnomeScreenSaver => DBUS_ALLOW_SYNTHETIC_DESKTOP_SERVICES,
    }
}

fn dbus_synthetic_unique_id_for_name(name: &str) -> Option<u32> {
    dbus_synthetic_unique_spec_for_name(name).map(|spec| spec.unique_id)
}

fn dbus_synthetic_unique_name_for_name(name: &str) -> Option<&'static str> {
    dbus_synthetic_unique_spec_for_name(name).map(|spec| spec.unique_name)
}

fn dbus_synthetic_unique_name_is_b7_readiness_proof(name: &str) -> bool {
    dbus_synthetic_unique_spec_for_name(name)
        .map(|spec| spec.b7_readiness_proof)
        .unwrap_or(false)
}

#[derive(Clone, Copy)]
struct DbusOwnedName {
    owner_unique_id: u32,
    allow_replacement: bool,
}

#[derive(Clone, Copy)]
struct DbusSignalRoute<'a> {
    sender: &'a str,
    interface: &'a str,
    member: &'a str,
    path: &'a str,
    destination: Option<&'a str>,
    arg0: Option<&'a str>,
    force_unique_id: Option<u32>,
}

#[derive(Clone, Copy)]
struct DbusSignalEnvelope<'a> {
    destination: Option<&'a str>,
    path: &'a str,
    interface: &'a str,
    member: &'a str,
    signature: Option<&'a str>,
    body: &'a [u8],
}

#[derive(Clone, Copy)]
struct DbusEmitSignal<'a> {
    envelope: DbusSignalEnvelope<'a>,
    arg0: Option<&'a str>,
    force_unique_id: Option<u32>,
}

#[derive(Clone, Copy)]
struct DbusMethodCallWire<'a> {
    destination: &'a str,
    path: &'a str,
    interface: &'a str,
    member: &'a str,
    signature: Option<&'a str>,
    body: &'a [u8],
    flags: u8,
    sender_override: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct DbusServerMethodCall<'a> {
    client_idx: usize,
    wire: DbusMethodCallWire<'a>,
    kind: DbusServerCallKind,
    now_ms: u64,
    target_pid: u32,
    target_unique_id: u32,
}

fn app_id_hash(client: &WaylandClient) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x00000100000001B3;
    let mut hash = FNV_OFFSET;
    let len = min(client.app_id_len as usize, client.app_id.len());
    for b in client.app_id[..len].iter() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn dbus_trace_body_hash(body: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x00000100000001B3;
    let mut hash = FNV_OFFSET;
    for b in body.iter() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

struct DbusActionBodyTrace {
    action: String,
    av_len: u32,
    platform_keys: u32,
    platform_dict_len: u32,
}

fn dbus_decode_action_body_sava_sv(body: &[u8]) -> Option<DbusActionBodyTrace> {
    let (action, action_next) = dbus_read_string_value(body, 0)?;
    let av_len_off = align_up_usize(action_next, 4);
    let av_len = read_u32_at(body, av_len_off)?;
    let av_end = av_len_off.saturating_add(4).saturating_add(av_len as usize);
    if av_end > body.len() {
        return None;
    }
    let dict_len_off = align_up_usize(av_end, 4);
    let platform_dict_len = read_u32_at(body, dict_len_off)?;
    if dict_len_off
        .saturating_add(4)
        .saturating_add(platform_dict_len as usize)
        > body.len()
    {
        return None;
    }
    Some(DbusActionBodyTrace {
        action,
        av_len,
        platform_keys: if platform_dict_len > 0 { 1 } else { 0 },
        platform_dict_len,
    })
}

#[inline]
fn client_has_mapped_surface(client: &WaylandClient) -> bool {
    client.surfaces.values().any(|surface| surface.mapped)
}

#[inline]
fn client_is_configured(client: &WaylandClient) -> bool {
    client
        .xdg_surfaces
        .values()
        .any(|surface| surface.configured && surface.acked_serial != 0)
}

#[inline]
fn client_window_progress(client: &WaylandClient) -> bool {
    client_has_mapped_surface(client)
        || (!client.toplevels.is_empty() && client_is_configured(client))
}

#[inline]
fn client_ack_seen_no_presentable_commit_candidate(client: &WaylandClient) -> bool {
    !client.toplevels.is_empty()
        && client_is_configured(client)
        && !client_has_mapped_surface(client)
        && !client_has_window_ready_fsm(client)
}

#[inline]
fn client_configure_sent_no_ack_candidate(client: &WaylandClient) -> bool {
    !client.toplevels.is_empty()
        && client.xdg_surfaces.values().any(|surface| {
            (surface.initial_configure_sent || surface.configured_serial != 0 || surface.configured)
                && surface.acked_serial == 0
        })
        && !client_has_mapped_surface(client)
        && !client_has_window_ready_fsm(client)
}

#[inline]
fn client_has_window_ready_fsm(client: &WaylandClient) -> bool {
    client.surfaces.keys().any(|wl_surface_id| {
        let surface_ref = WaylandSurfaceRef::new(client.tag, *wl_surface_id);
        client
            .display_session
            .window_ready(surface_ref.to_surface_id())
    })
}

#[inline]
fn client_total_commits(client: &WaylandClient) -> u64 {
    let surface_total = client.surfaces.values().fold(0u64, |acc, surface| {
        acc.saturating_add(surface.commit_count as u64)
    });
    max(client.commit_total, surface_total)
}

#[inline]
fn client_has_xdg_shell_bind(client: &WaylandClient) -> bool {
    client
        .objects
        .values()
        .any(|role| matches!(role, ObjectRole::XdgWmBase))
}

#[inline]
fn client_has_xdg_surface_or_window_progress(client: &WaylandClient) -> bool {
    client_window_progress(client)
        || client.first_xdg_surface_ms != 0
        || client.first_toplevel_ms != 0
        || !client.xdg_surfaces.is_empty()
        || !client.toplevels.is_empty()
}

#[inline]
fn client_surface_only_helper_candidate(client: &WaylandClient) -> bool {
    !client.surfaces.is_empty()
        && client_total_commits(client) != 0
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && !client_has_xdg_shell_bind(client)
}

#[inline]
fn client_surface_only_provisional_helper_candidate(client: &WaylandClient) -> bool {
    !client.surfaces.is_empty()
        && client_total_commits(client) == 0
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
}

#[inline]
fn client_surface_only_first_surface_ms(client: &WaylandClient) -> u64 {
    if client.first_surface_ms != 0 {
        client.first_surface_ms
    } else if client.first_attach_ms != 0 {
        client.first_attach_ms
    } else {
        client.connected_ms
    }
}

#[inline]
fn client_surface_only_stall(client: &WaylandClient) -> bool {
    !client_surface_only_helper_candidate(client)
        && !client_surface_only_provisional_helper_candidate(client)
        && !client.surfaces.is_empty()
        && client_total_commits(client) == 0
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
}

#[inline]
fn client_surface_only_without_xdg_bind_candidate(client: &WaylandClient) -> bool {
    !client_window_progress(client)
        && !client_has_xdg_shell_bind(client)
        && !client.surfaces.is_empty()
        && client_total_commits(client) == 0
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
}

#[inline]
fn client_surface_without_xdg_bind_candidate(client: &WaylandClient) -> bool {
    !client_has_xdg_surface_or_window_progress(client)
        && !client_has_xdg_shell_bind(client)
        && !client.surfaces.is_empty()
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
}

#[inline]
fn client_surface_without_xdg_surface_candidate(client: &WaylandClient) -> bool {
    !client_has_xdg_surface_or_window_progress(client)
        && !client.surfaces.is_empty()
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
}

#[inline]
fn client_xdg_bound_surface_role_pending_candidate(client: &WaylandClient) -> bool {
    client_surface_without_xdg_surface_candidate(client)
        && client_has_xdg_shell_bind(client)
        && client.xdg_registry_bind_accepted_count != 0
        && client.xdg_get_xdg_surface_attempt_count == 0
}

#[inline]
fn client_surface_no_xdg_xdg_bind_pending_candidate(client: &WaylandClient) -> bool {
    client_surface_without_xdg_bind_candidate(client) && client_xdg_bind_pending_candidate(client)
}

#[inline]
fn client_xdg_bind_pending_candidate(client: &WaylandClient) -> bool {
    !client_has_xdg_surface_or_window_progress(client)
        && !client_has_xdg_shell_bind(client)
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
        && client.first_xdg_global_flushed_ms != 0
        && client.xdg_client_request_after_global_flushed_count != 0
        && client.xdg_registry_bind_accepted_count == 0
}

#[inline]
fn client_pre_xdg_bind_registry_handoff_candidate(client: &WaylandClient) -> bool {
    !client_has_xdg_surface_or_window_progress(client)
        && !client_has_xdg_shell_bind(client)
        && client.surfaces.is_empty()
        && client.first_surface_ms == 0
        && client.first_xdg_surface_ms == 0
        && client.first_toplevel_ms == 0
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
        && client.first_xdg_global_flushed_ms != 0
        && client.xdg_registry_bind_accepted_count == 0
}

#[inline]
fn client_registry_bound_pre_surface_xdg_pending_candidate(client: &WaylandClient) -> bool {
    client_pre_xdg_bind_registry_handoff_candidate(client)
        && client.xdg_client_request_after_global_flushed_count != 0
        && client.registry_bind_accepted_count != 0
}

#[inline]
fn client_registry_bound_pre_surface_dbus_single_flight_candidate(client: &WaylandClient) -> bool {
    client_pre_xdg_bind_registry_handoff_candidate(client)
        && client.xdg_client_request_after_global_flushed_count != 0
        && client.registry_bind_accepted_count != 0
}

#[inline]
fn client_pre_window_surface_only_substate(client: &WaylandClient) -> bool {
    !client_window_progress(client)
        && !client_surface_only_provisional_helper_candidate(client)
        && !client.surfaces.is_empty()
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
}

#[inline]
fn client_pre_window_progress_pid_pinned(client: &WaylandClient) -> bool {
    client.peer_pid != 0
        && !client_window_progress(client)
        && !client_surface_only_helper_candidate(client)
        && !client_surface_only_provisional_helper_candidate(client)
}

#[inline]
fn client_matches_pid(client: &WaylandClient, pid: u32) -> bool {
    pid != 0 && (client.peer_pid == pid || client.pid_hint == pid)
}

fn matched_helper_surface_only_candidate(clients: &[WaylandClient], activation_pid: u32) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_only_helper_candidate(client)
                && !client_window_progress(client)
        })
}

fn matched_provisional_surface_only_candidate(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_only_provisional_helper_candidate(client)
                && !client_window_progress(client)
        })
}

fn matched_provisional_surface_only_candidate_with_xdg_bind(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_only_provisional_helper_candidate(client)
                && client_has_xdg_shell_bind(client)
                && !client_window_progress(client)
        })
}

fn matched_provisional_surface_only_candidate_without_xdg_bind(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && matched_provisional_surface_only_candidate(clients, activation_pid)
        && !matched_provisional_surface_only_candidate_with_xdg_bind(clients, activation_pid)
}

fn matched_surface_without_xdg_surface_candidate(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_without_xdg_surface_candidate(client)
        })
}

fn matched_xdg_bound_surface_role_pending_candidate(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_xdg_bound_surface_role_pending_candidate(client)
        })
}

fn matched_surface_no_xdg_xdg_bind_pending_candidate(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_no_xdg_xdg_bind_pending_candidate(client)
        })
}

fn matched_xdg_bind_pending_candidate(clients: &[WaylandClient], activation_pid: u32) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_xdg_bind_pending_candidate(client)
        })
}

fn matched_registry_bound_pre_surface_dbus_single_flight_candidate(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_registry_bound_pre_surface_dbus_single_flight_candidate(client)
        })
}

fn matched_pre_xdg_bind_registry_handoff_candidate(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_pre_xdg_bind_registry_handoff_candidate(client)
        })
}

fn matched_post_action_surface_only_candidate_without_xdg_bind(
    clients: &[WaylandClient],
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_only_without_xdg_bind_candidate(client)
        })
        && dbus_server_calls.values().any(|call| {
            call.target_pid == activation_pid
                && !call.stale
                && call.kind == DbusServerCallKind::ActionTrigger
                && (call.action_name.is_empty()
                    || dbus_action_safe_for_surface_only_pre_window_stall(
                        call.action_name.as_str(),
                    ))
        })
}

fn dbus_name_is_session_manager(name: &str) -> bool {
    matches!(
        name,
        DBUS_GNOME_SESSION_MANAGER_NAME | DBUS_XFCE_SESSION_MANAGER_NAME
    )
}

fn dbus_match_rule_is_session_manager_owner_watch(rule: &DbusMatchRule) -> bool {
    let Some(name) = rule.arg0.as_deref() else {
        return false;
    };
    dbus_name_is_session_manager(name)
        && dbus_signal_rule_matches(
            rule,
            DbusSignalMatch {
                msg_type: DBUS_MSG_SIGNAL,
                sender: DBUS_BUS_NAME,
                interface: DBUS_BUS_NAME,
                member: "NameOwnerChanged",
                path: DBUS_BUS_OBJECT_PATH,
                destination: None,
                arg0: Some(name),
            },
        )
}

fn matched_surface_only_without_xdg_bind_first_surface_ms(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> u64 {
    clients
        .iter()
        .filter(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_surface_only_without_xdg_bind_candidate(client)
        })
        .filter_map(|client| {
            if client.first_surface_ms != 0 {
                Some(client.first_surface_ms)
            } else {
                None
            }
        })
        .min()
        .unwrap_or(0)
}

fn matched_surface_only_no_xdg_client(clients: &[WaylandClient], activation_pid: u32) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && !client_window_progress(client)
                && !client.surfaces.is_empty()
                && !client_has_xdg_shell_bind(client)
                && client.xdg_surfaces.is_empty()
                && client.toplevels.is_empty()
        })
}

fn client_surface_only_no_xdg_protocol_anchor_ms(client: &WaylandClient) -> u64 {
    let mut anchor_ms = client.first_surface_ms;
    anchor_ms = max(anchor_ms, client.first_attach_ms);
    anchor_ms = max(anchor_ms, client.first_registry_roundtrip_ms);
    anchor_ms = max(anchor_ms, client.first_registry_bind_ms);
    anchor_ms = max(anchor_ms, client.first_xdg_surface_ms);
    anchor_ms = max(anchor_ms, client.first_toplevel_ms);
    anchor_ms = max(anchor_ms, client.first_configure_ms);
    anchor_ms = max(anchor_ms, client.first_ack_ms);
    anchor_ms = max(anchor_ms, client.first_commit_ms);
    max(anchor_ms, client.first_map_ms)
}

fn matched_surface_only_no_xdg_protocol_anchor_ms(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> u64 {
    clients
        .iter()
        .filter(|client| {
            client_matches_activation_pid(client, activation_pid)
                && !client_window_progress(client)
                && !client.surfaces.is_empty()
                && !client_has_xdg_shell_bind(client)
                && client.xdg_surfaces.is_empty()
                && client.toplevels.is_empty()
        })
        .map(client_surface_only_no_xdg_protocol_anchor_ms)
        .max()
        .unwrap_or(0)
}

fn matched_no_window_wayland_client(clients: &[WaylandClient], activation_pid: u32) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid) && !client_window_progress(client)
        })
}

fn client_has_shell_or_window_progress(client: &WaylandClient) -> bool {
    client_has_xdg_surface_or_window_progress(client) || client_has_xdg_shell_bind(client)
}

fn matched_shell_or_window_progress_client(clients: &[WaylandClient], activation_pid: u32) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_has_shell_or_window_progress(client)
        })
}

fn session_manager_get_name_owner_settle_pending(state: &DbusActivationState, now_ms: u64) -> bool {
    if state.session_manager_get_name_owner_ms == 0 {
        return false;
    }
    if now_ms == 0 {
        return true;
    }
    now_ms
        < state
            .session_manager_get_name_owner_ms
            .saturating_add(DBUS_ACTIVATION_SESSION_MANAGER_GET_NAME_OWNER_SETTLE_MS)
}

fn session_manager_bootstrap_started_ms(state: &DbusActivationState) -> u64 {
    state.session_manager_add_match_ms
}

fn matched_post_surface_action_handoff_started_ms(
    state: &DbusActivationState,
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    activation_pid: u32,
) -> u64 {
    let tracked_call_sent_ms = dbus_server_calls
        .values()
        .filter(|call| {
            call.target_pid == activation_pid
                && call.kind == DbusServerCallKind::ActionTrigger
                && (call.action_name.is_empty()
                    || dbus_action_safe_for_surface_only_pre_window_stall(
                        call.action_name.as_str(),
                    ))
        })
        .map(|call| call.sent_ms)
        .min()
        .unwrap_or(0);
    match (
        state.post_surface_action_handoff_sent_ms,
        tracked_call_sent_ms,
    ) {
        (0, 0) => 0,
        (0, tracked) => tracked,
        (sent, 0) => sent,
        (sent, tracked) => min(sent, tracked),
    }
}

fn post_surface_action_handoff_stale_dropped(
    state: &DbusActivationState,
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    activation_pid: u32,
) -> bool {
    if activation_pid == 0 || state.post_surface_action_handoff_sent_ms == 0 {
        return false;
    }
    dbus_server_calls.values().any(|call| {
        call.target_pid == activation_pid
            && call.stale
            && call.kind == DbusServerCallKind::ActionTrigger
            && call.sent_ms >= state.post_surface_action_handoff_sent_ms
            && call.interface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
            && call.member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER
            && (call.action_name.is_empty()
                || dbus_action_safe_for_surface_only_pre_window_stall(call.action_name.as_str()))
    })
}

fn post_surface_fallback_recovery_quiet_pending(
    clients: &[WaylandClient],
    state: &DbusActivationState,
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    if activation_pid == 0
        || !state.post_surface_fallback_recovery_sent()
        || !state.post_surface_action_handoff_active()
        || state.actions_from_reply
    {
        return false;
    }
    let surface_only_protocol_anchor_ms =
        matched_surface_only_no_xdg_protocol_anchor_ms(clients, activation_pid);
    let progress_anchor_ms = max(
        state.post_surface_fallback_recovery_sent_ms,
        surface_only_protocol_anchor_ms,
    );
    if state.next_action_ms != 0
        && now_ms != 0
        && now_ms >= state.next_action_ms
        && matched_surface_only_no_xdg_client(clients, activation_pid)
        && surface_only_protocol_anchor_ms <= state.post_surface_fallback_recovery_sent_ms
    {
        return false;
    }
    if progress_anchor_ms == 0 || now_ms == 0 {
        return true;
    }
    now_ms < progress_anchor_ms.saturating_add(DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS)
}

fn post_surface_fallback_recovery_rearm_ready(
    clients: &[WaylandClient],
    state: &DbusActivationState,
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    state.post_surface_fallback_recovery_sent()
        && state.post_surface_action_handoff_active()
        && !state.actions_from_reply
        && matched_surface_only_no_xdg_client(clients, activation_pid)
        && !post_surface_fallback_recovery_quiet_pending(clients, state, activation_pid, now_ms)
}

fn matched_post_surface_session_manager_bootstrap_pending(
    clients: &[WaylandClient],
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    state: &DbusActivationState,
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    if activation_pid == 0
        || !matched_provisional_surface_only_candidate_without_xdg_bind(clients, activation_pid)
    {
        return false;
    }
    if session_manager_get_name_owner_settle_pending(state, now_ms) {
        return true;
    }
    let action_handoff_started_ms =
        matched_post_surface_action_handoff_started_ms(state, dbus_server_calls, activation_pid);
    if action_handoff_started_ms != 0 {
        let handoff_anchor_ms = max(
            matched_surface_only_without_xdg_bind_first_surface_ms(clients, activation_pid),
            action_handoff_started_ms,
        );
        if now_ms == 0 || handoff_anchor_ms == 0 {
            return true;
        }
        if now_ms
            < handoff_anchor_ms.saturating_add(DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS)
        {
            return true;
        }
    }
    if state.session_manager_get_name_owner_ms != 0 {
        return false;
    }
    let bootstrap_started_ms = session_manager_bootstrap_started_ms(state);
    if bootstrap_started_ms == 0 {
        return false;
    }
    let first_surface_ms =
        matched_surface_only_without_xdg_bind_first_surface_ms(clients, activation_pid);
    if now_ms == 0 || first_surface_ms == 0 {
        return true;
    }
    let bootstrap_anchor_ms = max(first_surface_ms, bootstrap_started_ms);
    now_ms
        < bootstrap_anchor_ms
            .saturating_add(DBUS_ACTIVATION_POST_SURFACE_SESSION_BOOTSTRAP_GRACE_MS)
}

fn matched_prewindow_session_manager_bootstrap_pending(
    clients: &[WaylandClient],
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    state: &DbusActivationState,
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    if activation_pid == 0 {
        return false;
    }
    if session_manager_get_name_owner_settle_pending(state, now_ms) {
        return true;
    }
    if state.session_manager_get_name_owner_ms != 0 {
        return false;
    }
    matched_pre_surface_client_without_window_progress(clients, activation_pid)
        || matched_post_surface_session_manager_bootstrap_pending(
            clients,
            dbus_server_calls,
            state,
            activation_pid,
            now_ms,
        )
}

fn matched_pre_surface_client_without_window_progress(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && !client_window_progress(client)
                && client.surfaces.is_empty()
                && client.xdg_surfaces.is_empty()
                && client.toplevels.is_empty()
        })
}

fn client_post_registry_roundtrip_without_first_bind(client: &WaylandClient) -> bool {
    !client_window_progress(client)
        && client.surfaces.is_empty()
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
        && client.first_registry_roundtrip_ms != 0
        && client.first_registry_bind_ms == 0
}

fn pre_surface_wayland_handshake_grace_pending(
    clients: &[WaylandClient],
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    activation_pid != 0
        && now_ms != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && !client_window_progress(client)
                && client.surfaces.is_empty()
                && client.xdg_surfaces.is_empty()
                && client.toplevels.is_empty()
                && ((client.connected_ms != 0
                    && (now_ms.saturating_sub(client.connected_ms)
                        < DBUS_ACTIVATION_PRE_SURFACE_HANDSHAKE_GRACE_MS
                        || (client.last_active_ms > client.connected_ms
                            && now_ms.saturating_sub(client.last_active_ms)
                                < DBUS_ACTIVATION_PRE_SURFACE_ACTIVITY_QUIET_MS)))
                    || (client_post_registry_roundtrip_without_first_bind(client)
                        && now_ms.saturating_sub(client.first_registry_roundtrip_ms)
                            < DBUS_ACTIVATION_POST_REGISTRY_PRE_BIND_GRACE_MS))
        })
}

fn matched_pre_surface_client_without_first_bind(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && !client_window_progress(client)
                && client.surfaces.is_empty()
                && client.xdg_surfaces.is_empty()
                && client.toplevels.is_empty()
                && client.first_registry_bind_ms == 0
        })
}

fn matched_pre_surface_client_post_registry_roundtrip_without_first_bind(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && client_post_registry_roundtrip_without_first_bind(client)
        })
}

fn hold_pre_window_progress_target_during_post_registry_pre_bind(
    clients: &[WaylandClient],
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    activation_pid != 0
        && matched_pre_surface_client_post_registry_roundtrip_without_first_bind(
            clients,
            activation_pid,
        )
        && pre_surface_wayland_handshake_grace_pending(clients, activation_pid, now_ms)
}

fn should_keep_reply_probe_action_idx_after_stuck_drop(
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    activation_pid != 0
        && (matched_pre_surface_client_without_window_progress(clients, activation_pid)
            || matched_provisional_surface_only_candidate_without_xdg_bind(clients, activation_pid))
}

fn activation_state_has_managed_progress(state: &DbusActivationState) -> bool {
    state.activate_started
        || state.sent_pre_activate_actions_list
        || state.next_probe_ms != 0
        || state.next_actions_list_ms != 0
        || state.next_action_ms != 0
        || !state.found_path.is_empty()
        || !state.found_iface.is_empty()
        || !state.actions_list_iface.is_empty()
        || !state.actions_activate_iface.is_empty()
        || !state.actions_activate_member.is_empty()
        || !state.actions.is_empty()
        || state.next_action_idx != 0
}

pub(crate) fn wayland_runtime_prewindow_activation_pending(
    snapshot: &WaylandRuntimeSnapshot,
) -> bool {
    // An accepted Wayland client is enough to keep the full service tick alive:
    // once the process has connected but is still pre-window, DBus reply
    // tracking and data-plane service must not fall back to control-only idle
    // just because runtime census has temporarily gone quiet.
    snapshot.listener_ready
        && snapshot.total_clients > 0
        && snapshot.window_progress_clients == 0
        && snapshot.first_toplevel_ms == 0
        && snapshot.dbus_sessions > 0
}

fn dbus_server_call_is_activation_management(kind: DbusServerCallKind) -> bool {
    matches!(
        kind,
        DbusServerCallKind::Introspect
            | DbusServerCallKind::IntrospectProbe
            | DbusServerCallKind::Activate
            | DbusServerCallKind::ActivateBadArgs
            | DbusServerCallKind::CommandLine
            | DbusServerCallKind::Ping
            | DbusServerCallKind::ActionsList
            | DbusServerCallKind::ActionsListBadArgs
            | DbusServerCallKind::ActionsBadMethod
            | DbusServerCallKind::ActionTrigger
    )
}

fn dbus_server_call_is_app_level_activation_gate(kind: DbusServerCallKind) -> bool {
    matches!(
        kind,
        DbusServerCallKind::Activate
            | DbusServerCallKind::CommandLine
            | DbusServerCallKind::ActionsList
            | DbusServerCallKind::ActionTrigger
    )
}

fn expected_non_unique_primary_gtk_app(expected: &str) -> bool {
    !expected.is_empty()
}

fn non_unique_primary_gtk_app_fail_open_ready(
    expected: &str,
    derived_path: &str,
    state: &DbusActivationState,
    clients: &[WaylandClient],
    activation_pid: u32,
) -> bool {
    let _ = (expected, derived_path, state, clients, activation_pid);
    false
}

fn should_hold_expected_activation_kick_for_surface_only_actions_list(
    clients: &[WaylandClient],
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    let provisional_surface_without_xdg_bind =
        matched_provisional_surface_only_candidate_without_xdg_bind(clients, activation_pid);
    if !provisional_surface_without_xdg_bind
        && (provisional_surface_only_action_resend_ready(clients, activation_pid, now_ms)
            || provisional_surface_only_activate_resend_ready(clients, activation_pid, now_ms))
    {
        return false;
    }
    activation_pid != 0
        && clients.iter().any(|client| {
            client_matches_activation_pid(client, activation_pid)
                && !client_window_progress(client)
                && !client.surfaces.is_empty()
                && client.xdg_surfaces.is_empty()
                && client.toplevels.is_empty()
        })
        && dbus_server_calls.values().any(|call| {
            call.target_pid == activation_pid
                && !call.stale
                && call.kind == DbusServerCallKind::ActionsList
        })
}

fn should_hold_expected_activation_kick_for_provisional_surface_only(
    clients: &[WaylandClient],
    dbus_activation_state: &BTreeMap<u32, DbusActivationState>,
    dbus_server_calls: &BTreeMap<DbusServerCallKey, DbusServerCall>,
    dbus_auto_activated_pids: &BTreeSet<u32>,
    activation_pid: u32,
    has_hello_done_dbus_peer: bool,
    now_ms: u64,
) -> bool {
    let provisional_surface_without_xdg_bind =
        matched_provisional_surface_only_candidate_without_xdg_bind(clients, activation_pid);
    if provisional_surface_without_xdg_bind
        && dbus_activation_state
            .get(&activation_pid)
            .map(|state| state.no_dbus_orphan_backoff_active(now_ms))
            .unwrap_or(false)
    {
        return true;
    }
    if !provisional_surface_without_xdg_bind
        && (provisional_surface_only_action_resend_ready(clients, activation_pid, now_ms)
            || provisional_surface_only_activate_resend_ready(clients, activation_pid, now_ms))
    {
        return false;
    }
    if provisional_surface_without_xdg_bind && !has_hello_done_dbus_peer {
        return false;
    }
    activation_pid != 0
        && matched_provisional_surface_only_candidate(clients, activation_pid)
        && (dbus_auto_activated_pids.contains(&activation_pid)
            || dbus_activation_state
                .get(&activation_pid)
                .map(activation_state_has_managed_progress)
                .unwrap_or(false)
            || dbus_server_calls.values().any(|call| {
                call.target_pid == activation_pid
                    && !call.stale
                    && dbus_server_call_is_activation_management(call.kind)
            }))
}

fn provisional_surface_only_action_resend_ready(
    clients: &[WaylandClient],
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    let quiet_ms =
        if matched_provisional_surface_only_candidate_without_xdg_bind(clients, activation_pid) {
            provisional_surface_without_xdg_bind_quiet_ms()
        } else {
            DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS
        };
    provisional_surface_only_action_resend_ready_with_quiet_ms(
        clients,
        activation_pid,
        now_ms,
        quiet_ms,
    )
}

fn provisional_surface_only_action_resend_ready_with_quiet_ms(
    clients: &[WaylandClient],
    activation_pid: u32,
    now_ms: u64,
    quiet_ms: u64,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            if !client_matches_activation_pid(client, activation_pid)
                || !client_surface_only_provisional_helper_candidate(client)
                || client_window_progress(client)
            {
                return false;
            }
            let first_surface_ms = client_surface_only_first_surface_ms(client);
            first_surface_ms != 0
                && now_ms != 0
                && now_ms.saturating_sub(first_surface_ms) >= quiet_ms
        })
}

fn provisional_surface_only_retry_deadline_ms(
    clients: &[WaylandClient],
    activation_pid: u32,
    quiet_ms: u64,
) -> u64 {
    if activation_pid == 0 {
        return 0;
    }
    clients
        .iter()
        .find_map(|client| {
            if !client_matches_activation_pid(client, activation_pid)
                || !client_surface_only_provisional_helper_candidate(client)
                || client_window_progress(client)
            {
                return None;
            }
            let first_surface_ms = client_surface_only_first_surface_ms(client);
            (first_surface_ms != 0).then_some(first_surface_ms.saturating_add(quiet_ms))
        })
        .unwrap_or(0)
}

fn provisional_surface_only_activate_resend_ready(
    clients: &[WaylandClient],
    activation_pid: u32,
    now_ms: u64,
) -> bool {
    let quiet_ms =
        if matched_provisional_surface_only_candidate_without_xdg_bind(clients, activation_pid) {
            provisional_surface_without_xdg_bind_plain_activate_quiet_ms()
        } else {
            DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS
        };
    provisional_surface_only_activate_resend_ready_with_quiet_ms(
        clients,
        activation_pid,
        now_ms,
        quiet_ms,
    )
}

fn provisional_surface_only_activate_resend_ready_with_quiet_ms(
    clients: &[WaylandClient],
    activation_pid: u32,
    now_ms: u64,
    quiet_ms: u64,
) -> bool {
    activation_pid != 0
        && clients.iter().any(|client| {
            if !client_matches_activation_pid(client, activation_pid)
                || !client_surface_only_provisional_helper_candidate(client)
                || client_window_progress(client)
            {
                return false;
            }
            let first_surface_ms = client_surface_only_first_surface_ms(client);
            first_surface_ms != 0
                && now_ms != 0
                && now_ms.saturating_sub(first_surface_ms) >= quiet_ms
                && !client_has_xdg_shell_bind(client)
        })
}

fn normalize_peer_pid_to_runtime_tgid(pid: u32) -> u32 {
    if pid == 0 {
        return 0;
    }
    #[cfg(test)]
    {
        pid
    }
    #[cfg(not(test))]
    {
        let trace = should_trace_wayland_boot_runtime_pid(pid);
        if trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=runtime_pid_normalize_enter pid={} max_bytes={}",
                pid,
                WAYLAND_BOOTSTRAP_FALLBACK_PROC_STATUS_MAX_BYTES
            );
        }
        let normalized = normalize_runtime_tgid_with(pid, libos_common::process_identity::tgid_of);
        if trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=runtime_pid_normalize_exit pid={} normalized={} source=proc_stats",
                pid,
                normalized
            );
        }
        normalized
    }
}

fn bootstrap_fallback_pid_still_live(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(test)]
    {
        pid == std::process::id()
    }
    #[cfg(not(test))]
    {
        libos_common::process_identity::pid_live(pid)
    }
}

fn close_runtime_socket_fd(fd: i32) {
    #[cfg(test)]
    if fd < 0 {
        return;
    }
    // A channel client has no descriptor; dropping its channel shuts it.
    if fd == wayland_channel_clients::CHANNEL_CLIENT_FD {
        return;
    }
    let _ = unix_socket::close(fd);
}

fn client_state_fingerprint(client: &WaylandClient) -> ClientStateFingerprint {
    ClientStateFingerprint {
        pid_hint: client.pid_hint,
        state_hint: client.state_hint,
        app_hash: app_id_hash(client),
        app_len: client.app_id_len,
        surface_count: client.surfaces.len() as u32,
        toplevel_count: client.toplevels.len() as u32,
        commit_total: client_total_commits(client),
        portal_events: client.portal_events,
        ime_events: client.ime_events,
        dbus_events: client.dbus_events,
        active: client_has_mapped_surface(client),
        configured: client_is_configured(client),
    }
}

struct RuntimeCandidate {
    pid: u32,
    state: ProcStateV1,
    last_run_tick: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RuntimeThreadCandidate {
    pid: u32,
    tgid: u32,
    state: ProcStateV1,
    last_run_tick: u64,
}

#[derive(Clone, Copy, Default)]
struct RuntimeCandidateCollectStats {
    stats_fetch_fail_count: u32,
    excluded_reserved_count: u32,
    excluded_non_tgid_count: u32,
}

fn push_unique_pid(out: &mut Vec<u32>, pid: u32) {
    if pid == 0 || out.contains(&pid) {
        return;
    }
    out.push(pid);
}

fn wayland_client_pre_surface_runtime_handoff_pending(client: &WaylandClient) -> bool {
    client.peer_pid != 0
        && client.pid_hint == client.peer_pid
        && client.surfaces.is_empty()
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
        && client.commit_total == 0
}

fn wayland_client_pre_surface_runtime_handoff_complete(client: &WaylandClient) -> bool {
    client.peer_pid != 0
        && client.pid_hint != 0
        && client.pid_hint != client.peer_pid
        && client.surfaces.is_empty()
        && client.xdg_surfaces.is_empty()
        && client.toplevels.is_empty()
        && client.commit_total == 0
}

fn wayland_client_pre_window_progress_focus_pid(client: &WaylandClient) -> u32 {
    if client_window_progress(client) {
        return 0;
    }
    if !client_pre_window_progress_pid_pinned(client) {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_ack_seen_no_commit_focus_pid(client: &WaylandClient) -> u32 {
    if !client_ack_seen_no_presentable_commit_candidate(client) {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_configure_sent_no_ack_focus_pid(client: &WaylandClient) -> u32 {
    if !client_configure_sent_no_ack_candidate(client) {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_provisional_surface_stall_focus_pid(client: &WaylandClient, now_ms: u64) -> u32 {
    if !client_surface_only_provisional_helper_candidate(client) {
        return 0;
    }
    let first_surface_ms = if client.first_surface_ms != 0 {
        client.first_surface_ms
    } else if client.first_attach_ms != 0 {
        client.first_attach_ms
    } else {
        client.connected_ms
    };
    if now_ms == 0
        || first_surface_ms == 0
        || now_ms.saturating_sub(first_surface_ms) <= WAYLAND_PROVISIONAL_SURFACE_FOCUS_GRACE_MS
    {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_provisional_surface_focus_pid(client: &WaylandClient, now_ms: u64) -> u32 {
    if !client_surface_only_provisional_helper_candidate(client) {
        return 0;
    }
    let first_surface_ms = if client.first_surface_ms != 0 {
        client.first_surface_ms
    } else if client.first_attach_ms != 0 {
        client.first_attach_ms
    } else {
        client.connected_ms
    };
    if now_ms != 0
        && first_surface_ms != 0
        && now_ms.saturating_sub(first_surface_ms) > WAYLAND_PROVISIONAL_SURFACE_FOCUS_GRACE_MS
    {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_xdg_bind_pending_focus_pid(client: &WaylandClient) -> u32 {
    if !client_xdg_bind_pending_candidate(client) {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_registry_bound_pre_surface_focus_pid(client: &WaylandClient) -> u32 {
    if !client_registry_bound_pre_surface_xdg_pending_candidate(client) {
        return 0;
    }
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_xdg_bound_focus_pid(client: &WaylandClient) -> u32 {
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn wayland_client_xdg_bound_surface_role_pending_focus_pid(client: &WaylandClient) -> u32 {
    if !client_xdg_bound_surface_role_pending_candidate(client) {
        return 0;
    }
    wayland_client_xdg_bound_focus_pid(client)
}

fn preferred_runtime_candidate_for_client<'a>(
    client: &WaylandClient,
    candidates: &'a [RuntimeCandidate],
    used: &[u32],
) -> Option<&'a RuntimeCandidate> {
    if client.peer_pid != 0 {
        if let Some(peer) = candidates
            .iter()
            .find(|c| c.pid == client.peer_pid && !used.contains(&c.pid))
        {
            return Some(peer);
        }
    }
    candidates.iter().find(|c| !used.contains(&c.pid))
}

fn pick_bootstrap_pid(candidates: &[u32], cycle: u32) -> Option<u32> {
    if candidates.is_empty() {
        return None;
    }
    let idx = (cycle.saturating_sub(1) as usize) % candidates.len();
    candidates.get(idx).copied()
}

fn target_runtime_sibling_thread_pids(
    thread_candidates: &[RuntimeThreadCandidate],
    target_pid: u32,
    runnable_only: bool,
) -> Vec<u32> {
    let target_tgid = normalize_peer_pid_to_runtime_tgid(target_pid);
    if target_tgid == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for candidate in thread_candidates.iter() {
        if candidate.tgid != target_tgid || candidate.pid == 0 || candidate.pid == target_tgid {
            continue;
        }
        if runnable_only
            && !matches!(
                candidate.state,
                ProcStateV1::Running | ProcStateV1::Runnable
            )
        {
            continue;
        }
        push_unique_pid(&mut out, candidate.pid);
    }
    out
}

fn runtime_thread_candidate_pids(
    thread_candidates: &[RuntimeThreadCandidate],
    runnable_only: bool,
) -> Vec<u32> {
    let mut out = Vec::new();
    for candidate in thread_candidates.iter() {
        if candidate.pid == 0 || candidate.tgid == 0 || candidate.pid == candidate.tgid {
            continue;
        }
        if runnable_only
            && !matches!(
                candidate.state,
                ProcStateV1::Running | ProcStateV1::Runnable
            )
        {
            continue;
        }
        push_unique_pid(&mut out, candidate.pid);
    }
    out
}

fn runtime_thread_candidate_tgid(
    thread_candidates: &[RuntimeThreadCandidate],
    target_pid: u32,
) -> Option<u32> {
    thread_candidates
        .iter()
        .find(|candidate| {
            candidate.pid == target_pid && candidate.tgid != 0 && candidate.pid != candidate.tgid
        })
        .map(|candidate| candidate.tgid)
}

fn bootstrap_target_passes_revalidation(
    pid: u32,
    runtime_pid: bool,
    runtime_churn_candidate: bool,
) -> bool {
    pid != 0 && (runtime_pid || runtime_churn_candidate)
}

fn should_clear_bootstrap_progress_handoff_slot(
    outcome: crate::runtime::progress::ProgressResult,
) -> bool {
    matches!(
        outcome,
        crate::runtime::progress::ProgressResult::Error(
            Error::PermissionDenied | Error::InvalidArgument
        )
    )
}

#[derive(Clone, Copy, Default)]
struct RuntimeBootstrapScheduleInputs {
    has_dbus_clients: bool,
    dbus_hello_done_count: usize,
    dbus_method_calls: u64,
    dbus_inflight_calls: u32,
    dbus_call_age_max_ms: u32,
    wayland_window_progress_count: usize,
    wayland_pre_window_progress_count: usize,
    wayland_provisional_surface_count: usize,
}

fn runtime_bootstrap_schedule(inputs: RuntimeBootstrapScheduleInputs) -> (u64, u32) {
    if !inputs.has_dbus_clients {
        return (
            WAYLAND_RUNTIME_BOOTSTRAP_NO_DBUS_MIN_MS,
            WAYLAND_RUNTIME_BOOTSTRAP_NO_DBUS_QUANTUM,
        );
    }
    if inputs.wayland_window_progress_count == 0
        && (inputs.wayland_pre_window_progress_count != 0
            || inputs.wayland_provisional_surface_count != 0)
        && inputs.dbus_inflight_calls != 0
        && inputs.dbus_call_age_max_ms as u64 >= DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS
    {
        return (
            WAYLAND_RUNTIME_BOOTSTRAP_DBUS_STALLED_MIN_MS,
            WAYLAND_RUNTIME_BOOTSTRAP_DBUS_STALLED_QUANTUM,
        );
    }
    if inputs.dbus_hello_done_count == 0
        || inputs.dbus_method_calls == 0
        || (inputs.wayland_window_progress_count == 0
            && (inputs.wayland_pre_window_progress_count != 0
                || inputs.wayland_provisional_surface_count != 0))
    {
        return (
            WAYLAND_RUNTIME_BOOTSTRAP_NO_HELLO_MIN_MS,
            WAYLAND_RUNTIME_BOOTSTRAP_NO_HELLO_QUANTUM,
        );
    }
    (
        WAYLAND_RUNTIME_BOOTSTRAP_POST_DBUS_MIN_MS,
        WAYLAND_RUNTIME_BOOTSTRAP_QUANTUM,
    )
}

fn merged_bootstrap_runtime_runnable_pids(
    dbus_runtime_runnable_peers: &[u32],
    runtime_runnable_pids: &[u32],
) -> Vec<u32> {
    let mut merged = Vec::new();
    for pid in dbus_runtime_runnable_peers.iter().copied() {
        push_unique_pid(&mut merged, pid);
    }
    for pid in runtime_runnable_pids.iter().copied() {
        push_unique_pid(&mut merged, pid);
    }
    merged
}

fn no_dbus_runtime_continuation_candidate_pids(
    runtime_runnable_thread_pids: &[u32],
    runtime_runnable_pids: &[u32],
) -> Vec<u32> {
    merged_bootstrap_runtime_runnable_pids(runtime_runnable_thread_pids, runtime_runnable_pids)
}

fn should_expand_runtime_bootstrap_after_hello(
    dbus_hello_done_count: usize,
    dbus_method_calls: u64,
    wayland_window_progress_count: usize,
    wayland_pre_surface_handoff_complete_count: usize,
    wayland_pre_window_progress_count: usize,
    dbus_runtime_runnable_peer_count: usize,
    merged_runtime_runnable_count: usize,
) -> bool {
    dbus_hello_done_count != 0
        && dbus_method_calls == 0
        && wayland_window_progress_count == 0
        && wayland_pre_surface_handoff_complete_count == 0
        && wayland_pre_window_progress_count == 0
        && merged_runtime_runnable_count > 1
        && merged_runtime_runnable_count > dbus_runtime_runnable_peer_count
}

fn should_probe_runtime_sibling_threads(
    runtime_count: u32,
    runtime_thread_count: usize,
    dbus_hello_done_count: usize,
    dbus_method_calls: u64,
    client_count: usize,
    bootstrap_escape_pressure: u32,
) -> bool {
    runtime_count == 1
        && runtime_thread_count != 0
        && dbus_hello_done_count != 0
        && dbus_method_calls == 0
        && client_count == 0
        && bootstrap_escape_pressure >= WAYLAND_RUNTIME_BOOTSTRAP_THREAD_ESCAPE_THROTTLE_STREAK
}

fn should_probe_runtime_sibling_threads_before_hello(
    runtime_count: u32,
    runtime_thread_count: usize,
    dbus_auth_ready_count: usize,
    dbus_hello_done_count: usize,
    dbus_method_calls: u64,
    client_count: usize,
) -> bool {
    runtime_count == 1
        && runtime_thread_count != 0
        && dbus_auth_ready_count != 0
        && dbus_hello_done_count == 0
        && dbus_method_calls == 0
        && client_count == 0
}

fn should_escape_pre_window_progress_to_runtime_sibling_threads(
    runtime_count: u32,
    runtime_thread_count: usize,
    dbus_hello_done_count: usize,
    target_pre_window_progress_pid: u32,
    bootstrap_escape_pressure: u32,
) -> bool {
    runtime_count == 1
        && runtime_thread_count != 0
        && dbus_hello_done_count != 0
        && target_pre_window_progress_pid != 0
        && bootstrap_escape_pressure >= WAYLAND_RUNTIME_BOOTSTRAP_THREAD_ESCAPE_THROTTLE_STREAK
}

fn should_escape_no_dbus_target_to_runtime_sibling_threads(
    runtime_count: u32,
    runtime_thread_count: usize,
    target_pid: u32,
    bootstrap_escape_pressure: u32,
) -> bool {
    runtime_count != 0
        && runtime_thread_count != 0
        && target_pid != 0
        && bootstrap_escape_pressure >= WAYLAND_RUNTIME_BOOTSTRAP_THREAD_ESCAPE_THROTTLE_STREAK
}

fn no_dbus_runtime_thread_escape_has_progress_interest(
    has_dbus_clients: bool,
    client_count: usize,
    runtime_thread_count: usize,
) -> bool {
    has_dbus_clients || client_count != 0 || runtime_thread_count != 0
}

fn should_escape_target_client_to_runtime_sibling_threads(
    target_pid: u32,
    target_thread_count: usize,
    bootstrap_escape_pressure: u32,
) -> bool {
    target_pid != 0
        && target_thread_count != 0
        && bootstrap_escape_pressure >= WAYLAND_RUNTIME_BOOTSTRAP_THREAD_ESCAPE_THROTTLE_STREAK
}

fn ack_seen_no_commit_no_progress_escape_active(
    latest_stage: &'static str,
    latest_need: WaylandRuntimeBootstrapProgressNeed,
    no_progress_streak: u32,
) -> bool {
    latest_stage.contains("ack_seen_no_commit")
        && latest_need == WaylandRuntimeBootstrapProgressNeed::AckSeenNoCommitPresentable
        && no_progress_streak >= WAYLAND_RUNTIME_BOOTSTRAP_NO_PROGRESS_LIMIT
}

fn should_escape_ack_seen_no_commit_to_runtime_sibling_threads(
    target_pid: u32,
    target_thread_count: usize,
    bootstrap_escape_pressure: u32,
    latest_stage: &'static str,
    latest_need: WaylandRuntimeBootstrapProgressNeed,
    no_progress_streak: u32,
) -> bool {
    target_pid != 0
        && target_thread_count != 0
        && (bootstrap_escape_pressure >= WAYLAND_RUNTIME_BOOTSTRAP_THREAD_ESCAPE_THROTTLE_STREAK
            || ack_seen_no_commit_no_progress_escape_active(
                latest_stage,
                latest_need,
                no_progress_streak,
            ))
}

fn bootstrap_thread_escape_pressure(throttle_streak: u32, no_progress_streak: u32) -> u32 {
    throttle_streak.max(no_progress_streak)
}

fn no_dbus_bootstrap_thread_escape_pressure(
    runtime_bootstrap_cycles: u32,
    throttle_streak: u32,
    no_progress_streak: u32,
) -> u32 {
    bootstrap_thread_escape_pressure(throttle_streak, no_progress_streak)
        .max(runtime_bootstrap_cycles)
}

fn should_escape_stalled_dbus_target_to_runtime_sibling_threads(
    dbus_inflight_calls: u32,
    dbus_call_age_max_ms: u32,
    target_pid: u32,
    target_thread_count: usize,
) -> bool {
    target_pid != 0
        && target_thread_count != 0
        && dbus_inflight_calls != 0
        && dbus_call_age_max_ms as u64 >= DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS
}

fn should_escape_surface_only_stall_to_runtime_sibling_threads(
    runtime_count: u32,
    dbus_hello_done_count: usize,
    dbus_method_calls: u64,
    target_pid: u32,
    target_thread_count: usize,
) -> bool {
    runtime_count == 1
        && dbus_hello_done_count != 0
        && dbus_method_calls != 0
        && target_pid != 0
        && target_thread_count != 0
}

fn pick_surface_only_no_xdg_stalled_dbus_bootstrap_pid(
    target_pid: u32,
    target_is_runnable: bool,
    runnable_sibling_thread_pids: &[u32],
    sibling_thread_pids: &[u32],
    cycle: u32,
) -> Option<(u32, &'static str)> {
    if target_pid == 0 {
        return None;
    }
    let target_policy = if target_is_runnable {
        "target_client_pre_window_surface_only_stalled_dbus_runnable"
    } else {
        "target_client_pre_window_surface_only_stalled_dbus"
    };
    let probe_sibling = cycle != 0 && cycle.is_multiple_of(4);
    if probe_sibling {
        if let Some(pid) = pick_bootstrap_pid(runnable_sibling_thread_pids, cycle) {
            return Some((
                pid,
                "runtime_thread_rr_runnable_surface_only_stalled_dbus_probe",
            ));
        }
        if let Some(pid) = pick_bootstrap_pid(sibling_thread_pids, cycle) {
            return Some((pid, "runtime_thread_rr_surface_only_stalled_dbus_probe"));
        }
    }
    Some((target_pid, target_policy))
}

fn pick_xdg_bind_pending_bootstrap_pid(
    target_pid: u32,
    target_is_runnable: bool,
    runnable_sibling_thread_pids: &[u32],
    cycle: u32,
) -> Option<(u32, &'static str)> {
    if target_pid == 0 {
        return None;
    }
    let target_policy = if target_is_runnable {
        "target_client_xdg_bind_pending_client_flush_runnable"
    } else {
        "target_client_xdg_bind_pending_client_flush"
    };
    let runnable_sibling_thread_pids = runnable_sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != 0 && *pid != target_pid)
        .collect::<Vec<_>>();
    let probe_target = target_is_runnable && cycle != 0 && cycle.is_multiple_of(4);
    if !probe_target {
        let sibling_cycle = if target_is_runnable {
            cycle.saturating_sub(cycle / 4)
        } else {
            cycle
        };
        if let Some(pid) =
            pick_bootstrap_pid(runnable_sibling_thread_pids.as_slice(), sibling_cycle)
        {
            return Some((
                pid,
                "runtime_thread_rr_runnable_xdg_bind_pending_client_flush",
            ));
        }
    }
    Some((target_pid, target_policy))
}

fn pick_xdg_bound_surface_role_pending_bootstrap_pid(
    target_pid: u32,
    target_is_runnable: bool,
    _runnable_sibling_thread_pids: &[u32],
    _bootstrap_last_pid: u32,
) -> Option<(u32, &'static str)> {
    if target_pid == 0 {
        return None;
    }
    let target_policy = if target_is_runnable {
        "target_client_xdg_bound_surface_role_pending_runnable"
    } else {
        "target_client_xdg_bound_surface_role_pending"
    };
    Some((target_pid, target_policy))
}

#[derive(Clone, Copy)]
struct BootstrapThreadPickInputs<'a> {
    target_pid: u32,
    target_is_runnable: bool,
    runnable_sibling_thread_pids: &'a [u32],
    sibling_thread_pids: &'a [u32],
    cycle: u32,
    bootstrap_last_pid: u32,
}

#[derive(Clone, Copy)]
struct RegistryBoundPreSurfaceResponseConsumers<'a> {
    candidates: &'a [u32],
    seen_pids: &'a [u32],
}

fn pick_ack_seen_no_commit_bootstrap_pid(
    inputs: BootstrapThreadPickInputs<'_>,
    no_progress_escape: bool,
    no_dbus: bool,
) -> Option<(u32, &'static str)> {
    let BootstrapThreadPickInputs {
        target_pid,
        target_is_runnable,
        runnable_sibling_thread_pids,
        sibling_thread_pids,
        cycle,
        bootstrap_last_pid,
    } = inputs;
    if target_pid == 0 {
        return None;
    }
    let target_policy = if target_is_runnable {
        "target_client_ack_seen_no_commit_runnable"
    } else {
        "target_client_ack_seen_no_commit"
    };
    let runnable_sibling_thread_pids = runnable_sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != 0 && *pid != target_pid)
        .collect::<Vec<_>>();
    let sibling_thread_pids = sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != 0 && *pid != target_pid)
        .collect::<Vec<_>>();
    let mut runnable_candidates = Vec::with_capacity(runnable_sibling_thread_pids.len() + 1);
    if target_is_runnable {
        runnable_candidates.push(target_pid);
    }
    runnable_candidates.extend(runnable_sibling_thread_pids.iter().copied());
    let runnable_without_last = runnable_sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != bootstrap_last_pid)
        .collect::<Vec<_>>();
    let siblings_without_last = sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != bootstrap_last_pid)
        .collect::<Vec<_>>();
    if no_progress_escape {
        let runnable_candidates_without_last = runnable_candidates
            .iter()
            .copied()
            .filter(|pid| *pid != bootstrap_last_pid)
            .collect::<Vec<_>>();
        if let Some(pid) = pick_bootstrap_pid(runnable_candidates_without_last.as_slice(), cycle) {
            if pid == target_pid {
                return Some((pid, target_policy));
            }
            return Some((
                pid,
                if no_dbus {
                    "runtime_thread_rr_runnable_ack_seen_no_commit_no_dbus_no_progress"
                } else {
                    "runtime_thread_rr_runnable_ack_seen_no_commit_no_progress"
                },
            ));
        }
        if let Some(pid) = pick_bootstrap_pid(runnable_without_last.as_slice(), cycle) {
            return Some((
                pid,
                if no_dbus {
                    "runtime_thread_rr_runnable_ack_seen_no_commit_no_dbus_no_progress"
                } else {
                    "runtime_thread_rr_runnable_ack_seen_no_commit_no_progress"
                },
            ));
        }
        if let Some(pid) = pick_bootstrap_pid(runnable_sibling_thread_pids.as_slice(), cycle) {
            return Some((
                pid,
                if no_dbus {
                    "runtime_thread_rr_runnable_ack_seen_no_commit_no_dbus_no_progress"
                } else {
                    "runtime_thread_rr_runnable_ack_seen_no_commit_no_progress"
                },
            ));
        }
        if let Some(pid) = pick_bootstrap_pid(siblings_without_last.as_slice(), cycle) {
            return Some((
                pid,
                if no_dbus {
                    "runtime_thread_rr_ack_seen_no_commit_no_dbus_no_progress"
                } else {
                    "runtime_thread_rr_ack_seen_no_commit_no_progress"
                },
            ));
        }
        if let Some(pid) = pick_bootstrap_pid(sibling_thread_pids.as_slice(), cycle) {
            return Some((
                pid,
                if no_dbus {
                    "runtime_thread_rr_ack_seen_no_commit_no_dbus_no_progress"
                } else {
                    "runtime_thread_rr_ack_seen_no_commit_no_progress"
                },
            ));
        }
    }
    if let Some(pid) = pick_bootstrap_pid(runnable_candidates.as_slice(), cycle) {
        if pid == target_pid {
            return Some((pid, target_policy));
        }
        return Some((
            pid,
            if no_dbus {
                "runtime_thread_rr_runnable_ack_seen_no_commit_no_dbus"
            } else {
                "runtime_thread_rr_runnable_ack_seen_no_commit"
            },
        ));
    }
    if let Some(pid) = pick_bootstrap_pid(runnable_sibling_thread_pids.as_slice(), cycle) {
        return Some((
            pid,
            if no_dbus {
                "runtime_thread_rr_runnable_ack_seen_no_commit_no_dbus"
            } else {
                "runtime_thread_rr_runnable_ack_seen_no_commit"
            },
        ));
    }
    if let Some(pid) = pick_bootstrap_pid(sibling_thread_pids.as_slice(), cycle) {
        return Some((
            pid,
            if no_dbus {
                "runtime_thread_rr_ack_seen_no_commit_no_dbus"
            } else {
                "runtime_thread_rr_ack_seen_no_commit"
            },
        ));
    }
    Some((target_pid, target_policy))
}

fn pick_registry_bound_pre_surface_bootstrap_pid(
    inputs: BootstrapThreadPickInputs<'_>,
    response_consumers: RegistryBoundPreSurfaceResponseConsumers<'_>,
) -> Option<(u32, &'static str)> {
    let BootstrapThreadPickInputs {
        target_pid,
        target_is_runnable,
        runnable_sibling_thread_pids,
        sibling_thread_pids,
        cycle,
        bootstrap_last_pid,
    } = inputs;
    if target_pid == 0 {
        return None;
    }
    let runnable_sibling_thread_pids = runnable_sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != 0)
        .collect::<Vec<_>>();
    let sibling_thread_pids = sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != 0)
        .collect::<Vec<_>>();
    let runnable_without_last = runnable_sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != bootstrap_last_pid)
        .collect::<Vec<_>>();
    let siblings_without_last = sibling_thread_pids
        .iter()
        .copied()
        .filter(|pid| *pid != bootstrap_last_pid)
        .collect::<Vec<_>>();
    let runnable_repeats_last = !runnable_sibling_thread_pids.is_empty()
        && runnable_sibling_thread_pids
            .iter()
            .all(|pid| *pid == bootstrap_last_pid);
    if let Some(pid) = response_consumers
        .candidates
        .iter()
        .copied()
        .find(|pid| *pid != 0 && !response_consumers.seen_pids.contains(pid))
    {
        return Some((
            pid,
            "runtime_thread_rr_registry_bound_pre_surface_response_consumer_probe",
        ));
    }
    let prefer_all_siblings = runnable_repeats_last || cycle.is_multiple_of(3);
    if prefer_all_siblings {
        if let Some(pid) = pick_bootstrap_pid(siblings_without_last.as_slice(), cycle) {
            return Some((pid, "runtime_thread_rr_registry_bound_pre_surface_handoff"));
        }
    }
    if let Some(pid) = pick_bootstrap_pid(runnable_without_last.as_slice(), cycle) {
        return Some((
            pid,
            "runtime_thread_rr_runnable_registry_bound_pre_surface_handoff",
        ));
    }
    if let Some(pid) = pick_bootstrap_pid(runnable_sibling_thread_pids.as_slice(), cycle) {
        return Some((
            pid,
            "runtime_thread_rr_runnable_registry_bound_pre_surface_handoff",
        ));
    }
    if let Some(pid) = pick_bootstrap_pid(siblings_without_last.as_slice(), cycle) {
        return Some((pid, "runtime_thread_rr_registry_bound_pre_surface_handoff"));
    }
    let target_policy = if target_is_runnable {
        "target_client_registry_bound_pre_surface_handoff_runnable"
    } else {
        "target_client_registry_bound_pre_surface_handoff"
    };
    Some((target_pid, target_policy))
}

fn registry_bound_pre_surface_response_consumer_candidates(
    target_pid: u32,
    leader_pid: u32,
    runnable_sibling_thread_pids: &[u32],
    sibling_thread_pids: &[u32],
) -> Vec<u32> {
    let mut candidates = Vec::new();
    for pid in sibling_thread_pids.iter().copied() {
        if !runnable_sibling_thread_pids.contains(&pid) {
            push_unique_pid(&mut candidates, pid);
        }
    }
    for pid in runnable_sibling_thread_pids.iter().copied() {
        push_unique_pid(&mut candidates, pid);
    }
    push_unique_pid(&mut candidates, target_pid);
    push_unique_pid(&mut candidates, leader_pid);
    candidates
}

fn resolved_activate_destination<'a>(
    own_ok: bool,
    expected: &'a str,
    dest_unique: &'a str,
) -> Option<&'a str> {
    if own_ok && !expected.is_empty() {
        Some(expected)
    } else if !dest_unique.is_empty() {
        Some(dest_unique)
    } else {
        None
    }
}

fn unresolved_responsive_path_activate_targets(found_path: &str) -> [(&str, &'static str); 2] {
    [
        (found_path, DBUS_APP_ACTIVATE_IFACE_FDO),
        (found_path, DBUS_APP_ACTIVATE_IFACE_GTK),
    ]
}

fn alternate_activate_iface_candidate(interface: &str) -> Option<&'static str> {
    if interface == DBUS_APP_ACTIVATE_IFACE_FDO {
        Some(DBUS_APP_ACTIVATE_IFACE_GTK)
    } else if interface == DBUS_APP_ACTIVATE_IFACE_GTK {
        Some(DBUS_APP_ACTIVATE_IFACE_FDO)
    } else {
        None
    }
}

fn parent_activation_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return None;
    }
    let idx = trimmed.rfind('/')?;
    if idx == 0 {
        Some(String::from("/"))
    } else {
        Some(String::from(&trimmed[..idx]))
    }
}

fn dbus_activate_reply_tracked_pre_window_creation_lane(
    st: &DbusActivationState,
    pre_window_progress_stall: bool,
) -> bool {
    !DBUS_ACTIVATION_NO_REPLY_ACTIVATE
        && (st.holds_activate_until_endpoint_resolved()
            || (pre_window_progress_stall && !st.has_resolved_endpoint()))
}

fn dbus_activate_flags_for_state(st: &DbusActivationState, pre_window_progress_stall: bool) -> u8 {
    if dbus_activate_reply_tracked_pre_window_creation_lane(st, pre_window_progress_stall) {
        0
    } else if DBUS_ACTIVATION_NO_REPLY_ACTIVATE {
        DBUS_FLAG_NO_REPLY_EXPECTED
    } else {
        0
    }
}

fn dbus_fallback_action_candidates(limit: usize) -> Vec<String> {
    let _ = limit;
    Vec::new()
}

fn dbus_action_name_has_explicit_scope(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("app.") || lower.starts_with("win.")
}

fn dbus_action_name_allowed_for_transport(
    name: &str,
    transport_iface: &str,
    actions_from_reply: bool,
) -> bool {
    actions_from_reply
        || transport_iface != DBUS_APP_ACTIVATE_IFACE_FDO
        || !dbus_action_name_has_explicit_scope(name)
}

fn dbus_action_name_for_transport_send(
    name: &str,
    transport_iface: &str,
    actions_from_reply: bool,
) -> String {
    if actions_from_reply || transport_iface != DBUS_GTK_ACTIONS_IFACE {
        return String::from(name);
    }
    dbus_fallback_unscoped_action_name(name)
}

fn dbus_fallback_unscoped_action_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("app.") || lower.starts_with("win.") {
        String::from(&name[4..])
    } else {
        String::from(name)
    }
}

fn dbus_fallback_action_name_matches_sent(candidate: &str, sent: &str) -> bool {
    candidate.eq_ignore_ascii_case(sent)
        || dbus_fallback_unscoped_action_name(candidate).eq_ignore_ascii_case(sent)
}

fn dbus_window_open_action_priority(name: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    if lower == "new-window" || lower == "app.new-window" || lower.contains("new-window") {
        0
    } else if lower == "activate" || lower == "app.activate" || lower.contains("activate") {
        1
    } else if lower == "open"
        || lower.contains("open")
        || lower == "show"
        || lower.contains("show")
        || lower == "launch"
        || lower.contains("launch")
    {
        2
    } else {
        3
    }
}

fn dbus_reply_window_open_action_candidates(actions: Vec<String>) -> Vec<String> {
    actions
        .into_iter()
        .filter(|name| dbus_window_open_action_priority(name.as_str()) <= 2)
        .collect()
}

fn dbus_action_safe_for_surface_only_pre_window_stall(name: &str) -> bool {
    dbus_window_open_action_priority(name) == 0
}

fn dbus_action_safe_for_pre_window_progress_stall(name: &str, surface_only_stall: bool) -> bool {
    if surface_only_stall {
        dbus_action_safe_for_surface_only_pre_window_stall(name)
    } else {
        dbus_window_open_action_priority(name) <= 1
    }
}

fn should_issue_reply_tracked_action_probe(
    actions: &[String],
    next_action_idx: usize,
    surface_only_stall: bool,
) -> bool {
    if actions.is_empty() {
        return false;
    }
    if surface_only_stall {
        let safe_surface_only_count = actions
            .iter()
            .filter(|name| dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()))
            .count();
        return safe_surface_only_count != 0
            && next_action_idx >= safe_surface_only_count
            && actions
                .iter()
                .skip(safe_surface_only_count)
                .any(|name| !dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()));
    }
    next_action_idx >= actions.len()
}

fn should_escalate_surface_only_action_sweep(actions: &[String], next_action_idx: usize) -> bool {
    if actions.is_empty() || next_action_idx < actions.len() {
        return false;
    }
    actions
        .iter()
        .all(|name| dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()))
}

fn should_release_surface_only_action_filter(actions: &[String], next_action_idx: usize) -> bool {
    should_escalate_surface_only_action_sweep(actions, next_action_idx)
        || should_issue_reply_tracked_action_probe(actions, next_action_idx, true)
}

fn preferred_reply_tracked_action_probe_name(
    actions: &[String],
    next_action_idx: usize,
    surface_only_stall: bool,
    transport_iface: &str,
    actions_from_reply: bool,
) -> Option<String> {
    if let Some(current) = actions.get(next_action_idx).filter(|name| {
        dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall)
            && dbus_action_name_allowed_for_transport(
                name.as_str(),
                transport_iface,
                actions_from_reply,
            )
    }) {
        return Some(current.clone());
    }
    actions
        .iter()
        .find(|name| {
            name.as_str().eq_ignore_ascii_case("new-window")
                && dbus_action_name_allowed_for_transport(
                    name.as_str(),
                    transport_iface,
                    actions_from_reply,
                )
        })
        .or_else(|| {
            actions.iter().find(|name| {
                let lower = name.as_str().to_ascii_lowercase();
                dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall)
                    && dbus_action_name_allowed_for_transport(
                        name.as_str(),
                        transport_iface,
                        actions_from_reply,
                    )
                    && !lower.starts_with("app.")
            })
        })
        .or_else(|| {
            actions.iter().find(|name| {
                name.as_str().eq_ignore_ascii_case("app.new-window")
                    && dbus_action_name_allowed_for_transport(
                        name.as_str(),
                        transport_iface,
                        actions_from_reply,
                    )
            })
        })
        .or_else(|| {
            actions.iter().find(|name| {
                dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall)
                    && dbus_action_name_allowed_for_transport(
                        name.as_str(),
                        transport_iface,
                        actions_from_reply,
                    )
            })
        })
        .or_else(|| {
            actions.iter().find(|name| {
                dbus_action_name_allowed_for_transport(
                    name.as_str(),
                    transport_iface,
                    actions_from_reply,
                )
            })
        })
        .cloned()
}

fn preferred_single_action_transport(
    st: &DbusActivationState,
    actions_list_iface: Option<&String>,
    surface_only_stall: bool,
) -> (String, String) {
    let current_action = st.actions.get(st.next_action_idx).map(|name| name.as_str());
    if !st.actions_from_reply
        && current_action.is_some_and(dbus_action_name_has_explicit_scope)
        && ((!st.actions_activate_iface.is_empty()
            && st.actions_activate_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
            && st.actions_activate_member.as_str() == DBUS_GTK_ACTIONS_ACTIVATE_MEMBER)
            || (!st.alt_actions_activate_iface.is_empty()
                && st.alt_actions_activate_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
                && st.alt_actions_activate_member.as_str() == DBUS_GTK_ACTIONS_ACTIVATE_MEMBER))
    {
        return (
            String::from(DBUS_GTK_ACTIONS_IFACE),
            String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER),
        );
    }
    if surface_only_stall {
        let primary = dbus_action_transport_for_dispatch(st, actions_list_iface);
        if !primary.0.is_empty() {
            return primary;
        }
    }
    if st.actions_activate_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
        && st.actions_activate_member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER
    {
        return (
            st.actions_activate_iface.clone(),
            st.actions_activate_member.clone(),
        );
    }
    if st.alt_actions_activate_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
        && st.alt_actions_activate_member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER
    {
        return (
            st.alt_actions_activate_iface.clone(),
            st.alt_actions_activate_member.clone(),
        );
    }
    dbus_action_transport_for_dispatch(st, actions_list_iface)
}

fn dbus_fdo_action_transport_available(st: &DbusActivationState) -> bool {
    (st.actions_activate_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
        && st.actions_activate_member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER)
        || (st.alt_actions_activate_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
            && st.alt_actions_activate_member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER)
}

fn dbus_gtk_action_transport_available(st: &DbusActivationState) -> bool {
    (st.actions_activate_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
        && st.actions_activate_member.as_str() == DBUS_GTK_ACTIONS_ACTIVATE_MEMBER)
        || (st.alt_actions_activate_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
            && st.alt_actions_activate_member.as_str() == DBUS_GTK_ACTIONS_ACTIVATE_MEMBER)
        || st.actions_list_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
}

fn preferred_provisional_surface_without_xdg_bind_single_action_transport(
    st: &DbusActivationState,
) -> (String, String) {
    if dbus_fdo_action_transport_available(st) {
        return (
            String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
            String::from(DBUS_APP_ACTIVATE_ACTION_MEMBER),
        );
    }
    if st.actions_from_reply && dbus_gtk_action_transport_available(st) {
        return (
            String::from(DBUS_GTK_ACTIONS_IFACE),
            String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER),
        );
    }
    (String::new(), String::new())
}

fn preferred_post_surface_fallback_recovery_action_transport(
    st: &DbusActivationState,
) -> (String, String) {
    if !dbus_gtk_action_transport_available(st) {
        return (String::new(), String::new());
    }
    (
        String::from(DBUS_GTK_ACTIONS_IFACE),
        String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER),
    )
}

fn preferred_provisional_surface_without_xdg_bind_probe_name(
    actions: &[String],
    transport_iface: &str,
) -> Option<String> {
    actions
        .iter()
        .find(|name| {
            name.as_str().eq_ignore_ascii_case("new-window")
                && dbus_action_name_allowed_for_transport(name.as_str(), transport_iface, false)
        })
        .or_else(|| {
            actions.iter().find(|name| {
                dbus_action_safe_for_surface_only_pre_window_stall(name.as_str())
                    && dbus_action_name_allowed_for_transport(name.as_str(), transport_iface, false)
            })
        })
        .cloned()
}

fn post_surface_fallback_recovery_initial_action_idx(actions: &[String]) -> Option<usize> {
    ["new-window", "win.new-window", "app.new-window"]
        .iter()
        .find_map(|preferred| {
            actions.iter().position(|name| {
                name.as_str().eq_ignore_ascii_case(preferred)
                    && dbus_action_safe_for_surface_only_pre_window_stall(name.as_str())
            })
        })
        .or_else(|| {
            actions.iter().position(|name| {
                dbus_action_name_has_explicit_scope(name.as_str())
                    && dbus_action_safe_for_surface_only_pre_window_stall(name.as_str())
            })
        })
        .or_else(|| {
            actions
                .iter()
                .position(|name| dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()))
        })
}

fn preferred_post_surface_fallback_recovery_action_name(
    actions: &[String],
    next_action_idx: usize,
) -> Option<String> {
    if actions.is_empty() {
        return None;
    }
    if let Some(name) = actions.iter().find(|name| {
        name.as_str().eq_ignore_ascii_case("new-window")
            && dbus_action_safe_for_surface_only_pre_window_stall(name.as_str())
    }) {
        return Some(name.clone());
    }
    let start_idx = min(next_action_idx, actions.len().saturating_sub(1));
    (0..actions.len())
        .map(|offset| (start_idx + offset) % actions.len())
        .find_map(|idx| {
            actions
                .get(idx)
                .filter(|name| dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()))
                .cloned()
        })
}

fn reseed_surface_only_action_sweep(limit: usize) -> (Vec<String>, usize) {
    let actions = dbus_fallback_action_candidates(limit);
    let next_action_idx = min(
        actions
            .iter()
            .take_while(|name| dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()))
            .count(),
        actions.len(),
    );
    (actions, next_action_idx)
}

fn clamp_next_action_idx_for_pre_window_progress_stall(
    actions: &[String],
    next_action_idx: usize,
    surface_only_stall: bool,
) -> usize {
    let safe_total = actions
        .iter()
        .filter(|name| {
            dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall)
        })
        .count();
    if safe_total == 0 {
        return min(next_action_idx, actions.len());
    }
    let safe_prefix = actions
        .iter()
        .take(min(next_action_idx, actions.len()))
        .filter(|name| {
            dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall)
        })
        .count();
    if safe_prefix >= safe_total {
        0
    } else {
        safe_prefix
    }
}

fn reprioritize_actions_for_pre_window_progress_stall(
    actions: &[String],
    next_action_idx: usize,
    limit: usize,
    surface_only_stall: bool,
) -> Vec<String> {
    if actions.is_empty() || next_action_idx >= actions.len() || limit == 0 {
        return actions.iter().take(limit).cloned().collect();
    }

    let safe_only: Vec<String> = actions
        .iter()
        .filter(|name| {
            dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall)
        })
        .take(limit)
        .cloned()
        .collect();
    if !safe_only.is_empty() {
        return safe_only;
    }

    let prefix_len = min(next_action_idx, limit);
    let mut out: Vec<String> = actions.iter().take(prefix_len).cloned().collect();
    if out.len() >= limit {
        return out;
    }

    let mut preferred = Vec::new();
    let mut fallback = Vec::new();
    for name in actions.iter().skip(next_action_idx) {
        if out.iter().any(|existing| existing == name) {
            continue;
        }
        if dbus_action_safe_for_pre_window_progress_stall(name.as_str(), surface_only_stall) {
            preferred.push(name.clone());
        } else {
            fallback.push(name.clone());
        }
    }
    preferred.sort_by_key(|name| dbus_window_open_action_priority(name.as_str()));
    fallback.sort_by_key(|name| dbus_window_open_action_priority(name.as_str()));

    for name in preferred.into_iter().chain(fallback.into_iter()) {
        if out.len() >= limit {
            break;
        }
        if !out.iter().any(|existing| existing == &name) {
            out.push(name);
        }
    }
    out
}

fn suppress_surface_only_pre_window_action_resend(
    clients: &[WaylandClient],
    activation_pid: u32,
    runtime_count: u32,
    stale_session_lingering: bool,
) -> bool {
    if activation_pid == 0 {
        return false;
    }
    let mut saw_surface_only = false;
    let mut saw_live_peer_pid = false;
    for client in clients.iter() {
        if !client_matches_activation_pid(client, activation_pid)
            || !client_pre_window_surface_only_substate(client)
        {
            continue;
        }
        saw_surface_only = true;
        if client.peer_pid != 0 {
            saw_live_peer_pid = true;
        }
    }
    saw_surface_only && (stale_session_lingering || (runtime_count == 0 && !saw_live_peer_pid))
}

fn should_clamp_post_hello_pre_surface_probe_pressure(
    hello_done: bool,
    has_matching_wayland_client: bool,
    found_iface: &str,
) -> bool {
    hello_done && !has_matching_wayland_client && found_iface.is_empty()
}

fn should_suppress_post_hello_pre_surface_activate_retry(
    clamp_probe_pressure: bool,
    found_path: &str,
    intro_sent: usize,
    inflight_intro: usize,
    oldest_intro_ms: u64,
) -> bool {
    if !clamp_probe_pressure || !found_path.is_empty() {
        return false;
    }
    if intro_sent == 0 && inflight_intro == 0 {
        return false;
    }
    // Only young no-client Introspect pressure can hold Activate here.
    // Once the oldest in-flight probe goes stale, libOS should let Activate run.
    let probe_age_ms = if inflight_intro != 0 {
        oldest_intro_ms
    } else {
        0
    };
    probe_age_ms < DBUS_ACTIVATION_NO_CLIENT_PRE_WINDOW_STALE_MS
}

fn should_suppress_no_client_post_activate_retry(
    has_matching_wayland_client: bool,
    runtime_pid: bool,
    no_client_activate_sent_ms: u64,
    now_ms: u64,
) -> bool {
    !has_matching_wayland_client
        && runtime_pid
        && no_client_activate_sent_ms != 0
        && (now_ms == 0
            || now_ms.saturating_sub(no_client_activate_sent_ms)
                < DBUS_ACTIVATION_NO_CLIENT_PRE_WINDOW_STALE_MS)
}

fn should_prioritize_surface_only_found_path_unresolved_introspect(
    has_matching_wayland_client: bool,
    surface_only_no_window_phase: bool,
    st: &DbusActivationState,
) -> bool {
    has_matching_wayland_client
        && surface_only_no_window_phase
        && st.holds_activate_until_endpoint_resolved()
}

fn dbus_action_step_interval_ms(pre_window_progress_stall: bool, surface_only_stall: bool) -> u64 {
    if pre_window_progress_stall {
        if surface_only_stall {
            DBUS_ACTIVATION_ACTIONS_LIST_REKICK_MS
        } else {
            DBUS_ACTIVATION_ACTION_STEP_INTERVAL_WINDOW_STALL_MS
        }
    } else {
        DBUS_ACTIVATION_ACTION_STEP_INTERVAL_MS
    }
}

fn dbus_action_sweep_fastpath_ready(st: &DbusActivationState) -> bool {
    !st.actions.is_empty() && st.next_action_idx > 0 && st.next_action_idx < st.actions.len()
}

fn dbus_action_activation_age_ms(now_ms: u64, st: &DbusActivationState) -> u64 {
    if now_ms == 0 || st.first_seen_ms == 0 {
        0
    } else {
        now_ms.saturating_sub(st.first_seen_ms)
    }
}

fn dbus_action_probe_ready(
    action_path: &str,
    oldest_activate_ms: u64,
    activation_age_ms: u64,
    last_error: &str,
    st: &DbusActivationState,
) -> bool {
    !action_path.is_empty()
        && (max(oldest_activate_ms, activation_age_ms)
            >= DBUS_ACTIVATION_ACTION_START_AFTER_ACTIVATE_MS
            || last_error.contains("InvalidArgs")
            || last_error.contains("UnknownMethod")
            || dbus_action_sweep_fastpath_ready(st))
}

fn dbus_actions_list_discovery_ready(
    action_path: &str,
    actions_list_iface: Option<&String>,
) -> bool {
    !action_path.is_empty() && actions_list_iface.is_some()
}

fn dbus_pre_activate_actions_list_attempted(
    oldest_actions_list_ms: u64,
    inflight_actions_list: usize,
    st: &DbusActivationState,
) -> bool {
    st.sent_pre_activate_actions_list
        || st.next_actions_list_ms != 0
        || inflight_actions_list != 0
        || oldest_actions_list_ms != 0
}

fn dbus_pre_activate_actions_list_stall_unblocks_activate(
    oldest_actions_list_ms: u64,
    inflight_actions_list: usize,
    st: &DbusActivationState,
) -> bool {
    if !st.actions_probe_ready() {
        return false;
    }
    let actions_list_attempted =
        dbus_pre_activate_actions_list_attempted(oldest_actions_list_ms, inflight_actions_list, st);
    actions_list_attempted
        && (inflight_actions_list == 0
            || oldest_actions_list_ms >= DBUS_ACTIVATION_ACTION_FALLBACK_AFTER_ACTIONS_LIST_MS)
}

fn dbus_provisional_surface_quiet_stale_floor_ms(provisional_surface_only_candidate: bool) -> u64 {
    if provisional_surface_only_candidate {
        DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS
    } else {
        0
    }
}

fn provisional_surface_without_xdg_bind_quiet_ms() -> u64 {
    max(
        DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS,
        WAYLAND_PROVISIONAL_SURFACE_FOCUS_GRACE_MS,
    )
}

fn provisional_surface_without_xdg_bind_plain_activate_quiet_ms() -> u64 {
    DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS
}

fn provisional_surface_retry_quiet_ms(
    provisional_surface_only_candidate: bool,
    provisional_surface_reply_contract_gap: bool,
    provisional_surface_xdg_bound: bool,
    actions_from_reply: bool,
) -> u64 {
    if provisional_surface_only_candidate && !provisional_surface_xdg_bound {
        // Once the app created only a bare wl_surface, let its own startup
        // finish before we re-enter any DBus action path. Live GTK imports
        // showed that reopening before the provisional focus grace reintroduced
        // win.new-window floods before xdg_wm_base bind ever landed.
        provisional_surface_without_xdg_bind_quiet_ms()
    } else if provisional_surface_reply_contract_gap && !actions_from_reply {
        DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_QUIET_MS
    } else {
        DBUS_ACTIVATION_PROVISIONAL_SURFACE_QUIET_MS
    }
}

fn dbus_relaxed_activate_stale_ms(
    stuck_break_activate_ms: u64,
    provisional_surface_only_candidate: bool,
    provisional_surface_without_xdg_bind: bool,
    no_client_wayland_connect_pending: bool,
) -> u64 {
    if provisional_surface_without_xdg_bind {
        return stuck_break_activate_ms;
    }
    max(
        max(
            dbus_provisional_surface_quiet_stale_floor_ms(provisional_surface_only_candidate),
            if no_client_wayland_connect_pending {
                DBUS_ACTIVATION_NO_CLIENT_PRE_WINDOW_STALE_MS
            } else {
                0
            },
        ),
        min(
            stuck_break_activate_ms,
            DBUS_ACTIVATION_RELAXED_ACTIVATE_STALE_MS,
        ),
    )
}

fn dbus_command_line_stale_ms(stuck_break_activate_ms: u64, pre_endpoint: bool) -> u64 {
    min(
        stuck_break_activate_ms,
        if pre_endpoint {
            DBUS_ACTIVATION_COMMAND_LINE_PRE_ENDPOINT_STALE_MS
        } else {
            DBUS_ACTIVATION_COMMAND_LINE_STALE_MS
        },
    )
}

fn dbus_relaxed_actions_list_stale_ms(
    stuck_break_action_ms: u64,
    post_xdg_bound_surface_role_pending: bool,
    provisional_surface_only_candidate: bool,
    provisional_surface_reply_contract_gap: bool,
    provisional_surface_without_xdg_bind: bool,
    no_client_wayland_connect_pending: bool,
) -> u64 {
    if post_xdg_bound_surface_role_pending {
        return stuck_break_action_ms;
    }
    if provisional_surface_without_xdg_bind {
        if provisional_surface_reply_contract_gap {
            return DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_MS;
        }
        return stuck_break_action_ms;
    }
    max(
        max(
            dbus_provisional_surface_quiet_stale_floor_ms(provisional_surface_only_candidate),
            if no_client_wayland_connect_pending {
                DBUS_ACTIVATION_NO_CLIENT_PRE_WINDOW_STALE_MS
            } else {
                0
            },
        ),
        min(
            stuck_break_action_ms,
            if provisional_surface_reply_contract_gap {
                DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_MS
            } else {
                DBUS_ACTIVATION_RELAXED_ACTIONS_LIST_STALE_MS
            },
        ),
    )
}

fn dbus_relaxed_action_trigger_stale_ms(
    stuck_break_action_ms: u64,
    provisional_surface_reply_contract_gap: bool,
    no_client_wayland_connect_pending: bool,
    provisional_surface_without_xdg_bind: bool,
    _session_manager_bootstrap_settled: bool,
) -> u64 {
    let post_surface_quiet_floor_ms = if provisional_surface_without_xdg_bind {
        // A bare wl_surface means the application has entered its Wayland
        // bootstrap, but has not bound xdg_wm_base yet. Keep the first
        // reply-tracked ActionTrigger quiet for the whole post-surface handoff
        // window even if SessionManager AddMatch/GetNameOwner already settled;
        // live traces showed the early 1.5s stale-drop loop starved xdg bind.
        DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS
    } else {
        0
    };
    max(
        max(
            if no_client_wayland_connect_pending {
                DBUS_ACTIVATION_NO_CLIENT_PRE_WINDOW_STALE_MS
            } else {
                0
            },
            post_surface_quiet_floor_ms,
        ),
        min(
            stuck_break_action_ms,
            if provisional_surface_reply_contract_gap {
                DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_MS
            } else {
                DBUS_ACTIVATION_RELAXED_ACTION_TRIGGER_STALE_MS
            },
        ),
    )
}

fn should_limit_no_client_plain_activate_fanout(
    has_matching_wayland_client: bool,
    inflight_actions_list: usize,
    st: &DbusActivationState,
) -> bool {
    !has_matching_wayland_client && inflight_actions_list != 0 && st.actions.is_empty()
}

fn dbus_action_burst_budget(
    pre_window_progress_stall: bool,
    surface_only_stall: bool,
    no_reply_action_trigger: bool,
) -> usize {
    if surface_only_stall {
        return 1;
    }
    if pre_window_progress_stall && no_reply_action_trigger {
        DBUS_ACTIVATION_ACTION_BURST_WINDOW_STALL
    } else {
        1
    }
}

fn no_client_pre_window_actions_fallback_ready(
    has_matching_wayland_client: bool,
    hold_actions_for_resolution: bool,
    action_probe_ready: bool,
    actions_endpoint_known: bool,
    has_explicit_action_transport: bool,
    inflight_actions_list: usize,
    oldest_actions_list_ms: u64,
) -> bool {
    !has_matching_wayland_client
        && !hold_actions_for_resolution
        && action_probe_ready
        && actions_endpoint_known
        && has_explicit_action_transport
        && inflight_actions_list > 0
        && oldest_actions_list_ms >= DBUS_ACTIVATION_ACTION_FALLBACK_AFTER_ACTIONS_LIST_MS
}

fn no_client_pre_window_action_dispatch_ready(
    has_matching_wayland_client: bool,
    hold_actions_for_resolution: bool,
    action_probe_ready: bool,
    has_explicit_action_transport: bool,
    has_actions: bool,
    fallback_ready: bool,
) -> bool {
    !has_matching_wayland_client
        && !hold_actions_for_resolution
        && action_probe_ready
        && has_explicit_action_transport
        && (has_actions || fallback_ready)
}

fn should_clamp_resolved_prewindow_new_window_resend(
    action_dispatch_ready: bool,
    pre_window_surface_only_stall: bool,
    no_reply_action_trigger: bool,
    st: &DbusActivationState,
    action_name: &str,
) -> bool {
    let lower = action_name.to_ascii_lowercase();
    action_dispatch_ready
        && pre_window_surface_only_stall
        && no_reply_action_trigger
        && st.has_resolved_endpoint()
        && lower == "new-window"
}

fn should_hold_surface_only_found_path_unresolved_action_trigger_for_introspect(
    prioritize_found_path_unresolved_introspect: bool,
    action_iface: &str,
    inflight_intro: usize,
    intro_sent: usize,
    action_name: &str,
) -> bool {
    prioritize_found_path_unresolved_introspect
        && action_iface == DBUS_GTK_ACTIONS_IFACE
        && (inflight_intro != 0 || intro_sent != 0)
        && dbus_action_safe_for_surface_only_pre_window_stall(action_name)
}

fn allow_unresolved_activate_after_responsive_path_stall(
    surface_only_no_window_phase: bool,
    oldest_intro_ms: u64,
    st: &DbusActivationState,
) -> bool {
    surface_only_no_window_phase
        && oldest_intro_ms >= DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS
        && st.holds_activate_until_endpoint_resolved()
        && st.learned_path_source == DbusEndpointLearnSource::Ping
}

fn expected_gtk_style_activation_target(
    expected: &str,
    derived_path: &str,
    found_path: &str,
) -> bool {
    expected.starts_with("org.gtk.")
        || derived_path.starts_with("/org/gtk/")
        || found_path.starts_with("/org/gtk/")
}

struct ExpectedGtkCommandLineContext<'a> {
    expected: &'a str,
    derived_path: &'a str,
    has_hello_done_dbus_peer: bool,
    has_destination: bool,
    st: &'a DbusActivationState,
}

#[derive(Clone, Copy)]
struct DbusCommandLineInflight {
    inflight_command_line: usize,
    inflight_intro: usize,
    inflight_ping: usize,
}

#[derive(Clone, Copy)]
struct DbusCommandLineDropped {
    dropped_command_line: usize,
    dropped_intro: usize,
    dropped_ping: usize,
}

#[derive(Clone, Copy)]
struct DbusCommandLineOldestMs {
    oldest_intro_ms: u64,
    oldest_ping_ms: u64,
}

fn expected_gtk_initial_command_line_ready(
    context: &ExpectedGtkCommandLineContext<'_>,
    inflight: DbusCommandLineInflight,
) -> bool {
    let pending_probe_allows_first_flight = context.st.pending_probe_path.is_empty()
        || context.st.pending_probe_path.as_str() == context.derived_path;
    let pending_ping_allows_first_flight = context.st.pending_ping_path.is_empty()
        || context.st.pending_ping_path.as_str() == context.derived_path;
    context.has_hello_done_dbus_peer
        && context.has_destination
        && !context.expected.is_empty()
        && !context.derived_path.is_empty()
        && context.st.command_line_sent_ms == 0
        && inflight.inflight_command_line == 0
        && inflight.inflight_intro == 0
        && inflight.inflight_ping == 0
        && !context.st.activate_started
        && context.st.tries == 0
        && !context.st.has_resolved_endpoint()
        && pending_probe_allows_first_flight
        && pending_ping_allows_first_flight
        && expected_gtk_style_activation_target(
            context.expected,
            context.derived_path,
            context.st.found_path.as_str(),
        )
}

fn expected_gtk_pre_endpoint_command_line_ready(
    context: &ExpectedGtkCommandLineContext<'_>,
    inflight: DbusCommandLineInflight,
    dropped: DbusCommandLineDropped,
    oldest_ms: DbusCommandLineOldestMs,
) -> bool {
    if !context.has_hello_done_dbus_peer
        || !context.has_destination
        || context.expected.is_empty()
        || context.derived_path.is_empty()
        || context.st.command_line_sent_ms != 0
        || inflight.inflight_command_line != 0
        || context.st.has_resolved_endpoint()
        || !expected_gtk_style_activation_target(
            context.expected,
            context.derived_path,
            context.st.found_path.as_str(),
        )
    {
        return false;
    }
    let stale_discovery = dropped.dropped_intro != 0
        || dropped.dropped_ping != 0
        || (inflight.inflight_intro != 0
            && oldest_ms.oldest_intro_ms >= DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS)
        || (inflight.inflight_ping != 0
            && oldest_ms.oldest_ping_ms >= DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS);
    if !stale_discovery {
        return false;
    }
    true
}

fn expected_gtk_post_resolution_command_line_retry_ready(
    context: &ExpectedGtkCommandLineContext<'_>,
    inflight_command_line: usize,
    dropped_command_line: usize,
    surface_or_pre_window_stall: bool,
) -> bool {
    context.has_hello_done_dbus_peer
        && context.has_destination
        && !context.expected.is_empty()
        && !context.derived_path.is_empty()
        && context.st.command_line_sent_ms != 0
        && context.st.command_line_post_resolution_retry_ms == 0
        && (dropped_command_line != 0 || context.st.command_line_stale_drop_count != 0)
        && inflight_command_line == 0
        && surface_or_pre_window_stall
        && context.st.has_resolved_endpoint()
        && context.st.found_path.as_str() == context.derived_path
        && context.st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
        && context.st.gtk_command_line_supported
        && expected_gtk_style_activation_target(
            context.expected,
            context.derived_path,
            context.st.found_path.as_str(),
        )
}

fn expected_gtk_pre_endpoint_command_line_retry_ready(
    context: &ExpectedGtkCommandLineContext<'_>,
    inflight_command_line: usize,
    dropped_command_line: usize,
    pre_endpoint_retry_surface_progress: bool,
) -> bool {
    context.has_hello_done_dbus_peer
        && context.has_destination
        && !context.expected.is_empty()
        && !context.derived_path.is_empty()
        && context.st.command_line_sent_ms != 0
        && context.st.command_line_pre_endpoint_retry_ms == 0
        && (dropped_command_line != 0 || context.st.command_line_stale_drop_count != 0)
        && inflight_command_line == 0
        && !context.st.has_resolved_endpoint()
        && pre_endpoint_retry_surface_progress
        && expected_gtk_style_activation_target(
            context.expected,
            context.derived_path,
            context.st.found_path.as_str(),
        )
}

fn expected_gtk_surface_no_xdg_command_line_missing_activate_ready(
    expected: &str,
    derived_path: &str,
    st: &DbusActivationState,
    surface_no_xdg_xdg_bind_pending: bool,
    inflight_command_line: usize,
    dropped_command_line: usize,
) -> bool {
    surface_no_xdg_xdg_bind_pending
        && !expected.is_empty()
        && !derived_path.is_empty()
        && st.command_line_sent_ms != 0
        && st.surface_no_xdg_command_line_activate_ms == 0
        && (dropped_command_line != 0
            || st.command_line_stale_drop_count != 0
            || (st.command_line_pre_endpoint_retry_ms != 0 && inflight_command_line != 0))
        && expected_gtk_style_activation_target(expected, derived_path, st.found_path.as_str())
}

fn expected_gtk_command_line_resolution_pending(
    context: &ExpectedGtkCommandLineContext<'_>,
    inflight: DbusCommandLineInflight,
    intro_sent: usize,
    oldest_ms: DbusCommandLineOldestMs,
) -> bool {
    if !context.has_hello_done_dbus_peer
        || context.expected.is_empty()
        || context.st.command_line_sent_ms != 0
        || context.st.gtk_command_line_supported
        || context.st.has_resolved_endpoint()
    {
        return false;
    }
    if !expected_gtk_style_activation_target(
        context.expected,
        context.derived_path,
        context.st.found_path.as_str(),
    ) {
        return false;
    }
    let fresh_intro_discovery = intro_sent != 0
        || (inflight.inflight_intro != 0
            && oldest_ms.oldest_intro_ms < DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS);
    let fresh_ping_discovery = inflight.inflight_ping != 0
        && oldest_ms.oldest_ping_ms < DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS;
    let pending_gtk_discovery_path = |path: &str| {
        DbusActivationState::is_responsive_activation_path(path)
            && (path == context.derived_path || path.starts_with("/org/gtk/"))
    };
    let gtk_discovery_pending = (context.st.holds_activate_until_endpoint_resolved()
        && pending_gtk_discovery_path(context.st.found_path.as_str()))
        || pending_gtk_discovery_path(context.st.pending_probe_path.as_str())
        || pending_gtk_discovery_path(context.st.pending_ping_path.as_str());
    let pending_discovery_fresh = gtk_discovery_pending
        && oldest_ms.oldest_intro_ms < DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS
        && oldest_ms.oldest_ping_ms < DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS;
    fresh_intro_discovery || fresh_ping_discovery || pending_discovery_fresh
}

fn dbus_action_flags_for_state(_st: &DbusActivationState, _pre_window_progress_stall: bool) -> u8 {
    if DBUS_ACTIVATION_NO_REPLY_ACTION_TRIGGER {
        DBUS_FLAG_NO_REPLY_EXPECTED
    } else {
        0
    }
}

fn dbus_actions_sender_override(
    _pre_window_progress_stall: bool,
    _action_iface: &str,
    reply_expected: bool,
    activate_sender_override: Option<&'static str>,
    activate_sender_mode_label: &'static str,
) -> (Option<&'static str>, &'static str) {
    if reply_expected {
        return (DBUS_APP_ACTIVATE_SENDER_APP_CALLER, "launcher");
    }
    match DBUS_ACTIONS_SENDER_MODE {
        DbusActionsSenderMode::Bus => (DBUS_APP_ACTIVATE_SENDER_BUS, "bus"),
        DbusActionsSenderMode::MatchActivate => {
            (activate_sender_override, activate_sender_mode_label)
        }
    }
}

fn dbus_activate_sender_override(reply_expected: bool) -> (Option<&'static str>, &'static str) {
    if reply_expected {
        return (DBUS_APP_ACTIVATE_SENDER_APP_CALLER, "launcher");
    }
    match DBUS_ACTIVATE_SENDER_MODE {
        DbusActivateSenderMode::Bus => (DBUS_APP_ACTIVATE_SENDER_BUS, "bus"),
        DbusActivateSenderMode::Launcher => (DBUS_APP_ACTIVATE_SENDER_LAUNCHER, "launcher"),
    }
}

fn surface_no_xdg_sender_recovery_ready(
    provisional_surface_without_xdg_bind: bool,
    stale_or_dropped_app_level_call: bool,
    active_reply_for_kind: usize,
) -> bool {
    provisional_surface_without_xdg_bind
        && stale_or_dropped_app_level_call
        && active_reply_for_kind == 0
}

fn dbus_sender_override_for_surface_no_xdg_recovery(
    reply_expected: bool,
    surface_no_xdg_sender_recovery_ready: bool,
    default_sender_override: Option<&'static str>,
    default_sender_mode_label: &'static str,
) -> (Option<&'static str>, &'static str) {
    if reply_expected && surface_no_xdg_sender_recovery_ready {
        // App-level activation calls must use a unique-name caller. GLib can
        // treat org.freedesktop.DBus as the bus service itself rather than as
        // a valid application caller; prior live evidence recovered replies
        // with a coherent synthetic launcher unique name.
        return (DBUS_APP_ACTIVATE_SENDER_APP_CALLER, "launcher_recovery");
    }
    (default_sender_override, default_sender_mode_label)
}

fn dbus_command_line_sender_override(
    reply_expected: bool,
    bootstrap_or_recovery_ready: bool,
    default_sender_override: Option<&'static str>,
    default_sender_mode_label: &'static str,
) -> (Option<&'static str>, &'static str) {
    if reply_expected {
        // GApplication CommandLine is a launcher handoff. Live GTK traces showed
        // bus-sender CommandLine calls can be accepted on the wire but never
        // replied to, leaving the app in a pre-xdg surface-only state.
        return (
            DBUS_APP_ACTIVATE_SENDER_LAUNCHER,
            if bootstrap_or_recovery_ready {
                "launcher_command_line"
            } else {
                "launcher_command_line_initial"
            },
        );
    }
    (default_sender_override, default_sender_mode_label)
}

fn dbus_action_transport_for_dispatch(
    st: &DbusActivationState,
    actions_list_iface: Option<&String>,
) -> (String, String) {
    let mut action_iface = if !st.actions_activate_iface.is_empty() {
        st.actions_activate_iface.clone()
    } else if let Some(iface) = actions_list_iface {
        iface.clone()
    } else {
        String::new()
    };
    if action_iface.is_empty() {
        return (String::new(), String::new());
    }
    let action_member = if !st.actions_activate_member.is_empty() {
        st.actions_activate_member.clone()
    } else if action_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO {
        String::from(DBUS_APP_ACTIVATE_ACTION_MEMBER)
    } else {
        String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER)
    };

    if action_iface.as_str() == DBUS_GTK_ACTIONS_IFACE && !st.actions_from_reply {
        if st.alt_actions_activate_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
            && st.alt_actions_activate_member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER
        {
            return (
                st.alt_actions_activate_iface.clone(),
                st.alt_actions_activate_member.clone(),
            );
        }
        if st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO {
            return (
                String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
                String::from(DBUS_APP_ACTIVATE_ACTION_MEMBER),
            );
        }
        return (String::new(), String::new());
    }

    (action_iface, action_member)
}

fn dbus_action_transport_available_for_dispatch(
    st: &DbusActivationState,
    actions_list_iface: Option<&String>,
) -> bool {
    let (action_iface, action_member) = dbus_action_transport_for_dispatch(st, actions_list_iface);
    !action_iface.is_empty() && !action_member.is_empty()
}

fn dbus_alt_action_transport_for_pre_window_progress_stall(
    st: &DbusActivationState,
    action_iface: &str,
    action_member: &str,
) -> Option<(String, String)> {
    if action_iface != DBUS_GTK_ACTIONS_IFACE
        || action_member != DBUS_GTK_ACTIONS_ACTIVATE_MEMBER
        || st.found_iface.as_str() != DBUS_APP_ACTIVATE_IFACE_FDO
    {
        return None;
    }
    if st.alt_actions_activate_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
        && st.alt_actions_activate_member.as_str() == DBUS_APP_ACTIVATE_ACTION_MEMBER
    {
        return Some((
            st.alt_actions_activate_iface.clone(),
            st.alt_actions_activate_member.clone(),
        ));
    }
    Some((
        String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
        String::from(DBUS_APP_ACTIVATE_ACTION_MEMBER),
    ))
}

fn dbus_reply_probe_alt_action_transport_for_pre_window_progress_stall(
    st: &DbusActivationState,
    action_iface: &str,
    action_member: &str,
) -> Option<(String, String)> {
    if let Some(alt) =
        dbus_alt_action_transport_for_pre_window_progress_stall(st, action_iface, action_member)
    {
        return Some(alt);
    }
    if action_iface != DBUS_APP_ACTIVATE_IFACE_FDO
        || action_member != DBUS_APP_ACTIVATE_ACTION_MEMBER
    {
        return None;
    }
    if st.actions_activate_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
        && st.actions_activate_member.as_str() == DBUS_GTK_ACTIONS_ACTIVATE_MEMBER
    {
        return Some((
            st.actions_activate_iface.clone(),
            st.actions_activate_member.clone(),
        ));
    }
    if st.alt_actions_activate_iface.as_str() == DBUS_GTK_ACTIONS_IFACE
        && st.alt_actions_activate_member.as_str() == DBUS_GTK_ACTIONS_ACTIVATE_MEMBER
    {
        return Some((
            st.alt_actions_activate_iface.clone(),
            st.alt_actions_activate_member.clone(),
        ));
    }
    if st.actions_list_iface.as_str() == DBUS_GTK_ACTIONS_IFACE {
        return Some((
            String::from(DBUS_GTK_ACTIONS_IFACE),
            String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER),
        ));
    }
    None
}

fn dbus_alt_action_transport_for_retry_stall(
    pre_window_progress_stall: bool,
    st: &DbusActivationState,
    action_iface: &str,
    action_member: &str,
) -> Option<(String, String)> {
    if !pre_window_progress_stall {
        return None;
    }
    dbus_alt_action_transport_for_pre_window_progress_stall(st, action_iface, action_member)
}

fn clamp_next_action_ms_for_pre_window_progress_stall(
    next_action_ms: u64,
    now_ms: u64,
    surface_only_stall: bool,
) -> u64 {
    if next_action_ms == 0 || now_ms == 0 {
        return next_action_ms;
    }
    min(
        next_action_ms,
        now_ms.saturating_add(dbus_action_step_interval_ms(true, surface_only_stall)),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DbusEndpointErrClass {
    #[default]
    None,
    MissingObject,
    UnknownMethod,
    UnknownInterface,
    InvalidArgs,
    Timeout,
}

impl DbusEndpointErrClass {
    fn as_str(self) -> &'static str {
        match self {
            DbusEndpointErrClass::None => "none",
            DbusEndpointErrClass::MissingObject => "missing_object",
            DbusEndpointErrClass::UnknownMethod => "unknown_method",
            DbusEndpointErrClass::UnknownInterface => "unknown_interface",
            DbusEndpointErrClass::InvalidArgs => "invalid_args",
            DbusEndpointErrClass::Timeout => "timeout",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DbusEndpointLearnSource {
    #[default]
    None,
    Ping,
    Introspect,
    ActivateOk,
    ActivateInvalidArgs,
}

impl DbusEndpointLearnSource {
    fn as_str(self) -> &'static str {
        match self {
            DbusEndpointLearnSource::None => "none",
            DbusEndpointLearnSource::Ping => "ping",
            DbusEndpointLearnSource::Introspect => "introspect",
            DbusEndpointLearnSource::ActivateOk => "activate_ok",
            DbusEndpointLearnSource::ActivateInvalidArgs => "activate_invalidargs",
        }
    }
}

fn classify_endpoint_error(err: &str, detail: &str) -> DbusEndpointErrClass {
    let missing_object = err.ends_with("UnknownObject")
        || detail.contains("Object does not exist")
        || detail.contains("does not exist at path")
        || detail.contains("No such object");
    if missing_object {
        DbusEndpointErrClass::MissingObject
    } else if err.ends_with("UnknownInterface") {
        DbusEndpointErrClass::UnknownInterface
    } else if err.ends_with("UnknownMethod") {
        DbusEndpointErrClass::UnknownMethod
    } else if err.ends_with("InvalidArgs") {
        DbusEndpointErrClass::InvalidArgs
    } else if err.contains("Timeout")
        || detail.contains("timed out")
        || detail.contains("Timed out")
    {
        DbusEndpointErrClass::Timeout
    } else {
        DbusEndpointErrClass::None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ClientStateFingerprint {
    pid_hint: u32,
    state_hint: ProcStateV1,
    app_hash: u64,
    app_len: u8,
    surface_count: u32,
    toplevel_count: u32,
    commit_total: u64,
    portal_events: u32,
    ime_events: u32,
    dbus_events: u32,
    active: bool,
    configured: bool,
}

use dbus_probe_policy::DbusServerCallKind;

fn dbus_server_call_kind_str(kind: DbusServerCallKind) -> &'static str {
    match kind {
        DbusServerCallKind::Introspect => "introspect",
        DbusServerCallKind::IntrospectProbe => "introspect_probe",
        DbusServerCallKind::Activate => "activate",
        DbusServerCallKind::ActivateBadArgs => "activate_badargs",
        DbusServerCallKind::CommandLine => "command_line",
        DbusServerCallKind::Ping => "ping",
        DbusServerCallKind::ActionsList => "actions_list",
        DbusServerCallKind::ActionsListBadArgs => "actions_list_badargs",
        DbusServerCallKind::ActionsBadMethod => "actions_badmethod",
        DbusServerCallKind::ActionTrigger => "action_trigger",
    }
}

fn dbus_name_is_synthetic_launcher(name: &str) -> bool {
    dbus_synthetic_unique_spec_for_name(name)
        .map(|spec| spec.kind == SyntheticDbusUniqueKind::Launcher)
        .unwrap_or(false)
}

fn dbus_reply_synthetic_relation(sender: &str, destination: &str) -> Option<&'static str> {
    if dbus_name_is_synthetic_launcher(destination) {
        Some("synthetic_dest")
    } else if dbus_name_is_synthetic_launcher(sender) {
        Some("synthetic_sender")
    } else {
        None
    }
}

fn should_log_dbus_synthetic_reply_diag() -> bool {
    let count = DBUS_SYNTHETIC_REPLY_DIAG_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    count <= 64 || count.is_power_of_two()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusStuckBackoffKind {
    Introspect,
    Activate,
    Ping,
    Action,
}

fn dbus_stuck_backoff_kind(kind: DbusServerCallKind) -> DbusStuckBackoffKind {
    match kind {
        DbusServerCallKind::Introspect | DbusServerCallKind::IntrospectProbe => {
            DbusStuckBackoffKind::Introspect
        }
        DbusServerCallKind::Activate | DbusServerCallKind::CommandLine => {
            DbusStuckBackoffKind::Activate
        }
        DbusServerCallKind::Ping => DbusStuckBackoffKind::Ping,
        DbusServerCallKind::ActionsList
        | DbusServerCallKind::ActionsListBadArgs
        | DbusServerCallKind::ActionsBadMethod
        | DbusServerCallKind::ActionTrigger
        | DbusServerCallKind::ActivateBadArgs => DbusStuckBackoffKind::Action,
    }
}

fn dbus_stuck_backoff_base_ms(kind: DbusStuckBackoffKind) -> u64 {
    match kind {
        DbusStuckBackoffKind::Introspect => DBUS_SERVER_CALL_STUCK_BREAK_MS_INTROSPECT,
        DbusStuckBackoffKind::Activate => DBUS_SERVER_CALL_STUCK_BREAK_MS_ACTIVATE,
        DbusStuckBackoffKind::Ping => DBUS_SERVER_CALL_STUCK_BREAK_MS_PING,
        DbusStuckBackoffKind::Action => DBUS_SERVER_CALL_STUCK_BREAK_MS_ACTION,
    }
}

fn dbus_stuck_backoff_limit_ms(base_ms: u64, step: u8) -> u64 {
    let mut limit = base_ms;
    let mut rounds = step.min(8);
    while rounds > 0 {
        limit = limit.saturating_mul(2);
        rounds -= 1;
    }
    min(limit, DBUS_SERVER_CALL_STUCK_BREAK_MS_MAX)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusActivateDestinationMode {
    UniqueOnly,
    WellKnownOnly,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusActivateSenderMode {
    Bus,
    Launcher,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusPingSenderMode {
    Bus,
    MatchActivate,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusActionsSenderMode {
    Bus,
    MatchActivate,
}

const DBUS_ACTIVATE_DESTINATION_MODE: DbusActivateDestinationMode =
    DbusActivateDestinationMode::Both;
const DBUS_ACTIVATE_SENDER_MODE: DbusActivateSenderMode = DbusActivateSenderMode::Bus;
const DBUS_PING_SENDER_MODE: DbusPingSenderMode = DbusPingSenderMode::Bus;
const DBUS_ACTIONS_SENDER_MODE: DbusActionsSenderMode = DbusActionsSenderMode::Bus;

#[derive(Clone)]
struct DbusServerCall {
    kind: DbusServerCallKind,
    target_pid: u32,
    target_unique_id: u32,
    destination: String,
    path: String,
    interface: String,
    member: String,
    action_name: String,
    sent_ms: u64,
    stale: bool,
    stale_mark_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct DbusServerCallKey {
    connection_unique_id: u32,
    serial: u32,
}

impl DbusServerCallKey {
    const fn new(connection_unique_id: u32, serial: u32) -> Self {
        Self {
            connection_unique_id,
            serial,
        }
    }
}

#[derive(Clone, Default)]
struct DbusActivationState {
    first_seen_ms: u64,
    next_try_ms: u64,
    last_throttle_log_ms: u64,
    next_ping_ms: u64,
    next_probe_ms: u64,
    tries: u8,
    activate_round: u8,
    activate_dest_round: u8,
    activate_started: bool,
    pre_xdg_bind_registry_activate_sent: bool,
    probe_round: u8,
    probe_queue: VecDeque<String>,
    probe_seen: BTreeSet<String>,
    probe_inited: bool,
    found_path: String,
    found_iface: String,
    pending_probe_path: String,
    pending_ping_path: String,
    pending_alt_iface: String,
    suppressed_path: String,
    suppressed_iface: String,
    suppressed_until_ms: u64,
    actions_list_iface: String,
    actions_activate_iface: String,
    actions_activate_member: String,
    alt_actions_activate_iface: String,
    alt_actions_activate_member: String,
    gtk_command_line_supported: bool,
    command_line_sent_ms: u64,
    command_line_private_callback_ms: u64,
    command_line_stale_drop_count: u8,
    command_line_pre_endpoint_retry_ms: u64,
    command_line_post_resolution_retry_ms: u64,
    surface_no_xdg_command_line_activate_ms: u64,
    actions: Vec<String>,
    actions_from_reply: bool,
    actions_reply_names: Vec<String>,
    actions_fallback_seeded: bool,
    actions_list_reply_seen_count: u32,
    actions_list_reply_selected_count: u32,
    actions_list_reply_stale_count: u32,
    post_surface_actions_list_proof_probe_sent: bool,
    sent_pre_activate_actions_list: bool,
    bad_activate_probe_sent: bool,
    bad_actions_probe_sent: bool,
    bad_actions_badargs_probe_sent: bool,
    action_reply_probe_sent: bool,
    stuck_backoff_intro_step: u8,
    stuck_backoff_activate_step: u8,
    stuck_backoff_ping_step: u8,
    stuck_backoff_action_step: u8,
    last_stuck_diag_ms: u64,
    next_actions_list_ms: u64,
    next_action_ms: u64,
    next_action_idx: usize,
    actions_list_stale_drop_count: u8,
    session_manager_add_match_ms: u64,
    session_manager_get_name_owner_ms: u64,
    post_surface_action_handoff_sent_ms: u64,
    post_surface_action_handoff_progress_ms: u64,
    post_surface_fallback_recovery_sent_ms: u64,
    no_client_activate_sent_ms: u64,
    no_dbus_orphan_ms: u64,
    next_no_dbus_retry_ms: u64,
    last_error: String,
    last_error_class: DbusEndpointErrClass,
    learned_path_source: DbusEndpointLearnSource,
    learned_iface_source: DbusEndpointLearnSource,
    stale_reply_ignored_count: u32,
    endpoint_reprobe_count: u32,
    endpoint_promote_count: u32,
}

impl DbusActivationState {
    fn is_responsive_activation_path(path: &str) -> bool {
        !path.is_empty() && path != "/"
    }

    fn clear_invalid_responsive_path(&mut self) -> bool {
        if self.found_path.is_empty()
            || Self::is_responsive_activation_path(self.found_path.as_str())
        {
            return false;
        }
        self.clear_found_path_and_resolution();
        self.last_error.clear();
        self.last_error_class = DbusEndpointErrClass::None;
        self.next_ping_ms = 0;
        self.next_probe_ms = 0;
        true
    }

    fn stuck_backoff_step(&self, kind: DbusStuckBackoffKind) -> u8 {
        match kind {
            DbusStuckBackoffKind::Introspect => self.stuck_backoff_intro_step,
            DbusStuckBackoffKind::Activate => self.stuck_backoff_activate_step,
            DbusStuckBackoffKind::Ping => self.stuck_backoff_ping_step,
            DbusStuckBackoffKind::Action => self.stuck_backoff_action_step,
        }
    }

    fn reset_stuck_backoff_for_call_kind(&mut self, call_kind: DbusServerCallKind) {
        match dbus_stuck_backoff_kind(call_kind) {
            DbusStuckBackoffKind::Introspect => self.stuck_backoff_intro_step = 0,
            DbusStuckBackoffKind::Activate => self.stuck_backoff_activate_step = 0,
            DbusStuckBackoffKind::Ping => self.stuck_backoff_ping_step = 0,
            DbusStuckBackoffKind::Action => self.stuck_backoff_action_step = 0,
        }
    }

    fn bump_stuck_backoff_for_call_kind(&mut self, call_kind: DbusServerCallKind) {
        match dbus_stuck_backoff_kind(call_kind) {
            DbusStuckBackoffKind::Introspect => {
                self.stuck_backoff_intro_step = self.stuck_backoff_intro_step.saturating_add(1)
            }
            DbusStuckBackoffKind::Activate => {
                self.stuck_backoff_activate_step =
                    self.stuck_backoff_activate_step.saturating_add(1)
            }
            DbusStuckBackoffKind::Ping => {
                self.stuck_backoff_ping_step = self.stuck_backoff_ping_step.saturating_add(1)
            }
            DbusStuckBackoffKind::Action => {
                self.stuck_backoff_action_step = self.stuck_backoff_action_step.saturating_add(1)
            }
        }
    }

    fn handle_activate_stuck_drop_backoff(&mut self) {
        if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
            self.bump_stuck_backoff_for_call_kind(DbusServerCallKind::Activate);
        } else {
            // Relaxed mode relies on short stale windows for repeated Activate retries.
            // Carrying strict-style exponential backoff here quickly turns a 1.5s stale
            // window into minute-scale waits and starves post-surface recovery.
            self.reset_stuck_backoff_for_call_kind(DbusServerCallKind::Activate);
        }
    }

    fn clear_action_reply_probe_latch(&mut self) {
        self.action_reply_probe_sent = false;
    }

    fn note_session_manager_add_match(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.session_manager_add_match_ms, now_ms)
    }

    fn note_session_manager_get_name_owner(&mut self, now_ms: u64) -> bool {
        set_first_seen_ms(&mut self.session_manager_get_name_owner_ms, now_ms)
    }

    fn note_post_surface_action_handoff_sent(&mut self, now_ms: u64) -> bool {
        let changed = set_first_seen_ms(&mut self.post_surface_action_handoff_sent_ms, now_ms);
        if self.post_surface_action_handoff_progress_ms == 0 && now_ms != 0 {
            self.post_surface_action_handoff_progress_ms = now_ms;
            return true;
        }
        changed
    }

    fn note_post_surface_action_handoff_progress(&mut self, now_ms: u64) -> bool {
        if now_ms == 0 || !self.post_surface_action_handoff_active() {
            return false;
        }
        if self.post_surface_action_handoff_progress_ms == now_ms {
            return false;
        }
        self.post_surface_action_handoff_progress_ms = now_ms;
        true
    }

    fn note_no_dbus_orphan(&mut self, now_ms: u64) -> bool {
        let first = self.no_dbus_orphan_ms == 0;
        if first {
            self.no_dbus_orphan_ms = now_ms;
        }
        if now_ms == 0 {
            self.next_no_dbus_retry_ms = 0;
            return first;
        }
        if self.next_no_dbus_retry_ms != 0 && now_ms < self.next_no_dbus_retry_ms {
            return false;
        }
        self.next_no_dbus_retry_ms = now_ms.saturating_add(DBUS_ACTIVATION_NO_DBUS_ORPHAN_RETRY_MS);
        true
    }

    fn no_dbus_orphan_pending(&self) -> bool {
        self.no_dbus_orphan_ms != 0
    }

    fn no_dbus_orphan_backoff_active(&self, now_ms: u64) -> bool {
        self.no_dbus_orphan_pending()
            && now_ms != 0
            && self.next_no_dbus_retry_ms != 0
            && now_ms < self.next_no_dbus_retry_ms
    }

    fn clear_no_dbus_orphan(&mut self) -> bool {
        if !self.no_dbus_orphan_pending() && self.next_no_dbus_retry_ms == 0 {
            return false;
        }
        self.no_dbus_orphan_ms = 0;
        self.next_no_dbus_retry_ms = 0;
        true
    }

    fn reopen_actions_list_discovery(&mut self) {
        self.next_actions_list_ms = 0;
        self.next_try_ms = 0;
    }

    fn rearm_provisional_surface_reply_contract_rekick(
        &mut self,
        now_ms: u64,
        quiet_deadline_ms: u64,
    ) -> bool {
        if now_ms == 0 {
            return false;
        }
        let rekick_ms = if quiet_deadline_ms > now_ms {
            quiet_deadline_ms
        } else {
            now_ms.saturating_add(DBUS_ACTIVATION_ACTIONS_LIST_REKICK_MS)
        };
        let mut changed = false;
        if self.next_try_ms > rekick_ms {
            self.next_try_ms = rekick_ms;
            changed = true;
        }
        if self.next_actions_list_ms > rekick_ms {
            self.next_actions_list_ms = rekick_ms;
            changed = true;
        }
        changed
    }

    fn handle_actions_list_stuck_drop_backoff(&mut self) {
        if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
            self.bump_stuck_backoff_for_call_kind(DbusServerCallKind::ActionsList);
        } else {
            self.reset_stuck_backoff_for_call_kind(DbusServerCallKind::ActionsList);
        }
        self.actions_list_stale_drop_count = self.actions_list_stale_drop_count.saturating_add(1);
        self.reopen_actions_list_discovery();
    }

    fn handle_action_trigger_stuck_drop_backoff(
        &mut self,
        keep_reply_probe_action_idx: bool,
        keep_reply_probe_latch: bool,
    ) {
        let advance_fallback_probe_alias = self.action_reply_probe_sent;
        if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
            self.bump_stuck_backoff_for_call_kind(DbusServerCallKind::ActionTrigger);
        } else {
            self.reset_stuck_backoff_for_call_kind(DbusServerCallKind::ActionTrigger);
        }
        if !keep_reply_probe_latch {
            self.clear_action_reply_probe_latch();
        }
        self.next_action_ms = 0;
        if advance_fallback_probe_alias && !keep_reply_probe_action_idx {
            self.advance_fallback_reply_probe_action_idx();
        }
    }

    fn stuck_break_ms_for_call_kind(&self, call_kind: DbusServerCallKind) -> u64 {
        let kind = dbus_stuck_backoff_kind(call_kind);
        dbus_stuck_backoff_limit_ms(
            dbus_stuck_backoff_base_ms(kind),
            self.stuck_backoff_step(kind),
        )
    }

    fn max_stuck_break_ms_tuple(&self) -> (u64, u64, u64, u64) {
        (
            self.stuck_break_ms_for_call_kind(DbusServerCallKind::Introspect),
            self.stuck_break_ms_for_call_kind(DbusServerCallKind::Activate),
            self.stuck_break_ms_for_call_kind(DbusServerCallKind::Ping),
            self.stuck_break_ms_for_call_kind(DbusServerCallKind::ActionsList),
        )
    }

    fn ensure_probe_inited(&mut self, derived_path: &str) {
        if self.probe_inited {
            return;
        }
        self.probe_inited = true;
        self.probe_queue.clear();
        self.probe_seen.clear();

        self.push_probe_path("/");
        self.push_probe_path("/org");
        self.push_probe_path("/org/gtk");
        self.push_probe_path("/org/freedesktop");

        // Add prefixes of the derived path (/org, /org/test, /org/test/sync, ...).
        let mut accum = String::new();
        for part in derived_path.split('/').filter(|p| !p.is_empty()) {
            accum.push('/');
            accum.push_str(part);
            self.push_probe_path(accum.as_str());
        }
        self.push_probe_path(derived_path);

        // Legacy/fixed activation roots are lower priority than app-derived paths.
        self.push_probe_path(DBUS_APP_ACTIVATE_PATH_GTK_ANON);
        self.push_probe_path(DBUS_APP_ACTIVATE_PATH_FDO_ANON);
        self.push_probe_path(DBUS_APP_ACTIVATE_PATH_GTK);
        self.push_probe_path(DBUS_APP_ACTIVATE_PATH_FDO);
    }

    fn push_probe_path(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        if self.probe_seen.len() >= DBUS_ACTIVATION_MAX_PROBE_PATHS {
            return;
        }
        if !self.probe_seen.insert(String::from(path)) {
            return;
        }
        if self.probe_queue.len() >= DBUS_ACTIVATION_MAX_PROBE_PATHS {
            return;
        }
        self.probe_queue.push_back(String::from(path));
    }

    fn prioritize_probe_path(&mut self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        if let Some(pos) = self
            .probe_queue
            .iter()
            .position(|queued| queued.as_str() == path)
        {
            if pos == 0 {
                return false;
            }
            let Some(existing) = self.probe_queue.remove(pos) else {
                return false;
            };
            self.probe_queue.push_front(existing);
            return true;
        }
        if self.probe_queue.len() >= DBUS_ACTIVATION_MAX_PROBE_PATHS {
            return false;
        }
        let inserted = self.probe_seen.insert(String::from(path));
        self.probe_queue.push_front(String::from(path));
        inserted || self.probe_queue.front().is_some()
    }

    fn clear_found_endpoint_resolution(&mut self) {
        self.found_iface.clear();
        self.learned_iface_source = DbusEndpointLearnSource::None;
        self.actions_list_iface.clear();
        self.actions_activate_iface.clear();
        self.actions_activate_member.clear();
        self.alt_actions_activate_iface.clear();
        self.alt_actions_activate_member.clear();
        self.gtk_command_line_supported = false;
        self.actions.clear();
        self.actions_from_reply = false;
        self.actions_reply_names.clear();
        self.actions_fallback_seeded = false;
        self.actions_list_reply_seen_count = 0;
        self.actions_list_reply_selected_count = 0;
        self.actions_list_reply_stale_count = 0;
        self.post_surface_actions_list_proof_probe_sent = false;
        self.sent_pre_activate_actions_list = false;
        self.bad_activate_probe_sent = false;
        self.bad_actions_probe_sent = false;
        self.bad_actions_badargs_probe_sent = false;
        self.action_reply_probe_sent = false;
        self.next_action_idx = 0;
        self.next_action_ms = 0;
        self.next_actions_list_ms = 0;
        self.actions_list_stale_drop_count = 0;
        self.post_surface_action_handoff_sent_ms = 0;
        self.post_surface_action_handoff_progress_ms = 0;
        self.post_surface_fallback_recovery_sent_ms = 0;
        self.command_line_private_callback_ms = 0;
        self.command_line_post_resolution_retry_ms = 0;
        self.surface_no_xdg_command_line_activate_ms = 0;
    }

    fn clear_found_path_and_resolution(&mut self) {
        self.found_path.clear();
        self.learned_path_source = DbusEndpointLearnSource::None;
        self.clear_found_endpoint_resolution();
    }

    fn commit_found_path(&mut self, path: &str, source: DbusEndpointLearnSource) -> bool {
        if !Self::is_responsive_activation_path(path) {
            if Self::is_responsive_activation_path(self.found_path.as_str()) {
                let current = self.found_path.clone();
                let _ = self.prioritize_probe_path(current.as_str());
            }
            return self.clear_invalid_responsive_path();
        }
        let mut changed = false;
        if self.found_path.as_str() != path {
            self.found_path = String::from(path);
            self.clear_found_endpoint_resolution();
            changed = true;
        }
        if self.learned_path_source != source {
            self.learned_path_source = source;
            changed = true;
        }
        if self.pending_ping_path.as_str() == path {
            self.pending_ping_path.clear();
        }
        if self.pending_probe_path.as_str() == path {
            self.pending_probe_path.clear();
        }
        if changed {
            self.endpoint_promote_count = self.endpoint_promote_count.saturating_add(1);
        }
        changed
    }

    fn commit_found_iface(
        &mut self,
        path: &str,
        iface: &str,
        source: DbusEndpointLearnSource,
    ) -> bool {
        if iface.is_empty() {
            return false;
        }
        let mut changed = self.commit_found_path(path, source);
        if self.found_iface.as_str() != iface {
            self.found_iface = String::from(iface);
            changed = true;
        }
        if self.learned_iface_source != source {
            self.learned_iface_source = source;
            changed = true;
        }
        if self.pending_alt_iface.as_str() == iface {
            self.pending_alt_iface.clear();
        }
        if changed {
            self.endpoint_promote_count = self.endpoint_promote_count.saturating_add(1);
        }
        changed
    }

    fn note_responsive_path(&mut self, path: &str) -> bool {
        if !Self::is_responsive_activation_path(path) {
            let changed = self.clear_invalid_responsive_path();
            if !changed {
                let keep_path = self.found_path.clone();
                if Self::is_responsive_activation_path(keep_path.as_str()) {
                    let _ = self.prioritize_probe_path(keep_path.as_str());
                }
            }
            return changed;
        }
        let mut changed = self.commit_found_path(path, DbusEndpointLearnSource::Ping);
        if self.prioritize_probe_path(path) {
            changed = true;
        }
        if self.next_probe_ms != 0 {
            self.next_probe_ms = 0;
            changed = true;
        }
        changed
    }

    fn seed_expected_gtk_activation_path(&mut self, derived_path: &str) -> bool {
        if derived_path.is_empty() || derived_path == "/" {
            return false;
        }
        let mut changed = false;
        if self.found_path.as_str() == derived_path && !self.found_iface.is_empty() {
            self.clear_found_endpoint_resolution();
            changed = true;
        }
        self.ensure_probe_inited(derived_path);
        if self.note_responsive_path(derived_path) {
            changed = true;
        }
        if self.pending_probe_path.as_str() != derived_path {
            self.pending_probe_path = String::from(derived_path);
            changed = true;
        }
        if self.pending_ping_path.as_str() != derived_path {
            self.pending_ping_path = String::from(derived_path);
            changed = true;
        }
        if !self.pending_alt_iface.is_empty() {
            self.pending_alt_iface.clear();
            changed = true;
        }
        if self.activate_started {
            self.activate_started = false;
            changed = true;
        }
        if self.activate_round != 0 {
            self.activate_round = 0;
            changed = true;
        }
        if self.activate_dest_round != 0 {
            self.activate_dest_round = 0;
            changed = true;
        }
        if self.next_try_ms != 0 {
            self.next_try_ms = 0;
            changed = true;
        }
        if self.actions_list_iface.as_str() != DBUS_GTK_ACTIONS_IFACE {
            self.actions_list_iface = String::from(DBUS_GTK_ACTIONS_IFACE);
            changed = true;
        }
        if self.actions_activate_iface.as_str() != DBUS_GTK_ACTIONS_IFACE {
            self.actions_activate_iface = String::from(DBUS_GTK_ACTIONS_IFACE);
            changed = true;
        }
        if self.actions_activate_member.as_str() != DBUS_GTK_ACTIONS_ACTIVATE_MEMBER {
            self.actions_activate_member = String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER);
            changed = true;
        }
        if !self.last_error.is_empty() || self.last_error_class != DbusEndpointErrClass::None {
            self.last_error.clear();
            self.last_error_class = DbusEndpointErrClass::None;
            changed = true;
        }
        changed
    }

    fn expected_gtk_activation_path_seed_needed(&self, derived_path: &str) -> bool {
        if derived_path.is_empty() || derived_path == "/" {
            return false;
        }
        if self.found_path.as_str() != derived_path {
            return true;
        }
        if !self.found_iface.is_empty() {
            return true;
        }
        self.actions_list_iface.as_str() != DBUS_GTK_ACTIONS_IFACE
            || self.actions_activate_iface.as_str() != DBUS_GTK_ACTIONS_IFACE
            || self.actions_activate_member.as_str() != DBUS_GTK_ACTIONS_ACTIVATE_MEMBER
    }

    fn priority_introspect_path(&mut self) -> Option<String> {
        if Self::is_responsive_activation_path(self.pending_probe_path.as_str()) {
            let path = self.pending_probe_path.clone();
            let _ = self.prioritize_probe_path(path.as_str());
            return Some(path);
        }
        if !Self::is_responsive_activation_path(self.found_path.as_str())
            || !self.found_iface.is_empty()
        {
            return None;
        }
        let path = self.found_path.clone();
        let _ = self.prioritize_probe_path(path.as_str());
        Some(path)
    }

    fn should_resolve_endpoint_from_introspect_path(&self, path: &str) -> bool {
        Self::is_responsive_activation_path(path)
            && (self.found_path.is_empty() || self.found_path.as_str() == path)
    }

    fn has_resolved_endpoint(&self) -> bool {
        Self::is_responsive_activation_path(self.found_path.as_str())
            && !self.found_iface.is_empty()
    }

    fn has_gtk_application_endpoint(&self) -> bool {
        Self::is_responsive_activation_path(self.found_path.as_str())
            && (self.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_GTK
                || self.gtk_command_line_supported)
    }

    fn command_line_dispatch_ready(&self) -> bool {
        self.command_line_sent_ms == 0 && self.has_gtk_application_endpoint()
    }

    fn note_command_line_sent(&mut self, now_ms: u64) -> bool {
        if self.command_line_sent_ms != 0 {
            return false;
        }
        self.command_line_sent_ms = first_seen_mark(now_ms);
        true
    }

    fn note_command_line_private_callback(&mut self, now_ms: u64) -> bool {
        if self.command_line_private_callback_ms != 0 {
            return false;
        }
        self.command_line_private_callback_ms = first_seen_mark(now_ms);
        true
    }

    fn note_command_line_stale_drop(&mut self) {
        self.command_line_stale_drop_count = self.command_line_stale_drop_count.saturating_add(1);
    }

    fn note_command_line_pre_endpoint_retry_sent(&mut self, now_ms: u64) -> bool {
        if self.command_line_pre_endpoint_retry_ms != 0 {
            return false;
        }
        self.command_line_pre_endpoint_retry_ms = first_seen_mark(now_ms);
        self.command_line_stale_drop_count = 0;
        true
    }

    fn note_command_line_post_resolution_retry_sent(&mut self, now_ms: u64) -> bool {
        if self.command_line_post_resolution_retry_ms != 0 {
            return false;
        }
        self.command_line_post_resolution_retry_ms = first_seen_mark(now_ms);
        self.command_line_stale_drop_count = 0;
        true
    }

    fn note_surface_no_xdg_command_line_activate_sent(&mut self, now_ms: u64) -> bool {
        if self.surface_no_xdg_command_line_activate_ms != 0 {
            return false;
        }
        self.surface_no_xdg_command_line_activate_ms = first_seen_mark(now_ms);
        true
    }

    fn holds_activate_until_endpoint_resolved(&self) -> bool {
        Self::is_responsive_activation_path(self.found_path.as_str()) && self.found_iface.is_empty()
    }

    fn holds_actions_until_endpoint_resolved(&self, derived_path: &str) -> bool {
        self.holds_activate_until_endpoint_resolved()
            && !(self.actions_probe_ready() && self.found_path.as_str() == derived_path)
    }

    fn actions_probe_ready(&self) -> bool {
        Self::is_responsive_activation_path(self.found_path.as_str())
            && !self.actions_list_iface.is_empty()
    }

    fn actions_reply_contract_pending(&self) -> bool {
        self.actions_probe_ready() && !self.actions_from_reply
    }

    fn post_surface_action_handoff_active(&self) -> bool {
        self.post_surface_action_handoff_sent_ms != 0 && !self.actions_from_reply
    }

    fn post_surface_action_handoff_progress_pending(&self, now_ms: u64) -> bool {
        if !self.post_surface_action_handoff_active() {
            return false;
        }
        let anchor_ms = max(
            self.post_surface_action_handoff_sent_ms,
            self.post_surface_action_handoff_progress_ms,
        );
        if anchor_ms == 0 {
            return false;
        }
        if now_ms == 0 {
            return true;
        }
        now_ms < anchor_ms.saturating_add(DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS)
    }

    fn prepare_post_surface_fallback_recovery_sweep(&mut self) -> bool {
        if !self.actions_from_reply {
            return false;
        }
        let mut changed = false;
        if !self.post_surface_fallback_recovery_sent() {
            if let Some(idx) =
                post_surface_fallback_recovery_initial_action_idx(self.actions.as_slice())
            {
                if self.next_action_idx != idx {
                    self.next_action_idx = idx;
                    changed = true;
                }
            }
        } else if self.next_action_idx >= self.actions.len() && !self.actions.is_empty() {
            self.next_action_idx = 0;
            changed = true;
        }
        if self.next_action_ms != 0 {
            self.next_action_ms = 0;
            changed = true;
        }
        if self.next_try_ms != 0 {
            self.next_try_ms = 0;
            changed = true;
        }
        changed
    }

    fn advance_post_surface_fallback_recovery_action_idx(&mut self, action_name: &str) {
        if self.actions.is_empty() {
            return;
        }
        let window_alias_indices = self
            .actions
            .iter()
            .enumerate()
            .filter_map(|(idx, name)| {
                dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()).then_some(idx)
            })
            .collect::<Vec<_>>();
        if window_alias_indices.is_empty() {
            self.next_action_idx = if self.next_action_idx + 1 < self.actions.len() {
                self.next_action_idx + 1
            } else {
                0
            };
            return;
        }
        let current_idx = self
            .actions
            .get(self.next_action_idx)
            .filter(|name| dbus_fallback_action_name_matches_sent(name.as_str(), action_name))
            .map(|_| self.next_action_idx)
            .or_else(|| {
                self.actions.iter().position(|name| {
                    dbus_fallback_action_name_matches_sent(name.as_str(), action_name)
                })
            })
            .unwrap_or(window_alias_indices[0]);
        let current_pos = window_alias_indices
            .iter()
            .position(|idx| *idx == current_idx)
            .unwrap_or(0);
        self.next_action_idx = window_alias_indices[(current_pos + 1) % window_alias_indices.len()];
    }

    fn note_post_surface_fallback_recovery_sent(&mut self, now_ms: u64, action_name: &str) -> bool {
        let changed = if now_ms == 0 || self.post_surface_fallback_recovery_sent_ms == now_ms {
            false
        } else {
            self.post_surface_fallback_recovery_sent_ms = now_ms;
            true
        };
        self.advance_post_surface_fallback_recovery_action_idx(action_name);
        changed
    }

    fn post_surface_fallback_recovery_sent(&self) -> bool {
        self.post_surface_fallback_recovery_sent_ms != 0
    }

    fn actions_provenance_label(&self) -> &'static str {
        if self.actions_from_reply {
            "reply"
        } else {
            "fallback"
        }
    }

    fn reply_backed_action_name_allowed(&self, action_name: &str) -> bool {
        self.actions_from_reply
            && self
                .actions_reply_names
                .iter()
                .any(|name| dbus_fallback_action_name_matches_sent(name.as_str(), action_name))
    }

    fn action_trigger_semantic_proof_ready_for_surface_no_xdg(
        &self,
        surface_no_xdg: bool,
        action_name: &str,
    ) -> bool {
        !surface_no_xdg
            || self.action_trigger_surface_no_xdg_proof_label(surface_no_xdg, action_name)
                == "reply_backed_surface_no_xdg"
    }

    fn action_trigger_surface_no_xdg_proof_label(
        &self,
        surface_no_xdg: bool,
        action_name: &str,
    ) -> &'static str {
        if !surface_no_xdg {
            return "not_applicable";
        }
        if action_name.is_empty() {
            return "action_empty_surface_no_xdg";
        }
        if self.reply_backed_action_name_allowed(action_name) {
            return "reply_backed_surface_no_xdg";
        }
        if self.actions_from_reply {
            return "reply_action_mismatch_surface_no_xdg";
        }
        if self.actions_list_reply_stale_count != 0 {
            return "actions_list_proof_stale_surface_no_xdg";
        }
        if self.actions_list_reply_seen_count != 0 {
            return "actions_list_proof_empty_surface_no_xdg";
        }
        if self.actions_reply_contract_pending() {
            return "reply_contract_pending_surface_no_xdg";
        }
        "fallback_unproven_surface_no_xdg"
    }

    fn promote_reply_backed_gtk_transport(&mut self) -> bool {
        if !self.actions_from_reply || self.actions_reply_names.is_empty() {
            return false;
        }
        if self.actions_activate_iface.as_str() != DBUS_APP_ACTIVATE_IFACE_FDO
            || self.actions_activate_member.as_str() != DBUS_APP_ACTIVATE_ACTION_MEMBER
            || self.alt_actions_activate_iface.as_str() != DBUS_GTK_ACTIONS_IFACE
            || self.alt_actions_activate_member.as_str() != DBUS_GTK_ACTIONS_ACTIVATE_MEMBER
        {
            return false;
        }
        core::mem::swap(
            &mut self.actions_activate_iface,
            &mut self.alt_actions_activate_iface,
        );
        core::mem::swap(
            &mut self.actions_activate_member,
            &mut self.alt_actions_activate_member,
        );
        true
    }

    fn note_actions_list_reply(
        &mut self,
        selected: Vec<String>,
        stale: bool,
        _surface_no_xdg: bool,
    ) -> bool {
        self.actions_list_reply_seen_count = self.actions_list_reply_seen_count.saturating_add(1);
        if stale {
            self.actions_list_reply_stale_count =
                self.actions_list_reply_stale_count.saturating_add(1);
            return false;
        }
        self.actions_from_reply = !selected.is_empty();
        self.actions_list_reply_selected_count = selected.len() as u32;
        self.actions_reply_names = if self.actions_from_reply {
            selected.clone()
        } else {
            Vec::new()
        };
        self.actions = selected;
        self.actions_fallback_seeded = false;
        self.next_action_idx = 0;
        self.next_action_ms = 0;
        self.actions_list_stale_drop_count = 0;
        self.promote_reply_backed_gtk_transport()
    }

    fn note_fallback_actions_seeded(&mut self, actions: Vec<String>) {
        if actions.is_empty() {
            self.actions.clear();
            self.actions_from_reply = false;
            self.actions_reply_names.clear();
            self.actions_fallback_seeded = false;
            self.next_action_idx = 0;
            self.next_action_ms = 0;
            return;
        }
        self.actions = actions;
        self.actions_from_reply = false;
        self.actions_reply_names.clear();
        self.actions_fallback_seeded = true;
        self.next_action_idx = 0;
        self.next_action_ms = 0;
    }

    fn reply_contract_fallback_action_dispatch_ready(&self) -> bool {
        self.actions_from_reply
    }

    fn reply_contract_fallback_action_dispatch_ready_for_surface_candidate(
        &self,
        surface_without_xdg_surface: bool,
    ) -> bool {
        let _ = surface_without_xdg_surface;
        self.actions_from_reply
    }

    fn xdg_bound_surface_role_pending_actions_list_probe_ready(
        post_xdg_bound_surface_role_pending: bool,
        st: &DbusActivationState,
    ) -> bool {
        post_xdg_bound_surface_role_pending
            && st.actions_reply_contract_pending()
            && !st.found_path.is_empty()
            && !st.actions_list_iface.is_empty()
    }

    fn advance_fallback_reply_probe_action_idx(&mut self) {
        if self.actions_from_reply || self.actions.is_empty() {
            return;
        }
        let first_priority_zero = self.actions.iter().enumerate().find_map(|(idx, name)| {
            (dbus_window_open_action_priority(name.as_str()) == 0).then_some(idx)
        });
        let first_priority_one = self.actions.iter().enumerate().find_map(|(idx, name)| {
            (dbus_window_open_action_priority(name.as_str()) == 1).then_some(idx)
        });
        match self
            .actions
            .get(self.next_action_idx)
            .map(|name| dbus_window_open_action_priority(name.as_str()))
        {
            Some(0) if first_priority_one.is_some() => {
                self.next_action_idx = first_priority_one.unwrap_or(self.next_action_idx);
                return;
            }
            Some(1) if first_priority_zero.is_some() => {
                self.next_action_idx = first_priority_zero.unwrap_or(self.next_action_idx);
                return;
            }
            _ => {}
        }
        let window_alias_indices = self
            .actions
            .iter()
            .enumerate()
            .filter_map(|(idx, name)| {
                dbus_action_safe_for_surface_only_pre_window_stall(name.as_str()).then_some(idx)
            })
            .collect::<Vec<_>>();
        if window_alias_indices.is_empty() {
            self.next_action_idx = if self.next_action_idx + 1 < self.actions.len() {
                self.next_action_idx + 1
            } else {
                0
            };
            return;
        }
        let current_pos = window_alias_indices
            .iter()
            .position(|idx| *idx == self.next_action_idx)
            .unwrap_or(0);
        self.next_action_idx = window_alias_indices[(current_pos + 1) % window_alias_indices.len()];
    }

    fn clamp_next_try_for_introspect_rekick(&mut self, now_ms: u64) -> bool {
        if now_ms == 0 {
            return false;
        }
        let rekick_ms = now_ms.saturating_add(DBUS_ACTIVATION_ACTIONS_LIST_REKICK_MS);
        if self.next_try_ms == 0 || self.next_try_ms <= rekick_ms {
            return false;
        }
        self.next_try_ms = rekick_ms;
        true
    }

    fn suppress_endpoint_tuple(&mut self, path: &str, iface: &str, now_ms: u64) {
        self.suppressed_path = String::from(path);
        self.suppressed_iface = String::from(iface);
        self.suppressed_until_ms = if now_ms == 0 {
            0
        } else {
            now_ms.saturating_add(DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS)
        };
    }

    fn suppressed_exact_tuple(&self, path: &str, iface: &str, now_ms: u64) -> bool {
        if self.suppressed_path.is_empty()
            || self.suppressed_iface.is_empty()
            || self.suppressed_path.as_str() != path
            || self.suppressed_iface.as_str() != iface
        {
            return false;
        }
        self.suppressed_until_ms == 0 || now_ms == 0 || now_ms < self.suppressed_until_ms
    }

    fn schedule_parent_probe(&mut self, path: &str, now_ms: u64) {
        self.pending_ping_path.clear();
        self.pending_alt_iface.clear();
        self.pending_probe_path = parent_activation_path(path).unwrap_or_default();
        self.next_probe_ms = 0;
        self.next_ping_ms = 0;
        self.endpoint_reprobe_count = self.endpoint_reprobe_count.saturating_add(1);
        if now_ms == 0 {
            self.suppressed_until_ms = 0;
        }
    }

    fn schedule_same_path_ping_and_probe(
        &mut self,
        path: &str,
        alt_iface: Option<&str>,
        _now_ms: u64,
    ) {
        self.pending_probe_path = String::from(path);
        self.pending_ping_path = String::from(path);
        self.pending_alt_iface = alt_iface.unwrap_or("").into();
        self.next_probe_ms = 0;
        self.next_ping_ms = 0;
        self.endpoint_reprobe_count = self.endpoint_reprobe_count.saturating_add(1);
    }

    fn preferred_ping_path<'a>(&'a self, derived_path: &'a str) -> &'a str {
        if Self::is_responsive_activation_path(self.pending_ping_path.as_str()) {
            self.pending_ping_path.as_str()
        } else if !self.found_path.is_empty() {
            self.found_path.as_str()
        } else {
            derived_path
        }
    }

    fn enqueue_child_nodes_from_introspect(&mut self, parent: &str, xml: &str) -> usize {
        let nodes = dbus_introspect_extract_nodes(xml, DBUS_ACTIVATION_MAX_NEW_NODES);
        let mut added = 0usize;
        for name in nodes.into_iter() {
            if added >= DBUS_ACTIVATION_MAX_NEW_NODES {
                break;
            }
            if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                continue;
            }
            let child = if parent == "/" {
                alloc::format!("/{}", name)
            } else {
                alloc::format!("{}/{}", parent, name)
            };
            if self.probe_seen.len() >= DBUS_ACTIVATION_MAX_PROBE_PATHS {
                break;
            }
            if self.probe_seen.insert(child.clone()) {
                if self.probe_queue.len() >= DBUS_ACTIVATION_MAX_PROBE_PATHS {
                    break;
                }
                self.probe_queue.push_back(child);
                added = added.saturating_add(1);
            }
        }
        added
    }
}

fn observe_activation_pid_match(client: &WaylandClient, activation_pid: u32) -> ActivationPidMatch {
    #[cfg(feature = "gtk-cold-search119")]
    let mut work = libos_common::gtk_startup_boundary152::PidWork {
        calls: 1,
        candidates: u64::from(activation_pid != 0),
        ..Default::default()
    };
    let normalize = |pid: u32| {
        #[cfg(feature = "gtk-cold-search119")]
        {
            work.normalizations += 1;
            // tgid_of(nonzero) calls the actual proc-stats facade exactly once.
            #[cfg(not(test))]
            if pid != 0 {
                work.proc_stats_queries += 1;
            }
        }
        normalize_peer_pid_to_runtime_tgid(pid)
    };
    let result =
        activation_pid_match_with(client.peer_pid, client.pid_hint, activation_pid, normalize);
    #[cfg(feature = "gtk-cold-search119")]
    crate::runtime::tasks::gtk_cold_search119::startup_pid_work(0, work);
    result
}

fn client_matches_activation_pid(client: &WaylandClient, activation_pid: u32) -> bool {
    matches!(
        observe_activation_pid_match(client, activation_pid),
        ActivationPidMatch::Matched
    )
}

fn bootstrap_target_related_to_wayland_client_tgid(
    client: &WaylandClient,
    target_pid: u32,
) -> bool {
    #[cfg(feature = "gtk-cold-search119")]
    let mut work = libos_common::gtk_startup_boundary152::PidWork {
        calls: 1,
        candidates: u64::from(target_pid != 0),
        ..Default::default()
    };
    let normalize = |pid: u32| {
        #[cfg(feature = "gtk-cold-search119")]
        {
            work.normalizations += 1;
            // tgid_of(nonzero) calls the actual proc-stats facade exactly once.
            #[cfg(not(test))]
            if pid != 0 {
                work.proc_stats_queries += 1;
            }
        }
        normalize_peer_pid_to_runtime_tgid(pid)
    };
    let result = related_pid_match_with(
        target_pid,
        || observe_activation_pid_match(client, target_pid),
        normalize,
    );
    #[cfg(feature = "gtk-cold-search119")]
    crate::runtime::tasks::gtk_cold_search119::startup_pid_work(1, work);
    result
}

struct WaylandRuntime {
    listener_fd: i32,
    listener_ready: bool,
    ready_epoch: u64,
    ready_set_ms: u64,
    ready_signal_count: u64,
    runtime_register_attempt_count: u64,
    runtime_register_last_err: i32,
    attach_attempt_count: u64,
    attach_success_count: u64,
    attach_fail_count: u64,
    attach_last_err: i32,
    attach_last_accept_ms: u64,
    first_attach_ms: u64,
    first_surface_ms: u64,
    first_xdg_surface_ms: u64,
    first_toplevel_ms: u64,
    first_configure_ms: u64,
    first_ack_ms: u64,
    first_commit_ms: u64,
    first_map_ms: u64,
    dbus_listener_fd: i32,
    dbus_listener_ready: bool,
    dbus_clients: Vec<DbusClient>,
    dbus_io_cursor: usize,
    dbus_owned_names: BTreeMap<String, DbusOwnedName>,
    dbus_match_rules: BTreeMap<u32, Vec<DbusMatchRule>>,
    dbus_auto_activated_names: BTreeSet<String>,
    dbus_auto_activated_pids: BTreeSet<u32>,
    dbus_activation_state: BTreeMap<u32, DbusActivationState>,
    dbus_server_calls: BTreeMap<DbusServerCallKey, DbusServerCall>,
    dbus_method_calls: u32,
    session_services_mode: SessionServicesMode,
    session_services_mode_logged: bool,
    expected_app_id: [u8; WAYLAND_APP_ID_MAX],
    expected_app_id_len: u8,
    expected_app_id_seq: u64,
    next_dbus_unique_id: u32,
    next_client_tag: u32,
    #[cfg(not(feature = "mac-graphics-workload"))]
    seat: ClientSeat,
    clients: Vec<WaylandClient>,
    retired_presentable_surface_replay_clients: Vec<WaylandClient>,
    last_state_emit_ms: u64,
    last_proc_refresh_ms: u64,
    last_expected_app_id_hint_poll_ms: u64,
    last_error_log_ms: u64,
    last_dbus_watchdog_ms: u64,
    last_activation_keepalive_log_ms: u64,
    activation_keepalive_seq: u64,
    runtime_count: u32,
    runtime_stats_fetch_fail_count: u32,
    runtime_excluded_reserved_count: u32,
    runtime_excluded_non_tgid_count: u32,
    // Full runtime PID snapshot from proc stats. Top-3 (lead/aux/aux2) alone is unstable.
    runtime_pids: Vec<u32>,
    runtime_runnable_pids: Vec<u32>,
    runtime_all_thread_candidates: Vec<RuntimeThreadCandidate>,
    runtime_thread_pids: Vec<u32>,
    runtime_runnable_thread_pids: Vec<u32>,
    observed_spawn_attempt_count: u64,
    observed_spawn_inflight: bool,
    observed_spawn_last_pid: u32,
    stale_session_lingering: bool,
    lead_pid: u32,
    aux_pid: u32,
    aux2_pid: u32,
    lead_state: ProcStateV1,
    last_runtime_bootstrap_ms: u64,
    runtime_bootstrap_cycles: u32,
    bootstrap_progress_handoff_total: u64,
    bootstrap_progress_handoff_ran: u64,
    bootstrap_progress_handoff_throttle: u64,
    bootstrap_progress_handoff_busy: u64,
    bootstrap_progress_handoff_error: u64,
    bootstrap_throttle_streak: u32,
    bootstrap_progress_handoff_progress_count: u64,
    bootstrap_progress_handoff_no_progress_count: u64,
    bootstrap_progress_handoff_no_progress_streak: u32,
    bootstrap_progress_handoff_no_progress_latest_pid: u32,
    bootstrap_progress_handoff_no_progress_latest_ms: u64,
    bootstrap_progress_handoff_no_progress_latest_stage: &'static str,
    bootstrap_progress_handoff_no_progress_latest_need: WaylandRuntimeBootstrapProgressNeed,
    bootstrap_progress_handoff_no_progress_observable: WaylandRuntimeBootstrapObservableSnapshot,
    presentable_surface_runtime_stop_last_key: u64,
    bootstrap_last_pid: u32,
    bootstrap_last_outcome: u8,
    bootstrap_last_ms: u64,
    registry_bound_pre_surface_response_consumer_probe_target_pid: u32,
    registry_bound_pre_surface_response_consumer_probe_candidates: Vec<u32>,
    registry_bound_pre_surface_response_consumer_probe_seen_pids: Vec<u32>,
    commit_without_toplevel_last_pid: u32,
    commit_without_toplevel_last_log_ms: u64,
    last_state_body: String,
    dirty: bool,
}

struct WaylandRuntimeStatePublish {
    snapshot: WaylandRuntimeSnapshot,
    state_updated_at_ms: u64,
    body: String,
    same_body: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct WaylandRuntimeBootstrapObservableSnapshot {
    client_recv_attempt: u64,
    client_recv_success: u64,
    client_recv_wouldblock: u64,
    client_recv_eof: u64,
    client_recv_error: u64,
    parse_request_decoded: u64,
    registry_bind_decoded: u64,
    registry_bind_accepted: u64,
    xdg_global_flushed: u64,
    xdg_bind_decoded: u64,
    xdg_bind_accepted: u64,
    surfaces_concrete: u64,
    xdg_get_xdg_surface_attempt: u64,
    xdg_surfaces: u64,
    xdg_toplevels: u64,
    commits: u64,
    mapped_surfaces: u64,
    window_ready_proofs: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaylandRuntimeBootstrapProgressNeed {
    AcceptedClientDrain,
    RegistryBoundPreSurfaceXdgBind,
    XdgBindPendingSurfaceRole,
    XdgBoundSurfaceRole,
    ConfigureSentAck,
    AckSeenNoCommitPresentable,
    PostAttachAnyObservable,
}

impl WaylandRuntimeBootstrapProgressNeed {
    fn label(self) -> &'static str {
        match self {
            Self::AcceptedClientDrain => "accepted_client_drain",
            Self::RegistryBoundPreSurfaceXdgBind => "registry_bound_pre_surface_xdg_bind",
            Self::XdgBindPendingSurfaceRole => "xdg_bind_pending_surface_role",
            Self::XdgBoundSurfaceRole => "xdg_bound_surface_role",
            Self::ConfigureSentAck => "configure_sent_ack",
            Self::AckSeenNoCommitPresentable => "ack_seen_no_commit_presentable",
            Self::PostAttachAnyObservable => "post_attach_any_observable",
        }
    }
}

fn bootstrap_no_progress_suppression_enabled(
    stage: &'static str,
    need: WaylandRuntimeBootstrapProgressNeed,
) -> bool {
    need == WaylandRuntimeBootstrapProgressNeed::XdgBoundSurfaceRole
        && stage.contains("xdg_bound_surface_role_pending")
}

fn bootstrap_progress_need_for_stage(
    stage: &'static str,
    pre_observable: WaylandRuntimeBootstrapObservableSnapshot,
) -> WaylandRuntimeBootstrapProgressNeed {
    if stage == "wayland_registry_bound_pre_surface_handoff" {
        WaylandRuntimeBootstrapProgressNeed::RegistryBoundPreSurfaceXdgBind
    } else if stage.contains("xdg_bind_pending") {
        WaylandRuntimeBootstrapProgressNeed::XdgBindPendingSurfaceRole
    } else if stage.contains("xdg_bound_surface_role_pending") {
        WaylandRuntimeBootstrapProgressNeed::XdgBoundSurfaceRole
    } else if stage.contains("configure_sent_no_ack") {
        WaylandRuntimeBootstrapProgressNeed::ConfigureSentAck
    } else if stage.contains("ack_seen_no_commit") {
        WaylandRuntimeBootstrapProgressNeed::AckSeenNoCommitPresentable
    } else if pre_observable.registry_bind_decoded == 0
        && pre_observable.registry_bind_accepted == 0
    {
        WaylandRuntimeBootstrapProgressNeed::AcceptedClientDrain
    } else {
        WaylandRuntimeBootstrapProgressNeed::PostAttachAnyObservable
    }
}

fn mix_presentable_surface_runtime_stop_key(hash: u64, value: u64) -> u64 {
    let mixed = hash ^ value;
    mixed.wrapping_mul(0x0000_0100_0000_01b3)
}

fn presentable_surface_runtime_stop_report_key(report: RuntimePresentableSurfaceStopReport) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    hash = mix_presentable_surface_runtime_stop_key(hash, report.target_pid as u64);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.client_tag as u64);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.session_id);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.wayland_endpoint_id);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.event_sourced_state as u64);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.latest_event_kind as u64);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.latest_seq);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.event_count as u64);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.configured_serial as u64);
    hash = mix_presentable_surface_runtime_stop_key(hash, report.acked_serial as u64);
    hash.max(1)
}

impl WaylandRuntimeBootstrapObservableSnapshot {
    fn drain_delta_since(self, before: Self) -> u64 {
        self.client_recv_attempt
            .saturating_sub(before.client_recv_attempt)
            .saturating_add(
                self.client_recv_success
                    .saturating_sub(before.client_recv_success),
            )
            .saturating_add(
                self.client_recv_wouldblock
                    .saturating_sub(before.client_recv_wouldblock),
            )
            .saturating_add(self.client_recv_eof.saturating_sub(before.client_recv_eof))
            .saturating_add(
                self.client_recv_error
                    .saturating_sub(before.client_recv_error),
            )
    }

    fn parse_registry_delta_since(self, before: Self) -> u64 {
        self.parse_request_decoded
            .saturating_sub(before.parse_request_decoded)
            .saturating_add(
                self.registry_bind_decoded
                    .saturating_sub(before.registry_bind_decoded),
            )
            .saturating_add(
                self.registry_bind_accepted
                    .saturating_sub(before.registry_bind_accepted),
            )
            .saturating_add(
                self.xdg_global_flushed
                    .saturating_sub(before.xdg_global_flushed),
            )
    }

    fn client_payload_delta_since(self, before: Self) -> u64 {
        self.client_recv_success
            .saturating_sub(before.client_recv_success)
            .saturating_add(self.client_recv_eof.saturating_sub(before.client_recv_eof))
            .saturating_add(
                self.client_recv_error
                    .saturating_sub(before.client_recv_error),
            )
    }

    fn client_protocol_delta_since(self, before: Self) -> u64 {
        self.client_payload_delta_since(before)
            .saturating_add(self.parse_registry_delta_since(before))
            .saturating_add(self.xdg_or_surface_delta_since(before))
    }

    fn xdg_or_surface_delta_since(self, before: Self) -> u64 {
        self.xdg_bind_decoded
            .saturating_sub(before.xdg_bind_decoded)
            .saturating_add(
                self.xdg_bind_accepted
                    .saturating_sub(before.xdg_bind_accepted),
            )
            .saturating_add(
                self.surfaces_concrete
                    .saturating_sub(before.surfaces_concrete),
            )
    }

    fn xdg_surface_role_delta_since(self, before: Self) -> u64 {
        self.xdg_get_xdg_surface_attempt
            .saturating_sub(before.xdg_get_xdg_surface_attempt)
            .saturating_add(self.xdg_surfaces.saturating_sub(before.xdg_surfaces))
            .saturating_add(self.xdg_toplevels.saturating_sub(before.xdg_toplevels))
    }

    fn presentable_commit_delta_since(self, before: Self) -> u64 {
        self.commits
            .saturating_sub(before.commits)
            .saturating_add(self.mapped_surfaces.saturating_sub(before.mapped_surfaces))
            .saturating_add(
                self.window_ready_proofs
                    .saturating_sub(before.window_ready_proofs),
            )
    }

    fn progress_delta_since(self, before: Self, need: WaylandRuntimeBootstrapProgressNeed) -> u64 {
        match need {
            WaylandRuntimeBootstrapProgressNeed::AcceptedClientDrain => self
                .drain_delta_since(before)
                .saturating_add(self.parse_registry_delta_since(before))
                .saturating_add(self.xdg_or_surface_delta_since(before)),
            WaylandRuntimeBootstrapProgressNeed::RegistryBoundPreSurfaceXdgBind
            | WaylandRuntimeBootstrapProgressNeed::XdgBindPendingSurfaceRole => {
                self.client_protocol_delta_since(before)
            }
            WaylandRuntimeBootstrapProgressNeed::XdgBoundSurfaceRole => self
                .client_payload_delta_since(before)
                .saturating_add(
                    self.parse_request_decoded
                        .saturating_sub(before.parse_request_decoded),
                )
                .saturating_add(self.xdg_surface_role_delta_since(before)),
            WaylandRuntimeBootstrapProgressNeed::ConfigureSentAck => self
                .client_payload_delta_since(before)
                .saturating_add(
                    self.parse_request_decoded
                        .saturating_sub(before.parse_request_decoded),
                )
                .saturating_add(self.presentable_commit_delta_since(before)),
            WaylandRuntimeBootstrapProgressNeed::AckSeenNoCommitPresentable => {
                self.presentable_commit_delta_since(before)
            }
            WaylandRuntimeBootstrapProgressNeed::PostAttachAnyObservable => self
                .drain_delta_since(before)
                .saturating_add(self.parse_registry_delta_since(before))
                .saturating_add(self.xdg_or_surface_delta_since(before)),
        }
    }
}

#[derive(Clone, Copy)]
struct WaylandRuntimeBootstrapPlan {
    target_pid: u32,
    policy: &'static str,
    stage: &'static str,
    cycle: u32,
    runtime_count: u32,
    client_count: usize,
    dbus_client_count: usize,
    dbus_peer_count: usize,
    dbus_hello_done_count: usize,
    dbus_method_calls: u32,
    min_interval_ms: u64,
    bootstrap_quantum: u32,
    lead_state: ProcStateV1,
    post_attach_observable: bool,
    pre_observable: WaylandRuntimeBootstrapObservableSnapshot,
    log_always: bool,
}

struct BootstrapPlanNoneLog {
    reason: &'static str,
    now_ms: u64,
    min_interval_ms: u64,
    dbus_peer_count: usize,
    dbus_hello_done_count: usize,
    target_window_progress: bool,
    fallback_pid: u32,
    fallback_policy: &'static str,
}

struct BootstrapProgressNoProgressBoundaryLog {
    now_ms: u64,
    target_pid: u32,
    stage: &'static str,
    policy: &'static str,
    outcome: &'static str,
    need: WaylandRuntimeBootstrapProgressNeed,
    snapshot: WaylandRuntimeBootstrapObservableSnapshot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalDbusServiceKind {
    PortalDesktop,
    GnomeSessionManager,
    XfceSessionManager,
    GnomeScreenSaver,
}

#[derive(Clone, Copy)]
struct LocalDbusServiceSpec {
    kind: LocalDbusServiceKind,
    name: &'static str,
    unique_id: u32,
    unique_name: &'static str,
    object_path: &'static str,
    primary_iface: &'static str,
    introspect_xml: &'static str,
}

fn local_dbus_service_spec_for_name(name: &str) -> Option<LocalDbusServiceSpec> {
    if !DBUS_ALLOW_SYNTHETIC_DESKTOP_SERVICES {
        return None;
    }
    match name {
        DBUS_PORTAL_DESKTOP_NAME | DBUS_PORTAL_DESKTOP_UNIQUE_NAME => Some(LocalDbusServiceSpec {
            kind: LocalDbusServiceKind::PortalDesktop,
            name: DBUS_PORTAL_DESKTOP_NAME,
            unique_id: DBUS_PORTAL_DESKTOP_UNIQUE_ID,
            unique_name: DBUS_PORTAL_DESKTOP_UNIQUE_NAME,
            object_path: DBUS_PORTAL_DESKTOP_OBJECT_PATH,
            primary_iface: DBUS_PORTAL_INHIBIT_IFACE,
            introspect_xml: DBUS_PORTAL_INTROSPECT_XML,
        }),
        DBUS_GNOME_SESSION_MANAGER_NAME | DBUS_GNOME_SESSION_MANAGER_UNIQUE_NAME => {
            Some(LocalDbusServiceSpec {
                kind: LocalDbusServiceKind::GnomeSessionManager,
                name: DBUS_GNOME_SESSION_MANAGER_NAME,
                unique_id: DBUS_GNOME_SESSION_MANAGER_UNIQUE_ID,
                unique_name: DBUS_GNOME_SESSION_MANAGER_UNIQUE_NAME,
                object_path: DBUS_GNOME_SESSION_MANAGER_OBJECT_PATH,
                primary_iface: DBUS_GNOME_SESSION_MANAGER_IFACE,
                introspect_xml: DBUS_SESSION_MANAGER_INTROSPECT_XML,
            })
        }
        DBUS_XFCE_SESSION_MANAGER_NAME | DBUS_XFCE_SESSION_MANAGER_UNIQUE_NAME => {
            Some(LocalDbusServiceSpec {
                kind: LocalDbusServiceKind::XfceSessionManager,
                name: DBUS_XFCE_SESSION_MANAGER_NAME,
                unique_id: DBUS_XFCE_SESSION_MANAGER_UNIQUE_ID,
                unique_name: DBUS_XFCE_SESSION_MANAGER_UNIQUE_NAME,
                object_path: DBUS_XFCE_SESSION_MANAGER_OBJECT_PATH,
                primary_iface: DBUS_XFCE_SESSION_MANAGER_IFACE,
                introspect_xml: DBUS_SESSION_MANAGER_INTROSPECT_XML,
            })
        }
        DBUS_GNOME_SCREENSAVER_NAME | DBUS_GNOME_SCREENSAVER_UNIQUE_NAME => {
            Some(LocalDbusServiceSpec {
                kind: LocalDbusServiceKind::GnomeScreenSaver,
                name: DBUS_GNOME_SCREENSAVER_NAME,
                unique_id: DBUS_GNOME_SCREENSAVER_UNIQUE_ID,
                unique_name: DBUS_GNOME_SCREENSAVER_UNIQUE_NAME,
                object_path: DBUS_GNOME_SCREENSAVER_OBJECT_PATH,
                primary_iface: DBUS_GNOME_SCREENSAVER_IFACE,
                introspect_xml: DBUS_SCREENSAVER_INTROSPECT_XML,
            })
        }
        _ => None,
    }
}

fn local_dbus_service_spec_for_unique_id(unique_id: u32) -> Option<LocalDbusServiceSpec> {
    match unique_id {
        DBUS_PORTAL_DESKTOP_UNIQUE_ID => local_dbus_service_spec_for_name(DBUS_PORTAL_DESKTOP_NAME),
        DBUS_GNOME_SESSION_MANAGER_UNIQUE_ID => {
            local_dbus_service_spec_for_name(DBUS_GNOME_SESSION_MANAGER_NAME)
        }
        DBUS_XFCE_SESSION_MANAGER_UNIQUE_ID => {
            local_dbus_service_spec_for_name(DBUS_XFCE_SESSION_MANAGER_NAME)
        }
        DBUS_GNOME_SCREENSAVER_UNIQUE_ID => {
            local_dbus_service_spec_for_name(DBUS_GNOME_SCREENSAVER_NAME)
        }
        _ => None,
    }
}

fn local_dbus_service_virtual_pid(_service: LocalDbusServiceSpec) -> u32 {
    1
}

fn local_dbus_service_virtual_uid(_service: LocalDbusServiceSpec) -> u32 {
    0
}

fn local_session_client_iface(service: LocalDbusServiceSpec) -> Option<&'static str> {
    match service.kind {
        LocalDbusServiceKind::GnomeSessionManager => Some(DBUS_GNOME_SESSION_CLIENT_IFACE),
        LocalDbusServiceKind::XfceSessionManager => Some(DBUS_XFCE_SESSION_CLIENT_IFACE),
        _ => None,
    }
}

fn local_session_client_introspect_xml(service: LocalDbusServiceSpec) -> Option<&'static str> {
    match service.kind {
        LocalDbusServiceKind::GnomeSessionManager => Some(DBUS_GNOME_SESSION_CLIENT_INTROSPECT_XML),
        LocalDbusServiceKind::XfceSessionManager => Some(DBUS_XFCE_SESSION_CLIENT_INTROSPECT_XML),
        _ => None,
    }
}

fn local_session_client_path_matches(service: LocalDbusServiceSpec, path: &str) -> bool {
    if !matches!(
        service.kind,
        LocalDbusServiceKind::GnomeSessionManager | LocalDbusServiceKind::XfceSessionManager
    ) {
        return false;
    }
    let Some(rest) = path.strip_prefix(service.object_path) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix("/client_") else {
        return false;
    };
    let Some((unique_id, serial)) = rest.split_once('_') else {
        return false;
    };
    !unique_id.is_empty()
        && !serial.is_empty()
        && unique_id.bytes().all(|b| b.is_ascii_digit())
        && serial.bytes().all(|b| b.is_ascii_digit())
}

fn dbus_body_object_path(path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    dbus_pad_to(&mut out, 4);
    dbus_push_string_value(&mut out, path);
    out
}

fn dbus_command_line_argv_for_expected_app(expected: &str) -> Vec<String> {
    let mut argv = Vec::new();
    if !expected.is_empty() {
        argv.push(String::from(expected));
    }
    argv
}

impl WaylandRuntime {
    fn new() -> Self {
        Self {
            listener_fd: -1,
            listener_ready: false,
            ready_epoch: 0,
            ready_set_ms: 0,
            ready_signal_count: 0,
            runtime_register_attempt_count: 0,
            runtime_register_last_err: 0,
            attach_attempt_count: 0,
            attach_success_count: 0,
            attach_fail_count: 0,
            attach_last_err: 0,
            attach_last_accept_ms: 0,
            first_attach_ms: 0,
            first_surface_ms: 0,
            first_xdg_surface_ms: 0,
            first_toplevel_ms: 0,
            first_configure_ms: 0,
            first_ack_ms: 0,
            first_commit_ms: 0,
            first_map_ms: 0,
            dbus_listener_fd: -1,
            dbus_listener_ready: false,
            dbus_clients: Vec::new(),
            dbus_io_cursor: 0,
            dbus_owned_names: BTreeMap::new(),
            dbus_match_rules: BTreeMap::new(),
            dbus_auto_activated_names: BTreeSet::new(),
            dbus_auto_activated_pids: BTreeSet::new(),
            dbus_activation_state: BTreeMap::new(),
            dbus_server_calls: BTreeMap::new(),
            dbus_method_calls: 0,
            session_services_mode: configured_session_services_mode(),
            session_services_mode_logged: false,
            expected_app_id: [0; WAYLAND_APP_ID_MAX],
            expected_app_id_len: 0,
            expected_app_id_seq: 0,
            next_dbus_unique_id: 1,
            next_client_tag: 1,
            #[cfg(not(feature = "mac-graphics-workload"))]
            seat: ClientSeat::new(),
            clients: Vec::new(),
            retired_presentable_surface_replay_clients: Vec::new(),
            last_state_emit_ms: 0,
            last_proc_refresh_ms: 0,
            last_expected_app_id_hint_poll_ms: 0,
            last_error_log_ms: 0,
            last_dbus_watchdog_ms: 0,
            last_activation_keepalive_log_ms: 0,
            activation_keepalive_seq: 0,
            runtime_count: 0,
            runtime_stats_fetch_fail_count: 0,
            runtime_excluded_reserved_count: 0,
            runtime_excluded_non_tgid_count: 0,
            runtime_pids: Vec::new(),
            runtime_runnable_pids: Vec::new(),
            runtime_all_thread_candidates: Vec::new(),
            runtime_thread_pids: Vec::new(),
            runtime_runnable_thread_pids: Vec::new(),
            observed_spawn_attempt_count: 0,
            observed_spawn_inflight: false,
            observed_spawn_last_pid: 0,
            stale_session_lingering: false,
            lead_pid: 0,
            aux_pid: 0,
            aux2_pid: 0,
            lead_state: ProcStateV1::Unknown,
            last_runtime_bootstrap_ms: 0,
            runtime_bootstrap_cycles: 0,
            bootstrap_progress_handoff_total: 0,
            bootstrap_progress_handoff_ran: 0,
            bootstrap_progress_handoff_throttle: 0,
            bootstrap_progress_handoff_busy: 0,
            bootstrap_progress_handoff_error: 0,
            bootstrap_throttle_streak: 0,
            bootstrap_progress_handoff_progress_count: 0,
            bootstrap_progress_handoff_no_progress_count: 0,
            bootstrap_progress_handoff_no_progress_streak: 0,
            bootstrap_progress_handoff_no_progress_latest_pid: 0,
            bootstrap_progress_handoff_no_progress_latest_ms: 0,
            bootstrap_progress_handoff_no_progress_latest_stage: "not_applicable",
            bootstrap_progress_handoff_no_progress_latest_need:
                WaylandRuntimeBootstrapProgressNeed::PostAttachAnyObservable,
            bootstrap_progress_handoff_no_progress_observable:
                WaylandRuntimeBootstrapObservableSnapshot::default(),
            presentable_surface_runtime_stop_last_key: 0,
            bootstrap_last_pid: 0,
            bootstrap_last_outcome: BOOTSTRAP_OUTCOME_NONE,
            bootstrap_last_ms: 0,
            registry_bound_pre_surface_response_consumer_probe_target_pid: 0,
            registry_bound_pre_surface_response_consumer_probe_candidates: Vec::new(),
            registry_bound_pre_surface_response_consumer_probe_seen_pids: Vec::new(),
            commit_without_toplevel_last_pid: 0,
            commit_without_toplevel_last_log_ms: 0,
            last_state_body: String::new(),
            dirty: true,
        }
    }

    fn tick(&mut self, now_ms: u64) {
        // Control plane first: a slow runtime census must not starve DBus accept/activation.
        self.tick_control_plane(now_ms);
        self.tick_data_plane(now_ms);
        self.observe_spawn_metrics_change(now_ms);
        self.observe_stale_session_lingering(now_ms);
    }

    fn tick_data_plane(&mut self, now_ms: u64) {
        if !self.listener_ready {
            self.ensure_listener(now_ms);
        }
        if !self.listener_ready {
            return;
        }

        self.refresh_runtime_hints(now_ms);
        self.accept_new_clients(now_ms);
        // Panels whose client did not come back close, and docked windows
        // follow their cards (`panel_dock`).
        for held in crate::ui::window::panel_dock::expire(crate::orchestrator::monotonic_ms()) {
            retire_toplevel_window(held.client, held.object, Some(held.lease));
            drop(held);
        }
        crate::ui::window::panel_dock::follow_layout(crate::orchestrator::monotonic_ms());
        for (owner, size) in crate::ui::compositor::pending_tile_configures() {
            if queue_window_resize(&mut self.clients, owner.id(), Some(owner), size, now_ms)
                == WaylandResizeOutcome::Requested
            {
                crate::ui::compositor::tile_configure_sent(owner, size);
            }
        }

        #[cfg(not(feature = "mac-graphics-workload"))]
        self.service_seat(now_ms);
        let mut idx = 0usize;
        while idx < self.clients.len() {
            #[cfg(feature = "mac-graphics-workload")]
            service_shared_cursor(&mut self.clients[idx], now_ms);
            deliver_completed_frame_callbacks(&mut self.clients[idx], now_ms);
            let alive = self.drive_client(idx, now_ms);
            if self.clients[idx].xdg_get_toplevel_accepted_count != 0 {
                let client = &self.clients[idx];
                // Keep completion on the actual bus connection, so it survives
                // Wayland EOF without growing a process-history registry.
                for bus in self.dbus_clients.iter_mut() {
                    if !bus.bootstrap_completed
                        && client_matches_activation_pid(client, bus.peer_pid)
                    {
                        bus.bootstrap_completed = true;
                    }
                }
            }
            if alive {
                idx = idx.saturating_add(1);
            } else {
                let mut dead = self.clients.remove(idx);
                // The replay copy kept below must not keep a channel alive:
                // dropping the last reference returns its pages.
                let channel = dead.channel.take();
                let _ = dead.replay_runtime_presentable_surface_events_to_primary_artifact_stream();
                self.retain_disconnected_presentable_surface_replay_client(&dead);
                if self.fold_phase_telemetry_from_client(&dead) {
                    self.dirty = true;
                }
                self.cleanup_client(dead);
                drop(channel);
                self.dirty = true;
            }
        }
        self.refresh_phase_telemetry(now_ms);
        self.log_ack_seen_no_commit_runtime_stop_if_open();
        self.observe_commit_without_toplevel_stall(now_ms);
        let _ = self.replay_presentable_surface_events_after_primary_artifact_ack_progress();
        self.replay_presentable_surface_events_to_primary_artifact_stream();
    }

    fn replay_presentable_surface_events_after_primary_artifact_ack_progress(&mut self) -> usize {
        let accepted_ack_progress =
            crate::trace::klog2::take_artifact_stream_accepted_ack_progress_since_last_check();
        if accepted_ack_progress == 0 {
            return 0;
        }
        let mut emitted = 0usize;
        for client in self.clients.iter_mut() {
            emitted = emitted.saturating_add(
                Self::replay_presentable_surface_client_to_primary_artifact_stream(client),
            );
        }
        emitted = emitted.saturating_add(
            self.replay_retired_presentable_surface_events_to_primary_artifact_stream(),
        );
        emitted
    }

    fn replay_presentable_surface_events_to_primary_artifact_stream(&mut self) -> usize {
        let mut emitted = 0usize;
        for client in self.clients.iter_mut() {
            emitted = emitted.saturating_add(
                Self::replay_presentable_surface_client_to_primary_artifact_stream(client),
            );
        }
        emitted = emitted.saturating_add(
            self.replay_retired_presentable_surface_events_to_primary_artifact_stream(),
        );
        emitted
    }

    fn replay_presentable_surface_client_to_primary_artifact_stream(
        client: &mut WaylandClient,
    ) -> usize {
        if client.runtime_presentable_surface_primary_closure_sequence_complete() {
            client
                .publish_presentable_surface_closure_primary_artifact_stream_snapshot()
                .emitted
        } else if client.runtime_presentable_surface_primary_artifact_replay_pending() {
            client.replay_runtime_presentable_surface_events_to_primary_artifact_stream()
        } else {
            0
        }
    }

    fn retain_disconnected_presentable_surface_replay_client(&mut self, client: &WaylandClient) {
        if !client.runtime_presentable_surface_primary_artifact_replay_retained() {
            return;
        }
        self.retired_presentable_surface_replay_clients
            .retain(|retired| retired.tag != client.tag);
        while self.retired_presentable_surface_replay_clients.len()
            >= PRESENTABLE_SURFACE_RETIRED_REPLAY_CLIENT_CAP
        {
            let _ = self.retired_presentable_surface_replay_clients.remove(0);
        }
        self.retired_presentable_surface_replay_clients
            .push(client.runtime_presentable_surface_replay_shadow());
    }

    fn replay_retired_presentable_surface_events_to_primary_artifact_stream(&mut self) -> usize {
        let mut emitted = 0usize;
        for client in self.retired_presentable_surface_replay_clients.iter_mut() {
            emitted = emitted.saturating_add(
                Self::replay_presentable_surface_client_to_primary_artifact_stream(client),
            );
        }
        self.retired_presentable_surface_replay_clients
            .retain(|client| client.runtime_presentable_surface_primary_artifact_replay_retained());
        emitted
    }

    fn refresh_phase_telemetry(&mut self, now_ms: u64) {
        let mut changed = false;
        let mut first_attach_candidate = 0u64;
        let mut first_surface_candidate = 0u64;
        let mut first_xdg_surface_candidate = 0u64;
        let mut first_toplevel_candidate = 0u64;
        let mut first_configure_candidate = 0u64;
        let mut first_ack_candidate = 0u64;
        let mut first_commit_candidate = 0u64;
        let mut first_map_candidate = 0u64;
        for client in self.clients.iter_mut() {
            changed |= client.refresh_phase_telemetry_from_state(now_ms);
            first_attach_candidate =
                min_non_zero_ms(first_attach_candidate, client.first_attach_ms);
            first_surface_candidate =
                min_non_zero_ms(first_surface_candidate, client.first_surface_ms);
            first_xdg_surface_candidate =
                min_non_zero_ms(first_xdg_surface_candidate, client.first_xdg_surface_ms);
            first_toplevel_candidate =
                min_non_zero_ms(first_toplevel_candidate, client.first_toplevel_ms);
            first_configure_candidate =
                min_non_zero_ms(first_configure_candidate, client.first_configure_ms);
            first_ack_candidate = min_non_zero_ms(first_ack_candidate, client.first_ack_ms);
            first_commit_candidate =
                min_non_zero_ms(first_commit_candidate, client.first_commit_ms);
            first_map_candidate = min_non_zero_ms(first_map_candidate, client.first_map_ms);
        }
        changed |= set_first_seen_from_candidate(&mut self.first_attach_ms, first_attach_candidate);
        changed |=
            set_first_seen_from_candidate(&mut self.first_surface_ms, first_surface_candidate);
        changed |= set_first_seen_from_candidate(
            &mut self.first_xdg_surface_ms,
            first_xdg_surface_candidate,
        );
        changed |=
            set_first_seen_from_candidate(&mut self.first_toplevel_ms, first_toplevel_candidate);
        changed |=
            set_first_seen_from_candidate(&mut self.first_configure_ms, first_configure_candidate);
        changed |= set_first_seen_from_candidate(&mut self.first_ack_ms, first_ack_candidate);
        changed |= set_first_seen_from_candidate(&mut self.first_commit_ms, first_commit_candidate);
        changed |= set_first_seen_from_candidate(&mut self.first_map_ms, first_map_candidate);
        if changed {
            self.dirty = true;
        }
    }

    fn fold_phase_telemetry_from_client(&mut self, client: &WaylandClient) -> bool {
        let mut changed = false;
        changed |= set_first_seen_from_candidate(&mut self.first_attach_ms, client.first_attach_ms);
        changed |=
            set_first_seen_from_candidate(&mut self.first_surface_ms, client.first_surface_ms);
        changed |= set_first_seen_from_candidate(
            &mut self.first_xdg_surface_ms,
            client.first_xdg_surface_ms,
        );
        changed |=
            set_first_seen_from_candidate(&mut self.first_toplevel_ms, client.first_toplevel_ms);
        changed |=
            set_first_seen_from_candidate(&mut self.first_configure_ms, client.first_configure_ms);
        changed |= set_first_seen_from_candidate(&mut self.first_ack_ms, client.first_ack_ms);
        changed |= set_first_seen_from_candidate(&mut self.first_commit_ms, client.first_commit_ms);
        changed |= set_first_seen_from_candidate(&mut self.first_map_ms, client.first_map_ms);
        changed
    }

    fn tick_control_plane(&mut self, now_ms: u64) {
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::observe_control_entry();
        self.poll_expected_app_id_hint(now_ms);
        self.refresh_expected_app_id_control();
        self.maybe_seed_default_expected_app_id();
        if self.session_services_mode == SessionServicesMode::External {
            if !self.session_services_mode_logged {
                self.session_services_mode_logged = true;
                self.dirty = true;
                wayland_log!(
                    "[WAYLAND][CONTROL] session services mode=external (embedded DBus/activation disabled)"
                );
            }
            return;
        }
        if !self.dbus_listener_ready {
            self.ensure_dbus_listener(now_ms);
        }
        if !self.dbus_listener_ready {
            return;
        }

        self.accept_new_dbus_clients(now_ms);
        self.drive_dbus_clients(now_ms);
        self.watchdog_dbus_liveness(now_ms);

        self.prune_dbus_server_calls(now_ms);
        self.auto_activate_dbus_hello_clients_if_needed(now_ms);
        self.force_activation_keepalive_if_needed(now_ms);
    }

    fn activation_keepalive_pending(&self, now_ms: u64) -> bool {
        if !self.clients.is_empty() || self.expected_app_id_label().is_empty() {
            return false;
        }
        for c in self.dbus_clients.iter() {
            if !c.hello_done || c.peer_pid == 0 {
                continue;
            }
            let runtime_churn_candidate =
                self.should_keep_activation_pid_despite_runtime_churn(c.peer_pid);
            if !self.is_runtime_pid(c.peer_pid)
                && self.runtime_count != 0
                && !runtime_churn_candidate
            {
                continue;
            }
            if let Some(st) = self.dbus_activation_state.get(&c.peer_pid) {
                if st.first_seen_ms != 0
                    && now_ms != 0
                    && now_ms.saturating_sub(st.first_seen_ms) > DBUS_ACTIVATION_KEEPALIVE_MAX_MS
                {
                    continue;
                }
            }
            return true;
        }
        false
    }

    fn force_activation_keepalive_if_needed(&mut self, now_ms: u64) {
        if !self.activation_keepalive_pending(now_ms) {
            return;
        }
        self.dirty = true;
        self.activation_keepalive_seq = self.activation_keepalive_seq.saturating_add(1);
        if now_ms == 0 || now_ms.saturating_sub(self.last_activation_keepalive_log_ms) >= 1000 {
            self.last_activation_keepalive_log_ms = now_ms;
            let mut stuck_intro_ms = DBUS_SERVER_CALL_STUCK_BREAK_MS_INTROSPECT;
            let mut stuck_activate_ms = DBUS_SERVER_CALL_STUCK_BREAK_MS_ACTIVATE;
            let mut stuck_ping_ms = DBUS_SERVER_CALL_STUCK_BREAK_MS_PING;
            let mut stuck_action_ms = DBUS_SERVER_CALL_STUCK_BREAK_MS_ACTION;
            for st in self.dbus_activation_state.values() {
                let (intro_ms, activate_ms, ping_ms, action_ms) = st.max_stuck_break_ms_tuple();
                stuck_intro_ms = max(stuck_intro_ms, intro_ms);
                stuck_activate_ms = max(stuck_activate_ms, activate_ms);
                stuck_ping_ms = max(stuck_ping_ms, ping_ms);
                stuck_action_ms = max(stuck_action_ms, action_ms);
            }
            wayland_log!(
                "[WAYLAND][DBUS][KEEPALIVE] now_ms={} seq={} expected={} runtime_count={} dbus_clients={} wayland_clients={} inflight={} stuck_i_ms={} stuck_a_ms={} stuck_p_ms={} stuck_act_ms={}",
                now_ms,
                self.activation_keepalive_seq,
                self.expected_app_id_label(),
                self.runtime_count,
                self.dbus_clients.len(),
                self.clients.len(),
                self.dbus_server_calls.len(),
                stuck_intro_ms,
                stuck_activate_ms,
                stuck_ping_ms,
                stuck_action_ms
            );
        }
    }

    fn bootstrap_target_client_index(&self) -> Option<usize> {
        let expected = self.expected_app_id_label();
        if !expected.is_empty() {
            if let Some((idx, _)) = self
                .clients
                .iter()
                .enumerate()
                .find(|(_, client)| self.resolved_client_app_id(client) == expected)
            {
                return Some(idx);
            }
        }
        for pid in [self.lead_pid, self.aux_pid, self.aux2_pid] {
            if pid == 0 {
                continue;
            }
            if let Some((idx, _)) = self.clients.iter().enumerate().find(|(_, client)| {
                bootstrap_target_related_to_wayland_client_tgid(client, pid)
                    && self.bootstrap_fallback_client_allowed(client, expected)
            }) {
                return Some(idx);
            }
        }
        None
    }

    fn observe_commit_without_toplevel_stall(&mut self, now_ms: u64) {
        let Some(idx) = self.bootstrap_target_client_index() else {
            self.commit_without_toplevel_last_pid = 0;
            self.commit_without_toplevel_last_log_ms = 0;
            return;
        };
        let (
            target_pid,
            target_tag,
            surface_count,
            toplevel_count,
            commit_count,
            configured,
            mapped,
            first_commit_ms,
        ) = {
            let client = &self.clients[idx];
            (
                if client.peer_pid != 0 {
                    client.peer_pid
                } else {
                    client.pid_hint
                },
                client.tag,
                client.surfaces.len() as u32,
                client.toplevels.len() as u32,
                client_total_commits(client),
                client_is_configured(client),
                client_has_mapped_surface(client),
                client.first_commit_ms,
            )
        };
        if surface_count == 0 || commit_count == 0 || toplevel_count != 0 {
            if self.commit_without_toplevel_last_pid == target_pid {
                self.commit_without_toplevel_last_pid = 0;
                self.commit_without_toplevel_last_log_ms = 0;
            }
            return;
        }
        let stalled_ms = if now_ms == 0 || first_commit_ms == 0 {
            0
        } else {
            now_ms.saturating_sub(first_commit_ms)
        };
        if stalled_ms < WAYLAND_COMMIT_WITHOUT_TOPLEVEL_STALL_MS {
            return;
        }
        if self.commit_without_toplevel_last_pid == target_pid
            && self.commit_without_toplevel_last_log_ms != 0
            && now_ms != 0
            && now_ms.saturating_sub(self.commit_without_toplevel_last_log_ms)
                < WAYLAND_COMMIT_WITHOUT_TOPLEVEL_LOG_INTERVAL_MS
        {
            return;
        }
        wayland_log!(
            "[WAYLAND][DIAG][COMMIT_WITHOUT_TOPLEVEL_STALL] pid={} tag={} surfaces={} commits={} toplevels={} configured={} mapped={} first_commit_ms={} stalled_ms={} expected={}",
            target_pid,
            target_tag,
            surface_count,
            commit_count,
            toplevel_count,
            if configured { 1 } else { 0 },
            if mapped { 1 } else { 0 },
            first_commit_ms,
            stalled_ms,
            self.expected_app_id_label()
        );
        self.commit_without_toplevel_last_pid = target_pid;
        self.commit_without_toplevel_last_log_ms = first_seen_mark(now_ms);
    }

    fn log_bootstrap_plan_none_sampled(&self, entry: BootstrapPlanNoneLog) {
        if !should_sample_wayland_boot(&WAYLAND_BOOT_PLAN_NONE_LOG_COUNT) {
            return;
        }
        let elapsed_since_last_bootstrap =
            if entry.now_ms == 0 || self.last_runtime_bootstrap_ms == 0 {
                0
            } else {
                entry.now_ms.saturating_sub(self.last_runtime_bootstrap_ms)
            };
        wayland_log!(
            "[WAYLAND][BOOT][PLAN] action=none reason={} runtime_count={} lead_pid={} aux_pid={} aux2_pid={} clients={} dbus={} dbus_peers={} hello_done={} dbus_calls={} cycle={} last_bootstrap_ms={} elapsed_ms={} min_interval_ms={} target_window_progress={} fallback_pid={} fallback_policy={}",
            entry.reason,
            self.runtime_count,
            self.lead_pid,
            self.aux_pid,
            self.aux2_pid,
            self.clients.len(),
            self.dbus_clients.len(),
            entry.dbus_peer_count,
            entry.dbus_hello_done_count,
            self.dbus_method_calls,
            self.runtime_bootstrap_cycles,
            self.last_runtime_bootstrap_ms,
            elapsed_since_last_bootstrap,
            entry.min_interval_ms,
            if entry.target_window_progress { 1 } else { 0 },
            entry.fallback_pid,
            entry.fallback_policy
        );
    }

    fn log_bootstrap_plan_ready_sampled(
        &self,
        target_window_progress: bool,
        plan: &WaylandRuntimeBootstrapPlan,
    ) {
        if !should_sample_wayland_boot(&WAYLAND_BOOT_PLAN_READY_LOG_COUNT) {
            return;
        }
        wayland_log!(
            "[WAYLAND][BOOT][PLAN] action=ready pid={} policy={} stage={} cycle={} runtime_count={} lead_pid={} aux_pid={} aux2_pid={} clients={} dbus={} dbus_peers={} hello_done={} dbus_calls={} min_interval_ms={} quantum={} target_window_progress={}",
            plan.target_pid,
            plan.policy,
            plan.stage,
            plan.cycle,
            plan.runtime_count,
            self.lead_pid,
            self.aux_pid,
            self.aux2_pid,
            plan.client_count,
            plan.dbus_client_count,
            plan.dbus_peer_count,
            plan.dbus_hello_done_count,
            plan.dbus_method_calls,
            plan.min_interval_ms,
            plan.bootstrap_quantum,
            if target_window_progress { 1 } else { 0 }
        );
    }

    fn xdg_bind_pending_bootstrap_client(&self, target_pid: u32) -> Option<&WaylandClient> {
        self.clients
            .iter()
            .find(|client| {
                client_xdg_bind_pending_candidate(client)
                    && bootstrap_target_related_to_wayland_client_tgid(client, target_pid)
            })
            .or_else(|| {
                self.clients
                    .iter()
                    .find(|client| client_xdg_bind_pending_candidate(client))
            })
    }

    fn log_xdg_bind_pending_bootstrap_trace_sampled(
        &self,
        plan: &WaylandRuntimeBootstrapPlan,
        outcome: &'static str,
    ) {
        let Some(client) = self.xdg_bind_pending_bootstrap_client(plan.target_pid) else {
            return;
        };
        if !plan.log_always
            && !should_sample_wayland_boot(&WAYLAND_XDG_BIND_PENDING_BOOT_TRACE_LOG_COUNT)
        {
            return;
        }
        let candidate_pid = if client.peer_pid != 0 {
            client.peer_pid
        } else {
            client.pid_hint
        };
        let target_pid = wayland_client_xdg_bind_pending_focus_pid(client);
        let runnable_sibling_count = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_pid,
            true,
        )
        .len();
        wayland_log!(
            "[WAYLAND][BOOT][XDG_BIND_PENDING] target_pid={} selected_pid={} policy={} reason={} stage={} cycle={} outcome={} xdg_bind_pending=1 candidate_pid={} candidate_tag={} pid_hint={} first_registry_bind_ms={} first_xdg_global_flushed_ms={} xdg_client_request_after_global_flushed_count={} xdg_registry_bind_accepted_count={} runtime_thread_count={} runtime_runnable_thread_count={} runnable_sibling_count={} bootstrap_last_pid={}",
            target_pid,
            plan.target_pid,
            plan.policy,
            plan.policy,
            plan.stage,
            plan.cycle,
            outcome,
            candidate_pid,
            client.tag,
            client.pid_hint,
            client.first_registry_bind_ms,
            client.first_xdg_global_flushed_ms,
            client.xdg_client_request_after_global_flushed_count,
            client.xdg_registry_bind_accepted_count,
            self.runtime_all_thread_candidates.len(),
            self.runtime_runnable_thread_pids.len(),
            runnable_sibling_count,
            self.bootstrap_last_pid
        );
    }

    fn registry_bound_pre_surface_bootstrap_client(
        &self,
        target_pid: u32,
    ) -> Option<&WaylandClient> {
        self.clients
            .iter()
            .find(|client| {
                client_registry_bound_pre_surface_xdg_pending_candidate(client)
                    && bootstrap_target_related_to_wayland_client_tgid(client, target_pid)
            })
            .or_else(|| {
                self.clients
                    .iter()
                    .find(|client| client_registry_bound_pre_surface_xdg_pending_candidate(client))
            })
    }

    fn log_registry_bound_pre_surface_bootstrap_trace_sampled(
        &self,
        plan: &WaylandRuntimeBootstrapPlan,
        outcome: &'static str,
    ) {
        let Some(client) = self.registry_bound_pre_surface_bootstrap_client(plan.target_pid) else {
            return;
        };
        if !plan.log_always
            && !should_sample_wayland_boot(&WAYLAND_REGISTRY_BOUND_PRE_SURFACE_BOOT_TRACE_LOG_COUNT)
        {
            return;
        }
        let candidate_pid = if client.peer_pid != 0 {
            client.peer_pid
        } else {
            client.pid_hint
        };
        let target_pid = wayland_client_registry_bound_pre_surface_focus_pid(client);
        let runnable_sibling_count = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_pid,
            true,
        )
        .len();
        wayland_log!(
            "[WAYLAND][BOOT][REGISTRY_BOUND_PRE_SURFACE] target_pid={} selected_pid={} policy={} reason={} stage={} cycle={} outcome={} registry_bound_pre_surface=1 candidate_pid={} candidate_tag={} pid_hint={} registry_bind_accepted_count={} first_registry_bind_ms={} first_xdg_global_flushed_ms={} xdg_client_request_after_global_flushed_count={} surface_count={} xdg_registry_bind_accepted_count={} runtime_thread_count={} runtime_runnable_thread_count={} runnable_sibling_count={} bootstrap_last_pid={}",
            target_pid,
            plan.target_pid,
            plan.policy,
            plan.policy,
            plan.stage,
            plan.cycle,
            outcome,
            candidate_pid,
            client.tag,
            client.pid_hint,
            client.registry_bind_accepted_count,
            client.first_registry_bind_ms,
            client.first_xdg_global_flushed_ms,
            client.xdg_client_request_after_global_flushed_count,
            client.surfaces.len(),
            client.xdg_registry_bind_accepted_count,
            self.runtime_all_thread_candidates.len(),
            self.runtime_runnable_thread_pids.len(),
            runnable_sibling_count,
            self.bootstrap_last_pid
        );
    }

    fn log_post_xdg_bind_bootstrap_trace_sampled(
        &self,
        plan: &WaylandRuntimeBootstrapPlan,
        outcome: &'static str,
    ) {
        let Some(client) = self.clients.iter().find(|client| {
            client.xdg_registry_bind_accepted_count > 0
                && client.xdg_get_xdg_surface_attempt_count == 0
        }) else {
            return;
        };
        if !plan.log_always
            && !should_sample_wayland_boot(&WAYLAND_POST_XDG_BIND_BOOT_TRACE_LOG_COUNT)
        {
            return;
        }
        let target_pid = wayland_client_xdg_bound_focus_pid(client);
        let target_tgid = normalize_peer_pid_to_runtime_tgid(target_pid);
        let runnable_siblings = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_pid,
            true,
        );
        let all_siblings = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_pid,
            false,
        );
        let dbus_inflight_activate =
            self.dbus_server_inflight_for_pid_kind(target_pid, DbusServerCallKind::Activate);
        let dbus_inflight_command_line =
            self.dbus_server_inflight_for_pid_kind(target_pid, DbusServerCallKind::CommandLine);
        let dbus_inflight_actions_list =
            self.dbus_server_inflight_for_pid_kind(target_pid, DbusServerCallKind::ActionsList);
        let dbus_inflight_action_trigger =
            self.dbus_server_inflight_for_pid_kind(target_pid, DbusServerCallKind::ActionTrigger);
        wayland_log!(
            "[WAYLAND][BOOT][POST_XDG_BIND] target_pid={} target_tgid={} selected_pid={} selected_tgid={} policy={} stage={} cycle={} outcome={} xdg_bind_accepted=1 get_xdg_surface=0 candidate_tag={} pid_hint={} peer_pid={} first_xdg_registry_bind_ms={} surfaces={} sendq={} recv_buf={} pending_fds={} post_bind_recv_success={} post_bind_recv_wouldblock={} post_bind_parse_decoded={} last_post_bind_obj={} last_post_bind_role={:?} last_post_bind_op={} last_post_bind_body_len={} dbus_inflight_activate={} dbus_inflight_command_line={} dbus_inflight_actions_list={} dbus_inflight_action_trigger={} runtime_thread_count={} runtime_runnable_thread_count={} sibling_count={} runnable_sibling_count={} sibling0={} sibling1={} sibling2={} sibling3={} runnable0={} runnable1={} runnable2={} runnable3={} bootstrap_last_pid={}",
            target_pid,
            target_tgid,
            plan.target_pid,
            normalize_peer_pid_to_runtime_tgid(plan.target_pid),
            plan.policy,
            plan.stage,
            plan.cycle,
            outcome,
            client.tag,
            client.pid_hint,
            client.peer_pid,
            client.first_xdg_registry_bind_ms,
            client.surfaces.len(),
            client.sendq.len(),
            client.recv_buf.len(),
            client.pending_fds.len(),
            client.client_recv_post_xdg_bind_success_count,
            client.client_recv_wouldblock_post_xdg_bind_count,
            client.parse_post_xdg_bind_request_decoded_count,
            client.last_post_xdg_bind_request_object_id,
            client.last_post_xdg_bind_request_role,
            client.last_post_xdg_bind_request_opcode,
            client.last_post_xdg_bind_request_body_len,
            dbus_inflight_activate,
            dbus_inflight_command_line,
            dbus_inflight_actions_list,
            dbus_inflight_action_trigger,
            self.runtime_all_thread_candidates.len(),
            self.runtime_runnable_thread_pids.len(),
            all_siblings.len(),
            runnable_siblings.len(),
            all_siblings.first().copied().unwrap_or(0),
            all_siblings.get(1).copied().unwrap_or(0),
            all_siblings.get(2).copied().unwrap_or(0),
            all_siblings.get(3).copied().unwrap_or(0),
            runnable_siblings.first().copied().unwrap_or(0),
            runnable_siblings.get(1).copied().unwrap_or(0),
            runnable_siblings.get(2).copied().unwrap_or(0),
            runnable_siblings.get(3).copied().unwrap_or(0),
            self.bootstrap_last_pid
        );
    }

    fn bootstrap_observable_snapshot(&self) -> WaylandRuntimeBootstrapObservableSnapshot {
        let mut snapshot = WaylandRuntimeBootstrapObservableSnapshot::default();
        for client in self.clients.iter() {
            snapshot.client_recv_attempt = snapshot
                .client_recv_attempt
                .saturating_add(client.client_recv_attempt_count as u64);
            snapshot.client_recv_success = snapshot
                .client_recv_success
                .saturating_add(client.client_recv_success_count as u64);
            snapshot.client_recv_wouldblock = snapshot
                .client_recv_wouldblock
                .saturating_add(client.client_recv_wouldblock_pre_bind_count as u64)
                .saturating_add(client.client_recv_wouldblock_post_xdg_bind_count as u64);
            snapshot.client_recv_eof = snapshot
                .client_recv_eof
                .saturating_add(client.client_recv_eof_count as u64);
            snapshot.client_recv_error = snapshot
                .client_recv_error
                .saturating_add(client.client_recv_error_count as u64);
            snapshot.parse_request_decoded = snapshot
                .parse_request_decoded
                .saturating_add(client.parse_request_decoded_count as u64);
            snapshot.registry_bind_decoded = snapshot
                .registry_bind_decoded
                .saturating_add(client.registry_bind_decoded_count as u64);
            snapshot.registry_bind_accepted = snapshot
                .registry_bind_accepted
                .saturating_add(client.registry_bind_accepted_count as u64);
            snapshot.xdg_global_flushed = snapshot
                .xdg_global_flushed
                .saturating_add(client.xdg_global_flushed_count as u64);
            snapshot.xdg_bind_decoded = snapshot
                .xdg_bind_decoded
                .saturating_add(client.xdg_registry_bind_decoded_count as u64);
            snapshot.xdg_bind_accepted = snapshot
                .xdg_bind_accepted
                .saturating_add(client.xdg_registry_bind_accepted_count as u64);
            snapshot.surfaces_concrete = snapshot
                .surfaces_concrete
                .saturating_add(client.surfaces.len() as u64);
            snapshot.xdg_get_xdg_surface_attempt = snapshot
                .xdg_get_xdg_surface_attempt
                .saturating_add(client.xdg_get_xdg_surface_attempt_count as u64);
            snapshot.xdg_surfaces = snapshot
                .xdg_surfaces
                .saturating_add(client.xdg_surfaces.len() as u64);
            snapshot.xdg_toplevels = snapshot
                .xdg_toplevels
                .saturating_add(client.toplevels.len() as u64);
            snapshot.commits = snapshot
                .commits
                .saturating_add(client_total_commits(client));
            snapshot.mapped_surfaces = snapshot.mapped_surfaces.saturating_add(
                client
                    .surfaces
                    .values()
                    .filter(|surface| surface.mapped)
                    .count() as u64,
            );
            snapshot.window_ready_proofs = snapshot
                .window_ready_proofs
                .saturating_add(client.window_ready_proof_count as u64);
        }
        snapshot
    }

    fn bootstrap_has_post_attach_target(&self, target_pid: u32) -> bool {
        self.first_attach_ms != 0
            && self.clients.iter().any(|client| {
                client.first_attach_ms != 0
                    && (target_pid == 0
                        || bootstrap_target_related_to_wayland_client_tgid(client, target_pid))
            })
    }

    fn log_presentable_surface_runtime_stop_report(&mut self, target_pid: u32) -> bool {
        let Some(report) = self.presentable_surface_runtime_stop_report(target_pid) else {
            return false;
        };
        let key = presentable_surface_runtime_stop_report_key(report);
        if self.presentable_surface_runtime_stop_last_key == key {
            return false;
        }
        self.presentable_surface_runtime_stop_last_key = key;
        wayland_log!(
            "[WAYLAND][PRESENTABLE_SURFACE][STOP] schema=kagiroi.presentable_surface.runtime_stop.v1 contract=wayland.presentable_surface.v1 report_source=event_log target_pid={} client_tag={} tgid={} lane_source={} strict_acceptance_blocker={} missing_transition={} primary_reason={} endpoint_owner_tid={} latest_runnable_tid={} latest_thread_tid={} eventfd_only_ppoll_tid={} futex_wait_tid={} selected_writer_tid={} progress_target_pid={} ppoll_contains_wayland_fd={} wayland_fd_pollout_ready={} wayland_fd_omitted_from_ppoll={} kernel_revents_missing={} fd_identity_mismatch={} writer_candidate_selected={} writer_candidate_starved={} writer_candidate_blocked_on_futex={} secondary_reason_mask={} trace_complete={} strict_acceptance_eligible={} state_mismatch={} trace_loss_count={} sequence_gap_count={} runtime_ring_loss_count={} klog2_chunk_loss_count={} klog_chunk_rotation_loss_count={} event_sourced_gap_count={} fast_state={} derived_state={} event_sourced_state={} latest_event={} latest_seq={} event_count={} session_id={} display_lane_id={} wayland_endpoint_id={} wl_surface_id={} xdg_surface_id={} xdg_toplevel_id={} configured_serial={} acked_serial={}",
            report.target_pid,
            report.client_tag,
            report.tgid,
            report.lane_source.label(),
            report.strict_acceptance_blocker,
            report.missing_transition,
            report.primary_reason,
            report.endpoint_owner_tid,
            report.latest_runnable_tid,
            report.latest_thread_tid,
            report.eventfd_only_ppoll_tid,
            report.futex_wait_tid,
            report.selected_writer_tid,
            report.progress_target_pid,
            report.ppoll_contains_wayland_fd,
            report.wayland_fd_pollout_ready,
            report.wayland_fd_omitted_from_ppoll,
            report.kernel_revents_missing,
            report.fd_identity_mismatch,
            report.writer_candidate_selected,
            report.writer_candidate_starved,
            report.writer_candidate_blocked_on_futex,
            report.secondary_reason_mask,
            report.trace_complete,
            report.strict_acceptance_eligible,
            report.state_mismatch,
            report.trace_loss_count,
            report.sequence_gap_count,
            report.runtime_ring_loss_count,
            report.klog2_chunk_loss_count,
            report.klog_chunk_rotation_loss_count,
            report.event_sourced_gap_count,
            report.state.label(),
            report.state.label(),
            report.event_sourced_state.label(),
            report.latest_event_kind.label(),
            report.latest_seq,
            report.event_count,
            report.session_id,
            report.display_lane_id,
            report.wayland_endpoint_id,
            report.wl_surface_id,
            report.xdg_surface_id,
            report.xdg_toplevel_id,
            report.configured_serial,
            report.acked_serial
        );
        true
    }

    fn log_ack_seen_no_commit_runtime_stop_if_open(&mut self) -> bool {
        let target_pid = self
            .clients
            .iter()
            .find_map(|client| {
                let pid = wayland_client_ack_seen_no_commit_focus_pid(client);
                (pid != 0).then_some(pid)
            })
            .unwrap_or(0);
        if target_pid == 0 {
            return false;
        }
        self.log_presentable_surface_runtime_stop_report(target_pid)
    }

    fn log_bootstrap_progress_handoff_no_progress_boundary(
        &mut self,
        entry: BootstrapProgressNoProgressBoundaryLog,
    ) {
        wayland_log!(
            "[WAYLAND][BOOT][PROGRESS] boundary=B7_BOOTSTRAP_PROGRESS_NO_OBSERVABLE_HANDOFF target_pid={} stage={} policy={} outcome={} need={} post_attach=1 progress_delta=0 no_progress_streak={} no_progress_count={} now_ms={} recv_attempt={} recv_success={} recv_wouldblock={} recv_eof={} recv_error={} parse_request_decoded={} registry_bind_decoded={} registry_bind_accepted={} xdg_global_flushed={} xdg_bind_decoded={} xdg_bind_accepted={} surfaces_concrete={} xdg_get_xdg_surface_attempt={} xdg_surfaces={} xdg_toplevels={} commits={} mapped_surfaces={} window_ready_proofs={}",
            entry.target_pid,
            entry.stage,
            entry.policy,
            entry.outcome,
            entry.need.label(),
            self.bootstrap_progress_handoff_no_progress_streak,
            self.bootstrap_progress_handoff_no_progress_count,
            entry.now_ms,
            entry.snapshot.client_recv_attempt,
            entry.snapshot.client_recv_success,
            entry.snapshot.client_recv_wouldblock,
            entry.snapshot.client_recv_eof,
            entry.snapshot.client_recv_error,
            entry.snapshot.parse_request_decoded,
            entry.snapshot.registry_bind_decoded,
            entry.snapshot.registry_bind_accepted,
            entry.snapshot.xdg_global_flushed,
            entry.snapshot.xdg_bind_decoded,
            entry.snapshot.xdg_bind_accepted,
            entry.snapshot.surfaces_concrete,
            entry.snapshot.xdg_get_xdg_surface_attempt,
            entry.snapshot.xdg_surfaces,
            entry.snapshot.xdg_toplevels,
            entry.snapshot.commits,
            entry.snapshot.mapped_surfaces,
            entry.snapshot.window_ready_proofs
        );
        self.log_presentable_surface_runtime_stop_report(entry.target_pid);
    }

    fn log_bootstrap_progress_handoff_no_progress_diagnostic_sampled(
        &self,
        now_ms: u64,
        target_pid: u32,
        stage: &'static str,
        policy: &'static str,
        need: WaylandRuntimeBootstrapProgressNeed,
        snapshot: WaylandRuntimeBootstrapObservableSnapshot,
    ) {
        if !should_sample_wayland_boot(&WAYLAND_BOOT_PLAN_NONE_LOG_COUNT) {
            return;
        }
        wayland_log!(
            "[WAYLAND][BOOT][PROGRESS_DIAG] reason=bootstrap_progress_no_observable_handoff_observed target_pid={} stage={} policy={} need={} post_attach=1 progress_delta=0 no_progress_streak={} no_progress_count={} now_ms={} recv_attempt={} recv_success={} recv_wouldblock={} recv_eof={} recv_error={} parse_request_decoded={} registry_bind_decoded={} registry_bind_accepted={} xdg_global_flushed={} xdg_bind_decoded={} xdg_bind_accepted={} surfaces_concrete={} xdg_get_xdg_surface_attempt={} xdg_surfaces={} xdg_toplevels={} commits={} mapped_surfaces={} window_ready_proofs={}",
            target_pid,
            stage,
            policy,
            need.label(),
            self.bootstrap_progress_handoff_no_progress_streak,
            self.bootstrap_progress_handoff_no_progress_count,
            now_ms,
            snapshot.client_recv_attempt,
            snapshot.client_recv_success,
            snapshot.client_recv_wouldblock,
            snapshot.client_recv_eof,
            snapshot.client_recv_error,
            snapshot.parse_request_decoded,
            snapshot.registry_bind_decoded,
            snapshot.registry_bind_accepted,
            snapshot.xdg_global_flushed,
            snapshot.xdg_bind_decoded,
            snapshot.xdg_bind_accepted,
            snapshot.surfaces_concrete,
            snapshot.xdg_get_xdg_surface_attempt,
            snapshot.xdg_surfaces,
            snapshot.xdg_toplevels,
            snapshot.commits,
            snapshot.mapped_surfaces,
            snapshot.window_ready_proofs
        );
    }

    fn log_bootstrap_progress_handoff_no_progress_suppressed(
        &self,
        now_ms: u64,
        target_pid: u32,
        stage: &'static str,
        policy: &'static str,
        need: WaylandRuntimeBootstrapProgressNeed,
        snapshot: WaylandRuntimeBootstrapObservableSnapshot,
    ) {
        wayland_log!(
            "[WAYLAND][BOOT][PROGRESS] boundary=B7_BOOTSTRAP_PROGRESS_SUPPRESSED_NO_OBSERVABLE_HANDOFF target_pid={} stage={} policy={} outcome=suppressed need={} post_attach=1 progress_delta=0 no_progress_streak={} no_progress_count={} now_ms={} recv_attempt={} recv_success={} recv_wouldblock={} recv_eof={} recv_error={} parse_request_decoded={} registry_bind_decoded={} registry_bind_accepted={} xdg_global_flushed={} xdg_bind_decoded={} xdg_bind_accepted={} surfaces_concrete={} xdg_get_xdg_surface_attempt={} xdg_surfaces={} xdg_toplevels={} commits={} mapped_surfaces={} window_ready_proofs={}",
            target_pid,
            stage,
            policy,
            need.label(),
            self.bootstrap_progress_handoff_no_progress_streak,
            self.bootstrap_progress_handoff_no_progress_count,
            now_ms,
            snapshot.client_recv_attempt,
            snapshot.client_recv_success,
            snapshot.client_recv_wouldblock,
            snapshot.client_recv_eof,
            snapshot.client_recv_error,
            snapshot.parse_request_decoded,
            snapshot.registry_bind_decoded,
            snapshot.registry_bind_accepted,
            snapshot.xdg_global_flushed,
            snapshot.xdg_bind_decoded,
            snapshot.xdg_bind_accepted,
            snapshot.surfaces_concrete,
            snapshot.xdg_get_xdg_surface_attempt,
            snapshot.xdg_surfaces,
            snapshot.xdg_toplevels,
            snapshot.commits,
            snapshot.mapped_surfaces,
            snapshot.window_ready_proofs
        );
    }

    fn bootstrap_no_progress_diagnostic_active(
        &mut self,
        target_pid: u32,
        stage: &'static str,
        snapshot: WaylandRuntimeBootstrapObservableSnapshot,
    ) -> bool {
        if self.bootstrap_progress_handoff_no_progress_streak
            < WAYLAND_RUNTIME_BOOTSTRAP_NO_PROGRESS_LIMIT
            || !self.bootstrap_has_post_attach_target(target_pid)
        {
            return false;
        }
        let need = bootstrap_progress_need_for_stage(stage, snapshot);
        if self.bootstrap_progress_handoff_no_progress_latest_stage != stage
            || self.bootstrap_progress_handoff_no_progress_latest_need != need
        {
            return false;
        }
        if snapshot
            .progress_delta_since(self.bootstrap_progress_handoff_no_progress_observable, need)
            != 0
        {
            self.bootstrap_progress_handoff_no_progress_streak = 0;
            return false;
        }
        if stage == "wayland_registry_bound_pre_surface_handoff"
            && !self.registry_bound_pre_surface_response_consumer_probe_complete()
        {
            return false;
        }
        true
    }

    fn sync_registry_bound_pre_surface_response_consumer_probe(
        &mut self,
        target_pid: u32,
        candidates: Vec<u32>,
    ) {
        if self.registry_bound_pre_surface_response_consumer_probe_target_pid != target_pid
            || self.registry_bound_pre_surface_response_consumer_probe_candidates != candidates
        {
            self.registry_bound_pre_surface_response_consumer_probe_target_pid = target_pid;
            self.registry_bound_pre_surface_response_consumer_probe_candidates = candidates;
            self.registry_bound_pre_surface_response_consumer_probe_seen_pids
                .clear();
            return;
        }
        let current_candidates = self
            .registry_bound_pre_surface_response_consumer_probe_candidates
            .clone();
        self.registry_bound_pre_surface_response_consumer_probe_seen_pids
            .retain(|pid| current_candidates.iter().any(|candidate| candidate == pid));
    }

    fn note_registry_bound_pre_surface_response_consumer_probe(&mut self, pid: u32) {
        if self
            .registry_bound_pre_surface_response_consumer_probe_candidates
            .contains(&pid)
        {
            push_unique_pid(
                &mut self.registry_bound_pre_surface_response_consumer_probe_seen_pids,
                pid,
            );
        }
    }

    fn registry_bound_pre_surface_response_consumer_probe_complete(&self) -> bool {
        !self
            .registry_bound_pre_surface_response_consumer_probe_candidates
            .is_empty()
            && self
                .registry_bound_pre_surface_response_consumer_probe_candidates
                .iter()
                .all(|candidate| {
                    self.registry_bound_pre_surface_response_consumer_probe_seen_pids
                        .iter()
                        .any(|seen| seen == candidate)
                })
    }

    fn observe_runtime_bootstrap_post_run_progress(
        &mut self,
        now_ms: u64,
        plan: WaylandRuntimeBootstrapPlan,
        outcome: crate::runtime::progress::ProgressResult,
    ) {
        if !outcome.ran() || !plan.post_attach_observable {
            return;
        }
        let post_observable = self.bootstrap_observable_snapshot();
        let need = bootstrap_progress_need_for_stage(plan.stage, plan.pre_observable);
        let progress_delta = post_observable.progress_delta_since(plan.pre_observable, need);
        if need == WaylandRuntimeBootstrapProgressNeed::AckSeenNoCommitPresentable {
            self.log_presentable_surface_runtime_stop_report(plan.target_pid);
        }
        if progress_delta == 0 {
            if plan.stage == "wayland_registry_bound_pre_surface_handoff" {
                self.note_registry_bound_pre_surface_response_consumer_probe(plan.target_pid);
            }
            let same_no_progress_stage_need =
                self.bootstrap_progress_handoff_no_progress_latest_stage == plan.stage
                    && self.bootstrap_progress_handoff_no_progress_latest_need == need;
            self.bootstrap_progress_handoff_no_progress_streak = if same_no_progress_stage_need {
                self.bootstrap_progress_handoff_no_progress_streak
                    .saturating_add(1)
            } else {
                1
            };
            self.bootstrap_progress_handoff_no_progress_latest_pid = plan.target_pid;
            self.bootstrap_progress_handoff_no_progress_latest_ms = now_ms;
            self.bootstrap_progress_handoff_no_progress_latest_stage = plan.stage;
            self.bootstrap_progress_handoff_no_progress_latest_need = need;
            self.bootstrap_progress_handoff_no_progress_observable = post_observable;
            if self.bootstrap_progress_handoff_no_progress_streak
                >= WAYLAND_RUNTIME_BOOTSTRAP_NO_PROGRESS_LIMIT
                && (plan.stage != "wayland_registry_bound_pre_surface_handoff"
                    || self.registry_bound_pre_surface_response_consumer_probe_complete())
            {
                self.bootstrap_progress_handoff_no_progress_count = self
                    .bootstrap_progress_handoff_no_progress_count
                    .saturating_add(1);
                self.log_bootstrap_progress_handoff_no_progress_boundary(
                    BootstrapProgressNoProgressBoundaryLog {
                        now_ms,
                        target_pid: plan.target_pid,
                        stage: plan.stage,
                        policy: plan.policy,
                        outcome: wayland_progress_handoff_outcome_label(outcome),
                        need,
                        snapshot: post_observable,
                    },
                );
            }
            return;
        }
        self.bootstrap_progress_handoff_progress_count = self
            .bootstrap_progress_handoff_progress_count
            .saturating_add(1);
        self.bootstrap_progress_handoff_no_progress_streak = 0;
        if should_sample_wayland_boot(&WAYLAND_BOOT_PLAN_READY_LOG_COUNT) {
            wayland_log!(
                "[WAYLAND][BOOT][PROGRESS] target_pid={} stage={} policy={} outcome={} need={} post_attach=1 progress_delta={} progress_count={} recv_attempt_delta={} recv_wouldblock_delta={} parse_request_decoded_delta={} registry_bind_decoded_delta={} registry_bind_accepted_delta={} xdg_bind_decoded_delta={} xdg_bind_accepted_delta={} surfaces_concrete_delta={} xdg_get_xdg_surface_attempt_delta={} xdg_surfaces_delta={} xdg_toplevels_delta={} commits_delta={} mapped_surfaces_delta={} window_ready_proofs_delta={}",
                plan.target_pid,
                plan.stage,
                plan.policy,
                wayland_progress_handoff_outcome_label(outcome),
                need.label(),
                progress_delta,
                self.bootstrap_progress_handoff_progress_count,
                post_observable
                    .client_recv_attempt
                    .saturating_sub(plan.pre_observable.client_recv_attempt),
                post_observable
                    .client_recv_wouldblock
                    .saturating_sub(plan.pre_observable.client_recv_wouldblock),
                post_observable
                    .parse_request_decoded
                    .saturating_sub(plan.pre_observable.parse_request_decoded),
                post_observable
                    .registry_bind_decoded
                    .saturating_sub(plan.pre_observable.registry_bind_decoded),
                post_observable
                    .registry_bind_accepted
                    .saturating_sub(plan.pre_observable.registry_bind_accepted),
                post_observable
                    .xdg_bind_decoded
                    .saturating_sub(plan.pre_observable.xdg_bind_decoded),
                post_observable
                    .xdg_bind_accepted
                    .saturating_sub(plan.pre_observable.xdg_bind_accepted),
                post_observable
                    .surfaces_concrete
                    .saturating_sub(plan.pre_observable.surfaces_concrete),
                post_observable
                    .xdg_get_xdg_surface_attempt
                    .saturating_sub(plan.pre_observable.xdg_get_xdg_surface_attempt),
                post_observable
                    .xdg_surfaces
                    .saturating_sub(plan.pre_observable.xdg_surfaces),
                post_observable
                    .xdg_toplevels
                    .saturating_sub(plan.pre_observable.xdg_toplevels),
                post_observable
                    .commits
                    .saturating_sub(plan.pre_observable.commits),
                post_observable
                    .mapped_surfaces
                    .saturating_sub(plan.pre_observable.mapped_surfaces),
                post_observable
                    .window_ready_proofs
                    .saturating_sub(plan.pre_observable.window_ready_proofs)
            );
        }
    }

    fn prepare_runtime_bootstrap_plan(
        &mut self,
        now_ms: u64,
    ) -> Option<WaylandRuntimeBootstrapPlan> {
        let has_dbus_clients = !self.dbus_clients.is_empty();
        let dbus_auth_ready_count = self
            .dbus_clients
            .iter()
            .filter(|c| c.auth_state == DbusAuthState::Ready)
            .count();
        let dbus_hello_done_count = self.dbus_clients.iter().filter(|c| c.hello_done).count();
        let dbus_peer_count = self.dbus_clients.iter().filter(|c| c.peer_pid != 0).count();
        let wayland_window_progress_count = self
            .clients
            .iter()
            .filter(|client| client_window_progress(client))
            .count();
        let wayland_pre_window_progress_count = self
            .clients
            .iter()
            .filter(|client| {
                wayland_client_pre_window_progress_focus_pid(client) != 0
                    || wayland_client_provisional_surface_stall_focus_pid(client, now_ms) != 0
            })
            .count();
        let wayland_provisional_surface_count = self
            .clients
            .iter()
            .filter(|client| wayland_client_provisional_surface_focus_pid(client, now_ms) != 0)
            .count();
        let (dbus_inflight_calls, _, dbus_call_age_max_ms) = self.dbus_call_age_stats(now_ms);
        let (mut min_interval_ms, mut bootstrap_quantum) =
            runtime_bootstrap_schedule(RuntimeBootstrapScheduleInputs {
                has_dbus_clients,
                dbus_hello_done_count,
                dbus_method_calls: self.dbus_method_calls as u64,
                dbus_inflight_calls,
                dbus_call_age_max_ms,
                wayland_window_progress_count,
                wayland_pre_window_progress_count,
                wayland_provisional_surface_count,
            });
        let prepare_trace =
            (self.runtime_count > 0 || !self.clients.is_empty() || !self.dbus_clients.is_empty())
                && should_sample_wayland_boot(&WAYLAND_BOOT_PREPARE_TRACE_LOG_COUNT);
        if self.runtime_count == 0 || self.lead_pid == 0 {
            let (fallback_pid, fallback_policy) = self.bootstrap_fallback_target_pid(now_ms);
            let Some(target_pid) = fallback_pid else {
                self.runtime_bootstrap_cycles = 0;
                self.log_bootstrap_plan_none_sampled(BootstrapPlanNoneLog {
                    reason: "no_runtime_no_fallback",
                    now_ms,
                    min_interval_ms,
                    dbus_peer_count,
                    dbus_hello_done_count,
                    target_window_progress: false,
                    fallback_pid: 0,
                    fallback_policy: "none",
                });
                return None;
            };
            let runtime_member = self.is_runtime_pid(target_pid);
            if !bootstrap_target_passes_revalidation(target_pid, runtime_member, false) {
                if target_pid != 0 {
                    crate::runtime::progress::clear(target_pid);
                }
                self.runtime_bootstrap_cycles = 0;
                self.log_bootstrap_plan_none_sampled(BootstrapPlanNoneLog {
                    reason: "fallback_invalid_target",
                    now_ms,
                    min_interval_ms,
                    dbus_peer_count,
                    dbus_hello_done_count,
                    target_window_progress: false,
                    fallback_pid: target_pid,
                    fallback_policy,
                });
                return None;
            }
            if now_ms != 0
                && now_ms.saturating_sub(self.last_runtime_bootstrap_ms) < min_interval_ms
            {
                self.log_bootstrap_plan_none_sampled(BootstrapPlanNoneLog {
                    reason: "fallback_interval_gate",
                    now_ms,
                    min_interval_ms,
                    dbus_peer_count,
                    dbus_hello_done_count,
                    target_window_progress: false,
                    fallback_pid: target_pid,
                    fallback_policy,
                });
                return None;
            }
            self.last_runtime_bootstrap_ms = now_ms;
            self.runtime_bootstrap_cycles = self.runtime_bootstrap_cycles.saturating_add(1);
            let pre_observable = self.bootstrap_observable_snapshot();
            let plan = WaylandRuntimeBootstrapPlan {
                target_pid,
                policy: fallback_policy,
                stage: "runtime_unknown",
                cycle: self.runtime_bootstrap_cycles,
                runtime_count: self.runtime_count,
                client_count: self.clients.len(),
                dbus_client_count: self.dbus_clients.len(),
                dbus_peer_count,
                dbus_hello_done_count,
                dbus_method_calls: self.dbus_method_calls,
                min_interval_ms,
                bootstrap_quantum,
                lead_state: self.lead_state,
                post_attach_observable: self.bootstrap_has_post_attach_target(target_pid),
                pre_observable,
                log_always: true,
            };
            self.log_bootstrap_plan_ready_sampled(false, &plan);
            return Some(plan);
        }
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_fallback_skipped now_ms={} runtime_count={} lead_pid={} clients={} dbus_clients={} last_bootstrap_ms={} min_interval_ms={}",
                now_ms,
                self.runtime_count,
                self.lead_pid,
                self.clients.len(),
                self.dbus_clients.len(),
                self.last_runtime_bootstrap_ms,
                min_interval_ms
            );
        }
        // Keep boosting until the bootstrap target reaches window-progress.
        //
        // Rationale:
        //   Some GUI stacks (notably DBus-activatable / GApplication flows) may perform
        //   DBus progress (RequestName, etc.) yet still delay Wayland connection until
        //   they receive an Activate call and/or finish internal initialization.
        //   Stopping on unrelated clients can be too early for the actual target process.
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_target_window_before now_ms={} runtime_count={} lead_pid={} dbus_clients={} clients={} runtime_runnable={} runtime_pids={}",
                now_ms,
                self.runtime_count,
                self.lead_pid,
                self.dbus_clients.len(),
                self.clients.len(),
                self.runtime_runnable_pids.len(),
                self.runtime_pids.len()
            );
        }
        let target_client_index = self.bootstrap_target_client_index();
        let target_window_progress = target_client_index
            .map(|idx| client_window_progress(&self.clients[idx]))
            .unwrap_or(false);
        let target_pre_window_progress_pid = target_client_index
            .and_then(|idx| {
                let pid = {
                    let client = &self.clients[idx];
                    let pre_window_progress_pid =
                        wayland_client_pre_window_progress_focus_pid(client);
                    if pre_window_progress_pid != 0 {
                        pre_window_progress_pid
                    } else {
                        wayland_client_provisional_surface_stall_focus_pid(client, now_ms)
                    }
                };
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_provisional_surface_pid = target_client_index
            .and_then(|idx| {
                let pid = wayland_client_provisional_surface_focus_pid(&self.clients[idx], now_ms);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_surface_only_stall_pid = target_client_index
            .and_then(|idx| {
                let pid =
                    wayland_client_provisional_surface_stall_focus_pid(&self.clients[idx], now_ms);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_xdg_bind_pending_pid = target_client_index
            .and_then(|idx| {
                let pid = wayland_client_xdg_bind_pending_focus_pid(&self.clients[idx]);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_xdg_bound_surface_role_pending_pid = target_client_index
            .and_then(|idx| {
                let pid =
                    wayland_client_xdg_bound_surface_role_pending_focus_pid(&self.clients[idx]);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_configure_sent_no_ack_pid = target_client_index
            .and_then(|idx| {
                let pid = wayland_client_configure_sent_no_ack_focus_pid(&self.clients[idx]);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_ack_seen_no_commit_pid = target_client_index
            .and_then(|idx| {
                let pid = wayland_client_ack_seen_no_commit_focus_pid(&self.clients[idx]);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_registry_bound_pre_surface_pid = target_client_index
            .and_then(|idx| {
                let pid = wayland_client_registry_bound_pre_surface_focus_pid(&self.clients[idx]);
                let runtime_churn_candidate =
                    self.should_keep_activation_pid_despite_runtime_churn(pid);
                if pid == 0 || (!self.is_runtime_pid(pid) && !runtime_churn_candidate) {
                    None
                } else {
                    Some(pid)
                }
            })
            .unwrap_or(0);
        let target_pre_window_progress_runnable_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_pre_window_progress_pid,
            true,
        );
        let target_pre_window_progress_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_pre_window_progress_pid,
            false,
        );
        let target_provisional_surface_runnable_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_provisional_surface_pid,
            true,
        );
        let target_provisional_surface_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_provisional_surface_pid,
            false,
        );
        let target_xdg_bind_pending_runnable_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_xdg_bind_pending_pid,
            true,
        );
        let target_xdg_bound_surface_role_pending_runnable_thread_pids =
            target_runtime_sibling_thread_pids(
                self.runtime_all_thread_candidates.as_slice(),
                target_xdg_bound_surface_role_pending_pid,
                true,
            );
        let target_ack_seen_no_commit_runnable_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_ack_seen_no_commit_pid,
            true,
        );
        let target_ack_seen_no_commit_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_ack_seen_no_commit_pid,
            false,
        );
        let target_registry_bound_pre_surface_runnable_thread_pids =
            target_runtime_sibling_thread_pids(
                self.runtime_all_thread_candidates.as_slice(),
                target_registry_bound_pre_surface_pid,
                true,
            );
        let target_registry_bound_pre_surface_thread_pids = target_runtime_sibling_thread_pids(
            self.runtime_all_thread_candidates.as_slice(),
            target_registry_bound_pre_surface_pid,
            false,
        );
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_target_window_after now_ms={} target_client_index={:?} target_window_progress={} target_pre_window_progress_pid={} target_provisional_surface_pid={} target_surface_only_stall_pid={} target_xdg_bind_pending_pid={} target_xdg_bound_surface_role_pending_pid={} target_configure_sent_no_ack_pid={} target_ack_seen_no_commit_pid={} target_registry_bound_pre_surface_pid={} runtime_count={} lead_pid={} clients={} dbus_clients={}",
                now_ms,
                target_client_index,
                if target_window_progress { 1 } else { 0 },
                target_pre_window_progress_pid,
                target_provisional_surface_pid,
                target_surface_only_stall_pid,
                target_xdg_bind_pending_pid,
                target_xdg_bound_surface_role_pending_pid,
                target_configure_sent_no_ack_pid,
                target_ack_seen_no_commit_pid,
                target_registry_bound_pre_surface_pid,
                self.runtime_count,
                self.lead_pid,
                self.clients.len(),
                self.dbus_clients.len()
            );
        }
        if target_window_progress && target_ack_seen_no_commit_pid == 0 {
            self.runtime_bootstrap_cycles = 0;
            self.log_bootstrap_plan_none_sampled(BootstrapPlanNoneLog {
                reason: "target_window_progress",
                now_ms,
                min_interval_ms,
                dbus_peer_count,
                dbus_hello_done_count,
                target_window_progress: true,
                fallback_pid: 0,
                fallback_policy: "none",
            });
            return None;
        }
        let mut target_pid = self.lead_pid;
        let mut policy = "lead";
        let mut stage = "default";
        let mut dbus_runtime_peers: Vec<u32> = Vec::new();
        let mut dbus_runtime_runnable_peers: Vec<u32> = Vec::new();
        let xdg_bind_pending_client_flush =
            target_xdg_bind_pending_pid != 0 && dbus_hello_done_count != 0;
        if xdg_bind_pending_client_flush {
            min_interval_ms = WAYLAND_RUNTIME_BOOTSTRAP_DBUS_STALLED_MIN_MS;
            bootstrap_quantum = WAYLAND_RUNTIME_BOOTSTRAP_DBUS_STALLED_QUANTUM;
        }
        if has_dbus_clients {
            for c in self.dbus_clients.iter() {
                if c.peer_pid == 0 {
                    continue;
                }
                if !self.is_runtime_pid(c.peer_pid) {
                    continue;
                }
                push_unique_pid(&mut dbus_runtime_peers, c.peer_pid);
                if self.is_runtime_runnable_pid(c.peer_pid) {
                    push_unique_pid(&mut dbus_runtime_runnable_peers, c.peer_pid);
                }
            }
        }
        if prepare_trace {
            let elapsed_ms = now_ms.saturating_sub(self.last_runtime_bootstrap_ms);
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_interval_before now_ms={} last_bootstrap_ms={} elapsed_ms={} min_interval_ms={} cycle={} runtime_count={} lead_pid={}",
                now_ms,
                self.last_runtime_bootstrap_ms,
                elapsed_ms,
                min_interval_ms,
                self.runtime_bootstrap_cycles,
                self.runtime_count,
                self.lead_pid
            );
        }
        if now_ms != 0 && now_ms.saturating_sub(self.last_runtime_bootstrap_ms) < min_interval_ms {
            self.log_bootstrap_plan_none_sampled(BootstrapPlanNoneLog {
                reason: "interval_gate",
                now_ms,
                min_interval_ms,
                dbus_peer_count,
                dbus_hello_done_count,
                target_window_progress: false,
                fallback_pid: 0,
                fallback_policy: "none",
            });
            return None;
        }
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_interval_after now_ms={} last_bootstrap_ms={} min_interval_ms={} cycle={} runtime_count={} lead_pid={}",
                now_ms,
                self.last_runtime_bootstrap_ms,
                min_interval_ms,
                self.runtime_bootstrap_cycles,
                self.runtime_count,
                self.lead_pid
            );
        }
        self.last_runtime_bootstrap_ms = now_ms;
        self.runtime_bootstrap_cycles = self.runtime_bootstrap_cycles.saturating_add(1);
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_branch_before now_ms={} has_dbus_clients={} cycle={} runtime_count={} lead_pid={} runtime_runnable={} runtime_pids={} dbus_peers={} hello_done={} dbus_calls={}",
                now_ms,
                if has_dbus_clients { 1 } else { 0 },
                self.runtime_bootstrap_cycles,
                self.runtime_count,
                self.lead_pid,
                self.runtime_runnable_pids.len(),
                self.runtime_pids.len(),
                dbus_peer_count,
                dbus_hello_done_count,
                self.dbus_method_calls
            );
        }

        let bootstrap_escape_pressure = bootstrap_thread_escape_pressure(
            self.bootstrap_throttle_streak,
            self.bootstrap_progress_handoff_no_progress_streak,
        );
        if has_dbus_clients {
            let early_dbus_bootstrap = dbus_hello_done_count == 0 || self.dbus_method_calls == 0;
            let merged_runtime_runnable = merged_bootstrap_runtime_runnable_pids(
                dbus_runtime_runnable_peers.as_slice(),
                self.runtime_runnable_pids.as_slice(),
            );
            let wayland_pre_surface_handoff_complete_count = self
                .clients
                .iter()
                .filter(|client| wayland_client_pre_surface_runtime_handoff_complete(client))
                .count();
            let expand_runtime_bootstrap = should_expand_runtime_bootstrap_after_hello(
                dbus_hello_done_count,
                self.dbus_method_calls as u64,
                wayland_window_progress_count,
                wayland_pre_surface_handoff_complete_count,
                wayland_pre_window_progress_count,
                dbus_runtime_runnable_peers.len(),
                merged_runtime_runnable.len(),
            );
            let probe_runtime_threads = should_probe_runtime_sibling_threads(
                self.runtime_count,
                self.runtime_thread_pids.len(),
                dbus_hello_done_count,
                self.dbus_method_calls as u64,
                self.clients.len(),
                bootstrap_escape_pressure,
            );
            let probe_pre_hello_runtime_threads = should_probe_runtime_sibling_threads_before_hello(
                self.runtime_count,
                self.runtime_thread_pids.len(),
                dbus_auth_ready_count,
                dbus_hello_done_count,
                self.dbus_method_calls as u64,
                self.clients.len(),
            );
            let escape_pre_window_progress_threads =
                !hold_pre_window_progress_target_during_post_registry_pre_bind(
                    self.clients.as_slice(),
                    target_pre_window_progress_pid,
                    now_ms,
                ) && should_escape_pre_window_progress_to_runtime_sibling_threads(
                    self.runtime_count,
                    self.runtime_thread_pids.len(),
                    dbus_hello_done_count,
                    target_pre_window_progress_pid,
                    bootstrap_escape_pressure,
                );
            let escape_target_pre_window_progress_threads =
                !hold_pre_window_progress_target_during_post_registry_pre_bind(
                    self.clients.as_slice(),
                    target_pre_window_progress_pid,
                    now_ms,
                ) && should_escape_target_client_to_runtime_sibling_threads(
                    target_pre_window_progress_pid,
                    target_pre_window_progress_thread_pids.len(),
                    bootstrap_escape_pressure,
                );
            let escape_stalled_target_pre_window_progress_threads =
                !hold_pre_window_progress_target_during_post_registry_pre_bind(
                    self.clients.as_slice(),
                    target_pre_window_progress_pid,
                    now_ms,
                ) && should_escape_stalled_dbus_target_to_runtime_sibling_threads(
                    dbus_inflight_calls,
                    dbus_call_age_max_ms,
                    target_pre_window_progress_pid,
                    target_pre_window_progress_thread_pids.len(),
                );
            let stalled_dbus_surface_only_no_xdg_target =
                escape_stalled_target_pre_window_progress_threads
                    && target_surface_only_stall_pid != 0
                    && target_surface_only_stall_pid == target_pre_window_progress_pid
                    && matched_surface_only_no_xdg_client(
                        self.clients.as_slice(),
                        target_pre_window_progress_pid,
                    );
            let escape_surface_only_stall_threads = target_surface_only_stall_pid != 0
                && target_surface_only_stall_pid == target_pre_window_progress_pid
                && should_escape_surface_only_stall_to_runtime_sibling_threads(
                    self.runtime_count,
                    dbus_hello_done_count,
                    self.dbus_method_calls as u64,
                    target_surface_only_stall_pid,
                    target_pre_window_progress_thread_pids.len(),
                );
            let xdg_bound_surface_role_pending =
                target_xdg_bound_surface_role_pending_pid != 0 && dbus_hello_done_count != 0;
            let configure_sent_no_ack = target_configure_sent_no_ack_pid != 0;
            let ack_seen_no_commit = target_ack_seen_no_commit_pid != 0;
            let registry_bound_pre_surface_handoff =
                target_registry_bound_pre_surface_pid != 0 && dbus_hello_done_count != 0;
            let escape_ack_seen_no_commit_threads =
                should_escape_ack_seen_no_commit_to_runtime_sibling_threads(
                    target_ack_seen_no_commit_pid,
                    target_ack_seen_no_commit_thread_pids.len(),
                    bootstrap_escape_pressure,
                    self.bootstrap_progress_handoff_no_progress_latest_stage,
                    self.bootstrap_progress_handoff_no_progress_latest_need,
                    self.bootstrap_progress_handoff_no_progress_streak,
                );
            let escape_target_provisional_surface_threads =
                should_escape_target_client_to_runtime_sibling_threads(
                    target_provisional_surface_pid,
                    target_provisional_surface_thread_pids.len(),
                    bootstrap_escape_pressure,
                );
            let escape_stalled_target_provisional_surface_threads =
                should_escape_stalled_dbus_target_to_runtime_sibling_threads(
                    dbus_inflight_calls,
                    dbus_call_age_max_ms,
                    target_provisional_surface_pid,
                    target_provisional_surface_thread_pids.len(),
                );
            if xdg_bind_pending_client_flush {
                stage = "wayland_xdg_bind_pending_client_flush_thread_escape";
                if let Some((pid, picked_policy)) = pick_xdg_bind_pending_bootstrap_pid(
                    target_xdg_bind_pending_pid,
                    self.is_runtime_runnable_pid(target_xdg_bind_pending_pid),
                    target_xdg_bind_pending_runnable_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = picked_policy;
                } else {
                    target_pid = target_xdg_bind_pending_pid;
                    policy = if self.is_runtime_runnable_pid(target_xdg_bind_pending_pid) {
                        "target_client_xdg_bind_pending_client_flush_runnable"
                    } else {
                        "target_client_xdg_bind_pending_client_flush"
                    };
                }
            } else if xdg_bound_surface_role_pending {
                stage = "wayland_xdg_bound_surface_role_pending_thread_escape";
                if let Some((pid, picked_policy)) =
                    pick_xdg_bound_surface_role_pending_bootstrap_pid(
                        target_xdg_bound_surface_role_pending_pid,
                        self.is_runtime_runnable_pid(target_xdg_bound_surface_role_pending_pid),
                        target_xdg_bound_surface_role_pending_runnable_thread_pids.as_slice(),
                        self.bootstrap_last_pid,
                    )
                {
                    target_pid = pid;
                    policy = picked_policy;
                } else {
                    target_pid = target_xdg_bound_surface_role_pending_pid;
                    policy = if self
                        .is_runtime_runnable_pid(target_xdg_bound_surface_role_pending_pid)
                    {
                        "target_client_xdg_bound_surface_role_pending_runnable"
                    } else {
                        "target_client_xdg_bound_surface_role_pending"
                    };
                }
            } else if configure_sent_no_ack {
                stage = "wayland_configure_sent_no_ack";
                target_pid = target_configure_sent_no_ack_pid;
                policy = if self.is_runtime_runnable_pid(target_configure_sent_no_ack_pid) {
                    "target_client_configure_sent_no_ack_runnable"
                } else {
                    "target_client_configure_sent_no_ack"
                };
            } else if ack_seen_no_commit {
                stage = "wayland_ack_seen_no_commit";
                if escape_ack_seen_no_commit_threads {
                    let no_progress_escape = ack_seen_no_commit_no_progress_escape_active(
                        self.bootstrap_progress_handoff_no_progress_latest_stage,
                        self.bootstrap_progress_handoff_no_progress_latest_need,
                        self.bootstrap_progress_handoff_no_progress_streak,
                    );
                    if let Some((pid, picked_policy)) = pick_ack_seen_no_commit_bootstrap_pid(
                        BootstrapThreadPickInputs {
                            target_pid: target_ack_seen_no_commit_pid,
                            target_is_runnable: self
                                .is_runtime_runnable_pid(target_ack_seen_no_commit_pid),
                            runnable_sibling_thread_pids:
                                target_ack_seen_no_commit_runnable_thread_pids.as_slice(),
                            sibling_thread_pids: target_ack_seen_no_commit_thread_pids.as_slice(),
                            cycle: self.runtime_bootstrap_cycles,
                            bootstrap_last_pid: self.bootstrap_last_pid,
                        },
                        no_progress_escape,
                        false,
                    ) {
                        target_pid = pid;
                        policy = picked_policy;
                    } else {
                        target_pid = target_ack_seen_no_commit_pid;
                        policy = if self.is_runtime_runnable_pid(target_ack_seen_no_commit_pid) {
                            "target_client_ack_seen_no_commit_runnable"
                        } else {
                            "target_client_ack_seen_no_commit"
                        };
                    }
                } else {
                    target_pid = target_ack_seen_no_commit_pid;
                    policy = if self.is_runtime_runnable_pid(target_ack_seen_no_commit_pid) {
                        "target_client_ack_seen_no_commit_runnable"
                    } else {
                        "target_client_ack_seen_no_commit"
                    };
                }
            } else if registry_bound_pre_surface_handoff {
                stage = "wayland_registry_bound_pre_surface_handoff";
                let response_consumer_candidates =
                    registry_bound_pre_surface_response_consumer_candidates(
                        target_registry_bound_pre_surface_pid,
                        self.lead_pid,
                        target_registry_bound_pre_surface_runnable_thread_pids.as_slice(),
                        target_registry_bound_pre_surface_thread_pids.as_slice(),
                    );
                self.sync_registry_bound_pre_surface_response_consumer_probe(
                    target_registry_bound_pre_surface_pid,
                    response_consumer_candidates,
                );
                if let Some((pid, picked_policy)) = pick_registry_bound_pre_surface_bootstrap_pid(
                    BootstrapThreadPickInputs {
                        target_pid: target_registry_bound_pre_surface_pid,
                        target_is_runnable: self
                            .is_runtime_runnable_pid(target_registry_bound_pre_surface_pid),
                        runnable_sibling_thread_pids:
                            target_registry_bound_pre_surface_runnable_thread_pids.as_slice(),
                        sibling_thread_pids: target_registry_bound_pre_surface_thread_pids
                            .as_slice(),
                        cycle: self.runtime_bootstrap_cycles,
                        bootstrap_last_pid: self.bootstrap_last_pid,
                    },
                    RegistryBoundPreSurfaceResponseConsumers {
                        candidates: self
                            .registry_bound_pre_surface_response_consumer_probe_candidates
                            .as_slice(),
                        seen_pids: self
                            .registry_bound_pre_surface_response_consumer_probe_seen_pids
                            .as_slice(),
                    },
                ) {
                    target_pid = pid;
                    policy = picked_policy;
                } else {
                    target_pid = target_registry_bound_pre_surface_pid;
                    policy = if self.is_runtime_runnable_pid(target_registry_bound_pre_surface_pid)
                    {
                        "target_client_registry_bound_pre_surface_handoff_runnable"
                    } else {
                        "target_client_registry_bound_pre_surface_handoff"
                    };
                }
            } else if target_pre_window_progress_pid != 0 {
                if escape_stalled_target_pre_window_progress_threads {
                    if stalled_dbus_surface_only_no_xdg_target {
                        stage = "wayland_pre_window_progress_stalled_dbus_surface_only_no_xdg";
                        if let Some((pid, picked_policy)) =
                            pick_surface_only_no_xdg_stalled_dbus_bootstrap_pid(
                                target_pre_window_progress_pid,
                                self.is_runtime_runnable_pid(target_pre_window_progress_pid),
                                target_pre_window_progress_runnable_thread_pids.as_slice(),
                                target_pre_window_progress_thread_pids.as_slice(),
                                self.runtime_bootstrap_cycles,
                            )
                        {
                            target_pid = pid;
                            policy = picked_policy;
                        } else {
                            target_pid = target_pre_window_progress_pid;
                            policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid)
                            {
                                "target_client_pre_window_progress_runnable"
                            } else {
                                "target_client_pre_window_progress"
                            };
                        }
                    } else if let Some(pid) = pick_bootstrap_pid(
                        target_pre_window_progress_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        stage = "wayland_pre_window_progress_stalled_dbus_thread_escape";
                        target_pid = pid;
                        policy = "runtime_thread_rr_pre_window_progress_stalled_dbus";
                    } else {
                        stage = "wayland_pre_window_progress_stalled_dbus_thread_escape";
                        target_pid = target_pre_window_progress_pid;
                        policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                            "target_client_pre_window_progress_runnable"
                        } else {
                            "target_client_pre_window_progress"
                        };
                    }
                } else if escape_surface_only_stall_threads {
                    stage = "wayland_surface_only_stall_thread_escape";
                    if let Some(pid) = pick_bootstrap_pid(
                        target_pre_window_progress_runnable_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_runnable_surface_only_stall";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        target_pre_window_progress_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_surface_only_stall";
                    } else {
                        target_pid = target_pre_window_progress_pid;
                        policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                            "target_client_pre_window_progress_runnable"
                        } else {
                            "target_client_pre_window_progress"
                        };
                    }
                } else if escape_target_pre_window_progress_threads {
                    stage = "wayland_pre_window_progress_thread_escape";
                    if let Some(pid) = pick_bootstrap_pid(
                        target_pre_window_progress_runnable_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_runnable_pre_window_progress";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        target_pre_window_progress_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_pre_window_progress";
                    } else {
                        target_pid = target_pre_window_progress_pid;
                        policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                            "target_client_pre_window_progress_runnable"
                        } else {
                            "target_client_pre_window_progress"
                        };
                    }
                } else if escape_pre_window_progress_threads {
                    stage = "wayland_pre_window_progress_thread_escape";
                    if let Some(pid) = pick_bootstrap_pid(
                        self.runtime_runnable_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_runnable_pre_window_progress";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        self.runtime_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_pre_window_progress";
                    } else {
                        target_pid = target_pre_window_progress_pid;
                        policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                            "target_client_pre_window_progress_runnable"
                        } else {
                            "target_client_pre_window_progress"
                        };
                    }
                } else {
                    stage = "wayland_pre_window_progress";
                    target_pid = target_pre_window_progress_pid;
                    policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                        "target_client_pre_window_progress_runnable"
                    } else {
                        "target_client_pre_window_progress"
                    };
                }
            } else if target_provisional_surface_pid != 0 {
                if escape_stalled_target_provisional_surface_threads {
                    stage = "wayland_surface_only_provisional_stalled_dbus_thread_escape";
                    if let Some(pid) = pick_bootstrap_pid(
                        target_provisional_surface_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_provisional_surface_stalled_dbus";
                    } else {
                        target_pid = target_provisional_surface_pid;
                        policy = if self.is_runtime_runnable_pid(target_provisional_surface_pid) {
                            "target_client_provisional_surface_runnable"
                        } else {
                            "target_client_provisional_surface"
                        };
                    }
                } else if escape_target_provisional_surface_threads {
                    stage = "wayland_surface_only_provisional_thread_escape";
                    if let Some(pid) = pick_bootstrap_pid(
                        target_provisional_surface_runnable_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_runnable_provisional_surface";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        target_provisional_surface_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_provisional_surface";
                    } else {
                        target_pid = target_provisional_surface_pid;
                        policy = if self.is_runtime_runnable_pid(target_provisional_surface_pid) {
                            "target_client_provisional_surface_runnable"
                        } else {
                            "target_client_provisional_surface"
                        };
                    }
                } else {
                    stage = "wayland_surface_only_provisional";
                    target_pid = target_provisional_surface_pid;
                    policy = if self.is_runtime_runnable_pid(target_provisional_surface_pid) {
                        "target_client_provisional_surface_runnable"
                    } else {
                        "target_client_provisional_surface"
                    };
                }
            } else if early_dbus_bootstrap {
                stage = if probe_pre_hello_runtime_threads {
                    "dbus_pre_hello_thread_probe"
                } else if probe_runtime_threads {
                    "dbus_post_hello_thread_escape"
                } else if expand_runtime_bootstrap {
                    "dbus_post_hello"
                } else {
                    "dbus_early"
                };
                if probe_pre_hello_runtime_threads {
                    if let Some(pid) = pick_bootstrap_pid(
                        self.runtime_runnable_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_runnable_pre_hello";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        self.runtime_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_pre_hello";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        dbus_runtime_runnable_peers.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "dbus_peer_rr_runnable_early";
                    }
                } else if probe_runtime_threads {
                    if let Some(pid) = pick_bootstrap_pid(
                        self.runtime_runnable_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_runnable_post_hello";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        self.runtime_thread_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "runtime_thread_rr_post_hello";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        dbus_runtime_runnable_peers.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "dbus_peer_rr_runnable_early";
                    }
                } else if expand_runtime_bootstrap {
                    if let Some(pid) = pick_bootstrap_pid(
                        merged_runtime_runnable.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "dbus_plus_runtime_runnable_post_hello";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        dbus_runtime_runnable_peers.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "dbus_peer_rr_runnable_early";
                    }
                } else if let Some(pid) = pick_bootstrap_pid(
                    dbus_runtime_runnable_peers.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "dbus_peer_rr_runnable_early";
                } else {
                    if let Some(pid) = pick_bootstrap_pid(
                        merged_runtime_runnable.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "dbus_plus_runtime_runnable";
                    } else if let Some(pid) = pick_bootstrap_pid(
                        dbus_runtime_peers.as_slice(),
                        self.runtime_bootstrap_cycles,
                    ) {
                        target_pid = pid;
                        policy = "dbus_peer";
                    } else {
                        let mut stable_runtime_runnable: Vec<u32> = Vec::new();
                        if self.lead_pid != 0 && self.is_runtime_runnable_pid(self.lead_pid) {
                            push_unique_pid(&mut stable_runtime_runnable, self.lead_pid);
                        }
                        if self.aux_pid != 0 && self.is_runtime_runnable_pid(self.aux_pid) {
                            push_unique_pid(&mut stable_runtime_runnable, self.aux_pid);
                        }
                        if let Some(pid) = pick_bootstrap_pid(
                            stable_runtime_runnable.as_slice(),
                            self.runtime_bootstrap_cycles,
                        ) {
                            target_pid = pid;
                            policy = "stable_runnable";
                        } else if self.lead_pid != 0 {
                            target_pid = self.lead_pid;
                            policy = "stable_lead";
                        } else if self.aux_pid != 0 {
                            target_pid = self.aux_pid;
                            policy = "stable_aux";
                        } else if self.aux2_pid != 0 {
                            // Explicit last-resort fallback only.
                            target_pid = self.aux2_pid;
                            policy = "aux2_fallback";
                        } else if let Some(pid) = pick_bootstrap_pid(
                            self.runtime_pids.as_slice(),
                            self.runtime_bootstrap_cycles,
                        ) {
                            target_pid = pid;
                            policy = "runtime_fallback";
                        }
                    }
                }
            } else {
                stage = "dbus_active";
                if let Some(pid) = pick_bootstrap_pid(
                    dbus_runtime_runnable_peers.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "dbus_peer_rr_runnable";
                } else if let Some(pid) =
                    pick_bootstrap_pid(dbus_runtime_peers.as_slice(), self.runtime_bootstrap_cycles)
                {
                    target_pid = pid;
                    policy = "dbus_peer_rr";
                } else if let Some(pid) = pick_bootstrap_pid(
                    self.runtime_runnable_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_rr_runnable";
                } else if let Some(pid) =
                    pick_bootstrap_pid(self.runtime_pids.as_slice(), self.runtime_bootstrap_cycles)
                {
                    target_pid = pid;
                    policy = "runtime_rr_all";
                }
            }
        } else if target_xdg_bound_surface_role_pending_pid != 0 {
            stage = "wayland_xdg_bound_surface_role_pending_no_dbus_thread_escape";
            if let Some((pid, picked_policy)) = pick_xdg_bound_surface_role_pending_bootstrap_pid(
                target_xdg_bound_surface_role_pending_pid,
                self.is_runtime_runnable_pid(target_xdg_bound_surface_role_pending_pid),
                target_xdg_bound_surface_role_pending_runnable_thread_pids.as_slice(),
                self.bootstrap_last_pid,
            ) {
                target_pid = pid;
                policy = picked_policy;
            } else {
                target_pid = target_xdg_bound_surface_role_pending_pid;
                policy = if self.is_runtime_runnable_pid(target_xdg_bound_surface_role_pending_pid)
                {
                    "target_client_xdg_bound_surface_role_pending_runnable"
                } else {
                    "target_client_xdg_bound_surface_role_pending"
                };
            }
        } else if target_configure_sent_no_ack_pid != 0 {
            stage = "wayland_configure_sent_no_ack_no_dbus";
            target_pid = target_configure_sent_no_ack_pid;
            policy = if self.is_runtime_runnable_pid(target_configure_sent_no_ack_pid) {
                "target_client_configure_sent_no_ack_runnable"
            } else {
                "target_client_configure_sent_no_ack"
            };
        } else if target_ack_seen_no_commit_pid != 0 {
            stage = "wayland_ack_seen_no_commit_no_dbus";
            if should_escape_ack_seen_no_commit_to_runtime_sibling_threads(
                target_ack_seen_no_commit_pid,
                target_ack_seen_no_commit_thread_pids.len(),
                bootstrap_escape_pressure,
                self.bootstrap_progress_handoff_no_progress_latest_stage,
                self.bootstrap_progress_handoff_no_progress_latest_need,
                self.bootstrap_progress_handoff_no_progress_streak,
            ) {
                stage = "wayland_ack_seen_no_commit_no_dbus_thread_escape";
                let no_progress_escape = ack_seen_no_commit_no_progress_escape_active(
                    self.bootstrap_progress_handoff_no_progress_latest_stage,
                    self.bootstrap_progress_handoff_no_progress_latest_need,
                    self.bootstrap_progress_handoff_no_progress_streak,
                );
                if let Some((pid, picked_policy)) = pick_ack_seen_no_commit_bootstrap_pid(
                    BootstrapThreadPickInputs {
                        target_pid: target_ack_seen_no_commit_pid,
                        target_is_runnable: self
                            .is_runtime_runnable_pid(target_ack_seen_no_commit_pid),
                        runnable_sibling_thread_pids:
                            target_ack_seen_no_commit_runnable_thread_pids.as_slice(),
                        sibling_thread_pids: target_ack_seen_no_commit_thread_pids.as_slice(),
                        cycle: self.runtime_bootstrap_cycles,
                        bootstrap_last_pid: self.bootstrap_last_pid,
                    },
                    no_progress_escape,
                    true,
                ) {
                    target_pid = pid;
                    policy = picked_policy;
                } else {
                    target_pid = target_ack_seen_no_commit_pid;
                    policy = if self.is_runtime_runnable_pid(target_ack_seen_no_commit_pid) {
                        "target_client_ack_seen_no_commit_runnable"
                    } else {
                        "target_client_ack_seen_no_commit"
                    };
                }
            } else {
                target_pid = target_ack_seen_no_commit_pid;
                policy = if self.is_runtime_runnable_pid(target_ack_seen_no_commit_pid) {
                    "target_client_ack_seen_no_commit_runnable"
                } else {
                    "target_client_ack_seen_no_commit"
                };
            }
        } else if target_pre_window_progress_pid != 0 {
            if should_escape_target_client_to_runtime_sibling_threads(
                target_pre_window_progress_pid,
                target_pre_window_progress_thread_pids.len(),
                bootstrap_escape_pressure,
            ) {
                stage = "wayland_pre_window_progress_no_dbus_thread_escape";
                if let Some(pid) = pick_bootstrap_pid(
                    target_pre_window_progress_runnable_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_runnable_pre_window_progress_no_dbus";
                } else if let Some(pid) = pick_bootstrap_pid(
                    target_pre_window_progress_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_pre_window_progress_no_dbus";
                } else {
                    target_pid = target_pre_window_progress_pid;
                    policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                        "target_client_pre_window_progress_runnable"
                    } else {
                        "target_client_pre_window_progress"
                    };
                }
            } else if should_escape_no_dbus_target_to_runtime_sibling_threads(
                self.runtime_count,
                self.runtime_thread_pids.len(),
                target_pre_window_progress_pid,
                bootstrap_escape_pressure,
            ) {
                stage = "wayland_pre_window_progress_no_dbus_thread_escape";
                if let Some(pid) = pick_bootstrap_pid(
                    self.runtime_runnable_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_runnable_pre_window_progress_no_dbus";
                } else if let Some(pid) = pick_bootstrap_pid(
                    self.runtime_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_pre_window_progress_no_dbus";
                } else {
                    target_pid = target_pre_window_progress_pid;
                    policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                        "target_client_pre_window_progress_runnable"
                    } else {
                        "target_client_pre_window_progress"
                    };
                }
            } else {
                stage = "wayland_pre_window_progress_no_dbus";
                target_pid = target_pre_window_progress_pid;
                policy = if self.is_runtime_runnable_pid(target_pre_window_progress_pid) {
                    "target_client_pre_window_progress_runnable"
                } else {
                    "target_client_pre_window_progress"
                };
            }
        } else if target_provisional_surface_pid != 0 {
            if should_escape_target_client_to_runtime_sibling_threads(
                target_provisional_surface_pid,
                target_provisional_surface_thread_pids.len(),
                bootstrap_escape_pressure,
            ) {
                stage = "wayland_surface_only_provisional_no_dbus_thread_escape";
                if let Some(pid) = pick_bootstrap_pid(
                    target_provisional_surface_runnable_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_runnable_provisional_surface_no_dbus";
                } else if let Some(pid) = pick_bootstrap_pid(
                    target_provisional_surface_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_provisional_surface_no_dbus";
                } else {
                    target_pid = target_provisional_surface_pid;
                    policy = if self.is_runtime_runnable_pid(target_provisional_surface_pid) {
                        "target_client_provisional_surface_runnable"
                    } else {
                        "target_client_provisional_surface"
                    };
                }
            } else if should_escape_no_dbus_target_to_runtime_sibling_threads(
                self.runtime_count,
                self.runtime_thread_pids.len(),
                target_provisional_surface_pid,
                bootstrap_escape_pressure,
            ) {
                stage = "wayland_surface_only_provisional_no_dbus_thread_escape";
                if let Some(pid) = pick_bootstrap_pid(
                    self.runtime_runnable_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_runnable_provisional_surface_no_dbus";
                } else if let Some(pid) = pick_bootstrap_pid(
                    self.runtime_thread_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                ) {
                    target_pid = pid;
                    policy = "runtime_thread_rr_provisional_surface_no_dbus";
                } else {
                    target_pid = target_provisional_surface_pid;
                    policy = if self.is_runtime_runnable_pid(target_provisional_surface_pid) {
                        "target_client_provisional_surface_runnable"
                    } else {
                        "target_client_provisional_surface"
                    };
                }
            } else {
                stage = "wayland_surface_only_provisional_no_dbus";
                target_pid = target_provisional_surface_pid;
                policy = if self.is_runtime_runnable_pid(target_provisional_surface_pid) {
                    "target_client_provisional_surface_runnable"
                } else {
                    "target_client_provisional_surface"
                };
            }
        } else {
            stage = "no_dbus";
            let no_dbus_thread_pids =
                runtime_thread_candidate_pids(self.runtime_all_thread_candidates.as_slice(), false);
            let no_dbus_runnable_thread_pids =
                runtime_thread_candidate_pids(self.runtime_all_thread_candidates.as_slice(), true);
            let no_dbus_continuation_candidate_pids = no_dbus_runtime_continuation_candidate_pids(
                no_dbus_runnable_thread_pids.as_slice(),
                self.runtime_runnable_pids.as_slice(),
            );
            let no_dbus_escape_pressure = no_dbus_bootstrap_thread_escape_pressure(
                self.runtime_bootstrap_cycles,
                self.bootstrap_throttle_streak,
                self.bootstrap_progress_handoff_no_progress_streak,
            );
            if prepare_trace {
                wayland_log!(
                    "[WAYLAND][BOOT] stage=prepare_trace_no_dbus_enter now_ms={} cycle={} lead_pid={} runtime_runnable={} runtime_pids={}",
                    now_ms,
                    self.runtime_bootstrap_cycles,
                    self.lead_pid,
                    self.runtime_runnable_pids.len(),
                    self.runtime_pids.len()
                );
                wayland_log!(
                    "[WAYLAND][BOOT] stage=prepare_trace_pick_runnable_before now_ms={} cycle={} candidates={} lead_pid={}",
                    now_ms,
                    self.runtime_bootstrap_cycles,
                    self.runtime_runnable_pids.len(),
                    self.lead_pid
                );
            }
            let no_dbus_thread_escape = should_escape_no_dbus_target_to_runtime_sibling_threads(
                self.runtime_count,
                no_dbus_thread_pids.len(),
                self.lead_pid,
                no_dbus_escape_pressure,
            );
            let no_dbus_thread_escape_has_progress_interest =
                no_dbus_runtime_thread_escape_has_progress_interest(
                    has_dbus_clients,
                    self.clients.len(),
                    no_dbus_thread_pids.len(),
                );
            let thread_escape_pid =
                if no_dbus_thread_escape && no_dbus_thread_escape_has_progress_interest {
                    pick_bootstrap_pid(
                        no_dbus_continuation_candidate_pids.as_slice(),
                        self.runtime_bootstrap_cycles,
                    )
                    .map(|pid| {
                        let policy = if no_dbus_runnable_thread_pids.contains(&pid) {
                            "runtime_thread_rr_runnable_no_dbus"
                        } else {
                            "runtime_rr_runnable_no_dbus_escape"
                        };
                        (pid, policy)
                    })
                } else {
                    None
                };
            let runnable_pid = if thread_escape_pid.is_some() {
                None
            } else {
                pick_bootstrap_pid(
                    self.runtime_runnable_pids.as_slice(),
                    self.runtime_bootstrap_cycles,
                )
            };
            if prepare_trace {
                wayland_log!(
                    "[WAYLAND][BOOT] stage=prepare_trace_pick_runnable_after now_ms={} cycle={} picked={:?} candidates={} thread_escape={} thread_escape_interest={} runtime_threads={} runtime_runnable_threads={}",
                    now_ms,
                    self.runtime_bootstrap_cycles,
                    runnable_pid,
                    self.runtime_runnable_pids.len(),
                    if no_dbus_thread_escape { 1 } else { 0 },
                    if no_dbus_thread_escape_has_progress_interest {
                        1
                    } else {
                        0
                    },
                    no_dbus_thread_pids.len(),
                    no_dbus_runnable_thread_pids.len()
                );
            }
            if let Some((pid, picked_policy)) = thread_escape_pid {
                target_pid = pid;
                policy = picked_policy;
                stage = "no_dbus_thread_escape";
            } else if let Some(pid) = runnable_pid {
                target_pid = pid;
                policy = "runtime_rr_runnable";
            } else {
                if prepare_trace {
                    wayland_log!(
                        "[WAYLAND][BOOT] stage=prepare_trace_pick_runtime_before now_ms={} cycle={} candidates={} lead_pid={}",
                        now_ms,
                        self.runtime_bootstrap_cycles,
                        self.runtime_pids.len(),
                        self.lead_pid
                    );
                }
                let runtime_pid =
                    pick_bootstrap_pid(self.runtime_pids.as_slice(), self.runtime_bootstrap_cycles);
                if prepare_trace {
                    wayland_log!(
                        "[WAYLAND][BOOT] stage=prepare_trace_pick_runtime_after now_ms={} cycle={} picked={:?} candidates={}",
                        now_ms,
                        self.runtime_bootstrap_cycles,
                        runtime_pid,
                        self.runtime_pids.len()
                    );
                }
                if let Some(pid) = runtime_pid {
                    target_pid = pid;
                    policy = "runtime_rr_all";
                }
            }
        }
        let target_tgid = runtime_thread_candidate_tgid(
            self.runtime_all_thread_candidates.as_slice(),
            target_pid,
        )
        .or_else(|| {
            self.runtime_thread_pids
                .contains(&target_pid)
                .then_some(self.lead_pid)
        });
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_validate_before now_ms={} target_pid={} policy={} stage_branch={} cycle={} runtime_count={} lead_pid={}",
                now_ms,
                target_pid,
                policy,
                stage,
                self.runtime_bootstrap_cycles,
                self.runtime_count,
                self.lead_pid
            );
        }
        let runtime_thread_member = self.runtime_thread_pids.contains(&target_pid)
            || runtime_thread_candidate_tgid(
                self.runtime_all_thread_candidates.as_slice(),
                target_pid,
            )
            .is_some();
        let runtime_member = self.is_runtime_pid(target_pid) || runtime_thread_member;
        let runtime_churn_candidate =
            self.should_keep_activation_pid_despite_runtime_churn(target_pid);
        let allow_runtime_churn = runtime_churn_candidate
            && matches!(
                stage,
                "wayland_pre_window_progress"
                    | "wayland_pre_window_progress_no_dbus"
                    | "wayland_configure_sent_no_ack"
                    | "wayland_configure_sent_no_ack_no_dbus"
                    | "wayland_ack_seen_no_commit"
                    | "wayland_ack_seen_no_commit_no_dbus"
            );
        let target_valid =
            bootstrap_target_passes_revalidation(target_pid, runtime_member, allow_runtime_churn);
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_validate_after now_ms={} target_pid={} target_valid={} runtime_member={} runtime_churn={} runtime_churn_allow={} policy={} stage_branch={} cycle={}",
                now_ms,
                target_pid,
                if target_valid { 1 } else { 0 },
                if runtime_member { 1 } else { 0 },
                if runtime_churn_candidate { 1 } else { 0 },
                if allow_runtime_churn { 1 } else { 0 },
                policy,
                stage,
                self.runtime_bootstrap_cycles
            );
        }
        if !target_valid {
            if target_pid != 0 {
                crate::runtime::progress::clear(target_pid);
            }
            wayland_log!(
                "[WAYLAND][BOOT] pid={} policy={} stage={} cycle={} outcome=skip_invalid_target lead_state={} runtime_count={} clients={} dbus={} dbus_peers={} hello_done={} dbus_calls={} min_interval_ms={} quantum={} runtime_member={} runtime_churn={} runtime_churn_allow={} tgid={:?}",
                target_pid,
                policy,
                stage,
                self.runtime_bootstrap_cycles,
                proc_state_label(self.lead_state),
                self.runtime_count,
                self.clients.len(),
                self.dbus_clients.len(),
                dbus_peer_count,
                dbus_hello_done_count,
                self.dbus_method_calls,
                min_interval_ms,
                bootstrap_quantum,
                runtime_member,
                runtime_churn_candidate,
                allow_runtime_churn,
                target_tgid
            );
            return None;
        }
        let pre_observable = self.bootstrap_observable_snapshot();
        let post_attach_observable = self.bootstrap_has_post_attach_target(target_pid);
        if post_attach_observable
            && self.bootstrap_no_progress_diagnostic_active(target_pid, stage, pre_observable)
        {
            let need = bootstrap_progress_need_for_stage(stage, pre_observable);
            self.log_bootstrap_progress_handoff_no_progress_diagnostic_sampled(
                now_ms,
                target_pid,
                stage,
                policy,
                need,
                pre_observable,
            );
            if bootstrap_no_progress_suppression_enabled(stage, need) {
                self.log_bootstrap_progress_handoff_no_progress_suppressed(
                    now_ms,
                    target_pid,
                    stage,
                    policy,
                    need,
                    pre_observable,
                );
                return None;
            }
        }
        let plan = WaylandRuntimeBootstrapPlan {
            target_pid,
            policy,
            stage,
            cycle: self.runtime_bootstrap_cycles,
            runtime_count: self.runtime_count,
            client_count: self.clients.len(),
            dbus_client_count: self.dbus_clients.len(),
            dbus_peer_count,
            dbus_hello_done_count,
            dbus_method_calls: self.dbus_method_calls,
            min_interval_ms,
            bootstrap_quantum,
            lead_state: self.lead_state,
            post_attach_observable,
            pre_observable,
            log_always: false,
        };
        if prepare_trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=prepare_trace_plan_ready now_ms={} target_pid={} policy={} stage_branch={} cycle={} runtime_count={} lead_pid={} quantum={} min_interval_ms={}",
                now_ms,
                plan.target_pid,
                plan.policy,
                plan.stage,
                plan.cycle,
                plan.runtime_count,
                self.lead_pid,
                plan.bootstrap_quantum,
                plan.min_interval_ms
            );
        }
        self.log_bootstrap_plan_ready_sampled(target_window_progress, &plan);
        Some(plan)
    }

    fn finish_runtime_bootstrap_plan(
        &mut self,
        now_ms: u64,
        plan: WaylandRuntimeBootstrapPlan,
        outcome: crate::runtime::progress::ProgressResult,
    ) {
        self.record_bootstrap_progress_handoff_outcome(plan.target_pid, outcome, now_ms);
        self.log_xdg_bind_pending_bootstrap_trace_sampled(
            &plan,
            wayland_progress_handoff_outcome_label(outcome),
        );
        self.log_registry_bound_pre_surface_bootstrap_trace_sampled(
            &plan,
            wayland_progress_handoff_outcome_label(outcome),
        );
        self.log_post_xdg_bind_bootstrap_trace_sampled(
            &plan,
            wayland_progress_handoff_outcome_label(outcome),
        );
        if !plan.log_always
            && plan.cycle > 8
            && !plan
                .cycle
                .is_multiple_of(WAYLAND_RUNTIME_BOOTSTRAP_LOG_INTERVAL)
            && !matches!(outcome, crate::runtime::progress::ProgressResult::Error(_))
        {
            return;
        }
        if plan.stage == "runtime_unknown" {
            wayland_log!(
                "[WAYLAND][BOOT] pid={} policy={} stage={} cycle={} outcome={:?} runtime_count={} clients={} dbus={} dbus_peers={} hello_done={} dbus_calls={} min_interval_ms={} quantum={}",
                plan.target_pid,
                plan.policy,
                plan.stage,
                plan.cycle,
                outcome,
                plan.runtime_count,
                plan.client_count,
                plan.dbus_client_count,
                plan.dbus_peer_count,
                plan.dbus_hello_done_count,
                plan.dbus_method_calls,
                plan.min_interval_ms,
                plan.bootstrap_quantum
            );
            return;
        }
        wayland_log!(
            "[WAYLAND][BOOT] pid={} policy={} stage={} cycle={} outcome={:?} lead_state={} runtime_count={} clients={} dbus={} dbus_peers={} hello_done={} dbus_calls={} min_interval_ms={} quantum={}",
            plan.target_pid,
            plan.policy,
            plan.stage,
            plan.cycle,
            outcome,
            proc_state_label(plan.lead_state),
            plan.runtime_count,
            plan.client_count,
            plan.dbus_client_count,
            plan.dbus_peer_count,
            plan.dbus_hello_done_count,
            plan.dbus_method_calls,
            plan.min_interval_ms,
            plan.bootstrap_quantum
        );
    }

    fn record_bootstrap_progress_handoff_outcome(
        &mut self,
        pid: u32,
        outcome: crate::runtime::progress::ProgressResult,
        now_ms: u64,
    ) {
        self.bootstrap_progress_handoff_total =
            self.bootstrap_progress_handoff_total.saturating_add(1);
        self.bootstrap_last_pid = pid;
        self.bootstrap_last_ms = now_ms;
        match outcome {
            crate::runtime::progress::ProgressResult::Progressed => {
                self.bootstrap_progress_handoff_ran =
                    self.bootstrap_progress_handoff_ran.saturating_add(1);
                self.bootstrap_throttle_streak = 0;
                self.bootstrap_last_outcome = BOOTSTRAP_OUTCOME_RAN;
            }
            crate::runtime::progress::ProgressResult::Backpressured(
                crate::runtime::progress::ProgressBackpressure::KernelThrottle,
            ) => {
                self.bootstrap_progress_handoff_throttle =
                    self.bootstrap_progress_handoff_throttle.saturating_add(1);
                self.bootstrap_throttle_streak = self.bootstrap_throttle_streak.saturating_add(1);
                self.bootstrap_last_outcome = BOOTSTRAP_OUTCOME_THROTTLE;
            }
            crate::runtime::progress::ProgressResult::Backpressured(
                crate::runtime::progress::ProgressBackpressure::KernelBusy,
            ) => {
                self.bootstrap_progress_handoff_busy =
                    self.bootstrap_progress_handoff_busy.saturating_add(1);
                self.bootstrap_throttle_streak = self.bootstrap_throttle_streak.saturating_add(1);
                self.bootstrap_last_outcome = BOOTSTRAP_OUTCOME_BUSY;
            }
            crate::runtime::progress::ProgressResult::Error(_) => {
                self.bootstrap_progress_handoff_error =
                    self.bootstrap_progress_handoff_error.saturating_add(1);
                self.bootstrap_throttle_streak = 0;
                self.bootstrap_last_outcome = BOOTSTRAP_OUTCOME_ERROR;
            }
            _ => {}
        }
    }

    fn ensure_listener(&mut self, now_ms: u64) {
        let socket_path = configured_wayland_socket_path();
        let fd = match unix_socket::socket_stream_with_errno(true, true) {
            Ok(fd) => fd,
            Err((err, ret)) => {
                self.log_error_throttled(
                    now_ms,
                    format!("[WAYLAND] listener create failed err={:?} ret={}", err, ret).as_str(),
                );
                return;
            }
        };
        let mut recovered = self.cleanup_socket_path_if_present(now_ms, socket_path, false);
        let mut bind_result = unix_socket::bind(fd, socket_path);
        if bind_result.is_err() && self.cleanup_socket_path_if_present(now_ms, socket_path, true) {
            recovered = true;
            bind_result = unix_socket::bind(fd, socket_path);
        }
        if let Err(err) = bind_result {
            close_runtime_socket_fd(fd);
            self.log_error_throttled(
                now_ms,
                format!(
                    "[WAYLAND] listener bind failed path={} err={:?} recovered={}",
                    socket_path,
                    err,
                    if recovered { 1 } else { 0 }
                )
                .as_str(),
            );
            return;
        }
        if let Err(err) = unix_socket::listen(fd, 64) {
            close_runtime_socket_fd(fd);
            self.log_error_throttled(
                now_ms,
                format!("[WAYLAND] listener listen failed err={:?}", err).as_str(),
            );
            return;
        }
        self.listener_fd = fd;
        self.listener_ready = true;
        self.ready_epoch = self.ready_epoch.saturating_add(1);
        self.ready_set_ms = now_ms;
        self.ready_signal_count = self.ready_signal_count.saturating_add(1);
        self.dirty = true;
        wayland_log!(
            "[WAYLAND] listener ready path={} fd={} recovered={} ready_epoch={}",
            socket_path,
            fd,
            if recovered { 1 } else { 0 },
            self.ready_epoch
        );
    }

    fn ensure_dbus_listener(&mut self, now_ms: u64) {
        let socket_path = configured_dbus_socket_path();
        let fd = match unix_socket::socket_stream_with_errno(true, true) {
            Ok(fd) => fd,
            Err((err, ret)) => {
                self.log_error_throttled(
                    now_ms,
                    format!(
                        "[WAYLAND][DBUS] listener create failed err={:?} ret={}",
                        err, ret
                    )
                    .as_str(),
                );
                return;
            }
        };
        let mut recovered = self.cleanup_socket_path_if_present(now_ms, socket_path, false);
        let mut bind_result = unix_socket::bind(fd, socket_path);
        if bind_result.is_err() && self.cleanup_socket_path_if_present(now_ms, socket_path, true) {
            recovered = true;
            bind_result = unix_socket::bind(fd, socket_path);
        }
        if let Err(err) = bind_result {
            close_runtime_socket_fd(fd);
            self.log_error_throttled(
                now_ms,
                format!(
                    "[WAYLAND][DBUS] listener bind failed path={} err={:?} recovered={}",
                    socket_path,
                    err,
                    if recovered { 1 } else { 0 }
                )
                .as_str(),
            );
            return;
        }
        if let Err(err) = unix_socket::listen(fd, 16) {
            close_runtime_socket_fd(fd);
            self.log_error_throttled(
                now_ms,
                format!("[WAYLAND][DBUS] listener listen failed err={:?}", err).as_str(),
            );
            return;
        }
        self.dbus_listener_fd = fd;
        self.dbus_listener_ready = true;
        self.dirty = true;
        wayland_log!(
            "[WAYLAND][DBUS] listener ready path={} fd={} recovered={}",
            socket_path,
            fd,
            if recovered { 1 } else { 0 }
        );
    }

    fn cleanup_socket_path_if_present(&mut self, now_ms: u64, path: &str, retry: bool) -> bool {
        match crate::shell::fs::ramfs().remove(path) {
            Ok(()) => {
                wayland_log!(
                    "[WAYLAND] listener stale socket removed path={} retry={}",
                    path,
                    if retry { 1 } else { 0 }
                );
                true
            }
            Err(libos_common::Error::NotFound) => false,
            Err(err) => {
                self.log_error_throttled(
                    now_ms,
                    format!(
                        "[WAYLAND] listener stale socket remove failed path={} retry={} err={:?}",
                        path,
                        if retry { 1 } else { 0 },
                        err
                    )
                    .as_str(),
                );
                false
            }
        }
    }

    fn log_error_throttled(&mut self, now_ms: u64, line: &str) {
        if now_ms == 0
            || now_ms.saturating_sub(self.last_error_log_ms) >= WAYLAND_PARSE_LOG_INTERVAL_MS
        {
            self.last_error_log_ms = now_ms;
            crate::serial_println!("{}", line);
        }
    }

    fn refresh_runtime_hints(&mut self, now_ms: u64) {
        if now_ms != 0 && now_ms.saturating_sub(self.last_proc_refresh_ms) < WAYLAND_PROC_REFRESH_MS
        {
            return;
        }
        self.last_proc_refresh_ms = now_ms;
        let prev_runtime_count = self.runtime_count;
        let prev_lead_pid = self.lead_pid;
        let prev_aux_pid = self.aux_pid;
        let prev_aux2_pid = self.aux2_pid;
        let prev_lead_state = self.lead_state;
        let prev_runtime_pids = self.runtime_pids.clone();
        let prev_runtime_all_thread_candidates = self.runtime_all_thread_candidates.clone();
        let prev_runtime_thread_pids = self.runtime_thread_pids.clone();
        let prev_runtime_runnable_thread_pids = self.runtime_runnable_thread_pids.clone();
        let prev_stats_fetch_fail_count = self.runtime_stats_fetch_fail_count;
        let prev_excluded_reserved_count = self.runtime_excluded_reserved_count;
        let prev_excluded_non_tgid_count = self.runtime_excluded_non_tgid_count;

        let procfs_runtime_candidates_allowed =
            self.expected_app_id_seq != 0 || !self.clients.is_empty();
        let (mut candidates, mut thread_candidates, stats) = collect_runtime_candidates();
        if !procfs_runtime_candidates_allowed {
            candidates.clear();
            thread_candidates.clear();
        }
        self.runtime_count = candidates.len() as u32;
        self.runtime_stats_fetch_fail_count = stats.stats_fetch_fail_count;
        self.runtime_excluded_reserved_count = stats.excluded_reserved_count;
        self.runtime_excluded_non_tgid_count = stats.excluded_non_tgid_count;
        self.runtime_pids.clear();
        self.runtime_pids
            .extend(candidates.iter().map(|c| c.pid).filter(|pid| *pid != 0));
        self.runtime_runnable_pids.clear();
        self.runtime_runnable_pids.extend(
            candidates
                .iter()
                .filter(|c| matches!(c.state, ProcStateV1::Running | ProcStateV1::Runnable))
                .map(|c| c.pid)
                .filter(|pid| *pid != 0),
        );
        self.runtime_all_thread_candidates.clear();
        self.runtime_all_thread_candidates.extend(
            thread_candidates
                .iter()
                .copied()
                .filter(|candidate| candidate.pid != 0 && candidate.tgid != 0),
        );
        self.runtime_thread_pids.clear();
        self.runtime_runnable_thread_pids.clear();
        self.lead_pid = 0;
        self.aux_pid = 0;
        self.aux2_pid = 0;
        self.lead_state = ProcStateV1::Unknown;
        if let Some(lead) = candidates.first() {
            self.lead_pid = lead.pid;
            self.lead_state = lead.state;
        }
        if let Some(aux) = candidates.get(1) {
            self.aux_pid = aux.pid;
        }
        if let Some(aux2) = candidates.get(2) {
            self.aux2_pid = aux2.pid;
        }
        if self.lead_pid != 0 {
            self.runtime_thread_pids.extend(
                thread_candidates
                    .iter()
                    .filter(|candidate| candidate.tgid == self.lead_pid)
                    .map(|candidate| candidate.pid)
                    .filter(|pid| *pid != 0),
            );
            self.runtime_runnable_thread_pids.extend(
                thread_candidates
                    .iter()
                    .filter(|candidate| {
                        candidate.tgid == self.lead_pid
                            && matches!(
                                candidate.state,
                                ProcStateV1::Running | ProcStateV1::Runnable
                            )
                    })
                    .map(|candidate| candidate.pid)
                    .filter(|pid| *pid != 0),
            );
        }
        self.maybe_seed_expected_app_id_from_runtime_candidates(candidates.as_slice());
        if self.runtime_count != prev_runtime_count {
            wayland_log!(
                "[WAYLAND][RUNTIME] count_changed prev={} next={} kept={} stats_fail={} excluded_reserved={} excluded_non_tgid={} lead_pid={} lead_state={}",
                prev_runtime_count,
                self.runtime_count,
                candidates.len(),
                self.runtime_stats_fetch_fail_count,
                self.runtime_excluded_reserved_count,
                self.runtime_excluded_non_tgid_count,
                self.lead_pid,
                proc_state_label(self.lead_state)
            );
        }
        if self.runtime_count != prev_runtime_count
            || self.lead_pid != prev_lead_pid
            || self.aux_pid != prev_aux_pid
            || self.aux2_pid != prev_aux2_pid
            || self.lead_state != prev_lead_state
            || self.runtime_pids != prev_runtime_pids
            || self.runtime_all_thread_candidates != prev_runtime_all_thread_candidates
            || self.runtime_thread_pids != prev_runtime_thread_pids
            || self.runtime_runnable_thread_pids != prev_runtime_runnable_thread_pids
            || self.runtime_stats_fetch_fail_count != prev_stats_fetch_fail_count
            || self.runtime_excluded_reserved_count != prev_excluded_reserved_count
            || self.runtime_excluded_non_tgid_count != prev_excluded_non_tgid_count
        {
            self.dirty = true;
        }

        let mut seed_pid_hints: Vec<(u32, &'static str)> = Vec::new();
        for client in self.clients.iter_mut() {
            let pin_peer_pid = client_pre_window_progress_pid_pinned(client);
            let pinned_peer_pid = if pin_peer_pid {
                normalize_peer_pid_to_runtime_tgid(client.peer_pid)
            } else {
                0
            };
            let prev_pid_hint = client.pid_hint;
            let prev_state_hint = client.state_hint;
            if pinned_peer_pid != 0 {
                client.pid_hint = pinned_peer_pid;
                client.state_hint = candidates
                    .iter()
                    .find(|c| c.pid == pinned_peer_pid)
                    .map(|entry| entry.state)
                    .unwrap_or(ProcStateV1::Unknown);
            } else if client.pid_hint != 0 {
                if let Some(entry) = candidates.iter().find(|c| c.pid == client.pid_hint) {
                    client.state_hint = entry.state;
                } else {
                    client.pid_hint = 0;
                    client.state_hint = ProcStateV1::Unknown;
                }
            } else {
                continue;
            }
            if client.pid_hint != prev_pid_hint || client.state_hint != prev_state_hint {
                self.dirty = true;
            }
            if client.pid_hint != 0 && client.pid_hint != prev_pid_hint {
                seed_pid_hints.push((client.pid_hint, "wayland_pid_hint_update"));
            }
        }

        let mut used = Vec::new();
        for client in self.clients.iter() {
            if client.pid_hint != 0 {
                used.push(client.pid_hint);
            }
        }
        for client in self.clients.iter_mut() {
            if client_pre_window_progress_pid_pinned(client) {
                let pinned_peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
                if pinned_peer_pid != 0 {
                    let prev_pid_hint = client.pid_hint;
                    let prev_state_hint = client.state_hint;
                    client.pid_hint = pinned_peer_pid;
                    client.state_hint = candidates
                        .iter()
                        .find(|c| c.pid == pinned_peer_pid)
                        .map(|entry| entry.state)
                        .unwrap_or(ProcStateV1::Unknown);
                    if client.pid_hint != prev_pid_hint || client.state_hint != prev_state_hint {
                        self.dirty = true;
                    }
                    if client.pid_hint != 0
                        && client.pid_hint != prev_pid_hint
                        && !used.contains(&client.pid_hint)
                    {
                        seed_pid_hints.push((client.pid_hint, "wayland_pid_hint_pin"));
                    }
                    if client.pid_hint != 0 && !used.contains(&client.pid_hint) {
                        used.push(client.pid_hint);
                    }
                }
                continue;
            }
            if client.pid_hint != 0 {
                continue;
            }
            if let Some(next) = preferred_runtime_candidate_for_client(client, &candidates, &used) {
                client.pid_hint = next.pid;
                client.state_hint = next.state;
                if client.pid_hint != 0 {
                    seed_pid_hints.push((client.pid_hint, "wayland_pid_hint_assign"));
                }
                used.push(next.pid);
                self.dirty = true;
            }
        }
        for (pid, source) in seed_pid_hints.into_iter() {
            self.maybe_seed_expected_app_id_from_pid_environ(pid, source);
        }
    }

    /// The descriptors whose input wakes the shell loop: the listeners and
    /// the clients' sockets (`wayland_runtime_arm_wake`).
    fn wake_fds(&self) -> Vec<i32> {
        let mut fds = Vec::new();
        if self.listener_ready {
            fds.push(self.listener_fd);
        }
        if self.dbus_listener_ready {
            fds.push(self.dbus_listener_fd);
        }
        fds.extend(self.clients.iter().map(|c| c.fd).filter(|fd| *fd >= 0));
        fds.extend(self.dbus_clients.iter().map(|c| c.fd).filter(|fd| *fd >= 0));
        fds
    }

    fn accept_new_clients(&mut self, now_ms: u64) {
        wayland_channel_clients::retry_retiring();
        for (channel, peer) in wayland_channel_clients::adopt_launched() {
            let tag = self.next_client_tag;
            self.next_client_tag = self.next_client_tag.wrapping_add(1).max(1);
            let mut client = WaylandClient::new(
                tag,
                wayland_channel_clients::CHANNEL_CLIENT_FD,
                now_ms,
                peer.get(),
                0,
                0,
            );
            client.channel = Some(alloc::sync::Arc::new(spin::Mutex::new(channel)));
            client.record_phase_attach_ms(now_ms);
            self.clients.push(client);
            self.dirty = true;
            wayland_log!("[WAYLAND][CHANNEL] client connected tag={} transport=shared_rings", tag);
        }
        loop {
            match unix_socket::accept(self.listener_fd, true, true) {
                Ok(fd) => {
                    self.attach_attempt_count = self.attach_attempt_count.saturating_add(1);
                    self.attach_success_count = self.attach_success_count.saturating_add(1);
                    self.attach_last_err = 0;
                    self.attach_last_accept_ms = now_ms;
                    self.runtime_register_attempt_count =
                        self.runtime_register_attempt_count.saturating_add(1);
                    self.runtime_register_last_err = 0;
                    let tag = self.next_client_tag;
                    self.next_client_tag = self.next_client_tag.wrapping_add(1).max(1);
                    let (raw_peer_pid, peer_uid, peer_gid) =
                        unix_socket::getsockopt_peercred(fd).unwrap_or((0, 0, 0));
                    let peer_pid = normalize_peer_pid_to_runtime_tgid(raw_peer_pid);
                    self.maybe_seed_expected_app_id_from_pid_environ(peer_pid, "wayland_accept");
                    let mut client =
                        WaylandClient::new(tag, fd, now_ms, peer_pid, peer_uid, peer_gid);
                    client.record_phase_attach_ms(now_ms);
                    self.clients.push(client);
                    wayland_ladder_log_client_connected(
                        tag,
                        fd,
                        peer_pid,
                        raw_peer_pid,
                        peer_uid,
                        peer_gid,
                    );
                    if let Some(client) = self.clients.last() {
                        wayland_ladder_log_display_alive(client);
                    }
                    self.refresh_runtime_hints(now_ms);
                    self.dirty = true;
                    wayland_log!(
                        "[WAYLAND] client connected tag={} fd={} peer_pid={} raw_peer_pid={} peer_uid={} peer_gid={}",
                        tag,
                        fd,
                        peer_pid,
                        raw_peer_pid,
                        peer_uid,
                        peer_gid
                    );
                }
                Err(Error::WouldBlock) => break,
                Err(err) => {
                    let err_code = wayland_error_to_errno(err);
                    self.attach_attempt_count = self.attach_attempt_count.saturating_add(1);
                    self.attach_fail_count = self.attach_fail_count.saturating_add(1);
                    self.attach_last_err = err_code;
                    self.runtime_register_last_err = err_code;
                    self.log_error_throttled(
                        now_ms,
                        format!(
                            "[WAYLAND] accept failed err={:?} last_refusal={}",
                            err,
                            unix_socket::last_refusal()
                        )
                        .as_str(),
                    );
                    break;
                }
            }
        }
    }

    fn accept_new_dbus_clients(&mut self, now_ms: u64) {
        if !self.dbus_listener_ready {
            return;
        }
        const DBUS_ACCEPT_BUDGET_PER_TICK: usize = 8;
        let mut accepted = 0usize;
        loop {
            if accepted >= DBUS_ACCEPT_BUDGET_PER_TICK {
                break;
            }
            match unix_socket::accept(self.dbus_listener_fd, true, true) {
                Ok(fd) => {
                    accepted = accepted.saturating_add(1);
                    let unique_id = self.next_dbus_unique_id;
                    self.next_dbus_unique_id = self.next_dbus_unique_id.wrapping_add(1).max(1);
                    let (raw_peer_pid, peer_uid, peer_gid) =
                        unix_socket::getsockopt_peercred(fd).unwrap_or((0, 0, 0));
                    self.register_accepted_dbus_client(
                        fd,
                        unique_id,
                        now_ms,
                        raw_peer_pid,
                        peer_uid,
                        peer_gid,
                    );
                }
                Err(Error::WouldBlock) => break,
                Err(err) => {
                    self.log_error_throttled(
                        now_ms,
                        format!(
                            "[WAYLAND][DBUS] accept failed err={:?} last_refusal={}",
                            err,
                            unix_socket::last_refusal()
                        )
                        .as_str(),
                    );
                    break;
                }
            }
        }
    }

    fn register_accepted_dbus_client(
        &mut self,
        fd: i32,
        unique_id: u32,
        now_ms: u64,
        raw_peer_pid: u32,
        peer_uid: u32,
        peer_gid: u32,
    ) {
        let peer_pid = normalize_peer_pid_to_runtime_tgid(raw_peer_pid);
        self.maybe_seed_expected_app_id_from_pid_environ(peer_pid, "dbus_accept");
        self.dbus_clients.push(DbusClient::new(
            fd, unique_id, now_ms, peer_pid, peer_uid, peer_gid,
        ));
        self.dirty = true;
        wayland_log!(
            "[WAYLAND][DBUS] client connected fd={} unique=:1.{} peer_pid={} raw_peer_pid={} peer_uid={} peer_gid={}",
            fd,
            unique_id,
            peer_pid,
            raw_peer_pid,
            peer_uid,
            peer_gid
        );
    }

    // Same parser/dispatch/flush body as the regular control turn. This does not
    // repeat listener admission, auth progression, activation or watchdog turns.
    fn tick_post_return_dbus_io(&mut self, now_ms: u64) {
        if self.session_services_mode == SessionServicesMode::External || !self.dbus_listener_ready
        {
            return;
        }
        let turns = min(self.dbus_clients.len(), dbus_budget::POST_RETURN_CLIENTS);
        let mut idx = self.dbus_io_cursor;
        for _ in 0..turns {
            if self.dbus_clients.is_empty() {
                break;
            }
            idx %= self.dbus_clients.len();
            if self.dbus_clients[idx].auth_state != DbusAuthState::Ready {
                idx += 1;
                continue;
            }
            let before_rx = self.dbus_clients[idx].recv_buf.len();
            let before_tx = self.dbus_clients[idx].sendq.len();
            let mut messages = Vec::new();
            let mut budget = dbus_budget::Budget::new();
            let alive =
                drive_dbus_client_io(&mut self.dbus_clients[idx], &mut messages, &mut budget);
            let progressed = !messages.is_empty();
            if !alive || !self.dispatch_dbus_io_messages(idx, messages, &mut budget) {
                let dead = self.dbus_clients.remove(idx);
                self.cleanup_dbus_client(dead);
                continue;
            }
            let client = &mut self.dbus_clients[idx];
            if progressed || before_rx != client.recv_buf.len() || before_tx != client.sendq.len() {
                client.idle_loops = 0;
                client.last_progress_ms = client.last_progress_ms.max(now_ms);
            }
            idx += 1;
        }
        self.dbus_io_cursor = if self.dbus_clients.is_empty() {
            0
        } else {
            idx % self.dbus_clients.len()
        };
    }

    fn dispatch_dbus_io_messages(
        &mut self,
        idx: usize,
        messages: Vec<DbusIncomingMessage>,
        budget: &mut dbus_budget::Budget,
    ) -> bool {
        if !dispatch_dbus_messages_with(messages, |message, is_hello| {
            self.handle_dbus_incoming_message(idx, message);
            !is_hello || flush_dbus_send_queue_with_budget(&mut self.dbus_clients[idx], budget)
        }) {
            return false;
        }
        flush_dbus_send_queue_with_budget(&mut self.dbus_clients[idx], budget)
    }

    fn drive_dbus_clients(&mut self, now_ms: u64) {
        let mut idx = 0usize;
        while idx < self.dbus_clients.len() {
            let mut no_hello_diag_pid = 0u32;
            let mut no_hello_diag_wait_ms = 0u64;
            let mut no_hello_timeout_candidate = None;
            let (
                before_auth,
                before_recv_len,
                before_send_len,
                before_hello_done,
                before_auth_ready_ms,
            ) = {
                let client = &self.dbus_clients[idx];
                (
                    client.auth_state,
                    client.recv_buf.len(),
                    client.sendq.len(),
                    client.hello_done,
                    client.auth_ready_ms,
                )
            };
            let mut messages = Vec::new();
            let mut budget = dbus_budget::Budget::new();
            let action_trace_xdg_progress = self.dbus_clients[idx].action_trace_pending()
                && self.dbus_clients[idx].action_trace_pid != 0
                && self.clients.iter().any(|wayland_client| {
                    client_matches_activation_pid(
                        wayland_client,
                        self.dbus_clients[idx].action_trace_pid,
                    ) && (client_window_progress(wayland_client)
                        || !wayland_client.xdg_surfaces.is_empty()
                        || !wayland_client.toplevels.is_empty())
                });
            let io_alive = {
                let client = &mut self.dbus_clients[idx];
                if action_trace_xdg_progress {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=xdg_progress serial={} pid={} fd={} since_ms={} flushed={} recv_seen={} msg_seen={} q={}",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        client.action_trace_since_ms,
                        if client.action_trace_flushed { 1 } else { 0 },
                        if client.action_trace_recv_seen { 1 } else { 0 },
                        if client.action_trace_msg_seen { 1 } else { 0 },
                        client.sendq.len()
                    );
                    client.clear_action_trace();
                } else if client.action_trace_pending()
                    && client.action_trace_until_ms != 0
                    && now_ms >= client.action_trace_until_ms
                {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=pending_unterminated pending_kind=watchdog eof_open=0 serial={} pid={} fd={} since_ms={} until_ms={} now_ms={} flushed={} recv_seen={} msg_seen={} q={}",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        client.action_trace_since_ms,
                        client.action_trace_until_ms,
                        now_ms,
                        if client.action_trace_flushed { 1 } else { 0 },
                        if client.action_trace_recv_seen { 1 } else { 0 },
                        if client.action_trace_msg_seen { 1 } else { 0 },
                        client.sendq.len()
                    );
                    client.clear_action_trace();
                }
                drive_dbus_client_io(client, &mut messages, &mut budget)
            };
            if !io_alive {
                let dead = self.dbus_clients.remove(idx);
                self.cleanup_dbus_client(dead);
                continue;
            }
            let had_messages = !messages.is_empty();
            if !self.dispatch_dbus_io_messages(idx, messages, &mut budget) {
                let dead = self.dbus_clients.remove(idx);
                self.cleanup_dbus_client(dead);
                continue;
            }
            let dbus_method_calls = self.dbus_method_calls;
            let mut hello_timeout = false;
            {
                let client = &mut self.dbus_clients[idx];
                if before_auth != DbusAuthState::Ready && client.auth_state == DbusAuthState::Ready
                {
                    client.auth_ready_ms = now_ms;
                } else if before_auth == DbusAuthState::Ready
                    && client.auth_state == DbusAuthState::Ready
                    && client.auth_ready_ms == 0
                {
                    client.auth_ready_ms = before_auth_ready_ms.max(now_ms);
                }
                let progressed = had_messages
                    || client.auth_state != before_auth
                    || client.recv_buf.len() != before_recv_len
                    || client.sendq.len() != before_send_len
                    || client.hello_done != before_hello_done;
                if progressed {
                    client.idle_loops = 0;
                    client.last_progress_ms = now_ms;
                } else if client.auth_state == DbusAuthState::Ready {
                    client.idle_loops = client.idle_loops.saturating_add(1);
                    if client.idle_loops == 1 || client.idle_loops.is_multiple_of(512) {
                        let idle_ms = now_ms.saturating_sub(client.last_progress_ms);
                        wayland_log!(
                            "[WAYLAND][DBUS][STALL] fd={} unique={} idle_loops={} idle_ms={} recv_pending={} send_pending={} hello_done={} auth={} method_calls={}",
                            client.fd,
                            client.unique_name().as_str(),
                            client.idle_loops,
                            idle_ms,
                            client.recv_buf.len(),
                            client.sendq.len(),
                            if client.hello_done { 1 } else { 0 },
                            dbus_auth_state_label(client.auth_state),
                            dbus_method_calls
                        );
                    }
                }
                if client.auth_state == DbusAuthState::Ready && !client.hello_done {
                    let hello_wait_ms = if client.auth_ready_ms == 0 {
                        now_ms.saturating_sub(client.last_progress_ms)
                    } else {
                        now_ms.saturating_sub(client.auth_ready_ms)
                    };
                    while (client.no_hello_diag_stage as usize)
                        < DBUS_NO_HELLO_DIAG_THRESHOLDS_MS.len()
                        && hello_wait_ms
                            >= DBUS_NO_HELLO_DIAG_THRESHOLDS_MS[client.no_hello_diag_stage as usize]
                    {
                        client.no_hello_diag_stage = client.no_hello_diag_stage.saturating_add(1);
                        no_hello_diag_pid = client.peer_pid;
                        no_hello_diag_wait_ms = hello_wait_ms;
                    }
                    if hello_wait_ms >= DBUS_AUTH_READY_HELLO_TIMEOUT_MS {
                        no_hello_timeout_candidate = Some((
                            client.fd,
                            client.unique_id,
                            client.peer_pid,
                            hello_wait_ms,
                            client.recv_buf.len(),
                            client.sendq.len(),
                            client.idle_loops,
                            client.auth_state,
                        ));
                    }
                } else if client.no_hello_diag_stage != 0 {
                    client.no_hello_diag_stage = 0;
                }
            }
            if no_hello_diag_pid != 0 {
                wayland_log!(
                    "[WAYLAND][DBUS] no-hello-diag pid={} wait_ms={} auth=ready hello_done=0",
                    no_hello_diag_pid,
                    no_hello_diag_wait_ms
                );
                self.log_dbus_stuck_process_diag(no_hello_diag_pid, "no_hello", "hello", now_ms);
                if let Some(st) = self.dbus_activation_state.get_mut(&no_hello_diag_pid) {
                    st.last_stuck_diag_ms = now_ms;
                }
            }
            if let Some((
                fd,
                unique_id,
                pid,
                hello_wait_ms,
                recv_pending,
                send_pending,
                idle_loops,
                auth_state,
            )) = no_hello_timeout_candidate
            {
                if let Some(reason) = self.no_hello_timeout_deferral_reason(pid, now_ms) {
                    if idle_loops <= 4 || idle_loops.is_power_of_two() {
                        wayland_log!(
                            "[WAYLAND][DBUS] no-hello-timeout-deferred fd={} unique=:1.{} pid={} wait_ms={} recv_pending={} send_pending={} idle_loops={} auth={} reason={} expected={} wayland_clients={}",
                            fd,
                            unique_id,
                            pid,
                            hello_wait_ms,
                            recv_pending,
                            send_pending,
                            idle_loops,
                            dbus_auth_state_label(auth_state),
                            reason,
                            self.expected_app_id_label(),
                            self.clients.len()
                        );
                    }
                } else {
                    hello_timeout = true;
                    wayland_log!(
                        "[WAYLAND][DBUS] no-hello-timeout fd={} unique=:1.{} pid={} wait_ms={} recv_pending={} send_pending={} idle_loops={} auth={}",
                        fd,
                        unique_id,
                        pid,
                        hello_wait_ms,
                        recv_pending,
                        send_pending,
                        idle_loops,
                        dbus_auth_state_label(auth_state)
                    );
                }
            }
            if hello_timeout {
                let dead = self.dbus_clients.remove(idx);
                self.cleanup_dbus_client(dead);
                continue;
            }
            idx = idx.saturating_add(1);
        }
    }

    fn watchdog_dbus_liveness(&mut self, now_ms: u64) {
        if now_ms == 0 {
            return;
        }
        if self.dbus_clients.is_empty() {
            return;
        }
        // Throttle to ~1Hz to keep logs readable.
        if now_ms.saturating_sub(self.last_dbus_watchdog_ms) < 1000 {
            return;
        }
        self.last_dbus_watchdog_ms = now_ms;

        let expected = self.expected_app_id_label();
        let mut ready = 0usize;
        let mut hello = 0usize;
        let mut runtime = 0usize;
        for c in self.dbus_clients.iter() {
            if c.auth_state == DbusAuthState::Ready {
                ready = ready.saturating_add(1);
            }
            if c.hello_done {
                hello = hello.saturating_add(1);
            }
            if c.peer_pid != 0 && self.is_runtime_pid(c.peer_pid) {
                runtime = runtime.saturating_add(1);
            }
        }
        wayland_log!(
            "[WAYLAND][DBUS][HB] now_ms={} expected={} dbus_clients={} ready={} hello={} runtime_peers={} method_calls={} wayland_clients={} lead_pid={} aux_pid={} aux2_pid={}",
            now_ms,
            expected,
            self.dbus_clients.len(),
            ready,
            hello,
            runtime,
            self.dbus_method_calls,
            self.clients.len(),
            self.lead_pid,
            self.aux_pid,
            self.aux2_pid
        );

        // Per-connection brief snapshot (first few only).
        for c in self.dbus_clients.iter().take(3) {
            let idle_ms = now_ms.saturating_sub(c.last_progress_ms);
            let auth = match c.auth_state {
                DbusAuthState::AwaitAuth => "await_auth",
                DbusAuthState::AwaitData => "await_data",
                DbusAuthState::AwaitBegin => "await_begin",
                DbusAuthState::Ready => "ready",
            };
            wayland_log!(
                "[WAYLAND][DBUS][HB] conn unique={} pid={} uid={} gid={} auth={} hello_done={} idle_loops={} idle_ms={} recv_pending={} send_pending={} fds_pending={} unix_fd_negotiated={}",
                c.unique_name().as_str(),
                c.peer_pid,
                c.peer_uid,
                c.peer_gid,
                auth,
                if c.hello_done { 1 } else { 0 },
                c.idle_loops,
                idle_ms,
                c.recv_buf.len(),
                c.sendq.len(),
                c.pending_fds.len(),
                if c.unix_fd_negotiated { 1 } else { 0 }
            );
        }
    }

    fn cleanup_dbus_client(&mut self, mut client: DbusClient) {
        #[cfg(feature = "mac-graphics-interaction12")]
        if let Some(probe) = client.hello_probe.as_ref() {
            crate::orchestrator::retirement::PROBE.hello_client_error(
                probe.token(),
                libos_common::control_retirement_probe::HelloError::Disconnected,
            );
        }
        let expected = String::from(self.expected_app_id_label());
        let expected_was_client_owned = client.peer_pid != 0
            && !expected.is_empty()
            && self
                .dbus_owned_names
                .get(expected.as_str())
                .map(|owner| owner.owner_unique_id == client.unique_id)
                .unwrap_or(false);
        let matching_no_window_wayland =
            matched_no_window_wayland_client(self.clients.as_slice(), client.peer_pid);
        let had_activation_state = self.dbus_activation_state.contains_key(&client.peer_pid);
        self.dbus_match_rules.remove(&client.unique_id);
        self.release_owned_names_for(client.unique_id);
        if client.peer_pid != 0 {
            let shared_pid_alive =
                self.has_live_dbus_client_with_peer_pid(client.unique_id, client.peer_pid);
            if !shared_pid_alive {
                self.dbus_auto_activated_pids.remove(&client.peer_pid);
                let pid = client.peer_pid;
                self.dbus_server_calls
                    .retain(|_, call| call.target_pid != pid);
                if expected_was_client_owned && (matching_no_window_wayland || had_activation_state)
                {
                    let now_ms = crate::orchestrator::monotonic_ms().max(1);
                    let (log_marker, next_no_dbus_retry_ms) = {
                        let st = self.dbus_activation_state.entry(pid).or_default();
                        if st.first_seen_ms == 0 {
                            st.first_seen_ms = now_ms;
                        }
                        let log_marker = st.note_no_dbus_orphan(now_ms);
                        (log_marker, st.next_no_dbus_retry_ms)
                    };
                    self.dbus_auto_activated_names.remove(expected.as_str());
                    if log_marker {
                        wayland_log!(
                            "[WAYLAND][DBUS] activation-orphan-preserved reason=no_dbus_peer pid={} expected={} now_ms={} next_ms={}",
                            pid,
                            expected.as_str(),
                            now_ms,
                            next_no_dbus_retry_ms
                        );
                    }
                } else {
                    self.dbus_activation_state.remove(&pid);
                }
            }
        }
        self.dirty = true;
        for fd_value in client.pending_fds.drain(..) {
            close_runtime_socket_fd(fd_value);
        }
        close_runtime_socket_fd(client.fd);
        wayland_log!(
            "[WAYLAND][DBUS] client disconnected fd={} unique=:1.{}",
            client.fd,
            client.unique_id
        );
    }

    fn find_dbus_client_index_by_unique_id(&self, unique_id: u32) -> Option<usize> {
        self.dbus_clients
            .iter()
            .position(|client| client.unique_id == unique_id)
    }

    fn resolve_dbus_destination_unique_id(&self, destination: &str) -> Option<u32> {
        if destination.is_empty() {
            return None;
        }
        if let Some(unique_id) = dbus_synthetic_unique_id_for_name(destination) {
            return Some(unique_id);
        }
        if let Some(service) = local_dbus_service_spec_for_name(destination) {
            return Some(service.unique_id);
        }
        if let Some(unique_id) = dbus_unique_id_from_name(destination) {
            if local_dbus_service_spec_for_unique_id(unique_id).is_some() {
                return Some(unique_id);
            }
            if self
                .find_dbus_client_index_by_unique_id(unique_id)
                .is_some()
            {
                return Some(unique_id);
            }
        }
        let owner = self.dbus_owned_names.get(destination)?;
        if self
            .find_dbus_client_index_by_unique_id(owner.owner_unique_id)
            .is_some()
        {
            Some(owner.owner_unique_id)
        } else {
            None
        }
    }

    fn lookup_name_owner(&self, asked: &str) -> Option<String> {
        if asked.is_empty() {
            return None;
        }
        if asked == DBUS_BUS_NAME || asked == DBUS_BUS_UNIQUE_NAME {
            return Some(String::from(DBUS_BUS_UNIQUE_NAME));
        }
        if let Some(unique_name) = dbus_synthetic_unique_name_for_name(asked) {
            return Some(String::from(unique_name));
        }
        if let Some(service) = local_dbus_service_spec_for_name(asked) {
            return Some(String::from(service.unique_name));
        }
        if let Some(unique_id) = dbus_unique_id_from_name(asked) {
            if let Some(service) = local_dbus_service_spec_for_unique_id(unique_id) {
                return Some(String::from(service.unique_name));
            }
            if self
                .find_dbus_client_index_by_unique_id(unique_id)
                .is_some()
            {
                return Some(String::from(asked));
            }
        }
        let owner = self.dbus_owned_names.get(asked)?;
        self.find_dbus_client_index_by_unique_id(owner.owner_unique_id)?;
        Some(alloc::format!(":1.{}", owner.owner_unique_id))
    }

    fn lookup_name_owner_unique_id(&self, asked: &str) -> Option<u32> {
        if asked.is_empty() {
            return None;
        }
        if asked == DBUS_BUS_NAME || asked == DBUS_BUS_UNIQUE_NAME {
            return Some(0);
        }
        if let Some(unique_id) = dbus_synthetic_unique_id_for_name(asked) {
            return Some(unique_id);
        }
        if let Some(service) = local_dbus_service_spec_for_name(asked) {
            return Some(service.unique_id);
        }
        if let Some(unique_id) = dbus_unique_id_from_name(asked) {
            if local_dbus_service_spec_for_unique_id(unique_id).is_some() {
                return Some(unique_id);
            }
            if self
                .find_dbus_client_index_by_unique_id(unique_id)
                .is_some()
            {
                return Some(unique_id);
            }
            return None;
        }
        let owner = self.dbus_owned_names.get(asked)?;
        if self
            .find_dbus_client_index_by_unique_id(owner.owner_unique_id)
            .is_some()
        {
            Some(owner.owner_unique_id)
        } else {
            None
        }
    }

    fn resolve_dbus_sender_override<'a>(
        &self,
        sender_override: Option<&'a str>,
        sender_mode_label: &'static str,
    ) -> (Option<&'a str>, &'static str) {
        let Some(sender) = sender_override else {
            return (None, sender_mode_label);
        };
        if dbus_synthetic_unique_name_is_b7_readiness_proof(sender) {
            return (None, "synthetic_proof_rejected");
        }
        if self.lookup_name_owner(sender).is_some() {
            (Some(sender), sender_mode_label)
        } else if sender == DBUS_APP_ACTIVATE_SENDER_LAUNCHER.unwrap_or("") {
            // Keep launcher-like activation semantics even when no separate launcher
            // connection exists: a pseudo unique sender avoids the bus identity
            // that GTK/GApplication can ignore for pre-window actions.
            (Some(DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME), "launcher_pseudo")
        } else {
            (None, "bus_fallback")
        }
    }

    fn name_has_owner(&self, asked: &str) -> bool {
        self.lookup_name_owner(asked).is_some()
    }

    fn list_bus_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        names.insert(String::from(DBUS_BUS_NAME));
        names.insert(String::from(DBUS_BUS_UNIQUE_NAME));
        for spec in DBUS_SYNTHETIC_UNIQUE_REGISTRY.iter().copied() {
            if dbus_synthetic_unique_spec_enabled(spec) {
                names.insert(String::from(spec.unique_name));
            }
        }
        if DBUS_ALLOW_SYNTHETIC_DESKTOP_SERVICES {
            for service_name in [
                DBUS_PORTAL_DESKTOP_NAME,
                DBUS_GNOME_SESSION_MANAGER_NAME,
                DBUS_XFCE_SESSION_MANAGER_NAME,
                DBUS_GNOME_SCREENSAVER_NAME,
            ] {
                names.insert(String::from(service_name));
            }
        }
        for client in self.dbus_clients.iter() {
            names.insert(client.unique_name());
        }
        for (name, owner) in self.dbus_owned_names.iter() {
            if self
                .find_dbus_client_index_by_unique_id(owner.owner_unique_id)
                .is_some()
            {
                names.insert(String::from(name.as_str()));
            }
        }
        names.into_iter().collect()
    }

    fn list_activatable_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        if DBUS_ALLOW_SYNTHETIC_DESKTOP_SERVICES {
            for service_name in [
                DBUS_PORTAL_DESKTOP_NAME,
                DBUS_GNOME_SESSION_MANAGER_NAME,
                DBUS_XFCE_SESSION_MANAGER_NAME,
                DBUS_GNOME_SCREENSAVER_NAME,
            ] {
                names.insert(String::from(service_name));
            }
        }
        let expected = self.expected_app_id_label();
        if !expected.is_empty() {
            names.insert(String::from(expected));
        }
        for name in self.dbus_auto_activated_names.iter() {
            if !name.is_empty() {
                names.insert(String::from(name.as_str()));
            }
        }
        names.into_iter().collect()
    }

    fn list_bus_features(&self) -> Vec<String> {
        // Match dbus-daemon feature advertising used by GLib/GDBus.
        // Since we support (and agree to) NEGOTIATE_UNIX_FD, advertise UnixFileDescriptors.
        Vec::from([String::from("UnixFileDescriptors")])
    }

    fn list_bus_interfaces(&self) -> Vec<String> {
        Vec::from([
            String::from(DBUS_BUS_NAME),
            String::from(DBUS_IFACE_PEER),
            String::from(DBUS_IFACE_INTROSPECTABLE),
            String::from(DBUS_IFACE_PROPERTIES),
        ])
    }

    fn local_dbus_service_for_destination(
        &self,
        destination: &str,
    ) -> Option<LocalDbusServiceSpec> {
        local_dbus_service_spec_for_name(destination)
    }

    fn local_portal_request_handle(&self, unique_id: u32, req_serial: u32) -> String {
        alloc::format!(
            "/org/freedesktop/portal/desktop/request/1_{}/req_{}",
            unique_id,
            req_serial.max(1)
        )
    }

    fn local_session_client_handle(
        &self,
        service: LocalDbusServiceSpec,
        unique_id: u32,
        req_serial: u32,
    ) -> String {
        alloc::format!(
            "{}/client_{}_{}",
            service.object_path,
            unique_id,
            req_serial.max(1)
        )
    }

    fn expected_app_id_label(&self) -> &str {
        let len = min(
            self.expected_app_id_len as usize,
            self.expected_app_id.len(),
        );
        core::str::from_utf8(&self.expected_app_id[..len]).unwrap_or("")
    }

    fn poll_expected_app_id_hint_for_mount_state(&mut self, now_ms: u64, storage_mounted: bool) {
        if now_ms != 0
            && self.last_expected_app_id_hint_poll_ms != 0
            && now_ms.saturating_sub(self.last_expected_app_id_hint_poll_ms)
                < WAYLAND_EXPECTED_APP_ID_HINT_POLL_MS
        {
            return;
        }
        self.last_expected_app_id_hint_poll_ms = now_ms;
        // Control-plane hot path: never block DBus accept on hint-file polling.
        let body = match if storage_mounted {
            libos_common::fs::global_fs().try_read_all(WAYLAND_EXPECTED_APP_ID_HINT_PATH)
        } else {
            crate::shell::fs::ramfs().try_read_all(WAYLAND_EXPECTED_APP_ID_HINT_PATH)
        } {
            Ok(body) => body,
            Err(libos_common::Error::NotFound) => return,
            Err(libos_common::Error::WouldBlock) => return,
            Err(_) => return,
        };

        let Ok(text) = core::str::from_utf8(body.as_slice()) else {
            return;
        };
        let trimmed = text.trim();
        let parsed_record = parse_expected_app_id_hint_record(trimmed);
        let parsed_inline = validate_expected_app_id_hint(trimmed);
        match (parsed_record, parsed_inline) {
            (Some((seq, app_id)), _) => {
                if !wayland_runtime_apply_expected_app_id_record(seq, app_id) {
                    return;
                }
            }
            (None, Some(app_id)) => wayland_runtime_notify_expected_app_id(app_id),
            (None, None) => return,
        }
        self.refresh_expected_app_id_control();
        if storage_mounted {
            let _ = libos_common::fs::global_fs().remove(WAYLAND_EXPECTED_APP_ID_HINT_PATH);
        } else {
            let _ = crate::shell::fs::ramfs().remove(WAYLAND_EXPECTED_APP_ID_HINT_PATH);
        }
    }

    fn poll_expected_app_id_hint(&mut self, now_ms: u64) {
        self.poll_expected_app_id_hint_for_mount_state(now_ms, storage::is_global_logfs_mounted());
    }

    fn refresh_expected_app_id_control(&mut self) {
        let Some((seq, app_id, app_id_len)) = EXPECTED_APP_ID_CONTROL
            .try_lock()
            .map(|guard| (guard.seq, guard.app_id, guard.app_id_len))
        else {
            log_expected_app_id_control_contention();
            return;
        };
        if seq == 0 {
            return;
        }
        if seq == self.expected_app_id_seq {
            return;
        }
        let old_expected = String::from(self.expected_app_id_label());
        let new_expected =
            core::str::from_utf8(&app_id[..min(app_id_len as usize, app_id.len())]).unwrap_or("");
        let same_target = !new_expected.is_empty() && new_expected == old_expected.as_str();
        self.expected_app_id_seq = seq;
        self.expected_app_id = app_id;
        self.expected_app_id_len = app_id_len;
        if same_target {
            self.dirty = true;
            wayland_log!(
                "[WAYLAND][DBUS] expected_app_id refresh seq={} app_id={} reset(skipped=1)",
                seq,
                self.expected_app_id_label()
            );
            return;
        }
        let auto_name_reset_count = self.dbus_auto_activated_names.len();
        let auto_pid_reset_count = self.dbus_auto_activated_pids.len();
        let activation_reset_count = self.dbus_activation_state.len();
        let server_call_reset_count = self.dbus_server_calls.len();
        // New spawn/import hint: clear previously deduplicated activation state.
        self.dbus_auto_activated_names.clear();
        self.dbus_auto_activated_pids.clear();
        self.dbus_activation_state.clear();
        self.dbus_server_calls.clear();
        self.dirty = true;
        wayland_log!(
            "[WAYLAND][DBUS] expected_app_id refresh seq={} app_id={} reset(auto_names={} auto_pids={} activation={} server_calls={})",
            seq,
            self.expected_app_id_label(),
            auto_name_reset_count,
            auto_pid_reset_count,
            activation_reset_count,
            server_call_reset_count
        );
    }

    fn maybe_seed_default_expected_app_id(&mut self) {
        if self.expected_app_id_len != 0 || self.runtime_count == 0 {
            return;
        }
        let fallback = dbus_default_expected_app_id().trim();
        if fallback.is_empty() {
            return;
        }
        let bytes = fallback.as_bytes();
        let take = min(bytes.len(), self.expected_app_id.len());
        if take == 0 {
            return;
        }
        self.expected_app_id = [0; WAYLAND_APP_ID_MAX];
        self.expected_app_id[..take].copy_from_slice(&bytes[..take]);
        self.expected_app_id_len = take as u8;
        self.mark_expected_app_id_seeded_locally();
        self.dirty = true;
        wayland_log!(
            "[WAYLAND][DBUS] expected_app_id seeded default seq={} app_id={}",
            self.expected_app_id_seq,
            self.expected_app_id_label(),
        );
    }

    fn maybe_seed_expected_app_id_from_text(
        &mut self,
        app_id_raw: &str,
        source: &str,
        pid_hint: u32,
    ) -> bool {
        if self.expected_app_id_len != 0 {
            return false;
        }
        let app_id = app_id_raw.trim();
        if app_id.is_empty() || app_id == "unknown.app" {
            return false;
        }
        if !app_id.is_ascii() || app_id.contains(char::is_whitespace) || !app_id.contains('.') {
            return false;
        }
        let bytes = app_id.as_bytes();
        let take = min(bytes.len(), self.expected_app_id.len());
        if take == 0 {
            return false;
        }
        self.expected_app_id = [0; WAYLAND_APP_ID_MAX];
        self.expected_app_id[..take].copy_from_slice(&bytes[..take]);
        self.expected_app_id_len = take as u8;
        self.mark_expected_app_id_seeded_locally();
        self.dbus_auto_activated_names.clear();
        self.dbus_auto_activated_pids.clear();
        self.dirty = true;
        wayland_log!(
            "[WAYLAND][DBUS] expected_app_id seeded source={} pid={} seq={} app_id={}",
            source,
            pid_hint,
            self.expected_app_id_seq,
            self.expected_app_id_label()
        );
        true
    }

    fn mark_expected_app_id_seeded_locally(&mut self) {
        if self.expected_app_id_seq == 0 {
            self.expected_app_id_seq = EXPECTED_APP_ID_LOCAL_SEED_SEQ;
        }
    }

    fn maybe_seed_expected_app_id_from_dbus_name(
        &mut self,
        app_id_raw: &str,
        source: &str,
        requester_unique_id: u32,
        requester_pid: u32,
    ) -> bool {
        if self.expected_app_id_len != 0 || requester_unique_id == 0 {
            return false;
        }
        let app_id = app_id_raw.trim();
        if !Self::is_expected_app_id_seed_candidate(app_id) {
            wayland_log!(
                "[WAYLAND][DBUS] expected_app_id seed skip source={} unique=:1.{} pid={} app_id={}",
                source,
                requester_unique_id,
                requester_pid,
                app_id
            );
            return false;
        }
        if requester_pid != 0 {
            let runtime_churn_candidate =
                self.should_keep_activation_pid_despite_runtime_churn(requester_pid);
            if !self.is_runtime_pid(requester_pid)
                && self.runtime_count != 0
                && !runtime_churn_candidate
                && !self.clients.is_empty()
            {
                return false;
            }
        }
        let pid_hint = if requester_pid != 0 {
            requester_pid
        } else {
            self.lead_pid
        };
        if !self.maybe_seed_expected_app_id_from_text(app_id, source, pid_hint) {
            return false;
        }
        let granted = self.ensure_dbus_name_owned_by_unique_id(app_id, requester_unique_id);
        wayland_log!(
            "[WAYLAND][DBUS] expected_app_id seeded_from_dbus source={} unique=:1.{} pid={} app_id={} granted={}",
            source,
            requester_unique_id,
            requester_pid,
            self.expected_app_id_label(),
            if granted { 1 } else { 0 }
        );
        true
    }

    fn maybe_seed_expected_app_id_from_pid_environ(&mut self, pid: u32, source: &str) -> bool {
        if self.expected_app_id_len != 0 || pid == 0 {
            return false;
        }
        #[cfg(test)]
        {
            let _ = source;
            false
        }
        #[cfg(not(test))]
        {
            if !wayland_service_procfs_hotpath_enabled() {
                log_wayland_service_procfs_hotpath_skip(match source {
                    "runtime_proc" => "mounted_logfs_expected_app_id_seed_runtime",
                    "wayland_accept" => "mounted_logfs_expected_app_id_seed_wayland_accept",
                    "dbus_accept" => "mounted_logfs_expected_app_id_seed_dbus_accept",
                    "wayland_pid_hint_assign" => {
                        "mounted_logfs_expected_app_id_seed_pid_hint_assign"
                    }
                    "wayland_pid_hint_pin" => "mounted_logfs_expected_app_id_seed_pid_hint_pin",
                    _ => "mounted_logfs_expected_app_id_seed",
                });
                return false;
            }
            let app_id = proc_environ_app_id(pid, 32 * 1024);
            self.maybe_seed_expected_app_id_from_text(app_id.as_str(), source, pid)
        }
    }

    fn pid_direct_matches_expected_app_id(&self, pid: u32, expected: &str) -> bool {
        if pid == 0 || expected.is_empty() {
            return false;
        }
        #[cfg(test)]
        {
            false
        }
        #[cfg(not(test))]
        {
            if !wayland_service_procfs_hotpath_enabled() {
                log_wayland_service_procfs_hotpath_skip("mounted_logfs_expected_app_id_match");
                return false;
            }
            let app_id = proc_environ_app_id_direct(pid, 32 * 1024);
            !app_id.is_empty() && app_id == expected
        }
    }

    fn resolved_client_app_id<'a>(&'a self, client: &'a WaylandClient) -> &'a str {
        let current = client.app_id_label();
        if !current.is_empty() {
            return current;
        }
        let expected = self.expected_app_id_label();
        if expected.is_empty() {
            return "";
        }
        if self.pid_direct_matches_expected_app_id(client.peer_pid, expected)
            || self.pid_direct_matches_expected_app_id(client.pid_hint, expected)
        {
            return expected;
        }
        ""
    }

    fn bootstrap_fallback_client_allowed(&self, client: &WaylandClient, expected: &str) -> bool {
        if expected.is_empty() {
            return true;
        }
        let resolved = self.resolved_client_app_id(client);
        if !resolved.is_empty() {
            return resolved == expected;
        }
        // Anonymous surface-only helpers are allowed to exist during bootstrap, but
        // once expected_app_id is known they must not steal the lead/aux fallback.
        //
        // Once a related client has reached xdg bind intent or has bound xdg_wm_base,
        // however, it is no longer a generic helper surface: it is the protocol lane
        // that must be driven until get_xdg_surface arrives. Keeping it eligible
        // prevents expected-app-id filtering from suppressing the xdg bootstrap target.
        client.app_id_label().is_empty()
            && (client.surfaces.is_empty()
                || client_window_progress(client)
                || client_xdg_bind_pending_candidate(client)
                || client_xdg_bound_surface_role_pending_candidate(client))
    }

    fn maybe_seed_expected_app_id_from_runtime_candidates(
        &mut self,
        candidates: &[RuntimeCandidate],
    ) {
        if self.expected_app_id_len != 0 || self.runtime_count == 0 {
            return;
        }
        if !wayland_service_procfs_hotpath_enabled() {
            log_wayland_service_procfs_hotpath_skip("mounted_logfs_runtime_seed");
            return;
        }
        let mut preferred_pids = BTreeSet::new();
        for client in self.clients.iter() {
            if client.peer_pid != 0 {
                preferred_pids.insert(client.peer_pid);
            }
            if client.pid_hint != 0 {
                preferred_pids.insert(client.pid_hint);
            }
        }
        for candidate in candidates.iter() {
            if !preferred_pids.is_empty() && !preferred_pids.contains(&candidate.pid) {
                continue;
            }
            if self.maybe_seed_expected_app_id_from_pid_environ(candidate.pid, "runtime_proc") {
                return;
            }
        }
        if preferred_pids.is_empty() {
            return;
        }
        for candidate in candidates.iter() {
            if self.maybe_seed_expected_app_id_from_pid_environ(candidate.pid, "runtime_proc") {
                return;
            }
        }
    }

    fn is_runtime_pid(&self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let trace = should_trace_wayland_boot_runtime_pid(pid);
        if trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=runtime_pid_check_enter pid={} lead_pid={} aux_pid={} aux2_pid={} runtime_pids={}",
                pid,
                self.lead_pid,
                self.aux_pid,
                self.aux2_pid,
                self.runtime_pids.len()
            );
        }
        let normalized = normalize_peer_pid_to_runtime_tgid(pid);
        if trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=runtime_pid_check_after_normalize pid={} normalized={} lead_pid={} aux_pid={} aux2_pid={}",
                pid,
                normalized,
                self.lead_pid,
                self.aux_pid,
                self.aux2_pid
            );
        }
        if normalized == self.lead_pid || normalized == self.aux_pid || normalized == self.aux2_pid
        {
            if trace {
                wayland_log!(
                    "[WAYLAND][BOOT] stage=runtime_pid_check_exit pid={} normalized={} result=1 path=stable_pid",
                    pid,
                    normalized
                );
            }
            return true;
        }
        let runtime_member = self.runtime_pids.contains(&normalized);
        if trace {
            wayland_log!(
                "[WAYLAND][BOOT] stage=runtime_pid_check_exit pid={} normalized={} result={} path=runtime_pids",
                pid,
                normalized,
                if runtime_member { 1 } else { 0 }
            );
        }
        runtime_member
    }

    fn is_runtime_runnable_pid(&self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let normalized = normalize_peer_pid_to_runtime_tgid(pid);
        self.runtime_runnable_pids.contains(&normalized)
    }

    fn is_single_hello_done_candidate_pid(&self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let mut only_pid = 0u32;
        for client in self.dbus_clients.iter() {
            if !client.hello_done || client.peer_pid == 0 {
                continue;
            }
            if only_pid == 0 {
                only_pid = client.peer_pid;
                continue;
            }
            if client.peer_pid != only_pid {
                return false;
            }
        }
        only_pid == pid
    }

    fn should_keep_activation_pid_despite_runtime_churn(&self, pid: u32) -> bool {
        self.is_single_hello_done_candidate_pid(pid)
    }

    fn no_hello_timeout_deferral_reason(&self, pid: u32, now_ms: u64) -> Option<&'static str> {
        let normalized = normalize_peer_pid_to_runtime_tgid(pid);
        if normalized == 0 {
            return None;
        }
        if !self.is_runtime_pid(normalized)
            && !self.should_keep_activation_pid_despite_runtime_churn(normalized)
        {
            return None;
        }
        if let Some(idx) = self.bootstrap_target_client_index() {
            let client = &self.clients[idx];
            if client_matches_activation_pid(client, normalized) && !client_window_progress(client)
            {
                return Some("target_pre_window");
            }
        }
        let (fallback_pid, _) = self.bootstrap_fallback_target_pid(now_ms);
        if self.clients.is_empty() && fallback_pid == Some(normalized) {
            return Some("fallback_pre_window");
        }
        if self.clients.is_empty() && self.expected_app_id_seq != 0 {
            if self.has_recent_bootstrap_fallback_activity(normalized, now_ms) {
                return Some("runtime_pre_window");
            }
            for candidate in [self.lead_pid, self.bootstrap_last_pid] {
                let candidate = normalize_peer_pid_to_runtime_tgid(candidate);
                if candidate == 0 || candidate != normalized {
                    continue;
                }
                if self.is_runtime_pid(candidate)
                    || self.should_keep_activation_pid_despite_runtime_churn(candidate)
                {
                    return Some("fallback_pre_window");
                }
            }
        }
        None
    }

    fn has_wayland_commit_without_toplevel_stall(&self, pid: u32, now_ms: u64) -> bool {
        if pid == 0 {
            return false;
        }
        self.clients.iter().any(|client| {
            client_matches_pid(client, pid)
                && !client.surfaces.is_empty()
                && client_total_commits(client) > 0
                && client.toplevels.is_empty()
                && now_ms != 0
                && now_ms.saturating_sub(if client.first_commit_ms != 0 {
                    client.first_commit_ms
                } else {
                    client.connected_ms
                }) >= WAYLAND_COMMIT_WITHOUT_TOPLEVEL_STALL_MS
        })
    }

    fn ensure_dbus_name_owned_by_unique_id(&mut self, name: &str, owner_unique_id: u32) -> bool {
        if name.is_empty() {
            return false;
        }
        // Unique names are always implicit and must not be claimed.
        if name.as_bytes().first() == Some(&b':') {
            return false;
        }
        if name == DBUS_BUS_NAME || name == DBUS_BUS_UNIQUE_NAME {
            return false;
        }
        if let Some(owner) = self.dbus_owned_names.get(name) {
            if owner.owner_unique_id == owner_unique_id {
                return true;
            }
            wayland_log!(
                "[WAYLAND][DBUS] expected name already owned name={} owner=:1.{} requester=:1.{}",
                name,
                owner.owner_unique_id,
                owner_unique_id
            );
            return false;
        }

        self.dbus_owned_names.insert(
            String::from(name),
            DbusOwnedName {
                owner_unique_id,
                allow_replacement: false,
            },
        );
        let new_owner = alloc::format!(":1.{}", owner_unique_id);
        // Force delivery to the owning connection even before AddMatch is installed.
        self.emit_name_owner_changed(name, "", new_owner.as_str(), Some(owner_unique_id));
        self.emit_name_acquired(owner_unique_id, name);
        self.dirty = true;
        wayland_log!(
            "[WAYLAND][DBUS] grant name={} owner_unique=:1.{}",
            name,
            owner_unique_id
        );
        true
    }

    fn prune_dbus_server_calls(&mut self, now_ms: u64) {
        if now_ms == 0 {
            return;
        }
        // Replies can arrive very late; keep correlation state long enough.
        self.dbus_server_calls
            .retain(|_, call| now_ms.saturating_sub(call.sent_ms) < DBUS_SERVER_CALL_TTL_MS);

        if self.dbus_server_calls.len() <= DBUS_SERVER_CALL_MAX_INFLIGHT {
            return;
        }

        // If still too many, evict oldest entries first.
        let mut by_age: Vec<(DbusServerCallKey, u64)> = self
            .dbus_server_calls
            .iter()
            .map(|(key, call)| (*key, call.sent_ms))
            .collect();
        by_age.sort_by_key(|(_, sent_ms)| *sent_ms);
        let drop_n = self
            .dbus_server_calls
            .len()
            .saturating_sub(DBUS_SERVER_CALL_MAX_INFLIGHT);
        for (key, _) in by_age.into_iter().take(drop_n) {
            self.dbus_server_calls.remove(&key);
        }
    }

    fn dbus_server_inflight_for_pid_kind(&self, pid: u32, kind: DbusServerCallKind) -> usize {
        self.dbus_server_calls
            .values()
            .filter(|call| call.target_pid == pid && call.kind == kind && !call.stale)
            .count()
    }

    fn dbus_server_call_progress_ms(&self, call: &DbusServerCall) -> u64 {
        self.dbus_clients
            .iter()
            .find(|client| {
                client.unique_id == call.target_unique_id
                    && (call.target_pid == 0 || client.peer_pid == call.target_pid)
            })
            .map(|client| client.last_progress_ms)
            .unwrap_or(0)
    }

    fn dbus_server_call_uses_connection_progress(&self, call: &DbusServerCall) -> bool {
        if call.kind == DbusServerCallKind::CommandLine {
            return false;
        }
        let reply_required = matches!(
            call.kind,
            DbusServerCallKind::Introspect
                | DbusServerCallKind::IntrospectProbe
                | DbusServerCallKind::Ping
                | DbusServerCallKind::ActionsList
                | DbusServerCallKind::Activate
        );
        reply_required
            && matched_shell_or_window_progress_client(self.clients.as_slice(), call.target_pid)
    }

    fn dbus_server_call_effective_age_ms(&self, call: &DbusServerCall, now_ms: u64) -> u64 {
        if now_ms == 0 {
            return 0;
        }
        if self.dbus_server_call_uses_connection_progress(call) {
            let progress_ms = self.dbus_server_call_progress_ms(call);
            let effective_since_ms = if progress_ms > call.sent_ms {
                progress_ms
            } else {
                call.sent_ms
            };
            now_ms.saturating_sub(effective_since_ms)
        } else {
            now_ms.saturating_sub(call.sent_ms)
        }
    }

    fn dbus_server_oldest_age_for_pid_kind(
        &self,
        pid: u32,
        kind: DbusServerCallKind,
        now_ms: u64,
    ) -> u64 {
        if now_ms == 0 {
            return 0;
        }
        self.dbus_server_calls
            .values()
            .filter(|call| call.target_pid == pid && call.kind == kind && !call.stale)
            .map(|call| self.dbus_server_call_effective_age_ms(call, now_ms))
            .max()
            .unwrap_or(0)
    }

    fn dbus_drop_stuck_server_calls_for_pid_kind(
        &mut self,
        pid: u32,
        kind: DbusServerCallKind,
        now_ms: u64,
        max_age_ms: u64,
    ) -> usize {
        if now_ms == 0 || max_age_ms == 0 {
            return 0;
        }
        let mut victims: Vec<(DbusServerCallKey, u64)> = Vec::new();
        for (key, call) in self.dbus_server_calls.iter() {
            if call.target_pid != pid || call.kind != kind || call.stale {
                continue;
            }
            let age_ms = self.dbus_server_call_effective_age_ms(call, now_ms);
            if age_ms >= max_age_ms {
                victims.push((*key, age_ms));
            }
        }
        if victims.is_empty() {
            return 0;
        }
        victims.sort_by_key(|(_, age_ms)| *age_ms);
        let kind_str = match kind {
            DbusServerCallKind::Introspect => "introspect",
            DbusServerCallKind::IntrospectProbe => "introspect_probe",
            DbusServerCallKind::Activate => "activate",
            DbusServerCallKind::ActivateBadArgs => "activate_badargs",
            DbusServerCallKind::CommandLine => "command_line",
            DbusServerCallKind::Ping => "ping",
            DbusServerCallKind::ActionsList => "actions_list",
            DbusServerCallKind::ActionsListBadArgs => "actions_list_badargs",
            DbusServerCallKind::ActionsBadMethod => "actions_badmethod",
            DbusServerCallKind::ActionTrigger => "action_trigger",
        };
        let mut dropped = 0usize;
        let mut diag_emitted = false;
        for (key, age_ms) in victims.into_iter() {
            let mut marked = false;
            if let Some(call) = self.dbus_server_calls.get_mut(&key) {
                if call.stale {
                    continue;
                }
                call.stale = true;
                call.stale_mark_ms = now_ms;
                dropped = dropped.saturating_add(1);
                marked = true;
                wayland_log!(
                    "[WAYLAND][DBUS] srvcall-stuck-drop kind={} serial={} pid={} unique=:1.{} age_ms={} dest={} path={} iface={} member={} action={}",
                    kind_str,
                    key.serial,
                    call.target_pid,
                    call.target_unique_id,
                    age_ms,
                    call.destination.as_str(),
                    call.path.as_str(),
                    call.interface.as_str(),
                    call.member.as_str(),
                    call.action_name.as_str()
                );
                if dbus_server_call_is_app_level_activation_gate(call.kind) {
                    wayland_log!(
                        "[WAYLAND][DBUS] app-reply-missing kind={} serial={} pid={} unique=:1.{} dest={} path={} iface={} member={}",
                        kind_str,
                        key.serial,
                        call.target_pid,
                        call.target_unique_id,
                        call.destination.as_str(),
                        call.path.as_str(),
                        call.interface.as_str(),
                        call.member.as_str()
                    );
                }
            }
            if marked
                && !diag_emitted
                && matches!(
                    kind,
                    DbusServerCallKind::Activate
                        | DbusServerCallKind::ActionsList
                        | DbusServerCallKind::ActionsListBadArgs
                )
                && self.should_emit_dbus_stuck_diag(pid, now_ms)
            {
                self.log_dbus_stuck_process_diag(pid, "dbus_stale", kind_str, now_ms);
                diag_emitted = true;
            }
        }
        dropped
    }

    fn dbus_mark_server_calls_stale_for_pid_kind_other_paths(
        &mut self,
        pid: u32,
        kind: DbusServerCallKind,
        keep_path: &str,
        now_ms: u64,
    ) -> usize {
        if keep_path.is_empty() {
            return 0;
        }
        let mut victims: Vec<(DbusServerCallKey, u64)> = Vec::new();
        for (key, call) in self.dbus_server_calls.iter() {
            if call.target_pid != pid || call.kind != kind || call.stale {
                continue;
            }
            if call.path.as_str() == keep_path {
                continue;
            }
            victims.push((*key, call.sent_ms));
        }
        if victims.is_empty() {
            return 0;
        }
        victims.sort_by_key(|(_, sent_ms)| *sent_ms);
        let kind_str = match kind {
            DbusServerCallKind::Introspect => "introspect",
            DbusServerCallKind::IntrospectProbe => "introspect_probe",
            DbusServerCallKind::Activate => "activate",
            DbusServerCallKind::ActivateBadArgs => "activate_badargs",
            DbusServerCallKind::CommandLine => "command_line",
            DbusServerCallKind::Ping => "ping",
            DbusServerCallKind::ActionsList => "actions_list",
            DbusServerCallKind::ActionsListBadArgs => "actions_list_badargs",
            DbusServerCallKind::ActionsBadMethod => "actions_badmethod",
            DbusServerCallKind::ActionTrigger => "action_trigger",
        };
        let mut dropped = 0usize;
        for (key, sent_ms) in victims.into_iter() {
            if let Some(call) = self.dbus_server_calls.get_mut(&key) {
                if call.stale {
                    continue;
                }
                call.stale = true;
                call.stale_mark_ms = now_ms;
                dropped = dropped.saturating_add(1);
                let age_ms = now_ms.saturating_sub(sent_ms);
                wayland_log!(
                    "[WAYLAND][DBUS] srvcall-reprioritize-drop kind={} serial={} pid={} unique=:1.{} keep_path={} old_path={} age_ms={} iface={} member={}",
                    kind_str,
                    key.serial,
                    call.target_pid,
                    call.target_unique_id,
                    keep_path,
                    call.path.as_str(),
                    age_ms,
                    call.interface.as_str(),
                    call.member.as_str()
                );
            }
        }
        dropped
    }

    fn dbus_mark_server_calls_stale_for_pid_kind(
        &mut self,
        pid: u32,
        kind: DbusServerCallKind,
        now_ms: u64,
    ) -> usize {
        let mut victims: Vec<(DbusServerCallKey, u64)> = Vec::new();
        for (key, call) in self.dbus_server_calls.iter() {
            if call.target_pid != pid || call.kind != kind || call.stale {
                continue;
            }
            victims.push((*key, call.sent_ms));
        }
        if victims.is_empty() {
            return 0;
        }
        victims.sort_by_key(|(_, sent_ms)| *sent_ms);
        let kind_str = match kind {
            DbusServerCallKind::Introspect => "introspect",
            DbusServerCallKind::IntrospectProbe => "introspect_probe",
            DbusServerCallKind::Activate => "activate",
            DbusServerCallKind::ActivateBadArgs => "activate_badargs",
            DbusServerCallKind::CommandLine => "command_line",
            DbusServerCallKind::Ping => "ping",
            DbusServerCallKind::ActionsList => "actions_list",
            DbusServerCallKind::ActionsListBadArgs => "actions_list_badargs",
            DbusServerCallKind::ActionsBadMethod => "actions_badmethod",
            DbusServerCallKind::ActionTrigger => "action_trigger",
        };
        let mut dropped = 0usize;
        for (key, sent_ms) in victims.into_iter() {
            if let Some(call) = self.dbus_server_calls.get_mut(&key) {
                if call.stale {
                    continue;
                }
                call.stale = true;
                call.stale_mark_ms = now_ms;
                dropped = dropped.saturating_add(1);
                let age_ms = now_ms.saturating_sub(sent_ms);
                wayland_log!(
                    "[WAYLAND][DBUS] srvcall-phase-drop kind={} serial={} pid={} unique=:1.{} age_ms={} phase=post_surface_action_handoff old_path={} iface={} member={} action={}",
                    kind_str,
                    key.serial,
                    call.target_pid,
                    call.target_unique_id,
                    age_ms,
                    call.path.as_str(),
                    call.interface.as_str(),
                    call.member.as_str(),
                    call.action_name.as_str()
                );
            }
        }
        dropped
    }

    fn dbus_mark_actions_discovery_calls_stale_for_pid(&mut self, pid: u32, now_ms: u64) -> usize {
        self.dbus_mark_server_calls_stale_for_pid_kind(pid, DbusServerCallKind::ActionsList, now_ms)
            .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind(
                pid,
                DbusServerCallKind::ActionsListBadArgs,
                now_ms,
            ))
            .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind(
                pid,
                DbusServerCallKind::ActionsBadMethod,
                now_ms,
            ))
    }

    fn dbus_fail_open_app_level_activation_calls(
        &mut self,
        pid: u32,
        keep_path: &str,
        now_ms: u64,
        min_age_ms: u64,
        preserve_actions_list_reply_contract: bool,
    ) -> (usize, usize, usize, usize) {
        if pid == 0 || keep_path.is_empty() || now_ms == 0 || min_age_ms == 0 {
            return (0, 0, 0, 0);
        }
        let mut victims: Vec<(DbusServerCallKey, u64)> = Vec::new();
        for (key, call) in self.dbus_server_calls.iter() {
            if call.target_pid != pid
                || call.stale
                || !dbus_server_call_is_app_level_activation_gate(call.kind)
                || call.path.as_str() != keep_path
                || (preserve_actions_list_reply_contract
                    && matches!(call.kind, DbusServerCallKind::ActionsList))
            {
                continue;
            }
            let age_ms = now_ms.saturating_sub(call.sent_ms);
            if age_ms >= min_age_ms {
                victims.push((*key, age_ms));
            }
        }
        if victims.is_empty() {
            return (0, 0, 0, 0);
        }
        victims.sort_by_key(|(_, age_ms)| *age_ms);
        let mut activate = 0usize;
        let mut command_line = 0usize;
        let mut actions_list = 0usize;
        let mut action_trigger = 0usize;
        for (key, age_ms) in victims.into_iter() {
            if let Some(call) = self.dbus_server_calls.get_mut(&key) {
                if call.stale {
                    continue;
                }
                call.stale = true;
                call.stale_mark_ms = now_ms;
                match call.kind {
                    DbusServerCallKind::Activate => activate = activate.saturating_add(1),
                    DbusServerCallKind::CommandLine => {
                        command_line = command_line.saturating_add(1)
                    }
                    DbusServerCallKind::ActionsList => {
                        actions_list = actions_list.saturating_add(1)
                    }
                    DbusServerCallKind::ActionTrigger => {
                        action_trigger = action_trigger.saturating_add(1)
                    }
                    _ => {}
                }
                wayland_log!(
                    "[WAYLAND][DBUS] srvcall-failopen-drop reason=nonunique_primary_app kind={} serial={} pid={} unique=:1.{} age_ms={} path={} iface={} member={} action={}",
                    dbus_server_call_kind_str(call.kind),
                    key.serial,
                    call.target_pid,
                    call.target_unique_id,
                    age_ms,
                    call.path.as_str(),
                    call.interface.as_str(),
                    call.member.as_str(),
                    call.action_name.as_str()
                );
            }
        }
        (activate, command_line, actions_list, action_trigger)
    }

    fn dbus_mark_activation_calls_stale_for_other_paths(
        &mut self,
        pid: u32,
        keep_path: &str,
        now_ms: u64,
    ) -> usize {
        self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
            pid,
            DbusServerCallKind::Activate,
            keep_path,
            now_ms,
        )
        .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
            pid,
            DbusServerCallKind::ActivateBadArgs,
            keep_path,
            now_ms,
        ))
        .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
            pid,
            DbusServerCallKind::ActionsList,
            keep_path,
            now_ms,
        ))
        .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
            pid,
            DbusServerCallKind::ActionsListBadArgs,
            keep_path,
            now_ms,
        ))
        .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
            pid,
            DbusServerCallKind::ActionsBadMethod,
            keep_path,
            now_ms,
        ))
        .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
            pid,
            DbusServerCallKind::ActionTrigger,
            keep_path,
            now_ms,
        ))
    }

    fn dbus_mark_activation_calls_stale_for_other_endpoint(
        &mut self,
        pid: u32,
        keep_path: &str,
        keep_iface: &str,
        now_ms: u64,
    ) -> usize {
        if keep_path.is_empty() {
            return 0;
        }
        let mut victims: Vec<DbusServerCallKey> = Vec::new();
        for (key, call) in self.dbus_server_calls.iter() {
            if call.target_pid != pid || call.stale {
                continue;
            }
            let activation_kind = matches!(
                call.kind,
                DbusServerCallKind::Activate
                    | DbusServerCallKind::ActivateBadArgs
                    | DbusServerCallKind::ActionsList
                    | DbusServerCallKind::ActionsListBadArgs
                    | DbusServerCallKind::ActionsBadMethod
                    | DbusServerCallKind::ActionTrigger
            );
            if !activation_kind {
                continue;
            }
            if Self::dbus_endpoint_keep_preserves_call(call, keep_path, keep_iface) {
                continue;
            }
            victims.push(*key);
        }
        let mut dropped = 0usize;
        for key in victims.into_iter() {
            if let Some(call) = self.dbus_server_calls.get_mut(&key) {
                if call.stale {
                    continue;
                }
                call.stale = true;
                call.stale_mark_ms = now_ms;
                dropped = dropped.saturating_add(1);
                wayland_log!(
                    "[WAYLAND][DBUS] srvcall-endpoint-drop kind={} serial={} pid={} unique=:1.{} keep_path={} keep_iface={} old_path={} old_iface={} member={}",
                    match call.kind {
                        DbusServerCallKind::Activate => "activate",
                        DbusServerCallKind::ActivateBadArgs => "activate_badargs",
                        DbusServerCallKind::ActionsList => "actions_list",
                        DbusServerCallKind::ActionsListBadArgs => "actions_list_badargs",
                        DbusServerCallKind::ActionsBadMethod => "actions_badmethod",
                        DbusServerCallKind::ActionTrigger => "action_trigger",
                        _ => "other",
                    },
                    key.serial,
                    call.target_pid,
                    call.target_unique_id,
                    keep_path,
                    keep_iface,
                    call.path.as_str(),
                    call.interface.as_str(),
                    call.member.as_str()
                );
            }
        }
        dropped
    }

    fn dbus_endpoint_keep_preserves_call(
        call: &DbusServerCall,
        keep_path: &str,
        keep_iface: &str,
    ) -> bool {
        let same_path = call.path.as_str() == keep_path;
        if !same_path {
            return false;
        }
        if keep_iface.is_empty() || call.interface.as_str() == keep_iface {
            return true;
        }
        call.interface.as_str() == DBUS_GTK_ACTIONS_IFACE
            && matches!(
                call.kind,
                DbusServerCallKind::ActionsList
                    | DbusServerCallKind::ActionsListBadArgs
                    | DbusServerCallKind::ActionsBadMethod
                    | DbusServerCallKind::ActionTrigger
            )
    }

    fn should_emit_dbus_stuck_diag(&mut self, pid: u32, now_ms: u64) -> bool {
        if now_ms == 0 {
            return false;
        }
        let st = self.dbus_activation_state.entry(pid).or_default();
        if st.last_stuck_diag_ms != 0
            && now_ms.saturating_sub(st.last_stuck_diag_ms) < DBUS_STUCK_DIAG_INTERVAL_MS
        {
            return false;
        }
        st.last_stuck_diag_ms = now_ms;
        true
    }

    fn log_dbus_stuck_process_diag(&self, pid: u32, reason: &str, kind: &str, now_ms: u64) {
        let mut tids: Vec<u32> = Vec::new();
        let mut truncated = false;
        if let Some(group) = libos_common::process_identity::thread_group(pid) {
            truncated = group.truncated;
            for tid in group.pids.iter().take(group.len).copied() {
                if tid != 0 && !tids.contains(&tid) {
                    tids.push(tid);
                }
            }
        }
        if tids.is_empty() {
            tids.push(pid);
        }
        if !tids.contains(&pid) {
            tids.insert(0, pid);
        }
        tids.sort_unstable();
        tids.dedup();
        if tids.len() > DBUS_STUCK_DIAG_MAX_TIDS {
            tids.truncate(DBUS_STUCK_DIAG_MAX_TIDS);
        }
        wayland_log!(
            "[WAYLAND][DIAG] reason={} kind={} pid={} now_ms={} tids={} source=registry truncated={}",
            reason,
            kind,
            pid,
            now_ms,
            tids.len(),
            truncated as u8
        );
        for tid in tids.into_iter() {
            let (tgid, state) = libos_common::process_identity::identity(tid)
                .map(|identity| {
                    let state = match identity.state {
                        libos_common::process_identity::LinuxTaskState::Runnable => "runnable",
                        libos_common::process_identity::LinuxTaskState::Sleeping => "sleeping",
                        libos_common::process_identity::LinuxTaskState::Unknown => "unknown",
                    };
                    (identity.linux_tgid, state)
                })
                .unwrap_or((0, "missing"));
            wayland_log!(
                "[WAYLAND][DIAG] reason={} kind={} pid={} tid={} source=registry state={} tgid={}",
                reason,
                kind,
                pid,
                tid,
                state,
                tgid
            );
        }
    }

    fn automatic_bootstrap_completed_for_client(&self, client_idx: usize) -> bool {
        let Some(bus) = self.dbus_clients.get(client_idx) else {
            return false;
        };
        bus.bootstrap_completed
            || self.clients.iter().any(|client| {
                client_matches_activation_pid(client, bus.peer_pid)
                    && client.xdg_get_toplevel_accepted_count != 0
            })
    }

    fn queue_dbus_server_method_call(&mut self, call: DbusServerMethodCall<'_>) -> u32 {
        let DbusServerMethodCall {
            client_idx,
            wire,
            kind,
            now_ms,
            target_pid,
            target_unique_id,
        } = call;
        let DbusMethodCallWire {
            destination,
            path,
            interface,
            member,
            signature,
            body,
            flags,
            sender_override,
        } = wire;
        if client_idx >= self.dbus_clients.len() {
            return 0;
        }
        // The broker may observe a peer, but cannot invent an Activate,
        // CommandLine, or action request from a launch/profile hint.
        if !dbus_probe_policy::allows_automatic_observation(
            kind, interface, member, signature, body,
        ) {
            return 0;
        }
        // This queue is only for server-generated bootstrap/probe calls.
        // Completion is historical: closing a window cannot authorize a new
        // Activate, CommandLine or action. Client-to-client routing is separate.
        if self.automatic_bootstrap_completed_for_client(client_idx) {
            return 0;
        }
        let action_name = if matches!(kind, DbusServerCallKind::ActionTrigger)
            && signature == Some(DBUS_ACTION_ACTIVATE_SIG)
        {
            dbus_read_string_value(body, 0)
                .map(|(name, _)| name)
                .unwrap_or_default()
        } else {
            String::new()
        };
        let surface_no_xdg = matches!(kind, DbusServerCallKind::ActionTrigger)
            && matched_surface_without_xdg_surface_candidate(self.clients.as_slice(), target_pid);
        let (action_actions_src, action_actions_from_reply, action_proof, reply_backed_allowed) =
            if matches!(kind, DbusServerCallKind::ActionTrigger) {
                self.dbus_activation_state
                    .get(&target_pid)
                    .map(|st| {
                        (
                            st.actions_provenance_label(),
                            if st.actions_from_reply { 1 } else { 0 },
                            st.action_trigger_surface_no_xdg_proof_label(
                                surface_no_xdg,
                                action_name.as_str(),
                            ),
                            st.action_trigger_semantic_proof_ready_for_surface_no_xdg(
                                surface_no_xdg,
                                action_name.as_str(),
                            ),
                        )
                    })
                    .unwrap_or((
                        "unknown",
                        0,
                        if surface_no_xdg {
                            "missing_state_surface_no_xdg"
                        } else {
                            "not_applicable"
                        },
                        !surface_no_xdg,
                    ))
            } else {
                ("not_applicable", 0, "not_applicable", true)
            };
        if surface_no_xdg && !reply_backed_allowed {
            wayland_log!(
                "[WAYLAND][DBUS] action-wire phase=blocked reason=semantic_proof_missing_surface_no_xdg pid={} path={} iface={} member={} action={} surface_no_xdg=1 action_proof={} actions_src={} actions_from_reply={}",
                target_pid,
                path,
                interface,
                member,
                action_name.as_str(),
                action_proof,
                action_actions_src,
                action_actions_from_reply
            );
            return 0;
        }
        let track_reply = (flags & DBUS_FLAG_NO_REPLY_EXPECTED) == 0;
        let sendq_before = self.dbus_clients[client_idx].sendq.len();
        let serial = dbus_queue_method_call_flags(
            &mut self.dbus_clients[client_idx],
            DbusMethodCallWire {
                destination,
                path,
                interface,
                member,
                signature,
                body,
                flags,
                sender_override,
            },
        );
        if serial == 0 {
            return 0;
        }
        let queued_wire_bytes = self.dbus_clients[client_idx]
            .sendq
            .len()
            .saturating_sub(sendq_before);
        let connection_unique_id = self.dbus_clients[client_idx].unique_id;
        if track_reply {
            self.dbus_server_calls.insert(
                DbusServerCallKey::new(connection_unique_id, serial),
                DbusServerCall {
                    kind,
                    target_pid,
                    target_unique_id,
                    destination: String::from(destination),
                    path: String::from(path),
                    interface: String::from(interface),
                    member: String::from(member),
                    action_name: action_name.clone(),
                    sent_ms: now_ms,
                    stale: false,
                    stale_mark_ms: 0,
                },
            );
        }
        let kind_str = dbus_server_call_kind_str(kind);
        let srvwire_kind = match kind {
            DbusServerCallKind::CommandLine => DBUS_SRVWIRE_TRACE_COMMAND_LINE,
            DbusServerCallKind::ActionsList => DBUS_SRVWIRE_TRACE_ACTIONS_LIST,
            DbusServerCallKind::ActionTrigger => DBUS_SRVWIRE_TRACE_ACTION_TRIGGER,
            _ => DBUS_SRVWIRE_TRACE_NONE,
        };
        if srvwire_kind != DBUS_SRVWIRE_TRACE_NONE {
            self.dbus_clients[client_idx].arm_srvwire_trace(
                srvwire_kind,
                serial,
                target_pid,
                queued_wire_bytes,
            );
            wayland_log!(
                "[WAYLAND][DBUS] srvwire phase=queued kind={} serial={} pid={} fd={} bytes={} q_before={} q_after={}",
                dbus_srvwire_trace_kind_label(srvwire_kind),
                serial,
                target_pid,
                self.dbus_clients[client_idx].fd,
                queued_wire_bytes,
                sendq_before,
                self.dbus_clients[client_idx].sendq.len()
            );
        }
        let sender_header = sender_override.unwrap_or(DBUS_BUS_NAME);
        let pending_conn = self
            .dbus_server_calls
            .keys()
            .filter(|key| key.connection_unique_id == connection_unique_id)
            .count();
        let owner_unique = self.lookup_name_owner_unique_id(destination).unwrap_or(0);
        let dest_mode = if destination.as_bytes().first() == Some(&b':') {
            "unique"
        } else if owner_unique != 0 {
            "wellknown_owned"
        } else {
            "wellknown_unowned"
        };
        if matches!(kind, DbusServerCallKind::ActionTrigger) {
            let fd = self.dbus_clients[client_idx].fd;
            self.dbus_clients[client_idx].arm_action_trace(serial, target_pid, now_ms);
            if let Some(decoded) = dbus_decode_action_body_sava_sv(body) {
                wayland_log!(
                    "[WAYLAND][DBUS] action-wire phase=queued serial={} conn=:1.{} unique=:1.{} pid={} fd={} dest={} dest_mode={} owner_unique=:1.{} path={} iface={} member={} sig={} flags={} sender={} track_reply={} body_len={} body_hash=0x{:x} action={} surface_no_xdg={} action_proof={} actions_src={} actions_from_reply={} body_decode=ok body_action={} body_av_len={} body_platform_keys={} body_platform_dict_len={}",
                    serial,
                    connection_unique_id,
                    target_unique_id,
                    target_pid,
                    fd,
                    destination,
                    dest_mode,
                    owner_unique,
                    path,
                    interface,
                    member,
                    signature.unwrap_or(""),
                    flags,
                    sender_header,
                    if track_reply { 1 } else { 0 },
                    body.len(),
                    dbus_trace_body_hash(body),
                    action_name.as_str(),
                    if surface_no_xdg { 1 } else { 0 },
                    action_proof,
                    action_actions_src,
                    action_actions_from_reply,
                    decoded.action.as_str(),
                    decoded.av_len,
                    decoded.platform_keys,
                    decoded.platform_dict_len
                );
            } else {
                wayland_log!(
                    "[WAYLAND][DBUS] action-wire phase=queued serial={} conn=:1.{} unique=:1.{} pid={} fd={} dest={} dest_mode={} owner_unique=:1.{} path={} iface={} member={} sig={} flags={} sender={} track_reply={} body_len={} body_hash=0x{:x} action={} surface_no_xdg={} action_proof={} actions_src={} actions_from_reply={} body_decode=fail body_action= body_av_len=0 body_platform_keys=0 body_platform_dict_len=0",
                    serial,
                    connection_unique_id,
                    target_unique_id,
                    target_pid,
                    fd,
                    destination,
                    dest_mode,
                    owner_unique,
                    path,
                    interface,
                    member,
                    signature.unwrap_or(""),
                    flags,
                    sender_header,
                    if track_reply { 1 } else { 0 },
                    body.len(),
                    dbus_trace_body_hash(body),
                    action_name.as_str(),
                    if surface_no_xdg { 1 } else { 0 },
                    action_proof,
                    action_actions_src,
                    action_actions_from_reply
                );
            }
        }
        wayland_log!(
            "[WAYLAND][DBUS] srvcall kind={} serial={} pid={} unique=:1.{} dest={} path={} iface={} member={} sig={} flags={} sender={} body={} action={} track_reply={} surface_no_xdg={} action_proof={} actions_src={} actions_from_reply={}",
            kind_str,
            serial,
            target_pid,
            target_unique_id,
            destination,
            path,
            interface,
            member,
            signature.unwrap_or(""),
            flags,
            sender_header,
            body.len(),
            action_name.as_str(),
            if track_reply { 1 } else { 0 },
            if surface_no_xdg { 1 } else { 0 },
            action_proof,
            action_actions_src,
            action_actions_from_reply
        );
        if dbus_name_is_synthetic_launcher(sender_header) && should_log_dbus_synthetic_reply_diag()
        {
            wayland_log!(
                "[WAYLAND][DBUS] srvcall-diag kind={} serial={} sender={} dest={} track={} pending_conn={}",
                kind_str,
                serial,
                sender_header,
                destination,
                if track_reply { "reply" } else { "no_reply" },
                pending_conn
            );
        }
        serial
    }

    fn pending_action_trace_for_client(&self, client_idx: usize) -> Option<(u32, u32, i32)> {
        let client = self.dbus_clients.get(client_idx)?;
        if client.action_trace_pending() && client.action_trace_pid != 0 {
            Some((
                client.action_trace_serial,
                client.action_trace_pid,
                client.fd,
            ))
        } else {
            None
        }
    }

    fn try_consume_dbus_server_call_reply(
        &mut self,
        client_idx: usize,
        message: &DbusIncomingMessage,
    ) -> bool {
        let reply_serial = message.header.reply_serial;
        if reply_serial == 0 {
            return false;
        }
        let Some(connection_unique_id) = self.dbus_clients.get(client_idx).map(|c| c.unique_id)
        else {
            return false;
        };
        let key = DbusServerCallKey::new(connection_unique_id, reply_serial);
        let Some(call) = self.dbus_server_calls.remove(&key) else {
            if let Some(client) = self.dbus_clients.get_mut(client_idx) {
                if client.action_trace_pending() && client.action_trace_serial == reply_serial {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=orphan_reply serial={} pid={} fd={} type={} msg_serial={} reply_serial={} sender={} dest={} err={}",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        message.msg_type,
                        message.serial,
                        reply_serial,
                        message.header.sender.as_str(),
                        message.header.destination.as_str(),
                        message.header.error_name.as_str()
                    );
                    client.clear_action_trace();
                }
            }
            let same_serial = self
                .dbus_server_calls
                .iter()
                .find(|(tracked_key, _)| tracked_key.serial == reply_serial)
                .map(|(tracked_key, call)| {
                    (
                        tracked_key.connection_unique_id,
                        dbus_server_call_kind_str(call.kind),
                    )
                });
            let relation = dbus_reply_synthetic_relation(
                message.header.sender.as_str(),
                message.header.destination.as_str(),
            );
            if (message.msg_type == DBUS_MSG_METHOD_RETURN || message.msg_type == DBUS_MSG_ERROR)
                && (same_serial.is_some() || relation.is_some())
                && should_log_dbus_synthetic_reply_diag()
            {
                let (reason, other_conn, other_kind) =
                    if let Some((other_conn, other_kind)) = same_serial {
                        ("serial_other_conn", other_conn, other_kind)
                    } else {
                        (relation.unwrap_or("untracked"), 0, "none")
                    };
                wayland_log!(
                    "[WAYLAND][DBUS] srvreply-diag outcome=orphan reason={} type={} msg_serial={} reply_serial={} conn_unique=:1.{} other_conn=:1.{} other_kind={} sender={} dest={} err={} body={}",
                    reason,
                    message.msg_type,
                    message.serial,
                    reply_serial,
                    connection_unique_id,
                    other_conn,
                    other_kind,
                    message.header.sender.as_str(),
                    message.header.destination.as_str(),
                    message.header.error_name.as_str(),
                    message.body.len()
                );
            }
            return false;
        };
        let reply_now_ms = crate::orchestrator::monotonic_ms();
        let rtt_ms = if reply_now_ms == 0 {
            0
        } else {
            reply_now_ms.saturating_sub(call.sent_ms)
        };
        let stale = if call.stale { 1 } else { 0 };
        let stale_age_ms = if call.stale && call.stale_mark_ms != 0 && reply_now_ms != 0 {
            reply_now_ms.saturating_sub(call.stale_mark_ms)
        } else {
            0
        };
        let pid = call.target_pid;
        let unique = call.target_unique_id;
        let kind_str = dbus_server_call_kind_str(call.kind);
        if should_log_dbus_synthetic_reply_diag() {
            wayland_log!(
                "[WAYLAND][DBUS] srvreply-diag outcome=consumed reason=matched_{} type={} msg_serial={} reply_serial={} conn_unique=:1.{} sender={} dest={} err={} body={}",
                kind_str,
                message.msg_type,
                message.serial,
                reply_serial,
                connection_unique_id,
                message.header.sender.as_str(),
                message.header.destination.as_str(),
                message.header.error_name.as_str(),
                message.body.len()
            );
        }
        let accept_stale = call.stale && self.should_accept_stale_server_call_reply(&call);
        if call.stale && !accept_stale {
            if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                st.stale_reply_ignored_count = st.stale_reply_ignored_count.saturating_add(1);
                wayland_log!(
                    "[WAYLAND][DBUS] endpoint-ignore-stale kind={} pid={} unique=:1.{} path={} iface={} reply_serial={} stale_age_ms={}",
                    kind_str,
                    pid,
                    unique,
                    call.path.as_str(),
                    call.interface.as_str(),
                    reply_serial,
                    stale_age_ms
                );
            }
            return true;
        }
        if accept_stale {
            wayland_log!(
                "[WAYLAND][DBUS] endpoint-accept-stale kind={} pid={} unique=:1.{} path={} iface={} reply_serial={} stale_age_ms={}",
                kind_str,
                pid,
                unique,
                call.path.as_str(),
                call.interface.as_str(),
                reply_serial,
                stale_age_ms
            );
        }
        if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
            st.reset_stuck_backoff_for_call_kind(call.kind);
            if matches!(call.kind, DbusServerCallKind::ActionTrigger) {
                st.clear_action_reply_probe_latch();
                st.next_action_ms = 0;
            }
        }

        match message.msg_type {
            DBUS_MSG_ERROR => {
                let err = message.header.error_name.as_str();
                let detail = dbus_message_body_string(message.body.as_slice()).unwrap_or_default();
                let err_class = classify_endpoint_error(err, detail.as_str());
                if matches!(call.kind, DbusServerCallKind::ActionTrigger) {
                    if let Some(client) = self.dbus_clients.get_mut(client_idx) {
                        if client.action_trace_pending()
                            && client.action_trace_serial == reply_serial
                        {
                            wayland_log!(
                                "[WAYLAND][DBUS] action-wire phase=reply_error serial={} pid={} fd={} err={} detail={} rtt_ms={} stale={} stale_age_ms={}",
                                client.action_trace_serial,
                                client.action_trace_pid,
                                client.fd,
                                err,
                                detail.as_str(),
                                rtt_ms,
                                stale,
                                stale_age_ms
                            );
                            client.clear_action_trace();
                        }
                    }
                }
                wayland_log!(
                    "[WAYLAND][DBUS] srvreply kind={} pid={} unique=:1.{} req={} err={} detail={} path={} iface={} member={} dest={} action={} rtt_ms={} stale={} stale_age_ms={}",
                    kind_str,
                    pid,
                    unique,
                    reply_serial,
                    err,
                    detail.as_str(),
                    call.path.as_str(),
                    call.interface.as_str(),
                    call.member.as_str(),
                    call.destination.as_str(),
                    call.action_name.as_str(),
                    rtt_ms,
                    stale,
                    stale_age_ms
                );
                if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                    st.last_error = String::from(err);
                    st.last_error_class = err_class;
                    let current_path = st.found_path.as_str() == call.path.as_str();
                    let current_exact = current_path
                        && !st.found_iface.is_empty()
                        && st.found_iface.as_str() == call.interface.as_str();
                    match err_class {
                        DbusEndpointErrClass::MissingObject => {
                            st.suppress_endpoint_tuple(
                                call.path.as_str(),
                                call.interface.as_str(),
                                reply_now_ms,
                            );
                            st.schedule_parent_probe(call.path.as_str(), reply_now_ms);
                            if current_path {
                                st.clear_found_path_and_resolution();
                            }
                            wayland_log!(
                                "[WAYLAND][DBUS] endpoint-reprobe reason={} pid={} unique=:1.{} from_path={} from_iface={} next_probe={} next_ping={} alt_iface={} stale=0",
                                err_class.as_str(),
                                pid,
                                unique,
                                call.path.as_str(),
                                call.interface.as_str(),
                                st.pending_probe_path.as_str(),
                                st.pending_ping_path.as_str(),
                                st.pending_alt_iface.as_str()
                            );
                        }
                        DbusEndpointErrClass::UnknownMethod
                        | DbusEndpointErrClass::UnknownInterface => {
                            st.suppress_endpoint_tuple(
                                call.path.as_str(),
                                call.interface.as_str(),
                                reply_now_ms,
                            );
                            st.schedule_same_path_ping_and_probe(
                                call.path.as_str(),
                                alternate_activate_iface_candidate(call.interface.as_str()),
                                reply_now_ms,
                            );
                            if current_exact {
                                st.clear_found_endpoint_resolution();
                            }
                            wayland_log!(
                                "[WAYLAND][DBUS] endpoint-reprobe reason={} pid={} unique=:1.{} from_path={} from_iface={} next_probe={} next_ping={} alt_iface={} stale=0",
                                err_class.as_str(),
                                pid,
                                unique,
                                call.path.as_str(),
                                call.interface.as_str(),
                                st.pending_probe_path.as_str(),
                                st.pending_ping_path.as_str(),
                                st.pending_alt_iface.as_str()
                            );
                        }
                        DbusEndpointErrClass::InvalidArgs
                            if matches!(
                                call.kind,
                                DbusServerCallKind::Activate | DbusServerCallKind::ActivateBadArgs
                            ) =>
                        {
                            let old_path = st.found_path.clone();
                            let changed = st.commit_found_iface(
                                call.path.as_str(),
                                call.interface.as_str(),
                                DbusEndpointLearnSource::ActivateInvalidArgs,
                            );
                            if changed {
                                wayland_log!(
                                    "[WAYLAND][DBUS] endpoint-resolve source={} pid={} unique=:1.{} path={} iface={} old_path={}",
                                    DbusEndpointLearnSource::ActivateInvalidArgs.as_str(),
                                    pid,
                                    unique,
                                    st.found_path.as_str(),
                                    st.found_iface.as_str(),
                                    old_path.as_str()
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            DBUS_MSG_METHOD_RETURN => match call.kind {
                DbusServerCallKind::Introspect | DbusServerCallKind::IntrospectProbe => {
                    let xml = dbus_message_body_string(message.body.as_slice()).unwrap_or_default();
                    let xmls = xml.as_str();
                    let mut resolved_endpoint: Option<(String, String)> = None;
                    {
                        let st = self.dbus_activation_state.entry(pid).or_default();
                        let had_resolved_endpoint = st.has_resolved_endpoint();
                        let had_actions_probe_ready = st.actions_probe_ready();
                        if matches!(call.kind, DbusServerCallKind::Introspect) {
                            let xml_head =
                                dbus_log_compact_snippet(xmls, DBUS_INTROSPECT_XML_LOG_HEAD_MAX);
                            let list_snip = dbus_introspect_method_snippet(
                                xmls,
                                DBUS_GTK_ACTIONS_LIST_MEMBER,
                                DBUS_INTROSPECT_XML_LOG_METHOD_MAX,
                            );
                            wayland_log!(
                                "[WAYLAND][DBUS] introspect-xml path={} head={} list_snippet={}",
                                call.path.as_str(),
                                xml_head.as_str(),
                                list_snip.as_str()
                            );
                        }
                        let fdo_sig = dbus_introspect_find_method_iface_sig(
                            xmls,
                            Some(DBUS_APP_ACTIVATE_IFACE_FDO),
                            DBUS_APP_ACTIVATE_MEMBER,
                            DBUS_APP_ACTIVATE_SIG,
                        );
                        let gtk_sig = dbus_introspect_find_method_iface_sig(
                            xmls,
                            Some(DBUS_APP_ACTIVATE_IFACE_GTK),
                            DBUS_APP_ACTIVATE_MEMBER,
                            DBUS_APP_ACTIVATE_SIG,
                        );
                        let any_sig = dbus_introspect_find_method_iface_sig(
                            xmls,
                            None,
                            DBUS_APP_ACTIVATE_MEMBER,
                            DBUS_APP_ACTIVATE_SIG,
                        );
                        let fdo_noreply = dbus_introspect_method_noreply(
                            xmls,
                            DBUS_APP_ACTIVATE_IFACE_FDO,
                            DBUS_APP_ACTIVATE_MEMBER,
                        );
                        let gtk_noreply = dbus_introspect_method_noreply(
                            xmls,
                            DBUS_APP_ACTIVATE_IFACE_GTK,
                            DBUS_APP_ACTIVATE_MEMBER,
                        );
                        let gtk_actions_list = dbus_introspect_iface_has_method_name(
                            xmls,
                            DBUS_GTK_ACTIONS_IFACE,
                            DBUS_GTK_ACTIONS_LIST_MEMBER,
                        );
                        let gtk_actions_activate = dbus_introspect_find_method_iface_sig(
                            xmls,
                            Some(DBUS_GTK_ACTIONS_IFACE),
                            DBUS_GTK_ACTIONS_ACTIVATE_MEMBER,
                            DBUS_ACTION_ACTIVATE_SIG,
                        )
                        .is_some();
                        let gtk_command_line = dbus_introspect_find_method_iface_sig(
                            xmls,
                            Some(DBUS_APP_ACTIVATE_IFACE_GTK),
                            DBUS_APP_COMMAND_LINE_MEMBER,
                            DBUS_APP_COMMAND_LINE_SIG,
                        )
                        .is_some();
                        let fdo_activate_action = dbus_introspect_find_method_iface_sig(
                            xmls,
                            Some(DBUS_APP_ACTIVATE_IFACE_FDO),
                            DBUS_APP_ACTIVATE_ACTION_MEMBER,
                            DBUS_ACTION_ACTIVATE_SIG,
                        )
                        .is_some();
                        if st.found_iface.is_empty()
                            && st.should_resolve_endpoint_from_introspect_path(call.path.as_str())
                        {
                            let mut iface = fdo_sig.clone();
                            if iface.is_none() {
                                iface = gtk_sig.clone();
                            }
                            if iface.is_none() {
                                iface = any_sig.clone();
                            }
                            if iface.is_none() {
                                iface = dbus_introspect_find_method_iface(
                                    xmls,
                                    DBUS_APP_ACTIVATE_MEMBER,
                                )
                                .filter(|name| name.contains("Application"));
                            }
                            if let Some(found) = iface {
                                let old_path = st.found_path.clone();
                                if st.commit_found_iface(
                                    call.path.as_str(),
                                    found.as_str(),
                                    DbusEndpointLearnSource::Introspect,
                                ) {
                                    wayland_log!(
                                        "[WAYLAND][DBUS] endpoint-resolve source={} pid={} unique=:1.{} path={} iface={} old_path={}",
                                        DbusEndpointLearnSource::Introspect.as_str(),
                                        pid,
                                        unique,
                                        st.found_path.as_str(),
                                        st.found_iface.as_str(),
                                        old_path.as_str()
                                    );
                                }
                            }
                        }
                        if st.found_path.as_str() == call.path.as_str() {
                            if gtk_actions_list {
                                st.actions_list_iface = String::from(DBUS_GTK_ACTIONS_IFACE);
                            }
                            if gtk_command_line {
                                st.gtk_command_line_supported = true;
                            }
                            st.alt_actions_activate_iface.clear();
                            st.alt_actions_activate_member.clear();
                            // Interface presence alone does not prove that we know a valid GTK
                            // action alias. When both transports exist, keep FDO primary until a
                            // real Actions.List reply lets us promote GTK deliberately.
                            if fdo_activate_action {
                                st.actions_activate_iface =
                                    String::from(DBUS_APP_ACTIVATE_IFACE_FDO);
                                st.actions_activate_member =
                                    String::from(DBUS_APP_ACTIVATE_ACTION_MEMBER);
                                if gtk_actions_activate {
                                    st.alt_actions_activate_iface =
                                        String::from(DBUS_GTK_ACTIONS_IFACE);
                                    st.alt_actions_activate_member =
                                        String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER);
                                }
                            } else if gtk_actions_activate {
                                st.actions_activate_iface = String::from(DBUS_GTK_ACTIONS_IFACE);
                                st.actions_activate_member =
                                    String::from(DBUS_GTK_ACTIONS_ACTIVATE_MEMBER);
                            }
                        }
                        let added =
                            st.enqueue_child_nodes_from_introspect(call.path.as_str(), xmls);
                        let found_noreply =
                            if st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO {
                                fdo_noreply
                            } else if st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_GTK {
                                gtk_noreply
                            } else {
                                false
                            };
                        let endpoint_promoted =
                            !had_resolved_endpoint && st.has_resolved_endpoint();
                        let actions_promoted = !had_actions_probe_ready && st.actions_probe_ready();
                        if endpoint_promoted || actions_promoted {
                            let _ = st.clamp_next_try_for_introspect_rekick(reply_now_ms);
                        }
                        if !st.found_path.is_empty() && !st.found_iface.is_empty() {
                            resolved_endpoint =
                                Some((st.found_path.clone(), st.found_iface.clone()));
                        }
                        let reply_kind = if matches!(call.kind, DbusServerCallKind::IntrospectProbe)
                        {
                            "introspect_probe"
                        } else {
                            "introspect"
                        };
                        wayland_log!(
                            "[WAYLAND][DBUS] srvreply kind={} pid={} unique=:1.{} req={} ok path={} gtk={} fdo={} activate_iface={} fdo_sig={} gtk_sig={} any_sig={} fdo_noreply={} gtk_noreply={} found_noreply={} actions_list={} actions_activate={} command_line={} fdo_activate_action={} nodes_added={} probe_q={} rtt_ms={} stale={} stale_age_ms={}",
                            reply_kind,
                            pid,
                            unique,
                            reply_serial,
                            call.path.as_str(),
                            xmls.contains(DBUS_APP_ACTIVATE_IFACE_GTK),
                            xmls.contains(DBUS_APP_ACTIVATE_IFACE_FDO),
                            st.found_iface.as_str(),
                            fdo_sig.is_some(),
                            gtk_sig.is_some(),
                            any_sig.is_some(),
                            if fdo_noreply { 1 } else { 0 },
                            if gtk_noreply { 1 } else { 0 },
                            if found_noreply { 1 } else { 0 },
                            if gtk_actions_list { 1 } else { 0 },
                            if gtk_actions_activate { 1 } else { 0 },
                            if gtk_command_line { 1 } else { 0 },
                            if fdo_activate_action { 1 } else { 0 },
                            added,
                            st.probe_queue.len(),
                            rtt_ms,
                            stale,
                            stale_age_ms
                        );
                    }
                    if let Some((keep_path, keep_iface)) = resolved_endpoint.as_ref() {
                        let _ = self.dbus_mark_activation_calls_stale_for_other_endpoint(
                            pid,
                            keep_path.as_str(),
                            keep_iface.as_str(),
                            reply_now_ms,
                        );
                    }
                }
                DbusServerCallKind::Activate => {
                    if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                        let old_path = st.found_path.clone();
                        if st.commit_found_iface(
                            call.path.as_str(),
                            call.interface.as_str(),
                            DbusEndpointLearnSource::ActivateOk,
                        ) {
                            wayland_log!(
                                "[WAYLAND][DBUS] endpoint-resolve source={} pid={} unique=:1.{} path={} iface={} old_path={}",
                                DbusEndpointLearnSource::ActivateOk.as_str(),
                                pid,
                                unique,
                                st.found_path.as_str(),
                                st.found_iface.as_str(),
                                old_path.as_str()
                            );
                        }
                    }
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=activate pid={} unique=:1.{} req={} ok path={} iface={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::CommandLine => {
                    let exit_status = read_u32_at(message.body.as_slice(), 0)
                        .map(|v| v as i32)
                        .unwrap_or(0);
                    if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                        let old_path = st.found_path.clone();
                        if st.commit_found_iface(
                            call.path.as_str(),
                            DBUS_APP_ACTIVATE_IFACE_GTK,
                            DbusEndpointLearnSource::ActivateOk,
                        ) {
                            st.gtk_command_line_supported = true;
                            wayland_log!(
                                "[WAYLAND][DBUS] endpoint-resolve source=command_line pid={} unique=:1.{} path={} iface={} old_path={}",
                                pid,
                                unique,
                                st.found_path.as_str(),
                                st.found_iface.as_str(),
                                old_path.as_str()
                            );
                        }
                    }
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=command_line pid={} unique=:1.{} req={} ok path={} iface={} exit_status={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        exit_status,
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::ActivateBadArgs => {
                    if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                        let old_path = st.found_path.clone();
                        if st.commit_found_iface(
                            call.path.as_str(),
                            call.interface.as_str(),
                            DbusEndpointLearnSource::ActivateInvalidArgs,
                        ) {
                            wayland_log!(
                                "[WAYLAND][DBUS] endpoint-resolve source={} pid={} unique=:1.{} path={} iface={} old_path={}",
                                DbusEndpointLearnSource::ActivateInvalidArgs.as_str(),
                                pid,
                                unique,
                                st.found_path.as_str(),
                                st.found_iface.as_str(),
                                old_path.as_str()
                            );
                        }
                    }
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=activate_badargs pid={} unique=:1.{} req={} ok path={} iface={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::Ping => {
                    let promoted = if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                        let old_path = st.found_path.clone();
                        let changed = st.note_responsive_path(call.path.as_str());
                        if changed {
                            wayland_log!(
                                "[WAYLAND][DBUS] endpoint-promote source={} pid={} unique=:1.{} path={} old_path={} learned=1",
                                DbusEndpointLearnSource::Ping.as_str(),
                                pid,
                                unique,
                                st.found_path.as_str(),
                                old_path.as_str()
                            );
                        }
                        changed
                    } else {
                        false
                    };
                    let reprioritized = if promoted {
                        self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
                            pid,
                            DbusServerCallKind::Introspect,
                            call.path.as_str(),
                            reply_now_ms,
                        )
                        .saturating_add(self.dbus_mark_server_calls_stale_for_pid_kind_other_paths(
                            pid,
                            DbusServerCallKind::IntrospectProbe,
                            call.path.as_str(),
                            reply_now_ms,
                        ))
                        .saturating_add(
                            self.dbus_mark_activation_calls_stale_for_other_paths(
                                pid,
                                call.path.as_str(),
                                reply_now_ms,
                            ),
                        )
                    } else {
                        0
                    };
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=ping pid={} unique=:1.{} req={} ok path={} iface={} promoted={} reprioritized={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        promoted,
                        reprioritized,
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::ActionsList => {
                    let actions_raw =
                        dbus_message_body_string_array(message.body.as_slice()).unwrap_or_default();
                    let selected_all = dbus_select_action_candidates(
                        actions_raw.as_slice(),
                        DBUS_ACTIVATION_ACTION_MAX_CANDIDATES,
                    );
                    let selected = dbus_reply_window_open_action_candidates(selected_all);
                    let surface_no_xdg =
                        matched_surface_without_xdg_surface_candidate(self.clients.as_slice(), pid);
                    let mut promoted_gtk = false;
                    if let Some(st) = self.dbus_activation_state.get_mut(&pid) {
                        promoted_gtk = st.note_actions_list_reply(
                            selected.clone(),
                            stale != 0,
                            surface_no_xdg,
                        );
                    }
                    let first = selected.first().map(|s| s.as_str()).unwrap_or("");
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=actions_list pid={} unique=:1.{} req={} ok path={} iface={} raw={} selected={} first={} provenance=reply promoted_gtk={} surface_no_xdg={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        actions_raw.len(),
                        selected.len(),
                        first,
                        if promoted_gtk { 1 } else { 0 },
                        if surface_no_xdg { 1 } else { 0 },
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::ActionsListBadArgs => {
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=actions_list_badargs pid={} unique=:1.{} req={} ok path={} iface={} member={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        call.member.as_str(),
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::ActionsBadMethod => {
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=actions_badmethod pid={} unique=:1.{} req={} ok path={} iface={} member={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        call.member.as_str(),
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
                DbusServerCallKind::ActionTrigger => {
                    let no_xdg = self
                        .clients
                        .iter()
                        .filter(|client| client_matches_activation_pid(client, pid))
                        .all(|client| {
                            client.xdg_surfaces.is_empty() && client.toplevels.is_empty()
                        });
                    if let Some(client) = self.dbus_clients.get_mut(client_idx) {
                        if client.action_trace_pending()
                            && client.action_trace_serial == reply_serial
                        {
                            wayland_log!(
                                "[WAYLAND][DBUS] action-wire phase=reply_ok serial={} pid={} fd={} no_xdg={} surfaces={} xdg_surfaces={} toplevels={} window_ready={} rtt_ms={} stale={} stale_age_ms={}",
                                client.action_trace_serial,
                                client.action_trace_pid,
                                client.fd,
                                if no_xdg { 1 } else { 0 },
                                self.clients
                                    .iter()
                                    .filter(|wc| client_matches_activation_pid(wc, pid))
                                    .map(|wc| wc.surfaces.len())
                                    .sum::<usize>(),
                                self.clients
                                    .iter()
                                    .filter(|wc| client_matches_activation_pid(wc, pid))
                                    .map(|wc| wc.xdg_surfaces.len())
                                    .sum::<usize>(),
                                self.clients
                                    .iter()
                                    .filter(|wc| client_matches_activation_pid(wc, pid))
                                    .map(|wc| wc.toplevels.len())
                                    .sum::<usize>(),
                                if self
                                    .clients
                                    .iter()
                                    .any(|wc| client_matches_activation_pid(wc, pid)
                                        && client_window_progress(wc))
                                {
                                    1
                                } else {
                                    0
                                },
                                rtt_ms,
                                stale,
                                stale_age_ms
                            );
                            client.clear_action_trace();
                        }
                    }
                    wayland_log!(
                        "[WAYLAND][DBUS] srvreply kind=action_trigger pid={} unique=:1.{} req={} ok path={} iface={} member={} action={} rtt_ms={} stale={} stale_age_ms={}",
                        pid,
                        unique,
                        reply_serial,
                        call.path.as_str(),
                        call.interface.as_str(),
                        call.member.as_str(),
                        call.action_name.as_str(),
                        rtt_ms,
                        stale,
                        stale_age_ms
                    );
                }
            },
            _ => {}
        }
        true
    }

    fn should_accept_stale_server_call_reply(&self, call: &DbusServerCall) -> bool {
        let Some(st) = self.dbus_activation_state.get(&call.target_pid) else {
            return false;
        };
        match call.kind {
            DbusServerCallKind::Introspect | DbusServerCallKind::IntrospectProbe => {
                DbusActivationState::is_responsive_activation_path(call.path.as_str())
                    && (st.should_resolve_endpoint_from_introspect_path(call.path.as_str())
                        || st.found_path.as_str() == call.path.as_str()
                        || st.pending_probe_path.as_str() == call.path.as_str())
            }
            DbusServerCallKind::Ping => {
                DbusActivationState::is_responsive_activation_path(call.path.as_str())
                    && (st.found_path.is_empty()
                        || st.found_path.as_str() == call.path.as_str()
                        || st.pending_ping_path.as_str() == call.path.as_str()
                        || st.pending_probe_path.as_str() == call.path.as_str())
            }
            DbusServerCallKind::ActionsList
            | DbusServerCallKind::ActionsListBadArgs
            | DbusServerCallKind::ActionsBadMethod => {
                if st.post_surface_action_handoff_active() {
                    return false;
                }
                !call.path.is_empty()
                    && st.found_path.as_str() == call.path.as_str()
                    && st.actions_list_iface.as_str() == call.interface.as_str()
            }
            _ => false,
        }
    }

    fn auto_activate_dbus_hello_clients_if_needed(&mut self, now_ms: u64) {
        let expected = String::from(self.expected_app_id_label());
        if expected.is_empty() {
            return;
        }
        let derived_path = if expected.is_empty() {
            String::new()
        } else {
            dbus_object_path_from_bus_name(expected.as_str())
        };

        // Best-effort activation for runtimes that connect to DBus first and only create their
        // Wayland toplevel after they receive an Activate call (common for DBus-activatable
        // GApplication/GTK stacks).
        for idx in 0..self.dbus_clients.len() {
            if self.dbus_clients[idx].bootstrap_completed {
                continue;
            }
            let (hello_done, hello_done_ms, pid, unique_id) = {
                let client = &self.dbus_clients[idx];
                (
                    client.hello_done,
                    client.hello_done_ms,
                    client.peer_pid,
                    client.unique_id,
                )
            };
            if !hello_done || pid == 0 {
                continue;
            }
            let no_dbus_orphan_pending = self
                .dbus_activation_state
                .get(&pid)
                .map(DbusActivationState::no_dbus_orphan_pending)
                .unwrap_or(false);
            if now_ms != 0
                && hello_done_ms != 0
                && now_ms.saturating_sub(hello_done_ms) < dbus_activation_hello_settle_ms()
                && !no_dbus_orphan_pending
            {
                continue;
            }
            if !self.dbus_clients[idx].sendq.is_empty() {
                continue;
            }
            // Prefer runtime app processes, but keep driving the DBus peer if it owns
            // the expected well-known name. Runtime hint churn can otherwise suppress
            // activation exactly when Hello just completed.
            let owns_expected_name =
                self.lookup_name_owner_unique_id(expected.as_str()) == Some(unique_id);
            let runtime_churn_candidate =
                self.should_keep_activation_pid_despite_runtime_churn(pid);
            let runtime_pid = self.is_runtime_pid(pid);
            let no_wayland_clients_yet = self.clients.is_empty();
            let wayland_stall_candidate =
                self.has_wayland_commit_without_toplevel_stall(pid, now_ms);
            if self
                .should_defer_hello_auto_activation_without_explicit_hint(pid, owns_expected_name)
            {
                wayland_log!(
                    "[WAYLAND][DBUS][SKIP_HELLO_AUTO_ACTIVATE] pid={} unique=:1.{} expected={} owns_expected={} runtime_pid={} expected_seq={} wayland_clients={}",
                    pid,
                    unique_id,
                    expected.as_str(),
                    if owns_expected_name { 1 } else { 0 },
                    if runtime_pid { 1 } else { 0 },
                    self.expected_app_id_seq,
                    self.clients.len()
                );
                continue;
            }
            if !runtime_pid
                && self.runtime_count != 0
                && !owns_expected_name
                && !runtime_churn_candidate
                && !no_wayland_clients_yet
                && !wayland_stall_candidate
            {
                wayland_log!(
                    "[WAYLAND][DBUS][SKIP_ACTIVATE_FILTER] source=hello pid={} unique=:1.{} expected={} owns_expected={} runtime_pid={} churn={} no_wayland={} stalled_wayland={}",
                    pid,
                    unique_id,
                    expected.as_str(),
                    if owns_expected_name { 1 } else { 0 },
                    if runtime_pid { 1 } else { 0 },
                    if runtime_churn_candidate { 1 } else { 0 },
                    if no_wayland_clients_yet { 1 } else { 0 },
                    if wayland_stall_candidate { 1 } else { 0 }
                );
                continue;
            }
            // If the process already opened Wayland, keep activating until it creates a window.
            if let Some(wc) = self.clients.iter().find(|c| c.peer_pid == pid) {
                if client_window_progress(wc) {
                    self.dbus_activation_state.remove(&pid);
                    continue;
                }
            }
            // Keep the post-Hello settle gate short to avoid immediate introspect/ping/activate
            // bursts, while still converging quickly for activatable runtimes.

            let mut st = self
                .dbus_activation_state
                .get(&pid)
                .cloned()
                .unwrap_or_default();
            let _ = st.clear_invalid_responsive_path();
            if st.clear_no_dbus_orphan() {
                st.next_try_ms = 0;
                wayland_log!(
                    "[WAYLAND][DBUS] kick-activate-resume reason=dbus_peer pid={} expected={} unique=:1.{} now_ms={}",
                    pid,
                    expected.as_str(),
                    unique_id,
                    now_ms
                );
            }
            if st.first_seen_ms == 0 {
                st.first_seen_ms = now_ms;
            }
            let provisional_surface_only_candidate =
                matched_provisional_surface_only_candidate(self.clients.as_slice(), pid);
            let provisional_surface_xdg_bound =
                matched_provisional_surface_only_candidate_with_xdg_bind(
                    self.clients.as_slice(),
                    pid,
                );
            let provisional_surface_without_xdg_bind =
                provisional_surface_only_candidate && !provisional_surface_xdg_bound;
            let surface_without_xdg_surface =
                matched_surface_without_xdg_surface_candidate(self.clients.as_slice(), pid);
            let surface_no_xdg_xdg_bind_pending =
                matched_surface_no_xdg_xdg_bind_pending_candidate(self.clients.as_slice(), pid);
            let xdg_bind_pending = matched_xdg_bind_pending_candidate(self.clients.as_slice(), pid);
            let registry_bound_pre_surface_dbus_single_flight =
                matched_registry_bound_pre_surface_dbus_single_flight_candidate(
                    self.clients.as_slice(),
                    pid,
                );
            let pre_xdg_bind_registry_handoff_quiet =
                matched_pre_xdg_bind_registry_handoff_candidate(self.clients.as_slice(), pid);
            let non_unique_primary_app_fail_open_ready = non_unique_primary_gtk_app_fail_open_ready(
                expected.as_str(),
                derived_path.as_str(),
                &st,
                self.clients.as_slice(),
                pid,
            );
            let provisional_surface_reply_contract_gap = provisional_surface_only_candidate
                && !st.actions_from_reply
                && !st.reply_contract_fallback_action_dispatch_ready_for_surface_candidate(
                    surface_without_xdg_surface,
                );
            if provisional_surface_reply_contract_gap {
                let quiet_deadline_ms = provisional_surface_only_retry_deadline_ms(
                    self.clients.as_slice(),
                    pid,
                    DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_QUIET_MS,
                );
                let _ =
                    st.rearm_provisional_surface_reply_contract_rekick(now_ms, quiet_deadline_ms);
            }
            if st.next_try_ms != 0 && now_ms != 0 && now_ms < st.next_try_ms {
                self.dbus_activation_state.insert(pid, st);
                continue;
            }
            let stuck_break_intro_ms =
                st.stuck_break_ms_for_call_kind(DbusServerCallKind::Introspect);
            let stuck_break_intro_probe_ms =
                if !st.found_path.is_empty() && st.found_iface.is_empty() {
                    min(
                        stuck_break_intro_ms,
                        DBUS_ACTIVATION_RESPONSIVE_INTROSPECT_STALE_MS,
                    )
                } else {
                    stuck_break_intro_ms
                };
            let stuck_break_activate_ms =
                st.stuck_break_ms_for_call_kind(DbusServerCallKind::Activate);
            let stuck_break_ping_ms = st.stuck_break_ms_for_call_kind(DbusServerCallKind::Ping);
            let stuck_break_action_ms =
                st.stuck_break_ms_for_call_kind(DbusServerCallKind::ActionsList);
            let no_client_wayland_connect_pending = !self
                .clients
                .iter()
                .any(|client| client_matches_activation_pid(client, pid))
                && st.actions_probe_ready();
            let post_xdg_bound_surface_role_pending_for_backpressure = surface_without_xdg_surface
                && !provisional_surface_without_xdg_bind
                && matched_xdg_bound_surface_role_pending_candidate(self.clients.as_slice(), pid);
            let post_surface_action_handoff_progress_pending = provisional_surface_without_xdg_bind
                && st.post_surface_action_handoff_progress_pending(now_ms);
            let session_manager_bootstrap_settled = st.session_manager_get_name_owner_ms != 0;
            let relaxed_actions_list_stale_ms = if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
                stuck_break_action_ms
            } else {
                dbus_relaxed_actions_list_stale_ms(
                    stuck_break_action_ms,
                    post_xdg_bound_surface_role_pending_for_backpressure,
                    provisional_surface_only_candidate,
                    provisional_surface_reply_contract_gap,
                    provisional_surface_without_xdg_bind,
                    no_client_wayland_connect_pending,
                )
            };
            let relaxed_activate_stale_ms = if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
                stuck_break_activate_ms
            } else {
                dbus_relaxed_activate_stale_ms(
                    stuck_break_activate_ms,
                    provisional_surface_only_candidate,
                    provisional_surface_without_xdg_bind,
                    no_client_wayland_connect_pending,
                )
            };
            let command_line_stale_ms = if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
                stuck_break_activate_ms
            } else {
                dbus_command_line_stale_ms(stuck_break_activate_ms, !st.has_resolved_endpoint())
            };

            let dropped_intro = self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::Introspect,
                now_ms,
                stuck_break_intro_ms,
            ) + self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::IntrospectProbe,
                now_ms,
                stuck_break_intro_probe_ms,
            );
            let mut dropped_activate = self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::Activate,
                now_ms,
                relaxed_activate_stale_ms,
            );
            let mut dropped_command_line = self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::CommandLine,
                now_ms,
                command_line_stale_ms,
            );
            let dropped_ping = self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::Ping,
                now_ms,
                stuck_break_ping_ms,
            );
            let mut dropped_action_list = self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::ActionsList,
                now_ms,
                relaxed_actions_list_stale_ms,
            ) + self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::ActionsListBadArgs,
                now_ms,
                relaxed_actions_list_stale_ms,
            ) + self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::ActionsBadMethod,
                now_ms,
                relaxed_actions_list_stale_ms,
            ) + self.dbus_drop_stuck_server_calls_for_pid_kind(
                pid,
                DbusServerCallKind::ActivateBadArgs,
                now_ms,
                relaxed_actions_list_stale_ms,
            );
            let mut dropped_action_trigger = if post_surface_action_handoff_progress_pending {
                0
            } else {
                self.dbus_drop_stuck_server_calls_for_pid_kind(
                    pid,
                    DbusServerCallKind::ActionTrigger,
                    now_ms,
                    if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
                        stuck_break_action_ms
                    } else {
                        dbus_relaxed_action_trigger_stale_ms(
                            stuck_break_action_ms,
                            provisional_surface_reply_contract_gap,
                            no_client_wayland_connect_pending,
                            provisional_surface_without_xdg_bind,
                            session_manager_bootstrap_settled,
                        )
                    },
                )
            };
            let (
                fail_open_dropped_activate,
                fail_open_dropped_command_line,
                fail_open_dropped_action_list,
                fail_open_dropped_action_trigger,
            ) = if non_unique_primary_app_fail_open_ready {
                let fail_open_keep_path = if st.found_path.is_empty() {
                    derived_path.as_str()
                } else {
                    st.found_path.as_str()
                };
                let preserve_actions_list_reply_contract = surface_without_xdg_surface
                    && st.actions_reply_contract_pending()
                    && !st.actions_from_reply;
                self.dbus_fail_open_app_level_activation_calls(
                    pid,
                    fail_open_keep_path,
                    now_ms,
                    DBUS_ACTIVATION_RELAXED_ACTIVATE_STALE_MS,
                    preserve_actions_list_reply_contract,
                )
            } else {
                (0, 0, 0, 0)
            };
            dropped_activate = dropped_activate.saturating_add(fail_open_dropped_activate);
            dropped_command_line =
                dropped_command_line.saturating_add(fail_open_dropped_command_line);
            dropped_action_list = dropped_action_list.saturating_add(fail_open_dropped_action_list);
            dropped_action_trigger =
                dropped_action_trigger.saturating_add(fail_open_dropped_action_trigger);
            let non_unique_primary_app_fail_open_quiet = provisional_surface_without_xdg_bind
                && (fail_open_dropped_activate
                    .saturating_add(fail_open_dropped_command_line)
                    .saturating_add(fail_open_dropped_action_list)
                    .saturating_add(fail_open_dropped_action_trigger)
                    != 0);
            let dropped_action = dropped_action_list.saturating_add(dropped_action_trigger);
            if dropped_intro != 0 {
                st.bump_stuck_backoff_for_call_kind(DbusServerCallKind::Introspect);
            }
            if dropped_activate != 0 {
                st.handle_activate_stuck_drop_backoff();
            }
            if dropped_command_line != 0 {
                st.handle_activate_stuck_drop_backoff();
                st.note_command_line_stale_drop();
                wayland_log!(
                    "[WAYLAND][DBUS] command-line-reply-missing pid={} unique=:1.{} expected={} path={} callback_seen={} stale_drops={} sender={}",
                    pid,
                    unique_id,
                    expected.as_str(),
                    if st.found_path.is_empty() {
                        derived_path.as_str()
                    } else {
                        st.found_path.as_str()
                    },
                    if st.command_line_private_callback_ms != 0 {
                        1
                    } else {
                        0
                    },
                    st.command_line_stale_drop_count,
                    DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME
                );
            }
            if dropped_ping != 0 {
                st.bump_stuck_backoff_for_call_kind(DbusServerCallKind::Ping);
            }
            if dropped_action_list != 0 && dropped_action_trigger != 0 {
                st.reopen_actions_list_discovery();
            }
            let keep_reply_probe_action_idx = dropped_action_trigger != 0
                && st.action_reply_probe_sent
                && should_keep_reply_probe_action_idx_after_stuck_drop(
                    self.clients.as_slice(),
                    pid,
                );
            let keep_pre_surface_reply_probe_latch = dropped_action_trigger != 0
                && st.action_reply_probe_sent
                && matched_pre_surface_client_without_window_progress(self.clients.as_slice(), pid)
                && pre_surface_wayland_handshake_grace_pending(
                    self.clients.as_slice(),
                    pid,
                    now_ms,
                );
            if dropped_action_trigger != 0 {
                st.handle_action_trigger_stuck_drop_backoff(
                    keep_reply_probe_action_idx,
                    keep_pre_surface_reply_probe_latch,
                );
                if non_unique_primary_app_fail_open_quiet && now_ms != 0 {
                    let _ = st.note_post_surface_action_handoff_progress(now_ms);
                    st.next_action_ms =
                        now_ms.saturating_add(DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS);
                }
            } else if dropped_action_list != 0 {
                st.handle_actions_list_stuck_drop_backoff();
            }
            let command_line_stale_fallback_quiet = dropped_command_line != 0;
            let (stuck_intro_ms, stuck_activate_ms, stuck_ping_ms, stuck_action_ms) =
                st.max_stuck_break_ms_tuple();
            if let Some(saved) = self.dbus_activation_state.get(&pid) {
                st.last_stuck_diag_ms = st.last_stuck_diag_ms.max(saved.last_stuck_diag_ms);
            }
            let inflight_intro =
                self.dbus_server_inflight_for_pid_kind(pid, DbusServerCallKind::Introspect)
                    .saturating_add(self.dbus_server_inflight_for_pid_kind(
                        pid,
                        DbusServerCallKind::IntrospectProbe,
                    ));
            let inflight_activate =
                self.dbus_server_inflight_for_pid_kind(pid, DbusServerCallKind::Activate);
            let inflight_command_line =
                self.dbus_server_inflight_for_pid_kind(pid, DbusServerCallKind::CommandLine);
            let inflight_ping =
                self.dbus_server_inflight_for_pid_kind(pid, DbusServerCallKind::Ping);
            let inflight_actions_list =
                self.dbus_server_inflight_for_pid_kind(pid, DbusServerCallKind::ActionsList);
            let inflight_action_trigger =
                self.dbus_server_inflight_for_pid_kind(pid, DbusServerCallKind::ActionTrigger);
            let surface_no_xdg_command_line_sender_recovery_ready =
                surface_no_xdg_sender_recovery_ready(
                    provisional_surface_without_xdg_bind,
                    dropped_command_line != 0 || st.command_line_stale_drop_count != 0,
                    inflight_command_line,
                );
            let surface_no_xdg_activate_sender_recovery_ready =
                surface_no_xdg_sender_recovery_ready(
                    provisional_surface_without_xdg_bind,
                    dropped_activate != 0,
                    inflight_activate,
                );
            let surface_no_xdg_actions_list_sender_recovery_ready =
                surface_no_xdg_sender_recovery_ready(
                    provisional_surface_without_xdg_bind,
                    dropped_action_list != 0 || st.actions_list_stale_drop_count != 0,
                    inflight_actions_list,
                );
            let inflight_activate_block =
                DBUS_ACTIVATION_STRICT_REPLY_TRACKING && inflight_activate > 0;
            let oldest_intro_ms = max(
                self.dbus_server_oldest_age_for_pid_kind(
                    pid,
                    DbusServerCallKind::Introspect,
                    now_ms,
                ),
                self.dbus_server_oldest_age_for_pid_kind(
                    pid,
                    DbusServerCallKind::IntrospectProbe,
                    now_ms,
                ),
            );
            let oldest_activate_ms =
                self.dbus_server_oldest_age_for_pid_kind(pid, DbusServerCallKind::Activate, now_ms);
            let oldest_command_line_ms = self.dbus_server_oldest_age_for_pid_kind(
                pid,
                DbusServerCallKind::CommandLine,
                now_ms,
            );
            let oldest_ping_ms =
                self.dbus_server_oldest_age_for_pid_kind(pid, DbusServerCallKind::Ping, now_ms);
            let oldest_actions_list_ms = self.dbus_server_oldest_age_for_pid_kind(
                pid,
                DbusServerCallKind::ActionsList,
                now_ms,
            );
            let oldest_action_trigger_ms = self.dbus_server_oldest_age_for_pid_kind(
                pid,
                DbusServerCallKind::ActionTrigger,
                now_ms,
            );
            let inflight_diag_activate =
                inflight_activate > 0 && oldest_activate_ms >= DBUS_STUCK_DIAG_AFTER_MS;
            let inflight_diag_actions =
                inflight_actions_list > 0 && oldest_actions_list_ms >= DBUS_STUCK_DIAG_AFTER_MS;
            if (inflight_diag_activate || inflight_diag_actions)
                && self.should_emit_dbus_stuck_diag(pid, now_ms)
            {
                let kind = if inflight_diag_activate && inflight_diag_actions {
                    "activate+actions_list"
                } else if inflight_diag_activate {
                    "activate"
                } else {
                    "actions_list"
                };
                self.log_dbus_stuck_process_diag(pid, "dbus_inflight_long", kind, now_ms);
                st.last_stuck_diag_ms = now_ms;
            }

            let mut own_ok = self.lookup_name_owner_unique_id(expected.as_str()) == Some(unique_id);
            let owned_before_activation_grant = own_ok;
            if !own_ok && DBUS_GRANT_EXPECTED_NAME_ON_ACTIVATION && !expected.is_empty() {
                own_ok = self.ensure_dbus_name_owned_by_unique_id(expected.as_str(), unique_id);
            }
            if own_ok && DBUS_GRANT_EXPECTED_NAME_ON_ACTIVATION && !expected.is_empty() {
                let activation_grant_established_owner = !owned_before_activation_grant && own_ok;
                let seed_expected_path_candidate = activation_grant_established_owner
                    || st.expected_gtk_activation_path_seed_needed(derived_path.as_str());
                let post_xdg_bound_preserve_endpoint_seed = surface_without_xdg_surface
                    && !provisional_surface_without_xdg_bind
                    && st.has_resolved_endpoint()
                    && st.found_path.as_str() == derived_path.as_str();
                let seed_expected_path =
                    seed_expected_path_candidate && !post_xdg_bound_preserve_endpoint_seed;
                if seed_expected_path_candidate && post_xdg_bound_preserve_endpoint_seed {
                    wayland_log!(
                        "[WAYLAND][DBUS] expected_app_id seed_preserve_endpoint_after_xdg_bind app_id={} peer_pid={} unique=:1.{} path={} iface={}",
                        expected.as_str(),
                        pid,
                        unique_id,
                        st.found_path.as_str(),
                        st.found_iface.as_str()
                    );
                }
                let seeded_expected_path = seed_expected_path
                    && st.seed_expected_gtk_activation_path(derived_path.as_str());
                let stale_other_paths = if seeded_expected_path {
                    self.dbus_mark_activation_calls_stale_for_other_paths(
                        pid,
                        derived_path.as_str(),
                        now_ms,
                    )
                } else {
                    0
                };
                if seeded_expected_path || stale_other_paths != 0 {
                    wayland_log!(
                        "[WAYLAND][DBUS] expected_app_id seeded_on_activation app_id={} peer_pid={} unique=:1.{} path={} actions_list_iface={} actions_activate_iface={} stale_other_paths={}",
                        expected.as_str(),
                        pid,
                        unique_id,
                        st.found_path.as_str(),
                        st.actions_list_iface.as_str(),
                        st.actions_activate_iface.as_str(),
                        stale_other_paths
                    );
                }
            }

            let dest_unique = self.dbus_clients[idx].unique_name();
            let pre_endpoint_command_line_first_flight_context = ExpectedGtkCommandLineContext {
                expected: expected.as_str(),
                derived_path: derived_path.as_str(),
                has_hello_done_dbus_peer: self.dbus_clients[idx].hello_done,
                has_destination: own_ok || !dest_unique.is_empty(),
                st: &st,
            };
            let command_line_inflight = DbusCommandLineInflight {
                inflight_command_line,
                inflight_intro,
                inflight_ping,
            };
            let pre_endpoint_command_line_first_flight_ready =
                expected_gtk_initial_command_line_ready(
                    &pre_endpoint_command_line_first_flight_context,
                    command_line_inflight,
                );

            // Use desktop-startup-id in platform_data for application activation compatibility.
            let startup_id = alloc::format!("_TIME {}", now_ms);
            let platform_data =
                dbus_body_dict_sv_string(&[("desktop-startup-id", startup_id.as_str())]);

            let has_matching_wayland_client = self
                .clients
                .iter()
                .any(|client| client_matches_activation_pid(client, pid));
            let surface_only_no_window_phase = self.clients.iter().any(|client| {
                client_matches_activation_pid(client, pid)
                    && !client_window_progress(client)
                    && !client.surfaces.is_empty()
                    && client.xdg_surfaces.is_empty()
                    && client.toplevels.is_empty()
            });
            let pre_window_surface_only_stall = self.clients.iter().any(|client| {
                client_matches_activation_pid(client, pid)
                    && !client_surface_only_helper_candidate(client)
                    && client_pre_window_surface_only_substate(client)
            });
            let clamp_post_hello_pre_surface_probe_pressure =
                should_clamp_post_hello_pre_surface_probe_pressure(
                    self.dbus_clients[idx].hello_done,
                    has_matching_wayland_client,
                    st.found_iface.as_str(),
                );
            let matched_pre_surface_without_first_bind =
                matched_pre_surface_client_without_first_bind(self.clients.as_slice(), pid);
            let matched_pre_surface_post_registry_roundtrip_without_first_bind =
                matched_pre_surface_client_post_registry_roundtrip_without_first_bind(
                    self.clients.as_slice(),
                    pid,
                );
            let pre_surface_handshake_grace_pending =
                pre_surface_wayland_handshake_grace_pending(self.clients.as_slice(), pid, now_ms);
            // After get_registry/sync completes, keep DBus pressure at plain Activate only
            // until the first wl_registry.bind lands. Re-entering follow-up probes here can
            // prevent the wl_compositor/xdg_wm_base bind burst from ever happening.
            let post_registry_pre_bind_activate_only_quiet =
                hold_pre_window_progress_target_during_post_registry_pre_bind(
                    self.clients.as_slice(),
                    pid,
                    now_ms,
                );
            // Once ActionTrigger has landed on a bare wl_surface without xdg shell bind,
            // stop reissuing discovery probes and let the app-side SessionManager bootstrap
            // drain on its own. Overlapping Activate/Actions.List/Ping traffic here made the
            // downstream handoff nondeterministic in live runs.
            let post_action_surface_bootstrap_pending =
                matched_post_action_surface_only_candidate_without_xdg_bind(
                    self.clients.as_slice(),
                    &self.dbus_server_calls,
                    pid,
                );

            let prioritize_surface_only_found_path_unresolved_introspect =
                should_prioritize_surface_only_found_path_unresolved_introspect(
                    has_matching_wayland_client,
                    surface_only_no_window_phase,
                    &st,
                );
            let suppress_provisional_surface_only_endpoint_probe =
                provisional_surface_only_candidate
                    && !prioritize_surface_only_found_path_unresolved_introspect
                    && (st.activate_started
                        || !st.found_path.is_empty()
                        || !st.actions.is_empty()
                        || inflight_intro != 0
                        || inflight_activate != 0
                        || inflight_ping != 0
                        || inflight_actions_list != 0
                        || inflight_action_trigger != 0);
            let xdg_bind_pending_pre_surface = xdg_bind_pending && !surface_no_xdg_xdg_bind_pending;
            let suppress_xdg_bind_pending_surface_probe_pressure = surface_no_xdg_xdg_bind_pending;
            let allow_xdg_bind_pending_surface_endpoint_probe = surface_no_xdg_xdg_bind_pending
                && (st.found_path.is_empty() || st.found_iface.is_empty())
                && (st.command_line_stale_drop_count != 0
                    || dropped_command_line != 0
                    || dropped_activate != 0)
                && inflight_command_line == 0
                && inflight_activate == 0
                && inflight_actions_list == 0
                && inflight_action_trigger == 0;
            let suppress_xdg_bind_pending_fallback_pressure = xdg_bind_pending;
            let suppress_xdg_bind_pending_action_trigger =
                suppress_xdg_bind_pending_fallback_pressure;
            let xdg_surface_role_pending = surface_without_xdg_surface;
            let post_xdg_bound_surface_role_pending =
                xdg_surface_role_pending && post_xdg_bound_surface_role_pending_for_backpressure;
            let xdg_bound_surface_role_pending_actions_list_probe =
                DbusActivationState::xdg_bound_surface_role_pending_actions_list_probe_ready(
                    post_xdg_bound_surface_role_pending,
                    &st,
                );
            let xdg_surface_role_pending_non_cmdline_quiet = post_xdg_bound_surface_role_pending;

            // Introspection-driven discovery and liveness probe:
            // - Before found_path/found_iface: walk candidate paths.
            // - After found_* and while Activate is inflight: keep probing Introspect to verify dispatch.
            let mut intro_sent = 0usize;
            if dbus_activation_introspect_discovery()
                && !non_unique_primary_app_fail_open_quiet
                && !pre_endpoint_command_line_first_flight_ready
                && !post_action_surface_bootstrap_pending
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && !registry_bound_pre_surface_dbus_single_flight
                && !xdg_surface_role_pending_non_cmdline_quiet
                && (!suppress_provisional_surface_only_endpoint_probe
                    || allow_xdg_bind_pending_surface_endpoint_probe)
                && (!suppress_xdg_bind_pending_surface_probe_pressure
                    || allow_xdg_bind_pending_surface_endpoint_probe)
                && inflight_intro < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
            {
                if st.found_path.is_empty() || st.found_iface.is_empty() {
                    st.ensure_probe_inited(derived_path.as_str());
                    let base_candidates = [
                        derived_path.as_str(),
                        DBUS_APP_ACTIVATE_PATH_GTK,
                        DBUS_APP_ACTIVATE_PATH_FDO,
                        "/",
                        "/org",
                    ];
                    let base_idx = (st.probe_round as usize) % base_candidates.len();
                    st.probe_round = st.probe_round.wrapping_add(1);
                    let base_path = base_candidates[base_idx];

                    let mut probe_budget =
                        if prioritize_surface_only_found_path_unresolved_introspect
                            || clamp_post_hello_pre_surface_probe_pressure
                        {
                            1
                        } else {
                            DBUS_ACTIVATION_PROBE_PER_TICK
                        };
                    if probe_budget > 0
                        && inflight_intro.saturating_add(intro_sent)
                            < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                    {
                        let priority_path =
                            if prioritize_surface_only_found_path_unresolved_introspect
                                && inflight_intro == 0
                            {
                                Some(st.found_path.clone())
                            } else {
                                st.priority_introspect_path()
                            };
                        if let Some(priority_path) = priority_path {
                            let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                                client_idx: idx,
                                wire: DbusMethodCallWire {
                                    destination: dest_unique.as_str(),
                                    path: priority_path.as_str(),
                                    interface: "org.freedesktop.DBus.Introspectable",
                                    member: "Introspect",
                                    signature: None,
                                    body: &[],
                                    flags: 0,
                                    sender_override: None,
                                },
                                kind: DbusServerCallKind::IntrospectProbe,
                                now_ms,
                                target_pid: pid,
                                target_unique_id: unique_id,
                            });
                            if serial != 0 {
                                intro_sent = intro_sent.saturating_add(1);
                                probe_budget = probe_budget.saturating_sub(1);
                            }
                        }
                    }
                    if !prioritize_surface_only_found_path_unresolved_introspect {
                        while probe_budget > 0
                            && inflight_intro.saturating_add(intro_sent)
                                < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                        {
                            let Some(probe_path) = st.probe_queue.pop_front() else {
                                break;
                            };
                            let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                                client_idx: idx,
                                wire: DbusMethodCallWire {
                                    destination: dest_unique.as_str(),
                                    path: probe_path.as_str(),
                                    interface: "org.freedesktop.DBus.Introspectable",
                                    member: "Introspect",
                                    signature: None,
                                    body: &[],
                                    flags: 0,
                                    sender_override: None,
                                },
                                kind: DbusServerCallKind::Introspect,
                                now_ms,
                                target_pid: pid,
                                target_unique_id: unique_id,
                            });
                            if serial != 0 {
                                intro_sent = intro_sent.saturating_add(1);
                            }
                            probe_budget = probe_budget.saturating_sub(1);
                        }
                        if probe_budget > 0
                            && inflight_intro.saturating_add(intro_sent)
                                < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                        {
                            let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                                client_idx: idx,
                                wire: DbusMethodCallWire {
                                    destination: dest_unique.as_str(),
                                    path: base_path,
                                    interface: "org.freedesktop.DBus.Introspectable",
                                    member: "Introspect",
                                    signature: None,
                                    body: &[],
                                    flags: 0,
                                    sender_override: None,
                                },
                                kind: DbusServerCallKind::Introspect,
                                now_ms,
                                target_pid: pid,
                                target_unique_id: unique_id,
                            });
                            if serial != 0 {
                                intro_sent = intro_sent.saturating_add(1);
                            }
                        }
                    }
                } else if inflight_activate != 0
                    && (st.next_probe_ms == 0 || now_ms == 0 || now_ms >= st.next_probe_ms)
                {
                    let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                        client_idx: idx,
                        wire: DbusMethodCallWire {
                            destination: dest_unique.as_str(),
                            path: st.found_path.as_str(),
                            interface: "org.freedesktop.DBus.Introspectable",
                            member: "Introspect",
                            signature: None,
                            body: &[],
                            flags: 0,
                            sender_override: None,
                        },
                        kind: DbusServerCallKind::IntrospectProbe,
                        now_ms,
                        target_pid: pid,
                        target_unique_id: unique_id,
                    });
                    if serial != 0 && now_ms != 0 {
                        st.next_probe_ms =
                            now_ms.saturating_add(DBUS_ACTIVATION_FOUND_PROBE_INTERVAL_MS);
                    }
                }
            }

            let pre_window_attach_retry_stall = !has_matching_wayland_client
                && (inflight_action_trigger != 0
                    || oldest_action_trigger_ms != 0
                    || !st.actions.is_empty()
                    || st.next_action_idx != 0
                    || dropped_activate != 0
                    || dropped_action != 0);
            let pre_window_progress_stall = self.clients.iter().any(|client| {
                client_matches_activation_pid(client, pid)
                    && !client_window_progress(client)
                    && !client_surface_only_helper_candidate(client)
                    && !client_surface_only_provisional_helper_candidate(client)
                    && (!client.surfaces.is_empty()
                        || !client.xdg_surfaces.is_empty()
                        || !client.toplevels.is_empty())
            });
            let activate_retry_stall = pre_window_progress_stall || pre_window_attach_retry_stall;

            // Select activation targets.
            let mut targets: Vec<(String, String)> = Vec::new();
            let relax_found_endpoint = if DBUS_ACTIVATION_REQUIRE_FOUND_ENDPOINT {
                if now_ms != 0 && st.first_seen_ms != 0 {
                    now_ms.saturating_sub(st.first_seen_ms)
                        >= DBUS_ACTIVATION_REQUIRE_FOUND_ENDPOINT_RELAX_AFTER_MS
                } else {
                    st.tries >= DBUS_ACTIVATION_FALLBACK_ACTIVATE_AFTER_TRIES
                }
            } else {
                true
            };
            let allow_unresolved_activate_after_actions_list_stall =
                dbus_pre_activate_actions_list_stall_unblocks_activate(
                    oldest_actions_list_ms,
                    inflight_actions_list,
                    &st,
                );
            let allow_unresolved_activate_after_responsive_path_stall =
                allow_unresolved_activate_after_responsive_path_stall(
                    surface_only_no_window_phase,
                    oldest_intro_ms,
                    &st,
                );
            let session_manager_bootstrap_pending =
                matched_prewindow_session_manager_bootstrap_pending(
                    self.clients.as_slice(),
                    &self.dbus_server_calls,
                    &st,
                    pid,
                    now_ms,
                );
            let hold_session_manager_bootstrap_dispatch =
                session_manager_bootstrap_pending && st.has_resolved_endpoint();
            let hold_activate_for_resolution = (st.holds_activate_until_endpoint_resolved()
                && !allow_unresolved_activate_after_actions_list_stall
                && !allow_unresolved_activate_after_responsive_path_stall)
                || hold_session_manager_bootstrap_dispatch;
            let hold_actions_for_resolution = st
                .holds_actions_until_endpoint_resolved(derived_path.as_str())
                || hold_session_manager_bootstrap_dispatch;
            if relax_found_endpoint && !st.activate_started {
                st.activate_started = true;
                // Keep first activation deterministic: try derived app-id path first.
                // Randomized first target can hit legacy fixed paths and delay first window.
                st.activate_round = 0;
                st.activate_dest_round = 0;
            } else if !relax_found_endpoint {
                st.activate_started = false;
            }
            let unresolved_expected_gtk_derived_only = !expected.is_empty()
                && !st.has_resolved_endpoint()
                && expected_gtk_style_activation_target(
                    expected.as_str(),
                    derived_path.as_str(),
                    st.found_path.as_str(),
                );
            if st.has_resolved_endpoint() {
                // Once introspection resolved a concrete endpoint, keep activating only that
                // path/iface pair until the current-endpoint error handling invalidates it.
                // Before the first Wayland attach/window evidence, keep the alternate activate
                // iface live as well so ActionTrigger follow-ups do not pin us to a single
                // signature too early.
                targets.push((st.found_path.clone(), st.found_iface.clone()));
                if activate_retry_stall {
                    if let Some(alt_iface) =
                        alternate_activate_iface_candidate(st.found_iface.as_str())
                    {
                        targets.push((st.found_path.clone(), String::from(alt_iface)));
                    }
                }
            } else if relax_found_endpoint && !st.found_path.is_empty() {
                // Ping can prove the object path is live before Introspect resolves the iface.
                // Keep Activate moving on the same responsive path with the known GTK/FDO iface
                // candidates instead of dropping to act_sent=0 until introspection catches up.
                if unresolved_expected_gtk_derived_only {
                    targets.push((
                        derived_path.clone(),
                        String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
                    ));
                    targets.push((
                        derived_path.clone(),
                        String::from(DBUS_APP_ACTIVATE_IFACE_GTK),
                    ));
                } else {
                    targets.extend(
                        unresolved_responsive_path_activate_targets(st.found_path.as_str())
                            .into_iter()
                            .map(|(path, iface)| (String::from(path), String::from(iface))),
                    );
                }
            } else if relax_found_endpoint && !hold_activate_for_resolution {
                if expected.is_empty() {
                    targets.push((
                        String::from(DBUS_APP_ACTIVATE_PATH_GTK_ANON),
                        String::from(DBUS_APP_ACTIVATE_IFACE_GTK),
                    ));
                    targets.push((
                        String::from(DBUS_APP_ACTIVATE_PATH_FDO_ANON),
                        String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
                    ));
                    targets.push((
                        String::from(DBUS_APP_ACTIVATE_PATH_FDO),
                        String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
                    ));
                    targets.push((
                        String::from(DBUS_APP_ACTIVATE_PATH_GTK),
                        String::from(DBUS_APP_ACTIVATE_IFACE_GTK),
                    ));
                } else {
                    targets.push((
                        derived_path.clone(),
                        String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
                    ));
                    targets.push((
                        derived_path.clone(),
                        String::from(DBUS_APP_ACTIVATE_IFACE_GTK),
                    ));
                    if !unresolved_expected_gtk_derived_only {
                        targets.push((
                            String::from(DBUS_APP_ACTIVATE_PATH_FDO),
                            String::from(DBUS_APP_ACTIVATE_IFACE_FDO),
                        ));
                        targets.push((
                            String::from(DBUS_APP_ACTIVATE_PATH_GTK),
                            String::from(DBUS_APP_ACTIVATE_IFACE_GTK),
                        ));
                    }
                }
            }

            let mut destinations: Vec<&str> = Vec::new();
            let endpoint_locked = st.has_resolved_endpoint();
            let activate_dest_mode_label = if endpoint_locked {
                if let Some(destination) =
                    resolved_activate_destination(own_ok, expected.as_str(), dest_unique.as_str())
                {
                    destinations.push(destination);
                }
                "resolved_pinned"
            } else {
                match DBUS_ACTIVATE_DESTINATION_MODE {
                    DbusActivateDestinationMode::UniqueOnly => {
                        destinations.push(dest_unique.as_str());
                        "unique_only"
                    }
                    DbusActivateDestinationMode::WellKnownOnly => {
                        if own_ok {
                            destinations.push(expected.as_str());
                        }
                        "wellknown_only"
                    }
                    DbusActivateDestinationMode::Both => {
                        let use_well_known = own_ok && (st.activate_dest_round % 2 == 0);
                        if use_well_known {
                            destinations.push(expected.as_str());
                        } else {
                            destinations.push(dest_unique.as_str());
                        }
                        "both_alternating"
                    }
                }
            };
            let activate_flags = dbus_activate_flags_for_state(&st, pre_window_progress_stall);
            let (activate_sender_override, activate_sender_mode_label) =
                dbus_activate_sender_override(activate_flags == 0);
            let (activate_sender_override, activate_sender_mode_label) =
                dbus_sender_override_for_surface_no_xdg_recovery(
                    activate_flags == 0,
                    surface_no_xdg_activate_sender_recovery_ready,
                    activate_sender_override,
                    activate_sender_mode_label,
                );
            let (activate_sender_override, activate_sender_mode_label) = self
                .resolve_dbus_sender_override(activate_sender_override, activate_sender_mode_label);
            let mut activate_sender_mode_label = activate_sender_mode_label;
            let (ping_sender_override, ping_sender_mode_label) = match DBUS_PING_SENDER_MODE {
                DbusPingSenderMode::Bus => (DBUS_APP_ACTIVATE_SENDER_BUS, "bus"),
                DbusPingSenderMode::MatchActivate => {
                    (activate_sender_override, activate_sender_mode_label)
                }
            };
            let (ping_sender_override, ping_sender_mode_label) =
                self.resolve_dbus_sender_override(ping_sender_override, ping_sender_mode_label);
            let (actions_sender_override, actions_sender_mode_label) = dbus_actions_sender_override(
                false,
                st.actions_list_iface.as_str(),
                true,
                activate_sender_override,
                activate_sender_mode_label,
            );
            let (actions_sender_override, mut actions_sender_mode_label) = self
                .resolve_dbus_sender_override(actions_sender_override, actions_sender_mode_label);
            let actions_destination = dest_unique.as_str();
            let action_activation_age_ms = dbus_action_activation_age_ms(now_ms, &st);
            let suppress_pre_surface_reply_tracked_action_until_first_bind =
                matched_pre_surface_post_registry_roundtrip_without_first_bind;
            let resolved_endpoint_action_probe_ready = dbus_action_probe_ready(
                st.found_path.as_str(),
                oldest_activate_ms,
                action_activation_age_ms,
                st.last_error.as_str(),
                &st,
            );
            let xdg_bind_pending_surface_actions_list_proof_ready = surface_no_xdg_xdg_bind_pending
                && st.has_resolved_endpoint()
                && st.actions_probe_ready()
                && st.actions_reply_contract_pending()
                && !st.actions_from_reply
                && resolved_endpoint_action_probe_ready
                && inflight_actions_list == 0;
            let xdg_bind_pending_surface_actions_list_proof_retry_ready =
                xdg_bind_pending_surface_actions_list_proof_ready
                    && st.post_surface_actions_list_proof_probe_sent
                    && st.actions_list_stale_drop_count != 0;
            let fdo_action_transport_ready = dbus_fdo_action_transport_available(&st);
            let allow_session_manager_bootstrap_single_action = !session_manager_bootstrap_pending;
            let surface_no_xdg_fdo_fallback_stale_budget_reached =
                surface_without_xdg_surface
                    && st.actions_list_stale_drop_count
                        >= DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_DROPS_BEFORE_FALLBACK_ACTION;
            let surface_no_xdg_fdo_unproven_fallback_ready_ex_session =
                surface_no_xdg_fdo_fallback_stale_budget_reached
                    && st.has_resolved_endpoint()
                    && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                    && !st.actions_from_reply
                    && !st.action_reply_probe_sent
                    && !st.post_surface_action_handoff_active()
                    && fdo_action_transport_ready
                    && resolved_endpoint_action_probe_ready
                    && !suppress_pre_surface_reply_tracked_action_until_first_bind;
            let surface_no_xdg_fdo_ready_ex_session =
                surface_no_xdg_fdo_unproven_fallback_ready_ex_session;
            let surface_no_xdg_fdo_cmdline_wait_for_reply_contract = surface_without_xdg_surface
                && !surface_no_xdg_fdo_fallback_stale_budget_reached
                && st.has_resolved_endpoint()
                && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                && !st.actions_from_reply
                && !st.action_reply_probe_sent
                && !st.post_surface_action_handoff_active()
                && fdo_action_transport_ready
                && resolved_endpoint_action_probe_ready
                && !suppress_pre_surface_reply_tracked_action_until_first_bind
                && inflight_actions_list > 0
                && st.actions_reply_contract_pending();
            let surface_no_xdg_fdo_cmdline_suppress_ready =
                surface_no_xdg_fdo_cmdline_wait_for_reply_contract;
            if (surface_no_xdg_fdo_unproven_fallback_ready_ex_session
                || surface_no_xdg_fdo_cmdline_wait_for_reply_contract)
                && st.actions.is_empty()
            {
                st.note_fallback_actions_seeded(dbus_fallback_action_candidates(
                    DBUS_ACTIVATION_ACTION_MAX_CANDIDATES,
                ));
            }
            let surface_no_xdg_fdo_handoff_candidate_name =
                preferred_provisional_surface_without_xdg_bind_probe_name(
                    st.actions.as_slice(),
                    DBUS_APP_ACTIVATE_IFACE_FDO,
                )
                .unwrap_or_default();
            let surface_no_xdg_fdo_handoff_action_candidate =
                !surface_no_xdg_fdo_handoff_candidate_name.is_empty();
            let surface_no_xdg_fdo_handoff_semantic_ready = surface_without_xdg_surface
                && st.has_resolved_endpoint()
                && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                && st.actions_from_reply
                && surface_no_xdg_fdo_handoff_action_candidate
                && fdo_action_transport_ready
                && resolved_endpoint_action_probe_ready
                && !suppress_pre_surface_reply_tracked_action_until_first_bind;
            let surface_no_xdg_fdo_reply_backed_handoff_ready_ex_session =
                surface_no_xdg_fdo_handoff_semantic_ready;
            let surface_no_xdg_fdo_fallback_handoff_ready_ex_session =
                surface_no_xdg_fdo_reply_backed_handoff_ready_ex_session;
            let surface_no_xdg_fdo_cmdline_suppress_handoff_ready =
                surface_no_xdg_fdo_cmdline_wait_for_reply_contract
                    || surface_no_xdg_fdo_handoff_semantic_ready;
            let surface_no_xdg_fdo_handoff_reply_pending = surface_without_xdg_surface
                && st.has_resolved_endpoint()
                && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                && surface_no_xdg_fdo_handoff_semantic_ready
                && fdo_action_transport_ready
                && (st.action_reply_probe_sent
                    || st.post_surface_action_handoff_active()
                    || inflight_action_trigger != 0);
            let suppress_command_line_for_post_surface_fdo_handoff =
                surface_no_xdg_fdo_cmdline_suppress_handoff_ready
                    || surface_no_xdg_fdo_handoff_reply_pending
                    || post_registry_pre_bind_activate_only_quiet
                    || pre_xdg_bind_registry_handoff_quiet
                    || registry_bound_pre_surface_dbus_single_flight
                    || suppress_xdg_bind_pending_surface_probe_pressure;
            let cmdline_suppress_reason = if !suppress_command_line_for_post_surface_fdo_handoff {
                "not_applicable"
            } else if suppress_xdg_bind_pending_surface_probe_pressure {
                "xdg_bind_pending_surface_no_xdg"
            } else if pre_xdg_bind_registry_handoff_quiet {
                "pre_xdg_bind_registry_handoff"
            } else if registry_bound_pre_surface_dbus_single_flight {
                "registry_bound_pre_surface_single_flight"
            } else if post_registry_pre_bind_activate_only_quiet {
                "pre_bind_quiet"
            } else if surface_no_xdg_fdo_cmdline_wait_for_reply_contract {
                "reply_contract_wait"
            } else if surface_no_xdg_fdo_handoff_semantic_ready {
                "semantic_ready_reply_backed_handoff"
            } else {
                "unknown"
            };
            let mut command_line_sent: u32 = 0;
            let mut command_line_note_sent = false;
            let mut command_line_pre_endpoint_retry_note_sent = false;
            let mut command_line_post_resolution_retry_note_sent = false;
            let command_line_priority_active = inflight_command_line != 0;
            let command_line_context = ExpectedGtkCommandLineContext {
                expected: expected.as_str(),
                derived_path: derived_path.as_str(),
                has_hello_done_dbus_peer: self.dbus_clients[idx].hello_done,
                has_destination: !destinations.is_empty(),
                st: &st,
            };
            let command_line_inflight = DbusCommandLineInflight {
                inflight_command_line,
                inflight_intro,
                inflight_ping,
            };
            let command_line_dropped = DbusCommandLineDropped {
                dropped_command_line,
                dropped_intro,
                dropped_ping,
            };
            let command_line_oldest_ms = DbusCommandLineOldestMs {
                oldest_intro_ms,
                oldest_ping_ms,
            };
            let pre_endpoint_command_line_ready = expected_gtk_pre_endpoint_command_line_ready(
                &command_line_context,
                command_line_inflight,
                command_line_dropped,
                command_line_oldest_ms,
            );
            let post_resolution_command_line_retry_ready =
                expected_gtk_post_resolution_command_line_retry_ready(
                    &command_line_context,
                    inflight_command_line,
                    dropped_command_line,
                    provisional_surface_without_xdg_bind
                        || surface_only_no_window_phase
                        || pre_window_progress_stall,
                );
            let no_client_pre_endpoint_command_line_retry = !has_matching_wayland_client
                && !st.has_resolved_endpoint()
                && (dropped_command_line != 0 || st.command_line_stale_drop_count != 0);
            let pre_endpoint_command_line_retry_ready =
                expected_gtk_pre_endpoint_command_line_retry_ready(
                    &command_line_context,
                    inflight_command_line,
                    dropped_command_line,
                    no_client_pre_endpoint_command_line_retry
                        || xdg_bind_pending_pre_surface
                        || surface_no_xdg_xdg_bind_pending
                        || post_xdg_bound_surface_role_pending_for_backpressure,
                );
            let surface_no_xdg_pre_endpoint_command_line_retry =
                pre_endpoint_command_line_retry_ready
                    && surface_no_xdg_xdg_bind_pending
                    && (dropped_command_line != 0 || st.command_line_stale_drop_count != 0);
            let command_line_pre_endpoint_suppression_bypass =
                ((pre_endpoint_command_line_first_flight_ready
                    || pre_endpoint_command_line_ready
                    || pre_endpoint_command_line_retry_ready)
                    && registry_bound_pre_surface_dbus_single_flight)
                    || surface_no_xdg_pre_endpoint_command_line_retry;
            let command_line_dispatch_ready_pre_suppression = (provisional_surface_without_xdg_bind
                && st.command_line_dispatch_ready())
                || pre_endpoint_command_line_first_flight_ready
                || pre_endpoint_command_line_ready
                || pre_endpoint_command_line_retry_ready
                || post_resolution_command_line_retry_ready;
            let command_line_sender_bootstrap_or_recovery_ready =
                surface_no_xdg_command_line_sender_recovery_ready
                    || surface_no_xdg_pre_endpoint_command_line_retry
                    || (pre_endpoint_command_line_retry_ready
                        && no_client_pre_endpoint_command_line_retry)
                    || ((pre_endpoint_command_line_ready
                        || pre_endpoint_command_line_retry_ready
                        || post_resolution_command_line_retry_ready)
                        && (matched_pre_surface_without_first_bind
                            || xdg_bind_pending_pre_surface
                            || registry_bound_pre_surface_dbus_single_flight));
            let command_line_post_surface_fdo_handoff_allowed =
                !suppress_command_line_for_post_surface_fdo_handoff
                    || command_line_pre_endpoint_suppression_bypass;
            let cmdline_preempt_blocked = surface_no_xdg_fdo_fallback_handoff_ready_ex_session
                && session_manager_bootstrap_pending
                && suppress_command_line_for_post_surface_fdo_handoff
                && !command_line_pre_endpoint_suppression_bypass;
            if command_line_dispatch_ready_pre_suppression
                && !non_unique_primary_app_fail_open_quiet
                && command_line_post_surface_fdo_handoff_allowed
                && !destinations.is_empty()
                && inflight_command_line < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
            {
                let command_line_destination = destinations[0];
                let command_line_path = if pre_endpoint_command_line_first_flight_ready
                    || pre_endpoint_command_line_ready
                    || pre_endpoint_command_line_retry_ready
                {
                    derived_path.as_str()
                } else {
                    st.found_path.as_str()
                };
                let argv = dbus_command_line_argv_for_expected_app(expected.as_str());
                let body = dbus_body_gtk_command_line(
                    DBUS_APP_COMMAND_LINE_OBJECT_PATH,
                    argv.as_slice(),
                    b"/\0",
                    startup_id.as_str(),
                );
                let (command_line_sender_override, command_line_sender_mode_label) =
                    dbus_sender_override_for_surface_no_xdg_recovery(
                        true,
                        surface_no_xdg_command_line_sender_recovery_ready,
                        activate_sender_override,
                        activate_sender_mode_label,
                    );
                let (command_line_sender_override, command_line_sender_mode_label) =
                    dbus_command_line_sender_override(
                        true,
                        command_line_sender_bootstrap_or_recovery_ready,
                        command_line_sender_override,
                        command_line_sender_mode_label,
                    );
                let (command_line_sender_override, command_line_sender_mode_label) = self
                    .resolve_dbus_sender_override(
                        command_line_sender_override,
                        command_line_sender_mode_label,
                    );
                let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                    client_idx: idx,
                    wire: DbusMethodCallWire {
                        destination: command_line_destination,
                        path: command_line_path,
                        interface: DBUS_APP_ACTIVATE_IFACE_GTK,
                        member: DBUS_APP_COMMAND_LINE_MEMBER,
                        signature: Some(DBUS_APP_COMMAND_LINE_SIG),
                        body: body.as_slice(),
                        flags: 0,
                        sender_override: command_line_sender_override,
                    },
                    kind: DbusServerCallKind::CommandLine,
                    now_ms,
                    target_pid: pid,
                    target_unique_id: unique_id,
                });
                if serial != 0 {
                    command_line_sent = 1;
                    activate_sender_mode_label = command_line_sender_mode_label;
                    if pre_endpoint_command_line_retry_ready {
                        command_line_pre_endpoint_retry_note_sent = true;
                    } else if post_resolution_command_line_retry_ready {
                        command_line_post_resolution_retry_note_sent = true;
                    } else {
                        command_line_note_sent = true;
                    }
                }
            }
            let helper_surface_only_candidate =
                matched_helper_surface_only_candidate(self.clients.as_slice(), pid);
            let provisional_surface_quiet_ms = provisional_surface_retry_quiet_ms(
                provisional_surface_only_candidate,
                provisional_surface_reply_contract_gap,
                provisional_surface_xdg_bound,
                st.actions_from_reply,
            );
            let provisional_surface_action_resend =
                provisional_surface_only_action_resend_ready_with_quiet_ms(
                    self.clients.as_slice(),
                    pid,
                    now_ms,
                    provisional_surface_quiet_ms,
                );
            let provisional_surface_activate_quiet_ms = if provisional_surface_without_xdg_bind {
                provisional_surface_without_xdg_bind_plain_activate_quiet_ms()
            } else {
                provisional_surface_quiet_ms
            };
            let provisional_surface_activate_resend =
                provisional_surface_only_activate_resend_ready_with_quiet_ms(
                    self.clients.as_slice(),
                    pid,
                    now_ms,
                    provisional_surface_activate_quiet_ms,
                );
            let provisional_surface_retry_window_open =
                provisional_surface_only_candidate && provisional_surface_action_resend;
            let provisional_surface_known_action_retry = provisional_surface_retry_window_open
                && provisional_surface_xdg_bound
                && st.actions_probe_ready()
                && !st.actions.is_empty()
                && !provisional_surface_reply_contract_gap;
            let matched_pre_surface_client =
                matched_pre_surface_client_without_window_progress(self.clients.as_slice(), pid);
            let action_pre_window_progress_stall =
                pre_window_progress_stall || provisional_surface_action_resend;
            let action_pre_window_surface_only_stall =
                pre_window_surface_only_stall || provisional_surface_action_resend;
            let suppress_helper_surface_only_action_resend = helper_surface_only_candidate
                && !self.clients.iter().any(|client| {
                    client_matches_activation_pid(client, pid)
                        && !client_window_progress(client)
                        && !client_surface_only_helper_candidate(client)
                        && (!client.surfaces.is_empty()
                            || !client.xdg_surfaces.is_empty()
                            || !client.toplevels.is_empty())
                });
            // While a bare wl_surface is still waiting for xdg_wm_base bind, keep
            // plain Activate as the only early fallback. Once the post-surface
            // retry lane opens, prefer a real Actions.List reply over guessed
            // action aliases before issuing another ActionTrigger.
            let allow_provisional_surface_only_activate_retry = provisional_surface_activate_resend
                && inflight_activate == 0
                && oldest_activate_ms == 0
                && !provisional_surface_known_action_retry;
            let suppress_provisional_surface_only_activate_retry =
                provisional_surface_only_candidate
                    && !allow_provisional_surface_only_activate_retry
                    && (self.dbus_auto_activated_pids.contains(&pid)
                        || inflight_activate != 0
                        || oldest_activate_ms != 0
                        || inflight_intro != 0
                        || inflight_ping != 0
                        || inflight_actions_list != 0
                        || inflight_action_trigger != 0
                        || st.tries != 0);
            let suppress_no_client_discovery_activate_retry = !has_matching_wayland_client
                && st.activate_started
                && st.tries != 0
                && inflight_actions_list != 0
                && oldest_actions_list_ms < DBUS_ACTIVATION_ACTION_FALLBACK_AFTER_ACTIONS_LIST_MS;
            let suppress_no_client_post_activate_quiet =
                should_suppress_no_client_post_activate_retry(
                    has_matching_wayland_client,
                    runtime_pid,
                    st.no_client_activate_sent_ms,
                    now_ms,
                );
            let suppress_gtk_command_line_resolution_activate =
                expected_gtk_command_line_resolution_pending(
                    &command_line_context,
                    command_line_inflight,
                    intro_sent,
                    command_line_oldest_ms,
                );
            let allow_xdg_bind_pending_pre_surface_plain_activate =
                xdg_bind_pending_pre_surface && !targets.is_empty() && !destinations.is_empty();
            let allow_surface_no_xdg_command_line_missing_plain_activate =
                expected_gtk_surface_no_xdg_command_line_missing_activate_ready(
                    expected.as_str(),
                    derived_path.as_str(),
                    &st,
                    surface_no_xdg_xdg_bind_pending,
                    inflight_command_line,
                    dropped_command_line,
                ) && !targets.is_empty()
                    && !destinations.is_empty();
            let allow_registry_bound_pre_surface_initial_activate =
                registry_bound_pre_surface_dbus_single_flight
                    && !st.pre_xdg_bind_registry_activate_sent
                    && activate_flags == 0
                    && inflight_activate == 0
                    && oldest_activate_ms == 0
                    && !targets.is_empty()
                    && !destinations.is_empty();
            let allow_registry_bound_pre_surface_plain_activate =
                allow_registry_bound_pre_surface_initial_activate;
            let mut bad_activate_probe_sent: u32 = 0;
            let mut bad_actions_probe_sent: u32 = 0;
            let mut bad_actions_badargs_probe_sent: u32 = 0;
            if command_line_sent == 0
                && !command_line_priority_active
                && !command_line_stale_fallback_quiet
                && !post_action_surface_bootstrap_pending
                && !hold_activate_for_resolution
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && !registry_bound_pre_surface_dbus_single_flight
                && !xdg_surface_role_pending_non_cmdline_quiet
                && !suppress_xdg_bind_pending_fallback_pressure
                && DBUS_ACTIVATION_ENABLE_NEGATIVE_PROBES
                && !st.found_path.is_empty()
                && !st.found_iface.is_empty()
                && !destinations.is_empty()
            {
                if !st.bad_activate_probe_sent {
                    let destination = destinations[0];
                    let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                        client_idx: idx,
                        wire: DbusMethodCallWire {
                            destination,
                            path: st.found_path.as_str(),
                            interface: DBUS_APP_ACTIVATE_IFACE_FDO,
                            member: DBUS_APP_ACTIVATE_MEMBER,
                            signature: None,
                            body: &[],
                            flags: 0,
                            sender_override: activate_sender_override,
                        },
                        kind: DbusServerCallKind::ActivateBadArgs,
                        now_ms,
                        target_pid: pid,
                        target_unique_id: unique_id,
                    });
                    if serial != 0 {
                        st.bad_activate_probe_sent = true;
                        bad_activate_probe_sent = 1;
                    }
                }
                if !st.bad_actions_probe_sent && !st.actions_list_iface.is_empty() {
                    let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                        client_idx: idx,
                        wire: DbusMethodCallWire {
                            destination: actions_destination,
                            path: st.found_path.as_str(),
                            interface: st.actions_list_iface.as_str(),
                            member: DBUS_BAD_METHOD_MEMBER,
                            signature: None,
                            body: &[],
                            flags: 0,
                            sender_override: actions_sender_override,
                        },
                        kind: DbusServerCallKind::ActionsBadMethod,
                        now_ms,
                        target_pid: pid,
                        target_unique_id: unique_id,
                    });
                    if serial != 0 {
                        st.bad_actions_probe_sent = true;
                        bad_actions_probe_sent = 1;
                    }
                }
                if !st.bad_actions_badargs_probe_sent && !st.actions_list_iface.is_empty() {
                    let body = dbus_body_string("bad");
                    let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                        client_idx: idx,
                        wire: DbusMethodCallWire {
                            destination: actions_destination,
                            path: st.found_path.as_str(),
                            interface: st.actions_list_iface.as_str(),
                            member: DBUS_GTK_ACTIONS_LIST_MEMBER,
                            signature: Some("s"),
                            body: body.as_slice(),
                            flags: 0,
                            sender_override: actions_sender_override,
                        },
                        kind: DbusServerCallKind::ActionsListBadArgs,
                        now_ms,
                        target_pid: pid,
                        target_unique_id: unique_id,
                    });
                    if serial != 0 {
                        st.bad_actions_badargs_probe_sent = true;
                        bad_actions_badargs_probe_sent = 1;
                    }
                }
            }

            let must_send_actions_list_first = DBUS_ACTIVATION_PRE_ACTIVATE_ACTIONS_LIST
                && !dbus_pre_activate_actions_list_attempted(
                    oldest_actions_list_ms,
                    inflight_actions_list,
                    &st,
                )
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && (!xdg_surface_role_pending_non_cmdline_quiet
                    || xdg_bound_surface_role_pending_actions_list_probe)
                && st.actions_probe_ready()
                && !allow_unresolved_activate_after_actions_list_stall;
            let unresolved_target = st.found_path.is_empty() || st.found_iface.is_empty();
            let allow_no_reply_activate_bypass = activate_flags != 0
                && (allow_unresolved_activate_after_actions_list_stall
                    || pre_window_progress_stall);
            let reply_contract_fallback_action_dispatch_ready = st
                .reply_contract_fallback_action_dispatch_ready_for_surface_candidate(
                    surface_without_xdg_surface,
                );
            let explicit_action_transport_dispatch_ready =
                dbus_action_transport_available_for_dispatch(&st, Some(&st.actions_list_iface));
            let session_manager_get_name_owner_settle =
                session_manager_get_name_owner_settle_pending(&st, now_ms);
            let surface_no_xdg_fdo_session_override =
                surface_no_xdg_fdo_fallback_handoff_ready_ex_session
                    && session_manager_bootstrap_pending
                    && st.session_manager_get_name_owner_ms != 0
                    && self.dbus_clients[idx].sendq.is_empty()
                    && inflight_command_line == 0
                    && inflight_action_trigger == 0
                    && command_line_sent == 0;
            let surface_no_xdg_fdo_fallback_action_handoff_candidate =
                surface_no_xdg_fdo_fallback_handoff_ready_ex_session
                    && st.actions_from_reply
                    && (allow_session_manager_bootstrap_single_action
                        || surface_no_xdg_fdo_session_override);
            let post_surface_fallback_action_dispatch_ready =
                reply_contract_fallback_action_dispatch_ready
                    || surface_no_xdg_fdo_fallback_action_handoff_candidate;
            let provisional_surface_without_xdg_bind_fdo_endpoint_single_action_lock =
                provisional_surface_without_xdg_bind
                    && allow_session_manager_bootstrap_single_action
                    && st.has_resolved_endpoint()
                    && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                    && st.actions_from_reply
                    && fdo_action_transport_ready
                    && resolved_endpoint_action_probe_ready
                    && !suppress_pre_surface_reply_tracked_action_until_first_bind;
            let provisional_surface_fallback_fdo_endpoint_single_action_lock =
                surface_no_xdg_fdo_fallback_action_handoff_candidate
                    && st.actions_from_reply
                    && !surface_without_xdg_surface;
            let post_surface_action_handoff_timed_out = st.post_surface_action_handoff_active()
                && !st.post_surface_action_handoff_progress_pending(now_ms);
            let post_surface_fallback_recovery_should_rearm =
                post_surface_fallback_recovery_rearm_ready(
                    self.clients.as_slice(),
                    &st,
                    pid,
                    now_ms,
                );
            let post_surface_fallback_gtk_action_recovery = provisional_surface_retry_window_open
                && !provisional_surface_without_xdg_bind
                && !surface_without_xdg_surface
                && allow_session_manager_bootstrap_single_action
                && st.has_resolved_endpoint()
                && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                && !st.actions_from_reply
                && !st.actions.is_empty()
                && post_surface_action_handoff_timed_out
                && post_surface_action_handoff_stale_dropped(&st, &self.dbus_server_calls, pid)
                && dbus_gtk_action_transport_available(&st)
                && resolved_endpoint_action_probe_ready
                && !suppress_pre_surface_reply_tracked_action_until_first_bind
                && (!st.post_surface_fallback_recovery_sent()
                    || post_surface_fallback_recovery_should_rearm);
            let post_surface_fallback_recovery_quiet_active = provisional_surface_without_xdg_bind
                && post_surface_fallback_recovery_quiet_pending(
                    self.clients.as_slice(),
                    &st,
                    pid,
                    now_ms,
                );
            let resolved_endpoint_fallback_only_single_action_lock = (st.has_resolved_endpoint()
                && st.actions_probe_ready()
                && !st.actions_from_reply
                && !provisional_surface_without_xdg_bind
                && !surface_without_xdg_surface
                && reply_contract_fallback_action_dispatch_ready
                && explicit_action_transport_dispatch_ready
                && resolved_endpoint_action_probe_ready
                && allow_session_manager_bootstrap_single_action
                && !suppress_pre_surface_reply_tracked_action_until_first_bind
                && !provisional_surface_reply_contract_gap)
                || provisional_surface_without_xdg_bind_fdo_endpoint_single_action_lock
                || provisional_surface_fallback_fdo_endpoint_single_action_lock;
            let provisional_surface_stale_drop_reply_discovery_rearm_ready =
                provisional_surface_only_candidate
                    && provisional_surface_without_xdg_bind
                    && allow_session_manager_bootstrap_single_action
                    && st.actions_probe_ready()
                    && st.actions_reply_contract_pending()
                    && !post_surface_fallback_recovery_quiet_active
                    && st.actions_list_stale_drop_count
                        >= DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_DROPS_BEFORE_FALLBACK_ACTION;
            let provisional_surface_post_session_bootstrap_single_action_rearm_ready =
                provisional_surface_only_candidate
                    && provisional_surface_without_xdg_bind
                    && st.actions_from_reply
                    && resolved_endpoint_fallback_only_single_action_lock
                    && st.session_manager_get_name_owner_ms != 0
                    && !session_manager_get_name_owner_settle_pending(&st, now_ms);
            let deterministic_provisional_surface_reply_discovery_probe =
                (provisional_surface_retry_window_open
                    || provisional_surface_stale_drop_reply_discovery_rearm_ready
                    || provisional_surface_post_session_bootstrap_single_action_rearm_ready)
                    && provisional_surface_without_xdg_bind
                    && !provisional_surface_fallback_fdo_endpoint_single_action_lock
                    && allow_session_manager_bootstrap_single_action
                    && st.actions_probe_ready()
                    && st.actions_reply_contract_pending();
            let provisional_surface_reply_contract_enforced =
                provisional_surface_without_xdg_bind
                    && st.actions_reply_contract_pending()
                    && st.actions_list_stale_drop_count
                        < DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_DROPS_BEFORE_FALLBACK_ACTION;
            let deterministic_provisional_surface_reply_action_probe =
                (provisional_surface_retry_window_open
                    || provisional_surface_post_session_bootstrap_single_action_rearm_ready)
                    && provisional_surface_without_xdg_bind
                    && st.actions_from_reply
                    && allow_session_manager_bootstrap_single_action
                    && resolved_endpoint_action_probe_ready
                    && explicit_action_transport_dispatch_ready
                    && !provisional_surface_reply_contract_enforced;
            let deterministic_provisional_surface_fallback_action_probe =
                (provisional_surface_fallback_fdo_endpoint_single_action_lock
                    || post_surface_fallback_gtk_action_recovery)
                    && (!provisional_surface_without_xdg_bind || st.actions_from_reply)
                    && !provisional_surface_reply_contract_enforced;
            let deterministic_provisional_surface_single_action_probe =
                deterministic_provisional_surface_reply_action_probe
                    || deterministic_provisional_surface_fallback_action_probe;
            let resolved_pre_surface_single_action_retry = matched_pre_surface_client
                && !session_manager_bootstrap_pending
                && !suppress_pre_surface_reply_tracked_action_until_first_bind
                && st.has_resolved_endpoint()
                && !st.actions.is_empty()
                && (!st.actions_activate_iface.is_empty()
                    || !st.alt_actions_activate_iface.is_empty()
                    || !st.actions_list_iface.is_empty())
                && dbus_action_probe_ready(
                    st.found_path.as_str(),
                    oldest_activate_ms,
                    action_activation_age_ms,
                    st.last_error.as_str(),
                    &st,
                );
            let allow_pre_surface_stuck_drop_reply_tracked_action_retry =
                pre_surface_handshake_grace_pending
                    && matched_pre_surface_client
                    && !post_registry_pre_bind_activate_only_quiet
                    && !pre_xdg_bind_registry_handoff_quiet
                    && dropped_action_trigger != 0
                    && !st.action_reply_probe_sent
                    && (resolved_endpoint_fallback_only_single_action_lock
                        || resolved_pre_surface_single_action_retry);
            let provisional_surface_actions_list_reply_recovery =
                provisional_surface_retry_window_open
                    && provisional_surface_without_xdg_bind
                    && resolved_endpoint_fallback_only_single_action_lock
                    && !deterministic_provisional_surface_single_action_probe
                    && st.actions_reply_contract_pending();
            let suppress_actions_list_during_single_action_retry =
                (resolved_endpoint_fallback_only_single_action_lock
                    || resolved_pre_surface_single_action_retry)
                    && !provisional_surface_actions_list_reply_recovery
                    && !deterministic_provisional_surface_reply_discovery_probe
                    && !provisional_surface_reply_contract_enforced;
            let provisional_surface_fallback_only_single_action_reseed =
                resolved_endpoint_fallback_only_single_action_lock
                    && st.actions.is_empty()
                    && (provisional_surface_retry_window_open
                        || provisional_surface_post_session_bootstrap_single_action_rearm_ready);
            let hold_no_client_actions_list_until_activate_grace = !has_matching_wayland_client
                && inflight_activate != 0
                && oldest_activate_ms < DBUS_ACTIVATION_ACTION_START_AFTER_ACTIVATE_MS;

            let mut actions_list_sent: u32 = 0;
            if command_line_sent == 0
                && !command_line_priority_active
                && !command_line_stale_fallback_quiet
                && !non_unique_primary_app_fail_open_quiet
                && !post_action_surface_bootstrap_pending
                && !hold_actions_for_resolution
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && !registry_bound_pre_surface_dbus_single_flight
                && (!xdg_surface_role_pending_non_cmdline_quiet
                    || xdg_bound_surface_role_pending_actions_list_probe)
                && !suppress_actions_list_during_single_action_retry
                && !hold_no_client_actions_list_until_activate_grace
                && !provisional_surface_fallback_only_single_action_reseed
                && !provisional_surface_without_xdg_bind
                && DBUS_ACTIVATION_PRE_ACTIVATE_ACTIONS_LIST
                && !st.sent_pre_activate_actions_list
                && st.actions_reply_contract_pending()
                && inflight_actions_list < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
            {
                let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                    client_idx: idx,
                    wire: DbusMethodCallWire {
                        destination: actions_destination,
                        path: st.found_path.as_str(),
                        interface: st.actions_list_iface.as_str(),
                        member: DBUS_GTK_ACTIONS_LIST_MEMBER,
                        signature: None,
                        body: &[],
                        flags: 0,
                        sender_override: actions_sender_override,
                    },
                    kind: DbusServerCallKind::ActionsList,
                    now_ms,
                    target_pid: pid,
                    target_unique_id: unique_id,
                });
                if serial != 0 {
                    actions_list_sent = 1;
                    st.sent_pre_activate_actions_list = true;
                    if now_ms != 0 {
                        st.next_actions_list_ms =
                            now_ms.saturating_add(DBUS_ACTIVATION_ACTIONS_LIST_INTERVAL_MS);
                    }
                }
            }
            let suppress_post_hello_pre_surface_activate_retry =
                should_suppress_post_hello_pre_surface_activate_retry(
                    clamp_post_hello_pre_surface_probe_pressure,
                    st.found_path.as_str(),
                    intro_sent,
                    inflight_intro,
                    oldest_intro_ms,
                );
            let mut act_sent: u32 = 0;
            if command_line_sent == 0
                && (!command_line_priority_active
                    || allow_surface_no_xdg_command_line_missing_plain_activate)
                && !command_line_stale_fallback_quiet
                && !non_unique_primary_app_fail_open_quiet
                && !post_action_surface_bootstrap_pending
                && (!hold_activate_for_resolution
                    || allow_xdg_bind_pending_pre_surface_plain_activate
                    || allow_registry_bound_pre_surface_plain_activate
                    || allow_surface_no_xdg_command_line_missing_plain_activate)
                && !must_send_actions_list_first
                && !resolved_endpoint_fallback_only_single_action_lock
                && !post_surface_fallback_gtk_action_recovery
                && !post_surface_fallback_recovery_quiet_active
                && !resolved_pre_surface_single_action_retry
                && !suppress_provisional_surface_only_activate_retry
                && !suppress_no_client_discovery_activate_retry
                && !suppress_no_client_post_activate_quiet
                && !suppress_post_hello_pre_surface_activate_retry
                && (!suppress_gtk_command_line_resolution_activate
                    || allow_surface_no_xdg_command_line_missing_plain_activate)
                && (!xdg_surface_role_pending_non_cmdline_quiet
                    || allow_surface_no_xdg_command_line_missing_plain_activate)
                && (!pre_xdg_bind_registry_handoff_quiet
                    || allow_registry_bound_pre_surface_initial_activate)
                && !targets.is_empty()
                && !destinations.is_empty()
                && (!registry_bound_pre_surface_dbus_single_flight || inflight_activate == 0)
                && (inflight_activate < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                    || allow_no_reply_activate_bypass)
            {
                let blank_expected_dual_activate =
                    unresolved_target && expected.is_empty() && !hold_activate_for_resolution;
                let no_reply_multi_target = activate_flags != 0
                    && targets.len() > 1
                    && (unresolved_target || pre_window_progress_stall);
                // Before endpoint lock-in, unresolved responsive paths can accept
                // fire-and-forget Activate while Introspect catches up. Keep the same
                // pressure through genuine pre-window progress stalls so helper/pre-attach
                // retries do not broaden activate fan-out before a matching client exists.
                let limit_no_client_plain_activate_fanout =
                    should_limit_no_client_plain_activate_fanout(
                        has_matching_wayland_client,
                        inflight_actions_list,
                        &st,
                    );
                let target_attempts = if allow_registry_bound_pre_surface_initial_activate
                    || limit_no_client_plain_activate_fanout
                {
                    1
                } else if no_reply_multi_target || blank_expected_dual_activate {
                    min(targets.len(), 2)
                } else {
                    1
                };
                for _ in 0..target_attempts {
                    let target_idx = (st.activate_round as usize) % targets.len();
                    let (path, iface) = &targets[target_idx];
                    let mut sent_this_target = false;
                    for destination in destinations.iter().copied() {
                        let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                            client_idx: idx,
                            wire: DbusMethodCallWire {
                                destination,
                                path: path.as_str(),
                                interface: iface.as_str(),
                                member: DBUS_APP_ACTIVATE_MEMBER,
                                signature: Some(DBUS_APP_ACTIVATE_SIG),
                                body: platform_data.as_slice(),
                                flags: activate_flags,
                                sender_override: activate_sender_override,
                            },
                            kind: DbusServerCallKind::Activate,
                            now_ms,
                            target_pid: pid,
                            target_unique_id: unique_id,
                        });
                        if serial != 0 {
                            act_sent = act_sent.saturating_add(1);
                            sent_this_target = true;
                            break;
                        }
                    }
                    st.activate_round = st.activate_round.wrapping_add(1);
                    st.activate_dest_round = st.activate_dest_round.wrapping_add(1);
                    if !sent_this_target {
                        break;
                    }
                }
            }
            if act_sent != 0 && !has_matching_wayland_client && runtime_pid {
                st.no_client_activate_sent_ms = now_ms;
            }
            if act_sent != 0 && allow_registry_bound_pre_surface_initial_activate {
                st.pre_xdg_bind_registry_activate_sent = true;
            }
            if act_sent != 0 && allow_surface_no_xdg_command_line_missing_plain_activate {
                let _ = st.note_surface_no_xdg_command_line_activate_sent(now_ms);
            }
            if post_surface_fallback_recovery_should_rearm
                || post_surface_fallback_gtk_action_recovery
            {
                let _ = st.prepare_post_surface_fallback_recovery_sweep();
            }
            if provisional_surface_fallback_only_single_action_reseed {
                st.note_fallback_actions_seeded(dbus_fallback_action_candidates(
                    DBUS_ACTIVATION_ACTION_MAX_CANDIDATES,
                ));
            }

            let mut ping_sent: u32 = 0;
            let ping_path = if !st.found_path.is_empty() {
                st.found_path.clone()
            } else {
                derived_path.clone()
            };
            let suppress_surface_only_action_resend = pre_window_surface_only_stall
                && suppress_surface_only_pre_window_action_resend(
                    self.clients.as_slice(),
                    pid,
                    self.runtime_count,
                    self.stale_session_lingering,
                );
            let (action_sender_override, action_sender_mode_label) = dbus_actions_sender_override(
                action_pre_window_progress_stall,
                st.actions_list_iface.as_str(),
                false,
                activate_sender_override,
                activate_sender_mode_label,
            );
            let (_, action_sender_mode_label) =
                self.resolve_dbus_sender_override(action_sender_override, action_sender_mode_label);
            actions_sender_mode_label = action_sender_mode_label;
            let actions_probe_ready = st.actions_probe_ready();
            let single_path_action_path_ready =
                resolved_endpoint_fallback_only_single_action_lock && st.has_resolved_endpoint();
            let action_path = if actions_probe_ready || single_path_action_path_ready {
                st.found_path.clone()
            } else {
                String::new()
            };
            let actions_list_iface = if actions_probe_ready {
                Some(st.actions_list_iface.clone())
            } else {
                None
            };
            if command_line_sent == 0
                && !command_line_priority_active
                && !command_line_stale_fallback_quiet
                && !ping_path.is_empty()
                && !non_unique_primary_app_fail_open_quiet
                && !post_action_surface_bootstrap_pending
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && !registry_bound_pre_surface_dbus_single_flight
                && !xdg_surface_role_pending_non_cmdline_quiet
                && !hold_session_manager_bootstrap_dispatch
                && !post_surface_fallback_recovery_quiet_active
                && !suppress_provisional_surface_only_endpoint_probe
                && !suppress_xdg_bind_pending_surface_probe_pressure
                && inflight_ping < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                && (st.next_ping_ms == 0 || now_ms == 0 || now_ms >= st.next_ping_ms)
            {
                let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                    client_idx: idx,
                    wire: DbusMethodCallWire {
                        destination: dest_unique.as_str(),
                        path: ping_path.as_str(),
                        interface: DBUS_IFACE_PEER,
                        member: DBUS_PEER_PING_MEMBER,
                        signature: None,
                        body: &[],
                        flags: 0,
                        sender_override: ping_sender_override,
                    },
                    kind: DbusServerCallKind::Ping,
                    now_ms,
                    target_pid: pid,
                    target_unique_id: unique_id,
                });
                if serial != 0 {
                    ping_sent = 1;
                    if now_ms != 0 {
                        st.next_ping_ms = now_ms.saturating_add(DBUS_ACTIVATION_PING_INTERVAL_MS);
                    }
                }
            }

            let action_probe_ready = dbus_action_probe_ready(
                action_path.as_str(),
                oldest_activate_ms,
                action_activation_age_ms,
                st.last_error.as_str(),
                &st,
            );
            let actions_list_discovery_ready = dbus_actions_list_discovery_ready(
                action_path.as_str(),
                actions_list_iface.as_ref(),
            );
            let actions_list_inflight_est =
                inflight_actions_list.saturating_add(actions_list_sent as usize);
            let actions_endpoint_known = actions_list_iface.is_some();
            let has_explicit_action_transport =
                !st.actions_activate_iface.is_empty() && !st.actions_activate_member.is_empty();
            let no_client_actions_fallback_ready = no_client_pre_window_actions_fallback_ready(
                has_matching_wayland_client,
                hold_actions_for_resolution,
                action_probe_ready,
                actions_endpoint_known,
                has_explicit_action_transport,
                inflight_actions_list,
                oldest_actions_list_ms,
            );
            let action_dispatch_ready = has_matching_wayland_client
                || no_client_pre_window_action_dispatch_ready(
                    has_matching_wayland_client,
                    hold_actions_for_resolution,
                    action_probe_ready,
                    has_explicit_action_transport,
                    !st.actions.is_empty(),
                    no_client_actions_fallback_ready,
                );
            let actions_pre_window_fallback_ready = action_pre_window_progress_stall
                && !hold_actions_for_resolution
                && action_probe_ready
                && st.actions.is_empty()
                && actions_endpoint_known
                && inflight_actions_list > 0;
            let actions_fallback_ready = action_dispatch_ready
                && !hold_actions_for_resolution
                && action_probe_ready
                && st.actions.is_empty()
                && actions_endpoint_known
                && inflight_actions_list > 0
                && oldest_actions_list_ms >= DBUS_ACTIVATION_ACTION_FALLBACK_AFTER_ACTIONS_LIST_MS;
            let actions_fast_rekick_pending = !hold_actions_for_resolution
                && action_probe_ready
                && st.actions.is_empty()
                && actions_endpoint_known
                && inflight_actions_list > 0
                && oldest_actions_list_ms < DBUS_ACTIVATION_ACTION_FALLBACK_AFTER_ACTIONS_LIST_MS;
            if !xdg_surface_role_pending_non_cmdline_quiet
                && (actions_pre_window_fallback_ready || actions_fallback_ready)
            {
                st.note_fallback_actions_seeded(dbus_fallback_action_candidates(
                    DBUS_ACTIVATION_ACTION_MAX_CANDIDATES,
                ));
            }
            // Once the reply-contract stale-drop budget is exhausted, allow a single
            // reply-tracked FDO retry to drive xdg_wm_base bind out of the surface-only stall.
            let provisional_surface_single_fdo_reply_tracked_retry_ready =
                deterministic_provisional_surface_single_action_probe;
            let provisional_surface_reply_backed_action_trigger_ready =
                provisional_surface_retry_window_open
                    && provisional_surface_without_xdg_bind
                    && st.actions_from_reply
                    && allow_session_manager_bootstrap_single_action
                    && resolved_endpoint_action_probe_ready
                    && explicit_action_transport_dispatch_ready;
            let provisional_surface_unproven_fallback_action_block =
                provisional_surface_without_xdg_bind
                    && !st.actions_from_reply
                    && !st.actions.is_empty()
                    && !deterministic_provisional_surface_fallback_action_probe;
            let provisional_surface_action_trigger_ready =
                provisional_surface_single_fdo_reply_tracked_retry_ready
                    || provisional_surface_reply_backed_action_trigger_ready
                    || (provisional_surface_retry_window_open
                        && provisional_surface_xdg_bound
                        && (resolved_endpoint_fallback_only_single_action_lock
                            || !st.actions.is_empty()
                            || actions_pre_window_fallback_ready
                            || actions_fallback_ready));
            let suppress_provisional_surface_only_action_trigger =
                provisional_surface_only_candidate && !provisional_surface_action_trigger_ready;
            let suppress_post_surface_reply_discovery_pending_action_trigger =
                provisional_surface_reply_contract_enforced
                    // Once reply-backed Actions.List discovery has an open retry
                    // lane, keep guessed fallback actions blocked instead of
                    // treating the stale-drop budget as proof.
                    && !deterministic_provisional_surface_single_action_probe;
            let suppress_reply_contract_pending_action_trigger =
                !reply_contract_fallback_action_dispatch_ready
                    && !st.actions_from_reply
                    && !deterministic_provisional_surface_single_action_probe;
            let suppress_actions_list_during_post_surface_single_action_handoff =
                deterministic_provisional_surface_single_action_probe
                    || post_surface_fallback_recovery_quiet_active;
            let allow_provisional_surface_actions_list = !provisional_surface_only_candidate
                || provisional_surface_actions_list_reply_recovery
                || deterministic_provisional_surface_reply_discovery_probe
                || provisional_surface_reply_contract_enforced
                || xdg_bound_surface_role_pending_actions_list_probe
                || (!provisional_surface_without_xdg_bind && provisional_surface_retry_window_open);
            let mut action_surface_only_filter = action_pre_window_surface_only_stall
                && !deterministic_provisional_surface_single_action_probe;
            if action_pre_window_surface_only_stall
                && !deterministic_provisional_surface_single_action_probe
                && should_release_surface_only_action_filter(
                    st.actions.as_slice(),
                    st.next_action_idx,
                )
            {
                if should_escalate_surface_only_action_sweep(
                    st.actions.as_slice(),
                    st.next_action_idx,
                ) {
                    let (reseeded_actions, reseeded_next_idx) =
                        reseed_surface_only_action_sweep(DBUS_ACTIVATION_ACTION_MAX_CANDIDATES);
                    st.note_fallback_actions_seeded(reseeded_actions);
                    st.next_action_idx = reseeded_next_idx;
                }
                action_surface_only_filter = false;
            }
            if action_pre_window_progress_stall
                && !st.actions.is_empty()
                && !deterministic_provisional_surface_single_action_probe
            {
                st.next_action_idx = clamp_next_action_idx_for_pre_window_progress_stall(
                    st.actions.as_slice(),
                    st.next_action_idx,
                    action_surface_only_filter,
                );
                st.actions = reprioritize_actions_for_pre_window_progress_stall(
                    st.actions.as_slice(),
                    st.next_action_idx,
                    DBUS_ACTIVATION_ACTION_MAX_CANDIDATES,
                    action_surface_only_filter,
                );
                st.next_action_ms = clamp_next_action_ms_for_pre_window_progress_stall(
                    st.next_action_ms,
                    now_ms,
                    action_surface_only_filter,
                );
            }
            // Once the runtime has seen the client move past wl_surface creation and is waiting
            // for the xdg_wm_base bind to arrive, keep DBus action proof traffic quiet so the app
            // can flush the pending Wayland request that produces XdgRegistryBindIntentObserved.
            if !hold_actions_for_resolution
                && command_line_sent == 0
                && !command_line_priority_active
                && !command_line_stale_fallback_quiet
                && !non_unique_primary_app_fail_open_quiet
                && !post_action_surface_bootstrap_pending
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && !registry_bound_pre_surface_dbus_single_flight
                && !suppress_xdg_bind_pending_surface_probe_pressure
                && (!xdg_surface_role_pending_non_cmdline_quiet
                    || xdg_bound_surface_role_pending_actions_list_probe
                    || xdg_bind_pending_surface_actions_list_proof_ready)
                && !suppress_actions_list_during_single_action_retry
                && !suppress_actions_list_during_post_surface_single_action_handoff
                && (!suppress_xdg_bind_pending_fallback_pressure
                    || xdg_bind_pending_surface_actions_list_proof_ready)
                && (allow_provisional_surface_actions_list
                    || xdg_bind_pending_surface_actions_list_proof_ready)
                && (!provisional_surface_without_xdg_bind
                    || !st.post_surface_actions_list_proof_probe_sent
                    || xdg_bind_pending_surface_actions_list_proof_retry_ready)
                && !hold_no_client_actions_list_until_activate_grace
                && actions_list_discovery_ready
                && actions_list_iface.is_some()
                && st.actions_reply_contract_pending()
                && actions_list_inflight_est < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                && (st.next_actions_list_ms == 0
                    || now_ms == 0
                    || now_ms >= st.next_actions_list_ms)
            {
                let actions_list_iface = actions_list_iface.as_deref().unwrap_or("");
                let (actions_sender_override, action_sender_mode_label) =
                    dbus_actions_sender_override(
                        action_pre_window_progress_stall,
                        actions_list_iface,
                        true,
                        activate_sender_override,
                        activate_sender_mode_label,
                    );
                let (actions_sender_override, action_sender_mode_label) =
                    dbus_sender_override_for_surface_no_xdg_recovery(
                        true,
                        surface_no_xdg_actions_list_sender_recovery_ready,
                        actions_sender_override,
                        action_sender_mode_label,
                    );
                let (actions_sender_override, action_sender_mode_label) = self
                    .resolve_dbus_sender_override(
                        actions_sender_override,
                        action_sender_mode_label,
                    );
                actions_sender_mode_label = action_sender_mode_label;
                let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                    client_idx: idx,
                    wire: DbusMethodCallWire {
                        destination: actions_destination,
                        path: action_path.as_str(),
                        interface: actions_list_iface,
                        member: DBUS_GTK_ACTIONS_LIST_MEMBER,
                        signature: None,
                        body: &[],
                        flags: 0,
                        sender_override: actions_sender_override,
                    },
                    kind: DbusServerCallKind::ActionsList,
                    now_ms,
                    target_pid: pid,
                    target_unique_id: unique_id,
                });
                if serial != 0 {
                    actions_list_sent = actions_list_sent.saturating_add(1);
                    if provisional_surface_without_xdg_bind {
                        st.post_surface_actions_list_proof_probe_sent = true;
                    }
                    if now_ms != 0 {
                        st.next_actions_list_ms =
                            now_ms.saturating_add(DBUS_ACTIVATION_ACTIONS_LIST_INTERVAL_MS);
                    }
                }
            }
            let mut action_sent: u32 = 0;
            let mut action_sent_name = String::new();
            let mut action_reply_probe_sent: u32 = 0;
            let mut action_sent_flags: u8 = 0;
            let mut action_sent_iface = String::new();
            let mut action_sent_member = String::new();
            let mut action_transport_unavailable = false;
            if action_dispatch_ready
                && command_line_sent == 0
                && !command_line_priority_active
                && !command_line_stale_fallback_quiet
                && !non_unique_primary_app_fail_open_quiet
                && !hold_actions_for_resolution
                && !suppress_surface_only_action_resend
                && !post_registry_pre_bind_activate_only_quiet
                && !pre_xdg_bind_registry_handoff_quiet
                && !registry_bound_pre_surface_dbus_single_flight
                && (!pre_surface_handshake_grace_pending
                    || allow_pre_surface_stuck_drop_reply_tracked_action_retry
                    || resolved_pre_surface_single_action_retry)
                && !suppress_provisional_surface_only_action_trigger
                && !suppress_helper_surface_only_action_resend
                && !suppress_post_surface_reply_discovery_pending_action_trigger
                && !suppress_reply_contract_pending_action_trigger
                && !post_surface_fallback_recovery_quiet_active
                && !suppress_xdg_bind_pending_action_trigger
                && (!xdg_surface_role_pending_non_cmdline_quiet || st.actions_from_reply)
                && action_probe_ready
                && !st.actions.is_empty()
                && st.next_action_idx < st.actions.len()
                && inflight_action_trigger < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                && (st.next_action_ms == 0 || now_ms == 0 || now_ms >= st.next_action_ms)
            {
                let single_pre_window_reply_tracked_action =
                    !deterministic_provisional_surface_single_action_probe
                        && (resolved_endpoint_fallback_only_single_action_lock
                            || resolved_pre_surface_single_action_retry
                            || (provisional_surface_retry_window_open
                                && action_pre_window_surface_only_stall
                                && st.has_resolved_endpoint()));
                let single_pre_window_single_action_transport =
                    deterministic_provisional_surface_single_action_probe
                        || single_pre_window_reply_tracked_action;
                let (action_iface, action_member) = if post_surface_fallback_gtk_action_recovery {
                    preferred_post_surface_fallback_recovery_action_transport(&st)
                } else if deterministic_provisional_surface_single_action_probe {
                    preferred_provisional_surface_without_xdg_bind_single_action_transport(&st)
                } else if single_pre_window_reply_tracked_action {
                    preferred_single_action_transport(
                        &st,
                        actions_list_iface.as_ref(),
                        action_pre_window_surface_only_stall,
                    )
                } else {
                    dbus_action_transport_for_dispatch(&st, actions_list_iface.as_ref())
                };
                if action_iface.is_empty() {
                    action_transport_unavailable = true;
                } else {
                    let action_flags = if post_surface_fallback_gtk_action_recovery
                        || deterministic_provisional_surface_single_action_probe
                        || single_pre_window_reply_tracked_action
                    {
                        0
                    } else {
                        dbus_action_flags_for_state(&st, action_pre_window_progress_stall)
                    };
                    let (action_sender_override, action_sender_mode_label) =
                        dbus_actions_sender_override(
                            action_pre_window_progress_stall,
                            action_iface.as_str(),
                            action_flags == 0,
                            activate_sender_override,
                            activate_sender_mode_label,
                        );
                    let (action_sender_override, action_sender_mode_label) = self
                        .resolve_dbus_sender_override(
                            action_sender_override,
                            action_sender_mode_label,
                        );
                    actions_sender_mode_label = action_sender_mode_label;
                    let action_destination = if own_ok {
                        expected.as_str()
                    } else {
                        dest_unique.as_str()
                    };
                    let paired_single_pre_window_no_reply_alt =
                        single_pre_window_reply_tracked_action
                            && provisional_surface_retry_window_open
                            && action_pre_window_surface_only_stall
                            && st.has_resolved_endpoint()
                            && (!deterministic_provisional_surface_single_action_probe
                                || provisional_surface_without_xdg_bind);
                    let alt_action_transport =
                        if deterministic_provisional_surface_fallback_action_probe {
                            None
                        } else if deterministic_provisional_surface_single_action_probe {
                            dbus_reply_probe_alt_action_transport_for_pre_window_progress_stall(
                                &st,
                                action_iface.as_str(),
                                action_member.as_str(),
                            )
                        } else if single_pre_window_reply_tracked_action {
                            if paired_single_pre_window_no_reply_alt {
                                dbus_reply_probe_alt_action_transport_for_pre_window_progress_stall(
                                    &st,
                                    action_iface.as_str(),
                                    action_member.as_str(),
                                )
                            } else {
                                None
                            }
                        } else {
                            dbus_alt_action_transport_for_retry_stall(
                                action_pre_window_progress_stall,
                                &st,
                                action_iface.as_str(),
                                action_member.as_str(),
                            )
                        };
                    let action_burst_budget = if single_pre_window_single_action_transport {
                        1
                    } else {
                        dbus_action_burst_budget(
                            action_pre_window_progress_stall,
                            action_pre_window_surface_only_stall,
                            action_flags != 0,
                        )
                    };
                    for burst_idx in 0..action_burst_budget {
                        if !single_pre_window_single_action_transport
                            && st.next_action_idx >= st.actions.len()
                        {
                            break;
                        }
                        let selected_action_name =
                            if deterministic_provisional_surface_single_action_probe {
                                if post_surface_fallback_gtk_action_recovery {
                                    preferred_post_surface_fallback_recovery_action_name(
                                        st.actions.as_slice(),
                                        st.next_action_idx,
                                    )
                                    .unwrap_or_default()
                                } else {
                                    preferred_provisional_surface_without_xdg_bind_probe_name(
                                        st.actions.as_slice(),
                                        action_iface.as_str(),
                                    )
                                    .unwrap_or_default()
                                }
                            } else if single_pre_window_reply_tracked_action {
                                preferred_reply_tracked_action_probe_name(
                                    st.actions.as_slice(),
                                    st.next_action_idx,
                                    action_pre_window_surface_only_stall,
                                    action_iface.as_str(),
                                    st.actions_from_reply,
                                )
                                .unwrap_or_default()
                            } else {
                                st.actions[st.next_action_idx].clone()
                            };
                        if selected_action_name.is_empty() {
                            break;
                        }
                        if !dbus_action_name_allowed_for_transport(
                            selected_action_name.as_str(),
                            action_iface.as_str(),
                            st.actions_from_reply,
                        ) {
                            if single_pre_window_single_action_transport {
                                break;
                            }
                            st.next_action_idx = st.next_action_idx.saturating_add(1);
                            continue;
                        }
                        if should_hold_surface_only_found_path_unresolved_action_trigger_for_introspect(
                        prioritize_surface_only_found_path_unresolved_introspect,
                        action_iface.as_str(),
                        inflight_intro,
                        intro_sent,
                        selected_action_name.as_str(),
                    ) {
                        break;
                    }
                        let action_name = dbus_action_name_for_transport_send(
                            selected_action_name.as_str(),
                            action_iface.as_str(),
                            st.actions_from_reply,
                        );
                        let action_body = dbus_body_sava_sv(
                            action_name.as_str(),
                            &[("desktop-startup-id", startup_id.as_str())],
                        );
                        let serial = self.queue_dbus_server_method_call(DbusServerMethodCall {
                            client_idx: idx,
                            wire: DbusMethodCallWire {
                                destination: action_destination,
                                path: action_path.as_str(),
                                interface: action_iface.as_str(),
                                member: action_member.as_str(),
                                signature: Some(DBUS_ACTION_ACTIVATE_SIG),
                                body: action_body.as_slice(),
                                flags: action_flags,
                                sender_override: action_sender_override,
                            },
                            kind: DbusServerCallKind::ActionTrigger,
                            now_ms,
                            target_pid: pid,
                            target_unique_id: unique_id,
                        });
                        if serial == 0 {
                            break;
                        }
                        action_sent = action_sent.saturating_add(1);
                        if action_sent_name.is_empty() {
                            action_sent_name = action_name.clone();
                        }
                        if action_sent_iface.is_empty() {
                            action_sent_flags = action_flags;
                            action_sent_iface = action_iface.clone();
                            action_sent_member = action_member.clone();
                        }
                        if deterministic_provisional_surface_single_action_probe {
                            self.dbus_mark_actions_discovery_calls_stale_for_pid(pid, now_ms);
                        }
                        let clamp_resolved_prewindow_new_window_resend =
                            should_clamp_resolved_prewindow_new_window_resend(
                                action_dispatch_ready,
                                action_pre_window_surface_only_stall,
                                action_flags != 0,
                                &st,
                                action_name.as_str(),
                            );
                        if let Some((alt_iface, alt_member)) = alt_action_transport.as_ref() {
                            let alt_action_flags =
                                if deterministic_provisional_surface_single_action_probe
                                    || paired_single_pre_window_no_reply_alt
                                {
                                    0
                                } else {
                                    action_flags
                                };
                            let allow_paired_reply_tracked_alt = action_flags == 0
                                && action_pre_window_progress_stall
                                && st.has_resolved_endpoint();
                            let allow_alt_transport = !clamp_resolved_prewindow_new_window_resend
                                && if alt_action_flags == 0 {
                                    allow_paired_reply_tracked_alt
                                        || inflight_action_trigger
                                            .saturating_add(action_sent as usize)
                                            < DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT
                                } else {
                                    true
                                };
                            if allow_alt_transport {
                                let (alt_sender_override, alt_sender_mode_label) =
                                    dbus_actions_sender_override(
                                        action_pre_window_progress_stall,
                                        alt_iface.as_str(),
                                        alt_action_flags == 0,
                                        activate_sender_override,
                                        activate_sender_mode_label,
                                    );
                                let (alt_sender_override, alt_sender_mode_label) = self
                                    .resolve_dbus_sender_override(
                                        alt_sender_override,
                                        alt_sender_mode_label,
                                    );
                                actions_sender_mode_label = alt_sender_mode_label;
                                let alt_serial =
                                    self.queue_dbus_server_method_call(DbusServerMethodCall {
                                        client_idx: idx,
                                        wire: DbusMethodCallWire {
                                            destination: action_destination,
                                            path: action_path.as_str(),
                                            interface: alt_iface.as_str(),
                                            member: alt_member.as_str(),
                                            signature: Some(DBUS_ACTION_ACTIVATE_SIG),
                                            body: action_body.as_slice(),
                                            flags: alt_action_flags,
                                            sender_override: alt_sender_override,
                                        },
                                        kind: DbusServerCallKind::ActionTrigger,
                                        now_ms,
                                        target_pid: pid,
                                        target_unique_id: unique_id,
                                    });
                                if alt_serial != 0 {
                                    action_sent = action_sent.saturating_add(1);
                                }
                            }
                        }
                        if post_surface_fallback_gtk_action_recovery {
                            st.note_post_surface_fallback_recovery_sent(
                                now_ms,
                                action_name.as_str(),
                            );
                        } else if deterministic_provisional_surface_single_action_probe {
                            st.note_post_surface_action_handoff_sent(now_ms);
                            st.action_reply_probe_sent = true;
                            action_reply_probe_sent = 1;
                        } else if single_pre_window_reply_tracked_action {
                            st.action_reply_probe_sent = true;
                            action_reply_probe_sent = 1;
                        } else {
                            st.next_action_idx = st.next_action_idx.saturating_add(1);
                        }
                        if burst_idx.saturating_add(1) >= action_burst_budget {
                            break;
                        }
                        if action_flags == 0 {
                            break;
                        }
                    }
                    if action_surface_only_filter
                        && should_escalate_surface_only_action_sweep(
                            st.actions.as_slice(),
                            st.next_action_idx,
                        )
                    {
                        let (reseeded_actions, reseeded_next_idx) =
                            reseed_surface_only_action_sweep(DBUS_ACTIVATION_ACTION_MAX_CANDIDATES);
                        st.note_fallback_actions_seeded(reseeded_actions);
                        st.next_action_idx = reseeded_next_idx;
                        action_surface_only_filter = false;
                    }
                    if action_sent != 0
                        && action_flags != 0
                        && !single_pre_window_reply_tracked_action
                        && action_pre_window_progress_stall
                        && st.has_resolved_endpoint()
                        && !st.action_reply_probe_sent
                        && should_issue_reply_tracked_action_probe(
                            st.actions.as_slice(),
                            st.next_action_idx,
                            action_pre_window_surface_only_stall,
                        )
                        && inflight_action_trigger == 0
                        && oldest_action_trigger_ms == 0
                    {
                        let (probe_iface, probe_member) =
                            if !st.alt_actions_activate_iface.is_empty()
                                && !st.alt_actions_activate_member.is_empty()
                            {
                                (
                                    st.alt_actions_activate_iface.clone(),
                                    st.alt_actions_activate_member.clone(),
                                )
                            } else {
                                dbus_action_transport_for_dispatch(&st, actions_list_iface.as_ref())
                            };
                        let probe_action_name = preferred_reply_tracked_action_probe_name(
                            st.actions.as_slice(),
                            st.next_action_idx,
                            action_pre_window_surface_only_stall,
                            probe_iface.as_str(),
                            st.actions_from_reply,
                        )
                        .unwrap_or_default();
                        if !probe_action_name.is_empty() && !probe_iface.is_empty() {
                            let (probe_sender_override, probe_sender_mode_label) =
                                dbus_actions_sender_override(
                                    action_pre_window_progress_stall,
                                    probe_iface.as_str(),
                                    true,
                                    activate_sender_override,
                                    activate_sender_mode_label,
                                );
                            let (probe_sender_override, probe_sender_mode_label) = self
                                .resolve_dbus_sender_override(
                                    probe_sender_override,
                                    probe_sender_mode_label,
                                );
                            actions_sender_mode_label = probe_sender_mode_label;
                            let probe_destination = if own_ok {
                                expected.as_str()
                            } else {
                                dest_unique.as_str()
                            };
                            let probe_body = dbus_body_sava_sv(
                                probe_action_name.as_str(),
                                &[("desktop-startup-id", startup_id.as_str())],
                            );
                            let probe_serial =
                                self.queue_dbus_server_method_call(DbusServerMethodCall {
                                    client_idx: idx,
                                    wire: DbusMethodCallWire {
                                        destination: probe_destination,
                                        path: action_path.as_str(),
                                        interface: probe_iface.as_str(),
                                        member: probe_member.as_str(),
                                        signature: Some(DBUS_ACTION_ACTIVATE_SIG),
                                        body: probe_body.as_slice(),
                                        flags: 0,
                                        sender_override: probe_sender_override,
                                    },
                                    kind: DbusServerCallKind::ActionTrigger,
                                    now_ms,
                                    target_pid: pid,
                                    target_unique_id: unique_id,
                                });
                            if probe_serial != 0 {
                                st.action_reply_probe_sent = true;
                                action_reply_probe_sent = 1;
                                if action_sent_iface.is_empty() {
                                    action_sent_flags = 0;
                                    action_sent_iface = probe_iface.clone();
                                    action_sent_member = probe_member.clone();
                                }
                            }
                        }
                    }
                    if (action_sent != 0 || action_reply_probe_sent != 0) && now_ms != 0 {
                        let next_action_interval_ms =
                            if deterministic_provisional_surface_single_action_probe {
                                DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS
                            } else {
                                dbus_action_step_interval_ms(
                                    action_pre_window_progress_stall,
                                    action_surface_only_filter,
                                )
                            };
                        st.next_action_ms = now_ms.saturating_add(next_action_interval_ms);
                    }
                }
            }
            let _ = flush_dbus_send_queue(&mut self.dbus_clients[idx]);

            // Backoff (keeps logs readable while still converging fast).
            let surface_only_sweep_needs_reseed = action_surface_only_filter
                && should_escalate_surface_only_action_sweep(
                    st.actions.as_slice(),
                    st.next_action_idx,
                );
            let surface_only_action_fast_rekick_pending = action_surface_only_filter
                && !hold_actions_for_resolution
                && !suppress_surface_only_action_resend
                && !suppress_provisional_surface_only_action_trigger
                && !suppress_helper_surface_only_action_resend
                && (!st.actions.is_empty() || surface_only_sweep_needs_reseed);
            let provisional_surface_reply_contract_gap_fast_rekick_pending =
                provisional_surface_reply_contract_gap
                    && !hold_actions_for_resolution
                    && !suppress_helper_surface_only_action_resend
                    && (!st.actions_list_iface.is_empty()
                        || !st.actions_activate_iface.is_empty()
                        || !st.alt_actions_activate_iface.is_empty());
            let probe_only = act_sent == 0 && action_sent == 0;
            st.tries = st.tries.saturating_add(1);
            let delay_ms = dbus_activation_backoff_delay_ms(st.tries, probe_only);
            if now_ms != 0 {
                if inflight_activate_block {
                    st.next_try_ms = max(
                        st.next_try_ms,
                        now_ms.saturating_add(DBUS_ACTIVATION_INFLIGHT_COOLDOWN_MS),
                    );
                    wayland_log!(
                        "[WAYLAND][DBUS][THROTTLE] expected={} peer_pid={} unique=:1.{} tries={} act_round={} inflight_i={} inflight_a={} inflight_p={} next_ms={} delay_ms={} cooldown_ms={} strict_reply={}",
                        expected.as_str(),
                        pid,
                        unique_id,
                        st.tries,
                        st.activate_round,
                        inflight_intro,
                        inflight_activate,
                        inflight_ping,
                        st.next_try_ms,
                        delay_ms,
                        DBUS_ACTIVATION_INFLIGHT_COOLDOWN_MS,
                        if DBUS_ACTIVATION_STRICT_REPLY_TRACKING {
                            1
                        } else {
                            0
                        }
                    );
                } else {
                    st.next_try_ms = now_ms.saturating_add(delay_ms);
                    if actions_fast_rekick_pending
                        || surface_only_action_fast_rekick_pending
                        || provisional_surface_reply_contract_gap_fast_rekick_pending
                    {
                        st.next_try_ms = min(
                            st.next_try_ms,
                            now_ms.saturating_add(DBUS_ACTIVATION_ACTIONS_LIST_REKICK_MS),
                        );
                    }
                    if provisional_surface_reply_contract_gap_fast_rekick_pending {
                        let quiet_deadline_ms = provisional_surface_only_retry_deadline_ms(
                            self.clients.as_slice(),
                            pid,
                            DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_QUIET_MS,
                        );
                        let _ = st.rearm_provisional_surface_reply_contract_rekick(
                            now_ms,
                            quiet_deadline_ms,
                        );
                    }
                    if non_unique_primary_app_fail_open_quiet {
                        st.next_try_ms = max(
                            st.next_try_ms,
                            now_ms.saturating_add(
                                DBUS_ACTIVATION_POST_SURFACE_ACTION_HANDOFF_QUIET_MS,
                            ),
                        );
                    }
                }
            } else {
                st.next_try_ms = 0;
            }
            let action_block_reason = if action_sent != 0 || action_reply_probe_sent != 0 {
                "sent"
            } else if hold_session_manager_bootstrap_dispatch
                && !surface_no_xdg_fdo_session_override
            {
                "session_manager_bootstrap_pending"
            } else if !action_dispatch_ready {
                "dispatch_not_ready"
            } else if hold_actions_for_resolution {
                "hold_actions_for_resolution"
            } else if suppress_surface_only_action_resend {
                "surface_only_resend_suppressed"
            } else if pre_xdg_bind_registry_handoff_quiet {
                "pre_xdg_bind_registry_handoff"
            } else if registry_bound_pre_surface_dbus_single_flight {
                "registry_bound_pre_surface_single_flight"
            } else if post_registry_pre_bind_activate_only_quiet {
                "pre_bind_quiet"
            } else if suppress_xdg_bind_pending_action_trigger && xdg_bind_pending_pre_surface {
                "xdg_bind_pending_pre_surface"
            } else if suppress_xdg_bind_pending_action_trigger {
                "xdg_bind_pending_surface_no_xdg"
            } else if pre_surface_handshake_grace_pending
                && !allow_pre_surface_stuck_drop_reply_tracked_action_retry
                && !resolved_pre_surface_single_action_retry
            {
                "pre_surface_handshake_grace"
            } else if post_surface_fallback_recovery_quiet_active {
                "post_handoff_recovery_sent"
            } else if provisional_surface_unproven_fallback_action_block {
                "fallback_unproven_surface_no_xdg"
            } else if suppress_provisional_surface_only_action_trigger {
                "provisional_surface_gate"
            } else if suppress_helper_surface_only_action_resend {
                "helper_surface_only_resend_suppressed"
            } else if suppress_post_surface_reply_discovery_pending_action_trigger {
                "post_surface_reply_discovery_pending"
            } else if suppress_reply_contract_pending_action_trigger {
                "reply_contract_pending"
            } else if !action_probe_ready {
                "action_probe_not_ready"
            } else if st.actions.is_empty() {
                "actions_empty"
            } else if st.next_action_idx >= st.actions.len() {
                "action_idx_oob"
            } else if inflight_action_trigger >= DBUS_ACTIVATION_INFLIGHT_PER_KIND_LIMIT {
                "action_inflight_limit"
            } else if !(st.next_action_ms == 0 || now_ms == 0 || now_ms >= st.next_action_ms) {
                "next_action_ms_not_elapsed"
            } else if action_transport_unavailable {
                "transport_unavailable"
            } else {
                "ready_but_unsent"
            };
            let action_proof_label = if st.actions_from_reply {
                "reply_backed"
            } else if surface_without_xdg_surface && st.actions_list_reply_stale_count != 0 {
                "actions_list_proof_stale_surface_no_xdg"
            } else if surface_without_xdg_surface
                && st.actions_list_reply_seen_count != 0
                && st.actions_list_reply_selected_count == 0
            {
                "actions_list_proof_empty_surface_no_xdg"
            } else if surface_without_xdg_surface
                && st.post_surface_actions_list_proof_probe_sent
                && st.actions_list_stale_drop_count != 0
            {
                "actions_list_proof_no_reply_surface_no_xdg"
            } else if surface_without_xdg_surface && st.actions_reply_contract_pending() {
                "reply_contract_pending_surface_no_xdg"
            } else if surface_without_xdg_surface {
                "fallback_unproven_surface_no_xdg"
            } else if st.actions_reply_contract_pending() {
                "reply_contract_pending"
            } else {
                "fallback"
            };
            let action_transport_label = if action_sent_iface.is_empty() {
                "none"
            } else {
                action_sent_iface.as_str()
            };
            let single_path_fdo_reason =
                if provisional_surface_fallback_fdo_endpoint_single_action_lock
                    || surface_no_xdg_fdo_handoff_reply_pending
                    || provisional_surface_without_xdg_bind_fdo_endpoint_single_action_lock
                {
                    "post_surface_fdo_bootstrap"
                } else if post_surface_fallback_gtk_action_recovery {
                    "post_handoff_gtk_fallback_recovery"
                } else if post_surface_fallback_recovery_quiet_active {
                    "post_handoff_recovery_sent"
                } else if provisional_surface_unproven_fallback_action_block {
                    "fallback_unproven_surface_no_xdg"
                } else if resolved_endpoint_fallback_only_single_action_lock {
                    "explicit_transport_ready"
                } else if !st.has_resolved_endpoint() {
                    "endpoint_unresolved"
                } else if st.actions_from_reply {
                    "reply_actions"
                } else if !reply_contract_fallback_action_dispatch_ready {
                    "reply_contract_gap"
                } else if suppress_pre_surface_reply_tracked_action_until_first_bind {
                    "pre_surface_first_bind_gate"
                } else if hold_session_manager_bootstrap_dispatch {
                    "session_manager_bootstrap_pending"
                } else if suppress_post_surface_reply_discovery_pending_action_trigger {
                    "post_surface_reply_discovery_pending"
                } else if provisional_surface_reply_contract_gap {
                    "provisional_reply_contract_gap"
                } else if !resolved_endpoint_action_probe_ready {
                    "action_probe_not_ready"
                } else if st.actions_probe_ready() && !explicit_action_transport_dispatch_ready {
                    "transport_unavailable"
                } else if provisional_surface_without_xdg_bind
                    && st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO
                    && !fdo_action_transport_ready
                {
                    "fdo_transport_unavailable"
                } else if !st.actions_probe_ready() {
                    "actions_probe_not_ready"
                } else {
                    "not_armed"
                };
            if command_line_note_sent {
                let _ = st.note_command_line_sent(now_ms);
            }
            if command_line_pre_endpoint_retry_note_sent {
                let _ = st.note_command_line_pre_endpoint_retry_sent(now_ms);
            }
            if command_line_post_resolution_retry_note_sent {
                let _ = st.note_command_line_post_resolution_retry_sent(now_ms);
            }
            self.dbus_activation_state.insert(pid, st.clone());

            wayland_log!(
                "[WAYLAND][DBUS] post_surface_fdo_gate surface_no_xdg={} xdg_bind_pending={} session_ok={} session_pending={} session_reason={} add_match_ms={} get_name_owner_ms={} get_owner_settle={} hold_session_dispatch={} resolved_endpoint={} found_iface_fdo={} actions_from_reply={} actions_fallback_seeded={} actions_reply_seen={} actions_reply_selected={} actions_empty={} actions_known={} stale_drop_budget_ok={} cmdline_wait_for_reply_contract={} fdo_transport_ready={} resolved_endpoint_action_probe_ready={} pre_surface_first_bind_suppress={} action_reply_probe_sent={} handoff_active={} fdo_ready_ex_session={} safe_action={} handoff_semantic_ready={} handoff_action={} cmdline_suppress_reason={} session_override={} candidate={} command_line_dispatch_ready={} suppress_command_line={} cmdline_preempt_blocked={} command_line_sent={} inflight_at={}",
                if surface_without_xdg_surface {
                    1
                } else {
                    0
                },
                if xdg_bind_pending { 1 } else { 0 },
                if allow_session_manager_bootstrap_single_action {
                    1
                } else {
                    0
                },
                if session_manager_bootstrap_pending { 1 } else { 0 },
                if session_manager_get_name_owner_settle {
                    "get_name_owner_settle"
                } else if hold_session_manager_bootstrap_dispatch {
                    "hold_session_dispatch"
                } else if session_manager_bootstrap_pending {
                    "bootstrap_grace"
                } else {
                    "not_pending"
                },
                st.session_manager_add_match_ms,
                st.session_manager_get_name_owner_ms,
                if session_manager_get_name_owner_settle {
                    1
                } else {
                    0
                },
                if hold_session_manager_bootstrap_dispatch {
                    1
                } else {
                    0
                },
                if st.has_resolved_endpoint() { 1 } else { 0 },
                if st.found_iface.as_str() == DBUS_APP_ACTIVATE_IFACE_FDO {
                    1
                } else {
                    0
                },
                if st.actions_from_reply { 1 } else { 0 },
                if st.actions_fallback_seeded { 1 } else { 0 },
                st.actions_list_reply_seen_count,
                st.actions_list_reply_selected_count,
                if st.actions.is_empty() { 1 } else { 0 },
                st.actions.len(),
                if st.actions_list_stale_drop_count
                    >= DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_STALE_DROPS_BEFORE_FALLBACK_ACTION
                {
                    1
                } else {
                    0
                },
                if surface_no_xdg_fdo_cmdline_wait_for_reply_contract {
                    1
                } else {
                    0
                },
                if fdo_action_transport_ready { 1 } else { 0 },
                if resolved_endpoint_action_probe_ready {
                    1
                } else {
                    0
                },
                if suppress_pre_surface_reply_tracked_action_until_first_bind {
                    1
                } else {
                    0
                },
                if st.action_reply_probe_sent { 1 } else { 0 },
                if st.post_surface_action_handoff_active() {
                    1
                } else {
                    0
                },
                if surface_no_xdg_fdo_ready_ex_session {
                    1
                } else {
                    0
                },
                if surface_no_xdg_fdo_handoff_action_candidate {
                    1
                } else {
                    0
                },
                if surface_no_xdg_fdo_handoff_semantic_ready {
                    1
                } else {
                    0
                },
                surface_no_xdg_fdo_handoff_candidate_name.as_str(),
                cmdline_suppress_reason,
                if surface_no_xdg_fdo_session_override {
                    1
                } else {
                    0
                },
                if surface_no_xdg_fdo_fallback_action_handoff_candidate {
                    1
                } else {
                    0
                },
                if st.command_line_dispatch_ready() { 1 } else { 0 },
                if suppress_command_line_for_post_surface_fdo_handoff {
                    1
                } else {
                    0
                },
                if cmdline_preempt_blocked { 1 } else { 0 },
                command_line_sent,
                inflight_action_trigger
            );
            wayland_log!(
                "[WAYLAND][DBUS] activate-tick expected={} peer_pid={} unique=:1.{} try={} act_round={} next_ms={} next_action_ms={} found_path={} found_iface={} last_err={} probe_q={} act_sent={} command_line_sent={} ping_sent={} actions_list_sent={} action_sent={} action_name={} action_block_reason={} action_proof={} action_transport={} action_member={} action_flags=0x{:x} surface_no_xdg={} inflight_i={} inflight_a={} inflight_cl={} inflight_p={} inflight_al={} inflight_at={} oldest_i_ms={} oldest_a_ms={} oldest_cl_ms={} oldest_p_ms={} oldest_al_ms={} oldest_at_ms={} dropped_i={} dropped_a={} dropped_cl={} dropped_p={} dropped_act={} stuck_i_ms={} stuck_a_ms={} stuck_p_ms={} stuck_act_ms={} actions_known={} action_idx={} actions_src={} actions_fallback_seeded={} actions_reply_seen={} actions_reply_selected={} actions_list_stale_drops={} single_path_fdo_lock={} single_path_fdo_reason={} act_mode_dest={} act_mode_sender={} ping_mode_sender={} actions_mode_sender={} ping_path={} relax_found={} bad_activate_probe_sent={} bad_actions_probe_sent={} bad_actions_badargs_probe_sent={} action_reply_probe_sent={}",
                expected.as_str(),
                pid,
                unique_id,
                st.tries,
                st.activate_round,
                st.next_try_ms,
                st.next_action_ms,
                st.found_path.as_str(),
                st.found_iface.as_str(),
                st.last_error.as_str(),
                st.probe_queue.len(),
                act_sent,
                command_line_sent,
                ping_sent,
                actions_list_sent,
                action_sent,
                action_sent_name.as_str(),
                action_block_reason,
                action_proof_label,
                action_transport_label,
                action_sent_member.as_str(),
                action_sent_flags,
                if surface_without_xdg_surface { 1 } else { 0 },
                inflight_intro,
                inflight_activate,
                inflight_command_line,
                inflight_ping,
                inflight_actions_list,
                inflight_action_trigger,
                oldest_intro_ms,
                oldest_activate_ms,
                oldest_command_line_ms,
                oldest_ping_ms,
                oldest_actions_list_ms,
                oldest_action_trigger_ms,
                dropped_intro,
                dropped_activate,
                dropped_command_line,
                dropped_ping,
                dropped_action,
                stuck_intro_ms,
                stuck_activate_ms,
                stuck_ping_ms,
                stuck_action_ms,
                st.actions.len(),
                st.next_action_idx,
                st.actions_provenance_label(),
                if st.actions_fallback_seeded { 1 } else { 0 },
                st.actions_list_reply_seen_count,
                st.actions_list_reply_selected_count,
                st.actions_list_stale_drop_count,
                if resolved_endpoint_fallback_only_single_action_lock {
                    1
                } else {
                    0
                },
                single_path_fdo_reason,
                activate_dest_mode_label,
                activate_sender_mode_label,
                ping_sender_mode_label,
                actions_sender_mode_label,
                ping_path.as_str(),
                if relax_found_endpoint { 1 } else { 0 },
                bad_activate_probe_sent,
                bad_actions_probe_sent,
                bad_actions_badargs_probe_sent,
                action_reply_probe_sent
            );
        }
    }

    fn is_auto_activation_target(name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        if name.starts_with(':') {
            return false;
        }
        if name == DBUS_BUS_NAME || name == DBUS_BUS_UNIQUE_NAME {
            return false;
        }
        // Avoid poking well-known infra services.
        if name.starts_with("org.freedesktop.DBus") {
            return false;
        }
        // Most application IDs are dotted names.
        name.contains('.')
    }

    fn is_expected_app_id_seed_candidate(name: &str) -> bool {
        if !Self::is_auto_activation_target(name) {
            return false;
        }
        // Portal service requests are often emitted during GTK startup and should not
        // replace the target application id used by activation routing.
        if name.starts_with("org.freedesktop.portal.")
            || name.starts_with("org.freedesktop.impl.portal.")
        {
            return false;
        }
        true
    }

    fn seed_expected_activation_path(&mut self, peer_pid: u32, app_id: &str) -> bool {
        if peer_pid == 0 || app_id.is_empty() {
            return false;
        }
        if !self
            .dbus_clients
            .iter()
            .any(|client| client.peer_pid == peer_pid && client.hello_done)
        {
            return false;
        }
        let derived_path = dbus_object_path_from_bus_name(app_id);
        if derived_path.is_empty() || derived_path.as_str() == "/" {
            return false;
        }
        let mut changed = false;
        {
            let state = self.dbus_activation_state.entry(peer_pid).or_default();
            changed = state.seed_expected_gtk_activation_path(derived_path.as_str());
        }
        let stale_calls = self.dbus_mark_activation_calls_stale_for_other_paths(
            peer_pid,
            derived_path.as_str(),
            crate::orchestrator::monotonic_ms(),
        );
        changed || stale_calls != 0
    }

    fn should_defer_hello_auto_activation_without_explicit_hint(
        &self,
        pid: u32,
        owns_expected_name: bool,
    ) -> bool {
        self.expected_app_id_seq == 0
            && self.clients.is_empty()
            && !owns_expected_name
            && pid != 0
            && self.is_runtime_pid(pid)
    }

    fn lookup_bus_property_string_array(&self, property: &str) -> Option<Vec<String>> {
        match property {
            "Features" => Some(self.list_bus_features()),
            "Interfaces" => Some(self.list_bus_interfaces()),
            _ => None,
        }
    }

    fn lookup_connection_unix_pid(&self, asked: &str) -> Option<u32> {
        let owner_unique_id = self.lookup_name_owner_unique_id(asked)?;
        if owner_unique_id == 0 {
            // Bus pseudo-connection (:1.0 / org.freedesktop.DBus)
            return Some(1);
        }
        if owner_unique_id == DBUS_SYNTHETIC_LAUNCHER_UNIQUE_ID {
            return Some(1);
        }
        if let Some(service) = local_dbus_service_spec_for_unique_id(owner_unique_id) {
            return Some(local_dbus_service_virtual_pid(service));
        }
        self.dbus_clients
            .iter()
            .find(|c| c.unique_id == owner_unique_id)
            .map(|c| c.peer_pid)
    }

    fn lookup_connection_unix_uid(&self, asked: &str) -> Option<u32> {
        let owner_unique_id = self.lookup_name_owner_unique_id(asked)?;
        if owner_unique_id == 0 {
            // Current runtime runs as uid=0 in this environment.
            return Some(0);
        }
        if owner_unique_id == DBUS_SYNTHETIC_LAUNCHER_UNIQUE_ID {
            return Some(0);
        }
        if let Some(service) = local_dbus_service_spec_for_unique_id(owner_unique_id) {
            return Some(local_dbus_service_virtual_uid(service));
        }
        self.dbus_clients
            .iter()
            .find(|c| c.unique_id == owner_unique_id)
            .map(|c| c.peer_uid)
    }

    fn release_owned_names_for(&mut self, unique_id: u32) {
        let old_owner = alloc::format!(":1.{}", unique_id);
        let mut released = Vec::new();
        for (name, owner) in self.dbus_owned_names.iter() {
            if owner.owner_unique_id == unique_id {
                released.push(String::from(name.as_str()));
            }
        }
        for name in released.into_iter() {
            self.dbus_owned_names.remove(name.as_str());
            self.dbus_auto_activated_names.remove(name.as_str());
            self.emit_name_owner_changed(name.as_str(), old_owner.as_str(), "", None);
        }
    }

    fn queue_signal_to_unique(&mut self, unique_id: u32, envelope: DbusSignalEnvelope<'_>) {
        let Some(idx) = self.find_dbus_client_index_by_unique_id(unique_id) else {
            return;
        };
        dbus_queue_signal(
            &mut self.dbus_clients[idx],
            envelope.destination,
            envelope.path,
            envelope.interface,
            envelope.member,
            envelope.signature,
            envelope.body,
        );
    }

    fn collect_signal_targets(&self, route: DbusSignalRoute<'_>) -> Vec<u32> {
        let mut targets = BTreeSet::new();
        if let Some(dest) = route.destination {
            if let Some(unique_id) = self.resolve_dbus_destination_unique_id(dest) {
                targets.insert(unique_id);
            }
        } else {
            for client in self.dbus_clients.iter() {
                if !client.hello_done {
                    continue;
                }
                let matched = self
                    .dbus_match_rules
                    .get(&client.unique_id)
                    .map(|rules| {
                        rules.iter().any(|rule| {
                            dbus_signal_rule_matches(
                                rule,
                                DbusSignalMatch {
                                    msg_type: DBUS_MSG_SIGNAL,
                                    sender: route.sender,
                                    interface: route.interface,
                                    member: route.member,
                                    path: route.path,
                                    destination: route.destination,
                                    arg0: route.arg0,
                                },
                            )
                        })
                    })
                    .unwrap_or(false);
                if matched {
                    targets.insert(client.unique_id);
                }
            }
        }
        if let Some(unique_id) = route.force_unique_id {
            if self
                .find_dbus_client_index_by_unique_id(unique_id)
                .is_some()
            {
                targets.insert(unique_id);
            }
        }
        targets.into_iter().collect()
    }

    fn emit_signal(&mut self, request: DbusEmitSignal<'_>) {
        let envelope = request.envelope;
        let targets = self.collect_signal_targets(DbusSignalRoute {
            sender: DBUS_BUS_NAME,
            interface: envelope.interface,
            member: envelope.member,
            path: envelope.path,
            destination: envelope.destination,
            arg0: request.arg0,
            force_unique_id: request.force_unique_id,
        });
        for unique_id in targets.into_iter() {
            self.queue_signal_to_unique(unique_id, envelope);
        }
    }

    fn emit_name_owner_changed(
        &mut self,
        name: &str,
        old_owner: &str,
        new_owner: &str,
        force_unique_id: Option<u32>,
    ) {
        wayland_log!(
            "[WAYLAND][DBUS][SIG] NameOwnerChanged name={} old={} new={} force_uid={}",
            name,
            old_owner,
            new_owner,
            force_unique_id.unwrap_or(0)
        );
        let body = dbus_body_name_owner_changed(name, old_owner, new_owner);
        self.emit_signal(DbusEmitSignal {
            envelope: DbusSignalEnvelope {
                destination: None,
                path: "/org/freedesktop/DBus",
                interface: DBUS_BUS_NAME,
                member: "NameOwnerChanged",
                signature: Some("sss"),
                body: body.as_slice(),
            },
            arg0: Some(name),
            force_unique_id,
        });
    }

    fn emit_name_acquired(&mut self, unique_id: u32, name: &str) {
        wayland_log!(
            "[WAYLAND][DBUS][SIG] NameAcquired unique=:1.{} name={}",
            unique_id,
            name
        );
        let body = dbus_body_string(name);
        let dest = alloc::format!(":1.{}", unique_id);
        self.queue_signal_to_unique(
            unique_id,
            DbusSignalEnvelope {
                destination: Some(dest.as_str()),
                path: "/org/freedesktop/DBus",
                interface: DBUS_BUS_NAME,
                member: "NameAcquired",
                signature: Some("s"),
                body: body.as_slice(),
            },
        );
    }

    fn emit_name_lost(&mut self, unique_id: u32, name: &str) {
        let body = dbus_body_string(name);
        let dest = alloc::format!(":1.{}", unique_id);
        self.queue_signal_to_unique(
            unique_id,
            DbusSignalEnvelope {
                destination: Some(dest.as_str()),
                path: "/org/freedesktop/DBus",
                interface: DBUS_BUS_NAME,
                member: "NameLost",
                signature: Some("s"),
                body: body.as_slice(),
            },
        );
    }

    fn log_dbus_method_call_brief(
        &self,
        client_idx: usize,
        call_no: u32,
        header: &DbusHeaderFields,
        body: &[u8],
    ) {
        // Keep logs bounded; only dump the first N calls to avoid flooding.
        if call_no > 32 {
            return;
        }
        if client_idx >= self.dbus_clients.len() {
            return;
        }
        let client = &self.dbus_clients[client_idx];
        wayland_log!(
            "[WAYLAND][DBUS] call#{} src=:1.{} peer_pid={} dest={} path={} iface={} member={} sig={} body_len={}",
            call_no,
            client.unique_id,
            client.peer_pid,
            header.destination.as_str(),
            header.path.as_str(),
            header.interface.as_str(),
            header.member.as_str(),
            header.signature.as_str(),
            body.len()
        );
    }

    fn log_dbus_bus_query_result(&self, client_idx: usize, member: &str, detail: &str) {
        if client_idx >= self.dbus_clients.len() {
            return;
        }
        let client = &self.dbus_clients[client_idx];
        wayland_log!(
            "[WAYLAND][DBUS][BUSQUERY] member={} peer_pid={} unique=:1.{} {}",
            member,
            client.peer_pid,
            client.unique_id,
            detail
        );
    }

    fn try_handle_local_builtin_method_call(
        &mut self,
        client_idx: usize,
        req_serial: u32,
        header: &DbusHeaderFields,
        body: &[u8],
        reply_destination: &str,
    ) -> bool {
        if client_idx >= self.dbus_clients.len() {
            return false;
        }
        let Some(service) = self.local_dbus_service_for_destination(header.destination.as_str())
        else {
            return false;
        };
        let is_session_client_handle =
            local_session_client_path_matches(service, header.path.as_str());
        if header.path.as_str() != service.object_path && !is_session_client_handle {
            self.queue_dbus_error_reply_with_sender(
                client_idx,
                req_serial,
                reply_destination,
                service.unique_name,
                "org.freedesktop.DBus.Error.UnknownObject",
                "Object does not exist at requested path",
            );
            return true;
        }
        let unique_id = self.dbus_clients[client_idx].unique_id;
        let local_introspect_xml = if is_session_client_handle {
            local_session_client_introspect_xml(service).unwrap_or(service.introspect_xml)
        } else {
            service.introspect_xml
        };
        let local_primary_iface = if is_session_client_handle {
            local_session_client_iface(service).unwrap_or(service.primary_iface)
        } else {
            service.primary_iface
        };
        let resolved_iface = if header.interface.is_empty() {
            match header.member.as_str() {
                "Ping" | "GetMachineId" => DBUS_IFACE_PEER,
                "Introspect" => DBUS_IFACE_INTROSPECTABLE,
                "Get" | "GetAll" | "Set" => DBUS_IFACE_PROPERTIES,
                "EndSessionResponse" | "QueryEndSession" | "CancelEndSession" | "EndSession"
                | "Stop"
                    if is_session_client_handle =>
                {
                    local_primary_iface
                }
                _ => "",
            }
        } else {
            header.interface.as_str()
        };
        wayland_log!(
            "[WAYLAND][DBUS][LOCAL] service={} unique=:1.{} iface={} member={} path={} dest={}",
            service.name,
            unique_id,
            resolved_iface,
            header.member.as_str(),
            header.path.as_str(),
            header.destination.as_str()
        );
        match (resolved_iface, header.member.as_str()) {
            (DBUS_IFACE_PEER, "Ping") => {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    None,
                    &[],
                );
            }
            (DBUS_IFACE_PEER, "GetMachineId") => {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("s"),
                    dbus_body_string(DBUS_DETERMINISTIC_LOCAL_BUS_GUID_HEX).as_slice(),
                );
            }
            (DBUS_IFACE_INTROSPECTABLE, "Introspect") => {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("s"),
                    dbus_body_string(local_introspect_xml).as_slice(),
                );
            }
            (DBUS_IFACE_PROPERTIES, "Get") => {
                let Some((iface_name, prop_name)) = dbus_message_body_two_strings(body) else {
                    self.queue_dbus_error_reply_with_sender(
                        client_idx,
                        req_serial,
                        reply_destination,
                        service.unique_name,
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid Get arguments",
                    );
                    return true;
                };
                match service.kind {
                    LocalDbusServiceKind::PortalDesktop
                        if iface_name.as_str() == DBUS_PORTAL_INHIBIT_IFACE
                            && prop_name.as_str() == "version" =>
                    {
                        let mut body_variant = Vec::new();
                        dbus_push_variant_u32(&mut body_variant, DBUS_PORTAL_INHIBIT_VERSION);
                        self.queue_dbus_method_return_with_sender(
                            client_idx,
                            req_serial,
                            reply_destination,
                            service.unique_name,
                            Some("v"),
                            body_variant.as_slice(),
                        );
                    }
                    _ => {
                        self.queue_dbus_error_reply_with_sender(
                            client_idx,
                            req_serial,
                            reply_destination,
                            service.unique_name,
                            "org.freedesktop.DBus.Error.UnknownProperty",
                            "Unknown property",
                        );
                    }
                }
            }
            (DBUS_IFACE_PROPERTIES, "GetAll") => {
                let iface_name = dbus_message_body_string(body).unwrap_or_default();
                let props = match service.kind {
                    LocalDbusServiceKind::PortalDesktop
                        if iface_name.as_str() == DBUS_PORTAL_INHIBIT_IFACE =>
                    {
                        dbus_body_dict_sv_u32(&[("version", DBUS_PORTAL_INHIBIT_VERSION)])
                    }
                    _ => dbus_body_dict_sv_u32(&[]),
                };
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("a{sv}"),
                    props.as_slice(),
                );
            }
            (DBUS_IFACE_PROPERTIES, "Set") => {
                self.queue_dbus_error_reply_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    "org.freedesktop.DBus.Error.PropertyReadOnly",
                    "Property is read-only",
                );
            }
            (DBUS_PORTAL_INHIBIT_IFACE, "Inhibit")
            | (DBUS_PORTAL_INHIBIT_IFACE, "CreateMonitor")
                if service.kind == LocalDbusServiceKind::PortalDesktop =>
            {
                let handle = self.local_portal_request_handle(unique_id, req_serial);
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("o"),
                    dbus_body_object_path(handle.as_str()).as_slice(),
                );
            }
            (DBUS_PORTAL_INHIBIT_IFACE, "QueryEndResponse")
                if service.kind == LocalDbusServiceKind::PortalDesktop =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    None,
                    &[],
                );
            }
            (iface, "RegisterClient")
                if !is_session_client_handle
                    && iface == service.primary_iface
                    && matches!(
                        service.kind,
                        LocalDbusServiceKind::GnomeSessionManager
                            | LocalDbusServiceKind::XfceSessionManager
                    ) =>
            {
                let handle = self.local_session_client_handle(service, unique_id, req_serial);
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("o"),
                    dbus_body_object_path(handle.as_str()).as_slice(),
                );
            }
            (iface, "UnregisterClient")
                if !is_session_client_handle
                    && iface == service.primary_iface
                    && matches!(
                        service.kind,
                        LocalDbusServiceKind::GnomeSessionManager
                            | LocalDbusServiceKind::XfceSessionManager
                    ) =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    None,
                    &[],
                );
            }
            (iface, "GetId")
                if !is_session_client_handle
                    && iface == service.primary_iface
                    && matches!(
                        service.kind,
                        LocalDbusServiceKind::GnomeSessionManager
                            | LocalDbusServiceKind::XfceSessionManager
                    ) =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("s"),
                    dbus_body_string(service.name).as_slice(),
                );
            }
            (iface, "GetActive")
                if !is_session_client_handle
                    && iface == service.primary_iface
                    && matches!(
                        service.kind,
                        LocalDbusServiceKind::GnomeSessionManager
                            | LocalDbusServiceKind::XfceSessionManager
                    ) =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("b"),
                    dbus_body_bool(true).as_slice(),
                );
            }
            (iface, "GetActive")
                if iface == service.primary_iface
                    && service.kind == LocalDbusServiceKind::GnomeScreenSaver =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("b"),
                    dbus_body_bool(false).as_slice(),
                );
            }
            (iface, "Inhibit")
                if !is_session_client_handle
                    && iface == service.primary_iface
                    && matches!(
                        service.kind,
                        LocalDbusServiceKind::GnomeSessionManager
                            | LocalDbusServiceKind::XfceSessionManager
                    ) =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    Some("u"),
                    dbus_body_u32(req_serial.max(1)).as_slice(),
                );
            }
            (iface, "Uninhibit")
                if !is_session_client_handle
                    && iface == service.primary_iface
                    && matches!(
                        service.kind,
                        LocalDbusServiceKind::GnomeSessionManager
                            | LocalDbusServiceKind::XfceSessionManager
                    ) =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    None,
                    &[],
                );
            }
            (iface, "EndSessionResponse")
            | (iface, "QueryEndSession")
            | (iface, "CancelEndSession")
            | (iface, "EndSession")
            | (iface, "Stop")
                if is_session_client_handle && iface == local_primary_iface =>
            {
                self.queue_dbus_method_return_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    None,
                    &[],
                );
            }
            _ => {
                self.queue_dbus_error_reply_with_sender(
                    client_idx,
                    req_serial,
                    reply_destination,
                    service.unique_name,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "Unknown method",
                );
            }
        }
        true
    }

    fn try_handle_gtk_private_command_line_method_call(
        &mut self,
        client_idx: usize,
        req_serial: u32,
        header: &DbusHeaderFields,
        reply_destination: &str,
    ) -> bool {
        if client_idx >= self.dbus_clients.len() {
            return false;
        }
        if header.path.as_str() != DBUS_APP_COMMAND_LINE_OBJECT_PATH
            || header.interface.as_str() != DBUS_APP_COMMAND_LINE_PRIVATE_IFACE
            || (header.member.as_str() != "Print" && header.member.as_str() != "PrintError")
        {
            return false;
        }
        let expected = self.expected_app_id_label();
        if !expected_non_unique_primary_gtk_app(expected) {
            return false;
        }
        let (client_hello_done, client_peer_pid, client_unique_id, client_unique_name) = {
            let client = &self.dbus_clients[client_idx];
            (
                client.hello_done,
                client.peer_pid,
                client.unique_id,
                client.unique_name(),
            )
        };
        if !client_hello_done || client_peer_pid == 0 {
            return false;
        }
        if !header.sender.is_empty() && header.sender.as_str() != client_unique_name.as_str() {
            return false;
        }
        let private_destination = header.destination.as_str();
        let reply_sender = if private_destination == DBUS_BUS_NAME
            || private_destination == DBUS_BUS_UNIQUE_NAME
        {
            DBUS_BUS_UNIQUE_NAME
        } else if dbus_name_is_synthetic_launcher(private_destination) {
            DBUS_SYNTHETIC_LAUNCHER_UNIQUE_NAME
        } else {
            return false;
        };
        let derived_path = dbus_object_path_from_bus_name(expected);
        if derived_path.is_empty() {
            return false;
        }
        let Some(state) = self.dbus_activation_state.get(&client_peer_pid) else {
            return false;
        };
        if state.command_line_sent_ms == 0
            || (!state.found_path.is_empty()
                && state.found_path.as_str() != derived_path.as_str()
                && !expected_gtk_style_activation_target(
                    expected,
                    derived_path.as_str(),
                    state.found_path.as_str(),
                ))
        {
            return false;
        }
        let tracked_command_line_call = self.dbus_server_calls.values().any(|call| {
            call.kind == DbusServerCallKind::CommandLine
                && !call.stale
                && call.target_pid == client_peer_pid
                && call.target_unique_id == client_unique_id
                && call.interface.as_str() == DBUS_APP_ACTIVATE_IFACE_GTK
                && call.member.as_str() == DBUS_APP_COMMAND_LINE_MEMBER
                && (call.destination.as_str() == expected
                    || call.destination.as_str() == client_unique_name.as_str())
                && (call.path.as_str() == derived_path.as_str()
                    || expected_gtk_style_activation_target(
                        expected,
                        derived_path.as_str(),
                        call.path.as_str(),
                    ))
        });
        if !tracked_command_line_call {
            return false;
        }
        if let Some(state) = self.dbus_activation_state.get_mut(&client_peer_pid) {
            let _ = state.note_command_line_private_callback(crate::orchestrator::monotonic_ms());
        }
        self.queue_dbus_method_return_with_sender(
            client_idx,
            req_serial,
            reply_destination,
            reply_sender,
            None,
            &[],
        );
        wayland_log!(
            "[WAYLAND][DBUS] gtk-command-line-private member={} path={} pid={} unique=:1.{} reply=ok sender={}",
            header.member.as_str(),
            header.path.as_str(),
            client_peer_pid,
            client_unique_id,
            reply_sender
        );
        true
    }

    fn handle_dbus_method_call(
        &mut self,
        client_idx: usize,
        req_serial: u32,
        header: &DbusHeaderFields,
        body: &[u8],
    ) {
        if client_idx >= self.dbus_clients.len() {
            return;
        }
        let (unique_id, hello_done, peer_pid) = {
            let client = &self.dbus_clients[client_idx];
            (client.unique_id, client.hello_done, client.peer_pid)
        };
        let unique_name = alloc::format!(":1.{}", unique_id);
        let reply_destination = if header.sender.is_empty() {
            unique_name.clone()
        } else {
            String::from(header.sender.as_str())
        };
        let is_hello = header.member.as_str() == "Hello";
        if !is_hello && hello_done {
            self.dbus_method_calls = self.dbus_method_calls.saturating_add(1);
            let call_no = self.dbus_method_calls;
            self.log_dbus_method_call_brief(client_idx, call_no, header, body);
            if let Some(state) = self.dbus_activation_state.get_mut(&peer_pid) {
                let _ = state
                    .note_post_surface_action_handoff_progress(crate::orchestrator::monotonic_ms());
            }
        }
        self.dirty = true;
        if !hello_done && !is_hello {
            dbus_queue_error_reply(
                &mut self.dbus_clients[client_idx],
                req_serial,
                Some(reply_destination.as_str()),
                "org.freedesktop.DBus.Error.Failed",
                "Connection has not completed Hello",
            );
            return;
        }
        let destination = header.destination.as_str();
        let is_bus_destination =
            destination == DBUS_BUS_NAME || destination == DBUS_BUS_UNIQUE_NAME;
        if self.try_handle_gtk_private_command_line_method_call(
            client_idx,
            req_serial,
            header,
            reply_destination.as_str(),
        ) {
            return;
        }
        let is_bus_call = header.interface.as_str() == DBUS_BUS_NAME
            || is_bus_destination
            || (destination.is_empty() && header.path.as_str() == DBUS_BUS_OBJECT_PATH);
        if !is_bus_call {
            if self.try_handle_local_builtin_method_call(
                client_idx,
                req_serial,
                header,
                body,
                reply_destination.as_str(),
            ) {
                return;
            }
            self.forward_dbus_method_call(
                client_idx,
                req_serial,
                header,
                body,
                reply_destination.as_str(),
            );
            return;
        }
        match header.member.as_str() {
            "Ping" => {
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    None,
                    &[],
                );
            }
            "GetMachineId" => {
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("s"),
                    dbus_body_string(DBUS_DETERMINISTIC_LOCAL_BUS_GUID_HEX).as_slice(),
                );
            }
            "Introspect" => {
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("s"),
                    dbus_body_string(DBUS_INTROSPECT_XML).as_slice(),
                );
            }
            "Get" => {
                let Some((iface_name, prop_name)) = dbus_message_body_two_strings(body) else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid Get arguments",
                    );
                    return;
                };
                if iface_name.as_str() != DBUS_BUS_NAME {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Unsupported interface in Get",
                    );
                    return;
                }
                let Some(values) = self.lookup_bus_property_string_array(prop_name.as_str()) else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.UnknownProperty",
                        "Unknown property",
                    );
                    return;
                };
                let body_variant = dbus_body_variant_string_array(values.as_slice());
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("v"),
                    body_variant.as_slice(),
                );
            }
            "GetAll" => {
                let iface_name = dbus_message_body_string(body).unwrap_or_default();
                if iface_name.as_str() != DBUS_BUS_NAME {
                    let body_props = dbus_body_dict_sv_string_array(&[]);
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("a{sv}"),
                        body_props.as_slice(),
                    );
                    return;
                }
                let features = self.list_bus_features();
                let interfaces = self.list_bus_interfaces();
                let body_props = dbus_body_dict_sv_string_array(&[
                    ("Features", features.as_slice()),
                    ("Interfaces", interfaces.as_slice()),
                ]);
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("a{sv}"),
                    body_props.as_slice(),
                );
            }
            "Set" => {
                dbus_queue_error_reply(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    "org.freedesktop.DBus.Error.PropertyReadOnly",
                    "Property is read-only",
                );
            }
            "Hello" => {
                if hello_done {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.Failed",
                        "Connection already sent Hello",
                    );
                    return;
                }
                let hello_done_ms;
                {
                    let client = &mut self.dbus_clients[client_idx];
                    hello_done_ms = crate::orchestrator::monotonic_ms();
                    client.hello_done = true;
                    client.hello_done_ms = hello_done_ms;
                    let auth_wait_ms = if client.auth_ready_ms == 0 {
                        0
                    } else {
                        hello_done_ms.saturating_sub(client.auth_ready_ms)
                    };
                    let body_hello = dbus_body_string(unique_name.as_str());
                    #[cfg(feature = "mac-graphics-interaction12")]
                    {
                        client.hello_probe_request = req_serial;
                    }
                    dbus_queue_method_return(
                        client,
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("s"),
                        body_hello.as_slice(),
                    );
                    #[cfg(feature = "mac-graphics-interaction12")]
                    {
                        client.hello_probe_request = 0;
                    }
                    #[cfg(feature = "mac-graphics-interaction12")]
                    crate::runtime::tasks::mac_graphics_gtk::observe_startup_milestone(
                        client.peer_pid,
                        client.unique_id,
                        0,
                    );
                    wayland_log!(
                        "[WAYLAND][DBUS] hello_done fd={} unique={} req_serial={} sendq={} auth_wait_ms={}",
                        client.fd,
                        unique_name.as_str(),
                        req_serial,
                        client.sendq.len(),
                        auth_wait_ms
                    );
                }
                // DBus-activatable / sandboxed GUI apps may be started *for* a well-known name
                // and wait for NameAcquired instead of explicitly RequestName().
                //
                // When import/spawn provides expected_app_id and this connection belongs to the
                // runtime PID, proactively grant the well-known name to match dbus-daemon
                // activation semantics and unblock GTK/GApplication startup.
                let expected = String::from(self.expected_app_id_label());
                if DBUS_GRANT_EXPECTED_NAME_ON_HELLO && !expected.is_empty() {
                    let peer_pid = self.dbus_clients[client_idx].peer_pid;
                    let runtime_pid = self.is_runtime_pid(peer_pid);
                    let runtime_churn_candidate =
                        self.should_keep_activation_pid_despite_runtime_churn(peer_pid);
                    let app_id_match =
                        self.pid_direct_matches_expected_app_id(peer_pid, expected.as_str());
                    let normalized_peer_pid = normalize_peer_pid_to_runtime_tgid(peer_pid);
                    let (bootstrap_fallback_pid, bootstrap_fallback_policy) =
                        self.bootstrap_fallback_target_pid(hello_done_ms);
                    let bootstrap_fallback = self.expected_app_id_seq != 0
                        && normalized_peer_pid != 0
                        && bootstrap_fallback_pid == Some(normalized_peer_pid)
                        && bootstrap_fallback_policy_allows_hello_grant(bootstrap_fallback_policy);
                    let dbus_hello_done_count =
                        self.dbus_clients.iter().filter(|c| c.hello_done).count();
                    let legacy_fallback = DBUS_LEGACY_GRANT_EXPECTED_NAME_ON_HELLO
                        && self.expected_app_id_seq != 0
                        && runtime_pid
                        && (self.runtime_count <= 1
                            || dbus_hello_done_count <= 1
                            || runtime_churn_candidate);
                    let should_grant_expected_name = should_grant_expected_name_on_hello(
                        self.expected_app_id_seq,
                        app_id_match,
                        bootstrap_fallback,
                        legacy_fallback,
                    );
                    if peer_pid != 0 && should_grant_expected_name {
                        let granted =
                            self.ensure_dbus_name_owned_by_unique_id(expected.as_str(), unique_id);
                        if granted {
                            wayland_log!(
                                "[WAYLAND][DBUS] expected_app_id granted_on_hello app_id={} peer_pid={} unique=:1.{} app_id_match={} bootstrap_fallback={} bootstrap_policy={} legacy_fallback={} runtime_churn={} hello_done_count={}",
                                expected.as_str(),
                                peer_pid,
                                unique_id,
                                if app_id_match { 1 } else { 0 },
                                if bootstrap_fallback { 1 } else { 0 },
                                bootstrap_fallback_policy,
                                if legacy_fallback { 1 } else { 0 },
                                if runtime_churn_candidate { 1 } else { 0 },
                                dbus_hello_done_count
                            );
                            let _ = self.seed_expected_activation_path(peer_pid, expected.as_str());
                        }
                    } else {
                        wayland_log!(
                            "[WAYLAND][DBUS][SKIP_EXPECTED_NAME_GRANT] app_id={} peer_pid={} unique=:1.{} runtime_pid={} runtime_churn={} runtime_count={} hello_done_count={} app_id_match={} bootstrap_fallback={} bootstrap_policy={} expected_seq={} legacy_fallback_enabled={}",
                            expected.as_str(),
                            peer_pid,
                            unique_id,
                            if runtime_pid { 1 } else { 0 },
                            if runtime_churn_candidate { 1 } else { 0 },
                            self.runtime_count,
                            dbus_hello_done_count,
                            if app_id_match { 1 } else { 0 },
                            if bootstrap_fallback { 1 } else { 0 },
                            bootstrap_fallback_policy,
                            self.expected_app_id_seq,
                            if DBUS_LEGACY_GRANT_EXPECTED_NAME_ON_HELLO {
                                1
                            } else {
                                0
                            }
                        );
                    }
                }

                // Match bus bootstrap semantics expected by GLib/GTK startup.
                self.emit_name_owner_changed(
                    unique_name.as_str(),
                    "",
                    unique_name.as_str(),
                    Some(unique_id),
                );
                self.emit_name_acquired(unique_id, unique_name.as_str());
            }
            "RequestName" => {
                let Some((asked_name, flags)) = dbus_message_body_string_u32(body) else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid RequestName arguments",
                    );
                    return;
                };
                if asked_name.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                let requester_pid = self.dbus_clients[client_idx].peer_pid;
                let _ = self.maybe_seed_expected_app_id_from_dbus_name(
                    asked_name.as_str(),
                    "dbus_request_name",
                    unique_id,
                    requester_pid,
                );
                let allow_replacement = (flags & DBUS_REQUEST_NAME_ALLOW_REPLACEMENT) != 0;
                let replace_existing = (flags & DBUS_REQUEST_NAME_REPLACE_EXISTING) != 0;
                let mut result = DBUS_REQUEST_NAME_REPLY_EXISTS;
                let mut old_owner = String::new();
                let mut emit_owner_changed = false;
                let mut emit_name_lost_for: Option<u32> = None;
                let mut emit_name_acquired = false;
                if asked_name.as_str() == unique_name.as_str() {
                    result = DBUS_REQUEST_NAME_REPLY_ALREADY_OWNER;
                } else if asked_name.as_str() == DBUS_BUS_NAME {
                    result = DBUS_REQUEST_NAME_REPLY_EXISTS;
                } else if let Some(owner) = self.dbus_owned_names.get(asked_name.as_str()).copied()
                {
                    if owner.owner_unique_id == unique_id {
                        result = DBUS_REQUEST_NAME_REPLY_ALREADY_OWNER;
                        self.dbus_owned_names.insert(
                            asked_name.clone(),
                            DbusOwnedName {
                                owner_unique_id: unique_id,
                                allow_replacement,
                            },
                        );
                    } else if replace_existing && owner.allow_replacement {
                        result = DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER;
                        old_owner = alloc::format!(":1.{}", owner.owner_unique_id);
                        self.dbus_owned_names.insert(
                            asked_name.clone(),
                            DbusOwnedName {
                                owner_unique_id: unique_id,
                                allow_replacement,
                            },
                        );
                        emit_owner_changed = true;
                        emit_name_lost_for = Some(owner.owner_unique_id);
                        emit_name_acquired = true;
                    } else {
                        result = DBUS_REQUEST_NAME_REPLY_EXISTS;
                    }
                } else {
                    result = DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER;
                    self.dbus_owned_names.insert(
                        asked_name.clone(),
                        DbusOwnedName {
                            owner_unique_id: unique_id,
                            allow_replacement,
                        },
                    );
                    emit_owner_changed = true;
                    emit_name_acquired = true;
                }
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("u"),
                    dbus_body_u32(result).as_slice(),
                );
                wayland_log!(
                    "[WAYLAND][DBUS][REQNAME] unique={} asked={} flags=0x{:x} result={} own_changed={} name_acquired={} old_owner={}",
                    unique_name.as_str(),
                    asked_name.as_str(),
                    flags,
                    result,
                    if emit_owner_changed { 1 } else { 0 },
                    if emit_name_acquired { 1 } else { 0 },
                    old_owner.as_str()
                );
                if let Some(old_unique_id) = emit_name_lost_for {
                    self.emit_name_lost(old_unique_id, asked_name.as_str());
                }
                if emit_owner_changed {
                    self.emit_name_owner_changed(
                        asked_name.as_str(),
                        old_owner.as_str(),
                        unique_name.as_str(),
                        Some(unique_id),
                    );
                }
                if emit_name_acquired {
                    self.emit_name_acquired(unique_id, asked_name.as_str());
                }
            }
            "ReleaseName" => {
                let asked_name = dbus_message_body_string(body).unwrap_or_default();
                let result = if asked_name.is_empty() {
                    DBUS_RELEASE_NAME_REPLY_NON_EXISTENT
                } else if let Some(owner) = self.dbus_owned_names.get(asked_name.as_str()).copied()
                {
                    if owner.owner_unique_id != unique_id {
                        DBUS_RELEASE_NAME_REPLY_NOT_OWNER
                    } else {
                        self.dbus_owned_names.remove(asked_name.as_str());
                        self.dbus_auto_activated_names.remove(asked_name.as_str());
                        self.emit_name_lost(unique_id, asked_name.as_str());
                        self.emit_name_owner_changed(
                            asked_name.as_str(),
                            unique_name.as_str(),
                            "",
                            Some(unique_id),
                        );
                        DBUS_RELEASE_NAME_REPLY_RELEASED
                    }
                } else {
                    DBUS_RELEASE_NAME_REPLY_NON_EXISTENT
                };
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("u"),
                    dbus_body_u32(result).as_slice(),
                );
            }
            "AddMatch" => {
                let Some(raw_rule) = dbus_message_body_string(body) else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Expected a match rule string",
                    );
                    return;
                };
                let rule = match dbus_add_match_rule(
                    &mut self.dbus_match_rules,
                    unique_id,
                    raw_rule.as_str(),
                ) {
                    Ok(rule) => rule,
                    Err(error) => {
                        dbus_queue_error_reply(
                            &mut self.dbus_clients[client_idx],
                            req_serial,
                            Some(reply_destination.as_str()),
                            error.name(),
                            error.detail(),
                        );
                        return;
                    }
                };
                let session_manager_watch = dbus_match_rule_is_session_manager_owner_watch(&rule);
                if session_manager_watch {
                    let requester_pid = self.dbus_clients[client_idx].peer_pid;
                    if let Some(state) = self.dbus_activation_state.get_mut(&requester_pid) {
                        let _ = state
                            .note_session_manager_add_match(crate::orchestrator::monotonic_ms());
                    }
                }
                let action_followup = self.pending_action_trace_for_client(client_idx);
                if let Some((pending_serial, pending_pid, pending_fd)) = action_followup {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=followup_call pending_serial={} msg_serial={} reply_to=0 pid={} fd={} member=AddMatch outcome=call owner=-",
                        pending_serial,
                        req_serial,
                        pending_pid,
                        pending_fd
                    );
                }
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    None,
                    &[],
                );
                if let Some((pending_serial, pending_pid, pending_fd)) = action_followup {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=followup_reply_queued pending_serial={} msg_serial={} reply_to={} pid={} fd={} member=AddMatch outcome=ok owner=-",
                        pending_serial,
                        req_serial,
                        req_serial,
                        pending_pid,
                        pending_fd
                    );
                }
                self.log_dbus_bus_query_result(
                    client_idx,
                    "AddMatch",
                    alloc::format!("rule={}", raw_rule.as_str()).as_str(),
                );
            }
            "RemoveMatch" => {
                let Some(raw_rule) = dbus_message_body_string(body) else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Expected a match rule string",
                    );
                    return;
                };
                let removal = dbus_remove_match_rule(
                    &mut self.dbus_match_rules,
                    unique_id,
                    raw_rule.as_str(),
                );
                match removal {
                    Ok(()) => dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        None,
                        &[],
                    ),
                    Err(error) => dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        error.name(),
                        error.detail(),
                    ),
                }
                self.log_dbus_bus_query_result(
                    client_idx,
                    "RemoveMatch",
                    alloc::format!(
                        "rule={} removed={}",
                        raw_rule.as_str(),
                        if removal.is_ok() { 1 } else { 0 }
                    )
                    .as_str(),
                );
            }
            "GetId" => {
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("s"),
                    dbus_body_string(DBUS_DETERMINISTIC_LOCAL_BUS_GUID_HEX).as_slice(),
                );
            }
            "ListNames" => {
                let names = self.list_bus_names();
                let body_names = dbus_body_string_array(names.as_slice());
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("as"),
                    body_names.as_slice(),
                );
            }
            "ListActivatableNames" => {
                let names = self.list_activatable_names();
                let body_names = dbus_body_string_array(names.as_slice());
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("as"),
                    body_names.as_slice(),
                );
                self.log_dbus_bus_query_result(
                    client_idx,
                    "ListActivatableNames",
                    alloc::format!("count={} names={}", names.len(), names.join(",")).as_str(),
                );
            }
            "StartServiceByName" => {
                let Some((asked_name, _flags)) = dbus_message_body_string_u32(body) else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Invalid StartServiceByName arguments",
                    );
                    return;
                };
                if asked_name.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                let requester_pid = self.dbus_clients[client_idx].peer_pid;
                let _ = self.maybe_seed_expected_app_id_from_dbus_name(
                    asked_name.as_str(),
                    "dbus_start_service",
                    unique_id,
                    requester_pid,
                );
                let expected = String::from(self.expected_app_id_label());
                let start_reply = if self.name_has_owner(asked_name.as_str()) {
                    self.log_dbus_bus_query_result(
                        client_idx,
                        "StartServiceByName",
                        alloc::format!(
                            "name={} result=already_running expected={} requester=:1.{}",
                            asked_name.as_str(),
                            expected.as_str(),
                            unique_id
                        )
                        .as_str(),
                    );
                    DBUS_START_REPLY_ALREADY_RUNNING
                } else {
                    self.log_dbus_bus_query_result(
                        client_idx,
                        "StartServiceByName",
                        alloc::format!(
                            "name={} result=service_unknown expected={} requester=:1.{}",
                            asked_name.as_str(),
                            expected.as_str(),
                            unique_id
                        )
                        .as_str(),
                    );
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.ServiceUnknown",
                        "The name is not activatable",
                    );
                    return;
                };
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("u"),
                    dbus_body_u32(start_reply).as_slice(),
                );
            }
            "UpdateActivationEnvironment" | "ReloadConfig" => {
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    None,
                    &[],
                );
            }
            "NameHasOwner" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                let has_owner = self.name_has_owner(asked.as_str());
                dbus_queue_method_return(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    Some("b"),
                    dbus_body_bool(has_owner).as_slice(),
                );
                self.log_dbus_bus_query_result(
                    client_idx,
                    "NameHasOwner",
                    alloc::format!(
                        "name={} has_owner={}",
                        asked.as_str(),
                        if has_owner { 1 } else { 0 }
                    )
                    .as_str(),
                );
            }
            "GetNameOwner" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                let action_followup = self.pending_action_trace_for_client(client_idx);
                if let Some((pending_serial, pending_pid, pending_fd)) = action_followup {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=followup_call pending_serial={} msg_serial={} reply_to=0 pid={} fd={} member=GetNameOwner outcome=call owner={} name={}",
                        pending_serial,
                        req_serial,
                        pending_pid,
                        pending_fd,
                        asked.as_str(),
                        asked.as_str()
                    );
                }
                if dbus_name_is_session_manager(asked.as_str()) {
                    let requester_pid = self.dbus_clients[client_idx].peer_pid;
                    if let Some(state) = self.dbus_activation_state.get_mut(&requester_pid) {
                        let _ = state.note_session_manager_get_name_owner(
                            crate::orchestrator::monotonic_ms(),
                        );
                    }
                }
                if let Some(owner) = self.lookup_name_owner(asked.as_str()) {
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("s"),
                        dbus_body_string(owner.as_str()).as_slice(),
                    );
                    if let Some((pending_serial, pending_pid, pending_fd)) = action_followup {
                        wayland_log!(
                            "[WAYLAND][DBUS] action-wire phase=followup_reply_queued pending_serial={} msg_serial={} reply_to={} pid={} fd={} member=GetNameOwner outcome=ok owner={}",
                            pending_serial,
                            req_serial,
                            req_serial,
                            pending_pid,
                            pending_fd,
                            owner.as_str()
                        );
                    }
                    self.log_dbus_bus_query_result(
                        client_idx,
                        "GetNameOwner",
                        alloc::format!("name={} owner={}", asked.as_str(), owner.as_str()).as_str(),
                    );
                } else {
                    self.log_dbus_bus_query_result(
                        client_idx,
                        "GetNameOwner",
                        alloc::format!("name={} owner=<none>", asked.as_str()).as_str(),
                    );
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                        "Requested name has no owner",
                    );
                    if let Some((pending_serial, pending_pid, pending_fd)) = action_followup {
                        wayland_log!(
                            "[WAYLAND][DBUS] action-wire phase=followup_reply_queued pending_serial={} msg_serial={} reply_to={} pid={} fd={} member=GetNameOwner outcome=no_owner owner=<none>",
                            pending_serial,
                            req_serial,
                            req_serial,
                            pending_pid,
                            pending_fd
                        );
                    }
                }
            }
            "ListQueuedOwners" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                if asked.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                if let Some(owner) = self.lookup_name_owner(asked.as_str()) {
                    let owners = Vec::from([owner]);
                    let body_owners = dbus_body_string_array(owners.as_slice());
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("as"),
                        body_owners.as_slice(),
                    );
                } else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                        "Requested name has no owner",
                    );
                }
            }
            "GetConnectionUnixProcessID" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                if asked.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                if let Some(pid) = self.lookup_connection_unix_pid(asked.as_str()) {
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("u"),
                        dbus_body_u32(pid).as_slice(),
                    );
                } else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                        "Requested name has no owner",
                    );
                }
            }
            "GetConnectionUnixUser" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                if asked.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                if let Some(uid) = self.lookup_connection_unix_uid(asked.as_str()) {
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("u"),
                        dbus_body_u32(uid).as_slice(),
                    );
                } else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                        "Requested name has no owner",
                    );
                }
            }
            "GetConnectionCredentials" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                if asked.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                if let Some(pid) = self.lookup_connection_unix_pid(asked.as_str()) {
                    let uid = self.lookup_connection_unix_uid(asked.as_str()).unwrap_or(0);
                    let body_creds =
                        dbus_body_dict_sv_u32(&[("ProcessID", pid), ("UnixUserID", uid)]);
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("a{sv}"),
                        body_creds.as_slice(),
                    );
                } else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                        "Requested name has no owner",
                    );
                }
            }
            "GetAdtAuditSessionData"
            | "GetConnectionSELinuxSecurityContext"
            | "GetConnectionAppArmorSecurityContext" => {
                let asked = dbus_message_body_string(body).unwrap_or_default();
                if asked.is_empty() {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Requested name is empty",
                    );
                    return;
                }
                if self.name_has_owner(asked.as_str()) {
                    let body_bytes = dbus_body_byte_array(&[]);
                    dbus_queue_method_return(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        Some("ay"),
                        body_bytes.as_slice(),
                    );
                } else {
                    dbus_queue_error_reply(
                        &mut self.dbus_clients[client_idx],
                        req_serial,
                        Some(reply_destination.as_str()),
                        "org.freedesktop.DBus.Error.NameHasNoOwner",
                        "Requested name has no owner",
                    );
                }
            }
            _ => {
                dbus_queue_error_reply(
                    &mut self.dbus_clients[client_idx],
                    req_serial,
                    Some(reply_destination.as_str()),
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "Unknown method",
                );
            }
        }
    }

    fn handle_dbus_incoming_message(&mut self, client_idx: usize, message: DbusIncomingMessage) {
        match message.msg_type {
            DBUS_MSG_METHOD_CALL => self.handle_dbus_method_call(
                client_idx,
                message.serial,
                &message.header,
                message.body.as_slice(),
            ),
            DBUS_MSG_METHOD_RETURN | DBUS_MSG_ERROR => {
                if !self.try_consume_dbus_server_call_reply(client_idx, &message) {
                    self.forward_dbus_peer_message(
                        client_idx,
                        message.msg_type,
                        message.serial,
                        &message.header,
                        message.body.as_slice(),
                    );
                }
            }
            DBUS_MSG_SIGNAL => self.forward_dbus_signal(
                client_idx,
                message.serial,
                &message.header,
                message.body.as_slice(),
            ),
            _ => {}
        }

        // Message Drop closes unforwarded descriptors on EVERY ownership path.
    }

    fn queue_dbus_error_reply(
        &mut self,
        client_idx: usize,
        req_serial: u32,
        destination: &str,
        error_name: &str,
        detail: &str,
    ) {
        if client_idx >= self.dbus_clients.len() {
            return;
        }
        dbus_queue_error_reply(
            &mut self.dbus_clients[client_idx],
            req_serial,
            Some(destination),
            error_name,
            detail,
        );
    }

    fn queue_dbus_method_return_with_sender(
        &mut self,
        client_idx: usize,
        req_serial: u32,
        destination: &str,
        sender: &str,
        signature: Option<&str>,
        body: &[u8],
    ) {
        if client_idx >= self.dbus_clients.len() {
            return;
        }
        dbus_queue_method_return_sender(
            &mut self.dbus_clients[client_idx],
            req_serial,
            Some(destination),
            signature,
            body,
            sender,
        );
    }

    fn queue_dbus_error_reply_with_sender(
        &mut self,
        client_idx: usize,
        req_serial: u32,
        destination: &str,
        sender: &str,
        error_name: &str,
        detail: &str,
    ) {
        if client_idx >= self.dbus_clients.len() {
            return;
        }
        dbus_queue_error_reply_sender(
            &mut self.dbus_clients[client_idx],
            req_serial,
            Some(destination),
            error_name,
            detail,
            sender,
        );
    }

    fn forwarded_dbus_sender(&self, source_unique_id: u32, header_sender: &str) -> String {
        if header_sender == DBUS_BUS_NAME
            || header_sender == DBUS_BUS_UNIQUE_NAME
            || dbus_name_is_synthetic_launcher(header_sender)
        {
            return String::from(header_sender);
        }
        alloc::format!(":1.{}", source_unique_id)
    }

    fn forward_dbus_method_call(
        &mut self,
        source_idx: usize,
        req_serial: u32,
        header: &DbusHeaderFields,
        body: &[u8],
        reply_destination: &str,
    ) {
        if source_idx >= self.dbus_clients.len() {
            return;
        }
        let destination = header.destination.as_str();
        if destination.is_empty() {
            self.queue_dbus_error_reply(
                source_idx,
                req_serial,
                reply_destination,
                "org.freedesktop.DBus.Error.ServiceUnknown",
                "Destination is empty",
            );
            return;
        }
        let Some(target_unique_id) = self.resolve_dbus_destination_unique_id(destination) else {
            self.queue_dbus_error_reply(
                source_idx,
                req_serial,
                reply_destination,
                "org.freedesktop.DBus.Error.ServiceUnknown",
                "The name is not activatable",
            );
            return;
        };
        let Some(target_idx) = self.find_dbus_client_index_by_unique_id(target_unique_id) else {
            self.queue_dbus_error_reply(
                source_idx,
                req_serial,
                reply_destination,
                "org.freedesktop.DBus.Error.ServiceUnknown",
                "The name is not activatable",
            );
            return;
        };
        let source_unique_id = self.dbus_clients[source_idx].unique_id;
        let mut forwarded = header.clone();
        forwarded.sender = self.forwarded_dbus_sender(source_unique_id, header.sender.as_str());
        dbus_queue_forwarded_message(
            &mut self.dbus_clients[target_idx],
            DBUS_MSG_METHOD_CALL,
            req_serial,
            &forwarded,
            body,
        );
    }

    fn forward_dbus_peer_message(
        &mut self,
        source_idx: usize,
        msg_type: u8,
        serial: u32,
        header: &DbusHeaderFields,
        body: &[u8],
    ) {
        if source_idx >= self.dbus_clients.len() {
            return;
        }
        let destination = header.destination.as_str();
        if destination.is_empty() {
            return;
        }
        let Some(target_unique_id) = self.resolve_dbus_destination_unique_id(destination) else {
            return;
        };
        let Some(target_idx) = self.find_dbus_client_index_by_unique_id(target_unique_id) else {
            return;
        };
        let source_unique_id = self.dbus_clients[source_idx].unique_id;
        let mut forwarded = header.clone();
        forwarded.sender = self.forwarded_dbus_sender(source_unique_id, header.sender.as_str());
        dbus_queue_forwarded_message(
            &mut self.dbus_clients[target_idx],
            msg_type,
            serial,
            &forwarded,
            body,
        );
    }

    fn forward_dbus_signal(
        &mut self,
        source_idx: usize,
        serial: u32,
        header: &DbusHeaderFields,
        body: &[u8],
    ) {
        if source_idx >= self.dbus_clients.len() {
            return;
        }
        let source_unique_id = self.dbus_clients[source_idx].unique_id;
        let sender = alloc::format!(":1.{}", source_unique_id);
        let mut forwarded = header.clone();
        forwarded.sender = sender.clone();
        if !header.destination.is_empty() {
            if let Some(target_unique_id) =
                self.resolve_dbus_destination_unique_id(header.destination.as_str())
            {
                if let Some(target_idx) = self.find_dbus_client_index_by_unique_id(target_unique_id)
                {
                    dbus_queue_forwarded_message(
                        &mut self.dbus_clients[target_idx],
                        DBUS_MSG_SIGNAL,
                        serial,
                        &forwarded,
                        body,
                    );
                }
            }
            return;
        }
        let arg0 = dbus_signal_arg0_string(header.signature.as_str(), body);
        let targets = self.collect_signal_targets(DbusSignalRoute {
            sender: sender.as_str(),
            interface: header.interface.as_str(),
            member: header.member.as_str(),
            path: header.path.as_str(),
            destination: None,
            arg0: arg0.as_deref(),
            force_unique_id: None,
        });
        for unique_id in targets.into_iter() {
            if let Some(target_idx) = self.find_dbus_client_index_by_unique_id(unique_id) {
                dbus_queue_forwarded_message(
                    &mut self.dbus_clients[target_idx],
                    DBUS_MSG_SIGNAL,
                    serial,
                    &forwarded,
                    body,
                );
            }
        }
    }

    fn drive_client(&mut self, idx: usize, now_ms: u64) -> bool {
        if idx >= self.clients.len() {
            return false;
        }
        let before_first_surface_ms = self.clients[idx].first_surface_ms;
        let before = client_state_fingerprint(&self.clients[idx]);
        {
            let client = &mut self.clients[idx];
            let before_recv_success_count = client.client_recv_success_count;
            let before_parse_request_decoded_count = client.parse_request_decoded_count;
            if client.accepted_client_pre_registry_trace_active()
                && client.note_accepted_client_pre_registry_drive()
            {
                crate::serial_println!(
                    "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=drive tag={} pid={} fd={} connected_ms={} attach_ms={} recv_buf={} sendq={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} count={}",
                    client.tag,
                    client.pid_hint,
                    client.fd,
                    client.connected_ms,
                    client.first_attach_ms,
                    client.recv_buf.len(),
                    client.sendq.len(),
                    client.parse_request_decoded_count,
                    client.registry_bind_decoded_count,
                    client.first_registry_roundtrip_ms,
                    client.accepted_client_pre_registry_drive_count
                );
            }
            if !flush_send_queue(client, now_ms) {
                crate::serial_println!(
                    "[WAYLAND][IO] disconnect reason=send_pre tag={} pid={} fd={}",
                    client.tag,
                    client.pid_hint,
                    client.fd
                );
                return false;
            }
            if !recv_client_data(client, now_ms) {
                crate::serial_println!(
                    "[WAYLAND][IO] disconnect reason=recv tag={} pid={} fd={}",
                    client.tag,
                    client.pid_hint,
                    client.fd
                );
                return false;
            }
            if !parse_and_dispatch(client, now_ms) {
                crate::serial_println!(
                    "[WAYLAND][IO] disconnect reason=parse tag={} pid={} fd={}",
                    client.tag,
                    client.pid_hint,
                    client.fd
                );
                return false;
            }
            if client.accepted_client_pre_registry_trace_active()
                && client.client_recv_success_count > before_recv_success_count
                && client.parse_request_decoded_count == before_parse_request_decoded_count
                && client.note_accepted_client_pre_registry_parse_no_request()
            {
                crate::serial_println!(
                    "[WAYLAND][IO] kind=accepted_client_pre_registry outcome=parse_no_request tag={} pid={} fd={} connected_ms={} attach_ms={} recv_buf={} sendq={} parsed={} registry_bind_decoded={} first_registry_roundtrip_ms={} recv_success_count={} count={}",
                    client.tag,
                    client.pid_hint,
                    client.fd,
                    client.connected_ms,
                    client.first_attach_ms,
                    client.recv_buf.len(),
                    client.sendq.len(),
                    client.parse_request_decoded_count,
                    client.registry_bind_decoded_count,
                    client.first_registry_roundtrip_ms,
                    client.client_recv_success_count,
                    client.accepted_client_pre_registry_parse_no_request_count
                );
            }
            if !flush_send_queue(client, now_ms) {
                crate::serial_println!(
                    "[WAYLAND][IO] disconnect reason=send_post tag={} pid={} fd={}",
                    client.tag,
                    client.pid_hint,
                    client.fd
                );
                return false;
            }
        }
        let after = client_state_fingerprint(&self.clients[idx]);
        if before != after {
            self.dirty = true;
        }
        if before_first_surface_ms == 0 {
            let (peer_pid, first_surface_ms, provisional_surface_only_candidate) = {
                let client = &self.clients[idx];
                (
                    client.peer_pid,
                    client.first_surface_ms,
                    client_surface_only_provisional_helper_candidate(client),
                )
            };
            if peer_pid != 0 && first_surface_ms != 0 && provisional_surface_only_candidate {
                if let Some(st) = self.dbus_activation_state.get_mut(&peer_pid) {
                    if st.actions_reply_contract_pending()
                        && st.rearm_provisional_surface_reply_contract_rekick(
                            now_ms,
                            provisional_surface_only_retry_deadline_ms(
                                self.clients.as_slice(),
                                peer_pid,
                                DBUS_ACTIVATION_PROVISIONAL_SURFACE_REPLY_CONTRACT_QUIET_MS,
                            ),
                        )
                    {
                        wayland_log!(
                            "[WAYLAND][DBUS] provisional-surface-rekick pid={} now_ms={} next_ms={} next_al_ms={} actions_src={}",
                            peer_pid,
                            now_ms,
                            st.next_try_ms,
                            st.next_actions_list_ms,
                            st.actions_provenance_label()
                        );
                    }
                }
            }
        }
        true
    }

    fn cleanup_client(&mut self, mut client: WaylandClient) {
        crate::drivers::virtio_gpu::restore_cursor(client.tag);
        if client.cursor_request.is_some() {
            crate::drivers::framebuffer::cursor_set_client(None);
        }
        #[cfg(feature = "mac-graphics-workload")]
        {
            client
                .mac_seat
                .outbox
                .invalidate(seat_input::Error::Retired);
            // No keymap FD was imported into this native process. The enrolled
            // owner retains any interrupted delegation and reports known exit.
            crate::runtime::tasks::mac_graphics_keymap_owner::retired(client.tag, client.peer_pid);
        }
        for (&object_id, popup) in client.popups.iter() {
            retire_toplevel_window(client.tag, object_id, popup.window);
        }
        let panel = crate::ui::window::panel_dock::is_panel_app_id(client.app_id_label());
        for (&object_id, toplevel) in client.toplevels.iter() {
            // A panel's window stays with its last picture until a new
            // client of the panel takes it over (`ui::window::panel_dock`).
            // The pools are still mapped here; the picture is copied out.
            if panel
                && toplevel.visible
                && let Some(lease) = toplevel.window
                && crate::ui::window::panel_dock::hold(
                    client.app_id_label(),
                    client.tag,
                    object_id,
                    lease,
                    crate::orchestrator::monotonic_ms(),
                )
            {
                continue;
            }
            retire_toplevel_window(client.tag, object_id, toplevel.window);
        }
        if panel {
            crate::ui::window::panel_dock::forget(client.app_id_label());
        }
        for pool in client.shm_pools.values() {
            // A channel pool (no descriptor) is the channel's page.
            if pool.fd >= 0 && pool.map_addr != 0 && pool.map_len != 0 {
                let _ = unix_socket::unmap_received(pool.map_addr, pool.map_len);
            }
            if pool.fd >= 0 {
                close_runtime_socket_fd(pool.fd);
            }
        }
        while let Some(fd) = client.pending_fds.pop_front() {
            close_runtime_socket_fd(fd);
        }
        while let Some(paste) = client.pastes.pop_front() {
            close_runtime_socket_fd(paste.fd);
        }
        close_runtime_socket_fd(client.fd);
        wayland_log!(
            "[WAYLAND] client disconnected tag={} pid={} app_id={}",
            client.tag,
            client.pid_hint,
            client.app_id_label()
        );
    }

    fn dbus_call_age_stats(&self, now_ms: u64) -> (u32, u32, u32) {
        if self.dbus_server_calls.is_empty() {
            return (0, 0, 0);
        }
        let mut ages: Vec<u64> = Vec::with_capacity(self.dbus_server_calls.len());
        for call in self.dbus_server_calls.values() {
            if call.stale {
                continue;
            }
            let age = if now_ms == 0 || call.sent_ms == 0 {
                0
            } else {
                now_ms.saturating_sub(call.sent_ms)
            };
            ages.push(age);
        }
        if ages.is_empty() {
            return (0, 0, 0);
        }
        ages.sort_unstable();
        let len = ages.len();
        let max_ms = ages[len - 1];
        let rank_ceil = (len * 99).div_ceil(100);
        let p99_idx = rank_ceil.saturating_sub(1).min(len.saturating_sub(1));
        let p99_ms = ages[p99_idx];
        (
            len.min(u32::MAX as usize) as u32,
            p99_ms.min(u32::MAX as u64) as u32,
            max_ms.min(u32::MAX as u64) as u32,
        )
    }

    fn compute_spawn_metrics(&self) -> (u64, bool, u32) {
        let mut spawn_attempt_count = 0u64;
        let mut spawn_inflight = false;
        let mut spawn_last_pid = 0u32;
        for (pid, st) in self.dbus_activation_state.iter() {
            if st.tries != 0 {
                spawn_attempt_count = spawn_attempt_count.max(st.tries as u64);
                spawn_last_pid = *pid;
            }
            if !self.is_runtime_pid(*pid) && (st.activate_started || st.tries != 0) {
                spawn_inflight = true;
                spawn_last_pid = *pid;
            }
        }
        (spawn_attempt_count, spawn_inflight, spawn_last_pid)
    }

    fn observe_spawn_metrics_change(&mut self, now_ms: u64) {
        let (spawn_attempt_count, spawn_inflight, spawn_last_pid) = self.compute_spawn_metrics();
        if spawn_attempt_count == self.observed_spawn_attempt_count
            && spawn_inflight == self.observed_spawn_inflight
        {
            self.observed_spawn_last_pid = spawn_last_pid;
            return;
        }
        let log_pid = if spawn_last_pid != 0 {
            spawn_last_pid
        } else {
            self.observed_spawn_last_pid
        };
        let (tries, activate_started, is_runtime_pid) =
            if let Some(st) = self.dbus_activation_state.get(&log_pid) {
                (st.tries, st.activate_started, self.is_runtime_pid(log_pid))
            } else {
                (0, false, self.is_runtime_pid(log_pid))
            };
        wayland_log!(
            "[WAYLAND][SPAWN] state_changed now_ms={} attempt={} inflight={} prev_attempt={} prev_inflight={} pid={} tries={} activate_started={} is_runtime_pid={}",
            now_ms,
            spawn_attempt_count,
            if spawn_inflight { 1 } else { 0 },
            self.observed_spawn_attempt_count,
            if self.observed_spawn_inflight { 1 } else { 0 },
            log_pid,
            tries,
            if activate_started { 1 } else { 0 },
            if is_runtime_pid { 1 } else { 0 }
        );
        self.observed_spawn_attempt_count = spawn_attempt_count;
        self.observed_spawn_inflight = spawn_inflight;
        self.observed_spawn_last_pid = spawn_last_pid;
    }

    fn observe_stale_session_lingering(&mut self, now_ms: u64) {
        self.reap_stale_dbus_sessions(now_ms);
        let dbus_sessions = self
            .dbus_clients
            .iter()
            .filter(|client| client.hello_done)
            .count() as u32;
        let next = self.runtime_count == 0 && dbus_sessions > 0;
        if next != self.stale_session_lingering {
            wayland_log!(
                "[WAYLAND][RUNTIME] stale_session_changed now_ms={} prev={} next={} runtime_count={} dbus_sessions={}",
                now_ms,
                if self.stale_session_lingering { 1 } else { 0 },
                if next { 1 } else { 0 },
                self.runtime_count,
                dbus_sessions
            );
            self.stale_session_lingering = next;
            self.dirty = true;
        }
    }

    fn has_live_dbus_client_with_peer_pid(&self, excluding_unique_id: u32, pid: u32) -> bool {
        pid != 0
            && self
                .dbus_clients
                .iter()
                .any(|client| client.unique_id != excluding_unique_id && client.peer_pid == pid)
    }

    fn has_recent_bootstrap_fallback_activity(&self, pid: u32, now_ms: u64) -> bool {
        if pid == 0 {
            return false;
        }
        if bootstrap_fallback_pid_still_live(pid) {
            return true;
        }
        if self.dbus_clients.iter().any(|client| {
            client.peer_pid == pid
                && client.hello_done
                && (client.hello_done_ms == 0
                    || now_ms.saturating_sub(client.hello_done_ms)
                        < WAYLAND_DBUS_STALE_SESSION_REAP_AFTER_MS)
        }) {
            return true;
        }
        if let Some(state) = self.dbus_activation_state.get(&pid) {
            if state.first_seen_ms == 0
                || now_ms.saturating_sub(state.first_seen_ms)
                    < WAYLAND_DBUS_STALE_SESSION_REAP_AFTER_MS
            {
                return true;
            }
        }
        self.dbus_server_calls.values().any(|call| {
            !call.stale
                && call.target_pid == pid
                && (call.sent_ms == 0
                    || now_ms.saturating_sub(call.sent_ms)
                        < WAYLAND_DBUS_STALE_SESSION_REAP_AFTER_MS)
        })
    }

    fn fallback_runtime_target_pid(&self, pid: u32) -> Option<u32> {
        if !self.is_runtime_pid(pid) && !self.should_keep_activation_pid_despite_runtime_churn(pid)
        {
            return None;
        }
        Some(normalize_peer_pid_to_runtime_tgid(pid))
    }

    fn bootstrap_fallback_target_pid(&self, now_ms: u64) -> (Option<u32>, &'static str) {
        if !WAYLAND_BOOTSTRAP_PROGRESS_HANDOFF_FALLBACK_ENABLED {
            let _ = now_ms;
            return (None, "disabled");
        }
        let expected = self.expected_app_id_label();
        if self.expected_app_id_seq != 0 && !expected.is_empty() {
            for client in self.dbus_clients.iter() {
                if client.hello_done
                    && client.peer_pid != 0
                    && self.pid_direct_matches_expected_app_id(client.peer_pid, expected)
                    && self.has_recent_bootstrap_fallback_activity(client.peer_pid, now_ms)
                {
                    if let Some(pid) = self.fallback_runtime_target_pid(client.peer_pid) {
                        return (Some(pid), "expected_app_id_match");
                    }
                }
            }
        }
        if self.observed_spawn_last_pid != 0
            && self.has_recent_bootstrap_fallback_activity(self.observed_spawn_last_pid, now_ms)
        {
            if let Some(pid) = self.fallback_runtime_target_pid(self.observed_spawn_last_pid) {
                return (Some(pid), "spawn_last_pid");
            }
        }
        let mut hello_pids = BTreeSet::new();
        for client in self.dbus_clients.iter() {
            if client.hello_done && client.peer_pid != 0 {
                hello_pids.insert(client.peer_pid);
            }
        }
        if hello_pids.len() == 1 {
            let pid = hello_pids.into_iter().next().unwrap_or(0);
            if self.has_recent_bootstrap_fallback_activity(pid, now_ms) {
                if let Some(pid) = self.fallback_runtime_target_pid(pid) {
                    return (Some(pid), "single_hello_pid");
                }
            }
        }
        (None, "none")
    }

    fn reap_stale_dbus_sessions(&mut self, now_ms: u64) {
        if self.runtime_count != 0 || now_ms == 0 {
            return;
        }
        let mut stale_indices = Vec::new();
        for (idx, client) in self.dbus_clients.iter().enumerate() {
            if !client.hello_done
                || client.hello_done_ms == 0
                || now_ms.saturating_sub(client.hello_done_ms)
                    < WAYLAND_DBUS_STALE_SESSION_REAP_AFTER_MS
            {
                continue;
            }
            if bootstrap_fallback_pid_still_live(client.peer_pid) {
                continue;
            }
            let inflight = self.dbus_server_calls.values().any(|call| {
                call.target_unique_id == client.unique_id || call.target_pid == client.peer_pid
            });
            if inflight {
                continue;
            }
            if let Some(state) = self.dbus_activation_state.get(&client.peer_pid) {
                if state.first_seen_ms != 0
                    && now_ms.saturating_sub(state.first_seen_ms)
                        < WAYLAND_DBUS_STALE_SESSION_REAP_AFTER_MS
                {
                    continue;
                }
            }
            stale_indices.push(idx);
        }
        for idx in stale_indices.into_iter().rev() {
            let client = self.dbus_clients.remove(idx);
            wayland_log!(
                "[WAYLAND][DBUS] stale-session reap unique=:1.{} pid={} hello_done_ms={} runtime_count={}",
                client.unique_id,
                client.peer_pid,
                client.hello_done_ms,
                self.runtime_count
            );
            self.cleanup_dbus_client(client);
        }
    }

    fn prepare_state_emit_if_needed(&mut self, now_ms: u64) -> Option<WaylandRuntimeStatePublish> {
        if !self.dirty
            && now_ms != 0
            && now_ms.saturating_sub(self.last_state_emit_ms) < WAYLAND_STATE_EMIT_MS
        {
            return None;
        }
        let snapshot = self.snapshot();
        let state_updated_at_ms = if self.dirty {
            max(now_ms, self.last_state_emit_ms.saturating_add(1))
        } else {
            self.last_state_emit_ms
        };
        let body = build_wayland_runtime_state_body(snapshot, state_updated_at_ms);
        let same_body = body == self.last_state_body;
        self.last_state_body = body.clone();
        self.last_state_emit_ms = state_updated_at_ms;
        self.dirty = false;
        Some(WaylandRuntimeStatePublish {
            body,
            snapshot,
            state_updated_at_ms,
            same_body,
        })
    }

    fn snapshot(&self) -> WaylandRuntimeSnapshot {
        let mut snap = WaylandRuntimeSnapshot::empty();
        let now_ms = crate::orchestrator::monotonic_ms();
        let expected_app_id = self.expected_app_id_label();
        let mut has_live_expected_client = expected_app_id.is_empty();
        snap.listener_ready = self.listener_ready;
        snap.ready_epoch = self.ready_epoch;
        snap.ready_set_ms = self.ready_set_ms;
        snap.ready_signal_count = self.ready_signal_count;
        snap.runtime_register_attempt_count = self.runtime_register_attempt_count;
        snap.runtime_register_last_err = self.runtime_register_last_err;
        snap.attach_attempt_count = self.attach_attempt_count;
        snap.attach_success_count = self.attach_success_count;
        snap.attach_fail_count = self.attach_fail_count;
        snap.attach_last_err = self.attach_last_err;
        snap.attach_last_accept_ms = self.attach_last_accept_ms;
        snap.first_attach_ms = self.first_attach_ms;
        snap.first_surface_ms = self.first_surface_ms;
        snap.first_xdg_surface_ms = self.first_xdg_surface_ms;
        snap.first_toplevel_ms = self.first_toplevel_ms;
        snap.first_configure_ms = self.first_configure_ms;
        snap.first_ack_ms = self.first_ack_ms;
        snap.first_commit_ms = self.first_commit_ms;
        snap.first_map_ms = self.first_map_ms;
        snap.runtime_count = self.runtime_count;
        snap.runtime_stats_fetch_fail_count = self.runtime_stats_fetch_fail_count;
        snap.runtime_excluded_reserved_count = self.runtime_excluded_reserved_count;
        snap.runtime_excluded_non_tgid_count = self.runtime_excluded_non_tgid_count;
        let (spawn_attempt_count, spawn_inflight, spawn_last_pid) = self.compute_spawn_metrics();
        snap.spawn_attempt_count = spawn_attempt_count;
        snap.spawn_inflight = spawn_inflight;
        snap.spawn_last_pid = spawn_last_pid;
        snap.lead_pid = self.lead_pid;
        snap.aux_pid = self.aux_pid;
        snap.aux2_pid = self.aux2_pid;
        snap.lead_state = self.lead_state;
        snap.total_clients = self.clients.len() as u32;
        snap.dbus_client_peers = self.dbus_clients.len() as u32;
        snap.dbus_sessions = self
            .dbus_clients
            .iter()
            .filter(|client| client.hello_done)
            .count() as u32;
        snap.stale_session_lingering = self.stale_session_lingering;
        snap.dbus_method_calls = self.dbus_method_calls;
        let (dbus_inflight_calls, dbus_call_age_p99_ms, dbus_call_age_max_ms) =
            self.dbus_call_age_stats(now_ms);
        snap.dbus_inflight_calls = dbus_inflight_calls;
        snap.dbus_call_age_p99_ms = dbus_call_age_p99_ms;
        snap.dbus_call_age_max_ms = dbus_call_age_max_ms;
        snap.session_services_external =
            self.session_services_mode == SessionServicesMode::External;
        #[cfg(not(test))]
        if let Ok(fwd_state) = kagiroi_rt::linux_forward::get_state() {
            snap.linux_fwd_mode = fwd_state.mode;
            snap.linux_fwd_mask = fwd_state.forward_mask;
            snap.linux_fwd_bound_pid = fwd_state.bound_server_pid;
            snap.linux_fwd_forwarded_calls = fwd_state.forwarded_calls;
            snap.linux_fwd_fallback_calls = fwd_state.fallback_calls;
        }
        let (frame_total, _, _) = ui_runtime::last_frame_us();
        let (frame_p95, frame_p99) = ui_runtime::frame_latency_p95_p99_us();
        snap.frame_total_us = frame_total;
        snap.frame_p95_us = frame_p95;
        snap.frame_p99_us = frame_p99;
        snap.bootstrap_progress_handoff_total = self.bootstrap_progress_handoff_total;
        snap.bootstrap_progress_handoff_ran = self.bootstrap_progress_handoff_ran;
        snap.bootstrap_progress_handoff_throttle = self.bootstrap_progress_handoff_throttle;
        snap.bootstrap_progress_handoff_busy = self.bootstrap_progress_handoff_busy;
        snap.bootstrap_progress_handoff_error = self.bootstrap_progress_handoff_error;
        snap.bootstrap_throttle_streak = self.bootstrap_throttle_streak;
        snap.bootstrap_last_pid = self.bootstrap_last_pid;
        snap.bootstrap_last_outcome = self.bootstrap_last_outcome;
        snap.bootstrap_last_ms = self.bootstrap_last_ms;

        for (idx, client) in self.clients.iter().enumerate() {
            snap.total_surfaces_concrete = snap
                .total_surfaces_concrete
                .saturating_add(client.surfaces.len() as u32);
            snap.total_toplevels_concrete = snap
                .total_toplevels_concrete
                .saturating_add(client.toplevels.len() as u32);
            snap.mapped_surfaces = snap.mapped_surfaces.saturating_add(
                client
                    .surfaces
                    .values()
                    .filter(|surface| surface.mapped)
                    .count() as u32,
            );
            let commit_total = client_total_commits(client);
            snap.total_commits = snap.total_commits.saturating_add(commit_total);
            snap.portal_sessions = snap.portal_sessions.saturating_add(client.portal_events);
            snap.ime_events = snap.ime_events.saturating_add(client.ime_events);
            if client_has_mapped_surface(client) {
                snap.ime_active = true;
            }
            let client_app_id = self.resolved_client_app_id(client);
            let client_app_id_matched = if expected_app_id.is_empty() {
                true
            } else {
                !client_app_id.is_empty() && client_app_id == expected_app_id
            };
            if client_app_id_matched {
                has_live_expected_client = true;
            }
            let client_configured = client_is_configured(client);
            let window_progress = client_window_progress(client);
            let client_window_ready = client_has_window_ready_fsm(client) && client_app_id_matched;
            if client_configured {
                snap.configured_clients = snap.configured_clients.saturating_add(1);
            }
            if window_progress {
                snap.window_progress_clients = snap.window_progress_clients.saturating_add(1);
            }
            if client_window_ready {
                snap.window_ready_clients = snap.window_ready_clients.saturating_add(1);
            }
            if idx < snap.clients.len() {
                let mut entry = WaylandClientSnapshot::empty();
                entry.pid = self.snapshot_client_pid(client);
                entry.state = client.state_hint;
                entry.surface_count = client.surfaces.len() as u32;
                entry.toplevel_count = client.toplevels.len() as u32;
                entry.first_xdg_global_queued_ms = client.first_xdg_global_queued_ms;
                entry.first_xdg_global_flushed_ms = client.first_xdg_global_flushed_ms;
                entry.first_registry_roundtrip_ms = client.first_registry_roundtrip_ms;
                entry.first_registry_bind_ms = client.first_registry_bind_ms;
                entry.first_xdg_registry_bind_ms = client.first_xdg_registry_bind_ms;
                entry.xdg_global_queued_count = client.xdg_global_queued_count;
                entry.xdg_global_flushed_count = client.xdg_global_flushed_count;
                entry.xdg_client_request_after_global_flushed_count =
                    client.xdg_client_request_after_global_flushed_count;
                entry.client_recv_attempt_count = client.client_recv_attempt_count;
                entry.client_recv_pre_bind_attempt_count =
                    client.client_recv_pre_bind_attempt_count;
                entry.client_recv_eof_count = client.client_recv_eof_count;
                entry.client_recv_error_count = client.client_recv_error_count;
                entry.last_recv_attempt_ms = client.last_recv_attempt_ms;
                entry.client_recv_success_count = client.client_recv_success_count;
                entry.client_recv_bytes_total = client.client_recv_bytes_total;
                entry.client_recv_buf_before_last = client.client_recv_buf_before_last;
                entry.client_recv_buf_after_last = client.client_recv_buf_after_last;
                entry.client_recv_fd_count_total = client.client_recv_fd_count_total;
                entry.client_recv_pending_fd_last = client.client_recv_pending_fd_last;
                entry.client_recv_pre_bind_success_count =
                    client.client_recv_pre_bind_success_count;
                entry.client_recv_wouldblock_pre_bind_count =
                    client.client_recv_wouldblock_pre_bind_count;
                entry.client_recv_post_xdg_bind_success_count =
                    client.client_recv_post_xdg_bind_success_count;
                entry.client_recv_wouldblock_post_xdg_bind_count =
                    client.client_recv_wouldblock_post_xdg_bind_count;
                entry.parse_complete_header_count = client.parse_complete_header_count;
                entry.parse_incomplete_frame_count = client.parse_incomplete_frame_count;
                entry.parse_request_decoded_count = client.parse_request_decoded_count;
                entry.parse_registry_bind_raw_count = client.parse_registry_bind_raw_count;
                entry.parse_unknown_object_opcode_count = client.parse_unknown_object_opcode_count;
                entry.parse_pre_bind_complete_header_count =
                    client.parse_pre_bind_complete_header_count;
                entry.parse_pre_bind_incomplete_frame_count =
                    client.parse_pre_bind_incomplete_frame_count;
                entry.parse_pre_bind_request_decoded_count =
                    client.parse_pre_bind_request_decoded_count;
                entry.parse_pre_bind_registry_bind_raw_count =
                    client.parse_pre_bind_registry_bind_raw_count;
                entry.parse_pre_bind_unknown_object_opcode_count =
                    client.parse_pre_bind_unknown_object_opcode_count;
                entry.parse_post_xdg_bind_complete_header_count =
                    client.parse_post_xdg_bind_complete_header_count;
                entry.parse_post_xdg_bind_request_decoded_count =
                    client.parse_post_xdg_bind_request_decoded_count;
                entry.parse_post_xdg_bind_unknown_object_opcode_count =
                    client.parse_post_xdg_bind_unknown_object_opcode_count;
                entry.registry_bind_decoded_count = client.registry_bind_decoded_count;
                entry.xdg_registry_bind_decoded_count = client.xdg_registry_bind_decoded_count;
                entry.registry_bind_accepted_count = client.registry_bind_accepted_count;
                entry.registry_bind_rejected_count = client.registry_bind_rejected_count;
                entry.xdg_registry_bind_attempt_count = client.xdg_registry_bind_attempt_count;
                entry.xdg_registry_bind_accepted_count = client.xdg_registry_bind_accepted_count;
                entry.xdg_registry_bind_rejected_count = client.xdg_registry_bind_rejected_count;
                entry.xdg_registry_bind_malformed_count = client.xdg_registry_bind_malformed_count;
                entry.xdg_get_xdg_surface_attempt_count = client.xdg_get_xdg_surface_attempt_count;
                entry.xdg_get_toplevel_attempt_count = client.xdg_get_toplevel_attempt_count;
                entry.window_ready_proof_count = client.window_ready_proof_count;
                entry.last_window_ready_wm_base_id = client.last_window_ready_wm_base_id;
                entry.last_window_ready_wl_surface_id = client.last_window_ready_wl_surface_id;
                entry.last_window_ready_xdg_surface_id = client.last_window_ready_xdg_surface_id;
                entry.last_window_ready_toplevel_id = client.last_window_ready_toplevel_id;
                entry.last_window_ready_configured_serial =
                    client.last_window_ready_configured_serial;
                entry.last_window_ready_acked_serial = client.last_window_ready_acked_serial;
                entry.last_window_ready_commit_sequence = client.last_window_ready_commit_sequence;
                entry.commit_count = commit_total;
                entry.active = client_has_mapped_surface(client);
                entry.configured = client_configured;
                entry.window_ready = client_window_ready;
                entry.portal_events = client.portal_events;
                entry.ime_events = client.ime_events;
                entry.dbus_events = client.dbus_events;
                entry.set_app_id(client_app_id);
                snap.clients[idx] = entry;
            }
        }
        snap.total_surfaces = snap.total_surfaces_concrete;
        snap.total_toplevels = snap.total_toplevels_concrete;
        if snap.total_surfaces == 0 && snap.first_surface_ms != 0 && has_live_expected_client {
            snap.total_surfaces_inferred = 1;
            snap.total_surfaces = 1;
        }
        if snap.total_toplevels == 0 && snap.first_toplevel_ms != 0 && has_live_expected_client {
            snap.total_toplevels_inferred = 1;
            snap.total_toplevels = 1;
        }
        snap.client_count = min(self.clients.len(), snap.clients.len()) as u8;

        let lead_app = self
            .clients
            .iter()
            .find(|client| client.pid_hint != 0 && client.pid_hint == self.lead_pid)
            .map(|client| self.resolved_client_app_id(client))
            .or_else(|| {
                self.clients
                    .iter()
                    .map(|client| self.resolved_client_app_id(client))
                    .find(|value| !value.is_empty())
            })
            .unwrap_or("");
        if !lead_app.is_empty() {
            snap.set_lead_app_id(lead_app);
        }
        snap
    }

    fn snapshot_client_pid(&self, client: &WaylandClient) -> u32 {
        if client.peer_pid != 0
            && (self.is_runtime_pid(client.peer_pid)
                || client_pre_window_progress_pid_pinned(client))
        {
            return normalize_peer_pid_to_runtime_tgid(client.peer_pid);
        }
        if client.pid_hint != 0 {
            return client.pid_hint;
        }
        0
    }
}

fn build_wayland_runtime_state_body(
    snapshot: WaylandRuntimeSnapshot,
    state_updated_at_ms: u64,
) -> String {
    let mut body = String::new();
    let _ = write!(
        body,
        "v=1\nupdated_at_ms={}\nlistener_ready={}\nready_epoch={}\nready_set_ms={}\nready_signal_count={}\nruntime_register_attempt_count={}\nruntime_register_last_err={}\nattach_attempt_count={}\nattach_success_count={}\nattach_fail_count={}\nattach_last_err={}\nattach_last_accept_ms={}\nfirst_attach_ms={}\nfirst_surface_ms={}\nfirst_xdg_surface_ms={}\nfirst_toplevel_ms={}\nfirst_configure_ms={}\nfirst_ack_ms={}\nfirst_commit_ms={}\nfirst_map_ms={}\nruntime_count={}\nruntime_stats_fetch_fail_count={}\nruntime_excluded_reserved_count={}\nruntime_excluded_non_tgid_count={}\nspawn_attempt_count={}\nspawn_inflight={}\nspawn_last_pid={}\nlead_pid={}\naux_pid={}\naux2_pid={}\nlead_state={}\nclients={}\nsurfaces={}\nsurfaces_concrete={}\nsurfaces_inferred={}\ntoplevels={}\ntoplevels_concrete={}\ntoplevels_inferred={}\nmapped_surfaces={}\ncommits={}\nconfigured_clients={}\nwindow_progress_clients={}\nwindow_ready_clients={}\nportal_sessions={}\nime_events={}\nime_active={}\ndbus_client_peers={}\ndbus_sessions={}\nstale_session_lingering={}\ndbus_method_calls={}\ndbus_inflight_calls={}\ndbus_call_age_p99_ms={}\ndbus_call_age_max_ms={}\nsession_services_mode={}\nlinux_fwd_mode={}\nlinux_fwd_mask={}\nlinux_fwd_bound_pid={}\nlinux_fwd_forwarded_calls={}\nlinux_fwd_fallback_calls={}\n",
        state_updated_at_ms,
        if snapshot.listener_ready { 1 } else { 0 },
        snapshot.ready_epoch,
        snapshot.ready_set_ms,
        snapshot.ready_signal_count,
        snapshot.runtime_register_attempt_count,
        snapshot.runtime_register_last_err,
        snapshot.attach_attempt_count,
        snapshot.attach_success_count,
        snapshot.attach_fail_count,
        snapshot.attach_last_err,
        snapshot.attach_last_accept_ms,
        snapshot.first_attach_ms,
        snapshot.first_surface_ms,
        snapshot.first_xdg_surface_ms,
        snapshot.first_toplevel_ms,
        snapshot.first_configure_ms,
        snapshot.first_ack_ms,
        snapshot.first_commit_ms,
        snapshot.first_map_ms,
        snapshot.runtime_count,
        snapshot.runtime_stats_fetch_fail_count,
        snapshot.runtime_excluded_reserved_count,
        snapshot.runtime_excluded_non_tgid_count,
        snapshot.spawn_attempt_count,
        if snapshot.spawn_inflight { 1 } else { 0 },
        snapshot.spawn_last_pid,
        snapshot.lead_pid,
        snapshot.aux_pid,
        snapshot.aux2_pid,
        proc_state_label(snapshot.lead_state),
        snapshot.total_clients,
        snapshot.total_surfaces,
        snapshot.total_surfaces_concrete,
        snapshot.total_surfaces_inferred,
        snapshot.total_toplevels,
        snapshot.total_toplevels_concrete,
        snapshot.total_toplevels_inferred,
        snapshot.mapped_surfaces,
        snapshot.total_commits,
        snapshot.configured_clients,
        snapshot.window_progress_clients,
        snapshot.window_ready_clients,
        snapshot.portal_sessions,
        snapshot.ime_events,
        if snapshot.ime_active { 1 } else { 0 },
        snapshot.dbus_client_peers,
        snapshot.dbus_sessions,
        if snapshot.stale_session_lingering {
            1
        } else {
            0
        },
        snapshot.dbus_method_calls,
        snapshot.dbus_inflight_calls,
        snapshot.dbus_call_age_p99_ms,
        snapshot.dbus_call_age_max_ms,
        if snapshot.session_services_external {
            "external"
        } else {
            "integrated"
        },
        snapshot.linux_fwd_mode,
        snapshot.linux_fwd_mask,
        snapshot.linux_fwd_bound_pid,
        snapshot.linux_fwd_forwarded_calls,
        snapshot.linux_fwd_fallback_calls
    );
    let _ = write!(
        body,
        "bootstrap_progress_handoff_total={}\nbootstrap_progress_handoff_ran={}\nbootstrap_progress_handoff_throttle={}\nbootstrap_progress_handoff_busy={}\nbootstrap_progress_handoff_error={}\nbootstrap_throttle_streak={}\nbootstrap_last_pid={}\nbootstrap_last_outcome={}\nbootstrap_last_ms={}\n",
        snapshot.bootstrap_progress_handoff_total,
        snapshot.bootstrap_progress_handoff_ran,
        snapshot.bootstrap_progress_handoff_throttle,
        snapshot.bootstrap_progress_handoff_busy,
        snapshot.bootstrap_progress_handoff_error,
        snapshot.bootstrap_throttle_streak,
        snapshot.bootstrap_last_pid,
        bootstrap_outcome_label(snapshot.bootstrap_last_outcome),
        snapshot.bootstrap_last_ms
    );
    for idx in 0..(snapshot.client_count as usize).min(snapshot.clients.len()) {
        let entry = snapshot.clients[idx];
        let _ = write!(
            body,
            "client.{}.pid={}\nclient.{}.state={}\nclient.{}.app_id={}\nclient.{}.surface_count={}\nclient.{}.toplevel_count={}\nclient.{}.first_xdg_global_queued_ms={}\nclient.{}.first_xdg_global_flushed_ms={}\nclient.{}.first_registry_roundtrip_ms={}\nclient.{}.first_registry_bind_ms={}\nclient.{}.first_xdg_registry_bind_ms={}\nclient.{}.xdg_global_queued_count={}\nclient.{}.xdg_global_flushed_count={}\nclient.{}.xdg_client_request_after_global_flushed_count={}\nclient.{}.client_recv_attempt_count={}\nclient.{}.client_recv_pre_bind_attempt_count={}\nclient.{}.client_recv_eof_count={}\nclient.{}.client_recv_error_count={}\nclient.{}.last_recv_attempt_ms={}\nclient.{}.client_recv_success_count={}\nclient.{}.client_recv_bytes_total={}\nclient.{}.client_recv_buf_before_last={}\nclient.{}.client_recv_buf_after_last={}\nclient.{}.client_recv_fd_count_total={}\nclient.{}.client_recv_pending_fd_last={}\nclient.{}.client_recv_pre_bind_success_count={}\nclient.{}.client_recv_wouldblock_pre_bind_count={}\nclient.{}.client_recv_post_xdg_bind_success_count={}\nclient.{}.client_recv_wouldblock_post_xdg_bind_count={}\nclient.{}.parse_complete_header_count={}\nclient.{}.parse_incomplete_frame_count={}\nclient.{}.parse_request_decoded_count={}\nclient.{}.parse_registry_bind_raw_count={}\nclient.{}.parse_unknown_object_opcode_count={}\nclient.{}.parse_pre_bind_complete_header_count={}\nclient.{}.parse_pre_bind_incomplete_frame_count={}\nclient.{}.parse_pre_bind_request_decoded_count={}\nclient.{}.parse_pre_bind_registry_bind_raw_count={}\nclient.{}.parse_pre_bind_unknown_object_opcode_count={}\nclient.{}.parse_post_xdg_bind_complete_header_count={}\nclient.{}.parse_post_xdg_bind_request_decoded_count={}\nclient.{}.parse_post_xdg_bind_unknown_object_opcode_count={}\nclient.{}.registry_bind_decoded_count={}\nclient.{}.xdg_registry_bind_decoded_count={}\nclient.{}.registry_bind_accepted_count={}\nclient.{}.registry_bind_rejected_count={}\nclient.{}.xdg_registry_bind_attempt_count={}\nclient.{}.xdg_registry_bind_accepted_count={}\nclient.{}.xdg_registry_bind_rejected_count={}\nclient.{}.xdg_registry_bind_malformed_count={}\nclient.{}.xdg_get_xdg_surface_attempt_count={}\nclient.{}.xdg_get_toplevel_attempt_count={}\nclient.{}.window_ready_proof_count={}\nclient.{}.last_window_ready_wm_base_id={}\nclient.{}.last_window_ready_wl_surface_id={}\nclient.{}.last_window_ready_xdg_surface_id={}\nclient.{}.last_window_ready_toplevel_id={}\nclient.{}.last_window_ready_configured_serial={}\nclient.{}.last_window_ready_acked_serial={}\nclient.{}.last_window_ready_commit_sequence={}\nclient.{}.commits={}\nclient.{}.active={}\nclient.{}.configured={}\nclient.{}.window_ready={}\nclient.{}.portal_events={}\nclient.{}.ime_events={}\nclient.{}.dbus_events={}\n",
            idx,
            entry.pid,
            idx,
            proc_state_label(entry.state),
            idx,
            sanitize_kv_value(entry.app_id_label()).as_str(),
            idx,
            entry.surface_count,
            idx,
            entry.toplevel_count,
            idx,
            entry.first_xdg_global_queued_ms,
            idx,
            entry.first_xdg_global_flushed_ms,
            idx,
            entry.first_registry_roundtrip_ms,
            idx,
            entry.first_registry_bind_ms,
            idx,
            entry.first_xdg_registry_bind_ms,
            idx,
            entry.xdg_global_queued_count,
            idx,
            entry.xdg_global_flushed_count,
            idx,
            entry.xdg_client_request_after_global_flushed_count,
            idx,
            entry.client_recv_attempt_count,
            idx,
            entry.client_recv_pre_bind_attempt_count,
            idx,
            entry.client_recv_eof_count,
            idx,
            entry.client_recv_error_count,
            idx,
            entry.last_recv_attempt_ms,
            idx,
            entry.client_recv_success_count,
            idx,
            entry.client_recv_bytes_total,
            idx,
            entry.client_recv_buf_before_last,
            idx,
            entry.client_recv_buf_after_last,
            idx,
            entry.client_recv_fd_count_total,
            idx,
            entry.client_recv_pending_fd_last,
            idx,
            entry.client_recv_pre_bind_success_count,
            idx,
            entry.client_recv_wouldblock_pre_bind_count,
            idx,
            entry.client_recv_post_xdg_bind_success_count,
            idx,
            entry.client_recv_wouldblock_post_xdg_bind_count,
            idx,
            entry.parse_complete_header_count,
            idx,
            entry.parse_incomplete_frame_count,
            idx,
            entry.parse_request_decoded_count,
            idx,
            entry.parse_registry_bind_raw_count,
            idx,
            entry.parse_unknown_object_opcode_count,
            idx,
            entry.parse_pre_bind_complete_header_count,
            idx,
            entry.parse_pre_bind_incomplete_frame_count,
            idx,
            entry.parse_pre_bind_request_decoded_count,
            idx,
            entry.parse_pre_bind_registry_bind_raw_count,
            idx,
            entry.parse_pre_bind_unknown_object_opcode_count,
            idx,
            entry.parse_post_xdg_bind_complete_header_count,
            idx,
            entry.parse_post_xdg_bind_request_decoded_count,
            idx,
            entry.parse_post_xdg_bind_unknown_object_opcode_count,
            idx,
            entry.registry_bind_decoded_count,
            idx,
            entry.xdg_registry_bind_decoded_count,
            idx,
            entry.registry_bind_accepted_count,
            idx,
            entry.registry_bind_rejected_count,
            idx,
            entry.xdg_registry_bind_attempt_count,
            idx,
            entry.xdg_registry_bind_accepted_count,
            idx,
            entry.xdg_registry_bind_rejected_count,
            idx,
            entry.xdg_registry_bind_malformed_count,
            idx,
            entry.xdg_get_xdg_surface_attempt_count,
            idx,
            entry.xdg_get_toplevel_attempt_count,
            idx,
            entry.window_ready_proof_count,
            idx,
            entry.last_window_ready_wm_base_id,
            idx,
            entry.last_window_ready_wl_surface_id,
            idx,
            entry.last_window_ready_xdg_surface_id,
            idx,
            entry.last_window_ready_toplevel_id,
            idx,
            entry.last_window_ready_configured_serial,
            idx,
            entry.last_window_ready_acked_serial,
            idx,
            entry.last_window_ready_commit_sequence,
            idx,
            entry.commit_count,
            idx,
            if entry.active { 1 } else { 0 },
            idx,
            if entry.configured { 1 } else { 0 },
            idx,
            if entry.window_ready { 1 } else { 0 },
            idx,
            entry.portal_events,
            idx,
            entry.ime_events,
            idx,
            entry.dbus_events
        );
    }
    body
}

fn publish_wayland_runtime_state(
    plan: WaylandRuntimeStatePublish,
) -> core::result::Result<bool, Error> {
    let WaylandRuntimeStatePublish {
        snapshot,
        state_updated_at_ms,
        body,
        same_body,
    } = plan;
    let storage_mounted = storage::is_global_logfs_mounted();
    let persist_to_kv = should_persist_wayland_runtime_state_to_kv(storage_mounted);
    if same_body {
        if persist_to_kv {
            let state_file_in_sync =
                match crate::shell::fs::ramfs().try_read_all(WAYLAND_RUNTIME_STATE_PATH) {
                    Ok(current) => current.as_slice() == body.as_bytes(),
                    Err(_) => false,
                };
            if state_file_in_sync {
                return Ok(false);
            }
            wayland_log!(
                "[WAYLAND] state republish reason=file_missing_or_stale mounted={}",
                if storage_mounted { 1 } else { 0 }
            );
        } else {
            static WAYLAND_STATE_FS_SKIP_COUNT: AtomicU32 = AtomicU32::new(0);
            let count = WAYLAND_STATE_FS_SKIP_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            if count <= 4 || count.is_power_of_two() {
                wayland_log!(
                    "[WAYLAND] state fs_write skipped reason=mounted_logfs_hotpath count={} mounted={}",
                    count,
                    if storage_mounted { 1 } else { 0 }
                );
            }
            // Same-body diagnostic republish must stay fail-open after mount. Re-emitting the
            // giant snapshot line here can starve DBus accept without improving observability.
            return Ok(false);
        }
    }
    if persist_to_kv {
        crate::shell::fs::ramfs().write_all(WAYLAND_RUNTIME_STATE_PATH, body.as_bytes())?;
    } else {
        static WAYLAND_STATE_FS_WRITE_SKIP_COUNT: AtomicU32 = AtomicU32::new(0);
        let count = WAYLAND_STATE_FS_WRITE_SKIP_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if count <= 4 || count.is_power_of_two() {
            wayland_log!(
                "[WAYLAND] state fs_write skipped reason=mounted_logfs_hotpath count={} mounted={}",
                count,
                if storage_mounted { 1 } else { 0 }
            );
        }
    }
    wayland_log!(
        "[WAYLAND] state updated_at_ms={} listener_ready={} ready_epoch={} ready_set_ms={} ready_signal_count={} runtime_register_attempt_count={} runtime_register_last_err={} attach_attempt_count={} attach_success_count={} attach_fail_count={} attach_last_err={} attach_last_accept_ms={} first_attach_ms={} first_surface_ms={} first_xdg_surface_ms={} first_toplevel_ms={} first_configure_ms={} first_ack_ms={} first_commit_ms={} first_map_ms={} runtime_count={} runtime_stats_fetch_fail_count={} runtime_excluded_reserved_count={} runtime_excluded_non_tgid_count={} spawn_attempt_count={} spawn_inflight={} spawn_last_pid={} clients={} surfaces={} surfaces_concrete={} surfaces_inferred={} toplevels={} toplevels_concrete={} toplevels_inferred={} mapped_surfaces={} commits={} configured_clients={} window_progress_clients={} window_ready_clients={} portal_sessions={} ime_events={} ime_active={} dbus_client_peers={} dbus_sessions={} stale_session_lingering={} dbus_method_calls={} dbus_inflight_calls={} dbus_call_age_p99_ms={} dbus_call_age_max_ms={} session_services_mode={} linux_fwd_mode={} linux_fwd_mask=0x{:x} linux_fwd_bound_pid={} linux_fwd_forwarded_calls={} linux_fwd_fallback_calls={} frame_total_us={} frame_p95_us={} frame_p99_us={} bootstrap_progress_handoff_total={} bootstrap_progress_handoff_ran={} bootstrap_progress_handoff_throttle={} bootstrap_progress_handoff_busy={} bootstrap_progress_handoff_error={} bootstrap_throttle_streak={} bootstrap_last_pid={} bootstrap_last_ms={}",
        state_updated_at_ms,
        if snapshot.listener_ready { 1 } else { 0 },
        snapshot.ready_epoch,
        snapshot.ready_set_ms,
        snapshot.ready_signal_count,
        snapshot.runtime_register_attempt_count,
        snapshot.runtime_register_last_err,
        snapshot.attach_attempt_count,
        snapshot.attach_success_count,
        snapshot.attach_fail_count,
        snapshot.attach_last_err,
        snapshot.attach_last_accept_ms,
        snapshot.first_attach_ms,
        snapshot.first_surface_ms,
        snapshot.first_xdg_surface_ms,
        snapshot.first_toplevel_ms,
        snapshot.first_configure_ms,
        snapshot.first_ack_ms,
        snapshot.first_commit_ms,
        snapshot.first_map_ms,
        snapshot.runtime_count,
        snapshot.runtime_stats_fetch_fail_count,
        snapshot.runtime_excluded_reserved_count,
        snapshot.runtime_excluded_non_tgid_count,
        snapshot.spawn_attempt_count,
        if snapshot.spawn_inflight { 1 } else { 0 },
        snapshot.spawn_last_pid,
        snapshot.total_clients,
        snapshot.total_surfaces,
        snapshot.total_surfaces_concrete,
        snapshot.total_surfaces_inferred,
        snapshot.total_toplevels,
        snapshot.total_toplevels_concrete,
        snapshot.total_toplevels_inferred,
        snapshot.mapped_surfaces,
        snapshot.total_commits,
        snapshot.configured_clients,
        snapshot.window_progress_clients,
        snapshot.window_ready_clients,
        snapshot.portal_sessions,
        snapshot.ime_events,
        if snapshot.ime_active { 1 } else { 0 },
        snapshot.dbus_client_peers,
        snapshot.dbus_sessions,
        if snapshot.stale_session_lingering {
            1
        } else {
            0
        },
        snapshot.dbus_method_calls,
        snapshot.dbus_inflight_calls,
        snapshot.dbus_call_age_p99_ms,
        snapshot.dbus_call_age_max_ms,
        if snapshot.session_services_external {
            "external"
        } else {
            "integrated"
        },
        snapshot.linux_fwd_mode,
        snapshot.linux_fwd_mask,
        snapshot.linux_fwd_bound_pid,
        snapshot.linux_fwd_forwarded_calls,
        snapshot.linux_fwd_fallback_calls,
        snapshot.frame_total_us,
        snapshot.frame_p95_us,
        snapshot.frame_p99_us,
        snapshot.bootstrap_progress_handoff_total,
        snapshot.bootstrap_progress_handoff_ran,
        snapshot.bootstrap_progress_handoff_throttle,
        snapshot.bootstrap_progress_handoff_busy,
        snapshot.bootstrap_progress_handoff_error,
        snapshot.bootstrap_throttle_streak,
        snapshot.bootstrap_last_pid,
        snapshot.bootstrap_last_ms
    );
    for idx in 0..(snapshot.client_count as usize)
        .min(snapshot.clients.len())
        .min(4)
    {
        let entry = snapshot.clients[idx];
        wayland_log!(
            "[WAYLAND] state_client idx={} pid={} state={} app_id={} surfaces={} toplevels={} first_xdg_global_queued_ms={} first_xdg_global_flushed_ms={} first_registry_roundtrip_ms={} first_registry_bind_ms={} first_xdg_registry_bind_ms={} registry_bind_decoded={} xdg_registry_bind_decoded={} registry_bind_accepted={} registry_bind_rejected={} xdg_global_queued={} xdg_global_flushed={} xdg_client_request_after_global_flushed={} client_recv_attempt={} client_recv_pre_bind_attempt={} client_recv_eof={} client_recv_error={} last_recv_attempt_ms={} client_recv_success={} client_recv_bytes_total={} client_recv_buf_before_last={} client_recv_buf_after_last={} client_recv_fd_count_total={} client_recv_pending_fd_last={} client_recv_pre_bind_success={} client_recv_wouldblock_pre_bind={} client_recv_post_xdg_bind_success={} client_recv_wouldblock_post_xdg_bind={} parse_complete_header={} parse_incomplete_frame={} parse_request_decoded={} parse_registry_bind_raw={} parse_unknown_object_opcode={} parse_pre_bind_complete_header={} parse_pre_bind_incomplete_frame={} parse_pre_bind_request_decoded={} parse_pre_bind_registry_bind_raw={} parse_pre_bind_unknown_object_opcode={} parse_post_xdg_bind_complete_header={} parse_post_xdg_bind_request_decoded={} parse_post_xdg_bind_unknown_object_opcode={} xdg_registry_bind_attempts={} xdg_registry_bind_accepted={} xdg_registry_bind_rejected={} xdg_registry_bind_malformed={} xdg_get_xdg_surface_attempts={} xdg_get_toplevel_attempts={} window_ready_proof_count={} last_window_ready_wm_base_id={} last_window_ready_wl_surface_id={} last_window_ready_xdg_surface_id={} last_window_ready_toplevel_id={} last_window_ready_configured_serial={} last_window_ready_acked_serial={} last_window_ready_commit_sequence={} commits={} active={} configured={} window_ready={} portal={} ime={} dbus={}",
            idx,
            entry.pid,
            proc_state_label(entry.state),
            entry.app_id_label(),
            entry.surface_count,
            entry.toplevel_count,
            entry.first_xdg_global_queued_ms,
            entry.first_xdg_global_flushed_ms,
            entry.first_registry_roundtrip_ms,
            entry.first_registry_bind_ms,
            entry.first_xdg_registry_bind_ms,
            entry.registry_bind_decoded_count,
            entry.xdg_registry_bind_decoded_count,
            entry.registry_bind_accepted_count,
            entry.registry_bind_rejected_count,
            entry.xdg_global_queued_count,
            entry.xdg_global_flushed_count,
            entry.xdg_client_request_after_global_flushed_count,
            entry.client_recv_attempt_count,
            entry.client_recv_pre_bind_attempt_count,
            entry.client_recv_eof_count,
            entry.client_recv_error_count,
            entry.last_recv_attempt_ms,
            entry.client_recv_success_count,
            entry.client_recv_bytes_total,
            entry.client_recv_buf_before_last,
            entry.client_recv_buf_after_last,
            entry.client_recv_fd_count_total,
            entry.client_recv_pending_fd_last,
            entry.client_recv_pre_bind_success_count,
            entry.client_recv_wouldblock_pre_bind_count,
            entry.client_recv_post_xdg_bind_success_count,
            entry.client_recv_wouldblock_post_xdg_bind_count,
            entry.parse_complete_header_count,
            entry.parse_incomplete_frame_count,
            entry.parse_request_decoded_count,
            entry.parse_registry_bind_raw_count,
            entry.parse_unknown_object_opcode_count,
            entry.parse_pre_bind_complete_header_count,
            entry.parse_pre_bind_incomplete_frame_count,
            entry.parse_pre_bind_request_decoded_count,
            entry.parse_pre_bind_registry_bind_raw_count,
            entry.parse_pre_bind_unknown_object_opcode_count,
            entry.parse_post_xdg_bind_complete_header_count,
            entry.parse_post_xdg_bind_request_decoded_count,
            entry.parse_post_xdg_bind_unknown_object_opcode_count,
            entry.xdg_registry_bind_attempt_count,
            entry.xdg_registry_bind_accepted_count,
            entry.xdg_registry_bind_rejected_count,
            entry.xdg_registry_bind_malformed_count,
            entry.xdg_get_xdg_surface_attempt_count,
            entry.xdg_get_toplevel_attempt_count,
            entry.window_ready_proof_count,
            entry.last_window_ready_wm_base_id,
            entry.last_window_ready_wl_surface_id,
            entry.last_window_ready_xdg_surface_id,
            entry.last_window_ready_toplevel_id,
            entry.last_window_ready_configured_serial,
            entry.last_window_ready_acked_serial,
            entry.last_window_ready_commit_sequence,
            entry.commit_count,
            if entry.active { 1 } else { 0 },
            if entry.configured { 1 } else { 0 },
            if entry.window_ready { 1 } else { 0 },
            entry.portal_events,
            entry.ime_events,
            entry.dbus_events
        );
    }
    Ok(true)
}

fn should_persist_wayland_runtime_state_to_kv(storage_mounted: bool) -> bool {
    // `ops/wayland.runtime.kv` is diagnostic state, not durable user data. Once
    // the global logfs is mounted, synchronous CowFS commits here can stall the
    // DBus accept hot path, so rely on serial/log-derived state instead.
    !storage_mounted
}

static WAYLAND_RUNTIME: Mutex<Option<WaylandRuntime>> = Mutex::new(None);
#[cfg(feature = "mac-graphics-workload")]
pub(crate) fn gtk_progress_for_configure(
    key: crate::runtime::tasks::mac_graphics_gtk_contract::ConfigureCpuKey,
    now: u64,
) -> libos_common::mac_graphics_gtk_progress::ProgressV1 {
    use libos_common::mac_graphics_gtk_progress as p;
    let unavailable = |status| {
        let mut v = p::ProgressV1::unavailable(key.pid, key.request_seq, key.request_trace, status);
        v.client = key.client;
        v.xdg_surface = key.xdg_surface;
        v.key_serial = key.serial;
        v
    };
    let Some(guard) = WAYLAND_RUNTIME.try_lock() else {
        return unavailable(p::BUSY);
    };
    let Some(runtime) = guard.as_ref() else {
        return unavailable(p::NO_RUNTIME);
    };
    let mut candidates = runtime.clients.iter().filter(|c| c.tag == key.client);
    let Some(client) = candidates.next() else {
        return unavailable(p::NO_CLIENT);
    };
    if candidates.next().is_some() || client.peer_pid != key.pid {
        return unavailable(p::FOREIGN_OR_STALE);
    }
    let Some(xdg) = client.xdg_surfaces.get(&key.xdg_surface) else {
        return unavailable(p::NO_SURFACE);
    };
    if xdg.configured_serial != key.serial && xdg.acked_serial != key.serial {
        return unavailable(p::FOREIGN_OR_STALE);
    }
    let Some(surface) = client.surfaces.get(&xdg.wl_surface_id) else {
        return unavailable(p::NO_SURFACE);
    };
    let Some(toplevel) = client.toplevels.get(&xdg.toplevel_id) else {
        return unavailable(p::NO_SURFACE);
    };
    let (Ok(buffer_count), Ok(pool_count)) = (
        u32::try_from(client.buffers.len()),
        u32::try_from(client.shm_pools.len()),
    ) else {
        return unavailable(p::FOREIGN_OR_STALE);
    };
    let mut v = unavailable(p::OBSERVED);
    v.peer_pid = client.peer_pid;
    v.wl_surface = xdg.wl_surface_id;
    v.toplevel = xdg.toplevel_id;
    v.window = u32::from(toplevel.window_id());
    v.configured_serial = xdg.configured_serial;
    v.acked_serial = xdg.acked_serial;
    v.commit_count = surface.commit_count;
    v.client_buffer_count = buffer_count;
    v.client_pool_count = pool_count;
    v.pending_buffer = surface.pending_buffer;
    v.current_buffer = surface.current_buffer;
    v.client_first_attach_ms = client.first_attach_ms;
    v.client_first_ack_ms = client.first_ack_ms;
    v.client_first_commit_ms = client.first_commit_ms;
    v.snapshot_controller_ms = now;
    for (observed, flag) in [
        (xdg.configured, p::CONFIGURED),
        (xdg.mapped_ready, p::MAPPED_READY),
        (xdg.commit_after_ack_seen, p::COMMIT_AFTER_ACK),
        (surface.pending_has_attach, p::PENDING_ATTACH),
        (surface.has_current_buffer, p::HAS_CURRENT_BUFFER),
        (surface.mapped, p::MAPPED),
        (
            client.app_id_label() == crate::runtime::tasks::mac_graphics_gtk::APP_ID,
            p::APP_ID_MATCH,
        ),
        (xdg.initial_configure_sent, p::INITIAL_CONFIGURE_SENT),
    ] {
        if observed {
            v.flags |= flag;
        }
    }
    // Read existing metadata only: never map a pool or copy its pixels here.
    let buffer_id = if surface.pending_has_attach {
        surface.pending_buffer
    } else {
        surface.current_buffer
    };
    if let Some(buffer) = client.buffers.get(&buffer_id) {
        v.flags |= p::BUFFER_EXISTS;
        if buffer.offset >= 0
            && buffer.width > 0
            && buffer.height > 0
            && buffer.stride > 0
            && matches!(
                buffer.format,
                WL_SHM_FORMAT_ARGB8888 | WL_SHM_FORMAT_XRGB8888
            )
        {
            v.flags |= p::BUFFER_GEOMETRY_VALID;
        }
        if let Some(pool) = client.shm_pools.get(&buffer.pool_id) {
            v.flags |= p::POOL_EXISTS;
            if pool.map_addr != 0 && pool.map_len != 0 {
                v.flags |= p::POOL_MAPPED;
            }
            let span = libos_common::mac_graphics_gtk_surface::ShmSpanV1 {
                offset: buffer.offset as u32,
                width: buffer.width as u32,
                height: buffer.height as u32,
                stride: buffer.stride as u32,
                pool_len: pool.map_len as u64,
            };
            if v.flags & p::BUFFER_GEOMETRY_VALID != 0 && span.valid() {
                v.flags |= p::BUFFER_SPAN_VALID;
            }
        }
    }
    if v.valid() {
        v
    } else {
        unavailable(p::FOREIGN_OR_STALE)
    }
}

fn wayland_error_to_errno(err: Error) -> i32 {
    match err {
        Error::InvalidArgument => -22,
        Error::PermissionDenied => -13,
        Error::NotFound => -2,
        Error::WouldBlock => -11,
        Error::IOError => -5,
    }
}
