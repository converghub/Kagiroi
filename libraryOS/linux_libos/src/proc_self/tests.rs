use super::*;

const TIDS: [u32; 3] = [40, 41, 47];

fn ids() -> Ids<'static> {
    Ids {
        leader: 40,
        caller: 47,
        tids: &TIDS,
    }
}

fn at(raw: &[u8], follow: bool) -> Lookup {
    resolve(Node::Root, under_proc(raw).unwrap(), ids(), follow)
}

fn text(f: impl FnOnce(&mut Writer<'_>) -> Option<()>) -> String {
    let mut buf = [0u8; 512];
    let mut w = Writer::new(&mut buf);
    f(&mut w).unwrap();
    let len = w.len;
    String::from_utf8(buf[..len].to_vec()).unwrap()
}

#[test]
fn read_only_reopen_keeps_the_original_descriptor_link_spelling_and_mode() {
    let canonical = b"/proc/self/fd/9";
    assert_eq!(at(canonical, true), Lookup::Found(Node::FdLink(9, None)));
    for flags in [0, wire::O_LARGEFILE] {
        assert_eq!(memory_reopen_mark(canonical, false, 9, flags), Some(false));
        assert_eq!(
            memory_reopen_mark(canonical, false, 9, flags | wire::O_CLOEXEC),
            Some(true)
        );
    }
    for flags in [
        1,
        2,
        3,
        wire::O_NOFOLLOW,
        wire::O_NONBLOCK,
        wire::O_DIRECTORY,
        0o1000,
    ] {
        assert_eq!(memory_reopen_mark(canonical, false, 9, flags), None);
    }
    for alias in [
        &b"/proc/40/fd/9"[..],
        b"/proc/thread-self/fd/9",
        b"/proc/self/task/47/fd/9",
        b"/proc//self/fd/9",
        b"/proc/self/./fd/9",
        b"/proc/self/fd//9",
        b"/proc/self/fd/09",
        b"/proc/self/fd/+9",
        b"/proc/self/fd/9/",
        b"/proc/self/fd/4294967295",
        b"self/fd/9",
        b"9",
    ] {
        assert_eq!(memory_reopen_mark(alias, false, 9, 0), None);
    }
    assert_eq!(memory_reopen_mark(canonical, false, 8, 0), None);
    assert_eq!(memory_reopen_mark(b"9", true, -1, 0), None);
    let start = Node::Fd(None);
    let Lookup::Found(Node::FdLink(number, _)) = resolve(start, b"./9", ids(), true) else {
        panic!("expected a link relative to our directory");
    };
    assert_eq!(memory_reopen_mark(b"./9", true, number, 0), Some(false));
    assert_eq!(memory_reopen_mark(b"9", true, number, 2), None);
}

#[test]
fn reopened_memory_never_uses_the_parent_cache_or_replaces_a_filtered_call() {
    let image = include_str!("../image/procself.rs");
    let mut path = image.split_once("let deferred_absolute =").unwrap().1;
    for step in [
        "if deferred_absolute ||",
        "if !judged && super::arm::rejudges()",
        "Lookup::Found(Node::FdLink(n, _)) if nr == NR_OPENAT && call.follow_final()",
        "rules::memory_reopen_mark(name, label_len != 0, n, c as u32)",
        "!super::arm::rejudges()",
        "!super::clone::vfork_active()",
        "wire::OP_REOPEN_MEMORY_V1",
        "if ret != -(abi::errno::EOPNOTSUPP as i64)",
        "super::direct::forget(ret as u64)",
        "return Some(ret)",
        "if label_len == 0",
        "Some(svc6(NR_OPENAT, AT_FDCWD",
    ] {
        path = path.split_once(step).unwrap_or_else(|| panic!("{step}")).1;
    }
}

#[test]
fn own_and_other_process_names_resolve_and_the_rest_is_the_kernels() {
    use Lookup::{Errno, Found, Other};
    for (name, follow, want) in [
        (&b"/proc/self"[..], false, Found(Node::SelfLink)),
        (b"/proc/self", true, Found(Node::Process(None))),
        (b"/proc/self/", false, Found(Node::Process(None))),
        (
            b"/proc//self/./cmdline",
            true,
            Found(Node::File(FileKind::Cmdline, None)),
        ),
        (
            b"/proc/40/environ",
            true,
            Found(Node::File(FileKind::Environ, None)),
        ),
        (b"/proc/thread-self", true, Found(Node::Process(Some(47)))),
        (b"/proc/thread-self", false, Found(Node::ThreadSelfLink)),
        (
            b"/proc/thread-self/maps",
            true,
            Found(Node::File(FileKind::Maps, Some(47))),
        ),
        (b"/proc/self/task", true, Found(Node::Task)),
        (b"/proc/self/task/41", true, Found(Node::Process(Some(41)))),
        (
            b"/proc/self/task/41/fd/3",
            false,
            Found(Node::FdLink(3, Some(41))),
        ),
        (b"/proc/self/task/41/task", true, Other),
        (b"/proc/self/task/42", true, Errno(ENOENT)),
        (b"/proc/self/task/041", true, Errno(ENOENT)),
        (b"/proc/self/fd", true, Found(Node::Fd(None))),
        (b"/proc/self/fd/0", false, Found(Node::FdLink(0, None))),
        (b"/proc/self/fd/00", false, Errno(ENOENT)),
        (b"/proc/self/fd/2147483648", false, Errno(ENOENT)),
        (
            b"/proc/self/fdinfo/7",
            true,
            Found(Node::FdinfoFile(7, None)),
        ),
        (b"/proc/self/exe", false, Found(Node::Exe(None))),
        (b"/proc/self/exe", true, Found(Node::Exe(None))),
        (
            b"/proc/self/auxv",
            true,
            Found(Node::File(FileKind::Auxv, None)),
        ),
        (b"/proc/self/cmdline/", true, Errno(ENOTDIR)),
        (b"/proc/self/cmdline/x", true, Errno(ENOTDIR)),
        (b"/proc/self/exe/", true, Other),
        (b"/proc/self/fd/3/x", true, Other),
        (
            b"/proc/self/status",
            true,
            Found(Node::File(FileKind::Status, None)),
        ),
        (
            b"/proc/self/task/41/status",
            true,
            Found(Node::File(FileKind::Status, Some(41))),
        ),
        (b"/proc/self/ns/user", true, Other),
        (b"/proc/self/uid_map", true, Other),
        (b"/proc/self/..", true, Other),
        (b"/proc/self/../40", true, Other),
        // Another id: another process (or one of the own threads), seen
        // or not as the Kernel says at the answer.
        (
            b"/proc/41/cmdline",
            true,
            Found(Node::PeerFile(FileKind::Cmdline, 41)),
        ),
        (
            b"/proc/1/environ",
            true,
            Found(Node::PeerFile(FileKind::Environ, 1)),
        ),
        (b"/proc/1/status/", true, Errno(ENOTDIR)),
        (b"/proc/1/", true, Found(Node::Peer(1))),
        (b"/proc/1/exe", false, Found(Node::PeerExe(1))),
        (b"/proc/1/exe/x", true, Other),
        (b"/proc/1/maps", true, Errno(ENOENT)),
        (b"/proc/1/task", true, Errno(ENOENT)),
        (b"/proc/1/..", true, Other),
        (b"/proc/01", true, Other),
        (b"/proc", true, Found(Node::Root)),
        (b"/proc/", true, Found(Node::Root)),
        (b"/proc/.", true, Found(Node::Root)),
        (b"/proc/meminfo", true, Other),
    ] {
        assert_eq!(at(name, follow), want, "{}", String::from_utf8_lossy(name));
    }
    assert_eq!(under_proc(b"/process/self"), None);
    assert_eq!(under_proc(b"/proc"), Some(&b""[..]));
    assert!(may_be_own(b"/self/x") && may_be_own(b"/thread-self") && may_be_own(b"//40/"));
    assert!(may_be_own(b"") && may_be_own(b"/") && may_be_own(b"/1/status"));
    assert!(!may_be_own(b"/meminfo") && !may_be_own(b"/sys/kernel") && !may_be_own(b"/./1"));
}

#[test]
fn canonical_names_labels_and_the_kernels_spelling_round_trip() {
    for (node, want) in [
        (Node::Process(None), "/proc/40"),
        (Node::Process(Some(41)), "/proc/40/task/41"),
        (Node::Task, "/proc/40/task"),
        (Node::Fd(None), "/proc/40/fd"),
        (Node::Fdinfo(Some(47)), "/proc/40/task/47/fdinfo"),
        (Node::FdLink(12, None), "/proc/40/fd/12"),
        (Node::FdinfoFile(3, None), "/proc/40/fdinfo/3"),
        (Node::File(FileKind::Maps, None), "/proc/40/maps"),
        (Node::Exe(Some(41)), "/proc/40/task/41/exe"),
        (Node::SelfLink, "/proc/self"),
        (Node::Root, "/proc"),
        (Node::Peer(7), "/proc/7"),
        (Node::PeerFile(FileKind::Status, 7), "/proc/7/status"),
        (Node::PeerExe(7), "/proc/7/exe"),
    ] {
        let path = text(|w| path_of(node, ids(), w));
        assert_eq!(path, want);
        if node.is_dir() {
            assert_eq!(from_label(path.as_bytes(), ids()), Some(node));
        }
    }
    assert_eq!(from_label(b"/proc/40/maps", ids()), None);
    assert_eq!(from_label(b"/proc/41", ids()), Some(Node::Peer(41)));
    assert_eq!(from_label(b"/proc/41/status", ids()), None);
    assert_eq!(from_label(b"/sys/40", ids()), None);
    assert_eq!(
        text(|w| kernel_name(b"/proc/40", b"status", ids(), w)),
        "/proc/self/status"
    );
    assert_eq!(
        text(|w| kernel_name(b"/proc/40/task/41", b"ns/user", ids(), w)),
        "/proc/self/task/41/ns/user"
    );
    assert_eq!(
        text(|w| kernel_name(b"/proc/400", b"x", ids(), w)),
        "/proc/400/x"
    );
}

#[test]
fn stat_mode_links_and_access_follow_linux() {
    assert_eq!(mode_of(Node::Process(None), 0), S_IFDIR | 0o555);
    assert_eq!(mode_of(Node::Fd(None), 0), S_IFDIR | 0o500);
    assert_eq!(mode_of(Node::FdLink(3, None), 0), S_IFLNK | 0o500);
    assert_eq!(mode_of(Node::FdLink(3, None), 1), S_IFLNK | 0o300);
    assert_eq!(
        mode_of(Node::FdLink(3, None), 2 | 0o2000000),
        S_IFLNK | 0o700
    );
    assert_eq!(
        mode_of(Node::File(FileKind::Environ, None), 0),
        S_IFREG | 0o400
    );
    assert_eq!(
        mode_of(Node::File(FileKind::Cmdline, None), 0),
        S_IFREG | 0o444
    );
    assert_eq!(nlink_of(Node::Task, 1), 3);
    assert_eq!(nlink_of(Node::Process(Some(41)), 3), 2);
    assert_eq!(nlink_of(Node::Exe(None), 3), 1);
    assert_eq!(mode_of(Node::Root, 0), S_IFDIR | 0o555);
    assert_eq!(mode_of(Node::Peer(7), 0), S_IFDIR | 0o555);
    assert_eq!(mode_of(Node::PeerExe(7), 0), S_IFLNK | 0o777);
    assert_eq!(
        mode_of(Node::PeerFile(FileKind::Environ, 7), 0),
        S_IFREG | 0o400
    );
    assert_eq!(
        mode_of(Node::File(FileKind::Status, None), 0),
        S_IFREG | 0o444
    );
    let st = stat_bytes(S_IFDIR | 0o555, 3, 0, 99);
    assert_eq!(u64::from_le_bytes(st[8..16].try_into().unwrap()), 99);
    assert_eq!(
        u32::from_le_bytes(st[16..20].try_into().unwrap()),
        S_IFDIR | 0o555
    );
    assert_eq!(u32::from_le_bytes(st[20..24].try_into().unwrap()), 3);
    assert_eq!(access_of(S_IFREG | 0o444, 4), 0);
    assert_eq!(access_of(S_IFREG | 0o444, 2), -13);
    assert_eq!(access_of(S_IFREG | 0o444, 1), -13);
    assert_eq!(access_of(S_IFDIR | 0o555, 5), 0);
    assert_eq!(access_of(S_IFREG | 0o400, 0), 0);
}

#[test]
fn directory_entries_list_our_names_and_numbers() {
    let mut out = [0u8; 256];
    let len = process_entries(None, &mut out).unwrap();
    let names: Vec<_> = wire::decode_entries(&out[..len])
        .unwrap()
        .map(|(_, n)| String::from_utf8(n.to_vec()).unwrap())
        .collect();
    assert_eq!(
        names,
        [
            ".", "..", "auxv", "cmdline", "environ", "exe", "fd", "fdinfo", "maps", "status",
            "task"
        ]
    );
    let len = process_entries(Some(41), &mut out).unwrap();
    assert!(
        !wire::decode_entries(&out[..len])
            .unwrap()
            .any(|(_, n)| n == b"task")
    );
    let at = dot_entries(&mut out).unwrap();
    let at = number_entry(&mut out, at, wire::DT_LNK, 0).unwrap();
    let at = number_entry(&mut out, at, wire::DT_LNK, 1023).unwrap();
    let listed: Vec<_> = wire::decode_entries(&out[..at]).unwrap().collect();
    assert_eq!(
        listed,
        [
            (wire::DT_DIR, &b"."[..]),
            (wire::DT_DIR, b".."),
            (wire::DT_LNK, b"0"),
            (wire::DT_LNK, b"1023")
        ]
    );
    assert_eq!(number_entry(&mut out[..4], 0, wire::DT_LNK, 12345), None);
}

#[test]
fn file_bytes_match_the_kernels_former_procfs_and_linux() {
    let region = wire::RegionRecordV1 {
        start: 0x3_3200_0000,
        end: 0x3_3200_4000,
        prot: 5,
        flags: 0,
        offset: 0x1000,
    };
    // The Kernel's former `open_current_proc_maps` line.
    assert_eq!(
        text(|w| maps_line(&region, w)),
        "332000000-332004000 r-xp 00001000 00:00 0\n"
    );
    let shared = wire::RegionRecordV1 {
        prot: 3,
        flags: 1,
        offset: 0,
        ..region
    };
    assert_eq!(
        text(|w| maps_line(&shared, w)),
        "332000000-332004000 rw-s 00000000 00:00 0\n"
    );
    assert_eq!(
        text(|w| fdinfo_text(5, 0o2000002, 77, w)),
        "pos:\t5\nflags:\t02000002\nmnt_id:\t0\nino:\t77\n"
    );
    for (target, want) in [
        (LinkTarget::Name(b"/dev/urandom"), "/dev/urandom"),
        (LinkTarget::Memfd(b"kgos"), "/memfd:kgos (deleted)"),
        (LinkTarget::Inode(b"pipe", 12), "pipe:[12]"),
        (LinkTarget::Anon(b"[eventfd]"), "anon_inode:[eventfd]"),
    ] {
        assert_eq!(text(|w| link_text(target, w)), want);
    }
    assert_eq!(
        class_target(wire::CLASS_PIPE, 3),
        Some(LinkTarget::Inode(b"pipe", 3))
    );
    assert_eq!(class_target(wire::CLASS_FILE, 3), None);
    let mut tiny = [0u8; 4];
    assert_eq!(fdinfo_text(0, 0, 0, &mut Writer::new(&mut tiny)), None);
}

#[test]
fn another_process_is_spelled_from_the_kernels_facts_and_its_declaration() {
    let mut out = [0u8; 64];
    let len = peer_entries(&mut out).unwrap();
    let names: Vec<_> = wire::decode_entries(&out[..len])
        .unwrap()
        .map(|(_, n)| String::from_utf8(n.to_vec()).unwrap())
        .collect();
    assert_eq!(names, [".", "..", "cmdline", "environ", "exe", "status"]);
    assert_eq!(
        command_name(
            b"/opt/dawn/chrome-sandbox-helper",
            b"chrome\0--type=zygote\0"
        ),
        b"chrome-sandbox-"
    );
    assert_eq!(command_name(b"", b"/usr/bin/python3\0-c\0"), b"python3");
    assert_eq!(command_name(b"", b""), b"");
    let mut peer = wire::PeerRecordV1 {
        number: 4121,
        group: 4120,
        parent: 0,
        threads: 2,
        state: 0,
        uid: 1000,
        gid: 1001,
        declaration_len: 0,
    };
    assert_eq!(
        text(|w| status_text(&peer, b"chrome", w)),
        "Name:\tchrome\nState:\tR (running)\nTgid:\t4120\nPid:\t4121\nPPid:\t0\n\
         Uid:\t1000\t1000\t1000\t1000\nGid:\t1001\t1001\t1001\t1001\nThreads:\t2\n"
    );
    peer.state = wire::PEER_STATE_WAITING_V1;
    assert!(text(|w| status_text(&peer, b"x", w)).contains("State:\tS (sleeping)\n"));
}

#[test]
fn strings_are_fed_in_vector_order_whatever_their_layout() {
    // The loader lays argv[0] highest: the vector's order still decides.
    let memory = b"HOME=/\0-v\0a.out\0";
    let base = 0x1000u64;
    let byte = |a: u64| memory[(a - base) as usize];
    let argv = [base + 10, base + 7];
    let mut out = Vec::new();
    let fed = each_string_byte(
        2,
        |i| argv[i],
        byte,
        64,
        |b| {
            out.push(b);
            Some(())
        },
    );
    assert_eq!(fed, Some(9));
    assert_eq!(out, b"a.out\0-v\0");
    // A string is cut at `max` and still ends with a NUL.
    let mut out = Vec::new();
    each_string_byte(
        1,
        |_| base,
        byte,
        3,
        |b| {
            out.push(b);
            Some(())
        },
    );
    assert_eq!(out, b"HOM\0");
    // A full sink stops the copy; a null pointer ends the vector.
    assert_eq!(each_string_byte(2, |i| argv[i], byte, 64, |_| None), None);
    assert_eq!(
        each_string_byte(3, |i| [base + 7, 0, base][i], byte, 64, |_| Some(())),
        Some(3)
    );
}

#[test]
fn a_refused_stat_is_spelled_from_the_class() {
    assert_eq!(class_stat(wire::CLASS_PIPE, 9), Some((0o010600, 0)));
    assert_eq!(class_stat(wire::CLASS_MEMFD, 9), Some((S_IFREG | 0o777, 9)));
    assert_eq!(class_stat(wire::CLASS_FILE, 9), Some((S_IFREG | 0o444, 9)));
    assert_eq!(
        class_stat(wire::CLASS_CONTENT_DIR, 0),
        Some((S_IFDIR | 0o555, 0))
    );
    assert_eq!(class_stat(wire::CLASS_DIR, 0), Some((S_IFDIR | 0o555, 0)));
    assert_eq!(
        class_stat(wire::CLASS_SOCKET, 0).map(|(m, _)| m & 0o170000),
        Some(0o140000)
    );
    assert_eq!(class_stat(wire::CLASS_BELL, 0), Some((0o600, 0)));
    // A workspace file's stat is the workspace service's.
    assert_eq!(class_stat(wire::CLASS_WORKSPACE, 0), None);
    assert_eq!(class_stat(99, 0), None);
}

#[test]
fn an_empty_name_stat_is_the_descriptor_operation() {
    // glibc's fstat: newfstatat(fd, "", st, AT_EMPTY_PATH).
    assert!(descriptor_stat(79, 0, 0x1000));
    assert!(descriptor_stat(79, 0, 0x1000 | 0x100 | 0x800));
    // Without AT_EMPTY_PATH, or with a flag fstat lacks, the call names a path.
    assert!(!descriptor_stat(79, 0, 0));
    assert!(!descriptor_stat(79, 0, 0x1000 | 0x200));
    // statx(fd, "", AT_EMPTY_PATH, STATX_BASIC_STATS, ...).
    assert!(descriptor_stat(291, 0x1000, 0x7ff));
    assert!(!descriptor_stat(291, 0, 0x7ff));
    assert!(!descriptor_stat(291, 0x1000 | 0x6000, 0x7ff));
    assert!(!descriptor_stat(56, 0x1000, 0x1000));
}

#[test]
fn fchdir_changes_to_a_named_directory_and_refuses_what_is_not_one() {
    assert_eq!(
        fchdir_route(wire::CLASS_DIR, b"/tmp/c1/fd-dir"),
        Fchdir::ByName
    );
    // A directory without an absolute held name keeps the Kernel's answer.
    assert_eq!(fchdir_route(wire::CLASS_DIR, b""), Fchdir::Kernel);
    assert_eq!(fchdir_route(wire::CLASS_DIR, b"sub"), Fchdir::Kernel);
    for class in [
        wire::CLASS_FILE,
        wire::CLASS_PIPE,
        wire::CLASS_SOCKET,
        wire::CLASS_MEMFD,
        wire::CLASS_CHAR,
        wire::CLASS_EPOLL,
        wire::CLASS_PIDFD,
        wire::CLASS_INOTIFY,
        wire::CLASS_BELL,
        wire::CLASS_CONTENT_FILE,
    ] {
        assert_eq!(
            fchdir_route(class, b"/tmp/c1/a.txt"),
            Fchdir::NotDir,
            "{class}"
        );
    }
    // The workspace service's names, the libOS's own directories and an
    // unknown class are the Kernel's to answer.
    for class in [
        wire::CLASS_WORKSPACE,
        wire::CLASS_CONTENT_DIR,
        wire::CLASS_OTHER,
        99,
    ] {
        assert_eq!(fchdir_route(class, b"/x"), Fchdir::Kernel, "{class}");
    }
}
