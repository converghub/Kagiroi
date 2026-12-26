use super::{DIAGNOSTIC_ROLE, now_ms, result_value};
use crate::qemu::qmp::QmpConnection;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::time::Duration;

const QMP_JOB_CONCLUSION_MAX_WAIT: Duration = Duration::from_secs(20);
const QMP_JOB_QUERY_INTERVAL: Duration = Duration::from_millis(250);
const QMP_JOB_EVENT_DRAIN_INTERVAL: Duration = Duration::from_millis(50);

pub(super) fn qmp_capability_probe(conn: &mut QmpConnection) -> Value {
    let query_version = conn.send_execute_with_response_allow_error(
        "query-version",
        None,
        "query-version",
        Duration::from_secs(2),
    );
    let query_commands = conn.send_execute_with_response_allow_error(
        "query-commands",
        None,
        "query-commands",
        Duration::from_secs(2),
    );
    let query_schema = conn.send_execute_with_response_allow_error(
        "query-qmp-schema",
        None,
        "query-qmp-schema",
        Duration::from_secs(2),
    );
    let query_chardev = conn.send_execute_with_response_allow_error(
        "query-chardev",
        None,
        "query-chardev",
        Duration::from_secs(2),
    );
    let query_status = conn.query_status();
    let command_names = query_commands
        .as_ref()
        .ok()
        .and_then(|value| value.get("return"))
        .and_then(Value::as_array)
        .map(|commands| {
            commands
                .iter()
                .filter_map(|entry| entry.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let supports = |name: &str| command_names.iter().any(|candidate| candidate == name);
    let supports_snapshot_save = supports("snapshot-save");
    let supports_snapshot_load = supports("snapshot-load");
    let supports_query_jobs = supports("query-jobs");
    let supports_ringbuf_write = supports("ringbuf-write");
    let supports_ringbuf_read = supports("ringbuf-read");
    let supports_screendump = supports("screendump");
    let supports_input_send_event = supports("input-send-event");
    json!({
        "schema": "kagiroi.autogenesis.qmp_capability_probe.v1",
        "acceptance_eligible": true,
        "probed": true,
        "query_version": result_value(&query_version),
        "query_commands": result_value(&query_commands),
        "query_qmp_schema": result_value(&query_schema),
        "query_chardev": result_value(&query_chardev),
        "query_status": result_value(&query_status),
        "command_names": command_names,
        "supports": {
            "snapshot_save": supports_snapshot_save,
            "snapshot_load": supports_snapshot_load,
            "query_jobs": supports_query_jobs,
            "ringbuf_write": supports_ringbuf_write,
            "ringbuf_read": supports_ringbuf_read,
            "screendump": supports_screendump,
            "input_send_event": supports_input_send_event
        },
        "unsupported_commands_are_fail_closed": true,
    })
}

pub(super) fn wait_for_qmp_job_conclusion(
    conn: &mut QmpConnection,
    job_id: &str,
    command: &str,
) -> Value {
    let started = now_ms();
    let mut observations = Vec::new();
    let mut concluded = false;
    let mut observed_job = false;
    let mut observed_query_job = false;
    let mut observed_event_job = false;
    let mut event_concluded = false;
    let mut job_error: Option<String> = None;
    let mut query_error: Option<String> = None;
    let deadline = std::time::Instant::now() + QMP_JOB_CONCLUSION_MAX_WAIT;
    loop {
        let events = drain_qmp_events_for_job_completion(conn, &mut observations);
        apply_qmp_job_events(
            job_id,
            command,
            events,
            &mut observations,
            &mut observed_job,
            &mut observed_event_job,
            &mut event_concluded,
            &mut concluded,
            &mut job_error,
        );
        if concluded || job_error.is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        let response = conn.send_execute_with_response_allow_error(
            "query-jobs",
            None,
            "query-jobs",
            QMP_JOB_QUERY_INTERVAL,
        );
        let response_value = result_value(&response);
        if let Ok(value) = response.as_ref() {
            if !qmp_response_success("query-jobs", value) {
                query_error = qmp_response_failure_reason("query-jobs", value);
            }
            let jobs = value
                .get("return")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let job = jobs
                .iter()
                .find(|job| job.get("id").and_then(Value::as_str) == Some(job_id));
            if let Some(job) = job {
                observed_job = true;
                observed_query_job = true;
                if let Some(error) = job.get("error").and_then(Value::as_str) {
                    job_error = Some(error.to_string());
                }
            }
            let status = job
                .and_then(|job| job.get("status").and_then(Value::as_str))
                .map(str::to_string);
            if let Some(status) = status
                .as_deref()
                .filter(|status| qmp_job_failed_status(status))
            {
                job_error = Some(format!("status={status}"));
            }
            if status.as_deref() == Some("concluded") || (status.is_none() && job.is_some()) {
                concluded = true;
            }
            observations.push(json!({
                "job_id": job_id,
                "command": command,
                "source": "query-jobs",
                "status": status,
                "response": response_value,
            }));
            let events = drain_qmp_events_for_job_completion(conn, &mut observations);
            apply_qmp_job_events(
                job_id,
                command,
                events,
                &mut observations,
                &mut observed_job,
                &mut observed_event_job,
                &mut event_concluded,
                &mut concluded,
                &mut job_error,
            );
            if concluded || job_error.is_some() {
                break;
            }
        } else {
            query_error = qmp_result_error("query-jobs", &response);
            let events = drain_qmp_events_for_job_completion(conn, &mut observations);
            apply_qmp_job_events(
                job_id,
                command,
                events,
                &mut observations,
                &mut observed_job,
                &mut observed_event_job,
                &mut event_concluded,
                &mut concluded,
                &mut job_error,
            );
            observations.push(json!({
                "job_id": job_id,
                "command": command,
                "source": "query-jobs",
                "response": response_value,
            }));
            if concluded || job_error.is_some() {
                break;
            }
        }
        std::thread::sleep(QMP_JOB_EVENT_DRAIN_INTERVAL);
    }
    let success = qmp_job_completion_success_from_state(
        concluded,
        observed_job,
        event_concluded,
        &job_error,
        &query_error,
    );
    let failure_reason = qmp_job_completion_failure_reason_from_state(
        success,
        concluded,
        observed_job,
        &job_error,
        &query_error,
    );
    json!({
        "schema": "kagiroi.autogenesis.qmp_job_completion.v1",
        "job_id": job_id,
        "command": command,
        "concluded": concluded,
        "observed_job": observed_job,
        "job_error": job_error,
        "query_error": query_error,
        "success": success,
        "failure_reason": failure_reason,
        "latency_ms": now_ms().saturating_sub(started) as u64,
        "deadline_ms": QMP_JOB_CONCLUSION_MAX_WAIT.as_millis() as u64,
        "wait_boundary": "JOB_STATUS_CHANGE:concluded or query-jobs concluded",
        "invalidation_condition": "deadline elapsed before matching concluded transition or failed/aborting job status observed",
        "observations": observations,
        "completion_source": qmp_job_completion_source(observed_event_job, observed_query_job),
    })
}

fn drain_qmp_events_for_job_completion(
    conn: &mut QmpConnection,
    observations: &mut Vec<Value>,
) -> Vec<Value> {
    match conn.drain_events() {
        Ok(events) => events,
        Err(err) => {
            observations.push(json!({
                "source": "qmp-events",
                "drain_error": err.to_string(),
            }));
            Vec::new()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_qmp_job_events(
    job_id: &str,
    command: &str,
    events: Vec<Value>,
    observations: &mut Vec<Value>,
    observed_job: &mut bool,
    observed_event_job: &mut bool,
    event_concluded: &mut bool,
    concluded: &mut bool,
    job_error: &mut Option<String>,
) {
    for event in events {
        if event.get("event").and_then(Value::as_str) != Some("JOB_STATUS_CHANGE") {
            observations.push(json!({
                "job_id": job_id,
                "command": command,
                "source": "qmp-events",
                "matched": false,
                "event": event,
            }));
            continue;
        }
        let event_job_id = event
            .pointer("/data/id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let status = event
            .pointer("/data/status")
            .and_then(Value::as_str)
            .map(str::to_string);
        let error = event
            .pointer("/data/error")
            .and_then(Value::as_str)
            .map(str::to_string);
        let matched = event_job_id.as_deref() == Some(job_id);
        observations.push(json!({
            "job_id": job_id,
            "command": command,
            "source": "qmp-events",
            "event_job_id": event_job_id,
            "status": status,
            "matched": matched,
            "event": event,
        }));
        if !matched {
            continue;
        }
        *observed_job = true;
        *observed_event_job = true;
        if let Some(error) = error {
            *job_error = Some(error);
        }
        if let Some(status) = status.as_deref() {
            if qmp_job_failed_status(status) {
                *job_error = Some(format!("status={status}"));
            }
            if status == "concluded" {
                *event_concluded = true;
                *concluded = true;
            }
        }
    }
}

fn qmp_job_failed_status(status: &str) -> bool {
    matches!(status, "aborting" | "failed")
}

fn qmp_job_completion_success_from_state(
    concluded: bool,
    observed_job: bool,
    event_concluded: bool,
    job_error: &Option<String>,
    query_error: &Option<String>,
) -> bool {
    concluded && observed_job && job_error.is_none() && (event_concluded || query_error.is_none())
}

fn qmp_job_completion_failure_reason_from_state(
    success: bool,
    concluded: bool,
    observed_job: bool,
    job_error: &Option<String>,
    query_error: &Option<String>,
) -> Option<String> {
    if success {
        return None;
    }
    if let Some(error) = job_error {
        return Some(format!("QMP_JOB_ERROR:{error}"));
    }
    if observed_job && !concluded {
        return Some("QMP_JOB_CONCLUSION_TIMEOUT".to_string());
    }
    if !observed_job {
        return query_error
            .clone()
            .or_else(|| Some("QMP_JOB_NOT_OBSERVED".to_string()));
    }
    query_error
        .clone()
        .or_else(|| Some("QMP_JOB_FAILED".to_string()))
}

fn qmp_job_completion_source(observed_event_job: bool, observed_query_job: bool) -> &'static str {
    match (observed_event_job, observed_query_job) {
        (true, true) => "qmp-events+query-jobs",
        (true, false) => "qmp-events",
        (false, true) => "query-jobs",
        (false, false) => "none",
    }
}

pub(super) fn qmp_job_completion_success(completion: &Value) -> bool {
    completion.get("success").and_then(Value::as_bool) == Some(true)
}

pub(super) fn qmp_job_completion_failure_reason(completion: &Value) -> Option<String> {
    completion
        .get("failure_reason")
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub(super) fn dismiss_qmp_job_if_concluded(
    conn: &mut QmpConnection,
    job_id: &str,
    command: &str,
    stage: &str,
) -> Value {
    let query = conn.send_execute_with_response_allow_error(
        "query-jobs",
        None,
        "query-jobs",
        Duration::from_millis(250),
    );
    let query_response = result_value(&query);
    let query_failure = qmp_result_error("query-jobs", &query);
    if query_failure.is_some() {
        return json!({
            "schema": "kagiroi.autogenesis.qmp_job_cleanup.v1",
            "job_id": job_id,
            "command": command,
            "stage": stage,
            "query_jobs": query_response,
            "present": false,
            "status": Value::Null,
            "dismiss_attempted": false,
            "dismiss_response": Value::Null,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": query_failure.unwrap_or_else(|| "QMP_JOB_QUERY_FAILED".to_string()),
        });
    }

    let jobs = query_response
        .get("return")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let job = jobs
        .iter()
        .find(|job| job.get("id").and_then(Value::as_str) == Some(job_id));
    let status = job
        .and_then(|job| job.get("status").and_then(Value::as_str))
        .map(str::to_string);
    if job.is_none() {
        return json!({
            "schema": "kagiroi.autogenesis.qmp_job_cleanup.v1",
            "job_id": job_id,
            "command": command,
            "stage": stage,
            "query_jobs": query_response,
            "present": false,
            "status": Value::Null,
            "dismiss_attempted": false,
            "dismiss_response": Value::Null,
            "acceptance_eligible": true,
            "role": "fast_path_structured_receipt",
            "blocking_reason": "not_applicable",
        });
    }

    if status.as_deref() != Some("concluded") {
        return json!({
            "schema": "kagiroi.autogenesis.qmp_job_cleanup.v1",
            "job_id": job_id,
            "command": command,
            "stage": stage,
            "query_jobs": query_response,
            "present": true,
            "status": status,
            "dismiss_attempted": false,
            "dismiss_response": Value::Null,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": format!("QMP_JOB_STILL_ACTIVE:{}", status.as_deref().unwrap_or("unknown")),
        });
    }

    let dismiss = conn.send_execute_with_response_allow_error(
        "job-dismiss",
        Some(json!({ "id": job_id })),
        "job-dismiss",
        Duration::from_millis(250),
    );
    let dismiss_response = result_value(&dismiss);
    let accepted = dismiss
        .as_ref()
        .is_ok_and(|value| qmp_response_success("job-dismiss", value));
    let blocking_reason = if accepted {
        "not_applicable".to_string()
    } else {
        qmp_result_error("job-dismiss", &dismiss)
            .unwrap_or_else(|| "QMP_JOB_DISMISS_FAILED".to_string())
    };
    json!({
        "schema": "kagiroi.autogenesis.qmp_job_cleanup.v1",
        "job_id": job_id,
        "command": command,
        "stage": stage,
        "query_jobs": query_response,
        "present": true,
        "status": status,
        "dismiss_attempted": true,
        "dismiss_response": dismiss_response,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    })
}

pub(super) fn qmp_job_cleanup_success(cleanup: &Value) -> bool {
    cleanup.is_null() || cleanup.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
}

pub(super) fn qmp_job_cleanup_failure_reason(cleanup: &Value) -> Option<String> {
    if qmp_job_cleanup_success(cleanup) {
        None
    } else {
        cleanup
            .get("blocking_reason")
            .and_then(Value::as_str)
            .map(str::to_string)
    }
}

fn qmp_result_error(command: &str, result: &Result<Value>) -> Option<String> {
    match result {
        Ok(value) => qmp_response_failure_reason(command, value),
        Err(err) => Some(err.to_string()),
    }
}

pub(super) fn resume_after_restore(conn: &mut QmpConnection) -> Result<Value> {
    let before = conn.query_status()?;
    let status_before = before
        .pointer("/return/status")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    if status_before == "running" {
        return Ok(json!({
            "return": {
                "status_before": status_before,
                "cont_sent": false,
                "reason": "already_running",
                "query_status_before": before,
            }
        }));
    }
    let cont = conn.send_execute_with_response("cont", None, "cont", Duration::from_secs(2))?;
    let after = conn.query_status().ok();
    let status_after = after
        .as_ref()
        .and_then(|value| value.pointer("/return/status"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if status_after != "running" {
        bail!(
            "QMP cont after loadvm did not resume VM: before={status_before} after={status_after}"
        );
    }
    Ok(json!({
        "return": {
            "status_before": status_before,
            "cont_sent": true,
            "cont_response": cont,
            "query_status_before": before,
            "query_status_after": after,
        }
    }))
}

pub(super) fn qmp_response_success(command: &str, response: &Value) -> bool {
    response.get("error").is_none()
        && response.get("return").is_some()
        && !qmp_response_contains_hmp_error(command, response)
}

pub(super) fn qmp_response_failure_reason(command: &str, response: &Value) -> Option<String> {
    if let Some(error) = response.get("error") {
        return Some(format!("QMP command {command} returned error: {error}"));
    }
    if qmp_response_contains_hmp_error(command, response) {
        return Some(format!(
            "HMP command {command} returned error text: {}",
            response
                .get("return")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
        ));
    }
    if response.get("return").is_none() {
        return Some(format!("QMP command {command} returned no return field"));
    }
    None
}

fn qmp_response_contains_hmp_error(command: &str, response: &Value) -> bool {
    if !(command.starts_with("savevm ") || command.starts_with("loadvm ")) {
        return false;
    }
    response
        .get("return")
        .and_then(Value::as_str)
        .is_some_and(|text| {
            text.lines()
                .any(|line| line.trim_start().starts_with("Error:"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qmp_job_events_mark_matching_concluded_job_success_source() {
        let mut observations = Vec::new();
        let mut observed_job = false;
        let mut observed_event_job = false;
        let mut event_concluded = false;
        let mut concluded = false;
        let mut job_error = None;

        apply_qmp_job_events(
            "qmp-snapshot-job",
            "snapshot-save",
            vec![json!({
                "event": "JOB_STATUS_CHANGE",
                "data": {"id": "qmp-snapshot-job", "status": "concluded"}
            })],
            &mut observations,
            &mut observed_job,
            &mut observed_event_job,
            &mut event_concluded,
            &mut concluded,
            &mut job_error,
        );

        assert!(observed_job);
        assert!(observed_event_job);
        assert!(event_concluded);
        assert!(concluded);
        assert!(job_error.is_none());
        assert!(qmp_job_completion_success_from_state(
            concluded,
            observed_job,
            event_concluded,
            &job_error,
            &Some("QMP_QUERY_TIMEOUT".to_string())
        ));
        assert_eq!(
            qmp_job_completion_source(observed_event_job, false),
            "qmp-events"
        );
    }

    #[test]
    fn qmp_job_events_ignore_wrong_job_id_and_fail_closed_without_query() {
        let mut observations = Vec::new();
        let mut observed_job = false;
        let mut observed_event_job = false;
        let mut event_concluded = false;
        let mut concluded = false;
        let mut job_error = None;

        apply_qmp_job_events(
            "qmp-snapshot-job",
            "snapshot-save",
            vec![json!({
                "event": "JOB_STATUS_CHANGE",
                "data": {"id": "other-job", "status": "concluded"}
            })],
            &mut observations,
            &mut observed_job,
            &mut observed_event_job,
            &mut event_concluded,
            &mut concluded,
            &mut job_error,
        );

        assert!(!observed_job);
        assert!(!observed_event_job);
        assert!(!event_concluded);
        assert!(!concluded);
        assert!(!qmp_job_completion_success_from_state(
            concluded,
            observed_job,
            event_concluded,
            &job_error,
            &None
        ));
    }

    #[test]
    fn qmp_job_events_reject_failed_or_aborting_status() {
        for status in ["failed", "aborting"] {
            let mut observations = Vec::new();
            let mut observed_job = false;
            let mut observed_event_job = false;
            let mut event_concluded = false;
            let mut concluded = false;
            let mut job_error = None;

            apply_qmp_job_events(
                "qmp-snapshot-job",
                "snapshot-save",
                vec![json!({
                    "event": "JOB_STATUS_CHANGE",
                    "data": {"id": "qmp-snapshot-job", "status": status}
                })],
                &mut observations,
                &mut observed_job,
                &mut observed_event_job,
                &mut event_concluded,
                &mut concluded,
                &mut job_error,
            );

            assert!(observed_job);
            let expected = format!("status={status}");
            assert_eq!(job_error.as_deref(), Some(expected.as_str()));
            assert!(!qmp_job_completion_success_from_state(
                true,
                observed_job,
                event_concluded,
                &job_error,
                &None
            ));
        }
    }
}
