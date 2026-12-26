//! Package one AArch64 ELF produced in an offline Kagiroi build workspace.
#[path = "../../../abi/src/arch_ids.rs"]
pub mod arch_ids;
#[path = "../../../abi/src/kex_wire.rs"]
pub mod kex_wire;

use anyhow::{Context, Result, bail};
use kagiroi_pqc::{Signer, SigningKey};
#[path = "../../../libraryOS/ioos/src/elf/image_sha256.rs"]
pub mod image_digest;
use image_digest::Sha256Stream;
use std::{fs, io::Write, path::Path};

// The S3 comparison compiles one copy for each encoding under test.
// Bind the seed (or its guest rewrite) in each copy's own module.
macro_rules! kex_descriptor_seed {
    ($($item:item)*) => { $($item)* };
}
include!("../../../xtask/src/cmd/kex/encoding.rs");

#[cfg(test)]
mod compare;

fn hash_kex_content_and_cas(prefix: &[u8]) -> Result<([u8; 32], [u8; 32])> {
    #[cfg(target_arch = "aarch64")]
    let mut hash = if std::arch::is_aarch64_feature_detected!("sha2") {
        // SAFETY: GNU auxv (or the native host) grants SHA2 across process migration.
        unsafe { Sha256Stream::with_arm_sha2() }
    } else {
        Sha256Stream::new()
    };
    #[cfg(not(target_arch = "aarch64"))]
    let mut hash = Sha256Stream::new();
    hash.update(prefix);
    let digest = hash.clone().finalize();
    hash.update(&digest);
    Ok((digest, hash.finalize()))
}

