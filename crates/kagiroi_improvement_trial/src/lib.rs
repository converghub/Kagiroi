//! Paired trials of discrete configurations. The owner supplies measurements from its
//! own replay and a correctness oracle. No candidate code runs inside this selector.
#![no_std]

pub const PAIRS: usize = 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Qualify,
    Keep,
    Adopt,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub current: u64,
    pub repeat: u64,
    pub candidate: u64,
    pub equivalent: bool,
    pub exercised: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CaseResult {
    pub current_p95: u64,
    pub repeat_p95: u64,
    pub candidate_p95: u64,
    pub wins: u8,
}

impl CaseResult {
    pub fn non_regressing(&self) -> bool {
        let low = self.current_p95.min(self.repeat_p95);
        let high = self.current_p95.max(self.repeat_p95);
        let noise = (high - low).max(high.div_ceil(20));
        self.candidate_p95.saturating_sub(low) <= noise && high - low <= high.div_ceil(5)
    }
}
pub struct Trial<const CASES: usize> {
    pub measured: Option<[CaseResult; CASES]>,
    samples: [[Sample; PAIRS]; CASES],
    filled: usize,
}

impl<const CASES: usize> Trial<CASES> {
    pub const fn new() -> Self {
        assert!(CASES > 0);
        Self {
            measured: None,
            samples: [[Sample {
                current: 0,
                repeat: 0,
                candidate: 0,
                equivalent: false,
                exercised: false,
            }; PAIRS]; CASES],
            filled: 0,
        }
    }
    pub fn next(&self) -> (usize, usize) {
        (self.filled % CASES, self.filled / CASES)
    }
    pub fn reset(&mut self) {
        self.filled = 0;
    }

    /// One sample for the next prescribed case, in round-robin order. A completed
    /// trial starts a fresh window so observations never leak into another candidate.
    pub fn observe(&mut self, sample: Sample) -> Option<Verdict> {
        if self.filled == 0 {
            self.measured = None;
        }
        if !sample.equivalent || [sample.current, sample.repeat, sample.candidate].contains(&0) {
            self.reset();
            return Some(Verdict::Reject);
        }
        let (case, round) = self.next();
        self.samples[case][round] = sample;
        self.filled += 1;
        if self.filled < CASES * PAIRS {
            return None;
        }
        self.reset();
        let mut improvement = false;
        let mut protected = true;
        let mut results = [CaseResult::default(); CASES];
        for (index, rows) in self.samples.iter().enumerate() {
            let tail = |mut v: [u64; PAIRS]| {
                v.sort_unstable();
                v[(PAIRS * 95).div_ceil(100) - 1]
            };
            let current = tail(rows.map(|s| s.current));
            let repeat = tail(rows.map(|s| s.repeat));
            let candidate = tail(rows.map(|s| s.candidate));
            let low = current.min(repeat);
            let high = current.max(repeat);
            let noise = (high - low).max(high.div_ceil(20));

            let wins = rows
                .iter()
                .filter(|s| s.exercised && s.candidate < s.current.min(s.repeat))
                .count();
            results[index] = CaseResult {
                current_p95: current,
                repeat_p95: repeat,
                candidate_p95: candidate,
                wins: wins as u8,
            };
            protected &= results[index].non_regressing();
            improvement |= low.saturating_sub(candidate) > noise && wins >= 15;
        }
        self.measured = Some(results);
        Some(if protected && improvement {
            Verdict::Adopt
        } else {
            Verdict::Keep
        })
    }
}

/// A ticket belongs to exactly one front-line version and one sample. Workers can
/// return out of order or after a reset; those results cannot change the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probe {
    domain: u64,
    serial: u64,
    pub active: usize,
    pub candidate: usize,
    pub case: usize,
    pub round: usize,
}

/// Index zero is the immutable reference. The index-to-artifact mapping is fixed
/// for the lifetime of this object (for example, by the loaded KEX).
pub struct Campaign<const CASES: usize> {
    domain: u64,
    rejected: u64,
    trial: Trial<CASES>,
    pub measured: Option<[CaseResult; CASES]>,
    pending: Option<Probe>,
    count: usize,
    active: usize,
    candidate: usize,
    serial: u64,
    pub decisions: u64,
    pub last: Option<Verdict>,
}

