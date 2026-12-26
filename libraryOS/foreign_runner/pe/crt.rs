//! In-process, single-threaded Windows CRT for hosted PE32+ console programs.
//! All pointers, heap allocations, handlers, argv and streams are per guest.
//! Static MinGW startup objects also import cold paths for e.g. exception
//! unwinding. Those entries are explicit stops, never successful API calls.
use super::*;

pub(super) const SLOTS: u64 = CALLS + 0x4000;
pub(super) const ERRNO: u64 = 32;
const MODULES: u64 = CALLS + 3 * 65536;
const FMODE: u64 = 24;
const COMMODE: u64 = 28;

// DLL, provided functions, recognized startup-only imports that stop the
// process if reached. No wildcard kernel or API-set fallback is permitted.
const TABLE: &[(&str, &[&str], &[&str])] = &[
    (
        "",
        &[
            "InitializeCriticalSection",
            "DeleteCriticalSection",
            "EnterCriticalSection",
            "TryEnterCriticalSection",
            "LeaveCriticalSection",
            "SetUnhandledExceptionFilter",
            "TlsAlloc",
            "TlsGetValue",
            "TlsSetValue",
            "TlsFree",
            "AcquireSRWLockExclusive",
            "TryAcquireSRWLockExclusive",
            "ReleaseSRWLockExclusive",
            "WakeAllConditionVariable",
            "GetCommandLineA",
            "GetCommandLineW",
        ],
        &[
            "Sleep",
            #[cfg(not(feature = "kapp"))]
            "VirtualQuery",
            #[cfg(not(feature = "kapp"))]
            "VirtualProtect",
            "RaiseException",
            "RtlCaptureContext",
            "RtlLookupFunctionEntry",
            "RtlRestoreContext",
            "RtlUnwindEx",
            "RtlVirtualUnwind",
            "FlsAlloc",
            "FlsGetValue",
            "FlsSetValue",
            #[cfg(not(feature = "kapp"))]
            "CloseHandle",
            #[cfg(not(feature = "kapp"))]
            "GetThreadId",
            "GetSystemTimePreciseAsFileTime",
            "InitOnceExecuteOnce",
            #[cfg(not(feature = "kapp"))]
            "QueryPerformanceCounter",
            #[cfg(not(feature = "kapp"))]
            "QueryPerformanceFrequency",
            "SleepConditionVariableSRW",
            "SwitchToThread",
            #[cfg(not(feature = "kapp"))]
            "WaitForSingleObjectEx",
            // Optional system probes and worker paths in the MSYS2
            // UCRT compression DLLs. None of these calls may run.
            #[cfg(not(feature = "kapp"))]
            "GetSystemInfo",
            #[cfg(not(feature = "kapp"))]
            "GetTickCount",
            #[cfg(not(feature = "kapp"))]
            "GlobalMemoryStatusEx",
            "InitializeConditionVariable",
            "SleepConditionVariableCS",
            #[cfg(not(feature = "kapp"))]
            "WaitForSingleObject",
            "CreateThread",
            "WakeConditionVariable",
            "FormatMessageA",
            "LocalFree",
            #[cfg(not(feature = "kapp"))]
            "GetCurrentProcess",
            "IsProcessorFeaturePresent",
            "TerminateProcess",
        ],
    ),
    (
        "api-ms-win-crt-heap-l1-1-0.dll",
        &[
            "_aligned_malloc",
            "_aligned_free",
            "malloc",
            "calloc",
            "realloc",
            "free",
            "_set_new_mode",
        ],
        &[],
    ),
    (
        "api-ms-win-crt-runtime-l1-1-0.dll",
        &[
            "__p___argc",
            "__p___argv",
            "__p___wargv",
            "_cexit",
            "_configure_narrow_argv",
            "_configure_wide_argv",
            "_crt_atexit",
            "_execute_onexit_table",
            "_exit",
            "_initialize_narrow_environment",
            "_initialize_wide_environment",
            "_initialize_onexit_table",
            "_initterm",
            "_initterm_e",
            "_register_onexit_function",
            "_set_app_type",
            "_set_invalid_parameter_handler",
            "abort",
            "exit",
            "signal",
            "_errno",
        ],
        &["_beginthreadex", "__sys_nerr", "strerror_s", "strerror"],
    ),
    (
        "api-ms-win-crt-stdio-l1-1-0.dll",
        &[
            "__acrt_iob_func",
            "__p__commode",
            "__p__fmode",
            "__stdio_common_vfprintf",
            "__stdio_common_vsprintf",
            "fopen",
            "_wfopen",
            "fclose",
            "fread",
            "fwrite",
            "fseek",
            "ftell",
            "rewind",
            "ferror",
            "clearerr",
            "puts",
            "fputs",
            "fputc",
            "fflush",
            "fgets",
            "feof",
            #[cfg(feature = "kapp")]
            "getchar",
            #[cfg(feature = "kapp")]
            "putchar",
            "getc",
            "fgetc",
            "ungetc",
            "_fileno",
            "_setmode",
        ],
        &[
            "__stdio_common_vsscanf",
            "__stdio_common_vswprintf",
            "fgetwc",
            "fputwc",
            "ungetwc",
            "_close",
            "_lseeki64",
            "_open",
            "_read",
            "_wopen",
            "_write",
        ],
    ),
    (
        "api-ms-win-crt-string-l1-1-0.dll",
        &[
            "strcmp",
            "strlen",
            "strncmp",
            #[cfg(feature = "kapp")]
            "strncpy",
            "strnlen",
            "wcslen",
            "wcsnlen",
            "memset",
            "_isctype_l",
            "_tolower_l",
            "_toupper_l",
            "tolower",
            "toupper",
        ],
        &[
            "_iswalpha_l",
            "_iswcntrl_l",
            "_iswdigit_l",
            "_iswlower_l",
            "_iswprint_l",
            "_iswpunct_l",
            "_iswspace_l",
            "_iswupper_l",
            "_iswxdigit_l",
            "_strcoll_l",
            "_strdup",
            "_strxfrm_l",
            "_towlower_l",
            "_towupper_l",
            "_wcscoll_l",
            "_wcsxfrm_l",
            "iswctype",
            "mbrlen",
        ],
    ),
    (
        "api-ms-win-crt-private-l1-1-0.dll",
        &[
            "memchr",
            #[cfg(feature = "kapp")]
            "strchr",
            "memcpy",
            "memmove",
            "memcmp",
            "__intrinsic_setjmp",
            "__intrinsic_setjmpex",
            "longjmp",
        ],
        &["__C_specific_handler"],
    ),
    (
        "api-ms-win-crt-environment-l1-1-0.dll",
        &["__p__environ", "__p__wenviron"],
        &[],
    ),
    (
        "api-ms-win-crt-math-l1-1-0.dll",
        &["__setusermatherr", "floor", "trunc"],
        // This specific API set is recorded by libbz2-1.dll for _fdopen.
        &["frexp", "modf", "pow", "_fdopen"],
    ),
    ("api-ms-win-crt-locale-l1-1-0.dll", crt_locale::NAMES, &[]),
    // Referenced by the Windows libc++ stream facets even for narrow
    // getline/cout. Only these observed symbol pairs get a preflight
    // warning. A set containing only stops is not dynamically available.
    (
        "api-ms-win-crt-time-l1-1-0.dll",
        &[],
        &["_strftime_l", "_time64", "clock", "_gmtime64"],
    ),
    ("api-ms-win-crt-multibyte-l1-1-0.dll", &["_mbtowc_l"], &[]),
    (
        "api-ms-win-crt-convert-l1-1-0.dll",
        &["wcrtomb", "wcrtomb_s", "_strtoi64_l", "_strtoui64_l"],
        &[
            "_strtod_l",
            "atof",
            "mbrtowc",
            "mbsrtowcs",
            "strtod",
            "strtof",
            "strtol",
            "strtoll",
            "strtoul",
            "strtoull",
            "wcstod",
            "wcstol",
            "wcstombs",
            "wcstoul",
        ],
    ),
    // Private read-only streams do not grant filesystem or clock access.
    (
        "api-ms-win-crt-filesystem-l1-1-0.dll",
        &[],
        &["remove", "_lock_file", "_unlock_file"],
    ),
    (
        "api-ms-win-crt-utility-l1-1-0.dll",
        &[
            "rand_s",
            #[cfg(feature = "kapp")]
            "bsearch",
            #[cfg(feature = "kapp")]
            "qsort",
        ],
        &[
            #[cfg(not(feature = "kapp"))]
            "qsort",
        ],
    ),
];

