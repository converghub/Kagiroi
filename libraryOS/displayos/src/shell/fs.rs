use crate::drivers::framebuffer;
use abi::namespace::NamespaceId;
use core::str;
use core::sync::atomic::{AtomicUsize, Ordering};
use heapless::String as HString;
use kagiroi_compat_rt::storage_client;
use libos_common::Error;
use libos_common::fs::{FileSystem, GlobalLogFileSystem, O_CREATE, O_TRUNC, O_WRITE, global_fs};

pub(crate) const FS_NAME_CAP: usize = 48;
pub(crate) const FS_DATA_CAP: usize = 512;

pub(crate) type FsName = HString<{ FS_NAME_CAP }>;
pub(crate) type FsData = HString<{ FS_DATA_CAP }>;

pub(crate) fn ramfs() -> &'static GlobalLogFileSystem {
    global_fs()
}

static LOGFS_TRACE_RAMDISK_WRITE_AT: AtomicUsize = AtomicUsize::new(0);
static LOGFS_TRACE_RAMDISK_READ_INTO: AtomicUsize = AtomicUsize::new(0);

#[inline(always)]
fn logfs_hotpath_sample(counter: &AtomicUsize) -> Option<usize> {
    let count = counter.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    if count <= 4 || count.is_power_of_two() {
        Some(count)
    } else {
        None
    }
}

pub(crate) fn logfs_trace(msg: &str) {
    if msg == "ramdisk:write_at" {
        if let Some(count) = logfs_hotpath_sample(&LOGFS_TRACE_RAMDISK_WRITE_AT) {
            crate::serial_println!("[LOGFS] {} count={}", msg, count);
        }
        return;
    }
    if msg == "ramdisk:read_into" {
        if let Some(count) = logfs_hotpath_sample(&LOGFS_TRACE_RAMDISK_READ_INTO) {
            crate::serial_println!("[LOGFS] {} count={}", msg, count);
        }
        return;
    }
    crate::serial_println!("[LOGFS] {}", msg);
}

pub(crate) fn shell_fs_clear() {
    crate::serial_println!("[FS] clear start");
    storage_client::wait_guard_stats_log("fs_clear_pre");
    ramfs().clear();
    storage_client::wait_guard_stats_log("fs_clear_post");
    crate::serial_println!("[FS] clear done");
    framebuffer::write_str("ファイルをすべて消しました。\n");
}

pub(crate) fn shell_fs_write(name: &FsName, data: &FsData) -> Result<(), Error> {
    crate::serial_println!("[FS] write start name={} len={}", name.as_str(), data.len());
    match ramfs().write_all(name.as_str(), data.as_str().as_bytes()) {
        Ok(()) => {
            crate::serial_println!("[FS] write ok name={}", name.as_str());
            framebuffer::write_str(&alloc::format!("{} に書きました。\n", name.as_str()));
            Ok(())
        }
        Err(Error::PermissionDenied) => {
            crate::serial_println!("[FS] write err name={} err=PermissionDenied", name.as_str());
            crate::shell::commands::fail(
                "fs",
                &alloc::format!("{} に書く権限がありません", name.as_str()),
            );
            Err(Error::PermissionDenied)
        }
        Err(err) => {
            crate::serial_println!("[FS] write err name={} err={:?}", name.as_str(), err);
            crate::shell::commands::fail(
                "fs",
                &alloc::format!("{} に書けませんでした", name.as_str()),
            );
            Err(err)
        }
    }
}

