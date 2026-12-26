//! Inputs of a production image built inside a private Kagiroi workspace.
use std::path::{Path, PathBuf};

// Compile the ABI-owned numeric definitions directly into the build script.
// The kernel target still links the complete ABI library.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
#[path = "../../abi/src/linux_workspace_boot.rs"]
mod linux_workspace;

const SOURCE: &str = "/tmp/.kagiroi-rootfs.cpio";

struct WorkspaceIdentity {
    generation: u64,
    device: u64,
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn workspace_identity() -> WorkspaceIdentity {
    let result: isize;
    unsafe {
        std::arch::asm!("svc 0", in("x8") linux_workspace::CHANNEL_SYSCALL_NUMBER,
            inlateout("x0") linux_workspace::OWN_GENERATION => result,
            in("x1") 0u64, in("x2") 0u64, in("x3") 0u64, in("x4") 0u64, in("x5") 0u64,
            options(nostack));
    }
    assert!(result > 0, "current process has no Kagiroi workspace");
    let generation = result as u64;
    WorkspaceIdentity {
        generation,
        device: generation | linux_workspace::VIEW_TAG,
    }
}
#[cfg(not(all(target_os = "linux", target_arch = "aarch64")))]
fn workspace_identity() -> WorkspaceIdentity {
    panic!("guest-native inputs require the enrolled AArch64 Kagiroi guest");
}

pub(super) fn rootfs() -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    assert_eq!(std::env::var("TARGET").unwrap(), "aarch64-unknown-none");
    let meta = std::fs::symlink_metadata(SOURCE).expect("missing read-only disk input");
    assert_eq!(meta.dev(), workspace_identity().device);
    assert_eq!(meta.ino(), 2, "unexpected input inode");
    assert!(meta.is_file() && meta.mode() & 0o777 == 0o400);
    assert!((1..=1024 * 1024 * 1024).contains(&meta.len()));
    assert!(std::env::var_os("CARGO_FEATURE_OMIT_COMPAT_INITRAMFS").is_none());
    let size = meta.len();
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rustc-link-arg-bin=kagiroi_kernel=--defsym=kagiroi_guest_rootfs_size={size}");
    PathBuf::from(SOURCE)
}

pub(super) fn linux_compat(out: &Path, target: &Path, triple: &str, profile: &str) -> PathBuf {
    let scope = workspace_identity().generation;
    let producer = target.join(triple).join(profile).join("linux_compat_guest");
    let snapshot = out.join("guest-linux-compat.elf");
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("build_support/guest_linux_compat.py");
    let status = std::process::Command::new("python3")
        .env("PATH", "/usr/bin")
        .args(["-I", "-S", "-B"])
        .arg(helper)
        .arg(scope.to_string())
        .arg(&producer)
        .arg(&snapshot)
        .status()
        .expect("start guest LinuxCompat verifier");
    assert!(
        status.success(),
        "guest LinuxCompat producer failed verification"
    );
    snapshot
}
