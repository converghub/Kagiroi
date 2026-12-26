//! Desktop Win64 process state. All addresses, handles, CPU counts and
//! memory statistics come from this one interpreter session.
use super::*;
use std::time::Instant;

const NAMES: &[&str] = &[
    "WaitOnAddress",
    "WakeByAddressSingle",
    "WakeByAddressAll",
    "GetCurrentProcess",
    "GetCurrentThread",
    "GetProcessId",
    "GetThreadId",
    "GetProcessHeap",
    "HeapAlloc",
    "HeapSize",
    "HeapReAlloc",
    "HeapFree",
    "GetSystemInfo",
    "GetNativeSystemInfo",
    "GlobalMemoryStatusEx",
    "GetTickCount",
    "GetTickCount64",
    "QueryPerformanceCounter",
    "QueryPerformanceFrequency",
];

#[derive(Clone, Copy)]
pub(super) enum Api {
    Object,
    File,
    Memory,
    Process,
}

pub(super) fn apis() -> impl Iterator<Item = (&'static str, super::Api)> {
    [
        (Api::Object, objects::NAMES),
        (Api::File, winfile::NAMES),
        (Api::Memory, winmem::NAMES),
        (Api::Process, NAMES),
    ]
    .into_iter()
    .flat_map(|(group, names)| {
        names
            .iter()
            .map(move |&name| (name, super::Api::Desktop(group, name)))
    })
}

pub(super) struct Desktop {
    pub(super) teb: u64,
    pub(super) objects: objects::Table,
    pub(super) registry: registry::Registry,
    pub(super) unicode_owned: BTreeSet<u64>,
    pub(super) winfiles: winfile::Files,
    pub(super) space: winmem::Space,
    started: Instant,
    pub(super) heap_base: u64,
    pub(super) heap: crt_heap::Heap,
    requested: BTreeMap<u64, u64>,
}

fn shared_data() -> Result<()> {
    // Static subset of KUSER_SHARED_DATA. There is no live shared time
    // page yet. Timer APIs below use a monotonic process-local epoch.
    let mut bytes = [0u8; PAGE as usize];
    bytes[0x2c..0x2e].copy_from_slice(&0x8664u16.to_le_bytes());
    bytes[0x2e..0x30].copy_from_slice(&0x8664u16.to_le_bytes());
    for (i, w) in r"C:\Windows".encode_utf16().enumerate() {
        bytes[0x30 + 2 * i..0x32 + 2 * i].copy_from_slice(&w.to_le_bytes());
    }
    bytes[0x264] = 1; // NtProductWinNt
    bytes[0x268] = 1;
    bytes[0x26a] = 9; // PROCESSOR_ARCHITECTURE_AMD64
    bytes[0x26c] = 10;
    map(winmem::SHARED, PAGE)?;
    write(winmem::SHARED, &bytes)?;
    seal(winmem::SHARED, PAGE, 1)
}