/// Writes what a command printed to the file of `target` (`> <name>`),
/// or adds it (`>>`), without the terminal's control sequences. What the
/// block says of it, or why it was not written.
pub(crate) fn write_output(
    target: &crate::shell::pipe::Target,
    text: &str,
) -> Result<alloc::string::String, alloc::string::String> {
    use crate::shell::pipe::{WRITE_MAX, without_escapes, written_words};
    let clean = without_escapes(text);
    let mut bytes = if target.append {
        ramfs().read_all(target.name.as_str()).unwrap_or_default()
    } else {
        alloc::vec::Vec::new()
    };
    if bytes.len() + clean.len() > WRITE_MAX {
        return Err(alloc::format!(
            "{} に書く出力が {} KiB を超えるので、書きませんでした",
            target.name,
            WRITE_MAX / 1024
        ));
    }
    bytes.extend_from_slice(clean.as_bytes());
    match ramfs().write_all(target.name.as_str(), &bytes) {
        Ok(()) => Ok(written_words(target, clean.lines().count())),
        Err(Error::PermissionDenied) => {
            Err(alloc::format!("{} に書く権限がありません", target.name))
        }
        Err(_) => Err(alloc::format!("{} に書けませんでした", target.name)),
    }
}

pub(crate) fn shell_fs_cat(name: &FsName) {
    crate::serial_println!("[FS] cat start name={}", name.as_str());
    match ramfs().read_all(name.as_str()) {
        Ok(bytes) => {
            crate::serial_println!("[FS] cat ok name={} len={}", name.as_str(), bytes.len());
            framebuffer::write_str(name.as_str());
            framebuffer::write_str(" -> \n");
            match str::from_utf8(bytes.as_slice()) {
                Ok(text) => {
                    framebuffer::write_str(text);
                    if !text.ends_with('\n') {
                        framebuffer::write_char('\n');
                    }
                }
                Err(_) => framebuffer::write_str("（文字でない中身）\n"),
            }
        }
        Err(Error::PermissionDenied) => {
            crate::serial_println!("[FS] cat err name={} err=PermissionDenied", name.as_str());
            crate::shell::commands::fail(
                "fs",
                &alloc::format!("{} を読む権限がありません", name.as_str()),
            );
        }
        Err(err) => {
            crate::serial_println!("[FS] cat err name={} err={:?}", name.as_str(), err);
            crate::shell::commands::fail("fs", &alloc::format!("{} はありません", name.as_str()));
        }
    }
}

/// `fs cat -n <name>` and `fs cat <name>:<from>-<to>`: the file's lines in
/// `range` (all of them without one), each after its number. The numbers
/// are faint in the terminal and plain where the output goes into a pipe.
pub(crate) fn shell_fs_cat_lines(name: &FsName, range: Option<super::cat_lines::LineRange>) {
    crate::serial_println!("[FS] cat lines name={}", name.as_str());
    let said = match ramfs().read_all(name.as_str()) {
        Ok(bytes) => match str::from_utf8(bytes.as_slice()) {
            Ok(text) => super::cat_lines::numbered(text, range, !super::pipe::capturing()),
            Err(_) => Err(alloc::string::String::from("文字でないので行がありません")),
        },
        Err(Error::PermissionDenied) => {
            crate::shell::commands::fail(
                "fs",
                &alloc::format!("{} を読む権限がありません", name.as_str()),
            );
            return;
        }
        Err(err) => {
            crate::serial_println!("[FS] cat err name={} err={:?}", name.as_str(), err);
            crate::shell::commands::fail("fs", &alloc::format!("{} はありません", name.as_str()));
            return;
        }
    };
    match said {
        Ok(lines) => framebuffer::write_str(&lines),
        Err(why) => crate::shell::commands::fail("fs", &alloc::format!("{}: {why}", name.as_str())),
    }
}

