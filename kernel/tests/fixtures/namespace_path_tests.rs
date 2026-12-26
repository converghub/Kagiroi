use super::{
    boot_files::{FsNode, FsNodeData, FsNodeKind},
    boot_names::{
        linux_compat_ephemeral_private_leaf_path_identity_conflicts_with_fs_v1,
        linux_compat_path_identity_with_fs_v1,
    },
    boot_namespace::BootNamespace as KernelFs,
};
use alloc::string::{String, ToString};

#[test]
fn private_path_identity_distinguishes_exact_leaf_from_resolved_alias() {
    let mut fs = KernelFs::default();
    fs.ensure_root();
    fs.nodes.insert(
        "/private".to_string(),
        FsNode {
            kind: FsNodeKind::Dir,
            data: FsNodeData::Inline(Vec::new()),
            mode: 0o700,
        },
    );
    fs.nodes.insert(
        "/alias".to_string(),
        FsNode {
            kind: FsNodeKind::Symlink,
            data: FsNodeData::Inline(b"/private/leaf".to_vec()),
            mode: 0o777,
        },
    );
    fs.private_names
        .reserve("/private/leaf", 7, &[String::from("/private")])
        .unwrap();

    let exact =
        linux_compat_path_identity_with_fs_v1(&fs, "/", "/private/leaf").expect("exact identity");
    assert!(exact.is_exact_private_leaf("/private/leaf"));
    assert!(linux_compat_ephemeral_private_leaf_path_identity_conflicts_with_fs_v1(&fs, &exact));

    let alias = linux_compat_path_identity_with_fs_v1(&fs, "/", "/alias").expect("alias identity");
    assert_eq!(
        alias.namespace_identities(),
        ["/alias", "/alias", "/private/leaf"]
    );
    assert!(!alias.is_exact_private_leaf("/private/leaf"));
    assert!(linux_compat_ephemeral_private_leaf_path_identity_conflicts_with_fs_v1(&fs, &alias));
}
