//! One volatile HKCU tree per desktop PE process. Win32 and NT use the same
//! key handles and raw value bytes. No host registry, files, ACLs or links.
use super::*;

pub(super) const WIN_NAMES: &[&str] = &[
    "RegOpenKeyExW",
    "RegCreateKeyExW",
    "RegCloseKey",
    "RegDeleteKeyW",
    "RegSetValueExW",
    "RegQueryValueExW",
    "RegDeleteValueW",
];
pub(super) const NT_NAMES: &[&str] = &[
    "NtOpenKey",
    "NtOpenKeyEx",
    "NtCreateKey",
    "NtDeleteKey",
    "NtSetValueKey",
    "NtQueryValueKey",
    "NtDeleteValueKey",
];

type Win<T> = std::result::Result<T, u32>;
const NOT_FOUND: u32 = 2;
const PATH_NOT_FOUND: u32 = 3;
const DENIED: u32 = 5;
const BAD_HANDLE: u32 = 6;
const NO_MEMORY: u32 = 8;
const NOT_SUPPORTED: u32 = 50;
const INVALID_PARAMETER: u32 = 87;
const INVALID_NAME: u32 = 123;
const MORE_DATA: u32 = 234;
const NO_ACCESS: u32 = 998;
const KEY_DELETED: u32 = 1018;
const HAS_CHILDREN: u32 = 1020;

const QUERY: u32 = 1;
const SET: u32 = 2;
const CREATE: u32 = 4;
const DELETE: u32 = 0x10000;
const ALL: u32 = 0xf003f;
const VIEW_64: u32 = 0x100;
const HKCU: u64 = 0xffff_ffff_8000_0001;
pub(super) const NT_ROOT: &str = r"\REGISTRY\USER\S-1-5-21-1-1-1-1000";
const FIRST_KEY: u64 = 0x30_0000;
const MAX_KEYS: usize = 512;
const MAX_OPEN: usize = 1024;
const MAX_VALUES: usize = 2048;
const MAX_BYTES: usize = 1 << 20;
const MAX_PAYLOAD: usize = 1 << 16;
const MAX_PATH: usize = 1024;
const MAX_NAME_UNITS: usize = 256;
const MAX_IO: usize = 16 << 20;

pub(super) fn is_key(h: u64) -> bool {
    (FIRST_KEY..0x40_0000).contains(&h)
}

fn hkcu(h: u64) -> bool {
    h == HKCU || h == 0x8000_0001
}

fn status(code: u32) -> u32 {
    match code {
        NOT_FOUND => 0xc000_0034,
        PATH_NOT_FOUND => 0xc000_003a,
        INVALID_NAME => 0xc000_0033,
        HAS_CHILDREN => 0xc000_0121,
        KEY_DELETED => 0xc000_017c,
        _ => nt::from_win(code),
    }
}

// Windows registry names use case-insensitive ordinal comparisons. Avoid
// language-dependent expansion (e.g. turning a single code unit into SS).
fn canonical(name: &str) -> Win<String> {
    if name.contains('\0') {
        return Err(INVALID_NAME);
    }
    Ok(name
        .chars()
        .map(|ch| {
            let mut upper = ch.to_uppercase();
            let first = upper.next().unwrap_or(ch);
            if upper.next().is_none() { first } else { ch }
        })
        .collect())
}

fn value_name(name: &str) -> Win<String> {
    if name.encode_utf16().count() > MAX_NAME_UNITS {
        return Err(INVALID_NAME);
    }
    canonical(name)
}

fn absolute(name: &str) -> Win<String> {
    let path = canonical(name)?;
    let suffix = path.strip_prefix(NT_ROOT).ok_or(DENIED)?;
    if suffix.is_empty() {
        return Ok(String::new());
    }
    suffix.strip_prefix('\\').map(str::to_owned).ok_or(DENIED)
}

fn child_path(parent: &str, sub: &str) -> Win<String> {
    if sub.is_empty() {
        return Ok(parent.to_owned());
    }
    let mut path = parent.to_owned();
    if !parent.is_empty() {
        path.push('\\');
    }
    path.push_str(&canonical(sub)?);
    if path.encode_utf16().count() > MAX_PATH
        || path.split('\\').count() > 32
        || path
            .split('\\')
            .any(|part| part.is_empty() || part.encode_utf16().count() > 255)
    {
        return Err(INVALID_NAME);
    }
    Ok(path)
}

