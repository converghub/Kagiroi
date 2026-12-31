//! OAuth and MCP on the residents' listener (#448 part 2) over real HTTP:
//! these tests are the client (a browser and an MCP client), the owner
//! approves in process. Named A38 where they cover the relay's
//! acceptance: whatever relays a request, a token answers only its own
//! resource and connection, and an old request is answered from the record.

use super::*;

const REDIRECT: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
const VERIFIER: &str = "kagiroi-test-verifier-0123456789-abcdefghijklmnopqrstuvwxyz";
/// The relay's backend secret of these tests (`--resident-relay-secret-file`).
const RELAY_SECRET: &str = "relay-test-secret-0123456789-abcdefghijklmnop";

/// `Kagiroi-Relay-Source` and the proof `relay_client.py` adds to it:
/// HMAC-SHA256 (RFC 2104, written here apart from the server's) under a key
/// of the relay secret.
fn relay_headers(source: &str, secret: &str) -> String {
    let key = digest(format!("kagiroi.resident.relay_proof_key.v1\0{secret}").as_bytes());
    let (mut inner, mut outer) = ([0x36u8; 64], [0x5cu8; 64]);
    for (index, byte) in key.iter().enumerate() {
        inner[index] ^= byte;
        outer[index] ^= byte;
    }
    let message = format!("kagiroi.resident.relay_source.v1\0{source}");
    let inner = digest(&[&inner[..], message.as_bytes()].concat());
    let proof = hex(&digest(&[&outer[..], &inner[..]].concat()));
    format!("Kagiroi-Relay-Source: {source}\r\nKagiroi-Relay-Proof: {proof}\r\n")
}

/// One HTTP answer with its body as bytes (pages and redirects are not JSON).
struct Raw {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Raw {
    fn header(&self, name: &str) -> Option<&str> {
        self.head
            .split("\r\n")
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).unwrap()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// The query of the Location this answer redirects to, decoded.
    fn location_query(&self) -> BTreeMap<String, String> {
        let location = self.header("location").expect("a Location");
        let query = location.split_once('?').map_or("", |(_, query)| query);
        query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                (decode(name), decode(value))
            })
            .collect()
    }
}

fn raw_exchange(address: SocketAddr, raw: &[u8]) -> Raw {
    let mut stream = TcpStream::connect(address).unwrap();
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
    Raw {
        status,
        head,
        body: response[end + 4..].to_vec(),
    }
}

fn get(address: SocketAddr, target: &str) -> Raw {
    raw_exchange(
        address,
        format!("GET {target} HTTP/1.1\r\nHost: {address}\r\n\r\n").as_bytes(),
    )
}

fn form_post(address: SocketAddr, target: &str, fields: &[(&str, &str)]) -> Raw {
    let body = form_body(fields);
    raw_exchange(
        address,
        format!(
            "POST {target} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                decoded.push(u8::from_str_radix(&text[index + 1..index + 3], 16).unwrap());
                index += 3;
            }
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).unwrap()
}

fn form_body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn challenge(verifier: &str) -> String {
    base64url_encode(&digest(verifier.as_bytes()))
}

/// A registered client's authorization request.
struct Client {
    client_id: String,
    redirect_uri: String,
    state: String,
    scope: &'static str,
}

/// Where the browser goes once the owner approves, as the pages show it.
const GOES_TO_CHATGPT: &str =
    "<p class=\"k\">許可したあとの行き先</p><p class=\"host\">chatgpt.com</p>";

/// The confirmation value a waiting page shows in its six cells, as the
/// owner's application list writes it.
fn shown_confirmation(page: &str) -> String {
    let letters: Vec<&str> = page
        .split("<b>")
        .skip(1)
        .map(|rest| rest.split("</b>").next().unwrap())
        .collect();
    assert_eq!(letters.len(), 6, "{page}");
    assert!(
        page.contains(&format!("aria-label=\"{}\"", letters.join(" "))),
        "{page}"
    );
    format!("{}-{}", letters[..3].concat(), letters[3..].concat())
}

