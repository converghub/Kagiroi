//! The Linux ELF loader's core (exec in the libOS, stage exec-L1): where a
//! Linux image's executable, dynamic linker and startup stack go, and what
//! the stack holds, as IOOS's loader (`ioos::elf`) lays out the first image
//! of a process, without allocation.
//!
//! The executable is read through [`File`] (bytes at an offset) and the new,
//! unpublished image is built through [`Image`] (fresh pages with their final
//! rights, bytes, whole pages of a file by reference, private zero spans).
//! [`plan`] checks the layout before any effect; [`load_segments`]
//! and [`build_stack`] then build the image. What the caller carries over
//! itself (the libOS image, the vDSO) is placed in ranges [`plan`] checked
//! against the new image. The rules are Linux's where the libOS answers for
//! Linux (E2BIG, the empty argv) and IOOS's elsewhere; the host tests and
//! IOOS's own tests (`ioos::elf::core_parity_tests`) hold them to the same
//! pages, bytes and stack.

use core::ops::Range;

/// A positive Linux errno.
pub type Errno = i64;
pub const EIO: Errno = 5;
pub const E2BIG: Errno = 7;
pub const ENOEXEC: Errno = 8;
pub const EFAULT: Errno = 14;

pub const PAGE: u64 = 4096;
pub const EM_AARCH64: u16 = 183;
pub const ET_EXEC: u16 = 2;
pub const ET_DYN: u16 = 3;
pub const PT_LOAD: u32 = 1;
pub const PT_INTERP: u32 = 3;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;
/// Page rights of [`Image::map`] (the Kernel's): read, write, execute.
pub const PERM_R: u32 = 1;
pub const PERM_W: u32 = 2;
pub const PERM_X: u32 = 4;

/// Where a position-independent executable normally starts.
pub const LOAD_BASE: u64 = 0x3_1000_0000;
/// Where a position-independent dynamic linker starts (below the executable).
pub const INTERP_BASE: u64 = 0x3_0000_0000;
/// An executable ends below the Linux break area.
pub const LOAD_LIMIT: u64 = 0x3_3000_0000;
/// Reserve a span only for a MiB or more of complete, private zero pages.
/// Keep the limited number of spans available for big runs and file mappings.
const MIN_ZERO_SPAN: u64 = 1 << 20;
/// The startup stack's top (16-byte aligned below it).
pub const STACK_TOP: u64 = 0x3_7FFF_EFF0;
/// A PT_INTERP name, its NUL included.
pub const INTERP_PATH_MAX: usize = 4096;
/// The program header table is read whole: one page at most, as Linux.
pub const PHDR_TABLE_MAX: usize = 4096;
const PHDR: usize = 56;
/// Linux's bound of one argument or environment string, its NUL included.
pub const MAX_ARG_STRLEN: usize = 32 * PAGE as usize;
/// Linux's least room for the startup strings (`ARG_MAX`).
const ARG_MIN: u64 = 32 * PAGE;
/// Linux's most room for them (three quarters of `_STK_LIM`).
const ARG_MOST: u64 = 6 << 20;
const RANDOM_LEN: u64 = 16;

pub const AT_NULL: u64 = 0;
pub const AT_PHDR: u64 = 3;
pub const AT_PHENT: u64 = 4;
pub const AT_PHNUM: u64 = 5;
pub const AT_PAGESZ: u64 = 6;
pub const AT_BASE: u64 = 7;
pub const AT_FLAGS: u64 = 8;
pub const AT_ENTRY: u64 = 9;
pub const AT_UID: u64 = 11;
pub const AT_EUID: u64 = 12;
pub const AT_GID: u64 = 13;
pub const AT_EGID: u64 = 14;
pub const AT_PLATFORM: u64 = 15;
pub const AT_HWCAP: u64 = 16;
pub const AT_CLKTCK: u64 = 17;
pub const AT_SECURE: u64 = 23;
pub const AT_RANDOM: u64 = 25;
pub const AT_HWCAP2: u64 = 26;
pub const AT_EXECFN: u64 = 31;
pub const AT_SYSINFO_EHDR: u64 = 33;
pub const AT_MINSIGSTKSZ: u64 = 51;
/// Most auxiliary vector pairs [`build_stack`] writes, AT_NULL included.
const AUXV_MAX: usize = 22;

/// An executable's bytes.
pub trait File {
    /// Its length in bytes.
    fn len(&self) -> u64;
    /// Exactly `out.len()` bytes at `offset` (within `len`).
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Errno>;
}

/// Which file a span of [`Image::map_file`] is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Main,
    Interp,
}

