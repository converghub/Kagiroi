//! A bounded debugger child owned by the existing QEMU run. Never acceptance evidence.
use crate::cmd::run::{RunCommandArgs, RunContext};
use crate::env::arch::TargetArch;
use crate::paths::out_paths;
use crate::util::bounded_elf::BoundedElfRead;
use crate::util::host_sha256::HostSha256;
use anyhow::{Context, Result, ensure};
use object::read::{ReadCache, ReadRef};
use object::{Object, ObjectSegment, ObjectSymbol};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const MAX_CODE_ADDRESS_FRAMES: usize = 32;
const MAX_TIMED_CODE_THREADS: usize = 4;
const MAX_TIMED_CODE_FRAMES: usize = 16;
const BOOTSTRAP_SOURCE: &str = "libraryOS/orchestratoros/src/spawn_server/native_bootstrap.rs";
const BOOTSTRAP_QEMU_SHA256: &str =
    "1c3e958f99cb0de0a4f3a44360658ee89ee6defd3306c38d36132ac3ee57ada4";
// Reviewed 360-byte service_with compiler lane. In particular the stored phase
// tags 5/6 and self location are not generalized to another code generation.
const BOOTSTRAP_SITE_SPAN_SHA256: &str =
    "0275ddbfe338bd6f1b54fcdd59f33c20de88e145c647ef63ad246f5998f29e53";
const BOOTSTRAP_SOURCE_PINS: &[(&str, &str)] = &[
    (
        BOOTSTRAP_SOURCE,
        "fc7de6edfa2fead19b7ae576572f257fe81a888a13e699ba9a9187804995e4a2",
    ),
    (
        "kernel/src/arch/aarch64/cpu.rs",
        "2feec9775e9f4ffda936d18983ecc4f456b11795c88481c61b3bf14e48432494",
    ),
    (
        "kernel/src/proc/arch/aarch64.rs",
        "2eba4b86316fc5047467ae8e71eb208723f261e089ed88927bd1427e889f5424",
    ),
    (
        "kernel/src/proc/execution_address_identity.rs",
        "46a029d100a1a1641ea9d0ee4a93faee569275d6623531539dc39e27abcb45dd",
    ),
    (
        "kernel/src/memory/execution_address_identity_core.rs",
        "86cfd9b403442f9b93e199a09048eab1cae5acf68584ccd488612014d3e4026e",
    ),
    (
        "kernel/src/proc/aarch_registration_core.rs",
        "4ae90183e415df00d06bdd9bcfceee9d3d2b2b138720bf5c4a441f26272cd9a8",
    ),
    (
        "kernel/src/memory/mapping_lease.rs",
        "0225970fc5ea6a49cd660c3bff2e2ed6996a3254c9be1b1ecd7122837129cd93",
    ),
    (
        "kernel/src/arch/aarch64/entry.rs",
        "af4247c28bbf373652f951e69b00248899ec4596fd6209191503123fda0175e0",
    ),
    (
        "kernel/src/arch/aarch64/paging.rs",
        "4edc032edeff97610729aed41367ed2eb2254fc5a732621ca815fab701170cd5",
    ),
];
const IMAGE_COPY_SOURCE: &str = "kernel/src/arch/aarch64/syscall/wait_memcpy_reclaim.rs";
const IMAGE_COPY_SOURCE_SHA256: &str =
    "50f94c986452ff45e723cf5c8a21e85e2d5147a5828f0e469eb9899e5d787d0f";
// This reviewed compiler lane has one memcpy -> image-custody call. A changed
// symbol or argument sequence needs another source/ELF review, never a guess.
const IMAGE_COPY_CALLER: &str =
    "_RNvNtNtNtCsd03SdH0vvYT_14kagiroi_kernel4arch7aarch647syscall14sys_exo_memcpy";
const IMAGE_COPY_CALLEE: &str = "_RNvMsd_NtNtCsd03SdH0vvYT_14kagiroi_kernel4proc13initial_imageNtB5_29InitialImageMutationCustodyV17capture";
// Python errors do not reliably fail LLDB's batch process. Publish the stop
// only after the final state transition succeeds, in the same statement.
const FINISH_CAPTURE_COMMAND: &str = "script ready = gdb_capture_continue_ok and callable(gdb_capture_publish); e = lldb.process.Detach(not ready); assert e.Success(), 'GDB_CAPTURE_DETACH_FAILED'; assert ready, 'GDB_CAPTURE_OBSERVATION_INCOMPLETE'; gdb_capture_publish()";

#[derive(Clone, Copy, Debug, Serialize)]
struct CaptureBudget {
    guest_secs: u64,
    debugger_secs: u64,
    observer_margin_secs: u64,
}

impl CaptureBudget {
    fn from_timeout(timeout: Option<u64>) -> Result<Self> {
        let guest_secs = timeout
            .filter(|seconds| (30..=7200).contains(seconds))
            .context("GDB_CAPTURE_TIMEOUT_BUDGET_INVALID")?;
        Ok(Self {
            guest_secs,
            debugger_secs: guest_secs - 10,
            observer_margin_secs: 10,
        })
    }

    fn deadline(self, guest_epoch: Instant) -> Result<Instant> {
        guest_epoch
            .checked_add(Duration::from_secs(self.debugger_secs))
            .context("GDB_CAPTURE_DEADLINE_OVERFLOW")
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptureConfig {
    elf: String,
    source_file: String,
    line: u32,
    variables: Vec<String>,
    #[serde(default)]
    extra_registers: Vec<String>,
    #[serde(default)]
    stack_pcs_only: bool,
    #[serde(default, deserialize_with = "deserialize_image_copy_target_pid")]
    image_copy_target_pid: Option<u32>,
    #[serde(default)]
    breakpoint_delay_ms: u32,
    #[serde(default, deserialize_with = "deserialize_sample_after_ms")]
    sample_after_ms: Option<u32>,
    #[serde(default)]
    bootstrap_service_state: bool,
    #[serde(default)]
    hello_process_probe: bool,
    #[serde(default)]
    hello_hotload_transaction_probe: bool,
    #[serde(default)]
    gpu_config_probe: bool,
    #[serde(default)]
    source_steps: u32,
    expected_kernel_elf_sha256: Option<String>,
    instruction_address: Option<u64>,
    expected_elf_sha256: Option<String>,
    #[serde(skip)]
    input_sha256: String,
    // Only the validated invocation supplies this, never the JSON config.
    #[serde(skip)]
    budget: Option<CaptureBudget>,
}

fn deserialize_image_copy_target_pid<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u32>, D::Error> {
    // Only an omitted field selects another mode. Explicit null must not
    // silently select the mode that retains raw register values.
    u32::deserialize(deserializer).map(Some)
}

fn deserialize_sample_after_ms<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u32>, D::Error> {
    u32::deserialize(deserializer).map(Some)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !value.as_bytes()[0].is_ascii_digit()
}

impl CaptureConfig {
    pub(crate) fn is_hello_hotload_transaction_probe(&self) -> bool {
        self.hello_hotload_transaction_probe
    }

    pub(crate) fn is_gpu_config_probe(&self) -> bool {
        self.gpu_config_probe
    }

    pub(crate) fn fixed_autoscript(&self) -> Option<&'static str> {
        self.hello_process_probe
            .then_some("route 0\nspawn observe\n")
    }
    fn budget_for_timeout(&self, timeout: Option<Duration>) -> Result<CaptureBudget> {
        let budget = self.budget.context("GDB_CAPTURE_BUDGET_NOT_BOUND")?;
        // Generic run preparation can extend a timeout for automatic poweroff.
        // Never silently adopt that extension or report a different guest budget.
        ensure!(
            timeout == Some(Duration::from_secs(budget.guest_secs)),
            "GDB_CAPTURE_RUN_BUDGET_MISMATCH"
        );
        ensure!(
            self.sample_after_ms
                .is_none_or(|delay| u64::from(delay) < budget.debugger_secs * 1000),
            "GDB_CAPTURE_TIMED_SAMPLE_EXCEEDS_BUDGET"
        );
        Ok(budget)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= 4096, "GDB_CAPTURE_CONFIG_TOO_LARGE");
        let mut config: Self = serde_json::from_slice(bytes)?;
        ensure!(
            matches!(
                config.elf.as_str(),
                "kagiroi_kernel" | "linux_compat_guest" | "orchestratoros" | "displayos"
            ),
            "GDB_CAPTURE_ELF_UNSUPPORTED"
        );
        ensure!(config.line > 0, "GDB_CAPTURE_LINE_INVALID");
        ensure!(
            !config.gpu_config_probe
                || (config.elf == "orchestratoros"
                    && config.source_file
                        == "libraryOS/orchestratoros/src/spawn_server/gpu_config.rs"
                    && config.stack_pcs_only
                    && config.instruction_address.is_some()
                    && config.expected_elf_sha256.is_some()
                    && config.variables.is_empty()
                    && config.extra_registers.is_empty()
                    && config.source_steps == 0
                    && config.breakpoint_delay_ms == 0
                    && !config.hello_hotload_transaction_probe
                    && !config.hello_process_probe
                    && !config.bootstrap_service_state
                    && config.image_copy_target_pid.is_none()
                    && config.sample_after_ms.is_none()),
            "GDB_CAPTURE_GPU_CONFIG_INVALID"
        );
        ensure!(
            config.source_steps <= 64
                && (config.source_steps == 0
                    || ((config.hello_process_probe || config.hello_hotload_transaction_probe)
                        && config.instruction_address.is_some()
                        && !config.stack_pcs_only
                        && config.variables.is_empty())),
            "GDB_CAPTURE_SOURCE_STEPS_INVALID"
        );
        ensure!(
            !config.hello_process_probe
                || (config.elf == "kagiroi_kernel"
                    && !config.bootstrap_service_state
                    && config.image_copy_target_pid.is_none()
                    && config.sample_after_ms.is_none()
                    && config.breakpoint_delay_ms == 0),
            "GDB_CAPTURE_HELLO_PROBE_CONFIG_INVALID"
        );
        ensure!(
            !config.hello_hotload_transaction_probe
                || (!config.hello_process_probe
                    && matches!(
                        config.elf.as_str(),
                        "kagiroi_kernel" | "orchestratoros" | "linux_compat_guest"
                    )
                    && !config.bootstrap_service_state
                    && config.image_copy_target_pid.is_none()
                    && config.sample_after_ms.is_none()
                    && config.breakpoint_delay_ms == 0),
            "GDB_CAPTURE_HELLO_HOTLOAD_PROBE_CONFIG_INVALID"
        );
        match (
            config.instruction_address,
            config.expected_elf_sha256.as_deref(),
        ) {
            (None, None) => {}
            (Some(address), Some(digest)) => ensure!(
                address > 0
                    && address % 4 == 0
                    && digest.len() == 64
                    && digest.bytes().all(|b| b.is_ascii_hexdigit()),
                "GDB_CAPTURE_ADDRESS_BINDING_INVALID"
            ),
            _ => anyhow::bail!("GDB_CAPTURE_ADDRESS_REQUIRES_ELF_DIGEST"),
        }
        ensure!(
            config
                .source_file
                .strip_suffix(".rs")
                .is_some_and(|stem| stem.contains('/') && stem.split('/').all(identifier)),
            "GDB_CAPTURE_SOURCE_INVALID"
        );
        ensure!(
            config.variables.len() <= 8
                && config
                    .variables
                    .iter()
                    .all(|v| v.len() <= 128 && v.split('.').all(identifier)),
            "GDB_CAPTURE_VARIABLE_INVALID"
        );
        ensure!(
            config.extra_registers.len() <= 8
                && config
                    .extra_registers
                    .iter()
                    .all(|name| { (2..=29).any(|n| *name == format!("x{n}")) })
                && config
                    .extra_registers
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == config.extra_registers.len(),
            "GDB_CAPTURE_REGISTER_REQUEST_INVALID"
        );
        if config.stack_pcs_only {
            ensure!(
                config.instruction_address.is_some()
                    && config.variables.is_empty()
                    && config.extra_registers.is_empty()
                    && config.image_copy_target_pid.is_none(),
                "GDB_CAPTURE_CODE_ADDRESSES_REQUIRE_BOUND_ADDRESS_ONLY"
            );
        }
        if config.bootstrap_service_state {
            ensure!(
                config.elf == "orchestratoros"
                    && config.source_file == BOOTSTRAP_SOURCE
                    && config.line == 142
                    && config.instruction_address.is_some()
                    && config.variables.is_empty()
                    && config.extra_registers.is_empty()
                    && !config.stack_pcs_only
                    && config.image_copy_target_pid.is_none()
                    && config.sample_after_ms.is_none()
                    && config.breakpoint_delay_ms == 0
                    && config
                        .expected_kernel_elf_sha256
                        .as_deref()
                        .is_some_and(|value| {
                            value.len() == 64
                                && value
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                        }),
                "GDB_CAPTURE_BOOTSTRAP_CONFIG_INVALID"
            );
        } else {
            ensure!(
                config.expected_kernel_elf_sha256.is_none(),
                "GDB_CAPTURE_BOOTSTRAP_PARTIAL_CONFIG"
            );
        }
        if let Some(pid) = config.image_copy_target_pid {
            ensure!(
                pid != 0
                    && config.elf == "kagiroi_kernel"
                    && config.source_file == IMAGE_COPY_SOURCE
                    && config.line == 44
                    && config.instruction_address.is_some()
                    && config.variables.is_empty()
                    && config.extra_registers.is_empty()
                    && !config.stack_pcs_only,
                "GDB_CAPTURE_IMAGE_COPY_CONFIG_INVALID"
            );
        }
        ensure!(
            config.breakpoint_delay_ms <= 10000
                && (config.breakpoint_delay_ms == 0 || config.restricts_output_to_code_and_match()),
            "GDB_CAPTURE_BREAKPOINT_DELAY_INVALID"
        );
        if let Some(delay_ms) = config.sample_after_ms {
            ensure!(
                (1..=60000).contains(&delay_ms)
                    && config.elf == "kagiroi_kernel"
                    && config.source_file.starts_with("kernel/src/")
                    && config.stack_pcs_only
                    && config.breakpoint_delay_ms == 0,
                "GDB_CAPTURE_TIMED_SAMPLE_CONFIG_INVALID"
            );
        }
        config.input_sha256 = format!("{:x}", Sha256::digest(bytes));
        Ok(config)
    }

    fn restricts_output_to_code_and_match(&self) -> bool {
        self.stack_pcs_only || self.image_copy_target_pid.is_some() || self.bootstrap_service_state
    }

    fn observation_kind(&self) -> &'static str {
        if self.bootstrap_service_state {
            "bootstrap_service_state"
        } else if self.sample_after_ms.is_some() {
            "timed_kernel_code_sample"
        } else if self.image_copy_target_pid.is_some() {
            "initial_image_copy_target_match"
        } else if self.stack_pcs_only {
            "code_addresses_only"
        } else {
            "registers_and_variables"
        }
    }
}

pub(crate) fn prepare(ctx: &RunContext, args: &RunCommandArgs) -> Result<Option<CaptureConfig>> {
    prepare_for_workload(ctx, args, false, false)
}

pub(crate) fn prepare_initial_export_hello_hotload(
    ctx: &RunContext,
    args: &RunCommandArgs,
) -> Result<Option<CaptureConfig>> {
    prepare_for_workload(ctx, args, true, false)
}

pub(crate) fn prepare_initial_export_gpu(
    ctx: &RunContext,
    args: &RunCommandArgs,
) -> Result<Option<CaptureConfig>> {
    prepare_for_workload(ctx, args, false, true)
}

fn prepare_for_workload(
    ctx: &RunContext,
    args: &RunCommandArgs,
    hello_hotload: bool,
    gpu: bool,
) -> Result<Option<CaptureConfig>> {
    let Some(path) = ctx.qemu_gdb_capture.as_ref() else {
        return Ok(None);
    };
    ensure!(
        cfg!(all(unix, target_os = "macos", target_arch = "aarch64"))
            && ctx.arch == TargetArch::Aarch64
            && std::env::var("KAGIROI_BUILD_BROKER_EXECUTION_CLASS").as_deref()
                == Ok("authority-free-local-diagnostic"),
        "GDB_CAPTURE_DIAGNOSTIC_CLASS_REQUIRED"
    );
    if hello_hotload {
        ensure!(
            args.no_build && args.timeout == Some(300),
            "GDB_CAPTURE_HELLO_HOTLOAD_BUDGET_REQUIRED"
        );
        crate::cmd::hello_hotload_workload::validate_profile(ctx.arch, args.release)?;
        crate::cmd::hello_hotload_workload::validate_environment()?;
    } else if gpu {
        validate_gpu_workload_budget(args)?;
        crate::cmd::run::validate_initial_export_capture_environment(std::env::vars_os())?;
    } else {
        validate_invocation(ctx, args)?;
        ensure!(
            std::env::var_os("KAGIROI_QEMU_ACCEL").is_none(),
            "GDB_CAPTURE_AMBIENT_INPUT_FORBIDDEN: KAGIROI_QEMU_ACCEL"
        );
    }
    for key in [
        "KAGIROI_CODEX_NATIVE_PACKAGE",
        "KAGIROI_REMOTE_OPS_TOKEN_FILE",
        "KAGIROI_DEV_SERVICE_HOTLOAD",
        "KAGIROI_QEMU_MONITOR",
    ] {
        ensure!(
            std::env::var_os(key).is_none(),
            "GDB_CAPTURE_AMBIENT_INPUT_FORBIDDEN: {key}"
        );
    }
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && metadata.len() <= 4096,
        "GDB_CAPTURE_CONFIG_FILE_INVALID"
    );
    let mut config = CaptureConfig::parse(&fs::read(path)?)?;
    ensure!(
        config.hello_hotload_transaction_probe == hello_hotload && config.gpu_config_probe == gpu,
        "GDB_CAPTURE_WORKLOAD_MISMATCH"
    );
    config.budget = Some(CaptureBudget::from_timeout(args.timeout)?);
    config.budget_for_timeout(args.timeout.map(Duration::from_secs))?;
    Ok(Some(config))
}

fn validate_gpu_workload_budget(args: &RunCommandArgs) -> Result<()> {
    ensure!(
        args.no_build && args.timeout == Some(90),
        "GDB_CAPTURE_GPU_BUDGET_REQUIRED"
    );
    Ok(())
}

pub(crate) fn validate_invocation(ctx: &RunContext, args: &RunCommandArgs) -> Result<()> {
    CaptureBudget::from_timeout(args.timeout)?;
    ensure!(
        ctx.qemu_binary.is_none()
            && !args.with_net
            && !args.no_build
            && args.hostfwd_udp.is_empty()
            && args.net_dump.is_none()
            && args.headless
            && !args.serial_input
            && args.autoscript.is_none()
            && !args.auto
            && !args.storage_preset
            && !args.auto_unlock
            && args.qemu_extra.is_empty()
            && args.qmp_cmd.is_empty()
            && args.qmp_exec.is_empty()
            && !args.verify_serial
            && args.verify_scenario.is_empty()
            && args.virtio_blk.is_none()
            && args.virtio_blk_extra.is_none(),
        "GDB_CAPTURE_INVOCATION_INVALID"
    );
    Ok(())
}

fn hash(path: &Path) -> Result<String> {
    hash_before_deadline(path, None)
}

fn check_deadline(deadline: Option<Instant>) -> Result<()> {
    ensure!(
        deadline.is_none_or(|end| Instant::now() < end),
        "GDB_CAPTURE_TIMEOUT"
    );
    Ok(())
}

fn hash_before_deadline(path: &Path, deadline: Option<Instant>) -> Result<String> {
    check_deadline(deadline)?;
    let mut file = File::open(path)?;
    let mut hash = HostSha256::new("GDB_CAPTURE")?;
    let mut buffer = [0; 65536];
    loop {
        check_deadline(deadline)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count])?;
    }
    let digest = hex::encode(hash.finalize()?);
    check_deadline(deadline)?;
    Ok(digest)
}

fn bound_elf_code_ranges(path: &Path) -> Result<Vec<[u64; 2]>> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    let u16_le = |bytes: &[u8]| u16::from_le_bytes(bytes.try_into().expect("ELF u16 width"));
    let u32_le = |bytes: &[u8]| u32::from_le_bytes(bytes.try_into().expect("ELF u32 width"));
    let u64_le = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().expect("ELF u64 width"));
    ensure!(
        &header[..7] == b"\x7fELF\x02\x01\x01"
            && u16_le(&header[16..18]) == object::elf::ET_EXEC
            && u16_le(&header[18..20]) == object::elf::EM_AARCH64
            && u32_le(&header[20..24]) == 1
            && u16_le(&header[52..54]) == 64
            && u16_le(&header[54..56]) == 56,
        "GDB_CAPTURE_CODE_ELF_INVALID"
    );
    let offset = u64_le(&header[32..40]);
    let count = u16_le(&header[56..58]);
    ensure!(
        (1..=64).contains(&count)
            && offset >= 64
            && offset % 8 == 0
            && offset
                .checked_add(u64::from(count) * 56)
                .is_some_and(|end| end <= file_len),
        "GDB_CAPTURE_CODE_HEADERS_INVALID"
    );
    file.seek(SeekFrom::Start(offset))?;
    let mut ranges = Vec::new();
    let mut loads = Vec::new();
    for index in 0..count {
        let mut entry = [0u8; 56];
        file.read_exact(&mut entry)?;
        let flags = u32_le(&entry[4..8]);
        if u32_le(&entry[..4]) != object::elf::PT_LOAD {
            continue;
        }
        let file_offset = u64_le(&entry[8..16]);
        let start = u64_le(&entry[16..24]);
        let file_size = u64_le(&entry[32..40]);
        let memory_size = u64_le(&entry[40..48]);
        let end = start
            .checked_add(file_size)
            .context("GDB_CAPTURE_CODE_RANGE_OVERFLOW")?;
        let memory_end = start
            .checked_add(memory_size)
            .context("GDB_CAPTURE_CODE_RANGE_OVERFLOW")?;
        ensure!(
            file_size <= memory_size
                && file_offset
                    .checked_add(file_size)
                    .is_some_and(|end| end <= file_len),
            "GDB_CAPTURE_CODE_RANGE_INVALID"
        );
        if memory_size > 0 {
            loads.push((index, [start, memory_end]));
        }
        if flags & object::elf::PF_X == 0 {
            continue;
        }
        ensure!(
            flags & object::elf::PF_W == 0
                && file_size > 0
                && start % 4 == 0
                && file_offset % 4 == 0
                && file_size % 4 == 0,
            "GDB_CAPTURE_CODE_RANGE_INVALID"
        );
        // Exclude zero-filled memory: retained PCs must refer to exact ELF bytes.
        ranges.push((index, [start, end]));
    }
    // A writable, non-executable or zero-fill LOAD may alias executable bytes.
    // Compare every retained interval with every other LOAD, not just RX peers.
    ensure!(
        !ranges.is_empty()
            && ranges.iter().all(|(index, [start, end])| loads.iter().all(
                |(other, [load_start, load_end])| index == other
                    || end <= load_start
                    || load_end <= start
            )),
        "GDB_CAPTURE_CODE_RANGES_MISSING_OR_OVERLAPPING"
    );
    let mut ranges: Vec<_> = ranges.into_iter().map(|(_, range)| range).collect();
    ranges.sort_unstable();
    Ok(ranges)
}

fn validate_image_copy_call(
    code: &[u8],
    caller_start: u64,
    callee_start: u64,
    expected_pc: u64,
) -> Result<String> {
    ensure!(
        !code.is_empty()
            && code.len() <= 65536
            && code.len() % 4 == 0
            && caller_start % 4 == 0
            && callee_start % 4 == 0,
        "GDB_CAPTURE_IMAGE_COPY_CODE_INVALID"
    );
    let words: Vec<u32> = code
        .chunks_exact(4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("instruction width")))
        .collect();
    let mut call_index = None;
    for (index, &word) in words.iter().enumerate() {
        let pc = caller_start
            .checked_add(index as u64 * 4)
            .context("GDB_CAPTURE_IMAGE_COPY_PC_OVERFLOW")?;
        // AArch64 BL imm26 is signed and relative to this instruction.
        let displacement = i64::from((((word & 0x03ff_ffff) << 6) as i32) >> 4);
        if word & 0xfc00_0000 == 0x9400_0000
            && pc.checked_add_signed(displacement) == Some(callee_start)
        {
            ensure!(
                call_index.replace(index).is_none(),
                "GDB_CAPTURE_IMAGE_COPY_CALL_AMBIGUOUS"
            );
        }
    }
    let index = call_index.context("GDB_CAPTURE_IMAGE_COPY_CALL_MISSING")?;
    ensure!(
        caller_start.checked_add(index as u64 * 4) == Some(expected_pc)
            && index >= 3
            && words[index - 3..index] == [0x2a14_03e0, 0xaa15_03e1, 0x2a13_03e2],
        "GDB_CAPTURE_IMAGE_COPY_OPERAND_UNBOUND"
    );
    Ok(hex::encode(Sha256::digest(
        &code[(index - 3) * 4..(index + 1) * 4],
    )))
}

fn image_copy_site(path: &Path, expected_pc: u64, ranges: &[[u64; 2]]) -> Result<String> {
    let cache = ReadCache::new(File::open(path)?);
    let remaining = Cell::new(64 * 1024 * 1024);
    let reader = BoundedElfRead {
        cache: &cache,
        remaining: &remaining,
    };
    let elf = object::File::parse(reader).context("GDB_CAPTURE_IMAGE_COPY_ELF_INVALID")?;
    let mut caller = None;
    let mut callee = None;
    for (index, symbol) in elf.symbols().enumerate() {
        ensure!(index < 200000, "GDB_CAPTURE_IMAGE_COPY_SYMBOL_LIMIT");
        match symbol
            .name()
            .context("GDB_CAPTURE_IMAGE_COPY_SYMBOL_NAME_INVALID")?
        {
            IMAGE_COPY_CALLER => ensure!(
                caller.replace(symbol).is_none(),
                "GDB_CAPTURE_IMAGE_COPY_SYMBOL_DUPLICATE"
            ),
            IMAGE_COPY_CALLEE => ensure!(
                callee.replace(symbol).is_none(),
                "GDB_CAPTURE_IMAGE_COPY_SYMBOL_DUPLICATE"
            ),
            _ => {}
        }
    }
    let caller = caller.context("GDB_CAPTURE_IMAGE_COPY_CALLER_MISSING")?;
    let callee = callee.context("GDB_CAPTURE_IMAGE_COPY_CALLEE_MISSING")?;
    for symbol in [&caller, &callee] {
        ensure!(
            symbol.is_definition()
                && symbol.kind() == object::SymbolKind::Text
                && (4..=65536).contains(&symbol.size())
                && symbol.size() % 4 == 0
                && symbol.address() % 4 == 0
                && symbol
                    .address()
                    .checked_add(symbol.size())
                    .is_some_and(|end| ranges
                        .iter()
                        .any(|[lo, hi]| *lo <= symbol.address() && end <= *hi)),
            "GDB_CAPTURE_IMAGE_COPY_SYMBOL_INVALID"
        );
    }
    let caller_end = caller
        .address()
        .checked_add(caller.size())
        .context("GDB_CAPTURE_IMAGE_COPY_SYMBOL_INVALID")?;
    let mut loaded_offset = None;
    // Section offsets can point to shadow bytes that the loader never maps.
    // Read the unique PT_LOAD mapping, rejecting even partial overlap with
    // another load segment, writable mappings and zero-filled instructions.
    for segment in elf.segments() {
        let start = segment.address();
        let end = start
            .checked_add(segment.size())
            .context("GDB_CAPTURE_IMAGE_COPY_LOAD_INVALID")?;
        if start >= caller_end || end <= caller.address() {
            continue;
        }
        let (offset, size) = segment.file_range();
        ensure!(
            matches!(segment.flags(), object::SegmentFlags::Elf { p_flags }
                if p_flags & object::elf::PF_X != 0 && p_flags & object::elf::PF_W == 0)
                && start <= caller.address()
                && size <= segment.size()
                && start.checked_add(size).is_some_and(|end| caller_end <= end),
            "GDB_CAPTURE_IMAGE_COPY_LOAD_INVALID"
        );
        let offset = offset
            .checked_add(caller.address() - start)
            .context("GDB_CAPTURE_IMAGE_COPY_LOAD_INVALID")?;
        ensure!(
            loaded_offset.replace(offset).is_none(),
            "GDB_CAPTURE_IMAGE_COPY_LOAD_OVERLAP"
        );
    }
    let offset = loaded_offset.context("GDB_CAPTURE_IMAGE_COPY_LOAD_MISSING")?;
    let code = reader
        .read_bytes_at(offset, caller.size())
        .map_err(|()| anyhow::anyhow!("GDB_CAPTURE_IMAGE_COPY_READ_FAILED"))?;
    validate_image_copy_call(code, caller.address(), callee.address(), expected_pc)
}