pub(super) fn module(name: &str) -> Option<u64> {
    if name == "ucrtbase.dll" {
        return Some(MODULES);
    }
    TABLE
        .iter()
        .position(|s| s.0 == name && !name.is_empty())
        .map(|i| MODULES + (i as u64) * 65536)
}

pub(super) fn is_module(handle: u64) -> bool {
    handle >= MODULES && handle % 65536 == 0 && (handle - MODULES) / 65536 < TABLE.len() as u64
}

pub(super) fn unavailable(handle: u64) -> bool {
    is_module(handle) && TABLE[((handle - MODULES) / 65536) as usize].1.is_empty()
}

pub(super) fn address(handle: u64, name: &str, startup: bool) -> Result<u64> {
    let mut start = SLOTS;
    for (i, &(_, provided, stops)) in TABLE.iter().enumerate() {
        if (i == 0 && handle == 0)
            || (i != 0 && (handle == MODULES || handle == MODULES + i as u64 * 65536))
        {
            if let Some(slot) = provided.iter().position(|&value| value == name) {
                return Ok(start + 16 * slot as u64);
            }
            if startup && let Some(slot) = stops.iter().position(|&value| value == name) {
                return Ok(start + 16 * (provided.len() + slot) as u64);
            }
        }
        start += 16 * (provided.len() + stops.len()) as u64;
    }
    Err(format!("unsupported Windows API {name}"))
}

