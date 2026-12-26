//! 置き場 `kagiroi-store-v1`。
//!
//! ```text
//! <置き場>/
//!   store.toml                         format = "kagiroi-store-v1"、arch
//!   lock                               書き込む処理を同時に 1 つにする（flock）
//!   objects/sha256-<中身のハッシュ>    中身のファイル（同じ中身は 1 つだけ）
//!   trees/sha256-<木のハッシュ>        木の索引（kagiroi-pkg-tree-v1 の符号化そのもの）
//!   packages/sha256-<ID>/manifest.toml 正規の説明書き（SHA-256 が ID）
//!   packages/sha256-<ID>/signature.toml
//!   gates/sha256-<ID>/{gate,signature}.toml  関門の記録と署名（任意）
//!   profiles/<system|user|shelf>/generations/<番号>.toml
//!   profiles/<system|user>/current     今の世代を指す記録
//!   profiles/compacted                `image tidy` で親を除いた世代の ID
//!   tmp/                               書きかけ（次に書き込む処理が始めるときに片付ける）
//! ```
//!
//! 木は本物のフォルダーとして置かず、索引と中身で持つ。大文字と小文字を区別しないファイル
//! システムの上でも、大文字と小文字だけが違うパスの木を置ける。
//!
//! 書き換えの順序（途中で電源が切れても、置き場を読む側はいつも完全な世代を見る）:
//!
//! 1. 中身を一時の名前で書いて `fsync` し、中身の名前に `hard_link` する（同じ中身はもうある）。
//! 2. 木の索引を一時の名前で書いて `fsync` し、`trees/` に `hard_link` する。
//! 3. 説明書きと署名を `tmp/` に書いて `fsync` し、`packages/` に `rename` する。
//! 4. 世代の記録を一時の名前で書いて `fsync` し、`<番号>.toml` に `hard_link` する（上書きしない）。
//! 5. 今の世代を指す記録を一時の名前で書いて `fsync` し、`current` に `rename` する。
//!
//! 世代を変える前に、`system` と `user` の今の世代（変えたあとの姿）の `fhs` のパッケージを
//! 重ね合わせ、同じパスに違う中身が来ないことを確かめる。
use crate::error::ToolError;
use crate::fsx;
use crate::objects::Objects;
use crate::pack::{self, MANIFEST_FILE, OBJECTS_DIR, SIGNATURE_FILE};
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::generation::check_successor;
use kagiroi_pkg_format::overlay::{Overlay, OverlayInput, overlay};
use kagiroi_pkg_format::toml_subset::{self, TableReader, Writer};
use kagiroi_pkg_format::{
    Arch, Generation, GenerationPackage, GenerationPointer, Layout, Manifest, PreviousGeneration,
    Profile, Sha256Digest, Signature, SignedKind, Signer, Tree,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

mod verify;

pub const STORE_FORMAT_V1: &str = "kagiroi-store-v1";
const STORE_FILE: &str = "store.toml";
const LOCK_FILE: &str = "lock";
const TREES: &str = "trees";
const PACKAGES: &str = "packages";
const PROFILES: &str = "profiles";
const GENERATIONS: &str = "generations";
const CURRENT: &str = "current";
const COMPACTED: &str = "compacted";
const TMP: &str = "tmp";
const STORE_DIRS: [&str; 5] = [OBJECTS_DIR, TREES, PACKAGES, PROFILES, TMP];

/// The host and guest use the same explicit package trust profile.
pub use kagiroi_pkg_format::DEFAULT_TRUSTED_KEYS as TRUSTED_KEYS;

/// 検査済みの説明書きと、その検査に使ったバイト列。書き出し時に読み直さない。
pub(crate) struct VerifiedManifest {
    pub(crate) manifest: Manifest,
    pub(crate) bytes: Vec<u8>,
    pub(crate) signature: Option<Vec<u8>>,
    pub(crate) signer: Signer,
}

/// 置き場。
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    arch: Arch,
}

/// 読み書きの鍵（flock）。落とすと外れる。
pub struct StoreLock {
    pub(crate) file: File,
}

impl StoreLock {
    fn acquire(file: File, attempt: fn(&File) -> Result<(), fs::TryLockError>) -> Result<Self> {
        match attempt(&file) {
            Ok(()) => Ok(Self { file }),
            Err(fs::TryLockError::WouldBlock) => bail!(ToolError::StoreLocked),
            Err(fs::TryLockError::Error(err)) => Err(err.into()),
        }
    }
}

