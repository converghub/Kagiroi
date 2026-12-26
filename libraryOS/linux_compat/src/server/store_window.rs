//! The client end of the package store read window (`abi::storage::store_pages`):
//! LinuxCompat maps the two pages OrchestratorOS offered with the /home pages,
//! then, once StorageOS published the window, the rest of the run it lists in
//! the first window page (all granted by OrchestratorOS), and reads the store
//! region of the desktop disk through StorageOS. IOOS reads the store image through it
//! (`workspace_client::store_window_link`, `ioos::pkg_store::WindowSource`).
//! Only reads exist; the bytes carry no trust (IOOS holds them to the image's
//! index and the tree digest before use).
use abi::capability::CapToken;
use abi::storage::store_pages as wire;
use core::sync::atomic::AtomicU8;

type Pages = (&'static wire::Control, &'static [AtomicU8]);

#[derive(Clone, Copy)]
#[cfg_attr(
    not(all(target_arch = "aarch64", target_os = "none")),
    allow(dead_code)
)]
enum Stage {
    /// The control page and the first window page are mapped; StorageOS has
    /// not published the list of the rest yet.
    Head {
        control: &'static wire::Control,
        first_window_page: CapToken,
        generation: u64,
    },
    /// The whole window is mapped and offered to StorageOS.
    Mapped(Pages),
    /// The list or the mapping was refused; the window stays unused.
    Refused,
}

static STAGE: spin::Mutex<Option<Stage>> = spin::Mutex::new(None);

/// The mapped control page and window, once the whole window is mapped.
pub(crate) fn pages() -> Option<Pages> {
    match *STAGE.lock() {
        Some(Stage::Mapped(pages)) => Some(pages),
        _ => None,
    }
}

pub(crate) fn receive(caps: [CapToken; 2], generation: u64) -> crate::Result<()> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        native::receive(caps, generation)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (caps, generation);
        Err(libos_common::Error::NotFound)
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) use native::{probe_once, wait};

