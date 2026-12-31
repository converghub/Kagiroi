#![cfg(feature = "host-runtime")]
//! The resident entrance (#448, SPEC-EXTERNAL-RESIDENT-V1 §12) over real
//! HTTP: these tests are the mock client, each named with the acceptance ID
//! it covers. Residents talk to their own listener over TCP. The owner's
//! calls go to the host API in process with its loopback Host header, except
//! in the tests that run a whole server, where both sides go over TCP.

use codex_app_server::host::resident_http::ResidentService;
use codex_app_server::host::{HostApi, HostServerConfig, HttpRequest, serve};
use kagiroi_task_runtime::presence::base64url_encode;
use kagiroi_task_runtime::presence::kagiroi_pqc::pkcs8::EncodePublicKey;
use kagiroi_task_runtime::presence::kagiroi_pqc::{KeyInit, Keypair, Signer};
use kagiroi_task_runtime::presence::kagiroi_pqc::{Signature, SigningKey};
use kagiroi_task_runtime::resident::GrantChangeV1;
use kagiroi_task_runtime::storage::StorageBudget;
use kagiroi_task_runtime::{FileTaskStore, TaskEventV1, TaskState, runner};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// OAuth and MCP on the residents' listener (#448 part 2).
#[path = "resident_http/oauth.rs"]
mod oauth;

const OWNER: &str = "127.0.0.1:12081";
const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The owner's passkey: a fixed-seed P-256 key that signs exactly what a
/// platform authenticator signs on the owner's localhost page.
struct Passkey {
    key: SigningKey,
    id: Vec<u8>,
    origin: String,
}

impl Passkey {
    fn new(seed: u8, origin: &str) -> Self {
        Self {
            key: SigningKey::new_from_slice(&[seed; 32]).unwrap(),
            id: (0..32)
                .map(|index: u8| seed ^ index.wrapping_mul(7))
                .collect(),
            origin: origin.into(),
        }
    }

    fn client(&self, kind: &str, challenge: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"{kind}","challenge":"{challenge}","origin":"{}","crossOrigin":false}}"#,
            self.origin
        )
        .into_bytes()
    }

    fn registration(&self, options: &Value) -> Value {
        let challenge = options["challenge"].as_str().unwrap();
        let raw_key = self.key.verifying_key().encode();
        let mut data = digest(b"localhost").to_vec();
        data.push(0x45); // user present, user verified, attested credential data
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&[0; 16]);
        data.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
        data.extend_from_slice(&self.id);
        data.extend_from_slice(&[0xa3, 1, 7, 3, 0x38, 49, 0x20, 0x59, 0x0a, 0x20]);
        data.extend_from_slice(raw_key.as_slice());

        let spki = self.key.verifying_key().to_public_key_der().unwrap();
        json!({"challenge": challenge, "label": "このMac", "credential": {
            "id": base64url_encode(&self.id),
            "client_data_json": base64url_encode(&self.client("webauthn.create", challenge)),
            "authenticator_data": base64url_encode(&data),
            "public_key_spki": base64url_encode(spki.as_bytes()),
            "public_key_algorithm": -50, "authenticator_attachment": "platform"}})
    }

    fn assertion(&self, challenge: &str) -> Value {
        let mut data = digest(b"localhost").to_vec();
        data.push(0x05); // user present, user verified
        data.extend_from_slice(&0u32.to_be_bytes());
        let client = self.client("webauthn.get", challenge);
        let signature: Signature = self.key.sign(&[data.as_slice(), &digest(&client)].concat());
        json!({"challenge": challenge, "credential_id": base64url_encode(&self.id),
               "client_data_json": base64url_encode(&client),
               "authenticator_data": base64url_encode(&data),
               "signature": base64url_encode(signature.encode().as_slice()),
               "authenticator_attachment": "platform"})
    }
}

/// One HTTP answer as the client saw it.
struct Answer {
    status: u16,
    head: String,
    body: Value,
}

impl Answer {
    fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head
            .split("\r\n")
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }

    /// The answer without what changes from one request to the next: the
    /// generation's remaining time and requests.
    fn stable(&self) -> Value {
        let mut body = self.body.clone();
        if let Some(object) = body.as_object_mut() {
            object.remove("generation");
        }
        body
    }
}

fn exchange(address: SocketAddr, raw: &[u8]) -> Answer {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        match TcpStream::connect(address) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Err(error) => panic!("nothing listens at {address}: {error}"),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    stream.write_all(raw).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("complete response headers");
    let head = String::from_utf8(response[..end].to_vec()).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let body = serde_json::from_slice(&response[end + 4..]).unwrap_or(Value::Null);
    Answer { status, head, body }
}

/// A request as a client sends it: the token only in the Authorization header.
fn send(
    address: SocketAddr,
    method: &str,
    target: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Answer {
    let bytes = body.map(|body| serde_json::to_vec(body).unwrap());
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {address}\r\n");
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(bytes) = &bytes {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            bytes.len()
        ));
    }
    head.push_str("\r\n");
    let mut raw = head.into_bytes();
    raw.extend_from_slice(bytes.as_deref().unwrap_or_default());
    exchange(address, &raw)
}

fn owner_request(method: &str, target: &str, body: Option<Value>) -> HttpRequest {
    let mut headers = BTreeMap::new();
    headers.insert("host".into(), OWNER.into());
    if body.is_some() {
        headers.insert("content-type".into(), "application/json".into());
    }
    HttpRequest {
        method: method.into(),
        target: target.into(),
        headers,
        body: body
            .map(|value| serde_json::to_vec(&value).unwrap())
            .unwrap_or_default(),
    }
}

/// The owner's first passkey, with the one-time code a server shows at
/// start (#445), through the host API in process.
fn register_first_passkey(api: &HostApi, key: &Passkey) {
    let code = api
        .issue_owner_presence_bootstrap_code()
        .unwrap()
        .expect("a first-passkey code while none is registered");
    let call = |target: &str, body: Value| {
        let response = api.handle(&owner_request("POST", target, Some(body)));
        (
            response.status,
            serde_json::from_slice::<Value>(&response.body).unwrap(),
        )
    };
    let (status, options) = call(
        "/owner/presence/register/options",
        json!({"bootstrap_code": code}),
    );
    assert_eq!(status, 200, "{options}");
    let mut registration = key.registration(&options);
    registration["bootstrap_code"] = json!(code);
    let (status, registered) = call("/owner/presence/register", registration);
    assert_eq!(status, 200, "{registered}");
}

/// A create v4 body for `repository`.
fn resident_task(repository: &Path, request_id: &str, expires_at_unix_ms: u64) -> Value {
    json!({
        "schema": "kagiroi.task.create.v4", "request_id": request_id,
        "intent": "外部の住人と一緒に直す", "service": "sample",
        "source": {"repository": repository, "commit": "a".repeat(40)},
        "work": {
            "kind": "external_resident", "profile": "rust_cargo_test",
            "path_scope": ["src/lib.rs", "tests"], "read_scope": ["src", "tests", "Cargo.toml"],
            "execute_profiles": ["rust_cargo_test"], "base_tree_visible_to_execute": true,
            "max_candidates": 3,
            "expires_at_unix_ms": expires_at_unix_ms, "follows": null,
        },
        "budget": {"max_wall_time_ms": 3600000, "max_output_bytes": 8388608, "max_steps": 64, "max_attempts": 1},
    })
}

fn interact(text: &str) -> Value {
    json!({"panel": "progress", "action": "message", "text": text})
}

/// An admitted resident as the client keeps it.
#[derive(Clone)]
struct Resident {
    task_id: String,
    subject_id: String,
    grant_epoch: u64,
    access_token: String,
    refresh_token: String,
    grant_expires_at_unix_ms: u64,
}

/// A host API with its residents' listener on an ephemeral loopback port
/// and a registered owner passkey.
struct Entrance {
    _temp: TempDir,
    repository: PathBuf,
    store: Arc<FileTaskStore>,
    api: Arc<HostApi>,
    _service: ResidentService,
    address: SocketAddr,
    clock: Arc<AtomicU64>,
    key: Passkey,
    installation_id: String,
}

impl Entrance {
    fn new() -> Self {
        Self::with(|api| api)
    }

