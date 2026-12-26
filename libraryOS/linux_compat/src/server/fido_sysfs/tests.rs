//! The tree tests moved with the tree from `kernel/tests/linux_fido_sysfs.rs`,
//! and the answers of each operation the Kernel's `hid_sysfs` view gave.
use super::*;
use abi::{
    fido_hid::FidoDeviceInfo,
    linux_workspace::{STATFS_BYTES, VERSION, WorkspaceRequestHeader},
    vfs_mount::mount_root_token,
};
use alloc::{format, string::ToString, vec};

const ROOT: u64 = mount_root_token(MOUNT);
const IDENTITY: WorkspaceIdentity = WorkspaceIdentity {
    root_pid: 4103,
    fs_namespace: 3,
    generation: 9,
};
const REPORT: [u8; 9] = [0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01, 0x00, 0xc0];

fn facts(generation: u64) -> SubjectFacts {
    let mut descriptor = [0; MAX_DESCRIPTOR];
    descriptor[..REPORT.len()].copy_from_slice(&REPORT);
    SubjectFacts::from_device(Some(&FidoDeviceInfo {
        generation,
        port: 7,
        interface: 2,
        vendor: 0x1234,
        product: 0xcafe,
        descriptor_len: REPORT.len() as u16,
        descriptor,
    }))
}

fn header(op: Op) -> WorkspaceRequestHeader {
    WorkspaceRequestHeader {
        version: VERSION,
        operation: op as u16,
        subject_pid: 4103,
        workspace: IDENTITY,
        request_id: 1,
        handle: 0,
        offset: 0,
        flags: 0,
        first_len: 0,
        second_len: 0,
        input_len: 0,
        output_limit: 0,
        directory: 0,
        other_directory: 0,
    }
}

struct View {
    mount: SysfsMount,
    facts: Result<SubjectFacts, isize>,
}

impl View {
    fn new(facts: Result<SubjectFacts, isize>) -> Self {
        Self {
            mount: SysfsMount::new(),
            facts,
        }
    }

    fn call(&mut self, h: WorkspaceRequestHeader, first: &[u8], limit: usize) -> (i64, Vec<u8>) {
        let h = WorkspaceRequestHeader {
            first_len: first.len() as u16,
            output_limit: limit as u32,
            ..h
        };
        let request = h.parse(first).expect("well-formed request");
        let mut out = vec![0xa5; limit];
        let facts = self.facts;
        let value = self
            .mount
            .dispatch(request, || facts, &mut out)
            .unwrap_or_else(|e| e as i64);
        out.truncate(usize::try_from(value).unwrap_or(0).min(limit));
        (value, out)
    }

    fn open(&mut self, directory: u64, name: &str, flags: u32) -> i64 {
        let h = WorkspaceRequestHeader {
            directory,
            flags,
            ..header(Op::Open)
        };
        self.call(h, name.as_bytes(), 8).0
    }

    fn stat_at(&mut self, directory: u64, name: &str, flags: u32) -> (i64, Vec<u8>) {
        let h = WorkspaceRequestHeader {
            directory,
            flags,
            ..header(Op::StatAt)
        };
        self.call(h, name.as_bytes(), 128)
    }

    fn on(&mut self, op: Op, handle: u64, flags: u32, offset: u64, limit: usize) -> (i64, Vec<u8>) {
        let h = WorkspaceRequestHeader {
            handle,
            flags,
            offset,
            ..header(op)
        };
        self.call(h, b"", limit)
    }

    fn names(&mut self, handle: u64) -> Vec<(String, u8)> {
        let (n, bytes) = self.on(Op::List, handle, 0, 0, 4096);
        assert!(n > 0, "{n}");
        let mut rows = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            assert_eq!(&bytes[at..at + 8], &1u64.to_le_bytes());
            let len = u16::from_le_bytes([bytes[at + 16], bytes[at + 17]]) as usize;
            let name = &bytes[at + 19..at + len];
            let end = name.iter().position(|&b| b == 0).unwrap();
            rows.push((
                String::from_utf8(name[..end].to_vec()).unwrap(),
                bytes[at + 18],
            ));
            at += len;
        }
        assert_eq!(self.on(Op::List, handle, 0, 0, 4096).0, 0);
        rows
    }
}

fn mode(stat: &[u8]) -> u32 {
    u32::from_le_bytes(stat[16..20].try_into().unwrap())
}

