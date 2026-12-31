//! The first guide of a desk (`ui::shell::welcome`): its pages, what is
//! chosen on them, and where it stands.

use super::shell::{
    self, Image, ShellConfigV1, ShellFontV1, ShellKeyboardV1, ShellLayoutV1, ShellLightV1,
    ShellRect, ShellThemePresetV1, ShellThemeTokenV1, ShellViewV1, ShellWelcomeAskV1 as Ask,
    ShellWelcomeCardV1, ShellWelcomeDoV1 as Do, ShellWelcomeKeyV1 as Key,
    ShellWelcomePageV1 as Page, ShellWelcomePlanV1, ShellWelcomeV1,
};
use super::shell_home_tests::{desk, on_desk};
use super::{SIZES, render};

/// 2026-12-30 21:04 in Japan.
const EVENING: u64 = 1_798_632_240;

fn first() -> ShellWelcomeV1 {
    ShellWelcomeV1::new(&ShellConfigV1::DEFAULT, true)
}

/// The guide on `page`, with nothing on its way.
fn at(page: Page, cfg: &ShellConfigV1) -> ShellWelcomeV1 {
    let mut guide = ShellWelcomeV1::new(cfg, false);
    for _ in 0..page.at() {
        assert_eq!(guide.act(Do::Next, 0, false), None);
    }
    assert_eq!(guide.page(), page);
    guide
}

fn typed(guide: &mut ShellWelcomeV1, word: &str, now_ms: u64) -> Option<Ask> {
    word.chars().fold(None, |last, ch| {
        guide.key(Key::Char(ch), now_ms, false).or(last)
    })
}

fn minutes(guide: &ShellWelcomeV1) -> i16 {
    guide.choices(ShellConfigV1::DEFAULT).utc_offset_min
}

fn card<'a>(
    guide: &'a ShellWelcomeV1,
    layout: &'a ShellLayoutV1,
    cfg: &'a ShellConfigV1,
) -> ShellWelcomeCardV1<'a> {
    ShellWelcomeCardV1 {
        guide,
        layout,
        cfg,
        wall_clock_s: EVENING,
        now_ms: 0,
        hover: None,
        pressed: false,
    }
}

#[test]
fn the_guide_goes_through_its_pages_and_back() {
    let mut guide = first();
    for page in Page::ALL {
        assert_eq!(guide.page(), page);
        let ask = guide.act(Do::Next, 0, false);
        let last = page == Page::Ready;
        assert_eq!(ask, last.then_some(Ask::Done), "{page:?}");
    }
    for page in [Page::Look, Page::Keys, Page::Place, Page::Place] {
        assert_eq!(guide.act(Do::Back, 0, false), None);
        assert_eq!(guide.page(), page, "there is nothing before the first");
    }
    // Enter goes on, and Esc ends it from everywhere.
    for page in Page::ALL {
        let mut guide = at(page, &ShellConfigV1::DEFAULT);
        assert_eq!(guide.key(Key::Esc, 0, false), Some(Ask::Skipped));
        let done = (page == Page::Ready).then_some(Ask::Done);
        assert_eq!(guide.key(Key::Enter, 0, false), done);
    }
}

#[test]
fn a_first_start_is_where_the_language_is_spoken() {
    let unset = ShellConfigV1::DEFAULT;
    assert_eq!(unset.utc_offset_min, 0);
    assert_eq!(minutes(&first()), 540);
    // Whoever opens it again, or has set the clock, sees what is set.
    assert_eq!(minutes(&ShellWelcomeV1::new(&unset, false)), 0);
    let paris = unset.with_utc_offset(60).unwrap();
    assert_eq!(minutes(&ShellWelcomeV1::new(&paris, true)), 60);
}

