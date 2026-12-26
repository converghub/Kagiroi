use abi::{namespace::NamespaceId, spawn::MountKind};
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use kagiroi_compat_rt as lc_rootfs_resolver;
use libos_common::fs;
use sha2::Digest;

const LINUX_ELF_SNAPSHOT_DIGEST_DOMAIN_V1: &[u8] = b"kagiroi.ioos.linux-elf-loader-snapshot.v1\0";
const LINUX_INTERP_PATH_MAX_BYTES: usize = 4096;

/// Consumer-owned, immutable loader input captured before process creation.
///
/// The main ELF, its canonical `PT_INTERP` path, and the exact interpreter
/// bytes share one digest and one lifetime. Loading this snapshot performs no
/// filesystem lookup, closing the main-image/interpreter TOCTOU window.
pub struct ResolvedLinuxElfSnapshot {
    main_bytes: Vec<u8>,
    interp_path: Option<String>,
    interp_bytes: Option<Vec<u8>>,
    digest: abi::proof::Digest256,
}

impl ResolvedLinuxElfSnapshot {
    pub fn main_bytes(&self) -> &[u8] {
        self.main_bytes.as_slice()
    }

    pub fn interp_path(&self) -> Option<&str> {
        self.interp_path.as_deref()
    }

    pub fn interp_bytes(&self) -> Option<&[u8]> {
        self.interp_bytes.as_deref()
    }

    pub const fn digest(&self) -> abi::proof::Digest256 {
        self.digest
    }

    pub(crate) fn from_exact_parts(
        main_bytes: &[u8],
        interp: Option<(String, Vec<u8>)>,
    ) -> Result<Self> {
        Self::validate_exact_parts(main_bytes, interp.as_ref())?;
        Ok(Self::assemble_exact_parts(main_bytes.to_vec(), interp))
    }

    /// Retain the reader's already allocated main backing. In particular this
    /// staged path must not allocate an infallible second main-image clone.
    pub(crate) fn from_exact_owned_parts(
        main_bytes: Vec<u8>,
        interp: Option<(String, Vec<u8>)>,
    ) -> Result<Self> {
        Self::validate_exact_parts(&main_bytes, interp.as_ref())?;
        Ok(Self::assemble_exact_parts(main_bytes, interp))
    }

    fn validate_exact_parts(main_bytes: &[u8], interp: Option<&(String, Vec<u8>)>) -> Result<()> {
        let parsed_interp_path = parse_linux_interp_path(main_bytes)?;
        match (parsed_interp_path.as_deref(), interp) {
            (None, None) => {}
            (Some(parsed), Some((provided, interp_bytes))) if parsed == provided => {
                parse_elf_header(interp_bytes.as_slice())?;
            }
            _ => return Err(Error::InvalidArgument),
        }
        Ok(())
    }

    fn assemble_exact_parts(main_bytes: Vec<u8>, interp: Option<(String, Vec<u8>)>) -> Self {
        let (interp_path, interp_bytes) = match interp {
            Some((path, bytes)) => (Some(path), Some(bytes)),
            None => (None, None),
        };
        let digest = linux_elf_snapshot_digest_v1(
            main_bytes.as_slice(),
            interp_path.as_deref(),
            interp_bytes.as_deref(),
        );
        Self {
            main_bytes,
            interp_path,
            interp_bytes,
            digest,
        }
    }
}

fn linux_elf_snapshot_digest_v1(
    main_bytes: &[u8],
    interp_path: Option<&str>,
    interp_bytes: Option<&[u8]>,
) -> abi::proof::Digest256 {
    let domain = LINUX_ELF_SNAPSHOT_DIGEST_DOMAIN_V1;
    let main_length = (main_bytes.len() as u64).to_le_bytes();
    let hash = match (interp_path, interp_bytes) {
        (Some(path), Some(bytes)) => image_sha256::digest_parts(&[
            domain,
            &main_length,
            main_bytes,
            &[1],
            &(path.len() as u64).to_le_bytes(),
            path.as_bytes(),
            &(bytes.len() as u64).to_le_bytes(),
            bytes,
        ]),
        (None, None) => image_sha256::digest_parts(&[domain, &main_length, main_bytes, &[0]]),
        _ => image_sha256::digest_parts(&[domain, &main_length, main_bytes, &[0xff]]),
    };
    abi::proof::Digest256::from_bytes(hash)
}

const LINUX_ELF_SNAPSHOT_CONTENT_DIGEST_DOMAIN_V2: &[u8] =
    b"kagiroi.ioos.linux-elf-loader-snapshot.content.v2\0";

