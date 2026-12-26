//! GNU startup on a closed graph. The selected ld-linux performs TLS,
//! IFUNC and constructor initialization. It gets a sequence of temporary
//! read-only views onto already mapped ELF headers in DT_NEEDED order.
//! No request is ever interpreted as a path on the host.
use super::dynamic::Module;
use super::process::MISSING;
use super::*;
use std::collections::VecDeque;

const LIBC: &str = "libc.so.6";
const LOADER: &str = "ld-linux-x86-64.so.2";
const PRIVATE: &str = "GLIBC_PRIVATE";
const NEED: &str = "ELF GLIBC_PRIVATE requires initialized ld-linux-x86-64.so.2 state";
const BAD: &str = "invalid GNU interpreter layout";
const SEQUENCE: &str = "unexpected GNU loader mapping";
const NO_SYS: u64 = (-38i64) as u64;
const FD: u64 = 3;

pub(super) fn selected(
    modules: &[Module<'_>],
    names: &BTreeMap<&str, usize>,
    edges: &[Vec<usize>],
) -> Result<Option<Startup>> {
    let Some(&loader) = names.get(LOADER) else {
        return Ok(None);
    };
    if !modules
        .iter()
        .any(|m| m.versions.required.contains(&(loader, PRIVATE)))
    {
        return Ok(None);
    }
    let &libc_index = names.get(LIBC).ok_or(NEED)?;
    let app = &modules[0];
    let libc = &modules[libc_index];
    let ld = &modules[loader];
    check(
        edges[0].contains(&libc_index)
            && edges[libc_index] == [loader]
            && edges[loader].is_empty()
            && ld.named()
            && libc.named()
            && matches!(
                app.obj.interpreter,
                Some(Interpreter::Linux | Interpreter::Multiarch)
            )
            && app.obj.interpreter == libc.obj.interpreter
            && ld.obj.interpreter.is_none()
            && libc.versions.required.contains(&(loader, PRIVATE)),
        NEED,
    )?;
    check(
        modules.iter().all(|m| !m.search_path()),
        "GNU library search paths are not supported",
    )?;
    check(
        modules.iter().all(|m| !m.obj.relro.is_empty()),
        "GNU startup requires RELRO",
    )?;
    runtime::check_layout(&app.obj, &ld.obj, BAD)?;
    check(
        app.symbols.iter().any(|s| {
            s.name == "__libc_start_main"
                && s.value.is_none()
                && !s.weak
                && s.kind == 2
                && s.version.is_some_and(|(owner, v)| {
                    owner == libc_index && v.starts_with("GLIBC_") && v != PRIVATE
                })
        }),
        NEED,
    )?;
    for (name, kind) in [
        ("_rtld_global", 1),
        ("_rtld_global_ro", 1),
        ("_dl_debug_state", 2),
    ] {
        check(
            ld.symbols.iter().any(|s| {
                s.name == name
                    && s.kind == kind
                    && s.exported
                    && !s.absolute
                    && s.version == Some((loader, PRIVATE))
            }),
            NEED,
        )?;
    }
    // link::bundle has already checked reachability, acyclicity and every
    // selected name against DT_SONAME. Its module order is breadth-first,
    // matching the guest loader's dependency walk regardless of picker order.
    let mut files = VecDeque::new();
    for (i, module) in modules.iter().enumerate().skip(1) {
        if i == loader {
            continue;
        }
        if i != libc_index {
            check(
                module.named()
                    && module.obj.interpreter.is_none()
                    && !module.versions.provided.contains(PRIVATE)
                    && !module.versions.required.iter().any(|&(_, v)| v == PRIVATE),
                "invalid GNU shared library",
            )?;
        }
        let name = names
            .iter()
            .find_map(|(&name, &index)| (index == i).then_some(name))
            .ok_or(NEED)?;
        files.push_back(File::new(&module.obj, name, i)?);
    }
    Ok(Some(Startup {
        loader,
        libc: libc_index,
        files,
    }))
}

struct Mapping {
    at: u64,
    length: u64,
    protection: u64,
    flags: u64,
    descriptor: u32,
    offset: u64,
    result: u64,
}

pub(super) struct Startup {
    pub loader: usize,
    pub libc: usize,
    files: VecDeque<File>,
}

struct File {
    key: Vec<u8>,
    inode: u64,
    open: bool,
    base: u64,
    header: u64,
    size: u64,
    position: u64,
    mappings: std::vec::IntoIter<Mapping>,
}

impl File {
    fn new(obj: &Object<'_>, name: &str, index: usize) -> Result<Self> {
        let first = obj.loads.first().ok_or(BAD)?;
        let last = obj.loads.last().ok_or(BAD)?;
        check(
            first.flags == 4
                && first.start == 0
                && first.offset == 0
                && first.file >= obj.image.u64(32)? + 56 * obj.count
                && last.flags == 6,
            BAD,
        )?;
        // The initial private mapping requests the image span. Subsequent
        // fixed mappings and the anonymous BSS tail must exactly describe
        // PT_LOAD. A match acknowledges an existing mapping; it cannot
        // replace a page or change any permission.
        let mut mappings = vec![Mapping {
            at: 0,
            length: last.start + last.size,
            protection: 1,
            flags: 0x802,
            descriptor: FD as u32,
            offset: 0,
            result: obj.bias,
        }];
        for load in &obj.loads[1..] {
            let base = load.start & !(PAGE - 1);
            let end = page_size(load.start + load.file)?;
            check(load.file != 0 && end > base, BAD)?;
            let start = obj.bias + base;
            let protection = match load.flags {
                4 => 1,
                5 => 5,
                6 => 3,
                _ => return Err(BAD.into()),
            };
            mappings.push(Mapping {
                at: start,
                length: end - base,
                protection,
                flags: 0x812,
                descriptor: FD as u32,
                offset: load.offset & !(PAGE - 1),
                result: start,
            });
            let limit = load.start + load.size;
            if limit > end {
                check(load.flags == 6, BAD)?;
                let tail = obj.bias + end;
                mappings.push(Mapping {
                    at: tail,
                    length: limit - end,
                    protection: 3,
                    flags: 0x32,
                    descriptor: u32::MAX,
                    offset: 0,
                    result: tail,
                });
            }
        }
        Ok(Self {
            base: obj.bias,
            header: first.file.min(LIMIT as u64),
            size: obj.image.0.len() as u64,
            position: 0,
            key: format!("/lib/x86_64-linux-gnu/{name}\0").into_bytes(),
            inode: 16 + index as u64,
            open: false,
            mappings: mappings.into_iter(),
        })
    }

    fn open(&mut self) -> Result<u64> {
        if self.open || cpu::reg(7) as u32 != (-100i32) as u32 || cpu::reg(2) != 0x80000 {
            return Ok(MISSING);
        }
        let base = pointer(6)?;
        for (i, &byte) in self.key.iter().enumerate() {
            let mut b = [0];
            read(base + i as u64, &mut b)?;
            if b[0] != byte {
                return Ok(MISSING);
            }
        }
        self.open = true;
        Ok(FD)
    }

    fn header(&mut self, positioned: bool) -> Result<u64> {
        let offset = if positioned {
            cpu::reg(10)
        } else {
            self.position
        };
        let size = cpu::reg(2);
        check(
            offset <= self.header && size <= self.header - offset,
            "GNU loader read outside selected header",
        )?;
        copy_guest(self.base + offset, pointer(6)?, size)?;
        if !positioned {
            self.position += size;
        }
        Ok(size)
    }

    fn stat(&self) -> Result<u64> {
        if !process::empty_path()? {
            return Ok(MISSING);
        }
        process::stat(pointer(2)?, self.inode, 0o100444, self.size)
    }

    fn mapping(&mut self) -> Result<u64> {
        let m = self.mappings.next().ok_or(SEQUENCE)?;
        check(
            cpu::reg(7) == m.at
                && cpu::reg(6) == m.length
                && cpu::reg(2) == m.protection
                && cpu::reg(10) == m.flags
                && cpu::reg(8) as u32 == m.descriptor
                && cpu::reg(9) == m.offset,
            SEQUENCE,
        )?;
        Ok(m.result)
    }
}

impl Startup {
    pub fn ready(&self) -> bool {
        self.files.is_empty()
    }

    pub fn invoke(&mut self, nr: u32, starting: bool) -> Result<Option<u64>> {
        if !starting {
            // libc queries the initial stack after relocation. Report
            // only this single virtual process's fixed, read-only limit.
            if nr == 302 {
                if cpu::reg(2) != 0 {
                    return Ok(Some((-1i64) as u64)); // EPERM
                }
                if cpu::reg(7) != 0 || cpu::reg(6) != 3 || cpu::reg(10) == 0 {
                    return Ok(Some(INVALID));
                }
                let mut limits = [0; 16];
                limits[..8].copy_from_slice(&STACK_BYTES.to_le_bytes());
                limits[8..].copy_from_slice(&STACK_BYTES.to_le_bytes());
                write(pointer(10)?, &limits)?;
                return Ok(Some(0));
            }
            // Descriptor 3 has been consumed. Further opens see only the
            // separate input namespace, never an interpreter or library.
            return Ok(None);
        }
        // Reuse descriptor 3 only after every prescribed mapping for the
        // previous object has been acknowledged. Distinct virtual inodes
        // prevent ld-linux from mistaking the next dependency for an alias.
        let current = self.files.front_mut();
        let opened = current.as_ref().is_some_and(|f| f.open);
        let on_file = cpu::reg(7) == FD && opened;
        let value = match nr {
            21 => MISSING, // access: no preload, cache or host directories
            257 => match current {
                Some(f) => f.open()?,
                None => MISSING,
            },
            262 if on_file => current.ok_or(SEQUENCE)?.stat()?,
            262 => MISSING,
            0 | 17 if on_file => current.ok_or(SEQUENCE)?.header(nr == 17)?,
            9 if opened && (cpu::reg(8) == FD || cpu::reg(10) & 0x10 != 0) => {
                current.ok_or(SEQUENCE)?.mapping()?
            }
            3 if on_file => {
                check(current.ok_or(SEQUENCE)?.mappings.len() == 0, SEQUENCE)?;
                self.files.pop_front();
                0
            }
            273 | 334 => NO_SYS, // single-thread guest, no robust list or rseq
            9..=12 | 158 | 218 | 318 => return Ok(None),
            _ => return Err(format!("GNU startup before RELRO: system call {nr}")),
        };
        Ok(Some(value))
    }
}
