//! The work area as panes: a small binary tree whose leaves show the
//! terminal or a window, side by side or one above the other.
//!
//! The tree is plain data kept in pre-order, so it is `Copy` and compares
//! by value like the rest of the pointer state. Everything here is a pure
//! function of the tree and the rectangle it is laid out in.

use super::layout::ShellRect;

/// Most panes the work area is split into.
pub const SHELL_MAX_PANES: usize = 4;
const NODES: usize = SHELL_MAX_PANES * 2 - 1;
/// The share a pane can be given, in thousandths of its split.
const SHARE_MIN: u16 = 200;
const SHARE_MAX: u16 = 800;

/// A side of the work area, or of a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSplitSideV1 {
    Left,
    Right,
    Top,
    Bottom,
}

impl ShellSplitSideV1 {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|side| side.name() == name)
    }

    /// True for a side that makes the two parts lie one above the other.
    const fn stacks(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    /// True for a side the new part takes first (left or above).
    const fn leads(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// What a pane shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPaneV1 {
    /// The terminal.
    Terminal,
    /// The window with this id, as a tile of the pane.
    Window(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Node {
    Leaf(ShellPaneV1),
    /// Two parts: the first takes `permille` of the room, left of the
    /// second or, when `stacked`, above it.
    Split {
        stacked: bool,
        permille: u16,
    },
}

/// One pane as a layout places it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPanePlaceV1 {
    pub shows: ShellPaneV1,
    pub rect: ShellRect,
}

/// The gap between two parts of a split, where the boundary is moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDividerV1 {
    /// Which split of the tree this is.
    pub split: u8,
    /// The gap itself.
    pub rect: ShellRect,
    /// The room the two parts share.
    pub room: ShellRect,
    /// The parts lie one above the other.
    pub stacked: bool,
}

/// The panes of the work area. Always at least two: one pane alone is no
/// split, and is written as no `ShellPanesV1` at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPanesV1 {
    nodes: [Option<Node>; NODES],
}

impl ShellPanesV1 {
    /// Two panes: `new` on `side`, `old` in the rest, half each.
    pub const fn pair(old: ShellPaneV1, new: ShellPaneV1, side: ShellSplitSideV1) -> Self {
        let (first, second) = if side.leads() { (new, old) } else { (old, new) };
        let mut nodes = [None; NODES];
        nodes[0] = Some(Node::Split {
            stacked: side.stacks(),
            permille: 500,
        });
        nodes[1] = Some(Node::Leaf(first));
        nodes[2] = Some(Node::Leaf(second));
        Self { nodes }
    }

    fn len(&self) -> usize {
        self.nodes.iter().flatten().count()
    }

    /// The index after the subtree that starts at `at`.
    fn end(&self, at: usize) -> usize {
        match self.nodes.get(at).copied().flatten() {
            Some(Node::Split { .. }) => self.end(self.end(at + 1)),
            Some(Node::Leaf(_)) => at + 1,
            None => at,
        }
    }

    /// What the panes show, in the order they are laid out.
    pub fn leaves(&self) -> [Option<ShellPaneV1>; SHELL_MAX_PANES] {
        let mut out = [None; SHELL_MAX_PANES];
        let shown = self.nodes.iter().flatten().filter_map(|node| match node {
            Node::Leaf(shows) => Some(*shows),
            Node::Split { .. } => None,
        });
        for (slot, shows) in out.iter_mut().zip(shown) {
            *slot = Some(shows);
        }
        out
    }

    pub fn count(&self) -> usize {
        self.leaves().iter().flatten().count()
    }

    /// The pane that shows `shows`, by its place in `leaves`.
    pub fn pane_of(&self, shows: ShellPaneV1) -> Option<usize> {
        self.leaves().iter().position(|leaf| *leaf == Some(shows))
    }

    pub fn has(&self, shows: ShellPaneV1) -> bool {
        self.pane_of(shows).is_some()
    }

