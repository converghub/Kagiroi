//! Exact one-shot key input for the fixed shell keyboard program.
//!
//! The capture worker may only request the next program step; the run loop,
//! which owns the exact-load QMP connection, sends that step's
//! `input-send-event` batches exactly as the program's window derived them. There is no caller-supplied key, device, head or
//! QMP text, no serial bridge and no replay: an unknown QMP effect, timeout or
//! out-of-order request poisons the port and fails the run closed.
use super::{ExactPrimarySerialRuntimeV1, ExactPrimarySerialStartedV1};
use crate::qemu::qmp::QmpConnection;
use anyhow::{Context, Result, bail, ensure};
use kagiroi_artifact_stream_host::shell_keyboard_input::PROGRAM_V2;
use kagiroi_artifact_stream_host::{
    FixedInputStepV1, InitialExportExecution, InitialExportRuntime, LoadedInitialExport,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Fixed guest/outer budget of the keyboard capture.
pub(crate) const SHELL_KEYBOARD_INPUT_CAPTURE_SECS: u64 = 180;
const QMP_BATCH_WAIT: Duration = Duration::from_secs(5);

/// The run's only input devices: the standard PCI input set behind the
/// virtio IOMMU, exactly as `run --pci-iommu-input` selects it.
pub(crate) fn append_device_args(args: &mut Vec<String>) -> Result<()> {
    // The probe owns this selection; a caller's `--pci-iommu-input` stays
    // refused in exact-load profiles.
    super::append_pci_iommu_input_workload(
        args,
        crate::env::arch::TargetArch::Aarch64,
        true,
        false,
        false,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PortStateV1 {
    Idle { next: usize },
    Requested { step: usize, batches: Vec<Value> },
    InFlight { step: usize },
    Completed { step: usize },
    Poisoned { reason: String },
}

#[derive(Debug)]
struct PortInnerV1 {
    state: PortStateV1,
    receipts: Vec<Value>,
    poison_reported: bool,
}

pub(crate) struct FixedKeyInputPortV1 {
    inner: Mutex<PortInnerV1>,
    changed: Condvar,
}

impl std::fmt::Debug for FixedKeyInputPortV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixedKeyInputPortV1")
            .finish_non_exhaustive()
    }
}

impl FixedKeyInputPortV1 {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(PortInnerV1 {
                state: PortStateV1::Idle { next: 0 },
                receipts: Vec::new(),
                poison_reported: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, PortInnerV1>> {
        self.inner
            .lock()
            .map_err(|_| anyhow::anyhow!("FIXED_KEY_INPUT_PORT_POISONED_LOCK"))
    }

    fn poison(inner: &mut PortInnerV1, reason: impl Into<String>) {
        if !matches!(inner.state, PortStateV1::Poisoned { .. }) {
            inner.state = PortStateV1::Poisoned {
                reason: reason.into(),
            };
        }
    }

    /// Worker side: request exactly the next step and wait for the run loop
    /// to report its exact QMP outcome.
    pub(crate) fn request(&self, input: &FixedInputStepV1, timeout: Duration) -> Result<()> {
        let step = input.step;
        let deadline = Instant::now()
            .checked_add(timeout)
            .context("FIXED_KEY_INPUT_DEADLINE_OVERFLOW")?;
        let mut inner = self.lock()?;
        match inner.state.clone() {
            PortStateV1::Idle { next } if next == step && step < PROGRAM_V2.len() => {
                inner.state = PortStateV1::Requested {
                    step,
                    batches: input.batches.clone(),
                };
            }
            PortStateV1::Poisoned { reason } => bail!("FIXED_KEY_INPUT_POISONED: {reason}"),
            _ => {
                Self::poison(&mut inner, "FIXED_KEY_INPUT_REPLAY_OR_OUT_OF_ORDER");
                self.changed.notify_all();
                bail!("FIXED_KEY_INPUT_REPLAY_OR_OUT_OF_ORDER");
            }
        }
        self.changed.notify_all();
        loop {
            match inner.state.clone() {
                PortStateV1::Completed { step: done } if done == step => {
                    inner.state = PortStateV1::Idle { next: step + 1 };
                    return Ok(());
                }
                PortStateV1::Poisoned { reason } => bail!("FIXED_KEY_INPUT_POISONED: {reason}"),
                _ => {}
            }
            let now = Instant::now();
            if now >= deadline {
                Self::poison(&mut inner, "FIXED_KEY_INPUT_TIMEOUT_UNKNOWN_EFFECT");
                self.changed.notify_all();
                bail!("FIXED_KEY_INPUT_TIMEOUT_UNKNOWN_EFFECT");
            }
            inner = self
                .changed
                .wait_timeout(inner, deadline - now)
                .map_err(|_| anyhow::anyhow!("FIXED_KEY_INPUT_PORT_POISONED_LOCK"))?
                .0;
        }
    }

    /// Run-loop side: execute a requested step once on the owned QMP.
    pub(crate) fn service(&self, qmp: &mut QmpConnection) -> Result<()> {
        let (step, batches) = {
            let mut inner = self.lock()?;
            match inner.state.clone() {
                PortStateV1::Requested { step, batches } => {
                    inner.state = PortStateV1::InFlight { step };
                    (step, batches)
                }
                PortStateV1::Poisoned { reason } if !inner.poison_reported => {
                    inner.poison_reported = true;
                    bail!("FIXED_KEY_INPUT_POISONED: {reason}");
                }
                _ => return Ok(()),
            }
        };
        let result = (|| -> Result<()> {
            for (index, batch) in batches.into_iter().enumerate() {
                {
                    let inner = self.lock()?;
                    ensure!(
                        inner.state == PortStateV1::InFlight { step },
                        "FIXED_KEY_INPUT_CANCELLED_MID_STEP"
                    );
                }
                let response = qmp
                    .send_fixed_input_event_batch_v1(
                        batch.clone(),
                        &format!("keyboard-input-step-{step}-batch-{index}"),
                        QMP_BATCH_WAIT,
                    )
                    .context("FIXED_KEY_INPUT_QMP_UNKNOWN_EFFECT")?;
                let exact = response.as_object().is_some_and(|object| {
                    object.len() == 1 && object.get("return") == Some(&json!({}))
                });
                ensure!(exact, "FIXED_KEY_INPUT_QMP_RESPONSE_UNEXPECTED: {response}");
                let mut inner = self.lock()?;
                inner.receipts.push(json!({"step":step,"batch":index,
                    "arguments_sha256":format!("{:x}", Sha256::digest(serde_json::to_vec(&batch)?)),
                    "response":response}));
            }
            Ok(())
        })();
        let mut inner = self.lock()?;
        match result {
            Ok(()) if inner.state == (PortStateV1::InFlight { step }) => {
                inner.state = PortStateV1::Completed { step };
                self.changed.notify_all();
                Ok(())
            }
            Ok(()) => {
                inner.poison_reported = true;
                self.changed.notify_all();
                bail!("FIXED_KEY_INPUT_CANCELLED_MID_STEP")
            }
            Err(error) => {
                Self::poison(&mut inner, format!("{error:#}"));
                inner.poison_reported = true;
                self.changed.notify_all();
                Err(error)
            }
        }
    }

    /// Diagnostic record of what the run loop actually sent and received.
    pub(crate) fn receipt_json(&self) -> Value {
        match self.inner.lock() {
            Ok(inner) => json!({"schema":"kagiroi.displayos.shell_keyboard_input_key_port.v1",
                "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
                "keyboard":kagiroi_artifact_stream_host::shell_keyboard_input::KEYBOARD,
                "state":format!("{:?}", inner.state),
                "batches":inner.receipts}),
            Err(_) => json!({"state":"lock_poisoned","acceptance_eligible":false}),
        }
    }
}

pub(crate) struct KeyboardInputRuntimeV1 {
    pub(crate) runtime: Arc<ExactPrimarySerialRuntimeV1>,
    pub(crate) port: Arc<FixedKeyInputPortV1>,
}

#[derive(Clone)]
pub(crate) struct KeyboardInputStartedV1 {
    inner: ExactPrimarySerialStartedV1,
    port: Arc<FixedKeyInputPortV1>,
}

impl InitialExportRuntime for KeyboardInputRuntimeV1 {
    type Started = KeyboardInputStartedV1;
    fn wait_started(&self, deadline: Instant, stop: &AtomicBool) -> Result<Self::Started> {
        let inner = self
            .runtime
            .wait_started(deadline, stop)
            .map_err(anyhow::Error::msg)?;
        Ok(KeyboardInputStartedV1 {
            inner,
            port: self.port.clone(),
        })
    }
}

impl InitialExportExecution for KeyboardInputStartedV1 {
    fn initial_export_observation_is_live(&self) -> bool {
        self.inner.initial_export_observation_is_live()
    }
    fn initial_export_authority(&self) -> Option<&dyn LoadedInitialExport> {
        self.inner
            .initial_export_authority()
            .map(|a| a as &dyn LoadedInitialExport)
    }
    fn process_id(&self) -> u32 {
        self.inner.process_id
    }
    fn process_start_identity_digest(&self) -> [u8; 32] {
        self.inner.process_start_identity_digest
    }
    fn endpoint_binding_digest(&self) -> [u8; 32] {
        self.inner.endpoint_binding_digest
    }
    fn execution_epoch(&self) -> Instant {
        self.inner.execution_epoch()
    }
    fn write_serial_bounded(&self, _payload: &[u8], _timeout: Duration) -> Result<()> {
        bail!("SHELL_KEYBOARD_INPUT_SERIAL_INPUT_FORBIDDEN")
    }
    fn send_fixed_input_step(&self, input: &FixedInputStepV1, timeout: Duration) -> Result<()> {
        ensure!(
            self.inner.initial_export_observation_is_live(),
            "SHELL_KEYBOARD_INPUT_RUN_NOT_LIVE"
        );
        self.port.request(input, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(step: usize) -> FixedInputStepV1 {
        FixedInputStepV1 {
            step,
            batches: Vec::new(),
        }
    }

    #[test]
    fn port_releases_each_step_once_in_order_and_poisons_on_replay() {
        let port = Arc::new(FixedKeyInputPortV1::new());
        // Out of order: step 1 before step 0.
        assert!(port.request(&step(1), Duration::from_millis(10)).is_err());
        assert!(
            port.request(&step(0), Duration::from_millis(10)).is_err(),
            "sticky"
        );
        let fresh = Arc::new(FixedKeyInputPortV1::new());
        let worker = {
            let fresh = fresh.clone();
            std::thread::spawn(move || fresh.request(&step(0), Duration::from_secs(5)))
        };
        // Simulate the run loop completing step 0 without QMP.
        loop {
            let mut inner = fresh.inner.lock().unwrap();
            if inner.state
                == (PortStateV1::Requested {
                    step: 0,
                    batches: Vec::new(),
                })
            {
                inner.state = PortStateV1::Completed { step: 0 };
                fresh.changed.notify_all();
                break;
            }
            drop(inner);
            std::thread::sleep(Duration::from_millis(1));
        }
        worker.join().unwrap().unwrap();
        assert_eq!(
            fresh.inner.lock().unwrap().state,
            PortStateV1::Idle { next: 1 }
        );
        assert!(
            fresh.request(&step(0), Duration::from_millis(10)).is_err(),
            "replay"
        );
    }

    #[test]
    fn unserviced_request_times_out_as_unknown_effect_and_stays_poisoned() {
        let port = FixedKeyInputPortV1::new();
        let error = port
            .request(&step(0), Duration::from_millis(20))
            .unwrap_err();
        assert!(error.to_string().contains("TIMEOUT_UNKNOWN_EFFECT"));
        assert!(port.request(&step(1), Duration::from_millis(1)).is_err());
        assert!(
            port.receipt_json()["state"]
                .as_str()
                .unwrap()
                .contains("Poisoned")
        );
    }

    #[test]
    fn devices_are_the_standard_pci_input_set_and_nothing_else() {
        let mut args = Vec::new();
        append_device_args(&mut args).unwrap();
        let devices: Vec<_> = args.chunks_exact(2).map(|pair| pair[1].as_str()).collect();
        assert!(devices.iter().any(|d| d.starts_with("virtio-iommu-pci")));
        assert!(
            devices
                .iter()
                .any(|d| d.starts_with("virtio-keyboard-pci") && d.contains("iommu_platform=on"))
        );
        // No MMIO input, which the standard build cannot own, and no display binding.
        assert!(
            args.iter()
                .all(|a| !a.contains("-device,") && !a.contains("display="))
        );
        // The set is appended once; composing it with caller devices is refused.
        assert!(append_device_args(&mut args).is_err());
    }
}
