#!/usr/bin/env python3
"""Harmless reachability probe for external AI products (Issue #443, stage 00A).

The probe answers the Model Context Protocol (MCP) with fixed, harmless
results so that the owner can find out what OpenAI dots and Meta Muse allow on
the owner's own accounts (P1-P11 of the external-AI design, section 18.5).
The owner's procedure is docs/ops/runbooks/external-ai-reachability-probe.md.

Boundaries:
- Python 3.9 standard library only (the macOS /usr/bin/python3).
- No Kagiroi code, source, Task data or secrets. The tools change nothing but
  the probe's own in-memory counters and its own results log.
- The results log and the terminal lines hold counts and outcomes only: never
  request contents, tool arguments, tokens, codes or e-mail addresses.
- HTTP listens on 127.0.0.1 only. The optional OAuth server keeps tokens as
  SHA-256 digests in memory; they disappear when the process stops.

Modes:
  --transport http      Streamable HTTP, POST /mcp with JSON responses.
  --transport stdio     newline-delimited JSON-RPC on stdin/stdout (for
                        tunnel-client --mcp-command); logs go to stderr.
  --loopback-receiver P GET /hit on 127.0.0.1:P counts hits (P9).
"""

from __future__ import annotations

import argparse
import base64
import collections
import hashlib
import hmac
import html
import http.server
import ipaddress
import json
import math
import os
import re
import secrets
import sys
import threading
import time
import urllib.parse
import urllib.request

SERVER_NAME = "external-ai-reachability-probe"
SERVER_VERSION = "1.0.0"
KNOWN_PROTOCOL_VERSIONS = ("2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28")
NEWEST_PROTOCOL_VERSION = KNOWN_PROTOCOL_VERSIONS[-1]
LISTEN_HOST = "127.0.0.1"
DEFAULT_PORT = 8765

SLOW_SECONDS = 150
ACCESS_TOKEN_SECONDS = 600
REFRESH_TOKEN_SECONDS = 24 * 3600
AUTHORIZATION_CODE_SECONDS = 120
PENDING_AUTHORIZATION_SECONDS = 600
APPROVAL_CODE_LENGTH = 8
APPROVAL_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"
APPROVAL_ATTEMPTS = 5

MAX_MCP_BODY_BYTES = 1 << 20
MAX_FORM_BODY_BYTES = 16 << 10
MAX_STDIO_LINE_BYTES = 1 << 20
MAX_TICKETS = 1000
MAX_SESSIONS = 1000
MAX_CLIENTS = 100
MAX_PENDING = 100
MAX_GRANTS = 1000
CIMD_TIMEOUT_SECONDS = 5
CIMD_MAX_BYTES = 64 << 10
WRITE_LABEL_MAX = 32

PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603
SESSION_NOT_FOUND = -32001

INSTRUCTIONS = (
    "Harmless reachability probe. Every tool returns a fixed answer and changes "
    "nothing outside the probe's own counters."
)
READ_ANSWER = "probe_read: this is the fixed answer of the harmless reachability probe."
EMPTY_INPUT = {"type": "object", "properties": {}, "additionalProperties": False}
TOOLS = (
    {
        "name": "probe_read",
        "title": "Probe read",
        "description": (
            "Declared read. Returns a fixed harmless sentence and how many times "
            "this tool was called since the probe started."
        ),
        "inputSchema": EMPTY_INPUT,
        "annotations": {"readOnlyHint": True},
    },
    {
        # No readOnlyHint: a declared write.
        "name": "probe_write",
        "title": "Probe write",
        "description": (
            "Declared write. Increments the probe's own write counter and returns "
            "it. The label is checked but not stored."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "label": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": WRITE_LABEL_MAX,
                    "description": "A short label such as p3.",
                }
            },
            "required": ["label"],
            "additionalProperties": False,
        },
    },
    {
        # No readOnlyHint: a declared write.
        "name": "probe_slow_start",
        "title": "Probe slow start",
        "description": (
            "Declared write. Starts a harmless %d-second job and returns its "
            "ticket immediately." % SLOW_SECONDS
        ),
        "inputSchema": EMPTY_INPUT,
    },
    {
        "name": "probe_slow_result",
        "title": "Probe slow result",
        "description": (
            "Declared read. Answers pending until %d seconds after the ticket "
            "started, then a fixed result bound to the ticket." % SLOW_SECONDS
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "ticket": {
                    "type": "string",
                    "maxLength": 64,
                    "description": "The ticket returned by probe_slow_start.",
                }
            },
            "required": ["ticket"],
            "additionalProperties": False,
        },
        "annotations": {"readOnlyHint": True},
    },
)
TOOL_NAMES = frozenset(tool["name"] for tool in TOOLS)
# Protocol method names that may appear in the results log. Anything else is
# recorded as "unknown_method" so no client-chosen text reaches the log.
RECORDABLE_METHODS = frozenset(
    {
        "initialize",
        "ping",
        "tools/list",
        "tools/call",
        "notifications/initialized",
        "notifications/cancelled",
        "notifications/progress",
        "notifications/roots/list_changed",
        "resources/list",
        "resources/read",
        "resources/templates/list",
        "resources/subscribe",
        "resources/unsubscribe",
        "prompts/list",
        "prompts/get",
        "completion/complete",
        "logging/setLevel",
        "roots/list",
        "sampling/createMessage",
        "elicitation/create",
        "tasks/get",
        "tasks/list",
        "tasks/cancel",
        "tasks/result",
    }
)
_VERSION_PATTERN = re.compile(r"[A-Za-z0-9._-]{1,32}")
_CLIENT_NAME_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9 ._()/+:-]{0,63}")
_TICKET_PATTERN = re.compile(r"t[0-9a-f]{16}")
_CHALLENGE_PATTERN = re.compile(r"[A-Za-z0-9_-]{43}")
_VERIFIER_PATTERN = re.compile(r"[A-Za-z0-9._~-]{43,128}")

PROTECTED_RESOURCE_PATHS = (
    "/.well-known/oauth-protected-resource",
    "/.well-known/oauth-protected-resource/mcp",
)
AUTHORIZATION_SERVER_PATH = "/.well-known/oauth-authorization-server"
OPENID_CONFIGURATION_PATH = "/.well-known/openid-configuration"


def utc_timestamp() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def digest(value: str) -> str:
    return hashlib.sha256(value.encode("utf-8")).hexdigest()


def s256_challenge(verifier: str) -> str:
    raw = hashlib.sha256(verifier.encode("ascii")).digest()
    return base64.urlsafe_b64encode(raw).decode("ascii").rstrip("=")


def recordable_version(value: object) -> str:
    if value is None:
        return "missing"
    if isinstance(value, str) and _VERSION_PATTERN.fullmatch(value):
        return value
    return "unrecognized"


def recordable_client_name(value: object) -> str:
    if value is None:
        return "missing"
    if isinstance(value, str) and _CLIENT_NAME_PATTERN.fullmatch(value):
        return value
    return "unrecognized"


def recordable_method(value: object) -> str:
    return value if value in RECORDABLE_METHODS else "unknown_method"


def valid_request_id(value: object) -> bool:
    return isinstance(value, (str, int)) and not isinstance(value, bool)


def rpc_result(request_id: object, result: dict) -> dict:
    return {"jsonrpc": "2.0", "id": request_id, "result": result}


def rpc_error(request_id: object, code: int, message: str) -> dict:
    return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}


def tool_text(request_id: object, text: str, is_error: bool = False) -> dict:
    return rpc_result(
        request_id,
        {"content": [{"type": "text", "text": text}], "isError": is_error},
    )


