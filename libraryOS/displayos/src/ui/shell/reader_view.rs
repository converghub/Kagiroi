//! The two controls and the chart use the same snapshot. Counts are the
//! observed candidate transfers, never a latency estimate.
use super::layout::{ShellLayoutV1, ShellRect};
use super::paint::{self, Rgb, Surface};
use super::pointer::ShellHitV1;
use super::reader_model::{Action, Phase, Reason, Report};
use super::snapshot::ShellSnapshotV1;
use alloc::format;

fn rect(x: i32, y: i32, w: i32, h: i32) -> ShellRect {
    ShellRect { x, y, w, h }
}

fn content(layout: &ShellLayoutV1) -> ShellRect {
    let r = layout.main;
    let pad = if r.w >= 690 { 28 } else { 14 };
    let w = (r.w - 2 * pad).clamp(0, 1000);
    let h = (r.h - 2 * pad).clamp(0, 740);
    rect(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h)
}

fn button(r: ShellRect, i: usize) -> ShellRect {
    if r.w < 300 || r.h < 300 {
        return ShellRect::EMPTY;
    }
    let w = ((r.w - 10) / 2).min(154);
    rect(r.x + i as i32 * (w + 10), r.bottom() - 42, w, 42)
}

pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let r = content(layout);
    (0..2).find_map(|i| {
        let b = button(r, i);
        if !b.is_empty() && b.contains(x, y) {
            snap.reader.press(i).map(ShellHitV1::Reader)
        } else {
            None
        }
    })
}

fn label(s: &mut Surface<'_>, x: i32, y: i32, w: i32, px: u16, c: Rgb, t: &str) {
    let style = s.th.text(px, c);
    paint::text(
        s,
        x,
        y,
        if px >= 18 { style.semibold() } else { style },
        t,
        w.max(0),
    );
}

fn right(s: &mut Surface<'_>, x: i32, y: i32, w: i32, px: u16, c: Rgb, t: &str) {
    paint::text_right(s, x, y, s.th.text(px, c).semibold(), t, w.max(0));
}

fn title(phase: Phase) -> &'static str {
    match phase {
        Phase::Closed => "準備前",
        Phase::Checking => "照合中",
        Phase::Ready => "準備完了",
        Phase::Baseline => "従来方式を計測中",
        Phase::Trial => "新版を計測中",
        Phase::Provisional => "一時版を検出",
        Phase::Compare => "比較完了",
        Phase::ConfirmKeep => "採用の確認",
        Phase::Saving => "保存を確認中",
        Phase::Retained => "採用済み",
        Phase::ConfirmRetire => "復帰の確認",
        Phase::Restoring => "復帰を確認中",
        Phase::Restored => "原版に復帰",
        Phase::Withdrawn => "自動復帰済み",
        Phase::Stopped => "検証を停止",
    }
}

fn note(report: Report) -> &'static str {
    use Phase as P;
    match report.reason {
        Reason::NoGain if report.phase == P::Restored => {
            return "転送が減らなかったため原版に戻しました。";
        }
        Reason::Busy => return "ほかの読取りが続いています。状態を再確認できます。",
        Reason::NoSample => return "試験ファイルがないか、内容が一致しません。",
        Reason::Changed => return "版または計測の条件が変わりました。採用はできません。",
        Reason::Fault => return "StorageOS が操作を拒否しました。状態を再確認してください。",
        Reason::Unknown => return "操作の結果は不明です。自動で再送しません。",
        _ => (),
    }
    match report.phase {
        P::Closed => "端末から試験を開いてください。",
        P::Ready => "同じ試験ファイルを各方式で8回読み、内容を照合します。",
        P::Checking => "現在の版と試験用のデータを照合しています。",
        P::Baseline => "2セクタ、1セクタ、1セクタの順で読み取ります。",
        P::Trial => "残りをまとめて読む新版を試しています。",
        P::Compare => "新版を一時使用中です。採用すると次の起動にも引き継ぎます。",
        P::Provisional => "保存されていない版です。比較をやり直すには原版に戻してください。",
        P::ConfirmKeep => "新版の選択を保存し、次の起動で再検証します。",
        P::Saving => "保存の完了と、採用された版を確認しています。",
        P::Retained => "採用の記録を確認しました。次回起動時に再検証されます。",
        P::ConfirmRetire => "原版に戻し、新版の選択を解除します。",
        P::Restoring => "原版で読み直し、保存の解除を確認しています。",
        P::Restored => "原版で同じ内容を読み取り、保存の解除も確認しました。",
        P::Withdrawn => "原版が稼働中です。以前の版の保存を解除できます。",
        P::Stopped => "状態を再確認してください。",
    }
}

