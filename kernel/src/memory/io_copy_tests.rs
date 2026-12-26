use super::io_copy::{IoCopyAdmissionIdentity, IoCopyError, retry_unavailable_copy};

#[test]
fn a_refused_copy_admission_is_waited_out_within_its_bound() {
    let id = IoCopyAdmissionIdentity {
        full_pid: 7,
        root: 0x4000,
        incarnation: 2,
        revision: 3,
    };
    for (refusals, expected) in [(1, Ok(1)), (usize::MAX, Err(-abi::errno::EAGAIN))] {
        let mut attempts = 0;
        let attempt = || {
            attempts += 1;
            if attempts <= refusals {
                return Err(IoCopyError::Unavailable(id));
            }
            Ok(1isize)
        };
        let result = retry_unavailable_copy(8, attempt, |_| Ok(()));
        assert_eq!(result.map_err(IoCopyError::errno), expected);
    }
}
