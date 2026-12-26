//! PE32+ AMD64 console loader. The only available libraries are the user's
//! explicit in-memory DLLs and virtual Windows APIs on the isolated CPU.
use super::*;
use std::collections::BTreeMap;

mod crt;
mod crt_args;
mod crt_calls;
mod crt_files;
mod crt_format;
mod crt_heap;
mod crt_integer;
mod crt_io;
mod crt_jump;
mod crt_locale;
mod layout;
mod lifecycle;
mod link;
mod tls;
mod unicode;

#[cfg(feature = "kapp")]
mod nt;
#[cfg(feature = "kapp")]
mod objects;
#[cfg(feature = "kapp")]
mod process;
#[cfg(feature = "kapp")]
mod registry;
#[cfg(feature = "kapp")]
mod winfile;
#[cfg(feature = "kapp")]
mod winmem;

// Keep the desktop stack below the fixed shared user page.
const STACK_TOP: u64 = if cfg!(feature = "kapp") {
    0x7ff0_0000
} else {
    0x8000_0000
};
const FIRST: u32 = 0x100;
const DLL_RETURN: u64 = CALLS + 16;
const API_BASE: u64 = CALLS + 32;

#[derive(Clone, Copy)]
enum Api {
    Exit,
    Handle,
    Read,
    Write,
    GetError,
    SetError,
    FileType,
    ConsoleMode,
    SetMode,
    GetCP,
    SetCP,
    ReadWide,
    WriteWide,
    ToWide,
    ToBytes,
    Id,
    Module {
        wide: bool,
        load: bool,
    },
    Proc,
    #[cfg(feature = "kapp")]
    Desktop(process::Api, &'static str),
}

// Static imports and GetProcAddress must agree on each function's address.
const APIS: &[(&str, Api)] = &[
    ("ExitProcess", Api::Exit),
    ("GetStdHandle", Api::Handle),
    ("ReadFile", Api::Read),
    ("WriteFile", Api::Write),
    ("GetLastError", Api::GetError),
    ("SetLastError", Api::SetError),
    ("GetFileType", Api::FileType),
    ("GetConsoleMode", Api::ConsoleMode),
    ("GetCurrentProcessId", Api::Id),
    ("GetCurrentThreadId", Api::Id),
    (
        "GetModuleHandleA",
        Api::Module {
            wide: false,
            load: false,
        },
    ),
    (
        "GetModuleHandleW",
        Api::Module {
            wide: true,
            load: false,
        },
    ),
    (
        "LoadLibraryA",
        Api::Module {
            wide: false,
            load: true,
        },
    ),
    (
        "LoadLibraryW",
        Api::Module {
            wide: true,
            load: true,
        },
    ),
    ("GetProcAddress", Api::Proc),
    ("SetConsoleMode", Api::SetMode),
    ("GetConsoleCP", Api::GetCP),
    ("GetConsoleOutputCP", Api::GetCP),
    ("SetConsoleCP", Api::SetCP),
    ("SetConsoleOutputCP", Api::SetCP),
    ("ReadConsoleW", Api::ReadWide),
    ("WriteConsoleW", Api::WriteWide),
    ("MultiByteToWideChar", Api::ToWide),
    ("WideCharToMultiByte", Api::ToBytes),
];

fn apis() -> impl Iterator<Item = (&'static str, Api)> {
    let list = APIS.iter().copied();
    #[cfg(feature = "kapp")]
    let list = list.chain(process::apis());
    list
}

fn api_address(name: &str) -> Result<u64> {
    apis()
        .position(|(symbol, _)| symbol == name)
        .map(|index| API_BASE + 16 * index as u64)
        .ok_or_else(|| format!("unsupported Windows API {name}"))
}

pub(super) fn load(
    image: Image,
    libraries: &[super::Library<'_>],
    args: &[&str],
    files: &[InputFile<'_>],
) -> Result<Windows> {
    // Session::load has already checked count, file sizes and total bytes.
    // Filename order fixes the choice of relocation bases across runs.
    let mut supplied = BTreeMap::new();
    for lib in libraries {
        check(
            supplied
                .insert(link::external(lib.name)?, lib.image)
                .is_none(),
            "duplicate DLL filename",
        )?;
    }
    let mut objects = vec![layout::Object::parse(image, false)?];
    let mut names = BTreeMap::new();
    for (name, data) in supplied {
        let object = layout::Object::parse(Image(data), true)
            .map_err(|reason| format!("{name}: {reason}"))?;
        names.insert(name, objects.len());
        objects.push(object);
    }
    layout::assign(&mut objects)?;
    for object in &objects {
        object.place()?;
    }
    let mut catalog = link::Catalog::link(&objects, names)?;
    let stack_base = STACK_TOP - objects[0].stack;
    let tls_range = tls::install(&objects, &mut catalog, stack_base)?;
    let arguments = crt_args::Arguments::new(args)?;
    let reserve = arguments.pages + crt_heap::CAPACITY;
    let runtime = crt::Runtime::new(
        layout::private_space(
            &objects,
            tls_range,
            reserve
                + if cfg!(feature = "kapp") {
                    PAGE + crt_heap::CAPACITY
                } else {
                    0
                },
        )?,
        arguments,
        crt_files::Inputs::new(files),
    );
    for object in &objects {
        object.finish()?;
    }
    map(stack_base, objects[0].stack)?;
    // Validate all entries, including dormant DLLs, without running any.
    for module in &catalog.modules {
        for ip in module
            .entry
            .into_iter()
            .chain(module.callbacks.iter().copied())
        {
            cpu::set_reg(16, ip);
            check(
                cpu::entry_ok(),
                "invalid x86-64 entry instruction or branch",
            )?;
        }
    }
    #[cfg(feature = "kapp")]
    let runtime = {
        let mut rt = runtime;
        rt.initialize()?;
        rt
    };
    #[cfg(feature = "kapp")]
    let desktop = process::Desktop::install(
        &objects,
        files,
        tls_range.ok_or(LAYOUT)?,
        stack_base,
        &runtime,
    )?;
    let mut windows = Windows {
        #[cfg(feature = "kapp")]
        desktop,
        catalog,
        active: Vec::new(),
        retired: BTreeSet::new(),
        pending: None,
        runtime,
        text: unicode::Stream::default(),
        stack_base,
        error: 0,
    };
    windows.start()?;
    Ok(windows)
}

pub(super) struct Windows {
    #[cfg(feature = "kapp")]
    desktop: process::Desktop,
    catalog: link::Catalog,
    active: Vec<usize>,
    retired: BTreeSet<usize>,
    pending: Option<lifecycle::Transition>,
    runtime: crt::Runtime,
    text: unicode::Stream,
    stack_base: u64,
    error: u32,
}

fn guest_name(address: u64, wide: bool) -> Result<String> {
    let width = if wide { 2 } else { 1 };
    let mut name = String::new();
    for i in 0..256 {
        let mut bytes = [0; 2];
        read(address + i * width, &mut bytes[..width as usize])?;
        match u16::from_le_bytes(bytes) {
            0 if !name.is_empty() => return Ok(name),
            c @ 32..=126 => name.push(c as u8 as char),
            _ => return Err("invalid Windows symbol or library name".into()),
        }
    }
    Err("Windows symbol or library name too long".into())
}

impl Windows {
    pub(super) fn unsupported_imports(&self) -> &[String] {
        &self.catalog.unsupported
    }

    fn complete(&mut self, sp: u64, result: u64) -> Result<Action> {
        cpu::set_reg(16, qword(sp)?);
        cpu::set_reg(4, sp + 8);
        Ok(Action::Return(result))
    }

    fn fail(&mut self, sp: u64, error: u32) -> Result<Action> {
        self.error = error;
        self.complete(sp, 0)
    }

    fn module(&mut self, sp: u64, wide: bool, load: bool) -> Result<Action> {
        let address = pointer(1)?;
        if address == 0 && !load {
            return self.complete(sp, self.catalog.modules[0].base);
        }
        let mut name = guest_name(address, wide)?;
        if !name.contains('.') {
            name.push_str(".dll");
        }
        let Ok(handle) = self.catalog.lookup(&name) else {
            return self.fail(sp, 126); // ERROR_MOD_NOT_FOUND
        };
        if crt::unavailable(handle) {
            return self.fail(sp, 126);
        }
        if let Some(index) = self.catalog.index(handle) {
            if load {
                return self.activate(sp, &[index], handle);
            }
            if !self.active.contains(&index) {
                return self.fail(sp, 126);
            }
        }
        self.complete(sp, handle)
    }

    fn proc(&mut self, sp: u64) -> Result<Action> {
        let module = cpu::reg(1);
        if self
            .catalog
            .index(module)
            .is_some_and(|index| index != 0 && !self.active.contains(&index))
        {
            return self.fail(sp, 126);
        }
        let address = pointer(2)?;
        let key = if address <= 0xffff {
            link::Symbol::Ordinal(address as u16)
        } else {
            link::Symbol::Name(guest_name(address, false)?)
        };
        match self.catalog.resolve(module, &key) {
            Ok(r) => self.activate(sp, &r.via, r.address),
            Err(_) => self.fail(sp, 127), // ERROR_PROC_NOT_FOUND
        }
    }

    pub(super) fn invoke(&mut self, io: &mut Console) -> Result<Action> {
        // Applications can also read and set LastError directly through GS.
        #[cfg(feature = "kapp")]
        {
            let mut value = [0; 4];
            read(self.desktop.teb + 0x68, &mut value)?;
            self.error = u32::from_le_bytes(value);
        }
        let result = self.invoke_inner(io)?;
        #[cfg(feature = "kapp")]
        write(self.desktop.teb + 0x68, &self.error.to_le_bytes())?;
        Ok(result)
    }

    fn invoke_inner(&mut self, io: &mut Console) -> Result<Action> {
        let pc = cpu::reg(16);
        let sp = pointer(4)?;
        if pc == CALLS {
            return self.stop(cpu::reg(0) as u32);
        }
        if pc == DLL_RETURN {
            return self.returned(sp);
        }
        if pc == crt_calls::RETURN {
            return self.return_from_crt(sp);
        }
        if pc >= crt::SLOTS {
            return self.crt_call(io, pc, sp);
        }
        #[cfg(feature = "kapp")]
        if pc >= nt::BASE {
            return self.native_call(sp, pc);
        }
        let offset = pc.checked_sub(API_BASE).ok_or(LAYOUT)?;
        check(offset % 16 == 0 && offset < 65536, LAYOUT)?;
        let api = apis()
            .nth((offset / 16) as usize)
            .ok_or("unknown Windows function")?
            .1;
        let first = cpu::reg(1) as u32;
        let fd = first.wrapping_sub(FIRST);
        #[cfg(feature = "kapp")]
        if matches!(api, Api::Read | Api::Write) {
            let out = cpu::reg(9);
            if out == 0 {
                return self.fail(sp, 87);
            }
            if nt::put(out, &0u32.to_le_bytes()).is_err() {
                return self.fail(sp, 998);
            }
            if qword(sp + 40)? != 0 {
                return self.fail(sp, 50);
            }
        }
        let result = match api {
            #[cfg(feature = "kapp")]
            Api::Desktop(group, name) => return self.desktop_call(sp, group, name),
            #[cfg(feature = "kapp")]
            Api::Read | Api::Write | Api::FileType if winfile::is_file_handle(cpu::reg(1)) => {
                let name = match api {
                    Api::Read => "ReadFile",
                    Api::Write => "WriteFile",
                    _ => "GetFileType",
                };
                return self.file_call(sp, name);
            }
            #[cfg(feature = "kapp")]
            Api::Read | Api::Write | Api::FileType if fd > 2 || cpu::reg(1) > u32::MAX as u64 => {
                return self.fail(sp, 6);
            }
            Api::Exit => return self.stop(first),
            Api::Module { wide, load } => return self.module(sp, wide, load),
            Api::Proc => return self.proc(sp),
            Api::Handle => {
                let n = first.wrapping_neg().wrapping_sub(10);
                if n <= 2 {
                    (FIRST + n) as u64
                } else {
                    self.error = 6;
                    u64::MAX
                }
            }
            Api::Read | Api::Write => {
                check(qword(sp + 40)? == 0, "asynchronous I/O is unavailable")?;
                // A UTF-16 half cannot be represented by the byte API.
                // Leave the cursor and pending character intact for a retry.
                if cpu::reg(8) as u32 != 0 && self.text.split(fd) {
                    return self.fail(sp, unicode::INVALID_TEXT);
                }
                let n = io.transfer(
                    matches!(api, Api::Write),
                    fd,
                    pointer(2)?,
                    cpu::reg(8) as u32 as u64,
                )?;
                write(pointer(9)?, &(n as u32).to_le_bytes())?;
                1
            }
            Api::SetError => {
                self.error = first;
                0
            }
            Api::GetError => self.error as u64,
            Api::FileType => {
                if fd <= 2 {
                    3
                } else {
                    0
                }
            }
            Api::ConsoleMode | Api::SetMode | Api::GetCP | Api::SetCP => {
                return self.mode(api, sp, fd);
            }
            Api::ReadWide | Api::WriteWide => return self.wide_io(io, api, sp, fd),
            Api::ToWide | Api::ToBytes => return self.convert(api, sp),
            Api::Id => 1,
        };
        self.complete(sp, result)
    }
}
