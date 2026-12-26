//! Receive, verify and publish immutable restriction programs.
use super::call_filter_active::{self as active, State};
use super::filter_program_input::FilterProgramInput;
use super::task_resources::{Registry, Task};
use crate::cap::{call_filter_proof::Program, credential_custody};
use crate::memory::io_copy;
use abi::errno::{EACCES, EINVAL, ESRCH, ESTALE};
use abi::linux_seccomp::{DATA_WORDS, FilterOriginV1, FilterUploadV2, MAX_PROGRAM_BYTES};

/// Captured with the registry locked. No user copy, allocation or decode
/// runs under that lock. Revalidate the owner before each publication.
#[derive(Clone, Copy)]
pub(crate) struct Context {
    origin: FilterOriginV1,
    descriptor: u64,
    root: u64,
    programs: usize,
}

pub(crate) type Restriction = State<Context, DATA_WORDS>;

fn admit<G>(
    context: Context,
    pid: u32,
    state: &Task<Restriction, G>,
    root: u64,
) -> Result<(), isize> {
    let restriction = &state.restriction;
    if context.root != root || context.programs != restriction.filters.programs_len() {
        return Err(-ESTALE);
    }
    let effect = context.origin.effect(context.descriptor);
    active::admit_self_effect(pid, state, root, effect)?;
    if !restriction.no_new_privileges {
        return Err(-EACCES);
    }
    Ok(())
}

fn admitted_draft<G>(
    pid: u32,
    state: &Task<Restriction, G>,
    root: u64,
) -> Result<&FilterProgramInput<Context>, isize> {
    let draft = state.restriction.draft.as_ref().ok_or(-ESTALE)?;
    admit(draft.context, pid, state, root)?;
    Ok(draft)
}

impl<G> Registry<Restriction, G> {
    pub(crate) fn filter_program(&self, pid: u32, args: [u64; 6]) -> Result<isize, isize> {
        let current = || -> Result<u64, isize> {
            credential_custody::check_live_scope(pid)?;
            Ok(active::judged_root(pid))
        };
        match FilterUploadV2::decode(args).ok_or(-EINVAL)? {
            FilterUploadV2::Begin {
                origin,
                descriptor,
                bytes,
            } => {
                let root = current()?;
                let context = {
                    let states = self.lock();
                    let state = states.get(&pid).ok_or(-ESRCH)?;
                    let context = Context {
                        origin,
                        descriptor,
                        root,
                        programs: state.restriction.filters.programs_len(),
                    };
                    admit(context, pid, state, root)?;
                    context
                };
                let draft = FilterProgramInput::new(context, bytes, MAX_PROGRAM_BYTES)?;
                let token = draft.token();
                let root = current()?;
                let mut states = self.lock();
                let state = states.get_mut(&pid).ok_or(-ESRCH)?;
                admit(context, pid, state, root)?;
                state.restriction.draft = Some(draft);
                Ok(token as isize)
            }
            FilterUploadV2::Write {
                token,
                offset,
                source,
                len,
            } => {
                let root = current()?;
                {
                    let states = self.lock();
                    let state = states.get(&pid).ok_or(-ESRCH)?;
                    admitted_draft(pid, state, root)?.can_write(token, offset, len)?;
                }
                let mut bytes = [0; abi::proc_self::FILTER_PROGRAM_CHUNK_V2];
                let bytes = &mut bytes[..len];
                io_copy::read_current(abi::syscall::SYS_EXO_PROC_SELF_V1, source, bytes)?;
                let root = current()?;
                let mut states = self.lock();
                let state = states.get_mut(&pid).ok_or(-ESRCH)?;
                admitted_draft(pid, state, root)?;
                let draft = state.restriction.draft.as_mut().ok_or(-ESTALE)?;
                draft.write(token, offset, bytes)?;
                Ok(0)
            }
            FilterUploadV2::Commit(token) => self.commit_program(pid, token, current),
            FilterUploadV2::Abort(token) => {
                let mut states = self.lock();
                let state = states.get_mut(&pid).ok_or(-ESRCH)?;
                let draft = &mut state.restriction.draft;
                if draft.as_ref().is_some_and(|d| d.token() == token) {
                    *draft = None;
                }
                Ok(0)
            }
        }
    }

    fn commit_program(
        &self,
        pid: u32,
        token: u64,
        current: impl Fn() -> Result<u64, isize>,
    ) -> Result<isize, isize> {
        let root = current()?;
        let draft = {
            let mut states = self.lock();
            let state = states.get_mut(&pid).ok_or(-ESRCH)?;
            let draft = admitted_draft(pid, state, root)?;
            if draft.token() != token || !draft.complete() {
                return Err(-ESTALE);
            }
            state.restriction.draft.take().ok_or(-ESTALE)?
        };
        let context = draft.context;
        let program = Program::decode(&draft.into_bytes()).ok_or(-EINVAL)?;
        let root = current()?;
        let mut states = self.lock();
        let state = states.get(&pid).ok_or(-ESRCH)?;
        admit(context, pid, state, root)?;
        let sync = context.origin.synchronized();
        if let Some(diverged) = active::append_program(&mut states, pid, program, sync)? {
            return isize::try_from(diverged).map_err(|_| -ESRCH);
        }
        drop(states);
        crate::storage::boot_view_runtime::revoke_address_space(pid);
        Ok(0)
    }
}
