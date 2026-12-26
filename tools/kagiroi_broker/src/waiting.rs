//! What a person reads on stderr while a run waits for another one: for whom,
//! and for how long at most. stdout, the records and the exit codes do not
//! change.

use crate::hostproc;
use crate::scheduler::Active;
use serde_json::Value;
use std::io::Write as _;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// A shorter wait stays silent.
const FIRST: Duration = Duration::from_secs(2);
const AGAIN: Duration = Duration::from_secs(300);
const COMMAND_SHOWN: usize = 160;

/// Repeats the notice until it is dropped. The thread is joined there, so none
/// is left when the run starts its child.
pub(crate) struct Waiting {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Waiting {
    /// `deadline_ms` is on the clock of `hostproc::monotonic_ms`.
    pub(crate) fn start(what: String, deadline_ms: u64) -> Self {
        let (stop, stopped) = mpsc::channel();
        let notices = move || {
            let mut pause = FIRST;
            while stopped.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
                let left = deadline_ms.saturating_sub(hostproc::monotonic_ms());
                // A closed stderr must not stop the run.
                let _ = std::io::stderr().write_all(notice(&what, left).as_bytes());
                pause = AGAIN;
            }
        };
        Self {
            stop: Some(stop),
            thread: std::thread::Builder::new().spawn(notices).ok(),
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn notice(what: &str, left_ms: u64) -> String {
    let seconds = left_ms.div_ceil(1000);
    let left = match seconds {
        0..=90 => format!("{seconds} seconds"),
        _ => format!("{} minutes", seconds.div_ceil(60)),
    };
    format!("kagiroi-broker: waiting for {what}; it gives up after {left}\n")
}

/// The command that a live owner runs. What a terminal could act on is shown
/// as `?`.
fn command(record: &Value) -> String {
    let words: Vec<&str> = record["result_seed"]["command"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut text: String = words
        .join(" ")
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if let Some((end, _)) = text.char_indices().nth(COMMAND_SHOWN) {
        text.truncate(end);
        text.push_str("...");
    }
    text
}

/// The owner in the way of a request with another command or other sources.
pub(crate) fn another(active: &Active) -> String {
    format!(
        "another run in this folder to end: process {}, `{}`",
        active.pid,
        command(&active.value)
    )
}

/// The owner whose result a request takes over.
pub(crate) fn same(active: &Active) -> String {
    format!(
        "the result of the same command, which is already running: process {}, `{}`",
        active.pid,
        command(&active.value)
    )
}

/// Runs of any folder share the memory of the computer.
pub(crate) fn memory() -> String {
    "memory that other runs on this computer hold (`python3 dev.py doctor` counts them)".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_notice_names_the_longest_wait_in_a_unit_that_fits() {
        for (left, shown) in [
            (12_001, "13 seconds"),
            (89_500, "90 seconds"),
            (898_000, "15 minutes"),
            (3_600_000, "60 minutes"),
        ] {
            assert_eq!(
                notice("x", left),
                format!("kagiroi-broker: waiting for x; it gives up after {shown}\n")
            );
        }
    }

    #[test]
    fn a_command_is_shown_in_one_line_of_bounded_length() {
        let record = |words: &[&str]| json!({"result_seed": {"command": words}});
        assert_eq!(
            command(&record(&["cargo", "test", "\u{1b}[2J"])),
            "cargo test ?[2J"
        );
        let long = command(&record(&["あ".repeat(500).as_str()]));
        assert_eq!(long.chars().count(), COMMAND_SHOWN + 3);
        assert_eq!(command(&Value::Null), "");
    }

    #[test]
    fn a_short_wait_ends_without_a_notice() {
        let started = std::time::Instant::now();
        drop(Waiting::start(memory(), hostproc::monotonic_ms() + 60_000));
        assert!(started.elapsed() < FIRST);
    }
}
