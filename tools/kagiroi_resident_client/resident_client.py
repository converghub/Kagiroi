#!/usr/bin/env python3
"""Local test client of the Kagiroi resident entrance (Issue #448, work unit 7a).

A developer tool, not part of the product surface. It applies with an owner's
invitation, polls for the owner's decision, keeps the credential it receives
in a private file it creates (mode 0600) in a directory the user names, and
sends typed resident operations (SPEC-EXTERNAL-RESIDENT-V1 section 6) to the
entrance on this Mac. Every answer is printed as one JSON object.

A token or poll secret is sent only in the Authorization header, never in a
URL, and is never printed: answers show "<saved>" where one was. The entrance
must be http://127.0.0.1:<port>: it listens on IPv4 loopback only, and
`localhost` may reach a process on [::1] first. The invitation ID and code are
read from the terminal (the code without echo) or from two lines of standard
input, never from the command line. One command at a time uses a directory.

Python 3.9 standard library only. Examples:

  resident_client.py --dir ~/.kagiroi-resident --url http://127.0.0.1:12082 describe
  resident_client.py --dir ~/.kagiroi-resident apply
  resident_client.py --dir ~/.kagiroi-resident poll
  resident_client.py --dir ~/.kagiroi-resident op interact \\
      --input '{"panel": "progress", "action": "message", "text": "hello"}'
  resident_client.py --dir ~/.kagiroi-resident observe --operation rop-...
"""

from __future__ import annotations

import argparse
import contextlib
import fcntl
import getpass
import http.client
import json
import os
import re
import secrets
import stat
import sys
import urllib.parse

STATE_FILE = "resident-client.json"
LOCK_FILE = "resident-client.lock"
STATE_SCHEMA = "kagiroi.resident_client.state.v1"
OPERATION_SCHEMA = "kagiroi.resident.operation.v1"
OPERATIONS = (
    "describe", "observe", "read", "write", "execute", "validate", "interact",
    "consult", "consult_codex", "report_measurement", "handoff", "cancel", "leave",
)
SECRETS = ("poll_secret", "access_token", "refresh_token")
SAVED = "<saved>"
MAX_STATE_BYTES = 1024 * 1024
MAX_ANSWER_BYTES = 16 * 1024 * 1024
TIMEOUT_S = 30
OPERATION_ID = re.compile(r"rop-[0-9a-f]{64}")
TOKEN = re.compile(r"[A-Za-z0-9_-]{1,128}")


class ClientError(Exception):
    """Something this client refuses to do; nothing was sent."""


def entrance_url(url):
    """The entrance's base URL: http, 127.0.0.1, a port, nothing else."""
    parsed = urllib.parse.urlsplit(url or "")
    if parsed.hostname == "localhost":
        raise ClientError("use http://127.0.0.1:<port>: the entrance listens on IPv4 loopback "
                          "only, and localhost may reach a process on [::1] first")
    if (parsed.scheme != "http" or parsed.hostname != "127.0.0.1"
            or parsed.port is None or parsed.path not in ("", "/") or parsed.query
            or parsed.fragment or parsed.username or parsed.password):
        raise ClientError("the entrance must be http://127.0.0.1:<port>")
    return f"http://127.0.0.1:{parsed.port}"


