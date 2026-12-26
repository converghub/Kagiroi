//! Which Linux executable receives a NetworkOS socket slot when it is
//! spawned, and on which declaration in the spawn request.
//!
//! Where the decision belongs: a package's manifest declares `[caps] net`
//! (the hosts and ports it connects to), bound to the package ID. Until the
//! package service (pkgd) supplies those manifests, this table holds them,
//! keyed by the executable's path and the digest that the image's digest
//! record lists for that file. A later source replaces `APP_NET_GRANTS_V1`
//! and keeps `decide`.
//!
//! The grants that existed before the table (the official Codex CLI, its git
//! helpers and the Dawn browser) are rows here with their previous
//! conditions, so their behaviour does not change.
//!
//! `endpoints` is the declaration of what the application connects to.
//! NetworkOS does not filter by destination host today (its policy separates
//! loopback, external and denied by network namespace only), so a granted
//! slot reaches every external address. The list is kept for the filter that
//! is still missing and for review.

extern crate alloc;

use crate::spawn_policy::{
    self, DAWN_BROWSER_ELF_PATH, DAWN_FIREFOX_ESR_ELF, GOOGLE_CHROME_STABLE_ELF, NET_SLOT_USER_APP,
};

/// Spawn-environment key by which a request declares the grant it asks for.
pub const APP_NET_ENV_KEY: &str = "KAGIROI_APP_NET";

/// The NetworkOS slot of the Dawn browser launch.
pub const NET_SLOT_DAWN_BROWSER: usize = abi::net::NET_XCHAN_V1_SLOT_DAWN_BROWSER;

/// Which executable a row admits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageMatch {
    /// One of these absolute paths.
    Paths(&'static [&'static str]),
    /// A path with this prefix and suffix and no `..` component.
    PrefixSuffix(&'static str, &'static str),
}

/// Which content of that file a row admits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestMatch {
    /// Whatever the image's digest record lists for the path. The spawn
    /// still checks the file against that digest; the row pins no version.
    /// This is how the grants before this table behaved.
    Recorded,
    /// Exactly this SHA-256 of the file.
    Sha256([u8; 32]),
}

/// How a spawn request declares that it asks for this row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declaration {
    /// `KAGIROI_CODEX_NET=app` with `KAGIROI_CODEX_APP_ID=tech.kagiroi.codex`
    /// (the official Codex CLI launch, unchanged).
    CodexCliEnv,
    /// The Dawn browser launch, whose argv OrchestratorOS checks exactly.
    DawnBrowserLaunch,
    /// `KAGIROI_APP_NET=<row id>`.
    AppNetEnv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: &'static str,
    pub port: u16,
}

/// What the application declares it connects to (see the module note: not
/// enforced by NetworkOS today).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoints {
    /// No list was declared (the grants that predate the table).
    Undeclared,
    /// Name resolution through the guest's resolver, and these hosts.
    Hosts {
        resolver: bool,
        hosts: &'static [Endpoint],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppNetGrantV1 {
    /// The package ID the row stands for until pkgd supplies it.
    pub id: &'static str,
    pub image: ImageMatch,
    pub digest: DigestMatch,
    pub declaration: Declaration,
    /// The NetworkOS slot the spawned process receives.
    pub slot: usize,
    pub endpoints: Endpoints,
    /// Environment the launcher adds when it starts the row's executable.
    pub launch_env: &'static [&'static str],
}

/// SHA-256 of Claude Code 2.1.332 linux-arm64 (`claude`, 385,475,840 bytes),
/// as its signed release manifest lists it.
pub const CLAUDE_CODE_2_1_332_LINUX_ARM64_SHA256: [u8; 32] = [
    0x50, 0xc3, 0x05, 0xfc, 0xb8, 0x91, 0x28, 0x51, 0xce, 0x77, 0x44, 0x29, 0x13, 0x1d, 0x94, 0xed,
    0x6f, 0x84, 0xed, 0xbe, 0x3d, 0x8d, 0x0e, 0xd7, 0xa5, 0x9d, 0xad, 0xe5, 0xd8, 0x93, 0xac, 0xc0,
];

/// Hosts Claude Code is allowed to reach: the API, sign-in and token exchange, and the browser
/// sign-in pages. Telemetry hosts and the updater are left out; the launch
/// turns both off.
pub const CLAUDE_CODE_ENDPOINTS: &[Endpoint] = &[
    Endpoint {
        host: "api.anthropic.com",
        port: 443,
    },
    Endpoint {
        host: "platform.claude.com",
        port: 443,
    },
    Endpoint {
        host: "claude.ai",
        port: 443,
    },
    Endpoint {
        host: "claude.com",
        port: 443,
    },
];