/// Every page's exact headers: its one style by hash, nothing else, no
/// frame, nothing kept or sent on. No script and no image is in it.
fn assert_page_headers(page: &Raw) {
    let style = page
        .text()
        .split("<style>")
        .nth(1)
        .and_then(|rest| rest.split("</style>").next())
        .expect("the page's one style")
        .to_string();
    let hash = base64url_encode(&digest(style.as_bytes()))
        .replace('-', "+")
        .replace('_', "/");
    assert_eq!(
        page.header("content-security-policy"),
        Some(
            format!(
                "default-src 'none'; style-src 'sha256-{hash}='; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
            )
            .as_str()
        )
    );
    assert_eq!(page.header("x-frame-options"), Some("DENY"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.text().matches("<style>").count(), 1);
    for refused in [
        "<script",
        "<img",
        "<link",
        "<iframe",
        "style=",
        "javascript:",
    ] {
        assert!(!page.text().contains(refused), "{refused}: {}", page.text());
    }
}

/// What a connection made through OAuth keeps.
struct Connected {
    access_token: String,
    refresh_token: Option<String>,
    connection_id: String,
    subject_id: String,
    task_id: String,
    grant_epoch: u64,
}

impl Entrance {
    fn issuer(&self) -> String {
        let (_, context) = self.owner("GET", "/context", None);
        context["resident_entrance"]["public_url"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn register(&self, redirect_uri: &str) -> String {
        let answer = send(
            self.address,
            "POST",
            "/oauth/register",
            None,
            Some(
                &json!({"client_name": "ChatGPT", "redirect_uris": [redirect_uri],
                          "grant_types": ["authorization_code", "refresh_token"],
                          "response_types": ["code"], "token_endpoint_auth_method": "none",
                          "application_type": "web"}),
            ),
        );
        assert_eq!(answer.status, 201, "{}", answer.body);
        answer.body["client_id"].as_str().unwrap().to_string()
    }

    fn client(&self, scope: &'static str) -> Client {
        Client {
            client_id: self.register(REDIRECT),
            redirect_uri: REDIRECT.into(),
            state: "state-ä 1/2".into(),
            scope,
        }
    }

    /// The authorization request's fields as the client sends them.
    fn authorization(&self, client: &Client) -> Vec<(&'static str, String)> {
        vec![
            ("response_type", "code".into()),
            ("client_id", client.client_id.clone()),
            ("redirect_uri", client.redirect_uri.clone()),
            ("code_challenge", challenge(VERIFIER)),
            ("code_challenge_method", "S256".into()),
            ("resource", format!("{}/mcp", self.issuer())),
            ("state", client.state.clone()),
            ("scope", client.scope.into()),
        ]
    }

    fn authorize_target(&self, fields: &[(&'static str, String)]) -> String {
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        format!("/oauth/authorize?{}", form_body(&pairs))
    }

    /// The page's form sent with `code`: the waiting page's target.
    fn submit_code(&self, client: &Client, code: &str) -> Raw {
        let mut fields = self.authorization(client);
        fields.push(("invitation_code", code.into()));
        fields.push(("decision", "apply".into()));
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        form_post(self.address, "/oauth/authorize", &pairs)
    }

    /// An invitation for the OAuth flow: its code opens only the
    /// authorization page.
    fn invite_oauth(&self, task_id: &str, role: &str, operations: &[&str]) -> Value {
        let (status, invitation) = self.owner(
            "POST",
            "/owner/invitations",
            Some(
                json!({"task_id": task_id, "role": role, "operations": operations,
                        "flow": "oauth"}),
            ),
        );
        assert_eq!(status, 200, "{invitation}");
        assert_eq!(invitation["flow"], "oauth");
        invitation
    }

    /// The browser's pending application: its ID and confirmation value.
    fn oauth_admission(&self, client: &Client) -> (String, String) {
        let client_id = client.client_id.as_str();
        let (_, listed) = self.owner("GET", "/owner/admissions", None);
        let admission = listed["admissions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|admission| admission["oauth_client_id"] == client_id)
            .cloned()
            .expect("the browser's application");
        assert_eq!(admission["via"], "oauth");
        assert_eq!(admission["client_name_as_typed"], "ChatGPT");
        assert_eq!(admission["client_name_verified"], false);
        assert_eq!(admission["redirect_host"], "chatgpt.com");
        // What the client asked for is shown to the owner (#449 review).
        assert_eq!(admission["oauth_scope"], client.scope);
        assert_eq!(
            admission["oauth_offline"],
            client
                .scope
                .split(' ')
                .any(|scope| scope == "offline_access")
        );
        // The owner's presence is bound to the client and the redirect host.
        let binding = &admission["owner_presence_request"]["binding"];
        assert_eq!(binding["oauth_client_id"], client_id);
        assert_eq!(binding["oauth_redirect_host"], "chatgpt.com");
        (
            admission["admission_id"].as_str().unwrap().to_string(),
            admission["oauth_confirmation"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    }

    fn token(&self, fields: &[(&str, &str)]) -> Raw {
        form_post(self.address, "/oauth/token", fields)
    }

    /// The code the waiting page sends the browser back with, once the
    /// owner approved.
    fn code_for(&self, client: &Client, task_id: &str) -> (String, String) {
        let invitation = self.invite_oauth(task_id, "reader", &["observe", "interact"]);
        let page = get(
            self.address,
            &self.authorize_target(&self.authorization(client)),
        );
        assert_eq!(page.status, 200, "{}", page.text());
        assert!(page.text().contains("name=\"invitation_code\""));
        // Before a code is typed the page says where the browser goes once
        // the owner approves, and not to type it unless that is the host of
        // whoever it is meant for.
        assert!(page.text().contains(GOES_TO_CHATGPT), "{}", page.text());
        assert!(page.text().contains(
            "つなごうとしている相手の行き先でなければ、コードを入れないでください（ChatGPTなら chatgpt.com）。"
        ));
        assert_page_headers(&page);
        let applied = self.submit_code(client, invitation["code"].as_str().unwrap());
        assert_eq!(applied.status, 303, "{}", applied.text());
        let wait = applied.header("location").unwrap().to_string();
        assert!(wait.starts_with("/oauth/authorize/wait?session=oas-"));
        let waiting = get(self.address, &wait);
        assert_eq!(waiting.status, 200);
        assert!(waiting.text().contains("http-equiv=\"refresh\""));
        // The owner types the six characters the page shows; the page shows
        // where the browser goes too.
        let (admission_id, confirmation) = self.oauth_admission(client);
        assert_eq!(shown_confirmation(&waiting.text()), confirmation);
        assert!(waiting.text().contains(GOES_TO_CHATGPT));
        assert!(
            waiting
                .text()
                .contains("この6文字を、Macの作業画面に入力します。")
        );
        assert_page_headers(&waiting);
        let (status, approved) = self.approve(&admission_id);
        assert_eq!(status, 200, "{approved}");
        assert_eq!(approved["via"], "oauth");
        // The landing after the form stays on this origin; the reload it
        // asks for goes back to the client.
        let landing = get(self.address, &wait);
        assert_eq!(landing.status, 200, "{}", landing.text());
        assert!(landing.header("location").is_none());
        let wait = format!("{wait}&next=1");
        assert!(landing.text().contains(&wait.replace('&', "&amp;")));
        let back = get(self.address, &wait);
        assert_eq!(back.status, 302, "{}", back.text());
        let location = back.header("location").unwrap();
        assert!(
            location.starts_with(&format!("{REDIRECT}?code=")),
            "{location}"
        );
        let query = back.location_query();
        assert_eq!(query["state"], client.state);
        assert_eq!(query["iss"], self.issuer());
        (query["code"].clone(), wait)
    }

    /// The code for tokens, as its own client sends it.
    fn redeem(&self, client: &Client, code: &str) -> Raw {
        self.token(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", VERIFIER),
            ("client_id", &client.client_id),
            ("redirect_uri", REDIRECT),
        ])
    }

    /// The owner's listing of the connection made for `client`.
    fn listed_connection(&self, client: &Client) -> Value {
        let (_, connections) = self.owner("GET", "/owner/connections", None);
        connections["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|connection| connection["oauth"]["client_id"] == client.client_id.as_str())
            .cloned()
            .expect("the connection approved for the client")
    }

    /// Registration, the browser's authorization with an invitation, the
    /// owner's approval with presence, the code for tokens.
    fn connect(&self, task_id: &str, scope: &'static str) -> Connected {
        let client = self.client(scope);
        let (code, _) = self.code_for(&client, task_id);
        // Approved, the code not redeemed yet: the connection waits for its
        // client, and is not shown as expired (#449 diagnostic).
        let waiting = self.listed_connection(&client);
        assert_eq!(waiting["awaiting_first_token"], true, "{waiting}");
        assert_eq!(waiting["live_access_tokens"], 0);
        assert_eq!(waiting["refresh_expires_at_unix_ms"], Value::Null);
        let resource = format!("{}/mcp", self.issuer());
        let answer = self.token(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", VERIFIER),
            ("client_id", &client.client_id),
            ("redirect_uri", REDIRECT),
            ("resource", &resource),
        ]);
        assert_eq!(answer.status, 200, "{}", answer.text());
        assert_eq!(answer.header("pragma"), Some("no-cache"));
        assert_eq!(answer.header("cache-control"), Some("no-store"));
        let tokens = answer.json();
        assert_eq!(tokens["token_type"], "Bearer");
        assert!((590..=600).contains(&tokens["expires_in"].as_u64().unwrap()));
        let connection = self.listed_connection(&client);
        assert_eq!(connection["oauth"]["resource"], resource);
        assert_eq!(connection["awaiting_first_token"], false, "{connection}");
        let describe = self.mcp_tool(
            tokens["access_token"].as_str().unwrap(),
            1,
            "kagiroi_describe",
            json!({"task_id": task_id, "request_id": "connect-describe"}),
        );
        Connected {
            access_token: tokens["access_token"].as_str().unwrap().into(),
            refresh_token: tokens["refresh_token"].as_str().map(String::from),
            connection_id: connection["connection_id"].as_str().unwrap().into(),
            subject_id: connection["subject_id"].as_str().unwrap().into(),
            task_id: task_id.into(),
            grant_epoch:
                describe["structuredContent"]["result"]["participant"]["task"]["grant_epoch"]
                    .as_u64()
                    .expect("the describe answer names the grant epoch"),
        }
    }

    fn mcp(&self, token: Option<&str>, message: &Value) -> Answer {
        send(self.address, "POST", "/mcp", token, Some(message))
    }

    /// A `tools/call`'s result (the JSON-RPC answer must be a result).
    fn mcp_tool(&self, token: &str, id: u64, name: &str, arguments: Value) -> Value {
        let answer = self.mcp(
            Some(token),
            &json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": {"name": name, "arguments": arguments}}),
        );
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.body["id"], id);
        answer.body["result"].clone()
    }
}

fn interact(connected: &Connected, request_id: &str, grant_epoch: u64, text: &str) -> Value {
    json!({"task_id": connected.task_id, "request_id": request_id, "grant_epoch": grant_epoch,
           "input": {"panel": "progress", "action": "message", "text": text}})
}

/// The metadata names this entrance; /mcp asks for a token by naming its
/// protected resource metadata (MCP authorization, RFC 9728).
#[test]
fn oauth_metadata_names_this_entrance_and_mcp_asks_for_a_token() {
    let entrance = Entrance::new();
    let issuer = format!("http://{}", entrance.address);
    let resource = "/.well-known/oauth-protected-resource";
    for path in [resource.to_string(), format!("{resource}/mcp")] {
        let metadata = get(entrance.address, &path).json();
        assert_eq!(metadata["resource"], format!("{issuer}/mcp"));
        assert_eq!(metadata["authorization_servers"], json!([issuer]));
    }
    let server = get(entrance.address, "/.well-known/oauth-authorization-server").json();
    assert_eq!(server["issuer"], issuer);
    assert_eq!(server["code_challenge_methods_supported"], json!(["S256"]));
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let missing = entrance.mcp(None, &ping);
    assert_eq!(missing.status, 401);
    let named = format!("Bearer resource_metadata=\"{issuer}{resource}/mcp\"");
    assert_eq!(missing.header("www-authenticate"), Some(named.as_str()));
    let bogus = entrance.mcp(Some("kra_not-a-token"), &ping);
    assert_eq!(bogus.status, 401);
    let challenge = bogus.header("www-authenticate").unwrap();
    assert!(challenge.contains("error=\"invalid_token\""));
    // Behind a relay or tunnel the owner names the public URL.
    let public = Entrance::with(|api| {
        api.with_resident_public_url(Some("https://kagiroi.example.net".into()))
    });
    let metadata = get(public.address, resource).json();
    assert_eq!(metadata["resource"], "https://kagiroi.example.net/mcp");
}

/// The whole OAuth round: registration, the invitation code in the browser,
/// the owner's approval with presence, the code (with iss and state) for a
/// token whose audience is the MCP resource, then MCP over that token.
#[test]
fn a_client_connects_with_an_invitation_and_the_owner_presence_then_uses_mcp() {
    let entrance = Entrance::new();
    let task = entrance.task("oauth-round", unix_ms() + DAY_MS);
    let connected = entrance.connect(&task, "resident");
    assert_eq!(connected.refresh_token, None, "no offline_access asked");
    let token = connected.access_token.as_str();
    let rpc = |method: &str, params: Value| {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        entrance.mcp(Some(token), &message).body
    };
    let initialized = rpc("initialize", json!({"protocolVersion": "2025-06-18"}));
    let result = &initialized["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    let instructions = result["instructions"].as_str().unwrap();
    assert!(instructions.contains(&task));
    assert!(instructions.contains("participant.task.intent"));
    let listed = rpc("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 13);
    for tool in tools {
        let read_only = matches!(
            tool["name"].as_str().unwrap(),
            "kagiroi_describe" | "kagiroi_observe" | "kagiroi_read"
        );
        assert_eq!(tool["annotations"]["readOnlyHint"], read_only, "{tool}");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    // A tools/call is the operations handler's answer; the same request_id
    // is the same operation.
    let hello = || {
        let arguments = interact(&connected, "mcp-hello", connected.grant_epoch, "hello");
        entrance.mcp_tool(token, 4, "kagiroi_interact", arguments)
    };
    let first = hello();
    assert_eq!(first["isError"], false, "{first}");
    let operation_id = first["structuredContent"]["operation_id"].clone();
    assert!(operation_id.as_str().unwrap().starts_with("rop-"));
    assert_eq!(hello()["structuredContent"]["operation_id"], operation_id);
    assert_eq!(
        accepted_of(&entrance.events(&task), &connected.subject_id).len(),
        1
    );
    // An unknown argument is refused before the handler; the owner's actions
    // are no tools.
    let extra = entrance.mcp_tool(
        token,
        6,
        "kagiroi_describe",
        json!({"task_id": task, "request_id": "x", "installation_id": "inst-x"}),
    );
    assert_eq!(extra["isError"], true);
    assert_eq!(extra["structuredContent"]["error"]["code"], "invalid_input");
    let unknown = rpc(
        "tools/call",
        json!({"name": "kagiroi_approve", "arguments": {}}),
    );
    assert_eq!(unknown["error"]["code"], -32602);
    // The waiting page sends the same code until it is used, then only
    // says so.
    let client = entrance.client("resident");
    let (code, wait) = entrance.code_for(&client, &task);
    let again = get(entrance.address, &wait);
    assert_eq!(again.status, 302);
    assert_eq!(again.location_query()["code"], code);
    let redeemed = entrance.redeem(&client, &code);
    assert_eq!(redeemed.status, 200, "{}", redeemed.text());
    let done = get(entrance.address, &wait);
    assert_eq!(done.status, 200);
    assert!(done.header("location").is_none());
    assert_page_headers(&done);
    // The owner sees both connections and no key, code or session of them,
    // nor its digest.
    let tokens = redeemed.json();
    let session = wait.split(['=', '&']).nth(1).unwrap();
    assert!(session.starts_with("oas-"), "{wait}");
    for target in ["/owner/roster", "/owner/connections"] {
        let (status, shown) = entrance.owner("GET", target, None);
        assert_eq!(status, 200, "{shown}");
        assert_eq!(shown["connections"].as_array().unwrap().len(), 2);
        let shown = shown.to_string();
        for secret in [
            token,
            tokens["access_token"].as_str().unwrap(),
            &code,
            VERIFIER,
            session,
        ] {
            assert!(!shown.contains(secret), "{target}: {shown}");
            assert!(!shown.contains(&hex(&digest(secret.as_bytes()))));
        }
    }
}

/// A38: a token answers only its own resource. An invitation flow token is
/// refused at /mcp, an OAuth token on the resident HTTP operations, and a
/// token or authorization for another resource is never made.
#[test]
fn a38_a_token_answers_only_its_own_resource() {
    let entrance = Entrance::new();
    let task = entrance.task("a38-resource", unix_ms() + DAY_MS);
    let invited = entrance.admit(&task, "reader", &["observe"]);
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let refused = entrance.mcp(Some(&invited.access_token), &ping);
    assert_eq!(refused.status, 401);
    let connected = entrance.connect(&task, "resident");
    assert_eq!(
        entrance.mcp(Some(&connected.access_token), &ping).status,
        200
    );
    let operation = entrance.operation(&invited, "a38-http", "describe", json!({}));
    assert_eq!(
        entrance.post(&connected.access_token, &operation).status,
        401
    );
    assert_eq!(
        entrance.events_page(&connected.access_token, &task).status,
        401
    );
    let client = entrance.client("resident");
    let mut fields = entrance.authorization(&client);
    fields.retain(|(name, _)| *name != "resource");
    fields.push(("resource", "https://elsewhere.example/mcp".into()));
    let elsewhere = get(entrance.address, &entrance.authorize_target(&fields));
    assert_eq!(elsewhere.status, 400, "a page, never a redirect");
    assert!(elsewhere.header("location").is_none());
    let (code, _) = entrance.code_for(&client, &task);
    let other = entrance.token(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("code_verifier", VERIFIER),
        ("client_id", &client.client_id),
        ("redirect_uri", REDIRECT),
        ("resource", "https://elsewhere.example/mcp"),
    ]);
    assert_eq!(
        (other.status, other.json()["error"].clone()),
        (400, json!("invalid_target"))
    );
}

/// A38: an expired token and a token of a revoked connection are refused;
/// a well-formed token nobody issued is refused too (a relay cannot make
/// one: it has no endpoint and no key).
#[test]
fn a38_expired_revoked_and_unissued_tokens_are_refused() {
    let entrance = Entrance::new();
    let task = entrance.task("a38-expiry", unix_ms() + DAY_MS);
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let expiring = entrance.connect(&task, "resident");
    entrance.advance(601_000);
    assert_eq!(
        entrance.mcp(Some(&expiring.access_token), &ping).status,
        401
    );
    let revoked = entrance.connect(&task, "resident");
    assert_eq!(entrance.mcp(Some(&revoked.access_token), &ping).status, 200);
    let (status, answer) = entrance.owner(
        "POST",
        &format!("/owner/connections/{}/revoke", revoked.connection_id),
        Some(json!({})),
    );
    assert_eq!(status, 200, "{answer}");
    assert_eq!(entrance.mcp(Some(&revoked.access_token), &ping).status, 401);
    let unissued = format!("kra_{}", "A".repeat(43));
    assert_eq!(entrance.mcp(Some(&unissued), &ping).status, 401);
    let made_up = entrance.token(&[
        ("grant_type", "authorization_code"),
        ("code", &format!("kac_{}", "B".repeat(43))),
        ("code_verifier", VERIFIER),
        ("client_id", "kcl-00000000000000000000000000000000"),
        ("redirect_uri", REDIRECT),
    ]);
    assert_eq!(
        (made_up.status, made_up.json()["error"].clone()),
        (400, json!("invalid_grant"))
    );
}

/// A code is taken once, within 60 s, by its client with its redirect URI
/// and PKCE verifier; presented again, it revokes what it made.
#[test]
fn a38_a_code_is_single_use_and_bound_to_client_redirect_and_verifier() {
    let entrance = Entrance::new();
    let task = entrance.task("a38-code", unix_ms() + DAY_MS);
    let client = entrance.client("resident offline_access");
    let (code, _) = entrance.code_for(&client, &task);
    let redeem = |verifier: &str, client_id: &str, redirect_uri: &str| {
        entrance.token(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", verifier),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
        ])
    };
    let other_verifier = format!("{VERIFIER}-other");
    for refused in [
        redeem(&other_verifier, &client.client_id, REDIRECT),
        redeem(VERIFIER, "kcl-00000000000000000000000000000000", REDIRECT),
        redeem(VERIFIER, &client.client_id, "https://chatgpt.com/other"),
    ] {
        assert_eq!(refused.status, 400, "{}", refused.text());
        assert_eq!(refused.json()["error"], "invalid_grant");
    }
    let redeemed = redeem(VERIFIER, &client.client_id, REDIRECT);
    assert_eq!(redeemed.status, 200, "{}", redeemed.text());
    let tokens = redeemed.json();
    assert_eq!(tokens["scope"], "resident offline_access");
    let access = tokens["access_token"].as_str().unwrap();
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(entrance.mcp(Some(access), &ping).status, 200);
    let again = redeem(VERIFIER, &client.client_id, REDIRECT);
    assert_eq!(again.json()["error"], "invalid_grant");
    assert_eq!(entrance.mcp(Some(access), &ping).status, 401);
    // A code not redeemed within 60 s is gone.
    let late = entrance.client("resident");
    let (code, _) = entrance.code_for(&late, &task);
    entrance.advance(61_000);
    let expired = entrance.redeem(&late, &code);
    assert_eq!(expired.json()["error"], "invalid_grant");
}

/// A38: refresh tokens (offline_access only) rotate; the one just replaced
/// is taken once more within 30 s, any other reuse revokes the connection.
#[test]
fn a38_a_refresh_token_reused_revokes_the_connection() {
    let entrance = Entrance::new();
    let task = entrance.task("a38-refresh", unix_ms() + DAY_MS);
    let connected = entrance.connect(&task, "resident offline_access");
    let refresh = connected.refresh_token.clone().expect("offline_access");
    let rotate = |token: &str, client_id: &str| {
        entrance.token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", token),
            ("client_id", client_id),
        ])
    };
    let (_, connections) = entrance.owner("GET", "/owner/connections", None);
    let client_id = connections["connections"][0]["oauth"]["client_id"]
        .as_str()
        .unwrap();
    let foreign = rotate(&refresh, "kcl-00000000000000000000000000000000");
    assert_eq!(foreign.json()["error"], "invalid_grant");
    // Neither token endpoint rotates the other's refresh tokens, and a
    // refusal there changes nothing.
    assert_eq!(entrance.refresh(&refresh).status, 401);
    let invited = entrance.admit(&task, "reader", &["observe"]);
    assert_eq!(
        rotate(&invited.refresh_token, client_id).json()["error"],
        "invalid_grant"
    );
    assert_eq!(entrance.refresh(&invited.refresh_token).status, 200);
    let rotated = rotate(&refresh, client_id);
    assert_eq!(rotated.status, 200, "{}", rotated.text());
    let next = rotated.json()["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();
    let access = rotated.json()["access_token"].as_str().unwrap().to_string();
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(entrance.mcp(Some(&access), &ping).status, 200);
    entrance.advance(31_000);
    let reused = rotate(&refresh, client_id);
    assert_eq!(reused.json()["error"], "invalid_grant");
    assert_eq!(entrance.mcp(Some(&access), &ping).status, 401);
    assert_eq!(rotate(&next, client_id).json()["error"], "invalid_grant");
    assert!(
        revoked_at(
            &entrance.events(&task),
            &connected.subject_id,
            "refresh_token_reused"
        )
        .is_some()
    );
}

/// Before an application is matched and decided nothing redirects (RFC
/// 9700 4.11.2): every refusal and the page's own cancel is a page. Wrong
/// codes count against the client that typed them, never an invitation; the
/// owner's denial goes back as access_denied from the reload the page asks
/// for.
#[test]
fn the_authorization_endpoint_refuses_with_pages_until_the_owner_decides() {
    let entrance = Entrance::new();
    let task = entrance.task("oauth-refusals", unix_ms() + DAY_MS);
    let client = entrance.client("resident");
    let base = entrance.authorization(&client);
    for (name, value) in [
        ("client_id", "kcl-00000000000000000000000000000000"),
        ("redirect_uri", "https://evil.example/cb"),
        ("code_challenge_method", "plain"),
        ("code_challenge", ""),
        ("response_type", "token"),
        ("scope", "admin"),
    ] {
        let mut fields = base.clone();
        fields
            .iter_mut()
            .find(|(field, _)| *field == name)
            .unwrap()
            .1 = value.into();
        let page = get(entrance.address, &entrance.authorize_target(&fields));
        assert_eq!(page.status, 400, "{name}: {}", page.text());
        assert!(page.header("location").is_none(), "{}", page.head);
    }
    // After five wrong codes the client waits, even with the right code, and
    // the invitation stays open for another client (#448 review). A direct
    // invitation's code never opens this page.
    let direct = entrance.invite(&task, "reader", &["observe"]);
    let invitation = entrance.invite_oauth(&task, "reader", &["observe"]);
    let code = invitation["code"].as_str().unwrap();
    for wrong in [direct["code"].as_str().unwrap()]
        .into_iter()
        .chain(["ZZZZZZZZ"; 4])
    {
        let page = entrance.submit_code(&client, wrong);
        assert_eq!(page.status, 400);
        assert!(page.text().contains("name=\"invitation_code\""));
    }
    let locked = entrance.submit_code(&client, code);
    assert_eq!(locked.status, 429, "{}", locked.text());
    assert_page_headers(&locked);
    assert!(locked.header("location").is_none());
    let wait_s: u64 = locked.header("retry-after").unwrap().parse().unwrap();
    assert!((250..=300).contains(&wait_s), "{wait_s}");
    let other = entrance.client("resident");
    let opened = entrance.submit_code(&other, code);
    assert_eq!(opened.status, 303, "still open: {}", opened.text());
    // The page's own cancel is a page.
    let mut deny = entrance.authorization(&entrance.client("resident"));
    deny.push(("decision", "deny".into()));
    let pairs: Vec<(&str, &str)> = deny.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let cancelled = form_post(entrance.address, "/oauth/authorize", &pairs);
    assert_eq!(cancelled.status, 200);
    assert!(cancelled.header("location").is_none());
    // The owner's denial: the landing page, then the client gets
    // access_denied from the reload the page asks for.
    let wait = opened.header("location").unwrap();
    let (admission_id, _) = entrance.oauth_admission(&other);
    let (status, _) = entrance.owner(
        "POST",
        &format!("/owner/admissions/{admission_id}/deny"),
        Some(json!({})),
    );
    assert_eq!(status, 200);
    let landing = get(entrance.address, wait);
    assert_eq!(landing.status, 200);
    assert_page_headers(&landing);
    let back = get(entrance.address, &format!("{wait}&next=1"));
    assert_eq!(back.status, 302);
    let query = back.location_query();
    assert_eq!(query["error"], "access_denied");
    assert_eq!(query["state"], other.state);
    assert_eq!(get(entrance.address, wait).status, 404);
}

/// A relay's source header counts only with the proof the Mac-side relay
/// client makes with the relay secret the server was given; a header
/// without it, or with a proof of another secret or another source, is the
/// loopback's own (#448 review).
#[test]
fn a_relay_source_counts_only_with_its_proof() {
    // The test's HMAC is the relay client's (the same vector as
    // relay_test.py and resident_oauth.rs).
    assert!(
        relay_headers("198.51.100.7", RELAY_SECRET)
            .contains("15838f725e1e0300bdab8fe4498cc9c6acbb5cb1002dc72524dfe1d425252303")
    );
    let entrance = Entrance::with(|api| api.with_resident_relay_secret(Some(RELAY_SECRET)));
    let register = |headers: &str| {
        let body = serde_json::to_vec(&json!({"redirect_uris": [REDIRECT]})).unwrap();
        let head = format!(
            "POST /oauth/register HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n",
            entrance.address,
            body.len()
        );
        let mut raw = head.into_bytes();
        raw.extend_from_slice(&body);
        raw_exchange(entrance.address, &raw).status
    };
    let forged = relay_headers("203.0.113.7", "another-secret-0123456789-abcdefghijklmn");
    let swapped = relay_headers("203.0.113.8", RELAY_SECRET).replace("203.0.113.8", "203.0.113.9");
    // The loopback's window: unproved headers of any kind count in it.
    let mut statuses = Vec::new();
    for headers in ["", forged.as_str(), swapped.as_str()] {
        for _ in 0..4 {
            statuses.push(register(headers));
        }
    }
    assert_eq!(statuses[..10], [201; 10]);
    assert_eq!(statuses[10..], [429, 429], "{statuses:?}");
    // A proved source has a window of its own, apart from the loopback's
    // and from every other source.
    for source in ["203.0.113.7", "203.0.113.8"] {
        for _ in 0..10 {
            assert_eq!(register(&relay_headers(source, RELAY_SECRET)), 201);
        }
        assert_eq!(register(&relay_headers(source, RELAY_SECRET)), 429);
    }
}

/// Registration makes room by dropping a client no live connection uses:
/// an unused one once it had its time, or one whose connections were all
/// revoked.
#[test]
fn registration_evicts_a_client_whose_connections_are_gone() {
    // Many proved relay sources: no registration window fills here.
    let entrance = Entrance::with(|api| api.with_resident_relay_secret(Some(RELAY_SECRET)));
    let task = entrance.task("oauth-evict", unix_ms() + DAY_MS);
    let connected = entrance.connect(&task, "resident");
    let (_, connections) = entrance.owner("GET", "/owner/connections", None);
    let used = connections["connections"][0]["oauth"]["client_id"]
        .as_str()
        .unwrap()
        .to_string();
    let register = |source: usize| {
        let body = serde_json::to_vec(&json!({"redirect_uris": [REDIRECT],
                                               "client_name": "ChatGPT"}))
        .unwrap();
        let head = format!(
            "POST /oauth/register HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\n",
            entrance.address,
            body.len(),
            relay_headers(&format!("198.51.100.{}", source % 250), RELAY_SECRET)
        );
        let mut raw = head.into_bytes();
        raw.extend_from_slice(&body);
        raw_exchange(entrance.address, &raw)
    };
    // 64 clients: the used one and 63 fresh ones; none may leave yet.
    for source in 0..63 {
        assert_eq!(register(source).status, 201);
    }
    assert_eq!(register(63).status, 503, "every client is live or fresh");
    // Its connection revoked, the used client makes room.
    let (status, _) = entrance.owner(
        "POST",
        &format!("/owner/connections/{}/revoke", connected.connection_id),
        Some(json!({})),
    );
    assert_eq!(status, 200);
    assert_eq!(register(64).status, 201);
    let mut fields = entrance.authorization(&Client {
        client_id: used,
        redirect_uri: REDIRECT.into(),
        state: "s".into(),
        scope: "resident",
    });
    fields.retain(|(name, _)| *name != "state");
    let gone = get(entrance.address, &entrance.authorize_target(&fields));
    assert_eq!(gone.status, 400, "the evicted client is unknown now");
}

/// Registration takes public clients with exact https (or loopback http)
/// redirect URIs and names a person can read; unknown metadata is ignored.
#[test]
fn registration_takes_public_clients_with_exact_redirect_uris() {
    let entrance = Entrance::new();
    let register = |body: Value| {
        send(
            entrance.address,
            "POST",
            "/oauth/register",
            None,
            Some(&body),
        )
    };
    let local = register(json!({"redirect_uris": ["http://127.0.0.1:43123/callback"],
                                "software_id": "ignored", "logo_uri": "https://x.example/l.png"}));
    assert_eq!(local.status, 201, "{}", local.body);
    assert_eq!(local.body["token_endpoint_auth_method"], "none");
    assert!(local.body.get("client_secret").is_none());
    for (body, error) in [
        (
            json!({"redirect_uris": ["http://evil.example/cb"]}),
            "invalid_redirect_uri",
        ),
        (json!({"redirect_uris": []}), "invalid_redirect_uri"),
        (
            json!({"redirect_uris": ["https://chatgpt.com/cb#x"]}),
            "invalid_redirect_uri",
        ),
        (
            json!({"redirect_uris": [REDIRECT], "token_endpoint_auth_method": "client_secret_basic"}),
            "invalid_client_metadata",
        ),
        (
            json!({"redirect_uris": [REDIRECT], "grant_types": ["client_credentials"]}),
            "invalid_client_metadata",
        ),
        (
            json!({"redirect_uris": [REDIRECT], "client_name": "evil\u{202e}txt"}),
            "invalid_client_metadata",
        ),
    ] {
        let refused = register(body.clone());
        assert_eq!(refused.status, 400, "{body}");
        assert_eq!(refused.body["error"], error, "{body}");
    }
    let stored =
        fs::read_to_string(entrance.store.root().join("resident/oauth_clients.json")).unwrap();
    assert!(stored.contains("http://127.0.0.1:43123/callback"));
    assert_eq!(
        fs::metadata(entrance.store.root().join("resident/oauth_clients.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

// ------------------------------------------------ the owner's screen (H1-H10)

/// H3: the server compares what the owner typed with the waiting page's value
/// before the passkey's answer is looked at. A missing or a different value,
/// and another application's, are refused and the same assertion still
/// approves; the value is in no other answer than the application list's.
#[test]
fn the_typed_confirmation_is_compared_before_the_presence_is_consumed() {
    let entrance = Entrance::new();
    let task = entrance.task("typed", unix_ms() + DAY_MS);
    // Two applications that look the same: the same name and host.
    let [first, second] = [(), ()].map(|()| {
        let client = entrance.client("resident");
        let invitation = entrance.invite_oauth(&task, "reader", &["observe"]);
        let applied = entrance.submit_code(&client, invitation["code"].as_str().unwrap());
        assert_eq!(applied.status, 303, "{}", applied.text());
        entrance.oauth_admission(&client)
    });
    let request = entrance.pending(&first.0)["owner_presence_request"].clone();
    let assertion = entrance.presence(&request);
    let before = entrance.sequence(&task);
    let approve = |confirmation: Option<&str>| {
        let mut body = json!({"display_name": "アシスタント", "provider": "openai_dots",
                              "owner_presence": assertion});
        if let Some(confirmation) = confirmation {
            body["oauth_confirmation"] = json!(confirmation);
        }
        let (status, answer) = entrance.owner(
            "POST",
            &format!("/owner/admissions/{}/approve", first.0),
            Some(body),
        );
        (status, answer["error"].as_str().unwrap_or("").to_string())
    };
    for (typed, error) in [
        (None, "oauth_confirmation_required"),
        (Some(""), "oauth_confirmation_mismatch"),
        (Some(&first.1[..5]), "oauth_confirmation_mismatch"),
        (Some(second.1.as_str()), "oauth_confirmation_mismatch"),
    ] {
        assert_eq!(approve(typed), (409, error.to_string()), "{typed:?}");
    }
    assert_eq!(entrance.sequence(&task), before, "nothing was recorded");
    // The value is only where the owner compares it.
    let letters = first.1.replace('-', "");
    for target in [
        "/owner/roster",
        "/owner/connections",
        "/owner/desktop-view",
        "/context",
        "/tasks",
    ] {
        let text = entrance.owner("GET", target, None).1.to_string();
        assert!(!text.contains(&first.1), "{text}");
        assert!(!text.contains(&letters), "{text}");
    }
    // Spaces, hyphens and lower case are the same characters; the assertion
    // none of the refusals consumed approves.
    let typed = format!("{} {}", &letters[..3], &letters[3..]).to_lowercase();
    assert_eq!(approve(Some(&typed)), (200, String::new()));
}

/// H4: an application that came by the direct flow, or whose authorization
/// code goes to this Mac itself, is never recorded as a real provider; an
/// https host is. Refused before presence is consumed.
#[test]
fn a_local_client_is_never_recorded_as_a_real_provider() {
    let entrance = Entrance::new();
    let task = entrance.task("local-provider", unix_ms() + DAY_MS);
    let apply = |redirect: Option<&str>| {
        if let Some(redirect) = redirect {
            let client = Client {
                client_id: entrance.register(redirect),
                redirect_uri: redirect.into(),
                state: "s".into(),
                scope: "resident",
            };
            let invitation = entrance.invite_oauth(&task, "reader", &["observe"]);
            let applied = entrance.submit_code(&client, invitation["code"].as_str().unwrap());
            assert_eq!(applied.status, 303, "{redirect}: {}", applied.text());
        } else {
            let invitation = entrance.invite(&task, "reader", &["observe"]);
            let applied = entrance.apply(&invitation, &invitation["code"], "Muse");
            assert_eq!(applied.status, 202, "{}", applied.body);
        }
        // The one application that waits.
        entrance.owner("GET", "/owner/admissions", None).1["admissions"][0].clone()
    };
    for (redirect, local, label) in [
        (None, true, "local_test"),
        (Some("http://127.0.0.1:43123/callback"), true, "local_test"),
        (Some("http://[::1]:43125/callback"), true, "local_test"),
        (Some("https://muse.localhost/callback"), true, "local_test"),
        (Some("https://muse.example.net/cb"), false, "meta_muse"),
        (Some("http://127.0.0.1:43124/callback"), true, "mac_muse"),
        (Some("http://[::1]:43126/callback"), true, "mac_claude_code"),
        (Some("https://app.localhost/callback"), true, "mac_codex"),
    ] {
        let pending = apply(redirect);
        let assertion = entrance.presence(&pending["owner_presence_request"]);
        let approve = |provider: &str| {
            let mut body = json!({"display_name": "相手", "provider": provider,
                                  "owner_presence": assertion});
            if pending["oauth_confirmation"].is_string() {
                body["oauth_confirmation"] = pending["oauth_confirmation"].clone();
            }
            let target = format!(
                "/owner/admissions/{}/approve",
                pending["admission_id"].as_str().unwrap()
            );
            let (status, answer) = entrance.owner("POST", &target, Some(body));
            if status == 200 {
                assert_eq!(answer["provider"], provider);
                assert_eq!(answer["provider_verified"], false);
            }
            (status, answer["error"].as_str().unwrap_or("").to_string())
        };
        if !local || redirect.is_none() {
            for label in ["mac_muse", "mac_claude_code", "mac_codex"] {
                assert_eq!(approve(label), (409, "provider_requires_loopback".into()));
            }
        }
        if local {
            let refused = (409, "provider_not_allowed_for_loopback".to_string());
            assert_eq!(approve("meta_muse"), refused, "{redirect:?}");
        }
        assert_eq!(approve(label), (200, String::new()));
    }
}

/// H6: once a close answers, nothing from outside is taken or recorded for
/// the rest of the run: no operation, contact, application, registration,
/// authorization, token or invitation; the descriptions stay public, and
/// what reduces authority still works. The next start opens it again.
#[test]
fn a_closed_entrance_records_nothing_until_the_next_start() {
    let entrance = Entrance::new();
    let task = entrance.task("closed", unix_ms() + DAY_MS);
    let connected = entrance.connect(&task, "resident offline_access");
    let invited = entrance.admit(&task, "reader", &["observe", "interact"]);
    let client = entrance.client("resident");
    let open = entrance.invite_oauth(&task, "reader", &["observe"]);
    let waiting = entrance.submit_code(&client, open["code"].as_str().unwrap());
    let (pending, confirmation) = entrance.oauth_admission(&client);
    let request = entrance.pending(&pending)["owner_presence_request"].clone();
    let assertion = entrance.presence(&request);
    let before = (entrance.sequence(&task), entrance.roster());
    let files = || {
        ["credentials.json", "oauth_clients.json"]
            .map(|name| fs::read(entrance.store.root().join("resident").join(name)).unwrap())
    };
    let stored = files();
    let owner = |target: &str, body: Value| {
        let (status, answer) = entrance.owner("POST", target, Some(body));
        (status, answer["error"].as_str().unwrap_or("").to_string())
    };
    let (status, closed) = entrance.owner("POST", "/owner/entrance/close", Some(json!({})));
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["closed"], true);
    // Outside.
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let say = entrance.operation(&invited, "closed", "interact", super::interact("closed"));
    let registration = json!({"redirect_uris": [REDIRECT]});
    for (what, answer) in [
        ("mcp", entrance.mcp(Some(&connected.access_token), &ping)),
        ("operation", entrance.post(&invited.access_token, &say)),
        ("events", entrance.events_page(&invited.access_token, &task)),
        ("refresh", entrance.refresh(&invited.refresh_token)),
        ("apply", entrance.apply(&open, &open["code"], "closed")),
        (
            "register",
            entrance.resident("POST", "/oauth/register", None, Some(&registration)),
        ),
    ] {
        assert_eq!(answer.status, 503, "{what}: {}", answer.body);
        assert!(answer.header("retry-after").is_some(), "{what}");
    }
    let token = entrance.token(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", connected.refresh_token.as_deref().unwrap()),
        ("client_id", &client.client_id),
    ]);
    assert_eq!(token.status, 503);
    for page in [
        get(
            entrance.address,
            &entrance.authorize_target(&entrance.authorization(&client)),
        ),
        entrance.submit_code(&client, open["code"].as_str().unwrap()),
        get(entrance.address, waiting.header("location").unwrap()),
    ] {
        assert_eq!(page.status, 503, "{}", page.text());
        assert!(page.header("location").is_none());
        assert_page_headers(&page);
    }
    // Public as before.
    let public = get(entrance.address, "/.well-known/kagiroi-resident");
    assert_eq!(public.status, 200);
    // The owner: nothing that would let someone in.
    for (target, body) in [
        (
            format!("/owner/admissions/{pending}/approve"),
            json!({"display_name": "x", "provider": "local_test",
                   "oauth_confirmation": confirmation, "owner_presence": assertion}),
        ),
        (
            "/owner/invitations".to_string(),
            json!({"task_id": task, "role": "reader", "operations": ["observe"]}),
        ),
        (
            format!("/owner/connections/{}/attach", connected.connection_id),
            json!({"task_id": task, "role": "reader", "operations": ["observe"]}),
        ),
    ] {
        assert_eq!(owner(&target, body), (409, "entrance_closed".to_string()));
    }
    let after = entrance.roster();
    assert_eq!(entrance.sequence(&task), before.0, "nothing was recorded");
    assert_eq!(files(), stored, "nothing was stored");
    assert_eq!(after["connections"], before.1["connections"]);
    assert_eq!(after["entrance"]["closed"], true);
    // What reduces authority still works.
    for target in [
        format!("/owner/admissions/{pending}/deny"),
        format!("/owner/connections/{}/revoke", connected.connection_id),
    ] {
        assert_eq!(owner(&target, json!({})), (200, String::new()));
    }
    // No route opens it; the next start does.
    assert_eq!(owner("/owner/entrance/open", json!({})).0, 404);
    let next = entrance.restarted();
    let answer = next.handle(&owner_request("GET", "/owner/roster", None));
    let roster: Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(roster["entrance"]["closed"], false);
}

/// H6: an operation under way when the owner closes is answered first; every
/// one after the close's answer is refused. Many at once, none slips through.
#[test]
fn nothing_is_accepted_after_the_close_answered() {
    let entrance = Entrance::new();
    let task = entrance.task("close-race", unix_ms() + DAY_MS);
    let resident = entrance.admit(&task, "reader", &["observe", "interact"]);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let accepted = std::thread::scope(|scope| {
        let senders: Vec<_> = (0..3)
            .map(|sender| {
                let (entrance, resident, stop) = (&entrance, &resident, &stop);
                scope.spawn(move || {
                    let mut answers = Vec::new();
                    for index in 0.. {
                        if stop.load(Ordering::SeqCst) && index > 0 {
                            break;
                        }
                        let body = entrance.operation(
                            resident,
                            &format!("race-{sender}-{index}"),
                            "interact",
                            super::interact("race"),
                        );
                        answers.push(entrance.post(&resident.access_token, &body).status);
                    }
                    answers
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(150));
        let (status, _) = entrance.owner("POST", "/owner/entrance/close", Some(json!({})));
        assert_eq!(status, 200);
        let recorded = accepted_of(&entrance.events(&task), &resident.subject_id).len();
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        let answers: Vec<u16> = senders
            .into_iter()
            .flat_map(|sender| sender.join().unwrap())
            .collect();
        assert!(answers.contains(&503), "the close was met: {answers:?}");
        recorded
    });
    assert_eq!(
        accepted_of(&entrance.events(&task), &resident.subject_id).len(),
        accepted,
        "nothing was recorded after the close answered"
    );
}

/// H6: everything is ended in one call, one outcome per item, and a failure
/// is told, never summed up as done. Called again it ends what was left.
#[test]
fn revoke_all_answers_for_each_item_and_a_partial_failure_is_not_done() {
    let entrance = Entrance::new();
    let task = entrance.task("revoke-all", unix_ms() + DAY_MS);
    let held = entrance.task("revoke-all-held", unix_ms() + DAY_MS);
    let connected = entrance.connect(&task, "resident offline_access");
    let invited = entrance.admit(&held, "reader", &["observe", "interact"]);
    let invitation = entrance.invite(&task, "reader", &["observe"]);
    let applying = entrance.invite(&task, "reader", &["observe"]);
    let applied = entrance.apply(&applying, &applying["code"], "waiting");
    let revoke_all = || {
        let (status, all) = entrance.owner("POST", "/owner/entrance/revoke-all", Some(json!({})));
        assert_eq!(status, 200, "{all}");
        all
    };
    // One work's record cannot be reached now.
    let directory = entrance.store.root().join(&held);
    let mode = |mode| fs::set_permissions(&directory, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    let all = revoke_all();
    mode(0o700);
    assert_eq!(all["complete"], false, "{all}");
    assert_eq!(
        all["invitations"],
        json!([{"invitation_id": invitation["invitation_id"], "outcome": "cancelled"}])
    );
    assert_eq!(
        all["admissions"],
        json!([{"admission_id": applied.body["admission_id"], "outcome": "denied"}])
    );
    let of = |all: &Value, subject: &str| {
        let connections = all["connections"].as_array().unwrap();
        let found = connections.iter().find(|c| c["subject_id"] == subject);
        found.cloned().unwrap()
    };
    let ended = of(&all, &connected.subject_id);
    assert_eq!(ended["outcome"], "revoked");
    assert_eq!(
        ended["tasks"],
        json!([{"task_id": task, "outcome": "revoked"}])
    );
    let left = of(&all, &invited.subject_id);
    assert_eq!(left["tokens_revoked"], true, "{left}");
    assert_ne!(left["tasks"][0]["outcome"], "revoked", "{left}");
    // Every key is dead at once, whatever became of the grants.
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(
        entrance.mcp(Some(&connected.access_token), &ping).status,
        401
    );
    assert_eq!(
        entrance.events_page(&invited.access_token, &held).status,
        401
    );
    let late = entrance.apply(&invitation, &invitation["code"], "late");
    assert_eq!(late.status, 404);
    // Again: what was left is ended, what had ended is not touched again.
    let ended_at = entrance.sequence(&task);
    let again = revoke_all();
    assert_eq!(again["complete"], true, "{again}");
    assert_eq!(again["connections"].as_array().unwrap().len(), 1, "{again}");
    assert_eq!(
        of(&again, &invited.subject_id)["tasks"],
        json!([{"task_id": held, "outcome": "revoked"}])
    );
    assert_eq!(entrance.sequence(&task), ended_at, "recorded once");
}

/// The owner's attach of a connection to a further work (H7).
fn attach(entrance: &Entrance, connection_id: &str, task: &str) -> (u16, Value) {
    entrance.owner(
        "POST",
        &format!("/owner/connections/{connection_id}/attach"),
        Some(json!({"task_id": task, "role": "reader", "operations": ["observe"]})),
    )
}

/// H7: a connection takes a further work with the owner's presence and
/// without registering again: the same subject, client, host, name and
/// provider; the key it has reaches the new work only within its grant, and
/// a revoke reaches both.
#[test]
fn a_connection_takes_a_further_work_with_the_owners_presence() {
    let entrance = Entrance::new();
    let first = entrance.task("attach-first", unix_ms() + DAY_MS);
    let second = entrance.task("attach-second", unix_ms() + DAY_MS);
    let connected = entrance.connect(&first, "resident offline_access");
    let (status, attached) = attach(&entrance, &connected.connection_id, &second);
    assert_eq!(status, 200, "{attached}");
    let admission_id = attached["admission_id"].as_str().unwrap();
    // One application at a time, and only of a connection there is.
    for (connection, refusal) in [
        (connected.connection_id.clone(), (409, "attach_pending")),
        (
            format!("conn-{}", "0".repeat(32)),
            (404, "connection_not_found"),
        ),
    ] {
        let (status, refused) = attach(&entrance, &connection, &second);
        assert_eq!((status, refused["error"].as_str().unwrap()), refusal);
    }
    let pending = entrance.pending(admission_id);
    let binding = &pending["owner_presence_request"]["binding"];
    assert_eq!(binding["task_id"], second.as_str());
    assert_eq!(binding["connection_id"], connected.connection_id.as_str());
    assert_eq!(binding["oauth_redirect_host"], "chatgpt.com");
    // The key does not reach the work before the owner approved it.
    let observe = |request_id: &str| {
        entrance.mcp_tool(
            &connected.access_token,
            9,
            "kagiroi_observe",
            json!({"task_id": second, "request_id": request_id, "grant_epoch": 1,
                   "input": {"view": "task"}}),
        )["structuredContent"]["status"]
            .clone()
    };
    assert_eq!(observe("before"), "rejected");
    // A name or a provider of its own is refused, and so is an approval
    // without presence.
    let assertion = entrance.presence(&pending["owner_presence_request"]);
    for (body, refusal) in [
        (
            json!({"display_name": "別の名前", "owner_presence": assertion}),
            (400, "admission_approval_invalid"),
        ),
        (
            json!({"provider": "meta_muse", "owner_presence": assertion}),
            (400, "admission_approval_invalid"),
        ),
        (json!({}), (409, "presence_required")),
        (json!({"owner_presence": assertion}), (200, "")),
    ] {
        let target = format!("/owner/admissions/{admission_id}/approve");
        let (status, answer) = entrance.owner("POST", &target, Some(body));
        assert_eq!(
            (status, answer["error"].as_str().unwrap_or("")),
            refusal,
            "{answer}"
        );
    }
    assert_eq!(observe("after"), "completed");
    let roster = entrance.roster();
    assert_eq!(roster["connections"].as_array().unwrap().len(), 1);
    let connection = &roster["connections"][0];
    assert_eq!(connection["tasks"], json!([first, second]));
    assert_eq!(connection["subject_id"], connected.subject_id.as_str());
    let (status, again) = attach(&entrance, &connected.connection_id, &second);
    assert_eq!(
        (status, again["error"].as_str()),
        (409, Some("already_participating"))
    );
    // A revoke reaches both works, and the connection takes no further one.
    let (status, revoked) = entrance.owner(
        "POST",
        &format!("/owner/connections/{}/revoke", connected.connection_id),
        Some(json!({})),
    );
    assert_eq!(status, 200);
    assert_eq!(
        revoked["tasks"],
        json!([{"task_id": first, "outcome": "revoked"},
               {"task_id": second, "outcome": "revoked"}])
    );
    let third = entrance.task("attach-third", unix_ms() + DAY_MS);
    let (status, refused) = attach(&entrance, &connected.connection_id, &third);
    assert_eq!(
        (status, refused["error"].as_str()),
        (409, Some("connection_revoked"))
    );
}

/// H7: a revoke that lands while a further work waits wins: the approval is
/// refused and nobody is admitted. Never an active grant of a dead key.
#[test]
fn an_attach_raced_by_a_revoke_never_leaves_an_active_grant() {
    let entrance = Entrance::new();
    let first = entrance.task("race-first", unix_ms() + DAY_MS);
    let connected = entrance.connect(&first, "resident");
    let second = entrance.task("race-waits", unix_ms() + DAY_MS);
    let before = entrance.sequence(&second);
    let (_, attached) = attach(&entrance, &connected.connection_id, &second);
    let admission_id = attached["admission_id"].as_str().unwrap();
    let request = entrance.pending(admission_id)["owner_presence_request"].clone();
    let assertion = entrance.presence(&request);
    let (status, _) = entrance.owner(
        "POST",
        &format!("/owner/connections/{}/revoke", connected.connection_id),
        Some(json!({})),
    );
    assert_eq!(status, 200);
    let (status, refused) = entrance.owner(
        "POST",
        &format!("/owner/admissions/{admission_id}/approve"),
        Some(json!({"owner_presence": assertion})),
    );
    assert_eq!(
        (status, refused["error"].as_str()),
        (409, Some("connection_revoked"))
    );
    assert_eq!(entrance.sequence(&second), before, "nobody was admitted");
}

/// H10: the desktop's copy holds at most three rows in the order of what
/// waits, within its bound and without anything that names or opens
/// something.
#[test]
fn the_desktop_copy_is_bounded_and_names_nothing_that_opens_something() {
    let entrance = Entrance::new();
    let view = || entrance.owner("GET", "/owner/desktop-view", None).1;
    assert_eq!(view()["rows"], json!([]));
    let task = entrance.task("desktop", unix_ms() + DAY_MS);
    let connected = entrance.connect(&task, "resident");
    entrance.mcp_tool(
        &connected.access_token,
        3,
        "kagiroi_interact",
        interact(
            &connected,
            "desktop-hello",
            connected.grant_epoch,
            "秘密の本文",
        ),
    );
    let shown = view();
    assert_eq!(shown["rows"][0]["name"], "アシスタント");
    let text = shown.to_string();
    let (_, context) = entrance.owner("GET", "/context", None);
    let repository = entrance.repository.to_string_lossy();
    for hidden in [
        task.as_str(),
        connected.connection_id.as_str(),
        connected.subject_id.as_str(),
        connected.access_token.as_str(),
        "kcl-",
        "adm-",
        "rop-",
        "conn-",
        "chatgpt.com",
        "http://",
        "秘密の本文",
        "desktop-hello",
        "src/lib.rs",
        &repository,
        entrance.installation_id.as_str(),
        context["resident_entrance"]["target_nonce"]
            .as_str()
            .unwrap(),
        context["server_generation"]["generation_id"]
            .as_str()
            .unwrap(),
    ] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    // Five residents: three rows, all counted; what waits comes first.
    for index in 0..3 {
        let work = entrance.task(&format!("desktop-{index}"), unix_ms() + DAY_MS);
        entrance.admit(&work, "reader", &["observe"]);
    }
    let writer = entrance.task("desktop-writer", unix_ms() + DAY_MS);
    entrance.admit(&writer, "writer", &["observe", "write"]);
    let full = view();
    assert_eq!(full["rows"].as_array().unwrap().len(), 3);
    assert_eq!(full["counts"]["residents"], 5);
    assert_eq!(full["rows"][0]["waiting"], "writer_missing");
    assert_eq!(full["owner_step"], "writer_missing");
    assert!(full.to_string().len() <= 16 * 1024);
    // The same Host and Origin checks as every owner route.
    let mut request = owner_request("GET", "/owner/desktop-view", None);
    request
        .headers
        .insert("host".into(), "evil.example:12081".into());
    assert_eq!(entrance.api.handle(&request).status, 403);
}

/// H5: an invitation's label and end are checked and grant nothing, its
/// cancel closes both flows at once and needs no passkey, and the roster
/// says how it ended without its code.
#[test]
fn an_invitation_is_cancelled_without_presence_and_its_label_grants_nothing() {
    let entrance = Entrance::new();
    let deadline = unix_ms() + DAY_MS;
    let task = entrance.task("invitation", deadline);
    let invite = |extra: Value| {
        let mut body = json!({"task_id": task, "role": "reader", "operations": ["observe"]});
        for (name, value) in extra.as_object().unwrap() {
            body[name] = value.clone();
        }
        entrance.owner("POST", "/owner/invitations", Some(body))
    };
    for refused in [
        json!({"label": {"display_name": "アシス\u{202e}タント"}}),
        json!({"label": {"role": "writer"}}),
        json!({"grant_expires_at_unix_ms": deadline + 1}),
        json!({"grant_expires_at_unix_ms": 1}),
    ] {
        assert_eq!(invite(refused.clone()).0, 400, "{refused}");
    }
    assert_eq!(entrance.roster()["invitations"], json!([]));
    // A label is an initial value: what the owner approves is what counts.
    let (status, labelled) = invite(
        json!({"label": {"display_name": "Muse", "provider": "meta_muse"},
               "grant_expires_at_unix_ms": deadline - MINUTE_MS}),
    );
    assert_eq!(status, 200, "{labelled}");
    let applied = entrance.apply(&labelled, &labelled["code"], "local test client");
    let (status, approved) = entrance.approve(applied.body["admission_id"].as_str().unwrap());
    assert_eq!(status, 200);
    assert_eq!(approved["provider"], "local_test");
    assert_eq!(approved["grant_expires_at_unix_ms"], deadline - MINUTE_MS);
    let cancel = |invitation: &Value| {
        let id = invitation["invitation_id"].as_str().unwrap();
        let target = format!("/owner/invitations/{id}/cancel");
        let (status, answer) = entrance.owner("POST", &target, Some(json!({})));
        (status, answer["state"].as_str().unwrap_or("").to_string())
    };
    assert_eq!(cancel(&labelled), (409, "used".to_string()));
    let (_, direct) = invite(json!({"flow": "direct"}));
    let (_, oauth) = invite(json!({"flow": "oauth"}));
    for invitation in [&direct, &oauth] {
        assert_eq!(cancel(invitation), (200, "cancelled".to_string()));
    }
    let late = entrance.apply(&direct, &direct["code"], "late");
    assert_eq!(late.status, 404);
    let client = entrance.client("resident");
    let late = entrance.submit_code(&client, oauth["code"].as_str().unwrap());
    assert_eq!(late.status, 400);
    // One that ran out says so.
    let (_, unused) = invite(json!({}));
    entrance.advance(6 * MINUTE_MS);
    let roster = entrance.roster();
    let states: BTreeMap<&str, &str> = roster["invitations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["invitation_id"].as_str().unwrap(),
                row["state"].as_str().unwrap(),
            )
        })
        .collect();
    let text = roster.to_string();
    for (invitation, state) in [
        (&labelled, "used"),
        (&direct, "cancelled"),
        (&oauth, "cancelled"),
        (&unused, "expired"),
    ] {
        assert_eq!(states[invitation["invitation_id"].as_str().unwrap()], state);
        let code = invitation["code"].as_str().unwrap();
        assert!(!text.contains(code), "{text}");
        assert!(!text.contains(&hex(&digest(code.as_bytes()))), "{text}");
    }
}

/// H7: nothing is attached when the connection's own admission cannot be
/// read, when the work is not the owner's to give, or when the refusal left
/// nothing recorded; a work whose admission was refused is not kept.
#[test]
fn an_attach_needs_the_recorded_admission_and_keeps_nothing_it_did_not_record() {
    use std::os::unix::fs::PermissionsExt;
    let entrance = Entrance::new();
    let first = entrance.task("attach-read", unix_ms() + DAY_MS);
    let second = entrance.task("attach-kept", unix_ms() + DAY_MS);
    let connected = entrance.connect(&first, "resident");
    let connection_of = |subject: &str| {
        entrance.roster()["connections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|connection| connection["subject_id"] == subject)
            .unwrap()
            .clone()
    };
    for (body, error) in [
        (
            json!({"task_id": second, "role": "reader", "operations": []}),
            "attach_request_invalid",
        ),
        (
            json!({"task_id": second, "role": "reader", "operations": ["write"]}),
            "attach_request_invalid",
        ),
        (
            json!({"task_id": second, "role": "reader", "operations": ["observe"], "provider": "meta_muse"}),
            "attach_request_invalid",
        ),
        (
            json!({"task_id": second, "role": "reader", "operations": ["observe"],
                   "grant_expires_at_unix_ms": unix_ms() + 2 * DAY_MS}),
            "invitation_grant_expiry_invalid",
        ),
    ] {
        let (status, refused) = entrance.owner(
            "POST",
            &format!("/owner/connections/{}/attach", connected.connection_id),
            Some(body),
        );
        assert_eq!((status, refused["error"].as_str()), (400, Some(error)));
    }
    // The connection's only record cannot be read: its client and host are
    // not known, so nothing is asked of the owner.
    let directory = entrance.store.root().join(&first);
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(&directory, 0o000);
    let (status, refused) = attach(&entrance, &connected.connection_id, &second);
    mode(&directory, 0o700);
    assert_eq!(
        (status, refused["error"].as_str()),
        (409, Some("attach_admission_unreadable"))
    );
    // The runtime's answer is lost (the log took the event, the rest of the
    // write failed) and the record cannot be read either: neither approved
    // nor refused, the work stays with its connection so that a revoke
    // reaches it, and the application cannot be decided again meanwhile.
    let (status, attached) = attach(&entrance, &connected.connection_id, &second);
    assert_eq!(status, 200, "{attached}");
    let admission_id = attached["admission_id"].as_str().unwrap();
    let request = entrance.pending(admission_id)["owner_presence_request"].clone();
    let assertion = entrance.presence(&request);
    let directory = entrance.store.root().join(&second);
    let log = directory.join("events.log");
    let written = fs::read(&log).unwrap();
    mode(&directory, 0o500);
    let (status, lost) = entrance.owner(
        "POST",
        &format!("/owner/admissions/{admission_id}/approve"),
        Some(json!({"owner_presence": assertion})),
    );
    assert_eq!(
        (status, lost["error"].as_str(), lost["detail"].as_str()),
        (
            503,
            Some("persistence_failed"),
            Some("admission_unanswered")
        ),
        "{lost}"
    );
    let unread = entrance.roster();
    assert_eq!(unread["admissions"][0]["state"], "approving", "{unread}");
    assert!(
        !unread["decided"]
            .as_array()
            .unwrap()
            .iter()
            .any(|decided| decided["admission_id"] == admission_id),
        "not decided: {unread}"
    );
    assert_eq!(
        connection_of(&connected.subject_id)["tasks"],
        json!([first, second])
    );
    let (status, refused) = entrance.owner(
        "POST",
        &format!("/owner/admissions/{admission_id}/deny"),
        Some(json!({})),
    );
    assert_eq!(
        (status, refused["error"].as_str()),
        (409, Some("admission_not_pending"))
    );
    let (_, all) = entrance.owner("GET", "/owner/admissions", None);
    assert_eq!(all["admissions"], json!([]));
    let (_, all) = entrance.owner("POST", "/owner/entrance/revoke-all", Some(json!({})));
    assert_eq!(
        all["complete"], false,
        "not done while it is unknown: {all}"
    );
    // Once the record can be read (its last event taken back here), it
    // decides: nothing was recorded, so the work goes and it waits again.
    mode(&directory, 0o700);
    fs::write(&log, &written).unwrap();
    let settled = entrance.roster();
    assert_eq!(settled["admissions"][0]["state"], "pending", "{settled}");
    assert_eq!(
        connection_of(&connected.subject_id)["tasks"],
        json!([first])
    );
    assert!(
        !entrance
            .events(&second)
            .iter()
            .any(|(_, event)| matches!(event, TaskEventV1::ResidentAdmitted(_)))
    );
    // The connection was revoked meanwhile: the approval is refused.
    let request = entrance.pending(admission_id)["owner_presence_request"].clone();
    let assertion = entrance.presence(&request);
    let (status, refused) = entrance.owner(
        "POST",
        &format!("/owner/admissions/{admission_id}/approve"),
        Some(json!({"owner_presence": assertion})),
    );
    assert_eq!(
        (status, refused["error"].as_str()),
        (409, Some("connection_revoked"))
    );
    let connected = entrance.connect(&first, "resident");
    let direct = entrance.admit(&first, "reader", &["observe"]);
    let (status, attached) = attach(&entrance, &connected.connection_id, &second);
    assert_eq!(status, 200, "{attached}");
    let (status, approved) = entrance.approve(attached["admission_id"].as_str().unwrap());
    assert_eq!(status, 200, "{approved}");
    assert_eq!(
        connection_of(&connected.subject_id)["tasks"],
        json!([first, second])
    );
    // A direct connection takes a further work too, and stays a local one.
    let local = connection_of(&direct.subject_id);
    let local = local["connection_id"].as_str().unwrap();
    let (status, attached) = attach(&entrance, local, &second);
    assert_eq!(status, 200, "{attached}");
    let admission_id = attached["admission_id"].as_str().unwrap();
    assert_eq!(entrance.pending(admission_id)["redirect_host"], Value::Null);
    let (status, approved) = entrance.approve(admission_id);
    assert_eq!(status, 200, "{approved}");
    assert_eq!(approved["provider"], "local_test");
    // A restart drops what waits and keeps what was recorded.
    let third = entrance.task("attach-restart", unix_ms() + DAY_MS);
    let (status, _) = attach(&entrance, &connected.connection_id, &third);
    assert_eq!(status, 200);
    let next = entrance.restarted();
    let answer = next.handle(&owner_request("GET", "/owner/roster", None));
    let roster: Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(roster["admissions"], json!([]));
    assert!(
        roster["connections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|connection| !connection["tasks"].to_string().contains(&third))
    );
}