/// The new, unpublished image.
pub trait Image {
    /// A fresh page of zeros with its final rights (`PERM_*`). A page mapped
    /// again keeps what was written to it and gains the rights.
    fn map(&mut self, page: u64, perm: u32) -> Result<(), Errno>;
    /// A page of the startup stack (read-write).
    fn map_stack(&mut self, page: u64) -> Result<(), Errno> {
        self.map(page, PERM_R | PERM_W)
    }
    /// Bytes into mapped pages.
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Errno>;
    /// Zeros over mapped bytes. A target that knows they still are zero
    /// writes nothing.
    fn zero(&mut self, address: u64, len: u64) -> Result<(), Errno> {
        let zeros = [0u8; 512];
        let mut done = 0;
        while done < len {
            let n = (len - done).min(zeros.len() as u64);
            self.write(address + done, &zeros[..n as usize])?;
            done += n;
        }
        Ok(())
    }
    /// Whole pages of `which`'s file from `offset` (page aligned) at
    /// `pages` by reference, read-only (`PERM_R`) or read-execute
    /// (`PERM_R | PERM_X`). `false`: not this way; the bytes are written
    /// instead.
    fn map_file(
        &mut self,
        _which: Which,
        _offset: u64,
        _pages: Range<u64>,
        _perm: u32,
    ) -> Result<bool, Errno> {
        Ok(false)
    }
    /// Fresh, private read-write zero pages from `INTERP_BASE` up to
    /// `LOAD_LIMIT` (exclusive).
    /// A successful reservation needs no further maps or writes. A target
    /// without lazy anonymous pages can decline without modifying the image.
    fn map_zero(&mut self, _pages: Range<u64>) -> Result<bool, Errno> {
        Ok(false)
    }
}

/// Startup strings (argv or envp): each without its NUL.
pub trait Strings {
    /// How many; E2BIG past a bound the caller keeps.
    fn count(&self) -> Result<usize, Errno>;
    /// String `index` without its NUL; E2BIG when longer than
    /// `MAX_ARG_STRLEN - 1`.
    fn get(&self, index: usize) -> Result<&[u8], Errno>;
}

impl Strings for [&str] {
    fn count(&self) -> Result<usize, Errno> {
        Ok(self.len())
    }
    fn get(&self, index: usize) -> Result<&[u8], Errno> {
        Ok(self[index].as_bytes())
    }
}

impl Strings for [&[u8]] {
    fn count(&self) -> Result<usize, Errno> {
        Ok(self.len())
    }
    fn get(&self, index: usize) -> Result<&[u8], Errno> {
        Ok(self[index])
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut word = [0u8; 8];
    word.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(word)
}

/// One program header's loading fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub kind: u32,
    pub flags: u32,
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
}

fn segment_at(table: &[u8], index: usize) -> Segment {
    let h = &table[index * PHDR..(index + 1) * PHDR];
    Segment {
        kind: u32_at(h, 0),
        flags: u32_at(h, 4),
        offset: u64_at(h, 8),
        vaddr: u64_at(h, 16),
        filesz: u64_at(h, 32),
        memsz: u64_at(h, 40),
    }
}

/// An ELF64 executable's header, its program headers (56 bytes each, read
/// at the file's stride) and its PT_LOAD bounds. Kept in the caller's
/// storage: one table is a page.
pub struct Elf {
    kind: u16,
    entry: u64,
    phoff: u64,
    phentsize: u64,
    count: usize,
    table: [u8; PHDR_TABLE_MAX],
    min: u64,
    max: u64,
    interp: Option<(u64, usize)>,
    file_len: u64,
}

impl Default for Elf {
    fn default() -> Self {
        Self::new()
    }
}

impl Elf {
    pub const fn new() -> Self {
        Self {
            kind: 0,
            entry: 0,
            phoff: 0,
            phentsize: 0,
            count: 0,
            table: [0; PHDR_TABLE_MAX],
            min: 0,
            max: 0,
            interp: None,
            file_len: 0,
        }
    }

