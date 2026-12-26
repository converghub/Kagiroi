//! Synchronous Win32 and NT disk files. No guest string is passed to a host
//! filesystem. Handles, bytes, cursors and sharing state die with the PE.
use super::*;

pub(super) const NAMES: &[&str] = &[
    "CreateFileA",
    "CreateFileW",
    "GetFileSize",
    "GetFileSizeEx",
    "SetFilePointer",
    "SetFilePointerEx",
    "SetEndOfFile",
    "GetFileAttributesA",
    "GetFileAttributesW",
    "FlushFileBuffers",
    "DeleteFileA",
    "DeleteFileW",
];

pub(super) const NT_NAMES: &[&str] = &[
    "NtReadFile",
    "NtWriteFile",
    "NtQueryInformationFile",
    "NtSetInformationFile",
    "NtQueryVolumeInformationFile",
];

const BASE: u64 = 0x20_0000;
const IO_BUDGET: usize = 16 * 1024 * 1024;
const READ: u32 = 0x8000_0000;
const WRITE: u32 = 0x4000_0000;
const READ_DATA: u32 = 1;
const WRITE_DATA: u32 = 2;
const APPEND_DATA: u32 = 4;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const SHARE_DELETE: u32 = 4;

const NOT_FOUND: u32 = 2;
const TOO_MANY_OPEN: u32 = 4;
const DENIED: u32 = 5;
const BAD_HANDLE: u32 = 6;
const SHARING_VIOLATION: u32 = 32;
const NOT_SUPPORTED: u32 = 50;
const FILE_EXISTS: u32 = 80;
const INVALID_PARAMETER: u32 = 87;
const DISK_FULL: u32 = 112;
const INVALID_NAME: u32 = 123;
const NEGATIVE_SEEK: u32 = 131;
const ALREADY_EXISTS: u32 = 183;
const NOACCESS: u32 = 998;
const NOT_ENOUGH_QUOTA: u32 = 1816;

type Win<T> = std::result::Result<T, u32>;

pub(super) fn is_file_handle(h: u64) -> bool {
    (BASE..0x30_0000).contains(&h)
}

fn key(name: &str) -> Win<String> {
    if check_file_name(name).is_err()
        || name.ends_with([' ', '.'])
        || name.contains(['<', '>', '"', '|', '?', '*'])
    {
        return Err(INVALID_NAME);
    }
    let name = name.to_ascii_uppercase();
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    if matches!(stem, "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    {
        return Err(INVALID_NAME);
    }
    Ok(name)
}

// The runner's narrow encoding is UTF-8. Reject malformed strings rather
// than replacing characters, which could accidentally alias another file.
fn guest_file_name(address: u64, wide: bool) -> Win<String> {
    let width = if wide { 2 } else { 1 };
    let mut bytes = Vec::new();
    for i in 0..=MAX_NAME {
        let mut unit = [0; 2];
        let ptr = address.checked_add((i * width) as u64).ok_or(NOACCESS)?;
        read(ptr, &mut unit[..width]).map_err(|_| NOACCESS)?;
        if unit == [0; 2] {
            if wide {
                let units: Vec<_> = bytes
                    .chunks_exact(2)
                    .map(|v| u16::from_le_bytes([v[0], v[1]]))
                    .collect();
                return String::from_utf16(&units).map_err(|_| INVALID_NAME);
            }
            return String::from_utf8(bytes).map_err(|_| INVALID_NAME);
        }
        bytes.extend_from_slice(&unit[..width]);
    }
    Err(INVALID_NAME)
}

struct File {
    bytes: Vec<u8>,
    readonly: bool,
    deleted: bool,
}

#[derive(Clone)]
struct Handle {
    key: String,
    pos: Rc<Cell<u64>>,
    access: u32,
    // Duplicates may have fewer rights. The original open still controls
    // sharing until the last duplicate is closed.
    open_access: u32,
    share: u32,
    append_only: bool,
}

pub(super) struct Files {
    nodes: BTreeMap<String, File>,
    readers: BTreeMap<String, usize>,
    ambiguous: BTreeSet<String>,
    handles: BTreeMap<u64, Handle>,
    next: u64,
    remaining: usize,
}

