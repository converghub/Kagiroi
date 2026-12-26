//! Host tests for giving each left-button gesture to one owner: the press
//! picks it at the place the press happened, and the owner keeps every edge
//! through the release wherever the pointer went.

use crate::gesture::{Edges, Owner, split, until_waiting};

/// What lies where: the left half of the screen is the shell, a window is
/// at x 100..200, the terminal's grid at x 300..400.
fn under(x: i32, _y: i32) -> Owner {
    match x {
        100..200 => Owner::Window,
        300..400 => Owner::Terminal,
        0..100 => Owner::Shell,
        _ => Owner::Nobody,
    }
}

#[test]
fn a_press_is_taken_where_it_happened_even_when_the_step_comes_late() {
    let mut owner = Owner::Nobody;
    // Pressed on the window's corner, then moved far off and released: one
    // late step sees both edges. The window gets the press at its place.
    let routed = split(&mut owner, [(150, 50, true), (900, 700, false)], under);
    assert_eq!(
        routed.window.iter().copied().collect::<Vec<_>>(),
        [(150, 50, true), (900, 700, false)]
    );
    assert!(routed.shell.is_empty() && routed.terminal.is_empty());
    assert_eq!(owner, Owner::Nobody);
    assert_eq!(routed.owner, Owner::Nobody);
    // Only the router, which takes the queue, says edges were lost.
    assert!(!routed.lost);
}

#[test]
fn the_owner_keeps_the_gesture_across_steps_until_the_release() {
    let mut owner = Owner::Nobody;
    let first = split(&mut owner, [(350, 10, true)], under);
    assert_eq!(first.terminal.len(), 1);
    assert_eq!(first.owner, Owner::Terminal);
    // Released over the window: still the terminal's gesture.
    let second = split(&mut owner, [(150, 10, false)], under);
    assert_eq!(
        second.terminal.iter().copied().collect::<Vec<_>>(),
        [(150, 10, false)]
    );
    assert!(second.window.is_empty());
    assert_eq!(second.owner, Owner::Nobody);
}

#[test]
fn gestures_in_one_step_each_go_to_their_own_owner() {
    let mut owner = Owner::Nobody;
    let routed = split(
        &mut owner,
        [
            (50, 0, true),
            (60, 0, false),
            (150, 0, true),
            (160, 0, false),
            (350, 0, true),
        ],
        under,
    );
    assert_eq!(routed.shell.len(), 2);
    assert_eq!(routed.window.len(), 2);
    assert_eq!(routed.terminal.len(), 1);
    assert_eq!(routed.owner, Owner::Terminal);
}

#[test]
fn a_press_on_nothing_and_a_release_without_a_press_go_nowhere() {
    let mut owner = Owner::Nobody;
    let routed = split(
        &mut owner,
        [(950, 0, false), (950, 0, true), (950, 0, false)],
        under,
    );
    assert!(routed.shell.is_empty() && routed.window.is_empty() && routed.terminal.is_empty());
    assert_eq!(routed.owner, Owner::Nobody);
}

fn edges(list: &[(i32, i32, bool)]) -> Edges {
    let mut out = Edges::new();
    for edge in list {
        out.push_back(*edge).unwrap();
    }
    out
}

/// A terminal without the keyboard is at x 300..400.
fn parts(
    owner: Owner,
    list: &[(i32, i32, bool)],
) -> (Vec<(i32, i32, bool)>, Vec<(i32, i32, bool)>) {
    let (now, held) = until_waiting(owner, edges(list), |x, _| (300..400).contains(&x));
    (now.into_iter().collect(), held.into_iter().collect())
}

#[test]
fn a_press_on_a_terminal_without_the_keyboard_waits_with_all_that_follows() {
    // The click that picks the terminal also starts its selection: the press
    // and its release go there together, once it has the keyboard.
    let click = [(350, 10, true), (390, 12, false)];
    assert_eq!(parts(Owner::Nobody, &click), (vec![], click.to_vec()));
    // What came before it does not wait; what comes after keeps its order.
    let (now, held) = parts(
        Owner::Nobody,
        &[
            (150, 1, true),
            (150, 1, false),
            (350, 2, true),
            (150, 3, true),
        ],
    );
    assert_eq!(now, [(150, 1, true), (150, 1, false)]);
    assert_eq!(held, [(350, 2, true), (150, 3, true)]);
}

#[test]
fn a_gesture_under_way_is_never_held_back() {
    // A window carried over the other terminal is released there.
    let (now, held) = parts(Owner::Window, &[(350, 10, false)]);
    assert_eq!((now.len(), held.len()), (1, 0));
    // The press after that release is a gesture of its own.
    let (now, held) = parts(Owner::Window, &[(350, 10, false), (350, 10, true)]);
    assert_eq!((now.len(), held.len()), (1, 1));
    // Nothing waits: everything is for now.
    let (now, held) = until_waiting(Owner::Nobody, edges(&[(350, 1, true)]), |_, _| false);
    assert_eq!((now.len(), held.len()), (1, 0));
}