pub const APP_NET_GRANTS_V1: &[AppNetGrantV1] = &[
    AppNetGrantV1 {
        id: "openai-codex",
        image: ImageMatch::PrefixSuffix(
            spawn_policy::OFFICIAL_CODEX_CLI_PATH_PREFIX,
            spawn_policy::OFFICIAL_CODEX_CLI_PATH_SUFFIX,
        ),
        digest: DigestMatch::Recorded,
        declaration: Declaration::CodexCliEnv,
        slot: NET_SLOT_USER_APP,
        endpoints: Endpoints::Undeclared,
        launch_env: &[],
    },
    AppNetGrantV1 {
        id: "openai-codex-git-helpers",
        image: ImageMatch::Paths(&[
            "/usr/bin/git",
            "/usr/lib/git-core/git",
            "/usr/lib/git-core/git-remote-http",
            "/usr/lib/git-core/git-remote-https",
        ]),
        digest: DigestMatch::Recorded,
        declaration: Declaration::CodexCliEnv,
        slot: NET_SLOT_USER_APP,
        endpoints: Endpoints::Undeclared,
        launch_env: &[],
    },
    AppNetGrantV1 {
        id: "dawn-browser",
        image: ImageMatch::Paths(&[
            DAWN_BROWSER_ELF_PATH,
            GOOGLE_CHROME_STABLE_ELF,
            "/usr/bin/netsurf-gtk",
            DAWN_FIREFOX_ESR_ELF,
        ]),
        digest: DigestMatch::Recorded,
        declaration: Declaration::DawnBrowserLaunch,
        slot: NET_SLOT_DAWN_BROWSER,
        endpoints: Endpoints::Undeclared,
        launch_env: &[],
    },
    AppNetGrantV1 {
        id: "claude-code",
        image: ImageMatch::Paths(&["/usr/local/bin/claude"]),
        digest: DigestMatch::Sha256(CLAUDE_CODE_2_1_332_LINUX_ARM64_SHA256),
        declaration: Declaration::AppNetEnv,
        slot: NET_SLOT_USER_APP,
        endpoints: Endpoints::Hosts {
            resolver: true,
            hosts: CLAUDE_CODE_ENDPOINTS,
        },
        launch_env: &[
            "DISABLE_AUTOUPDATER=1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1",
        ],
    },
];

impl ImageMatch {
    pub fn admits(self, path: &str) -> bool {
        if path.as_bytes().contains(&0) || path.split('/').any(|part| part == "..") {
            return false;
        }
        match self {
            ImageMatch::Paths(paths) => paths.contains(&path),
            ImageMatch::PrefixSuffix(prefix, suffix) => {
                path.starts_with(prefix) && path.ends_with(suffix)
            }
        }
    }
}

impl DigestMatch {
    /// `digest` is the file's verified digest, or `None` where the spawn has
    /// none (no integrity hash was bound to the request).
    pub fn admits(self, digest: Option<&[u8; 32]>) -> bool {
        match self {
            DigestMatch::Recorded => true,
            DigestMatch::Sha256(expected) => digest == Some(&expected),
        }
    }
}

/// What a spawn request's environment asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declared<'a> {
    Nothing,
    CodexCli,
    AppNet(&'a str),
    /// Both forms, or the generic key more than once.
    Conflicting,
}

pub fn declared<'a>(env: &[&'a str]) -> Declared<'a> {
    let codex = env
        .iter()
        .any(|entry| spawn_policy::official_codex_cli_net_env_requests_app_slot(entry));
    let mut app = None;
    for entry in env {
        if let Some((key, value)) = entry.split_once('=')
            && key == APP_NET_ENV_KEY
        {
            if app.is_some() {
                return Declared::Conflicting;
            }
            app = Some(value);
        }
    }
    match (codex, app) {
        (false, None) => Declared::Nothing,
        (true, None) => Declared::CodexCli,
        (false, Some(id)) => Declared::AppNet(id),
        (true, Some(_)) => Declared::Conflicting,
    }
}

/// Why a declared grant was refused. Every refusal denies the spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Conflicting,
    UnknownId,
    NoImage,
    Image,
    Digest,
    Identity,
}

