//! Self-modification in the private, opt-in recovery compiler. An instruction
//! is one binary expression over eight observations. It has no control flow,
//! I/O, addresses or access to the judge. The cross and mutation expressions
//! operate on the searcher's own instructions as well as on XOR graphs.
use super::{
    codec::Circuit,
    hex,
    layout::{Layout, Rules},
    method_graph::Graph,
    portfolio::{self, Coverage},
};
use alloc::{string::String, vec::Vec};
use core::{cmp::Reverse, fmt::Write};
use sha2::{Digest, Sha256};

type Genes = [u8; 8];
type Memory = [u8; 4];
type Generator = [u8; 3];

fn generator(method: &Genes) -> Generator {
    [method[0], method[2], method[3]]
}
const FOUNDER: Genes = [0x0a, 0x12, 0x31, 0x0c, 0x00, 0x11, 0x36, 0x03];
const DONOR: Genes = [0x2c, 0x4b, 0x82, 0x68, 0x4e, 0x46, 0x70, 0x6e];
pub(super) const TRIALS: usize = 3;
const TRAIN: u8 = 16;
const AUDIT: u8 = 24;
const TRANSFER: u8 = 8;
const EPOCHS: usize = 16;
const MAX_EVENTS: usize = EPOCHS + (32 - 8);
const QUARANTINE: usize = 32;

pub(super) fn expr(op: u8, features: [i64; 8]) -> i64 {
    let x = features[usize::from((op >> 3) & 7)];
    let y = features[usize::from(op & 7)];
    match op >> 6 {
        0 => x + y,
        1 => x - y,
        2 => x * y,
        _ => x.max(y),
    }
}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in parts {
        h.update(part);
    }
    h.finalize().into()
}

fn code_hash(code: &[(u8, u8)]) -> [u8; 32] {
    let mut h = Sha256::new();
    for &(a, b) in code {
        h.update([a, b]);
    }
    h.finalize().into()
}

#[derive(Clone, Copy)]
enum Grammar {
    Prune,
    Construct,
    Horizon,
    Portfolio,
}

impl Grammar {
    fn constructive(self) -> bool {
        !matches!(self, Self::Prune)
    }

    fn portfolio(self) -> bool {
        matches!(self, Self::Portfolio)
    }

    fn projection(self, graph: &Graph, method: &Genes) -> Option<usize> {
        if matches!(self, Self::Horizon | Self::Portfolio) && method[4] >= 0xe0 {
            graph.projection_distance()
        } else {
            None
        }
    }
}

// One computation of a distinct non-input output is a lower bound.
// A solution closes at least half of the gap to that bound.
struct Problem {
    grammar: Grammar,
    input: [u8; 32],
    graph: Graph,
    cost: usize,
    gap: usize,
    rows: Vec<u8>,
    policy: Rules,
    limit: (usize, usize),
    assessed: Vec<(Vec<(u8, u8)>, bool)>,
}

impl Problem {
    // Multiple competing searchers often emit the exact same graph. Keep
    // only local, byte-matched feasibility results for this one contest.
    fn permits(&mut self, code: &[(u8, u8)]) -> Option<bool> {
        if let Some((_, ok)) = self.assessed.iter().find(|(saved, _)| saved == code) {
            return Some(*ok);
        }
        let (peak, area) = Layout::train(&self.rows, code, self.policy)?.cost();
        let ok = peak <= self.limit.0 && area <= self.limit.1;
        self.assessed.push((code.to_vec(), ok));
        Some(ok)
    }
}

fn problems(
    salt: &[u8; 8],
    epoch: u8,
    split: u8,
    count: u8,
    policy: Rules,
    grammar: Grammar,
) -> Option<Vec<Problem>> {
    let mut set = Vec::with_capacity(usize::from(count));
    for index in 0..count {
        let mut data = hash(&[b"Kagiroi/method/1/", salt, &[epoch, split, index]]);
        let len = usize::from(12 + data[31] % 13);
        let rows = &mut data[..len];
        let mut outputs = 0;
        for i in 0..len {
            if rows[i] == 0 {
                rows[i] = 255;
            }
            if !rows[i].is_power_of_two() && !rows[..i].contains(&rows[i]) {
                outputs += 1;
            }
        }
        let base = Circuit::synthesize(rows)?;
        let cost = base.code().len();
        set.push(Problem {
            grammar,
            input: hash(&[rows]),
            graph: base.graph(rows)?,
            cost,
            gap: cost.checked_sub(outputs)?,
            rows: rows.to_vec(),
            policy,
            limit: Layout::train(rows, base.code(), policy)?.cost(),
            assessed: Vec::new(),
        });
    }
    Some(set)
}

