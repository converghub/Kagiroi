//! PE export and import tables. Both static and dynamic lookup use the same
//! private symbol table; a library name is never an operating-system path.
use super::*;
use layout::Object;
use std::collections::{BTreeMap, BTreeSet};

const KERNEL32: u64 = CALLS + 65536;
const KERNELBASE: u64 = CALLS + 2 * 65536;
const ORDINAL: u64 = 1 << 63;

pub(super) fn canonical(name: &str) -> Result<String> {
    check(
        (5..=128).contains(&name.len())
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+'))
            && name[name.len() - 4..].eq_ignore_ascii_case(".dll"),
        "invalid DLL filename",
    )?;
    Ok(name.to_ascii_lowercase())
}

fn builtin(name: &str) -> Option<u64> {
    match name {
        "kernel32.dll" => Some(KERNEL32),
        "kernelbase.dll" => Some(KERNELBASE),
        #[cfg(feature = "kapp")]
        "ntdll.dll" => Some(nt::NTDLL),
        #[cfg(feature = "kapp")]
        "advapi32.dll" => Some(nt::ADVAPI),
        #[cfg(feature = "kapp")]
        "api-ms-win-core-synch-l1-2-0.dll" => Some(nt::SYNCH),
        _ => crt::module(name),
    }
}

pub(super) fn external(name: &str) -> Result<String> {
    let key = canonical(name)?;
    check(builtin(&key).is_none(), "system DLLs cannot be replaced")?;
    Ok(key)
}

#[derive(Debug)]
pub(super) enum Symbol {
    Name(String),
    Ordinal(u16),
}

impl Symbol {
    fn read(object: &Object, value: u64) -> Result<Self> {
        if value & ORDINAL != 0 {
            check(value & !(ORDINAL | 0xffff) == 0, "invalid import ordinal")?;
            Ok(Self::Ordinal(value as u16))
        } else {
            check(value < 0x8000_0000, "invalid import by name")?;
            object.table(value, 2)?;
            Ok(Self::Name(object.name(value + 2, u64::MAX)?))
        }
    }
}

enum Target {
    Empty,
    Address(u64),
    Forward(String, Symbol),
}

fn forward(value: &str) -> Result<Target> {
    let (prefix, name) = value.rsplit_once('.').ok_or("invalid forwarded export")?;
    let dll = if prefix.to_ascii_lowercase().ends_with(".dll") {
        canonical(prefix)?
    } else {
        canonical(&format!("{prefix}.dll"))?
    };
    let symbol = if let Some(ordinal) = name.strip_prefix('#') {
        check(
            ordinal.bytes().all(|b| b.is_ascii_digit()),
            "invalid forwarded ordinal",
        )?;
        Symbol::Ordinal(ordinal.parse().map_err(|_| "invalid forwarded ordinal")?)
    } else {
        check(!name.is_empty(), "empty forwarded name")?;
        Symbol::Name(name.to_string())
    };
    Ok(Target::Forward(dll, symbol))
}

#[derive(Default)]
struct Exports {
    first: u64,
    slots: Vec<Target>,
    names: BTreeMap<String, usize>,
}

impl Exports {
    fn parse(object: &Object, budget: &mut u64) -> Result<Self> {
        let (start, size) = object.exports;
        if size == 0 {
            return Ok(Self::default());
        }
        let header = object.table(start, size)?;
        let first = header.u32(16)?;
        let count = header.u32(20)?;
        let named = header.u32(24)?;
        check(
            count + named <= *budget && first + count <= 65536,
            "PE export limit",
        )?;
        *budget -= count + named;
        let mut slots = Vec::with_capacity(count as usize);
        if count > 0 {
            let addresses = object.table(header.u32(28)?, 4 * count)?;
            for n in 0..count {
                let rva = addresses.u32(n * 4)?;
                slots.push(if rva == 0 {
                    Target::Empty
                } else if (start..start + size).contains(&rva) {
                    forward(&object.name(rva, start + size)?)?
                } else {
                    Target::Address(object.exported_address(rva)?)
                });
            }
        }
        let mut names = BTreeMap::new();
        if named != 0 {
            let pointers = object.table(header.u32(32)?, 4 * named)?;
            let ordinals = object.table(header.u32(36)?, 2 * named)?;
            for i in 0..named {
                let name = object.name(pointers.u32(4 * i)?, u64::MAX)?;
                // This table holds *unbiased* indices, unlike import ordinals.
                let index = ordinals.u16(2 * i)? as usize;
                check(
                    index < slots.len()
                        && !matches!(slots[index], Target::Empty)
                        && names.insert(name, index).is_none(),
                    "invalid PE export name or index",
                )?;
            }
        }
        Ok(Self {
            first,
            slots,
            names,
        })
    }

    fn get(&self, symbol: &Symbol) -> Option<&Target> {
        let index = match symbol {
            Symbol::Name(name) => *self.names.get(name)?,
            Symbol::Ordinal(n) => u64::from(*n).checked_sub(self.first)? as usize,
        };
        self.slots.get(index)
    }
}

