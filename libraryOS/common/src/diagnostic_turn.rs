//! A bounded, single-owner exchange at the unused end of the fifth
//! telemetry page. The hello transaction occupies only the prefix. The
//! four telemetry frame pages and their capacity do not change.
use crate::telemetry_ring::TelemetryFrameV2;
use abi::diagnostic_turn::{Frame, Receipt, Request};
use core::sync::atomic::{AtomicU64, Ordering};

pub fn sample(frame: &TelemetryFrameV2, seq: u64, drops: u64) -> Frame {
    Frame {
        seq,
        ticks: frame.telemetry.scheduler_ticks,
        drops,
        preempts: frame.telemetry.quantum_preempts,
        active: frame.proc_header.active_count,
        returned: frame.proc_header.returned_count,
    }
}

const REQUEST: usize = 2;
const RESPONSE: usize = REQUEST + Request::SIZE / 8;
const WORDS: usize = RESPONSE + Receipt::SIZE / 8;
pub(crate) const OFFSET: usize = 3200;
const _: () = {
    assert!(OFFSET % 64 == 0 && OFFSET + 8 * WORDS <= 4096);
    assert!(Request::SIZE % 8 == 0 && Receipt::SIZE % 8 == 0);
};

/// Each word has one writer. Words 0 and 1 publish the request and
/// completion respectively. A zeroed page admits generation 1 only.
#[derive(Clone, Copy)]
pub struct Mailbox<'a>(&'a [AtomicU64; WORDS]);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
impl Mailbox<'static> {
    /// # Safety
    /// Must be used only by DisplayOS or DiagnosticsOS once they have
    /// mapped their shared telemetry pages for the lifetime of the process.
    pub unsafe fn mapped() -> Option<Self> {
        use crate::telemetry_ring as ring;
        if !ring::is_mapped() || !ring::ring_ready(ring::TELEMETRY_RING_BASE_UVA) {
            return None;
        }
        let p = ring::HELLO_HOTLOAD_DIAGNOSTICS_PAGE_UVA + OFFSET;
        // SAFETY: aligned, mapped and disjoint from the hello exchange.
        Some(Self(unsafe { &*(p as *const [AtomicU64; WORDS]) }))
    }
}

impl Mailbox<'_> {
    fn seq(&self, i: usize) -> u64 {
        self.0[i].load(Ordering::Acquire)
    }
    fn send(&self, at: usize, bytes: &[u8]) {
        for (word, bytes) in self.0[at..].iter().zip(bytes.chunks_exact(8)) {
            word.store(
                u64::from_le_bytes(bytes.try_into().unwrap()),
                Ordering::Relaxed,
            );
        }
    }
    fn read<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut bytes = [0; N];
        for (v, dst) in self.0[at..].iter().zip(bytes.chunks_exact_mut(8)) {
            dst.copy_from_slice(&v.load(Ordering::Relaxed).to_le_bytes());
        }
        bytes
    }
    /// Called only by the display observer. Each request is submitted
    /// once. A cancelled or unidentified turn never frees a new generation.
    pub fn submit(&self, r: Request) -> bool {
        if !r.valid() {
            return false;
        }
        let g = u64::from(r.generation);
        if self.seq(0) != g - 1 || self.seq(1) != g - 1 {
            return false;
        }
        if g > 1 {
            let Some(prior) = Receipt::decode(&self.read::<{ Receipt::SIZE }>(RESPONSE)) else {
                return false;
            };
            if !r.follows(Some(prior.request))
                || prior.pid != crate::spawn_policy::DIAGNOSTICSOS_PID
            {
                return false;
            }
        }
        self.send(REQUEST, &r.encode());
        self.0[0].store(g, Ordering::Release);
        true
    }
    /// Called by the diagnostics producer, which independently retains its
    /// local previous request across turns.
    pub fn pending(&self) -> Option<Request> {
        let g = self.seq(0);
        if !(1..=4).contains(&g) || self.seq(1) != g - 1 {
            return None;
        }
        let r = Request::decode(&self.read::<{ Request::SIZE }>(REQUEST))?;
        (u64::from(r.generation) == g && self.seq(0) == g && self.seq(1) == g - 1).then_some(r)
    }
    pub fn complete(&self, row: Receipt) -> bool {
        if row.pid != crate::spawn_policy::DIAGNOSTICSOS_PID
            || !row.valid()
            || self.pending() != Some(row.request)
        {
            return false;
        }
        self.send(RESPONSE, &row.encode());
        self.0[1].store(u64::from(row.request.generation), Ordering::Release);
        true
    }
    pub fn response(&self, expected: Request) -> Option<Receipt> {
        let g = u64::from(expected.generation);
        if !expected.valid() || self.seq(0) != g || self.seq(1) != g {
            return None;
        }
        let row = Receipt::decode(&self.read::<{ Receipt::SIZE }>(RESPONSE))?;
        (row.request == expected
            && row.pid == crate::spawn_policy::DIAGNOSTICSOS_PID
            && self.seq(0) == g
            && self.seq(1) == g)
            .then_some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[repr(C, align(4096))]
    struct Page([AtomicU64; 512]);

    #[test]
    fn fixed_exchange_does_not_touch_the_hello_transaction_or_reaccept_a_turn() {
        let page = Page([const { AtomicU64::new(0) }; 512]);
        let base = page.0.as_ptr() as usize;
        // SAFETY: this is a dedicated aligned page, with one local owner.
        assert!(unsafe { crate::hello_hotload::initialize_diagnostics_page(base) });
        let prefix = || {
            page.0[..OFFSET / 8]
                .iter()
                .map(|v| v.load(Ordering::Acquire))
                .collect::<std::vec::Vec<_>>()
        };
        let before = prefix();
        let m = Mailbox(page.0[OFFSET / 8..OFFSET / 8 + WORDS].try_into().unwrap());
        assert_eq!(m.pending(), None);
        for g in 1..=4 {
            let r = Request {
                generation: g,
                job: 37,
                nonce: *b"0123456789abcdef",
                storage_seq: g as u64 * 15,
                network_rpc: g as u64 * 7,
            };
            let row = Receipt {
                request: r,
                pid: 5,
                start: 47 + u64::from(g) * 4,
                before: r.before(),
                after: r.after(),
                code: [[r.before(); 32], [r.after(); 32]],
                checkpoints: [[7; 32], [8; 32]],
            };
            assert!(!m.complete(row));
            assert!(m.submit(r));
            assert!(!m.submit(r));
            assert_eq!(m.pending(), Some(r));
            assert_eq!(m.response(r), None);
            let alien = Request { job: 99, ..r };
            assert!(!m.complete(Receipt {
                request: alien,
                ..row
            }));
            assert!(!m.complete(Receipt { pid: 4, ..row }));
            assert!(m.complete(row));
            assert!(!m.complete(row));
            assert!(!m.submit(r));
            assert_eq!(m.pending(), None);
            assert_eq!(m.response(r), Some(row));
            assert_eq!(m.response(alien), None);
            assert_eq!(prefix(), before);
        }
        // SAFETY: this checks the disjoint prefix initialized above.
        assert!(unsafe { crate::hello_hotload::read_diagnostics_receipt(base) }.is_none());
    }
}
