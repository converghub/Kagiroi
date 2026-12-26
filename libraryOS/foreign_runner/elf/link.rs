//! Eager, closed-world ELF binding. The identity of a dependency comes from
//! DT_NEEDED, never its order in the file picker or a shared host namespace.
use super::dynamic::{MAX_SYMBOLS, Manifest, Module, Symbol};
use super::*;

const MAX_RELOCATIONS: usize = 131072;
const RELOC: &str = "invalid ELF relocation";
type Exports<'a> = BTreeMap<(&'a str, Option<version::Id<'a>>), Symbol<'a>>;

pub(super) fn bundle<'a>(
    main: Object<'a>,
    libraries: &[Library<'a>],
    seed: &[u8; 16],
) -> Result<(lifecycle::Plan, Option<runtime::Runtime>)> {
    let mut manifests = vec![Manifest::parse(main, None)?];
    let mut index = BTreeMap::new();
    let mut edges = Vec::new();
    let mut i = 0;
    while i < manifests.len() {
        let mut deps = Vec::new();
        for dep in manifests[i].needed.clone() {
            if !index.contains_key(dep) {
                let lib = libraries
                    .iter()
                    .find(|lib| lib.name == dep)
                    .ok_or_else(|| format!("missing ELF library {dep}"))?;
                let item = Object::parse(Image(lib.image), Some(index.len()))
                    .and_then(|obj| Manifest::parse(obj, Some(dep)))
                    .map_err(|e| format!("{dep}: {e}"))?;
                // libc.so.6 is also executable. Its PT_INTERP is inert here:
                // require the main's exact ABI and an explicit loader edge.
                if let Some(abi) = item.obj.interpreter {
                    check(
                        matches!(abi, Interpreter::Linux | Interpreter::Multiarch)
                            && Some(abi) == manifests[0].obj.interpreter
                            && item.needed.contains(&"ld-linux-x86-64.so.2"),
                        "unsupported ELF interpreter in library",
                    )?;
                }
                index.insert(dep, manifests.len());
                manifests.push(item);
            }
            deps.push(index[dep]);
        }
        edges.push(deps);
        i += 1;
    }
    if let Some(lib) = libraries.iter().find(|lib| !index.contains_key(lib.name)) {
        return Err(format!("unused ELF library {}", lib.name));
    }
    let mut order = Vec::new();
    visit(0, &edges, &mut vec![false; manifests.len()], &mut order)?;
    let mut modules = Vec::with_capacity(manifests.len());
    let mut symbols_left = MAX_SYMBOLS;
    for (owner, item) in manifests.into_iter().enumerate() {
        let name = item.name.unwrap_or("program");
        let module = Module::parse(item, owner, &mut symbols_left, &index)
            .map_err(|e| format!("{name}: {e}"))?;
        check(
            module.rela.0.len() / 24 <= MAX_RELOCATIONS,
            "too many ELF relocations",
        )?;
        modules.push(module);
    }
    for module in &modules {
        for &(provider, name) in &module.versions.required {
            if !modules[provider].versions.provided.contains(name) {
                return Err(format!("missing ELF version {name}"));
            }
        }
    }
    let delegated = musl::selected(&modules, index.contains_key("libc.so"))?;
    let gnu = gnu::selected(&modules, &index, &edges)?;
    let defs = definitions(&modules, gnu.as_ref().map(|startup| startup.libc))?;
    let mut relro = Vec::new();
    for module in &modules {
        module.obj.install(&mut relro, true)?;
    }
    let tls = tls::Layout::plan(&modules)?;
    let mut remaining = MAX_RELOCATIONS;
    let mut bindings = tls::Bindings::default();
    let mut indirect = ifunc::Pending::default();
    // A COPY's source may itself contain pointers. Rebase dependencies first
    // and schedule their resolvers before the modules which consume them.
    for &owner in &order {
        relocate(
            owner,
            &modules[owner],
            &defs,
            &tls,
            &mut bindings,
            &mut indirect,
            &mut remaining,
        )?;
    }
    let resolver = bindings.finish(&tls)?;
    let mut plan = lifecycle::Plan {
        resolver,
        ..Default::default()
    };
    modules[0].preinit(&mut plan)?;
    for i in order {
        modules[i].callbacks_for_load(&mut plan)?;
    }
    plan.finalizers.reverse();
    for &addr in plan.initializers.iter().chain(&plan.finalizers) {
        check(
            modules.iter().any(|m| m.obj.executable(addr)),
            "invalid ELF initializer or finalizer address",
        )?;
    }
    if delegated || gnu.is_some() {
        check(
            indirect.is_empty() || gnu.is_some(),
            "IFUNC requires the built-in ELF linker",
        )?;
        indirect.validate(&modules, &defs.copies)?;
        let runtime = runtime::Runtime::prepare(&modules, relro, gnu)?;
        return Ok((lifecycle::Plan::default(), Some(runtime)));
    }
    tls.initialize(&modules, seed)?;
    plan.indirect = indirect.prepare(&modules, relro, &defs.copies)?;
    Ok((plan, None))
}

