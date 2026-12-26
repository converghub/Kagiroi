//! Pictures of the screen: PrtSc, "画面を写す" of the palette, or `shot`.
//!
//! The picture is what was last drawn whole, read from the memory the display
//! shows, or read back from the GPU that drew it. Only the person at the desktop
//! asks for one: no program can. A saver the desktop starts itself (`picture_saver.py`) gets
//! it over the socket of the runners, known by its process, and writes it to
//! `/home/画面の写し` as PNG, so the desktop stands still only while it copies
//! the memory. A card then shows the picture in "ファイル".

use super::launch_report::{self, Phase, Voice};
use super::picture_core::{Picture, answer};
use crate::ui::shell::{ShellNoticeKindV1, ShellNoticeOpenV1};
use crate::util::sync::Mutex;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use kagiroi_compat_rt::unix_socket;
use libos_common::Error;

const SAVER: &str = include_str!("picture_saver.py");
/// The program that shows files.
const FILES: &str = "pkg run files";
/// A frame in the way is waited for this long.
const READ_MS: u64 = 2_000;
/// The saver has this long for all of it.
const SAVE_MS: u64 = 60_000;
/// One step of the shell gives the saver at most this much.
const STEP_BYTES: usize = 4 * 1024 * 1024;
const PIECE: usize = 64 * 1024;

struct Saving {
    picture: Picture,
    launch: u64,
    since_ms: u64,
    fd: Option<i32>,
    sent: usize,
    said: Vec<u8>,
}

enum Shot {
    None,
    Asked { window: bool, at_ms: u64 },
    Saving(Saving),
}

static SHOT: Mutex<Shot> = Mutex::new(Shot::None);
/// The file of the last picture.
static LAST: Mutex<Option<String>> = Mutex::new(None);

fn now_ms() -> u64 {
    crate::orchestrator::monotonic_ms()
}

/// Takes the screen, or only the window that has the keyboard, in `after_ms`.
/// False while the one before is on its way.
pub(crate) fn take(window: bool, after_ms: u64) -> bool {
    let mut shot = SHOT.lock();
    if matches!(*shot, Shot::Saving(_)) {
        return false;
    }
    *shot = Shot::Asked {
        window,
        at_ms: now_ms().saturating_add(after_ms),
    };
    true
}

/// Whether the shell has to come back for it by itself.
pub(crate) fn pending() -> bool {
    !matches!(*SHOT.lock(), Shot::None)
}

/// Whether the saver has yet to connect.
pub(crate) fn awaits_saver() -> bool {
    matches!(&*SHOT.lock(), Shot::Saving(saving) if saving.fd.is_none())
}

/// Takes the connection of process `pid` when that is the saver.
pub(crate) fn meets(pid: u32, fd: i32) -> bool {
    let mut shot = SHOT.lock();
    let Shot::Saving(saving) = &mut *shot else {
        return false;
    };
    let is_saver = saving.fd.is_none()
        && matches!(launch_report::phase(saving.launch), Some(Phase::Running { pid: p, .. }) if p == pid);
    if is_saver {
        saving.fd = Some(fd);
    }
    is_saver
}

