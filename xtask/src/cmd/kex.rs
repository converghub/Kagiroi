use crate::env::arch::TargetArch;
use crate::env::build_env::cargo_profile_dir;
use crate::env::env_utils::workspace_root;
use crate::util::fs_utils;
use crate::util::host_sha256::HostSha256;
use abi::kex_wire;
use anyhow::{Context, Result, bail};
use kagiroi_pqc::{Signer, SigningKey};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

// The guest uses the seed to reproduce the experiment. In the developer
// tool only the test binary retains it as an independent byte oracle.
macro_rules! kex_descriptor_seed {
    ($($item:item)*) => {
        #[cfg(test)]
        mod seed {
            use super::*;
            $($item)*

            pub(super) fn compare(h: &KexHeaderV1, s: &KexSegmentDesc, d: &KexHashDescV1) {
                let header: [u8; 104] = super::encode_header(h);
                let segment: [u8; 40] = super::encode_segment_desc(s);
                let hash: [u8; 12] = super::encode_hash_desc(d);
                assert_eq!(header[..], encode_header(h));
                assert_eq!(segment[..], encode_segment_desc(s));
                assert_eq!(hash[..], encode_hash_desc(d));
                assert_eq!(header[100..], [0; 4]);
            }
        }
    };
}

include!("kex/encoding.rs");
include!("kex/adopted.rs");

fn detached_signature_dir() -> PathBuf {
    workspace_root().join("dist/kex-signatures")
}

#[derive(Clone, Debug)]
pub struct KexBuildResult {
    pub program: String,
    pub out_path: PathBuf,
    pub cas_hash: String,
    pub bytes: usize,
}

#[cfg(test)]
fn hash_kex_bytes(bytes: &[u8]) -> Result<[u8; 32]> {
    let mut hasher = HostSha256::new("KEX")?;
    hasher.update(bytes)?;
    hasher.finalize()
}

fn hash_kex_prefix(prefix: &[u8]) -> Result<([u8; 32], HostSha256)> {
    let mut hash = HostSha256::new("KEX")?;
    hash.update(prefix)?;
    Ok((hash.clone().finalize()?, hash))
}

fn hash_kex_content_and_cas(prefix: &[u8]) -> Result<([u8; 32], [u8; 32])> {
    let (digest, mut hash) = hash_kex_prefix(prefix)?;
    hash.update(&digest)?;
    Ok((digest, hash.finalize()?))
}

fn kex_arch(arch: TargetArch) -> KexArch {
    match arch {
        TargetArch::X86_64 => KexArch::X86_64,
        TargetArch::Aarch64 => KexArch::AARCH64,
    }
}

fn kex_output_dir(arch: TargetArch, release: bool) -> PathBuf {
    let profile = cargo_profile_dir(release);
    workspace_root()
        .join("gen")
        .join("kex")
        .join(arch.user_target())
        .join(profile)
}

fn program_elf_path(program: &str, arch: TargetArch, release: bool) -> PathBuf {
    let profile = cargo_profile_dir(release);
    let target_dir = crate::paths::out_paths::resolve_cargo_target_dir();
    target_dir
        .join(arch.user_target())
        .join(profile)
        .join(program)
}

#[path = "../../../libraryOS/common/hello_probe.rs"]
pub(crate) mod hello_probe;
pub(super) const WAYLAND_PROBE_ELF: &str = "wayland_probe_xdg_toplevel.elf";

/// These probes perform Linux operations implemented by the in-process libOS.
/// A native KEX bypasses its startup and cannot exercise that contract.
pub(super) fn linux_hello_probe(arch: TargetArch) -> Option<&'static str> {
    if !matches!(arch, TargetArch::Aarch64) {
        return None;
    }
    hello_probe::selected(&std::env::var("HELLO_WORLD_FEATURES").ok()?)
}

pub(super) fn publish_linux_hello_probe(arch: TargetArch, release: bool) -> Result<()> {
    let Some(name) = linux_hello_probe(arch) else {
        return Ok(());
    };
    let (elf, _) = super::dev_hotload::prepare_inline_elf_payload(
        arch,
        release,
        "hello_world",
        &program_elf_path("hello_world", arch, release),
    )?;
    anyhow::ensure!(
        elf.starts_with(b"\x7fELF") && elf.len() <= 1024 * 1024,
        "LINUX_HELLO_PROBE_COMPACT_ELF_REQUIRED"
    );
    fs_utils::write_if_changed(&kex_output_dir(arch, release).join(name), &elf)?;
    Ok(())
}

