#[test]
fn routing_a_key_never_holds_the_queue_across_focus_or_render_calls() {
    let runtime = include_str!("../src/ui/runtime.rs");
    let record = braced_function_body(runtime, "pub fn record_input(");
    let pop = braced_function_body(runtime, "pub fn pop_input_key(");
    let compact: String = record.split_whitespace().collect();
    assert!(compact.contains("&&QUEUES.lock().input.switch_pending();"));
    assert!(
        record.find("Captured::record(ev, pending)").unwrap()
            < record.find("QUEUES.lock().input.push(captured)").unwrap()
    );
    assert!(
        pop.find("let captured = QUEUES.lock().input.pop()?;")
            .unwrap()
            < pop.find("match captured.deliver()").unwrap()
    );
}

#[test]
fn the_terminal_selection_is_read_before_drawing_never_while_a_draw_holds_it() {
    // A spin lock does not let its holder take it again. A statement that
    // held the selection's lock while calling the drawing, which reads the
    // selection, stopped the shell loop on the device: the guest no longer
    // took input.
    let source = include_str!("../src/ui/terminal/selection.rs");
    for line in source.lines() {
        if line.contains("repaint_between(") || line.contains("visit_marked(") {
            assert!(
                !line.contains(".lock()"),
                "drawing is called with a lock taken in the same statement: {line}"
            );
        }
    }
}

extern crate alloc;

#[path = "../src/runtime/files_core.rs"]
#[allow(dead_code)]
mod files_core;
#[path = "support/files_tests.rs"]
mod files_tests;
#[path = "../src/runtime/tasks/http_answer.rs"]
mod http_answer;
#[path = "../src/runtime/launch_report_core.rs"]
#[allow(dead_code)]
mod launch_report_core;
#[path = "support/launch_run_tests.rs"]
mod launch_run_tests;
#[path = "../src/runtime/panel_ask_core.rs"]
#[allow(dead_code)]
mod panel_ask_core;
#[path = "../src/runtime/picture_core.rs"]
mod picture_core;
#[path = "support/picture_tests.rs"]
mod picture_tests;
#[path = "../src/shell/program_list.rs"]
#[allow(dead_code)]
mod program_list;
#[path = "../src/host/pty.rs"]
mod pty;
#[path = "../src/runtime/run_job_core.rs"]
#[allow(dead_code)]
mod run_job_core;
#[path = "../src/shell/withheld_line.rs"]
#[allow(dead_code)]
mod withheld_line;

#[allow(dead_code)]
#[path = "../src/ui/cursor_art.rs"]
mod cursor_art;
#[path = "support/cursor_art_tests.rs"]
mod cursor_art_tests;

#[path = "../src/ui/pointer/clicks.rs"]
mod clicks;
#[path = "../src/ui/client_seat/keys.rs"]
#[allow(dead_code)]
mod client_seat_keys;
#[path = "../src/ui/client_seat/pointer.rs"]
#[allow(dead_code)]
mod client_seat_pointer;
#[path = "support/client_seat_tests.rs"]
mod client_seat_tests;
#[path = "../src/ui/client_seat/text_input.rs"]
#[allow(dead_code)]
mod client_seat_text_input;
#[path = "../src/ui/pointer/gesture.rs"]
mod gesture;
#[path = "support/pointer_click_tests.rs"]
mod pointer_click_tests;
#[path = "support/pointer_gesture_tests.rs"]
mod pointer_gesture_tests;

// The watched lock reports on the serial line; here, on stdout.
macro_rules! serial_println {
    ($($arg:tt)*) => {
        std::println!($($arg)*)
    };
}
pub(crate) use serial_println;
#[path = "support/lock_watch_tests.rs"]
mod lock_watch_tests;
#[path = "../src/util/sync.rs"]
#[allow(dead_code)]
mod sync;

// Production code below names its own modules; here they are the test's.
pub(crate) mod util {
    pub(crate) use crate::sync;
}
pub mod drivers {
    #[allow(dead_code)]
    pub mod keyboard {
        use core::sync::atomic::AtomicUsize;
        use pc_keyboard::{
            DecodedKey, EventDecoder, HandleControl, KeyCode, KeyState, ScancodeSet, ScancodeSet1,
            layouts,
        };

