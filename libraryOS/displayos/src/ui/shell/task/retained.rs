//! Covering the read-only Task view for a trip into Dawn's city. Register
//! the actual selection operations once. The HostView facts, terminal
//! identity, client seats and authority to act do not enter the machine.
//! On return the renderer consults the current facts, just as before.
//!
//! Fault model: byte loss or damage in the three indexed heap rows while
//! this process, the compiled feature and the compositor's ticket survive.
//! The rank fits in seven bits today. This in-memory redundant copy costs
//! more space than a plain page; it does not survive a DisplayOS restart.

use super::{TABS, TaskAction, TaskDrawer, TaskList, TaskPage};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use orchestratoros::client::synthesis::{Archive, Reachable, Seal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read,
    Select(TaskAction),
    Cycle(bool),
}

const EXTRA: [Action; 10] = [
    Action::Read,
    Action::Select(TaskAction::List(TaskList::All)),
    Action::Select(TaskAction::List(TaskList::Review)),
    Action::Select(TaskAction::List(TaskList::Active)),
    Action::Select(TaskAction::Drawer(TaskDrawer::Closed)),
    Action::Select(TaskAction::Drawer(TaskDrawer::Navigation)),
    Action::Select(TaskAction::Drawer(TaskDrawer::Details)),
    Action::Select(TaskAction::Back),
    Action::Cycle(false),
    Action::Cycle(true),
];

fn actions() -> [Action; TABS.len() + EXTRA.len()] {
    core::array::from_fn(|i| {
        if i < TABS.len() {
            Action::Select(TaskAction::Tab(TABS[i].0))
        } else {
            EXTRA[i - TABS.len()]
        }
    })
}

// Local selection only. Leaving Task, changing focus or following a link
// remains exclusively the shell's decision.
fn edit(mut page: TaskPage, action: Action) -> (TaskPage, TaskPage) {
    match action {
        Action::Read => {}
        Action::Select(a) => page.select(a),
        Action::Cycle(forward) => page.next_tab(forward),
    }
    (page, page)
}

fn symbol(page: TaskPage) -> u64 {
    page.tab as u64 | (page.list as u64) << 8 | (page.drawer as u64) << 16
}

type Model = Reachable<TaskPage, Action>;
static MODEL: spin::Once<Model> = spin::Once::new();
static NEXT: AtomicU64 = AtomicU64::new(1);

fn model() -> Option<&'static Model> {
    // Covering the desktop calls this before taking WINS. A failed first
    // allocation leaves the slot empty and can be retried on a later trip.
    MODEL
        .try_call_once(|| Model::compile(&[TaskPage::NEW], &actions(), 512 * 1024, edit, symbol))
        .ok()
}

fn context(origin: Option<u16>) -> [u8; 32] {
    let mut id = [0u8; 32];
    let name = b"dawn.task.selection.v1";
    id[..name.len()].copy_from_slice(name);
    if let Some(window) = origin {
        id[29] = 1;
        id[30..].copy_from_slice(&window.to_le_bytes());
    }
    id
}

struct Ticket {
    generation: u64,
    origin: Option<u16>,
    seal: Seal,
}

enum Hold {
    Direct(TaskPage),
    Protected(Ticket, Vec<Option<Vec<u8>>>),
}

pub(in super::super) struct Retained(Hold);

impl Retained {
    pub(in super::super) fn capture(page: TaskPage) -> Self {
        // Until the new representation is complete the original page
        // remains available, including after a failed registration.
        Self(Self::prepare(page, model()).unwrap_or(Hold::Direct(page)))
    }

    fn prepare(page: TaskPage, model: Option<&Model>) -> Option<Hold> {
        let model = model?;
        let origin = page.origin_window;
        let local = TaskPage {
            origin_window: None,
            ..page
        };
        let run = model.start(local).ok()?;
        if model.representative(&run).ok()? != local {
            return None;
        }
        let generation = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        let Archive { seal, shards } = run.archive(context(origin), generation, 1, 2).ok()?;
        let ticket = Ticket {
            generation,
            origin,
            seal,
        };
        Some(Hold::Protected(ticket, shards))
    }

    fn resume(self) -> Option<TaskPage> {
        let (ticket, rows) = match self.0 {
            Hold::Direct(page) => return Some(page),
            Hold::Protected(ticket, rows) => (ticket, rows),
        };
        let model = MODEL.get()?;
        let run = model
            .program()
            .recover(
                context(ticket.origin),
                ticket.generation,
                &ticket.seal,
                &rows,
            )
            .ok()?;
        let mut page = model.representative(&run).ok()?;
        page.origin_window = ticket.origin;
        Some(page)
    }

    pub(in super::super) fn restore(self) -> TaskPage {
        // Never open a guessed tab or focus a window from unverified rows.
        self.resume().unwrap_or(TaskPage::NEW)
    }
}

#[cfg(test)]
mod tests;
