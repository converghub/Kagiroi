//! One actual pair owns foreign observation and current-caller no-fault output.
use super::{current_pid, prefault_user_write_range, read_ttbr0, ttbr_base, untag_user_addr};
use crate::memory::arch::aarch64::{
    EndpointMmioPairMutationBorrowV1, ExactFrameFencePairAuthorityV1,
};
#[path = "query_output_core.rs"]
mod output_core;

#[must_use = "both roots and output must remain pinned through observation/copyout"]
pub(crate) struct PreparedEndpointMmioQueryOutputV1 {
    pair: ExactFrameFencePairAuthorityV1,
    caller: u32,
    target: u32,
    output: output_core::OutputRange,
}
impl PreparedEndpointMmioQueryOutputV1 {
    pub(crate) fn capture(target: u32, output: u64) -> Result<Self, isize> {
        use abi::errno::{EINVAL, EPERM};
        let caller = current_pid().ok_or(-EPERM)?;
        if caller == target || target == 0 {
            return Err(-EPERM);
        }
        let start = untag_user_addr(output);
        // All fault handling finishes before pair/MappingLease/CAP custody.
        prefault_user_write_range(start, output_core::BYTES).map_err(|_| -EINVAL)?;
        let pair = ExactFrameFencePairAuthorityV1::capture([caller, target]).map_err(|e| -e)?;
        let member = pair
            .borrow_endpoint_mmio_member_for_pid(caller)
            .map_err(|e| -e)?;
        let root = member.root();
        if !member.revalidate() || ttbr_base(unsafe { read_ttbr0() }) != root {
            return Err(-EPERM);
        }
        let output = output_core::prepare_output(start, output_core::BYTES, |va| {
            crate::arch::aarch64::paging::observe_user_ram_mapping_for_copy(root, va)
                .map(|(_, p)| p)
        })
        .ok_or(-EINVAL)?;
        Ok(Self {
            pair,
            caller,
            target,
            output,
        })
    }
    fn caller(&self) -> Result<EndpointMmioPairMutationBorrowV1<'_>, ()> {
        let member = self
            .pair
            .borrow_endpoint_mmio_member_for_pid(self.caller)
            .map_err(|_| ())?;
        if current_pid() != Some(self.caller)
            || !member.revalidate()
            || ttbr_base(unsafe { read_ttbr0() }) != member.root()
        {
            return Err(());
        }
        Ok(member)
    }
    pub(crate) fn target(&self) -> Result<EndpointMmioPairMutationBorrowV1<'_>, ()> {
        self.caller()?;
        self.pair
            .borrow_endpoint_mmio_member_for_pid(self.target)
            .map_err(|_| ())
    }
    pub(crate) fn revalidate(&self) -> bool {
        self.target().is_ok()
    }
    pub(crate) fn copy_exact(&self, bytes: &[u8]) -> Result<(), ()> {
        if bytes.len() != self.output.len || !self.revalidate() {
            return Err(());
        }
        let caller = self.caller()?;
        // Borrowed pair already holds execution, one MappingLease and actual
        // contexts. This helper acquires no reader, registry or Proc guard.
        super::output::copy_bytes_to_pinned_user_root(caller.root(), self.output.start, bytes)?;
        self.revalidate().then_some(()).ok_or(())
    }
}
