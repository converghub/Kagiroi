// カーネルのビルド設定のみを行う

// The guest-native build takes every input from its workspace helpers.
#[cfg(not(feature = "guest-native-input"))]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH: &str =
    "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH";
const LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256: &str =
    "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256";

/// The image embeds services and a boot archive that other builds make first.
/// This command builds all of them in order.
fn build_image() -> String {
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    format!(
        "out/broker/bin/kagiroi-broker --scope build-all \
         --execution-class authority-free-local-diagnostic --timeout-secs 1800 \
         -- cargo run --locked --package xtask -- --arch {arch} build-all"
    )
}

/// Makes dist/compat/rootfs.cpio. It downloads packages.
#[cfg(not(feature = "guest-native-input"))]
const BUILD_ARCHIVE: &str = "out/broker/bin/kagiroi-broker --scope compat-rootfs-materialize \
    --execution-class authority-free-local-diagnostic --timeout-secs 1800 \
    -- python3 scripts/build_compat_rootfs.py --keep-cache";

#[cfg(feature = "guest-native-input")]
#[path = "build_support/guest_inputs.rs"]
mod guest_inputs;

#[path = "../libraryOS/linux_compat/build_support/boot_store.rs"]
mod boot_store;

#[path = "../libraryOS/linux_compat/build_support/boot_archive.rs"]
mod boot_archive;
#[allow(dead_code, reason = "the kernel also reads the sealed export digests")]
#[path = "../abi/src/boot_archive.rs"]
mod boot_archive_wire;

#[path = "../abi/src/linux_rootfs_defaults.rs"]
mod boot_defaults;
#[path = "../libraryOS/linux_compat/build_support/boot_index.rs"]
mod boot_index;
#[allow(dead_code, reason = "the build uses the ABI index writer")]
#[path = "../abi/src/boot_view.rs"]
mod boot_view_wire;
#[allow(dead_code, reason = "the build only sizes the region")]
#[path = "../abi/src/kernel_code.rs"]
mod kernel_code_wire;
#[allow(
    dead_code,
    reason = "the standalone boot view shares the ABI stat encoder"
)]
#[path = "../abi/src/linux_stat.rs"]
mod linux_stat;

#[cfg(feature = "guest-native-input")]
fn verified_compile_rootfs() -> PathBuf {
    guest_inputs::rootfs()
}

#[cfg(not(feature = "guest-native-input"))]
fn verified_compile_rootfs() -> Option<PathBuf> {
    const BROKER_EXTERNAL_COMPILE_INPUT_SHA256: &str =
        "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256";
    const BROKER_EXTERNAL_COMPILE_INPUT_PATH: &str =
        "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH";

    println!("cargo:rerun-if-env-changed={BROKER_EXTERNAL_COMPILE_INPUT_SHA256}");
    println!("cargo:rerun-if-changed=../dist/compat/rootfs.cpio");
    println!("cargo:rerun-if-changed=../dist/compat/rootfs.cpio.sha256");
    println!("cargo:rerun-if-env-changed={BROKER_EXTERNAL_COMPILE_INPUT_PATH}");
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().unwrap_or(&manifest_dir);
    let default_rootfs = root.join("dist/compat/rootfs.cpio");
    let selected = std::env::var_os(BROKER_EXTERNAL_COMPILE_INPUT_PATH)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    let rootfs = selected.as_ref().unwrap_or(&default_rootfs);
    if !rootfs.is_absolute() {
        panic!("external compile input path must be absolute");
    }
    println!("cargo:rerun-if-changed={}", rootfs.display());
    if std::env::var_os("CARGO_FEATURE_KERNEL_BUILD").is_none() {
        return None;
    }

    let expected = std::env::var(BROKER_EXTERNAL_COMPILE_INPUT_SHA256).unwrap_or_else(|_| {
        if selected.is_none() && !default_rootfs.exists() {
            panic!(
                "{} is missing and the kernel image needs it. Make it once with `{BUILD_ARCHIVE}` \
                 (docs/ops/runbooks/build-and-run-runbook.md), then run `{}`",
                default_rootfs.display(),
                build_image()
            );
        }
        panic!(
            "{BROKER_EXTERNAL_COMPILE_INPUT_SHA256} is required. The broker sets it, so build \
             the kernel image through the broker: `{}`",
            build_image()
        )
    });
    let expected_hex = expected
        .strip_prefix("sha256:")
        .filter(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .unwrap_or_else(|| panic!("{BROKER_EXTERNAL_COMPILE_INPUT_SHA256} is invalid"));
    let digest_manifest = root.join("dist/compat/rootfs.cpio.sha256");

    if selected.is_none() {
        let manifest = fs::read_to_string(&digest_manifest).unwrap_or_else(|error| {
            panic!(
                "failed to read {}: {error}. Make the boot archive again: `{BUILD_ARCHIVE}`",
                digest_manifest.display()
            )
        });
        let mut fields = manifest.split_whitespace();
        if fields.next() != Some(expected_hex)
            || fields.next() != Some("rootfs.cpio")
            || fields.next().is_some()
        {
            panic!(
                "broker external compile input manifest mismatch: {}. \
                 Make the boot archive again: `{BUILD_ARCHIVE}`",
                digest_manifest.display()
            );
        }
    }

    // The broker selected and digest-bound an opaque public input. Copy
    // its held identity into this build's private OUT_DIR; runtime sees
    // only bytes and does not interpret an execution profile or protocol.
    let named = fs::symlink_metadata(rootfs).expect("external input metadata");
    if !named.file_type().is_file() {
        panic!("external input must be a regular file");
    }
    let mut input = fs::File::open(rootfs).expect("external input open");
    let before = input.metadata().expect("external input FD metadata");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (
            named.dev(),
            named.ino(),
            named.len(),
            named.mtime(),
            named.ctime(),
        ) != (
            before.dev(),
            before.ino(),
            before.len(),
            before.mtime(),
            before.ctime(),
        ) {
            panic!("external input rebound before copy");
        }
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let temporary = out.join(format!("rootfs-input-{}.tmp", std::process::id()));
    let snapshot = out.join("rootfs-input.cpio");
    let mut destination = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .expect("private input create");
    std::io::copy(&mut input, &mut destination).expect("private input copy");
    destination.sync_all().expect("private input sync");
    let after = input.metadata().expect("external input final FD metadata");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let now = fs::symlink_metadata(rootfs).expect("external input named revalidation");
        let id = |m: &fs::Metadata| {
            (
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            )
        };
        if id(&before) != id(&after) || id(&before) != id(&now) {
            panic!("external input changed during copy");
        }
    }
    let copied = Command::new("python3").args(["-I","-c","import hashlib,sys\nh=hashlib.sha256()\nwith open(sys.argv[1],'rb') as f:\n    while True:\n        c=f.read(1048576)\n        if not c: break\n        h.update(c)\nprint(h.hexdigest())"]).arg(&temporary).output().expect("private input hash");
    if !copied.status.success()
        || std::str::from_utf8(&copied.stdout)
            .expect("private hash UTF-8")
            .trim()
            != expected_hex
    {
        panic!("private input digest mismatch");
    }
    drop(destination);
    fs::rename(&temporary, &snapshot).expect("private input publish");
    let mut permissions = fs::metadata(&snapshot)
        .expect("private metadata")
        .permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&snapshot, permissions).expect("private input readonly");
    Some(snapshot)
}

