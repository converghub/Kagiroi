//! Measurement harness linked only in the S3 packer experiment and these tests.
//! Each serializer reports its actual output length and temporary Vec capacity.
//! These counters describe descriptor buffers, not the process's total heap.
use super::{KexArch, Path, Result};
use anyhow::ensure;
use sha2::{Digest, Sha256};
use std::cell::Cell;

thread_local! {
    static DESCRIPTORS: Cell<[usize; 3]> = const { Cell::new([0; 3]) };
}

pub(super) fn observe(len: usize, capacity: usize) {
    let [allocations, reserved, emitted] = DESCRIPTORS.get();
    DESCRIPTORS.set([
        allocations + usize::from(capacity > 0),
        reserved + capacity,
        emitted + len,
    ]);
}

type Encoder = fn(&Path, &[u8], KexArch, usize) -> Result<(Vec<u8>, String)>;

pub(super) fn pack(
    [original, previous, current]: [Encoder; 3],
    input: &Path,
    elf: &[u8],
    arch: KexArch,
    pages: usize,
) -> Result<(Vec<u8>, String)> {
    let run = |encode: Encoder| -> Result<_> {
        DESCRIPTORS.set([0; 3]);
        let output = encode(input, elf, arch, pages)?;
        Ok((output, DESCRIPTORS.take()))
    };
    // Keep at most one reference image alongside the candidate. Never open the
    // destination until both complete signed byte streams and CAS IDs agree.
    let (result, after) = run(current)?;
    let reference = |encode| -> Result<_> {
        let (expected, stats) = run(encode)?;
        ensure!(expected == result, "S3 signed KEX or CAS changed");
        Ok(stats)
    };
    let initial = reference(original)?;
    let before = reference(previous)?;
    ensure!(
        initial[0] >= before[0]
            && initial[1] >= before[1]
            && before[0] > after[0]
            && before[1] > after[1]
            && after[2] > 0
            && before[2] == after[2]
            && initial[2] == after[2],
        "S3 descriptor allocation regression"
    );
    println!(
        "KGS3PK1 {} {} {} {initial:?} {before:?} {after:?}",
        hex::encode(Sha256::digest(elf)),
        hex::encode(Sha256::digest(&result.0)),
        hex::encode(Sha256::digest(include_bytes!(
            "../../../xtask/src/cmd/kex/encoding.rs"
        )))
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original(_: &Path, elf: &[u8], _: KexArch, _: usize) -> Result<(Vec<u8>, String)> {
        observe(elf.len(), elf.len());
        Ok((elf.to_vec(), "cas".into()))
    }

    fn current(_: &Path, elf: &[u8], _: KexArch, _: usize) -> Result<(Vec<u8>, String)> {
        observe(elf.len(), 0);
        Ok((elf.to_vec(), "cas".into()))
    }

    #[test]
    fn compare_requires_all_bytes_cas_and_reduced_descriptor_storage() {
        let run = |cases| pack(cases, Path::new("test"), b"signed", KexArch::AARCH64, 64);
        assert_eq!(run([original, original, current]).unwrap().0, b"signed");
        assert!(run([original, current, current]).is_err());
        assert!(run([original, original, original]).is_err());
        assert!(
            run([
                original,
                |p, e, a, s| {
                    let (mut bytes, cas) = original(p, e, a, s)?;
                    *bytes.last_mut().unwrap() ^= 1;
                    Ok((bytes, cas))
                },
                current
            ])
            .is_err()
        );
        assert!(
            run([
                |p, e, a, s| {
                    let (bytes, _) = original(p, e, a, s)?;
                    Ok((bytes, "wrong".into()))
                },
                original,
                current
            ])
            .is_err()
        );
    }
}
