//! The keeper of the person's files (`files_keeper.py`): the program that does
//! for the window "ファイル" (`ui::files`) what a disk makes one wait for, and
//! makes its pictures small.
//!
//! The desktop starts it with the window. It gives up everything but the
//! person's files first (`files_core::given_up`), meets the desktop on the
//! socket of the runners, where it is known by its process, and is asked there
//! (`files_core::Ask`). The desktop never waits for it: it sends and takes what
//! the socket has room for, between two frames. The keeper ends when the window
//! closes, after a copy that is under way then.

use super::files_core::{self, Ask, Heard, Told};
use super::launch_report::{self, Phase, Voice};
use crate::util::sync::Mutex;
use alloc::string::String;
use alloc::vec::Vec;
use kagiroi_compat_rt::unix_socket;
use libos_common::Error;

/// The keeper has this long to connect.
const START_MS: u64 = 30_000;
/// One step of the shell sends and takes at most this much each way.
const STEP_BYTES: usize = 4 * 1024 * 1024;
const PIECE: usize = 64 * 1024;
/// How soon it is looked again while an answer is awaited, and at rest: a
/// folder may change by itself.
const LOOK_MS: u64 = 4;
const REST_LOOK_MS: u64 = 500;

/// What a step brings the window.
pub(crate) enum News {
    Told(u32, Told),
    /// The keeper is gone, and with it what it was asked for.
    Lost(String),
}

struct Link {
    launch: u64,
    since_ms: u64,
    fd: Option<i32>,
    /// The window closed before the keeper had connected.
    leaving: bool,
    out: Vec<u8>,
    sent: usize,
    heard: Heard,
    next: u32,
    /// The requests that are not answered yet.
    open: Vec<u32>,
}

static LINK: Mutex<Option<Link>> = Mutex::new(None);

/// Starts the keeper, if there is none.
pub(crate) fn open(now_ms: u64) -> Result<(), String> {
    let mut link = LINK.lock();
    if let Some(link) = &mut *link {
        link.leaving = false;
        return Ok(());
    }
    let ahead = crate::ui::shell::shell_config().utc_offset_min;
    let (args, handed) = files_core::start(super::run_job::SOCKET, ahead)?;
    let payload = super::run_job::python_request(&args, &[])?;
    let launch = launch_report::enqueue(payload, "files_keeper", "ファイル", Voice::Owner)
        .ok_or("起動を待つものが多すぎます")?;
    *link = Some(Link {
        launch,
        since_ms: now_ms,
        fd: None,
        leaving: false,
        out: handed,
        sent: 0,
        heard: Heard::default(),
        next: 1,
        open: Vec::new(),
    });
    Ok(())
}

/// Whether there is one, or one is on its way.
pub(crate) fn is_there() -> bool {
    matches!(&*LINK.lock(), Some(link) if !link.leaving)
}

/// The window closed. What the keeper was asked to do it does to its end.
pub(crate) fn close() {
    let mut link = LINK.lock();
    match &mut *link {
        Some(Link { fd: Some(fd), .. }) => {
            super::run_job::hang_up(*fd);
            *link = None;
        }
        // It is hung up on when it comes.
        Some(link) => link.leaving = true,
        None => {}
    }
}

/// Asks the keeper; the number its answers will have. `None` without one.
pub(crate) fn ask(ask: &Ask) -> Option<u32> {
    let mut link = LINK.lock();
    let link = link.as_mut().filter(|link| !link.leaving)?;
    let id = link.next;
    link.next = link.next.wrapping_add(1).max(1);
    link.out.extend_from_slice(&ask.frame(id));
    if let Ask::Stop(other) = ask {
        link.open.retain(|id| id != other);
    } else if !matches!(ask, Ask::Watch(_)) {
        link.open.push(id);
    }
    Some(id)
}

/// Whether the keeper has yet to connect.
pub(crate) fn awaits_keeper() -> bool {
    matches!(&*LINK.lock(), Some(link) if link.fd.is_none())
}

/// Takes the connection of process `pid` when that is the keeper.
pub(crate) fn meets(pid: u32, fd: i32) -> bool {
    let mut held = LINK.lock();
    let Some(link) = &mut *held else {
        return false;
    };
    let is_keeper = link.fd.is_none()
        && matches!(launch_report::phase(link.launch), Some(Phase::Running { pid: p, .. }) if p == pid);
    if is_keeper && link.leaving {
        *held = None;
        super::run_job::hang_up(fd);
    } else if is_keeper {
        link.fd = Some(fd);
    }
    is_keeper
}

/// When the shell should come back for it by itself; `None` without a keeper.
pub(crate) fn next_look(now_ms: u64) -> Option<u64> {
    let link = LINK.lock();
    let link = link.as_ref()?;
    let awaited = link.fd.is_none() || link.sent < link.out.len() || !link.open.is_empty();
    Some(now_ms.saturating_add(if awaited { LOOK_MS } else { REST_LOOK_MS }))
}

/// Sends and takes what the socket has room for.
pub(crate) fn step(now_ms: u64) -> Vec<News> {
    let mut news = Vec::new();
    let mut held = LINK.lock();
    let Some(link) = &mut *held else {
        return news;
    };
    if let Err(why) = link.step(now_ms, &mut news) {
        crate::serial_println!("[FILES] the keeper is gone: {}", why);
        if let Some(fd) = link.fd {
            super::run_job::hang_up(fd);
        }
        if !link.leaving {
            news.push(News::Lost(String::from(why)));
        }
        *held = None;
    }
    news
}

impl Link {
    fn step(&mut self, now_ms: u64, news: &mut Vec<News>) -> Result<(), &'static str> {
        let Some(fd) = self.fd else {
            let ended = matches!(
                launch_report::phase(self.launch),
                None | Some(Phase::Ended { .. } | Phase::Refused { .. })
            );
            return if ended || now_ms.saturating_sub(self.since_ms) > START_MS {
                Err("ファイルを扱うプログラムが答えません")
            } else {
                Ok(())
            };
        };
        let until = self.sent.saturating_add(STEP_BYTES).min(self.out.len());
        while self.sent < until {
            let end = (self.sent + PIECE).min(until);
            match unix_socket::send(fd, &self.out[self.sent..end]) {
                Ok(0) | Err(Error::WouldBlock) => break,
                Ok(n) => self.sent += n,
                Err(_) => return Err("ファイルを扱うプログラムが終わりました"),
            }
        }
        if self.sent == self.out.len() {
            self.out.clear();
            self.sent = 0;
        }
        let mut piece = Vec::new();
        piece.resize(PIECE, 0u8);
        let mut taken = 0;
        while taken < STEP_BYTES {
            match unix_socket::recv(fd, &mut piece) {
                Err(Error::WouldBlock) => break,
                Ok(n) if n > 0 => {
                    taken += n;
                    self.heard
                        .push(&piece[..n])
                        .map_err(|_| "メモリが足りません")?;
                }
                _ => return Err("ファイルを扱うプログラムが終わりました"),
            }
        }
        while let Some((id, told)) = self
            .heard
            .next()
            .map_err(|_| "ファイルを扱うプログラムの答えが読めません")?
        {
            if !matches!(
                told,
                Told::Entries(_) | Told::Progress { .. } | Told::Changed
            ) {
                self.open.retain(|open| *open != id);
            }
            news.push(News::Told(id, told));
        }
        Ok(())
    }
}