    /// Reads and checks `file`'s header and program headers (ENOEXEC: not an
    /// AArch64 ELF64 executable this loader places).
    pub fn read(&mut self, file: &mut impl File) -> Result<(), Errno> {
        self.count = 0;
        self.interp = None;
        let len = file.len();
        if len < 64 {
            return Err(ENOEXEC);
        }
        let mut h = [0u8; 64];
        file.read(0, &mut h)?;
        if &h[..6] != b"\x7fELF\x02\x01"
            || !matches!(u16_at(&h, 16), ET_EXEC | ET_DYN)
            || u16_at(&h, 18) != EM_AARCH64
        {
            return Err(ENOEXEC);
        }
        let phentsize = u16_at(&h, 54) as u64;
        let count = u16_at(&h, 56) as usize;
        let phoff = u64_at(&h, 32);
        if phentsize < PHDR as u64
            || count == 0
            || count * PHDR > PHDR_TABLE_MAX
            || phentsize
                .checked_mul(count as u64)
                .and_then(|n| n.checked_add(phoff))
                .is_none_or(|end| end > len)
        {
            return Err(ENOEXEC);
        }
        for i in 0..count {
            file.read(
                phoff + i as u64 * phentsize,
                &mut self.table[i * PHDR..(i + 1) * PHDR],
            )?;
        }
        let mut min = u64::MAX;
        let mut max = 0u64;
        let mut interp = None;
        for i in 0..count {
            let s = segment_at(&self.table, i);
            if s.kind == PT_INTERP {
                let size = usize::try_from(s.filesz).map_err(|_| ENOEXEC)?;
                if interp.is_some()
                    || !(2..=INTERP_PATH_MAX).contains(&size)
                    || s.offset.checked_add(s.filesz).is_none_or(|end| end > len)
                {
                    return Err(ENOEXEC);
                }
                interp = Some((s.offset, size));
            }
            if s.kind != PT_LOAD {
                continue;
            }
            if s.filesz > s.memsz || s.offset.checked_add(s.filesz).is_none_or(|end| end > len) {
                return Err(ENOEXEC);
            }
            min = min.min(s.vaddr);
            max = max.max(s.vaddr.checked_add(s.memsz).ok_or(ENOEXEC)?);
        }
        self.kind = u16_at(&h, 16);
        self.entry = u64_at(&h, 24);
        self.phoff = phoff;
        self.phentsize = phentsize;
        self.min = if min == u64::MAX { 0 } else { min };
        self.max = max;
        self.interp = interp;
        self.file_len = len;
        self.count = count;
        Ok(())
    }

    /// Program header `index` (below [`Elf::segments`]).
    pub fn segment(&self, index: usize) -> Segment {
        segment_at(&self.table, index)
    }

    pub fn segments(&self) -> usize {
        self.count
    }

    pub fn is_dynamic(&self) -> bool {
        self.kind == ET_DYN
    }

    /// The dynamic linker's name (PT_INTERP, without its NUL), read into
    /// `out`: absolute and in its plain form (no empty, `.` or `..` part, no
    /// trailing `/`), else ENOEXEC.
    pub fn interpreter<'a>(
        &self,
        file: &mut impl File,
        out: &'a mut [u8; INTERP_PATH_MAX],
    ) -> Result<Option<&'a [u8]>, Errno> {
        let Some((offset, len)) = self.interp else {
            return Ok(None);
        };
        file.read(offset, &mut out[..len])?;
        let name = &out[..len];
        if name[len - 1] != 0 || name[..len - 1].contains(&0) {
            return Err(ENOEXEC);
        }
        let name = &name[..len - 1];
        if !plain_absolute(name) {
            return Err(ENOEXEC);
        }
        Ok(Some(name))
    }
}

/// Absolute, valid UTF-8, no surrounding white space, and no empty, `.` or
/// `..` component (`/` alone is plain).
fn plain_absolute(name: &[u8]) -> bool {
    let Ok(text) = core::str::from_utf8(name) else {
        return false;
    };
    if !text.starts_with('/') || text.trim() != text {
        return false;
    }
    text == "/"
        || text[1..]
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
}

/// The pages `[vaddr, vaddr + memsz)` take; the address and the file offset
/// must agree below a page.
fn segment_pages(vaddr: u64, offset: u64, memsz: u64) -> Result<Range<u64>, Errno> {
    let mask = PAGE - 1;
    if vaddr & mask != offset & mask {
        return Err(ENOEXEC);
    }
    let start = vaddr & !mask;
    if memsz == 0 {
        return Ok(start..start);
    }
    let end = vaddr
        .checked_add(memsz)
        .and_then(|end| end.checked_add(mask))
        .ok_or(ENOEXEC)?
        & !mask;
    Ok(start..end)
}

fn overlap(a: &Range<u64>, b: &Range<u64>) -> bool {
    !a.is_empty() && !b.is_empty() && a.start < b.end && b.start < a.end
}

/// One ELF placed in the new image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub bias: u64,
    pub entry: u64,
    pub phdr: u64,
    pub phent: u64,
    pub phnum: u64,
    /// The pages its PT_LOADs span.
    pub extent: Range<u64>,
}

