//! Host tests of the parts' motions (`src/ui/shell/parts/motion`), run
//! with the values of the shell's one table of motion (`src/ui/shell/
//! motion.rs`). Plain arithmetic: no surface and no clock. Included by
//! `dawn_zero_contract_tests`, so that they add no target of their own.
//! Development checks only; they are no guest display or input witness.

#[allow(dead_code)]
#[path = "../../src/ui/terminal/marks.rs"]
mod marks;
#[allow(dead_code)]
#[path = "../../src/ui/shell/parts/motion/mod.rs"]
mod motion;
#[allow(dead_code)]
#[path = "../../src/ui/shell/motion.rs"]
mod table;

use motion::spring::{Spring, SpringParams};

const SPRING: SpringParams = SpringParams {
    stiffness: table::SPRING_STIFFNESS,
    damping: table::SPRING_DAMPING,
};

/// Where a spring driven by frames `every_ms` apart stands at each of
/// `times`: it is sent elsewhere at the moments in `sends`, whenever the
/// frames come.
fn driven(every_ms: &[u64], sends: &[(u64, f32)], times: &[u64]) -> Vec<f32> {
    let mut spring = Spring {
        from: 0.0,
        speed: 0.0,
        to: 3.0,
        at_ms: 0,
    };
    let mut sent = 0;
    let mut now = 0u64;
    let mut frame = 0usize;
    let mut out = Vec::new();
    let mut wanted = times.iter().peekable();
    while wanted.peek().is_some() {
        now += every_ms[frame % every_ms.len()];
        frame += 1;
        // What happened between the frames is taken up in the order it
        // happened: a choice at the moment it was made, not at the frame.
        loop {
            let send = sends.get(sent).filter(|(at, _)| *at <= now);
            let look = wanted.peek().filter(|t| ***t <= now);
            match (send, look) {
                (Some((at, to)), Some(t)) if at <= *t => {
                    spring = spring.retarget(SPRING, *to, *at);
                    sent += 1;
                }
                (_, Some(t)) => {
                    out.push(spring.position(SPRING, **t));
                    wanted.next();
                }
                (Some((at, to)), None) => {
                    spring = spring.retarget(SPRING, *to, *at);
                    sent += 1;
                }
                (None, None) => break,
            }
        }
    }
    out
}

#[test]
fn the_spring_stands_at_the_same_place_however_often_frames_come() {
    let sends = [(137, 1.0), (411, 2.5), (690, 0.0)];
    let times: Vec<u64> = (1..=30).map(|k| k * 40).collect();
    let even = driven(&[8], &sends, &times);
    for every in [&[16u64][..], &[33], &[50], &[7, 23, 41, 11, 64]] {
        let other = driven(every, &sends, &times);
        for (a, b) in even.iter().zip(&other) {
            assert!((a - b).abs() < 1e-5, "{every:?}: {a} != {b}");
        }
    }
    // A late frame shows where the spring is by then: no step is lost.
    let late = driven(&[400], &sends, &times);
    for (a, b) in even.iter().zip(&late) {
        assert!((a - b).abs() < 1e-5);
    }
}

#[test]
fn a_spring_sent_elsewhere_keeps_its_place_and_speed() {
    let spring = Spring {
        from: 0.0,
        speed: 0.0,
        to: 3.0,
        at_ms: 0,
    };
    for at in [40u64, 90, 160, 333] {
        let before = spring.state(SPRING, at);
        let sent = spring.retarget(SPRING, -2.0, at);
        let after = sent.state(SPRING, at);
        assert!((before.0 - after.0).abs() < 1e-5);
        assert!((before.1 - after.1).abs() < 1e-3);
        // A millisecond later it has hardly moved: no jump.
        let next = sent.position(SPRING, at + 1);
        assert!((next - after.0).abs() < 0.05, "jumped at {at}");
    }
}

#[test]
fn a_spring_comes_to_rest_and_stays() {
    let spring = Spring {
        from: 0.0,
        speed: 0.0,
        to: 2.0,
        at_ms: 500,
    };
    let (near, slow) = (
        table::SPRING_REST_PX / 36.0,
        table::SPRING_REST_PX_PER_S / 36.0,
    );
    let rest = spring.rest_ms(SPRING, near, slow, 5_000);
    assert!(rest > 500 + 300 && rest < 500 + 1_200, "rests at {rest}");
    for t in (rest..rest + 3_000).step_by(17) {
        assert!(spring.resting(SPRING, t, near, slow), "moves again at {t}");
    }
    assert!(!spring.resting(SPRING, rest - 50, near, slow));
    // Before it was set going it stands where it started.
    assert_eq!(spring.position(SPRING, 100), 0.0);
}