#[cfg(not(feature = "guest-native-input"))]
fn reserve_boot_store(rootfs: &Path, out: &Path) {
    let len = fs::metadata(rootfs)
        .expect("snapshot archive metadata")
        .len();
    if len == 0 {
        boot_store::compile_catalogs(None, out);
        return;
    }
    let digest = std::env::var("KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256")
        .expect("verified archive digest");
    let digest = digest
        .strip_prefix("sha256:")
        .expect("archive digest syntax");
    let mut sha256 = [0; 32];
    for (index, byte) in sha256.iter_mut().enumerate() {
        *byte =
            u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).expect("archive digest byte");
    }
    let contract = boot_archive_wire::ExtentV1 { len, sha256 };
    fs::write(out.join("boot-archive-extent.bin"), contract.encode())
        .expect("archive extent contract");
    println!("cargo:rustc-cfg=kagiroi_external_boot_archive");
    println!("cargo:rustc-link-arg-bin=kagiroi_kernel=--defsym=kagiroi_guest_rootfs_size={len}");
    boot_store::compile_catalogs(Some(rootfs), out);
}

#[cfg(not(feature = "guest-native-input"))]
fn prepare_linux_compat_guest_producer_snapshot(
    out_dir: &Path,
    cargo_target_dir: &Path,
    user_target: &str,
    profile: &str,
) -> PathBuf {
    const BROKER_ACTION_ID: &str = "KAGIROI_BUILD_BROKER_ACTION_ID";
    const BROKER_SOURCE_GENERATION: &str = "KAGIROI_BUILD_BROKER_SOURCE_GENERATION";
    const BROKER_SEMANTIC_ENV_DIGEST: &str = "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST";
    const BROKER_REQUEST_STARTED_MONOTONIC_MS: &str =
        "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS";

    // Only this guest consumer needs fresh flight identity. Keeping these
    // dependencies here lets pure host tests reuse compilation while every
    // embedded guest snapshot still checks its exact current producer receipt.
    for key in [
        BROKER_ACTION_ID,
        BROKER_SOURCE_GENERATION,
        BROKER_SEMANTIC_ENV_DIGEST,
        BROKER_REQUEST_STARTED_MONOTONIC_MS,
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let receipt_path =
        std::env::var(LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH).unwrap_or_else(|_| {
            panic!(
                "{LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH} is required. xtask builds \
                 linux_compat_guest and sets it: `{}`",
                build_image()
            )
        });
    let receipt_sha256 = std::env::var(LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256)
        .unwrap_or_else(|_| panic!("{LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256} is required"));
    let action_id = std::env::var(BROKER_ACTION_ID)
        .unwrap_or_else(|_| panic!("{BROKER_ACTION_ID} is required"));
    let source_generation = std::env::var(BROKER_SOURCE_GENERATION)
        .unwrap_or_else(|_| panic!("{BROKER_SOURCE_GENERATION} is required"));
    let semantic_env_digest = std::env::var(BROKER_SEMANTIC_ENV_DIGEST)
        .unwrap_or_else(|_| panic!("{BROKER_SEMANTIC_ENV_DIGEST} is required"));
    let request_started_monotonic_ms = std::env::var(BROKER_REQUEST_STARTED_MONOTONIC_MS)
        .unwrap_or_else(|_| panic!("{BROKER_REQUEST_STARTED_MONOTONIC_MS} is required"));
    let artifact_path = cargo_target_dir
        .join(user_target)
        .join(profile)
        .join("linux_compat_guest");
    let embed_dir = out_dir.join("embed");
    fs::create_dir_all(&embed_dir).unwrap_or_else(|error| {
        panic!(
            "failed to create linux_compat_guest snapshot directory {}: {error}",
            embed_dir.display()
        )
    });
    println!("cargo:rerun-if-changed={receipt_path}");
    println!("cargo:rerun-if-changed={}", artifact_path.display());

    const SNAPSHOT_SCRIPT: &str = r#"
import hashlib, json, os, re, stat, sys

(
    receipt_path,
    receipt_sha256,
    action_id,
    source_generation,
    semantic_env_digest,
    request_started_monotonic_ms,
    expected_target,
    expected_profile,
    expected_artifact_path,
    embed_dir,
) = sys.argv[1:]

sha256_prefixed = re.compile(r"sha256:[0-9a-f]{64}\Z")
if (
    sha256_prefixed.fullmatch(receipt_sha256) is None
    or sha256_prefixed.fullmatch(action_id) is None
    or sha256_prefixed.fullmatch(source_generation) is None
    or sha256_prefixed.fullmatch(semantic_env_digest) is None
    or re.fullmatch(r"[1-9][0-9]*", request_started_monotonic_ms) is None
):
    raise RuntimeError("broker producer identity is invalid")

def identity(value):
    return (
        value.st_dev,
        value.st_ino,
        value.st_mode,
        value.st_nlink,
        value.st_uid,
        value.st_size,
        value.st_mtime_ns,
        value.st_ctime_ns,
    )

def stable_regular_bytes(path, maximum, required_mode=None):
    before = os.lstat(path)
    if (
        stat.S_ISLNK(before.st_mode)
        or not stat.S_ISREG(before.st_mode)
        or before.st_uid != os.geteuid()
        or before.st_nlink != 1
        or before.st_size <= 0
        or before.st_size > maximum
        or (required_mode is not None and stat.S_IMODE(before.st_mode) != required_mode)
    ):
        raise RuntimeError("producer receipt identity is invalid")
    descriptor = os.open(
        path,
        os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0),
    )
    try:
        opened = os.fstat(descriptor)
        chunks = []
        total = 0
        while True:
            chunk = os.read(descriptor, 65536)
            if not chunk:
                break
            total += len(chunk)
            if total > maximum:
                raise RuntimeError("producer receipt exceeds maximum size")
            chunks.append(chunk)
        closed = os.fstat(descriptor)
    finally:
        os.close(descriptor)
    after = os.lstat(path)
    if not identity(before) == identity(opened) == identity(closed) == identity(after):
        raise RuntimeError("producer receipt changed during read")
    return b"".join(chunks)

receipt_bytes = stable_regular_bytes(receipt_path, 65536, 0o600)
if "sha256:" + hashlib.sha256(receipt_bytes).hexdigest() != receipt_sha256:
    raise RuntimeError("producer receipt digest mismatch")
receipt = json.loads(receipt_bytes)
expected_keys = {
    "schema",
    "contract",
    "role",
    "status",
    "blocked",
    "blocking_reason",
    "broker_action_id",
    "broker_source_generation",
    "broker_semantic_env_digest",
    "broker_request_started_monotonic_ms",
    "target_arch",
    "cargo_profile",
    "artifact_path",
    "artifact_sha256",
    "artifact_byte_len",
    "producer_completed_unix_ms",
    "producer_completed",
    "complete",
    "acceptance_eligible",
    "release_proof",
}
expected_artifact_path = os.path.abspath(expected_artifact_path)
if (
    set(receipt) != expected_keys
    or receipt.get("schema") != "kagiroi.linux_compat_guest.producer_receipt.v1"
    or receipt.get("contract") != "LinuxCompatGuestProducerReceiptV1"
    or receipt.get("role") != "compile_input_producer"
    or receipt.get("status") != "done"
    or receipt.get("blocked") is not False
    or receipt.get("blocking_reason") != "not_applicable"
    or receipt.get("broker_action_id") != action_id
    or receipt.get("broker_source_generation") != source_generation
    or receipt.get("broker_semantic_env_digest") != semantic_env_digest
    or receipt.get("broker_request_started_monotonic_ms") != request_started_monotonic_ms
    or receipt.get("target_arch") != expected_target
    or receipt.get("cargo_profile") != expected_profile
    or receipt.get("artifact_path") != expected_artifact_path
    or sha256_prefixed.fullmatch(receipt.get("artifact_sha256", "")) is None
    or type(receipt.get("artifact_byte_len")) is not int
    or receipt["artifact_byte_len"] < 64
    or type(receipt.get("producer_completed_unix_ms")) is not int
    or receipt["producer_completed_unix_ms"] <= 0
    or receipt.get("producer_completed") is not True
    or receipt.get("complete") is not True
    or receipt.get("acceptance_eligible") is not False
    or receipt.get("release_proof") is not False
):
    raise RuntimeError("producer receipt is stale or foreign")

embed_dir = os.path.abspath(embed_dir)
embed_metadata = os.lstat(embed_dir)
if (
    stat.S_ISLNK(embed_metadata.st_mode)
    or not stat.S_ISDIR(embed_metadata.st_mode)
    or embed_metadata.st_uid != os.geteuid()
):
    raise RuntimeError("producer snapshot directory identity is invalid")

artifact_before = os.lstat(expected_artifact_path)
if (
    stat.S_ISLNK(artifact_before.st_mode)
    or not stat.S_ISREG(artifact_before.st_mode)
    or artifact_before.st_uid != os.geteuid()
    or artifact_before.st_nlink != 1
):
    raise RuntimeError("producer artifact identity is invalid")
artifact_descriptor = os.open(
    expected_artifact_path,
    os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0),
)
temporary_path = os.path.join(
    embed_dir,
    f".linux_compat_guest.{os.getpid()}.{os.urandom(8).hex()}.tmp",
)
temporary_descriptor = None
try:
    artifact_opened = os.fstat(artifact_descriptor)
    temporary_descriptor = os.open(
        temporary_path,
        os.O_WRONLY
        | os.O_CREAT
        | os.O_EXCL
        | getattr(os, "O_NOFOLLOW", 0)
        | getattr(os, "O_CLOEXEC", 0),
        0o600,
    )
    digest = hashlib.sha256()
    prefix = b""
    total = 0
    while True:
        chunk = os.read(artifact_descriptor, 1048576)
        if not chunk:
            break
        if len(prefix) < 4:
            prefix = (prefix + chunk)[:4]
        digest.update(chunk)
        total += len(chunk)
        offset = 0
        while offset < len(chunk):
            offset += os.write(temporary_descriptor, chunk[offset:])
    os.fsync(temporary_descriptor)
    temporary_closed = os.fstat(temporary_descriptor)
    os.close(temporary_descriptor)
    temporary_descriptor = None
    artifact_closed = os.fstat(artifact_descriptor)
