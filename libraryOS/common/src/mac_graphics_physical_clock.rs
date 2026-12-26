//! Passive EL0 physical-counter samples. This never dispatches or queries telemetry.

pub fn counter_millis(counter: u64, frequency: u64) -> Option<u64> {
    if frequency == 0 {
        return None;
    }
    let millis = u128::from(counter).checked_mul(1000)? / u128::from(frequency);
    u64::try_from(millis).ok()
}

pub fn sample_ms() -> Option<u64> {
    #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
    {
        let counter: u64;
        let frequency: u64;
        // Volatile and memory-ordering assembly: no `pure` or `nomem` option.
        // Existing boot code owns the EL0 counter-read permission.
        unsafe {
            core::arch::asm!(
                "isb",
                "mrs {counter}, cntpct_el0",
                "mrs {frequency}, cntfrq_el0",
                counter = out(reg) counter,
                frequency = out(reg) frequency,
                options(nostack, preserves_flags),
            );
        }
        counter_millis(counter, frequency)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
    {
        None
    }
}