        include!("../src/drivers/input/keyboard_parts/key_event_types.rs");
        include!("../src/drivers/input/keyboard_parts/key_decode.rs");
    }
}
pub mod ui {
    pub use crate::{ime, text_target};
    pub mod shell {
        pub use crate::pixels::{Image, Place, mix, reduced};
        pub(crate) use crate::pixels::{Round, between, dimmed, laid, over, spread};
        pub use crate::sign::Sign;
    }
    pub mod text {
        pub(crate) use crate::vector;
    }
}
pub mod runtime {
    pub(crate) use crate::files_core;
}
#[path = "../src/shell/alias_cmd.rs"]
#[allow(dead_code)]
mod alias_cmd;
#[path = "../src/shell/assist.rs"]
#[allow(dead_code)]
mod assist;
#[path = "../src/browser_words.rs"]
mod browser_words;
#[path = "../src/shell/cat_lines.rs"]
mod cat_lines;
#[path = "../src/shell/chain.rs"]
mod chain;
#[allow(dead_code)]
#[path = "../src/shell/completion.rs"]
mod completion;
#[path = "support/files_window_tests.rs"]
#[allow(dead_code)]
mod files_window_tests;
#[path = "../src/shell/history_file.rs"]
mod history_file;
#[allow(dead_code)]
#[path = "../src/ui/ime/mod.rs"]
pub mod ime;
#[path = "../src/shell/line_edit.rs"]
#[allow(dead_code)]
mod line_edit;
#[path = "../src/shell/outcome.rs"]
#[allow(dead_code)]
mod outcome;
#[path = "../src/shell/pager.rs"]
mod pager;
#[path = "../src/shell/paste.rs"]
mod paste;
#[path = "../src/shell/pipe.rs"]
mod pipe;
#[path = "../src/ui/shell/pixels.rs"]
#[allow(dead_code)]
mod pixels;
#[path = "support/shell_assist_tests.rs"]
mod shell_assist_tests;
#[path = "support/shell_chain_tests.rs"]
mod shell_chain_tests;
#[path = "support/shell_history_tests.rs"]
mod shell_history_tests;
#[path = "support/shell_keys_tests.rs"]
mod shell_keys_tests;
#[path = "../src/shell/shell_line.rs"]
#[allow(dead_code)]
mod shell_line;
#[path = "support/shell_line_tests.rs"]
mod shell_line_tests;
#[path = "support/shell_paste_tests.rs"]
mod shell_paste_tests;
#[path = "support/shell_status_tests.rs"]
mod shell_status_tests;
#[path = "support/shell_words_tests.rs"]
mod shell_words_tests;
#[path = "../src/ui/shell/sign.rs"]
#[allow(dead_code)]
mod sign;
#[path = "../src/ui/text_target.rs"]
pub mod text_target;
#[path = "../src/ui/text/vector.rs"]
#[allow(dead_code)]
mod vector;

fn braced_function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source.find(signature).expect("function signature");
    let rest = &source[start..];
    let open = rest.find('{').expect("function open brace");
    let mut depth = 0usize;
    for (offset, byte) in rest[open..].bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..open + offset + 1];
                }
            }
            _ => {}
        }
    }
    panic!("function close brace");
}

