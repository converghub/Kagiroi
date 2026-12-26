//! Verified call chains and cached intersections of unconditional proofs.
use super::call_filter::{self as protected, ChainFull, VerifiedProgram, analysis_scratch};
use abi::call_filter::{Effect, Observation, Outcome};
use abi::compat_connection as ring;
use abi::linux_seccomp::{DATA_WORDS, MAX_INSNS, observation};

// Ring admission uses only nonzero operations. Proof zero covers image
// replacement, with a separate budget even for the longest allowed input.
const IMAGE_PROOF: u64 = 0;

pub(crate) const MAX_PATH: usize = 32768;
// One forward pass per alias. Keep an upper bound if the wire table grows.
const PATH_PROGRAM_OVERHEAD: usize = 4;

pub(crate) struct Program<const WORDS: usize> {
    predicate: VerifiedProgram<Outcome, WORDS>,
    proofs: u32,
}

impl Program<DATA_WORDS> {
    /// Installation and the cached proofs share the one verified program.
    /// Only the execution owner chooses the proof table and work budget.
    pub(crate) fn decode(raw: &[u8]) -> Option<Self> {
        let predicate = VerifiedProgram::decode(raw, MAX_INSNS, Outcome::from_word)?;
        let mut remaining = 14 * MAX_INSNS;
        let mut program = Self {
            predicate,
            proofs: 0,
        };
        let Some(mut scratch) = analysis_scratch(program.len(), MAX_INSNS) else {
            return Some(program);
        };
        for operation in 0..ring::OPS_V1.min(u32::BITS as usize) {
            let candidates: &[u32] = if operation as u64 == IMAGE_PROOF {
                &[abi::image_replacement::NR_EXECVE_V1 as u32]
            } else {
                ring::filtered_linux_aliases_v1(operation as u64)
            };
            if candidates.is_empty() {
                continue;
            }
            if operation as u64 != IMAGE_PROOF {
                let Some(next) =
                    remaining.checked_sub(candidates.len().saturating_mul(program.len()))
                else {
                    break;
                };
                remaining = next;
            }
            if candidates
                .iter()
                .all(|&nr| program.proves(&observation(nr), &mut scratch))
            {
                program.proofs |= 1 << operation;
            }
        }
        Some(program)
    }
}

impl<const WORDS: usize> Program<WORDS> {
    pub(crate) fn len(&self) -> usize {
        self.predicate.len()
    }

    pub(crate) fn action(&self, data: &[u32; WORDS]) -> Outcome {
        self.predicate.run(data).unwrap_or(Outcome::STOP_GROUP)
    }

    fn proves(&self, fixed: &[Option<u32>; WORDS], scratch: &mut [Observation]) -> bool {
        self.predicate
            .proves(fixed, scratch, |action| action.effect == Effect::Pass)
    }
}

/// Each published append can only remove an unconditional grant.
#[derive(Clone)]
pub(crate) struct Chain<const WORDS: usize> {
    stack: protected::Chain<Program<WORDS>>,
    proofs: u32,
}

impl<const WORDS: usize> Default for Chain<WORDS> {
    fn default() -> Self {
        Self {
            stack: protected::Chain::default(),
            proofs: 0,
        }
    }
}

impl<const WORDS: usize> Chain<WORDS> {
    pub(crate) fn installed(&self) -> bool {
        self.stack.len() != 0
    }

    pub(crate) fn programs_len(&self) -> usize {
        self.stack.len()
    }

    pub(crate) fn append(&self, program: Program<WORDS>) -> Result<Self, ChainFull> {
        let proofs = if self.installed() {
            self.proofs & program.proofs
        } else {
            program.proofs
        };
        Ok(Self {
            stack: self
                .stack
                .append(program, Program::len, PATH_PROGRAM_OVERHEAD, MAX_PATH)?,
            proofs,
        })
    }

    pub(crate) fn same_installation(&self, other: &Self) -> bool {
        self.stack.same_installation(&other.stack)
    }

    pub(crate) fn is_ancestor_of(&self, other: &Self) -> bool {
        self.stack.is_ancestor_of(&other.stack)
    }

    pub(crate) fn proves_image_replacement(&self) -> bool {
        self.proves_operation(IMAGE_PROOF)
    }

    pub(crate) fn proves_operation(&self, operation: u64) -> bool {
        operation < u64::from(u32::BITS) && self.proofs & (1 << operation) != 0
    }

    #[cfg(test)]
    pub(crate) fn proves(
        &self,
        fixed: &[Option<u32>; WORDS],
        max_instructions: usize,
        work_limit: usize,
    ) -> bool {
        if !self.installed() {
            return false;
        }
        let budget = work_limit.min(MAX_PATH);
        if !self
            .stack
            .path_cost(Program::len, PATH_PROGRAM_OVERHEAD)
            .is_some_and(|cost| cost <= budget)
        {
            return false;
        }
        let ceiling = self.stack.iter().map(Program::len).max().unwrap_or(0);
        let Some(mut states) = analysis_scratch(ceiling, max_instructions) else {
            return false;
        };
        self.stack
            .iter()
            .all(|program| program.proves(fixed, &mut states))
    }

    pub(crate) fn action(&self, data: &[u32; WORDS]) -> Outcome {
        self.stack.evaluate(|program| program.action(data))
    }
}
