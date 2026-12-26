//! SAME transport and service-cycle bodies. Socket syscalls and Client fields
//! are fixtures; real Core dispatch, custody and GTK response require the VM.
#![allow(dead_code, unused_variables)]
use libos_common::Error;
use std::{cell::RefCell, cmp::min, collections::VecDeque};
#[path = "../src/runtime/tasks/wayland_runtime/dbus_budget.rs"]
mod dbus_budget;
#[path = "../src/runtime/tasks/wayland_runtime/service_cycle.rs"]
mod service_cycle;

#[macro_export]
macro_rules! serial_println {
    ($($args:tt)*) => {{}};
}
macro_rules! wayland_log {
    ($($args:tt)*) => {{}};
}

#[derive(Default)]
struct Socket {
    reads: VecDeque<(Vec<u8>, Vec<i32>)>,
    recv_calls: usize,
    send_calls: usize,
    sent: Vec<u8>,
    closed: Vec<i32>,
    send_limit: Option<usize>,
    send_blocked: bool,
    send_error: bool,
}
thread_local! { static SOCKET: RefCell<Socket> = RefCell::new(Socket::default()); }
mod unix_socket {
    use super::*;
    pub const MAX_SCM_RIGHTS_COUNT: usize = 253;
    pub fn close(fd: i32) -> Result<(), Error> {
        close_runtime_socket_fd(fd);
        Ok(())
    }
    pub fn send(_fd: i32, bytes: &[u8]) -> Result<usize, Error> {
        SOCKET.with(|s| {
            let mut s = s.borrow_mut();
            s.send_calls += 1;
            if s.send_blocked {
                return Err(Error::WouldBlock);
            }
            if s.send_error {
                return Err(Error::InvalidArgument);
            }
            let n = min(bytes.len(), s.send_limit.unwrap_or(bytes.len()));
            s.sent.extend_from_slice(&bytes[..n]);
            Ok(n)
        })
    }
    pub fn recvmsg_with_fds_flags(
        _fd: i32,
        buf: &mut [u8],
        max_fds: usize,
        nonblock: bool,
        cloexec: bool,
    ) -> Result<(usize, Vec<i32>), Error> {
        assert_eq!(max_fds, MAX_SCM_RIGHTS_COUNT);
        assert!(nonblock && cloexec);
        SOCKET.with(|s| {
            let mut s = s.borrow_mut();
            s.recv_calls += 1;
            let Some((bytes, fds)) = s.reads.pop_front() else {
                return Err(Error::WouldBlock);
            };
            assert!(bytes.len() <= buf.len());
            buf[..bytes.len()].copy_from_slice(&bytes);
            Ok((bytes.len(), fds))
        })
    }
}
struct DbusClient {
    fd: i32,
    peer_pid: u32,
    unique_id: u32,
    recv_buf: Vec<u8>,
    sendq: Vec<u8>,
    pending_fds: Vec<i32>,
    msg_log_budget: u8,
    srvwire_trace_pending_bytes: u32,
    action_trace_flushed: bool,
    action_trace_recv_seen: bool,
    action_trace_msg_seen: bool,
    action_trace_serial: u32,
    post_auth_first_rx_logged: bool,
    auth_state: DbusAuthState,
    unix_fd_negotiated: bool,
    #[cfg(feature = "mac-graphics-interaction12")]
    hello_probe: Option<libos_common::control_retirement_probe::HelloClient>,
    #[cfg(feature = "mac-graphics-interaction12")]
    hello_probe_request: u32,
    #[cfg(feature = "mac-graphics-interaction12")]
    receive_counter: libos_common::control_retirement_probe::ReceiveCounter,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DbusAuthState {
    AwaitAuth,
    AwaitData,
    AwaitBegin,
    Ready,
}
impl DbusClient {
    fn new() -> Self {
        Self {
            fd: 1,
            peer_pid: 4103,
            unique_id: 7,
            recv_buf: Vec::new(),
            sendq: Vec::new(),
            pending_fds: Vec::new(),
            msg_log_budget: 0,
            srvwire_trace_pending_bytes: 0,
            action_trace_flushed: false,
            action_trace_recv_seen: false,
            action_trace_msg_seen: false,
            action_trace_serial: 0,
            post_auth_first_rx_logged: false,
            auth_state: DbusAuthState::Ready,
            unix_fd_negotiated: true,
            #[cfg(feature = "mac-graphics-interaction12")]
            hello_probe: None,
            #[cfg(feature = "mac-graphics-interaction12")]
            hello_probe_request: 0,
            #[cfg(feature = "mac-graphics-interaction12")]
            receive_counter: orchestrator::retirement::PROBE.accepted_receive_counter(),
        }
    }
    fn action_trace_pending(&self) -> bool {
        false
    }
    fn unique_name(&self) -> String {
        format!(":1.{}", self.unique_id)
    }
    fn srvwire_trace_pending(&self) -> bool {
        self.srvwire_trace_pending_bytes != 0
    }
    fn clear_srvwire_trace(&mut self) {
        self.srvwire_trace_pending_bytes = 0;
    }
}
const DBUS_IO_CHUNK: usize = 4096;
const DBUS_RX_MAX: usize = 128 * 1024;
const DBUS_RX_MAX_FDS: usize = 32;
const DBUS_HEADER_MIN: usize = 16;
const DBUS_PROTOCOL_VERSION: u8 = 1;
const DBUS_MAX_MESSAGE_BYTES: usize = 256 * 1024;
const DBUS_MSG_METHOD_CALL: u8 = 1;
const DBUS_MSG_METHOD_RETURN: u8 = 2;
const DBUS_MSG_ERROR: u8 = 3;
const DBUS_MSG_SIGNAL: u8 = 4;
const DBUS_FIELD_PATH: u8 = 1;
const DBUS_FIELD_INTERFACE: u8 = 2;
const DBUS_FIELD_MEMBER: u8 = 3;
const DBUS_FIELD_ERROR_NAME: u8 = 4;
const DBUS_FIELD_REPLY_SERIAL: u8 = 5;
const DBUS_FIELD_DESTINATION: u8 = 6;
const DBUS_FIELD_SENDER: u8 = 7;
const DBUS_FIELD_SIGNATURE: u8 = 8;
const DBUS_FIELD_UNIX_FDS: u8 = 9;
const DBUS_AUTH_OK_LINE: &[u8] = b"OK 0123456789abcdef0123456789abcdef\r\n";
const DBUS_AUTH_DATA_LINE: &[u8] = b"DATA\r\n";
const DBUS_AUTH_REJECTED_LINE: &[u8] = b"REJECTED EXTERNAL\r\n";
const DBUS_AUTH_ERROR_LINE: &[u8] = b"ERROR\r\n";
const DBUS_AUTH_AGREE_UNIX_FD_LINE: &[u8] = b"AGREE_UNIX_FD\r\n";
const DBUS_AUTH_REJECT_UNIX_FD_NEGOTIATION: bool = false;
fn dbus_hex_snippet(_data: &[u8], _max: usize) -> String {
    String::new()
}
fn align_up_usize(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}
fn read_u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn close_runtime_socket_fd(fd: i32) {
    SOCKET.with(|s| s.borrow_mut().closed.push(fd));
}
fn close_received_fds(fds: Vec<i32>) {
    SOCKET.with(|s| s.borrow_mut().closed.extend(fds));
}
include!("../src/runtime/tasks/wayland_runtime/dbus_auth.rs");
include!("../src/runtime/tasks/wayland_runtime/dbus_hello_observer.rs");
include!("../src/runtime/tasks/wayland_runtime/dbus_transport.rs");

#[cfg(feature = "mac-graphics-interaction12")]
mod orchestrator {
    pub mod retirement {
        use libos_common::control_retirement_probe as p;
        use std::cell::{Cell, RefCell};
        thread_local! {
            pub static REAL: RefCell<Option<Box<p::Probe<2>>>> = const { RefCell::new(None) };
            pub static CLOCKS: Cell<u64> = const { Cell::new(0) };
        }
        pub struct FixtureHandle;
        pub static PROBE: FixtureHandle = FixtureHandle;
        impl FixtureHandle {
            pub fn accepted_receive_counter(&self) -> p::ReceiveCounter {
                REAL.with(|s| {
                    s.borrow().as_ref().map_or_else(
                        || p::ReceiveCounter::new(false),
                        |probe| probe.accepted_receive_counter(),
                    )
                })
            }
            pub fn recording(&self) -> bool {
                REAL.with(|s| s.borrow().as_ref().is_some_and(|p| p.recording()))
            }
            pub fn incomplete(&self) {
                REAL.with(|s| s.borrow().as_ref().unwrap().incomplete());
            }
            pub fn receive_bound(&self, t: p::HelloToken, total: u64, parsed: u64) {
                REAL.with(|s| s.borrow().as_ref().unwrap().receive_bound(t, total, parsed));
            }
            pub fn receive_read(
                &self,
                t: p::HelloToken,
                start: u64,
                end: u64,
                c: impl FnOnce() -> Option<p::Counter>,
            ) {
                REAL.with(|s| s.borrow().as_ref().unwrap().receive_read(t, start, end, c));
            }
            pub fn receive_parsed(
                &self,
                t: p::HelloToken,
                start: u64,
                end: u64,
                r: Option<(u32, u32, u8)>,
                w: &[u8],
            ) {
                REAL.with(|s| {
                    s.borrow()
                        .as_ref()
                        .unwrap()
                        .receive_parsed(t, start, end, r, w)
                });
            }
            pub fn receive_nonrequest(&self, t: p::HelloToken, start: u64, end: u64) {
                REAL.with(|s| {
                    s.borrow()
                        .as_ref()
                        .unwrap()
                        .receive_nonrequest(t, start, end)
                });
            }
            pub fn hello_queued(
                &self,
                v: p::HelloQueueReceipt,
                c: impl FnOnce() -> Option<p::Counter>,
            ) {
                REAL.with(|s| s.borrow().as_ref().unwrap().hello_queued(v, c));
            }
            pub fn hello_written(
                &self,
                v: p::HelloWriteReceipt,
                c: impl FnOnce() -> Option<p::Counter>,
            ) {
                REAL.with(|s| s.borrow().as_ref().unwrap().hello_written(v, c));
            }
            pub fn hello_client_error(&self, t: p::HelloToken, e: p::HelloError) {
                REAL.with(|s| s.borrow().as_ref().unwrap().hello_client_error(t, e));
            }
            pub fn selected_reply_queued(
                &self,
                r: p::SelectedReplyQueueReceipt,
                c: impl FnOnce() -> Option<p::Counter>,
            ) {
                REAL.with(|s| s.borrow().as_ref().unwrap().selected_reply_queued(r, c));
            }
            pub fn selected_reply_written(
                &self,
                r: p::SelectedReplyWriteReceipt,
                c: impl FnOnce() -> Option<p::Counter>,
            ) {
                REAL.with(|s| s.borrow().as_ref().unwrap().selected_reply_written(r, c));
            }
            pub fn selected_reply_signal(&self, r: p::SelectedReplySignalReceipt) {
                REAL.with(|s| s.borrow().as_ref().unwrap().selected_reply_signal(r));
            }
        }
        pub fn hello_clock() -> Option<p::Counter> {
            CLOCKS.with(|s| {
                let n = s.get();
                s.set(n + 1);
                Some(p::Counter {
                    counter: 20 + n,
                    frequency: 1_000_000,
                })
            })
        }
    }
}
#[cfg(feature = "mac-graphics-workload")]
fn mac_observe_dbus(
    _: &DbusClient,
    _: u32,
    _: u32,
    _: u32,
    _: &str,
    _: &str,
    _: &str,
    _: &[u8],
    _: &[u8],
    _: usize,
    _: usize,
    _: usize,
    _: Option<u8>,
) {
}

#[cfg(feature = "mac-graphics-interaction12")]
#[test]
fn actual_queue_and_transport_preserve_partial_wouldblock_and_later_bytes_in_all_modes() {
    use libos_common::control_retirement_probe as p;
    use orchestrator::retirement::{CLOCKS, REAL};
    use sha2::{Digest, Sha256};
    let key = p::StartupBinding {
        pid: 4103,
        request_sequence: 9,
        trace: 18,
    };
    let clock = || {
        Some(p::Counter {
            counter: 1,
            frequency: 1_000_000,
        })
    };
    let message = wire(23, false);
    let prefix = b"AUTH reply prefix";
    let later = b"later unrelated method return";
    for mode in [p::Mode::Off, p::Mode::Counts, p::Mode::Timed] {
        reset();
        CLOCKS.with(|v| v.set(0));
        let probe = Box::new(p::Probe::<2>::new(p::Actor::Display));
        assert!(probe.configure(mode, abi::proof::Digest256([9; 32])));
        probe.milestone(0, key, None, clock);
        probe.milestone(1, key, None, clock);
        let token = probe.bind_hello_client(key, 7);
        REAL.with(|s| *s.borrow_mut() = Some(probe));
        let mut c = DbusClient::new();
        c.hello_probe = token.map(p::HelloClient::new);
        c.sendq.extend_from_slice(prefix);
        c.hello_probe_request = 11;
        queue_dbus_method_return_bytes(&mut c, 11, 23, &message);
        c.hello_probe_request = 0;
        queue_dbus_method_return_bytes(&mut c, 99, 24, later);
        SOCKET.with(|s| s.borrow_mut().send_limit = Some(7));
        let mut budget = dbus_budget::Budget::new();
        for _ in 0..7 {
            assert!(budget.send());
        }
        assert!(flush_dbus_send_queue_with_budget(&mut c, &mut budget));
        CLOCKS.with(|s| assert_eq!(s.get(), u64::from(mode == p::Mode::Timed)));
        let partial = c.sendq.clone();
        SOCKET.with(|s| s.borrow_mut().send_blocked = true);
        assert!(flush_dbus_send_queue(&mut c));
        assert_eq!(c.sendq, partial);
        CLOCKS.with(|s| assert_eq!(s.get(), u64::from(mode == p::Mode::Timed)));
        SOCKET.with(|s| {
            s.borrow_mut().send_blocked = false;
            s.borrow_mut().send_limit = None;
        });
        assert!(flush_dbus_send_queue(&mut c));
        assert!(c.sendq.is_empty());
        SOCKET.with(|s| {
            assert_eq!(s.borrow().send_calls, 3);
            assert_eq!(
                s.borrow().sent,
                [prefix.as_slice(), message.as_slice(), later.as_slice()].concat()
            );
        });
        CLOCKS.with(|s| assert_eq!(s.get(), if mode == p::Mode::Timed { 2 } else { 0 }));
        REAL.with(|s| {
            let p = s.borrow();
            let p = p.as_ref().unwrap();
            p.milestone(2, key, None, || {
                Some(p::Counter {
                    counter: 30,
                    frequency: 1_000_000,
                })
            });
            p.freeze();
            let r = p::Report::decode(&p.encode_report().unwrap()).unwrap();
            if mode == p::Mode::Off {
                assert_eq!(r.hello, p::HelloObservation::ZERO);
            } else {
                assert_eq!(r.hello.request_serial, 11);
                assert_eq!(r.hello.reply_serial, 23);
                assert_eq!(r.hello.prefix, prefix.len() as u64);
                assert_eq!(r.hello.end, (prefix.len() + message.len()) as u64);
                assert_eq!(
                    r.hello.through,
                    (prefix.len() + message.len() + later.len()) as u64
                );
                assert_eq!(
                    r.hello.wire_digest.0,
                    <[u8; 32]>::from(Sha256::digest(&message))
                );
                assert_eq!(r.hello.required_quality(mode, r.actor, &r.markers), 0);
            }
        });
    }
}

fn reset() {
    SOCKET.with(|s| *s.borrow_mut() = Socket::default());
}

#[cfg(feature = "mac-graphics-interaction12")]
#[test]
fn actual_receive_auth_fragments_and_pipeline_join_the_completing_read_in_all_modes() {
    use libos_common::control_retirement_probe as p;
    use orchestrator::retirement::{CLOCKS, REAL};
    use sha2::{Digest, Sha256};
    fn request(serial: u32, member: &str) -> Vec<u8> {
        let mut fields = Vec::new();
        for (code, text) in [(2, "org.freedesktop.DBus"), (3, member)] {
            fields.resize(align_up_usize(fields.len(), 8), 0);
            fields.extend_from_slice(&[code, 1, b's', 0]);
            fields.extend_from_slice(&(text.len() as u32).to_le_bytes());
            fields.extend_from_slice(text.as_bytes());
            fields.push(0);
        }
        let mut out = vec![b'l', 1, 0, 1];
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        out.extend(fields);
        out.resize(align_up_usize(out.len(), 8), 0);
        out
    }
    fn receive(c: &mut DbusClient, bytes: &[u8]) {
        SOCKET.with(|s| s.borrow_mut().reads.push_back((bytes.to_vec(), Vec::new())));
        assert!(recv_dbus_data(c, &mut dbus_budget::Budget::new()));
    }
    let key = p::StartupBinding {
        pid: 4103,
        request_sequence: 9,
        trace: 18,
    };
    let clock = |n| {
        Some(p::Counter {
            counter: n,
            frequency: 1_000_000,
        })
    };
    let hello = request(1, "Hello");
    let later = request(2, "AddMatch");
    let auth = b"\0AUTH EXTERNAL 30\r\n";
    let negotiate = b"NEGOTIATE_UNIX_FD\r\nBEGIN\r\n";
    for key_late in [false, true] {
        for mode in [p::Mode::Off, p::Mode::Counts, p::Mode::Timed] {
            reset();
            CLOCKS.with(|v| v.set(0));
            let probe = Box::new(p::Probe::<2>::new(p::Actor::Display));
            assert!(probe.configure(mode, abi::proof::Digest256([9; 32])));
            if !key_late {
                probe.milestone(0, key, None, || clock(1));
            }
            REAL.with(|s| *s.borrow_mut() = Some(probe));
            let mut c = DbusClient::new();
            c.auth_state = DbusAuthState::AwaitAuth;
            c.unix_fd_negotiated = false;
            assert_eq!(c.receive_counter.enabled(), mode != p::Mode::Off);
            receive(&mut c, auth);
            CLOCKS.with(|v| assert_eq!(v.get(), 0)); // byte-only pre-admission receipt
            if key_late {
                REAL.with(|s| {
                    s.borrow()
                        .as_ref()
                        .unwrap()
                        .milestone(0, key, None, || clock(1))
                });
            }

            let mut accepted = 0;
            assert!(process_dbus_auth_with_receive(&mut c, |pid| {
                accepted += 1;
                assert_eq!(pid, key.pid);
                REAL.with(|s| {
                    let b = s.borrow();
                    let p = b.as_ref().unwrap();
                    p.milestone(1, key, None, || clock(2));
                    p.bind_hello_client(key, 7)
                })
            }));
            assert_eq!(accepted, 1);
            assert!(c.auth_state == DbusAuthState::AwaitBegin);
            assert_eq!(c.sendq, DBUS_AUTH_OK_LINE);
            assert!(flush_dbus_send_queue(&mut c));
            // This separate positive recv and real auth drain used to leave a gap.
            receive(&mut c, negotiate);
            assert!(process_dbus_auth_with_receive(&mut c, |_| panic!(
                "second AUTH callback"
            )));
            assert!(c.auth_state == DbusAuthState::Ready && c.unix_fd_negotiated);
            assert_eq!(c.sendq, DBUS_AUTH_AGREE_UNIX_FD_LINE);
            assert!(flush_dbus_send_queue(&mut c));
            receive(&mut c, &hello[..10]);
            let mut messages = Vec::new();
            assert!(process_dbus_messages(
                &mut c,
                &mut messages,
                &mut dbus_budget::Budget::new()
            ));
            assert!(messages.is_empty());
            receive(&mut c, &[&hello[10..], later.as_slice()].concat());
            assert!(process_dbus_messages(
                &mut c,
                &mut messages,
                &mut dbus_budget::Budget::new()
            ));
            assert_eq!(
                messages.iter().map(|v| v.serial).collect::<Vec<_>>(),
                [1, 2]
            );
            assert!(c.recv_buf.is_empty());
            c.hello_probe_request = 1;
            queue_dbus_method_return_bytes(&mut c, 1, 20, b"actual reply");
            c.hello_probe_request = 0;
            assert!(flush_dbus_send_queue(&mut c));
            let total = c.receive_counter.total();
            REAL.with(|s| {
                let b = s.borrow();
                let p = b.as_ref().unwrap();
                p.milestone(2, key, None, || clock(100));
                p.freeze();
            });
            let queries = CLOCKS.with(|v| v.get());
            receive(&mut c, &request(3, "GetNameOwner"));
            assert!(process_dbus_messages(
                &mut c,
                &mut messages,
                &mut dbus_budget::Budget::new()
            ));
            assert_eq!(messages.last().unwrap().serial, 3);
            assert_eq!(c.receive_counter.total(), total); // no post-freeze probe work
            assert_eq!(CLOCKS.with(|v| v.get()), queries);
            assert_eq!(queries, if mode == p::Mode::Timed { 5 } else { 0 });
            REAL.with(|s| {
                let b = s.borrow();
                let p = b.as_ref().unwrap();
                let r = p::Report::decode(&p.encode_report().unwrap()).unwrap();
                if mode == p::Mode::Off {
                    assert_eq!(r.receive, p::ReceiveObservation::ZERO);
                    assert_eq!(total, 0);
                } else {
                    assert_eq!((r.receive.read_count, r.receive.request_count), (3, 2));
                    assert_eq!(r.receive.pre_scope, auth.len() as u64);
                    assert_eq!(r.receive.parsed, total);
                    assert_eq!(
                        r.receive
                            .required_quality(r.actor, r.mode, &r.hello, &r.markers),
                        0
                    );
                    for (i, wire) in [&hello, &later].iter().enumerate() {
                        let q = &r.receive.requests[i];
                        assert_eq!(q.wire_digest.0, <[u8; 32]>::from(Sha256::digest(wire)));
                        let (index, span, present) = r.receive.completing_read(q).unwrap();
                        assert_eq!(index, 2);
                        assert_eq!(span.end, total);
                        assert_eq!(present, mode == p::Mode::Timed);
                    }
                }
            });
            SOCKET.with(|s| {
                assert_eq!(
                    s.borrow().sent,
                    [
                        DBUS_AUTH_OK_LINE,
                        DBUS_AUTH_AGREE_UNIX_FD_LINE,
                        b"actual reply"
                    ]
                    .concat()
                )
            });
            let frozen = REAL.with(|s| s.borrow().as_ref().unwrap().encode_report().unwrap());
            let total_before = c.receive_counter.total();
            let clocks_before = CLOCKS.with(|v| v.get());
            receive(&mut c, b"post-freeze diagnostic bytes");
            assert_eq!(c.receive_counter.total(), total_before);
            assert_eq!(CLOCKS.with(|v| v.get()), clocks_before);
            assert_eq!(
                REAL.with(|s| s.borrow().as_ref().unwrap().encode_report().unwrap()),
                frozen
            );
            if key_late {
                continue;
            }
            // The real auth and binary parsers also share a single receive. These
            // request bytes precede AUTH binding: parsing must not invent a clock.
            reset();
            CLOCKS.with(|v| v.set(0));
            let probe = Box::new(p::Probe::<2>::new(p::Actor::Display));
            assert!(probe.configure(mode, abi::proof::Digest256([9; 32])));
            probe.milestone(0, key, None, || clock(1));
            REAL.with(|s| *s.borrow_mut() = Some(probe));
            let mut c = DbusClient::new();
            c.auth_state = DbusAuthState::AwaitAuth;
            assert_eq!(c.receive_counter.enabled(), mode != p::Mode::Off);
            let combined = [auth.as_slice(), negotiate.as_slice(), hello.as_slice()].concat();
            receive(&mut c, &combined);
            assert!(process_dbus_auth_with_receive(&mut c, |pid| {
                assert_eq!(pid, key.pid);
                REAL.with(|s| {
                    let b = s.borrow();
                    let p = b.as_ref().unwrap();
                    p.milestone(1, key, None, || clock(2));
                    p.bind_hello_client(key, 7)
                })
            }));
            let mut parsed = Vec::new();
            assert!(process_dbus_messages(
                &mut c,
                &mut parsed,
                &mut dbus_budget::Budget::new()
            ));
            assert_eq!(parsed.len(), 1);
            assert_eq!(parsed[0].serial, 1);
            assert!(c.recv_buf.is_empty());
            assert_eq!(CLOCKS.with(|v| v.get()), 0);
            REAL.with(|s| {
                let b = s.borrow();
                let p = b.as_ref().unwrap();
                p.freeze();
                let r = p::Report::decode(&p.encode_report().unwrap()).unwrap();
                if mode == p::Mode::Off {
                    assert_eq!(r.receive, p::ReceiveObservation::ZERO);
                } else {
                    assert_eq!(r.receive.pre_scope, combined.len() as u64);
                    assert_eq!(r.receive.parsed, combined.len() as u64);
                    assert_eq!(r.receive.read_count, 0);
                    assert_eq!(r.receive.request_count, 1);
                    assert!(r.receive.completing_read(&r.receive.requests[0]).is_none());
                    assert_eq!(
                        r.receive.requests[0].wire_digest.0,
                        <[u8; 32]>::from(Sha256::digest(&hello))
                    );
                }
            });
        }
    }
}

fn wire(serial: u32, hello: bool) -> Vec<u8> {
    let mut fields = Vec::new();
    if hello {
        fields.extend_from_slice(&[3, 1, b's', 0]);
        fields.extend_from_slice(&5u32.to_le_bytes());
        fields.extend_from_slice(b"Hello\0");
        fields.resize(16, 0);
    }
    fields.extend_from_slice(&[9, 1, b'u', 0, 1, 0, 0, 0]);
    let mut out = vec![b'l', 1, 0, 1];
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    out.extend_from_slice(&fields);
    out.extend_from_slice(&serial.to_le_bytes());
    out
}

#[cfg(feature = "mac-graphics-interaction12")]
fn selected_error_wire(reply_to: u32, kind: u8, name: &str) -> Vec<u8> {
    let mut fields = Vec::new();
    for (code, signature, text) in [
        (4, b's', name),
        (6, b's', ":1.7"),
        (7, b's', "org.freedesktop.DBus"),
        (8, b'g', "s"),
    ] {
        fields.resize((fields.len() + 7) & !7, 0);
        fields.extend_from_slice(&[code, 1, signature, 0]);
        if signature == b'g' {
            fields.push(text.len() as u8);
        } else {
            fields.extend_from_slice(&(text.len() as u32).to_le_bytes());
        }
        fields.extend_from_slice(text.as_bytes());
        fields.push(0);
    }
    fields.resize((fields.len() + 7) & !7, 0);
    fields.extend_from_slice(&[5, 1, b'u', 0]);
    fields.extend_from_slice(&reply_to.to_le_bytes());
    let mut b = vec![b'l', kind, 0, 1];
    b.extend_from_slice(&11u32.to_le_bytes());
    b.extend_from_slice(&23u32.to_le_bytes());
    b.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    b.extend_from_slice(&fields);
    b.resize((b.len() + 7) & !7, 0);
    b.extend_from_slice(&6u32.to_le_bytes());
    b.extend_from_slice(b"absent\0");
    b
}

#[cfg(feature = "mac-graphics-interaction12")]
#[test]
fn actual_selected_error_append_and_write_join_exact_request_partial_and_coalesced_in_all_modes() {
    use libos_common::control_retirement_probe as p;
    use orchestrator::retirement::{CLOCKS, REAL};
    use sha2::{Digest, Sha256};
    let request = include_bytes!("../../common/tests/fixtures/gtk-selected-request13.bin");
    let key = p::StartupBinding {
        pid: 4103,
        request_sequence: 9,
        trace: 18,
    };
    let clock = || {
        Some(p::Counter {
            counter: 1,
            frequency: 1_000_000,
        })
    };
    for mode in [p::Mode::Off, p::Mode::Counts, p::Mode::Timed] {
        reset();
        CLOCKS.with(|s| s.set(0));
        let probe = Box::new(p::Probe::<2>::new(p::Actor::Display));
        assert!(probe.configure(mode, abi::proof::Digest256([9; 32])));
        probe.milestone(0, key, None, clock);
        probe.milestone(1, key, None, clock);
        let token = probe.bind_hello_client(key, 7);
        REAL.with(|s| *s.borrow_mut() = Some(probe));
        let mut c = DbusClient::new();
        c.hello_probe = token.map(p::HelloClient::new);
        if let Some(t) = token {
            orchestrator::retirement::PROBE.receive_bound(t, 0, 0);
        }
        SOCKET.with(|s| {
            s.borrow_mut()
                .reads
                .push_back((request.to_vec(), Vec::new()))
        });
        assert!(recv_dbus_data(&mut c, &mut dbus_budget::Budget::new()));
        let mut messages = Vec::new();
        assert!(process_dbus_messages(
            &mut c,
            &mut messages,
            &mut dbus_budget::Budget::new()
        ));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].header.member, "GetNameOwner");
        let error = selected_error_wire(13, 3, "org.freedesktop.DBus.Error.NameHasNoOwner");
        let prefix = b"unrelated prefix";
        let later = b"later unrelated bytes";
        c.sendq.extend_from_slice(prefix);
        queue_dbus_error_reply_bytes(&mut c, 13, 23, &error);
        c.sendq.extend_from_slice(later);
        SOCKET.with(|s| s.borrow_mut().send_limit = Some(7));
        let mut budget = dbus_budget::Budget::new();
        for _ in 0..7 {
            assert!(budget.send());
        }
        assert!(flush_dbus_send_queue_with_budget(&mut c, &mut budget));
        let partial = c.sendq.clone();
        SOCKET.with(|s| s.borrow_mut().send_blocked = true);
        assert!(flush_dbus_send_queue(&mut c));
        assert_eq!(partial, c.sendq);
        SOCKET.with(|s| {
            s.borrow_mut().send_blocked = false;
            s.borrow_mut().send_limit = None;
        });
        assert!(flush_dbus_send_queue(&mut c));
        assert!(c.sendq.is_empty());
        SOCKET.with(|s| {
            assert_eq!(
                s.borrow().sent,
                [prefix.as_slice(), error.as_slice(), later.as_slice()].concat()
            )
        });
        CLOCKS.with(|s| assert_eq!(s.get(), if mode == p::Mode::Timed { 3 } else { 0 }));
        REAL.with(|s| {
            let v = s.borrow();
            let probe = v.as_ref().unwrap();
            probe.milestone(2, key, None, || {
                Some(p::Counter {
                    counter: 100,
                    frequency: 1_000_000,
                })
            });
            assert!(probe.freeze());
            let r = p::Report::decode(&probe.encode_report().unwrap()).unwrap();
            let observed = r.selected_reply;
            if mode == p::Mode::Off {
                assert_eq!(observed, p::SelectedReplyObservation::ZERO);
            } else {
                assert_eq!(observed.prefix, prefix.len() as u32);
                assert_eq!(observed.message_bytes, error.len() as u32);
                assert_eq!(
                    observed.through,
                    (prefix.len() + error.len() + later.len()) as u32
                );
                assert_eq!(
                    observed.wire_digest.0,
                    <[u8; 32]>::from(Sha256::digest(&error))
                );
                assert_eq!(
                    observed.required_quality(r.actor, r.mode, &r.receive, &r.markers),
                    0
                );
                assert_eq!(
                    observed.flags,
                    p::SELECTED_QUEUED
                        | p::SELECTED_WRITTEN
                        | p::SELECTED_PARTIAL
                        | p::SELECTED_WOULD_BLOCK
                );
            }
        });
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
#[test]
fn actual_selected_error_header_zero_and_send_error_preserve_diagnostic_failure() {
    use libos_common::control_retirement_probe as p;
    use orchestrator::retirement::REAL;
    let request = include_bytes!("../../common/tests/fixtures/gtk-selected-request13.bin");
    let key = p::StartupBinding {
        pid: 4103,
        request_sequence: 9,
        trace: 18,
    };
    for defect in 0..5 {
        reset();
        let probe = Box::new(p::Probe::<2>::new(p::Actor::Display));
        assert!(probe.configure(p::Mode::Counts, abi::proof::Digest256([9; 32])));
        probe.milestone(0, key, None, || None);
        probe.milestone(1, key, None, || None);
        let t = probe.bind_hello_client(key, 7).unwrap();
        REAL.with(|s| *s.borrow_mut() = Some(probe));
        let mut c = DbusClient::new();
        c.hello_probe = Some(p::HelloClient::new(t));
        orchestrator::retirement::PROBE.receive_bound(t, 0, 0);
        SOCKET.with(|s| {
            s.borrow_mut()
                .reads
                .push_back((request.to_vec(), Vec::new()))
        });
        assert!(recv_dbus_data(&mut c, &mut dbus_budget::Budget::new()));
        assert!(process_dbus_messages(
            &mut c,
            &mut Vec::new(),
            &mut dbus_budget::Budget::new()
        ));
        let b = selected_error_wire(
            if defect == 0 { 12 } else { 13 },
            if defect == 1 { 2 } else { 3 },
            if defect == 2 {
                "other.error"
            } else {
                "org.freedesktop.DBus.Error.NameHasNoOwner"
            },
        );
        queue_dbus_error_reply_bytes(&mut c, 13, 23, &b);
        assert_eq!(c.sendq, b);
        if defect == 3 {
            SOCKET.with(|s| s.borrow_mut().send_limit = Some(0));
            assert!(!flush_dbus_send_queue(&mut c));
        } else if defect == 4 {
            SOCKET.with(|s| s.borrow_mut().send_error = true);
            assert!(!flush_dbus_send_queue(&mut c));
        }
        REAL.with(|s| {
            let v = s.borrow();
            let p = v.as_ref().unwrap();
            p.milestone(2, key, None, || None);
            assert!(p.freeze());
            let r = p::Report::decode(&p.encode_report().unwrap()).unwrap();
            assert_ne!(r.quality & p::Q_UNEXPECTED_RESULT, 0);
            if defect >= 3 {
                assert_eq!(
                    r.selected_reply.flags & (p::SELECTED_ZERO_WRITE | p::SELECTED_SEND_ERROR),
                    if defect == 3 {
                        p::SELECTED_ZERO_WRITE
                    } else {
                        p::SELECTED_SEND_ERROR
                    }
                );
            }
        });
    }
}

#[test]
fn actual_parser_preserves_ninth_message_and_its_fd_for_the_next_turn() {
    reset();
    let mut c = DbusClient::new();
    for n in 1..=9 {
        c.recv_buf.extend(wire(n, false));
        c.pending_fds.push(100 + n as i32);
    }
    let ninth = wire(9, false);
    let mut messages = Vec::new();
    assert!(process_dbus_messages(
        &mut c,
        &mut messages,
        &mut dbus_budget::Budget::new()
    ));
    assert_eq!(
        messages.iter().map(|m| m.serial).collect::<Vec<_>>(),
        (1..=8).collect::<Vec<_>>()
    );
    assert_eq!(c.recv_buf, ninth);
    assert_eq!(c.pending_fds, [109]);
    drop(messages);
    SOCKET.with(|s| assert_eq!(s.borrow().closed, (101..=108).collect::<Vec<_>>()));
    let mut messages = Vec::new();
    assert!(process_dbus_messages(
        &mut c,
        &mut messages,
        &mut dbus_budget::Budget::new()
    ));
    assert_eq!(messages[0].serial, 9);
    assert!(c.recv_buf.is_empty() && c.pending_fds.is_empty());
    drop(messages);
    SOCKET.with(|s| assert_eq!(s.borrow().closed, (101..=109).collect::<Vec<_>>()));
}

#[test]
fn actual_parser_keeps_split_header_body_and_fd_until_complete() {
    reset();
    let mut c = DbusClient::new();
    let bytes = wire(1, false);
    let mut messages = Vec::new();
    c.pending_fds.push(41);
    for (from, to) in [(0, 10), (10, 26)] {
        c.recv_buf.extend_from_slice(&bytes[from..to]);
        assert!(process_dbus_messages(
            &mut c,
            &mut messages,
            &mut dbus_budget::Budget::new()
        ));
        assert!(messages.is_empty());
        assert_eq!(c.pending_fds, [41]);
        SOCKET.with(|s| assert!(s.borrow().closed.is_empty()));
    }
    c.recv_buf.extend_from_slice(&bytes[26..]);
    assert!(process_dbus_messages(
        &mut c,
        &mut messages,
        &mut dbus_budget::Budget::new()
    ));
    assert_eq!(messages[0].fds, [41]);
    assert!(c.pending_fds.is_empty());
    drop(messages);
    SOCKET.with(|s| assert_eq!(s.borrow().closed, [41]));
}

#[test]
fn later_parse_failure_drops_previously_parsed_message_fds_once() {
    reset();
    let mut c = DbusClient::new();
    c.pending_fds.push(42);
    c.recv_buf = wire(1, false);
    let mut bad = vec![0; 16];
    bad[0] = b'l';
    bad[3] = 2;
    c.recv_buf.extend(bad);
    let mut messages = Vec::new();
    assert!(!process_dbus_messages(
        &mut c,
        &mut messages,
        &mut dbus_budget::Budget::new()
    ));
    assert_eq!(messages.len(), 1);
    assert!(c.pending_fds.is_empty());
    drop(messages);
    SOCKET.with(|s| assert_eq!(s.borrow().closed, [42]));
}

#[test]
fn hello_flush_failure_and_normal_dispatch_both_close_all_message_fds_once() {
    for fail_hello in [true, false] {
        reset();
        let mut c = DbusClient::new();
        c.pending_fds.extend([43, 44]);
        c.recv_buf = [wire(1, true), wire(2, false)].concat();
        let mut messages = Vec::new();
        assert!(process_dbus_messages(
            &mut c,
            &mut messages,
            &mut dbus_budget::Budget::new()
        ));
        let mut count = 0;
        let ok = dispatch_dbus_messages_with(messages, |message, is_hello| {
            count += 1;
            assert_eq!(is_hello, count == 1);
            drop(message);
            !fail_hello || !is_hello
        });
        assert_eq!(ok, !fail_hello);
        assert_eq!(count, if fail_hello { 1 } else { 2 });
        SOCKET.with(|s| assert_eq!(s.borrow().closed, [43, 44]));
    }
}

#[test]
fn hello_dispatch_does_not_refresh_an_exhausted_shared_send_budget() {
    reset();
    let mut c = DbusClient::new();
    c.sendq = vec![7; 40000];
    c.pending_fds.push(45);
    c.recv_buf = wire(1, true);
    let mut budget = dbus_budget::Budget::new();
    assert!(flush_dbus_send_queue_with_budget(&mut c, &mut budget));
    let mut messages = Vec::new();
    assert!(process_dbus_messages(&mut c, &mut messages, &mut budget));
    assert!(dispatch_dbus_messages_with(
        messages,
        |message, is_hello| {
            assert!(is_hello);
            drop(message);
            c.sendq.extend_from_slice(b"hello-reply");
            flush_dbus_send_queue_with_budget(&mut c, &mut budget)
        }
    ));
    SOCKET.with(|s| {
        assert_eq!(s.borrow().send_calls, 8);
        assert_eq!(s.borrow().closed, [45]);
    });
    assert!(c.sendq.ends_with(b"hello-reply"));
    assert!(flush_dbus_send_queue(&mut c));
    SOCKET.with(|s| {
        assert_eq!(
            s.borrow().sent,
            [vec![7; 40000], b"hello-reply".to_vec()].concat()
        )
    });
}

#[test]
fn full_receive_burst_stops_at_eight_and_retains_bytes_and_fds_for_next_turn() {
    reset();
    SOCKET.with(|s| {
        s.borrow_mut()
            .reads
            .extend((0..17).map(|n| (vec![n as u8; 4096], vec![n])))
    });
    let mut c = DbusClient::new();
    for (turn, expected) in [(1, 8), (2, 16), (3, 17)] {
        assert!(recv_dbus_data(&mut c, &mut dbus_budget::Budget::new()));
        assert_eq!(c.recv_buf.len(), expected * 4096);
        assert_eq!(c.pending_fds, (0..expected as i32).collect::<Vec<_>>());
        if turn < 3 {
            SOCKET.with(|s| assert_eq!(s.borrow().recv_calls, expected));
        }
    }
    for (n, chunk) in c.recv_buf.chunks(4096).enumerate() {
        assert!(chunk.iter().all(|b| *b == n as u8));
    }
    SOCKET.with(|s| assert!(s.borrow().closed.is_empty()));
}

#[test]
fn send_budget_is_shared_before_dispatch_and_after_dispatch_without_reply_loss() {
    reset();
    let mut c = DbusClient::new();
    c.sendq = vec![7; 40000];
    let mut b = dbus_budget::Budget::new();
    assert!(flush_dbus_send_queue_with_budget(&mut c, &mut b));
    assert_eq!(c.sendq.len(), 40000 - 8 * 4096);
    c.sendq.extend_from_slice(b"reply");
    assert!(flush_dbus_send_queue_with_budget(&mut c, &mut b));
    SOCKET.with(|s| assert_eq!(s.borrow().send_calls, 8));
    assert!(flush_dbus_send_queue(&mut c));
    assert!(c.sendq.is_empty());
    SOCKET.with(|s| {
        assert_eq!(
            s.borrow().sent,
            [vec![7; 40000], b"reply".to_vec()].concat()
        )
    });
}

#[test]
fn one_byte_partial_send_and_wouldblock_preserve_the_exact_wire_prefix() {
    reset();
    SOCKET.with(|s| s.borrow_mut().send_limit = Some(1));
    let mut c = DbusClient::new();
    c.sendq.extend_from_slice(b"12345678reply");
    assert!(flush_dbus_send_queue(&mut c));
    assert_eq!(c.sendq, b"reply");
    SOCKET.with(|s| s.borrow_mut().send_blocked = true);
    assert!(flush_dbus_send_queue(&mut c));
    assert_eq!(c.sendq, b"reply");
    SOCKET.with(|s| s.borrow_mut().send_blocked = false);
    assert!(flush_dbus_send_queue(&mut c));
    assert!(c.sendq.is_empty());
    SOCKET.with(|s| assert_eq!(s.borrow().sent, b"12345678reply"));
}

#[test]
fn receive_overflow_closes_only_new_fds_before_append_and_reports_dead_client() {
    reset();
    let mut c = DbusClient::new();
    c.recv_buf = vec![3; DBUS_RX_MAX - 100];
    c.pending_fds.push(9);
    SOCKET.with(|s| {
        s.borrow_mut()
            .reads
            .push_back((vec![4; 4096], vec![10, 11]))
    });
    assert!(!recv_dbus_data(&mut c, &mut dbus_budget::Budget::new()));
    assert_eq!(c.recv_buf, vec![3; DBUS_RX_MAX - 100]);
    assert_eq!(c.pending_fds, [9]); // caller's dead-client cleanup still owns this FD.
    SOCKET.with(|s| assert_eq!(s.borrow().closed, [10, 11]));
}

#[test]
fn fd_capacity_and_peer_eof_keep_the_existing_cleanup_failure_semantics() {
    reset();
    let mut c = DbusClient::new();
    c.pending_fds = (0..32).collect();
    SOCKET.with(|s| s.borrow_mut().reads.push_back((vec![1], vec![99])));
    assert!(!recv_dbus_data(&mut c, &mut dbus_budget::Budget::new()));
    assert_eq!(c.pending_fds.len(), 32);
    SOCKET.with(|s| assert_eq!(s.borrow().closed, [99]));
    reset();
    SOCKET.with(|s| s.borrow_mut().reads.push_back((Vec::new(), vec![100])));
    assert!(!recv_dbus_data(&mut c, &mut dbus_budget::Budget::new()));
    SOCKET.with(|s| assert_eq!(s.borrow().closed, [100]));
}

#[test]
fn post_return_io_runs_once_before_data_finish_and_no_plan_adds_no_io_or_policy_turn() {
    reset();
    let events = RefCell::new(Vec::new());
    let c = RefCell::new(DbusClient::new());
    service_cycle::drive(
        || events.borrow_mut().push("dependency"),
        || {
            events.borrow_mut().push("control/watchdog/activation");
            Some(())
        },
        |_| {
            events.borrow_mut().push("handoff");
            SOCKET.with(|s| {
                s.borrow_mut()
                    .reads
                    .push_back((b"request".to_vec(), Vec::new()))
            });
        },
        || {
            events.borrow_mut().push("post_io");
            let mut c = c.borrow_mut();
            let mut b = dbus_budget::Budget::new();
            assert!(recv_dbus_data(&mut c, &mut b));
            assert_eq!(c.recv_buf, b"request");
            c.sendq.extend_from_slice(b"reply");
            assert!(flush_dbus_send_queue_with_budget(&mut c, &mut b));
        },
        |_, _| {
            SOCKET.with(|s| assert_eq!(s.borrow().sent, b"reply"));
            events.borrow_mut().push("data_finish");
        },
    );
    assert_eq!(
        *events.borrow(),
        [
            "dependency",
            "control/watchdog/activation",
            "dependency",
            "handoff",
            "dependency",
            "post_io",
            "data_finish"
        ]
    );
    service_cycle::drive(
        || {},
        || None::<()>,
        |_| panic!(),
        || panic!(),
        |_, _: ()| panic!(),
    );
}