/// The identity of a main image known by the kernel's digest of its boot
/// file, with the same interpreter binding as `linux_elf_snapshot_digest_v1`.
/// The main bytes enter through their length and content digest instead of
/// being hashed again; the separate domain keeps the two identities apart.
pub(crate) fn linux_elf_snapshot_content_digest_v2(
    main_len: u64,
    main_content_digest: &[u8; 32],
    interp_path: Option<&str>,
    interp_bytes: Option<&[u8]>,
) -> abi::proof::Digest256 {
    let domain = LINUX_ELF_SNAPSHOT_CONTENT_DIGEST_DOMAIN_V2;
    let main_length = main_len.to_le_bytes();
    let hash = match (interp_path, interp_bytes) {
        (Some(path), Some(bytes)) => image_sha256::digest_parts(&[
            domain,
            &main_length,
            main_content_digest,
            &[1],
            &(path.len() as u64).to_le_bytes(),
            path.as_bytes(),
            &(bytes.len() as u64).to_le_bytes(),
            bytes,
        ]),
        (None, None) => {
            image_sha256::digest_parts(&[domain, &main_length, main_content_digest, &[0]])
        }
        _ => image_sha256::digest_parts(&[domain, &main_length, main_content_digest, &[0xff]]),
    };
    abi::proof::Digest256::from_bytes(hash)
}

pub(crate) fn parse_linux_interp_path(main_bytes: &[u8]) -> Result<Option<String>> {
    let (_e_type, _entry, phoff, phentsize, phnum) = parse_elf_header(main_bytes)?;
    if phentsize < 56 {
        return Err(Error::InvalidArgument);
    }
    let table_len = phentsize
        .checked_mul(phnum)
        .and_then(|len| phoff.checked_add(len))
        .ok_or(Error::InvalidArgument)?;
    if table_len > main_bytes.len() {
        return Err(Error::InvalidArgument);
    }
    let mut interp_path = None;
    for index in 0..phnum {
        let offset = phoff
            .checked_add(index.checked_mul(phentsize).ok_or(Error::InvalidArgument)?)
            .ok_or(Error::InvalidArgument)?;
        if read_u32_le(main_bytes, offset)? != PT_INTERP {
            continue;
        }
        if interp_path.is_some() {
            return Err(Error::InvalidArgument);
        }
        let file_offset = read_u64_le(main_bytes, offset + 8)? as usize;
        let file_size = read_u64_le(main_bytes, offset + 32)? as usize;
        if !(2..=LINUX_INTERP_PATH_MAX_BYTES).contains(&file_size) {
            return Err(Error::InvalidArgument);
        }
        let end = file_offset
            .checked_add(file_size)
            .filter(|end| *end <= main_bytes.len())
            .ok_or(Error::InvalidArgument)?;
        let encoded = &main_bytes[file_offset..end];
        interp_path = Some(decode_interp_path(encoded)?);
    }
    Ok(interp_path)
}

fn decode_interp_path(encoded: &[u8]) -> Result<String> {
    if !(2..=LINUX_INTERP_PATH_MAX_BYTES).contains(&encoded.len()) {
        return Err(Error::InvalidArgument);
    }
    if encoded.last() != Some(&0) || encoded[..encoded.len() - 1].iter().any(|byte| *byte == 0)
    {
        return Err(Error::InvalidArgument);
    }
    let path = core::str::from_utf8(&encoded[..encoded.len() - 1])
        .map_err(|_| Error::InvalidArgument)?;
    if !path.starts_with('/') {
        return Err(Error::InvalidArgument);
    }
    let canonical = normalize_guest_path(path)?;
    if canonical != path {
        return Err(Error::InvalidArgument);
    }
    Ok(canonical)
}

pub fn resolve_linux_elf_snapshot(
    main_bytes: &[u8],
    interp_view: Option<&LinuxInterpLoadView<'_>>,
) -> Result<ResolvedLinuxElfSnapshot> {
    resolve_linux_elf_snapshot_backing(alloc::borrow::Cow::Borrowed(main_bytes), interp_view)
}

/// A verified path launch can hand its retained image to the loader directly.
pub fn resolve_linux_elf_snapshot_backing(
    main_bytes: alloc::borrow::Cow<'_, [u8]>,
    interp_view: Option<&LinuxInterpLoadView<'_>>,
) -> Result<ResolvedLinuxElfSnapshot> {
    let interp_path = parse_linux_interp_path(main_bytes.as_ref())?;
    let interp = match interp_path {
        Some(path) => {
            let bytes = resolve_interp_bytes(path.as_str(), interp_view)?;
            Some((path, bytes))
        }
        None => None,
    };
    match main_bytes {
        alloc::borrow::Cow::Borrowed(bytes) => ResolvedLinuxElfSnapshot::from_exact_parts(bytes, interp),
        alloc::borrow::Cow::Owned(bytes) => ResolvedLinuxElfSnapshot::from_exact_owned_parts(bytes, interp),
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const ROOTFS_FILE_DIGEST_MANIFEST_PATH: &str = "/opt/kagiroi/rootfs-file-digests-v1.txt";
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const ROOTFS_FILE_DIGEST_MANIFEST_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct LinuxInterpMountView<'a> {
    pub kind: MountKind,
    pub source: &'a str,
    pub target: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxInterpSource {
    SharedView,
    KernelPreferred,
    KernelOnly,
}

#[derive(Clone, Copy, Debug)]
pub struct LinuxInterpLoadView<'a> {
    pub namespace: NamespaceId,
    pub rootfs_path: &'a str,
    pub mounts: &'a [LinuxInterpMountView<'a>],
    pub source: LinuxInterpSource,
}

