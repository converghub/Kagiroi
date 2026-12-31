//! The check program the guest runs (`term_vt_check.py`, `run --tty`), run
//! here against the screen as the terminal runs it: its output read into a
//! screen of a fixed size, the terminal's answers sent back as typed, a key
//! when it waits for one. Skipped where the host has no python3.

use crate::screen::Screen;
use crate::vt::Parser;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PROGRAM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/shell/term_vt_check.py");

fn width(ch: char) -> usize {
    crate::unicode::char_display_width(ch, false)
}

/// Tests that start programs of this Mac and talk to them. A check that runs
/// without the rest of the machine (the isolated one of a proposed change)
/// cannot run them, and leaves this module, by its name, for the owner's.
mod outside_isolation {
    use super::*;

    #[test]
    fn the_check_program_draws_what_it_expects_and_gets_its_answers() {
        let Ok(mut child) = Command::new("python3")
            .arg("-I")
            .arg("-S")
            .arg(PROGRAM)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
        else {
            eprintln!("no python3 on this host: the check program is not run");
            return;
        };
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match output.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let (cols, rows) = (100, 30);
        let mut screen = Screen::new(cols, rows, 2, width).unwrap();
        let mut parser = Parser::new();
        let mut alt_text = None;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(Instant::now() < deadline, "the check program did not end");
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(bytes) => parser.advance(&mut screen, &bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            let replies = screen.take_replies();
            if !replies.is_empty() {
                let _ = input.write_all(&replies);
                let _ = input.flush();
            }
            if alt_text.is_none()
                && screen.alt_active()
                && screen.text().iter().any(|row| row.contains("Press a key"))
            {
                alt_text = Some(screen.text());
                let _ = input.write_all(b" ");
                let _ = input.flush();
            }
        }
        let status = child.wait().unwrap();
        reader.join().unwrap();
        let alt = alt_text.expect("the program waited for a key on its screen");
        let row = |n: usize| alt[n - 1].clone();
        // Every answer came back as expected.
        assert!(row(21).contains("answers: 9/9 as expected"), "{alt:#?}");
        // What it drew stands where it drew it.
        assert!(row(2).contains("Kagiroi term-vt check"));
        assert!(
            row(8).starts_with("│ 全角: 日本語テキスト|"),
            "{:?}",
            row(8)
        );
        assert_eq!(
            (row(11), row(12), row(13), row(14), row(15)),
            (
                format!("│ region line 3{}│", " ".repeat(cols - 16)),
                format!("│ region line 4{}│", " ".repeat(cols - 16)),
                format!("│ region line 5{}│", " ".repeat(cols - 16)),
                format!("│ region line 6{}│", " ".repeat(cols - 16)),
                format!("│ below the region{}│", " ".repeat(cols - 19)),
            )
        );
        assert!(row(16).starts_with("│ ab  cdef  |"), "{:?}", row(16));
        assert!(row(17).starts_with("│ abdef "), "{:?}", row(17));
        assert!(row(18).ends_with("WRA"), "{:?}", row(18));
        assert!(row(19).starts_with("P!"), "{:?}", row(19));
        assert!(row(20).starts_with("│ split✓"), "{:?}", row(20));
        assert_eq!(row(1), format!("┌{}┐", "─".repeat(cols - 2)));
        assert_eq!(row(rows), format!("└{}┘", "─".repeat(cols - 2)));
        // Back on the main screen: what it rewrote in place shows once, as it
        // was last written. The two rows above the program scrolled away when
        // it took the alternate screen, and its cursor with them: it writes
        // from the top.
        assert!(!screen.alt_active());
        let main = screen.text();
        let start = 0;
        assert_eq!(main[start], "inline redraw (sample data)");
        assert_eq!(main[start + 1], "progress 100% [##########]");
        assert_eq!(
            main[start + 2..start + 6],
            [
                "task 1: done",
                "task 2: done",
                "task 3: done",
                "term-vt check: 9/9 answers as expected",
            ]
        );
        assert!(status.success());
        // Nothing it wrote was left unread.
        assert_eq!(screen.stats().total(), 0, "{:?}", screen.stats());
    }
}
