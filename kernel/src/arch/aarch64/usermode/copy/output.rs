//! Prepared output copy operations shared with the host adapter regression.

use super::{UserCopyAddressCustodyV1, observe_user_mapping_for_lease, phys_to_virt};

impl UserCopyAddressCustodyV1 {
    pub(super) fn copy_to_user(&self, bytes: &[u8]) -> Result<(), ()> {
        if !self.write || bytes.len() != self.len || !self.revalidate() {
            return Err(());
        }
        copy_bytes_to_pinned_user_root(self.root, self.start, bytes)
    }
}

// Callers retain and revalidate page-table/execution/mapping custody. This
// helper performs no preparation, fault handling or lock acquisition.
pub(super) fn copy_bytes_to_pinned_user_root(
    root: u64,
    start: u64,
    bytes: &[u8],
) -> Result<(), ()> {
    let mut copied = 0usize;
    while copied < bytes.len() {
        let uva = start.checked_add(copied as u64).ok_or(())?;
        let (pa, permissions) = observe_user_mapping_for_lease(root, uva).ok_or(())?;
        if permissions & abi::mapping_lease::MAPPING_LEASE_PERM_WRITE == 0 {
            return Err(());
        }
        let page_offset = (uva & 0xfff) as usize;
        let chunk = core::cmp::min(bytes.len() - copied, 0x1000usize - page_offset);
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr().add(copied), phys_to_virt(pa), chunk);
        }
        copied = copied.checked_add(chunk).ok_or(())?;
    }
    Ok(())
}

/// Exact writable user output prepared before any RES/CapTable staging.
#[must_use = "prepared user output must remain live until copyout completes"]
pub(crate) struct PreparedUserWriteV1(pub(super) UserCopyAddressCustodyV1);

impl PreparedUserWriteV1 {
    pub(crate) fn copy_exact(&self, bytes: &[u8]) -> Result<(), ()> {
        self.0.copy_to_user(bytes)
    }

    /// Copy a nonempty prefix of the range prepared before a destructive read.
    /// Narrowing consumes this handle while retaining the original address
    /// identity, page-table pins and exclusion guards through the copy pass.
    pub(crate) fn copy_prefix(mut self, bytes: &[u8]) -> Result<(), ()> {
        if bytes.is_empty() || bytes.len() > self.0.len {
            return Err(());
        }
        self.0.len = bytes.len();
        self.0.copy_to_user(bytes)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// One no-fault, exact-mapping commit unit suitable for callers that hold
    /// their own expiry linearization custody. A page-sized ceiling keeps the
    /// non-preemptible commit interval bounded.
    pub(crate) fn copy_exact_bounded(&self, bytes: &[u8]) -> Result<(), ()> {
        if bytes.is_empty() || bytes.len() > 0x1000 {
            return Err(());
        }
        self.0.copy_to_user(bytes)
    }
}
