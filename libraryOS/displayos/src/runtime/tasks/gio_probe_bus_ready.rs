//! Comparison of the existing listener's observed state, never an authority.
pub(crate) fn ready(integrated: bool, path: &str, fd: i32, listening: bool) -> bool {
    integrated && path == "/run/user/0/bus" && fd >= 0 && listening
}
pub(crate) fn start_if_ready(
    ready: bool,
    seed: libos_common::gio_probe::SpecSeedV1,
    start: impl FnOnce(libos_common::gio_probe::SpecSeedV1) -> bool,
) -> Result<bool, ()> {
    if !ready {
        return Ok(false);
    }
    if start(seed) { Ok(true) } else { Err(()) }
}