#[derive(Clone)]
struct Score {
    saved: u16,
    solved: u8,
    failures: Memory,
    trace: [u8; 32],
}

impl Score {
    fn measure(tasks: &mut [Problem], method: &Genes, memory: &Memory) -> Option<Self> {
        Self::examine(tasks, method, memory, None)
    }

    fn examine(
        tasks: &mut [Problem],
        method: &Genes,
        memory: &Memory,
        mut coverage: Option<&mut Coverage>,
    ) -> Option<Self> {
        if coverage.is_some() && (tasks.len() != usize::from(TRAIN) || method[4] < 0xc0) {
            return None;
        }
        let mut h = Sha256::new();
        let mut saved = 0;
        let mut solved = 0;
        let mut failures = [0; 4];
        for (index, task) in tasks.iter_mut().enumerate() {
            h.update(task.input);
            let distance = task.grammar.projection(&task.graph, method);
            let mut trials = if distance.is_none() {
                task.graph
                    .trials(method, memory, task.grammar.constructive())?
            } else {
                Vec::new()
            }
            .into_iter();
            let mut best = task.cost;
            let mut count = 0;
            for i in 0..TRIALS {
                let trial = if let Some(d) = distance {
                    task.graph
                        .projected_trial(method, d, i, task.grammar.portfolio())?
                } else if let Some(trial) = trials.next() {
                    trial
                } else {
                    break;
                };
                count += 1;
                h.update(code_hash(&trial.code));
                if trial.code.len() >= best || !task.permits(&trial.code)? {
                    failures[trial.family] += 1;
                } else {
                    best = trial.code.len();
                    if let Some(blocks) = coverage.as_deref_mut() {
                        let gain = task.cost - best;
                        blocks.observe(
                            method,
                            trial.family,
                            index,
                            gain.try_into().ok()?,
                            2 * gain >= task.gap,
                        )?;
                    }
                }
                if let Some(d) = distance {
                    // Only an independently feasible, solved task may stop
                    // early. The actual installation always compares all three.
                    let gain = task.cost - best;
                    if gain > 0
                        && 2 * gain >= task.gap
                        && (d <= 4 || count >= 2 || task.gap - gain <= d - 2)
                    {
                        break;
                    }
                }
            }
            let gain = task.cost - best;
            saved += gain as u16;
            solved += u8::from(gain > 0 && 2 * gain >= task.gap);
            h.update([count, gain as u8]);
        }
        Some(Self {
            saved,
            solved,
            failures,
            trace: h.finalize().into(),
        })
    }

    fn improves(&self, old: &Self) -> bool {
        self.saved > old.saved && self.solved >= old.solved
    }

    fn record(&self, method: &Genes, h: &mut Sha256) {
        h.update(method);
        h.update(self.saved.to_le_bytes());
        h.update([self.solved]);
        h.update(self.failures);
        h.update(self.trace);
    }
}

struct Training {
    parent: Score,
    control: Score,
    carry: Memory,
}

impl Training {
    // Stable ties. Compare distinct executable behavior, not spelling.
    // Simply changing the failure counters is insufficient.
    fn shortlist<'a>(
        &self,
        measured: &'a [(Genes, Score)],
    ) -> (Option<&'a (Genes, Score)>, Option<Genes>) {
        let mut ordered: Vec<_> = measured.iter().collect();
        ordered.sort_by_key(|(_, s)| Reverse((s.saved, s.solved)));
        let mut seen = Vec::from([self.parent.trace, self.control.trace]);
        ordered.retain(|(_, s)| {
            if seen.contains(&s.trace) {
                return false;
            }
            seen.push(s.trace);
            true
        });
        let winner = ordered
            .iter()
            .copied()
            .find(|(_, s)| s.improves(&self.parent) && s.improves(&self.control));
        let donor = ordered
            .iter()
            .find(|(m, _)| Some(m) != winner.map(|pair| &pair.0))
            .map(|(m, _)| *m);
        (winner, donor)
    }
}

