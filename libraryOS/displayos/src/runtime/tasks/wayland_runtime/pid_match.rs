pub(super) fn normalize_runtime_tgid_with(
    pid: u32,
    lookup: impl FnOnce(u32) -> Option<u32>,
) -> u32 {
    if pid == 0 {
        return 0;
    }
    lookup(pid).unwrap_or(pid)
}

// These are call-local PID observations, not authority or proof of currentness.
// Only a completed non-match carries the two observations for the related
// comparison; nothing survives the enclosing helper call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ActivationPidMatch {
    NoTarget,
    Matched,
    NormalizedNonMatch { peer_tgid: u32, hint_tgid: u32 },
}

pub(super) fn activation_pid_match_with(
    peer_pid: u32,
    pid_hint: u32,
    activation_pid: u32,
    mut normalize: impl FnMut(u32) -> u32,
) -> ActivationPidMatch {
    if activation_pid == 0 {
        return ActivationPidMatch::NoTarget;
    }
    if peer_pid == activation_pid || pid_hint == activation_pid {
        return ActivationPidMatch::Matched;
    }
    let peer_tgid = if peer_pid == 0 {
        0
    } else {
        normalize(peer_pid)
    };
    if peer_tgid == activation_pid {
        return ActivationPidMatch::Matched;
    }
    let hint_tgid = if pid_hint == peer_pid {
        peer_tgid
    } else if pid_hint == 0 {
        0
    } else {
        normalize(pid_hint)
    };
    if hint_tgid == activation_pid {
        ActivationPidMatch::Matched
    } else {
        ActivationPidMatch::NormalizedNonMatch {
            peer_tgid,
            hint_tgid,
        }
    }
}

pub(super) fn related_pid_match_with(
    target_pid: u32,
    observe_client: impl FnOnce() -> ActivationPidMatch,
    normalize_target: impl FnOnce(u32) -> u32,
) -> bool {
    if target_pid == 0 {
        return false;
    }
    match observe_client() {
        ActivationPidMatch::Matched => true,
        ActivationPidMatch::NoTarget => false,
        ActivationPidMatch::NormalizedNonMatch {
            peer_tgid,
            hint_tgid,
        } => {
            let target_tgid = normalize_target(target_pid);
            target_tgid != 0
                && ((peer_tgid != 0 && target_tgid == peer_tgid)
                    || (hint_tgid != 0 && target_tgid == hint_tgid))
        }
    }
}
