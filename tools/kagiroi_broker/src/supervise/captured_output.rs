//! Periodic accounting of the two caller-opened spool files. This asks the
//! existing supervisor to stop; sampling/TERM grace are not a hard disk quota.
use super::*;
use serde::Serialize;

pub const MAX_CAPTURE_BYTES: u64 = 32 << 20;
#[derive(Clone, Debug, Serialize)]
pub struct CapturedOutputObservation {
    pub schema: &'static str,
    pub limit_bytes: u64,
    pub samples: u64,
    pub max_observed_bytes: u64,
    pub limit_exceeded: bool,
    pub io_error: Option<String>,
    pub nominal_poll_interval_ms: u64,
    pub hard_quota: bool,
    pub unobserved_growth_between_samples: bool,
}
type Identity = (u64, u64, u64, u32, u32);
fn identity(file: &File) -> io::Result<(Identity, u64)> {
    let m = file.metadata()?;
    if !m.is_file()
        || m.nlink() > 1
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
    {
        return Err(io::Error::other("captured_output_file_not_private_regular"));
    }
    Ok(((m.dev(), m.ino(), m.nlink(), m.mode(), m.uid()), m.len()))
}
pub(super) struct Watch {
    stdout: File,
    stderr: File,
    identities: [Identity; 2],
    observation: CapturedOutputObservation,
}
impl Watch {
    pub(super) fn new(stdout: Option<&File>, stderr: &File, limit: u64) -> io::Result<Self> {
        if !(1..=MAX_CAPTURE_BYTES).contains(&limit) {
            return Err(io::Error::other("captured_output_limit_invalid"));
        }
        let stdout = stdout.ok_or_else(|| io::Error::other("captured_output_stdout_required"))?;
        let a = identity(stdout)?;
        let b = identity(stderr)?;
        if a.1 != 0 || b.1 != 0 || (a.0.0, a.0.1) == (b.0.0, b.0.1) {
            return Err(io::Error::other(
                "captured_output_fresh_distinct_files_required",
            ));
        }
        let mut result = Self {
            stdout: stdout.try_clone()?,
            stderr: stderr.try_clone()?,
            identities: [a.0, b.0],
            observation: CapturedOutputObservation {
                schema: "kagiroi.native_captured_output_observation.v1",
                limit_bytes: limit,
                samples: 0,
                max_observed_bytes: 0,
                limit_exceeded: false,
                io_error: None,
                nominal_poll_interval_ms: POLL.as_millis() as u64,
                hard_quota: false,
                unobserved_growth_between_samples: true,
            },
        };
        result.sample();
        if result.stop_requested() {
            return Err(io::Error::other("captured_output_changed_during_prepare"));
        }
        Ok(result)
    }
    fn bytes(&self) -> io::Result<u64> {
        let a = identity(&self.stdout)?;
        let b = identity(&self.stderr)?;
        if [a.0, b.0] != self.identities {
            return Err(io::Error::other("captured_output_file_identity_changed"));
        }
        a.1.checked_add(b.1)
            .ok_or_else(|| io::Error::other("captured_output_size_overflow"))
    }
    pub(super) fn before_exec(&self) -> io::Result<()> {
        if self.bytes()? != 0 {
            return Err(io::Error::other("captured_output_changed_before_exec"));
        }
        Ok(())
    }
    pub(super) fn sample(&mut self) {
        self.observation.samples = self.observation.samples.saturating_add(1);
        match self.bytes() {
            Ok(bytes) => {
                self.observation.max_observed_bytes =
                    self.observation.max_observed_bytes.max(bytes);
                self.observation.limit_exceeded |= bytes > self.observation.limit_bytes;
            }
            Err(error) => {
                self.observation
                    .io_error
                    .get_or_insert_with(|| error.to_string());
            }
        }
    }
    pub(super) fn stop_requested(&self) -> bool {
        self.observation.limit_exceeded || self.observation.io_error.is_some()
    }
    pub(super) fn record(&self) -> CapturedOutputObservation {
        self.observation.clone()
    }
}