#[test]
fn what_is_chosen_is_what_the_desktop_gets() {
    let token = ShellThemeTokenV1::ALL[0];
    let mut own = ShellConfigV1::DEFAULT;
    let before = ShellWelcomeV1::new(&own, false);
    assert_eq!(before.choices(own), own, "nothing chosen, nothing changed");

    let mut guide = before;
    let place = |guide: &mut ShellWelcomeV1| typed(guide, "paris", 0);
    assert_eq!(place(&mut guide), Some(Ask::Chosen));
    assert_eq!(guide.act(Do::Next, 0, false), None);
    let jis = Do::Keyboard(ShellKeyboardV1::Jis);
    assert_eq!(guide.act(jis, 0, false), Some(Ask::Chosen));
    assert_eq!(guide.act(jis, 0, false), None, "it is chosen already");
    let paper = Do::Look(ShellThemePresetV1::Paper);
    assert_eq!(guide.act(paper, 0, false), Some(Ask::Chosen));
    let ember = Do::Light(ShellLightV1::Ember);
    assert_eq!(guide.act(ember, 0, false), Some(Ask::Chosen));

    // What a person set by hand about the look stays with another one.
    let hand = ShellThemePresetV1::Contrast.theme();
    assert!(token.set(&mut own.theme, token.get(&hand)));
    let next = guide.choices(own);
    assert_eq!(next.utc_offset_min, 60);
    assert_eq!(next.keyboard, ShellKeyboardV1::Jis);
    assert_eq!(next.theme.preset, ShellThemePresetV1::Paper);
    assert_eq!(next.light, ShellLightV1::Ember);
    assert_eq!(token.get(&next.theme), token.get(&own.theme));
    let same = ShellConfigV1 {
        utc_offset_min: own.utc_offset_min,
        keyboard: own.keyboard,
        light: own.light,
        theme: own.theme,
        ..next
    };
    assert_eq!(same, own, "and nothing else is touched");
}

#[test]
fn a_place_is_found_by_what_one_types() {
    for (word, place) in [
        ("tokyo", 540),
        ("osaka", 540),
        ("Seoul", 540),
        ("new y", -300),
        ("los", -480),
        ("london", 0),
        ("taiwan", 480),
        ("india", 330),
    ] {
        let mut guide = first();
        let _ = typed(&mut guide, word, 0);
        assert_eq!(minutes(&guide), place, "{word}");
    }
    let mut guide = first();
    assert_eq!(typed(&mut guide, "paris", 100), Some(Ask::Chosen));
    // What nothing is called like changes nothing; a letter less may again.
    assert_eq!(typed(&mut guide, "q", 200), None);
    assert_eq!(minutes(&guide), 60);
    assert_eq!(guide.key(Key::Backspace, 300, false), None);
    // The next word begins when nobody goes on with the last one.
    let over = guide.deadline().expect("a word is being typed");
    guide.tick(over - 1);
    assert!(guide.deadline().is_some());
    guide.tick(over);
    assert_eq!(guide.deadline(), None);
    assert_eq!(typed(&mut guide, "cairo", over), Some(Ask::Chosen));
    assert_eq!(minutes(&guide), 120);
    // A blank alone is no word.
    let mut guide = first();
    assert_eq!(typed(&mut guide, " ", 0), None);
    assert_eq!(guide.deadline(), None);
}

