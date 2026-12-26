use crate::sync::Mutex;
use core::arch::asm;
use core::mem::size_of;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use super::{push_irq_event, push_keyboard_event};
use crate::arch::aarch64::{map_device_block_2m, map_kernel_block_2m_nc, phys_to_virt};
use abi::event::IRQ_MOUSE;

use super::pci;

const XHCI_DMA_BYTES: u64 = 2 * 1024 * 1024;
const BLOCK_2M: u64 = 0x20_0000;
const XHCI_RING_TRBS: usize = 256;
const XHCI_EVENT_TRBS: usize = 256;
const XHCI_MAX_DEVS: usize = 4;
const XHCI_MAX_PENDING: usize = 8;

const TRB_TYPE_NORMAL: u32 = 1;
const TRB_TYPE_SETUP_STAGE: u32 = 2;
const TRB_TYPE_DATA_STAGE: u32 = 3;
const TRB_TYPE_STATUS_STAGE: u32 = 4;
const TRB_TYPE_LINK: u32 = 6;
const TRB_TYPE_ENABLE_SLOT: u32 = 9;
const TRB_TYPE_ADDRESS_DEVICE: u32 = 11;
const TRB_TYPE_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_TYPE_EVALUATE_CONTEXT: u32 = 13;
const TRB_TYPE_RESET_ENDPOINT: u32 = 14;
const TRB_TYPE_COMMAND_COMPLETION: u32 = 33;
const TRB_TYPE_TRANSFER_EVENT: u32 = 32;

const TRB_CC_SUCCESS: u8 = 1;
const TRB_CC_STALL: u8 = 6;
const TRB_CC_SHORT_PACKET: u8 = 13;

const USB_CMD_RUN: u32 = 1;
const USB_CMD_RESET: u32 = 1 << 1;

const USB_STS_HCH: u32 = 1;

const PORTSC_CCS: u32 = 1 << 0;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_PR: u32 = 1 << 4;
const PORTSC_SPEED_SHIFT: u32 = 10;

const SLOT_CTX_ENTRIES_SHIFT: u32 = 27;
const SLOT_CTX_SPEED_SHIFT: u32 = 20;
const SLOT_CTX_PORT_SHIFT: u32 = 16;

const EP_CTX_TYPE_SHIFT: u32 = 3;
const EP_CTX_MAXP_SHIFT: u32 = 16;

const EP_TYPE_CONTROL: u32 = 4;
const EP_TYPE_INTR_IN: u32 = 7;

const HID_PROTOCOL_BOOT: u8 = 0;
const HID_PROTOCOL_KEYBOARD: u8 = 1;
const HID_PROTOCOL_MOUSE: u8 = 2;

const USB_REQ_GET_DESCRIPTOR: u8 = 0x06;
const USB_REQ_CLEAR_FEATURE: u8 = 0x01;
const USB_REQ_SET_CONFIGURATION: u8 = 0x09;
const USB_REQ_SET_PROTOCOL: u8 = 0x0b;
const USB_REQ_SET_IDLE: u8 = 0x0a;
const USB_DESC_DEVICE: u16 = 0x0100;
const USB_DESC_CONFIG: u16 = 0x0200;
const USB_DESC_REPORT: u16 = 0x2200;

const USB_REQ_TYPE_IN: u8 = 0x80;
const USB_REQ_TYPE_CLASS: u8 = 0x20;
const USB_REQ_RECIP_IFACE: u8 = 0x01;
const USB_REQ_RECIP_ENDPOINT: u8 = 0x02;

const USB_FEATURE_ENDPOINT_HALT: u16 = 0x00;

const PS2_BUTTON_LEFT: u8 = 0x01;
const PS2_BUTTON_RIGHT: u8 = 0x02;
const PS2_BUTTON_MIDDLE: u8 = 0x04;
const TABLET_REL_SCALE: i32 = 16;
const DCACHE_LINE: usize = 64;

#[inline(always)]
const fn align_up_u64(v: u64, a: u64) -> u64 {
    debug_assert!(a.is_power_of_two());
    (v + (a - 1)) & !(a - 1)
}

#[inline(always)]
unsafe fn dma_sync_for_cpu(ptr: *const u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        let mut addr = (ptr as usize) & !(DCACHE_LINE - 1);
        let end = ptr as usize + len;
        while addr < end {
            asm!("dc ivac, {x}", x = in(reg) addr, options(nostack, preserves_flags));
            addr += DCACHE_LINE;
        }
        asm!("dsb ish; isb", options(nostack, preserves_flags));
    }
}

#[inline(always)]
unsafe fn dma_sync_for_device(ptr: *mut u8, len: usize) {
    unsafe {
        if len == 0 {
            return;
        }
        let mut addr = (ptr as usize) & !(DCACHE_LINE - 1);
        let end = ptr as usize + len;
        while addr < end {
            asm!("dc cvac, {x}", x = in(reg) addr, options(nostack, preserves_flags));
            addr += DCACHE_LINE;
        }
        asm!("dsb ish; isb", options(nostack, preserves_flags));
    }
}

#[derive(Clone, Copy, Debug)]
struct Trb {
    parameter: u64,
    status: u32,
    control: u32,
}

#[derive(Clone, Copy)]
struct Ring {
    trbs_phys: u64,
    trbs: *mut Trb,
    size: usize,
    enqueue: usize,
    cycle: u8,
}

#[derive(Clone, Copy, Debug)]
enum HidKind {
    Keyboard,
    Mouse,
    Tablet,
}

struct Endpoint {
    ring: Ring,
    buf_phys: u64,
    buf: *mut u8,
    buf_len: usize,
}

struct HidState {
    kind: HidKind,
    ep_addr: u8,
    ep_mps: u16,
    ep_interval: u8,
    ep: Endpoint,
    doorbell_target: u8,
    last_keys: [u8; 6],
    last_mods: u8,
    last_x: u16,
    last_y: u16,
    tablet_accum_x: i32,
    tablet_accum_y: i32,
    tablet_inited: bool,
    report_len: usize,
    report_count: u32,
    report_seen: bool,
    report_nonzero: bool,
    irq_armed: bool,
    err_count: u32,
    last_ok_tick: u32,
    last_err_tick: u32,
    recover_backoff_until: u32,
    recover_pending: bool,
    last_err_code: u8,
    kbd_log_count: u8,
    kbd_send_log_count: u8,
    kbd_same_run: u16,
}

struct UsbDevice {
    slot_id: u8,
    port_id: u8,
    speed: u8,
    ep0: Ring,
    max_packet0: u16,
    iface_num: u8,
    hid: Option<HidState>,
}

#[derive(Clone, Copy)]
struct ControlRequest {
    bm: u8,
    req: u8,
    value: u16,
    index: u16,
    len: u16,
}

struct Pending {
    trb_ptr: u64,
    dev_idx: usize,
    kind: PendingKind,
}

#[derive(Clone, Copy, Debug)]
enum PendingKind {
    Ctrl,
    Interrupt,
}

struct XhciState {
    mmio_base: u64,
    op_base: u64,
    rt_base: u64,
    db_base: u64,
    max_ports: u8,
    ctx_size: usize,
    cmd_ring: Ring,
    event_ring: Ring,
    erst_phys: u64,
    dcbaa_phys: u64,
    dma: DmaAlloc,
    devices: [Option<UsbDevice>; XHCI_MAX_DEVS],
    pending: [Option<Pending>; XHCI_MAX_PENDING],
    last_cmd_ptr: u64,
    last_cmd_slot: u8,
    last_cmd_code: u8,
}

unsafe impl Send for XhciState {}
unsafe impl Sync for XhciState {}

struct DmaAlloc {
    base_phys: u64,
    size: u64,
    offset: u64,
}

impl DmaAlloc {
    fn new(size: u64) -> Option<Self> {
        let base = unsafe { crate::alloc_phys_range(size) };
        if base == 0 {
            return None;
        }
        let total = align_up_u64(size, BLOCK_2M);
        let blocks = total / BLOCK_2M;
        for idx in 0..blocks {
            let phys = base + idx * BLOCK_2M;
            if unsafe { !map_kernel_block_2m_nc(phys) } {
                crate::serial_println!("[INIT] USB xHCI DMA NC map failed phys=0x{:x}", phys);
            }
        }
        Some(Self {
            base_phys: base,
            size,
            offset: 0,
        })
    }

    fn alloc(&mut self, size: u64, align: u64) -> Option<(u64, *mut u8)> {
        let aligned = if align == 0 {
            size
        } else {
            (self.base_phys + self.offset + (align - 1)) & !(align - 1)
        };
        let rel = aligned - self.base_phys;
        if rel.saturating_add(size) > self.size {
            return None;
        }
        self.offset = rel + size;
        let virt = phys_to_virt(aligned);
        Some((aligned, virt))
    }
}

static XHCI_READY: AtomicBool = AtomicBool::new(false);
static XHCI: Mutex<Option<XhciState>> = Mutex::new(None);
static POLL_TICK: AtomicU32 = AtomicU32::new(0);
static PENDING_FULL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static PENDING_MISS_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

#[inline(always)]
fn mmio_read32(base: u64, offset: u64) -> u32 {
    unsafe { ptr::read_volatile((phys_to_virt(base + offset)) as *const u32) }
}

