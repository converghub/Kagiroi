//! A picture of the screen: the part that is taken, what the saver is given,
//! its answer, and the words of `shot`.

use crate::picture_core::{Asked, Picture, answer, asked};

/// A screen of 4 by 3 whose rows have 8 bytes behind them; each pixel says
/// where it is.
fn screen() -> Vec<u8> {
    (0..3u8)
        .flat_map(|y| {
            let mut row: Vec<u8> = (0..4u8).flat_map(|x| [x, y, 9, 0]).collect();
            row.extend([0xEE; 8]);
            row
        })
        .collect()
}

fn part(at: Option<(i32, i32, i32, i32)>) -> Option<(u32, u32, Vec<[u8; 2]>)> {
    let picture = Picture::taken(&screen(), (4, 3), 24, at)?;
    let (head, pixels) = picture.bytes().split_at(12);
    assert_eq!(&head[..4], b"KPIC");
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap());
    Some((
        word(4),
        word(8),
        pixels.chunks_exact(4).map(|p| [p[0], p[1]]).collect(),
    ))
}

#[test]
fn a_picture_holds_the_part_that_is_on_the_screen_and_nothing_beside_it() {
    let (w, h, all) = part(None).unwrap();
    assert_eq!((w, h, all.len()), (4, 3, 12));
    assert_eq!((all[0], all[11]), ([0, 0], [3, 2]));
    // A window that hangs over the left and the bottom edge.
    assert_eq!(
        part(Some((-1, 1, 3, 9))).unwrap(),
        (2, 2, vec![[0, 1], [1, 1], [0, 2], [1, 2]])
    );
    for none in [(4, 0, 2, 2), (0, 0, 0, 5), (0, -5, 4, 5), (1, 1, -3, 1)] {
        assert_eq!(part(Some(none)), None, "{none:?}");
    }
    // The screen is shorter than it is said to be.
    assert!(Picture::taken(&screen()[..60], (4, 3), 24, None).is_none());
}

#[test]
fn the_saver_says_where_the_picture_lies_or_why_there_is_none() {
    assert_eq!(
        answer("=/home/画面の写し/a.png".as_bytes()).unwrap(),
        "/home/画面の写し/a.png"
    );
    assert_eq!(
        answer(b"!No space left on device").unwrap_err(),
        "No space left on device"
    );
    for cut in [&b""[..], b"=", b"!", b"=a.png", &[b'=', b'/', 0xFF]] {
        assert_eq!(answer(cut).unwrap_err(), "途中で終わりました");
    }
}

#[test]
fn shot_takes_a_window_and_a_delay_in_any_order() {
    let of = |line: &str| asked(line.split_whitespace());
    let shot = |window, after_s| Some(Asked { window, after_s });
    assert_eq!(of(""), shot(false, 0));
    assert_eq!(of("window"), shot(true, 0));
    assert_eq!(of("5 window"), of("window 5"));
    assert_eq!(of("window 5"), shot(true, 5));
    for wrong in ["0", "61", "all", "3 3", "window window", "-1"] {
        assert_eq!(of(wrong), None, "{wrong}");
    }
}
