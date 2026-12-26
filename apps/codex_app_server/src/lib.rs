#![cfg_attr(not(any(test, feature = "host-runtime")), no_std)]

#[cfg(feature = "host-runtime")]
pub mod host;

pub const DEFAULT_CODEX_APP_SERVER_PORT: u16 = 12080;
pub const CODEX_APP_SERVER_SCHEMA: &str = "kagiroi.codex_app_server.response.v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexAppServerEndpoint {
    Health,
    Version,
    CreateTask,
    GetTask,
    CancelTask,
    StreamEvents,
    ListArtifacts,
    ExportEvidence,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexAppServerResponse {
    pub endpoint: CodexAppServerEndpoint,
    pub len: usize,
    pub response_complete: bool,
    pub ok: bool,
}

pub fn configured_port() -> u16 {
    option_env!("CODEX_APP_SERVER_PORT")
        .and_then(parse_u16)
        .filter(|p| *p != 0)
        .unwrap_or(DEFAULT_CODEX_APP_SERVER_PORT)
}

pub fn handle_codex_app_server_request(
    request: &[u8],
    response: &mut [u8],
) -> CodexAppServerResponse {
    let endpoint = parse_endpoint(request);
    let mut writer = FixedWriter::new(response);
    let ok = match endpoint {
        CodexAppServerEndpoint::Health => {
            write_response(
                &mut writer,
                b"health",
                b"\"ok\":true,\"status\":\"ok\",\"health_check_passed\":true,\"backend_transport_available\":false,\"product_messaging\":false,\"fresh_backend_response\":false",
            );
            true
        }
        CodexAppServerEndpoint::Version => {
            write_response(
                &mut writer,
                b"version",
                b"\"ok\":true,\"version\":\"kagiroi-codex-app-server-v2\",\"backend_transport_available\":false,\"product_messaging\":false,\"fresh_backend_response\":false",
            );
            true
        }
        CodexAppServerEndpoint::CreateTask => {
            write_backend_transport_unavailable(&mut writer, b"create_task");
            false
        }
        CodexAppServerEndpoint::GetTask => {
            write_backend_transport_unavailable(&mut writer, b"get_task");
            false
        }
        CodexAppServerEndpoint::CancelTask => {
            write_backend_transport_unavailable(&mut writer, b"cancel_task");
            false
        }
        CodexAppServerEndpoint::StreamEvents => {
            write_backend_transport_unavailable(&mut writer, b"stream_events");
            false
        }
        CodexAppServerEndpoint::ListArtifacts => {
            write_backend_transport_unavailable(&mut writer, b"list_artifacts");
            false
        }
        CodexAppServerEndpoint::ExportEvidence => {
            write_backend_transport_unavailable(&mut writer, b"export_evidence");
            false
        }
        CodexAppServerEndpoint::Unknown => {
            write_response(
                &mut writer,
                b"unknown",
                b"\"ok\":false,\"error\":\"unknown_command\"",
            );
            false
        }
    };
    let response_complete = writer.is_complete();
    CodexAppServerResponse {
        endpoint,
        len: writer.len(),
        response_complete,
        ok: response_complete && ok,
    }
}

fn write_backend_transport_unavailable(writer: &mut FixedWriter<'_>, endpoint: &[u8]) {
    write_response(
        writer,
        endpoint,
        b"\"ok\":false,\"error\":\"backend_transport_unavailable\",\"backend_transport_available\":false,\"task_accepted\":false,\"product_messaging\":false,\"fresh_backend_response\":false,\"evidence_exported\":false",
    );
}

fn write_response(writer: &mut FixedWriter<'_>, endpoint: &[u8], body: &[u8]) {
    writer.push(b"{\"schema\":\"");
    writer.push(CODEX_APP_SERVER_SCHEMA.as_bytes());
    writer.push(b"\",\"endpoint\":\"");
    writer.push(endpoint);
    writer.push(b"\",\"direct_merge\":false,\"release_proof\":false,");
    writer.push(b"\"official_backend_self_host_claim\":false,");
    writer.push(b"\"codex_self_report_is_proof\":false,");
    writer.push(b"\"host_stdout_is_proof\":false,");
    writer.push(b"\"app_server_health_is_release_proof\":false,");
    writer.push(b"\"command_success_is_release_proof\":false,");
    writer.push(body);
    writer.push(b"}\n");
}

fn parse_endpoint(request: &[u8]) -> CodexAppServerEndpoint {
    let trimmed = trim_ascii(request);
    let line_end = trimmed
        .iter()
        .position(|byte| matches!(byte, b'\r' | b'\n'))
        .unwrap_or(trimmed.len());
    let mut line = &trimmed[..line_end];
    let Some(method_or_command) = next_ascii_token(&mut line) else {
        return CodexAppServerEndpoint::Unknown;
    };
    match method_or_command {
        b"health" => CodexAppServerEndpoint::Health,
        b"version" => CodexAppServerEndpoint::Version,
        b"create_task" => CodexAppServerEndpoint::CreateTask,
        b"get_task" => CodexAppServerEndpoint::GetTask,
        b"cancel_task" => CodexAppServerEndpoint::CancelTask,
        b"stream_events" => CodexAppServerEndpoint::StreamEvents,
        b"list_artifacts" => CodexAppServerEndpoint::ListArtifacts,
        b"export_evidence" => CodexAppServerEndpoint::ExportEvidence,
        b"GET" | b"POST" => {
            let Some(target) = next_ascii_token(&mut line) else {
                return CodexAppServerEndpoint::Unknown;
            };
            match (method_or_command, target) {
                (b"GET", b"/health") => CodexAppServerEndpoint::Health,
                (b"GET", b"/version") => CodexAppServerEndpoint::Version,
                (b"POST", b"/tasks") => CodexAppServerEndpoint::CreateTask,
                (b"GET", path) if path_is_or_child(path, b"/tasks") => {
                    CodexAppServerEndpoint::GetTask
                }
                (b"GET", path) if path_is_or_child(path, b"/events") => {
                    CodexAppServerEndpoint::StreamEvents
                }
                (b"GET", path) if path_is_or_child(path, b"/artifacts") => {
                    CodexAppServerEndpoint::ListArtifacts
                }
                (b"GET", path) if path_is_or_child(path, b"/evidence") => {
                    CodexAppServerEndpoint::ExportEvidence
                }
                _ => CodexAppServerEndpoint::Unknown,
            }
        }
        _ => CodexAppServerEndpoint::Unknown,
    }
}

