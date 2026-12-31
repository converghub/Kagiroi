//! Fixed register-only snapshot after a failed capture or target start.
//! Never acceptance.
use super::{ExactPrimarySerialRuntimeV1, ExactPrimarySerialStartedV1};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn pause_with(query: &mut impl FnMut(&str, Option<Value>) -> Result<Value>) -> Result<Value> {
    query("stop", None)?;
    let status = query("query-status", None)?;
    ensure!(
        status["running"].as_bool() == Some(false) && status["status"].as_str() == Some("paused"),
        "GPU_FAILURE_SNAPSHOT_NOT_PAUSED"
    );
    let cpus = query("query-cpus-fast", None)?;
    let entries = cpus
        .as_array()
        .context("GPU_FAILURE_SNAPSHOT_CPUS_INVALID")?;
    ensure!(entries.len() == 4, "GPU_FAILURE_SNAPSHOT_CPU_COUNT_INVALID");
    let mut indices = std::collections::BTreeSet::new();
    for cpu in entries {
        let index = cpu["cpu-index"]
            .as_u64()
            .filter(|i| *i < 4)
            .context("GPU_FAILURE_SNAPSHOT_CPU_INDEX_INVALID")?;
        ensure!(indices.insert(index), "GPU_FAILURE_SNAPSHOT_CPU_DUPLICATE");
    }
    Ok(json!({"paused_status":status,"cpus":cpus}))
}
pub(in crate::qemu) fn observe_with(
    mut query: impl FnMut(&str, Option<Value>) -> Result<Value>,
) -> Result<Value> {
    let paused = pause_with(&mut query)?;
    let text = read_fixed_registers(&mut query)?;
    Ok(
        json!({"paused_status":paused["paused_status"],"cpus":paused["cpus"],"registers_text":text,
        "cpu_indices_are_guest_cpu_indices":true,"host_thread_ids_are_not_guest_pids":true}),
    )
}

fn read_fixed_registers(
    query: &mut impl FnMut(&str, Option<Value>) -> Result<Value>,
) -> Result<String> {
    let registers = query(
        "human-monitor-command",
        Some(json!({"command-line":"info registers -a"})),
    )?;
    let text = registers
        .as_str()
        .context("GPU_FAILURE_SNAPSHOT_REGISTERS_INVALID")?;
    ensure!(
        !text.is_empty() && text.len() <= 65536,
        "GPU_FAILURE_SNAPSHOT_REGISTER_SIZE_INVALID"
    );
    Ok(text.to_owned())
}

// Existing general GPU run caller keeps its original two-second contract.
pub(crate) fn capture_before_quit(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    runtime: &ExactPrimarySerialRuntimeV1,
    run_timeout: Duration,
    directory: &Path,
) -> Result<()> {
    capture_before_quit_with_deadline(
        qmp,
        runtime,
        run_timeout,
        directory,
        Instant::now() + Duration::from_secs(2),
    )
}
pub(crate) fn capture_before_quit_with_deadline(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    runtime: &ExactPrimarySerialRuntimeV1,
    run_timeout: Duration,
    directory: &Path,
    observer_deadline: Instant,
) -> Result<()> {
    let stop = AtomicBool::new(false);
    let started = runtime
        .wait_started(Instant::now(), &stop)
        .map_err(anyhow::Error::msg)?;
    capture_started(qmp, &started, run_timeout, directory, observer_deadline)
}
fn capture_started(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    started: &ExactPrimarySerialStartedV1,
    run_timeout: Duration,
    directory: &Path,
    observer_deadline: Instant,
) -> Result<()> {
    ensure!(
        started.initial_export_observation_is_live(),
        "GPU_FAILURE_SNAPSHOT_RUNTIME_STOPPED"
    );
    let authority = started
        .initial_export_authority()
        .context("GPU_FAILURE_SNAPSHOT_LOADED_OWNER_MISSING")?;
    let run_deadline = started
        .execution_epoch()
        .checked_add(
            run_timeout
                .checked_sub(Duration::from_secs(2))
                .context("GPU_FAILURE_SNAPSHOT_NO_QUIT_MARGIN")?,
        )
        .context("GPU_FAILURE_SNAPSHOT_DEADLINE_OVERFLOW")?;
    let deadline = run_deadline.min(
        Instant::now()
            .checked_add(Duration::from_secs(2))
            .context("GPU_FAILURE_SNAPSHOT_DEADLINE_OVERFLOW")?,
    );
    let deadline = deadline.min(observer_deadline);
    let observation = observe_with(|command, args| {
        ensure!(
            started.initial_export_observation_is_live(),
            "GPU_FAILURE_SNAPSHOT_RUNTIME_STOPPED"
        );
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("GPU_FAILURE_SNAPSHOT_DEADLINE")?;
        let response = qmp.send_execute_with_response(
            command,
            args,
            "GPU failure register snapshot",
            remaining,
        )?;
        ensure!(Instant::now() < deadline, "GPU_FAILURE_SNAPSHOT_DEADLINE");
        response
            .get("return")
            .cloned()
            .context("GPU_FAILURE_SNAPSHOT_QMP_RETURN_MISSING")
    });
    let record = json!({"schema":"kagiroi.gpu_failure_register_snapshot.v1","role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false,"capture_succeeded":false,
        "process_id":started.process_id,"process_start_identity_digest":hex::encode(started.process_start_identity_digest),
        "endpoint_binding_digest":hex::encode(started.endpoint_binding_digest),"kernel_sha256":hex::encode(authority.kernel_sha256()),
        "observation":observation.as_ref().ok(),"snapshot_error":observation.as_ref().err().map(|e|format!("{e:#}"))});
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("gpu-failure-registers.json"))?;
    file.write_all(&serde_json::to_vec_pretty(&record)?)?;
    file.sync_all()?;
    File::open(directory)?.sync_all()?;
    observation.map(drop)
}

