//! A nominated child opts into its private workspace. Its ordinary Linux
//! syscalls carry the file operations and descriptor capabilities.
use crate::linux_forward::workspace_channel;
use abi::linux_workspace as wire;

fn monotonic_ns() -> Result<u64, isize> {
    let mut clock = [0i64; 2];
    let rc = unsafe {
        crate::arch::linux_abi_syscall3(
            crate::raw_linux_syscall::NR_CLOCK_GETTIME,
            1,
            clock.as_mut_ptr() as usize,
            0,
        )
    };
    if rc < 0 {
        return Err(rc);
    }
    if clock[0] < 0 || !(0..1_000_000_000).contains(&clock[1]) {
        return Err(-abi::errno::EIO);
    }
    (clock[0] as u64)
        .checked_mul(1_000_000_000)
        .and_then(|n| n.checked_add(clock[1] as u64))
        .ok_or(-abi::errno::EINVAL)
}

fn await_nomination(
    mut attach: impl FnMut() -> isize,
    mut now: impl FnMut() -> Result<u64, isize>,
    mut wait: impl FnMut(u64) -> isize,
) -> Result<(), isize> {
    let deadline = now()?.saturating_add(1_000_000_000);
    loop {
        let rc = attach();
        if rc == 0 {
            return Ok(());
        }
        if rc != -abi::errno::EAGAIN {
            return Err(rc);
        }
        let remaining = deadline.saturating_sub(now()?);
        if remaining == 0 {
            return Err(-abi::errno::ETIMEDOUT);
        }
        let rc = wait(remaining);
        if rc < 0 && ![-abi::errno::EINTR, -abi::errno::EAGAIN, -abi::errno::EBUSY].contains(&rc) {
            return Err(rc);
        }
    }
}

pub fn attach() -> Result<(), isize> {
    await_nomination(
        || workspace_channel(wire::ATTACH_SELF, 0, 0, 0, 0),
        monotonic_ns,
        |remaining| unsafe {
            crate::arch::kagiroi_exo_syscall4(
                abi::syscall::SYS_EXO_WAITSET_WAIT,
                (abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_TIMER0) as usize,
                remaining as usize,
                0,
                0,
            )
        },
    )
}

/// The directory's two home-volume pages reach the workspace service of this
/// build. A build without that service has nowhere to put them and refuses.
pub(crate) fn receive_home_pages(caps: [abi::capability::CapToken; 2]) -> crate::Result<()> {
    #[cfg(feature = "linux-compat-server")]
    {
        crate::server::persistent_home::receive(caps)
    }
    #[cfg(not(feature = "linux-compat-server"))]
    {
        let _ = caps;
        Err(libos_common::Error::NotFound)
    }
}

/// The package store read window's first two pages (the control page and
/// the first window page, `abi::storage::store_pages::offer_with_home`),
/// offered with the /home pages under `generation`. The rest of the window is
/// listed in its first page once StorageOS publishes it.
pub(crate) fn receive_store_pages(
    caps: [abi::capability::CapToken; 2],
    generation: u64,
) -> crate::Result<()> {
    #[cfg(feature = "linux-compat-server")]
    {
        crate::server::store_window::receive(caps, generation)
    }
    #[cfg(not(feature = "linux-compat-server"))]
    {
        let _ = (caps, generation);
        Err(libos_common::Error::NotFound)
    }
}

/// The client end of the package store read window once mapped: the control
/// page, the 1 MiB window, and waiting for StorageOS. IOOS reads the store
/// image through it (`ioos::pkg_store::WindowSource`).
pub struct StoreWindowLink {
    pub control: &'static abi::storage::store_pages::Control,
    pub window: &'static [core::sync::atomic::AtomicU8],
    waiting_since: Option<u64>,
}

impl StoreWindowLink {
    /// One wait begins. The time of an earlier one never counts: whether that
    /// one ended cannot be told from the control page, where StorageOS writes
    /// the answered number and the state one after the other.
    pub fn begin(&mut self) {
        self.waiting_since = None;
    }

