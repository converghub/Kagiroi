#[path = "../common/hello_probe.rs"]
mod hello_probe;

#[path = "cpp/build.rs"]
mod cpp_notes;

/// DisplayOS embeds apps that other builds make first. This command builds
/// them, and DisplayOS, in order.
fn build_all() -> String {
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    format!(
        "out/broker/bin/kagiroi-broker --scope build-all \
         --execution-class authority-free-local-diagnostic --timeout-secs 1800 \
         -- cargo run --locked --package xtask -- --arch {arch} build-all"
    )
}

/// Copy an input another build makes.
fn copy_built(source: &std::path::Path, copy: std::path::PathBuf, build: &str) {
    if let Err(error) = std::fs::copy(source, copy) {
        panic!("{}: {error}. Build it first: `{build}`", source.display());
    }
}

fn main() {
    cpp_notes::build();
    println!("cargo:rustc-check-cfg=cfg(kagiroi_linux_hello_probe)");
    println!("cargo:rerun-if-env-changed=HELLO_WORLD_FEATURES");
    let probe = std::env::var("HELLO_WORLD_FEATURES")
        .ok()
        .and_then(|value| hello_probe::selected(&value));
    if let Some(name) = probe
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none")
    {
        let source =
            std::path::PathBuf::from(std::env::var_os("KAGIROI_KEX_DIR").expect("KEX directory"))
                .join(name);
        let out =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
        println!("cargo:rerun-if-changed={}", source.display());
        copy_built(&source, out.join("linux-hello-probe.elf"), &build_all());
        println!("cargo:rustc-cfg=kagiroi_linux_hello_probe");
    }
    const TRACKED_ENVS: &[&str] = &[
        "CARGO_TARGET_DIR",
        "KAGIROI_OUT_DIR",
        "PROFILE",
        "KAGIROI_PROFILE_DIR",
        "KAGIROI_KEX_DIR",
        "KAGIROI_LINUX_COMPAT_SERVER_BIND",
        "KAGIROI_LINUX_COMPAT_SERVER_PID",
        "DISPLAYOS_NET_SOCKET_PORT",
        "DISPLAYOS_NET_SOCKET_V1_PORT",
        "KAGIROI_AUTOSPAWN_NET",
        "KAGIROI_BOOT_SKIP_VIRTIO_PROBE",
        "DISPLAYOS_NET_DNS_NAME",
        "DISPLAYOS_NET_DNS_OVERRIDE_IP",
        "DISPLAYOS_NET_DNS_OVERRIDE_PORT",
        "DISPLAYOS_NET_EXTERNAL_HOST",
        "DISPLAYOS_NET_EXTERNAL_PATH",
        "DISPLAYOS_NET_EXTERNAL_PAYLOAD",
        "DISPLAYOS_NET_EXTERNAL_PORT",
        "DISPLAYOS_NET_TCP_PAYLOAD",
        "DISPLAYOS_NET_TCP_PORT",
        "KAGIROI_AUTO_FENCE_ROUTE",
        "KAGIROI_DBUS_ACTION_TRIGGER_WAIT_REPLY",
        "KAGIROI_DBUS_ACTIVATE_ACTIONS_LIST",
        "KAGIROI_DBUS_ACTIVATE_NO_REPLY",
        "KAGIROI_DBUS_ACTIVATE_REQUIRE_FOUND",
        "KAGIROI_DBUS_ACTIVATE_STRICT_REPLY_TRACKING",
        "KAGIROI_DBUS_ACTIVATION_INTROSPECT",
        "KAGIROI_DBUS_ACTIVATION_INTROSPECT_DISABLE",
        "KAGIROI_DBUS_AUTH_REJECT_UNIX_FD",
        "KAGIROI_DBUS_DEFAULT_EXPECTED_APP_ID",
        "KAGIROI_DBUS_SKIP_GRANT_EXPECTED_NAME_ON_HELLO",
        "KAGIROI_DBUS_SOCKET_PATH",
        "KAGIROI_WAYLAND_SOCKET_PATH",
        "KAGIROI_DEBUG_ROUTE_SERIAL",
        "KAGIROI_DEFAULT_ROUTE_RING",
        "KAGIROI_DESKTOP_HOST_VIEW",
        "KAGIROI_DEV_ALLOW_V0_SPAWN",
        "KAGIROI_GSP_VERSION",
        "KAGIROI_IRQ_RING2",
        "KAGIROI_NET_INIT_PROBE_WINDOW_MS",
        "KAGIROI_RESUME_ROUTE_SERIAL",
        "KAGIROI_SESSION_SERVICES_EXTERNAL",
        "KAGIROI_SESSION_SERVICES_MODE",
        "KAGIROI_VERIFY_ORCH_AUTO_FAIL",
        "KAGIROI_VERIFY_ORCH_AUTO_FAIL_DELAY_MS",
        "KAGIROI_VERIFY_ORCH_AUTO_FAIL_STAGE",
        "KAGIROI_SHELL_FAILOPEN",
        "KAGIROI_SURF2_FULLSCREEN",
        "KAGIROI_UI_COLORSPACE",
        "KAGIROI_UI_DEVPANELS",
        "KAGIROI_UI_DIRECT_SCANOUT_ALLOW_HUD",
        "KAGIROI_UI_DIRECT_SCANOUT_CURSOR_COMPAT",
        "KAGIROI_UI_DIRECT_SCANOUT_HUD_COMPAT",
        "KAGIROI_UI_EFFECTS",
        "KAGIROI_UI_FPS_FLOOR",
        "KAGIROI_UI_GPUFULL_LAYOUT",
        "KAGIROI_UI_HB_KEEPALIVE",
        "KAGIROI_UI_HDR",
        "KAGIROI_UI_IDLE_SMALL_PRESENT_DEFER",
        "KAGIROI_UI_IDLE_TICK",
        "KAGIROI_UI_INPUT_BURST_HZ",
        "KAGIROI_UI_INPUT_BURST_MS",
        "KAGIROI_UI_INPUT_PENDING_KEEPALIVE",
        "KAGIROI_UI_INPUT_RECENT_WAIT",
        "KAGIROI_UI_LIVENESS_STALE",
        "KAGIROI_UI_PRESENT_RATE_GUARD",
        "KAGIROI_UI_RENDERER",
        "KAGIROI_UI_SCALE_QUARTERS",
        "KAGIROI_UI_SCENE3D",
        "KAGIROI_UI_SCENE3D_NATIVE_UI",
        "KAGIROI_UI_STALL_RECOVERY",
        "KAGIROI_UI_TARGET_HZ",
        "KAGIROI_UI_UPLOAD_MIRROR",
        "KAGIROI_VIRTIO_GPU_PRESENT_FLUSH_ONLY",
        "KAGIROI_VIRTIO_GPU_PRESENT_SYNC",
        "KAGIROI_WASM_POLICY_PATH",
    ];
    for key in TRACKED_ENVS {
        println!("cargo:rerun-if-env-changed={key}");
    }

    fn resolve_env_path(root: &std::path::Path, key: &str) -> Option<std::path::PathBuf> {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            let path = std::path::PathBuf::from(trimmed);
            return Some(if path.is_absolute() {
                path
            } else {
                root.join(path)
            });
        }
        None
    }

    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir)
        .to_path_buf();
    let cargo_target_dir = resolve_env_path(&root, "CARGO_TARGET_DIR")
        .or_else(|| resolve_env_path(&root, "KAGIROI_OUT_DIR").map(|p| p.join("cargo")))
        .unwrap_or_else(|| root.join("target"));
    println!(
        "cargo:rustc-env=KAGIROI_CARGO_TARGET_DIR={}",
        cargo_target_dir.display()
    );
    let profile = std::env::var("KAGIROI_PROFILE_DIR")
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .or_else(|| std::env::var("PROFILE").ok())
        .unwrap_or_else(|| "debug".to_string());
    println!("cargo:rustc-env=KAGIROI_PROFILE_DIR={}", profile);

    let kex_dir = std::env::var("KAGIROI_KEX_DIR")
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(trimmed))
            }
        })
        .unwrap_or_else(|| {
            let target = std::env::var("TARGET").unwrap_or_else(|_| "x86_64-unknown-none".into());
            let apps = root.join("gen").join("kex").join(target);
            // xtask's development build puts them in `dev-fast` on a Mac, in `debug` elsewhere.
            let fast = apps.join("dev-fast");
            if profile == "debug" && !apps.join("debug").exists() && fast.exists() {
                fast
            } else {
                apps.join(&profile)
            }
        });
    println!("cargo:rustc-env=KAGIROI_KEX_DIR={}", kex_dir.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        // rustc itself only says that it could not read these.
        let mut missing = ["hello_world.kex", "win_hello.kex", "proc_ipc_demo.kex"].to_vec();
        missing.retain(|app| !kex_dir.join(app).exists());
        for app in &missing {
            println!("cargo:rerun-if-changed={}", kex_dir.join(app).display());
        }
        if !missing.is_empty() {
            println!(
                "cargo:warning=DisplayOS embeds {}, not built yet in {}. Build first: `{}`",
                missing.join(", "),
                kex_dir.display(),
                build_all()
            );
        }
    }
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none")
    {
        let name = "wayland_probe_xdg_toplevel.elf";
        let source = kex_dir.join(name);
        let out =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
        println!("cargo:rerun-if-changed={}", source.display());
        copy_built(&source, out.join(name), &build_all());
    }

    if std::env::var_os("CARGO_FEATURE_BIGNUM_RELEASE_CONSUMER").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none")
    {
        let target = std::env::var("TARGET").expect("Cargo target");
        let kex = root
            .join("gen/kex")
            .join(target)
            .join("release/hello_world.kex");
        println!("cargo:rerun-if-changed={}", kex.display());
        // This is a generated signed product of the release hello build. Put its
        // bytes in Cargo's tracked build-script outputs before compiling the carrier.
        let output =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
        copy_built(
            &kex,
            output.join("release-hello.kex"),
            &format!("{} --release", build_all()),
        );
    }
    let port_v0 = std::env::var("DISPLAYOS_NET_SOCKET_PORT")
        .ok()
        .and_then(|raw| raw.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .map(|p| p.to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=DISPLAYOS_NET_SOCKET_PORT={}", port_v0);

    let port_v1 = std::env::var("DISPLAYOS_NET_SOCKET_V1_PORT")
        .ok()
        .and_then(|raw| raw.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .map(|p| p.to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=DISPLAYOS_NET_SOCKET_V1_PORT={}", port_v1);

    if let Ok(raw) = std::env::var("KAGIROI_AUTOSPAWN_NET") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            println!("cargo:rustc-env=KAGIROI_AUTOSPAWN_NET={}", trimmed);
        }
    }

    println!("cargo:rerun-if-changed=build.rs");
}
