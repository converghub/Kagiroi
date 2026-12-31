//! The package store disk (`kagiroi-pkg-store-image-v1`) as a source of
//! executables, for the paths `/opt/kagiroi/pkg/<name>/<path>`.
//!
//! Glue only. The lookup order, its checks and the encodings are the package
//! format's (`kagiroi_pkg_format::image_read`), the same code the host package
//! tool and DisplayOS's `pkg` use: the superblock that checks out with the
//! larger sequence → the index (its SHA-256 from the superblock) → the current
//! generation, user first and then system → the manifest of the package of
//! that name (prefix layout only) → its tree (`resolve_file` follows the
//! package's own links) → the file's object in the index.
//!
//! What IOOS adds is how much is held at once: metadata objects (generation,
//! manifest, tree) and the index are held whole up to
//! `image_budget::WHOLE_BYTES`; file contents are handed out in windows of at
//! most `image_budget::WINDOW_BYTES` and a file is checked by streaming it in
//! such windows (`verify`). The image itself has no length limit.
//!
//! What reads the disk is the caller's (`StoreSource`): this module never
//! names a device. The package signatures are not checked here; the trust
//! anchor is the image as attached.
pub use kagiroi_pkg_format::image_read::{
    ImageReadError as StoreError, ImageReader, PREFIX_ROOT, PrefixFile as StoreFile,
    ReadAt as StoreSource, ReadLimits,
};

extern crate alloc;

use crate::process_image_replacement::image_budget;
use alloc::vec::Vec;

/// How much an opened image holds at once in IOOS.
pub const LIMITS: ReadLimits = ReadLimits {
    whole_bytes: image_budget::WHOLE_BYTES as u64,
    window_bytes: image_budget::WINDOW_BYTES,
};

/// An opened store image: the chosen superblock and the checked index.
pub type StoreImage<S> = ImageReader<S>;

/// Open `source` with IOOS's limits.
pub fn open<S: StoreSource>(source: S) -> Result<StoreImage<S>, StoreError> {
    ImageReader::open(source, LIMITS)
}

/// The client end of the package store read window
/// (`abi::storage::store_pages`): the mapped control page and window, and how
/// to wait for the provider (StorageOS).
pub trait WindowLink {
    fn control(&self) -> &abi::storage::store_pages::Control;
    /// The 1 MiB window (`store_pages::WINDOW_BYTES` bytes).
    fn window(&self) -> &[core::sync::atomic::AtomicU8];
    /// One wait begins: its time is counted from here.
    fn begin(&mut self);
    /// Called between looks while the provider works. `false` gives up.
    fn wait(&mut self) -> bool;
}

/// The store region of the desktop disk read through the window, as a
/// [`StoreSource`]: offsets are counted from the region's first byte (the
/// image's first byte). Requests are one window at most; a longer read is
/// split. The bytes carry no trust: [`ImageReader`] holds every object to the
/// image's index, and [`StoreImage::verify`] a file to its tree digest.
pub struct WindowSource<L> {
    link: L,
    region: u64,
}

impl<L: WindowLink> WindowSource<L> {
    /// Waits for the provider to serve the window (state IDLE, magic and
    /// version), then takes the region's length it published.
    pub fn attach(mut link: L) -> Result<Self, StoreError> {
        use abi::storage::store_pages as wire;
        use core::sync::atomic::Ordering::Relaxed;
        idle(&mut link)?;
        let control = link.control();
        if control.magic.load(Relaxed) != wire::MAGIC
            || control.version.load(Relaxed) != wire::VERSION
            || link.window().len() < wire::WINDOW_BYTES
        {
            return Err(StoreError::Read);
        }
        let region = control.region_bytes.load(Relaxed);
        Ok(Self { link, region })
    }

    /// How often the provider changed the current superblock so far. Read it
    /// before the superblocks: a change made after it is then seen next time.
    pub fn switches(&self) -> u64 {
        self.link
            .control()
            .switches
            .load(core::sync::atomic::Ordering::Acquire)
    }

