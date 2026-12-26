pub(crate) const X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1: usize = 2;

#[derive(Clone, Copy)]
pub(crate) struct X86RuntimeGenerationPairPreflightEntryV1 {
    pub(crate) ordinal: usize,
    pub(crate) slot_index: usize,
    pub(crate) full_pid: u32,
    pub(crate) root: u64,
    pub(crate) pid_slot: usize,
    pub(crate) identity_canonical: bool,
    pub(crate) identity_ordinal_exact: bool,
    pub(crate) slot_reserved_exact: bool,
    pub(crate) custody_identity_exact: bool,
    pub(crate) custody_hidden_exact: bool,
    pub(crate) peer_identity_exact: bool,
    pub(crate) shared_pointer_exact: bool,
    pub(crate) participant_count: usize,
}

pub(crate) fn x86_runtime_generation_pair_preflight_is_exact_v1(
    entries: &[X86RuntimeGenerationPairPreflightEntryV1;
         X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slot_base: usize,
    slots_len: usize,
    capacity_limit: usize,
    shared_owner_count: usize,
) -> bool {
    let Some(expected_len) = slot_base.checked_add(X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1)
    else {
        return false;
    };
    expected_len == slots_len
        && expected_len <= capacity_limit
        && shared_owner_count == X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 + 1
        && entries[0].full_pid != entries[1].full_pid
        && entries[0].root != entries[1].root
        && entries[0].pid_slot != entries[1].pid_slot
        && entries.iter().enumerate().all(|(ordinal, entry)| {
            entry.ordinal == ordinal
                && entry.slot_index == slot_base + ordinal
                && entry.full_pid != 0
                && entry.root != 0
                && entry.identity_canonical
                && entry.identity_ordinal_exact
                && entry.slot_reserved_exact
                && entry.custody_identity_exact
                && entry.custody_hidden_exact
                && entry.peer_identity_exact
                && entry.shared_pointer_exact
                && entry.participant_count == X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1
        })
}

pub(crate) fn for_each_x86_runtime_generation_pair_ordinal_after_preflight_v1(
    entries: &[X86RuntimeGenerationPairPreflightEntryV1;
         X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    slot_base: usize,
    slots_len: usize,
    capacity_limit: usize,
    shared_owner_count: usize,
    mut apply: impl FnMut(usize),
) -> bool {
    if !x86_runtime_generation_pair_preflight_is_exact_v1(
        entries,
        slot_base,
        slots_len,
        capacity_limit,
        shared_owner_count,
    ) {
        return false;
    }
    for ordinal in 0..X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 {
        apply(ordinal);
    }
    true
}

/// Pure host-runnable snapshot for one member of an exact-two ProcSlot stage.
///
/// Every field is observed before the architecture adapter performs the first
/// slot mutation. The helper below rejects the whole pair before invoking its
/// callback when either participant is stale, reordered, or non-canonical.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct X86ProcSlotPairPreflightEntryV1 {
    pub(crate) ordinal: usize,
    pub(crate) slot_index: usize,
    pub(crate) decoded_slot_index: usize,
    pub(crate) decoded_generation: u16,
    pub(crate) full_pid: u32,
    pub(crate) root: u64,
    pub(crate) identity_canonical: bool,
    pub(crate) reserved_slot_index: bool,
    pub(crate) slot_reservation_inactive: bool,
    pub(crate) slot_generation_zero: bool,
    pub(crate) slot_entry_root_zero: bool,
    pub(crate) slot_identity_empty: bool,
    pub(crate) entry_root_zero: bool,
    pub(crate) entry_creation_phase_exact: bool,
}

pub(crate) fn x86_proc_slot_pair_preflight_is_exact_v1(
    entries: &[X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
) -> bool {
    entries[0].full_pid != entries[1].full_pid
        && entries[0].root != entries[1].root
        && entries[0].slot_index != entries[1].slot_index
        && entries.iter().enumerate().all(|(ordinal, entry)| {
            entry.ordinal == ordinal
                && entry.slot_index == entry.decoded_slot_index
                && entry.decoded_generation == 0
                && entry.full_pid != 0
                && entry.root != 0
                && entry.identity_canonical
                && entry.reserved_slot_index
                && entry.slot_reservation_inactive
                && entry.slot_generation_zero
                && entry.slot_entry_root_zero
                && entry.slot_identity_empty
                && entry.entry_root_zero
                && entry.entry_creation_phase_exact
        })
}

pub(crate) fn for_each_x86_proc_slot_pair_ordinal_after_preflight_v1(
    entries: &[X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1],
    mut apply: impl FnMut(usize),
) -> bool {
    if !x86_proc_slot_pair_preflight_is_exact_v1(entries) {
        return false;
    }
    for ordinal in 0..X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1 {
        apply(ordinal);
    }
    true
}

pub(crate) const fn x86_runtime_generation_pair_reverse_ordinals_v1()
-> [usize; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] {
    [1, 0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn exact_entries()
    -> [X86RuntimeGenerationPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1]
    {
        [
            X86RuntimeGenerationPairPreflightEntryV1 {
                ordinal: 0,
                slot_index: 7,
                full_pid: 0x0101,
                root: 0x1000,
                pid_slot: 1,
                identity_canonical: true,
                identity_ordinal_exact: true,
                slot_reserved_exact: true,
                custody_identity_exact: true,
                custody_hidden_exact: true,
                peer_identity_exact: true,
                shared_pointer_exact: true,
                participant_count: 2,
            },
            X86RuntimeGenerationPairPreflightEntryV1 {
                ordinal: 1,
                slot_index: 8,
                full_pid: 0x0102,
                root: 0x2000,
                pid_slot: 2,
                identity_canonical: true,
                identity_ordinal_exact: true,
                slot_reserved_exact: true,
                custody_identity_exact: true,
                custody_hidden_exact: true,
                peer_identity_exact: true,
                shared_pointer_exact: true,
                participant_count: 2,
            },
        ]
    }

    fn exact_proc_slot_entries()
    -> [X86ProcSlotPairPreflightEntryV1; X86_RUNTIME_GENERATION_CUSTODY_PAIR_COUNT_V1] {
        [
            X86ProcSlotPairPreflightEntryV1 {
                ordinal: 0,
                slot_index: 0,
                decoded_slot_index: 0,
                decoded_generation: 0,
                full_pid: 0x0100,
                root: 0x3000,
                identity_canonical: true,
                reserved_slot_index: true,
                slot_reservation_inactive: true,
                slot_generation_zero: true,
                slot_entry_root_zero: true,
                slot_identity_empty: true,
                entry_root_zero: true,
                entry_creation_phase_exact: true,
            },
            X86ProcSlotPairPreflightEntryV1 {
                ordinal: 1,
                slot_index: 1,
                decoded_slot_index: 1,
                decoded_generation: 0,
                full_pid: 0x0101,
                root: 0x4000,
                identity_canonical: true,
                reserved_slot_index: true,
                slot_reservation_inactive: true,
                slot_generation_zero: true,
                slot_entry_root_zero: true,
                slot_identity_empty: true,
                entry_root_zero: true,
                entry_creation_phase_exact: true,
            },
        ]
    }

    #[test]
    fn participant_two_corruption_is_callback_zero() {
        let baseline = exact_entries();
        let mut callback_count = 0usize;
        assert!(
            for_each_x86_runtime_generation_pair_ordinal_after_preflight_v1(
                &baseline,
                7,
                9,
                64,
                3,
                |_| callback_count += 1,
            )
        );
        assert_eq!(callback_count, 2);

        for case in 0..14 {
            let mut entries = baseline;
            let owner_count = match case {
                0 => {
                    entries[1].ordinal = 0;
                    3
                }
                1 => {
                    entries.swap(0, 1);
                    3
                }
                2 => {
                    entries[1].full_pid = entries[0].full_pid;
                    3
                }
                3 => {
                    entries[1].root = entries[0].root;
                    3
                }
                4 => {
                    entries[1].pid_slot = entries[0].pid_slot;
                    3
                }
                5 => {
                    entries[1].identity_canonical = false;
                    3
                }
                6 => {
                    entries[1].identity_ordinal_exact = false;
                    3
                }
                7 => {
                    entries[1].slot_reserved_exact = false;
                    3
                }
                8 => {
                    entries[1].custody_identity_exact = false;
                    3
                }
                9 => {
                    entries[1].custody_hidden_exact = false;
                    3
                }
                10 => {
                    entries[1].peer_identity_exact = false;
                    3
                }
                11 => {
                    entries[1].shared_pointer_exact = false;
                    3
                }
                12 => {
                    entries[1].participant_count = 1;
                    3
                }
                13 => 2,
                _ => unreachable!(),
            };
            let mut callback_count = 0usize;
            assert!(
                !for_each_x86_runtime_generation_pair_ordinal_after_preflight_v1(
                    &entries,
                    7,
                    9,
                    64,
                    owner_count,
                    |_| callback_count += 1,
                ),
                "corruption case {case} must reject"
            );
            assert_eq!(callback_count, 0, "corruption case {case} mutated state");
        }
    }

    #[test]
    fn tail_capacity_and_reverse_order_are_exact() {
        let entries = exact_entries();
        for (slot_base, slots_len, capacity) in [(6, 9, 64), (7, 8, 64), (7, 9, 8)] {
            let mut callback_count = 0usize;
            assert!(
                !for_each_x86_runtime_generation_pair_ordinal_after_preflight_v1(
                    &entries,
                    slot_base,
                    slots_len,
                    capacity,
                    3,
                    |_| callback_count += 1,
                )
            );
            assert_eq!(callback_count, 0);
        }
        assert_eq!(x86_runtime_generation_pair_reverse_ordinals_v1(), [1, 0]);
    }

    #[test]
    fn proc_slot_participant_corruption_is_callback_zero() {
        let baseline = exact_proc_slot_entries();
        let mut callback_ordinals = Vec::new();
        assert!(for_each_x86_proc_slot_pair_ordinal_after_preflight_v1(
            &baseline,
            |ordinal| callback_ordinals.push(ordinal),
        ));
        assert_eq!(callback_ordinals, [0, 1]);

        for case in 0..17 {
            let mut entries = baseline;
            match case {
                0 => entries[1].ordinal = 0,
                1 => entries.swap(0, 1),
                2 => entries[1].full_pid = entries[0].full_pid,
                3 => entries[1].root = entries[0].root,
                4 => entries[1].slot_index = entries[0].slot_index,
                5 => entries[1].decoded_slot_index = 0,
                6 => entries[1].decoded_generation = 1,
                7 => entries[1].identity_canonical = false,
                8 => entries[1].reserved_slot_index = false,
                9 => entries[1].slot_reservation_inactive = false,
                10 => entries[1].slot_generation_zero = false,
                11 => entries[1].slot_entry_root_zero = false,
                12 => entries[1].slot_identity_empty = false,
                13 => entries[1].entry_root_zero = false,
                14 => entries[1].entry_creation_phase_exact = false,
                15 => entries[1].full_pid = 0,
                16 => entries[1].root = 0,
                _ => unreachable!(),
            }
            let mut callback_count = 0usize;
            assert!(
                !for_each_x86_proc_slot_pair_ordinal_after_preflight_v1(&entries, |_| {
                    callback_count += 1
                },),
                "ProcSlot corruption case {case} must reject"
            );
            assert_eq!(
                callback_count, 0,
                "ProcSlot corruption case {case} mutated state"
            );
        }
    }
}
