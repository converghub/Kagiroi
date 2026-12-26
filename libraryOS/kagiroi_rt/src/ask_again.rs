//! Asking again after a refusal that came before any effect.
//!
//! The Kernel does not wait for a lock another core holds, nor for the moment
//! in which the exit of a program closes the resource table. It refuses, having
//! changed nothing, and the caller asks again.

/// How often a refusal is asked again, with a wait that grows to `WAIT_MAX`
/// turns: some milliseconds in all. The table is closed for about one, but the
/// host may stop the core that closed it.
pub(crate) const TRIES: u32 = 256;
const WAIT_MAX: u32 = 4096;

#[derive(Default)]
pub struct Tries(u32);

impl Tries {
    /// Waits a little, and says whether to ask once more.
    pub fn again(&mut self) -> bool {
        if self.0 == TRIES {
            return false;
        }
        for _ in 0..(64 << self.0.min(6)).min(WAIT_MAX) {
            core::hint::spin_loop();
        }
        self.0 += 1;
        true
    }
}

/// The answer of `call`, asked again while it is `-EAGAIN`. Only for calls
/// whose `-EAGAIN` means that nothing was changed.
pub fn while_closed(mut call: impl FnMut() -> isize) -> isize {
    let mut tries = Tries::default();
    loop {
        let status = call();
        if status != -abi::errno::EAGAIN || !tries.again() {
            return status;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_table_is_asked_again_and_every_other_answer_is_final() {
        let mut answers = [-abi::errno::EAGAIN, -abi::errno::EAGAIN, 0].into_iter();
        assert_eq!(while_closed(|| answers.next().unwrap()), 0);
        for last in [0, 7, -abi::errno::EPERM, -abi::errno::EBUSY] {
            let mut asked = 0;
            assert_eq!(
                while_closed(|| {
                    asked += 1;
                    last
                }),
                last
            );
            assert_eq!(asked, 1, "{last}");
        }
    }

    #[test]
    fn a_table_that_never_opens_does_not_hold_the_caller() {
        let mut asked = 0;
        let status = while_closed(|| {
            asked += 1;
            -abi::errno::EAGAIN
        });
        assert_eq!((status, asked), (-abi::errno::EAGAIN, TRIES + 1));
    }
}
