//! AMD64 Linux in private guest memory. Static PIEs still relocate themselves.
//! The bundled linker consults only the explicitly supplied, immutable images.
use super::*;
use std::collections::BTreeMap;
use std::ops::Range;

mod dynamic;
mod files;
mod gnu;
mod ifunc;
mod lifecycle;
mod link;
mod musl;
mod process;
mod runtime;
mod tls;
mod version;

const STACK_TOP: u64 = CALLS - PAGE;
const STACK_BYTES: u64 = 8 * 1024 * 1024;
const PIE: u64 = 0x5500_0000_0000;
const DSO_BASE: u64 = 0x6000_0000_0000;
const DSO_SLOT: u64 = 1 << 32;

struct Segment {
    start: u64,
    offset: u64,
    file: u64,
    size: u64,
    flags: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Interpreter {
    Linux,
    Multiarch,
    Musl,
}

struct Object<'a> {
    image: Image<'a>,
    bias: u64,
    entry: u64,
    header: u64,
    count: u64,
    end: u64,
    loads: Vec<Segment>,
    dynamic: Option<Image<'a>>,
    interpreter: Option<Interpreter>,
    tls_header: Option<u64>,
    relro: Range<u64>,
}

impl<'a> Object<'a> {
    fn parse(image: Image<'a>, slot: Option<usize>) -> Result<Self> {
        let count = u64::from(image.u16(56)?);
        let table = image.u64(32)?;
        check(
            image.bytes(0, 7)? == b"\x7fELF\x02\x01\x01"
                && matches!(image.0[7], 0 | 3)
                && image.u16(18)? == 62
                && image.u32(20)? == 1
                && image.u16(52)? == 64
                && image.u16(54)? == 56
                && (1..=512).contains(&count)
                && table >= 64,
            "expected x86-64 Linux ELF64",
        )?;
        image.bytes(table, count * 56)?;
        let bias = match (image.u16(16)?, slot) {
            (2, None) => 0,
            (3, None) => PIE,
            (3, Some(i)) => DSO_BASE + i as u64 * DSO_SLOT,
            (_, Some(_)) => return Err("expected an ELF shared object".into()),
            _ => return Err("choose an executable ELF".into()),
        };
        let pc = image.u64(24)?;
        let mut obj = Self {
            image,
            bias,
            entry: bias.checked_add(pc).ok_or(LAYOUT)?,
            header: 0,
            count,
            end: 0,
            loads: Vec::new(),
            dynamic: None,
            interpreter: None,
            tls_header: None,
            relro: 0..0,
        };
        let mut dynamic = None;
        let mut interpreter = None;
        for n in 0..count {
            let p = table + 56 * n;
            let flags = image.u32(p + 4)?;
            let offset = image.u64(p + 8)?;
            let start = image.u64(p + 16)?;
            let file = image.u64(p + 32)?;
            let size = image.u64(p + 40)?;
            let align = image.u64(p + 48)?;
            match image.u32(p)? {
                1 => {}
                2 => {
                    check(
                        dynamic.is_none() && file <= size,
                        "invalid ELF dynamic segment",
                    )?;
                    dynamic = Some((offset, start, file));
                    continue;
                }
                3 => {
                    // Only ABI identifiers. No host interpreter is ever opened.
                    check(
                        obj.interpreter.is_none() && file <= size,
                        "unsupported ELF interpreter",
                    )?;
                    interpreter = Some((offset, start, file));
                    obj.interpreter = Some(match image.bytes(offset, file)? {
                        b"/lib64/ld-linux-x86-64.so.2\0" => Interpreter::Linux,
                        b"/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2\0" => Interpreter::Multiarch,
                        b"/lib/ld-musl-x86_64.so.1\0" => Interpreter::Musl,
                        _ => return Err("unsupported ELF interpreter".into()),
                    });
                    continue;
                }
                7 => {
                    check(
                        obj.tls_header.replace(p).is_none(),
                        "duplicate ELF TLS header",
                    )?;
                    continue;
                }
                0x6474e551 if flags & 1 != 0 => {
                    return Err("executable stack is not supported".into());
                }
                0x6474e552 => {
                    let addr = start.checked_add(bias).ok_or(LAYOUT)?;
                    region(addr, size)?;
                    check(obj.relro.end == 0, "duplicate ELF RELRO")?;
                    obj.relro = (addr & !(PAGE - 1))..((addr + size) & !(PAGE - 1));
                    continue;
                }
                _ => continue,
            }
            let addr = start.checked_add(bias).ok_or(LAYOUT)?;
            image.bytes(offset, file)?;
            region(addr, size)?;
            check(
                file <= size
                    && addr >= PAGE
                    && addr + size <= STACK_TOP - STACK_BYTES
                    && (slot.is_none() || start + size <= DSO_SLOT)
                    && offset % PAGE == addr % PAGE
                    && (align <= 1 || (align.is_power_of_two() && addr % align == offset % align)),
                LAYOUT,
            )?;
            check(
                flags & 4 != 0 && flags & 3 != 3,
                "invalid ELF code permissions",
            )?;
            if size == 0 {
                continue;
            }
            if table >= offset && table + count * 56 <= offset + file {
                obj.header = addr + table - offset;
            }
            obj.end = obj.end.max(page_size(addr + size)?);
            obj.loads.push(Segment {
                start,
                offset,
                file,
                size,
                flags,
            });
        }
        obj.loads.sort_by_key(|s| s.start);
        for pair in obj.loads.windows(2) {
            check(
                page_size(pair[0].start + pair[0].size)? <= pair[1].start,
                "overlapping ELF segments",
            )?;
        }
        check(!obj.loads.is_empty(), LAYOUT)?;
        if slot.is_none() {
            check(
                pc > 0 && obj.executable(obj.entry),
                "ELF has no executable entry",
            )?;
        } else if let Some((offset, start, file)) = interpreter {
            check(
                obj.file_offset(start, file)? == offset,
                "invalid ELF interpreter mapping",
            )?;
        }
        if let Some((offset, start, file)) = dynamic {
            check(
                obj.file_offset(start, file)? == offset
                    && (16..=4096 * 16).contains(&file)
                    && file % 16 == 0,
                "invalid ELF dynamic table",
            )?;
            obj.dynamic = Some(Image(image.bytes(offset, file)?));
        }
        Ok(obj)
    }