    /// One request of at most a window. The next sequence number is read
    /// from the control page, so several sources over the same window (the
    /// mount and the exec resolver) never skip one; their requests do not
    /// interleave (one server loop).
    fn request(&mut self, offset: u64, out: &mut [u8]) -> Result<(), StoreError> {
        use abi::storage::store_pages as wire;
        use core::sync::atomic::Ordering::{Acquire, Relaxed};
        let length = u32::try_from(out.len()).map_err(|_| StoreError::Read)?;
        if wire::check_request(offset, length, Some(self.region)) != wire::OK {
            return Err(StoreError::Read);
        }
        idle(&mut self.link)?;
        let sequence = {
            let control = self.link.control();
            let sequence = control
                .sequence
                .load(Relaxed)
                .checked_add(1)
                .ok_or(StoreError::Read)?;
            control.operation.store(wire::READ, Relaxed);
            control.offset.store(offset, Relaxed);
            control.length.store(length, Relaxed);
            control.sequence.store(sequence, Relaxed);
            if !control.publish_request() {
                return Err(StoreError::Read);
            }
            sequence
        };
        self.link.begin();
        loop {
            match self.link.control().state.load(Acquire) {
                wire::REPLY => break,
                wire::CLOSED => return Err(StoreError::Read),
                _ if !self.link.wait() => return Err(StoreError::Read),
                _ => {}
            }
        }
        let control = self.link.control();
        let answered = control.answered.load(Relaxed) == sequence
            && control.result.load(Relaxed) == wire::OK
            && control.filled.load(Relaxed) == length;
        let copied = answered && copy_out(self.link.window(), out).is_some();
        if control.finish_reply() && copied {
            Ok(())
        } else {
            Err(StoreError::Read)
        }
    }
}

/// Waits until the window takes a request. The answer to a request that was
/// given up on is dropped when it comes: one slow answer must not end every
/// later read.
fn idle<L: WindowLink>(link: &mut L) -> Result<(), StoreError> {
    use abi::storage::store_pages as wire;
    use core::sync::atomic::Ordering::Acquire;
    link.begin();
    loop {
        let control = link.control();
        match control.state.load(Acquire) {
            wire::IDLE => return Ok(()),
            wire::REPLY => {
                if !control.finish_reply() {
                    return Err(StoreError::Read);
                }
            }
            wire::CLOSED => return Err(StoreError::Read),
            _ if !link.wait() => return Err(StoreError::Read),
            _ => {}
        }
    }
}

/// Copies the start of the window into `out`, eight bytes at a time where the
/// window is aligned (see StorageOS's `copy_in`). Read after the REPLY state
/// is observed (acquire), while the provider does not write.
fn copy_out(window: &[core::sync::atomic::AtomicU8], out: &mut [u8]) -> Option<()> {
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
    let src = window.get(..out.len())?;
    let mut done = 0;
    while done < out.len() && (src[done..].as_ptr() as usize) % 8 != 0 {
        out[done] = src[done].load(Relaxed);
        done += 1;
    }
    let words = (out.len() - done) / 8;
    // SAFETY: the range is inside `src`, starts 8-aligned, and every byte of
    // the window is only ever reached through atomics.
    let wide =
        unsafe { core::slice::from_raw_parts(src[done..].as_ptr() as *const AtomicU64, words) };
    for (word, bytes) in wide.iter().zip(out[done..].chunks_exact_mut(8)) {
        bytes.copy_from_slice(&word.load(Relaxed).to_ne_bytes());
    }
    done += words * 8;
    for (cell, byte) in src[done..].iter().zip(&mut out[done..]) {
        *byte = cell.load(Relaxed);
    }
    Some(())
}

impl<L: WindowLink> StoreSource for WindowSource<L> {
    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<(), StoreError> {
        let mut done = 0usize;
        while done < out.len() {
            let n = (out.len() - done).min(abi::storage::store_pages::WINDOW_BYTES);
            let at = offset.checked_add(done as u64).ok_or(StoreError::Read)?;
            self.request(at, &mut out[done..done + n])?;
            done += n;
        }
        Ok(())
    }

    fn len(&self) -> u64 {
        self.region
    }
}

/// LinuxCompat's end of the window (`workspace_client::store_window_link`).
pub struct CompatLink(kagiroi_compat_rt::workspace_client::StoreWindowLink);

impl WindowLink for CompatLink {
    fn control(&self) -> &abi::storage::store_pages::Control {
        self.0.control
    }
    fn window(&self) -> &[core::sync::atomic::AtomicU8] {
        self.0.window
    }
    fn begin(&mut self) {
        self.0.begin()
    }
    fn wait(&mut self) -> bool {
        self.0.wait()
    }
}

/// The store image behind LinuxCompat's window.
pub type SharedImage = StoreImage<WindowSource<CompatLink>>;

/// The shared reader, and the provider's switch count its superblock goes with.
static SHARED: spin::Mutex<Option<(SharedImage, u64)>> = spin::Mutex::new(None);

