//! A single trusted turn owns all groups until the final message leaves.
//! Replanning is allowed only at that drained boundary. Local and mailbox payloads
//! are both metered, even if the caller provides its own forecast.
use super::{Error, Layout, Problem, Stage, propose, reserved, verify};
use alloc::vec::Vec;
use core::mem;

struct Group<S, M> {
    stages: Vec<S>,
    inbox: Option<M>,
}

/// Moving a stage between groups keeps its results only if
/// a step terminates normally and its next state and outgoing message depend
/// only on the incoming message and the value of this stage. Implementations
/// must not observe relocation (e.g. addresses), ambient time, hidden mutable
/// state or group placement. Propagate effect descriptions as values. Commit
/// irreversible effects separately, after the complete turn. Rust's FnMut
/// bound alone does not guarantee any of these conditions or unwind safety.
pub struct Pipeline<S, M> {
    stages: Vec<Stage>,
    separate: Vec<(usize, usize)>,
    layout: Layout,
    groups: Vec<Group<S, M>>,
    forecast: Vec<u64>,
    measured: Vec<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Round<M> {
    pub output: M,
    pub sends: usize,
    pub local: usize,
    /// Logical volume across actual mailbox boundaries this turn.
    pub crossing: u128,
    /// Sum of absolute edge prediction errors. With the same stages and
    /// a fixed trace this bounds the price above the hindsight optimum.
    /// On a failed resize it compares at the last accepted widths.
    pub drift: u128,
    /// Ok(true) if ownership changed. On refusal the output and counts
    /// come from the last checked grouping, whose policy is immutable.
    pub replan: Result<bool, Error>,
}

fn copy<T: Copy>(xs: &[T]) -> Result<Vec<T>, Error> {
    let mut out = reserved(xs.len())?;
    out.extend_from_slice(xs);
    Ok(out)
}

fn allocate<S, M>(layout: &Layout) -> Result<Vec<Group<S, M>>, Error> {
    let mut groups = reserved(layout.blocks.len())?;
    for b in &layout.blocks {
        groups.push(Group {
            stages: reserved(b.end - b.start)?,
            inbox: None,
        });
    }
    Ok(groups)
}

/// The checked layout covers exactly the live states. No allocation,
/// cloning, operator callback or fallible policy decision during transfer.
fn place<S, M>(groups: &mut [Group<S, M>], layout: &Layout, mut states: impl Iterator<Item = S>) {
    for (group, b) in groups.iter_mut().zip(&layout.blocks) {
        for _ in b.start..b.end {
            group
                .stages
                .push(states.next().expect("one state per stage"));
        }
    }
}

impl<S, M> Pipeline<S, M> {
    fn prepare(p: Problem<'_>, len: usize) -> Result<Self, Error> {
        if len != p.stages.len() {
            return Err(Error::Invalid);
        }
        let layout = verify(p, &propose(p)?)?;
        Ok(Self {
            groups: allocate(&layout)?,
            layout,
            stages: copy(p.stages)?,
            separate: copy(p.separate)?,
            forecast: copy(p.traffic)?,
            measured: copy(p.traffic)?,
        })
    }

    /// The caller retains all live states on any preparation failure.
    pub fn new(p: Problem<'_>, states: Vec<S>) -> Result<Self, (Error, Vec<S>)> {
        let mut this = match Self::prepare(p, states.len()) {
            Ok(this) => this,
            Err(e) => return Err((e, states)),
        };
        place(&mut this.groups, &this.layout, states.into_iter());
        Ok(this)
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Read the last accepted quote, including the prices used at the
    /// start of this turn. Later measurements can differ from this input.
    pub fn problem(&self) -> Problem<'_> {
        Problem {
            epoch: self.layout.epoch,
            stages: &self.stages,
            separate: &self.separate,
            traffic: &self.forecast,
        }
    }

    pub fn state(&self, index: usize) -> Option<&S> {
        let blocks = self.layout.blocks();
        let slot = blocks.partition_point(|b| b.end <= index);
        let b = blocks.get(slot)?;
        self.groups[slot].stages.get(index - b.start)
    }

    /// Between turns the trusted owner may edit a private state. The
    /// layout, order, policy and mailboxes remain inaccessible here.
    pub fn state_mut(&mut self, index: usize) -> Option<&mut S> {
        let blocks = self.layout.blocks();
        let slot = blocks.partition_point(|b| b.end <= index);
        let b = blocks.get(slot)?;
        self.groups[slot].stages.get_mut(index - b.start)
    }

    /// The latest complete round, or the supplied forecast before round 1.
    pub fn traffic(&self) -> &[u64] {
        &self.measured
    }

    fn resized(&self, mut width: impl FnMut(&S) -> u32) -> Result<Option<Vec<Stage>>, Error> {
        let mut changed: Option<Vec<Stage>> = None;
        let states = self.groups.iter().flat_map(|g| &g.stages);
        for (i, s) in states.enumerate() {
            let bytes = width(s);
            if bytes != self.stages[i].bytes {
                if changed.is_none() {
                    changed = Some(copy(&self.stages)?);
                }
                if let Some(next) = &mut changed {
                    next[i].bytes = bytes;
                }
            }
        }
        Ok(changed)
    }