#[test]
fn the_arrows_choose_on_every_page() {
    let cfg = ShellConfigV1::DEFAULT;
    let mut place = first();
    assert_eq!(place.key(Key::Right, 0, false), Some(Ask::Chosen));
    assert_eq!(minutes(&place), 570);
    assert_eq!(place.key(Key::Left, 0, false), Some(Ask::Chosen));
    assert_eq!(minutes(&place), 540);
    // Around the world, in as many steps as there are places.
    let mut steps = 0;
    loop {
        let _ = place.key(Key::Right, 0, false);
        steps += 1;
        if minutes(&place) == 540 {
            break;
        }
        assert!(steps < 60);
    }
    assert!(steps > 24);

    let mut keys = at(Page::Keys, &cfg);
    let of = |guide: &ShellWelcomeV1| guide.choices(cfg).keyboard;
    assert_eq!(of(&keys), ShellKeyboardV1::Us);
    assert_eq!(keys.key(Key::Right, 0, false), None, "it is the last one");
    assert_eq!(keys.key(Key::Left, 0, false), Some(Ask::Chosen));
    assert_eq!(of(&keys), ShellKeyboardV1::Jis);

    let mut look = at(Page::Look, &cfg);
    let of = |guide: &ShellWelcomeV1| {
        let next = guide.choices(cfg);
        (next.theme.preset, next.light)
    };
    let (preset, light) = of(&look);
    let _ = look.key(Key::Right, 0, false);
    assert_ne!(of(&look).0, preset);
    assert_eq!(of(&look).1, light);
    assert_eq!(look.key(Key::Down, 0, false), None);
    let _ = look.key(Key::Right, 0, false);
    assert_ne!(of(&look).1, light);
}

#[test]
fn tab_goes_around_the_buttons_and_the_page() {
    let cfg = ShellConfigV1::DEFAULT;
    let tab = |back| Key::Tab { back };
    // Next, back, skip and the page: from the first and the last page one
    // of them is missing.
    let mut guide = at(Page::Keys, &cfg);
    let _ = guide.key(tab(false), 0, false);
    let _ = guide.key(tab(false), 0, false);
    assert_eq!(guide.key(Key::Enter, 0, false), None);
    assert_eq!(guide.page(), Page::Place, "the second one is back");
    let _ = guide.key(tab(true), 0, false);
    let skip = guide.key(Key::Char(' '), 0, false);
    assert_eq!(skip, Some(Ask::Skipped), "and the last one is skip");
    // Around: after the last button the page has the keys again.
    let mut guide = at(Page::Ready, &cfg);
    for _ in 0..3 {
        let _ = guide.key(tab(false), 0, false);
    }
    assert_eq!(guide.key(Key::Enter, 0, false), Some(Ask::Done));
}

#[test]
fn a_key_only_a_japanese_keyboard_has_tells_which_it_is() {
    let cfg = ShellConfigV1::DEFAULT;
    let of = |guide: &ShellWelcomeV1| guide.choices(cfg).keyboard;
    for name in ["かな", "英数", "変換", "無変換"] {
        let mut guide = at(Page::Keys, &cfg);
        let ask = guide.key(Key::Japanese(name), 0, false);
        assert_eq!((ask, of(&guide)), (Some(Ask::Chosen), ShellKeyboardV1::Jis));
    }
    // The key beside the 1 is on every keyboard, and only there it is named
    // so.
    let mut guide = at(Page::Keys, &cfg);
    assert_eq!(guide.key(Key::Japanese("半/全"), 0, false), None);
    assert_eq!(of(&guide), ShellKeyboardV1::Us);
    // On another page none of them chooses a keyboard.
    let mut guide = at(Page::Look, &cfg);
    assert_eq!(guide.key(Key::Japanese("かな"), 0, false), None);
    assert_eq!(of(&guide), ShellKeyboardV1::Us);
}

