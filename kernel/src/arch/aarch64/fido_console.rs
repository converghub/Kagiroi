//! The dedicated opt-in QEMU virtio-mmio bus 6 exposes report bytes from one
//! physical security key. Its pinned split queues carry no guest pointers.
use crate::sync::Mutex;
use abi::fido_hid::{self as wire, FidoDeviceInfo, HEADER_BYTES, Header, MAX_BODY, REPORT_BYTES};
use abi::virtio_console::RemoteOpsSerialPort;
use core::sync::atomic::{AtomicBool, Ordering};
#[path = "fido_hotplug.rs"]
mod hotplug;
pub(crate) use hotplug::Event as HotplugEvent;
#[path = "fido_hid.rs"]
mod fifo;
#[path = "fido_queue.rs"]
mod q;
const ENODEV: isize = 19;

struct Transport {
    control: Option<RemoteOpsSerialPort>,
    opened_request: bool,
    guest_ready_sent: bool,
    active: bool,
    queues: [q::Queue; 4],
    device: Option<FidoDeviceInfo>,
    hotplug: hotplug::History,
    retired: u64,
    stream: [u8; HEADER_BYTES + MAX_BODY],
    used: usize,
    incoming: u64,
    outgoing: u64,
    pending: Option<fifo::PendingReport>,
    handle_clock: u64,
    generation_owner: Option<u32>,
    input: fifo::Reports,
    waiters: [u32; 16],
    wake: bool,
}
impl Transport {
    const fn new() -> Self {
        Self {
            control: None,
            opened_request: false,
            guest_ready_sent: false,
            active: false,
            queues: [
                q::Queue::new(2),
                q::Queue::new(3),
                q::Queue::new(4),
                q::Queue::new(5),
            ],
            device: None,
            hotplug: hotplug::History::new(),
            retired: 0,
            stream: [0; HEADER_BYTES + MAX_BODY],
            used: 0,
            incoming: 0,
            outgoing: 0,
            pending: None,
            handle_clock: 0,
            generation_owner: None,
            input: fifo::Reports::new(),
            waiters: [0; 16],
            wake: false,
        }
    }