pub(super) fn publish_wayland_probe_elf(arch: TargetArch, release: bool) -> Result<()> {
    if !matches!(arch, TargetArch::Aarch64) {
        return Ok(());
    }
    use abi::spawn::{SPAWN_RING_ENTRY_STRIDE_V2, SpawnRequestV1, SpawnRingEntryV2};

    let program = "wayland_probe_xdg_toplevel";
    let (elf, _) = super::dev_hotload::prepare_inline_elf_payload(
        arch,
        release,
        program,
        &program_elf_path(program, arch, release),
    )?;
    let image_capacity = SPAWN_RING_ENTRY_STRIDE_V2
        - size_of::<SpawnRingEntryV2>()
        - size_of::<SpawnRequestV1>()
        - size_of::<[u8; 32]>();
    anyhow::ensure!(
        elf.starts_with(b"\x7fELF") && elf.len() <= image_capacity,
        "Wayland probe ELF does not fit in the spawn ring"
    );
    fs_utils::write_if_changed(&kex_output_dir(arch, release).join(WAYLAND_PROBE_ELF), &elf)?;
    Ok(())
}

pub fn build_kex_for_program(
    program: &str,
    arch: TargetArch,
    release: bool,
    stack_pages: usize,
) -> Result<KexBuildResult> {
    build_kex_for_program_with_output_name(program, program, arch, release, stack_pages)
}

pub fn build_kex_for_program_with_output_name(
    program: &str,
    output_name: &str,
    arch: TargetArch,
    release: bool,
    stack_pages: usize,
) -> Result<KexBuildResult> {
    let elf_path = program_elf_path(program, arch, release);
    let elf = fs::read(&elf_path)
        .with_context(|| format!("ELF の読み込みに失敗しました: {}", elf_path.display()))?;

    publish_program_kex(
        output_name,
        &elf_path,
        std::borrow::Cow::Owned(elf),
        arch,
        release,
        stack_pages,
    )
}

pub(super) fn publish_program_kex(
    output_name: &str,
    elf_path: &std::path::Path,
    elf: std::borrow::Cow<'_, [u8]>,
    arch: TargetArch,
    release: bool,
    stack_pages: usize,
) -> Result<KexBuildResult> {
    let (out, cas_hash) = signed_kex_projection(elf_path, &elf, arch, stack_pages)?;
    let out_dir = kex_output_dir(arch, release);
    let cas_dir = out_dir.join("cas");
    fs::create_dir_all(&cas_dir)
        .with_context(|| format!("KEX出力ディレクトリ作成に失敗: {}", cas_dir.display()))?;
    let out_path = out_dir.join(format!("{output_name}.kex"));
    let cas_path = cas_dir.join(format!("{cas_hash}.kex"));
    // Only the owned ELF scratch copy is dead after projection. It can
    // serve a larger read window without allocating a second large Vec.
    // The completed guest task retains its own immutable ELF for audit.
    match elf {
        std::borrow::Cow::Owned(mut scratch) => {
            let n = scratch.len().min(KEX_REUSE_BYTES);
            publish_with_buffer(&out_path, &cas_path, &out, &mut scratch[..n])?;
        }
        std::borrow::Cow::Borrowed(_) => publish_signed_kex_files(&out_path, &cas_path, &out)?,
    }

    Ok(KexBuildResult {
        program: output_name.to_string(),
        out_path,
        cas_hash,
        bytes: out.len(),
    })
}

const KEX_COMPARE_BYTES: usize = 64 * 1024;
const KEX_REUSE_BYTES: usize = 1024 * 1024;