#[test]
fn what_was_pressed_is_lit_on_the_drawn_keyboard() {
    let layout = desk(
        1920,
        1080,
        &ShellConfigV1::DEFAULT,
        ShellViewV1::Home,
        EVENING,
    );
    let page = |guide: &ShellWelcomeV1, cfg: &ShellConfigV1| {
        let mut out = Image::new(1, 1);
        let _ = shell::shell_welcome_page(&card(guide, &layout, cfg), &mut out);
        out
    };
    for kind in ShellKeyboardV1::ALL {
        let cfg = ShellConfigV1::DEFAULT.with_keyboard(kind);
        let guide = at(Page::Keys, &cfg);
        let rest = page(&guide, &cfg);
        // Every sign that can be typed lights a key of its own keyboard.
        let shifted = match kind {
            ShellKeyboardV1::Us => "~!@#$%^&*()_+{}|:\"<>?",
            ShellKeyboardV1::Jis => "!\"#$%&'()=~|`{+*}<>?_",
        };
        let plain = match kind {
            ShellKeyboardV1::Us => "`1234567890-=[]\\;',./ ",
            ShellKeyboardV1::Jis => "1234567890-^\\@[;:],./ ",
        };
        for ch in ('a'..='z')
            .chain('A'..='Z')
            .chain(shifted.chars())
            .chain(plain.chars())
        {
            let mut guide = guide;
            assert_eq!(guide.key(Key::Char(ch), 0, false), None);
            assert_ne!(page(&guide, &cfg), rest, "{kind:?} {ch}");
        }
    }
}

#[test]
fn a_choice_glides_only_while_things_move() {
    let cfg = ShellConfigV1::DEFAULT;
    let mut guide = first();
    let _ = guide.act(Do::Step(1), 1_000, true);
    assert!(guide.draws(1_100) && !guide.draws(2_000));
    let _ = guide.act(Do::Next, 2_000, true);
    assert!(guide.steps(2_050) && !guide.steps(3_000));
    let _ = guide.act(Do::Keyboard(ShellKeyboardV1::Jis), 3_000, true);
    assert!(guide.rings(3_100) && !guide.rings(4_000));
    let _ = guide.act(Do::Keyboard(ShellKeyboardV1::Us), 4_000, false);
    assert!(!guide.rings(4_001), "without motion it is there at once");
    // The page is not drawn again for what the foot shows, nor the foot for
    // what is chosen on the page.
    let mut on = at(Page::Look, &cfg);
    let (page, foot) = (on.on_page(), on.at_foot());
    let _ = on.key(Key::Tab { back: false }, 0, false);
    assert_eq!(on.on_page(), page);
    assert_ne!(on.at_foot(), foot);
    let foot = on.at_foot();
    let _ = on.key(Key::Down, 0, false);
    let _ = on.key(Key::Right, 0, false);
    assert_ne!(on.on_page(), page);
    let mut same = on;
    let _ = same.key(Key::Tab { back: false }, 0, false);
    assert_eq!(same.at_foot(), foot);
}

#[test]
fn the_sheet_stands_under_the_time_and_beside_the_light() {
    let cfg = ShellConfigV1::DEFAULT;
    for (w, h) in SIZES
        .into_iter()
        .chain([(900, 380), (2560, 1440), (1366, 768)])
    {
        let layout = desk(w, h, &cfg, ShellViewV1::Home, EVENING);
        let r = shell::shell_welcome_place(&layout);
        let (w, h) = (w as i32, h as i32);
        assert!(r.x >= 0 && r.right() <= w, "{w}x{h}: {r:?}");
        assert!(r.y >= 40 && r.bottom() <= h, "{w}x{h}: {r:?}");
        if h >= 600 {
            assert!(r.h >= 372, "{w}x{h}: {r:?}");
            // The time and the date are above it.
            assert!(r.y > h * 23 / 100, "{w}x{h}: {r:?}");
        }
        if w >= 1280 {
            assert!(
                r.right() * 100 <= w * 68,
                "{w}x{h}: {r:?} leaves the light free"
            );
        }
        let over = shell::shell_welcome_over_dock(&layout);
        assert_eq!(over, h < 900, "{w}x{h}: {r:?}");
    }
}

/// The page and the foot of `guide` on `layout`, with where each begins.
fn plans(
    guide: &ShellWelcomeV1,
    layout: &ShellLayoutV1,
    cfg: &ShellConfigV1,
) -> [(ShellWelcomePlanV1, i32); 2] {
    let mut out = Image::new(1, 1);
    let page = shell::shell_welcome_page(&card(guide, layout, cfg), &mut out);
    let foot = shell::shell_welcome_foot(&card(guide, layout, cfg), &mut out);
    let below = page.h;
    [(page, 0), (foot, below)]
}