#[derive(Debug, PartialEq, Eq)]
struct Value {
    kind: u32,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Key {
    values: BTreeMap<String, Value>,
    handles: usize,
    deleted: bool,
}

struct Handle {
    path: String,
    rights: u32,
}

pub(super) struct Registry {
    keys: BTreeMap<String, Key>,
    handles: BTreeMap<u64, Handle>,
    next: u64,
    count: usize,
    bytes: usize,
    remaining: usize,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            keys: BTreeMap::from([(String::new(), Key::default())]),
            handles: BTreeMap::new(),
            next: FIRST_KEY,
            count: 0,
            bytes: 0,
            remaining: MAX_IO,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Open,
    CreateTree,
    CreateLeaf,
}

impl Registry {
    fn charge(&mut self, n: usize) -> Win<()> {
        self.remaining = self.remaining.checked_sub(n).ok_or(NO_MEMORY)?;
        Ok(())
    }

    fn handle(&self, h: u64, required: u32) -> Win<(&str, u32)> {
        if hkcu(h) {
            return Ok(("", ALL));
        }
        let handle = self.handles.get(&h).ok_or(BAD_HANDLE)?;
        if self.keys.get(&handle.path).is_none_or(|key| key.deleted) {
            return Err(KEY_DELETED);
        }
        if handle.rights & required != required {
            return Err(DENIED);
        }
        Ok((&handle.path, handle.rights))
    }

    fn open(&mut self, h: u64, sub: &str, desired: u32, mode: Mode) -> Win<(u64, u32)> {
        // Only the 64-bit view exists. Restrict relative opens to the
        // parent's granted rights in the absence of security descriptors.
        if desired & !(ALL | VIEW_64) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let access = desired & ALL;
        let (parent, granted) = self.handle(h, 0)?;
        if access & !granted != 0 {
            return Err(DENIED);
        }
        let path = child_path(parent, sub)?;
        let mut missing = Vec::new();
        if !path.is_empty() {
            for end in path.match_indices('\\').map(|(i, _)| i).chain([path.len()]) {
                let prefix = &path[..end];
                match self.keys.get(prefix) {
                    Some(key) if key.deleted => return Err(KEY_DELETED),
                    Some(_) => {}
                    None if mode == Mode::Open => return Err(NOT_FOUND),
                    None if mode == Mode::CreateLeaf && end != path.len() => {
                        return Err(PATH_NOT_FOUND);
                    }
                    None if granted & CREATE == 0 => return Err(DENIED),
                    None => missing.push(prefix),
                }
            }
        }
        if self.keys.len() + missing.len() > MAX_KEYS
            || self.handles.len() >= MAX_OPEN
            || !is_key(self.next)
        {
            return Err(NO_MEMORY);
        }
        let disposition = if missing.is_empty() { 2 } else { 1 };
        for prefix in missing {
            self.keys.insert(prefix.to_owned(), Key::default());
        }
        let key = self.keys.get_mut(&path).ok_or(NOT_FOUND)?;
        key.handles += 1;
        let handle = self.next;
        self.next += 4;
        self.handles.insert(
            handle,
            Handle {
                path,
                rights: access,
            },
        );
        Ok((handle, disposition))
    }

    pub(super) fn is_open(&self, h: u64) -> bool {
        self.handles.contains_key(&h)
    }

    pub(super) fn close(&mut self, h: u64) -> Win<()> {
        let handle = self.handles.remove(&h).ok_or(BAD_HANDLE)?;
        let key = self.keys.get_mut(&handle.path).ok_or(BAD_HANDLE)?;
        key.handles -= 1;
        if key.deleted && key.handles == 0 {
            self.keys.remove(&handle.path);
        }
        Ok(())
    }