except BaseException:
    if os.path.lexists(temporary_path):
        os.unlink(temporary_path)
    raise
finally:
    os.close(artifact_descriptor)
    if temporary_descriptor is not None:
        os.close(temporary_descriptor)

artifact_after = os.lstat(expected_artifact_path)
observed_digest = "sha256:" + digest.hexdigest()
if (
    not identity(artifact_before)
    == identity(artifact_opened)
    == identity(artifact_closed)
    == identity(artifact_after)
    or total != artifact_before.st_size
    or total != receipt["artifact_byte_len"]
    or prefix != b"\x7fELF"
    or observed_digest != receipt["artifact_sha256"]
    or not stat.S_ISREG(temporary_closed.st_mode)
    or temporary_closed.st_size != total
):
    if os.path.lexists(temporary_path):
        os.unlink(temporary_path)
    raise RuntimeError("producer artifact changed or failed digest validation")

snapshot_path = os.path.join(
    embed_dir,
    f"linux_compat_guest.{digest.hexdigest()}.elf",
)
try:
    os.link(temporary_path, snapshot_path, follow_symlinks=False)
except FileExistsError:
    snapshot_bytes = stable_regular_bytes(snapshot_path, total, 0o600)
    if (
        len(snapshot_bytes) != total
        or "sha256:" + hashlib.sha256(snapshot_bytes).hexdigest() != observed_digest
    ):
        os.unlink(temporary_path)
        raise RuntimeError("existing producer snapshot identity mismatch")
