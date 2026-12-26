use super::*;

#[test]
fn store_refuses_wrong_profiles_arches_and_unsigned_system_packages() {
    let fx = Fixture::new();
    let hello = fx.pack_hello("1.0", b"a");
    let server = fx.pack_server(KeyChoice::Dev, "displayos.kpkg").unwrap();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], std::slice::from_ref(&hello)).unwrap();
    let store = Store::open(&root).unwrap();
    assert_eq!(
        code(store.commit(Profile::User, std::slice::from_ref(&server), &[])),
        "PKG_GENERATION_PROFILE_KIND"
    );
    store
        .commit(Profile::System, std::slice::from_ref(&server), &[])
        .unwrap();

    let x86 = fx.path("store-x86");
    assert_eq!(
        code(Store::init(
            &x86,
            Arch::X86_64,
            &[],
            std::slice::from_ref(&hello)
        )),
        "PKG_TOOL_ARCH_MISMATCH"
    );
    let stripped = fx.path("stripped.kpkg");
    copy_dir(&server, &stripped);
    fs::remove_file(stripped.join(SIGNATURE_FILE)).unwrap();
    assert_eq!(
        code(pack::read_package(&stripped, TRUSTED_KEYS)),
        "PKG_SIGNATURE_MISSING"
    );
    let forged = fx.path("forged.kpkg");
    copy_dir(&server, &forged);
    let sig_path = forged.join(SIGNATURE_FILE);
    let text = fs::read_to_string(&sig_path).unwrap();
    let (head, tail) = text.split_once("signature = \"").unwrap();
    let flipped = if tail.starts_with('0') { "1" } else { "0" };
    fs::set_permissions(&sig_path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(
        &sig_path,
        format!("{head}signature = \"{flipped}{}", &tail[1..]),
    )
    .unwrap();
    assert_eq!(
        code(pack::read_package(&forged, TRUSTED_KEYS)),
        "PKG_SIGNATURE_INVALID"
    );
    let held = store.lock().unwrap();
    assert_eq!(
        code(store.rollback(Profile::System)),
        "PKG_TOOL_STORE_LOCKED"
    );
    drop(held);
    store.rollback(Profile::System).unwrap();
}

#[test]
fn verify_finds_each_kind_of_damage() {
    let fx = Fixture::new();
    let hello = fx.pack_hello("1.0", b"d");
    let server = fx.pack_server(KeyChoice::Dev, "displayos.kpkg").unwrap();
    let fresh = |name: &str| {
        let root = fx.path(name);
        Store::init(
            &root,
            Arch::Aarch64,
            std::slice::from_ref(&server),
            std::slice::from_ref(&hello),
        )
        .unwrap();
        let store = Store::open(&root).unwrap();
        store.verify().unwrap();
        (root, store)
    };
    let doc_object = |root: &Path| {
        root.join("objects")
            .join(Sha256Digest::of(b"hello\n").to_store_name())
    };

    // 中身のファイルを書き換える。
    let (root, store) = fresh("s1");
    make_writable(&doc_object(&root));
    fs::write(doc_object(&root), b"HELLO\n").unwrap();
    assert_eq!(code(store.verify()), "PKG_DIGEST_MISMATCH");

    // 中身のファイルを消す。
    let (root, store) = fresh("s1b");
    fs::remove_file(doc_object(&root)).unwrap();
    assert_eq!(code(store.verify()), "PKG_TOOL_OBJECT_MISSING");

    // 説明書きを書き換える。
    let (root, store) = fresh("s2");
    let base = root.join("packages");
    let first = fs::read_dir(&base).unwrap().next().unwrap().unwrap().path();
    let manifest_path = first.join(MANIFEST_FILE);
    make_writable(&manifest_path);
    let mut bytes = fs::read(&manifest_path).unwrap();
    bytes.extend_from_slice(b"\n");
    fs::write(&manifest_path, bytes).unwrap();
    assert_eq!(code(store.verify()), "PKG_DIGEST_MISMATCH");

    // server の署名を消す。
    let (root, store) = fresh("s3");
    for item in fs::read_dir(root.join("packages")).unwrap() {
        let dir = item.unwrap().path();
        let text = fs::read_to_string(dir.join(MANIFEST_FILE)).unwrap();
        if text.contains("kind = \"server\"") {
            fs::remove_file(dir.join(SIGNATURE_FILE)).unwrap();
        }
    }
    assert_eq!(code(store.verify()), "PKG_SIGNATURE_MISSING");

    // 今の世代を指す記録が、無い世代を指す。
    let (root, store) = fresh("s4");
    let pointer = kagiroi_pkg_format::GenerationPointer {
        profile: Profile::User,
        number: 7,
        id: Sha256Digest::of(b"none"),
    };
    fs::write(root.join("profiles/user/current"), pointer.to_canonical()).unwrap();
    assert_eq!(code(store.verify()), "PKG_TOOL_UNKNOWN_GENERATION");

    // 番号の逆行した世代の記録を置く。
    let (root, store) = fresh("s5");
    let (current, id) = store.current(Profile::User).unwrap();
    let forged = current.to_canonical().replace(
        "number = 1\n",
        &format!("number = 2\nprevious = 5\nprevious_id = \"{id}\"\n"),
    );
    fs::write(root.join("profiles/user/generations/2.toml"), forged).unwrap();
    assert_eq!(code(store.verify()), "PKG_GENERATION_ORDER");

    // 前の世代への参照が、置き場に無い世代を指す。
    let (root, store) = fresh("s6");
    let forged = current.to_canonical().replace(
        "number = 1\n",
        &format!("number = 3\nprevious = 2\nprevious_id = \"{id}\"\n"),
    );
    fs::write(root.join("profiles/user/generations/3.toml"), forged).unwrap();
    assert_eq!(code(store.verify()), "PKG_GENERATION_CHAIN");

    // 置き場に知らないものがある。
    let (root, store) = fresh("s7");
    fs::write(root.join("notes.txt"), b"x").unwrap();
    assert_eq!(code(store.verify()), "PKG_TOOL_STORE_LAYOUT");
}