fn collect_rust_sources(path: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(path).expect("read DisplayOS source directory") {
        let path = entry.expect("read DisplayOS source entry").path();
        if path.is_dir() {
            collect_rust_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn displayos_has_no_local_process_creation_or_launch_fallback() {
    let source_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    collect_rust_sources(&source_root, &mut sources);
    sources.sort();

    let forbidden = [
        "uproc::create(",
        "uproc::create_with_namespace(",
        "uproc::create_with_plan(",
        "ioos::proc::create(",
        "ioos::proc::create_with_namespace(",
        "ioos::proc::create_with_plan(",
        "SYSCALL_PROC_CREATE",
        "spawn_libos_demo",
        "launch_prepared_process",
        "dev_allow_v0_spawn",
    ];
    for path in sources {
        let source = std::fs::read_to_string(&path).expect("read DisplayOS Rust source");
        for needle in forbidden {
            assert!(
                !source.contains(needle),
                "DisplayOS process creation must use the OrchestratorOS transaction: {} contains {needle}",
                path.display()
            );
        }
    }
}

// Host checks of the pure shell line-editor projection that DisplayOS emits
// as `ShellLineEditorObserved`; guest emission itself needs a real guest.
#[path = "../src/shell/line_editor_projection.rs"]
mod projection;

use abi::klog2::{
    KlogShellLineEditorV1, SHELL_LINE_EDITOR_FLAG_LINE_REDACTED, SHELL_LINE_EDITOR_FLAG_MATCH,
    SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD, SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH,
    SHELL_LINE_EDITOR_REDACTED_HASH, SHELL_LINE_EDITOR_TRANSITION_CANCELLED,
    SHELL_LINE_EDITOR_VERSION_V1,
};
use libos_common::trace::klog2::KlogPod;

/// Independent FNV-1a reference over each scalar's u32 LE bytes, the
/// `ShellCommandParsed` command hash.
fn reference(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for ch in text.chars() {
        for byte in (ch as u32).to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

#[test]
fn hash_is_the_shell_command_fnv_over_scalars_not_bytes() {
    for text in ["", "echo hsa1", "echo hd9", "日本😀"] {
        assert_eq!(projection::hash_chars(&chars(text)), reference(text));
    }
    assert_eq!(projection::hash_chars(&[]), 0xcbf2_9ce4_8422_2325);
}

#[test]
fn view_uses_scalar_lengths_clamps_cursor_and_sets_flags() {
    let view = projection::project_view(&chars("a1"), &chars("echo hsa1"), 99, true, false, false);
    assert_eq!(view.line_hash, reference("echo hsa1"));
    assert_eq!((view.line_len, view.cursor), (9, 9));
    assert_eq!((view.query_hash, view.query_len), (reference("a1"), 2));
    assert_eq!(view.flags, SHELL_LINE_EDITOR_FLAG_MATCH);
    let synthetic = projection::project_view(&[], &chars("x"), 0, false, false, true);
    assert_eq!(synthetic.flags, SHELL_LINE_EDITOR_FLAG_SYNTHETIC_BUILD);
}

#[test]
fn redacted_line_never_exposes_its_hash_length_or_cursor() {
    let view = projection::project_view(&chars("q"), &chars("secret line"), 3, true, true, false);
    assert_eq!(view.line_hash, SHELL_LINE_EDITOR_REDACTED_HASH);
    assert_eq!((view.line_len, view.cursor), (0, 0));
    assert_eq!(
        view.flags,
        SHELL_LINE_EDITOR_FLAG_MATCH | SHELL_LINE_EDITOR_FLAG_LINE_REDACTED
    );
}

#[test]
fn payload_is_versioned_and_encodes_to_the_fixed_64_byte_layout() {
    let view = projection::project_view(&chars("b2"), &chars("echo hd9"), 7, true, false, false);
    let payload = projection::payload(5, 3, 9, 4, SHELL_LINE_EDITOR_TRANSITION_CANCELLED, view);
    assert_eq!(payload.mode, SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH);
    assert_eq!(payload.version, SHELL_LINE_EDITOR_VERSION_V1);
    assert_eq!(payload.reserved, 0);
    let mut bytes = [0xffu8; 64];
    assert_eq!(KlogShellLineEditorV1::BYTE_LEN, 64);
    payload.encode_le(&mut bytes);
    let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    assert_eq!((u64_at(0), u64_at(8), u64_at(16)), (5, 3, 9));
    assert_eq!(
        (u64_at(24), u64_at(32)),
        (reference("echo hd9"), reference("b2"))
    );
    assert_eq!(
        (u32_at(40), u32_at(44), u32_at(48), u32_at(52)),
        (8, 7, 2, 4)
    );
    assert_eq!(
        &bytes[56..60],
        &[
            SHELL_LINE_EDITOR_TRANSITION_CANCELLED,
            SHELL_LINE_EDITOR_MODE_REVERSE_SEARCH,
            SHELL_LINE_EDITOR_FLAG_MATCH,
            SHELL_LINE_EDITOR_VERSION_V1
        ]
    );
    assert_eq!(u32_at(60), 0);
}

/// What follows `note` and `memo` is a person's own text: it is kept out of
/// the history and the serial log like the named files' commands.
#[test]
fn note_lines_are_redacted_and_never_queued_as_text() {
    let builtins = include_str!("../src/shell/commands/builtins_autoscript.rs");
    let redaction = &builtins[builtins.find("fn plain_redaction_text").expect("redaction")..];
    assert!(redaction[..700].contains("note_line(raw).is_some()"));
    // Every command of a line, and what an alias stands for, is read.
    let whole = &builtins[builtins
        .find("fn shell_command_redaction_text")
        .expect("redaction")..];
    assert!(whole[..700].contains("one_command_redaction_text(&raw[range])"));
    assert!(builtins.contains("alias_expanded(raw).and_then(|line| plain_redaction_text(&line))"));
    let step = include_str!("../src/runtime/loop/shell_task_impl/step_input.rs");
    assert!(step.contains("crate::shell::commands::has_own_admission(line_slice)"));
    let admission = &builtins[builtins
        .find("fn has_own_admission")
        .expect("early dispatch")..];
    assert!(admission[..500].contains("persistence_command(line).is_some()"));
    assert!(admission[..500].contains("note_line(line).is_some()"));
}

#[cfg(test)]
use ime as ime_engine;
// Parts of it once more, where the tests can see inside.
#[path = "support/ime_dictionary_tests.rs"]
#[allow(dead_code)]
mod dict;
#[path = "support/ime_tests.rs"]
mod ime_tests;
#[path = "../src/ui/ime/kana.rs"]
#[allow(dead_code)]
mod kana;
#[path = "../src/ui/ime/number.rs"]
#[allow(dead_code)]
mod number;
#[path = "../src/ui/ime/romaji.rs"]
#[allow(dead_code)]
mod romaji;