finally:
    if os.path.lexists(temporary_path):
        os.unlink(temporary_path)

directory_descriptor = os.open(
    embed_dir,
    os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0),
)
try:
    os.fsync(directory_descriptor)
finally:
    os.close(directory_descriptor)
snapshot_bytes = stable_regular_bytes(snapshot_path, total, 0o600)
if (
    len(snapshot_bytes) != total
    or "sha256:" + hashlib.sha256(snapshot_bytes).hexdigest() != observed_digest
):
    raise RuntimeError("published producer snapshot digest mismatch")
print(snapshot_path)
"#;

    let output = Command::new("python3")
        .args(["-I", "-c", SNAPSHOT_SCRIPT])
        .arg(&receipt_path)
        .arg(&receipt_sha256)
        .arg(&action_id)
        .arg(&source_generation)
        .arg(&semantic_env_digest)
        .arg(&request_started_monotonic_ms)
        .arg(user_target)
        .arg(profile)
        .arg(&artifact_path)
        .arg(&embed_dir)
        .output()
        .unwrap_or_else(|error| {
            panic!("failed to start linux_compat_guest producer verifier: {error}")
        });
    if !output.status.success() {
        panic!(
            "linux_compat_guest producer verification failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let snapshot = std::str::from_utf8(&output.stdout)
        .expect("producer snapshot path must be UTF-8")
        .trim();
    if snapshot.is_empty() || snapshot.lines().count() != 1 {
        panic!("linux_compat_guest producer verifier returned an invalid snapshot path");
    }
    PathBuf::from(snapshot)
}

/// The stop record header reports whether this Kernel was compiled with a
/// forced frame chain. Read the exact flags Cargo hands to rustc.
fn emit_frame_pointer_cfg() {
    println!("cargo:rustc-check-cfg=cfg(kagiroi_kernel_frame_pointers)");
    println!("cargo:rerun-if-env-changed=RUSTFLAGS");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let mut previous_c = false;
    let mut forced = false;
    for flag in flags.split('\u{1f}') {
        let option = if previous_c {
            Some(flag)
        } else {
            flag.strip_prefix("-C")
        };
        previous_c = flag == "-C";
        if let Some(option) = option {
            match option.strip_prefix("force-frame-pointers") {
                Some("" | "=yes" | "=y" | "=on" | "=true") => forced = true,
                Some("=no" | "=n" | "=off" | "=false") => forced = false,
                _ => {}
            }
        }
    }
    if forced {
        println!("cargo:rustc-cfg=kagiroi_kernel_frame_pointers");
    }
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(kagiroi_linux_personality_active)");
    println!("cargo:rustc-check-cfg=cfg(kagiroi_external_boot_archive)");
    if std::env::var("TARGET").as_deref() == Ok("wasm32-unknown-unknown") {
        // The browser supplies authenticated resources at boot and has no native linker script.
        println!("cargo:rustc-link-arg-bin=kagiroi_kernel=--no-entry");
        return;
    }
    emit_frame_pointer_cfg();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    // The full image producer passes its own linker flags. Standalone
    // AArch64 builds require the same stack and image boundaries.
    if target_arch == "aarch64" && target_os == "none" {
        println!("cargo:rerun-if-changed=linker-aarch64.ld");
        if std::env::var_os("CARGO_FEATURE_INCLUDE_LINUX_COMPAT").is_none()
            && std::env::var_os("CARGO_FEATURE_KERNEL_BUILD").is_some()
        {
            let script = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest"))
                .join("linker-aarch64.ld");
            println!(
                "cargo:rustc-link-arg-bin=kagiroi_kernel=-T{}",
                script.display()
            );
        }
    }
    // The image-fill probe explicitly exercises the guest image builder.
    // A dual-image build can opt out of the adapter for the native-only probe.
    let guest_target = target_arch == "aarch64" && matches!(target_os.as_str(), "none" | "unknown");
    let diagnostic = std::env::var_os("CARGO_FEATURE_IMAGE_FILL_DIAGNOSTIC").is_some();
    let disabled = std::env::var_os("CARGO_FEATURE_KERNEL_LINUX_PERSONALITY_DISABLED").is_some();
    if guest_target && diagnostic && disabled {
        panic!("image-fill-diagnostic requires the guest image builder");
    }
    if guest_target
        && !disabled
        && (diagnostic || std::env::var_os("CARGO_FEATURE_INCLUDE_LINUX_COMPAT").is_some())
    {
        println!("cargo:rustc-cfg=kagiroi_linux_personality_active");
        let boot_out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        #[cfg(not(feature = "guest-native-input"))]
        if std::env::var_os("CARGO_FEATURE_OMIT_COMPAT_INITRAMFS").is_some() {
            boot_store::compile_catalogs(None, &boot_out);
        } else if let Some(snapshot) = verified_compile_rootfs() {
            reserve_boot_store(&snapshot, &boot_out);
            fs::remove_file(snapshot).expect("remove the catalog compiler's private input");
        }
        #[cfg(feature = "guest-native-input")]
        boot_store::compile_catalogs(Some(&verified_compile_rootfs()), &boot_out);
    }

    // Newer code for a Kernel that runs already (`abi::kernel_code`): the
    // services it was started with are not in it.
    println!("cargo:rerun-if-env-changed=KAGIROI_LIVE_KERNEL");
    let live_kernel = std::env::var_os("KAGIROI_LIVE_KERNEL").is_some();
    if std::env::var_os("CARGO_FEATURE_AARCH64_LIVE_KERNEL").is_some() {
        println!(
            "cargo:rustc-link-arg-bin=kagiroi_kernel=--defsym=kagiroi_live_code_bytes={}",
            kernel_code_wire::REGION_BYTES
        );
    }

    let dev_hotload_service = selected_dev_hotload_service();
    for key in [
        "CARGO_TARGET_DIR",
        "KAGIROI_OUT_DIR",
        "PROFILE",
        "KAGIROI_PROFILE_DIR",
        LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH,
        LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256,
        "KAGIROI_DISPLAYOS_EMBED_FINGERPRINT",
        "KAGIROI_HELLO_WORLD_EMBED_FINGERPRINT",
        "KAGIROI_ORCHESTRATOROS_EMBED_FINGERPRINT",
        "KAGIROI_LINUX_COMPAT_GUEST_EMBED_FINGERPRINT",
        "KAGIROI_PERF_LOG_TICKS",
        "KAGIROI_FB_MIN_W",
        "KAGIROI_FB_MIN_H",
        "KAGIROI_AARCH64_RAM_MIB",
        "KAGIROI_WAITSET_V1",
        "KAGIROI_TRUST_BOOT_DTB",
        "KAGIROI_SCHEDHINT_DEBUG",
        "KAGIROI_LINUX_APPTRACE",
        "KAGIROI_LINUX_APP_CLONE_STACK_TRACE",
        "KAGIROI_LINUX_APP_CTX_TRACE",
        "KAGIROI_LINUX_APP_FD_FLOW_TRACE",
        "KAGIROI_LINUX_APP_FUTEX_PROBE",
        "KAGIROI_LINUX_APP_FUTEX_TRACE",
        "KAGIROI_LINUX_APP_IO_TRACE",
        "KAGIROI_LINUX_APP_MMAP_FILE_TRACE",
        "KAGIROI_LINUX_APP_PPOLL_ARG_TRACE",
        "KAGIROI_LINUX_APP_PPOLL_TRACE",
        "KAGIROI_LINUX_APP_SC_AUX_TRACE",
        "KAGIROI_LINUX_APP_SC_EXTRA_TRACE",
        "KAGIROI_LINUX_APP_SC_PROBE",
        "KAGIROI_LINUX_APP_SC_TRACE",
        "KAGIROI_LINUX_COOP_DISABLE_FORCED_DEADLINE",
        "KAGIROI_LINUX_WAYLAND_FOCUS_TRACE",
        "KAGIROI_LINUX_WAYLAND_PPOLL_TRACE",
        "KAGIROI_BOOTCHK_FAIL_CLOSED",
        "KAGIROI_DEV_SERVICE_HOTLOAD",
    ] {
        if dev_hotload_service == Some("displayos") && key == "KAGIROI_DISPLAYOS_EMBED_FINGERPRINT"
        {
            continue;
        }
        if dev_hotload_service == Some("orchestratoros")
            && key == "KAGIROI_ORCHESTRATOROS_EMBED_FINGERPRINT"
        {
            continue;
        }
        if dev_hotload_service == Some("hello_world")
            && key == "KAGIROI_HELLO_WORLD_EMBED_FINGERPRINT"
        {
            continue;
        }
        println!("cargo:rerun-if-env-changed={key}");
    }
    // Cargo tracks the Rust modules through rustc dep-info. Only the AP
    // trampoline is read by this script, on x86_64 below.
    println!("cargo:rerun-if-changed=../kxps.toml");
    println!("cargo:rerun-if-changed=../gen/kernel_spec_hash.rs");
    println!("cargo:rerun-if-changed=../gen/kernel_resource_quotas.rs");
    println!("cargo:rerun-if-changed=../gen/kernel_bindings.rs");
    println!("cargo:rerun-if-changed=../gen/kernel_caps_init.rs");
    println!("cargo:rerun-if-changed=../gen/kernel_namespace_acl.rs");

    let trust_boot_dtb = std::env::var("KAGIROI_TRUST_BOOT_DTB")
        .ok()
        .and_then(|raw| parse_bool_env(&raw))
        .unwrap_or(true);
    println!(
        "cargo:rustc-env=KAGIROI_TRUST_BOOT_DTB_EFFECTIVE={}",
        if trust_boot_dtb { "1" } else { "0" }
    );

    fn resolve_env_path(root: &std::path::Path, key: &str) -> Option<PathBuf> {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            let path = PathBuf::from(trimmed);
            return Some(if path.is_absolute() {
                path
            } else {
                root.join(path)
            });
        }
        None
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.parent().unwrap_or(&manifest_dir);
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let cargo_target_dir = resolve_env_path(root, "CARGO_TARGET_DIR")
        .or_else(|| resolve_env_path(root, "KAGIROI_OUT_DIR").map(|p| p.join("cargo")))
        .or_else(|| target_dir_of(&out_dir))
        .unwrap_or_else(|| root.join("target"));
    println!(
        "cargo:rustc-env=KAGIROI_CARGO_TARGET_DIR={}",
        cargo_target_dir.display()
    );
    let profile = std::env::var("KAGIROI_PROFILE_DIR")
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .or_else(|| std::env::var("PROFILE").ok())
        .unwrap_or_else(|| "debug".to_string());
    println!("cargo:rustc-env=KAGIROI_PROFILE_DIR={}", profile);

    if std::env::var_os("CARGO_FEATURE_INCLUDE_DISPLAYOS").is_some() {
        let user_target = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("x86_64") => Some("x86_64-unknown-none"),
            Ok("aarch64") => Some("aarch64-unknown-none"),
            _ => None,
        };
        if let Some(user_target) = user_target {
            let hello_path = cargo_target_dir
                .join(user_target)
                .join(&profile)
                .join("hello_world");
            emit_embed_tracking(
                dev_hotload_service,
                "hello_world",
                "KAGIROI_HELLO_WORLD_EMBED_FINGERPRINT",
                "KAGIROI_HELLO_WORLD_EMBED_STAMP",
                &hello_path,
            );

            let displayos_path = cargo_target_dir
                .join(user_target)
                .join(&profile)
                .join("displayos");
            emit_embed_tracking(
                dev_hotload_service,
                "displayos",
                "KAGIROI_DISPLAYOS_EMBED_FINGERPRINT",
                "KAGIROI_DISPLAYOS_EMBED_STAMP",
                &displayos_path,
            );

            let orchestrator_path = cargo_target_dir
                .join(user_target)
                .join(&profile)
                .join("orchestratoros");
            emit_embed_tracking(
                dev_hotload_service,
                "orchestratoros",
                "KAGIROI_ORCHESTRATOROS_EMBED_FINGERPRINT",
                "KAGIROI_ORCHESTRATOROS_EMBED_STAMP",
                &orchestrator_path,
            );

            let objcopy = find_objcopy();
            if objcopy.is_none() {
                println!(
                    "cargo:warning=objcopy not found (tried llvm-objcopy/rust-objcopy/objcopy); embed ELF uses unstripped binary"
                );
            }
            let hello_embed = prepare_embed_elf_for_service(
                &out_dir,
                "hello_world",
                &hello_path,
                objcopy.as_deref(),
                dev_hotload_service.filter(|_| !live_kernel),
                live_kernel,
            );
            println!(
                "cargo:rustc-env=KAGIROI_EMBED_HELLO_PATH={}",
                hello_embed.display()
            );
            let display_embed = prepare_embed_elf_for_service(
                &out_dir,
                "displayos",
                &displayos_path,
                objcopy.as_deref(),
                dev_hotload_service.filter(|_| !live_kernel),
                live_kernel,
            );
            println!(
                "cargo:rustc-env=KAGIROI_EMBED_DISPLAYOS_PATH={}",
                display_embed.display()
            );
            let orchestrator_embed = prepare_embed_elf_for_service(
                &out_dir,
                "orchestratoros",
                &orchestrator_path,
                objcopy.as_deref(),
                dev_hotload_service.filter(|_| !live_kernel),
                live_kernel,
            );
            println!(
                "cargo:rustc-env=KAGIROI_EMBED_ORCHESTRATOROS_PATH={}",
                orchestrator_embed.display()
            );
        }
    }
    if std::env::var_os("CARGO_FEATURE_INCLUDE_LINUX_COMPAT").is_some() {
        let user_target = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("x86_64") => "x86_64-unknown-none",
            Ok("aarch64") => "aarch64-unknown-none",
            Ok(arch) => panic!("include-linux-compat unsupported target arch: {arch}"),
            Err(error) => panic!("CARGO_CFG_TARGET_ARCH is required: {error}"),
        };
        #[cfg(feature = "guest-native-input")]
        let linux_compat_guest_snapshot =
            guest_inputs::linux_compat(&out_dir, &cargo_target_dir, user_target, &profile);
        #[cfg(not(feature = "guest-native-input"))]
        let linux_compat_guest_snapshot = if live_kernel {
            prepare_dev_hotload_external_stub(&out_dir, "linux_compat_guest")
        } else {
            prepare_linux_compat_guest_producer_snapshot(
                &out_dir,
                &cargo_target_dir,
                user_target,
                &profile,
            )
        };
        println!(
            "cargo:rustc-env=KAGIROI_EMBED_LINUX_COMPAT_GUEST_PATH={}",
            linux_compat_guest_snapshot.display()
        );
    } else if std::env::var_os(LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH).is_some()
        || std::env::var_os(LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256).is_some()
    {
        panic!("linux_compat_guest producer receipt projected without include-linux-compat");
    }

    generate_spec_codegen(&out_dir);

    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_arch != "x86_64" {
        // aarch64 など x86_64 以外では AP トランポリン生成をスキップする
        return;
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let asm_path = PathBuf::from("src/arch/x86_64/ap_trampoline.asm");
    println!("cargo:rerun-if-changed={}", asm_path.display());
    let bin_path = out_dir.join("ap_trampoline.bin");

    if !Command::new("nasm")
        .args([
            "-f",
            "bin",
            asm_path.to_str().unwrap(),
            "-o",
            bin_path.to_str().unwrap(),
        ])
        .status()
        .unwrap_or_else(|error| {
            panic!(
                "failed to run nasm: {error}. The x86_64 kernel needs it: \
                 `brew install nasm` or `sudo apt install nasm`"
            )
        })
        .success()
    {
        panic!("nasm failed on {}", asm_path.display());
    }

    println!("cargo:rustc-env=TRAMP_BIN={}", bin_path.display());
}