impl Files {
    // Inputs passed the shared check_files bounds before PE construction.
    pub(super) fn new(files: &[InputFile<'_>]) -> Self {
        let mut nodes = BTreeMap::new();
        let mut ambiguous = BTreeSet::new();
        for input in files {
            let Ok(k) = key(input.name) else { continue };
            if nodes.contains_key(&k) {
                ambiguous.insert(k);
                continue;
            }
            nodes.insert(
                k,
                File {
                    bytes: input.data.to_vec(),
                    readonly: true,
                    deleted: false,
                },
            );
        }
        Self {
            nodes,
            ambiguous,
            readers: Default::default(),
            handles: BTreeMap::new(),
            next: BASE,
            remaining: IO_BUDGET,
        }
    }

    fn lookup(&self, name: &str) -> Win<String> {
        let k = key(name)?;
        if self.ambiguous.contains(&k) || self.nodes.get(&k).is_some_and(|n| n.deleted) {
            return Err(DENIED);
        }
        Ok(k)
    }

    fn open(&mut self, name: &str, mask: u32, share: u32, disposition: u32) -> Win<(u64, u32)> {
        let k = self.lookup(name)?;
        if share & !7 != 0 || !(1..=5).contains(&disposition) {
            return Err(INVALID_PARAMETER);
        }
        if mask & !(READ | WRITE | READ_DATA | WRITE_DATA | APPEND_DATA) != 0 {
            return Err(NOT_SUPPORTED);
        }
        let read = mask & (READ | READ_DATA) != 0;
        let write = mask & (WRITE | WRITE_DATA | APPEND_DATA) != 0;
        let append_only = write && mask & (WRITE | WRITE_DATA) == 0;
        let access = (u32::from(read) * SHARE_READ) | (u32::from(write) * SHARE_WRITE);
        let existing = self.nodes.get(&k);
        let truncate = matches!(disposition, 2 | 5);
        if existing.is_some() && disposition == 1 {
            return Err(FILE_EXISTS);
        }
        if existing.is_none() && matches!(disposition, 3 | 5) {
            return Err(NOT_FOUND);
        }
        if (write && existing.is_some_and(|n| n.readonly)) || (truncate && (!write || append_only))
        {
            return Err(DENIED);
        }
        if self.readers.contains_key(&k) && share & SHARE_READ == 0 {
            return Err(SHARING_VIOLATION);
        }
        // Both the new request and every prior open must allow the other.
        if self
            .handles
            .values()
            .any(|old| old.key == k && (access & !old.share != 0 || old.open_access & !share != 0))
        {
            return Err(SHARING_VIOLATION);
        }
        if self.handles.len() >= MAX_FILES * 2 || !is_file_handle(self.next) {
            return Err(TOO_MANY_OPEN);
        }
        let status = if existing.is_some() && matches!(disposition, 2 | 4) {
            ALREADY_EXISTS
        } else {
            0
        };
        if existing.is_none() {
            if self.nodes.values().filter(|n| !n.readonly).count() >= MAX_FILES {
                return Err(DISK_FULL);
            }
            self.nodes.insert(
                k.clone(),
                File {
                    bytes: Vec::new(),
                    readonly: false,
                    deleted: false,
                },
            );
        } else if truncate {
            self.nodes.get_mut(&k).unwrap().bytes = Vec::new();
        }
        let h = self.next;
        self.next += 4;
        self.handles.insert(
            h,
            Handle {
                key: k,
                pos: Rc::new(Cell::new(0)),
                access,
                open_access: access,
                share,
                append_only,
            },
        );
        Ok((h, status))
    }

    // CRT read streams and Win32 handles share the same file contents
    // and sharing constraints, with independent cursors for each open.
    pub(super) fn open_stream(&mut self, path: &str) -> Win<String> {
        let key = self.lookup(path)?;
        if !self.nodes.contains_key(&key) {
            return Err(NOT_FOUND);
        }
        if self
            .handles
            .values()
            .any(|h| h.key == key && h.share & SHARE_READ == 0)
        {
            return Err(SHARING_VIOLATION);
        }
        *self.readers.entry(key.clone()).or_default() += 1;
        Ok(key)
    }
    pub(super) fn stream_bytes(&self, key: &str) -> Result<&[u8]> {
        self.nodes
            .get(key)
            .map(|f| f.bytes.as_slice())
            .ok_or_else(|| "closed UCRT file".into())
    }
    pub(super) fn close_stream(&mut self, key: &str) -> Result<()> {
        let readers = self.readers.get_mut(key).ok_or("closed UCRT file")?;
        *readers -= 1;
        if *readers == 0 {
            self.readers.remove(key);
        }
        Ok(())
    }
    pub(super) fn duplicate(
        &mut self,
        h: u64,
        desired: u32,
        options: u32,
        local: bool,
    ) -> Win<u64> {
        let mut copy = self.get(h, 0)?.clone();
        let result = (|| {
            if options & !3 != 0 {
                return Err(INVALID_PARAMETER);
            }
            if !local {
                return Err(NOT_SUPPORTED);
            }
            if options & 2 == 0 {
                if desired & !(READ | WRITE | READ_DATA | WRITE_DATA | APPEND_DATA) != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let mask = u32::from(desired & (READ | READ_DATA) != 0) * SHARE_READ
                    | u32::from(desired & (WRITE | WRITE_DATA | APPEND_DATA) != 0) * SHARE_WRITE;
                if mask & !copy.access != 0
                    || (copy.append_only && desired & (WRITE | WRITE_DATA) != 0)
                {
                    return Err(DENIED);
                }
                copy.access = mask;
                copy.append_only =
                    desired & APPEND_DATA != 0 && desired & (WRITE | WRITE_DATA) == 0;
            }
            if self.handles.len() >= MAX_FILES * 2 || !is_file_handle(self.next) {
                return Err(TOO_MANY_OPEN);
            }
            let handle = self.next;
            self.next += 4;
            self.handles.insert(handle, copy);
            Ok(handle)
        })();
        if options & 1 != 0 {
            self.close(h)?;
        }
        result
    }

    pub(super) fn is_open(&self, h: u64) -> bool {
        self.handles.contains_key(&h)
    }

    pub(super) fn close(&mut self, h: u64) -> Win<()> {
        let handle = self.handles.remove(&h).ok_or(BAD_HANDLE)?;
        if self.nodes[&handle.key].deleted && !self.handles.values().any(|v| v.key == handle.key) {
            self.nodes.remove(&handle.key);
        }
        Ok(())
    }

    fn delete(&mut self, name: &str) -> Win<()> {
        let k = self.lookup(name)?;
        let node = self.nodes.get_mut(&k).ok_or(NOT_FOUND)?;
        if node.readonly {
            return Err(DENIED);
        }
        if self.readers.contains_key(&k) {
            return Err(SHARING_VIOLATION);
        }
        let mut pending = false;
        for handle in self.handles.values().filter(|v| v.key == k) {
            if handle.share & SHARE_DELETE == 0 {
                return Err(SHARING_VIOLATION);
            }
            pending = true;
        }
        if pending {
            node.deleted = true;
        } else {
            self.nodes.remove(&k);
        }
        Ok(())
    }

    fn get(&self, h: u64, required: u32) -> Win<&Handle> {
        let handle = self.handles.get(&h).ok_or(BAD_HANDLE)?;
        if required != 0 && handle.access & required == 0 {
            return Err(DENIED);
        }
        Ok(handle)
    }

    fn size(&self, h: u64) -> Win<u64> {
        let handle = self.get(h, SHARE_READ | SHARE_WRITE)?;
        Ok(self.nodes[&handle.key].bytes.len() as u64)
    }

    fn seek(
        &mut self,
        h: u64,
        offset: i64,
        method: u32,
        report: impl FnOnce(u64) -> Win<()>,
    ) -> Win<u64> {
        let length = self.size(h)?;
        let cursor = &self.handles[&h].pos;
        let start = match method {
            0 => 0,
            1 => cursor.get(),
            2 => length,
            _ => return Err(INVALID_PARAMETER),
        };
        let pos = (start as i64)
            .checked_add(offset)
            .ok_or(INVALID_PARAMETER)?;
        if pos < 0 {
            return Err(NEGATIVE_SEEK);
        }
        report(pos as u64)?;
        cursor.set(pos as u64);
        Ok(cursor.get())
    }

    fn read_into(
        &mut self,
        h: u64,
        wanted: usize,
        send: impl FnOnce(&[u8]) -> Win<()>,
    ) -> Win<usize> {
        self.read_at(h, None, wanted, send)
    }

    // A synchronous NT call may provide an absolute offset. Stage that
    // position locally so failed transfers cannot move the shared cursor.
    fn read_at(
        &mut self,
        h: u64,
        offset: Option<u64>,
        wanted: usize,
        send: impl FnOnce(&[u8]) -> Win<()>,
    ) -> Win<usize> {
        self.get(h, SHARE_READ)?;
        let handle = self.handles.get_mut(&h).ok_or(BAD_HANDLE)?;
        let bytes = &self.nodes[&handle.key].bytes;
        let start = offset
            .unwrap_or_else(|| handle.pos.get())
            .min(bytes.len() as u64) as usize;
        let count = wanted.min(bytes.len() - start);
        if count > self.remaining {
            return Err(NOT_ENOUGH_QUOTA);
        }
        if count != 0 {
            // Failed guest transfers cost work too. Only advance on success.
            self.remaining -= count;
            send(&bytes[start..start + count])?;
            handle.pos.set((start + count) as u64);
        }
        Ok(count)
    }

    // A None transfer is SetEndOfFile. A zero-byte WriteFile never
    // changes length, even when seeking beyond EOF. Validate quotas and
    // guest memory before changing data or the cursor.
    fn update(
        &mut self,
        h: u64,
        count: Option<usize>,
        receive: impl FnOnce(&mut [u8]) -> Win<()>,
    ) -> Win<()> {
        self.update_at(h, None, count, receive)
    }

    fn update_at(
        &mut self,
        h: u64,
        offset: Option<u64>,
        count: Option<usize>,
        receive: impl FnOnce(&mut [u8]) -> Win<()>,
    ) -> Win<()> {
        let handle = self.get(h, SHARE_WRITE)?;
        if count == Some(0) {
            return Ok(());
        }
        if handle.append_only && count.is_none() {
            return Err(DENIED);
        }
        let old = self.nodes[&handle.key].bytes.len();
        let pos = if handle.append_only {
            old as u64
        } else {
            offset.unwrap_or_else(|| handle.pos.get())
        };
        let start = usize::try_from(pos).map_err(|_| DISK_FULL)?;
        let len = count.unwrap_or(0);
        let end = start
            .checked_add(len)
            .filter(|&v| v <= MAX_FILE_BYTES)
            .ok_or(DISK_FULL)?;
        let growth = end.saturating_sub(old);
        let total: usize = self
            .nodes
            .values()
            .filter(|n| !n.readonly)
            .map(|n| n.bytes.len())
            .sum();
        if total + growth > MAX_INPUT_BYTES {
            return Err(DISK_FULL);
        }
        let cost = len + start.saturating_sub(old);
        if cost > self.remaining {
            return Err(NOT_ENOUGH_QUOTA);
        }
        self.remaining -= cost;
        let mut source = vec![0; len];
        if len != 0 {
            receive(&mut source)?;
        }
        let handle = self.handles.get_mut(&h).unwrap();
        let bytes = &mut self.nodes.get_mut(&handle.key).unwrap().bytes;
        if growth > 0 || count.is_none() {
            bytes.resize(end, 0);
        }
        if count.is_none() && end < bytes.capacity() / 2 {
            bytes.shrink_to_fit();
        }
        if count.is_some() {
            bytes[start..end].copy_from_slice(&source);
            handle.pos.set(end as u64);
        }
        Ok(())
    }
}

fn write_dword(ptr: u64, value: u32) -> Win<()> {
    if ptr == 0 {
        return Err(INVALID_PARAMETER);
    }
    nt::put(ptr, &value.to_le_bytes()).map_err(|_| NOACCESS)
}

impl Windows {
    pub(super) fn file_call(&mut self, sp: u64, name: &str) -> Result<Action> {
        let value = match self.disk_call(sp, name) {
            Ok(value) => value,
            Err(error) => {
                self.error = error;
                match name {
                    "CreateFileA" | "CreateFileW" => u64::MAX,
                    "GetFileAttributesA" | "GetFileAttributesW" | "GetFileSize"
                    | "SetFilePointer" => u64::from(u32::MAX),
                    _ => 0,
                }
            }
        };
        self.complete(sp, value)
    }