impl<const CASES: usize> Campaign<CASES> {
    pub const fn new(domain: u64, count: usize) -> Self {
        assert!(count >= 2 && count <= 64);
        Self {
            domain,
            rejected: 0,
            measured: None,
            pending: None,
            trial: Trial::new(),
            count,
            active: 0,
            candidate: 1,
            serial: 0,
            decisions: 0,
            last: None,
        }
    }
    pub fn probe(&self) -> Probe {
        let (case, round) = self.trial.next();
        Probe {
            domain: self.domain,
            serial: self.serial,
            active: self.active,
            candidate: self.candidate,
            case,
            round,
        }
    }
    pub fn discard_window(&mut self) {
        self.pending = None;
        self.serial = self
            .serial
            .checked_add(1)
            .expect("sample counter exhausted");
        self.trial.reset();
    }
    pub fn reset(&mut self) {
        self.discard_window();
        self.active = 0;
        self.rejected = 0;
        self.measured = None;
        self.candidate = 1;
        self.last = None;
    }
    pub fn has_candidate(&self) -> bool {
        self.candidate != self.active
    }
    /// Demand-driven owners start a window only after real use. Finish
    /// its matched samples even if the foreground then goes quiet. A live
    /// decision in progress belongs to the owner, not to another replay.
    pub fn ready_for_replay(&self, used: bool) -> bool {
        self.has_candidate() && self.pending.is_none() && (used || self.trial.filled != 0)
    }
    fn advance(&mut self) {
        for _ in 0..self.count {
            self.candidate = (self.candidate + 1) % self.count;
            if self.candidate != self.active && self.rejected & (1 << self.candidate) == 0 {
                return;
            }
        }
        self.candidate = self.active;
    }
    /// Append only after the owner has installed a new immutable implementation
    /// in its registry. Previously issued indices must never be rebound.
    pub fn register(&mut self) -> Option<usize> {
        if self.count == 64 {
            return None;
        }
        let id = self.count;
        self.count += 1;
        if !self.has_candidate() {
            self.candidate = id;
        }
        Some(id)
    }
    /// The owner has fenced the failed shadow (e.g. a timed-out private VM).
    /// Keep the foreground pointer and skip that version until explicit reset.
    pub fn fault(&mut self, ticket: Probe) -> Option<Verdict> {
        if !self.has_candidate() || ticket != self.probe() {
            return None;
        }
        self.discard_window();
        self.measured = None;
        self.rejected |= 1 << self.candidate;
        self.advance();
        self.last = Some(Verdict::Reject);
        self.decisions += 1;
        self.last
    }
    pub fn submit(
        &mut self,
        ticket: Probe,
        sample: Sample,
        active_correct: bool,
    ) -> Option<Verdict> {
        if self.pending.is_some() || !self.has_candidate() || ticket != self.probe() {
            return None;
        }
        if !active_correct {
            self.discard_window();
            self.measured = None;
            self.rejected |= 1 << self.active;
            self.active = 0;
            if !sample.equivalent {
                self.rejected |= 1 << self.candidate;
            }
            self.advance();
            self.last = Some(Verdict::Reject);
            self.decisions += 1;
            return self.last;
        }
        if !sample.equivalent {
            return self.fault(ticket);
        }
        self.serial = self
            .serial
            .checked_add(1)
            .expect("sample counter exhausted");
        let result = self.trial.observe(sample)?;
        self.measured = self.trial.measured;
        if result == Verdict::Adopt {
            self.pending = Some(ticket);
            return Some(Verdict::Qualify);
        }
        self.advance();
        self.last = Some(result);
        self.decisions += 1;
        self.last
    }
    /// Commit at the owner's handoff boundary only after its independent live
    /// check. A late approval after stop, rollback or a different trial is inert.
    pub fn resolve(&mut self, ticket: Probe, passed: bool) -> Option<Verdict> {
        if self.pending != Some(ticket) {
            return None;
        }
        self.pending = None;
        if passed {
            self.active = self.candidate;
        }
        self.advance();
        self.decisions += 1;
        self.last = Some(if passed {
            Verdict::Adopt
        } else {
            Verdict::Keep
        });
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn window(a: u64, b: u64, slow_case: bool, exercised: bool) -> Verdict {
        let mut trial = Trial::<2>::new();
        for i in 0..PAIRS * 2 {
            let candidate = if slow_case && i % 2 == 1 { 150 } else { b };
            let v = trial.observe(Sample {
                current: 100,
                repeat: a,
                candidate,
                equivalent: true,
                exercised,
            });
            if let Some(v) = v {
                assert_eq!(i, PAIRS * 2 - 1);
                return v;
            }
        }
        panic!()
    }
    #[test]
    fn compares_tail_noise_reach_and_protected_cases() {
        assert_eq!(window(99, 73, false, true), Verdict::Adopt);
        assert_eq!(window(99, 73, true, true), Verdict::Keep);
        assert_eq!(window(130, 80, false, true), Verdict::Keep);
        assert_eq!(window(99, 73, false, false), Verdict::Keep);
    }
    #[test]
    fn wrong_output_and_invalid_clocks_clear_partial_round() {
        let mut t = Trial::<3>::new();
        let s = Sample {
            current: 7,
            repeat: 7,
            candidate: 3,
            equivalent: true,
            exercised: true,
        };
        assert_eq!(t.observe(s), None);
        assert_eq!(
            t.observe(Sample {
                equivalent: false,
                ..s
            }),
            Some(Verdict::Reject)
        );
        assert_eq!(t.next(), (0, 0));
        assert_eq!(t.observe(Sample { repeat: 0, ..s }), Some(Verdict::Reject));
    }
    #[test]
    fn hung_candidate_stale_replies_new_version_and_rollback() {
        let mut c = Campaign::<1>::new(19, 2);
        let good = Sample {
            current: 100,
            repeat: 100,
            candidate: 70,
            equivalent: true,
            exercised: true,
        };
        let old = c.probe();
        assert_eq!(c.fault(old), Some(Verdict::Reject));
        assert!(!c.has_candidate());
        assert_eq!(c.probe().active, 0);
        assert_eq!(c.register(), Some(2));
        assert_eq!(c.submit(old, good, true), None);
        let other = Campaign::<1>::new(20, 3).probe();
        assert_eq!(c.submit(other, good, true), None);
        for _ in 0..PAIRS {
            let p = c.probe();
            if c.submit(p, good, true) == Some(Verdict::Qualify) {
                assert_eq!(c.probe().active, 0);
                assert_eq!(c.resolve(old, true), None);
                assert_eq!(c.resolve(p, true), Some(Verdict::Adopt));
                assert_eq!(c.resolve(p, true), None);
            }
        }
        assert_eq!(c.probe().active, 2);
        c.submit(c.probe(), good, false);
        assert_eq!(c.probe().active, 0);
        assert!(!c.has_candidate());
    }
}