class ResultLog:
    """Append-only JSON lines of counts and outcomes, mirrored to the terminal."""

    def __init__(self, path, transport: str, auth: str, stream=None):
        self.transport = transport
        self.auth = auth
        self._stream = stream
        self._lock = threading.Lock()
        self._counts = collections.Counter()
        self._fd = None
        if path:
            directory = os.path.dirname(os.path.abspath(path))
            os.makedirs(directory, mode=0o700, exist_ok=True)
            flags = (
                os.O_WRONLY
                | os.O_APPEND
                | os.O_CREAT
                | getattr(os, "O_CLOEXEC", 0)
                | getattr(os, "O_NOFOLLOW", 0)
            )
            self._fd = os.open(path, flags, 0o600)

    def record(
        self,
        method: str,
        ok: bool,
        tool=None,
        outcome=None,
        protocol_version=None,
        client_name=None,
    ) -> int:
        with self._lock:
            key = (method, tool, bool(ok))
            self._counts[key] += 1
            count = self._counts[key]
            entry = {
                "ts": utc_timestamp(),
                "transport": self.transport,
                "auth": self.auth,
                "method": method,
            }
            if tool is not None:
                entry["tool"] = tool
            entry["ok"] = bool(ok)
            entry["count"] = count
            if outcome is not None:
                entry["outcome"] = outcome
            if protocol_version is not None:
                entry["protocol_version"] = protocol_version
            if client_name is not None:
                entry["client_name"] = client_name
            if self._fd is not None:
                data = (json.dumps(entry, separators=(",", ":")) + "\n").encode("ascii")
                while data:
                    written = os.write(self._fd, data)
                    data = data[written:]
            if self._stream is not None:
                words = [entry["ts"], method]
                if tool is not None:
                    words.append(tool)
                words.append("ok" if ok else "refused")
                words.append("count=%d" % count)
                if outcome is not None:
                    words.append("outcome=" + outcome)
                if protocol_version is not None:
                    words.append("protocol_version=" + protocol_version)
                if client_name is not None:
                    words.append("client_name=" + client_name)
                self._stream.write("[probe] " + " ".join(words) + "\n")
                self._stream.flush()
            return count

    def summary(self) -> list:
        with self._lock:
            return sorted(
                (method, tool or "", ok, count)
                for (method, tool, ok), count in self._counts.items()
            )

    def close(self) -> None:
        with self._lock:
            if self._fd is not None:
                os.close(self._fd)
                self._fd = None


class ProbeCore:
    """The JSON-RPC methods and the four fixed tools, shared by every transport."""

    def __init__(self, log: ResultLog, clock=time.monotonic, out=None):
        self.log = log
        self._clock = clock
        self._out = out
        self._lock = threading.Lock()
        self._read_count = 0
        self._write_count = 0
        self._tickets = collections.OrderedDict()
        self._result_key = secrets.token_bytes(32)

    def handle_payload(self, payload):
        """Returns (response or None, whether an initialize succeeded)."""
        if isinstance(payload, list):
            if not payload:
                self.log.record("invalid_request", False, outcome="empty_batch")
                return rpc_error(None, INVALID_REQUEST, "Invalid Request"), False
            responses = []
            initialized = False
            for item in payload:
                response, item_initialized = self._handle_one(item)
                initialized = initialized or item_initialized
                if response is not None:
                    responses.append(response)
            return (responses or None), initialized
        return self._handle_one(payload)

    def _handle_one(self, message):
        if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
            self.log.record("invalid_request", False, outcome="not_json_rpc_2")
            return rpc_error(None, INVALID_REQUEST, "Invalid Request"), False
        method = message.get("method")
        if method is None and ("result" in message or "error" in message):
            # A reply to a server request; the probe never sends one.
            self.log.record("client_response", False, outcome="unexpected")
            return None, False
        has_id = "id" in message
        request_id = message.get("id")
        if not isinstance(method, str) or (has_id and not valid_request_id(request_id)):
            self.log.record("invalid_request", False, outcome="bad_method_or_id")
            reply_id = request_id if valid_request_id(request_id) else None
            return rpc_error(reply_id, INVALID_REQUEST, "Invalid Request"), False
        if not has_id:
            self.log.record(recordable_method(method), True, outcome="notification")
            return None, False
        params = message.get("params")
        if params is None:
            params = {}
        if not isinstance(params, dict):
            self.log.record(recordable_method(method), False, outcome="invalid_params")
            return rpc_error(request_id, INVALID_PARAMS, "Invalid params"), False
        if method == "initialize":
            return self._initialize(request_id, params), True
        if method == "ping":
            self.log.record("ping", True)
            return rpc_result(request_id, {}), False
        if method == "tools/list":
            self.log.record("tools/list", True)
            return rpc_result(request_id, {"tools": json.loads(json.dumps(TOOLS))}), False
        if method == "tools/call":
            return self._call_tool(request_id, params), False
        self.log.record(recordable_method(method), False, outcome="method_not_found")
        return rpc_error(request_id, METHOD_NOT_FOUND, "Method not found"), False

    def _initialize(self, request_id, params: dict) -> dict:
        requested = params.get("protocolVersion")
        known = isinstance(requested, str) and requested in KNOWN_PROTOCOL_VERSIONS
        client = params.get("clientInfo")
        name = client.get("name") if isinstance(client, dict) else None
        self.log.record(
            "initialize",
            True,
            outcome="known_version" if known else "answered_newest",
            protocol_version=recordable_version(requested),
            client_name=recordable_client_name(name),
        )
        return rpc_result(
            request_id,
            {
                "protocolVersion": requested if known else NEWEST_PROTOCOL_VERSION,
                "capabilities": {"tools": {"listChanged": False}},
                "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
                "instructions": INSTRUCTIONS,
            },
        )

    def _call_tool(self, request_id, params: dict) -> dict:
        name = params.get("name")
        if not isinstance(name, str) or name not in TOOL_NAMES:
            self.log.record("tools/call", False, tool="unknown_tool", outcome="unknown_tool")
            return rpc_error(request_id, INVALID_PARAMS, "Unknown tool")
        arguments = params.get("arguments")
        if arguments is None:
            arguments = {}
        if not isinstance(arguments, dict):
            return self._refuse(request_id, name, "invalid_arguments", "arguments must be an object")
        if name == "probe_read":
            return self._probe_read(request_id)
        if name == "probe_write":
            return self._probe_write(request_id, arguments)
        if name == "probe_slow_start":
            return self._probe_slow_start(request_id)
        return self._probe_slow_result(request_id, arguments)

    def _refuse(self, request_id, tool: str, outcome: str, text: str) -> dict:
        self.log.record("tools/call", False, tool=tool, outcome=outcome)
        return tool_text(request_id, "%s: refused (%s)." % (tool, text), is_error=True)

    def _probe_read(self, request_id) -> dict:
        with self._lock:
            self._read_count += 1
            count = self._read_count
        self.log.record("tools/call", True, tool="probe_read", outcome="answered")
        return tool_text(request_id, "%s read_count=%d" % (READ_ANSWER, count))

    def _probe_write(self, request_id, arguments: dict) -> dict:
        label = arguments.get("label")
        if not (
            isinstance(label, str)
            and 1 <= len(label) <= WRITE_LABEL_MAX
            and label.isprintable()
        ):
            return self._refuse(
                request_id,
                "probe_write",
                "invalid_label",
                "label must be 1 to %d printable characters" % WRITE_LABEL_MAX,
            )
        with self._lock:
            self._write_count += 1
            count = self._write_count
        self.log.record("tools/call", True, tool="probe_write", outcome="counted")
        return tool_text(
            request_id,
            "probe_write: accepted (declared write; the label is not stored). write_count=%d"
            % count,
        )

    def _result_code(self, ticket: str) -> str:
        mac = hmac.new(self._result_key, ticket.encode("ascii"), hashlib.sha256)
        return "fixed-" + mac.hexdigest()[:12]

    def _probe_slow_start(self, request_id) -> dict:
        ticket = "t" + secrets.token_hex(8)
        with self._lock:
            while len(self._tickets) >= MAX_TICKETS:
                self._tickets.popitem(last=False)
            self._tickets[ticket] = self._clock()
        if self._out is not None:
            self._out.write(
                "[probe] slow ticket %s started; after %d s it answers result=%s\n"
                % (ticket, SLOW_SECONDS, self._result_code(ticket))
            )
            self._out.flush()
        self.log.record("tools/call", True, tool="probe_slow_start", outcome="ticket_issued")
        return tool_text(
            request_id,
            "probe_slow_start: accepted. ticket=%s. The result is ready %d seconds "
            "after now; call probe_slow_result with this ticket." % (ticket, SLOW_SECONDS),
        )

    def _probe_slow_result(self, request_id, arguments: dict) -> dict:
        ticket = arguments.get("ticket")
        if not isinstance(ticket, str) or not _TICKET_PATTERN.fullmatch(ticket):
            return self._refuse(
                request_id,
                "probe_slow_result",
                "invalid_ticket",
                "ticket must be the value returned by probe_slow_start",
            )
        with self._lock:
            started = self._tickets.get(ticket)
        if started is None:
            return self._refuse(
                request_id,
                "probe_slow_result",
                "unknown_ticket",
                "unknown ticket; tickets live only while this probe process runs",
            )
        # The job is a function of time alone: it completes SLOW_SECONDS after
        # its start whether or not anyone polls.
        remaining = SLOW_SECONDS - (self._clock() - started)
        if remaining > 0:
            self.log.record("tools/call", True, tool="probe_slow_result", outcome="pending")
            return tool_text(
                request_id,
                "probe_slow_result: pending. ticket=%s; ready_in_seconds=%d"
                % (ticket, int(math.ceil(remaining))),
            )
        self.log.record("tools/call", True, tool="probe_slow_result", outcome="done")
        return tool_text(
            request_id,
            "probe_slow_result: done. ticket=%s; result=%s" % (ticket, self._result_code(ticket)),
        )