/// The directory Cargo builds into. `.cargo/config.toml` chooses it without
/// setting a variable, but every OUT_DIR lies below it as
/// `[<target>/]<profile>/build/<package>/out`.
fn target_dir_of(out_dir: &Path) -> Option<PathBuf> {
    let above_profile = out_dir.ancestors().nth(4)?;
    let target = std::env::var_os("TARGET")?;
    if above_profile.file_name() == Some(&target) {
        above_profile.parent().map(Path::to_path_buf)
    } else {
        Some(above_profile.to_path_buf())
    }
}

fn parse_bool_env(raw: &str) -> Option<bool> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn selected_dev_hotload_service() -> Option<&'static str> {
    std::env::var("KAGIROI_DEV_SERVICE_HOTLOAD")
        .ok()
        .and_then(|raw| {
            let normalized = raw.trim().to_ascii_lowercase();
            match normalized.as_str() {
                "1" | "true" | "on" | "yes" | "displayos" => Some("displayos"),
                "orchestratoros" => Some("orchestratoros"),
                "hello_world" | "hello-world" | "helloworld" => Some("hello_world"),
                _ => None,
            }
        })
}

fn emit_embed_tracking(
    selected_service: Option<&str>,
    service: &str,
    fingerprint_key: &str,
    stamp_key: &str,
    path: &Path,
) {
    if selected_service != Some(service) {
        println!("cargo:rerun-if-changed={}", path.display());
        if let Ok(fingerprint) = std::env::var(fingerprint_key) {
            if !fingerprint.trim().is_empty() {
                println!("cargo:rustc-env={fingerprint_key}={fingerprint}");
            }
        }
    } else if std::env::var(fingerprint_key)
        .ok()
        .is_some_and(|fingerprint| !fingerprint.trim().is_empty())
    {
        println!(
            "cargo:warning=dev-service-hotload={service}: {service} embed fingerprint ignored for Cargo rerun stability"
        );
    }

    let stamp = match std::fs::metadata(path) {
        Ok(meta) => {
            let len = meta.len();
            let nanos = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("{}:{}", len, nanos)
        }
        Err(_) => "missing".to_string(),
    };
    println!(
        "cargo:rustc-env={stamp_key}={}",
        if selected_service == Some(service) {
            "dev-hotload-external".to_string()
        } else {
            stamp
        }
    );
}

