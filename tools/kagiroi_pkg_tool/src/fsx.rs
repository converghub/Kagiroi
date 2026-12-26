//! 途中で止まっても壊れない書き方の部品。
//!
//! - 新しいファイルは、一時の名前で書いて `fsync` してから、決まった名前に結び付ける。
//!   上書きしてよいもの（今の世代を指す記録）は `rename`、上書きしてはいけないもの（世代の記録）は
//!   `hard_link`（あれば失敗する）を使う。
//! - フォルダーは、一時の場所で中身を全部書いて `fsync` してから既存名を置換せずに移す。
//! - 名前を結び付けたあと、親のフォルダーを `fsync` する。
//!
//! macOS の `fsync` は記憶装置のキャッシュまでは書き出さない（`F_FULLFSYNC` は使っていない）。
//! ホストの道具としてはこれで足りるとし、ゲストの pkgd は StorageOS の決まりで同じ順序を守る。
use anyhow::{Context, Result};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// `Path::parent("name")` は空のパスを返す。作成時も公開後の fsync も同じ場所を使う。
pub(crate) fn output_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn output_exists(path: &Path) -> crate::error::ToolError {
    crate::error::ToolError::OutputExists {
        path: path.display().to_string(),
    }
}

pub(crate) fn ensure_absent(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(_) => anyhow::bail!(output_exists(path)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("stat {}", path.display())),
    }
}

/// 同じフォルダーの中で重ならない一時の名前。
pub fn temp_name(stem: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!(".{stem}.tmp-{}-{n}-{nanos}", std::process::id())
}

/// フォルダーを `fsync` する。
pub fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("fsync {}", path.display()))
}

/// 書き出しと検証を済ませたファイルだけを公開する。途中のエラーでは一時領域ごと
/// 片付け、書いている間に別の出力ができても hard_link で上書きを防ぐ。
pub(crate) fn write_output<T>(
    target: &Path,
    mode: u32,
    write: impl FnOnce(&mut File, &Path) -> Result<T>,
) -> Result<T> {
    ensure_absent(target)?;
    let parent = output_parent(target);
    let stage = TempDir::new_in(parent, "output")?;
    let path = stage.path().join("data");
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&path)
        .with_context(|| format!("create {}", path.display()))?;
    let result = write(&mut file, &path)?;
    file.sync_all()
        .with_context(|| format!("fsync {}", path.display()))?;
    match fs::hard_link(&path, target) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::bail!(output_exists(target))
        }
        Err(err) => return Err(err).with_context(|| format!("link {}", target.display())),
    }
    drop(file);
    drop(stage);
    sync_dir(parent)?;
    Ok(result)
}

/// 新しいファイルを書いて `fsync` する。もうあれば失敗する。
pub fn write_new_file(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("write {}", path.display()))?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.sync_all()
        .with_context(|| format!("fsync {}", path.display()))
}

/// `dir/name` を中身 `bytes` で置き換える（`rename` は不可分）。
pub fn replace_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let stage = TempDir::new_in(dir, "replace")?;
    let temp = stage.path().join("data");
    write_new_file(&temp, bytes, 0o644)?;
    let target = dir.join(name);
    fs::rename(&temp, &target)
        .with_context(|| format!("rename {} -> {}", temp.display(), target.display()))?;
    drop(stage);
    sync_dir(dir)
}

/// `dir/name` を中身 `bytes` で作る。もうあれば失敗する（`hard_link` は既存を上書きしない）。
pub fn publish_new_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    write_output(&dir.join(name), 0o444, |out, _| {
        out.write_all(bytes)?;
        out.set_permissions(fs::Permissions::from_mode(0o444))?;
        Ok(())
    })
}

/// 存在確認と移動を分けると、その間に作られたファイルや空ディレクトリを
/// 通常の rename が置換する。非置換の指定が使えない場合は、出力を止める。
/// 別の出力が先に名前を取ったときだけ `false` を返す。
pub(crate) fn rename_if_absent(temp: &Path, target: &Path) -> Result<bool> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    match renameat_with(CWD, temp, CWD, target, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(true),
        Err(Errno::EXIST | Errno::NOTEMPTY) => Ok(false),
        Err(err) => Err(std::io::Error::from(err))
            .with_context(|| format!("rename {} -> {}", temp.display(), target.display())),
    }
}

pub(crate) fn rename_new(temp: &Path, target: &Path) -> Result<()> {
    if !rename_if_absent(temp, target)? {
        anyhow::bail!(output_exists(target));
    }
    Ok(())
}

/// 一時の場所で書き終えたフォルダーを決まった名前にする。もうあれば失敗する。
pub fn publish_dir(temp: &Path, target: &Path) -> Result<()> {
    rename_new(temp, target)?;
    sync_dir(output_parent(target))
}

/// 一時のフォルダー。落とすと消す（書き終えて `publish_dir` したものは、もうここに無い）。
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new_in(parent: &Path, stem: &str) -> Result<Self> {
        let path = parent.join(temp_name(stem));
        fs::create_dir(&path).with_context(|| format!("mkdir {}", path.display()))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
