use abi::log::{
    STDOUT_RING_HEADER_BYTES_V2, STDOUT_RING_MAGIC_V2, STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2,
    STDOUT_RING_RECORD_HEADER_BYTES_V2, STDOUT_RING_VERSION_V2, StdoutRingHeaderV2,
    stdout_ring_capacity_is_valid_v2, stdout_ring_record_is_readable_v2,
    stdout_ring_record_wire_len_v2, stdout_ring_used_bytes_v2,
};
use core::sync::atomic::{AtomicU32, Ordering};

// DisplayOS-facing names are direct projections of the canonical ABI SSOT.
pub const STDOUT_RING_MAGIC: u32 = STDOUT_RING_MAGIC_V2;
pub const STDOUT_RING_VER: u16 = STDOUT_RING_VERSION_V2;

// 64KiB 総領域: ヘッダ + バッファ
const TOTAL: usize = 64 * 1024;
const CAPACITY: usize = TOTAL - STDOUT_RING_HEADER_BYTES_V2;

#[repr(C, align(8))]
pub struct StdoutRingMem {
    pub hdr: StdoutRingHeaderV2,
    pub buf: [u8; CAPACITY],
}

// カーネル producer / DisplayOS consumer の canonical SPSC ring。
#[unsafe(no_mangle)]
pub static mut STDOUT_RING: StdoutRingMem = StdoutRingMem {
    hdr: StdoutRingHeaderV2 {
        magic: 0,
        ver: 0,
        flags: 0,
        size: 0,
        prod: AtomicU32::new(0),
        cons: AtomicU32::new(0),
        dropped: AtomicU32::new(0),
    },
    buf: [0u8; CAPACITY],
};

static mut READY: bool = false;

pub fn init_and_bind() {
    unsafe {
        let ring = core::ptr::addr_of_mut!(STDOUT_RING);
        (*core::ptr::addr_of_mut!((*ring).hdr.magic)) = STDOUT_RING_MAGIC;
        (*core::ptr::addr_of_mut!((*ring).hdr.ver)) = STDOUT_RING_VER;
        (*core::ptr::addr_of_mut!((*ring).hdr.flags)) = 0;
        (*core::ptr::addr_of_mut!((*ring).hdr.size)) = CAPACITY as u32;
        (*core::ptr::addr_of_mut!((*ring).hdr.prod)).store(0, Ordering::Release);
        (*core::ptr::addr_of_mut!((*ring).hdr.cons)).store(0, Ordering::Release);
        (*core::ptr::addr_of_mut!((*ring).hdr.dropped)).store(0, Ordering::Release);
        // カーネルへバインド（生ポインタを渡す）
        let base = ring as usize;
        let rc = crate::syscall::sys_exo_bind_stdout(base as *mut u8, TOTAL);
        READY = rc == 0;
    }
}

#[inline(always)]
pub fn is_ready() -> bool {
    unsafe { READY }
}

#[inline(always)]
pub fn dropped_count() -> u32 {
    unsafe { (*core::ptr::addr_of!(STDOUT_RING.hdr.dropped)).load(Ordering::Acquire) }
}

#[inline]
fn should_sample(n: u32) -> bool {
    n < 8 || n.is_power_of_two()
}

static INVALID_RECORD_REPORTS: AtomicU32 = AtomicU32::new(0);

// リングから可変長レコードを取り出し、引数 sink へ書き込む
pub fn drain_to<F: FnMut(&[u8])>(mut sink: F) -> bool {
    unsafe {
        if !READY {
            return false;
        }
        let hdrp = core::ptr::addr_of!(STDOUT_RING.hdr);
        if (*hdrp).magic != STDOUT_RING_MAGIC || (*hdrp).ver != STDOUT_RING_VER {
            return false;
        }
        let cap = (*hdrp).size as usize;
        if cap != CAPACITY || !stdout_ring_capacity_is_valid_v2(cap) {
            return false;
        }

        // Acquire observes a complete record before reading its bytes.
        let prod = (*hdrp).prod.load(Ordering::Acquire) as usize;
        let cons = (*hdrp).cons.load(Ordering::Acquire) as usize;
        let Some(used) = stdout_ring_used_bytes_v2(cap, prod, cons) else {
            return false;
        };
        if used < STDOUT_RING_RECORD_HEADER_BYTES_V2 {
            return false;
        }

        let buf = (*core::ptr::addr_of!(STDOUT_RING.buf)).as_ptr();

        let mut hdr_bytes = [0u8; STDOUT_RING_RECORD_HEADER_BYTES_V2];
        for (i, byte) in hdr_bytes.iter_mut().enumerate() {
            let off = (cons + i) % cap;
            *byte = *buf.add(off);
        }
        let len = u32::from_le_bytes(hdr_bytes) as usize;
        let Some(wire_len) = stdout_ring_record_wire_len_v2(cap, len) else {
            // Malformed input is not a synchronization hint. Keep the
            // consumer cursor unchanged until an explicit operator drop.
            let c = INVALID_RECORD_REPORTS.fetch_add(1, Ordering::Relaxed) + 1;
            if should_sample(c) {
                sink(b"[LOG] stdout ring invalid record rejected\n");
            }
            return false;
        };
        if !stdout_ring_record_is_readable_v2(cap, prod, cons, len) {
            return false;
        }

        // 本文を安全に一括コピー（ANSI対応のためフィルタリングしない）
        let mut record_buf = [0u8; STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2];
        for (i, byte) in record_buf.iter_mut().enumerate().take(len) {
            let off = (cons + STDOUT_RING_RECORD_HEADER_BYTES_V2 + i) % cap;
            *byte = *buf.add(off);
        }
        sink(&record_buf[..len]);

        let new_cons = (cons + wire_len) % cap;
        (*hdrp).cons.store(new_cons as u32, Ordering::Release);
        true
    }
}

/// 現在の未読データを全破棄（cons=prod）。
/// ユーザ操作（dmesg前のクリーンアップなど）にのみ使用すること。
pub fn drop_pending() {
    unsafe {
        if !READY {
            return;
        }
        let hdrp = core::ptr::addr_of!(STDOUT_RING.hdr);
        let prod = (*hdrp).prod.load(Ordering::Acquire);
        if (prod as usize) < CAPACITY {
            (*hdrp).cons.store(prod, Ordering::Release);
        }
    }
}

/// Return UVA and total length of the local stdout ring memory.
#[inline]
pub fn uva_and_total_len() -> (usize, usize) {
    unsafe {
        let base = core::ptr::addr_of!(STDOUT_RING) as usize;
        (base, core::mem::size_of::<StdoutRingMem>())
    }
}