#[test]
fn the_route_is_read_only_and_selected_only_for_fido_subjects() {
    let route = abi::vfs_mount::MountRoute::new(PREFIX, MOUNT, ROUTE_FLAGS).unwrap();
    assert!(route.read_only() && route.fido_subject());
    assert_eq!(
        abi::vfs_mount::requested_route(
            u64::from(MOUNT),
            PREFIX.as_bytes(),
            u64::from(ROUTE_FLAGS)
        ),
        Some(route)
    );
}

#[test]
fn libudev_class_link_and_chromium_hid_usb_ancestors_are_one_device() {
    let device = Device {
        generation: 31,
        port: 7,
        interface: 2,
        vendor: 0x1234,
        product: 0xcafe,
        descriptor: &REPORT,
    };
    let t = Tree::new(Some(device), 240, 0);
    let class = "/sys/class/hidraw";
    assert_eq!(
        t.children(class).map(|(name, _)| name).collect::<Vec<_>>(),
        ["hidraw0"]
    );
    let entry = t.resolve(class, "hidraw0", false).unwrap();
    assert!(matches!(entry.data, Data::Link(_)));
    let raw = t.resolve(class, "hidraw0", true).unwrap();
    assert_eq!(
        t.resolve("/sys/dev/char", "240:0", true).unwrap().path,
        raw.path
    );
    assert_eq!(raw.generation, Some(31));
    assert_eq!(t.resolve(&raw.path, "subsystem", true).unwrap().path, class);
    assert_eq!(
        t.resolve(&raw.path, "uevent", true).unwrap().data,
        Data::Attribute(b"MAJOR=240\nMINOR=0\nDEVNAME=hidraw0\n".to_vec())
    );
    let hid = t.resolve(&raw.path, "device", true).unwrap();
    assert_eq!(
        t.resolve(&hid.path, "subsystem", true).unwrap().path,
        "/sys/bus/hid"
    );
    assert_eq!(
        t.resolve(&hid.path, "uevent", true).unwrap().data,
        Data::Attribute(b"HID_ID=0003:00001234:0000CAFE\n".to_vec())
    );
    assert_eq!(
        t.resolve(&hid.path, "report_descriptor", true)
            .unwrap()
            .data,
        Data::Attribute(REPORT.to_vec())
    );
    assert_eq!(
        t.resolve(&hid.path, "../../uevent", true).unwrap().data,
        Data::Attribute(b"DEVTYPE=usb_device\n".to_vec())
    );
    assert_eq!(
        t.resolve(&hid.path, "../uevent", true).unwrap().data,
        Data::Attribute(b"DEVTYPE=usb_interface\n".to_vec())
    );
    assert!(t.resolve(&hid.path, "report_descriptor/..", true).is_err());
}

#[test]
fn disconnected_class_has_no_device_alias_and_never_invents_an_identity() {
    let t = Tree::new(None, 240, 0);
    assert_eq!(t.children("/sys/class/hidraw").count(), 0);
    for path in [
        "/sys/class/hidraw/hidraw0",
        "/sys/dev/char/240:0",
        "/sys/devices/virtual/dawn-fido",
    ] {
        assert!(t.resolve("/", path, true).is_err());
    }
}

#[test]
fn a_replug_on_the_same_port_does_not_retarget_a_directory_fd() {
    let make = |generation| {
        Tree::new(
            Some(Device {
                generation,
                port: 3,
                interface: 0,
                vendor: 0x1234,
                product: 0xabcd,
                descriptor: &[1, 0, 2],
            }),
            240,
            0,
        )
    };
    let old = make(10);
    let replacement = make(11);
    let old_usb = old.resolve("/sys/bus/usb/devices", "port3", true).unwrap();
    assert!(
        replacement
            .retained(&old_usb.path, old_usb.generation)
            .is_none()
    );
    assert!(replacement.retained("/sys/class/hidraw", None).is_some());
    assert!(
        replacement
            .resolve("/sys/class/hidraw", "../../../../etc/passwd", true)
            .is_err()
    );
}

