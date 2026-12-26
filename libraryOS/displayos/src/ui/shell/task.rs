//! Read-only Task detail from the workbench's existing HostView snapshot.
use super::layout::{ShellLayoutV1, ShellRect};
use super::mac::ShellMacLaneV1;
use super::paint::{self, Surface};
use super::pointer::ShellHitV1;
use super::snapshot::ShellSnapshotV1;
use super::widgets;
use alloc::format;
use alloc::string::{String, ToString};
use libos_common::host_view::{
    HostViewRowV1, HostViewTaskStateV1 as State, HostViewVerificationV1 as Verification,
};

#[cfg(not(target_arch = "wasm32"))]
pub(super) mod retained;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskTab {
    #[default]
    Summary,
    Progress,
    Verify,
    Diff,
    Logs,
    Evidence,
    Request,
    Resident,
}
const TABS: [(TaskTab, &str); 8] = [
    (TaskTab::Summary, "概要"),
    (TaskTab::Progress, "経過"),
    (TaskTab::Verify, "検証"),
    (TaskTab::Diff, "差分"),
    (TaskTab::Logs, "ログ"),
    (TaskTab::Evidence, "証跡"),
    (TaskTab::Request, "依頼内容"),
    (TaskTab::Resident, "外部AI"),
];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskList {
    #[default]
    All,
    Review,
    Active,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskDrawer {
    #[default]
    Closed,
    Navigation,
    Details,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskAction {
    Tab(TaskTab),
    List(TaskList),
    Drawer(TaskDrawer),
    Back,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskPage {
    pub tab: TaskTab,
    pub list: TaskList,
    pub drawer: TaskDrawer,
    pub origin_window: Option<u16>,
}
impl TaskPage {
    pub const NEW: Self = Self {
        tab: TaskTab::Summary,
        list: TaskList::All,
        drawer: TaskDrawer::Closed,
        origin_window: None,
    };
    pub fn select(&mut self, action: TaskAction) {
        match action {
            TaskAction::Tab(tab) => {
                self.tab = tab;
                self.drawer = TaskDrawer::Closed;
            }
            TaskAction::List(list) => {
                self.list = list;
                self.tab = TaskTab::Summary;
                self.drawer = TaskDrawer::Closed;
            }
            TaskAction::Drawer(drawer) => self.drawer = drawer,
            TaskAction::Back => self.drawer = TaskDrawer::Closed,
        }
    }
    pub fn next_tab(&mut self, forward: bool) {
        let i = TABS
            .iter()
            .position(|(tab, _)| *tab == self.tab)
            .unwrap_or(0);
        self.select(TaskAction::Tab(
            TABS[(i + if forward { 1 } else { TABS.len() - 1 }) % TABS.len()].0,
        ));
    }
    fn row<'a>(&self, snap: &'a ShellSnapshotV1) -> Option<&'a HostViewRowV1> {
        if !snap.mac.shown || snap.mac.hidden {
            return None;
        }
        snap.mac.facts.rows().iter().find(|row| match self.list {
            TaskList::All => true,
            TaskList::Review => row.task_state == State::AwaitingApproval,
            TaskList::Active => matches!(
                row.task_state,
                State::Admitted
                    | State::Planning
                    | State::Ready
                    | State::Executing
                    | State::Applying
            ),
        })
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> ShellRect {
    ShellRect {
        x,
        y,
        w: w.max(0),
        h: h.max(0),
    }
}
struct Places {
    main: ShellRect,
    nav: Option<ShellRect>,
    details: Option<ShellRect>,
    drawer: bool,
    compact: bool,
}
fn places(layout: &ShellLayoutV1, page: TaskPage) -> Places {
    let area = layout.main;
    let compact = area.w <= 820;
    let detail_drawer = area.w <= 1180;
    let drawer = (compact && page.drawer == TaskDrawer::Navigation)
        || (detail_drawer && page.drawer == TaskDrawer::Details);
    let pad = if compact { 8 } else { 16 };
    let nav_w = if compact { 0 } else { 252 };
    let side_w = if detail_drawer { 0 } else { 344 };
    let full = rect(
        area.x + pad,
        area.y + pad,
        area.w - pad * 2,
        area.h - pad * 2,
    );
    let main = rect(full.x + nav_w, full.y, full.w - nav_w - side_w, full.h);
    Places {
        main,
        compact,
        drawer,
        nav: if drawer && page.drawer == TaskDrawer::Navigation {
            Some(full)
        } else if nav_w > 0 && !drawer {
            Some(rect(full.x, full.y, nav_w - 12, full.h))
        } else {
            None
        },
        details: if drawer && page.drawer == TaskDrawer::Details {
            Some(full)
        } else if side_w > 0 && !drawer {
            Some(rect(main.right() + 12, main.y, side_w - 12, full.h))
        } else {
            None
        },
    }
}
fn controls(p: &Places, snap: &ShellSnapshotV1, mut add: impl FnMut(ShellRect, TaskAction, &str)) {
    let page = snap.ui.task;
    if let Some(r) = p.nav {
        for (i, (list, label)) in [
            (TaskList::All, "Task"),
            (TaskList::Review, "判断待ち"),
            (TaskList::Active, "進行中のTask"),
        ]
        .into_iter()
        .enumerate()
        {
            add(
                rect(r.x + 4, r.y + 44 + i as i32 * 38, r.w - 8, 34),
                TaskAction::List(list),
                label,
            );
        }
    }
    if p.drawer {
        let r = p.nav.or(p.details).unwrap();
        add(
            rect(r.right() - 80, r.y + 2, 76, 36),
            TaskAction::Drawer(TaskDrawer::Closed),
            "閉じる",
        );
        if page.drawer == TaskDrawer::Details && page.row(snap).is_some() {
            add(
                rect(r.x + 6, r.y + 152, r.w - 12, 38),
                TaskAction::Tab(TaskTab::Diff),
                "差分を確認",
            );
        }
        return;
    }
    let r = p.main;
    add(rect(r.x, r.y, 100, 34), TaskAction::Back, "端末へ戻る");
    if p.compact {
        add(
            rect(r.x + 104, r.y, 64, 34),
            TaskAction::Drawer(TaskDrawer::Navigation),
            "ナビ",
        );
    }
    if p.details.is_none() {
        add(
            rect(r.right() - 72, r.y, 72, 34),
            TaskAction::Drawer(TaskDrawer::Details),
            "詳細",
        );
    }
    if page.row(snap).is_none() {
        return;
    }
    if page
        .row(snap)
        .is_some_and(|row| row.task_state == State::AwaitingApproval)
    {
        add(
            rect(r.right() - 118, r.y + 124, 118, 34),
            TaskAction::Tab(TaskTab::Diff),
            "差分を確認",
        );
    }
    let cols = if r.w < 600 { 4 } else { 8 };
    for (i, (tab, label)) in TABS.into_iter().enumerate() {
        let i = i as i32;
        add(
            rect(
                r.x + (i % cols) * r.w / cols,
                r.y + 170 + (i / cols) * 36,
                r.w / cols - 2,
                34,
            ),
            TaskAction::Tab(tab),
            label,
        );
    }
    if let Some(side) = p.details {
        add(
            rect(side.x + 6, side.y + 152, side.w - 12, 38),
            TaskAction::Tab(TaskTab::Diff),
            "差分を確認",
        );
    }
}
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let p = places(layout, snap.ui.task);
    let mut hit = None;
    controls(&p, snap, |r, a, _| {
        if r.contains(x, y) {
            hit = Some(ShellHitV1::Task(a));
        }
    });
    hit
}
fn line(surface: &mut Surface<'_>, r: ShellRect, text: &str, size: u16, strong: bool) {
    let th = surface.th;
    paint::text(
        surface,
        r.x + 6,
        r.y + 4,
        th.text(size, if strong { th.ink } else { th.ink_soft }),
        text,
        (r.w - 12).max(0),
    );
}
fn wrapped(surface: &mut Surface<'_>, r: ShellRect, text: &str, size: u16) {
    let style = surface.th.text(size, surface.th.ink);
    let mut buf = String::new();
    let mut y = r.y;
    for ch in text.chars() {
        buf.push(ch);
        if ch == '\n' || paint::measure(&buf, style) > r.w - 12 {
            buf.pop();
            line(surface, rect(r.x, y, r.w, 24), &buf, size, true);
            y += i32::from(size) + 9;
            if y + 20 > r.bottom() {
                return;
            }
            buf.clear();
            if ch != '\n' {
                buf.push(ch);
            }
        }
    }
    line(surface, rect(r.x, y, r.w, 24), &buf, size, true);
}
fn state(s: State) -> &'static str {
    match s {
        State::Submitted => "受付済み",
        State::Admitted => "受付済み",
        State::Planning => "計画中",
        State::Ready => "準備完了",
        State::Executing => "実行中",
        State::AwaitingApproval => "レビュー待ち",
        State::Applying => "ブランチへ反映中",
        State::Completed => "完了",
        State::Cancelled => "停止済み",
        State::RolledBack => "復帰済み",
        State::Failed => "失敗",
        State::Quarantined => "結果不明",
    }
}
fn verify(row: &HostViewRowV1) -> String {
    let word = match row.verification {
        Verification::PassedCurrent => "現在の版は合格",
        Verification::FailedCurrent => "現在の版は不合格",
        Verification::PassedEarlier => "以前の版のみ合格",
        Verification::Running => "検証中",
        Verification::EvaluatorChanged => "検証入力の変更により不合格",
        Verification::CancelledGenerationEnd | Verification::Cancelled => "検証を中止",
        Verification::Unknown => "検証結果は不明",
        Verification::None => "検証結果は未記録",
    };
    row.verification_revision
        .map_or_else(|| word.to_string(), |rev| format!("{word}（版 {rev}）"))
}
pub(super) fn draw(surface: &mut Surface<'_>, layout: &ShellLayoutV1, snap: &ShellSnapshotV1) {
    let page = snap.ui.task;
    let p = places(layout, page);
    let row = page.row(snap);
    if let Some(r) = p.nav {
        widgets::card(surface, r);
        line(surface, r, "プロジェクト  Kagiroi", 15, true);
    }
    if let Some(r) = p.details {
        widgets::card(surface, r);
        line(surface, r, "差分と成立範囲", 16, true);
        let msg = row.map_or_else(
            || "対象のTaskは未取得です".into(),
            |row| {
                format!(
                    "候補の版 {}\n{}\n{}",
                    row.revision,
                    row.changed_files.map_or_else(
                        || "変更ファイル数は未記録".into(),
                        |n| format!("変更 {n} ファイル")
                    ),
                    verify(row)
                )
            },
        );
        wrapped(surface, rect(r.x + 4, r.y + 46, r.w - 8, 100), &msg, 14);
    }
    if !p.drawer {
        let r = p.main;
        let scope = if snap.mac.lane == ShellMacLaneV1::Live {
            "Mac側のTask"
        } else if row.is_some() {
            "Mac側のTask ・ 最後に受信した記録"
        } else {
            "Mac側のTask ・ 接続待ち"
        };
        line(surface, rect(r.x, r.y + 42, r.w, 26), scope, 13, false);
        if let Some(row) = row {
            wrapped(
                surface,
                rect(r.x, r.y + 71, r.w, 60),
                row.intent.as_str(),
                18,
            );
            line(
                surface,
                rect(r.x, r.y + 132, r.w, 32),
                state(row.task_state),
                16,
                true,
            );
            let y = r.y + if r.w < 600 { 250 } else { 214 };
            let detail = rect(r.x, y, r.w, (r.bottom() - y).max(1));
            widgets::card(surface, detail);
            let body = match page.tab {
                TaskTab::Summary => format!(
                    "{}\n{}\n担当  {}",
                    state(row.task_state),
                    verify(row),
                    row.name.as_str()
                ),
                TaskTab::Progress => format!("記録 {}\n{}", row.sequence, state(row.task_state)),
                TaskTab::Verify => verify(row),
                TaskTab::Diff => format!(
                    "候補の版 {}\n差分全文は作業サーバーのTask詳細で確認できます。",
                    row.revision
                ),
                TaskTab::Logs => "この接続ではログ本文を取得していません。".to_string(),
                TaskTab::Evidence => format!(
                    "Macの作業サーバー\n記録 {} ・ 候補の版 {}\nこのゲストへの適用記録は未取得です。",
                    row.sequence, row.revision
                ),
                TaskTab::Request => row.intent.as_str().to_string(),
                TaskTab::Resident => format!(
                    "担当  {}\n{}",
                    row.name.as_str(),
                    super::mac::provider_label(row.provider)
                ),
            };
            wrapped(
                surface,
                rect(detail.x + 6, detail.y + 9, detail.w - 12, detail.h - 14),
                &body,
                15,
            );
        } else {
            wrapped(
                surface,
                rect(r.x, r.y + 80, r.w, 100),
                "表示できるTaskがありません。",
                17,
            );
        }
    }
    controls(&p, snap, |r, a, label| {
        let chosen = matches!(a,TaskAction::Tab(t) if t==page.tab)
            || matches!(a,TaskAction::List(l) if l==page.list);
        let th = surface.th;
        paint::fill_round_rect(surface, r, 6, th.line, if chosen { 45 } else { 12 });
        line(surface, rect(r.x, r.y + 4, r.w, r.h), label, 14, chosen);
    });
}