#[inline(always)]
fn mmio_write32(base: u64, offset: u64, value: u32) {
    unsafe { ptr::write_volatile((phys_to_virt(base + offset)) as *mut u32, value) };
}

#[inline(always)]
fn mmio_write64(base: u64, offset: u64, value: u64) {
    unsafe { ptr::write_volatile((phys_to_virt(base + offset)) as *mut u64, value) };
}

impl Ring {
    fn new(trbs_phys: u64, trbs: *mut Trb, size: usize) -> Self {
        let cycle = 1;
        unsafe {
            ptr::write_bytes(trbs as *mut u8, 0, size * size_of::<Trb>());
            dma_sync_for_device(trbs as *mut u8, size * size_of::<Trb>());
        }
        let mut ring = Self {
            trbs_phys,
            trbs,
            size,
            enqueue: 0,
            cycle,
        };
        ring.write_link();
        ring
    }

    fn write_link(&mut self) {
        let link_idx = self.size - 1;
        let link_ptr = unsafe { self.trbs.add(link_idx) };
        unsafe {
            ptr::write_volatile(
                link_ptr,
                Trb {
                    parameter: self.trbs_phys,
                    status: 0,
                    control: (TRB_TYPE_LINK << 10) | ((self.cycle as u32) & 1) | (1 << 1),
                },
            );
            dma_sync_for_device(link_ptr as *mut u8, size_of::<Trb>());
        }
    }

    fn push(&mut self, trb: Trb) -> u64 {
        if self.enqueue >= self.size - 1 {
            self.enqueue = 0;
            self.cycle ^= 1;
            self.write_link();
        }
        let ptr = unsafe { self.trbs.add(self.enqueue) };
        let phys = self.trbs_phys + (self.enqueue as u64 * size_of::<Trb>() as u64);
        let control = (trb.control & !1) | (self.cycle as u32 & 1);
        unsafe {
            ptr::write_volatile(ptr, Trb { control, ..trb });
            dma_sync_for_device(ptr as *mut u8, size_of::<Trb>());
        }
        self.enqueue += 1;
        phys
    }

    fn pop_event(&mut self) -> Option<Trb> {
        let ptr = unsafe { self.trbs.add(self.enqueue) };
        unsafe {
            dma_sync_for_cpu(ptr as *const u8, size_of::<Trb>());
        }
        let trb = unsafe { ptr::read_volatile(ptr) };
        let cycle = (trb.control & 1) as u8;
        if cycle != self.cycle {
            return None;
        }
        self.enqueue += 1;
        if self.enqueue >= self.size {
            self.enqueue = 0;
            self.cycle ^= 1;
        }
        Some(trb)
    }

    fn reset(&mut self) {
        self.enqueue = 0;
        self.cycle = 1;
        unsafe {
            ptr::write_bytes(self.trbs as *mut u8, 0, self.size * size_of::<Trb>());
            dma_sync_for_device(self.trbs as *mut u8, self.size * size_of::<Trb>());
        }
        self.write_link();
    }
}

impl XhciState {
    fn init_controller(&mut self) -> bool {
        let usbcmd = mmio_read32(self.op_base, 0x00);
        if usbcmd & USB_CMD_RESET == 0 {
            mmio_write32(self.op_base, 0x00, usbcmd | USB_CMD_RESET);
        }
        for _ in 0..100_000 {
            if mmio_read32(self.op_base, 0x00) & USB_CMD_RESET == 0 {
                break;
            }
        }
        let hcs1 = mmio_read32(self.mmio_base, 0x04);
        self.max_ports = ((hcs1 >> 24) & 0xff) as u8;
        let max_slots = (hcs1 & 0xff) as u8;
        let hcc1 = mmio_read32(self.mmio_base, 0x10);
        let ctx64 = ((hcc1 >> 2) & 1) != 0;
        self.ctx_size = if ctx64 { 64 } else { 32 };

        mmio_write32(self.op_base, 0x08, 1);
        mmio_write32(self.op_base, 0x38, max_slots as u32);

        mmio_write64(self.op_base, 0x30, self.dcbaa_phys);
        mmio_write64(
            self.op_base,
            0x18,
            self.cmd_ring.trbs_phys | (self.cmd_ring.cycle as u64),
        );

        mmio_write32(self.rt_base, 0x28, 1);
        mmio_write64(self.rt_base, 0x30, self.erst_phys);
        mmio_write64(self.rt_base, 0x38, self.event_ring.trbs_phys);

        let mut cmd = mmio_read32(self.op_base, 0x00);
        cmd |= USB_CMD_RUN;
        mmio_write32(self.op_base, 0x00, cmd);
        for _ in 0..100_000 {
            if mmio_read32(self.op_base, 0x04) & USB_STS_HCH == 0 {
                break;
            }
        }
        true
    }

    fn doorbell_cmd(&self) {
        mmio_write32(self.db_base, 0x0, 0);
    }

    fn doorbell_slot(&self, slot: u8, target: u8) {
        let val = target as u32;
        let offs = (slot as u64) * 4;
        mmio_write32(self.db_base, offs, val);
    }

    fn submit_cmd(&mut self, trb: Trb) -> u64 {
        let ptr = self.cmd_ring.push(trb);
        self.doorbell_cmd();
        ptr
    }

    fn poll_events(&mut self) {
        let mut consumed = 0u32;
        while let Some(ev) = self.event_ring.pop_event() {
            consumed = consumed.wrapping_add(1);
            let evt_type = (ev.control >> 10) & 0x3f;
            match evt_type {
                TRB_TYPE_COMMAND_COMPLETION => {
                    let ptr = ev.parameter;
                    self.last_cmd_ptr = ptr;
                    self.last_cmd_slot = ((ev.control >> 24) & 0xff) as u8;
                    self.last_cmd_code = ((ev.status >> 24) & 0xff) as u8;
                    self.pending_complete(ptr);
                }
                TRB_TYPE_TRANSFER_EVENT => {
                    let ptr = ev.parameter;
                    self.handle_transfer(ptr, ev);
                }
                _ => {}
            }
        }
        if consumed > 0 {
            let deq = self.event_ring.trbs_phys
                + (self.event_ring.enqueue as u64 * size_of::<Trb>() as u64);
            mmio_write64(self.rt_base, 0x38, deq | (1 << 3));
        }
        self.process_recoveries();
    }

    fn pending_complete(&mut self, trb_ptr: u64) {
        for slot in self.pending.iter_mut() {
            if let Some(p) = slot.as_ref() {
                if p.trb_ptr == trb_ptr {
                    *slot = None;
                    break;
                }
            }
        }
    }

    fn pending_exists(&self, trb_ptr: u64) -> bool {
        self.pending
            .iter()
            .any(|p| p.as_ref().map(|x| x.trb_ptr == trb_ptr).unwrap_or(false))
    }

    fn wait_cmd_complete(&mut self, trb_ptr: u64) -> Option<u8> {
        for _ in 0..100_000 {
            self.poll_events();
            if self.last_cmd_ptr == trb_ptr && !self.pending_exists(trb_ptr) {
                return Some(self.last_cmd_code);
            }
        }
        None
    }

    fn wait_transfer_complete(&mut self, trb_ptr: u64) -> bool {
        for _ in 0..100_000 {
            self.poll_events();
            if !self.pending_exists(trb_ptr) {
                return true;
            }
        }
        false
    }

    fn track_pending(&mut self, trb_ptr: u64, dev_idx: usize, kind: PendingKind) {
        for slot in self.pending.iter_mut() {
            if slot.is_none() {
                *slot = Some(Pending {
                    trb_ptr,
                    dev_idx,
                    kind,
                });
                return;
            }
        }
        let sample = PENDING_FULL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 8 || sample.is_power_of_two() {
            crate::serial_println!(
                "[INIT] USB xHCI pending full kind={:?} dev_idx={} ptr=0x{:x} sample={}",
                kind,
                dev_idx,
                trb_ptr,
                sample + 1
            );
        }
    }