#[derive(Debug, Clone)]
pub(super) struct Research {
    origin: Rules,
    salt: [u8; 8],
    history: Vec<[u8; 3]>,
    frontier: Option<[u8; 4]>,
    method: Genes,
    generator: Generator,
    donor: Genes,
    memory: Memory,
    rejected: Vec<Genes>,
    digest: [u8; 32],
}

impl Research {
    pub(super) fn frontier(&self) -> Option<[u8; 4]> {
        self.frontier
    }

    fn grammar(&self) -> Grammar {
        match self.history.first().map_or(0, |event| event[0]) {
            flags if flags & 32 != 0 => Grammar::Portfolio,
            flags if flags & 16 != 0 => Grammar::Horizon,
            flags if flags & 4 != 0 => Grammar::Construct,
            _ => Grammar::Prune,
        }
    }

    pub(super) fn constructive(&self) -> bool {
        self.grammar().constructive()
    }

    // Challenge after selection. Neither arm can read or change the
    // research history, and the scores do not participate in selection.
    pub(super) fn transfer(
        &self,
        source: &[u8],
        challenge: u64,
        policy: Rules,
        output: &mut String,
    ) -> Option<()> {
        let salt = challenge.to_be_bytes();
        let mut tasks = problems(&salt, 0, 2, TRANSFER, policy, self.grammar())?;
        let baseline = Score::measure(&mut tasks, &FOUNDER, &[0; 4])?;
        let current = Score::measure(&mut tasks, &self.method, &self.memory)?;
        let mut h = Sha256::new();
        h.update(b"Kagiroi/transfer/1/");
        h.update(Sha256::digest(source));
        h.update(salt);
        h.update(policy);
        baseline.record(&FOUNDER, &mut h);
        current.record(&self.method, &mut h);
        writeln!(
            output,
            "KGLU1 {TRANSFER} {} {} {} {} {:x}",
            baseline.saved,
            baseline.solved,
            current.saved,
            current.solved,
            h.finalize()
        )
        .ok()
    }

    pub(super) fn new(rows: &[u8], origin: Rules, salt: [u8; 8]) -> Self {
        Self {
            origin,
            salt,
            history: Vec::new(),
            frontier: None,
            method: FOUNDER,
            generator: generator(&FOUNDER),
            donor: DONOR,
            memory: [0; 4],
            rejected: Vec::new(),
            digest: hash(&[b"Kagiroi/research/1/", &origin, &salt, rows]),
        }
    }

    fn children(&self, epoch: u8, memory: Memory, rejected: &[Genes]) -> Vec<Genes> {
        self.breed(epoch, memory, rejected, self.method, self.generator)
    }

    fn breed(
        &self,
        epoch: u8,
        memory: Memory,
        rejected: &[Genes],
        template: Genes,
        policy: Generator,
    ) -> Vec<Genes> {
        let mut pool = Vec::new();
        let [a, b, c, d] = memory.map(i64::from);
        let rotation = expr(
            policy[0],
            [
                a,
                b,
                c,
                d,
                i64::from(epoch),
                a.max(b).max(c).max(d),
                a + b + c + d,
                1,
            ],
        );
        for index in 0..12u8 {
            let mut child = template;
            let mut mate = self.donor;
            if index >= 8 {
                let raw = hash(&[b"Kagiroi/explore/1/", &[epoch, index], &template, &memory]);
                mate.copy_from_slice(&raw[..8]);
            }
            for i in 0..8 {
                let offset = i as u8 + index;
                let features = [
                    i as u8,
                    index,
                    epoch,
                    template[i],
                    mate[i],
                    memory[i % 4],
                    offset,
                    1,
                ]
                .map(i64::from);
                if (expr(policy[1], features) + i64::from(offset)).rem_euclid(5) < 2 {
                    child[i] = mate[i];
                }
            }
            let locus = (rotation + i64::from(epoch + index)).rem_euclid(8) as usize;
            let raw = hash(&[b"Kagiroi/splice/1/", &[epoch, index], &child, &memory]);
            let rule = expr(policy[2], core::array::from_fn(|i| i64::from(raw[i])));
            let part = [7u8, 56, 192, 255][rule.rem_euclid(4) as usize];
            child[locus] ^= match raw[8] & part {
                0 => part & part.wrapping_neg(),
                mask => mask,
            };
            if child != template && !pool.contains(&child) && !rejected.contains(&child) {
                pool.push(child);
            }
        }
        pool
    }