#[test]
fn the_disconnected_view_lists_stats_and_reads_as_the_kernel_view_did() {
    let mut v = View::new(Ok(SubjectFacts::NO_DEVICE));
    let (n, root) = v.stat_at(ROOT, ".", 0);
    assert_eq!(n, 128);
    assert_eq!(
        root,
        presentation::stat_bytes(NodeKind::Directory, 0, presentation::inode("/sys", None))
    );
    assert_eq!(mode(&root), 0o040555);
    let sys = v.open(ROOT, ".", O_DIRECTORY | O_CLOEXEC) as u64;
    assert_eq!(sys >> DESCRIPTION_MOUNT_SHIFT, u64::from(MOUNT));
    let rows = v.names(sys);
    assert_eq!(
        rows,
        [".", "..", "class", "dev", "devices", "bus"].map(|n| (n.to_string(), 4u8))
    );
    let class = v.open(sys, "class/hidraw", O_DIRECTORY);
    assert!(class > 0);
    assert_eq!(
        v.names(class as u64),
        [(".".to_string(), 4u8), ("..".to_string(), 4)]
    );
    for missing in [
        "class/hidraw/hidraw0",
        "dev/char/240:0",
        "devices/virtual/dawn-fido",
        "nope",
        "..",
    ] {
        assert_eq!(v.stat_at(ROOT, missing, 0).0, -ENOENT as i64, "{missing}");
    }
    // A name written with an empty component or `..` resolves as before.
    assert_eq!(v.stat_at(ROOT, "/class", 0).0, 128);
    assert_eq!(v.stat_at(ROOT, "class/../bus", 0).0, 128);
    // A directory has no bytes; seeking its end gives zero.
    assert_eq!(v.on(Op::Read, sys, 0, 0, 64).0, -EISDIR as i64);
    assert_eq!(v.on(Op::Seek, sys, 2, 0, 0).0, 0);
    assert_eq!(v.on(Op::Seek, sys, 3, 0, 0).0, -EINVAL as i64);
    let (n, statfs) = v.on(Op::Statfs, sys, 0, 0, STATFS_BYTES);
    assert_eq!(
        (n, statfs.as_slice()),
        (120, &presentation::statfs_bytes()[..])
    );
}

#[test]
fn device_nodes_links_and_attributes_answer_with_the_legacy_bytes() {
    let mut v = View::new(Ok(facts(31)));
    let class = v.open(ROOT, "class/hidraw", O_DIRECTORY) as u64;
    assert_eq!(v.names(class)[2], ("hidraw0".to_string(), 10));
    // A link opens only as a path; its target is read from the description.
    assert_eq!(v.open(class, "hidraw0", O_NOFOLLOW), -ELOOP as i64);
    let link = v.open(class, "hidraw0", O_PATH | O_NOFOLLOW | O_CLOEXEC) as u64;
    let path =
        "/sys/devices/virtual/dawn-fido/port7/port7-interface2/0003:1234:CAFE.001F/hidraw/hidraw0";
    let (n, target) = v.on(Op::Readlink, link, 0, 0, 4096);
    assert_eq!((n, target.as_slice()), (path.len() as i64, path.as_bytes()));
    let (_, linkstat) = v.on(Op::Stat, link, 0, 0, 128);
    assert_eq!(mode(&linkstat), 0o120777);
    assert_eq!(&linkstat[48..56], &(path.len() as u64).to_le_bytes());
    assert_eq!(v.on(Op::Read, link, 0, 0, 64).0, -EBADF as i64);
    assert_eq!(v.on(Op::List, link, 0, 0, 4096).0, -EBADF as i64);
    assert_eq!(v.on(Op::Seek, link, 0, 0, 0).0, -EBADF as i64);
    assert_eq!(v.on(Op::Statfs, link, 0, 0, STATFS_BYTES).0, 120);
    let h = WorkspaceRequestHeader {
        directory: class,
        ..header(Op::ReadlinkAt)
    };
    assert_eq!(v.call(h, b"hidraw0", 8), (8, path.as_bytes()[..8].to_vec()));
    // An attribute below the followed link.
    let uevent = v.open(ROOT, "class/hidraw/hidraw0/uevent", 0) as u64;
    let text = b"MAJOR=240\nMINOR=0\nDEVNAME=hidraw0\n";
    let (n, bytes) = v.on(Op::Read, uevent, 0, 0, 4096);
    assert_eq!((n, bytes.as_slice()), (text.len() as i64, &text[..]));
    assert_eq!(v.on(Op::Read, uevent, 0, 0, 4096).0, 0);
    let (n, bytes) = v.on(Op::Read, uevent, 1, 6, 3);
    assert_eq!((n, bytes.as_slice()), (3, &b"240"[..]));
    assert_eq!(v.on(Op::Read, uevent, 1, u64::MAX, 3).0, -EINVAL as i64);
    assert_eq!(
        v.on(Op::Seek, uevent, 2, (-1i64) as u64, 0).0,
        text.len() as i64 - 1
    );
    assert_eq!(
        v.on(Op::Seek, uevent, 1, (-40i64) as u64, 0).0,
        -EINVAL as i64
    );
    let (_, st) = v.on(Op::Stat, uevent, AT_EMPTY_PATH, 0, 128);
    let raw = "/sys/devices/virtual/dawn-fido/port7/port7-interface2/0003:1234:CAFE.001F/hidraw/hidraw0/uevent";
    assert_eq!(
        st,
        presentation::stat_bytes(
            NodeKind::Attribute,
            text.len() as u64,
            presentation::inode(raw, Some(31))
        )
    );
    let report = v.open(
        ROOT,
        "class/hidraw/hidraw0/device/report_descriptor",
        O_CLOEXEC,
    ) as u64;
    assert_eq!(v.on(Op::Read, report, 0, 0, 4096).1, REPORT);
    // The character device alias names the same node.
    assert_eq!(
        v.stat_at(ROOT, "dev/char/240:0", 0).1,
        v.stat_at(ROOT, "class/hidraw/hidraw0", 0).1
    );
    assert_eq!(
        mode(&v.stat_at(ROOT, "dev/char/240:0", AT_SYMLINK_NOFOLLOW).1),
        0o120777
    );
    assert_eq!(v.stat_at(ROOT, "dev/char/240:0", 0x4000).0, -EINVAL as i64);
}

