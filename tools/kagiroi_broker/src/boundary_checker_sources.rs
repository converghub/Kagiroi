//! Files compiled into the shared boundary checker (test-only fixtures are excluded).
use sha2::{Digest, Sha256};
use std::{io, path::Path};

pub const PATHS: &[&str] = &[
    "xtask/src/cmd/boundary_policy.rs",
    "xtask/src/cmd/boundary_policy/build_inputs.rs",
    "xtask/src/cmd/boundary_policy/personality_ownership.rs",
    "xtask/src/cmd/boundary_policy/source_checks.rs",
    "xtask/src/cmd/boundary_policy/source_io.rs",
    "xtask/src/cmd/boundary_policy/step_order.rs",
];

pub fn digest<B: AsRef<[u8]>>(
    mut read: impl FnMut(usize, &str) -> io::Result<B>,
) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"kagiroi.boundary-checker-sources.v1\0");
    for (index, path) in PATHS.iter().enumerate() {
        let data = read(index, path)?;
        let bytes = data.as_ref();
        hash.update((path.len() as u64).to_be_bytes());
        hash.update(path.as_bytes());
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    Ok(format!("sha256:{:x}", hash.finalize()))
}

pub fn from_root(root: &Path) -> io::Result<String> {
    digest(|_, path| std::fs::read(root.join(path)))
}