pub(crate) fn run_fs_acl_demo(ns_raw: u32) {
    if ns_raw == 0 {
        crate::shell::commands::fail("fs", "acltest には spawn した名前空間が要ります");
        crate::serial_println!("[FS] acltest skipped: no namespace available");
        return;
    }

    let fs_ns = NamespaceId::new(ns_raw);
    let fs = ramfs();
    let allow_path = "logs/acltest-demo.txt";
    match fs.open_for_namespace(allow_path, O_CREATE | O_TRUNC | O_WRITE, fs_ns) {
        Ok(fd) => {
            let payload = b"[acltest] allowed\n";
            match fs.write(fd, payload) {
                Ok(wrote) if wrote == payload.len() => {
                    crate::serial_println!("[FS] write ok path={} ns={:08X}", allow_path, ns_raw);
                }
                Ok(_) => {
                    crate::serial_println!(
                        "[FS] write err path={} err=ShortWrite ns={:08X}",
                        allow_path,
                        ns_raw
                    );
                }
                Err(err) => {
                    crate::serial_println!(
                        "[FS] write err path={} err={:?} ns={:08X}",
                        allow_path,
                        err,
                        ns_raw
                    );
                }
            }
            let _ = fs.close(fd);
        }
        Err(err) => {
            crate::shell::commands::fail("fs", "acltest: 許された道を開けませんでした");
            crate::serial_println!(
                "[FS] acltest allow open failed path={} err={:?} ns={:08X}",
                allow_path,
                err,
                ns_raw
            );
            return;
        }
    }

    let deny_path = "secret/forbidden.txt";
    match fs.open_for_namespace(deny_path, O_CREATE | O_TRUNC | O_WRITE, fs_ns) {
        Err(Error::PermissionDenied) => {
            crate::serial_println!(
                "[FS] write err path={} err=PermissionDenied ns={:08X}",
                deny_path,
                ns_raw
            );
            framebuffer::write_str("acltest: 思ったとおり PermissionDenied でした。\n");
        }
        Err(err) => {
            crate::shell::commands::fail("fs", "acltest: 思わぬ誤りです");
            crate::serial_println!(
                "[FS] acltest deny unexpected err path={} err={:?} ns={:08X}",
                deny_path,
                err,
                ns_raw
            );
        }
        Ok(fd) => {
            let _ = fs.close(fd);
            crate::shell::commands::fail("fs", "acltest: PermissionDenied のはずが通りました");
            crate::serial_println!(
                "[FS] acltest deny unexpectedly succeeded path={} ns={:08X}",
                deny_path,
                ns_raw
            );
        }
    }

    // Clean up demo artifact to keep RAM FS tidy.
    let _ = fs.remove_for_namespace(fs_ns, allow_path);
}

/// How `fs` is used: what stands behind its name, one form a line.
pub(crate) const FS_FORMS: &str = "<ls|write|import|cat|rm|clear|acltest> ...
fs ls
fs write <name> <text...>
fs import begin NAME BYTES SHA256 | chunk OFFSET HEX | finish | cancel
fs cat <name>
fs cat -n <name>          （すべての行に番号を付ける）
fs cat <name>:<line>      （その 1 行を番号付きで）
fs cat <name>:<from>-<to> （その範囲を番号付きで）
fs rm <name>
fs clear
fs acltest";

/// How `fs import` is used.
pub(crate) const FS_IMPORT_FORM: &str =
    "import begin NAME BYTES SHA256 | chunk OFFSET HEX | finish | cancel";