impl Drop for StoreLock {
    /// 閉じるだけでは足りない。ほかのスレッドが起動している最中の子プロセスは、同じファイルをしばらく開いている。
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn layout(path: &Path, reason: &'static str) -> anyhow::Error {
    ToolError::StoreLayout {
        path: path.display().to_string(),
        reason,
    }
    .into()
}

fn store_file_text(arch: Arch) -> String {
    let mut w = Writer::new();
    w.str("format", STORE_FORMAT_V1);
    w.str("arch", arch.as_str());
    w.finish()
}

pub(crate) fn check_arch(store: Arch, manifest: &Manifest) -> Result<()> {
    if manifest.arch != store && !matches!(manifest.arch, Arch::Wasm32 | Arch::Any) {
        bail!(ToolError::ArchMismatch {
            store: store.as_str().to_string(),
            package: manifest.arch.as_str().to_string(),
        });
    }
    Ok(())
}

/// 切替先から戻れる経路だけをたどる。別の枝が壊れていても復旧を妨げない。
pub(crate) fn check_ancestry(
    mut target: Generation,
    mut read: impl FnMut(&Generation, u64) -> Result<Option<Generation>>,
) -> Result<()> {
    while let Some(link) = target.previous {
        let previous = match read(&target, link.number) {
            Ok(None) => break, // この世代の親を畳んだ記録を照合済み。
            Ok(Some(previous)) => previous,
            Err(err)
                if matches!(
                    err.downcast_ref::<ToolError>(),
                    Some(ToolError::UnknownGeneration { .. })
                ) =>
            {
                bail!(kagiroi_pkg_format::Error::GenerationChain {
                    reason: "前の世代が無い",
                    detail: format!("世代 {} が {} を指す", target.number, link.number),
                })
            }
            Err(err) => return Err(err),
        };
        check_successor(&previous, &previous.id(), &target)?;
        target = previous;
    }
    Ok(())
}

/// フォルダーの中の名前（`.` で始まる一時の名前は除く）。
fn list_names(dir: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for item in fs::read_dir(dir).with_context(|| format!("read_dir {}", dir.display()))? {
        let item = item?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| layout(&item.path(), "UTF-8 でない名前"))?;
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// 既存のディレクトリは置換できない。最後の store.toml が読めるようになるまでは
/// 途中の移動を取り消せるようにする。別のファイルに替わった名前は巻き戻さない。
fn publish_in_empty_dir(root: &Path, stage: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        if entry?.path() != stage {
            bail!(ToolError::OutputExists {
                path: root.display().to_string()
            });
        }
    }
    let mut moved = Vec::new();
    let publish = (|| -> Result<()> {
        for name in STORE_DIRS.into_iter().chain([LOCK_FILE]) {
            let from = stage.join(name);
            let to = root.join(name);
            let original = from.symlink_metadata()?;
            fsx::rename_new(&from, &to)?;
            moved.push((from, to, original));
        }
        fsx::sync_dir(root)?;
        fs::hard_link(stage.join(STORE_FILE), root.join(STORE_FILE))?;
        Ok(())
    })();
    if let Err(err) = publish {
        for (from, to, original) in moved.into_iter().rev() {
            let current = to.symlink_metadata()?;
            if (current.dev(), current.ino()) == (original.dev(), original.ino()) {
                fsx::rename_new(&to, &from).with_context(|| format!("restore {}", to.display()))?;
            }
        }
        fsx::sync_dir(root)?;
        return Err(err);
    }
    Ok(())
}

/// 世代を変えた結果。
#[derive(Debug, Clone)]
pub struct SwitchReport {
    pub profile: Profile,
    pub from: (u64, Sha256Digest),
    pub to: (u64, Sha256Digest),
    pub created: bool,
    pub added: Vec<GenerationPackage>,
    pub removed: Vec<String>,
}

impl SwitchReport {
    pub fn to_json(&self, action: &str) -> Value {
        json!({
            "schema": "kagiroi.pkg.store_switch.v1",
            "action": action,
            "profile": self.profile.as_str(),
            "from": {"number": self.from.0, "id": self.from.1.to_text()},
            "to": {"number": self.to.0, "id": self.to.1.to_text()},
            "created_generation": self.created,
            "added": self.added.iter().map(|p| json!({
                "name": p.name, "version": p.version, "kind": p.kind.as_str(), "id": p.id.to_text(),
            })).collect::<Vec<_>>(),
            "removed": self.removed,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        })
    }
}

impl Store {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn arch(&self) -> Arch {
        self.arch
    }

    pub fn objects(&self) -> Objects {
        Objects::open(&self.root.join(OBJECTS_DIR))
    }

