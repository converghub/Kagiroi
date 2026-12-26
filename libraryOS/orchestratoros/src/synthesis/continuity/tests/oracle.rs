use super::*;

// A separate small-state oracle: enumerate actual words of length 1..=n.
// Compare responses, not class names. Never call a compiler helper for
// the expected answers.
#[test]
fn all_two_event_three_state_binary_response_tables() {
    let words = [
        &[0][..],
        &[1],
        &[0, 0],
        &[0, 1],
        &[1, 0],
        &[1, 1],
        &[0, 0, 0],
        &[0, 0, 1],
        &[0, 1, 0],
        &[0, 1, 1],
        &[1, 0, 0],
        &[1, 0, 1],
        &[1, 1, 0],
        &[1, 1, 1],
    ];
    let mut seen = [0usize; 3];
    for number in 0usize..6usize.pow(6) {
        let mut code = number;
        let cells: [Step; 6] = core::array::from_fn(|_| {
            let value = code % 6;
            code /= 6;
            step(value % 3, (value / 3) as u64)
        });
        let p = program(2, &cells);
        let word = |x: usize, y: usize| {
            words
                .iter()
                .find(|&&w| {
                    let (mut a, mut b) = (x, y);
                    w.iter().any(|&e| {
                        let s = cells[a * 2 + e];
                        let t = cells[b * 2 + e];
                        (a, b) = (s.next, t.next);
                        s.output != t.output
                    })
                })
                .copied()
        };
        let mut split = true;
        for i in 0..3 {
            for j in 0..=i {
                let expected = word(i, j);
                assert_eq!(expected.is_none(), p.class(i) == p.class(j));
                let got = p.distinguish(i, j, UNITS).unwrap();
                assert_eq!(expected, got.as_deref());
            }
            let a = cells[i * 2];
            let b = cells[i * 2 + 1];
            let ab = cells[a.next * 2 + 1];
            let ba = cells[b.next * 2];
            split &=
                a.output == ba.output && b.output == ab.output && word(ab.next, ba.next).is_none();
            let mut run = p.start(i).unwrap();
            let mut raw = i;
            let input = &[1, 1, 0, 0, 1, 0, 1, 1];
            let answers: Vec<_> = input.iter().map(|&e| run.advance(e).unwrap()).collect();
            assert_eq!(answers, future(&cells, 2, i, input));
            for e in input {
                raw = cells[raw * 2 + e].next;
            }
            assert_eq!(Some(run.rank()), p.class(raw));
        }
        assert_eq!(p.factors(), 1 + usize::from(split));
        seen[p.states() - 1] += 1;
    }
    assert_eq!(seen.iter().sum::<usize>(), 46_656);
    assert!(seen.into_iter().all(|count| count > 0));
}
