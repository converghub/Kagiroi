//! The page and the conversion as `runtime::live_trial` notes them.

use super::{Composing, EDITOR, composing};
use alloc::string::String;
use core::fmt::Write as _;

/// Adds the document in view, its caret, selection and steps, and what is
/// being composed there. `shown` is false when the page draws a composition
/// other than the one the composer holds. `quote` writes a string.
pub(crate) fn trial_state(
    out: &mut String,
    quote: fn(&mut String, &mut dyn Iterator<Item = char>),
) {
    let guard = EDITOR.lock();
    let (Some(editor), Some(composer)) = (guard.as_ref(), guard.composer()) else {
        out.push_str("null");
        return;
    };
    let now = composing(composer);
    let (buffer, drawn): (_, &Composing) = editor.trial_parts();
    let _ = write!(out, "{{\"kana\":{},\"pre\":", composer.enabled());
    quote(out, &mut now.preedit.iter().copied());
    let _ = write!(
        out,
        ",\"at\":{},\"phrase\":[{},{}],\"list\":[",
        now.caret, now.phrase.start, now.phrase.end
    );
    for (index, one) in now.candidates.iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        quote(out, &mut one.chars());
    }
    let _ = write!(
        out,
        "],\"chosen\":{},\"first\":{},\"total\":{},\"shown\":{}",
        now.selected,
        now.first,
        now.total,
        now == *drawn
    );
    if let Some(buffer) = buffer {
        out.push_str(",\"text\":");
        if buffer.chars().len() > 2_000 {
            // Of a long one only whether it is the same.
            let sum = buffer.chars().iter().fold(0u64, |sum, ch| {
                sum.rotate_left(5).wrapping_mul(31) ^ u64::from(u32::from(*ch))
            });
            let _ = write!(out, "\"{} {sum:x}\"", buffer.chars().len());
        } else {
            quote(out, &mut buffer.chars().iter().copied());
        }
        let _ = write!(out, ",\"caret\":{},\"selected\":", buffer.caret());
        let _ = match buffer.selection() {
            Some((from, to)) => write!(out, "[{from},{to}]"),
            None => write!(out, "null"),
        };
        let (undo, redo) = buffer.steps();
        let _ = write!(out, ",\"undo\":{undo},\"redo\":{redo}");
    }
    out.push('}');
}