    /// 置き場を作り、渡したパッケージで両方の世代 1 を作る（空の世代も作る）。
    pub fn init(root: &Path, arch: Arch, system: &[PathBuf], user: &[PathBuf]) -> Result<Value> {
        if !matches!(arch, Arch::Aarch64 | Arch::X86_64) {
            bail!(ToolError::ArchMismatch {
                store: arch.as_str().to_string(),
                package: "置き場の arch は aarch64 か x86_64".to_string(),
            });
        }
        // 新しい置き場は隣で完成させる。既存の空ディレクトリ（マウント先など）は
        // そのものを置換せず、中で準備して所有者・許可・ディレクトリの同一性を保つ。
        let existing = match fs::read_dir(root) {
            Ok(mut items) => {
                if items.next().transpose()?.is_some() {
                    bail!(ToolError::OutputExists {
                        path: root.display().to_string(),
                    });
                }
                true
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fsx::ensure_absent(root)?;
                fs::create_dir_all(fsx::output_parent(root))?;
                false
            }
            Err(err) => return Err(err).context(format!("read_dir {}", root.display())),
        };
        let parent = if existing {
            root
        } else {
            fsx::output_parent(root)
        };
        let stage = fsx::TempDir::new_in(parent, "store")?;
        let generations = Self::init_in(stage.path(), arch, system, user)?;
        if existing {
            publish_in_empty_dir(root, stage.path())?;
            drop(stage);
            fsx::sync_dir(root)?;
        } else {
            fsx::publish_dir(stage.path(), root)?;
        }
        Ok(json!({
            "schema": "kagiroi.pkg.store_init.v1",
            "store": root.display().to_string(),
            "arch": arch.as_str(),
            "generations": generations,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }

    fn init_in(
        root: &Path,
        arch: Arch,
        system: &[PathBuf],
        user: &[PathBuf],
    ) -> Result<Vec<Value>> {
        for dir in STORE_DIRS {
            fs::create_dir(root.join(dir))?;
        }
        for profile in Profile::ALL {
            let dir = root.join(PROFILES).join(profile.as_str());
            fs::create_dir(&dir)?;
            fs::create_dir(dir.join(GENERATIONS))?;
            fsx::sync_dir(&dir)?;
        }
        fsx::sync_dir(&root.join(PROFILES))?;
        fsx::write_new_file(
            &root.join(STORE_FILE),
            store_file_text(arch).as_bytes(),
            0o644,
        )?;
        fsx::sync_dir(root)?;
        let store = Self {
            root: root.to_path_buf(),
            arch,
        };
        let _lock = store.lock()?;
        let mut built = Vec::new();
        for (profile, dirs) in [(Profile::System, system), (Profile::User, user)] {
            let mut packages = Vec::new();
            for dir in dirs {
                packages.push(store.import_locked(dir)?);
            }
            let generation = Generation::new(profile, 1, None, packages)?;
            store.check_generation_packages(&generation)?;
            built.push(generation);
        }
        store.check_overlay(&built[0], &built[1])?;
        let mut generations = Vec::new();
        for generation in &built {
            let id = store.write_generation(generation)?;
            store.write_pointer(&GenerationPointer {
                profile: generation.profile,
                number: 1,
                id,
            })?;
            generations.push(json!({
                "profile": generation.profile.as_str(),
                "number": 1,
                "id": id.to_text(),
                "packages": generation.packages.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
            }));
        }
        fsx::sync_dir(root)?;
        Ok(generations)
    }

    /// 置き場を開く。
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join(STORE_FILE);
        let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| layout(&path, "UTF-8 でない"))?;
        let doc = toml_subset::parse(text)?;
        doc.expect_tables(&[], &[])?;
        let mut reader = TableReader::new("", &doc.root);
        let format = reader.str("format")?;
        if format != STORE_FORMAT_V1 {
            bail!(kagiroi_pkg_format::Error::UnsupportedFormat {
                expected: STORE_FORMAT_V1,
                found: format.to_string(),
            });
        }
        let arch_text = reader.str("arch")?;
        let arch = Arch::parse(arch_text)
            .filter(|arch| matches!(arch, Arch::Aarch64 | Arch::X86_64))
            .ok_or_else(|| reader.invalid("arch", "aarch64 か x86_64"))?;
        reader.finish()?;
        if store_file_text(arch).as_bytes() != bytes {
            bail!(kagiroi_pkg_format::Error::NonCanonical { what: "store.toml" });
        }
        Ok(Self {
            root: root.to_path_buf(),
            arch,
        })
    }

    /// 複数の世代をまとめて読む間、書き手と重ならないようにする。読み取り専用でも使える。
    pub(crate) fn read_lock(&self) -> Result<StoreLock> {
        StoreLock::acquire(
            File::open(self.root.join(LOCK_FILE))?,
            File::try_lock_shared,
        )
    }

    /// 像を更新する間は排他する。書き出し中の tmp/ を掃除しない。
    pub(crate) fn snapshot_lock(&self) -> Result<StoreLock> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(LOCK_FILE))?;
        StoreLock::acquire(file, File::try_lock)
    }

