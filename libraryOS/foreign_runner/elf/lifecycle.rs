//! Callbacks execute on the guest CPU under the ordinary instruction and
//! ABI budgets. Inspection only prepares the first frame, never resumes it.
use super::*;

const FINISH: u64 = CALLS + 8;
const RESOLVED: u64 = CALLS + 32;
const BAD_CALL: &str = "unexpected ELF callback";

#[derive(Default)]
pub(super) struct Plan {
    pub indirect: Option<ifunc::Pass>,
    pub initializers: Vec<u64>,
    pub finalizers: Vec<u64>,
    pub resolver: tls::Resolver,
}

struct Chain {
    // Keep the validated count independent of writable guest stack words.
    // Finalizers receive no startup arguments.
    argc: Option<u64>,
    resume: u64,
    sp: u64,
    pending: std::vec::IntoIter<u64>,
}

pub(super) struct Lifecycle {
    active: Option<Chain>,
    indirect: Option<ifunc::Pass>,
    finalizers: Vec<u64>,
    resolver: tls::Resolver,
}

impl Plan {
    pub fn prepare(self, entry: u64, argc: u64) -> Result<Lifecycle> {
        let mut lifecycle = Lifecycle {
            active: None,
            indirect: self.indirect,
            finalizers: self.finalizers,
            resolver: self.resolver,
        };
        if self.initializers.is_empty() && !lifecycle.resolving() {
            cpu::set_reg(2, lifecycle.finish_pointer());
        } else {
            check(
                cpu::entry_ok(),
                "invalid x86-64 entry instruction or branch",
            )?;
            lifecycle.active = Some(Chain {
                argc: Some(argc),
                resume: entry,
                sp: cpu::reg(4),
                pending: self.initializers.into_iter(),
            });
            lifecycle.advance()?;
        }
        Ok(lifecycle)
    }
}

// A virtual function call must have a readable return slot and an actual
// guest instruction to return to. No hook can return directly to another.
fn caller() -> Result<(u64, u64)> {
    let sp = pointer(4)?;
    let pc = qword(sp)?;
    region(pc, 1)?;
    cpu::set_reg(16, pc);
    check(cpu::entry_ok(), "invalid ELF callback return address")?;
    Ok((sp + 8, pc))
}

impl Lifecycle {
    pub fn resolving(&self) -> bool {
        self.indirect.is_some()
    }

    fn finish_pointer(&self) -> u64 {
        if self.finalizers.is_empty() {
            0
        } else {
            FINISH
        }
    }

    fn advance(&mut self) -> Result<()> {
        let chain = self.active.as_mut().ok_or(BAD_CALL)?;
        let sp = chain.sp;
        if let Some(pass) = &self.indirect {
            store(sp - 8, RESOLVED)?;
            cpu::set_reg(4, sp - 8);
            for reg in [0, 2, 6, 7] {
                cpu::set_reg(reg, 0);
            }
            cpu::set_reg(16, pass.address());
        } else if let Some(address) = chain.pending.next() {
            store(sp - 8, CALLS)?;
            cpu::set_reg(4, sp - 8);
            if let Some(argc) = chain.argc {
                cpu::set_reg(7, argc);
                cpu::set_reg(6, sp + 8); // argv
                cpu::set_reg(2, sp + 8 * (argc + 2)); // envp
            }
            cpu::set_reg(16, address);
            check(cpu::entry_ok(), "invalid ELF initializer or finalizer")?;
        } else {
            cpu::set_reg(4, sp);
            cpu::set_reg(16, chain.resume);
            if chain.argc.is_some() {
                cpu::set_reg(7, 0);
                cpu::set_reg(6, 0);
                // AMD64 process startup exposes rtld_fini in %rdx. Only a
                // caller that invokes it gets cleanup. Raw _exit skips it.
                cpu::set_reg(2, self.finish_pointer());
            }
            self.active = None;
        }
        Ok(())
    }

    pub fn resume(&mut self) -> Result<Action> {
        if let Some(pass) = &mut self.indirect {
            check(
                cpu::reg(16) == RESOLVED
                    && self.active.as_ref().is_some_and(|s| cpu::reg(4) == s.sp),
                "unexpected ELF IFUNC return",
            )?;
            if pass.accept(cpu::reg(0))? {
                self.indirect = None;
            }
            self.advance()?;
            return Ok(Action::Return(0));
        }
        match cpu::reg(16) {
            CALLS => {
                check(
                    self.active.as_ref().is_some_and(|s| cpu::reg(4) == s.sp),
                    BAD_CALL,
                )?;
                self.advance()?;
            }
            FINISH => {
                check(
                    self.active.is_none() && !self.finalizers.is_empty(),
                    BAD_CALL,
                )?;
                let (sp, resume) = caller()?;
                self.active = Some(Chain {
                    argc: None,
                    resume,
                    sp,
                    pending: std::mem::take(&mut self.finalizers).into_iter(),
                });
                self.advance()?;
            }
            hook => {
                let value = self.resolver.invoke(hook)?;
                let (sp, _) = caller()?;
                cpu::set_reg(4, sp);
                return Ok(Action::Return(value));
            }
        }
        Ok(Action::Return(0))
    }
}
