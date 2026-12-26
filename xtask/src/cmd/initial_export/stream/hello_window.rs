//! Fixed, token-free embedded process observation. This is neither surface-capture stream
//! closure nor a DiagnosticsOS hotload apply/restore receipt.
use super::*;
use crate::cmd::observe::failure::{
    REFUSALS_FILE, REFUSALS_SHA256,
    refusal::{Row, Site},
    trailing_rows,
};
use abi::klog2::KlogHelloWorldProcessObservedV1;
use abi::proof::TraceId128;

const COMMAND: &str = "spawn observe";
const INPUT: &[u8] = b"route 0\nspawn observe\n";
const GREETING: &[u8] = b"Hello from Kagiroi User Space!\n";
const MAX_CHUNKS: usize = 1024;
/// The process IPC app, observed through the same window (#101 PR 1B).
const PROC_IPC_COMMAND: &str = "spawn ipc";
const PROC_IPC_INPUT: &[u8] = b"route 0\nspawn ipc\n";
const PROC_IPC_REPLY: &[u8] = b"pong";
/// The app notifies its parent once.
const PROC_IPC_NOTIFICATIONS: u32 = 1;
/// The app is launched this many times in one boot: the second launch starts
/// after the first has been retired, with a request and a capability of its own.
const PROC_IPC_LAUNCHES: usize = 2;
/// The repeated run, for an order of events that only some launches meet.
const PROC_IPC_REPEATED_LAUNCHES: usize = 12;
/// The exit status is not there a second time (`-ENOENT`).
const PROC_IPC_SECOND_REAP: i32 = -(abi::errno::ENOENT as i32);

impl InitialExportHelloMode {
    fn maximum_chunks(self) -> usize {
        if self == Self::SelfHostS3 {
            8 * MAX_CHUNKS
        } else if matches!(self, Self::SelfHostS2bBuild(_)) {
            2 * MAX_CHUNKS
        } else {
            MAX_CHUNKS
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitialExportHelloMode {
    Greeting,
    ArchiveExec,
    SelfHostS0,
    SelfHostM0b,
    SelfHostS1a,
    SelfHostS1b,
    SelfHostS2a,
    SelfHostS3,
    CodegenDiagnostic,
    SelfHostS2bBuild(bool),
    ServiceTrial,
    /// `proc_ipc_demo`: its parent registers a request, the app answers it in
    /// their shared page and notifies the parent.
    ProcIpc,
    /// The same, launched many more times in the one boot.
    ProcIpcRepeated,
    ProcIpcOverlap,
    /// A private-mount Linux process keeps a counted record under `/home`.
    /// With `interrupted`, the VM is paused at a write of that process and
    /// the window ends once the command was dispatched.
    HomePersist {
        interrupted: bool,
    },
}

impl InitialExportHelloMode {
    const fn is_proc_ipc(self) -> bool {
        matches!(
            self,
            Self::ProcIpc | Self::ProcIpcRepeated | Self::ProcIpcOverlap
        )
    }
    /// How many launches the mode's window covers.
    const fn proc_ipc_launches(self) -> usize {
        match self {
            Self::ProcIpc | Self::ProcIpcOverlap => PROC_IPC_LAUNCHES,
            Self::ProcIpcRepeated => PROC_IPC_REPEATED_LAUNCHES,
            _ => 0,
        }
    }
    const fn command(self) -> &'static str {
        if self.is_proc_ipc() {
            PROC_IPC_COMMAND
        } else {
            COMMAND
        }
    }
    const fn input(self) -> &'static [u8] {
        if self.is_proc_ipc() {
            PROC_IPC_INPUT
        } else {
            INPUT
        }
    }
    pub(crate) const fn probe_elf(self) -> Option<&'static str> {
        use crate::cmd::kex::hello_probe;
        match self {
            Self::ArchiveExec => Some(hello_probe::ARCHIVE),
            Self::SelfHostM0b => Some(hello_probe::M0B),
            Self::SelfHostS1a => Some(hello_probe::S1A),
            Self::SelfHostS1b => Some(hello_probe::S1B),
            Self::SelfHostS2a => Some(hello_probe::S2A),
            Self::SelfHostS2bBuild(false) => Some(hello_probe::S2B),
            Self::SelfHostS2bBuild(true) => Some(hello_probe::S2B_CANDIDATE),
            Self::SelfHostS3 | Self::CodegenDiagnostic => Some(hello_probe::S3),
            _ => None,
        }
    }
    /// The embedded image the mode's command launches.
    pub(crate) const fn image_name(self) -> &'static str {
        if self.is_proc_ipc() {
            "proc_ipc_demo.kex"
        } else if let Some(elf) = self.probe_elf() {
            elf
        } else {
            "hello_world.kex"
        }
    }
}

#[test]
fn fixed_linux_probes_have_separate_pinned_elf_identities() {
    use InitialExportHelloMode::*;
    assert_eq!(SelfHostM0b.image_name(), "hello_world.self_host_m0b.elf");
    assert_eq!(ArchiveExec.image_name(), "hello_world.archive_exec.elf");
    use crate::cmd::kex::hello_probe::selected;
    let mut images = std::collections::BTreeSet::new();
    for (mode, feature) in [
        (SelfHostS1a, "self-host-s1a-probe"),
        (SelfHostS1b, "self-host-s1b-probe"),
        (SelfHostS2a, "self-host-s2a-probe"),
        (SelfHostS2bBuild(false), "self-host-s2b-probe"),
        (SelfHostS2bBuild(true), "self-host-s2b-candidate-probe"),
        (SelfHostS3, "self-host-s3-probe"),
    ] {
        assert_eq!(selected(feature), Some(mode.image_name()));
        assert!(images.insert(mode.image_name()));
    }
    assert_eq!(CodegenDiagnostic.image_name(), SelfHostS3.image_name());
    assert!(selected("self-host-s3-probe,other").is_none());
    assert!(selected("linux-child-stdio").is_none());
    assert!(Greeting.probe_elf().is_none());
    assert_eq!(Greeting.image_name(), "hello_world.kex");
    assert_eq!(ProcIpc.image_name(), "proc_ipc_demo.kex");
}

pub(crate) fn initial_export_hello_expected_operation(
    image: Digest256,
    mode: InitialExportHelloMode,
) -> serde_json::Value {
    let mut operation = json!({
        "command": mode.command(), "command_hash": initial_export_shell_command_hash(mode.command()),
        "producer_id": ActorId::DisplayOS as u32,
        "image_digest": format!("sha256:{}", hex::encode(image.0)),
        "expected_exit_status": 0,
        "chunk_seq_start": 0, "maximum_chunks": mode.maximum_chunks(),
        "window": "descriptor_to_hello_observation_ack",
    });
    if mode == InitialExportHelloMode::ServiceTrial {
        operation["service_trial"] =
            json!({"service":"diagnosticsos","operation":"consume_two_proc_stat_frames"});
    } else if mode == InitialExportHelloMode::SelfHostS0 {
        operation["self_host_s0"] = json!({
            "stdout_format": "kagiroi.self_host_s0.linux_aarch64.v1",
            "pid_matches_spawned_child": true,
            "anonymous_page_bytes": 4096,
            "mmap_status": 0,
            "zero_filled": true,
            "read_back": true,
            "munmap_status": 0,
            "zero_length_mmap_status": -22,
        });
    } else if mode == InitialExportHelloMode::ArchiveExec {
        operation["archive_exec"] = json!({
            "format": "kagiroi.archive_exec_probe.v1",
            "loader": "/lib/ld-linux-aarch64.so.1",
            "raw_archive_status": -abi::errno::EPERM,
            "exec": "/bin/bash",
            "child_exit_status": 23,
            "child_output_hex": hex::encode(ArchiveExecObservation::MARKER),
            "refused_calls": ArchiveExecObservation::REFUSED,
        });
    } else if mode == InitialExportHelloMode::SelfHostM0b {
        operation["self_host_m0b"] = json!({"format":"kagiroi.self_host_m0b.v1",
            "workspace":"/tmp/k237-m0b","source_hex":hex::encode(b"237-m0b!"),
            "child_elf":"/bin/bash","child_exit":23,"child_stdout_hex":hex::encode(b"/tmp/k237-m0b\n")});
    } else if let InitialExportHelloMode::HomePersist { interrupted } = mode {
        operation["home_persist"] = json!({"format":"kagiroi.home_persist_probe.v1",
            "record":"/home/k-home-probe/record",
            "record_bytes":crate::storage::desktop_home::PROBE_RECORD_BYTES,
            "route_registration_by_subject":-(abi::errno::EPERM as i32),
            "rename_to_other_mount":-18, "vm_paused_at_write":interrupted});
    } else if mode == InitialExportHelloMode::SelfHostS1a {
        operation["self_host_s1a"] = json!({"driver":"/opt/kagiroi/self-host-s1a.py",
            "compiler_host":"aarch64-unknown-linux-gnu","format":"kagiroi.self_host_s1a.v1",
            "cargo_offline":true,"cargo_locked":true,"jobs":1});
    } else if mode == InitialExportHelloMode::SelfHostS1b {
        operation["self_host_s1b"] = json!({
            "driver": "/opt/kagiroi/self-host-s1b.py",
            "format": "kagiroi.self_host_s1b.v1",
            "compiler_host": "aarch64-unknown-linux-gnu",
            "target": "aarch64-unknown-none",
            "build_script": "apps/hello_world/build.rs",
            "dependency_build_script": "generic-array@0.14.7",
            "linker_script": "apps/hello_world/linker.ld",
            "cargo_offline": true,
            "cargo_locked": true,
            "jobs": 1,
            "workspace": "/tmp/k237-s1b",
            "workspace_bytes": abi::linux_workspace::BUILD_HELPER_WORKSPACE_BYTES,
            "persistent_workspace": false,
        });
    } else if mode == InitialExportHelloMode::CodegenDiagnostic {
        operation["codegen_diagnostic"] = json!({"package":"kagiroi_guest_image_pack",
            "binary":"kagiroi_guest_codegen","compiler_host":"aarch64-unknown-linux-gnu",
            "cold":true,"offline":true,"locked":true,"supported_jobs":[1,2],"generated_files":7});
    } else if mode == InitialExportHelloMode::SelfHostS3 {
        operation["self_host_s3"] = json!({"driver":"/opt/kagiroi/s3_guest.py",
            "target":"aarch64-unknown-none","cargo_offline":true,"cargo_locked":true,"jobs":1,
            "image":"uefi-aarch64.bin","workspace_bytes":abi::linux_workspace::DISK_WORKSPACE_BYTES});
    } else if let InitialExportHelloMode::SelfHostS2bBuild(candidate) = mode {
        operation["self_host_s2b_build"] = json!({"driver":"/opt/kagiroi/s2b_guest.py",
            "package":"diagnosticsos","variant":if candidate {"candidate"} else {"baseline"},"target":"aarch64-unknown-none","cargo_offline":true,
            "cargo_locked":true,"jobs":1,"workspace_bytes":abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES,
            "persistent_workspace":false,"service_activation_observed":false});
    } else if mode == InitialExportHelloMode::SelfHostS2a {
        operation["self_host_s2a"] = json!({"driver":"/opt/kagiroi/s2a_guest.py",
            "package":"hello_world","target":"aarch64-unknown-none","cargo_offline":true,
            "cargo_locked":true,"jobs":1,"workspace_bytes":abi::linux_workspace::MAX_TEMP_WORKSPACE_BYTES,
            "kernel_heap_bytes":160 * 1024 * 1024, "persistent_workspace":false,"execution":"same_guest_execve"});
    } else if mode.is_proc_ipc() {
        if mode == InitialExportHelloMode::ProcIpcOverlap {
            operation["overlap"] = json!({"input":"two immediate spawn ipc commands, followed by one after the first completion","expected_initial_policy_denials":1,"expected_successful_exits":2});
        }
        operation["proc_ipc"] = json!({
            "child_output": {
                "format": "kagiroi.proc_ipc.child_output.v1",
                "notification": "recorded_by_kernel",
                "lines": 2,
                "same_trace_tag_on_both_lines": true,
            },
            "parent": {
                "request_tag": "the_tag_the_child_printed",
                "notifications_counted_by_kernel": PROC_IPC_NOTIFICATIONS,
                "replies_adopted": 1,
                "reply_hex": hex::encode(PROC_IPC_REPLY),
            },
            "exit_status_taken_twice": [0, PROC_IPC_SECOND_REAP],
            "launches": mode.proc_ipc_launches(),
            "each_launch_has_its_own_pid_and_request": true,
        });
    } else {
        operation["expected_output_hex"] = json!(hex::encode(GREETING));
    }
    operation
}

