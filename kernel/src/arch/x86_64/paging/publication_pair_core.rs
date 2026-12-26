//! Pure exact-N=2 preflight for x86 page-table-root publication.
//!
//! This core deliberately owns no allocation, lock, or mutation authority.
//! The production adapter projects its guarded state into these scalars, then
//! uses the same all-or-zero ordinal gate exercised by the host negative
//! corpus.

pub(crate) const X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1: usize = 2;

pub(crate) const fn x86_page_table_publication_pair_reverse_ordinals_v1()
-> [usize; X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1] {
    [1, 0]
}

#[derive(Clone, Copy)]
pub(crate) struct X86PageTablePublicationPairPreflightEntryV1 {
    pub(crate) identity_canonical: bool,
    pub(crate) full_pid: u32,
    pub(crate) pid_slot: usize,
    pub(crate) root: u64,
    pub(crate) root_generation: u64,
    pub(crate) token_root: u64,
    pub(crate) token_root_generation: u64,
    pub(crate) claim_slot: usize,
    pub(crate) reserved_claim_slot: usize,
    pub(crate) claim_ptr_exact: bool,
    pub(crate) claim_registered: bool,
    pub(crate) claim_strong_count: usize,
    pub(crate) token_custody_exact: bool,
    pub(crate) resident_root: u64,
    pub(crate) resident_root_generation: u64,
    pub(crate) resident_endpoint_pid: u32,
    pub(crate) resident_endpoint_count: u16,
    pub(crate) writer_bound_exact: bool,
    pub(crate) custody_reserved_exact: bool,
}

pub(crate) fn x86_page_table_publication_pair_preflight_exact_v1(
    entries: [X86PageTablePublicationPairPreflightEntryV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    custody_tail_exact: bool,
) -> bool {
    if !custody_tail_exact
        || entries[0].full_pid == entries[1].full_pid
        || entries[0].pid_slot == entries[1].pid_slot
        || entries[0].root == entries[1].root
        || entries[0].claim_slot == entries[1].claim_slot
    {
        return false;
    }
    entries.iter().all(|entry| {
        entry.identity_canonical
            && entry.full_pid != 0
            && entry.root != 0
            && entry.root_generation != 0
            && entry.token_root == entry.root
            && entry.token_root_generation == entry.root_generation
            && entry.claim_slot == entry.reserved_claim_slot
            && entry.claim_ptr_exact
            && entry.claim_registered
            && entry.claim_strong_count == 2
            && entry.token_custody_exact
            && entry.resident_root == entry.root
            && entry.resident_root_generation == entry.root_generation
            && entry.resident_endpoint_pid == entry.full_pid
            && entry.resident_endpoint_count != 0
            && entry.writer_bound_exact
            && entry.custody_reserved_exact
    })
}

pub(crate) fn for_each_x86_page_table_publication_pair_ordinal_after_preflight_v1(
    entries: [X86PageTablePublicationPairPreflightEntryV1;
        X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1],
    custody_tail_exact: bool,
    mut commit_ordinal: impl FnMut(usize),
) -> bool {
    if !x86_page_table_publication_pair_preflight_exact_v1(entries, custody_tail_exact) {
        return false;
    }
    for ordinal in 0..X86_PAGE_TABLE_PUBLICATION_PAIR_COUNT_V1 {
        commit_ordinal(ordinal);
    }
    true
}
