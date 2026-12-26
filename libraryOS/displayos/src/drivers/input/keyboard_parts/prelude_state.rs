use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use lazy_static::lazy_static;
use pc_keyboard::{
    layouts, DecodedKey, EventDecoder, HandleControl, KeyCode, KeyState, ScancodeSet, ScancodeSet1,
};
use crate::util::sync::Mutex;
use spin::Once;

use super::mouse;
use crate::storage_cmd_backlog_snapshot;
use ioos::{cap, pfault};
#[cfg(target_arch = "x86_64")]
use libos_common::event::EventRing;
#[cfg(not(target_arch = "x86_64"))]
use libos_common::resid::ResId;
#[cfg(target_arch = "x86_64")]
use libos_common::{cap::Rights, irq_line};
use libos_common::{
    event::{
        ExoEvent, EVENT_TYPE_IRQ, EVENT_TYPE_PGF, EVENT_TYPE_RECLAIM, IRQ_KEYBOARD, IRQ_MOUSE,
    },
}; // for applying mouse events from the shared IRQ ring
// no local Atomics needed here

// 詳細リングトレースのオン/オフ（デバッグ中のみ true）
const TRACE_RING: bool = false;
const RING_TRACE_LIMIT: usize = 32;
static RING_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_BACKLOG_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_EMPTY_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_NOT_BOUND_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static POLL_EVENT_NOT_BOUND_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static KEY_EVT_DECODE_MISS_LOG: AtomicUsize = AtomicUsize::new(0);
static FALLBACK_BOUND_POLL_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_PTR_NULL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_PTR_LOW_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_LEN_INVALID_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_BASE_RANGE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static POLL_EVENT_HEARTBEAT: AtomicUsize = AtomicUsize::new(0);
static KEY_BACKLOG_ALERT_COUNT: AtomicU32 = AtomicU32::new(0);
static RING_RW_BEFORE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static RING_RW_AFTER_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static KEYTRACE_REMAINING: AtomicU32 = AtomicU32::new(0);
const RECOVER_SCANCODE_LIMIT: usize = 1024;
const MIN_BACKLOG_ALERT_THRESHOLD: usize = 32;
const KEY_POLL_BURST: usize = 256;
const MOUSE_RING_LEN: u32 = 128;
static BACKLOG_ALERT_THRESHOLD: AtomicUsize = AtomicUsize::new(MIN_BACKLOG_ALERT_THRESHOLD);

lazy_static! {
    static ref RECOVERED_SCANCODES: Mutex<BoundedQueue<u8, RECOVER_SCANCODE_LIMIT>> =
        Mutex::new(BoundedQueue::new());
}
static RECOVERED_SC_DROP_LOG: AtomicUsize = AtomicUsize::new(0);
static RECOVERED_SC_POP_LOG: AtomicUsize = AtomicUsize::new(0);
static RECOVERED_SC_PUSH_LOG: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_arch = "x86_64"))]
static NONX86_RING_SNAPSHOT_LOGGED: AtomicBool = AtomicBool::new(false);

// リングの最大容量（安全チェック用）
// 実際のリング長に追随しつつ、最低限の上限を確保する。
const MAX_RING_CAP: u32 = {
    const BASE: u32 = if KBD_RING_LEN > MOUSE_RING_LEN {
        KBD_RING_LEN
    } else {
        MOUSE_RING_LEN
    };
    if BASE > 1024 {
        BASE
    } else {
        1024
    }
};
fn parse_env_bool(value: &str) -> bool {
    let v = value.trim();
    v.eq_ignore_ascii_case("1")
        || v.eq_ignore_ascii_case("on")
        || v.eq_ignore_ascii_case("true")
        || v.eq_ignore_ascii_case("yes")
}

static IRQ_RING2_ACTIVE_KBD: AtomicBool = AtomicBool::new(false);
static IRQ_RING2_ACTIVE_MOUSE: AtomicBool = AtomicBool::new(false);

fn irq_ring2_requested() -> bool {
    if cfg!(target_arch = "x86_64") {
        option_env!("KAGIROI_IRQ_RING2")
            .map(parse_env_bool)
            .unwrap_or(true)
    } else {
        true
    }
}