impl Placed {
    /// Places `elf` at `bias`: its entry in an executable PT_LOAD and its
    /// program headers in a loaded one, else ENOEXEC.
    fn at(elf: &Elf, bias: u64) -> Result<Self, Errno> {
        let entry = elf.entry.checked_add(bias).ok_or(ENOEXEC)?;
        let phdr = elf
            .min
            .checked_add(bias)
            .and_then(|base| base.checked_add(elf.phoff))
            .ok_or(ENOEXEC)?;
        let phdr_end = phdr
            .checked_add(elf.phentsize * elf.count as u64)
            .ok_or(ENOEXEC)?;
        let mut executable_entry = false;
        let mut mapped_phdr = false;
        for i in 0..elf.count {
            let s = elf.segment(i);
            if s.kind != PT_LOAD {
                continue;
            }
            let start = s.vaddr.checked_add(bias).ok_or(ENOEXEC)?;
            let end = start.checked_add(s.memsz).ok_or(ENOEXEC)?;
            segment_pages(start, s.offset, s.memsz)?;
            executable_entry |= start <= entry && entry < end && s.flags & PF_X != 0;
            mapped_phdr |= start <= phdr && phdr_end <= end;
        }
        if entry == 0 || phdr == 0 || !executable_entry || !mapped_phdr {
            return Err(ENOEXEC);
        }
        let start = elf.min.checked_add(bias).ok_or(ENOEXEC)?;
        let end = elf
            .max
            .checked_add(bias)
            .and_then(|end| end.checked_add(PAGE - 1))
            .ok_or(ENOEXEC)?;
        Ok(Self {
            bias,
            entry,
            phdr,
            phent: elf.phentsize,
            phnum: elf.count as u64,
            extent: (start & !(PAGE - 1))..(end & !(PAGE - 1)),
        })
    }
}

/// Keep the usual base whenever possible. Only when a PIE would reach the
/// break area, place it as high as fits below that area. The low end must
/// stay in the same window, clear of the actual linker (checked by plan).
fn main_bias(elf: &Elf) -> Result<u64, Errno> {
    if elf.kind != ET_DYN || elf.min > LOAD_BASE {
        return Ok(0);
    }
    let bias = LOAD_BASE - elf.min;
    if elf
        .max
        .checked_add(bias)
        .is_some_and(|end| end < LOAD_LIMIT)
    {
        return Ok(bias);
    }
    let mut alignment = PAGE;
    for i in 0..elf.count {
        let s = elf.segment(i);
        if s.kind != PT_LOAD {
            continue;
        }
        let align = u64_at(&elf.table, i * PHDR + 48);
        if align <= 1 {
            continue;
        }
        if !align.is_power_of_two() || (s.vaddr ^ s.offset) & (align - 1) != 0 {
            return Err(ENOEXEC);
        }
        alignment = alignment.max(align);
    }
    let bias = (LOAD_LIMIT - 1).checked_sub(elf.max).ok_or(ENOEXEC)? & !(alignment - 1);
    if elf.min.checked_add(bias).ok_or(ENOEXEC)? < INTERP_BASE {
        return Err(ENOEXEC);
    }
    Ok(bias)
}

/// The dynamic linker's bias: position independent, from `INTERP_BASE` to
/// below `LOAD_BASE`.
fn interp_bias(elf: &Elf) -> Result<u64, Errno> {
    if elf.kind == ET_DYN && INTERP_BASE >= elf.min {
        let bias = INTERP_BASE - elf.min;
        if elf.max.saturating_add(bias) >= LOAD_BASE || bias == 0 {
            return Err(ENOEXEC);
        }
        return Ok(bias);
    }
    Err(ENOEXEC)
}

/// The complete startup stack: every page is mapped before the image runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stack {
    pub top: u64,
    pub start: u64,
    pub end: u64,
}

impl Stack {
    /// `pages` pages ending a page above the 16-byte aligned `top`.
    pub fn new(top: u64, pages: u64) -> Option<Self> {
        let top = top & !15;
        let end = (top & !(PAGE - 1)).checked_add(2 * PAGE)?;
        let start = end.checked_sub(pages.checked_mul(PAGE)?)?;
        if pages == 0 || start < PAGE || top < start || top >= end {
            return None;
        }
        Some(Self { top, start, end })
    }

    pub fn bytes(&self) -> u64 {
        self.end - self.start
    }
}

/// The vDSO's page: two pages below the stack (a guard page between),
/// clear of both ELFs.
pub fn vdso_placement(
    stack: &Stack,
    main: &Range<u64>,
    interp: Option<&Range<u64>>,
) -> Option<u64> {
    let end = stack.start.checked_sub(PAGE)?;
    let start = end.checked_sub(PAGE)?;
    let page = start..end;
    if start < PAGE || overlap(&page, main) || interp.is_some_and(|other| overlap(&page, other)) {
        return None;
    }
    Some(start)
}

