use super::super::super::{
    ShellConfigV1, ShellUiV1, ShellViewV1,
    spatial::{self, Desktop, Navigation},
};
use super::*;
use orchestratoros::client::synthesis::{Conflict, Error};

fn pages() -> impl Iterator<Item = TaskPage> {
    TABS.into_iter().flat_map(|(tab, _)| {
        [TaskList::All, TaskList::Review, TaskList::Active]
            .into_iter()
            .flat_map(move |list| {
                [
                    TaskDrawer::Closed,
                    TaskDrawer::Navigation,
                    TaskDrawer::Details,
                ]
                .into_iter()
                .map(move |drawer| TaskPage {
                    tab,
                    list,
                    drawer,
                    origin_window: None,
                })
            })
    })
}

fn protected(page: TaskPage) -> (Ticket, Vec<Option<Vec<u8>>>) {
    let Hold::Protected(ticket, rows) = Retained::capture(page).0 else {
        panic!("the registration must succeed for every current page");
    };
    (ticket, rows)
}

#[test]
fn every_selection_and_keyboard_cycle_agrees_after_cover_and_return() {
    let m = model().unwrap();
    let p = m.program();
    assert_eq!(
        (p.starts(), p.states(), p.events(), p.bits()),
        (72, 72, 18, 7)
    );
    let mut seen = [false; 72];
    for page in pages() {
        let run = m.start(page).unwrap();
        assert!(!core::mem::replace(&mut seen[run.rank()], true));
        for event in actions() {
            let mut raw = page;
            match event {
                Action::Read => {}
                Action::Select(a) => raw.select(a),
                Action::Cycle(direction) => raw.next_tab(direction),
            }
            let mut copy = run.branch().unwrap();
            assert_eq!(m.advance(&mut copy, event), Ok(symbol(raw)));
            assert_eq!(m.representative(&copy), Ok(raw));
        }
        let prior = ShellUiV1 {
            view: ShellViewV1::Task,
            task: TaskPage {
                origin_window: Some(41),
                ..page
            },
            ..ShellUiV1::REST
        };
        let held = Desktop::retain(&prior);
        let mut city = prior;
        city.view = ShellViewV1::City;
        spatial::settle(&prior, &mut city, 5, true);
        Navigation::apply(&mut city, spatial::Action::Back);
        assert_eq!(city.view, ShellViewV1::Task);
        assert!(city.spatial.returning);
        // settle() reinitializes Task just before uncovering the desktop.
        city.task = TaskPage::NEW;
        held.restore(&mut city, &ShellConfigV1::DEFAULT, |_| false);
        assert_eq!(city.task, prior.task);
    }
    assert!(seen.into_iter().all(|b| b));
}

#[test]
fn segmented_replay_preserves_the_task_list_after_tabs_and_drawers_merge() {
    let m = model().unwrap();
    let p = m.program();
    // Read the original selection before collapsing 72 pages to three.
    // Cycling changes the tab but keeps the selected list observable.
    let segment = [
        Action::Read,
        Action::Select(TaskAction::Tab(TABS[2].0)),
        Action::Cycle(true),
        Action::Select(TaskAction::Drawer(TaskDrawer::Details)),
    ];
    let actions = segment.into_iter().cycle().take(128).collect::<Vec<_>>();
    let word: Vec<_> = actions.iter().map(|&a| m.column(a).unwrap()).collect();
    let mut plan = p.chunks(&word, &[64, 64], 16384).unwrap();
    assert!(!plan.compressed());
    plan.summaries().for_each(|job| job.run());
    for mut page in pages() {
        let mut state = m.start(page).unwrap();
        let mut work = plan.begin(&mut state, 1024).unwrap();
        work.jobs().for_each(|job| job.run());
        let outputs = work.commit().unwrap();
        assert_eq!(outputs.len(), actions.len());
        for (&a, reply) in actions.iter().zip(outputs) {
            page = edit(page, a).0;
            assert_eq!(reply, symbol(page));
        }
        assert_eq!(m.representative(&state), Ok(page));
    }
}

#[test]
fn surviving_ticket_corrects_one_unknown_byte_or_any_two_lost_rows() {
    for page in pages() {
        let page = TaskPage {
            origin_window: Some(u16::MAX),
            ..page
        };
        for i in 0..3 {
            let (ticket, mut rows) = protected(page);
            assert_eq!(rows.len(), 3);
            let byte = rows[i].as_mut().unwrap();
            assert_eq!(byte.len(), 1);
            byte[0] ^= 0xff;
            assert_eq!(Retained(Hold::Protected(ticket, rows)).resume(), Some(page));

            let (ticket, mut rows) = protected(page);
            rows[i] = None;
            rows[(i + 1) % 3] = None;
            assert_eq!(Retained(Hold::Protected(ticket, rows)).resume(), Some(page));
        }
    }
}

#[test]
fn fallback_before_archiving_and_safe_default_after_damage_are_distinct() {
    let page = TaskPage {
        tab: TABS[3].0,
        list: TaskList::Review,
        drawer: TaskDrawer::Details,
        origin_window: Some(0),
    };
    assert!(Retained::prepare(page, None).is_none());
    let direct = Retained(Retained::prepare(page, None).unwrap_or(Hold::Direct(page)));
    assert_eq!(direct.restore(), page);
    for fault in 0..5 {
        let (mut ticket, mut rows) = protected(page);
        match fault {
            0 => rows.clear(),
            1 => ticket.origin = None,
            2 => ticket.generation += 1,
            3 => rows = protected(TaskPage::NEW).1,
            _ => ticket.seal = protected(page).0.seal,
        }
        assert_eq!(
            Retained(Hold::Protected(ticket, rows)).restore(),
            TaskPage::NEW
        );
    }
    let (_, default_rows) = protected(TaskPage::NEW);
    let (_, other_origin) = protected(TaskPage {
        origin_window: Some(41),
        ..TaskPage::NEW
    });
    assert_eq!(default_rows, other_origin);
}

#[test]
fn omitting_the_read_event_forgets_the_drawer_and_blocks_the_upgrade() {
    let all = model().unwrap();
    let inputs: Vec<_> = actions()
        .into_iter()
        .filter(|a| *a != Action::Read)
        .collect();
    let old = Model::compile(&[TaskPage::NEW], &inputs, 512 * 1024, edit, symbol).unwrap();
    assert_eq!((old.program().starts(), old.program().states()), (72, 24));
    let mut prior = old.start(TaskPage::NEW).unwrap();
    let before = prior.rank();
    assert_eq!(old.advance(&mut prior, Action::Read), Err(Error::Invalid));
    assert_eq!(prior.rank(), before);
    let Err(Conflict::Forgotten {
        first,
        second,
        word,
    }) = old.migration_to(all, 512 * 1024)
    else {
        panic!("reading the drawer must distinguish old aliases");
    };
    assert_eq!(word.len(), 1);
    assert_eq!(all.alphabet()[word[0]], Action::Read);
    let x = old.discovered()[first];
    let y = old.discovered()[second];
    assert_eq!((x.tab, x.list), (y.tab, y.list));
    assert_ne!(x.drawer, y.drawer);
    let mut a = all.start(x).unwrap();
    let mut b = all.start(y).unwrap();
    assert_ne!(a.advance(word[0]), b.advance(word[0]));
}