pub(super) struct Module {
    pub(super) base: u64,
    pub(super) entry: Option<u64>,
    pub(super) callbacks: Vec<u64>,
    exports: Exports,
    dependencies: Vec<usize>,
}

pub(super) struct Catalog {
    pub(super) modules: Vec<Module>,
    pub(super) unsupported: Vec<String>,
    names: BTreeMap<String, usize>,
}

pub(super) struct Resolved {
    pub(super) address: u64,
    pub(super) via: Vec<usize>,
}

impl Catalog {
    pub(super) fn link(objects: &[Object], names: BTreeMap<String, usize>) -> Result<Self> {
        let mut budget = 65536;
        let mut modules = Vec::new();
        for object in objects {
            modules.push(Module {
                base: object.base,
                entry: (object.entry != 0).then_some(object.base + object.entry),
                callbacks: Vec::new(),
                exports: Exports::parse(object, &mut budget)?,
                dependencies: Vec::new(),
            });
        }
        let mut result = Self {
            modules,
            names,
            unsupported: Vec::new(),
        };
        let mut unsupported = BTreeSet::new();
        let mut remaining = 8192;
        for (index, object) in objects.iter().enumerate() {
            let mut targets = BTreeSet::new();
            result.modules[index].dependencies =
                result.bind(object, &mut remaining, &mut targets, &mut unsupported)?;
            result.delay(index, objects, &mut remaining, &mut targets)?;
            // The loader writes a DWORD TLS index after linking. Reserve
            // both halves of every import pointer, including delay handles.
            let (rva, size) = object.tls;
            if size == 40
                && let Some(index) = object.relocated_rva(rva + 16)?
            {
                check(
                    !targets.contains(&(object.base + (index & !7))),
                    "PE TLS index overlaps import storage",
                )?;
            }
        }
        result.unsupported = unsupported.into_iter().collect();
        Ok(result)
    }

    pub(super) fn index(&self, handle: u64) -> Option<usize> {
        self.modules.iter().position(|m| m.base == handle)
    }

    pub(super) fn lookup(&self, name: &str) -> Result<u64> {
        let key = canonical(name)?;
        builtin(&key)
            .or_else(|| self.names.get(&key).map(|i| self.modules[*i].base))
            .ok_or_else(|| format!("missing DLL {name}"))
    }

    pub(super) fn resolve(&self, handle: u64, key: &Symbol) -> Result<Resolved> {
        self.find(handle, key, false)
    }