/// The row a spawn of `path` (with the verified `digest`) receives for what
/// its `env` declares. `Ok(None)`: nothing was declared. The browser launch
/// is decided by OrchestratorOS from its argv; see `browser_grant`.
pub fn decide(
    path: Option<&str>,
    digest: Option<&[u8; 32]>,
    env: &[&str],
) -> Result<Option<&'static AppNetGrantV1>, Refusal> {
    let (declaration, id) = match declared(env) {
        Declared::Nothing => return Ok(None),
        Declared::Conflicting => return Err(Refusal::Conflicting),
        Declared::CodexCli => (Declaration::CodexCliEnv, None),
        Declared::AppNet(id) => (Declaration::AppNetEnv, Some(id)),
    };
    let path = path.ok_or(Refusal::NoImage)?;
    if declaration == Declaration::CodexCliEnv && !codex_identity(env) {
        return Err(Refusal::Identity);
    }
    let mut known_id = false;
    let mut image_matched = false;
    for row in APP_NET_GRANTS_V1 {
        if row.declaration != declaration || id.is_some_and(|id| id != row.id) {
            continue;
        }
        known_id = true;
        if !row.image.admits(path) {
            continue;
        }
        image_matched = true;
        if row.digest.admits(digest) {
            return Ok(Some(row));
        }
    }
    Err(if !known_id {
        Refusal::UnknownId
    } else if !image_matched {
        Refusal::Image
    } else {
        Refusal::Digest
    })
}

/// The browser row for a launch OrchestratorOS recognised as the Dawn
/// browser launch of `path`.
pub fn browser_grant(path: &str) -> Option<&'static AppNetGrantV1> {
    APP_NET_GRANTS_V1
        .iter()
        .find(|row| row.declaration == Declaration::DawnBrowserLaunch && row.image.admits(path))
}

/// The row a launcher asks for by ID (`KAGIROI_APP_NET=<id>`).
pub fn by_id(id: &str) -> Option<&'static AppNetGrantV1> {
    APP_NET_GRANTS_V1
        .iter()
        .find(|row| row.declaration == Declaration::AppNetEnv && row.id == id)
}

