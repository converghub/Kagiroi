//! 道具の試験。小さな ELF と KEX の先頭だけを持つファイル、手で組んだ tar と `.deb` で、
//! 作る → 置き場に入れる → 確かめる → 世代を進める → 戻す、`fhs` の重ね合わせと根の書き出し、
//! 壊れた入力・壊れた置き場を断ることを確かめる。
use crate::dev_key::KeyChoice;
use crate::error::error_code;
use crate::objects::{Objects, hash_file};
use crate::pack::{self, Input, MANIFEST_FILE, SIGNATURE_FILE};
use crate::root::export_root;
use crate::store::{Store, TRUSTED_KEYS};
use kagiroi_pkg_format::{Arch, Layout, Profile, Sha256Digest, TreeEntryKind};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

// 共通の試験用データと一連の動作例をここに置き、個別の試験は機能別に置く。
mod compose;
mod debian;
mod gate;
mod image;
mod packing;
mod publication;
mod store;
mod verification;

fn elf_aarch64(tag: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; 120];
    bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
    bytes[18..20].copy_from_slice(&183u16.to_le_bytes());
    bytes.extend_from_slice(tag);
    bytes
}

fn kex_aarch64(tag: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0u8; 128];
    bytes[..4].copy_from_slice(b"KEX1");
    bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
    bytes[6..8].copy_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(tag);
    bytes
}

fn write(path: &Path, bytes: &[u8], mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn manifest(dir: &Path, file: &str, body: &str) -> PathBuf {
    let path = dir.join(file);
    fs::write(&path, body).unwrap();
    path
}

fn app_manifest(name: &str, version: &str, kind: &str, runtime: &str, entry: &str) -> String {
    format!(
        "format = \"kagiroi-package-v1\"\nname = \"{name}\"\nversion = \"{version}\"\nkind = \"{kind}\"\n\
         arch = \"aarch64\"\nruntime = \"{runtime}\"\napply = \"next-launch\"\n\n[source]\ntype = \"local-dev\"\n\n\
         [caps]\nfs = [\"work:rw\"]\n\n[[entry]]\npath = \"{entry}\"\ncommand = \"{name}\"\n"
    )
}

fn fhs_manifest(name: &str, extra_root: &str, tail: &str) -> String {
    format!(
        "format = \"kagiroi-package-v1\"\nname = \"{name}\"\nversion = \"1.0\"\nkind = \"elf\"\n\
         arch = \"aarch64\"\nruntime = \"linux\"\napply = \"next-launch\"\nlayout = \"fhs\"\n{extra_root}\n\
         [source]\ntype = \"local-dev\"\n{tail}"
    )
}

const SERVER_MANIFEST: &str = "format = \"kagiroi-package-v1\"\nname = \"displayos\"\nversion = \"0.0.4-dev\"\n\
kind = \"server\"\narch = \"aarch64\"\nruntime = \"native\"\napply = \"live-swap\"\n\n[source]\ntype = \"local-dev\"\n\
revision = \"fb07cc839\"\n\n[[entry]]\npath = \"displayos.kex\"\n";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        Self { _temp: temp, root }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// bin/hello（ELF）、bin/hi -> hello、share/doc.txt、空の share/empty。
    fn hello_dir(&self, tag: &[u8]) -> PathBuf {
        let dir = self.path(&format!("in-hello-{}", Sha256Digest::of(tag).to_hex()));
        write(&dir.join("bin/hello"), &elf_aarch64(tag), 0o755);
        std::os::unix::fs::symlink("hello", dir.join("bin/hi")).unwrap();
        write(&dir.join("share/doc.txt"), b"hello\n", 0o644);
        fs::create_dir_all(dir.join("share/empty")).unwrap();
        dir
    }

    fn pack_hello(&self, version: &str, tag: &[u8]) -> PathBuf {
        let input = Input::Dir(self.hello_dir(tag));
        let m = manifest(
            &self.root,
            &format!("hello-{version}.toml"),
            &app_manifest("hello", version, "elf", "linux", "bin/hi"),
        );
        let out = self.path(&format!("hello-{version}.kpkg"));
        pack::pack(&m, &input, &out, KeyChoice::Dev).unwrap();
        out
    }

    fn pack_tool(&self) -> PathBuf {
        let file = self.path("tool.kex");
        write(&file, &kex_aarch64(b"tool"), 0o644);
        let m = manifest(
            &self.root,
            "tool.toml",
            &app_manifest("tool", "1.0", "kex", "native", "bin/tool.kex"),
        );
        let out = self.path("tool.kpkg");
        let input = Input::File {
            path: file,
            as_path: "bin/tool.kex".into(),
            executable: false,
        };
        pack::pack(&m, &input, &out, KeyChoice::Dev).unwrap();
        out
    }

    fn pack_server(&self, key: KeyChoice, out: &str) -> anyhow::Result<PathBuf> {
        let file = self.path("displayos.kex");
        write(&file, &kex_aarch64(b"display"), 0o644);
        let m = manifest(&self.root, "displayos.toml", SERVER_MANIFEST);
        let out = self.path(out);
        let input = Input::File {
            path: file,
            as_path: "displayos.kex".into(),
            executable: false,
        };
        pack::pack(&m, &input, &out, key)?;
        Ok(out)
    }

    /// 手で組んだ tar から fhs のパッケージを作る。
    fn pack_fhs_tar(
        &self,
        name: &str,
        body: &str,
        members: &[Member<'_>],
        key: KeyChoice,
    ) -> anyhow::Result<PathBuf> {
        let tar_path = self.path(&format!("{name}.tar"));
        fs::write(&tar_path, raw_tar(members)).unwrap();
        let m = manifest(&self.root, &format!("{name}.toml"), body);
        let out = self.path(&format!("{name}.kpkg"));
        let input = Input::Tar {
            path: tar_path,
            strip_prefix: None,
        };
        pack::pack(&m, &input, &out, key)?;
        Ok(out)
    }
}

fn code(result: anyhow::Result<impl std::fmt::Debug>) -> &'static str {
    let error = result.expect_err("expected an error");
    error_code(&error).unwrap_or_else(|| panic!("no code: {error:#}"))
}

