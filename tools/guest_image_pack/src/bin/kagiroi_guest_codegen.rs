//! Run the same KXPS generator as xtask in the offline guest.
#[allow(dead_code)]
#[path = "../../../../xtask/src/cmd/regen.rs"]
mod regen;
use anyhow::{Result, bail, ensure};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [specification, directory] = args.as_slice() else {
        bail!("usage: kagiroi_guest_codegen <kxps.toml> <new-generation-directory>")
    };
    let dest = Path::new(directory);
    ensure!(!dest.exists(), "generation directory already exists");
    regen::regen(Path::new(specification), dest)
}