    fn handle_transfer(&mut self, trb_ptr: u64, ev: Trb) {
        let code = ((ev.status >> 24) & 0xff) as u8;
        if code != TRB_CC_SUCCESS && code != TRB_CC_SHORT_PACKET {
            let slot = (ev.control >> 24) & 0xff;
            crate::serial_println!(
                "[INIT] USB xHCI transfer err code=0x{:02x} slot={} ptr=0x{:x} status=0x{:08x}",
                code,
                slot,
                trb_ptr,
                ev.status
            );
        }
        let mut dev_idx = None;
        let mut kind = None;
        for slot in self.pending.iter_mut() {
            if let Some(p) = slot.as_ref() {
                if p.trb_ptr == trb_ptr {
                    dev_idx = Some(p.dev_idx);
                    kind = Some(p.kind);
                    *slot = None;
                    break;
                }
            }
        }
        if dev_idx.is_none() {
            let slot_id = ((ev.control >> 24) & 0xff) as u8;
            let ep_id = ((ev.control >> 16) & 0x1f) as u8;
            let mut fallback_idx = None;
            for (idx, dev_opt) in self.devices.iter().enumerate() {
                let Some(dev) = dev_opt.as_ref() else {
                    continue;
                };
                if dev.slot_id != slot_id {
                    continue;
                }
                let Some(hid) = dev.hid.as_ref() else {
                    continue;
                };
                let hid_ep = endpoint_context_index(hid.ep_addr) as u8;
                if hid_ep == ep_id {
                    fallback_idx = Some(idx);
                    break;
                }
            }
            if let Some(idx) = fallback_idx {
                dev_idx = Some(idx);
                kind = Some(PendingKind::Interrupt);
                self.clear_pending_interrupt(idx);
                let sample = PENDING_MISS_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                if sample < 8 || sample.is_power_of_two() {
                    crate::serial_println!(
                        "[INIT] USB xHCI transfer fallback slot={} ep={} ptr=0x{:x} sample={}",
                        slot_id,
                        ep_id,
                        trb_ptr,
                        sample + 1
                    );
                }
            }
        }
        let Some(dev_idx) = dev_idx else {
            return;
        };
        let Some(kind) = kind else {
            return;
        };
        let dev = match self.devices.get_mut(dev_idx).and_then(|d| d.as_mut()) {
            Some(d) => d,
            None => return,
        };
        if matches!(kind, PendingKind::Interrupt) {
            if let Some(hid) = dev.hid.as_mut() {
                let len = ev.status & 0x00ff_ffff;
                if !hid.report_seen {
                    crate::serial_println!(
                        "[INIT] USB HID {} transfer_event code=0x{:02x} len={} ptr=0x{:x}",
                        hid_kind_label(hid.kind),
                        code,
                        len,
                        trb_ptr
                    );
                }
                if code == TRB_CC_SUCCESS || code == TRB_CC_SHORT_PACKET {
                    hid.err_count = 0;
                    hid.last_ok_tick = POLL_TICK.load(Ordering::Relaxed);
                    unsafe {
                        dma_sync_for_cpu(hid.ep.buf, hid.report_len);
                        let buf = core::slice::from_raw_parts(hid.ep.buf, hid.report_len);
                        log_hid_report(hid, buf);
                        match hid.kind {
                            HidKind::Keyboard => process_keyboard_report(hid, buf),
                            HidKind::Mouse => process_mouse_report(hid, buf),
                            HidKind::Tablet => process_tablet_report(hid, buf),
                        }
                    }
                    self.queue_interrupt_in(dev_idx);
                } else {
                    self.note_interrupt_error(dev_idx, code, len);
                }
            }
        }
    }

    fn queue_interrupt_in(&mut self, dev_idx: usize) {
        self.clear_pending_interrupt(dev_idx);
        let (ptr, slot_id, doorbell) = {
            let dev = match self.devices.get_mut(dev_idx).and_then(|d| d.as_mut()) {
                Some(d) => d,
                None => return,
            };
            let hid = match dev.hid.as_mut() {
                Some(h) => h,
                None => return,
            };
            if !hid.irq_armed {
                hid.irq_armed = true;
                crate::serial_println!(
                    "[INIT] USB HID {} irq_in armed len={} target={}",
                    hid_kind_label(hid.kind),
                    hid.report_len,
                    hid.doorbell_target
                );
            }
            let trb = Trb {
                parameter: hid.ep.buf_phys,
                status: hid.ep.buf_len as u32,
                control: (TRB_TYPE_NORMAL << 10) | (1 << 5),
            };
            let ptr = hid.ep.ring.push(trb);
            crate::serial_println!(
                "[INIT] USB HID {} irq_in queued ptr=0x{:x} db_target={}",
                hid_kind_label(hid.kind),
                ptr,
                hid.doorbell_target
            );
            (ptr, dev.slot_id, hid.doorbell_target)
        };
        self.track_pending(ptr, dev_idx, PendingKind::Interrupt);
        self.doorbell_slot(slot_id, doorbell);
    }

    fn note_interrupt_error(&mut self, dev_idx: usize, code: u8, len: u32) {
        let tick = POLL_TICK.load(Ordering::Relaxed);
        let dev = match self.devices.get_mut(dev_idx).and_then(|d| d.as_mut()) {
            Some(d) => d,
            None => return,
        };
        let hid = match dev.hid.as_mut() {
            Some(h) => h,
            None => return,
        };
        hid.err_count = hid.err_count.saturating_add(1);
        hid.last_err_tick = tick;
        hid.last_err_code = code;
        crate::serial_println!(
            "[INIT] USB HID {} irq_in err code=0x{:02x} len={} err_count={}",
            hid_kind_label(hid.kind),
            code,
            len,
            hid.err_count
        );
        if code == TRB_CC_STALL || hid.err_count >= 3 {
            if tick >= hid.recover_backoff_until {
                hid.recover_pending = true;
                hid.recover_backoff_until = tick.wrapping_add(400);
            }
            return;
        }
        self.queue_interrupt_in(dev_idx);
    }

    fn process_recoveries(&mut self) {
        let tick = POLL_TICK.load(Ordering::Relaxed);
        let mut recover_list = [0usize; XHCI_MAX_DEVS];
        let mut recover_len = 0usize;
        for (dev_idx, dev_opt) in self.devices.iter_mut().enumerate() {
            let Some(dev) = dev_opt.as_mut() else {
                continue;
            };
            let Some(hid) = dev.hid.as_mut() else {
                continue;
            };
            if !hid.recover_pending {
                continue;
            }
            if tick < hid.recover_backoff_until {
                continue;
            }
            hid.recover_pending = false;
            if recover_len < recover_list.len() {
                recover_list[recover_len] = dev_idx;
                recover_len += 1;
            }
        }
        for dev_idx in recover_list.iter().take(recover_len).copied() {
            self.recover_interrupt_endpoint(dev_idx);
        }
    }

    fn recover_interrupt_endpoint(&mut self, dev_idx: usize) {
        let mut dev = match self.devices.get_mut(dev_idx).and_then(|d| d.take()) {
            Some(d) => d,
            None => return,
        };
        let (slot_id, ep_addr, ep_mps, ep_interval, label) = {
            let hid = match dev.hid.as_mut() {
                Some(h) => h,
                None => {
                    self.devices[dev_idx] = Some(dev);
                    return;
                }
            };
            crate::serial_println!(
                "[INIT] USB HID {} recover start code=0x{:02x}",
                hid_kind_label(hid.kind),
                hid.last_err_code
            );
            hid.ep.ring.reset();
            hid.irq_armed = false;
            (
                dev.slot_id,
                hid.ep_addr,
                hid.ep_mps,
                hid.ep_interval,
                hid_kind_label(hid.kind),
            )
        };
        self.clear_pending_interrupt(dev_idx);
        let clear_ok = self.clear_endpoint_halt(&mut dev, ep_addr);
        if clear_ok {
            crate::serial_println!(
                "[INIT] USB HID {} clear_halt ok ep=0x{:02x}",
                label,
                ep_addr
            );
        } else {
            crate::serial_println!(
                "[INIT] USB HID {} clear_halt failed ep=0x{:02x}",
                label,
                ep_addr
            );
        }
        let dci = endpoint_context_index(ep_addr) as u8;
        match self.reset_endpoint(slot_id, dci) {
            Some(TRB_CC_SUCCESS) => {
                crate::serial_println!(
                    "[INIT] USB xHCI reset_endpoint ok slot={} dci={}",
                    slot_id,
                    dci
                );
            }
            Some(code) => {
                crate::serial_println!(
                    "[INIT] USB xHCI reset_endpoint failed slot={} dci={} code=0x{:02x}",
                    slot_id,
                    dci,
                    code
                );
            }
            None => {
                crate::serial_println!(
                    "[INIT] USB xHCI reset_endpoint timeout slot={} dci={}",
                    slot_id,
                    dci
                );
            }
        }
        let (input_ctx_phys, input_ctx) = match self.alloc_input_context() {
            Some(v) => v,
            None => return,
        };
        if !self.build_configure_context(input_ctx, &dev, ep_addr, ep_mps, ep_interval) {
            crate::serial_println!(
                "[INIT] USB HID {} recover configure_ctx failed ep=0x{:02x}",
                label,
                ep_addr
            );
            self.devices[dev_idx] = Some(dev);
            return;
        }
        if !self.configure_endpoint(slot_id, input_ctx_phys) {
            crate::serial_println!(
                "[INIT] USB xHCI recover configure_endpoint failed slot={}",
                slot_id
            );
            self.devices[dev_idx] = Some(dev);
            return;
        }
        crate::serial_println!(
            "[INIT] USB xHCI recover configure_endpoint ok slot={}",
            slot_id
        );
        self.devices[dev_idx] = Some(dev);
        self.queue_interrupt_in(dev_idx);
    }

    fn clear_pending_interrupt(&mut self, dev_idx: usize) {
        for slot in self.pending.iter_mut() {
            if let Some(p) = slot.as_ref() {
                if p.dev_idx == dev_idx && matches!(p.kind, PendingKind::Interrupt) {
                    *slot = None;
                }
            }
        }
    }

    fn enable_slot(&mut self) -> Option<u8> {
        let trb = Trb {
            parameter: 0,
            status: 0,
            control: (TRB_TYPE_ENABLE_SLOT << 10),
        };
        let ptr = self.submit_cmd(trb);
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        let code = self.wait_cmd_complete(ptr)?;
        if code != 1 {
            crate::serial_println!("[INIT] USB xHCI enable slot failed code=0x{:02x}", code);
            return None;
        }
        Some(self.last_cmd_slot)
    }