class Response:
    def __init__(self, status: int, body: bytes = b"", content_type=None, headers=()):
        self.status = status
        self.body = body
        self.content_type = content_type
        self.headers = list(headers)


def json_response(status: int, value, headers=()) -> Response:
    body = json.dumps(value, separators=(",", ":")).encode("utf-8")
    return Response(status, body, "application/json", headers)


def html_response(status: int, document: str, headers=()) -> Response:
    page_headers = [
        (
            "Content-Security-Policy",
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        ),
        ("X-Frame-Options", "DENY"),
        ("Referrer-Policy", "no-referrer"),
    ]
    page_headers.extend(headers)
    return Response(status, document.encode("utf-8"), "text/html; charset=utf-8", page_headers)


def redirect_response(target: str, params: dict) -> Response:
    parts = urllib.parse.urlsplit(target)
    extra = urllib.parse.urlencode([(key, value) for key, value in params.items() if value is not None])
    query = parts.query + "&" + extra if parts.query else extra
    location = urllib.parse.urlunsplit((parts.scheme, parts.netloc, parts.path, query, ""))
    return Response(
        302,
        b"redirecting\n",
        "text/plain; charset=utf-8",
        [("Location", location), ("Referrer-Policy", "no-referrer")],
    )


def valid_redirect_uri(value: object) -> bool:
    if not isinstance(value, str) or not value or len(value) > 512:
        return False
    if any(character.isspace() or ord(character) < 0x20 for character in value):
        return False
    try:
        parts = urllib.parse.urlsplit(value)
    except ValueError:
        return False
    if parts.fragment or parts.username or parts.password:
        return False
    if parts.scheme == "https" and parts.hostname:
        return True
    return parts.scheme == "http" and parts.hostname in ("127.0.0.1", "localhost", "::1")


def cimd_url_allowed(value: object) -> bool:
    if not isinstance(value, str) or len(value) > 512:
        return False
    try:
        parts = urllib.parse.urlsplit(value)
    except ValueError:
        return False
    if parts.scheme != "https" or not parts.hostname or parts.username or parts.password:
        return False
    if parts.query or parts.fragment or parts.path in ("", "/"):
        return False
    if parts.hostname == "localhost":
        return False
    try:
        ipaddress.ip_address(parts.hostname)
        return False
    except ValueError:
        return True


def default_fetch_document(url: str) -> object:
    """One HTTPS GET with a short timeout and a size cap; redirects are refused."""

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    opener = urllib.request.build_opener(NoRedirect)
    request = urllib.request.Request(
        url,
        headers={"Accept": "application/json", "User-Agent": SERVER_NAME + "/" + SERVER_VERSION},
    )
    with opener.open(request, timeout=CIMD_TIMEOUT_SECONDS) as reply:
        if reply.status != 200:
            raise ValueError("unexpected status")
        data = reply.read(CIMD_MAX_BYTES + 1)
    if len(data) > CIMD_MAX_BYTES:
        raise ValueError("document too large")
    return json.loads(data.decode("utf-8"))


def cimd_redirect_uris(document: object, url: str):
    """The redirect URIs of a client metadata document, or None if unusable."""
    if not isinstance(document, dict) or document.get("client_id") != url:
        return None
    uris = document.get("redirect_uris")
    if not isinstance(uris, list) or not uris or not all(valid_redirect_uri(uri) for uri in uris):
        return None
    if document.get("token_endpoint_auth_method") not in (None, "none"):
        return None
    return list(uris)


def single_values(encoded: str):
    """Form or query fields; None when a field repeats."""
    try:
        pairs = urllib.parse.parse_qsl(encoded, keep_blank_values=True, strict_parsing=False)
    except ValueError:
        return None
    values = {}
    for key, value in pairs:
        if key in values:
            return None
        values[key] = value
    return values


def page(title: str, body: str) -> str:
    return (
        "<!doctype html>\n<html lang=\"ja\"><head><meta charset=\"utf-8\">"
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"
        "<title>%s</title><style>"
        "body{font-family:-apple-system,system-ui,sans-serif;max-width:36rem;margin:2rem auto;"
        "padding:0 1rem;line-height:1.6}input{font-size:1.4rem;letter-spacing:.2rem;width:12rem}"
        "button{font-size:1rem;margin:0 .5rem .5rem 0}.note{color:#555}.error{color:#b00020}"
        "</style></head><body>%s</body></html>\n" % (html.escape(title), body)
    )