/// The whole view of a granted subject with an authenticator attached, as a
/// libudev-style walk reaches it through the mount: every name below `/sys`
/// in listing order, with each link's target and each attribute's bytes.
/// The expected rows are the legacy Kernel tree (`hid_sysfs_tree.rs` at
/// 1942b3e39) for the same device facts.
#[test]
fn a_granted_walk_reaches_the_legacy_tree_in_listing_order() {
    fn walk(v: &mut View, handle: u64, path: &str, seen: &mut Vec<(String, u8, Vec<u8>)>) {
        for (name, kind) in v.names(handle).into_iter().skip(2) {
            let child = format!("{path}/{name}");
            match kind {
                4 => {
                    let fd = v.open(handle, &name, O_DIRECTORY);
                    assert!(fd > 0, "{child}: {fd}");
                    seen.push((child.clone(), kind, Vec::new()));
                    walk(v, fd as u64, &child, seen);
                }
                10 => {
                    let fd = v.open(handle, &name, O_PATH | O_NOFOLLOW);
                    assert!(fd > 0, "{child}: {fd}");
                    let (n, target) = v.on(Op::Readlink, fd as u64, 0, 0, 4096);
                    assert_eq!(n, target.len() as i64, "{child}");
                    seen.push((child, kind, target));
                }
                _ => {
                    let fd = v.open(handle, &name, O_CLOEXEC);
                    assert!(fd > 0, "{child}: {fd}");
                    let (n, bytes) = v.on(Op::Read, fd as u64, 0, 0, 4096);
                    assert_eq!(n, bytes.len() as i64, "{child}");
                    seen.push((child, kind, bytes));
                }
            }
        }
    }
    let mut v = View::new(Ok(facts(31)));
    let sys = v.open(ROOT, ".", O_DIRECTORY) as u64;
    let mut seen = Vec::new();
    walk(&mut v, sys, "/sys", &mut seen);

    let usb = "/sys/devices/virtual/dawn-fido/port7";
    let iface = format!("{usb}/port7-interface2");
    let hid = format!("{iface}/0003:1234:CAFE.001F");
    let raw = format!("{hid}/hidraw/hidraw0");
    let dir = |p: &str| (p.to_string(), 4u8, Vec::new());
    let link = |p: &str, t: &str| (p.to_string(), 10u8, t.as_bytes().to_vec());
    let attr = |p: &str, b: &[u8]| (p.to_string(), 8u8, b.to_vec());
    let expected = vec![
        dir("/sys/class"),
        dir("/sys/class/hidraw"),
        link("/sys/class/hidraw/hidraw0", &raw),
        dir("/sys/dev"),
        dir("/sys/dev/char"),
        link("/sys/dev/char/240:0", &raw),
        dir("/sys/devices"),
        dir("/sys/devices/virtual"),
        dir("/sys/devices/virtual/dawn-fido"),
        dir(usb),
        dir(&iface),
        dir(&hid),
        dir(&format!("{hid}/hidraw")),
        dir(&raw),
        link(&format!("{raw}/device"), &hid),
        link(&format!("{raw}/subsystem"), "/sys/class/hidraw"),
        attr(
            &format!("{raw}/uevent"),
            b"MAJOR=240\nMINOR=0\nDEVNAME=hidraw0\n",
        ),
        attr(&format!("{raw}/dev"), b"240:0\n"),
        link(&format!("{hid}/subsystem"), "/sys/bus/hid"),
        attr(&format!("{hid}/uevent"), b"HID_ID=0003:00001234:0000CAFE\n"),
        attr(&format!("{hid}/report_descriptor"), &REPORT),
        link(&format!("{iface}/subsystem"), "/sys/bus/usb"),
        attr(&format!("{iface}/uevent"), b"DEVTYPE=usb_interface\n"),
        attr(&format!("{iface}/bInterfaceNumber"), b"02\n"),
        link(&format!("{usb}/subsystem"), "/sys/bus/usb"),
        attr(&format!("{usb}/uevent"), b"DEVTYPE=usb_device\n"),
        attr(&format!("{usb}/idVendor"), b"1234\n"),
        attr(&format!("{usb}/idProduct"), b"cafe\n"),
        dir("/sys/bus"),
        dir("/sys/bus/hid"),
        dir("/sys/bus/hid/devices"),
        link("/sys/bus/hid/devices/0003:1234:CAFE.001F", &hid),
        dir("/sys/bus/usb"),
        dir("/sys/bus/usb/devices"),
        link("/sys/bus/usb/devices/port7", usb),
        link("/sys/bus/usb/devices/port7-interface2", &iface),
    ];
    assert_eq!(seen, expected);
}

