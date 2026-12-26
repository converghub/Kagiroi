#[path = "../src/cap/user_id_map.rs"]
mod map;
use abi::linux_credentials::MapWrite;
use map::{Caps, File, Mapping, Maps, WriteError};

fn read(maps: Maps, file: File) -> String {
    let mut text = String::new();
    maps.snapshot(file).render(&mut text).unwrap();
    text
}

fn mapping(inside: u32, parent: u32) -> Option<MapWrite> {
    Some(MapWrite::Map(Mapping { inside, parent }))
}

#[test]
fn maps_commit_once_and_only_delegate_the_creator() {
    let mut m = Maps::new(1500, 1200, true, false);
    let c = Caps::child();
    assert_eq!(read(m, File::Uid), "");
    assert_eq!(
        m.write(File::Uid, mapping(0, 0), c),
        Err(WriteError::Denied)
    );
    assert_eq!(m.write(File::Uid, mapping(0, 1500), c), Ok(()));
    assert_eq!(
        m.write(File::Uid, mapping(0, 1500), c),
        Err(WriteError::Denied)
    );
    assert_eq!(
        m.write(File::Gid, mapping(0, 1200), c),
        Err(WriteError::Denied)
    );
    assert_eq!(
        m.write(File::Setgroups, Some(MapWrite::Groups(false)), c),
        Ok(())
    );
    assert_eq!(
        m.write(File::Setgroups, Some(MapWrite::Groups(true)), c),
        Err(WriteError::Denied)
    );
    assert_eq!(m.write(File::Gid, mapping(0, 1200), c), Ok(()));
    assert_eq!(
        read(m, File::Gid).split_whitespace().collect::<Vec<_>>(),
        ["0", "1200", "1"]
    );
}
#[test]
fn invalid_maps_and_dropped_capabilities_have_no_effect() {
    let mut m = Maps::new(1000, 1000, true, false);
    let mut caps = Caps::child();
    for invalid in [
        "1 1000 0",
        "1 1000 2",
        "0 1000 1\n1 0 1\n",
        "1 4294967295 1",
        "-1 1000 1",
        "1 1000 1\0",
        "+1 1000 1",
        "1 1000 1 extra",
    ] {
        assert!(Mapping::parse(invalid.as_bytes()).is_none());
    }
    assert!(caps.reduce(Caps::default()));
    assert!(!caps.reduce(Caps::child()));
    assert_eq!(
        m.write(File::Uid, mapping(1000, 1000), caps),
        Err(WriteError::Denied)
    );
    assert!(m.mapping(File::Uid).is_none());
    assert_eq!(File::at_self(b"/proc/other/uid_map"), None);
    assert_ne!(map::OVERFLOW_ID, 0);
}

#[test]
fn nesting_cannot_map_parent_root_without_parent_setfcap_at_creation() {
    let caps = Caps::child();
    let mut denied = Maps::new(0, 0, false, false);
    assert_eq!(
        denied.write(File::Uid, mapping(42, 0), caps),
        Err(WriteError::Denied)
    );
    let mut allowed = Maps::new(0, 0, false, true);
    assert_eq!(allowed.write(File::Uid, mapping(42, 0), caps), Ok(()));
    assert_eq!(allowed.write(File::Gid, mapping(42, 0), caps), Ok(()));
    assert_eq!(
        allowed.write(File::Setgroups, Some(MapWrite::Groups(false)), caps),
        Err(WriteError::Denied)
    );
}

#[test]
fn wrong_map_object_or_invalid_update_leaves_state_unchanged() {
    let mut maps = Maps::new(1000, 1200, true, false);
    let caps = Caps::child();
    assert_eq!(
        maps.write(File::Uid, Some(MapWrite::Groups(false)), caps),
        Err(WriteError::Invalid),
    );
    assert_eq!(
        maps.write(File::Setgroups, mapping(0, 0), caps),
        Err(WriteError::Invalid),
    );
    assert_eq!(maps.write(File::Uid, None, caps), Err(WriteError::Invalid));
    assert!(maps.mapping(File::Uid).is_none());
    assert!(maps.groups_allowed);
}