fn next_ascii_token<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let current = *input;
    let start = current
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t'))?;
    let current = &current[start..];
    let end = current
        .iter()
        .position(|byte| matches!(byte, b' ' | b'\t'))
        .unwrap_or(current.len());
    let token = &current[..end];
    *input = &current[end..];
    Some(token)
}

fn path_is_or_child(path: &[u8], root: &[u8]) -> bool {
    path == root || (path.starts_with(root) && path.get(root.len()) == Some(&b'/'))
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.first(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        bytes = &bytes[1..];
    }
    while matches!(bytes.last(), Some(b' ' | b'\t' | b'\n' | b'\r' | 0)) {
        bytes = &bytes[..bytes.len().saturating_sub(1)];
    }
    bytes
}

fn parse_u16(raw: &str) -> Option<u16> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut value: u32 = 0;
    for b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.saturating_mul(10).saturating_add((b - b'0') as u32);
        if value > u16::MAX as u32 {
            return None;
        }
    }
    Some(value as u16)
}

struct FixedWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
    truncated: bool,
}

impl<'a> FixedWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self {
            buf,
            len: 0,
            truncated: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.len >= self.buf.len() {
            self.truncated = true;
            return;
        }
        let copy_len = core::cmp::min(self.buf.len() - self.len, bytes.len());
        self.buf[self.len..self.len + copy_len].copy_from_slice(&bytes[..copy_len]);
        self.len += copy_len;
        if copy_len != bytes.len() {
            self.truncated = true;
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn is_complete(&self) -> bool {
        !self.truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response_for(input: &[u8]) -> (CodexAppServerResponse, String) {
        let mut out = [0u8; 512];
        let meta = handle_codex_app_server_request(input, &mut out);
        let text = core::str::from_utf8(&out[..meta.len]).unwrap().to_string();
        (meta, text)
    }

    #[test]
    fn task_and_evidence_endpoints_fail_closed_without_a_backend_transport() {
        for (input, endpoint) in [
            (
                b"POST /tasks".as_slice(),
                CodexAppServerEndpoint::CreateTask,
            ),
            (
                b"GET /tasks/task-1".as_slice(),
                CodexAppServerEndpoint::GetTask,
            ),
            (
                b"cancel_task task-1".as_slice(),
                CodexAppServerEndpoint::CancelTask,
            ),
            (
                b"GET /events/task-1".as_slice(),
                CodexAppServerEndpoint::StreamEvents,
            ),
            (
                b"GET /artifacts/task-1".as_slice(),
                CodexAppServerEndpoint::ListArtifacts,
            ),
            (
                b"GET /evidence/task-1".as_slice(),
                CodexAppServerEndpoint::ExportEvidence,
            ),
        ] {
            let (meta, text) = response_for(input);
            assert_eq!(meta.endpoint, endpoint);
            assert!(!meta.ok);
            assert!(text.contains("\"error\":\"backend_transport_unavailable\""));
            assert!(text.contains("\"backend_transport_available\":false"));
            assert!(text.contains("\"task_accepted\":false"));
            assert!(text.contains("\"product_messaging\":false"));
            assert!(text.contains("\"fresh_backend_response\":false"));
            assert!(text.contains("\"evidence_exported\":false"));
            assert!(text.contains("\"direct_merge\":false"));
            assert!(text.contains("\"release_proof\":false"));
            assert!(!text.contains("guest-codex-app-server-task-v1"));
            assert!(!text.contains("digest-bound-placeholder"));
        }
    }

    #[test]
    fn truncated_response_cannot_commit_success() {
        let mut out = [0u8; 32];
        let meta = handle_codex_app_server_request(b"health", &mut out);
        assert_eq!(meta.endpoint, CodexAppServerEndpoint::Health);
        assert!(!meta.response_complete);
        assert!(!meta.ok);
    }

    #[test]
    fn endpoint_parser_rejects_prefix_confusion() {
        for request in [
            b"GET /healthz HTTP/1.1".as_slice(),
            b"GET /tasks-evil HTTP/1.1".as_slice(),
            b"POST /tasks/child HTTP/1.1".as_slice(),
        ] {
            assert_eq!(parse_endpoint(request), CodexAppServerEndpoint::Unknown);
        }
        assert_eq!(
            parse_endpoint(b"GET /tasks/task-1 HTTP/1.1"),
            CodexAppServerEndpoint::GetTask
        );
    }
}
