#[path = "wayland_runtime/dbus_budget.rs"]
mod dbus_budget;
#[path = "wayland_runtime/dbus_probe_policy.rs"]
mod dbus_probe_policy;
#[path = "wayland_runtime/service_cycle.rs"]
mod service_cycle;
#[path = "wayland_runtime/channel_clients.rs"]
pub(crate) mod wayland_channel_clients;

#[path = "wayland_runtime/dbus_match_rule.rs"]
mod dbus_match_rule;
use dbus_match_rule::{
    DbusMatchRule, DbusSignalMatch, dbus_add_match_rule, dbus_remove_match_rule,
    dbus_signal_rule_matches,
};

#[path = "wayland_runtime/scheduler_candidate.rs"]
mod presentable_surface_scheduler_candidate;

#[cfg(not(feature = "mac-graphics-workload"))]
#[path = "wayland_runtime/desktop_keymap.rs"]
mod desktop_keymap;

#[cfg(feature = "mac-graphics-workload")]
#[path = "wayland_runtime/seat_input.rs"]
mod seat_input;
#[cfg(feature = "mac-graphics-workload")]
#[path = "wayland_runtime/seat_output.rs"]
mod seat_output;

#[path = "wayland_runtime/subsurfaces.rs"]
mod subsurfaces;
include!("wayland_runtime/core.rs");
include!("wayland_runtime/ladder.rs");
include!("wayland_runtime/presentable_surface_oracle.rs");
include!("wayland_runtime/dbus_io.rs");
include!("wayland_runtime/display_session_adapter.rs");
include!("wayland_runtime/wayland_dispatch.rs");
include!("wayland_runtime/client_windows.rs");
include!("wayland_runtime/surface_scale.rs");
include!("wayland_runtime/text_input.rs");
#[cfg(not(feature = "mac-graphics-workload"))]
include!("wayland_runtime/seat.rs");
#[cfg(not(feature = "mac-graphics-workload"))]
include!("wayland_runtime/seat_text.rs");
#[path = "wayland_runtime/clipboard_stream.rs"]
mod clipboard_stream;
use clipboard_stream::Paste;
#[cfg(not(feature = "mac-graphics-workload"))]
include!("wayland_runtime/clipboard.rs");
#[cfg(feature = "mac-graphics-workload")]
include!("wayland_runtime/mac_seat_adapter.rs");