#[test]
fn opens_access_and_changes_are_refused_as_before() {
    let mut v = View::new(Ok(facts(5)));
    for flags in [1, 2, O_CREAT, O_TRUNC] {
        assert_eq!(v.open(ROOT, "class", flags), -EROFS as i64);
    }
    // Resolution comes first: a missing name is ENOENT even for a write.
    assert_eq!(v.open(ROOT, "nope", 1), -ENOENT as i64);
    assert_eq!(v.open(ROOT, "class", 0o20000000), -EINVAL as i64);
    assert_eq!(
        v.open(ROOT, "class/hidraw/hidraw0/uevent", O_DIRECTORY),
        -ENOTDIR as i64
    );
    let access = |v: &mut View, name: &str, mode: u32, at: u64| {
        let h = WorkspaceRequestHeader {
            directory: ROOT,
            flags: mode,
            offset: at,
            ..header(Op::Access)
        };
        v.call(h, name.as_bytes(), 0).0
    };
    assert_eq!(access(&mut v, "class", 4 | 1, 0), 0);
    assert_eq!(access(&mut v, "class", 2, 0), -EACCES as i64);
    let attr = "class/hidraw/hidraw0/uevent";
    assert_eq!(access(&mut v, attr, 4, 0), 0);
    assert_eq!(access(&mut v, attr, 1, 0), -EACCES as i64);
    assert_eq!(access(&mut v, attr, 8, 0), -EINVAL as i64);
    assert_eq!(access(&mut v, attr, 4, 0x8000), -EINVAL as i64);
    // AT_SYMLINK_NOFOLLOW checks the link itself, which is no directory.
    assert_eq!(access(&mut v, "class/hidraw/hidraw0", 1, 0), 0);
    assert_eq!(
        access(&mut v, "class/hidraw/hidraw0", 1, 0x100),
        -EACCES as i64
    );
    let fd = v.open(ROOT, "class", O_PATH) as u64;
    assert_eq!(v.on(Op::AccessDescription, fd, 1, 0x1000, 0).0, 0);
    assert_eq!(
        v.on(Op::AccessDescription, fd, 2, 0x1000, 0).0,
        -EACCES as i64
    );
    // Changes through the route fail as the Kernel's read-only answer did,
    // without asking for the facts.
    let mut never = SysfsMount::new();
    for (op, name) in [
        (Op::Mkdir, "x"),
        (Op::Unlink, "class"),
        (Op::ChmodAt, "class"),
        (Op::Mkfifo, "p"),
    ] {
        let h = WorkspaceRequestHeader {
            directory: ROOT,
            first_len: 1,
            ..header(op)
        };
        let first = &name.as_bytes()[..1];
        let request = h.parse(first).unwrap();
        assert_eq!(
            never.dispatch(request, || panic!("facts asked"), &mut []),
            Err(-EROFS)
        );
    }
    let h = WorkspaceRequestHeader {
        directory: ROOT,
        first_len: 1,
        ..header(Op::Chdir)
    };
    assert_eq!(
        never.dispatch(h.parse(b"c").unwrap(), || panic!("facts asked"), &mut []),
        Err(-EACCES)
    );
    assert_eq!(v.on(Op::Truncate, fd, 0, 0, 0).0, -EACCES as i64);
    assert_eq!(v.on(Op::Sync, fd, 0, 0, 0).0, -EACCES as i64);
    // No description is open for writing: write, writev, pwrite and pwritev
    // fail as Linux fails them (EBADF), as the legacy view did.
    let attr_fd = v.open(ROOT, attr, O_CLOEXEC) as u64;
    for (handle, flags) in [(fd, 0), (attr_fd, 0), (attr_fd, 1)] {
        assert_eq!(v.on(Op::Write, handle, flags, 0, 0).0, -EBADF as i64);
    }
    // sysfs has no mapping of an attribute or directory (Linux kernfs:
    // ENODEV); an O_PATH descriptor is not one mmap accepts (EBADF).
    let dir_fd = v.open(ROOT, "class", O_DIRECTORY) as u64;
    for (handle, errno) in [(attr_fd, ENODEV), (dir_fd, ENODEV), (fd, EBADF)] {
        assert_eq!(
            v.on(Op::MapReadSnapshot, handle, 0, 0, 4096).0,
            -errno as i64
        );
    }
}

