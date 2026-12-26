fn main() {
    const TRACKED_ENVS: &[&str] = &[
        "KAGIROI_BUILD_ID",
        "KAGIROI_NET_DEBUG_RING_WATCH",
        "KAGIROI_NET_LOG_ROUTE_SERIAL",
        "KAGIROI_NET_TRACE_PAYLOAD",
    ];
    for key in TRACKED_ENVS {
        println!("cargo:rerun-if-env-changed={key}");
    }
}