    fn with(configure: impl FnOnce(HostApi) -> HostApi) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let repository = root.join("repository");
        fs::create_dir(&repository).unwrap();
        let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let clock = Arc::new(AtomicU64::new(0));
        let api = HostApi::new(store.clone(), &repository, OWNER.parse().unwrap())
            .unwrap()
            .with_resident_listen(Some(address))
            .with_resident_clock_offset(clock.clone());
        let api = Arc::new(configure(api));
        let service = ResidentService::start(api.clone(), listener).unwrap();
        let mut entrance = Self {
            _temp: temp,
            repository,
            store,
            api,
            _service: service,
            address,
            clock,
            key: Passkey::new(11, "http://localhost:12081"),
            installation_id: String::new(),
        };
        register_first_passkey(&entrance.api, &entrance.key);
        let (_, context) = entrance.owner("GET", "/context", None);
        entrance.installation_id = context["resident_entrance"]["installation_id"]
            .as_str()
            .unwrap()
            .to_string();
        entrance
    }

    fn advance(&self, milliseconds: u64) {
        self.clock.fetch_add(milliseconds, Ordering::SeqCst);
    }

    fn owner(&self, method: &str, target: &str, body: Option<Value>) -> (u16, Value) {
        let response = self.api.handle(&owner_request(method, target, body));
        (
            response.status,
            serde_json::from_slice(&response.body).unwrap(),
        )
    }

    fn resident(
        &self,
        method: &str,
        target: &str,
        token: Option<&str>,
        body: Option<&Value>,
    ) -> Answer {
        send(self.address, method, target, token, body)
    }

    /// A v4 Task of this repository, admitted by the runtime (Ready).
    fn task(&self, request_id: &str, expires_at_unix_ms: u64) -> String {
        let body = resident_task(&self.repository, request_id, expires_at_unix_ms);
        let (status, created) = self.owner("POST", "/tasks", Some(body));
        assert_eq!(status, 202, "{created}");
        let id = created["task"]["task_id"].as_str().unwrap().to_string();
        assert_eq!(
            runner::run_task(&self.store, &id).unwrap().state,
            TaskState::Ready
        );
        id
    }

    fn events(&self, task_id: &str) -> Vec<(u64, TaskEventV1)> {
        self.store
            .load(task_id)
            .unwrap()
            .events
            .into_iter()
            .map(|envelope| (envelope.sequence, envelope.payload))
            .collect()
    }

    fn sequence(&self, task_id: &str) -> u64 {
        self.store.load(task_id).unwrap().sequence
    }

    fn invite(&self, task_id: &str, role: &str, operations: &[&str]) -> Value {
        let (status, invitation) = self.owner(
            "POST",
            "/owner/invitations",
            Some(json!({"task_id": task_id, "role": role, "operations": operations})),
        );
        assert_eq!(status, 200, "{invitation}");
        invitation
    }

    fn apply(&self, invitation: &Value, code: &Value, client_name: &str) -> Answer {
        self.resident(
            "POST",
            "/resident/v1/admissions",
            None,
            Some(
                &json!({"invitation_id": invitation["invitation_id"], "code": code,
                         "client_name": client_name}),
            ),
        )
    }

    fn pending(&self, admission_id: &str) -> Value {
        let (status, listed) = self.owner("GET", "/owner/admissions", None);
        assert_eq!(status, 200, "{listed}");
        listed["admissions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|admission| admission["admission_id"] == admission_id)
            .cloned()
            .expect("a pending application")
    }

    /// The owner's passkey answers a challenge for this exact request.
    fn presence(&self, request: &Value) -> Value {
        let (status, issued) =
            self.owner("POST", "/owner/presence/challenge", Some(request.clone()));
        assert_eq!(status, 200, "{issued}");
        self.key.assertion(issued["challenge"].as_str().unwrap())
    }

    /// The approval with what the owner types: the name, the provider and,
    /// for an application of the authorization page, its waiting page's six
    /// characters (an attached work keeps its connection's name).
    fn approve(&self, admission_id: &str) -> (u16, Value) {
        let pending = self.pending(admission_id);
        let assertion = self.presence(&pending["owner_presence_request"]);
        let mut body = json!({"owner_presence": assertion});
        if pending["via"] != "attach" {
            body["display_name"] = json!("アシスタント");
            body["provider"] = json!("local_test");
        }
        if let Some(shown) = pending["oauth_confirmation"].as_str() {
            body["oauth_confirmation"] = json!(shown.replace('-', "").to_lowercase());
        }
        self.owner(
            "POST",
            &format!("/owner/admissions/{admission_id}/approve"),
            Some(body),
        )
    }

    fn roster(&self) -> Value {
        let (status, roster) = self.owner("GET", "/owner/roster", None);
        assert_eq!(status, 200, "{roster}");
        roster
    }

    /// The same state directory served again: another run of the server.
    fn restarted(&self) -> Arc<HostApi> {
        Arc::new(
            HostApi::new(self.store.clone(), &self.repository, OWNER.parse().unwrap())
                .unwrap()
                .with_resident_listen(Some(self.address)),
        )
    }

    /// Invitation, application, the owner's approval, the credential.
    fn admit(&self, task_id: &str, role: &str, operations: &[&str]) -> Resident {
        let invitation = self.invite(task_id, role, operations);
        let applied = self.apply(&invitation, &invitation["code"], "local test client");
        assert_eq!(applied.status, 202, "{}", applied.body);
        let admission_id = applied.body["admission_id"].as_str().unwrap();
        let poll_secret = applied.body["poll_secret"].as_str().unwrap();
        let (status, approved) = self.approve(admission_id);
        assert_eq!(status, 200, "{approved}");
        let polled = self.resident(
            "GET",
            &format!("/resident/v1/admissions/{admission_id}"),
            Some(poll_secret),
            None,
        );
        assert_eq!(polled.status, 200, "{}", polled.body);
        assert_eq!(polled.body["state"], "approved", "{}", polled.body);
        let credential = &polled.body["credential"];
        Resident {
            task_id: task_id.into(),
            subject_id: polled.body["subject_id"].as_str().unwrap().into(),
            grant_epoch: polled.body["grant_epoch"].as_u64().unwrap(),
            access_token: credential["access_token"].as_str().unwrap().into(),
            refresh_token: credential["refresh_token"].as_str().unwrap().into(),
            grant_expires_at_unix_ms: polled.body["grant_expires_at_unix_ms"].as_u64().unwrap(),
        }
    }

    /// A 6.1 request of this installation for the resident's Task.
    fn operation(
        &self,
        resident: &Resident,
        request_id: &str,
        operation: &str,
        input: Value,
    ) -> Value {
        json!({"schema": "kagiroi.resident.operation.v1", "request_id": request_id,
               "installation_id": self.installation_id,
               "runtime_id": format!("mac-host:{}", self.installation_id),
               "task_id": resident.task_id, "boot_id": null, "operation": operation,
               "grant_epoch": resident.grant_epoch, "input": input})
    }

    fn post(&self, token: &str, body: &Value) -> Answer {
        self.resident("POST", "/resident/v1/operations", Some(token), Some(body))
    }

    fn refresh(&self, refresh_token: &str) -> Answer {
        self.resident(
            "POST",
            "/resident/v1/token",
            None,
            Some(&json!({"grant_type": "refresh_token", "refresh_token": refresh_token})),
        )
    }

    fn events_page(&self, token: &str, task_id: &str) -> Answer {
        self.resident(
            "GET",
            &format!("/resident/v1/events?task_id={task_id}&after=0&limit=128"),
            Some(token),
            None,
        )
    }
}

/// The accepted operations of a subject in a Task's record, by sequence.
fn accepted_of(events: &[(u64, TaskEventV1)], subject_id: &str) -> Vec<(u64, String)> {
    events
        .iter()
        .filter_map(|(sequence, event)| match event {
            TaskEventV1::ResidentOperationAccepted(accepted)
                if accepted.subject_id == subject_id =>
            {
                Some((*sequence, accepted.operation_id.clone()))
            }
            _ => None,
        })
        .collect()
}

fn revoked_at(events: &[(u64, TaskEventV1)], subject_id: &str, reason: &str) -> Option<u64> {
    events.iter().find_map(|(sequence, event)| match event {
        TaskEventV1::ResidentGrantChanged(change)
            if change.subject_id == subject_id
                && change.change == GrantChangeV1::Revoked
                && change.reason == reason =>
        {
            Some(*sequence)
        }
        _ => None,
    })
}

/// Two loopback addresses nothing listens on, for a server to bind.
fn free_addresses() -> (SocketAddr, SocketAddr) {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    (first.local_addr().unwrap(), second.local_addr().unwrap())
}

fn server_config(
    root: &Path,
    state: &str,
    owner: SocketAddr,
    resident: SocketAddr,
    max_requests: usize,
) -> HostServerConfig {
    HostServerConfig {
        state_dir: root.join(state),
        repository: root.join("repository"),
        listen: owner,
        max_requests,
        max_wall_time_ms: 600_000,
        task_lanes_root: None,
        // No run is admitted; a resident Task reserves nothing.
        storage: StorageBudget {
            min_free_bytes: 1 << 50,
            slot_scratch_bytes: 1 << 50,
        },
        // The residents' entrance opens only with presence required for
        // every approval (#445).
        require_presence_for_all_approvals: true,
        resident_listen: Some(resident),
        resident_public_url: None,
        resident_relay_secret_file: None,
        claude_api_key_file: None,
        max_parallel_runs: None,
    }
}

/// A01: the owner's /context and the residents' description name the same
/// installation, runtime, generation and target nonce; the same state
/// directory keeps its installation in a new generation, another state
/// directory is another installation.
#[test]
fn a01_owner_context_and_resident_description_name_the_same_running_kagiroi() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir(root.join("repository")).unwrap();
    let run = |state: &str| -> Value {
        let (owner, resident) = free_addresses();
        // One owner request ends it; the residents' requests never do.
        let config = server_config(&root, state, owner, resident, 1);
        let server = thread::spawn(move || serve(config));
        let described = send(resident, "GET", "/.well-known/kagiroi-resident", None, None);
        assert_eq!(described.status, 200, "{}", described.body);
        let context = send(owner, "GET", "/context", None, None);
        assert_eq!(context.status, 200, "{}", context.body);
        assert_eq!(server.join().unwrap(), Ok(()));
        let shown = context.body["resident_entrance"].clone();
        for key in ["/installation_id", "/runtime_id", "/target_nonce"]
            .into_iter()
            .chain(["/generation/generation_id", "/generation/ends_at_unix_ms"])
        {
            assert!(shown.pointer(key).is_some(), "{key}: {shown}");
            assert_eq!(shown.pointer(key), described.body.pointer(key), "{key}");
        }
        assert_eq!(described.body["scope"], "mac_host_only");
        // Public: no Task data.
        assert!(!described.body.to_string().contains("task-"));
        shown
    };
    let first = run("state-a");
    let installation = first["installation_id"].as_str().unwrap();
    assert_eq!(first["runtime_id"], format!("mac-host:{installation}"));
    let mode = |path: &str| fs::metadata(root.join(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("state-a/resident"), 0o700);
    assert_eq!(mode("state-a/resident/installation.json"), 0o600);
    let again = run("state-a");
    assert_eq!(again["installation_id"], first["installation_id"]);
    let other = run("state-b");
    assert_ne!(other["installation_id"], first["installation_id"]);
    for next in [&again, &other] {
        assert_ne!(next["target_nonce"], first["target_nonce"]);
        assert_ne!(
            next["generation"]["generation_id"],
            first["generation"]["generation_id"]
        );
    }
}

/// A02: before approval the application's secret is no access token;
/// malformed, expired, other-installation, refresh-as-access and
/// revoked-connection tokens are refused and change nothing.
#[test]
fn a02_only_a_live_token_of_an_admitted_connection_reaches_an_operation() {
    let entrance = Entrance::new();
    let task = entrance.task("a02", unix_ms() + DAY_MS);
    let invitation = entrance.invite(&task, "writer", &["observe", "interact"]);
    let applied = entrance.apply(&invitation, &invitation["code"], "early client");
    assert_eq!(applied.status, 202, "{}", applied.body);
    let poll_secret = applied.body["poll_secret"].as_str().unwrap().to_string();
    let admission_id = applied.body["admission_id"].as_str().unwrap();
    let mut resident = Resident {
        task_id: task.clone(),
        subject_id: String::new(),
        grant_epoch: 0,
        access_token: String::new(),
        refresh_token: String::new(),
        grant_expires_at_unix_ms: 0,
    };
    let refused_everywhere = |token: &str, resident: &Resident| {
        let body = entrance.operation(resident, "probe", "interact", interact("probe"));
        for answer in [
            entrance.post(token, &body),
            entrance.events_page(token, &resident.task_id),
            entrance.resident(
                "GET",
                &format!("/resident/v1/operations/rop-{}", "a".repeat(64)),
                Some(token),
                None,
            ),
        ] {
            assert_eq!(
                (answer.status, answer.code()),
                (401, "unauthenticated"),
                "{}",
                answer.body
            );
            let challenge = answer.header("www-authenticate").unwrap();
            assert!(challenge.starts_with("Bearer "));
            assert_eq!(answer.body["result"], Value::Null);
        }
    };
    // Pending: the poll secret opens nothing but the poll.
    refused_everywhere(&poll_secret, &resident);
    assert_eq!(entrance.refresh(&poll_secret).status, 401);
    assert_eq!(entrance.approve(admission_id).0, 200);
    let polled = entrance.resident(
        "GET",
        &format!("/resident/v1/admissions/{admission_id}"),
        Some(&poll_secret),
        None,
    );
    let credential = &polled.body["credential"];
    resident.subject_id = polled.body["subject_id"].as_str().unwrap().into();
    resident.grant_epoch = polled.body["grant_epoch"].as_u64().unwrap();
    resident.access_token = credential["access_token"].as_str().unwrap().into();
    resident.refresh_token = credential["refresh_token"].as_str().unwrap().into();
    // At most 600 s, counted from the approval.
    assert!((590..=600).contains(&credential["expires_in"].as_u64().unwrap()));
    let admitted = entrance.sequence(&task);
    // A live token reaches its own Task.
    let observe = |token: &str, request_id: &str| {
        let body = entrance.operation(&resident, request_id, "observe", json!({"view": "task"}));
        entrance.post(token, &body).status
    };
    assert_eq!(observe(&resident.access_token, "a02-observe"), 200);
    // Malformed or missing credentials.
    let body = entrance.operation(&resident, "a02-bad", "interact", interact("bad"));
    let bytes = serde_json::to_vec(&body).unwrap();
    for authorization in [
        String::new(),
        "Authorization: Basic dXNlcjpwYXNz\r\n".into(),
        "Authorization: Bearer\r\n".into(),
        format!("Authorization: Bearer {}!\r\n", resident.access_token),
        format!("Authorization: Bearer {}x\r\n", resident.access_token),
    ] {
        let head = format!(
            "POST /resident/v1/operations HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{authorization}\r\n",
            entrance.address,
            bytes.len()
        );
        let answer = exchange(entrance.address, &[head.as_bytes(), &bytes].concat());
        assert_eq!(
            (answer.status, answer.code()),
            (401, "unauthenticated"),
            "{authorization:?}"
        );
    }
    // A refresh token is no access token, nor is another installation's.
    refused_everywhere(&resident.refresh_token, &resident);
    let stranger = Entrance::new();
    let foreign_task = stranger.task("a02-foreign", unix_ms() + DAY_MS);
    let foreign = stranger.admit(&foreign_task, "reader", &["observe"]);
    refused_everywhere(&foreign.access_token, &resident);
    // Expired: 600 s after issue nothing is accepted.
    entrance.advance(601_000);
    refused_everywhere(&resident.access_token, &resident);
    let renewed = entrance.refresh(&resident.refresh_token);
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    let access = renewed.body["access_token"].as_str().unwrap();
    assert_eq!(observe(access, "a02-renewed"), 200);
    // The connection revoked: every token dies at once.
    let external = entrance.store.load(&task).unwrap().external.unwrap();
    let (status, revoked) = entrance.owner(
        "POST",
        &format!(
            "/owner/connections/{}/revoke",
            external.residents[0].connection_id
        ),
        Some(json!({})),
    );
    assert_eq!(status, 200, "{revoked}");
    assert_eq!(
        revoked["tasks"],
        json!([{"task_id": task, "outcome": "revoked"}])
    );
    refused_everywhere(access, &resident);
    let refresh = renewed.body["refresh_token"].as_str().unwrap();
    assert_eq!(entrance.refresh(refresh).status, 401);
    // Nothing was recorded by any refusal: the admission, then the revocation.
    let events = entrance.events(&task);
    assert!(accepted_of(&events, &resident.subject_id).is_empty());
    assert_eq!(
        revoked_at(&events, &resident.subject_id, "connection_revoked"),
        Some(admitted + 1)
    );
    assert_eq!(entrance.sequence(&task), admitted + 1);
}

