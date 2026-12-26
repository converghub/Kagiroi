//! `ansi vt`: runs the terminal's check program (`term_vt_check.py`) in the
//! active terminal, as `run --tty` runs a program. It draws control
//! sequences in a fixed order and says whether the terminal answered what
//! it asked as expected. Development diagnostic only.

use alloc::string::String;
use alloc::vec::Vec;

const PROGRAM: &str = include_str!("term_vt_check.py");
const PYTHON: &str = "/usr/bin/python3.11";
/// Joins the pieces the program is given in and runs them.
const LOADER: &str = "import sys;exec(''.join(sys.argv[1:]))";
/// Bytes of the program in one argument: below what the system takes
/// (`run_job_core::ARG_MAX`), with room for the runner's mark.
const PIECE: usize = 480;

/// The words that run the check program: the interpreter, its options and
/// the program in pieces an argument can hold.
pub(crate) fn words() -> Vec<String> {
    let mut words: Vec<String> = [PYTHON, "-I", "-S", "-B", "-c", LOADER]
        .into_iter()
        .map(String::from)
        .collect();
    let mut rest = PROGRAM;
    while !rest.is_empty() {
        let mut end = rest.len().min(PIECE);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        words.push(String::from(&rest[..end]));
        rest = &rest[end..];
    }
    words
}

/// Starts the check program in the active terminal.
pub(crate) fn start() -> Result<(), String> {
    crate::runtime::run_job::start("ansi vt", &words(), None, true)
}
