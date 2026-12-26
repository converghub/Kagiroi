//! 中身のファイルを、中身の SHA-256 で名前を付けて置く場所（`objects/sha256-<16 進>`）。
//!
//! 木は本物のフォルダーとして置かず、索引（木の符号化そのもの）と、ここに置いた中身で持つ。
//! 名前は中身だけで決まるので、大文字と小文字を区別しないファイルシステムでも、大文字と
//! 小文字だけが違うパスの木を置ける。同じ中身は 1 つだけ置く。置いた中身は読み取り専用（0444）。
use crate::error::ToolError;
use crate::fsx;
use anyhow::{Context, Result, bail};
use kagiroi_pkg_format::Sha256Digest;
use sha2::{Digest as _, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// 中身の置き場。
#[derive(Debug, Clone)]
pub struct Objects {
    dir: PathBuf,
}

pub(crate) fn check_size(sha256: &Sha256Digest, expected: u64, actual: u64) -> Result<()> {
    if expected != actual {
        bail!(ToolError::ObjectSizeMismatch {
            sha256: sha256.to_text(),
            expected,
            actual,
        });
    }
    Ok(())
}

/// 出力に使ったバイト列を、その場で数えて照合する。検査のために入力を開き直さない。
pub(crate) struct HashingReader<R> {
    reader: R,
    hash: Sha256,
    bytes: u64,
}

impl<R: Read> HashingReader<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            hash: Sha256::new(),
            bytes: 0,
        }
    }

    pub(crate) fn finish(self) -> (u64, Sha256Digest) {
        (self.bytes, Sha256Digest(self.hash.finalize().into()))
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.reader.read(buf)?;
        self.hash.update(&buf[..n]);
        self.bytes += n as u64;
        Ok(n)
    }
}

fn copy_and_hash(reader: impl Read, out: &mut impl Write) -> Result<(u64, Sha256Digest)> {
    let mut source = HashingReader::new(reader);
    std::io::copy(&mut source, out)?;
    Ok(source.finish())
}

/// 読み取り元から大きさと SHA-256 を求める。
pub fn hash_reader(reader: impl Read) -> Result<(u64, Sha256Digest)> {
    copy_and_hash(reader, &mut std::io::sink())
}

/// ファイルの大きさと SHA-256。
pub fn hash_file(path: &Path) -> Result<(u64, Sha256Digest)> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    hash_reader(BufReader::new(file))
}

