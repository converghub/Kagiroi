//! Verification and monotone publication of call restrictions.
extern crate alloc;

use abi::call_filter::{self, Observation, Op};
use alloc::{sync::Arc, vec::Vec};

pub(crate) struct VerifiedProgram<A, const WORDS: usize>(
    call_filter::Program<A, WORDS, Vec<Op<A>>>,
);

impl<A: Copy, const WORDS: usize> VerifiedProgram<A, WORDS> {
    pub(crate) fn decode(
        raw: &[u8],
        max_insns: usize,
        decode_action: impl Fn(u32) -> Option<A>,
    ) -> Option<Self> {
        let (chunks, tail) = raw.as_chunks::<{ call_filter::INSTRUCTION_BYTES }>();
        if !tail.is_empty() || !(1..=max_insns).contains(&chunks.len()) {
            return None;
        }
        let mut words = Vec::new();
        words.try_reserve_exact(chunks.len()).ok()?;
        for &chunk in chunks {
            words.push(call_filter::decode_instruction(chunk, &decode_action)?);
        }
        Some(Self(call_filter::Program::verify(words, max_insns)?))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.instruction_count()
    }

    pub(crate) fn run(&self, data: &[u32; WORDS]) -> Option<A> {
        self.0.run(data)
    }

    pub(crate) fn proves(
        &self,
        fixed: &[Option<u32>; WORDS],
        scratch: &mut [Observation],
        accepts: impl Fn(A) -> bool,
    ) -> bool {
        self.0.proves(fixed, scratch, accepts)
    }
}

pub(crate) fn analysis_scratch(len: usize, ceiling: usize) -> Option<Vec<Observation>> {
    if len > ceiling {
        return None;
    }
    let mut scratch = Vec::new();
    scratch.try_reserve_exact(len).ok()?;
    scratch.resize(len, Observation::Unreachable);
    Some(scratch)
}

/// Immutable shared programs survive inheritance. Two independent installs
/// of the same bytes must remain different ancestors.
pub(crate) struct Chain<P>(Option<Arc<Vec<Arc<P>>>>);

impl<P> Clone for Chain<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P> Default for Chain<P> {
    fn default() -> Self {
        Self(None)
    }
}

#[derive(Debug)]
pub(crate) struct ChainFull;

impl<P> Chain<P> {
    /// Most restrictive installed effect wins. Among equal restrictions, the
    /// last installed program supplies the data.
    pub(crate) fn evaluate(
        &self,
        mut run: impl FnMut(&P) -> abi::call_filter::Outcome,
    ) -> abi::call_filter::Outcome {
        let mut result = abi::call_filter::Outcome::PASS;
        for program in self.iter().rev() {
            let outcome = run(program);
            if outcome.effect < result.effect {
                result = outcome;
            }
        }
        result
    }

    fn programs(&self) -> &[Arc<P>] {
        self.0.as_deref().map_or(&[], Vec::as_slice)
    }

    pub(crate) fn len(&self) -> usize {
        self.programs().len()
    }

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &P> {
        self.programs().iter().map(Arc::as_ref)
    }

    pub(crate) fn path_cost(
        &self,
        cost: impl Fn(&P) -> usize,
        earlier_program_overhead: usize,
    ) -> Option<usize> {
        self.iter().enumerate().try_fold(0usize, |total, (i, p)| {
            total.checked_add(cost(p))?.checked_add(if i == 0 {
                0
            } else {
                earlier_program_overhead
            })
        })
    }

    pub(crate) fn append(
        &self,
        program: P,
        cost: impl Fn(&P) -> usize,
        earlier_program_overhead: usize,
        ceiling: usize,
    ) -> Result<Self, ChainFull> {
        let old = self.programs();
        let next = self
            .path_cost(&cost, earlier_program_overhead)
            .and_then(|total| total.checked_add(cost(&program)))
            .and_then(|total| {
                total.checked_add(if old.is_empty() {
                    0
                } else {
                    earlier_program_overhead
                })
            });
        if !next.is_some_and(|cost| cost <= ceiling) {
            return Err(ChainFull);
        }
        let mut stack = Vec::new();
        stack
            .try_reserve_exact(old.len() + 1)
            .map_err(|_| ChainFull)?;
        stack.extend_from_slice(old);
        stack.push(Arc::new(program));
        Ok(Self(Some(Arc::new(stack))))
    }

    /// An append always creates a new immutable stack. A matching length
    /// or identical instructions do not identify the same installation.
    pub(crate) fn same_installation(&self, other: &Self) -> bool {
        matches!((&self.0, &other.0), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
    }

    pub(crate) fn is_ancestor_of(&self, other: &Self) -> bool {
        let own = self.programs();
        let incoming = other.programs();
        own.len() <= incoming.len() && own.iter().zip(incoming).all(|(a, b)| Arc::ptr_eq(a, b))
    }
}
