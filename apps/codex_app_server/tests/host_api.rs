#![cfg(feature = "host-runtime")]

use codex_app_server::host::{
    DOCUMENT_CSP, HostApi, HostServerConfig, HttpRequest, MAX_BODY_BYTES, ModelSource,
    NON_DOCUMENT_CSP, parse_http_request, serve_on, strict_json,
};
use kagiroi_task_runtime::codex::ModelCatalog;
use kagiroi_task_runtime::storage::StorageBudget;
use kagiroi_task_runtime::{CreateTaskRequestV1, FileTaskStore, TaskEventV1};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const WORKBENCH_HTML: &str = include_str!("../web/index.html");

struct Fixture {
    _temp: TempDir,
    repository: PathBuf,
    store: Arc<FileTaskStore>,
    api: HostApi,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let repository = root.join("repository");
        fs::create_dir(&repository).unwrap();
        let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
        let api = HostApi::new(
            store.clone(),
            &repository,
            "127.0.0.1:12081".parse().unwrap(),
        )
        .unwrap();
        Self {
            _temp: temp,
            repository,
            store,
            api,
        }
    }

    /// The same host with a fixed model offer instead of the installed CLI.
    fn offering(self, models: ModelSource) -> Self {
        Self {
            api: self.api.with_models(models),
            ..self
        }
    }

    fn agent_task(&self, id: &str, model: Value) -> Value {
        json!({
            "schema": "kagiroi.task.create.v2", "request_id": id,
            "intent": "Add a function\nwith two lines", "service": "repository",
            "source": {"repository": self.repository, "commit": "a".repeat(40)},
            "work": {"kind": "agent", "adapter": "codex_cli", "profile": "rust_cargo_test", "path_scope": ["src"], "model": model},
            "budget": {"max_wall_time_ms": 1800000, "max_output_bytes": 8388608, "max_steps": 40, "max_attempts": 1},
        })
    }

    fn task(&self, id: &str) -> Value {
        json!({
            "schema": "kagiroi.task.create.v2", "request_id": id,
            "intent": "Fix arithmetic", "service": "calculator",
            "source": {"repository": self.repository, "commit": "a".repeat(40)},
            "work": {
                "kind": "explicit_patch", "allowed_paths": ["calculator.py"],
                "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
                "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
                "expected_failure_exit": 1,
            },
            "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 25, "max_attempts": 1},
        })
    }

    fn submit(&self, id: &str) -> String {
        let response = self
            .api
            .handle(&request("POST", "/tasks", Some(self.task(id))));
        assert_eq!(
            response.status,
            202,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let value: Value = serde_json::from_slice(&response.body).unwrap();
        value["task"]["task_id"].as_str().unwrap().to_string()
    }
}