#[test]
fn everything_on_it_can_be_pressed_and_nothing_lies_over_another() {
    let cfg = ShellConfigV1::DEFAULT;
    for (w, h) in SIZES.into_iter().chain([(900, 380), (2560, 1440)]) {
        let layout = desk(w, h, &cfg, ShellViewV1::Home, EVENING);
        let sheet = shell::shell_welcome_place(&layout);
        for page in Page::ALL {
            let guide = at(page, &cfg);
            let [(own, _), (foot, below)] = plans(&guide, &layout, &cfg);
            assert_eq!((own.w, own.h + foot.h), (sheet.w, sheet.h));
            let mut does = Vec::new();
            for (plan, _) in [(&own, 0), (&foot, below)] {
                for (at, (one, r)) in plan.parts.iter().enumerate() {
                    assert!(
                        r.x >= 0 && r.right() <= plan.w && r.y >= 0 && r.bottom() <= plan.h,
                        "{w}x{h} {page:?} {one:?}: {r:?}"
                    );
                    let middle = (r.x + r.w / 2, r.y + r.h / 2);
                    assert_eq!(plan.at(middle.0, middle.1), Some(*one));
                    for (other, beside) in &plan.parts[at + 1..] {
                        let apart = r.right() <= beside.x
                            || beside.right() <= r.x
                            || r.bottom() <= beside.y
                            || beside.bottom() <= r.y;
                        assert!(apart, "{w}x{h} {page:?}: {one:?} {other:?}");
                    }
                    does.push(*one);
                }
            }
            let can = |one: Do| does.contains(&one);
            assert!(can(Do::Next));
            assert_eq!(can(Do::Back), page != Page::Place);
            assert_eq!(can(Do::Skip), page != Page::Ready);
            assert_eq!(own.world.is_some(), page == Page::Place);
        }
    }
}

/// Whatever the look, the face and the size of the screen are.
#[test]
fn every_sentence_on_it_is_there_to_its_end() {
    let mut cut = Vec::new();
    for quarters in [4, 8] {
        shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(quarters));
        for (w, h) in SIZES.into_iter().chain([(900, 380)]) {
            let (w, h) = (w * quarters as usize / 4, h * quarters as usize / 4);
            for preset in ShellThemePresetV1::ALL {
                for font in ShellFontV1::ALL {
                    let mut cfg = ShellConfigV1::DEFAULT.with_theme_kept(preset);
                    cfg.theme.font = font;
                    let layout = desk(w, h, &cfg, ShellViewV1::Home, EVENING);
                    for page in Page::ALL {
                        let _ = plans(&at(page, &cfg), &layout, &cfg);
                        for short in shell::shell_short_texts_for_tests() {
                            cut.push(format!("{w}x{h} {preset:?} {font:?} {page:?}: {short}"));
                        }
                    }
                }
            }
        }
    }
    shell::set_shell_scale_for_tests(None);
    assert!(cut.is_empty(), "{cut:#?}");
}

#[test]
fn a_press_on_the_map_goes_to_the_city_there() {
    let cfg = ShellConfigV1::DEFAULT;
    let layout = desk(1920, 1080, &cfg, ShellViewV1::Home, EVENING);
    let mut guide = first();
    let [(plan, _), _] = plans(&guide, &layout, &cfg);
    let map = plan.world.expect("the map");
    // As far to the east and to the north as Sydney, Berlin and Tokyo lie.
    let spot = |east: i32, north: i32| {
        let x = map.x + (east + 180) * map.w / 360;
        let y = map.y + (78 - north) * map.h / 134;
        (x, y)
    };
    for (east, north, place) in [(151, -34, 600), (13, 52, 60), (140, 36, 540)] {
        let (x, y) = spot(east, north);
        let does = plan.at(x, y).expect("a place");
        assert!(matches!(does, Do::Place(..)), "{does:?}");
        let _ = guide.act(does, 0, false);
        assert_eq!(minutes(&guide), place, "{east},{north}: {does:?}");
    }
    assert_eq!(plan.at(map.x - 1, map.y + 20), None);
}