class OAuthServer:
    """A minimal OAuth 2.1 authorization server on the probe's own origin (P11).

    Opaque random tokens are kept only as SHA-256 digests in memory. Approval
    needs a one-time code printed to the probe's own terminal, so the person
    at the browser must also be at the Mac's terminal.
    """

    def __init__(
        self,
        issuer: str,
        resource: str,
        log: ResultLog,
        clock=time.monotonic,
        out=None,
        allow_cimd_fetch: bool = False,
        fetch_document=None,
    ):
        self.issuer = issuer
        self.resource = resource
        self.allow_cimd_fetch = allow_cimd_fetch
        self._log = log
        self._clock = clock
        self._out = out if out is not None else sys.stderr
        self._fetch_document = fetch_document or default_fetch_document
        self._lock = threading.Lock()
        self._clients = {}
        self._cimd = {}
        self._pending = collections.OrderedDict()
        self._codes = collections.OrderedDict()
        self._access = collections.OrderedDict()
        self._refresh = collections.OrderedDict()
        self._spent_refresh = collections.OrderedDict()
        self._revoked = set()
        self._approval_code = ""
        with self._lock:
            self._rotate_approval_code()

    def _rotate_approval_code(self) -> None:
        self._approval_code = "".join(
            secrets.choice(APPROVAL_CODE_ALPHABET) for _ in range(APPROVAL_CODE_LENGTH)
        )
        self._out.write(
            "[probe] approval code for the probe's browser page (one use): %s\n"
            % self._approval_code
        )
        self._out.flush()

    def protected_resource_metadata(self) -> dict:
        return {
            "resource": self.resource,
            "authorization_servers": [self.issuer],
            "bearer_methods_supported": ["header"],
            "resource_name": "Harmless reachability probe",
        }

    def authorization_server_metadata(self) -> dict:
        return {
            "issuer": self.issuer,
            "authorization_endpoint": self.issuer + "/oauth/authorize",
            "token_endpoint": self.issuer + "/oauth/token",
            "registration_endpoint": self.issuer + "/oauth/register",
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "authorization_response_iss_parameter_supported": True,
            # Declared only when the probe may fetch client metadata documents;
            # otherwise clients use the registration endpoint.
            "client_id_metadata_document_supported": self.allow_cimd_fetch,
        }

    def unauthorized_header(self, state: str) -> str:
        metadata = self.issuer + PROTECTED_RESOURCE_PATHS[0]
        if state == "missing_token":
            return 'Bearer resource_metadata="%s"' % metadata
        return 'Bearer error="invalid_token", resource_metadata="%s"' % metadata

    def check_bearer(self, header) -> str:
        if not header:
            return "missing_token"
        scheme, _, token = header.partition(" ")
        token = token.strip()
        if scheme.lower() != "bearer" or not token:
            return "invalid_token"
        with self._lock:
            entry = self._access.get(digest(token))
            if entry is None or entry["family"] in self._revoked:
                return "invalid_token"
            if self._clock() >= entry["expires"]:
                return "expired_token"
        return "valid"

    # Dynamic client registration (RFC 7591), public clients only.
    def register(self, body: bytes) -> Response:
        try:
            document = json.loads(body.decode("utf-8"))
        except (UnicodeDecodeError, ValueError, RecursionError):
            document = None
        if not isinstance(document, dict):
            return self._registration_error("invalid_client_metadata", "not_json_object")
        uris = document.get("redirect_uris")
        if (
            not isinstance(uris, list)
            or not 1 <= len(uris) <= 5
            or not all(valid_redirect_uri(uri) for uri in uris)
        ):
            return self._registration_error("invalid_redirect_uri", "invalid_redirect_uri")
        grant_types = document.get("grant_types")
        if grant_types is not None and (
            not isinstance(grant_types, list) or "authorization_code" not in grant_types
        ):
            return self._registration_error("invalid_client_metadata", "unsupported_grant_types")
        response_types = document.get("response_types")
        if response_types is not None and (
            not isinstance(response_types, list) or "code" not in response_types
        ):
            return self._registration_error("invalid_client_metadata", "unsupported_response_types")
        override = document.get("token_endpoint_auth_method") not in (None, "none")
        with self._lock:
            if len(self._clients) >= MAX_CLIENTS:
                return self._registration_error("invalid_client_metadata", "too_many_clients")
            client_id = "probe-client-" + secrets.token_urlsafe(12)
            self._clients[client_id] = list(uris)
        self._log.record(
            "oauth.register",
            True,
            outcome="registered_public_override" if override else "registered",
        )
        return json_response(
            201,
            {
                "client_id": client_id,
                "client_id_issued_at": int(time.time()),
                "redirect_uris": list(uris),
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            },
            headers=[("Pragma", "no-cache")],
        )

    def _registration_error(self, error: str, outcome: str) -> Response:
        self._log.record("oauth.register", False, outcome=outcome)
        return json_response(400, {"error": error})

    def _client_redirect_uris(self, client_id: str):
        """(redirect URIs, registration kind) or (None, refusal outcome)."""
        with self._lock:
            registered = self._clients.get(client_id)
        if registered is not None:
            return registered, "dcr"
        if not cimd_url_allowed(client_id):
            return None, "unknown_client"
        if not self.allow_cimd_fetch:
            return None, "cimd_disabled"
        with self._lock:
            cached = self._cimd.get(client_id, False)
        if cached is False:
            try:
                document = self._fetch_document(client_id)
            except Exception:  # noqa: BLE001 - any fetch failure refuses the client
                document = None
            cached = cimd_redirect_uris(document, client_id)
            with self._lock:
                self._cimd[client_id] = cached
            self._log.record(
                "oauth.cimd_fetch",
                cached is not None,
                outcome="accepted" if cached is not None else "rejected",
            )
        if cached is None:
            return None, "cimd_document_rejected"
        return cached, "cimd"

    def authorize_page(self, query: str) -> Response:
        params = single_values(query)
        if params is None:
            return self._authorize_refusal("duplicate_parameters", "同じ項目が複数回指定されました。")
        client_id = params.get("client_id")
        redirect_uri = params.get("redirect_uri")
        if not client_id or not redirect_uri:
            return self._authorize_refusal("missing_client_or_redirect", "client_id と redirect_uri が必要です。")
        uris, kind = self._client_redirect_uris(client_id)
        if uris is None:
            return self._authorize_refusal(kind, "接続元を確認できません（%s）。" % kind)
        if redirect_uri not in uris:
            return self._authorize_refusal("redirect_uri_not_registered", "戻り先が登録されていません。")
        state = params.get("state")
        if state is not None and len(state) > 512:
            return self._authorize_redirect_error(redirect_uri, None, "invalid_request", "state_too_long")
        if params.get("response_type") != "code":
            return self._authorize_redirect_error(redirect_uri, state, "unsupported_response_type", "unsupported_response_type")
        challenge = params.get("code_challenge")
        if (
            params.get("code_challenge_method") != "S256"
            or not isinstance(challenge, str)
            or not _CHALLENGE_PATTERN.fullmatch(challenge)
        ):
            return self._authorize_redirect_error(redirect_uri, state, "invalid_request", "pkce_s256_required")
        if params.get("resource") != self.resource:
            return self._authorize_redirect_error(redirect_uri, state, "invalid_target", "resource_mismatch")
        now = self._clock()
        with self._lock:
            for key in [key for key, item in self._pending.items() if item["expires"] <= now]:
                del self._pending[key]
            if len(self._pending) >= MAX_PENDING:
                self._log.record("oauth.authorize", False, outcome="too_many_pending")
                return html_response(503, page("混雑", "<p>処理中の許可が多すぎます。</p>"))
            request_id = secrets.token_urlsafe(24)
            self._pending[request_id] = {
                "client_id": client_id,
                "redirect_uri": redirect_uri,
                "challenge": challenge,
                "state": state,
                "kind": kind,
                "expires": now + PENDING_AUTHORIZATION_SECONDS,
                "attempts": 0,
            }
        self._log.record("oauth.authorize", True, outcome="page_shown_" + kind)
        return html_response(200, self._approval_page(request_id, kind, redirect_uri, None))

    def _approval_page(self, request_id: str, kind: str, redirect_uri: str, message) -> str:
        host = urllib.parse.urlsplit(redirect_uri).hostname or ""
        notice = '<p class="error">%s</p>' % html.escape(message) if message else ""
        body = (
            "<h1>接続の許可（到達確認の受け口）</h1>"
            "<p>この画面は外部AIの到達確認（Issue #443）用の受け口が表示しています。"
            "Kagiroi の承認画面ではありません。</p>"
            "<p>接続元の登録方式: %s<br>許可した後に戻る先: %s</p>%s"
            '<form method="post" action="/oauth/authorize">'
            '<input type="hidden" name="request_id" value="%s">'
            "<p><label>Mac の端末に表示された8文字の承認コード<br>"
            '<input name="approval_code" autocomplete="off" autocapitalize="characters" '
            'spellcheck="false" maxlength="16"></label></p>'
            '<p><button type="submit" name="action" value="approve">許可する</button>'
            '<button type="submit" name="action" value="deny">拒否する</button></p></form>'
            '<p class="note">承認コードは一度だけ使えます。コードを結果の記録や会話に書かないでください。</p>'
            % (html.escape(kind), html.escape(host), notice, html.escape(request_id))
        )
        return page("到達確認の受け口: 接続の許可", body)

    def _authorize_refusal(self, outcome: str, message: str) -> Response:
        self._log.record("oauth.authorize", False, outcome=outcome)
        body = "<h1>接続を許可できません</h1><p>%s</p>" % html.escape(message)
        return html_response(400, page("到達確認の受け口: 許可できません", body))

    def _authorize_redirect_error(self, redirect_uri: str, state, error: str, outcome: str) -> Response:
        self._log.record("oauth.authorize", False, outcome=outcome)
        return redirect_response(redirect_uri, {"error": error, "state": state, "iss": self.issuer})

    def _approval_matches(self, entered: str) -> bool:
        normalized = "".join(character for character in entered.upper() if character not in " -")
        return hmac.compare_digest(normalized.encode("utf-8"), self._approval_code.encode("utf-8"))

    def authorize_submit(self, body: bytes) -> Response:
        try:
            form = single_values(body.decode("utf-8"))
        except UnicodeDecodeError:
            form = None
        if form is None:
            return self._approval_refusal("malformed_form", "送信内容を読めません。")
        request_id = form.get("request_id") or ""
        action = form.get("action") or "approve"
        now = self._clock()
        with self._lock:
            pending = self._pending.get(request_id)
            if pending is None or pending["expires"] <= now:
                self._pending.pop(request_id, None)
                expired = True
            else:
                expired = False
            if not expired and action == "deny":
                del self._pending[request_id]
            elif not expired and not self._approval_matches(form.get("approval_code") or ""):
                pending["attempts"] += 1
                if pending["attempts"] >= APPROVAL_ATTEMPTS:
                    del self._pending[request_id]
                    outcome = "too_many_attempts"
                else:
                    outcome = "wrong_code"
            elif not expired:
                del self._pending[request_id]
                self._rotate_approval_code()
                code = secrets.token_urlsafe(32)
                self._codes[digest(code)] = {
                    "client_id": pending["client_id"],
                    "redirect_uri": pending["redirect_uri"],
                    "challenge": pending["challenge"],
                    "family": secrets.token_hex(8),
                    "expires": now + AUTHORIZATION_CODE_SECONDS,
                    "used": False,
                }
                self._prune_codes(now)
                outcome = "approved"
        if expired:
            return self._approval_refusal("unknown_or_expired_request", "この許可の画面は期限切れです。接続をやり直してください。")
        if action == "deny":
            self._log.record("oauth.approval", False, outcome="denied")
            return redirect_response(
                pending["redirect_uri"],
                {"error": "access_denied", "state": pending["state"], "iss": self.issuer},
            )
        if outcome == "too_many_attempts":
            return self._approval_refusal(outcome, "承認コードの誤りが続いたため、この許可の画面を閉じました。")
        if outcome == "wrong_code":
            self._log.record("oauth.approval", False, outcome=outcome)
            return html_response(
                400,
                self._approval_page(request_id, pending["kind"], pending["redirect_uri"], "承認コードが違います。"),
            )
        self._log.record("oauth.approval", True, outcome=outcome)
        return redirect_response(
            pending["redirect_uri"],
            {"code": code, "state": pending["state"], "iss": self.issuer},
        )

    def _approval_refusal(self, outcome: str, message: str) -> Response:
        self._log.record("oauth.approval", False, outcome=outcome)
        body = "<h1>接続を許可できません</h1><p>%s</p>" % html.escape(message)
        return html_response(400, page("到達確認の受け口: 許可できません", body))

    def _prune_codes(self, now: float) -> None:
        for key in [key for key, item in self._codes.items() if item["expires"] + 600 <= now]:
            del self._codes[key]
        while len(self._codes) > MAX_GRANTS:
            self._codes.popitem(last=False)

    def token(self, body: bytes) -> Response:
        try:
            form = single_values(body.decode("utf-8"))
        except UnicodeDecodeError:
            form = None
        if form is None:
            return self._token_error("invalid_request", "malformed_form")
        grant_type = form.get("grant_type")
        if grant_type == "authorization_code":
            return self._token_from_code(form)
        if grant_type == "refresh_token":
            return self._token_from_refresh(form)
        return self._token_error("unsupported_grant_type", "unsupported_grant_type")

    def _token_error(self, error: str, outcome: str) -> Response:
        self._log.record("oauth.token", False, outcome=outcome)
        return json_response(400, {"error": error}, headers=[("Pragma", "no-cache")])

    def _token_from_code(self, form: dict) -> Response:
        code = form.get("code")
        verifier = form.get("code_verifier")
        client_id = form.get("client_id")
        redirect_uri = form.get("redirect_uri")
        resource = form.get("resource")
        if not code or not verifier or not client_id or not redirect_uri:
            return self._token_error("invalid_request", "missing_parameter")
        now = self._clock()
        with self._lock:
            entry = self._codes.get(digest(code))
            if entry is None:
                failure = ("invalid_grant", "code_unknown")
            elif entry["used"]:
                # A reused code revokes everything issued from it.
                self._revoke(entry["family"])
                failure = ("invalid_grant", "code_reused")
            else:
                # Single use: any redemption attempt spends the code.
                entry["used"] = True
                if now >= entry["expires"]:
                    failure = ("invalid_grant", "code_expired")
                elif client_id != entry["client_id"]:
                    failure = ("invalid_grant", "client_mismatch")
                elif redirect_uri != entry["redirect_uri"]:
                    failure = ("invalid_grant", "redirect_mismatch")
                elif not _VERIFIER_PATTERN.fullmatch(verifier) or not hmac.compare_digest(
                    s256_challenge(verifier), entry["challenge"]
                ):
                    failure = ("invalid_grant", "pkce_mismatch")
                elif resource != self.resource:
                    failure = ("invalid_target", "resource_mismatch")
                else:
                    failure = None
                    tokens = self._issue(entry["client_id"], entry["family"], now)
        if failure is not None:
            return self._token_error(*failure)
        self._log.record("oauth.token", True, outcome="issued_from_code")
        return json_response(200, tokens, headers=[("Pragma", "no-cache")])

    def _token_from_refresh(self, form: dict) -> Response:
        refresh = form.get("refresh_token")
        client_id = form.get("client_id")
        resource = form.get("resource")
        if not refresh or not client_id:
            return self._token_error("invalid_request", "missing_parameter")
        now = self._clock()
        key = digest(refresh)
        with self._lock:
            entry = self._refresh.get(key)
            if entry is None:
                family = self._spent_refresh.get(key)
                if family is not None:
                    # A rotated-out refresh token came back: revoke the grant.
                    self._revoke(family)
                    failure = ("invalid_grant", "refresh_reused")
                else:
                    failure = ("invalid_grant", "refresh_unknown")
            elif entry["family"] in self._revoked or now >= entry["expires"]:
                del self._refresh[key]
                failure = ("invalid_grant", "refresh_expired")
            elif client_id != entry["client_id"]:
                failure = ("invalid_grant", "client_mismatch")
            elif resource is not None and resource != self.resource:
                failure = ("invalid_target", "resource_mismatch")
            else:
                failure = None
                del self._refresh[key]
                self._spent_refresh[key] = entry["family"]
                while len(self._spent_refresh) > MAX_GRANTS:
                    self._spent_refresh.popitem(last=False)
                tokens = self._issue(entry["client_id"], entry["family"], now)
        if failure is not None:
            return self._token_error(*failure)
        self._log.record("oauth.token", True, outcome="refreshed")
        return json_response(200, tokens, headers=[("Pragma", "no-cache")])

    def _issue(self, client_id: str, family: str, now: float) -> dict:
        access = secrets.token_urlsafe(32)
        refresh = secrets.token_urlsafe(32)
        for table in (self._access, self._refresh):
            for key in [key for key, item in table.items() if item["expires"] <= now]:
                del table[key]
            while len(table) >= MAX_GRANTS:
                table.popitem(last=False)
        self._access[digest(access)] = {
            "client_id": client_id,
            "family": family,
            "expires": now + ACCESS_TOKEN_SECONDS,
        }
        self._refresh[digest(refresh)] = {
            "client_id": client_id,
            "family": family,
            "expires": now + REFRESH_TOKEN_SECONDS,
        }
        return {
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": ACCESS_TOKEN_SECONDS,
            "refresh_token": refresh,
        }

    def _revoke(self, family: str) -> None:
        self._revoked.add(family)
        for table in (self._access, self._refresh):
            for key in [key for key, item in table.items() if item["family"] == family]:
                del table[key]