/// A03: an expired invitation, a second use and the sixth wrong code are
/// refused with one opaque answer; no application, no Task event.
#[test]
fn a03_an_invitation_is_refused_once_expired_used_or_exhausted() {
    let entrance = Entrance::new();
    let task = entrance.task("a03", unix_ms() + DAY_MS);
    let before = entrance.sequence(&task);
    let refusal = |answer: &Answer| {
        assert_eq!(
            (answer.status, answer.code()),
            (404, "not_found_or_forbidden"),
            "{}",
            answer.body
        );
        answer.stable()
    };
    // Expired.
    let expired = entrance.invite(&task, "reader", &["observe"]);
    entrance.advance(301_000);
    let opaque = refusal(&entrance.apply(&expired, &expired["code"], "late"));
    // Used once already.
    let once = entrance.invite(&task, "reader", &["observe"]);
    assert_eq!(entrance.apply(&once, &once["code"], "first").status, 202);
    assert_eq!(
        refusal(&entrance.apply(&once, &once["code"], "second")),
        opaque
    );
    // Five wrong codes exhaust it; the sixth attempt is refused, even with
    // the right code.
    let guarded = entrance.invite(&task, "reader", &["observe"]);
    let wrong = if guarded["code"] == "AAAAAAAA" {
        "BBBBBBBB"
    } else {
        "AAAAAAAA"
    };
    for _ in 0..5 {
        assert_eq!(
            refusal(&entrance.apply(&guarded, &json!(wrong), "guess")),
            opaque
        );
    }
    assert_eq!(
        refusal(&entrance.apply(&guarded, &json!(wrong), "sixth")),
        opaque
    );
    assert_eq!(
        refusal(&entrance.apply(&guarded, &guarded["code"], "right")),
        opaque
    );
    // An invitation that never existed reads the same.
    let mut unknown = guarded.clone();
    unknown["invitation_id"] = json!("A".repeat(32));
    assert_eq!(
        refusal(&entrance.apply(&unknown, &guarded["code"], "unknown")),
        opaque
    );
    // Exactly one application, from the single successful use; nothing in the Task.
    let (_, listed) = entrance.owner("GET", "/owner/admissions", None);
    let admissions = listed["admissions"].as_array().unwrap();
    assert_eq!(admissions.len(), 1, "{listed}");
    assert_eq!(admissions[0]["client_name_as_typed"], "first");
    assert_eq!(entrance.sequence(&task), before);
}

/// A04: a resident admitted to Task X reaches nothing of Task Y: no observe,
/// read, artifact, events, operation or cancel, each answered as for a Task
/// that does not exist; the residents' listener serves no owner route.
#[test]
fn a04_a_resident_of_one_task_reaches_nothing_of_another() {
    let entrance = Entrance::new();
    let x = entrance.task("a04-x", unix_ms() + DAY_MS);
    let y = entrance.task("a04-y", unix_ms() + DAY_MS);
    let operations = ["observe", "read", "interact", "cancel"];
    let in_x = entrance.admit(&x, "reader", &operations);
    let in_y = entrance.admit(&y, "reader", &operations);
    let posted = entrance.post(
        &in_y.access_token,
        &entrance.operation(&in_y, "y-message", "interact", interact("in y")),
    );
    assert_eq!(posted.status, 200, "{}", posted.body);
    let operation_y = posted.body["operation_id"].as_str().unwrap();
    let files = || {
        let dir = entrance.store.task_dir(&y).unwrap();
        ["events.log", "head.json"].map(|name| fs::read(dir.join(name)).unwrap())
    };
    let y_before = files();
    let refused = |answer: Answer, what: &str| {
        assert_eq!(
            (answer.status, answer.code()),
            (404, "not_found_or_forbidden"),
            "{what}: {}",
            answer.body
        );
        let mut body = answer.stable();
        // The answers name the Task the client sent, nothing else of it.
        body.as_object_mut().unwrap().remove("task_id");
        body
    };
    let missing = format!("task-{}", "0".repeat(64));
    let answers = [&y, &missing].map(|task_id| {
        let mut target = in_x.clone();
        target.task_id = task_id.clone();
        let mut seen: Vec<Value> = [
            ("observe", json!({"view": "task"})),
            ("observe", json!({"view": "events", "after": 0, "limit": 8})),
            (
                "observe",
                json!({"view": "operation", "operation_id": operation_y}),
            ),
            (
                "read",
                json!({"workspace": "candidate", "path": "src/lib.rs", "offset": 0, "max_bytes": 64, "list": false}),
            ),
            (
                "read",
                json!({"workspace": "artifact", "artifact": "review.diff", "offset": 0, "max_bytes": 64, "list": false}),
            ),
            ("cancel", json!({"operation_id": operation_y})),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (operation, input))| {
            let body = entrance.operation(&target, &format!("x-{index}"), operation, input);
            refused(entrance.post(&in_x.access_token, &body), operation)
        })
        .collect();
        seen.push(refused(
            entrance.events_page(&in_x.access_token, task_id),
            "events",
        ));
        // Only the public part of describe.
        let described = entrance.post(
            &in_x.access_token,
            &entrance.operation(&target, "x-describe", "describe", json!({})),
        );
        assert_eq!(described.status, 200);
        assert_eq!(described.body["result"]["participant"], Value::Null);
        assert_eq!(described.body["task_state"], Value::Null);
        seen
    });
    assert_eq!(
        answers[0], answers[1],
        "Y reads as a Task that does not exist"
    );
    // Y's operation by its ID, and cancelled from within X.
    let target = format!("/resident/v1/operations/{operation_y}");
    refused(
        entrance.resident("GET", &target, Some(&in_x.access_token), None),
        "fetch",
    );
    let cancel = json!({"operation_id": operation_y});
    refused(
        entrance.post(
            &in_x.access_token,
            &entrance.operation(&in_x, "x-cancel-y", "cancel", cancel),
        ),
        "cancel",
    );
    // The residents' listener serves no workbench, owner or Task API route
    // (A24): no list, asset, review, decision or settling of a result.
    let hex32 = "0".repeat(32);
    for (method, target, body) in [
        ("GET", "/".to_string(), None),
        ("GET", "/context".into(), None),
        ("GET", "/tasks".into(), None),
        ("GET", "/integration".into(), None),
        ("GET", format!("/tasks/{y}"), None),
        ("GET", format!("/tasks/{y}/candidate"), None),
        ("GET", "/assets/workbench.js".into(), None),
        ("GET", "/owner/admissions".into(), None),
        ("GET", "/owner/connections".into(), None),
        (
            "POST",
            "/owner/invitations".into(),
            Some(json!({"task_id": y, "role": "reader", "operations": ["observe"]})),
        ),
        (
            "POST",
            format!("/owner/admissions/adm-{hex32}/approve"),
            Some(json!({"display_name": "x", "provider": "other"})),
        ),
        (
            "POST",
            format!("/owner/connections/conn-{hex32}/revoke"),
            Some(json!({})),
        ),
        (
            "POST",
            format!("/tasks/{y}/review"),
            Some(json!({"fix_id": format!("fix-{hex32}")})),
        ),
        (
            "POST",
            format!("/tasks/{y}/operations/rop-{hex32}{hex32}/resolve"),
            Some(json!({"outcome": "failed", "effect": "none"})),
        ),
        (
            "POST",
            format!("/tasks/{y}/approve"),
            Some(
                json!({"approved_sequence": 1, "review_diff_sha256": "0".repeat(64),
                        "source_commit": "0".repeat(40), "target_branch": "kagiroi/x"}),
            ),
        ),
        ("POST", format!("/tasks/{y}/cancel"), Some(json!({}))),
    ] {
        refused(
            entrance.resident(method, &target, Some(&in_x.access_token), body.as_ref()),
            &target,
        );
    }
    assert_eq!(files(), y_before, "nothing of Y changed");
    // X itself is open to its resident.
    let own = entrance.post(
        &in_x.access_token,
        &entrance.operation(&in_x, "x-own", "observe", json!({"view": "task"})),
    );
    assert_eq!(own.status, 200, "{}", own.body);
}