fn irq_ring2_active_kbd() -> bool {
    if cfg!(target_arch = "x86_64") {
        irq_ring2_requested() && IRQ_RING2_ACTIVE_KBD.load(Ordering::Acquire)
    } else {
        true
    }
}

fn irq_ring2_active_mouse() -> bool {
    if cfg!(target_arch = "x86_64") {
        irq_ring2_requested() && IRQ_RING2_ACTIVE_MOUSE.load(Ordering::Acquire)
    } else {
        true
    }
}

static KEYBOARD: Mutex<KeyDecoder> = Mutex::new(KeyDecoder::new());

static INIT: AtomicBool = AtomicBool::new(false);
static VIRTIO_KBD_PRESENT: AtomicBool = AtomicBool::new(false);
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RingState {
    Unbound = 0,
    Binding = 1,
    Bound = 2,
}

struct AtomicRingState {
    inner: AtomicU8,
}

impl AtomicRingState {
    const fn new(state: RingState) -> Self {
        Self {
            inner: AtomicU8::new(state as u8),
        }
    }
    fn load(&self) -> RingState {
        match self.inner.load(Ordering::Acquire) {
            1 => RingState::Binding,
            2 => RingState::Bound,
            _ => RingState::Unbound,
        }
    }
    fn store(&self, state: RingState) {
        self.inner.store(state as u8, Ordering::Release);
    }
    fn swap(&self, state: RingState) -> RingState {
        match self.inner.swap(state as u8, Ordering::AcqRel) {
            1 => RingState::Binding,
            2 => RingState::Bound,
            _ => RingState::Unbound,
        }
    }
    fn is_bound(&self) -> bool {
        matches!(self.load(), RingState::Bound)
    }
}

static RING_STATE: AtomicRingState = AtomicRingState::new(RingState::Unbound);
static MOUSE_RING_STATE: AtomicRingState = AtomicRingState::new(RingState::Unbound);
static mut SAVED_CAP: Option<cap::Capability> = None;
// マウス IRQ12 用の Capability を個別に保持（同じリングへ多重バインドする）。
static MOUSE_INIT: AtomicBool = AtomicBool::new(false);
static mut MOUSE_CAP: Option<cap::Capability> = None;

pub fn set_virtio_keyboard_present(present: bool) {
    VIRTIO_KBD_PRESENT.store(present, Ordering::Release);
}

fn virtio_keyboard_present() -> bool {
    VIRTIO_KBD_PRESENT.load(Ordering::Acquire)
}

fn virtio_keyboard_recent() -> bool {
    let last = crate::drivers::virtio_input::last_key_event_ms();
    if last == 0 {
        return false;
    }
    let now = crate::orchestrator::monotonic_ms();
    now.saturating_sub(last) <= 1500
}
const KBD_RING_LEN: u32 = 512;
#[allow(dead_code)]
#[used]
static mut RING_BUF: [ExoEvent; KBD_RING_LEN as usize] = [ExoEvent {
    type_: 0,
    data32: 0,
    data64: 0,
}; KBD_RING_LEN as usize];
#[allow(dead_code)]
static mut MOUSE_RING_BUF: [ExoEvent; MOUSE_RING_LEN as usize] = [ExoEvent {
    type_: 0,
    data32: 0,
    data64: 0,
}; MOUSE_RING_LEN as usize];
#[repr(C)]
struct IrqRingState {
    write: AtomicU32,
    len: u32,
}

#[repr(C)]
struct IrqRingDoorbell {
    read: AtomicU32,
}

#[derive(Clone, Copy)]
struct IrqRing2View {
    state_uva: u64,
    buf_uva: u64,
    doorbell_uva: u64,
    state: *const IrqRingState,
    buf: *const ExoEvent,
    doorbell: *mut IrqRingDoorbell,
}

impl IrqRing2View {
    const fn empty() -> Self {
        Self {
            state_uva: 0,
            buf_uva: 0,
            doorbell_uva: 0,
            state: core::ptr::null(),
            buf: core::ptr::null(),
            doorbell: core::ptr::null_mut(),
        }
    }