    fn address_device(&mut self, slot_id: u8, input_ctx_phys: u64) -> Option<u8> {
        let trb = Trb {
            parameter: input_ctx_phys,
            status: 0,
            control: (TRB_TYPE_ADDRESS_DEVICE << 10) | ((slot_id as u32) << 24),
        };
        let ptr = self.submit_cmd(trb);
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        self.wait_cmd_complete(ptr)
    }

    fn configure_endpoint(&mut self, slot_id: u8, input_ctx_phys: u64) -> bool {
        let trb = Trb {
            parameter: input_ctx_phys,
            status: 0,
            control: (TRB_TYPE_CONFIGURE_ENDPOINT << 10) | ((slot_id as u32) << 24),
        };
        let ptr = self.submit_cmd(trb);
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        match self.wait_cmd_complete(ptr) {
            Some(1) => {
                crate::serial_println!(
                    "[INIT] USB xHCI configure_endpoint ok slot={} ctx=0x{:x}",
                    slot_id,
                    input_ctx_phys
                );
                true
            }
            Some(code) => {
                crate::serial_println!(
                    "[INIT] USB xHCI configure_endpoint failed slot={} code=0x{:02x}",
                    slot_id,
                    code
                );
                false
            }
            None => {
                crate::serial_println!(
                    "[INIT] USB xHCI configure_endpoint timeout slot={}",
                    slot_id
                );
                false
            }
        }
    }

    fn reset_endpoint(&mut self, slot_id: u8, dci: u8) -> Option<u8> {
        let trb = Trb {
            parameter: 0,
            status: (dci as u32) << 16,
            control: (TRB_TYPE_RESET_ENDPOINT << 10) | ((slot_id as u32) << 24),
        };
        let ptr = self.submit_cmd(trb);
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        self.wait_cmd_complete(ptr)
    }

    fn evaluate_context(&mut self, slot_id: u8, input_ctx_phys: u64) -> bool {
        let trb = Trb {
            parameter: input_ctx_phys,
            status: 0,
            control: (TRB_TYPE_EVALUATE_CONTEXT << 10) | ((slot_id as u32) << 24),
        };
        let ptr = self.submit_cmd(trb);
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        matches!(self.wait_cmd_complete(ptr), Some(1))
    }

    fn portsc(&self, port: u8) -> u32 {
        // Port Register Set is 1-based; port1 is at 0x400.
        let idx = port.saturating_sub(1) as u64;
        let offs = 0x400 + (idx * 0x10);
        mmio_read32(self.op_base, offs)
    }

    fn reset_port(&self, port: u8) -> bool {
        let idx = port.saturating_sub(1) as u64;
        let offs = 0x400 + (idx * 0x10);
        let mut val = self.portsc(port);
        if (val & PORTSC_CCS) == 0 {
            return false;
        }
        val |= PORTSC_PR;
        mmio_write32(self.op_base, offs, val);
        for _ in 0..100_000 {
            let v = self.portsc(port);
            if (v & PORTSC_PR) == 0 && (v & PORTSC_PED) != 0 {
                return true;
            }
        }
        false
    }

    fn setup_device(&mut self, port: u8, dev_idx: usize) {
        if dev_idx >= XHCI_MAX_DEVS {
            return;
        }
        if !self.reset_port(port) {
            crate::serial_println!(
                "[INIT] USB xHCI port reset failed port={} portsc=0x{:08x}",
                port,
                self.portsc(port)
            );
            return;
        }
        let post = self.portsc(port);
        if (post & (PORTSC_CCS | PORTSC_PED)) != (PORTSC_CCS | PORTSC_PED) {
            crate::serial_println!(
                "[INIT] USB xHCI skip port={} post-reset portsc=0x{:08x}",
                port,
                post
            );
            return;
        }
        let speed = ((self.portsc(port) >> PORTSC_SPEED_SHIFT) & 0xf) as u8;
        let default_mps = match speed {
            3 => 64,      // high-speed
            4 | 5 => 512, // superspeed
            _ => 8,       // full/low
        };
        let slot_id = match self.enable_slot() {
            Some(id) => id,
            None => return,
        };
        let (input_ctx_phys, input_ctx) = match self.alloc_input_context() {
            Some(v) => v,
            None => return,
        };
        let (dev_ctx_phys, dev_ctx) = match self.alloc_device_context() {
            Some(v) => v,
            None => return,
        };
        unsafe {
            ptr::write_bytes(dev_ctx, 0, self.ctx_size * 32);
            dma_sync_for_device(dev_ctx, self.ctx_size * 32);
        }
        let ep0 = match self.alloc_ring(XHCI_RING_TRBS) {
            Some(r) => r,
            None => return,
        };
        self.set_dcbaa(slot_id, dev_ctx_phys);
        self.build_address_context(input_ctx, port, speed, default_mps, ep0.trbs_phys);
        match self.address_device(slot_id, input_ctx_phys) {
            Some(1) => {}
            Some(code) => {
                crate::serial_println!(
                    "[INIT] USB xHCI address device failed port={} slot={} code=0x{:02x} portsc=0x{:08x}",
                    port,
                    slot_id,
                    code,
                    self.portsc(port)
                );
                return;
            }
            None => {
                crate::serial_println!(
                    "[INIT] USB xHCI address device timeout port={} slot={} portsc=0x{:08x}",
                    port,
                    slot_id,
                    self.portsc(port)
                );
                return;
            }
        }

        let mut dev = UsbDevice {
            slot_id,
            port_id: port,
            speed,
            ep0,
            max_packet0: default_mps,
            iface_num: 0,
            hid: None,
        };

        if !self.init_device_descriptors(&mut dev, input_ctx_phys, input_ctx) {
            crate::serial_println!("[INIT] USB xHCI descriptor init failed port={}", port);
            return;
        }
        self.devices[dev_idx] = Some(dev);
        self.queue_interrupt_in(dev_idx);
    }