fn resolve_interp_bytes(
    path: &str,
    interp_view: Option<&LinuxInterpLoadView<'_>>,
) -> Result<Vec<u8>> {
    if interp_view.is_some_and(|view| view.source == LinuxInterpSource::KernelOnly) {
        return read_kernel_rootfs_only_file(path).ok_or(Error::NotFound);
    }
    // Keep the interpreter on the same source as the main OCI entry when that entry
    // already fell back to the kernel compat rootfs. Trying the bundle view first can
    // stall on incomplete OCI rootfs trees even though the compat rootfs is known-good.
    if should_prefer_kernel_rootfs_fallback(interp_view) {
        if let Some(bytes) = read_kernel_rootfs_file(path) {
            return Ok(bytes);
        }
    }
    if let Some(view) = interp_view {
        let storage_path = resolve_interp_storage_path(path, view)?;
        match fs::global_fs().read_all_for_namespace(view.namespace, storage_path.as_str()) {
            Ok(bytes) => return Ok(bytes),
            Err(Error::NotFound) => {
                if !should_try_kernel_rootfs_fallback(
                    Error::NotFound,
                    view.source == LinuxInterpSource::KernelPreferred,
                ) {
                    return Err(Error::NotFound);
                }
            }
            Err(err) => return Err(err),
        }
    }
    read_rootfs_file(path).ok_or(Error::NotFound)
}

fn should_prefer_kernel_rootfs_fallback(interp_view: Option<&LinuxInterpLoadView<'_>>) -> bool {
    matches!(
        interp_view,
        Some(LinuxInterpLoadView {
            source: LinuxInterpSource::KernelPreferred,
            ..
        })
    )
}

fn should_try_kernel_rootfs_fallback(err: Error, allow_kernel_rootfs_fallback: bool) -> bool {
    allow_kernel_rootfs_fallback && matches!(err, Error::NotFound)
}

/// Read the current kernel-rootfs node without a shared-FS fallback. This
/// supplies bytes only: caller admission, digest fences and snapshot guarantees
/// are separate from the choice of reader.
pub fn read_kernel_rootfs_only_file(path: &str) -> Option<Vec<u8>> {
    let clean = normalize_guest_path(path).ok()?;
    #[cfg(any(
        feature = "embed-rootfs-cpio",
        all(target_arch = "aarch64", target_os = "none")
    ))]
    {
        read_kernel_rootfs_file(clean.as_str())
    }
    #[cfg(not(any(
        feature = "embed-rootfs-cpio",
        all(target_arch = "aarch64", target_os = "none")
    )))]
    {
        let _ = clean;
        None
    }
}

fn resolve_interp_storage_path(path: &str, view: &LinuxInterpLoadView<'_>) -> Result<String> {
    let guest_path = normalize_guest_path(path)?;
    if let Some(mapped) = map_interp_mount_path(guest_path.as_str(), view)? {
        return Ok(mapped);
    }
    Ok(join_guest_path(
        view.rootfs_path,
        guest_path.trim_start_matches('/'),
    ))
}

fn map_interp_mount_path(
    guest_path: &str,
    view: &LinuxInterpLoadView<'_>,
) -> Result<Option<String>> {
    let mut best: Option<(usize, &LinuxInterpMountView<'_>, &str)> = None;
    for mount in view.mounts.iter() {
        let target = normalize_guest_path(mount.target)?;
        let Some(suffix) = guest_mount_suffix(guest_path, target.as_str()) else {
            continue;
        };
        let target_len = target.len();
        if let Some((best_len, _, _)) = best {
            if target_len <= best_len {
                continue;
            }
        }
        best = Some((target_len, mount, suffix));
    }
    let Some((_, mount, suffix)) = best else {
        return Ok(None);
    };
    match mount.kind {
        MountKind::BIND => Ok(Some(join_guest_path(mount.source, suffix))),
        _ => Err(Error::NotFound),
    }
}

fn guest_mount_suffix<'a>(guest_path: &'a str, target: &str) -> Option<&'a str> {
    if guest_path == target {
        return Some("");
    }
    let rest = guest_path.strip_prefix(target)?;
    rest.strip_prefix('/')
}

fn normalize_guest_path(path: &str) -> Result<String> {
    let clean = path.trim();
    if clean.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let rel = clean.trim_start_matches('/');
    let mut out = String::from("/");
    let mut wrote_component = false;
    for component in rel.split('/') {
        match component {
            "" | "." => {}
            ".." => return Err(Error::PermissionDenied),
            other => {
                if wrote_component {
                    out.push('/');
                }
                out.push_str(other);
                wrote_component = true;
            }
        }
    }
    Ok(out)
}

