//! An immutable quotient, followed by exact dependence extraction.
//! See also the projection/independent-cover formulation in
//! https://doi.org/10.1007/978-3-031-90900-9_6 . Here all starts and
//! transitions are known. Each event belongs to exactly one component.
use super::*;

struct Rows<'a> {
    width: usize,
    cells: &'a [Step],
}

impl Rows<'_> {
    fn states(&self) -> usize {
        self.cells.len() / self.width
    }
    fn at(&self, s: usize, a: usize) -> Step {
        self.cells[s * self.width + a]
    }

    // Canonical names are assigned by first occurrence in the input,
    // independent of the sorting algorithm and its order on ties.
    fn quotient(&self, events: &[usize], fuel: &mut Fuel) -> Result<Factor> {
        let n = self.states();
        let mut map = fill(n, 0)?;
        let mut next = fill(n, 0)?;
        let mut order = indices(n)?;
        let mut representatives = reserve(n)?;
        let mut identifiers = fill(n, usize::MAX)?;
        let mut count = 1;
        loop {
            fuel.spend(n, events.len())?;
            let cmp = |&s: &usize, &t: &usize| {
                // Including the old block ensures a monotone refinement.
                map[s].cmp(&map[t]).then_with(|| {
                    for &a in events {
                        let x = self.at(s, a);
                        let y = self.at(t, a);
                        let order = (x.output, map[x.next]).cmp(&(y.output, map[y.next]));
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    Ordering::Equal
                })
            };
            order.sort_unstable_by(cmp);
            let mut index = 0;
            next[order[0]] = 0;
            for pair in order.windows(2) {
                index += usize::from(cmp(&pair[0], &pair[1]) != Ordering::Equal);
                next[pair[1]] = index;
            }
            identifiers[..=index].fill(usize::MAX);
            representatives.clear();
            for (s, block) in next.iter_mut().enumerate() {
                let id = &mut identifiers[*block];
                if *id == usize::MAX {
                    *id = representatives.len();
                    representatives.push(s);
                }
                *block = *id;
            }
            core::mem::swap(&mut map, &mut next);
            if count == representatives.len() || representatives.len() == n {
                break;
            }
            count = representatives.len();
        }
        let mut cells = reserve(representatives.len() * events.len())?;
        for s in representatives {
            for &a in events {
                let Step { next, output } = self.at(s, a);
                cells.push(Step {
                    next: map[next],
                    output,
                });
            }
        }
        let candidate = Factor {
            map,
            table: Table {
                width: events.len(),
                cells,
            },
        };
        self.check(events, &candidate, fuel)?;
        Ok(candidate)
    }

    /// Independently check a simulation on every original edge and a
    /// separating refinement on the proposed (usually much smaller) image.
    fn check(&self, events: &[usize], f: &Factor, fuel: &mut Fuel) -> Result<()> {
        let t = &f.table;
        if events.is_empty()
            || t.width != events.len()
            || t.cells.is_empty()
            || t.cells.len() % t.width != 0
            || t.states() > self.states()
            || f.map.len() != self.states()
            || events.iter().any(|&a| a >= self.width)
        {
            return Err(Error::Certificate);
        }
        fuel.spend(f.map.len(), t.width)?;
        let mut used = fill(t.states(), false)?;
        for (s, &id) in f.map.iter().enumerate() {
            *used.get_mut(id).ok_or(Error::Certificate)? = true;
            for (i, &a) in events.iter().enumerate() {
                let x = self.at(s, a);
                let y = t.at(id, i);
                if x.output != y.output || f.map.get(x.next) != Some(&y.next) {
                    return Err(Error::Certificate);
                }
            }
        }
        if used.contains(&false) {
            return Err(Error::Certificate);
        }
        separated(t, fuel)
    }
}

/// One column at a time. A new split has either an immediate differing
/// output or a successor pair split strictly earlier. Thus the first
/// split numbers give the descending ranks of Continuity.Refutes.
/// No quadratic state-pair matrix is required.
fn separated(t: &Table, fuel: &mut Fuel) -> Result<()> {
    let n = t.states();
    let mut color = fill(n, 0)?;
    let mut next = fill(n, 0)?;
    let mut order = indices(n)?;
    let mut classes = 1;
    while classes < n {
        let before = classes;
        for a in 0..t.width {
            fuel.spend(n, 1)?;
            let key = |&s: &usize| {
                let x = t.at(s, a);
                (color[s], x.output, color[x.next])
            };
            order.sort_unstable_by_key(key);
            next[order[0]] = 0;
            classes = 1;
            for pair in order.windows(2) {
                classes += usize::from(key(&pair[0]) != key(&pair[1]));
                next[pair[1]] = classes - 1;
            }
            core::mem::swap(&mut color, &mut next);
            if classes == n {
                return Ok(());
            }
        }
        if classes == before {
            return Err(Error::Certificate);
        }
    }
    Ok(())
}