/// What the process IPC app wrote. It always exits 0, so its two lines are
/// what says whether the Kernel recorded its notification, and for which
/// request (the trace tag is the low half of the request token).
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
struct ProcIpcChildObservation {
    notification_recorded: bool,
    trace_tag: u32,
}

impl ProcIpcChildObservation {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let (signal, first) = lines.next()?.rsplit_once(" trace=0x")?;
        let (done, second) = lines.next()?.rsplit_once(" trace=0x")?;
        if lines.next().is_some()
            || done != "[PROC][IPC] demo ok"
            || first != second
            || first.len() != 8
            || !first
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let notification_recorded = match signal {
            "[PROC][IPC] doorbell signals=1 pending=0 tokens=0" => true,
            "[PROC][IPC] doorbell signals=0 pending=0 tokens=0" => false,
            _ => return None,
        };
        let trace_tag = u32::from_str_radix(first, 16)
            .ok()
            .filter(|tag| *tag != 0)?;
        Some(Self {
            notification_recorded,
            trace_tag,
        })
    }
}

mod m0b;
mod s1a;
mod s1b;
mod s2a;
mod service_output;
use m0b::M0bObservation;

/// The three app-effect edges of one process IPC launch: the parent's two
/// (written by DisplayOS from OrchestratorOS's report) and the requester's
/// own second take of the exit status. Each may be written once.
#[derive(Default)]
struct ProcIpcEdges {
    parent: Option<abi::klog2::KlogAppEffectEdge>,
    reply: Option<abi::klog2::KlogAppEffectEdge>,
    reap: Option<abi::klog2::KlogAppEffectEdge>,
}

impl ProcIpcEdges {
    fn observe(&mut self, payload: &[u8]) -> Result<()> {
        use orchestratoros::proc_ipc_observation as observation;
        let Ok(bytes) = <&[u8; 24]>::try_from(payload) else {
            return Ok(());
        };
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let edge = abi::klog2::KlogAppEffectEdge {
            line_seq: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            effect_code: word(8),
            status_code: word(12),
            target_entity_id: word(16),
            flags: word(20),
        };
        let slot = match edge.effect_code {
            observation::EFFECT_PARENT => &mut self.parent,
            observation::EFFECT_REPLY => &mut self.reply,
            observation::EFFECT_REAP => &mut self.reap,
            observation::EFFECT_INVALID => bail!("INITIAL_EXPORT_PROC_IPC_PARENT_REPORT_INVALID"),
            _ => return Ok(()),
        };
        if slot.replace(edge).is_some() {
            bail!("INITIAL_EXPORT_PROC_IPC_EDGE_DUPLICATED");
        }
        Ok(())
    }

    /// The launch as one record, once every part of it has arrived, and
    /// whether it is the expected exchange for `observed`.
    fn conclude(
        &self,
        observed: &KlogHelloWorldProcessObservedV1,
        child: Option<&ProcIpcChildObservation>,
    ) -> Option<(bool, serde_json::Value)> {
        let (parent, reply, reap) = (self.parent?, self.reply?, self.reap?);
        let shown = (reply.status_code as usize).min(8);
        let head = &reply.line_seq.to_le_bytes()[..shown];
        let (first, second) = (reap.flags as i32, reap.status_code as i32);
        let same_launch = [parent, reply, reap]
            .iter()
            .all(|edge| edge.target_entity_id == observed.pid)
            && parent.line_seq == observed.spawn_req_seq
            && reap.line_seq == observed.spawn_req_seq;
        let passed = same_launch
            && child.is_some_and(|child| child.trace_tag == reply.flags)
            && parent.status_code == PROC_IPC_NOTIFICATIONS
            && parent.flags == 1
            && reply.status_code as usize == PROC_IPC_REPLY.len()
            && head == PROC_IPC_REPLY
            && first == observed.exit_status
            && second == PROC_IPC_SECOND_REAP;
        Some((
            passed,
            json!({
                "same_launch": same_launch,
                "request_tag": format!("{:#010x}", reply.flags),
                "notifications_counted_by_kernel": parent.status_code,
                "replies_adopted": parent.flags,
                "reply_bytes": reply.status_code,
                "reply_head_hex": hex::encode(head),
                "exit_status_taken_twice": [first, second],
            }),
        ))
    }
}

/// One state of the record as the home probe read it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct HomeRecordSeen {
    pub(crate) status: i32,
    pub(crate) counter: u32,
    pub(crate) length: i32,
    pub(crate) intact: bool,
    pub(crate) digest: String,
}

/// The frame `apps/hello_world/src/home_persist.rs` writes on every boot.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct HomePersistObservation {
    pub(crate) pid: u32,
    pub(crate) attach: i32,
    pub(crate) route_registration: i32,
    pub(crate) rename_to_other_mount: i32,
    pub(crate) found: HomeRecordSeen,
    pub(crate) stored: HomeRecordSeen,
    pub(crate) written_counter: u32,
    /// mkdir, open, write, fsync, close, rename, open directory, fsync, close.
    pub(crate) steps: [i32; 9],
}

impl HomePersistObservation {
    pub(crate) const NOT_RUN: i32 = i32::MAX;

    fn parse(bytes: &[u8]) -> Option<Self> {
        let (magic, rest) = bytes.split_at_checked(8)?;
        if magic != b"KGHOMEP\x01" || rest.len() != 112 {
            return None;
        }
        let word = |at: usize| i32::from_le_bytes(rest[at..at + 4].try_into().unwrap());
        let seen = |at: usize| HomeRecordSeen {
            status: word(at),
            counter: word(at + 4) as u32,
            length: word(at + 8),
            intact: word(at + 12) == 1,
            digest: format!(
                "{:016x}",
                u64::from_le_bytes(rest[at + 16..at + 24].try_into().unwrap())
            ),
        };
        if rest[104..].iter().any(|byte| *byte != 0) {
            return None;
        }
        Some(Self {
            pid: word(0) as u32,
            attach: word(4),
            route_registration: word(8),
            rename_to_other_mount: word(12),
            found: seen(16),
            stored: seen(40),
            written_counter: word(64) as u32,
            steps: core::array::from_fn(|index| word(68 + 4 * index)),
        })
    }

    /// What every boot must show, whatever the disk held. The sequence over
    /// several boots is judged by `storage::desktop_home::evaluate`.
    fn passes(&self, expected_pid: u32) -> bool {
        self.pid == expected_pid
            && self.attach == 0
            && self.route_registration == -(abi::errno::EPERM as i32)
            && matches!(self.rename_to_other_mount, -18 | Self::NOT_RUN)
    }
}

#[derive(Debug, serde::Serialize)]
struct SelfHostS0Observation {
    pid: u32,
    mmap_status: i32,
    access_checks: i32,
    munmap_status: i32,
    zero_length_mmap_status: i32,
}

