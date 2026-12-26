//! The official guest sign-in process, including its network and trust configuration.
extern crate alloc;
use crate::spawn_policy as policy;
use crate::spawn_request::{SpawnBuildError, SpawnRequestBuilderV2};
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginMethod {
    Browser,
    DeviceCode,
    Status,
    Logout,
}

impl LoginMethod {
    pub fn from_args(args: &[&str]) -> Option<Self> {
        match args {
            ["login"] => Some(Self::Browser),
            ["login", "--device-auth"] => Some(Self::DeviceCode),
            ["login", "status"] => Some(Self::Status),
            ["logout"] => Some(Self::Logout),
            _ => None,
        }
    }
}

/// Read only the verified CLI's private browser-login output, before the
/// terminal wraps it. A complete authorization URL is passed to the guest
/// browser as one argument. The line and the URL never become a Task event.
#[derive(Default)]
pub struct BrowserLoginLink {
    line: Vec<u8>,
    discard_line: bool,
    opened: bool,
}

impl BrowserLoginLink {
    pub fn read(&mut self, chunk: &[u8]) -> Option<alloc::string::String> {
        if self.opened {
            return None;
        }
        for &byte in chunk {
            if byte != b'\n' {
                if self.line.len() < 4096 && !self.discard_line {
                    self.line.push(byte);
                } else {
                    self.discard_line = true;
                }
                continue;
            }
            let url = if self.discard_line {
                None
            } else {
                core::str::from_utf8(&self.line)
                    .ok()
                    .and_then(authorization_link)
                    .map(alloc::string::String::from)
            };
            self.line.clear();
            self.discard_line = false;
            if url.is_some() {
                self.opened = true;
                return url;
            }
        }
        None
    }
}

/// Accept only the complete OAuth URL validated by the CLI link observer.
pub fn is_authorization_url(url: &str) -> bool {
    authorization_link(url) == Some(url)
}

fn authorization_link(line: &str) -> Option<&str> {
    let url = line.trim().trim_end_matches("\x1b[0m");
    let prefix = "https://auth.openai.com/oauth/authorize?";
    let start = url.find(prefix)?;
    // The CLI may decorate its link with an ANSI color. An embedded URL in
    // another URL, a shell command or an error message is not a login link.
    let mut decoration = &url[..start];
    while let Some(style) = decoration.strip_prefix("\x1b[") {
        let (codes, rest) = style.split_once('m')?;
        if !codes.bytes().all(|b| b.is_ascii_digit() || b == b';') {
            return None;
        }
        decoration = rest;
    }
    if !decoration.is_empty() {
        return None;
    }
    let url = &url[start..];
    let query = url.strip_prefix(prefix)?;
    if !query
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~:/?&=%+,".contains(&b))
    {
        return None;
    }
    let value = |key: &str| {
        let mut values = query
            .split('&')
            .filter_map(|param| param.split_once('='))
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v);
        let v = values.next()?;
        (!v.is_empty() && values.next().is_none()).then_some(v)
    };
    if value("response_type")? != "code" || value("code_challenge_method")? != "S256" {
        return None;
    }
    value("client_id")?;
    value("code_challenge")?;
    value("state")?;
    let redirect = value("redirect_uri")?.to_ascii_lowercase();
    let port = redirect
        .strip_prefix("http%3a%2f%2flocalhost%3a")
        .or_else(|| redirect.strip_prefix("http%3a%2f%2f127.0.0.1%3a"))?
        .strip_suffix("%2fauth%2fcallback")?;
    (port.parse::<u16>().ok()? != 0).then_some(url)
}

pub fn request(digest: &[u8; 32], method: LoginMethod) -> Result<Vec<u8>, SpawnBuildError> {
    let mut req = SpawnRequestBuilderV2::new();
    req.set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::NATIVE)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_namespace_hint(abi::namespace::NamespaceId::unbound())
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(digest)
        .set_image_with_flags(
            ImageKind::ELF,
            policy::OFFICIAL_CODEX_AARCH64_PATH.as_bytes(),
            abi::spawn::IMAGE_REF_FLAG_PATH_REF,
        )
        .set_cwd("/");
    for arg in [
        "codex",
        if method == LoginMethod::Logout {
            "logout"
        } else {
            "login"
        },
    ] {
        req.add_arg(arg);
    }
    if method == LoginMethod::Status {
        req.add_arg("status");
    }
    if method == LoginMethod::DeviceCode {
        req.add_arg("--device-auth");
    }
    for env in policy::OFFICIAL_CODEX_CLI_TRUST_ENV.iter().copied().chain([
        "HOME=/root",
        "TERM=dumb",
        "TOKIO_WORKER_THREADS=1",
        "LANG=C.UTF-8",
    ]) {
        if !matches!(method, LoginMethod::Status | LoginMethod::Logout)
            || !policy::official_codex_cli_net_env_requests_app_slot(env)
        {
            req.add_env(env);
        }
    }
    req.build()
}