fn join_guest_path(base: &str, suffix: &str) -> String {
    let base_clean = base.trim_end_matches('/');
    let suffix_clean = suffix.trim_start_matches('/');
    if base_clean.is_empty() {
        return suffix_clean.to_string();
    }
    if suffix_clean.is_empty() {
        return base_clean.to_string();
    }
    let mut out = String::with_capacity(base_clean.len() + 1 + suffix_clean.len());
    out.push_str(base_clean);
    out.push('/');
    out.push_str(suffix_clean);
    out
}

#[cfg(feature = "embed-rootfs-cpio")]
const ROOTFS_CPIO: &[u8] = include_bytes!("../../../../dist/compat/rootfs.cpio");

#[cfg(feature = "embed-rootfs-cpio")]
#[derive(Clone, Copy, Debug)]
struct CpioEntry<'a> {
    data: &'a [u8],
    mode: u32,
}

#[cfg(feature = "embed-rootfs-cpio")]
fn parse_hex_u32(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &byte in bytes {
        value = value.checked_mul(16)?;
        value = value.checked_add(match byte {
            b'0'..=b'9' => (byte - b'0') as u32,
            b'a'..=b'f' => (byte - b'a' + 10) as u32,
            b'A'..=b'F' => (byte - b'A' + 10) as u32,
            _ => return None,
        })?;
    }
    Some(value)
}

#[cfg(feature = "embed-rootfs-cpio")]
fn cpio_find_entry<'a>(bytes: &'a [u8], path: &str) -> Option<CpioEntry<'a>> {
    const CPIO_MAGIC_NEWC: &[u8; 6] = b"070701";
    if bytes.len() < 6 || &bytes[0..6] != CPIO_MAGIC_NEWC {
        return None;
    }
    let want = path.trim_start_matches('/');
    let mut off = 0usize;
    while off + 110 <= bytes.len() {
        let hdr = &bytes[off..off + 110];
        if &hdr[0..6] != CPIO_MAGIC_NEWC {
            break;
        }
        let mode = parse_hex_u32(&hdr[14..22])?;
        let filesize = parse_hex_u32(&hdr[54..62])? as usize;
        let namesize = parse_hex_u32(&hdr[94..102])? as usize;
        off += 110;
        if off + namesize > bytes.len() || namesize == 0 {
            break;
        }
        let name_bytes = &bytes[off..off + namesize];
        let name_end = name_bytes.iter().position(|&b| b == 0).unwrap_or(namesize);
        let name = core::str::from_utf8(&name_bytes[..name_end]).ok()?;
        off = (off + namesize + 3) & !3;
        if name == "TRAILER!!!" {
            break;
        }
        if off + filesize > bytes.len() {
            break;
        }
        let data = &bytes[off..off + filesize];
        off = (off + filesize + 3) & !3;
        if name == want {
            return Some(CpioEntry { data, mode });
        }
    }
    None
}

#[cfg(feature = "embed-rootfs-cpio")]
fn resolve_embedded_rootfs_path(path: &str, depth: usize) -> Option<Vec<u8>> {
    if depth > 8 {
        return None;
    }
    let normalized = normalize_guest_path(path).ok()?;
    let entry = cpio_find_entry(ROOTFS_CPIO, normalized.as_str())?;
    let is_symlink = (entry.mode & 0o170000) == 0o120000;
    if !is_symlink {
        return Some(entry.data.to_vec());
    }

    let target = core::str::from_utf8(entry.data)
        .ok()?
        .trim_end_matches('\0');
    if target.is_empty() {
        return None;
    }
    let resolved = if target.starts_with('/') {
        normalize_guest_path(target).ok()?
    } else {
        let parent = normalized
            .trim_start_matches('/')
            .rsplit_once('/')
            .map(|(prefix, _)| prefix)
            .unwrap_or("");
        let parent_abs = if parent.is_empty() {
            String::from("/")
        } else {
            let mut out = String::from("/");
            out.push_str(parent);
            out
        };
        normalize_guest_path(join_guest_path(parent_abs.as_str(), target).as_str()).ok()?
    };
    resolve_embedded_rootfs_path(resolved.as_str(), depth.saturating_add(1))
}

/// Read a file from the libOS VFS first, then fall back to kernel-side Linux compat FS.
///
/// Implementation note:
/// - DisplayOS/Orchestrator boot paths project boot-time mounts into the libOS VFS first.
/// - Rootfs bytes come from the caller-owned filesystem view; the deleted
///   DisplayOS embedded-compat feature is not a fallback authority.
pub fn read_rootfs_file(path: &str) -> Option<Vec<u8>> {
    let clean = path.trim();
    if clean.is_empty() {
        return None;
    }
    let abs = if clean.starts_with('/') {
        clean.to_string()
    } else {
        let mut out = String::with_capacity(clean.len() + 1);
        out.push('/');
        out.push_str(clean);
        out
    };

    if let Ok(bytes) = fs::global_fs().read_all(abs.as_str()) {
        return Some(bytes);
    }

    read_kernel_rootfs_file(abs.as_str())
}

