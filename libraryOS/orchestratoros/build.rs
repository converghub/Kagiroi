#[path = "../common/hello_probe.rs"]
mod hello_probe;

fn main() {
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
        std::fs::copy(source, out.join("linux-hello-probe.elf"))
            .expect("build the selected Linux probe first");
        println!("cargo:rustc-cfg=kagiroi_linux_hello_probe");
    }
    // Strict stdout capture admits exactly the image embedded in this carrier.
    // Keep the development comparison on the same signed product as DisplayOS.
    if std::env::var_os("CARGO_FEATURE_BIGNUM_RELEASE_CONSUMER").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none")
    {
        let base =
            std::path::PathBuf::from(std::env::var_os("KAGIROI_KEX_DIR").expect("KEX directory"));
        let kex = base
            .parent()
            .expect("target KEX directory")
            .join("release/hello_world.kex");
        println!("cargo:rerun-if-changed={}", kex.display());
        let output =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
        std::fs::copy(kex, output.join("release-hello.kex"))
            .expect("build release hello KEX first");
    }
    const TRACKED_ENVS: &[&str] = &[
        "KAGIROI_BOOTSTRAP_DIAGNOSTICS",
        "KAGIROI_BOOTSTRAP_NETWORK",
        "KAGIROI_INJECT_DBUS_SESSION_BUS_ADDRESS",
        "KAGIROI_KEX_CAS_BACKEND",
        "KAGIROI_KEX_DIR",
        "KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS",
        "KAGIROI_SCHED_RESERVATION_V1",
        "KEX_CAS_BACKEND",
        "SCHED_RESERVATION_V1",
    ];
    for key in TRACKED_ENVS {
        println!("cargo:rerun-if-env-changed={key}");
    }
}
