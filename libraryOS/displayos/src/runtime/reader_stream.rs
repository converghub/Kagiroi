//! Development-only observer for a single reader cycle. The child receives
//! one newline after each observed reader transition. Its messages are data;
//! there is no route from the child to the shell or reader control.
use abi::klog2::{KlogReaderStreamV1 as Mark, KlogStorageReaderObservedV1};
use abi::net::resident::{Phase, Receipt, Request};
use abi::storage::reader::ReaderOutcomeV1;
use alloc::{string::String, vec::Vec};
use sha2::{Digest, Sha256};

/// No paths, port numbers or executable names come from the caller. The file
/// read is unbuffered so the final read really uses the held descriptor.
const CLIENT: &str = r#"import os,socket,sys
tag=sys.argv[1]
f=open('/etc/hosts','rb',0)
h=f.read(3)
l=socket.socket()
l.bind(('127.0.0.1',0))
l.listen()
a=socket.socket()
a.connect(l.getsockname())
b,_=l.accept()
if sys.argv[2]=='compat':held=lx_open(tag)
last=b''
for g in range(5):
 pos=f.tell()
 if g<4:
  frame=tag.encode()*7+bytes([g])*16
  a.sendall(frame)
 else:
  if h+f.read()!=open('/etc/hosts','rb').read():sys.exit(10)
 print(tag,g,os.getpid(),a.fileno(),b.fileno(),f.fileno(),pos,a.getsockname()[1],l.getsockname()[1],last.hex() or '-',flush=True)
 if g<4:
  if sys.argv[2]=='lab' and g!=2:lab_turn(tag,g)
  if input()!='continue':sys.exit(11)
  if sys.argv[2]=='compat':lx_read(held,g)
  last=b''
  while len(last)<128:
   part=b.recv(128-len(last))
   if not part:sys.exit(12)
   last+=part
  if last!=frame:sys.exit(13)
 elif sys.argv[2] in ('joint','compat') and input()!='finish':sys.exit(14)
"#;

#[cfg(any(test, feature = "resident-files"))]
#[path = "reader_compat.rs"]
mod compat;
#[path = "reader_diagnostics.rs"]
pub(crate) mod diagnostics;
#[cfg(any(
    test,
    all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    )
))]
#[path = "reader_glass.rs"]
pub(crate) mod glass;
#[path = "reader_lab.rs"]
mod lab;
#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
#[path = "reader_supervisor.rs"]
mod supervisor;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Watch,
    Handoff,
    Joint,
    Trace,
    Glass,
    Supervisor,
    Compat,
    Lab,
}

impl Mode {
    pub(crate) fn display(self) -> bool {
        matches!(self, Self::Glass | Self::Supervisor | Self::Compat)
    }
}

pub(crate) struct Observer {
    #[cfg(any(test, feature = "resident-files"))]
    files: Option<compat::Session>,
    #[cfg(all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    supervisor: Option<supervisor::Session>,
    #[cfg(any(
        test,
        all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        )
    ))]
    screen: Option<glass::Screen>,
    lab: Option<lab::Session>,
    probe: Option<diagnostics::Probe>,
    joint: bool,
    handoff: bool,
    network: Option<Request>,
    previous: Option<Receipt>,
    #[cfg(target_os = "none")]
    network_ready: bool,
    nonce: [u8; 16],
    deadline: u64,
    expected: u32,
    waiting: bool,
    sequence: u64,
    channel: Option<(u64, [u8; 32])>,
    first: Option<Mark>,
    last: Option<Mark>,
    line: Vec<u8>,
}

#[cfg(target_os = "none")]
impl Drop for Observer {
    fn drop(&mut self) {
        if self.network_ready
            && let Some(request) = self.network
        {
            kagiroi_compat_rt::net_socket::abandon_resident_turn_v1(request);
        }
    }
}