    fn delete_key(&mut self, h: u64, sub: &str) -> Win<()> {
        let (base, _) = self.handle(h, DELETE)?;
        let path = child_path(base, sub)?;
        if path.is_empty() {
            return Err(DENIED);
        }
        let prefix = format!("{path}\\");
        if self
            .keys
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(p, _)| p.starts_with(&prefix))
        {
            return Err(HAS_CHILDREN);
        }
        let key = self.keys.get_mut(&path).ok_or(NOT_FOUND)?;
        if key.deleted {
            return Err(KEY_DELETED);
        }
        self.count -= key.values.len();
        self.bytes -= key.values.values().map(|v| v.bytes.len()).sum::<usize>();
        key.values.clear();
        key.deleted = true;
        if key.handles == 0 {
            self.keys.remove(&path);
        }
        Ok(())
    }

    fn set(&mut self, h: u64, name: &str, kind: u32, data: Vec<u8>) -> Win<()> {
        let path = self.handle(h, SET)?.0.to_owned();
        let name = value_name(name)?;
        let key = self.keys.get_mut(&path).ok_or(BAD_HANDLE)?;
        let old = key.values.get(&name);
        if data.len() > MAX_PAYLOAD || old.is_none() && self.count >= MAX_VALUES {
            return Err(NO_MEMORY);
        }
        let bytes = self.bytes - old.map_or(0, |v| v.bytes.len()) + data.len();
        if bytes > MAX_BYTES {
            return Err(NO_MEMORY);
        }
        if kind == 6 {
            return Err(NOT_SUPPORTED);
        } // REG_LINK
        if old.is_none() {
            self.count += 1;
        }
        self.bytes = bytes;
        key.values.insert(name, Value { kind, bytes: data });
        Ok(())
    }

    fn get(&self, h: u64, name: &str) -> Win<&Value> {
        let (path, _) = self.handle(h, QUERY)?;
        self.keys
            .get(path)
            .ok_or(BAD_HANDLE)?
            .values
            .get(&value_name(name)?)
            .ok_or(NOT_FOUND)
    }

    fn delete_value(&mut self, h: u64, name: &str) -> Win<()> {
        let path = self.handle(h, SET)?.0.to_owned();
        let key = self.keys.get_mut(&path).ok_or(BAD_HANDLE)?;
        let old = key.values.remove(&value_name(name)?).ok_or(NOT_FOUND)?;
        self.count -= 1;
        self.bytes -= old.bytes.len();
        Ok(())
    }
}

fn wide(address: u64, limit: usize) -> Win<String> {
    if address == 0 {
        return Ok(String::new());
    }
    let mut units = Vec::new();
    for i in 0..=limit {
        let mut raw = [0; 2];
        read(
            address.checked_add(2 * i as u64).ok_or(NO_ACCESS)?,
            &mut raw,
        )
        .map_err(|_| NO_ACCESS)?;
        let unit = u16::from_le_bytes(raw);
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| INVALID_NAME);
        }
        units.push(unit);
    }
    Err(INVALID_NAME)
}

fn dword(addr: u64) -> Win<u32> {
    let mut data = [0; 4];
    read(addr, &mut data).map_err(|_| NO_ACCESS)?;
    Ok(u32::from_le_bytes(data))
}

fn output(addr: u64, len: u64) -> Win<()> {
    if len == 0 {
        return Ok(());
    }
    nt::writable(addr, len).map_err(|_| NO_ACCESS)
}

fn put32(addr: u64, value: u32) -> Win<()> {
    write(addr, &value.to_le_bytes()).map_err(|_| NO_ACCESS)
}

impl Registry {
    fn open_to(
        &mut self,
        root: u64,
        path: &str,
        rights: u32,
        mode: Mode,
        out: u64,
        disp: u64,
    ) -> Win<()> {
        // Probe both outputs before creating any intermediate keys.
        output(out, 8)?;
        if disp != 0 {
            output(disp, 4)?;
            if disp < out + 8 && out < disp + 4 {
                return Err(INVALID_PARAMETER);
            }
        }
        let (handle, created) = self.open(root, path, rights, mode)?;
        store(out, handle).map_err(|_| NO_ACCESS)?;
        if disp != 0 {
            put32(disp, created)?;
        }
        Ok(())
    }

