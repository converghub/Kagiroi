//! Geometry shared by AArch64 address creation, ownership and teardown.

// An aligned first slot allows a 32 GiB private reservation without a
// transient 64 GiB allocation or changing any shared device projection.
pub const FIRST_PRIVATE_SLOT: usize = if cfg!(feature = "aarch64-wide-private-mmap") {
    WIDE_FIRST_PRIVATE_SLOT
} else {
    STANDARD_FIRST_PRIVATE_SLOT
};
// Both layouts, for a personality built without the feature that learns
// which one the Kernel uses (the Linux libOS, stage B3).
pub const STANDARD_FIRST_PRIVATE_SLOT: usize = 14;
pub const WIDE_FIRST_PRIVATE_SLOT: usize = 32;
// The supported 8 GiB build VM can reserve virtual memory beyond its RAM.
// Each slot adds one 4 KiB L2 per address space. L3 backing has its own bound.
pub const STANDARD_PRIVATE_SLOTS: usize = 16;
// Three independent allocators may each keep a 32 GiB arena and a
// 16 GiB metadata reservation. A naturally aligned allocation can require
// a temporary double-sized span, even when the final arena fits. Leave
// the terminal guard outside six full spans. These are page tables, not
// data pages. The standard layout and the other L1 slots stay unchanged.
pub const WIDE_PRIVATE_SLOTS: usize = 6 * 32 + 1;
pub const PRIVATE_SLOTS: usize = if cfg!(feature = "aarch64-wide-private-mmap") {
    WIDE_PRIVATE_SLOTS
} else {
    STANDARD_PRIVATE_SLOTS
};
pub const PRIVATE_END_SLOT: usize = FIRST_PRIVATE_SLOT + PRIVATE_SLOTS;
pub const SLOT_BYTES: u64 = 1 << 30;
pub const L2_CONTEXT_PAGES: usize = 3 + PRIVATE_SLOTS;
pub const STRUCTURAL_PAGES: usize = 8 + PRIVATE_SLOTS;

const _: () = assert!(PRIVATE_END_SLOT <= 512);

pub type PrivateL2 = [u64; PRIVATE_SLOTS];
pub type L2Context = [u64; L2_CONTEXT_PAGES];

pub const fn l2_context(low: u64, high12: u64, high13: u64, private: PrivateL2) -> L2Context {
    let mut words = [0; L2_CONTEXT_PAGES];
    words[0] = low;
    words[1] = high12;
    words[2] = high13;
    let mut i = 0;
    while i < PRIVATE_SLOTS {
        words[3 + i] = private[i];
        i += 1;
    }
    words
}