#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(super) use native::probed;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod native {
    use super::*;
    use core::sync::atomic::{
        AtomicBool,
        Ordering::{Acquire, Relaxed, Release},
    };

    /// After the /home pages (`persistent_home`), before the network rings.
    const BASE: usize = 0x0000_0003_2800_0000;
    /// How long one request may stay unanswered.
    const REPLY_SECONDS: u64 = 10;

    static PROBED: AtomicBool = AtomicBool::new(false);

    #[cfg(feature = "resident-images")]
    pub(crate) fn probed() -> bool {
        PROBED.load(Relaxed)
    }

    // This service is not a Linux subject: it reads the counter itself.
    fn ticks() -> u64 {
        let now: u64;
        unsafe {
            core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) now, options(nomem, nostack))
        };
        now
    }

    fn frequency() -> u64 {
        let frequency: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack))
        };
        frequency.max(1)
    }

    pub(super) fn receive(caps: [CapToken; 2], generation: u64) -> crate::Result<()> {
        let mut stage = STAGE.lock();
        if stage.is_some() {
            return Err(libos_common::Error::PermissionDenied);
        }
        crate::map_caps_slice(
            &caps,
            BASE,
            libos_common::cap::Perm::R | libos_common::cap::Perm::W,
        )?;
        // SAFETY: the validated full-page grants stay mapped in this service;
        // both endpoints use atomics for every byte that may be read concurrently.
        let control = unsafe { &*(BASE as *const wire::Control) };
        *stage = Some(Stage::Head {
            control,
            first_window_page: caps[1],
            generation,
        });
        Ok(())
    }

    /// Once StorageOS published the window, maps the rest of the run it
    /// lists right after the offered pages and offers the whole window back
    /// (state 0 -> OFFERED). Only pages this service was granted map.
    fn finish_mapping() {
        let mut stage = STAGE.lock();
        let Some(Stage::Head {
            control,
            first_window_page,
            generation,
        }) = *stage
        else {
            return;
        };
        if control.magic.load(Acquire) != wire::MAGIC {
            return;
        }
        // SAFETY: the first window page is mapped (`receive`).
        let head = unsafe {
            core::slice::from_raw_parts(
                (BASE + wire::PAGE_BYTES) as *const AtomicU8,
                wire::PAGE_BYTES,
            )
        };
        let mut list = alloc::vec![0u8; wire::CAP_LIST_BYTES];
        let rest = abi::storage::workspace_pages::SharedWindow::Bytes(head)
            .load(0, &mut list)
            .and_then(|()| {
                wire::decode_cap_list(list.as_slice().try_into().ok()?, first_window_page)
            });
        let mapped = control.version.load(Relaxed) == wire::VERSION
            && rest.is_some_and(|rest| {
                crate::map_caps_slice(
                    &rest,
                    BASE + 2 * wire::PAGE_BYTES,
                    libos_common::cap::Perm::R | libos_common::cap::Perm::W,
                )
                .is_ok()
            });
        if !mapped {
            *stage = Some(Stage::Refused);
            return;
        }
        // SAFETY: the whole run is mapped contiguously after the control page.
        let window = unsafe {
            core::slice::from_raw_parts(
                (BASE + wire::PAGE_BYTES) as *const AtomicU8,
                wire::WINDOW_BYTES,
            )
        };
        control.generation.store(generation, Relaxed);
        *stage = if control
            .state
            .compare_exchange(0, wire::OFFERED, Release, Relaxed)
            .is_ok()
        {
            Some(Stage::Mapped((control, window)))
        } else {
            Some(Stage::Refused)
        };
    }

    /// One look while StorageOS answers: gives it the CPU. `false` once
    /// `REPLY_SECONDS` have gone since the first look of this wait (`None`).
    pub(crate) fn wait(waiting_since: &mut Option<u64>) -> bool {
        let now = ticks();
        let since = *waiting_since.get_or_insert(now);
        if now.saturating_sub(since) > frequency().saturating_mul(REPLY_SECONDS) {
            serial_println!(
                "[LINUXCOMPAT][STORE_WINDOW] no answer for {} s",
                REPLY_SECONDS
            );
            return false;
        }
        let rc = unsafe {
            crate::arch::kagiroi_exo_syscall2(
                abi::syscall::SYS_EXO_YIELD_TO,
                libos_common::spawn_policy::STORAGEOS_PID as usize,
                0,
            )
        };
        if rc == -abi::errno::EAGAIN {
            unsafe { crate::arch::kagiroi_exo_syscall2(abi::syscall::SYS_EXO_YIELD_TO, 0, 0) };
        }
        true
    }

    /// Once StorageOS serves the window, reads the image's first block once
    /// and reports what it found (the guest's evidence that the window works).
    pub(crate) fn probe_once() {
        finish_mapping();
        let Some((control, window)) = pages() else {
            return;
        };
        if PROBED.load(Relaxed) || control.state.load(Acquire) != wire::IDLE {
            return;
        }
        PROBED.store(true, Relaxed);
        let region = control.region_bytes.load(Relaxed);
        let sequence = control.sequence.load(Relaxed).wrapping_add(1);
        let started = ticks();
        control.operation.store(wire::READ, Relaxed);
        control.offset.store(0, Relaxed);
        control.length.store(4096, Relaxed);
        control.sequence.store(sequence, Relaxed);
        if !control.publish_request() {
            return;
        }
        let mut since = None;
        while control.state.load(Acquire) == wire::REQUEST {
            if !wait(&mut since) {
                break;
            }
        }
        let mut head = [0u8; 8];
        let ok = control.state.load(Acquire) == wire::REPLY
            && control.answered.load(Relaxed) == sequence
            && control.result.load(Relaxed) == wire::OK
            && abi::storage::workspace_pages::SharedWindow::Bytes(window)
                .load(0, &mut head)
                .is_some();
        let result = control.result.load(Relaxed);
        let ok = control.finish_reply() && ok;
        let micros = ticks().saturating_sub(started).saturating_mul(1_000_000) / frequency();
        serial_println!(
            "[LINUXCOMPAT][STORE_WINDOW] ready={} region_bytes={} first_block_magic_ok={} result={} us={} acceptance_eligible=false",
            ok,
            region,
            ok && &head == b"KGPKIMG1",
            result,
            micros
        );
    }
}