#[derive(Clone, Debug, Serialize)]
struct BootstrapImagePlan {
    kernel_path: PathBuf,
    kernel_sha256: String,
    kernel_code_address: u64,
    kernel_code_hex: String,
    instruction_address: u64,
    instruction_hex: String,
    instruction_sha256: String,
    site: u64,
    stack_base: u64,
    stack_top: u64,
    entry: u64,
    slot_count: usize,
    committed_phase: u8,
    source_path: PathBuf,
    kernel_data_ranges: Vec<[u64; 2]>,
}

fn bootstrap_function_bytes(
    path: &Path,
    name_parts: &[&str],
    containing_pc: Option<u64>,
    maximum: u64,
) -> Result<(u64, Vec<u8>)> {
    let cache = ReadCache::new(File::open(path)?);
    let remaining = Cell::new(64 * 1024 * 1024);
    let reader = BoundedElfRead {
        cache: &cache,
        remaining: &remaining,
    };
    let elf = object::File::parse(reader).context("GDB_CAPTURE_BOOTSTRAP_ELF_INVALID")?;
    let mut selected = None;
    for (index, symbol) in elf.symbols().enumerate() {
        ensure!(index < 200000, "GDB_CAPTURE_BOOTSTRAP_SYMBOL_LIMIT");
        let name = symbol
            .name()
            .context("GDB_CAPTURE_BOOTSTRAP_SYMBOL_NAME_INVALID")?;
        if !name_parts.iter().all(|part| name.contains(part)) {
            continue;
        }
        if containing_pc.is_some_and(|pc| {
            symbol.address() > pc
                || symbol
                    .address()
                    .checked_add(symbol.size())
                    .is_none_or(|end| pc >= end)
        }) {
            continue;
        }
        ensure!(
            selected.replace(symbol).is_none(),
            "GDB_CAPTURE_BOOTSTRAP_SYMBOL_AMBIGUOUS"
        );
    }
    let symbol = selected.context("GDB_CAPTURE_BOOTSTRAP_SYMBOL_UNAVAILABLE")?;
    ensure!(
        symbol.is_definition()
            && symbol.kind() == object::SymbolKind::Text
            && (4..=maximum).contains(&symbol.size())
            && symbol.size() % 4 == 0
            && symbol.address() % 4 == 0,
        "GDB_CAPTURE_BOOTSTRAP_SYMBOL_INVALID"
    );
    Ok((
        symbol.address(),
        bootstrap_code_range_bytes(path, symbol.address(), symbol.size())?,
    ))
}

fn bootstrap_code_range_bytes(path: &Path, address: u64, size: u64) -> Result<Vec<u8>> {
    ensure!(
        address % 4 == 0 && size > 0 && size <= 4096 && size % 4 == 0,
        "GDB_CAPTURE_BOOTSTRAP_RANGE_INVALID"
    );
    let ranges = bound_elf_code_ranges(path)?;
    let cache = ReadCache::new(File::open(path)?);
    let remaining = Cell::new(64 * 1024 * 1024);
    let reader = BoundedElfRead {
        cache: &cache,
        remaining: &remaining,
    };
    let elf = object::File::parse(reader).context("GDB_CAPTURE_BOOTSTRAP_ELF_INVALID")?;
    let end = address
        .checked_add(size)
        .context("GDB_CAPTURE_BOOTSTRAP_RANGE_INVALID")?;
    ensure!(
        ranges.iter().any(|[lo, hi]| *lo <= address && end <= *hi),
        "GDB_CAPTURE_BOOTSTRAP_RANGE_INVALID"
    );
    let mut offset = None;
    for segment in elf.segments() {
        let start = segment.address();
        let segment_end = start
            .checked_add(segment.size())
            .context("GDB_CAPTURE_BOOTSTRAP_RANGE_INVALID")?;
        if start >= end || segment_end <= address {
            continue;
        }
        let (file_offset, file_size) = segment.file_range();
        ensure!(
            start <= address
                && start
                    .checked_add(file_size)
                    .is_some_and(|limit| end <= limit)
                && matches!(segment.flags(), object::SegmentFlags::Elf { p_flags }
                    if p_flags & object::elf::PF_X != 0 && p_flags & object::elf::PF_W == 0),
            "GDB_CAPTURE_BOOTSTRAP_LOAD_INVALID"
        );
        let candidate = file_offset
            .checked_add(address - start)
            .context("GDB_CAPTURE_BOOTSTRAP_RANGE_INVALID")?;
        ensure!(
            offset.replace(candidate).is_none(),
            "GDB_CAPTURE_BOOTSTRAP_LOAD_AMBIGUOUS"
        );
    }
    let code = reader
        .read_bytes_at(offset.context("GDB_CAPTURE_BOOTSTRAP_LOAD_MISSING")?, size)
        .map_err(|()| anyhow::anyhow!("GDB_CAPTURE_BOOTSTRAP_READ_FAILED"))?;
    Ok(code.to_vec())
}

fn bootstrap_kernel_entry_bytes(path: &Path) -> Result<(u64, Vec<u8>)> {
    let cache = ReadCache::new(File::open(path)?);
    let remaining = Cell::new(64 * 1024 * 1024);
    let elf = object::File::parse(BoundedElfRead {
        cache: &cache,
        remaining: &remaining,
    })?;
    // The loaded Kernel code comparison needs an image anchor, not a call to
    // current_pid_for_core. That getter may be fully inlined. The actual ELF
    // entry is mandatory even when its _start symbol has no size or is absent.
    let entry = elf.entry();
    ensure!(
        (0x4000_0000..=0xbfff_ffc0).contains(&entry),
        "GDB_CAPTURE_BOOTSTRAP_KERNEL_ENTRY_INVALID"
    );
    Ok((entry, bootstrap_code_range_bytes(path, entry, 64)?))
}

fn prepare_bootstrap_image_plan(
    elf_path: &Path,
    kernel_path: PathBuf,
    config: &CaptureConfig,
) -> Result<BootstrapImagePlan> {
    let kernel_sha256 = hash(&kernel_path)?;
    ensure!(
        Some(kernel_sha256.as_str()) == config.expected_kernel_elf_sha256.as_deref(),
        "GDB_CAPTURE_BOOTSTRAP_KERNEL_ELF_MISMATCH"
    );
    let site = config
        .instruction_address
        .context("GDB_CAPTURE_BOOTSTRAP_CONFIG_INVALID")?;
    let (instruction_address, code) = bootstrap_function_bytes(
        elf_path,
        &["NativeBootstrapDriverV1", "service_with"],
        Some(site),
        1024,
    )?;
    ensure!(
        code.len() == 360 && hex::encode(Sha256::digest(&code)) == BOOTSTRAP_SITE_SPAN_SHA256,
        "GDB_CAPTURE_BOOTSTRAP_COMPILER_LANE_UNSUPPORTED"
    );
    let offset = usize::try_from(site - instruction_address)?;
    // Reviewed source/ABI lane: the predecessor loads self from [sp,#8], then
    // this instruction copies phase from [x9,#24]. No guessed live expression.
    ensure!(
        offset >= 4
            && offset + 4 <= code.len()
            && code[offset - 4..offset] == 0xf940_07e9u32.to_le_bytes()
            && code[offset..offset + 4] == 0xf940_0d28u32.to_le_bytes(),
        "GDB_CAPTURE_BOOTSTRAP_SELF_OPERAND_UNBOUND"
    );
    // Bind the discriminant interpretation to the earlier actual compiler
    // sequence accepting exactly values 5 and 6 at this branch.
    let tag_guard: Vec<u8> = [0xb940_1908u32, 0xf100_1508, 0xf100_0908]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    ensure!(
        offset >= tag_guard.len()
            && (0..offset - tag_guard.len() + 1)
                .step_by(4)
                .filter(|start| code[*start..*start + tag_guard.len()] == tag_guard)
                .count()
                == 1,
        "GDB_CAPTURE_BOOTSTRAP_PHASE_OPERAND_UNBOUND"
    );
    let (kernel_code_address, kernel_code) = bootstrap_kernel_entry_bytes(&kernel_path)?;
    let kernel_cache = ReadCache::new(File::open(&kernel_path)?);
    let kernel_remaining = Cell::new(64 * 1024 * 1024);
    let kernel_object = object::File::parse(BoundedElfRead {
        cache: &kernel_cache,
        remaining: &kernel_remaining,
    })?;
    let mut kernel_data_ranges = Vec::new();
    for segment in kernel_object.segments() {
        if !matches!(segment.flags(), object::SegmentFlags::Elf { p_flags }
            if p_flags & object::elf::PF_W != 0 && p_flags & object::elf::PF_X == 0)
        {
            continue;
        }
        let end = segment
            .address()
            .checked_add(segment.size())
            .context("GDB_CAPTURE_BOOTSTRAP_KERNEL_DATA_INVALID")?;
        ensure!(
            segment.address() >= 0x4000_0000 && end <= 0xc000_0000 && end > segment.address(),
            "GDB_CAPTURE_BOOTSTRAP_KERNEL_DATA_INVALID"
        );
        kernel_data_ranges.push([segment.address(), end]);
    }
    ensure!(
        !kernel_data_ranges.is_empty() && kernel_data_ranges.len() <= 16,
        "GDB_CAPTURE_BOOTSTRAP_KERNEL_DATA_INVALID"
    );
    let cache = ReadCache::new(File::open(elf_path)?);
    let remaining = Cell::new(64 * 1024 * 1024);
    let object = object::File::parse(BoundedElfRead {
        cache: &cache,
        remaining: &remaining,
    })?;
    let mut max_end = 0u64;
    for segment in object.segments() {
        max_end = max_end.max(
            segment
                .address()
                .checked_add(segment.size())
                .context("GDB_CAPTURE_BOOTSTRAP_STACK_RANGE_INVALID")?,
        );
    }
    let stack_base = max_end
        .checked_add(0x1f_ffff)
        .context("GDB_CAPTURE_BOOTSTRAP_STACK_RANGE_INVALID")?
        & !0x1f_ffff;
    let stack_top = stack_base
        .checked_add(0x20_0000 - 16)
        .context("GDB_CAPTURE_BOOTSTRAP_STACK_RANGE_INVALID")?;
    ensure!(
        stack_base != 0 && stack_top < 0x4000_0000,
        "GDB_CAPTURE_BOOTSTRAP_STACK_RANGE_INVALID"
    );
    Ok(BootstrapImagePlan {
        kernel_path,
        kernel_sha256,
        kernel_code_address,
        kernel_code_hex: hex::encode(kernel_code),
        instruction_address,
        instruction_hex: hex::encode(&code),
        instruction_sha256: hex::encode(Sha256::digest(&code)),
        site,
        stack_base,
        stack_top,
        entry: object.entry(),
        slot_count: abi::proc::PID_SLOT_COUNT_V1,
        committed_phase: abi::proc::ENV_CREATION_PHASE_COMMITTED,
        source_path: fs::canonicalize(
            crate::env::env_utils::workspace_root().join(BOOTSTRAP_SOURCE),
        )?,
        kernel_data_ranges,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct BootstrapCpuIdentity {
    cpu_index: u32,
    qom_path: String,
    mp_affinity: u64,
}

fn validate_bootstrap_cpu_census(value: &serde_json::Value) -> Result<Vec<(u32, String)>> {
    let rows = value["return"]
        .as_array()
        .context("GDB_CAPTURE_BOOTSTRAP_CPU_CENSUS_INVALID")?;
    ensure!(rows.len() == 4, "GDB_CAPTURE_BOOTSTRAP_CPU_CENSUS_INVALID");
    let mut result = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    let mut indices = std::collections::BTreeSet::new();
    for row in rows {
        let index = row["cpu-index"]
            .as_u64()
            .filter(|index| *index < 4)
            .context("GDB_CAPTURE_BOOTSTRAP_CPU_INDEX_INVALID")? as u32;
        let path = row["qom-path"]
            .as_str()
            .context("GDB_CAPTURE_BOOTSTRAP_CPU_PATH_INVALID")?;
        ensure!(
            row["target"] == "aarch64"
                && path.starts_with("/machine/")
                && path.len() <= 256
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-.[]".contains(&b))
                && paths.insert(path.to_string())
                && indices.insert(index),
            "GDB_CAPTURE_BOOTSTRAP_CPU_CENSUS_INVALID"
        );
        // QMP thread-id is a host thread ID. It is intentionally not consumed.
        result.push((index, path.to_owned()));
    }
    result.sort_unstable();
    Ok(result)
}

fn bootstrap_cpu_census(
    qmp: &mut crate::qemu::qmp::QmpConnection,
    deadline: Instant,
) -> Result<Vec<BootstrapCpuIdentity>> {
    let mut query =
        |command: &str, arguments: Option<serde_json::Value>| -> Result<serde_json::Value> {
            check_deadline(Some(deadline))?;
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(2));
            let result = qmp
                .send_execute_with_response(command, arguments, "bootstrap-cpu-census", wait)
                .map_err(|_| anyhow::anyhow!("GDB_CAPTURE_BOOTSTRAP_QMP_UNAVAILABLE"))?;
            check_deadline(Some(deadline))?;
            ensure!(
                serde_json::to_vec(&result)?.len() <= 8192,
                "GDB_CAPTURE_BOOTSTRAP_QMP_OVERSIZED"
            );
            Ok(result)
        };
    bootstrap_cpu_census_with(&mut query)
}

fn bootstrap_cpu_census_with(
    query: &mut impl FnMut(&str, Option<serde_json::Value>) -> Result<serde_json::Value>,
) -> Result<Vec<BootstrapCpuIdentity>> {
    let status = query("query-status", None)?;
    ensure!(
        status["return"]["running"] == false && status["return"]["status"] == "debug",
        "GDB_CAPTURE_BOOTSTRAP_VM_NOT_DEBUG_STOPPED"
    );
    let version = query("query-version", None)?;
    let version = &version["return"]["qemu"];
    ensure!(
        version["major"] == 11 && version["minor"] == 0 && version["micro"] == 1,
        "GDB_CAPTURE_BOOTSTRAP_QEMU_VERSION_UNSUPPORTED"
    );
    let rows = validate_bootstrap_cpu_census(&query("query-cpus-fast", None)?)?;
    let mut result = Vec::new();
    let mut affinities = std::collections::BTreeSet::new();
    for (cpu_index, qom_path) in rows {
        let affinity = query(
            "qom-get",
            Some(json!({"path": qom_path, "property":"mp-affinity"})),
        )?;
        let mp_affinity = affinity["return"]
            .as_u64()
            .filter(|value| *value != u64::MAX)
            .context("GDB_CAPTURE_BOOTSTRAP_AFFINITY_UNAVAILABLE")?;
        let el2 = query(
            "qom-get",
            Some(json!({"path":qom_path, "property":"has_el2"})),
        )?;
        ensure!(
            el2["return"] == false && affinities.insert(mp_affinity & 0x00ff_ffff),
            "GDB_CAPTURE_BOOTSTRAP_AFFINITY_INVALID"
        );
        result.push(BootstrapCpuIdentity {
            cpu_index,
            qom_path,
            mp_affinity,
        });
    }
    let status = query("query-status", None)?;
    ensure!(
        status["return"]["running"] == false && status["return"]["status"] == "debug",
        "GDB_CAPTURE_BOOTSTRAP_VM_NOT_DEBUG_STOPPED"
    );
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BootstrapCensusRequest {
    schema: String,
    token: String,
    stage: u8,
    stop_id: u32,
}

struct BootstrapCensusExchange<'a> {
    root: &'a Path,
    token: &'a str,
    qmp: &'a mut crate::qemu::qmp::QmpConnection,
    deadline: Instant,
    first: Option<(u32, Vec<BootstrapCpuIdentity>)>,
    complete: bool,
}

impl BootstrapCensusExchange<'_> {
    fn poll(&mut self) -> Result<()> {
        if self.complete {
            return Ok(());
        }
        let stage = if self.first.is_some() { 2 } else { 1 };
        let path = self
            .root
            .join(format!("bootstrap-census-request-{stage}.json"));
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => anyhow::bail!("GDB_CAPTURE_BOOTSTRAP_CENSUS_REQUEST_INVALID"),
        }
        let (value, _) = read_stop_observation(&path)?;
        let request: BootstrapCensusRequest = serde_json::from_value(value)
            .map_err(|_| anyhow::anyhow!("GDB_CAPTURE_BOOTSTRAP_CENSUS_REQUEST_INVALID"))?;
        ensure!(
            request.schema == "kagiroi.gdb.bootstrap_census_request.v1"
                && request.token == self.token
                && request.stage == stage
                && request.stop_id > 0,
            "GDB_CAPTURE_BOOTSTRAP_CENSUS_REQUEST_INVALID"
        );
        let cpus = bootstrap_cpu_census(self.qmp, self.deadline)?;
        if let Some((stop_id, first)) = self.first.as_ref() {
            ensure!(
                *stop_id == request.stop_id && *first == cpus,
                "GDB_CAPTURE_BOOTSTRAP_CENSUS_CHANGED"
            );
        }
        let reply = json!({"schema":"kagiroi.gdb.bootstrap_census_reply.v1", "token":self.token,
            "stage":stage,"stop_id":request.stop_id,"cpus":cpus,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false});
        let stage_path = self
            .root
            .join(format!("bootstrap-census-reply-{stage}.stage"));
        let final_path = self
            .root
            .join(format!("bootstrap-census-reply-{stage}.json"));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage_path)?;
        serde_json::to_writer(&mut file, &reply)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        check_deadline(Some(self.deadline))?;
        fs::hard_link(&stage_path, &final_path)?;
        fs::remove_file(&stage_path)?;
        if stage == 1 {
            self.first = Some((request.stop_id, cpus));
        } else {
            self.complete = true;
        }
        Ok(())
    }
}

const BOOTSTRAP_FINISH_COMMAND: &str = "script bootstrap_finish()";