fn request(method: &str, target: &str, body: Option<Value>) -> HttpRequest {
    let mut headers = BTreeMap::new();
    headers.insert("host".into(), "127.0.0.1:12081".into());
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

fn value(response: codex_app_server::host::HttpResponse) -> Value {
    serde_json::from_slice(&response.body).unwrap()
}

#[test]
fn verification_preview_accepts_only_scopes_and_never_creates_a_request() {
    let fixture = Fixture::new();
    for (method, path, body, status) in [
        ("GET", "/verification-preview", None, 405),
        (
            "POST",
            "/verification-preview?run",
            Some(json!(["src"])),
            400,
        ),
        (
            "POST",
            "/verification-preview",
            Some(json!({"apply": true})),
            400,
        ),
        (
            "POST",
            "/verification-preview",
            Some(json!(["../src"])),
            400,
        ),
        ("POST", "/verification-preview", Some(json!([])), 400),
    ] {
        let response = fixture.api.handle(&request(method, path, body));
        assert_eq!(response.status, status);
    }
    let answer = value(fixture.api.handle(&request(
        "POST",
        "/verification-preview",
        Some(json!(["src"])),
    )));
    // This empty test repository has no HEAD.
    assert_eq!(answer["ok"], true);
    assert!(answer["preview"].is_null() && answer["reason"].is_string());
    assert!(fs::read_dir(&fixture.repository).unwrap().next().is_none());
}

#[test]
fn durable_submission_idempotency_and_reopen_share_one_task() {
    let fixture = Fixture::new();
    let id = fixture.submit("request-one");
    assert_eq!(id, fixture.submit("request-one"));
    let reopened = FileTaskStore::open(fixture.store.root()).unwrap();
    assert_eq!(reopened.load(&id).unwrap().sequence, 1);
    let exported = value(
        fixture
            .api
            .handle(&request("GET", &format!("/evidence/{id}"), None)),
    );
    assert_eq!(exported["events"].as_array().unwrap().len(), 1);
    assert_eq!(
        exported["task"]["request"]["source"]["commit"],
        "a".repeat(40)
    );
    assert_eq!(exported["capabilities"]["guest_actual"], false);
}

#[test]
fn guest_build_submission_requires_the_local_adapter() {
    use kagiroi_task_runtime::guest_build::{CREATE_SCHEMA, GuestBuildInputV1};

    let fixture = Fixture::new();
    let digest = format!("sha256:{}", "a".repeat(64));
    let input = GuestBuildInputV1 {
        workload: Default::default(),
        owner_episode_digest: digest.clone(),
        source_generation: digest.clone(),
        boot_artifacts_digest: digest.clone(),
        kernel_sha256: "b".repeat(64),
        qemu_sha256: digest.clone(),
        workload_image_digest: digest,
    };
    let mut task = fixture.task(&input.request_id());
    task["schema"] = json!(CREATE_SCHEMA);
    task["service"] = json!("self-host-s1b");
    task["work"] = json!({"kind": "guest_build", "input": input});
    task["budget"]["max_steps"] = json!(1);
    let response = fixture.api.handle(&request("POST", "/tasks", Some(task)));
    assert_eq!(response.status, 403);
    assert_eq!(
        value(response)["error"],
        "guest_build_local_adapter_required"
    );
    assert!(fixture.store.inventory().unwrap().is_empty());
}

/// Two models as the CLI's app server would list them; `gpt-a` is the default.
fn offer() -> ModelCatalog {
    let model = |id: &str, efforts: &[&str], default_effort: &str, is_default: bool| {
        json!({
            "model": id, "displayName": id.to_uppercase(), "description": "", "hidden": false,
            "isDefault": is_default, "defaultReasoningEffort": default_effort,
            "supportedReasoningEfforts": efforts.iter().map(|e| json!({"reasoningEffort": e, "description": ""})).collect::<Vec<_>>(),
        })
    };
    let page = json!({"data": [
        model("gpt-a", &["low", "medium", "high", "ultra"], "medium", true),
        model("gpt-b", &["low", "medium"], "low", false),
    ], "nextCursor": null});
    kagiroi_task_runtime::codex::parse_model_pages("0.167.0", &[page]).unwrap()
}

// An agent request pins a model and effort the CLI offers now: without them,
// with ones the CLI does not offer, or claiming a default that is no longer
// the default, it is refused before anything is recorded; so is a request for
// an adapter this build does not have, and any with no answer from the CLI.
#[test]
fn an_agent_request_pins_a_model_the_cli_offers_now() {
    let fixture = Fixture::new().offering(ModelSource::Fixed(Ok(offer())));
    let post = |fixture: &Fixture, adapter: &str, choice: Option<(&str, &str, &str)>| {
        let mut body = fixture.agent_task("nl", Value::Null);
        body["work"]["adapter"] = json!(adapter);
        match choice {
            None => {
                body["work"].as_object_mut().unwrap().remove("model");
            }
            Some((id, effort, origin)) => {
                body["work"]["model"] =
                    json!({"id": id, "reasoning_effort": effort, "origin": origin});
            }
        }
        let response = fixture.api.handle(&request("POST", "/tasks", Some(body)));
        (response.status, value(response))
    };
    let default = Some(("gpt-a", "medium", "cli_default"));
    for (adapter, choice, status, code) in [
        ("codex_cli", None, 400, "agent_model_required"),
        (
            "codex_cli",
            Some(("gpt-z", "low", "picked")),
            409,
            "agent_model_not_offered",
        ),
        (
            "codex_cli",
            Some(("gpt-b", "high", "picked")),
            409,
            "agent_effort_not_offered",
        ),
        (
            "codex_cli",
            Some(("gpt-a", "ultra", "picked")),
            409,
            "agent_effort_not_available_for_tasks",
        ),
        (
            "codex_cli",
            Some(("gpt-b", "low", "cli_default")),
            409,
            "agent_model_default_changed",
        ),
        ("future_agent", default, 409, "agent_adapter_unknown"),
    ] {
        let (got, answer) = post(&fixture, adapter, choice);
        assert_eq!(
            (got, answer["error"].as_str()),
            (status, Some(code)),
            "{choice:?}: {answer}"
        );
    }
    let silent = Fixture::new().offering(ModelSource::Fixed(Err(
        "codex_model_catalog_unavailable".into(),
    )));
    let (status, refused) = post(&silent, "codex_cli", default);
    assert_eq!(
        (status, refused["error"].as_str()),
        (409, Some("agent_models_unavailable"))
    );
    assert!(fixture.store.inventory().unwrap().is_empty());
    let (status, accepted) = post(&fixture, "codex_cli", default);
    assert_eq!(status, 202, "{accepted}");
    assert_eq!(
        accepted["task"]["request"]["work"]["model"]["origin"],
        "cli_default"
    );
}

/// An accepted Task has no projection until its record is first read. A
/// record lock held during that first read (its runner writing an event) must
/// not make the Task absent: 404 is for a Task the store does not hold.
#[test]
fn an_accepted_task_whose_record_is_busy_is_not_reported_absent() {
    let fixture = Fixture::new();
    let id = fixture.submit("busy-first-read");
    let get = || {
        fixture
            .api
            .handle(&request("GET", &format!("/tasks/{id}"), None))
    };
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(fixture.store.task_dir(&id).unwrap().join(".record.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let busy = get();
    assert_eq!(busy.status, 409, "{}", String::from_utf8_lossy(&busy.body));
    assert_eq!(value(busy)["error"], "task_record_busy");
    lock.unlock().unwrap();
    let read = get();
    assert_eq!(read.status, 200, "{}", String::from_utf8_lossy(&read.body));
    assert_eq!(value(read)["task"]["task_id"], id.as_str());
    let absent = fixture
        .api
        .handle(&request("GET", "/tasks/task-0000000000000000", None));
    assert_eq!(absent.status, 404);
}

// #141 review: a store that cannot read a Task back may already hold it
// (a record published before a failed read-back). Such an answer is a 5xx,
// so the client keeps the request instead of reporting it as not accepted;
// a request the server never accepted is still a 4xx.
#[test]
fn an_unreadable_record_is_a_server_error_not_a_rejection() {
    let fixture = Fixture::new();
    let id = fixture.submit("request-one");
    let log = fixture.store.root().join(&id).join("events.log");
    let mut bytes = fs::read(&log).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x01;
    fs::write(&log, &bytes).unwrap();
    let resent = fixture.api.handle(&request(
        "POST",
        "/tasks",
        Some(fixture.task("request-one")),
    ));
    let status = resent.status;
    let body = value(resent);
    assert!(status >= 500, "{status} {body}");
    assert!(
        matches!(
            body["error"].as_str(),
            Some("task_store_corrupt" | "task_store_io")
        ),
        "{body}"
    );
    let mut invalid = fixture.task("request-two");
    invalid["intent"] = " ".into();
    let refused = fixture
        .api
        .handle(&request("POST", "/tasks", Some(invalid)));
    assert_eq!(refused.status, 409);
    assert_eq!(value(refused)["error"], "invalid_request");
}

#[test]
fn repository_scope_is_enforced_on_submission_read_and_list() {
    let fixture = Fixture::new();
    let another = fixture.repository.parent().unwrap().join("another");
    fs::create_dir(&another).unwrap();
    let mut foreign = fixture.task("foreign");
    foreign["source"]["repository"] = another.to_str().unwrap().into();
    assert_eq!(
        fixture
            .api
            .handle(&request("POST", "/tasks", Some(foreign.clone())))
            .status,
        403
    );
    let snapshot = fixture
        .store
        .submit(serde_json::from_value::<CreateTaskRequestV1>(foreign).unwrap())
        .unwrap();
    assert_eq!(
        fixture
            .api
            .handle(&request(
                "GET",
                &format!("/tasks/{}", snapshot.task_id),
                None
            ))
            .status,
        403
    );
    let listed = value(fixture.api.handle(&request("GET", "/tasks", None)));
    assert!(listed["tasks"].as_array().unwrap().is_empty());
}

#[test]
fn dns_rebinding_cross_origin_and_simple_post_are_rejected() {
    let fixture = Fixture::new();
    // #445: a passkey page runs on `localhost`, the only other name.
    let mut page = request("GET", "/tasks", None);
    page.headers.insert("host".into(), "localhost:12081".into());
    page.headers
        .insert("origin".into(), "http://localhost:12081".into());
    assert_eq!(fixture.api.handle(&page).status, 200);
    for (header, bad) in [
        ("host", "attacker.example:12081"),
        ("host", "LOCALHOST:12081"),
        ("host", "localhost.:12081"),
        ("host", "sub.localhost:12081"),
        ("host", "localhost"),
        ("host", "127.0.0.2:12081"),
        ("host", "[::1]:12081"),
        ("host", "0.0.0.0:12081"),
        ("host", "localhost:12082"),
        ("host", "127.0.0.1:12082"),
        ("origin", "null"),
        ("origin", "http://attacker.example"),
        ("origin", "http://127.0.0.1:12082"),
        // An Origin must name the host the request was sent to.
        ("origin", "http://localhost:12081"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
    ] {
        let mut request = request("POST", "/tasks", Some(fixture.task("bad")));
        request.headers.insert(header.into(), bad.into());
        assert_eq!(fixture.api.handle(&request).status, 403, "{header}={bad}");
    }
    for content_type in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
    ] {
        let mut request = request("POST", "/tasks", Some(fixture.task("bad")));
        request
            .headers
            .insert("content-type".into(), content_type.into());
        assert_eq!(fixture.api.handle(&request).status, 415);
    }
    assert!(fixture.store.inventory().unwrap().is_empty());
}

#[test]
fn duplicate_json_keys_are_rejected_at_every_depth() {
    assert!(strict_json(br#"{"source":{"commit":"a","commit":"b"}}"#).is_err());
    assert!(strict_json(br#"{"x":[{"a":1,"a":2}]}"#).is_err());
    assert!(strict_json(br#"{"x":1,"x":2}"#).is_err());
    assert!(strict_json(br#"{"x":[true,false,null,1,-2,1.5,"string"]}"#).is_ok());
    assert!(strict_json(br#"{} {}"#).is_err());
}

#[test]
fn oversized_task_is_rejected_before_store_mutation() {
    let fixture = Fixture::new();
    let mut request = request("POST", "/tasks", Some(fixture.task("large")));
    request.body = vec![b' '; MAX_BODY_BYTES + 1];
    assert_eq!(fixture.api.handle(&request).status, 413);
    assert!(fixture.store.inventory().unwrap().is_empty());
}

#[test]
fn cancel_requires_post_empty_object_and_is_idempotent() {
    let fixture = Fixture::new();
    let id = fixture.submit("cancel-me");
    let target = format!("/tasks/{id}/cancel");
    assert_eq!(
        fixture.api.handle(&request("GET", &target, None)).status,
        404
    );
    assert_eq!(
        fixture
            .api
            .handle(&request("POST", &target, Some(json!({"approval": true}))))
            .status,
        400
    );
    let first = value(
        fixture
            .api
            .handle(&request("POST", &target, Some(json!({})))),
    );
    let second = value(
        fixture
            .api
            .handle(&request("POST", &target, Some(json!({})))),
    );
    assert_eq!(first["task"]["state"], "cancelled");
    assert_eq!(first["task"]["sequence"], second["task"]["sequence"]);
}

#[test]
fn evidence_export_rechecks_artifact_bytes_and_rejects_tampering() {
    let fixture = Fixture::new();
    let id = fixture.submit("artifact-tamper");
    fixture
        .store
        .append(&id, 1, TaskEventV1::TaskAdmitted)
        .unwrap();
    fixture
        .store
        .append(
            &id,
            2,
            TaskEventV1::StepStarted {
                step: "probe".into(),
            },
        )
        .unwrap();
    let artifact = fixture.store.task_dir(&id).unwrap().join("probe.stdout");
    fs::write(&artifact, b"original").unwrap();
    fs::set_permissions(&artifact, fs::Permissions::from_mode(0o600)).unwrap();
    fixture.store.append(&id, 3, TaskEventV1::ToolCompleted {
        step: "probe".into(), receipt: json!({"outcome": "exited", "artifacts": [{"name": "probe.stdout", "sha256": kagiroi_task_runtime::sha256(b"original"), "bytes": 8}]}),
    }).unwrap();
    let target = format!("/evidence/{id}");
    let first = fixture.api.handle(&request("GET", &target, None));
    assert_eq!(
        first.status,
        200,
        "{}",
        String::from_utf8_lossy(&first.body)
    );
    assert_eq!(value(first)["artifact_verification"], "digest_verified");
    fs::write(&artifact, b"tampered").unwrap();
    assert_eq!(
        fixture.api.handle(&request("GET", &target, None)).status,
        409
    );
    assert_eq!(
        fixture
            .api
            .handle(&request(
                "GET",
                &format!("/artifacts/{id}/probe.stdout"),
                None
            ))
            .status,
        409
    );
}

#[test]
fn traversal_and_unknown_effect_routes_do_not_mutate() {
    let fixture = Fixture::new();
    let id = fixture.submit("paths");
    for path in [
        "/tasks/../x".to_string(),
        format!("/artifacts/{id}/../head.json"),
        format!("/tasks/{id}/approve"),
        format!("/tasks/{id}/commit"),
        format!("/tasks/{id}/deploy"),
    ] {
        assert_ne!(
            fixture
                .api
                .handle(&request("POST", &path, Some(json!({}))))
                .status,
            200
        );
    }
    assert_eq!(fixture.store.load(&id).unwrap().sequence, 1);
}

#[test]
fn strict_http_parser_rejects_ambiguous_framing() {
    for raw in [
        "POST /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\nContent-Length: 2\r\ncontent-length: 2\r\n\r\n{}",
        "POST /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n{}",
        "POST /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\nContent-Length: 02\r\n\r\n{}",
        "POST /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\n\r\n{}",
        "GET /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\n\r\nGET /tasks HTTP/1.1\r\n\r\n",
        "GET /tasks/%2e%2e HTTP/1.1\r\nHost: 127.0.0.1:12081\r\n\r\n",
        "GET http://127.0.0.1:12081/tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\n\r\n",
        "GET /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\n Folded: x\r\n\r\n",
    ] {
        assert!(parse_http_request(raw.as_bytes()).is_err(), "{raw}");
    }
}

#[test]
fn strict_http_parser_accepts_complete_json_and_rejects_partial_body() {
    let raw = b"POST /tasks HTTP/1.1\r\nHost: 127.0.0.1:12081\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
    let parsed = parse_http_request(raw).unwrap();
    assert_eq!(parsed.body, b"{}");
    assert_eq!(parsed.headers["host"], "127.0.0.1:12081");
    assert!(parse_http_request(&raw[..raw.len() - 1]).is_err());
}

#[test]
fn server_configuration_rejects_external_bind_and_unbounded_lifetime() {
    let fixture = Fixture::new();
    let root = fixture.repository.parent().unwrap();
    let mut config = server_config(root, "0.0.0.0:12081".parse().unwrap(), 100);
    assert!(config.validate().is_err());
    config.listen = "127.0.0.1:12081".parse().unwrap();
    assert!(config.validate().is_ok());
    // #148: the storage budget a run is admitted against must be finite.
    config.storage.min_free_bytes = 0;
    assert_eq!(config.validate(), Err("storage_budget_invalid".into()));
    config.storage = StorageBudget::default();
    config.max_requests = 0;
    assert!(config.validate().is_err());
}

#[test]
fn document_csp_allows_only_compiled_assets_and_api_responses_stay_inert() {
    let fixture = Fixture::new();
    // The document policy names no inline, eval, remote or frame allowance.
    for denied in ["'unsafe-", "http:", "https:", "data:", "blob:", "*"] {
        assert!(!DOCUMENT_CSP.contains(denied), "{denied}");
        assert!(!NON_DOCUMENT_CSP.contains(denied), "{denied}");
    }
    for directive in [
        "default-src 'none'",
        "script-src 'self'",
        "style-src 'self'",
        "connect-src 'self'",
        "frame-ancestors 'none'",
        "base-uri 'none'",
        "form-action 'none'",
    ] {
        assert!(
            DOCUMENT_CSP.split("; ").any(|item| item == directive),
            "{directive}"
        );
    }
    let document = fixture.api.handle(&request("GET", "/", None));
    assert_eq!(document.content_security_policy, DOCUMENT_CSP);
    let id = fixture.submit("csp-task");
    for (target, status) in [
        ("/assets/workbench.js".to_string(), 200),
        ("/assets/workbench.css".to_string(), 200),
        ("/context".to_string(), 200),
        ("/tasks".to_string(), 200),
        (format!("/tasks/{id}"), 200),
        ("/assets/missing.js".to_string(), 404),
        ("/assets/workbench.js?v=1".to_string(), 404),
        ("/assets/../workbench.js".to_string(), 404),
    ] {
        let response = fixture.api.handle(&request("GET", &target, None));
        assert_eq!(response.status, status, "{target}");
        assert_eq!(
            response.content_security_policy, NON_DOCUMENT_CSP,
            "{target}"
        );
        assert_ne!(
            response.content_type, "text/html; charset=utf-8",
            "{target}"
        );
    }
}

/// A server over `root/state` and `root/repository`. Nothing is admitted to
/// run within this storage budget: a submitted Task stays submitted.
fn server_config(root: &Path, listen: SocketAddr, max_requests: usize) -> HostServerConfig {
    HostServerConfig {
        state_dir: root.join("state"),
        repository: root.join("repository"),
        listen,
        max_requests,
        max_wall_time_ms: 30_000,
        task_lanes_root: None,
        storage: StorageBudget {
            min_free_bytes: 1 << 50,
            slot_scratch_bytes: 1 << 50,
        },
        require_presence_for_all_approvals: false,
        resident_listen: None,
        resident_public_url: None,
        resident_relay_secret_file: None,
        claude_api_key_file: None,
        max_parallel_runs: None,
    }
}

/// An empty directory (canonical path) with a `repository` in it.
fn server_root() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir(root.join("repository")).unwrap();
    (temp, root)
}

/// A server's loopback listeners on one port, held from the moment the port
/// is chosen until the server takes them ([`serve_on`]): nothing else can
/// bind the port in between, as it could after a check that closes its
/// socket and a bind later.
fn loopback_listeners() -> (SocketAddr, TcpListener, TcpListener) {
    for _ in 0..64 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        if let Ok(listener6) =
            TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, address.port())))
        {
            return (address, listener, listener6);
        }
    }
    panic!("no loopback port is free on both families");
}

/// Sends each part separately with a pause, as a slow client would.
fn http_exchange_parts(address: SocketAddr, parts: &[&[u8]]) -> (String, Vec<u8>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        match TcpStream::connect(address) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Err(error) => panic!("server did not listen: {error}"),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    // A failure names its peer and its request line, so an intermittent
    // one says which exchange it was.
    let request_line = parts
        .first()
        .and_then(|part| part.split(|byte| *byte == b'\r').next())
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .unwrap_or_default();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            thread::sleep(Duration::from_millis(150));
        }
        stream
            .write_all(part)
            .unwrap_or_else(|error| panic!("{address} {request_line}: write: {error}"));
    }
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .unwrap_or_else(|error| panic!("{address} {request_line}: read: {error}"));
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("complete response headers");
    (
        String::from_utf8(response[..end].to_vec()).unwrap(),
        response[end + 4..].to_vec(),
    )
}

fn response_header<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
        .collect()
}

/// Over a real connection: the headers of a document, an asset, an API answer
/// and a refusal, a body that arrives after its headers, and one too large.
#[test]
fn real_http_responses_carry_document_and_inert_csp() {
    let (_temp, root) = server_root();
    let (address, listener, listener6) = loopback_listeners();
    let get = |target: &str| {
        format!("GET {target} HTTP/1.1\r\nHost: {address}\r\nSec-Fetch-Site: same-origin\r\n\r\n")
            .into_bytes()
    };
    let post = |length: usize| {
        format!("POST /tasks HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\r\n")
            .into_bytes()
    };
    // A Task of another repository, larger than one read.
    let mut foreign = Fixture::new().task("foreign-large");
    let patch = foreign["work"]["proposal_diff"]
        .as_str()
        .unwrap()
        .to_string();
    foreign["work"]["proposal_diff"] = json!(patch + &"#".repeat(512 * 1024));
    let large = serde_json::to_vec(&foreign).unwrap();
    assert!(large.len() <= MAX_BODY_BYTES);
    let exchanges = [
        (vec![get("/")], 200, "text/html; charset=utf-8"),
        (
            vec![get("/assets/workbench.js")],
            200,
            "text/javascript; charset=utf-8",
        ),
        (
            vec![get("/context")],
            200,
            "application/json; charset=utf-8",
        ),
        // The slow POST delivers its body only after the server has accepted
        // the connection and read its headers.
        (
            vec![post(large.len()), large],
            403,
            "application/json; charset=utf-8",
        ),
        (
            vec![post(MAX_BODY_BYTES + 1)],
            400,
            "application/json; charset=utf-8",
        ),
    ];
    let config = server_config(&root, address, exchanges.len());
    let server = thread::spawn(move || serve_on(config, listener, Some(listener6)));
    let mut bodies = Vec::new();
    for (parts, status, content_type) in &exchanges {
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        let (head, body) = http_exchange_parts(address, &parts);
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
        let csp = if bodies.is_empty() {
            DOCUMENT_CSP
        } else {
            NON_DOCUMENT_CSP
        };
        let length = body.len().to_string();
        for (name, expected) in [
            ("content-type", *content_type),
            ("content-security-policy", csp),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
            ("content-length", length.as_str()),
        ] {
            assert_eq!(response_header(&head, name), [expected], "{head}");
        }
        bodies.push(body);
    }
    server.join().unwrap().unwrap();
    assert_eq!(bodies[0], WORKBENCH_HTML.as_bytes());
    let context: Value = serde_json::from_slice(&bodies[2]).unwrap();
    assert_eq!(
        context["capabilities"]["verification_scope"],
        kagiroi_task_runtime::runner::verification_scope()
    );
    for (index, code) in [(3, "repository_scope_mismatch"), (4, "request_too_large")] {
        let refused: Value = serde_json::from_slice(&bodies[index]).unwrap();
        assert_eq!(refused["error"], code);
    }
    let store = FileTaskStore::open(root.join("state")).unwrap();
    assert!(store.inventory().unwrap().is_empty());
}

#[test]
fn approval_route_requires_exact_fields_and_review_state() {
    let fixture = Fixture::new();
    let id = fixture.submit("approve-submitted");
    let exact = json!({
        "approved_sequence": 1, "review_diff_sha256": "a".repeat(64),
        "source_commit": "a".repeat(40), "target_branch": "kagiroi/x",
    });
    // A submitted task has no review yet: refused, no state change.
    let response = fixture.api.handle(&request(
        "POST",
        &format!("/tasks/{id}/approve"),
        Some(exact.clone()),
    ));
    assert_eq!(response.status, 409);
    assert_eq!(
        value(response)["detail"],
        "task_rejected: approval_requires_awaiting_approval"
    );
    let mut extra = exact.clone();
    extra["approver"] = json!("ui");
    let response = fixture.api.handle(&request(
        "POST",
        &format!("/tasks/{id}/approve"),
        Some(extra),
    ));
    assert_eq!(response.status, 409);
    assert_eq!(
        value(response)["detail"],
        "task_rejected: approval_fields_exact_set_required"
    );
    let mut raw = request("POST", &format!("/tasks/{id}/approve"), None);
    raw.headers
        .insert("content-type".into(), "application/json".into());
    raw.body = br#"{"approved_sequence":1,"approved_sequence":2}"#.to_vec();
    assert_eq!(fixture.api.handle(&raw).status, 400);
    let get = fixture
        .api
        .handle(&request("GET", &format!("/tasks/{id}/approve"), None));
    assert_eq!(get.status, 404);
    assert_eq!(fixture.store.load(&id).unwrap().sequence, 1);
}

#[test]
fn an_unverifiable_record_is_served_as_its_last_verified_snapshot() {
    let fixture = Fixture::new();
    let id = fixture.submit("tampered");
    let detail = value(
        fixture
            .api
            .handle(&request("GET", &format!("/tasks/{id}"), None)),
    );
    assert_eq!(detail["record_integrity"]["status"], "verified");
    let log = fixture.store.root().join(&id).join("events.log");
    let mut bytes = fs::read(&log).unwrap();
    let at = bytes.windows(10).position(|w| w == b"arithmetic").unwrap();
    bytes[at] = b'A';
    let mut file = fs::OpenOptions::new().write(true).open(&log).unwrap();
    file.write_all(&bytes).unwrap();
    file.sync_all().unwrap();

    let detail = value(
        fixture
            .api
            .handle(&request("GET", &format!("/tasks/{id}"), None)),
    );
    assert_eq!(detail["record_integrity"]["status"], "unverifiable");
    assert_eq!(detail["record_integrity"]["last_verified_sequence"], 1);
    assert_eq!(
        detail["record_integrity"]["snapshot_role"],
        "last_verified_record"
    );
    assert_eq!(detail["task"]["request"]["intent"], "Fix arithmetic");
    let listed = value(fixture.api.handle(&request("GET", "/tasks", None)));
    assert_eq!(
        listed["tasks"][0]["record_integrity"]["status"],
        "unverifiable"
    );
    for target in [
        format!("/artifacts/{id}"),
        format!("/artifacts/{id}/review.diff"),
    ] {
        let response = fixture.api.handle(&request("GET", &target, None));
        assert_eq!(response.status, 409, "{target}");
        let refused = value(response);
        assert_eq!(refused["error"], "task_record_corrupt");
        assert_eq!(refused["record_integrity"]["class"], "corrupt");
    }
    // Effects read the store strictly and refuse the broken record.
    let approve = fixture.api.handle(&request(
        "POST",
        &format!("/tasks/{id}/approve"),
        Some(
            json!({"approved_sequence": 1, "review_diff_sha256": "a".repeat(64),
                    "source_commit": "a".repeat(40), "target_branch": "kagiroi/x"}),
        ),
    ));
    assert_eq!(approve.status, 409);
    assert_eq!(value(approve)["error"], "task_record_corrupt");
    for (method, target) in [
        ("GET", format!("/evidence/{id}")),
        ("POST", format!("/tasks/{id}/cancel")),
    ] {
        let body = (method == "POST").then(|| json!({}));
        let response = fixture.api.handle(&request(method, &target, body));
        assert_eq!(response.status, 409, "{target}");
        assert_eq!(value(response)["error"], "task_record_corrupt", "{target}");
    }
}

/// A Task whose first record is a newer writer's create request, under the
/// create schema reserved for a format this reader does not know (#441 A18).
fn newer_submission(store: &FileTaskStore, request_id: &str, repository: &Path) -> String {
    use kagiroi_task_runtime::{
        RESERVED_UNKNOWN_CREATE_SCHEMA, TASK_EVENT_SCHEMA, TASK_HEAD_SCHEMA, sha256, state_digest,
        task_id_for_request,
    };
    let id = task_id_for_request(request_id);
    let dir = store.root().join(&id);
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let request = json!({
        "schema": RESERVED_UNKNOWN_CREATE_SCHEMA, "request_id": request_id,
        "intent": "a newer request that is never listed", "service": "calculator",
        "source": {"repository": repository, "commit": "b".repeat(40)},
        "work": {"kind": "agent", "adapter": "codex_cli", "mode": "plan_only"},
        "follows": {"task_id": format!("task-{}", "c".repeat(64)), "review_sequence": 9},
    });
    let first = json!({
        "schema": TASK_EVENT_SCHEMA, "event_id": format!("{id}:1"), "task_id": id, "sequence": 1,
        "correlation_id": request_id, "causation_id": format!("{id}:command:1"),
        "source_service": "kagiroi_task_runtime", "prior_state_digest": state_digest(None).unwrap(),
        "next_state_digest": sha256(b"newer writer state"), "evidence_refs": [],
        "payload": {"type": "task_submitted", "request": request},
    });
    let log = format!("{first}\n");
    let head = json!({
        "schema": TASK_HEAD_SCHEMA, "task_id": id, "sequence": 1,
        "state_digest": first["next_state_digest"], "log_sha256": sha256(log.as_bytes()),
        "log_bytes": log.len(),
    });
    for (name, content) in [
        (".record.lock", String::new()),
        ("events.log", log),
        ("head.json", head.to_string()),
    ] {
        fs::write(dir.join(name), content).unwrap();
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    }
    id
}

/// One exchange with the server at `connect`, naming `host` as a browser does
/// (`localhost:<port>` reaches ::1 or 127.0.0.1).
fn http_via(
    connect: SocketAddr,
    host: &str,
    method: &str,
    target: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let message = if method == "POST" {
        format!(
            "POST {target} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    } else {
        format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nSec-Fetch-Site: same-origin\r\n\r\n")
    };
    let (head, answer) = http_exchange_parts(connect, &[message.as_bytes()]);
    (
        head.split(' ').nth(1).unwrap().parse().unwrap(),
        serde_json::from_slice(&answer).unwrap(),
    )
}

fn http_json(
    address: SocketAddr,
    method: &str,
    target: &str,
    body: Option<&Value>,
) -> (u16, Value) {
    http_via(address, &address.to_string(), method, target, body)
}

// #138 PR2-reader: a store that holds a newer writer's record and a torn one
// still serves. The list names every Task, every effect on the others is a
// typed 409 and no byte of their records changes. Their repository is never
// guessed, while a verified Task of another repository still stops startup.
#[test]
fn a_server_starts_over_unsupported_and_corrupt_records_and_refuses_effects_on_them() {
    let (_temp, root) = server_root();
    let store = FileTaskStore::open(root.join("state")).unwrap();
    let submit = |id: &str, repository: PathBuf| {
        let mut body = Fixture::new().task(id);
        body["source"]["repository"] = json!(repository);
        let request: CreateTaskRequestV1 = serde_json::from_value(body).unwrap();
        store.submit(request).unwrap().task_id
    };
    let normal = submit("normal", root.join("repository"));
    let newer = newer_submission(&store, "newer-request", &root.join("elsewhere"));
    let torn = submit("torn", root.join("repository"));
    let log = store.root().join(&torn).join("events.log");
    let bytes = fs::read(&log).unwrap();
    fs::write(&log, &bytes[..bytes.len() - 1]).unwrap();
    let held = [(newer, "unsupported"), (torn, "corrupt")];
    let records = || {
        held.each_ref().map(|(id, _)| {
            ["events.log", "head.json"]
                .map(|name| fs::read(store.root().join(id).join(name)).unwrap())
        })
    };
    let before = records();
    let (address, listener, listener6) = loopback_listeners();
    let config = server_config(&root, address, 2 + 3 * held.len());
    let server = thread::spawn(move || serve_on(config, listener, Some(listener6)));
    let (status, listed) = http_json(address, "GET", "/tasks", None);
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["tasks"][0]["task_id"], normal.as_str());
    let unreadable = listed["unreadable_tasks"].as_array().unwrap();
    assert_eq!(unreadable.len(), held.len(), "{listed}");
    assert!(!listed.to_string().contains("never listed"));
    let approval = json!({"approved_sequence": 1, "review_diff_sha256": "a".repeat(64),
                          "source_commit": "a".repeat(40), "target_branch": "kagiroi/held"});
    for (id, class) in &held {
        assert!(
            unreadable
                .iter()
                .any(|e| e["task_id"] == id.as_str() && e["record_integrity"]["class"] == *class),
            "{listed}"
        );
        for (method, target, body) in [
            ("GET", format!("/tasks/{id}"), None),
            ("POST", format!("/tasks/{id}/cancel"), Some(json!({}))),
            (
                "POST",
                format!("/tasks/{id}/approve"),
                Some(approval.clone()),
            ),
        ] {
            let (status, answer) = http_json(address, method, &target, body.as_ref());
            assert_eq!(status, 409, "{target} {answer}");
            assert_eq!(answer["error"], format!("task_record_{class}"), "{target}");
        }
    }
    let (status, cancelled) = http_json(
        address,
        "POST",
        &format!("/tasks/{normal}/cancel"),
        Some(&json!({})),
    );
    assert_eq!(status, 200, "{cancelled}");
    assert_eq!(server.join().unwrap(), Ok(()));
    assert_eq!(records(), before);

    submit("foreign", root.join("elsewhere"));
    let (address, listener, listener6) = loopback_listeners();
    assert_eq!(
        serve_on(server_config(&root, address, 1), listener, Some(listener6)),
        Err("state_directory_repository_scope_mismatch".to_string())
    );
    assert_eq!(records(), before);
}

#[test]
fn a_stalled_client_does_not_hold_back_cancel_or_assets() {
    let (_temp, root) = server_root();
    let (address, listener, listener6) = loopback_listeners();
    let mut queued = Fixture::new().task("stall-cancel");
    queued["source"]["repository"] = json!(root.join("repository"));
    let store = FileTaskStore::open(root.join("state")).unwrap();
    let request: CreateTaskRequestV1 = serde_json::from_value(queued).unwrap();
    let id = store.submit(request).unwrap().task_id;
    drop(store);
    let config = server_config(&root, address, 2);
    let server = thread::spawn(move || serve_on(config, listener, Some(listener6)));
    // A client that sends half a request and then waits. The listener is
    // held since before the server started, so it connects at once.
    let mut stalled = TcpStream::connect(address).unwrap();
    stalled
        .write_all(format!("GET /tasks HTTP/1.1\r\nHost: {address}\r\n").as_bytes())
        .unwrap();
    thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    let (status, cancelled) = http_json(
        address,
        "POST",
        &format!("/tasks/{id}/cancel"),
        Some(&json!({})),
    );
    assert_eq!(status, 200, "{cancelled}");
    assert_eq!(cancelled["task"]["state"], "cancelled");
    // Answered while the stalled connection still held its handler; one
    // serial handler would have waited out the 5 s connection deadline.
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    drop(stalled);
    server.join().unwrap().unwrap();
}

/// The workbench's view model (`web/task_view.js`) run on its own under Node:
/// how recorded steps are judged and listed, for current and older records,
/// that every view reads one verification outcome per profile, that a
/// request keeps the verification profile its composer showed, that every
/// screen reads one capability row per capability from the server answer,
/// and that where a Task stands and what to do next come from its record;
/// and that the owner passkey client of `task_api.js` (#445) asks challenges
/// for the exact values and sends what the browser returned.
/// The checks are in `task_view_check.js`. Without Node the test says so and
/// checks nothing; a run that checked prints what ran (see `--nocapture`).
#[test]
fn task_view_judges_records_and_keeps_the_shown_profile() {
    let Some(node) = [
        "/opt/homebrew/bin/node",
        "/usr/local/bin/node",
        "/usr/bin/node",
    ]
    .into_iter()
    .find(|path| std::path::Path::new(path).is_file()) else {
        eprintln!("SKIP task_view: no node executable");
        return;
    };
    let output = std::process::Command::new(node)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/task_view_check.js"
        ))
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/web/task_view.js"))
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/web/task_api.js"))
        .arg(kagiroi_task_runtime::runner::verification_scope().to_string())
        .env_clear()
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|line| line == "task_view checks passed: 58")
            && stdout
                .lines()
                .any(|line| line == "task_api presence checks passed: 9"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("RAN task_view: {node}: {}", stdout.trim());
}

/// `serve` ends while the maintenance planner is paused and an HTTP request
/// is still incomplete: it stops the planner, keeps the server lease until
/// the handler is joined, and then publishes its last status.
#[test]
fn serve_shutdown_cancels_paused_maintenance_before_releasing_server_lease() {
    use kagiroi_task_runtime::{ArtifactRefV1, sha256};
    use std::os::fd::AsRawFd;

    let (_temp, root) = server_root();
    let repository = root.join("repository");
    let lanes = root.join("lanes");
    fs::create_dir(repository.join("scripts")).unwrap();
    fs::create_dir(&lanes).unwrap();
    // The planner holds a lock for as long as it is alive, and never ends.
    fs::write(
        repository.join("scripts/kagiroi_storage_lifecycle.py"),
        r#"import fcntl,sys,time
opts={sys.argv[i]:sys.argv[i+1] for i in range(2,len(sys.argv),2)}
assert sys.argv[1]=='plan', 'this fixture must not delete anything'
lease=open(opts['--source']+'/planner-alive','w')
fcntl.flock(lease,fcntl.LOCK_EX)
open(opts['--source']+'/plan-entered','w').close()
while True: time.sleep(.01)
"#,
    )
    .unwrap();
    let store = FileTaskStore::open(root.join("state")).unwrap();
    let mut body = Fixture::new().task("maintenance-paused");
    body["source"]["repository"] = json!(repository);
    let mut task = store.submit(serde_json::from_value(body).unwrap()).unwrap();
    let id = task.task_id.clone();
    // An ended Task whose lane the maintenance would plan to retire.
    let lane = lanes.join(format!("t-{}", &id["task-".len()..][..20]));
    fs::create_dir(&lane).unwrap();
    let manifest = json!({"complete":true,"workspace":lane,"source_commit":task.request.source.commit,
        "owner":format!("kagiroi-task:{id}"),"lease":{"state":"active"},"acceptance_eligible":false})
    .to_string();
    fs::write(
        store.task_dir(&id).unwrap().join("lane-create.stdout"),
        &manifest,
    )
    .unwrap();
    let reference = ArtifactRefV1 {
        name: "lane-create.stdout".into(),
        sha256: sha256(manifest.as_bytes()),
        bytes: manifest.len() as u64,
    };
    for event in [
        TaskEventV1::TaskAdmitted,
        TaskEventV1::StepStarted {
            step: "cycle-record".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "cycle-record".into(),
            receipt: json!({"schema":"kagiroi.task.development_cycle_verification.v1",
                            "outcome":"passed","artifacts":[reference]}),
        },
        TaskEventV1::TaskFailed {
            reason: "fixture_completed".into(),
        },
    ] {
        task = store.append(&id, task.sequence, event).unwrap();
    }
    let (address, listener, listener6) = loopback_listeners();
    let config = HostServerConfig {
        task_lanes_root: Some(lanes),
        ..server_config(&root, address, 1)
    };
    let server = thread::spawn(move || serve_on(config, listener, Some(listener6)));
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(10));
        }
    };
    wait("maintenance plan never entered", &|| {
        repository.join("plan-entered").exists()
    });
    // Whether this descriptor's lock is free (and now held here).
    let free = |file: &fs::File| {
        // SAFETY: flock on an open descriptor has no memory effects.
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
    };
    let planner = fs::File::open(repository.join("planner-alive")).unwrap();
    let lease = fs::File::open(root.join("state/server.lock")).unwrap();
    assert!(!free(&planner), "the planner is not alive");
    // The last request the server takes, left incomplete: its cleanup must
    // keep the lease while it joins the handler, and stop the planner.
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let request =
        format!("GET /api HTTP/1.1\r\nHost: {address}\r\nSec-Fetch-Site: same-origin\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    wait("shutdown did not stop the paused planner", &|| {
        free(&planner)
    });
    assert!(!server.is_finished(), "serve detached the pending handler");
    assert!(!free(&lease), "the lease was released with a handler left");
    stream.write_all(b"\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    server.join().unwrap().unwrap();
    let status: Value =
        serde_json::from_slice(&fs::read(root.join("state/.maintenance/status.json")).unwrap())
            .unwrap();
    assert_eq!(status["running"], false, "{status:#}");
    assert_eq!(status["finished"], true);
    assert!(status["server_shutdown"].is_object());
    assert!(free(&lease), "serve did not release its lease");
    assert!(lane.exists(), "shutdown must not delete the fixture lane");
}