    fn set_from(&mut self, h: u64, name: &str, kind: u32, addr: u64, size: u32) -> Win<()> {
        let n = size as usize;
        if n > MAX_PAYLOAD {
            return Err(NO_MEMORY);
        }
        self.handle(h, SET)?;
        self.charge(n)?;
        let mut data = vec![0; n];
        if n > 0 {
            read(addr, &mut data).map_err(|_| NO_ACCESS)?;
        }
        self.set(h, name, kind, data)
    }

    fn query_to(&mut self, h: u64, name: &str, kind: u64, buf: u64, sz: u64) -> Win<()> {
        if buf != 0 && sz == 0 {
            return Err(INVALID_PARAMETER);
        }
        let size = self.get(h, name)?.bytes.len();
        let capacity = if buf == 0 { 0 } else { dword(sz)? as usize };
        if kind != 0 {
            output(kind, 4)?;
        }
        if sz != 0 {
            output(sz, 4)?;
        }
        if buf != 0 && size <= capacity {
            self.charge(size)?;
            output(buf, size as u64)?;
        }
        let value = self.get(h, name)?;
        if kind != 0 {
            put32(kind, value.kind)?;
        }
        if sz != 0 {
            put32(sz, size as u32)?;
        }
        if buf != 0 {
            if size > capacity {
                return Err(MORE_DATA);
            }
            if size != 0 {
                write(buf, &value.bytes).map_err(|_| NO_ACCESS)?;
            }
        }
        Ok(())
    }

    fn query_partial(
        &mut self,
        h: u64,
        name: &str,
        buf: u64,
        size: u32,
        result: u64,
    ) -> nt::Nt<()> {
        // KEY_VALUE_PARTIAL_INFORMATION has three DWORDs and inline data.
        const HEADER: usize = 12;
        let len = self.get(h, name).map_err(status)?.bytes.len();
        let required = HEADER + len;
        nt::writable(result, 4)?;
        if (size as usize) < HEADER {
            put32(result, required as u32).map_err(status)?;
            return Err(0xc000_0023); // STATUS_BUFFER_TOO_SMALL
        }
        let n = required.min(size as usize);
        self.charge(n).map_err(status)?;
        nt::writable(buf, n as u64)?;
        let value = self.get(h, name).map_err(status)?;
        put32(buf, 0).map_err(status)?;
        put32(buf + 4, value.kind).map_err(status)?;
        put32(buf + 8, len as u32).map_err(status)?;
        if n > HEADER {
            write(buf + HEADER as u64, &value.bytes[..n - HEADER])
                .map_err(|_| status(NO_ACCESS))?;
        }
        put32(result, required as u32).map_err(status)?;
        if n < required {
            return Err(0x8000_0005);
        } // STATUS_BUFFER_OVERFLOW
        Ok(())
    }

    fn win_api(&mut self, sp: u64, name: &str) -> Win<()> {
        let (a, b, c, d) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        let arg = |offset: u64| nt::stack(sp, offset).map_err(|_| NO_ACCESS);
        match name {
            "RegOpenKeyExW" => {
                if c as u32 != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let path = wide(b, MAX_PATH)?;
                let out = arg(40)?;
                if hkcu(a) && path.is_empty() {
                    output(out, 8)?;
                    return store(out, a).map_err(|_| NO_ACCESS);
                }
                self.open_to(a, &path, d as u32, Mode::Open, out, 0)
            }
            "RegCreateKeyExW" => {
                if c as u32 != 0 {
                    return Err(INVALID_PARAMETER);
                }
                // Default and volatile keys live only until process exit.
                if d != 0 || arg(40)? as u32 > 1 || arg(56)? != 0 {
                    return Err(NOT_SUPPORTED);
                }
                self.open_to(
                    a,
                    &wide(b, MAX_PATH)?,
                    arg(48)? as u32,
                    Mode::CreateTree,
                    arg(64)?,
                    arg(72)?,
                )
            }
            "RegSetValueExW" => {
                if c as u32 != 0 {
                    return Err(INVALID_PARAMETER);
                }
                self.set_from(
                    a,
                    &wide(b, MAX_NAME_UNITS)?,
                    d as u32,
                    arg(40)?,
                    arg(48)? as u32,
                )
            }
            "RegQueryValueExW" => {
                if c != 0 {
                    return Err(INVALID_PARAMETER);
                }
                self.query_to(a, &wide(b, MAX_NAME_UNITS)?, d, arg(40)?, arg(48)?)
            }
            "RegDeleteValueW" => self.delete_value(a, &wide(b, MAX_NAME_UNITS)?),
            "RegDeleteKeyW" => {
                let path = wide(b, MAX_PATH)?;
                if path.is_empty() {
                    return Err(INVALID_PARAMETER);
                }
                self.delete_key(a, &path)
                    .map_err(|e| if e == HAS_CHILDREN { DENIED } else { e })
            }
            "RegCloseKey" if hkcu(a) => Ok(()),
            "RegCloseKey" => self.close(a),
            _ => Err(NOT_SUPPORTED),
        }
    }