fn pause_cpus(qmp: &mut crate::qemu::qmp::QmpConnection, deadline: Instant) -> Result<Value> {
    pause_with(&mut |command, args| {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("QEMU_FINAL_PAUSE_DEADLINE")?;
        let response =
            qmp.send_execute_with_response(command, args, "final diagnostic pause", remaining)?;
        ensure!(Instant::now() < deadline, "QEMU_FINAL_PAUSE_DEADLINE");
        response
            .get("return")
            .cloned()
            .context("QEMU_FINAL_PAUSE_RETURN")
    })
}

#[derive(PartialEq, Eq)]
struct PublishedStop {
    boot: Option<u64>,
    flags: u64,
    frequency: Option<u64>,
    record: abi::stop_record::StopRecordV1,
}

fn published_primary_stop(raw: &[u8]) -> Option<PublishedStop> {
    use abi::stop_record::{SlotV1, StopClass};
    let snapshot = abi::stop_record::decode(raw).ok()?;
    let record = snapshot
        .cores
        .into_iter()
        .filter_map(|core| match core.stop {
            SlotV1::Complete(record) if record.class != StopClass::Secondary => Some(record),
            _ => None,
        })
        .min_by_key(|record| record.seq)?;
    Some(PublishedStop {
        boot: snapshot.boot_identity,
        flags: snapshot.build_flags,
        frequency: snapshot.counter_frequency,
        record,
    })
}

/// Supervision of a still-running image builder. A repeated stop can request
/// the normal terminal capture. Its diagnostic evidence is taken after pause.
#[derive(Default)]
pub(crate) struct SelfHostStopWatch {
    last_poll: Option<Instant>,
    previous: Option<PublishedStop>,
}

impl SelfHostStopWatch {
    fn observe(
        &mut self,
        now: Instant,
        read: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<abi::stop_record::StopRecordV1> {
        if self
            .last_poll
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(2))
        {
            return None;
        }
        self.last_poll = Some(now);
        let sample = read().as_deref().and_then(published_primary_stop);
        let repeated = sample
            .as_ref()
            .filter(|next| self.previous.as_ref() == Some(next))
            .map(|s| s.record);
        self.previous = sample;
        repeated
    }

    pub(crate) fn poll(
        &mut self,
        runtime: &ExactPrimarySerialRuntimeV1,
        custody: &kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1,
    ) -> Option<abi::stop_record::StopRecordV1> {
        let now = Instant::now();
        self.observe(now, || {
            let started = runtime.wait_started(now, &AtomicBool::new(false)).ok()?;
            if !started.initial_export_observation_is_live() {
                return None;
            }
            let raw = custody
                .stop_record(started.initial_export_authority()?)
                .ok()?;
            started.initial_export_observation_is_live().then_some(raw)
        })
    }
}