fn codex_identity(env: &[&str]) -> bool {
    env.iter().any(|entry| {
        entry.split_once('=').is_some_and(|(key, value)| {
            key == spawn_policy::OFFICIAL_CODEX_CLI_ID_ENV_KEY
                && value == spawn_policy::OFFICIAL_CODEX_CLI_APP_ID
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEX: &str = "/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex";

    #[test]
    fn nothing_declared_is_no_grant() {
        assert_eq!(decide(Some(CODEX), None, &[]), Ok(None));
        assert_eq!(
            decide(Some("/usr/local/bin/claude"), None, &["HOME=/root"]),
            Ok(None)
        );
    }

    #[test]
    fn codex_rows_keep_their_previous_conditions() {
        let env = [
            spawn_policy::OFFICIAL_CODEX_CLI_ID_ENV,
            spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV,
        ];
        let row = decide(Some(CODEX), None, &env).unwrap().unwrap();
        assert_eq!(row.id, "openai-codex");
        assert_eq!(row.slot, NET_SLOT_USER_APP);
        for helper in ["/usr/bin/git", "/usr/lib/git-core/git-remote-https"] {
            assert_eq!(
                decide(Some(helper), None, &env).unwrap().unwrap().id,
                "openai-codex-git-helpers"
            );
        }
        for other in [
            "/usr/bin/codex",
            "/bin/sh",
            "/usr/bin/git/../sh",
            "/opt/kagiroi/codex/x/../bin/codex",
        ] {
            assert!(decide(Some(other), None, &env).is_err(), "{other}");
        }
        assert_eq!(
            decide(
                Some(CODEX),
                None,
                &[
                    "KAGIROI_CODEX_APP_ID=org.example.Other",
                    spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV
                ]
            ),
            Err(Refusal::Identity)
        );
        assert_eq!(
            decide(
                Some(CODEX),
                None,
                &[
                    "KAGIROI_APP_ID=tech.kagiroi.codex",
                    spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV
                ]
            ),
            Err(Refusal::Identity)
        );
        assert_eq!(decide(None, None, &env), Err(Refusal::NoImage));
    }

    #[test]
    fn claude_code_needs_its_declaration_path_and_digest() {
        let env = ["KAGIROI_APP_NET=claude-code"];
        let digest = CLAUDE_CODE_2_1_332_LINUX_ARM64_SHA256;
        let row = decide(Some("/usr/local/bin/claude"), Some(&digest), &env)
            .unwrap()
            .unwrap();
        assert_eq!(row.id, "claude-code");
        assert_eq!(row.slot, NET_SLOT_USER_APP);
        let mut other = digest;
        other[0] ^= 1;
        assert_eq!(
            decide(Some("/usr/local/bin/claude"), Some(&other), &env),
            Err(Refusal::Digest)
        );
        assert_eq!(
            decide(Some("/usr/local/bin/claude"), None, &env),
            Err(Refusal::Digest)
        );
        assert_eq!(
            decide(Some("/usr/bin/python3.11"), Some(&digest), &env),
            Err(Refusal::Image)
        );
        assert_eq!(
            decide(
                Some("/usr/local/bin/claude"),
                Some(&digest),
                &["KAGIROI_APP_NET=other"]
            ),
            Err(Refusal::UnknownId)
        );
        // The browser row is never reached by the environment.
        assert_eq!(
            decide(
                Some(DAWN_BROWSER_ELF_PATH),
                None,
                &["KAGIROI_APP_NET=dawn-browser"]
            ),
            Err(Refusal::UnknownId)
        );
        assert_eq!(
            decide(
                Some("/usr/local/bin/claude"),
                Some(&digest),
                &["KAGIROI_APP_NET=claude-code", "KAGIROI_APP_NET=claude-code"]
            ),
            Err(Refusal::Conflicting)
        );
        assert_eq!(
            decide(
                Some("/usr/local/bin/claude"),
                Some(&digest),
                &[
                    "KAGIROI_APP_NET=claude-code",
                    spawn_policy::OFFICIAL_CODEX_CLI_NET_ENV
                ]
            ),
            Err(Refusal::Conflicting)
        );
    }

    #[test]
    fn claude_code_row_matches_the_decided_hosts() {
        let row = by_id("claude-code").unwrap();
        let Endpoints::Hosts { resolver, hosts } = row.endpoints else {
            panic!("claude-code declares its hosts");
        };
        assert!(resolver);
        let names: alloc::vec::Vec<(&str, u16)> = hosts.iter().map(|e| (e.host, e.port)).collect();
        assert_eq!(
            names,
            [
                ("api.anthropic.com", 443),
                ("platform.claude.com", 443),
                ("claude.ai", 443),
                ("claude.com", 443)
            ]
        );
        assert!(row.launch_env.contains(&"DISABLE_AUTOUPDATER=1"));
        assert!(
            row.launch_env
                .contains(&"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1")
        );
    }

    #[test]
    fn network_grants_are_limited_to_reviewed_images() {
        let ids: alloc::vec::Vec<_> = APP_NET_GRANTS_V1.iter().map(|row| row.id).collect();
        assert_eq!(
            ids,
            [
                "openai-codex",
                "openai-codex-git-helpers",
                "dawn-browser",
                "claude-code"
            ]
        );
        let digest = CLAUDE_CODE_2_1_332_LINUX_ARM64_SHA256;
        for path in [
            "/usr/local/bin/helper",
            "/tmp/claude",
            "/usr/local/bin/../bin/claude",
        ] {
            assert_eq!(
                decide(Some(path), Some(&digest), &["KAGIROI_APP_NET=claude-code"]),
                Err(Refusal::Image),
                "{path}"
            );
        }
    }

    #[test]
    fn browser_row_covers_the_launches_orchestratoros_recognises() {
        for path in [
            DAWN_BROWSER_ELF_PATH,
            GOOGLE_CHROME_STABLE_ELF,
            "/usr/bin/netsurf-gtk",
            DAWN_FIREFOX_ESR_ELF,
        ] {
            assert_eq!(browser_grant(path).unwrap().slot, NET_SLOT_DAWN_BROWSER);
        }
        assert!(browser_grant("/usr/local/bin/claude").is_none());
    }
}

/// A launcher option `app_net=<row id>` that asks for a row of the table for
/// the executable at `path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppNetArgError {
    Duplicate,
    UnknownId,
    PathDenied,
}

/// The Dawn terminal's `run` (DisplayOS `run_job`): python runs a fixed
/// wrapper that connects to DisplayOS, starts the program as its child and
/// stays its parent. A forked child keeps the parent's NetworkOS slot, so the
/// grant for the program is given to that wrapper process. OrchestratorOS
/// recognises the wrapper by its exact argv: `python3.11 -I -S -B -c
/// <DAWN_RUN_LOADER> <n> <n pieces of the wrapper> <socket> [#<size>] [!<withheld>]
/// =<program> =<args>...`. Each wrapper has its own exact digest and modes.
pub mod dawn_run {
    use super::alloc;

    /// The interpreter the wrapper runs in.
    pub const PYTHON: &str = "/usr/bin/python3.11";
    /// What `-c` runs: it joins the pieces and runs them as the wrapper.
    pub const LOADER: &str =
        "import sys;n=2+int(sys.argv[1]);p=''.join(sys.argv[2:n]);sys.argv[1:n]=[];exec(p)";
    /// DisplayOS's socket the wrapper connects to.
    pub const SOCKET: &str = "/run/user/0/kagi-run";
    /// Exact, immutable companion of the development client launcher.
    pub const CODEX_PEER: &str = "/usr/bin/kagiroi-codex-peer";
    /// The runner as it is sent: without its comments and with one blank for
    /// each step to the right. It goes in the start's arguments, and what it
    /// takes there the program's own words cannot have. (It has no text over
    /// several lines.)
    pub fn slim(runner: &str) -> alloc::string::String {
        let mut out = alloc::string::String::with_capacity(runner.len());
        for line in runner.lines() {
            let words = line.trim_start_matches(' ');
            if words.is_empty() || words.starts_with('#') {
                continue;
            }
            out.extend(core::iter::repeat_n(' ', (line.len() - words.len()) / 4));
            out.push_str(words);
            out.push('\n');
        }
        out
    }

    /// SHA-256 of `libraryOS/displayos/src/runtime/run_job_wrapper.py` as
    /// [`slim`] makes it (DisplayOS's tests check it against the file).
    pub const WRAPPER_SHA256: [u8; 32] = [
        0x85, 0x89, 0xe3, 0xcb, 0x43, 0x9b, 0x72, 0x30, 0x3f, 0x09, 0xb4, 0xac, 0xe0, 0x66, 0xcd,
        0xc4, 0x94, 0x45, 0xf2, 0x3d, 0x79, 0xae, 0x39, 0x77, 0x9c, 0x1c, 0xe1, 0x10, 0xbc, 0xf9,
        0x77, 0x11,
    ];
    // The launcher reads and hashes the image member before running it.
    // The expected hash also has to match the supervisor's image record.
    const PEER_WRAPPER_SHA256: [u8; 32] = [
        0xf5, 0x4d, 0x0f, 0x1b, 0x7d, 0xf8, 0x90, 0x6d, 0xb0, 0x83, 0x43, 0xd3, 0x33, 0x42, 0x3b,
        0xf4, 0x9f, 0x03, 0xd0, 0x47, 0x34, 0x28, 0x67, 0x85, 0xdb, 0xf9, 0x01, 0x0a, 0xb7, 0x8a,
        0xe5, 0xb9,
    ];
    const FIXED: [&str; 5] = ["python3.11", "-I", "-S", "-B", "-c"];
    /// Pieces the wrapper may come in (a piece is at most 512 bytes).
    const MAX_PIECES: usize = 64;

    /// Interpreters whose script DisplayOS's `run` names right after them
    /// (`run <script>` of a `#!` file starts `=<interpreter> =<script> =<args>…`).
    pub const SCRIPT_INTERPRETERS: &[&str] = &[PYTHON];

    /// What a grant is decided for: the program, or, for an interpreter of
    /// [`SCRIPT_INTERPRETERS`] whose next word is an absolute path, that script.
    pub fn grant_target<'a>(program: &'a str, next: Option<&'a str>) -> &'a str {
        match next {
            Some(script) if SCRIPT_INTERPRETERS.contains(&program) && script.starts_with('/') => {
                script
            }
            _ => program,
        }
    }

    /// [`grant_target`] of a spawn of the wrapper.
    pub fn grant_program<'a>(argv: &[&'a str]) -> Option<&'a str> {
        let (at, program, _) = program_at(argv)?;
        let next = argv.get(at + 1).and_then(|word| word.strip_prefix('='));
        Some(grant_target(program, next))
    }

    /// The program a spawn of the wrapper starts, when `argv` is exactly the
    /// wrapper's: the fixed interpreter options, the loader, the pieces whose
    /// SHA-256 is the wrapper's, the socket, and the program's path.
    pub fn program<'a>(argv: &[&'a str]) -> Option<&'a str> {
        program_at(argv).map(|(_, program, _)| program)
    }

    pub fn digest_hex(digest: [u8; 32]) -> alloc::string::String {
        use core::fmt::Write as _;
        let mut result = alloc::string::String::with_capacity(64);
        for byte in digest {
            let _ = write!(result, "{byte:02x}");
        }
        result
    }

    /// The same terminal environment at launch and at the grant check.
    /// Only the plain, interactive Codex child declares its recorded digest.
    pub fn terminal_env(
        cols: usize,
        rows: usize,
        tty: bool,
        codex: Option<[u8; 32]>,
    ) -> alloc::vec::Vec<alloc::string::String> {
        use super::alloc::{format, string::String};
        let mut env = alloc::vec![
            String::from(if tty {
                "TERM=xterm-256color"
            } else {
                "TERM=dumb"
            }),
            String::from("PAGER="),
            String::from("GIT_PAGER="),
            String::from("PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"),
            String::from("HOME=/root"),
            String::from("LANG=C.UTF-8"),
            String::from("PYTHONUNBUFFERED=1"),
            String::from("SHELL=/bin/bash"),
            format!("COLUMNS={}", cols.max(20)),
            format!("LINES={}", if tty { rows.max(2) } else { rows }),
        ];
        if !tty && let Some(digest) = codex {
            env.extend(super::spawn_policy::OFFICIAL_CODEX_CLI_TRUST_ENV.map(String::from));
            env.push(format!("KAGIROI_CODEX_RUN_SHA256={}", digest_hex(digest)));
        }
        env
    }

    pub(super) fn interactive_codex_env(env: &[&str], digest: [u8; 32]) -> bool {
        let dimension = |at: usize, prefix: &str| {
            env.get(at)?
                .strip_prefix(prefix)?
                .parse::<u16>()
                .ok()
                .map(usize::from)
        };
        let (Some(cols), Some(rows)) = (dimension(8, "COLUMNS="), dimension(9, "LINES=")) else {
            return false;
        };
        rows >= 2
            && terminal_env(cols, rows, false, Some(digest))
                .iter()
                .map(|s| s.as_str())
                .eq(env.iter().copied())
    }

    pub(super) fn program_at<'a>(argv: &[&'a str]) -> Option<(usize, &'a str, bool)> {
        use sha2::Digest as _;
        if argv.len() < FIXED.len() + 4 || argv[..FIXED.len()] != FIXED || argv[5] != LOADER {
            return None;
        }
        // A plain decimal count, as DisplayOS writes it.
        if argv[6].starts_with('0') || !argv[6].bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let pieces: usize = argv[6].parse().ok()?;
        if pieces == 0 || pieces > MAX_PIECES {
            return None;
        }
        let after = 7usize.checked_add(pieces)?;
        let mut hasher = sha2::Sha256::new();
        for piece in argv.get(7..after)? {
            if piece.is_empty() || piece.len() > 512 {
                return None;
            }
            hasher.update(piece.as_bytes());
        }
        let digest = hasher.finalize();
        let peer = cfg!(debug_assertions) && digest.as_slice() == PEER_WRAPPER_SHA256;
        if (!peer && digest.as_slice() != WRAPPER_SHA256) || *argv.get(after)? != SOCKET {
            return None;
        }
        let mut word = after + 1;
        // `run --tty` (term-vt) puts the window size before the words, and
        // `run --panels` that the program may ask for panels. Neither is a
        // right the system gives.
        if argv.get(word).is_some_and(|marker| marker.starts_with('#')) {
            word += 1;
        }
        // `run --only` puts what the program gives up after it, and which
        // folder is its own.
        if argv.get(word).is_some_and(|marker| marker.starts_with('!')) {
            word += 1;
        }
        // A line of the terminal's shell: the folder it starts in.
        if argv.get(word).is_some_and(|marker| marker.starts_with('@')) {
            word += 1;
        }
        let program = argv.get(word)?.strip_prefix('=')?;
        if peer
            && (word != after + 1
                || program != super::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH
                || !matches!(
                    &argv[word + 1..],
                    [
                        "=--guest-index"
                            | "=--guest-index-probe"
                            | "=--guest-index-offline"
                            | "=--guest-update"
                            | "=--guest-update-probe"
                            | "=--guest-update-offline",
                        _
                    ]
                ))
        {
            return None;
        }
        program.starts_with('/').then_some((word, program, peer))
    }
}