    /// The node that is the `pane`-th leaf.
    fn leaf_at(&self, pane: usize) -> Option<usize> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(node, Some(Node::Leaf(_))))
            .nth(pane)
            .map(|(at, _)| at)
    }

    /// These panes with pane `pane` split in two: `new` on `side`, what it
    /// showed in the rest. `None` when there is no such pane or no room for
    /// another one.
    pub fn split(&self, pane: usize, side: ShellSplitSideV1, new: ShellPaneV1) -> Option<Self> {
        let at = self.leaf_at(pane)?;
        let Some(Node::Leaf(old)) = self.nodes[at] else {
            return None;
        };
        if self.count() >= SHELL_MAX_PANES || self.len() + 2 > NODES {
            return None;
        }
        let (first, second) = if side.leads() { (new, old) } else { (old, new) };
        let mut nodes = [None; NODES];
        nodes[..at].copy_from_slice(&self.nodes[..at]);
        nodes[at] = Some(Node::Split {
            stacked: side.stacks(),
            permille: 500,
        });
        nodes[at + 1] = Some(Node::Leaf(first));
        nodes[at + 2] = Some(Node::Leaf(second));
        nodes[at + 3..].copy_from_slice(&self.nodes[at + 1..NODES - 2]);
        Some(Self { nodes })
    }

    /// These panes without pane `pane`: its neighbor takes the room. `None`
    /// when that leaves a single pane, which is no split.
    pub fn without(&self, pane: usize) -> Option<Self> {
        let at = self.leaf_at(pane)?;
        // The split it is a part of: the nearest one before it that
        // reaches past it.
        let parent = (0..at)
            .rev()
            .find(|p| matches!(self.nodes[*p], Some(Node::Split { .. })) && self.end(*p) > at)?;
        let (first, second, end) = (parent + 1, self.end(parent + 1), self.end(parent));
        let (keep_from, keep_to) = if at < second {
            (second, end)
        } else {
            (first, second)
        };
        let mut nodes = [None; NODES];
        let mut n = 0;
        let kept = self.nodes[..parent]
            .iter()
            .chain(&self.nodes[keep_from..keep_to])
            .chain(&self.nodes[end..]);
        for node in kept.flatten() {
            nodes[n] = Some(*node);
            n += 1;
        }
        let out = Self { nodes };
        (out.count() >= 2).then_some(out)
    }

    /// These panes with pane `pane` showing `shows`. A pane that showed it
    /// before takes what `pane` showed: the two trade places.
    pub fn showing(&self, pane: usize, shows: ShellPaneV1) -> Option<Self> {
        let at = self.leaf_at(pane)?;
        let Some(Node::Leaf(old)) = self.nodes[at] else {
            return None;
        };
        let mut out = *self;
        if let Some(other) = self.pane_of(shows).and_then(|p| self.leaf_at(p)) {
            out.nodes[other] = Some(Node::Leaf(old));
        }
        out.nodes[at] = Some(Node::Leaf(shows));
        Some(out)
    }

    /// These panes with `shows` moved into a new pane on `side` of pane
    /// `pane`, wherever it was before. `None` when that changes nothing or
    /// there is no room.
    pub fn moved(&self, pane: usize, side: ShellSplitSideV1, shows: ShellPaneV1) -> Option<Self> {
        let target = self.leaves()[pane]?;
        if target == shows {
            return None;
        }
        match self.pane_of(shows) {
            None => self.split(pane, side, shows),
            Some(from) => match self.without(from) {
                // It was one of two: the pair is laid out anew.
                None => Some(Self::pair(target, shows, side)),
                Some(rest) => rest.split(rest.pane_of(target)?, side, shows),
            },
        }
    }

    /// These panes with split `split` giving its first part `permille` of
    /// the room.
    pub fn with_share(&self, split: u8, permille: u16) -> Option<Self> {
        let at = self.split_at(split)?;
        let Some(Node::Split { stacked, .. }) = self.nodes[at] else {
            return None;
        };
        let mut out = *self;
        out.nodes[at] = Some(Node::Split {
            stacked,
            permille: permille.clamp(SHARE_MIN, SHARE_MAX),
        });
        Some(out)
    }

    /// These panes with the boundary that the pane showing `shows` lies
    /// beside moved by `by` thousandths: the nearest split around the pane
    /// whose parts lie one above the other (`stacked`) or side by side.
    /// `None` when there is no such split or it is at its limit.
    pub fn with_share_moved(&self, shows: ShellPaneV1, stacked: bool, by: i16) -> Option<Self> {
        let leaf = self.leaf_at(self.pane_of(shows)?)?;
        let at = (0..leaf).rev().find(|at| {
            matches!(self.nodes[*at], Some(Node::Split { stacked: s, .. }) if s == stacked)
                && self.end(*at) > leaf
        })?;
        let Some(Node::Split { permille, .. }) = self.nodes[at] else {
            return None;
        };
        let next = permille
            .saturating_add_signed(by)
            .clamp(SHARE_MIN, SHARE_MAX);
        let mut out = *self;
        out.nodes[at] = Some(Node::Split {
            stacked,
            permille: next,
        });
        (out != *self).then_some(out)
    }

    /// These panes with every window's id replaced by what `to` gives for
    /// it; the pane of one it gives nothing for goes. `None` when that
    /// leaves no split.
    pub fn renamed(&self, to: impl Fn(u16) -> Option<u16>) -> Option<Self> {
        let mut out = *self;
        while let Some(at) = out
            .leaves()
            .iter()
            .position(|leaf| matches!(leaf, Some(ShellPaneV1::Window(id)) if to(*id).is_none()))
        {
            out = out.without(at)?;
        }
        for node in out.nodes.iter_mut().flatten() {
            if let Node::Leaf(ShellPaneV1::Window(id)) = node
                && let Some(new) = to(*id)
            {
                *node = Node::Leaf(ShellPaneV1::Window(new));
            }
        }
        Some(out)
    }

    /// Writes the panes from the outside in: each split as `columns` or
    /// `rows` with its share, each pane by `leaf`.
    pub fn write<W: core::fmt::Write>(
        &self,
        out: &mut W,
        leaf: impl Fn(&mut W, ShellPaneV1) -> core::fmt::Result,
    ) -> core::fmt::Result {
        for node in self.nodes.iter().flatten() {
            match node {
                Node::Leaf(shows) => leaf(out, *shows)?,
                Node::Split { stacked, permille } => {
                    let name = if *stacked { "rows" } else { "columns" };
                    write!(out, " {name} {permille}")?;
                }
            }
        }
        Ok(())
    }

    /// Reads what `write` wrote, each pane by `leaf`. `None` when the words
    /// are not a whole split of at most the panes there can be.
    pub fn read<'a>(
        words: &mut impl Iterator<Item = &'a str>,
        leaf: &impl Fn(&str) -> Option<ShellPaneV1>,
    ) -> Option<Self> {
        let mut nodes = [None; NODES];
        // How many parts are still to come.
        let mut open = 1usize;
        let mut at = 0;
        while open > 0 {
            let word = words.next()?;
            let node = match word {
                "columns" | "rows" => {
                    let permille = words
                        .next()?
                        .parse()
                        .ok()
                        .filter(|share| (SHARE_MIN..=SHARE_MAX).contains(share))?;
                    open += 1;
                    Node::Split {
                        stacked: word == "rows",
                        permille,
                    }
                }
                name => {
                    open -= 1;
                    Node::Leaf(leaf(name)?)
                }
            };
            *nodes.get_mut(at)? = Some(node);
            at += 1;
        }
        let out = Self { nodes };
        (words.next().is_none() && out.count() >= 2).then_some(out)
    }

    fn split_at(&self, split: u8) -> Option<usize> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| matches!(node, Some(Node::Split { .. })))
            .nth(split as usize)
            .map(|(at, _)| at)
    }

    /// Lays the panes out in `area` with `gap` between the parts of a
    /// split. Panes come in the order of `leaves`, dividers in the order of
    /// their splits.
    pub fn places(
        &self,
        area: ShellRect,
        gap: i32,
    ) -> (
        [Option<ShellPanePlaceV1>; SHELL_MAX_PANES],
        [Option<ShellDividerV1>; SHELL_MAX_PANES - 1],
    ) {
        let mut panes = [None; SHELL_MAX_PANES];
        let mut dividers = [None; SHELL_MAX_PANES - 1];
        let (mut p, mut d) = (0, 0);
        self.place(0, area, gap, &mut panes, &mut p, &mut dividers, &mut d);
        (panes, dividers)
    }

    #[allow(clippy::too_many_arguments)]
    fn place(
        &self,
        at: usize,
        room: ShellRect,
        gap: i32,
        panes: &mut [Option<ShellPanePlaceV1>; SHELL_MAX_PANES],
        p: &mut usize,
        dividers: &mut [Option<ShellDividerV1>; SHELL_MAX_PANES - 1],
        d: &mut usize,
    ) -> usize {
        match self.nodes.get(at).copied().flatten() {
            None => at,
            Some(Node::Leaf(shows)) => {
                if *p < panes.len() {
                    panes[*p] = Some(ShellPanePlaceV1 { shows, rect: room });
                    *p += 1;
                }
                at + 1
            }
            Some(Node::Split { stacked, permille }) => {
                let split = *d as u8;
                let slot = *d;
                *d += 1;
                let share = |total: i32| {
                    (total - gap).max(0) * permille.clamp(SHARE_MIN, SHARE_MAX) as i32 / 1000
                };
                let (first, between, second) = if stacked {
                    let h = share(room.h);
                    (
                        ShellRect { h, ..room },
                        ShellRect {
                            y: room.y + h,
                            h: gap,
                            ..room
                        },
                        ShellRect {
                            y: room.y + h + gap,
                            h: room.h - h - gap,
                            ..room
                        },
                    )
                } else {
                    let w = share(room.w);
                    (
                        ShellRect { w, ..room },
                        ShellRect {
                            x: room.x + w,
                            w: gap,
                            ..room
                        },
                        ShellRect {
                            x: room.x + w + gap,
                            w: room.w - w - gap,
                            ..room
                        },
                    )
                };
                if slot < dividers.len() {
                    dividers[slot] = Some(ShellDividerV1 {
                        split,
                        rect: between,
                        room,
                        stacked,
                    });
                }
                let next = self.place(at + 1, first, gap, panes, p, dividers, d);
                self.place(next, second, gap, panes, p, dividers, d)
            }
        }
    }
}

impl ShellDividerV1 {
    /// The share the first part gets when the boundary is carried to
    /// (`x`, `y`), in thousandths.
    pub fn share_at(&self, x: i32, y: i32) -> u16 {
        let (from, room, at) = if self.stacked {
            (self.room.y, self.room.h, y)
        } else {
            (self.room.x, self.room.w, x)
        };
        let room = (room - self.rect.w.min(self.rect.h)).max(1);
        (((at - from) as i64 * 1000 / room as i64).clamp(SHARE_MIN as i64, SHARE_MAX as i64)) as u16
    }
}