    fn init_device_descriptors(
        &mut self,
        dev: &mut UsbDevice,
        input_ctx_phys: u64,
        input_ctx: *mut u8,
    ) -> bool {
        let mut dev_desc = [0u8; 18];
        let get_device_8 = ControlRequest {
            bm: USB_REQ_TYPE_IN,
            req: USB_REQ_GET_DESCRIPTOR,
            value: USB_DESC_DEVICE,
            index: 0,
            len: 8,
        };
        if !self.control_read(dev, get_device_8, &mut dev_desc[..8]) {
            crate::serial_println!(
                "[INIT] USB xHCI desc get_device_8 failed port={}",
                dev.port_id
            );
            return false;
        }
        let max_packet = dev_desc[7].max(8) as u16;
        dev.max_packet0 = max_packet;
        self.build_address_context(
            input_ctx,
            dev.port_id,
            dev.speed,
            max_packet,
            dev.ep0.trbs_phys,
        );
        let _ = self.evaluate_context(dev.slot_id, input_ctx_phys);
        let get_device = ControlRequest {
            bm: USB_REQ_TYPE_IN,
            req: USB_REQ_GET_DESCRIPTOR,
            value: USB_DESC_DEVICE,
            index: 0,
            len: 18,
        };
        if !self.control_read(dev, get_device, &mut dev_desc) {
            crate::serial_println!(
                "[INIT] USB xHCI desc get_device_18 failed port={}",
                dev.port_id
            );
            return false;
        }
        let mut cfg_hdr = [0u8; 9];
        let get_cfg_9 = ControlRequest {
            bm: USB_REQ_TYPE_IN,
            req: USB_REQ_GET_DESCRIPTOR,
            value: USB_DESC_CONFIG,
            index: 0,
            len: 9,
        };
        if !self.control_read(dev, get_cfg_9, &mut cfg_hdr) {
            crate::serial_println!("[INIT] USB xHCI desc get_cfg_9 failed port={}", dev.port_id);
            return false;
        }
        let total_len = u16::from_le_bytes([cfg_hdr[2], cfg_hdr[3]]) as usize;
        if !(9..=256).contains(&total_len) {
            return false;
        }
        let mut cfg_buf = [0u8; 256];
        let get_cfg_all = ControlRequest {
            bm: USB_REQ_TYPE_IN,
            req: USB_REQ_GET_DESCRIPTOR,
            value: USB_DESC_CONFIG,
            index: 0,
            len: total_len as u16,
        };
        if !self.control_read(dev, get_cfg_all, &mut cfg_buf[..total_len]) {
            crate::serial_println!(
                "[INIT] USB xHCI desc get_cfg_all failed port={}",
                dev.port_id
            );
            return false;
        }
        let (iface, ep_addr, ep_mps, ep_interval, hid_kind, report_desc_len) =
            match parse_hid_interface(&cfg_buf[..total_len]) {
                Some(v) => v,
                None => {
                    crate::serial_println!("[INIT] USB xHCI no HID interface");
                    return false;
                }
            };
        let kind_label = match hid_kind {
            HidKind::Keyboard => "keyboard",
            HidKind::Mouse => "mouse",
            HidKind::Tablet => "tablet",
        };
        let interval = xhci_interval(dev.speed, ep_interval);
        crate::serial_println!(
            "[INIT] USB HID {} iface={} ep=0x{:02x} mps={} interval={} (bInterval={} speed={})",
            kind_label,
            iface,
            ep_addr,
            ep_mps,
            interval,
            ep_interval,
            dev.speed
        );
        dev.iface_num = iface;
        let cfg_value = cfg_buf[5];
        let set_cfg = ControlRequest {
            bm: 0,
            req: USB_REQ_SET_CONFIGURATION,
            value: cfg_value as u16,
            index: 0,
            len: 0,
        };
        let _ = self.control_write(dev, set_cfg, &[]);
        if matches!(hid_kind, HidKind::Keyboard | HidKind::Mouse) {
            let set_protocol = ControlRequest {
                bm: USB_REQ_TYPE_CLASS | USB_REQ_RECIP_IFACE,
                req: USB_REQ_SET_PROTOCOL,
                value: HID_PROTOCOL_BOOT as u16,
                index: iface as u16,
                len: 0,
            };
            let ok = self.control_write(dev, set_protocol, &[]);
            if ok {
                crate::serial_println!("[INIT] USB HID set_protocol ok iface={}", iface);
            } else {
                crate::serial_println!("[INIT] USB HID set_protocol failed iface={}", iface);
            }
        }
        let idle_rate = 0u8;
        let idle_value = 0u16;
        let set_idle = ControlRequest {
            bm: USB_REQ_TYPE_CLASS | USB_REQ_RECIP_IFACE,
            req: USB_REQ_SET_IDLE,
            value: idle_value,
            index: iface as u16,
            len: 0,
        };
        let ok = self.control_write(dev, set_idle, &[]);
        if ok {
            crate::serial_println!(
                "[INIT] USB HID set_idle ok iface={} rate={}",
                iface,
                idle_rate
            );
        } else {
            crate::serial_println!("[INIT] USB HID set_idle failed iface={}", iface);
        }
        if let Some(mut report_len) = report_desc_len {
            if report_len == 0 {
                report_len = ep_mps;
            }
            let max_len = 512u16;
            if report_len > max_len {
                report_len = max_len;
            }
            let mut report_buf = [0u8; 512];
            let get_report = ControlRequest {
                bm: USB_REQ_TYPE_IN | USB_REQ_RECIP_IFACE,
                req: USB_REQ_GET_DESCRIPTOR,
                value: USB_DESC_REPORT,
                index: iface as u16,
                len: report_len,
            };
            let ok = self.control_read(dev, get_report, &mut report_buf[..report_len as usize]);
            if ok {
                let b0 = report_buf.first().copied().unwrap_or(0);
                let b1 = report_buf.get(1).copied().unwrap_or(0);
                let b2 = report_buf.get(2).copied().unwrap_or(0);
                let b3 = report_buf.get(3).copied().unwrap_or(0);
                crate::serial_println!(
                    "[INIT] USB HID report_desc ok iface={} len={} b0=0x{:02x} b1=0x{:02x} b2=0x{:02x} b3=0x{:02x}",
                    iface,
                    report_len,
                    b0,
                    b1,
                    b2,
                    b3
                );
            } else {
                crate::serial_println!(
                    "[INIT] USB HID report_desc failed iface={} len={}",
                    iface,
                    report_len
                );
            }
        } else {
            crate::serial_println!("[INIT] USB HID report_desc missing iface={}", iface);
        }
        let ep_ring = match self.alloc_ring(XHCI_RING_TRBS) {
            Some(r) => r,
            None => return false,
        };
        let report_len = ep_mps as usize;
        let (buf_phys, buf) = match self.dma.alloc(report_len as u64, 64) {
            Some(v) => v,
            None => return false,
        };
        let doorbell_target = endpoint_doorbell_target(ep_addr);
        let hid = HidState {
            kind: hid_kind,
            ep_addr,
            ep_mps,
            ep_interval: interval,
            ep: Endpoint {
                ring: ep_ring,
                buf_phys,
                buf,
                buf_len: report_len,
            },
            doorbell_target,
            last_keys: [0u8; 6],
            last_mods: 0,
            last_x: 0,
            last_y: 0,
            tablet_accum_x: 0,
            tablet_accum_y: 0,
            tablet_inited: false,
            report_len,
            report_count: 0,
            report_seen: false,
            report_nonzero: false,
            irq_armed: false,
            err_count: 0,
            last_ok_tick: 0,
            last_err_tick: 0,
            recover_backoff_until: 0,
            recover_pending: false,
            last_err_code: 0,
            kbd_log_count: 0,
            kbd_send_log_count: 0,
            kbd_same_run: 0,
        };
        dev.hid = Some(hid);
        if !self.build_configure_context(input_ctx, dev, ep_addr, ep_mps, interval) {
            return false;
        }
        if !self.configure_endpoint(dev.slot_id, input_ctx_phys) {
            return false;
        }
        true
    }

    fn control_read(
        &mut self,
        dev: &mut UsbDevice,
        request: ControlRequest,
        buf: &mut [u8],
    ) -> bool {
        let ControlRequest {
            bm,
            req,
            value,
            index,
            len,
        } = request;
        if len as usize > buf.len() {
            return false;
        }
        let (buf_phys, buf_ptr) = match self.dma.alloc(len as u64, 64) {
            Some(v) => v,
            None => return false,
        };
        let setup = build_setup_packet(bm, req, value, index, len);
        let setup_trb = Trb {
            parameter: setup,
            status: 8,
            control: (TRB_TYPE_SETUP_STAGE << 10) | (1 << 6) | (1 << 4) | (2 << 16),
        };
        let data_trb = Trb {
            parameter: buf_phys,
            status: len as u32,
            control: (TRB_TYPE_DATA_STAGE << 10) | (1 << 4) | (1 << 16),
        };
        let status_trb = Trb {
            parameter: 0,
            status: 0,
            control: (TRB_TYPE_STATUS_STAGE << 10) | (1 << 5),
        };
        let ptr = self.ep0_submit(dev, setup_trb, data_trb, status_trb);
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        if !self.wait_transfer_complete(ptr) {
            return false;
        }
        unsafe {
            dma_sync_for_cpu(buf_ptr, len as usize);
        }
        unsafe {
            ptr::copy_nonoverlapping(buf_ptr, buf.as_mut_ptr(), len as usize);
        }
        true
    }

    fn control_write(&mut self, dev: &mut UsbDevice, request: ControlRequest, data: &[u8]) -> bool {
        let ControlRequest {
            bm,
            req,
            value,
            index,
            len,
        } = request;
        let setup = build_setup_packet(bm, req, value, index, len);
        let trt = if len > 0 { 3 } else { 0 };
        let setup_trb = Trb {
            parameter: setup,
            status: 8,
            control: (TRB_TYPE_SETUP_STAGE << 10) | (1 << 6) | (1 << 4) | (trt << 16),
        };
        let mut data_trb = Trb {
            parameter: 0,
            status: 0,
            control: 0,
        };
        if len > 0 {
            let (buf_phys, buf_ptr) = match self.dma.alloc(len as u64, 64) {
                Some(v) => v,
                None => return false,
            };
            unsafe {
                ptr::copy_nonoverlapping(data.as_ptr(), buf_ptr, len as usize);
            }
            unsafe {
                dma_sync_for_device(buf_ptr, len as usize);
            }
            data_trb = Trb {
                parameter: buf_phys,
                status: len as u32,
                control: (TRB_TYPE_DATA_STAGE << 10) | (1 << 4),
            };
        }
        let status_trb = Trb {
            parameter: 0,
            status: 0,
            control: (TRB_TYPE_STATUS_STAGE << 10) | (1 << 5) | (1 << 16),
        };
        let ptr = if len > 0 {
            self.ep0_submit(dev, setup_trb, data_trb, status_trb)
        } else {
            self.ep0_submit_no_data(dev, setup_trb, status_trb)
        };
        self.track_pending(ptr, 0, PendingKind::Ctrl);
        self.wait_transfer_complete(ptr)
    }

    fn clear_endpoint_halt(&mut self, dev: &mut UsbDevice, ep_addr: u8) -> bool {
        let clear_halt = ControlRequest {
            bm: USB_REQ_RECIP_ENDPOINT,
            req: USB_REQ_CLEAR_FEATURE,
            value: USB_FEATURE_ENDPOINT_HALT,
            index: ep_addr as u16,
            len: 0,
        };
        self.control_write(dev, clear_halt, &[])
    }

    fn ep0_submit(&mut self, dev: &mut UsbDevice, setup: Trb, data: Trb, status: Trb) -> u64 {
        let _ = dev.ep0.push(setup);
        let _ = dev.ep0.push(data);
        let ptr = dev.ep0.push(status);
        self.doorbell_slot(dev.slot_id, 1);
        ptr
    }

    fn ep0_submit_no_data(&mut self, dev: &mut UsbDevice, setup: Trb, status: Trb) -> u64 {
        let _ = dev.ep0.push(setup);
        let ptr = dev.ep0.push(status);
        self.doorbell_slot(dev.slot_id, 1);
        ptr
    }

    fn alloc_ring(&mut self, trbs: usize) -> Option<Ring> {
        let bytes = (trbs * size_of::<Trb>()) as u64;
        let (phys, ptr) = self.dma.alloc(bytes, 64)?;
        Some(Ring::new(phys, ptr as *mut Trb, trbs))
    }

