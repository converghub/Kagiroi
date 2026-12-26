"""Decide the next recovery action from host observations of a single attempt.

The boot owner performs fencing and collects independent guest/QMP receipts.
This decision alone cannot confirm a restart or grant a new writer authority.
"""

def bounded(value, maximum):
    return type(value) is int and 0 <= value <= maximum


def decide(checkpoint, observation):
    record = checkpoint["record"]
    if (not isinstance(observation, dict)
            or set(observation) != {"task_id", "boot_id", "attempt_id", "generation", "samples",
                "stall_ms", "grace_ms", "recoveries", "max_recoveries", "subject", "time_limit_ms"}
            or any(observation[k] != record[k] for k in ("task_id", "boot_id", "attempt_id"))
            or observation["generation"] != checkpoint["generation"]):
        raise ValueError("recovery_checkpoint_mismatch")
    samples = observation["samples"]
    subject = observation["subject"]
    if (subject not in ("codex_cli", "diagnosticsos") or not isinstance(samples, list)
            or not 2 <= len(samples) <= 128
            or not all(bounded(observation[k], 86400000) and observation[k] > 0
                       for k in ("stall_ms", "grace_ms", "time_limit_ms"))
            or not all(bounded(observation[k], 16) for k in ("recoveries", "max_recoveries"))):
        raise ValueError("recovery_budget_invalid")
    last_time, progress = -1, -1
    last_advance = samples[0].get("at_ms") if isinstance(samples[0], dict) else None
    for sample in samples:
        if (not isinstance(sample, dict)
                or set(sample) != {"at_ms", "work_sequence", "guest", "qemu", "writer"}
                or not bounded(sample["at_ms"], 86400000)
                or not bounded(sample["work_sequence"], (1 << 63) - 1)
                or sample["at_ms"] <= last_time or sample["work_sequence"] < progress
                or sample["guest"] not in ("responding", "unresponsive", "unknown")
                or sample["qemu"] not in ("running", "paused", "reaped", "unknown")
                or sample["writer"] not in ("running", "reaped", "unknown")
                or sample["qemu"] == "reaped" and sample["guest"] == "responding"):
            raise ValueError("recovery_observation_invalid")
        last_time = sample["at_ms"]
        if sample["work_sequence"] > progress:
            last_advance = last_time
            progress = sample["work_sequence"]
    final = samples[-1]
    if last_time >= observation["time_limit_ms"]:
        action = "stop_at_time_limit"
    elif last_time - last_advance < observation["stall_ms"] + observation["grace_ms"]:
        action = "continue_observing"
    elif observation["recoveries"] >= observation["max_recoveries"]:
        action = "stop_at_recovery_limit"
    elif "unknown" in (final["guest"], final["qemu"], final["writer"]):
        action = "quarantine_until_reconciled"
    elif final["guest"] == "responding" and final["qemu"] == "running":
        action = "restart_" + subject if final["writer"] == "reaped" else "confirm_process_stop"
    elif final["qemu"] == "reaped" and final["writer"] == "reaped":
        action = "boot_known_good_image"
    else:
        action = "fence_and_reap_owned_vm"
    return {"schema": "kagiroi.task.recovery_decision.v1", "task_id": record["task_id"],
            "source_boot": record["boot_id"], "source_attempt": record["attempt_id"],
            "generation": checkpoint["generation"], "checkpoint_sha256": checkpoint["checkpoint_sha256"],
            "action": action, "next_action": record["next_action"], "work_sequence": progress,
            "last_advance_ms": last_advance, "pending_operation": record["pending_operation"],
            "external_call": "reconcile_existing" if record["pending_operation"] else "none",
            "role": "host_recovery_decision", "effect_class": "read_only",
            "guest_actual": False, "release_proof": False, "acceptance_eligible": False}
