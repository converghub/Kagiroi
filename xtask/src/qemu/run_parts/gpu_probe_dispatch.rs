//! Fixed GPU diagnostic dispatch on the already owned exact-load QEMU run.
//! JSON observations are data. Only the runner's live loaded owner can admit.
use super::{
    ExactPrimarySerialRuntimeV1, ExactPrimarySerialStartedV1, InitialExportAuthorityLoadedV1,
};
use abi::proof::Digest256;
use anyhow::{Context, Result, bail, ensure};
use kagiroi_artifact_stream_host::{
    InitialExportExecution, InitialExportRuntime, LoadedInitialExport,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

#[cfg(test)]
const GPU_PROBE_COMMAND: &[u8] = b"route 0\nspawn gpu-probe\n";
const GPU_ID: &str = "kagiroi-gpu-probe";
const GPU_PATH: &str = "/machine/peripheral/kagiroi-gpu-probe";
const MAX_KEX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct GpuProbeRun {
    mode: abi::gpu_arm::Mode,
    image: File,
    image_identity: (u64, u64, u64),
    image_sha256: [u8; 32],
    image_digest: Digest256,
    admission: Mutex<Admission>,
    diagnostic: Mutex<Value>,
}
#[derive(Debug)]
enum Admission {
    Unattempted,
    Attempted,
    Loaded(AdmittedGpuDiagnosticDispatchV1),
    Consumed,
}
/// Never Clone/Serde and never constructed from a report or a boolean.
#[derive(Debug)]
struct AdmittedGpuDiagnosticDispatchV1 {
    mode: abi::gpu_arm::Mode,
    process_id: u32,
    process_start_digest: [u8; 32],
    kernel_sha256: [u8; 32],
    device: Value,
}
impl GpuProbeRun {
    pub(crate) fn from_build_image(
        path: &Path,
        arch: crate::TargetArch,
        mode: abi::gpu_arm::Mode,
    ) -> Result<Arc<Self>> {
        let image = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let metadata = image.metadata()?;
        ensure!(
            metadata.is_file() && metadata.len() > 0 && metadata.len() <= MAX_KEX_BYTES,
            "GPU_PROBE_KEX_SIZE_INVALID"
        );
        let image_identity = (metadata.dev(), metadata.ino(), metadata.len());
        let mut bytes = vec![0; metadata.len() as usize];
        image.read_exact_at(&mut bytes, 0)?;
        let digest = crate::cmd::kex::verified_build_file(&bytes, arch)?;
        let holder = Arc::new(Self {
            mode,
            image,
            image_identity,
            image_sha256: digest.file_sha256,
            image_digest: digest.image,
            admission: Mutex::new(Admission::Unattempted),
            diagnostic: Mutex::new(Value::Null),
        });
        holder.revalidate_image()?;
        Ok(holder)
    }
    pub(crate) fn mode(&self) -> abi::gpu_arm::Mode {
        self.mode
    }
    pub(crate) fn image_digest(&self) -> Digest256 {
        self.image_digest
    }
    fn revalidate_image(&self) -> Result<()> {
        let m = self.image.metadata()?;
        ensure!(
            (m.dev(), m.ino(), m.len()) == self.image_identity,
            "GPU_PROBE_RETAINED_KEX_IDENTITY_CHANGED"
        );
        let mut bytes = vec![0; m.len() as usize];
        self.image.read_exact_at(&mut bytes, 0)?;
        ensure!(
            <[u8; 32]>::from(Sha256::digest(&bytes)) == self.image_sha256,
            "GPU_PROBE_RETAINED_KEX_BYTES_CHANGED"
        );
        let after = self.image.metadata()?;
        ensure!(
            (after.dev(), after.ino(), after.len()) == self.image_identity,
            "GPU_PROBE_RETAINED_KEX_IDENTITY_CHANGED"
        );
        Ok(())
    }
    /// Called only in exact_gate, while this QMP and actual loaded owner still
    /// refer to the paused, live child. No caller-supplied command is accepted.
    pub(super) fn admit_paused(
        &self,
        loaded: &InitialExportAuthorityLoadedV1,
        pid: u32,
        start: &str,
        qmp: &mut crate::qemu::qmp::QmpConnection,
    ) -> Result<()> {
        let mut state = self
            .admission
            .lock()
            .map_err(|_| anyhow::anyhow!("GPU_PROBE_ADMISSION_POISONED"))?;
        ensure!(
            matches!(*state, Admission::Unattempted),
            "GPU_PROBE_ADMISSION_REPLAY"
        );
        *state = Admission::Attempted;
        ensure!(
            loaded.matches_process(pid, start),
            "GPU_PROBE_LOADED_PROCESS_MISMATCH"
        );
        self.revalidate_image()?;
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(5))
            .context("GPU_PROBE_QMP_DEADLINE_OVERFLOW")?;
        let mut query = |command: &str, args: Option<Value>| -> Result<Value> {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .context("GPU_PROBE_QMP_DEADLINE")?;
            let response = qmp.send_execute_with_response(
                command,
                args,
                "gpu diagnostic admission",
                remaining,
            )?;
            ensure!(Instant::now() < deadline, "GPU_PROBE_QMP_DEADLINE");
            response
                .get("return")
                .cloned()
                .context("GPU_PROBE_QMP_RETURN_MISSING")
        };
        let pci = query("query-pci", None)?;
        let realized = query(
            "qom-get",
            Some(json!({"path":GPU_PATH,"property":"realized"})),
        )?;
        let iommu = query(
            "qom-get",
            Some(json!({"path":GPU_PATH,"property":"iommu_platform"})),
        )?;
        let device = validate_device(&pci, &realized, &iommu)?;
        *self
            .diagnostic
            .lock()
            .map_err(|_| anyhow::anyhow!("GPU_PROBE_DIAGNOSTIC_POISONED"))? = json!({
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "mode": match self.mode { abi::gpu_arm::Mode::CpuClose => "cpu-close", abi::gpu_arm::Mode::ArmClose => "arm-close", abi::gpu_arm::Mode::MappedDmaClose => "mapped-dma-close", abi::gpu_arm::Mode::ScanoutClose=>"scanout-close",abi::gpu_arm::Mode::NegativeFaultClose=>"negative-fault-close",abi::gpu_arm::Mode::FrameCycleClose=>"frame-cycle-close" },
            "qemu_pid":pid,"process_start_digest":hex::encode(process_digest(start)),
            "kernel_sha256":hex::encode(loaded.kernel_sha256()),"image_digest":hex::encode(self.image_digest.0),
            "image_file_sha256":hex::encode(self.image_sha256),"device":device});
        *state = Admission::Loaded(AdmittedGpuDiagnosticDispatchV1 {
            mode: self.mode,
            process_id: pid,
            process_start_digest: process_digest(start),
            kernel_sha256: loaded.kernel_sha256(),
            device,
        });
        Ok(())
    }
    fn take_for(
        &self,
        started: &ExactPrimarySerialStartedV1,
    ) -> Result<AdmittedGpuDiagnosticDispatchV1> {
        let mut state = self
            .admission
            .lock()
            .map_err(|_| anyhow::anyhow!("GPU_PROBE_ADMISSION_POISONED"))?;
        let Admission::Loaded(admitted) = std::mem::replace(&mut *state, Admission::Consumed)
        else {
            bail!("GPU_PROBE_DISPATCH_NOT_ADMITTED_OR_REPLAY");
        };
        ensure!(
            admitted.mode == self.mode
                && started.initial_export_observation_is_live()
                && started.mapped_executable_identity_verified
                && started.process_id == admitted.process_id
                && started.process_start_identity_digest == admitted.process_start_digest
                && started
                    .initial_export_authority()
                    .is_some_and(|a| a.kernel_sha256() == admitted.kernel_sha256),
            "GPU_PROBE_STARTED_OWNER_MISMATCH"
        );
        self.revalidate_image()?;
        Ok(admitted)
    }
    pub(crate) fn diagnostic_binding(&self) -> Value {
        self.diagnostic
            .lock()
            .map(|v| v.clone())
            .unwrap_or(Value::Null)
    }
    pub(crate) fn append_device_args(&self, args: &mut Vec<String>) {
        args.extend([
            "-device".to_owned(),
            "virtio-iommu-pci,addr=0x2,boot-bypass=off,granule=4k".to_owned(),
            "-device".to_owned(),
            probe_gpu_device(),
        ]);
    }
}
/// The head QEMU reports for the probe endpoint. The probe is a second GPU,
/// not the display: its frames are a fixed 320x240 and no framebuffer is built
/// for it, so it follows no display size. The value is the one QEMU chose by
/// default when none was passed; naming it keeps GET_DISPLAY_INFO the same if
/// that default ever moves.
const PROBE_HEAD: (u32, u32) = (1280, 800);
fn probe_gpu_device() -> String {
    format!(
        "virtio-gpu-pci,id=kagiroi-gpu-probe,addr=0x3,iommu_platform=on,xres={},yres={}",
        PROBE_HEAD.0, PROBE_HEAD.1
    )
}
fn process_digest(start: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"kagiroi.qemu.process_start_identity.v1\0")
        .chain_update((start.len() as u64).to_le_bytes())
        .chain_update(start.as_bytes())
        .finalize()
        .into()
}
fn validate_device(pci: &Value, realized: &Value, iommu: &Value) -> Result<Value> {
    ensure!(
        realized.as_bool() == Some(true) && iommu.as_bool() == Some(true),
        "GPU_PROBE_QOM_PROPERTY_INVALID"
    );
    let buses = pci.as_array().context("GPU_PROBE_PCI_ARRAY_REQUIRED")?;
    let mut matches = Vec::new();
    for bus in buses {
        for device in bus["devices"]
            .as_array()
            .context("GPU_PROBE_PCI_DEVICES_REQUIRED")?
        {
            // The fixed workload has no bridges. Reject hidden secondary candidates.
            ensure!(
                device.get("pci_bridge").is_none(),
                "GPU_PROBE_PCI_BRIDGE_UNEXPECTED"
            );
            if device["id"]["vendor"].as_u64() == Some(0x1af4)
                && device["id"]["device"].as_u64() == Some(0x1050)
                || device["qdev_id"].as_str() == Some(GPU_ID)
            {
                matches.push((bus, device));
            }
        }
    }
    ensure!(matches.len() == 1, "GPU_PROBE_PCI_GPU_AMBIGUOUS_OR_MISSING");
    let (bus, dev) = matches[0];
    ensure!(
        bus["bus"].as_u64() == Some(0)
            && dev["bus"].as_u64() == Some(0)
            && dev["slot"].as_u64() == Some(3)
            && dev["function"].as_u64() == Some(0)
            && dev["id"]["vendor"].as_u64() == Some(0x1af4)
            && dev["id"]["device"].as_u64() == Some(0x1050)
            && dev["qdev_id"].as_str() == Some(GPU_ID),
        "GPU_PROBE_PCI_GPU_IDENTITY_INVALID"
    );
    Ok(
        json!({"qom_path":GPU_PATH,"qdev_id":GPU_ID,"bus":0,"slot":3,"function":0,"endpoint":24,
        "vendor":0x1af4,"device":0x1050,"realized":true,"iommu_platform":true}),
    )
}

