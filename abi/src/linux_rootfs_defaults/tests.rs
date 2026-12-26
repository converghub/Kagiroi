use crate::linux_rootfs_defaults::{DEFAULTS, RootfsDefault};
use std::fmt::Write;
use std::string::String;

#[test]
fn generated_defaults_match_linuxcompat_catalogue_exactly() {
    let mut rendered = String::new();
    for entry in DEFAULTS {
        let (kind, path, mode, text) = match *entry {
            RootfsDefault::Directory(path, mode) => ("directory", path, mode, ""),
            RootfsDefault::Symlink(path, target) => ("symlink", path, 0o777, target),
            RootfsDefault::File(path, mode, text) => ("file", path, mode, text),
        };
        writeln!(rendered, "{kind}\t{mode:04o}\t{path}\t{text:?}").unwrap();
    }
    let mut source = String::new();
    for line in include_str!("../../../libraryOS/linux_compat/rootfs_defaults.tsv").lines() {
        if !line.is_empty() && !line.starts_with('#') {
            writeln!(source, "{line}").unwrap();
        }
    }
    assert_eq!(rendered, source);
}
