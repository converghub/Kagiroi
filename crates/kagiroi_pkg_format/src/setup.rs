//! 入れるときの準備の宣言。
//!
//! パッケージのスクリプトは実行しない。Debian の maintainer script や今の rootfs の作り方が
//! していたことのうち要るものは、決まった種類の宣言だけで表す。宣言から実際のファイル
//! （`/etc/passwd` の行、決まった許可のフォルダー、キャッシュなど）を作るのは道具の側
//! （ホストの `kagiroi-pkg`、後でゲストの pkgd）で、同じ宣言からはいつも同じ結果を作る。
//!
//! 宣言は `layout = "fhs"` のパッケージだけが書ける（Linux の根に効くものなので）。
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// 利用者の追加（`/etc/passwd` の 1 行）。パスワードの欄はいつも `x`（`shadow` は作らない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDecl {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
}

/// グループの追加（`/etc/group` の 1 行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDecl {
    pub name: String,
    pub gid: u32,
    pub members: Vec<String>,
}

/// 決まった許可のフォルダーか空のファイル（`/dev/shm` の `1777`、`/root` の `0700` など）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModeDecl {
    pub path: String,
    pub mode: u32,
}

word_enum!(
    /// 根の全体から作るもの。どれも、根の中のファイルだけを入力にする。
    Generator {
        CaBundle = "ca-bundle",
        MimeDatabase = "mime-database",
        FontconfigCache = "fontconfig-cache",
        LdCache = "ld-cache",
        GdkPixbufLoaders = "gdk-pixbuf-loaders",
        GlibSchemas = "glib-schemas",
    }
);

/// 準備の宣言の全部。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setup {
    /// 名前の順。
    pub users: Vec<UserDecl>,
    /// 名前の順。
    pub groups: Vec<GroupDecl>,
    /// パスの順。
    pub dirs: Vec<ModeDecl>,
    /// パスの順。
    pub empty_files: Vec<ModeDecl>,
    /// 名前の順、重複なし。
    pub generate: Vec<Generator>,
    /// 書き込みの印を付けないファイル（パスの順、重複なし）。木のハッシュは許可を持たないので、
    /// 読み取り専用（0444、実行できるものは 0555）はここで宣言する。説明書きの一部なので
    /// パッケージの ID に入る。
    pub readonly: Vec<String>,
}

/// 置くときのファイルの許可。通常は 0644（実行できるものは 0755）。読み取り専用の宣言があれば
/// 書き込みの印を外し（0444・0555）、setuid・setgid の宣言があればその印を足す。rootfs を組む側と、
/// 置き場のディスクの像からパスを引く側（ゲスト）が同じ決まりで使う。
pub fn file_mode(executable: bool, readonly: bool, setuid: bool, setgid: bool) -> u32 {
    let mut mode = if executable { 0o755 } else { 0o644 };
    if readonly {
        mode &= !0o222;
    }
    if setuid {
        mode |= 0o4000;
    }
    if setgid {
        mode |= 0o2000;
    }
    mode
}

impl Setup {
    pub fn is_empty(&self) -> bool {
        !self.has_install_steps() && self.readonly.is_empty()
    }

    /// 入れるときの準備（利用者・グループ・フォルダー・空のファイル・生成）があるか。
    /// 読み取り専用の宣言は準備ではなく許可の話なので入れない（どの layout でも書ける）。
    pub fn has_install_steps(&self) -> bool {
        !(self.users.is_empty()
            && self.groups.is_empty()
            && self.dirs.is_empty()
            && self.empty_files.is_empty()
            && self.generate.is_empty())
    }
}

/// 利用者とグループの名前: 小文字か `_` で始まり、小文字・数字・`_`・`-` が続く。32 文字まで。
pub fn account_name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && matches!(bytes[0], b'a'..=b'z' | b'_')
        && bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// `/etc/passwd` に書くパス: `/` で始まり、`:`・制御文字・`.`・`..`・空の区切りを含まない。
