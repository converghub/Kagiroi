use crate::Result;
use crate::cap::Capability;

#[inline]
pub fn event_id_of(cap: &Capability) -> u32 {
    cap.res_id & 0x0FFF_FFFF
}

pub fn event_create(out: &mut Capability, rate: u32, burst: u32, target_pid: u32) -> Result<()> {
    let ret = unsafe {
        super::raw_syscall6(
            crate::SYS_EXO_EVENT_CREATE,
            out as *mut Capability as usize,
            rate as usize,
            burst as usize,
            target_pid as usize,
            0,
            0,
        )
    };
    let _ = crate::errno_translate(ret)?;
    Ok(())
}

pub fn event_signal(cap: &Capability) -> Result<()> {
    let ret = unsafe {
        super::raw_syscall3(
            crate::SYS_EXO_EVENT_SIGNAL,
            cap as *const Capability as usize,
            0,
            0,
        )
    };
    let _ = crate::errno_translate(ret)?;
    Ok(())
}

pub fn event_query(out: &mut abi::eventtx::EventTxStatsV1, event_id: u32) -> Result<()> {
    let ret = unsafe {
        super::raw_syscall3(
            crate::SYS_EXO_EVENT_QUERY,
            out as *mut abi::eventtx::EventTxStatsV1 as usize,
            core::mem::size_of::<abi::eventtx::EventTxStatsV1>(),
            event_id as usize,
        )
    };
    let _ = crate::errno_translate(ret)?;
    Ok(())
}

/// Authenticated local read. No numeric-query fallback or exit policy here.
pub fn event_observe(cap: &Capability) -> Result<abi::eventtx::EventTxObserveReplyV1> {
    event_observe_recorded(cap, &mut None)
}

/// `event_observe`, also storing the raw syscall return of this one call in
/// `raw_status`. It stays `None` when the request is refused before the
/// syscall; no value is derived from the translated error.
pub fn event_observe_recorded(
    cap: &Capability,
    raw_status: &mut Option<isize>,
) -> Result<abi::eventtx::EventTxObserveReplyV1> {
    let request = abi::eventtx::EventTxObserveRequestV1::new(*cap);
    if !request.canonical() {
        return Err(crate::Error::InvalidArgument);
    }
    let mut reply = abi::eventtx::EventTxObserveReplyV1::default();
    let status = unsafe {
        crate::raw_syscall3(
            abi::syscall::SYS_EXO_EVENTTX_OBSERVE_V1,
            &request as *const _ as usize,
            &mut reply as *mut _ as usize,
            0,
        )
    };
    *raw_status = Some(status);
    crate::errno_translate(status)?;
    if status != 0 || !reply.canonical_for(&request) {
        return Err(crate::Error::IOError);
    }
    Ok(reply)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventTxProjectionEffectV1 {
    Complete(Option<abi::eventtx::EventTxProjectionReplyV1>),
    Rejected(isize),
    Unknown {
        status: isize,
        reply: abi::eventtx::EventTxProjectionReplyV1,
    },
}

fn classify_projection_effect(
    request: &abi::eventtx::EventTxProjectionRequestV1,
    status: isize,
    reply: abi::eventtx::EventTxProjectionReplyV1,
) -> EventTxProjectionEffectV1 {
    use abi::{errno, eventtx::PROJECTION_WITHDRAW_V1};
    if status == 0 {
        if request.operation == PROJECTION_WITHDRAW_V1 {
            return EventTxProjectionEffectV1::Complete(None);
        }
        if reply.canonical_for(request) {
            return EventTxProjectionEffectV1::Complete(Some(reply));
        }
    } else if [errno::EINVAL, errno::EPERM, errno::EBUSY, errno::ENOSYS]
        .iter()
        .any(|code| status == -*code)
    {
        return EventTxProjectionEffectV1::Rejected(status);
    }
    EventTxProjectionEffectV1::Unknown { status, reply }
}

/// The caller must retain its one-shot owner before invoking this effect.
/// Unexpected status/bytes preserve Unknown; this port never retries or drops.
pub fn invoke_event_projection(
    request: &abi::eventtx::EventTxProjectionRequestV1,
) -> EventTxProjectionEffectV1 {
    if !request.canonical() {
        return EventTxProjectionEffectV1::Rejected(-abi::errno::EINVAL);
    }
    let mut reply = abi::eventtx::EventTxProjectionReplyV1::default();
    let output = if request.operation == abi::eventtx::PROJECTION_WITHDRAW_V1 {
        0
    } else {
        &mut reply as *mut _ as usize
    };
    let status = unsafe {
        crate::raw_syscall3(
            abi::syscall::SYS_EXO_EVENTTX_PROJECTION_V1,
            request as *const _ as usize,
            output,
            0,
        )
    };
    classify_projection_effect(request, status, reply)
}

#[cfg(all(test, not(any(target_os = "none", target_os = "unknown"))))]
mod host_syscall_boundary_tests {
    use super::*;

    #[test]
    fn kagiroi_event_syscall_is_fail_closed_on_host_targets() {
        let mut stats = abi::eventtx::EventTxStatsV1::default();
        assert!(matches!(
            event_query(&mut stats, 0),
            Err(crate::Error::IOError)
        ));
    }

    #[test]
    fn authenticated_observe_is_fail_closed_on_host_without_numeric_fallback() {
        let reader = Capability {
            res_id: 0xd0000011,
            rights: abi::capability::Rights::R.bits(),
            mac: 7,
        };
        assert!(matches!(event_observe(&reader), Err(crate::Error::IOError)));
        assert!(matches!(
            event_observe(&Capability {
                rights: abi::capability::Rights::W.bits(),
                ..reader
            }),
            Err(crate::Error::InvalidArgument)
        ));
    }

    #[test]
    fn projection_keeps_malformed_success_and_unexpected_status_unknown() {
        use abi::eventtx::*;
        let request = EventTxProjectionRequestV1 {
            version: 1,
            size: 56,
            operation: PROJECTION_PREVIEW_V1,
            rights: 1,
            source: Capability {
                res_id: 0xd0000011,
                rights: (abi::capability::Rights::R
                    | abi::capability::Rights::W
                    | abi::capability::Rights::D
                    | abi::capability::Rights::S)
                    .bits(),
                mac: 7,
            },
            ..Default::default()
        };
        let reply = EventTxProjectionReplyV1 {
            version: 1,
            size: 32,
            capability: Capability {
                res_id: request.source.res_id,
                rights: 1,
                mac: 9,
            },
            ..Default::default()
        };
        assert_eq!(
            classify_projection_effect(&request, 0, reply),
            EventTxProjectionEffectV1::Complete(Some(reply))
        );
        for status in [0, 1, -abi::errno::EIO] {
            assert!(matches!(
                classify_projection_effect(&request, status, EventTxProjectionReplyV1::default()),
                EventTxProjectionEffectV1::Unknown { .. }
            ));
        }
        assert!(
            matches!(invoke_event_projection(&request),EventTxProjectionEffectV1::Rejected(code) if code == -abi::errno::ENOSYS)
        );
    }
}
