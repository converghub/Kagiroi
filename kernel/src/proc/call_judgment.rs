//! Exact-address-space custody of one judgment taken at syscall entry.
//! The immutable trap registers are retained by the kernel. The Linux ABI
//! comparison describes which form a user-space adapter is implementing.

pub(crate) use abi::linux_seccomp::{TicketUseV1 as Use, ticketed_linux_call_v1 as ticketed};

/// One admitted call of a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Judged {
    pub(crate) nr: u32,
    pub(crate) args: [u64; 6],
    /// Programs in the chain that judged it.
    pub(crate) programs: usize,
    /// The address space it was judged in.
    pub(crate) root: u64,
}

impl Judged {
    pub(crate) fn covers(&self, programs: usize, root: u64, used: Use) -> bool {
        self.programs == programs
            && self.root == root
            && root != 0
            && used.matches(self.nr, &self.args)
    }
}