impl Observer {
    pub(crate) fn launch(tag: &str, now: u64, mode: Mode) -> Option<(Self, Vec<String>)> {
        if (mode == Mode::Trace && !cfg!(target_arch = "aarch64"))
            || (mode == Mode::Handoff
                && !cfg!(any(test, all(feature = "reader-page", debug_assertions))))
            || (mode == Mode::Compat && !cfg!(any(test, feature = "resident-files")))
            || (mode.display()
                && !cfg!(any(
                    test,
                    all(
                        feature = "resident-images",
                        target_arch = "aarch64",
                        target_os = "none",
                        debug_assertions
                    )
                )))
        {
            return None;
        }
        let joint = matches!(mode, Mode::Joint | Mode::Trace) || mode.display();
        let nonce = tag.as_bytes().try_into().ok()?;
        if !tag.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')) {
            return None;
        }
        let lab_script;
        let (program, verb) = if mode == Mode::Lab {
            lab_script = alloc::format!("{}\n{CLIENT}", include_str!("reader_lab.py"));
            (lab_script.as_str(), "lab")
        } else if mode == Mode::Compat {
            #[cfg(any(test, feature = "resident-files"))]
            {
                lab_script = alloc::format!("{}\n{CLIENT}", include_str!("reader_compat.py"));
                (lab_script.as_str(), "compat")
            }
            #[cfg(not(any(test, feature = "resident-files")))]
            return None;
        } else {
            (CLIENT, if joint { "joint" } else { "watch" })
        };
        let client = [
            "/usr/bin/python3.11",
            "-I",
            "-S",
            "-B",
            "-c",
            program,
            tag,
            verb,
        ]
        .into_iter()
        .map(String::from)
        .collect();
        Some((
            Self {
                joint,
                handoff: mode == Mode::Handoff,
                #[cfg(any(
                    test,
                    all(
                        feature = "resident-images",
                        target_arch = "aarch64",
                        target_os = "none"
                    )
                ))]
                screen: mode.display().then(glass::Screen::default),
                #[cfg(all(
                    feature = "resident-images",
                    target_arch = "aarch64",
                    target_os = "none"
                ))]
                supervisor: matches!(mode, Mode::Supervisor | Mode::Compat)
                    .then(supervisor::Session::default),
                #[cfg(any(test, feature = "resident-files"))]
                files: (mode == Mode::Compat).then(compat::Session::default),
                lab: (mode == Mode::Lab).then(lab::Session::default),
                probe: (mode == Mode::Trace || mode.display()).then(diagnostics::Probe::default),
                network: None,
                previous: None,
                #[cfg(target_os = "none")]
                network_ready: false,
                nonce,
                deadline: now.saturating_add(60_000),
                expected: 0,
                waiting: false,
                sequence: 0,
                channel: None,
                first: None,
                last: None,
                line: Vec::new(),
            },
            client,
        ))
    }

    pub(crate) fn expired(&self, now: u64) -> bool {
        now >= self.deadline
    }

    // TCP frames carry the ordinal of the transition. A replacement
    // skips the even epoch reserved for an emergency fallback.
    fn handoff_step(&self, state: abi::storage::reader::ReaderStateV1) -> bool {
        use abi::storage::reader::page::{PageTurn, Width};
        let lead = PageTurn {
            width: Width::Lead,
            retired: true,
            calls: 63,
        };
        let rest = PageTurn {
            width: Width::Rest,
            retired: true,
            calls: 45,
        };
        let (epoch, page, old) = match self.expected {
            0 => (
                1,
                PageTurn {
                    retired: false,
                    calls: 39,
                    ..lead
                },
                None,
            ),
            1 => (
                3,
                PageTurn {
                    retired: false,
                    calls: 37,
                    ..rest
                },
                Some(lead),
            ),
            2 => (
                5,
                PageTurn {
                    retired: false,
                    calls: 39,
                    ..lead
                },
                Some(rest),
            ),
            3 => (6, lead, None),
            _ => return false,
        };
        state.generation == epoch
            && state.page == Some(page)
            && state.previous_page == old
            && state
                .resident
                .is_some_and(|r| r.image == if self.expected == 0 { 1 } else { 2 })
    }

    /// Only a new, successful state on the same terminal advances stdin.
    pub(crate) fn advance(&mut self, control: &KlogStorageReaderObservedV1) -> bool {
        #[cfg(any(
            test,
            all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            )
        ))]
        if let Some(screen) = self.screen.as_mut()
            && !screen.observe(control, self.expected, self.first, self.waiting)
        {
            return false;
        }
        if let Some(lab) = self.lab.as_mut()
            && !lab.observe(control)
        {
            return false;
        }
        let ReaderOutcomeV1::State(state) = control.outcome else {
            return false;
        };
        let channel = (control.channel_generation, control.attach_receipt_digest);
        if self.channel.is_some_and(|old| old != channel)
            || control.channel_generation == 0
            || control.attach_receipt_digest == [0; 32]
            || !self.waiting
            || self.expected >= 4
            || (if self.handoff {
                !self.handoff_step(state)
            } else {
                state.previous_page.is_some() || state.generation != u64::from(self.expected) + 1
            })
            || control.request_seq <= self.sequence
            || state.faults != 0
            || (state.module_digest != [0; 32]) != (state.generation % 2 == 1)
        {
            return false;
        }
        self.channel = Some(channel);
        self.sequence = control.request_seq;
        self.expected += 1;
        self.waiting = false;
        if self.joint {
            self.network = self.request(Phase::Before);
        }
        true
    }

    #[cfg(any(
        test,
        all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        )
    ))]
    pub(crate) fn display_ticket(&self) -> Option<glass::Ticket> {
        self.screen.as_ref()?.ticket()
    }
    #[cfg(any(
        test,
        all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        )
    ))]
    pub(crate) fn display_complete(&mut self, t: glass::Ticket) -> bool {
        self.screen.as_mut().is_some_and(|s| s.complete(t))
    }
    #[cfg(all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    pub(crate) fn display_active(&self) -> bool {
        self.screen.is_some()
    }

    pub(crate) fn score(
        &mut self,
        tag: &str,
        g: u32,
        reads: u32,
        transfers: u32,
    ) -> Option<String> {
        if !self.waiting || g != self.expected || !self.line.is_empty() {
            return None;
        }
        self.lab
            .as_mut()?
            .challenge(self.first?, tag, g, reads, transfers)
    }
    pub(crate) fn take_lab(&mut self) -> Option<abi::storage::reader_lab::Reply> {
        self.lab.as_mut()?.take()
    }

    pub(crate) fn pending(&self) -> Option<Request> {
        #[cfg(all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        ))]
        if self.supervisor.as_ref().is_some_and(|s| s.pending()) {
            return self.previous.map(|r| r.request);
        }
        self.network.or_else(|| {
            self.probe.as_ref()?.pending?;
            self.previous.map(|row| row.request)
        })
    }

    fn request(&self, phase: Phase) -> Option<Request> {
        let first = self.first?;
        Some(Request {
            phase,
            generation: self.expected as u8,
            storage_seq: self.sequence,
            nonce: self.nonce,
            job: first.job,
            source: first.source_port,
            listener: first.listener_port,
        })
    }

    fn acknowledged(&mut self, row: Receipt) -> Result<Option<&'static [u8]>, &'static str> {
        let r = row.request;
        if !self.joint
            || self.network != Some(r)
            || !row.valid()
            || row.pid != libos_common::spawn_policy::NETWORKOS_PID
            || !r.follows(self.previous.map(|last| last.request))
            || self.previous.is_some_and(|last| {
                last.pair != row.pair
                    || last.rpc == row.rpc
                    || (last.image == row.image) != (last.code == row.code)
            })
        {
            return Err("unrelated network image");
        }
        self.previous = Some(row);
        self.network = None;
        match r.phase {
            Phase::Before => {
                self.network = self.request(Phase::After);
                Ok(None)
            }
            Phase::After => Ok(Some(b"continue\n")),
            Phase::Drained => Ok(Some(b"finish\n")),
        }
    }

    /// Advance one request at a time. A transport failure or refusal is
    /// terminal. A pending transport is polled with the same request.
    #[cfg(target_os = "none")]
    pub(crate) fn poll_network(&mut self, request: Request) -> Result<Option<&'static [u8]>, u64> {
        use kagiroi_compat_rt::net_socket as net;
        use libos_common::Error;
        #[cfg(all(feature = "resident-images", target_arch = "aarch64"))]
        if let Some(root) = self.supervisor.as_mut()
            && root.pending()
        {
            return root.poll();
        }
        #[cfg(target_arch = "aarch64")]
        if let Some(probe) = self.probe.as_mut()
            && probe.pending.is_some()
        {
            let authorized = probe.poll()?;
            #[cfg(feature = "resident-images")]
            if let Some(root) = self.supervisor.as_mut()
                && authorized.is_some()
            {
                let row = self.previous.ok_or(30u64)?;
                if row.request != request || request.phase != Phase::After {
                    return Err(31);
                }
                root.start(abi::diagnostic_turn::Request {
                    generation: request.generation,
                    nonce: request.nonce,
                    job: request.job,
                    storage_seq: request.storage_seq,
                    network_rpc: row.rpc,
                })?;
                return Ok(None);
            }
            return Ok(authorized);
        }
        if !self.network_ready {
            let ns = kagiroi_compat_rt::exo_namespace_query(0).map_err(|_| 1u64)?;
            let boot =
                libos_common::bootinfo::BOOTINFO_UVA as *const libos_common::bootinfo::BootInfo;
            match net::init_client_v1_from_bootinfo(
                boot,
                abi::net::NET_XCHAN_V1_SLOT_NETWORK,
                crate::DISPLAYOS_PID,
                ns.net.raw(),
            ) {
                Ok(()) => self.network_ready = true,
                Err(Error::WouldBlock) => return Ok(None),
                Err(_) => return Err(2),
            }
        }
        match net::poll_resident_turn_v1(request) {
            Err(Error::WouldBlock) => Ok(None),
            Err(_) => Err(3),
            Ok(row) => {
                let input = self.acknowledged(row).map_err(|_| 4u64)?;
                if !crate::trace::klog2::emit_network_image(&row) {
                    return Err(5);
                }
                #[cfg(target_arch = "aarch64")]
                if row.request.phase == Phase::After
                    && let Some(probe) = self.probe.as_mut()
                {
                    let r = row.request;
                    probe.begin(abi::diagnostic_turn::Request {
                        generation: r.generation,
                        nonce: r.nonce,
                        job: r.job,
                        storage_seq: r.storage_seq,
                        network_rpc: row.rpc,
                    })?;
                    return Ok(None);
                }
                Ok(input)
            }
        }
    }

    pub(crate) fn feed(
        &mut self,
        bytes: &[u8],
        pid: u32,
        job: u64,
    ) -> Result<Option<Mark>, &'static str> {
        let mut ready = None;
        for &byte in bytes {
            let replying = self.lab.as_ref().is_some_and(lab::Session::pending);
            if self.pending().is_some()
                || (self.waiting && !replying)
                || self.last.is_some()
                || self.line.len() >= 384
            {
                return Err("extra or oversized stream observation");
            }
            if byte != b'\n' {
                self.line.push(byte);
                continue;
            }
            if replying {
                self.lab
                    .as_mut()
                    .and_then(|lab| lab.receive(&self.line, pid, job))
                    .ok_or("invalid lab reply")?;
                self.line.clear();
                continue;
            }
            #[cfg(any(test, feature = "resident-files"))]
            if let Some(session) = self.files.as_mut()
                && session.count() < 2 * self.expected
            {
                let first = self.first.ok_or("file read before startup")?;
                let observation = session
                    .receive(&self.line, first, self.expected, self.sequence, pid, job)
                    .ok_or("invalid unlinked file receipt")?;
                #[cfg(all(target_os = "none", target_arch = "aarch64"))]
                if !crate::trace::klog2::emit_compat_image(observation) {
                    return Err("file receipt unavailable");
                }
                let _ = observation;
                self.line.clear();
                continue;
            }
            let row = self.parse(pid, job).ok_or("invalid stream observation")?;
            self.line.clear();
            self.first.get_or_insert(row);
            if row.generation == 4 {
                self.last = Some(row);
                if self.joint {
                    self.network = self.request(Phase::Drained);
                }
            } else {
                self.waiting = true;
                ready = Some(row);
            }
        }
        Ok(ready)
    }

    pub(crate) fn finish(&mut self, code: i32, held: bool) -> Option<Mark> {
        #[cfg(any(test, feature = "resident-files"))]
        if self
            .files
            .as_ref()
            .is_some_and(|s| s.count() != u32::from(abi::compat_turn::READS))
        {
            return None;
        }
        #[cfg(all(
            feature = "resident-images",
            target_arch = "aarch64",
            target_os = "none"
        ))]
        if self.supervisor.as_ref().is_some_and(|s| !s.finished()) {
            return None;
        }
        #[cfg(any(
            test,
            all(
                feature = "resident-images",
                target_arch = "aarch64",
                target_os = "none"
            )
        ))]
        if self.screen.as_ref().is_some_and(|s| !s.finished()) {
            return None;
        }
        (code == 0
            && !held
            && self.line.is_empty()
            && self.network.is_none()
            && self.probe.as_ref().is_none_or(|p| p.finished())
            && self.lab.as_ref().is_none_or(lab::Session::finished)
            && (!self.joint
                || self
                    .previous
                    .is_some_and(|r| r.request.phase == Phase::Drained)))
        .then(|| self.last.take())
        .flatten()
    }

    fn read_hex<const N: usize>(data: &[u8]) -> Option<[u8; N]> {
        if data.len() != 2 * N {
            return None;
        }
        let mut value = [0; N];
        let nibble = |b: u8| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        };
        for (byte, chunk) in value.iter_mut().zip(data.chunks_exact(2)) {
            *byte = nibble(chunk[0])? << 4 | nibble(chunk[1])?;
        }
        Some(value)
    }

    fn parse(&self, pid: u32, job: u64) -> Option<Mark> {
        let mut parts = core::str::from_utf8(&self.line).ok()?.split(' ');
        let mut mark = Mark {
            nonce: parts.next()?.as_bytes().try_into().ok()?,
            generation: parts.next()?.parse().ok()?,
            pid: parts.next()?.parse().ok()?,
            send_fd: parts.next()?.parse().ok()?,
            receive_fd: parts.next()?.parse().ok()?,
            file_fd: parts.next()?.parse().ok()?,
            position: parts.next()?.parse().ok()?,
            source_port: parts.next()?.parse().ok()?,
            listener_port: parts.next()?.parse().ok()?,
            received_hash: [0; 32],
            job,
            request_seq: self.sequence,
        };
        let data = parts.next()?.as_bytes();
        if parts.next().is_some()
            || mark.pid != pid
            || mark.nonce != self.nonce
            || mark.generation != self.expected
            || self.first.is_some_and(|a| !a.same_connection(&mark))
        {
            return None;
        }
        if self.expected == 0 {
            if data != b"-" {
                return None;
            }
        } else {
            let frame = Self::read_hex::<128>(data)?;
            for (i, value) in frame.iter().copied().enumerate() {
                let want = if i < 112 {
                    self.nonce[i % 16]
                } else {
                    (self.expected - 1) as u8
                };
                if value != want {
                    return None;
                }
            }
            mark.received_hash = Sha256::digest(frame).into();
        }
        Mark::decode(&mark.encode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::storage::reader::ReaderStateV1;
    use alloc::format;

    const TAG: &str = "0123456789abcdef";
    #[test]
    fn direct_switch_needs_both_the_live_and_retired_page() {
        use abi::storage::reader::{
            ResidentTurnV1,
            page::{PageTurn, Width},
        };
        let (mut obs, _) = Observer::launch(TAG, 0, Mode::Handoff).unwrap();
        let mut old = None;
        for (i, (epoch, width, calls)) in [
            (1, Width::Lead, 39),
            (3, Width::Rest, 37),
            (5, Width::Lead, 39),
            (6, Width::Lead, 63),
        ]
        .into_iter()
        .enumerate()
        {
            obs.feed(line(i as u64).as_bytes(), 12296, 812)
                .unwrap()
                .unwrap();
            let mut row = command(epoch);
            let ReaderOutcomeV1::State(mut s) = row.outcome else {
                unreachable!()
            };
            let page = PageTurn {
                width,
                retired: epoch == 6,
                calls,
            };
            s.page = Some(page);
            if epoch < 6 {
                s.module_digest = width.digest();
            }
            s.resident = Some(ResidentTurnV1 {
                image: if i == 0 { 1 } else { 2 },
                ..Default::default()
            });
            if epoch == 3 || epoch == 5 {
                row.outcome = ReaderOutcomeV1::State(s);
                assert!(!obs.advance(&row));
                s.previous_page = old;
            }
            row.outcome = ReaderOutcomeV1::State(s);
            assert!(obs.advance(&row));
            old = Some(PageTurn {
                retired: true,
                calls: if width == Width::Lead { 63 } else { 45 },
                ..page
            });
        }
    }
    fn command(g: u64) -> KlogStorageReaderObservedV1 {
        KlogStorageReaderObservedV1 {
            request_seq: g * 9,
            channel_generation: 17,
            attach_receipt_digest: [3; 32],
            command_digest: [4; 32],
            outcome: ReaderOutcomeV1::State(ReaderStateV1 {
                generation: g,
                module_digest: [(g % 2) as u8; 32],
                ..Default::default()
            }),
        }
    }

    fn line(g: u64) -> String {
        let frame = if g == 0 {
            String::from("-")
        } else {
            TAG.bytes()
                .cycle()
                .take(112)
                .chain([g as u8 - 1; 16])
                .map(|x| format!("{x:02x}"))
                .collect()
        };
        format!("{TAG} {g} 12296 5 6 3 3 49153 49152 {frame}\n")
    }

    fn state(
        g: u64,
        seq: u64,
        reads: u64,
        cost: u64,
        module: &[u8],
        status: bool,
    ) -> KlogStorageReaderObservedV1 {
        let mut row = command(g);
        row.request_seq = seq;
        if status {
            row.command_digest = abi::storage_channel::file_name_digest(0, b"status");
        }
        row.outcome = ReaderOutcomeV1::State(ReaderStateV1 {
            generation: g,
            original_reads: 17 + if g == 0 { reads } else { 8 },
            candidate_reads: if g == 0 { 0 } else { reads },
            candidate_transfers: cost,
            module_digest: if module.is_empty() {
                [0; 32]
            } else {
                Sha256::digest(module).into()
            },
            ..Default::default()
        });
        row
    }
    #[test]
    fn supervisor_uses_the_same_held_stream_with_a_display_boundary() {
        let (mut obs, words) = Observer::launch(TAG, 0, Mode::Supervisor).unwrap();
        assert_eq!(words.last().unwrap(), "joint");
        assert!(obs.probe.is_some() && obs.screen.is_some());
        assert!(obs.feed(line(0).as_bytes(), 12296, 511).unwrap().is_some());
        assert!(!obs.advance(&state(0, 1, 0, 0, b"", true)));
        assert!(!obs.advance(&state(0, 10, 8, 0, b"", true)));
        assert_eq!(obs.display_ticket().unwrap().job, 511);
        assert!(obs.finish(0, false).is_none());
    }
    #[test]
    fn only_one_matching_display_pair_after_eight_reads_releases_the_trial() {
        let start = || {
            let (mut obs, words) = Observer::launch(TAG, 0, Mode::Glass).unwrap();
            assert_eq!(words.last().unwrap(), "joint");
            obs.feed(line(0).as_bytes(), 12296, 511).unwrap().unwrap();
            assert!(!obs.advance(&state(0, 1, 0, 0, b"", true)));
            assert!(obs.display_ticket().is_none());
            assert!(!obs.advance(&state(0, 10, 8, 0, b"", true)));
            obs
        };
        let mut obs = start();
        let ticket = obs.display_ticket().unwrap();
        assert_eq!(
            (
                ticket.child,
                ticket.job,
                ticket.generation,
                ticket.request_seq
            ),
            (12296, 511, 1, 10)
        );
        for i in 0..5 {
            let mut bad = ticket;
            match i {
                0 => bad.job += 1,
                1 => bad.child += 1,
                2 => bad.generation += 1,
                3 => bad.nonce[0] ^= 1,
                _ => bad.request_seq -= 1,
            }
            assert!(!obs.display_complete(bad));
        }
        assert!(obs.display_complete(ticket));
        assert!(!obs.display_complete(ticket));
        let transition = state(1, 11, 0, 0, b"candidate", false);
        assert!(obs.advance(&transition));
        for i in 0..5 {
            let mut obs = start();
            let mut bad = transition;
            if i != 0 {
                assert!(obs.display_complete(ticket));
            }
            match i {
                1 => bad.request_seq = 10,
                2 => bad.channel_generation += 1,
                3 => bad.attach_receipt_digest[0] ^= 1,
                4 => bad.command_digest = abi::storage_channel::file_name_digest(0, b"status"),
                _ => (),
            }
            assert!(!obs.advance(&bad));
            assert!(obs.display_ticket().is_none());
            assert!(obs.pending().is_none());
        }
    }
    fn opening() -> Observer {
        let (mut obs, argv) = Observer::launch(TAG, 1, Mode::Lab).unwrap();
        assert!(argv[5].contains("def compile_reader"));
        assert_eq!(argv[7], "lab");
        obs.feed(line(0).as_bytes(), 12296, 511).unwrap().unwrap();
        assert!(!obs.advance(&state(0, 4, 0, 0, &[], true)));
        assert!(obs.score(TAG, 0, 8, 0).is_none());
        assert!(!obs.advance(&state(0, 15, 8, 0, &[], true)));
        obs
    }
    const SOURCE: &str = "32206966206f6666736574203d3d203020656c73652031";
    const MODULE: &str = "0061736d0100000001070160027f7f017f03020100070801046e65787400000a0c010a00410241012000451b0b";
    fn first_reply() -> String {
        format!(
            "reply {TAG} 0 15 8 0 {} 1 3 {SOURCE} {MODULE}\n",
            "0".repeat(64)
        )
    }
    #[test]
    fn merged_lab_follows_the_response_image_and_rejects_unrelated_traffic() {
        fn image(mut r: KlogStorageReaderObservedV1, image: u32) -> KlogStorageReaderObservedV1 {
            let ReaderOutcomeV1::State(ref mut s) = r.outcome else {
                unreachable!()
            };
            s.resident = Some(abi::storage::reader::ResidentTurnV1 {
                pid: libos_common::spawn_policy::STORAGEOS_PID,
                request_seq: r.request_seq,
                image,
                dispatched: if image == 1 {
                    [r.request_seq, 0]
                } else {
                    [16, r.request_seq - 16]
                },
                text_digest: [image as u8; 32],
            });
            r
        }
        for failure in 0..=8 {
            let (mut obs, _) = Observer::launch(TAG, 1, Mode::Lab).unwrap();
            obs.feed(line(0).as_bytes(), 12296, 511).unwrap().unwrap();
            for (seq, reads) in [(4, 0), (15, 8)] {
                assert!(!obs.advance(&image(state(0, seq, reads, 0, &[], true), 1)));
            }
            assert!(
                obs.score(TAG, 0, 8, 0)
                    .unwrap()
                    .starts_with("score-merged ")
            );
            obs.feed(first_reply().as_bytes(), 12296, 511).unwrap();
            let reply = obs.take_lab().unwrap();
            assert!(obs.advance(&image(state(1, 16, 0, 0, reply.module(), false), 1)));
            obs.feed(line(1).as_bytes(), 12296, 511).unwrap().unwrap();
            let mut stale = command(1);
            stale.request_seq = 17;
            stale.outcome = ReaderOutcomeV1::Stale;
            stale.command_digest = abi::storage_channel::file_name_digest(0, b"undo 0");
            assert!(!obs.advance(&stale));
            let mut row = image(state(1, 29, 8, 8, reply.module(), true), 2);
            let ReaderOutcomeV1::State(ref mut s) = row.outcome else {
                unreachable!()
            };
            let witness = s.resident.as_mut().unwrap();
            match failure {
                0 => (),
                1 => witness.pid += 1,
                2 => witness.image = 1,
                3 => witness.dispatched = [17, 12],
                4 => witness.request_seq -= 1,
                5 => witness.text_digest = [1; 32],
                6 => witness.text_digest = [0; 32],
                7 => s.resident = None,
                _ => s.original_reads += 1,
            }
            assert!(!obs.advance(&row));
            let score = obs.score(TAG, 1, 8, 8);
            assert_eq!(score.is_some(), failure == 0);
            if let Some(score) = score {
                assert!(score.starts_with("score-merged 0123456789abcdef 1 29 8 8 "));
            }
        }
    }
    #[test]
    fn lab_accepts_only_real_read_deltas_and_proved_rejection_in_this_job() {
        let mut obs = opening();
        assert!(obs.score("abcd", 0, 8, 0).is_none());
        assert!(obs.score(TAG, 1, 8, 0).is_none());
        assert!(obs.score(TAG, 0, 7, 0).is_none());
        assert!(obs.score(TAG, 0, 8, 1).is_none());
        assert!(
            obs.score(TAG, 0, 8, 0)
                .unwrap()
                .starts_with("score 0123456789abcdef 0 15 8 0 ")
        );
        assert!(obs.score(TAG, 0, 8, 0).is_none());
        for &b in first_reply().as_bytes() {
            assert!(obs.feed(&[b], 12296, 511).unwrap().is_none());
        }
        let returned = obs.take_lab().unwrap();
        assert_eq!(returned.source(), b"2 if offset == 0 else 1");
        assert!(obs.take_lab().is_none());
        assert!(obs.score(TAG, 0, 8, 0).is_none());
        assert!(obs.advance(&state(1, 16, 0, 0, returned.module(), false)));
        obs.feed(line(1).as_bytes(), 12296, 511).unwrap().unwrap();
        assert!(!obs.advance(&state(1, 27, 8, 24, returned.module(), true)));
        assert!(obs.score(TAG, 1, 8, 24).is_none());
        let mut stale = command(1);
        stale.request_seq = 28;
        stale.outcome = ReaderOutcomeV1::Stale;
        stale.command_digest = abi::storage_channel::file_name_digest(0, b"undo 0");
        assert!(!obs.advance(&stale));
        assert!(obs.score(TAG, 1, 8, 24).is_none());
        assert!(!obs.advance(&state(1, 29, 8, 24, returned.module(), true)));
        assert!(obs.score(TAG, 1, 8, 23).is_none());
        let next = obs.score(TAG, 1, 8, 24).unwrap();
        assert!(next.starts_with("score 0123456789abcdef 1 29 8 24 "));
        assert!(!next.contains(&"0".repeat(64)));
    }
    #[test]
    fn lab_rejects_spliced_tag_measurement_process_or_extra_output() {
        let original = first_reply();
        for (bad, pid, job) in [
            (original.clone(), 12295, 511),
            (original.clone(), 12296, 512),
            (original.replace(TAG, "0000000000000000"), 12296, 511),
            (original.replace("15 8 0", "14 8 0"), 12296, 511),
            (original.replace("15 8 0", "15 7 0"), 12296, 511),
            (original.replace("15 8 0", "15 8 1"), 12296, 511),
            (original.replace(" 1 3 ", " 2 3 "), 12296, 511),
            (original.replace("\n", " more\n"), 12296, 511),
            (original.replace(MODULE, "00"), 12296, 511),
        ] {
            let mut obs = opening();
            obs.score(TAG, 0, 8, 0).unwrap();
            assert!(obs.feed(bad.as_bytes(), pid, job).is_err());
            assert!(obs.take_lab().is_none());
            assert!(obs.score(TAG, 0, 8, 0).is_none());
        }
        let mut obs = opening();
        obs.score(TAG, 0, 8, 0).unwrap();
        obs.feed(original.as_bytes(), 12296, 511).unwrap();
        assert!(obs.take_lab().is_some());
        assert!(!obs.advance(&state(1, 16, 0, 0, b"wrong", false)));
    }

    #[test]
    fn joint_trial_waits_for_both_executables_and_the_final_drained_queue() {
        use abi::net::{NET_SOCK_LOCAL_TCP_BASE, resident::Pair};
        let (mut obs, words) = Observer::launch(TAG, 0, Mode::Joint).unwrap();
        assert_eq!(words.last().unwrap(), "joint");
        let pair = Pair {
            connection: 31,
            sender: NET_SOCK_LOCAL_TCP_BASE + 1,
            receiver: NET_SOCK_LOCAL_TCP_BASE + 2,
            namespace: 0,
        };
        let mut seq = 10;
        for g in 0..=4 {
            let mark = obs.feed(line(g).as_bytes(), 12296, 511).unwrap();
            if g < 4 {
                assert!(mark.is_some());
                assert!(obs.advance(&command(g + 1)));
            } else {
                assert!(mark.is_none());
                assert_eq!(obs.finish(0, false), None);
            }
            let signal = loop {
                seq += 1;
                let req = obs.pending().unwrap();
                let drained = req.phase == Phase::Drained;
                let row = Receipt {
                    request: req,
                    pid: 4,
                    image: req.image(),
                    pair,
                    queued: if drained { 0 } else { 128 },
                    consumed: req.consumed(),
                    code: [req.image() as u8; 32],
                    queued_sha256: if drained {
                        Sha256::digest([]).into()
                    } else {
                        Sha256::digest(req.frame()).into()
                    },
                    rpc: seq,
                    trace: seq + 17,
                };
                assert!(obs.acknowledged(Receipt { pid: 3, ..row }).is_err());
                assert!(obs.acknowledged(Receipt { queued: 127, ..row }).is_err());
                if seq > 11 {
                    assert!(
                        obs.acknowledged(Receipt {
                            pair: Pair {
                                connection: 55,
                                ..pair
                            },
                            ..row
                        })
                        .is_err()
                    );
                }
                let next = obs.acknowledged(row).unwrap();
                assert!(obs.acknowledged(row).is_err());
                if let Some(signal) = next {
                    break signal;
                }
            };
            if g < 4 {
                assert_eq!(signal, b"continue\n")
            } else {
                assert_eq!(signal, b"finish\n")
            }
        }
        assert_eq!(obs.finish(0, false).unwrap().generation, 4);
        assert_eq!(seq, 19);
    }

    #[test]
    fn stream_client_needs_four_acknowledged_transitions_and_one_clean_exit() {
        for width in [1, 2, 3, 31, 127, 256, 512] {
            let (mut obs, words) = Observer::launch(TAG, 75, Mode::Watch).unwrap();
            assert_eq!(words[6], TAG);
            assert_eq!(words[5], CLIENT);
            assert!(obs.expired(60075) && !obs.expired(60074));
            for g in 0..=4 {
                assert!(!obs.advance(&command(g + 1)));
                let mut found = None;
                for bytes in line(g).as_bytes().chunks(width) {
                    assert!(found.is_none());
                    found = obs.feed(bytes, 12296, 812).unwrap();
                }
                if g < 4 {
                    let mark = found.unwrap();
                    assert_eq!(mark.request_seq, g * 9);
                    assert_eq!(mark.generation, u32::try_from(g).unwrap());
                    assert!(!obs.advance(&command(g + 2)));
                    assert!(!obs.advance(&KlogStorageReaderObservedV1 {
                        outcome: ReaderOutcomeV1::Stale,
                        ..command(g + 1)
                    }));
                    if g > 0 {
                        assert!(!obs.advance(&KlogStorageReaderObservedV1 {
                            channel_generation: 18,
                            ..command(g + 1)
                        }));
                        assert!(!obs.advance(&KlogStorageReaderObservedV1 {
                            request_seq: g * 9,
                            ..command(g + 1)
                        }));
                    }
                    assert!(obs.advance(&command(g + 1)));
                } else {
                    assert_eq!(found, None);
                    assert_eq!(obs.finish(0, true), None);
                    assert_eq!(obs.finish(1, false), None);
                    assert_eq!(obs.finish(0, false).unwrap().generation, 4);
                    assert_eq!(obs.finish(0, false), None);
                }
            }
        }
    }

    #[test]
    fn substituted_fds_process_bytes_or_extra_frames_never_confirm_a_transition() {
        for tag in ["0123456789abcde", "0123456789abcdeg", "0123456789abcde0x"] {
            assert!(Observer::launch(tag, 0, Mode::Watch).is_none());
        }
        for (input, pid, job) in [
            (line(1).replace(" 5 6 ", " 5 7 "), 12296, 11),
            (line(1).replace(" 3 3 ", " 3 4 "), 12296, 11),
            (line(1).replace("00\n", "01\n"), 12296, 11),
            (line(1).replace(" 49153 ", " 49154 "), 12296, 11),
            (line(1), 12297, 11),
            (line(1), 12296, 12),
            (line(2), 12296, 11),
            (line(1) + &line(1), 12296, 11),
            ("a".repeat(385), 12296, 11),
        ] {
            let (mut obs, _) = Observer::launch(TAG, 0, Mode::Watch).unwrap();
            assert!(obs.feed(line(0).as_bytes(), 12296, 11).unwrap().is_some());
            assert!(obs.advance(&command(1)));
            assert!(obs.feed(input.as_bytes(), pid, job).is_err());
            assert_eq!(obs.finish(0, false), None);
        }
    }
}