    fn is_ready(&self) -> bool {
        !self.state.is_null() && !self.buf.is_null() && !self.doorbell.is_null()
    }

    fn len(&self) -> u32 {
        if !self.is_ready() {
            return 0;
        }
        unsafe { core::ptr::read_volatile(&(*self.state).len) }
    }

    fn read(&self) -> u32 {
        if !self.is_ready() {
            return 0;
        }
        unsafe { (*self.doorbell).read.load(Ordering::Acquire) }
    }

    fn write(&self) -> u32 {
        if !self.is_ready() {
            return 0;
        }
        unsafe { (*self.state).write.load(Ordering::Acquire) }
    }

    fn store_read(&self, val: u32) {
        if !self.is_ready() {
            return;
        }
        unsafe {
            (*self.doorbell).read.store(val, Ordering::Release);
        }
    }

    fn pop(&self) -> Option<ExoEvent> {
        if !self.is_ready() {
            return None;
        }
        let len = self.len();
        if len == 0 || len > MAX_RING_CAP {
            let sample = RING_LEN_INVALID_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if sample < 16 {
                crate::serial_println!(
                    "[FSDBG] irq_ring2 len invalid sample={} len={} state=0x{:016x} buf=0x{:016x}",
                    sample + 1,
                    len,
                    self.state_uva,
                    self.buf_uva
                );
            }
            return None;
        }
        let buf_ptr = self.buf as usize;
        if buf_ptr < 0x1000 {
            let sample = RING_PTR_LOW_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if sample < 16 {
                crate::serial_println!(
                    "[FSDBG] irq_ring2 buf ptr low sample={} ptr=0x{:016x}",
                    sample + 1,
                    buf_ptr
                );
            }
            return None;
        }
        let r = self.read();
        let w = self.write();
        if r == w {
            return None;
        }
        let ev = unsafe { core::ptr::read_volatile(self.buf.add((r % len) as usize)) };
        self.store_read(r.wrapping_add(1));
        Some(ev)
    }
}

static mut KBD_RING2: IrqRing2View = IrqRing2View::empty();
static mut MOUSE_RING2: IrqRing2View = IrqRing2View::empty();
static FALLBACK_SC_LOG: AtomicUsize = AtomicUsize::new(0);
static BACKLOG_CONFIG_ONCE: Once<()> = Once::new();

#[inline]
fn kbd_bound() -> bool {
    RING_STATE.is_bound()
}

#[inline]
fn set_kbd_state(state: RingState) {
    RING_STATE.store(state);
}

#[inline]
fn mouse_bound() -> bool {
    MOUSE_RING_STATE.is_bound()
}

#[inline]
fn set_mouse_state(state: RingState) {
    MOUSE_RING_STATE.store(state);
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn kbd_ring() -> &'static EventRing {
    &*RING
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn mouse_ring() -> &'static EventRing {
    &*MOUSE_RING
}

#[inline]
fn kbd_ring2() -> &'static IrqRing2View {
    unsafe { &KBD_RING2 }
}

#[inline]
fn mouse_ring2() -> &'static IrqRing2View {
    unsafe { &MOUSE_RING2 }
}

#[inline]
fn kbd_ring_len() -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_kbd() {
            kbd_ring2().len()
        } else {
            kbd_ring().len() as u32
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kbd_ring2().len()
    }
}

#[inline]
fn kbd_ring_read() -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_kbd() {
            kbd_ring2().read()
        } else {
            kbd_ring().read.load(Ordering::Acquire)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kbd_ring2().read()
    }
}

#[inline]
fn kbd_ring_write() -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_kbd() {
            kbd_ring2().write()
        } else {
            kbd_ring().write.load(Ordering::Acquire)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kbd_ring2().write()
    }
}

#[inline]
fn kbd_ring_uva() -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_kbd() {
            kbd_ring2().state_uva as usize
        } else {
            kbd_ring() as *const EventRing as usize
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kbd_ring2().state_uva as usize
    }
}

#[inline]
fn kbd_ring_buf_uva() -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_kbd() {
            kbd_ring2().buf_uva as usize
        } else {
            unsafe { kbd_ring().ptr as usize }
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        kbd_ring2().buf_uva as usize
    }
}

