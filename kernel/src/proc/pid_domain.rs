//! Retained identifiers in nested execution domains. An SCM record can keep these numbers after
//! task retirement without retaining the task or consulting a recycled slot.
extern crate alloc;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const MAX_DEPTH: u8 = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Numbers {
    Outer(u32),
    Nested(Arc<Number>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Number {
    domain: u64,
    local: u32,
    parent: Numbers,
}

impl Numbers {
    fn extend(self, domain: u64, local: u32) -> Result<Self, isize> {
        Arc::try_new(Number {
            domain,
            local,
            parent: self,
        })
        .map(Self::Nested)
        .map_err(|_| -abi::errno::ENOMEM)
    }

    pub(crate) fn visible(&self, observer: u64) -> u32 {
        let mut next = self;
        loop {
            match next {
                Self::Outer(n) => return if observer == 0 { *n } else { 0 },
                Self::Nested(n) if n.domain == observer => return n.local,
                Self::Nested(n) => next = &n.parent,
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Domain {
    pub(crate) id: u64,
    pub(crate) init: u32,
    depth: u8,
    parent: Option<Arc<Domain>>,
    next_pid: AtomicU32,
    closing: AtomicBool,
}

impl Domain {
    /// Each allocation is monotonic for the lifetime of this namespace. A
    /// failed clone can leave a gap, but never lends that number to another PID.
    fn allocate(&self, outer: u32) -> Result<Numbers, isize> {
        if self.closing.load(Ordering::Acquire) {
            return Err(-abi::errno::ENOMEM);
        }
        let parent = match &self.parent {
            None => Numbers::Outer(outer),
            Some(parent) => parent.allocate(outer)?,
        };
        let n = self
            .next_pid
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < i32::MAX as u32).then_some(n + 1)
            })
            .map_err(|_| -abi::errno::EAGAIN)?;
        parent.extend(self.id, n)
    }

    pub(crate) fn closing(&self) -> bool {
        self.closing.load(Ordering::Acquire) || self.parent.as_ref().is_some_and(|p| p.closing())
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) enum Membership {
    #[default]
    Initial,
    Scoped {
        domain: Arc<Domain>,
        task: Numbers,
        group: Numbers,
    },
}

pub(crate) use abi::linux_entry::SignalRecipient as Recipient;

impl Membership {
    pub(crate) fn selected(&self, scope: u64, pid: u32, leader: u32, target: Recipient) -> bool {
        match target {
            Recipient::Group(number) => {
                number != 0 && pid == leader && self.group_numbers(leader).visible(scope) == number
            }
            Recipient::Thread(number, group) => {
                number != 0
                    && self.task_numbers(pid).visible(scope) == number
                    && group
                        .is_none_or(|g| g != 0 && self.group_numbers(leader).visible(scope) == g)
            }
        }
    }

    pub(crate) fn child(&self, outer: u32, new_domain: Option<u64>) -> Result<Self, isize> {
        let (parent, numbers) = match self {
            Self::Initial => (None, Numbers::Outer(outer)),
            Self::Scoped { domain, .. } => (Some(domain.clone()), domain.allocate(outer)?),
        };
        match new_domain {
            Some(id) => {
                let depth = parent.as_ref().map_or(1, |p| p.depth + 1);
                if depth > MAX_DEPTH {
                    return Err(-abi::errno::ENOSPC);
                }
                let numbers = numbers.extend(id, 1)?;
                let domain = Arc::try_new(Domain {
                    parent,
                    depth,
                    init: outer,
                    id,
                    next_pid: AtomicU32::new(2),
                    closing: AtomicBool::new(false),
                })
                .map_err(|_| -abi::errno::ENOMEM)?;
                Ok(Self::Scoped {
                    domain,
                    task: numbers.clone(),
                    group: numbers,
                })
            }
            None => Ok(match parent {
                None => Self::Initial,
                Some(domain) => Self::Scoped {
                    domain,
                    task: numbers.clone(),
                    group: numbers,
                },
            }),
        }
    }

    pub(crate) fn domain_id(&self) -> u64 {
        match self {
            Self::Initial => 0,
            Self::Scoped { domain, .. } => domain.id,
        }
    }

    pub(crate) fn thread(&self, outer_tid: u32) -> Result<Self, isize> {
        match self {
            Self::Initial => Ok(Self::Initial),
            Self::Scoped { domain, group, .. } => Ok(Self::Scoped {
                domain: domain.clone(),
                task: domain.allocate(outer_tid)?,
                group: group.clone(),
            }),
        }
    }

    pub(crate) fn task_numbers(&self, outer_tid: u32) -> Numbers {
        match self {
            Self::Initial => Numbers::Outer(outer_tid),
            Self::Scoped { task, .. } => task.clone(),
        }
    }

    pub(crate) fn group_numbers(&self, outer_tgid: u32) -> Numbers {
        match self {
            Self::Initial => Numbers::Outer(outer_tgid),
            Self::Scoped { group, .. } => group.clone(),
        }
    }

    pub(crate) fn local_tid(&self, tid: u32) -> u32 {
        self.task_numbers(tid).visible(self.domain_id())
    }

    pub(crate) fn init(&self) -> Option<u32> {
        match self {
            Self::Initial => None,
            Self::Scoped { domain, .. } => Some(domain.init),
        }
    }

    pub(crate) fn closing(&self) -> bool {
        matches!(self, Self::Scoped{domain,..} if domain.closing())
    }

    pub(crate) fn close_if_init(&self) -> bool {
        if let Self::Scoped { domain, task, .. } = self
            && task.visible(domain.id) == 1
        {
            domain.closing.store(true, Ordering::Release);
            return true;
        }
        false
    }
}
