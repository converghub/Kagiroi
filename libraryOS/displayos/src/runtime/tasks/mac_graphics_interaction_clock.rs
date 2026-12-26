//! Guest-only interaction sampling uses the common passive kind2 provider.
pub(crate) fn sample_ms() -> Option<u64> {
    libos_common::mac_graphics_physical_clock::sample_ms()
}
