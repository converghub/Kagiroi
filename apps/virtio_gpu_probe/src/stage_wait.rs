//! Read-only wait for the creator's known close, followed by an independent
//! Kernel self query. This never authorizes submission or DMA activation.
use libos_common::virtio::gpu_probe::{
    ExecutionDataV3,
    stage::{self, ClosedObservationV1, StageReadV2, WORDS},
};
const WAIT_BUDGET_MS: u64 = 10_000;
const MAX_POLLS: usize = 1000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Clock,
    Deadline,
    Snapshot,
    Park,
    ProjectionStillPresent,
}
pub(crate) trait Io {
    fn now_ms(&mut self) -> Result<u64, Error>;
    fn snapshot(&mut self) -> (u64, [u64; WORDS], u64);
    fn park_ms(&mut self, ms: u64) -> Result<(), Error>;
    fn query_projection(&mut self, generation: u64) -> isize;
    fn observed_armed(
        &mut self,
        data: &ExecutionDataV3,
        nonce: u64,
        guard_iova: u64,
        deadline: u64,
    ) -> Result<(), Error>;
}
pub(crate) fn wait_for_close(
    io: &mut impl Io,
    data: &ExecutionDataV3,
    projection: u64,
) -> Result<ClosedObservationV1, Error> {
    if !data.canonical() || projection == 0 {
        return Err(Error::Snapshot);
    }
    let mut previous = io.now_ms()?;
    let mut armed_nonce: Option<u64> = None;
    let deadline = previous.checked_add(WAIT_BUDGET_MS).ok_or(Error::Clock)?;
    for _ in 0..MAX_POLLS {
        let now = io.now_ms()?;
        if now < previous {
            return Err(Error::Clock);
        }
        previous = now;
        if now >= deadline {
            return Err(Error::Deadline);
        }
        let (before, words, after) = io.snapshot();
        let observed = stage::classify_stage_v2(before, &words, after, data, projection);
        let after_read = io.now_ms()?;
        if after_read < previous {
            return Err(Error::Clock);
        }
        previous = after_read;
        if after_read >= deadline {
            return Err(Error::Deadline);
        }
        match observed {
            StageReadV2::Invalid => return Err(Error::Snapshot),
            StageReadV2::Armed { nonce, guard_iova } => {
                if let Some(old) = armed_nonce {
                    if old != nonce {
                        return Err(Error::Snapshot);
                    }
                } else {
                    armed_nonce = Some(nonce);
                    io.observed_armed(data, nonce, guard_iova, deadline)?;
                }
                let callback_end = io.now_ms()?;
                if callback_end < previous {
                    return Err(Error::Clock);
                }
                previous = callback_end;
                if callback_end >= deadline {
                    return Err(Error::Deadline);
                }
                io.park_ms((deadline - callback_end).min(10))?;
            }
            StageReadV2::Closed { nonce } => {
                if data.mode.has_mapped_command() && armed_nonce != Some(nonce) {
                    return Err(Error::Snapshot);
                }

                let status = io.query_projection(projection);
                let now = io.now_ms()?;
                if now < previous {
                    return Err(Error::Clock);
                }
                if now >= deadline {
                    return Err(Error::Deadline);
                }
                if status != -abi::errno::EPERM {
                    return Err(Error::ProjectionStillPresent);
                }
                return Ok(ClosedObservationV1 {
                    pid: data.pid,
                    spawn_seq: data.spawn_seq,
                    spawn_trace: data.spawn_trace,
                    projection_generation: projection,
                    nonce,
                    query_status: status as i32,
                });
            }
            StageReadV2::Waiting | StageReadV2::Pending => {
                io.park_ms((deadline - after_read).min(10))?
            }
        }
    }
    Err(Error::Deadline)
}