pub(super) fn stops(pc: u64) -> bool {
    pc >= SLOTS && function(pc).is_err()
}

fn function(pc: u64) -> Result<&'static str> {
    check(
        pc.is_multiple_of(16) && (SLOTS..CALLS + 65536).contains(&pc),
        LAYOUT,
    )?;
    let mut n = ((pc - SLOTS) / 16) as usize;
    for &(_, provided, stops) in TABLE {
        if let Some(&name) = provided.get(n) {
            return Ok(name);
        }
        n -= provided.len();
        if let Some(name) = stops.get(n) {
            return Err(format!("unsupported Windows runtime call {name}"));
        }
        n -= stops.len();
    }
    Err("unknown Windows runtime call".into())
}

pub(super) struct Runtime {
    pub(super) base: u64,
    pub(super) heap: crt_heap::Heap,
    pub(super) frames: Vec<crt_calls::Frame>,
    pub(super) jumps: BTreeMap<u64, crt_jump::Saved>,
    pub(super) exits: crt_calls::Exits,
    pub(super) binary: [bool; 3],
    pub(super) eof: bool,
    pub(super) read_started: bool,
    pub(super) pushed: Option<u8>,
    pub(super) locale: crt_locale::Locale,
    pub(super) files: crt_files::Inputs,
    pub(super) arguments: crt_args::Arguments,
    ready: bool,
    work: u64,
    new_mode: u32,
    critical: BTreeMap<u64, u32>,
    exclusive: BTreeSet<u64>,
    tls: [Option<u64>; 64],
    handlers: BTreeMap<&'static str, u64>,
    signals: BTreeMap<u32, u64>,
}

impl Runtime {
    pub(super) fn new(base: u64, arguments: crt_args::Arguments, files: crt_files::Inputs) -> Self {
        Self {
            base,
            arguments,
            files,
            heap: Default::default(),
            frames: Vec::new(),
            jumps: BTreeMap::new(),
            exits: Default::default(),
            binary: [false; 3],
            eof: false,
            read_started: false,
            pushed: None,
            locale: Default::default(),
            ready: false,
            work: 0,
            new_mode: 0,
            critical: BTreeMap::new(),
            exclusive: BTreeSet::new(),
            tls: [None; 64],
            handlers: BTreeMap::new(),
            signals: BTreeMap::new(),
        }
    }

    pub(super) fn initialize(&mut self) -> Result<()> {
        if !self.ready {
            map(
                self.base,
                self.arguments.pages
                    + if cfg!(feature = "kapp") {
                        0
                    } else {
                        crt_heap::CAPACITY
                    },
            )?;
            self.heap.seed(self.base + self.arguments.pages);
            self.arguments.install(self.base)?;
            self.ready = true;
        }
        Ok(())
    }

    pub(super) fn charge(&mut self, n: u64) -> Result<()> {
        self.work = self.work.saturating_add(n);
        check(self.work <= 64 * 1024 * 1024, "UCRT work limit (64 MiB)")
    }

