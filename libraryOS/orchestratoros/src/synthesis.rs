//! Online synthesis of small, closed service graphs.
//!
//! The trusted caller supplies the roles, rights, state widths, directed
//! transfers and a fresh epoch. A proposal has no authority. Only the
//! independent checker can issue an executable layout. No downloaded code,
//! handles, callbacks or user-provided authority enter through a proposal.
//!
//! For each partition P the objective is max_{B in P} sum_{i in B} bytes_i
//! plus sum of bytes on crossing directed edges. In min-plus notation this
//! is a contraction of local feasibility, load and transfer factors. We
//! enumerate exactly (at most Bell(6) = 203). This objective prices one
//! erasure reserve and one round of transfers, not latency or process RSS.
//!
//! Why that reserve? At a known erasure of B, fix all surviving inputs. For
//! independent arbitrary byte strings the missing inputs have 2^(8*w(B))
//! possibilities, where w(B) sums byte widths. The exact-copy tensor across this cut is an identity
//! matrix of that order. Even an integral lift I+2G has odd determinant,
//! so a smaller fixed bond cannot factor it. The same bound follows by
//! counting. The disjoint offsets checked in each B let us attain the bound
//! simultaneously for every B by zero extension and columnwise XOR. The
//! parity, trusted layout and lengths survive. This is not a claim about
//! correlated states, erasure of several groups, or unobserved side effects.
//!
//! Opaque live actors have a different guarantee: move the entire owned
//! value, including hidden state, at a drained boundary. Widths then price
//! the policy only. Only byte payloads passed to Protected get erasure cover.

mod checker;
pub mod continuity;
pub mod machine;
pub mod pipeline;
mod protected;
pub mod repair;
mod search;

pub use checker::{Certified, verify};
pub use protected::Protected;
pub use search::propose;

pub const MAX_ROLES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Role {
    pub bytes: u32,
    /// Effective grants are the union of the requirements in a group.
    pub needs: u32,
    /// Every member must independently allow the entire union.
    pub ceiling: u32,
    /// A bit forbids sharing an owner with that role, in either direction.
    pub separate: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contract<const N: usize> {
    pub epoch: u64,
    pub roles: [Role; N],
    /// Bytes transferred per round. Zero means no transfer cost. This
    /// matrix never authorizes a message or supplies its destination.
    pub traffic: [[u32; N]; N],
}

/// Untrusted data. The canonical owner is the lowest role in each block.
/// Offsets are local to the owner, grants are repeated for each member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal<const N: usize> {
    pub input: Contract<N>,
    pub owners: [u8; N],
    pub offsets: [u32; N],
    pub grants: [u32; N],
    pub parity: u32,
    pub crossing: u64,
}

#[cfg(test)]
mod tests;
