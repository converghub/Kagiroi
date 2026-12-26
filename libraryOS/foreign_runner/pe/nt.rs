//! User-mode NT entry points. Module-specific exports live below the
//! callback return slot. No syscall or handle is forwarded to the host.
use super::*;

pub(super) const NTDLL: u64 = CALLS + 128 * 65536;
pub(super) const ADVAPI: u64 = NTDLL + 65536;
pub(super) const SYNCH: u64 = ADVAPI + 65536;
pub(super) const BASE: u64 = CALLS + 0x3000;
const REG: u64 = BASE + 0x800;
pub(super) type Nt<T> = std::result::Result<T, u32>;
const BAD_PTR: u32 = 0xc0000005;
const BAD_HANDLE: u32 = 0xc0000008;
const BAD_ARG: u32 = 0xc000000d;
const BAD_CLASS: u32 = 0xc0000003;
const LENGTH: u32 = 0xc0000004;
const UNSUPPORTED: u32 = 0xc00000bb;
const NO_MEMORY: u32 = 0xc0000017;
const CURRENT_PROCESS: u64 = u64::MAX;
const CURRENT_THREAD: u64 = u64::MAX - 1;
const FUNCTIONS: &[&str] = &[
    "NtClose",
    "NtQueryInformationProcess",
    "NtQuerySystemInformation",
    "NtQueryObject",
    "NtWaitForSingleObject",
    "NtSetEvent",
    "NtResetEvent",
    "NtReleaseSemaphore",
    "RtlInitUnicodeString",
    "RtlFreeUnicodeString",
    "RtlFormatCurrentUserKeyPath",
    "RtlGetLastNtStatus",
    "RtlNtStatusToDosError",
    "RtlGetLastWin32Error",
    "RtlSetLastWin32Error",
    "RtlGetProcessHeap",
    "RtlAllocateHeap",
    "RtlFreeHeap",
    "RtlReAllocateHeap",
    "RtlSizeHeap",
];
const SYNCH_NAMES: &[&str] = &["WaitOnAddress", "WakeByAddressAll", "WakeByAddressSingle"];
fn names() -> impl Iterator<Item = &'static str> {
    FUNCTIONS
        .iter()
        .chain(winmem::NT_NAMES)
        .chain(winfile::NT_NAMES)
        .chain(registry::NT_NAMES)
        .copied()
}

pub(super) fn resolve(dll: u64, name: &str) -> Result<u64> {
    if dll == SYNCH && SYNCH_NAMES.contains(&name) {
        return api_address(name);
    }
    let slot = match dll {
        NTDLL => names()
            .position(|n| n == name)
            .map(|i| BASE + i as u64 * 16),
        ADVAPI => registry::WIN_NAMES
            .iter()
            .position(|&n| n == name)
            .map(|i| REG + i as u64 * 16),
        _ => None,
    };
    slot.filter(|&n| n < crt_calls::RETURN)
        .ok_or_else(|| format!("unsupported Windows API {name}"))
}

pub(super) fn stack(sp: u64, offset: u64) -> Nt<u64> {
    qword(sp.checked_add(offset).ok_or(BAD_PTR)?).map_err(|_| BAD_PTR)
}

// The memory adapter can partially write a buffer spanning two regions.
// All regions are page aligned and have uniform access. Touch one byte of
// each page without changing it, before writing an output or acquiring state.
pub(super) fn writable(addr: u64, len: u64) -> Nt<()> {
    if len == 0 {
        return Ok(());
    }
    region(addr, len).map_err(|_| BAD_PTR)?;
    if len > MAX_FILE_BYTES as u64 {
        return Err(BAD_ARG);
    }
    let mut at = addr;
    while at < addr + len {
        let mut byte = [0];
        if !cpu::read(at, &mut byte) || !cpu::write(at, &byte) {
            return Err(BAD_PTR);
        }
        at = (at & !(PAGE - 1)) + PAGE;
    }
    Ok(())
}

pub(super) fn put(addr: u64, data: &[u8]) -> Nt<()> {
    writable(addr, data.len() as u64)?;
    write(addr, data).map_err(|_| BAD_PTR)
}
pub(super) fn put64(addr: u64, word: u64) -> Nt<()> {
    put(addr, &word.to_le_bytes())
}

