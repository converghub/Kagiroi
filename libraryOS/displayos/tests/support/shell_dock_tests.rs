//! Host tests of client panels in the shell's column (`ShellLayoutV1::with_dock`):
//! where their cards stand and what the shell draws of them. They run the
//! production layout and renderer on plain buffers; they are not a guest
//! scanout witness, and the client's picture is not drawn here.

use super::shell::{ShellConfigV1, ShellDockRequestV1, ShellLayoutV1, ShellNameV1, ShellRect};
use super::*;

fn request(title: &str, body_h: i32, held: bool) -> ShellDockRequestV1 {
    ShellDockRequestV1 {
        title: ShellNameV1::titled(title).unwrap(),
        body_h,
        held,
    }
}

fn plain(w: usize, h: usize) -> ShellLayoutV1 {
    layout_with(w, h, &ShellConfigV1::DEFAULT, true).expect("shell must fit")
}

fn overlaps(a: ShellRect, b: ShellRect) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

fn inside(inner: ShellRect, outer: ShellRect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

#[test]
fn without_client_panels_the_layout_and_the_picture_are_unchanged() {
    for (w, h) in SIZES {
        let layout = plain(w, h);
        assert!(layout.dock.iter().all(Option::is_none));
        let docked = layout.with_dock(&[]);
        assert_eq!(docked, layout, "{w}x{h}: an empty dock changes nothing");
        let snap = sample_snapshot();
        assert!(
            render(&docked, &snap) == render(&layout, &snap),
            "{w}x{h}: an empty dock draws nothing"
        );
    }
}

#[test]
fn client_panels_stand_under_the_composition_s_panels_in_the_order_they_came() {
    for (w, h) in SIZES {
        let layout = plain(w, h);
        if layout.side.is_empty() {
            continue;
        }
        let docked =
            layout.with_dock(&[request("live-swap", 120, false), request("two", 60, true)]);
        let cards: Vec<_> = docked.dock.iter().flatten().collect();
        assert!(!cards.is_empty(), "{w}x{h}: the first card fits");
        if cards.len() < 2 {
            // The second is left out only when the column has no room for it.
            let look = &layout.theme;
            let second = i32::from(look.gap) + 36 + 60 + i32::from(look.card_pad);
            assert!(
                cards[0].rect.bottom() + second > layout.side.bottom(),
                "{w}x{h}: room for the second card"
            );
            continue;
        }
        let below = layout
            .panels
            .iter()
            .flatten()
            .map(|p| p.rect.bottom())
            .max()
            .unwrap_or(layout.side.y);
        assert!(cards[0].rect.y >= below, "{w}x{h}: under the panels");
        assert!(
            cards[1].rect.y > cards[0].rect.bottom(),
            "{w}x{h}: in order"
        );
        for card in &cards {
            assert_eq!((card.rect.x, card.rect.w), (layout.side.x, layout.side.w));
            assert!(card.rect.bottom() <= layout.side.bottom());
            assert!(!overlaps(card.rect, layout.status));
            assert!(!overlaps(card.rect, layout.main));
            for p in layout.panels.iter().flatten() {
                assert!(!overlaps(card.rect, p.rect), "{w}x{h}: a card over a panel");
            }
        }
        assert_eq!(cards[0].title.as_str(), "live-swap");
        assert!(!cards[0].held && cards[1].held);
        // The body is where the client's window goes: inside the card, under
        // its header, exactly as high as asked.
        let body = docked.dock_body(cards[0].rect);
        assert!(inside(body, cards[0].rect));
        assert_eq!(body.y, cards[0].rect.y + 36);
        assert_eq!(body.h, 120);
        assert!(body.w > 0 && body.w < cards[0].rect.w);
        // Everything else of the layout stays as it was.
        assert_eq!(
            ShellLayoutV1 {
                dock: layout.dock,
                ..docked
            },
            layout
        );
    }
}

#[test]
fn a_client_panel_that_does_not_fit_is_left_out() {
    let layout = plain(1280, 720);
    let tall = layout.side.h + 1;
    let docked = layout.with_dock(&[request("tall", tall, false), request("small", 40, false)]);
    assert!(docked.dock[0].is_none(), "too tall for the column");
    let small = docked.dock[1].expect("a later card that fits still stands");
    assert_eq!(small.title.as_str(), "small");
    let docked = layout.with_dock(&[request("none", 0, false)]);
    assert!(docked.dock.iter().all(Option::is_none), "no body, no card");
}

#[test]
fn a_held_client_panel_says_it_has_stopped_and_nothing_else_changes() {
    let layout = plain(1280, 720);
    let snap = sample_snapshot();
    let live = layout.with_dock(&[request("live-swap", 120, false)]);
    let held = layout.with_dock(&[request("live-swap", 120, true)]);
    let card = live.dock[0].expect("the card fits").rect;
    assert_eq!(
        held.dock[0].map(|d| d.rect),
        Some(card),
        "the card stays put"
    );
    let (a, b) = (render(&live, &snap), render(&held, &snap));
    let w = layout.w as usize;
    let mut changed = 0usize;
    for (i, (pa, pb)) in a.iter().zip(&b).enumerate() {
        if pa == pb {
            continue;
        }
        changed += 1;
        let (x, y) = ((i % w) as i32, (i / w) as i32);
        assert!(
            x >= card.x && x < card.right() && y >= card.y && y < card.y + 36,
            "only the card's header changes, not ({x},{y})"
        );
    }
    assert!(changed > 0, "the stopped tag is drawn");
    // The card itself is drawn: the shell without the dock differs there.
    let none = render(&layout, &snap);
    let body = live.dock_body(card);
    let head_y = card.y + 18;
    let differs = (card.x..card.right()).any(|x| {
        let i = (head_y * layout.w + x) as usize;
        none[i] != a[i]
    });
    assert!(differs, "the card's header is painted");
    assert!(body.w > 0);
}
