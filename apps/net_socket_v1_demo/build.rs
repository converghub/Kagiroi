fn main() {
    if matches!(std::env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("none")) {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let linker_script = format!("{}/linker.ld", manifest_dir);
        println!("cargo:rustc-link-arg=-no-pie");
        println!("cargo:rustc-link-arg=-static");
        println!("cargo:rustc-link-arg=--no-dynamic-linker");
        println!("cargo:rustc-link-arg=-T{}", linker_script);
    }
    // Compile-time configuration for verify-scenario net-socket-v1.
    // `option_env!()` does not automatically trigger rebuilds when env vars change,
    // so explicitly track it via build.rs.
    println!("cargo:rerun-if-env-changed=NET_SOCKET_V1_DEMO_PORT");
    println!("cargo:rerun-if-env-changed=NET_SOCKET_V1_DEMO_EXPECT");
    println!("cargo:rerun-if-env-changed=NET_SOCKET_V1_DEMO_NET_NS");
    let port = std::env::var("NET_SOCKET_V1_DEMO_PORT")
        .ok()
        .and_then(|raw| raw.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .map(|p| p.to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=NET_SOCKET_V1_DEMO_PORT={}", port);
    if let Ok(expect) = std::env::var("NET_SOCKET_V1_DEMO_EXPECT") {
        println!("cargo:rustc-env=NET_SOCKET_V1_DEMO_EXPECT={expect}");
    }
    let net_ns = std::env::var("NET_SOCKET_V1_DEMO_NET_NS")
        .ok()
        .and_then(|raw| raw.parse::<u32>().ok())
        .map(|v| v.to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=NET_SOCKET_V1_DEMO_NET_NS={}", net_ns);
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=linker.ld");
}
