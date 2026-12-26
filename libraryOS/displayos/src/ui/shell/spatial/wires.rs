//! Two observed directions of one StorageOS attachment. Sampling never
//! infers a packet from camera motion, a wakeup or a change in CPU usage.
use super::super::{
    ShellRect, ShellSnapshotV1, format,
    paint::{self, Rgb, Surface},
};
use super::hud::Hud;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tally {
    pub generation: u64,
    pub sent: u64,
    pub received: u64,
    pub completed: u64,
    pub failed: u64,
    pub not_found: u64,
    pub inflight: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Observation {
    current: Tally,
    at: u64,
    outbound: bool,
    inbound: bool,
}

impl Observation {
    pub(crate) fn read(previous: Option<Self>, at: u64, sample: Option<Tally>) -> Option<Self> {
        let current = sample?;
        if at == 0
            || current.generation == 0
            || current.sent == 0
            || current.inflight.checked_add(current.received)? != current.sent
            || current.completed.checked_add(current.failed)? != current.received
            || current.not_found > current.failed
        {
            return None;
        }
        let prior = previous.filter(|old| old.current.generation == current.generation);
        if prior.is_some_and(|old| {
            at <= old.at
                || current.sent < old.current.sent
                || current.received < old.current.received
                || current.completed < old.current.completed
                || current.failed < old.current.failed
                || current.not_found < old.current.not_found
                || current.not_found - old.current.not_found > current.failed - old.current.failed
        }) {
            return None;
        }
        // A single pulse means at least one event since the last nearby
        // sample. It does not time individual packets, nor estimate bytes.
        let prior = prior.filter(|old| at - old.at <= 2500);
        Some(Self {
            current,
            at,
            outbound: prior.is_some_and(|old| current.sent > old.current.sent),
            inbound: prior.is_some_and(|old| current.received > old.current.received),
        })
    }
    fn pulse(self, now: u64, out: bool) -> Option<f32> {
        let age = now.checked_sub(self.at)?;
        let occurred = if out { self.outbound } else { self.inbound };
        (occurred && age < 860).then(|| age as f32 / 860.)
    }
}

pub(super) fn panels(area: ShellRect) -> Option<(ShellRect, Option<ShellRect>)> {
    let w = (area.w - 24).min(464);
    let h = if area.h >= 200 { 66 } else { 43 };
    if w < 162 || area.h < 126 + h {
        return None;
    }
    let y = area.bottom() - 53 - h;
    let full = ShellRect {
        x: area.x + (area.w - w) / 2,
        y,
        w,
        h,
    };
    if h == 66 && area.w >= 760 {
        let w = ((area.w - 36) / 2).min(464);
        let x = area.x + area.w / 2 - w - 6;
        return Some((
            ShellRect { x, w, ..full },
            Some(ShellRect {
                x: x + w + 12,
                w,
                ..full
            }),
        ));
    }
    if w >= 308 && area.h >= 472 {
        return Some((
            ShellRect {
                y: y - h - 8,
                ..full
            },
            Some(full),
        ));
    }
    Some((full, None))
}

fn lane(s: &mut Surface<'_>, start: i32, end: i32, y: i32, hue: Rgb, pulse: Option<f32>) {
    let core = Hud::of(&s.th).ink;
    let (a, b, y) = (start as f32, end as f32, y as f32);
    let direction = (end - start).signum() as f32;
    paint::line(s, (a, y), (b, y), 1., hue, 135);
    for side in [-1., 1.] {
        paint::line(
            s,
            (b - 4. * direction, y + side * 2.5),
            (b, y),
            1.2,
            hue,
            212,
        );
    }
    if let Some(t) = pulse {
        let x = a + (b - a) * t;
        let strength = (4. * t * (1. - t)).clamp(0., 1.);
        let tail = x - direction * 13. * strength;
        paint::line(s, (tail, y), (x, y), 2.2, hue, (220. * strength) as u8);
        for (r, col, alpha) in [(7., hue, 63.), (3.2, hue, 216.), (1.9, core, 255.)] {
            paint::fill_circle(s, x, y, r, col, (alpha * strength) as u8);
        }
    }
}

fn summary(c: Tally, fits: impl Fn(&str) -> bool) -> format::ShellText {
    // Only format the full line when its five fields fit byte-for-byte in
    // ShellText. A partially formatted counter must never reach the panel.
    if c.sent < 10_000 {
        let all = format::text(format_args!(
            "要求 {}   応答 {}   未完 {}   失敗 {}（ファイルなし {}）",
            c.sent, c.received, c.inflight, c.failed, c.not_found
        ));
        if all.as_str().ends_with('）') && fits(all.as_str()) {
            return all;
        }
    }
    if c.failed != 0 {
        let failures = format::text(format_args!(
            "失敗 {}（ファイルなし {}）",
            c.failed, c.not_found
        ));
        if fits(failures.as_str()) {
            return failures;
        }
    }
    let both = format::text(format_args!("要求 {}    応答 {}", c.sent, c.received));
    if fits(both.as_str()) {
        return both;
    }
    let one = format::text(format_args!("累計要求 {}", c.sent));
    if fits(one.as_str()) {
        return one;
    }
    format::plain("計測中")
}

pub(super) fn draw(s: &mut Surface<'_>, r: ShellRect, snap: &ShellSnapshotV1) {
    let hud = Hud::of(&s.th);
    hud.plate(s, r, hud.line);
    let x = r.x + 14;
    let y = r.y + 9;
    let right = r.right() - 100;
    let observed = snap.channel;
    for (name, x, hue) in [("DisplayOS", x, hud.live), ("StorageOS", right, hud.warm)] {
        paint::text(s, x, y, s.th.text(14, hue).semibold(), name, 90);
    }
    if let Some(sample) = observed {
        for out in [true, false] {
            let (a, b) = (x + 90, right - 11);
            let (start, end, hue, dy) = if out {
                (a, b, hud.live, 5)
            } else {
                (b, a, hud.warm, 14)
            };
            lane(s, start, end, y + dy, hue, sample.pulse(snap.anim_ms, out));
        }
    }
    let words = s.th.text(
        12,
        if observed.is_some() {
            hud.ink
        } else {
            hud.soft
        },
    );
    let mut title = format::plain("ストレージ通信の計測待ち");
    if let Some(Observation { current: c, .. }) = observed {
        title = summary(c, |label| paint::measure(label, words) <= r.w - 28);
    }
    paint::text(s, x, y + 29, words, title.as_str(), r.w - 28);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(
        prior: Option<Observation>,
        t: u64,
        total: u64,
        done: u64,
        waiting: u64,
    ) -> Option<Observation> {
        Observation::read(
            prior,
            t,
            Some(Tally {
                generation: 7,
                sent: total,
                received: done,
                completed: done,
                failed: 0,
                not_found: 0,
                inflight: waiting,
            }),
        )
    }
    #[test]
    fn pulses_require_real_directional_steps_and_expire() {
        let a = read(None, 1000, 1, 1, 0);
        let sent = read(a, 2000, 2, 1, 1).unwrap();
        let back = read(Some(sent), 3000, 2, 2, 0).unwrap();
        for outbound in [false, true] {
            assert!(a.unwrap().pulse(1200, outbound).is_none());
            assert_eq!(sent.pulse(2430, outbound), outbound.then_some(0.5));
            assert_eq!(back.pulse(3430, outbound), (!outbound).then_some(0.5));
            for now in [0, 2999, 3860, u64::MAX] {
                assert_eq!(back.pulse(now, outbound), None);
            }
            let unchanged = read(Some(back), 4100, 2, 2, 0).unwrap();
            assert_eq!(unchanged.pulse(4200, outbound), None);
        }
    }
    #[test]
    fn no_delta_across_a_gap_new_owner_or_reversal() {
        let a = read(None, 5, 1, 1, 0);
        let b = read(a, 1005, 3, 3, 0).unwrap();
        assert!(b.inbound && b.outbound);
        let other = Tally {
            generation: 8,
            sent: 4,
            received: 4,
            completed: 3,
            failed: 1,
            not_found: 0,
            inflight: 0,
        };
        assert!(Observation::read(Some(b), 2005, None).is_none());
        for fresh in [
            read(None, 2005, 4, 4, 0),
            read(Some(b), 4000, 5, 5, 0),
            Observation::read(Some(b), 2005, Some(other)),
        ] {
            let c = fresh.unwrap();
            assert!(!c.inbound && !c.outbound);
        }
        assert!(read(Some(b), 1005, 4, 4, 0).is_none());
        assert!(read(Some(b), 1200, 2, 2, 0).is_none());
        assert!(read(Some(b), 1200, 4, 3, 2).is_none());
        assert!(read(None, 5, u64::MAX, u64::MAX, 1).is_none());
    }
    #[test]
    fn missing_files_are_a_monotone_subset_of_unsuccessful_replies() {
        let first = Tally {
            generation: 31,
            sent: 7,
            received: 6,
            inflight: 1,
            completed: 2,
            failed: 4,
            not_found: 3,
        };
        let a = Observation::read(None, 700, Some(first)).unwrap();
        for misses in [2, 4, 5] {
            assert!(
                Observation::read(
                    Some(a),
                    720,
                    Some(Tally {
                        not_found: misses,
                        ..first
                    })
                )
                .is_none()
            );
        }
        assert!(
            Observation::read(
                None,
                720,
                Some(Tally {
                    not_found: 5,
                    ..first
                })
            )
            .is_none()
        );
        let more = Observation::read(
            Some(a),
            720,
            Some(Tally {
                received: 7,
                inflight: 0,
                failed: 5,
                not_found: 4,
                ..first
            }),
        )
        .unwrap();
        assert!(more.inbound && !more.outbound);
        assert_eq!(
            summary(first, |_| true).as_str(),
            "要求 7   応答 6   未完 1   失敗 4（ファイルなし 3）"
        );
        assert_eq!(
            summary(first, |s| s.len() < 45).as_str(),
            "失敗 4（ファイルなし 3）"
        );
        let max = Tally {
            sent: u64::MAX,
            received: u64::MAX,
            failed: u64::MAX,
            not_found: u64::MAX,
            inflight: 0,
            completed: 0,
            ..first
        };
        let title = summary(max, |_| true);
        assert!(title.as_str().contains("18446744073709551615"));
        assert!(title.as_str().ends_with('）'));
        assert_eq!(summary(max, |_| false).as_str(), "計測中");
    }
    #[test]
    fn panels_do_not_obscure_one_another_or_scene_controls() {
        for w in 185..=1450 {
            for h in [192, 199, 200, 471, 472, 720, 2160] {
                let a = ShellRect { x: 37, y: 62, w, h };
                if let Some((p, Some(r))) = panels(a) {
                    assert!(!p.intersects(r));
                    for panel in [p, r] {
                        assert!(panel.x >= a.x + 12 && panel.right() <= a.right() - 12);
                        assert!(panel.y >= a.y + 65 && panel.bottom() <= a.bottom() - 53);
                    }
                }
            }
        }
    }
}