pub fn matches(req: &abi::spawn::SpawnRequestRefV2<'_>) -> bool {
    let Ok(digest) = req.integrity_hash_bytes().try_into() else {
        return false;
    };
    let mut argv = req.argv().map(|a| req.str_slice(a));
    let method = match (argv.next(), argv.next(), argv.next(), argv.next()) {
        (Some("codex"), Some("login"), None, None) => LoginMethod::Browser,
        (Some("codex"), Some("login"), Some("--device-auth"), None) => LoginMethod::DeviceCode,
        (Some("codex"), Some("login"), Some("status"), None) => LoginMethod::Status,
        (Some("codex"), Some("logout"), None, None) => LoginMethod::Logout,
        _ => return false,
    };
    request(digest, method).is_ok_and(|canonical| canonical == req.wire_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGIN: &str = "https://auth.openai.com/oauth/authorize?response_type=code&client_id=test&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&code_challenge=example&code_challenge_method=S256&state=example";

    #[test]
    fn private_link_is_complete_and_launched_only_once() {
        let mut link = BrowserLoginLink::default();
        assert!(
            link.read(b"Starting local login server\r\n\x1b[36m")
                .is_none()
        );
        for part in LOGIN.as_bytes().chunks(7) {
            assert!(link.read(part).is_none());
        }
        assert_eq!(link.read(b"\x1b[0m\r\n").as_deref(), Some(LOGIN));
        assert!(link.read(alloc::format!("{LOGIN}\n").as_bytes()).is_none());
    }

    #[test]
    fn private_link_rejects_wrong_origin_callback_or_truncated_line() {
        for url in [
            LOGIN.replace("auth.openai.com", "auth.openai.com.example"),
            LOGIN.replace("localhost", "example.com"),
            LOGIN.replace("S256", "plain"),
            alloc::format!("{LOGIN}&state=other"),
            alloc::format!("https://example.com/?next={LOGIN}"),
            alloc::format!("{LOGIN}{}", "x".repeat(4096)),
        ] {
            let mut link = BrowserLoginLink::default();
            assert!(link.read(alloc::format!("{url}\n").as_bytes()).is_none());
            assert_eq!(
                link.read(alloc::format!("{LOGIN}\n").as_bytes()).as_deref(),
                Some(LOGIN)
            );
        }
    }

    #[test]
    fn browser_login_stays_with_the_verified_guest_cli() {
        let wire = request(&[7; 32], LoginMethod::Browser).unwrap();
        let req = abi::spawn::validate_spawn_request_v2(&wire).unwrap();
        assert!(matches(&req));
        assert!(
            req.argv()
                .map(|arg| req.str_slice(arg))
                .eq(["codex", "login"])
        );
        assert_eq!(LoginMethod::from_args(&["login", "--with-api-key"]), None);
        assert_eq!(
            LoginMethod::from_args(&["login", "status", "--device-auth"]),
            None
        );
    }

    #[test]
    fn status_uses_the_verified_guest_cli_without_a_network_slot() {
        assert_eq!(
            LoginMethod::from_args(&["login", "status"]),
            Some(LoginMethod::Status)
        );
        let wire = request(&[7; 32], LoginMethod::Status).unwrap();
        let req = abi::spawn::validate_spawn_request_v2(&wire).unwrap();
        assert!(matches(&req));
        assert!(
            req.argv()
                .map(|arg| req.str_slice(arg))
                .eq(["codex", "login", "status"])
        );
        assert!(
            !req.env()
                .map(|env| req.str_slice(env))
                .any(policy::official_codex_cli_net_env_requests_app_slot)
        );
    }

    #[test]
    fn sign_in_binds_the_command_and_environment_to_the_verified_image() {
        let data = request(&[3; 32], LoginMethod::DeviceCode).unwrap();
        let valid = abi::spawn::validate_spawn_request_v2(&data).unwrap();
        assert!(matches(&valid));
        let env: Vec<_> = valid.env().map(|s| valid.str_slice(s)).collect();
        assert!(env.contains(&"TOKIO_WORKER_THREADS=1"));
        assert!(env.contains(&policy::OFFICIAL_CODEX_CLI_SSL_CERT_FILE_ENV));
        for target in ["HOME=/root", "--device-auth", "SSL_CERT_FILE="] {
            let mut edited = data.clone();
            let at = edited
                .windows(target.len())
                .position(|w| w == target.as_bytes())
                .unwrap();
            edited[at] = b'X';
            assert!(!matches(
                &abi::spawn::validate_spawn_request_v2(&edited).unwrap()
            ));
        }
    }
}
