extern crate alloc;
#[allow(
    dead_code,
    reason = "the grid uses the pen and parser; palette rendering runs in Dawn"
)]
#[path = "../src/ui/terminal/ansi.rs"]
mod ansi;
#[path = "../src/ui/terminal/application.rs"]
mod application;
#[allow(
    dead_code,
    reason = "the grid hands lines to the renderer; this test checks their contents"
)]
#[path = "../src/ui/terminal/lines.rs"]
mod lines;
fn nerd_font_mode() -> bool {
    true
}
fn char_display_width(ch: char, _: bool) -> usize {
    if !ch.is_ascii() { 2 } else { 1 }
}
mod session {
    use super::lines::Lines;
    thread_local! {pub static SCREEN: std::cell::RefCell<Lines> = const {std::cell::RefCell::new(Lines::new())};}
    pub fn replace_lines(_: usize, lines: Lines) -> Option<Lines> {
        Some(SCREEN.with(|value| value.replace(lines)))
    }
}
#[test]
fn cursor_queries_and_partial_paints_follow_the_visible_grid() {
    let mut app = application::Application::new(12, 4);
    let mut reply = Vec::new();
    app.feed(b"one\r\ntwo\x1b[2;1H>", &mut reply);
    app.feed(b"\x1b[", &mut reply);
    app.feed(b"6n", &mut reply);
    assert_eq!(reply, b"\x1b[2;2R");
    app.present(0, 0);
    assert_eq!(session::SCREEN.with(|s| s.borrow().cells()), 6);
    app.feed(b"\x1b[2J", &mut reply);
    assert!(app.resize(8, 3));
    app.present(0, 0);
    assert_eq!(session::SCREEN.with(|s| s.borrow().cells()), 0);
    app.restore(0);
}

#[test]
fn synchronized_erase_is_hidden_until_redraw_or_deadline() {
    let mut app = application::Application::new(32, 4);
    let mut reply = Vec::new();
    let visible = || session::SCREEN.with(|s| s.borrow().cells());
    app.feed(b"prompt", &mut reply);
    app.present(0, 0);
    assert_eq!(visible(), 6);
    app.feed(b"\x1b[?2026$p\x1b[?20", &mut reply);
    app.feed(b"26h\x1b[?2026$p\r\x1b[2K", &mut reply);
    assert_eq!(reply, b"\x1b[?2026;2$y\x1b[?2026;1$y");
    app.present(0, 10);
    assert_eq!(visible(), 6);
    app.feed(b"next\x1b[?2026", &mut reply);
    app.present(0, 32);
    assert_eq!(visible(), 6);
    app.feed(b"l", &mut reply);
    app.present(0, 33);
    assert_eq!(visible(), 4);
    app.feed(b"\x1b[?2026h\r\x1b[2K", &mut reply);
    app.present(0, 45);
    app.feed(b"\x1b[?2026h", &mut reply);
    app.present(0, 194);
    assert_eq!(visible(), 4);
    app.present(0, 195);
    assert_eq!(visible(), 0);
    app.restore(0);
}

#[test]
fn startup_queries_are_distinct_and_keyboard_modes_do_not_move_the_cursor() {
    let mut app = application::Application::new(12, 4);
    let mut reply = Vec::new();
    for byte in b"\x1b[3;5H\x1b[?u\x1b[>1u\x1b[<u\x1b[6n\x1b[?6n\x1b[5n\x1b[c\x1b[>0c" {
        app.feed(&[*byte], &mut reply);
    }
    assert_eq!(reply, b"\x1b[3;5R\x1b[?3;5R\x1b[0n\x1b[?1;2c\x1b[>1;10;0c");
    reply.clear();
    app.feed(b"\x1b[=c\x1b[9c\x1b[6;1n\x1b[?1u\x1b[>6n", &mut reply);
    assert!(reply.is_empty());
}

#[test]
fn only_a_nonempty_presentation_counts_as_the_first_screen() {
    let mut app = application::Application::new(32, 4);
    let mut reply = Vec::new();
    app.feed(b"\x1b[2J\x1b[6n", &mut reply);
    app.present(0, 0);
    assert!(!app.presented_text());
    app.feed(b"\x1b[?2026hstart", &mut reply);
    app.present(0, 10);
    assert!(!app.presented_text());
    app.feed(b"\x1b[?2026l", &mut reply);
    app.present(0, 20);
    assert!(app.presented_text());
    app.feed(b"\x1b[2J", &mut reply);
    app.present(0, 30);
    assert!(app.presented_text());
    app.restore(0);
}