    fn alloc_input_context(&mut self) -> Option<(u64, *mut u8)> {
        let bytes = (self.ctx_size * 33) as u64;
        self.dma.alloc(bytes, 64)
    }

    fn alloc_device_context(&mut self) -> Option<(u64, *mut u8)> {
        let bytes = (self.ctx_size * 32) as u64;
        self.dma.alloc(bytes, 64)
    }

    fn set_dcbaa(&self, slot_id: u8, dev_ctx_phys: u64) {
        let ptr = phys_to_virt(self.dcbaa_phys) as *mut u64;
        unsafe {
            let entry = ptr.add(slot_id as usize);
            ptr::write_volatile(entry, dev_ctx_phys);
            dma_sync_for_device(entry as *mut u8, size_of::<u64>());
        }
    }

    fn build_address_context(
        &self,
        input_ctx: *mut u8,
        port: u8,
        speed: u8,
        max_packet: u16,
        ep0_ring: u64,
    ) {
        unsafe {
            ptr::write_bytes(input_ctx, 0, self.ctx_size * 33);
        }
        let ctrl = input_ctx as *mut u32;
        unsafe {
            // Add Context Flags are at dword1 for both 32/64-byte contexts.
            ptr::write_volatile(ctrl.add(1), 0x3);
        }
        let slot = unsafe { input_ctx.add(self.ctx_size) } as *mut u32;
        let mut dw0 = (speed as u32) << SLOT_CTX_SPEED_SHIFT;
        dw0 |= (1u32) << SLOT_CTX_ENTRIES_SHIFT;
        unsafe {
            ptr::write_volatile(slot, dw0);
        }
        unsafe {
            ptr::write_volatile(slot.add(1), (port as u32) << SLOT_CTX_PORT_SHIFT);
        }
        let ep0 = unsafe { input_ctx.add(self.ctx_size * 2) } as *mut u32;
        let dw1 = (EP_TYPE_CONTROL << EP_CTX_TYPE_SHIFT)
            | ((max_packet as u32) << EP_CTX_MAXP_SHIFT)
            | (3 << 1);
        unsafe {
            ptr::write_volatile(ep0.add(1), dw1);
        }
        unsafe {
            ptr::write_volatile(ep0.add(2), (ep0_ring as u32) | 1);
        }
        unsafe {
            ptr::write_volatile(ep0.add(3), (ep0_ring >> 32) as u32);
        }
        unsafe {
            dma_sync_for_device(input_ctx, self.ctx_size * 33);
        }
    }

    fn build_configure_context(
        &self,
        input_ctx: *mut u8,
        dev: &UsbDevice,
        ep_addr: u8,
        mps: u16,
        interval: u8,
    ) -> bool {
        unsafe {
            ptr::write_bytes(input_ctx, 0, self.ctx_size * 33);
        }
        let ctrl = input_ctx as *mut u32;
        let slot = unsafe { input_ctx.add(self.ctx_size) } as *mut u32;
        let mut dw0 = (dev.speed as u32) << SLOT_CTX_SPEED_SHIFT;
        let ep_idx = endpoint_context_index(ep_addr);
        let add_flags = (1u32 << 0) | (1u32 << ep_idx);
        unsafe {
            ptr::write_volatile(ctrl.add(1), add_flags);
        }
        dw0 |= ((ep_idx as u32) & 0x1f) << SLOT_CTX_ENTRIES_SHIFT;
        unsafe {
            ptr::write_volatile(slot, dw0);
        }
        unsafe {
            ptr::write_volatile(slot.add(1), (dev.port_id as u32) << SLOT_CTX_PORT_SHIFT);
        }
        let ep = unsafe { input_ctx.add(self.ctx_size * (ep_idx + 1)) } as *mut u32;
        let dw1 =
            (EP_TYPE_INTR_IN << EP_CTX_TYPE_SHIFT) | ((mps as u32) << EP_CTX_MAXP_SHIFT) | (3 << 1);
        unsafe {
            ptr::write_volatile(ep.add(1), dw1);
        }
        let ring_ptr = dev.hid.as_ref().map(|h| h.ep.ring.trbs_phys).unwrap_or(0);
        unsafe {
            ptr::write_volatile(ep.add(2), ring_ptr as u32 | 1);
        }
        unsafe {
            ptr::write_volatile(ep.add(3), (ring_ptr >> 32) as u32);
        }
        let dw0 = unsafe { ptr::read_volatile(ep) };
        unsafe {
            ptr::write_volatile(ep, (dw0 & 0xff00_ffff) | ((interval as u32) << 16));
        }
        let ep_dw0 = unsafe { ptr::read_volatile(ep) };
        let ep_dw1 = unsafe { ptr::read_volatile(ep.add(1)) };
        let ep_dw2 = unsafe { ptr::read_volatile(ep.add(2)) };
        let ep_dw3 = unsafe { ptr::read_volatile(ep.add(3)) };
        crate::serial_println!(
            "[INIT] USB xHCI ep_ctx ep=0x{:02x} idx={} dw0=0x{:08x} dw1=0x{:08x} dw2=0x{:08x} dw3=0x{:08x}",
            ep_addr,
            ep_idx,
            ep_dw0,
            ep_dw1,
            ep_dw2,
            ep_dw3
        );
        unsafe {
            dma_sync_for_device(input_ctx, self.ctx_size * 33);
        }
        true
    }
}

fn build_setup_packet(bm: u8, req: u8, value: u16, index: u16, len: u16) -> u64 {
    (bm as u64)
        | ((req as u64) << 8)
        | ((value as u64) << 16)
        | ((index as u64) << 32)
        | ((len as u64) << 48)
}

fn endpoint_context_index(ep_addr: u8) -> usize {
    let num = (ep_addr & 0x0f) as usize;
    let dir_in = (ep_addr & 0x80) != 0;
    if num == 0 {
        1
    } else {
        (num * 2) + if dir_in { 1 } else { 0 }
    }
}

fn endpoint_doorbell_target(ep_addr: u8) -> u8 {
    endpoint_context_index(ep_addr) as u8
}

fn xhci_interval(speed: u8, b_interval: u8) -> u8 {
    let b = b_interval.max(1);
    match speed {
        3..=5 => b.saturating_sub(1),
        _ => b,
    }
}

fn parse_hid_interface(cfg: &[u8]) -> Option<(u8, u8, u16, u8, HidKind, Option<u16>)> {
    let mut idx = 0usize;
    let mut found = None;
    let mut report_len: Option<u16> = None;
    while idx + 2 <= cfg.len() {
        let len = cfg[idx] as usize;
        if len == 0 || idx + len > cfg.len() {
            break;
        }
        let dtype = cfg[idx + 1];
        if dtype == 0x04 && len >= 9 {
            let iface = cfg[idx + 2];
            let class = cfg[idx + 5];
            let _subclass = cfg[idx + 6];
            let proto = cfg[idx + 7];
            if class == 0x03 {
                let kind = match proto {
                    HID_PROTOCOL_KEYBOARD => HidKind::Keyboard,
                    HID_PROTOCOL_MOUSE => HidKind::Mouse,
                    _ => HidKind::Tablet,
                };
                found = Some((iface, kind));
                report_len = None;
            }
        }
        if dtype == 0x21 && len >= 9 && found.is_some() {
            let desc_type = cfg[idx + 6];
            if desc_type == 0x22 {
                report_len = Some(u16::from_le_bytes([cfg[idx + 7], cfg[idx + 8]]));
            }
        }
        if dtype == 0x05 && len >= 7 {
            if let Some((iface_num, kind)) = found.take() {
                let ep_addr = cfg[idx + 2];
                let attr = cfg[idx + 3];
                if (attr & 0x3) != 0x3 || (ep_addr & 0x80) == 0 {
                    idx += len;
                    found = Some((iface_num, kind));
                    continue;
                }
                let mps = u16::from_le_bytes([cfg[idx + 4], cfg[idx + 5]]);
                let interval = cfg[idx + 6];
                return Some((iface_num, ep_addr, mps, interval, kind, report_len));
            }
        }
        idx += len;
    }
    None
}

fn hid_kind_label(kind: HidKind) -> &'static str {
    match kind {
        HidKind::Keyboard => "keyboard",
        HidKind::Mouse => "mouse",
        HidKind::Tablet => "tablet",
    }
}

fn log_hid_report(hid: &mut HidState, report: &[u8]) {
    hid.report_count = hid.report_count.wrapping_add(1);
    let mut nonzero = false;
    for &b in report.iter() {
        if b != 0 {
            nonzero = true;
            break;
        }
    }
    if !hid.report_seen {
        hid.report_seen = true;
        crate::serial_println!(
            "[INIT] USB HID {} first_report len={} content=<redacted>",
            hid_kind_label(hid.kind),
            report.len()
        );
    }
    if nonzero && !hid.report_nonzero {
        hid.report_nonzero = true;
        crate::serial_println!(
            "[INIT] USB HID {} first_nonzero len={} content=<redacted>",
            hid_kind_label(hid.kind),
            report.len()
        );
    }
    let log_mod = match hid.kind {
        HidKind::Keyboard => 64,
        _ => 256,
    };
    if hid.report_count.is_multiple_of(log_mod) {
        crate::serial_println!(
            "[INIT] USB HID {} irq_in count={}",
            hid_kind_label(hid.kind),
            hid.report_count
        );
    }
}