    fn nt_api(&mut self, sp: u64, name: &str) -> nt::Nt<()> {
        let (a, b, c, d) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        let arg = |offset: u64| nt::stack(sp, offset);
        let value = || {
            if b == 0 {
                Ok(String::new())
            } else {
                nt::unicode_string(b, (MAX_NAME_UNITS * 2) as u64)
            }
        };
        match name {
            "NtOpenKey" | "NtOpenKeyEx" | "NtCreateKey" => {
                let (mode, disp) = if name == "NtCreateKey" {
                    if arg(40)? != 0 || arg(48)? as u32 > 1 {
                        return Err(status(NOT_SUPPORTED));
                    }
                    (Mode::CreateLeaf, arg(56)?)
                } else {
                    if name == "NtOpenKeyEx" && d as u32 != 0 {
                        return Err(status(NOT_SUPPORTED));
                    }
                    (Mode::Open, 0)
                };
                let (root, path) = object_name(c)?;
                self.open_to(root, &path, b as u32, mode, a, disp)
                    .map_err(status)
            }
            "NtDeleteKey" => self.delete_key(a, "").map_err(status),
            "NtDeleteValueKey" => self.delete_value(a, &value()?).map_err(status),
            "NtSetValueKey" => self
                .set_from(a, &value()?, d as u32, arg(40)?, arg(48)? as u32)
                .map_err(status),
            "NtQueryValueKey" => {
                if c as u32 != 2 {
                    return Err(status(INVALID_PARAMETER));
                }
                self.query_partial(a, &value()?, d, arg(40)? as u32, arg(48)?)
            }
            _ => Err(status(NOT_SUPPORTED)),
        }
    }
}

fn object_name(addr: u64) -> nt::Nt<(u64, String)> {
    // Win64 OBJECT_ATTRIBUTES. Only OBJ_CASE_INSENSITIVE is supported.
    region(addr, 48).map_err(|_| status(NO_ACCESS))?;
    let field = |off: u64| qword(addr + off).map_err(|_| status(NO_ACCESS));
    if dword(addr).map_err(status)? != 48 {
        return Err(status(INVALID_PARAMETER));
    }
    if dword(addr + 24).map_err(status)? & !0x40 != 0 || field(32)? != 0 || field(40)? != 0 {
        return Err(status(NOT_SUPPORTED));
    }
    let root = field(8)?;
    let path = nt::unicode_string(field(16)?, ((MAX_PATH + NT_ROOT.len() + 1) * 2) as u64)?;
    if root == 0 {
        Ok((HKCU, absolute(&path).map_err(status)?))
    } else if !is_key(root) {
        Err(status(BAD_HANDLE))
    } else {
        Ok((root, path))
    }
}

