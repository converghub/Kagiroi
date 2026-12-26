pub const CONFIG_VERSION_V1: u32 = 1;
pub const AFFINITY_VERSION_V1: u32 = 1;
pub const PREEMPT_EVENT_VERSION_V1: u32 = 1;
/// Kernel-protected per-core scheduler-consumer resource.
///
/// Payload zero remains invalid in the generic resource table, so core `n`
/// uses payload `n + 1`.
pub const PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE: u8 = 0x5;

pub const PREEMPT_EVENT_STATE_EMPTY: u16 = 0;
pub const PREEMPT_EVENT_STATE_PUBLISHING: u16 = 1;
pub const PREEMPT_EVENT_STATE_PUBLISHED: u16 = 2;
pub const PREEMPT_EVENT_STATE_TAKEN: u16 = 3;
pub const PREEMPT_EVENT_RECORD_SIZE_V1: u16 = 32;

pub const fn preempt_event_consumer_res_id(core_id: u32) -> Option<crate::capability::ResId> {
    let Some(payload) = core_id.checked_add(1) else {
        return None;
    };
    if payload > 0x0FFF_FFFF {
        return None;
    }
    Some(crate::capability::ResId::make(
        PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE,
        payload,
    ))
}

pub const fn preempt_event_consumer_core_id(resource: crate::capability::ResId) -> Option<u32> {
    if resource.ty() != PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE || resource.payload() == 0 {
        return None;
    }
    Some(resource.payload() - 1)
}

/// Versioned, non-destructive snapshot of one per-core preemption event.
///
/// `pid` is the complete generation-tagged Kagiroi PID. `token` is allocated
/// monotonically per core and never reused. A consumer must return the exact
/// snapshot to `SYS_SCHED_PREEMPT_EVENT_ACK`; only a `PUBLISHED` snapshot is
/// ACK-eligible. `PUBLISHING` and `TAKEN` are observable backpressure states,
/// not alternate acceptance paths.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedPreemptEventV1 {
    pub version: u32,
    pub record_size: u16,
    pub state: u16,
    pub flags: u32,
    pub core_id: u32,
    pub pid: u32,
    pub reserved: u32,
    pub token: u64,
}

impl SchedPreemptEventV1 {
    pub const fn empty(core_id: u32) -> Self {
        Self {
            version: PREEMPT_EVENT_VERSION_V1,
            record_size: PREEMPT_EVENT_RECORD_SIZE_V1,
            state: PREEMPT_EVENT_STATE_EMPTY,
            flags: 0,
            core_id,
            pid: 0,
            reserved: 0,
            token: 0,
        }
    }

    pub const fn with_identity(state: u16, core_id: u32, pid: u32, token: u64) -> Self {
        Self {
            version: PREEMPT_EVENT_VERSION_V1,
            record_size: PREEMPT_EVENT_RECORD_SIZE_V1,
            state,
            flags: 0,
            core_id,
            pid,
            reserved: 0,
            token,
        }
    }

    pub const fn has_valid_layout(self) -> bool {
        if self.version != PREEMPT_EVENT_VERSION_V1
            || self.record_size != PREEMPT_EVENT_RECORD_SIZE_V1
            || self.flags != 0
            || self.reserved != 0
        {
            return false;
        }
        match self.state {
            PREEMPT_EVENT_STATE_EMPTY => self.pid == 0 && self.token == 0,
            PREEMPT_EVENT_STATE_PUBLISHING
            | PREEMPT_EVENT_STATE_PUBLISHED
            | PREEMPT_EVENT_STATE_TAKEN => self.pid != 0 && self.token != 0,
            _ => false,
        }
    }

    pub const fn is_ack_request(self) -> bool {
        self.has_valid_layout() && self.state == PREEMPT_EVENT_STATE_PUBLISHED
    }
}

const _: [(); 32] = [(); core::mem::size_of::<SchedPreemptEventV1>()];

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcSchedPolicyV1 {
    RoundRobin = 1,
    Weighted = 2,
    UserDefined = 0x8000,
}

impl ProcSchedPolicyV1 {
    pub fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            1 => Some(Self::RoundRobin),
            2 => Some(Self::Weighted),
            r if r >= 0x8000 => Some(Self::UserDefined),
            _ => None,
        }
    }
}

