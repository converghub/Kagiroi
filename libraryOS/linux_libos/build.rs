fn main() {
    // This package has debug assertions disabled even in dev-fast.
    println!("cargo:rustc-check-cfg=cfg(recovery_diagnostic)");
    if std::env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rustc-cfg=recovery_diagnostic");
    }
    // The image is linked at a fixed address in every Linux execution
    // (`LINUX_LIBOS_BASE_V1`): no relocations, no dynamic linker.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
    {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg-bins=-no-pie");
        println!("cargo:rustc-link-arg-bins=-static");
        println!("cargo:rustc-link-arg-bins=--no-dynamic-linker");
        println!("cargo:rustc-link-arg-bins=-T{manifest_dir}/linker.ld");
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=linker.ld");
    // A rollback exchanges the original inode back into place, preserving
    // its old mtime. Watch the directory entry that changes on every swap.
    println!("cargo:rerun-if-changed=src/projection");
}
