//! One fixed effect: check one delegated GTK peer, create/seal/send the fixed
//! keymap once, then close BOTH helper-owned senders once. No generic proxy.
use libos_common::mac_graphics_keymap::{OutcomeV1, RawStepV1 as S, RequestV1, StageV1};

#[derive(Clone, Copy)]
pub(crate) struct ContextV1 {
    pub helper_pid: u32,
    pub control_peer_pid: u32,
    pub control_fd: i32,
    pub socket_fd: i32,
}
pub(crate) trait KeymapEffectsV1 {
    fn gtk_peer(&mut self, socket: i32) -> (i64, u32);
    fn create_fixed_keymap(&mut self) -> i64;
    fn write_fixed_keymap(&mut self, fd: i32) -> i64;
    fn add_fixed_seals(&mut self, fd: i32) -> i64;
    fn get_seals(&mut self, fd: i32) -> i64;
    fn send_keymap(&mut self, socket: i32, fd: i32, packet: &[u8; 16]) -> i64;
    fn close_sender(&mut self, fd: i32) -> i64;
}
#[derive(Default)]
pub(crate) struct OnceV1 {
    consumed: bool,
}
impl OnceV1 {
    /// All returns from an attempted effect retain its actual raw result. A
    /// partial/unknown send and EINTR close are never retried or promoted.
    pub(crate) fn execute(
        &mut self,
        request: &RequestV1,
        context: ContextV1,
        effects: &mut impl KeymapEffectsV1,
    ) -> Result<OutcomeV1, ()> {
        if self.consumed {
            return Err(());
        }
        self.consumed = true;
        if !request.valid()
            || !libos_common::mac_graphics_keymap::helper_pid_valid(context.helper_pid)
            || context.control_peer_pid != 2
            || context.control_fd < 0
            || context.socket_fd < 0
            || context.control_fd == context.socket_fd
        {
            return Err(());
        }
        let packet = request.packet().ok_or(())?;
        let mut outcome = OutcomeV1::new(
            request,
            context.helper_pid,
            context.control_fd,
            context.socket_fd,
        );
        let (raw, pid) = effects.gtk_peer(context.socket_fd);
        outcome.observe(S::Peer, raw);
        outcome.gtk_peer_pid = pid;
        let mut failure = None;
        if raw != 0 || pid != request.gtk_pid {
            failure = Some(StageV1::Peer);
        }
        if failure.is_none() {
            let raw = effects.create_fixed_keymap();
            outcome.observe(S::Create, raw);
            if raw >= 0
                && raw <= i32::MAX as i64
                && raw != i64::from(context.socket_fd)
                && raw != i64::from(context.control_fd)
            {
                outcome.keymap_fd = raw as i32;
            } else {
                failure = Some(StageV1::Create);
            }
        }
        if failure.is_none() {
            let raw = effects.write_fixed_keymap(outcome.keymap_fd);
            outcome.observe(S::Write, raw);
            if raw != i64::from(request.keymap_len) {
                failure = Some(StageV1::Write);
            }
        }
        if failure.is_none() {
            let raw = effects.add_fixed_seals(outcome.keymap_fd);
            outcome.observe(S::AddSeal, raw);
            if raw != 0 {
                failure = Some(StageV1::AddSeal);
            }
        }
        if failure.is_none() {
            let raw = effects.get_seals(outcome.keymap_fd);
            outcome.observe(S::GetSeal, raw);
            if raw != libos_common::mac_graphics_keymap::KEYMAP_SEALS {
                failure = Some(StageV1::GetSeal);
            }
        }
        if failure.is_none() {
            let raw = effects.send_keymap(context.socket_fd, outcome.keymap_fd, &packet);
            outcome.observe(S::Send, raw);
            if raw != 16 {
                failure = Some(StageV1::Send);
            }
        }
        if outcome.keymap_fd >= 0 {
            let raw = effects.close_sender(outcome.keymap_fd);
            outcome.observe(S::CloseKeymap, raw);
            if raw != 0 {
                failure.get_or_insert(StageV1::CloseKeymap);
            }
        }
        let raw = effects.close_sender(context.socket_fd);
        outcome.observe(S::CloseSocket, raw);
        if raw != 0 {
            failure.get_or_insert(StageV1::CloseSocket);
        }
        outcome.stage = failure.unwrap_or(StageV1::Complete);
        Ok(outcome)
    }
}