pub fn passwd_path_ok(path: &str) -> bool {
    if path == "/" {
        return true;
    }
    path.len() <= 256
        && path.starts_with('/')
        && !path.contains(':')
        && !path.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}')
        && path[1..]
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
}

/// 利用者の説明の欄: 64 文字まで、`:`・`,` 以外の制御文字なし。
pub fn gecos_ok(text: &str) -> bool {
    text.chars().count() <= 64
        && !text.contains(':')
        && !text.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}')
}

/// 8 進の 3〜4 桁の許可を読む。`max` を超えるものは断る。
pub fn parse_mode(text: &str, max: u32) -> Option<u32> {
    if !(3..=4).contains(&text.len()) || !text.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        return None;
    }
    let mode = u32::from_str_radix(text, 8).ok()?;
    (mode <= max).then_some(mode)
}

/// 許可を 8 進の 4 桁で書く（`0755`、`1777`）。
pub fn mode_text(mode: u32) -> String {
    let mut out = String::with_capacity(4);
    for shift in [9, 6, 3, 0] {
        out.push(char::from(b'0' + ((mode >> shift) & 7) as u8));
    }
    out
}

/// `/etc/passwd` の中身。番号、名前の順に並べる。
pub fn passwd_text(users: &[UserDecl]) -> String {
    let mut sorted: Vec<&UserDecl> = users.iter().collect();
    sorted.sort_by(|a, b| (a.uid, &a.name).cmp(&(b.uid, &b.name)));
    let mut out = String::new();
    for user in sorted {
        out.push_str(&user.name);
        out.push_str(":x:");
        out.push_str(&user.uid.to_string());
        out.push(':');
        out.push_str(&user.gid.to_string());
        out.push(':');
        out.push_str(&user.gecos);
        out.push(':');
        out.push_str(&user.home);
        out.push(':');
        out.push_str(&user.shell);
        out.push('\n');
    }
    out
}

/// `/etc/group` の中身。番号、名前の順に並べる。
pub fn group_text(groups: &[GroupDecl]) -> String {
    let mut sorted: Vec<&GroupDecl> = groups.iter().collect();
    sorted.sort_by(|a, b| (a.gid, &a.name).cmp(&(b.gid, &b.name)));
    let mut out = String::new();
    for group in sorted {
        out.push_str(&group.name);
        out.push_str(":x:");
        out.push_str(&group.gid.to_string());
        out.push(':');
        out.push_str(&group.members.join(","));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn modes_names_and_tables_are_deterministic() {
        assert_eq!(parse_mode("1777", 0o1777), Some(0o1777));
        assert_eq!(parse_mode("755", 0o777), Some(0o755));
        assert_eq!(parse_mode("4755", 0o1777), None);
        assert_eq!(parse_mode("0x1", 0o777), None);
        assert_eq!(mode_text(0o1777), "1777");
        assert_eq!(mode_text(0o700), "0700");
        assert!(account_name_ok("messagebus"));
        assert!(!account_name_ok("Root"));
        assert!(passwd_path_ok("/tmp/dawn"));
        assert!(!passwd_path_ok("/tmp/../x"));
        assert!(!passwd_path_ok("relative"));
        let user = |name: &str, uid| UserDecl {
            name: name.into(),
            uid,
            gid: uid,
            gecos: String::new(),
            home: "/".into(),
            shell: "/bin/sh".into(),
        };
        let a = passwd_text(&[user("dawn", 1000), user("root", 0)]);
        let b = passwd_text(&[user("root", 0), user("dawn", 1000)]);
        assert_eq!(a, b);
        assert_eq!(a, "root:x:0:0::/:/bin/sh\ndawn:x:1000:1000::/:/bin/sh\n");
        let groups = vec![GroupDecl {
            name: "audio".into(),
            gid: 29,
            members: vec!["dawn".into()],
        }];
        assert_eq!(group_text(&groups), "audio:x:29:dawn\n");
    }
}
