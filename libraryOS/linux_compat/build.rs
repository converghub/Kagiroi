fn main() {
    const TRACKED_ENVS: &[&str] = &[
        "KAGIROI_NETSOCK_V1_CORRUPT",
        "KAGIROI_NETSOCK_V1_MAP_UC",
        "KAGIROI_NET_DEBUG_RING_WATCH",
        "KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS",
        "KAGIROI_STORAGE_WAIT_NOTFOUND_RECOVERY_ROUNDS",
        "KAGIROI_STORAGE_WAIT_SCHED_DELAY_TOLERANT",
        "KAGIROI_STORAGE_WAIT_TIMEOUT_RESCUE_ROUNDS",
        "KAGIROI_WAITSET_V1",
    ];
    for key in TRACKED_ENVS {
        println!("cargo:rerun-if-env-changed={key}");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
