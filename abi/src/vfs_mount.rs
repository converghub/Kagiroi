//! Path-prefix routes for one admitted process tree: the workspace service's,
//! which its clients learn from it. The longest matching prefix selects the
//! mount. Names, permissions and the meaning of a mount belong to the libOS
//! and the service; the Kernel keeps no route.

pub const MAX_ROUTES: usize = 8;
pub const MAX_PREFIX: usize = 64;

/// A change through this route is refused by its service. Its service also
/// answers the metadata calls of its open descriptions that a read-only
/// mount answers (fstatfs, readlinkat and faccessat2 of an empty name) and
/// reports the owner of its files.
pub const ROUTE_READ_ONLY: u16 = 1;
/// Only a subject holding the Kernel's FIDO grant selects this route, and
/// only by an absolute name or below its root descriptor (stage B7-2, the
/// `/sys` view). Every other subject resolves the same name as if the route
/// did not exist. Such a route is read-only.
pub const ROUTE_FIDO_SUBJECT: u16 = 2;
const KNOWN_FLAGS: u16 = ROUTE_READ_ONLY | ROUTE_FIDO_SUBJECT;

/// Directory token naming the root of mount `n`. Mount zero keeps token zero,
/// the value every earlier request used for its only mount.
pub const DESCRIPTION_MOUNT_SHIFT: u32 = 48;
pub const DESCRIPTION_MOUNT_MASK: u64 = 0xff;

const MOUNT_ROOT_TAG: u64 = 1 << 61;
const MOUNT_ROOT_FIELD: u64 = 0xffff;

pub const fn mount_root_token(mount: u16) -> u64 {
    if mount == 0 {
        0
    } else {
        MOUNT_ROOT_TAG | mount as u64
    }
}

pub const fn mount_of_root_token(token: u64) -> Option<u16> {
    if token == 0 {
        return Some(0);
    }
    let mount = token & MOUNT_ROOT_FIELD;
    if token == MOUNT_ROOT_TAG | mount && mount != 0 {
        Some(mount as u16)
    } else {
        None
    }
}

pub fn mount_of_token(token: u64) -> u16 {
    if token & crate::linux_workspace::FIFO_DESCRIPTION != 0 {
        return 0;
    }
    mount_of_root_token(token)
        .unwrap_or(((token >> DESCRIPTION_MOUNT_SHIFT) & DESCRIPTION_MOUNT_MASK) as u16)
}

