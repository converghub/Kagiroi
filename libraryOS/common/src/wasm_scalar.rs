//! Allocation-free WebAssembly profile for a pure two-input decision in a
//! resident service. Modules have one fixed type, one function, one export
//! ("next"), no state, no imports, and no start section. The only variable
//! section is a straight-line i32 expression. No host addresses are exposed.
//!
//! The caller chooses the two scalars and must check the returned value against
//! the current request. A decoded function conveys no authority to perform I/O.
use sha2::{Digest, Sha256};

const PREFIX: &[u8] = b"\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7f\x03\x02\x01\0\x07\x08\x01\x04next\0\0\x0a";
const MAX_EXPR: usize = 64;
const DEPTH: usize = 8;
pub const MAX_MODULE: usize = PREFIX.len() + 5 + MAX_EXPR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    expr: [u8; MAX_EXPR],
    len: u8,
    digest: [u8; 32],
}

impl Function {
    /// Encode a straight-line body into caller-owned storage and re-open
    /// it with the same validator as a received module. The resulting
    /// function has not been checked against a caller's input domain yet.
    pub fn assemble<'a>(body: &[u8], out: &'a mut [u8; MAX_MODULE]) -> Option<(Self, &'a [u8])> {
        if !(1..=MAX_EXPR).contains(&body.len()) {
            return None;
        }
        let n = body.len() as u8;
        let start = PREFIX.len() + 4;
        let end = start + body.len();
        out[..PREFIX.len()].copy_from_slice(PREFIX);
        out[PREFIX.len()..start].copy_from_slice(&[n + 4, 1, n + 2, 0]);
        out[start..end].copy_from_slice(body);
        out[end] = 0x0b;
        let bytes = &out[..=end];
        Some((Self::load(bytes)?, bytes))
    }

    /// All lengths are single-byte canonical unsigned LEBs. The code section
    /// contains just one body with a zero local-declaration count and an end.
    pub fn load(module: &[u8]) -> Option<Self> {
        let code = module.strip_prefix(PREFIX)?;
        let n = code.len().checked_sub(5)?;
        if !(1..=MAX_EXPR).contains(&n)
            || code[..4] != [(n + 4) as u8, 1, (n + 2) as u8, 0]
            || code[n + 4] != 0x0b
        {
            return None;
        }
        let bytes = &code[4..4 + n];
        let mut ops = bytes.iter().copied();
        let mut depth = 0usize;
        while let Some(op) = ops.next() {
            let arity = match op {
                0x20 if ops.next()? < 2 => 0,    // local.get
                0x41 if ops.next()? < 0x80 => 0, // i32.const, single signed LEB
                0x1b => 3,                       // select
                0x45 => 1,                       // i32.eqz
                0x46 | 0x49 | 0x4b | 0x6a..=0x6c | 0x70..=0x74 | 0x76 => 2,
                _ => return None,
            };
            depth = depth.checked_sub(arity)? + 1;
            if depth > DEPTH {
                return None;
            }
        }
        if depth != 1 {
            return None;
        }
        let mut expr = [0; MAX_EXPR];
        expr[..n].copy_from_slice(bytes);
        Some(Self {
            expr,
            len: n as u8,
            digest: Sha256::digest(module).into(),
        })
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// Returns None for a trap (including remainder by zero). No instruction
    /// can branch or access memory. Even an invalid result is bounded in cost.
    pub fn call(&self, a: u32, b: u32) -> Option<u32> {
        let mut stack = [0u32; DEPTH];
        let mut depth = 0usize;
        let mut ops = self.expr[..self.len as usize].iter().copied();
        while let Some(op) = ops.next() {
            let result = match op {
                0x20 => *[a, b].get(ops.next()? as usize)?,
                0x41 => (((ops.next()? << 1) as i8) >> 1) as u32,
                0x1b => {
                    depth = depth.checked_sub(3)?;
                    if stack[depth + 2] != 0 {
                        stack[depth]
                    } else {
                        stack[depth + 1]
                    }
                }
                0x45 => {
                    depth = depth.checked_sub(1)?;
                    u32::from(stack[depth] == 0)
                }
                _ => {
                    depth = depth.checked_sub(2)?;
                    let (x, y) = (stack[depth], stack[depth + 1]);
                    match op {
                        0x46 => u32::from(x == y),
                        0x49 => u32::from(x < y),
                        0x4b => u32::from(x > y),
                        0x6a => x.wrapping_add(y),
                        0x6b => x.wrapping_sub(y),
                        0x6c => x.wrapping_mul(y),
                        0x70 => x.checked_rem(y)?,
                        0x71 => x & y,
                        0x72 => x | y,
                        0x73 => x ^ y,
                        0x74 => x.wrapping_shl(y),
                        0x76 => x.wrapping_shr(y),
                        _ => return None,
                    }
                }
            };
            *stack.get_mut(depth)? = result;
            depth += 1;
        }
        (depth == 1).then_some(stack[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(expr: &[u8]) -> Vec<u8> {
        let n = expr.len() as u8;
        [PREFIX, &[n + 4, 1, n + 2, 0], expr, &[0x0b]].concat()
    }

    #[test]
    fn assembly_is_canonical_bounded_and_validated_before_publication() {
        let mut out = [255; MAX_MODULE];
        for body in [
            &[][..],
            &[0x20],
            &[0x20, 1, 0x10],
            &[0; 65],
            &[0x41, 2, 0x1b],
        ] {
            assert!(Function::assemble(body, &mut out).is_none());
        }
        let mut large = [0x45; MAX_EXPR];
        large[..2].copy_from_slice(&[0x20, 1]);
        let (f, encoded) = Function::assemble(&large, &mut out).unwrap();
        assert_eq!(encoded, module(&large));
        assert_eq!(f.call(3, 2), Some(1));
        let (g, short) = Function::assemble(&[0x20, 1], &mut out).unwrap();
        assert_eq!(short, module(&[0x20, 1]));
        assert_eq!(g.call(3, 2), Some(2));
        assert_eq!(f.call(3, 2), Some(1));
    }

    #[test]
    fn portable_program_cannot_change_the_envelope_or_its_own_source() {
        let mut raw = module(&[0x20, 0, 0x20, 1, 0x6a]);
        let f = Function::load(&raw).unwrap();
        for i in (0..PREFIX.len() + 4).chain([raw.len() - 1]) {
            raw[i] ^= 1;
            assert_eq!(Function::load(&raw), None, "{i}");
            raw[i] ^= 1;
        }
        for len in 0..raw.len() {
            assert_eq!(Function::load(&raw[..len]), None);
        }
        raw.push(0);
        assert_eq!(Function::load(&raw), None);
        raw.fill(0);
        assert_eq!(f.call(3, u32::MAX), Some(2));
    }

    #[test]
    fn rejects_loops_import_calls_memory_bad_stack_and_malformed_immediates() {
        for expr in [
            &[][..],
            &[0x03, 0x40, 0x0b],
            &[0x10, 0],
            &[0x20, 2],
            &[0x20],
            &[0x41],
            &[0x41, 0x80, 0],
            &[0x41, 1, 0x28, 2, 0],
            &[0x6a],
            &[0x41, 1, 0x1b],
            &[0x41, 1, 0x41, 2],
            &[0x41, 1, 0x0b],
            &[0x41; 66],
        ] {
            assert_eq!(Function::load(&module(expr)), None);
        }
        let mut over = [0x41, 1].repeat(DEPTH + 1);
        over.extend([0x6a; DEPTH]);
        assert!(Function::load(&module(&over)).is_none());
        let f = Function::load(&module(&[0x20, 0, 0x20, 1, 0x70])).unwrap();
        assert_eq!(f.call(9, 0), None);
        assert_eq!(f.call(9, 5), Some(4));
    }
}