impl Objects {
    /// 置き場を開く（無ければ作る）。
    pub fn create(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("mkdir {}", dir.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    /// あるはずの置き場を開く。
    pub fn open(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, sha256: &Sha256Digest) -> PathBuf {
        self.dir.join(sha256.to_store_name())
    }

    pub fn contains(&self, sha256: &Sha256Digest) -> bool {
        fs::symlink_metadata(self.path(sha256)).is_ok()
    }

    /// 読み取り元の中身を置く。一時の名前で書いて `fsync` し、決まった名前に `hard_link` する
    /// （もうあれば同じ中身なので一時のものを消す）。
    pub fn put(&self, reader: &mut dyn Read) -> Result<(u64, Sha256Digest)> {
        let temp = self.dir.join(fsx::temp_name("object"));
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&temp)
            .with_context(|| format!("create {}", temp.display()))?;
        let result = (|| -> Result<(u64, Sha256Digest)> {
            let result = copy_and_hash(reader, &mut out)?;
            out.set_permissions(fs::Permissions::from_mode(0o444))?;
            out.sync_all()?;
            Ok(result)
        })();
        let (size, sha256) = match result {
            Ok(value) => value,
            Err(err) => {
                let _ = fs::remove_file(&temp);
                return Err(err);
            }
        };
        let target = self.path(&sha256);
        let linked = fs::hard_link(&temp, &target);
        fs::remove_file(&temp)?;
        match linked {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::AlreadyExists => self.verify(&sha256, size)?,
            Err(err) => {
                return Err(err).context(format!("link {}", target.display()));
            }
        }
        Ok((size, sha256))
    }

    pub fn put_bytes(&self, mut bytes: &[u8]) -> Result<(u64, Sha256Digest)> {
        self.put(&mut bytes)
    }

    /// 中身を開く。
    pub fn open_object(&self, sha256: &Sha256Digest) -> Result<File> {
        File::open(self.path(sha256)).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                anyhow::Error::from(ToolError::ObjectMissing {
                    sha256: sha256.to_text(),
                })
            } else {
                anyhow::Error::from(err)
            }
        })
    }

    /// 像や起動用の書庫に書いたバイト列を照合する。長すぎる場合も余分な 1 バイトまでで止める。
    pub(crate) fn copy_verified(
        &self,
        sha256: &Sha256Digest,
        size: u64,
        out: &mut impl Write,
    ) -> Result<u64> {
        let source = self.open_object(sha256)?.take(size.saturating_add(1));
        let (written, actual) = copy_and_hash(source, out)?;
        if written != size || actual != *sha256 {
            bail!(ToolError::ContentChanged {
                path: self.path(sha256).display().to_string(),
            });
        }
        Ok(written)
    }

    /// 生成処理に渡す前に中身を照合する。
    pub fn read(&self, sha256: &Sha256Digest) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.open_object(sha256)?.read_to_end(&mut out)?;
        let actual = Sha256Digest::of(&out);
        if actual != *sha256 {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "中身のファイル",
                expected: *sha256,
                actual,
            });
        }
        Ok(out)
    }

    /// 中身の先頭を読む。
    pub fn read_head(&self, sha256: &Sha256Digest, len: usize) -> Result<Vec<u8>> {
        let mut file = self.open_object(sha256)?;
        let mut head = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            let n = file.read(&mut head[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        head.truncate(filled);
        Ok(head)
    }

    /// 中身が名前と大きさに合うことを、計算し直して確かめる。
    pub fn verify(&self, sha256: &Sha256Digest, size: u64) -> Result<()> {
        let actual = self.verify_digest(sha256)?;
        check_size(sha256, size, actual)
    }

    pub(crate) fn verify_digest(&self, sha256: &Sha256Digest) -> Result<u64> {
        let (actual_size, actual) = hash_reader(BufReader::new(self.open_object(sha256)?))?;
        if actual != *sha256 {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "中身のファイル",
                expected: *sha256,
                actual,
            });
        }
        Ok(actual_size)
    }

    /// ほかの置き場から中身を写す（もうあれば写さない）。写したものは計算し直して確かめる。
    pub fn copy_from(&self, other: &Objects, sha256: &Sha256Digest, size: u64) -> Result<()> {
        if self.contains(sha256) {
            return self.verify(sha256, size);
        }
        let mut source = BufReader::new(other.open_object(sha256)?);
        let (actual_size, actual) = self.put(&mut source)?;
        if actual != *sha256 {
            bail!(kagiroi_pkg_format::Error::DigestMismatch {
                what: "写した中身のファイル",
                expected: *sha256,
                actual,
            });
        }
        check_size(sha256, size, actual_size)
    }

    /// 置いてある中身の名前（`.` で始まる一時の名前は除く）。
    pub fn list(&self) -> Result<Vec<Sha256Digest>> {
        let mut out = Vec::new();
        for item in fs::read_dir(&self.dir)? {
            let item = item?;
            let name = item.file_name();
            let Some(name) = name.to_str() else {
                bail!(ToolError::StoreLayout {
                    path: item.path().display().to_string(),
                    reason: "UTF-8 でない名前",
                });
            };
            if name.starts_with('.') {
                continue;
            }
            let digest =
                Sha256Digest::parse_store_name(name).ok_or_else(|| ToolError::StoreLayout {
                    path: item.path().display().to_string(),
                    reason: "中身の名前は sha256-<16 進>",
                })?;
            out.push(digest);
        }
        out.sort();
        Ok(out)
    }
}
