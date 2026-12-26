//! Read-only fixed-device images on the runner's retained QMP connection.
//! An image never alters the guest/ArtifactStream verdict or creates authority.
use super::{ExactPrimarySerialRuntimeV1, ExactPrimarySerialStartedV1};
use anyhow::{Context, Result, ensure};
use image::{
    ColorType, ImageEncoder,
    codecs::{
        png::PngEncoder,
        pnm::{PnmDecoder, PnmSubtype, SampleEncoding},
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
const MAX_SAMPLES: u16 = 256;
const MAX_RAW_BYTES: u64 = 4 * 1024 * 1024;
const QUIT_MARGIN: Duration = Duration::from_secs(5);
use libos_common::display_size::DisplaySize;
/// Largest raw file read for one Dawn scanout: never less than the limit the
/// fixed display used, and large enough for the P6 dump of a larger one.
fn dawn_raw_bytes_limit(display: DisplaySize) -> u64 {
    display.ppm_bytes_limit().max(MAX_RAW_BYTES)
}
const DAWN_INPUT_QMP_WAIT: Duration = Duration::from_secs(2);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObserverState {
    Capturing,
    QuiescedForQuit,
    Invalidated,
}
#[derive(Debug)]
pub(crate) struct ScanoutVisuals {
    directory: PathBuf,
    next: Instant,
    attempts: u16,
    state: ObserverState,
    records: Vec<Value>,
    binding: Option<Value>,
}
impl ScanoutVisuals {
    pub(crate) fn new(directory: &Path) -> Result<Self> {
        ensure!(
            directory.is_dir() && !directory.is_symlink(),
            "GPU_VISUAL_DIRECTORY_INVALID"
        );
        let directory = directory.canonicalize()?.join("scanout-images");
        fs::create_dir(&directory)?;
        Ok(Self {
            directory,
            next: Instant::now(),
            attempts: 0,
            state: ObserverState::Capturing,
            records: Vec::new(),
            binding: None,
        })
    }
    pub(crate) fn tick(
        &mut self,
        qmp: &mut crate::qemu::qmp::QmpConnection,
        runtime: &ExactPrimarySerialRuntimeV1,
        timeout: Duration,
    ) -> Result<()> {
        self.run_sample(|observer| observer.sample(qmp, runtime, timeout))
    }
    fn run_sample(&mut self, sample: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        if self.state != ObserverState::Capturing
            || self.attempts >= MAX_SAMPLES
            || Instant::now() < self.next
        {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_millis(100);
        self.attempts += 1;
        if let Err(error) = sample(self) {
            self.state = ObserverState::Invalidated;
            self.records.push(json!({"attempt":self.attempts,"transport_or_image_error":format!("{error:#}"),"resubmitted":false}));
            return Err(error);
        }
        Ok(())
    }
    pub(crate) fn quiesce_before_quit(&mut self) {
        if self.state == ObserverState::Capturing {
            self.state = ObserverState::QuiescedForQuit;
        }
    }
    fn sample(
        &mut self,
        qmp: &mut crate::qemu::qmp::QmpConnection,
        runtime: &ExactPrimarySerialRuntimeV1,
        timeout: Duration,
    ) -> Result<()> {
        let (started, binding) = scanout_owner(runtime)?;
        if let Some(old) = self.binding.as_ref() {
            ensure!(old == &binding, "GPU_VISUAL_OWNER_CHANGED");
        } else {
            self.binding = Some(binding);
        }
        let deadline = scanout_deadline(&started, timeout)?;
        let budget = deadline
            .checked_duration_since(Instant::now())
            .context("GPU_VISUAL_DEADLINE")?
            .min(Duration::from_millis(250));
        let path = self
            .directory
            .join(format!("scanout-{:03}.ppm", self.attempts));
        ensure!(!path.exists(), "GPU_VISUAL_OUTPUT_EXISTS");
        let response = qmp.send_execute_with_response_allow_error(
            "screendump",
            Some(json!({"device":"kagiroi-gpu-probe","head":0,"filename":path})),
            "fixed GPU scanout diagnostic",
            budget,
        )?;
        if let Some(error) = response.get("error") {
            self.records.push(json!({"attempt":self.attempts,"known_qmp_error":error,"elapsed_ms":started.execution_epoch().elapsed().as_millis()}));
            return Ok(()); // A completed read-only query; no device effect/retry/acceptance.
        }
        ensure!(
            response.get("return").is_some(),
            "GPU_VISUAL_QMP_RETURN_MISSING"
        );
        let (file, raw) = read_scanout_raw(&path, MAX_RAW_BYTES)?;
        let dimensions = image::io::Reader::new(std::io::Cursor::new(&raw))
            .with_guessed_format()?
            .into_dimensions()?;
        if dimensions != (320, 240) {
            self.records.push(json!({"attempt":self.attempts,"width":dimensions.0,"height":dimensions.1,"fixed_guest_frame":false}));
            fs::remove_file(path)?; // Only this attempt's newly created diagnostic output.
            return Ok(());
        }
        let pixels = image::load_from_memory(&raw)?.to_rgb8();
        let (rgb, bgra) = pixel_digests(pixels.as_raw())?;
        let png = path.with_extension("png");
        pixels.save(&png)?;
        file.sync_all()?;
        File::open(&png)?.sync_all()?;
        self.records.push(json!({"attempt":self.attempts,"elapsed_ms":started.execution_epoch().elapsed().as_millis(),"width":320,"height":240,
            "raw_path":path,"png_path":png,"raw_sha256":hex::encode(Sha256::digest(&raw)),
            "png_sha256":hex::encode(Sha256::digest(fs::read(&png)?)),"rgb_sha256":rgb,"opaque_bgra_sha256":bgra,
            "cursor_pixels_included":false,"guest_rendering_proven":false,"gpu_acceleration_proven":false}));
        Ok(())
    }
    pub(crate) fn finish(&self) -> Result<()> {
        let value = json!({"schema":"kagiroi.gpu_scanout_images_diagnostic.v1","role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,"host_descendant_containment_claim":false,
            "images_can_satisfy_primary_verdict":false,"device":"kagiroi-gpu-probe","head":0,"binding":self.binding,
            "attempts":self.attempts,"sample_limit":MAX_SAMPLES,"observer_stopped_on_unknown":self.state==ObserverState::Invalidated,"observer_state":match self.state {ObserverState::Capturing=>"capturing",ObserverState::QuiescedForQuit=>"quiesced_for_quit",ObserverState::Invalidated=>"invalidated"},"records":self.records});
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(self.directory.join("images.json"))?;
        file.write_all(&serde_json::to_vec_pretty(&value)?)?;
        file.sync_all()?;
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}
fn scanout_owner(
    runtime: &ExactPrimarySerialRuntimeV1,
) -> Result<(ExactPrimarySerialStartedV1, Value)> {
    let stop = AtomicBool::new(false);
    let started = runtime
        .wait_started(Instant::now(), &stop)
        .map_err(anyhow::Error::msg)?;
    ensure!(
        started.initial_export_observation_is_live(),
        "GPU_VISUAL_RUNTIME_STOPPED"
    );
    let owner = started
        .initial_export_authority()
        .context("GPU_VISUAL_OWNER_MISSING")?;
    let binding = json!({
        "qemu_pid": started.process_id,
        "process_start_identity_digest": hex::encode(started.process_start_identity_digest),
        "kernel_sha256": hex::encode(owner.kernel_sha256()),
        "endpoint_binding_digest": hex::encode(started.endpoint_binding_digest),
    });
    Ok((started, binding))
}

fn scanout_deadline(started: &ExactPrimarySerialStartedV1, timeout: Duration) -> Result<Instant> {
    started
        .execution_epoch()
        .checked_add(
            timeout
                .checked_sub(QUIT_MARGIN)
                .context("GPU_VISUAL_QUIT_MARGIN")?,
        )
        .context("GPU_VISUAL_DEADLINE")
}

fn read_scanout_raw(path: &Path, limit: u64) -> Result<(File, Vec<u8>)> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.nlink() == 1 && before.len() <= limit,
        "GPU_VISUAL_RAW_SIZE_INVALID"
    );
    let mut raw = Vec::with_capacity(before.len() as usize);
    (&mut file).take(before.len() + 1).read_to_end(&mut raw)?;
    let after = file.metadata()?;
    ensure!(
        raw.len() as u64 == before.len()
            && before.len() == after.len()
            && before.nlink() == after.nlink()
            && before.mtime() == after.mtime()
            && before.mtime_nsec() == after.mtime_nsec()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec(),
        "GPU_VISUAL_RAW_CHANGED"
    );
    Ok((file, raw))
}

fn new_dawn_scanout_directory(artifact_dir: &Path) -> Result<PathBuf> {
    let metadata = artifact_dir.symlink_metadata()?;
    ensure!(
        metadata.is_dir() && metadata.mode() & 0o022 == 0,
        "DAWN_SCANOUT_ARTIFACT_DIRECTORY_INVALID"
    );
    let directory = artifact_dir.canonicalize()?.join("dawn-scanout");
    DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .context("DAWN_SCANOUT_OUTPUT_DIRECTORY_NOT_FRESH")?;
    Ok(directory)
}

fn dawn_ppm_rgb(raw: &[u8], display: DisplaySize) -> Result<&[u8]> {
    let (rgb, header) = PnmDecoder::new(raw)
        .context("DAWN_SCANOUT_INVALID_PPM")?
        .into_inner();
    ensure!(
        header.subtype() == PnmSubtype::Pixmap(SampleEncoding::Binary)
            && header.width() == display.width
            && header.height() == display.height
            && header.maximal_sample() == 255
            && rgb.len() as u64 == display.rgb_bytes(),
        "DAWN_SCANOUT_INVALID_PPM"
    );
    let first = &rgb[..3];
    ensure!(
        rgb.chunks_exact(3).any(|pixel| pixel != first),
        "DAWN_SCANOUT_UNIFORM_PIXELS"
    );
    Ok(rgb)
}

/// Run the validated schedule on the exact QMP connection after the guest's
/// acknowledged first present. A failed or ambiguous request stops all steps.
pub(crate) fn capture_dawn_scanout(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    runtime: &ExactPrimarySerialRuntimeV1,
    timeout: Duration,
    artifact_dir: &Path,
    program: &crate::qemu::dawn_script::Program,
    devices: crate::qemu::qmp::DawnInputDevices,
) -> Result<Value> {
    use crate::qemu::dawn_script::Action;
    let (started, binding) = scanout_owner(runtime)?;
    let deadline = scanout_deadline(&started, timeout)?;
    let directory = new_dawn_scanout_directory(artifact_dir)?;
    let mut frames = Vec::new();
    let origin = started.execution_epoch().elapsed().as_millis();
    for (index, action) in program.actions.iter().enumerate() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .context("DAWN_SCRIPT_DEADLINE")?;
        ensure!(
            started.initial_export_observation_is_live() && !remaining.is_zero(),
            "DAWN_SCRIPT_STOPPED"
        );
        match action {
            Action::Wait(ms) => {
                let wait = Duration::from_millis(u64::from(*ms));
                ensure!(wait < remaining, "DAWN_SCRIPT_WAIT_EXCEEDS_DEADLINE");
                std::thread::sleep(wait);
            }
            Action::Input(events) => qmp
                .dawn_input(devices, events, index, remaining.min(DAWN_INPUT_QMP_WAIT))
                .with_context(|| format!("DAWN_SCRIPT_INPUT_FAILED action={index}"))?,
            Action::Capture => {
                let ordinal = frames.len() + 1;
                let frame_dir = directory.join(format!("frame-{ordinal:03}"));
                DirBuilder::new().mode(0o700).create(&frame_dir)?;
                frames.push(capture_dawn_frame(
                    qmp,
                    &started,
                    deadline,
                    &frame_dir,
                    ordinal,
                    program.display,
                )?);
            }
        }
    }
    File::open(&directory)?.sync_all()?;
    File::open(artifact_dir)?.sync_all()?;
    Ok(
        json!({"schema":"kagiroi.dawn_scanout_sequence.v1", "role":"diagnostic_fallback",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        "binding":binding,"ready_observed_host_ms":origin,"script_sha256":program.digest,"frames":frames}),
    )
}

fn capture_dawn_frame(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    started: &ExactPrimarySerialStartedV1,
    deadline: Instant,
    directory: &Path,
    ordinal: usize,
    display: DisplaySize,
) -> Result<Value> {
    let limit = dawn_raw_bytes_limit(display);
    let raw_path = directory.join("dawn-scanout.ppm");
    let png_path = directory.join("dawn-scanout.png");
    let budget = deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .context("DAWN_SCANOUT_DEADLINE")?
        .min(Duration::from_secs(4));
    qmp.capture_dawn_scanout_ppm(&raw_path, ordinal, budget, || {
        let (_, raw) = read_scanout_raw(&raw_path, limit)?;
        dawn_ppm_rgb(&raw, display).map(|_| ())
    })?;
    let captured_at_ms = started.execution_epoch().elapsed().as_millis();

    let (file, raw) = read_scanout_raw(&raw_path, limit)?;
    let rgb = dawn_ppm_rgb(&raw, display)?;
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(rgb, display.width, display.height, ColorType::Rgb8)?;
    ensure!(
        started.initial_export_observation_is_live() && Instant::now() < deadline,
        "DAWN_SCANOUT_RUNTIME_OR_DEADLINE_INVALID"
    );
    let mut output = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&png_path)?;
    output.write_all(&png)?;
    file.sync_all()?;
    output.sync_all()?;
    File::open(&directory)?.sync_all()?;

    ensure!(
        started.initial_export_observation_is_live() && Instant::now() < deadline,
        "DAWN_SCANOUT_RUNTIME_OR_DEADLINE_INVALID"
    );
    Ok(json!({
        "schema": "kagiroi.dawn_scanout_diagnostic.v1",
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
        "host_descendant_containment_claim": false,
        "images_can_satisfy_primary_verdict": false,
        "guest_rendering_proven": false,
        "device": "video0",
        "head": 0,
        "width": display.width,
        "height": display.height,
        "ordinal": ordinal,
        "elapsed_ms": captured_at_ms,
        "raw_path": raw_path,
        "png_path": png_path,
        "raw_sha256": hex::encode(Sha256::digest(&raw)),
        "png_sha256": hex::encode(Sha256::digest(&png)),
        "rgb_sha256": hex::encode(Sha256::digest(rgb)),
    }))
}

