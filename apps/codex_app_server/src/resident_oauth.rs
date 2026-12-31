//! OAuth 2.1 on the residents' listener (SPEC-EXTERNAL-RESIDENT-V1 §12;
//! Issue #448, part 2).
//!
//! The authorization server is the invitation flow of part 1 seen through a
//! browser. `GET /oauth/authorize` checks the client, its redirect URI, PKCE
//! (S256 only) and the resource, then shows a page that asks for the code of
//! an invitation the owner issued for OAuth in the workbench (a code of the
//! direct flow never opens it). A matching code makes an admission
//! application bound to the client, its redirect URI, the PKCE challenge,
//! the resource and the state, and the waiting page shows a confirmation
//! value the owner types into the approval: the owner approves with presence
//! (`admit_resident`, bound to the client and the redirect host too), and
//! this server takes it only when the two agree. Then the page sends the browser to the
//! client's redirect URI with a code (60 s, one use) and RFC 9207 `iss`.
//! Nothing redirects before that (RFC 9700 4.11.2): every refusal before an
//! application is matched and decided is a page, so this server never sends
//! a browser to a registered URI on its own. The token endpoint
//! redeems the code with its PKCE verifier for an access token of 600 s
//! whose audience is this entrance's MCP resource, and rotates refresh
//! tokens (issued only for `offline_access`) with the reuse detection of
//! part 1.
//!
//! What this follows (official pages read 2026-11-23): ChatGPT's connectors
//! require PKCE S256, register with DCR when the metadata names a
//! registration endpoint, send `resource` on authorization and token
//! requests, and want `iss` on every authorization response. A client ID
//! metadata document (CIMD) is not offered: its client ID is an HTTPS URL
//! this server would have to fetch, and it has no TLS client. The MCP
//! 2026-07-28 authorization asks servers not to list `offline_access` in the
//! protected resource's scopes; a client that asks for it still gets a
//! rotating refresh token.
//!
//! The pages show where the browser goes once the owner approves
//! (「許可したあとの行き先」, the redirect host) before an invitation code is
//! typed and while the browser waits. They hold no script and one fixed
//! style, named by its hash in their policy. A
//! wrong invitation code counts against the client that typed it (five in
//! an invitation's lifetime, then it waits), never against an invitation.
//! The windows of registration and of the page are per client and per
//! source; a source is the relay's `Kagiroi-Relay-Source` only when the
//! Mac-side relay client proved it with the relay secret the server was
//! given (`--resident-relay-secret-file`), else the loopback's own.
//!
//! Nothing here grants anything by itself: an admission still needs the
//! owner's presence, and a token reaches only what the runtime's grant
//! allows. Codes and tokens are never logged; the only one put in a URL is
//! the authorization code the client's own redirect URI receives (RFC 6749
//! 4.1.2).

use super::*;
use std::collections::BTreeMap;

const CLIENTS_FILE: &str = "oauth_clients.json";
const CLIENTS_SCHEMA: &str = "kagiroi.resident.oauth_clients.v1";
const MAX_CLIENTS: usize = 64;
const MAX_REDIRECT_URIS: usize = 8;
const MAX_URI_CHARS: usize = 512;
const MAX_STATE_CHARS: usize = 512;
const MAX_FIELDS: usize = 32;
const MAX_FORM_BYTES: usize = 16 * 1024;
const MAX_AUTHORIZATIONS: usize = 64;
/// An authorization code lives this long and is taken once.
const CODE_MS: u64 = 60_000;
/// A registered client that never redeemed a code keeps its place this long
/// before a new registration may take it.
const UNUSED_CLIENT_MS: u64 = 10 * 60 * 1000;
/// Registrations and authorization pages are the OAuth entrances nothing
/// authenticates: windows of their own per client and per source, apart
/// from every connection's, and smaller.
const REGISTRATIONS_PER_MINUTE: u32 = 10;
const APPLICATIONS_PER_MINUTE: u32 = 10;
/// Wrong invitation codes one client may type within an invitation's
/// lifetime; then the page refuses that client until the window ends. A
/// wrong code never counts against an invitation: the page has no
/// invitation ID, so it would count against every open one, and anyone who
/// reaches the page could close them all (#448 review). Guessing stays out
/// of reach: 31^8 codes, an invitation lives 5 minutes, a source has 10
/// tries a minute and the registered clients are at most 64.
const CLIENT_WRONG_CODES: u32 = MAX_INVITATION_FAILURES as u32;
const WRONG_CODE_WINDOW_MS: u64 = MAX_INVITATION_LIFETIME_S * 1000;
/// The header a relay sets to the address its public request came from
/// (any such header a client sent is removed by the relay), and the proof
/// of it the Mac-side relay client adds. Without a relay secret configured,
/// or without a valid proof, the request is the loopback's own (`local`).
const SOURCE_HEADER: &str = "kagiroi-relay-source";
const PROOF_HEADER: &str = "kagiroi-relay-proof";
/// The one scope: a resident's operations, as far as the owner's grant
/// allows them.
pub(super) const SCOPE_RESIDENT: &str = "resident";
const SCOPE_OFFLINE: &str = "offline_access";
pub(super) const PROTECTED_RESOURCE_PATH: &str = "/.well-known/oauth-protected-resource";
const AUTHORIZATION_SERVER_PATH: &str = "/.well-known/oauth-authorization-server";
pub(super) const MCP_PATH: &str = "/mcp";
const AUTHORIZE_PATH: &str = "/oauth/authorize";
const WAIT_PATH: &str = "/oauth/authorize/wait";
const TOKEN_PATH: &str = "/oauth/token";
const REGISTER_PATH: &str = "/oauth/register";
/// The authorization pages: no script, no image, the one fixed style below
/// (its SHA-256), a form to this origin only.
const PAGE_CSP: &str = "default-src 'none'; style-src 'sha256-vz/ndTTXuKfbH/E+XzebF1OSvDCTAjLNNHLdlNx025c='; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";
/// The pages' whole style. A change of one byte changes the hash above.
const PAGE_STYLE: &str = concat!(
    ":root{color-scheme:light dark;--ink:#1d1d1f;--soft:#55565c;--line:#8d8e96;--bg:#f6f6f8;--card:#fff;--accent:#0b57d0;--on:#fff;--warn:#7a3e00}",
    "@media(prefers-color-scheme:dark){:root{--ink:#f2f2f5;--soft:#b4b5bd;--line:#7b7c86;--bg:#131316;--card:#1d1d22;--accent:#8ab4f8;--on:#0b1a33;--warn:#ffcc80}}",
    "*{box-sizing:border-box}",
    "body{margin:0;background:var(--bg);color:var(--ink);font:16px/26px -apple-system,BlinkMacSystemFont,sans-serif}",
    "main{max-width:440px;margin:0 auto;padding:20px}",
    "h1{margin:8px 0 16px;font-size:22px;line-height:30px}",
    "p{margin:0 0 16px;overflow-wrap:anywhere}",
    ".k{margin:0;color:var(--soft);font-size:13px;line-height:20px}",
    ".host{font-size:24px;line-height:32px;font-weight:600}",
    ".warn{color:var(--warn);font-weight:600}",
    "input{display:block;width:100%;height:56px;margin:4px 0 16px;padding:0 14px;border:1.5px solid var(--line);border-radius:10px;background:var(--card);color:inherit;font:24px/32px ui-monospace,Menlo,monospace;letter-spacing:.12em}",
    "button{display:block;width:100%;height:48px;margin:0 0 12px;border:1.5px solid var(--accent);border-radius:10px;background:var(--accent);color:var(--on);font:inherit;font-weight:600}",
    "button.quiet{background:transparent;border-color:var(--line);color:inherit}",
    ":focus-visible{outline:2px solid var(--accent);outline-offset:2px}",
    ".cells{display:flex;gap:8px;margin:0 0 16px}",
    ".cells b{flex:0 1 44px;height:56px;border:1.5px solid var(--line);border-radius:10px;background:var(--card);font:600 28px/53px ui-monospace,Menlo,monospace;text-align:center}",
);
const PAGE_TITLE: &str = "Kagiroi につなぐ";
/// What the pages say of the redirect host.
const GOES_TO: &str = "許可したあとの行き先";
const NOTHING_YET: &str = "この画面だけでは、まだ何も許可されません。";
const CROWDED: &str = "混み合っています。1分ほど待ってください。";
/// The waiting page asks again this often.
const WAIT_REFRESH_S: u64 = 3;
/// The confirmation value: characters of the invitation code alphabet.
const CONFIRMATION_CHARS: usize = 6;
/// The parameters of an authorization request the page carries back.
const AUTHORIZE_FIELDS: [&str; 8] = [
    "response_type",
    "client_id",
    "redirect_uri",
    "code_challenge",
    "code_challenge_method",
    "resource",
    "state",
    "scope",
];

// ------------------------------------------------------------------ URLs and forms

/// A URL as these checks read it: `scheme://host[:port][/path][?query]`,
/// visible ASCII only, no fragment, no user information.
struct UrlParts<'a> {
    scheme: &'a str,
    host: &'a str,
    port: Option<u16>,
    path: &'a str,
    query: Option<&'a str>,
}