/// Capture fixed kernel observations at the self-build terminal pause.
pub(crate) fn capture_self_host_terminal(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    runtime: &ExactPrimarySerialRuntimeV1,
    directory: &Path,
    custody: &kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1,
    capture_failed: bool,
) -> Result<()> {
    let started = runtime
        .wait_started(Instant::now(), &AtomicBool::new(false))
        .map_err(anyhow::Error::msg)?;
    let authority = started
        .initial_export_authority()
        .context("IMAGE_FAILURE_LOADED_OWNER_MISSING")?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let pause = pause_cpus(qmp, deadline).map(drop);
    let observation = kagiroi_artifact_stream_host::initial_export_authority::observe_image_replacement_after_pause(&pause, || {
        ensure!(started.initial_export_observation_is_live(), "IMAGE_FAILURE_RUNTIME_STOPPED");
        custody.image_replacement_observation(authority)
    });
    let timing = kagiroi_artifact_stream_host::initial_export_authority::observe_image_replacement_timing_after_pause(&pause, || {
        ensure!(started.initial_export_observation_is_live(), "IMAGE_FAILURE_RUNTIME_STOPPED");
        custody.image_replacement_timing(authority)
    });
    let stop_record =
        kagiroi_artifact_stream_host::initial_export_authority::observe_stop_record_after_pause(
            &pause,
            || {
                ensure!(
                    started.initial_export_observation_is_live(),
                    "IMAGE_FAILURE_RUNTIME_STOPPED"
                );
                custody.stop_record(authority)
            },
        );
    let page_fault =
        kagiroi_artifact_stream_host::initial_export_authority::observe_fatal_page_fault_after_pause(
            &pause,
            || {
                ensure!(
                    started.initial_export_observation_is_live(),
                    "IMAGE_FAILURE_RUNTIME_STOPPED"
                );
                custody.fatal_page_fault_failure(authority)
            },
        );
    let fork_rejection = super::observe_fork_rejection_after_pause(&pause, || {
        ensure!(
            started.initial_export_observation_is_live(),
            "IMAGE_FAILURE_RUNTIME_STOPPED"
        );
        custody.fork_rejection(authority)
    });
    let registers = pause.as_ref().ok().filter(|_| capture_failed).map(|_| {
        read_fixed_registers(&mut |cmd, args| {
            ensure!(
                started.initial_export_observation_is_live(),
                "IMAGE_FAILURE_RUNTIME_STOPPED"
            );
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .context("IMAGE_FAILURE_REGISTER_DEADLINE")?;
            let response =
                qmp.send_execute_with_response(cmd, args, "self-host final registers", remaining)?;
            response
                .get("return")
                .cloned()
                .context("IMAGE_FAILURE_REGISTER_RETURN")
        })
    });
    let record = json!({"schema":"kagiroi.self_host.terminal_observation.v1","capture_failed":capture_failed,"role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        "process_id":started.process_id,"process_start_identity_digest":hex::encode(started.process_start_identity_digest),
        "endpoint_binding_digest":hex::encode(started.endpoint_binding_digest),"kernel_sha256":hex::encode(authority.kernel_sha256()),
        "guest_resumed_after_read":false,"registers_text":registers.as_ref().and_then(|result|result.as_ref().ok()),
        "registers_error":registers.as_ref().and_then(|result|result.as_ref().err()).map(|error|error.to_string()),"observation":observation.detail,"timing":timing.detail,"kernel_stop":stop_record.detail,"fatal_page_fault":page_fault.detail,"fork_rejection":fork_rejection});
    for (name, raw) in [
        ("image-replacement-observer.bin", observation.raw),
        ("image-replacement-timing.bin", timing.raw),
        ("kernel-stop-record.bin", stop_record.raw),
        ("fatal-page-fault-failure.bin", page_fault.raw),
    ] {
        if let Some(bytes) = raw {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(directory.join(name))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("image-replacement-observer.json"))?;
    file.write_all(&serde_json::to_vec_pretty(&record)?)?;
    file.sync_all()?;
    File::open(directory)?.sync_all()?;
    pause
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_build_waits_for_the_same_published_primary_stop_across_live_polls() {
        use abi::stop_record as s;
        fn image(slot: [u64; s::STOP_SLOT_WORDS], boot: u64, tick: u64) -> Vec<u8> {
            let mut words = [0; s::WORDS];
            words[..s::HEADER_WORDS].copy_from_slice(&s::initial_header(
                s::build_flag::BOOT_IDENTITY_PRESENT | s::build_flag::PROGRESS_SLOTS,
            ));
            words[s::header::BOOT_IDENTITY] = boot;
            words[s::header::STOP_SEQ] = 1;
            let at = s::stop_slot_word(2);
            words[at..at + s::STOP_SLOT_WORDS].copy_from_slice(&slot);
            let progress = s::progress_slot_word(1);
            words[progress + s::progress::SEQ] = tick;
            words[progress + s::progress::PHASE] = s::ProgressPhase::Idle as u64;
            words[progress + s::progress::TICK] = tick;
            words.into_iter().flat_map(u64::to_le_bytes).collect()
        }
        let primary = s::StopRecordV1::new(
            1,
            s::StopClass::Invariant,
            2,
            41,
            77,
            1,
            s::StopDomain::ExecutionUserAccess,
            13,
            s::Arch::Aarch64,
        );
        let mut writing = primary.words();
        writing[s::slot::STATE] = 1;
        let now = Instant::now();
        let mut watch = SelfHostStopWatch::default();
        let mut poll = |sec, data| watch.observe(now + Duration::from_secs(sec), || data);
        assert_eq!(poll(0, Some(image([0; s::STOP_SLOT_WORDS], 7, 1))), None);
        assert_eq!(poll(2, Some(image(writing, 7, 2))), None);
        assert_eq!(poll(4, Some(image(primary.words(), 7, 3))), None);
        assert_eq!(poll(5, Some(image(primary.words(), 7, 4))), None);
        assert_eq!(poll(6, Some(image(primary.words(), 8, 5))), None);
        assert_eq!(poll(8, None), None);
        assert_eq!(poll(10, Some(image(primary.words(), 8, 6))), None);
        assert_eq!(poll(12, Some(image(primary.words(), 8, 7))), Some(primary));
        let secondary = s::StopRecordV1 {
            class: s::StopClass::Secondary,
            cause_core: Some(0),
            ..primary
        };
        let secondary = image(secondary.words(), 8, 8);
        assert!(s::decode(&secondary).is_ok());
        assert_eq!(poll(14, Some(secondary.clone())), None);
        assert_eq!(poll(16, Some(secondary)), None);
        assert_eq!(poll(18, Some(vec![0; s::BYTES])), None);
    }
    #[test]
    fn gpu_failure_snapshot_uses_only_fixed_commands_and_requires_paused_unique_cpus() {
        for bad in 0..3 {
            let mut calls = Vec::new();
            let result = observe_with(|name, args| {
                calls.push(name.to_owned());
                Ok(match name {
                    "stop" => json!({}),
                    "query-status" => {
                        json!({"running":bad==1,"status":if bad==1 {"running"} else {"paused"}})
                    }
                    "query-cpus-fast" => json!(
                        (0..4)
                            .map(|index| json!({"cpu-index":if bad==2 {0}else{index}}))
                            .collect::<Vec<_>>()
                    ),
                    "human-monitor-command" => {
                        assert_eq!(args, Some(json!({"command-line":"info registers -a"})));
                        json!("CPU#0 PC=00000000")
                    }
                    _ => panic!("unexpected command"),
                })
            });
            if bad == 0 {
                assert!(result.is_ok());
                assert_eq!(
                    calls,
                    vec![
                        "stop",
                        "query-status",
                        "query-cpus-fast",
                        "human-monitor-command"
                    ]
                );
            } else {
                assert!(result.is_err());
                assert!(!calls.iter().any(|s| s == "human-monitor-command"));
            }
        }
    }
    #[test]
    fn gpu_failure_snapshot_does_not_retry_unknown_stop() {
        let mut attempts = 0;
        assert!(
            observe_with(|_, _| {
                attempts += 1;
                anyhow::bail!("unknown stop")
            })
            .is_err()
        );
        assert_eq!(attempts, 1);
    }
}