    /// One look while StorageOS works: gives the CPU to StorageOS. `false`
    /// once 10 s have gone since the first look after `begin`.
    pub fn wait(&mut self) -> bool {
        #[cfg(all(
            feature = "linux-compat-server",
            target_arch = "aarch64",
            target_os = "none"
        ))]
        {
            crate::server::store_window::wait(&mut self.waiting_since)
        }
        #[cfg(not(all(
            feature = "linux-compat-server",
            target_arch = "aarch64",
            target_os = "none"
        )))]
        {
            let _ = &mut self.waiting_since;
            false
        }
    }
}

/// Installs the backend of the read-only `/opt/kagiroi/pkg` mount (mount 3):
/// the composing binary's reader of the package store image. Its route is
/// registered once the package store window is served.
pub fn install_store_mount(factory: StoreMountFactory) {
    #[cfg(feature = "linux-compat-server")]
    crate::server::store_mount::install(factory);
    #[cfg(not(feature = "linux-compat-server"))]
    let _ = factory;
}

/// Makes the `/opt/kagiroi/pkg` mount's backend at its first request.
pub type StoreMountFactory = fn() -> Option<alloc::boxed::Box<dyn kagiroi_vfs::Backend + Send>>;

/// What the server's image builder builds (exec, DESIGN-EXEC-1210 10 節):
/// the unpublished image `owner` began for the server, for the executable
/// at the exact absolute `path` with `argv` and `env`, its auxiliary vector
/// carrying the IDs from `claim`. The claim also names the exact main file.
pub struct ImageBuildInput<'a> {
    pub owner: u32,
    pub ticket: u64,
    pub path: &'a str,
    pub argv: &'a [&'a str],
    pub env: &'a [&'a str],
    pub claim: abi::image_replacement::ClaimRecordV5,
}

/// LinuxCompat's public-name view of the file pinned by a build claim.
#[derive(Clone, Copy)]
pub struct ClaimedBootName {
    view: abi::boot_view::View,
    entry: u32,
}

impl ClaimedBootName {
    pub fn for_claim(claim: &abi::image_replacement::ClaimRecordV5) -> Option<Self> {
        Self::new(mapped_boot_index()?, claim.boot_entry, claim.boot_len)
    }

    fn new(view: abi::boot_view::View, entry: u32, len: u64) -> Option<Self> {
        (public_boot_file(&view, entry)?.size == len).then_some(Self { view, entry })
    }

    /// Confirm the name still resolves to this exact immutable member.
    pub fn confirms(&self, path: &str) -> bool {
        public_boot_path(&self.view, path).is_some_and(|(entry, _)| entry == self.entry)
    }

    /// Select the claim's exact file from the archive held by this service.
    pub fn archived_member(
        &self,
        path: &str,
        claim: &abi::image_replacement::ClaimRecordV5,
    ) -> Option<BootArchiveMember> {
        if !self.confirms(path) {
            return None;
        }
        let record = self.archived_record()?;
        if record.slot.checked_add(1)? != claim.boot_member
            || record.len != claim.boot_len
            || record.content_digest != claim.boot_digest.as_bytes()
        {
            return None;
        }
        BootArchiveMember::from_record(&record)
    }

    /// Resolve and select an interpreter in the service's retained catalog.
    pub fn archived_related(&self, path: &str) -> Option<ArchivedBootFile> {
        let (entry, node) = public_boot_path(&self.view, path)?;
        let name = Self {
            view: self.view,
            entry,
        };
        let record = name.archived_record()?;
        if record.len != node.size || record.node_mode() != node.mode {
            return None;
        }
        Some(ArchivedBootFile {
            member: BootArchiveMember::from_record(&record)?,
            name,
            size: record.len,
            digest: *record.content_digest,
        })
    }

    fn archived_record(&self) -> Option<abi::boot_archive::Record<'static>> {
        let mut canonical = [0u8; abi::boot_view::PATH_MAX_V1];
        let size = self.view.path_into(self.entry, &mut canonical)?;
        let name = core::str::from_utf8(&canonical[..size]).ok()?;
        let record = boot_archive_catalog()?.get(name)?;
        record.archived.then_some(record)
    }
}