/// A route a workspace service publishes: a prefix for a mount other than
/// the temporary one, with known route `flags` (zero for a writable mount).
pub fn requested_route(mount: u64, prefix: &[u8], flags: u64) -> Option<MountRoute> {
    let mount = u16::try_from(mount).ok().filter(|mount| *mount != 0)?;
    let flags = u16::try_from(flags).ok()?;
    if prefix.len() > MAX_PREFIX {
        return None;
    }
    MountRoute::new(core::str::from_utf8(prefix).ok()?, mount, flags).ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteError {
    Prefix,
    Flags,
    Duplicate,
    Full,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MountRoute {
    prefix: [u8; MAX_PREFIX],
    len: u8,
    mount: u16,
    flags: u16,
}

/// Absolute, without `.`/`..`/empty components or a trailing slash. The whole
/// namespace (`/`) is not a route: unrouted names stay with their old owner.
const fn admissible_prefix(prefix: &[u8]) -> bool {
    if prefix.len() < 2 || prefix.len() > MAX_PREFIX || prefix[0] != b'/' {
        return false;
    }
    let mut at = 0;
    let mut component = 0usize;
    let mut dots = 0usize;
    while at < prefix.len() {
        let byte = prefix[at];
        if byte == 0 {
            return false;
        }
        if byte == b'/' {
            if at != 0 && (component == 0 || (dots == component && component <= 2)) {
                return false;
            }
            component = 0;
            dots = 0;
        } else {
            component += 1;
            if byte == b'.' {
                dots += 1;
            }
        }
        at += 1;
    }
    component != 0 && !(dots == component && component <= 2)
}

impl MountRoute {
    pub const fn new(prefix: &str, mount: u16, flags: u16) -> Result<Self, RouteError> {
        let bytes = prefix.as_bytes();
        if !admissible_prefix(bytes) {
            return Err(RouteError::Prefix);
        }
        if flags & !KNOWN_FLAGS != 0
            || (flags & ROUTE_FIDO_SUBJECT != 0 && flags & ROUTE_READ_ONLY == 0)
        {
            return Err(RouteError::Flags);
        }
        let mut stored = [0; MAX_PREFIX];
        let mut at = 0;
        while at < bytes.len() {
            stored[at] = bytes[at];
            at += 1;
        }
        Ok(Self {
            prefix: stored,
            len: bytes.len() as u8,
            mount,
            flags,
        })
    }

    pub fn prefix(&self) -> &str {
        // Only `new` constructs a route, from a `str` cut at its full length.
        core::str::from_utf8(&self.prefix[..self.len as usize]).unwrap_or("/")
    }

    pub const fn mount(&self) -> u16 {
        self.mount
    }

    pub const fn read_only(&self) -> bool {
        self.flags & ROUTE_READ_ONLY != 0
    }

    pub const fn fido_subject(&self) -> bool {
        self.flags & ROUTE_FIDO_SUBJECT != 0
    }

    /// The rest of `path` below this prefix: `.` for the prefix itself.
    fn rest<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rest = path.strip_prefix(self.prefix())?;
        if rest.is_empty() {
            return Some(".");
        }
        let rest = rest.strip_prefix('/')?;
        Some(if rest.is_empty() { "." } else { rest })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selected<'a> {
    pub route: MountRoute,
    pub relative: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MountRoutes {
    routes: [Option<MountRoute>; MAX_ROUTES],
}

impl Default for MountRoutes {
    fn default() -> Self {
        Self::empty()
    }
}

impl MountRoutes {
    pub const fn empty() -> Self {
        Self {
            routes: [None; MAX_ROUTES],
        }
    }

    /// The table every private workspace had before routes existed.
    pub const fn temporary_only() -> Self {
        let mut table = Self::empty();
        table.routes[0] = match MountRoute::new("/tmp", 0, 0) {
            Ok(route) => Some(route),
            Err(_) => None,
        };
        table
    }

    /// A prefix and a mount number each appear once. One route may lie below
    /// another; the longer prefix then owns its subtree.
    pub fn push(&mut self, route: MountRoute) -> Result<(), RouteError> {
        if self
            .iter()
            .any(|other| other.prefix() == route.prefix() || other.mount == route.mount)
        {
            return Err(RouteError::Duplicate);
        }
        let slot = self
            .routes
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(RouteError::Full)?;
        *slot = Some(route);
        Ok(())
    }

    /// Publish `route`. Repeating a published route changes nothing; a prefix
    /// or mount number that another route holds is refused.
    pub fn register(&mut self, route: MountRoute) -> Result<(), RouteError> {
        if self.by_mount(route.mount) == Some(&route) {
            return Ok(());
        }
        self.push(route)
    }

    pub fn iter(&self) -> impl Iterator<Item = &MountRoute> {
        self.routes.iter().flatten()
    }

    pub fn by_mount(&self, mount: u16) -> Option<&MountRoute> {
        self.iter().find(|route| route.mount == mount)
    }

    /// `path` is absolute and already normalized by the caller. A route for
    /// FIDO subjects is never selected here.
    pub fn select<'a>(&self, path: &'a str) -> Option<Selected<'a>> {
        self.select_for(path, || false)
    }

    /// As `select`, admitting a route for FIDO subjects when `granted` says
    /// the subject holds the grant. `granted` runs only when such a route
    /// matches `path`.
    pub fn select_for<'a>(
        &self,
        path: &'a str,
        granted: impl FnOnce() -> bool,
    ) -> Option<Selected<'a>> {
        let mut granted = Some(granted);
        let mut admitted = None;
        let mut best: Option<Selected<'a>> = None;
        for route in self.iter() {
            let Some(relative) = route.rest(path) else {
                continue;
            };
            if best.is_some_and(|prior| prior.route.len >= route.len) {
                continue;
            }
            if route.fido_subject()
                && !*admitted.get_or_insert_with(|| granted.take().is_some_and(|f| f()))
            {
                continue;
            }
            best = Some(Selected {
                route: *route,
                relative,
            });
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(prefix: &str, mount: u16) -> MountRoute {
        MountRoute::new(prefix, mount, 0).unwrap()
    }

    #[test]
    fn a_prefix_is_absolute_normalized_bounded_and_never_the_whole_namespace() {
        for refused in [
            "",
            "/",
            "tmp",
            "/tmp/",
            "//tmp",
            "/tmp//a",
            "/.",
            "/..",
            "/tmp/.",
            "/tmp/../a",
            "/a\0b",
        ] {
            assert_eq!(
                MountRoute::new(refused, 0, 0),
                Err(RouteError::Prefix),
                "{refused:?}"
            );
        }
        for accepted in ["/tmp", "/home", "/mnt/mcp", "/a/.b", "/a/...", "/a/b.c"] {
            assert!(MountRoute::new(accepted, 0, 0).is_ok(), "{accepted:?}");
        }
        let longest = alloc_free_path::<MAX_PREFIX>();
        assert!(MountRoute::new(longest.as_str(), 0, 0).is_ok());
        let too_long = alloc_free_path::<{ MAX_PREFIX + 1 }>();
        assert_eq!(
            MountRoute::new(too_long.as_str(), 0, 0),
            Err(RouteError::Prefix)
        );
        assert_eq!(MountRoute::new("/tmp", 0, 4), Err(RouteError::Flags));
        assert_eq!(
            MountRoute::new("/sys", 2, ROUTE_FIDO_SUBJECT),
            Err(RouteError::Flags)
        );
        assert!(MountRoute::new("/sys", 2, ROUTE_FIDO_SUBJECT | ROUTE_READ_ONLY).is_ok());
    }

    struct Path<const N: usize>([u8; N]);
    impl<const N: usize> Path<N> {
        fn as_str(&self) -> &str {
            core::str::from_utf8(&self.0).unwrap()
        }
    }
    fn alloc_free_path<const N: usize>() -> Path<N> {
        let mut bytes = [b'a'; N];
        bytes[0] = b'/';
        Path(bytes)
    }

    #[test]
    fn selection_matches_whole_components_and_prefers_the_longest_prefix() {
        let mut table = MountRoutes::temporary_only();
        table.push(route("/home", 1)).unwrap();
        table.push(route("/home/shared", 2)).unwrap();

        let pick = |path| table.select(path).map(|s| (s.route.mount(), s.relative));
        assert_eq!(pick("/tmp"), Some((0, ".")));
        assert_eq!(pick("/tmp/"), Some((0, ".")));
        assert_eq!(pick("/tmp/a/b"), Some((0, "a/b")));
        assert_eq!(pick("/tmpfile"), None);
        assert_eq!(pick("/home/dawn/.config"), Some((1, "dawn/.config")));
        assert_eq!(pick("/home/shared"), Some((2, ".")));
        assert_eq!(pick("/home/shared/x"), Some((2, "x")));
        assert_eq!(pick("/home/sharedx"), Some((1, "sharedx")));
        assert_eq!(pick("/usr/bin/env"), None);
        assert_eq!(pick("/"), None);
    }

    #[test]
    fn a_table_refuses_repeated_prefixes_repeated_mounts_and_a_ninth_route() {
        let mut table = MountRoutes::temporary_only();
        assert_eq!(table.push(route("/tmp", 1)), Err(RouteError::Duplicate));
        assert_eq!(table.push(route("/home", 0)), Err(RouteError::Duplicate));
        for (mount, prefix) in ["/a", "/b", "/c", "/d", "/e", "/f", "/g"]
            .iter()
            .enumerate()
        {
            table.push(route(prefix, mount as u16 + 1)).unwrap();
        }
        assert_eq!(table.push(route("/h", 9)), Err(RouteError::Full));
        assert_eq!(table.iter().count(), MAX_ROUTES);
        assert_eq!(table.by_mount(3).map(MountRoute::prefix), Some("/c"));
        assert!(table.by_mount(9).is_none());
    }

    #[test]
    fn a_fido_subject_route_is_selected_only_for_a_granted_subject() {
        let mut table = MountRoutes::temporary_only();
        let sys = MountRoute::new("/sys", 2, ROUTE_FIDO_SUBJECT | ROUTE_READ_ONLY).unwrap();
        table.push(sys).unwrap();
        // An ungranted subject resolves the name as if the route did not exist.
        assert_eq!(table.select("/sys/class"), None);
        assert_eq!(table.select_for("/sys/class", || false), None);
        let picked = table.select_for("/sys/class/hidraw", || true).unwrap();
        assert_eq!((picked.route.mount(), picked.relative), (2, "class/hidraw"));
        assert!(picked.route.read_only() && picked.route.fido_subject());
        // The grant is asked only when such a route matches.
        let asked = core::cell::Cell::new(0);
        let ask = || {
            asked.set(asked.get() + 1);
            true
        };
        assert_eq!(
            table.select_for("/tmp/x", ask).map(|s| s.route.mount()),
            Some(0)
        );
        assert_eq!(asked.get(), 0);
        assert_eq!(table.select_for("/sysx", || panic!("asked")), None);
        // A shorter open route stays selectable below a refused one.
        let mut nested = MountRoutes::empty();
        nested.push(route("/a", 1)).unwrap();
        nested
            .push(MountRoute::new("/a/b", 2, ROUTE_FIDO_SUBJECT | ROUTE_READ_ONLY).unwrap())
            .unwrap();
        assert_eq!(
            nested
                .select_for("/a/b/c", || false)
                .map(|s| (s.route.mount(), s.relative)),
            Some((1, "b/c"))
        );
        assert_eq!(
            nested
                .select_for("/a/b/c", || true)
                .map(|s| (s.route.mount(), s.relative)),
            Some((2, "c"))
        );
    }

    #[test]
    fn a_requested_route_carries_only_known_flags() {
        assert_eq!(
            requested_route(1, b"/home", 0).map(|r| r.read_only()),
            Some(false)
        );
        let sys =
            requested_route(2, b"/sys", u64::from(ROUTE_READ_ONLY | ROUTE_FIDO_SUBJECT)).unwrap();
        assert!(sys.read_only() && sys.fido_subject());
        assert_eq!(
            requested_route(2, b"/sys", u64::from(ROUTE_FIDO_SUBJECT)),
            None
        );
        assert_eq!(requested_route(2, b"/sys", 4), None);
        assert_eq!(requested_route(2, b"/sys", 1 << 16), None);
        assert_eq!(requested_route(0, b"/sys", 0), None);
    }

    #[test]
    fn root_tokens_name_exactly_one_mount_and_never_collide_with_other_tokens() {
        assert_eq!(mount_root_token(0), 0);
        assert_eq!(mount_of_root_token(0), Some(0));
        for mount in [1u16, 2, 7, u16::MAX] {
            let token = mount_root_token(mount);
            assert_ne!(token, 0);
            assert_eq!(mount_of_root_token(token), Some(mount));
            assert_eq!(token & crate::linux_workspace::FIFO_DESCRIPTION, 0);
        }
        // An ordinary open description, a FIFO description, and a tag without a mount.
        for other in [
            1u64,
            42,
            1 << 62,
            MOUNT_ROOT_TAG,
            MOUNT_ROOT_TAG | (1 << 16),
        ] {
            assert_eq!(mount_of_root_token(other), None, "{other:#x}");
        }
    }
}
