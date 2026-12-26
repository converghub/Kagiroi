//! Select the immutable copy of the exact guest-built serde derive dependency.
//! Cargo still selects and builds the unit. The signed GNU rustc consumes it.
#[cfg(kagiroi_declared_serde)]
extern crate serde_derive;
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const SEED_RUSTC: &str = "/opt/kagiroi/rust/bin/rustc";
const CODEGEN_PATH: &str = "/opt/kagiroi/rust/bin";
const MACROS: &str = "/opt/kagiroi/s3-proc-macros";
const TARGET: &str = "/tmp/k237-s3/target";
const HOST_DEPENDENCY_DIRS: [&str; 2] = [
    "/tmp/k237-s3/target/dev-fast/deps",
    "/tmp/k237-s3/recovery/dev-fast/deps",
];

#[cfg(any(kagiroi_workspace_snapshot, test))]
mod snapshot {
    use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr};

    const ALIGNMENT: usize = 64 * 1024;
    const WINDOW: usize = 8 * 1024 * 1024;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }

    struct Window {
        address: *mut c_void,
        len: usize,
    }

    impl Window {
        fn read(file: &File, offset: usize, len: usize) -> io::Result<Option<Self>> {
            // The S3 workspace takes a fixed private snapshot. The comparison
            // peer is the immutable seed. Native tests exclusively own both files.
            const PROT_READ: i32 = 1;
            const MAP_PRIVATE: i32 = 2;
            let address = unsafe {
                mmap(
                    ptr::null_mut(),
                    len,
                    PROT_READ,
                    MAP_PRIVATE,
                    file.as_raw_fd(),
                    offset as i64,
                )
            };
            if address as isize == -1 {
                let error = io::Error::last_os_error();
                // A large mapping is optional. The open files can still be
                // compared with small reads when there is no snapshot space.
                if matches!(error.raw_os_error(), Some(38 | 95))
                    || matches!(
                        error.kind(),
                        io::ErrorKind::Unsupported
                            | io::ErrorKind::OutOfMemory
                            | io::ErrorKind::WouldBlock
                    )
                {
                    return Ok(None);
                }
                return Err(error);
            }
            let window = Self { address, len };
            if address.is_null() {
                return Err(io::Error::other("null compiler input mapping"));
            }
            Ok(Some(window))
        }

        fn bytes(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.address.cast(), self.len) }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                munmap(self.address, self.len);
            }
        }
    }

    // None denotes a content mismatch. On unsupported mappings return the
    // verified prefix so the caller can compare every remaining byte by read.
    pub(super) fn equal_prefix(
        first: &File,
        second: &File,
        bytes: usize,
    ) -> io::Result<Option<usize>> {
        let aligned = bytes / ALIGNMENT * ALIGNMENT;
        let mut offset = 0;
        while offset < aligned {
            let len = (aligned - offset).min(WINDOW);
            let Some(left) = Window::read(first, offset, len)? else {
                break;
            };
            let Some(right) = Window::read(second, offset, len)? else {
                break;
            };
            if left.bytes() != right.bytes() {
                return Ok(None);
            }
            offset += len;
        }
        Ok(Some(offset))
    }
}

fn same_bytes(first: &Path, second: &Path) -> io::Result<bool> {
    let open = |p: &Path| -> io::Result<fs::File> {
        if !fs::symlink_metadata(p)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "non-regular compiler input",
            ));
        }
        fs::File::open(p)
    };
    let mut first = open(first)?;
    let mut second = open(second)?;
    let bytes = first.metadata()?.len();
    if bytes < 64 || bytes > 24 << 20 || second.metadata()?.len() != bytes {
        return Ok(false);
    }
    let mut remaining = bytes;
    #[cfg(any(kagiroi_workspace_snapshot, test))]
    {
        use std::io::{Seek, SeekFrom};
        let Some(compared) = snapshot::equal_prefix(&first, &second, bytes as usize)? else {
            return Ok(false);
        };
        if compared != 0 {
            first.seek(SeekFrom::Start(compared as u64))?;
            second.seek(SeekFrom::Start(compared as u64))?;
            remaining -= compared as u64;
        }
    }
    let mut left = [0; 8192];
    let mut right = [0; 8192];
    while remaining != 0 {
        let n = remaining.min(left.len() as u64) as usize;
        first.read_exact(&mut left[..n])?;
        second.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(first.read(&mut left[..1])? == 0
        && second.read(&mut right[..1])? == 0
        && first.metadata()?.len() == bytes
        && second.metadata()?.len() == bytes)
}

fn projected(arg: &str) -> io::Result<Option<String>> {
    let Some(path) = arg.strip_prefix("serde_derive=") else {
        return Ok(None);
    };
    let source = Path::new(path);
    let Some(name) = source.file_name().and_then(|n| n.to_str()) else {
        return Ok(None);
    };
    if !(source.starts_with(TARGET) || source.starts_with("/tmp/k237-s3/recovery"))
        || source.parent().and_then(Path::file_name) != Some("deps".as_ref())
    {
        return Ok(None);
    }
    let Some(tag) = name
        .strip_prefix("libserde_derive-")
        .and_then(|s| s.strip_suffix(".so"))
    else {
        return Ok(None);
    };
    if tag.len() != 16
        || !tag
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Ok(None);
    }
    let fixed: PathBuf = Path::new(MACROS).join(name);
    match same_bytes(source, &fixed) {
        Ok(true) => {
            // Cargo only starts a direct --extern consumer after its producer exits.
            // Unrelated parallel units must not inspect the linker's partial output.
            let marker = source.with_extension("kagiroi-projected");
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&marker)
            {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && published(&marker)? => {}
                Err(e) => return Err(e),
            }
            Ok(Some(format!("serde_derive={}", fixed.display())))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && !cfg!(kagiroi_declared_serde) => Ok(None),
        Ok(false) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fixed serde derive bytes differ from the fresh Cargo unit",
        )),
        Err(e) => Err(e),
    }
}

fn published(marker: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(marker) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid macro publication",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn has_extern(args: &[OsString]) -> bool {
    args.iter()
        .any(|arg| arg == "--extern" || arg.as_encoded_bytes().starts_with(b"--extern="))
}

fn transitive_dependency_dir(args: &[OsString]) -> Option<&'static str> {
    // Cargo passes its direct dependencies as externs. A leaf unit can use the
    // signed sysroot alone and has no dependency whose metadata needs a macro.
    let target = args.windows(2).any(|w| {
        w[0] == "--target"
            && (w[1] == "aarch64-unknown-linux-gnu" || w[1] == "aarch64-unknown-none")
    });
    if !has_extern(args) || !target {
        return None;
    }
    HOST_DEPENDENCY_DIRS.into_iter().find(|path| {
        let spelling = format!("dependency={path}");
        args.windows(2)
            .any(|w| w[0] == "-L" && w[1].to_str() == Some(&spelling))
    })
}

/// rustc locates a transitive crate from its metadata hash and dependency
/// search paths. An explicit --extern only selects the direct dependency.
fn transitive_derive(args: &[OsString]) -> io::Result<bool> {
    let Some(name) = option_env!("KAGIROI_DECLARED_SERDE_FILE") else {
        return Ok(false);
    };
    let Some(deps) = transitive_dependency_dir(args) else {
        return Ok(false);
    };
    let fresh = Path::new(deps).join(name);
    let fixed = Path::new(MACROS).join(name);
    verified_transitive(&fresh, &fixed)
}

fn verified_transitive(fresh: &Path, fixed: &Path) -> io::Result<bool> {
    if !published(&fresh.with_extension("kagiroi-projected"))? {
        return Ok(false);
    }
    match same_bytes(fresh, fixed) {
        Ok(true) => Ok(true),
        Ok(false) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "transitive serde derive differs from the declared crate",
        )),
        Err(e) => Err(e),
    }
}