/// The store image behind LinuxCompat's window, opened at first use and kept.
/// When StorageOS let another superblock become current (`pkg add`, `switch`,
/// `undo`; `Control::switches` moved), the reader moves to it before `f`: an
/// update is seen without a restart. A superblock that cannot be read leaves
/// the reader where it is, to look again at the next call. The
/// `/opt/kagiroi/pkg` mount and the exec resolver share it: one window, one
/// reader.
pub fn with_shared<T>(
    f: impl FnOnce(&mut SharedImage) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut shared = SHARED.lock();
    if shared.is_none() {
        let link =
            kagiroi_compat_rt::workspace_client::store_window_link().ok_or(StoreError::Read)?;
        let source = WindowSource::attach(CompatLink(link))?;
        let switches = source.switches();
        *shared = Some((open(source)?, switches));
    }
    let (image, seen) = shared.as_mut().ok_or(StoreError::Read)?;
    let switches = image.source_mut().switches();
    if switches != *seen && image.follow().is_ok() {
        *seen = switches;
    }
    f(image)
}

/// Bytes per checked window of a file's content (the image budget's window).
pub const CHECK_WINDOW: usize = image_budget::WINDOW_BYTES;

/// Only whole files that matched their digest. A tree entry with the same
/// digest but a different declared length cannot borrow a successful check.
struct CheckedContent {
    size: u64,
    windows: Vec<[u8; 32]>,
}

static CHECKED: spin::Mutex<alloc::collections::BTreeMap<[u8; 32], CheckedContent>> =
    spin::Mutex::new(alloc::collections::BTreeMap::new());

/// The window digests of a file whose content checked out, if it did.
pub fn checked(sha256: &[u8; 32]) -> Option<Vec<[u8; 32]>> {
    CHECKED.lock().get(sha256).map(|file| file.windows.clone())
}

pub(crate) fn is_checked(sha256: &[u8; 32], size: u64) -> bool {
    CHECKED
        .lock()
        .get(sha256)
        .is_some_and(|file| file.size == size)
}

/// The SHA-256 of one checked window.
pub fn window_digest(bytes: &[u8]) -> [u8; 32] {
    crate::image_digest::digest_parts(&[bytes])
}

/// Where the content of a tree file (`sha256`, `size` bytes) starts in the
/// store region: its object in the index, whole and inside the used blocks.
pub fn locate<S: StoreSource>(
    image: &StoreImage<S>,
    sha256: &kagiroi_pkg_format::Sha256Digest,
    size: u64,
) -> Result<u64, StoreError> {
    if size == 0 {
        return Ok(0);
    }
    let object = image
        .index()
        .object(sha256)
        .ok_or(StoreError::Inconsistent {
            what: "ファイルの中身",
        })?;
    if object.length != size
        || object
            .offset
            .checked_add(size)
            .is_none_or(|end| end > image.used_bytes())
    {
        return Err(StoreError::Inconsistent {
            what: "ファイルの範囲",
        });
    }
    Ok(object.offset)
}

/// Reads unchecked content: `out.len()` bytes (fewer at the end) at `offset`
/// of a file whose content starts at `at` and is `size` bytes long.
pub fn read_content<S: StoreSource>(
    image: &mut StoreImage<S>,
    at: u64,
    size: u64,
    offset: u64,
    out: &mut [u8],
) -> Result<usize, StoreError> {
    if offset >= size {
        return Ok(0);
    }
    let take = (size - offset).min(out.len() as u64) as usize;
    image
        .source_mut()
        .read_exact_at(at + offset, &mut out[..take])?;
    Ok(take)
}

/// One window per read-only mount. The provider serves up to a MiB,
/// whereas callers frequently read a few pages at a time. Keep a private
/// copy and compare every fill with the window digest from the successful
/// whole-object pass. Never keep an alias of the provider's writable pages.
#[derive(Default)]
pub(crate) struct CheckedWindow {
    current: Option<WindowKey>,
    data: Vec<u8>,
}

#[derive(PartialEq)]
struct WindowKey {
    sequence: u64,
    object: u64,
    digest: [u8; 32],
    size: u64,
    start: u64,
}

