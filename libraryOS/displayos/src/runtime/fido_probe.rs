//! One explicitly selected, noninteractive authenticator information exchange.
use super::fido_probe_core::{self as ctap, Input, Report};
use kagiroi_rt::sys::{Syscall6Args, syscall6_with_trace};
use sha2::{Digest, Sha256};
use spin::Mutex;

enum Phase {
    Open,
    SendInit([u8; 8]),
    WaitInit([u8; 8]),
    SendInfo(u32),
    WaitInfo(u32, Input),
    Done,
}
struct Probe {
    phase: Phase,
    handle: usize,
    deadline: u64,
    next: u64,
}
static PROBE: Mutex<Probe> = Mutex::new(Probe {
    phase: Phase::Open,
    handle: 0,
    deadline: 0,
    next: 0,
});

fn transport(op: usize, h: usize, p: usize, len: usize) -> Result<usize, i32> {
    syscall6_with_trace(
        Syscall6Args::new(
            abi::syscall::SYS_EXO_FIDO_DIAGNOSTIC_V1,
            op,
            h,
            p,
            len,
            0,
            0,
        ),
        kagiroi_rt::trace::next_trace_id(),
    )
    .map_err(|s| s.errno)
}
fn send(handle: usize, p: &Report) -> Result<(), i32> {
    match transport(3, handle, p.as_ptr() as usize, 64)? {
        64 => Ok(()),
        _ => Err(abi::errno::EIO as i32),
    }
}
fn receive(handle: usize) -> Result<Report, i32> {
    let mut p = [0; 64];
    match transport(2, handle, p.as_mut_ptr() as usize, 64)? {
        64 => Ok(p),
        _ => Err(abi::errno::EIO as i32),
    }
}
impl Probe {
    fn finish(&mut self, err: Option<&'static str>) {
        if self.handle != 0 {
            let _ = transport(4, self.handle, 0, 0);
            self.handle = 0;
        }
        self.phase = Phase::Done;
        if let Some(stage) = err {
            crate::serial_println!(
                "[FIDO][GUEST_PROBE] complete=0 stage={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                stage
            );
        } else {
            crate::serial_println!(
                "[FIDO][GUEST_PROBE] init_nonce_ok=1 get_info_status=0 complete=1 role=diagnostic_fallback acceptance_eligible=0 release_proof=0"
            );
        }
    }
    fn step(&mut self, now: u64) -> Result<(), i32> {
        match self.phase {
            Phase::Open => {
                let mut generation = [0u8; 8];
                let h = transport(1, 0, generation.as_mut_ptr() as usize, 8)?;
                if h == 0 {
                    return Err(abi::errno::EIO as i32);
                }
                self.handle = h;
                let sample = libos_common::control_retirement_probe::sample_counter()
                    .ok_or(abi::errno::EIO as i32)?;
                let mut digest = Sha256::new();
                digest.update(b"Dawn CTAPHID_INIT correlation nonce v1");
                digest.update(generation);
                digest.update(sample.counter.to_le_bytes());
                digest.update(kagiroi_rt::trace::next_trace_id().to_le_bytes());
                let mut nonce = [0; 8];
                nonce.copy_from_slice(&digest.finalize()[..8]);
                self.phase = Phase::SendInit(nonce);
                self.deadline = now.saturating_add(20_000);
            }
            Phase::SendInit(nonce) => {
                send(self.handle, &ctap::init(&nonce))?;
                self.phase = Phase::WaitInit(nonce);
            }
            Phase::WaitInit(nonce) => {
                let p = receive(self.handle)?;
                if let Some(cid) = ctap::init_reply(&p, &nonce) {
                    self.phase = Phase::SendInfo(cid);
                } else {
                    self.finish(Some("init"));
                }
            }
            Phase::SendInfo(cid) => {
                send(self.handle, &ctap::get_info(cid))?;
                self.phase = Phase::WaitInfo(cid, Input::First);
            }
            Phase::WaitInfo(cid, state) => {
                let p = receive(self.handle)?;
                match state.consume(cid, &p) {
                    Some(Input::Complete) => self.finish(None),
                    Some(next) => self.phase = Phase::WaitInfo(cid, next),
                    None => self.finish(Some(if state == Input::First {
                        "get_info"
                    } else {
                        "continuation"
                    })),
                }
            }
            Phase::Done => {}
        }
        Ok(())
    }
}
pub(crate) fn tick(now: u64) {
    let mut s = PROBE.lock();
    if matches!(s.phase, Phase::Done) || now < s.next {
        return;
    }
    s.next = now.saturating_add(10);
    if s.deadline != 0 && now >= s.deadline {
        s.finish(Some("timeout"));
        return;
    }
    if let Err(errno) = s.step(now) {
        if matches!(s.phase, Phase::Open) && matches!(errno, 1 | 38) {
            s.phase = Phase::Done;
            return;
        }
        if errno == abi::errno::EAGAIN as i32 {
            if s.deadline == 0 {
                s.deadline = now.saturating_add(60_000);
            }
        } else {
            s.finish(Some("transport"));
        }
    }
}