fn detached_signature_dir() -> std::path::PathBuf {
    Path::new("dist/kex-signatures").to_owned()
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (input, output, stack, prepare, detached) = match args.as_slice() {
        [input, output, stack] => (input, output, stack, false, None),
        [mode, input, output, stack] if mode == "prepare" => (input, output, stack, true, None),
        [mode, input, output, stack, sig] if mode == "seal" => {
            (input, output, stack, false, Some(sig))
        }
        _ => bail!(
            "usage: kagiroi_guest_image_pack [prepare] <elf> <new-output> <stack-pages> | seal <elf> <new-kex> <stack-pages> <detached-signature>"
        ),
    };
    let pages: usize = stack.to_str().context("invalid stack size")?.parse()?;
    anyhow::ensure!(
        pages > 0 && pages <= u32::MAX as usize / 4096,
        "stack size is outside the KEX header range"
    );
    let input = Path::new(input);
    let elf = fs::read(input)?;
    let arch = match read_u16_le(&elf, 18)? {
        EM_AARCH64 => KexArch::AARCH64,
        EM_X86_64 => KexArch::X86_64,
        _ => bail!("unsupported ELF architecture"),
    };
    let (packed, digest) = if prepare || detached.is_some() {
        let (mut message, digest) = prepare_kex(input, &elf, arch, pages)?;
        if let Some(path) = detached {
            anyhow::ensure!(
                kex_wire::kex_external_signing(),
                "seal requires a provisioned KEX public key"
            );
            attach_verified_signature(
                &mut message,
                kex_wire::kex_verification_key(),
                &read_signature(path.as_ref())?,
            )?;
        }
        (message, digest)
    } else {
        encode_kex(input, &elf, arch, pages)?
    };
    let mut destination = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(output)?;
    destination.write_all(&packed)?;
    destination.sync_all()?;
    println!("{digest}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn branched_hash_matches_both_full_wire_prefixes_at_padding_boundaries() {
        let bytes: Vec<u8> = (0..8193).map(|i| (i % 251) as u8).collect();
        for len in [0, 1, 55, 56, 63, 64, 65, 127, 4096, 8193] {
            let prefix = &bytes[..len];
            let (digest, cas) = hash_kex_content_and_cas(prefix).unwrap();
            assert_eq!(&digest[..], &Sha256::digest(prefix)[..]);
            let full = [prefix, &digest].concat();
            assert_eq!(&cas[..], &Sha256::digest(full)[..]);
        }
    }

    #[test]
    fn planned_size_includes_alignment_and_rejects_unencodable_offsets() {
        let first = KexSegmentDesc {
            align_log2: 12,
            filesz: 4100,
            ..Default::default()
        };
        let last = KexSegmentDesc {
            align_log2: 16,
            filesz: 3,
            ..Default::default()
        };
        let tail = 12 + 32 + kagiroi_pqc::SIGNATURE_BYTES;
        assert_eq!(
            signed_image_len(184, &[first, last]).unwrap(),
            65536 + 8 + tail
        );
        assert_eq!(
            signed_image_len(184, &[KexSegmentDesc { filesz: 0, ..last }]).unwrap(),
            65536 + tail
        );
        assert!(
            signed_image_len(
                184,
                &[KexSegmentDesc {
                    align_log2: 32,
                    ..last
                }]
            )
            .is_err()
        );
        assert!(
            signed_image_len(
                184,
                &[KexSegmentDesc {
                    filesz: u64::MAX,
                    ..last
                }]
            )
            .is_err()
        );
        assert!(signed_image_len(usize::MAX, &[first]).is_err());
        assert!(signed_image_len(u32::MAX as usize - 39, &[]).is_err());
    }

    #[test]
    fn signed_output_is_readable_and_authenticated_with_the_runtime_abi() {
        use abi::spawn::{
            KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87, KEX_MAGIC, KEX_SIG_LEN_ML_DSA_87, KEX_VERSION_V2,
            KexHashDescV1, KexHeaderV1,
        };
        let mut elf = [0u8; 120];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[16..18].copy_from_slice(&2u16.to_le_bytes());
        elf[18..20].copy_from_slice(&183u16.to_le_bytes());
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());
        elf[56..58].copy_from_slice(&1u16.to_le_bytes());
        elf[64..68].copy_from_slice(&1u32.to_le_bytes());
        elf[68..72].copy_from_slice(&5u32.to_le_bytes());
        elf[96..104].copy_from_slice(&120u64.to_le_bytes());
        elf[104..112].copy_from_slice(&120u64.to_le_bytes());
        let (out, cas) = encode_kex(Path::new("app"), &elf, KexArch::AARCH64, 4).unwrap();
        assert_eq!(read_u32_le(&out, 0).unwrap(), KEX_MAGIC);
        assert_eq!(read_u16_le(&out, 4).unwrap(), KEX_VERSION_V2);
        assert_eq!(
            read_u16_le(&out, 6).unwrap(),
            abi::spawn::KexArch::AARCH64.0
        );
        assert_eq!(
            read_u32_le(&out, 12).unwrap() as usize,
            size_of::<KexHeaderV1>()
        );
        let desc =
            read_u32_le(&out, core::mem::offset_of!(KexHeaderV1, hash_desc_off)).unwrap() as usize;
        let digest = read_u32_le(
            &out,
            desc + core::mem::offset_of!(KexHashDescV1, digest_off),
        )
        .unwrap() as usize;
        let sig = read_u32_le(&out, core::mem::offset_of!(KexHeaderV1, sig_off)).unwrap() as usize;
        assert_eq!(out.len() - sig, KEX_SIG_LEN_ML_DSA_87 as usize);
        assert_eq!(&out[digest..sig], &Sha256::digest(&out[..digest])[..]);
        assert_eq!(cas, hex::encode(Sha256::digest(&out[..sig])));
        kagiroi_pqc::verify(
            KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87,
            &out[..sig],
            &out[sig..],
        )
        .unwrap();
        let (mut prepared, prepared_cas) =
            prepare_kex(Path::new("app"), &elf, KexArch::AARCH64, 4).unwrap();
        assert_eq!(prepared.as_slice(), &out[..sig]);
        assert_eq!(prepared_cas, cas);
        let reserved = prepared.capacity();
        assert!(
            reserved >= out.len(),
            "sealing would reallocate the unsigned image"
        );
        let key = KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87;
        let signature = &out[sig..];
        let mut altered = signature.to_vec();
        altered[0] ^= 1;
        for invalid in [
            &signature[..64],
            &signature[..signature.len() - 1],
            altered.as_slice(),
            &out[sig - 1..],
        ] {
            assert!(attach_verified_signature(&mut prepared, key, invalid).is_err());
            assert_eq!(prepared.as_slice(), &out[..sig]);
        }
        assert!(attach_verified_signature(&mut prepared, &key[..32], signature).is_err());
        prepared[4] ^= 1;
        assert!(attach_verified_signature(&mut prepared, key, signature).is_err());
        prepared[4] ^= 1;
        attach_verified_signature(&mut prepared, key, signature).unwrap();
        assert_eq!(prepared, out);
        assert_eq!(prepared.capacity(), reserved);
    }
}