    fn remove(&mut self) {
        if let Some(d) = self.device.take() {
            self.hotplug.update(false, d);
            self.retired = d.generation;
        }
        self.input.clear();
        self.generation_owner = None;
        self.wake = true;
        self.incoming = 0;
        self.outgoing = 0;
        if let Some(report) = &mut self.pending {
            report.remove();
        }
    }
    fn fail(&mut self) {
        self.remove();
        self.stream.fill(0);
        self.used = 0;
        self.active = false;
        if let Some(port) = &mut self.control {
            port.invalidate();
        }
    }
    fn frame(&mut self, h: Header) -> Result<(), ()> {
        let payload = &self.stream[HEADER_BYTES..HEADER_BYTES + h.length];
        if h.kind == wire::HELLO {
            if !self.guest_ready_sent || self.device.is_some() || h.generation == self.retired {
                return Err(());
            }
            let d = FidoDeviceInfo::from_hello(h, payload).ok_or(())?;
            self.hotplug.update(true, d);
            self.device = Some(d);
            self.incoming = 0;
            self.outgoing = 0;
            crate::serial_println!(
                "[FIDO] verified device interface={} port={} report_bytes=64 role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                d.interface,
                d.port
            );
            return Ok(());
        }
        if h.kind == wire::REMOVE && self.device.is_none() && self.retired == h.generation {
            return Ok(());
        }
        if self.device.is_none_or(|d| d.generation != h.generation) {
            return Err(());
        }
        match h.kind {
            wire::REPORT_IN => {
                if self.incoming.checked_add(1) != Some(h.seq) {
                    return Err(());
                }
                self.incoming = h.seq;
                self.input.receive(h.generation, payload);
                self.wake |= self.input.readable();
            }
            wire::WRITE_RESULT => {
                let errno = i32::from_le_bytes(payload.try_into().map_err(|_| ())?);
                if !(-4095..=0).contains(&errno) {
                    return Err(());
                }
                self.pending
                    .as_mut()
                    .ok_or(())?
                    .acknowledge(h.generation, h.seq, errno)?;
                if errno < 0 {
                    self.remove();
                }
            }
            wire::REMOVE => self.remove(),
            _ => return Err(()),
        }
        Ok(())
    }
    fn ingest(&mut self, mut bytes: &[u8]) -> Result<(), ()> {
        while !bytes.is_empty() {
            let target = if self.used < HEADER_BYTES {
                HEADER_BYTES
            } else {
                HEADER_BYTES
                    + Header::parse(&self.stream[..HEADER_BYTES])
                        .ok_or(())?
                        .length
            };
            let count = (target - self.used).min(bytes.len());
            self.stream[self.used..self.used + count].copy_from_slice(&bytes[..count]);
            self.used += count;
            bytes = &bytes[count..];
            if self.used >= HEADER_BYTES {
                let h = Header::parse(&self.stream[..HEADER_BYTES]).ok_or(())?;
                if self.used == HEADER_BYTES + h.length {
                    self.frame(h)?;
                    self.stream[..self.used].fill(0);
                    self.used = 0;
                }
            }
        }
        Ok(())
    }
    fn pump(&mut self) -> Result<(), ()> {
        if !self.active {
            return Err(());
        }
        let status = q::mmio(0x70);
        if status & 0xc0 != 0 || status & 4 == 0 {
            return Err(());
        }
        let mut buf = [0; q::BUFFER];
        let irq = q::mmio(0x60);
        if irq != 0 {
            q::set(0x64, irq);
        }
        if self.queues[1].take(&mut buf)?.is_some() && self.opened_request {
            self.control
                .as_mut()
                .ok_or(())?
                .open_transmit_completed()
                .map_err(|_| ())?;
            self.opened_request = false;
            crate::serial_println!("[FIDO] named port open");
        }
        if self.queues[1].idle()
            && let Some(n) = self.queues[0].take(&mut buf)?
        {
            if n >= 8 {
                crate::serial_println!(
                    "[FIDO] control event={} port={} bytes={}",
                    u16::from_le_bytes([buf[4], buf[5]]),
                    u32::from_le_bytes(buf[..4].try_into().unwrap()),
                    n
                );
            }
            if let Some(reply) = self
                .control
                .as_mut()
                .ok_or(())?
                .device_event(&buf[..n])
                .map_err(|_| ())?
            {
                self.opened_request = reply[4..6] == 6u16.to_le_bytes();
                self.queues[1].submit(&reply)?;
            }
            self.queues[0].submit(&[])?;
        }
        if self
            .control
            .as_ref()
            .and_then(|p| p.data_queues())
            .is_some()
        {
            let _ = self.queues[3].take(&mut buf)?;
            if let Some(n) = self.queues[2].take(&mut buf)? {
                self.ingest(&buf[..n])?;
            }
            if self.queues[2].idle() {
                self.queues[2].submit(&[])?;
            }
            if !self.guest_ready_sent && self.queues[3].idle() {
                let mut ready = [0; HEADER_BYTES];
                Header {
                    kind: wire::PORT_READY,
                    length: 0,
                    generation: 0,
                    seq: 0,
                }
                .encode(&mut ready);
                self.queues[3].submit(&ready)?;
                self.guest_ready_sent = true;
            }
        }
        Ok(())
    }
    fn track(&mut self, pid: u32) {
        if pid != 0
            && !self.waiters.contains(&pid)
            && let Some(slot) = self.waiters.iter_mut().find(|p| **p == 0)
        {
            *slot = pid;
        }
    }
}
static T: Mutex<Transport> = Mutex::new(Transport::new());
// Competing writers still submit reports serially; the receive and hotplug paths never take this lock.
static OUTPUT: Mutex<()> = Mutex::new(());
static PRESENT: AtomicBool = AtomicBool::new(false);

