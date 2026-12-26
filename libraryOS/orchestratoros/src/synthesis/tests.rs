use super::*;
use alloc::vec::Vec;

fn contract<const N: usize>() -> Contract<N> {
    Contract {
        epoch: 1,
        roles: [Role {
            bytes: 4,
            needs: 1,
            ceiling: 3,
            separate: 0,
        }; N],
        traffic: [[0; N]; N],
    }
}

#[test]
fn forged_receipts_and_infeasible_inputs_do_not_execute() {
    let c = contract::<3>();
    let valid = propose(&c).unwrap();
    assert_eq!(valid.owners, [0, 1, 2]);
    assert!(verify(&c, &valid).is_some());
    let mut stale = c;
    stale.epoch = 2;
    assert!(verify(&stale, &valid).is_none());
    let mut wrong = valid.clone();
    wrong.owners[0] = 255;
    assert!(verify(&c, &wrong).is_none());
    let mut wrong = valid.clone();
    wrong.grants[0] = 3;
    assert!(verify(&c, &wrong).is_none());
    let mut wrong = valid.clone();
    wrong.owners[1] = 0;
    wrong.parity = 8;
    assert!(verify(&c, &wrong).is_none()); // alias
    wrong.offsets[1] = 4;
    assert!(verify(&c, &wrong).is_none()); // feasible but inferior
    let mut restricted = c;
    restricted.traffic[0][1] = 50;
    restricted.roles[1].needs = 2;
    restricted.roles[0].ceiling = 1;
    wrong.input = restricted;
    wrong.grants = [3, 3, 1];
    assert!(verify(&restricted, &wrong).is_none()); // cheaper, not permitted
    let mut disallowed = c;
    disallowed.roles[1].separate = 1;
    disallowed.traffic[0][1] = 100;
    wrong.input = disallowed;
    wrong.grants = [1; 3];
    assert!(verify(&disallowed, &wrong).is_none());
    let mut impossible = c;
    impossible.roles[1].ceiling = 0;
    assert!(propose(&impossible).is_none());
    impossible.roles[1].ceiling = 3;
    impossible.roles[2].separate = 4;
    assert!(propose(&impossible).is_none());
    assert!(propose(&contract::<0>()).is_none());
    assert!(propose(&contract::<7>()).is_none());
}

#[test]
fn arbitrary_partitions_have_exact_repair_including_after_delta() {
    // Each clique pattern forces exactly its own partition. Generate the
    // partitions independently via idempotent minimum representatives.
    let mut count = 0;
    for mut code in 0..6usize.pow(6) {
        let label: [usize; 6] = core::array::from_fn(|_| {
            let v = code % 6;
            code /= 6;
            v
        });
        if (0..6).any(|i| label[i] > i || label[label[i]] != label[i]) {
            continue;
        }
        count += 1;
        let mut c = contract::<6>();
        let bytes: [Vec<u8>; 6] =
            core::array::from_fn(|i| (0..i * 3).map(|j| (i * 40 + j) as u8).collect());
        for i in 0..6 {
            c.roles[i].bytes = bytes[i].len() as u32;
            for j in 0..6 {
                if label[i] == label[j] {
                    c.traffic[i][j] = 100;
                } else {
                    c.roles[i].separate |= 1 << j;
                }
            }
        }
        let p = propose(&c).unwrap();
        assert_eq!(p.owners.map(usize::from), label);
        let plan = verify(&c, &p).unwrap();
        let mut data =
            Protected::pack(plan, core::array::from_fn(|i| bytes[i].as_slice())).unwrap();
        assert_eq!(data.patch(6, 0, b""), None);
        assert_eq!(data.patch(3, usize::MAX, b"x"), None);
        assert_eq!(data.patch(1, 2, b"xx"), None);
        let mut expected = bytes;
        data.patch(4, 3, b"xyz").unwrap();
        expected[4][3..6].copy_from_slice(b"xyz");
        for (i, role) in expected.iter().enumerate() {
            assert_eq!(data.reconstruct(i).as_deref(), Some(role.as_slice()));
            data.replace_owner(i).unwrap();
            for (j, actual) in expected.iter().enumerate() {
                assert_eq!(data.read(j), Some(actual.as_slice()));
            }
        }
    }
    assert_eq!(count, 203);
}

#[test]
fn asymmetric_grants_costs_and_large_widths_agree() {
    let mut seed = 442u32;
    let mut rand = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed
    };
    for _ in 0..1024 {
        let mut c = contract::<6>();
        for i in 0..6 {
            let needs = 1 << (rand() % 4);
            c.roles[i] = Role {
                bytes: rand(),
                needs,
                ceiling: needs | (rand() >> 28),
                separate: ((rand() >> 26) as u8) & !(1 << i),
            };
            for j in 0..6 {
                c.traffic[i][j] = rand();
            }
        }
        let p = propose(&c).unwrap();
        assert!(verify(&c, &p).is_some());
    }
}
