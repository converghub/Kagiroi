//! Host regression over the SAME two runtime functions. Client fields, reply
//! constants and log macros are explicit fixtures; this does not prove actual
//! Core peer normalization, fd/socket custody, production GUID, or live GTK.
#![allow(dead_code)]
extern crate alloc;

use alloc::{string::String, vec::Vec};
#[path = "../src/runtime/tasks/mac_graphics_gtk_contract.rs"]
mod contract;

#[macro_export]
macro_rules! serial_println {
    ($($args:tt)*) => {{}};
}
macro_rules! wayland_log {
    ($($args:tt)*) => {{}};
}

// Deliberately no Debug: the production enum provides only these derives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusAuthState {
    AwaitAuth,
    AwaitData,
    AwaitBegin,
    Ready,
}
struct DbusClient {
    fd: i32,
    peer_pid: u32,
    unique_id: u32,
    recv_buf: Vec<u8>,
    sendq: Vec<u8>,
    auth_state: DbusAuthState,
    unix_fd_negotiated: bool,
    hello_done: bool,
}
impl DbusClient {
    fn new(fd: i32, unique_id: u32, _now_ms: u64, peer_pid: u32, _uid: u32, _gid: u32) -> Self {
        Self {
            fd,
            peer_pid,
            unique_id,
            recv_buf: Vec::new(),
            sendq: Vec::new(),
            auth_state: DbusAuthState::AwaitAuth,
            unix_fd_negotiated: false,
            hello_done: false,
        }
    }
    fn unique_name(&self) -> String {
        alloc::format!(":1.{}", self.unique_id)
    }
}
const DBUS_AUTH_OK_LINE: &[u8] = b"OK 0123456789abcdef0123456789abcdef\r\n";
const DBUS_AUTH_DATA_LINE: &[u8] = b"DATA\r\n";
const DBUS_AUTH_REJECTED_LINE: &[u8] = b"REJECTED EXTERNAL\r\n";
const DBUS_AUTH_ERROR_LINE: &[u8] = b"ERROR\r\n";
const DBUS_AUTH_AGREE_UNIX_FD_LINE: &[u8] = b"AGREE_UNIX_FD\r\n";
const DBUS_AUTH_REJECT_UNIX_FD_NEGOTIATION: bool = false;

include!("../src/runtime/tasks/wayland_runtime/dbus_auth.rs");

#[test]
fn split_credential_nul_uses_shared_line_parser_before_first_mechanism_acceptance() {
    // Link the fixed GTK identity exported by the included production contract.
    assert_eq!(contract::APP_ID, "org.gtk.Demo4");
    let mut client = DbusClient::new(-1, 1, 0, 4103, 0, 0);
    let calls = core::cell::Cell::new(0);
    client.recv_buf.push(0);
    assert!(process_dbus_auth_with_observer(&mut client, |_| calls.set(calls.get() + 1)));
    assert!(client.recv_buf.is_empty());
    assert!(client.auth_state == DbusAuthState::AwaitAuth);
    assert_eq!(calls.get(), 0);
    client.recv_buf.extend_from_slice(b"AUTH EXTERNAL\r");
    assert!(process_dbus_auth_with_observer(&mut client, |_| calls.set(calls.get() + 1)));
    assert!(client.auth_state == DbusAuthState::AwaitAuth);
    assert_eq!(calls.get(), 0);
    client.recv_buf.push(b'\n');
    assert!(process_dbus_auth_with_observer(&mut client, |_| calls.set(calls.get() + 1)));
    assert!(client.auth_state == DbusAuthState::AwaitData);
    assert_eq!(client.sendq.as_slice(), DBUS_AUTH_DATA_LINE);
    assert_eq!(calls.get(), 1);
}

#[test]
fn external_auth_initial_and_data_paths_advance_from_await_auth_only() {
    for (line, next, reply) in [
        (
            &b"AUTH EXTERNAL\r\n"[..],
            DbusAuthState::AwaitData,
            DBUS_AUTH_DATA_LINE,
        ),
        (
            &b"AUTH EXTERNAL 30\r\n"[..],
            DbusAuthState::AwaitBegin,
            DBUS_AUTH_OK_LINE,
        ),
    ] {
        let mut client = DbusClient::new(-1, 1, 0, 4103, 0, 0);
        client.recv_buf.extend_from_slice(line);
        let mut peers = Vec::new();
        assert!(process_dbus_auth_with_observer(&mut client, |peer| peers.push(peer)));
        assert!(client.auth_state == next);
        assert_eq!(client.sendq.as_slice(), reply);
        assert_eq!(peers, [4103]);
        assert!(!client.hello_done);
        client.recv_buf.extend_from_slice(b"AUTH EXTERNAL 30\r\n");
        assert!(process_dbus_auth_with_observer(&mut client, |peer| peers.push(peer)));
        assert_eq!(peers, [4103]); // already past AwaitAuth; no second observation
    }
    let mut client = DbusClient::new(-1, 1, 0, 4103, 0, 0);
    client.recv_buf.extend_from_slice(b"AUTH\r\n");
    let mut peers = Vec::new();
    assert!(process_dbus_auth_with_observer(&mut client, |peer| peers.push(peer)));
    assert!(client.auth_state == DbusAuthState::AwaitAuth);
    assert!(peers.is_empty());
}