    fn taught(&self, epoch: u8, failures: Memory) -> Memory {
        let [a, b, c, d] = failures;
        core::array::from_fn(|i| {
            let features = [failures[i], a, b, c, d, self.memory[i], epoch, i as u8].map(i64::from);
            let scale = 2 + expr(self.method[6], features).rem_euclid(4) as u8;
            failures[i].saturating_add(self.memory[i] / scale)
        })
    }

    // The memory expression is not executed by a forward construction
    // during a contest. Preserve the original identity for older histories.
    fn duplicate(&self, m: Genes, pool: impl Iterator<Item = Genes>) -> bool {
        let forward = self.grammar().portfolio() && m[4] >= 0xc0;
        core::iter::once(self.method)
            .chain(self.rejected.iter().copied())
            .chain(pool)
            .any(|v| {
                if forward {
                    v[..6] == m[..6] && v[7] == m[7]
                } else {
                    v == m
                }
            })
    }

    fn invite(&self, epoch: u8, advice: [u8; 2], pool: &mut Vec<Genes>) {
        // Only the two priority expressions cross the VM boundary. Derive
        // both instruction policies here again. Neither is a selection.
        let first = self.method[7];
        let second = self
            .children(epoch, self.memory, &[])
            .into_iter()
            .map(|m| m[7])
            .find(|&p| p != first)
            .unwrap_or(first ^ 0x40);
        for (priority, instruction) in advice.into_iter().zip([first, second]) {
            let mut m = self.method;
            m[5] = priority;
            m[7] = instruction;
            if !self.duplicate(m, pool.iter().copied()) {
                pool.push(m);
            }
        }
    }

    fn challenger(&self, epoch: u8, carry: Memory) -> Generator {
        // Apply the generator to itself. Choose one edit before observing
        // any of the children it would produce.
        let mut template = self.method;
        [template[0], template[2], template[3]] = self.generator;
        let mut distinct = Vec::new();
        for child in self.breed(epoch, carry, &[], template, self.generator) {
            let proposal = generator(&child);
            if proposal != self.generator && !distinct.contains(&proposal) {
                distinct.push(proposal);
            }
        }
        if distinct.is_empty() {
            self.generator
        } else {
            distinct[usize::from(epoch - 1) % distinct.len()]
        }
    }

    // Each generator has a private training table. Neither the parent,
    // competing generator nor a holdout can contribute unissued trials.
    fn contest(
        &self,
        epoch: u8,
        carry: Memory,
        tasks: &mut [Problem],
        policy: Generator,
        cached: &[(Genes, Score)],
    ) -> Option<Vec<(Genes, Score)>> {
        let mut scores = Vec::with_capacity(12);
        if !self.grammar().portfolio() || !portfolio::enabled(policy) {
            for m in self.breed(epoch, carry, &self.rejected, self.method, policy) {
                if self.duplicate(m, scores.iter().map(|&(v, _)| v)) {
                    continue;
                }
                let score = match cached.iter().find(|(previous, _)| *previous == m) {
                    Some((_, score)) => score.clone(),
                    None => Score::measure(tasks, &m, &carry)?,
                };
                scores.push((m, score));
            }
            return Some(scores);
        }
        let mut coverage = Coverage::default();
        for combine in [false, true] {
            let pool = if combine {
                coverage.derive(epoch, self.method, carry, policy)
            } else {
                portfolio::design(
                    epoch,
                    self.method,
                    self.donor,
                    carry,
                    &self.rejected,
                    policy,
                )
            };
            for m in pool {
                if self.duplicate(m, scores.iter().map(|&(v, _)| v)) {
                    continue;
                }
                if scores.len() >= 12 {
                    return None;
                }
                let evidence = if combine { None } else { Some(&mut coverage) };
                let score = Score::examine(tasks, &m, &carry, evidence)?;
                scores.push((m, score));
            }
        }
        Some(scores)
    }