pub(crate) struct GpuProbeRuntime {
    runtime: Arc<ExactPrimarySerialRuntimeV1>,
    run: Arc<GpuProbeRun>,
    timeout: Duration,
}
impl GpuProbeRuntime {
    pub(crate) fn new(
        runtime: Arc<ExactPrimarySerialRuntimeV1>,
        run: Arc<GpuProbeRun>,
        timeout: Duration,
    ) -> Self {
        Self {
            runtime,
            run,
            timeout,
        }
    }
}
struct DispatchState {
    attempted: bool,
    succeeded: bool,
}
impl DispatchState {
    fn once(
        &mut self,
        mode: abi::gpu_arm::Mode,
        payload: &[u8],
        deadline: Instant,
        timeout: Duration,
        validate: impl FnOnce() -> Result<()>,
        write: impl FnOnce(Duration) -> Result<()>,
    ) -> Result<()> {
        ensure!(!self.attempted, "GPU_PROBE_DISPATCH_REPLAY");
        self.attempted = true;
        ensure!(
            payload == mode.command(),
            "GPU_PROBE_FIXED_COMMAND_REQUIRED"
        );
        validate()?;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("GPU_PROBE_DISPATCH_DEADLINE")?;
        write(timeout.min(remaining))?;
        ensure!(Instant::now() < deadline, "GPU_PROBE_DISPATCH_DEADLINE");
        self.succeeded = true;
        Ok(())
    }
}
#[derive(Clone)]
pub(crate) struct GpuProbeStarted {
    inner: ExactPrimarySerialStartedV1,
    run: Arc<GpuProbeRun>,
    admitted: Arc<AdmittedGpuDiagnosticDispatchV1>,
    dispatch: Arc<Mutex<DispatchState>>,
    deadline: Instant,
}
impl InitialExportRuntime for GpuProbeRuntime {
    type Started = GpuProbeStarted;
    fn wait_started(&self, deadline: Instant, stop: &AtomicBool) -> Result<Self::Started> {
        let inner = self
            .runtime
            .wait_started(deadline, stop)
            .map_err(anyhow::Error::msg)?;
        let admitted = self.run.take_for(&inner)?;
        let deadline = inner
            .execution_epoch()
            .checked_add(self.timeout)
            .context("GPU_PROBE_EXECUTION_DEADLINE_OVERFLOW")?;
        ensure!(Instant::now() < deadline, "GPU_PROBE_EXECUTION_DEADLINE");
        Ok(GpuProbeStarted {
            inner,
            run: self.run.clone(),
            admitted: Arc::new(admitted),
            dispatch: Arc::new(Mutex::new(DispatchState {
                attempted: false,
                succeeded: false,
            })),
            deadline,
        })
    }
}
impl InitialExportExecution for GpuProbeStarted {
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
    fn write_serial_bounded(&self, payload: &[u8], timeout: Duration) -> Result<()> {
        let mut state = self
            .dispatch
            .lock()
            .map_err(|_| anyhow::anyhow!("GPU_PROBE_DISPATCH_POISONED"))?;
        state.once(
            self.admitted.mode,
            payload,
            self.deadline,
            timeout,
            || {
                ensure!(
                    self.inner.initial_export_observation_is_live()
                        && self.inner.process_id == self.admitted.process_id
                        && self.inner.process_start_identity_digest
                            == self.admitted.process_start_digest
                        && self
                            .inner
                            .initial_export_authority()
                            .is_some_and(|a| a.kernel_sha256() == self.admitted.kernel_sha256)
                        && self.admitted.device["endpoint"] == 24,
                    "GPU_PROBE_RUNTIME_OWNER_CHANGED"
                );
                self.run.revalidate_image()
            },
            |budget| {
                self.inner
                    .write_serial_bounded(payload, budget)
                    .map_err(anyhow::Error::msg)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_probe_endpoint_names_the_head_qemu_used_to_default_to() {
        assert_eq!(
            probe_gpu_device(),
            "virtio-gpu-pci,id=kagiroi-gpu-probe,addr=0x3,iommu_platform=on,xres=1280,yres=800"
        );
    }
    fn pci() -> Value {
        json!([{"bus":0,"devices":[{"bus":0,"slot":3,"function":0,"qdev_id":GPU_ID,"id":{"vendor":0x1af4,"device":0x1050}}]}])
    }
    #[test]
    fn cpu_and_arm_mode_each_consume_only_their_exact_one_shot_command() {
        for mode in [abi::gpu_arm::Mode::CpuClose, abi::gpu_arm::Mode::ArmClose] {
            let other = if mode == abi::gpu_arm::Mode::CpuClose {
                abi::gpu_arm::Mode::ArmClose
            } else {
                abi::gpu_arm::Mode::CpuClose
            };
            let mut wrong = DispatchState {
                attempted: false,
                succeeded: false,
            };
            assert!(
                wrong
                    .once(
                        mode,
                        other.command(),
                        Instant::now() + Duration::from_secs(1),
                        Duration::from_secs(1),
                        || Ok(()),
                        |_| panic!("wrong-mode send")
                    )
                    .is_err()
            );
            assert!(
                wrong
                    .once(
                        mode,
                        mode.command(),
                        Instant::now() + Duration::from_secs(1),
                        Duration::from_secs(1),
                        || Ok(()),
                        |_| panic!("consumed admission")
                    )
                    .is_err()
            );
            let mut exact = DispatchState {
                attempted: false,
                succeeded: false,
            };
            exact
                .once(
                    mode,
                    mode.command(),
                    Instant::now() + Duration::from_secs(1),
                    Duration::from_secs(1),
                    || Ok(()),
                    |_| Ok(()),
                )
                .unwrap();
            assert!(exact.succeeded);
        }
    }

    #[test]
    fn gpu_probe_dispatch_attempt_is_consumed_on_unknown_wrong_command_and_expiry() {
        for fault in 0..4 {
            let mut state = DispatchState {
                attempted: false,
                succeeded: false,
            };
            let deadline = if fault == 1 {
                Instant::now() - Duration::from_secs(1)
            } else {
                Instant::now() + Duration::from_secs(1)
            };
            let payload = if fault == 2 {
                b"other".as_slice()
            } else {
                GPU_PROBE_COMMAND
            };
            let writes = std::cell::Cell::new(0);
            let result = state.once(
                abi::gpu_arm::Mode::CpuClose,
                payload,
                deadline,
                Duration::from_secs(1),
                || {
                    if fault == 3 {
                        bail!("owner lost")
                    } else {
                        Ok(())
                    }
                },
                |_| {
                    writes.set(writes.get() + 1);
                    bail!("partial write unknown")
                },
            );
            assert!(result.is_err());
            assert!(state.attempted);
            assert!(!state.succeeded);
            assert_eq!(writes.get(), if fault == 0 { 1 } else { 0 });
            assert!(
                state
                    .once(
                        abi::gpu_arm::Mode::CpuClose,
                        GPU_PROBE_COMMAND,
                        Instant::now() + Duration::from_secs(1),
                        Duration::from_secs(1),
                        || Ok(()),
                        |_| Ok(())
                    )
                    .is_err()
            );
        }
        let mut state = DispatchState {
            attempted: false,
            succeeded: false,
        };
        state
            .once(
                abi::gpu_arm::Mode::CpuClose,
                GPU_PROBE_COMMAND,
                Instant::now() + Duration::from_secs(1),
                Duration::from_secs(1),
                || Ok(()),
                |_| Ok(()),
            )
            .unwrap();
        assert!(state.succeeded);
    }
    #[test]
    fn gpu_probe_admission_requires_exact_actual_pci_and_boolean_properties() {
        assert!(validate_device(&pci(), &json!(true), &json!(true)).is_ok());
        for value in [Value::Null, json!(false), json!(1), json!("true")] {
            assert!(validate_device(&pci(), &value, &json!(true)).is_err());
            assert!(validate_device(&pci(), &json!(true), &value).is_err());
        }
        for (key, value) in [
            ("bus", json!(1)),
            ("slot", json!(2)),
            ("function", json!(1)),
            ("qdev_id", json!("other")),
        ] {
            let mut p = pci();
            p[0]["devices"][0][key] = value;
            assert!(validate_device(&p, &json!(true), &json!(true)).is_err());
        }
        let mut p = pci();
        let extra = p[0]["devices"][0].clone();
        p[0]["devices"].as_array_mut().unwrap().push(extra);
        assert!(validate_device(&p, &json!(true), &json!(true)).is_err());
        let mut p = pci();
        p[0]["devices"][0]["pci_bridge"] = json!({"devices":[]});
        assert!(validate_device(&p, &json!(true), &json!(true)).is_err());
    }
}
