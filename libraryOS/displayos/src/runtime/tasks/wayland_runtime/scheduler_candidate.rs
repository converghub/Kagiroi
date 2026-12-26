//! A current socket-owner process is a runnable participant even without a helper thread.
use abi::proc::ProcStateV1;

pub(crate) fn single_core_socket_owner(
    target_pid: u32,
    peer_pid: u32,
    observed_process: Option<(u32, ProcStateV1)>,
    exact_event_frontier: bool,
) -> Option<(u32, u32)> {
    if !abi::proc::is_dynamic_pid_v1(target_pid)
        || peer_pid != target_pid
        || !exact_event_frontier
        || !observed_process.is_some_and(|(pid, state)| {
            pid == target_pid && matches!(state, ProcStateV1::Running | ProcStateV1::Runnable)
        })
    {
        return None;
    }
    Some((target_pid, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runnable_socket_owner_uses_one_core_without_assuming_sibling_absence() {
        let pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        assert_eq!(
            single_core_socket_owner(pid, pid, Some((pid, ProcStateV1::Runnable)), true),
            Some((pid, 0))
        );
        for state in [ProcStateV1::Unknown, ProcStateV1::Dormant] {
            assert_eq!(
                single_core_socket_owner(pid, pid, Some((pid, state)), true),
                None
            );
        }
        assert_eq!(single_core_socket_owner(pid, pid, None, true), None);
        assert_eq!(
            single_core_socket_owner(
                pid,
                pid + (1 << abi::proc::PID_INDEX_BITS_V1),
                Some((pid, ProcStateV1::Runnable)),
                true
            ),
            None
        );
        assert_eq!(
            single_core_socket_owner(
                pid,
                pid,
                Some((
                    pid + (1 << abi::proc::PID_INDEX_BITS_V1),
                    ProcStateV1::Runnable
                )),
                true
            ),
            None
        );
        assert_eq!(
            single_core_socket_owner(pid, pid, Some((pid, ProcStateV1::Runnable)), false),
            None
        );
        assert_eq!(
            single_core_socket_owner(2, 2, Some((2, ProcStateV1::Running)), true),
            None
        );
    }
}
