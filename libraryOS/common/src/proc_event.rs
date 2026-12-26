use core::mem::size_of;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::ipc::shm_ring::ShmRing;
use crate::task::WaitSet;
use crate::{Error, Result};
use kagiroi_rt::ipc::DoorbellGovernor;

pub use abi::proc_event::{
    PROC_EVENT_FLAG_ACK_REQUIRED, PROC_EVENT_FLAG_FROM_KERNEL, PROC_EVENT_RECORD_VERSION_V1,
    ProcEventKindV1, ProcEventRecordV1,
};
use abi::signal::SignalV1;

struct ProcEventChannel {
    ring: ShmRing,
    governor: DoorbellGovernor,
    seq: AtomicU32,
}

impl ProcEventChannel {
    fn new() -> Self {
        Self {
            ring: ShmRing::new(),
            governor: ShmRing::governor(),
            seq: AtomicU32::new(0),
        }
    }
}

static PROC_EVENT_CH: spin::Mutex<Option<ProcEventChannel>> = spin::Mutex::new(None);

fn channel_mut() -> spin::mutex::MutexGuard<'static, Option<ProcEventChannel>> {
    PROC_EVENT_CH.lock()
}

pub fn init_local() {
    let mut guard = channel_mut();
    if guard.is_none() {
        *guard = Some(ProcEventChannel::new());
    }
}

pub fn emit_record(mut rec: ProcEventRecordV1) -> Result<()> {
    let mut guard = channel_mut();
    let ch = guard.get_or_insert_with(ProcEventChannel::new);
    let seq = ch.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    rec.seq = seq;
    let mut buf = [0u8; size_of::<ProcEventRecordV1>()];
    unsafe {
        core::ptr::write_unaligned(buf.as_mut_ptr() as *mut ProcEventRecordV1, rec);
    }
    let wrote = ch.ring.write(&buf, &mut ch.governor)?;
    if wrote != buf.len() {
        return Err(Error::IOError);
    }
    Ok(())
}

pub fn emit_signal(pid: u32, sig: SignalV1) -> Result<()> {
    emit_signal_with_sender(pid, sig, 0)
}

pub fn emit_signal_with_sender(pid: u32, sig: SignalV1, sender_pid: u32) -> Result<()> {
    let mut rec = ProcEventRecordV1::new(ProcEventKindV1::Signal, pid, 0, sig as i32);
    rec.aux = sender_pid as u64;
    emit_record(rec)
}

pub fn try_recv() -> Option<ProcEventRecordV1> {
    let mut guard = channel_mut();
    let ch = guard.as_mut()?;
    let rec_size = size_of::<ProcEventRecordV1>();
    if ch.ring.fill_len() < rec_size as u32 {
        return None;
    }
    let mut buf = [0u8; size_of::<ProcEventRecordV1>()];
    if ch.ring.read(&mut buf).ok()? != rec_size {
        return None;
    }
    let rec = unsafe { core::ptr::read_unaligned(buf.as_ptr() as *const ProcEventRecordV1) };
    Some(rec)
}

#[inline(always)]
pub fn waitset_hint() -> WaitSet {
    WaitSet::IPC_STOR
}