/// The colors above make the final state comparison semantic. Comparing
/// the raw input's row numbers would turn irrelevant cache writes into
/// synchronization. Comparing the two replies alone would lose delayed
/// dependencies.
fn conflict(t: &Table, a: usize, b: usize) -> bool {
    (0..t.states()).any(|s| {
        let x = t.at(s, a);
        let y = t.at(s, b);
        let xy = t.at(x.next, b);
        let yx = t.at(y.next, a);
        x.output != yx.output || y.output != xy.output || xy.next != yx.next
    })
}

fn components(t: &Table, fuel: &mut Fuel) -> Result<Vec<usize>> {
    // A flood fill on the implicit undirected graph. Every visited
    // vertex scans the unclaimed vertices at most once.
    let mut roots = fill(t.width, usize::MAX)?;
    let mut todo = reserve(t.width)?;
    for start in 0..t.width {
        if roots[start] != usize::MAX {
            continue;
        }
        roots[start] = start;
        todo.push(start);
        while let Some(a) = todo.pop() {
            fuel.spend(t.width, 1)?;
            for (b, root) in roots.iter_mut().enumerate() {
                if *root != usize::MAX {
                    continue;
                }
                fuel.spend(t.states(), 1)?;
                if conflict(t, a, b) {
                    *root = start;
                    todo.push(b);
                }
            }
        }
    }
    Ok(roots)
}

pub(super) fn compile(width: usize, input: &[Step], fuel: &mut Fuel) -> Result<Program> {
    if width == 0 || input.is_empty() || input.len() % width != 0 {
        return Err(Error::Invalid);
    }
    let source = Rows {
        width,
        cells: input,
    };
    fuel.spend(source.states(), width)?;
    if input.iter().any(|x| x.next >= source.states()) {
        return Err(Error::Invalid);
    }
    let global = source.quotient(&indices(width)?, fuel)?;
    let minimized = Rows {
        width,
        cells: &global.table.cells,
    };
    let roots = components(&global.table, fuel)?;
    let mut route = fill(
        width,
        Route {
            part: usize::MAX,
            column: usize::MAX,
        },
    )?;
    let mut factors = reserve(roots.iter().enumerate().filter(|&(i, &s)| i == s).count())?;
    let mut events = reserve(width)?;
    for (k, &root) in roots.iter().enumerate() {
        if k != root {
            continue;
        }
        let part = factors.len();
        events.clear();
        for (a, &r) in roots.iter().enumerate() {
            if r == root {
                route[a] = Route {
                    part,
                    column: events.len(),
                };
                events.push(a);
            }
        }
        let f = minimized.quotient(&events, fuel)?;
        // Active is checked by quotient(). Check idle over the WHOLE
        // table. No code can touch another component, even indirectly.
        fuel.spend(minimized.states(), width)?;
        for (i, cell) in minimized.cells.iter().enumerate() {
            if roots[i % width] != root && f.map[cell.next] != f.map[i / width] {
                return Err(Error::Certificate);
            }
        }
        factors.push(f);
    }
    let mut order = indices(minimized.states())?;
    let key = |s: usize| factors.iter().map(move |f| f.map[s]);
    order.sort_unstable_by(|&x, &y| key(x).cmp(key(y)));
    if order.windows(2).any(|p| key(p[0]).eq(key(p[1]))) {
        return Err(Error::Certificate);
    }
    let mut h = Sha256::new();
    h.update(b"kagiroi.mealy.first.v1");
    h.update((width as u64).to_le_bytes());
    h.update((source.states() as u64).to_le_bytes());
    for x in input {
        h.update((x.next as u64).to_le_bytes());
        h.update(x.output.to_le_bytes());
    }
    Ok(Program {
        global,
        route,
        factors,
        order,
        binding: h.finalize().into(),
    })
}
