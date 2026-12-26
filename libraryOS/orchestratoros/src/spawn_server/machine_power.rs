//! Power off and restart, asked for by DisplayOS and performed by the Kernel.
//!
//! OrchestratorOS owns the machine's lifecycle, so it is the one process the
//! Kernel admits (`SYS_EXO_MACHINE_POWER_V1`). DisplayOS decides when: it has
//! finished its saves before it asks. What is left here is whether the ask is
//! authentic, still wanted, and whether nothing is being created meanwhile.

use abi::spawn::{
    SPAWN_REASON_BAD_REQUEST, SPAWN_REASON_POLICY_DENY, SPAWN_RESP_STATUS_DENIED,
    SPAWN_RESP_STATUS_ERROR, SPAWN_RESP_STATUS_INVALID, SpawnControlRequestV1,
    machine_power_refusal_reason,
};
use abi::syscall::{MACHINE_POWER_OP_OFF_V1, MACHINE_POWER_OP_RESTART_V1};
use core::mem::size_of;

#[derive(Clone, Copy, Debug)]
pub(super) struct PowerRequestFactsV1 {
    /// The request came through the Kernel-authenticated DisplayOS endpoint.
    pub(super) from_bound_displayos: bool,
    /// A creation is between its offer and its receipt.
    pub(super) creation_pending: bool,
    pub(super) now_ms: u64,
}

/// The Kernel operation of an admissible request, else its typed refusal
/// (response status and reason).
pub(super) fn admit(payload: &[u8], facts: PowerRequestFactsV1) -> Result<u64, (u32, u32)> {
    if !facts.from_bound_displayos {
        return Err((SPAWN_RESP_STATUS_DENIED, SPAWN_REASON_POLICY_DENY));
    }
    let bad = (SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_REQUEST);
    if payload.len() != size_of::<SpawnControlRequestV1>() {
        return Err(bad);
    }
    let word = |index: usize| {
        let at = index * size_of::<u32>();
        u32::from_le_bytes([
            payload[at],
            payload[at + 1],
            payload[at + 2],
            payload[at + 3],
        ])
    };
    // abi_version, op, node (operation), pid (unused), deadline low, high.
    let operation = match u64::from(word(2)) {
        operation @ (MACHINE_POWER_OP_OFF_V1 | MACHINE_POWER_OP_RESTART_V1) if word(3) == 0 => {
            operation
        }
        _ => return Err(bad),
    };
    let deadline_ms = u64::from(word(4)) | u64::from(word(5)) << 32;
    // DisplayOS has stopped waiting and told the person so. A late request
    // must not end a machine that is in use again.
    if facts.now_ms > deadline_ms {
        return Err(refused(abi::errno::ETIMEDOUT));
    }
    if facts.creation_pending {
        return Err(refused(abi::errno::EBUSY));
    }
    Ok(operation)
}

pub(super) const fn refused(errno: isize) -> (u32, u32) {
    (SPAWN_RESP_STATUS_ERROR, machine_power_refusal_reason(errno))
}

/// Returns only when the Kernel refused.
pub(super) fn perform(operation: u64) -> (u32, u32) {
    let result = kagiroi_rt::sys::syscall6(
        abi::syscall::SYS_EXO_MACHINE_POWER_V1,
        operation as usize,
        0,
        0,
        0,
        0,
        0,
    );
    refused(
        result
            .err()
            .map_or(abi::errno::EIO, |error| error.errno as isize),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::spawn::{SPAWN_CONTROL_REQUEST_ABI_V1, SPAWN_CTRL_OP_MACHINE_POWER};

    const READY: PowerRequestFactsV1 = PowerRequestFactsV1 {
        from_bound_displayos: true,
        creation_pending: false,
        now_ms: 1_000,
    };

    fn request(operation: u32, pid: u32, deadline_ms: u64) -> std::vec::Vec<u8> {
        [
            SPAWN_CONTROL_REQUEST_ABI_V1,
            SPAWN_CTRL_OP_MACHINE_POWER,
            operation,
            pid,
            deadline_ms as u32,
            (deadline_ms >> 32) as u32,
        ]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect()
    }

    #[test]
    fn only_the_bound_displayos_may_ask() {
        let payload = request(1, 0, 2_000);
        assert_eq!(admit(&payload, READY), Ok(MACHINE_POWER_OP_OFF_V1));
        assert_eq!(
            admit(
                &payload,
                PowerRequestFactsV1 {
                    from_bound_displayos: false,
                    ..READY
                }
            ),
            Err((SPAWN_RESP_STATUS_DENIED, SPAWN_REASON_POLICY_DENY))
        );
    }

    #[test]
    fn the_operation_is_exact() {
        assert_eq!(
            admit(&request(2, 0, 2_000), READY),
            Ok(MACHINE_POWER_OP_RESTART_V1)
        );
        let bad = Err((SPAWN_RESP_STATUS_INVALID, SPAWN_REASON_BAD_REQUEST));
        for payload in [
            request(0, 0, 2_000),
            request(3, 0, 2_000),
            request(1, 7, 2_000),
            request(1, 0, 2_000)[..20].to_vec(),
            [request(1, 0, 2_000), std::vec![0; 4]].concat(),
        ] {
            assert_eq!(admit(&payload, READY), bad);
        }
    }

    #[test]
    fn a_late_request_and_a_running_creation_are_refused_with_their_reason() {
        let late = admit(&request(1, 0, 999), READY).unwrap_err();
        assert_eq!(late, refused(abi::errno::ETIMEDOUT));
        assert!(admit(&request(1, 0, 1_000), READY).is_ok());
        let high = admit(&request(1, 0, (1 << 32) + 5), READY);
        assert_eq!(high, Ok(MACHINE_POWER_OP_OFF_V1));
        let busy = admit(
            &request(1, 0, 2_000),
            PowerRequestFactsV1 {
                creation_pending: true,
                ..READY
            },
        );
        assert_eq!(busy, Err(refused(abi::errno::EBUSY)));
        assert_ne!(busy, Err(late));
    }
}
