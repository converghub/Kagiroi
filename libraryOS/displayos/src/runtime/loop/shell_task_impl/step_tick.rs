{
    let (
        mut pending_storage_bootstrap,
        mut pager_state,
        mut reverse_isearch,
        line_buf,
        mut line_len,
        mut cursor,
        mut prompt_drawn_last,
        mut blink_tick,
        mut hb_count,
        hb,
        mut input_probe_done,
        mut poweroff_armed,
        mut line_selection_anchor,
        mut mouse_prev_buttons,
        orch_rt,
        orch_task,
        input_task,
        render_task,
        storage_task,
        storage_ctx,
        mut wait_plan,
        mut now_ms_loop,
        mut idle_stalled,
        mut idle_wait_nohang,
    ) = include!("step_tick/bootstrap.rs");
    include!("step_tick/runtime_tail.rs")
}