fn split_url(url: &str) -> Option<UrlParts<'_>> {
    if url.is_empty()
        || url.len() > MAX_URI_CHARS
        || !url.bytes().all(|byte| byte.is_ascii_graphic())
        || url.contains(['#', '\\'])
    {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "https" | "http") {
        return None;
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        (&authority[..=close], &authority[close + 1..])
    } else {
        match authority.find(':') {
            Some(colon) => (&authority[..colon], &authority[colon..]),
            None => (authority, ""),
        }
    };
    let port = match port {
        "" => None,
        port => {
            let digits = port.strip_prefix(':')?;
            if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            Some(digits.parse::<u16>().ok().filter(|port| *port != 0)?)
        }
    };
    let (path, query) = match tail.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (tail, None),
    };
    Some(UrlParts {
        scheme,
        host,
        port,
        path,
        query,
    })
}

/// A DNS name: labels of letters, digits and inner hyphens, the last with a
/// letter (an IPv4 address is not a name).
fn dns_name(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && host
            .rsplit('.')
            .next()
            .is_some_and(|last| last.bytes().any(|b| b.is_ascii_alphabetic()))
}

/// The entrance as the outside reaches it (`--resident-public-url`):
/// `https://host[:port]`, or `http://127.0.0.1:<port>` / `http://localhost:<port>`
/// for a local test; no path, query, fragment or user.
pub fn public_url_valid(url: &str) -> bool {
    split_url(url).is_some_and(|parts| {
        parts.path.is_empty()
            && parts.query.is_none()
            && match parts.scheme {
                "https" => dns_name(parts.host),
                _ => matches!(parts.host, "127.0.0.1" | "localhost") && parts.port.is_some(),
            }
    })
}

/// A redirect URI a public client may register: `https` to a named host, or
/// `http` on the loopback for a local client (RFC 8252).
fn redirect_uri_valid(uri: &str) -> bool {
    split_url(uri).is_some_and(|parts| match parts.scheme {
        "https" => dns_name(parts.host),
        _ => matches!(parts.host, "127.0.0.1" | "localhost" | "[::1]"),
    })
}

/// The host a redirect URI goes back to, for the owner and the page.
pub(super) fn redirect_host(uri: &str) -> String {
    split_url(uri).map_or_else(String::new, |parts| parts.host.to_string())
}

/// `kcl-` and 32 lower-case hex characters.
pub(super) fn client_id_valid(value: &str) -> bool {
    value
        .strip_prefix("kcl-")
        .is_some_and(|rest| lower_hex(rest, 32))
}

/// An MCP resource this entrance may have named: a public URL and `/mcp`.
pub(super) fn resource_valid(value: &str) -> bool {
    value.strip_suffix(MCP_PATH).is_some_and(public_url_valid)
}

/// PKCE (RFC 7636): a verifier is 43 to 128 unreserved characters; an S256
/// challenge is its SHA-256 in unpadded base64url.
fn verifier_valid(value: &str) -> bool {
    (43..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

fn challenge_valid(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// `a=b&c=d` (a query, or a form body): each name once, percent-decoded,
/// `+` as a space, UTF-8. None for anything else.
fn fields(text: &str) -> Option<BTreeMap<String, String>> {
    let mut fields = BTreeMap::new();
    for pair in text.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, value) = (decode(name)?, decode(value)?);
        if fields.len() >= MAX_FIELDS || fields.insert(name, value).is_some() {
            return None;
        }
    }
    Some(fields)
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => {
                let digits = bytes.get(index + 1..index + 3)?;
                if !digits.iter().all(u8::is_ascii_hexdigit) {
                    return None;
                }
                decoded.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?);
                index += 2;
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

/// Percent-encodes everything but the unreserved characters.
fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn form_content(request: &HttpRequest) -> bool {
    request
        .headers
        .get("content-type")
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| {
            media
                .trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        })
}

/// A request's form body, bounded and strict.
fn form(request: &HttpRequest) -> Option<BTreeMap<String, String>> {
    if !form_content(request) || request.body.len() > MAX_FORM_BYTES {
        return None;
    }
    std::str::from_utf8(&request.body).ok().and_then(fields)
}

// ------------------------------------------------------------------ answers

/// A page of the authorization endpoint; `refresh` reloads `target` (a
/// path of this origin) after the seconds given.
fn page(status: u16, body: &str, refresh: Option<(u64, &str)>) -> Answer {
    let refresh = refresh.map_or_else(String::new, |(seconds, target)| {
        format!(
            "<meta http-equiv=\"refresh\" content=\"{seconds};url={}\">",
            escape(target)
        )
    });
    let html = format!(
        "<!doctype html>\n<html lang=\"ja\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"referrer\" content=\"no-referrer\">{refresh}<title>{PAGE_TITLE}</title>\
         <style>{PAGE_STYLE}</style></head><body><main>{body}</main></body></html>\n"
    );
    let mut answer = Answer::ok(status, Value::Null);
    answer.raw = Some(Raw {
        content_type: Some("text/html; charset=utf-8"),
        bytes: html.into_bytes(),
        csp: PAGE_CSP,
    });
    answer.headers.push(("X-Frame-Options", "DENY".into()));
    answer
}

fn message_page(status: u16, message: &str) -> Answer {
    page(
        status,
        &format!("<h1>{PAGE_TITLE}</h1><p>{}</p>", escape(message)),
        None,
    )
}

/// Where the browser goes once the owner approves, large.
fn goes_to(redirect_uri: &str) -> String {
    format!(
        "<p class=\"k\">{GOES_TO}</p><p class=\"host\">{}</p>",
        escape(&redirect_host(redirect_uri))
    )
}

/// The confirmation value's six characters in their cells, read out one by
/// one.
fn cells(confirmation: &str) -> String {
    let letters: Vec<char> = confirmation
        .chars()
        .filter(|character| *character != '-')
        .collect();
    let spaced: Vec<String> = letters.iter().map(char::to_string).collect();
    let boxes: String = letters
        .iter()
        .map(|letter| format!("<b>{}</b>", escape(&letter.to_string())))
        .collect();
    format!(
        "<p class=\"cells\" role=\"img\" aria-label=\"{}\">{boxes}</p>",
        escape(&spaced.join(" "))
    )
}

/// The answer of an OAuth endpoint while the owner's entrance is closed
/// (H6): as it answers when it cannot take a request now. None for every
/// other path.
pub(super) fn closed_answer(path: &str) -> Option<Answer> {
    let mut answer = match path {
        AUTHORIZE_PATH | WAIT_PATH => message_page(
            503,
            "この入口は、いま閉じています。作業サーバーが次に起動したら、接続元の画面から、もう一度始めてください。",
        ),
        REGISTER_PATH | TOKEN_PATH => oauth_error(503, "temporarily_unavailable"),
        _ => return None,
    };
    answer.retry_after_s = Some(60);
    Some(answer)
}

fn redirect(status: u16, location: String) -> Answer {
    let mut answer = Answer::empty(status);
    answer.headers.push(("Location", location));
    answer
}

/// `redirect_uri` with `parameters` added to its query (RFC 6749 4.1.2).
fn back_to(redirect_uri: &str, parameters: &[(&str, Option<&str>)]) -> String {
    let mut location = redirect_uri.to_string();
    let mut separator = if redirect_uri.contains('?') { '&' } else { '?' };
    for (name, value) in parameters {
        if let Some(value) = value {
            location.push(separator);
            location.push_str(name);
            location.push('=');
            location.push_str(&encode(value));
            separator = '&';
        }
    }
    location
}

pub(super) fn not_allowed(allow: &'static str) -> Answer {
    let mut answer = Answer::ok(405, json!({"error": "method_not_allowed"}));
    answer.headers.push(("Allow", allow.into()));
    answer
}

fn unavailable() -> Answer {
    Answer::ok(404, json!({"error": "oauth_unavailable"}))
}

/// An RFC 6749 5.2 error of the token or registration endpoint.
fn oauth_error(status: u16, error: &'static str) -> Answer {
    let mut answer = Answer::ok(status, json!({"error": error}));
    answer.headers.push(("Pragma", "no-cache".into()));
    answer
}

/// A window or budget refusal, as an OAuth endpoint says it.
fn busy(refused: Answer) -> Answer {
    let mut answer = oauth_error(
        if refused.status == 429 { 429 } else { 503 },
        "temporarily_unavailable",
    );
    answer.retry_after_s = refused.retry_after_s;
    answer
}

// ------------------------------------------------------------------ clients

/// A public client registered with DCR (RFC 7591). Nothing of it is secret.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClientV1 {
    client_id: String,
    /// Typed by whoever registered it: shown to the owner as unverified.
    client_name: String,
    redirect_uris: Vec<String>,
    registered_at_unix_ms: u64,
    /// A code of this client was redeemed: it never makes room for another.
    used: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientFileV1 {
    schema: String,
    clients: Vec<ClientV1>,
}

fn client_valid(client: &ClientV1) -> bool {
    client_id_valid(&client.client_id)
        && label_valid(&client.client_name)
        && (1..=MAX_REDIRECT_URIS).contains(&client.redirect_uris.len())
        && client
            .redirect_uris
            .iter()
            .all(|uri| redirect_uri_valid(uri))
}

/// `<state>/resident/oauth_clients.json`. An unreadable or malformed file is
/// never replaced: OAuth is then unavailable, the rest of the entrance not.
pub(super) fn load_clients(directory: &Path) -> Result<Vec<ClientV1>, &'static str> {
    match read_private(&directory.join(CLIENTS_FILE))? {
        None => Ok(Vec::new()),
        Some(bytes) => serde_json::from_slice::<ClientFileV1>(&bytes)
            .ok()
            .filter(|file| {
                file.schema == CLIENTS_SCHEMA
                    && file.clients.len() <= MAX_CLIENTS
                    && file.clients.iter().enumerate().all(|(index, client)| {
                        client_valid(client)
                            && !file.clients[..index]
                                .iter()
                                .any(|other| other.client_id == client.client_id)
                    })
            })
            .map(|file| file.clients)
            .ok_or("oauth_clients_invalid"),
    }
}