/// The row a program started by the Dawn `run` wrapper asks for, by its
/// path: a row declared by `KAGIROI_APP_NET` whose image admits the path.
/// DisplayOS adds the row's launch environment; OrchestratorOS decides again
/// at the wrapper's spawn (`decide_run_wrapper`), with the program's digest.
pub fn row_for_run(program: &str) -> Option<&'static AppNetGrantV1> {
    APP_NET_GRANTS_V1
        .iter()
        .find(|row| row.declaration == Declaration::AppNetEnv && row.image.admits(program))
}

/// [`row_for_run`] for the words DisplayOS's `run` starts (`words[0]` the
/// program, or the interpreter of the script `words[1]`, `dawn_run::grant_target`).
pub fn row_for_run_words(words: &[&str]) -> Option<&'static AppNetGrantV1> {
    let program = words.first()?;
    row_for_run(dawn_run::grant_target(program, words.get(1).copied()))
}

/// The grant for a spawn of the Dawn `run` wrapper (`dawn_run`): decided for
/// the program the wrapper starts, whose recorded digest `program_digest`
/// gives. `Ok(None)` when the spawn is not the wrapper or declares nothing;
/// accept the exact interactive Codex request or an application grant.
pub fn decide_run_wrapper(
    path: Option<&str>,
    argv: &[&str],
    env: &[&str],
    program_digest: impl Fn(&str) -> Option<[u8; 32]>,
) -> Result<Option<&'static AppNetGrantV1>, Refusal> {
    if path != Some(dawn_run::PYTHON) {
        return Ok(None);
    }
    // Match the executable itself before resolving any interpreter's script.
    if declared(env) == Declared::CodexCli {
        let (at, program, peer) = dawn_run::program_at(argv).ok_or(Refusal::Image)?;
        if program != spawn_policy::OFFICIAL_CODEX_AARCH64_PATH
            || (!peer && !matches!(&argv[at + 1..], [] | ["=--guest-hello"]))
            || argv[at - 1] != dawn_run::SOCKET
        {
            return Err(Refusal::Image);
        }
        if peer {
            let expected = program_digest(dawn_run::CODEX_PEER)
                .filter(|hash| *hash != [0; 32])
                .ok_or(Refusal::Digest)?;
            if argv[at + 2].strip_prefix('=') != Some(dawn_run::digest_hex(expected).as_str()) {
                return Err(Refusal::Digest);
            }
        }
        let digest = program_digest(program)
            .filter(|hash| *hash != [0; 32])
            .ok_or(Refusal::Digest)?;
        if !dawn_run::interactive_codex_env(env, digest) {
            return Err(Refusal::Identity);
        }
        return decide(Some(program), Some(&digest), env);
    }
    // A script's grant is the script's (its path and recorded digest), not
    // the interpreter's.
    let Some(program) = dawn_run::grant_program(argv) else {
        return Ok(None);
    };
    match declared(env) {
        Declared::Nothing => Ok(None),
        Declared::AppNet(_) => {
            let digest = program_digest(program);
            decide(Some(program), digest.as_ref(), env)
        }
        Declared::CodexCli | Declared::Conflicting => Err(Refusal::Conflicting),
    }
}