class Store:
    """The client's state: one private file (0600) in the named directory,
    created 0700 when absent, replaced atomically."""

    def __init__(self, directory):
        self.directory = os.path.abspath(os.path.expanduser(directory))
        self.path = os.path.join(self.directory, STATE_FILE)

    def ensure_directory(self):
        if not os.path.lexists(self.directory):
            os.makedirs(self.directory, mode=0o700)
        info = os.lstat(self.directory)
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid():
            raise ClientError("the credential directory must be a directory of this user")

    @contextlib.contextmanager
    def locked(self):
        """One command at a time in this directory: a second one waits, so
        two commands never rotate the same refresh token."""
        self.ensure_directory()
        flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)
        descriptor = os.open(os.path.join(self.directory, LOCK_FILE), flags, 0o600)
        try:
            fcntl.flock(descriptor, fcntl.LOCK_EX)
            yield
        finally:
            os.close(descriptor)

    def load(self):
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_CLOEXEC", 0)
        try:
            descriptor = os.open(self.path, flags)
        except FileNotFoundError:
            return {"schema": STATE_SCHEMA}
        with os.fdopen(descriptor, "rb") as handle:
            info = os.fstat(handle.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                    or info.st_mode & 0o077):
                raise ClientError("the state file must be a private file of this user")
            data = handle.read(MAX_STATE_BYTES + 1)
        if len(data) > MAX_STATE_BYTES:
            raise ClientError("the state file is too large")
        try:
            state = json.loads(data.decode("utf-8"))
        except ValueError:
            raise ClientError("the state file is not JSON") from None
        if not isinstance(state, dict) or state.get("schema") != STATE_SCHEMA:
            raise ClientError("the state file is not this client's")
        return state

    def save(self, state):
        self.ensure_directory()
        temporary = os.path.join(
            self.directory, f".{STATE_FILE}.{os.getpid()}.{secrets.token_hex(8)}.tmp")
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(temporary, flags, 0o600)
        try:
            with os.fdopen(descriptor, "wb") as handle:
                handle.write(json.dumps(state, indent=2, sort_keys=True).encode("utf-8"))
                handle.flush()
                os.fsync(handle.fileno())
            os.replace(temporary, self.path)
            # The rename itself is durable before the command reports.
            directory = os.open(self.directory, os.O_RDONLY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        except BaseException:
            try:
                os.unlink(temporary)
            except FileNotFoundError:
                pass
            raise


def request(base, method, path, token=None, body=None):
    """One request; the token only in the Authorization header."""
    parsed = urllib.parse.urlsplit(base)
    headers = {"Accept": "application/json"}
    payload = None
    if token is not None:
        if not TOKEN.fullmatch(token):
            raise ClientError("the saved token is malformed")
        headers["Authorization"] = "Bearer " + token
    if body is not None:
        payload = json.dumps(body, ensure_ascii=False).encode("utf-8")
        headers["Content-Type"] = "application/json"
    connection = http.client.HTTPConnection(parsed.hostname, parsed.port, timeout=TIMEOUT_S)
    try:
        connection.request(method, path, body=payload, headers=headers)
        response = connection.getresponse()
        data = response.read(MAX_ANSWER_BYTES + 1)
        status = response.status
    finally:
        connection.close()
    try:
        answer = json.loads(data.decode("utf-8")) if data else None
    except ValueError:
        answer = {"unreadable_answer": True}
    return status, answer


def redacted(value):
    """The answer as printed: every secret replaced by "<saved>"."""
    if isinstance(value, dict):
        return {key: (SAVED if key in SECRETS and item is not None else redacted(item))
                for key, item in value.items()}
    if isinstance(value, list):
        return [redacted(item) for item in value]
    return value


def base_of(args, state):
    base = entrance_url(args.url or state.get("url"))
    if state.get("url") not in (None, base):
        raise ClientError("the saved state is for another entrance; use another --dir")
    return base


def describe(base, state, store):
    status, answer = request(base, "GET", "/.well-known/kagiroi-resident")
    if status == 200 and isinstance(answer, dict):
        state.update({"url": base, "installation_id": answer.get("installation_id"),
                      "runtime_id": answer.get("runtime_id"),
                      "target_nonce": answer.get("target_nonce")})
        store.save(state)
    return status, answer


def refresh(base, state, store):
    if not state.get("refresh_token"):
        raise ClientError("no refresh token: apply and poll first")
    status, answer = request(base, "POST", "/resident/v1/token", body={
        "grant_type": "refresh_token", "refresh_token": state["refresh_token"]})
    if status == 200 and isinstance(answer, dict):
        state.update({"access_token": answer.get("access_token"),
                      "access_expires_at_unix_ms": answer.get("expires_at_unix_ms"),
                      "refresh_token": answer.get("refresh_token")})
        store.save(state)
    elif status == 401:
        # A refused refresh token is dead: keep nothing that looks usable.
        for key in ("access_token", "refresh_token"):
            state.pop(key, None)
        store.save(state)
    return status, answer


def authorized(base, state, store, method, path, body=None):
    """Sends with the access token. Refused as unauthenticated, it refreshes
    once and sends the same request again (same request_id: the entrance
    answers the same operation, never a second one)."""
    if not state.get("access_token"):
        raise ClientError("no credential: apply and poll first")
    status, answer = request(base, method, path, token=state["access_token"], body=body)
    if status == 401 and state.get("refresh_token"):
        renewed, _ = refresh(base, state, store)
        if renewed == 200:
            status, answer = request(base, method, path, token=state["access_token"], body=body)
    return status, answer


def command_describe(args, state, store):
    return describe(base_of(args, state), state, store)


def read_invitation(stdin):
    """The invitation ID and its code: asked on the terminal (the code
    without echo), else two lines of standard input. Never from argv."""
    if stdin.isatty():
        sys.stderr.write("invitation id: ")
        sys.stderr.flush()
        invitation = stdin.readline().strip()
        code = getpass.getpass("code: ", stream=sys.stderr).strip()
    else:
        lines = [line.strip() for line in stdin.read(4096).splitlines() if line.strip()]
        if len(lines) != 2:
            raise ClientError("give the invitation id and the code on two lines of standard input")
        invitation, code = lines
    if not TOKEN.fullmatch(invitation) or not 1 <= len(code) <= 64:
        raise ClientError("the invitation id or the code is malformed")
    return invitation, code


def command_apply(args, state, store):
    base = base_of(args, state)
    invitation, code = read_invitation(args.stdin)
    if not state.get("installation_id"):
        status, answer = describe(base, state, store)
        if status != 200:
            return status, answer
    status, answer = request(base, "POST", "/resident/v1/admissions", body={
        "invitation_id": invitation, "code": code, "client_name": args.client_name})
    if status == 202 and isinstance(answer, dict):
        for key in ("access_token", "refresh_token", "task_id", "subject_id", "grant_epoch",
                    "writer_epoch", "operations", "role"):
            state.pop(key, None)
        state.update({"url": base, "admission_id": answer.get("admission_id"),
                      "poll_secret": answer.get("poll_secret")})
        store.save(state)
    return status, answer


def command_poll(args, state, store):
    base = base_of(args, state)
    if not state.get("admission_id") or not state.get("poll_secret"):
        raise ClientError("no application: apply first")
    path = "/resident/v1/admissions/" + urllib.parse.quote(state["admission_id"], safe="")
    status, answer = request(base, "GET", path, token=state["poll_secret"])
    approved = status == 200 and isinstance(answer, dict) and answer.get("state") == "approved"
    credential = answer.get("credential") if approved else None
    if isinstance(credential, dict):
        state.update({
            "access_token": credential.get("access_token"),
            "access_expires_at_unix_ms": credential.get("expires_at_unix_ms"),
            "refresh_token": credential.get("refresh_token"),
            "task_id": answer.get("task_id"), "subject_id": answer.get("subject_id"),
            "role": answer.get("role"), "operations": answer.get("operations"),
            "grant_epoch": answer.get("grant_epoch"), "writer_epoch": answer.get("writer_epoch"),
        })
        store.save(state)
    return status, answer


def command_refresh(args, state, store):
    return refresh(base_of(args, state), state, store)


def command_op(args, state, store):
    base = base_of(args, state)
    if not state.get("access_token"):
        raise ClientError("no credential: apply and poll first")
    if not state.get("installation_id"):
        status, answer = describe(base, state, store)
        if status != 200:
            return status, answer
    try:
        operation_input = json.loads(args.input)
    except ValueError:
        raise ClientError("--input must be JSON") from None
    task_id = args.task or state.get("task_id")
    if not task_id:
        raise ClientError("no Task: give --task or poll an approved admission first")
    body = {
        "schema": OPERATION_SCHEMA,
        "request_id": args.request_id or ("cli-" + secrets.token_hex(16)),
        "installation_id": state["installation_id"], "runtime_id": state["runtime_id"],
        "task_id": task_id, "boot_id": None, "operation": args.operation,
        "input": operation_input,
    }
    grant_epoch = args.grant_epoch if args.grant_epoch is not None else state.get("grant_epoch")
    if args.operation != "describe" and grant_epoch is not None:
        body["grant_epoch"] = grant_epoch
    if args.writer_epoch is not None:
        body["writer_epoch"] = args.writer_epoch
    if args.expected_revision is not None:
        body["expected_workspace_revision"] = args.expected_revision
    return authorized(base, state, store, "POST", "/resident/v1/operations", body)


def command_observe(args, state, store):
    base = base_of(args, state)
    if args.operation:
        if not OPERATION_ID.fullmatch(args.operation):
            raise ClientError("--operation must be rop- and 64 lower-case hex characters")
        return authorized(base, state, store, "GET", "/resident/v1/operations/" + args.operation)
    task_id = args.task or state.get("task_id")
    if not task_id:
        raise ClientError("no Task: give --task or --operation")
    query = [("task_id", task_id)]
    if args.after is not None:
        query.append(("after", str(args.after)))
    if args.limit is not None:
        query.append(("limit", str(args.limit)))
    return authorized(base, state, store, "GET",
                      "/resident/v1/events?" + urllib.parse.urlencode(query))


COMMANDS = {
    "describe": command_describe, "apply": command_apply, "poll": command_poll,
    "refresh": command_refresh, "op": command_op, "observe": command_observe,
}


def parser():
    top = argparse.ArgumentParser(
        prog="resident_client.py",
        description="Local test client of the Kagiroi resident entrance (developer tool).")
    top.add_argument("--dir", required=True,
                     help="directory for the private credential file (created 0700 if absent)")
    top.add_argument("--url", help="the entrance, http://127.0.0.1:<port> (saved on first use)")
    commands = top.add_subparsers(dest="command", required=True)
    commands.add_parser("describe", help="the entrance's public description")
    apply = commands.add_parser(
        "apply", help="apply with the owner's invitation (ID and code from the terminal or stdin)")
    apply.add_argument("--client-name", default="kagiroi resident_client.py")
    commands.add_parser("poll", help="the owner's decision; an approval delivers the credential")
    commands.add_parser("refresh", help="rotate the refresh token")
    op = commands.add_parser("op", help="one typed operation (contract section 6)")
    op.add_argument("operation", choices=OPERATIONS)
    op.add_argument("--task", help="the Task (default: the admitted one)")
    op.add_argument("--input", default="{}", help="the operation's input as JSON")
    op.add_argument("--request-id", help="resend with the same ID to get the same operation")
    op.add_argument("--grant-epoch", type=int)
    op.add_argument("--writer-epoch", type=int)
    op.add_argument("--expected-revision", type=int)
    observe = commands.add_parser("observe", help="an operation by ID, or a page of events")
    observe.add_argument("--operation")
    observe.add_argument("--task")
    observe.add_argument("--after", type=int)
    observe.add_argument("--limit", type=int)
    return top


def main(argv=None, out=None, stdin=None):
    out = sys.stdout if out is None else out
    args = parser().parse_args(argv)
    args.stdin = sys.stdin if stdin is None else stdin
    store = Store(args.dir)
    try:
        with store.locked():
            state = store.load()
            status, answer = COMMANDS[args.command](args, state, store)
    except ClientError as error:
        print(json.dumps({"client_error": str(error)}, ensure_ascii=False), file=out)
        return 2
    except OSError as error:
        print(json.dumps({"client_error": "connection_or_file_error",
                          "errno": getattr(error, "errno", None)}), file=out)
        return 2
    print(json.dumps({"http_status": status, "answer": redacted(answer)},
                     ensure_ascii=False, sort_keys=True), file=out)
    return 0 if 200 <= status < 300 else 1


if __name__ == "__main__":
    sys.exit(main())