// Bound by the number of explicitly selected objects. Reject cycles rather
// than silently inventing an order for interdependent constructors.
fn visit(
    i: usize,
    edges: &[Vec<usize>],
    active: &mut [bool],
    order: &mut Vec<usize>,
) -> Result<()> {
    if order.contains(&i) {
        return Ok(());
    }
    check(!active[i], "cyclic ELF dependencies")?;
    active[i] = true;
    for &dep in &edges[i] {
        visit(dep, edges, active, order)?;
    }
    active[i] = false;
    order.push(i);
    Ok(())
}

struct Definitions<'a> {
    exports: Exports<'a>,
    copies: BTreeMap<usize, Symbol<'a>>,
}

const COPY: &str = "invalid ELF COPY relocation";

// In the GNU startup graph the executable participates first in symbol
// lookup. Only a default-version *alias* from libc can yield here. Keep
// exact version keys, DSO/DSO conflicts and mismatched types unambiguous.
fn gnu_interposition(main: &Symbol<'_>, libc: &Symbol<'_>) -> bool {
    main.owner == 0
        && main.version.is_none()
        && !main.weak
        && libc.version.is_some_and(|(provider, v)| {
            provider == libc.owner && v.starts_with("GLIBC_") && v != "GLIBC_PRIVATE"
        })
        && !main.local
        && !libc.local
        && !main.absolute
        && !libc.absolute
        && main.kind == libc.kind
        && (main.kind == 2 || (main.kind == 1 && main.size > 0 && main.size == libc.size))
}

const ALIAS: &str = "invalid GNU COPY alias";

// Some linkers emit a single COPY for a family of libc aliases (e.g.
// __progname_full and program_invocation_name). They must share storage
// in *both* images. A coincident name or address alone is insufficient.
fn bind_aliases<'a>(
    aliases: Vec<Symbol<'a>>,
    libc: usize,
    copies: &BTreeMap<usize, Symbol<'a>>,
    exports: &mut Exports<'a>,
) -> Result<()> {
    let slots: BTreeMap<_, _> = copies.values().map(|s| (s.value, s)).collect();
    for alias in aliases {
        let dst = slots.get(&alias.value).ok_or(ALIAS)?;
        let src = exports.get(&(dst.name, dst.version)).ok_or(ALIAS)?;
        let target = exports.get(&(alias.name, alias.version)).ok_or(ALIAS)?;
        check(
            alias.weak
                && alias.exported
                && !alias.local
                && !alias.absolute
                && !alias.non_default
                && alias.kind == 1
                && !dst.weak
                && !dst.non_default
                && dst.name != alias.name
                && alias.size == dst.size
                && alias.version == dst.version
                && src.owner == libc
                && !src.weak
                && !src.non_default
                && target.owner == src.owner
                && target.weak
                && !target.non_default
                && !target.local
                && !target.absolute
                && target.kind == 1
                && target.size == alias.size
                && target.value == src.value
                && exports
                    .get(&(alias.name, None))
                    .is_some_and(|s| s.owner == target.owner && s.version == alias.version),
            ALIAS,
        )?;
        exports.insert((alias.name, alias.version), alias);
        exports.insert((alias.name, None), alias);
    }
    Ok(())
}