/// Takes `app_net=<id>` out of a launcher's arguments. The row must exist and
/// admit `path`; its digest is checked again by OrchestratorOS at spawn.
pub fn extract_app_net_args<'a>(
    path: &str,
    args: &[&'a str],
) -> Result<(Option<&'static AppNetGrantV1>, alloc::vec::Vec<&'a str>), AppNetArgError> {
    let mut grant = None;
    let mut rest = alloc::vec::Vec::new();
    for arg in args {
        let Some(id) = arg.strip_prefix("app_net=") else {
            rest.push(*arg);
            continue;
        };
        if grant.is_some() {
            return Err(AppNetArgError::Duplicate);
        }
        let row = by_id(id).ok_or(AppNetArgError::UnknownId)?;
        if !row.image.admits(path) {
            return Err(AppNetArgError::PathDenied);
        }
        grant = Some(row);
    }
    Ok((grant, rest))
}

/// The spawn environment a launcher adds for `row`: the declaration, then
/// the row's launch environment.
pub fn launch_env(row: &AppNetGrantV1) -> alloc::vec::Vec<alloc::string::String> {
    let mut env = alloc::vec![alloc::format!("{}={}", APP_NET_ENV_KEY, row.id)];
    env.extend(
        row.launch_env
            .iter()
            .map(|entry| alloc::string::String::from(*entry)),
    );
    env
}

