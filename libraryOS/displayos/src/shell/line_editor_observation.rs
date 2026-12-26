//! Structured observation of the shell line editor's reverse history search.
//!
//! Every payload is a read-only projection of the caller's real line buffer,
//! cursor and the reverse search's query at the edit boundary. Observation never
//! changes editing state, history, submission or dispatch, and a failed
//! emission does not alter the editor (KLog2 proof loss is recorded by the
//! ring as `TraceLoss` instead).
use crate::shell::line_editor_projection::{SearchView, payload, project_view};
use abi::klog2::{
    SHELL_LINE_EDITOR_TRANSITION_ACTIVATED, SHELL_LINE_EDITOR_TRANSITION_CANCELLED,
    SHELL_LINE_EDITOR_TRANSITION_SELECTED, SHELL_LINE_EDITOR_TRANSITION_UPDATED,
};
use core::sync::atomic::{AtomicU64, Ordering};

/// A DisplayOS image built with a feature that injects synthetic shell input
/// or shell KLog2 markers reports itself in every observation.
const SYNTHETIC_BUILD: bool = cfg!(any(
    feature = "verify-shell-ux",
    feature = "verify-native-window-probe",
    feature = "auto-route-serial",
));

static EDITOR_SEQ: AtomicU64 = AtomicU64::new(0);
/// Last emitted searching view; `None` outside a search session.
static LAST_VIEW: crate::util::sync::Mutex<Option<SearchView>> =
    crate::util::sync::Mutex::new(None);

/// The search query exactly as the shell's reverse search holds it.
pub(crate) type SearchQuery = heapless::Vec<char, 64>;

fn view(query: &SearchQuery, line: &[char], cursor: usize) -> SearchView {
    let history = unsafe { &crate::runtime::tasks::display_state_ref().history };
    project_view(
        query.as_slice(),
        line,
        cursor,
        crate::shell::hist_find_rev(history, query).is_some(),
        crate::shell::commands::shell_command_redaction_text(line).is_some(),
        SYNTHETIC_BUILD,
    )
}

fn emit(transition: u8, view: SearchView) {
    let history_len = unsafe { crate::runtime::tasks::display_state_ref().history.len() };
    let payload = payload(
        EDITOR_SEQ.fetch_add(1, Ordering::Relaxed) + 1,
        crate::runtime::tasks::SHELL_ENTER_SEQ.load(Ordering::Relaxed),
        crate::runtime::tasks::SHELL_LINEBUF_SEQ.load(Ordering::Relaxed),
        history_len,
        transition,
        view,
    );
    let _ = crate::trace::klog2::emit_shell_line_editor_observed(&payload);
}

/// Ctrl-R entered the search. `line`/`cursor` are the pre-activation edit line.
pub(crate) fn observe_reverse_search_activated(line: &[char], cursor: usize) {
    let current = view(&SearchQuery::new(), line, cursor);
    *LAST_VIEW.lock() = Some(current);
    emit(SHELL_LINE_EDITOR_TRANSITION_ACTIVATED, current);
}

/// One pending search step finished. Emits only an observable change of the
/// query, preview line or cursor since the previous observation.
pub(crate) fn observe_reverse_search_pending(query: &SearchQuery, line: &[char], cursor: usize) {
    let current = view(query, line, cursor);
    let mut last = LAST_VIEW.lock();
    if *last == Some(current) {
        return;
    }
    *last = Some(current);
    drop(last);
    emit(SHELL_LINE_EDITOR_TRANSITION_UPDATED, current);
}

/// Enter selected (`cancelled=false`) or Escape restored (`cancelled=true`).
/// `line`/`cursor` are the shell's line buffer after the completion applied.
pub(crate) fn observe_reverse_search_done(
    cancelled: bool,
    query: &SearchQuery,
    line: &[char],
    cursor: usize,
) {
    let current = view(query, line, cursor);
    *LAST_VIEW.lock() = None;
    emit(
        if cancelled {
            SHELL_LINE_EDITOR_TRANSITION_CANCELLED
        } else {
            SHELL_LINE_EDITOR_TRANSITION_SELECTED
        },
        current,
    );
}