def normalize_public_base_url(value: str) -> str:
    parts = urllib.parse.urlsplit(value)
    if parts.scheme not in ("http", "https") or not parts.hostname:
        raise ValueError("--public-base-url must be an http(s) URL with a host")
    if parts.path not in ("", "/") or parts.query or parts.fragment or parts.username or parts.password:
        raise ValueError("--public-base-url must be scheme://host[:port] without a path")
    return "%s://%s" % (parts.scheme, parts.netloc)


class HttpApp:
    """Routes one HTTP request of the probe to MCP or to the OAuth server."""

    def __init__(self, core: ProbeCore, log: ResultLog, out):
        self.core = core
        self.log = log
        self.out = out
        self.oauth = None
        self.base_url = ""
        self.allowed_origins = frozenset()
        self._sessions = collections.OrderedDict()
        self._lock = threading.Lock()

    def configure(self, port: int, base_url: str) -> None:
        self.base_url = base_url
        self.allowed_origins = frozenset(
            {"http://127.0.0.1:%d" % port, "http://localhost:%d" % port, base_url}
        )

    def origin_allowed(self, handler) -> bool:
        origin = handler.headers.get("Origin")
        return origin is None or origin in self.allowed_origins

    def dispatch(self, handler, verb: str) -> None:
        target = urllib.parse.urlsplit(handler.path)
        path, query = target.path, target.query
        handler.probe_body_pending = request_has_body(handler)
        try:
            if path in ("/mcp", "/mcp/"):
                return self._mcp(handler, verb)
            if path in PROTECTED_RESOURCE_PATHS:
                return self._metadata(handler, verb, "oauth.protected_resource_metadata")
            if path == AUTHORIZATION_SERVER_PATH:
                return self._metadata(handler, verb, "oauth.authorization_server_metadata")
            if path == OPENID_CONFIGURATION_PATH:
                self.log.record("oauth.openid_configuration", False, outcome="not_provided")
                return send(handler, json_response(404, {"error": "not_found"}))
            if path in ("/oauth/register", "/oauth/authorize", "/oauth/token"):
                return self._oauth(handler, verb, path, query)
            self.log.record("http.not_found", False, outcome=verb.lower())
            return send(handler, json_response(404, {"error": "not_found"}))
        except (BrokenPipeError, ConnectionResetError):
            handler.close_connection = True
        except Exception:  # noqa: BLE001 - the probe must answer, never crash
            self.log.record("http.internal_error", False)
            handler.close_connection = True
            try:
                send(handler, json_response(500, {"error": "internal_error"}))
            except OSError:
                pass

    def _metadata(self, handler, verb: str, method: str) -> None:
        if verb != "GET":
            self.log.record(method, False, outcome="method_not_allowed")
            return send(handler, json_response(405, {"error": "method_not_allowed"}, [("Allow", "GET")]))
        if self.oauth is None:
            self.log.record(method, False, outcome="auth_disabled")
            return send(handler, json_response(404, {"error": "not_found"}))
        self.log.record(method, True)
        if method == "oauth.protected_resource_metadata":
            return send(handler, json_response(200, self.oauth.protected_resource_metadata()))
        return send(handler, json_response(200, self.oauth.authorization_server_metadata()))

    def _oauth(self, handler, verb: str, path: str, query: str) -> None:
        method = {
            "/oauth/register": "oauth.register",
            "/oauth/authorize": "oauth.authorize",
            "/oauth/token": "oauth.token",
        }[path]
        if self.oauth is None:
            self.log.record(method, False, outcome="auth_disabled")
            handler.close_connection = True
            return send(handler, json_response(404, {"error": "not_found"}))
        if path == "/oauth/authorize" and verb == "GET":
            return send(handler, self.oauth.authorize_page(query))
        if verb != "POST":
            self.log.record(method, False, outcome="method_not_allowed")
            handler.close_connection = True
            return send(handler, json_response(405, {"error": "method_not_allowed"}))
        if path == "/oauth/authorize" and not self.origin_allowed(handler):
            self.log.record("oauth.approval", False, outcome="origin_rejected")
            handler.close_connection = True
            return send(handler, json_response(403, {"error": "origin_not_allowed"}))
        body = read_body(handler, MAX_FORM_BODY_BYTES)
        if body is None:
            self.log.record(method, False, outcome="unreadable_body")
            return None
        if path == "/oauth/register":
            return send(handler, self.oauth.register(body))
        if path == "/oauth/authorize":
            return send(handler, self.oauth.authorize_submit(body))
        return send(handler, self.oauth.token(body))

    def _session_known(self, session: str) -> bool:
        with self._lock:
            return session in self._sessions

    def _new_session(self) -> str:
        session = secrets.token_hex(16)
        with self._lock:
            self._sessions[session] = True
            while len(self._sessions) > MAX_SESSIONS:
                self._sessions.popitem(last=False)
        return session

    def _mcp(self, handler, verb: str) -> None:
        if verb == "GET":
            # No server-initiated stream: Streamable HTTP lets the server refuse GET.
            self.log.record("http.mcp_get", False, outcome="method_not_allowed")
            return send(handler, json_response(405, {"error": "method_not_allowed"}, [("Allow", "POST, DELETE")]))
        if verb not in ("POST", "DELETE"):
            self.log.record("http.mcp", False, outcome="method_not_allowed")
            handler.close_connection = True
            return send(handler, json_response(405, {"error": "method_not_allowed"}, [("Allow", "POST, DELETE")]))
        if not self.origin_allowed(handler):
            self.log.record("http.mcp", False, outcome="origin_rejected")
            handler.close_connection = True
            return send(handler, json_response(403, {"error": "origin_not_allowed"}))
        if self.oauth is not None:
            state = self.oauth.check_bearer(handler.headers.get("Authorization"))
            if state != "valid":
                self.log.record("mcp.authorization", False, outcome=state)
                handler.close_connection = True
                return send(
                    handler,
                    json_response(
                        401,
                        {"error": "unauthorized"},
                        [("WWW-Authenticate", self.oauth.unauthorized_header(state))],
                    ),
                )
        session = handler.headers.get("Mcp-Session-Id")
        if verb == "DELETE":
            with self._lock:
                known = session is not None and self._sessions.pop(session, None) is not None
            self.log.record("mcp.session_delete", known, outcome="deleted" if known else "unknown_session")
            return send(handler, Response(200 if known else 404))
        if session is not None and not self._session_known(session):
            self.log.record("mcp.session", False, outcome="unknown_session")
            handler.close_connection = True
            return send(handler, json_response(404, rpc_error(None, SESSION_NOT_FOUND, "Session not found")))
        body = read_body(handler, MAX_MCP_BODY_BYTES)
        if body is None:
            self.log.record("http.mcp", False, outcome="unreadable_body")
            return None
        try:
            payload = json.loads(body.decode("utf-8"))
        except (UnicodeDecodeError, ValueError, RecursionError):
            self.log.record("mcp.parse", False, outcome="parse_error")
            return send(handler, json_response(400, rpc_error(None, PARSE_ERROR, "Parse error")))
        response, initialized = self.core.handle_payload(payload)
        headers = []
        if initialized and session is None:
            headers.append(("Mcp-Session-Id", self._new_session()))
        if response is None:
            return send(handler, Response(202, headers=headers))
        return send(handler, json_response(200, response, headers))


