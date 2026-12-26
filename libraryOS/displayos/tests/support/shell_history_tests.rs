//! Host tests of the history of typed lines: which line goes in, the order
//! a line typed again takes, and the file that keeps them across boots.
//! Included by `shell_input_batch_contract_tests`. The file's way to and
//! from StorageOS runs only in the guest; what is checked of it here is
//! its source.

use crate::history_file::{
    self, Entry, HISTORY_FILE, HISTORY_FILE_BYTES, HISTORY_HEADER, HISTORY_LINE_CHARS,
};

type History = heapless::Vec<Entry, 4>;

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn lines(history: &History) -> Vec<String> {
    history.iter().map(|entry| entry.iter().collect()).collect()
}

#[test]
fn a_line_typed_again_moves_to_the_end_and_the_newest_twice_is_kept_once() {
    let mut history = History::new();
    assert!(history_file::add(&mut history, &chars("ls")));
    assert!(history_file::add(&mut history, &chars("fs cat a")));
    // The same as the newest: nothing changes.
    assert!(!history_file::add(&mut history, &chars("fs cat a")));
    assert_eq!(lines(&history), ["ls", "fs cat a"]);
    // An older one typed again goes to the end, once.
    assert!(history_file::add(&mut history, &chars("ls")));
    assert_eq!(lines(&history), ["fs cat a", "ls"]);
    // Full: the oldest goes.
    for line in ["a", "b", "c"] {
        history_file::add(&mut history, &chars(line));
    }
    assert_eq!(lines(&history), ["ls", "a", "b", "c"]);
}

#[test]
fn blank_long_and_control_lines_are_not_kept() {
    let mut history = History::new();
    assert!(!history_file::add(&mut history, &chars("   ")));
    assert!(!history_file::add(&mut history, &chars("")));
    assert!(!history_file::add(&mut history, &chars("echo a\tb")));
    // Longer than an entry: left out, not cut.
    let long: Vec<char> = core::iter::repeat_n('x', HISTORY_LINE_CHARS + 1).collect();
    assert!(!history_file::add(&mut history, &long));
    let fits: Vec<char> = core::iter::repeat_n('x', HISTORY_LINE_CHARS).collect();
    assert!(history_file::add(&mut history, &fits));
    assert_eq!(history[0].len(), HISTORY_LINE_CHARS);
    assert!(history_file::add(&mut history, &chars("note 日本語")));
}

#[test]
fn the_file_is_read_back_the_same_and_keeps_the_newest_that_fit() {
    let typed = [chars("ls"), chars("note 日本語の名前"), chars("fs cat a b")];
    let text = history_file::encode(typed.iter().map(Vec::as_slice), &[]);
    assert!(text.starts_with(&format!("{HISTORY_HEADER}\n")));
    assert_eq!(history_file::decode(text.as_bytes()).unwrap(), typed);
    // Empty: the header alone.
    let empty = history_file::encode(core::iter::empty(), &[]);
    assert_eq!(empty, format!("{HISTORY_HEADER}\n"));
    assert_eq!(
        history_file::decode(empty.as_bytes()).unwrap(),
        Vec::<Vec<char>>::new()
    );
    // More than one page: the newest that fit, still oldest first.
    let many: Vec<Vec<char>> = (0..400)
        .map(|n| chars(&format!("echo line {n:04}")))
        .collect();
    let text = history_file::encode(many.iter().map(Vec::as_slice), &[]);
    assert!(text.len() <= HISTORY_FILE_BYTES);
    let read = history_file::decode(text.as_bytes()).unwrap();
    assert!(read.len() > 100 && read.len() < 400);
    assert_eq!(read.last(), many.last());
    assert_eq!(read[..], many[many.len() - read.len()..]);
    // The name and the file fit one request of the storage channel.
    assert!(2 + HISTORY_FILE.len() + HISTORY_FILE_BYTES <= 4096);
}

#[test]
fn what_is_open_goes_with_the_history_and_never_into_it() {
    let open: Vec<String> = (0..9).map(|n| format!("pkg run app{n}")).collect();
    let typed = [chars("ls"), chars("#open pkg run mine"), chars("# note")];
    let text = history_file::encode(typed.iter().map(Vec::as_slice), &open);
    assert_eq!(history_file::opened(text.as_bytes()), open[..6]);
    let mut history = History::new();
    assert!(!history_file::apply_disk_read(
        &mut history,
        text.as_bytes(),
        true
    ));
    assert_eq!(lines(&history), ["ls", "# note"]);
    // A full history gives way to it.
    let many: Vec<Vec<char>> = (0..400).map(|n| chars(&format!("echo {n:04}"))).collect();
    let text = history_file::encode(many.iter().map(Vec::as_slice), &open);
    assert!(text.len() <= HISTORY_FILE_BYTES && text.ends_with("echo 0399\n"));
    assert_eq!(history_file::opened(text.as_bytes()).len(), 6);
    assert!(history_file::opened(b"something else\n#open x\n").is_empty());
}

