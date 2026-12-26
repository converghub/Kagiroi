//! Structured observation of the shell's pointer on the edit line.
//!
//! Every payload is a read-only projection of the pointer the shell step
//! sampled, the edit row's geometry and the line selection the step's pointer
//! handling left behind. It is emitted only when the pointer moved or a button
//! changed, so a host can aim a relative pointer at a line cell and confirm
//! what the shell did with it. Observation never changes the line, cursor,
//! selection or clipboard.
use crate::shell::line_editor_projection::hash_chars;
use abi::klog2::{
    KlogShellPointerV1, SHELL_LINE_EDITOR_REDACTED_HASH, SHELL_POINTER_FLAG_COPIED,
    SHELL_POINTER_FLAG_LINE_REDACTED, SHELL_POINTER_FLAG_ON_EDIT_ROW, SHELL_POINTER_FLAG_SELECTION,
    SHELL_POINTER_FLAG_SYNTHETIC_BUILD, SHELL_POINTER_NO_ROW, SHELL_POINTER_TRANSITION_DRAGGED,
    SHELL_POINTER_TRANSITION_MOVED, SHELL_POINTER_TRANSITION_PRESSED,
    SHELL_POINTER_TRANSITION_RELEASED, SHELL_POINTER_VERSION_V1,
};
use core::sync::atomic::{AtomicU64, Ordering};

/// Same self-report as the line-editor observation.
const SYNTHETIC_BUILD: bool = cfg!(any(
    feature = "verify-shell-ux",
    feature = "verify-native-window-probe",
    feature = "auto-route-serial",
));

static POINTER_SEQ: AtomicU64 = AtomicU64::new(0);
/// Last sampled (x, y, buttons); `None` before the first sample, which only
/// records the starting state.
static LAST_SAMPLE: crate::util::sync::Mutex<Option<(usize, usize, u8)>> =
    crate::util::sync::Mutex::new(None);

fn clamp_u16(value: usize) -> u16 {
    value.min(u16::MAX as usize) as u16
}

/// Called once per shell step after the step's pointer handling. `anchor` is
/// the line selection anchor, `copied` whether this step's release copied.
pub(crate) fn observe_shell_pointer(
    x: usize,
    y: usize,
    previous_buttons: u8,
    buttons: u8,
    line: &[char],
    cursor: usize,
    anchor: Option<usize>,
    copied: bool,
) {
    {
        let mut last = LAST_SAMPLE.lock();
        let sample = (x, y, buttons);
        match *last {
            None => {
                *last = Some(sample);
                return;
            }
            Some(previous) if previous == sample => return,
            Some(_) => *last = Some(sample),
        }
    }
    let was_down = previous_buttons & 1 != 0;
    let is_down = buttons & 1 != 0;
    let transition = match (was_down, is_down) {
        (false, true) => SHELL_POINTER_TRANSITION_PRESSED,
        (true, false) => SHELL_POINTER_TRANSITION_RELEASED,
        (true, true) => SHELL_POINTER_TRANSITION_DRAGGED,
        (false, false) => SHELL_POINTER_TRANSITION_MOVED,
    };
    let mut flags = 0u8;
    if SYNTHETIC_BUILD {
        flags |= SHELL_POINTER_FLAG_SYNTHETIC_BUILD;
    }
    if crate::ui::terminal::input_char_index_at_pointer(line, x as i32, y as i32).is_some() {
        flags |= SHELL_POINTER_FLAG_ON_EDIT_ROW;
    }
    if copied {
        flags |= SHELL_POINTER_FLAG_COPIED;
    }
    let cursor = cursor.min(line.len());
    let (lo, hi) = match anchor {
        Some(anchor) => {
            flags |= SHELL_POINTER_FLAG_SELECTION;
            let anchor = anchor.min(line.len());
            (anchor.min(cursor), anchor.max(cursor))
        }
        None => (cursor, cursor),
    };
    let redacted = crate::shell::commands::shell_command_redaction_text(line).is_some();
    let (line_hash, selection_hash, line_len, cursor, lo, hi) = if redacted {
        flags |= SHELL_POINTER_FLAG_LINE_REDACTED;
        (
            SHELL_LINE_EDITOR_REDACTED_HASH,
            SHELL_LINE_EDITOR_REDACTED_HASH,
            0,
            0,
            0,
            0,
        )
    } else {
        (
            hash_chars(line),
            hash_chars(&line[lo..hi]),
            clamp_u16(line.len()),
            clamp_u16(cursor),
            clamp_u16(lo),
            clamp_u16(hi),
        )
    };
    let (row_x, row_y, cell_w, cell_h) = match crate::ui::terminal::input_row_geometry() {
        Some((row_x, row_y, cell_w, cell_h)) if row_x >= 0 && row_y >= 0 => (
            row_x as u32,
            row_y as u32,
            cell_w.min(u16::MAX as u32) as u16,
            cell_h.min(u16::MAX as u32) as u16,
        ),
        _ => (SHELL_POINTER_NO_ROW, SHELL_POINTER_NO_ROW, 0, 0),
    };
    let payload = KlogShellPointerV1 {
        pointer_seq: POINTER_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        line_hash,
        selection_hash,
        pointer_x: x.min(u32::MAX as usize) as u32,
        pointer_y: y.min(u32::MAX as usize) as u32,
        row_x,
        row_y,
        cell_w,
        cell_h,
        line_len,
        cursor,
        selection_lo: lo,
        selection_hi: hi,
        buttons,
        transition,
        flags,
        version: SHELL_POINTER_VERSION_V1,
        reserved: 0,
    };
    let _ = crate::trace::klog2::emit_shell_pointer_observed(&payload);
}