struct BoundedQueue<T, const N: usize> {
    buf: VecDeque<T>,
}

impl<T, const N: usize> BoundedQueue<T, N> {
    fn new() -> Self {
        Self {
            buf: VecDeque::with_capacity(N.min(1024)),
        }
    }
    fn push_back(&mut self, val: T) {
        if self.buf.len() >= N {
            self.buf.pop_front();
        }
        self.buf.push_back(val);
    }
    fn pop_front(&mut self) -> Option<T> {
        self.buf.pop_front()
    }
    fn len(&self) -> usize {
        self.buf.len()
    }
}

fn ring_trace<F: FnOnce()>(f: F) {
    if !TRACE_RING {
        return;
    }
    if RING_TRACE_COUNT.fetch_add(1, Ordering::Relaxed) >= RING_TRACE_LIMIT {
        return;
    }
    f();
}

fn log_high_backlog(label: &str, pending: usize) {
    let snapshot = ring_backlog_snapshot();
    let sample = KEY_BACKLOG_ALERT_COUNT.fetch_add(1, Ordering::Relaxed);
    let threshold = BACKLOG_ALERT_THRESHOLD.load(Ordering::Acquire);
    if pending < threshold {
        return;
    }
    if sample < 32 || sample.is_power_of_two() {
        crate::serial_println!(
            "[FSDBG] keyring backlog alert label={} pending={} threshold={} bound={} read=0x{:08x} write=0x{:08x} sample={}",
            label,
            snapshot.pending,
            threshold,
            snapshot.bound as u8,
            snapshot.read,
            snapshot.write,
            sample + 1
        );
        storage_cmd_backlog_snapshot(label);
    }
}

fn log_ring_snapshot(label: &str) {
    let ring_uva = kbd_ring_uva();
    let buf_uva = kbd_ring_buf_uva();
    let len = kbd_ring_len();
    let read = kbd_ring_read();
    let write = kbd_ring_write();
    crate::serial_println!(
        "[FSDBG] keyring snapshot label={} ring_uva=0x{:016x} buf_uva=0x{:016x} len={} read={} write={}",
        label,
        ring_uva,
        buf_uva,
        len,
        read,
        write
    );
}

#[inline(always)]
fn should_log_sample(sample: usize) -> bool {
    sample < 32 || sample.is_power_of_two()
}

fn log_ring_backlog(label: &str, read: u32, write: u32) {
    let pending = write.wrapping_sub(read);
    if pending == 0 {
        return;
    }
    let sample = RING_BACKLOG_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if should_log_sample(sample) {
        crate::serial_println!(
            "[FSDBG] keyring backlog label={} pending={} read=0x{:08x} write=0x{:08x}",
            label,
            pending,
            read,
            write
        );
    }
}

fn log_backlog_config_once() {
    BACKLOG_CONFIG_ONCE.call_once(|| {
        // 閾値はリング容量の 1/4 を下限 16 で使用
        let dynamic_threshold = core::cmp::max(
            MIN_BACKLOG_ALERT_THRESHOLD,
            (kbd_ring_len() as usize).saturating_div(2),
        );
        BACKLOG_ALERT_THRESHOLD.store(dynamic_threshold, Ordering::Release);
        crate::serial_println!(
            "[FSDBG] keyring config cap={} backlog_alert_threshold={} drain_burst={}",
            kbd_ring_len(),
            dynamic_threshold,
            KEY_POLL_BURST
        );
    });
}