fn find_objcopy() -> Option<String> {
    for tool in ["llvm-objcopy", "rust-objcopy", "objcopy"] {
        if Command::new(tool).arg("--version").output().is_ok() {
            return Some(tool.to_string());
        }
    }
    // The pinned toolchain brings one (`llvm-tools-preview`).
    let rustc = std::env::var_os("RUSTC")?;
    let root = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    let tool = Path::new(String::from_utf8(root.stdout).ok()?.trim())
        .join("lib/rustlib")
        .join(std::env::var_os("HOST")?)
        .join("bin/llvm-objcopy");
    tool.is_file().then(|| tool.to_string_lossy().into_owned())
}

const DEV_HOTLOAD_EXTERNAL_STUB: &[u8] = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00";
const DEV_MISSING_EMBED_DIAGNOSTIC_STUB: &[u8] =
    b"\x7fELF\x02\x01\x01\x00KAGIROI_DIAGNOSTIC_MISSING_EMBED;acceptance_eligible=false\n";

fn prepare_embed_elf_for_service(
    out_dir: &Path,
    stem: &str,
    src: &Path,
    objcopy: Option<&str>,
    selected_service: Option<&str>,
    left_out: bool,
) -> PathBuf {
    if left_out || selected_service == Some(stem) {
        return prepare_dev_hotload_external_stub(out_dir, stem);
    }
    prepare_embed_elf(out_dir, stem, src, objcopy)
}