// A matching length is only a hint. Handle short reads, premature EOF and
// an append after the metadata check. A final one-byte probe must see EOF.
fn kex_stream_matches(
    mut source: impl Read,
    mut expected: &[u8],
    buffer: &mut [u8],
) -> io::Result<bool> {
    if buffer.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    loop {
        let limit = expected.len().max(1).min(buffer.len());
        let count = match source.read(&mut buffer[..limit]) {
            Ok(0) => return Ok(expected.is_empty()),
            Ok(n) if n <= limit => n,
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        let Some(rest) = expected.strip_prefix(&buffer[..count]) else {
            return Ok(false);
        };
        expected = rest;
    }
}

fn stored_kex_matches(path: &Path, expected: &[u8], buffer: &mut [u8]) -> io::Result<bool> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if metadata.len() != expected.len() as u64 {
        return Ok(false);
    }
    kex_stream_matches(file, expected, buffer)
}

fn publish_signed_kex_files(head: &Path, cas: &Path, signed: &[u8]) -> Result<()> {
    let mut buffer = [0u8; KEX_COMPARE_BYTES];
    publish_with_buffer(head, cas, signed, &mut buffer)
}

fn publish_with_buffer(head: &Path, cas: &Path, signed: &[u8], buffer: &mut [u8]) -> Result<()> {
    // The CAS name omits the signature. Check both copies independently
    // against every byte of the newly produced signed image.
    for (name, path) in [("KEX", head), ("KEX CAS", cas)] {
        if !stored_kex_matches(path, signed, buffer)
            .with_context(|| format!("{name} 読み込みに失敗: {}", path.display()))?
        {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, signed)
                .with_context(|| format!("{name} 書き込みに失敗: {}", path.display()))?;
        }
    }
    Ok(())
}

/// Canonical ELF-to-KEX transform, shared by the publisher and the image
/// reader that binds its embedded signed bytes back to a Cargo executable.
pub(crate) fn signed_kex_projection(
    elf_path: &std::path::Path,
    elf: &[u8],
    arch: TargetArch,
    stack_pages: usize,
) -> Result<(Vec<u8>, String)> {
    encode_kex(elf_path, elf, kex_arch(arch), stack_pages)
}

pub fn ensure_kex_dir(arch: TargetArch, release: bool) -> PathBuf {
    let dir = kex_output_dir(arch, release);
    if let Err(err) = fs::create_dir_all(&dir) {
        eprintln!("⚠️ KEX 出力ディレクトリ作成に失敗: {err}");
    }
    dir
}

pub fn kex_dir_for_build(arch: TargetArch, release: bool) -> PathBuf {
    kex_output_dir(arch, release)
}

/// Extract the image identity from a canonical signed build output. Recompute
/// its embedded hash and signature; the file hash is a different identity.
pub(crate) fn verified_build_image_digest(
    bytes: &[u8],
    arch: TargetArch,
) -> Result<abi::proof::Digest256> {
    Ok(verified_build_digests(bytes, arch)?.0)
}

/// Return the embedded image digest and the publisher's CAS key. The CAS
/// covers the image and its embedded digest, up to the signature. Verify
/// the entire signature before either identity can be used.
pub(super) fn verified_build_digests(
    bytes: &[u8],
    arch: TargetArch,
) -> Result<(abi::proof::Digest256, [u8; 32])> {
    let (digest_off, sig) = build_layout(bytes, arch)?;
    KexFile::hash(bytes)?.authenticate(digest_off, sig)
}

/// These two identities cover different lengths of the same signed file.
pub(crate) struct VerifiedBuildFile {
    pub(crate) image: abi::proof::Digest256,
    pub(crate) file_sha256: [u8; 32],
}

pub(crate) fn verified_build_file(bytes: &[u8], arch: TargetArch) -> Result<VerifiedBuildFile> {
    let (digest_off, sig) = build_layout(bytes, arch)?;
    let file = KexFile::hash(bytes)?;
    let file_sha256 = file.file_sha256()?;
    let (image, _) = file.authenticate(digest_off, sig)?;
    Ok(VerifiedBuildFile { image, file_sha256 })
}