/// Owner presence (#445, SPEC-EXTERNAL-RESIDENT-V1 §9): a software P-256
/// passkey signs exactly what a platform authenticator signs; the server
/// verifies it through the same HTTP entrances a browser uses.
#[cfg(target_os = "macos")]
mod owner_presence {
    use super::*;
    use kagiroi_task_runtime::presence::kagiroi_pqc::pkcs8::EncodePublicKey;
    use kagiroi_task_runtime::presence::kagiroi_pqc::{KeyInit, Keypair, Signer};
    use kagiroi_task_runtime::presence::kagiroi_pqc::{Signature, SigningKey};
    use kagiroi_task_runtime::presence::{base64url_decode, base64url_encode};
    use kagiroi_task_runtime::{TaskSnapshotV1, TaskState, runner};
    use sha2::{Digest, Sha256};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    const PYTHON: &str = "/Library/Developer/CommandLineTools/usr/bin/python3";
    const ORIGIN: &str = "http://localhost:12081";

    fn digest(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A passkey: a fixed-seed P-256 key whose authenticatorData and
    /// clientDataJSON are built the way a browser and a platform
    /// authenticator build them. Its signature counter stays 0, as a synced
    /// passkey's does.
    struct Passkey {
        key: SigningKey,
        id: Vec<u8>,
        origin: String,
    }

    impl Passkey {
        fn new(seed: u8) -> Self {
            Self {
                key: SigningKey::new_from_slice(&[seed; 32]).unwrap(),
                id: (0..32)
                    .map(|index: u8| seed ^ index.wrapping_mul(7))
                    .collect(),
                origin: ORIGIN.into(),
            }
        }

        fn client(&self, kind: &str, challenge: &str) -> Vec<u8> {
            format!(
                r#"{{"type":"{kind}","challenge":"{challenge}","origin":"{}","crossOrigin":false}}"#,
                self.origin
            )
            .into_bytes()
        }

        /// The public key as the browser's `getPublicKey()` returns it.
        fn spki(&self) -> Vec<u8> {
            self.key
                .verifying_key()
                .to_public_key_der()
                .unwrap()
                .as_bytes()
                .to_vec()
        }

        /// The `register_presence_credential` binding of this passkey: its ID
        /// and its public key, so an assertion authorizes this key (#445 review).
        fn binding(&self) -> Value {
            json!({"credential_id_sha256": hex(&digest(&self.id)),
                   "public_key_spki_sha256": hex(&digest(&self.spki()))})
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

            json!({"challenge": challenge, "label": "このMac", "credential": {
                "id": base64url_encode(&self.id),
                "client_data_json": base64url_encode(&self.client("webauthn.create", challenge)),
                "authenticator_data": base64url_encode(&data),
                "public_key_spki": base64url_encode(&self.spki()),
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

    fn call(api: &HostApi, method: &str, target: &str, body: Option<Value>) -> (u16, Value) {
        let response = api.handle(&request(method, target, body));
        (
            response.status,
            serde_json::from_slice(&response.body).unwrap(),
        )
    }

    /// Registers `key`: the first passkey with this server generation's
    /// one-time code (the one `serve` shows on a terminal), a further one with
    /// an assertion of `assertion_from` bound to its ID and public key.
    fn register(api: &HostApi, key: &Passkey, assertion_from: Option<&Passkey>) -> (u16, Value) {
        let code = match assertion_from {
            None => api.issue_owner_presence_bootstrap_code().unwrap(),
            Some(_) => None,
        };
        let options = code
            .as_ref()
            .map_or_else(|| json!({}), |code| json!({"bootstrap_code": code}));
        let (status, options) = call(
            api,
            "POST",
            "/owner/presence/register/options",
            Some(options),
        );
        if status != 200 {
            return (status, options);
        }
        let mut body = key.registration(&options);
        if let Some(code) = code {
            body["bootstrap_code"] = json!(code);
        }
        if let Some(registered) = assertion_from {
            let (status, issued) = call(
                api,
                "POST",
                "/owner/presence/challenge",
                Some(json!({"purpose": "register_presence_credential", "binding": key.binding()})),
            );
            assert_eq!(status, 200, "{issued}");
            body["owner_presence"] = registered.assertion(issued["challenge"].as_str().unwrap());
        }
        call(api, "POST", "/owner/presence/register", Some(body))
    }

    /// A challenge for `approve_reflection` with these approval values and Task.
    fn challenge(api: &HostApi, task_id: &str, approval: &Value) -> String {
        let mut binding = approval.clone();
        binding["task_id"] = json!(task_id);
        let (status, answer) = call(
            api,
            "POST",
            "/owner/presence/challenge",
            Some(json!({"purpose": "approve_reflection", "binding": binding})),
        );
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["user_verification"], "required");
        answer["challenge"].as_str().unwrap().to_string()
    }

    fn approve(
        api: &HostApi,
        task_id: &str,
        approval: &Value,
        assertion: Option<Value>,
    ) -> (u16, Value) {
        let mut body = approval.clone();
        if let Some(assertion) = assertion {
            body["owner_presence"] = assertion;
        }
        call(
            api,
            "POST",
            &format!("/tasks/{task_id}/approve"),
            Some(body),
        )
    }

    fn refusal(answer: &(u16, Value)) -> (u16, &str, &str) {
        (
            answer.0,
            answer.1["error"].as_str().unwrap_or(""),
            answer.1["detail"].as_str().unwrap_or(""),
        )
    }

    fn git(repository: &Path, args: &[&str]) -> String {
        let output = Command::new("/usr/bin/git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "init.templateDir=",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "maintenance.auto=false",
            ])
            .args(args)
            .current_dir(repository)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/var/empty")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Presence Fixture")
            .env("GIT_AUTHOR_EMAIL", "presence@example.invalid")
            .env("GIT_COMMITTER_NAME", "Presence Fixture")
            .env("GIT_COMMITTER_EMAIL", "presence@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn tiny() -> runner::RunnerConfig {
        runner::RunnerConfig {
            storage: StorageBudget {
                min_free_bytes: 1,
                slot_scratch_bytes: 1,
            },
            ..Default::default()
        }
    }

    /// A disposable repository whose explicit_patch Task reaches review with a
    /// real verification, served by a host API on 127.0.0.1:12081.
    struct Review {
        _temp: TempDir,
        repository: PathBuf,
        store: Arc<FileTaskStore>,
        api: HostApi,
    }

    impl Review {
        fn new(required: bool) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let repository = root.join("repository");
            fs::create_dir(&repository).unwrap();
            fs::write(repository.join("calculator.py"), "answer = 1\n").unwrap();
            fs::write(
                repository.join("verify.py"),
                "import runpy\nassert runpy.run_path('calculator.py')['answer'] == 2\n",
            )
            .unwrap();
            git(&repository, &["init", "--quiet"]);
            git(&repository, &["add", "--", "calculator.py", "verify.py"]);
            git(
                &repository,
                &["commit", "--quiet", "-m", "fixture baseline"],
            );
            let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
            let api = HostApi::new(
                store.clone(),
                &repository,
                "127.0.0.1:12081".parse().unwrap(),
            )
            .unwrap()
            .with_runner(tiny())
            .with_owner_presence_required(required);
            Self {
                _temp: temp,
                repository,
                store,
                api,
            }
        }

        /// Submits a Task over HTTP, runs it to review and returns the exact
        /// approval of that review.
        fn review(&self, request_id: &str) -> (TaskSnapshotV1, Value) {
            self.review_of(request_id, "answer = 2")
        }

        /// The same with the line the Task changes the answer to.
        fn review_of(&self, request_id: &str, line: &str) -> (TaskSnapshotV1, Value) {
            let body = json!({
                "schema": "kagiroi.task.create.v2", "request_id": request_id,
                "intent": "Fix arithmetic", "service": "calculator",
                "source": {"repository": self.repository, "commit": git(&self.repository, &["rev-parse", "HEAD"])},
                "work": {"kind": "explicit_patch", "allowed_paths": ["calculator.py"],
                         "proposal_diff": format!("diff --git a/calculator.py b/calculator.py\n--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+{line}\n"),
                         "verification": {"program": PYTHON, "args": ["-I", "-S", "-B", "verify.py"]},
                         "expected_failure_exit": 1},
                "budget": {"max_wall_time_ms": 60000, "max_output_bytes": 262144,
                           "max_steps": runner::EXPLICIT_PATCH_STEPS + runner::REFLECTION_STEPS, "max_attempts": 1},
            });
            let (status, accepted) = call(&self.api, "POST", "/tasks", Some(body));
            assert_eq!(status, 202, "{accepted}");
            let id = accepted["task"]["task_id"].as_str().unwrap().to_string();
            let review = runner::run_task_with(&self.store, &id, &tiny()).unwrap();
            assert_eq!(review.state, TaskState::AwaitingApproval, "{review:#?}");
            let artifact = runner::artifacts(&self.store, &id)
                .unwrap()
                .into_iter()
                .find(|artifact| artifact.name == "review.diff")
                .unwrap();
            let approval = json!({"approved_sequence": review.sequence, "review_diff_sha256": artifact.sha256,
                                  "source_commit": review.request.source.commit,
                                  "target_branch": format!("kagiroi/{request_id}")});
            (review, approval)
        }

        /// Nothing was approved: same record, no approval event, no branch.
        fn unchanged(&self, review: &TaskSnapshotV1, approval: &Value) {
            let now = self.store.load(&review.task_id).unwrap();
            assert_eq!(
                (now.sequence, now.state),
                (review.sequence, TaskState::AwaitingApproval)
            );
            assert!(
                !now.events
                    .iter()
                    .any(|event| matches!(event.payload, TaskEventV1::ApprovalGranted { .. }))
            );
            assert!(!runner::reflection_ready(&now));
            let branch = format!("refs/heads/{}", approval["target_branch"].as_str().unwrap());
            let found = Command::new("/usr/bin/git")
                .args(["rev-parse", "--verify", "--quiet", &branch])
                .current_dir(&self.repository)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            assert!(!found.status.success(), "{branch} must not exist");
        }

        fn granted(&self, task_id: &str) -> Value {
            self.store
                .load(task_id)
                .unwrap()
                .events
                .iter()
                .find_map(|event| match &event.payload {
                    TaskEventV1::ApprovalGranted { approval } => Some(approval.clone()),
                    _ => None,
                })
                .expect("an approval event")
        }
    }

    /// A36 (core): with presence required, a process that sends the four
    /// correct approval values to the loopback API is refused and nothing
    /// changes; with a passkey assertion bound to exactly those values the
    /// approval is recorded with its presence record and the reflection runs.
    #[test]
    fn a36_exact_values_without_presence_do_not_approve_and_a_verified_passkey_does() {
        let fixture = Review::new(true);
        let key = Passkey::new(3);
        let registered = register(&fixture.api, &key, None);
        assert_eq!(registered.0, 200, "{}", registered.1);
        let (review, approval) = fixture.review("a36-core");
        for host in ["127.0.0.1:12081", "localhost:12081"] {
            let mut bare = request(
                "POST",
                &format!("/tasks/{}/approve", review.task_id),
                Some(approval.clone()),
            );
            bare.headers.insert("host".into(), host.into());
            let response = fixture.api.handle(&bare);
            let answer: Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                refusal(&(response.status, answer.clone())),
                (
                    409,
                    "presence_required",
                    "owner_presence_assertion_required"
                ),
                "{answer}"
            );
        }
        // A refused approval never starts the reflection.
        let still = runner::reflect_task(&fixture.store, &review.task_id).unwrap();
        assert_eq!(still.sequence, review.sequence);
        fixture.unchanged(&review, &approval);

        let issued = challenge(&fixture.api, &review.task_id, &approval);
        let assertion = key.assertion(&issued);
        let (status, answer) = approve(
            &fixture.api,
            &review.task_id,
            &approval,
            Some(assertion.clone()),
        );
        assert_eq!(status, 202, "{answer}");
        assert_eq!(answer["task"]["state"], "applying");
        let granted = fixture.granted(&review.task_id);
        assert_eq!(
            granted["authorization_mode"],
            "exact_local_operator_approval_with_owner_presence"
        );
        assert_eq!(granted["target_branch"], approval["target_branch"]);
        let expected_binding = format!(
            r#"{{"purpose":"approve_reflection","binding":{{"task_id":"{}","approved_sequence":{},"review_diff_sha256":"{}","source_commit":"{}","target_branch":"{}"}}}}"#,
            review.task_id,
            review.sequence,
            approval["review_diff_sha256"].as_str().unwrap(),
            approval["source_commit"].as_str().unwrap(),
            approval["target_branch"].as_str().unwrap()
        );
        assert_eq!(
            granted["owner_presence"],
            json!({
            "schema": "kagiroi.owner_presence.v1", "kind": "webauthn", "user_verified": true,
            "credential_id_sha256": hex(&digest(&key.id)),
            "challenge_sha256": hex(&digest(&base64url_decode(&issued).unwrap())),
            "purpose": "approve_reflection", "binding_sha256": hex(&digest(expected_binding.as_bytes())),
            "authenticator_attachment": "platform"})
        );
        // Neither the raw assertion nor any part of it is kept.
        let log = fs::read_to_string(
            fixture
                .store
                .task_dir(&review.task_id)
                .unwrap()
                .join("events.log"),
        )
        .unwrap();
        for part in [
            "signature",
            "client_data_json",
            "authenticator_data",
            "credential_id",
        ] {
            assert!(!log.contains(assertion[part].as_str().unwrap()), "{part}");
        }
        // The reflection runs exactly as after an approval without presence.
        let done = runner::reflect_task(&fixture.store, &review.task_id).unwrap();
        assert_eq!(done.state, TaskState::Completed, "{done:#?}");
        assert_eq!(
            git(
                &fixture.repository,
                &["rev-parse", "refs/heads/kagiroi/a36-core"]
            ),
            done.evidence.last().unwrap()["commit"].as_str().unwrap()
        );
    }

    /// A32 (approval side): an assertion made for another sequence, digest,
    /// commit, branch or Task and a reused one are refused and change nothing; a
    /// fresh assertion for the exact values is still accepted afterwards.
    #[test]
    fn a32_assertions_for_other_values_reused_or_expired_change_nothing() {
        let fixture = Review::new(true);
        let key = Passkey::new(4);
        assert_eq!(register(&fixture.api, &key, None).0, 200);
        let (review, approval) = fixture.review("a32-binding");
        let id = review.task_id.clone();
        let other_task = format!("task-{}", "0".repeat(64));
        for (task, field, other) in [
            (&id, "approved_sequence", json!(review.sequence + 1)),
            (&id, "review_diff_sha256", json!("0".repeat(64))),
            (&id, "source_commit", json!("0".repeat(40))),
            (&id, "target_branch", json!("kagiroi/other-branch")),
            (
                &other_task,
                "target_branch",
                approval["target_branch"].clone(),
            ),
        ] {
            let mut signed = approval.clone();
            signed[field] = other;
            let issued = challenge(&fixture.api, task, &signed);
            let answer = approve(&fixture.api, &id, &approval, Some(key.assertion(&issued)));
            assert_eq!(
                refusal(&answer),
                (409, "presence_invalid", "binding_mismatch"),
                "{task} {field}"
            );
            fixture.unchanged(&review, &approval);
        }
        // A verified assertion sent with other values: refused, and consumed.
        let issued = challenge(&fixture.api, &id, &approval);
        let assertion = key.assertion(&issued);
        let mut changed = approval.clone();
        changed["target_branch"] = json!("kagiroi/changed");
        for (values, detail) in [
            (&changed, "binding_mismatch"),
            (&approval, "challenge_unknown_or_used"),
        ] {
            let answer = approve(&fixture.api, &id, values, Some(assertion.clone()));
            assert_eq!(refusal(&answer), (409, "presence_invalid", detail));
        }
        fixture.unchanged(&review, &approval);
        // None of the refusals used up the review.
        let issued = challenge(&fixture.api, &id, &approval);
        let (status, answer) = approve(&fixture.api, &id, &approval, Some(key.assertion(&issued)));
        assert_eq!(status, 202, "{answer}");
    }

    /// Without the requirement a v2 approval works exactly as before, and an
    /// assertion that is given is still verified.
    #[test]
    fn without_the_requirement_an_approval_is_unchanged_and_a_given_assertion_is_verified() {
        let fixture = Review::new(false);
        let key = Passkey::new(5);
        assert_eq!(register(&fixture.api, &key, None).0, 200);
        let (review, approval) = fixture.review("optional-presence");
        let issued = challenge(&fixture.api, &review.task_id, &approval);
        let mut forged = key.assertion(&issued);
        forged["signature"] = json!(base64url_encode(&[
            0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01
        ]));
        let answer = approve(&fixture.api, &review.task_id, &approval, Some(forged));
        assert_eq!(
            refusal(&answer),
            (409, "presence_invalid", "signature_invalid")
        );
        fixture.unchanged(&review, &approval);
        let (status, answer) = approve(&fixture.api, &review.task_id, &approval, None);
        assert_eq!(status, 202, "{answer}");
        let granted = fixture.granted(&review.task_id);
        assert_eq!(
            granted["authorization_mode"],
            "exact_local_operator_approval"
        );
        assert!(granted.get("owner_presence").is_none());
    }

    /// `GET /integration` over real records: two accepted Tasks whose branches
    /// each fit HEAD and collide, and two open ones that may write the same
    /// file. It changes nothing, and answers only this page's own requests.
    #[test]
    fn the_integration_view_reads_the_accepted_branches_and_open_scopes() {
        let fixture = Review::new(false);
        let mut ids = Vec::new();
        for (name, line) in [("first", "answer = 2"), ("second", "answer = 1 + 1")] {
            let (review, approval) = fixture.review_of(name, line);
            let id = review.task_id;
            assert_eq!(approve(&fixture.api, &id, &approval, None).0, 202);
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            runner::dispatch_reflection_with_stop(&fixture.store, &id, &stop, false).unwrap();
            assert_eq!(fixture.store.load(&id).unwrap().state, TaskState::Completed);
            ids.push(id);
        }
        let open = ["third", "fourth"].map(|name| fixture.review(name).0.task_id);
        let refs = || git(&fixture.repository, &["for-each-ref"]);
        let objects = || git(&fixture.repository, &["count-objects", "-v"]);
        let before = (refs(), objects());
        let (status, answer) = call(&fixture.api, "GET", "/integration", None);
        assert_eq!(status, 200, "{answer}");
        assert_eq!((refs(), objects()), before);
        let view = &answer["integration"];
        assert_eq!(view["schema"], "kagiroi.task.integration_view.v1");
        assert_eq!(view["status"], "checked", "{view:#}");
        let rows = view["branches"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{view:#}");
        for ((row, id), name) in rows.iter().zip(&ids).zip(["first", "second"]) {
            assert_eq!(row["task_id"], id.as_str());
            assert_eq!(row["target_ref"], format!("refs/heads/kagiroi/{name}"));
            assert_eq!(row["ref_commit"], row["commit"]);
            assert_eq!(row["base"], view["head"]["commit"]);
            assert_eq!(row["state"], "fits_head");
        }
        assert_eq!(view["together"]["tasks"], json!([ids[0]]));
        let left = &view["together"]["left_out"];
        assert_eq!(left.as_array().unwrap().len(), 1);
        assert_eq!(left[0]["task_id"], ids[1].as_str());
        assert_eq!(left[0]["collides_with"]["task_id"], ids[0].as_str());
        assert_eq!(left[0]["paths"], json!(["calculator.py"]));
        // The ended ones are no longer open.
        let pairs = &view["overlaps"]["pairs"];
        assert_eq!(view["overlaps"]["pairs_total"], 1, "{pairs}");
        assert_eq!(pairs[0]["places"], json!(["calculator.py"]));
        let tasks = pairs[0]["tasks"].as_array().unwrap();
        assert!(open.iter().all(|id| tasks.contains(&json!(id))));

        assert_eq!(call(&fixture.api, "GET", "/integration?x=1", None).0, 400);
        assert_eq!(
            call(&fixture.api, "POST", "/integration", Some(json!({}))).0,
            405
        );
        for (header, value) in [
            ("origin", "http://attacker.example"),
            ("host", "attacker.example:12081"),
            ("sec-fetch-site", "cross-site"),
        ] {
            let mut foreign = request("GET", "/integration", None);
            foreign.headers.insert(header.into(), value.into());
            assert_eq!(fixture.api.handle(&foreign).status, 403, "{header}");
        }
        let (_, description) = call(&fixture.api, "GET", "/api", None);
        let listed = description["endpoints"].as_array().unwrap();
        assert!(listed.iter().any(|entry| entry["path"] == "/integration"));
    }

    /// Registration is open only while no passkey is registered. A further key
    /// needs an assertion of a registered one, made for exactly this ID and
    /// public key (#445 review); no answer shows an ID or key.
    #[test]
    fn registration_is_open_only_until_a_passkey_exists() {
        let fixture = Fixture::new();
        let presence = || call(&fixture.api, "GET", "/owner/presence", None).1;
        assert_eq!(presence()["initial_registration_open"], true);
        for (method, target, refusal) in [
            ("GET", "/owner/presence/register/options", 405),
            ("GET", "/owner/presence/other", 404),
            ("GET", "/owner/presence?view=1", 400),
        ] {
            assert_eq!(
                call(&fixture.api, method, target, None).0,
                refusal,
                "{target}"
            );
        }
        let first = Passkey::new(6);
        let second = Passkey::new(7);
        assert_eq!(register(&fixture.api, &first, None).0, 200);
        let refused = register(&fixture.api, &second, None);
        assert_eq!(
            refusal(&refused),
            (
                409,
                "presence_required",
                "registered_credential_presence_required"
            )
        );
        let post = |target: &str, body: Value| call(&fixture.api, "POST", target, Some(body));
        let (status, options) = post("/owner/presence/register/options", json!({}));
        assert_eq!(status, 200, "{options}");
        let mut body = second.registration(&options);
        let mut other_key = second.binding();
        other_key["public_key_spki_sha256"] = json!(hex(&digest(&Passkey::new(8).spki())));
        let (status, issued) = post(
            "/owner/presence/challenge",
            json!({"purpose": "register_presence_credential", "binding": other_key}),
        );
        assert_eq!(status, 200, "{issued}");
        body["owner_presence"] = first.assertion(issued["challenge"].as_str().unwrap());
        assert_eq!(
            refusal(&post("/owner/presence/register", body)),
            (409, "presence_invalid", "binding_mismatch")
        );
        let added = register(&fixture.api, &second, Some(&first));
        assert_eq!(added.0, 200, "{}", added.1);
        let after = presence();
        assert_eq!(after["initial_registration_open"], false);
        let registered = after["credentials"].as_array().unwrap();
        assert_eq!(registered.len(), 2, "{after}");
        for (shown, key) in registered.iter().zip([&first, &second]) {
            assert_eq!(shown["credential_id_sha256"], hex(&digest(&key.id)));
            assert!(!after.to_string().contains(&base64url_encode(&key.id)));
        }
        assert!(!after.to_string().contains("spki"));
    }

    /// Item 1 (#445 review): with [::1]:<port> held by another socket (the
    /// address a browser tries first for http://localhost:<port>), a server
    /// whose approvals use passkeys (required, or one registered) does not
    /// start; one that uses none starts with passkey registration closed.
    #[test]
    fn a_server_whose_ipv6_loopback_port_is_taken_refuses_to_start_in_presence_mode() {
        let (_temp, root) = server_root();
        // This test's own socket is the other holder.
        let (address, listener, _squatter) = loopback_listeners();
        let held = "loopback_ipv6_port_held_by_another_process";
        let required = HostServerConfig {
            require_presence_for_all_approvals: true,
            ..server_config(&root, address, 1)
        };
        let ours = listener.try_clone().unwrap();
        assert_eq!(serve_on(required, ours, None), Err(held.to_string()));
        // Neither required nor registered: it starts and registers no passkey.
        let plain = server_config(&root, address, 2);
        let ours = listener.try_clone().unwrap();
        let server = thread::spawn(move || serve_on(plain, ours, None));
        let (status, presence) = http_json(address, "GET", "/owner/presence", None);
        assert_eq!(status, 200, "{presence}");
        assert_eq!(presence["registration_closed"], held);
        assert_eq!(presence["initial_registration_open"], false);
        let answer = http_json(
            address,
            "POST",
            "/owner/presence/register/options",
            Some(&json!({"bootstrap_code": "ABCDEFGH"})),
        );
        assert_eq!(
            refusal(&answer),
            (409, "presence_registration_closed", held)
        );
        assert_eq!(server.join().unwrap(), Ok(()));
        // A registered passkey.
        let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
        let repository = root.join("repository");
        let api = HostApi::new(store, &repository, "127.0.0.1:12081".parse().unwrap()).unwrap();
        assert_eq!(register(&api, &Passkey::new(23), None).0, 200);
        drop(api);
        assert_eq!(
            serve_on(server_config(&root, address, 1), listener, None),
            Err(held.to_string())
        );
    }

    const SERVE_ROOT: &str = "KAGIROI_PRESENCE_SERVE_ROOT";
    const SERVE_REQUESTS: &str = "KAGIROI_PRESENCE_SERVE_REQUESTS";
    const SERVE_TEST: &str = "owner_presence::the_first_passkey_code_is_shown_only_on_the_terminal_that_started_the_server";
    const CODE_LINE: &str = "登録コード    ";

    /// A pseudo-terminal: the side this process reads and the side a child
    /// writes as its standard error.
    fn pseudo_terminal() -> (fs::File, fs::File) {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty writes two new descriptors on success; each is then
        // owned by exactly one File.
        unsafe {
            assert_eq!(
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                0,
                "openpty"
            );
            for descriptor in [master, slave] {
                assert_ne!(libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC), -1);
            }
            (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
        }
    }

    /// `serve` in a child process (this test binary) whose standard error is
    /// a terminal or a pipe. Its records are its standard output's when a
    /// person reads its standard error, else its standard error's. Lines
    /// arrive one by one; `finish` waits for it and returns what was read
    /// from standard error and from standard output.
    struct ServerChild {
        process: std::process::Child,
        lines: mpsc::Receiver<String>,
        records: mpsc::Receiver<String>,
        seen: Vec<String>,
        readers: [thread::JoinHandle<Vec<String>>; 2],
    }

    /// The lines of `source` as they come, and all of them once it ends.
    fn line_reader(
        mut source: Box<dyn Read + Send>,
    ) -> (mpsc::Receiver<String>, thread::JoinHandle<Vec<String>>) {
        let (sender, lines) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut pending = Vec::new();
            let mut all = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                // A terminal's reading side fails (EIO) once the child's
                // side is closed; a pipe reads 0.
                let read = match source.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                pending.extend_from_slice(&buffer[..read]);
                while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    let line = String::from_utf8_lossy(&line)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    let _ = sender.send(line.clone());
                    all.push(line);
                }
            }
            if !pending.is_empty() {
                all.push(String::from_utf8_lossy(&pending).into_owned());
            }
            all
        });
        (lines, reader)
    }