fn action_name(a: Action, p: Phase) -> &'static str {
    match a {
        Action::Refresh => "再確認",
        Action::Compare => "比較を開始",
        Action::Keep => "新版を採用",
        Action::Retire if p == Phase::Withdrawn => "保存を解除",
        Action::Retire => "原版に戻す",
        Action::Confirm if p == Phase::ConfirmKeep => "採用を確定",
        Action::Confirm => "復帰を確定",
        Action::Cancel => "変更しない",
    }
}

fn controls(s: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1) {
    let th = s.th;
    let data = snap.reader;
    for i in 0..2 {
        let Some(press) = data.press(i) else { continue };
        let key = ShellHitV1::Reader(press);
        let b = button(r, i);
        let chosen = snap.ui.pressed == key;
        let hot = snap.ui.hover == key;
        let highlight = if data.phase == Phase::ConfirmRetire {
            th.attention
        } else {
            th.ok
        };
        let primary = !snap.ui.edit
            && match press.action {
                Action::Confirm | Action::Keep | Action::Compare => true,
                Action::Retire => data.phase != Phase::Compare,
                Action::Refresh | Action::Cancel => false,
            };
        let alpha = if chosen {
            184
        } else if hot {
            255
        } else {
            226
        };
        if primary {
            paint::fill_round_rect(s, b, 9, highlight, alpha);
        } else {
            paint::fill_round_rect(s, b, 9, th.line, if hot { 27 } else { 9 });
            paint::stroke_round_rect(s, b, 9, th.line, if hot { 79 } else { 43 });
        }
        let text = action_name(press.action, data.phase);
        let style = th
            .text(14, if primary { th.tile } else { th.ink })
            .semibold();
        let inset = ((b.w - paint::measure(text, style)) / 2).max(4);
        paint::text(
            s,
            b.x + inset,
            th.text_top(b.y + 21, 14) + i32::from(chosen),
            style,
            text,
            b.w - 2 * inset + 1,
        );
    }
}