/// The caller's facts the auxiliary vector carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aux<'a> {
    pub uid: u32,
    pub euid: u32,
    pub gid: u32,
    pub egid: u32,
    pub hwcap: u64,
    /// AT_PLATFORM's string (1 to 32 bytes).
    pub platform: Option<&'a [u8]>,
    pub minsigstksz: Option<u64>,
}

/// What the new image starts with.
pub struct Args<'a, A: Strings + ?Sized, E: Strings + ?Sized> {
    pub argv: &'a A,
    pub envp: &'a E,
    /// AT_EXECFN's string: the executable's name.
    pub execfn: &'a [u8],
    pub aux: Aux<'a>,
    pub random: [u8; RANDOM_LEN as usize],
}

/// Where everything goes. No effect has happened yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub main: Placed,
    pub interp: Option<Placed>,
    pub vdso: Option<u64>,
    pub stack: Stack,
    /// The initial stack pointer: argc there.
    pub sp: u64,
    argc: usize,
    envc: usize,
    execfn_at: u64,
    platform_at: Option<u64>,
    random_at: u64,
}

/// The first values of the new execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub main_bias: u64,
    pub main_entry: u64,
    /// AT_BASE (0 without a dynamic linker).
    pub interp_bias: u64,
    /// The dynamic linker's entry, else the executable's.
    pub entry: u64,
    pub sp: u64,
}

impl Plan {
    pub fn receipt(&self) -> Receipt {
        Receipt {
            main_bias: self.main.bias,
            main_entry: self.main.entry,
            interp_bias: self.interp.as_ref().map_or(0, |p| p.bias),
            entry: self.interp.as_ref().map_or(self.main.entry, |p| p.entry),
            sp: self.sp,
        }
    }
}

/// Linux's room for the startup strings and pointers on a stack of
/// `stack_bytes` (its RLIMIT_STACK): a quarter, at least `ARG_MIN`, at most
/// `ARG_MOST`.
pub fn startup_room(stack_bytes: u64) -> u64 {
    (stack_bytes / 4).min(ARG_MOST).max(ARG_MIN)
}

/// The argument count Linux starts an image with: an empty argv is one
/// empty string.
fn effective_argc(argc: usize) -> usize {
    argc.max(1)
}

fn arg(argv: &(impl Strings + ?Sized), argc: usize, index: usize) -> Result<&[u8], Errno> {
    if argc == 0 { Ok(b"") } else { argv.get(index) }
}

/// Checks and places everything: `main` and its dynamic linker, the stack,
/// the vDSO (only at `vdso`, where the caller has it), the `carried` ranges
/// (clear of all of these), and the startup strings within Linux's room
/// (E2BIG). ENOEXEC for an image that cannot be placed so.
pub fn plan<A: Strings + ?Sized, E: Strings + ?Sized>(
    main: &Elf,
    interp: Option<&Elf>,
    stack: Stack,
    vdso: Option<u64>,
    carried: &[Range<u64>],
    args: &Args<'_, A, E>,
) -> Result<Plan, Errno> {
    if main.count == 0 || interp.is_some_and(|elf| elf.count == 0) {
        return Err(ENOEXEC);
    }
    if main.interp.is_some() != interp.is_some() {
        return Err(ENOEXEC);
    }
    let main_placed = Placed::at(main, main_bias(main)?)?;
    let stack_extent = stack.start..stack.end;
    if overlap(&main_placed.extent, &stack_extent) {
        return Err(ENOEXEC);
    }
    let interp_placed = match interp {
        Some(elf) => {
            let placed = Placed::at(elf, interp_bias(elf)?)?;
            if overlap(&placed.extent, &main_placed.extent)
                || overlap(&placed.extent, &stack_extent)
            {
                return Err(ENOEXEC);
            }
            Some(placed)
        }
        None => None,
    };
    let vdso = vdso_placement(
        &stack,
        &main_placed.extent,
        interp_placed.as_ref().map(|p| &p.extent),
    )
    .filter(|at| vdso == Some(*at));
    let vdso_extent = vdso.map_or(0..0, |at| at..at + PAGE);
    let none = 0..0;
    let interp_extent = interp_placed.as_ref().map_or(&none, |p| &p.extent);
    for range in carried {
        if [
            &main_placed.extent,
            &stack_extent,
            interp_extent,
            &vdso_extent,
        ]
        .iter()
        .any(|other| overlap(range, other))
        {
            return Err(ENOEXEC);
        }
    }

    // Linux's limits (`bprm_stack_limits`, `copy_strings`): the pointers
    // and the strings, the executable's name among them, share the room.
    let argc = args.argv.count()?;
    let envc = args.envp.count()?;
    let pointers = (effective_argc(argc) as u64)
        .checked_add(envc as u64)
        .and_then(|n| n.checked_mul(8))
        .ok_or(E2BIG)?;
    let room = startup_room(stack.bytes());
    if room <= pointers {
        return Err(E2BIG);
    }
    let room = room - pointers;
    let mut strings = 0u64;
    let mut add = |s: &[u8]| -> Result<(), Errno> {
        if s.len() >= MAX_ARG_STRLEN {
            return Err(E2BIG);
        }
        strings += s.len() as u64 + 1;
        if strings > room { Err(E2BIG) } else { Ok(()) }
    };
    add(args.execfn)?;
    for i in 0..effective_argc(argc) {
        add(arg(args.argv, argc, i)?)?;
    }
    for i in 0..envc {
        add(args.envp.get(i)?)?;
    }
    if args.execfn.is_empty() || args.execfn.contains(&0) {
        return Err(ENOEXEC);
    }

    // IOOS's layout: the argument strings down from the top, then the
    // environment, the executable's name, the platform, the random bytes,
    // and below them the words (16-byte aligned).
    let execfn_at = stack.top - strings;
    let platform_at = match args.aux.platform {
        Some(name) if name.is_empty() || name.len() > 32 => return Err(ENOEXEC),
        Some(name) => Some(execfn_at - (name.len() as u64 + 1)),
        None => None,
    };
    let random_at = platform_at.unwrap_or(execfn_at) - RANDOM_LEN;
    let auxv = auxv_pairs(interp_placed.is_some(), vdso.is_some(), &args.aux);
    let words = 1 + (effective_argc(argc) + 1) + (envc + 1) + 2 * auxv;
    let sp = ((random_at & !15) - 8 * words as u64) & !15;
    if sp < stack.start || sp < PAGE {
        return Err(E2BIG);
    }
    Ok(Plan {
        main: main_placed,
        interp: interp_placed,
        vdso,
        stack,
        sp,
        argc,
        envc,
        execfn_at,
        platform_at,
        random_at,
    })
}