#[cfg(test)]
mod run_wrapper_tests {
    use super::*;

    const SHAPE: [&str; 5] = ["python3.11", "-I", "-S", "-B", "-c"];

    fn argv<'a>(
        loader: &'a str,
        count: &'a str,
        pieces: &[&'a str],
        tail: &[&'a str],
    ) -> alloc::vec::Vec<&'a str> {
        let mut out = alloc::vec::Vec::from(SHAPE);
        out.push(loader);
        out.push(count);
        out.extend_from_slice(pieces);
        out.extend_from_slice(tail);
        out
    }

    #[test]
    fn only_the_exact_wrapper_shape_names_a_program() {
        // The real wrapper's text is DisplayOS's (its tests check the
        // positive case with it); any other text is not the wrapper.
        let tail = [dawn_run::SOCKET, "=/usr/local/bin/claude"];
        assert_eq!(
            dawn_run::program(&argv(dawn_run::LOADER, "1", &["print(1)"], &tail)),
            None
        );
        assert_eq!(
            dawn_run::program(&argv("exec(x)", "1", &["print(1)"], &tail)),
            None
        );
        assert_eq!(
            dawn_run::program(&argv(dawn_run::LOADER, "01", &["a"], &tail)),
            None
        );
        assert_eq!(
            dawn_run::program(&argv(dawn_run::LOADER, "0", &[], &tail)),
            None
        );
        assert_eq!(
            dawn_run::program(&argv(dawn_run::LOADER, "9", &["a"], &tail)),
            None
        );
        assert_eq!(
            dawn_run::program(&["python3.11", "-c", dawn_run::LOADER]),
            None
        );
    }