/// Read a file from the kernel-side Linux compat FS first, then fall back to the libOS VFS.
///
/// This is intentionally narrow: large native payloads such as the official Codex
/// CLI archive are installed into the compat rootfs and should not be forced
/// through an incomplete projected VFS path before the kernel-rootfs source is
/// attempted.
pub fn read_rootfs_file_kernel_first(path: &str) -> Option<Vec<u8>> {
    let clean = path.trim();
    if clean.is_empty() {
        return None;
    }
    let abs = if clean.starts_with('/') {
        clean.to_string()
    } else {
        let mut out = String::with_capacity(clean.len() + 1);
        out.push('/');
        out.push_str(clean);
        out
    };

    if let Some(bytes) = read_kernel_rootfs_file(abs.as_str()) {
        return Some(bytes);
    }
    fs::global_fs().read_all(abs.as_str()).ok()
}

pub fn sha256_rootfs_file_kernel_first(path: &str) -> Result<([u8; 32], usize)> {
    let clean = normalize_guest_path(path)?;
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        for candidate in kernel_rootfs_fallback_candidates(clean.as_str()).iter() {
            if let Some(entry) = rootfs_digest_manifest_lookup_kernel_first(candidate.as_str())? {
                return Ok(entry);
            }
        }
        for candidate in kernel_rootfs_fallback_candidates(clean.as_str()).iter() {
            if let Ok(file) = lc_rootfs_resolver::linux_fs::KernelRootfsFile::open(&candidate) {
                let facts = file.facts();
                let size = usize::try_from(facts.byte_len).map_err(|_| Error::InvalidArgument)?;
                return Ok((facts.content_digest, size));
            }
        }
    }

    if let Ok(bytes) = fs::global_fs().read_all(clean.as_str()) {
        let digest = sha2::Sha256::digest(bytes.as_slice());
        let mut out = [0u8; 32];
        out.copy_from_slice(digest.as_slice());
        return Ok((out, bytes.len()));
    }
    Err(Error::NotFound)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn rootfs_digest_manifest_lookup_kernel_first(path: &str) -> Result<Option<([u8; 32], usize)>> {
    let manifest = match read_rootfs_digest_manifest_kernel_first() {
        Ok(bytes) => bytes,
        Err(Error::NotFound) => return Ok(None),
        Err(err) => return Err(err),
    };
    rootfs_digest_manifest_lookup_bytes(manifest.as_slice(), path)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn read_rootfs_digest_manifest_kernel_first() -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut buf = [0u8; 4096];
    loop {
        if offset >= ROOTFS_FILE_DIGEST_MANIFEST_MAX_BYTES {
            return Err(Error::InvalidArgument);
        }
        let remaining = ROOTFS_FILE_DIGEST_MANIFEST_MAX_BYTES - offset;
        let cap = core::cmp::min(buf.len(), remaining);
        let n =
            read_rootfs_at_kernel_first(ROOTFS_FILE_DIGEST_MANIFEST_PATH, offset, &mut buf[..cap])?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        offset = offset.checked_add(n).ok_or(Error::InvalidArgument)?;
    }
    if out.is_empty() {
        return Err(Error::NotFound);
    }
    Ok(out)
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn rootfs_digest_manifest_lookup_bytes(
    manifest: &[u8],
    path: &str,
) -> Result<Option<([u8; 32], usize)>> {
    let clean = normalize_guest_path(path)?;
    let target = clean.as_bytes();
    for line in manifest.split(|byte| *byte == b'\n') {
        let line = trim_ascii(line);
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        let mut parts = line.splitn(3, |byte| *byte == b' ');
        let Some(hex) = parts.next() else {
            continue;
        };
        let Some(size) = parts.next() else {
            continue;
        };
        let Some(entry_path) = parts.next() else {
            continue;
        };
        if trim_ascii(entry_path) != target {
            continue;
        }
        let digest = parse_sha256_hex(hex)?;
        let size = parse_decimal_usize(size)?;
        return Ok(Some((digest, size)));
    }
    Ok(None)
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.first(), Some(b' ' | b'\t' | b'\r')) {
        bytes = &bytes[1..];
    }
    while matches!(bytes.last(), Some(b' ' | b'\t' | b'\r')) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn parse_sha256_hex(hex: &[u8]) -> Result<[u8; 32]> {
    if hex.len() != 64 {
        return Err(Error::InvalidArgument);
    }
    let mut out = [0u8; 32];
    for idx in 0..32 {
        let hi = parse_hex_nibble(hex[idx * 2])?;
        let lo = parse_hex_nibble(hex[idx * 2 + 1])?;
        out[idx] = (hi << 4) | lo;
    }
    Ok(out)
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn parse_hex_nibble(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::InvalidArgument),
    }
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn parse_decimal_usize(bytes: &[u8]) -> Result<usize> {
    let mut value = 0usize;
    let mut saw_digit = false;
    for byte in bytes {
        match byte {
            b'0'..=b'9' => {
                saw_digit = true;
                value = value
                    .checked_mul(10)
                    .and_then(|v| v.checked_add((byte - b'0') as usize))
                    .ok_or(Error::InvalidArgument)?;
            }
            _ => return Err(Error::InvalidArgument),
        }
    }
    if !saw_digit {
        return Err(Error::InvalidArgument);
    }
    Ok(value)
}

pub fn read_rootfs_at_kernel_first(path: &str, offset: usize, out: &mut [u8]) -> Result<usize> {
    if out.is_empty() {
        return Ok(0);
    }
    let clean = normalize_guest_path(path)?;
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        for candidate in kernel_rootfs_fallback_candidates(clean.as_str()).iter() {
            if let Ok(file) = lc_rootfs_resolver::linux_fs::KernelRootfsFile::open(&candidate) {
                let n = file.read_at(offset, out)?;
                if rootfs_zero_read_should_fallback(offset, n) {
                    continue;
                }
                return Ok(n);
            }
        }
    }

    let bytes = fs::global_fs()
        .read_all(clean.as_str())
        .map_err(|_| Error::NotFound)?;
    if offset >= bytes.len() {
        return Ok(0);
    }
    let n = core::cmp::min(out.len(), bytes.len() - offset);
    out[..n].copy_from_slice(&bytes[offset..offset + n]);
    Ok(n)
}