fn current_number(store: &Store, profile: Profile) -> u64 {
    store.read_pointer(profile).unwrap().number
}

fn names(store: &Store, profile: Profile) -> Vec<String> {
    store
        .current(profile)
        .unwrap()
        .0
        .packages
        .iter()
        .map(|p| format!("{} {}", p.name, p.version))
        .collect()
}

/// tar の 1 項目（名前の欄に直接書く。`..` や絶対パス、setuid も作れる）。
struct Member<'a> {
    name: &'a str,
    kind: tar::EntryType,
    data: &'a [u8],
    link: Option<&'a str>,
    mode: u32,
}

fn file_member<'a>(name: &'a str, data: &'a [u8], mode: u32) -> Member<'a> {
    Member {
        name,
        kind: tar::EntryType::Regular,
        data,
        link: None,
        mode,
    }
}

fn link_member<'a>(name: &'a str, target: &'a str) -> Member<'a> {
    Member {
        name,
        kind: tar::EntryType::Symlink,
        data: b"",
        link: Some(target),
        mode: 0o777,
    }
}

fn raw_tar(members: &[Member<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for member in members {
        let mut header = tar::Header::new_old();
        let field = &mut header.as_old_mut().name;
        field[..member.name.len()].copy_from_slice(member.name.as_bytes());
        if let Some(link) = member.link {
            let field = &mut header.as_old_mut().linkname;
            field[..link.len()].copy_from_slice(link.as_bytes());
        }
        header.set_size(member.data.len() as u64);
        header.set_mode(member.mode);
        header.set_uid(0);
        header.set_gid(0);
        header.set_mtime(0);
        header.set_entry_type(member.kind);
        header.set_cksum();
        builder.append(&header, member.data).unwrap();
    }
    builder.into_inner().unwrap()
}

#[test]
fn example_flow_pack_store_verify_advance_and_roll_back() {
    let fx = Fixture::new();
    let hello = fx.pack_hello("1.0", b"v1");
    let tool = fx.pack_tool();
    let server = fx.pack_server(KeyChoice::Dev, "displayos.kpkg").unwrap();
    let packed = pack::read_package(&hello, TRUSTED_KEYS).unwrap();
    assert_eq!(packed.signer, kagiroi_pkg_format::Signer::Development);
    let report = packed.report(&hello);
    assert_eq!(
        (&report["signed"], &report["signer"]),
        (&true.into(), &"development".into())
    );
    assert_eq!(packed.manifest.name, "hello");

    let store_root = fx.path("store");
    Store::init(&store_root, Arch::Aarch64, &[server], &[hello]).unwrap();
    let store = Store::open(&store_root).unwrap();
    let report = store.verify().unwrap();
    assert_eq!(report["packages"], 2);
    assert_eq!(report["signed_packages"], 2);
    assert_eq!(report["development_signed_packages"], 2);
    assert_eq!(report["runtimes_from_image"], serde_json::json!(["linux"]));
    assert_eq!(names(&store, Profile::User), ["hello 1.0"]);
    assert_eq!(names(&store, Profile::System), ["displayos 0.0.4-dev"]);

    let added = store
        .commit(Profile::User, std::slice::from_ref(&tool), &[])
        .unwrap();
    assert_eq!((added.from.0, added.to.0), (1, 2));
    assert_eq!(names(&store, Profile::User), ["hello 1.0", "tool 1.0"]);
    let hello2 = fx.pack_hello("2.0", b"v2");
    store.commit(Profile::User, &[hello2], &[]).unwrap();
    assert_eq!(names(&store, Profile::User), ["hello 2.0", "tool 1.0"]);
    store.verify().unwrap();

    store.rollback(Profile::User).unwrap();
    assert_eq!(current_number(&store, Profile::User), 2);
    assert_eq!(names(&store, Profile::User), ["hello 1.0", "tool 1.0"]);
    store.rollback(Profile::User).unwrap();
    assert_eq!(current_number(&store, Profile::User), 1);
    assert_eq!(code(store.rollback(Profile::User)), "PKG_TOOL_NO_PREVIOUS");
    store.verify().unwrap();

    store.switch(Profile::User, 3).unwrap();
    assert_eq!(names(&store, Profile::User), ["hello 2.0", "tool 1.0"]);
    store.switch(Profile::User, 1).unwrap();

    let removed = store
        .commit(Profile::User, &[], &["hello".to_string()])
        .unwrap();
    assert_eq!((removed.from.0, removed.to.0), (1, 4));
    let (generation, _) = store.read_generation(Profile::User, 4).unwrap();
    assert_eq!(generation.previous.unwrap().number, 1);
    assert!(generation.packages.is_empty());
    assert_eq!(
        code(store.commit(Profile::User, &[], &[])),
        "PKG_TOOL_NO_CHANGE"
    );
    assert_eq!(
        code(store.commit(Profile::User, &[], &["ghost".to_string()])),
        "PKG_TOOL_NOT_IN_GENERATION"
    );
    assert_eq!(
        code(store.switch(Profile::User, 9)),
        "PKG_TOOL_UNKNOWN_GENERATION"
    );

    let report = store.verify().unwrap();
    assert_eq!(report["profiles"][1]["generations"], 4);
    assert_eq!(report["profiles"][1]["current"], 4);
    assert_eq!(report["unreferenced_packages"], 0);
    let listed = store.list(Profile::System).unwrap();
    assert_eq!(listed["packages"][0]["kind"], "server");
    let generations = store.generations(Profile::User).unwrap();
    assert_eq!(generations["generations"].as_array().unwrap().len(), 4);
}

const SANDBOX: &str = "usr/lib/chromium/chrome-sandbox";

fn sandbox_members() -> Vec<Member<'static>> {
    vec![
        file_member(
            "./usr/lib/chromium/chromium",
            b"\x7fELF\x02\x01chromium",
            0o755,
        ),
        file_member(
            "./usr/lib/chromium/chrome-sandbox",
            b"\x7fELF-sandbox",
            0o4755,
        ),
    ]
}

