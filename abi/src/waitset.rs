use bitflags::bitflags;

bitflags! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct WaitSetFlags: u64 {
        const NONE = 0;
        const IRQ_KBD = 1 << 0;
        const IPC_STOR = 1 << 1;
        const TIMER0 = 1 << 2;
        const IRQ_MOUSE = 1 << 3;
        const LEASE = 1 << 4;
        const IRQ_OTHER = 1 << 5;
        const RECLAIM = 1 << 6;
        const FUTEX = 1 << 7;
        const EVENTFD = 1 << 8;
        const EXECUTION_LIFECYCLE = 1 << 9;
        const PROC_EXIT = 1 << 10;
        /// A signal with a handler was queued for the thread (stage B2).
        const SIGNAL = 1 << 12;
        const CANCEL = 1u64 << 63;
    }
}

pub const WAITSET_NONE: u64 = WaitSetFlags::NONE.bits();
pub const WAITSET_IRQ_KBD: u64 = WaitSetFlags::IRQ_KBD.bits();
pub const WAITSET_IPC_STOR: u64 = WaitSetFlags::IPC_STOR.bits();
pub const WAITSET_TIMER0: u64 = WaitSetFlags::TIMER0.bits();
pub const WAITSET_IRQ_MOUSE: u64 = WaitSetFlags::IRQ_MOUSE.bits();
pub const WAITSET_LEASE: u64 = WaitSetFlags::LEASE.bits();
pub const WAITSET_IRQ_OTHER: u64 = WaitSetFlags::IRQ_OTHER.bits();
pub const WAITSET_RECLAIM: u64 = WaitSetFlags::RECLAIM.bits();
pub const WAITSET_FUTEX: u64 = WaitSetFlags::FUTEX.bits();
pub const WAITSET_EVENTFD: u64 = WaitSetFlags::EVENTFD.bits();
pub const WAITSET_EXECUTION_LIFECYCLE: u64 = WaitSetFlags::EXECUTION_LIFECYCLE.bits();
pub const WAITSET_PROC_EXIT: u64 = WaitSetFlags::PROC_EXIT.bits();
pub const WAITSET_SIGNAL: u64 = WaitSetFlags::SIGNAL.bits();
pub const WAITSET_CANCEL: u64 = WaitSetFlags::CANCEL.bits();