pub(super) fn unicode_string(addr: u64, limit_bytes: u64) -> Nt<String> {
    let header = qword(addr).map_err(|_| BAD_PTR)?;
    let len = header & 0xffff;
    let cap = (header >> 16) & 0xffff;
    if len > cap || len > limit_bytes || len % 2 != 0 {
        return Err(BAD_ARG);
    }
    if len == 0 {
        return Ok(String::new());
    }
    let buffer = stack(addr, 8)?;
    let mut bytes = vec![0; len as usize];
    read(buffer, &mut bytes).map_err(|_| BAD_PTR)?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|w| u16::from_le_bytes([w[0], w[1]]))
        .collect();
    String::from_utf16(&units).map_err(|_| BAD_ARG)
}

fn descriptor(buffer: u64, bytes: u16) -> [u8; 16] {
    let mut info = [0; 16];
    info[..2].copy_from_slice(&bytes.to_le_bytes());
    if buffer != 0 {
        info[2..4].copy_from_slice(&(bytes + 2).to_le_bytes());
    }
    info[8..].copy_from_slice(&buffer.to_le_bytes());
    info
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

const ERRORS: &[(u32, u32)] = &[
    (0, 0),
    (2, 0xc0000034),
    (3, 0xc000003a),
    (5, 0xc0000022),
    (6, BAD_HANDLE),
    (8, NO_MEMORY),
    (24, LENGTH),
    (32, 0xc0000043),
    (38, 0xc0000011),
    (50, UNSUPPORTED),
    (80, 0xc0000035),
    (87, BAD_ARG),
    (112, 0xc000007f),
    (122, 0xc0000023),
    (123, 0xc0000033),
    (124, BAD_CLASS),
    (234, 0x80000005),
    (288, 0xc0000046),
    (298, 0xc0000047),
    (487, 0xc0000018),
    (998, BAD_PTR),
    (1018, 0xc000017c),
    (1020, 0xc0000121),
    (1816, 0xc0000044),
];
pub(super) fn from_win(code: u32) -> u32 {
    ERRORS
        .iter()
        .find(|&&(win, _)| win == code)
        .map_or(0xc0000001, |&(_, nt)| nt)
}
fn dos_error(status: u32) -> u32 {
    ERRORS
        .iter()
        .find(|&&(_, nt)| nt == status)
        .map_or(317, |&(win, _)| win)
}

fn report(buf: u64, len: u32, used: u64, data: &[u8]) -> Nt<()> {
    if used != 0 {
        put(used, &(data.len() as u32).to_le_bytes())?;
    }
    if (len as usize) < data.len() {
        return Err(LENGTH);
    }
    put(buf, data)
}

impl Windows {
    fn object_type(&self, h: u64) -> Nt<&'static str> {
        match h {
            CURRENT_PROCESS => Ok("Process"),
            CURRENT_THREAD => Ok("Thread"),
            h if self.desktop.winfiles.is_open(h) => Ok("File"),
            h if self.desktop.registry.is_open(h) => Ok("Key"),
            h => self.desktop.objects.kind_name(h).ok_or(BAD_HANDLE),
        }
    }
    fn native_query(&self, sp: u64, name: &str) -> Nt<()> {
        let (a, b, c, d) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        if name == "NtQuerySystemInformation" {
            if a as u32 != 0 {
                return Err(BAD_CLASS);
            }
            let mut data = [0u8; 64];
            let pages = cpu::memory_budget().0 as u32 / PAGE as u32;
            data[8..12].copy_from_slice(&(PAGE as u32).to_le_bytes());
            data[12..16].copy_from_slice(&pages.to_le_bytes());
            data[20..24].copy_from_slice(&(pages - 1).to_le_bytes());
            data[24..28].copy_from_slice(&(winmem::ALIGN as u32).to_le_bytes());
            data[32..40].copy_from_slice(&winmem::ALIGN.to_le_bytes());
            data[40..48].copy_from_slice(&(CALLS - 1).to_le_bytes());
            data[48] = 1;
            data[56] = 1;
            return report(b, c as u32, d, &data);
        }
        let used = stack(sp, 40)?;
        if name == "NtQueryObject" {
            let kind = self.object_type(a)?;
            if b as u32 != 2 {
                return Err(BAD_CLASS);
            }
            let text = wide(kind);
            let mut data = vec![0; 104];
            data[..16].copy_from_slice(&descriptor(
                c.checked_add(104).ok_or(BAD_PTR)?,
                (text.len() - 2) as u16,
            ));
            data.extend(text);
            return report(c, d as u32, used, &data);
        }
        if a != CURRENT_PROCESS {
            return Err(BAD_HANDLE);
        }
        match b as u32 {
            0 => {
                let mut data = [0u8; 48];
                data[..4].copy_from_slice(&259u32.to_le_bytes()); // STILL_ACTIVE
                data[8..16].copy_from_slice(&(self.desktop.teb + 2 * PAGE).to_le_bytes());
                data[16] = 1;
                data[24] = 8;
                data[32] = 1;
                report(c, d as u32, used, &data)
            }
            26 => report(c, d as u32, used, &[0; 8]), // no WOW64 PEB
            _ => Err(BAD_CLASS),
        }
    }
    fn nt_operation(&mut self, sp: u64, name: &str) -> Nt<()> {
        let (a, b, c) = (cpu::reg(1), cpu::reg(2), cpu::reg(8));
        match name {
            n if winmem::NT_NAMES.contains(&n) => self.desktop.space.native(sp, n),
            n if winfile::NT_NAMES.contains(&n) => self.nt_file(sp, n),
            "NtClose" => if winfile::is_file_handle(a) {
                self.desktop.winfiles.close(a)
            } else if registry::is_key(a) {
                self.desktop.registry.close(a)
            } else {
                self.desktop.objects.close(a)
            }
            .map_err(from_win),
            "NtQueryInformationProcess" | "NtQuerySystemInformation" | "NtQueryObject" => {
                self.native_query(sp, name)
            }
            "NtSetEvent" | "NtResetEvent" => self
                .desktop
                .objects
                .native_event(a, name == "NtSetEvent", b)
                .map_err(from_win),
            "NtReleaseSemaphore" => self
                .desktop
                .objects
                .release_semaphore(a, b as i32, |old| {
                    if c != 0 {
                        put(c, &old.to_le_bytes()).map_err(|_| 998u32)?;
                    }
                    Ok(())
                })
                .map_err(from_win),
            "NtWaitForSingleObject" => {
                let poll = c != 0 && qword(c).map_err(|_| BAD_PTR)? == 0;
                let result = self
                    .desktop
                    .objects
                    .wait(&[a], false, u32::from(!poll))
                    .map_err(from_win)?;
                if result == 258 { Err(0x102) } else { Ok(()) }
            }
            "RtlFormatCurrentUserKeyPath" => {
                writable(a, 16)?;
                let bytes = wide(registry::NT_ROOT);
                if !self
                    .desktop
                    .space
                    .commit_heap(self.desktop.heap_base + PAGE)
                {
                    return Err(NO_MEMORY);
                }
                let addr = self
                    .desktop
                    .heap
                    .alloc(bytes.len() as u64, 16)
                    .ok_or(NO_MEMORY)?;
                self.desktop.unicode_owned.insert(addr);
                put(addr, &bytes)?;
                put(a, &descriptor(addr, (bytes.len() - 2) as u16))
            }
            _ => Err(UNSUPPORTED),
        }
    }

    pub(super) fn native_call(&mut self, sp: u64, pc: u64) -> Result<Action> {
        check(pc.is_multiple_of(16), "unaligned NT call")?;
        let name = if pc >= REG {
            registry::WIN_NAMES.get(((pc - REG) / 16) as usize).copied()
        } else {
            names().nth(((pc - BASE) / 16) as usize)
        }
        .ok_or("unassigned NT slot")?;
        if pc >= REG || registry::NT_NAMES.contains(&name) {
            return self.registry_call(sp, name);
        }
        let (a, b) = (cpu::reg(1), cpu::reg(2));
        let result = match name {
            "RtlGetLastWin32Error" => self.error as u64,
            "RtlSetLastWin32Error" => {
                self.error = a as u32;
                0
            }
            "RtlGetLastNtStatus" => qword(self.desktop.teb + 0x1250)? as u32 as u64,
            "RtlNtStatusToDosError" => {
                write(self.desktop.teb + 0x1250, &(a as u32).to_le_bytes())?;
                dos_error(a as u32) as u64
            }
            "RtlInitUnicodeString" => {
                check(writable(a, 16).is_ok(), "invalid NT string descriptor")?;
                let mut n = 0u16;
                if b != 0 {
                    region(b, 2)?;
                    while n < 65532 {
                        let mut unit = [0; 2];
                        read(b + n as u64, &mut unit)?;
                        if unit == [0; 2] {
                            break;
                        }
                        n += 2;
                    }
                    self.runtime.charge(n as u64)?;
                }
                write(a, &descriptor(b, n))?;
                0
            }
            "RtlFreeUnicodeString" => {
                check(writable(a, 16).is_ok(), "invalid NT string descriptor")?;
                let buf = qword(a.checked_add(8).ok_or(LAYOUT)?)?;
                if buf != 0 {
                    check(
                        self.desktop.unicode_owned.remove(&buf),
                        "unowned NT unicode string",
                    )?;
                    self.desktop.heap.free(buf)?;
                    write(a, &[0; 16])?;
                }
                0
            }
            "RtlGetProcessHeap" | "RtlAllocateHeap" | "RtlFreeHeap" | "RtlReAllocateHeap"
            | "RtlSizeHeap" => {
                let win = match name {
                    "RtlGetProcessHeap" => "GetProcessHeap",
                    "RtlAllocateHeap" => "HeapAlloc",
                    "RtlFreeHeap" => "HeapFree",
                    "RtlReAllocateHeap" => "HeapReAlloc",
                    _ => "HeapSize",
                };
                return self.desktop_call(sp, process::Api::Process, win);
            }
            _ => self.nt_operation(sp, name).err().unwrap_or(0) as u64,
        };
        check(
            self.desktop.space.consistent(),
            "PE memory adapter lost a private mapping",
        )?;
        self.complete(sp, result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builtins_do_not_leak_between_export_tables() {
        let mut slots = BTreeSet::new();
        for (dll, exports) in [
            (NTDLL, names().collect::<Vec<_>>()),
            (ADVAPI, registry::WIN_NAMES.to_vec()),
        ] {
            for n in exports {
                let slot = resolve(dll, n).unwrap();
                assert!(slots.insert(slot), "{n}");
                assert_eq!(slot >= REG, dll == ADVAPI);
                assert!(api_address(n).is_err());
                assert!(resolve(SYNCH, n).is_err());
                assert!(resolve(if dll == NTDLL { ADVAPI } else { NTDLL }, n).is_err());
            }
        }
        for name in SYNCH_NAMES {
            assert_eq!(resolve(SYNCH, name).unwrap(), api_address(name).unwrap());
        }
        for name in [
            "ntdll.dll",
            "advapi32.dll",
            "api-ms-win-core-synch-l1-2-0.dll",
        ] {
            assert!(link::external(name).is_err());
        }
    }
    #[test]
    fn outputs_do_not_change_a_prefix_on_cross_page_failure() {
        cpu::reset();
        map(PAGE, PAGE).unwrap();
        store(PAGE * 2 - 8, 0x5500000000000000).unwrap();
        assert_eq!(put64(PAGE * 2 - 1, 0), Err(BAD_PTR));
        assert_eq!(qword(PAGE * 2 - 8).unwrap(), 0x5500000000000000);
        assert_eq!(writable(u64::MAX, 2), Err(BAD_PTR));
    }
    #[test]
    fn counted_strings_use_byte_lengths_and_validate_the_buffer() {
        cpu::reset();
        map(PAGE, PAGE).unwrap();
        put(PAGE + 100, &wide("春日")).unwrap();
        put(PAGE, &descriptor(PAGE + 100, 2)).unwrap();
        assert_eq!(unicode_string(PAGE, 128).unwrap(), "春");
        assert_eq!(unicode_string(PAGE, 1), Err(BAD_ARG));
        put(PAGE, &descriptor(PAGE + 100, 3)).unwrap();
        assert_eq!(unicode_string(PAGE, 128), Err(BAD_ARG));
    }
}
