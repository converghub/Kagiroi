//! One content-coordinate contract for CPU/GPU rendering, damage and input.
//! Wayland clients self-decorate unless server decorations were negotiated.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoration {
    Server,
    Client,
    /// DisplayOS's border, corners, shadow and edges around a window that
    /// draws its own header: there is no title band.
    Own,
}

impl Decoration {
    /// The height of the title band DisplayOS draws, where one is
    /// `title_bar_height` high.
    pub fn title_h(self, title_bar_height: i32) -> i32 {
        match self {
            Self::Server => title_bar_height.max(0),
            Self::Client | Self::Own => 0,
        }
    }

    pub fn content_rect(self, outer: Rect, title_bar_height: i32) -> Rect {
        let border = i32::from(self.has_server_chrome());
        let top = self.title_h(title_bar_height).saturating_add(border);
        Rect {
            x: outer.x.saturating_add(border),
            y: outer.y.saturating_add(top),
            w: outer.w.saturating_sub(border * 2).max(0),
            h: outer.h.saturating_sub(top).saturating_sub(border).max(0),
        }
    }

    pub fn has_server_chrome(self) -> bool {
        self != Self::Client
    }
}

/// Smallest frame a window is resized to by dragging its edges.
pub const RESIZE_MIN_W: i32 = 160;
pub const RESIZE_MIN_H: i32 = 96;

/// The edges of a window's frame that a resize drag carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameEdges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl FrameEdges {
    pub fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// The edges of the frame `r` whose band, `margin` pixels to either side of
/// the frame's line, holds `(x, y)`. The band runs past the corners too, so
/// a corner is taken from just outside the frame as well.
pub fn edges_near(r: Rect, x: i32, y: i32, margin: i32) -> FrameEdges {
    let in_rows = y >= r.y - margin && y <= r.y + r.h + margin;
    let in_cols = x >= r.x - margin && x <= r.x + r.w + margin;
    FrameEdges {
        left: in_rows && (x - r.x).abs() <= margin,
        right: in_rows && (x - (r.x + r.w)).abs() <= margin,
        top: in_cols && (y - r.y).abs() <= margin,
        bottom: in_cols && (y - (r.y + r.h)).abs() <= margin,
    }
}

/// What a frame is around, as far as its edges go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framed {
    /// The desktop itself: its edges are those of the screen.
    Desktop,
    /// A client that draws its own title bar and takes its own edges.
    Client,
    Maximized,
    Window,
}

/// The edges at `(x, y)` that resize what stands in the frame `r`. Only a
/// window that floats has any.
pub fn grabbed_edges(framed: Framed, r: Rect, x: i32, y: i32, margin: i32) -> FrameEdges {
    match framed {
        Framed::Window => edges_near(r, x, y, margin),
        Framed::Desktop | Framed::Client | Framed::Maximized => FrameEdges::default(),
    }
}

/// Top left of a `w` x `h` window carried to `(x, y)`, kept inside
/// `bounds`. A window larger than the bounds keeps to their top left.
pub fn carried_origin(x: i32, y: i32, w: i32, h: i32, bounds: Rect) -> (i32, i32) {
    (
        x.min(bounds.x + bounds.w - w).max(bounds.x),
        y.min(bounds.y + bounds.h - h).max(bounds.y),
    )
}