#[test]
fn a_replug_stales_device_descriptions_and_a_lost_grant_refuses_every_view() {
    let mut v = View::new(Ok(facts(10)));
    let class = v.open(ROOT, "class/hidraw", O_DIRECTORY) as u64;
    let usb = v.open(ROOT, "bus/usb/devices/port7", O_DIRECTORY) as u64;
    v.facts = Ok(facts(11));
    assert_eq!(v.on(Op::Stat, usb, 0, 0, 128).0, -ESTALE as i64);
    assert_eq!(v.stat_at(usb, "uevent", 0).0, -ESTALE as i64);
    assert_eq!(v.on(Op::Stat, class, 0, 0, 128).0, 128);
    v.facts = Ok(SubjectFacts::NO_DEVICE);
    assert_eq!(v.on(Op::List, usb, 0, 0, 4096).0, -ESTALE as i64);
    v.facts = Err(-EACCES);
    assert_eq!(v.stat_at(ROOT, ".", 0).0, -EACCES as i64);
    assert_eq!(v.on(Op::Stat, class, 0, 0, 128).0, -EACCES as i64);
    assert_eq!(v.open(ROOT, "class", 0), -EACCES as i64);
    // Closing still succeeds, and the Kernel's retirement releases the token.
    let close = WorkspaceRequestHeader {
        handle: class,
        flags: SYNC_ON_CLOSE,
        ..header(Op::Sync)
    };
    assert_eq!(v.call(close, b"", 0).0, 0);
    assert_eq!(v.mount.release(class), Ok(()));
    assert_eq!(v.mount.release(class), Err(-EBADF));
    // A new workspace generation forgets the old descriptions.
    v.facts = Ok(facts(11));
    let other = WorkspaceRequestHeader {
        handle: usb,
        workspace: WorkspaceIdentity {
            generation: 10,
            ..IDENTITY
        },
        ..header(Op::Stat)
    };
    assert_eq!(v.call(other, b"", 128).0, -EBADF as i64);
}

#[test]
fn a_directory_listing_resumes_by_entry_and_refuses_a_buffer_too_small() {
    let mut v = View::new(Ok(SubjectFacts::NO_DEVICE));
    let sys = v.open(ROOT, ".", O_DIRECTORY) as u64;
    assert_eq!(v.on(Op::List, sys, 0, 0, 23).0, -EINVAL as i64);
    let (n, first) = v.on(Op::List, sys, 0, 0, 48);
    assert_eq!((n, &first[8..16]), (48, &1i64.to_le_bytes()[..]));
    assert_eq!(v.on(Op::List, sys, 0, 0, 31).0, -EINVAL as i64);
    let (_, second) = v.on(Op::List, sys, 0, 0, 32);
    assert_eq!(&second[8..16], &3i64.to_le_bytes());
    assert_eq!(&second[19..25], b"class\0");
    assert_eq!(v.on(Op::Seek, sys, 0, 0, 0).0, 0);
    assert_eq!(v.names(sys).len(), 6);
}
