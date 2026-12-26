//! The actual exit outcome and the optional process observer coordinates.

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A normal program can return 128+signal as its exit code. Preserve the
/// termination reason independently until the selected ABI projects it.
#[cfg(any(target_arch = "aarch64", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExitReason {
    Exited(i32),
    Signal(u8),
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl From<i32> for ExitReason {
    fn from(code: i32) -> Self {
        Self::Exited(code)
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl ExitReason {
    /// A take and a parent notification must describe the same terminal
    /// event. Keep the full exit argument distinct from a signal number.
    pub(crate) fn child_record(self, pid: u32) -> abi::child_exit::RecordV1 {
        use abi::child_exit::{KIND_EXITED_V1, KIND_KILLED_V1, RecordV1};
        let (kind, status) = match self {
            Self::Exited(code) => (KIND_EXITED_V1, code),
            Self::Signal(signal) => (KIND_KILLED_V1, i32::from(signal)),
        };
        RecordV1 {
            pid,
            kind,
            status,
            reserved: 0,
        }
    }

    pub(crate) fn native(self) -> i32 {
        match self {
            Self::Exited(code) => code,
            Self::Signal(sig) => 128 + i32::from(sig),
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl core::fmt::Display for ExitReason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.native().fmt(f)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExitPayload {
    pub status: i32,
    pub signal: Option<u8>,
    #[cfg(any(kagiroi_linux_personality_active, test))]
    pub parent: u32,
    #[cfg(any(kagiroi_linux_personality_active, test))]
    pub reported_pid: u32,
    #[cfg(any(kagiroi_linux_personality_active, test))]
    pub group: u32,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl From<ExitPayload> for ExitReason {
    fn from(value: ExitPayload) -> Self {
        value.reason()
    }
}

#[cfg(any(target_arch = "aarch64", test))]
impl ExitPayload {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn reason(self) -> ExitReason {
        self.signal
            .map_or(ExitReason::Exited(self.status), ExitReason::Signal)
    }
}