#[cfg(any(
    feature = "embed-rootfs-cpio",
    all(target_arch = "aarch64", target_os = "none")
))]
fn read_kernel_rootfs_file(path: &str) -> Option<Vec<u8>> {
    let clean = path.trim();
    if clean.is_empty() {
        return None;
    }
    let abs = if clean.starts_with('/') {
        clean.to_string()
    } else {
        let mut out = String::with_capacity(clean.len() + 1);
        out.push('/');
        out.push_str(clean);
        out
    };

    #[cfg(feature = "embed-rootfs-cpio")]
    if let Some(bytes) = resolve_embedded_rootfs_path(abs.as_str(), 0) {
        return Some(bytes);
    }

    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        for candidate in kernel_rootfs_fallback_candidates(abs.as_str()).iter() {
            if let Some(bytes) = read_kernel_rootfs_file_at(candidate.as_str()) {
                return Some(bytes);
            }
        }
        None
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        None
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn read_kernel_rootfs_file_at(path: &str) -> Option<Vec<u8>> {
    let file = lc_rootfs_resolver::linux_fs::KernelRootfsFile::open(path).ok()?;
    collect_rootfs_bytes(|offset, out| file.read_at(offset, out).ok())
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn collect_rootfs_bytes(
    mut read: impl FnMut(usize, &mut [u8]) -> Option<usize>,
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut small = [0u8; 4096];
    let mut offset = 0usize;
    let mut wide = true;
    loop {
        if wide && offset >= small.len() {
            let end = offset.checked_add(abi::rootfs::MAX_READ_BYTES)?;
            if out.len() >= end || out.try_reserve(end - out.len()).is_ok() {
                out.resize(end, 0);
                let n = read(offset, &mut out[offset..end])?;
                if n == 0 {
                    out.truncate(offset);
                    return Some(out);
                }
                if n > end - offset {
                    return None;
                }
                offset += n;
                continue;
            }
            // A wider offer is optional. Keep the verified prefix and let
            // a low-memory reader complete with the original page buffer.
            out.truncate(offset);
            wide = false;
        }
        let n = read(offset, &mut small)?;
        if n == 0 {
            return (offset != 0).then_some(out);
        }
        out.try_reserve(n).ok()?;
        out.extend_from_slice(small.get(..n)?);
        offset = out.len();
    }
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn rootfs_zero_read_should_fallback(offset: usize, read_len: usize) -> bool {
    offset == 0 && read_len == 0
}

#[cfg(not(any(
    feature = "embed-rootfs-cpio",
    all(target_arch = "aarch64", target_os = "none")
)))]
fn read_kernel_rootfs_file(_path: &str) -> Option<Vec<u8>> {
    None
}

#[cfg(all(target_arch = "aarch64", any(test, target_os = "none")))]
fn kernel_rootfs_fallback_candidates(path: &str) -> Vec<String> {
    let normalized = normalize_guest_path(path)
        .ok()
        .unwrap_or_else(|| path.to_string());
    let mut out = Vec::new();
    push_unique_candidate(&mut out, normalized.as_str());

    if normalized.starts_with("/lib/") {
        let lib_suffix = normalized.trim_start_matches("/lib/");
        push_unique_candidate(&mut out, alloc::format!("/usr{}", normalized).as_str());
        if !lib_suffix.contains('/') {
            push_unique_candidate(
                &mut out,
                alloc::format!("/lib/aarch64-linux-gnu/{}", lib_suffix).as_str(),
            );
            push_unique_candidate(
                &mut out,
                alloc::format!("/usr/lib/aarch64-linux-gnu/{}", lib_suffix).as_str(),
            );
        }
    }

    if let Some(tls_pos) = normalized.find("/tls/") {
        let mut no_tls = normalized.clone();
        no_tls.replace_range(tls_pos..tls_pos + 5, "/");
        push_unique_candidate(&mut out, no_tls.as_str());
        if no_tls.starts_with("/lib/") {
            push_unique_candidate(&mut out, alloc::format!("/usr{}", no_tls).as_str());
        }
    }

    out
}