    fn segment(&self, start: u64, len: u64) -> Result<&Segment> {
        let i = self.loads.partition_point(|s| s.start <= start);
        let s = self.loads.get(i.wrapping_sub(1)).ok_or(LAYOUT)?;
        check(
            start - s.start <= s.size && len <= s.size - (start - s.start),
            LAYOUT,
        )?;
        Ok(s)
    }

    fn file_offset(&self, start: u64, len: u64) -> Result<u64> {
        let s = self.segment(start, len)?;
        check(
            start - s.start + len <= s.file,
            "ELF table outside file data",
        )?;
        Ok(s.offset + (start - s.start))
    }

    fn bytes(&self, start: u64, len: u64) -> Result<Image<'a>> {
        Ok(Image(self.image.bytes(self.file_offset(start, len)?, len)?))
    }

    fn executable(&self, address: u64) -> bool {
        address.checked_sub(self.bias).is_some_and(|v| {
            self.segment(v, 1)
                .is_ok_and(|s| s.flags & 1 != 0 && v - s.start < s.file)
        })
    }

    // Permissions apply to whole maps. Split off complete RELRO pages and
    // seal them read-only immediately after eager relocation.
    fn install(&self, relro: &mut Vec<(u64, u64)>, linking: bool) -> Result<()> {
        let initial = relro.len();
        for s in &self.loads {
            let addr = self.bias + s.start;
            let base = addr & !(PAGE - 1);
            let end = page_size(addr + s.size)?;
            let left = self.relro.start.max(base);
            let right = self.relro.end.min(end);
            if linking && s.flags & 2 != 0 && left < right {
                if base < left {
                    map(base, left - base)?;
                }
                map(left, right - left)?;
                relro.push((left, right - left));
                if right < end {
                    map(right, end - right)?;
                }
            } else {
                map(base, end - base)?;
            }
            write(addr, self.image.bytes(s.offset, s.file)?)?;
            if s.flags & 2 == 0 {
                seal(base, end - base, if s.flags & 1 != 0 { 5 } else { 1 })?;
            }
        }
        if linking {
            let protected: u64 = relro[initial..].iter().map(|(_, size)| *size).sum();
            check(
                protected == self.relro.end - self.relro.start,
                "invalid ELF RELRO",
            )?;
        }
        Ok(())
    }
}

// Both endpoints are validated, disjoint guest ranges. Keep scratch space
// bounded even when initializing a large .tdata or COPY object.
fn copy_guest(source: u64, destination: u64, size: u64) -> Result<()> {
    region(source, size)?;
    region(destination, size)?;
    let mut scratch = [0; 4096];
    let mut done = 0;
    while done < size {
        let n = (size - done).min(scratch.len() as u64) as usize;
        read(source + done, &mut scratch[..n])?;
        write(destination + done, &scratch[..n])?;
        done += n as u64;
    }
    Ok(())
}

