//! Who owns each gesture of the left button. Pure, so host tests include it
//! by path.

/// What a gesture of the left button belongs to, from its press through its
/// release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Owner {
    /// Nothing that takes the pointer lay under the press.
    #[default]
    Nobody,
    /// The shell's own parts: its bars, tabs, panels, scrollbar, palette.
    Shell,
    /// A floating window: its title bar, buttons and frame, or its client.
    Window,
    /// The terminal's grid: its edit line and its text.
    Terminal,
}

/// Presses and releases of the left button with the place each happened,
/// oldest first (`true` is a press).
pub type Edges = heapless::Deque<(i32, i32, bool), 32>;

/// The edges of one step, each given to the owner of its gesture.
#[derive(Default)]
pub struct Routed {
    pub shell: Edges,
    pub window: Edges,
    pub terminal: Edges,
    /// Edges were lost before this step: the gesture under way ended
    /// without its owner seeing how.
    pub lost: bool,
    /// The owner of the gesture still under way (the button is down), or
    /// `Nobody`.
    pub owner: Owner,
}

impl Routed {
    fn take(&mut self, owner: Owner, edge: (i32, i32, bool)) {
        let edges = match owner {
            Owner::Nobody => return,
            Owner::Shell => &mut self.shell,
            Owner::Window => &mut self.window,
            Owner::Terminal => &mut self.terminal,
        };
        // As many as the driver queues: none is dropped.
        let _ = edges.push_back(edge);
    }
}

/// Gives every edge to the owner of its gesture. A press asks `owner_at`
/// what lies at its place, and that owner gets it and every edge after it
/// through the release, wherever they happen. A release with no gesture
/// under way goes nowhere. `owner` carries the gesture under way from one
/// step to the next.
pub fn split(
    owner: &mut Owner,
    edges: impl IntoIterator<Item = (i32, i32, bool)>,
    mut owner_at: impl FnMut(i32, i32) -> Owner,
) -> Routed {
    let mut routed = Routed::default();
    for (x, y, down) in edges {
        if down {
            *owner = owner_at(x, y);
            routed.take(*owner, (x, y, true));
        } else {
            routed.take(*owner, (x, y, false));
            *owner = Owner::Nobody;
        }
    }
    routed.owner = *owner;
    routed
}

/// Parts the edges of one step where a press needs something done before it
/// can be given to its owner (`waits`): from that press on they are held for
/// the next step, and those before it are for now. A press inside a gesture
/// under way (`owner`) belongs to that gesture and waits for nothing.
pub fn until_waiting(
    owner: Owner,
    edges: Edges,
    mut waits: impl FnMut(i32, i32) -> bool,
) -> (Edges, Edges) {
    let (mut now, mut held) = (Edges::new(), Edges::new());
    let mut under_way = owner != Owner::Nobody;
    for (x, y, down) in edges {
        if held.is_empty() && (under_way || !down || !waits(x, y)) {
            under_way = down;
            let _ = now.push_back((x, y, down));
        } else {
            let _ = held.push_back((x, y, down));
        }
    }
    (now, held)
}