#[cfg(all(target_arch = "aarch64", any(test, target_os = "none")))]
fn push_unique_candidate(out: &mut Vec<String>, candidate: &str) {
    if candidate.is_empty() || out.iter().any(|existing| existing == candidate) {
        return;
    }
    out.push(candidate.to_string());
}

#[cfg(test)]
mod rootfs_resolver_tests {
    use super::*;

    #[test]
    fn kernel_only_missing_interpreter_never_reads_shared_shadow() {
        let namespace = NamespaceId::new(3);
        let path = "/missing-kernel-only-interpreter-20.so";
        let rootfs = "/user/kernel-only-shadow-test/rootfs";
        let shared_path = alloc::format!("{rootfs}{path}");
        fs::global_fs()
            .write_all_for_namespace(namespace, &shared_path, b"shared-interpreter-shadow")
            .unwrap();
        let mut view = LinuxInterpLoadView {
            namespace,
            rootfs_path: rootfs,
            mounts: &[],
            source: LinuxInterpSource::SharedView,
        };
        assert_eq!(
            resolve_interp_bytes(path, Some(&view)).unwrap(),
            b"shared-interpreter-shadow"
        );
        view.source = LinuxInterpSource::KernelOnly;
        assert_eq!(
            resolve_interp_bytes(path, Some(&view)),
            Err(Error::NotFound)
        );
    }

    #[test]
    fn interp_storage_path_defaults_to_rootfs_view() {
        let view = LinuxInterpLoadView {
            namespace: NamespaceId::new(7),
            rootfs_path: "/apps/oci/demo.bundle/rootfs",
            mounts: &[],
            source: LinuxInterpSource::SharedView,
        };
        let path =
            resolve_interp_storage_path("/lib/ld-linux-aarch64.so.1", &view).expect("rootfs path");
        assert_eq!(
            path,
            "/apps/oci/demo.bundle/rootfs/lib/ld-linux-aarch64.so.1"
        );
    }

    #[test]
    fn interp_storage_path_prefers_longest_bind_mount_target() {
        let mounts = [
            LinuxInterpMountView {
                kind: MountKind::BIND,
                source: "/apps/oci/demo.bundle/assets",
                target: "/lib",
            },
            LinuxInterpMountView {
                kind: MountKind::BIND,
                source: "/apps/oci/demo.bundle/alt-lib",
                target: "/lib64",
            },
        ];
        let view = LinuxInterpLoadView {
            namespace: NamespaceId::new(7),
            rootfs_path: "/apps/oci/demo.bundle/rootfs",
            mounts: &mounts,
            source: LinuxInterpSource::SharedView,
        };
        let path = resolve_interp_storage_path("/lib64/ld-linux-aarch64.so.1", &view)
            .expect("bind mount path");
        assert_eq!(path, "/apps/oci/demo.bundle/alt-lib/ld-linux-aarch64.so.1");
    }

    #[test]
    fn interp_storage_path_rejects_parent_segments() {
        let view = LinuxInterpLoadView {
            namespace: NamespaceId::new(7),
            rootfs_path: "/apps/oci/demo.bundle/rootfs",
            mounts: &[],
            source: LinuxInterpSource::SharedView,
        };
        let err = resolve_interp_storage_path("/lib/../etc/ld.so", &view).expect_err("reject");
        assert_eq!(err, Error::PermissionDenied);
    }

    #[test]
    fn interp_storage_path_rejects_non_bind_mount_overlay() {
        let mounts = [LinuxInterpMountView {
            kind: MountKind::TMPFS,
            source: "",
            target: "/lib",
        }];
        let view = LinuxInterpLoadView {
            namespace: NamespaceId::new(7),
            rootfs_path: "/apps/oci/demo.bundle/rootfs",
            mounts: &mounts,
            source: LinuxInterpSource::SharedView,
        };
        let err =
            resolve_interp_storage_path("/lib/ld-linux-aarch64.so.1", &view).expect_err("reject");
        assert_eq!(err, Error::NotFound);
    }

    #[test]
    fn kernel_rootfs_fallback_continues_on_storage_not_found() {
        assert!(should_try_kernel_rootfs_fallback(Error::NotFound, true));
        assert!(!should_try_kernel_rootfs_fallback(Error::NotFound, false));
        assert!(!should_try_kernel_rootfs_fallback(
            Error::PermissionDenied,
            true
        ));
    }

