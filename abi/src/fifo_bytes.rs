//! Value-only byte FIFO helpers. They do not manage a queue's storage or lifecycle.

/// Select the ordered prefix admitted by the caller's already-computed free space.
/// `indivisible` is the caller's existing whole-write decision, not a policy
/// selected here. No space, or an indivisible write that does not fit, returns
/// `None`. A caller may deal with an empty input separately.
#[inline]
pub fn write_prefix(input: &[u8], free: usize, indivisible: bool) -> Option<&[u8]> {
    if free == 0 || (indivisible && free < input.len()) {
        return None;
    }
    Some(&input[..core::cmp::min(free, input.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_ordered_prefix_at_each_existing_pipe_capacity() {
        let input: [u8; 73] = core::array::from_fn(|i| ((i * 19) % 251) as u8);
        // Kernel and ordinary local ring have different available capacities.
        // The helper never makes them equal.
        for capacity in [64 * 1024, 128 * 1024 - 1] {
            assert_eq!(
                write_prefix(&input, capacity, false),
                Some(input.as_slice())
            );
            assert_eq!(write_prefix(&input, capacity, true), Some(input.as_slice()));
            let free = capacity - (capacity - 17);
            assert_eq!(write_prefix(&input, free, false), Some(&input[..17]));
            assert_eq!(write_prefix(&input, free, true), None);
        }
    }
}
