use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-env-changed=KAGIROI_KEX_DIR");
    if env::var_os("CARGO_FEATURE_EMBED").is_none()
        || env::var("CARGO_CFG_TARGET_OS").expect("missing Cargo target OS") != "none"
    {
        return Ok(());
    }
    let mut kex_dir = PathBuf::from(env::var_os("KAGIROI_KEX_DIR").expect("missing KEX directory"));
    if env::var_os("CARGO_FEATURE_RELEASE_PRODUCT").is_some() {
        // One fixed signed product may be measured on the regular development
        // carrier. The caller cannot substitute a path or change package bytes.
        if kex_dir.file_name() != Some(std::ffi::OsStr::new("dev-fast")) {
            return Err(io::Error::other(
                "release-DisplayOS measurement needs the dev-fast carrier",
            ));
        }
        kex_dir.set_file_name("release");
    }
    let source = kex_dir.join("displayos.kex");
    println!("cargo:rerun-if-changed={}", source.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("missing Cargo output directory"));
    let temporary = out.join("displayos.kex.tmp");
    let mut input = fs::File::open(&source)
        .unwrap_or_else(|error| panic!("open {}: {error}", source.display()));
    let expected = input.metadata()?.len();
    let mut snapshot = fs::File::create(&temporary)?;
    if io::copy(&mut input, &mut snapshot)? != expected {
        return Err(io::Error::other("DisplayOS input changed during the build"));
    }
    drop(snapshot);
    fs::rename(temporary, out.join("displayos.kex"))
}