    impl ServerChild {
        fn start(
            root: &Path,
            listeners: (TcpListener, TcpListener),
            requests: usize,
            terminal: bool,
        ) -> Self {
            let (master, slave) = if terminal {
                let (master, slave) = pseudo_terminal();
                (Some(master), Some(slave))
            } else {
                (None, None)
            };
            let mut process = {
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args(["--exact", SERVE_TEST, "--nocapture", "--test-threads=1"])
                    .env_clear()
                    .env(SERVE_ROOT, root)
                    .env(SERVE_REQUESTS, requests.to_string())
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(slave.map_or_else(Stdio::piped, Stdio::from));
                // The listeners, held since their port was chosen, at
                // descriptors 3 and 4 of the child (moved above 100 first,
                // so neither overwrites the other; dup2 clears
                // close-on-exec).
                let (v4, v6) = (listeners.0.as_raw_fd(), listeners.1.as_raw_fd());
                unsafe {
                    command.pre_exec(move || {
                        let (high4, high6) = (
                            libc::fcntl(v4, libc::F_DUPFD_CLOEXEC, 100),
                            libc::fcntl(v6, libc::F_DUPFD_CLOEXEC, 100),
                        );
                        if high4 < 0
                            || high6 < 0
                            || libc::dup2(high4, 3) < 0
                            || libc::dup2(high6, 4) < 0
                        {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                // Dropping the command closes this process's copy of the
                // child's side, so the terminal ends when the child does.
                let child = command.spawn().unwrap();
                drop(listeners);
                child
            };
            let source: Box<dyn Read + Send> = match master {
                Some(master) => Box::new(master),
                None => Box::new(process.stderr.take().unwrap()),
            };
            let output: Box<dyn Read + Send> = Box::new(process.stdout.take().unwrap());
            let (lines, errors) = line_reader(source);
            let (records, outputs) = line_reader(output);
            let (lines, records) = if terminal {
                (lines, records)
            } else {
                (records, lines)
            };
            Self {
                process,
                lines,
                records,
                seen: Vec::new(),
                readers: [errors, outputs],
            }
        }

        /// The first line of standard error that `wanted` accepts, within 30
        /// seconds.
        fn line(&mut self, wanted: impl Fn(&str) -> bool) -> String {
            Self::first(&self.lines, &mut self.seen, wanted)
        }

        /// The first record of `schema`.
        fn record(&mut self, schema: &str) -> Value {
            let name = format!("\"{schema}\"");
            let line = Self::first(&self.records, &mut self.seen, |line| line.contains(&name));
            let record = line.find('{').map_or("", |start| &line[start..]);
            serde_json::from_str(record).unwrap_or_else(|error| panic!("{error}: {line}"))
        }

        fn first(
            lines: &mpsc::Receiver<String>,
            seen: &mut Vec<String>,
            wanted: impl Fn(&str) -> bool,
        ) -> String {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match lines.recv_timeout(left) {
                    Ok(line) if wanted(&line) => return line,
                    Ok(line) => seen.push(line),
                    Err(error) => panic!("no such line ({error}); seen: {seen:#?}"),
                }
            }
        }

        fn finish(mut self) -> [Vec<String>; 2] {
            let status = self.process.wait().unwrap();
            let all = self.readers.map(|reader| reader.join().unwrap());
            assert!(status.success(), "{status}: {all:#?}");
            all
        }
    }

    /// The files under `root` whose bytes contain `needle`.
    fn files_containing(root: &Path, needle: &[u8]) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).unwrap() {
                let path = entry.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                if metadata.is_dir() {
                    pending.push(path);
                } else if metadata.is_file()
                    && fs::read(&path)
                        .unwrap()
                        .windows(needle.len())
                        .any(|window| window == needle)
                {
                    found.push(path);
                }
            }
        }
        found
    }

