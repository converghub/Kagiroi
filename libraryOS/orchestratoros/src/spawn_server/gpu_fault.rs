//! Data-only classification of the creator's fresh, actual Kernel OBSERVE.
use abi::iommu_probe as kernel;
use sha2::{Digest, Sha256};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FaultPoll {
    Pending,
    Observed,
    Invalidated,
}
pub(super) fn classify(expected: &kernel::Observation, actual: &kernel::Observation) -> FaultPoll {
    let same = expected.canonical()
        && expected.phase == kernel::ARMED
        && expected.window_state == kernel::WINDOW_EMPTY
        && expected.expected_count > 0
        && actual.canonical()
        && actual.phase == kernel::ARMED
        && expected.nonce == actual.nonce
        && expected.target_pid == actual.target_pid
        && expected.backend_incarnation != 0
        && expected.backend_incarnation == actual.backend_incarnation
        && expected.projection_generation != 0
        && expected.projection_generation == actual.projection_generation
        && expected.endpoint == actual.endpoint
        && expected.guard_iova != 0
        && expected.guard_iova == actual.guard_iova
        && expected.expected_terminal_ordinal == actual.expected_terminal_ordinal
        && expected.expected_count == actual.expected_count
        && expected.first_ordinal == actual.first_ordinal
        && actual.expected_terminal_ordinal > 0
        && actual.expected_terminal_ordinal <= 32;
    if !same {
        return FaultPoll::Invalidated;
    }
    if actual.window_state == kernel::WINDOW_EMPTY {
        return if actual.actual_ordinal == 0
            && actual.actual_head == 0
            && actual.fault_reason == 0
            && actual.fault_flags == 0
            && actual.address_valid == 0
            && actual.actual_address == 0
            && actual.raw_fault == [0; 24]
            && actual.fault_digest == [0; 32]
        {
            FaultPoll::Pending
        } else {
            FaultPoll::Invalidated
        };
    }
    let raw = actual.raw_fault;
    let flags = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    if !matches!(
        actual.window_state,
        kernel::WINDOW_PARTIAL | kernel::WINDOW_PREFIX_COMPLETE
    ) || actual.actual_head >= 32
        || actual.fault_reason != 2
        || actual.address_valid != 1
        || actual.actual_address != expected.guard_iova
        || actual.fault_flags != flags
        || flags & (1 << 8) == 0
        || raw[0] != 2
        || raw[1..4] != [0; 3]
        || u32::from_le_bytes(raw[8..12].try_into().unwrap()) != expected.endpoint
        || u64::from_le_bytes(raw[16..24].try_into().unwrap()) != expected.guard_iova
        || actual.fault_digest != <[u8; 32]>::from(Sha256::digest(raw))
    {
        return FaultPoll::Invalidated;
    }
    if actual.window_state == kernel::WINDOW_PREFIX_COMPLETE {
        FaultPoll::Observed
    } else {
        FaultPoll::Pending
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_fault_classification_preserves_address_only_flags_and_actual_head_and_rejects_corruption()
     {
        let expected = kernel::Observation {
            version: kernel::VERSION,
            size: 176,
            flags: 7,
            phase: kernel::ARMED,
            window_state: kernel::WINDOW_EMPTY,
            nonce: 1,
            backend_incarnation: 2,
            projection_generation: 3,
            guard_iova: 0x40001000,
            endpoint: 24,
            target_pid: 0x1007,
            expected_terminal_ordinal: 4,
            first_ordinal: 3,
            expected_count: 2,
            ..kernel::Observation::default()
        };
        assert_eq!(classify(&expected, &expected), FaultPoll::Pending);
        let mut v = expected;
        v.window_state = kernel::WINDOW_PREFIX_COMPLETE;
        v.actual_ordinal = 4;
        v.prefix_count = 2;
        v.last_record_present = 1;
        v.actual_head = 7;
        v.fault_reason = 2;
        v.fault_flags = 1 << 8;
        v.address_valid = 1;
        v.actual_address = v.guard_iova;
        v.raw_fault[0] = 2;
        v.raw_fault[4..8].copy_from_slice(&v.fault_flags.to_le_bytes());
        v.raw_fault[8..12].copy_from_slice(&v.endpoint.to_le_bytes());
        v.raw_fault[16..24].copy_from_slice(&v.actual_address.to_le_bytes());
        v.fault_digest = Sha256::digest(v.raw_fault).into();
        assert_eq!(
            classify(&expected, &v),
            FaultPoll::Observed,
            "head need not ordinal-1, WRITE bit not required"
        );
        for mutation in 0..11 {
            let mut b = v;
            match mutation {
                0 => b.nonce += 1,
                1 => b.backend_incarnation += 1,
                2 => b.projection_generation += 1,
                3 => b.guard_iova += 4096,
                4 => b.actual_ordinal += 1,
                5 => b.actual_head = 32,
                6 => b.fault_reason = 1,
                7 => b.fault_digest[0] ^= 1,
                8 => b.raw_fault[8] ^= 1,
                9 => b.address_valid = 0,
                _ => b.target_pid += 1,
            }
            assert_eq!(
                classify(&expected, &b),
                FaultPoll::Invalidated,
                "mutation {mutation}"
            );
        }
        let mut bad = expected;
        bad.raw_fault[0] = 1;
        assert_eq!(classify(&expected, &bad), FaultPoll::Invalidated);
    }
}
