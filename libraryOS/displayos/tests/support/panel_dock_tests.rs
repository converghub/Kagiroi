//! Host tests of client panels (`ui::window::panel_dock`): the rules of the
//! book on the host, and source contracts for where the Wayland runtime and
//! the compositor apply them. Not a guest witness; the guest run is recorded
//! separately as a diagnostic. Included by `wayland_window_ownership_tests`,
//! so that no new Cargo test target changes the pinned inventory.

#[path = "../../src/ui/window/panel_book.rs"]
#[allow(dead_code)]
mod panel_book;

use panel_book::{HOLD_LIMIT_MS, Opened, PanelBook, is_panel_app_id};

type Book = PanelBook<&'static str, u32, 2>;

const ID: &str = "kagiroi.panel.live-swap";
const OTHER: &str = "kagiroi.panel.other";

fn docked(book: &Book) -> Vec<(&'static str, bool)> {
    book.docked().map(|d| (d.title, d.held)).collect()
}

#[test]
fn only_the_app_id_marks_a_panel() {
    assert!(is_panel_app_id(ID));
    assert!(!is_panel_app_id("kagiroi.panel."), "a name must follow");
    assert!(!is_panel_app_id("org.gtk.Demo4"));
    assert!(!is_panel_app_id("org.chromium.Chromium"));
    assert!(!is_panel_app_id(""));
    assert!(!is_panel_app_id(&format!(
        "kagiroi.panel.{}",
        "x".repeat(40)
    )));
}

#[test]
fn panels_dock_in_the_order_they_came_and_a_full_column_refuses() {
    let mut book = Book::new();
    assert_eq!(book.open("org.gtk.Demo4", "gtk", 100), Opened::Refused);
    assert_eq!(book.open(ID, "live-swap", 120), Opened::Card);
    assert_eq!(book.open(OTHER, "other", 60), Opened::Card);
    assert_eq!(
        book.open("kagiroi.panel.third", "third", 60),
        Opened::Refused
    );
    assert_eq!(docked(&book), [("live-swap", false), ("other", false)]);
    assert_eq!((book.index(ID), book.index(OTHER)), (Some(0), Some(1)));
    // A live panel opening again keeps its place and takes the new title.
    assert_eq!(book.open(ID, "renamed", 90), Opened::Card);
    assert_eq!(book.index(ID), Some(0));
    assert_eq!(
        book.docked().next().map(|d| (d.title, d.body_h)),
        Some(("renamed", 90))
    );
}

#[test]
fn a_gone_client_s_window_holds_the_panel_until_a_successor_shows() {
    let mut book = Book::new();
    book.open(ID, "live-swap", 120);
    book.open(OTHER, "other", 60);
    assert_eq!(book.hold(ID, 7, 1_000), Ok(()));
    assert_eq!(book.hold(ID, 8, 1_001), Err(8), "held once");
    assert_eq!(docked(&book), [("live-swap", true), ("other", false)]);
    assert_eq!(
        book.held(ID).map(|h| (h.what, h.since_ms)),
        Some((7, 1_000))
    );
    // The successor opens where the held window stands, not in a new card.
    assert_eq!(book.open(ID, "live-swap 2", 120), Opened::Held);
    assert_eq!(book.index(ID), Some(0), "the panel does not move");
    // Its first frame is shown: the held window is handed back to close.
    let held = book.adopt(ID).expect("held window handed back");
    assert_eq!((held.what, held.since_ms), (7, 1_000));
    assert!(book.adopt(ID).is_none());
    assert_eq!(book.index(ID), Some(0));
    assert_eq!(docked(&book), [("live-swap", false), ("other", false)]);
    // Nothing expires once adopted.
    assert_eq!(book.expire(1_000 + HOLD_LIMIT_MS * 2, |_, _| panic!()), 0);
}

