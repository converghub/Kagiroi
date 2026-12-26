// ---- ProcessManager (spawn-based v0) ---------------------------------------

use kagiroi_compat_rt as lc_process_manager;

pub struct OrchestratorProcessManager {
    default_image: Mutex<Option<Vec<u8>>>,
}

impl OrchestratorProcessManager {
    pub const fn new() -> Self {
        Self {
            default_image: Mutex::new(None),
        }
    }

    fn fork_spawn(&self) -> Result<ProcessId> {
        let guard = self.default_image.lock();
        let Some(image) = guard.as_ref() else {
            return Err(Error::NotFound);
        };
        let payload = build_spawn_payload(image, &[])?;
        let pid = spawn_request_orchestrator(&payload, SPAWN_TIMEOUT_MS_DEFAULT)?;
        job_register(pid);
        Ok(ProcessId(pid))
    }

    pub fn set_default_image(&self, image: &[u8]) {
        let mut guard = self.default_image.lock();
        *guard = Some(image.to_vec());
    }
}

impl Default for OrchestratorProcessManager {
    fn default() -> Self {
        Self::new()
    }
}

static PROC_MANAGER: OrchestratorProcessManager = OrchestratorProcessManager::new();

pub fn set_default_fork_image(image: &[u8]) {
    PROC_MANAGER.set_default_image(image);
}

pub fn register_fork_hook() {
    lc_process_manager::set_fork_hook(Some(fork_hook));
}

fn fork_hook(flags: u64, child_stack: usize) -> Result<u32> {
    match fork_local_cow(flags, child_stack) {
        Ok(pid) => Ok(pid.0),
        Err(Error::NotFound) => {
            if flags == 0 && child_stack == 0 {
                PROC_MANAGER.fork_spawn().map(|pid| pid.0)
            } else {
                Err(Error::NotFound)
            }
        }
        Err(err) => Err(err),
    }
}

fn detect_image(program: &[u8]) -> (ImageKind, RuntimeId) {
    if program.len() >= 4 {
        let magic = u32::from_le_bytes([program[0], program[1], program[2], program[3]]);
        if magic == abi::spawn::KEX_MAGIC {
            return (ImageKind::KEX, RuntimeId::NATIVE);
        }
    }
    if program.len() >= 4
        && program[0] == 0x7F
        && program[1] == b'E'
        && program[2] == b'L'
        && program[3] == b'F'
    {
        return (ImageKind::ELF, RuntimeId::LINUX);
    }
    if program.len() >= 2 && program[0] == b'M' && program[1] == b'Z' {
        return (ImageKind::PE, RuntimeId::WINDOWS);
    }
    (ImageKind::KEX, RuntimeId::NATIVE)
}

fn validate_namespace_hint(
    namespace_hint: abi::namespace::NamespaceId,
) -> Result<abi::namespace::NamespaceId> {
    if namespace_hint.raw() == abi::namespace::NAMESPACE_ROOT || namespace_hint.is_unbound() {
        return Err(Error::PermissionDenied);
    }
    Ok(namespace_hint)
}

fn current_namespace_hint() -> Result<abi::namespace::NamespaceId> {
    let cfg = namespace(0)?;
    validate_namespace_hint(cfg.fs)
}

fn build_spawn_payload_with_namespace(
    program: &[u8],
    args: &[&str],
    namespace_hint: abi::namespace::NamespaceId,
) -> Result<Vec<u8>> {
    use sha2::Digest;

    let namespace_hint = validate_namespace_hint(namespace_hint)?;
    let (kind, runtime) = detect_image(program);
    let hash = sha2::Sha256::digest(program);
    let mut builder = SpawnRequestBuilder::new();
    builder
        .set_runtime(runtime)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(hash.as_slice())
        .set_namespace_hint(namespace_hint)
        .set_image(kind, program);
    for arg in args {
        builder.add_arg(arg);
    }
    builder.build().map_err(|_| Error::IOError)
}

fn build_spawn_payload(program: &[u8], args: &[&str]) -> Result<Vec<u8>> {
    let namespace_hint = current_namespace_hint()?;
    build_spawn_payload_with_namespace(program, args, namespace_hint)
}

fn signal_requires_kill(sig: SignalV1) -> bool {
    matches!(
        sig,
        SignalV1::Kill
            | SignalV1::Term
            | SignalV1::Int
            | SignalV1::Quit
            | SignalV1::Abort
            | SignalV1::Segv
            | SignalV1::Ill
            | SignalV1::Bus
            | SignalV1::Fpe
            | SignalV1::Pipe
    )
}

