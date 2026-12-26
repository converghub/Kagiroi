// One fixed guest run for `dawn-virgl-shared`: start the sealed image paused,
// check that QEMU loaded those bytes, let it run, compare the frames the guest
// says it drew with the scanout, and always stop and reap QEMU.
#[cfg(unix)]
struct MacGraphicsPreparedLoadV1 {
    raw: StrictNoBuildAarch64LinkedRawKernelBinding,
    ram: StrictNoBuildAarch64RamBackendBinding,
}
#[cfg(unix)]
impl MacGraphicsPreparedLoadV1 {
    fn prepare(
        kernel_elf: &Path,
        linked_elf_image: &Path,
        raw_image: &Path,
        ram_path: &Path,
    ) -> Result<Self> {
        let (snapshot, raw_kernel_file, mut kernel_file) =
            open_verified_strict_no_build_aarch64_artifacts_at(
                kernel_elf,
                linked_elf_image,
                raw_image,
            )?;
        let (loader_address, initial_export_authority) =
            resolve_strict_spec_hash_loader_addr_from_verified_file(
                &mut kernel_file,
                &snapshot.kernel_elf,
            )?;
        if initial_export_authority.is_none() {
            bail!("MAC_GRAPHICS_INITIAL_EXPORT_AUTHORITY_MISSING");
        }
        let validated = StrictNoBuildAarch64ValidatedArtifacts {
            snapshot,
            raw_kernel_file,
            loader_address,
            initial_export_authority,
        };
        let (_snapshot, raw) = StrictNoBuildAarch64LinkedRawKernelBinding::prepare(validated)?;
        let snapshot = capture_strict_no_build_aarch64_ram_backend(ram_path)?;
        let ram = StrictNoBuildAarch64RamBackendBinding::prepare(&snapshot)?;
        Ok(Self { raw, ram })
    }
    fn projected_kernel(&self) -> Result<PathBuf> {
        self.raw.revalidate_before_spawn()?;
        self.ram.revalidate_retained()?;
        Ok(self.raw.projected_path())
    }
    fn bind_ram(&mut self, arguments: &mut [String], command: &mut Command) -> Result<()> {
        self.raw.revalidate_before_spawn()?;
        self.ram.revalidate_retained()?;
        self.ram.rewrite_qemu_args(arguments)?;
        self.ram.bind_to_command(command)
    }
    fn loader_address(&self) -> u64 {
        self.raw.loader_address()
    }
    fn verify_and_consume_loaded(
        &mut self,
        loader_bytes: &[u8],
        process_id: u32,
        process_start_identity: &str,
    ) -> Result<InitialExportAuthorityLoadedV1> {
        self.ram.revalidate_retained()?;
        strict_exact_load_ranges_do_not_overlap(
            STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            self.raw.expected_len(),
            Some((self.raw.loader_address(), loader_bytes.len() as u64)),
            STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES,
        )?;
        let witness = self.ram.verify_private_load_at(
            self.raw.private_identity(),
            STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS,
            process_id,
            process_start_identity,
            "MAC_GRAPHICS_KERNEL_RAM",
        )?;
        self.ram.verify_bytes_at(
            self.raw.loader_address(),
            loader_bytes,
            "MAC_GRAPHICS_LOADER_RAM",
        )?;
        self.raw
            .consume_after_verified_load(witness, process_id, process_start_identity)?
            .context("MAC_GRAPHICS_LOADED_AUTHORITY_MISSING")
    }
}

/// Only the fixed manifest validator constructs these inputs. No QEMU option,
/// RAM address, external command or secret is accepted from the CLI.
#[cfg(unix)]
pub(crate) struct MacGraphicsCaptureInputsV1 {
    pub profile: crate::cmd::mac_graphics_workload::Profile,
    pub kernel_elf: PathBuf,
    pub raw_kernel: PathBuf,
    pub qemu_cli: PathBuf,
    pub loader_bytes: Vec<u8>,
    pub spec_hash: String,
    pub unix_epoch_seconds: u64,
    pub source_generation: String,
    pub action_id: String,
    pub manifest_sha256: String,
    pub library_search_path: String,
}

#[cfg(unix)]
struct MacGraphicsRamOwnerV1 {
    parent: fs::File,
    backend: fs::File,
    generation_file: fs::File,
    generation: kagiroi_artifact_stream_host::backend::HostRamBackendGeneration,
    generation_bytes: Vec<u8>,
    path: PathBuf,
    released: bool,
}