fn stack(
    entry: u64,
    table: u64,
    count: u64,
    seed: &[u8; 16],
    base: u64,
    args: &[&str],
    ctype: bool,
) -> Result<u64> {
    map(STACK_TOP - STACK_BYTES, STACK_BYTES)?;
    // Session validation bounds the string table including each NUL.
    // Keep the original layout when the caller supplied no arguments.
    let bytes: usize = args.iter().map(|arg| arg.len() + 1).sum();
    let filename = (STACK_TOP - 64 - bytes as u64) & !15;
    let random = filename - 16;
    let name = b"/program\0";
    write(filename, name)?;
    write(random, seed)?;
    let argc = args.len() as u64 + 1;
    // End envp, then auxv. AT_EXECFN is always the virtual name.
    let suffix = [
        0, 3, table, 4, 56, 5, count, 6, PAGE, 7, base, 9, entry, 11, 1000, 12, 1000, 13, 1000, 14,
        1000, 17, 100, 23, 0, 25, random, 31, filename, 0, 0,
    ];
    let sp = (random - 8 * (2 + argc + u64::from(ctype) + suffix.len() as u64)) & !15;
    store(sp, argc)?;
    store(sp + 8, filename)?;
    let mut slot = sp + 16;
    let mut at = filename + name.len() as u64;
    for arg in args {
        store(slot, at)?;
        slot += 8;
        write(at, arg.as_bytes())?;
        at += arg.len() as u64;
        write(at, &[0])?;
        at += 1;
    }
    store(slot, 0)?; // End argv.
    slot += 8;
    if ctype {
        // A single fixed category. No host environment, LC_ALL, LOCPATH
        // or dynamic loader variables. The top 64 bytes are reserved above.
        let env = STACK_TOP - 32;
        write(env, b"LC_CTYPE=C.utf8\0")?;
        store(slot, env)?;
        slot += 8;
    }
    for value in suffix {
        store(slot, value)?;
        slot += 8;
    }
    cpu::set_reg(4, sp);
    cpu::set_reg(16, entry);
    Ok(argc)
}