/// One step of what is asked for. Called by the shell between frames.
pub(crate) fn step(now_ms: u64) {
    let mut shot = SHOT.lock();
    let done = match &mut *shot {
        Shot::None => return,
        Shot::Asked { at_ms, .. } if now_ms < *at_ms => return,
        Shot::Asked { window, at_ms } => {
            let part = window.then(focused_window).flatten();
            match crate::drivers::virtio_gpu::picture(part) {
                Some(picture) => match start_saver() {
                    Ok(launch) => {
                        *shot = Shot::Saving(Saving {
                            picture,
                            launch,
                            since_ms: now_ms,
                            fd: None,
                            sent: 0,
                            said: Vec::new(),
                        });
                        return;
                    }
                    Err(why) => Err(why),
                },
                None if now_ms.saturating_sub(*at_ms) < READ_MS => return,
                None => Err("画面を読めませんでした".into()),
            }
        }
        Shot::Saving(saving) => match saving.step(now_ms) {
            Some(done) => {
                if let Some(fd) = saving.fd.take() {
                    let _ = unix_socket::shutdown(fd, 2);
                    let _ = unix_socket::close(fd);
                }
                done
            }
            None => return,
        },
    };
    *shot = Shot::None;
    drop(shot);
    crate::serial_println!("[PICTURE] {:?}", done);
    match done {
        Ok(path) => {
            let name = path.rsplit('/').next().unwrap_or("");
            crate::ui::shell_feed::notify_opening(
                ShellNoticeKindV1::Ok,
                &format!("画面を「画面の写し」に残しました: {name}"),
                ShellNoticeOpenV1::Picture,
            );
            *LAST.lock() = Some(path);
        }
        Err(why) => crate::ui::shell_feed::notify(
            ShellNoticeKindV1::Attention,
            &format!("画面の写しを残せませんでした: {why}"),
        ),
    }
}

impl Saving {
    /// Hands on what the saver takes, then hears what it says. `None` while
    /// there is more to come.
    fn step(&mut self, now_ms: u64) -> Option<Result<String, String>> {
        let ended = matches!(
            launch_report::phase(self.launch),
            None | Some(Phase::Ended { .. })
        );
        if now_ms.saturating_sub(self.since_ms) > SAVE_MS || ended && self.fd.is_none() {
            return Some(Err("残す役のプログラムが答えません".into()));
        }
        let fd = self.fd?;
        let all = self.picture.bytes();
        let until = self.sent.saturating_add(STEP_BYTES).min(all.len());
        while self.sent < until {
            let end = (self.sent + PIECE).min(until);
            match unix_socket::send(fd, &all[self.sent..end]) {
                Ok(0) | Err(Error::WouldBlock) => return None,
                Ok(n) => self.sent += n,
                // What it could still say is heard below.
                Err(_) => break,
            }
        }
        let mut heard = [0u8; 512];
        match unix_socket::recv(fd, &mut heard) {
            Err(Error::WouldBlock) => None,
            Ok(n) if n > 0 && self.said.len() < 1024 => {
                self.said.extend_from_slice(&heard[..n]);
                None
            }
            _ => Some(answer(&self.said)),
        }
    }
}

/// Where the window with the keyboard is; `None` when none has it.
fn focused_window() -> Option<(i32, i32, i32, i32)> {
    let id = crate::ui::compositor::focused_id()?;
    let rect = crate::ui::compositor::get_window_rect(id)?;
    Some((rect.x, rect.y, rect.w, rect.h))
}

fn start_saver() -> Result<u64, String> {
    let offset = format!("{}", crate::ui::shell::shell_config().utc_offset_min);
    let args =
        super::run_job_core::runner_args(SAVER, super::run_job::SOCKET, &[offset], None, None)?;
    let payload = super::run_job::python_request(&args, &[])?;
    launch_report::enqueue(payload, "screen_picture", "画面の写し", Voice::Owner)
        .ok_or_else(|| "起動を待つものが多すぎます".into())
}

/// Shows the last picture in "ファイル".
pub(crate) fn show() {
    let Some(path) = LAST.lock().clone() else {
        return;
    };
    let there = crate::shell::program_catalog::offered()
        .iter()
        .any(|program| program.command.as_str() == FILES);
    let line = format!("{FILES} --show '{path}'");
    match crate::ui::shell::ShellCommandV1::typed(&line).filter(|_| there) {
        Some(line) => crate::ui::shell_palette::run(line),
        None => crate::ui::shell_feed::notify(
            ShellNoticeKindV1::Info,
            "見るには、更新の画面の棚から「ファイル」を入れてください",
        ),
    }
}