    fn lock(&mut self, name: &str, addr: u64) -> Result<u64> {
        match name {
            "InitializeCriticalSection" => {
                check(
                    self.critical.len() < 4096 && self.critical.insert(addr, 0).is_none(),
                    "duplicate or excessive critical sections",
                )?;
                write(addr, &[0; 40])?;
            }
            "DeleteCriticalSection" => {
                check(
                    self.critical.remove(&addr) == Some(0),
                    "unknown or held critical section",
                )?;
            }
            "EnterCriticalSection" | "TryEnterCriticalSection" | "LeaveCriticalSection" => {
                let depth = self
                    .critical
                    .get_mut(&addr)
                    .ok_or("unknown critical section")?;
                if name == "LeaveCriticalSection" {
                    *depth = depth
                        .checked_sub(1)
                        .ok_or("critical section is not owned")?;
                } else {
                    *depth += 1;
                }
                write(addr + 12, &depth.to_le_bytes())?;
                store(addr + 16, u64::from(*depth != 0))?;
            }
            "AcquireSRWLockExclusive" | "TryAcquireSRWLockExclusive" => {
                check(self.exclusive.len() < 4096, "too many SRW locks")?;
                if !self.exclusive.insert(addr) {
                    check(name == "TryAcquireSRWLockExclusive", "recursive SRW lock")?;
                    return Ok(0);
                }
                store(addr, 1)?;
            }
            "ReleaseSRWLockExclusive" => {
                check(self.exclusive.remove(&addr), "release of unowned SRW lock")?;
                store(addr, 0)?;
            }
            _ => return Err(format!("unsupported synchronization {name}")),
        }
        Ok(1)
    }
}

