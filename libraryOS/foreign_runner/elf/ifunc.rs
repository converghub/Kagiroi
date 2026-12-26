//! A bounded pass between ordinary relocation and ELF initialization. Only
//! the guest can run a resolver, after explicit launch. No system calls or
//! ABI hooks other than the matching return are available during this pass.
use super::dynamic::{Module, Symbol};
use super::*;

const MAX_RESOLVERS: usize = 1024;
const MAX_SNAPSHOT: u64 = 8 * 1024 * 1024;
const BAD: &str = "invalid ELF IFUNC resolver";
const CHANGED: &str = "ELF IFUNC changed protected relocation data";

struct Slot {
    target: u64,
    provider: usize,
    resolver: u64,
    result: u64,
}

#[derive(Default)]
pub(super) struct Pending(Vec<Slot>);

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(
        &mut self,
        module: &Module<'_>,
        target: u64,
        provider: usize,
        resolver: u64,
        kind: u32,
    ) -> Result<()> {
        check(self.0.len() < MAX_RESOLVERS, "too many ELF IFUNC resolvers")?;
        if target % 8 != 0 || !module.indirect_target(target)? {
            return Err(format!(
                "unsupported ELF x86-64 relocation {kind} in IFUNC target"
            ));
        }
        // No unrelocated PLT stub or file value may become a callable
        // implementation by accident while a dependency is resolving.
        store(target, 0)?;
        self.0.push(Slot {
            target,
            provider,
            resolver,
            result: 0,
        });
        Ok(())
    }

    pub fn validate(
        &self,
        modules: &[Module<'_>],
        copies: &BTreeMap<usize, Symbol<'_>>,
    ) -> Result<BTreeSet<u64>> {
        let targets: BTreeSet<u64> = self.0.iter().map(|slot| slot.target).collect();
        for src in copies.values() {
            let start = src.value.ok_or(BAD)?;
            check(
                targets
                    .range(start.saturating_sub(7)..start + src.size)
                    .next()
                    .is_none(),
                "ELF COPY source contains an IFUNC target",
            )?;
        }
        // Decode only. load() will set the process stack and entry after
        // every resolver address has been checked.
        for slot in &self.0 {
            check(modules[slot.provider].obj.executable(slot.resolver), BAD)?;
            cpu::set_reg(16, slot.resolver);
            check(cpu::entry_ok(), BAD)?;
        }
        Ok(targets)
    }

    pub fn prepare(
        self,
        modules: &[Module<'_>],
        relro: Vec<(u64, u64)>,
        copies: &BTreeMap<usize, Symbol<'_>>,
    ) -> Result<Option<Pass>> {
        if self.is_empty() {
            for (addr, size) in relro {
                seal(addr, size, 1)?;
            }
            return Ok(None);
        }
        let targets = self.validate(modules, copies)?;
        let mut code = BTreeMap::new();
        for (owner, module) in modules.iter().enumerate() {
            for segment in &module.obj.loads {
                if segment.flags & 1 != 0 && segment.file > 0 {
                    let base = module.obj.bias + segment.start;
                    code.insert(base, (base + segment.file, owner));
                }
            }
        }
        // Seal every unrelated page now. Keep a private expected image for
        // the few data regions that still need a write. Only accepted return
        // values change the expected image, never guest memory itself.
        let mut protected = BTreeMap::new();
        let mut remaining = MAX_SNAPSHOT;
        for (addr, size) in relro {
            if targets.range(addr..addr + size).next().is_none() {
                seal(addr, size, 1)?;
                continue;
            }
            remaining = remaining
                .checked_sub(size)
                .ok_or("ELF IFUNC RELRO exceeds 8 MiB")?;
            let mut image = vec![0; size as usize];
            read(addr, &mut image)?;
            protected.insert(addr, image);
        }
        Ok(Some(Pass {
            slots: self.0,
            index: 0,
            code,
            protected,
        }))
    }
}

pub(super) struct Pass {
    slots: Vec<Slot>,
    index: usize,
    code: BTreeMap<u64, (u64, usize)>,
    protected: BTreeMap<u64, Vec<u8>>,
}

impl Pass {
    pub fn address(&self) -> u64 {
        self.slots[self.index].resolver
    }

    pub fn accept(&mut self, answer: u64) -> Result<bool> {
        let slot = &mut self.slots[self.index];
        check(
            self.code
                .range(..=answer)
                .next_back()
                .is_some_and(|(_, &(end, owner))| owner == slot.provider && answer < end),
            "ELF IFUNC returned outside its executable image",
        )?;
        cpu::set_reg(16, answer);
        check(cpu::entry_ok(), "invalid ELF IFUNC implementation")?;
        check(qword(slot.target)? == 0, CHANGED)?;
        if let Some((&start, bytes)) = self.protected.range_mut(..=slot.target).next_back() {
            let offset = slot.target - start;
            if offset < bytes.len() as u64 {
                bytes
                    .get_mut(offset as usize..offset as usize + 8)
                    .ok_or(BAD)?
                    .copy_from_slice(&answer.to_le_bytes());
            }
        }
        store(slot.target, answer)?;
        slot.result = answer;
        self.index += 1;
        if self.index < self.slots.len() {
            return Ok(false);
        }
        // Verify even slots outside RELRO, then irrevocably seal each
        // deferred region before the first preinitializer or user entry.
        for slot in &self.slots {
            check(qword(slot.target)? == slot.result, CHANGED)?;
        }
        let mut page = [0; PAGE as usize];
        for (&start, bytes) in &self.protected {
            for (i, expected) in bytes.chunks_exact(page.len()).enumerate() {
                read(start + i as u64 * PAGE, &mut page)?;
                check(page.as_slice() == expected, CHANGED)?;
            }
            seal(start, bytes.len() as u64, 1)?;
        }
        Ok(true)
    }
}
