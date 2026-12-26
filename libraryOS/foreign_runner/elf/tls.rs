//! AMD64 variant II for the console's one thread. Static executables still
//! initialize their own FS. The bundled linker lays out all TLS blocks before
//! relocation, then copies their relocated templates before constructors.
use super::dynamic::Module;
use super::*;

const TP: u64 = 0x6800_0000_0000;
const MAX_TLS: u64 = 16 * 1024 * 1024;
const BAD_TLS: &str = "invalid ELF TLS template";

pub(super) struct Template {
    source: u64,
    file: u64,
    pub size: u64,
    align: u64,
}

impl Template {
    pub fn overlaps(&self, addr: u64, size: u64) -> bool {
        self.file != 0 && addr < self.source + self.file && addr + size > self.source
    }

    pub fn parse(obj: &Object<'_>) -> Result<Option<Self>> {
        let Some(p) = obj.tls_header else {
            return Ok(None);
        };
        let offset = obj.image.u64(p + 8)?;
        let start = obj.image.u64(p + 16)?;
        let file = obj.image.u64(p + 32)?;
        let size = obj.image.u64(p + 40)?;
        let align = obj.image.u64(p + 48)?.max(1);
        check(
            file <= size
                && size <= MAX_TLS
                && align.is_power_of_two()
                && align <= MAX_TLS
                && offset % align == start % align,
            BAD_TLS,
        )?;
        // Only the file-backed prefix belongs to PT_LOAD. TLS .tbss can
        // legitimately alias the next regular section in the file layout.
        if file != 0 {
            check(obj.file_offset(start, file)? == offset, BAD_TLS)?;
        }
        let source = obj.bias.checked_add(start).ok_or(BAD_TLS)?;
        region(source, size)?;
        Ok((size != 0).then_some(Self {
            source,
            file,
            size,
            align,
        }))
    }
}

pub(super) struct Layout(Vec<Option<Range<u64>>>);