    #[test]
    fn kernel_rootfs_fallback_prefers_kernel_source_when_enabled() {
        let view = LinuxInterpLoadView {
            namespace: NamespaceId::new(7),
            rootfs_path: "/apps/oci/demo.bundle/rootfs",
            mounts: &[],
            source: LinuxInterpSource::KernelPreferred,
        };
        assert!(should_prefer_kernel_rootfs_fallback(Some(&view)));
    }

    #[test]
    fn kernel_rootfs_fallback_keeps_storage_first_when_disabled() {
        let view = LinuxInterpLoadView {
            namespace: NamespaceId::new(7),
            rootfs_path: "/apps/oci/demo.bundle/rootfs",
            mounts: &[],
            source: LinuxInterpSource::SharedView,
        };
        assert!(!should_prefer_kernel_rootfs_fallback(Some(&view)));
        assert!(!should_prefer_kernel_rootfs_fallback(None));
    }

    #[test]
    fn rootfs_collection_reads_wide_without_exposing_a_short_or_failed_suffix() {
        let source: Vec<_> = (0..196731).map(|n| (n % 223) as u8).collect();
        let mut calls = 0;
        let data = collect_rootfs_bytes(|offset, out| {
            calls += 1;
            let n = out.len().min(source.len() - offset);
            out[..n].copy_from_slice(&source[offset..offset + n]);
            Some(n)
        });
        assert_eq!(data.as_deref(), Some(source.as_slice()));
        assert_eq!(calls, 5);
        let short = collect_rootfs_bytes(|offset, out| {
            let n = (source.len() - offset).min(1073).min(out.len());
            out[..n].copy_from_slice(&source[offset..offset + n]);
            Some(n)
        });
        assert_eq!(short, data);
        assert!(collect_rootfs_bytes(|_, _| Some(0)).is_none());
        assert!(collect_rootfs_bytes(|offset, out| (offset == 0).then_some(out.len())).is_none());
        assert!(collect_rootfs_bytes(|_, out| Some(out.len() + 1)).is_none());
    }

    #[test]
    fn rootfs_zero_read_at_start_means_try_next_source() {
        assert!(rootfs_zero_read_should_fallback(0, 0));
        assert!(!rootfs_zero_read_should_fallback(0, 16));
        assert!(!rootfs_zero_read_should_fallback(4096, 0));
    }

    #[test]
    fn rootfs_digest_manifest_lookup_returns_digest_for_normalized_path() {
        let manifest = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 3756992 /usr/bin/git\n";
        let (digest, size) = rootfs_digest_manifest_lookup_bytes(manifest, "usr/bin/git")
            .expect("manifest parse")
            .expect("digest entry");

        assert_eq!(digest, [0xaa; 32]);
        assert_eq!(size, 3_756_992);
    }

    #[test]
    fn rootfs_digest_manifest_lookup_rejects_parent_segments() {
        let manifest =
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 1 /usr/bin/git\n";
        let err =
            rootfs_digest_manifest_lookup_bytes(manifest, "/usr/bin/../bin/git").expect_err("path");
        assert_eq!(err, Error::PermissionDenied);
    }

    #[test]
    fn rootfs_digest_manifest_lookup_fails_closed_on_matching_bad_digest() {
        let manifest = b"not-a-sha256 3756992 /usr/bin/git\n";
        let err =
            rootfs_digest_manifest_lookup_bytes(manifest, "/usr/bin/git").expect_err("digest");
        assert_eq!(err, Error::InvalidArgument);
    }

    #[test]
    fn rootfs_digest_manifest_lookup_ignores_unmatched_bad_rows() {
        let manifest = b"not-a-sha256 1 /usr/bin/other\naaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa 2 /usr/bin/git\n";
        let (digest, size) = rootfs_digest_manifest_lookup_bytes(manifest, "/usr/bin/git")
            .expect("manifest parse")
            .expect("digest entry");

        assert_eq!(digest, [0xaa; 32]);
        assert_eq!(size, 2);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn kernel_rootfs_fallback_candidates_include_multiarch_loader_aliases() {
        let paths = kernel_rootfs_fallback_candidates("/lib/ld-linux-aarch64.so.1");
        assert_eq!(
            paths.first().map(|s| s.as_str()),
            Some("/lib/ld-linux-aarch64.so.1")
        );
        assert!(
            paths
                .iter()
                .any(|path| path == "/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1")
        );
        assert!(
            paths
                .iter()
                .any(|path| path == "/usr/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1")
        );
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn kernel_rootfs_fallback_candidates_dedup_tls_aliases() {
        let paths = kernel_rootfs_fallback_candidates("/lib/aarch64-linux-gnu/tls/libc.so.6");
        assert!(
            paths
                .iter()
                .any(|path| path == "/lib/aarch64-linux-gnu/libc.so.6")
        );
        assert!(
            paths
                .iter()
                .any(|path| path == "/usr/lib/aarch64-linux-gnu/libc.so.6")
        );
        let unique = paths.iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), paths.len());
    }
}
