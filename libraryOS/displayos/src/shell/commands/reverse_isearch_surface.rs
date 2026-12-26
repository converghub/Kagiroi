pub(crate) enum ReverseISearchStep {
    Pending {
        len: usize,
        cursor: usize,
        progressed: bool,
    },
    Done {
        len: usize,
        cursor: usize,
        cancelled: bool,
    },
}

pub(crate) struct ReverseISearchState {
    orig_line: alloc::vec::Vec<char>,
    orig_len: usize,
    orig_cur: usize,
    query: heapless::Vec<char, 64>,
    /// How many matches before the newest one is shown.
    back: usize,
    composer: crate::ui::ime::Composer,
    /// A key for the windows that came while the search had the keyboard.
    desktop_key: Option<KeyEvent>,
    last_preview_len: usize,
    preview_len: usize,
    preview_cur: usize,
    status_dirty: bool,
}

impl ReverseISearchState {
    pub(crate) fn new(line_buf: &[char], line_len: usize, cursor: usize) -> Self {
        let line_len = line_len.min(line_buf.len());
        let orig_len = line_len;
        let orig_cur = cursor.min(orig_len);
        let orig_line: alloc::vec::Vec<char> = line_buf[..orig_len].to_vec();
        Self {
            orig_line,
            orig_len,
            orig_cur,
            query: heapless::Vec::new(),
            back: 0,
            composer: crate::ui::ime::Composer::new(),
            desktop_key: None,
            last_preview_len: usize::MAX,
            preview_len: line_len,
            preview_cur: cursor,
            status_dirty: true,
        }
    }

    /// Read-only query view for structured line-editor observation.
    pub(crate) fn query(&self) -> &heapless::Vec<char, 64> {
        &self.query
    }

    pub(crate) fn take_desktop_key(&mut self) -> Option<KeyEvent> {
        self.desktop_key.take()
    }

    /// What the bottom bar says while the search waits for a key.
    pub(crate) fn said(&self) -> crate::ui::shell::ShellInputV1 {
        let found = hist_find_rev(unsafe { &display_state_ref().history }, &self.query).is_some();
        let label = if found {
            "履歴を探す"
        } else {
            "履歴にありません"
        };
        crate::ui::shell_feed::composing(&self.composer).with_line(
            label,
            &self.query,
            self.composer.preedit(),
        )
    }

    fn refresh_preview(&mut self, line_buf: &mut [char]) {
        let history = unsafe { &display_state_ref().history };
        if let Some(sel) = crate::shell::hist_find_back(history, &self.query, self.back) {
            self.preview_len = sel.len().min(line_buf.len());
            self.preview_cur = self.preview_len;
            if self.preview_len != self.last_preview_len {
                for i in 0..self.preview_len {
                    line_buf[i] = sel[i];
                }
                redraw_line(&line_buf[0..self.preview_len], self.preview_cur);
                self.last_preview_len = self.preview_len;
            }
        }
    }