fn process_keyboard_report(hid: &mut HidState, report: &[u8]) {
    if report.len() < 8 {
        if hid.kbd_log_count < 4 {
            crate::serial_println!("[INIT] USB HID kbd report short len={}", report.len());
            hid.kbd_log_count = hid.kbd_log_count.saturating_add(1);
        }
        return;
    }
    let mods = report[0];
    handle_modifiers(hid, mods);
    let keys = [
        report[2], report[3], report[4], report[5], report[6], report[7],
    ];
    if mods == hid.last_mods && keys == hid.last_keys {
        hid.kbd_same_run = hid.kbd_same_run.saturating_add(1);
    } else {
        hid.kbd_same_run = 0;
    }
    let all_zero = mods == 0 && keys.iter().all(|&key| key == 0);
    if hid.kbd_same_run == 64 && !all_zero {
        crate::serial_println!(
            "[INIT] USB HID kbd report stuck same_run={} content=<redacted>",
            hid.kbd_same_run
        );
    }
    if (mods != hid.last_mods || keys != hid.last_keys) && hid.kbd_log_count < 16 {
        crate::serial_println!(
            "[INIT] USB HID kbd report#{} content=<redacted>",
            hid.report_count
        );
        hid.kbd_log_count = hid.kbd_log_count.saturating_add(1);
    }
    for key in keys.iter().copied() {
        if key == 0 {
            continue;
        }
        if !hid.last_keys.contains(&key) {
            if let Some(seq) = hid_usage_to_scancode(key) {
                if hid.kbd_send_log_count < 16 {
                    crate::serial_println!(
                        "[INIT] USB HID kbd send event=press ordinal={} content=<redacted>",
                        hid.kbd_send_log_count as u64 + 1
                    );
                    hid.kbd_send_log_count = hid.kbd_send_log_count.saturating_add(1);
                }
                send_scancode(seq, true);
            } else if hid.kbd_send_log_count < 4 {
                crate::serial_println!(
                    "[INIT] USB HID kbd send event=press class=unknown ordinal={} content=<redacted>",
                    hid.kbd_send_log_count as u64 + 1
                );
                hid.kbd_send_log_count = hid.kbd_send_log_count.saturating_add(1);
            }
        }
    }
    for key in hid.last_keys.iter().copied() {
        if key == 0 {
            continue;
        }
        if !keys.contains(&key) {
            if let Some(seq) = hid_usage_to_scancode(key) {
                if hid.kbd_send_log_count < 16 {
                    crate::serial_println!(
                        "[INIT] USB HID kbd send event=release ordinal={} content=<redacted>",
                        hid.kbd_send_log_count as u64 + 1
                    );
                    hid.kbd_send_log_count = hid.kbd_send_log_count.saturating_add(1);
                }
                send_scancode(seq, false);
            } else if hid.kbd_send_log_count < 4 {
                crate::serial_println!(
                    "[INIT] USB HID kbd send event=release class=unknown ordinal={} content=<redacted>",
                    hid.kbd_send_log_count as u64 + 1
                );
                hid.kbd_send_log_count = hid.kbd_send_log_count.saturating_add(1);
            }
        }
    }
    hid.last_keys = keys;
    hid.last_mods = mods;
}

fn handle_modifiers(hid: &mut HidState, mods: u8) {
    let changed = hid.last_mods ^ mods;
    if changed == 0 {
        return;
    }
    for (bit, seq) in modifier_map().iter() {
        let mask = 1u8 << bit;
        if (changed & mask) != 0 {
            let pressed = (mods & mask) != 0;
            send_scancode(*seq, pressed);
        }
    }
}

fn process_mouse_report(_hid: &mut HidState, report: &[u8]) {
    if report.len() < 3 {
        return;
    }
    let buttons = report[0];
    let dx = report[1] as i8 as i16;
    let dy = report[2] as i8 as i16;
    let wheel = if report.len() >= 4 {
        report[3] as i8 as i16
    } else {
        0
    };
    push_mouse_packet(buttons, dx, dy, wheel);
}

fn process_tablet_report(hid: &mut HidState, report: &[u8]) {
    if report.len() < 5 {
        return;
    }
    let buttons = report[0];
    let x = u16::from_le_bytes([report[1], report[2]]);
    let y = u16::from_le_bytes([report[3], report[4]]);
    if !hid.tablet_inited {
        hid.last_x = x;
        hid.last_y = y;
        hid.tablet_accum_x = 0;
        hid.tablet_accum_y = 0;
        hid.tablet_inited = true;
        if buttons != 0 {
            push_mouse_packet(buttons, 0, 0, 0);
        }
        return;
    }
    let dx = x as i32 - hid.last_x as i32;
    let dy = y as i32 - hid.last_y as i32;
    hid.last_x = x;
    hid.last_y = y;
    hid.tablet_accum_x = hid.tablet_accum_x.saturating_add(dx);
    hid.tablet_accum_y = hid.tablet_accum_y.saturating_add(dy);
    let mut out_dx = hid.tablet_accum_x / TABLET_REL_SCALE;
    let mut out_dy = hid.tablet_accum_y / TABLET_REL_SCALE;
    out_dx = out_dx.clamp(-127, 127);
    out_dy = out_dy.clamp(-127, 127);
    hid.tablet_accum_x = hid.tablet_accum_x.saturating_sub(out_dx * TABLET_REL_SCALE);
    hid.tablet_accum_y = hid.tablet_accum_y.saturating_sub(out_dy * TABLET_REL_SCALE);
    push_mouse_packet(buttons, out_dx as i16, out_dy as i16, 0);
}

fn push_mouse_packet(buttons: u8, dx: i16, dy: i16, wheel: i16) {
    let mut b0 = 0x08;
    if (buttons & 0x1) != 0 {
        b0 |= PS2_BUTTON_LEFT;
    }
    if (buttons & 0x2) != 0 {
        b0 |= PS2_BUTTON_RIGHT;
    }
    if (buttons & 0x4) != 0 {
        b0 |= PS2_BUTTON_MIDDLE;
    }
    let dx8 = dx as i8 as u8;
    let dy8 = dy as i8 as u8;
    if dx < 0 {
        b0 |= 0x10;
    }
    if dy < 0 {
        b0 |= 0x20;
    }
    let mut data64 = (b0 as u64) | ((dx8 as u64) << 8) | ((dy8 as u64) << 16);
    let mut need = 3u64;
    if wheel != 0 {
        let w = wheel as i8 as u8;
        data64 |= (w as u64) << 32;
        need = 4;
    }
    data64 |= need << 24;
    push_irq_event(IRQ_MOUSE, data64);
}

#[derive(Clone, Copy)]
enum ScancodeSeq {
    One(u8),
    E0(u8),
}

fn send_scancode(seq: ScancodeSeq, pressed: bool) {
    match seq {
        ScancodeSeq::One(sc) => {
            let code = if pressed { sc } else { sc | 0x80 };
            push_keyboard_event(code);
        }
        ScancodeSeq::E0(sc) => {
            push_keyboard_event(0xE0);
            let code = if pressed { sc } else { sc | 0x80 };
            push_keyboard_event(code);
        }
    }
}

fn modifier_map() -> [(u8, ScancodeSeq); 8] {
    [
        (0, ScancodeSeq::One(0x1d)),
        (1, ScancodeSeq::One(0x2a)),
        (2, ScancodeSeq::One(0x38)),
        (3, ScancodeSeq::E0(0x5b)),
        (4, ScancodeSeq::E0(0x1d)),
        (5, ScancodeSeq::One(0x36)),
        (6, ScancodeSeq::E0(0x38)),
        (7, ScancodeSeq::E0(0x5c)),
    ]
}