    fn disk_call(&mut self, sp: u64, name: &str) -> Win<u64> {
        let h = cpu::reg(1);
        let second = cpu::reg(2);
        let third = cpu::reg(8);
        let fourth = cpu::reg(9);
        let stack_arg = |offset: u64| -> Win<u64> {
            if sp < self.stack_base || sp > STACK_TOP - offset - 8 {
                return Err(NOACCESS);
            }
            qword(sp + offset).map_err(|_| NOACCESS)
        };
        let files = &mut self.desktop.winfiles;
        match name {
            "CreateFileA" | "CreateFileW" => {
                let disposition = stack_arg(40)? as u32;
                let flags = stack_arg(48)? as u32;
                // FILE_ATTRIBUTE_NORMAL, SEQUENTIAL_SCAN, RANDOM_ACCESS.
                // No templates, inherited handles, devices or overlapped I/O.
                if fourth != 0 || flags & !0x1800_0080 != 0 || stack_arg(56)? != 0 {
                    return Err(NOT_SUPPORTED);
                }
                let path = guest_file_name(h, name.ends_with('W'))?;
                let (handle, status) =
                    files.open(&path, second as u32, third as u32, disposition)?;
                self.error = status;
                return Ok(handle);
            }
            "GetFileAttributesA" | "GetFileAttributesW" => {
                let path = guest_file_name(h, name.ends_with('W'))?;
                let k = files.lookup(&path)?;
                let node = files.nodes.get(&k).ok_or(NOT_FOUND)?;
                return Ok(if node.readonly { 1 } else { 0x20 });
            }
            "DeleteFileA" | "DeleteFileW" => {
                files.delete(&guest_file_name(h, name.ends_with('W'))?)?;
            }
            "GetFileType" => {
                files.get(h, 0)?;
                return Ok(1); // FILE_TYPE_DISK
            }
            "CloseHandle" => files.close(h)?,
            "FlushFileBuffers" => {
                // Writes already reach the only backing store synchronously.
                files.get(h, SHARE_WRITE)?;
            }
            "SetEndOfFile" => files.update(h, None, |_| Ok(()))?,
            "GetFileSize" => {
                let size = files.size(h)?;
                if second != 0 {
                    write_dword(second, 0)?;
                }
                return Ok(size);
            }
            "GetFileSizeEx" => {
                if second == 0 {
                    return Err(INVALID_PARAMETER);
                }
                nt::put64(second, files.size(h)?).map_err(|_| NOACCESS)?;
            }
            "SetFilePointer" => {
                let offset = if third == 0 {
                    second as i32 as i64
                } else {
                    let mut hi = [0; 4];
                    read(third, &mut hi).map_err(|_| NOACCESS)?;
                    ((i32::from_le_bytes(hi) as i64) << 32) | i64::from(second as u32)
                };
                let pos = files.seek(h, offset, fourth as u32, |pos| {
                    if third != 0 {
                        write_dword(third, (pos >> 32) as u32)?;
                    } else if pos > u64::from(u32::MAX) {
                        return Err(INVALID_PARAMETER);
                    }
                    Ok(())
                })?;
                if pos as u32 == u32::MAX {
                    self.error = 0;
                }
                return Ok(u64::from(pos as u32));
            }
            "SetFilePointerEx" => {
                files.seek(h, second as i64, fourth as u32, |pos| {
                    if third != 0 {
                        nt::put64(third, pos).map_err(|_| NOACCESS)?;
                    }
                    Ok(())
                })?;
            }
            "ReadFile" | "WriteFile" => {
                if stack_arg(40)? != 0 {
                    return Err(NOT_SUPPORTED);
                }
                write_dword(fourth, 0)?;
                let wanted = third as u32 as usize;
                let count = if name == "ReadFile" {
                    files.read_into(h, wanted, |data| {
                        nt::put(second, data).map_err(|_| NOACCESS)
                    })?
                } else {
                    files.update(h, Some(wanted), |data| {
                        read(second, data).map_err(|_| NOACCESS)
                    })?;
                    wanted
                };
                write_dword(fourth, count as u32)?;
            }
            _ => return Err(NOT_SUPPORTED),
        }
        Ok(1)
    }
}

// NT uses an explicit completion block and distinguishes a zero-length
// request from a nonempty read at EOF. Access checks, sharing, quotas and
// file positions are shared with Win32, including across mixed calls.
const STATUS_END_OF_FILE: u32 = 0xc000_0011;
const STATUS_INVALID_INFO_CLASS: u32 = 0xc000_0003;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const STATUS_ACCESS_VIOLATION: u32 = 0xc000_0005;
const STANDARD: u32 = 5;
const POSITION: u32 = 14;
const END_OF_FILE: u32 = 20;

fn nt_complete(iosb: u64, operation: impl FnOnce() -> nt::Nt<u64>) -> nt::Nt<()> {
    // No asynchronous producer can unmap the block between the probe
    // and the final write. Probe before consuming data or modifying files.
    nt::writable(iosb, 16)?;
    let (status, information) = match operation() {
        Ok(n) => (0, n),
        Err(e) if e == STATUS_END_OF_FILE || e == nt::from_win(DISK_FULL) => (e, 0),
        // Invalid arguments and failed buffer probes are not completions.
        Err(e) => return Err(e),
    };
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&status.to_le_bytes());
    bytes[8..].copy_from_slice(&information.to_le_bytes());
    nt::put(iosb, &bytes)?;
    if status == 0 { Ok(()) } else { Err(status) }
}