fn prepare_dev_hotload_external_stub(out_dir: &Path, stem: &str) -> PathBuf {
    let embed_dir = out_dir.join("embed");
    if let Err(err) = std::fs::create_dir_all(&embed_dir) {
        panic!(
            "failed to create embed dir {}: {}",
            embed_dir.display(),
            err
        );
    }
    let dst = embed_dir.join(format!("{}.elf", stem));
    if let Err(err) = std::fs::write(&dst, DEV_HOTLOAD_EXTERNAL_STUB) {
        panic!(
            "failed to write dev-hotload external embed stub {}: {}",
            dst.display(),
            err
        );
    }
    println!(
        "cargo:warning=dev-service-hotload={stem}: using external embed stub {}",
        dst.display()
    );
    dst
}

fn prepare_embed_elf(out_dir: &Path, stem: &str, src: &Path, objcopy: Option<&str>) -> PathBuf {
    if !src.exists() {
        if std::env::var("PROFILE").unwrap_or_default() != "release" {
            let embed_dir = out_dir.join("embed");
            if let Err(err) = std::fs::create_dir_all(&embed_dir) {
                panic!(
                    "failed to create embed dir {}: {}",
                    embed_dir.display(),
                    err
                );
            }
            let dst = embed_dir.join(format!("{stem}.missing-diagnostic.elf"));
            if let Err(err) = std::fs::write(&dst, DEV_MISSING_EMBED_DIAGNOSTIC_STUB) {
                panic!(
                    "failed to write missing embed diagnostic stub {}: {}",
                    dst.display(),
                    err
                );
            }
            println!(
                "cargo:warning={stem} is not built yet ({}), so this kernel embeds a placeholder that cannot start. That is fine for check, clippy and tests; for an image that boots, run `{}`",
                src.display(),
                build_image()
            );
            return dst;
        }
        println!(
            "cargo:warning={stem} is not built yet ({}) and a release kernel embeds it. Run `{} --release`",
            src.display(),
            build_image()
        );
        return src.to_path_buf();
    }

    let embed_dir = out_dir.join("embed");
    if let Err(err) = std::fs::create_dir_all(&embed_dir) {
        panic!(
            "failed to create embed dir {}: {}",
            embed_dir.display(),
            err
        );
    }
    let dst = embed_dir.join(format!("{}.elf", stem));

    if let Some(tool) = objcopy {
        match Command::new(tool)
            .arg("--strip-debug")
            .arg(src)
            .arg(&dst)
            .status()
        {
            Ok(status) if status.success() => return dst,
            Ok(status) => {
                println!(
                    "cargo:warning={} --strip-debug failed for {} (status={}); fallback to copy",
                    tool,
                    src.display(),
                    status
                );
            }
            Err(err) => {
                println!(
                    "cargo:warning={} --strip-debug failed for {} ({}); fallback to copy",
                    tool,
                    src.display(),
                    err
                );
            }
        }
    }

    if let Err(err) = std::fs::copy(src, &dst) {
        panic!(
            "failed to copy embed source {} -> {}: {}",
            src.display(),
            dst.display(),
            err
        );
    }
    dst
}

