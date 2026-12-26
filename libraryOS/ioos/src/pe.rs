use crate::{mem::PagePerm, proc::ProcCap};
use kagiroi_compat_rt as lc_pe;
use libos_common::{Error, Result};

const PAGE_SIZE: usize = 4096;

const PE_MAGIC: u32 = 0x0000_4550; // "PE\0\0" little endian
const PE32_PLUS_MAGIC: u16 = 0x20B;
#[cfg(target_arch = "x86_64")]
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
#[cfg(target_arch = "aarch64")]
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

const IMAGE_DIRECTORY_ENTRY_IMPORT: usize = 1;
const IMAGE_DIRECTORY_ENTRY_BASERELOC: usize = 5;

const IMAGE_REL_BASED_ABSOLUTE: u16 = 0;
const IMAGE_REL_BASED_DIR64: u16 = 10;

// Kagiroi 上での PE ロード先（ユーザ空間の低域を想定）
const DEFAULT_LOAD_BASE: usize = 0x0000_0000_3000_0000;
// kernel32 スタブ（IAT 解決先）を配置する固定ページ
#[cfg(target_arch = "aarch64")]
const KERNEL32_STUB_BASE: usize = 0x0000_0000_2000_0000;
#[cfg(not(target_arch = "aarch64"))]
const KERNEL32_STUB_BASE: usize = 0x0000_0000_6000_0000;

#[cfg(target_arch = "aarch64")]
use core::arch::global_asm;

#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    static k32_getstd_start: u8;
    static k32_getstd_end: u8;
    static k32_write_start: u8;
    static k32_write_end: u8;
    static k32_read_start: u8;
    static k32_read_end: u8;
    static k32_exit_start: u8;
    static k32_exit_end: u8;
    static k32_close_start: u8;
    static k32_close_end: u8;
}

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
.global {k32_getstd_start}
.global {k32_getstd_end}
{k32_getstd_start}:
    movn x1, #10
    cmp x0, x1
    b.eq 1f
    movn x1, #11
    cmp x0, x1
    b.eq 2f
    movn x1, #9
    cmp x0, x1
    b.eq 3f
    mov x0, xzr
    ret
1:
    mov x0, #1
    ret
2:
    mov x0, #2
    ret
3:
    mov x0, #0
    ret
{k32_getstd_end}:
"#,
    k32_getstd_start = sym k32_getstd_start,
    k32_getstd_end = sym k32_getstd_end,
);

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
.global {k32_write_start}
.global {k32_write_end}
{k32_write_start}:
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    mov x8, #1
    svc #0
    cmp x0, #0
    b.lt 1f
    cbz x3, 0f
    str w0, [x3]
0:
    mov x0, #1
    ldp x29, x30, [sp], #16
    ret
1:
    cbz x3, 2f
    mov w4, wzr
    str w4, [x3]
2:
    mov x0, #0
    ldp x29, x30, [sp], #16
    ret
{k32_write_end}:
"#,
    k32_write_start = sym k32_write_start,
    k32_write_end = sym k32_write_end,
);

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
.global {k32_exit_start}
.global {k32_exit_end}
{k32_exit_start}:
    mov x8, #60
    svc #0
1:
    b 1b
{k32_exit_end}:
"#,
    k32_exit_start = sym k32_exit_start,
    k32_exit_end = sym k32_exit_end,
);

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
.global {k32_read_start}
.global {k32_read_end}
{k32_read_start}:
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    mov x8, #0
    svc #0
    cmp x0, #0
    b.lt 1f
    cbz x3, 0f
    str w0, [x3]
0:
    mov x0, #1
    ldp x29, x30, [sp], #16
    ret
1:
    cbz x3, 2f
    mov w4, wzr
    str w4, [x3]
2:
    mov x0, #0
    ldp x29, x30, [sp], #16
    ret
{k32_read_end}:
"#,
    k32_read_start = sym k32_read_start,
    k32_read_end = sym k32_read_end,
);

#[cfg(target_arch = "aarch64")]
global_asm!(
    r#"
.global {k32_close_start}
.global {k32_close_end}
{k32_close_start}:
    mov x0, #1
    ret
{k32_close_end}:
"#,
    k32_close_start = sym k32_close_start,
    k32_close_end = sym k32_close_end,
);