impl Files {
    fn nt_offset(&self, h: u64, writing: bool, offset: i64) -> Win<Option<u64>> {
        let handle = self.get(h, if writing { SHARE_WRITE } else { SHARE_READ })?;
        if writing && handle.append_only {
            return Ok(None); // update_at always appends on this handle
        }
        match offset {
            -2 => Ok(None),                          // FILE_USE_FILE_POINTER_POSITION
            -1 if writing => self.size(h).map(Some), // FILE_WRITE_TO_END_OF_FILE
            n if n >= 0 => Ok(Some(n as u64)),
            _ => Err(INVALID_PARAMETER),
        }
    }

    fn nt_transfer(
        &mut self,
        h: u64,
        writing: bool,
        data: u64,
        len: usize,
        offset: i64,
    ) -> nt::Nt<u64> {
        let at = self.nt_offset(h, writing, offset).map_err(nt::from_win)?;
        if writing {
            self.update_at(h, at, Some(len), |dst| {
                read(data, dst).map_err(|_| NOACCESS)
            })
            .map_err(nt::from_win)?;
            return Ok(len as u64);
        }
        let n = self
            .read_at(h, at, len, |src| nt::put(data, src).map_err(|_| NOACCESS))
            .map_err(nt::from_win)?;
        if n == 0 && len != 0 {
            return Err(STATUS_END_OF_FILE);
        }
        Ok(n as u64)
    }