impl Desktop {
    pub(super) fn install(
        images: &[layout::Object<'_>],
        files: &[InputFile<'_>],
        (teb, end): (u64, u64),
        stack: u64,
        rt: &crt::Runtime,
    ) -> Result<Self> {
        let mut space = winmem::Space::default();
        for image in images {
            image.register(&mut space)?;
        }
        shared_data()?;
        space.fixed(winmem::SHARED, winmem::SHARED + PAGE, 2);
        space.fixed(stack, STACK_TOP, 4);
        space.fixed(teb, end, 4);
        let heap_base = rt.base + rt.arguments.pages + crt_heap::CAPACITY;
        // The process heap has separate ownership from CRT malloc.
        map(heap_base, PAGE)?;
        let mut heap = crt_heap::Heap::default();
        heap.seed(heap_base + PAGE);
        space.fixed(rt.base, rt.base + rt.arguments.pages, 4);
        space.reserve_heap(rt.base + rt.arguments.pages);
        space.fixed(heap_base, heap_base + PAGE, 4);
        space.reserve_heap(heap_base + PAGE);
        let peb = teb + 2 * PAGE;
        let params = teb + 3 * PAGE;
        store(teb + 0x40, 1)?;
        store(teb + 0x48, 1)?;
        store(teb + 0x60, peb)?;
        store(peb + 0x10, images[0].base)?;
        store(peb + 0x20, params)?;
        store(peb + 0x30, heap_base)?;
        write(peb + 0xb8, &1u32.to_le_bytes())?;
        write(peb + 0x118, &10u32.to_le_bytes())?;
        let bytes = rt.arguments.wide_line_bytes()?;
        write(params + 0x70, &bytes.to_le_bytes())?;
        write(params + 0x72, &(bytes + 2).to_le_bytes())?;
        store(params + 0x78, rt.arguments.line(rt.base, true))?;
        Ok(Self {
            teb,
            objects: Default::default(),
            registry: Default::default(),
            unicode_owned: Default::default(),
            winfiles: winfile::Files::new(files),
            space,
            started: Instant::now(),
            heap_base,
            heap,
            requested: BTreeMap::new(),
        })
    }

    fn heap_call(&mut self, rt: &mut crt::Runtime, name: &str) -> Result<u64> {
        let flags = cpu::reg(2) as u32;
        let arg = cpu::reg(8);
        // The process heap is single-threaded. Unsupported modes cannot
        // silently turn into a successful allocation, e.g. in-place-only.
        let allowed = match name {
            "HeapAlloc" => 9,
            "HeapReAlloc" => 0x19,
            _ => 1,
        };
        let failed = if name == "HeapSize" { u64::MAX } else { 0 };
        if cpu::reg(1) != self.heap_base || flags & !allowed != 0 {
            return Ok(failed);
        }
        if name == "HeapAlloc" && !self.space.commit_heap(self.heap_base + PAGE) {
            return Ok(0);
        }
        let old = if name == "HeapAlloc" {
            0
        } else {
            let Some(&size) = self.requested.get(&arg) else {
                return Ok(failed);
            };
            size
        };
        match name {
            "HeapSize" => return Ok(old),
            "HeapFree" => {
                self.heap.free(arg)?;
                self.requested.remove(&arg);
                return Ok(1);
            }
            _ => {}
        }
        let size = if name == "HeapAlloc" {
            arg
        } else {
            cpu::reg(9)
        };
        let resize = name == "HeapReAlloc";
        let fits = resize && size <= self.heap.capacity_at(arg);
        if !fits && flags & 0x10 != 0 {
            return Ok(0);
        }
        let dst = if fits {
            arg
        } else {
            let Some(addr) = self.heap.alloc(size, 16) else {
                return Ok(0);
            };
            if resize {
                rt.transfer(addr, crt_heap::Source::Copy(arg), old)?;
            }
            addr
        };
        if flags & 8 != 0 && size > old {
            rt.transfer(dst + old, crt_heap::Source::Fill(0), size - old)?;
        }
        if resize && !fits {
            self.heap.free(arg)?;
            self.requested.remove(&arg);
        }
        self.requested.insert(dst, size);
        Ok(dst)
    }
}

fn system_info() -> [u8; 48] {
    let mut data = [0; 48];
    data[0] = 9;
    data[4..8].copy_from_slice(&(PAGE as u32).to_le_bytes());
    data[8..16].copy_from_slice(&winmem::ALIGN.to_le_bytes());
    data[16..24].copy_from_slice(&(CALLS - 1).to_le_bytes());
    data[24] = 1; // processor mask
    data[32] = 1;
    data[36..40].copy_from_slice(&8664u32.to_le_bytes());
    data[40..44].copy_from_slice(&(winmem::ALIGN as u32).to_le_bytes());
    data
}

impl Windows {
    pub(super) fn desktop_call(&mut self, sp: u64, group: Api, name: &str) -> Result<Action> {
        let a = cpu::reg(1);
        match group {
            Api::Object if name == "CloseHandle" && winfile::is_file_handle(a) => {
                return self.file_call(sp, name);
            }
            Api::Object => return self.object_call(sp, name),
            Api::File => return self.file_call(sp, name),
            Api::Memory => return self.memory_call(sp, name),
            Api::Process => {}
        }
        let value = match name {
            "WaitOnAddress" => {
                let size = cpu::reg(8) as usize;
                if !matches!(size, 1 | 2 | 4 | 8) {
                    return self.fail(sp, 87);
                }
                let (mut at, mut cmp) = ([0u8; 8], [0u8; 8]);
                if read(a, &mut at[..size]).is_err() || read(cpu::reg(2), &mut cmp[..size]).is_err()
                {
                    return self.fail(sp, 998);
                }
                if at == cmp {
                    return self.fail(sp, if cpu::reg(9) as u32 == 0 { 1460 } else { 50 });
                }
                1
            }
            // This interpreter has no other threads that could be sleeping.
            "WakeByAddressSingle" | "WakeByAddressAll" => 0,
            "GetCurrentProcess" => u64::MAX,
            "GetCurrentThread" => u64::MAX - 1,
            "GetProcessId" if a == u64::MAX => 1,
            "GetThreadId" if a == u64::MAX - 1 => 1,
            "GetThreadId" | "GetProcessId" => return self.fail(sp, 6),
            "GetProcessHeap" => self.desktop.heap_base,
            "HeapAlloc" | "HeapReAlloc" | "HeapFree" | "HeapSize" => {
                self.desktop.heap_call(&mut self.runtime, name)?
            }
            "GetSystemInfo" | "GetNativeSystemInfo" => {
                write(a, &system_info())?;
                0
            }
            "GetTickCount" => self.desktop.started.elapsed().as_millis() as u32 as u64,
            "GetTickCount64" => self.desktop.started.elapsed().as_millis() as u64,
            "QueryPerformanceCounter" | "QueryPerformanceFrequency" => {
                let ticks = if name == "QueryPerformanceFrequency" {
                    1_000_000_000
                } else {
                    self.desktop.started.elapsed().as_nanos() as u64
                };
                if nt::put64(a, ticks).is_err() {
                    return self.fail(sp, 998);
                }
                1
            }
            "GlobalMemoryStatusEx" => {
                let mut data = [0u8; 64];
                if read(a, &mut data[..4]).is_err() {
                    return self.fail(sp, 998);
                }
                if data[..4] != 64u32.to_le_bytes() {
                    return self.fail(sp, 87);
                }
                let (total, free) = self.desktop.space.budget();
                let load = ((total - free) * 100 / total) as u32;
                data[4..8].copy_from_slice(&load.to_le_bytes());
                for (dst, n) in data[8..].chunks_exact_mut(8).zip([
                    total,
                    free,
                    total,
                    free,
                    CALLS - winmem::ALIGN,
                    self.desktop.space.available_virtual(),
                    0,
                ]) {
                    dst.copy_from_slice(&n.to_le_bytes());
                }
                if nt::put(a, &data).is_err() {
                    return self.fail(sp, 998);
                }
                1
            }
            _ => return Err("unknown Win32 process API".into()),
        };
        self.complete(sp, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_win32_entry_has_a_unique_callable_slot() {
        let mut seen = BTreeSet::new();
        for (i, (name, _)) in super::super::apis().enumerate() {
            assert!(seen.insert(name), "{name}");
            let address = api_address(name).unwrap();
            assert_eq!(address, API_BASE + i as u64 * 16);
            assert!(address < nt::BASE);
            assert!(crt::address(0, name, true).is_err(), "{name}");
        }
    }
    #[test]
    fn shared_page_is_read_only_and_disjoint_from_stack() {
        cpu::reset();
        shared_data().unwrap();
        assert!(STACK_TOP <= winmem::SHARED);
        let mut bytes = [0; 4];
        read(winmem::SHARED + 0x26c, &mut bytes).unwrap();
        assert_eq!(u32::from_le_bytes(bytes), 10);
        assert!(write(winmem::SHARED, &[1]).is_err());
        assert!(!cpu::release_data(winmem::SHARED, PAGE as usize));
    }
}
