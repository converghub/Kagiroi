//! Compose only the pure controls of two independent publications. Neither
//! a transport nor a file is duplicated. Running two controls does not grant
//! parallel access to the real store's single channel or its shared index.

use super::{Edge, Event, Signal, Vec, controller, specification};
use orchestratoros::client::synthesis::Reachable;

type Pair = [u8; 2];
type Protocol = Reachable<Pair, usize>;

fn code((side, signal): (usize, Signal)) -> u64 {
    let local = match signal {
        Signal::Quiet => 0,
        Signal::Sent => 1,
        Signal::Offer(i) => 2 + 2 * i,
        Signal::Complete(i) => 3 + 2 * i,
    };
    ((side as u64) << 32) | local as u64
}

fn product(sources: &[Vec<[Edge<Signal>; 5]>; 2]) -> Protocol {
    Protocol::compile(
        &[[0, 0]],
        &core::array::from_fn::<_, 10, _>(|i| i),
        2_000_000,
        |mut state, action| {
            let id = action / 5;
            let edge = sources[id][state[id] as usize][action % 5];
            state[id] = edge.next;
            (state, (id, edge.output))
        },
        code,
    )
    .unwrap()
}

#[test]
fn the_complete_two_publication_image_has_two_inferred_owners_and_seventy_ranks() {
    let tables = [specification(1).unwrap(), specification(2).unwrap()];
    let model = product(&tables);
    let p = model.program();
    assert_eq!(
        (p.starts(), p.states(), p.factors(), p.bits()),
        (140, 70, 2, 7)
    );
    assert_eq!((p.local_states(0), p.local_states(1)), (Some(7), Some(10)));
    for action in 0..10 {
        let id = action / 5;
        assert_eq!(p.owner(action), Some(id));
        for a in 0..tables[0].len() as u8 {
            for b in 0..tables[1].len() as u8 {
                let mut state = [a, b];
                let mut run = model.start(state).unwrap();
                let edge = tables[id][state[id] as usize][action % 5];
                assert_eq!(model.advance(&mut run, action), Ok(code((id, edge.output))));
                state[id] = edge.next;
                assert_eq!(p.class(model.raw(state).unwrap()), Some(run.rank()));
            }
        }
    }
}

#[test]
fn every_cut_matches_the_guarded_channels_even_after_lost_rows_and_reversed_workers() {
    use Event::*;
    let model = product(&[specification(1).unwrap(), specification(2).unwrap()]);
    let mut originals = [
        controller(1).unwrap().protect([1; 32], 81).unwrap(),
        controller(2).unwrap().protect([2; 32], 17).unwrap(),
    ];
    // A retries an unsent request and completes its data and index.
    // B completes one piece but never retries an uncertain second write.
    let trace = [
        (0, Poll),
        (1, Poll),
        (0, Busy),
        (1, Submit),
        (0, Poll),
        (1, Saved),
        (0, Submit),
        (1, Poll),
        (1, Submit),
        (0, Saved),
        (0, Poll),
        (1, Failed),
        (1, Poll),
        (0, Submit),
        (0, Poll),
        (1, Submit),
        (0, Saved),
        (1, Saved),
        (0, Poll),
        (1, Poll),
    ];
    let mut events = Vec::new();
    let mut expected = Vec::new();
    for (id, action) in trace {
        let a = action as usize;
        events.push(id * 5 + a);
        expected.push(code((id, originals[id].advance(a).unwrap())));
    }
    assert_eq!(expected[12], code((1, Signal::Quiet)));
    assert_eq!(expected[16], code((0, Signal::Complete(1))));
    let p = model.program();
    let mut raw = model.start([0, 0]).unwrap();
    for cut in 0..=events.len() {
        let generation = 1 + cut as u64;
        let mut saved = raw.archive([88; 32], generation, 1, 3).unwrap();
        saved.shards[cut % 4] = None;
        saved.shards[(cut + 1) % 4].as_mut().unwrap()[0] ^= 0x8f;
        let mut resumed = p
            .recover([88; 32], generation, &saved.seal, &saved.shards)
            .unwrap();
        for i in cut..events.len() {
            assert_eq!(resumed.advance(events[i]), Some(expected[i]));
        }
        if cut < events.len() {
            assert_eq!(raw.advance(events[cut]), Some(expected[cut]));
        }
    }
}
