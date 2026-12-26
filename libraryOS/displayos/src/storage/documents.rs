//! The documents a person keeps: the one store of them, on StorageOS's
//! named-file channel.
//!
//! What is kept where is `index`, what is done in which order is `engine`
//! (both pure); this file gives the engine's requests to the channel, its
//! answers back, and tells whoever asked. Nothing is read before someone
//! asks for a document, and saving waits behind the composition and a
//! command a person typed (`persistence`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::storage::persistence::{self, Completion, Error};
use crate::ui::shell::ShellNoticeKindV1;
use crate::util::sync::{Mutex, MutexGuard};
use abi::storage_channel::StorageFileRejectionV1;

pub mod engine;
pub mod index;

use engine::{Answer, Refused, Store, Unfinished};
pub use engine::{Asker, Job, News, Which, Why};
pub use index::Index;

static STORE: Mutex<Store> = Mutex::new(Store::new());
/// What the store had to do before the change under way, while a version of
/// the desktop is on trial.
static BEFORE: Mutex<Option<Unfinished>> = Mutex::new(None);

struct Held(MutexGuard<'static, Store>);

impl core::ops::Deref for Held {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.0
    }
}

impl core::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.0
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        BEFORE.lock().take();
    }
}

/// The store, for one change. When a version fell with it, it starts anew
/// with what it had to do.
fn store() -> Held {
    let mut store = STORE.lock();
    let mut before = BEFORE.lock();
    if let Some(left) = before.take() {
        // Half changed: nothing runs on it again, not even to free it.
        core::mem::forget(core::mem::replace(&mut *store, Store::again(left)));
    }
    if crate::ui::memo::on_trial() {
        *before = Some(store.unfinished());
    }
    Held(store)
}

/// How long a request is offered to a channel that does not take it. A
/// request StorageOS never answers holds the channel for the rest of the
/// boot: whoever waits behind it is told instead of waiting for ever.
const SILENT_MS: u64 = 45_000;
/// Since when the channel takes nothing; 0 while it does.
static REFUSED_SINCE: AtomicU64 = AtomicU64::new(0);

/// Asks for something to be done. The asker is told what became of it; an
/// error says it was not even queued.
pub fn request(asker: Asker, job: Job) -> Result<(), Why> {
    #[cfg(feature = "live-sentence-trial")]
    let save = matches!(job, Job::Write { .. });
    let queued = store().request(asker, job);
    crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("documents"));
    #[cfg(feature = "live-sentence-trial")]
    if save {
        crate::runtime::live_trial::comes_to(crate::runtime::live_trial::Place::Asked);
    }
    queued
}

/// How many saves are not confirmed yet: what ends the system asks this
/// before it does.
#[allow(dead_code)]
pub fn pending_document_saves() -> usize {
    store().pending_writes()
}

/// Whether a job waits or is under way: the shell's wait then wakes on time
/// to take it on.
pub fn pending() -> bool {
    !store().idle()
}

/// Reads something from the index StorageOS last confirmed; `None` while it
/// was not read.
pub fn with_index<T>(f: impl FnOnce(&Index) -> T) -> Option<T> {
    store().index().map(f)
}

/// Gives the next request to the channel when it is free. Called once per
/// step of the shell's loop.
pub fn step() {
    let mut store = store();
    // Keeping unsaved text waits while the composition is to be saved.
    if store.next_is_unhurried() && crate::ui::shell_store::save_waits() {
        return;
    }
    if let Some(request) = store.next() {
        match persistence::submit_document(
            &request.file,
            request.content.as_deref(),
            request.report,
        ) {
            Ok(()) => {
                REFUSED_SINCE.store(0, Ordering::Relaxed);
                store.accepted();
            }
            Err(Error::Busy | Error::NotAttached) => {
                let now = crate::orchestrator::monotonic_ms().max(1);
                let since = match REFUSED_SINCE.compare_exchange(
                    0,
                    now,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => now,
                    Err(since) => since,
                };
                store.refused(if now.saturating_sub(since) >= SILENT_MS {
                    Refused::Silent
                } else {
                    Refused::Later
                });
            }
            Err(Error::NotMapped) => store.refused(Refused::NoChannel),
            Err(_) => store.refused(Refused::Invalid),
        }
    }
    drop(store);
    deliver();
}

