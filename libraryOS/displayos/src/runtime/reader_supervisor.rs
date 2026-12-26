//! One tracked read on either side of a supervisor switch. The child
//! remains blocked on its own stdin with one unread loopback frame.
use crate::orchestrator::spawn;
use abi::supervisor_turn::{Receipt, Request};

#[derive(Default)]
pub(super) struct Session {
    pending: Option<(Request, spawn::SupervisorRead)>,
    prior: Option<Receipt>,
    images: [Option<[u8; 32]>; 2],
    traces: [u64; 8],
    count: usize,
}

impl Session {
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn finished(&self) -> bool {
        self.pending.is_none() && self.count == 8
    }
    pub(super) fn start(&mut self, edge: abi::diagnostic_turn::Request) -> Result<(), u64> {
        self.send(Request {
            edge,
            incoming: false,
        })
    }
    fn send(&mut self, request: Request) -> Result<(), u64> {
        if self.count >= self.traces.len()
            || self.pending.is_some()
            || !request.follows(self.prior.map(|p| p.request))
        {
            return Err(32);
        }
        let handle = spawn::spawn_enqueue_supervisor_read(
            request,
            crate::orchestrator::monotonic_ms().saturating_add(5000),
        )
        .map_err(|_| 33u64)?;
        self.pending = Some((request, handle));
        Ok(())
    }

    pub(super) fn poll(&mut self) -> Result<Option<&'static [u8]>, u64> {
        use spawn::SpawnTrackedResponsePoll as Poll;
        let (request, handle) = self.pending.ok_or(34u64)?;
        let ready = match handle.poll_supervisor() {
            Poll::Pending => return Ok(None),
            Poll::Lost => return Err(35),
            Poll::Ready(row) => row,
        };
        self.pending = None;
        let r = ready.response;
        let row = ready.supervisor.ok_or(36u64)?;
        if ready.handle.trace_id() != handle.trace_id()
            || row.trace != handle.trace_id()
            || row.request != request
            || r.status != abi::spawn::SPAWN_RESP_STATUS_OK
            || r.reason != abi::spawn::SPAWN_REASON_NONE
            || r.cap_count != 0
            || row.sequence != r.req_seq
            || row.endpoint != r.pid
            || row.pid != libos_common::spawn_policy::ORCHESTRATOROS_PID
            || !row.follows(self.prior)
            || self.traces.contains(&row.trace)
            || self.images[usize::from(row.image - 1)].is_some_and(|code| code != row.code)
            || !crate::trace::klog2::emit_supervisor_image(row)
        {
            return Err(37);
        }
        self.images[usize::from(row.image - 1)] = Some(row.code);
        self.traces[self.count] = row.trace;
        self.count += 1;
        self.prior = Some(row);
        if request.incoming {
            Ok(Some(b"continue\n"))
        } else {
            self.send(Request {
                incoming: true,
                ..request
            })?;
            Ok(None)
        }
    }
}