fn pixel_digests(rgb: &[u8]) -> Result<(String, String)> {
    ensure!(
        rgb.len() == 320 * 240 * 3,
        "GPU_VISUAL_PIXEL_LENGTH_INVALID"
    );
    let mut bgra = Sha256::new();
    for pixel in rgb.chunks_exact(3) {
        bgra.update([pixel[2], pixel[1], pixel[0], 255]);
    }
    Ok((
        hex::encode(Sha256::digest(rgb)),
        hex::encode(bgra.finalize()),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quit_handoff_and_unknown_transport_prevent_every_later_observation_even_when_due() {
        for unknown in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let mut observer = ScanoutVisuals::new(directory.path()).unwrap();
            let mut calls = 0;
            let result = observer.run_sample(|_| {
                calls += 1;
                if unknown {
                    anyhow::bail!("unknown transport");
                }
                Ok(())
            });
            assert_eq!(result.is_err(), unknown);
            observer.quiesce_before_quit();
            observer.quiesce_before_quit();
            observer.next = Instant::now();
            observer
                .run_sample(|_| {
                    calls += 1;
                    anyhow::bail!("late read would consume a quit reply");
                })
                .unwrap();
            assert_eq!(calls, 1);
            assert_eq!(observer.attempts, 1);
            assert_eq!(
                observer.state,
                if unknown {
                    ObserverState::Invalidated
                } else {
                    ObserverState::QuiescedForQuit
                }
            );
        }
    }
    #[test]
    fn visual_artifacts_remain_diagnostic_and_existing_outputs_are_never_adopted() {
        let directory = tempfile::tempdir().unwrap();
        let observer = ScanoutVisuals::new(directory.path()).unwrap();
        observer.finish().unwrap();
        let p = directory.path().join("scanout-images/images.json");
        let before = fs::read(&p).unwrap();
        let v: Value = serde_json::from_slice(&before).unwrap();
        for key in [
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
            "images_can_satisfy_primary_verdict",
            "host_descendant_containment_claim",
        ] {
            assert_eq!(v[key], false);
        }
        assert_eq!(v["device"], "kagiroi-gpu-probe");
        assert_eq!(v["head"], 0);
        assert!(observer.finish().is_err());
        assert!(ScanoutVisuals::new(directory.path()).is_err());
        assert_eq!(fs::read(p).unwrap(), before);
        let link = directory.path().join("alias");
        std::os::unix::fs::symlink(directory.path(), &link).unwrap();
        assert!(ScanoutVisuals::new(&link).is_err());
    }
    #[test]
    fn dawn_ppm_requires_exact_nonuniform_rgb8_raster() {
        let display = DisplaySize::DEFAULT;
        let header = b"P6\n1280 720\n255\n";
        let mut frame = header.to_vec();
        frame.resize(header.len() + 1280 * 720 * 3, 0);
        assert!(dawn_ppm_rgb(&frame, display).is_err());
        frame[header.len()] = 0x30;
        assert_eq!(dawn_ppm_rgb(&frame, display).unwrap()[..3], [0x30, 0, 0]);
        assert!(dawn_ppm_rgb(&frame[..frame.len() - 1], display).is_err());
        frame.push(0);
        assert!(dawn_ppm_rgb(&frame, display).is_err());
        frame.pop();
        for (index, replacement) in [(1, b'3'), (3, b'2'), (13, b'4')] {
            let original = frame[index];
            frame[index] = replacement;
            assert!(dawn_ppm_rgb(&frame, display).is_err());
            frame[index] = original;
        }
    }

    #[test]
    fn a_dawn_scanout_is_read_at_the_size_of_its_display_only() {
        let large = DisplaySize::new(1920, 1080).unwrap();
        let header = b"P6\n1920 1080\n255\n";
        let mut frame = header.to_vec();
        frame.resize(header.len() + 1920 * 1080 * 3, 0);
        frame[header.len()] = 0x30;
        assert_eq!(dawn_ppm_rgb(&frame, large).unwrap().len(), 1920 * 1080 * 3);
        assert!(dawn_ppm_rgb(&frame, DisplaySize::DEFAULT).is_err());
        // The fixed display keeps its former read limit; a larger one fits.
        assert_eq!(dawn_raw_bytes_limit(DisplaySize::DEFAULT), 4 * 1024 * 1024);
        assert!(dawn_raw_bytes_limit(large) >= frame.len() as u64);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("scanout.ppm");
        fs::write(&path, &frame).unwrap();
        assert!(read_scanout_raw(&path, dawn_raw_bytes_limit(DisplaySize::DEFAULT)).is_err());
        let (_, raw) = read_scanout_raw(&path, dawn_raw_bytes_limit(large)).unwrap();
        assert_eq!(raw, frame);
    }

    #[test]
    fn dawn_directory_refuses_reuse_and_symlink() {
        let parent = tempfile::tempdir().unwrap();
        let artifact_dir = parent.path().join("artifacts");
        fs::create_dir(&artifact_dir).unwrap();
        let directory = new_dawn_scanout_directory(&artifact_dir).unwrap();
        assert_eq!(directory.file_name().unwrap(), "dawn-scanout");
        assert_eq!(directory.metadata().unwrap().mode() & 0o777, 0o700);
        assert!(new_dawn_scanout_directory(&artifact_dir).is_err());
        let alias = parent.path().join("alias");
        std::os::unix::fs::symlink(&artifact_dir, &alias).unwrap();
        assert!(new_dawn_scanout_directory(&alias).is_err());
    }

    #[test]
    fn scanout_pixel_conversion_matches_guest_bgra_and_rejects_partial_frame() {
        let mut rgb = vec![0; 320 * 240 * 3];
        rgb[..3].copy_from_slice(&[0x10, 0x30, 0x70]);
        let mut expected = vec![0u8; 320 * 240 * 4];
        for p in expected.chunks_exact_mut(4) {
            p[3] = 255;
        }
        expected[..4].copy_from_slice(&[0x70, 0x30, 0x10, 255]);
        assert_eq!(
            pixel_digests(&rgb).unwrap().1,
            hex::encode(Sha256::digest(&expected))
        );
        assert!(pixel_digests(&rgb[..rgb.len() - 1]).is_err());
    }
}