fn generate_spec_codegen(out_dir: &std::path::Path) {
    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = match manifest_dir.parent() {
        Some(p) => p.to_path_buf(),
        None => return,
    };
    let gen_dir = root.join("gen");

    let mut out = String::new();
    out.push_str("// @generated by kernel/build.rs — DO NOT EDIT\n");
    out.push_str("// This file embeds gen/* outputs (Phase 0.5) into the kernel crate.\n\n");

    let spec = gen_dir.join("kernel_spec_hash.rs");
    if spec.exists() {
        if let Ok(body) = std::fs::read_to_string(&spec) {
            out.push_str(&body);
            out.push('\n');
        }
    } else {
        out.push_str("pub const HAS_GENERATED: bool = false;\n");
        out.push_str("pub const SPEC_HASH_HEX: &str = \"\";\n");
        out.push_str("pub const SPEC_HASH: [u8; 32] = [0u8; 32];\n");
    }

    for (filename, mod_name) in [
        ("kernel_resource_quotas.rs", "resource_quotas"),
        ("kernel_bindings.rs", "bindings"),
        ("kernel_caps_init.rs", "caps_init"),
        ("kernel_namespace_acl.rs", "namespace_acl"),
    ] {
        let path = gen_dir.join(filename);
        if path.exists() {
            if let Ok(body) = std::fs::read_to_string(&path) {
                out.push('\n');
                out.push_str("#[allow(dead_code)]\n");
                out.push_str("pub mod ");
                out.push_str(mod_name);
                out.push_str(" {\n");
                out.push_str(&body);
                if !body.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("}\n");
            }
        }
    }

    let out_path = out_dir.join("kagiroi_generated.rs");
    std::fs::write(&out_path, out.as_bytes()).expect("write kagiroi_generated.rs");
}