    fn evaluate_generator(
        &self,
        epoch: u8,
        policy: Rules,
        study: &Training,
        tasks: &mut [Problem],
        incumbent: &[(Genes, Score)],
    ) -> Option<(Generator, [u8; 32])> {
        let proposal = self.challenger(epoch, study.carry);
        let alternative = self.contest(epoch, study.carry, tasks, proposal, incumbent)?;
        let mut h = Sha256::new();
        h.update(b"Kagiroi/generator/1/");
        h.update(self.generator);
        h.update(proposal);
        h.update([incumbent.len() as u8, alternative.len() as u8]);
        for (m, score) in incumbent {
            score.record(m, &mut h);
        }
        for (m, score) in &alternative {
            score.record(m, &mut h);
        }
        let mut selected = self.generator;
        let (a, _) = study.shortlist(incumbent);
        let (b, _) = study.shortlist(&alternative);
        // Compare both frozen champions on a separate gate. No AI offers
        // in these pools. Only the generator can be admitted from here.
        if let Some((rival, score)) = b
            && a.is_none_or(|(_, old)| score.improves(old))
        {
            let mut held = problems(&self.salt, epoch, 3, AUDIT, policy, self.grammar())?;
            let parent = Score::measure(&mut held, &self.method, &self.memory)?;
            parent.record(&self.method, &mut h);
            let old = if let Some((champion, _)) = a {
                let result = Score::measure(&mut held, champion, &study.carry)?;
                result.record(champion, &mut h);
                result
            } else {
                parent.record(&self.method, &mut h);
                parent.clone()
            };
            let next = Score::measure(&mut held, rival, &study.carry)?;
            next.record(rival, &mut h);
            if next.improves(&old) && next.improves(&parent) {
                selected = proposal;
            }
        }
        h.update(selected);
        Some((selected, h.finalize().into()))
    }

    fn advance(&mut self, epoch: u8, advice: Option<[u8; 2]>, policy: Rules) -> Option<[u8; 32]> {
        let mut tasks = problems(&self.salt, epoch, 0, TRAIN, policy, self.grammar())?;
        let parent = Score::measure(&mut tasks, &self.method, &self.memory)?;
        let carry = self.taught(epoch, parent.failures);
        let control = Score::measure(&mut tasks, &self.method, &carry)?;
        let study = Training {
            parent,
            control,
            carry,
        };
        let mut measured = self.contest(epoch, carry, &mut tasks, self.generator, &[])?;
        let mut pool: Vec<_> = measured.iter().map(|(m, _)| *m).collect();
        let inherited = pool.len();
        if let Some(pair) = advice {
            self.invite(epoch, pair, &mut pool);
        }
        for &m in &pool[inherited..] {
            let score = Score::measure(&mut tasks, &m, &carry)?;
            measured.push((m, score));
        }
        let (next_generator, fingerprint) =
            self.evaluate_generator(epoch, policy, &study, &mut tasks, &measured[..inherited])?;
        drop(tasks);
        self.generator = next_generator;
        let mut h = Sha256::new();
        h.update(b"Kagiroi/method-report/1/");
        h.update(policy);
        h.update(fingerprint);
        study.parent.record(&self.method, &mut h);
        for (m, score) in &measured {
            score.record(m, &mut h);
        }
        study.control.record(&self.method, &mut h);
        let (finalist, donor) = study.shortlist(&measured);
        self.donor = donor.unwrap_or(self.donor);
        // Generate the holdout only after freezing one finalist. No
        // retries, rescoring or succession of runners-up on this set.
        if let Some(&(child, _)) = finalist {
            let mut audit = problems(&self.salt, epoch, 1, AUDIT, policy, self.grammar())?;
            let baseline = Score::measure(&mut audit, &self.method, &self.memory)?;
            let result = Score::measure(&mut audit, &child, &carry)?;
            baseline.record(&self.method, &mut h);
            result.record(&child, &mut h);
            if result.improves(&baseline) {
                self.method = child;
                self.memory = carry;
            }
        }
        for m in pool {
            if m != self.method && m != self.donor && !self.rejected.contains(&m) {
                self.rejected.push(m);
            }
        }
        self.rejected
            .drain(..self.rejected.len().saturating_sub(QUARANTINE));
        h.update(self.method);
        h.update(self.memory);
        h.update(self.donor);
        for m in &self.rejected {
            h.update(m);
        }
        Some(h.finalize().into())
    }