// ------------------------------------------------------------------ authorizations

/// A browser's authorization once its invitation code matched: bound to the
/// admission it made, until the owner decides and the client redeems its
/// code. Memory only.
pub(super) struct Authorization {
    session_id: String,
    admission_id: String,
    connection_id: String,
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    resource: String,
    state: Option<String>,
    scope: String,
    offline: bool,
    confirmation: String,
    created_at_unix_ms: u64,
    code: Option<AuthorizationCode>,
    /// A code was redeemed: the page says so and never redirects again.
    redeemed: bool,
}

struct AuthorizationCode {
    value: String,
    sha256: String,
    expires_at_unix_ms: u64,
    /// Its tokens are being saved: a second presentation meanwhile is
    /// refused without revoking (it is not known to be a replay yet).
    redeeming: bool,
    /// Its tokens were saved: a second presentation is a replay.
    used: bool,
}

/// Keeps an authorization while its admission may still be decided or its
/// code delivered, and a used code remembered (a second use revokes).
pub(super) fn retain_live(authorizations: &mut Vec<Authorization>, now: u64) {
    authorizations.retain(|authorization| {
        now < authorization
            .created_at_unix_ms
            .saturating_add(ADMISSION_HOLD_MS + CREDENTIAL_DELIVERY_MS)
    });
}

/// An authorization request as the client sent it, checked (RFC 6749 4.1.1,
/// RFC 7636, RFC 8707).
struct AuthorizeRequest {
    client: ClientV1,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    resource: String,
    scope: String,
    offline: bool,
}

/// The confirmation value of a waiting authorization: from its session
/// (which only the browser that applied holds) and its PKCE challenge, as
/// `ABC-DEF`. The owner types what the browser's page shows into the
/// approval, and this server compares the two (H3).
fn confirmation(session_id: &str, code_challenge: &str) -> String {
    let digest = sha256(
        format!("kagiroi.resident.oauth_confirmation.v1\0{session_id}\0{code_challenge}")
            .as_bytes(),
    );
    let letters: String = digest
        .iter()
        .take(CONFIRMATION_CHARS)
        .map(|byte| char::from(CODE_ALPHABET[usize::from(*byte) % CODE_ALPHABET.len()]))
        .collect();
    format!("{}-{}", &letters[..3], &letters[3..])
}

/// HMAC-SHA256 (RFC 2104) with a key of at most one block.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    assert!(key.len() <= 64, "a key of at most one block");
    let mut inner = [0x36u8; 64];
    let mut outer = [0x5cu8; 64];
    for (index, byte) in key.iter().enumerate() {
        inner[index] ^= byte;
        outer[index] ^= byte;
    }
    let inner = Sha256::new()
        .chain_update(inner)
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(outer)
        .chain_update(inner)
        .finalize()
        .into()
}

/// The key a relay's source header is proved with: from the backend secret
/// the Mac-side relay client presents, never from its SHA-256, which is all
/// the public side of the relay is given (it cannot make a proof).
pub(super) fn relay_proof_key(secret: &str) -> [u8; 32] {
    sha256(format!("kagiroi.resident.relay_proof_key.v1\0{secret}").as_bytes())
}

/// The proof of `source` that `relay_client.py` adds as `Kagiroi-Relay-Proof`:
/// 64 lower-case hex characters.
fn relay_source_proof(key: &[u8; 32], source: &str) -> String {
    hex(&hmac_sha256(
        key,
        format!("kagiroi.resident.relay_source.v1\0{source}").as_bytes(),
    ))
}

/// The relay's backend secret as `--resident-relay-secret-file` names it:
/// a private regular file of this user (mode 0600, no link), 32 to 4096
/// visible characters without spaces, as `relay_client.py` reads it.
pub fn read_relay_secret(path: &Path) -> Result<String, &'static str> {
    let bytes = read_private(path)
        .map_err(|_| "resident_relay_secret_unsafe")?
        .ok_or("resident_relay_secret_missing")?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| "resident_relay_secret_invalid")?
        .trim();
    if !(32..=4096).contains(&text.len()) || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("resident_relay_secret_invalid");
    }
    Ok(text.to_string())
}

/// A source as a relay names it: an address, never longer than 64.
fn source_shape(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b':' | b'-'))
}

/// The scope granted for `asked` and whether a refresh token goes with it;
/// None for a scope this server does not know.
fn granted_scope(asked: Option<&str>) -> Option<(String, bool)> {
    let mut offline = false;
    for item in asked
        .unwrap_or(SCOPE_RESIDENT)
        .split(' ')
        .filter(|item| !item.is_empty())
    {
        match item {
            SCOPE_RESIDENT => {}
            SCOPE_OFFLINE => offline = true,
            _ => return None,
        }
    }
    let scope = if offline {
        format!("{SCOPE_RESIDENT} {SCOPE_OFFLINE}")
    } else {
        SCOPE_RESIDENT.to_string()
    };
    Some((scope, offline))
}

// ------------------------------------------------------------------ the entrance's side

impl ResidentEntrance {
    /// The OAuth issuer and the base of every URL its metadata names: the
    /// owner's public URL, else this listener's own loopback address.
    pub(super) fn issuer(&self) -> Option<String> {
        self.public_url
            .clone()
            .or_else(|| self.listen.map(|address| format!("http://{address}")))
    }

    /// Where a request came from, for the windows of the unauthenticated
    /// entrances: `relay:<address>` when the relay's source header comes
    /// with its proof under the configured relay secret, else `local`, the
    /// loopback itself (a tunnel's requests are all `local`).
    fn source_of(&self, request: &HttpRequest) -> String {
        let proved = self.relay_proof_key.as_ref().and_then(|key| {
            let source = request.headers.get(SOURCE_HEADER)?;
            let proof = request.headers.get(PROOF_HEADER)?;
            let expected = relay_source_proof(key, source);
            (source_shape(source)
                && proof.len() == expected.len()
                && same(&sha256(proof.as_bytes()), &sha256(expected.as_bytes())))
            .then(|| format!("relay:{source}"))
        });
        proved.unwrap_or_else(|| "local".to_string())
    }

    /// Whether a relay proved this request's source.
    pub(super) fn via_relay(&self, request: &HttpRequest) -> bool {
        self.source_of(request) != "local"
    }

    /// The base the owner declared for the outside (`--resident-public-url`),
    /// unless it names this Mac itself.
    pub(super) fn declared_base(&self) -> Option<&str> {
        self.public_url
            .as_deref()
            .filter(|url| split_url(url).is_some_and(|parts| !loopback_host(parts.host)))
    }