    /// Items 1 and 2 (#445 review), end to end: a server started with its
    /// standard error on a terminal shows the first passkey's one-time code
    /// there and nowhere else (no other line, no file, no answer), and a browser
    /// on http://localhost:<port> (which tries ::1 first) registers the first
    /// passkey with it. A server whose standard error is a pipe issues no code.
    #[test]
    fn the_first_passkey_code_is_shown_only_on_the_terminal_that_started_the_server() {
        if let Ok(root) = std::env::var(SERVE_ROOT) {
            // The listeners the parent chose and held, inherited at 3 and 4.
            let (listener, listener6) =
                unsafe { (TcpListener::from_raw_fd(3), TcpListener::from_raw_fd(4)) };
            let requests = std::env::var(SERVE_REQUESTS).unwrap().parse().unwrap();
            let config = server_config(Path::new(&root), listener.local_addr().unwrap(), requests);
            // As the server binary starts it.
            codex_app_server::host::end_on_signals();
            assert_eq!(serve_on(config, listener, Some(listener6)), Ok(()));
            return;
        }
        let options = "/owner/presence/register/options";
        for terminal in [true, false] {
            let (_temp, root) = server_root();
            let (v4, listener, listener6) = loopback_listeners();
            let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, v4.port()));
            let localhost = format!("localhost:{}", v4.port());
            let requests = if terminal { 5 } else { 1 };
            let mut server = ServerChild::start(&root, (listener, listener6), requests, terminal);
            let started = server.record("kagiroi.task.host_server.v1");
            let send = |method: &str, target: &str, body: Option<&Value>| {
                http_via(v6, &localhost, method, target, body)
            };
            if !terminal {
                assert_eq!(
                    started["first_passkey_code"],
                    "not_shown_standard_error_is_not_a_terminal"
                );
                let answer = send(
                    "POST",
                    options,
                    Some(&json!({"bootstrap_code": "ABCDEFGH"})),
                );
                assert_eq!(
                    refusal(&answer),
                    (
                        409,
                        "presence_bootstrap_unavailable",
                        "bootstrap_code_not_issued_in_this_server_start"
                    )
                );
                for lines in server.finish() {
                    assert!(
                        !lines.iter().any(|line| line.contains(CODE_LINE)),
                        "{lines:#?}"
                    );
                }
                continue;
            }
            assert_eq!(started["first_passkey_code"], "shown_on_terminal");
            let line = server.line(|line| line.starts_with(CODE_LINE));
            let shown = line[CODE_LINE.len()..]
                .split('（')
                .next()
                .unwrap()
                .to_string();
            let code = shown.replace('-', "");
            assert!(shown.len() == 9 && code.len() == 8, "{line}");
            let mut key = Passkey::new(25);
            key.origin = format!("http://{localhost}");
            let (_, before) = send("GET", "/owner/presence", None);
            assert_eq!(before["initial_registration_open"], true);
            assert_eq!(
                refusal(&send("POST", options, Some(&json!({})))),
                (
                    409,
                    "presence_bootstrap_required",
                    "bootstrap_code_required"
                )
            );
            let (status, issued) = send("POST", options, Some(&json!({"bootstrap_code": code})));
            assert_eq!(status, 200, "{issued}");
            let mut body = key.registration(&issued);
            body["bootstrap_code"] = json!(code);
            let (status, registered) = send("POST", "/owner/presence/register", Some(&body));
            assert_eq!(status, 200, "{registered}");
            // Spent: a passkey is registered.
            let (_, after) = send("GET", "/owner/presence", None);
            assert_eq!(after["initial_registration_open"], false);
            let [terminal, records] = server.finish();
            assert_eq!(
                terminal.iter().filter(|line| line.contains(&shown)).count(),
                1,
                "{terminal:#?}"
            );
            for needle in [&code, &shown] {
                for answer in [&before, &issued, &registered, &after] {
                    assert!(!answer.to_string().contains(needle), "{answer}");
                }
                assert!(
                    !records.iter().any(|line| line.contains(needle)),
                    "{records:#?}"
                );
                assert_eq!(
                    files_containing(&root, needle.as_bytes()),
                    Vec::<PathBuf>::new()
                );
            }
            assert!(
                !terminal.iter().any(|line| line.contains(&code)),
                "{terminal:#?}"
            );
        }
    }

    /// T0: an interrupt or a termination ends the server in order: it stops
    /// accepting, its workers end, its last record is written and it exits
    /// with success, long before its time and its requests are used up.
    #[test]
    fn an_interrupt_ends_the_server_in_order() {
        for signal in [libc::SIGINT, libc::SIGTERM] {
            let (_temp, root) = server_root();
            let (_, listener, listener6) = loopback_listeners();
            let mut server = ServerChild::start(&root, (listener, listener6), 1000, true);
            server.line(|line| line.starts_with(CODE_LINE));
            let began = Instant::now();
            let pid = i32::try_from(server.process.id()).unwrap();
            // SAFETY: the test's own child, not reaped yet.
            assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
            server.record("kagiroi.task.maintenance_pass.v1");
            let [_, records] = server.finish();
            assert!(began.elapsed() < Duration::from_secs(20));
            assert!(
                records
                    .iter()
                    .any(|line| line.contains("\"server_shutdown\"")),
                "{records:#?}"
            );
        }
    }

    /// Item 8 (#445 review): an approval granted without a passkey while none
    /// was required is held once the server requires one for every approval:
    /// not reflected until the owner confirms exactly the recorded values with a
    /// passkey. The confirmation counts only as made with a registered passkey;
    /// the reflection keeps it, and the approval stays as it was granted.
    #[test]
    fn an_approval_without_presence_is_held_once_presence_is_required() {
        let fixture = Review::new(false);
        let (review, approval) = fixture.review("held-confirm");
        let id = review.task_id.clone();
        let (status, answer) = approve(&fixture.api, &id, &approval, None);
        assert_eq!(status, 202, "{answer}");
        let required = HostApi::new(
            fixture.store.clone(),
            &fixture.repository,
            "127.0.0.1:12081".parse().unwrap(),
        )
        .unwrap()
        .with_runner(tiny())
        .with_owner_presence_required(true);
        let key = Passkey::new(26);
        assert_eq!(register(&required, &key, None).0, 200);
        let hold = |api: &HostApi| {
            call(api, "GET", &format!("/tasks/{id}"), None).1["reflection_hold"]["reason"].clone()
        };
        assert_eq!(hold(&fixture.api), Value::Null);
        assert_eq!(hold(&required), "approval_without_owner_presence");
        // The runtime holds it under its own run lock as well.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        assert_eq!(
            runner::dispatch_reflection_with_stop(&fixture.store, &id, &stop, true).unwrap_err(),
            kagiroi_task_runtime::model::TaskError::Rejected(
                "reflection_held_approval_without_owner_presence".into()
            )
        );
        // Only a passkey for exactly the recorded values confirms it.
        let mut changed = approval.clone();
        changed["target_branch"] = json!("kagiroi/held-other");
        let issued = challenge(&required, &id, &changed);
        assert_eq!(
            approve(&required, &id, &changed, Some(key.assertion(&issued))).1["error"],
            "held_reflection_values_mismatch"
        );
        assert_eq!(
            refusal(&approve(&required, &id, &approval, None)),
            (
                409,
                "presence_required",
                "owner_presence_assertion_required"
            )
        );
        assert_eq!(hold(&required), "approval_without_owner_presence");
        let issued = challenge(&required, &id, &approval);
        let (status, confirmed) = approve(&required, &id, &approval, Some(key.assertion(&issued)));
        assert_eq!(status, 202, "{confirmed}");
        assert_eq!(hold(&required), Value::Null);
        // The same file naming a passkey that is not registered confirms
        // nothing; restored, it does again.
        let file = fixture
            .store
            .task_dir(&id)
            .unwrap()
            .join("owner-presence-confirmation.json");
        let kept = fs::read(&file).unwrap();
        let mut forged: Value = serde_json::from_slice(&kept).unwrap();
        forged["owner_presence"]["credential_id_sha256"] = json!("0".repeat(64));
        fs::write(&file, forged.to_string()).unwrap();
        assert_eq!(hold(&required), "approval_without_owner_presence");
        fs::write(&file, &kept).unwrap();
        runner::dispatch_reflection_with_stop(&fixture.store, &id, &stop, true).unwrap();
        let done = fixture.store.load(&id).unwrap();
        assert_eq!(done.state, TaskState::Completed, "{done:#?}");
        assert_eq!(
            done.evidence.last().unwrap()["owner_presence_confirmation"]["owner_presence"],
            confirmed["owner_presence"]
        );
        assert!(fixture.granted(&id).get("owner_presence").is_none());
    }

    /// Item 6 (#445 second review): while passkeys are in use, every address
    /// `localhost` resolves to must be one the server holds; otherwise the
    /// server does not start, and without passkeys it closes registration.
    #[test]
    fn localhost_must_resolve_only_to_addresses_the_server_holds() {
        use codex_app_server::host::{
            LOCALHOST_UNHELD, LOCALHOST_UNRESOLVED, localhost_origin_decision,
            unheld_localhost_addresses,
        };
        let listen: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let at = |text: &str| -> SocketAddr { text.parse().unwrap() };
        let usual = [at("127.0.0.1:8080"), at("[::1]:8080")];
        let none: &[String] = &[];
        for ipv6 in ["held", "unavailable_on_host"] {
            assert!(unheld_localhost_addresses(listen, ipv6, &usual).is_empty());
        }
        assert!(
            unheld_localhost_addresses(listen, "held", &[at("[::ffff:127.0.0.1]:8080")]).is_empty()
        );
        let legacy = SocketAddr::V6(std::net::SocketAddrV6::new(
            "fe80::1".parse().unwrap(),
            8080,
            0,
            1,
        ));
        for (extra, shown) in [
            (legacy, "fe80::1%1"),
            (at("127.0.1.1:8080"), "127.0.1.1"),
            (at("192.168.1.20:8080"), "192.168.1.20"),
        ] {
            let unheld = unheld_localhost_addresses(listen, "held", &[usual[0], usual[1], extra]);
            assert_eq!(unheld, vec![shown.to_string()]);
            assert_eq!(
                localhost_origin_decision("held", Some(&unheld), true),
                Err(LOCALHOST_UNHELD)
            );
            assert_eq!(
                localhost_origin_decision("held", Some(&unheld), false),
                Ok(Some(LOCALHOST_UNHELD))
            );
        }
        let squatted = "loopback_ipv6_port_held_by_another_process";
        assert_eq!(
            unheld_localhost_addresses(listen, squatted, &usual),
            vec!["::1".to_string()]
        );
        assert_eq!(
            localhost_origin_decision("held", Some(none), true),
            Ok(None)
        );
        assert_eq!(
            localhost_origin_decision("held", None, true),
            Err(LOCALHOST_UNRESOLVED)
        );
        assert_eq!(
            localhost_origin_decision("held", None, false),
            Ok(Some(LOCALHOST_UNRESOLVED))
        );
        assert_eq!(
            localhost_origin_decision(squatted, Some(none), true),
            Err(squatted)
        );
    }

    const PROBE_ADDRESS: &str = "KAGIROI_PRESENCE_PROBE_ADDRESS";
    const PROBE_TASK: &str = "KAGIROI_PRESENCE_PROBE_TASK";
    const PROBE_TEST: &str =
        "owner_presence::a36_a_seatbelt_child_cannot_reach_the_loopback_approval_entrance";

    /// The child side of the isolation test: connect to the server and send
    /// the approval values without presence, then print what happened.
    fn probe(address: &str, task_id: &str) {
        let result = match TcpStream::connect(address) {
            Err(error) => json!({"connected": false, "os_error": error.raw_os_error()}),
            Ok(mut stream) => {
                let body = json!({"approved_sequence": 1, "review_diff_sha256": "a".repeat(64),
                                  "source_commit": "a".repeat(40), "target_branch": "kagiroi/probe"})
                .to_string();
                write!(stream,
                    "POST /tasks/{task_id}/approve HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()).unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).unwrap();
                let (head, body) = response.split_once("\r\n\r\n").unwrap();
                let answer: Value = serde_json::from_str(body).unwrap();
                json!({"connected": true, "status": head.split(' ').nth(1), "error": answer["error"]})
            }
        };
        println!("PRESENCE_PROBE {result}");
    }

    /// A36 (isolation): a child inside the Seatbelt profile family the runtime
    /// gives agent and verification commands (deny by default, no network
    /// rule) cannot connect to the host API's loopback port: connect() is
    /// refused by the sandbox (EPERM). The same child outside the sandbox
    /// connects and is refused only for lack of presence. Nothing is approved.
    #[test]
    fn a36_a_seatbelt_child_cannot_reach_the_loopback_approval_entrance() {
        if let Ok(address) = std::env::var(PROBE_ADDRESS) {
            probe(&address, &std::env::var(PROBE_TASK).unwrap());
            return;
        }
        let (_temp, root) = server_root();
        let store = FileTaskStore::open(root.join("state")).unwrap();
        let mut body = Fixture::new().task("a36-isolation");
        body["source"]["repository"] = json!(root.join("repository"));
        let task = store.submit(serde_json::from_value(body).unwrap()).unwrap();
        let (address, listener, listener6) = loopback_listeners();
        let config = HostServerConfig {
            require_presence_for_all_approvals: true,
            // The readiness probe and the unsandboxed child.
            ..server_config(&root, address, 2)
        };
        let server = thread::spawn(move || serve_on(config, listener, Some(listener6)));
        let (status, health) = http_json(address, "GET", "/health", None);
        assert_eq!(status, 200, "{health}");
        let executable = std::env::current_exe().unwrap();
        let literal = format!("{:?}", executable.to_str().unwrap());
        // The family's shape (crates/kagiroi_task_runtime/src/cargo_domain.rs):
        // deny by default; exec and read only what the child needs, including
        // the read of "/" itself without which a Rust binary aborts at start;
        // no network rule at all.
        let profile = format!(
            "(version 1)\n(deny default)\n(allow process-exec (literal {literal}))\n(allow file-read* (literal {literal}) (literal \"/dev/null\") (subpath \"/System\") (subpath \"/usr/lib\"))\n(allow file-read-data (literal \"/\"))\n(allow file-read-metadata)\n(allow sysctl-read)\n"
        );
        let run = |sandboxed: bool| -> Value {
            let mut command = if sandboxed {
                let mut command = Command::new("/usr/bin/sandbox-exec");
                command.args(["-p", &profile]).arg(&executable);
                command
            } else {
                Command::new(&executable)
            };
            let output = command
                .args(["--exact", PROBE_TEST, "--nocapture", "--test-threads=1"])
                .env_clear()
                .env(PROBE_ADDRESS, address.to_string())
                .env(PROBE_TASK, &task.task_id)
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let line = stdout
                .lines()
                // libtest prints the test's name on the same line first.
                .find_map(|line| line.split_once("PRESENCE_PROBE ").map(|(_, result)| result))
                .unwrap_or_else(|| {
                    panic!(
                        "no probe result (sandboxed={sandboxed}, {}): {stdout}\n{}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr)
                    )
                });
            serde_json::from_str(line).unwrap()
        };
        let inside = run(true);
        assert_eq!(
            inside,
            json!({"connected": false, "os_error": libc::EPERM}),
            "{inside}"
        );
        let outside = run(false);
        assert_eq!(
            outside,
            json!({"connected": true, "status": "409", "error": "presence_required"}),
            "{outside}"
        );
        assert_eq!(server.join().unwrap(), Ok(()));
        let after = store.load(&task.task_id).unwrap();
        assert_eq!(after.sequence, task.sequence);
        assert!(
            !after
                .events
                .iter()
                .any(|event| matches!(event.payload, TaskEventV1::ApprovalGranted { .. }))
        );
    }
}