    pub(crate) fn step(&mut self, line_buf: &mut [char]) -> ReverseISearchStep {
        if self.status_dirty {
            draw_reverse_isearch_status(&self.query);
            self.status_dirty = false;
        }
        self.refresh_preview(line_buf);

        let mut progressed = false;
        let mut done = None;
        for _ in 0..16 {
            let mut event = ui_runtime::pop_input_key();
            if event.is_none() {
                if let Some(ev) = keyboard::poll_event() {
                    ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                    event = ui_runtime::pop_input_key();
                }
            }
            let Some(ev) = event else { break };
            progressed = true;
            if crate::ui::shell_palette::key(&ev) {
                continue;
            }
            if ev.is_desktop() {
                self.desktop_key = Some(ev);
                break;
            }
            let query = &mut self.query;
            let before = query.len();
            let shift = drivers::keyboard::shift_is_held();
            let taken = crate::ui::text_target::feed(&mut self.composer, &ev, shift, |text| {
                for ch in text {
                    let _ = query.push(*ch);
                }
            });
            if self.query.len() != before {
                self.back = 0;
                self.status_dirty = true;
                self.last_preview_len = usize::MAX;
                self.refresh_preview(line_buf);
            }
            if taken {
                continue;
            }
            match ev {
                KeyEvent::Esc | KeyEvent::CtrlC => {
                    line_buf[..self.orig_len].copy_from_slice(&self.orig_line[..self.orig_len]);
                    self.preview_len = self.orig_len;
                    self.preview_cur = self.orig_cur;
                    self.last_preview_len = usize::MAX;
                    redraw_line(&line_buf[0..self.preview_len], self.preview_cur);
                    done = Some(true);
                    break;
                }
                KeyEvent::Enter => {
                    done = Some(false);
                    break;
                }
                // Again: the match before the one shown. Down comes back.
                KeyEvent::CtrlR | KeyEvent::Up => {
                    let history = unsafe { &display_state_ref().history };
                    if crate::shell::hist_find_back(history, &self.query, self.back + 1).is_some() {
                        self.back += 1;
                        self.last_preview_len = usize::MAX;
                        self.refresh_preview(line_buf);
                    }
                }
                KeyEvent::Down if self.back > 0 => {
                    self.back -= 1;
                    self.last_preview_len = usize::MAX;
                    self.refresh_preview(line_buf);
                }
                KeyEvent::Backspace => {
                    if !self.query.is_empty() {
                        self.query.pop();
                        self.back = 0;
                        self.status_dirty = true;
                        self.last_preview_len = usize::MAX;
                        self.refresh_preview(line_buf);
                    }
                }
                KeyEvent::Char(ch) => {
                    if !ch.is_control() && self.query.len() < 64 {
                        let _ = self.query.push(ch);
                        self.back = 0;
                        self.status_dirty = true;
                        self.last_preview_len = usize::MAX;
                        self.refresh_preview(line_buf);
                    }
                }
                _ => {}
            }
        }

        drivers::mouse::flush_coalesced();

        if let Some(cancelled) = done {
            crate::serial_println!(
                "[SHELL] reverse_isearch done cancelled={} query_len={} preview_len={}",
                cancelled as u8,
                self.query.len(),
                self.preview_len
            );
            return ReverseISearchStep::Done {
                len: self.preview_len,
                cursor: self.preview_cur,
                cancelled,
            };
        }

        if !progressed {
            return ReverseISearchStep::Pending {
                len: self.preview_len,
                cursor: self.preview_cur,
                progressed: false,
            };
        }

        ReverseISearchStep::Pending {
            len: self.preview_len,
            cursor: self.preview_cur,
            progressed: true,
        }
    }
}
fn surf_print_list() {
    let list = crate::ui::compositor::list_surfaces();
    if list.is_empty() {
        framebuffer::write_str("surf: no surfaces\n");
        return;
    }
    framebuffer::write_str("surf list:\n");
    for s in list.iter() {
        framebuffer::write_str("  win=");
        write_dec_u32(s.win_id as u32);
        framebuffer::write_str(" owner=");
        write_dec_u32(s.owner_pid);
        framebuffer::write_str(" state=");
        framebuffer::write_str(match s.state {
            crate::ui::compositor::SurfaceState::Allocated => "alloc",
            crate::ui::compositor::SurfaceState::Registered => "reg",
            crate::ui::compositor::SurfaceState::Ready => "ready",
            crate::ui::compositor::SurfaceState::Active => "active",
            crate::ui::compositor::SurfaceState::Suspended => "suspend",
            crate::ui::compositor::SurfaceState::Teardown => "teardown",
        });
        framebuffer::write_str(" size=");
        write_dec_u32(s.width);
        framebuffer::write_str("x");
        write_dec_u32(s.height);
        framebuffer::write_str(" input=");
        framebuffer::write_str(if s.input.is_some() { "1" } else { "0" });
        framebuffer::write_str("\n");
    }
}
