//! The lines typed at the prompt across boots, on StorageOS's acknowledged
//! named-file channel, as the composition is (`ui::shell_store`): the file
//! is read once when StorageOS answers, and written whole after lines were
//! added, not on every key. What goes into it and how is `history_file`.
//!
//! With `history = off` nothing typed is written, and the file is emptied
//! once: what was kept does not stay on the disk.

use crate::shell::history_file::{self, HISTORY_FILE, HISTORY_HEADER};
use crate::storage::persistence::{self, Completion, Error};
use crate::util::sync::Mutex;
use abi::storage_channel::StorageFileRejectionV1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Media {
    /// Not read yet: StorageOS was not there or the channel was busy.
    Unread,
    Reading,
    Ready,
    Writing,
    /// This boot has no disk: the history lasts for the boot.
    SessionOnly,
    /// The last request failed. A new line tries again.
    Failed,
}

struct Store {
    media: Media,
    /// The history changed since it was last written.
    dirty: bool,
    /// The composition's `history` when last looked at.
    kept: Option<bool>,
    /// The file was read (or found missing): writing it loses nothing.
    read: bool,
    /// A clear or an off setting before the first read makes that reply obsolete.
    discard_read: bool,
}

static STORE: Mutex<Store> = Mutex::new(Store {
    media: Media::Unread,
    dirty: false,
    kept: None,
    read: false,
    discard_read: false,
});

/// A line was added to the history, or it was cleared: the file is
/// written again when the channel is free.
pub(crate) fn changed() {
    let enabled = crate::ui::shell::shell_history_enabled();
    let mut store = STORE.lock();
    store.dirty |= enabled;
    if !store.dirty {
        return;
    }
    if store.media == Media::Failed {
        // A file that could not be read is read again before it is
        // written over.
        store.media = if store.read {
            Media::Ready
        } else {
            Media::Unread
        };
    }
}

/// Whether something waits to be read or written: the shell's wait wakes
/// in time to hand it over.
pub(crate) fn pending() -> bool {
    let store = STORE.lock();
    store.media == Media::Unread || (store.media == Media::Ready && store.dirty)
}

/// What the screen says of the history: how many lines, kept on the disk
/// or not, and whether they are written yet.
pub(crate) fn report() -> alloc::string::String {
    let count = unsafe { crate::runtime::tasks::display_state_ref().history.len() };
    let kept = crate::ui::shell::shell_history_enabled();
    let store = STORE.lock();
    let disk = match (kept, store.media) {
        (false, _) => "次の起動には残しません（history = off）",
        (true, Media::SessionOnly) => "ディスクが無いので、この起動の間だけです",
        (true, Media::Failed) => "ディスクに書けませんでした。次の行でもう一度書きます",
        (true, Media::Unread | Media::Reading) => "ディスクから読むのを待っています",
        (true, _) if store.dirty => "ディスクに書くのを待っています",
        (true, Media::Writing) => "ディスクに書いています",
        (true, _) => "ディスクに残しています",
    };
    alloc::format!("入力の履歴: {count} 行。{disk}。\n")
}

/// The line being run cleared the history: it is not kept either.
static CLEARED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Whether the line just run cleared the history; asking forgets it.
pub(crate) fn take_cleared() -> bool {
    CLEARED.swap(false, core::sync::atomic::Ordering::AcqRel)
}

/// Forgets every line typed, in the file too.
pub(crate) fn clear() -> usize {
    CLEARED.store(true, core::sync::atomic::Ordering::Release);
    let count = unsafe {
        let state = crate::runtime::tasks::display_state_mut();
        let count = state.history.len();
        state.history.clear();
        state.hist_idx = -1;
        count
    };
    {
        let mut store = STORE.lock();
        store.discard_read = true;
        store.dirty = true;
    }
    changed();
    count
}

/// Hands the next request to the channel when it is free. Called once per
/// step of the shell's loop.
pub(crate) fn step() {
    let kept = crate::ui::shell::shell_history_enabled();
    let mut store = STORE.lock();
    if store.kept != Some(kept) {
        // Turned off: the file is emptied. Turned on: what this boot typed
        // is written.
        if store.kept.is_some() {
            store.dirty = true;
        }
        store.discard_read |= !kept;
        store.kept = Some(kept);
    }
    if !matches!(store.media, Media::Unread | Media::Ready)
        || (store.media == Media::Ready && !store.dirty)
    {
        return;
    }
    // The composition goes first when it is to be saved.
    if crate::ui::shell_store::save_waits() {
        return;
    }
    let content = match store.media {
        Media::Unread => None,
        Media::Ready if store.dirty => Some(if kept {
            let history = unsafe { &crate::runtime::tasks::display_state_ref().history };
            history_file::encode(
                history.iter().map(|entry| entry.as_slice()),
                &crate::runtime::launch_report::open_lines(),
            )
        } else {
            alloc::format!("{HISTORY_HEADER}\n")
        }),
        _ => return,
    };
    let writing = content.is_some();
    match persistence::submit_history(HISTORY_FILE, content.as_deref()) {
        Ok(()) => {
            if writing {
                store.dirty = false;
                store.media = Media::Writing;
            } else {
                store.media = Media::Reading;
            }
        }
        Err(Error::Busy | Error::NotAttached) => {}
        Err(Error::NotMapped) => store.media = Media::SessionOnly,
        Err(_) => store.media = Media::Failed,
    }
}

/// StorageOS's answer, checked by the channel against its request.
pub(crate) fn completed(answer: Result<Completion, Error>) {
    use StorageFileRejectionV1 as R;
    let mut store = STORE.lock();
    let reading = store.media == Media::Reading;
    store.media = match answer {
        Ok(Completion::File {
            content: Some(bytes),
            ..
        }) if reading => {
            let allow = !store.discard_read && crate::ui::shell::shell_history_enabled();
            if allow {
                crate::runtime::launch_report::was_open(history_file::opened(&bytes));
            }
            let state = unsafe { crate::runtime::tasks::display_state_mut() };
            store.dirty |= history_file::apply_disk_read(&mut state.history, &bytes, allow);
            state.hist_idx = -1;
            store.read = true;
            Media::Ready
        }
        Ok(Completion::File { content: None, .. }) if !reading => Media::Ready,
        Ok(Completion::Rejected { reason, .. }) => match R::from_code(reason) {
            Some(R::DeviceUnavailable) => Media::SessionOnly,
            Some(R::FileNotFound) if reading => {
                store.read = true;
                Media::Ready
            }
            _ => Media::Failed,
        },
        _ => Media::Failed,
    };
}