pub(super) fn load(
    image: Image,
    seed: &[u8; 16],
    libraries: &[Library<'_>],
    args: &[&str],
    files: &[InputFile<'_>],
    ctype: Option<&[u8]>,
) -> Result<Linux> {
    let main = Object::parse(image, None)?;
    let end = main.end;
    let entry = main.entry;
    let header = main.header;
    let count = main.count;
    let linked = main.interpreter.is_some() || dynamic::needs_libraries(main.dynamic)?;
    let (plan, runtime) = if linked {
        check(header != 0, "ELF program headers must be mapped")?;
        link::bundle(main, libraries, seed)?
    } else {
        check(libraries.is_empty(), "unused library with static ELF")?;
        check(
            main.dynamic.is_none() || (main.bias != 0 && header != 0),
            "requires a self-relocating static PIE",
        )?;
        main.install(&mut Vec::new(), false)?;
        (lifecycle::Plan::default(), None)
    };
    check(
        ctype.is_none() || runtime.as_ref().is_some_and(runtime::Runtime::is_gnu),
        "LC_CTYPE requires the GNU ELF runtime",
    )?;
    let argc = stack(
        entry,
        header,
        count,
        seed,
        runtime.as_ref().map_or(0, |loader| loader.base),
        args,
        ctype.is_some(),
    )?;
    if let Some(loader) = &runtime {
        check(
            cpu::entry_ok(),
            "invalid x86-64 entry instruction or branch",
        )?;
        cpu::set_reg(16, loader.entry);
    }
    Ok(Linux {
        base: end,
        brk: end,
        top: end,
        next: 0x7000_0000_0000,
        maps: BTreeMap::new(),
        heap: BTreeMap::new(),
        guard: false,
        process: process::Process::default(),
        files: files::Inputs::new(files, ctype),
        lifecycle: plan.prepare(entry, argc)?,
        runtime,
    })
}

pub(super) struct Linux {
    process: process::Process,
    files: files::Inputs,
    lifecycle: lifecycle::Lifecycle,
    runtime: Option<runtime::Runtime>,
    base: u64,
    brk: u64,
    top: u64,
    next: u64,
    maps: BTreeMap<u64, u64>,
    heap: BTreeMap<u64, u64>,
    guard: bool,
}

const INVALID: u64 = (-22_i64) as u64;
const NO_MEMORY: u64 = (-12_i64) as u64;

impl Linux {
    pub(super) fn return_from_hook(&mut self) -> Result<Action> {
        self.lifecycle.resume()
    }

    fn vectors(
        ptr: u64,
        count: u32,
        mut transfer: impl FnMut(u64, u64) -> Result<u64>,
    ) -> Result<u64> {
        if count > 1024 {
            return Ok(INVALID);
        }
        let mut total = 0;
        for i in 0..count {
            let p = ptr + 16 * i as u64;
            let len = qword(p + 8)?;
            if len == 0 {
                continue;
            }
            let done = transfer(qword(p)?, len)?;
            total += done;
            if done < len {
                break;
            }
        }
        Ok(total)
    }

    fn resize(&mut self, addr: u64) -> Result<u64> {
        if addr < self.base || addr > self.base + 96 * 1024 * 1024 {
            return Ok(self.brk);
        }
        let target = page_size(addr)?;
        if target > self.top {
            // musl uses the first page as a guard. Map it separately.
            let first = self.top == self.base;
            let begin = if first { self.base + PAGE } else { self.top };
            if first && !reserve(self.base, PAGE) {
                return Ok(self.brk);
            }
            if target > begin && !reserve(begin, target - begin) {
                if first {
                    check(cpu::release_data(self.base, PAGE as usize), LAYOUT)?;
                }
                return Ok(self.brk);
            }
            if first {
                self.heap.insert(self.base, PAGE);
            }
            if target > begin {
                self.heap.insert(begin, target - begin);
            }
        } else if target < self.top {
            if !self.heap.contains_key(&target) || (self.guard && target == self.base) {
                return Ok(self.brk);
            }
            for (base, size) in self.heap.split_off(&target) {
                check(cpu::release_data(base, size as usize), LAYOUT)?;
            }
        }
        self.top = target;
        self.brk = addr;
        Ok(addr)
    }

    fn mmap(&mut self) -> Result<u64> {
        let size = page_size(cpu::reg(6))?;
        let flags = cpu::reg(10) as u32;
        let prot = cpu::reg(2) as u32;
        if size == 0 || cpu::reg(9) != 0 {
            return Ok(INVALID);
        }
        if flags == 0x32
            && prot == 0
            && size == PAGE
            && cpu::reg(7) == self.base
            && self.heap.contains_key(&self.base)
            && !self.guard
        {
            check(cpu::seal(self.base, PAGE as usize, 0), LAYOUT)?;
            self.guard = true;
            return Ok(self.base);
        }
        if prot != 3 || flags & !0x4000 != 0x22 {
            return Ok(INVALID);
        }
        let base = self.next.saturating_sub(size);
        if base < PAGE || !reserve(base, size) {
            return Ok(NO_MEMORY);
        }
        self.maps.insert(base, size);
        self.next = base;
        Ok(base)
    }

    fn munmap(&mut self, base: u64, size: u64) -> u64 {
        if self.maps.get(&base) != Some(&size) || !cpu::release_data(base, size as usize) {
            return INVALID;
        }
        self.maps.remove(&base);
        0
    }

    pub(super) fn invoke(&mut self, io: &mut Console) -> Result<Action> {
        check(
            !self.lifecycle.resolving(),
            "ELF IFUNC resolver cannot make system calls",
        )?;
        let nr = cpu::reg(0) as u32;
        if let Some(runtime) = &mut self.runtime {
            if let Some(value) = runtime.invoke(nr)? {
                return Ok(Action::Return(value));
            }
        }
        let fd = cpu::reg(7) as u32;
        if let Some(value) = self.files.invoke(nr, fd)? {
            return Ok(Action::Return(value));
        }
        if let Some(value) = self.process.invoke(nr, fd)? {
            return Ok(Action::Return(value));
        }
        let result = match nr {
            60 | 231 => return Ok(Action::Exit(fd & 255)),
            0 | 1 => io.transfer(nr == 1, fd, pointer(6)?, cpu::reg(2))?,
            19 | 20 => Self::vectors(pointer(6)?, cpu::reg(2) as u32, |addr, len| {
                io.transfer(nr == 20, fd, addr, len)
            })?,
            9 => self.mmap()?,
            11 => self.munmap(pointer(7)?, page_size(cpu::reg(6))?),
            12 => self.resize(pointer(7)?)?,
            39 | 186 | 218 => 1,
            102 | 104 | 107 | 108 => 1000,
            158 => match fd {
                0x1001 | 0x1002 => {
                    cpu::set_reg(if fd == 0x1002 { 17 } else { 18 }, pointer(6)?);
                    0
                }
                0x1003 | 0x1004 => {
                    store(pointer(6)?, cpu::reg(if fd == 0x1003 { 17 } else { 18 }))?;
                    0
                }
                _ => INVALID,
            },
            318 => {
                return Ok(Action::Random(
                    pointer(7)?,
                    cpu::reg(6).min(LIMIT as u64) as usize,
                ));
            }
            _ => {
                io.output.unsupported.insert(nr);
                check(
                    io.output.unsupported.len() <= 32,
                    "too many unsupported syscalls",
                )?;
                -38_i64 as u64
            }
        };
        Ok(Action::Return(result))
    }
}
