//! Stage B7-2: the FIDO `/sys` view moved from the Kernel (`hid_sysfs.rs`,
//! `hid_sysfs_tree.rs`) to LinuxCompat's read-only mount
//! (`libraryOS/linux_compat/src/server/fido_sysfs.rs`, whose tests hold the
//! tree and the answers). The Kernel keeps the grant, the device and the
//! route selection. These checks pin what stays and that the view is gone.
#[test]
fn only_a_granted_subject_reaches_the_route_or_holds_the_root_descriptor() {
    use abi::boot_view::O_PATH;
    use abi::linux_entry::{RootHandle, path_root_flags, root_handle};
    assert!(root_handle(56, 1, 2, 0).is_none());
    assert!(matches!(
        root_handle(56, 1, 2, u64::from(O_PATH)),
        Some(RootHandle::Open {
            name: 2,
            flags: O_PATH
        })
    ));
    assert!(matches!(
        root_handle(80, 4, 7, 0),
        Some(RootHandle::Inspect { fd: 4, output: 7 })
    ));
    assert!(!path_root_flags(O_PATH | 1) && path_root_flags(O_PATH));
    assert_eq!(
        abi::linux_entry::descriptor_form(25),
        abi::linux_entry::DescriptorForm::Other
    );
}
