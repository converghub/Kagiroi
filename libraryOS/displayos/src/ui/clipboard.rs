use crate::util::sync::Mutex;
use alloc::sync::Arc;

use core::sync::atomic::{AtomicU32, Ordering};

// Simple global clipboard (text only, UTF-8 bytes). Size-limited to avoid abuse.
const CLIP_MAX: usize = 64 * 1024; // 64 KiB

static CLIPBUF: Mutex<Option<Arc<[u8]>>> = Mutex::new(None);

/// Changes with every text that is set, so that what holds a copy of it
/// knows it is old.
static GENERATION: AtomicU32 = AtomicU32::new(0);

pub fn generation() -> u32 {
    GENERATION.load(Ordering::Acquire)
}

/// Set clipboard text (truncates if larger than limit). Returns stored length.
pub fn set_text(s: &str) -> usize {
    let n = s.floor_char_boundary(s.len().min(CLIP_MAX));
    let snapshot = (n > 0).then(|| Arc::from(&s.as_bytes()[..n]));
    let mut clip = CLIPBUF.lock();
    *clip = snapshot;
    GENERATION.fetch_add(1, Ordering::AcqRel);
    n
}

/// A paste keeps the exact bytes it started with even if another copy arrives.
pub fn get_text() -> Arc<[u8]> {
    CLIPBUF.lock().clone().unwrap_or_default()
}

pub fn is_empty() -> bool {
    CLIPBUF.lock().is_none()
}

pub fn clear() {
    set_text("");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_keeps_a_utf8_snapshot_across_clipboard_changes() {
        clear();
        assert!(is_empty());
        let before = generation();
        assert_eq!(set_text("hello"), 5);
        assert_ne!(before, generation());
        let pasted = get_text();
        assert!(Arc::ptr_eq(&pasted, &get_text()));
        let oversized = alloc::string::String::from("a").repeat(CLIP_MAX - 1) + "語";
        assert_eq!(set_text(&oversized), CLIP_MAX - 1);
        assert_eq!(get_text().len(), CLIP_MAX - 1);
        assert!(core::str::from_utf8(&get_text()).is_ok());
        clear();
        assert!(get_text().is_empty());
        assert_eq!(&*pasted, b"hello");
    }
}