    // The virtual disk contains immutable inputs and a writable scratch
    // area. Expose only its quota, never the host filesystem's identity.
    // FileStandardInformation uses the same 4 KiB allocation units.
    fn nt_volume(&self, h: u64, class: u32, data: u64, len: u32) -> nt::Nt<u64> {
        self.get(h, 0).map_err(nt::from_win)?;
        let mut bytes = [0u8; 32];
        let size = match class {
            3 | 7 => {
                // FileFsSizeInformation / FileFsFullSizeInformation
                let mut used = 0u64;
                let mut inputs = 0u64;
                for node in self.nodes.values() {
                    let units = (node.bytes.len() as u64).div_ceil(PAGE);
                    if node.readonly {
                        inputs += units;
                    } else {
                        used += units;
                    }
                }
                let scratch = MAX_INPUT_BYTES as u64 / PAGE;
                let total = scratch + inputs;
                let free = scratch.saturating_sub(used);
                bytes[..8].copy_from_slice(&total.to_le_bytes());
                bytes[8..16].copy_from_slice(&free.to_le_bytes());
                let tail = if class == 7 {
                    bytes[16..24].copy_from_slice(&free.to_le_bytes());
                    24
                } else {
                    16
                };
                bytes[tail..tail + 4].copy_from_slice(&((PAGE / 512) as u32).to_le_bytes());
                bytes[tail + 4..tail + 8].copy_from_slice(&512u32.to_le_bytes());
                tail + 8
            }
            4 => {
                // FileFsDeviceInformation
                bytes[..4].copy_from_slice(&0x24u32.to_le_bytes()); // FILE_DEVICE_VIRTUAL_DISK
                8
            }
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        if (len as usize) < size {
            return Err(STATUS_INFO_LENGTH_MISMATCH);
        }
        nt::put(data, &bytes[..size])?;
        Ok(size as u64)
    }

    fn nt_query(&self, h: u64, class: u32, data: u64, len: u32) -> nt::Nt<u64> {
        let handle = self.get(h, 0).map_err(nt::from_win)?;
        let mut bytes = [0; 24];
        let size = match class {
            STANDARD => {
                // FILE_STANDARD_INFORMATION requires no data access rights.
                let node = &self.nodes[&handle.key];
                let eof = node.bytes.len() as u64;
                let allocation = eof.next_multiple_of(PAGE);
                bytes[..8].copy_from_slice(&allocation.to_le_bytes());
                bytes[8..16].copy_from_slice(&eof.to_le_bytes());
                bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
                bytes[20] = u8::from(node.deleted);
                24
            }
            POSITION => {
                // FILE_APPEND_DATA alone is not FILE_WRITE_DATA.
                if handle.access == 0 || (handle.append_only && handle.access & SHARE_READ == 0) {
                    return Err(nt::from_win(DENIED));
                }
                bytes[..8].copy_from_slice(&handle.pos.get().to_le_bytes());
                8
            }
            _ => return Err(STATUS_INVALID_INFO_CLASS),
        };
        if len < size {
            return Err(STATUS_INFO_LENGTH_MISMATCH);
        }
        nt::put(data, &bytes[..size as usize])?;
        Ok(u64::from(size))
    }

    fn nt_set(&mut self, h: u64, class: u32, data: u64, len: u32) -> nt::Nt<u64> {
        if !matches!(class, POSITION | END_OF_FILE) {
            return Err(STATUS_INVALID_INFO_CLASS);
        }
        if len < 8 {
            return Err(STATUS_INFO_LENGTH_MISMATCH);
        }
        let position = qword(data).map_err(|_| STATUS_ACCESS_VIOLATION)?;
        if position > i64::MAX as u64 {
            return Err(nt::from_win(INVALID_PARAMETER));
        }
        if class == POSITION {
            self.seek(h, position as i64, 0, |_| Ok(()))
                .map_err(nt::from_win)?;
        } else {
            // This changes EOF independently of the current position.
            self.update_at(h, Some(position), None, |_| Ok(()))
                .map_err(nt::from_win)?;
        }
        Ok(0)
    }
}

impl Windows {
    pub(super) fn nt_file(&mut self, sp: u64, name: &str) -> nt::Nt<()> {
        let (h, b, c, d) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        let files = &mut self.desktop.winfiles;
        match name {
            "NtReadFile" | "NtWriteFile" => {
                // No event, APC, context or byte-range locking key.
                if b != 0 || c != 0 || d != 0 || nt::stack(sp, 72)? != 0 {
                    return Err(nt::from_win(NOT_SUPPORTED));
                }
                let iosb = nt::stack(sp, 40)?;
                let data = nt::stack(sp, 48)?;
                let len = nt::stack(sp, 56)? as u32 as usize;
                let address = nt::stack(sp, 64)?;
                let offset = if address == 0 {
                    -2
                } else {
                    qword(address).map_err(|_| STATUS_ACCESS_VIOLATION)? as i64
                };
                nt_complete(iosb, || {
                    files.nt_transfer(h, name == "NtWriteFile", data, len, offset)
                })
            }
            "NtQueryVolumeInformationFile" => {
                let class = nt::stack(sp, 40)? as u32;
                nt_complete(b, || files.nt_volume(h, class, c, d as u32))
            }
            "NtQueryInformationFile" | "NtSetInformationFile" => {
                let class = nt::stack(sp, 40)? as u32;
                nt_complete(b, || {
                    if name == "NtQueryInformationFile" {
                        files.nt_query(h, class, c, d as u32)
                    } else {
                        files.nt_set(h, class, c, d as u32)
                    }
                })
            }
            _ => Err(nt::from_win(NOT_SUPPORTED)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(files: &mut Files, h: u64, data: &[u8]) -> Win<()> {
        files.update(h, Some(data.len()), |dst| {
            dst.copy_from_slice(data);
            Ok(())
        })
    }

    fn take(files: &mut Files, h: u64, wanted: usize) -> Win<Vec<u8>> {
        let mut data = Vec::new();
        let len = files.read_into(h, wanted, |src| {
            data.extend_from_slice(src);
            Ok(())
        })?;
        assert_eq!(len, data.len());
        Ok(data)
    }

    #[test]
    fn virtual_volume_counts_pinned_inputs_and_pending_deletes() {
        cpu::reset();
        let out = PAGE;
        map(out, PAGE).unwrap();
        let mut f = Files::new(&[InputFile {
            name: "fixed",
            data: b"x",
        }]);
        let h = f.open("new", READ | WRITE, SHARE_DELETE, 1).unwrap().0;
        assert_eq!(f.nt_volume(h, 4, out, 8), Ok(8));
        assert_eq!(qword(out).unwrap(), 0x24);
        assert_eq!(f.nt_volume(h, 3, out, 24), Ok(24));
        let limit = MAX_INPUT_BYTES as u64 / PAGE;
        assert_eq!(qword(out).unwrap(), limit + 1);
        assert_eq!(qword(out + 8).unwrap(), limit);
        put(&mut f, h, &vec![3; PAGE as usize + 1]).unwrap();
        f.delete("new").unwrap();
        assert_eq!(f.nt_volume(h, 7, out, 32), Ok(32));
        assert_eq!(qword(out + 8).unwrap(), limit - 2);
        assert_eq!(qword(out + 16).unwrap(), limit - 2);
        assert_eq!(qword(out + 24).unwrap(), (512u64 << 32) | 8);
        assert_eq!(f.nt_volume(h, 3, out, 20), Err(STATUS_INFO_LENGTH_MISMATCH));
        assert_eq!(f.nt_volume(h, 1, out, 32), Err(STATUS_INVALID_INFO_CLASS));
        assert_eq!(
            f.nt_volume(h, 4, out + PAGE - 2, 8),
            Err(STATUS_ACCESS_VIOLATION)
        );
        f.close(h).unwrap();
        assert_eq!(f.nt_volume(h, 3, out, 24), Err(nt::from_win(BAD_HANDLE)));
        let fixed = f.open("fixed", READ, 0, 3).unwrap().0;
        assert_eq!(f.nt_volume(fixed, 3, out, 24), Ok(24));
        assert_eq!(qword(out + 8).unwrap(), limit);
    }

    #[test]
    fn duplicate_preserves_cursor_and_streams_obey_sharing() {
        let mut f = Files::new(&[InputFile {
            name: "abc",
            data: b"ABC",
        }]);
        let h = f.open("abc", READ, 0, 3).unwrap().0;
        assert_eq!(f.open_stream("ABC"), Err(SHARING_VIOLATION));
        let d = f.duplicate(h, 0, 2, true).unwrap();
        assert_eq!(take(&mut f, d, 1).unwrap(), b"A");
        assert_eq!(take(&mut f, h, 1).unwrap(), b"B");
        assert_eq!(f.duplicate(h, WRITE, 1, true), Err(DENIED));
        assert!(!f.is_open(h));
        f.close(d).unwrap();
        let original = f.open("abc", READ, SHARE_READ, 3).unwrap().0;
        let reduced = f.duplicate(original, 0, 1, true).unwrap();
        assert_eq!(take(&mut f, reduced, 1), Err(DENIED));
        assert_eq!(f.open("abc", READ, 0, 3), Err(SHARING_VIOLATION));
        f.close(reduced).unwrap();
        let stream = f.open_stream("ABC").unwrap();
        assert_eq!(f.stream_bytes(&stream).unwrap(), b"ABC");
        assert_eq!(f.open("abc", READ, 0, 3), Err(SHARING_VIOLATION));
        f.close_stream(&stream).unwrap();
        let h = f
            .open("new.dat", READ | WRITE, SHARE_READ | SHARE_DELETE, 1)
            .unwrap()
            .0;
        let s = f.open_stream("new.dat").unwrap();
        put(&mut f, h, b"changed").unwrap();
        assert_eq!(f.stream_bytes(&s).unwrap(), b"changed");
        assert_eq!(f.delete("new.dat"), Err(SHARING_VIOLATION));
        f.close_stream(&s).unwrap();
        f.delete("new.dat").unwrap();
        f.close(h).unwrap();
    }

    #[test]
    fn selected_inputs_are_immutable_and_names_are_confined() {
        let mut files = Files::new(&[InputFile {
            name: "春.txt",
            data: b"a\0b",
        }]);
        for name in [
            "", "-", "..", ".x", "x/y", "x\\y", "c:x", "nul", "COM1.txt", "LPT²", "X.", "x?", "x ",
        ] {
            assert_eq!(files.open(name, WRITE, 0, 1), Err(INVALID_NAME), "{name}");
        }
        for mode in [2, 3, 4, 5] {
            assert_eq!(files.open("春.TXT", WRITE, 0, mode), Err(DENIED));
        }
        assert_eq!(files.delete("春.txt"), Err(DENIED));
        let (h, _) = files.open("春.TXT", READ, 0, 3).unwrap();
        assert_eq!(put(&mut files, h, b"x"), Err(DENIED));
        assert_eq!(take(&mut files, h, usize::MAX).unwrap(), b"a\0b");
        assert!(take(&mut files, h, 5).unwrap().is_empty());
        files.close(h).unwrap();
        let mut ambiguous = Files::new(&[
            InputFile {
                name: "A",
                data: b"one",
            },
            InputFile {
                name: "a",
                data: b"two",
            },
        ]);
        assert_eq!(ambiguous.open("A", READ, 0, 3), Err(DENIED));
        assert_eq!(ambiguous.open("a", WRITE, 0, 2), Err(DENIED));
    }

    #[test]
    fn sharing_delete_pending_and_stale_handles() {
        let mut f = Files::new(&[]);
        let (w, _) = f.open("x", WRITE, SHARE_READ | SHARE_DELETE, 1).unwrap();
        assert_eq!(f.open("X", READ, 7, 1), Err(FILE_EXISTS));
        assert_eq!(f.open("x", READ, SHARE_READ, 3), Err(SHARING_VIOLATION));
        assert_eq!(f.open("x", WRITE, 7, 2), Err(SHARING_VIOLATION));
        let (r, _) = f.open("x", READ, SHARE_WRITE | SHARE_READ, 3).unwrap();
        assert_eq!(f.delete("x"), Err(SHARING_VIOLATION));
        f.close(r).unwrap();
        let (r, status) = f.open("x", READ, 7, 4).unwrap();
        assert_eq!(status, ALREADY_EXISTS);
        f.delete("X").unwrap();
        assert_eq!(f.open("x", READ, 7, 3), Err(DENIED));
        put(&mut f, w, b"test").unwrap();
        f.close(w).unwrap();
        assert_eq!(take(&mut f, r, 6).unwrap(), b"test");
        f.close(r).unwrap();
        assert_eq!(f.open("x", READ, 7, 3), Err(NOT_FOUND));
        let (fresh, status) = f.open("x", WRITE, 0, 4).unwrap();
        assert_eq!(status, 0);
        assert!(is_file_handle(fresh));
        assert_ne!(w, fresh);
        assert_eq!(f.close(w), Err(BAD_HANDLE));
        assert_eq!(f.size(fresh), Ok(0));
    }

    #[test]
    fn seek_write_truncate_extend_and_append() {
        let mut f = Files::new(&[]);
        let (h, _) = f.open("a", WRITE | READ, 7, 2).unwrap();
        put(&mut f, h, b"xyz").unwrap();
        assert_eq!(f.seek(h, 2, 2, |_| Ok(())), Ok(5));
        put(&mut f, h, b"").unwrap();
        assert_eq!(f.size(h), Ok(3));
        put(&mut f, h, b"!").unwrap();
        assert_eq!(f.seek(h, -7, 1, |_| Ok(())), Err(NEGATIVE_SEEK));
        assert_eq!(f.seek(h, -6, 1, |_| Ok(())), Ok(0));
        assert_eq!(take(&mut f, h, 7).unwrap(), b"xyz\0\0!");
        f.seek(h, 1, 0, |_| Ok(())).unwrap();
        f.update(h, None, |_| Ok(())).unwrap();
        f.seek(h, 2, 0, |_| Ok(())).unwrap();
        f.update(h, None, |_| Ok(())).unwrap();
        let (append, _) = f.open("a", APPEND_DATA, 7, 3).unwrap();
        put(&mut f, append, b"2").unwrap();
        f.seek(h, 0, 0, |_| Ok(())).unwrap();
        assert_eq!(take(&mut f, h, 9).unwrap(), [b'x', 0, b'2']);
        assert_eq!(Files::new(&[]).open("a", READ, 0, 3), Err(NOT_FOUND));
    }

    #[test]
    fn file_count_open_count_and_byte_limits_are_independent() {
        let mut f = Files::new(&[]);
        for i in 0..MAX_FILES {
            let name = format!("test-{i}");
            let (h, _) = f.open(&name, WRITE, 7, 1).unwrap();
            if i < MAX_INPUT_BYTES / MAX_FILE_BYTES {
                f.seek(h, MAX_FILE_BYTES as i64, 0, |_| Ok(())).unwrap();
                f.update(h, None, |_| Ok(())).unwrap();
                assert_eq!(put(&mut f, h, b"x"), Err(DISK_FULL));
            } else {
                assert_eq!(put(&mut f, h, b"x"), Err(DISK_FULL));
                assert_eq!(f.size(h), Ok(0));
            }
            f.close(h).unwrap();
        }
        assert_eq!(f.open("extra", WRITE, 0, 1), Err(DISK_FULL));
        f.delete("test-0").unwrap();
        let (h, _) = f.open("extra", WRITE, 7, 1).unwrap();
        put(&mut f, h, b"x").unwrap();
        for _ in 1..MAX_FILES * 2 {
            f.open("extra", READ, 7, 3).unwrap();
        }
        assert_eq!(f.open("extra", WRITE, 7, 2), Err(TOO_MANY_OPEN));
        assert_eq!(f.size(h), Ok(1));
    }

    #[test]
    fn failed_transfers_and_overflows_do_not_move_cursors_or_grow_files() {
        let mut f = Files::new(&[]);
        let (h, _) = f.open("a", WRITE | READ, 0, 1).unwrap();
        put(&mut f, h, b"ok").unwrap();
        f.seek(h, 0, 0, |_| Ok(())).unwrap();
        assert_eq!(f.read_into(h, 2, |_| Err(NOACCESS)), Err(NOACCESS));
        assert_eq!(f.update(h, Some(3), |_| Err(NOACCESS)), Err(NOACCESS));
        assert_eq!(f.seek(h, 5, 0, |_| Err(NOACCESS)), Err(NOACCESS));
        assert_eq!(take(&mut f, h, 9).unwrap(), b"ok");
        assert_eq!(
            f.update(h, Some(usize::MAX), |_| unreachable!()),
            Err(DISK_FULL)
        );
        f.seek(h, i64::MAX, 0, |_| Ok(())).unwrap();
        assert_eq!(f.seek(h, 1, 1, |_| Ok(())), Err(INVALID_PARAMETER));
        assert_eq!(f.update(h, None, |_| Ok(())), Err(DISK_FULL));
        f.seek(h, 10, 0, |_| Ok(())).unwrap();
        f.remaining = 7;
        assert_eq!(f.update(h, None, |_| Ok(())), Err(NOT_ENOUGH_QUOTA));
        assert_eq!(f.size(h), Ok(2));
    }

    #[test]
    fn nt_offsets_are_shared_with_win32_but_only_committed_on_success() {
        let mut f = Files::new(&[]);
        let (h, _) = f.open("file", READ | WRITE, 7, 1).unwrap();
        assert!(f.is_open(h));
        put(&mut f, h, b"abcd").unwrap();
        assert_eq!(f.nt_offset(h, false, -2), Ok(None));
        assert_eq!(f.nt_offset(h, true, -1), Ok(Some(4)));
        assert_eq!(f.nt_offset(h, false, -1), Err(INVALID_PARAMETER));
        assert_eq!(f.nt_offset(h, true, -3), Err(INVALID_PARAMETER));
        assert_eq!(f.read_at(h, Some(0), 1, |_| Err(NOACCESS)), Err(NOACCESS));
        assert_eq!(
            f.update_at(h, Some(7), Some(2), |_| Err(NOACCESS)),
            Err(NOACCESS)
        );
        assert_eq!(f.seek(h, 0, 1, |_| Ok(())), Ok(4));
        assert_eq!(f.size(h), Ok(4));
        f.update_at(h, Some(1), Some(1), |dst| {
            dst[0] = b'!';
            Ok(())
        })
        .unwrap();
        assert_eq!(take(&mut f, h, 8).unwrap(), b"cd");
        let (append, _) = f.open("file", APPEND_DATA, 7, 3).unwrap();
        assert_eq!(f.nt_offset(append, true, 1), Ok(None));
        assert_eq!(f.nt_offset(append, false, 1), Err(DENIED));
        assert_eq!(f.update_at(append, Some(0), None, |_| Ok(())), Err(DENIED));
        f.seek(h, 0, 0, |_| Ok(())).unwrap();
        assert_eq!(take(&mut f, h, 8).unwrap(), b"a!cd");
        f.close(h).unwrap();
        assert!(!f.is_open(h));
        assert_eq!(f.nt_offset(h, false, 0), Err(BAD_HANDLE));
    }

    #[test]
    fn nt_completions_report_short_reads_eof_and_zero_length() {
        cpu::reset();
        let iosb = 0x50000;
        let dst = iosb + 64;
        map(iosb, PAGE).unwrap();
        let mut f = Files::new(&[InputFile {
            name: "data",
            data: b"abcd",
        }]);
        let (h, _) = f.open("data", READ, 7, 3).unwrap();
        nt_complete(iosb, || f.nt_transfer(h, false, dst, 10, 2)).unwrap();
        assert_eq!(qword(iosb).unwrap(), 0);
        assert_eq!(qword(iosb + 8).unwrap(), 2);
        assert_eq!(qword(dst).unwrap(), 0x6463);
        assert_eq!(f.seek(h, 0, 1, |_| Ok(())), Ok(4));
        assert_eq!(
            nt_complete(iosb, || f.nt_transfer(h, false, dst, 1, -2)),
            Err(STATUS_END_OF_FILE)
        );
        assert_eq!(qword(iosb).unwrap(), u64::from(STATUS_END_OF_FILE));
        assert_eq!(qword(iosb + 8).unwrap(), 0);
        nt_complete(iosb, || f.nt_transfer(h, false, dst, 0, -2)).unwrap();
        assert_eq!(qword(iosb).unwrap(), 0);
        assert_eq!(qword(iosb + 8).unwrap(), 0);
        assert_eq!(
            nt_complete(iosb, || f.nt_transfer(h, true, dst, 1, 0)),
            Err(nt::from_win(DENIED))
        );
    }

    #[test]
    fn nt_invalid_outputs_do_not_modify_file_cursor_or_partial_pages() {
        cpu::reset();
        let iosb = 0x50000;
        let boundary = iosb + PAGE;
        map(iosb, PAGE).unwrap();
        nt::put64(boundary - 8, u64::MAX).unwrap();
        nt::put64(iosb, 0x1234).unwrap();
        let mut f = Files::new(&[]);
        let (h, _) = f.open("file", READ | WRITE, 7, 1).unwrap();
        put(&mut f, h, b"xyz").unwrap();
        assert_eq!(
            nt_complete(boundary - 8, || f.nt_transfer(h, true, iosb, 3, 0)),
            Err(STATUS_ACCESS_VIOLATION)
        );
        assert_eq!(
            nt_complete(iosb, || f.nt_transfer(h, false, boundary - 1, 3, 0)),
            Err(STATUS_ACCESS_VIOLATION)
        );
        assert_eq!(
            nt_complete(iosb, || f.nt_transfer(h, true, boundary - 1, 3, 4)),
            Err(STATUS_ACCESS_VIOLATION)
        );
        assert_eq!(
            nt_complete(iosb, || f.nt_transfer(h, false, iosb, 4, -1)),
            Err(nt::from_win(INVALID_PARAMETER))
        );
        assert_eq!(qword(iosb).unwrap(), 0x1234);
        assert_eq!(qword(boundary - 8).unwrap(), u64::MAX);
        assert_eq!(f.seek(h, 0, 1, |_| Ok(())), Ok(3));
        f.seek(h, 0, 0, |_| Ok(())).unwrap();
        assert_eq!(take(&mut f, h, 8).unwrap(), b"xyz");
    }

    #[test]
    fn nt_information_classes_preserve_independent_position_and_eof() {
        cpu::reset();
        let iosb = 0x50000;
        let info = iosb + 64;
        map(iosb, PAGE).unwrap();
        let mut f = Files::new(&[]);
        let (h, _) = f.open("file", READ | WRITE, 7, 1).unwrap();
        nt::put(info, b"data").unwrap();
        nt_complete(iosb, || f.nt_transfer(h, true, info, 4, -1)).unwrap();
        assert_eq!(qword(iosb + 8).unwrap(), 4);
        nt::put64(info, 1).unwrap();
        assert_eq!(
            f.nt_set(h, POSITION, info, 7),
            Err(STATUS_INFO_LENGTH_MISMATCH)
        );
        nt_complete(iosb, || f.nt_set(h, POSITION, info, 8)).unwrap();
        nt::put64(info, 6).unwrap();
        nt_complete(iosb, || f.nt_set(h, END_OF_FILE, info, 8)).unwrap();
        assert_eq!(f.size(h), Ok(6));
        nt_complete(iosb, || f.nt_query(h, POSITION, info, 8)).unwrap();
        assert_eq!(qword(info).unwrap(), 1);
        assert_eq!(qword(iosb + 8).unwrap(), 8);
        assert_eq!(take(&mut f, h, 8).unwrap(), b"ata\0\0");
        f.delete("file").unwrap();
        assert_eq!(
            f.nt_query(h, STANDARD, info, 23),
            Err(STATUS_INFO_LENGTH_MISMATCH)
        );
        assert_eq!(f.nt_query(h, 0, info, 24), Err(STATUS_INVALID_INFO_CLASS));
        nt_complete(iosb, || f.nt_query(h, STANDARD, info, 24)).unwrap();
        assert_eq!(qword(iosb + 8).unwrap(), 24);
        assert_eq!(qword(info).unwrap(), PAGE);
        assert_eq!(qword(info + 8).unwrap(), 6);
        assert_eq!(qword(info + 16).unwrap(), (1 << 32) | 1);
        nt::put64(info, u64::MAX).unwrap();
        assert_eq!(
            f.nt_set(h, END_OF_FILE, info, 8),
            Err(nt::from_win(INVALID_PARAMETER))
        );
        assert_eq!(f.size(h), Ok(6));
    }
}