    fn replan(
        &mut self,
        resized: Option<Vec<Stage>>,
        explicit: Option<&[u64]>,
    ) -> Result<bool, Error> {
        let forecast = explicit.unwrap_or(&self.measured);
        if self.forecast.len() != forecast.len() {
            return Err(Error::Invalid);
        }
        if resized.is_none() && self.forecast.as_slice() == forecast {
            // Reuse the same certified optimum. The epoch is independent
            // of feasibility and price. Explicit quotes count every turn.
            if explicit.is_some() {
                self.layout.epoch = self.layout.epoch.checked_add(1).ok_or(Error::Overflow)?;
            }
            return Ok(false);
        }
        let p = Problem {
            epoch: self.layout.epoch.checked_add(1).ok_or(Error::Overflow)?,
            stages: resized.as_deref().unwrap_or(&self.stages),
            separate: &self.separate,
            traffic: forecast,
        };
        let next = verify(p, &propose(p)?)?;
        // Prices can change without any stage changing ownership.
        let changed = next.blocks.iter().map(|b| b.end).ne(self
            .layout
            .blocks
            .iter()
            .map(|b| b.end));
        if changed {
            let mut groups = allocate(&next)?;
            let old = mem::take(&mut self.groups);
            place(&mut groups, &next, old.into_iter().flat_map(|g| g.stages));
            self.groups = groups;
        }
        if let Some(stages) = resized {
            self.stages = stages;
        }
        self.layout = next;
        self.forecast.copy_from_slice(forecast);
        Ok(changed)
    }

    /// Each trusted, total handler sees its state and incoming message.
    /// All observable effects travel with the output in order. The meter
    /// must be read-only, deterministic and independent of the grouping.
    /// Measuring local edges too prevents a merge from hiding future load.
    pub fn run(
        &mut self,
        input: M,
        step: impl FnMut(&mut S, M) -> M,
        volume: impl FnMut(&M) -> u64,
    ) -> Round<M> {
        let replan = self.replan(None, None);
        self.execute(replan, input, step, volume)
    }

    /// Also measure all state widths before the turn. The read-only
    /// meter can change only the price. Identities, required rights,
    /// ceilings and separations remain exactly as registered. A later
    /// plain run uses the last successfully installed widths.
    pub fn run_sized(
        &mut self,
        input: M,
        step: impl FnMut(&mut S, M) -> M,
        volume: impl FnMut(&M) -> u64,
        width: impl FnMut(&S) -> u32,
    ) -> Round<M> {
        let replan = self.resized(width).and_then(|s| self.replan(s, None));
        self.execute(replan, input, step, volume)
    }

    /// Apply a trusted caller's traffic estimator and measure current
    /// widths. Each accepted quote advances the epoch, even when the
    /// optimum or the prices repeat. An invalid quote cannot change the
    /// plan or prevent the input from reaching the last accepted route.
    /// The actual handoff sizes are available separately in traffic().
    pub fn run_forecast(
        &mut self,
        input: M,
        step: impl FnMut(&mut S, M) -> M,
        volume: impl FnMut(&M) -> u64,
        width: impl FnMut(&S) -> u32,
        forecast: &[u64],
    ) -> Round<M> {
        let replan = self
            .resized(width)
            .and_then(|s| self.replan(s, Some(forecast)));
        self.execute(replan, input, step, volume)
    }

    fn execute(
        &mut self,
        replan: Result<bool, Error>,
        input: M,
        mut step: impl FnMut(&mut S, M) -> M,
        mut volume: impl FnMut(&M) -> u64,
    ) -> Round<M> {
        let mut first = Some(input);
        let mut stage = 0;
        let mut sends = 0;
        let mut local = 0;
        let mut crossing = 0;
        let mut drift = 0;
        for slot in 0..self.groups.len() {
            let group = &mut self.groups[slot];
            let mut message = first
                .take()
                .or_else(|| group.inbox.take())
                .expect("exactly one incoming message");
            for (index, state) in group.stages.iter_mut().enumerate() {
                if index != 0 {
                    local += 1;
                }
                message = step(state, message);
                if stage < self.measured.len() {
                    let bytes = volume(&message);
                    drift += u128::from(self.forecast[stage].abs_diff(bytes));
                    self.measured[stage] = bytes;
                }
                stage += 1;
            }
            if stage == self.stages.len() {
                return Round {
                    output: message,
                    sends,
                    local,
                    crossing,
                    drift,
                    replan,
                };
            }
            self.groups[slot + 1].inbox = Some(message);
            crossing += u128::from(self.measured[stage - 1]);
            sends += 1;
        }
        unreachable!("nonempty complete layout")
    }
}
