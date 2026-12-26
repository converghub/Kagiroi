//! Dispatch TLS callbacks and DLL entry points on the guest CPU. Inspection
//! only prepares registers: not even the first DllMain instruction runs until
//! the enclosing session is explicitly started. All callbacks and code share
//! its instruction, ABI, memory and output budgets.
use super::*;
use std::collections::VecDeque;

#[derive(Clone, Copy)]
struct Caller {
    ip: u64,
    sp: u64,
    result: u64,
}

#[derive(Clone, Copy)]
enum After {
    Start,
    Loaded(Caller),
    Stop(u32),
    Rejected(Option<Caller>),
}

enum Event {
    Attach(usize),
    Tls(usize, u64),
    Main(usize, u64),
    Detach,
}

pub(super) struct Transition {
    callbacks: VecDeque<Event>,
    after: After,
    frame: u64,
    initial_count: usize,
    check_result: bool,
}

impl Transition {
    fn attaching(&self) -> bool {
        matches!(self.after, After::Start | After::Loaded(_))
    }
}

impl Windows {
    /// Run TLS callbacks in their array order before each DLL entry. The
    /// program (index zero) has TLS notifications but never a DllMain.
    fn events(&self, order: impl IntoIterator<Item = usize>, attaching: bool) -> VecDeque<Event> {
        let mut events = VecDeque::new();
        for i in order {
            let module = &self.catalog.modules[i];
            if i != 0 && attaching {
                events.push_back(Event::Attach(i));
            }
            events.extend(module.callbacks.iter().map(|&ip| Event::Tls(i, ip)));
            if i != 0 {
                if let Some(ip) = module.entry {
                    events.push_back(Event::Main(i, ip));
                }
                if !attaching {
                    events.push_back(Event::Detach);
                }
            }
        }
        events
    }

    pub(super) fn start(&mut self) -> Result<()> {
        let mut order = self.catalog.order(&[0], &[]);
        order.push(0);
        let action = self.advance(Transition {
            callbacks: self.events(order, true),
            after: After::Start,
            frame: STACK_TOP - 40,
            initial_count: 0,
            check_result: false,
        })?;
        let Action::Return(rax) = action else {
            return Err("invalid PE start".into());
        };
        cpu::set_reg(0, rax);
        Ok(())
    }

    pub(super) fn activate(&mut self, sp: u64, roots: &[usize], result: u64) -> Result<Action> {
        let order = self.catalog.order(roots, &self.active);
        if order.is_empty() {
            return self.complete(sp, result);
        }
        check(
            self.pending.is_none(),
            "loading a new DLL inside a module callback is unsupported",
        )?;
        // A failed module's initial writable data is no longer pristine.
        // Do not re-enter a partly initialized DLL in this session.
        if order.iter().any(|m| self.retired.contains(m)) {
            return self.fail(sp, 1114);
        }
        let frame = (sp & !15).checked_sub(40).ok_or(LAYOUT)?;
        check(
            frame >= self.stack_base && sp <= STACK_TOP - 8,
            "invalid DLL call stack",
        )?;
        self.advance(Transition {
            callbacks: self.events(order, true),
            after: After::Loaded(Caller {
                ip: qword(sp)?,
                sp: sp + 8,
                result,
            }),
            frame,
            initial_count: self.active.len(),
            check_result: false,
        })
    }

    pub(super) fn stop(&mut self, status: u32) -> Result<Action> {
        check(
            self.pending.is_none(),
            "unexpected process exit inside a module callback",
        )?;
        self.advance(Transition {
            callbacks: self.events(self.active.iter().rev().copied().chain([0]), false),
            after: After::Stop(status),
            frame: STACK_TOP - 40,
            initial_count: 0,
            check_result: false,
        })
    }

    pub(super) fn returned(&mut self, sp: u64) -> Result<Action> {
        let mut plan = self
            .pending
            .take()
            .ok_or("unexpected module callback return")?;
        check(sp == plan.frame + 8, "unbalanced DLL call stack")?;
        if plan.check_result && cpu::reg(0) as u32 == 0 {
            // Only undo this call's new attachments. Existing dependencies
            // stay available to the calling program.
            let added = &self.active[plan.initial_count..];
            self.retired.extend(added.iter().copied());
            plan.callbacks = self.events(added.iter().rev().copied(), false);
            plan.after = After::Rejected(match plan.after {
                After::Loaded(caller) => Some(caller),
                _ => None,
            });
        }
        self.advance(plan)
    }

    fn advance(&mut self, mut plan: Transition) -> Result<Action> {
        while let Some(event) = plan.callbacks.pop_front() {
            let (index, ip, tls) = match event {
                Event::Attach(i) => {
                    self.active.push(i);
                    continue;
                }
                Event::Detach => {
                    self.active.pop();
                    continue;
                }
                Event::Tls(i, ip) => (i, ip, true),
                Event::Main(i, ip) => (i, ip, false),
            };
            let module = &self.catalog.modules[index];
            plan.check_result = !tls && plan.attaching();
            // Windows x64 uses 32 bytes of shadow space above the return PC.
            // TLS callbacks are void and always receive a NULL reserved arg.
            let reserved = match plan.after {
                After::Start | After::Stop(_) if !tls => STACK_TOP - 8,
                _ => 0,
            };
            write(plan.frame, &[0; 40])?;
            store(plan.frame, DLL_RETURN)?;
            cpu::set_reg(1, module.base);
            cpu::set_reg(2, u64::from(plan.attaching()));
            cpu::set_reg(8, reserved);
            cpu::set_reg(4, plan.frame);
            cpu::set_reg(16, ip);
            self.pending = Some(plan);
            return Ok(Action::Return(0));
        }
        match plan.after {
            After::Start => {
                store(STACK_TOP - 40, CALLS)?;
                for reg in [1, 2, 8, 9] {
                    cpu::set_reg(reg, 0);
                }
                cpu::set_reg(4, STACK_TOP - 40);
                cpu::set_reg(16, self.catalog.modules[0].entry.ok_or(LAYOUT)?);
                self.error = 0;
                Ok(Action::Return(0))
            }
            After::Loaded(caller) | After::Rejected(Some(caller)) => {
                cpu::set_reg(16, caller.ip);
                cpu::set_reg(4, caller.sp);
                if matches!(plan.after, After::Rejected(_)) {
                    self.error = 1114; // ERROR_DLL_INIT_FAILED
                    return Ok(Action::Return(0));
                }
                Ok(Action::Return(caller.result))
            }
            After::Rejected(None) => Err("DLL_PROCESS_ATTACH failed".into()),
            After::Stop(status) => {
                check(
                    !self.text.split(1) && !self.text.split(2),
                    "incomplete UTF-16 console output",
                )?;
                Ok(Action::Exit(status))
            }
        }
    }
}