fn build_layout(bytes: &[u8], arch: TargetArch) -> Result<(usize, usize)> {
    let header_len = core::mem::size_of::<KexHeaderV1>();
    if bytes.len() < header_len
        || read_u32_le(bytes, 0)? != KEX_MAGIC
        || read_u16_le(bytes, 4)? != KEX_VERSION_V2
        || read_u16_le(bytes, 6)? != kex_arch(arch).0
        || read_u32_le(bytes, 12)? as usize != header_len
    {
        bail!("INITIAL_EXPORT_HELLO_KEX_HEADER_INVALID");
    }
    let desc = read_u32_le(bytes, core::mem::offset_of!(KexHeaderV1, hash_desc_off))? as usize;
    let sig = read_u32_le(bytes, core::mem::offset_of!(KexHeaderV1, sig_off))? as usize;
    if desc < header_len || read_u16_le(bytes, desc)? != 1 || read_u16_le(bytes, desc + 2)? != 0 {
        bail!("INITIAL_EXPORT_HELLO_KEX_HASH_DESCRIPTOR_INVALID");
    }
    let digest_off = read_u32_le(bytes, desc + 4)? as usize;
    if digest_off != desc + core::mem::size_of::<KexHashDescV1>()
        || read_u32_le(bytes, desc + 8)? != 32
        || sig != digest_off + 32
        || bytes.len() != sig + KEX_SIG_LEN_ML_DSA_87 as usize
        || read_u32_le(bytes, core::mem::offset_of!(KexHeaderV1, sig_len))? != KEX_SIG_LEN_ML_DSA_87
    {
        bail!("INITIAL_EXPORT_HELLO_KEX_LAYOUT_INVALID");
    }
    Ok((digest_off, sig))
}

/// A hash checkpoint tied to one immutable file. Placement searches can compare
/// the whole file before doing signature work. Only verification releases the
/// image identity and CAS key, and it always checks the bytes borrowed here.
pub(crate) struct KexFile<'a> {
    bytes: &'a [u8],
    digest: [u8; 32],
    signed: HostSha256,
}

impl<'a> KexFile<'a> {
    pub(crate) fn hash(bytes: &'a [u8]) -> Result<Self> {
        // Canonical v2 has a fixed trailer. Even a short or corrupt search
        // candidate must hash byte-for-byte as stored, including its actual
        // digest field. The layout check enforces these cuts before use.
        let sig = bytes.len().saturating_sub(KEX_SIG_LEN_ML_DSA_87 as usize);
        let digest_off = sig.saturating_sub(32);
        let (digest, mut signed) = hash_kex_prefix(&bytes[..digest_off])?;
        signed.update(&bytes[digest_off..sig])?;
        Ok(Self {
            bytes,
            digest,
            signed,
        })
    }

    pub(crate) fn file_sha256(&self) -> Result<[u8; 32]> {
        let sig = self
            .bytes
            .len()
            .saturating_sub(KEX_SIG_LEN_ML_DSA_87 as usize);
        let mut file = self.signed.clone();
        file.update(&self.bytes[sig..])?;
        file.finalize()
    }

    pub(crate) fn verify(self, arch: TargetArch) -> Result<(abi::proof::Digest256, [u8; 32])> {
        let (digest_off, sig) = build_layout(self.bytes, arch)?;
        self.authenticate(digest_off, sig)
    }