/// The server's immutable index with atomic change marks.
pub(crate) fn mapped_boot_index() -> Option<abi::boot_view::View> {
    use abi::boot_view as boot;
    let mut raw = [0; boot::MAP_INFO_BYTES_V1];
    let result = unsafe {
        crate::arch::kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_BOOT_VIEW_V1,
            boot::OP_MAP_V1 as usize,
            raw.as_mut_ptr() as usize,
            raw.len(),
            0,
            0,
            0,
        )
    };
    if result != 0 {
        return None;
    }
    let info = boot::MapInfoV1::from_bytes(&raw);
    if info.flags & boot::MAP_FLAG_INITIAL_CREDENTIALS_V1 == 0 {
        return None;
    }
    // SAFETY: the bound server retains this window for its address-space lifetime.
    unsafe { boot::View::new(info.address as *const u8, info.length as usize) }
        .filter(|view| view.entries() == info.entries)
}

fn public_boot_path(
    view: &abi::boot_view::View,
    path: &str,
) -> Option<(u32, abi::boot_view::Entry)> {
    use abi::boot_view::{Resolution, resolve};
    if !path.starts_with('/')
        || path.trim() != path
        || path.as_bytes().contains(&0)
        || path == "/tmp"
        || path.starts_with("/tmp/")
        || path
            .split('/')
            .skip(1)
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    let Resolution::Found(entry) = resolve(view, path.as_bytes(), true) else {
        return None;
    };
    let node = public_boot_file(view, entry)?;
    Some((entry, node))
}

fn public_boot_file(view: &abi::boot_view::View, entry: u32) -> Option<abi::boot_view::Entry> {
    use abi::boot_view::{BIT_ARCHIVE, KIND_FILE};
    let node = view.entry(entry)?;
    if node.kind != KIND_FILE
        || node.bits & BIT_ARCHIVE == 0
        || node.mode & 0o005 != 0o005
        || node.mode & 0o6000 != 0
    {
        return None;
    }
    let mut index = entry;
    loop {
        let parent = view.entry(index)?.parent;
        if parent == 0 {
            return (view.name(index)? != b"tmp").then_some(node);
        }
        if parent >= index {
            return None;
        }
        index = parent;
    }
}

/// Bounds of a member from the boot catalog retained by LinuxCompat.
pub struct BootArchiveMember {
    len: usize,
    number: u32,
}

pub struct ArchivedBootFile {
    pub member: BootArchiveMember,
    pub name: ClaimedBootName,
    pub size: u64,
    pub digest: [u8; 32],
}

impl BootArchiveMember {
    pub fn number(&self) -> u32 {
        self.number
    }

    fn from_record(record: &abi::boot_archive::Record<'_>) -> Option<Self> {
        Some(Self {
            len: usize::try_from(record.len).ok()?,
            number: record.slot + 1,
        })
    }

    pub fn read_exact_at(&self, offset: usize, out: &mut [u8]) -> crate::Result<()> {
        if out.is_empty() {
            return Ok(());
        }
        if offset
            .checked_add(out.len())
            .is_none_or(|end| end > self.len)
        {
            return Err(crate::Error::InvalidArgument);
        }
        copy_archive_input(u64::from(self.number), offset, out)
    }
}

fn archive_input(which: u64, offset: usize, count: usize) -> isize {
    for _ in 0..4 {
        let result = unsafe {
            crate::arch::kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_BOOT_VIEW_V1,
                abi::boot_view::OP_ARCHIVE_MAP_MEMBER_V3 as usize,
                which as usize,
                offset,
                count,
                0,
                0,
            )
        };
        if result != -abi::errno::EAGAIN {
            return result;
        }
        core::hint::spin_loop();
    }
    -abi::errno::EAGAIN
}

/// Return the sealed catalog's byte length or the native refusal for this
/// execution. Only the bound initial custodian can receive a length.
pub fn boot_archive_catalog_size() -> isize {
    archive_input(abi::boot_view::ARCHIVE_MEMBER_CATALOG_V2, 0, 0)
}

