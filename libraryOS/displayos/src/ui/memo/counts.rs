//! UTF-8 Memo statistics. Only a contiguous read-only slice crosses this ABI.
//! No path, document identity, pointer to a callback or guest service is passed.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub lines: u32,
    pub characters: u32,
    pub pending: u32,
    pub done: u32,
}

pub(crate) fn reference(text: &str) -> Counts {
    let mut result = Counts {
        characters: text.chars().count() as u32,
        ..Counts::default()
    };
    for line in text.lines() {
        result.lines += 1;
        let start = line.trim_start_matches([' ', '\t']);
        if start.starts_with("- [ ]") {
            result.pending += 1;
        } else if start.starts_with("- [x]") || start.starts_with("- [X]") {
            result.done += 1;
        }
    }
    result
}

#[cfg(kagiroi_cpp_notes)]
type Scan = unsafe extern "C" fn(*const u8, u32) -> Counts;
#[cfg(kagiroi_cpp_notes)]
include!(concat!(env!("OUT_DIR"), "/cpp_notes.rs"));

#[cfg(kagiroi_cpp_notes)]
fn run(scan: Scan, text: &str) -> Counts {
    let len = u32::try_from(text.len()).expect("bounded Memo");
    // SAFETY: this is a build-time bound C++ leaf. It reads at most len
    // bytes during this call and returns four unsigned 32-bit values by value.
    unsafe { scan(text.as_ptr(), len) }
}

pub(crate) fn summarize(text: &str) -> Counts {
    #[cfg(kagiroi_cpp_notes)]
    {
        run(ACTIVE, text)
    }
    #[cfg(not(kagiroi_cpp_notes))]
    {
        reference(text)
    }
}

#[cfg(kagiroi_cpp_notes)]
#[derive(Clone, Copy)]
struct Arm {
    width: u32,
    scan: Scan,
    region: fn() -> (usize, usize),
}

#[cfg(kagiroi_cpp_notes)]
#[path = "counts/trial.rs"]
pub(crate) mod trial;