#[cfg(unix)]
impl MacGraphicsRamOwnerV1 {
    fn new(root: &Path, source: &str, action: &str) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let directory = root.join("private-ram");
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        let parent = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC)
            .open(&directory)?;
        let path = directory.join("ram.mem");
        let backend = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        // The owner retains this lifecycle exclusion until the reader worker
        // has joined and every exact QEMU child has been reaped.
        anyhow::ensure!(
            unsafe { libc::flock(backend.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "MAC_GRAPHICS_RAM_LIFECYCLE_LOCK_UNAVAILABLE"
        );
        backend.set_len(STRICT_NO_BUILD_AARCH64_DIRECT_QEMU_RAM_BYTES)?;
        backend.sync_all()?;
        let m = backend.metadata()?;
        let generation_id: [u8; 32] = Sha256::new()
            .chain_update(b"MacGraphicsGuestWorkloadV1.ram\0")
            .chain_update(source.as_bytes())
            .chain_update(action.as_bytes())
            .chain_update(m.dev().to_le_bytes())
            .chain_update(m.ino().to_le_bytes())
            .finalize()
            .into();
        let generation_bytes = serde_json::to_vec(&serde_json::json!({
            "schema":"kagiroi.mac_graphics.private_ram_generation.v1",
            "source_generation":source,"action_id":action,"generation_id":hex::encode(generation_id),
            "device":m.dev(),"inode":m.ino(),"bytes":m.len(),
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false
        }))?;
        let generation = kagiroi_artifact_stream_host::backend::HostRamBackendGeneration {
            generation_id,
            generation_digest: Sha256::digest(&generation_bytes).into(),
            backend_dev: m.dev(),
            backend_ino: m.ino(),
            backend_len: m.len(),
        };
        let mut generation_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(directory.join("generation.json"))?;
        generation_file.write_all(&generation_bytes)?;
        generation_file.sync_all()?;
        parent.sync_all()?;
        Ok(Self {
            parent,
            backend,
            generation_file,
            generation,
            generation_bytes,
            path,
            released: false,
        })
    }
    fn reader(
        &self,
    ) -> Result<kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1> {
        let generation_metadata = self.generation_file.metadata()?;
        let mut retained_generation = vec![0u8; self.generation_bytes.len()];
        self.generation_file
            .read_exact_at(&mut retained_generation, 0)?;
        anyhow::ensure!(
            generation_metadata.is_file()
                && generation_metadata.nlink() == 1
                && generation_metadata.len() == self.generation_bytes.len() as u64
                && retained_generation == self.generation_bytes,
            "MAC_GRAPHICS_RETAINED_GENERATION_CHANGED"
        );
        let m = self.backend.metadata()?;
        kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1::from_retained(
            self.backend.try_clone()?,
            self.parent.try_clone()?,
            PathBuf::from("generation.json"),
            self.generation.clone(),
            self.generation_bytes.clone(),
            m.uid(),
            m.mode(),
        )
    }
    /// One little-endian word of paused guest RAM at a Kernel address (VA ==
    /// PA). Used only for witness-lock owner words named by a progress slot.
    fn read_word(&self, physical: u64) -> Option<u64> {
        let offset =
            physical.checked_sub(kagiroi_artifact_stream_host::QEMU_AARCH64_GUEST_RAM_BASE)?;
        let len = self.backend.metadata().ok()?.len();
        if physical % 8 != 0 || offset.checked_add(8)? > len {
            return None;
        }
        let mut bytes = [0u8; 8];
        self.backend.read_exact_at(&mut bytes, offset).ok()?;
        Some(u64::from_le_bytes(bytes))
    }
    fn read_stop_record(&self, authority: &InitialExportAuthorityLoadedV1) -> Result<Vec<u8>> {
        self.reader()?.stop_record(authority)
    }
    fn release(&mut self, child_terminal: bool, worker_joined: bool) -> Result<Value> {
        anyhow::ensure!(
            !self.released && child_terminal && worker_joined,
            "MAC_GRAPHICS_RAM_RELEASE_REQUIRES_TERMINAL_AND_JOIN"
        );
        self.reader()?.validate_retained_identity()?;
        let m = fs::symlink_metadata(&self.path)?;
        let retained = self.backend.metadata()?;
        anyhow::ensure!(
            m.is_file() && m.nlink() == 1 && m.dev() == retained.dev() && m.ino() == retained.ino(),
            "MAC_GRAPHICS_RAM_NAMED_IDENTITY_CHANGED"
        );
        // Release only this retained generation, through its retained parent.
        let leaf = CString::new("ram.mem")?;
        anyhow::ensure!(
            unsafe { libc::unlinkat(self.parent.as_raw_fd(), leaf.as_ptr(), 0) } == 0,
            "MAC_GRAPHICS_RAM_UNLINK_FAILED"
        );
        self.parent.sync_all()?;
        anyhow::ensure!(
            self.backend.metadata()?.nlink() == 0,
            "MAC_GRAPHICS_RAM_UNLINK_NOT_OBSERVED"
        );
        self.released = true;
        Ok(
            serde_json::json!({"schema":"kagiroi.mac_graphics.ram_cleanup.v1",
            "generation_id":hex::encode(self.generation.generation_id),
            "generation_digest":hex::encode(self.generation.generation_digest),
            "reader_worker_joined":true,"qemu_terminal_observed":true,"retained_ram_unlinked":true,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
        )
    }
}

fn observe_fork_rejection_after_pause(
    pause: &Result<()>,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> Value {
    use abi::fork_rejection as f;
    let pause_error = pause.as_ref().err().map(|error| format!("{error:#}"));
    let observed = if pause_error.is_none() {
        Some(read())
    } else {
        None
    };
    let raw = observed.as_ref().and_then(|value| value.as_ref().ok());
    let read_error = observed
        .as_ref()
        .and_then(|value| value.as_ref().err())
        .map(|error| format!("{error:#}"));
    let decoded = raw.map(|bytes| f::decode(bytes));
    let decode_error = decoded
        .as_ref()
        .and_then(|value| value.as_ref().err())
        .copied();
    let mut records = Vec::new();
    let mut complete_records = 0;
    let mut writing_records = 0;
    if let Some(Ok(snapshot)) = decoded.as_ref() {
        for (index, observation) in snapshot.records.iter().enumerate() {
            let value = match observation {
                f::Observation::Empty => serde_json::json!({"slot":index,"status":"empty"}),
                f::Observation::Writing => {
                    writing_records += 1;
                    serde_json::json!({"slot":index,"status":"writing"})
                }
                f::Observation::Complete(record) => {
                    complete_records += 1;
                    serde_json::json!({
                        "slot":index,"status":"complete","revision":record.revision,
                        "failed_reservation_sequence":record.sequence,
                        "caller_full_pid":record.caller,"memory_owner_full_pid":record.owner,
                        "child_full_pid":record.child,"child_pid_generation":record.child.map(abi::proc::pid_generation_v1),
                        "child_root":record.root.map(|value|value.0),"child_root_generation":record.root.map(|value|value.1),
                        "site":record.cause.site as u64,"site_label":format!("{:?}",record.cause.site),
                        "error_domain":record.cause.domain as u64,"error_domain_label":format!("{:?}",record.cause.domain),
                        "raw_error":record.cause.raw,"mapped_errno":record.cause.mapped,
                        "raw_typed_error_unprojected":record.cause.domain==f::Domain::UnprojectedTyped,
                        "returned":record.returned,"maximum_pages":record.maximum_pages,
                        "context_va":record.cause.context.va,"context_ordinal":record.cause.context.ordinal,
                        "requested_elements":record.cause.context.requested.map(|value|value.0),
                        "requested_bytes":record.cause.context.requested.map(|value|value.1),
                        "detail":record.cause.context.detail,
                        "publication":record.publication,
                        "publication_meaning":match record.publication {
                            0=>"exact_unpublished_generation_identity_not_captured",
                            1=>"exact_unpublished_generation_identity_captured",
                            _=>"published_owner_returned",
                        },
                        "cleanup_bits":record.cleanup,
                        "copy_returned_observed":record.cleanup & f::CLEANUP_COPY_RETURNED != 0,
                        "abort_returned_observed":record.cleanup & f::CLEANUP_ABORT_RETURNED != 0,
                        "caller_guard_dropped_observed":record.cleanup & f::CLEANUP_CALLER_GUARD_DROPPED != 0,
                        "resource_free_proven":false
                    })
                }
            };
            records.push(value);
        }
    }
    let snapshot = decoded.as_ref().and_then(|value| value.as_ref().ok());
    let status = match snapshot {
        Some(_) if writing_records > 0 => "writing",
        Some(value) if value.claimed == 0 => "empty",
        Some(_) => "complete",
        None if decode_error.is_some() => "invalid",
        None => "unavailable",
    };
    serde_json::json!({
        "status":status,"snapshot_decoded":snapshot.is_some(),
        "claimed":snapshot.map(|value|value.claimed),"loss":snapshot.map(|value|value.loss),
        "lossless":snapshot.map(|value|value.loss==0),
        "all_claimed_records_decoded":snapshot.map(|value|value.claimed==complete_records),
        "complete_records":complete_records,"writing_records":writing_records,"records":records,
        "raw_bytes":raw.map(|bytes|bytes.len()),"raw_sha256":raw.map(|bytes|hex::encode(Sha256::digest(bytes))),
        "wire_hex":raw.map(hex::encode),"pause_error":pause_error,"read_error":read_error,"decode_error":decode_error,
        "record_complete_meaning":"even_publication_and_valid_192_byte_record_only",
        "sequence_meaning":"failed_record_reservation_order_only",
        "attempt_total_history_proven":false,"resource_free_proven":false,
        "parent_root_proven":false,"parent_address_revision_proven":false,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    })
}

#[cfg(unix)]
fn expire_mac_graphics_guest_v1(
    deadline: Instant,
    now: Instant,
    child: &mut qemu_child::QemuChild,
    stop: &AtomicBool,
    runtime: &ExactPrimarySerialRuntimeV1,
) -> Result<bool> {
    if now < deadline {
        return Ok(false);
    }
    stop.store(true, AtomicOrdering::SeqCst);
    runtime.mark_stopped();
    anyhow::ensure!(
        child
            .terminate_and_wait_bounded(Duration::from_secs(3))?
            .is_some(),
        "MAC_GRAPHICS_DEADLINE_RETIREMENT_INCOMPLETE"
    );
    Ok(true)
}

#[cfg(unix)]
fn require_mac_graphics_iommu_granule_v1(response: &Value) -> Result<()> {
    anyhow::ensure!(
        response.get("return") == Some(&Value::String("4k".into())),
        "MAC_GRAPHICS_IOMMU_GRANULE_NOT_4K"
    );
    Ok(())
}

#[cfg(unix)]
fn mac_graphics_capture_window_v1(spawn_deadline: Instant, epoch: Instant) -> Result<Duration> {
    spawn_deadline
        .checked_duration_since(epoch)
        .and_then(|budget| budget.checked_sub(Duration::from_secs(10)))
        .filter(|window| !window.is_zero())
        .context("MAC_GRAPHICS_CAPTURE_NO_OBSERVER_MARGIN")
}

#[cfg(unix)]
fn capture_dawn_backdrop(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    root: &kagiroi_artifact_stream_host::rooted_io::RootedDir,
    output: &Path,
    runtime: &ExactPrimarySerialRuntimeV1,
    custody: kagiroi_artifact_stream_host::reader::InitialExportRamReaderCustodyV1,
    stop: &Arc<AtomicBool>,
    capture_window: Duration,
    deadline: Instant,
    binding: &(String, String, String, String),
    pid: u32,
) -> Result<Value> {
    use kagiroi_artifact_stream_host::{dawn_backdrop, initial_export_stream, ppm};
    use sha2::{Digest, Sha256};

    let display = crate::cmd::mac_graphics_workload::REFERENCE_DISPLAY;
    let ready = Arc::new(AtomicBool::new(false));
    let program_ready = Arc::new(AtomicBool::new(false));
    let (stream, samples, program_run) = thread::scope(|scope| -> Result<_> {
        let window = dawn_backdrop::DawnBackdropWindow::with_scanout_signal(ready.clone())
            .with_display(display)
            .with_program_signal(program_ready.clone());
        let reader = scope.spawn(move || {
            initial_export_stream::capture_initial_export_operation_once(
                output.to_owned(),
                stop.clone(),
                capture_window,
                runtime,
                custody,
                window,
                |_, path, bytes| {
                    root.persist_immutable_bytes(path, bytes, "dawn-backdrop")
                        .map(|_| ())
                },
            )
        });
        let samples = (|| -> Result<Vec<Vec<u8>>> {
            // The consumer can trail the display by several chunks. Keep a
            // bounded history, leaving hashing off the acquisition path.
            let scratch = tempfile::Builder::new()
                .prefix("scanout-")
                .tempdir_in(output)?;
            let path = scratch.path().join("frame.ppm");
            let mut recent = std::collections::VecDeque::with_capacity(12);
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                anyhow::ensure!(
                    !stop.load(AtomicOrdering::Acquire) && !remaining.is_zero(),
                    "DAWN_SCANOUT_DEADLINE"
                );
                if ready.load(AtomicOrdering::Acquire) {
                    anyhow::ensure!(!root.exists(&path)?, "DAWN_SCANOUT_REPLAY");
                    qmp.send_execute_with_response(
                        "screendump",
                        Some(serde_json::json!({"filename":path,"device":"video0","head":0})),
                        "dawn-scanout",
                        remaining.min(Duration::from_secs(5)),
                    )?;
                    let bytes = root.read_limited(&path, display.ppm_bytes_limit())?;
                    ppm::canonical_ppm_rgb_pixels(&bytes, display.width, display.height)?;
                    std::fs::remove_file(&path)?;
                    // Repeated screendumps of the same scanout must not evict
                    // witnessed frames while the ACK stream catches up.
                    if recent.back() != Some(&bytes) {
                        if recent.len() == 12 {
                            recent.pop_front();
                        }
                        recent.push_back(bytes);
                    }
                }
                if reader.is_finished() || program_ready.load(AtomicOrdering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Ok(recent.into_iter().collect())
        })();
        let program_run = (|| -> Result<Option<Value>> {
            if samples.is_err() || !program_ready.load(AtomicOrdering::Acquire) {
                return Ok(None);
            }
            let program = crate::qemu::dawn_script::Program::fixed_shared(display)?;
            gpu_scanout_visual::capture_dawn_scanout(
                qmp,
                runtime,
                Duration::from_secs(180),
                output,
                &program,
                crate::qemu::qmp::DawnInputDevices::VirglMotion,
            )
            .map(Some)
        })();
        if samples.is_err() || program_run.is_err() {
            stop.store(true, AtomicOrdering::Release);
        }
        let stream = reader
            .join()
            .map_err(|_| anyhow::anyhow!("DAWN_READER_PANICKED"))?;
        // Keep the first acquisition/input failure when it cancelled the reader.
        let samples = samples?;
        let program_run = program_run?;
        Ok((stream?, samples, program_run))
    })?;
    let export = stream["binding"]["export_identity_digest"]
        .as_str()
        .filter(|id| id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        .context("DAWN_WAYLAND_EXPORT_IDENTITY")?;
    let surface_audit = crate::cmd::klog2::audit_gate_value(
        &output.join("klog2/initial-export").join(export),
        crate::cmd::klog2::Klog2AuditGate::PresentableSurface,
    )?;
    anyhow::ensure!(
        surface_audit["gate"] == "wayland.presentable_surface.v1"
            && surface_audit["verdict"] == "pass",
        "DAWN_WAYLAND_CONTRACT: {}",
        surface_audit["primary_blocker"]
    );
    let frames = stream["frames"]
        .as_array()
        .context("DAWN_COMPOSITE_FRAMES_MISSING")?;
    for (sample, bytes) in samples.iter().enumerate() {
        let pixels = ppm::canonical_ppm_rgb_pixels(bytes, display.width, display.height)?;
        let margin = dawn_backdrop::scanout_margin_digest(pixels, display)
            .context("DAWN_SCANOUT_GEOMETRY")?;
        let rgb = format!("sha256:{:x}", Sha256::digest(pixels));
        let ppm = format!("sha256:{:x}", Sha256::digest(bytes));
        root.persist_immutable_bytes(
            &output.join(format!("dawn-scanout-{sample:02}.ppm")),
            bytes,
            "dawn-scanout",
        )?;
        if let Some(frame) = frames.iter().find(|f| {
            f["margin_rgb_sha256"].as_str() == Some(margin.as_str())
                && f["output_rgb_sha256"].as_str() == Some(rgb.as_str())
        }) {
            let (action, source, manifest, start) = binding;
            let result = serde_json::json!({"schema":"kagiroi.dawn.virgl_scanout.v2","source_generation":source,
                "action_id":action,"manifest_sha256":manifest,"process_id":pid,"process_start_identity":start,
                "stream":stream,"shared_program":program_run,"presentable_surface_audit":surface_audit,"sample":sample,"matched_frame":frame["ordinal"],"margin_rgb_sha256":margin,
                "verified_scanout_pixels":display.pixels(),"rgb_sha256":rgb,"ppm_sha256":ppm,"role":"diagnostic_fallback",
                "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
            root.persist_immutable_bytes(
                &output.join("dawn-scanout.json"),
                &serde_json::to_vec_pretty(&result)?,
                "dawn-scanout",
            )?;
            return Ok(result);
        }
    }
    anyhow::bail!("DAWN_COMPOSITE_FRAME_NOT_OBSERVED_ON_SCANOUT")
}

/// Reads the kernel's stop record from the paused guest and explains it with
/// this run's ELF, registers and the checkout's reason dictionary. The raw
/// record and the verdict are kept; `xtask observe` reads both.
#[cfg(unix)]
fn paused_stop_verdict(
    inputs: &MacGraphicsCaptureInputsV1,
    runtime: &ExactPrimarySerialRuntimeV1,
    ram: &MacGraphicsRamOwnerV1,
    output: &Path,
    loaded_kernel_sha256: [u8; 32],
) -> Result<Value> {
    use kagiroi_artifact_stream_host::{rooted_io::RootedDir, stop_verdict};
    let started = runtime
        .wait_started(Instant::now(), &AtomicBool::new(false))
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        started.initial_export_observation_is_live(),
        "STOP_RECORD_RUNTIME_STOPPED"
    );
    let raw = ram.read_stop_record(
        started
            .initial_export_authority()
            .context("STOP_RECORD_LOADED_OWNER_MISSING")?,
    )?;
    let root = RootedDir::open(output)?;
    root.persist_immutable_bytes(&output.join("stop-record.bin"), &raw, "stop-record")?;
    let elf = fs::read(&inputs.kernel_elf)?;
    anyhow::ensure!(
        Sha256::digest(&elf).as_slice() == loaded_kernel_sha256.as_slice(),
        "STOP_VERDICT_KERNEL_ELF_CHANGED"
    );
    let registers = fs::read(output.join("gpu-failure-registers.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| {
            value["observation"]["registers_text"]
                .as_str()
                .map(str::to_owned)
        });
    let workspace = crate::env::env_utils::try_workspace_root()?;
    let (dictionary, dictionary_bound) = stop_verdict::load_dictionary(&workspace)?;
    let files = stop_verdict::file_table(&workspace, &crate::cmd::stop_record::FILE_ROOTS)?;
    let read_word = |physical: u64| ram.read_word(physical);
    let mut verdict = stop_verdict::verdict(&stop_verdict::VerdictInputsV1 {
        raw: &raw,
        registers_text: registers.as_deref(),
        elf: Some(&elf),
        dictionary: Some(&dictionary),
        dictionary_bound,
        files: &files,
        progress_deadline_ticks: None,
        read_word: Some(&read_word),
    })?;
    verdict["run"] = serde_json::json!({
        "source_generation":inputs.source_generation,"action_id":inputs.action_id,
        "manifest_sha256":inputs.manifest_sha256,"kernel_sha256":hex::encode(loaded_kernel_sha256)});
    root.persist_immutable_bytes(
        &output.join("stop-verdict.json"),
        &serde_json::to_vec_pretty(&verdict)?,
        "stop-verdict",
    )?;
    Ok(verdict)
}

/// Every error after the spawn passes through the same bounded stop, reap,
/// reader join and RAM release.
#[cfg(unix)]
pub(crate) fn capture_mac_graphics_guest_v1(
    inputs: &MacGraphicsCaptureInputsV1,
    output: &Path,
) -> Result<Value> {
    use kagiroi_artifact_stream_host::rooted_io::RootedDir;
    let rooted = RootedDir::open(output)?;
    let persist = |path: &Path, value: &Value| -> Result<()> {
        rooted.persist_immutable_bytes(path, &serde_json::to_vec_pretty(value)?, "mac-graphics")?;
        Ok(())
    };
    let mut ram_owner =
        MacGraphicsRamOwnerV1::new(output, &inputs.source_generation, &inputs.action_id)?;
    let mut prepared = MacGraphicsPreparedLoadV1::prepare(
        &inputs.kernel_elf,
        &inputs.kernel_elf,
        &inputs.raw_kernel,
        &ram_owner.path,
    )?;
    let mut loader = StrictNoBuildLinkedSpecHashLoaderBinding::prepare(
        Some(&inputs.spec_hash),
        false,
        false,
        Some(inputs.unix_epoch_seconds),
    )?;
    anyhow::ensure!(
        loader.expected_bytes()? == inputs.loader_bytes,
        "MAC_GRAPHICS_LOADER_PRODUCER_MISMATCH"
    );
    let source_qemu = initial_export_qemu_source_identity(&inputs.qemu_cli)?;
    let snapshot = prepare_qemu_executable_private_snapshot(
        output,
        &source_qemu,
        &output.join("qemu-executable.snapshot"),
        QEMU_EXECUTABLE_SNAPSHOT_CONTRACT,
    )?;
    let verifier =
        qemu_mapped_executable::QemuMappedExecutableVerifierV2::prepare(&snapshot.executable)?;
    let profile = inputs.profile.clone();
    let mut args = vec![
        "-machine".into(),
        profile.machine,
        "-cpu".into(),
        profile.cpu,
        "-smp".into(),
        "4".into(),
        "-m".into(),
        "2048".into(),
        "-object".into(),
        format!(
            "memory-backend-file,id=graphics-ram,size=2147483648,mem-path={},share=on",
            ram_owner.path.display()
        ),
        "-machine".into(),
        "memory-backend=graphics-ram".into(),
        "-kernel".into(),
        prepared.projected_kernel()?.display().to_string(),
        "-device".into(),
        strict_linked_spec_hash_loader_arg(prepared.loader_address(), &loader),
        "-display".into(),
        profile.display,
        "-nic".into(),
        "none".into(),
        "-device".into(),
        profile.gpu,
        "-no-reboot".into(),
    ];
    for device in profile.input_devices {
        args.extend(["-device".into(), device]);
    }
    let mut qmp_plan = exact_load_qmp::ExactLoadQmpPlanV1::new()?;
    qmp_plan.append_qemu_args(&mut args)?;
    let mut serial_plan = exact_serial_chardev::ExactPrimarySerialChardevPlanV1::new()?;
    serial_plan.append_qemu_args(&mut args)?;
    let mut command = Command::new(&snapshot.executable.path);
    prepared.bind_ram(&mut args, &mut command)?;
    command
        .args(&args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .env("TMPDIR", "/tmp")
        .env("LC_ALL", "C")
        .env("DYLD_FALLBACK_LIBRARY_PATH", &inputs.library_search_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(output.join("qemu-stderr.diagnostic.log"))?,
        ));
    let qmp_host = qmp_plan.bind_to_command(&mut command)?;
    let serial = serial_plan.bind_to_command(&mut command)?;
    let serial_capture = start_exact_serial_capture(
        serial.try_clone_reader()?,
        output.join("serial.diagnostic.log"),
        output.join("serial-raw.diagnostic.log"),
    )?;
    revalidate_qemu_executable_private_snapshot(&snapshot, &snapshot.executable.path)?;
    let spawn_epoch = Instant::now();
    let guest_deadline = spawn_epoch + Duration::from_secs(180);
    let mut child = qemu_child::QemuChildCommand::new(command)
        .require_process_start_identity()
        .spawn()?;
    let runtime = ExactPrimarySerialRuntimeV1::new();
    let stop = Arc::new(AtomicBool::new(false));
    let identity = child
        .exact_process_start_identity()
        .map(|(pid, start)| (pid, start.to_owned()));
    let (pid, start_identity) = identity.as_ref().cloned().unwrap_or((0, String::new()));
    let mut qmp = None;
    let mut guest_resumed = false;
    let mut stop_verdict_status = serde_json::json!("not_attempted");
    let mut stop_record_error: Option<String> = None;
    let operation = (|| -> Result<Value> {
        if let Err(error) = identity.as_ref() {
            bail!("MAC_GRAPHICS_CHILD_IDENTITY_FAILED: {error:#}");
        }
        verifier
            .verify_and_hold_stopped(pid, &start_identity)?
            .resume()?;
        qmp = Some(qmp_host.into_connection_with_tick(|| {
            anyhow::ensure!(
                child.try_wait()?.is_none(),
                "MAC_GRAPHICS_QEMU_EXITED_DURING_STARTUP"
            );
            anyhow::ensure!(
                Instant::now() < guest_deadline,
                "MAC_GRAPHICS_STARTUP_DEADLINE"
            );
            Ok(())
        })?);
        let connection = qmp.as_mut().context("MAC_GRAPHICS_QMP_MISSING")?;
        require_exact_load_qmp_status(
            connection,
            false,
            &["prelaunch", "paused"],
            "MAC_GRAPHICS_PRE_LOAD",
        )?;
        let loaded =
            prepared.verify_and_consume_loaded(&inputs.loader_bytes, pid, &start_identity)?;
        loader.consume_after_verified_load()?;
        require_exact_load_qmp_status(
            connection,
            false,
            &["prelaunch", "paused"],
            "MAC_GRAPHICS_POST_LOAD",
        )?;
        let pci = connection.send_execute_with_response(
            "query-pci",
            None,
            "graphics-pci",
            Duration::from_secs(5),
        )?;
        let realized = connection.send_execute_with_response(
            "qom-get",
            Some(serde_json::json!({
            "path":"/machine/peripheral/video0","property":"realized"})),
            "graphics-realized",
            Duration::from_secs(5),
        )?;
        anyhow::ensure!(
            realized.get("return") == Some(&Value::Bool(true)),
            "MAC_GRAPHICS_GPU_NOT_REALIZED"
        );
        let iommu_granule = connection.send_execute_with_response(
            "qom-get",
            Some(serde_json::json!({
            "path":"/machine/peripheral/input-iommu","property":"granule"})),
            "graphics-iommu-granule",
            Duration::from_secs(5),
        )?;
        require_mac_graphics_iommu_granule_v1(&iommu_granule)?;
        persist(
            &output.join("paused-load.json"),
            &serde_json::json!({
            "schema":"kagiroi.mac_graphics.paused_load.v1","source_generation":inputs.source_generation,
            "action_id":inputs.action_id,"manifest_sha256":inputs.manifest_sha256,
            "process_id":pid,"process_start_identity":start_identity,"kernel_sha256":hex::encode(loaded.kernel_sha256()),
            "kernel_ram_digest_verified":true,"loader_ram_verified":true,"qemu_main_executable_verified":true,
            "initial_export_anchor_physical_address":loaded.initial_export_anchor_physical_address(),
            "pci":pci,"gpu_realized":realized,"iommu_granule":iommu_granule,"observed_before_guest_cont":true,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
        )?;
        anyhow::ensure!(
            Instant::now() < guest_deadline,
            "MAC_GRAPHICS_PRE_CONT_DEADLINE"
        );
        connection.send_execute_with_response(
            "cont",
            None,
            "graphics-cont",
            Duration::from_secs(5),
        )?;
        require_exact_load_qmp_status(connection, true, &["running"], "MAC_GRAPHICS_POST_CONT")?;
        guest_resumed = true;
        let loaded_kernel_sha256 = loaded.kernel_sha256();
        let execution_epoch =
            runtime.install_started(serial, pid, &start_identity, true, Some(loaded))?;
        let capture_window = mac_graphics_capture_window_v1(guest_deadline, execution_epoch)?;
        let custody = ram_owner.reader()?;
        let worker_root = rooted.clone();
        let worker_output = output.to_path_buf();
        let worker_runtime = runtime.clone();
        let worker_stop = stop.clone();
        let mut worker_qmp = qmp.take().context("MAC_GRAPHICS_QMP_WORKER_MISSING")?;
        let binding = (
            inputs.action_id.clone(),
            inputs.source_generation.clone(),
            inputs.manifest_sha256.clone(),
            start_identity.clone(),
        );
        let worker = thread::Builder::new()
            .name("mac-graphics-retained-capture".into())
            .spawn(move || {
                let result = capture_dawn_backdrop(
                    &mut worker_qmp,
                    &worker_root,
                    &worker_output,
                    &worker_runtime,
                    custody,
                    &worker_stop,
                    capture_window,
                    guest_deadline,
                    &binding,
                    pid,
                );
                (result, worker_qmp)
            })?;
        let mut monitor_error = None;
        while !worker.is_finished() {
            let child_alive = match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) => false,
                Err(error) => {
                    monitor_error.get_or_insert(anyhow::Error::from(error));
                    false
                }
            };
            if !child_alive {
                stop.store(true, AtomicOrdering::SeqCst);
                runtime.mark_stopped();
            } else {
                match expire_mac_graphics_guest_v1(
                    guest_deadline,
                    Instant::now(),
                    &mut child,
                    &stop,
                    &runtime,
                ) {
                    Ok(false) => {}
                    Ok(true) => {
                        monitor_error.get_or_insert(anyhow::anyhow!("MAC_GRAPHICS_GUEST_DEADLINE"));
                    }
                    Err(error) => {
                        monitor_error.get_or_insert(error);
                    }
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        let (captured, connection) = worker
            .join()
            .map_err(|_| anyhow::anyhow!("MAC_GRAPHICS_CAPTURE_WORKER_PANICKED"))?;
        qmp = Some(connection);
        if let Err(capture_error) = &captured
            && child.try_wait()?.is_none()
        {
            // Look at the failed guest before it is stopped: its registers, then
            // the kernel's own stop record. Neither changes the capture verdict.
            let paused = (|| -> Result<()> {
                let observer_deadline = Instant::now() + Duration::from_secs(2);
                anyhow::ensure!(
                    observer_deadline + Duration::from_secs(3) <= guest_deadline,
                    "MAC_GRAPHICS_OBSERVER_MARGIN_UNAVAILABLE"
                );
                gpu_failure_snapshot::capture_before_quit_with_deadline(
                    qmp.as_mut().context("MAC_GRAPHICS_OBSERVER_QMP_MISSING")?,
                    &runtime,
                    guest_deadline.saturating_duration_since(execution_epoch),
                    output,
                    observer_deadline,
                )
            })();
            match paused {
                Ok(()) => match paused_stop_verdict(
                    inputs,
                    &runtime,
                    &ram_owner,
                    output,
                    loaded_kernel_sha256,
                ) {
                    Ok(verdict) => stop_verdict_status = verdict["verdict"].clone(),
                    Err(error) => stop_record_error = Some(format!("{error:#}")),
                },
                Err(error) => persist(
                    &output.join("failure-observer-unavailable.json"),
                    &serde_json::json!({
                        "schema":"kagiroi.mac_graphics.failure_observer.v1","role":"diagnostic_fallback",
                        "source_generation":inputs.source_generation,"action_id":inputs.action_id,
                        "snapshot_error":format!("{error:#}"),"original_capture_error":format!("{capture_error:#}"),
                        "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
                )?,
            }
        }
        if let Some(error) = monitor_error {
            return Err(error.context("MAC_GRAPHICS_CHILD_MONITOR_FAILED"));
        }
        captured
    })();
    stop.store(true, AtomicOrdering::SeqCst);
    runtime.mark_stopped();
    if let Some(connection) = qmp.as_mut() {
        let _ = connection.send_execute_with_response(
            "quit",
            None,
            "graphics-quit",
            Duration::from_secs(3),
        );
    }
    let termination = child.terminate_and_wait_bounded(Duration::from_secs(5));
    let finish = child.finish();
    let child_terminal = finish.is_ok();
    let serial_join = serial_capture.finish();
    drop(qmp);
    drop(runtime);
    drop(prepared);
    drop(loader);
    let cleanup = ram_owner.release(child_terminal, true);
    let executable_fence =
        revalidate_qemu_executable_private_snapshot(&snapshot, &snapshot.executable.path);
    let terminal_report = serde_json::json!({
        "schema":"kagiroi.mac_graphics.guest_terminal.v1","contract":inputs.profile.contract,
        "source_generation":inputs.source_generation,"action_id":inputs.action_id,"manifest_sha256":inputs.manifest_sha256,
        "process_id":pid,"process_start_identity":start_identity,"qemu_child_spawned":true,"actual_guest_started":guest_resumed,
        "capture":operation.as_ref().ok(),"capture_error":operation.as_ref().err().map(|e|format!("{e:#}")),
        "child_terminal_observed":child_terminal,"child_custody_finished":finish.is_ok(),
        "termination_error":termination.as_ref().err().map(|e|e.to_string()),
        "qemu_executable_final_fence":executable_fence.is_ok(),
        "qemu_executable_final_fence_error":executable_fence.as_ref().err().map(|e|format!("{e:#}")),
        "serial_reader_joined":serial_join.is_ok(),"ram_cleanup":cleanup.as_ref().ok(),
        "stop_verdict":stop_verdict_status,"stop_record_error":stop_record_error,
        "ram_cleanup_error":cleanup.as_ref().err().map(|e|format!("{e:#}")),
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    });
    persist(&output.join("guest-terminal.json"), &terminal_report)?;
    finish?;
    termination?;
    serial_join?;
    cleanup?;
    executable_fence?;
    operation?;
    Ok(terminal_report)
}

#[cfg(all(test, unix))]
mod mac_graphics_capture_tests {
    use super::*;

    #[test]
    fn failure_observer_margin_never_extends_spawn_budget_or_resets_epoch() {
        let epoch = Instant::now();
        let deadline = epoch + Duration::from_secs(180);
        assert_eq!(
            mac_graphics_capture_window_v1(deadline, epoch).unwrap(),
            Duration::from_secs(170)
        );
        assert_eq!(
            mac_graphics_capture_window_v1(deadline, epoch + Duration::from_secs(20)).unwrap(),
            Duration::from_secs(150)
        );
        assert!(
            mac_graphics_capture_window_v1(deadline, epoch + Duration::from_secs(170)).is_err()
        );
    }
    #[test]
    fn iommu_pre_cont_rejects_host_16k_unknown_and_numeric_alias() {
        require_mac_graphics_iommu_granule_v1(&serde_json::json!({"return":"4k"})).unwrap();
        for response in [
            serde_json::json!({"return":"host"}),
            serde_json::json!({"return":"16k"}),
            serde_json::json!({"return":4096}),
            serde_json::json!({"error":{}}),
        ] {
            assert!(require_mac_graphics_iommu_granule_v1(&response).is_err());
        }
    }
    #[test]
    fn ram_release_requires_join_and_terminal_and_exact_generation() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut owner = MacGraphicsRamOwnerV1::new(d.path(), "source", "action")?;
        assert!(owner.release(false, true).is_err());
        assert!(owner.release(true, false).is_err());
        fs::write(
            owner.path.parent().unwrap().join("generation.json"),
            b"changed",
        )?;
        assert!(owner.reader().is_err());
        Ok(())
    }

    fn fork_rejection_fixture(record: Option<abi::fork_rejection::Record>, loss: u64) -> Vec<u8> {
        use abi::fork_rejection as f;
        let mut bytes = vec![0; f::BYTES];
        for (index, value) in [
            f::MAGIC,
            f::VERSION,
            f::CAPACITY as u64,
            f::RECORD_BYTES as u64,
            u64::from(record.is_some()),
            loss,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        if let Some(record) = record {
            for (index, value) in record.words().into_iter().enumerate() {
                let at = (f::HEADER_WORDS + index) * 8;
                bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
        }
        bytes
    }

    fn fork_rejection_record() -> abi::fork_rejection::Record {
        use abi::fork_rejection as f;
        f::Record {
            revision: 2,
            sequence: 1,
            caller: Some(4103),
            owner: Some(4103),
            child: Some(4104),
            root: Some((0x5000_0000, 9)),
            cause: f::Cause {
                site: f::Site::MappingReserve,
                domain: f::Domain::AllocationFailed,
                raw: 0,
                mapped: 12,
                context: f::Context::request(21, 128),
            },
            returned: None,
            maximum_pages: Some(21),
            publication: 1,
            cleanup: 0,
        }
    }

    #[test]
    fn fork_rejection_completed_record_does_not_claim_fork_return_or_resource_cleanup() {
        let record = fork_rejection_record();
        let normal = observe_fork_rejection_after_pause(&Ok(()), || {
            Ok(fork_rejection_fixture(Some(record), 0))
        });
        assert_eq!(normal["status"], "complete");
        assert_eq!(normal["all_claimed_records_decoded"], true);
        assert_eq!(normal["lossless"], true);
        assert_eq!(normal["records"][0]["child_full_pid"], 4104);
        assert_eq!(normal["records"][0]["child_pid_generation"], 1);
        assert_eq!(normal["records"][0]["returned"], Value::Null);
        assert_eq!(normal["records"][0]["cleanup_bits"], 0);
        assert_eq!(normal["records"][0]["requested_bytes"], 2688);
        assert_eq!(normal["resource_free_proven"], false);
        assert_eq!(normal["attempt_total_history_proven"], false);
        let mut child_without_identity = record;
        child_without_identity.root = None;
        child_without_identity.publication = 0;
        let observed = observe_fork_rejection_after_pause(&Ok(()), || {
            Ok(fork_rejection_fixture(Some(child_without_identity), 3))
        });
        assert_eq!(observed["status"], "complete");
        assert_eq!(observed["loss"], 3);
        assert_eq!(observed["lossless"], false);
        assert_eq!(observed["records"][0]["child_full_pid"], 4104);
        assert_eq!(
            observed["records"][0]["publication_meaning"],
            "exact_unpublished_generation_identity_not_captured"
        );
    }

    #[test]
    fn fork_rejection_empty_writing_and_malformed_records_remain_distinct() {
        use abi::fork_rejection as f;
        let empty =
            observe_fork_rejection_after_pause(&Ok(()), || Ok(fork_rejection_fixture(None, 0)));
        assert_eq!(empty["status"], "empty");
        assert_eq!(empty["claimed"], 0);
        let mut writing = fork_rejection_record();
        writing.revision = 3;
        let observed = observe_fork_rejection_after_pause(&Ok(()), || {
            Ok(fork_rejection_fixture(Some(writing), 0))
        });
        assert_eq!(observed["status"], "writing");
        assert_eq!(observed["complete_records"], 0);
        assert_eq!(observed["all_claimed_records_decoded"], false);
        for (word, value) in [(7, 999), (12, 1024), (4, 0x1000_1008), (4, 8), (1, 2)] {
            let mut bytes = fork_rejection_fixture(Some(fork_rejection_record()), 0);
            let at = (f::HEADER_WORDS + word) * 8;
            bytes[at..at + 8].copy_from_slice(&u64::to_le_bytes(value));
            let invalid = observe_fork_rejection_after_pause(&Ok(()), || Ok(bytes));
            assert_eq!(invalid["status"], "invalid");
            assert_eq!(invalid["snapshot_decoded"], false);
            assert_eq!(invalid["records"], serde_json::json!([]));
        }
        let partial = observe_fork_rejection_after_pause(&Ok(()), || Ok(vec![0; f::BYTES - 1]));
        assert_eq!(partial["status"], "invalid");
        assert_eq!(partial["decode_error"], "size");
    }

    #[test]
    fn fork_rejection_pause_and_short_read_errors_never_publish_empty_records() {
        let called = std::cell::Cell::new(false);
        let blocked =
            observe_fork_rejection_after_pause(&Err(anyhow::anyhow!("pause failed")), || {
                called.set(true);
                Ok(fork_rejection_fixture(None, 0))
            });
        assert!(!called.get());
        assert_eq!(blocked["status"], "unavailable");
        assert_eq!(blocked["raw_sha256"], Value::Null);
        let short = observe_fork_rejection_after_pause(&Ok(()), || {
            Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
        });
        assert_eq!(short["status"], "unavailable");
        assert!(short["read_error"].is_string());
        assert_eq!(short["decode_error"], Value::Null);
        assert_eq!(short["claimed"], Value::Null);
    }

    #[test]
    fn stop_record_read_uses_actual_retained_fd_generation_and_exact_loaded_object() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let owner = MacGraphicsRamOwnerV1::new(directory.path(), "source", "action")?;
        let elf = initial_export_authority::tests::fixture_with_stop_record();
        let authority =
            initial_export_authority::resolve_optional(&elf, Sha256::digest(&elf).into())?.unwrap();
        let physical = authority.stop_record_physical_address().unwrap();
        let metadata = owner.backend.metadata()?;
        let mut loaded = InitialExportAuthorityLoadedV1 {
            authority,
            ram_identity: strict_no_build_metadata_identity(&owner.path, &metadata, [0; 32]),
            qemu_process_id: 1,
            qemu_process_start_identity: "test-only".into(),
        };
        let bytes = elf[initial_export_authority::tests::STOP_DATA
            ..initial_export_authority::tests::STOP_DATA + abi::stop_record::BYTES]
            .to_vec();
        owner.backend.write_all_at(
            &bytes,
            physical - kagiroi_artifact_stream_host::QEMU_AARCH64_GUEST_RAM_BASE,
        )?;
        assert_eq!(owner.read_stop_record(&loaded)?, bytes);
        // Lock owner words are read from the same retained RAM, aligned only.
        assert_eq!(
            owner.read_word(physical),
            Some(u64::from_le_bytes(bytes[..8].try_into().unwrap()))
        );
        assert_eq!(owner.read_word(physical + 4), None);
        assert_eq!(owner.read_word(0x1000), None);
        loaded.ram_identity.inode += 1;
        assert!(owner.read_stop_record(&loaded).is_err());
        loaded.ram_identity.inode -= 1;
        let absent = initial_export_authority::tests::fixture();
        loaded.authority =
            initial_export_authority::resolve_optional(&absent, Sha256::digest(&absent).into())?
                .unwrap();
        assert!(owner.read_stop_record(&loaded).is_err());
        loaded.authority =
            initial_export_authority::resolve_optional(&elf, Sha256::digest(&elf).into())?.unwrap();
        fs::rename(&owner.path, owner.path.with_extension("retained"))?;
        fs::write(&owner.path, b"a different file at the old path")?;
        assert_eq!(owner.read_stop_record(&loaded)?, bytes);
        fs::write(
            owner.path.parent().unwrap().join("generation.json"),
            b"foreign",
        )?;
        assert!(owner.read_stop_record(&loaded).is_err());
        Ok(())
    }

    #[test]
    fn expired_budget_retires_actual_owned_child_before_reader_join() -> Result<()> {
        let _lock = STRICT_FD_TEST_LOCK.lock().unwrap();
        let mut command = Command::new("/bin/sleep");
        command.arg("60").env_clear();
        let mut child = qemu_child::QemuChildCommand::new(command)
            .require_process_start_identity()
            .spawn()?;
        let stop = AtomicBool::new(false);
        let runtime = ExactPrimarySerialRuntimeV1::new();
        let now = Instant::now();
        assert!(!expire_mac_graphics_guest_v1(
            now + Duration::from_secs(180),
            now,
            &mut child,
            &stop,
            &runtime
        )?);
        assert!(child.try_wait()?.is_none());
        assert!(expire_mac_graphics_guest_v1(
            now, now, &mut child, &stop, &runtime
        )?);
        assert!(stop.load(AtomicOrdering::SeqCst));
        assert!(child.try_wait()?.is_some());
        child.finish()?;
        Ok(())
    }
}