impl ProcessManager for OrchestratorProcessManager {
    fn create_process(&self, program: &[u8], args: &[&str]) -> Result<ProcessId> {
        let payload = build_spawn_payload(program, args)?;
        let pid = spawn_request_orchestrator(&payload, SPAWN_TIMEOUT_MS_DEFAULT)?;
        job_register(pid);
        Ok(ProcessId(pid))
    }

    fn exit_process(&self, status: i32) -> ! {
        lc_process_manager::sys_exit(status);
    }

    fn fork(&self) -> Result<ProcessId> {
        match fork_local_cow(0, 0) {
            Ok(pid) => Ok(pid),
            Err(Error::NotFound) => self.fork_spawn(),
            Err(err) => Err(err),
        }
    }

    fn exec(&self, program: &[u8], args: &[&str]) -> Result<()> {
        let payload = build_spawn_payload(program, args)?;
        let pid = spawn_request_orchestrator(&payload, SPAWN_TIMEOUT_MS_DEFAULT)?;
        job_register(pid);
        if let Ok(parent_pid) = ::kagiroi_rt::process::getpid() {
            let mut rec = abi::proc_event::ProcEventRecordV1::new(
                abi::proc_event::ProcEventKindV1::Exec,
                pid,
                0,
                0,
            );
            rec.aux = parent_pid as u64;
            let _ = libos_common::proc_event::emit_record(rec);
        }
        lc_process_manager::sys_exit(0);
    }

    fn clone_thread(&self, _entry: usize, _stack: usize) -> Result<ProcessId> {
        // v0: CLONE_VM 相当で共有 (entry は未対応)
        match fork_local_cow(CLONE_VM, _stack) {
            Ok(pid) => Ok(pid),
            Err(Error::NotFound) => self.fork_spawn(),
            Err(err) => Err(err),
        }
    }

    fn wait_pid(&self, pid: ProcessId, nohang: bool) -> Result<Option<i32>> {
        wait(pid.0, nohang)
    }

    fn kill(&self, pid: ProcessId) -> Result<()> {
        kill(pid.0)
    }

    fn setpgid(&self, pid: ProcessId, pgid: ProcessId) -> Result<()> {
        job_setpgid(pid.0, pgid.0)
    }

    fn setsid(&self) -> Result<ProcessId> {
        let pid = ::kagiroi_rt::process::getpid().unwrap_or(0);
        let sid = job_setsid(pid)?;
        Ok(ProcessId(sid))
    }

    fn getpgid(&self, pid: ProcessId) -> Result<ProcessId> {
        Ok(ProcessId(job_getpgid(pid.0)?))
    }

    fn signal(&self, pid: ProcessId, sig: SignalV1) -> Result<()> {
        let sender_pid = ::kagiroi_rt::process::getpid().unwrap_or(0);
        libos_common::proc_event::emit_signal_with_sender(pid.0, sig, sender_pid)?;
        if signal_requires_kill(sig) {
            kill(pid.0)?;
            let mut rec = abi::proc_event::ProcEventRecordV1::new(
                abi::proc_event::ProcEventKindV1::SignalDeliver,
                pid.0,
                0,
                sig as i32,
            );
            rec.aux = sender_pid as u64;
            let _ = libos_common::proc_event::emit_record(rec);
        }
        Ok(())
    }

    fn get_current_process(&self) -> Option<&Process> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::namespace::NamespaceId;
    use abi::spawn::{IntegrityPolicy, SpawnRequestV1};
    use core::mem::size_of;
    use libos_common::Error;

    fn read_header<T: Copy>(bytes: &[u8]) -> T {
        assert!(bytes.len() >= size_of::<T>());
        unsafe { core::ptr::read_unaligned(bytes.as_ptr() as *const T) }
    }

    #[test]
    fn validate_namespace_hint_rejects_root_and_unbound() {
        assert!(matches!(
            validate_namespace_hint(NamespaceId::new(abi::namespace::NAMESPACE_ROOT)),
            Err(Error::PermissionDenied)
        ));
        assert!(matches!(
            validate_namespace_hint(NamespaceId::unbound()),
            Err(Error::PermissionDenied)
        ));
    }

    #[test]
    fn build_spawn_payload_with_namespace_uses_strict_integrity_and_namespace() {
        let payload =
            build_spawn_payload_with_namespace(b"\x7fELFpayload", &["arg0"], NamespaceId::new(7))
                .expect("payload");
        let header = read_header::<SpawnRequestV1>(payload.as_slice());
        assert_eq!(header.integrity.policy, IntegrityPolicy::REQUIRE_HASH);
        assert_eq!(header.namespace_hint, NamespaceId::new(7));
    }
}