    // Bit 0 extends the actual recovery equations. Bit 1 carries two
    // optional priority proposals. Bits 2..6 choose the grammar once
    // at the founding event. No token changes the trial budget.
    pub(super) fn step(
        &mut self,
        rows: &[u8],
        current: Circuit,
        event: [u8; 3],
    ) -> Option<Circuit> {
        let [flags, a, b] = event;
        if self.history.len() >= MAX_EVENTS
            || (self.history.len() >= EPOCHS && flags != 1)
            || !(matches!(flags, 0..=2)
                || self.history.is_empty()
                    && matches!(flags, 4 | 6 | 12 | 14 | 28 | 30 | 60 | 62 | 124 | 126))
            || (flags & 2 == 0 && [a, b] != [0, 0])
            || (flags & 1 != 0 && self.history.is_empty())
        {
            return None;
        }
        // Solve the final four erasure equations from the verified parent.
        // Every subsequent event must consume exactly its own prefix.
        if flags & 64 != 0 {
            if rows.len() != 28 {
                return None;
            }
            self.frontier = Some(super::frontier::plan(&current.distances(rows))?);
        }
        if let Some(plan) = self.frontier {
            let steps =
                self.history.iter().filter(|t| t[0] & 1 != 0).count() + usize::from(flags & 1 != 0);
            if rows.get(28..)? != plan.get(..steps)? {
                return None;
            }
        }
        let previous = current.policy()?;
        let base = if flags & 1 != 0 {
            Circuit::scheduled(rows, previous)?
        } else {
            current
        };
        // A frozen method is still executable on additional equations.
        // It receives no further opportunities to change itself.
        self.history.push(event);
        let report = if self.history.len() <= EPOCHS {
            self.advance(
                self.history.len() as u8,
                (flags & 2 != 0).then_some([a, b]),
                previous,
            )?
        } else {
            hash(&[
                b"Kagiroi/frozen/1/",
                &self.method,
                &self.memory,
                &self.generator,
            ])
        };
        let graph = base.graph(rows)?;
        let trials = if let Some(d) = self.grammar().projection(&graph, &self.method) {
            (0..TRIALS)
                .map(|i| graph.projected_trial(&self.method, d, i, self.grammar().portfolio()))
                .collect::<Option<Vec<_>>>()?
        } else {
            graph.trials(&self.method, &self.memory, self.constructive())?
        };
        // The installation compiler can schedule the existing proposals
        // exactly. Neither training nor either audit receives more trials.
        let best = base.select(rows, previous, trials, self.history[0][0] & 8 != 0)?;
        self.digest = hash(&[&self.digest, &event, rows, &report, &code_hash(best.code())]);
        Some(best)
    }

    pub(super) fn replay(rows: &[u8], source: &str) -> Option<(Circuit, Self)> {
        // Parse only the inputs to replay. Program::open also compares the
        // entire canonical re-emission including the selected method, graph,
        // register file, failure memory, hash chain and object bytes.
        let line = source.lines().find_map(|s| s.strip_prefix("// method "))?;
        let mut fields = line.split(' ');
        let origin: Rules = decode(fields.next()?)?.try_into().ok()?;
        let salt = decode(fields.next()?)?.try_into().ok()?;
        let raw = fields.next()?;
        if raw.is_empty() || raw.len() > 6 * MAX_EVENTS || raw.len() % 6 != 0 {
            return None;
        }
        let history = decode(raw)?;
        let extra = history.chunks_exact(3).filter(|e| e[0] & 1 != 0).count();
        let mut end = rows.len().checked_sub(extra)?;
        let initial = rows.get(..end)?;
        let mut research = Self::new(initial, origin, salt);
        let mut circuit = Circuit::scheduled(initial, origin)?;
        for event in history.chunks_exact(3) {
            end += usize::from(event[0] & 1);
            circuit = research.step(rows.get(..end)?, circuit, event.try_into().ok()?)?;
        }
        Some((circuit, research))
    }

