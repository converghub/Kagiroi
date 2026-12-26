//! Upgrade only if the old rank retains everything the new language
//! can distinguish. Separately check backwards compatibility of the old
//! events. Both checks cover every declared start, including aliases.
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub enum Conflict {
    Check(Error),
    /// These old aliases have different futures in the new language.
    Forgotten {
        first: usize,
        second: usize,
        word: Vec<usize>,
    },
    /// This old input word changes its observations after translation.
    Changed {
        start: usize,
        word: Vec<usize>,
    },
}

impl From<Error> for Conflict {
    fn from(error: Error) -> Self {
        Self::Check(error)
    }
}

pub struct Migration<'old, 'new> {
    source: &'old Program,
    target: &'new Program,
    rebase: Vec<usize>,
}

impl<'new> Migration<'_, 'new> {
    /// Prepare the replacement before retiring anything. The source is
    /// still usable if this fails, or if the caller declines to publish.
    pub fn apply(&self, from: &Run<'_>) -> Result<Run<'new>> {
        if !core::ptr::eq(self.source, from.program) {
            return Err(Error::Foreign);
        }
        self.target.restore(self.rebase[from.rank()])
    }
}

impl Program {
    /// 'translate[s]' is the specification's new raw state for old
    /// raw state s. 'include[a]' is the corresponding new event id.
    /// Outputs must live in the same stable observation alphabet.
    pub fn migration<'old, 'new>(
        &'old self,
        new: &'new Self,
        translate: &[usize],
        include: &[usize],
        budget: usize,
    ) -> core::result::Result<Migration<'old, 'new>, Conflict> {
        let mut fuel = Fuel(budget);
        if translate.len() != self.starts()
            || include.len() != self.events()
            || include.len() > new.events()
        {
            return Err(Error::Invalid.into());
        }
        fuel.spend(self.starts(), 1)?;
        fuel.spend(new.events(), 1)?;
        let mut used = fill(new.events(), false)?;
        for &a in include {
            if a >= used.len() || core::mem::replace(&mut used[a], true) {
                return Err(Error::Invalid.into());
            }
        }
        let mut rebase = fill(self.states(), usize::MAX)?;
        let mut first = fill(self.states(), usize::MAX)?;
        let right = &new.global.table;
        for (raw, &t) in translate.iter().enumerate() {
            let s = self.global.map[raw];
            let id = new.class(t).ok_or(Error::Invalid)?;
            if rebase[s] == usize::MAX {
                rebase[s] = id;
                first[s] = raw;
            } else if rebase[s] != id {
                let (_, word) = witness(right, right, [(rebase[s], id)], |a| a, &mut fuel)?
                    .ok_or(Error::Certificate)?;
                return Err(Conflict::Forgotten {
                    first: first[s],
                    second: raw,
                    word,
                });
            }
        }
        if let Some((s, word)) = witness(
            &self.global.table,
            right,
            rebase.iter().copied().enumerate(),
            |a| include[a],
            &mut fuel,
        )? {
            return Err(Conflict::Changed {
                start: first[s],
                word,
            });
        }
        Ok(Migration {
            source: self,
            target: new,
            rebase,
        })
    }

    /// Shortest distinguishing suffix for two raw states, if any.
    pub fn distinguish(&self, a: usize, b: usize, budget: usize) -> Result<Option<Vec<usize>>> {
        let x = self.class(a).ok_or(Error::Invalid)?;
        let y = self.class(b).ok_or(Error::Invalid)?;
        if x == y {
            return Ok(None);
        }
        let t = &self.global.table;
        let (_, word) =
            witness(t, t, [(x, y)], |i| i, &mut Fuel(budget))?.ok_or(Error::Certificate)?;
        Ok(Some(word))
    }
}

#[derive(Clone, Copy)]
struct Node {
    a: usize,
    b: usize,
    parent: Option<(usize, usize)>,
}

struct Forest {
    links: Vec<usize>,
    size: Vec<usize>,
}

impl Forest {
    fn root(&mut self, mut i: usize) -> usize {
        while self.links[i] != i {
            self.links[i] = self.links[self.links[i]];
            i = self.links[i];
        }
        i
    }
    fn join(&mut self, x: usize, y: usize) -> bool {
        let (mut a, mut b) = (self.root(x), self.root(y));
        if a == b {
            return false;
        }
        if self.size[b] > self.size[a] {
            core::mem::swap(&mut a, &mut b);
        }
        self.size[a] += self.size[b];
        self.links[b] = a;
        true
    }
}

/// Breadth-first Hopcroft–Karp, with edge observations and a forest of
/// witnesses. See https://arxiv.org/abs/0907.5058 . Enqueue the original
/// pair, never the representatives: the word must be directly replayable.
/// Each enqueued pair strictly decreases the number of union-find sets.
fn witness(
    left: &Table,
    right: &Table,
    initial: impl IntoIterator<Item = (usize, usize)>,
    include: impl Fn(usize) -> usize,
    fuel: &mut Fuel,
) -> Result<Option<(usize, Vec<usize>)>> {
    // Even identical tables can interpret a permuted input differently.
    // Keep the two alphabets disjoint in the equivalence relation.
    let offset = left.states();
    let total = offset.checked_add(right.states()).ok_or(Error::Budget)?;
    fuel.spend(total, 1)?;
    let mut forest = Forest {
        links: indices(total)?,
        size: fill(total, 1)?,
    };
    let mut queue = reserve(total)?;
    for (a, b) in initial {
        if forest.join(a, b + offset) {
            queue.push(Node { a, b, parent: None });
        }
    }
    let mut index = 0;
    while index < queue.len() {
        fuel.spend(left.width, 1)?;
        let node = queue[index];
        for event in 0..left.width {
            let x = left.at(node.a, event);
            let y = right.at(node.b, include(event));
            if x.output != y.output {
                let mut word = reserve(queue.len())?;
                word.push(event);
                let mut current = node;
                while let Some((from, via)) = current.parent {
                    word.push(via);
                    current = queue[from];
                }
                word.reverse();
                return Ok(Some((current.a, word)));
            }
            if forest.join(x.next, offset + y.next) {
                queue.push(Node {
                    a: x.next,
                    b: y.next,
                    parent: Some((index, event)),
                });
            }
        }
        index += 1;
    }
    Ok(None)
}
