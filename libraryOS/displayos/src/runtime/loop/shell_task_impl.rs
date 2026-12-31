impl kagiroi_rt::permit::Task<ShellCtx> for ShellTask {
    type Out = ();
    fn step(
        &mut self,
        ctx: &mut ShellCtx,
        hooks: &mut kagiroi_rt::permit::Hooks<'_>,
        permit: kagiroi_rt::permit::Permit,
    ) -> kagiroi_rt::permit::Step<()> {
        // The terminal whose window has the keyboard becomes the active one
        // before the step reads its editing state.
        crate::shell::terminal_sessions::step(ctx);
        crate::orchestrator::spawn::observe_shell_step_enter();
        let (
            mut pending_storage_bootstrap,
            mut pager_state,
            mut reverse_isearch,
            mut line_len,
            mut cursor,
            mut prompt_drawn_last,
            mut blink_tick,
            mut hb_count,
            mut input_probe_done,
            mut poweroff_armed,
            mut line_selection_anchor,
            mut mouse_prev_buttons,
            mut wait_plan,
            mut now_ms_loop,
            mut idle_stalled,
            mut idle_wait_nohang,
            mut handled_key,
            mut saw_event,
        ) = include!("shell_task_impl/step_tick.rs");

        let line_buf = &mut ctx.line_buf;
        let edits = &mut ctx.edits;
        let composer = &mut ctx.composer;
        let tools = &mut ctx.tools;
        let orch_rt = &mut ctx.orch_rt;
        let orch_task = &mut ctx.orch_task;
        let input_task = &mut ctx.input_task;
        let render_task = &mut ctx.render_task;
        let storage_task = &mut ctx.storage_task;
        let storage_ctx = &mut ctx.storage_ctx;

        crate::orchestrator::spawn::observe_shell_phase(
            crate::orchestrator::spawn::SHELL_PHASE_INPUT_V1,
        );
        let (mut prompt_drawn, mut overlay_active) = include!("shell_task_impl/step_input.rs");
        crate::orchestrator::spawn::observe_shell_phase(
            crate::orchestrator::spawn::SHELL_PHASE_RENDER_V1,
        );
        include!("shell_task_impl/step_render.rs");
        crate::orchestrator::spawn::observe_shell_phase(
            crate::orchestrator::spawn::SHELL_PHASE_WAIT_V1,
        );
        let step = include!("shell_task_impl/step_wait.rs");
        crate::orchestrator::spawn::observe_shell_step_exit();
        // Do not sleep over a key the Memo or the files took after the
        // input pass. Use the same immediate continuation as local shell
        // backlog; the usual tick, storage, pointer and render work still
        // run in order.
        if ui::memo::ready_to_edit() || ui::files::keys_wait() {
            kagiroi_rt::permit::ready(())
        } else {
            step
        }
    }
}