fn definitions<'a>(modules: &[Module<'a>], libc: Option<usize>) -> Result<Definitions<'a>> {
    let main = &modules[0];
    let mut copies = BTreeMap::new();
    for row in main.rela.0.chunks_exact(24) {
        let r = Image(row);
        let info = r.u64(8)?;
        if info as u32 != 5 {
            continue;
        }
        let index = (info >> 32) as usize;
        let s = *main.symbols.get(index).ok_or(COPY)?;
        check(
            s.kind == 1
                && s.exported
                && !s.local
                && !s.absolute
                && s.size > 0
                && s.value == main.obj.bias.checked_add(r.u64(0)?)
                && r.u64(16)? == 0
                && copies.insert(index, s).is_none(),
            COPY,
        )?;
    }

    let mut exports = Exports::new();
    let mut aliases = Vec::new();
    for (i, module) in modules.iter().enumerate() {
        for (index, &s) in module.symbols.iter().enumerate() {
            if i == 0 && copies.contains_key(&index) {
                continue;
            }
            if i == 0 && s.value.is_some() && s.version.is_some_and(|(p, _)| Some(p) == libc) {
                aliases.push(s);
                continue;
            }
            check(
                s.value.is_none() || s.version.is_none_or(|(provider, _)| provider == i),
                "invalid ELF version provider",
            )?;
            if !s.exported {
                continue;
            }
            // A non-default alias (foo@V1) must never satisfy an unversioned
            // reference. A default (foo@@V2) has both keys.
            // ld-linux and libc share private implementation names and
            // absolute version markers. These require an exact provider.
            let private = libc.is_some()
                && i != 0
                && s.version.is_some_and(|(_, name)| {
                    name == "GLIBC_PRIVATE"
                        || (s.absolute && s.size == 0 && s.name == name && s.value == Some(0))
                });
            let unversioned = (s.version.is_some() && !s.non_default && !private).then_some(None);
            for ver in std::iter::once(s.version).chain(unversioned) {
                let key = (s.name, ver);
                if let Some(previous) = exports.get(&key) {
                    if s.weak
                        || (Some(i) == libc && ver.is_none() && gnu_interposition(previous, &s))
                    {
                        continue;
                    }
                    if !previous.weak {
                        return Err(format!("ambiguous ELF symbol {}", s.name));
                    }
                }
                exports.insert(key, s);
            }
        }
    }

    if !aliases.is_empty() {
        bind_aliases(aliases, libc.ok_or(ALIAS)?, &copies, &mut exports)?;
    }

    // R_X86_64_COPY is a narrowly defined exception to duplicate rejection.
    // All ordinary references, including the DSO's own GOT, bind to the
    // executable. Only its COPY record may read the original definition.
    for dst in copies.values_mut() {
        let src = *exports
            .get(&(dst.name, dst.version))
            .ok_or_else(|| format!("missing ELF COPY source {}", dst.name))?;
        check(
            src.owner != 0 && src.kind == 1 && !src.local && !src.absolute && src.size == dst.size,
            "ELF COPY source or size mismatch",
        )?;
        exports.insert((src.name, src.version), *dst);
        if !src.non_default
            && exports
                .get(&(src.name, None))
                .is_some_and(|s| s.owner == src.owner && s.version == src.version)
        {
            exports.insert((src.name, None), *dst);
        }
        *dst = src;
    }
    Ok(Definitions { exports, copies })
}

fn resolve<'a>(sym: Symbol<'a>, defs: &Exports<'a>) -> Result<Symbol<'a>> {
    if sym.local {
        check(sym.value.is_some(), RELOC)?;
        return Ok(sym);
    }
    if let Some(def) = defs.get(&(sym.name, sym.version)) {
        check(
            sym.kind == def.kind
                || (matches!(sym.kind, 2 | 10) && matches!(def.kind, 2 | 10))
                || (sym.kind != 6 && def.kind != 6 && (sym.kind == 0 || def.kind == 0)),
            "ELF symbol type mismatch",
        )?;
        return Ok(*def);
    }
    if sym.weak && sym.value.is_none() && sym.kind != 6 {
        return Ok(Symbol {
            value: Some(0),
            ..sym
        });
    }
    if let Some((_, version)) = sym.version {
        return Err(format!("missing ELF symbol {}@{version}", sym.name));
    }
    Err(format!("missing ELF symbol {}", sym.name))
}