pub fn exit_subscriptions_supported_v1(raw: isize, bytes: &[u8; 32]) -> bool {
    use crate::version::*;
    if raw != 0 {
        return false;
    }
    let word = |at| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let convention = match bytes[10] {
        EXO_ABI_ARCH_AARCH64 => EXO_ABI_CALLCONV_AAPCS64,
        EXO_ABI_ARCH_X86_64 => EXO_ABI_CALLCONV_SYSV64,
        _ => return false,
    };
    let features = u64::from_le_bytes(bytes[24..].try_into().unwrap());
    u32::from_le_bytes(bytes[..4].try_into().unwrap()) == EXO_ABI_MAGIC
        && word(4) == EXO_ABI_MAJOR
        && word(8) as usize == bytes.len()
        && bytes[11] == EXO_ABI_ENDIAN_LE
        && bytes[12] == EXO_ABI_PTR_WIDTH_64
        && bytes[13] == convention
        && word(14) == 1
        && word(16) == 0
        && bytes[20..24] == [0; 4]
        && features & EXO_ABI_FEATURE_EXIT_SUBSCRIPTIONS_V1 != 0
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExitWaitReplyV1 {
    Armed,
    Retry,
    Exited(i32),
}

impl ExitWaitReplyV1 {
    const EXITED: u64 = 1 << 32;

    pub const fn encode(self) -> u64 {
        match self {
            Self::Armed => 0,
            Self::Retry => 1,
            Self::Exited(status) => Self::EXITED | status as u32 as u64,
        }
    }

    pub const fn decode(raw: u64) -> Option<Self> {
        match raw {
            0 => Some(Self::Armed),
            1 => Some(Self::Retry),
            _ if raw >> 32 == 1 => Some(Self::Exited(raw as i32)),
            _ => None,
        }
    }
}

/// The caller waits on existing WaitSet events. A contended query has no
/// subscription and retries on the next tick, not on an exit notification.
/// Never consume a terminal status until the kernel actually returns it.
pub fn wait_for_exit_v1<E>(
    mut arm: impl FnMut() -> Result<ExitWaitReplyV1, E>,
    mut wait: impl FnMut(WaitSetFlags) -> Result<(), E>,
    disarm: impl FnOnce(),
) -> Result<i32, E> {
    let result = loop {
        let events = match arm() {
            Ok(ExitWaitReplyV1::Armed) => WaitSetFlags::PROC_EXIT,
            Ok(ExitWaitReplyV1::Retry) => WaitSetFlags::TIMER0,
            Ok(ExitWaitReplyV1::Exited(status)) => break Ok(status),
            Err(error) => break Err(error),
        };
        if let Err(error) = wait(events) {
            break Err(error);
        }
    };
    if result.is_err() {
        disarm();
    }
    result
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WaitObjectClassV1 {
    #[default]
    Invalid = 0,
    Doorbell = 1,
    ProcEvent = 2,
    Lease = 3,
    Timer = 4,
    Futex = 5,
    EventFd = 6,
    IrqKeyboard = 7,
    IrqMouse = 8,
    IrqOther = 9,
    Reclaim = 10,
    ExecutionLifecycle = 11,
}

impl WaitObjectClassV1 {
    #[inline(always)]
    pub const fn waitset_hint(self) -> WaitSetFlags {
        match self {
            Self::Invalid => WaitSetFlags::NONE,
            Self::Doorbell | Self::ProcEvent => WaitSetFlags::IPC_STOR,
            Self::Lease => WaitSetFlags::LEASE,
            Self::Timer => WaitSetFlags::TIMER0,
            Self::Futex => WaitSetFlags::FUTEX,
            Self::EventFd => WaitSetFlags::EVENTFD,
            Self::IrqKeyboard => WaitSetFlags::IRQ_KBD,
            Self::IrqMouse => WaitSetFlags::IRQ_MOUSE,
            Self::IrqOther => WaitSetFlags::IRQ_OTHER,
            Self::Reclaim => WaitSetFlags::RECLAIM,
            Self::ExecutionLifecycle => WaitSetFlags::EXECUTION_LIFECYCLE,
        }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WaitSetCtlOpV1 {
    #[default]
    Invalid = 0,
    Register = 1,
    Unregister = 2,
    Rearm = 3,
    Cancel = 4,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_subscriptions_require_a_valid_native_feature_reply() {
        use crate::version::*;
        let mut reply = [0; 32];
        reply[..4].copy_from_slice(&EXO_ABI_MAGIC.to_le_bytes());
        reply[4..6].copy_from_slice(&EXO_ABI_MAJOR.to_le_bytes());
        reply[8..10].copy_from_slice(&32u16.to_le_bytes());
        reply[10..14].copy_from_slice(&[
            EXO_ABI_ARCH_AARCH64,
            EXO_ABI_ENDIAN_LE,
            EXO_ABI_PTR_WIDTH_64,
            EXO_ABI_CALLCONV_AAPCS64,
        ]);
        reply[14..16].copy_from_slice(&1u16.to_le_bytes());
        assert!(!exit_subscriptions_supported_v1(0, &reply));
        reply[24..].copy_from_slice(&EXO_ABI_FEATURE_EXIT_SUBSCRIPTIONS_V1.to_le_bytes());
        assert!(exit_subscriptions_supported_v1(0, &reply));
        assert!(!exit_subscriptions_supported_v1(
            -crate::errno::ENOSYS,
            &reply
        ));
        reply[16] = 1;
        assert!(!exit_subscriptions_supported_v1(0, &reply));
    }

    #[test]
    fn exit_arm_distinguishes_notification_retry_and_the_complete_signed_status() {
        use ExitWaitReplyV1::{Armed, Exited, Retry};
        for reply in [Armed, Retry, Exited(0), Exited(i32::MIN), Exited(-16)] {
            assert_eq!(ExitWaitReplyV1::decode(reply.encode()), Some(reply));
        }
        assert_eq!(ExitWaitReplyV1::decode(2), None);
        assert_eq!(ExitWaitReplyV1::decode(1 << 33), None);

        let mut replies = [Retry, Armed, Armed, Exited(-16)].into_iter();
        let mut events = [
            WaitSetFlags::TIMER0,
            WaitSetFlags::PROC_EXIT,
            WaitSetFlags::PROC_EXIT,
        ]
        .into_iter();
        let status = wait_for_exit_v1(
            || Ok::<_, ()>(replies.next().unwrap()),
            |mask| {
                assert_eq!(Some(mask), events.next());
                Ok(())
            },
            || panic!("the completed wait already withdrew its subscription"),
        );
        assert_eq!(status, Ok(-16));
        assert!(events.next().is_none());
        let cancelled = core::cell::Cell::new(false);
        assert_eq!(
            wait_for_exit_v1(|| Ok(Armed), |_| Err(7), || cancelled.set(true)),
            Err(7)
        );
        assert!(cancelled.get());
    }
}
