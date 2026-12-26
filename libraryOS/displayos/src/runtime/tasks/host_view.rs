//! The desktop's end of HostView V1: takes the UART lease of this boot when
//! the desktop was built for it, and keeps what the launcher sends for the
//! shell to show. The lane is display only and one way; nothing here answers
//! it, and nothing that came over it is run, parsed as a command or saved.

use crate::ui::shell::{
    HostViewEventV1, HostViewIoErrorV1, HostViewIoV1, HostViewReceiverV1, MacText, SHELL_MAC_LANE,
    ShellMacV1,
};
use crate::util::sync::Mutex;

/// KLog2 `AppEffectObserved` ("HV"): that bytes were accepted for display,
/// stopped coming, or were refused. Never that what they say is true.
const EFFECT_FIRST: u32 = 0x4856_0001;
const EFFECT_STALE: u32 = 0x4856_0002;
const EFFECT_REFUSED: u32 = 0x4856_0003;

static RECEIVER: Mutex<HostViewReceiverV1> = Mutex::new(HostViewReceiverV1::new());

struct UartLease;

impl HostViewIoV1 for UartLease {
    fn available(&mut self) -> bool {
        #[cfg(target_arch = "aarch64")]
        {
            let boot_info = unsafe {
                libos_common::bootinfo::BootInfo::from_ptr(
                    libos_common::bootinfo::BOOTINFO_UVA as *const u8,
                )
            };
            boot_info.is_some_and(|info| {
                info.is_valid_tlv()
                    && info.has_abi_feature(abi::version::EXO_ABI_FEATURE_OPAQUE_UART_RX_LEASE_V1)
            })
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            false
        }
    }

    fn acquire(&mut self) -> Result<u32, HostViewIoErrorV1> {
        match crate::host::syscall::sys_exo_opaque_uart_rx_lease_acquire_v1() {
            token if token > 0 => u32::try_from(token).map_err(|_| HostViewIoErrorV1::Failed),
            error if error == -abi::errno::EBUSY || error == -abi::errno::EAGAIN => {
                Err(HostViewIoErrorV1::WouldBlock)
            }
            _ => Err(HostViewIoErrorV1::Failed),
        }
    }

    fn read(&mut self, token: u32, out: &mut [u8]) -> Result<usize, HostViewIoErrorV1> {
        match crate::host::syscall::sys_exo_opaque_uart_rx_lease_read_v1(
            token,
            out.as_mut_ptr(),
            out.len(),
        ) {
            read if read > 0 => usize::try_from(read).map_err(|_| HostViewIoErrorV1::Failed),
            none if none == 0 || none == -abi::errno::EAGAIN || none == -abi::errno::EBUSY => {
                Err(HostViewIoErrorV1::WouldBlock)
            }
            _ => Err(HostViewIoErrorV1::Failed),
        }
    }

    fn release(&mut self, token: u32) {
        let _ = crate::host::syscall::sys_exo_opaque_uart_rx_lease_release_v1(token);
    }
}

/// One step of the lane; when to come again. Runs before anything a person
/// starts can run, so nothing else can have taken the lease first.
pub(crate) fn tick(now_ms: u64) -> Option<u64> {
    if !SHELL_MAC_LANE {
        return None;
    }
    let (due, event, before, after) = {
        let mut receiver = RECEIVER.lock();
        let before = receiver.view(now_ms);
        let (due, event) = receiver.tick(now_ms, &mut UartLease);
        (due, event, before, receiver.view(now_ms))
    };
    if let Some(event) = event {
        let effect = match event {
            HostViewEventV1::First => EFFECT_FIRST,
            HostViewEventV1::Stale => EFFECT_STALE,
            HostViewEventV1::Refused => EFFECT_REFUSED,
        };
        crate::trace::klog2::emit_app_effect_observed(
            now_ms,
            effect,
            1,
            u32::from(after.run_code),
            RECEIVER.lock().refused,
        );
    }
    follow(now_ms, &before, &after);
    due
}

/// Has the shell show what changed: at once when the Mac's side changed, and
/// while the open copy moves by itself (its freshness line, the step that
/// beats) at every step of the lane, or once a second with motion off.
fn follow(now_ms: u64, before: &ShellMacV1, after: &ShellMacV1) {
    static DRAWN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    // The age, the Mac's clock and the time of the newest frame move on
    // their own; the open sheet follows them below.
    let still = |mac: &ShellMacV1| ShellMacV1 {
        age_s: 0,
        host_unix_ms: 0,
        frame_ms: 0,
        ..*mac
    };
    let news = still(before) != still(after);
    if news {
        crate::ui::shell_feed::request_refresh();
    }
    if after.asked_ms != 0 && after.asked_ms != before.asked_ms {
        tell_terminal(after);
        // The card of the notice opens the copy, where what waits is read.
        if let Some((text, _)) = crate::ui::shell::shell_mac_ask_note(after) {
            crate::ui::shell_feed::notify_opening(
                crate::ui::shell::ShellNoticeKindV1::Attention,
                text.as_str(),
                crate::ui::shell::ShellNoticeOpenV1::Mac,
            );
        }
    }
    if !crate::ui::shell_palette::shows_mac() {
        return;
    }
    let step = if crate::ui::shell::shell_config().motion {
        now_ms
    } else {
        now_ms / 1000
    };
    if DRAWN.swap(step, core::sync::atomic::Ordering::Relaxed) != step || news {
        crate::ui::compositor::refresh_shell_sheet();
    }
}

/// Says in the terminal that has the keyboard that something began to wait
/// for the owner, when the composition asks for it (`ai.terminal`). The line
/// waits for nothing there: it is decided on the Mac.
fn tell_terminal(mac: &ShellMacV1) {
    if !crate::ui::shell::shell_config().ai.terminal {
        return;
    }
    let Some((text, facts)) = crate::ui::shell::shell_mac_ask_note(mac) else {
        return;
    };
    let note = crate::ui::terminal::Note {
        mark: crate::ui::terminal::NoteMark::Asks,
        depth: 0,
        label: "外部AI",
        facts: alloc::string::String::from(facts),
        urgent: true,
        quiet: false,
        wraps: false,
    };
    let _ = crate::ui::terminal::surface_add_note(text.as_str(), note);
}

/// What the shell shows of the Mac's side now.
pub(crate) fn shell_view() -> ShellMacV1 {
    if !SHELL_MAC_LANE {
        return ShellMacV1::OFF;
    }
    RECEIVER.lock().view(crate::orchestrator::monotonic_ms())
}

/// Gives the UART back: the Codex auth projection needs the same lease. The
/// copy ends for this boot.
pub(crate) fn hand_over() {
    if SHELL_MAC_LANE {
        RECEIVER.lock().hand_over(&mut UartLease);
        crate::ui::shell_feed::request_refresh();
    }
}

/// What ending the desktop has to say about the Mac's work, for whoever asks
/// the question. `None` says nothing.
pub(crate) fn shutdown_note() -> Option<MacText<192>> {
    crate::ui::shell::shell_mac_shutdown_note(&shell_view())
}

/// Takes the mark and the bottom bar's words away for this boot, or brings
/// them back.
pub(crate) fn set_hidden(hidden: bool) {
    RECEIVER.lock().set_hidden(hidden);
    crate::ui::shell_feed::request_refresh();
}
