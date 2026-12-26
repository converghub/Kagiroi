#![allow(dead_code)]

use crate::Result;
use abi::signal::SignalV1;

pub trait ProcessManager {
    fn create_process(&self, program: &[u8], args: &[&str]) -> Result<ProcessId>;
    fn exit_process(&self, status: i32) -> !;
    fn fork(&self) -> Result<ProcessId>;
    fn exec(&self, program: &[u8], args: &[&str]) -> Result<()>;
    fn clone_thread(&self, entry: usize, stack: usize) -> Result<ProcessId>;
    fn wait_pid(&self, pid: ProcessId, nohang: bool) -> Result<Option<i32>>;
    fn kill(&self, pid: ProcessId) -> Result<()>;
    fn signal(&self, pid: ProcessId, sig: SignalV1) -> Result<()>;
    fn setpgid(&self, pid: ProcessId, pgid: ProcessId) -> Result<()>;
    fn setsid(&self) -> Result<ProcessId>;
    fn getpgid(&self, pid: ProcessId) -> Result<ProcessId>;
    fn get_current_process(&self) -> Option<&Process>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessId(pub u32);

#[derive(Debug)]
pub struct Process {
    pub pid: ProcessId,
    pub status: ProcessStatus,
}

#[derive(Debug)]
pub enum ProcessStatus {
    Running,
    Sleeping,
    Zombie(i32),
}
