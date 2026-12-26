//! Enter a selected interpreter in the same private guest. The built-in
//! linker has already verified the graph, code permissions, relocations and
//! callbacks. Only the selected interpreter performs actual initialization.
use super::dynamic::Module;
use super::*;

pub(super) struct Runtime {
    pub base: u64,
    pub entry: u64,
    gnu: Option<gnu::Startup>,
    pending: Vec<(u64, u64)>,
}

pub(super) fn check_layout(app: &Object<'_>, loader: &Object<'_>, bad: &str) -> Result<()> {
    check(
        loader.entry != loader.bias
            && loader.executable(loader.entry)
            && loader.file_offset(0, 64)? == 0
            && loader.header == loader.bias + loader.image.u64(32)?,
        bad,
    )?;
    // The runtime computes the executable's load bias from PT_PHDR and reads
    // PT_INTERP directly through the virtual mapping, not via a file offset.
    let table = app.image.u64(32)?;
    let mut phdr = false;
    for i in 0..app.count {
        let p = table + i * 56;
        let kind = app.image.u32(p)?;
        if !matches!(kind, 3 | 6) {
            continue;
        }
        let offset = app.image.u64(p + 8)?;
        let start = app.image.u64(p + 16)?;
        let bytes = app.image.u64(p + 32)?;
        check(app.file_offset(start, bytes)? == offset, bad)?;
        if kind == 6 {
            check(
                !phdr
                    && offset == table
                    && app.bias + start == app.header
                    && bytes == app.count * 56,
                bad,
            )?;
            phdr = true;
        }
    }
    check(phdr || app.bias == 0, bad)?;
    Ok(())
}

impl Runtime {
    pub fn is_gnu(&self) -> bool {
        self.gnu.is_some()
    }

    pub fn prepare(
        modules: &[Module<'_>],
        pending: Vec<(u64, u64)>,
        gnu: Option<gnu::Startup>,
    ) -> Result<Self> {
        let loader = &modules[gnu.as_ref().map_or(1, |startup| startup.loader)].obj;
        check(!loader.relro.is_empty(), "ELF interpreter requires RELRO")?;
        // The built-in verifier has already checked every relocation,
        // reference and initializer. Recreate the original writable bytes
        // before the interpreter self-relocates. In particular, never apply RELR twice.
        let zeros = [0; 4096];
        for module in modules {
            let obj = &module.obj;
            for s in &obj.loads {
                if s.flags & 2 == 0 {
                    continue;
                }
                let dst = obj.bias + s.start;
                write(dst, obj.image.bytes(s.offset, s.file)?)?;
                let mut pos = s.file;
                while pos < s.size {
                    let count = (s.size - pos).min(zeros.len() as u64);
                    write(dst + pos, &zeros[..count as usize])?;
                    pos += count;
                }
            }
        }
        Ok(Self {
            base: loader.bias,
            entry: loader.entry,
            gnu,
            pending,
        })
    }

    pub fn invoke(&mut self, nr: u32) -> Result<Option<u64>> {
        // No user input, output or successful termination until the
        // interpreter has sealed every declared RELRO region.
        if let Some(startup) = &mut self.gnu {
            if let Some(value) = startup.invoke(nr, !self.pending.is_empty())? {
                return Ok(Some(value));
            }
            check(
                nr != 10 || startup.ready(),
                "GNU loader has not finished mapping selected libraries",
            )?;
        } else {
            check(
                self.pending.is_empty() || matches!(nr, 9..=12 | 158 | 218 | 318),
                "musl startup did not finish sealing RELRO",
            )?;
        }
        if nr == 10 {
            return Ok(Some(self.protect(cpu::reg(7), cpu::reg(6), cpu::reg(2))?));
        }
        Ok(None)
    }

    fn protect(&mut self, base: u64, size: u64, flags: u64) -> Result<u64> {
        let Some(index) = self.pending.iter().position(|&r| r == (base, size)) else {
            return Ok(INVALID);
        };
        if flags != 1 {
            return Ok(INVALID);
        }
        seal(base, size, 1)?;
        self.pending.swap_remove(index);
        Ok(0)
    }
}