    fn find<'a>(&'a self, mut handle: u64, mut key: &'a Symbol, startup: bool) -> Result<Resolved> {
        let mut via = Vec::new();
        for _ in 0..64 {
            #[cfg(feature = "kapp")]
            if matches!(handle, nt::NTDLL | nt::ADVAPI | nt::SYNCH) {
                let Symbol::Name(name) = key else {
                    return Err("Windows API requires a name".into());
                };
                return Ok(Resolved {
                    address: nt::resolve(handle, name)?,
                    via,
                });
            }
            if matches!(handle, KERNEL32 | KERNELBASE) || crt::is_module(handle) {
                let Symbol::Name(name) = key else {
                    return Err("Windows API requires a name".into());
                };
                let allow_stop = startup && via.is_empty();
                let address = if crt::is_module(handle) {
                    crt::address(handle, name, allow_stop)?
                } else {
                    api_address(name).or_else(|_| crt::address(0, name, allow_stop))?
                };
                return Ok(Resolved { address, via });
            }
            let index = self.index(handle).ok_or("unknown DLL handle")?;
            let exports = &self.modules[index].exports;
            via.push(index);
            match exports.get(key) {
                None | Some(Target::Empty) => return Err(format!("missing DLL export {key:?}")),
                Some(Target::Address(address)) => {
                    return Ok(Resolved {
                        address: *address,
                        via,
                    });
                }
                Some(Target::Forward(dll, symbol)) => {
                    handle = self.lookup(dll)?;
                    key = symbol;
                }
            }
        }
        Err("cyclic or too deep DLL forwarder".into())
    }

    fn bind(
        &self,
        object: &Object,
        budget: &mut usize,
        targets: &mut BTreeSet<u64>,
        unsupported: &mut BTreeSet<String>,
    ) -> Result<Vec<usize>> {
        let (start, size) = object.imports;
        let mut dependencies = Vec::new();
        if size == 0 {
            return Ok(dependencies);
        }
        check((20..=4096).contains(&size), "invalid PE import table")?;
        let descriptors = object.table(start, size)?;
        // Only a program actually linked to the UCRT can have the MinGW
        // startup object's dormant exception and failure branches.
        let mut startup = false;
        for row in (0..=size - 20).step_by(20) {
            if descriptors.bytes(row, 20)? == [0; 20] {
                break;
            }
            let name = object.name(descriptors.u32(row + 12)?, u64::MAX)?;
            if crt::module(&name.to_ascii_lowercase()).is_some() {
                startup = true;
                break;
            }
        }
        for row in (0..=size - 20).step_by(20) {
            let descriptor = Image(descriptors.bytes(row, 20)?);
            if descriptor.0 == [0; 20] {
                return Ok(dependencies);
            }
            let source = descriptor.u32(0)?;
            let name = object.name(descriptor.u32(12)?, u64::MAX)?;
            let target = descriptor.u32(16)?;
            let handle = self.lookup(&name)?;
            let lookup = if source == 0 { target } else { source };
            check(
                target != 0 && target % 8 == 0 && lookup % 8 == 0,
                "misaligned import thunk",
            )?;
            let mut offset = 0;
            loop {
                let value = object.table(lookup + offset, 8)?.u64(0)?;
                let prior = object.table(target + offset, 8)?.u64(0)?;
                if value == 0 {
                    check(prior == 0 && offset != 0, "invalid import terminator")?;
                    break;
                }
                let at = object.base + target + offset;
                check(
                    *budget > 0 && targets.len() < 1023 && targets.insert(at),
                    "duplicate or excessive imports",
                )?;
                *budget -= 1;
                let key = Symbol::read(object, value)?;
                let resolved = self
                    .find(handle, &key, startup)
                    .map_err(|reason| format!("{name}: {reason}"))?;
                if crt::stops(resolved.address)
                    && let Symbol::Name(function) = &key
                {
                    unsupported.insert(format!("{}!{function}", name.to_ascii_lowercase()));
                }
                for module in resolved.via {
                    if !dependencies.contains(&module) {
                        dependencies.push(module);
                    }
                }
                store(at, resolved.address)?;
                offset += 8;
            }
        }
        Err("unterminated import table".into())
    }

    /// Validate the RVA-based delay descriptors against the same closed
    /// catalog as static imports. Leave the thunks and HMODULE untouched.
    /// At the first real call, the application's own delay-load helper runs
    /// on the guest CPU using virtual LoadLibrary and GetProcAddress.
    fn delay(
        &self,
        index: usize,
        objects: &[Object],
        budget: &mut usize,
        targets: &mut BTreeSet<u64>,
    ) -> Result<()> {
        let object = &objects[index];
        let (start, size) = object.delay;
        if size == 0 {
            return Ok(());
        }
        check(
            (32..=4096).contains(&size) && size % 32 == 0,
            "invalid PE delay directory",
        )?;
        let descriptors = object.table(start, size)?;
        for row in (0..size).step_by(32) {
            let desc = Image(descriptors.bytes(row, 32)?);
            if desc.0 == [0; 32] {
                return Ok(());
            }
            check(desc.u32(0)? == 1, "expected RVA-based delay imports")?;
            check(
                desc.0[20..] == [0; 12],
                "bound or unload delay import tables are unsupported",
            )?;
            let name = object.name(desc.u32(4)?, u64::MAX)?;
            let handle = self.lookup(&name)?;
            check(
                self.index(handle).is_some(),
                "cannot delay load a virtual API library",
            )?;
            let slot = desc.u32(8)?;
            let target = desc.u32(12)?;
            let lookup = desc.u32(16)?;
            check(
                slot % 8 == 0 && target % 8 == 0 && lookup % 8 == 0,
                "misaligned delay import",
            )?;
            object.writable(slot, 8)?;
            check(
                targets.insert(object.base + slot) && qword(object.base + slot)? == 0,
                "invalid delay module handle",
            )?;
            let mut offset = 0;
            loop {
                let value = object.table(lookup + offset, 8)?.u64(0)?;
                let field = target + offset;
                object.writable(field, 8)?;
                let thunk = object.relocated_rva(field)?;
                check(
                    targets.insert(object.base + field),
                    "overlapping delay imports",
                )?;
                if value == 0 {
                    check(thunk.is_none() && offset != 0, "invalid delay terminator")?;
                    break;
                }
                check(
                    *budget > 0 && targets.len() <= 1023,
                    "excessive delay imports",
                )?;
                *budget -= 1;
                object.executable(thunk.ok_or("missing delay thunk")?)?;
                let key = Symbol::read(object, value)?;
                let resolved = self
                    .resolve(handle, &key)
                    .map_err(|reason| format!("{name}: {reason}"))?;
                if resolved.address < CALLS {
                    let provider = &objects[*resolved.via.last().ok_or(LAYOUT)?];
                    provider
                        .executable(resolved.address.checked_sub(provider.base).ok_or(LAYOUT)?)?;
                }
                offset += 8;
            }
        }
        Err("unterminated delay import table".into())
    }

    /// The static graph is complete before any callback runs. Circular
    /// imports can reference already-bound exports but never attach twice.
    pub(super) fn order(&self, roots: &[usize], active: &[usize]) -> Vec<usize> {
        fn walk(catalog: &Catalog, index: usize, seen: &mut [bool], order: &mut Vec<usize>) {
            if std::mem::replace(&mut seen[index], true) {
                return;
            }
            for &dep in &catalog.modules[index].dependencies {
                walk(catalog, dep, seen, order);
            }
            if index != 0 {
                order.push(index);
            }
        }
        let mut seen = vec![false; self.modules.len()];
        for &index in active {
            seen[index] = true;
        }
        let mut order = Vec::new();
        for &root in roots {
            walk(self, root, &mut seen, &mut order);
        }
        order
    }
}