fn hid_usage_to_scancode(usage: u8) -> Option<ScancodeSeq> {
    match usage {
        0x04 => Some(ScancodeSeq::One(0x1e)),
        0x05 => Some(ScancodeSeq::One(0x30)),
        0x06 => Some(ScancodeSeq::One(0x2e)),
        0x07 => Some(ScancodeSeq::One(0x20)),
        0x08 => Some(ScancodeSeq::One(0x12)),
        0x09 => Some(ScancodeSeq::One(0x21)),
        0x0a => Some(ScancodeSeq::One(0x22)),
        0x0b => Some(ScancodeSeq::One(0x23)),
        0x0c => Some(ScancodeSeq::One(0x17)),
        0x0d => Some(ScancodeSeq::One(0x24)),
        0x0e => Some(ScancodeSeq::One(0x25)),
        0x0f => Some(ScancodeSeq::One(0x26)),
        0x10 => Some(ScancodeSeq::One(0x32)),
        0x11 => Some(ScancodeSeq::One(0x31)),
        0x12 => Some(ScancodeSeq::One(0x18)),
        0x13 => Some(ScancodeSeq::One(0x19)),
        0x14 => Some(ScancodeSeq::One(0x10)),
        0x15 => Some(ScancodeSeq::One(0x13)),
        0x16 => Some(ScancodeSeq::One(0x1f)),
        0x17 => Some(ScancodeSeq::One(0x14)),
        0x18 => Some(ScancodeSeq::One(0x16)),
        0x19 => Some(ScancodeSeq::One(0x2f)),
        0x1a => Some(ScancodeSeq::One(0x11)),
        0x1b => Some(ScancodeSeq::One(0x2d)),
        0x1c => Some(ScancodeSeq::One(0x15)),
        0x1d => Some(ScancodeSeq::One(0x2c)),
        0x1e => Some(ScancodeSeq::One(0x02)),
        0x1f => Some(ScancodeSeq::One(0x03)),
        0x20 => Some(ScancodeSeq::One(0x04)),
        0x21 => Some(ScancodeSeq::One(0x05)),
        0x22 => Some(ScancodeSeq::One(0x06)),
        0x23 => Some(ScancodeSeq::One(0x07)),
        0x24 => Some(ScancodeSeq::One(0x08)),
        0x25 => Some(ScancodeSeq::One(0x09)),
        0x26 => Some(ScancodeSeq::One(0x0a)),
        0x27 => Some(ScancodeSeq::One(0x0b)),
        0x28 => Some(ScancodeSeq::One(0x1c)),
        0x29 => Some(ScancodeSeq::One(0x01)),
        0x2a => Some(ScancodeSeq::One(0x0e)),
        0x2b => Some(ScancodeSeq::One(0x0f)),
        0x2c => Some(ScancodeSeq::One(0x39)),
        0x2d => Some(ScancodeSeq::One(0x0c)),
        0x2e => Some(ScancodeSeq::One(0x0d)),
        0x2f => Some(ScancodeSeq::One(0x1a)),
        0x30 => Some(ScancodeSeq::One(0x1b)),
        0x31 => Some(ScancodeSeq::One(0x2b)),
        0x32 => Some(ScancodeSeq::One(0x2b)),
        0x33 => Some(ScancodeSeq::One(0x27)),
        0x34 => Some(ScancodeSeq::One(0x28)),
        0x35 => Some(ScancodeSeq::One(0x29)),
        0x36 => Some(ScancodeSeq::One(0x33)),
        0x37 => Some(ScancodeSeq::One(0x34)),
        0x38 => Some(ScancodeSeq::One(0x35)),
        0x39 => Some(ScancodeSeq::One(0x3a)),
        0x3a => Some(ScancodeSeq::One(0x3b)),
        0x3b => Some(ScancodeSeq::One(0x3c)),
        0x3c => Some(ScancodeSeq::One(0x3d)),
        0x3d => Some(ScancodeSeq::One(0x3e)),
        0x3e => Some(ScancodeSeq::One(0x3f)),
        0x3f => Some(ScancodeSeq::One(0x40)),
        0x40 => Some(ScancodeSeq::One(0x41)),
        0x41 => Some(ScancodeSeq::One(0x42)),
        0x42 => Some(ScancodeSeq::One(0x43)),
        0x43 => Some(ScancodeSeq::One(0x44)),
        0x44 => Some(ScancodeSeq::One(0x57)),
        0x45 => Some(ScancodeSeq::One(0x58)),
        0x49 => Some(ScancodeSeq::E0(0x52)),
        0x4a => Some(ScancodeSeq::E0(0x47)),
        0x4b => Some(ScancodeSeq::E0(0x49)),
        0x4c => Some(ScancodeSeq::E0(0x53)),
        0x4d => Some(ScancodeSeq::E0(0x4f)),
        0x4e => Some(ScancodeSeq::E0(0x51)),
        0x4f => Some(ScancodeSeq::E0(0x4d)),
        0x50 => Some(ScancodeSeq::E0(0x4b)),
        0x51 => Some(ScancodeSeq::E0(0x50)),
        0x52 => Some(ScancodeSeq::E0(0x48)),
        _ => None,
    }
}

pub fn init() {
    let Some(mmio_base) = pci::xhci_mmio_base() else {
        crate::serial_println!("[INIT] USB xHCI not found");
        return;
    };
    if unsafe { !map_device_block_2m(mmio_base) } {
        crate::serial_println!("[INIT] USB xHCI MMIO map failed base=0x{:x}", mmio_base);
        return;
    }
    let cap_len = mmio_read32(mmio_base, 0x00) as u8;
    let hcc1 = mmio_read32(mmio_base, 0x10);
    let hcs2 = mmio_read32(mmio_base, 0x08);
    let db_off = mmio_read32(mmio_base, 0x14) & !0x3;
    let rt_off = mmio_read32(mmio_base, 0x18) & !0x1f;
    let op_base = mmio_base + cap_len as u64;
    let rt_base = mmio_base + rt_off as u64;
    let db_base = mmio_base + db_off as u64;

    let mut dma = match DmaAlloc::new(XHCI_DMA_BYTES) {
        Some(d) => d,
        None => {
            crate::serial_println!("[INIT] USB xHCI DMA alloc failed");
            return;
        }
    };
    let (cmd_phys, cmd_ptr) = match dma.alloc((XHCI_RING_TRBS * size_of::<Trb>()) as u64, 64) {
        Some(v) => v,
        None => return,
    };
    let cmd_ring = Ring::new(cmd_phys, cmd_ptr as *mut Trb, XHCI_RING_TRBS);

    let (ev_phys, ev_ptr) = match dma.alloc((XHCI_EVENT_TRBS * size_of::<Trb>()) as u64, 64) {
        Some(v) => v,
        None => return,
    };
    let event_ring = Ring::new(ev_phys, ev_ptr as *mut Trb, XHCI_EVENT_TRBS);

    let (erst_phys, erst_ptr) = match dma.alloc(64, 64) {
        Some(v) => v,
        None => return,
    };
    unsafe {
        let entry = erst_ptr as *mut u64;
        ptr::write_volatile(entry, ev_phys);
        ptr::write_volatile(entry.add(1), XHCI_EVENT_TRBS as u64);
        dma_sync_for_device(entry as *mut u8, 16);
    }

    let (dcbaa_phys, dcbaa_ptr) = match dma.alloc(2048, 64) {
        Some(v) => v,
        None => return,
    };
    unsafe {
        ptr::write_bytes(dcbaa_ptr, 0, 2048);
        dma_sync_for_device(dcbaa_ptr, 2048);
    }
    let scratchpad_lo = (hcs2 >> 21) & 0x1f;
    let scratchpad_hi = (hcs2 >> 27) & 0x1f;
    let scratchpad_count = ((scratchpad_hi << 5) | scratchpad_lo) as usize;
    if scratchpad_count > 0 {
        let (array_phys, array_ptr) = match dma.alloc((scratchpad_count as u64) * 8, 64) {
            Some(v) => v,
            None => {
                crate::serial_println!("[INIT] USB xHCI scratchpad alloc failed");
                return;
            }
        };
        for i in 0..scratchpad_count {
            let (buf_phys, _buf) = match dma.alloc(4096, 4096) {
                Some(v) => v,
                None => {
                    crate::serial_println!("[INIT] USB xHCI scratchpad buf failed");
                    return;
                }
            };
            unsafe {
                let entry = (array_ptr as *mut u64).add(i);
                ptr::write_volatile(entry, buf_phys);
            }
        }
        unsafe {
            let dcbaa = dcbaa_ptr as *mut u64;
            ptr::write_volatile(dcbaa, array_phys);
            dma_sync_for_device(dcbaa_ptr, 2048);
            dma_sync_for_device(array_ptr, scratchpad_count * 8);
        }
        crate::serial_println!("[INIT] USB xHCI scratchpad buffers={}", scratchpad_count);
    }

    let mut state = XhciState {
        mmio_base,
        op_base,
        rt_base,
        db_base,
        max_ports: 0,
        ctx_size: if ((hcc1 >> 2) & 1) != 0 { 64 } else { 32 },
        cmd_ring,
        event_ring,
        erst_phys,
        dcbaa_phys,
        dma,
        devices: [None, None, None, None],
        pending: [None, None, None, None, None, None, None, None],
        last_cmd_ptr: 0,
        last_cmd_slot: 0,
        last_cmd_code: 0,
    };

    if !state.init_controller() {
        crate::serial_println!("[INIT] USB xHCI init failed");
        return;
    }

    let ports = state.max_ports.clamp(1, 8);
    for port in 1..=ports {
        let ps = state.portsc(port);
        crate::serial_println!("[INIT] USB xHCI port{} portsc=0x{:08x}", port, ps);
    }
    let mut dev_idx = 0usize;
    for port in 1..=ports {
        if (state.portsc(port) & PORTSC_CCS) == 0 {
            continue;
        }
        if dev_idx >= XHCI_MAX_DEVS {
            break;
        }
        state.setup_device(port, dev_idx);
        dev_idx += 1;
    }

    *XHCI.lock() = Some(state);
    XHCI_READY.store(true, Ordering::Release);
    crate::serial_println!("[INIT] USB xHCI init done");
}

pub fn poll() {
    if !XHCI_READY.load(Ordering::Acquire) {
        return;
    }
    let tick = POLL_TICK.fetch_add(1, Ordering::Relaxed) + 1;
    if !tick.is_multiple_of(2) {
        return;
    }
    if let Some(ctrl) = XHCI.lock().as_mut() {
        ctrl.poll_events();
    }
}
