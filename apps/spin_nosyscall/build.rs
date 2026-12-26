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
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=linker.ld");
}