/// The frame of a window that was at `start` when its `edges` were pressed,
/// after the pointer moved by `(dx, dy)` since. A carried edge stays inside
/// `bounds`; the frame keeps the minimum size even where that crosses them.
/// The same frame is shown while the button is held and committed on
/// release.
pub fn resized_frame(start: Rect, edges: FrameEdges, dx: i32, dy: i32, bounds: Rect) -> Rect {
    let (mut x0, mut y0) = (start.x, start.y);
    let (mut x1, mut y1) = (start.x + start.w, start.y + start.h);
    if edges.left {
        x0 = (x0 + dx).max(bounds.x).min(x1 - RESIZE_MIN_W);
    }
    if edges.right {
        x1 = (x1 + dx).min(bounds.x + bounds.w).max(x0 + RESIZE_MIN_W);
    }
    if edges.top {
        y0 = (y0 + dy).max(bounds.y).min(y1 - RESIZE_MIN_H);
    }
    if edges.bottom {
        y1 = (y1 + dy).min(bounds.y + bounds.h).max(y0 + RESIZE_MIN_H);
    }
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

/// True when `over` covers most of `under`: more than three fifths of it.
pub fn covers_most(over: Rect, under: Rect) -> bool {
    let along = |a: i32, len: i32, b: i32, room: i32| ((a + len).min(b + room) - a.max(b)).max(0);
    let shared = i64::from(along(over.x, over.w, under.x, under.w))
        * i64::from(along(over.y, over.h, under.y, under.h));
    shared * 5 > i64::from(under.w.max(0)) * i64::from(under.h.max(0)) * 3
}

/// The parts of `area` outside a `w` x `h` rectangle whose top left is
/// `(ox, oy)`, at or above and left of `area`'s: the strip to its right and
/// the one below it. An unused part is empty.
pub fn outside_of_corner_rect(area: Rect, ox: i32, oy: i32, w: i32, h: i32) -> [Rect; 2] {
    let (x1, y1) = (area.x + area.w.max(0), area.y + area.h.max(0));
    let cut_x = (ox + w).max(area.x).min(x1);
    let cut_y = (oy + h).max(area.y).min(y1);
    [
        Rect {
            x: cut_x,
            y: area.y,
            w: x1 - cut_x,
            h: y1 - area.y,
        },
        Rect {
            x: area.x,
            y: cut_y,
            w: cut_x - area.x,
            h: y1 - cut_y,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::{
        Decoration, FrameEdges, Framed, RESIZE_MIN_H, RESIZE_MIN_W, Rect, carried_origin,
        edges_near, grabbed_edges, outside_of_corner_rect, resized_frame,
    };

    const WORK: Rect = Rect {
        x: 0,
        y: 32,
        w: 1280,
        h: 660,
    };

    #[test]
    fn a_carried_window_stays_inside_the_work_area() {
        assert_eq!(carried_origin(300, 200, 400, 300, WORK), (300, 200));
        assert_eq!(carried_origin(-50, 0, 400, 300, WORK), (0, 32));
        assert_eq!(carried_origin(1100, 600, 400, 300, WORK), (880, 392));
        // Wider and taller than the area: kept to its top left.
        assert_eq!(carried_origin(500, 500, 2000, 900, WORK), (0, 32));
    }

    /// A press in the lower right corner of the screen once made the desktop
    /// itself smaller.
    #[test]
    fn a_press_on_the_edge_of_the_screen_does_not_resize_the_desktop() {
        let screen = Rect {
            x: 0,
            y: 0,
            w: 1280,
            h: 720,
        };
        let (right, bottom) = (screen.w - 1, screen.h - 1);
        let line = (0..=right)
            .flat_map(|x| [(x, 0), (x, bottom)])
            .chain((0..=bottom).flat_map(|y| [(0, y), (right, y)]));
        for (x, y) in line {
            // The same place on the frame of a window does resize it.
            assert!(edges_near(screen, x, y, 5).any());
            assert!(grabbed_edges(Framed::Window, screen, x, y, 5).any());
            for framed in [Framed::Desktop, Framed::Client, Framed::Maximized] {
                assert!(!grabbed_edges(framed, screen, x, y, 5).any(), "{framed:?}");
            }
        }
    }

    #[test]
    fn a_resized_frame_follows_the_carried_edges_only() {
        let start = Rect {
            x: 200,
            y: 100,
            w: 400,
            h: 300,
        };
        let right_bottom = FrameEdges {
            right: true,
            bottom: true,
            ..FrameEdges::default()
        };
        assert_eq!(
            resized_frame(start, right_bottom, 30, -20, WORK),
            Rect {
                x: 200,
                y: 100,
                w: 430,
                h: 280
            }
        );
        let left_top = FrameEdges {
            left: true,
            top: true,
            ..FrameEdges::default()
        };
        assert_eq!(
            resized_frame(start, left_top, -30, 20, WORK),
            Rect {
                x: 170,
                y: 120,
                w: 430,
                h: 280
            }
        );
        assert!(!FrameEdges::default().any());
        assert_eq!(
            resized_frame(start, FrameEdges::default(), 50, 50, WORK),
            start
        );
    }

    #[test]
    fn a_resized_frame_keeps_its_minimum_and_the_work_area() {
        let start = Rect {
            x: 200,
            y: 100,
            w: 400,
            h: 300,
        };
        let all = FrameEdges {
            left: true,
            right: true,
            top: true,
            bottom: true,
        };
        // Pulled past the area on every side: clamped to it.
        assert_eq!(
            resized_frame(
                start,
                FrameEdges {
                    left: true,
                    top: true,
                    ..FrameEdges::default()
                },
                -900,
                -900,
                WORK
            ),
            Rect {
                x: 0,
                y: 32,
                w: 600,
                h: 368
            }
        );
        assert_eq!(
            resized_frame(
                start,
                FrameEdges {
                    right: true,
                    bottom: true,
                    ..FrameEdges::default()
                },
                900,
                900,
                WORK
            ),
            Rect {
                x: 200,
                y: 100,
                w: 1080,
                h: 592
            }
        );
        // Pushed past the opposite edge: the minimum holds, anchored at the
        // edge that was not carried.
        let shrunk = resized_frame(
            start,
            FrameEdges {
                left: true,
                top: true,
                ..FrameEdges::default()
            },
            900,
            900,
            WORK,
        );
        assert_eq!(
            shrunk,
            Rect {
                x: 600 - RESIZE_MIN_W,
                y: 400 - RESIZE_MIN_H,
                w: RESIZE_MIN_W,
                h: RESIZE_MIN_H
            }
        );
        let squeezed = resized_frame(start, all, 0, 0, WORK);
        assert_eq!(squeezed, start);
        let tiny = resized_frame(
            start,
            FrameEdges {
                right: true,
                bottom: true,
                ..FrameEdges::default()
            },
            -900,
            -900,
            WORK,
        );
        assert_eq!((tiny.w, tiny.h), (RESIZE_MIN_W, RESIZE_MIN_H));
        assert_eq!((tiny.x, tiny.y), (start.x, start.y));
    }

    #[test]
    fn the_parts_outside_a_corner_rectangle_tile_the_rest() {
        let client = Rect {
            x: 10,
            y: 20,
            w: 300,
            h: 200,
        };
        // Fully covered: both parts empty.
        for part in outside_of_corner_rect(client, 10, 20, 300, 200) {
            assert!(part.w <= 0 || part.h <= 0);
        }
        for part in outside_of_corner_rect(client, 10, 20, 400, 500) {
            assert!(part.w <= 0 || part.h <= 0);
        }
        // Covered at its top left only: a strip on the right, one below.
        assert_eq!(
            outside_of_corner_rect(client, 10, 20, 200, 120),
            [
                Rect {
                    x: 210,
                    y: 20,
                    w: 100,
                    h: 200
                },
                Rect {
                    x: 10,
                    y: 140,
                    w: 200,
                    h: 80
                }
            ]
        );
        // Wider than the area: only the part below.
        let [right, below] = outside_of_corner_rect(client, 10, 20, 500, 120);
        assert_eq!(right.w, 0);
        assert_eq!(
            below,
            Rect {
                x: 10,
                y: 140,
                w: 300,
                h: 80
            }
        );
        // A part of an area that the rectangle does not reach is all outside.
        let strip = Rect {
            x: 210,
            y: 20,
            w: 100,
            h: 200,
        };
        assert_eq!(outside_of_corner_rect(strip, 10, 20, 150, 50)[0], strip);
    }

    #[test]
    fn client_pixels_start_at_window_origin_without_a_second_titlebar() {
        let rect = Rect {
            x: 60,
            y: 80,
            w: 930,
            h: 473,
        };
        assert_eq!(Decoration::Client.content_rect(rect, 24), rect);
        assert!(!Decoration::Client.has_server_chrome());
        assert_eq!(
            Decoration::Server.content_rect(rect, 24),
            Rect {
                x: 61,
                y: 105,
                w: 928,
                h: 447
            }
        );
        assert!(Decoration::Server.has_server_chrome());
    }

    /// Such a window has all inside its border, and no title band; its edges
    /// are DisplayOS's.
    #[test]
    fn a_window_that_draws_its_own_header_has_the_frame_and_no_title_band() {
        let rect = Rect {
            x: 60,
            y: 80,
            w: 930,
            h: 473,
        };
        let inside = Rect {
            x: 61,
            y: 81,
            w: 928,
            h: 471,
        };
        assert_eq!(Decoration::Own.content_rect(rect, 24), inside);
        assert!(Decoration::Own.has_server_chrome());
        assert_eq!(Decoration::Own.title_h(24), 0);
        assert_eq!(Decoration::Client.title_h(24), 0);
        assert_eq!(Decoration::Server.title_h(24), 24);
        // The edge over the header is grabbed like any other.
        let edges = grabbed_edges(Framed::Window, rect, 500, inside.y + 2, 5);
        assert_eq!((edges.top, edges.bottom), (true, false));
    }

    #[test]
    fn projected_drag_rect_uses_the_same_content_transform() {
        for decoration in [Decoration::Client, Decoration::Server, Decoration::Own] {
            let rect = Rect {
                x: 100,
                y: 50,
                w: 740,
                h: 360,
            };
            let moved = Rect {
                x: 25,
                y: -10,
                ..rect
            };
            let a = decoration.content_rect(rect, 24);
            let b = decoration.content_rect(moved, 24);
            assert_eq!((b.x - a.x, b.y - a.y), (-75, -60));
            assert_eq!((b.w, b.h), (a.w, a.h));
        }
    }

    #[test]
    fn tiny_or_invalid_dimensions_never_wrap_into_a_large_surface() {
        for decoration in [Decoration::Client, Decoration::Server, Decoration::Own] {
            for size in [i32::MIN, -1, 0, 1, 2] {
                let rect = decoration.content_rect(
                    Rect {
                        x: i32::MAX,
                        y: i32::MAX,
                        w: size,
                        h: size,
                    },
                    i32::MAX,
                );
                assert_eq!((rect.x, rect.y), (i32::MAX, i32::MAX));
                assert!((0..=2).contains(&rect.w));
                assert!((0..=2).contains(&rect.h));
            }
        }
    }
}