/// A06: after a token refresh the same request returns the same operation;
/// the old refresh token is dead, and presenting it again revokes the whole
/// connection (rotation reuse detection).
#[test]
fn a06_after_a_refresh_the_same_request_returns_the_same_operation() {
    let entrance = Entrance::new();
    let task = entrance.task("a06", unix_ms() + DAY_MS);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    let request = entrance.operation(
        &resident,
        "a06-message",
        "interact",
        interact("before the refresh"),
    );
    let first = entrance.post(&resident.access_token, &request);
    assert_eq!(first.status, 200, "{}", first.body);
    let renewed = entrance.refresh(&resident.refresh_token);
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    let access = renewed.body["access_token"].as_str().unwrap();
    let refresh = renewed.body["refresh_token"].as_str().unwrap();
    assert_ne!(access, resident.access_token);
    assert_ne!(refresh, resident.refresh_token);
    let again = entrance.post(access, &request);
    assert_eq!(again.stable(), first.stable());
    // The tokens are kept as digests only.
    let stored =
        fs::read_to_string(entrance.store.root().join("resident/credentials.json")).unwrap();
    for token in [
        access,
        refresh,
        resident.access_token.as_str(),
        resident.refresh_token.as_str(),
    ] {
        assert!(!stored.contains(token));
    }
    assert!(stored.contains(&hex(&digest(access.as_bytes()))));
    assert_eq!(
        fs::metadata(entrance.store.root().join("resident/credentials.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    // The refresh token just replaced is taken once more within 30 s while
    // its successor is unused (a lost answer): what the lost answer carried
    // dies, the same request still returns the same operation.
    let retried = entrance.refresh(&resident.refresh_token);
    assert_eq!(retried.status, 200, "{}", retried.body);
    let access_again = retried.body["access_token"].as_str().unwrap();
    let refresh_again = retried.body["refresh_token"].as_str().unwrap();
    assert_ne!(refresh_again, refresh);
    assert_eq!(entrance.post(access, &request).status, 401);
    assert_eq!(
        entrance.post(access_again, &request).stable(),
        first.stable()
    );
    // A second retry is a replay: the whole connection is revoked.
    let reused = entrance.refresh(&resident.refresh_token);
    assert_eq!((reused.status, reused.code()), (401, "unauthenticated"));
    assert_eq!(entrance.post(access_again, &request).status, 401);
    assert_eq!(entrance.refresh(refresh_again).status, 401);
    assert!(
        revoked_at(
            &entrance.events(&task),
            &resident.subject_id,
            "refresh_token_reused"
        )
        .is_some()
    );
    // After 30 s the replaced token is a replay at once.
    let late = entrance.admit(&task, "reader", &["observe"]);
    let renewed = entrance.refresh(&late.refresh_token);
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    entrance.advance(31_000);
    assert_eq!(entrance.refresh(&late.refresh_token).status, 401);
    let access = renewed.body["access_token"].as_str().unwrap();
    assert_eq!(entrance.events_page(access, &task).status, 401);
    assert!(
        revoked_at(
            &entrance.events(&task),
            &late.subject_id,
            "refresh_token_reused"
        )
        .is_some()
    );
}

/// A11: the shape of a long operation with a short synthetic one behind the
/// test-only hook: the POST is answered `accepted` at once (202) and the
/// result is fetched later with GET; no request is held open.
#[test]
fn a11_a_long_operation_is_accepted_at_once_and_its_result_fetched_later() {
    let delay = Duration::from_millis(500);
    let entrance = Entrance::with(|api| api.with_resident_synthetic_long_operations(delay));
    let task = entrance.task("a11", unix_ms() + DAY_MS);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    let request = entrance.operation(&resident, "a11-long", "interact", interact("long"));
    let posted = entrance.post(&resident.access_token, &request);
    assert_eq!(posted.status, 202, "{}", posted.body);
    assert_eq!(posted.body["status"], "accepted");
    assert_eq!(posted.body["poll_after_ms"], 500);
    let target = format!(
        "/resident/v1/operations/{}",
        posted.body["operation_id"].as_str().unwrap()
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let done = loop {
        let answer = entrance.resident("GET", &target, Some(&resident.access_token), None);
        assert_eq!(answer.status, 200, "{}", answer.body);
        if answer.body["status"] == "completed" {
            break answer;
        }
        assert_eq!(answer.body["status"], "accepted");
        assert!(Instant::now() < deadline, "{}", answer.body);
        thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(done.body["result"]["operation"]["state"], "succeeded");
    // A resend now answers the finished operation.
    let resent = entrance.post(&resident.access_token, &request);
    assert_eq!(resent.status, 200);
    assert_eq!(resent.body["result"], done.body["result"]);
}

/// A13: while the client is away its access token expires and nothing is
/// accepted until it refreshes; a refresh never extends the grant or the
/// Task's deadline.
#[test]
fn a13_expiry_while_away_is_never_extended_by_a_refresh() {
    let entrance = Entrance::new();
    let deadline = unix_ms() + 20 * MINUTE_MS;
    let task = entrance.task("a13", deadline);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    assert_eq!(resident.grant_expires_at_unix_ms, deadline);
    entrance.advance(601_000);
    let before = entrance.sequence(&task);
    let request = entrance.operation(&resident, "a13-away", "interact", interact("back"));
    assert_eq!(entrance.post(&resident.access_token, &request).status, 401);
    assert_eq!(
        entrance.events_page(&resident.access_token, &task).status,
        401
    );
    assert_eq!(entrance.sequence(&task), before);
    let renewed = entrance.refresh(&resident.refresh_token);
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    let access = renewed.body["access_token"].as_str().unwrap().to_string();
    let accepted = entrance.post(&access, &request);
    assert_eq!(accepted.status, 200, "{}", accepted.body);
    let shown = entrance.post(
        &access,
        &entrance.operation(&resident, "a13-observe", "observe", json!({"view": "task"})),
    );
    let residents = shown.body["result"]["external"]["residents"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(residents[0]["expires_at_unix_ms"], deadline);
    // Past the Task's deadline: the credential still refreshes, the grant
    // does not come back.
    entrance.advance(20 * MINUTE_MS);
    let renewed = entrance.refresh(renewed.body["refresh_token"].as_str().unwrap());
    assert_eq!(renewed.status, 200, "{}", renewed.body);
    let access = renewed.body["access_token"].as_str().unwrap().to_string();
    let late = entrance.post(
        &access,
        &entrance.operation(&resident, "a13-late", "interact", interact("too late")),
    );
    assert_eq!((late.status, late.code()), (404, "not_found_or_forbidden"));
    let described = entrance.post(
        &access,
        &entrance.operation(&resident, "a13-describe", "describe", json!({})),
    );
    assert_eq!(described.body["result"]["participant"], Value::Null);
}

/// A request naming another installation is refused before acceptance,
/// recording nothing and naming neither this installation nor its runtime
/// (carried over from the work-unit-2 review). A01: the runtime is part of
/// what a request names; a standalone Web runtime of this installation
/// (`web:<installation>`, 04W) is not this Mac host's and is refused too.
#[test]
fn a_request_for_another_installation_is_refused_before_acceptance() {
    let entrance = Entrance::new();
    let task = entrance.task("elsewhere", unix_ms() + DAY_MS);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    let before = entrance.sequence(&task);
    let other = format!("inst-{}", "0".repeat(32));
    for (installation_id, runtime_id) in [
        (other.clone(), format!("mac-host:{other}")),
        (
            entrance.installation_id.clone(),
            format!("mac-host:{other}"),
        ),
        (
            entrance.installation_id.clone(),
            format!("web:{}", entrance.installation_id),
        ),
        (other.clone(), format!("web:{other}")),
    ] {
        let mut request = entrance.operation(&resident, "elsewhere-1", "interact", interact("x"));
        request["installation_id"] = json!(installation_id);
        request["runtime_id"] = json!(runtime_id);
        let answer = entrance.post(&resident.access_token, &request);
        let expected = if runtime_id == format!("mac-host:{installation_id}") {
            (404, "not_found_or_forbidden")
        } else {
            // A runtime ID that is not its installation's Mac host (another
            // installation's, or a Web runtime's) is no request here.
            (400, "invalid_input")
        };
        assert_eq!((answer.status, answer.code()), expected, "{}", answer.body);
        assert!(!answer.body.to_string().contains(&entrance.installation_id));
    }
    assert_eq!(entrance.sequence(&task), before);
    // The same request for this installation is accepted.
    let request = entrance.operation(&resident, "elsewhere-1", "interact", interact("x"));
    assert_eq!(entrance.post(&resident.access_token, &request).status, 200);
}

/// A generation with too little time left records nothing: 503
/// `generation_lifetime_insufficient`, to be sent again unchanged in the next
/// generation (contract 10). Reads are still answered.
#[test]
fn a_short_generation_refuses_recorded_operations_and_records_nothing() {
    let entrance = Entrance::with(|api| api.with_resident_generation(30_000, 1_000));
    let task = entrance.task("short", unix_ms() + DAY_MS);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    let before = entrance.sequence(&task);
    let refused = entrance.post(
        &resident.access_token,
        &entrance.operation(&resident, "short-1", "interact", interact("x")),
    );
    assert_eq!(
        (refused.status, refused.code()),
        (503, "generation_lifetime_insufficient")
    );
    assert_eq!(
        refused.body["error"]["retry"],
        "next_generation_same_request"
    );
    assert!(refused.header("retry-after").is_some());
    assert!(refused.body["generation"]["remaining_ms"].as_u64().unwrap() <= 30_000);
    assert_eq!(entrance.sequence(&task), before, "nothing recorded");
    let observed = entrance.post(
        &resident.access_token,
        &entrance.operation(&resident, "short-2", "observe", json!({"view": "task"})),
    );
    assert_eq!(observed.status, 200, "{}", observed.body);
}

/// Requests beyond a connection's rate are refused with 429
/// `resources_busy` / `after_wait` until the window ends; another
/// connection, and an applicant's polls, keep their own window.
#[test]
fn requests_beyond_the_rate_limit_are_refused_until_the_window_ends() {
    let entrance = Entrance::with(|api| api.with_resident_rate_limit(4));
    let task = entrance.task("rate", unix_ms() + DAY_MS);
    let busy = entrance.admit(&task, "reader", &["observe"]);
    let calm = entrance.admit(&task, "reader", &["observe"]);
    for _ in 0..4 {
        assert_eq!(entrance.events_page(&busy.access_token, &task).status, 200);
    }
    let limited = entrance.events_page(&busy.access_token, &task);
    assert_eq!((limited.status, limited.code()), (429, "resources_busy"));
    assert_eq!(limited.body["error"]["retry"], "after_wait");
    let wait: u64 = limited.header("retry-after").unwrap().parse().unwrap();
    assert!(wait >= 1);
    assert_eq!(entrance.events_page(&calm.access_token, &task).status, 200);
    let invitation = entrance.invite(&task, "reader", &["observe"]);
    let applied = entrance.apply(&invitation, &invitation["code"], "applicant");
    let target = format!(
        "/resident/v1/admissions/{}",
        applied.body["admission_id"].as_str().unwrap()
    );
    let polls: Vec<u16> = (0..5)
        .map(|_| {
            let secret = applied.body["poll_secret"].as_str();
            entrance.resident("GET", &target, secret, None).status
        })
        .collect();
    assert_eq!(polls, [200, 200, 200, 200, 429]);
    entrance.advance(61_000);
    assert_eq!(entrance.events_page(&busy.access_token, &task).status, 200);
}

/// The residents' budget is their own: floods on their listener never end
/// the owner's server generation, which ends only after `--max-requests`
/// owner requests (#448 review).
#[test]
fn resident_floods_never_end_the_owner_generation() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir(root.join("repository")).unwrap();
    let (owner, resident) = free_addresses();
    let server = {
        let config = server_config(&root, "state", owner, resident, 3);
        thread::spawn(move || serve(config))
    };
    let bogus = json!({});
    for index in 0..60 {
        let answer = match index % 3 {
            0 => send(resident, "GET", "/.well-known/kagiroi-resident", None, None),
            1 => send(
                resident,
                "POST",
                "/resident/v1/operations",
                Some("kra_bogus"),
                Some(&bogus),
            ),
            _ => send(resident, "GET", "/tasks", None, None),
        };
        assert!(
            matches!(answer.status, 200 | 401 | 404),
            "{}",
            answer.status
        );
    }
    for _ in 0..3 {
        assert_eq!(send(owner, "GET", "/health", None, None).status, 200);
    }
    assert_eq!(server.join().unwrap(), Ok(()));
}

/// Bodies over 2 MiB, other content types, duplicate keys, unknown fields,
/// a GET with a body and a query where none belongs are refused, recording
/// nothing.
#[test]
fn oversized_mistyped_and_ambiguous_requests_are_refused() {
    let entrance = Entrance::new();
    let task = entrance.task("bounds", unix_ms() + DAY_MS);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    let before = entrance.sequence(&task);
    let token = &resident.access_token;
    let head = |content_type: &str, length: usize| {
        format!(
            "POST /resident/v1/operations HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\n\r\n",
            entrance.address
        )
    };
    let oversized = exchange(
        entrance.address,
        head("application/json", 2 * 1024 * 1024 + 1).as_bytes(),
    );
    assert_eq!((oversized.status, oversized.code()), (413, "invalid_input"));
    let body =
        serde_json::to_vec(&entrance.operation(&resident, "bounds-1", "interact", interact("x")))
            .unwrap();
    let plain = exchange(
        entrance.address,
        &[head("text/plain", body.len()).as_bytes(), &body].concat(),
    );
    assert_eq!((plain.status, plain.code()), (415, "invalid_input"));
    let duplicate =
        br#"{"schema":"kagiroi.resident.operation.v1","schema":"kagiroi.resident.operation.v1"}"#;
    let answer = exchange(
        entrance.address,
        &[
            head("application/json", duplicate.len()).as_bytes(),
            duplicate,
        ]
        .concat(),
    );
    assert_eq!((answer.status, answer.code()), (400, "invalid_input"));
    let mut unknown = entrance.operation(&resident, "bounds-2", "interact", interact("x"));
    unknown["subject_id"] = json!(resident.subject_id);
    let answer = entrance.post(token, &unknown);
    assert_eq!((answer.status, answer.code()), (400, "invalid_input"));
    let get_body = format!(
        "GET /resident/v1/events?task_id={task} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\nContent-Length: 2\r\n\r\n{{}}",
        entrance.address
    );
    assert_eq!(exchange(entrance.address, get_body.as_bytes()).status, 400);
    let query = entrance.resident(
        "GET",
        &format!("/resident/v1/operations/rop-{}?verbose=1", "a".repeat(64)),
        Some(token),
        None,
    );
    assert_eq!((query.status, query.code()), (400, "invalid_input"));
    let twice = format!("task_id={task}&task_id={task}");
    let padded = format!("task_id={task}&limit=0129");
    for bad in ["task_id=", "after=1", twice.as_str(), padded.as_str()] {
        let answer = entrance.resident(
            "GET",
            &format!("/resident/v1/events?{bad}"),
            Some(token),
            None,
        );
        assert_eq!(
            (answer.status, answer.code()),
            (400, "invalid_input"),
            "{bad}"
        );
    }
    assert_eq!(entrance.sequence(&task), before);
}

/// The owner's entrances: admission and the writer need presence bound to
/// exactly that change; invitations, denials and revocations do not; no
/// answer shows a secret; a revoked resident records nothing more (A07).
#[test]
fn owner_entrances_need_presence_where_authority_grows_and_never_show_a_secret() {
    let entrance = Entrance::new();
    let task = entrance.task("owner", unix_ms() + DAY_MS);
    let post = |target: &str, body: Value| entrance.owner("POST", target, Some(body));
    // Invitation requests that are not one.
    for (role, operations, expires_in_s) in [
        ("reader", json!(["observe"]), 301),
        ("reader", json!(["write"]), 300),
        ("writer", json!([]), 300),
        ("writer", json!(["observe", "observe"]), 300),
        ("writer", json!(["observe", "approve"]), 300),
        ("owner", json!(["observe"]), 300),
    ] {
        let body = json!({"task_id": task, "role": role, "operations": operations,
                          "expires_in_s": expires_in_s});
        let (status, answer) = post("/owner/invitations", body.clone());
        assert_eq!(status, 400, "{body}: {answer}");
    }
    // An application waits for the owner, who sees no secret of it.
    let invitation = entrance.invite(&task, "writer", &["observe", "interact"]);
    let applied = entrance.apply(&invitation, &invitation["code"], "Codex on this Mac");
    let admission_id = applied.body["admission_id"].as_str().unwrap();
    let poll_secret = applied.body["poll_secret"].as_str().unwrap();
    let shown = entrance
        .owner("GET", "/owner/admissions", None)
        .1
        .to_string();
    assert!(!shown.contains(poll_secret) && !shown.contains(invitation["code"].as_str().unwrap()));
    let before = entrance.sequence(&task);
    let approve = format!("/owner/admissions/{admission_id}/approve");
    let poll = |secret: &str| {
        entrance.resident(
            "GET",
            &format!("/resident/v1/admissions/{admission_id}"),
            Some(secret),
            None,
        )
    };
    // Approval without presence, and with presence for another application.
    let approval = json!({"display_name": "アシスタント", "provider": "local_test"});
    let (status, refused) = post(&approve, approval.clone());
    assert_eq!(status, 409);
    assert_eq!(refused["error"], "presence_required");
    let mut other_binding = entrance.pending(admission_id)["owner_presence_request"].clone();
    other_binding["binding"]["role"] = json!("reader");
    let mut wrong = approval.clone();
    wrong["owner_presence"] = entrance.presence(&other_binding);
    let (status, refused) = post(&approve, wrong);
    assert_eq!(status, 409);
    assert_eq!(refused["error"], "presence_invalid");
    assert_eq!(refused["detail"], "binding_mismatch");
    assert_eq!(
        entrance.sequence(&task),
        before,
        "no refusal admitted anyone"
    );
    assert_eq!(poll(poll_secret).body["state"], "pending");
    // Approved with presence: recorded in the Task.
    let (status, approved) = entrance.approve(admission_id);
    assert_eq!(status, 200, "{approved}");
    let admitted = entrance
        .events(&task)
        .into_iter()
        .find_map(|(_, event)| match event {
            TaskEventV1::ResidentAdmitted(admitted) => Some(admitted),
            _ => None,
        })
        .unwrap();
    assert_eq!(admitted.admission_request_id, admission_id);
    assert_eq!(
        admitted.presence.binding_sha256,
        approved["owner_presence"]["binding_sha256"]
            .as_str()
            .unwrap()
    );
    assert!(!admitted.provider_verified);
    // A lost answer loses nothing: until a token is first used the same
    // credential is handed out again, and then never.
    assert_eq!(poll("krp_wrong").status, 401);
    let first = poll(poll_secret);
    let token = first.body["credential"]["access_token"].as_str().unwrap();
    assert_eq!(
        poll(poll_secret).body["credential"],
        first.body["credential"]
    );
    assert_eq!(entrance.events_page(token, &task).status, 200);
    let used = poll(poll_secret);
    assert_eq!(used.body["credential"], Value::Null);
    assert_eq!(used.body["credential_dropped"], "used");
    assert_eq!(post(&approve, approval).0, 409);
    // The writer: presence to assign, none to release.
    let subject = first.body["subject_id"].as_str().unwrap();
    let target = format!("/owner/tasks/{task}/writer");
    let (status, refused) = post(&target, json!({"subject_id": subject}));
    assert_eq!(status, 409);
    assert_eq!(refused["error"], "presence_required");
    let operations = json!(["observe", "interact"]);
    let external = entrance.store.load(&task).unwrap().external.unwrap();
    let binding = json!({"purpose": "assign_writer", "binding": {"task_id": task, "subject_id": subject,
        "writer_epoch": external.writer_epoch,
        "before": {"role": "reader", "operations": operations}, "after": {"role": "writer", "operations": operations}}});
    let assign = || {
        let assertion = entrance.presence(&binding);
        post(
            &target,
            json!({"subject_id": subject, "owner_presence": assertion}),
        )
    };
    let (status, assigned) = assign();
    assert_eq!(status, 200, "{assigned}");
    assert_eq!(assigned["writer"], json!(subject));
    let (status, released) = post(&target, json!({"subject_id": null}));
    assert_eq!(status, 200, "{released}");
    assert_eq!(released["writer"], Value::Null);
    // The binding names the writer epoch before the change: an assertion
    // made for the first assignment does not assign again.
    let (status, refused) = assign();
    assert_eq!(status, 409);
    assert_eq!(refused["detail"], "binding_mismatch");
    // Denial: the applicant reads `denied`, the Task records nothing.
    let invitation = entrance.invite(&task, "reader", &["observe"]);
    let applied = entrance.apply(&invitation, &invitation["code"], "someone else");
    let denied_id = applied.body["admission_id"].as_str().unwrap();
    let before = entrance.sequence(&task);
    let denied = post(&format!("/owner/admissions/{denied_id}/deny"), json!({}));
    assert_eq!(denied.0, 200);
    let polled = entrance.resident(
        "GET",
        &format!("/resident/v1/admissions/{denied_id}"),
        applied.body["poll_secret"].as_str(),
        None,
    );
    assert_eq!(polled.body["state"], "denied");
    assert_eq!(entrance.sequence(&task), before);
    // The resident's grant revoked by the owner (no presence): its live
    // token records nothing more.
    let mut resident = Resident {
        task_id: task.clone(),
        subject_id: subject.into(),
        grant_epoch: entrance
            .store
            .load(&task)
            .unwrap()
            .external
            .unwrap()
            .grant_epoch,
        access_token: token.into(),
        refresh_token: String::new(),
        grant_expires_at_unix_ms: 0,
    };
    let say = |resident: &Resident, id: &str| {
        let body = entrance.operation(resident, id, "interact", interact(id));
        entrance.post(token, &body)
    };
    let said = say(&resident, "a07-before");
    assert_eq!(said.status, 200, "{}", said.body);
    let (status, revoked) = post(
        &format!("/owner/tasks/{task}/residents/{subject}/revoke"),
        json!({}),
    );
    assert_eq!(status, 200, "{revoked}");
    assert_eq!(revoked["external"]["residents"][0]["state"], "revoked");
    let before = entrance.sequence(&task);
    let external = entrance.store.load(&task).unwrap().external.unwrap();
    for epoch in [resident.grant_epoch, external.grant_epoch] {
        resident.grant_epoch = epoch;
        let after = say(&resident, "a07-after");
        assert_eq!(
            (after.status, after.code()),
            (404, "not_found_or_forbidden")
        );
    }
    assert_eq!(entrance.sequence(&task), before, "nothing appended");
}

/// An approval made late leaves the whole delivery window to fetch the
/// credential, its access token lives 600 s from its first delivery, and a
/// credential not fetched within 5 minutes of the approval, or revoked by
/// the owner before that, is never handed out (#448 review).
#[test]
fn an_approved_credential_lives_from_its_delivery_and_waits_five_minutes() {
    let entrance = Entrance::new();
    let task = entrance.task("delivery", unix_ms() + DAY_MS);
    let approved = |client: &str| {
        let invitation = entrance.invite(&task, "reader", &["observe"]);
        let applied = entrance.apply(&invitation, &invitation["code"], client);
        let (status, approved) = entrance.approve(applied.body["admission_id"].as_str().unwrap());
        assert_eq!(status, 200, "{approved}");
        (applied, approved)
    };
    let poll = |applied: &Answer| {
        entrance.resident(
            "GET",
            &format!(
                "/resident/v1/admissions/{}",
                applied.body["admission_id"].as_str().unwrap()
            ),
            applied.body["poll_secret"].as_str(),
            None,
        )
    };
    let (applied, _) = approved("slow client");
    entrance.advance(4 * MINUTE_MS);
    let delivered = poll(&applied);
    let token = delivered.body["credential"]["access_token"]
        .as_str()
        .unwrap();
    // 9 minutes after its delivery (13 after the approval) it still works.
    entrance.advance(9 * MINUTE_MS);
    assert_eq!(entrance.events_page(token, &task).status, 200);
    entrance.advance(2 * MINUTE_MS);
    assert_eq!(entrance.events_page(token, &task).status, 401);
    let (late, _) = approved("late client");
    entrance.advance(6 * MINUTE_MS);
    let (pulled, answer) = approved("pulled client");
    let connection_id = answer["connection_id"].as_str().unwrap();
    let (status, revoked) = entrance.owner(
        "POST",
        &format!("/owner/connections/{connection_id}/revoke"),
        Some(json!({})),
    );
    assert_eq!(status, 200, "{revoked}");
    for (applied, dropped) in [(&late, "delivery_window_closed"), (&pulled, "revoked")] {
        let withheld = poll(applied);
        assert_eq!(withheld.body["state"], "approved");
        assert_eq!(withheld.body["credential"], Value::Null);
        assert_eq!(withheld.body["credential_dropped"], dropped);
    }
}

/// The configuration refuses a residents' listener that is not loopback
/// IPv4 or that shares the owner's port, and one without the owner's
/// presence on every approval (#445): external AIs can make this Mac run
/// work through it, and the server does not switch that mode on by itself.
#[test]
fn the_residents_listener_is_loopback_ipv4_on_its_own_port() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir(root.join("repository")).unwrap();
    let config = |resident: &str| {
        let owner = "127.0.0.1:12081".parse().unwrap();
        server_config(&root, "state", owner, resident.parse().unwrap(), 1)
    };
    for resident in [
        "0.0.0.0:12082",
        "[::1]:12082",
        "127.0.0.1:0",
        "127.0.0.1:12081",
    ] {
        assert_eq!(
            config(resident).validate(),
            Err("resident_listen_invalid".to_string()),
            "{resident}"
        );
    }
    let mut config = config("127.0.0.1:12082");
    assert_eq!(config.validate(), Ok(()));
    config.require_presence_for_all_approvals = false;
    assert_eq!(
        config.validate(),
        Err("resident_listen_requires_presence_for_all_approvals".to_string())
    );
    config.resident_listen = None;
    assert_eq!(config.validate(), Ok(()));
}

/// Server generations (#446, contract 10) over real `serve` runs on one
/// state directory. A resident `execute` runs a stand-in child for `cargo
/// test` under the same supervisor, which notes each start.
mod generations {
    use super::*;
    use codex_app_server::host::serve_with;
    use kagiroi_task_runtime::host_ram::RunLimits;
    use kagiroi_task_runtime::runner::ResidentExecuteStandIn;
    use std::process::Command;

    const SEED: u8 = 31;
    /// An execute's own limit: long enough to wait through a test's
    /// generation changes, short enough for a 10-minute generation to accept
    /// it (the limit and 60 s must fit in what is left, contract 10).
    const EXECUTE_MS: u64 = 120_000;
    /// The owner requests of a generation, which end it.
    const MAX_REQUESTS: usize = 100;

    /// One server generation on `root`'s state directory, both listeners on
    /// fresh loopback ports, the owner's passkey for its page, and how many
    /// of its owner requests were used.
    struct Server {
        owner: SocketAddr,
        resident: SocketAddr,
        repository: PathBuf,
        key: Passkey,
        used: Cell<usize>,
        server: thread::JoinHandle<Result<(), String>>,
    }

    impl Server {
        /// A generation of 100 owner requests, long enough to accept a
        /// validate, in which a run's storage is admitted and an execute runs
        /// `script` for `cargo test`, one run at a time.
        fn start(root: &Path, script: &str) -> Self {
            Self::start_with(root, script, 1)
        }

        /// The same with room for `runs` executes side by side, whatever the
        /// memory of the Mac this test runs on.
        fn start_with(root: &Path, script: &str, runs: usize) -> Self {
            Self::start_for(root, script, runs, 700_000)
        }

        /// The same for a generation of `max_wall_time_ms`.
        fn start_for(root: &Path, script: &str, runs: usize, max_wall_time_ms: u64) -> Self {
            let (owner, resident) = free_addresses();
            let config = HostServerConfig {
                storage: StorageBudget {
                    min_free_bytes: 1 << 20,
                    slot_scratch_bytes: 1 << 20,
                },
                max_wall_time_ms,
                ..server_config(root, "state", owner, resident, MAX_REQUESTS)
            };
            let script = script.to_string();
            let server = thread::spawn(move || {
                serve_with(config, move |runner| {
                    runner.resident_execute_stand_in = Some(ResidentExecuteStandIn { script });
                    runner.run_limits = RunLimits {
                        total: runs,
                        outside_ledger: runs,
                    };
                })
            });
            Self {
                owner,
                resident,
                repository: root.join("repository"),
                key: Passkey::new(SEED, &format!("http://localhost:{}", owner.port())),
                used: Cell::new(0),
                server,
            }
        }

        fn owner(&self, method: &str, target: &str, body: Option<&Value>) -> Answer {
            self.used.set(self.used.get() + 1);
            send(self.owner, method, target, None, body)
        }

        fn resident(
            &self,
            method: &str,
            target: &str,
            token: &str,
            body: Option<&Value>,
        ) -> Answer {
            send(self.resident, method, target, Some(token), body)
        }

        fn task_view(&self, task_id: &str) -> Value {
            let shown = self.owner("GET", &format!("/tasks/{task_id}"), None);
            assert_eq!(shown.status, 200, "{}", shown.body);
            shown.body["task"].clone()
        }

        /// A v4 Task on `commit`, once the dispatcher made it Ready.
        fn task(&self, commit: &str, request_id: &str, expires_at_unix_ms: u64) -> String {
            let mut body = resident_task(&self.repository, request_id, expires_at_unix_ms);
            body["source"]["commit"] = json!(commit);
            let created = self.owner("POST", "/tasks", Some(&body));
            assert_eq!(created.status, 202, "{}", created.body);
            let task_id = created.body["task"]["task_id"]
                .as_str()
                .unwrap()
                .to_string();
            let until = Instant::now() + Duration::from_secs(30);
            while self.task_view(&task_id)["state"] != "ready" {
                assert!(Instant::now() < until, "the dispatcher admits the Task");
                thread::sleep(Duration::from_millis(100));
            }
            task_id
        }

        fn presence(&self, request: &Value) -> Value {
            let issued = self.owner("POST", "/owner/presence/challenge", Some(request));
            assert_eq!(issued.status, 200, "{}", issued.body);
            self.key
                .assertion(issued.body["challenge"].as_str().unwrap())
        }

        /// Invitation, application, the owner's approval with presence, the
        /// credential.
        fn admit(&self, task_id: &str, role: &str, operations: &[&str]) -> Resident {
            let invitation = self.owner(
                "POST",
                "/owner/invitations",
                Some(&json!({"task_id": task_id, "role": role, "operations": operations})),
            );
            assert_eq!(invitation.status, 200, "{}", invitation.body);
            let applied = send(
                self.resident,
                "POST",
                "/resident/v1/admissions",
                None,
                Some(&json!({"invitation_id": invitation.body["invitation_id"],
                             "code": invitation.body["code"],
                             "client_name": "generation test client"})),
            );
            assert_eq!(applied.status, 202, "{}", applied.body);
            let admission_id = applied.body["admission_id"].as_str().unwrap().to_string();
            let listed = self.owner("GET", "/owner/admissions", None);
            let request = listed.body["admissions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|admission| admission["admission_id"] == admission_id.as_str())
                .map(|admission| admission["owner_presence_request"].clone())
                .expect("a pending application");
            let approved = self.owner(
                "POST",
                &format!("/owner/admissions/{admission_id}/approve"),
                Some(
                    &json!({"display_name": "アシスタント", "provider": "local_test",
                             "owner_presence": self.presence(&request)}),
                ),
            );
            assert_eq!(approved.status, 200, "{}", approved.body);
            let polled = self.resident(
                "GET",
                &format!("/resident/v1/admissions/{admission_id}"),
                applied.body["poll_secret"].as_str().unwrap(),
                None,
            );
            assert_eq!(polled.body["state"], "approved", "{}", polled.body);
            let credential = &polled.body["credential"];
            Resident {
                task_id: task_id.into(),
                subject_id: polled.body["subject_id"].as_str().unwrap().into(),
                grant_epoch: polled.body["grant_epoch"].as_u64().unwrap(),
                access_token: credential["access_token"].as_str().unwrap().into(),
                refresh_token: credential["refresh_token"].as_str().unwrap().into(),
                grant_expires_at_unix_ms: polled.body["grant_expires_at_unix_ms"].as_u64().unwrap(),
            }
        }

        /// Makes `resident` its Task's writer, with presence: the writer
        /// epoch its requests carry from now on.
        fn make_writer(&self, resident: &mut Resident, operations: &[&str]) -> u64 {
            let epoch = self.task_view(&resident.task_id)["external"]["writer_epoch"].clone();
            let binding = json!({"purpose": "assign_writer", "binding": {
                "task_id": resident.task_id, "subject_id": resident.subject_id,
                "writer_epoch": epoch,
                "before": {"role": "reader", "operations": operations},
                "after": {"role": "writer", "operations": operations}}});
            let assigned = self.owner(
                "POST",
                &format!("/owner/tasks/{}/writer", resident.task_id),
                Some(&json!({"subject_id": resident.subject_id,
                             "owner_presence": self.presence(&binding)})),
            );
            assert_eq!(assigned.status, 200, "{}", assigned.body);
            let external = self.task_view(&resident.task_id)["external"].clone();
            resident.grant_epoch = external["grant_epoch"].as_u64().unwrap();
            external["writer_epoch"].as_u64().unwrap()
        }

        /// A Ready Task on `commit` with a writer of its own, and the writer
        /// epoch its requests carry.
        fn worked_task(&self, commit: &str, name: &str) -> (Resident, u64) {
            let task = self.task(commit, name, unix_ms() + DAY_MS);
            let operations = ["observe", "execute"];
            let mut writer = self.admit(&task, "writer", &operations);
            let epoch = self.make_writer(&mut writer, &operations);
            (writer, epoch)
        }

        /// An accepted execute of the stand-in by `writer`: its operation ID.
        fn execute(&self, (writer, epoch): &(Resident, u64), request_id: &str) -> String {
            let described = send(
                self.resident,
                "GET",
                "/.well-known/kagiroi-resident",
                None,
                None,
            );
            let installation = described.body["installation_id"].as_str().unwrap();
            let body = json!({"schema": "kagiroi.resident.operation.v1",
                "request_id": request_id, "installation_id": installation,
                "runtime_id": format!("mac-host:{installation}"), "task_id": writer.task_id,
                "boot_id": null, "operation": "execute", "grant_epoch": writer.grant_epoch,
                "writer_epoch": epoch, "input": stand_in_run()});
            let answer = self.resident(
                "POST",
                "/resident/v1/operations",
                &writer.access_token,
                Some(&body),
            );
            assert_eq!(answer.status, 202, "{}", answer.body);
            answer.body["operation_id"].as_str().unwrap().to_string()
        }

        /// The recorded state of an operation, as its resident reads it.
        fn state(&self, resident: &Resident, operation_id: &str) -> String {
            let answer = self.fetch(resident, operation_id);
            assert_eq!(answer.status, 200, "{}", answer.body);
            let state = &answer.body["result"]["operation"]["state"];
            state.as_str().unwrap().to_string()
        }

        fn wait_for_success(&self, resident: &Resident, operation_id: &str) {
            let until = Instant::now() + Duration::from_secs(60);
            while self.state(resident, operation_id) != "succeeded" {
                assert!(Instant::now() < until, "{operation_id} never ended");
                thread::sleep(Duration::from_millis(250));
            }
        }

        fn fetch(&self, resident: &Resident, operation_id: &str) -> Answer {
            self.resident(
                "GET",
                &format!("/resident/v1/operations/{operation_id}"),
                &resident.access_token,
                None,
            )
        }

        /// Uses up this generation's owner requests, which ends it.
        fn end(self) {
            while self.used.get() < MAX_REQUESTS {
                assert_eq!(self.owner("GET", "/health", None).status, 200);
            }
            assert_eq!(self.server.join().unwrap(), Ok(()));
        }
    }

    fn git(repository: &Path, args: &[&str]) -> String {
        let output = Command::new("/usr/bin/git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(repository)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// `root/repository` with one commit, the Tasks' base: that commit.
    fn base_commit(root: &Path) -> String {
        let repository = root.join("repository");
        fs::create_dir_all(repository.join("src")).unwrap();
        fs::write(
            repository.join("Cargo.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            repository.join("src/lib.rs"),
            "pub fn answer() -> u32 {\n    42\n}\n",
        )
        .unwrap();
        git(&repository, &["init", "-q"]);
        git(&repository, &["add", "-A"]);
        git(&repository, &["commit", "-q", "-m", "base"]);
        git(&repository, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// The owner's passkey, registered before the first generation: its
    /// one-time code is shown only on a terminal, which a test has not.
    fn register_owner(root: &Path) {
        let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
        let api = HostApi::new(store, &root.join("repository"), OWNER.parse().unwrap()).unwrap();
        register_first_passkey(&api, &Passkey::new(SEED, "http://localhost:12081"));
    }

    /// The stand-in for `cargo test`: notes its process ID in `root/starts`,
    /// then runs while `root/hold` exists.
    fn stand_in(root: &Path) -> String {
        format!(
            "echo $$ >> '{}'; while [ -f '{}' ]; do /bin/sleep 0.05; done",
            root.join("starts").display(),
            root.join("hold").display()
        )
    }

    /// The process IDs of the stand-in's starts, in order.
    fn starts(root: &Path) -> Vec<i32> {
        fs::read_to_string(root.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().parse().unwrap())
            .collect()
    }

    /// Whether no process has this ID any more.
    fn gone(pid: i32) -> bool {
        // SAFETY: signal 0 sends nothing; it only asks whether `pid` exists.
        let result = unsafe { libc::kill(pid, 0) };
        result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    /// The input of an execute of the stand-in.
    fn stand_in_run() -> Value {
        json!({"profile": "rust_cargo_test", "max_wall_time_ms": EXECUTE_MS})
    }

    fn wait_for_starts(root: &Path, count: usize) -> i32 {
        let until = Instant::now() + Duration::from_secs(30);
        while starts(root).len() < count {
            assert!(Instant::now() < until, "{:?}", starts(root));
            thread::sleep(Duration::from_millis(20));
        }
        starts(root)[count - 1]
    }

    /// A Task's state and what its record says of runs, but for the operation
    /// `saved` (a change that was only saved), once no server runs.
    fn record(root: &Path, task_id: &str, saved: &str) -> (TaskState, Vec<Value>) {
        let store = FileTaskStore::open(root.join("state")).unwrap();
        let task = store.load(task_id).unwrap();
        let events = task
            .events
            .iter()
            .map(|event| serde_json::to_value(&event.payload).unwrap())
            .filter(|event| {
                [
                    "resident_operation_started",
                    "resident_operation_finished",
                    "resident_candidate_fixed",
                    "resident_verification_finished",
                    "resident_grant_changed",
                    "task_cancelled",
                ]
                .iter()
                .any(|kind| event["type"] == *kind)
            })
            .filter(|event| event["operation_id"] != saved)
            .collect();
        (task.state, events)
    }

    /// The owner's boot check over HTTP: refused where it is not due or the
    /// passkey is missing, held in a generation too short for it, and run in
    /// one it fits in, whose result is the fix's own.
    #[test]
    fn the_owner_runs_a_boot_check_with_a_passkey_in_a_generation_it_fits_in() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let commit = base_commit(&root);
        register_owner(&root);
        fs::write(root.join("verdict"), b"75").unwrap();
        let script = format!("exit \"$(/bin/cat '{}/verdict')\"", root.display());

        let first = Server::start(&root, &script);
        let task = first.task(&commit, "boot-check", unix_ms() + DAY_MS);
        let operations = ["observe", "write", "validate"];
        let mut writer = first.admit(&task, "writer", &operations);
        let epoch = first.make_writer(&mut writer, &operations);
        let context = first.owner("GET", "/context", None).body;
        let installation = context["resident_entrance"]["installation_id"]
            .as_str()
            .unwrap();
        let accept = |operation: &str, revision: u64, input: Value| {
            let body = json!({"schema": "kagiroi.resident.operation.v1",
                "request_id": format!("boot-{operation}"), "installation_id": installation,
                "runtime_id": format!("mac-host:{installation}"), "task_id": task,
                "boot_id": null, "operation": operation, "grant_epoch": writer.grant_epoch,
                "writer_epoch": epoch, "expected_workspace_revision": revision, "input": input});
            let answer = first.resident(
                "POST",
                "/resident/v1/operations",
                &writer.access_token,
                Some(&body),
            );
            assert!(matches!(answer.status, 200 | 202), "{}", answer.body);
            answer.body["operation_id"].as_str().unwrap().to_string()
        };
        let change = json!({"workspace": "candidate", "path": "src/lib.rs",
                            "content_utf8": "pub fn answer() -> u32 {\n    43\n}\n"});
        accept("write", 0, change);
        let validate = accept("validate", 1, json!({}));
        first.wait_for_success(&writer, &validate);

        let shown = first.task_view(&task);
        let fixed = shown["external"]["fixed"][0].clone();
        assert_eq!(fixed["verification"]["outcome"], "boot_check_remaining");
        let route = format!("/owner/tasks/{task}/boot-check");
        let ask = |server: &Server, fix_id: &str, presence: Option<Value>| {
            let mut body = json!({"fix_id": fix_id});
            if let Some(presence) = presence {
                body["owner_presence"] = presence;
            }
            server.owner("POST", &route, Some(&body))
        };
        let fix_id = fixed["fix_id"].as_str().unwrap();
        assert_eq!(ask(&first, "fix-none", None).status, 404);
        let bare = ask(&first, fix_id, None);
        assert_eq!(bare.status, 409, "{}", bare.body);
        assert_eq!(bare.body["error"], "presence_required", "{}", bare.body);
        // A resident's own token opens nothing here.
        let theirs = first.resident(
            "POST",
            &route,
            &writer.access_token,
            Some(&json!({"fix_id": fix_id})),
        );
        assert_eq!(theirs.status, 404, "{}", theirs.body);

        let binding = json!({"purpose": "run_boot_check", "binding": {
            "task_id": task, "fix_id": fix_id, "verification_id": fixed["verification_id"],
            "diff_sha256": fixed["diff_sha256"], "source_commit": commit, "run": 1}});
        let allowed = ask(&first, fix_id, Some(first.presence(&binding)));
        assert_eq!(allowed.status, 202, "{}", allowed.body);
        assert_eq!(
            allowed.body["boot_check"],
            json!({"run": 1, "stage": "granted"})
        );
        let again = ask(&first, fix_id, None);
        assert_eq!(again.body["detail"], "boot_check_already_open");
        // It does not fit this generation: it waits, and the page says why.
        let held = first.owner("GET", &format!("/tasks/{task}"), None).body;
        assert_eq!(
            held["boot_check_hold"]["reason"], "generation_lifetime_insufficient",
            "{held}"
        );
        first.end();

        fs::write(root.join("verdict"), b"0").unwrap();
        let second = Server::start_for(&root, &script, 1, 3_600_000);
        let until = Instant::now() + Duration::from_secs(60);
        let passed = loop {
            let shown = second.task_view(&task)["external"]["fixed"][0].clone();
            if shown["boot_check"]["stage"] == "finished" {
                break shown;
            }
            assert!(Instant::now() < until, "{shown}");
            thread::sleep(Duration::from_secs(1));
        };
        assert_eq!(passed["verification"]["passed"], true, "{passed}");
        let not_due = ask(&second, fix_id, None);
        assert_eq!(not_due.body["detail"], "boot_check_not_due");
        let stop = second.owner(
            "POST",
            &format!("{route}/stop"),
            Some(&json!({"fix_id": fix_id})),
        );
        assert_eq!(stop.body["detail"], "boot_check_not_stopped");
        second.end();
    }

    /// A37, A14, A15: a generation that ends stops only the running operation,
    /// records its stop and leaves no process behind; the Task stays Ready with
    /// its resident. A, an execute, ends there and does not run again. V, a
    /// validate, runs again under the same fix, whose first verification reads
    /// as cancelled, never as passed. B, still waiting, runs once.
    #[test]
    fn a37_a_generation_ended_by_requests_or_by_time_keeps_each_task_and_runs_each_operation_once()
    {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let commit = base_commit(&root);
        register_owner(&root);
        fs::write(root.join("hold"), b"").unwrap();
        let script = stand_in(&root);

        // Generation 1 ends while A runs.
        let first = Server::start(&root, &script);
        let context = first.owner("GET", "/context", None).body;
        let installation = context["resident_entrance"]["installation_id"]
            .as_str()
            .unwrap();
        let task = first.task(&commit, "gen-running", unix_ms() + DAY_MS);
        let operations = ["observe", "execute", "write", "validate"];
        let mut writer = first.admit(&task, "writer", &operations);
        let epoch = first.make_writer(&mut writer, &operations);
        let accept = |operation: &str, id: &str, revision: Option<u64>, input: Value| {
            let mut body = json!({"schema": "kagiroi.resident.operation.v1",
                "request_id": id, "installation_id": installation,
                "runtime_id": format!("mac-host:{installation}"), "task_id": task,
                "boot_id": null, "operation": operation, "grant_epoch": writer.grant_epoch,
                "writer_epoch": epoch, "input": input});
            if let Some(revision) = revision {
                body["expected_workspace_revision"] = json!(revision);
            }
            let answer = send(
                first.resident,
                "POST",
                "/resident/v1/operations",
                Some(&writer.access_token),
                Some(&body),
            );
            assert!(matches!(answer.status, 200 | 202), "{}", answer.body);
            answer.body["operation_id"].as_str().unwrap().to_string()
        };
        let a = accept("execute", "gen-a", None, stand_in_run());
        let change = json!({"workspace": "candidate", "path": "src/lib.rs",
                            "content_utf8": "pub fn answer() -> u32 {\n    43\n}\n"});
        let saved = accept("write", "gen-write", Some(0), change);
        let v = accept("validate", "gen-v", Some(1), json!({}));
        let b = accept("execute", "gen-b", None, stand_in_run());
        let pid = wait_for_starts(&root, 1);
        first.end();
        assert!(gone(pid), "the stopped run left its process");
        let (state, events) = record(&root, &task, &saved);
        assert_eq!(state, TaskState::Ready);
        assert_eq!(events.len(), 2, "{events:#?}");
        assert_eq!(events[1]["operation_id"], a.as_str());
        assert_eq!(events[1]["outcome"], "cancelled");
        let stop = &events[1]["result"]["stop"];
        assert_eq!(stop["requested_by"], "server_shutdown", "{stop}");
        assert_eq!(stop["confirmation"], "stopped", "{stop}");

        // Generation 2 ends while V's verification runs: its fix is recorded,
        // the operation has not ended.
        let second = Server::start(&root, &script);
        let pid = wait_for_starts(&root, 2);
        second.end();
        assert!(gone(pid), "the stopped verification left its process");
        let (state, events) = record(&root, &task, &saved);
        assert_eq!(state, TaskState::Ready);
        assert_eq!(events.len(), 2 + 3, "{events:#?}");
        let of = |events: &[Value], kind: &str| -> Vec<Value> {
            let of_kind = events.iter().filter(|event| event["type"] == kind);
            of_kind.cloned().collect()
        };
        let fixed = of(&events, "resident_candidate_fixed");
        let ended = of(&events, "resident_verification_finished");
        assert_eq!(ended[0]["fix_id"], fixed[0]["fix_id"]);
        assert_eq!(ended[0]["outcome"], "cancelled_generation_end");
        assert_eq!(ended[0]["passed"], false);

        // Generation 3 runs V again and B once.
        fs::remove_file(root.join("hold")).unwrap();
        let third = Server::start(&root, &script);
        let until = Instant::now() + Duration::from_secs(30);
        while third.fetch(&writer, &b).body["status"] != "completed" {
            assert!(Instant::now() < until, "B never ended");
            thread::sleep(Duration::from_millis(250));
        }
        let views = [&a, &v, &b].map(|id| {
            let answer = third.fetch(&writer, id);
            assert_eq!(answer.status, 200, "{}", answer.body);
            answer.body["result"]["operation"].clone()
        });
        assert_eq!(views[0]["state"], "cancelled", "{}", views[0]);
        for view in &views[1..] {
            assert_eq!(view["state"], "succeeded", "{view}");
        }
        assert_eq!(views[1]["result"]["fix_id"], fixed[0]["fix_id"]);
        assert_eq!(views[1]["result"]["passed"], true, "{}", views[1]);
        third.end();
        assert_eq!(starts(&root).len(), 4, "A, V twice, B");
        let (state, events) = record(&root, &task, &saved);
        assert_eq!(state, TaskState::Ready);
        assert_eq!(of(&events, "resident_candidate_fixed"), fixed, "one fix");
        let started = of(&events, "resident_operation_started");
        assert_eq!(started.len(), 3, "each operation starts once: {events:#?}");
        let ended: Vec<Value> = of(&events, "resident_verification_finished");
        assert_eq!(ended.len(), 2, "{ended:#?}");
        assert_eq!(ended[1]["passed"], true);
    }

    /// Two Tasks, each worked by a resident of its own the owner admitted
    /// with the passkey, run at the same time: both children are alive at
    /// once. A second run of a Task waits for its first, a third Task for a
    /// free place, and what the owner sees says so. The end of the server
    /// stops both and records both; the next one repeats neither and runs
    /// each of the two that waited once.
    #[test]
    fn two_tasks_run_at_once_within_the_bounds_and_a_restart_repeats_neither() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let commit = base_commit(&root);
        register_owner(&root);
        fs::write(root.join("hold"), b"").unwrap();
        let script = stand_in(&root);
        let first = Server::start_with(&root, &script, 2);
        let work = ["side-a", "side-b", "side-c"].map(|name| first.worked_task(&commit, name));
        let [(a, _), (b, _), (c, _)] = &work;
        assert_ne!(a.subject_id, b.subject_id);
        let running = [
            first.execute(&work[0], "a-1"),
            first.execute(&work[1], "b-1"),
        ];
        wait_for_starts(&root, 2);
        let waiting = [
            first.execute(&work[0], "a-2"),
            first.execute(&work[2], "c-1"),
        ];
        // Several scans later nothing else has started and both still run.
        thread::sleep(Duration::from_secs(1));
        let pids = starts(&root);
        assert_eq!(pids.len(), 2, "{pids:?}");
        assert!(pids.iter().all(|pid| !gone(*pid)), "{pids:?}");
        let states = [
            first.state(a, &running[0]),
            first.state(b, &running[1]),
            first.state(a, &waiting[0]),
            first.state(c, &waiting[1]),
        ];
        assert_eq!(states, ["started", "started", "accepted", "accepted"]);
        let view = first.owner("GET", "/owner/desktop-view", None).body;
        let mut shown: Vec<&str> = view["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["operation"]["state"].as_str().unwrap())
            .collect();
        shown.sort_unstable();
        assert_eq!(shown, ["accepted", "started", "started"], "{view}");

        first.end();
        assert!(pids.iter().all(|pid| gone(*pid)), "a run left its process");
        let ended = [a, b].map(|writer| record(&root, &writer.task_id, ""));
        for ((state, events), operation_id) in ended.iter().zip(&running) {
            assert_eq!(*state, TaskState::Ready);
            assert_eq!(events.len(), 2, "{events:#?}");
            assert_eq!(events[1]["operation_id"], operation_id.as_str());
            assert_eq!(events[1]["outcome"], "cancelled");
            let stop = &events[1]["result"]["stop"];
            assert_eq!(stop["requested_by"], "server_shutdown", "{stop}");
            assert_eq!(stop["confirmation"], "stopped", "{stop}");
        }
        assert_eq!(record(&root, &c.task_id, ""), (TaskState::Ready, vec![]));

        fs::remove_file(root.join("hold")).unwrap();
        let second = Server::start_with(&root, &script, 2);
        second.wait_for_success(a, &waiting[0]);
        second.wait_for_success(c, &waiting[1]);
        second.end();
        assert_eq!(starts(&root).len(), 4, "each operation started once");
        let (_, events) = record(&root, &a.task_id, "");
        assert_eq!(events[..2], ended[0].1[..]);
        assert_eq!(events.len(), 4, "{events:#?}");
        assert_eq!(record(&root, &b.task_id, ""), ended[1]);
        assert_eq!(record(&root, &c.task_id, "").1.len(), 2);
    }

    /// With one place, runs start in the order they were accepted, whatever
    /// their Tasks' IDs: the Task with the lowest ID, busy with a second run,
    /// does not go before the others that were there first.
    #[test]
    fn runs_start_oldest_first_and_a_busy_task_starves_no_other() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let commit = base_commit(&root);
        register_owner(&root);
        fs::write(root.join("hold"), b"").unwrap();
        // Each run notes the directory it runs in, inside its Task's.
        let script = format!(
            "pwd >> '{}'; {}",
            root.join("order").display(),
            stand_in(&root)
        );
        let server = Server::start_with(&root, &script, 1);
        let mut work =
            ["order-a", "order-b", "order-c"].map(|name| server.worked_task(&commit, name));
        work.sort_by(|(left, _), (right, _)| left.task_id.cmp(&right.task_id));
        let [low, middle, high] = &work;
        let mut accepted = vec![(low, server.execute(low, "low-1"))];
        wait_for_starts(&root, 1);
        for (writer, request) in [(high, "high-1"), (middle, "middle-1"), (low, "low-2")] {
            // A later acceptance, on a clock that counts milliseconds.
            thread::sleep(Duration::from_millis(5));
            accepted.push((writer, server.execute(writer, request)));
        }
        fs::remove_file(root.join("hold")).unwrap();
        for ((writer, _), operation_id) in &accepted {
            server.wait_for_success(writer, operation_id);
        }
        server.end();
        let order = fs::read_to_string(root.join("order")).unwrap();
        let started: Vec<&str> = order
            .lines()
            .map(|line| {
                let of = |(writer, _): &&(Resident, u64)| line.contains(&writer.task_id);
                let writer = work.iter().find(of).expect("a run in its Task's directory");
                writer.0.task_id.as_str()
            })
            .collect();
        let expected: Vec<&str> = accepted
            .iter()
            .map(|((writer, _), _)| writer.task_id.as_str())
            .collect();
        assert_eq!(started, expected);
    }
}

/// Names a person reads follow the runtime's rule before any presence is
/// asked for, and nothing invisible or reordering gets through (#448
/// review).
#[test]
fn names_follow_the_runtime_rule_and_hide_nothing() {
    let entrance = Entrance::new();
    let task = entrance.task("names", unix_ms() + DAY_MS);
    let invitation = entrance.invite(&task, "reader", &["observe"]);
    for hidden in ["evil\u{202e}txt", "zero\u{200b}width", " padded"] {
        let refused = entrance.apply(&invitation, &invitation["code"], hidden);
        assert_eq!(
            (refused.status, refused.code()),
            (400, "invalid_input"),
            "{hidden:?}"
        );
    }
    // None of those used the invitation.
    let applied = entrance.apply(&invitation, &invitation["code"], "アシスタントの client");
    assert_eq!(applied.status, 202, "{}", applied.body);
    let admission_id = applied.body["admission_id"].as_str().unwrap();
    let request = entrance.pending(admission_id)["owner_presence_request"].clone();
    let assertion = entrance.presence(&request);
    let target = format!("/owner/admissions/{admission_id}/approve");
    // 50 characters of 3 bytes: over the runtime's 128 bytes. Refused before
    // the assertion is looked at, which therefore still approves.
    for name in ["あ".repeat(50), "アシス\u{202e}タント".to_string()] {
        let (status, refused) = entrance.owner(
            "POST",
            &target,
            Some(json!({"display_name": name, "provider": "local_test",
                        "owner_presence": assertion})),
        );
        assert_eq!(
            (status, refused["error"].as_str()),
            (400, Some("admission_approval_invalid"))
        );
    }
    let (status, approved) = entrance.owner(
        "POST",
        &target,
        Some(
            json!({"display_name": "アシスタント", "provider": "local_test",
                    "owner_presence": assertion}),
        ),
    );
    assert_eq!(status, 200, "{approved}");
}