// Cargo's compact metadata option also reaches native dependencies of a
// cross-build. Their crate hashes are part of the GNU proc-macro compiled
// against them. Give that host graph the same layout on every invocation.
fn keep_host_metadata_embedded(args: &mut [OsString]) -> bool {
    if !args.windows(2).any(|p| {
        p[0] == "--out-dir"
            && p[1]
                .to_str()
                .is_some_and(|dir| HOST_DEPENDENCY_DIRS.contains(&dir))
    }) || args
        .iter()
        .any(|arg| arg == "--target" || arg.as_encoded_bytes().starts_with(b"--target="))
    {
        return false;
    }
    let mut changed = false;
    for i in 0..args.len() {
        let value = match args[i].to_str() {
            Some("embed-metadata=no") if i > 0 && args[i - 1] == "-Z" => "embed-metadata=yes",
            Some("-Zembed-metadata=no") => "-Zembed-metadata=yes",
            _ => continue,
        };
        args[i] = value.into();
        changed = true;
    }
    changed
}

fn parallel_service_library(args: &mut Vec<OsString>, orchestrator: bool) -> bool {
    let (name, feature, source, absolute) = if orchestrator {
        (
            "orchestratoros",
            r#"feature="embed-display-kex""#,
            "libraryOS/orchestratoros/src/lib.rs",
            "/tmp/k237-s3/checkout/libraryOS/orchestratoros/src/lib.rs",
        )
    } else {
        (
            "linux_compat",
            r#"feature="linux-compat-server""#,
            "libraryOS/linux_compat/src/lib.rs",
            "/tmp/k237-s3/checkout/libraryOS/linux_compat/src/lib.rs",
        )
    };
    let pair = |flag: &str, value: &str| args.windows(2).any(|w| w[0] == flag && w[1] == value);
    if !(pair("--target", "aarch64-unknown-none")
        && pair("--crate-name", name)
        && (pair("--crate-type", "lib") || pair("--crate-type", "rlib"))
        && pair("--cfg", feature)
        && args.iter().any(|a| a == source || a == absolute))
    {
        return false;
    }
    enable_four_workers(args);
    true
}

fn parallel_base_library(args: &mut Vec<OsString>) -> bool {
    let pair = |flag: &str, value: &str| args.windows(2).any(|w| w[0] == flag && w[1] == value);
    if !pair("--target", "aarch64-unknown-none")
        || !(pair("--crate-type", "lib") || pair("--crate-type", "rlib"))
    {
        return false;
    }
    let selected = [
        (
            "abi",
            "abi/src/lib.rs",
            "/tmp/k237-s3/checkout/abi/src/lib.rs",
        ),
        (
            "libos_common",
            "libraryOS/common/src/lib.rs",
            "/tmp/k237-s3/checkout/libraryOS/common/src/lib.rs",
        ),
    ]
    .iter()
    .any(|(name, relative, absolute)| {
        pair("--crate-name", name) && args.iter().any(|a| a == *relative || a == *absolute)
    });
    if selected {
        enable_four_workers(args);
    }
    selected
}

fn enable_four_workers(args: &mut Vec<OsString>) {
    args.retain(|a| a != "-Zthreads=1" && a != "-Zno-parallel-backend");
    if !args.iter().any(|a| a == "-Zthreads=4") {
        args.push("-Zthreads=4".into());
    }
}

fn adjust_inputs(args: &mut Vec<OsString>) -> io::Result<bool> {
    let mut changed = keep_host_metadata_embedded(args);
    if env::var_os("KAGIROI_S3_BASE_LIBRARY_WORKERS").as_deref() == Some("4".as_ref()) {
        changed |= parallel_base_library(args);
    }
    if env::var_os("KAGIROI_S3_LINUX_COMPAT_WORKERS").as_deref() == Some("4".as_ref()) {
        changed |= parallel_service_library(args, false);
    }
    if env::var_os("KAGIROI_S3_ORCHESTRATOR_WORKERS").as_deref() == Some("4".as_ref()) {
        changed |= parallel_service_library(args, true);
    }
    // Cargo build can compile StorageOS alongside the other base programs.
    // Supply its existing linker script only to that exact freestanding bin.
    const STORAGE_SCRIPT: &str =
        "-Clink-arg=-T/tmp/k237-s3/checkout/libraryOS/storageos/linker-aarch64.ld";
    if args
        .windows(2)
        .any(|w| w[0] == "--target" && w[1] == "aarch64-unknown-none")
        && args
            .windows(2)
            .any(|w| w[0] == "--crate-name" && w[1] == "storageos")
        && args
            .windows(2)
            .any(|w| w[0] == "--crate-type" && w[1] == "bin")
        && args.iter().any(|a| a == "libraryOS/storageos/src/main.rs")
        && !args.iter().any(|a| a == STORAGE_SCRIPT)
    {
        args.push(STORAGE_SCRIPT.into());
        changed = true;
    }
    // The fixed GNU profile supplies CRT startup explicitly for executables.
    // A proc-macro is a library loaded into rustc and has no process entry.
    if args
        .windows(2)
        .any(|w| w[0] == "--crate-type" && w[1] == "proc-macro")
    {
        let previous = args.len();
        args.retain(|arg| {
            arg != "-Clink-arg=/usr/lib/aarch64-linux-gnu/Scrt1.o"
                && arg != "-Clink-arg=--dynamic-linker=/lib/ld-linux-aarch64.so.1"
        });
        changed |= args.len() != previous;
    }
    for idx in 1..args.len() {
        if args[idx - 1] == "--extern"
            && let Some(arg) = args[idx].to_str()
            && let Some(replacement) = projected(arg)?
        {
            args[idx] = replacement.into();
            changed = true;
        }
    }
    if transitive_derive(args)? {
        args.push(format!("-Ldependency={MACROS}").into());
        changed = true;
    }
    Ok(changed)
}

fn response_file(output: PathBuf, args: &[OsString]) -> io::Result<OsString> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&output)?;
    // Each private-volume write replaces a disk page, even for a lone newline.
    let mut response = io::BufWriter::new(file);
    for arg in args {
        let text = arg.to_str().ok_or(io::ErrorKind::InvalidData)?;
        if text.contains(['\n', '\r', '\0']) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        writeln!(response, "{text}")?;
    }
    response.flush()?;
    Ok(format!("@{}", output.display()).into())
}

const GENERATOR: &str = "kagiroi_guest_codegen";
const GENERATOR_SOURCE: &str = "tools/guest_image_pack/src/bin/kagiroi_guest_codegen.rs";
const GENERATOR_DEPS: &str = "/tmp/k237-s3/target/aarch64-unknown-linux-gnu/dev-fast/deps";
const IMAGE_DEPS: &str = "/tmp/k237-s3/target/aarch64-unknown-none/dev-fast/deps";
const RECOVERY_DEPS: &str = "/tmp/k237-s3/recovery/aarch64-unknown-none/dev-fast/deps";

// These final binaries embed other programs or build the OS runtime. Reap
// code generation before rustc forks the linker with a private address space.
const IMAGE_BINARIES: [(&str, &str); 4] = [
    ("displayos", "libraryOS/displayos/src/main.rs"),
    ("orchestratoros", "libraryOS/orchestratoros/src/main.rs"),
    (
        "linux_compat_guest",
        "libraryOS/linux_compat_guest_app/src/main.rs",
    ),
    ("kagiroi_kernel", "kernel/src/main.rs"),
];