#[test]
fn a_held_panel_closes_when_no_successor_comes_in_time() {
    let mut book = Book::new();
    book.open(ID, "live-swap", 120);
    book.open(OTHER, "other", 60);
    book.hold(ID, 7, 1_000).unwrap();
    assert_eq!(book.expire(1_000 + HOLD_LIMIT_MS - 1, |_, _| panic!()), 0);
    assert_eq!(book.expiring(1_000 + HOLD_LIMIT_MS - 1).count(), 0);
    assert_eq!(
        book.expiring(1_000 + HOLD_LIMIT_MS).collect::<Vec<_>>(),
        ["live-swap"],
        "the title of the panel that closes"
    );
    let mut gone = Vec::new();
    let count = book.expire(1_000 + HOLD_LIMIT_MS, |app_id, held| {
        gone.push((app_id.to_owned(), held.what));
    });
    assert_eq!((count, gone), (1, vec![(ID.to_owned(), 7)]));
    assert_eq!(book.index(ID), None);
    assert_eq!(book.index(OTHER), Some(0), "the card below moves up");
    // A client coming after that opens a new card at the end.
    assert_eq!(book.open(ID, "live-swap", 120), Opened::Card);
    assert_eq!(book.index(ID), Some(1));
}

#[test]
fn each_card_knows_the_window_that_shows_in_it() {
    let mut book = Book::new();
    book.open(ID, "live-swap", 120);
    book.open(OTHER, "other", 60);
    book.set_window(ID, 360);
    book.set_window("kagiroi.panel.unknown", 9);
    let at = |book: &Book| -> Vec<(usize, Option<u16>, Option<u32>)> {
        book.placements()
            .map(|(i, w, h)| (i, w, h.map(|h| h.what)))
            .collect()
    };
    assert_eq!(at(&book), [(0, Some(360), None), (1, None, None)]);
    // Held: the window the gone client left shows, not a live one.
    book.hold(ID, 7, 0).unwrap();
    assert_eq!(at(&book), [(0, None, Some(7)), (1, None, None)]);
    // The successor's window takes the card back.
    book.adopt(ID).unwrap();
    book.set_window(ID, 362);
    assert_eq!(at(&book), [(0, Some(362), None), (1, None, None)]);
}

#[test]
fn forgetting_drops_a_live_panel_but_never_a_held_one() {
    let mut book = Book::new();
    assert_eq!(book.hold(ID, 1, 0), Err(1), "not docked, nothing to hold");
    book.open(ID, "live-swap", 120);
    book.open(OTHER, "other", 60);
    assert_eq!(book.forget(OTHER), Some("other"));
    assert_eq!(book.forget(OTHER), None);
    book.hold(ID, 7, 0).unwrap();
    assert_eq!(
        book.forget(ID),
        None,
        "a held panel waits for its successor"
    );
    assert_eq!(docked(&book), [("live-swap", true)]);
}

// ---- where the runtime applies the rules (source contracts) ------------------

const CORE_RS: &str = include_str!("../../src/runtime/tasks/wayland_runtime/core.rs");
const FOCUS_OPS_RS: &str = include_str!("../../src/ui/compositor/render_parts/window_focus_ops.rs");

fn body_of<'a>(source: &'a str, head: &str) -> &'a str {
    let rest = source.split_once(head).expect(head).1;
    // Up to the next item at the same indentation as the head.
    let indent = head.len() - head.trim_start().len();
    let close = format!("\n{}}}\n", " ".repeat(indent));
    rest.split_once(&close).expect("item end").0
}

#[test]
fn a_gone_panel_client_s_picture_is_copied_before_its_pools_are_unmapped() {
    let cleanup = body_of(
        CORE_RS,
        "    fn cleanup_client(&mut self, mut client: WaylandClient) {",
    );
    let hold = cleanup
        .find("panel_dock::hold(")
        .expect("cleanup holds panels");
    let unmap = cleanup
        .find("unix_socket::unmap_received")
        .expect("cleanup unmaps pools");
    assert!(
        hold < unmap,
        "the picture is copied while the pool is mapped"
    );
    // A held window is not retired by the cleanup; others still are.
    assert!(cleanup.contains("continue;"));
    assert!(cleanup.contains("retire_toplevel_window(client.tag, object_id, toplevel.window)"));
    // The copy is DisplayOS's own memory: the window stops pointing into
    // the client's pool and drops its pending commit.
    let freeze = body_of(FOCUS_OPS_RS, "pub(crate) fn freeze_wayland_window(");
    assert!(freeze.contains("w.ext = Some("));
    assert!(freeze.contains("pixels: frame.as_ptr()"));
    assert!(freeze.contains("w.wayland_commit = None"));
}