    fn authenticate(
        self,
        digest_off: usize,
        sig: usize,
    ) -> Result<(abi::proof::Digest256, [u8; 32])> {
        if self.bytes[digest_off..sig] != self.digest {
            bail!("INITIAL_EXPORT_HELLO_KEX_HASH_INVALID");
        }
        kagiroi_pqc::verify(
            abi::spawn::kex_verification_key(),
            &self.bytes[..sig],
            &self.bytes[sig..],
        )
        .map_err(|_| anyhow::anyhow!("INITIAL_EXPORT_HELLO_KEX_SIGNATURE_INVALID"))?;
        Ok((
            abi::proof::Digest256::from_bytes(self.digest),
            self.signed.finalize()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::spawn::KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87;
    use sha2::{Digest, Sha256};

    #[test]
    fn adopted_s3_serializers_match_the_seed_including_tls_and_padding() {
        for arch in [KexArch::X86_64, KexArch::AARCH64] {
            let h = KexHeaderV1 {
                magic: KEX_MAGIC,
                version: KEX_VERSION_V2,
                arch,
                flags: u32::MAX,
                header_len: 104,
                entry_vaddr: 0x1020_3040_5060_7080,
                initial_stack_size: 4096,
                reserved0: 0x1122,
                tls_desc: kex_wire::KexTlsDesc {
                    tdata_vaddr: u64::MAX,
                    tdata_filesz: 0x1234,
                    tdata_memsz: 0x5678,
                    tdata_align: 8,
                    reserved: 0xff00_ff00,
                },
                seg_table_off: 112,
                seg_count: 3,
                reserved1: 0xc001,
                import_table_off: 232,
                import_count: 13,
                reserved2: 0xc002,
                cap_manifest_off: 240,
                cap_count: 15,
                reserved3: 0xc003,
                str_table_off: 256,
                str_table_len: 512,
                hash_desc_off: 1024,
                sig_off: 1068,
                sig_len: KEX_SIG_LEN_ML_DSA_87,
            };
            let segment = KexSegmentDesc {
                vaddr: u64::MAX,
                memsz: 0x0102_0304_0506_0708,
                filesz: 0x8877_6655,
                fileoff: 0x4040_4040_4040_4040,
                perm: 1,
                kind: 128,
                align_log2: 12,
                flags: 255,
                reserved: u32::MAX,
            };
            let hash = KexHashDescV1 {
                alg: 1,
                flags: u16::MAX,
                digest_off: 0xfeed_cafe,
                digest_len: 32,
            };
            seed::compare(&h, &segment, &hash);
        }
    }

    fn kex_cas_hash_bytes(out: &[u8], sig_off: usize) -> Result<String> {
        let end = if sig_off == 0 {
            out.len()
        } else {
            core::cmp::min(sig_off, out.len())
        };
        Ok(hex::encode(hash_kex_bytes(&out[..end])?))
    }

    #[test]
    fn signed_kex_carries_valid_ml_dsa_87_signature() {
        let mut out = vec![0u8; core::mem::size_of::<KexHeaderV1>()];
        let hash_desc_off = align_up(out.len(), 8);
        out.resize(hash_desc_off, 0);
        let hash_desc = KexHashDescV1 {
            alg: 1,
            flags: 0,
            digest_off: (hash_desc_off + core::mem::size_of::<KexHashDescV1>()) as u32,
            digest_len: 32,
        };
        out.extend_from_slice(&encode_hash_desc(&hash_desc));
        let digest_off = hash_desc.digest_off as usize;
        out.resize(digest_off + 32, 0);
        let sig_off = digest_off + 32;
        out.resize(sig_off + KEX_SIG_LEN_ML_DSA_87 as usize, 0);
        let header = KexHeaderV1 {
            magic: KEX_MAGIC,
            version: KEX_VERSION_V2,
            arch: KexArch::AARCH64,
            flags: 0,
            header_len: core::mem::size_of::<KexHeaderV1>() as u32,
            entry_vaddr: 0,
            initial_stack_size: 0,
            reserved0: 0,
            tls_desc: Default::default(),
            seg_table_off: 0,
            seg_count: 0,
            reserved1: 0,
            import_table_off: 0,
            import_count: 0,
            reserved2: 0,
            cap_manifest_off: 0,
            cap_count: 0,
            reserved3: 0,
            str_table_off: 0,
            str_table_len: 0,
            hash_desc_off: hash_desc_off as u32,
            sig_off: sig_off as u32,
            sig_len: KEX_SIG_LEN_ML_DSA_87,
        };
        let header_bytes = encode_header(&header);
        out[..header_bytes.len()].copy_from_slice(&header_bytes);
        let digest = Sha256::digest(&out[..digest_off]);
        out[digest_off..digest_off + 32].copy_from_slice(&digest);
        let signing_key = SigningKey::from_seed((&DEV_KEX_SIGNING_SEED).into());
        let signature = signing_key.sign(&out[..sig_off]);
        out[sig_off..sig_off + KEX_SIG_LEN_ML_DSA_87 as usize].copy_from_slice(&signature.encode());

        assert_eq!(
            verified_build_image_digest(&out, TargetArch::Aarch64)
                .unwrap()
                .0,
            <[u8; 32]>::from(digest)
        );
        assert!(verified_build_image_digest(&out, TargetArch::X86_64).is_err());
        for offset in [
            0,
            4,
            12,
            core::mem::offset_of!(KexHeaderV1, hash_desc_off),
            hash_desc_off,
            digest_off,
            sig_off,
        ] {
            let mut corrupt = out.clone();
            corrupt[offset] ^= 1;
            assert!(verified_build_image_digest(&corrupt, TargetArch::Aarch64).is_err());
        }
        assert!(verified_build_image_digest(&out[..out.len() - 1], TargetArch::Aarch64).is_err());
        kagiroi_pqc::verify(
            KEX_DEV_SIGNING_PUBLIC_KEY_ML_DSA_87,
            &out[..sig_off],
            &out[sig_off..],
        )
        .expect("valid signature");
    }

    #[test]
    fn kex_hash_checkpoints_match_independent_sha256_at_trailer_boundaries() -> Result<()> {
        let trailer = 32 + KEX_SIG_LEN_ML_DSA_87 as usize;
        // Include non-canonical files: the file digest must cover the stored
        // digest field, never its recomputed substitute.
        for len in [
            0,
            1,
            31,
            32,
            63,
            64,
            65,
            trailer - 33,
            trailer - 32,
            trailer - 31,
            trailer - 1,
            trailer,
            trailer + 1,
            trailer + 55,
            trailer + 56,
            trailer + 63,
            trailer + 64,
            trailer + 65,
            trailer + 65_537,
        ] {
            let bytes: Vec<u8> = (0..len).map(|i| (i ^ (i >> 7)) as u8).collect();
            let file = KexFile::hash(&bytes)?;
            assert_eq!(
                file.file_sha256()?,
                <[u8; 32]>::from(Sha256::digest(&bytes))
            );
            if let Some(end) = len.checked_sub(trailer) {
                assert_eq!(file.digest, <[u8; 32]>::from(Sha256::digest(&bytes[..end])));
                assert_eq!(
                    file.signed.clone().finalize()?,
                    <[u8; 32]>::from(Sha256::digest(&bytes[..end + 32]))
                );
            }
            assert!(file.verify(TargetArch::Aarch64).is_err());
        }
        Ok(())
    }

    #[test]
    fn kex_verified_file_keeps_image_cas_and_whole_file_distinct() -> Result<()> {
        let (mut elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        for arch in [TargetArch::Aarch64, TargetArch::X86_64] {
            if arch == TargetArch::X86_64 {
                elf[18..20].copy_from_slice(&object::elf::EM_X86_64.to_le_bytes());
            }
            let (mut bytes, key) = signed_kex_projection(Path::new("guest"), &elf, arch, 1)?;
            // Use the on-wire offsets and independent one-shot software SHA.
            let desc =
                read_u32_le(&bytes, core::mem::offset_of!(KexHeaderV1, hash_desc_off))? as usize;
            let end = read_u32_le(&bytes, desc + 4)? as usize;
            let sig = read_u32_le(&bytes, core::mem::offset_of!(KexHeaderV1, sig_off))? as usize;
            let expected = verified_build_file(&bytes, arch)?;
            let (image, cas) = verified_build_digests(&bytes, arch)?;
            assert_eq!(
                expected.image.0,
                <[u8; 32]>::from(Sha256::digest(&bytes[..end]))
            );
            assert_eq!(cas, <[u8; 32]>::from(Sha256::digest(&bytes[..sig])));
            assert_eq!(
                expected.file_sha256,
                <[u8; 32]>::from(Sha256::digest(&bytes))
            );
            assert_eq!(hex::encode(cas), key);
            assert_eq!(image, expected.image);

            for offset in [end - 1, end, sig - 1, sig, bytes.len() - 1] {
                bytes[offset] ^= 1;
                let file = KexFile::hash(&bytes)?;
                assert_eq!(
                    file.file_sha256()?,
                    <[u8; 32]>::from(Sha256::digest(&bytes))
                );
                assert_eq!(
                    file.signed.clone().finalize()?,
                    <[u8; 32]>::from(Sha256::digest(&bytes[..sig]))
                );
                assert!(file.verify(arch).is_err());
                assert!(verified_build_file(&bytes, arch).is_err());
                bytes[offset] ^= 1;
            }
            assert!(verified_build_file(&bytes[..bytes.len() - 1], arch).is_err());
            bytes.push(0);
            assert!(verified_build_file(&bytes, arch).is_err());
            bytes.pop();
        }
        Ok(())
    }

    #[test]
    fn kex_rejects_wrong_machine_and_incomplete_program_headers() {
        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let path = std::path::Path::new("guest");
        assert!(signed_kex_projection(path, &elf, TargetArch::Aarch64, 1).is_ok());
        assert!(signed_kex_projection(path, &elf, TargetArch::X86_64, 1).is_err());
        let mut x86 = elf.clone();
        x86[18..20].copy_from_slice(&object::elf::EM_X86_64.to_le_bytes());
        assert!(signed_kex_projection(path, &x86, TargetArch::X86_64, 1).is_ok());
        assert!(signed_kex_projection(path, &x86, TargetArch::Aarch64, 1).is_err());
        let mut truncated = elf.clone();
        truncated[56..58].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(signed_kex_projection(path, &truncated, TargetArch::Aarch64, 1).is_err());
        let mut undersized = elf.clone();
        undersized[54..56].copy_from_slice(&1u16.to_le_bytes());
        assert!(signed_kex_projection(path, &undersized, TargetArch::Aarch64, 1).is_err());
    }

    #[test]
    fn kex_stream_matches_short_reads_and_requires_exact_eof() -> io::Result<()> {
        let mut buffer = [0u8; KEX_COMPARE_BYTES];
        let n = buffer.len();
        assert!(n <= 64 * 1024);
        assert!(kex_stream_matches(&b""[..], &[], &mut []).is_err());
        let bytes = vec![0x53; 2 * n + 19];
        for size in [0, 1, n - 1, n, n + 1, 2 * n, bytes.len() - 1] {
            let expected = &bytes[..size];
            let (prefix, rest) = expected.split_at(size.min(3));
            assert!(kex_stream_matches(
                prefix.chain(rest),
                expected,
                &mut buffer
            )?);
            assert!(!kex_stream_matches(
                &bytes[..size + 1],
                expected,
                &mut buffer
            )?);
            if size != 0 {
                assert!(!kex_stream_matches(
                    &bytes[..size - 1],
                    expected,
                    &mut buffer
                )?);
            }
        }
        let mut changed = bytes.clone();
        for i in [0, n - 1, n, 2 * n, bytes.len() - 1] {
            changed[i] ^= 1;
            assert!(!kex_stream_matches(&changed[..], &bytes, &mut buffer)?);
            changed[i] ^= 1;
        }
        Ok(())
    }

    #[test]
    fn kex_stream_matches_retries_interruption_and_propagates_io_errors() -> io::Result<()> {
        struct Fault(Option<io::ErrorKind>);
        impl Read for Fault {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                match self.0.take() {
                    Some(kind) => Err(kind.into()),
                    None => Ok(0),
                }
            }
        }
        let bytes = b"a short signed image";
        let mut buffer = [0u8; KEX_COMPARE_BYTES];
        let interrupted = Fault(Some(io::ErrorKind::Interrupted)).chain(&bytes[..]);
        assert!(kex_stream_matches(interrupted, bytes, &mut buffer)?);
        // NotFound means "create" only when opening an absent output.
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::NotFound] {
            for end in [0, 3, bytes.len()] {
                let reader = (&bytes[..end]).chain(Fault(Some(kind)));
                let err = kex_stream_matches(reader, bytes, &mut buffer).unwrap_err();
                assert_eq!(err.kind(), kind);
            }
        }
        Ok(())
    }

    #[test]
    fn kex_publication_repairs_each_signed_copy_and_preserves_unchanged_files() -> Result<()> {
        use std::time::{Duration, UNIX_EPOCH};

        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let (signed, key) = signed_kex_projection(Path::new("demo"), &elf, TargetArch::Aarch64, 1)?;
        let dir = tempfile::tempdir()?;
        let head = dir.path().join("demo.kex");
        let cas = dir.path().join("cas").join(format!("{key}.kex"));
        let publish = || publish_signed_kex_files(&head, &cas, &signed);
        publish()?;
        let modified = UNIX_EPOCH + Duration::from_secs(946_684_800);
        for file in [&head, &cas] {
            assert_eq!(fs::read(file)?, signed);
            fs::File::options()
                .write(true)
                .open(file)?
                .set_modified(modified)?;
        }
        publish()?;
        for file in [&head, &cas] {
            assert_eq!(fs::metadata(file)?.modified()?, modified);
        }

        // A corrupt signature has exactly the same CAS key, even on disk.
        let mut damaged = signed.clone();
        *damaged.last_mut().unwrap() ^= 1;
        let sig_off = signed.len() - KEX_SIG_LEN_ML_DSA_87 as usize;
        assert_eq!(kex_cas_hash_bytes(&damaged, sig_off)?, key);
        fs::write(&cas, &damaged)?;
        publish()?;
        assert_eq!(fs::read(&cas)?, signed);
        assert_eq!(fs::metadata(&head)?.modified()?, modified);

        fs::write(&head, &damaged)?;
        publish()?;
        assert_eq!(fs::read(&head)?, signed);
        fs::write(&head, &signed[..sig_off])?;
        damaged.push(0);
        fs::write(&cas, &damaged)?;
        publish()?;
        for file in [&head, &cas] {
            assert_eq!(fs::read(file)?, signed);
        }
        let blocked = dir.path().join("blocked");
        fs::create_dir(&blocked)?;
        assert!(publish_signed_kex_files(&blocked, &cas, &signed).is_err());
        assert!(publish_signed_kex_files(&head, &blocked, &signed).is_err());
        Ok(())
    }

    #[test]
    fn cas_hash_excludes_signature_bytes() {
        let mut out = vec![0u8; 96];
        let sig_off = 32usize;
        out[sig_off..].fill(0xAB);
        let base = kex_cas_hash_bytes(&out, sig_off).expect("CAS hash");
        out[sig_off] ^= 0xFF;
        let changed_sig = kex_cas_hash_bytes(&out, sig_off).expect("CAS hash");
        assert_eq!(base, changed_sig);
    }

    #[test]
    fn cas_hash_matches_reference_at_hash_window_boundaries() {
        for len in [0_usize, 1, 63, 64, 65, 4096, 65_537] {
            let bytes: Vec<u8> = (0..len)
                .map(|index| (index.wrapping_mul(131) ^ (index >> 3)) as u8)
                .collect();
            for sig_off in [0, 1, 32, len, len + 1, usize::MAX] {
                let end = if sig_off == 0 { len } else { sig_off.min(len) };
                assert_eq!(
                    kex_cas_hash_bytes(&bytes, sig_off).expect("CAS hash"),
                    hex::encode(Sha256::digest(&bytes[..end])),
                    "len={len} sig_off={sig_off}"
                );
            }
        }
        let mut bytes = [0x35; 96];
        let before = kex_cas_hash_bytes(&bytes, 32).expect("CAS hash");
        bytes[31] ^= 1;
        assert_ne!(before, kex_cas_hash_bytes(&bytes, 32).expect("CAS hash"));
    }

    #[test]
    fn append_aligned_segment_payload_respects_segment_alignment() {
        let mut payload = vec![0; 224];
        payload.extend_from_slice(&[1, 2, 3]);
        let off = append_aligned_segment_payload(&mut payload, 16, &[0xAA, 0xBB])
            .expect("aligned append");
        assert_eq!(off, 65536);
        assert_eq!(payload.len(), 65536 + 2);
        assert_eq!(&payload[payload.len() - 2..], &[0xAA, 0xBB]);
    }

    #[test]
    fn final_hash_padding_is_part_of_last_payload_segment() {
        let mut payload = vec![0; 128];
        payload.extend_from_slice(&[0xAA; 5]);
        let mut segments = [KexSegmentDesc {
            vaddr: 0x400000,
            memsz: 5,
            filesz: 5,
            fileoff: 128,
            perm: KEX_SEG_PERM_R,
            kind: KEX_SEG_KIND_RODATA,
            align_log2: 12,
            flags: 0,
            reserved: 0,
        }];

        let hash_desc_off =
            pad_payload_end_to_hash_desc_alignment(&mut payload, &mut segments).expect("padding");

        assert_eq!(hash_desc_off, 136);
        assert_eq!(payload.len(), 136);
        assert_eq!(segments[0].filesz, 8);
        assert_eq!(segments[0].memsz, 8);
    }
}