#[derive(Clone, Copy, Default)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_ptr: u32,
    raw_size: u32,
    characteristics: u32,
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

fn align_up(v: usize, align: usize) -> usize {
    if align == 0 {
        return v;
    }
    (v + align - 1) & !(align - 1)
}

fn ascii_eq_ignore_case(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for (x, y) in a.iter().zip(b.iter()) {
        let lx = (*x).to_ascii_lowercase();
        let ly = (*y).to_ascii_lowercase();
        if lx != ly {
            return false;
        }
    }
    true
}

fn read_cstr(b: &[u8], off: usize) -> Result<&[u8]> {
    if off >= b.len() {
        return Err(Error::InvalidArgument);
    }
    let mut end = off;
    while end < b.len() {
        if b[end] == 0 {
            return Ok(&b[off..end]);
        }
        end += 1;
    }
    Err(Error::InvalidArgument)
}

fn section_perm(chars: u32) -> Result<PagePerm> {
    let readable = (chars & IMAGE_SCN_MEM_READ) != 0;
    let writable = (chars & IMAGE_SCN_MEM_WRITE) != 0;
    let executable = (chars & IMAGE_SCN_MEM_EXECUTE) != 0;

    if writable && executable {
        return Err(Error::PermissionDenied);
    }

    let mut perm = PagePerm::empty();
    let _ = readable;
    perm |= PagePerm::R;
    if writable {
        perm |= PagePerm::W;
    }
    if executable {
        perm |= PagePerm::X;
    }
    if perm.contains(PagePerm::X) && !perm.contains(PagePerm::R) {
        perm |= PagePerm::R;
    }
    Ok(perm)
}

fn rva_to_file_offset(
    rva: u32,
    size_of_headers: u32,
    sections: &[Section],
    section_count: usize,
) -> Option<usize> {
    if rva < size_of_headers {
        return Some(rva as usize);
    }
    for s in sections.iter().take(section_count).copied() {
        let va = s.virtual_address;
        let raw = s.raw_size;
        if raw == 0 {
            continue;
        }
        if rva >= va && rva < va.saturating_add(raw) {
            let delta = rva - va;
            return Some(s.raw_ptr.saturating_add(delta) as usize);
        }
    }
    None
}

#[inline]
fn exo_get_page(proc_cap: &ProcCap, vaddr: usize, perm: PagePerm) -> Result<()> {
    // POSIX風のビット: R=0x1, W=0x2, X=0x4
    let mut posix_perm = 0u32;
    if perm.contains(PagePerm::R) {
        posix_perm |= 0x1;
    }
    if perm.contains(PagePerm::W) {
        posix_perm |= 0x2;
    }
    if perm.contains(PagePerm::X) {
        posix_perm |= 0x4;
    }
    if (posix_perm & 0x4) != 0 && (posix_perm & 0x1) == 0 {
        posix_perm |= 0x1;
    }
    lc_pe::exo_alloc_and_map(
        proc_cap.root_authority(),
        vaddr,
        libos_common::cap::Perm::from_bits_truncate(posix_perm),
    )?;
    Ok(())
}

fn exo_memcpy_into(proc: &ProcCap, dst: usize, src: &[u8]) -> Result<()> {
    if src.is_empty() {
        return Ok(());
    }
    // sys_exo_memcpy の入力を安定させるため、最大 4KiB のバウンスで分割する。
    let mut copied = 0usize;
    while copied < src.len() {
        let remain = src.len() - copied;
        let chunk = core::cmp::min(remain, PAGE_SIZE);
        let mut bounce = [0u8; PAGE_SIZE];
        bounce[..chunk].copy_from_slice(&src[copied..copied + chunk]);
        let _ = lc_pe::exo_memcpy(
            proc.root_authority(),
            dst + copied,
            bounce.as_ptr() as usize,
            chunk,
        )?;
        copied += chunk;
    }
    Ok(())
}

fn exo_write_u64(proc: &ProcCap, dst: usize, value: u64) -> Result<()> {
    let bytes = value.to_le_bytes();
    let _ = lc_pe::exo_memcpy(
        proc.root_authority(),
        dst,
        bytes.as_ptr() as usize,
        bytes.len(),
    )?;
    Ok(())
}

