#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod fallback;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
pub use aarch64::*;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
pub use fallback::*;
#[cfg(target_arch = "x86_64")]
pub use x86_64::*;

/// A time shorter than the scheduler's tick, to keep looking for something
/// that usually comes at once (a disk's answer, a client's next request).
pub struct Soon {
    until: u64,
}

impl Soon {
    pub fn micros(micros: u64) -> Self {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            let frequency: u64;
            unsafe {
                core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack))
            };
            let ticks = frequency.saturating_mul(micros) / 1_000_000;
            Self {
                until: counter().saturating_add(ticks),
            }
        }
        // Without this counter: as many looks.
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        Self { until: micros }
    }

    pub fn passed(&mut self) -> bool {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            counter() >= self.until
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            self.until = self.until.saturating_sub(1);
            self.until == 0
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn counter() -> u64 {
    let now: u64;
    unsafe { core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) now, options(nomem, nostack)) };
    now
}
