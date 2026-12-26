//! Passive terminal child observations. One writer (the jobs mutex).
//! No command line, argument, text, secret, subscriber or guest capability.
//! Offline observers authenticate this page by the DisplayOS translation.
//! The checksum detects torn or damaged observations, not malicious writers.

use core::sync::atomic::{AtomicU64, Ordering::SeqCst};

pub(super) const SLOTS: usize = 4;
const WORDS: usize = 8;
const HEADER: usize = 8;
const EVENTS: usize = HEADER + SLOTS * WORDS;
const WIDTH: usize = 56;
const MAGIC: u64 = u64::from_le_bytes(*b"KGLIFE01");
const PRIME: u64 = 0x100000001b3;

#[repr(C, align(4096))]
struct Log([AtomicU64; 512]);

const _: () = assert!(core::mem::size_of::<Log>() == 4096);

#[derive(Copy, Clone)]
pub(super) struct Child {
    pub slot: u8,
    pub generation: u32,
    pub trace: u64,
    pub pid: u32,
}

pub(super) enum Event {
    Started,
    Ended(i32),
    Stopped,
    Uncertain,
}

static LOG: Log = Log::new();

pub(super) fn attach() {
    // Publish the magic at runtime so the archive of the executable is
    // never mistaken for the running writer.
    let log = core::hint::black_box(&LOG);
    if log.0[0].load(SeqCst) == 0 {
        log.0[0].store(MAGIC, SeqCst);
    }
}

pub(super) fn observe(child: Child, event: Event) {
    core::hint::black_box(&LOG).push(child, event);
}

fn check(row: &[u64]) -> u64 {
    row.iter().fold(MAGIC, |h, &x| (h ^ x).wrapping_mul(PRIME))
}