fn exo_memset_zero(proc: &ProcCap, start: usize, len: usize) -> Result<()> {
    let mut offset = 0usize;
    let zero = [0u8; 64];
    while offset < len {
        let chunk = core::cmp::min(len - offset, zero.len());
        let _ = lc_pe::exo_memcpy(
            proc.root_authority(),
            start + offset,
            zero.as_ptr() as usize,
            chunk,
        )?;
        offset += chunk;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Kernel32Stubs {
    get_std_handle: usize,
    write_file: usize,
    read_file: usize,
    exit_process: usize,
    close_handle: usize,
}

fn map_kernel32_stubs(proc: &ProcCap) -> Result<Kernel32Stubs> {
    // Layout: [0x00..] GetStdHandle, [0x100..] WriteFile, [0x200..] ReadFile, [0x300..] ExitProcess, [0x400..] CloseHandle
    const OFF_GETSTD: usize = 0x00;
    const OFF_WRITEFILE: usize = 0x100;
    const OFF_READFILE: usize = 0x200;
    const OFF_EXIT: usize = 0x300;
    const OFF_CLOSE: usize = 0x400;

    // GetStdHandle: map -10/-11/-12 to 0/1/2
    #[cfg(target_arch = "x86_64")]
    const GETSTD: &[u8] = &[
        0x89, 0xC8, // mov eax, ecx
        0x3D, 0xF5, 0xFF, 0xFF, 0xFF, // cmp eax, 0xFFFFFFF5 (-11)
        0x74, 0x11, // je +0x11
        0x3D, 0xF4, 0xFF, 0xFF, 0xFF, // cmp eax, 0xFFFFFFF4 (-12)
        0x74, 0x10, // je +0x10
        0x3D, 0xF6, 0xFF, 0xFF, 0xFF, // cmp eax, 0xFFFFFFF6 (-10)
        0x74, 0x0F, // je +0x0F
        0x31, 0xC0, // xor eax, eax
        0xC3, // ret
        0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
        0xC3, // ret
        0xB8, 0x02, 0x00, 0x00, 0x00, // mov eax, 2
        0xC3, // ret
        0x31, 0xC0, // xor eax, eax
        0xC3, // ret
    ];

    // WriteFile: syscall write(fd, buf, len) + set *written
    #[cfg(target_arch = "x86_64")]
    const WRITEFILE: &[u8] = &[
        0x57, // push rdi
        0x56, // push rsi
        0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1 (SYS_write)
        0x48, 0x89, 0xCF, // mov rdi, rcx
        0x48, 0x89, 0xD6, // mov rsi, rdx
        0x4C, 0x89, 0xC2, // mov rdx, r8
        0x0F, 0x05, // syscall
        0x48, 0x85, 0xC0, // test rax, rax
        0x78, 0x10, // js fail (+0x10)
        0x4D, 0x85, 0xC9, // test r9, r9
        0x74, 0x03, // je skip_store (+0x03)
        0x41, 0x89, 0x01, // mov dword ptr [r9], eax
        0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
        0x5E, // pop rsi
        0x5F, // pop rdi
        0xC3, // ret
        // fail:
        0x4D, 0x85, 0xC9, // test r9, r9
        0x74, 0x07, // je skip_zero (+0x07)
        0x41, 0xC7, 0x01, 0x00, 0x00, 0x00, 0x00, // mov dword ptr [r9], 0
        0x31, 0xC0, // xor eax, eax
        0x5E, // pop rsi
        0x5F, // pop rdi
        0xC3, // ret
    ];

    // ReadFile: syscall read(fd, buf, len) + set *read
    #[cfg(target_arch = "x86_64")]
    const READFILE: &[u8] = &[
        0x57, // push rdi
        0x56, // push rsi
        0xB8, 0x00, 0x00, 0x00, 0x00, // mov eax, 0 (SYS_read)
        0x48, 0x89, 0xCF, // mov rdi, rcx
        0x48, 0x89, 0xD6, // mov rsi, rdx
        0x4C, 0x89, 0xC2, // mov rdx, r8
        0x0F, 0x05, // syscall
        0x48, 0x85, 0xC0, // test rax, rax
        0x78, 0x10, // js fail (+0x10)
        0x4D, 0x85, 0xC9, // test r9, r9
        0x74, 0x03, // je skip_store (+0x03)
        0x41, 0x89, 0x01, // mov dword ptr [r9], eax
        0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
        0x5E, // pop rsi
        0x5F, // pop rdi
        0xC3, // ret
        // fail:
        0x4D, 0x85, 0xC9, // test r9, r9
        0x74, 0x07, // je skip_zero (+0x07)
        0x41, 0xC7, 0x01, 0x00, 0x00, 0x00, 0x00, // mov dword ptr [r9], 0
        0x31, 0xC0, // xor eax, eax
        0x5E, // pop rsi
        0x5F, // pop rdi
        0xC3, // ret
    ];

    // ExitProcess: syscall exit(code) (never returns)
    #[cfg(target_arch = "x86_64")]
    const EXIT: &[u8] = &[
        0xB8, 0x3C, 0x00, 0x00, 0x00, // mov eax, 60 (SYS_exit)
        0x48, 0x89, 0xCF, // mov rdi, rcx
        0x0F, 0x05, // syscall
        0xEB, 0xFE, // jmp $
    ];

    // CloseHandle: return TRUE
    #[cfg(target_arch = "x86_64")]
    const CLOSE: &[u8] = &[0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3];

    exo_get_page(proc, KERNEL32_STUB_BASE, PagePerm::R | PagePerm::X)?;

    #[cfg(target_arch = "x86_64")]
    exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_GETSTD, GETSTD)?;
    #[cfg(target_arch = "x86_64")]
    exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_WRITEFILE, WRITEFILE)?;
    #[cfg(target_arch = "x86_64")]
    exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_READFILE, READFILE)?;
    #[cfg(target_arch = "x86_64")]
    exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_EXIT, EXIT)?;
    #[cfg(target_arch = "x86_64")]
    exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_CLOSE, CLOSE)?;

    #[cfg(target_arch = "aarch64")]
    unsafe {
        let getstd_len =
            (&k32_getstd_end as *const u8).offset_from(&k32_getstd_start as *const u8) as usize;
        let write_len =
            (&k32_write_end as *const u8).offset_from(&k32_write_start as *const u8) as usize;
        let read_len =
            (&k32_read_end as *const u8).offset_from(&k32_read_start as *const u8) as usize;
        let exit_len =
            (&k32_exit_end as *const u8).offset_from(&k32_exit_start as *const u8) as usize;
        let close_len =
            (&k32_close_end as *const u8).offset_from(&k32_close_start as *const u8) as usize;
        let getstd = core::slice::from_raw_parts(&k32_getstd_start as *const u8, getstd_len);
        let write = core::slice::from_raw_parts(&k32_write_start as *const u8, write_len);
        let read = core::slice::from_raw_parts(&k32_read_start as *const u8, read_len);
        let exit = core::slice::from_raw_parts(&k32_exit_start as *const u8, exit_len);
        let close = core::slice::from_raw_parts(&k32_close_start as *const u8, close_len);
        exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_GETSTD, getstd)?;
        exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_WRITEFILE, write)?;
        exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_READFILE, read)?;
        exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_EXIT, exit)?;
        exo_memcpy_into(proc, KERNEL32_STUB_BASE + OFF_CLOSE, close)?;
    }

    Ok(Kernel32Stubs {
        get_std_handle: KERNEL32_STUB_BASE + OFF_GETSTD,
        write_file: KERNEL32_STUB_BASE + OFF_WRITEFILE,
        read_file: KERNEL32_STUB_BASE + OFF_READFILE,
        exit_process: KERNEL32_STUB_BASE + OFF_EXIT,
        close_handle: KERNEL32_STUB_BASE + OFF_CLOSE,
    })
}

