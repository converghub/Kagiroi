use super::*;
use alloc::vec;

const DOMAIN: [u8; 32] = [0x51; 32];
const EPOCH: u64 = 31;

fn encode(bytes: &[u8], data: u8, parity: u8) -> Archive {
    Archive::encode(DOMAIN, EPOCH, bytes, data, parity).unwrap()
}

#[test]
fn every_table_product_matches_polynomial_reduction() {
    fn product(a: u8, b: u8) -> u8 {
        let mut p = 0u16;
        for bit in 0..8 {
            if b & (1 << bit) != 0 {
                p ^= u16::from(a) << bit;
            }
        }
        for bit in (8..=14).rev() {
            if p & (1 << bit) != 0 {
                p ^= 0x11d << (bit - 8);
            }
        }
        p as u8
    }
    let mut seen = [false; 256];
    let mut x = 1;
    for i in 0..255 {
        assert_eq!(point(i), x);
        assert!(!seen[x as usize]);
        seen[x as usize] = true;
        x = product(x, 2);
    }
    assert_eq!(x, 1);
    assert!(!seen[0]);
    for a in 0..=255 {
        for b in 0..=255 {
            assert_eq!(mul(a, b), product(a, b));
        }
    }
}

#[test]
fn systematic_encoding_matches_direct_horner_evaluation() {
    // Direct Horner evaluations on 1, t, ..., t^7 of four polynomials
    // with coefficients (5,3,7), (14,6,1), (1,73,252), (42,8,9).
    let rows = [
        [1, 9, 180, 43],
        [31, 6, 68, 30],
        [121, 6, 67, 154],
        [192, 126, 130, 16],
        [102, 115, 6, 95],
        [52, 186, 127, 196],
        [156, 94, 32, 251],
        [225, 58, 16, 213],
    ];
    let a = encode(&rows[..3].concat(), 3, 5);
    for (y, expected) in a.shards.iter().zip(rows) {
        assert_eq!(y.as_deref(), Some(expected.as_slice()));
    }
}

#[test]
fn all_6561_failure_placements_and_both_sides_of_the_bound() {
    let bytes = b"ABcdEFghIJk";
    let a = encode(bytes, 3, 5);
    let mut restored = 0;
    for pattern in 0..3usize.pow(8) {
        let mut digits = pattern;
        let mut damaged = a.shards.clone();
        let mut weight = 0;
        for (i, s) in damaged.iter_mut().enumerate() {
            let fault = digits % 3;
            digits /= 3;
            weight += fault;
            match fault {
                1 => *s = None,
                2 => s.as_mut().unwrap()[i % 4] ^= 1 + i as u8,
                _ => (),
            }
        }
        let result = a.seal.recover(DOMAIN, EPOCH, &damaged);
        if weight <= 5 {
            assert_eq!(result.as_deref(), Ok(bytes.as_slice()), "{pattern}");
            restored += 1;
        } else {
            assert!(result.is_err(), "{pattern}");
        }
    }
    assert_eq!(restored, 927);
}

#[test]
fn maximum_geometry_and_extreme_locator_degrees() {
    for (k, p, erasures, len) in [(1, 254, 0, 1), (128, 127, 1, 4091), (254, 1, 1, 513)] {
        let bytes: Vec<_> = (0..len).map(|i| (7 * i + 1) as u8).collect();
        let mut a = encode(&bytes, k, p);
        let errors = (usize::from(p) - erasures) / 2;
        for row in &mut a.shards[..erasures] {
            *row = None;
        }
        for (j, s) in a.shards[erasures..erasures + errors].iter_mut().enumerate() {
            for byte in s.as_mut().unwrap() {
                *byte ^= (j + 1) as u8;
            }
        }
        assert_eq!(a.seal.recover(DOMAIN, EPOCH, &a.shards).unwrap(), bytes);
    }
}

#[test]
fn bad_shapes_are_erasures_and_the_observed_slot_count_is_exact() {
    let bytes = b"123456789abcd";
    let mut a = encode(bytes, 3, 7);
    a.shards[0] = Some(vec![]);
    a.shards[1] = Some(vec![0; 1024]);
    a.shards[3] = None;
    a.shards[2].as_mut().unwrap()[1] ^= 0xab;
    a.shards[9].as_mut().unwrap()[4] ^= 0xcd;
    assert_eq!(a.seal.recover(DOMAIN, EPOCH, &a.shards).unwrap(), bytes);
    a.shards[6] = None;
    assert!(a.seal.recover(DOMAIN, EPOCH, &a.shards).is_err());
    assert_eq!(
        a.seal.recover(DOMAIN, EPOCH, &a.shards[..9]),
        Err(Error::Invalid)
    );
    a.shards.push(None);
    assert_eq!(
        a.seal.recover(DOMAIN, EPOCH, &a.shards),
        Err(Error::Invalid)
    );
}

#[test]
fn a_valid_but_wrong_word_and_noncanonical_padding_cannot_escape() {
    let a = encode(b"abc", 2, 3);
    for bytes in [b"xbc".as_slice(), b"abc!".as_slice()] {
        let b = encode(bytes, 2, 3);
        assert_eq!(
            a.seal.recover(DOMAIN, EPOCH, &b.shards),
            Err(Error::Integrity)
        );
    }
    assert_eq!(
        a.seal.recover([0; 32], EPOCH, &a.shards),
        Err(Error::Context)
    );
    assert_eq!(
        a.seal.recover(DOMAIN, EPOCH + 1, &a.shards),
        Err(Error::Context)
    );

    let a = encode(&[0; 4], 2, 3);
    for change in 0..5 {
        let mut seal = a.seal.clone();
        match change {
            0 => seal.domain[0] ^= 1,
            1 => seal.generation += 1,
            2 => seal.len -= 1,
            3 => {
                seal.data = 3;
                seal.parity = 2;
            }
            _ => seal.digest[17] ^= 1,
        }
        assert_eq!(
            seal.recover(seal.domain, seal.generation, &a.shards),
            Err(Error::Integrity)
        );
    }
}

#[test]
fn geometry_checked_before_reconstruction_even_for_empty_data() {
    for (gen_id, k, p) in [(0, 1, 1), (1, 0, 1), (1, 1, 0), (1, 255, 1), (1, 255, 255)] {
        assert!(matches!(
            Archive::encode(DOMAIN, gen_id, &[], k, p),
            Err(Error::Invalid)
        ));
    }
    let mut a = encode(&[], 3, 2);
    a.shards[0] = None;
    a.shards[1] = None;
    assert!(a.seal.recover(DOMAIN, EPOCH, &a.shards).unwrap().is_empty());
    a.shards[2] = None;
    assert_eq!(
        a.seal.recover(DOMAIN, EPOCH, &a.shards),
        Err(Error::Distance)
    );
}