impl CheckedWindow {
    pub(crate) fn read<S: StoreSource>(
        &mut self,
        image: &mut StoreImage<S>,
        sha256: &kagiroi_pkg_format::Sha256Digest,
        size: u64,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, StoreError> {
        if output.is_empty() || offset >= size {
            return Ok(0);
        }
        let object = locate(image, sha256, size)?;
        let length = (size - offset).min(output.len() as u64) as usize;
        let mut done = 0;
        while done < length {
            let cursor = offset + done as u64;
            let index = cursor / CHECK_WINDOW as u64;
            let start = index * CHECK_WINDOW as u64;
            let key = WindowKey {
                digest: sha256.0,
                size,
                start,
                sequence: image.superblock().sequence,
                object,
            };
            if self.current.as_ref() != Some(&key) {
                let expected = CHECKED
                    .lock()
                    .get(&key.digest)
                    .filter(|entry| entry.size == size)
                    .and_then(|entry| entry.windows.get(usize::try_from(index).ok()?))
                    .copied()
                    .ok_or(StoreError::Inconsistent {
                        what: "未検証の範囲",
                    })?;
                let n = (size - start).min(CHECK_WINDOW as u64) as usize;
                // Invalidate first. Even a failed or partial fill may have
                // overwritten bytes belonging to the previously cached key.
                self.current = None;
                self.data.clear();
                self.data
                    .try_reserve_exact(n)
                    .map_err(|_| StoreError::Read)?;
                self.data.resize(n, 0);
                if read_content(image, object, size, start, &mut self.data)? != n {
                    return Err(StoreError::Read);
                }
                if window_digest(&self.data) != expected {
                    return Err(StoreError::Digest {
                        what: "ファイルの範囲",
                    });
                }
                self.current = Some(key);
            }
            let inside = (cursor - start) as usize;
            let n = (length - done).min(self.data.len() - inside);
            output[done..done + n].copy_from_slice(&self.data[inside..inside + n]);
            done += n;
        }
        Ok(done)
    }
}

/// A private, unpublished prefix. Neither an open handle nor a window of
/// file bytes is kept between calls.
pub(crate) struct ContentCheck {
    sha256: kagiroi_pkg_format::Sha256Digest,
    size: u64,
    source: Option<(u64, u64)>,
    offset: u64,
    whole: crate::image_digest::Sha256Stream,
    windows: Vec<[u8; 32]>,
}

impl ContentCheck {
    pub(crate) fn new(sha256: kagiroi_pkg_format::Sha256Digest, size: u64) -> Self {
        Self {
            sha256,
            size,
            source: None,
            offset: 0,
            whole: crate::image_digest::Sha256Stream::new(),
            windows: Vec::new(),
        }
    }

    pub(crate) fn matches(&self, sha256: &kagiroi_pkg_format::Sha256Digest, size: u64) -> bool {
        self.sha256 == *sha256 && self.size == size
    }

    /// Consume the prefix so that any error drops it. Only an unfinished
    /// successful step returns a prefix to resume.
    pub(crate) fn advance<S: StoreSource>(
        mut self,
        image: &mut StoreImage<S>,
        max_windows: usize,
    ) -> Result<Option<Self>, StoreError> {
        let at = locate(image, &self.sha256, self.size)?;
        if is_checked(&self.sha256.0, self.size) {
            return Ok(None);
        }
        let source = (image.superblock().sequence, at);
        if self.source.is_some_and(|previous| previous != source) {
            self = Self::new(self.sha256, self.size);
        }
        self.source = Some(source);
        let length = (self.size - self.offset).min(CHECK_WINDOW as u64) as usize;
        let mut buffer = alloc::vec![0u8; length];
        for _ in 0..max_windows {
            if self.offset == self.size {
                break;
            }
            let n = read_content(image, at, self.size, self.offset, &mut buffer)?;
            if n == 0 {
                return Err(StoreError::Read);
            }
            self.whole.update(&buffer[..n]);
            self.windows.push(window_digest(&buffer[..n]));
            self.offset += n as u64;
        }
        if self.offset < self.size {
            return Ok(Some(self));
        }
        if self.whole.finalize() != self.sha256.0 {
            return Err(StoreError::Digest {
                what: "ファイル"
            });
        }
        CHECKED.lock().insert(
            self.sha256.0,
            CheckedContent {
                size: self.size,
                windows: self.windows,
            },
        );
        Ok(None)
    }
}

/// Streams a file's whole content once in [`CHECK_WINDOW`]s, holds it to
/// `sha256` and remembers its window digests ([`checked`]).
pub fn check_content<S: StoreSource>(
    image: &mut StoreImage<S>,
    sha256: &kagiroi_pkg_format::Sha256Digest,
    size: u64,
) -> Result<(), StoreError> {
    let mut check = ContentCheck::new(*sha256, size);
    while let Some(next) = check.advance(image, usize::MAX)? {
        check = next;
    }
    Ok(())
}

#[cfg(test)]
#[path = "pkg_store/tests.rs"]
pub(crate) mod tests;