pub(crate) fn snapshot_atomic(
    page: &[core::sync::atomic::AtomicU64; WORDS],
) -> (u64, [u64; WORDS], u64) {
    use core::sync::atomic::{Ordering, fence};
    let before = page[0].load(Ordering::Acquire);
    let mut words = [0; WORDS];
    for (value, word) in words.iter_mut().zip(page) {
        *value = word.load(Ordering::Relaxed);
    }
    fence(Ordering::Acquire);
    (before, words, page[0].load(Ordering::Acquire))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};
    use libos_common::virtio::gpu_probe::stage::StageV2;
    fn data() -> ExecutionDataV3 {
        ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::CpuClose,
            pid: 0x1701,
            endpoint: 24,
            endpoint_resource: 0xf0000002,
            endpoint_incarnation: 2,
            mmio_len: 16384,
            ram_iova: 0x40000000,
            ram_pages: 1024,
            common: 0,
            notify: 4096,
            notify_len: 4096,
            notify_multiplier: 4,
            isr: 8192,
            device: 12288,
            device_len: 16,
            spawn_trace: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 1,
            spawn_seq: 2,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        }
    }
    struct Model {
        now: u64,
        reads: usize,
        parks: usize,
        queries: usize,
        mode: u8,
        page: [AtomicU64; WORDS],
    }
    impl Model {
        fn new(mode: u8) -> Self {
            Self {
                now: 1000,
                reads: 0,
                parks: 0,
                queries: 0,
                mode,
                page: core::array::from_fn(|_| AtomicU64::new(0)),
            }
        }
    }
    impl Io for Model {
        fn observed_armed(
            &mut self,
            _: &ExecutionDataV3,
            _: u64,
            _: u64,
            _: u64,
        ) -> Result<(), Error> {
            Ok(())
        }

        fn now_ms(&mut self) -> Result<u64, Error> {
            if self.mode == 1 && self.reads > 0 {
                return Ok(0);
            }
            self.now += 1;
            Ok(self.now)
        }
        fn snapshot(&mut self) -> (u64, [u64; WORDS], u64) {
            self.reads += 1;
            let closed = self.parks >= 2 && self.mode != 2;
            let message = StageV2 {
                guard_iova: 0,
                data: data(),
                nonce: if closed { 71 } else { 0 },
                projection_generation: if closed { 7 } else { 0 },
            };
            for (word, value) in self.page.iter().zip(message.encode()) {
                word.store(value, Ordering::Relaxed);
            }
            if self.mode == 3 {
                self.page[0].store(4, Ordering::Release);
            }
            if self.mode == 4 {
                self.now += 10_000;
            }
            snapshot_atomic(&self.page)
        }
        fn park_ms(&mut self, ms: u64) -> Result<(), Error> {
            assert!(ms <= 10 && ms > 0);
            self.parks += 1;
            self.now += ms;
            if self.mode == 5 {
                Err(Error::Park)
            } else {
                Ok(())
            }
        }
        fn query_projection(&mut self, generation: u64) -> isize {
            assert_eq!(generation, 7);
            self.queries += 1;
            if self.mode == 6 {
                0
            } else {
                -abi::errno::EPERM
            }
        }
    }
    #[test]
    fn actual_wait_loop_reads_closed_snapshot_then_queries_exact_projection_once() {
        let mut io = Model::new(0);
        let result = wait_for_close(&mut io, &data(), 7).unwrap();
        assert!(result.canonical());
        assert_eq!((io.parks, io.queries), (2, 1));
        assert_eq!(result.nonce, 71);
    }
    #[test]
    fn waits_do_not_turn_clock_loss_timeout_partial_or_missing_unproject_into_success() {
        for (mode, error) in [
            (1, Error::Clock),
            (2, Error::Deadline),
            (3, Error::Snapshot),
            (4, Error::Deadline),
            (5, Error::Park),
            (6, Error::ProjectionStillPresent),
        ] {
            let mut io = Model::new(mode);
            assert_eq!(wait_for_close(&mut io, &data(), 7), Err(error));
            assert!(io.reads <= 1000);
            assert_eq!(io.queries, usize::from(mode == 6));
        }
    }
}
