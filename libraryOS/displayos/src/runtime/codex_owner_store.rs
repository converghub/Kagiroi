//! Exchange the owner's cache only with the exact helper launched by this
//! terminal. All account data stays inside the guest and out of the PTY.
use crate::log::output_capture::OutputCapture;
use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
use crate::runtime::launch_report_core::Origin;
use crate::storage::persistence::{self, Completion, Error as DiskError};
use alloc::{vec, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use kagiroi_compat_rt::unix_socket;
use libos_common::{
    Error,
    owner_file_store::{Generation, PrivateBytes, Reply, Transfer},
};
use spin::Mutex;

use libos_common::dawn_build::PYTHON;
const HELLO_BYTES: usize = 84;
static HELLO: OutputCapture<{ 4096 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
static RETIRING: Mutex<Option<Child>> = Mutex::new(None);
// The session mutex serializes all writers. Remember only the verified
// generation, never file contents or identity fields, across a conversation.
static CURRENT: Mutex<Option<Generation>> = Mutex::new(None);

pub(super) fn current() -> Option<Generation> {
    *CURRENT.lock()
}

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
static DISK_REPLY: Mutex<Option<(u64, Result<Reply, ()>)>> = Mutex::new(None);

pub(crate) fn storage_completed(job: u64, completion: Result<Completion, DiskError>) {
    let answer = match completion {
        Ok(Completion::File {
            content: Some(data),
            ..
        }) => Ok(Reply::Bytes(PrivateBytes(data))),
        Ok(Completion::File { content: None, .. }) => Ok(Reply::Committed),
        Ok(Completion::Rejected { reason, .. })
            if reason == abi::storage_channel::StorageFileRejectionV1::FileNotFound as u32 =>
        {
            Ok(Reply::Missing)
        }
        _ => Err(()),
    };
    *DISK_REPLY.lock() = Some((job, answer));
}

#[derive(Clone, Copy)]
struct Child {
    handle: SpawnRequestHandle,
    pid: Option<u32>,
    late: bool,
    end: Option<i32>,
}
impl Child {
    fn poll(&mut self) -> Result<(), &'static str> {
        if self.end.is_some() {
            return Ok(());
        }
        if self.pid.is_none() {
            let reply = if self.late {
                let mut result = None;
                let _ = spawn::spawn_take_tracked_late_response(self.handle, |r| {
                    result = Some(r.response);
                    true
                });
                result
            } else {
                match spawn::spawn_take_tracked_response(self.handle) {
                    SpawnTrackedResponsePoll::Pending => None,
                    SpawnTrackedResponsePoll::Lost => {
                        self.late = true;
                        None
                    }
                    SpawnTrackedResponsePoll::Ready(r) => Some(r.response),
                }
            };
            let Some(reply) = reply else {
                return Ok(());
            };
            if reply.status != abi::spawn::SPAWN_RESP_STATUS_OK
                || !abi::proc::is_dynamic_pid_v1(reply.pid)
            {
                self.end = Some(-1);
                return Err("owner helper launch refused");
            }
            self.pid = Some(reply.pid);
            crate::runtime::tasks::hello_world_process::dispatch_initial_if_dormant(reply.pid);
        }
        self.end =
            ioos::proc::wait(self.pid.unwrap(), true).map_err(|_| "owner helper exit unknown")?;
        Ok(())
    }
    fn retire(&mut self) {
        let _ = self.poll();
        if self.end.is_none()
            && let Some(pid) = self.pid
        {
            let _ = ioos::proc::kill(pid);
        }
    }
}

struct Proof {
    expected: PrivateBytes,
    sent: usize,
    reply: PrivateBytes,
}
enum Operation {
    Restore(PrivateBytes),
    Compare(PrivateBytes),
    Save,
}

struct Helper {
    child: Child,
    fd: Option<i32>,
    proof: Option<Proof>,
    sent: usize,
    output: PrivateBytes,
    input: PrivateBytes,
    scratch: PrivateBytes,
}
impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(fd) = self.fd {
            let _ = unix_socket::shutdown(fd, 2);
            let _ = unix_socket::close(fd);
        }
        if self.child.end.is_none() {
            self.child.retire();
        }
        if self.child.end.is_none() {
            *RETIRING.lock() = Some(self.child);
        }
    }
}
impl Helper {
    fn start(operation: Operation) -> Result<Self, &'static str> {
        // Never recycle a sink while a cancelled or late-spawned producer can still write it.
        let mut old = RETIRING.lock();
        if let Some(child) = old.as_mut() {
            child.retire();
            if child.end.is_none() {
                return Err("previous owner helper still retiring");
            }
            *old = None;
        }
        drop(old);
        let (hash, _) = crate::shell::program_catalog::digest(PYTHON)
            .ok_or("owner store interpreter unavailable")?;
        let payload = libos_common::codex_owner_helper::request(
            &hash,
            cfg!(feature = "dawn-owner-store-neutral"),
        )
        .map_err(|_| "owner store request unavailable")?;
        let mut output = PrivateBytes(Vec::new());
        let compare = matches!(&operation, Operation::Compare(_));
        if let Operation::Restore(data) | Operation::Compare(data) = operation {
            output
                .0
                .try_reserve_exact(5 + data.0.len())
                .map_err(|_| "owner store memory limit")?;
            output.0.push(if compare { b'U' } else { b'R' });
            output
                .0
                .extend_from_slice(&(data.0.len() as u32).to_le_bytes());
            output.0.extend_from_slice(&data.0);
        } else {
            output.0.push(b'S');
        }
        let mut input = PrivateBytes(Vec::new());
        input
            .0
            .try_reserve_exact(if output.0[0] == b'R' {
                1
            } else {
                abi::storage::owner_file::MAX_BYTES + 4
            })
            .map_err(|_| "owner store memory limit")?;
        let sink = HELLO
            .begin_capture()
            .ok_or("private kernel sink unavailable")?;
        let handle = spawn::spawn_reserve_tracked_handle();
        spawn::spawn_enqueue_payload_tracked(
            handle,
            payload,
            "dawn_owner_file",
            Some(120_000),
            sink,
        )
        .map_err(|_| "owner helper unavailable")?;
        Ok(Self {
            child: Child {
                handle,
                pid: None,
                late: false,
                end: None,
            },
            fd: None,
            proof: None,
            sent: 0,
            output,
            input,
            scratch: PrivateBytes(vec![0; 4096]),
        })
    }

    fn connect(&mut self) -> Result<bool, &'static str> {
        let mut endpoint = None;
        let received = HELLO.drain_record(|r| {
            if r.len() == HELLO_BYTES && &r[..4] == b"DCO1" {
                let mut name = b"dawn-owner-".to_vec();
                let digits = b"0123456789abcdef";
                for byte in &r[4..20] {
                    name.push(digits[(byte >> 4) as usize]);
                    name.push(digits[(byte & 15) as usize]);
                }
                endpoint = Some((name, PrivateBytes(r[20..].to_vec())));
            }
        });
        if HELLO.loss_count() != 0 || !HELLO.is_empty() || (received && endpoint.is_none()) {
            return Err("invalid owner helper publication");
        }
        let Some((name, expected)) = endpoint else {
            return Ok(false);
        };
        let fd = unix_socket::socket_stream(true, true).map_err(|_| "owner socket unavailable")?;
        self.fd = Some(fd);
        // The helper has already bound this exact abstract lifetime. No VFS
        // rename or unlink can replace it. A second proof precedes any file bytes.
        unix_socket::connect_abstract(fd, &name).map_err(|_| "owner connection failed")?;
        self.proof = Some(Proof {
            expected,
            sent: 0,
            reply: PrivateBytes(Vec::with_capacity(32)),
        });
        Ok(true)
    }
    fn authorize(&mut self, fd: i32) -> Result<bool, &'static str> {
        let Some(h) = self.proof.as_mut() else {
            return Ok(true);
        };
        if h.sent < 32 {
            match unix_socket::send(fd, &h.expected.0[h.sent..32]) {
                Ok(n) if n > 0 => h.sent += n,
                Err(Error::WouldBlock) => return Ok(false),
                _ => return Err("owner control send failed"),
            }
        }
        let remaining = 32 - h.reply.0.len();
        match unix_socket::recv(fd, &mut self.scratch.0[..remaining]) {
            Ok(n) if n > 0 => h.reply.0.extend_from_slice(&self.scratch.0[..n]),
            Err(Error::WouldBlock) => return Ok(false),
            _ => return Err("owner control reply missing"),
        }
        if h.reply.0.len() != 32 {
            return Ok(false);
        }
        let differs = h
            .reply
            .0
            .iter()
            .zip(&h.expected.0[32..])
            .fold(0, |d, (a, b)| d | (a ^ b));
        if differs != 0 {
            return Err("owner control reply invalid");
        }
        self.proof = None;
        Ok(true)
    }
    fn poll(&mut self) -> Result<bool, &'static str> {
        self.child.poll()?;
        if self.child.pid.is_none() {
            return Ok(false);
        }
        if let Some(status) = self.child.end
            && status != 0
        {
            #[cfg(feature = "dawn-owner-store-neutral")]
            crate::serial_println!(
                "[DAWN][OWNER_FILE_HELPER] exit={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                status
            );
            return Err("owner helper failed");
        }
        let exited = self.child.end.is_some();
        if self.fd.is_none() && !self.connect()? {
            return if exited {
                Err("owner helper endpoint missing")
            } else {
                Ok(false)
            };
        }
        let fd = self.fd.unwrap();
        if !self.authorize(fd)? {
            return Ok(false);
        }
        if self.sent < self.output.0.len() {
            match unix_socket::send(fd, &self.output.0[self.sent..]) {
                Ok(n) if n > 0 => self.sent += n,
                Err(Error::WouldBlock) => return Ok(false),
                _ => return Err("owner store send failed"),
            }
        }
        let restoring = self.output.0[0] == b'R';
        let chunk = &mut self.scratch;
        let mut ended = false;
        for _ in 0..4 {
            match unix_socket::recv(fd, &mut chunk.0) {
                Ok(0) => {
                    ended = true;
                    break;
                }
                Ok(n) => {
                    if n > abi::storage::owner_file::MAX_BYTES + 4 - self.input.0.len() {
                        return Err("owner store reply too large");
                    }
                    self.input
                        .0
                        .try_reserve(n)
                        .map_err(|_| "owner store memory limit")?;
                    self.input.0.extend_from_slice(&chunk.0[..n]);
                }
                Err(Error::WouldBlock) => break,
                _ => return Err("owner store receive failed"),
            }
        }
        if !(exited && ended) {
            return Ok(false);
        }
        if self.sent != self.output.0.len() {
            return Err("owner transfer incomplete");
        }
        if restoring {
            if self.input.0 != b"K" {
                return Err("owner cache installation failed");
            }
        } else if self.output.0[0] == b'U' && self.input.0 == b"N" {
            self.input.0.clear();
        } else {
            let head = self.input.0.get(..4).ok_or("owner file unavailable")?;
            let size = u32::from_le_bytes(head.try_into().unwrap()) as usize;
            if !(1..=abi::storage::owner_file::MAX_BYTES).contains(&size)
                || self.input.0.len() != size + 4
            {
                return Err("owner file incomplete");
            }
            self.input.0.drain(..4);
        }
        Ok(true)
    }
}

