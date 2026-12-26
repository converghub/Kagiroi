extern crate alloc;

use crate::{mem::PagePerm, proc::ProcCap};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use libos_common::{Error, Result};

fn print_hex(_prefix: &str, _v: u64) {}
// 手動ELFパーサ（xmas-elf を使わずにpanicを避ける）

pub type ElfDiagSink = fn(&[u8]);

static mut ELF_DIAG_SINK: Option<ElfDiagSink> = None;

pub fn set_elf_diag_sink(sink: Option<ElfDiagSink>) {
    unsafe {
        ELF_DIAG_SINK = sink;
    }
}

#[inline(always)]
fn diag_write(bytes: &[u8]) {
    if let Some(sink) = unsafe { ELF_DIAG_SINK } {
        sink(bytes);
        return;
    }
    let _ = kagiroi_compat_rt::sys_write(libos_common::STDOUT_FD, bytes.as_ptr(), bytes.len());
}

fn diag_hex(prefix: &str, v: u64) {
    let mut buf = [0u8; 96];
    let mut n = 0usize;
    for &b in prefix.as_bytes() {
        if n >= buf.len() {
            break;
        }
        buf[n] = b;
        n += 1;
    }
    if n + 17 > buf.len() {
        diag_write(prefix.as_bytes());
        diag_write(b"\n");
        return;
    }
    for i in (0..16).rev() {
        let d = ((v >> (i * 4)) & 0xF) as u8;
        buf[n] = b"0123456789ABCDEF"[d as usize];
        n += 1;
    }
    buf[n] = b'\n';
    n += 1;
    diag_write(&buf[..n]);
}

fn diag_strln(prefix: &str, s: &str) {
    diag_write(prefix.as_bytes());
    diag_write(s.as_bytes());
    diag_write(b"\n");
}

fn diag_err(prefix: &str, err: Error) {
    diag_write(prefix.as_bytes());
    match err {
        Error::InvalidArgument => diag_write(b"InvalidArgument\n"),
        Error::PermissionDenied => diag_write(b"PermissionDenied\n"),
        Error::NotFound => diag_write(b"NotFound\n"),
        Error::WouldBlock => diag_write(b"WouldBlock\n"),
        Error::IOError => diag_write(b"IOError\n"),
    }
}

#[inline(always)]
fn trace_bytes(_b: &[u8]) {}

const PAGE_SIZE: usize = 4096;

#[cfg(target_arch = "aarch64")]
const LINUX_VM_PAGE_SIZE: usize = 0x1000;
const LINUX_LOAD_BASE_VA: u64 = 0x0000_0003_1000_0000;
const LINUX_LOAD_LIMIT_VA: u64 = 0x0000_0003_3000_0000;
#[cfg(any(target_arch = "aarch64", all(test, target_pointer_width = "64")))]
const LINUX_LOAD_BASE: usize = LINUX_LOAD_BASE_VA as usize;
#[cfg(target_arch = "aarch64")]
const LINUX_LOAD_LIMIT: usize = LINUX_LOAD_LIMIT_VA as usize;
#[cfg(target_arch = "aarch64")]
const LINUX_INTERP_BASE: usize = 0x0000_0003_0000_0000;

fn linux_image_load_span(start: usize, end: usize) -> bool {
    start as u64 >= LINUX_LOAD_BASE_VA && end as u64 <= LINUX_LOAD_LIMIT_VA
}

#[cfg(not(target_arch = "aarch64"))]
const LINUX_VM_PAGE_SIZE: usize = 0;

// 外部提供のページ確保+マッププロバイダ（ProcCap, vaddr, perm）
type GetPageProvider = fn(&ProcCap, usize, PagePerm) -> Result<*mut u8>;
static mut GET_PAGE_PROVIDER: Option<GetPageProvider> = None;
// 長時間のELFロード中に外部から入力ポンプを回すためのフック（任意）
type PagePumpHook = fn();
static mut PAGE_PUMP_HOOK: Option<PagePumpHook> = None;

/// DisplayOS などから、物理RAM由来のPFNを使って vaddr にページを張るプロバイダを注入できる
pub fn set_get_page_provider(provider: Option<GetPageProvider>) {
    unsafe {
        GET_PAGE_PROVIDER = provider;
    }
}

/// ELFロード中の長いループで呼び出される任意のポンプフックを設定する。
/// DisplayOS 側で virtio-input のドレイン用途に利用する。
pub fn set_page_pump_hook(hook: Option<PagePumpHook>) {
    unsafe {
        PAGE_PUMP_HOOK = hook;
    }
}

#[inline(always)]
fn maybe_pump_hook() {
    unsafe {
        if let Some(h) = PAGE_PUMP_HOOK {
            h();
        }
    }
}
fn read_u16_le(b: &[u8], off: usize) -> Result<u16> {
    if off + 2 > b.len() {
        return Err(Error::InvalidArgument);
    }
    Ok(u16::from_le_bytes([b[off], b[off + 1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Result<u32> {
    if off + 4 > b.len() {
        return Err(Error::InvalidArgument);
    }
    Ok(u32::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
    ]))
}

fn read_u64_le(b: &[u8], off: usize) -> Result<u64> {
    if off + 8 > b.len() {
        return Err(Error::InvalidArgument);
    }
    Ok(u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ]))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ElfLoadInfo {
    entry: usize,
    phdr_addr: usize,
    phentsize: usize,
    phnum: usize,
    load_bias: usize,
    interp_path: Option<String>,
}

fn parse_elf_header(elf_bytes: &[u8]) -> Result<(u16, u64, usize, usize, usize)> {
    let machine = if cfg!(target_arch = "aarch64") {
        Some(183)
    } else if cfg!(target_arch = "x86_64") {
        Some(62)
    } else {
        None
    };
    header::parse(elf_bytes, machine).ok_or(Error::InvalidArgument)
}