fn copy_archive_input(which: u64, mut offset: usize, out: &mut [u8]) -> crate::Result<()> {
    for chunk in out.chunks_mut(abi::boot_view::MAX_ARCHIVE_WINDOW_BYTES_V3) {
        let address = crate::api::errno_translate(archive_input(which, offset, chunk.len()))?;
        if address == 0 {
            return Err(crate::Error::IOError);
        }
        // SAFETY: this invocation owns a fresh, read-only mapping covering
        // exactly the bytes it requested. It is not published to other
        // threads and is released after the borrow ends.
        let input = unsafe { core::slice::from_raw_parts(address as *const u8, chunk.len()) };
        chunk.copy_from_slice(input);
        crate::syscall::sys_munmap(address, chunk.len())?;
        offset = offset
            .checked_add(chunk.len())
            .ok_or(crate::Error::InvalidArgument)?;
    }
    Ok(())
}

fn boot_archive_catalog() -> Option<abi::boot_archive::Catalog<'static>> {
    use abi::boot_view::ARCHIVE_MEMBER_CATALOG_V2;
    use alloc::vec::Vec;

    // This resident belongs to the service's address space. The same boot
    // supplies its bytes until that space is gone. Each transfer still
    // needs the kernel's live custody check.
    static CATALOG: spin::Mutex<Option<abi::boot_archive::Catalog<'static>>> =
        spin::Mutex::new(None);
    let mut cached = CATALOG.lock();
    if let Some(catalog) = *cached {
        return Some(catalog);
    }
    let length = crate::api::errno_translate(boot_archive_catalog_size())
        .ok()
        .filter(|len| (1..=abi::boot_view::MAX_CUSTODIAN_CATALOG_BYTES_V1).contains(len))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).ok()?;
    bytes.resize(length, 0);
    copy_archive_input(ARCHIVE_MEMBER_CATALOG_V2, 0, &mut bytes).ok()?;
    abi::boot_archive::Catalog::from_custodian_input(&bytes)?;
    let catalog = abi::boot_archive::Catalog::from_custodian_input(alloc::boxed::Box::leak(
        bytes.into_boxed_slice(),
    ))?;
    *cached = Some(catalog);
    Some(catalog)
}