#[cfg(target_arch = "x86_64")]
fn ring_pop_event(r: &EventRing) -> Option<ExoEvent> {
    // 再バインド完了前は触らない
    if !kbd_bound() && core::ptr::eq(r, kbd_ring() as *const _) {
        let sample = RING_NOT_BOUND_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            let init = INIT.load(Ordering::Acquire) as u8;
            crate::serial_println!(
                "[FSDBG] keyring not bound sample={} init={} saved_cap={}",
                sample + 1,
                init,
                unsafe { SAVED_CAP.is_some() } as u8
            );
        }
        return None;
    }
    // Safety guard: if ring buffer pointer is null, avoid page fault
    if r.ptr.is_null() || r.len == 0 {
        let sample = RING_PTR_NULL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            crate::serial_println!(
                "[FSDBG] keyring ptr null sample={} ptr=0x{:016x} len={}",
                sample + 1,
                r.ptr as usize,
                r.len
            );
        }
        let _ = crate::syscall::sys_write(
            crate::STDOUT_FD,
            b"[RING] ptr is null or len=0\n".as_ptr(),
            28,
        );
        return None;
    }
    // Additional guard: extremely small ptr values are invalid UVA
    let ptr_val = r.ptr as usize;
    if ptr_val < 0x1000 {
        let sample = RING_PTR_LOW_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            crate::serial_println!(
                "[FSDBG] keyring ptr low sample={} ptr=0x{:016x}",
                sample + 1,
                ptr_val
            );
        }
        let mut buf = [0u8; 80];
        let mut n = 0;
        let s = b"[RING] invalid ptr <4K: 0x";
        for &b in s {
            buf[n] = b;
            n += 1;
        }
        for i in (0..16).rev() {
            let d = ((ptr_val as u64 >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        buf[n] = b'\n';
        n += 1;
        let _ = crate::syscall::sys_write(crate::STDOUT_FD, buf.as_ptr(), n);
        return None;
    }
    // ヌル/未初期化防止 - リング長の妥当性チェック
    let len = r.len as u32;
    if len == 0 {
        let sample = RING_LEN_INVALID_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            crate::serial_println!(
                "[FSDBG] keyring len zero sample={} ptr=0x{:016x}",
                sample + 1,
                r.ptr as usize
            );
        }
        return None;
    }

    // ヘッダの読みは必ず volatile + フェンスで可視化順序を固定
    let rpos = r.read.load(Ordering::Acquire);
    let w = r.write.load(Ordering::Acquire);
    let cap = r.len;
    // r/w/cap を"まとめて"観測したことを保証
    core::sync::atomic::fence(Ordering::SeqCst);
    let before_sample = RING_RW_BEFORE_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if before_sample < 128 {
        crate::serial_println!(
            "[FSDBG] keyring rw(before) sample={} read={} write={} ring_ptr=0x{:016x}",
            before_sample + 1,
            rpos,
            w,
            r as *const _ as usize
        );
    }

    // cap が 0、あるいは cap が想定上限を超える(壊れている)場合は捨てる
    if cap == 0 || cap > MAX_RING_CAP {
        let sample = RING_LEN_INVALID_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            crate::serial_println!(
                "[FSDBG] keyring cap invalid sample={} cap={}",
                sample + 1,
                cap
            );
        }
        return None;
    }

    ring_trace(|| {
        let mut buf = [0u8; 128];
        let mut n = 0;
        let s = b"[RING] pop UVA=0x";
        for &b in s {
            buf[n] = b;
            n += 1;
        }
        let uva_addr = r as *const _ as usize as u64;
        for i in (0..16).rev() {
            let d = ((uva_addr >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        let s2 = b" r=";
        for &b in s2 {
            buf[n] = b;
            n += 1;
        }
        let r_val = rpos as u64;
        for i in (0..8).rev() {
            let d = ((r_val >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        let s3 = b" w=";
        for &b in s3 {
            buf[n] = b;
            n += 1;
        }
        let w_val = w as u64;
        for i in (0..8).rev() {
            let d = ((w_val >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        buf[n] = b'\n';
        n += 1;
        let _ = crate::syscall::sys_write(crate::STDOUT_FD, buf.as_ptr(), n);
    });

    if rpos == w {
        let sample = RING_EMPTY_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 64 {
            crate::serial_println!(
                "[FSDBG] keyring empty sample={} read={} write={} bound={}",
                sample + 1,
                rpos,
                w,
                kbd_bound() as u8
            );
        }
        ring_trace(|| {
            let _ =
                crate::syscall::sys_write(crate::STDOUT_FD, b"[RING] empty (r==w)\n".as_ptr(), 20);
        });
        return None;
    }

    // 絶対カウンタからスロットを算出
    let idx = rpos % cap;

    // ベース + idx*event_size の安全な計算（u64化して桁落ち防止）
    let evsz = core::mem::size_of::<ExoEvent>() as u64;
    let off = (idx as u64).checked_mul(evsz).unwrap_or(u64::MAX);
    let bytes = (cap as u64).checked_mul(evsz).unwrap_or(u64::MAX);
    let base = r.ptr as usize as u64;
    if off >= bytes || base == 0 || off == u64::MAX || bytes == u64::MAX {
        let sample = RING_BASE_RANGE_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            crate::serial_println!(
                "[FSDBG] keyring range invalid sample={} base=0x{:016x} off=0x{:016x} cap={}",
                sample + 1,
                base,
                off,
                cap
            );
        }
        return None;
    }

    let p = (base + off) as *const ExoEvent;
    // イベントの **全体** を volatile 読み
    let ev = unsafe { core::ptr::read_volatile(p) };

    // 読み取り成功を確定させてから r を進める（絶対カウンタで前進）
    let nr = rpos.wrapping_add(1);
    r.read.store(nr, Ordering::Release);
    core::sync::atomic::fence(Ordering::SeqCst);
    let after_sample = RING_RW_AFTER_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if after_sample < 128 {
        crate::serial_println!(
            "[FSDBG] keyring consume sample={} new_read={} write={}",
            after_sample + 1,
            nr,
            w
        );
    }

    // 詳細診断: イベントの内容をログ出力（既定OFF）
    ring_trace(|| {
        let mut buf = [0u8; 128];
        let mut n = 0;
        let s = b"[RING] got event: type=0x";
        for &b in s {
            buf[n] = b;
            n += 1;
        }
        let type_val = ev.type_ as u64;
        for i in (0..2).rev() {
            let d = ((type_val >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        let s2 = b" data32=0x";
        for &b in s2 {
            buf[n] = b;
            n += 1;
        }
        let d32 = ev.data32 as u64;
        for i in (0..8).rev() {
            let d = ((d32 >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        let s3 = b" data64=0x";
        for &b in s3 {
            buf[n] = b;
            n += 1;
        }
        let d64 = ev.data64;
        for i in (0..16).rev() {
            let d = ((d64 >> (i * 4)) & 0xF) as u8;
            buf[n] = b"0123456789ABCDEF"[d as usize];
            n += 1;
        }
        buf[n] = b'\n';
        n += 1;
        let _ = crate::syscall::sys_write(crate::STDOUT_FD, buf.as_ptr(), n);
    });

    Some(ev)
}

fn ring2_pop_event(view: &IrqRing2View) -> Option<ExoEvent> {
    if !kbd_bound() && core::ptr::eq(view, kbd_ring2() as *const _) {
        let sample = RING_NOT_BOUND_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if sample < 16 {
            let init = INIT.load(Ordering::Acquire) as u8;
            crate::serial_println!(
                "[FSDBG] keyring not bound sample={} init={} saved_cap={}",
                sample + 1,
                init,
                unsafe { SAVED_CAP.is_some() } as u8
            );
        }
        return None;
    }
    view.pop()
}

fn pop_kbd_event() -> Option<ExoEvent> {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_kbd() {
            ring2_pop_event(kbd_ring2())
        } else {
            ring_pop_event(kbd_ring())
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        ring2_pop_event(kbd_ring2())
    }
}

fn pop_mouse_event() -> Option<ExoEvent> {
    #[cfg(target_arch = "x86_64")]
    {
        if irq_ring2_active_mouse() {
            ring2_pop_event(mouse_ring2())
        } else {
            ring_pop_event(mouse_ring())
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        ring2_pop_event(mouse_ring2())
    }
}

#[cfg(target_arch = "x86_64")]
lazy_static! {
    static ref RING: EventRing = unsafe {
        let p = core::ptr::addr_of_mut!(RING_BUF) as *mut ExoEvent;
        EventRing::new(p, KBD_RING_LEN)
    };
    static ref MOUSE_RING: EventRing = unsafe {
        let p = core::ptr::addr_of_mut!(MOUSE_RING_BUF) as *mut ExoEvent;
        EventRing::new(p, MOUSE_RING_LEN)
    };
}
