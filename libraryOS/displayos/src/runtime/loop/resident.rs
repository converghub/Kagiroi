//! The sole driver retains the runner, one permit, and the existing shell
//! context. The processing of a complete input/render/wait step belongs to
//! one selected image. Neither boot nor a wait boundary can be repeated.
use super::{ShellCtx, ShellTask};
use crate::runtime::{reader_stream::glass::Ticket, run_job::display_trial};
use crate::shell::line_edit::ResidentInput;
use abi::klog2::KlogDisplayImageV1 as Row;
use ioos::kex::load_receipt::{LoadReceipt, PairedLoadReceipt};
use kagiroi_rt::permit::{Hooks, Permit, Step, Task};
use sha2::{Digest, Sha256};

#[used]
static mut DAWN_PAIR_RECEIPT: PairedLoadReceipt = PairedLoadReceipt::EMPTY;

pub(crate) fn loaded(pid: u32, address: u64, bytes: u64) -> Option<LoadReceipt> {
    // SAFETY: initialized once before either entry runs. Neither link writes it.
    let both = unsafe { core::ptr::read_volatile(&raw const DAWN_PAIR_RECEIPT) };
    both.covering(pid, address, bytes)
}

struct Call<'step, 'driver> {
    driver: &'step mut Driver,
    hooks: &'step mut Hooks<'driver>,
    permit: Option<Permit>,
    output: Option<Step<()>>,
}

pub(super) struct Driver {
    next: bool,
    step: u64,
    outgoing: Option<(Ticket, Row, ResidentInput)>,
}
impl Driver {
    pub(super) fn new() -> Self {
        assert!(libos_common::resident::ready(), "display pair entry check");
        Self {
            next: false,
            step: 0,
            outgoing: None,
        }
    }

    /// The source step consumes the typed prefix. The next step must
    /// complete in the other link before the host sends the suffix.
    fn boundary(&mut self, ctx: &ShellCtx) {
        self.step = self.step.saturating_add(1);
        let old = self.outgoing.take();
        if self.next && !display_trial::active() {
            self.next = false;
        }
        let draft = ctx.line_buf.get(..ctx.line_len).is_some_and(|s| {
            s.len() == Row::DRAFT.len()
                && s.iter()
                    .copied()
                    .eq(Row::DRAFT.iter().copied().map(char::from))
        });
        if old.is_none() && !draft {
            return;
        }
        let Some(ticket) = display_trial::ticket() else {
            if old.is_some() {
                self.next = false;
            }
            return;
        };
        let observation = draft
            .then(|| observe(ctx, ticket, self.step, old.is_some()))
            .flatten();
        let ok = observation.is_some_and(|(seen, input)| {
            old.is_none_or(|(t, before, saved)| {
                t == ticket && seen.resumes(before) && input == saved
            }) && crate::trace::klog2::emit_display_image(&seen)
        });
        if !ok {
            crate::serial_println!(
                "[display-trial] invalid boundary step={} draft={} row={:?}",
                self.step,
                draft,
                observation.map(|(row, _)| row)
            );
            self.next = false;
            display_trial::finish(ticket, false);
        } else if old.is_some() {
            if !display_trial::finish(ticket, true) {
                self.next = false
            }
        } else if let Some((seen, input)) = observation {
            self.outgoing = Some((ticket, seen, input));
            self.next = !self.next;
        }
    }
}

impl Task<ShellCtx> for Driver {
    type Out = ();
    fn step(&mut self, ctx: &mut ShellCtx, hooks: &mut Hooks<'_>, permit: Permit) -> Step<()> {
        let next = self.next;
        let mut call = Call {
            driver: self,
            hooks,
            permit: Some(permit),
            output: None,
        };
        // SAFETY: synchronous reborrows. Only this dispatcher owns the
        // context and permit. The compiled library is common to both links.
        let ok = unsafe {
            libos_common::resident::invoke(
                next,
                core::ptr::from_mut(ctx).cast(),
                core::ptr::from_mut(&mut call).cast(),
            )
        };
        assert!(ok && call.permit.is_none(), "display step was not consumed");
        call.output.expect("display step result")
    }
}

/// # Safety
/// Only the dispatcher above supplies these two unique reborrows.
pub(crate) unsafe fn run(ctx: *mut (), call: *mut ()) {
    // SAFETY: the two live objects are disjoint. Hooks never leave this call.
    let (ctx, call) = unsafe {
        (
            &mut *ctx.cast::<ShellCtx>(),
            &mut *call.cast::<Call<'_, '_>>(),
        )
    };
    let permit = call.permit.take().expect("one display permit");
    call.output = Some(ShellTask.step(ctx, call.hooks, permit));
    call.driver.boundary(ctx);
}

fn observe(
    ctx: &ShellCtx,
    ticket: Ticket,
    step: u64,
    incoming: bool,
) -> Option<(Row, ResidentInput)> {
    use crate::ui::{compositor, terminal};
    let (session, terminal_generation) = crate::pty::origin();
    let window = terminal::current_terminal_surface_target_receipt().target_window_id;
    if terminal::active_session() != usize::from(session)
        || !crate::pty::is_open(session, terminal_generation)
        || !compositor::window_open(window)
        || compositor::window_minimized(window)
    {
        return None;
    }
    let bounds = compositor::get_window_rect(window)?;
    let line = ctx.line_buf.get(..ctx.line_len)?;
    let input = ResidentInput::capture(
        line,
        ctx.cursor,
        ctx.line_selection_anchor,
        &ctx.edits,
        &ctx.composer,
    )?;
    let mut draft = Sha256::new();
    for &ch in line {
        draft.update([u8::try_from(ch).ok()?]);
    }
    let pid = kagiroi_rt::process::getpid().ok()?;
    if pid != libos_common::spawn_policy::DISPLAYOS_PID {
        return None;
    }
    unsafe extern "C" {
        static resident_text_start: u8;
        static resident_text_end: u8;
    }
    let base = core::ptr::addr_of!(resident_text_start).addr() as u64;
    let len = (core::ptr::addr_of!(resident_text_end).addr() as u64).checked_sub(base)?;
    let receipt = loaded(pid, base, len)?;
    if receipt.base != base || receipt.file_bytes != len {
        return None;
    }
    let row = Row {
        signed_digest: receipt.signed_digest,
        spawn_seq: receipt.spawn_seq,
        generation: ticket.generation,
        incoming,
        image: libos_common::resident::executing() as u8,
        session,
        job: ticket.job,
        request_seq: ticket.request_seq,
        step,
        nonce: ticket.nonce,
        pid,
        child: ticket.child,
        terminal_generation,
        window,
        focus: compositor::focused_id().unwrap_or_default(),
        rect: [bounds.x, bounds.y, bounds.w, bounds.h],
        length: ctx.line_len.try_into().ok()?,
        cursor: ctx.cursor.try_into().ok()?,
        undo: ctx.edits.undo_steps().try_into().ok()?,
        draft: draft.finalize().into(),
        code: libos_common::resident::text_digest()?,
    };
    Some((row, input))
}
