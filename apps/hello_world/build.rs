fn main() {
    if std::env::var("TARGET").as_deref() == Ok("wasm32-unknown-unknown") {
        println!("cargo:rustc-link-arg=--no-entry");
        println!("cargo:rustc-link-arg=--export=_start");
    }
    if matches!(std::env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("none")) {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let linker_script = format!("{}/linker.ld", manifest_dir);
        println!("cargo:rustc-link-arg=-no-pie");
        println!("cargo:rustc-link-arg=-static");
        println!("cargo:rustc-link-arg=--no-dynamic-linker");
        println!("cargo:rustc-link-arg=-T{}", linker_script);
    }
    if std::env::var_os("CARGO_FEATURE_BIGNUM_PROOF_PROBE").is_some()
        && std::env::var("TARGET").as_deref() == Ok("aarch64-unknown-none")
    {
        let source = "vendor/s2n-bignum/bignum_add.S";
        let header = "vendor/s2n-bignum/_internal_s2n_bignum_arm.h";
        let object =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("bignum_add.o");
        let result = std::process::Command::new("clang")
            .args([
                "--target=aarch64-unknown-none",
                "-c",
                source,
                "-Ivendor/s2n-bignum",
                "-o",
            ])
            .arg(&object)
            .status()
            .expect("AArch64 assembler");
        assert!(result.success(), "assemble pinned s2n-bignum source");
        println!("cargo:rustc-link-arg={}", object.display());
        println!("cargo:rerun-if-changed={source}");
        println!("cargo:rerun-if-changed={header}");
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=linker.ld");
}