impl SelfHostS0Observation {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let (magic, rest) = bytes.split_at_checked(8)?;
        let (fields, trailing) = rest.as_chunks::<4>();
        let [pid, mmap, access, munmap, rejected] = fields else {
            return None;
        };
        if magic != b"K237S0\x01\0" || !trailing.is_empty() {
            return None;
        }
        Some(Self {
            pid: u32::from_le_bytes(*pid),
            mmap_status: i32::from_le_bytes(*mmap),
            access_checks: i32::from_le_bytes(*access),
            munmap_status: i32::from_le_bytes(*munmap),
            zero_length_mmap_status: i32::from_le_bytes(*rejected),
        })
    }

    fn passes(&self, expected_pid: u32) -> bool {
        self.pid == expected_pid
            && (
                self.mmap_status,
                self.access_checks,
                self.munmap_status,
                self.zero_length_mmap_status,
            ) == (0, 3, 0, -22)
    }
}

#[derive(Debug, serde::Serialize)]
struct ArchiveExecObservation {
    pid: u32,
    raw_archive_status: i32,
    elf_read_bytes: i32,
    loader_close_status: i32,
    magic: [u8; 4],
    child_steps: [i32; 7],
    child_output: [u8; 32],
    namespace: [i32; 24],
    /// The rows the refused calls left (`refusal::Row`), as they were read.
    refusals_hex: String,
}

pub(crate) fn archive_exec_observation(
    value: &abi::klog2::KlogHelloWorldProcessObservedV1,
) -> Option<serde_json::Value> {
    let output = value
        .output
        .get(..usize::try_from(value.output_len).ok()?)?;
    let observed = ArchiveExecObservation::parse(output)?;
    (value.exit_status == 0 && observed.passes(value.pid)).then(|| json!(observed))
}

impl ArchiveExecObservation {
    const MARKER: &[u8] = b"KG-ARCHIVE-EXEC";
    /// Call, errno and the stage that refused it.
    const REFUSED: [(u32, u16, u16); 2] = [
        (67, 14, Site::WorkspaceAdmission as u16),
        (221, 8, Site::ExecRead as u16),
    ];

    /// One other process wrote exactly the calls that had to be refused.
    fn refused(&self) -> bool {
        let bytes = hex::decode(&self.refusals_hex).unwrap_or_default();
        let (rows, rest) = bytes.as_chunks();
        let rows: Vec<Row> = rows.iter().flat_map(Row::decode).collect();
        let calls = rows
            .iter()
            .map(|row| (row.call, row.errno, row.refusal.site));
        rest.is_empty()
            && calls.eq(Self::REFUSED)
            && rows.iter().zip(1..).all(|(row, request)| {
                (row.image, row.process) == (rows[0].image, rows[0].process)
                    && (row.request, row.refusal.errno) == (request, row.errno)
                    && row.process != self.pid
                    && abi::proc::is_dynamic_pid_v1(row.process)
            })
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let refusals_hex = hex::encode(bytes.get(184..).unwrap_or_default());
        let bytes: &[u8; 184] = bytes.first_chunk()?;
        if &bytes[..8] != b"KGEXE03\0" {
            return None;
        }
        let word = |index: usize| {
            let offset = 8 + 4 * index;
            i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
        };
        Some(Self {
            pid: word(0) as u32,
            raw_archive_status: word(1),
            elf_read_bytes: word(2),
            loader_close_status: word(3),
            magic: bytes[24..28].try_into().ok()?,
            child_steps: core::array::from_fn(|index| word(5 + index)),
            child_output: bytes[56..88].try_into().ok()?,
            namespace: core::array::from_fn(|index| word(20 + index)),
            refusals_hex,
        })
    }