impl Windows {
    pub(super) fn registry_call(&mut self, sp: u64, name: &str) -> Result<Action> {
        let registry = &mut self.desktop.registry;
        // LSTATUS and NTSTATUS are direct return values, not LastError.
        // Bill the bounded name decoding even on a failed call.
        let result = if name.starts_with("Nt") {
            registry
                .charge(256)
                .map_err(status)
                .and_then(|_| registry.nt_api(sp, name))
        } else {
            registry
                .charge(256)
                .and_then(|_| registry.win_api(sp, name))
        };
        self.complete(sp, result.err().unwrap_or(0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkcu_and_nt_names_share_raw_values_in_one_process() {
        let mut r = Registry::default();
        let (h, created) = r
            .open(HKCU, r"Software\Kagiroi", ALL, Mode::CreateTree)
            .unwrap();
        assert_eq!(created, 1);
        assert!(r.is_open(h) && is_key(h));
        let path = absolute(r"\Registry\User\S-1-5-21-1-1-1-1000\SOFTWARE\kagiroi").unwrap();
        let (alias, disp) = r.open(HKCU, &path, QUERY, Mode::CreateLeaf).unwrap();
        assert_eq!(disp, 2);
        assert_ne!(h, alias);
        r.set(h, "設定Value", 3, vec![1, 0, 2]).unwrap();
        assert_eq!(r.get(alias, "設定vALue").unwrap().bytes, [1, 0, 2]);
        r.set(h, "", 4, vec![42, 0, 0, 0]).unwrap();
        assert_eq!(r.get(alias, "").unwrap().kind, 4);
        assert_eq!(r.set(alias, "", 4, vec![]), Err(DENIED));
        assert_eq!(r.delete_value(alias, ""), Err(DENIED));
        assert_eq!(r.delete_key(alias, ""), Err(DENIED));
        assert_eq!(r.open(alias, "child", ALL, Mode::CreateTree), Err(DENIED));
        r.delete_value(h, "").unwrap();
        assert_eq!(r.get(alias, ""), Err(NOT_FOUND));
        assert_eq!(
            Registry::default().open(HKCU, &path, ALL, Mode::Open),
            Err(NOT_FOUND)
        );
        assert_eq!(
            r.open(HKCU, "new", ALL | 0x200, Mode::CreateTree),
            Err(NOT_SUPPORTED)
        );
        assert_eq!(r.open(HKCU, "new", ALL, Mode::Open), Err(NOT_FOUND));
        assert_eq!(
            absolute(r"\Registry\User\S-1-5-21-1-1-1-10000\A"),
            Err(DENIED)
        );
        assert_eq!(absolute(r"\Registry\Machine\Software"), Err(DENIED));
    }

    #[test]
    fn key_delete_waits_for_all_closes_without_aliasing_stale_handles() {
        let mut r = Registry::default();
        assert_eq!(
            r.open(HKCU, r"a\b", ALL, Mode::CreateLeaf),
            Err(PATH_NOT_FOUND)
        );
        assert_eq!(r.keys.len(), 1);
        let (parent, _) = r.open(HKCU, "a", ALL, Mode::CreateLeaf).unwrap();
        let (child, _) = r.open(parent, "b", ALL, Mode::CreateLeaf).unwrap();
        let (alias, _) = r.open(parent, "B", QUERY, Mode::Open).unwrap();
        r.set(child, "v", 3, vec![8, 9]).unwrap();
        assert_eq!(r.delete_key(parent, ""), Err(HAS_CHILDREN));
        r.delete_key(child, "").unwrap();
        assert_eq!(r.get(alias, "v"), Err(KEY_DELETED));
        assert_eq!((r.count, r.bytes), (0, 0));
        r.close(child).unwrap();
        assert!(!r.is_open(child));
        assert_eq!(r.open(parent, "b", ALL, Mode::CreateLeaf), Err(KEY_DELETED));
        r.close(alias).unwrap();
        let (new, disp) = r.open(parent, "b", ALL, Mode::CreateLeaf).unwrap();
        assert_ne!(new, child);
        assert_eq!(disp, 1);
        assert_eq!(r.get(new, "v"), Err(NOT_FOUND));
        assert_eq!(r.close(child), Err(BAD_HANDLE));
        assert_eq!(r.get(child, "v"), Err(BAD_HANDLE));
    }

    #[test]
    fn failed_output_probes_and_limits_cannot_publish_keys_or_replace_values() {
        cpu::reset();
        let mut r = Registry::default();
        let ptr = 0x10000;
        map(ptr, PAGE).unwrap();
        store(ptr, 77).unwrap();
        assert_eq!(
            r.open_to(HKCU, r"A\B", ALL, Mode::CreateTree, ptr, ptr + PAGE),
            Err(NO_ACCESS)
        );
        assert_eq!(
            r.open_to(HKCU, r"A\B", ALL, Mode::CreateTree, ptr, ptr + 4),
            Err(INVALID_PARAMETER)
        );
        assert_eq!(r.keys.len(), 1);
        assert_eq!(qword(ptr).unwrap(), 77);
        r.open_to(HKCU, "key", ALL, Mode::CreateTree, ptr, ptr + 8)
            .unwrap();
        let h = qword(ptr).unwrap();
        assert_eq!(dword(ptr + 8), Ok(1));
        r.set(h, "x", 4, vec![1, 2, 3, 4]).unwrap();
        assert_eq!(r.set_from(h, "x", 4, ptr + PAGE, 4), Err(NO_ACCESS));
        assert_eq!(r.set(h, "x", 3, vec![1; MAX_PAYLOAD + 1]), Err(NO_MEMORY));
        assert_eq!(r.get(h, "x").unwrap().bytes, [1, 2, 3, 4]);
        assert_eq!((r.count, r.bytes), (1, 4));
        r.next = 0x40_0000;
        assert_eq!(r.open(h, "new", QUERY, Mode::CreateLeaf), Err(NO_MEMORY));
        assert!(!r.keys.contains_key(r"KEY\NEW"));
        assert_eq!(r.open(HKCU, "\\bad", ALL, Mode::Open), Err(INVALID_NAME));
    }

    #[test]
    fn win32_size_query_and_nt_partial_information_report_exact_lengths() {
        cpu::reset();
        let mut r = Registry::default();
        let (h, _) = r.open(HKCU, "test", ALL, Mode::CreateLeaf).unwrap();
        r.set(h, "", 4, vec![1, 2, 3, 4]).unwrap();
        let buf = 0x10000;
        let kind = buf + 32;
        let size = buf + 40;
        map(buf, PAGE).unwrap();
        r.query_to(h, "", kind, 0, size).unwrap();
        assert_eq!((dword(kind), dword(size)), (Ok(4), Ok(4)));
        put32(size, 3).unwrap();
        store(buf, u64::MAX).unwrap();
        assert_eq!(r.query_to(h, "", kind, buf, size), Err(MORE_DATA));
        assert_eq!(dword(size), Ok(4));
        assert_eq!(qword(buf).unwrap(), u64::MAX);
        r.query_to(h, "", 0, buf, size).unwrap();
        assert_eq!(dword(buf), Ok(0x04030201));
        assert_eq!(r.query_partial(h, "", 0, 0, size), Err(0xc000_0023));
        assert_eq!(dword(size), Ok(16));
        assert_eq!(r.query_partial(h, "", buf, 14, size), Err(0x8000_0005));
        assert_eq!(dword(buf), Ok(0));
        assert_eq!((dword(buf + 4), dword(buf + 8)), (Ok(4), Ok(4)));
        assert_eq!(dword(buf + 12), Ok(0x0201));
        r.query_partial(h, "", buf, 16, size).unwrap();
        assert_eq!(dword(buf + 12), Ok(0x04030201));
        assert_eq!(dword(size), Ok(16));
    }

    #[test]
    fn replacing_and_deleting_values_account_storage_without_leaking_quota() {
        let mut r = Registry::default();
        for n in 0..MAX_BYTES / MAX_PAYLOAD {
            r.set(HKCU, &n.to_string(), 3, vec![1; MAX_PAYLOAD])
                .unwrap();
        }
        assert_eq!(r.set(HKCU, "extra", 3, vec![1]), Err(NO_MEMORY));
        r.set(HKCU, "0", 3, vec![2; MAX_PAYLOAD]).unwrap();
        r.delete_value(HKCU, "0").unwrap();
        r.set(HKCU, "extra", 3, vec![3; MAX_PAYLOAD]).unwrap();
        assert_eq!(r.bytes, MAX_BYTES);
        assert_eq!(r.count, MAX_BYTES / MAX_PAYLOAD);
    }
}
