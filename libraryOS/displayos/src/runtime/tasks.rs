include!("tasks/prelude_state.rs");
include!("tasks/shell_loop_verify.rs");
include!("tasks/shell_submit_ptcommit.rs");
include!("tasks/commit_selftest_ipv6.rs");
include!("tasks/net_resolve_tcp6.rs");
#[path = "tasks/http_answer.rs"]
mod http_answer;
#[path = "tasks/tls_retry_probe.rs"]
mod tls_retry_probe;
include!("tasks/net_http_tls_probe.rs");
include!("tasks/tls_power_surface.rs");
include!("tasks/fmt_netns_setup.rs");
include!("tasks/netns_verify.rs");
include!("tasks/udp_sched_demo.rs");
include!("tasks/spawn_prepare.rs");
mod guest_codex_auth_projection;
#[allow(unused_imports)]
pub(crate) use guest_codex_auth_projection::{
    GuestCodexAuthCommandGateErrorV1, GuestCodexAuthCommandGateInvalidationV1,
    GuestCodexAuthConsumerPermitContextV1, GuestCodexAuthProjectionEvidenceV1,
    GuestCodexAuthProjectionExpectedBindingsV1, GuestCodexAuthProjectionInvalidationV1,
    GuestCodexAuthProjectionObservationV1, GuestCodexAuthProjectionPhaseV1,
    GuestCodexAuthTerminalGateV1, GuestCodexAuthTurnOneGateV1, GuestCodexAuthTurnTwoGateV1,
    guest_codex_auth_projection_arm_v1, guest_codex_auth_projection_authorize_turn_one_v1,
    guest_codex_auth_projection_authorize_turn_two_v1, guest_codex_auth_projection_emit_pending_v1,
    guest_codex_auth_projection_evidence_v1,
    guest_codex_auth_projection_invalidate_command_gate_v1,
    guest_codex_auth_projection_is_armed_v1, guest_codex_auth_projection_note_consumer_bound_v1,
    guest_codex_auth_projection_observation_v1, guest_codex_auth_projection_reject_arm_attempt_v1,
    guest_codex_auth_projection_release_consumer_v1,
    guest_codex_auth_projection_revoke_after_terminal_v1,
    guest_codex_auth_projection_spawn_permit_v1, guest_codex_auth_projection_tick,
};
pub(crate) mod endpoint_mmio_probe;
#[cfg(feature = "gio-proxy-diagnostic")]
pub(crate) mod gio_probe;
#[cfg(feature = "gio-proxy-diagnostic")]
pub(crate) mod gio_probe_bus_ready;
#[cfg(any(feature = "gio-proxy-diagnostic", test))]
mod gio_probe_contract;
pub(crate) mod gpu_probe;
#[cfg(feature = "gtk-cold-search119")]
pub(crate) mod gtk_cold_search119;
#[cfg(all(target_arch = "aarch64", target_os = "none", feature = "hello-hotload"))]
pub(crate) mod hello_hotload;
pub(crate) mod hello_world_process;
pub(crate) mod host_view;
#[cfg(feature = "mac-graphics-workload")]
pub(crate) mod mac_graphics_composition;
#[cfg(feature = "mac-graphics-workload")]
mod mac_graphics_composition_contract;
#[cfg(feature = "mac-graphics-workload")]
pub(crate) mod mac_graphics_gtk;
#[cfg(feature = "mac-graphics-workload")]
mod mac_graphics_gtk_contract;
#[cfg(feature = "mac-graphics-interaction12")]
pub(crate) mod mac_graphics_interaction_clock;
#[cfg(feature = "mac-graphics-workload")]
pub(crate) mod mac_graphics_interaction_contract;
#[cfg(feature = "mac-graphics-workload")]
mod mac_graphics_keymap_contract;
#[cfg(feature = "mac-graphics-workload")]
pub(crate) mod mac_graphics_keymap_owner;
#[cfg(feature = "mac-graphics-workload")]
mod mac_graphics_pixels;
mod owned_child_cleanup;
include!("tasks/guest_command_executor.rs");
include!("tasks/wayland_runtime.rs");
include!("tasks/main_loop_stats.rs");