enum Step {
    Disk(Transfer),
    Helper(Helper),
    Done,
}
pub(super) struct Job {
    id: u64,
    restoring: bool,
    expected: Option<Generation>,
    generation: Option<Generation>,
    waiting: bool,
    step: Step,
    started: u64,
}
impl Job {
    fn transfer(t: Transfer) -> Transfer {
        if cfg!(feature = "dawn-owner-store-neutral") {
            t.neutral()
        } else {
            t
        }
    }
    pub(super) fn restore(_origin: Origin) -> Self {
        Self {
            id: NEXT_JOB.fetch_add(1, Ordering::Relaxed),
            restoring: true,
            expected: None,
            generation: None,
            waiting: false,
            step: Step::Disk(Self::transfer(Transfer::load())),
            started: crate::orchestrator::monotonic_ms(),
        }
    }
    pub(super) fn clear(origin: Origin) -> Self {
        let mut job = Self::restore(origin);
        job.restoring = false;
        job.step = Step::Disk(Self::transfer(Transfer::clear()));
        job
    }
    pub(super) fn save(origin: Origin) -> Result<Self, &'static str> {
        let mut job = Self::restore(origin);
        job.restoring = false;
        job.step = Step::Helper(Helper::start(Operation::Save)?);
        Ok(job)
    }
    pub(super) fn refresh(origin: Origin, expected: Generation) -> Self {
        let mut job = Self::restore(origin);
        job.restoring = false;
        job.expected = Some(expected);
        job
    }

    pub(super) fn changed(&self) -> bool {
        self.expected != self.generation
    }

    pub(super) fn poll(&mut self) -> Result<bool, &'static str> {
        let result = self.advance();
        if result == Ok(true) {
            *CURRENT.lock() = self.generation;
        }
        if result != Ok(false) {
            crate::trace::klog2::emit_owner_file_outcome(
                self.id,
                self.restoring,
                cfg!(feature = "dawn-owner-store-neutral"),
                result.is_ok(),
            );
        }
        result
    }
    fn advance(&mut self) -> Result<bool, &'static str> {
        if crate::orchestrator::monotonic_ms().saturating_sub(self.started) > 120_000 {
            return Err("owner store deadline reached");
        }
        match &mut self.step {
            Step::Disk(t) => {
                if self.waiting {
                    let Some((id, ans)) = DISK_REPLY.lock().take() else {
                        return Ok(false);
                    };
                    if id != self.id {
                        return Ok(false);
                    }
                    self.waiting = false;
                    t.complete(ans.map_err(|_| "owner disk request failed")?)?;
                }
                if let Some((name, data)) = t.request() {
                    match persistence::submit_owner_file(self.id, &name, data) {
                        Ok(()) => self.waiting = true,
                        Err(DiskError::Busy | DiskError::NotAttached) => {}
                        Err(_) => return Err("owner disk unavailable"),
                    }
                    return Ok(false);
                }
                let Step::Disk(t) = core::mem::replace(&mut self.step, Step::Done) else {
                    unreachable!()
                };
                let comparing = self.expected.is_some() && self.generation.is_none();
                self.generation = t.generation();
                let data = t.finish().ok_or("owner file incomplete")?;
                if comparing {
                    if self.expected != self.generation {
                        return Err("account generation changed");
                    }
                    self.step = Step::Helper(Helper::start(Operation::Compare(data))?);
                } else if self.restoring {
                    self.step = Step::Helper(Helper::start(Operation::Restore(data))?);
                }
            }
            Step::Helper(h) => {
                if !h.poll()? {
                    return Ok(false);
                }
                self.step = if self.restoring || (self.expected.is_some() && h.input.0.is_empty()) {
                    Step::Done
                } else {
                    let data = core::mem::replace(&mut h.input, PrivateBytes(Vec::new()));
                    let transfer = match self.expected {
                        Some(base) => Transfer::replace(data, base),
                        None => Transfer::save(data),
                    };
                    Step::Disk(Self::transfer(transfer.ok_or("owner file invalid")?))
                };
            }
            Step::Done => {}
        }
        Ok(matches!(self.step, Step::Done))
    }
}