    fn passes(&self, expected_pid: u32) -> bool {
        let [
            pipe,
            child,
            close_writer,
            reaped,
            wait_status,
            output_len,
            close_reader,
        ] = self.child_steps;
        let [
            set_gid,
            set_uid,
            unshare,
            uid,
            alias,
            gid,
            groups,
            readonly,
            remaining @ ..,
        ] = self.namespace;
        let descriptors = [uid, alias, gid, groups, readonly];
        self.pid == expected_pid
            && abi::proc::is_dynamic_pid_v1(self.pid)
            && (set_gid, set_uid, unshare) == (0, 0, 0)
            && descriptors
                .iter()
                .enumerate()
                .all(|(pos, &fd)| fd >= 3 && !descriptors[..pos].contains(&fd))
            && remaining == [-22, -9, 1, 0, 0, -13, 1, 9, 1, -22, 5, 1, 9, 1, 2, 1]
            && self.raw_archive_status == -(abi::errno::EPERM as i32)
            && self.elf_read_bytes == 4
            && self.loader_close_status == 0
            && self.magic == *b"\x7fELF"
            && (pipe, close_writer, close_reader) == (0, 0, 0)
            && child > 0
            && (child as u32) != self.pid
            && child == reaped
            && wait_status == 23 << 8
            && output_len as usize == Self::MARKER.len()
            && self.child_output.starts_with(Self::MARKER)
            && self.child_output[Self::MARKER.len()..]
                .iter()
                .all(|b| *b == 0)
            && self.refused()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn archive_exec_observation_binds_the_parent_and_the_consumed_child() {
        let mut bytes = [0u8; 312];
        bytes[..8].copy_from_slice(b"KGEXE03\0");
        for (slot, word) in bytes[8..56].chunks_exact_mut(4).zip([
            4105i32,
            -(abi::errno::EPERM as i32),
            4,
            0,
            i32::from_le_bytes(*b"\x7fELF"),
            0,
            4106,
            0,
            4106,
            23 << 8,
            super::ArchiveExecObservation::MARKER.len() as i32,
            0,
        ]) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        for ((request, (call, errno, site)), slot) in (1..)
            .zip(super::ArchiveExecObservation::REFUSED)
            .zip(bytes[184..].chunks_exact_mut(64))
        {
            let row = super::Row {
                image: 9,
                process: 4107,
                thread: 4107,
                request,
                call,
                errno,
                refusal: crate::cmd::observe::failure::refusal::Refusal {
                    site,
                    errno,
                    ..Default::default()
                },
                ..Default::default()
            };
            slot.copy_from_slice(&row.encode());
        }
        for (slot, word) in bytes[88..184].chunks_exact_mut(4).zip([
            0i32, 0, 0, 3, 4, 5, 6, 7, -22, -9, 1, 0, 0, -13, 1, 9, 1, -22, 5, 1, 9, 1, 2, 1,
        ]) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        let marker = super::ArchiveExecObservation::MARKER;
        bytes[56..56 + marker.len()].copy_from_slice(marker);
        let observe = |data: &[u8]| super::ArchiveExecObservation::parse(data).unwrap();
        assert!(observe(&bytes).passes(4105));
        assert!(!observe(&bytes).passes(4107));
        for offset in [12, 24, 44, 56, 87, 100, 140, 183, 200, 311] {
            let mut bad = bytes;
            bad[offset] ^= 1;
            assert!(!observe(&bad).passes(4105), "{offset}");
        }
        assert!(!observe(&bytes[..248]).passes(4105));
        assert!(super::ArchiveExecObservation::parse(&bytes[..183]).is_none());
    }
    use super::*;
    use abi::klog2::{KlogProducerKind, KlogShellCommandEdge, KlogWaylandEdge};
    use abi::proof::Correlation128;
    use libos_common::trace::klog2::{
        KlogAlignedBuffer, KlogRing, hello_world_observation_digest_v1,
    };

    fn chunks(
        command: bool,
        duplicate: bool,
        wrong_header: bool,
        exit: i32,
        invalidated: bool,
    ) -> Vec<Vec<u8>> {
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut frozen = [0; 4096 * 8];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            4096,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            0,
            0,
            0,
            &KlogWaylandEdge::default(),
        )
        .unwrap();
        let first = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        let first = ring
            .frozen_chunk_bytes(first.slot_index as usize)
            .unwrap()
            .to_vec();
        if command {
            ring.emit_pod(
                KlogEventId::ShellCommandParsed as u32,
                ActorId::DisplayOS as u32,
                0,
                0,
                0,
                &KlogShellCommandEdge {
                    command_hash: initial_export_shell_command_hash(COMMAND),
                    command_len: COMMAND.len() as u32,
                    token_count: 2,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let mut value = KlogHelloWorldProcessObservedV1 {
            spawn_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            spawn_req_seq: 4,
            pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 7,
            image_digest: Digest256([3; 32]),
            exit_status: exit,
            output_len: GREETING.len() as u32,
            ..Default::default()
        };
        value.output[..GREETING.len()].copy_from_slice(GREETING);
        value.output_digest = hello_world_observation_digest_v1(&value).unwrap();
        if invalidated {
            ring.emit_pod_v2(
                KlogEventId::HelloWorldProcessInvalidated as u32,
                ActorId::DisplayOS as u32,
                0,
                Correlation128::from_u128(u128::from(value.spawn_trace_id)),
                7,
                &abi::klog2::KlogAppEffectEdge {
                    line_seq: 7,
                    effect_code: 1,
                    status_code: 2,
                    target_entity_id: 0,
                    flags: 1,
                },
            )
            .unwrap();
        }
        for _ in 0..if invalidated {
            0
        } else if duplicate {
            2
        } else {
            1
        } {
            ring.emit_pod_v2(
                KlogEventId::HelloWorldProcessObserved as u32,
                ActorId::DisplayOS as u32,
                if wrong_header { 1 } else { value.pid },
                Correlation128::from_u128(u128::from(value.spawn_trace_id)),
                value.spawn_req_seq,
                &value,
            )
            .unwrap();
        }
        let second = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
        vec![
            first,
            ring.frozen_chunk_bytes(second.slot_index as usize)
                .unwrap()
                .to_vec(),
        ]
    }
    fn ack(window: &mut HelloWindow, seq: u64, cursor: u64) -> Result<bool> {
        let mut status = ArtifactStreamControlPageV1 {
            header: Default::default(),
            static_body: Default::default(),
            dynamic_body: Default::default(),
            slots: [abi::klog2::ArtifactStreamControlPageSlotV1::ZERO; 8],
            reserved: [0; 3008],
        };
        status.header.publication_seq = (seq + 1) * 2;
        status.dynamic_body.last_host_commit_seq = seq + 1;
        window.observe_ack(
            &ArtifactAckV1 {
                stream_id: TraceId128([7; 16]),
                producer_id: ActorId::DisplayOS as u32,
                chunk_seq: seq,
                host_commit_seq: seq + 1,
                ..Default::default()
            },
            seq,
            (seq + 1) * 96,
            cursor,
            &status,
        )
    }
    fn window() -> HelloWindow {
        let mut window =
            HelloWindow::new(Digest256([3; 32]), InitialExportHelloMode::Greeting).unwrap();
        window.set_stream(TraceId128([7; 16]));
        window
    }
    #[test]
    fn hello_observation_requires_durable_ready_then_command_then_terminal_ack() {
        let chunks = chunks(true, false, false, 0, false);
        let mut window = window();
        window.observe_chunk(&chunks[0], 0).unwrap();
        assert!(window.command_to_send().is_none());
        assert!(!ack(&mut window, 0, 96).unwrap());
        assert_eq!(window.command_to_send(), Some(INPUT));
        assert!(window.command_to_send().is_none());
        window.observe_chunk(&chunks[1], 1).unwrap();
        assert_eq!(window.chunk_count(), 1);
        assert!(ack(&mut window, 1, 96).is_err());
        assert!(ack(&mut window, 1, 192).unwrap());
        assert!(ack(&mut window, 1, 288).is_err());
        let report = window.report(&ArtifactStreamDescriptorV1::default(), json!({}));
        assert_eq!(report["acceptance_eligible"], false);
        assert_eq!(report["stream_completed"], false);
        assert_eq!(report["observation"]["output_hex"], hex::encode(GREETING));
    }

    #[test]
    fn hello_invalidation_is_terminal_failure_without_waiting_for_timeout() {
        let chunks = chunks(true, false, false, 0, true);
        let mut window = window();
        window.observe_chunk(&chunks[0], 0).unwrap();
        ack(&mut window, 0, 96).unwrap();
        window.command_to_send();
        assert_eq!(
            window.observe_chunk(&chunks[1], 1).unwrap_err().to_string(),
            "INITIAL_EXPORT_HELLO_PROCESS_INVALIDATED"
        );
        let failure = window.diagnostic();
        assert_eq!(failure["invalidated"]["spawn_req_seq"], 7);
        assert_eq!(failure["invalidated"]["spawn_status"], 2);
        assert_eq!(failure["invalidated"]["spawn_reason"], 1);
        assert!(!failure["observation_received"].as_bool().unwrap());
    }

    #[test]
    fn hello_observation_rejects_proof_promotion_and_wrong_producer() {
        let chunks = chunks(true, false, false, 0, false);
        let event = crate::cmd::klog2::parse_single_runtime_chunk_events(&chunks[1])
            .unwrap()
            .into_iter()
            .find(|e| e.event_id == KlogEventId::HelloWorldProcessObserved as u32)
            .unwrap();
        assert!(crate::cmd::klog2::hello_world_observation_from_event(&event).is_ok());
        for field in 0..4 {
            let mut invalid = event.clone();
            match field {
                0 => invalid.event_class = "proof".into(),
                1 => invalid.producer_id += 1,
                2 => invalid.actor_id += 1,
                _ => invalid.payload_version += 1,
            }
            assert!(crate::cmd::klog2::hello_world_observation_from_event(&invalid).is_err());
        }
    }
    #[test]
    fn hello_observation_rejects_missing_command_duplicate_wrong_identity_exit_and_sequence() {
        for (command, duplicate, header, exit) in [
            (false, false, false, 0),
            (true, true, false, 0),
            (true, false, true, 0),
            (true, false, false, 1),
        ] {
            let chunks = chunks(command, duplicate, header, exit, false);
            let mut window = window();
            window.observe_chunk(&chunks[0], 0).unwrap();
            ack(&mut window, 0, 96).unwrap();
            window.command_to_send();
            assert!(window.observe_chunk(&chunks[1], 1).is_err());
        }
        let chunks = chunks(true, false, false, 0, false);
        let mut window = window();
        assert!(window.observe_chunk(&chunks[0], 1).is_err());
        window.observe_chunk(&chunks[0], 0).unwrap();
        ack(&mut window, 0, 96).unwrap();
        window.command_to_send();
        window.image = Digest256([4; 32]);
        assert!(window.observe_chunk(&chunks[1], 1).is_err());
    }

    /// One process IPC launch as DisplayOS records it: the command, the
    /// parent's two edges, the second take of the exit status, the app's own
    /// record. `late` writes the parent's report after the app's record.
    #[derive(Clone, Copy)]
    struct IpcLaunch {
        pid: u32,
        seq: u64,
        tag: u32,
        signals: u32,
        adopted: u32,
        second_reap: i32,
        late: bool,
        twice: bool,
    }
    impl IpcLaunch {
        const fn passing(pid: u32, seq: u64, tag: u32) -> Self {
            Self {
                pid: (1 << abi::proc::PID_INDEX_BITS_V1) | pid,
                seq,
                tag,
                signals: 1,
                adopted: 1,
                second_reap: PROC_IPC_SECOND_REAP,
                late: false,
                twice: false,
            }
        }
    }
    fn ipc_chunks(launches: &[IpcLaunch]) -> Vec<Vec<u8>> {
        ipc_test_chunks(launches, None)
    }
    fn ipc_test_chunks(launches: &[IpcLaunch], denial: Option<(u64, u32, u32)>) -> Vec<Vec<u8>> {
        use orchestratoros::proc_ipc_observation as observation;
        let mut backing = KlogAlignedBuffer::<4096>::zeroed();
        let mut frozen = [0; 4096 * 8];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            backing.as_mut_slice(),
            &mut frozen,
            4096,
            ActorId::DisplayOS as u32,
            KlogProducerKind::DisplayOS,
            0,
        )
        .unwrap();
        ring.emit_pod(
            KlogEventId::ShellReady as u32,
            ActorId::DisplayOS as u32,
            0,
            0,
            0,
            &KlogWaylandEdge::default(),
        )
        .unwrap();
        let mut frozen_chunks = Vec::new();
        let mut freeze = |ring: &mut KlogRing| {
            let chunk = ring.freeze_current_chunk_for_artifact_snapshot().unwrap();
            frozen_chunks.push(
                ring.frozen_chunk_bytes(chunk.slot_index as usize)
                    .unwrap()
                    .to_vec(),
            );
            // The host has the bytes: the slot is free for a later chunk, as
            // it is when the guest's stream is acknowledged.
            assert!(
                ring.ack_consumer_cursor(libos_common::trace::klog2::KlogConsumerAck {
                    chunk_seq: chunk.chunk_seq,
                    committed_offset: chunk.committed_offset,
                })
            );
        };
        freeze(&mut ring);
        for (index, launch) in launches.iter().enumerate() {
            let emit_command = |ring: &mut KlogRing| {
                ring.emit_pod(
                    KlogEventId::ShellCommandParsed as u32,
                    ActorId::DisplayOS as u32,
                    0,
                    0,
                    0,
                    &KlogShellCommandEdge {
                        command_hash: initial_export_shell_command_hash(PROC_IPC_COMMAND),
                        command_len: PROC_IPC_COMMAND.len() as u32,
                        token_count: 2,
                        ..Default::default()
                    },
                )
                .unwrap()
            };
            emit_command(&mut ring);
            if index == 0
                && let Some((seq, status, reason)) = denial
            {
                emit_command(&mut ring);
                ring.emit_pod_v2(
                    KlogEventId::HelloWorldProcessInvalidated as u32,
                    ActorId::DisplayOS as u32,
                    0,
                    Correlation128::from_u128(u128::from(
                        abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | seq,
                    )),
                    seq,
                    &abi::klog2::KlogAppEffectEdge {
                        line_seq: seq,
                        effect_code: 1,
                        status_code: status,
                        target_entity_id: 0,
                        flags: reason,
                    },
                )
                .unwrap();
            }
            let mut parent = observation::ParentObservationV1::new(
                abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | launch.seq,
                launch.seq,
                launch.pid,
                launch.tag,
            );
            parent.signals = launch.signals;
            parent.adopted = launch.adopted;
            if launch.adopted == 1 {
                parent.reply_len = PROC_IPC_REPLY.len() as u32;
                parent.reply[..PROC_IPC_REPLY.len()].copy_from_slice(PROC_IPC_REPLY);
            }
            let output = format!(
                "[PROC][IPC] doorbell signals=1 pending=0 tokens=0 trace=0x{0:08x}\n[PROC][IPC] demo ok trace=0x{0:08x}\n",
                launch.tag
            );
            let mut value = KlogHelloWorldProcessObservedV1 {
                spawn_trace_id: parent.spawn_trace,
                spawn_req_seq: launch.seq,
                pid: launch.pid,
                image_digest: Digest256([3; 32]),
                exit_status: 0,
                output_len: output.len() as u32,
                ..Default::default()
            };
            value.output[..output.len()].copy_from_slice(output.as_bytes());
            value.output_digest = hello_world_observation_digest_v1(&value).unwrap();
            let mut edges = parent.edges().to_vec();
            if launch.twice {
                edges.push(edges[0]);
            }
            let effect = |ring: &mut KlogRing, edge: &abi::klog2::KlogAppEffectEdge| {
                ring.emit_pod(
                    KlogEventId::AppEffectObserved as u32,
                    ActorId::DisplayOS as u32,
                    0,
                    0,
                    0,
                    edge,
                )
                .unwrap();
            };
            if !launch.late {
                edges.iter().for_each(|edge| effect(&mut ring, edge));
            }
            effect(
                &mut ring,
                &observation::reap_edge(launch.seq, launch.pid, 0, launch.second_reap),
            );
            ring.emit_pod_v2(
                KlogEventId::HelloWorldProcessObserved as u32,
                ActorId::DisplayOS as u32,
                value.pid,
                Correlation128::from_u128(u128::from(value.spawn_trace_id)),
                value.spawn_req_seq,
                &value,
            )
            .unwrap();
            if launch.late {
                edges.iter().for_each(|edge| effect(&mut ring, edge));
            }
            freeze(&mut ring);
        }
        frozen_chunks
    }
    #[test]
    fn overlap_requires_the_second_request_to_be_refused_and_a_subsequent_request_to_finish() {
        let two = [
            IpcLaunch::passing(7, 4, 0x4587),
            IpcLaunch::passing(8, 6, 0x5588),
        ];
        let check = |seq, status, reason| -> Result<bool> {
            let mut window =
                HelloWindow::new(Digest256([3; 32]), InitialExportHelloMode::ProcIpcOverlap)?;
            window.set_stream(TraceId128([7; 16]));
            let chunks = ipc_test_chunks(&two, Some((seq, status, reason)));
            let mut done = false;
            for (i, chunk) in chunks.iter().enumerate() {
                window.observe_chunk(chunk, i as u64)?;
                done = ack(&mut window, i as u64, (i as u64 + 1) * 96)?;
                if i + 1 < chunks.len() {
                    let commands = window.command_to_send().unwrap();
                    assert_eq!(
                        commands.iter().filter(|b| **b == b'\n').count(),
                        if i == 0 { 3 } else { 2 }
                    );
                }
            }
            Ok(done)
        };
        assert!(
            check(
                5,
                abi::spawn::SPAWN_RESP_STATUS_DENIED,
                abi::spawn::SPAWN_REASON_POLICY_DENY
            )
            .unwrap()
        );
        assert!(
            check(
                4,
                abi::spawn::SPAWN_RESP_STATUS_DENIED,
                abi::spawn::SPAWN_REASON_POLICY_DENY
            )
            .is_err()
        );
        assert!(
            check(
                7,
                abi::spawn::SPAWN_RESP_STATUS_DENIED,
                abi::spawn::SPAWN_REASON_POLICY_DENY
            )
            .is_err()
        );
        assert!(
            check(
                5,
                abi::spawn::SPAWN_RESP_STATUS_ERROR,
                abi::spawn::SPAWN_REASON_INTERNAL
            )
            .is_err()
        );
    }

    /// Feeds the launches one chunk at a time, as the capture does: a command
    /// is sent only when the previous launch has been judged and acknowledged.
    fn run_ipc(launches: &[IpcLaunch]) -> Result<(bool, HelloWindow)> {
        let chunks = ipc_chunks(launches);
        let mut window =
            HelloWindow::new(Digest256([3; 32]), InitialExportHelloMode::ProcIpc).unwrap();
        window.set_stream(TraceId128([7; 16]));
        window.observe_chunk(&chunks[0], 0)?;
        let mut done = ack(&mut window, 0, 96)?;
        for (index, chunk) in chunks.iter().enumerate().skip(1) {
            anyhow::ensure!(!done, "the window ended before every launch");
            anyhow::ensure!(window.command_to_send() == Some(PROC_IPC_INPUT));
            anyhow::ensure!(window.command_to_send().is_none());
            window.observe_chunk(chunk, index as u64)?;
            done = ack(&mut window, index as u64, (index as u64 + 1) * 96)?;
        }
        Ok((done, window))
    }

    #[test]
    fn process_ipc_passes_only_when_every_launch_is_adopted_once_and_reaped_once() {
        let first = IpcLaunch::passing(7, 4, 0x0000_4587);
        let second = IpcLaunch::passing(8, 5, 0x0000_5588);
        let (done, window) = run_ipc(&[first, second]).unwrap();
        assert!(done);
        let report = window.report(&ArtifactStreamDescriptorV1::default(), json!({}));
        assert_eq!(
            report["schema"],
            "kagiroi.initial_export.proc_ipc_window_diagnostic.v1"
        );
        assert_eq!(report["acceptance_eligible"], false);
        let launches = report["proc_ipc_launches"].as_array().unwrap();
        assert_eq!(launches.len(), PROC_IPC_LAUNCHES);
        assert_eq!(launches[1]["parent"]["replies_adopted"], 1);
        assert_eq!(launches[1]["parent"]["reply_head_hex"], hex::encode("pong"));
        assert_eq!(
            launches[1]["parent"]["exit_status_taken_twice"],
            json!([0, -2])
        );
        assert_eq!(launches[0]["parent"]["request_tag"], "0x00004587");
        // No capability is part of the record.
        assert!(!report.to_string().contains("mac"));

        // One launch is not the whole window.
        let (done, window) = run_ipc(&[first]).unwrap();
        assert!(!done);
        assert_eq!(window.diagnostic()["proc_ipc_launches_passed"], 1);
        // The parent's report may arrive after the app's own record.
        let late = IpcLaunch {
            late: true,
            ..second
        };
        assert!(run_ipc(&[first, late]).unwrap().0);
    }

    #[test]
    fn the_repeated_process_ipc_window_ends_only_after_every_launch() {
        let launches: Vec<_> = (0..PROC_IPC_REPEATED_LAUNCHES as u32)
            .map(|at| IpcLaunch::passing(7 + at, 4 + u64::from(at), 0x4587 + at))
            .collect();
        let chunks = ipc_chunks(&launches);
        let mut window =
            HelloWindow::new(Digest256([3; 32]), InitialExportHelloMode::ProcIpcRepeated).unwrap();
        window.set_stream(TraceId128([7; 16]));
        window.observe_chunk(&chunks[0], 0).unwrap();
        let mut done = ack(&mut window, 0, 96).unwrap();
        for (index, chunk) in chunks.iter().enumerate().skip(1) {
            assert!(!done, "ended after {} launches", index - 1);
            assert_eq!(window.command_to_send(), Some(PROC_IPC_INPUT));
            window.observe_chunk(chunk, index as u64).unwrap();
            done = ack(&mut window, index as u64, (index as u64 + 1) * 96).unwrap();
        }
        assert!(done);
        assert_eq!(window.name(), "proc-ipc-repeated");
        assert_eq!(
            InitialExportHelloMode::ProcIpcRepeated.image_name(),
            InitialExportHelloMode::ProcIpc.image_name()
        );
        let report = window.report(&ArtifactStreamDescriptorV1::default(), json!({}));
        assert_eq!(
            report["proc_ipc_launches"].as_array().unwrap().len(),
            PROC_IPC_REPEATED_LAUNCHES
        );
        assert_eq!(
            report["expected_operation"]["proc_ipc"]["launches"],
            PROC_IPC_REPEATED_LAUNCHES
        );
    }

    #[test]
    fn process_ipc_rejects_a_launch_the_parent_did_not_adopt_exactly_once() {
        let first = IpcLaunch::passing(7, 4, 0x0000_4587);
        let second = IpcLaunch::passing(8, 5, 0x0000_5588);
        for bad in [
            IpcLaunch {
                adopted: 0,
                ..second
            },
            IpcLaunch {
                signals: 0,
                ..second
            },
            IpcLaunch {
                signals: 2,
                ..second
            },
            IpcLaunch {
                second_reap: 0,
                ..second
            },
            IpcLaunch {
                second_reap: -(abi::errno::EAGAIN as i32),
                ..second
            },
            // The same process, or the same request, is not a second launch.
            IpcLaunch {
                pid: first.pid,
                ..second
            },
            IpcLaunch {
                tag: first.tag,
                ..second
            },
        ] {
            let error = run_ipc(&[first, bad]).err().unwrap().to_string();
            assert_eq!(error, "INITIAL_EXPORT_PROC_IPC_PARENT_MISMATCH");
        }
        let twice = IpcLaunch {
            twice: true,
            ..second
        };
        assert_eq!(
            run_ipc(&[first, twice]).err().unwrap().to_string(),
            "INITIAL_EXPORT_PROC_IPC_EDGE_DUPLICATED"
        );
    }

    #[test]
    fn process_ipc_child_output_is_two_lines_with_one_trace_tag() {
        let parse = |text: &str| ProcIpcChildObservation::parse(text.as_bytes());
        let ok = "[PROC][IPC] doorbell signals=1 pending=0 tokens=0 trace=0x0000b587\n[PROC][IPC] demo ok trace=0x0000b587\n";
        assert_eq!(
            parse(ok),
            Some(ProcIpcChildObservation {
                notification_recorded: true,
                trace_tag: 0xb587
            })
        );
        let refused = ok.replace("signals=1", "signals=0");
        assert!(!parse(&refused).unwrap().notification_recorded);
        for bad in [
            ok.replace("demo ok trace=0x0000b587", "demo ok trace=0x0000b588"),
            ok.replace("0x0000b587", "0x00000000"),
            ok.replace("0x0000b587", "0xB587"),
            ok.replace("signals=1", "signals=2"),
            format!("{ok}extra\n"),
            ok.trim_end().to_string(),
        ] {
            assert_eq!(parse(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn home_persist_frame_requires_the_child_its_mount_and_both_refusals() {
        let mut frame = Vec::from(*b"KGHOMEP\x01");
        let not_run = HomePersistObservation::NOT_RUN;
        let words: [i32; 26] = [
            4103,
            0,
            -1,
            -18, // pid, attach, route registration, rename across mounts
            -2,
            0,
            not_run,
            0,
            0,
            0, // found: absent
            0,
            1,
            9000,
            1,
            0x1234_5678,
            0x0abc_def0, // stored: counter 1, intact
            1,           // written counter
            0,
            3,
            9000,
            0,
            0,
            0,
            3,
            0,
            0, // steps
        ];
        for word in words {
            frame.extend_from_slice(&word.to_le_bytes());
        }
        frame.extend_from_slice(&[0; 8]);
        let decoded = HomePersistObservation::parse(&frame).unwrap();
        assert!(decoded.passes(4103));
        assert!(!decoded.passes(4104));
        assert_eq!(decoded.found.status, -2);
        assert_eq!(
            (
                decoded.stored.counter,
                decoded.stored.length,
                decoded.stored.intact
            ),
            (1, 9000, true)
        );
        assert_eq!(decoded.stored.digest, "0abcdef012345678");
        assert_eq!(decoded.steps, [0, 3, 9000, 0, 0, 0, 3, 0, 0]);
        // A subject that could publish a route, or a rename that crossed
        // mounts, fails whatever else the frame says.
        for (at, value) in [(16usize, 0i32), (20, 0), (12, -1)] {
            let mut altered = frame.clone();
            altered[at..at + 4].copy_from_slice(&value.to_le_bytes());
            assert!(
                !HomePersistObservation::parse(&altered)
                    .unwrap()
                    .passes(4103)
            );
        }
        assert!(HomePersistObservation::parse(&frame[..frame.len() - 1]).is_none());
        let mut tail = frame.clone();
        *tail.last_mut().unwrap() = 1;
        assert!(HomePersistObservation::parse(&tail).is_none());
        frame[7] = 2;
        assert!(HomePersistObservation::parse(&frame).is_none());
    }

    #[test]
    fn self_host_s0_requires_both_probe_results_and_the_observed_child() {
        let mut output = b"K237S0\x01\0".to_vec();
        for result in [4103_i32, 0, 3, 0, -22] {
            output.extend_from_slice(&result.to_le_bytes());
        }
        let observation = SelfHostS0Observation::parse(&output).unwrap();
        assert!(observation.passes(4103));
        assert!(!observation.passes(4104));
        output[24..28].copy_from_slice(&0_i32.to_le_bytes());
        assert!(!SelfHostS0Observation::parse(&output).unwrap().passes(4103));
        output.push(0);
        assert!(SelfHostS0Observation::parse(&output).is_none());
        assert!(SelfHostS0Observation::parse(GREETING).is_none());
    }
}

pub(super) struct HelloWindow {
    last_event_seq: u64,
    image: Digest256,
    stream: Option<TraceId128>,
    shell_ready: bool,
    sent: bool,
    parsed: bool,
    observed: Option<KlogHelloWorldProcessObservedV1>,
    mode: InitialExportHelloMode,
    probe_result: Option<serde_json::Value>,
    service_output: service_output::ServiceOutput,
    telemetry: Vec<(u64, u32, u32)>,
    pub(super) output_dir: Option<std::path::PathBuf>,
    refusals_sha256: Option<String>,
    proc_ipc_edges: ProcIpcEdges,
    proc_ipc_child: Option<ProcIpcChildObservation>,
    /// The parent's side of the launch judged last.
    proc_ipc_parent: Option<serde_json::Value>,
    /// The launches that passed, in order, and their (PID, request tag).
    proc_ipc_launches: Vec<serde_json::Value>,
    proc_ipc_seen: Vec<(u32, u32)>,
    overlap_parsed: u8,
    overlap_denial: Option<serde_json::Value>,
    invalidated: Option<serde_json::Value>,
    chunks: Vec<serde_json::Value>,
    hashes: Vec<String>,
    hasher: Sha256,
    bytes: u64,
    cursor: u64,
    publication: u64,
}
impl HelloWindow {
    pub(super) fn new(image: Digest256, mode: InitialExportHelloMode) -> Result<Self> {
        if image.is_zero() {
            bail!("INITIAL_EXPORT_HELLO_IMAGE_MISSING");
        }
        Ok(Self {
            last_event_seq: 0,
            image,
            stream: None,
            shell_ready: false,
            sent: false,
            parsed: false,
            observed: None,
            mode,
            probe_result: None,
            service_output: Default::default(),
            telemetry: Vec::new(),
            output_dir: None,
            refusals_sha256: None,
            proc_ipc_edges: ProcIpcEdges::default(),
            proc_ipc_child: None,
            proc_ipc_parent: None,
            proc_ipc_launches: Vec::new(),
            proc_ipc_seen: Vec::new(),
            overlap_parsed: 0,
            overlap_denial: None,
            invalidated: None,
            chunks: Vec::new(),
            hashes: Vec::new(),
            hasher: Sha256::new(),
            bytes: 0,
            cursor: 0,
            publication: 0,
        })
    }
}
impl InitialExportOperationWindow for HelloWindow {
    fn name(&self) -> &'static str {
        match self.mode {
            InitialExportHelloMode::Greeting => "hello",
            InitialExportHelloMode::ArchiveExec => "archive-exec",
            InitialExportHelloMode::ServiceTrial => "diagnostics-service-trial",
            InitialExportHelloMode::SelfHostS0 => "self-host-s0",
            InitialExportHelloMode::SelfHostM0b => "self-host-m0b",
            InitialExportHelloMode::SelfHostS1a => "self-host-s1a",
            InitialExportHelloMode::SelfHostS1b => "self-host-s1b",
            InitialExportHelloMode::SelfHostS2a => "self-host-s2a",
            InitialExportHelloMode::SelfHostS3 => "self-host-s3",
            InitialExportHelloMode::CodegenDiagnostic => "self-host-codegen",
            InitialExportHelloMode::SelfHostS2bBuild(_) => "self-host-s2b-build",
            InitialExportHelloMode::ProcIpc => "proc-ipc",
            InitialExportHelloMode::ProcIpcRepeated => "proc-ipc-repeated",
            InitialExportHelloMode::ProcIpcOverlap => "proc-ipc-overlap",
            InitialExportHelloMode::HomePersist { .. } => "home-persist",
        }
    }
    fn set_stream(&mut self, stream: TraceId128) {
        self.stream = Some(stream);
    }
    fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    fn observe_chunk(&mut self, bytes: &[u8], seq: u64) -> Result<()> {
        if self.stream.is_none()
            || seq != self.hashes.len() as u64
            || self.hashes.len() >= self.mode.maximum_chunks()
        {
            bail!("INITIAL_EXPORT_HELLO_SEQUENCE_INVALID");
        }
        let events = crate::cmd::klog2::parse_single_runtime_chunk_events(bytes)?;
        let last_event_seq =
            crate::cmd::klog2::validate_runtime_chunk_event_sequence(&events, self.last_event_seq)?;
        for event in events {
            if event.producer_id != ActorId::DisplayOS as u32
                || event.actor_id != ActorId::DisplayOS as u32
                || event.chunk_seq != seq
            {
                bail!("INITIAL_EXPORT_HELLO_PRODUCER_INVALID");
            }
            match event.event_id {
                id if id == KlogEventId::ShellReady as u32 => {
                    if event.event_class != "proof" {
                        bail!("INITIAL_EXPORT_HELLO_SHELL_CLASS_INVALID");
                    }
                    self.shell_ready = true;
                }
                id if id == KlogEventId::ShellCommandParsed as u32 => {
                    if event.event_class != "proof"
                        || event.payload_version != 1
                        || event.payload.len() != 24
                    {
                        bail!("INITIAL_EXPORT_HELLO_COMMAND_INVALID");
                    }
                    if u64::from_le_bytes(event.payload[8..16].try_into()?)
                        == initial_export_shell_command_hash(self.mode.command())
                    {
                        let second_of_pair = self.mode == InitialExportHelloMode::ProcIpcOverlap
                            && self.overlap_parsed == 1
                            && self.observed.is_none()
                            && self.proc_ipc_launches.is_empty();
                        if !self.sent
                            || (self.parsed && !second_of_pair)
                            || u32::from_le_bytes(event.payload[16..20].try_into()?) as usize
                                != self.mode.command().len()
                            || u16::from_le_bytes(event.payload[20..22].try_into()?) != 2
                        {
                            bail!("INITIAL_EXPORT_HELLO_COMMAND_CAUSALITY_INVALID");
                        }
                        self.parsed = true;
                        if self.mode == InitialExportHelloMode::ProcIpcOverlap {
                            self.overlap_parsed += 1;
                            anyhow::ensure!(
                                self.overlap_parsed <= 3,
                                "PROC_IPC_OVERLAP_EXTRA_COMMAND"
                            );
                        }
                    }
                }
                id if id == KlogEventId::HelloWorldProcessInvalidated as u32 => {
                    if !self.parsed {
                        bail!("INITIAL_EXPORT_HELLO_INVALIDATION_CAUSALITY_INVALID");
                    }
                    let record = crate::cmd::klog2::hello_world_invalidation_from_event(&event)?;
                    if self.mode == InitialExportHelloMode::ProcIpcOverlap
                        && self.overlap_parsed == 2
                        && self.overlap_denial.is_none()
                        && self.proc_ipc_launches.is_empty()
                        && record["pid"] == 0
                        && record["spawn_req_seq"].as_u64().is_some_and(|seq| seq != 0)
                        && record["spawn_status"] == abi::spawn::SPAWN_RESP_STATUS_DENIED
                        && record["spawn_reason"] == abi::spawn::SPAWN_REASON_POLICY_DENY
                    {
                        self.overlap_denial = Some(record);
                        continue;
                    }
                    self.invalidated = Some(record);
                    bail!("INITIAL_EXPORT_HELLO_PROCESS_INVALIDATED");
                }
                id if id == KlogEventId::SelfHostServiceTelemetry as u32
                    && self.mode == InitialExportHelloMode::ServiceTrial =>
                {
                    let sample = crate::cmd::klog2::service_trial_telemetry(&event)?;
                    if sample.1 > 1 && self.telemetry.len() < 2 {
                        anyhow::ensure!(
                            self.telemetry.last().is_none_or(|prev| prev.0 < sample.0),
                            "SERVICE_TRIAL_SEQUENCE_INVALID"
                        );
                        self.telemetry.push(sample);
                    }
                }
                id if id == KlogEventId::SelfHostServiceOutput as u32 => {
                    if !matches!(self.mode, InitialExportHelloMode::SelfHostS2bBuild(_))
                        || !self.parsed
                        || self.observed.is_some()
                    {
                        bail!("SELF_HOST_OUTPUT_UNEXPECTED");
                    }
                    let (owner, offset, data) =
                        crate::cmd::klog2::self_host_service_fragment(&event)?;
                    self.service_output.push(owner, offset, data)?;
                }
                id if id == KlogEventId::HelloWorldProcessObserved as u32 => {
                    if !self.parsed || self.observed.is_some() {
                        bail!("INITIAL_EXPORT_HELLO_OBSERVATION_CAUSALITY_INVALID");
                    }
                    let value = crate::cmd::klog2::hello_world_observation_from_event(&event)?;
                    let output = &value.output[..value.output_len as usize];
                    // Kept whatever the judgement below is: a failed run is
                    // when these rows are read.
                    let rows = trailing_rows(output);
                    if !rows.is_empty()
                        && let Some(dir) = &self.output_dir
                    {
                        super::persist_immutable(dir, &dir.join(REFUSALS_FILE), rows)?;
                        self.refusals_sha256 = Some(hex::encode(Sha256::digest(rows)));
                    }
                    if self.mode == InitialExportHelloMode::SelfHostS0 {
                        let decoded = SelfHostS0Observation::parse(output);
                        let passes = decoded.as_ref().is_some_and(|v| v.passes(value.pid));
                        self.probe_result = Some(json!({
                            "spawned_pid": value.pid,
                            "exit_status": value.exit_status,
                            "output_hex": hex::encode(output),
                            "decoded": decoded,
                        }));
                        if value.image_digest != self.image || value.exit_status != 0 || !passes {
                            bail!("INITIAL_EXPORT_SELF_HOST_S0_BEHAVIOR_MISMATCH");
                        }
                    } else if self.mode == InitialExportHelloMode::ArchiveExec {
                        let decoded = ArchiveExecObservation::parse(output);
                        let passes = decoded.as_ref().is_some_and(|v| v.passes(value.pid));
                        self.probe_result = Some(json!({
                            "spawned_pid": value.pid,
                            "exit_status": value.exit_status,
                            "decoded": decoded,
                        }));
                        if value.image_digest != self.image || value.exit_status != 0 || !passes {
                            bail!(
                                "INITIAL_EXPORT_ARCHIVE_EXEC_BEHAVIOR_MISMATCH: observed={}",
                                self.probe_result.as_ref().expect("observed fixed probe"),
                            );
                        }
                    } else if self.mode == InitialExportHelloMode::SelfHostM0b {
                        let decoded = M0bObservation::parse(output);
                        let passes = decoded.as_ref().is_some_and(|v| v.passes(value.pid));
                        self.probe_result = Some(
                            json!({"spawned_pid":value.pid, "exit_status":value.exit_status,
                            "output_hex":hex::encode(output), "decoded":decoded}),
                        );
                        if value.image_digest != self.image || value.exit_status != 0 || !passes {
                            bail!("INITIAL_EXPORT_SELF_HOST_M0B_BEHAVIOR_MISMATCH");
                        }
                    } else if matches!(self.mode, InitialExportHelloMode::HomePersist { .. }) {
                        let decoded = HomePersistObservation::parse(output);
                        let passes = decoded.as_ref().is_some_and(|v| v.passes(value.pid));
                        self.probe_result = Some(
                            json!({"spawned_pid":value.pid, "exit_status":value.exit_status,
                            "output_hex":hex::encode(output), "decoded":decoded}),
                        );
                        if value.image_digest != self.image
                            || value.exit_status != 0
                            || !passes
                            || self.mode
                                == (InitialExportHelloMode::HomePersist { interrupted: true })
                        {
                            bail!("INITIAL_EXPORT_HOME_PERSIST_BEHAVIOR_MISMATCH");
                        }
                    } else if self.mode == InitialExportHelloMode::SelfHostS1a {
                        let decoded = s1a::decode_child(output, value.pid);
                        let passed = decoded.as_ref().is_some_and(|(passed, _)| *passed);
                        self.probe_result = Some(json!({"spawned_pid":value.pid,
                            "exit_status":value.exit_status,"output_hex":hex::encode(output),
                            "decoded":decoded.map(|(_,v)| v)}));
                        if value.image_digest != self.image || value.exit_status != 0 || !passed {
                            bail!("INITIAL_EXPORT_SELF_HOST_S1A_BEHAVIOR_MISMATCH");
                        }
                    } else if matches!(
                        self.mode,
                        InitialExportHelloMode::SelfHostS1b
                            | InitialExportHelloMode::SelfHostS3
                            | InitialExportHelloMode::CodegenDiagnostic
                            | InitialExportHelloMode::SelfHostS2a
                            | InitialExportHelloMode::SelfHostS2bBuild(_)
                    ) {
                        let decoded = if self.mode != InitialExportHelloMode::SelfHostS1b {
                            s2a::decode(output, value.pid, self.mode)
                        } else {
                            s1b::decode(output, value.pid)
                        };
                        let passed = decoded.as_ref().is_some_and(|(passed, _)| *passed);
                        self.probe_result = Some(json!({"spawned_pid": value.pid,
                            "exit_status": value.exit_status, "output_hex": hex::encode(output),
                            "decoded": decoded.map(|(_, value)| value)}));
                        if value.image_digest != self.image || value.exit_status != 0 || !passed {
                            bail!(
                                "INITIAL_EXPORT_SELF_HOST_BUILD_BEHAVIOR_MISMATCH: {:?}",
                                self.mode
                            );
                        }
                    } else if self.mode.is_proc_ipc() {
                        let decoded = ProcIpcChildObservation::parse(output);
                        let recorded = decoded.as_ref().is_some_and(|v| v.notification_recorded);
                        self.probe_result = Some(json!({"spawned_pid": value.pid,
                            "exit_status": value.exit_status, "output_hex": hex::encode(output),
                            "decoded": &decoded}));
                        if value.image_digest != self.image || value.exit_status != 0 || !recorded {
                            bail!("INITIAL_EXPORT_PROC_IPC_BEHAVIOR_MISMATCH");
                        }
                        self.proc_ipc_child = decoded;
                    } else if value.image_digest != self.image
                        || value.exit_status != 0
                        || output != GREETING
                    {
                        bail!("INITIAL_EXPORT_HELLO_BEHAVIOR_MISMATCH");
                    }
                    self.observed = Some(value);
                }
                id if id == KlogEventId::AppEffectObserved as u32 && self.mode.is_proc_ipc() => {
                    self.proc_ipc_edges.observe(&event.payload)?;
                }
                id if id == KlogEventId::TraceLoss as u32
                    || id == KlogEventId::ArtifactStreamInvalidated as u32 =>
                {
                    bail!("INITIAL_EXPORT_HELLO_LOSS_OR_INVALIDATION");
                }
                _ => {}
            }
        }
        // The parent's report and the app's own record arrive in either
        // order; the launch is judged once, when all of it is there.
        if self.proc_ipc_launches.len() < self.mode.proc_ipc_launches()
            && (self.mode != InitialExportHelloMode::ProcIpcOverlap
                || self.overlap_denial.is_some())
            && let Some(observed) = self.observed.as_ref()
            && let Some((passed, record)) = self
                .proc_ipc_edges
                .conclude(observed, self.proc_ipc_child.as_ref())
        {
            self.proc_ipc_parent = Some(record.clone());
            let identity = (
                observed.pid,
                self.proc_ipc_child
                    .as_ref()
                    .map_or(0, |child| child.trace_tag),
            );
            // A later launch is another process answering another request.
            if !passed
                || self
                    .proc_ipc_seen
                    .iter()
                    .any(|seen| seen.0 == identity.0 || seen.1 == identity.1)
            {
                bail!("INITIAL_EXPORT_PROC_IPC_PARENT_MISMATCH");
            }
            if self.mode == InitialExportHelloMode::ProcIpcOverlap {
                let denied = self
                    .overlap_denial
                    .as_ref()
                    .context("PROC_IPC_OVERLAP_NO_DENIAL")?;
                let seq = denied["spawn_req_seq"]
                    .as_u64()
                    .context("PROC_IPC_OVERLAP_DENIAL_SEQ")?;
                let trace = denied["spawn_trace_id"]
                    .as_u64()
                    .context("PROC_IPC_OVERLAP_DENIAL_TRACE")?;
                let first = self.proc_ipc_launches.is_empty();
                anyhow::ensure!(
                    trace != observed.spawn_trace_id
                        && ((first && observed.spawn_req_seq < seq && self.overlap_parsed == 2)
                            || (!first
                                && observed.spawn_req_seq > seq
                                && self.overlap_parsed == 3)),
                    "PROC_IPC_OVERLAP_REQUEST_ORDER"
                );
            }
            self.proc_ipc_seen.push(identity);
            self.proc_ipc_launches.push(json!({
                "pid": observed.pid,
                "pid_slot": observed.pid & ((1 << abi::proc::PID_INDEX_BITS_V1) - 1),
                "pid_generation": observed.pid >> abi::proc::PID_INDEX_BITS_V1,
                "spawn_req_seq": observed.spawn_req_seq,
                "spawn_trace_id": observed.spawn_trace_id,
                "exit_status": observed.exit_status,
                "output_hex": hex::encode(&observed.output[..observed.output_len as usize]),
                "child": self.proc_ipc_child,
                "parent": record,
            }));
            if self.proc_ipc_launches.len() < self.mode.proc_ipc_launches() {
                // The next launch: the same command once more, judged alone.
                self.sent = false;
                self.parsed = false;
                self.observed = None;
                self.proc_ipc_edges = ProcIpcEdges::default();
                self.proc_ipc_child = None;
            }
        }
        self.last_event_seq = last_event_seq;
        self.hashes
            .push(format!("sha256:{:x}", Sha256::digest(bytes)));
        self.hasher.update(bytes);
        self.bytes = self
            .bytes
            .checked_add(bytes.len() as u64)
            .context("INITIAL_EXPORT_HELLO_BYTES_OVERFLOW")?;
        Ok(())
    }
    fn observe_ack(
        &mut self,
        ack: &ArtifactAckV1,
        record_seq: u64,
        next: u64,
        published: u64,
        status: &ArtifactStreamControlPageV1,
    ) -> Result<bool> {
        if self.stream != Some(ack.stream_id)
            || ack.producer_id != ActorId::DisplayOS as u32
            || ack.chunk_seq != self.chunks.len() as u64
            || ack.host_commit_seq != self.chunks.len() as u64 + 1
            || self.hashes.len() != self.chunks.len() + 1
            || published <= self.cursor
            || status.header.publication_seq <= self.publication
            || status.dynamic_body.last_host_commit_seq != ack.host_commit_seq
        {
            bail!("INITIAL_EXPORT_HELLO_ACK_PROGRESS_INVALID");
        }
        self.chunks.push(json!({"record_seq": record_seq, "record_consumer_cursor": next,
            "chunk_seq": ack.chunk_seq, "payload_len": ack.committed_offset, "payload_digest": hex::encode(ack.payload_digest.0),
            "host_commit_seq": ack.host_commit_seq, "guest_ack_consumer_cursor": published, "status_publication_seq": status.header.publication_seq}));
        self.cursor = published;
        self.publication = status.header.publication_seq;
        if matches!(self.mode, InitialExportHelloMode::SelfHostS2bBuild(_))
            && let Some(observed) = &self.observed
        {
            let dir = self
                .output_dir
                .as_deref()
                .context("SELF_HOST_OUTPUT_ROOT_MISSING")?;
            let result = self
                .probe_result
                .as_mut()
                .context("SELF_HOST_OUTPUT_RESULT_MISSING")?;
            let elf = self.service_output.verify(
                (
                    observed.pid,
                    observed.spawn_trace_id,
                    observed.spawn_req_seq,
                ),
                &result["decoded"],
            )?;
            super::persist_immutable(dir, &dir.join("diagnosticsos.elf"), elf)?;
            result["verified_service_files"] = json!(["diagnosticsos.elf"]);
        }
        // The paused VM publishes nothing further: the dispatch that follows
        // this ACK is the last host action of an interrupted window.
        if self.mode == (InitialExportHelloMode::HomePersist { interrupted: true }) {
            return Ok(self.shell_ready && !self.sent);
        }
        Ok(self.observed.is_some()
            && (!self.mode.is_proc_ipc()
                || self.proc_ipc_launches.len() == self.mode.proc_ipc_launches()))
    }
    fn command_to_send(&mut self) -> Option<&[u8]> {
        if self.shell_ready
            && (self.mode != InitialExportHelloMode::ServiceTrial || self.telemetry.len() == 2)
            && !self.sent
            && !self.chunks.is_empty()
            && self.chunks.len() == self.hashes.len()
        {
            self.sent = true;
            if self.mode == InitialExportHelloMode::ProcIpcOverlap
                && self.proc_ipc_launches.is_empty()
            {
                Some(b"route 0\nspawn ipc\nspawn ipc\n")
            } else {
                Some(self.mode.input())
            }
        } else {
            None
        }
    }
    fn diagnostic(&self) -> serde_json::Value {
        let mut record = json!({"shell_ready": self.shell_ready, "command_sent": self.sent, "command_parsed": self.parsed,
            "observation_received": self.observed.is_some(), "invalidated": self.invalidated,
            "last_producer_event_seq": self.last_event_seq,
            REFUSALS_SHA256: self.refusals_sha256,
            "acknowledged_chunk_count": self.chunks.len(), "last_guest_ack_cursor": self.cursor});
        if self.mode == InitialExportHelloMode::SelfHostS0 {
            record["self_host_s0_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::ArchiveExec {
            record["archive_exec_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::ServiceTrial {
            record["service_telemetry"] = json!(self.telemetry.iter().map(|(seq,active,returned)|json!({"seq":seq,"active":active,"returned":returned})).collect::<Vec<_>>());
        } else if self.mode == InitialExportHelloMode::SelfHostM0b {
            record["self_host_m0b_result"] = json!(self.probe_result);
        } else if matches!(self.mode, InitialExportHelloMode::HomePersist { .. }) {
            record["home_persist_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::SelfHostS1a {
            record["self_host_s1a_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::SelfHostS1b {
            record["self_host_s1b_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::SelfHostS2a {
            record["self_host_s2a_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::SelfHostS3 {
            record["self_host_s3_result"] = json!(self.probe_result);
        } else if self.mode == InitialExportHelloMode::CodegenDiagnostic {
            record["codegen_diagnostic_result"] = json!(self.probe_result);
        } else if matches!(self.mode, InitialExportHelloMode::SelfHostS2bBuild(_)) {
            record["self_host_s2b_build_result"] = json!(self.probe_result);
        } else if self.mode.is_proc_ipc() {
            if self.mode == InitialExportHelloMode::ProcIpcOverlap {
                record["overlap_commands_parsed"] = json!(self.overlap_parsed);
                record["overlap_rejected_request"] = json!(&self.overlap_denial);
            }
            record["proc_ipc_child_result"] = json!(self.probe_result);
            record["proc_ipc_parent_result"] = json!(self.proc_ipc_parent);
            record["proc_ipc_launches_passed"] = json!(self.proc_ipc_launches.len());
            record["proc_ipc_edges_received"] = json!({
                "parent": self.proc_ipc_edges.parent.is_some(),
                "reply": self.proc_ipc_edges.reply.is_some(),
                "second_reap": self.proc_ipc_edges.reap.is_some(),
            });
        }
        record
    }
    fn report(
        &self,
        descriptor: &ArtifactStreamDescriptorV1,
        binding: serde_json::Value,
    ) -> serde_json::Value {
        let observed = self.observed.as_ref().map(|v| json!({"spawn_trace_id": v.spawn_trace_id, "spawn_req_seq": v.spawn_req_seq,
            "pid": v.pid, "exit_status": v.exit_status, "output_hex": hex::encode(&v.output[..v.output_len as usize]),
            "output_bytes": v.output_len, "image_digest": hex::encode(v.image_digest.0), "observation_digest": hex::encode(v.output_digest.0)}));
        let schema = if self.mode == InitialExportHelloMode::SelfHostS0 {
            "kagiroi.initial_export.self_host_s0_window_diagnostic.v1"
        } else if self.mode == InitialExportHelloMode::ArchiveExec {
            "kagiroi.initial_export.archive_exec_window.v1"
        } else if self.mode == InitialExportHelloMode::SelfHostM0b {
            "kagiroi.initial_export.self_host_m0b_window_diagnostic.v1"
        } else if matches!(self.mode, InitialExportHelloMode::HomePersist { .. }) {
            "kagiroi.initial_export.home_persist_window_diagnostic.v1"
        } else if self.mode == InitialExportHelloMode::SelfHostS1a {
            "kagiroi.initial_export.self_host_s1a_window_diagnostic.v1"
        } else if self.mode == InitialExportHelloMode::SelfHostS1b {
            "kagiroi.initial_export.self_host_s1b_window_diagnostic.v1"
        } else if self.mode == InitialExportHelloMode::SelfHostS2a {
            "kagiroi.initial_export.self_host_s2a_window_diagnostic.v1"
        } else if self.mode == InitialExportHelloMode::SelfHostS3 {
            "kagiroi.initial_export.self_host_s3_window_diagnostic.v1"
        } else if self.mode == InitialExportHelloMode::CodegenDiagnostic {
            "kagiroi.initial_export.codegen_window_diagnostic.v1"
        } else if matches!(self.mode, InitialExportHelloMode::SelfHostS2bBuild(_)) {
            "kagiroi.initial_export.self_host_s2b_build_window_diagnostic.v1"
        } else if self.mode.is_proc_ipc() {
            "kagiroi.initial_export.proc_ipc_window_diagnostic.v1"
        } else {
            "kagiroi.initial_export.hello_window_diagnostic.v1"
        };
        json!({"schema": schema, "role": "diagnostic_fallback",
            "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
            "window": "descriptor_to_hello_observation_ack", "stream_completed": false,
            "binding": binding, "expected_operation": initial_export_hello_expected_operation(self.image, self.mode),
            "stream_descriptor": {"stream_id": hex::encode(descriptor.stream_id.0), "producer_id": descriptor.producer_id,
                "descriptor_digest": format!("sha256:{}", hex::encode(descriptor.descriptor_digest.0))},
            "observation": observed, "proc_ipc_launches": self.proc_ipc_launches,
            "chunks": self.chunks, "raw_chunk_sha256": self.hashes,
            "payload_digest": format!("sha256:{:x}", self.hasher.clone().finalize()), "payload_bytes": self.bytes,
            "durable_chunk_count": self.chunks.len(), "milestones": self.diagnostic()})
    }
}