impl Layout {
    pub fn plan(modules: &[Module<'_>]) -> Result<Self> {
        let mut blocks = Vec::with_capacity(modules.len());
        let mut cursor = TP;
        for module in modules {
            let Some(t) = &module.tls else {
                blocks.push(None);
                continue;
            };
            // Main first: the linker's local-exec offsets are already fixed.
            // Preserve p_vaddr modulo p_align, including a nonzero residue.
            let residue = t.source % t.align;
            cursor = ((cursor - t.size - residue) & !(t.align - 1)) + residue;
            check(TP - cursor <= MAX_TLS, "ELF TLS exceeds 16 MiB")?;
            blocks.push(Some(cursor..cursor + t.size));
        }
        Ok(Self(blocks))
    }

    pub fn initialize(&self, modules: &[Module<'_>], seed: &[u8; 16]) -> Result<()> {
        if let Some(cursor) = self.0.iter().flatten().map(|r| r.start).min() {
            let bytes = page_size(TP - cursor)?;
            map(TP - bytes, bytes + PAGE)?;
            store(TP, TP)?;
            store(TP + 16, TP)?;
            let mut guard = *seed;
            guard[0] = 0;
            write(TP + 40, &guard)?;
            cpu::set_reg(17, TP);
        }
        for (block, module) in self.0.iter().zip(modules) {
            if let (Some(range), Some(t)) = (block, &module.tls) {
                // Fresh virtual mappings provide zeroed .tbss.
                copy_guest(t.source, range.start, t.file)?;
            }
        }
        Ok(())
    }

    fn block(&self, owner: usize) -> Result<&Range<u64>> {
        self.0
            .get(owner)
            .and_then(Option::as_ref)
            .ok_or_else(|| "missing ELF TLS block".into())
    }

    pub fn offset(&self, owner: usize, value: u64, addend: i64) -> Result<u64> {
        let block = self.block(owner)?;
        let offset = value
            .checked_add_signed(addend)
            .ok_or("invalid ELF TLS offset")?;
        check(offset < block.end - block.start, "invalid ELF TLS offset")?;
        Ok(offset)
    }

    pub fn tpoff(&self, owner: usize, value: u64, addend: i64) -> Result<u64> {
        let offset = self.offset(owner, value, addend)?;
        // GOT entries contain a negative displacement relative to %fs.base.
        Ok((self.block(owner)?.start + offset).wrapping_sub(TP))
    }
}

pub(super) const GET_ADDR: u64 = CALLS + 16;
const DESCRIPTOR: u64 = CALLS + 24;
const BAD_DESCRIPTOR: &str = "invalid ELF TLS descriptor";

// GD/LD use a pointer in RDI to {module, offset}. GNU2 TLSDESC uses
// RAX to point at {function, thread displacement}. Resolve only metadata
// registered at load time. A guest cannot request host TLS or load modules.
struct Descriptor {
    first: u64,
    second: u64,
    result: u64,
}

#[derive(Default)]
pub(super) struct Resolver {
    entries: BTreeMap<u64, Descriptor>,
    get_addr: bool,
}

impl Resolver {
    pub fn invoke(&self, hook: u64) -> Result<u64> {
        let addr = match hook {
            GET_ADDR if self.get_addr => pointer(7)?,
            DESCRIPTOR => pointer(0)?,
            _ => return Err("unexpected ELF callback".into()),
        };
        let expected = self.entries.get(&addr).ok_or(BAD_DESCRIPTOR)?;
        check(
            (expected.first == DESCRIPTOR) == (hook == DESCRIPTOR)
                && cpu::reg(17) == TP
                && qword(addr)? == expected.first
                && qword(addr + 8)? == expected.second,
            BAD_DESCRIPTOR,
        )?;
        Ok(expected.result)
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    resolver: Resolver,
    modules: BTreeMap<u64, (usize, usize)>,
    offsets: BTreeMap<u64, (usize, usize, u64)>,
}

impl Bindings {
    pub fn get_addr(&mut self) -> u64 {
        self.resolver.get_addr = true;
        GET_ADDR
    }

    pub fn module(&mut self, addr: u64, owner: usize, symbol: usize) -> u64 {
        self.modules.insert(addr, (owner, symbol));
        owner as u64 + 1
    }

    pub fn offset(&mut self, addr: u64, owner: usize, symbol: usize, offset: u64) -> u64 {
        self.offsets.insert(addr - 8, (owner, symbol, offset));
        offset
    }

    pub fn descriptor(&mut self, addr: u64, displacement: u64) -> Result<()> {
        self.resolver.entries.insert(
            addr,
            Descriptor {
                first: DESCRIPTOR,
                second: displacement,
                result: displacement,
            },
        );
        store(addr, DESCRIPTOR)?;
        store(addr + 8, displacement)
    }

    // A module-only relocation denotes the base of the local TLS block.
    // A named global binding must have a matching DTPOFF64 in the next word.
    pub fn finish(mut self, layout: &Layout) -> Result<Resolver> {
        check(
            !self.resolver.get_addr || !self.modules.is_empty(),
            BAD_DESCRIPTOR,
        )?;
        for (addr, (owner, symbol)) in self.modules {
            let offset = match self.offsets.remove(&addr) {
                Some((other, index, value)) if owner == other && symbol == index => value,
                None if symbol == 0 => 0,
                _ => return Err(BAD_DESCRIPTOR.into()),
            };
            let first = owner as u64 + 1;
            check(
                qword(addr)? == first && qword(addr + 8)? == offset,
                BAD_DESCRIPTOR,
            )?;
            self.resolver.entries.insert(
                addr,
                Descriptor {
                    first,
                    second: offset,
                    result: layout.block(owner)?.start + offset,
                },
            );
        }
        check(self.offsets.is_empty(), BAD_DESCRIPTOR)?;
        Ok(self.resolver)
    }
}