fn bars(s: &mut Surface<'_>, r: ShellRect, data: Report, y: i32) {
    let th = s.th;
    let scale = i32::from(
        data.transfers
            .into_iter()
            .flatten()
            .max()
            .unwrap_or_default(),
    )
    .max(24);
    let lo = if r.w > 610 { 144 } else { 88 };
    let hi = if r.w > 610 { 108 } else { 66 };
    let width = r.w - lo - hi;
    for i in 0..2 {
        let y = y + 40 * i as i32;
        let accent = if i == 0 { th.ink_soft } else { th.ok };
        let label_text = match (i, r.w > 610) {
            (0, true) => "従来  2・1・1",
            (_, true) => "新版  残りを一括",
            (0, false) => "従来方式",
            _ => "新版",
        };
        label(s, r.x, y, lo - 6, 14, th.ink, label_text);
        let n = data.transfers[i].map_or(0, i32::from);
        let measured = data.transfers[i].is_some();
        let segments = if measured { scale } else { 8 };
        let filled = if measured {
            n
        } else {
            i32::from(data.reads[i])
        };
        for k in 0..segments {
            let x = r.x + lo + width * k / segments;
            let w = width * (k + 1) / segments - width * k / segments;
            let block = rect(x, y + 4, (w - 2).max(1), 13);
            let color = if k < filled { accent } else { th.line };
            paint::fill_round_rect(
                s,
                block,
                (block.w / 2).min(3),
                color,
                if k < filled { 230 } else { 20 },
            );
        }
        let count = if measured {
            format!("{n} 回")
        } else if data.reads[i] > 0 {
            format!("{} / 8", data.reads[i])
        } else {
            format!("未計測")
        };
        right(
            s,
            r.right(),
            y,
            hi - 6,
            14,
            if measured { accent } else { th.ink_dim },
            &count,
        );
    }
}
pub(super) fn draw(s: &mut Surface<'_>, layout: &ShellLayoutV1, snap: &ShellSnapshotV1) {
    let r = content(layout);
    let th = s.th;
    let data = snap.reader;
    if r.w < 300 || r.h < 300 {
        if r.h >= 30 {
            label(
                s,
                r.x,
                r.y,
                r.w,
                13,
                th.ink,
                "比較にはもう少し広い画面が必要です。",
            );
        }
        return;
    }
    let wide = r.w >= 620;
    let roomy = r.h >= 450;
    let accent = if matches!(
        data.phase,
        Phase::Stopped | Phase::ConfirmRetire | Phase::Withdrawn
    ) {
        th.attention
    } else {
        th.ok
    };
    let name = if wide {
        "自己改善   /   ストレージ"
    } else {
        "自己改善"
    };
    label(s, r.x, r.y, r.w / 2, 13, th.ink_soft, name);
    let right_edge = r.right();
    let status = title(data.phase);
    let status_width = (paint::measure(status, th.text(13, accent).semibold()) + 31).min(r.w / 2);
    let pill = rect(right_edge - status_width, r.y - 3, status_width, 27);
    paint::fill_round_rect(s, pill, 13, accent, 20);
    paint::fill_circle(
        s,
        (pill.x + 13) as f32,
        (pill.y + 13) as f32,
        3.,
        accent,
        255,
    );
    right(
        s,
        right_edge - 10,
        r.y + 1,
        status_width - 29,
        13,
        accent,
        status,
    );
    let heading = if wide {
        "StorageOS の読み取り"
    } else {
        "StorageOS"
    };
    label(
        s,
        r.x,
        r.y + 29,
        r.w - 109,
        if roomy { 25 } else { 19 },
        th.ink,
        heading,
    );
    if let Some(g) = data.generation {
        right(
            s,
            right_edge,
            r.y + 35,
            107,
            14,
            th.ink_soft,
            &format!("世代 {g}"),
        );
    }
    let top = r.y + if roomy { 84 } else { 64 };
    paint::fill_rect(
        s,
        rect(r.x, top, r.w, 1),
        paint::mix(th.tile, th.line, 0.13),
    );
    if roomy {
        let delta = match data.transfers {
            [Some(a), Some(b)] if a > b => {
                Some((a - b, ((a - b) as u32 * 1000 + a as u32 / 2) / u32::from(a)))
            }
            _ => None,
        };
        let mut metric = if let Some((n, _)) = delta {
            format!("{n} 回削減")
        } else {
            format!("{} / 16 回", data.reads[0] + data.reads[1])
        };
        if matches!(
            data.phase,
            Phase::Retained | Phase::Withdrawn | Phase::Restored
        ) && data.transfers == [None, None]
        {
            metric = if data.phase == Phase::Retained {
                format!("新版")
            } else {
                format!("原版")
            };
        }
        label(
            s,
            r.x,
            top + 20,
            r.w / 2,
            13,
            th.ink_soft,
            if delta.is_some() {
                "転送の差"
            } else if data.transfers == [None, None]
                && matches!(
                    data.phase,
                    Phase::Retained | Phase::Withdrawn | Phase::Restored
                )
            {
                "現在の版"
            } else {
                "読取りの照合"
            },
        );
        label(
            s,
            r.x,
            top + 42,
            r.w / 2,
            28,
            if delta.is_some() { th.ok } else { th.ink },
            &metric,
        );
        if wide {
            let x = r.x + r.w * 4 / 10;
            label(s, x, top + 20, r.w / 4, 13, th.ink_soft, "試験サイズ");
            label(s, x, top + 46, r.w / 4, 20, th.ink, "2,001 B");
        }
        if let Some((_, tenth)) = delta {
            right(
                s,
                right_edge,
                top + 20,
                r.w / 3,
                13,
                th.ink_soft,
                "転送削減率",
            );
            right(
                s,
                right_edge,
                top + 42,
                r.w / 3,
                28,
                th.ok,
                &format!("{}.{:01}%", tenth / 10, tenth % 10),
            );
        } else {
            right(
                s,
                right_edge,
                top + 20,
                r.w / 3,
                13,
                th.ink_soft,
                "読取り障害",
            );
            let faults = if data.generation.is_none() {
                format!("—")
            } else {
                format!("{} 件", data.faults)
            };
            right(s, right_edge, top + 44, r.w / 3, 23, accent, &faults);
        }
        label(s, r.x, top + 99, r.w / 2, 14, th.ink, "デバイス転送回数");
        let detail = if wide && data.reads == [8, 8] && data.transfers.iter().all(Option::is_some) {
            format!("内容一致  16 / 16 回     読取り障害  {} 件", data.faults)
        } else {
            format!("各方式で 8 回読取り")
        };
        right(s, right_edge, top + 99, r.w / 2, 12, th.ink_soft, &detail);
    }
    let y = top + if roomy { 132 } else { 17 };
    bars(s, r, data, y);
    let footer = r.bottom() - 93;
    let history = y + 90;
    if footer - history >= 46 {
        let head = if wide {
            "この起動の履歴"
        } else {
            "履歴"
        };
        label(s, r.x, history, r.w / 2, 14, th.ink, head);
        right(
            s,
            right_edge,
            history,
            r.w / 2,
            12,
            th.ink_soft,
            "起動からの時間",
        );
        let rows = ((footer - history - 26) / 29).clamp(0, 4) as usize;
        for (i, item) in data.history.iter().flatten().take(rows).enumerate() {
            let row = history + 29 + i as i32 * 29;
            let c = if i == 0 { th.ink } else { th.ink_soft };
            paint::fill_circle(
                s,
                (r.x + 5) as f32,
                (row + 10) as f32,
                3.,
                if i == 0 { accent } else { th.ink_dim },
                255,
            );
            if i + 1 < rows && data.history[i + 1].is_some() {
                paint::blend_rect(s, rect(r.x + 5, row + 15, 1, 19), th.line, 52);
            }
            label(s, r.x + 20, row, r.w - 206, 13, c, title(item.phase));
            right(
                s,
                right_edge - 98,
                row,
                88,
                13,
                th.ink_soft,
                &format!("世代 {}", item.generation),
            );
            let t = item.at_ms / 1000;
            right(
                s,
                right_edge,
                row,
                85,
                13,
                c,
                &format!("{:02}:{:02}", t / 60, t % 60),
            );
        }
    }
    paint::blend_rect(s, rect(r.x, footer, r.w, 1), th.line, 38);
    label(
        s,
        r.x,
        footer + 13,
        r.w,
        13,
        if data.phase == Phase::Stopped {
            accent
        } else {
            th.ink_soft
        },
        note(data),
    );
    controls(s, r, snap);
    if wide {
        let tag = core::str::from_utf8(&data.tag).unwrap_or("");
        if data.phase != Phase::Closed {
            right(
                s,
                right_edge,
                r.bottom() - 30,
                r.w - 330,
                12,
                th.ink_dim,
                &format!("ローカル試験  ·  {tag}"),
            );
        }
    }
}