const BUILD_SCRIPT: &str = "build_script_build";
const SCRIPT_DIRS: [&str; 2] = [
    "/tmp/k237-s3/target/dev-fast/build",
    "/tmp/k237-s3/recovery/dev-fast/build",
];

fn build_script(args: &[OsString]) -> bool {
    args.windows(2)
        .any(|pair| pair[0] == "--crate-name" && pair[1] == BUILD_SCRIPT)
}

fn leaf_build_script(args: &[OsString]) -> bool {
    build_script(args) && !has_extern(args)
}

fn prepare_cargo_binary(args: &mut Vec<OsString>) -> io::Result<Option<(usize, PathBuf)>> {
    let value = |flag: &str| {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .and_then(|pair| pair[1].to_str())
    };
    let generator = args.iter().position(|arg| arg == GENERATOR_SOURCE);
    let image = IMAGE_BINARIES.iter().find(|(name, _)| {
        value("--crate-name") == Some(*name)
            && value("--target") == Some("aarch64-unknown-none")
            && value("--crate-type") == Some("bin")
    });
    if generator.is_none() && image.is_none() && value("--crate-name") != Some(BUILD_SCRIPT) {
        return Ok(None);
    }
    let suffix = args.windows(2).find_map(|pair| {
        (pair[0] == "-C")
            .then(|| pair[1].to_str()?.strip_prefix("extra-filename=-"))
            .flatten()
    });
    let Some(suffix) = suffix.filter(|s| {
        s.len() == 16
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) else {
        return Err(io::Error::other("missing Cargo binary filename"));
    };
    let directory = Path::new(value("--out-dir").unwrap_or_default());
    if value("--crate-type") != Some("bin") || !args.iter().any(|v| v == "--emit=dep-info,link") {
        return Err(io::Error::other("unexpected Cargo binary invocation"));
    }
    let (source, name) = if let Some(source) = generator {
        if value("--crate-name") != Some(GENERATOR)
            || value("--target") != Some("aarch64-unknown-linux-gnu")
            || directory != Path::new(GENERATOR_DEPS)
        {
            return Err(io::Error::other("unexpected Cargo generator invocation"));
        }
        (source, GENERATOR)
    } else if let Some(&(name, entry)) = image {
        let source = args.iter().position(|arg| arg == entry);
        if directory != Path::new(IMAGE_DEPS)
            && !(name == "orchestratoros" && directory == Path::new(RECOVERY_DEPS))
        {
            return Err(io::Error::other("unexpected Cargo image directory"));
        }
        (
            source.ok_or_else(|| io::Error::other("missing Cargo image source"))?,
            name,
        )
    } else {
        // Native Cargo build scripts have no --target and live in the package's
        // hash-qualified build directory. Other crate types do not use this path.
        let owner = directory
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit_once('-'));
        if value("--target").is_some()
            || !SCRIPT_DIRS
                .iter()
                .any(|p| directory.parent() == Some(Path::new(p)))
            || !matches!(owner, Some((name, hash)) if !name.is_empty() && hash == suffix)
        {
            return Err(io::Error::other("unexpected Cargo build-script directory"));
        }
        let mut sources = args.iter().enumerate().filter(|(_, arg)| {
            Path::new(arg)
                .file_name()
                .is_some_and(|name| name == "build.rs")
                && arg
                    .to_str()
                    .is_some_and(|v| !v.starts_with('-') && !v.contains('='))
        });
        let Some((source, _)) = sources.next() else {
            return Err(io::Error::other("missing Cargo build-script source"));
        };
        if sources.next().is_some() {
            return Err(io::Error::other("ambiguous Cargo build-script source"));
        }
        (source, BUILD_SCRIPT)
    };
    let output = directory.join(format!("{name}-{suffix}"));
    if name == "displayos" {
        // The validated bare-metal input above is the only root affected by
        // this Cargo build. All of its library dependencies keep their flags.
        match env::var_os("KAGIROI_S3_DISPLAY_WORKERS").as_deref() {
            None => {}
            Some(n) if n == "2" => args.push("-Zthreads=2".into()),
            Some(n) if n == "4" => args.push("-Zthreads=4".into()),
            Some(_) => return Err(io::Error::other("invalid DisplayOS worker count")),
        }
    }
    if name == BUILD_SCRIPT {
        // Cargo runs these GNU helpers with the signed sysroot in its library
        // search path. A shared std avoids passing its static archives to lld.
        args.push("-Cprefer-dynamic".into());
    }
    Ok(Some((source, output)))
}

enum CompilerArgs {
    Direct(Vec<OsString>),
    Response(OsString),
}

impl CompilerArgs {
    fn command(&self, program: &Path) -> Command {
        let mut cmd = Command::new(program);
        match self {
            Self::Direct(args) => cmd.args(args),
            Self::Response(file) => cmd.arg(file),
        };
        cmd
    }
}

// Only after prepare_cargo_binary validated the native build.rs unit. Bound
// both final argv lists including rustc and NULs. Even with the environment,
// execfn and 8-byte pointers each stays below 13 KiB (64 KiB compat slot,
// at least 128 KiB in linux_libos::loader).
fn short_script_args(args: &[OsString]) -> bool {
    has_extern(args) && bounded_script_argv(args)
}

fn bounded_script_argv(args: &[OsString]) -> bool {
    if args.len() >= 64 || !build_script(args) {
        return false;
    }
    let mut bytes = SEED_RUSTC.len() + 1;
    for arg in args {
        let Some(text) = arg.to_str() else {
            return false;
        };
        // rustc expands a leading @ only at the outer level. Never turn
        // literal response-file contents into another file read.
        if text.is_empty()
            || text.starts_with('@')
            || text.len() >= 256
            || text.contains(['\0', '\r', '\n'])
        {
            return false;
        }
        bytes += text.len() + 1;
        if bytes > 2048 {
            return false;
        }
    }
    true
}

fn small_script_env(environment: impl IntoIterator<Item = (OsString, OsString)>) -> bool {
    // Codegen replaces PATH. The subsequent link inherits the original.
    let mut count = 1;
    let mut bytes = "PATH=".len() + CODEGEN_PATH.len() + 1;
    for (name, value) in environment {
        if name == "PATH" {
            bytes += value.len().saturating_sub(CODEGEN_PATH.len());
        } else {
            count += 1;
            bytes += name.len() + value.len() + 2;
        }
        if count > 256 || bytes > 8192 {
            return false;
        }
    }
    true
}

