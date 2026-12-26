//! Bounded forward-only predicates over a copied call record. A verifier
//! authorizes code structure, not any caller, syscall alias or alternate path.

use core::marker::PhantomData;

#[derive(Clone, Copy)]
pub enum Alu {
    Add,
    Subtract,
    And,
    Or,
    Xor,
}

impl Alu {
    fn apply(self, acc: u32, k: u32) -> u32 {
        match self {
            Self::Add => acc.wrapping_add(k),
            Self::Subtract => acc.wrapping_sub(k),
            Self::And => acc & k,
            Self::Or => acc | k,
            Self::Xor => acc ^ k,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Compare {
    Equal,
    Greater,
    GreaterEqual,
    AnyBits,
}

impl Compare {
    fn test(self, acc: u32, k: u32) -> bool {
        match self {
            Self::Equal => acc == k,
            Self::Greater => acc > k,
            Self::GreaterEqual => acc >= k,
            Self::AnyBits => acc & k != 0,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Op<T> {
    Read(u32),
    Constant(u32),
    Apply(Alu, u32),
    Jump(u32),
    Test(Compare, u32, u8, u8),
    Return(T),
}

/// Effect of a verified call predicate. Lower effects take precedence when
/// multiple installed restrictions apply. Wire tags belong to this ABI.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    StopGroup = 0x0100,
    StopThread = 0x0101,
    Upcall = 0x0102,
    ReturnError = 0x0103,
    Pass = 0x0104,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub effect: Effect,
    pub data: u16,
}

impl Outcome {
    pub const STOP_GROUP: Self = Self {
        effect: Effect::StopGroup,
        data: 0,
    };
    pub const PASS: Self = Self {
        effect: Effect::Pass,
        data: 0,
    };

    pub const fn to_word(self) -> u32 {
        ((self.effect as u32) << 16) | self.data as u32
    }

    pub const fn from_word(word: u32) -> Option<Self> {
        let effect = match (word >> 16) as u16 {
            0x0100 => Effect::StopGroup,
            0x0101 => Effect::StopThread,
            0x0102 => Effect::Upcall,
            0x0103 => Effect::ReturnError,
            0x0104 => Effect::Pass,
            _ => return None,
        };
        Some(Self {
            effect,
            data: word as u16,
        })
    }

    pub fn errno(self) -> Option<i32> {
        (self.effect == Effect::ReturnError).then_some(i32::from(self.data.min(4095)))
    }
}

/// Canonical bounded predicate wire. The outcome encoder belongs to the
/// consumer of the predicate; the mechanism only sees its verified value.
pub const INSTRUCTION_BYTES: usize = 8;

pub fn encode_instruction<T: Copy>(
    op: Op<T>,
    return_word: impl FnOnce(T) -> u32,
) -> [u8; INSTRUCTION_BYTES] {
    let (tag, yes, no, value) = match op {
        Op::Read(word) => (0, 0, 0, word),
        Op::Constant(k) => (1, 0, 0, k),
        Op::Apply(Alu::Add, k) => (2, 0, 0, k),
        Op::Apply(Alu::Subtract, k) => (3, 0, 0, k),
        Op::Apply(Alu::And, k) => (4, 0, 0, k),
        Op::Apply(Alu::Or, k) => (5, 0, 0, k),
        Op::Apply(Alu::Xor, k) => (6, 0, 0, k),
        Op::Jump(skip) => (7, 0, 0, skip),
        Op::Test(Compare::Equal, k, yes, no) => (8, yes, no, k),
        Op::Test(Compare::Greater, k, yes, no) => (9, yes, no, k),
        Op::Test(Compare::GreaterEqual, k, yes, no) => (10, yes, no, k),
        Op::Test(Compare::AnyBits, k, yes, no) => (11, yes, no, k),
        Op::Return(outcome) => (12, 0, 0, return_word(outcome)),
    };
    let [a, b, c, d] = value.to_le_bytes();
    [tag, 0, yes, no, a, b, c, d]
}

pub fn decode_instruction<T>(
    [tag, reserved, yes, no, a, b, c, d]: [u8; INSTRUCTION_BYTES],
    return_word: impl FnOnce(u32) -> Option<T>,
) -> Option<Op<T>> {
    if reserved != 0 || (!matches!(tag, 8..=11) && (yes != 0 || no != 0)) {
        return None;
    }
    let k = u32::from_le_bytes([a, b, c, d]);
    Some(match tag {
        0 => Op::Read(k),
        1 => Op::Constant(k),
        2 => Op::Apply(Alu::Add, k),
        3 => Op::Apply(Alu::Subtract, k),
        4 => Op::Apply(Alu::And, k),
        5 => Op::Apply(Alu::Or, k),
        6 => Op::Apply(Alu::Xor, k),
        7 => Op::Jump(k),
        8 => Op::Test(Compare::Equal, k, yes, no),
        9 => Op::Test(Compare::Greater, k, yes, no),
        10 => Op::Test(Compare::GreaterEqual, k, yes, no),
        11 => Op::Test(Compare::AnyBits, k, yes, no),
        12 => Op::Return(return_word(k)?),
        _ => return None,
    })
}

/// Caller-owned, immutable normalized code. The outcome type is supplied
/// by the wire decoder, which must reject unsupported outcomes. The ABI
/// library does not allocate; the Kernel installs a private owned buffer.
pub struct Program<T, const WORDS: usize, Code>(Code, PhantomData<T>);

impl<T: Copy, const WORDS: usize, Code: AsRef<[Op<T>]>> Program<T, WORDS, Code> {
    pub fn verify(code: Code, ceiling: usize) -> Option<Self> {
        let ops = code.as_ref();
        let count = ops.len();
        if count == 0 || count > ceiling {
            return None;
        }
        for (pc, &op) in ops.iter().enumerate() {
            let following = count - pc - 1;
            let valid = match op {
                Op::Read(word) => (word as usize) < WORDS && following != 0,
                Op::Jump(skip) => (skip as usize) < following,
                Op::Test(_, _, yes, no) => usize::from(yes.max(no)) < following,
                Op::Return(_) => true,
                _ => following != 0,
            };
            if !valid {
                return None;
            }
        }
        Some(Self(code, PhantomData))
    }

    /// Nonzero for every verified program.
    pub fn instruction_count(&self) -> usize {
        self.0.as_ref().len()
    }

    pub fn run(&self, data: &[u32; WORDS]) -> Option<T> {
        let code = self.0.as_ref();
        let mut acc = 0;
        let mut pc = 0;
        loop {
            let op = *code.get(pc)?;
            pc += 1;
            match op {
                Op::Read(word) => acc = *data.get(word as usize)?,
                Op::Constant(k) => acc = k,
                Op::Apply(alu, k) => acc = alu.apply(acc, k),
                Op::Jump(skip) => pc = pc.checked_add(skip as usize)?,
                Op::Test(cmp, k, yes, no) => {
                    pc = pc.checked_add(usize::from(if cmp.test(acc, k) { yes } else { no }))?;
                }
                Op::Return(value) => return Some(value),
            }
        }
    }

    /// Certificate for *all* possible values of the unknown input words.
    /// For a differing join we keep both continuations. No proof is
    /// returned with inadequate scratch, an unapproved terminal or no
    /// reachable terminal. Callers supply the argument/alias model.
    pub fn proves(
        &self,
        fixed: &[Option<u32>; WORDS],
        scratch: &mut [Observation],
        accepts: impl Fn(T) -> bool,
    ) -> bool {
        use Observation::{Constant, Unknown, Unreachable};
        let code = self.0.as_ref();
        let Some(states) = scratch.get_mut(..code.len()) else {
            return false;
        };
        states.fill(Unreachable);
        let Some(entry) = states.first_mut() else {
            return false;
        };
        *entry = Constant(0);
        let mut saw_return = false;
        for (pc, &op) in code.iter().enumerate() {
            let acc = states[pc];
            if acc == Unreachable {
                continue;
            }
            let mut visit = |delta: usize, value| {
                let next = states.get_mut((pc + 1).checked_add(delta)?)?;
                *next = next.join(value);
                Some(())
            };
            let propagated = match op {
                Op::Read(word) => {
                    let Some(value) = fixed.get(word as usize) else {
                        return false;
                    };
                    visit(0, value.map_or(Unknown, Constant))
                }
                Op::Constant(k) => visit(0, Constant(k)),
                Op::Apply(alu, k) => visit(
                    0,
                    match (alu, k, acc) {
                        (Alu::And, 0, _) => Constant(0),
                        (Alu::Or, u32::MAX, _) => Constant(u32::MAX),
                        (_, _, Constant(v)) => Constant(alu.apply(v, k)),
                        _ => Unknown,
                    },
                ),
                Op::Jump(skip) => visit(skip as usize, acc),
                Op::Test(cmp, k, yes, no) => {
                    let yes = usize::from(yes);
                    let no = usize::from(no);
                    match (cmp, k, acc) {
                        (_, _, Constant(v)) => visit(if cmp.test(v, k) { yes } else { no }, acc),
                        (Compare::AnyBits, 0, _) | (Compare::Greater, u32::MAX, _) => {
                            visit(no, acc)
                        }
                        (Compare::GreaterEqual, 0, _) => visit(yes, acc),
                        _ if yes == no => visit(yes, acc),
                        _ => visit(yes, acc).and_then(|()| visit(no, acc)),
                    }
                }
                Op::Return(value) => {
                    if !accepts(value) {
                        return false;
                    }
                    saw_return = true;
                    Some(())
                }
            };
            if propagated.is_none() {
                return false;
            }
        }
        saw_return
    }
}

/// Reusable scratch, with no role in admission outside a fresh traversal.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    Unreachable,
    Constant(u32),
    Unknown,
}

impl Observation {
    fn join(self, other: Self) -> Self {
        if self == Self::Unreachable {
            other
        } else if self == other {
            self
        } else {
            Self::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differing_inputs_and_incomplete_scratch_do_not_make_a_proof() {
        let ops = [
            Op::Read(0),
            Op::Test(Compare::AnyBits, 1, 0, 1),
            Op::Return(false),
            Op::Return(true),
        ];
        let p = Program::<_, 1, _>::verify(ops, 4).unwrap();
        let mut scratch = [Observation::Unreachable; 4];
        assert!(!p.proves(&[None], &mut scratch, |v| v));
        assert!(!p.proves(&[Some(2)], &mut scratch[..3], |v| v));
        assert!(p.proves(&[Some(2)], &mut scratch, |v| v));
        for i in 0..=31 {
            assert_eq!(p.run(&[i]), Some(i & 1 == 0));
        }
    }

    #[test]
    fn verifier_requires_in_bounds_forward_code_and_a_terminal() {
        let result = |first| {
            let ops = [first, Op::Return(true)];
            Program::<_, 1, _>::verify(ops, 2)
        };
        assert!(result(Op::Test(Compare::Equal, 0, 0, 1)).is_none());
        assert!(result(Op::Read(1)).is_none());
        assert!(result(Op::Jump(u32::MAX)).is_none());
        assert!(Program::<bool, 1, _>::verify([Op::Read(0)], 1).is_none());
        assert!(Program::<bool, 1, _>::verify([Op::Return(true); 3], 2).is_none());
    }
}