/// Why `fs import` did nothing.
pub(crate) enum ImportRefused {
    /// The words are not one of its forms.
    Misused,
    /// It could not, for this reason.
    Failed(&'static str),
}

/// Keep incomplete transfers out of the filesystem. Replaying a chunk at
/// the same offset is harmless only when it contains exactly the same bytes.
struct Import {
    namespace: NamespaceId,
    name: FsName,
    len: usize,
    digest: [u8; 32],
    data: alloc::vec::Vec<u8>,
}

static IMPORT: crate::util::sync::Mutex<Option<Import>> = crate::util::sync::Mutex::new(None);

fn decode_hex(chars: &[char], out: &mut [u8]) -> Option<()> {
    if chars.len() != out.len() * 2 {
        return None;
    }
    for (pair, byte) in chars.chunks_exact(2).zip(out) {
        *byte = (pair[0].to_digit(16)? * 16 + pair[1].to_digit(16)?) as u8;
    }
    Some(())
}

impl Import {
    fn chunk(&mut self, offset: usize, hex: &[char]) -> bool {
        if hex.is_empty() || hex.len() % 2 != 0 || hex.len() > 512 {
            return false;
        }
        let mut bytes = [0u8; 256];
        let bytes = &mut bytes[..hex.len() / 2];
        let Some(end) = offset.checked_add(bytes.len()) else {
            return false;
        };
        if end > self.len || decode_hex(hex, bytes).is_none() {
            return false;
        }
        if offset == self.data.len() {
            self.data.extend_from_slice(bytes);
            true
        } else {
            self.data.get(offset..end) == Some(&*bytes)
        }
    }
}

pub(crate) fn import_command(args: &[&[char]]) -> Result<&'static str, ImportRefused> {
    use ImportRefused::{Failed, Misused};
    use sha2::{Digest, Sha256};
    let Ok(config) = kagiroi_compat_rt::exo_namespace_query(0) else {
        return Err(Failed("シェルの名前空間がわかりません"));
    };
    let namespace = config.fs;
    if namespace.is_unbound() {
        return Err(Failed("シェルのファイルの名前空間が決まっていません"));
    }
    let mut slot = IMPORT.lock();
    if slot
        .as_ref()
        .is_some_and(|active| active.namespace != namespace)
    {
        return Err(Failed("ほかの名前空間が取り込み中です"));
    }
    let word = |token: &[char], text: &str| token.iter().copied().eq(text.chars());
    match args {
        [cmd, name, size, hash] if word(cmd, "begin") => {
            let Ok(name) = name
                .iter()
                .copied()
                .collect::<alloc::string::String>()
                .parse::<FsName>()
            else {
                return Err(Failed("名前に使えない文字があります"));
            };
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                || matches!(name.as_str(), "." | "..")
            {
                return Err(Failed("名前に使えない文字があります"));
            }
            let Some(len) = size.iter().try_fold(0usize, |v, c| {
                v.checked_mul(10)?.checked_add(c.to_digit(10)? as usize)
            }) else {
                return Err(Failed("大きさは数で書きます"));
            };
            let mut digest = [0; 32];
            if size.is_empty() || len > 65536 || decode_hex(hash, &mut digest).is_none() {
                return Err(Failed("大きさ（65536 まで）か SHA-256 が違います"));
            }
            if let Some(active) = slot.as_ref() {
                return if active.name == name && active.len == len && active.digest == digest {
                    Ok("取り込みを続けます。\n")
                } else {
                    Err(Failed("ほかの取り込みが進んでいます"))
                };
            }
            let mut data = alloc::vec::Vec::new();
            if data.try_reserve_exact(len).is_err() {
                return Err(Failed("メモリが足りません"));
            }
            *slot = Some(Import {
                namespace,
                name,
                len,
                digest,
                data,
            });
            Ok("取り込みを始めました。\n")
        }
        [cmd, at, hex] if word(cmd, "chunk") => {
            let offset = at.iter().try_fold(0usize, |v, c| {
                v.checked_mul(10)?.checked_add(c.to_digit(10)? as usize)
            });
            if !at.is_empty()
                && offset
                    .zip(slot.as_mut())
                    .is_some_and(|(n, u)| u.chunk(n, hex))
            {
                Ok("断片を受け取りました。\n")
            } else {
                Err(Failed("断片が合いません"))
            }
        }
        [cmd] if word(cmd, "cancel") => {
            *slot = None;
            Ok("取り込みをやめました。\n")
        }
        [cmd] if word(cmd, "finish") => {
            let Some(upload) = slot.as_ref() else {
                return Err(Failed("進んでいる取り込みがありません"));
            };
            if upload.len != upload.data.len() || Sha256::digest(&upload.data)[..] != upload.digest
            {
                return Err(Failed("取り込みが途中か、SHA-256 が合いません"));
            }
            let fs = ramfs();
            match fs.create_or_verify_for_namespace(namespace, upload.name.as_str(), &upload.data) {
                Ok(true) => {}
                Ok(false) => return Err(Failed("同じ名前のファイルがあります")),
                Err(_) => return Err(Failed("書き込めませんでした")),
            }
            if !fs
                .read_all_for_namespace(namespace, upload.name.as_str())
                .is_ok_and(|bytes| bytes == upload.data)
            {
                return Err(Failed("読み戻しが合いません"));
            }
            *slot = None;
            Ok("取り込みを確かめました。\n")
        }
        _ => Err(Misused),
    }
}
