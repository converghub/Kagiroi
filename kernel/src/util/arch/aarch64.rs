/// Bounded, opt-in internal rejection classification. It carries no authority,
/// raw address or process identity and is never an acceptance observation.
pub(crate) fn trace_internal_rejection_v1(stage: u32, error: &impl core::fmt::Debug) {
    use core::sync::atomic::{AtomicU32, Ordering};
    if !matches!(option_env!("KAGIROI_IOMMU_PROBE_TRACE"), Some("1")) {
        return;
    }
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let Ok(sample) = COUNT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
        (count < 8).then_some(count + 1)
    }) else {
        return;
    };
    crate::serial_println!(
        "[KERNEL][REJECTION] sample={} stage={} error={:?} role=diagnostic_fallback acceptance_eligible=false release_proof=false direct_merge=false",
        sample + 1,
        stage,
        error
    );
}