def request_has_body(handler) -> bool:
    if handler.headers.get("Transfer-Encoding") is not None:
        return True
    length = handler.headers.get("Content-Length")
    return length is not None and length.strip() not in ("", "0")


def send(handler, response: Response) -> None:
    if getattr(handler, "probe_body_pending", False):
        # A request body that was not read must not be taken as the next
        # request on this keep-alive connection.
        handler.close_connection = True
    handler.send_response(response.status)
    if response.content_type:
        handler.send_header("Content-Type", response.content_type)
    handler.send_header("Content-Length", str(len(response.body)))
    handler.send_header("Cache-Control", "no-store")
    handler.send_header("X-Content-Type-Options", "nosniff")
    for name, value in response.headers:
        handler.send_header(name, value)
    if handler.close_connection:
        handler.send_header("Connection", "close")
    handler.end_headers()
    if response.body and handler.command != "HEAD":
        handler.wfile.write(response.body)


def read_body(handler, limit: int):
    """The request body, or None after an error response has been sent."""
    encoding = handler.headers.get("Transfer-Encoding")
    if encoding is not None:
        if encoding.strip().lower() != "chunked":
            handler.close_connection = True
            send(handler, json_response(501, {"error": "unsupported_transfer_encoding"}))
            return None
        return read_chunked(handler, limit)
    length = handler.headers.get("Content-Length")
    if length is None:
        handler.close_connection = True
        send(handler, json_response(411, {"error": "length_required"}))
        return None
    try:
        size = int(length)
    except ValueError:
        size = -1
    if size < 0:
        handler.close_connection = True
        send(handler, json_response(400, {"error": "bad_content_length"}))
        return None
    if size > limit:
        handler.close_connection = True
        send(handler, json_response(413, {"error": "body_too_large"}))
        return None
    data = handler.rfile.read(size)
    if len(data) != size:
        handler.close_connection = True
        return None
    handler.probe_body_pending = False
    return data