    /// How far the entrance is declared to reach. Whether anything outside
    /// reaches it is known only once a request came.
    pub(super) fn reach(&self) -> &'static str {
        if self.declared_base().is_some() {
            "declared_public"
        } else {
            "mac_only"
        }
    }

    /// `Err(seconds)` while `client_id` waits for its wrong codes.
    fn wrong_codes_wait(&self, client_id: &str, now: u64) -> Result<(), u64> {
        match lock(&self.oauth_wrong_codes).get(client_id) {
            Some((start, count))
                if *count >= CLIENT_WRONG_CODES
                    && now >= *start
                    && now < start.saturating_add(WRONG_CODE_WINDOW_MS) =>
            {
                let wait = start
                    .saturating_add(WRONG_CODE_WINDOW_MS)
                    .saturating_sub(now);
                Err(wait.div_ceil(1000).max(1))
            }
            _ => Ok(()),
        }
    }

    /// Counts a wrong code of `client_id` in its window.
    fn count_wrong_code(&self, client_id: &str, now: u64) {
        let mut wrong = lock(&self.oauth_wrong_codes);
        if wrong.len() >= 1024 {
            wrong.retain(|_, (start, _)| now < start.saturating_add(WRONG_CODE_WINDOW_MS));
        }
        let window = wrong.entry(client_id.to_string()).or_insert((now, 0));
        if now >= window.0.saturating_add(WRONG_CODE_WINDOW_MS) || now < window.0 {
            *window = (now, 0);
        }
        window.1 = window.1.saturating_add(1);
    }

    /// The MCP resource: the audience of every OAuth access token.
    pub(super) fn resource(&self) -> Option<String> {
        self.issuer().map(|issuer| format!("{issuer}{MCP_PATH}"))
    }

    /// The protected resource metadata that a 401 of `/mcp` names.
    pub(super) fn resource_metadata_url(&self) -> Option<String> {
        self.issuer()
            .map(|issuer| format!("{issuer}{PROTECTED_RESOURCE_PATH}{MCP_PATH}"))
    }

    /// RFC 9728.
    fn protected_resource_metadata(&self) -> Option<Value> {
        let issuer = self.issuer()?;
        Some(json!({
            "resource": format!("{issuer}{MCP_PATH}"),
            "authorization_servers": [issuer],
            "bearer_methods_supported": ["header"],
            "scopes_supported": [SCOPE_RESIDENT],
            "resource_name": "Kagiroi resident entrance",
        }))
    }

    /// RFC 8414. No client ID metadata documents: see the module comment.
    fn authorization_server_metadata(&self) -> Option<Value> {
        let issuer = self.issuer()?;
        Some(json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}{AUTHORIZE_PATH}"),
            "token_endpoint": format!("{issuer}{TOKEN_PATH}"),
            "registration_endpoint": format!("{issuer}{REGISTER_PATH}"),
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": [SCOPE_RESIDENT, SCOPE_OFFLINE],
            "authorization_response_iss_parameter_supported": true,
            "client_id_metadata_document_supported": false,
        }))
    }

    /// What the residents' description says of OAuth.
    pub(super) fn oauth_description(&self) -> Value {
        let issuer = self.issuer();
        json!({
            "issuer": issuer,
            "authorization_server_metadata": issuer.as_ref()
                .map(|issuer| format!("{issuer}{AUTHORIZATION_SERVER_PATH}")),
            "protected_resource_metadata": self.resource_metadata_url(),
            "resource": self.resource(),
            "client_registration": "dcr (POST /oauth/register, public clients)",
            "cimd": "not supported: a client ID metadata document would have to be fetched over HTTPS, and this server has no TLS client",
            "pkce": "S256 only",
            "consent": "the code of an invitation the owner issued for OAuth, typed into the browser; then the owner's approval in the workbench with presence, only with the confirmation value of the browser's waiting page typed into it, which the server compares (a client name and a redirect host prove no identity); the presence binding names the client and the redirect host. The pages show the redirect host as where the browser goes once the owner approves",
            "wrong_codes": "counted per client: 5 within an invitation's lifetime, then that client waits; never counted against an invitation",
            "sources": "registration and the authorization page have windows per client and per source; a relay's source header counts only with its proof under --resident-relay-secret-file, else every request is the loopback's (behind a tunnel, one shared window)",
            "redirects": "none before an application is matched and decided: every earlier refusal, and the page's own cancel, is a page (RFC 9700 4.11.2)",
            "authorization_code_ttl_s": CODE_MS / 1000,
            "access_token_audience": "the MCP resource",
            "refresh_token": "only with offline_access; rotating, as for the invitation flow",
        })
    }

    fn client(&self, client_id: &str) -> Option<ClientV1> {
        lock(&self.clients)
            .as_ref()
            .ok()?
            .iter()
            .find(|client| client.client_id == client_id)
            .cloned()
    }

    /// Changes the registered clients, written before the change is kept.
    fn update_clients<T>(
        &self,
        change: impl FnOnce(&mut Vec<ClientV1>) -> Option<T>,
    ) -> Result<Option<T>, &'static str> {
        let mut held = lock(&self.clients);
        let clients = held.as_mut().map_err(|reason| *reason)?;
        let mut next = clients.clone();
        let Some(answer) = change(&mut next) else {
            return Ok(None);
        };
        let file = ClientFileV1 {
            schema: CLIENTS_SCHEMA.into(),
            clients: next.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|_| "oauth_clients_encode")?;
        replace_private(&self.directory, CLIENTS_FILE, &bytes)?;
        *clients = next;
        Ok(Some(answer))
    }

    /// An authorization request against the registered clients and this
    /// entrance's `resource`. Every refusal is a page: nothing redirects
    /// before an application is matched and decided.
    fn authorize_request(
        &self,
        fields: &BTreeMap<String, String>,
        resource: &str,
    ) -> Result<AuthorizeRequest, &'static str> {
        let client = fields
            .get("client_id")
            .and_then(|client_id| self.client(client_id))
            .ok_or("この接続元は登録されていません。")?;
        let redirect_uri = match fields.get("redirect_uri") {
            Some(uri) => uri.clone(),
            None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
            None => return Err("戻り先が指定されていません。"),
        };
        if !client.redirect_uris.contains(&redirect_uri) {
            return Err("戻り先が登録されていません。");
        }
        let state = fields.get("state").cloned();
        if state.as_ref().is_some_and(|state| {
            state.len() > MAX_STATE_CHARS || state.chars().any(char::is_control)
        }) {
            return Err("認可の要求の state が長すぎるか、制御文字を含みます。");
        }
        if fields.get("response_type").map(String::as_str) != Some("code") {
            return Err("この認可サーバーは response_type=code だけを受けます。");
        }
        let code_challenge = fields.get("code_challenge").cloned().unwrap_or_default();
        if fields.get("code_challenge_method").map(String::as_str) != Some("S256")
            || !challenge_valid(&code_challenge)
        {
            return Err("PKCE（S256）の code_challenge が必要です。");
        }
        if fields
            .get("resource")
            .is_some_and(|asked| asked != resource)
        {
            return Err("resource がこの入口の MCP の URL と違います。");
        }
        let (scope, offline) = granted_scope(fields.get("scope").map(String::as_str))
            .ok_or("知らない scope が求められました。")?;
        Ok(AuthorizeRequest {
            client,
            redirect_uri,
            state,
            code_challenge,
            resource: resource.into(),
            scope,
            offline,
        })
    }

    /// The page that asks for the invitation code, carrying the request back.
    fn consent_page(
        &self,
        request: &AuthorizeRequest,
        fields: &BTreeMap<String, String>,
        message: Option<&str>,
    ) -> Answer {
        let hidden: String = AUTHORIZE_FIELDS
            .iter()
            .filter_map(|name| {
                fields.get(*name).map(|value| {
                    format!(
                        "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
                        escape(value)
                    )
                })
            })
            .collect();
        let notice = message.map_or_else(String::new, |message| {
            format!("<p class=\"warn\">{}</p>", escape(message))
        });
        let body = format!(
            "<h1>{PAGE_TITLE}</h1>\
             <p>この画面は、あなたがいま自分で開いたものですか。違うときは閉じてください。何も起きません。</p>\
             {}<p>つなごうとしている相手の行き先でなければ、コードを入れないでください\
             （ChatGPTなら chatgpt.com）。</p>\
             {notice}<form method=\"post\" action=\"{AUTHORIZE_PATH}\">{hidden}\
             <label class=\"k\" for=\"code\">招待コード</label>\
             <input id=\"code\" name=\"invitation_code\" autocomplete=\"off\" \
             autocapitalize=\"characters\" spellcheck=\"false\" maxlength=\"16\">\
             <button type=\"submit\" name=\"decision\" value=\"apply\">申請する</button>\
             <button class=\"quiet\" type=\"submit\" name=\"decision\" value=\"deny\">やめる</button></form>\
             <p class=\"k\">{NOTHING_YET}</p>\
             <p class=\"k\">名乗った名前（確かめていません）: {}</p>",
            goes_to(&request.redirect_uri),
            escape(&request.client.client_name),
        );
        page(if message.is_some() { 400 } else { 200 }, &body, None)
    }

    /// The clients a live connection still uses (not revoked, a token not
    /// expired): they never make room for a registration.
    fn clients_in_use(&self, now: u64) -> std::collections::BTreeSet<String> {
        let held = lock(&self.credentials);
        held.as_ref()
            .map(|file| {
                file.connections
                    .iter()
                    .filter(|connection| {
                        connection.revoked.is_none()
                            && (connection
                                .access_tokens
                                .iter()
                                .any(|token| now < token.expires_at_unix_ms)
                                || connection
                                    .refresh_token
                                    .as_ref()
                                    .is_some_and(|token| now < token.expires_at_unix_ms))
                    })
                    .filter_map(|connection| connection.oauth.as_ref())
                    .map(|oauth| oauth.client_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The first tokens of an OAuth connection, for the code its client
    /// redeemed.
    fn issue_oauth(
        &self,
        connection_id: &str,
        offline: bool,
        now: u64,
    ) -> Result<(String, Option<String>), Code> {
        let access = secret("kra_").map_err(|_| Code::PersistenceFailed)?;
        let refresh = offline
            .then(|| secret("krr_"))
            .transpose()
            .map_err(|_| Code::PersistenceFailed)?;
        self.update(|file| {
            let connection = file
                .connections
                .iter_mut()
                .find(|connection| {
                    connection.connection_id == connection_id
                        && connection.revoked.is_none()
                        && connection.oauth.is_some()
                })
                .ok_or(Code::Unauthenticated)?;
            connection
                .access_tokens
                .retain(|live| now < live.expires_at_unix_ms);
            if connection.access_tokens.len() >= MAX_ACCESS_TOKENS {
                connection.access_tokens.remove(0);
            }
            connection.access_tokens.push(TokenDigestV1 {
                sha256: sha256_hex(&access),
                expires_at_unix_ms: now.saturating_add(ACCESS_TOKEN_TTL_MS),
            });
            if let Some(refresh) = &refresh {
                connection.refresh_token = Some(TokenDigestV1 {
                    sha256: sha256_hex(refresh),
                    expires_at_unix_ms: now.saturating_add(REFRESH_TOKEN_TTL_MS),
                });
            }
            Ok(())
        })?;
        Ok((access, refresh))
    }

    /// The end of a code's redemption: used once its tokens are `saved`; a
    /// failed save leaves it to the client's retry.
    fn redeemed(&self, connection_id: &str, saved: bool) {
        let mut waiting = lock(&self.waiting);
        if let Some(authorization) = waiting
            .authorizations
            .iter_mut()
            .find(|authorization| authorization.connection_id == connection_id)
        {
            if let Some(issued) = authorization.code.as_mut() {
                issued.redeeming = false;
                issued.used = saved;
            }
            authorization.redeemed = saved;
        }
    }

    fn token_answer(
        &self,
        access: &str,
        expires_at_unix_ms: u64,
        refresh: Option<&str>,
        scope: &str,
        now: u64,
    ) -> Answer {
        let mut body = json!({
            "access_token": access, "token_type": "Bearer",
            "expires_in": expires_at_unix_ms.saturating_sub(now).div_ceil(1000),
            "scope": scope,
        });
        if let Some(refresh) = refresh {
            body["refresh_token"] = json!(refresh);
        }
        let mut answer = Answer::ok(200, body);
        answer.headers.push(("Pragma", "no-cache".into()));
        answer
    }
}

// ------------------------------------------------------------------ the endpoints

impl HostApi {
    /// The OAuth and MCP endpoints of the residents' listener; None for
    /// every other path.
    pub(super) fn oauth_answer(
        &self,
        request: &HttpRequest,
        path: &str,
        query: &str,
        now: u64,
        identity: &Identity,
    ) -> Option<Answer> {
        let entrance = &self.resident;
        let method = request.method.as_str();
        let plain_get = method == "GET" && query.is_empty() && request.body.is_empty();
        Some(match path {
            PROTECTED_RESOURCE_PATH | "/.well-known/oauth-protected-resource/mcp" => {
                match entrance.protected_resource_metadata() {
                    Some(metadata) if plain_get => Answer::ok(200, metadata),
                    Some(_) => not_allowed("GET"),
                    None => unavailable(),
                }
            }
            AUTHORIZATION_SERVER_PATH => match entrance.authorization_server_metadata() {
                Some(metadata) if plain_get => Answer::ok(200, metadata),
                Some(_) => not_allowed("GET"),
                None => unavailable(),
            },
            REGISTER_PATH if method == "POST" => self.oauth_register(request, now),
            AUTHORIZE_PATH if method == "GET" => self.oauth_authorize(request, query, now),
            AUTHORIZE_PATH => self.oauth_apply(request, now),
            WAIT_PATH if method == "GET" => self.oauth_wait(query, now),
            TOKEN_PATH if method == "POST" => self.oauth_token(request, now),
            REGISTER_PATH | TOKEN_PATH => not_allowed("POST"),
            WAIT_PATH => not_allowed("GET"),
            MCP_PATH => self.mcp_answer(request, query, now, identity),
            _ => return None,
        })
    }

    /// `POST /oauth/register` (RFC 7591): a public client with exact
    /// redirect URIs. Unknown metadata is ignored, as the RFC asks.
    fn oauth_register(&self, request: &HttpRequest, now: u64) -> Answer {
        let entrance = &self.resident;
        if entrance.issuer().is_none() {
            return unavailable();
        }
        let source = entrance.source_of(request);
        let relayed = entrance.via_relay(request);
        if let Err(wait) = entrance.rate_with(
            &format!("oauth-register:source:{source}"),
            REGISTRATIONS_PER_MINUTE,
            now,
        ) {
            return busy(entrance.limited(now, wait));
        }
        let refused = |status, error: &'static str| {
            entrance.note(Stage::RegistrationRefused, relayed, None, Some(error), now);
            oauth_error(status, error)
        };
        let invalid = |error| refused(400, error);
        let Some(metadata) = json_content(request)
            .then(|| strict_json(&request.body).ok())
            .flatten()
            .and_then(|value| value.as_object().cloned())
        else {
            return invalid("invalid_client_metadata");
        };
        let strings = |name: &str| -> Option<Option<Vec<String>>> {
            match metadata.get(name) {
                None => Some(None),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| item.as_str().map(String::from))
                    .collect::<Option<Vec<_>>>()
                    .map(Some),
                Some(_) => None,
            }
        };
        let Some(Some(redirect_uris)) = strings("redirect_uris") else {
            return invalid("invalid_redirect_uri");
        };
        let mut unique = redirect_uris.clone();
        unique.sort();
        unique.dedup();
        if !(1..=MAX_REDIRECT_URIS).contains(&redirect_uris.len())
            || unique.len() != redirect_uris.len()
            || !redirect_uris.iter().all(|uri| redirect_uri_valid(uri))
        {
            return invalid("invalid_redirect_uri");
        }
        let grants_valid = strings("grant_types").is_some_and(|grants| {
            grants.is_none_or(|grants| {
                grants.iter().any(|grant| grant == "authorization_code")
                    && grants.iter().all(|grant| {
                        matches!(grant.as_str(), "authorization_code" | "refresh_token")
                    })
            })
        });
        let responses_valid = strings("response_types").is_some_and(|types| {
            types.is_none_or(|types| !types.is_empty() && types.iter().all(|kind| kind == "code"))
        });
        let method_valid = match metadata.get("token_endpoint_auth_method") {
            None => true,
            Some(method) => method == "none",
        };
        let scope_valid = match metadata.get("scope") {
            None => true,
            Some(Value::String(scope)) => granted_scope(Some(scope)).is_some(),
            Some(_) => false,
        };
        let client_name = match metadata.get("client_name") {
            None => Some("（名前なし）".to_string()),
            Some(Value::String(name)) if label_valid(name) => Some(name.clone()),
            Some(_) => None,
        };
        let Some(client_name) =
            client_name.filter(|_| grants_valid && responses_valid && method_valid && scope_valid)
        else {
            return invalid("invalid_client_metadata");
        };
        let Ok(client_id) = random_id("kcl-") else {
            return refused(503, "temporarily_unavailable");
        };
        let client = ClientV1 {
            client_id: client_id.clone(),
            client_name: client_name.clone(),
            redirect_uris: redirect_uris.clone(),
            registered_at_unix_ms: now,
            used: false,
        };
        let in_use = entrance.clients_in_use(now);
        let stored = entrance.update_clients(|clients| {
            if clients.len() >= MAX_CLIENTS {
                // The oldest client no live connection uses makes room: one
                // that never redeemed a code once it had its time, or one
                // whose connections were all revoked or ran out. None, and
                // nobody registers now.
                let oldest = clients.iter().position(|client| {
                    !in_use.contains(&client.client_id)
                        && (client.used
                            || now
                                >= client
                                    .registered_at_unix_ms
                                    .saturating_add(UNUSED_CLIENT_MS))
                })?;
                clients.remove(oldest);
            }
            clients.push(client);
            Some(())
        });
        match stored {
            Ok(Some(())) => {
                let hosts: std::collections::BTreeSet<String> =
                    redirect_uris.iter().map(|uri| redirect_host(uri)).collect();
                for host in hosts {
                    entrance.note(Stage::Registered, relayed, Some(&host), None, now);
                }
                let mut answer = Answer::ok(
                    201,
                    json!({
                        "client_id": client_id,
                        "client_id_issued_at": now / 1000,
                        "client_name": client_name,
                        "redirect_uris": redirect_uris,
                        "grant_types": ["authorization_code", "refresh_token"],
                        "response_types": ["code"],
                        "token_endpoint_auth_method": "none",
                    }),
                );
                answer.headers.push(("Pragma", "no-cache".into()));
                answer
            }
            Ok(None) | Err(_) => refused(503, "temporarily_unavailable"),
        }
    }

    /// `GET /oauth/authorize`: the request checked, then the page that asks
    /// for the owner's invitation code. Nothing is kept yet, and a refusal
    /// is a page, never a redirect.
    fn oauth_authorize(&self, request: &HttpRequest, query: &str, now: u64) -> Answer {
        let entrance = &self.resident;
        let Some(resource) = entrance.resource() else {
            return unavailable();
        };
        let Some(fields) = fields(query) else {
            return message_page(
                400,
                "認可の要求を読めません（同じ項目が二度あるか、形が違います）。",
            );
        };
        match entrance.authorize_request(&fields, &resource) {
            Ok(asked) => {
                entrance.note(
                    Stage::AuthorizeOpened,
                    entrance.via_relay(request),
                    Some(&redirect_host(&asked.redirect_uri)),
                    None,
                    now,
                );
                entrance.consent_page(&asked, &fields, None)
            }
            Err(message) => message_page(400, message),
        }
    }

    /// `POST /oauth/authorize`: the page's form. A code that matches an open
    /// OAuth invitation makes an admission application bound to this
    /// request; the browser then waits for the owner's decision on a page of
    /// this origin. Before that nothing redirects.
    fn oauth_apply(&self, request: &HttpRequest, now: u64) -> Answer {
        let entrance = &self.resident;
        let Some(resource) = entrance.resource() else {
            return unavailable();
        };
        let Some(fields) = form(request) else {
            return message_page(400, "送信内容を読めません。");
        };
        let authorize = match entrance.authorize_request(&fields, &resource) {
            Ok(authorize) => authorize,
            Err(message) => return message_page(400, message),
        };
        if fields.get("decision").map(String::as_str) == Some("deny") {
            return message_page(200, "やめました。この画面は閉じてかまいません。");
        }
        // A client that typed too many wrong codes waits; each client and
        // each source has its own small window of tries (every try counts,
        // a wrong one too): one cannot use up another's, nor guess at a pace.
        let client_id = authorize.client.client_id.clone();
        if let Err(wait) = entrance.wrong_codes_wait(&client_id, now) {
            let mut answer = message_page(
                429,
                &format!(
                    "違うコードが続いたため、いまは入力できません。{}分ほど待ってください。",
                    wait.div_ceil(60).max(1)
                ),
            );
            answer.retry_after_s = Some(wait);
            return answer;
        }
        let source = entrance.source_of(request);
        for key in [
            format!("oauth-apply:client:{client_id}"),
            format!("oauth-apply:source:{source}"),
        ] {
            if let Err(wait) = entrance.rate_with(&key, APPLICATIONS_PER_MINUTE, now) {
                let mut answer = message_page(429, CROWDED);
                answer.retry_after_s = Some(wait);
                return answer;
            }
        }
        let entered: String = fields
            .get("invitation_code")
            .map(|code| {
                code.chars()
                    .filter(|character| !matches!(character, ' ' | '-'))
                    .collect::<String>()
                    .to_ascii_uppercase()
            })
            .unwrap_or_default();
        if !(1..=MAX_CODE_CHARS).contains(&entered.len()) {
            return entrance.consent_page(
                &authorize,
                &fields,
                Some("招待コードを入力してください。"),
            );
        }
        // Everything drawn before an invitation is looked at.
        let drawn = (
            random_id("adm-"),
            random_id("conn-"),
            random_id("subj-"),
            random_id("oas-"),
            secret("krp_"),
        );
        let (
            Ok(admission_id),
            Ok(connection_id),
            Ok(subject_id),
            Ok(session_id),
            Ok(unused_poll_secret),
        ) = drawn
        else {
            return message_page(
                503,
                "いまは受け付けられません。少し待ってから、接続元の画面で、もう一度始めてください。",
            );
        };
        let digest = sha256(entered.as_bytes());
        let relayed = entrance.via_relay(request);
        let mut waiting = entrance.waiting_now(now);
        if waiting.admissions.len() >= MAX_ADMISSIONS
            || waiting.authorizations.len() >= MAX_AUTHORIZATIONS
        {
            return message_page(
                503,
                "届いている申請が多すぎます。少し待ってから、接続元の画面で、もう一度始めてください。",
            );
        }
        // Only OAuth invitations could match, each is compared, whichever
        // matches.
        let candidate = |invitation: &Invitation| {
            invitation.flow == InvitationFlow::Oauth && invitation.open(now)
        };
        let mut matched = None;
        for (index, invitation) in waiting.invitations.iter().enumerate() {
            if candidate(invitation) && same(&digest, &invitation.code_sha256) && matched.is_none()
            {
                matched = Some(index);
            }
        }
        let Some(index) = matched else {
            // A wrong code counts against the client that typed it, never
            // against an invitation (see `CLIENT_WRONG_CODES`).
            drop(waiting);
            entrance.count_wrong_code(&client_id, now);
            entrance.note(Stage::WrongCode, relayed, None, None, now);
            return entrance.consent_page(
                &authorize,
                &fields,
                Some("コードが違うか、期限が切れています。Macで作り直せます。"),
            );
        };
        // Only an accepted code takes a request of the residents' budget.
        if entrance.spend(now).is_err() {
            drop(waiting);
            return message_page(
                503,
                "この作業サーバーは、今の起動での受付を終えました。次の起動のあとで、接続元の画面から、もう一度始めてください。",
            );
        }
        let confirmation = confirmation(&session_id, &authorize.code_challenge);
        let invitation = &mut waiting.invitations[index];
        invitation.used = true;
        let application = Application {
            admission_id: admission_id.clone(),
            via: Via::Oauth,
            invitation_id: Some(invitation.invitation_id.clone()),
            label: invitation.label.clone(),
            task_id: invitation.task_id.clone(),
            role: invitation.role,
            operations: invitation.operations.clone(),
            grant_expires_at_unix_ms: invitation.grant_expires_at_unix_ms,
            client_name: authorize.client.client_name.clone(),
            applied_at_unix_ms: now,
            connection_id: connection_id.clone(),
            subject_id,
            oauth: Some(OAuthApplication {
                client_id: authorize.client.client_id.clone(),
                redirect_host: redirect_host(&authorize.redirect_uri),
                resource: authorize.resource.clone(),
                scope: authorize.scope.clone(),
                offline: authorize.offline,
                confirmation: Some(confirmation.clone()),
            }),
        };
        waiting.admissions.push(Admission {
            application,
            // Nobody holds it: the browser waits by its session instead.
            poll_secret_sha256: sha256(unused_poll_secret.as_bytes()),
            decision: Decision::Pending,
        });
        waiting.authorizations.push(Authorization {
            session_id: session_id.clone(),
            admission_id,
            connection_id,
            client_id: authorize.client.client_id,
            redirect_uri: authorize.redirect_uri,
            code_challenge: authorize.code_challenge,
            resource: authorize.resource,
            state: authorize.state,
            scope: authorize.scope,
            offline: authorize.offline,
            confirmation,
            created_at_unix_ms: now,
            code: None,
            redeemed: false,
        });
        drop(waiting);
        entrance.changed();
        redirect(303, format!("{WAIT_PATH}?session={session_id}"))
    }

    /// `GET /oauth/authorize/wait?session=`: shows the confirmation value
    /// until the owner decides, then sends the browser back to the client
    /// with a code (the same one until it is used or 60 s pass; a new one
    /// within the delivery window after the approval) or with
    /// `access_denied`. The landing that follows the form's POST is always a
    /// page of this origin; only a reload that page asked for (`next=1`)
    /// redirects to the client, so a browser's `form-action 'self'` never
    /// meets a redirect to another origin.
    fn oauth_wait(&self, query: &str, now: u64) -> Answer {
        let entrance = &self.resident;
        let Some(issuer) = entrance.issuer() else {
            return unavailable();
        };
        let parsed = fields(query);
        let session = parsed
            .as_ref()
            .and_then(|fields| fields.get("session").cloned())
            .filter(|session| {
                session
                    .strip_prefix("oas-")
                    .is_some_and(|rest| lower_hex(rest, 32))
            });
        let reloaded = parsed
            .as_ref()
            .is_some_and(|fields| fields.get("next").map(String::as_str) == Some("1"));
        let expired = || {
            message_page(
                404,
                "この画面の期限が切れました。接続元の画面から、もう一度始めてください。",
            )
        };
        let Some(session) = session else {
            return expired();
        };
        let next = format!("{WAIT_PATH}?session={session}&next=1");
        let mut waiting = entrance.waiting_now(now);
        let Some(position) = waiting
            .authorizations
            .iter()
            .position(|authorization| authorization.session_id == session)
        else {
            return expired();
        };
        let admission_id = waiting.authorizations[position].admission_id.clone();
        enum Decided {
            Waiting,
            Refused,
            Approved(u64),
        }
        let decided = waiting
            .admissions
            .iter()
            .find(|admission| admission.application.admission_id == admission_id)
            .map_or(Decided::Refused, |admission| match &admission.decision {
                Decision::Pending | Decision::Approving | Decision::Unanswered(_) => {
                    Decided::Waiting
                }
                Decision::Denied => Decided::Refused,
                Decision::Approved {
                    approved_at_unix_ms,
                    ..
                } => Decided::Approved(*approved_at_unix_ms),
            });
        let authorization = &mut waiting.authorizations[position];
        let target = goes_to(&authorization.redirect_uri);
        // A code redeemed is never sent again; one being redeemed keeps its
        // authorization (whose used mark tells a later replay) while its
        // tokens are saved, and the page waits (#448 review).
        if authorization.redeemed {
            return message_page(200, "鍵を渡しました。この画面は閉じてかまいません。");
        }
        if authorization
            .code
            .as_ref()
            .is_some_and(|code| code.redeeming)
        {
            return page(
                200,
                &format!(
                    "<h1>処理中です</h1><p>接続元へ鍵を渡しています。この画面は自動で更新されます。</p>{target}"
                ),
                Some((WAIT_REFRESH_S, next.as_str())),
            );
        }
        let decided_page = |what: &str| {
            page(
                200,
                &format!("<h1>{PAGE_TITLE}</h1><p>{}</p>{target}", escape(what)),
                Some((0, next.as_str())),
            )
        };
        match decided {
            Decided::Waiting => page(
                200,
                &format!(
                    "<h1>Macで許可してください</h1>{}\
                     <p>この6文字を、Macの作業画面に入力します。</p>{target}\
                     <p class=\"k\">{NOTHING_YET}</p>",
                    cells(&authorization.confirmation)
                ),
                Some((WAIT_REFRESH_S, next.as_str())),
            ),
            Decided::Refused if !reloaded => {
                decided_page("許可されませんでした。接続元へ戻ります。")
            }
            Decided::Refused => {
                let location = back_to(
                    &authorization.redirect_uri,
                    &[
                        ("error", Some("access_denied")),
                        ("state", authorization.state.as_deref()),
                        ("iss", Some(issuer.as_str())),
                    ],
                );
                waiting.authorizations.remove(position);
                redirect(302, location)
            }
            Decided::Approved(_) if !reloaded => decided_page("許可されました。接続元へ戻ります。"),
            Decided::Approved(approved_at) => {
                let live = authorization
                    .code
                    .as_ref()
                    .is_some_and(|code| !code.used && now < code.expires_at_unix_ms);
                if !live {
                    if now >= approved_at.saturating_add(CREDENTIAL_DELIVERY_MS) {
                        let location = back_to(
                            &authorization.redirect_uri,
                            &[
                                ("error", Some("access_denied")),
                                ("state", authorization.state.as_deref()),
                                ("iss", Some(issuer.as_str())),
                            ],
                        );
                        waiting.authorizations.remove(position);
                        return redirect(302, location);
                    }
                    let Ok(value) = secret("kac_") else {
                        return message_page(
                            503,
                            "いまは受け付けられません。少し待ってから、この画面を読み込み直してください。",
                        );
                    };
                    authorization.code = Some(AuthorizationCode {
                        sha256: sha256_hex(&value),
                        value,
                        expires_at_unix_ms: now.saturating_add(CODE_MS),
                        redeeming: false,
                        used: false,
                    });
                }
                let code = authorization.code.as_ref().map(|code| code.value.as_str());
                redirect(
                    302,
                    back_to(
                        &authorization.redirect_uri,
                        &[
                            ("code", code),
                            ("state", authorization.state.as_deref()),
                            ("iss", Some(issuer.as_str())),
                        ],
                    ),
                )
            }
        }
    }

    /// `POST /oauth/token` (RFC 6749 4.1.3 and 6, RFC 7636, RFC 8707).
    fn oauth_token(&self, request: &HttpRequest, now: u64) -> Answer {
        let entrance = &self.resident;
        let Some(resource) = entrance.resource() else {
            return unavailable();
        };
        let Some(fields) = form(request) else {
            return oauth_error(400, "invalid_request");
        };
        if fields
            .get("resource")
            .is_some_and(|asked| *asked != resource)
        {
            return oauth_error(400, "invalid_target");
        }
        match fields.get("grant_type").map(String::as_str) {
            Some("authorization_code") => {
                self.redeem_code(&fields, &resource, entrance.via_relay(request), now)
            }
            Some("refresh_token") => self.refresh_oauth(&fields, &resource, now),
            Some(_) => oauth_error(400, "unsupported_grant_type"),
            None => oauth_error(400, "invalid_request"),
        }
    }

    /// A code for its first tokens: once, within 60 s, by its client, with
    /// its redirect URI and its PKCE verifier. It is used once its tokens
    /// are saved (a save that fails leaves it for a retry); presented again
    /// after that, it revokes the connection it made.
    fn redeem_code(
        &self,
        fields: &BTreeMap<String, String>,
        resource: &str,
        via_relay_proof: bool,
        now: u64,
    ) -> Answer {
        let entrance = &self.resident;
        let field = |name: &str| fields.get(name).map(String::as_str);
        let (Some(code), Some(verifier), Some(client_id), Some(redirect_uri)) = (
            field("code"),
            field("code_verifier"),
            field("client_id"),
            field("redirect_uri"),
        ) else {
            return oauth_error(400, "invalid_request");
        };
        if !token_shape(code) || !verifier_valid(verifier) {
            return oauth_error(400, "invalid_grant");
        }
        let digest = sha256_hex(code);
        let challenge = base64url_encode(&sha256(verifier.as_bytes()));
        let mut waiting = entrance.waiting_now(now);
        let Some(authorization) = waiting.authorizations.iter_mut().find(|authorization| {
            authorization
                .code
                .as_ref()
                .is_some_and(|issued| issued.sha256 == digest)
        }) else {
            return oauth_error(400, "invalid_grant");
        };
        let issued = authorization.code.as_ref().expect("the code just matched");
        if issued.used {
            let connection_id = authorization.connection_id.clone();
            drop(waiting);
            self.revoke_replayed(&connection_id, "authorization_code_reused");
            return oauth_error(400, "invalid_grant");
        }
        if issued.redeeming
            || now >= issued.expires_at_unix_ms
            || authorization.client_id != client_id
            || authorization.redirect_uri != redirect_uri
            || authorization.code_challenge != challenge
            || authorization.resource != resource
        {
            return oauth_error(400, "invalid_grant");
        }
        // The code and its verifier authenticate: the connection's window
        // and a request of the residents' budget, before the code is taken.
        let connection_id = authorization.connection_id.clone();
        if let Err(refused) = entrance
            .window(&format!("connection:{connection_id}"), now)
            .and_then(|()| entrance.spend(now))
        {
            return busy(refused);
        }
        if let Some(issued) = authorization.code.as_mut() {
            issued.redeeming = true;
        }
        let (offline, scope, client_id) = (
            authorization.offline,
            authorization.scope.clone(),
            authorization.client_id.clone(),
        );
        drop(waiting);
        let saved = entrance.issue_oauth(&connection_id, offline, now);
        entrance.redeemed(&connection_id, saved.is_ok());
        match saved {
            Ok((access, refresh)) => {
                entrance.note_token(&connection_id, via_relay_proof, now);
                // The client completed an authorization: it keeps its place
                // while a connection of it lives.
                let _ = entrance.update_clients(|clients| {
                    let client = clients
                        .iter_mut()
                        .find(|client| client.client_id == client_id && !client.used)?;
                    client.used = true;
                    Some(())
                });
                entrance.token_answer(
                    &access,
                    now.saturating_add(ACCESS_TOKEN_TTL_MS),
                    refresh.as_deref(),
                    &scope,
                    now,
                )
            }
            Err(Code::Unauthenticated) => oauth_error(400, "invalid_grant"),
            Err(_) => oauth_error(503, "temporarily_unavailable"),
        }
    }

    /// A refresh token of an OAuth connection, rotated for its own client
    /// only. A used one presented again revokes the connection (but for the
    /// 30 s grace of the one just replaced, as in part 1).
    fn refresh_oauth(&self, fields: &BTreeMap<String, String>, resource: &str, now: u64) -> Answer {
        let entrance = &self.resident;
        let (Some(token), Some(client_id)) = (fields.get("refresh_token"), fields.get("client_id"))
        else {
            return oauth_error(400, "invalid_request");
        };
        if !token_shape(token) {
            return oauth_error(400, "invalid_grant");
        }
        if let Some(scope) = fields.get("scope")
            && granted_scope(Some(scope)).is_none()
        {
            return oauth_error(400, "invalid_scope");
        }
        let client = Some((client_id.as_str(), resource));
        if let Some(connection_id) = entrance.refresh_target(token, now, client)
            && let Err(refused) = entrance
                .window(&format!("connection:{connection_id}"), now)
                .and_then(|()| entrance.spend(now))
        {
            return busy(refused);
        }
        match entrance.refresh(token, now, client) {
            Ok(Refreshed::Issued(issued)) => entrance.token_answer(
                &issued.access_token,
                issued.access_expires_at_unix_ms,
                Some(&issued.refresh_token),
                &format!("{SCOPE_RESIDENT} {SCOPE_OFFLINE}"),
                now,
            ),
            Ok(Refreshed::Reused(connection_id)) => {
                self.revoke_replayed(&connection_id, "refresh_token_reused");
                oauth_error(400, "invalid_grant")
            }
            Err(Code::Unauthenticated) => oauth_error(400, "invalid_grant"),
            Err(_) => oauth_error(503, "temporarily_unavailable"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_forms_and_scopes_are_read_strictly() {
        assert!(public_url_valid("https://kagiroi.example.net"));
        assert!(public_url_valid("https://kagiroi.example.net:8443"));
        assert!(public_url_valid("http://127.0.0.1:12082"));
        for refused in [
            "https://kagiroi.example.net/",
            "https://kagiroi.example.net/base",
            "https://user@kagiroi.example.net",
            "https://kagiroi.example.net?x=1",
            "http://kagiroi.example.net:80",
            "http://127.0.0.1",
            "https://10.0.0.1",
            "https://kagiroi.example.net:+80",
            "ftp://kagiroi.example.net",
        ] {
            assert!(!public_url_valid(refused), "{refused}");
        }
        assert!(redirect_uri_valid(
            "https://chatgpt.com/connector_platform_oauth_redirect"
        ));
        assert!(redirect_uri_valid("http://127.0.0.1:43123/callback"));
        assert!(redirect_uri_valid("http://[::1]:43123/callback"));
        for refused in [
            "http://evil.example/callback",
            "https://chatgpt.com/cb#fragment",
            "https://chatgpt.com/c b",
            "javascript:alert(1)",
        ] {
            assert!(!redirect_uri_valid(refused), "{refused}");
        }
        let parsed = fields("a=b%20c&d=e+f&empty=").unwrap();
        assert_eq!(parsed["a"], "b c");
        assert_eq!(parsed["d"], "e f");
        assert_eq!(parsed["empty"], "");
        assert!(fields("a=1&a=2").is_none());
        assert!(fields("a=%zz").is_none());
        assert!(fields("a=%+1").is_none());
        assert_eq!(
            decode(&encode("https://x.test/?a=b&c=ネ")).unwrap(),
            "https://x.test/?a=b&c=ネ"
        );
        assert_eq!(granted_scope(None).unwrap(), ("resident".into(), false));
        assert_eq!(
            granted_scope(Some("resident offline_access")).unwrap(),
            ("resident offline_access".into(), true)
        );
        assert!(granted_scope(Some("admin")).is_none());
        assert_eq!(
            back_to(
                "https://c.test/cb?x=1",
                &[("code", Some("a b")), ("state", None)]
            ),
            "https://c.test/cb?x=1&code=a%20b"
        );
        assert_eq!(
            escape("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }

    #[test]
    fn relay_source_proofs_are_hmac_sha256_under_a_key_of_the_secret() {
        // RFC 4231 test case 2.
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // The same vector as tools/kagiroi_resident_relay/tests/relay_test.py.
        let key = relay_proof_key("relay-test-secret-0123456789-abcdefghijklmnop");
        assert_eq!(
            relay_source_proof(&key, "198.51.100.7"),
            "15838f725e1e0300bdab8fe4498cc9c6acbb5cb1002dc72524dfe1d425252303"
        );
        // The relay's public side holds only the secret's SHA-256: the key
        // is not that.
        assert_ne!(
            key,
            sha256(b"relay-test-secret-0123456789-abcdefghijklmnop")
        );
    }

    #[test]
    fn pkce_checks_the_rfc_7636_example() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert!(verifier_valid(verifier));
        let challenge = base64url_encode(&sha256(verifier.as_bytes()));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert!(challenge_valid(&challenge));
        assert!(!verifier_valid("short"));
    }

    /// A reload of the waiting page while the client's code is being
    /// redeemed waits on a page and keeps the authorization: once the
    /// tokens are saved the page says so, and the same code presented again
    /// is a replay that revokes the connection (#448 review).
    #[test]
    fn outside_isolation_a_reload_while_the_code_is_redeemed_waits_and_keeps_the_used_mark() {
        use kagiroi_task_runtime::FileTaskStore;
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let repository = root.join("repository");
        std::fs::create_dir(&repository).unwrap();
        let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
        let api = HostApi::new(store, &repository, "127.0.0.1:12081".parse().unwrap())
            .unwrap()
            .with_resident_listen(Some("127.0.0.1:12082".parse().unwrap()));
        let entrance = &api.resident;
        let now = entrance.clock.now();
        let session = format!("oas-{}", "1".repeat(32));
        let connection_id = format!("conn-{}", "2".repeat(32));
        let code = format!("kac_{}", "A".repeat(43));
        let verifier = "v".repeat(43);
        let challenge = base64url_encode(&sha256(verifier.as_bytes()));
        let resource = entrance.resource().unwrap();
        let redirect_uri = "https://chatgpt.com/connector_platform_oauth_redirect";
        entrance
            .update(|file| {
                file.connections.push(ConnectionV1 {
                    connection_id: connection_id.clone(),
                    subject_id: format!("subj-{}", "3".repeat(32)),
                    client_name: "ChatGPT".into(),
                    display_name: "アシスタント".into(),
                    provider: "local_test".into(),
                    tasks: Vec::new(),
                    created_at_unix_ms: now,
                    revoked: None,
                    access_tokens: Vec::new(),
                    refresh_token: None,
                    used_refresh_tokens: Vec::new(),
                    previous_refresh: None,
                    oauth: Some(OAuthConnectionV1 {
                        client_id: format!("kcl-{}", "4".repeat(32)),
                        resource: resource.clone(),
                        scope: SCOPE_RESIDENT.into(),
                        offline: false,
                    }),
                });
                Ok(())
            })
            .unwrap();
        {
            let mut waiting = lock(&entrance.waiting);
            let admission_id = format!("adm-{}", "5".repeat(32));
            waiting.admissions.push(Admission {
                application: Application {
                    admission_id: admission_id.clone(),
                    via: Via::Oauth,
                    invitation_id: Some("invitation".into()),
                    label: None,
                    task_id: format!("task-{}", "6".repeat(64)),
                    role: ResidentRoleV1::Reader,
                    operations: vec![OperationKindV1::Observe],
                    grant_expires_at_unix_ms: now + 3_600_000,
                    client_name: "ChatGPT".into(),
                    applied_at_unix_ms: now,
                    connection_id: connection_id.clone(),
                    subject_id: format!("subj-{}", "3".repeat(32)),
                    oauth: None,
                },
                poll_secret_sha256: [0; 32],
                decision: Decision::Approved {
                    credential: None,
                    grant_epoch: 1,
                    writer_epoch: 0,
                    approved_at_unix_ms: now,
                    delivered: false,
                    dropped: None,
                },
            });
            waiting.authorizations.push(Authorization {
                session_id: session.clone(),
                admission_id,
                connection_id: connection_id.clone(),
                client_id: format!("kcl-{}", "4".repeat(32)),
                redirect_uri: redirect_uri.into(),
                code_challenge: challenge,
                resource: resource.clone(),
                state: None,
                scope: SCOPE_RESIDENT.into(),
                offline: false,
                confirmation: "ABC-DEF".into(),
                created_at_unix_ms: now,
                code: Some(AuthorizationCode {
                    sha256: sha256_hex(&code),
                    value: code.clone(),
                    expires_at_unix_ms: now + CODE_MS,
                    redeeming: true,
                    used: false,
                }),
                redeemed: false,
            });
        }
        let text = |answer: &Answer| {
            String::from_utf8(answer.raw.as_ref().unwrap().bytes.clone()).unwrap()
        };
        let reload = format!("session={session}&next=1");
        let busy = api.oauth_wait(&reload, now);
        assert_eq!(busy.status, 200);
        assert!(busy.headers.iter().all(|(name, _)| *name != "Location"));
        assert!(text(&busy).contains("処理中"), "{}", text(&busy));
        assert!(
            text(&busy).contains(
                "<p class=\"k\">許可したあとの行き先</p><p class=\"host\">chatgpt.com</p>"
            )
        );
        assert_eq!(lock(&entrance.waiting).authorizations.len(), 1, "kept");
        // The tokens are saved, as `redeem_code` marks it.
        entrance.redeemed(&connection_id, true);
        let done = api.oauth_wait(&reload, now);
        assert_eq!(done.status, 200);
        assert!(text(&done).contains("鍵を渡しました。この画面は閉じてかまいません。"));
        // The same code again is a replay: refused, and the connection is
        // revoked.
        let mut fields = BTreeMap::new();
        for (name, value) in [
            ("code", code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("client_id", &format!("kcl-{}", "4".repeat(32))),
            ("redirect_uri", redirect_uri),
        ] {
            fields.insert(name.to_string(), value.to_string());
        }
        let replay = api.redeem_code(&fields, &resource, false, now);
        assert_eq!(replay.status, 400);
        assert_eq!(replay.body["error"], "invalid_grant");
        let revoked = lock(&entrance.credentials)
            .as_ref()
            .unwrap()
            .connections
            .iter()
            .any(|connection| {
                connection.connection_id == connection_id
                    && connection.revoked.as_deref() == Some("authorization_code_reused")
            });
        assert!(revoked, "the replay revoked the connection");
    }
}