#[test]
fn the_rings_lie_over_the_page_and_the_foot_below_it() {
    let cfg = ShellConfigV1::DEFAULT;
    let layout = desk(1280, 720, &cfg, ShellViewV1::Home, EVENING);
    let (mut page, mut foot, mut ringed) = (Image::new(1, 1), Image::new(1, 1), Image::new(1, 1));
    for own in Page::ALL {
        let guide = at(own, &cfg);
        let card = card(&guide, &layout, &cfg);
        let plan = shell::shell_welcome_page(&card, &mut page);
        shell::shell_welcome_rings(&card, &plan, &page, &mut ringed);
        let changed = page
            .px
            .iter()
            .zip(&ringed.px)
            .filter(|(a, b)| a != b)
            .count();
        let has = matches!(own, Page::Keys | Page::Look);
        assert_eq!(changed > 300, has, "{own:?}: {changed}");
        assert!(changed < page.px.len() / 40, "{own:?}: {changed}");

        // The whole of it, as the compositor gets it.
        let _ = shell::shell_welcome_foot(&card, &mut foot);
        let (mut glass, mut stage, mut out) = (None, Image::new(1, 1), Image::new(1, 1));
        let shown = [None, Some((&ringed, 0, 256))];
        let sheet =
            shell::shell_welcome_sheet(&layout, &mut glass, &mut stage, shown, &foot, &mut out);
        let (side, above) = sheet.expect("a sheet");
        let at = |x: usize, y: usize| out.px[(y + above as usize) * out.w + x + side as usize];
        assert_eq!(at(60, 120), ringed.px[120 * ringed.w + 60]);
        assert_eq!(at(400, ringed.h + 20), foot.px[20 * foot.w + 400]);
        let place: ShellRect = shell::shell_welcome_place(&layout);
        assert_eq!(out.w as i32, place.w + side * 2);
    }
}

#[test]
fn a_ring_is_as_strong_where_it_bends() {
    let _alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
    for quarters in [4, 8] {
        shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(quarters));
        let scale = quarters as i32 / 4;
        let cfg = ShellConfigV1::DEFAULT;
        let (w, h) = (1920 * scale as usize, 1080 * scale as usize);
        let layout = desk(w, h, &cfg, ShellViewV1::Home, EVENING);
        let guide = at(Page::Keys, &cfg);
        let card = card(&guide, &layout, &cfg);
        let (mut page, mut ringed) = (Image::new(1, 1), Image::new(1, 1));
        let plan = shell::shell_welcome_page(&card, &mut page);
        shell::shell_welcome_rings(&card, &plan, &page, &mut ringed);
        let us = Do::Keyboard(ShellKeyboardV1::Us);
        let (_, r) = plan.parts.iter().find(|(does, _)| *does == us).unwrap();
        let [red, green, blue] = cfg.accent();
        let live = 0xFF00_0000 | u32::from_be_bytes([0, red, green, blue]);
        // The ring is two units thick, three beside the card, whose corners
        // are eleven round: its middle is fourteen from their centers.
        let middle = 14.0 * scale as f32;
        for degrees in (0..=90).step_by(3) {
            let turn = (degrees as f32).to_radians();
            let x = ((r.x + 11) * scale) as f32 - middle * turn.cos();
            let y = ((r.y + 11) * scale) as f32 - middle * turn.sin();
            let near = |x: f32, y: f32| ringed.px[y as usize * ringed.w + x as usize];
            // The strongest of the four pixels around the point.
            let there = [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)]
                .map(|(dx, dy)| near(x + dx, y + dy));
            assert!(there.contains(&live), "{quarters} {degrees}: {there:08x?}");
        }
    }
    shell::set_shell_scale_for_tests(None);
}