def read_chunked(handler, limit: int):
    body = bytearray()
    while True:
        line = handler.rfile.readline(1024)
        try:
            size = int(line.split(b";", 1)[0].strip(), 16)
        except ValueError:
            size = -1
        if not line.endswith(b"\n") or size < 0:
            handler.close_connection = True
            send(handler, json_response(400, {"error": "bad_chunk"}))
            return None
        if size == 0:
            while True:
                trailer = handler.rfile.readline(1024)
                if trailer in (b"\r\n", b"\n", b""):
                    handler.probe_body_pending = False
                    return bytes(body)
        if len(body) + size > limit:
            handler.close_connection = True
            send(handler, json_response(413, {"error": "body_too_large"}))
            return None
        chunk = handler.rfile.read(size)
        if len(chunk) != size or handler.rfile.readline(4) not in (b"\r\n", b"\n"):
            handler.close_connection = True
            send(handler, json_response(400, {"error": "bad_chunk"}))
            return None
        body.extend(chunk)


class ProbeRequestHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = SERVER_NAME + "/" + SERVER_VERSION
    sys_version = ""
    timeout = 120

    def log_message(self, format, *args):  # noqa: A002 - the stdlib signature
        # The default line holds the request target (queries included); the
        # probe writes its own count-only lines instead.
        return

    def do_GET(self):
        self.server.app.dispatch(self, "GET")

    def do_POST(self):
        self.server.app.dispatch(self, "POST")

    def do_DELETE(self):
        self.server.app.dispatch(self, "DELETE")

    def do_PUT(self):
        self.server.app.dispatch(self, "PUT")

    def do_PATCH(self):
        self.server.app.dispatch(self, "PATCH")

    def do_OPTIONS(self):
        self.server.app.dispatch(self, "OPTIONS")


class ProbeHTTPServer(http.server.ThreadingHTTPServer):
    daemon_threads = True
    block_on_close = False

    def __init__(self, address, handler_class, app):
        self.app = app
        super().__init__(address, handler_class)


def make_http_server(
    port: int = DEFAULT_PORT,
    auth: str = "none",
    public_base_url=None,
    results_path=None,
    allow_cimd_fetch: bool = False,
    clock=time.monotonic,
    out=None,
    fetch_document=None,
) -> ProbeHTTPServer:
    """Binds 127.0.0.1:port and returns the server; serve_forever() runs it."""
    out = out if out is not None else sys.stderr
    if auth not in ("none", "oauth"):
        raise ValueError("auth must be none or oauth")
    base = normalize_public_base_url(public_base_url) if public_base_url else None
    log = ResultLog(results_path, "http", auth, stream=out)
    core = ProbeCore(log, clock=clock, out=out)
    app = HttpApp(core, log, out)
    try:
        server = ProbeHTTPServer((LISTEN_HOST, port), ProbeRequestHandler, app)
    except OSError:
        log.close()
        raise
    bound_port = server.server_address[1]
    base = base or "http://%s:%d" % (LISTEN_HOST, bound_port)
    app.configure(bound_port, base)
    out.write(
        "[probe] %s %s: transport=http auth=%s listen=http://%s:%d/mcp public_base=%s results=%s\n"
        % (
            SERVER_NAME,
            SERVER_VERSION,
            auth,
            LISTEN_HOST,
            bound_port,
            base,
            results_path or "none",
        )
    )
    out.write("[probe] fixed answers only; stop with Ctrl-C\n")
    out.flush()
    if auth == "oauth":
        app.oauth = OAuthServer(
            issuer=base,
            resource=base + "/mcp",
            log=log,
            clock=clock,
            out=out,
            allow_cimd_fetch=allow_cimd_fetch,
            fetch_document=fetch_document,
        )
    return server