fn auxv_pairs(base: bool, vdso: bool, aux: &Aux<'_>) -> usize {
    17 + usize::from(base)
        + usize::from(aux.platform.is_some())
        + usize::from(aux.minsigstksz.is_some())
        + usize::from(vdso)
}

/// The rights a segment's pages get: readable when readable or executable.
fn segment_perm(flags: u32) -> u32 {
    let mut perm = 0;
    if flags & (PF_R | PF_X) != 0 {
        perm |= PERM_R;
    }
    if flags & PF_W != 0 {
        perm |= PERM_W;
    }
    if flags & PF_X != 0 {
        perm |= PERM_X;
    }
    perm
}

/// Loads `elf`'s PT_LOADs at `placed.bias` into `image` with their final
/// rights. Whole pages of a read-only or read-execute segment's file bytes
/// that no other segment shares are `which`'s file by reference where the
/// image takes them so; every other byte of the file is read from `file`
/// through `bounce` and written (a page's part before its segment is the
/// file's too, as Linux maps it). A run of private read-write pages wholly
/// past the file bytes can instead be reserved as zero on demand.
pub fn load_segments(
    image: &mut impl Image,
    which: Which,
    elf: &Elf,
    file: &mut impl File,
    placed: &Placed,
    bounce: &mut [u8],
) -> Result<(), Errno> {
    if bounce.is_empty() || file.len() != elf.file_len {
        return Err(EIO);
    }
    // A newly admitted oversized PIE must not fall back to materializing
    // its large zero runs if a reservation fails or overlaps other segments.
    let shifted = which == Which::Main && elf.is_dynamic() && placed.extent.start < LOAD_BASE;
    let mut eager_zero_bytes = 0;
    for i in 0..elf.count {
        let s = elf.segment(i);
        if s.kind != PT_LOAD {
            continue;
        }
        let address = s.vaddr.checked_add(placed.bias).ok_or(ENOEXEC)?;
        let pages = segment_pages(address, s.offset, s.memsz)?;
        let perm = segment_perm(s.flags);
        let prefix = address - pages.start;
        let src = s.offset.checked_sub(prefix).ok_or(ENOEXEC)?;
        let bytes = s.filesz + prefix;
        let zero = address + s.filesz..address + s.memsz;
        let zero_end = zero.end & !(PAGE - 1);
        let mut reserve =
            perm == PERM_R | PERM_W && pages.start >= INTERP_BASE && pages.end <= LOAD_LIMIT;
        if shifted && !reserve && zero_end.saturating_sub(zero.start) >= MIN_ZERO_SPAN {
            return Err(ENOEXEC);
        }
        let mut bound = pages.start..pages.start;
        if perm == PERM_R || perm == PERM_R | PERM_X {
            let mut run = pages.start..pages.start + bytes / PAGE * PAGE;
            // A page another PT_LOAD also maps keeps both segments' bytes.
            while !run.is_empty() && shared(elf, i, placed.bias, run.start..run.start + PAGE)? {
                run.start += PAGE;
            }
            while !run.is_empty() && shared(elf, i, placed.bias, run.end - PAGE..run.end)? {
                run.end -= PAGE;
            }
            if !run.is_empty()
                && !shared(elf, i, placed.bias, run.clone())?
                && image.map_file(which, src + (run.start - pages.start), run.clone(), perm)?
            {
                bound = run;
            }
        }
        let mut page = pages.start;
        while page < pages.end {
            if bound.contains(&page) {
                page = bound.end;
                continue;
            }
            if zero.start <= page && page < zero_end {
                if reserve && zero_end - page >= MIN_ZERO_SPAN {
                    let mut end = private_end(elf, i, placed.bias, page..zero_end)?;
                    let entry_page = placed.entry & !(PAGE - 1);
                    if (page..end).contains(&entry_page) {
                        end = entry_page;
                    }
                    if end - page >= MIN_ZERO_SPAN {
                        if image.map_zero(page..end)? {
                            page = end;
                            continue;
                        }
                        if shifted {
                            return Err(ENOEXEC);
                        }
                        reserve = false;
                    }
                }
                if shifted {
                    eager_zero_bytes += PAGE;
                    if eager_zero_bytes >= MIN_ZERO_SPAN {
                        return Err(ENOEXEC);
                    }
                }
            }
            let mut p = perm;
            // The entry's page is executable (IOOS's rule).
            if placed.entry >= address
                && placed.entry < address + s.memsz
                && page == placed.entry & !(PAGE - 1)
            {
                p |= PERM_R | PERM_X;
            }
            image.map(page, p)?;
            let rel = page - pages.start;
            let amount = bytes.saturating_sub(rel).min(PAGE);
            let mut done = 0;
            while done < amount {
                let n = (amount - done).min(bounce.len() as u64) as usize;
                file.read(src + rel + done, &mut bounce[..n])?;
                image.write(page + done, &bounce[..n])?;
                done += n as u64;
            }
            // A new page is already zero. On a shared page clear only
            // this segment's tail after copying its file prefix.
            let here = zero.start.max(page)..zero.end.min(page + PAGE);
            if !here.is_empty() && shared(elf, i, placed.bias, page..page + PAGE)? {
                image.zero(here.start, here.end - here.start)?;
            }
            page += PAGE;
        }
    }
    Ok(())
}