// rustc places its .rlink in --out-dir and serializes its final output names
// into that file. Only the binary and dep-info belong to Cargo's unit.
fn stage_cargo_link<E>(
    args: &[OsString],
    source: usize,
    binary: &Path,
    scratch: &Path,
    environment: impl FnOnce() -> E,
) -> io::Result<(CompilerArgs, CompilerArgs, PathBuf)>
where
    E: IntoIterator<Item = (OsString, OsString)>,
{
    let binary_name = binary.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let binary_path = binary.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    if binary_path.contains(',') {
        return Err(io::Error::other("invalid Cargo output for --emit"));
    }
    let mut compile = args.to_vec();
    let out_dir = compile
        .windows(2)
        .position(|pair| pair[0] == "--out-dir")
        .ok_or(io::ErrorKind::InvalidInput)?;
    let emit = compile
        .iter()
        .position(|arg| arg == "--emit=dep-info,link")
        .ok_or(io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new().mode(0o700).create(scratch)?;
    compile[out_dir + 1] = scratch.as_os_str().into();
    compile[emit] = format!(
        "--emit=dep-info={},link={binary_path}",
        binary.with_extension("d").display()
    )
    .into();
    let parallel_codegen = (args[source] == "kernel/src/main.rs"
        || args[source] == "libraryOS/displayos/src/main.rs")
        && args
            .iter()
            .any(|arg| arg == "-Zthreads=2" || arg == "-Zthreads=4");
    if parallel_codegen {
        // This rustc switch has no negative spelling. Drop it only from the
        // selected binary's code-generation command; Cargo owns the worker slots.
        compile.retain(|arg| arg != "-Zno-parallel-backend" && arg != "-Zthreads=1");
    }
    compile.push("-Zno-link".into());
    let intermediate = scratch.join(binary_name).with_extension("rlink");
    let mut link = args.to_vec();
    link[source] = intermediate.as_os_str().into();
    if parallel_codegen {
        link.retain(|arg| arg != "-Zthreads=2" && arg != "-Zthreads=4");
    }
    link.push("-Zlink-only".into());
    if Path::new(&args[source]).ends_with("build.rs")
        && short_script_args(&compile)
        && short_script_args(&link)
        && small_script_env(environment())
    {
        return Ok((
            CompilerArgs::Direct(compile),
            CompilerArgs::Direct(link),
            intermediate,
        ));
    }
    let compile = response_file(scratch.join("compile.args"), &compile)?;
    let link = response_file(scratch.join("link.args"), &link)?;
    Ok((
        CompilerArgs::Response(compile),
        CompilerArgs::Response(link),
        intermediate,
    ))
}

fn compiled_link_command(
    program: &Path,
    compile: &CompilerArgs,
    link: &CompilerArgs,
    intermediate: &Path,
    output: &Path,
) -> io::Result<Command> {
    let mode = match compile {
        CompilerArgs::Direct(_) => "direct",
        CompilerArgs::Response(_) => "response",
    };
    let mut child = compile.command(program).env("PATH", CODEGEN_PATH).spawn()?;
    let pid = child.id();
    let status = child.wait().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("wait for child pid={pid} args={mode}: {e}"),
        )
    })?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "guest compiler code generation failed: child pid={pid} args={mode}: {status}"
        )));
    }
    let receipt = fs::symlink_metadata(intermediate)?;
    if !receipt.is_file() || receipt.len() == 0 {
        return Err(io::Error::other("missing fresh compiler link input"));
    }
    match fs::symlink_metadata(output) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(link.command(program)),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "binary appeared before final link",
        )),
    }
}

// The native kernel embeds this service after llvm-objcopy --strip-debug.
// Finish the Cargo output with that same projection before Cargo publishes
// the ELF to the packer. A second projection during embedding is idempotent.
fn orchestrator_embed_command(
    mut link: Command,
    binary: &Path,
    objcopy: &Path,
) -> io::Result<Command> {
    let status = link.status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "OrchestratorOS link failed: {status}"
        )));
    }
    let output = fs::symlink_metadata(binary)?;
    if !output.is_file() || output.len() == 0 {
        return Err(io::Error::other("missing linked OrchestratorOS ELF"));
    }
    let mut finish = Command::new(objcopy);
    finish.arg("--strip-debug").arg(binary);
    Ok(finish)
}

// The guest supervisor inherits Cargo's streams, reaps code generation and
// becomes the final signed compiler process. A successful exec never returns.
fn prepare_cargo_unit(args: &mut Vec<OsString>) -> io::Result<bool> {
    let changed = adjust_inputs(args)?;
    let Some((source, binary)) = prepare_cargo_binary(args)? else {
        return Ok(changed);
    };
    // Cargo can legitimately recompile a helper within the same private target.
    // In that case the ordinary compiler rebuilds it without reading an old rlink.
    match fs::symlink_metadata(&binary) {
        Ok(entry) if entry.is_file() && build_script(args) => {
            return Ok(true);
        }
        Ok(_) => return Err(io::Error::other("Cargo binary output already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // With the shared GNU std and no Cargo build dependencies, rustc can
    // compile and link the helper in its ordinary invocation.
    if leaf_build_script(args) {
        return Ok(true);
    }
    let scratch = Path::new("/tmp/k237-s3/tmp").join(format!("cargo-link-{}", std::process::id()));
    let (compile, link, intermediate) =
        stage_cargo_link(args, source, &binary, &scratch, env::vars_os)?;
    let mut finish = compiled_link_command(
        Path::new(SEED_RUSTC),
        &compile,
        &link,
        &intermediate,
        &binary,
    )?;
    if args[source] == "libraryOS/orchestratoros/src/main.rs"
        && binary.parent() == Some(Path::new(IMAGE_DEPS))
    {
        finish = orchestrator_embed_command(
            finish,
            &binary,
            Path::new("/opt/kagiroi/rust/bin/llvm-objcopy"),
        )?;
    }
    let error = enter_prepared_image(&mut finish);
    Err(io::Error::new(
        error.kind(),
        format!("finish Cargo binary: {error}"),
    ))
}

// Cargo may retry a long rustc invocation using one UTF-8 argument per line.
// Only the fixed job's Cargo response file is read. Keep the original intact.
fn cargo_response(directory: &Path, source: &Path) -> io::Result<Option<OsString>> {
    const MAX: u64 = 64 * 1024;
    if source.parent() != Some(directory)
        || !source
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("cargo-argfile."))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unrecognized Cargo response file",
        ));
    }
    let named = fs::symlink_metadata(source)?;
    let file = fs::File::open(source)?;
    let held = file.metadata()?;
    if !named.is_file()
        || held.dev() != named.dev()
        || held.ino() != named.ino()
        || held.len() > MAX
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Cargo response input",
        ));
    }
    let mut raw = String::new();
    file.take(MAX + 1).read_to_string(&mut raw)?;
    if raw.len() as u64 != held.len() || raw.contains(['\r', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Cargo response input changed",
        ));
    }
    let mut args: Vec<OsString> = raw.split_terminator('\n').map(Into::into).collect();
    let changed = prepare_cargo_unit(&mut args)?;
    if !changed {
        return Ok(None);
    }
    let output = directory.join(format!(
        "{}.{}.args",
        source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(io::ErrorKind::InvalidInput)?,
        std::process::id()
    ));
    response_file(output, &args).map(Some)
}

fn direct_cargo_input<E>(
    directory: &Path,
    args: &mut Vec<OsString>,
    environment: impl FnOnce() -> E,
) -> io::Result<()>
where
    E: IntoIterator<Item = (OsString, OsString)>,
{
    prepare_cargo_unit(args)?;
    if leaf_build_script(args) {
        // Cargo already passed this unit directly. Recheck after adding
        // -Cprefer-dynamic. Short GNU helpers need no temporary argument
        // file and still use a single invocation with Cargo's output paths.
        if bounded_script_argv(args) && small_script_env(environment()) {
            return Ok(());
        }
        let path = directory.join(format!("cargo-build-script-{}.args", std::process::id()));
        let file = response_file(path, args)?;
        args.clear();
        args.push(file);
    }
    Ok(())
}

fn compiler_command() -> io::Result<Command> {
    // Cargo's documented wrapper contract passes the selected compiler first.
    let mut command = env::args_os().skip(1);
    let compiler = command.next().ok_or(io::ErrorKind::InvalidInput)?;
    if compiler != "rustc" && compiler != SEED_RUSTC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected Cargo compiler",
        ));
    }
    let mut args: Vec<_> = command.collect();
    let directory = Path::new("/tmp/k237-s3/tmp");
    if let [arg] = args.as_slice()
        && let Some(path) = arg.to_str().and_then(|s| s.strip_prefix('@'))
    {
        if let Some(updated) = cargo_response(directory, Path::new(path))? {
            args[0] = updated;
        }
    } else {
        direct_cargo_input(directory, &mut args, env::vars_os)?;
    }
    let mut compiler = Command::new(SEED_RUSTC);
    compiler.args(args);
    Ok(compiler)
}