def write_message(stream, message) -> None:
    stream.write(json.dumps(message, separators=(",", ":")).encode("utf-8") + b"\n")
    stream.flush()


def serve_stdio(core: ProbeCore, instream, outstream) -> None:
    """Newline-delimited JSON-RPC: one message per line in, one per line out."""
    while True:
        line = instream.readline(MAX_STDIO_LINE_BYTES + 1)
        if not line:
            return
        if len(line) > MAX_STDIO_LINE_BYTES and not line.endswith(b"\n"):
            while True:
                rest = instream.readline(MAX_STDIO_LINE_BYTES + 1)
                if not rest or rest.endswith(b"\n"):
                    break
            core.log.record("mcp.parse", False, outcome="message_too_large")
            write_message(outstream, rpc_error(None, INVALID_REQUEST, "Message too large"))
            continue
        text = line.strip()
        if not text:
            continue
        try:
            payload = json.loads(text.decode("utf-8"))
        except (UnicodeDecodeError, ValueError, RecursionError):
            core.log.record("mcp.parse", False, outcome="parse_error")
            write_message(outstream, rpc_error(None, PARSE_ERROR, "Parse error"))
            continue
        try:
            response, _ = core.handle_payload(payload)
        except Exception:  # noqa: BLE001 - one bad message must not stop the probe
            core.log.record("mcp.internal_error", False)
            response = rpc_error(None, INTERNAL_ERROR, "Internal error")
        if response is not None:
            write_message(outstream, response)


class LoopbackApp:
    def __init__(self, log: ResultLog):
        self.log = log
        self.answered = threading.Event()


class LoopbackHandler(http.server.BaseHTTPRequestHandler):
    """P9: counts GET /hit and answers ok. It is not Kagiroi's approval API."""

    protocol_version = "HTTP/1.1"
    server_version = SERVER_NAME + "-loopback/" + SERVER_VERSION
    sys_version = ""
    timeout = 60

    def log_message(self, format, *args):  # noqa: A002 - the stdlib signature
        return

    def _answer(self, status: int, text: str) -> None:
        send(self, Response(status, text.encode("ascii"), "text/plain; charset=utf-8"))

    def do_GET(self):
        self.probe_body_pending = request_has_body(self)
        log = self.server.app.log
        if urllib.parse.urlsplit(self.path).path == "/hit":
            log.record("loopback.hit", True)
            self._answer(200, "ok\n")
            self.server.app.answered.set()
            return
        log.record("loopback.not_found", False)
        return self._answer(404, "not found\n")

    def _refuse(self):
        self.server.app.log.record("loopback.method_not_allowed", False)
        self.close_connection = True
        return self._answer(405, "method not allowed\n")

    do_POST = _refuse
    do_PUT = _refuse
    do_DELETE = _refuse
    do_PATCH = _refuse
    do_OPTIONS = _refuse


def make_loopback_server(port: int, results_path=None, out=None) -> ProbeHTTPServer:
    out = out if out is not None else sys.stderr
    log = ResultLog(results_path, "loopback", "none", stream=out)
    try:
        server = ProbeHTTPServer((LISTEN_HOST, port), LoopbackHandler, LoopbackApp(log))
    except OSError:
        log.close()
        raise
    out.write(
        "[probe] loopback receiver: GET http://%s:%d/hit answers ok and counts hits; results=%s\n"
        % (LISTEN_HOST, server.server_address[1], results_path or "none")
    )
    out.flush()
    return server


def wait_for_loopback_hit(server, seconds: int) -> bool:
    """Serve P9 until a successful response or the observation window ends."""
    worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.1})
    worker.start()
    try:
        return server.app.answered.wait(seconds)
    finally:
        server.shutdown()
        worker.join()


def port_number(text: str) -> int:
    value = int(text)
    if not 0 <= value <= 65535:
        raise argparse.ArgumentTypeError("port must be 0..65535")
    return value


def parse_args(argv):
    parser = argparse.ArgumentParser(
        prog="probe_server.py",
        description=(
            "Harmless MCP reachability probe (Issue #443). Fixed answers only; "
            "no Kagiroi code, data or secrets."
        ),
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--transport", choices=("http", "stdio"))
    mode.add_argument("--loopback-receiver", type=port_number, metavar="PORT")
    parser.add_argument("--wait-for-hit", type=int, metavar="SECONDS",
                        help="stop the loopback receiver after answering /hit or after 1..86400 seconds")
    parser.add_argument("--port", type=port_number, help="HTTP port on 127.0.0.1 (default %d)" % DEFAULT_PORT)
    parser.add_argument("--auth", choices=("none", "oauth"), default="none")
    parser.add_argument("--public-base-url", help="externally visible scheme://host[:port] for OAuth metadata")
    parser.add_argument("--results", help="append counts and outcomes as JSON lines to this file")
    parser.add_argument(
        "--allow-cimd-fetch",
        action="store_true",
        help="allow one outbound HTTPS GET of an https client_id metadata document",
    )
    args = parser.parse_args(argv)
    if args.transport != "http":
        for given, flag in (
            (args.port is not None, "--port"),
            (args.auth != "none", "--auth oauth"),
            (args.public_base_url is not None, "--public-base-url"),
            (args.allow_cimd_fetch, "--allow-cimd-fetch"),
        ):
            if given:
                parser.error("%s needs --transport http" % flag)
    elif args.auth != "oauth" and (args.public_base_url is not None or args.allow_cimd_fetch):
        parser.error("--public-base-url and --allow-cimd-fetch need --auth oauth")
    if args.wait_for_hit is not None and (args.loopback_receiver is None or not 1 <= args.wait_for_hit <= 86400):
        parser.error("--wait-for-hit requires --loopback-receiver and 1..86400 seconds")
    if args.public_base_url is not None:
        try:
            normalize_public_base_url(args.public_base_url)
        except ValueError as error:
            parser.error(str(error))
    return args


def print_summary(log: ResultLog, out) -> None:
    out.write("[probe] stopped. counts since start:\n")
    for method, tool, ok, count in log.summary():
        out.write(
            "[probe]   %s%s %s: %d\n"
            % (method, " " + tool if tool else "", "ok" if ok else "refused", count)
        )
    out.flush()


def main(argv=None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    out = sys.stderr
    if args.loopback_receiver is not None:
        server = make_loopback_server(args.loopback_receiver, args.results, out)
    elif args.transport == "http":
        server = make_http_server(
            port=DEFAULT_PORT if args.port is None else args.port,
            auth=args.auth,
            public_base_url=args.public_base_url,
            results_path=args.results,
            allow_cimd_fetch=args.allow_cimd_fetch,
            out=out,
        )
    else:
        log = ResultLog(args.results, "stdio", "none", stream=out)
        core = ProbeCore(log, out=out)
        out.write(
            "[probe] %s %s: transport=stdio (JSON-RPC on stdin/stdout) results=%s\n"
            % (SERVER_NAME, SERVER_VERSION, args.results or "none")
        )
        out.flush()
        try:
            serve_stdio(core, sys.stdin.buffer, sys.stdout.buffer)
        except (KeyboardInterrupt, BrokenPipeError):
            pass
        finally:
            print_summary(log, out)
            log.close()
        return 0
    try:
        if args.wait_for_hit is not None:
            if not wait_for_loopback_hit(server, args.wait_for_hit):
                out.write("[probe] no completed /hit response within the observation window\n")
                return 3
        else:
            server.serve_forever(poll_interval=0.5)
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        print_summary(server.app.log, out)
        server.app.log.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
