//! 名前、版、パスなどの決まり。
//!
//! どれも、書き方が 1 つに決まること、制御文字が入らないこと、木の外を指せないことを
//! 目的にしている。決まりを緩めるのは後からでもできる（同じ中身のハッシュは変わらない）が、
//! 締めるのは既にあるパッケージを壊すので、最初は狭くしてある。

/// 木の中のパスの長さの上限（バイト）。
pub const MAX_TREE_PATH_BYTES: usize = 1024;
/// パスの 1 つの区切りの長さの上限（バイト）。
pub const MAX_TREE_COMPONENT_BYTES: usize = 255;
/// シンボリックリンクのリンク先の長さの上限（バイト）。
pub const MAX_SYMLINK_TARGET_BYTES: usize = 1024;

fn has_control(text: &str) -> bool {
    text.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}')
}

/// パッケージの名前: 小文字の英数字で始まり、小文字の英数字と `+ . _ -` が続く。64 文字まで。
pub fn package_name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'+' | b'.' | b'_' | b'-'))
}

/// 配布元の版: 英数字で始まり、英数字と `. + ~ _ : -` が続く。64 文字まで。
/// Debian の版（`1:131.0-1~deb12u1`）や semver をそのまま書けるようにしてある。
pub fn version_ok(version: &str) -> bool {
    let bytes = version.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes.iter().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'~' | b'_' | b':' | b'-')
        })
}

/// 端末のコマンド名: パッケージの名前と同じ決まり。
pub fn command_ok(command: &str) -> bool {
    package_name_ok(command)
}

/// アプリの表示名: 1〜64 文字、制御文字なし、前後に空白なし。
pub fn app_name_ok(name: &str) -> bool {
    let count = name.chars().count();
    (1..=64).contains(&count) && line_ok(name)
}

/// 人が読む 1 行: 空でなく、制御文字なし、前後に空白なし。
fn line_ok(text: &str) -> bool {
    !text.is_empty() && !has_control(text) && text.trim() == text
}

/// 何をするものか、何が変わったかの 1 行: 60 文字まで。
pub fn about_ok(text: &str) -> bool {
    text.chars().count() <= 60 && line_ok(text)
}

/// 取得先の URL: `https://` で始まり、空白と制御文字なし、2048 バイトまで。
pub fn https_url_ok(url: &str) -> bool {
    url.len() <= 2048
        && url.len() > "https://".len()
        && url.starts_with("https://")
        && !url
            .chars()
            .any(|c| c.is_whitespace() || (c as u32) < 0x20 || c == '\u{7f}')
}

/// 手元で作ったものの版の記録（git のコミットなど）: 英数字と `. _ / -`、128 文字まで。
pub fn revision_ok(revision: &str) -> bool {
    let bytes = revision.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 128
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
}

/// ネットワークの接続先の名前: 小文字の DNS 名（ラベルは英数字と `-`、253 文字まで）か `*`。
pub fn net_host_ok(host: &str) -> bool {
    if host == "*" {
        return true;
    }
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && bytes[0] != b'-'
            && bytes[bytes.len() - 1] != b'-'
            && bytes
                .iter()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    })
}

/// 木の中のパスの決まりに合わないときに、その理由を返す。
///
/// 相対パスで、`/` で区切る。空の区切り、`.`、`..`、制御文字、先頭と末尾の `/` は使わない。
pub fn tree_path_problem(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("空のパス");
    }
    if path.len() > MAX_TREE_PATH_BYTES {
        return Some("パスが長すぎる");
    }
    if path.starts_with('/') {
        return Some("絶対パス");
    }
    if has_control(path) {
        return Some("制御文字が入っている");
    }
    for component in path.split('/') {
        if component.is_empty() {
            return Some("空の区切り（`//` か末尾の `/`）");
        }
        if component == "." || component == ".." {
            return Some("`.` か `..` の区切り");
        }
        if component.len() > MAX_TREE_COMPONENT_BYTES {
            return Some("区切りが長すぎる");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_versions() {
        assert!(package_name_ok("claude-code"));
        assert!(package_name_ok("libssl3"));
        assert!(!package_name_ok("Claude"));
        assert!(!package_name_ok("-x"));
        assert!(!package_name_ok(""));
        assert!(version_ok("0.137.0"));
        assert!(version_ok("1:131.0.6778.85-1~deb12u1"));
        assert!(!version_ok("1 0"));
        assert!(!version_ok("~1"));
        assert!(app_name_ok("Claude Code"));
        assert!(!app_name_ok(" Claude"));
        assert!(!app_name_ok("a\nb"));
    }

    #[test]
    fn tree_paths() {
        assert_eq!(tree_path_problem("bin/claude"), None);
        assert!(tree_path_problem("/bin").is_some());
        assert!(tree_path_problem("bin/").is_some());
        assert!(tree_path_problem("a//b").is_some());
        assert!(tree_path_problem("a/../b").is_some());
        assert!(tree_path_problem("./a").is_some());
        assert!(tree_path_problem("a\nb").is_some());
    }

    #[test]
    fn hosts_and_urls() {
        assert!(net_host_ok("api.anthropic.com"));
        assert!(net_host_ok("*"));
        assert!(!net_host_ok("API.example.com"));
        assert!(!net_host_ok("*.example.com"));
        assert!(!net_host_ok("a..b"));
        assert!(https_url_ok("https://example.com/a.tgz"));
        assert!(!https_url_ok("http://example.com/a.tgz"));
        assert!(!https_url_ok("https://example.com/a b"));
    }
}
