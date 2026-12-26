/// Clear the status row using current background color (no inversion).
pub fn clear_status_line() {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return;
        };
        cursor_hide_if_visible();
        let row_y = (*state::state_ptr()).status_row * GLYPH_H;
        fill_rect_bg(0, row_y as i32, info.width as i32, GLYPH_H as i32);
        (*state::state_ptr()).last_status_len = 0;
        cursor_show_if_hidden();
    }
}