// ---- #444: external resident Tasks (create v4) on the owner's host API.

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// A create v4 body for the fixture's repository.
fn resident_task(fixture: &Fixture, id: &str, expires_at_unix_ms: u64) -> Value {
    json!({
        "schema": "kagiroi.task.create.v4", "request_id": id,
        "intent": "外部の住人と一緒に直す", "service": "sample",
        "source": {"repository": fixture.repository, "commit": "a".repeat(40)},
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

#[test]
fn approving_an_external_resident_task_needs_presence_and_changes_nothing() {
    let fixture = Fixture::new();
    let body = resident_task(&fixture, "resident-approve", unix_ms() + DAY_MS);
    let created = value(fixture.api.handle(&request("POST", "/tasks", Some(body))));
    let id = created["task"]["task_id"].as_str().unwrap().to_string();
    let dir = fixture.store.task_dir(&id).unwrap();
    let files = || {
        (
            fs::read(dir.join("events.log")).unwrap(),
            fs::read(dir.join("head.json")).unwrap(),
        )
    };
    let before = files();
    for body in [
        json!({"approved_sequence": 1, "review_diff_sha256": "a".repeat(64),
               "source_commit": "a".repeat(40), "target_branch": "kagiroi/resident"}),
        json!({}),
    ] {
        let response = fixture.api.handle(&request(
            "POST",
            &format!("/tasks/{id}/approve"),
            Some(body),
        ));
        assert_eq!(response.status, 409);
        assert_eq!(value(response)["error"], "presence_required");
    }
    assert_eq!(files(), before);
}
