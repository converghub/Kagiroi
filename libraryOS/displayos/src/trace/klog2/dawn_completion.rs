use core::sync::atomic::{AtomicU32, Ordering};

// The fixed diagnostic observes two operations on this export. A Wayland
// protocol-ready notification can arrive before its scanout and the replay.
pub(super) const DAWN_PROGRAM_TERMINAL_REQUEST: u32 = 1;
pub(super) const DAWN_PROGRAM_SURFACE_FLUSHED: u32 = 2;
pub(super) const DAWN_PROGRAM_REPLAY_FINISHED: u32 = 4;
pub(super) const DAWN_SHARED_WINDOW: u32 = 8;
pub(super) const DAWN_SHARED_CURSOR: u32 = 16;

pub(super) fn dawn_program_reached_terminal(observed: &AtomicU32, evidence: u32) -> bool {
    let prior = observed.fetch_or(evidence, Ordering::AcqRel);
    let all = DAWN_PROGRAM_TERMINAL_REQUEST
        | DAWN_PROGRAM_SURFACE_FLUSHED
        | if cfg!(feature = "dawn-virgl-shared") {
            DAWN_SHARED_WINDOW | DAWN_SHARED_CURSOR
        } else {
            DAWN_PROGRAM_REPLAY_FINISHED
        };
    prior & all != all && (prior | evidence) & all == all
}

#[cfg(test)]
#[cfg(not(feature = "dawn-virgl-shared"))]
#[test]
fn dawn_stream_stays_open_for_the_surface_flush_and_replay_in_any_order() {
    let steps = [
        DAWN_PROGRAM_TERMINAL_REQUEST,
        DAWN_PROGRAM_SURFACE_FLUSHED,
        DAWN_PROGRAM_REPLAY_FINISHED,
    ];
    for first in 0..3 {
        for second in 0..3 {
            if first == second {
                continue;
            }
            let observed = AtomicU32::new(0);
            assert!(!dawn_program_reached_terminal(&observed, steps[first]));
            assert!(!dawn_program_reached_terminal(&observed, steps[second]));
            let third = 3 - first - second;
            assert!(dawn_program_reached_terminal(&observed, steps[third]));
            assert!(!dawn_program_reached_terminal(&observed, steps[third]));
        }
    }
}