// A successful exec replaces this process and cannot return here. Only
// EBUSY returned to the original image permits waiting for the handoff.
// Never repeat argument preparation, a child invocation, or a completed link.
fn enter_prepared_image(command: &mut Command) -> io::Error {
    exec_after_busy(|| command.exec(), std::thread::sleep)
}

fn exec_after_busy(
    mut exec: impl FnMut() -> io::Error,
    mut wait: impl FnMut(std::time::Duration),
) -> io::Error {
    const LINUX_EBUSY: i32 = 16;
    let mut error = exec();
    for millis in [1, 4, 16] {
        if error.raw_os_error() != Some(LINUX_EBUSY) {
            break;
        }
        wait(std::time::Duration::from_millis(millis));
        error = exec();
    }
    error
}

fn main() -> ExitCode {
    let (operation, error) = match compiler_command() {
        Ok(mut compiler) => ("exec", enter_prepared_image(&mut compiler)),
        Err(error) => ("input", error),
    };
    eprintln!(
        "guest compiler {operation} pid={}: {error}",
        std::process::id()
    );
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_waits_only_for_a_refused_handoff_and_stops_at_the_bound() {
        for (errors, pauses, last) in [
            (vec![16, 16, 16, 16], vec![1, 4, 16], 16),
            (vec![16, 13], vec![1], 13),
            (vec![13], vec![], 13),
            (vec![2], vec![], 2),
            (vec![11], vec![], 11),
            (vec![4], vec![], 4),
        ] {
            let mut errors = errors.into_iter();
            let mut waited = Vec::new();
            let result = exec_after_busy(
                || io::Error::from_raw_os_error(errors.next().unwrap()),
                |duration| waited.push(duration.as_millis()),
            );
            assert_eq!(result.raw_os_error(), Some(last));
            assert_eq!(errors.next(), None);
            assert_eq!(waited, pauses);
        }
        let unknown = exec_after_busy(
            || io::Error::other("unknown"),
            |_| panic!("unexpected wait"),
        );
        assert_eq!(unknown.raw_os_error(), None);
    }

    #[test]
    fn link_requires_its_successful_child_and_fresh_regular_intermediate() {
        let root = std::env::temp_dir().join(format!("kagiroi-rlink-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let input = root.join("input.rlink");
        let output = root.join("image");
        let tool = root.join("compiler");
        use std::os::unix::fs::PermissionsExt;
        fs::write(
            &tool,
            br#"#!/bin/sh
root=${0%/*}
case "$1" in
 fail) exit 9 ;;
 child-fail) echo $$ >> "$root/pids"; exit 9 ;;
 absent) exit 0 ;;
 empty) : > "$root/input.rlink" ;;
 compile) echo compiling > "$root/trace"; echo data > "$root/input.rlink" ;;
 link) echo linking >> "$root/trace"; echo final > "$root/image" ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        let run = |phase: &str| {
            compiled_link_command(
                &tool,
                &CompilerArgs::Direct(vec![phase.into()]),
                &CompilerArgs::Direct(vec!["link".into()]),
                &input,
                &output,
            )
        };
        assert!(run("fail").is_err());
        let error = run("child-fail").unwrap_err();
        let child = fs::read_to_string(root.join("pids"))
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        assert_ne!(child, std::process::id());
        assert_eq!(
            error.to_string(),
            format!(
                "guest compiler code generation failed: child pid={child} args=direct: exit status: 9"
            )
        );
        fs::remove_file(root.join("pids")).unwrap();
        assert!(run("absent").is_err());
        assert!(run("empty").is_err());
        let mut link = run("compile").unwrap();
        assert!(!output.exists());
        assert!(link.status().unwrap().success());
        assert_eq!(
            fs::read_to_string(root.join("trace")).unwrap(),
            "compiling\nlinking\n"
        );
        assert_eq!(fs::read_to_string(&output).unwrap(), "final\n");
        assert!(run("absent").is_err());
        let mut failing_link = Command::new(&tool);
        failing_link.arg("fail");
        assert!(orchestrator_embed_command(failing_link, &output, &tool).is_err());
        let mut successful_link = Command::new(&tool);
        successful_link.arg("link");
        let finish = orchestrator_embed_command(successful_link, &output, &tool).unwrap();
        assert_eq!(finish.get_program(), tool.as_os_str());
        assert_eq!(
            finish.get_args().collect::<Vec<_>>(),
            [std::ffi::OsStr::new("--strip-debug"), output.as_os_str()]
        );
        fs::remove_file(&output).unwrap();
        fs::remove_file(&input).unwrap();
        std::os::unix::fs::symlink("/bin/sh", &input).unwrap();
        assert!(run("absent").is_err());
        fs::remove_file(input).unwrap();
        fs::remove_file(tool).unwrap();
        fs::remove_file(root.join("trace")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn only_the_requested_image_codegen_uses_extra_slots() {
        let root = env::temp_dir().join(format!("s3-kernel-threads-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for (i, (source, requested, parallel)) in [
            ("kernel/src/main.rs", 2, true),
            ("kernel/src/main.rs", 4, true),
            ("kernel/src/main.rs", 1, false),
            ("libraryOS/displayos/src/main.rs", 1, false),
            ("libraryOS/displayos/src/main.rs", 2, true),
            ("libraryOS/displayos/src/main.rs", 4, true),
        ]
        .into_iter()
        .enumerate()
        {
            let mut args: Vec<OsString> = [
                source,
                "--out-dir",
                IMAGE_DEPS,
                "--emit=dep-info,link",
                "-Zthreads=1",
                "-Zno-parallel-backend",
                "-Clink-arg=--threads=1",
            ]
            .into_iter()
            .map(Into::into)
            .collect();
            let extra = format!("-Zthreads={requested}");
            if requested > 1 {
                args.push(extra.clone().into());
            }
            let scratch = root.join(i.to_string());
            stage_cargo_link(
                &args,
                0,
                Path::new(IMAGE_DEPS).join("kernel-unit").as_path(),
                &scratch,
                || [],
            )
            .unwrap();
            let compile = fs::read_to_string(scratch.join("compile.args")).unwrap();
            let link = fs::read_to_string(scratch.join("link.args")).unwrap();
            if requested > 1 {
                assert_eq!(compile.lines().any(|s| s == extra), parallel);
            }
            assert_eq!(compile.lines().any(|s| s == "-Zthreads=1"), !parallel);
            assert_eq!(
                compile.lines().any(|s| s == "-Zno-parallel-backend"),
                !parallel
            );
            assert!(link.lines().any(|s| s == "-Zthreads=1"));
            assert!(link.lines().any(|s| s == "-Clink-arg=--threads=1"));
            assert!(
                !link
                    .lines()
                    .any(|s| s == "-Zthreads=2" || s == "-Zthreads=4")
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parallel_consumers_ignore_an_unfinished_link_and_verify_every_published_use() {
        let dir = env::temp_dir().join(format!("s3-macro-ready-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fresh = dir.join("fresh.so");
        let fixed = dir.join("seed.so");
        fs::write(&fixed, [42; 128]).unwrap();
        fs::write(&fresh, [42; 64]).unwrap();
        assert!(!verified_transitive(&fresh, &fixed).unwrap());
        let marker = fresh.with_extension("kagiroi-projected");
        fs::File::create_new(&marker).unwrap();
        assert!(verified_transitive(&fresh, &fixed).is_err());
        fs::write(&fresh, [42; 128]).unwrap();
        assert!(verified_transitive(&fresh, &fixed).unwrap());
        fs::write(&fresh, [24; 128]).unwrap();
        assert!(verified_transitive(&fresh, &fixed).is_err());
        fs::remove_file(&fresh).unwrap();
        assert!(verified_transitive(&fresh, &fixed).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn macro_comparison_checks_each_window_the_tail_and_file_type() {
        use std::os::unix::fs::{FileExt, symlink};
        let dir = env::temp_dir().join(format!("s3-macro-compare-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let left = dir.join("fresh");
        let right = dir.join("seed");
        let data = vec![0x6b; (8 << 20) + (64 << 10) + 37];
        fs::write(&left, &data).unwrap();
        fs::write(&right, &data).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&left).unwrap();
        assert!(same_bytes(&left, &right).unwrap());
        for offset in [0, (8 << 20) - 1, 8 << 20, data.len() - 1] {
            file.write_all_at(&[0xc3], offset as u64).unwrap();
            assert!(!same_bytes(&left, &right).unwrap());
            file.write_all_at(&[0x6b], offset as u64).unwrap();
        }
        file.set_len(70).unwrap();
        assert!(!same_bytes(&left, &right).unwrap());
        fs::write(&right, &data[..70]).unwrap();
        assert!(same_bytes(&left, &right).unwrap());
        let link = dir.join("link");
        symlink(&left, &link).unwrap();
        assert!(same_bytes(&link, &right).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_cargo_units_with_externs_search_for_transitive_macros() {
        let deps = "/tmp/k237-s3/target/dev-fast/deps";
        let mut args: Vec<OsString> = ["--target", "aarch64-unknown-linux-gnu", "-L"]
            .into_iter()
            .map(Into::into)
            .collect();
        args.push(format!("dependency={deps}").into());
        assert_eq!(transitive_dependency_dir(&args), None);
        args.push("--extern=example=libexample.rlib".into());
        assert_eq!(transitive_dependency_dir(&args), Some(deps));
        args.pop();
        args.extend(["--extern".into(), "example=libexample.rmeta".into()]);
        assert_eq!(transitive_dependency_dir(&args), Some(deps));
        args[1] = "unsupported-target".into();
        assert_eq!(transitive_dependency_dir(&args), None);
    }

    #[test]
    fn server_workers_require_the_freestanding_server_library() {
        let args: Vec<OsString> = [
            "--target",
            "aarch64-unknown-none",
            "--crate-name",
            "linux_compat",
            "--crate-type",
            "lib",
            "--cfg",
            r#"feature="linux-compat-server""#,
            "libraryOS/linux_compat/src/lib.rs",
            "-Zthreads=1",
            "-Zno-parallel-backend",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        for (idx, other) in [
            (1, "aarch64-unknown-linux-gnu"),
            (3, "other"),
            (5, "bin"),
            (7, "test"),
            (8, "other.rs"),
        ] {
            let mut unrelated = args.clone();
            unrelated[idx] = other.into();
            assert!(!parallel_service_library(&mut unrelated, false));
        }
        let mut server = args;
        assert!(parallel_service_library(&mut server, false));
        assert!(server.iter().any(|a| a == "-Zthreads=4"));
        assert!(
            !server
                .iter()
                .any(|a| a == "-Zno-parallel-backend" || a == "-Zthreads=1")
        );
    }

    #[test]
    fn only_storageos_freestanding_binary_gets_its_linker_script_once() {
        let args: Vec<OsString> = [
            "--target",
            "aarch64-unknown-none",
            "--crate-name",
            "storageos",
            "--crate-type",
            "bin",
            "libraryOS/storageos/src/main.rs",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        for (index, other) in [
            (1, "aarch64-unknown-linux-gnu"),
            (3, "networkos"),
            (5, "lib"),
            (6, "examples/storageos/main.rs"),
        ] {
            let mut unrelated = args.clone();
            unrelated[index] = other.into();
            assert!(!adjust_inputs(&mut unrelated).unwrap());
        }
        let mut storage = args;
        assert!(adjust_inputs(&mut storage).unwrap());
        assert_eq!(
            storage.last().unwrap(),
            "-Clink-arg=-T/tmp/k237-s3/checkout/libraryOS/storageos/linker-aarch64.ld"
        );
        assert!(!adjust_inputs(&mut storage).unwrap());
    }

    #[test]
    fn native_dependencies_keep_one_metadata_layout_across_target_builds() {
        let mut args: Vec<OsString> = [
            "--out-dir",
            HOST_DEPENDENCY_DIRS[0],
            "--crate-type",
            "lib",
            "--emit=dep-info,metadata,link",
            "-Z",
            "embed-metadata=no",
            "--extern",
            "example=libexample.rlib",
            "--extern",
            "example=libexample.rmeta",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let original = args.clone();
        assert!(adjust_inputs(&mut args).unwrap());
        assert_eq!(args[6], "embed-metadata=yes");
        assert_eq!(args[7..], original[7..]);
        assert!(!adjust_inputs(&mut args).unwrap());
        for target in ["--target", "--target=aarch64-unknown-none"] {
            let mut target_args = original.clone();
            target_args.push(target.into());
            if target == "--target" {
                target_args.push("aarch64-unknown-none".into());
            }
            let expected = target_args.clone();
            assert!(!keep_host_metadata_embedded(&mut target_args));
            assert_eq!(target_args, expected);
        }
        let mut joined: Vec<OsString> = [
            "--out-dir",
            "/tmp/k237-s3/target/aarch64-unknown-none/dev-fast/deps",
            "-Zembed-metadata=no",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        assert!(!keep_host_metadata_embedded(&mut joined));
        joined[1] = HOST_DEPENDENCY_DIRS[1].into();
        assert!(keep_host_metadata_embedded(&mut joined));
        assert_eq!(joined[2], "-Zembed-metadata=yes");
    }

    #[test]
    fn dependency_free_gnu_build_script_keeps_cargos_outputs_in_both_input_forms() {
        let root = env::temp_dir().join(format!("kagiroi-script-unit-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let original = [
            "--crate-name",
            BUILD_SCRIPT,
            "--edition=2021",
            "/opt/kagiroi/s3-probes/serde_core-1.0.228/build.rs",
            "--crate-type",
            "bin",
            "--emit=dep-info,link",
            "-C",
            "extra-filename=-16d3547e9b2a4a2e",
            "--out-dir",
            "/tmp/k237-s3/target/dev-fast/build/serde_core-16d3547e9b2a4a2e",
        ];
        let mut direct: Vec<OsString> = original.iter().map(Into::into).collect();
        for extern_flag in ["--extern", "--extern=version_check=libversion_check.rlib"] {
            let mut dependency = direct.clone();
            dependency.push(extern_flag.into());
            assert!(!leaf_build_script(&dependency));
        }
        let response = root.join("cargo-argfile.serde-core");
        let cargo = original.join("\n") + "\n";
        fs::write(&response, &cargo).unwrap();
        let mut large_environment = direct.clone();
        direct_cargo_input(&root, &mut direct, || []).unwrap();
        let mut expected: Vec<OsString> = original.iter().map(Into::into).collect();
        expected.push("-Cprefer-dynamic".into());
        assert_eq!(direct, expected);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        direct_cargo_input(&root, &mut large_environment, || {
            [("CARGO_OTHER".into(), "x".repeat(8192).into())]
        })
        .unwrap();
        assert_eq!(large_environment.len(), 1);
        let from_response = cargo_response(&root, &response).unwrap().unwrap();
        for arg in [&large_environment[0], &from_response] {
            let name = Path::new(arg.to_str().unwrap().strip_prefix('@').unwrap());
            assert_eq!(name.parent(), Some(root.as_path()));
            assert_eq!(
                fs::read_to_string(name).unwrap(),
                cargo.clone() + "-Cprefer-dynamic\n"
            );
        }
        assert_eq!(fs::read_to_string(response).unwrap(), cargo);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn libc_script_keeps_its_verified_argv_and_checks_the_final_size() {
        let root = env::temp_dir().join(format!("s3-leaf-libc-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let mut input: Vec<OsString> = [
            "--crate-name",
            BUILD_SCRIPT,
            "--edition=2021",
            "/opt/kagiroi/s3-probes/libc-0.2.186/build.rs",
            "--crate-type",
            "bin",
            "--emit=dep-info,link",
            "-C",
            "extra-filename=-3123456789abcdef",
            "--out-dir",
            "/tmp/k237-s3/target/dev-fast/build/libc-3123456789abcdef",
            "--cfg",
            "feature=\"std\"",
            "-Clink-arg=/lib/aarch64-linux-gnu/libc.so.6",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let mut malformed = input.clone();
        malformed[8] = "extra-filename=-incorrect".into();
        assert!(direct_cargo_input(&root, &mut malformed, || []).is_err());
        // The stopped guest's raw file had 56 newline-terminated arguments
        // occupying 1601 bytes, including the adapter's last switch.
        input.resize(55, "--cfg=fixture".into());
        let bytes = |args: &[OsString]| args.iter().map(|s| s.len() + 1).sum::<usize>();
        for field in &mut input[14..22] {
            *field = format!("--cfg={}", "x".repeat(90)).into();
        }
        let extra = 1601 - bytes(&input) - "-Cprefer-dynamic".len() - 1;
        input.last_mut().unwrap().push("x".repeat(extra));
        let mut expected = input.clone();
        expected.push("-Cprefer-dynamic".into());
        assert_eq!((expected.len(), bytes(&expected)), (56, 1601));
        let mut direct = input.clone();
        direct_cargo_input(&root, &mut direct, || []).unwrap();
        assert_eq!(direct, expected);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        input.resize(63, "--cfg=more".into());
        assert!(bounded_script_argv(&input));
        let mut expected = input.clone();
        expected.push("-Cprefer-dynamic".into());
        direct_cargo_input(&root, &mut input, || []).unwrap();
        assert_eq!(input.len(), 1);
        let path = Path::new(input[0].to_str().unwrap().strip_prefix('@').unwrap());
        assert_eq!(path.parent(), Some(root.as_path()));
        let read: Vec<OsString> = fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(Into::into)
            .collect();
        assert_eq!(read, expected);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generator_link_input_keeps_cargos_unit_and_directory() {
        let mut args: Vec<OsString> = [
            "--crate-name",
            GENERATOR,
            GENERATOR_SOURCE,
            "--crate-type",
            "bin",
            "--target",
            "aarch64-unknown-linux-gnu",
            "--out-dir",
            GENERATOR_DEPS,
            "--emit=dep-info,link",
            "-C",
            "extra-filename=-1234567890abcdef",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let (source, binary) = prepare_cargo_binary(&mut args).unwrap().unwrap();
        assert_eq!(args[source], GENERATOR_SOURCE);
        assert!(!args.iter().any(|a| a == "-Cprefer-dynamic"));
        assert_eq!(
            binary,
            Path::new(GENERATOR_DEPS).join("kagiroi_guest_codegen-1234567890abcdef")
        );
        args[8] = "/wrong/output".into();
        assert!(prepare_cargo_binary(&mut args).is_err());
        assert!(
            prepare_cargo_binary(&mut vec!["--version".into()])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn image_link_reaps_codegen_for_the_requested_cargo_binary() {
        for (name, source) in IMAGE_BINARIES {
            let args: Vec<OsString> = [
                "--crate-name",
                name,
                source,
                "--crate-type",
                "bin",
                "--target",
                "aarch64-unknown-none",
                "--out-dir",
                IMAGE_DEPS,
                "--emit=dep-info,link",
                "-C",
                "extra-filename=-1234567890abcdef",
            ]
            .into_iter()
            .map(Into::into)
            .collect();
            let mut valid = args.clone();
            let (index, output) = prepare_cargo_binary(&mut valid).unwrap().unwrap();
            assert_eq!(valid, args);
            assert_eq!(valid[index], source);
            assert_eq!(
                output,
                Path::new(IMAGE_DEPS).join(format!("{name}-1234567890abcdef"))
            );
            let mut other = args.clone();
            other[8] = RECOVERY_DEPS.into();
            assert_eq!(
                prepare_cargo_binary(&mut other).is_ok(),
                name == "orchestratoros"
            );
            other[8] = IMAGE_DEPS.into();
            other[2] = "other/src/main.rs".into();
            assert!(prepare_cargo_binary(&mut other).is_err());
            other[4] = "rlib".into();
            assert!(prepare_cargo_binary(&mut other).unwrap().is_none());
        }
    }

    #[test]
    fn host_build_script_uses_cargos_matching_package_unit() {
        let source = "/opt/kagiroi/s3-probes/object-0.36.7/build.rs";
        let directory = "/tmp/k237-s3/target/dev-fast/build/object-872ec012f88936d5";
        let mut args: Vec<OsString> = [
            "--crate-name",
            BUILD_SCRIPT,
            source,
            "--crate-type",
            "bin",
            "--emit=dep-info,link",
            "-C",
            "extra-filename=-872ec012f88936d5",
            "--out-dir",
            directory,
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let (input, binary) = prepare_cargo_binary(&mut args).unwrap().unwrap();
        assert_eq!(args[input], source);
        assert_eq!(args.last().unwrap(), "-Cprefer-dynamic");
        assert_eq!(
            binary,
            Path::new(directory).join("build_script_build-872ec012f88936d5")
        );
        args[9] = "/tmp/k237-s3/target/dev-fast/build/object-0000000000000000".into();
        assert!(prepare_cargo_binary(&mut args).is_err());
        args[9] = directory.into();
        args.extend(["--target".into(), "aarch64-unknown-none".into()]);
        assert!(prepare_cargo_binary(&mut args).is_err());
    }

    #[test]
    fn script_codegen_bounds_include_rustc_terminators_and_replaced_path() {
        use std::os::unix::ffi::OsStringExt;
        let mut args: Vec<OsString> = vec![
            "--crate-name".into(),
            BUILD_SCRIPT.into(),
            "build.rs".into(),
        ];
        assert!(!short_script_args(&args));
        args.push("--extern=dep".into());
        assert!(short_script_args(&args));
        args[1] = GENERATOR.into();
        assert!(!short_script_args(&args));
        args[1] = BUILD_SCRIPT.into();
        for special in [
            OsString::new(),
            "@input".into(),
            "a\nb".into(),
            "a\rb".into(),
            "a\0b".into(),
            OsString::from_vec(vec![0xff]),
            "あ".repeat(86).into(),
        ] {
            args.push(special);
            assert!(!short_script_args(&args));
            args.pop();
        }
        let mut many = args.clone();
        many.resize(63, "x".into());
        assert!(short_script_args(&many));
        many.push("x".into());
        assert!(!short_script_args(&many));
        let env = |n| -> [(OsString, OsString); 2] {
            [
                ("PATH".into(), "short".into()),
                ("A".into(), "v".repeat(n).into()),
            ]
        };
        assert!(!small_script_env([(
            "PATH".into(),
            "x".repeat(8192).into()
        )]));
        let room = 8192 - "PATH=".len() - CODEGEN_PATH.len() - 1 - "A=".len() - 1;
        assert!(small_script_env(env(room)));
        assert!(!small_script_env(env(room + 1)));
        let fields = |n| (0..n).map(|i| (OsString::from(format!("A{i}")), OsString::from("v")));
        assert!(small_script_env(fields(255)));
        assert!(!small_script_env(fields(256)));
        args.push("a".repeat(255).into());
        assert!(short_script_args(&args));
        args.last_mut().unwrap().push("x");
        assert!(!short_script_args(&args));
        args.pop();
        let mut room =
            2048 - SEED_RUSTC.len() - 1 - args.iter().map(|a| a.len() + 1).sum::<usize>();
        while room > 256 {
            args.push("x".repeat(255).into());
            room -= 256;
        }
        args.push("x".repeat(room - 1).into());
        assert!(short_script_args(&args));
        args.last_mut().unwrap().push("x");
        assert!(!short_script_args(&args));
    }

    #[test]
    fn dependent_script_preserves_both_argument_lists_without_response_files() {
        use std::os::unix::fs::PermissionsExt;
        let root = env::temp_dir().join(format!("s3-script-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let scratch = root.join("work");
        let mut args: Vec<OsString> = [
            "--crate-name",
            BUILD_SCRIPT,
            "/opt/kagiroi/s3-vendor/curve25519-dalek-4.1.3/build.rs",
            "--crate-type",
            "bin",
            "--emit=dep-info,link",
            "-C",
            "extra-filename=-9053ae1debf484aa",
            "--out-dir",
            "/tmp/k237-s3/target/dev-fast/build/curve25519-dalek-9053ae1debf484aa",
            "--cfg",
            "feature=\"日本 語\"",
            "--extern",
            "rustc_version=/tmp/lib.rlib",
            "--extern",
            "rustc_version=/tmp/lib.rlib",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        let (source, binary) = prepare_cargo_binary(&mut args).unwrap().unwrap();
        let (compile, link, intermediate) =
            stage_cargo_link(&args, source, &binary, &scratch, || []).unwrap();
        assert!(matches!(&compile, CompilerArgs::Direct(_)));
        assert!(matches!(&link, CompilerArgs::Direct(_)));
        assert!(!scratch.join("compile.args").exists());
        assert!(!scratch.join("link.args").exists());
        let mut expected = args.clone();
        expected[5] = format!(
            "--emit=dep-info={},link={}",
            binary.with_extension("d").display(),
            binary.display()
        )
        .into();
        expected[9] = scratch.as_os_str().into();
        expected.push("-Zno-link".into());
        response_file(root.join("expected.args"), &expected).unwrap();
        let tool = root.join("compiler");
        fs::write(
            &tool,
            br#"#!/bin/sh
root=${0%/*}
for arg in "$@"; do last=$arg; done
case "$last" in
 -Zno-link) printf '%s\n' "$@" >> "$root/received.args"
            echo compiled > "$root/work/build_script_build-9053ae1debf484aa.rlink" ;;
 -Zlink-only) printf '%s\n' "$@" >> "$root/received.link"
              echo linked > "$root/output" ;;
 *) exit 17 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        let mut finish =
            compiled_link_command(&tool, &compile, &link, &intermediate, &root.join("output"))
                .unwrap();
        assert_eq!(
            fs::read(root.join("received.args")).unwrap(),
            fs::read(root.join("expected.args")).unwrap()
        );
        assert!(!root.join("output").exists());
        assert!(finish.status().unwrap().success());
        assert_eq!(fs::read(root.join("output")).unwrap(), b"linked\n");
        let mut expected = args.clone();
        expected[source] = intermediate.into();
        expected.push("-Zlink-only".into());
        response_file(root.join("expected.link"), &expected).unwrap();
        assert_eq!(
            fs::read(root.join("received.link")).unwrap(),
            fs::read(root.join("expected.link")).unwrap()
        );
        for (i, special) in ["@literal".to_owned(), "".into(), "a".repeat(256)]
            .into_iter()
            .enumerate()
        {
            let other = root.join(format!("other-{i}"));
            args.push(special.clone().into());
            let (compile, link, _) =
                stage_cargo_link(&args, source, &binary, &other, || []).unwrap();
            assert!(matches!(link, CompilerArgs::Response(_)));
            assert!(
                fs::read_to_string(other.join("link.args"))
                    .unwrap()
                    .ends_with(&format!("\n{special}\n-Zlink-only\n"))
            );
            let file = other.join("compile.args");
            assert!(
                matches!(compile, CompilerArgs::Response(arg) if arg == format!("@{}", file.display()).as_str())
            );
            assert!(
                fs::read_to_string(file)
                    .unwrap()
                    .ends_with(&format!("\n{special}\n-Zno-link\n"))
            );
            args.pop();
        }
        args.push("a\nb".into());
        assert!(stage_cargo_link(&args, source, &binary, &root.join("invalid"), || []).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recompiling_a_cargo_unit_uses_only_its_own_link_input() {
        let root = env::temp_dir().join(format!("kagiroi-link-unit-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let binary = root.join("build_script_build-f00510e00122a1de");
        let old_input = binary.with_extension("rlink");
        fs::write(&old_input, b"earlier compilation").unwrap();
        let args = vec![
            "build.rs".into(),
            "--emit=dep-info,link".into(),
            "--out-dir".into(),
            root.as_os_str().into(),
        ];
        for attempt in ["first", "second"] {
            let scratch = root.join(attempt);
            let (_, _, input) = stage_cargo_link(&args, 0, &binary, &scratch, || []).unwrap();
            assert_eq!(input.parent(), Some(scratch.as_path()));
            let compile = fs::read_to_string(scratch.join("compile.args")).unwrap();
            assert!(compile.lines().any(|v| v
                == format!(
                    "--emit=dep-info={},link={}",
                    binary.with_extension("d").display(),
                    binary.display()
                )));
            assert!(compile.contains(&format!("--out-dir\n{}\n", scratch.display())));
            let link = fs::read_to_string(scratch.join("link.args")).unwrap();
            assert_eq!(link.lines().next(), input.to_str());
            assert!(link.lines().any(|v| v == "-Zlink-only"));
            assert!(stage_cargo_link(&args, 0, &binary, &scratch, || []).is_err());
        }
        assert_eq!(fs::read(old_input).unwrap(), b"earlier compilation");
        assert!(!binary.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cargo_file_keeps_arguments_and_original_bytes() {
        let root = env::temp_dir().join(format!("kagiroi-response-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let file = root.join("cargo-argfile.test");
        let input = "--crate-type\nproc-macro\n-Clink-arg=/usr/lib/aarch64-linux-gnu/Scrt1.o\n--cfg\nvalue=\"a b\"\n";
        fs::write(&file, input).unwrap();
        let updated = cargo_response(&root, &file).unwrap().unwrap();
        let path = Path::new(updated.to_str().unwrap().strip_prefix('@').unwrap());
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "--crate-type\nproc-macro\n--cfg\nvalue=\"a b\"\n"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), input);
        fs::write(&file, "--version\n").unwrap();
        assert!(cargo_response(&root, &file).unwrap().is_none());
        assert!(cargo_response(&root, &root.join("other")).is_err());
        let host_file = root.join("cargo-argfile.host");
        let compact = format!(
            "--crate-name\nsyn\n--out-dir\n{}\n-Z\nembed-metadata=no\n",
            HOST_DEPENDENCY_DIRS[0]
        );
        fs::write(&host_file, &compact).unwrap();
        let adjusted = cargo_response(&root, &host_file).unwrap().unwrap();
        let response = Path::new(adjusted.to_str().unwrap().strip_prefix('@').unwrap());
        assert_eq!(
            fs::read_to_string(response).unwrap(),
            compact.replace("metadata=no", "metadata=yes")
        );
        assert_eq!(fs::read_to_string(host_file).unwrap(), compact);
        fs::remove_dir_all(root).unwrap();
    }
}
