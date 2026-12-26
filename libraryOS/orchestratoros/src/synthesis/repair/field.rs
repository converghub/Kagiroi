//! Multiplication, interpolation and locator arithmetic in GF(2^8).
//! Addition and subtraction are XOR. All points in one stripe are distinct.
use super::Sample;

struct Tables {
    exp: [u8; 510],
    log: [u8; 256],
}

const fn tables() -> Tables {
    let mut t = Tables {
        exp: [0; 510],
        log: [0; 256],
    };
    let mut x = 1u8;
    let mut i = 0;
    while i < 255 {
        t.exp[i] = x;
        t.exp[i + 255] = x;
        t.log[x as usize] = i as u8;
        // t⁸ = t⁴ + t³ + t² + 1.
        x = (x << 1) ^ if x & 128 != 0 { 0x1d } else { 0 };
        i += 1;
    }
    t
}

static TABLE: Tables = tables();

pub(super) fn point(i: usize) -> u8 {
    TABLE.exp[i]
}

pub(super) fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    let log = &TABLE.log;
    TABLE.exp[usize::from(log[a as usize]) + usize::from(log[b as usize])]
}

fn inverse(x: u8) -> u8 {
    debug_assert_ne!(x, 0);
    TABLE.exp[255 - usize::from(TABLE.log[x as usize])]
}

/// One inverse derivative at each sample point.
pub(super) fn weights(samples: &[Sample<'_>]) -> [u8; 255] {
    let mut result = [0; 255];
    for (weight, s) in result.iter_mut().zip(samples) {
        let mut product = 1;
        for p in samples {
            if s.x != p.x {
                product = mul(product, s.x ^ p.x);
            }
        }
        *weight = inverse(product);
    }
    result
}

/// Lagrange coefficients for a point outside the interpolation basis.
pub(super) fn coefficients(x: u8, basis: &[Sample<'_>], factors: &[u8; 255], out: &mut [u8]) {
    let product = basis.iter().fold(1, |y, p| mul(y, x ^ p.x));
    for (i, p) in basis.iter().enumerate() {
        out[i] = mul(mul(product, factors[i]), inverse(x ^ p.x));
    }
}

/// For m surviving sites and deg(f) < k, the coefficient of degree m-1
/// in X^j f(X) is zero for j < m-k. Lagrange interpolation expresses
/// that coefficient as Σ w_i x_i^j y_i. At a damaged column this sum
/// contains only the errors, each giving one exponential sequence.
pub(super) fn syndromes(samples: &[Sample<'_>], column: usize, out: &mut [u8]) {
    let factors = weights(samples);
    for (sample, w) in samples.iter().zip(factors) {
        let mut term = mul(w, sample.row[column]);
        for s in out.iter_mut() {
            *s ^= term;
            term = mul(term, sample.x);
        }
    }
}

/// Berlekamp–Massey. For t distinct nonzero error locations and at least
/// 2t syndromes the minimal recurrence has characteristic polynomial
/// Π(X + x_i) over just those locations. Coefficients here are monic
/// first. The caller checks the roots and the surviving measurements.
pub(super) fn locator(s: &[u8], limit: usize) -> Option<([u8; 255], usize)> {
    let mut current = [0; 255];
    current[0] = 1;
    let mut prior = current;
    let mut degree = 0;
    let mut shift = 1;
    let mut scale = 1;
    for (n, &next) in s.iter().enumerate() {
        let mut delta = next;
        for j in 1..=degree {
            delta ^= mul(current[j], s[n - j]);
        }
        if delta == 0 {
            shift += 1;
            continue;
        }
        let old = current;
        let factor = mul(delta, inverse(scale));
        for j in shift..=s.len() {
            current[j] ^= mul(factor, prior[j - shift]);
        }
        if 2 * degree <= n {
            degree = n + 1 - degree;
            if degree > limit {
                return None;
            }
            prior = old;
            scale = delta;
            shift = 1;
        } else {
            shift += 1;
        }
    }
    (degree > 0).then_some((current, degree))
}