#[test]
fn a_broken_file_is_given_up_whole() {
    let good = format!("{HISTORY_HEADER}\nls\n");
    assert!(history_file::decode(good.as_bytes()).is_some());
    for broken in [
        b"something else\nls\n".to_vec(),
        format!("{HISTORY_HEADER}\nls").into_bytes(),
        format!("{HISTORY_HEADER}\nls\n\n").into_bytes(),
        format!("{HISTORY_HEADER}\nls\n").into_bytes()[..HISTORY_HEADER.len()].to_vec(),
        [HISTORY_HEADER.as_bytes(), b"\n\xff\xfe\n"].concat(),
        format!("{HISTORY_HEADER}\n{}\n", "x".repeat(HISTORY_LINE_CHARS + 1)).into_bytes(),
        vec![b'a'; HISTORY_FILE_BYTES + 1],
    ] {
        assert_eq!(history_file::decode(&broken), None, "{broken:?}");
    }
}

#[test]
fn lines_typed_before_the_file_came_follow_what_it_kept() {
    let mut typed = History::new();
    history_file::add(&mut typed, &chars("b"));
    history_file::add(&mut typed, &chars("c"));
    let read = [chars("a"), chars("b"), chars("d"), chars("e")];
    history_file::merge_read(&mut typed, &read);
    assert_eq!(lines(&typed), ["d", "e", "b", "c"]);
}

/// The shell's history as DisplayOS holds it (`host::display_state`).
const HIST_MAX: usize = 512;

#[test]
fn a_full_file_read_into_a_full_history_fits_a_small_stack() {
    // Made on this thread's stack (2 MiB), held on the heap like the
    // static it stands for; only the merge runs on the small one.
    let mut history = Box::new(heapless::Vec::<Entry, HIST_MAX>::new());
    let merged = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            for i in 0..HIST_MAX {
                history_file::add(&mut history, &chars(&format!("typed {i}")));
            }
            let read: Vec<Vec<char>> = (0..HIST_MAX).map(|i| chars(&format!("read {i}"))).collect();
            history_file::merge_read(&mut history, &read);
            (
                history.len(),
                history.last().map(|e| e.iter().collect::<String>()),
            )
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(merged, (HIST_MAX, Some(format!("typed {}", HIST_MAX - 1))));
}

#[test]
fn the_shell_keeps_lines_through_the_file_and_never_a_withheld_one() {
    let builtins = include_str!("../../src/shell/commands/builtins_autoscript.rs");
    let submit = builtins
        .split_once("pub(crate) fn submit_shell_command_line(")
        .unwrap()
        .1;
    // Only a line the shell may keep, and only through the one rule.
    assert!(submit.contains(
        "let history_allowed = !kept.is_empty() && shell_command_history_allowed(kept);"
    ));
    assert!(submit.contains("if history_allowed && !cleared {"));
    assert!(submit.contains("crate::shell::history_file::add(&mut state.history, &entered)"));
    assert!(submit.contains("crate::shell::history_store::changed();"));
    assert!(!submit.contains("state.history.push("));
    // Written after lines were added, from the shell's step; the
    // composition goes first; StorageOS's answer comes back to the store.
    let store = include_str!("../../src/shell/history_store.rs");
    assert!(store.contains("if crate::ui::shell_store::save_waits() {"));
    assert!(store.contains("persistence::submit_history(HISTORY_FILE, content.as_deref())"));
    assert!(store.contains("store.discard_read = true;"));
    assert!(store.contains("!store.discard_read && crate::ui::shell::shell_history_enabled()"));
    let render = include_str!("../../src/runtime/loop/shell_task_impl/step_render.rs");
    assert!(render.contains("crate::shell::history_store::step();"));
    let persistence = include_str!("../../src/storage/persistence.rs");
    assert!(persistence.contains("crate::shell::history_store::completed(completion);"));
}

#[test]
fn a_late_read_after_clear_preserves_only_new_input_and_requests_one_erase() {
    let mut history = History::new();
    history_file::add(&mut history, &chars("new command"));
    let old = format!("{}\nforgotten\n", history_file::HISTORY_HEADER);
    assert!(history_file::apply_disk_read(
        &mut history,
        old.as_bytes(),
        false
    ));
    assert_eq!(lines(&history), ["new command"]);
    let empty = format!("{}\n", history_file::HISTORY_HEADER);
    assert!(!history_file::apply_disk_read(
        &mut history,
        empty.as_bytes(),
        false
    ));
    assert_eq!(lines(&history), ["new command"]);
}