/// Whether a PT_LOAD of `elf` other than `own` maps a page of `run`.
fn shared(elf: &Elf, own: usize, bias: u64, run: Range<u64>) -> Result<bool, Errno> {
    let end = run.end;
    Ok(private_end(elf, own, bias, run)? != end)
}

/// End of the prefix that no other PT_LOAD maps. A shared page inside
/// a large zero area splits it into independent reservations on both sides.
fn private_end(elf: &Elf, own: usize, bias: u64, mut run: Range<u64>) -> Result<u64, Errno> {
    for i in 0..elf.count {
        let s = elf.segment(i);
        if i == own || s.kind != PT_LOAD {
            continue;
        }
        let address = s.vaddr.checked_add(bias).ok_or(ENOEXEC)?;
        let other = segment_pages(address, s.offset, s.memsz)?;
        if overlap(&run, &other) {
            run.end = other.start.max(run.start);
            if run.is_empty() {
                break;
            }
        }
    }
    Ok(run.end)
}

/// Maps the whole stack and writes the startup image: argc, argv, envp,
/// the auxiliary vector, and the strings and random bytes they point at.
/// `args` must be what [`plan`] placed.
pub fn build_stack<A: Strings + ?Sized, E: Strings + ?Sized>(
    image: &mut impl Image,
    plan: &Plan,
    args: &Args<'_, A, E>,
) -> Result<(), Errno> {
    let stack = plan.stack;
    let mut page = stack.start;
    while page < stack.end {
        image.map_stack(page)?;
        page += PAGE;
    }
    let (argc, envc) = (plan.argc, plan.envc);
    if args.argv.count()? != argc || args.envp.count()? != envc {
        return Err(EFAULT);
    }
    // The strings, each below the previous one (their NULs are the pages'
    // zeros).
    let mut cursor = stack.top;
    let mut place = |image: &mut _, s: &[u8]| -> Result<u64, Errno> {
        cursor = cursor.checked_sub(s.len() as u64 + 1).ok_or(EFAULT)?;
        if cursor < plan.random_at + RANDOM_LEN {
            return Err(EFAULT);
        }
        write_some(image, cursor, s)?;
        Ok(cursor)
    };
    for i in 0..effective_argc(argc) {
        place(image, arg(args.argv, argc, i)?)?;
    }
    for i in 0..envc {
        place(image, args.envp.get(i)?)?;
    }
    if place(image, args.execfn)? != plan.execfn_at {
        return Err(EFAULT);
    }
    if let (Some(at), Some(name)) = (plan.platform_at, args.aux.platform) {
        write_some(image, at, name)?;
    }
    image.write(plan.random_at, &args.random)?;

    // The words, in chunks.
    let mut words = Words {
        buf: [0; 32],
        used: 0,
        at: plan.sp,
    };
    words.push(image, effective_argc(argc) as u64)?;
    let mut cursor = stack.top;
    for i in 0..effective_argc(argc) {
        cursor -= arg(args.argv, argc, i)?.len() as u64 + 1;
        words.push(image, cursor)?;
    }
    words.push(image, 0)?;
    for i in 0..envc {
        cursor -= args.envp.get(i)?.len() as u64 + 1;
        words.push(image, cursor)?;
    }
    words.push(image, 0)?;
    if cursor - (args.execfn.len() as u64 + 1) != plan.execfn_at {
        return Err(EFAULT);
    }
    let mut auxv = [(0u64, 0u64); AUXV_MAX];
    let n = auxv_of(plan, &args.aux, &mut auxv);
    for (key, value) in &auxv[..n] {
        words.push(image, *key)?;
        words.push(image, *value)?;
    }
    words.flush(image)?;
    if words.at > plan.random_at & !15 {
        return Err(EFAULT);
    }
    Ok(())
}