    #[test]
    fn a_spawn_that_is_not_the_wrapper_is_left_to_the_ordinary_decision() {
        let env = ["KAGIROI_APP_NET=claude-code"];
        assert_eq!(
            decide_run_wrapper(Some("/usr/local/bin/claude"), &["claude"], &env, |_| None),
            Ok(None)
        );
        assert_eq!(
            decide_run_wrapper(
                Some(dawn_run::PYTHON),
                &["python3.11", "-c", "x"],
                &env,
                |_| None
            ),
            Ok(None)
        );
    }

    #[test]
    fn an_unregistered_python_script_has_no_network_grant() {
        use dawn_run::{PYTHON, grant_target};
        let script = "/usr/local/bin/helper";
        assert_eq!(grant_target(PYTHON, Some(script)), script);
        assert_eq!(grant_target(PYTHON, Some("-c")), PYTHON);
        assert_eq!(grant_target(PYTHON, None), PYTHON);
        assert_eq!(grant_target("/usr/bin/bash", Some(script)), "/usr/bin/bash");
        assert!(row_for_run_words(&[PYTHON, script, "status"]).is_none());
        assert!(row_for_run_words(&[PYTHON, "-c", "print(1)"]).is_none());
        assert!(row_for_run_words(&[PYTHON, "/tmp/helper"]).is_none());
        assert_eq!(
            row_for_run_words(&["/usr/local/bin/claude", "-p", "hi"]).map(|row| row.id),
            Some("claude-code")
        );
        assert!(row_for_run_words(&[]).is_none());
    }

    #[test]
    fn run_rows_are_the_declared_rows_for_the_program_path() {
        assert_eq!(
            row_for_run("/usr/local/bin/claude").map(|row| row.id),
            Some("claude-code")
        );
        assert!(row_for_run("/usr/local/bin/helper").is_none());
        assert!(row_for_run("/usr/bin/python3.11").is_none());
        // The Codex and browser rows are declared another way.
        assert!(row_for_run("/opt/kagiroi/codex/aarch64-unknown-linux-musl/bin/codex").is_none());
        assert!(row_for_run(DAWN_BROWSER_ELF_PATH).is_none());
    }
}

#[cfg(test)]
mod launcher_tests {
    use super::*;

    #[test]
    fn launcher_option_names_a_row_for_its_path() {
        let (row, rest) = extract_app_net_args(
            "/usr/local/bin/claude",
            &["app_net=claude-code", "-p", "hi"],
        )
        .unwrap();
        assert_eq!(row.unwrap().id, "claude-code");
        assert_eq!(rest, ["-p", "hi"]);
        let env = launch_env(row.unwrap());
        assert_eq!(env[0], "KAGIROI_APP_NET=claude-code");
        // What the launcher declares is what OrchestratorOS decides on.
        let env_refs: alloc::vec::Vec<&str> = env.iter().map(|e| e.as_str()).collect();
        assert_eq!(
            decide(
                Some("/usr/local/bin/claude"),
                Some(&CLAUDE_CODE_2_1_332_LINUX_ARM64_SHA256),
                &env_refs
            )
            .unwrap()
            .unwrap()
            .id,
            "claude-code"
        );
        assert_eq!(
            extract_app_net_args("/usr/local/bin/claude", &["--version"])
                .unwrap()
                .0,
            None
        );
        assert_eq!(
            extract_app_net_args("/usr/bin/python3.11", &["app_net=claude-code"]).unwrap_err(),
            AppNetArgError::PathDenied
        );
        assert_eq!(
            extract_app_net_args("/usr/local/bin/claude", &["app_net=nope"]).unwrap_err(),
            AppNetArgError::UnknownId
        );
        assert_eq!(
            extract_app_net_args(
                "/usr/local/bin/claude",
                &["app_net=claude-code", "app_net=claude-code"]
            )
            .unwrap_err(),
            AppNetArgError::Duplicate
        );
        // The browser row is only for the browser launch.
        assert_eq!(
            extract_app_net_args(DAWN_BROWSER_ELF_PATH, &["app_net=dawn-browser"]).unwrap_err(),
            AppNetArgError::UnknownId
        );
    }
}