impl Windows {
    pub(super) fn crt_call(&mut self, io: &mut Console, pc: u64, sp: u64) -> Result<Action> {
        let name = function(pc)?;
        let a = cpu::reg(1);
        let b = cpu::reg(2);
        let first = a as u32;
        let rt = &mut self.runtime;
        rt.initialize()?;
        #[cfg(feature = "kapp")]
        if matches!(name, "malloc" | "calloc" | "_aligned_malloc" | "realloc")
            && !self.desktop.space.commit_heap(rt.base + rt.arguments.pages)
        {
            write(rt.base + ERRNO, &12u32.to_le_bytes())?;
            return self.complete(sp, 0);
        }
        let result = match name {
            "_initterm"
            | "_initterm_e"
            | "_cexit"
            | "exit"
            | "_execute_onexit_table"
            | "bsearch"
            | "qsort" => {
                return self.crt_callbacks(sp, name);
            }
            "_exit" => return self.stop(first),
            "abort" => return Err("program called abort".into()),
            "_crt_atexit" => rt.exits.register(None, a),
            "_initialize_onexit_table" => rt.exits.initialize(a)?,
            "_register_onexit_function" => rt.exits.register(Some(a), b),
            "__p___argc" => rt.base + crt_args::ARGC,
            "__p___argv" => rt.base + crt_args::ARGV,
            "__p___wargv" => rt.base + crt_args::WARGV,
            "__p__environ" => rt.base + crt_args::ENV,
            "__p__wenviron" => rt.base + crt_args::WENV,
            "GetCommandLineA" | "GetCommandLineW" => {
                rt.arguments.line(rt.base, name.ends_with('W'))
            }
            "__p__fmode" => rt.base + FMODE,
            "__p__commode" => rt.base + COMMODE,
            "_errno" => rt.base + ERRNO,
            "rand_s" => {
                if a == 0 {
                    write(rt.base + ERRNO, &22u32.to_le_bytes())?;
                    return self.complete(sp, 22);
                }
                // Validate writability before requesting exactly one unsigned
                // int. The session fills it from the same fresh-byte channel
                // as getrandom, with Windows errno_t success on resumption.
                write(a, &[0; 4])?;
                self.complete(sp, 0)?;
                return Ok(Action::Random(a, 4));
            }
            "_initialize_narrow_environment" | "_initialize_wide_environment" => {
                crt_args::environment(rt.base, name == "_initialize_wide_environment")?;
                0
            }
            "_configure_narrow_argv" | "_configure_wide_argv" => {
                check(first <= 2, "unsupported UCRT argv configuration")?;
                rt.arguments.configure(rt.base, first != 0)?;
                0
            }
            "_set_app_type" => {
                check(first == 1, "only UCRT console applications are supported")?;
                0
            }
            "_set_new_mode" => {
                if first > 1 {
                    u64::MAX
                } else {
                    std::mem::replace(&mut rt.new_mode, first) as u64
                }
            }
            "SetUnhandledExceptionFilter"
            | "_set_invalid_parameter_handler"
            | "__setusermatherr" => {
                // Registration is process-local. Actual SEH unwinding is a
                // named unsupported call, not a transfer to a host handler.
                rt.handlers.insert(name, a).unwrap_or(0)
            }
            "signal" => {
                if matches!(first, 2 | 4 | 6 | 8 | 11 | 15 | 21 | 22) {
                    rt.signals.insert(first, b).unwrap_or(0)
                } else {
                    u64::MAX
                }
            }
            "_aligned_malloc" | "_aligned_free" | "malloc" | "calloc" | "realloc" | "free"
            | "memset" | "memcpy" | "memmove" => rt.memory(name)?,
            "strlen" | "strnlen" | "wcslen" | "wcsnlen" => rt.length(name)?,
            "strcmp" | "strncmp" | "memchr" | "strchr" | "strncpy" => rt.string(name)?,
            "memcmp" => rt.compare_bytes()?,
            "floor" | "trunc" => {
                // Win64 passes and returns doubles in the low half of XMM0.
                // Guest math error handlers and FP exceptions are not emulated.
                let value = f64::from_bits(cpu::win64_double_bits(0));
                check(!value.is_nan(), "unsupported UCRT NaN rounding")?;
                let rounded = if name == "floor" {
                    value.floor()
                } else {
                    value.trunc()
                };
                cpu::win64_return_double(rounded.to_bits());
                0
            }
            "__intrinsic_setjmp" | "__intrinsic_setjmpex" | "longjmp" => {
                return self.jump(sp, name == "longjmp");
            }
            "_isctype_l" | "_tolower_l" | "_toupper_l" | "tolower" | "toupper" => rt.ctype(name)?,
            "_mbtowc_l" | "wcrtomb" | "wcrtomb_s" => rt.single_byte(name, sp)?,
            "_strtoi64_l" | "_strtoui64_l" => rt.integer64(name == "_strtoi64_l")?,
            name if crt_locale::NAMES.contains(&name) => rt.locale_call(name)?,
            "__stdio_common_vfprintf" | "__stdio_common_vsprintf" => {
                self.crt_format(io, name, sp)?
            }
            "TlsAlloc" => {
                if let Some(i) = rt.tls.iter().position(Option::is_none) {
                    #[cfg(feature = "kapp")]
                    store(self.desktop.teb + 0x1480 + i as u64 * 8, 0)?;
                    rt.tls[i] = Some(0);
                    i as u64
                } else {
                    self.error = 8;
                    u64::from(u32::MAX)
                }
            }
            "TlsGetValue" | "TlsSetValue" | "TlsFree" => {
                let Some(slot) = rt.tls.get_mut(first as usize).filter(|s| s.is_some()) else {
                    return self.fail(sp, 87);
                };
                match name {
                    "TlsGetValue" => {
                        self.error = 0;
                        #[cfg(feature = "kapp")]
                        {
                            qword(self.desktop.teb + 0x1480 + first as u64 * 8)?
                        }
                        #[cfg(not(feature = "kapp"))]
                        {
                            slot.unwrap()
                        }
                    }
                    "TlsSetValue" => {
                        #[cfg(feature = "kapp")]
                        store(self.desktop.teb + 0x1480 + first as u64 * 8, b)?;
                        *slot = Some(b);
                        1
                    }
                    _ => {
                        #[cfg(feature = "kapp")]
                        store(self.desktop.teb + 0x1480 + first as u64 * 8, 0)?;
                        *slot = None;
                        1
                    }
                }
            }
            name if name.ends_with("CriticalSection") || name.ends_with("SRWLockExclusive") => {
                rt.lock(name, a)?
            }
            "WakeAllConditionVariable" => {
                // libc++ publishes call_once completion by broadcasting.
                // An empty Win64 queue has the static initializer value.
                // Waiting and thread creation are unavailable: accept only
                // that representation in aligned, writable guest storage.
                check(
                    a != 0 && a.is_multiple_of(8),
                    "invalid condition variable address",
                )?;
                check(
                    qword(a)? == 0 && !rt.critical.contains_key(&a) && !rt.exclusive.contains(&a),
                    "nonempty or invalid condition variable",
                )?;
                store(a, 0)?;
                0 // void; there are no waiters to schedule
            }
            _ => self.crt_stdio(io, name)?,
        };
        self.complete(sp, result)
    }
}