pub(super) fn init() {
    let mut marker = [0; 32];
    let n = crate::iommu::fw_cfg::read_fw_cfg_file("opt/kagiroi/fido_transport", &mut marker)
        .unwrap_or(0);
    if marker
        .get(..n)
        .is_none_or(|b| b.strip_suffix(&[0]).unwrap_or(b) != b"mmio6-port1-v1")
    {
        return;
    }
    let mut probe = [0; 32];
    let n =
        crate::iommu::fw_cfg::read_fw_cfg_file("opt/kagiroi/fido_probe", &mut probe).unwrap_or(0);
    if probe
        .get(..n)
        .is_some_and(|b| b.strip_suffix(&[0]).unwrap_or(b) == b"init-getinfo-v1")
    {
        DIAGNOSTIC.store(true, Ordering::Release);
    }
    if !q::map()
        || q::mmio(0) != 0x74726976
        || q::mmio(4) != 2
        || q::mmio(8) != 3
        || q::mmio(0x70) != 0
    {
        crate::serial_println!("[FIDO] dedicated modern console unavailable");
        return;
    }
    q::set(0x70, 1);
    q::set(0x70, 3);
    q::set(0x14, 0);
    let lo = q::mmio(0x10);
    q::set(0x14, 1);
    let hi = q::mmio(0x10);
    let features = (u64::from(hi) << 32) | u64::from(lo);
    let Ok((port, ready)) =
        RemoteOpsSerialPort::start_named("tech.kagiroi.fido.v1", features, q::mmio(0x104), 6)
    else {
        q::set(0x70, 0x83);
        return;
    };
    q::set(0x24, 0);
    q::set(0x20, 2);
    q::set(0x24, 1);
    q::set(0x20, 1);
    q::set(0x70, 11);
    if q::mmio(0x70) & 8 == 0 {
        q::set(0x70, 0x83);
        return;
    }
    let mut t = T.lock();
    if !t.queues.iter().all(q::Queue::configure) {
        q::set(0x70, 0x83);
        return;
    }
    q::set(0x70, 15);
    if q::mmio(0x70) & 4 == 0 {
        return;
    }
    t.control = Some(port);
    t.active = true;
    // PORT_NAME and PORT_OPEN arrive in a single PORT_READY handling pass.
    // Leave room for both notifications before telling the device we're ready.
    if (0..q::N).any(|_| t.queues[0].submit(&[]).is_err()) || t.queues[1].submit(&ready).is_err() {
        t.fail();
        return;
    }
    PRESENT.store(true, Ordering::Release);
    crate::serial_println!("[FIDO] dedicated virtio-console started");
}

pub(super) fn poll() {
    if !PRESENT.load(Ordering::Acquire) {
        return;
    }
    let mut w = [0; 16];
    if let Some(mut t) = T.try_lock() {
        static OBSERVED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let poll = OBSERVED.fetch_add(1, Ordering::Relaxed);
        if matches!(poll, 0 | 64 | 4096) {
            crate::serial_println!(
                "[FIDO] control poll={} queued_rx={} queued_tx={}",
                poll,
                !t.queues[0].idle() as u8,
                !t.queues[1].idle() as u8
            );
        }
        if t.active && t.pump().is_err() {
            t.fail();
            crate::serial_println!("[FIDO] dedicated port retired");
        }
        if t.wake {
            t.wake = false;
            core::mem::swap(&mut w, &mut t.waiters);
        }
    }
    for pid in w.into_iter().filter(|p| *p != 0) {
        crate::sched::waitset::signal_and_publish(pid);
    }
}

pub(crate) fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

