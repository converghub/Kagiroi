//! Minimal direct-child ownership for the existing Task supervision loop.
//!
//! Only this module spawns/waits the std Child held by `OwnedChild`; no caller
//! can construct or deserialize a `WaitObservation`. A successful direct wait
//! is NOT descendant cleanup. Settlement must also match the prepared command,
//! fresh nonce/spec and original strict tree-supervisor receipt.
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_OBSERVATION: AtomicU64 = AtomicU64::new(1);

fn frame(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}
fn os_frame(hash: &mut Sha256, value: &OsStr) {
    frame(hash, value.as_bytes());
}

/// Exact program/argv/cwd and explicit environment directives of Command.
/// No raw argv/env is retained. This does not inspect opaque pre_exec hooks or
/// claim that an inherited environment is closed: existing domain policy must
/// keep env_clear/limits/output handling. Its managed tree command already
/// passes a complete closed child env inside the exact supervisor spec.
pub fn command_digest(command: &Command) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"Kagiroi.HostAdmission.CommandDescriptorV1\0");
    os_frame(&mut hash, command.get_program());
    let args: Vec<_> = command.get_args().collect();
    frame(&mut hash, &(args.len() as u64).to_le_bytes());
    for arg in args {
        os_frame(&mut hash, arg);
    }
    let cwd = match command.get_current_dir() {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()?,
    };
    os_frame(&mut hash, cwd.as_os_str());
    let mut env: Vec<_> = command.get_envs().collect();
    env.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    frame(&mut hash, &(env.len() as u64).to_le_bytes());
    for (key, value) in env {
        os_frame(&mut hash, key);
        match value {
            Some(value) => {
                hash.update([1]);
                os_frame(&mut hash, value);
            }
            None => hash.update([0]),
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Unforgeable in safe Rust outside this module; a reference to the real
/// wait of this exact Child. Clone preserves the same observation identity,
/// never creates a new execution. No Serialize/Deserialize or public factory.
#[derive(Clone, Debug)]
pub struct WaitObservation {
    command_digest: String,
    child_pid: u32,
    owner_pid: u32,
    observation_id: u64,
    status: ExitStatus,
}
impl WaitObservation {
    pub fn command_digest(&self) -> &str {
        &self.command_digest
    }
    pub fn child_pid(&self) -> u32 {
        self.child_pid
    }
    pub fn owner_pid(&self) -> u32 {
        self.owner_pid
    }
    pub fn observation_id(&self) -> u64 {
        self.observation_id
    }
    pub fn status(&self) -> ExitStatus {
        self.status
    }
}

/// There is deliberately no `from_child`, `into_inner`, `DerefMut`, or
/// constructor from status/PID/JSON. The existing domain owner retains its
/// stop/EOF/reader cleanup policy through these narrow Child operations.
pub struct OwnedChild {
    child: Child,
    digest: String,
    owner_pid: u32,
    observation_id: u64,
    observed: Option<WaitObservation>,
    group_session: Option<i32>,
}
impl OwnedChild {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        Self::spawn_recorded(command, None)
    }
    /// Record only a group whose creation this API itself requested before
    /// the actual spawn. Exit-time getpgid/getsid can fail for a Darwin zombie,
    /// so the pinned group's original session cannot be rediscovered later.
    pub fn spawn_in_new_group(command: &mut Command) -> io::Result<Self> {
        let session = unsafe { libc::getsid(0) };
        if session <= 1 {
            return Err(io::Error::other("child_observation_parent_session_unknown"));
        }
        command.process_group(0);
        Self::spawn_recorded(command, Some(session))
    }
    fn spawn_recorded(command: &mut Command, group_session: Option<i32>) -> io::Result<Self> {
        let digest = command_digest(command)?;
        let observation_id = NEXT_OBSERVATION
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
            .map_err(|_| io::Error::other("child_observation_sequence_exhausted"))?;
        let child = command.spawn()?;
        Ok(Self {
            child,
            digest,
            owner_pid: std::process::id(),
            observation_id,
            observed: None,
            group_session,
        })
    }
    pub fn id(&self) -> u32 {
        self.child.id()
    }
    pub fn owner_pid(&self) -> u32 {
        self.owner_pid
    }
    pub fn process_group_scope(&self) -> Option<(i32, i32)> {
        self.group_session
            .map(|session| (self.child.id() as i32, session))
    }
    pub fn command_digest(&self) -> &str {
        &self.digest
    }
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }
    pub fn kill(&mut self) -> io::Result<()> {
        self.require_owner()?;
        self.child.kill()
    }
    pub fn observation(&self) -> Option<&WaitObservation> {
        self.observed.as_ref()
    }
    fn require_owner(&self) -> io::Result<()> {
        if std::process::id() != self.owner_pid {
            Err(io::Error::other("child_observation_forked_owner"))
        } else {
            Ok(())
        }
    }
    fn remember(&mut self, status: ExitStatus) -> WaitObservation {
        let observation = WaitObservation {
            command_digest: self.digest.clone(),
            child_pid: self.child.id(),
            owner_pid: self.owner_pid,
            observation_id: self.observation_id,
            status,
        };
        self.observed = Some(observation.clone());
        observation
    }
    pub fn try_wait(&mut self) -> io::Result<Option<WaitObservation>> {
        self.require_owner()?;
        if let Some(observation) = &self.observed {
            return Ok(Some(observation.clone()));
        }
        Ok(self.child.try_wait()?.map(|status| self.remember(status)))
    }
    pub fn wait(&mut self) -> io::Result<WaitObservation> {
        self.require_owner()?;
        if let Some(observation) = &self.observed {
            return Ok(observation.clone());
        }
        let status = self.child.wait()?;
        Ok(self.remember(status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_real_wait_carries_command_identity_without_raw_environment() {
        let mut command = Command::new("/usr/bin/true");
        command
            .env_clear()
            .env("PUBLIC_TEST_SETTING", "not-published");
        let unset = command_digest(&Command::new("/usr/bin/true")).unwrap();
        let expected = command_digest(&command).unwrap();
        assert_ne!(expected, unset);
        let mut child = OwnedChild::spawn(&mut command).unwrap();
        let pid = child.id();
        assert!(child.observation().is_none());
        let proof = child.wait().unwrap();
        assert!(proof.status().success());
        assert_eq!(proof.child_pid(), pid);
        assert_eq!(proof.command_digest(), expected);
        assert_eq!(proof.owner_pid(), std::process::id());
        assert!(!format!("{proof:?}").contains("not-published"));
        assert_eq!(
            child.try_wait().unwrap().unwrap().observation_id(),
            proof.observation_id()
        );
    }
}