pub const SCHED_FLAG_ENFORCE_AFFINITY: u16 = 1 << 0;
pub const SCHED_FLAG_ALLOW_PREEMPT_HINT: u16 = 1 << 1;

// Scheduling reservation (V1)
pub const RESERVATION_VERSION_V1: u32 = 1;
pub const RESERVATION_STATS_VERSION_V1: u32 = 1;
pub const SCHED_RES_FLAG_HARD_RT: u32 = 1 << 0;
pub const SCHED_RES_FLAG_ALLOW_BURST: u32 = 1 << 1;
pub const SCHED_RES_FLAG_BEST_EFFORT: u32 = 1 << 2;

/// Whether the budget of a reservation with these flags is a ceiling: a PID
/// that has used it up waits for the next period. A best-effort reservation
/// states the share its owner asks for; use beyond it is counted and
/// reported, and the PID stays eligible to run.
pub const fn reservation_budget_is_ceiling(flags: u32) -> bool {
    flags & SCHED_RES_FLAG_BEST_EFFORT == 0
}

#[test]
fn only_a_reservation_without_best_effort_has_a_ceiling() {
    for flags in [0, SCHED_RES_FLAG_HARD_RT, SCHED_RES_FLAG_ALLOW_BURST] {
        assert!(reservation_budget_is_ceiling(flags));
    }
    for flags in [
        SCHED_RES_FLAG_BEST_EFFORT,
        SCHED_RES_FLAG_BEST_EFFORT | SCHED_RES_FLAG_ALLOW_BURST,
    ] {
        assert!(!reservation_budget_is_ceiling(flags));
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcSchedConfigV1 {
    pub version: u32,
    pub policy: u16,
    pub flags: u16,
    pub base_timeslice_ticks: u32,
    pub nice: i16,
    pub priority: i16,
    pub reserved0: u32,
    pub reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcSchedAffinityV1 {
    pub version: u32,
    pub mask: u64,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedReservationV1 {
    pub version: u32,
    pub flags: u32,
    pub period_ns: u64,
    pub budget_ns: u64,
    pub deadline_ns: u64,
    pub core_mask: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchedReservationStatsV1 {
    pub version: u32,
    pub flags: u32,
    pub period_ns: u64,
    pub budget_ns: u64,
    pub deadline_ns: u64,
    pub core_mask: u64,
    pub run_ns: u64,
    pub throttle_count: u64,
    pub period_count: u64,
    pub deadline_miss_count: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preempt_event_layout_and_ack_state_are_fail_closed() {
        assert_eq!(core::mem::size_of::<SchedPreemptEventV1>(), 32);
        assert!(SchedPreemptEventV1::empty(3).has_valid_layout());
        assert!(!SchedPreemptEventV1::empty(3).is_ack_request());

        let published =
            SchedPreemptEventV1::with_identity(PREEMPT_EVENT_STATE_PUBLISHED, 3, 0x0001_2301, 7);
        assert!(published.is_ack_request());

        let mut wrong_state = published;
        wrong_state.state = PREEMPT_EVENT_STATE_TAKEN;
        assert!(!wrong_state.is_ack_request());

        let mut incomplete = published;
        incomplete.token = 0;
        assert!(!incomplete.has_valid_layout());

        let mut unknown_flags = published;
        unknown_flags.flags = 1;
        assert!(!unknown_flags.has_valid_layout());

        let mut wrong_size = published;
        wrong_size.record_size -= 1;
        assert!(!wrong_size.has_valid_layout());
    }

    #[test]
    fn preempt_event_consumer_resource_is_core_exact_and_never_uses_zero_payload() {
        let core0 = preempt_event_consumer_res_id(0).expect("core 0 resource");
        let core7 = preempt_event_consumer_res_id(7).expect("core 7 resource");
        assert_eq!(core0.ty(), PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE);
        assert_eq!(core0.payload(), 1);
        assert_eq!(preempt_event_consumer_core_id(core0), Some(0));
        assert_eq!(preempt_event_consumer_core_id(core7), Some(7));
        assert_eq!(preempt_event_consumer_res_id(0x0FFF_FFFF), None);
        assert_eq!(preempt_event_consumer_res_id(u32::MAX), None);
        assert_eq!(
            preempt_event_consumer_core_id(crate::capability::ResId::make(
                PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE,
                0,
            )),
            None
        );
    }
}