fn relocate(
    owner: usize,
    module: &Module<'_>,
    defs: &Definitions<'_>,
    tls: &tls::Layout,
    bindings: &mut tls::Bindings,
    indirect: &mut ifunc::Pending,
    remaining: &mut usize,
) -> Result<()> {
    let obj = &module.obj;
    let mut targets = BTreeMap::<u64, u64>::new();
    let mut target = |offset: u64, size: u64| {
        *remaining = remaining.checked_sub(1).ok_or("too many ELF relocations")?;
        let segment = obj.segment(offset, size)?;
        check(
            segment.flags & 2 != 0,
            "ELF relocation target must be writable",
        )?;
        // Disjoint intervals, so only the predecessor of end can overlap.
        let end = offset + size;
        check(
            targets
                .range(..end)
                .next_back()
                .is_none_or(|(_, &prev_end)| prev_end <= offset),
            "overlapping ELF relocations",
        )?;
        targets.insert(offset, end);
        Ok::<u64, String>(obj.bias + offset)
    };
    for (table, plt) in [(module.rela, false), (module.plt, true)] {
        check(
            table.0.len() / 24 <= MAX_RELOCATIONS,
            "too many ELF relocations",
        )?;
        for row in table.0.chunks_exact(24) {
            let r = Image(row);
            let info = r.u64(8)?;
            let kind = info as u32;
            let index = (info >> 32) as usize;
            let addend = r.u64(16)? as i64;
            if kind == 0 {
                continue; // R_X86_64_NONE
            }
            check(
                !plt || matches!(kind, 7 | 36 | 37),
                "invalid ELF PLT relocation",
            )?;
            if kind == 5 {
                check(owner == 0, COPY)?;
                let src = defs.copies.get(&index).ok_or(COPY)?;
                let addr = target(r.u64(0)?, src.size)?;
                copy_guest(src.value.ok_or(COPY)?, addr, src.size)?;
                continue;
            }
            let offset = r.u64(0)?;
            let addr = target(offset, if kind == 36 { 16 } else { 8 })?;
            let value = match kind {
                37 => {
                    check(index == 0, "ELF IRELATIVE cannot reference a symbol")?;
                    let resolver = obj.bias.checked_add_signed(addend).ok_or(RELOC)?;
                    indirect.push(module, addr, owner, resolver, kind)?;
                    continue;
                }
                8 => {
                    check(index == 0, RELOC)?;
                    obj.bias.checked_add_signed(addend).ok_or(RELOC)?
                }
                16 | 17 | 18 | 36 => {
                    // A linker can encode a local TLS offset entirely in
                    // the addend, without a dynamic symbol table entry.
                    let (block, value) = if index == 0 {
                        (owner, 0)
                    } else {
                        let sym = module.symbols.get(index).ok_or(RELOC)?;
                        check(sym.kind == 6, "ELF TLS relocation requires a TLS symbol")?;
                        let def = resolve(*sym, &defs.exports)?;
                        (def.owner, def.value.ok_or(RELOC)?)
                    };
                    match kind {
                        16 => {
                            check(addend == 0, "invalid ELF TLS module addend")?;
                            obj.segment(offset, 16)?;
                            bindings.module(addr, block, index)
                        }
                        17 => {
                            bindings.offset(addr, block, index, tls.offset(block, value, addend)?)
                        }
                        18 => tls.tpoff(block, value, addend)?,
                        _ => {
                            bindings.descriptor(addr, tls.tpoff(block, value, addend)?)?;
                            continue;
                        }
                    }
                }
                1 | 6 | 7 => {
                    let sym = module.symbols.get(index).ok_or(RELOC)?;
                    check(sym.kind != 6, "ELF TLS symbol requires a TLS relocation")?;
                    check(kind != 7 || sym.kind != 1, "ELF PLT requires a function")?;
                    let value = if matches!(kind, 6 | 7)
                        && matches!(sym.kind, 0 | 2)
                        && sym.name == "__tls_get_addr"
                        && sym.value.is_none()
                        && !sym.local
                        && sym.version.is_none()
                        && !defs.exports.contains_key(&(sym.name, None))
                    {
                        bindings.get_addr()
                    } else {
                        let def = resolve(*sym, &defs.exports)?;
                        let address = def.value.ok_or(RELOC)?;
                        if def.kind == 10 {
                            check(addend == 0, "unsupported ELF IFUNC addend")?;
                            indirect.push(module, addr, def.owner, address, kind)?;
                            continue;
                        }
                        address
                    };
                    if kind == 1 {
                        value.checked_add_signed(addend).ok_or(RELOC)?
                    } else {
                        check(addend == 0, RELOC)?;
                        value
                    }
                }
                _ => return Err(format!("unsupported ELF x86-64 relocation {kind}")),
            };
            store(addr, value)?;
        }
    }
    // RELR encodes a direct address or a 63-bit bitmap of the next words.
    // Each expanded target shares the same global relocation budget.
    check(
        module.relr.0.len() / 8 <= MAX_RELOCATIONS,
        "too many ELF relocations",
    )?;
    let mut relative = |offset| -> Result<()> {
        let addr = target(offset, 8)?;
        store(addr, qword(addr)?.checked_add(obj.bias).ok_or(RELOC)?)
    };
    let mut next: Option<u64> = None;
    for row in module.relr.0.chunks_exact(8) {
        let word = Image(row).u64(0)?;
        if word & 1 == 0 {
            relative(word)?;
            next = Some(word + 8);
        } else {
            let base = next.ok_or(RELOC)?;
            for bit in 0..63 {
                if word & (2u64 << bit) != 0 {
                    relative(base + bit * 8)?;
                }
            }
            next = Some(base + 63 * 8);
        }
    }
    Ok(())
}
