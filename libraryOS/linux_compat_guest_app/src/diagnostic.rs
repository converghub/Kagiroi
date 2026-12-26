//! Bounded, allocation-free failed-run diagnostics. Numeric retained state
//! only; this line cannot grant admission or change the resident failure hold.
use core::fmt::{self, Write};

pub(crate) struct FailureLine {
    bytes: [u8; 384],
    len: usize,
}

impl FailureLine {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Write for FailureLine {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.len.checked_add(text.len()).ok_or(fmt::Error)?;
        let destination = self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?;
        destination.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

pub(crate) fn format_failure(error: i64, data: [u64; 5]) -> Result<FailureLine, fmt::Error> {
    let mut line = FailureLine {
        bytes: [0; 384],
        len: 0,
    };
    writeln!(
        &mut line,
        "[LINUX_COMPAT_GUEST] failure_diagnostic error={} phase={:#x} waitset={:#x} reserved={:#x} event={:#x} sequence={:#x} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
        // Slot 2 remains reserved zero even if a future caller supplies data;
        // never expose a private handoff observation through that slot.
        error,
        data[0],
        data[1],
        0u64,
        data[3],
        data[4],
    )?;
    Ok(line)
}

/// Compact terminal coordinates. No address, descriptor contents, or workspace data.
pub(crate) fn format_terminal_detail(
    queue_phase: u64,
    channel_errno: i32,
    lifecycle: (isize, u64),
    image: Option<(u8, u8, i32, u32)>,
) -> Result<FailureLine, fmt::Error> {
    let mut line = FailureLine {
        bytes: [0; 384],
        len: 0,
    };
    let (phase, reason, errno, pid) = image.unwrap_or((255, 255, 0, 0));
    writeln!(
        &mut line,
        "LCQ2 {:x} {} {:x} {:x} {} {} ack={} failed_call={} errno={}",
        queue_phase,
        channel_errno,
        phase,
        reason,
        errno,
        pid,
        lifecycle.0,
        lifecycle.1 >> 32,
        lifecycle.1 as u32 as i32
    )?;
    Ok(line)
}