/// StorageOS's answer, checked by the channel against its request.
pub(crate) fn completed(answer: Result<Completion, Error>) {
    use StorageFileRejectionV1 as R;
    let answer = match answer {
        Ok(Completion::File {
            content: Some(bytes),
            ..
        }) => Answer::Loaded(bytes),
        Ok(Completion::File { content: None, .. }) => Answer::Saved,
        Ok(Completion::Rejected { reason, .. }) => match R::from_code(reason) {
            Some(R::DeviceUnavailable) => Answer::NoDisk,
            Some(R::CapacityExhausted) => Answer::Full,
            Some(R::FileNotFound) => Answer::NotFound,
            Some(R::FileNotCommitted) => Answer::NotConfirmed,
            // StorageOS took the store out of service (quarantine).
            None if reason == 604 => Answer::Stopped,
            None if reason == 301 => Answer::Damaged,
            _ => Answer::NotConfirmed,
        },
        Ok(Completion::WorkspaceAttached | Completion::Reader(_)) => Answer::Damaged,
        Err(_) => Answer::NotConfirmed,
    };
    store().answered(answer);
    deliver();
}

/// Tells each asker what became of its jobs. What a version falls with is
/// told once more.
fn deliver() {
    loop {
        let Some(news) = store().news().cloned() else {
            return;
        };
        match news.asker() {
            Asker::Terminal(session) => {
                tell_terminal(session, &news);
                // The Memo window may show what the command changed.
                let read = matches!(
                    news,
                    News::Listed { .. } | News::Text { .. } | News::Failed { .. }
                );
                if !read {
                    crate::ui::memo::documents_changed();
                }
            }
            Asker::Memo => crate::ui::memo::told(news),
            Asker::Palette => crate::ui::shell_palette::notes_arrived(),
        }
        store().take_news();
    }
}

/// The result of a command, in the terminal that ran it. While another
/// terminal has the keyboard a line there would be in the wrong place: the
/// bottom bar says what happened instead.
fn tell_terminal(session: u8, news: &News) {
    use crate::shell::commands::note_result;
    let ok = !matches!(news, News::Failed { .. });
    if crate::ui::terminal::active_session() == usize::from(session) {
        let listed = with_index(|index| note_result(news, Some(index)));
        let text = listed.unwrap_or_else(|| note_result(news, None));
        crate::drivers::framebuffer::write_str("\n");
        crate::drivers::framebuffer::write_str(&text);
        REDRAW_LINE.store(true, Ordering::Release);
        return;
    }
    let text = match news {
        News::Text { title, .. } => format!("{title} was read: run note show there again"),
        News::Listed { .. } => String::from("The notes were read: run note list there again"),
        news => note_result(news, None),
    };
    crate::ui::shell_feed::notify(
        if ok {
            ShellNoticeKindV1::Ok
        } else {
            ShellNoticeKindV1::Attention
        },
        text.trim_end(),
    );
}

static REDRAW_LINE: AtomicBool = AtomicBool::new(false);

/// Whether a command's result was printed since the last call: the line
/// being typed is drawn again below it.
pub fn take_printed() -> bool {
    REDRAW_LINE.swap(false, Ordering::AcqRel)
}

/// The documents in the order they were last used, for the palette.
pub fn recent(count: usize) -> Vec<(u16, String)> {
    with_index(|index| {
        index
            .live()
            .take(count)
            .map(|entry| (entry.id, entry.title.clone()))
            .collect()
    })
    .unwrap_or_default()
}