    pub(super) fn write(&self, output: &mut String) -> Option<()> {
        writeln!(
            output,
            "// method {} {} {} {} {} {}\n// inventor {}",
            hex(&self.origin),
            hex(&self.salt),
            hex(self.history.as_flattened()),
            hex(&self.method),
            hex(&self.memory),
            hex(&self.digest),
            hex(&self.generator)
        )
        .ok()
    }
}

fn decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn veto_cannot_be_bypassed_by_changing_only_the_memory_instruction_in_a_forward_search() {
        let mut research = Research::new(&[], [8, 1, 2], [0; 8]);
        research.method = decode("2291480af2947e6e").unwrap().try_into().unwrap();
        research.generator = [0x2c, 0x31, 0x68];
        let refused = decode("2291480af2447f6e").unwrap().try_into().unwrap();
        let same: Genes = decode("2291480af2447e6e").unwrap().try_into().unwrap();
        research.rejected.push(refused);
        for (flag, expected) in [(28, true), (60, false)] {
            research.history = alloc::vec![[flag, 0, 0]];
            let mut pool = Vec::new();
            research.invite(10, [0x44, 0x0c], &mut pool);
            assert_eq!(pool.contains(&same), expected);
        }
    }

    #[test]
    fn the_fourth_gate_would_cost_an_extra_slot_and_cannot_count_as_a_solution() {
        let mut tasks = problems(&[0; 8], 12, 1, 17, [1, 2, 6], Grammar::Prune).unwrap();
        let task = &mut tasks[16];
        assert_eq!((task.cost, task.limit), (24, (16, 323)));
        let trials = task.graph.trials(&FOUNDER, &[0; 4], false).unwrap();
        assert_eq!(trials.iter().map(|t| t.code.len()).min(), Some(20));
        let score = Score::measure(&mut tasks[16..], &FOUNDER, &[0; 4]).unwrap();
        assert_eq!((score.saved, score.solved), (3, 0));
    }

    #[test]
    fn extensions_keep_the_confirmed_method_after_the_epoch_limit() {
        let mut rows = decode("ff1d2b470305090180f0305080ee964a20fc9a3442ede326589d750e").unwrap();
        let mut research = Research::new(&rows, [1, 2, 6], [0; 8]);
        let mut code = Circuit::scheduled(&rows, [1, 2, 6]).unwrap();
        let mut promotions = Vec::new();
        for epoch in 1..=EPOCHS {
            let (old, rules) = (research.method, research.generator);
            code = research.step(&rows, code, [0; 3]).unwrap();
            if rules != research.generator {
                assert_eq!(old, research.method);
                promotions.push((epoch, hex(&research.generator)));
            }
        }
        assert_eq!(
            promotions,
            [(7, String::from("2e31f5")), (9, String::from("2831f5"))]
        );
        let original = research.method;
        assert!(research.step(&rows, code.clone(), [0; 3]).is_none());
        assert!(research.step(&rows, code.clone(), [2, 42, 11]).is_none());
        rows.push(0xa1);
        let _ = research.step(&rows, code, [1, 0, 0]).unwrap();
        assert_eq!(
            hex(&research.digest),
            "cda16515cd8a7ddc08eabbc8ed60d9dc0fac54a293f685eb738ba33fd2b3b31b"
        );
        assert_eq!(research.generator, [0x28, 0x31, 0xf5]);
        assert_eq!(research.method, original);
    }

    #[test]
    fn advice_cannot_extend_the_equations_in_the_same_turn() {
        let rows = [255, 29, 43, 71, 3, 5, 9, 1];
        let mut research = Research::new(&rows, [0; 3], [0; 8]);
        let code = Circuit::scheduled(&rows, [0; 3]).unwrap();
        let prior = research.step(&rows, code, [0; 3]).unwrap();
        assert!(research.step(&rows, prior, [3, 18, 255]).is_none());
    }
}
