// How windows come out of their signs in the dock, and go back into them
// (`ui::shell::rise`). The compositor knows what became of a window
// (`shell_fx_watch`), asks the dock where its sign stands, and has the GPU
// draw the picture of the window in another size and place, and as opaque as
// the way says. Of the window itself nothing changes for that: it takes the
// pointer and the keyboard where it stands, from the first moment on.
//
// Locks: `RISES` is never held while another is taken.

/// The windows on their way.
static RISES: Mutex<crate::ui::shell::ShellRisesV1> =
    Mutex::new(crate::ui::shell::ShellRisesV1::new());
/// Whether there are any, for who may not wait for them. It stays set for one
/// frame when they were given up (`scene_staged`).
static RISING: AtomicBool = AtomicBool::new(false);
/// The GPU put the last frame together, windows and all. Only there a window
/// can be drawn in another size than it has.
static SCENE_STAGED: AtomicBool = AtomicBool::new(false);
/// A window on its way into its sign lies above the others, and under the
/// menus (`POPUP_LAYER`).
const LEAVING_LAYER: u32 = POPUP_LAYER / 2;

/// A window as the shell saw it when it last looked.
#[derive(Clone, Copy)]
struct SeenWindow {
    id: u16,
    rect: window::Rect,
    title: &'static str,
    chrome: bool,
    stands: crate::ui::shell::ShellStandsV1,
    /// It belongs to another window: it has no sign of its own.
    dialog: bool,
    /// It had the keyboard.
    front: bool,
}

/// True while a window is on its way, or the grains that run with one.
pub fn windows_rising() -> bool {
    RISING.load(AtomicOrdering::Acquire)
}

/// Whether a window can go its way now: on a desk that the GPU draws, whose
/// windows are in view, and that shall move.
fn can_rise() -> bool {
    SCENE_STAGED.load(AtomicOrdering::Acquire)
        && crate::ui::shell::shell_ui().desk
        && crate::ui::shell::shell_config().motion
        && !crate::ui::shell_palette::hides_windows()
        && !window::shell_crossing_space()
}

/// Sends every window on its way that came, went, was put away or was called
/// back since the last look.
fn rise_watch(before: &[SeenWindow], now: &[SeenWindow]) {
    use crate::ui::shell::{ShellWentV1, shell_went};
    let of = |list: &[SeenWindow], id: u16| list.iter().find(|w| w.id == id).copied();
    for own in now {
        let was = of(before, own.id);
        match shell_went(was.map(|was| was.stands), Some(own.stands)) {
            // The keyboard is somewhere else by now.
            Some(ShellWentV1::PutAway) => {
                let front = was.is_some_and(|was| was.front);
                rise_begin(SeenWindow { front, ..*own }, ShellWentV1::PutAway);
            }
            Some(went) => rise_begin(*own, went),
            None => {}
        }
    }
    for was in before.iter().filter(|was| of(now, was.id).is_none()) {
        if let Some(went) = shell_went(Some(was.stands), None) {
            rise_begin(*was, went);
        }
    }
}

fn rise_begin(own: SeenWindow, went: crate::ui::shell::ShellWentV1) {
    use crate::ui::shell::{ShellRiseStartV1, ShellWentV1, shell_scale};
    // A docked panel changing hands neither comes nor goes
    // (`window::panel_dock`): its picture stays in place throughout.
    if matches!(went, ShellWentV1::Came | ShellWentV1::Left)
        && window::panel_dock::quiet_window(own.id, went == ShellWentV1::Came)
    {
        return;
    }
    // A window that is closed is gone, not put into the dock.
    let has_sign = !own.dialog && went != ShellWentV1::Left;
    let program = has_sign
        .then(|| crate::ui::shell_dock::program_of(own.id))
        .flatten();
    let block = has_sign
        .then(|| crate::ui::shell_dock::block_of(own.id, program))
        .flatten();
    let start = ShellRiseStartV1 {
        window: own.id,
        went,
        place: shell_rect(own.rect),
        front: own.front,
        program,
        block,
        scale: shell_scale().px(100) as f32 / 100.0,
    };
    RISES.lock().begin(start, orchestrator::monotonic_ms());
    RISING.store(true, AtomicOrdering::Release);
}

/// Takes every window on its way one frame on. Called once for each frame,
/// before anything of it is drawn.
fn rise_tick() {
    if !windows_rising() {
        return;
    }
    let ways: heapless::Vec<_, 8> = RISES
        .lock()
        .ways()
        .iter()
        .map(|own| (own.window, own.program, own.way.sign.is_some()))
        .take(8)
        .collect();
    let mut seen: heapless::Vec<crate::ui::shell::ShellRiseSeenV1, 8> = ways
        .iter()
        .map(|&(window, program, by_sign)| crate::ui::shell::ShellRiseSeenV1 {
            window,
            block: by_sign
                .then(|| crate::ui::shell_dock::block_of(window, program))
                .flatten(),
            place: None,
        })
        .collect();
    {
        let wins = WINS.lock();
        for own in &mut seen {
            own.place = wins
                .list
                .iter()
                .find(|w| w.id == own.window && w.visible && !w.retired)
                .map(|w| shell_rect(w.shown_rect()));
        }
    }
    let (draws, left) = {
        let mut rises = RISES.lock();
        (
            rises.step(orchestrator::monotonic_ms(), &seen),
            !rises.is_empty(),
        )
    };
    RISING.store(left, AtomicOrdering::Release);
    if draws {
        // The GPU draws the whole screen in every frame: this only says that
        // there is one. No content changed, so no tile is written again.
        DAMAGE.lock().add_arranged(ClipRect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        });
    } else if let Some((w, h)) = framebuffer::fb_size() {
        // They were given up: what the last frame drew of them is drawn over.
        DAMAGE.lock().add(ClipRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        });
    }
    *DIRTY.lock() = true;
}