impl Log {
    const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; 512])
    }

    fn push(&self, child: Child, event: Event) {
        let words = &self.0;
        if words[2].load(SeqCst) != 0 {
            return;
        }
        let serial = words[1].load(SeqCst);
        // Once a non-wrapping publication is impossible, the reader must
        // never infer that the terminal was merely idle.
        if serial & 1 != 0
            || serial.checked_add(2).is_none()
            || child.pid == 0
            || usize::from(child.slot) >= SLOTS
        {
            words[2].store(1, SeqCst);
            return;
        }
        let index = serial / 2;
        let n = index + 1;
        let base = HEADER + WORDS * usize::from(child.slot);
        let previous: [u64; WORDS] = core::array::from_fn(|i| words[base + i].load(SeqCst));
        let origin = u64::from(child.generation) << 32 | u64::from(child.slot);
        let run = previous[5] == 1;
        let start = matches!(event, Event::Started);
        if start == run
            || (run
                && (previous[1] != origin
                    || previous[2] != child.trace
                    || previous[3] != u64::from(child.pid)
                    || previous[7] != check(&previous[..7])))
        {
            words[2].store(1, SeqCst);
            return;
        }
        let birth = if start { n } else { previous[0] };
        let (kind, reason) = match event {
            Event::Started => (1, 0),
            Event::Ended(code) => (2, u64::from(code as u32)),
            Event::Stopped => (3, 0),
            Event::Uncertain => (4, 0),
        };
        let mut row = [
            n,
            origin,
            child.trace,
            u64::from(child.pid),
            birth,
            kind,
            reason,
            0,
        ];
        row[7] = check(&row[..7]);
        words[1].store(serial + 1, SeqCst);
        for dest in [base, EVENTS + (index % WIDTH as u64) as usize * WORDS] {
            for (word, v) in words[dest..dest + WORDS].iter().zip(row) {
                word.store(v, SeqCst);
            }
        }
        words[1].store(serial + 2, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(slot: u8) -> Child {
        Child {
            slot,
            generation: 7,
            trace: 95,
            pid: 7,
        }
    }

    fn row(log: &Log, at: usize) -> [u64; 8] {
        let row = core::array::from_fn(|i| log.0[at + i].load(SeqCst));
        assert_eq!(row[7], check(&row[..7]));
        row
    }

    #[test]
    fn retains_signed_exit_and_distinguishes_requested_stop() {
        let log = Log::new();
        for (i, event) in [
            Event::Ended(-9),
            Event::Ended(137),
            Event::Stopped,
            Event::Uncertain,
        ]
        .into_iter()
        .enumerate()
        {
            log.push(child(i as u8), Event::Started);
            log.push(child(i as u8), event);
        }
        for (i, (kind, code)) in [(2, -9), (2, 137), (3, 0), (4, 0)].into_iter().enumerate() {
            let record = row(&log, HEADER + i * WORDS);
            assert_eq!(record, row(&log, EVENTS + (i * 2 + 1) * WORDS));
            assert_eq!(record[4], (i * 2 + 1) as u64);
            assert_eq!(record[5], kind);
            assert_eq!(record[6] as u32 as i32, code);
        }
        assert_eq!(log.0[1].load(SeqCst), 16);
        assert_eq!(log.0[2].load(SeqCst), 0);
    }

    #[test]
    fn same_pid_and_slot_are_new_incarnations_after_the_ring_wraps() {
        let log = Log::new();
        log.push(child(3), Event::Started);
        for _ in 0..1057 {
            log.push(child(0), Event::Started);
            log.push(child(0), Event::Ended(0));
        }
        log.push(child(3), Event::Ended(-11));
        let n = 2116;
        for i in n - WIDTH..n {
            let record = row(&log, EVENTS + i % WIDTH * WORDS);
            assert_eq!(record[0], (i + 1) as u64);
            if i + 1 < n {
                assert_eq!(record[4], ((i + 1) & !1) as u64);
            }
        }
        let last = row(&log, HEADER + 3 * WORDS);
        assert_eq!(last[4], 1);
        assert_eq!(last[6] as u32 as i32, -11);
        assert_eq!(log.0[1].load(SeqCst), 2 * n as u64);
        assert_eq!(log.0[2].load(SeqCst), 0);
    }

    #[cfg(not(target_os = "none"))]
    #[test]
    fn replacing_workers_does_not_stop_this_or_subsequent_jobs() {
        use crate::run_job_core::{Frame, Frames, RunPeer};
        let log = Log::new();
        let mut peer = RunPeer::new(true);
        assert_eq!(peer.recorded(Some(4104)), None);
        peer.connected(4103);
        assert_eq!(peer.recorded(None), None);
        let mut pid = None;
        let mut frames = Frames::new();
        for wire in [
            b"P\0\x044104".as_slice(),
            b"P\0\x044105",
            b"P\0\x044107",
            b"X\0\x030 0",
        ] {
            let started = pid.is_some();
            let mut ended = false;
            frames
                .feed(wire, |frame| match frame {
                    Frame::Started(v) => pid = Some(v),
                    Frame::Ended {
                        code: 0,
                        held: false,
                    } => ended = true,
                    _ => panic!("unexpected worker frame"),
                })
                .unwrap();
            let active = Child {
                pid: peer.recorded(pid).unwrap(),
                ..child(1)
            };
            assert_eq!(active.pid, 4103);
            if !started {
                log.push(active, Event::Started);
            }
            if ended {
                log.push(active, Event::Ended(0));
            }
        }
        assert_eq!(pid, Some(4107));
        let mut plain = RunPeer::new(false);
        plain.connected(4108);
        let next = Child {
            pid: plain.recorded(Some(4109)).unwrap(),
            trace: 96,
            ..child(1)
        };
        log.push(next, Event::Started);
        log.push(next, Event::Ended(0));
        assert_eq!(log.0[1].load(SeqCst), 8);
        assert_eq!(log.0[2].load(SeqCst), 0);
        for (i, expected) in [4103, 4103, 4109, 4109].into_iter().enumerate() {
            let record = row(&log, EVENTS + i * WORDS);
            assert_eq!(record[3], expected);
            assert_eq!(record[4], 1 + 2 * (i / 2) as u64);
            assert_eq!(record[5], 1 + (i % 2) as u64);
        }
    }

    #[test]
    fn window_never_hides_lost_or_mismatched_events() {
        let log = Log::new();
        log.0[1].store(u64::MAX - 1, SeqCst);
        log.push(child(2), Event::Started);
        assert_eq!(log.0[1].load(SeqCst), u64::MAX - 1);
        assert_eq!(log.0[2].load(SeqCst), 1);
        for c in [
            Child {
                generation: 8,
                ..child(2)
            },
            Child { pid: 8, ..child(2) },
            child(1),
            child(4),
        ] {
            let log = Log::new();
            log.push(child(2), Event::Started);
            log.push(c, Event::Ended(-9));
            log.push(child(2), Event::Ended(-9));
            assert_eq!(log.0[1].load(SeqCst), 2);
            assert_eq!(log.0[2].load(SeqCst), 1);
        }
    }
}