fn bootstrap_layout_command(plan: &BootstrapImagePlan, user_elf: &Path) -> Result<String> {
    let input = json!({"plan":plan, "user_elf":user_elf});
    let script = format!(
        "import json\ngdb_bootstrap_input = json.loads({})\n{}",
        serde_json::to_string(&serde_json::to_string(&input)?)?,
        BOOTSTRAP_LAYOUT_SCRIPT
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

const BOOTSTRAP_LAYOUT_SCRIPT: &str = r#"
import os
gdb_bootstrap_layout = None
gdb_bootstrap_observed = False
gdb_bootstrap_publish = None

class BootstrapUnavailable(Exception):
    pass

def bootstrap_require(condition, reason):
    if not condition:
        raise BootstrapUnavailable(reason)

def bootstrap_type(value):
    result = value.GetCanonicalType()
    bootstrap_require(result.IsValid() and 0 < result.GetByteSize() <= 16 * 1024 * 1024, 'layout_unavailable')
    return result

def bootstrap_field(value, name):
    value = bootstrap_type(value)
    bootstrap_require(value.GetNumberOfFields() <= 64, 'layout_unavailable')
    matches = []
    for index in range(value.GetNumberOfFields()):
        field = value.GetFieldAtIndex(index)
        if field.GetName() != name:
            continue
        child = bootstrap_type(field.GetType())
        offset = field.GetOffsetInBytes()
        bootstrap_require(0 <= offset and offset + child.GetByteSize() <= value.GetByteSize(), 'layout_unavailable')
        matches.append((offset, child))
    bootstrap_require(len(matches) == 1, 'layout_unavailable')
    return matches[0]

def bootstrap_array(value, count, index):
    value = bootstrap_type(value)
    bootstrap_require(value.IsArrayType() and 0 <= index < count, 'layout_unavailable')
    child = bootstrap_type(value.GetArrayElementType())
    bootstrap_require(value.GetByteSize() == count * child.GetByteSize(), 'layout_unavailable')
    return index * child.GetByteSize(), child

def bootstrap_nested_type(value, suffix):
    # Only aggregate type metadata is traversed. Never follow pointer/reference
    # types, materialize an SBValue, or read a ProcTable/driver aggregate.
    pending = [(0, bootstrap_type(value), 0)]
    matches = []
    visited = 0
    while pending:
        offset, current, depth = pending.pop()
        visited += 1
        bootstrap_require(visited <= 64 and depth <= 5, 'layout_unavailable')
        name = current.GetName() or ''
        if name == suffix or name.endswith('::' + suffix):
            matches.append((offset, current))
            continue
        if current.IsArrayType() or current.IsPointerType() or current.IsReferenceType():
            continue
        bootstrap_require(current.GetNumberOfFields() <= 16, 'layout_unavailable')
        for index in range(current.GetNumberOfFields()):
            field = current.GetFieldAtIndex(index)
            raw_child = field.GetType().GetCanonicalType()
            bootstrap_require(raw_child.IsValid(), 'layout_unavailable')
            if raw_child.GetByteSize() == 0:
                continue
            child = bootstrap_type(raw_child)
            local = field.GetOffsetInBytes()
            bootstrap_require(local >= 0 and local + child.GetByteSize() <= current.GetByteSize(), 'layout_unavailable')
            pending.append((offset + local, child, depth + 1))
    bootstrap_require(len(matches) == 1, 'layout_unavailable')
    return matches[0]

def bootstrap_module(path):
    module = lldb.target.FindModule(lldb.SBFileSpec(path))
    bootstrap_require(module.IsValid(), 'layout_unavailable')
    spec = module.GetFileSpec()
    actual = os.path.realpath(os.path.join(spec.GetDirectory() or '', spec.GetFilename() or ''))
    bootstrap_require(actual == path, 'layout_unavailable')
    return module

def bootstrap_global(module, name):
    symbols = module.FindSymbols(name, lldb.eSymbolTypeData)
    bootstrap_require(symbols.GetSize() == 1, 'layout_unavailable')
    symbol = symbols.GetContextAtIndex(0).GetSymbol()
    symbol_start = symbol.GetStartAddress().GetLoadAddress(lldb.target)
    symbol_end = symbol.GetEndAddress().GetLoadAddress(lldb.target)
    values = module.FindGlobalVariables(lldb.target, name, 2)
    bootstrap_require(values.GetSize() == 1, 'layout_unavailable')
    value = values.GetValueAtIndex(0)
    bootstrap_require(value.IsValid(), 'layout_unavailable')
    bootstrap_require(value.GetName() in (name, name.rsplit('::', 1)[-1]), 'layout_unavailable')
    address = value.GetAddress().GetLoadAddress(lldb.target)
    value_type = bootstrap_type(value.GetType())
    bootstrap_require(type(address) is int and 0 < address < 0xffffffffffffffff
                      and address + value_type.GetByteSize() < 0xffffffffffffffff, 'layout_unavailable')
    bootstrap_require(symbol.IsValid() and address == symbol_start
                      and symbol_end - symbol_start == value_type.GetByteSize(), 'layout_unavailable')
    bootstrap_require(any(start <= address and address + value_type.GetByteSize() <= end
                          for start, end in gdb_bootstrap_input['plan']['kernel_data_ranges']), 'layout_unavailable')
    return address, value_type

def bootstrap_scalar(array_or_scalar, width, count=None):
    address, value_type = array_or_scalar
    if count is not None:
        _, element = bootstrap_array(value_type, count, 0)
        bootstrap_require(element.GetByteSize() == width, 'layout_unavailable')
    else:
        bootstrap_require(value_type.GetByteSize() == width, 'layout_unavailable')
    bootstrap_require(address % width == 0, 'layout_unavailable')
    return address

def bootstrap_mirror(module, name, slots):
    address, value_type = bootstrap_global(module, name)
    result = {}
    for name, width in [('pids', 4), ('roots', 8), ('incarnations', 8), ('controls', 8)]:
        offset, array = bootstrap_field(value_type, name)
        element_offset, element = bootstrap_array(array, slots, 1)
        bootstrap_require(element.GetByteSize() == width, 'layout_unavailable')
        result[name] = address + offset + element_offset
    return result

def bootstrap_resolve_layout():
    plan = gdb_bootstrap_input['plan']
    kernel = bootstrap_module(plan['kernel_path'])
    user = bootstrap_module(gdb_bootstrap_input['user_elf'])
    site = user.ResolveFileAddress(plan['site'])
    line = site.GetLineEntry()
    function = site.GetFunction()
    bootstrap_require(site.IsValid() and line.IsValid() and function.IsValid(), 'layout_unavailable')
    spec = line.GetFileSpec()
    source = os.path.realpath(os.path.join(spec.GetDirectory() or '', spec.GetFilename() or ''))
    name = function.GetName() or ''
    bootstrap_require(source == plan['source_path'] and line.GetLine() == 142
                      and 'NativeBootstrapDriverV1' in name and 'service_with' in name
                      and function.GetStartAddress().GetFileAddress() == plan['instruction_address']
                      and function.GetEndAddress().GetFileAddress() == plan['instruction_address'] + len(bytes.fromhex(plan['instruction_hex'])), 'layout_unavailable')
    cpu = 'kagiroi_kernel::arch::aarch64::cpu::'
    proc = 'kagiroi_kernel::proc::arch::aarch64::'
    result = {
        'mpidrs': bootstrap_scalar(bootstrap_global(kernel, cpu + 'CORE_MPIDR'), 8, 4),
        'online': bootstrap_scalar(bootstrap_global(kernel, cpu + 'ONLINE_CPU_BITMAP'), 8),
        'topology': bootstrap_scalar(bootstrap_global(kernel, cpu + 'ONLINE_CPU_TOPOLOGY_SEQUENCE'), 8),
        'pids': bootstrap_scalar(bootstrap_global(kernel, proc + 'CORE_CURRENT_PID'), 4, 4),
        'initialized': bootstrap_scalar(bootstrap_global(kernel, proc + 'CORE_CURRENT_PID_INITIALIZED'), 1, 4),
        'proc_identity': bootstrap_mirror(kernel, 'kagiroi_kernel::proc::execution_address_identity::IDENTITIES', plan['slot_count']),
        'mapping_identity': bootstrap_mirror(kernel, 'kagiroi_kernel::memory::mapping_lease::EXECUTION_ADDRESS_IDENTITIES', plan['slot_count']),
    }
    table_address, mutex_type = bootstrap_global(kernel, proc + 'PROC_TABLE')
    table_offset, table_type = bootstrap_nested_type(mutex_type, 'ProcTable')
    lock_offset, lock_type = bootstrap_nested_type(mutex_type, 'AtomicBool')
    bootstrap_require(lock_type.GetByteSize() == 1, 'layout_unavailable')
    result['proc_lock'] = table_address + lock_offset
    slots_offset, slots_type = bootstrap_field(table_type, 'slots')
    slot_offset, slot_type = bootstrap_array(slots_type, plan['slot_count'], 1)
    slot_address = table_address + table_offset + slots_offset + slot_offset
    result['slot'] = {}
    for name, width in [('used', 1), ('generation', 2), ('registration_reserved', 1), ('retirement_reserved', 1)]:
        offset, value_type = bootstrap_field(slot_type, name)
        bootstrap_require(value_type.GetByteSize() == width, 'layout_unavailable')
        result['slot'][name] = [slot_address + offset, width]
    entry_offset, entry_type = bootstrap_field(slot_type, 'entry')
    for name, width in [('cr3_phys', 8), ('entry', 8), ('stack', 8), ('creation_phase', 1)]:
        offset, value_type = bootstrap_field(entry_type, name)
        bootstrap_require(value_type.GetByteSize() == width, 'layout_unavailable')
        result['slot'][name] = [slot_address + entry_offset + offset, width]
    driver_name = 'orchestratoros::spawn_server::native_bootstrap::NativeBootstrapDriverV1'
    driver_types = user.FindTypes(driver_name)
    bootstrap_require(0 < driver_types.GetSize() <= 32, 'layout_unavailable')
    exact_driver_types = []
    for index in range(driver_types.GetSize()):
        candidate = driver_types.GetTypeAtIndex(index)
        bootstrap_require(candidate.IsValid(), 'layout_unavailable')
        if candidate.GetName() == driver_name:
            exact_driver_types.append(candidate)
    # Even repeated handles/DIEs are rejected; no inferred equivalence or
    # first-match selection may turn an ambiguous mandatory layout into one.
    bootstrap_require(len(exact_driver_types) == 1, 'layout_unavailable')
    driver = bootstrap_type(exact_driver_types[0])
    bootstrap_require(driver.GetName() == driver_name and not driver.IsPointerType()
                      and not driver.IsReferenceType() and driver.GetByteSize() <= 2048, 'layout_unavailable')
    phase_offset, phase_type = bootstrap_field(driver, 'phase')
    bootstrap_require(phase_offset == 24 and phase_type.GetByteSize() >= 4, 'layout_unavailable')
    result['driver_size'] = driver.GetByteSize()
    result['phase_offset'] = phase_offset
    result['counts'] = None
    try:
        next_offset, next_type = bootstrap_field(driver, 'next')
        targets_offset, targets_type = bootstrap_field(driver, 'targets')
        len_offset, len_type = bootstrap_field(targets_type, 'len')
        bootstrap_require(next_type.GetByteSize() == len_type.GetByteSize() == 8
                          and not next_type.IsPointerType() and not len_type.IsPointerType()
                          and not next_type.IsReferenceType() and not len_type.IsReferenceType()
                          and next_type.GetNumberOfFields() == len_type.GetNumberOfFields() == 0, 'layout_unavailable')
        result['counts'] = [next_offset, targets_offset + len_offset]
    except BootstrapUnavailable:
        pass
    return result

try:
    gdb_bootstrap_layout = bootstrap_resolve_layout()
except BaseException:
    gdb_bootstrap_layout = None
"#;

fn bootstrap_state_capture_command(
    root: &Path,
    plan: &BootstrapImagePlan,
    capture_id: &str,
    remaining_ms: u64,
) -> Result<String> {
    ensure!(remaining_ms > 0, "GDB_CAPTURE_BOOTSTRAP_DEADLINE_EXHAUSTED");
    let input =
        json!({"root":root, "plan":plan, "capture_id":capture_id, "remaining_ms":remaining_ms});
    let script = format!(
        "import json\ngdb_bootstrap_runtime = json.loads({})\n{}",
        serde_json::to_string(&serde_json::to_string(&input)?)?,
        BOOTSTRAP_STATE_SCRIPT
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

const BOOTSTRAP_STATE_SCRIPT: &str = r#"
import hashlib, json, os, re, stat, time, xml.etree.ElementTree as ET
gdb_bootstrap_observed = False
gdb_bootstrap_publish = None
bootstrap_deadline = time.monotonic() + gdb_bootstrap_runtime['remaining_ms'] / 1000
bootstrap_memory_bytes = 0
bootstrap_allowed_reads = set()
bootstrap_stop_id = None
bootstrap_selected_tid = None

def bootstrap_tick():
    bootstrap_require(time.monotonic() < bootstrap_deadline, 'deadline_exhausted')

def bootstrap_stopped():
    bootstrap_tick()
    p = lldb.process
    bootstrap_require(p.GetState() == lldb.eStateStopped, 'stop_changed')
    if bootstrap_stop_id is not None:
        bootstrap_require(p.GetStopID() == bootstrap_stop_id and p.GetNumThreads() == 4, 'stop_changed')
        bootstrap_require(p.GetSelectedThread().GetThreadID() == bootstrap_selected_tid, 'wrong_thread')

def bootstrap_packet(packet):
    bootstrap_stopped()
    # Every call below constructs one fixed read/selection packet. No packet
    # string or read range is supplied by the public configuration.
    result = lldb.SBCommandReturnObject()
    lldb.debugger.GetCommandInterpreter().HandleCommand('process plugin packet send ' + packet, result)
    output = result.GetOutput() or ''
    match = re.fullmatch(r'  packet: ' + re.escape(packet) + r'\nresponse: ([\s\S]*)\n', output)
    bootstrap_require(result.Succeeded() and len(output) <= 262144 and match is not None, 'packet_unavailable')
    response = match.group(1)
    bootstrap_require(response and not response.startswith('E') and '\nerror:' not in response, 'packet_unavailable')
    del output, result, match
    return response

def bootstrap_tid(text):
    match = re.fullmatch(r'(?:p([0-9a-f]+)\.)?([0-9a-f]+)', text)
    bootstrap_require(match is not None, 'wrong_thread')
    pid = int(match.group(1), 16) if match.group(1) is not None else None
    tid = int(match.group(2), 16)
    bootstrap_require((pid is None or 0 < pid <= 0xffffffff) and 1 <= tid <= 4, 'wrong_thread')
    return pid, tid

def bootstrap_wire_thread():
    reply = bootstrap_packet('?')
    bootstrap_require(reply.startswith('T05') and reply.endswith(';'), 'wrong_stop')
    fields = {}
    for item in reply[3:-1].split(';'):
        key, separator, value = item.partition(':')
        bootstrap_require(separator and key not in fields, 'wrong_stop')
        fields[key] = value
    bootstrap_require('thread' in fields, 'wrong_thread')
    wire = fields['thread']
    _, tid = bootstrap_tid(wire)
    bootstrap_require(tid == lldb.process.GetSelectedThread().GetThreadID(), 'wrong_thread')
    ids = []
    reply = bootstrap_packet('qfThreadInfo')
    for _ in range(5):
        if reply == 'l':
            break
        bootstrap_require(reply.startswith('m') and len(reply) <= 256, 'wrong_thread')
        ids.extend(reply[1:].split(','))
        bootstrap_require(len(ids) <= 4, 'wrong_thread')
        reply = bootstrap_packet('qsThreadInfo')
    bootstrap_require(reply == 'l' and len(ids) == 4 and len(set(ids)) == 4 and wire in ids, 'wrong_thread')
    parsed = [bootstrap_tid(item) for item in ids]
    bootstrap_require({pid for pid, _ in parsed} == {bootstrap_tid(wire)[0]}
                      and {tid for _, tid in parsed} == {1, 2, 3, 4}, 'wrong_thread')
    bootstrap_require(bootstrap_packet('Hg' + wire) == 'OK', 'wrong_thread')
    bootstrap_require(bootstrap_packet('qC') == 'QC' + wire, 'wrong_thread')
    return wire, tid

def bootstrap_core_registers():
    encoded = bootstrap_packet('g')
    # QEMU's aarch64 core feature: x0..x30, sp, pc (u64 LE), cpsr (u32 LE).
    # The full packet is transient; only these fixed fields survive decoding.
    bootstrap_require(re.fullmatch('[0-9a-fA-F]{536}', encoded) is not None, 'register_unavailable')
    raw = bytes.fromhex(encoded)
    result = {'sp':int.from_bytes(raw[248:256], 'little'),
              'pc':int.from_bytes(raw[256:264], 'little'),
              'pstate':int.from_bytes(raw[264:268], 'little'),
              'self':int.from_bytes(raw[72:80], 'little')}
    del raw, encoded
    return result

def bootstrap_sysreg_ids():
    encoded = ''
    for _ in range(128):
        packet = 'qXfer:features:read:system-registers.xml:' + format(len(encoded), 'x') + ',400'
        chunk = bootstrap_packet(packet)
        bootstrap_require(chunk[0] in 'ml' and 1 < len(chunk) <= 1025, 'sysreg_unavailable')
        encoded += chunk[1:]
        bootstrap_require(len(encoded) <= 131072 and '<!ENTITY' not in encoded, 'sysreg_unavailable')
        if chunk[0] == 'l':
            break
    else:
        raise BootstrapUnavailable('sysreg_unavailable')
    try:
        feature = ET.fromstring(encoded)
    except BaseException:
        raise BootstrapUnavailable('sysreg_unavailable')
    bootstrap_require(feature.tag == 'feature' and feature.get('name') == 'org.qemu.gdb.arm.sys.regs', 'sysreg_unavailable')
    result = {}
    for field in feature:
        if field.tag != 'reg' or field.get('name') not in ('TTBR0_EL1', 'TCR_EL1'):
            continue
        name = field.get('name')
        number = field.get('regnum', '')
        bootstrap_require(name not in result and field.get('bitsize') == '64'
                          and re.fullmatch('[0-9]{1,4}', number) is not None, 'sysreg_unavailable')
        result[name] = int(number)
    bootstrap_require(set(result) == {'TTBR0_EL1', 'TCR_EL1'} and len(set(result.values())) == 2, 'sysreg_unavailable')
    return result

def bootstrap_sysregs(ids):
    result = {}
    for name in ('TTBR0_EL1', 'TCR_EL1'):
        encoded = bootstrap_packet('p' + format(ids[name], 'x'))
        bootstrap_require(re.fullmatch('[0-9a-fA-F]{16}', encoded) is not None, 'sysreg_unavailable')
        result[name] = int.from_bytes(bytes.fromhex(encoded), 'little')
    return result

def bootstrap_census(stage):
    root = gdb_bootstrap_runtime['root']
    request = {'schema':'kagiroi.gdb.bootstrap_census_request.v1',
               'token':gdb_bootstrap_runtime['capture_id'], 'stage':stage, 'stop_id':bootstrap_stop_id}
    request_path = os.path.join(root, 'bootstrap-census-request-' + str(stage) + '.json')
    stage_path = request_path + '.stage'
    descriptor = os.open(stage_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        payload = (json.dumps(request, sort_keys=True, separators=(',', ':')) + '\n').encode()
        bootstrap_require(os.write(descriptor, payload) == len(payload), 'census_unavailable')
        os.fsync(descriptor)
    finally:
        os.close(descriptor)
    os.link(stage_path, request_path, follow_symlinks=False)
    os.unlink(stage_path)
    path = os.path.join(root, 'bootstrap-census-reply-' + str(stage) + '.json')
    while not os.path.lexists(path):
        bootstrap_stopped()
        time.sleep(0.01)
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    try:
        metadata = os.fstat(descriptor)
        bootstrap_require(stat.S_ISREG(metadata.st_mode) and metadata.st_uid == os.geteuid()
                          and metadata.st_mode & 0o022 == 0 and 0 < metadata.st_size <= 4096, 'census_unavailable')
        payload = os.read(descriptor, 4097)
        bootstrap_require(len(payload) == metadata.st_size, 'census_unavailable')
    finally:
        os.close(descriptor)
    value = json.loads(payload)
    bootstrap_require(set(value) == {'schema','token','stage','stop_id','cpus','role','acceptance_eligible','release_proof'}
                      and value['schema'] == 'kagiroi.gdb.bootstrap_census_reply.v1'
                      and value['token'] == request['token'] and type(value['stage']) is int and value['stage'] == stage
                      and type(value['stop_id']) is int and value['stop_id'] == bootstrap_stop_id and value['role'] == 'diagnostic_fallback'
                      and value['acceptance_eligible'] is False and value['release_proof'] is False, 'census_unavailable')
    cpus = value['cpus']
    bootstrap_require(type(cpus) is list and len(cpus) == 4, 'census_unavailable')
    for index, cpu in enumerate(cpus):
        bootstrap_require(set(cpu) == {'cpu_index','qom_path','mp_affinity'} and type(cpu['cpu_index']) is int
                          and cpu['cpu_index'] == index and type(cpu['mp_affinity']) is int
                          and 0 <= cpu['mp_affinity'] < 0xffffffffffffffff
                          and type(cpu['qom_path']) is str and cpu['qom_path'].startswith('/machine/')
                          and len(cpu['qom_path']) <= 256, 'census_unavailable')
    bootstrap_require(len({cpu['qom_path'] for cpu in cpus}) == 4
                      and len({cpu['mp_affinity'] & 0xffffff for cpu in cpus}) == 4, 'census_unavailable')
    return cpus

def bootstrap_permit(address, width):
    bootstrap_require(type(address) is int and type(width) is int and address > 0 and 0 < width <= 1024
                      and address + width < 0xffffffffffffffff, 'memory_unavailable')
    bootstrap_allowed_reads.add((address, width))

def bootstrap_memory(address, width):
    global bootstrap_memory_bytes
    bootstrap_stopped()
    bootstrap_require((address, width) in bootstrap_allowed_reads, 'memory_unavailable')
    bootstrap_memory_bytes += width
    bootstrap_require(bootstrap_memory_bytes <= 4096, 'memory_limit')
    encoded = bootstrap_packet('m' + format(address, 'x') + ',' + format(width, 'x'))
    bootstrap_require(len(encoded) == width * 2 and re.fullmatch('[0-9a-fA-F]+', encoded) is not None, 'memory_unavailable')
    return bytes.fromhex(encoded)

def bootstrap_word(address, width):
    return int.from_bytes(bootstrap_memory(address, width), 'little')

def bootstrap_register_layout_reads(layout, plan):
    for index in range(4):
        bootstrap_permit(layout['mpidrs'] + 8 * index, 8)
        bootstrap_permit(layout['pids'] + 4 * index, 4)
        bootstrap_permit(layout['initialized'] + index, 1)
    for name in ('online','topology'):
        bootstrap_permit(layout[name], 8)
    bootstrap_permit(layout['proc_lock'], 1)
    for family in ('proc_identity','mapping_identity'):
        for name, address in layout[family].items():
            bootstrap_permit(address, 4 if name == 'pids' else 8)
    for address, width in layout['slot'].values():
        bootstrap_permit(address, width)
    bootstrap_permit(plan['kernel_code_address'], len(bytes.fromhex(plan['kernel_code_hex'])))
    bootstrap_permit(plan['instruction_address'], len(bytes.fromhex(plan['instruction_hex'])))

def bootstrap_context(layout, affinity, root, plan):
    sequence = bootstrap_word(layout['topology'], 8)
    bootstrap_require(sequence >= 4 and sequence % 2 == 0, 'topology_unavailable')
    matches = []
    for index in range(4):
        mpidr = bootstrap_word(layout['mpidrs'] + index * 8, 8)
        if mpidr != 0xffffffffffffffff and mpidr == affinity & 0xffffff:
            matches.append(index)
    bootstrap_require(len(matches) == 1, 'topology_unavailable')
    core = matches[0]
    online = bootstrap_word(layout['online'], 8)
    bootstrap_require(online & (1 << core) and online < 16, 'topology_unavailable')
    bootstrap_require(bootstrap_word(layout['initialized'] + core, 1) == 1, 'pid_unavailable')
    pid = bootstrap_word(layout['pids'] + core * 4, 4)
    bootstrap_require(pid == 1, 'wrong_pid')
    mirrors = []
    for family in ('proc_identity','mapping_identity'):
        fields = layout[family]
        control = bootstrap_word(fields['controls'], 8)
        revision = bootstrap_word(fields['incarnations'], 8)
        observed_pid = bootstrap_word(fields['pids'], 4)
        observed_root = bootstrap_word(fields['roots'], 8)
        bootstrap_require(control & (1 << 63) == 0 and revision > 0 and observed_pid == pid
                          and observed_root == root and root > 0 and root & 0xfff == 0,
                          'address_identity_unavailable')
        bootstrap_require(bootstrap_word(fields['incarnations'], 8) == revision
                          and bootstrap_word(fields['controls'], 8) == control, 'address_identity_unavailable')
        mirrors.append([revision, control])
    bootstrap_require(bootstrap_word(layout['proc_lock'], 1) == 0, 'proc_slot_unavailable')
    slot = {name:bootstrap_word(address, width) for name, (address, width) in layout['slot'].items()}
    bootstrap_require(slot['used'] == 1 and slot['generation'] == 0
                      and slot['registration_reserved'] == slot['retirement_reserved'] == 0
                      and slot['cr3_phys'] == root and slot['entry'] == plan['entry']
                      and slot['stack'] == plan['stack_top'] and slot['creation_phase'] == plan['committed_phase'],
                      'proc_slot_unavailable')
    bootstrap_require(bootstrap_word(layout['proc_lock'], 1) == 0
                      and bootstrap_word(layout['topology'], 8) == sequence
                      and bootstrap_word(layout['pids'] + core * 4, 4) == pid, 'address_identity_unavailable')
    return {'core':core, 'pid':pid, 'root':root, 'mirrors':mirrors, 'slot':slot, 'topology':sequence, 'online':online}

def bootstrap_observe():
    global bootstrap_stop_id, bootstrap_selected_tid
    bootstrap_tick()
    bootstrap_require(gdb_bootstrap_layout is not None, 'layout_unavailable')
    plan = gdb_bootstrap_runtime['plan']
    layout = gdb_bootstrap_layout
    bootstrap_register_layout_reads(layout, plan)
    p = lldb.process
    bootstrap_require(p.GetState() == lldb.eStateStopped and lldb.target.GetNumBreakpoints() == 1, 'wrong_stop')
    b = lldb.target.GetBreakpointAtIndex(0)
    bootstrap_require(b.GetNumLocations() == 1
                      and b.GetLocationAtIndex(0).GetAddress().GetLoadAddress(lldb.target) == plan['site'], 'wrong_stop')
    initial_stop = p.GetStopID()
    bootstrap_require(type(initial_stop) is int and 0 <= initial_stop <= 0xffffffff, 'stop_changed')
    lldb.debugger.SetAsync(False)
    error = p.Continue()
    bootstrap_require(error.Success() and p.GetState() == lldb.eStateStopped, 'continue_failed')
    thread = p.GetSelectedThread()
    bootstrap_require(thread.IsValid() and thread.GetStopReason() == lldb.eStopReasonBreakpoint
                      and thread.GetStopReasonDataAtIndex(0) == b.GetID(), 'wrong_stop')
    bootstrap_stop_id = p.GetStopID()
    bootstrap_selected_tid = thread.GetThreadID()
    bootstrap_require(type(bootstrap_selected_tid) is int and 1 <= bootstrap_selected_tid <= 4, 'wrong_thread')
    bootstrap_require(type(bootstrap_stop_id) is int and 0 <= initial_stop < bootstrap_stop_id <= 0xffffffff, 'stop_changed')
    wire, tid = bootstrap_wire_thread()
    cpus = bootstrap_census(1)
    cpu = cpus[tid - 1]
    registers = bootstrap_core_registers()
    bootstrap_require(registers['pc'] == plan['site'] and registers['pstate'] & 0x1f == 0, 'wrong_execution_state')
    bootstrap_require(bootstrap_packet('qqemu.PhyMemMode') == '0', 'physical_memory_mode_forbidden')
    ids = bootstrap_sysreg_ids()
    sysregs = bootstrap_sysregs(ids)
    root = sysregs['TTBR0_EL1'] & 0x0000fffffffff000
    kernel_code = bootstrap_memory(plan['kernel_code_address'], len(bytes.fromhex(plan['kernel_code_hex'])))
    bootstrap_require(kernel_code.hex() == plan['kernel_code_hex'], 'kernel_code_mismatch')
    context = bootstrap_context(layout, cpu['mp_affinity'], root, plan)
    code = bootstrap_memory(plan['instruction_address'], len(bytes.fromhex(plan['instruction_hex'])))
    bootstrap_require(code.hex() == plan['instruction_hex'] and hashlib.sha256(code).hexdigest() == plan['instruction_sha256'], 'instruction_mismatch')
    sp, driver = registers['sp'], registers['self']
    bootstrap_require(sp % 16 == 0 and plan['stack_base'] <= sp and sp + 16 <= plan['stack_top']
                      and driver % 8 == 0 and plan['stack_base'] <= driver
                      and driver + layout['driver_size'] <= plan['stack_top'], 'state_location_unavailable')
    bootstrap_permit(sp + 8, 8)
    bootstrap_require(bootstrap_word(sp + 8, 8) == driver, 'state_location_unavailable')
    bootstrap_permit(driver + layout['phase_offset'], 4)
    phase = bootstrap_word(driver + layout['phase_offset'], 4)
    bootstrap_require(phase in (5, 6), 'phase_unavailable')
    next_value = length = None
    if layout['counts'] is not None:
        bootstrap_require(type(layout['counts']) is list and len(layout['counts']) == 2
                          and all(type(offset) is int for offset in layout['counts']), 'state_location_unavailable')
        next_offset, len_offset = layout['counts']
        for offset in (next_offset, len_offset):
            bootstrap_require(0 <= offset and offset + 8 <= layout['driver_size'], 'state_location_unavailable')
            bootstrap_permit(driver + offset, 8)
        next_value = bootstrap_word(driver + next_offset, 8)
        length = bootstrap_word(driver + len_offset, 8)
        bootstrap_require(0 <= next_value <= length <= 16, 'phase_unavailable')
    bootstrap_require(bootstrap_census(2) == cpus, 'census_changed')
    bootstrap_require(bootstrap_packet('qC') == 'QC' + wire, 'wrong_thread')
    bootstrap_require(bootstrap_core_registers() == registers and bootstrap_sysregs(ids) == sysregs, 'register_changed')
    bootstrap_require(bootstrap_context(layout, cpu['mp_affinity'], root, plan) == context, 'address_identity_unavailable')
    bootstrap_require(bootstrap_memory(plan['kernel_code_address'], len(kernel_code)) == kernel_code, 'kernel_code_mismatch')
    bootstrap_require(bootstrap_memory(plan['instruction_address'], len(code)) == code, 'instruction_mismatch')
    bootstrap_require(bootstrap_word(sp + 8, 8) == driver
                      and bootstrap_word(driver + layout['phase_offset'], 4) == phase, 'phase_unavailable')
    if layout['counts'] is not None:
        bootstrap_require(bootstrap_word(driver + layout['counts'][0], 8) == next_value
                          and bootstrap_word(driver + layout['counts'][1], 8) == length, 'phase_unavailable')
    bootstrap_stopped()
    return {'cpu':{'remote_tid':tid, 'qemu_cpu_index':cpu['cpu_index'], 'logical_core':context['core'], 'mp_affinity':cpu['mp_affinity']},
            'process':{'full_pid':1, 'root':root, 'address_revision':context['mirrors'][0][0],
                       'address_space_incarnation':context['mirrors'][1][0]},
            'instruction':{'pc':plan['site'], 'span_sha256':plan['instruction_sha256']},
            'state':{'phase':'Finished' if phase == 5 else 'FinishedWithRejectedTargets',
                     'next':next_value, 'len':length,
                     'counts_status':'observed' if layout['counts'] is not None else 'unavailable_dwarf'},
            'stop_id':bootstrap_stop_id, 'memory_bytes_read':bootstrap_memory_bytes}

bootstrap_result = {'schema':'kagiroi.gdb.bootstrap_service_state.v1',
                    'observation_kind':'bootstrap_service_state', 'status':'unavailable', 'reason':None,
                    'role':'diagnostic_fallback', 'acceptance_eligible':False, 'release_proof':False, 'direct_merge':False,
                    'runtime_admission_validated':False, 'guest_loaded_code_attested':False,
                    'register_transport_verified':False, 'same_stop_census_verified':False,
                    'capture_family_complete':False, 'cpu':None, 'process':None, 'instruction':None, 'state':None,
                    'stop_id':None, 'memory_bytes_read':0}
try:
    bootstrap_result.update(bootstrap_observe())
    bootstrap_result.update(status='observed', reason=None, capture_family_complete=True,
                            register_transport_verified=True, same_stop_census_verified=True)
    gdb_bootstrap_observed = True
except BootstrapUnavailable as error:
    bootstrap_result['reason'] = str(error)
except BaseException:
    bootstrap_result['reason'] = 'observer_unavailable'

def bootstrap_publish(observation=bootstrap_result):
    bootstrap_tick()
    path = os.path.join(gdb_bootstrap_runtime['root'], 'stop.json')
    pending = os.path.join(gdb_bootstrap_runtime['root'], 'stop.pending.json')
    payload = json.dumps(observation, sort_keys=True, separators=(',', ':')) + '\n'
    bootstrap_require(len(payload.encode()) <= 4096, 'output_limit')
    with open(pending, 'x') as output:
        output.write(payload)
    bootstrap_tick()
    # The canonical name appears only after the entire write and close succeed.
    # Keep the private pending file as evidence; no post-commit unlink can fail.
    os.link(pending, path)

def bootstrap_finish():
    global gdb_bootstrap_observed, gdb_bootstrap_publish
    observed, publish = gdb_bootstrap_observed, gdb_bootstrap_publish
    # Consume the pending result before the final check. A failed check or
    # detach cannot leave a reusable publisher holding an earlier stop.
    gdb_bootstrap_observed = False
    gdb_bootstrap_publish = None
    fresh = True
    try:
        bootstrap_tick()
        if observed:
            bootstrap_stopped()
    except BaseException:
        fresh = False
    keep_stopped = not (observed and fresh)
    reason, error_type, error_code = 'finish_exception', None, None
    try:
        error = lldb.process.Detach(keep_stopped)
        if not error.Success():
            # LLDB may report Python exceptions with a successful command exit.
            # Retain only the fixed failure category and numeric SBError data.
            kind, code = error.GetType(), error.GetError()
            bootstrap_require(type(kind) is int and type(code) is int
                              and 0 <= kind <= 0xffffffff and 0 <= code <= 0xffffffff,
                              'finish_exception')
            reason, error_type, error_code = 'detach_failed', kind, code
            raise BootstrapUnavailable(reason)
        reason = 'finish_observation_unavailable'
        bootstrap_require(fresh and callable(publish), reason)
        reason = 'publish_failed'
        publish()
    except BaseException:
        # An unsupported keep-stopped detach must never fall back to resuming
        # the guest or publish the pending snapshot. The runner owns QEMU stop.
        failure = {'schema':'kagiroi.gdb.bootstrap_service_failure.v1',
                   'status':'failed', 'stage':'finish', 'reason':reason,
                   'observation_reason':bootstrap_result['reason'],
                   'detach_keep_stopped':keep_stopped,
                   'error_type':error_type, 'error_code':error_code,
                   'role':'diagnostic_fallback', 'acceptance_eligible':False,
                   'release_proof':False, 'direct_merge':False,
                   'runtime_admission_validated':False}
        try:
            path = os.path.join(gdb_bootstrap_runtime['root'], 'failure.json')
            with open(path, 'x') as output:
                output.write(json.dumps(failure, sort_keys=True, separators=(',', ':')) + '\n')
        finally:
            # The failure channel may itself be unwritable. Python command
            # exceptions do not reliably affect LLDB's exit code, so terminate
            # this debugger with a failure status independent of artifact I/O.
            # QEMU remains owned by the runner's existing stop/cleanup path.
            os._exit(78)

gdb_bootstrap_publish = bootstrap_publish
"#;

fn bootstrap_exact_fields(value: &serde_json::Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.len() == expected.len() && expected.iter().all(|name| fields.contains_key(*name))
    })
}

const BOOTSTRAP_UNAVAILABLE_REASONS: &[&str] = &[
    "layout_unavailable",
    "deadline_exhausted",
    "stop_changed",
    "wrong_thread",
    "packet_unavailable",
    "wrong_stop",
    "register_unavailable",
    "sysreg_unavailable",
    "census_unavailable",
    "memory_unavailable",
    "memory_limit",
    "topology_unavailable",
    "pid_unavailable",
    "wrong_pid",
    "address_identity_unavailable",
    "proc_slot_unavailable",
    "continue_failed",
    "wrong_execution_state",
    "physical_memory_mode_forbidden",
    "kernel_code_mismatch",
    "instruction_mismatch",
    "state_location_unavailable",
    "phase_unavailable",
    "census_changed",
    "register_changed",
    "observer_unavailable",
];

fn validate_bootstrap_failure(value: &serde_json::Value) -> Result<()> {
    ensure!(
        bootstrap_exact_fields(
            value,
            &[
                "schema",
                "status",
                "stage",
                "reason",
                "observation_reason",
                "detach_keep_stopped",
                "error_type",
                "error_code",
                "role",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
                "runtime_admission_validated",
            ]
        ),
        "GDB_CAPTURE_BOOTSTRAP_FAILURE_FIELDS_INVALID"
    );
    ensure!(
        value["schema"] == "kagiroi.gdb.bootstrap_service_failure.v1"
            && value["status"] == "failed"
            && value["stage"] == "finish"
            && value["role"] == "diagnostic_fallback"
            && [
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
                "runtime_admission_validated"
            ]
            .iter()
            .all(|field| value[*field] == false),
        "GDB_CAPTURE_BOOTSTRAP_FAILURE_BOUNDARY_INVALID"
    );
    let reason = value["reason"]
        .as_str()
        .context("GDB_CAPTURE_BOOTSTRAP_FAILURE_REASON_INVALID")?;
    ensure!(
        [
            "detach_failed",
            "finish_exception",
            "finish_observation_unavailable",
            "publish_failed"
        ]
        .contains(&reason)
            && (value["observation_reason"].is_null()
                || value["observation_reason"]
                    .as_str()
                    .is_some_and(|reason| BOOTSTRAP_UNAVAILABLE_REASONS.contains(&reason)))
            && value["detach_keep_stopped"].is_boolean(),
        "GDB_CAPTURE_BOOTSTRAP_FAILURE_REASON_INVALID"
    );
    ensure!(
        ["error_type", "error_code"].iter().all(|field| {
            if reason == "detach_failed" {
                value[*field]
                    .as_u64()
                    .is_some_and(|number| number <= u64::from(u32::MAX))
            } else {
                value[*field].is_null()
            }
        }),
        "GDB_CAPTURE_BOOTSTRAP_FAILURE_ERROR_INVALID"
    );
    Ok(())
}

fn reject_bootstrap_failure(root: &Path) -> Result<()> {
    let path = root.join("failure.json");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let (failure, digest) = read_stop_observation(&path)?;
    validate_bootstrap_failure(&failure)?;
    // A failure always wins over a stop observation. Never admit an old or
    // partially published stop merely because LLDB returned exit status zero.
    anyhow::bail!(
        "GDB_CAPTURE_BOOTSTRAP_FINISH_FAILED: reason={}, observation_reason={}, keep_stopped={}, error_type={}, error_code={}, failure_sha256={digest}",
        failure["reason"],
        failure["observation_reason"],
        failure["detach_keep_stopped"],
        failure["error_type"],
        failure["error_code"]
    );
}

fn validate_bootstrap_observation(
    value: &serde_json::Value,
    plan: &BootstrapImagePlan,
) -> Result<()> {
    ensure!(
        bootstrap_exact_fields(
            value,
            &[
                "schema",
                "observation_kind",
                "status",
                "reason",
                "role",
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
                "runtime_admission_validated",
                "guest_loaded_code_attested",
                "register_transport_verified",
                "same_stop_census_verified",
                "capture_family_complete",
                "cpu",
                "process",
                "instruction",
                "state",
                "stop_id",
                "memory_bytes_read",
            ]
        ),
        "GDB_CAPTURE_BOOTSTRAP_OBSERVATION_FIELDS_INVALID"
    );
    ensure!(
        value["schema"] == "kagiroi.gdb.bootstrap_service_state.v1"
            && value["observation_kind"] == "bootstrap_service_state"
            && value["role"] == "diagnostic_fallback"
            && [
                "acceptance_eligible",
                "release_proof",
                "direct_merge",
                "runtime_admission_validated",
                "guest_loaded_code_attested"
            ]
            .iter()
            .all(|name| value[*name] == false),
        "GDB_CAPTURE_BOOTSTRAP_PROOF_BOUNDARY_INVALID"
    );
    if value["status"] == "unavailable" {
        ensure!(
            ["cpu", "process", "instruction", "state", "stop_id"]
                .iter()
                .all(|name| value[*name].is_null())
                && [
                    "capture_family_complete",
                    "register_transport_verified",
                    "same_stop_census_verified"
                ]
                .iter()
                .all(|name| value[*name] == false)
                && value["memory_bytes_read"] == 0,
            "GDB_CAPTURE_BOOTSTRAP_PARTIAL_FAMILY"
        );
        let reason = value["reason"]
            .as_str()
            .context("GDB_CAPTURE_BOOTSTRAP_UNAVAILABLE_REASON_INVALID")?;
        ensure!(
            BOOTSTRAP_UNAVAILABLE_REASONS.contains(&reason),
            "GDB_CAPTURE_BOOTSTRAP_UNAVAILABLE_REASON_INVALID"
        );
        anyhow::bail!("GDB_CAPTURE_BOOTSTRAP_UNAVAILABLE:{reason}");
    }
    ensure!(
        value["status"] == "observed"
            && value["reason"].is_null()
            && [
                "capture_family_complete",
                "register_transport_verified",
                "same_stop_census_verified"
            ]
            .iter()
            .all(|name| value[*name] == true),
        "GDB_CAPTURE_BOOTSTRAP_PARTIAL_FAMILY"
    );
    let cpu = &value["cpu"];
    let process = &value["process"];
    let instruction = &value["instruction"];
    let state = &value["state"];
    ensure!(
        bootstrap_exact_fields(
            cpu,
            &[
                "remote_tid",
                "qemu_cpu_index",
                "logical_core",
                "mp_affinity"
            ]
        ) && bootstrap_exact_fields(
            process,
            &[
                "full_pid",
                "root",
                "address_revision",
                "address_space_incarnation"
            ]
        ) && bootstrap_exact_fields(instruction, &["pc", "span_sha256"])
            && bootstrap_exact_fields(state, &["phase", "next", "len", "counts_status"]),
        "GDB_CAPTURE_BOOTSTRAP_PARTIAL_FAMILY"
    );
    let tid = cpu["remote_tid"]
        .as_u64()
        .filter(|value| (1..=4).contains(value))
        .context("GDB_CAPTURE_BOOTSTRAP_CPU_INVALID")?;
    ensure!(
        cpu["qemu_cpu_index"].as_u64() == Some(tid - 1)
            && cpu["logical_core"].as_u64().is_some_and(|value| value < 4)
            && cpu["mp_affinity"]
                .as_u64()
                .is_some_and(|value| value != u64::MAX),
        "GDB_CAPTURE_BOOTSTRAP_CPU_INVALID"
    );
    ensure!(
        process["full_pid"] == 1
            && process["root"]
                .as_u64()
                .is_some_and(|root| root != 0 && root & 0x0000_ffff_ffff_f000 == root)
            && process["address_revision"]
                .as_u64()
                .is_some_and(|value| value > 0)
            && process["address_space_incarnation"]
                .as_u64()
                .is_some_and(|value| value > 0),
        "GDB_CAPTURE_BOOTSTRAP_PROCESS_INVALID"
    );
    ensure!(
        instruction["pc"].as_u64() == Some(plan.site)
            && instruction["span_sha256"] == plan.instruction_sha256,
        "GDB_CAPTURE_BOOTSTRAP_INSTRUCTION_INVALID"
    );
    ensure!(
        matches!(
            state["phase"].as_str(),
            Some("Finished" | "FinishedWithRejectedTargets")
        ),
        "GDB_CAPTURE_BOOTSTRAP_PHASE_INVALID"
    );
    match state["counts_status"].as_str() {
        Some("observed") => {
            let next = state["next"]
                .as_u64()
                .context("GDB_CAPTURE_BOOTSTRAP_COUNTS_INVALID")?;
            let len = state["len"]
                .as_u64()
                .context("GDB_CAPTURE_BOOTSTRAP_COUNTS_INVALID")?;
            ensure!(
                next <= len && len <= 16,
                "GDB_CAPTURE_BOOTSTRAP_COUNTS_INVALID"
            );
        }
        Some("unavailable_dwarf") => ensure!(
            state["next"].is_null() && state["len"].is_null(),
            "GDB_CAPTURE_BOOTSTRAP_COUNTS_INVALID"
        ),
        _ => anyhow::bail!("GDB_CAPTURE_BOOTSTRAP_COUNTS_INVALID"),
    }
    ensure!(
        value["stop_id"]
            .as_u64()
            .is_some_and(|value| value > 0 && value <= u64::from(u32::MAX))
            && value["memory_bytes_read"]
                .as_u64()
                .is_some_and(|value| value > 0 && value <= 4096),
        "GDB_CAPTURE_BOOTSTRAP_STOP_INVALID"
    );
    Ok(())
}

fn validate_bootstrap_census_binding(
    value: &serde_json::Value,
    stop_id: u32,
    cpus: &[BootstrapCpuIdentity],
) -> Result<()> {
    let index = value["cpu"]["qemu_cpu_index"]
        .as_u64()
        .filter(|index| *index < 4)
        .context("GDB_CAPTURE_BOOTSTRAP_CENSUS_STOP_MISMATCH")? as usize;
    let cpu = cpus
        .get(index)
        .context("GDB_CAPTURE_BOOTSTRAP_CENSUS_STOP_MISMATCH")?;
    ensure!(
        value["stop_id"].as_u64() == Some(u64::from(stop_id))
            && cpu.cpu_index as usize == index
            && value["cpu"]["mp_affinity"].as_u64() == Some(cpu.mp_affinity),
        "GDB_CAPTURE_BOOTSTRAP_CENSUS_STOP_MISMATCH"
    );
    Ok(())
}

fn breakpoint_continue_command(delay_ms: u32) -> Result<String> {
    breakpoint_continue_command_with_source_anchor(delay_ms, false)
}

fn breakpoint_continue_command_with_source_anchor(
    delay_ms: u32,
    gpu_source_required: bool,
) -> Result<String> {
    // LLDB may continue its command file after a Python exception. Keep all
    // state transitions in one statement and gate observation publication too.
    let script = format!(
        r#"import time
gdb_capture_continue_ok = False
gdb_capture_publish = None
gdb_capture_delay_ms = {delay_ms}
gdb_capture_delay_elapsed_ms = 0
assert not {gpu_source_required} or (globals().get('gpu_source_anchor_ok') is True and globals().get('gpu_source_connection_ok') is True), 'GDB_CAPTURE_GPU_SOURCE_ANCHOR_REQUIRED'
assert lldb.target.GetNumBreakpoints() == 1, 'GDB_CAPTURE_BREAKPOINT_UNRESOLVED'
b = lldb.target.GetBreakpointAtIndex(0)
assert b.GetNumLocations() > 0, 'GDB_CAPTURE_BREAKPOINT_UNRESOLVED'
p = lldb.process
assert p.GetState() == lldb.eStateStopped, 'GDB_CAPTURE_INITIAL_STOP_REQUIRED'
lldb.debugger.SetAsync(False)
if gdb_capture_delay_ms:
    b.SetEnabled(False)
    assert not b.IsEnabled(), 'GDB_CAPTURE_BREAKPOINT_DISABLE_FAILED'
    lldb.debugger.SetAsync(True)
    e = p.Continue()
    assert e.Success(), 'GDB_CAPTURE_DELAY_CONTINUE_FAILED'
    started = time.monotonic()
    time.sleep(gdb_capture_delay_ms / 1000)
    gdb_capture_delay_elapsed_ms = int((time.monotonic() - started) * 1000)
    assert gdb_capture_delay_elapsed_ms >= gdb_capture_delay_ms, 'GDB_CAPTURE_DELAY_INCOMPLETE'
    assert p.GetState() == lldb.eStateRunning, 'GDB_CAPTURE_DELAY_UNEXPECTED_STOP'
    lldb.debugger.SetAsync(False)
    e = p.Stop()
    assert e.Success() and p.GetState() == lldb.eStateStopped, 'GDB_CAPTURE_DELAY_STOP_FAILED'
    b.SetEnabled(True)
    assert b.IsEnabled(), 'GDB_CAPTURE_BREAKPOINT_ENABLE_FAILED'
e = p.Continue()
assert e.Success(), 'GDB_CAPTURE_CONTINUE_FAILED'
gdb_capture_continue_ok = True
"#,
        gpu_source_required = if gpu_source_required { "True" } else { "False" }
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

// Static DWARF metadata only, after the bound module load and before connecting
// to any inferior. Exact path+line are required; basename relocation is denied.
fn gpu_source_anchor_command(source: &Path, line: u32, address: u64) -> Result<String> {
    let source = serde_json::to_string(
        source
            .to_str()
            .context("GDB_CAPTURE_SOURCE_UTF8_REQUIRED")?,
    )?;
    let script = format!(
        r#"import os
gpu_source_anchor_ok = False
gpu_source_connection_ok = False
a = lldb.target.ResolveLoadAddress({address})
assert a.IsValid(), 'GDB_CAPTURE_GPU_DWARF_ADDRESS_UNAVAILABLE'
le = a.GetLineEntry()
assert le.IsValid(), 'GDB_CAPTURE_GPU_DWARF_SOURCE_UNAVAILABLE'
sf = le.GetFileSpec()
actual_source = os.path.realpath(os.path.join(sf.GetDirectory() or '', sf.GetFilename() or ''))
assert actual_source == {source} and le.GetLine() == {line}, 'GDB_CAPTURE_GPU_DWARF_SOURCE_MISMATCH'
gpu_source_anchor_ok = True
"#
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

fn gpu_source_guarded_connect_command(connect: &str) -> Result<String> {
    let command = serde_json::to_string(connect)?;
    let script = format!(
        r#"assert globals().get('gpu_source_anchor_ok') is True, 'GDB_CAPTURE_GPU_SOURCE_ANCHOR_REQUIRED'
gpu_source_connection_ok = False
r = lldb.SBCommandReturnObject()
lldb.debugger.GetCommandInterpreter().HandleCommand({command}, r)
assert r.Succeeded(), 'GDB_CAPTURE_GPU_CONNECT_FAILED'
gpu_source_connection_ok = True
"#
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

fn code_address_capture_command(stop_path: &Path, ranges: &[[u64; 2]]) -> Result<String> {
    code_capture_command(stop_path, ranges, None)
}

fn timed_kernel_code_sample_command(
    stop_path: &Path,
    ranges: &[[u64; 2]],
    after_ms: u32,
) -> Result<String> {
    let path = serde_json::to_string(
        stop_path
            .to_str()
            .context("GDB_CAPTURE_PATH_UTF8_REQUIRED")?,
    )?;
    let ranges = serde_json::to_string(ranges)?;
    // One statement owns Continue/Stop/capture. LLDB may continue its command
    // file after an exception, so publication stays disarmed until every check
    // succeeds, and the common suffix still requires successful detach.
    let script = format!(
        r#"import json, time
gdb_capture_continue_ok = False
gdb_capture_publish = None
assert gdb_capture_register_policy_ready, 'GDB_CAPTURE_REGISTER_READ_POLICY_UNAVAILABLE'
p = lldb.process
assert lldb.target.GetNumBreakpoints() == 0, 'GDB_CAPTURE_TIMED_SAMPLE_BREAKPOINT_FORBIDDEN'
assert p.GetState() == lldb.eStateStopped, 'GDB_CAPTURE_INITIAL_STOP_REQUIRED'
initial_stop_id = p.GetStopID()
lldb.debugger.SetAsync(True)
e = p.Continue()
assert e.Success(), 'GDB_CAPTURE_DELAY_CONTINUE_FAILED'
started = time.monotonic()
time.sleep({after_ms} / 1000)
elapsed_ms = int((time.monotonic() - started) * 1000)
assert elapsed_ms >= {after_ms}, 'GDB_CAPTURE_DELAY_INCOMPLETE'
assert p.GetState() == lldb.eStateRunning, 'GDB_CAPTURE_DELAY_UNEXPECTED_STOP'
lldb.debugger.SetAsync(False)
e = p.Stop()
assert e.Success() and p.GetState() == lldb.eStateStopped, 'GDB_CAPTURE_DELAY_STOP_FAILED'
sample_stop_id = p.GetStopID()
assert 0 <= initial_stop_id < sample_stop_id <= 0xffffffff, 'GDB_CAPTURE_TIMED_STOP_NOT_FRESH'
count = p.GetNumThreads()
assert 1 <= count <= {MAX_TIMED_CODE_THREADS}, 'GDB_CAPTURE_TIMED_THREAD_COUNT_INVALID'
threads = []
ids = set()
for index in range(count):
    t = p.GetThreadAtIndex(index)
    assert t.IsValid(), 'GDB_CAPTURE_TIMED_THREAD_INVALID'
    identity = t.GetThreadID()
    assert type(identity) is int and identity > 0 and identity not in ids, 'GDB_CAPTURE_TIMED_THREAD_INVALID'
    ids.add(identity)
    assert t.GetFrameAtIndex(0).IsValid(), 'GDB_CAPTURE_TIMED_FRAME_UNAVAILABLE'
    pcs = []
    ending = 'depth_limit'
    for depth in range({MAX_TIMED_CODE_FRAMES}):
        f = t.GetFrameAtIndex(depth)
        if not f.IsValid():
            ending = 'end_of_stack'
            break
        pc = f.GetPC()
        assert type(pc) is int and 0 <= pc < 0xffffffffffffffff and pc % 4 == 0, 'GDB_CAPTURE_TIMED_PC_UNAVAILABLE'
        if not any(start <= pc < end for start, end in {ranges}):
            ending = 'outside_bound_code'
            break
        pcs.append('0x' + format(pc, '016x'))
    threads.append({{'cpu_thread_id': identity, 'stack_pcs': pcs, 'stack_end': ending}})
    del pc
assert p.GetState() == lldb.eStateStopped and p.GetNumThreads() == count and p.GetStopID() == sample_stop_id, 'GDB_CAPTURE_TIMED_THREAD_CENSUS_CHANGED'
o = {{'observation_kind': 'timed_kernel_code_sample', 'role': 'diagnostic_fallback', 'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False, 'stop_reason': 'host_interrupt', 'sample_after_ms': {after_ms}, 'sample_elapsed_ms': elapsed_ms, 'register_read_policy': 'prefer_g', 'register_freshness_verified': False, 'initial_stop_id': initial_stop_id, 'sample_stop_id': sample_stop_id, 'threads': threads}}
def gdb_capture_publish(observation=o, encode=json.dump):
    with open({path}, 'x') as output:
        encode(observation, output)
        output.write('\n')
gdb_capture_continue_ok = True
"#
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

fn configure_timed_register_read_policy_command() -> Result<String> {
    // QEMU 11.0.1's 'g' handler synchronizes accelerator state; its 'p'
    // handler does not. Request the former before any frame is read, but
    // LLDB may fall back to individual reads. Record policy, never claim that
    // this setting proves actual protocol success or register freshness.
    let script = r#"gdb_capture_register_policy_ready = False
result = lldb.SBCommandReturnObject()
lldb.debugger.GetCommandInterpreter().HandleCommand('settings set plugin.process.gdb-remote.use-g-packet-for-reading true', result)
setting = lldb.SBDebugger.GetInternalVariableValue('plugin.process.gdb-remote.use-g-packet-for-reading', lldb.debugger.GetInstanceName())
assert result.Succeeded() and setting.GetSize() == 1 and setting.GetStringAtIndex(0) == 'true', 'GDB_CAPTURE_REGISTER_READ_POLICY_UNAVAILABLE'
gdb_capture_register_policy_ready = True
"#;
    Ok(format!("script exec({})", serde_json::to_string(script)?))
}

fn validate_timed_kernel_code_sample(
    value: &serde_json::Value,
    ranges: &[[u64; 2]],
    after_ms: u32,
    debugger_budget_ms: u64,
) -> Result<()> {
    const KEYS: &[&str] = &[
        "observation_kind",
        "role",
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
        "stop_reason",
        "sample_after_ms",
        "sample_elapsed_ms",
        "register_read_policy",
        "register_freshness_verified",
        "initial_stop_id",
        "sample_stop_id",
        "threads",
    ];
    let object = value
        .as_object()
        .context("GDB_CAPTURE_TIMED_SAMPLE_INVALID")?;
    ensure!(
        object.len() == KEYS.len()
            && object.keys().all(|key| KEYS.contains(&key.as_str()))
            && value["observation_kind"] == "timed_kernel_code_sample"
            && value["role"] == "diagnostic_fallback"
            && value["stop_reason"] == "host_interrupt"
            && value["register_read_policy"] == "prefer_g"
            && value["register_freshness_verified"] == false
            && value["initial_stop_id"].as_u64().zip(value["sample_stop_id"].as_u64())
                .is_some_and(|(before, after)| before < after && after <= u64::from(u32::MAX))
            && ["acceptance_eligible", "release_proof", "direct_merge"].iter()
                .all(|key| value[key].as_bool() == Some(false))
            && value["sample_after_ms"].as_u64() == Some(u64::from(after_ms))
            && value["sample_elapsed_ms"].as_u64().is_some_and(|elapsed|
                (u64::from(after_ms)..debugger_budget_ms).contains(&elapsed)),
        "GDB_CAPTURE_TIMED_SAMPLE_INVALID"
    );
    let threads = value["threads"]
        .as_array()
        .context("GDB_CAPTURE_TIMED_THREAD_COUNT_INVALID")?;
    ensure!(
        (1..=MAX_TIMED_CODE_THREADS).contains(&threads.len()),
        "GDB_CAPTURE_TIMED_THREAD_COUNT_INVALID"
    );
    let mut ids = std::collections::BTreeSet::new();
    for thread in threads {
        let object = thread
            .as_object()
            .context("GDB_CAPTURE_TIMED_THREAD_INVALID")?;
        ensure!(
            object.len() == 3
                && object
                    .keys()
                    .all(|key| ["cpu_thread_id", "stack_pcs", "stack_end"].contains(&key.as_str())),
            "GDB_CAPTURE_TIMED_THREAD_INVALID"
        );
        let id = thread["cpu_thread_id"]
            .as_u64()
            .filter(|id| *id > 0)
            .context("GDB_CAPTURE_TIMED_THREAD_INVALID")?;
        ensure!(ids.insert(id), "GDB_CAPTURE_TIMED_THREAD_INVALID");
        validate_code_stack(thread, ranges, MAX_TIMED_CODE_FRAMES, None)?;
    }
    Ok(())
}

fn image_copy_target_match_command(
    stop_path: &Path,
    ranges: &[[u64; 2]],
    expected_pid: u32,
) -> Result<String> {
    code_capture_command(stop_path, ranges, Some(expected_pid))
}

fn code_capture_command(
    stop_path: &Path,
    ranges: &[[u64; 2]],
    expected_target_pid: Option<u32>,
) -> Result<String> {
    let stop_path = serde_json::to_string(
        stop_path
            .to_str()
            .context("GDB_CAPTURE_PATH_UTF8_REQUIRED")?,
    )?;
    let ranges = serde_json::to_string(ranges)?;
    // The existing code-only producer emits none of these value-reading calls.
    let target_match = expected_target_pid.map_or_else(String::new, |pid| format!(r#"
target = f.FindRegister('w0')
assert target.IsValid() and target.GetError().Success() and target.GetByteSize() == 4, 'GDB_CAPTURE_TARGET_PID_UNAVAILABLE'
target_error = lldb.SBError()
target_value = target.GetValueAsUnsigned(target_error)
assert target_error.Success() and type(target_value) is int and 0 <= target_value <= 0xffffffff, 'GDB_CAPTURE_TARGET_PID_INVALID'
o['observation_kind'] = 'initial_image_copy_target_match'
o['expected_target_pid'] = {pid}
o['target_pid_matches_expected'] = target_value == {pid}
del target, target_value, target_error
"#));
    let script = format!(
        r#"import json
assert gdb_capture_continue_ok, 'GDB_CAPTURE_CONTINUE_INCOMPLETE'
t = lldb.process.GetSelectedThread()
b = lldb.target.GetBreakpointAtIndex(0)
f = t.GetFrameAtIndex(0)
assert t.GetStopReason() == lldb.eStopReasonBreakpoint and t.GetStopReasonDataAtIndex(0) == b.GetID(), 'GDB_CAPTURE_WRONG_STOP'
assert f.GetPC() in [b.GetLocationAtIndex(i).GetAddress().GetLoadAddress(lldb.target) for i in range(b.GetNumLocations())], 'GDB_CAPTURE_WRONG_PC'
pcs = []
ending = 'depth_limit'
for i in range({MAX_CODE_ADDRESS_FRAMES}):
    frame = t.GetFrameAtIndex(i)
    if not frame.IsValid():
        ending = 'end_of_stack'
        break
    pc = frame.GetPC()
    if pc % 4 != 0 or not any(start <= pc < end for start, end in {ranges}):
        ending = 'outside_bound_code'
        break
    pcs.append('0x' + format(pc, '016x'))
assert pcs, 'GDB_CAPTURE_NO_CODE_ADDRESS'
o = {{'observation_kind': 'code_addresses_only', 'role': 'diagnostic_fallback', 'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False, 'stop_reason': 'breakpoint', 'cpu_thread_id': t.GetThreadID(), 'stack_pcs': pcs, 'stack_end': ending, 'breakpoint_delay_ms': gdb_capture_delay_ms, 'breakpoint_delay_elapsed_ms': gdb_capture_delay_elapsed_ms}}
{target_match}
def gdb_capture_publish(observation=o, encode=json.dump):
    with open({stop_path}, 'x') as output:
        encode(observation, output)
        output.write('\n')
"#
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

fn validate_code_address_observation(
    value: &serde_json::Value,
    expected_pc: u64,
    ranges: &[[u64; 2]],
    expected_delay_ms: u32,
    debugger_budget_ms: u64,
) -> Result<()> {
    const KEYS: &[&str] = &[
        "observation_kind",
        "role",
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
        "stop_reason",
        "cpu_thread_id",
        "stack_pcs",
        "stack_end",
        "breakpoint_delay_ms",
        "breakpoint_delay_elapsed_ms",
    ];
    let object = value
        .as_object()
        .context("GDB_CAPTURE_CODE_OBSERVATION_INVALID")?;
    ensure!(
        object.len() == KEYS.len()
            && object.keys().all(|key| KEYS.contains(&key.as_str()))
            && value["observation_kind"] == "code_addresses_only"
            && value["role"] == "diagnostic_fallback"
            && value["stop_reason"] == "breakpoint"
            && value["cpu_thread_id"].as_u64().is_some_and(|id| id > 0)
            && ["acceptance_eligible", "release_proof", "direct_merge"]
                .iter()
                .all(|key| value[key].as_bool() == Some(false))
            && matches!(
                value["stack_end"].as_str(),
                Some("end_of_stack" | "outside_bound_code" | "depth_limit")
            ),
        "GDB_CAPTURE_CODE_OBSERVATION_INVALID"
    );
    ensure!(
        value["breakpoint_delay_ms"].as_u64() == Some(u64::from(expected_delay_ms))
            && value["breakpoint_delay_elapsed_ms"]
                .as_u64()
                .is_some_and(|elapsed| {
                    if expected_delay_ms == 0 {
                        elapsed == 0
                    } else {
                        (u64::from(expected_delay_ms)..debugger_budget_ms).contains(&elapsed)
                    }
                }),
        "GDB_CAPTURE_DELAY_OBSERVATION_INVALID"
    );
    validate_code_stack(value, ranges, MAX_CODE_ADDRESS_FRAMES, Some(expected_pc))
}

fn validate_code_stack(
    value: &serde_json::Value,
    ranges: &[[u64; 2]],
    max_frames: usize,
    expected_pc: Option<u64>,
) -> Result<()> {
    let pcs = value["stack_pcs"]
        .as_array()
        .context("GDB_CAPTURE_CODE_PCS_MISSING")?;
    ensure!(
        (usize::from(expected_pc.is_some())..=max_frames).contains(&pcs.len())
            && matches!(
                value["stack_end"].as_str(),
                Some("end_of_stack" | "outside_bound_code" | "depth_limit")
            )
            && (!pcs.is_empty() || value["stack_end"] == "outside_bound_code"),
        "GDB_CAPTURE_CODE_DEPTH_INVALID"
    );
    ensure!(
        (value["stack_end"] == "depth_limit") == (pcs.len() == max_frames),
        "GDB_CAPTURE_CODE_DEPTH_INVALID"
    );
    for (index, pc) in pcs.iter().enumerate() {
        let text = pc.as_str().context("GDB_CAPTURE_CODE_PC_INVALID")?;
        let digits = text
            .strip_prefix("0x")
            .context("GDB_CAPTURE_CODE_PC_INVALID")?;
        ensure!(
            digits.len() == 16
                && digits
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "GDB_CAPTURE_CODE_PC_INVALID"
        );
        let pc = u64::from_str_radix(digits, 16)?;
        ensure!(
            pc % 4 == 0
                && ranges.iter().any(|[start, end]| *start <= pc && pc < *end)
                && (index != 0 || expected_pc.is_none_or(|expected| pc == expected)),
            "GDB_CAPTURE_CODE_PC_OUTSIDE_BOUND_ELF"
        );
    }
    Ok(())
}

fn validate_image_copy_target_observation(
    value: &serde_json::Value,
    expected_pc: u64,
    ranges: &[[u64; 2]],
    expected_delay_ms: u32,
    expected_pid: u32,
    debugger_budget_ms: u64,
) -> Result<()> {
    ensure!(
        value["observation_kind"] == "initial_image_copy_target_match"
            && value["expected_target_pid"].as_u64() == Some(u64::from(expected_pid))
            && value["target_pid_matches_expected"].as_bool().is_some(),
        "GDB_CAPTURE_TARGET_MATCH_OBSERVATION_INVALID"
    );
    // Only these two exact fields extend the existing strict code-PC payload.
    // Its key-set validation still rejects actual PID/register/variable fields.
    let mut code = value.clone();
    let object = code
        .as_object_mut()
        .context("GDB_CAPTURE_TARGET_MATCH_OBSERVATION_INVALID")?;
    object.remove("expected_target_pid");
    object.remove("target_pid_matches_expected");
    code["observation_kind"] = json!("code_addresses_only");
    validate_code_address_observation(
        &code,
        expected_pc,
        ranges,
        expected_delay_ms,
        debugger_budget_ms,
    )
}

fn quoted(path: &Path) -> Result<String> {
    let text = path.to_str().context("GDB_CAPTURE_PATH_UTF8_REQUIRED")?;
    ensure!(!text.contains(['\n', '\r']), "GDB_CAPTURE_PATH_INVALID");
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn read_stop_observation(path: &Path) -> Result<(serde_json::Value, String)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= 4096,
        "GDB_CAPTURE_STOP_FILE_INVALID"
    );
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4096 && bytes.len() as u64 == metadata.len(),
        "GDB_CAPTURE_STOP_FILE_INVALID"
    );
    Ok((
        serde_json::from_slice(&bytes)?,
        hex::encode(Sha256::digest(&bytes)),
    ))
}

fn read_completed_debugger_stop(
    root: &Path,
    bootstrap: bool,
    status: ExitStatus,
) -> Result<(serde_json::Value, String)> {
    if bootstrap {
        reject_bootstrap_failure(root)?;
    }
    ensure!(status.success(), "GDB_CAPTURE_DEBUGGER_FAILED: {status}");
    let stop = read_stop_observation(&root.join("stop.json"));
    if bootstrap {
        stop.context("GDB_CAPTURE_BOOTSTRAP_OBSERVATION_UNAVAILABLE")
    } else {
        stop
    }
}

struct DebuggerChild(Child);
impl Drop for DebuggerChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait_for_debugger(
    mut debugger: DebuggerChild,
    deadline: Instant,
    output: &Path,
    guest_running: &mut impl FnMut() -> Result<bool>,
) -> Result<ExitStatus> {
    loop {
        check_deadline(Some(deadline))?;
        if let Some(status) = debugger.0.try_wait()? {
            return Ok(status);
        }
        if !guest_running()? {
            // The debugger may have exited between the two child observations.
            // Recheck once without extending the common deadline.
            if let Some(status) = debugger.0.try_wait()? {
                return Ok(status);
            }
            anyhow::bail!("GDB_CAPTURE_GUEST_EXITED");
        }
        ensure!(
            fs::metadata(output)?.len() <= 262144,
            "GDB_CAPTURE_OUTPUT_LIMIT"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(crate) struct CaptureSession {
    config: CaptureConfig,
    budget: CaptureBudget,
    root: PathBuf,
    socket_dir: tempfile::TempDir,
    elf: PathBuf,
    elf_digest: String,
    code_ranges: Option<Vec<[u64; 2]>>,
    image_copy_site_sha256: Option<String>,
    source: PathBuf,
    source_digest: String,
    debugger: PathBuf,
    debugger_digest: String,
    bootstrap_image: Option<BootstrapImagePlan>,
    bootstrap_qemu: Option<(PathBuf, String)>,
}

fn create_capture_root(logs: &Path) -> Result<PathBuf> {
    let directory = tempfile::Builder::new()
        .prefix("gdb-capture-")
        .tempdir_in(logs)
        .context("GDB_CAPTURE_ROOT_MUST_BE_FRESH")?;
    // Retain each attempt, including preparation failures, without reusing or
    // deleting another capture's evidence. TempDir creates it privately on Unix.
    fs::canonicalize(directory.keep()).context("GDB_CAPTURE_ROOT_UNAVAILABLE")
}

impl CaptureSession {
    pub(crate) fn prepare(
        config: &CaptureConfig,
        release: bool,
        timeout: Option<Duration>,
    ) -> Result<Self> {
        let budget = config.budget_for_timeout(timeout)?;
        let root = create_capture_root(&out_paths::resolve_logs_dir())?;
        let socket_dir = tempfile::Builder::new()
            .prefix("gdb-")
            .tempdir_in(out_paths::resolve_run_dir())?;
        let elf = fs::canonicalize(
            out_paths::resolve_cargo_target_dir()
                .join("aarch64-unknown-none")
                .join(crate::env::build_env::cargo_profile_dir(release))
                .join(&config.elf),
        )?;
        let debugger = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|path| path.join("lldb"))
            .find(|path| path.is_file())
            .context("GDB_CAPTURE_LLDB_UNAVAILABLE")?;
        let debugger = fs::canonicalize(debugger)?;
        let elf_digest = hash(&elf)?;
        if let Some(expected) = config.expected_elf_sha256.as_ref() {
            ensure!(expected == &elf_digest, "GDB_CAPTURE_ELF_DIGEST_MISMATCH");
        }
        let code_ranges = if config.restricts_output_to_code_and_match() {
            let ranges = bound_elf_code_ranges(&elf)?;
            let pc = config
                .instruction_address
                .context("GDB_CAPTURE_CODE_PC_REQUIRED")?;
            ensure!(
                ranges.iter().any(|[start, end]| *start <= pc && pc < *end),
                "GDB_CAPTURE_CODE_BREAKPOINT_OUTSIDE_ELF"
            );
            Some(ranges)
        } else {
            None
        };
        let debugger_digest = hash(&debugger)?;
        let workspace = fs::canonicalize(crate::env::env_utils::workspace_root())?;
        let source = fs::canonicalize(workspace.join(&config.source_file))?;
        ensure!(
            source == workspace.join(&config.source_file) && source.is_file(),
            "GDB_CAPTURE_SOURCE_FILE_INVALID"
        );
        let source_digest = hash(&source)?;
        let image_copy_site_sha256 = if config.image_copy_target_pid.is_some() {
            ensure!(
                source_digest == IMAGE_COPY_SOURCE_SHA256,
                "GDB_CAPTURE_IMAGE_COPY_SOURCE_CHANGED"
            );
            Some(image_copy_site(
                &elf,
                config
                    .instruction_address
                    .context("GDB_CAPTURE_CODE_PC_REQUIRED")?,
                code_ranges
                    .as_deref()
                    .context("GDB_CAPTURE_CODE_RANGES_REQUIRED")?,
            )?)
        } else {
            None
        };
        let bootstrap_image = if config.bootstrap_service_state {
            for (relative, expected) in BOOTSTRAP_SOURCE_PINS {
                let path = workspace.join(relative);
                ensure!(
                    fs::canonicalize(&path)? == path && hash(&path)? == *expected,
                    "GDB_CAPTURE_BOOTSTRAP_SOURCE_CHANGED"
                );
            }
            let kernel_path = fs::canonicalize(
                elf.parent()
                    .context("GDB_CAPTURE_BOOTSTRAP_ELF_PARENT_MISSING")?
                    .join("kagiroi_kernel"),
            )?;
            Some(prepare_bootstrap_image_plan(&elf, kernel_path, config)?)
        } else {
            None
        };
        Ok(Self {
            config: config.clone(),
            budget,
            root,
            socket_dir,
            elf,
            elf_digest,
            code_ranges,
            image_copy_site_sha256,
            source,
            source_digest,
            debugger,
            debugger_digest,
            bootstrap_image,
            bootstrap_qemu: None,
        })
    }

    /// Resolve before spawn and make the caller execute precisely this file.
    /// This fixed diagnostic lane never selects a substitute QEMU or class.
    pub(crate) fn bind_bootstrap_qemu(&mut self, command: &str) -> Result<Option<PathBuf>> {
        if self.bootstrap_image.is_none() {
            return Ok(None);
        }
        ensure!(
            self.bootstrap_qemu.is_none(),
            "GDB_CAPTURE_BOOTSTRAP_QEMU_ALREADY_BOUND"
        );
        let requested = Path::new(command);
        let resolved = if requested.is_absolute() {
            fs::canonicalize(requested)?
        } else {
            ensure!(
                requested.components().count() == 1,
                "GDB_CAPTURE_BOOTSTRAP_QEMU_PATH_INVALID"
            );
            let candidate = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .map(|directory| directory.join(requested))
                .find(|path| path.is_file())
                .context("GDB_CAPTURE_BOOTSTRAP_QEMU_UNAVAILABLE")?;
            fs::canonicalize(candidate)?
        };
        let digest = hash(&resolved)?;
        ensure!(
            digest == BOOTSTRAP_QEMU_SHA256,
            "GDB_CAPTURE_BOOTSTRAP_QEMU_BYTES_UNSUPPORTED"
        );
        self.bootstrap_qemu = Some((resolved.clone(), digest));
        Ok(Some(resolved))
    }

    fn socket(&self) -> PathBuf {
        self.socket_dir.path().join("stub.sock")
    }

    pub(crate) fn qemu_args(&self) -> Vec<String> {
        debugger_qemu_args(
            &self.socket(),
            self.config.is_hello_hotload_transaction_probe() || self.config.is_gpu_config_probe(),
        )
    }

    pub(crate) fn capture(
        &mut self,
        qemu_pid: u32,
        start_identity: &str,
        guest_epoch: Instant,
        qmp: Option<&mut crate::qemu::qmp::QmpConnection>,
        mut guest_running: impl FnMut() -> Result<bool>,
    ) -> Result<()> {
        let started = Instant::now();
        let result = self.budget.deadline(guest_epoch).and_then(|deadline| {
            self.capture_inner(deadline, qmp, qemu_pid, start_identity, &mut guest_running)
        });
        let run_meta = out_paths::resolve_logs_dir().join("run-meta.json");
        let output = self.root.join("lldb.log");
        let mut report = json!({
            "role": "diagnostic_fallback", "acceptance_eligible": false,
            "release_proof": false, "direct_merge": false,
            "status": if result.is_ok() { "debugger_commands_completed" } else { "capture_failed" },
            "error": result.as_ref().err().map(|e| format!("{e:#}")),
            "qemu_pid": qemu_pid, "qemu_process_start_identity": start_identity,
            "elapsed_ms": started.elapsed().as_millis(),
            "guest_epoch_elapsed_ms": guest_epoch.elapsed().as_millis(),
            "budget": self.budget,
            "deadline_origin": "runner_guest_epoch",
            "source_generation": std::env::var("KAGIROI_BUILD_BROKER_SOURCE_GENERATION").ok(),
            "action_id": std::env::var("KAGIROI_BUILD_BROKER_ACTION_ID").ok(),
            "config_sha256": self.config.input_sha256,
            "source_steps": self.config.source_steps,
            "source_trace_sha256": hash(&self.root.join("source-trace.json")).ok(),
            "source_trace_progress_sha256": hash(&self.root.join("source-trace.jsonl")).ok(),
            "breakpoint_delay_ms": self.config.breakpoint_delay_ms,
            "run_meta_sha256": hash(&run_meta).ok(),
            "elf": self.elf, "elf_sha256": self.elf_digest,
            "source_file": self.source, "source_file_sha256": self.source_digest,
            "debugger": self.debugger, "debugger_sha256": self.debugger_digest,
            "lldb_log_sha256": hash(&output).ok(),
            "raw_debugger_output_retained": !self.config.restricts_output_to_code_and_match(),
            "observation_kind": self.config.observation_kind(),
            "expected_image_copy_target_pid": self.config.image_copy_target_pid,
            "image_copy_site_sha256": self.image_copy_site_sha256,
            "debugger_commands_sha256": hash(&self.root.join("commands.lldb")).ok(),
            "stop_observation_sha256": result.as_ref().ok(),
            "guest_loaded_code_attested": false,
        });
        if let Some(after_ms) = self.config.sample_after_ms {
            report["sample_after_ms"] = json!(after_ms);
        }
        if let Some(plan) = self.bootstrap_image.as_ref() {
            report["bootstrap_observation_status"] = json!(if result.is_ok() {
                "observed"
            } else {
                "unavailable"
            });
            report["kernel_elf_sha256"] = json!(plan.kernel_sha256);
            report["instruction_span_sha256"] = json!(plan.instruction_sha256);
            report["qemu_executable_binding"] = json!(self.bootstrap_qemu);
            report["runtime_admission_validated"] = json!(false);
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.root.join("capture.json"))?;
        serde_json::to_writer_pretty(&mut file, &report)?;
        file.write_all(b"\n")?;
        result.map(|_| ())
    }

    fn capture_inner(
        &self,
        deadline: Instant,
        qmp: Option<&mut crate::qemu::qmp::QmpConnection>,
        qemu_pid: u32,
        start_identity: &str,
        guest_running: &mut impl FnMut() -> Result<bool>,
    ) -> Result<String> {
        check_deadline(Some(deadline))?;
        let code_ranges = self.code_ranges.as_deref();
        let bootstrap_capture_id = hex::encode(Sha256::digest(
            format!(
                "kagiroi.gdb.bootstrap_capture.v1\0{}\0{qemu_pid}\0{start_identity}\0{}",
                self.root.display(),
                self.config.input_sha256,
            )
            .as_bytes(),
        ));
        let mut bootstrap_exchange = if self.bootstrap_image.is_some() {
            let (path, digest) = self
                .bootstrap_qemu
                .as_ref()
                .context("GDB_CAPTURE_BOOTSTRAP_QEMU_NOT_BOUND")?;
            ensure!(
                hash_before_deadline(path, Some(deadline))? == *digest,
                "GDB_CAPTURE_BOOTSTRAP_QEMU_CHANGED"
            );
            Some(BootstrapCensusExchange {
                root: &self.root,
                token: &bootstrap_capture_id,
                qmp: qmp.context("GDB_CAPTURE_BOOTSTRAP_QMP_UNAVAILABLE")?,
                deadline,
                first: None,
                complete: false,
            })
        } else {
            None
        };
        let register_names: Vec<&str> = ["pc", "sp", "x0", "x1", "x30"]
            .into_iter()
            .chain(self.config.extra_registers.iter().map(String::as_str))
            .collect();
        let register_names_json = serde_json::to_string(&register_names)?;
        let stop_path = serde_json::to_string(
            self.root
                .join("stop.json")
                .to_str()
                .context("GDB_CAPTURE_PATH_UTF8_REQUIRED")?,
        )?;
        let mut commands = vec![
            "settings set target.load-script-from-symbol-file false".into(),
            format!(
                "target create --arch aarch64 --no-dependents {}",
                quoted(&self.elf)?
            ),
            format!(
                "target modules load --file {} --slide 0",
                quoted(&self.elf)?
            ),
            format!(
                "process connect --plugin gdb-remote {}",
                quoted(&PathBuf::from(format!(
                    "unix-connect://{}",
                    fs::canonicalize(self.socket())?.display()
                )))?
            ),
        ];
        if self.config.is_gpu_config_probe() {
            let connect = commands.pop().expect("fixed connection command");
            commands.push(gpu_source_anchor_command(
                &self.source,
                self.config.line,
                self.config
                    .instruction_address
                    .context("GDB_CAPTURE_GPU_PC_REQUIRED")?,
            )?);
            commands.push(gpu_source_guarded_connect_command(&connect)?);
        }
        if let Some(plan) = self.bootstrap_image.as_ref() {
            // Host metadata only, before connection/guest Continue. No inferior
            // evaluation or aggregate value read is used to resolve offsets.
            commands.insert(
                3,
                format!("target modules add {}", quoted(&plan.kernel_path)?),
            );
            commands.insert(
                4,
                format!(
                    "target modules load --file {} --slide 0",
                    quoted(&plan.kernel_path)?
                ),
            );
            commands.insert(5, bootstrap_layout_command(plan, &self.elf)?);
            commands.push(format!(
                "breakpoint set --hardware --address {:#x}",
                plan.site
            ));
            commands.push(bootstrap_state_capture_command(
                &self.root,
                plan,
                &bootstrap_capture_id,
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .try_into()?,
            )?);
        } else if let Some(after_ms) = self.config.sample_after_ms {
            // Configure and verify the transport before target creation and
            // connection can populate LLDB's first register/frame caches.
            commands.insert(0, configure_timed_register_read_policy_command()?);
            commands.push(timed_kernel_code_sample_command(
                &self.root.join("stop.json"),
                code_ranges.context("GDB_CAPTURE_TIMED_CODE_RANGES_REQUIRED")?,
                after_ms,
            )?);
        } else {
            commands.push(match self.config.instruction_address {
                Some(address) => format!("breakpoint set --hardware --address {address:#x}"),
                None => format!(
                    "breakpoint set --hardware --file {} --line {} --move-to-nearest-code false",
                    quoted(&self.source)?,
                    self.config.line
                ),
            });
            commands.push(if self.config.is_gpu_config_probe() {
                breakpoint_continue_command_with_source_anchor(0, true)?
            } else {
                breakpoint_continue_command(self.config.breakpoint_delay_ms)?
            });
            if let Some(ranges) = code_ranges {
                commands.push(match self.config.image_copy_target_pid {
                    Some(pid) => {
                        image_copy_target_match_command(&self.root.join("stop.json"), ranges, pid)?
                    }
                    None => code_address_capture_command(&self.root.join("stop.json"), ranges)?,
                });
            } else {
                commands.extend([
            format!("script import json, os; assert gdb_capture_continue_ok, 'GDB_CAPTURE_CONTINUE_INCOMPLETE'; t = lldb.process.GetSelectedThread(); b = lldb.target.GetBreakpointAtIndex(0); f = t.GetFrameAtIndex(0); assert t.GetStopReason() == lldb.eStopReasonBreakpoint and t.GetStopReasonDataAtIndex(0) == b.GetID(), 'GDB_CAPTURE_WRONG_STOP'; assert f.GetPC() in [b.GetLocationAtIndex(i).GetAddress().GetLoadAddress(lldb.target) for i in range(b.GetNumLocations())], 'GDB_CAPTURE_WRONG_PC'; r = {{n: f.FindRegister(n) for n in {register_names_json}}}; assert all(v.IsValid() and v.GetError().Success() for v in r.values()), 'GDB_CAPTURE_REGISTER_UNAVAILABLE'; le = f.GetLineEntry(); sf = le.GetFileSpec(); source = os.path.realpath(os.path.join(sf.GetDirectory() or '', sf.GetFilename() or '')) if le.IsValid() else None; o = {{'source_file': source, 'source_line': le.GetLine() if le.IsValid() else None, 'role': 'diagnostic_fallback', 'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False, 'cpu_thread_id': t.GetThreadID(), 'stop_reason': 'breakpoint', 'registers': {{n: '0x' + format(v.GetValueAsUnsigned(), '016x') for n, v in r.items()}}}}; gdb_capture_publish = lambda observation=o, encode=json.dumps: open({stop_path}, 'x').write(encode(observation) + '\\n')"),
            "thread list".into(),
            format!("register read {}", register_names.join(" ")),
            ]);
                commands.push("bt 10".into());
                for variable in &self.config.variables {
                    commands.push(format!("frame variable {variable}"));
                }
            }
        }
        if self.config.source_steps != 0 {
            commands.push(source_trace_command(
                &self.root.join("source-trace.json"),
                self.config.source_steps,
            )?);
        }
        commands.push(
            if self.bootstrap_image.is_some() {
                BOOTSTRAP_FINISH_COMMAND
            } else {
                FINISH_CAPTURE_COMMAND
            }
            .into(),
        );
        let command_file = self.root.join("commands.lldb");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&command_file)?;
        file.write_all(commands.join("\n").as_bytes())?;
        drop(file);
        let output = self.root.join("lldb.log");
        let log = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)?;
        check_deadline(Some(deadline))?;
        let debugger = DebuggerChild(
            Command::new(&self.debugger)
                .args(["--no-lldbinit", "--batch", "--source"])
                .arg(&command_file)
                .stdin(Stdio::null())
                .stderr(if self.config.restricts_output_to_code_and_match() {
                    Stdio::null()
                } else {
                    Stdio::from(log.try_clone()?)
                })
                .stdout(if self.config.restricts_output_to_code_and_match() {
                    Stdio::null()
                } else {
                    Stdio::from(log)
                })
                .spawn()?,
        );
        let status = if let Some(exchange) = bootstrap_exchange.as_mut() {
            wait_for_debugger(debugger, deadline, &output, &mut || {
                exchange.poll()?;
                guest_running()
            })?
        } else {
            wait_for_debugger(debugger, deadline, &output, guest_running)?
        };
        ensure!(
            fs::metadata(&output)?.len() <= 262144,
            "GDB_CAPTURE_OUTPUT_LIMIT"
        );
        let (observation, observation_digest) =
            read_completed_debugger_stop(&self.root, self.bootstrap_image.is_some(), status)?;
        if let Some(plan) = self.bootstrap_image.as_ref() {
            validate_bootstrap_observation(&observation, plan)?;
            ensure!(
                bootstrap_exchange
                    .as_ref()
                    .is_some_and(|exchange| exchange.complete),
                "GDB_CAPTURE_BOOTSTRAP_CENSUS_INCOMPLETE"
            );
            let (stop_id, cpus) = bootstrap_exchange
                .as_ref()
                .and_then(|exchange| exchange.first.as_ref())
                .context("GDB_CAPTURE_BOOTSTRAP_CENSUS_INCOMPLETE")?;
            validate_bootstrap_census_binding(&observation, *stop_id, cpus)?;
            ensure!(
                hash_before_deadline(&plan.kernel_path, Some(deadline))? == plan.kernel_sha256,
                "GDB_CAPTURE_BOOTSTRAP_KERNEL_CHANGED"
            );
            let (path, digest) = self
                .bootstrap_qemu
                .as_ref()
                .context("GDB_CAPTURE_BOOTSTRAP_QEMU_NOT_BOUND")?;
            ensure!(
                hash_before_deadline(path, Some(deadline))? == *digest,
                "GDB_CAPTURE_BOOTSTRAP_QEMU_CHANGED"
            );
            let workspace = crate::env::env_utils::workspace_root();
            for (relative, expected) in BOOTSTRAP_SOURCE_PINS {
                let path = workspace.join(relative);
                ensure!(
                    fs::canonicalize(&path)? == path
                        && hash_before_deadline(&path, Some(deadline))? == *expected,
                    "GDB_CAPTURE_BOOTSTRAP_SOURCE_CHANGED"
                );
            }
        } else if let Some(ranges) = code_ranges {
            let pc = self
                .config
                .instruction_address
                .context("GDB_CAPTURE_CODE_PC_REQUIRED")?;
            if let Some(after_ms) = self.config.sample_after_ms {
                validate_timed_kernel_code_sample(
                    &observation,
                    ranges,
                    after_ms,
                    self.budget.debugger_secs * 1000,
                )?;
            } else if let Some(pid) = self.config.image_copy_target_pid {
                validate_image_copy_target_observation(
                    &observation,
                    pc,
                    ranges,
                    self.config.breakpoint_delay_ms,
                    pid,
                    self.budget.debugger_secs * 1000,
                )?;
            } else {
                validate_code_address_observation(
                    &observation,
                    pc,
                    ranges,
                    self.config.breakpoint_delay_ms,
                    self.budget.debugger_secs * 1000,
                )?;
            }
        } else {
            validate_stop_observation(
                &observation,
                self.config.instruction_address,
                self.config
                    .instruction_address
                    .is_none()
                    .then_some((self.source.as_path(), self.config.line)),
                &register_names,
            )?;
        }
        ensure!(
            hash_before_deadline(&self.elf, Some(deadline))? == self.elf_digest
                && hash_before_deadline(&self.debugger, Some(deadline))? == self.debugger_digest
                && hash_before_deadline(&self.source, Some(deadline))? == self.source_digest,
            "GDB_CAPTURE_INPUT_CHANGED"
        );
        Ok(observation_digest)
    }
}

// Bounded source-level observation only: no expression evaluation, inferior
// calls, variable writes, or extra workload. The existing deadline owns every step.
// The exact-load owner supplies its own sole -S for hello-hotload. Never relax its
// managed-argument collision check or accept a caller-supplied pause flag.
fn debugger_qemu_args(socket: &Path, exact_load_owner: bool) -> Vec<String> {
    let mut args = vec![
        "-chardev".into(),
        format!(
            "socket,path={},server=on,wait=off,id=kagdbg",
            socket.display()
        ),
        "-gdb".into(),
        "chardev:kagdbg".into(),
    ];
    if !exact_load_owner {
        args.push("-S".into());
    }
    args
}

fn source_trace_command(path: &Path, limit: u32) -> Result<String> {
    ensure!(
        (1..=64).contains(&limit),
        "GDB_CAPTURE_SOURCE_STEPS_INVALID"
    );
    let progress_path = serde_json::to_string(&path.with_extension("jsonl").to_string_lossy())?;
    let path = serde_json::to_string(&path.to_string_lossy())?;
    let script = format!(
        r#"import json
p = lldb.process
t = p.GetSelectedThread()
tid = t.GetThreadID()
symbol = t.GetFrameAtIndex(0).GetSymbol()
lo = symbol.GetStartAddress().GetLoadAddress(lldb.target)
hi = symbol.GetEndAddress().GetLoadAddress(lldb.target)
assert lo <= t.GetFrameAtIndex(0).GetPC() < hi, 'GDB_TRACE_SYMBOL_RANGE_INVALID'
lldb.target.GetBreakpointAtIndex(0).SetEnabled(False)
records = []
progress = open({progress_path}, 'x')
progress.write(json.dumps({{'role':'diagnostic_fallback', 'acceptance_eligible':False, 'release_proof':False, 'direct_merge':False, 'complete':False, 'step_limit':{limit}, 'cpu_thread_id':tid, 'symbol_range':[lo,hi]}}) + '\n')
progress.flush()
for index in range({limit} + 1):
    assert p.GetState() == lldb.eStateStopped, 'GDB_TRACE_NOT_STOPPED'
    t = p.GetSelectedThread()
    assert t.GetThreadID() == tid, 'GDB_TRACE_THREAD_CHANGED'
    f = t.GetFrameAtIndex(0)
    line = f.GetLineEntry()
    records.append({{'step':index, 'pc':f.GetPC(), 'function':f.GetFunctionName(), 'line':line.GetLine() if line.IsValid() else None, 'file':str(line.GetFileSpec()) if line.IsValid() else None}})
    progress.write(json.dumps(records[-1]) + '\n')
    progress.flush()
    if not lo <= f.GetPC() < hi or index == {limit}:
        break
    error = lldb.SBError()
    t.StepOver(lldb.eAllThreads, error)
    assert error.Success(), 'GDB_TRACE_STEP_FAILED'
value = {{'role':'diagnostic_fallback', 'acceptance_eligible':False, 'release_proof':False, 'direct_merge':False, 'cpu_thread_id':tid, 'symbol_range':[lo,hi], 'step_limit':{limit}, 'records':records}}
progress.close()
with open({path}, 'x') as stream:
    json.dump(value, stream)
"#
    );
    Ok(format!("script exec({})", serde_json::to_string(&script)?))
}

fn validate_stop_observation(
    value: &serde_json::Value,
    expected_pc: Option<u64>,
    expected_source: Option<(&Path, u32)>,
    expected_registers: &[&str],
) -> Result<()> {
    if let Some((path, line)) = expected_source {
        ensure!(
            value["source_file"].as_str() == path.to_str()
                && value["source_line"].as_u64() == Some(u64::from(line)),
            "GDB_CAPTURE_WRONG_SOURCE_LOCATION"
        );
    }
    ensure!(
        value["role"] == "diagnostic_fallback"
            && value["stop_reason"] == "breakpoint"
            && value["cpu_thread_id"].as_u64().is_some_and(|id| id > 0)
            && ["acceptance_eligible", "release_proof", "direct_merge"]
                .iter()
                .all(|key| value[key].as_bool() == Some(false)),
        "GDB_CAPTURE_STOP_OBSERVATION_INVALID"
    );
    let registers = value["registers"]
        .as_object()
        .context("GDB_CAPTURE_REGISTERS_MISSING")?;
    ensure!(
        registers.len() == expected_registers.len(),
        "GDB_CAPTURE_REGISTER_SET_INVALID"
    );
    for &name in expected_registers {
        let text = registers
            .get(name)
            .and_then(|v| v.as_str())
            .context("GDB_CAPTURE_REGISTER_MISSING")?;
        let digits = text
            .strip_prefix("0x")
            .context("GDB_CAPTURE_REGISTER_FORMAT_INVALID")?;
        ensure!(
            digits.len() == 16
                && digits
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "GDB_CAPTURE_REGISTER_FORMAT_INVALID"
        );
        let number = u64::from_str_radix(digits, 16)?;
        if name == "pc" {
            ensure!(
                expected_pc.is_none_or(|pc| pc == number),
                "GDB_CAPTURE_PC_MISMATCH"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bootstrap_plan_fixture() -> BootstrapImagePlan {
        let code = vec![0x5a; 360];
        BootstrapImagePlan {
            kernel_path: PathBuf::from("/fixture/kernel"),
            kernel_sha256: "a".repeat(64),
            kernel_code_address: 0x40200000,
            kernel_code_hex: hex::encode([0xa5u8; 64]),
            instruction_address: 0x1532598,
            instruction_hex: hex::encode(&code),
            instruction_sha256: hex::encode(Sha256::digest(&code)),
            site: 0x1532644,
            stack_base: 0x1600000,
            stack_top: 0x17ffff0,
            entry: 0x1500000,
            slot_count: abi::proc::PID_SLOT_COUNT_V1,
            committed_phase: abi::proc::ENV_CREATION_PHASE_COMMITTED,
            source_path: PathBuf::from("/fixture/native_bootstrap.rs"),
            kernel_data_ranges: vec![[0x50000000, 0x51000000]],
        }
    }

    fn bootstrap_config_fixture() -> serde_json::Value {
        json!({"elf":"orchestratoros", "source_file":BOOTSTRAP_SOURCE, "line":142,
            "variables":[], "bootstrap_service_state":true, "instruction_address":0x1532644u64,
            "expected_elf_sha256":"b".repeat(64), "expected_kernel_elf_sha256":"a".repeat(64)})
    }

    #[test]
    fn bootstrap_state_config_has_one_complete_fixed_family() {
        let good = bootstrap_config_fixture();
        let parsed = CaptureConfig::parse(&serde_json::to_vec(&good).unwrap()).unwrap();
        assert_eq!(parsed.observation_kind(), "bootstrap_service_state");
        assert!(parsed.restricts_output_to_code_and_match());
        for (field, value) in [
            ("elf", json!("kagiroi_kernel")),
            ("line", json!(143)),
            ("source_file", json!("kernel/src/proc/arch/aarch64.rs")),
            ("variables", json!(["self"])),
            ("extra_registers", json!(["x9"])),
            ("stack_pcs_only", json!(true)),
            ("image_copy_target_pid", json!(1)),
            ("sample_after_ms", json!(1)),
            ("breakpoint_delay_ms", json!(1)),
            ("expected_kernel_elf_sha256", json!(null)),
            ("expected_kernel_elf_sha256", json!("A".repeat(64))),
            ("bootstrap_service_state", json!(false)),
            ("bootstrap_service_state", json!(null)),
            ("instruction_address", json!(null)),
        ] {
            let mut changed = good.clone();
            changed[field] = value;
            assert_ne!(changed, good, "{field}");
            let error = CaptureConfig::parse(&serde_json::to_vec(&changed).unwrap()).unwrap_err();
            assert!(
                error.to_string().contains("GDB_CAPTURE_") || field == "bootstrap_service_state",
                "{field}: {error}"
            );
        }
        for field in [
            "expected_kernel_elf_sha256",
            "bootstrap_service_state",
            "expected_elf_sha256",
        ] {
            let mut changed = good.clone();
            assert!(changed.as_object_mut().unwrap().remove(field).is_some());
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&changed).unwrap()).is_err(),
                "{field}"
            );
        }
        let mut extra = good.clone();
        extra["read_address"] = json!(0x50000000u64);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&extra).unwrap()).is_err());
    }

    fn bootstrap_observation_fixture(plan: &BootstrapImagePlan) -> serde_json::Value {
        json!({"schema":"kagiroi.gdb.bootstrap_service_state.v1", "observation_kind":"bootstrap_service_state",
            "status":"observed","reason":null,"role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "runtime_admission_validated":false,"guest_loaded_code_attested":false,
            "capture_family_complete":true,"register_transport_verified":true,"same_stop_census_verified":true,
            "cpu":{"remote_tid":1,"qemu_cpu_index":0,"logical_core":0,"mp_affinity":0},
            "process":{"full_pid":1,"root":0x60000000u64,"address_revision":3,"address_space_incarnation":7},
            "instruction":{"pc":plan.site,"span_sha256":plan.instruction_sha256},
            "state":{"phase":"FinishedWithRejectedTargets","next":4,"len":4,"counts_status":"observed"},
            "stop_id":2,"memory_bytes_read":1000})
    }

    #[test]
    fn bootstrap_state_validator_rejects_partial_family_and_wrong_identity() {
        let plan = bootstrap_plan_fixture();
        let good = bootstrap_observation_fixture(&plan);
        validate_bootstrap_observation(&good, &plan).unwrap();
        let census: Vec<_> = (0..4)
            .map(|index| BootstrapCpuIdentity {
                cpu_index: index,
                qom_path: format!("/machine/cpu[{index}]"),
                mp_affinity: u64::from(index),
            })
            .collect();
        validate_bootstrap_census_binding(&good, 2, &census).unwrap();
        assert!(
            validate_bootstrap_census_binding(&good, 3, &census)
                .unwrap_err()
                .to_string()
                .contains("CENSUS_STOP_MISMATCH")
        );
        let mut wrong_affinity = good.clone();
        wrong_affinity["cpu"]["mp_affinity"] = json!(9);
        assert_ne!(wrong_affinity, good);
        assert!(
            validate_bootstrap_census_binding(&wrong_affinity, 2, &census)
                .unwrap_err()
                .to_string()
                .contains("CENSUS_STOP_MISMATCH")
        );
        for (field, value, issue) in [
            ("cpu", json!(null), "PARTIAL_FAMILY"),
            ("process", json!(null), "PARTIAL_FAMILY"),
            ("instruction", json!(null), "PARTIAL_FAMILY"),
            ("state", json!(null), "PARTIAL_FAMILY"),
            ("capture_family_complete", json!(false), "PARTIAL_FAMILY"),
            (
                "register_transport_verified",
                json!(false),
                "PARTIAL_FAMILY",
            ),
            ("same_stop_census_verified", json!(false), "PARTIAL_FAMILY"),
            ("status", json!("unavailable"), "PARTIAL_FAMILY"),
            ("memory_bytes_read", json!(4097), "STOP_INVALID"),
            ("stop_id", json!(0), "STOP_INVALID"),
            ("acceptance_eligible", json!(true), "PROOF_BOUNDARY"),
            ("release_proof", json!(true), "PROOF_BOUNDARY"),
            ("direct_merge", json!(true), "PROOF_BOUNDARY"),
            ("runtime_admission_validated", json!(true), "PROOF_BOUNDARY"),
            ("guest_loaded_code_attested", json!(true), "PROOF_BOUNDARY"),
        ] {
            let mut changed = good.clone();
            changed[field] = value;
            assert_ne!(changed, good);
            let error = validate_bootstrap_observation(&changed, &plan).unwrap_err();
            assert!(error.to_string().contains(issue), "{field}: {error}");
        }
        for (family, field, value, issue) in [
            ("cpu", "remote_tid", json!(1000), "CPU_INVALID"),
            ("cpu", "qemu_cpu_index", json!(1), "CPU_INVALID"),
            ("cpu", "logical_core", json!(4), "CPU_INVALID"),
            ("process", "full_pid", json!(4097), "PROCESS_INVALID"),
            ("process", "root", json!(0), "PROCESS_INVALID"),
            ("process", "root", json!(0x60000001u64), "PROCESS_INVALID"),
            ("process", "address_revision", json!(0), "PROCESS_INVALID"),
            (
                "process",
                "address_space_incarnation",
                json!(null),
                "PROCESS_INVALID",
            ),
            (
                "instruction",
                "pc",
                json!(plan.site + 4),
                "INSTRUCTION_INVALID",
            ),
            (
                "instruction",
                "span_sha256",
                json!("f".repeat(64)),
                "INSTRUCTION_INVALID",
            ),
            ("state", "phase", json!("Creating"), "PHASE_INVALID"),
            ("state", "next", json!(null), "COUNTS_INVALID"),
            ("state", "len", json!(null), "COUNTS_INVALID"),
            (
                "state",
                "counts_status",
                json!("unavailable_dwarf"),
                "COUNTS_INVALID",
            ),
        ] {
            let mut changed = good.clone();
            changed[family][field] = value;
            assert_ne!(changed, good);
            let error = validate_bootstrap_observation(&changed, &plan).unwrap_err();
            assert!(
                error.to_string().contains(issue),
                "{family}/{field}: {error}"
            );
        }
        let mut unavailable_counts = good.clone();
        unavailable_counts["state"] =
            json!({"phase":"Finished", "next":null,"len":null,"counts_status":"unavailable_dwarf"});
        validate_bootstrap_observation(&unavailable_counts, &plan).unwrap();
        for family in ["cpu", "process", "instruction", "state"] {
            let mut changed = good.clone();
            changed[family]["raw_capability"] = json!(123);
            assert!(
                validate_bootstrap_observation(&changed, &plan)
                    .unwrap_err()
                    .to_string()
                    .contains("PARTIAL_FAMILY")
            );
        }
    }

    #[test]
    fn bootstrap_finish_failure_is_bounded_typed_and_never_a_stop_observation() {
        let failure = json!({
            "schema":"kagiroi.gdb.bootstrap_service_failure.v1", "status":"failed",
            "stage":"finish", "reason":"detach_failed", "observation_reason":"layout_unavailable",
            "detach_keep_stopped":true, "error_type":1, "error_code":1,
            "role":"diagnostic_fallback", "acceptance_eligible":false,
            "release_proof":false, "direct_merge":false, "runtime_admission_validated":false,
        });
        validate_bootstrap_failure(&failure).unwrap();
        assert!(validate_bootstrap_observation(&failure, &bootstrap_plan_fixture()).is_err());
        for (field, value) in [
            ("schema", json!("unknown")),
            ("reason", json!("arbitrary debugger text")),
            ("observation_reason", json!("raw register content")),
            ("detach_keep_stopped", json!(1)),
            ("error_type", json!(-1)),
            ("error_code", json!(u64::from(u32::MAX) + 1)),
            ("error_code", json!(null)),
            ("error_code", json!("1")),
            ("acceptance_eligible", json!(true)),
            ("release_proof", json!(true)),
            ("direct_merge", json!(true)),
            ("runtime_admission_validated", json!(true)),
            ("cpu", json!({})),
        ] {
            let mut changed = failure.clone();
            changed[field] = value;
            assert!(validate_bootstrap_failure(&changed).is_err(), "{field}");
        }
        for reason in [
            "finish_exception",
            "finish_observation_unavailable",
            "publish_failed",
        ] {
            let mut changed = failure.clone();
            changed["reason"] = json!(reason);
            assert!(validate_bootstrap_failure(&changed).is_err());
            changed["error_type"] = json!(null);
            changed["error_code"] = json!(null);
            changed["observation_reason"] = json!(null);
            validate_bootstrap_failure(&changed).unwrap();
        }
        let root = tempfile::tempdir().unwrap();
        reject_bootstrap_failure(root.path()).unwrap();
        fs::write(
            root.path().join("failure.json"),
            serde_json::to_vec(&failure).unwrap(),
        )
        .unwrap();
        // Even a complete-looking stop does not bypass a finish failure.
        fs::write(root.path().join("stop.json"), b"{}").unwrap();
        let error = reject_bootstrap_failure(root.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("GDB_CAPTURE_BOOTSTRAP_FINISH_FAILED"));
        assert!(error.contains("failure_sha256=") && error.contains("layout_unavailable"));
    }

    #[test]
    fn bootstrap_finish_io_failure_forces_actual_exit_even_with_readable_stop() {
        let root = tempfile::tempdir().unwrap();
        let output = Command::new("python3")
            .args(["-I", "-S", "-c", r#"
import ast, json, os, pathlib, sys
from types import SimpleNamespace
root = pathlib.Path(sys.argv[2])
nodes = [node for node in ast.parse(sys.argv[1]).body
         if isinstance(node, ast.FunctionDef) and node.name == 'bootstrap_finish']
assert len(nodes) == 1
def publish():
    # Model a publisher that left readable canonical data before close failed.
    (root / 'stop.json').write_text('{"status":"observed"}')
    raise OSError('fixture late publication failure')
def failure_open(*args, **kwargs):
    raise OSError('fixture failure channel unavailable')
def require(condition, reason):
    if not condition: raise RuntimeError(reason)
namespace = {'json':json, 'os':os, 'open':failure_open,
    'lldb':SimpleNamespace(process=SimpleNamespace(Detach=lambda keep: SimpleNamespace(Success=lambda: True))),
    'gdb_bootstrap_observed':True, 'gdb_bootstrap_publish':publish,
    'bootstrap_result':{'reason':None}, 'gdb_bootstrap_runtime':{'root':str(root)},
    'bootstrap_tick':lambda: None, 'bootstrap_stopped':lambda: None,
    'bootstrap_require':require, 'BootstrapUnavailable':RuntimeError}
exec(compile(ast.Module(body=nodes, type_ignores=[]), '<actual-bootstrap-finish>', 'exec'), namespace)
namespace['bootstrap_finish']()
raise AssertionError('finish returned despite failed publication')
"#])
            .arg(BOOTSTRAP_STATE_SCRIPT).arg(root.path()).output().unwrap();
        assert_eq!(output.status.code(), Some(78));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
        assert!(!root.path().join("failure.json").exists());
        assert_eq!(
            read_stop_observation(&root.path().join("stop.json"))
                .unwrap()
                .0["status"],
            "observed"
        );
        let error = read_completed_debugger_stop(root.path(), true, output.status).unwrap_err();
        assert!(error.to_string().contains("GDB_CAPTURE_DEBUGGER_FAILED"));
    }

    #[test]
    fn bootstrap_state_actual_producer_preserves_identity_reads_and_failure_atomicity() {
        let plan = bootstrap_plan_fixture();
        let output = Command::new("python3")
            .args(["-I", "-S", "-c", include_str!("../../tests/fixtures/gdb_capture_bootstrap_state.py")])
            .arg(serde_json::to_string(&json!({"plan":plan, "layout":BOOTSTRAP_LAYOUT_SCRIPT,
                "observe":BOOTSTRAP_STATE_SCRIPT, "finish":BOOTSTRAP_FINISH_COMMAND.strip_prefix("script ").unwrap()})).unwrap())
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        for forbidden in [
            "FindRegister",
            "ReadMemory",
            "EvaluateExpression",
            "frame variable",
            "print(",
            "GetValueAsUnsigned",
        ] {
            assert!(!BOOTSTRAP_STATE_SCRIPT.contains(forbidden), "{forbidden}");
        }
        assert!(!BOOTSTRAP_LAYOUT_SCRIPT.contains("GetValueAsUnsigned"));
        assert!(!BOOTSTRAP_LAYOUT_SCRIPT.contains("GetData("));
        let command =
            bootstrap_state_capture_command(Path::new("/unused/bootstrap"), &plan, "fixture", 1000)
                .unwrap();
        let decoded: String = serde_json::from_str(
            command
                .strip_prefix("script exec(")
                .unwrap()
                .strip_suffix(')')
                .unwrap(),
        )
        .unwrap();
        assert!(decoded.ends_with(BOOTSTRAP_STATE_SCRIPT));
        assert!(
            bootstrap_state_capture_command(Path::new("/unused/bootstrap"), &plan, "fixture", 0)
                .is_err()
        );
    }

    #[test]
    fn bootstrap_cpu_census_does_not_confuse_host_threads_with_cpu_indices() {
        let good = json!({"return": (0..4).map(|index| json!({"cpu-index":index, "qom-path":format!("/machine/cpu[{index}]"),
            "target":"aarch64", "thread-id":100000 + index})).collect::<Vec<_>>()});
        let expected = validate_bootstrap_cpu_census(&good).unwrap();
        assert_eq!(
            expected.iter().map(|row| row.0).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        for (field, value) in [
            ("cpu-index", json!(100000)),
            ("cpu-index", json!(1)),
            ("qom-path", json!("/foreign/cpu")),
            ("qom-path", json!("/machine/cpu[1]")),
            ("qom-path", json!("/machine/cpu\n")),
            ("target", json!("x86_64")),
        ] {
            let mut changed = good.clone();
            changed["return"][0][field] = value;
            assert_ne!(changed, good);
            assert!(validate_bootstrap_cpu_census(&changed).is_err(), "{field}");
        }
        let mut partial = good.clone();
        partial["return"].as_array_mut().unwrap().pop();
        assert!(validate_bootstrap_cpu_census(&partial).is_err());
    }

    #[test]
    fn bootstrap_actual_qmp_query_path_rejects_changed_or_incomplete_census() {
        for (fault, expected) in [
            ("ok", ""),
            ("running", "VM_NOT_DEBUG_STOPPED"),
            ("version", "QEMU_VERSION_UNSUPPORTED"),
            ("partial", "CPU_CENSUS_INVALID"),
            ("el2", "AFFINITY_INVALID"),
            ("duplicate_affinity", "AFFINITY_INVALID"),
            ("missing_property", "AFFINITY_UNAVAILABLE"),
            ("changed_status", "VM_NOT_DEBUG_STOPPED"),
        ] {
            let mut calls = Vec::new();
            let mut changed = false;
            let mut status_count = 0;
            let result = bootstrap_cpu_census_with(&mut |command, arguments| {
                calls.push((command.to_owned(), arguments.clone()));
                Ok(match command {
                    "query-status" => {
                        status_count += 1;
                        let invalid =
                            fault == "running" || fault == "changed_status" && status_count == 2;
                        changed |= invalid;
                        if invalid {
                            json!({"return":{"running":true,"status":"running"}})
                        } else {
                            json!({"return":{"running":false,"status":"debug"}})
                        }
                    }
                    "query-version" => {
                        changed |= fault == "version";
                        json!({"return":{"qemu":{"major":11,"minor":0,"micro":if fault == "version" { 2 } else { 1 }}}})
                    }
                    "query-cpus-fast" => {
                        changed |= fault == "partial";
                        let count = if fault == "partial" { 3 } else { 4 };
                        json!({"return":(0..count).map(|index|json!({"cpu-index":index,
                            "qom-path":format!("/machine/cpu[{index}]"),"target":"aarch64","thread-id":1000+index})).collect::<Vec<_>>()})
                    }
                    "qom-get" => {
                        let arguments = arguments.unwrap();
                        assert!(bootstrap_exact_fields(&arguments, &["path", "property"]));
                        let path = arguments["path"].as_str().unwrap();
                        let index: u64 = path
                            .strip_prefix("/machine/cpu[")
                            .unwrap()
                            .strip_suffix(']')
                            .unwrap()
                            .parse()
                            .unwrap();
                        assert!(index < 4);
                        match arguments["property"].as_str().unwrap() {
                            "mp-affinity" => {
                                if fault == "missing_property" {
                                    changed = true;
                                    json!({"return":null})
                                } else if fault == "duplicate_affinity" && index == 1 {
                                    changed = true;
                                    json!({"return":0})
                                } else {
                                    json!({"return":index})
                                }
                            }
                            "has_el2" => {
                                changed |= fault == "el2";
                                json!({"return":fault == "el2"})
                            }
                            name => panic!("unexpected property: {name}"),
                        }
                    }
                    name => panic!("unexpected command: {name}"),
                })
            });
            if fault == "ok" {
                assert_eq!(result.unwrap().len(), 4);
                assert!(!changed);
                assert_eq!(calls.len(), 12);
                assert_eq!(status_count, 2);
            } else {
                assert!(changed, "fault was not applied: {fault}");
                let error = result.unwrap_err();
                assert!(error.to_string().contains(expected), "{fault}: {error}");
            }
        }
    }
    const REGISTERS: &[&str] = &["pc", "sp", "x0", "x1", "x30"];
    fn config() -> serde_json::Value {
        json!({"elf":"linux_compat_guest", "source_file":"libraryOS/linux_compat/src/process_lifecycle/descriptor_handoff.rs", "line":2951, "variables":["error"]})
    }

    fn timed_sample_config() -> serde_json::Value {
        json!({"elf":"kagiroi_kernel", "source_file":"kernel/src/cap/auth_core.rs", "line":1,
            "variables":[], "stack_pcs_only":true, "instruction_address":0x40200000u64,
            "expected_elf_sha256":"1".repeat(64), "sample_after_ms":30000})
    }

    #[test]
    fn hello_probe_has_one_fixed_workload_and_rejects_other_capture_modes() {
        let mut value = json!({"elf":"kagiroi_kernel", "source_file":"kernel/src/proc/arch/aarch64.rs", "line":7915,
            "variables":[], "hello_process_probe":true});
        let parsed = CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(parsed.fixed_autoscript(), Some("route 0\nspawn observe\n"));
        let runner = include_str!("run_parts/aarch64_runner.rs");
        let timed = runner
            .find("let mut timed_state = TimedActionState::new(timed_actions)")
            .unwrap();
        let fixed = runner.find("let result = if fixed_workload").unwrap();
        assert!(timed < fixed);
        let fixed_branch = runner[fixed..].split("        } else {").next().unwrap();
        assert!(fixed_branch.contains("timed_state.run_due(start.elapsed(), &mut qmp_connection)"));
        assert!(fixed_branch.contains("child.try_wait()?.is_none()"));
        assert!(runner.contains("gdb-workload-observed"));
        for (key, bad) in [
            ("elf", json!("displayos")),
            ("bootstrap_service_state", json!(true)),
            ("image_copy_target_pid", json!(4103)),
            ("sample_after_ms", json!(100)),
            ("breakpoint_delay_ms", json!(100)),
            ("autoscript", json!("arbitrary command")),
        ] {
            let mut candidate = value.clone();
            candidate[key] = bad;
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&candidate).unwrap()).is_err(),
                "{key}"
            );
        }
        value["hello_process_probe"] = json!(false);
        assert!(
            CaptureConfig::parse(&serde_json::to_vec(&value).unwrap())
                .unwrap()
                .fixed_autoscript()
                .is_none()
        );
    }

    #[test]
    fn bounded_source_steps_require_fixed_workload_and_pinned_address() {
        let base = json!({"elf":"kagiroi_kernel", "source_file":"kernel/src/proc/arch/aarch64.rs", "line":8866,
            "variables":[], "hello_process_probe":true, "source_steps":64,
            "instruction_address":0x40001000u64, "expected_elf_sha256":"1".repeat(64)});
        assert!(CaptureConfig::parse(&serde_json::to_vec(&base).unwrap()).is_ok());
        for (key, value) in [
            ("source_steps", json!(65)),
            ("source_steps", json!(-1)),
            ("source_steps", json!(null)),
            ("hello_process_probe", json!(false)),
            ("instruction_address", json!(null)),
            ("stack_pcs_only", json!(true)),
            ("variables", json!(["pid"])),
        ] {
            let mut bad = base.clone();
            bad[key] = value;
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&bad).unwrap()).is_err(),
                "{key}"
            );
        }
        assert!(source_trace_command(Path::new("trace.json"), 0).is_err());
        assert!(source_trace_command(Path::new("trace.json"), 65).is_err());
        let command = source_trace_command(Path::new("trace.json"), 4).unwrap();
        assert!(command.contains("StepOver(lldb.eAllThreads, error)"));
        assert!(!command.contains("EvaluateExpression"));
    }

    #[test]
    fn hello_hotload_debugger_leaves_pause_argument_to_exact_load_owner() {
        let standalone = debugger_qemu_args(Path::new("private/stub.sock"), false);
        let exact = debugger_qemu_args(Path::new("private/stub.sock"), true);
        assert_eq!(standalone.iter().filter(|arg| *arg == "-S").count(), 1);
        assert!(!exact.iter().any(|arg| arg == "-S"));
        assert!(
            exact
                .windows(2)
                .any(|pair| pair == ["-gdb", "chardev:kagdbg"])
        );
        assert!(!exact.iter().any(|arg| arg == "-qmp" || arg == "-mon"));
    }

    #[test]
    fn gpu_config_debugger_keeps_code_only_and_exact_workload_bounds() {
        let value = json!({"elf":"orchestratoros",
            "source_file":"libraryOS/orchestratoros/src/spawn_server/gpu_config.rs",
            "line":209, "variables":[], "stack_pcs_only":true,
            "gpu_config_probe":true, "instruction_address":4096,
            "expected_elf_sha256":"a".repeat(64)});
        let parse =
            |value: &serde_json::Value| CaptureConfig::parse(&serde_json::to_vec(value).unwrap());
        let config = parse(&value).unwrap();
        assert!(config.is_gpu_config_probe());
        assert!(!config.is_hello_hotload_transaction_probe());
        assert!(config.fixed_autoscript().is_none());
        for (key, changed) in [
            ("elf", json!("kagiroi_kernel")),
            (
                "source_file",
                json!("libraryOS/orchestratoros/src/spawn_server/gpu_stage.rs"),
            ),
            ("stack_pcs_only", json!(false)),
            ("variables", json!(["root_cap"])),
            ("extra_registers", json!(["x2"])),
            ("source_steps", json!(1)),
            ("breakpoint_delay_ms", json!(1)),
            ("breakpoint_delay_ms", json!(10000)),
            ("hello_hotload_transaction_probe", json!(true)),
            ("hello_process_probe", json!(true)),
            ("bootstrap_service_state", json!(true)),
            ("image_copy_target_pid", json!(4)),
            ("sample_after_ms", json!(5000)),
            ("instruction_address", json!(null)),
            ("expected_elf_sha256", json!(null)),
        ] {
            let mut mutation = value.clone();
            mutation[key] = changed;
            assert!(
                parse(&mutation).is_err(),
                "{key} must not widen fixed GPU observation"
            );
        }
        let ctx = RunContext {
            arch: TargetArch::Aarch64,
            qemu_binary: None,
            qemu_gdb_capture: Some("gpu-config.json".into()),
        };
        let args = crate::cmd::run::initial_export_capture_args(90);
        validate_gpu_workload_budget(&args).unwrap();
        crate::cmd::run::validate_initial_export_capture_invocation(
            &ctx,
            &args,
            Path::new("out/review/gpu-debug"),
            None,
            false,
            Some(&config),
        )
        .unwrap();
        assert!(
            crate::cmd::run::validate_initial_export_capture_invocation(
                &ctx,
                &args,
                Path::new("out/review/gpu-debug"),
                None,
                false,
                None
            )
            .is_err()
        );
        for timeout in [None, Some(30), Some(89), Some(91), Some(300)] {
            let mut changed = args.clone();
            changed.timeout = timeout;
            assert!(validate_gpu_workload_budget(&changed).is_err());
        }
        for change in [
            (|a: &mut RunCommandArgs| a.with_net = true) as fn(&mut RunCommandArgs),
            |a| a.autoscript = Some("other command".into()),
            |a| a.qemu_extra.push("-s".into()),
            |a| a.qmp_exec.push("cont".into()),
            |a| a.smp = Some(1),
        ] {
            let mut changed = args.clone();
            change(&mut changed);
            assert!(
                crate::cmd::run::validate_initial_export_capture_invocation(
                    &ctx,
                    &changed,
                    Path::new("out/review/gpu-debug"),
                    None,
                    false,
                    Some(&config)
                )
                .is_err()
            );
        }
    }

    #[test]
    fn gpu_config_source_anchor_gates_connection_and_continue_before_any_guest_read() {
        let decode = |command: String| -> String {
            serde_json::from_str(
                command
                    .strip_prefix("script exec(")
                    .unwrap()
                    .strip_suffix(')')
                    .unwrap(),
            )
            .unwrap()
        };
        let scripts = json!({
            "anchor":decode(gpu_source_anchor_command(Path::new("/workspace/src/gpu_config.rs"),208,4096).unwrap()),
            "connect":decode(gpu_source_guarded_connect_command("process connect fixed-private-socket").unwrap()),
            "continue":decode(breakpoint_continue_command_with_source_anchor(0,true).unwrap()),
        });
        let result = Command::new("python3")
            .args([
                "-I",
                "-S",
                "-c",
                include_str!("../../tests/fixtures/gdb_gpu_source_anchor.py"),
            ])
            .arg(serde_json::to_string(&scripts).unwrap())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn hello_hotload_debugger_rejects_mixed_modes_and_arbitrary_workloads() {
        let value = json!({"elf":"orchestratoros",
            "source_file":"libraryOS/ioos/src/elf/linux_loader.rs", "line":430,
            "variables":[], "hello_hotload_transaction_probe":true});
        let config = CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(config.fixed_autoscript().is_none());
        assert!(config.is_hello_hotload_transaction_probe());
        let ctx = RunContext {
            arch: TargetArch::Aarch64,
            qemu_binary: None,
            qemu_gdb_capture: Some("hello-hotload-gdb.json".into()),
        };
        let args = crate::cmd::run::initial_export_capture_args(300);
        let validate = |args: &RunCommandArgs, config: Option<&CaptureConfig>| {
            crate::cmd::run::validate_initial_export_capture_invocation(
                &ctx,
                args,
                Path::new("out/review/hello_hotload"),
                None,
                false,
                config,
            )
        };
        assert!(validate(&args, Some(&config)).is_ok());
        assert!(validate(&args, None).is_err());
        assert!(validate_invocation(&ctx, &args).is_err());
        for mutate in [
            (|a: &mut RunCommandArgs| a.with_net = true) as fn(&mut RunCommandArgs),
            |a| a.autoscript = Some("another command".into()),
            |a| a.no_build = false,
            |a| a.qemu_extra.push("-s".into()),
        ] {
            let mut changed = args.clone();
            mutate(&mut changed);
            assert!(validate(&changed, Some(&config)).is_err());
        }
        let mut endpoint = value.clone();
        endpoint["elf"] = json!("linux_compat_guest");
        assert!(CaptureConfig::parse(&serde_json::to_vec(&endpoint).unwrap()).is_ok());
        for (key, bad) in [
            ("hello_process_probe", json!(true)),
            ("elf", json!("displayos")),
            ("sample_after_ms", json!(100)),
            ("breakpoint_delay_ms", json!(100)),
            ("bootstrap_service_state", json!(true)),
            ("image_copy_target_pid", json!(8199)),
            ("autoscript", json!("another command")),
        ] {
            let mut changed = value.clone();
            changed[key] = bad;
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&changed).unwrap()).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn gdb_timed_sample_requires_kernel_code_only_and_original_budget() {
        let original = timed_sample_config();
        let mut config = CaptureConfig::parse(&serde_json::to_vec(&original).unwrap()).unwrap();
        assert_eq!(config.observation_kind(), "timed_kernel_code_sample");
        config.budget = Some(CaptureBudget::from_timeout(Some(60)).unwrap());
        assert!(
            config
                .budget_for_timeout(Some(Duration::from_secs(60)))
                .is_ok()
        );
        config.budget = Some(CaptureBudget::from_timeout(Some(30)).unwrap());
        assert!(
            config
                .budget_for_timeout(Some(Duration::from_secs(30)))
                .is_err()
        );
        for (key, bad) in [
            ("sample_after_ms", json!(null)),
            ("sample_after_ms", json!(0)),
            ("sample_after_ms", json!(60001)),
            ("sample_after_ms", json!(-1)),
            ("sample_after_ms", json!(1.5)),
            ("elf", json!("orchestratoros")),
            ("source_file", json!("libraryOS/ioos/src/sched.rs")),
            ("stack_pcs_only", json!(false)),
            ("variables", json!(["value"])),
            ("extra_registers", json!(["x2"])),
            ("breakpoint_delay_ms", json!(1)),
            ("image_copy_target_pid", json!(2)),
            ("instruction_address", json!(null)),
            ("expected_elf_sha256", json!(null)),
        ] {
            let mut invalid = original.clone();
            invalid[key] = bad;
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&invalid).unwrap()).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn gdb_timed_sample_rejects_unbound_values_and_incomplete_thread_census() {
        let ranges = [[0x40200000, 0x40200100]];
        let row = json!({"cpu_thread_id":1, "stack_pcs":["0x0000000040200004"], "stack_end":"end_of_stack"});
        let original = json!({"observation_kind":"timed_kernel_code_sample", "role":"diagnostic_fallback",
            "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
            "stop_reason":"host_interrupt", "sample_after_ms":30000, "sample_elapsed_ms":30001,
            "register_read_policy":"prefer_g", "register_freshness_verified":false, "initial_stop_id":1, "sample_stop_id":2,
            "threads":[row]});
        let check = |value: &serde_json::Value| {
            validate_timed_kernel_code_sample(value, &ranges, 30000, 50000)
        };
        check(&original).unwrap();
        for (key, bad) in [
            ("role", json!("runtime")),
            ("acceptance_eligible", json!(true)),
            ("release_proof", json!(true)),
            ("direct_merge", json!(true)),
            ("stop_reason", json!("breakpoint")),
            ("sample_after_ms", json!(1)),
            ("sample_elapsed_ms", json!(29999)),
            ("sample_elapsed_ms", json!(50000)),
            ("register_read_policy", json!("p")),
            ("register_freshness_verified", json!(true)),
            ("initial_stop_id", json!(2)),
            ("sample_stop_id", json!(1)),
            ("sample_stop_id", json!(u64::from(u32::MAX) + 1)),
            ("registers", json!({})),
            ("threads", json!([])),
            (
                "threads",
                json!(vec![row.clone(); MAX_TIMED_CODE_THREADS + 1]),
            ),
            ("threads", json!([row.clone(), row.clone()])),
        ] {
            let mut invalid = original.clone();
            invalid[key] = bad;
            assert!(check(&invalid).is_err(), "{key}");
        }
        for (key, bad) in [
            ("cpu_thread_id", json!(0)),
            ("registers", json!({})),
            ("stack_end", json!("unknown")),
            ("stack_end", json!("depth_limit")),
            ("stack_pcs", json!([])),
            ("stack_pcs", json!(["0x0000000001400000"])),
            ("stack_pcs", json!(["0x0000000040200001"])),
            (
                "stack_pcs",
                json!(vec!["0x0000000040200000"; MAX_TIMED_CODE_FRAMES + 1]),
            ),
        ] {
            let mut invalid = original.clone();
            invalid["threads"][0][key] = bad;
            assert!(check(&invalid).is_err(), "{key}");
        }
        for key in original.as_object().unwrap().keys() {
            let mut invalid = original.clone();
            invalid.as_object_mut().unwrap().remove(key);
            assert!(check(&invalid).is_err(), "missing {key}");
        }
        let mut outside = original.clone();
        outside["threads"][0]["stack_pcs"] = json!([]);
        outside["threads"][0]["stack_end"] = json!("outside_bound_code");
        check(&outside).unwrap();
        let mut full = original;
        full["threads"] = json!(
            (1..=MAX_TIMED_CODE_THREADS)
                .map(|id| json!({
            "cpu_thread_id":id, "stack_pcs":vec!["0x0000000040200000"; MAX_TIMED_CODE_FRAMES],
            "stack_end":"depth_limit"}))
                .collect::<Vec<_>>()
        );
        check(&full).unwrap();
        assert!(serde_json::to_vec(&full).unwrap().len() < 4096);
    }

    #[test]
    fn gdb_timed_sample_producer_preserves_stop_and_publication_boundaries() {
        let command = timed_kernel_code_sample_command(
            Path::new("/unused/sample-stop.json"),
            &[[0x40200000, 0x40200100]],
            30000,
        )
        .unwrap();
        let script: String = serde_json::from_str(
            command
                .strip_prefix("script exec(")
                .unwrap()
                .strip_suffix(')')
                .unwrap(),
        )
        .unwrap();
        for forbidden in ["FindRegister", "ReadMemory", "GetValueAsUnsigned", "print("] {
            assert!(!script.contains(forbidden), "{forbidden}");
        }
        let output = Command::new("python3")
            .args([
                "-I",
                "-S",
                "-c",
                include_str!("../../tests/fixtures/gdb_capture_timed_sample.py"),
            ])
            .arg(
                serde_json::to_string(&json!({"script":script,
                "setup":serde_json::from_str::<String>(configure_timed_register_read_policy_command().unwrap()
                    .strip_prefix("script exec(").unwrap().strip_suffix(')').unwrap()).unwrap(),
                "finish":FINISH_CAPTURE_COMMAND.strip_prefix("script ").unwrap()}))
                .unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }

    #[test]
    fn gdb_capture_budget_is_explicit_and_cannot_be_injected_by_config() {
        for timeout in [None, Some(0), Some(29), Some(7201), Some(u64::MAX)] {
            assert!(CaptureBudget::from_timeout(timeout).is_err());
        }
        for seconds in [30, 31, 180, 7200] {
            let budget = CaptureBudget::from_timeout(Some(seconds)).unwrap();
            assert_eq!(
                serde_json::to_value(budget).unwrap(),
                json!({
                    "guest_secs":seconds, "debugger_secs":seconds - 10, "observer_margin_secs":10
                })
            );
        }
        let parsed = CaptureConfig::parse(&serde_json::to_vec(&config()).unwrap()).unwrap();
        assert!(parsed.budget.is_none());
        assert_eq!(
            CaptureSession::prepare(&parsed, false, Some(Duration::from_secs(180)))
                .err()
                .unwrap()
                .to_string(),
            "GDB_CAPTURE_BUDGET_NOT_BOUND"
        );
        for field in [
            "budget",
            "guest_secs",
            "debugger_secs",
            "observer_margin_secs",
        ] {
            let mut injected = config();
            injected[field] = json!({"guest_secs":180, "debugger_secs":u64::MAX});
            assert!(CaptureConfig::parse(&serde_json::to_vec(&injected).unwrap()).is_err());
        }
    }

    #[test]
    fn gdb_capture_rejects_late_runtime_budget_changes_before_preparation() {
        let mut parsed = CaptureConfig::parse(&serde_json::to_vec(&config()).unwrap()).unwrap();
        for seconds in [30, 180, 7200] {
            parsed.budget = Some(CaptureBudget::from_timeout(Some(seconds)).unwrap());
            let exact = Duration::from_secs(seconds);
            assert_eq!(
                parsed.budget_for_timeout(Some(exact)).unwrap().guest_secs,
                seconds
            );
            for mismatch in [
                None,
                Some(exact + Duration::from_secs(5)),
                Some(exact - Duration::from_secs(1)),
                Some(exact + Duration::from_nanos(1)),
            ] {
                assert_eq!(
                    CaptureSession::prepare(&parsed, false, mismatch)
                        .err()
                        .unwrap()
                        .to_string(),
                    "GDB_CAPTURE_RUN_BUDGET_MISMATCH"
                );
            }
        }
    }

    #[test]
    fn gdb_capture_deadline_uses_guest_epoch_without_extension() {
        let budget = CaptureBudget::from_timeout(Some(180)).unwrap();
        let entered = Instant::now();
        let guest_epoch = entered - Duration::from_secs(12);
        let deadline = budget.deadline(guest_epoch).unwrap();
        assert_eq!(deadline, guest_epoch + Duration::from_secs(170));
        assert_eq!(deadline.duration_since(entered), Duration::from_secs(158));
        assert_eq!(budget.deadline(guest_epoch).unwrap(), deadline);
        let expired = budget.deadline(entered - Duration::from_secs(170)).unwrap();
        assert_eq!(expired, entered);
        assert!(check_deadline(Some(expired)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn gdb_capture_guest_exit_or_observer_error_reaps_the_debugger() {
        for observer_error in [false, true] {
            let output = tempfile::NamedTempFile::new().unwrap();
            let debugger = DebuggerChild(
                Command::new("python3")
                    .args(["-c", "import time; time.sleep(10)"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
            let pid = debugger.0.id();
            let error = wait_for_debugger(
                debugger,
                Instant::now() + Duration::from_secs(5),
                output.path(),
                &mut || {
                    ensure!(!observer_error, "test-only guest observer failure");
                    Ok(false)
                },
            )
            .unwrap_err();
            assert_eq!(
                error.to_string(),
                if observer_error {
                    "test-only guest observer failure"
                } else {
                    "GDB_CAPTURE_GUEST_EXITED"
                }
            );
            let mut status = 0;
            assert_eq!(
                unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) },
                -1
            );
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ECHILD)
            );
        }
    }

    #[test]
    fn gdb_capture_completed_debugger_does_not_require_a_live_guest() {
        let output = tempfile::NamedTempFile::new().unwrap();
        let mut debugger = DebuggerChild(
            Command::new("python3")
                .args(["-c", "pass"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        assert!(debugger.0.wait().unwrap().success());
        assert!(
            wait_for_debugger(
                debugger,
                Instant::now() + Duration::from_secs(5),
                output.path(),
                &mut || panic!("already completed debugger must be verified")
            )
            .unwrap()
            .success()
        );
    }
    #[test]
    fn gdb_image_copy_target_requires_a_separate_fixed_site_mode() {
        let original = json!({"elf":"kagiroi_kernel",
            "source_file":"kernel/src/arch/aarch64/syscall/wait_memcpy_reclaim.rs", "line":44,
            "variables":[], "image_copy_target_pid":2, "instruction_address":0x401d4b18u64,
            "expected_elf_sha256":"1".repeat(64)});
        assert!(CaptureConfig::parse(&serde_json::to_vec(&original).unwrap()).is_ok());
        for (field, bad) in [
            ("elf", json!("displayos")),
            ("source_file", json!("kernel/src/proc/initial_image.rs")),
            ("line", json!(45)),
            ("variables", json!(["pid"])),
            ("extra_registers", json!(["x2"])),
            ("stack_pcs_only", json!(true)),
            ("image_copy_target_pid", json!(0)),
            ("image_copy_target_pid", json!(4294967296u64)),
            ("image_copy_target_pid", json!(-1)),
            ("image_copy_target_pid", json!(2.5)),
            ("image_copy_target_pid", json!(null)),
            ("image_copy_target_pid", json!(false)),
            ("pid_register", json!("x0")),
            ("instruction_address", json!(null)),
            ("expected_elf_sha256", json!(null)),
        ] {
            let mut bad_config = original.clone();
            bad_config[field] = bad;
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&bad_config).unwrap()).is_err(),
                "{field}"
            );
        }
        let mut delayed = original;
        delayed["breakpoint_delay_ms"] = json!(8000);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&delayed).unwrap()).is_ok());
        delayed["breakpoint_delay_ms"] = json!(10001);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&delayed).unwrap()).is_err());
    }

    fn image_copy_code(caller: u64, callee: u64) -> Vec<u8> {
        let relative_words = ((callee as i64 - (caller + 12) as i64) >> 2) as u32;
        [
            0x2a14_03e0u32,
            0xaa15_03e1,
            0x2a13_03e2,
            0x9400_0000 | (relative_words & 0x03ff_ffff),
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
    }

    #[test]
    fn gdb_image_copy_call_requires_unique_exact_pre_call_operand() {
        let pc = 0x4020_0000;
        for callee in [pc - 256, pc + 64] {
            let original = image_copy_code(pc, callee);
            assert_eq!(
                validate_image_copy_call(&original, pc, callee, pc + 12).unwrap(),
                hex::encode(Sha256::digest(&original))
            );
            for wrong_pc in [pc, pc + 8, pc + 16] {
                assert!(validate_image_copy_call(&original, pc, callee, wrong_pc).is_err());
            }
            for word in 0..4 {
                let mut changed = original.clone();
                changed[word * 4] ^= 1;
                assert!(validate_image_copy_call(&changed, pc, callee, pc + 12).is_err());
            }
            assert!(validate_image_copy_call(&original, pc, callee + 4, pc + 12).is_err());
            let mut duplicate = original.clone();
            duplicate.extend(image_copy_code(pc + 16, callee));
            assert!(validate_image_copy_call(&duplicate, pc, callee, pc + 12).is_err());
        }
        for malformed in [vec![], vec![0; 3], vec![0; 65540]] {
            assert!(validate_image_copy_call(&malformed, pc, pc + 64, pc + 12).is_err());
        }
    }

    fn image_copy_elf_fixture(duplicate: bool) -> Vec<u8> {
        let mut bytes = code_elf_fixture();
        bytes.resize(2048, 0);
        bytes[40..48].copy_from_slice(&768u64.to_le_bytes());
        bytes[58..60].copy_from_slice(&64u16.to_le_bytes());
        bytes[60..62].copy_from_slice(&4u16.to_le_bytes());
        bytes[62..64].copy_from_slice(&3u16.to_le_bytes());
        bytes[96..104].copy_from_slice(&128u64.to_le_bytes());
        let names = format!("\0{IMAGE_COPY_CALLER}\0{IMAGE_COPY_CALLEE}\0");
        bytes[384..384 + names.len()].copy_from_slice(names.as_bytes());
        let count = if duplicate { 4 } else { 3 };
        for (index, kind, offset, size, flags, address, link, entry_size) in [
            (1, 1u32, 128u64, 128u64, 6u64, 0x4020_0000u64, 0u32, 0u64),
            (2, 2, 256, count * 24, 0, 0, 3, 24),
            (3, 3, 384, names.len() as u64, 0, 0, 0, 0),
        ] {
            let base = 768 + index * 64;
            bytes[base + 4..base + 8].copy_from_slice(&kind.to_le_bytes());
            bytes[base + 8..base + 16].copy_from_slice(&flags.to_le_bytes());
            bytes[base + 16..base + 24].copy_from_slice(&address.to_le_bytes());
            bytes[base + 24..base + 32].copy_from_slice(&offset.to_le_bytes());
            bytes[base + 32..base + 40].copy_from_slice(&size.to_le_bytes());
            bytes[base + 40..base + 44].copy_from_slice(&link.to_le_bytes());
            bytes[base + 56..base + 64].copy_from_slice(&entry_size.to_le_bytes());
        }
        for i in 1..count as usize {
            let base = 256 + i * 24;
            let caller = i == 1;
            let name = if caller {
                1
            } else {
                IMAGE_COPY_CALLER.len() as u32 + 2
            };
            let address = if caller { 0x4020_0000u64 } else { 0x4020_0040 };
            bytes[base..base + 4].copy_from_slice(&name.to_le_bytes());
            bytes[base + 4] = 0x12;
            bytes[base + 6..base + 8].copy_from_slice(&1u16.to_le_bytes());
            bytes[base + 8..base + 16].copy_from_slice(&address.to_le_bytes());
            bytes[base + 16..base + 24]
                .copy_from_slice(&(if caller { 16u64 } else { 4 }).to_le_bytes());
        }
        bytes[128..144].copy_from_slice(&image_copy_code(0x4020_0000, 0x4020_0040));
        bytes
    }

    #[test]
    fn gdb_image_copy_site_checks_actual_elf_symbols_and_read_budget() {
        let inspect = |bytes: &[u8]| {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(bytes).unwrap();
            image_copy_site(file.path(), 0x4020_000c, &[[0x4020_0000, 0x4020_0080]])
        };
        let original = image_copy_elf_fixture(false);
        inspect(&original).expect("valid test-only ELF and call site");
        assert!(inspect(&image_copy_elf_fixture(true)).is_err());
        // Section metadata must not substitute non-loaded bytes for the actual
        // PT_LOAD instructions at the breakpoint's virtual address.
        let mut shadow_code = original.clone();
        shadow_code[1024..1040].copy_from_slice(&original[128..144]);
        shadow_code[128..144].fill(0);
        shadow_code[768 + 64 + 24..768 + 64 + 32].copy_from_slice(&1024u64.to_le_bytes());
        assert!(
            inspect(&shadow_code).is_err(),
            "section-only code is not loaded code"
        );
        let mut overlapping = original.clone();
        overlapping[32..40].copy_from_slice(&1536u64.to_le_bytes());
        overlapping[56..58].copy_from_slice(&2u16.to_le_bytes());
        overlapping[1536..1592].copy_from_slice(&original[64..120]);
        overlapping[1592..1648].copy_from_slice(&original[64..120]);
        assert!(inspect(&overlapping).is_err(), "ambiguous loaded code");
        overlapping[1596..1600].copy_from_slice(&4u32.to_le_bytes());
        assert!(
            inspect(&overlapping).is_err(),
            "non-executable load overlap"
        );
        for (offset, replacement) in [
            (385, vec![b'X']),
            (385 + IMAGE_COPY_CALLER.len() + 1, vec![b'X']),
            (128, vec![0]),
            (256 + 24 + 4, vec![0x11]),
            (256 + 24 + 16, 65540u64.to_le_bytes().to_vec()),
            (40, u64::MAX.to_le_bytes().to_vec()),
            (68, 6u32.to_le_bytes().to_vec()),
            (68, 7u32.to_le_bytes().to_vec()),
            (96, 12u64.to_le_bytes().to_vec()),
            (256 + 24, u32::MAX.to_le_bytes().to_vec()),
        ] {
            let mut bad = original.clone();
            bad[offset..offset + replacement.len()].copy_from_slice(&replacement);
            assert!(inspect(&bad).is_err(), "offset {offset}");
        }
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"bounded\0").unwrap();
        let cache = ReadCache::new(file.reopen().unwrap());
        let remaining = Cell::new(8);
        let reader = BoundedElfRead {
            cache: &cache,
            remaining: &remaining,
        };
        assert!(reader.read_bytes_at(0, 9).is_err());
        assert_eq!(remaining.get(), 8);
        assert_eq!(reader.read_bytes_at_until(0..8, 0).unwrap(), b"bounded");
        assert!(remaining.get() <= 1);
        assert!(reader.read_bytes_at(0, 2).is_err());
    }

    #[test]
    fn gdb_image_copy_elf_string_errors_consume_read_budget() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&[b'x'; 8192]).unwrap();
        let cache = ReadCache::new(file.reopen().unwrap());
        let remaining = Cell::new(4096);
        let reader = BoundedElfRead {
            cache: &cache,
            remaining: &remaining,
        };
        assert!(reader.read_bytes_at_until(0..4096, 0).is_err());
        assert_eq!(remaining.get(), 0);
        assert!(reader.read_bytes_at_until(4096..8192, 0).is_err());
    }

    #[test]
    fn gdb_image_copy_match_rejects_wrong_context_and_extra_values() {
        let original = json!({"observation_kind":"initial_image_copy_target_match",
            "role":"diagnostic_fallback", "acceptance_eligible":false,
            "release_proof":false, "direct_merge":false, "stop_reason":"breakpoint",
            "cpu_thread_id":1, "stack_pcs":["0x000000004020000c"], "stack_end":"end_of_stack",
            "breakpoint_delay_ms":0, "breakpoint_delay_elapsed_ms":0,
            "expected_target_pid":2, "target_pid_matches_expected":true});
        let check = |value: &serde_json::Value| {
            validate_image_copy_target_observation(
                value,
                0x4020_000c,
                &[[0x4020_0000, 0x4020_0080]],
                0,
                2,
                20000,
            )
        };
        check(&original).unwrap();
        let mut mismatch = original.clone();
        mismatch["target_pid_matches_expected"] = json!(false);
        check(&mismatch).unwrap();
        for (key, bad) in [
            ("observation_kind", json!("code_addresses_only")),
            ("expected_target_pid", json!(3)),
            ("expected_target_pid", json!("2")),
            ("target_pid_matches_expected", json!(1)),
            ("target_pid_matches_expected", json!("true")),
            ("target_pid_matches_expected", json!(null)),
            ("actual_pid", json!(2)),
            ("registers", json!({"w0":2})),
            ("variables", json!([])),
            ("acceptance_eligible", json!(true)),
            ("stack_pcs", json!(["0x0000000040200008"])),
            ("breakpoint_delay_ms", json!(8000)),
        ] {
            let mut changed = original.clone();
            changed[key] = bad;
            assert!(check(&changed).is_err(), "{key}");
        }
        for key in [
            "target_pid_matches_expected",
            "expected_target_pid",
            "role",
            "stack_end",
        ] {
            let mut missing = original.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(check(&missing).is_err(), "{key}");
        }
    }
    #[test]
    fn gdb_code_addresses_require_bound_elf_without_value_requests() {
        let original = json!({"elf":"kagiroi_kernel", "source_file":"kernel/src/cap/auth_core.rs", "line":1,
            "variables":[], "stack_pcs_only":true, "instruction_address":0x40200000u64, "expected_elf_sha256":"1".repeat(64)});
        for (elf, source, pc) in [
            (
                "kagiroi_kernel",
                "kernel/src/cap/auth_core.rs",
                0x40200000u64,
            ),
            (
                "linux_compat_guest",
                "libraryOS/linux_compat/src/lib.rs",
                0x1000000,
            ),
            (
                "orchestratoros",
                "libraryOS/orchestratoros/src/spawn_server/native_bootstrap.rs",
                0x1400000,
            ),
            ("displayos", "libraryOS/displayos/src/lib.rs", 0x200000),
        ] {
            let mut value = original.clone();
            value["elf"] = json!(elf);
            value["source_file"] = json!(source);
            value["instruction_address"] = json!(pc);
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_ok(),
                "{elf}"
            );
            for (field, bad) in [
                ("elf", json!("arbitrary_service")),
                ("variables", json!(["value"])),
                ("extra_registers", json!(["x2"])),
                ("image_copy_target_pid", json!(2)),
                ("instruction_address", serde_json::Value::Null),
                ("expected_elf_sha256", serde_json::Value::Null),
                ("all_registers", json!(true)),
            ] {
                let mut invalid = value.clone();
                invalid[field] = bad;
                assert!(
                    CaptureConfig::parse(&serde_json::to_vec(&invalid).unwrap()).is_err(),
                    "{elf}: {field}"
                );
            }
        }
    }

    #[test]
    fn gdb_delayed_breakpoint_requires_bounded_code_only_capture() {
        let original = json!({"elf":"kagiroi_kernel", "source_file":"kernel/src/cap/auth_core.rs", "line":1,
            "variables":[], "stack_pcs_only":true, "instruction_address":0x40200000u64,
            "expected_elf_sha256":"1".repeat(64), "breakpoint_delay_ms":8000});
        assert!(CaptureConfig::parse(&serde_json::to_vec(&original).unwrap()).is_ok());
        for (field, bad) in [
            ("breakpoint_delay_ms", json!(10001)),
            ("breakpoint_delay_ms", json!(-1)),
            ("breakpoint_delay_ms", json!(1.5)),
            ("stack_pcs_only", json!(false)),
            ("variables", json!(["value"])),
            ("extra_registers", json!(["x2"])),
        ] {
            let mut invalid = original.clone();
            invalid[field] = bad;
            assert!(
                CaptureConfig::parse(&serde_json::to_vec(&invalid).unwrap()).is_err(),
                "{field}"
            );
        }
        let mut immediate = config();
        immediate["breakpoint_delay_ms"] = json!(0);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&immediate).unwrap()).is_ok());
    }

    #[test]
    fn gdb_continue_script_stops_after_each_failed_transition() {
        let decode = |command: String| -> String {
            serde_json::from_str(
                command
                    .strip_prefix("script exec(")
                    .unwrap()
                    .strip_suffix(')')
                    .unwrap(),
            )
            .unwrap()
        };
        let scripts = [0, 8000].map(|delay| decode(breakpoint_continue_command(delay).unwrap()));
        let capture = decode(
            code_address_capture_command(
                Path::new("/unused/stop.json"),
                &[[0x40200000, 0x40200040]],
            )
            .unwrap(),
        );
        let result = Command::new("python3")
            .args([
                "-I",
                "-S",
                "-c",
                include_str!("../../tests/fixtures/gdb_capture_continue.py"),
            ])
            .arg(
                serde_json::to_string(&json!({"scripts":scripts, "capture":capture,
                "target_capture": decode(image_copy_target_match_command(Path::new("/unused/stop.json"), &[[0x40200000, 0x40200040]], 2).unwrap()),
                "service_capture": decode(code_address_capture_command(Path::new("/unused/service-stop.json"), &[[0x1400000, 0x1400040]]).unwrap()),
                "finish":FINISH_CAPTURE_COMMAND.strip_prefix("script ").unwrap()}))
                .unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stdout.is_empty());
    }

    #[test]
    fn gdb_delay_observation_requires_exact_context_and_elapsed_bound() {
        let value = json!({"observation_kind":"code_addresses_only", "role":"diagnostic_fallback",
            "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
            "stop_reason":"breakpoint", "cpu_thread_id":1,
            "stack_pcs":["0x0000000040200000"], "stack_end":"end_of_stack",
            "breakpoint_delay_ms":8000, "breakpoint_delay_elapsed_ms":8001});
        let ranges = [[0x40200000, 0x40200040]];
        validate_code_address_observation(&value, 0x40200000, &ranges, 8000, 20000).unwrap();
        assert!(validate_code_address_observation(&value, 0x40200000, &ranges, 0, 20000).is_err());
        for (key, bad) in [
            ("breakpoint_delay_ms", json!(0)),
            ("breakpoint_delay_ms", json!(8001)),
            ("breakpoint_delay_ms", json!(null)),
            ("breakpoint_delay_elapsed_ms", json!(7999)),
            ("breakpoint_delay_elapsed_ms", json!(20000)),
            ("breakpoint_delay_elapsed_ms", json!(-1)),
            ("breakpoint_delay_elapsed_ms", json!(null)),
        ] {
            let mut invalid = value.clone();
            invalid[key] = bad;
            assert!(
                validate_code_address_observation(&invalid, 0x40200000, &ranges, 8000, 20000)
                    .is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn gdb_capture_delay_is_checked_against_the_selected_budget() {
        let mut value = json!({"observation_kind":"code_addresses_only", "role":"diagnostic_fallback",
            "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
            "stop_reason":"breakpoint", "cpu_thread_id":1,
            "stack_pcs":["0x0000000001400000"], "stack_end":"end_of_stack",
            "breakpoint_delay_ms":8000, "breakpoint_delay_elapsed_ms":25000});
        let check = |value: &serde_json::Value, budget: u64| {
            validate_code_address_observation(
                value,
                0x1400000,
                &[[0x1400000, 0x1400040]],
                8000,
                budget,
            )
        };
        assert!(check(&value, 20000).is_err());
        check(&value, 170000).unwrap();
        value["breakpoint_delay_elapsed_ms"] = json!(170000);
        assert!(check(&value, 170000).is_err());
        value["breakpoint_delay_elapsed_ms"] = json!(169999);
        value["breakpoint_delay_ms"] = json!(7999);
        assert!(check(&value, 170000).is_err());
    }

    #[test]
    fn bootstrap_kernel_entry_anchor_works_without_function_symbols() {
        let mut bytes = code_elf_fixture();
        bytes[24..32].copy_from_slice(&0x4020_0000u64.to_le_bytes());
        let code: Vec<u8> = [0xd503_201fu32; 16]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        bytes[128..192].copy_from_slice(&code);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        // No symbol table is present: requiring current_pid_for_core would
        // reject the same valid ELF when that production getter is inlined.
        assert_eq!(
            bootstrap_kernel_entry_bytes(file.path()).unwrap(),
            (0x4020_0000, code)
        );
    }

    #[test]
    fn gdb_capture_attempts_have_private_distinct_retained_roots() {
        let logs = tempfile::tempdir().unwrap();
        let legacy = logs.path().join("gdb-capture");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("prior"), b"preserve legacy evidence").unwrap();
        let first = create_capture_root(logs.path()).unwrap();
        fs::write(first.join("prior"), b"preserve interrupted attempt").unwrap();
        let second = create_capture_root(logs.path()).unwrap();
        assert_ne!(first, second);
        assert_ne!(first, legacy);
        assert_eq!(
            fs::read(first.join("prior")).unwrap(),
            b"preserve interrupted attempt"
        );
        assert_eq!(
            fs::read(legacy.join("prior")).unwrap(),
            b"preserve legacy evidence"
        );
        assert!(second.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [first, second] {
                assert_eq!(
                    fs::metadata(path).unwrap().permissions().mode() & 0o777,
                    0o700
                );
            }
        }
    }

    #[test]
    fn bootstrap_kernel_entry_anchor_rejects_incomplete_or_writable_code() {
        let inspect = |bytes: &[u8]| {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(bytes).unwrap();
            bootstrap_kernel_entry_bytes(file.path())
        };
        let mut valid = code_elf_fixture();
        valid[24..32].copy_from_slice(&0x4020_0000u64.to_le_bytes());
        for entry in [0, 0x4020_0001, 0x4020_0004, 0x4020_0040, u64::MAX] {
            let mut bad = valid.clone();
            bad[24..32].copy_from_slice(&entry.to_le_bytes());
            assert!(inspect(&bad).is_err(), "entry {entry:x}");
        }
        for flags in [4u32, 6, 7] {
            let mut bad = valid.clone();
            bad[68..72].copy_from_slice(&flags.to_le_bytes());
            assert!(inspect(&bad).is_err(), "LOAD flags {flags}");
        }
        let mut short = valid;
        short[96..104].copy_from_slice(&60u64.to_le_bytes());
        assert!(inspect(&short).is_err());
    }

    fn code_elf_fixture() -> Vec<u8> {
        let mut bytes = vec![0u8; 256];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&183u16.to_le_bytes());
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
        bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
        bytes[68..72].copy_from_slice(&5u32.to_le_bytes());
        bytes[72..80].copy_from_slice(&128u64.to_le_bytes());
        bytes[80..88].copy_from_slice(&0x40200000u64.to_le_bytes());
        bytes[96..104].copy_from_slice(&64u64.to_le_bytes());
        bytes[104..112].copy_from_slice(&128u64.to_le_bytes());
        bytes
    }

    #[test]
    fn gdb_code_ranges_exclude_zero_fill_and_reject_malformed_headers() {
        let inspect = |bytes: &[u8]| {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(bytes).unwrap();
            bound_elf_code_ranges(file.path())
        };
        let original = code_elf_fixture();
        assert_eq!(inspect(&original).unwrap(), [[0x40200000, 0x40200040]]);
        assert!(inspect(&original[..63]).is_err());
        let mut overlap = original.clone();
        overlap[56..58].copy_from_slice(&2u16.to_le_bytes());
        overlap[120..176].copy_from_slice(&original[64..120]);
        assert!(inspect(&overlap).is_err());
        for (offset, bytes) in [
            (5, vec![2]),
            (16, 3u16.to_le_bytes().to_vec()),
            (18, 62u16.to_le_bytes().to_vec()),
            (32, u64::MAX.to_le_bytes().to_vec()),
            (54, 55u16.to_le_bytes().to_vec()),
            (56, 65u16.to_le_bytes().to_vec()),
            (56, 0u16.to_le_bytes().to_vec()),
            (68, 4u32.to_le_bytes().to_vec()),
            (68, 7u32.to_le_bytes().to_vec()),
            (72, u64::MAX.to_le_bytes().to_vec()),
            (80, (u64::MAX - 3).to_le_bytes().to_vec()),
            (96, 65u64.to_le_bytes().to_vec()),
            (96, 132u64.to_le_bytes().to_vec()),
            (104, 32u64.to_le_bytes().to_vec()),
            (104, u64::MAX.to_le_bytes().to_vec()),
        ] {
            let mut invalid = original.clone();
            invalid[offset..offset + bytes.len()].copy_from_slice(&bytes);
            assert!(inspect(&invalid).is_err(), "ELF offset {offset}");
        }
    }

    #[test]
    fn gdb_code_ranges_reject_load_aliases_to_service_code() {
        const BASE: u64 = 0x1400000;
        let inspect = |bytes: &[u8]| {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            file.write_all(bytes).unwrap();
            bound_elf_code_ranges(file.path())
        };
        let mut original = code_elf_fixture();
        original[80..88].copy_from_slice(&BASE.to_le_bytes());
        original[104..112].copy_from_slice(&64u64.to_le_bytes());
        assert_eq!(inspect(&original).unwrap(), [[BASE, BASE + 64]]);
        let mut unexpected = Vec::new();
        for (label, flags, file_size) in [
            ("read", 4u32, 16u64),
            ("write", 6, 16),
            ("execute", 5, 16),
            ("zero-fill", 6, 0),
        ] {
            let mut alias = original.clone();
            alias[56..58].copy_from_slice(&2u16.to_le_bytes());
            alias[120..176].copy_from_slice(&original[64..120]);
            alias[124..128].copy_from_slice(&flags.to_le_bytes());
            alias[128..136].copy_from_slice(&208u64.to_le_bytes());
            alias[136..144].copy_from_slice(&(BASE + 32).to_le_bytes());
            alias[152..160].copy_from_slice(&file_size.to_le_bytes());
            alias[160..168].copy_from_slice(&32u64.to_le_bytes());
            if inspect(&alias).is_ok() {
                unexpected.push(label);
            }
            alias[136..144].copy_from_slice(&(BASE + 64).to_le_bytes());
            let expected = if flags & object::elf::PF_X != 0 {
                vec![[BASE, BASE + 64], [BASE + 64, BASE + 80]]
            } else {
                vec![[BASE, BASE + 64]]
            };
            assert_eq!(inspect(&alias).unwrap(), expected, "adjacent {label}");
        }
        assert!(
            unexpected.is_empty(),
            "accepted overlapping LOAD: {unexpected:?}"
        );
    }

    #[test]
    fn gdb_code_observation_rejects_value_fields_wrong_pc_and_unbound_frames() {
        let ranges = [[0x40200000, 0x40200040], [0x40300000, 0x40300100]];
        let original = json!({"observation_kind":"code_addresses_only", "role":"diagnostic_fallback",
            "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
            "stop_reason":"breakpoint", "cpu_thread_id":1,
            "stack_pcs":["0x0000000040200000", "0x0000000040300000"], "stack_end":"end_of_stack", "breakpoint_delay_ms":0, "breakpoint_delay_elapsed_ms":0});
        validate_code_address_observation(&original, 0x40200000, &ranges, 0, 20000).unwrap();
        assert!(
            validate_code_address_observation(&original, 0x40200004, &ranges, 0, 20000).is_err()
        );
        for bad in [
            "0x0000000040200040",
            "0x0000000040200001",
            "0xffffffffffffffff",
            "0x40200000",
        ] {
            let mut invalid = original.clone();
            invalid["stack_pcs"][1] = json!(bad);
            assert!(
                validate_code_address_observation(&invalid, 0x40200000, &ranges, 0, 20000).is_err()
            );
        }
        for (field, value) in [
            ("registers", json!({"x0":"not-code"})),
            ("variables", json!([])),
            ("acceptance_eligible", json!(true)),
            ("release_proof", json!(true)),
            ("direct_merge", json!(true)),
            ("cpu_thread_id", json!(0)),
            ("stop_reason", json!("signal")),
            ("stack_end", json!("depth_limit")),
            ("stack_pcs", json!([])),
            (
                "stack_pcs",
                json!(vec!["0x0000000040200000"; MAX_CODE_ADDRESS_FRAMES + 1]),
            ),
        ] {
            let mut invalid = original.clone();
            invalid[field] = value;
            assert!(
                validate_code_address_observation(&invalid, 0x40200000, &ranges, 0, 20000).is_err(),
                "{field}"
            );
        }
        let mut limited = original.clone();
        limited["stack_pcs"] = json!(vec!["0x0000000040200000"; MAX_CODE_ADDRESS_FRAMES]);
        limited["stack_end"] = json!("depth_limit");
        validate_code_address_observation(&limited, 0x40200000, &ranges, 0, 20000).unwrap();
        for ending in ["end_of_stack", "outside_bound_code"] {
            limited["stack_end"] = json!(ending);
            assert!(
                validate_code_address_observation(&limited, 0x40200000, &ranges, 0, 20000).is_err()
            );
        }
        for key in ["role", "stack_end", "stack_pcs"] {
            let mut missing = original.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(
                validate_code_address_observation(&missing, 0x40200000, &ranges, 0, 20000).is_err()
            );
        }
    }

    #[test]
    fn gdb_service_code_observation_rejects_foreign_frames_and_values() {
        let original = json!({"observation_kind":"code_addresses_only", "role":"diagnostic_fallback",
            "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
            "stop_reason":"breakpoint", "cpu_thread_id":1,
            "stack_pcs":["0x0000000001400000"], "stack_end":"end_of_stack",
            "breakpoint_delay_ms":0, "breakpoint_delay_elapsed_ms":0});
        let check = |value: &serde_json::Value| {
            validate_code_address_observation(value, 0x1400000, &[[0x1400000, 0x1400040]], 0, 20000)
        };
        check(&original).unwrap();
        for (field, bad) in [
            ("stack_pcs", json!(["0x0000000001400004"])),
            (
                "stack_pcs",
                json!(["0x0000000001400000", "0x0000000040200000"]),
            ),
            ("registers", json!({"x0": 1})),
            ("acceptance_eligible", json!(true)),
        ] {
            let mut invalid = original.clone();
            invalid[field] = bad;
            assert!(check(&invalid).is_err(), "{field}");
        }
    }

    #[test]
    fn gdb_code_capture_script_keeps_values_out_of_the_observation() {
        let command = code_address_capture_command(
            Path::new("/tmp/quoted\"path/stop.json"),
            &[[0x40200000, 0x40200040]],
        )
        .unwrap();
        let encoded = command
            .strip_prefix("script exec(")
            .unwrap()
            .strip_suffix(')')
            .unwrap();
        let script: String = serde_json::from_str(encoded).unwrap();
        assert!(script.contains("for i in range(32):"));
        assert!(script.find("if pc % 4").unwrap() < script.find("pcs.append").unwrap());
        assert!(script.contains("quoted\\\"path"));
        for value_reader in [
            "FindRegister",
            "GetRegisters",
            "GetNumFrames",
            "GetVariables",
            "GetDescription",
            "frame variable",
            "bt 10",
        ] {
            assert!(!script.contains(value_reader), "{value_reader}");
        }
    }

    #[test]
    fn gdb_stop_observation_reads_bounded_regular_json() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("stop.json");
        fs::write(&path, br#"{"bounded":true}"#).unwrap();
        let (value, digest) = read_stop_observation(&path).unwrap();
        assert_eq!(value, json!({"bounded":true}));
        assert_eq!(digest, hex::encode(Sha256::digest(br#"{"bounded":true}"#)));
        #[cfg(unix)]
        {
            let alias = root.path().join("alias.json");
            std::os::unix::fs::symlink(&path, &alias).unwrap();
            assert!(read_stop_observation(&alias).is_err());
            use std::os::unix::ffi::OsStrExt;
            let fifo = root.path().join("fifo");
            let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            assert!(read_stop_observation(&fifo).is_err());
        }
        assert!(read_stop_observation(root.path()).is_err());
        fs::write(&path, vec![b' '; 4097]).unwrap();
        assert!(read_stop_observation(&path).is_err());
        fs::write(&path, b"invalid json").unwrap();
        assert!(read_stop_observation(&path).is_err());
    }
    #[test]
    fn gdb_capture_accepts_explicit_source_and_variable() {
        let parsed = CaptureConfig::parse(&serde_json::to_vec(&config()).unwrap()).unwrap();
        assert_eq!(parsed.elf, "linux_compat_guest");
        assert_eq!(parsed.variables, ["error"]);
        assert_eq!(parsed.input_sha256.len(), 64);
    }
    #[test]
    fn gdb_capture_accepts_canonical_display_elf_without_opening_arbitrary_targets() {
        let mut value = config();
        value["elf"] = json!("displayos");
        value["source_file"] = json!("libraryOS/displayos/src/boot/init.rs");
        value["line"] = json!(636);
        value["variables"] = json!([]);
        let parsed = CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(parsed.elf, "displayos");
        assert!(!parsed.stack_pcs_only);
        for name in [
            "displayos.elf",
            "./displayos",
            "displayos/other",
            "arbitrary",
        ] {
            value["elf"] = json!(name);
            assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        }
    }
    #[test]
    fn gdb_capture_rejects_commands_paths_and_expressions() {
        for (field, bad) in [
            ("source_file", "../a.rs"),
            ("source_file", "aarch64.rs"),
            ("source_file", "kernel/src/../a.rs"),
            ("source_file", "/kernel/src/a.rs"),
            ("source_file", "a.rs\ncontinue"),
            ("elf", "../../secret"),
            ("elf", "kagiroi_kernel;run"),
        ] {
            let mut value = config();
            value[field] = json!(bad);
            assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        }
        for bad in [
            "--show-all-children",
            "error\nscript x",
            "*pointer",
            "invoke()",
            "x..y",
            "1value",
        ] {
            let mut value = config();
            value["variables"] = json!([bad]);
            assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        }
        let mut value = config();
        value["command"] = json!("script arbitrary");
        assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    #[test]
    fn gdb_capture_rejects_empty_location_and_oversized_input() {
        let mut value = config();
        value["line"] = json!(0);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        assert!(CaptureConfig::parse(&vec![b' '; 4097]).is_err());
    }

    #[test]
    fn gdb_capture_extra_registers_are_bounded_unique_cpu_registers() {
        let mut value = config();
        value["extra_registers"] = json!(["x9", "x20", "x21", "x22"]);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_ok());
        for bad in [
            json!(["x9", "x9"]),
            json!(["x0"]),
            json!(["sp"]),
            json!(["x31"]),
            json!(["x09"]),
            json!(["x9;continue"]),
            json!(["x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10"]),
        ] {
            value["extra_registers"] = bad;
            assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        }
    }

    #[test]
    fn gdb_capture_hash_matches_known_digest_and_rejects_expired_budget() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"abc").unwrap();
        assert_eq!(
            hash(file.path()).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let expired = Instant::now() - Duration::from_secs(1);
        assert!(hash_before_deadline(file.path(), Some(expired)).is_err());
        file.as_file().set_len(0).unwrap();
        assert!(hash_before_deadline(file.path(), Some(expired)).is_err());
    }

    #[test]
    fn gdb_capture_instruction_address_requires_exact_elf_binding() {
        let mut value = config();
        value["instruction_address"] = json!(0x251094);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        value["expected_elf_sha256"] = json!("1".repeat(64));
        assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_ok());
        value["instruction_address"] = json!(0x251095);
        assert!(CaptureConfig::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn gdb_capture_rejects_missing_register_wrong_pc_and_promoted_stop() {
        let original = json!({"role":"diagnostic_fallback", "stop_reason":"breakpoint", "cpu_thread_id":1,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "registers":{"pc":"0x0000000000251094","sp":"0x0000000000df5ba0","x0":"0xfffffffffffffff0","x1":"0x00000000004c4b40","x30":"0x0000000000250ebc"}});
        validate_stop_observation(&original, Some(0x251094), None, REGISTERS).unwrap();
        let expanded = &["pc", "sp", "x0", "x1", "x30", "x9"];
        assert!(validate_stop_observation(&original, None, None, expanded).is_err());
        let mut extra = original.clone();
        extra["registers"]["x9"] = json!("0x0000000000000001");
        validate_stop_observation(&extra, None, None, expanded).unwrap();
        assert!(validate_stop_observation(&extra, None, None, REGISTERS).is_err());
        assert!(validate_stop_observation(&original, Some(0x251098), None, REGISTERS).is_err());
        let mut missing = original.clone();
        missing["registers"].as_object_mut().unwrap().remove("x0");
        assert!(validate_stop_observation(&missing, None, None, REGISTERS).is_err());
        for key in ["acceptance_eligible", "release_proof", "direct_merge"] {
            let mut promoted = original.clone();
            promoted[key] = json!(true);
            assert!(validate_stop_observation(&promoted, None, None, REGISTERS).is_err());
        }
        let mut numeric = original;
        numeric["registers"]["x0"] = json!(u64::MAX - 15);
        assert!(validate_stop_observation(&numeric, None, None, REGISTERS).is_err());
    }

    #[test]
    fn gdb_capture_rejects_same_basename_and_relocated_source_line() {
        let path = Path::new("/workspace/kernel/src/sched/arch/aarch64.rs");
        let expected = Some((path, 2308));
        let original = json!({"role":"diagnostic_fallback", "stop_reason":"breakpoint", "cpu_thread_id":1,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "source_file":path,"source_line":2308,
            "registers":{"pc":"0x0000000040200000","sp":"0x0000000064359930","x0":"0x0000000000000000","x1":"0x0000000000000000","x30":"0x0000000040200000"}});
        validate_stop_observation(&original, None, expected, REGISTERS).unwrap();
        for (field, bad) in [
            (
                "source_file",
                json!("/workspace/kernel/src/memory/arch/aarch64.rs"),
            ),
            ("source_file", json!("aarch64.rs")),
            ("source_file", json!(null)),
            ("source_line", json!(2526)),
            ("source_line", json!(null)),
        ] {
            let mut changed = original.clone();
            changed[field] = bad;
            assert_eq!(
                validate_stop_observation(&changed, None, expected, REGISTERS)
                    .unwrap_err()
                    .to_string(),
                "GDB_CAPTURE_WRONG_SOURCE_LOCATION"
            );
        }
    }
}