/// Writes `bytes` (possibly empty) at `at`.
fn write_some(image: &mut impl Image, at: u64, bytes: &[u8]) -> Result<(), Errno> {
    if bytes.is_empty() {
        Ok(())
    } else {
        image.write(at, bytes)
    }
}

struct Words {
    buf: [u64; 32],
    used: usize,
    at: u64,
}

impl Words {
    fn push(&mut self, image: &mut impl Image, word: u64) -> Result<(), Errno> {
        self.buf[self.used] = word;
        self.used += 1;
        if self.used == self.buf.len() {
            self.flush(image)?;
        }
        Ok(())
    }
    fn flush(&mut self, image: &mut impl Image) -> Result<(), Errno> {
        if self.used == 0 {
            return Ok(());
        }
        let mut bytes = [0u8; 256];
        for (i, word) in self.buf[..self.used].iter().enumerate() {
            bytes[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
        }
        image.write(self.at, &bytes[..self.used * 8])?;
        self.at += self.used as u64 * 8;
        self.used = 0;
        Ok(())
    }
}

/// The auxiliary vector, in IOOS's order; its length.
fn auxv_of(plan: &Plan, aux: &Aux<'_>, out: &mut [(u64, u64); AUXV_MAX]) -> usize {
    let mut n = 0;
    let mut push = |key, value| {
        out[n] = (key, value);
        n += 1;
    };
    push(AT_PHDR, plan.main.phdr);
    push(AT_PHENT, plan.main.phent);
    push(AT_PHNUM, plan.main.phnum);
    push(AT_FLAGS, 0);
    push(AT_UID, u64::from(aux.uid));
    push(AT_EUID, u64::from(aux.euid));
    push(AT_GID, u64::from(aux.gid));
    push(AT_EGID, u64::from(aux.egid));
    push(AT_HWCAP, aux.hwcap);
    push(AT_CLKTCK, 100);
    push(AT_PAGESZ, PAGE);
    if let Some(interp) = &plan.interp {
        push(AT_BASE, interp.bias);
    }
    push(AT_ENTRY, plan.main.entry);
    push(
        AT_SECURE,
        u64::from(aux.uid != aux.euid || aux.gid != aux.egid),
    );
    push(AT_RANDOM, plan.random_at);
    push(AT_HWCAP2, 0);
    push(AT_EXECFN, plan.execfn_at);
    if let Some(at) = plan.platform_at {
        push(AT_PLATFORM, at);
    }
    if let Some(size) = aux.minsigstksz {
        push(AT_MINSIGSTKSZ, size);
    }
    if let Some(at) = plan.vdso {
        push(AT_SYSINFO_EHDR, at);
    }
    push(AT_NULL, 0);
    n
}

#[cfg(test)]
mod tests;