/// PE32+ の最小ローダ:
/// - セクションを W^X を守ってマップしてコピー
/// - base reloc (DIR64) と import(IAT) を最小対応（kernel32.dll のみ）
/// - エントリとスタックを設定
pub fn load_pe(proc: &ProcCap, pe_bytes: &[u8], user_stack_top: usize) -> Result<()> {
    // DOS header
    if pe_bytes.len() < 0x100 {
        return Err(Error::InvalidArgument);
    }
    if pe_bytes[0] != b'M' || pe_bytes[1] != b'Z' {
        return Err(Error::InvalidArgument);
    }
    let e_lfanew = read_u32_le(pe_bytes, 0x3C)? as usize;
    if e_lfanew + 4 + 20 > pe_bytes.len() {
        return Err(Error::InvalidArgument);
    }
    let sig = read_u32_le(pe_bytes, e_lfanew)?;
    if sig != PE_MAGIC {
        return Err(Error::InvalidArgument);
    }

    // COFF header
    let file_hdr = e_lfanew + 4;
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    let machine = read_u16_le(pe_bytes, file_hdr)?;
    let number_of_sections = read_u16_le(pe_bytes, file_hdr + 2)? as usize;
    #[cfg(target_arch = "x86_64")]
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return Err(Error::InvalidArgument);
    }
    #[cfg(target_arch = "aarch64")]
    if machine != IMAGE_FILE_MACHINE_ARM64 {
        return Err(Error::InvalidArgument);
    }
    let size_of_optional_header = read_u16_le(pe_bytes, file_hdr + 16)? as usize;
    let opt_off = file_hdr + 20;
    if opt_off + size_of_optional_header > pe_bytes.len() {
        return Err(Error::InvalidArgument);
    }

    // Optional header (PE32+)
    let magic = read_u16_le(pe_bytes, opt_off)?;
    if magic != PE32_PLUS_MAGIC {
        return Err(Error::InvalidArgument);
    }
    let address_of_entry_point = read_u32_le(pe_bytes, opt_off + 16)? as usize;
    let image_base = read_u64_le(pe_bytes, opt_off + 24)? as usize;
    let _section_alignment = read_u32_le(pe_bytes, opt_off + 32)? as usize;
    let _file_alignment = read_u32_le(pe_bytes, opt_off + 36)? as usize;
    let size_of_image = read_u32_le(pe_bytes, opt_off + 56)? as usize;
    let size_of_headers = read_u32_le(pe_bytes, opt_off + 60)? as u32;
    let number_of_rva_and_size = read_u32_le(pe_bytes, opt_off + 108)? as usize;
    if number_of_rva_and_size < 16 {
        return Err(Error::InvalidArgument);
    }
    let data_dir = opt_off + 112;
    if data_dir + 16 * 8 > pe_bytes.len() {
        return Err(Error::InvalidArgument);
    }
    let import_rva = read_u32_le(pe_bytes, data_dir + IMAGE_DIRECTORY_ENTRY_IMPORT * 8)?;
    let import_size = read_u32_le(pe_bytes, data_dir + IMAGE_DIRECTORY_ENTRY_IMPORT * 8 + 4)?;
    let reloc_rva = read_u32_le(pe_bytes, data_dir + IMAGE_DIRECTORY_ENTRY_BASERELOC * 8)?;
    let reloc_size = read_u32_le(pe_bytes, data_dir + IMAGE_DIRECTORY_ENTRY_BASERELOC * 8 + 4)?;

    // Sections
    const MAX_SECTIONS: usize = 16;
    if number_of_sections == 0 || number_of_sections > MAX_SECTIONS {
        return Err(Error::InvalidArgument);
    }
    let sect_off = opt_off + size_of_optional_header;
    if sect_off + number_of_sections * 40 > pe_bytes.len() {
        return Err(Error::InvalidArgument);
    }
    let mut sections: [Section; MAX_SECTIONS] = [Section::default(); MAX_SECTIONS];
    for (i, section) in sections.iter_mut().enumerate().take(number_of_sections) {
        let off = sect_off + i * 40;
        let virtual_size = read_u32_le(pe_bytes, off + 8)?;
        let virtual_address = read_u32_le(pe_bytes, off + 12)?;
        let raw_size = read_u32_le(pe_bytes, off + 16)?;
        let raw_ptr = read_u32_le(pe_bytes, off + 20)?;
        let characteristics = read_u32_le(pe_bytes, off + 36)?;
        *section = Section {
            virtual_address,
            virtual_size,
            raw_ptr,
            raw_size,
            characteristics,
        };
    }

    // Map image pages with per-section perms.
    let load_base = DEFAULT_LOAD_BASE;
    let image_end = align_up(size_of_image, PAGE_SIZE);
    for page_rva in (0..image_end).step_by(PAGE_SIZE) {
        let mut perm: Option<PagePerm> = None;
        for s in sections.iter().take(number_of_sections).copied() {
            let span = core::cmp::max(s.virtual_size as usize, s.raw_size as usize);
            if span == 0 {
                continue;
            }
            let start = s.virtual_address as usize;
            let end = align_up(start.saturating_add(span), PAGE_SIZE);
            if page_rva >= start && page_rva < end {
                let p = section_perm(s.characteristics)?;
                perm = Some(match perm {
                    Some(cur) => cur | p,
                    None => p,
                });
            }
        }
        let mut p = perm.unwrap_or(PagePerm::R | PagePerm::W);
        if p.contains(PagePerm::W) && p.contains(PagePerm::X) {
            return Err(Error::PermissionDenied);
        }
        // 実行ページは読み取りを補完
        if p.contains(PagePerm::X) && !p.contains(PagePerm::R) {
            p |= PagePerm::R;
        }
        exo_get_page(proc, load_base + page_rva, p)?;
    }

    // Copy headers
    let headers_len = core::cmp::min(size_of_headers as usize, pe_bytes.len());
    exo_memcpy_into(proc, load_base, &pe_bytes[..headers_len])?;
    if size_of_headers as usize > headers_len {
        exo_memset_zero(
            proc,
            load_base + headers_len,
            (size_of_headers as usize) - headers_len,
        )?;
    }

    // Copy sections
    for s in sections.iter().take(number_of_sections).copied() {
        let dst = load_base + s.virtual_address as usize;
        let raw_size = s.raw_size as usize;
        let raw_ptr = s.raw_ptr as usize;
        let virt_size = s.virtual_size as usize;
        if raw_size > 0 {
            if raw_ptr + raw_size > pe_bytes.len() {
                return Err(Error::InvalidArgument);
            }
            exo_memcpy_into(proc, dst, &pe_bytes[raw_ptr..raw_ptr + raw_size])?;
        }
        if virt_size > raw_size {
            exo_memset_zero(proc, dst + raw_size, virt_size - raw_size)?;
        }
    }

    // Base relocation (DIR64)
    let delta = (load_base as u64).wrapping_sub(image_base as u64);
    if delta != 0 && reloc_rva != 0 && reloc_size != 0 {
        let reloc_off =
            rva_to_file_offset(reloc_rva, size_of_headers, &sections, number_of_sections)
                .ok_or(Error::InvalidArgument)?;
        let reloc_end = reloc_off.saturating_add(reloc_size as usize);
        if reloc_end > pe_bytes.len() {
            return Err(Error::InvalidArgument);
        }
        let mut off = reloc_off;
        while off + 8 <= reloc_end {
            let page_rva = read_u32_le(pe_bytes, off)?;
            let block_size = read_u32_le(pe_bytes, off + 4)? as usize;
            off += 8;
            if page_rva == 0 && block_size == 0 {
                break;
            }
            if block_size < 8 {
                break;
            }
            let entries = (block_size - 8) / 2;
            let ent_end = off.saturating_add(entries * 2);
            if ent_end > reloc_end {
                break;
            }
            for i in 0..entries {
                let raw = read_u16_le(pe_bytes, off + i * 2)?;
                let typ = raw >> 12;
                let ofs = raw & 0x0FFF;
                match typ {
                    IMAGE_REL_BASED_ABSOLUTE => {}
                    IMAGE_REL_BASED_DIR64 => {
                        let target_rva = page_rva.saturating_add(ofs as u32);
                        if let Some(t_off) = rva_to_file_offset(
                            target_rva,
                            size_of_headers,
                            &sections,
                            number_of_sections,
                        ) {
                            let orig = read_u64_le(pe_bytes, t_off)?;
                            let patched = orig.wrapping_add(delta);
                            exo_write_u64(proc, load_base + (target_rva as usize), patched)?;
                        }
                    }
                    _ => {
                        // 最小実装: 他タイプは無視
                    }
                }
            }
            off = ent_end;
        }
    }

    // kernel32 stubs (IAT target)
    let stubs = map_kernel32_stubs(proc)?;

    // Imports (kernel32.dll only)
    if import_rva != 0 && import_size != 0 {
        let import_off =
            rva_to_file_offset(import_rva, size_of_headers, &sections, number_of_sections)
                .ok_or(Error::InvalidArgument)?;
        let import_end = import_off.saturating_add(import_size as usize);
        if import_end > pe_bytes.len() {
            return Err(Error::InvalidArgument);
        }
        let mut off = import_off;
        while off + 20 <= import_end {
            let original_first_thunk = read_u32_le(pe_bytes, off)?;
            let name_rva = read_u32_le(pe_bytes, off + 12)?;
            let first_thunk = read_u32_le(pe_bytes, off + 16)?;
            off += 20;
            if original_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
                break;
            }

            let name_off =
                rva_to_file_offset(name_rva, size_of_headers, &sections, number_of_sections)
                    .ok_or(Error::InvalidArgument)?;
            let dll_name = read_cstr(pe_bytes, name_off)?;
            if !ascii_eq_ignore_case(dll_name, b"kernel32.dll") {
                return Err(Error::InvalidArgument);
            }

            let thunk_rva = if original_first_thunk != 0 {
                original_first_thunk
            } else {
                first_thunk
            };

            let mut idx = 0usize;
            loop {
                let entry_rva = thunk_rva as usize + idx * 8;
                let entry_off = match rva_to_file_offset(
                    entry_rva as u32,
                    size_of_headers,
                    &sections,
                    number_of_sections,
                ) {
                    Some(v) => v,
                    None => break,
                };
                if entry_off + 8 > pe_bytes.len() {
                    break;
                }
                let entry = read_u64_le(pe_bytes, entry_off)?;
                if entry == 0 {
                    break;
                }
                if (entry & 0x8000_0000_0000_0000) != 0 {
                    return Err(Error::InvalidArgument);
                }
                let imp_name_rva = entry as u32;
                let imp_off = rva_to_file_offset(
                    imp_name_rva,
                    size_of_headers,
                    &sections,
                    number_of_sections,
                )
                .ok_or(Error::InvalidArgument)?;
                // IMAGE_IMPORT_BY_NAME: hint(2) + name
                let name_bytes = read_cstr(pe_bytes, imp_off + 2)?;

                let addr = if ascii_eq_ignore_case(name_bytes, b"GetStdHandle") {
                    stubs.get_std_handle
                } else if ascii_eq_ignore_case(name_bytes, b"WriteFile") {
                    stubs.write_file
                } else if ascii_eq_ignore_case(name_bytes, b"ReadFile") {
                    stubs.read_file
                } else if ascii_eq_ignore_case(name_bytes, b"ExitProcess") {
                    stubs.exit_process
                } else if ascii_eq_ignore_case(name_bytes, b"CloseHandle") {
                    stubs.close_handle
                } else {
                    return Err(Error::InvalidArgument);
                };

                let iat_addr = load_base + (first_thunk as usize) + idx * 8;
                exo_write_u64(proc, iat_addr, addr as u64)?;
                idx += 1;
            }
        }
    }

    // Stack pages
    let stack_top = user_stack_top & !0xFusize;
    let start = (stack_top.saturating_sub(PAGE_SIZE * 8)) & !(PAGE_SIZE - 1);
    let end = (stack_top & !(PAGE_SIZE - 1)) + PAGE_SIZE;
    for page in (start..end).step_by(PAGE_SIZE) {
        exo_get_page(proc, page, PagePerm::R | PagePerm::W)?;
    }

    let entry = load_base + address_of_entry_point;
    crate::proc::set_entry(proc, entry, stack_top - 0x4000)?;
    Ok(())
}

/// 互換用の旧名
pub fn load_pe_hello(proc: &ProcCap, pe_bytes: &[u8], user_stack_top: usize) -> Result<()> {
    load_pe(proc, pe_bytes, user_stack_top)
}