    pub(crate) fn lock(&self) -> Result<StoreLock> {
        let lock = self.snapshot_lock()?;
        // 書き込む処理は同時に 1 つだけなので、`tmp/` に残っているのは途中で止まった処理の書きかけ。
        let tmp = self.root.join(TMP);
        for item in fs::read_dir(&tmp)? {
            let path = item?.path();
            if fs::symlink_metadata(&path)?.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
        Ok(lock)
    }

    fn profile_dir(&self, profile: Profile) -> PathBuf {
        self.root.join(PROFILES).join(profile.as_str())
    }

    fn generations_dir(&self, profile: Profile) -> PathBuf {
        self.profile_dir(profile).join(GENERATIONS)
    }

    fn tree_path(&self, digest: &Sha256Digest) -> PathBuf {
        self.root.join(TREES).join(digest.to_store_name())
    }

    fn package_dir(&self, id: &Sha256Digest) -> PathBuf {
        self.root.join(PACKAGES).join(id.to_store_name())
    }

    /// パッケージのフォルダーを確かめて、置き場に入れる。同じものがあれば入れ直さない。
    pub fn import(&self, dir: &Path) -> Result<GenerationPackage> {
        let _lock = self.snapshot_lock()?;
        self.import_locked(dir)
    }

    fn import_locked(&self, dir: &Path) -> Result<GenerationPackage> {
        let packed = pack::read_package(dir, TRUSTED_KEYS)?;
        check_arch(self.arch, &packed.manifest)?;
        let source = Objects::open(&dir.join(OBJECTS_DIR));
        let objects = self.objects();
        for entry in packed.tree.entries() {
            if let kagiroi_pkg_format::TreeEntryKind::File { size, sha256, .. } = &entry.kind {
                objects.copy_from(&source, sha256, *size)?;
            }
        }
        fsx::sync_dir(objects.dir())?;
        let digest = packed.tree.digest();
        let tree_target = self.tree_path(&digest);
        let index = packed.tree.encode();
        if fs::symlink_metadata(&tree_target).is_ok() {
            if fs::read(&tree_target)? != index {
                bail!(kagiroi_pkg_format::Error::DigestMismatch {
                    what: "置き場にある木の索引",
                    expected: digest,
                    actual: Sha256Digest::of(&fs::read(&tree_target)?),
                });
            }
        } else {
            fsx::publish_new_file(&self.root.join(TREES), &digest.to_store_name(), &index)?;
        }
        let package_target = self.package_dir(&packed.id);
        if fs::symlink_metadata(&package_target).is_err() {
            let stage = fsx::TempDir::new_in(&self.root.join(TMP), "package")?;
            let staged = stage.path().join("p");
            fs::create_dir(&staged)?;
            let manifest = fs::read(dir.join(MANIFEST_FILE))?;
            fsx::write_new_file(&staged.join(MANIFEST_FILE), &manifest, 0o444)?;
            if packed.signer != Signer::None {
                let signature = fs::read(dir.join(SIGNATURE_FILE))?;
                fsx::write_new_file(&staged.join(SIGNATURE_FILE), &signature, 0o444)?;
            }
            fsx::sync_dir(&staged)?;
            fsx::publish_dir(&staged, &package_target)?;
        }
        // 入れたあとの姿を、置き場から読み直して確かめる。
        self.load_manifest(&packed.id)?;
        Ok(GenerationPackage {
            name: packed.manifest.name,
            version: packed.manifest.version,
            kind: packed.manifest.kind,
            id: packed.id,
        })
    }

    /// 置き場の説明書きを読み、ID と署名と木の索引の有無を確かめる。
    pub fn load_manifest(&self, id: &Sha256Digest) -> Result<Manifest> {
        Ok(self.load_manifest_record(id)?.manifest)
    }

    pub(crate) fn load_manifest_record(&self, id: &Sha256Digest) -> Result<VerifiedManifest> {
        let dir = self.package_dir(id);
        let path = dir.join(MANIFEST_FILE);
        let bytes = fs::read(&path).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                anyhow::Error::from(kagiroi_pkg_format::Error::GenerationUnknownPackage { id: *id })
            } else {
                anyhow::Error::from(err).context(format!("read {}", path.display()))
            }
        })?;
        let actual = Sha256Digest::of(&bytes);
        if actual != *id {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "説明書き",
                expected: *id,
                actual,
            });
        }
        let manifest = Manifest::parse_canonical(&bytes)?;
        check_arch(self.arch, &manifest)?;
        let (signature, signer) = match fs::read(dir.join(SIGNATURE_FILE)) {
            Ok(bytes) => {
                let signature = Signature::parse_canonical(SignedKind::Package, &bytes)?;
                signature.verify(SignedKind::Package, id, TRUSTED_KEYS)?;
                (Some(bytes), signature.signer())
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if manifest.requires_signature() {
                    bail!(kagiroi_pkg_format::Error::SignatureMissing {
                        package: manifest.name.clone(),
                    });
                }
                (None, Signer::None)
            }
            Err(err) => return Err(err.into()),
        };
        let tree = manifest.tree.expect("canonical manifest has a tree");
        if fs::symlink_metadata(self.tree_path(&tree)).is_err() {
            bail!(layout(
                &self.tree_path(&tree),
                "説明書きの指す木の索引が無い"
            ));
        }
        Ok(VerifiedManifest {
            manifest,
            bytes,
            signature,
            signer,
        })
    }

    /// 置き場の木の索引を読む（中身のファイルは確かめない）。
    pub fn load_tree(&self, digest: &Sha256Digest) -> Result<Tree> {
        let bytes = fs::read(self.tree_path(digest))
            .with_context(|| format!("read {}", self.tree_path(digest).display()))?;
        let tree = Tree::decode(&bytes)?;
        if tree.digest() != *digest {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "置き場の木の索引",
                expected: *digest,
                actual: tree.digest(),
            });
        }
        Ok(tree)
    }

    fn check_generation_packages(&self, generation: &Generation) -> Result<()> {
        self.check_cached_packages(generation, &mut BTreeMap::new())
    }

    pub(crate) fn check_cached_packages(
        &self,
        generation: &Generation,
        manifests: &mut BTreeMap<Sha256Digest, VerifiedManifest>,
    ) -> Result<()> {
        for package in &generation.packages {
            if let std::collections::btree_map::Entry::Vacant(entry) = manifests.entry(package.id) {
                entry.insert(self.load_manifest_record(&package.id)?);
            }
        }
        generation.check_manifests(|id| manifests.get(id).map(|record| &record.manifest))?;
        Ok(())
    }

    /// 世代の記載順に、照合に使った説明書きと署名を返す。
    pub(crate) fn package_records(&self, generation: &Generation) -> Result<Vec<VerifiedManifest>> {
        let mut records = BTreeMap::new();
        self.check_cached_packages(generation, &mut records)?;
        generation
            .packages
            .iter()
            .map(|package| {
                records.remove(&package.id).ok_or_else(|| {
                    kagiroi_pkg_format::Error::GenerationUnknownPackage { id: package.id }.into()
                })
            })
            .collect()
    }

    /// 選んだ世代からの参照だけをたどる。別の枝の有効性は store verify が検査する。
    pub(crate) fn export_generation(
        &self,
        profile: Profile,
        number: Option<u64>,
    ) -> Result<(Generation, Sha256Digest)> {
        let (selected, id) = match number {
            Some(n) => self.read_generation(profile, n)?,
            None => self.current(profile)?,
        };
        self.check_history(selected.clone())?;
        Ok((selected, id))
    }

    /// 2 つの世代の `fhs` のパッケージを読む（説明書きと木）。
    fn fhs_packages(&self, generations: &[&Generation]) -> Result<Vec<(Manifest, Tree)>> {
        let mut out = Vec::new();
        for generation in generations {
            for record in self.package_records(generation)? {
                let manifest = record.manifest;
                if manifest.layout == Layout::Fhs {
                    let tree = self.load_tree(&manifest.tree.expect("canonical"))?;
                    out.push((manifest, tree));
                }
            }
        }
        Ok(out)
    }

    /// `system` と `user` の世代の `fhs` のパッケージを重ね合わせる。
    pub fn overlay_of(&self, system: &Generation, user: &Generation) -> Result<Overlay> {
        Self::overlay_packages(&self.fhs_packages(&[system, user])?)
    }

    pub(crate) fn overlay_packages(packages: &[(Manifest, Tree)]) -> Result<Overlay> {
        let inputs: Vec<OverlayInput<'_>> = packages
            .iter()
            .map(|(manifest, tree)| OverlayInput { manifest, tree })
            .collect();
        Ok(overlay(&inputs)?)
    }

    fn check_overlay(&self, system: &Generation, user: &Generation) -> Result<()> {
        self.overlay_of(system, user).map(|_| ())
    }

    /// `profile` の世代を `candidate` にしたときの重ね合わせを確かめる。
    fn check_overlay_with(&self, candidate: &Generation) -> Result<()> {
        let other_profile = match candidate.profile {
            Profile::System => Profile::User,
            Profile::User => Profile::System,
            Profile::Shelf => return Ok(()),
        };
        let (other, _) = self.current(other_profile)?;
        match candidate.profile {
            Profile::System => self.check_overlay(candidate, &other),
            _ => self.check_overlay(&other, candidate),
        }
    }

    /// 世代の番号の一覧。
    pub fn generation_numbers(&self, profile: Profile) -> Result<Vec<u64>> {
        let dir = self.generations_dir(profile);
        // A store has a shelf once something was put on it.
        if profile == Profile::Shelf && !dir.exists() {
            return Ok(Vec::new());
        }
        let mut numbers = Vec::new();
        for name in list_names(&dir)? {
            let number = name
                .strip_suffix(".toml")
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .filter(|n| !(n.len() > 1 && n.starts_with('0')))
                .and_then(|n| n.parse::<u64>().ok())
                .filter(|number| (1..=toml_subset::MAX_INTEGER).contains(number))
                .ok_or_else(|| layout(&dir.join(&name), "世代の記録の名前は <番号>.toml"))?;
            numbers.push(number);
        }
        numbers.sort_unstable();
        Ok(numbers)
    }

    /// 世代の記録を読む。
    pub fn read_generation(
        &self,
        profile: Profile,
        number: u64,
    ) -> Result<(Generation, Sha256Digest)> {
        let path = self.generations_dir(profile).join(format!("{number}.toml"));
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                bail!(ToolError::UnknownGeneration { number })
            }
            Err(err) => return Err(err).context(format!("read {}", path.display())),
        };
        let generation = Generation::parse_canonical(&bytes)?;
        if generation.profile != profile || generation.number != number {
            bail!(layout(&path, "記録の種類か番号がファイルの場所と違う"));
        }
        Ok((generation, Sha256Digest::of(&bytes)))
    }

    /// 今の世代を指す記録を読む。
    pub fn read_pointer(&self, profile: Profile) -> Result<GenerationPointer> {
        let path = self.profile_dir(profile).join(CURRENT);
        let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let pointer = GenerationPointer::parse_canonical(&bytes)?;
        if pointer.profile != profile {
            bail!(layout(&path, "記録の種類がファイルの場所と違う"));
        }
        Ok(pointer)
    }

    /// ID は種類、番号、親の番号と ID も含む。番号の範囲だけで欠落を許さない。
    fn compacted(&self, id: Sha256Digest) -> Result<bool> {
        let path = self.root.join(PROFILES).join(COMPACTED);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(text
                .lines()
                .any(|line| Sha256Digest::parse_text(line) == Some(id))),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err).context(format!("read {}", path.display())),
        }
    }

    fn check_history(&self, target: Generation) -> Result<()> {
        check_ancestry(target, |generation, number| {
            match self.read_generation(generation.profile, number) {
                Ok((parent, _)) => Ok(Some(parent)),
                Err(err)
                    if matches!(
                        err.downcast_ref::<ToolError>(),
                        Some(ToolError::UnknownGeneration { .. })
                    ) && self.compacted(generation.id())? =>
                {
                    Ok(None)
                }
                Err(err) => Err(err),
            }
        })
    }

    /// 今の世代。
    pub fn current(&self, profile: Profile) -> Result<(Generation, Sha256Digest)> {
        let pointer = self.read_pointer(profile)?;
        let (generation, id) = self.read_generation(profile, pointer.number)?;
        if id != pointer.id {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "今の世代",
                expected: pointer.id,
                actual: id,
            });
        }
        Ok((generation, id))
    }

    fn write_generation(&self, generation: &Generation) -> Result<Sha256Digest> {
        let text = generation.to_canonical();
        fsx::publish_new_file(
            &self.generations_dir(generation.profile),
            &format!("{}.toml", generation.number),
            text.as_bytes(),
        )?;
        Ok(Sha256Digest::of(text.as_bytes()))
    }

    /// 棚（いちばん新しいもの）。
    pub fn shelf(&self) -> Result<Option<(Generation, Sha256Digest)>> {
        match self.generation_numbers(Profile::Shelf)?.last() {
            Some(number) => self.read_generation(Profile::Shelf, *number).map(Some),
            None => Ok(None),
        }
    }

    /// 棚に並ぶものを `dirs` のパッケージにする。並んでいるものと同じなら何も変えない。
    pub fn shelve(&self, dirs: &[PathBuf]) -> Result<Value> {
        let _lock = self.lock()?;
        let packages = dirs
            .iter()
            .map(|dir| self.import_locked(dir))
            .collect::<Result<Vec<_>>>()?;
        let old = self.shelf()?;
        let number = old.as_ref().map_or(0, |(old, _)| old.number) + 1;
        let previous = old.as_ref().map(|(old, id)| PreviousGeneration {
            number: old.number,
            id: *id,
        });
        let next = Generation::new(Profile::Shelf, number, previous, packages)?;
        for record in self.package_records(&next)? {
            if record.manifest.layout == Layout::Fhs {
                bail!(ToolError::ShelfLayout {
                    package: record.manifest.name,
                });
            }
        }
        let changed = old.is_none_or(|(old, _)| old.packages != next.packages);
        if changed {
            fs::create_dir_all(self.generations_dir(Profile::Shelf))?;
            self.write_generation(&next)?;
            fsx::sync_dir(&self.profile_dir(Profile::Shelf))?;
            fsx::sync_dir(&self.root.join(PROFILES))?;
        }
        Ok(json!({
            "schema": "kagiroi.pkg.store_shelve.v1",
            "changed": changed,
            "packages": next.packages.iter().map(|p| json!({
                "name": p.name, "version": p.version, "id": p.id.to_text(),
            })).collect::<Vec<_>>(),
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }

    /// 像にある世代の記録 `generation` を持つ。動いているデスクトップは、棚から選んだものを入れた
    /// 世代や、何かを外した世代を自分で組む。番号が同じで違う記録は、像に入らなかった更新のもの。
    fn adopt_checked(&self, generation: &Generation) -> Result<()> {
        let dir = self.generations_dir(generation.profile);
        let name = format!("{}.toml", generation.number);
        let path = dir.join(&name);
        let text = generation.to_canonical();
        match fs::read(&path) {
            Ok(bytes) if bytes == text.as_bytes() => return Ok(()),
            Ok(_) => return fsx::replace_file(&dir, &name, text.as_bytes()),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err).context(format!("read {}", path.display())),
        }
        self.write_generation(generation).map(drop)
    }

    fn write_pointer(&self, pointer: &GenerationPointer) -> Result<()> {
        fsx::replace_file(
            &self.profile_dir(pointer.profile),
            CURRENT,
            pointer.to_canonical().as_bytes(),
        )
    }

    /// 世代を進める: 今の世代から `remove` を除き、`add` を入れた（同じ名前は置き換えた）新しい
    /// 世代を作り、今にする。
    pub fn commit(
        &self,
        profile: Profile,
        add: &[PathBuf],
        remove: &[String],
    ) -> Result<SwitchReport> {
        let _lock = self.lock()?;
        let (current, current_id) = self.current(profile)?;
        // 番号が尽きていれば、新しいパッケージを取り込む前に止める。
        let last = self
            .generation_numbers(profile)?
            .last()
            .copied()
            .unwrap_or(0);
        let number = last
            .checked_add(1)
            .filter(|number| *number <= toml_subset::MAX_INTEGER)
            .ok_or_else(|| layout(&self.generations_dir(profile), "世代の番号が上限に達した"))?;
        let mut packages = current.packages.clone();
        for name in remove {
            let before = packages.len();
            packages.retain(|p| &p.name != name);
            if packages.len() == before {
                bail!(ToolError::NotInGeneration { name: name.clone() });
            }
        }
        let mut added = Vec::new();
        for dir in add {
            let package = self.import_locked(dir)?;
            packages.retain(|p| p.name != package.name);
            packages.push(package.clone());
            added.push(package);
        }
        let next = Generation::new(
            profile,
            number,
            Some(PreviousGeneration {
                number: current.number,
                id: current_id,
            }),
            packages,
        )?;
        if next.packages == current.packages {
            bail!(ToolError::NoChange);
        }
        self.check_generation_packages(&next)?;
        self.check_overlay_with(&next)?;
        check_successor(&current, &current_id, &next)?;
        let id = self.write_generation(&next)?;
        self.write_pointer(&GenerationPointer {
            profile,
            number,
            id,
        })?;
        Ok(SwitchReport {
            profile,
            from: (current.number, current_id),
            to: (number, id),
            created: true,
            added,
            removed: remove.to_vec(),
        })
    }

    /// 戻す: 今の世代が指す前の世代を今にする。新しい世代は作らない。
    pub fn rollback(&self, profile: Profile) -> Result<SwitchReport> {
        let _lock = self.lock()?;
        let (current, current_id) = self.current(profile)?;
        let link = current.previous.ok_or(ToolError::NoPrevious {
            number: current.number,
        })?;
        self.switch_locked(
            profile,
            (current.number, current_id),
            link.number,
            Some(link.id),
        )
    }

    /// 番号を指定して今の世代を変える（戻したあとに進め直すときにも使う）。
    pub fn switch(&self, profile: Profile, number: u64) -> Result<SwitchReport> {
        let _lock = self.lock()?;
        let (current, current_id) = self.current(profile)?;
        self.switch_locked(profile, (current.number, current_id), number, None)
    }

    fn switch_locked(
        &self,
        profile: Profile,
        from: (u64, Sha256Digest),
        number: u64,
        expected: Option<Sha256Digest>,
    ) -> Result<SwitchReport> {
        if number == from.0 {
            bail!(ToolError::NoChange);
        }
        let (target, id) = self.read_generation(profile, number)?;
        if let Some(expected) = expected
            && expected != id
        {
            bail!(kagiroi_pkg_format::Error::GenerationChain {
                reason: "前の世代の ID が記録と違う",
                detail: format!("世代 {number}"),
            });
        }
        // 中身の照合は verify の役目。ここでは説明書き・署名・索引の有無と重ね合わせを確かめる。
        self.check_generation_packages(&target)?;
        self.check_overlay_with(&target)?;
        self.check_history(target)?;
        self.write_pointer(&GenerationPointer {
            profile,
            number,
            id,
        })?;
        Ok(SwitchReport {
            profile,
            from,
            to: (number, id),
            created: false,
            added: Vec::new(),
            removed: Vec::new(),
        })
    }

    /// 像のうち残す世代 `there` に置き場を合わせ、それ以外の世代と専用の中身を消す。
    pub(crate) fn follow_locked(
        &self,
        there: &BTreeMap<(Profile, u64), Generation>,
        current: &[GenerationPointer],
    ) -> Result<Value> {
        // 同じ番号の記録を置き換える前に、像が指す世代と、残す全世代のパッケージを確かめる。
        let mut moves = Vec::new();
        for pointer in current {
            let number = pointer.number;
            let generation = there
                .get(&(pointer.profile, number))
                .ok_or(ToolError::UnknownGeneration { number })?;
            let id = generation.id();
            if id != pointer.id {
                bail!(kagiroi_pkg_format::Error::DigestMismatch {
                    what: "像の今の世代",
                    expected: pointer.id,
                    actual: id,
                });
            }
            if self.read_pointer(pointer.profile)? != *pointer {
                moves.push(pointer);
            }
        }
        let mut manifests = BTreeMap::new();
        let mut compacted = String::new();
        for generation in there.values() {
            self.check_cached_packages(generation, &mut manifests)?;
            if let Some(link) = generation.previous
                && !there.contains_key(&(generation.profile, link.number))
            {
                compacted.push_str(&generation.id().to_text());
                compacted.push('\n');
            }
        }
        for generation in there.values() {
            self.adopt_checked(generation)?;
        }
        let profiles = self.root.join(PROFILES);
        if !compacted.is_empty() || profiles.join(COMPACTED).try_exists()? {
            fsx::replace_file(&profiles, COMPACTED, compacted.as_bytes())?;
        }
        for pointer in moves {
            self.write_pointer(pointer)?;
        }
        let mut generations = 0;
        for profile in Profile::STORED {
            let dir = self.generations_dir(profile);
            for number in self.generation_numbers(profile)? {
                if !there.contains_key(&(profile, number)) {
                    fs::remove_file(dir.join(format!("{number}.toml")))?;
                    generations += 1;
                }
            }
            if !dir.exists() {
                continue;
            }
            fsx::sync_dir(&dir)?;
        }
        let packages = if generations == 0 {
            0
        } else {
            self.sweep(&manifests)?
        };
        Ok(json!({
            "schema": "kagiroi.pkg.store_follow.v1",
            "dropped_generations": generations,
            "dropped_packages": packages,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }

    /// どの世代も指さないパッケージと、その記録、木、中身を消す。消したパッケージの数を返す。
    fn sweep(&self, manifests: &BTreeMap<Sha256Digest, VerifiedManifest>) -> Result<usize> {
        // 同じ排他ロックの下で、残す世代だけを照合した結果を使う。
        let packages = manifests.keys().copied().collect();
        let mut trees = BTreeSet::new();
        let mut objects = BTreeSet::new();
        for record in manifests.values() {
            let digest = record.manifest.tree.expect("canonical manifest has a tree");
            if trees.insert(digest) {
                for entry in self.load_tree(&digest)?.entries() {
                    if let kagiroi_pkg_format::TreeEntryKind::File { sha256, .. } = &entry.kind {
                        objects.insert(*sha256);
                    }
                }
            }
        }
        // What names something goes before what it names.
        let stale = |dir: &str, kept: &BTreeSet<Sha256Digest>| -> Result<Vec<PathBuf>> {
            let dir = self.root.join(dir);
            if !dir.exists() {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            for name in list_names(&dir)? {
                let path = dir.join(&name);
                let digest = Sha256Digest::parse_store_name(&name)
                    .ok_or_else(|| layout(&path, "名前は sha256-<16 進>"))?;
                if !kept.contains(&digest) {
                    out.push(path);
                }
            }
            Ok(out)
        };
        let gone = stale(PACKAGES, &packages)?;
        for path in &gone {
            fs::remove_dir_all(path)?;
        }
        for path in stale(crate::gate::GATES, &packages)? {
            fs::remove_dir_all(path)?;
        }
        for path in stale(TREES, &trees)? {
            fs::remove_file(path)?;
        }
        let stored = self.objects();
        for sha256 in stored.list()? {
            if !objects.contains(&sha256) {
                fs::remove_file(stored.path(&sha256))?;
            }
        }
        Ok(gone.len())
    }

    /// 今の世代の中身。
    pub fn list(&self, profile: Profile) -> Result<Value> {
        let (generation, id) = self.current(profile)?;
        let mut packages = Vec::new();
        for package in &generation.packages {
            let record = self.load_manifest_record(&package.id)?;
            let manifest = record.manifest;
            let tree = manifest.tree.expect("canonical manifest has a tree");
            packages.push(json!({
                "name": manifest.name,
                "version": manifest.version,
                "kind": manifest.kind.as_str(),
                "layout": manifest.layout.as_str(),
                "runtime": manifest.runtime.as_str(),
                "arch": manifest.arch.as_str(),
                "id": package.id.to_text(),
                "tree": format!("{TREES}/{}", tree.to_store_name()),
                "signed": record.signer != Signer::None,
                "signer": record.signer.as_str(),
                "setuid": manifest.caps.setuid,
                "commands": manifest.entries.iter().filter_map(|e| e.command.clone().map(|c| json!({"command": c, "path": e.path}))).collect::<Vec<_>>(),
                "apps": manifest.entries.iter().filter_map(|e| e.app.clone().map(|a| json!({"app": a, "path": e.path, "icon": e.icon}))).collect::<Vec<_>>(),
            }));
        }
        Ok(json!({
            "schema": "kagiroi.pkg.store_list.v1",
            "profile": profile.as_str(),
            "generation": generation.number,
            "id": id.to_text(),
            "packages": packages,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }

    /// 世代の一覧。
    pub fn generations(&self, profile: Profile) -> Result<Value> {
        let current = self.read_pointer(profile)?;
        let mut items = Vec::new();
        for number in self.generation_numbers(profile)? {
            let (generation, id) = self.read_generation(profile, number)?;
            items.push(json!({
                "number": number,
                "id": id.to_text(),
                "previous": generation.previous.map(|p| p.number),
                "current": number == current.number,
                "packages": generation.packages.iter().map(|p| format!("{} {}", p.name, p.version)).collect::<Vec<_>>(),
            }));
        }
        Ok(json!({
            "schema": "kagiroi.pkg.store_generations.v1",
            "profile": profile.as_str(),
            "generations": items,
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }
}

#[cfg(test)]
mod init_tests {
    use super::*;

    #[test]
    fn interrupted_publication_restores_the_empty_directory() {
        for fail_at in STORE_DIRS.into_iter().chain([LOCK_FILE, STORE_FILE]) {
            let root = tempfile::tempdir().unwrap();
            let stage = fsx::TempDir::new_in(root.path(), "store").unwrap();
            Store::init_in(stage.path(), Arch::Aarch64, &[], &[]).unwrap();
            let missing = stage.path().join(fail_at);
            let saved = stage.path().join("unavailable");
            fs::rename(&missing, &saved).unwrap();
            let result = publish_in_empty_dir(root.path(), stage.path());
            assert!(result.is_err(), "{fail_at}");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1, "{fail_at}");
            fs::rename(&saved, &missing).unwrap();
            publish_in_empty_dir(root.path(), stage.path()).unwrap();
            drop(stage);
            Store::open(root.path()).unwrap().verify().unwrap();
        }
    }
}