/// 根を書き出して、項目ごとの許可と中身を読む。
fn read_root(path: &Path) -> std::collections::BTreeMap<String, (u32, Vec<u8>, Option<String>)> {
    let mut archive = tar::Archive::new(fs::File::open(path).unwrap());
    let mut out = std::collections::BTreeMap::new();
    for member in archive.entries().unwrap() {
        let mut member = member.unwrap();
        let path = member.path().unwrap().to_string_lossy().into_owned();
        let header = member.header();
        assert_eq!(header.uid().unwrap(), 0);
        assert_eq!(header.mtime().unwrap(), 0);
        let mode = header.mode().unwrap();
        let link = member
            .link_name()
            .unwrap()
            .map(|l| l.to_string_lossy().into_owned());
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut member, &mut data).unwrap();
        out.insert(path, (mode, data, link));
    }
    out
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for item in fs::read_dir(src).unwrap() {
        let item = item.unwrap();
        let target = dst.join(item.file_name());
        let kind = item.file_type().unwrap();
        if kind.is_dir() {
            copy_dir(&item.path(), &target);
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(item.path()).unwrap(), &target).unwrap();
        } else {
            fs::copy(item.path(), &target).unwrap();
        }
    }
}

fn make_writable(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn interrupted_writes_leave_the_current_generation_intact() {
    let fx = Fixture::new();
    let hello = fx.pack_hello("1.0", b"c");
    let tool = fx.pack_tool();
    let root = fx.path("store");
    Store::init(&root, Arch::Aarch64, &[], &[hello]).unwrap();
    let store = Store::open(&root).unwrap();
    let (before, before_id) = store.current(Profile::User).unwrap();

    fs::create_dir_all(root.join("tmp/.package.tmp-1-2-3/p")).unwrap();
    fs::write(root.join("tmp/.package.tmp-1-2-3/p/half"), b"partial").unwrap();
    fs::write(root.join("objects/.object.tmp-9-9-9"), b"broken").unwrap();
    fs::write(
        root.join("profiles/user/generations/.2.toml.tmp-9-9-9"),
        b"broken",
    )
    .unwrap();
    fs::write(root.join("profiles/user/.current.tmp-9-9-9"), b"broken").unwrap();
    let orphan = kagiroi_pkg_format::Generation::new(
        Profile::User,
        2,
        Some(kagiroi_pkg_format::PreviousGeneration {
            number: before.number,
            id: before_id,
        }),
        before.packages.clone(),
    )
    .unwrap();
    fs::write(
        root.join("profiles/user/generations/2.toml"),
        orphan.to_canonical(),
    )
    .unwrap();

    assert_eq!(store.current(Profile::User).unwrap(), (before, before_id));
    let report = store.verify().unwrap();
    assert_eq!(report["tmp_leftovers"], 1);
    assert_eq!(report["profiles"][1]["current"], 1);

    let next = store.commit(Profile::User, &[tool], &[]).unwrap();
    assert_eq!(next.to.0, 3);
    assert_eq!(fs::read_dir(root.join("tmp")).unwrap().count(), 0);
    store.verify().unwrap();
}

/// newc の cpio を手で組む（もとの rootfs の代わり）。
fn newc(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut push = |name: &str, mode: u32, data: &[u8], ino: u32| {
        let namesize = name.len() + 1;
        let fields = [
            ino,
            mode,
            0,
            0,
            1,
            7,
            data.len() as u32,
            0,
            0,
            0,
            0,
            namesize as u32,
            0,
        ];
        out.extend_from_slice(b"070701");
        for value in fields {
            out.extend_from_slice(format!("{value:08x}").as_bytes());
        }
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.resize(out.len() + (4 - (110 + namesize) % 4) % 4, 0);
        out.extend_from_slice(data);
        out.resize(out.len() + (4 - data.len() % 4) % 4, 0);
    };
    for (index, (name, mode, data)) in entries.iter().enumerate() {
        push(name, *mode, data, index as u32 + 1);
    }
    push("TRAILER!!!", 0, b"", 0);
    out
}

fn base_rootfs(dir: &Path) {
    let passwd = b"root:x:0:0:root:/root:/bin/bash\n";
    let old = b"old";
    let record = format!(
        "{} {} /etc/passwd\n{} {} /usr/bin/old\n",
        Sha256Digest::of(passwd).to_hex(),
        passwd.len(),
        Sha256Digest::of(old).to_hex(),
        old.len()
    );
    let cpio = newc(&[
        ("etc", 0o040755, b""),
        ("etc/passwd", 0o100644, passwd),
        ("lib64", 0o120777, b"/lib"),
        ("opt", 0o040700, b""),
        ("opt/kagiroi", 0o040700, b""),
        (
            "opt/kagiroi/rootfs-file-digests-v1.txt",
            0o100644,
            record.as_bytes(),
        ),
        ("usr", 0o040755, b""),
        ("usr/bin", 0o040755, b""),
        ("usr/bin/old", 0o100755, old),
        ("usr/local", 0o040700, b""),
        ("usr/local/bin", 0o040700, b""),
    ]);
    write_base_archive(dir, &cpio);
}

fn write_base_archive(dir: &Path, cpio: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("rootfs.cpio"), cpio).unwrap();
    let sha = Sha256Digest::of(cpio).to_hex();
    fs::write(
        dir.join("rootfs.cpio.sha256"),
        format!("{sha}  rootfs.cpio\n"),
    )
    .unwrap();
    fs::write(
        dir.join("rootfs.cpio.inputs.json"),
        format!("{{\"schema\": \"kagiroi.compat_rootfs.builder_inputs.v1\", \"builder_sha256\": \"b\", \"rootfs_sha256\": \"{sha}\"}}"),
    )
    .unwrap();
    fs::write(
        dir.join("rootfs.packages.txt"),
        "release=bookworm\narch=arm64\n\nbash\t5\tpool/b.deb\n\n[extra]\nx=y\n",
    )
    .unwrap();
}