/// Whether the GPU put this frame together. Where it did not, the windows on
/// their way are where they are going from the next frame on (`rise_tick`).
fn scene_staged(staged: bool) {
    SCENE_STAGED.store(staged, AtomicOrdering::Release);
    if !staged && windows_rising() {
        RISES.lock().clear();
    }
}

/// Copies of the windows on their way into the dock, for painting alone:
/// they are out of view for everything else, as they were put away.
fn leaving_windows(wins: &[Window]) -> alloc::vec::Vec<Window> {
    if !windows_rising() {
        return alloc::vec::Vec::new();
    }
    let rises = RISES.lock();
    let away = |own: &&crate::ui::shell::ShellRisingV1| {
        own.of == crate::ui::shell::ShellRiseOfV1::Away
    };
    rises
        .ways()
        .iter()
        .filter(away)
        .filter_map(|own| {
            wins.iter()
                .find(|w| w.id == own.window && w.minimized && !w.visible && !w.retired)
        })
        .map(|w| Window {
            visible: true,
            wayland_commit: None,
            ..*w
        })
        .collect()
}

fn shell_rect(r: window::Rect) -> crate::ui::shell::ShellRect {
    crate::ui::shell::ShellRect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
}

/// How the quad at `rect` of a window that stands at `place` is drawn while
/// the window is on its way.
fn quad_pose(
    pose: crate::ui::shell::ShellPoseV1,
    place: window::Rect,
    rect: [i32; 4],
) -> crate::drivers::virtio_gpu::WindowPose {
    let middle = (
        place.x as f32 + place.w as f32 / 2.0,
        place.y as f32 + place.h as f32 / 2.0,
    );
    crate::drivers::virtio_gpu::WindowPose::new(pose.scale, pose.shift, pose.strength, middle, rect)
}

/// The quads of the windows that were closed and still fade, added to the
/// `n` of the windows. Their clients are gone, and their pixels too: what is
/// drawn is the tile the last frame had of them (what a client drew is still
/// in the texture its pages were copied to), if this frame has it at the
/// same place, which it has for the window that lay in front. `ids` are the
/// windows of this frame.
fn stage_closed_windows(
    rises: &crate::ui::shell::ShellRisesV1,
    ids: &[u16],
    shelf: &mut AtlasShelf,
    quads: &mut [crate::drivers::virtio_gpu::WindowQuad],
    n: &mut usize,
    previous: &[crate::drivers::virtio_gpu::WindowQuad],
) {
    use crate::drivers::virtio_gpu::{CARRY_QUAD_IDS, TERMINAL_CELLS_ID, WindowQuad};
    // What lies over the windows keeps its quads, and the cursor its own.
    let over = previous
        .iter()
        .filter(|q| CARRY_QUAD_IDS.contains(&q.id))
        .count();
    for own in rises.ways() {
        if own.of != crate::ui::shell::ShellRiseOfV1::Closed || ids.contains(&own.window) {
            continue;
        }
        let Some(old) = previous.iter().find(|q| q.id == own.window) else {
            continue;
        };
        // A terminal's text is a quad of its own above its window.
        let cells = previous.iter().find(|q| {
            q.id == TERMINAL_CELLS_ID
                && q.rect[0] >= old.rect[0]
                && q.rect[1] >= old.rect[1]
                && q.rect[0] + q.rect[2] <= old.rect[0] + old.rect[2]
                && q.rect[1] + q.rect[3] <= old.rect[1] + old.rect[3]
        });
        let mut trial = *shelf;
        let mut kept = |q: &WindowQuad| {
            trial.place(q.rect[2] as usize, q.rect[3] as usize) == Some(q.atlas)
        };
        let held = kept(old)
            && cells.is_none_or(|q| {
                quads[..*n].iter().all(|other| other.id != TERMINAL_CELLS_ID) && kept(q)
            });
        let count = 1 + usize::from(cells.is_some());
        if !held || *n + count + over + 1 > quads.len() {
            continue;
        }
        let place = window::Rect {
            x: old.rect[0],
            y: old.rect[1],
            w: old.rect[2],
            h: old.rect[3],
        };
        let Some(pose) = rises.pose(own.window, shell_rect(place)) else {
            continue;
        };
        *shelf = trial;
        for q in [Some(old), cells].into_iter().flatten() {
            quads[*n] = WindowQuad {
                wayland_commit: None,
                pose: Some(quad_pose(pose, place, q.rect)),
                ..*q
            };
            *n += 1;
        }
    }
}