/// Pictures to look at: `KAGIROI_SHELL_PREVIEW_OUT=<prefix>`.
#[test]
fn welcome_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let _alone = super::shell_system_tests::PUBLISHING.lock().unwrap();
    shell::set_shell_scale_for_tests(shell::DisplayScale::from_quarters(8));
    type Turn = fn(&mut ShellWelcomeV1);
    let shots: [(&str, Page, Option<Do>, Turn); 9] = [
        ("place", Page::Place, None, |_| {}),
        ("place_hover", Page::Place, Some(Do::Place(12, 0)), |_| {}),
        ("place_word", Page::Place, None, |guide| {
            let _ = typed(guide, "new y", 0);
        }),
        ("place_none", Page::Place, None, |guide| {
            let _ = typed(guide, "qwx", 0);
        }),
        ("keys", Page::Keys, None, |_| {}),
        (
            "keys_down",
            Page::Keys,
            Some(Do::Keyboard(ShellKeyboardV1::Us)),
            |guide| {
                let _ = guide.act(Do::Keyboard(ShellKeyboardV1::Jis), 0, false);
                let _ = guide.key(Key::Char('@'), 0, false);
            },
        ),
        (
            "look",
            Page::Look,
            Some(Do::Look(ShellThemePresetV1::Paper)),
            |_| {},
        ),
        ("look_light", Page::Look, Some(Do::Next), |guide| {
            let _ = guide.key(Key::Down, 0, false);
        }),
        ("ready", Page::Ready, None, |guide| {
            let _ = guide.key(Key::Tab { back: false }, 0, false);
        }),
    ];
    for (size, (w, h)) in [
        ("xs", (1800, 760)),
        ("s", (2560, 1440)),
        ("l", (3840, 2160)),
    ] {
        for preset in ShellThemePresetV1::ALL {
            // One look is enough to see how it stands on other screens.
            if size != "s" && preset != ShellThemePresetV1::Midnight {
                continue;
            }
            let cfg = ShellConfigV1::DEFAULT
                .with_theme_kept(preset)
                .with_utc_offset(540)
                .unwrap();
            let layout = desk(w, h, &cfg, ShellViewV1::Home, EVENING);
            let mut snap = on_desk(ShellViewV1::Home);
            snap.wall_clock_s = EVENING;
            let home = render(&layout, &snap);
            for (name, page, hover, turn) in shots {
                let mut guide = at(page, &cfg);
                turn(&mut guide);
                let card = ShellWelcomeCardV1 {
                    hover,
                    ..card(&guide, &layout, &cfg)
                };
                let mut images: [Image; 5] = std::array::from_fn(|_| Image::new(1, 1));
                let [own, ringed, foot, stage, out] = &mut images;
                let plan = shell::shell_welcome_page(&card, own);
                shell::shell_welcome_rings(&card, &plan, own, ringed);
                let _ = shell::shell_welcome_foot(&card, foot);
                let mut glass = None;
                let shown = [None, Some((&*ringed, 0, 256))];
                let (side, above) =
                    shell::shell_welcome_sheet(&layout, &mut glass, stage, shown, foot, out)
                        .unwrap();
                let place = shell::shell_welcome_place(&layout);
                let mut under = home.clone();
                let at = (place.x * 2 - side, place.y * 2 - above);
                super::shell_bar_tests::lay(&mut under, &layout, out, at);
                let mut file = format!("P6\n{} {}\n255\n", layout.w, layout.h).into_bytes();
                for px in under {
                    file.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
                }
                let look = format!("{preset:?}").to_lowercase();
                let to = format!("{prefix}_welcome_{size}_{look}_{name}.ppm");
                std::fs::write(to, file).expect("write preview");
            }
        }
    }
    shell::set_shell_scale_for_tests(None);
}
