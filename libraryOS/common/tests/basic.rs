extern crate libos_common as common;

use abi::namespace::NamespaceId;
use abi::proof::Digest256;
use common::Error;
use common::fs::{
    FileSystem, NamespaceAclCleanupAttemptV1, NamespaceAclScopeV1, O_CREATE, O_READ, O_TRUNC,
    O_WRITE, PreparedNamespaceAclTransitionAttemptV1, RamFileSystem,
    prepare_namespace_acl_publication_v1,
};
use common::namespace_plan::NamespaceProvisioningPlan;

#[test]
fn ramfs_write_and_read_roundtrip() {
    let fs = RamFileSystem::new();
    let fd = fs
        .open("hello.txt", O_CREATE | O_TRUNC | O_WRITE | O_READ)
        .expect("open create");
    let msg = b"hello kagiroi";
    let wrote = fs.write(fd, msg).expect("write");
    assert_eq!(wrote, msg.len());
    fs.close(fd).expect("close");

    let fd = fs.open("hello.txt", O_READ).expect("open read");
    let mut buf = [0u8; 32];
    let read = fs.read(fd, &mut buf).expect("read");
    assert_eq!(&buf[..read], msg);
    fs.close(fd).expect("close read");
}

#[test]
fn ramfs_list_and_remove() {
    let fs = RamFileSystem::new();
    fs.write_all("alpha", b"a").expect("write alpha");
    fs.write_all("beta", b"bb").expect("write beta");
    let mut list = fs.list();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name.as_str(), "alpha");
    assert_eq!(list[0].size, 1);

    fs.remove("alpha").expect("remove alpha");
    assert!(
        fs.list()
            .iter()
            .all(|record| record.name.as_str() != "alpha")
    );
    assert!(fs.remove("missing").is_err());
}

#[test]
fn namespace_acl_allows_and_blocks_paths() {
    let fs = RamFileSystem::new();
    let ns = NamespaceId::new(0x1010);
    let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
        ns,
        NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
        NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
    );
    plan.allow_fs_path("allowed/file").expect("allow path");
    plan.allow_fs_path("logs/*").expect("allow logs");
    let scope = NamespaceAclScopeV1::dynamic(ns, 0x1010, Digest256::from_bytes([0x10; 32]));
    let prepared = prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare ACL");
    let cleanup = match prepared.publish() {
        PreparedNamespaceAclTransitionAttemptV1::Published(owner) => owner,
        PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
            core::mem::forget(owner);
            panic!("publish ACL retained: {error:?}")
        }
        PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
            core::mem::forget(owner);
            panic!("publish ACL returned wrong transition")
        }
        PreparedNamespaceAclTransitionAttemptV1::Aborted => {
            panic!("publish ACL returned wrong transition")
        }
    };

    // allowed path succeeds
    let fd = fs
        .open_for_namespace("allowed/file", O_CREATE | O_TRUNC | O_WRITE, ns)
        .expect("open allowed");
    let msg = b"payload";
    fs.write(fd, msg).expect("write allowed");
    fs.close(fd).expect("close allowed");

    // forbidden path is blocked before touching storage
    let err = fs.open_for_namespace("secret.txt", O_CREATE | O_TRUNC | O_WRITE, ns);
    assert!(matches!(err, Err(Error::PermissionDenied)));

    // listing by namespace sees the file, root listing does not
    assert!(
        fs.list_for_namespace(ns)
            .iter()
            .any(|rec| rec.name.as_str() == "allowed/file")
    );
    assert!(
        fs.list()
            .iter()
            .all(|rec| rec.name.as_str() != "allowed/file")
    );

    // other namespace cannot access
    let other = NamespaceId::new(0x2020);
    let err = fs.open_for_namespace("allowed/file", O_READ, other);
    assert!(matches!(err, Err(Error::PermissionDenied)));
    assert!(matches!(
        cleanup.reclaim_after_target_teardown_exact(scope),
        NamespaceAclCleanupAttemptV1::Reclaimed(_)
    ));
}

#[test]
fn prepared_namespace_acl_is_deny_closed_until_publish() {
    let fs = RamFileSystem::new();
    let ns = NamespaceId::new(0xA4_2001);
    let mut plan = NamespaceProvisioningPlan::with_namespace_ids(
        ns,
        NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
        NamespaceId::new(abi::namespace::NAMESPACE_ROOT),
    );
    plan.allow_fs_path("apps/codex/*").expect("allow path");
    let scope = NamespaceAclScopeV1::dynamic(ns, 0xA4_2001, Digest256::from_bytes([0xA4; 32]));
    let owner = prepare_namespace_acl_publication_v1(scope, plan.fs_acl()).expect("prepare ACL");

    assert!(matches!(
        fs.open_for_namespace("apps/codex/config.json", O_CREATE | O_WRITE, ns),
        Err(Error::PermissionDenied)
    ));

    let cleanup = match owner.publish() {
        PreparedNamespaceAclTransitionAttemptV1::Published(owner) => owner,
        PreparedNamespaceAclTransitionAttemptV1::Retained { owner, error } => {
            core::mem::forget(owner);
            panic!("publish exact ACL retained: {error:?}")
        }
        PreparedNamespaceAclTransitionAttemptV1::Quarantined(owner) => {
            core::mem::forget(owner);
            panic!("publish exact ACL returned wrong transition")
        }
        PreparedNamespaceAclTransitionAttemptV1::Aborted => {
            panic!("publish exact ACL returned wrong transition")
        }
    };
    let fd = fs
        .open_for_namespace("apps/codex/config.json", O_CREATE | O_WRITE, ns)
        .expect("published ACL allows exact rule");
    fs.close(fd).expect("close published ACL file");
    assert!(matches!(
        cleanup.reclaim_after_target_teardown_exact(scope),
        NamespaceAclCleanupAttemptV1::Reclaimed(_)
    ));
}
