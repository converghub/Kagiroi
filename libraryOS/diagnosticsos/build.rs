fn main() {
    const TRACKED_ENVS: &[&str] = &[
        "KAGIROI_BUILD_ID",
        "KAGIROI_REMOTE_OPS_TRANSPORT_MODE",
        "KAGIROI_REMOTEOPS_IMPORT_SPAWN_ACK_WAIT_MS",
        "KAGIROI_REMOTEOPS_IMPORT_SYNC_LOGFS",
        "KAGIROI_REMOTEOPS_IMPORT_VISUAL_QUEUE",
    ];
    for key in TRACKED_ENVS {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
