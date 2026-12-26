//! Power-controller retirement contract (moved from xtask/tests in Issue #195 D2a).
//! Source-only: every input is compiled in with `include_str!`, so the check needs
//! no build of xtask and Cargo's dep-info names each input.

const DISPLAYOS_POWER_SURFACE: &str =
    include_str!("../../../libraryOS/displayos/src/runtime/tasks/tls_power_surface.rs");
const DISPLAYOS_VERIFY_SURFACE: &str =
    include_str!("../../../libraryOS/displayos/src/runtime/tasks/shell_loop_verify.rs");
const QEMU_RUN_ENTRY: &str = include_str!("../../../xtask/src/qemu/run_parts/run_entry.rs");
const BOOT_BUILD: &str = include_str!("../../../boot/build.rs");

#[test]
fn displayos_shutdown_has_no_ambient_power_controller_authority() {
    for (name, source) in [
        ("power_surface", DISPLAYOS_POWER_SURFACE),
        ("verify_surface", DISPLAYOS_VERIFY_SURFACE),
    ] {
        assert!(
            !source.contains("sys_port_out("),
            "{name} must not write an unprojected power-controller port"
        );
        assert!(
            !source.contains("cap::claim("),
            "{name} must not recreate ambient I/O authority"
        );
    }

    assert!(DISPLAYOS_POWER_SURFACE.contains("exit_display_process_for_shutdown"));
    assert!(DISPLAYOS_POWER_SURFACE.contains("action=process_exit"));
    assert!(DISPLAYOS_POWER_SURFACE.contains("role=diagnostic_fallback"));
    assert!(DISPLAYOS_POWER_SURFACE.contains("acceptance_eligible=0"));
    assert!(DISPLAYOS_POWER_SURFACE.contains("release_proof=0"));
    assert!(DISPLAYOS_POWER_SURFACE.contains("tls_host::sys_exit(0)"));
}

#[test]
fn qemu_launchers_do_not_restore_the_retired_debug_exit_device() {
    let retired_device = ["isa", "-debug-exit"].concat();
    let retired_port = ["iobase=", "0xf4"].concat();
    for (name, source) in [("run_entry", QEMU_RUN_ENTRY), ("boot_build", BOOT_BUILD)] {
        assert!(
            !source.contains(&retired_device),
            "{name} must not restore the retired debug-exit device"
        );
        assert!(
            !source.contains(&retired_port),
            "{name} must not restore the retired debug-exit port"
        );
    }
}