/// Builds and finishes the image of `ImageBuildInput` in 652's server form.
/// Returns the digest of the loaded main executable or the errno it stopped
/// with (the owner discards the image then).
pub type ImageBuilder = fn(&ImageBuildInput<'_>) -> Result<abi::proof::Digest256, i32>;

/// Installs the composing binary's image builder (IOOS's loader): the
/// server builds an image asked on a connection with it
/// (`abi::compat_connection::NAME_IMAGE_BUILD_V1`); without one it builds
/// none and the caller builds its own.
pub fn install_image_builder(builder: ImageBuilder) {
    #[cfg(feature = "linux-compat-server")]
    crate::server::image_build::install(builder);
    #[cfg(not(feature = "linux-compat-server"))]
    let _ = builder;
}

/// The mapped window, if LinuxCompat received it.
pub fn store_window_link() -> Option<StoreWindowLink> {
    #[cfg(feature = "linux-compat-server")]
    {
        crate::server::store_window::pages().map(|(control, window)| StoreWindowLink {
            control,
            window,
            waiting_since: None,
        })
    }
    #[cfg(not(feature = "linux-compat-server"))]
    {
        None
    }
}

/// Publish `prefix` as the writable root of `mount` for the private subjects.
pub fn register_mount_route(mount: u16, prefix: &[u8]) -> isize {
    register_mount_route_with_flags(mount, prefix, 0)
}

/// As `register_mount_route`, with route flags (`abi::vfs_mount::ROUTE_*`).
/// The routes are this server's alone: its clients learn them from it
/// (`abi::compat_connection::NAME_ROUTES_V1`); the Kernel keeps none.
/// `EINVAL`: a malformed route, or a prefix or mount another route holds.
pub fn register_mount_route_with_flags(mount: u16, prefix: &[u8], flags: u16) -> isize {
    let Some(route) = abi::vfs_mount::requested_route(u64::from(mount), prefix, u64::from(flags))
    else {
        return -abi::errno::EINVAL;
    };
    let mut routes = ROUTES.lock();
    if routes.0.by_mount(mount) == Some(&route) {
        return 0;
    }
    if routes.0.register(route).is_err() {
        return -abi::errno::EINVAL;
    }
    routes.1 += 1;
    0
}

/// The routes this server published and their generation (stage 5c-1): a
/// workspace's names below them are this server's.
static ROUTES: spin::Mutex<(abi::vfs_mount::MountRoutes, u64)> =
    spin::Mutex::new((abi::vfs_mount::MountRoutes::temporary_only(), 1));

/// The routes this server published, and their generation.
pub fn routes() -> (abi::vfs_mount::MountRoutes, u64) {
    *ROUTES.lock()
}

/// Sample retained execution subjects of the caller's attached generation.
pub fn subject_count() -> Result<usize, isize> {
    let count = workspace_channel(wire::COUNT_SUBJECTS, 0, 0, 0, 0);
    usize::try_from(count).map_err(|_| count)
}

#[cfg(test)]
#[test]
fn unrelated_wake_rechecks_protected_nomination_with_the_original_deadline() {
    let mut statuses = [-abi::errno::EAGAIN, -abi::errno::EAGAIN, 0].into_iter();
    let mut time = 0;
    let mut waits = alloc::vec::Vec::new();
    assert_eq!(
        await_nomination(
            || statuses.next().unwrap(),
            || {
                time += 100;
                Ok(time)
            },
            |ns| {
                waits.push(ns);
                1
            }
        ),
        Ok(())
    );
    assert_eq!(waits, [999_999_900, 999_999_800]);
    assert_eq!(
        await_nomination(|| -abi::errno::EPERM, || Ok(0), |_| unreachable!()),
        Err(-abi::errno::EPERM)
    );
}

#[test]
fn claimed_boot_name_checks_the_pinned_public_entry_and_live_change_marks() {
    use abi::boot_view::{self as boot, KIND_DIR, KIND_FILE, KIND_SYMLINK, Node, ViewMut};

    let root = Node {
        parent: 0,
        name: b"",
        kind: KIND_DIR,
        archive: true,
        mode: 0o755,
        uid: 0,
        gid: 0,
        size: 0,
        ino: 1,
        link: b"",
    };
    let nodes = [
        root,
        Node {
            name: b"alias",
            kind: KIND_SYMLINK,
            link: b"exe",
            ..root
        },
        Node {
            name: b"exe",
            kind: KIND_FILE,
            size: 8192,
            ..root
        },
        Node {
            name: b"other",
            kind: KIND_FILE,
            size: 8192,
            ..root
        },
        Node {
            name: b"setid",
            kind: KIND_FILE,
            mode: 0o4755,
            size: 8192,
            ..root
        },
        Node {
            name: b"tmp",
            ..root
        },
        Node {
            name: b"tmp-alias",
            kind: KIND_SYMLINK,
            link: b"tmp/file",
            ..root
        },
        Node {
            parent: 5,
            name: b"file",
            kind: KIND_FILE,
            size: 8192,
            ..root
        },
    ];
    let mut bytes = alloc::vec![0; boot::bytes_needed(&nodes).unwrap()];
    boot::write(&nodes, &mut bytes).unwrap();
    // SAFETY: this fixture owns the allocation until both views are dropped.
    let view = unsafe { ViewMut::new(bytes.as_mut_ptr(), bytes.len()).unwrap() };
    let claims = ClaimedBootName::new(*view.view(), 2, 8192).unwrap();
    assert!(claims.confirms("/exe"));
    assert!(claims.confirms("/alias"));
    assert!(!claims.confirms("/other"));
    assert!(public_boot_path(view.view(), "/tmp/file").is_none());
    assert!(public_boot_path(view.view(), "/tmp-alias").is_none());
    assert!(ClaimedBootName::new(*view.view(), 2, 64).is_none());
    assert!(ClaimedBootName::new(*view.view(), 4, 8192).is_none());
    view.mark_path(b"/alias");
    assert!(!claims.confirms("/alias"));
    assert!(claims.confirms("/exe"));
    view.mark_path(b"/exe");
    assert!(!claims.confirms("/exe"));
}

/// Exact retained image input chooses the mounted generation and optional
/// directory capability. Consumers never receive access to another mount.
pub trait WorkspaceImageSource {
    fn bytes(
        &self,
        generation: u64,
        namespace: u32,
        relative: &str,
        limit: usize,
    ) -> Result<alloc::vec::Vec<u8>, i32>;
    fn directory(
        &self,
        generation: u64,
        namespace: u32,
        token: u64,
    ) -> Result<alloc::string::String, i32>;
}