pub(crate) fn device() -> Option<FidoDeviceInfo> {
    if !PRESENT.load(Ordering::Acquire) {
        return None;
    }
    T.lock().device
}
pub(crate) fn claim(generation: u64, pid: u32) -> Result<u64, isize> {
    let mut t = T.lock();
    if t.device.is_none_or(|d| d.generation != generation) {
        return Err(-ENODEV);
    }
    if t.generation_owner.is_some_and(|owner| owner != pid) {
        return Err(-abi::errno::EACCES);
    }
    if t.input.handle != 0 {
        return Err(-abi::errno::EBUSY);
    }
    t.handle_clock = t.handle_clock.checked_add(1).ok_or(-abi::errno::EBUSY)?;
    let h = t.handle_clock;
    t.generation_owner = Some(pid);
    t.input.clear();
    t.input.owner = pid;
    t.input.handle = h;
    t.input.generation = generation;
    Ok(h)
}
pub(crate) fn release(h: u64) {
    let mut t = T.lock();
    if t.input.handle == h {
        t.input.clear();
        t.wake = true;
    }
}
pub(crate) fn ready(h: u64, pid: u32) -> Result<bool, isize> {
    let mut t = T.lock();
    if t.input.handle != h {
        return Err(-ENODEV);
    }
    t.track(pid);
    Ok(t.input.readable())
}
pub(crate) fn read(
    h: u64,
    copy: impl FnOnce(&[u8; 64]) -> Result<usize, isize>,
) -> Result<usize, isize> {
    let mut t = T.lock();
    if t.input.handle != h {
        return Err(-ENODEV);
    }
    let n = copy(t.input.first()?)?;
    t.input.consume();
    Ok(n)
}
pub(crate) fn write(h: u64, report: &[u8; 64]) -> Result<(), isize> {
    let _writer = OUTPUT.lock();
    let mut t = T.lock();
    if t.input.handle != h {
        return Err(-ENODEV);
    }
    let d = t.device.ok_or(-ENODEV)?;
    if !t.queues[3].idle() || t.pending.is_some() {
        return Err(-abi::errno::EAGAIN);
    }
    let seq = t.outgoing.checked_add(1).ok_or(-abi::errno::EIO)?;
    let hdr = Header {
        kind: wire::REPORT_OUT,
        generation: d.generation,
        seq,
        length: REPORT_BYTES,
    };
    let mut message = [0; HEADER_BYTES + REPORT_BYTES];
    let mut encoded = [0; HEADER_BYTES];
    hdr.encode(&mut encoded);
    message[..HEADER_BYTES].copy_from_slice(&encoded);
    message[HEADER_BYTES..].copy_from_slice(report);
    t.pending = Some(fifo::PendingReport::new(d.generation, seq));
    t.outgoing = seq;
    if t.queues[3].submit(&message).is_err() {
        t.fail();
        t.pending = None;
        return Err(-abi::errno::EIO);
    }
    let freq = super::timer::read_cntfrq();
    let start = super::timer::read_cntvct();
    drop(t);
    // Keep the exact result for this writer while allowing other cores to
    // poll the queues and deliver input and device changes. On timeout the
    // port is retired, because the physical write may already have happened.
    loop {
        let mut t = T.lock();
        if t.pump().is_err() {
            t.fail();
            t.pending = None;
            return Err(-abi::errno::EIO);
        }
        if t.queues[3].idle()
            && let Some(code) = t.pending.as_ref().and_then(fifo::PendingReport::result)
        {
            t.pending = None;
            return if code == 0 {
                Ok(())
            } else {
                Err(code as isize)
            };
        }
        if super::timer::read_cntvct().wrapping_sub(start) >= freq {
            t.fail();
            t.pending = None;
            return Err(-abi::errno::ETIMEDOUT);
        }
        drop(t);
        core::hint::spin_loop();
    }
}

pub(crate) fn hotplug_cursor() -> u64 {
    T.lock().hotplug.cursor()
}
/// The cursor of the latest change for a timer tick: none without the
/// device, or while another core holds the transport (stage B7-4).
pub(crate) fn try_hotplug_cursor() -> Option<u64> {
    if !PRESENT.load(Ordering::Acquire) {
        return None;
    }
    T.try_lock().map(|t| t.hotplug.cursor())
}
pub(crate) fn hotplug_next(after: u64) -> Result<Option<HotplugEvent>, u64> {
    T.lock().hotplug.next(after)
}
#[path = "fido_diagnostic_endpoint.rs"]
mod diagnostic_endpoint;
pub(crate) use diagnostic_endpoint::transfer as diagnostic_transfer;
static DIAGNOSTIC: AtomicBool = AtomicBool::new(false);
