//! Runtime side of shutdown and restart (decisions in `machine_power_core`).

use super::machine_power_core::{MachinePower, PendingWork, PowerAction, Refusal, Step};
use crate::drivers::framebuffer::write_str;
use crate::ui::shell::ShellNoticeKindV1;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicU64, Ordering};

/// Source label of the control request, by which its response is found.
pub(crate) const CONTROL_SOURCE: &str = "machine_power";

static POWER: Mutex<MachinePower> = Mutex::new(MachinePower::new());
/// Status and reason of a response: `ANSWERED | status << 32 | reason`.
static ANSWER: AtomicU64 = AtomicU64::new(0);
const ANSWERED: u64 = 1 << 63;

/// Everything that has to be on the disk before the machine may end. Whoever
/// keeps user data in this process adds its own state here.
fn pending_work() -> PendingWork {
    let (composition_waiting, save_failed) = crate::ui::shell_store::save_state();
    PendingWork {
        waiting: if composition_waiting {
            Some("構成の保存が終わっていません")
        } else if super::codex_login::saving() {
            Some("アカウント情報の保存が終わっていません")
        } else if crate::storage::documents::pending_document_saves() > 0 {
            Some("ノートの保存が終わっていません")
        } else if crate::storage::persistence::has_pending_wait() {
            Some("ディスクへの保存がまだ確かめられていません")
        } else {
            None
        },
        save_failed: save_failed || crate::storage::persistence::unknown_outcome(),
        unsaved_note: crate::ui::memo::has_unsaved(),
    }
}

/// Start shutting down or restarting and say so in the terminal.
pub(crate) fn request(action: PowerAction, forced: bool) {
    let now_ms = crate::orchestrator::monotonic_ms();
    let work = pending_work();
    let outcome = POWER.lock().request(action, forced, now_ms);
    write_str("[power] ");
    match outcome {
        Ok(()) => {
            if !forced {
                crate::ui::memo::keep_unsaved();
            }
            ANSWER.store(0, Ordering::Release);
            write_str(action.doing());
            if let (false, Some(what)) = (forced, work.waiting) {
                write_str(": ");
                write_str(what);
            }
            write_str("\n");
        }
        Err(refusal) => report(action, refusal),
    }
}

/// `poweroff` and `power off`. Where DisplayOS can stop its devices itself the
/// command keeps that meaning. On the desktop it cannot, so there the command
/// ends the machine; nothing is stopped before the machine really ends.
pub(crate) fn poweroff_command() {
    if crate::drivers::input::virtio_input::shutdown_would_refuse() {
        request(PowerAction::Off, false);
    } else {
        crate::runtime::tasks::shell_poweroff();
    }
}

pub(crate) fn in_progress() -> bool {
    POWER.lock().in_progress()
}

/// A response to the control request. Called with the transport locked.
pub(crate) fn note_answer(status: u32, reason: u32) {
    ANSWER.store(
        ANSWERED | u64::from(status & 0x7fff_ffff) << 32 | u64::from(reason),
        Ordering::Release,
    );
}

/// One pass of the shell loop. True when it wrote to the terminal, so that
/// the caller draws the input line again.
pub(crate) fn poll(now_ms: u64) -> bool {
    if !in_progress() {
        return false;
    }
    let work = pending_work();
    let answer = ANSWER.swap(0, Ordering::AcqRel);
    let answer =
        (answer & ANSWERED != 0).then_some((((answer & !ANSWERED) >> 32) as u32, answer as u32));
    let mut step = POWER.lock().tick(now_ms, work, answer);
    if let Step::Ask {
        action,
        deadline_ms,
    } = step
    {
        step = if crate::orchestrator::spawn::spawn_enqueue_control_machine_power(
            action.operation() as u32,
            deadline_ms,
            CONTROL_SOURCE,
        ) {
            Step::Nothing
        } else {
            POWER.lock().ask_failed()
        };
    }
    let Step::Refused(action, refusal) = step else {
        return false;
    };
    write_str("\n[power] ");
    report(action, refusal);
    let mut text = alloc::string::String::from(action.not_done());
    text.push_str(": ");
    text.push_str(refusal.reason());
    crate::ui::shell_feed::notify(ShellNoticeKindV1::Attention, &text);
    true
}

fn report(action: PowerAction, refusal: Refusal) {
    write_str(action.not_done());
    write_str(": ");
    write_str(refusal.reason());
    if let Refusal::Failed(reason) = refusal {
        write_str(&alloc::format!(" (0x{reason:x})"));
    }
    write_str("\n");
    if refusal.can_be_forced() {
        write_str(&alloc::format!(
            "[power] このまま続けるには `{} now` と打ちます。保存していない内容は残らないことがあります\n",
            action.verb()
        ));
    }
}
