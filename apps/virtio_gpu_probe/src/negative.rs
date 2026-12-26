//! One exact guard-directed request after actual ARM. No positive GPU response.
use super::command::{Command, Error, Io};
impl<I: Io> Command<I> {
    pub(crate) fn publish_negative_after_arm(
        &mut self,
        guard: u64,
        deadline: u64,
    ) -> Result<(), Error> {
        if self.scanout_attempted {
            return Err(Error::Replay);
        }
        if self.data.mode != abi::gpu_arm::Mode::NegativeFaultClose
            || guard == 0
            || guard % 4096 != 0
            || self
                .data
                .ram_iova
                .checked_add(u64::from(self.data.ram_pages) * 4096)
                .is_none_or(|end| guard >= self.data.ram_iova && guard < end)
        {
            return Err(Error::Shape);
        }
        let q = self.prepared.queues[0];
        if q.id != 0
            || q.ram_offset != 0
            || q.layout.response + 408 > q.layout.byte_len
            || q.notify_offset
                .checked_add(2)
                .is_none_or(|n| n > u64::from(self.data.notify_len))
        {
            return Err(Error::Shape);
        }
        let start = self.io.now_ms().map_err(|_| Error::Clock)?;
        if start >= deadline {
            return Err(Error::Deadline);
        }
        if self.read::<2>(q.layout.avail + 2) != [0; 2]
            || self.read::<2>(q.layout.used + 2) != [0; 2]
            || self.io.read8(20) != 15
            || self.io.read8(21) != self.prepared.config_generation
        {
            return Err(Error::Device);
        }
        self.scanout_attempted = true; // Consume before descriptor/avail/notify; never reset.
        let request = self
            .data
            .ram_iova
            .checked_add(q.layout.request)
            .ok_or(Error::Shape)?;
        self.write(0, &request.to_le_bytes());
        self.write(8, &24u32.to_le_bytes());
        self.write(12, &1u16.to_le_bytes());
        self.write(14, &1u16.to_le_bytes());
        self.write(16, &guard.to_le_bytes());
        // Deliberately undersized negative response: bound the attempted
        // writeback to one byte. This is not a valid GET response/completion.
        // The actual fault count still comes from the parent's retained audit.
        self.write(24, &1u32.to_le_bytes());
        self.write(28, &2u16.to_le_bytes());
        self.write(30, &0u16.to_le_bytes());
        self.write(q.layout.request, &0x100u32.to_le_bytes());
        self.write(q.layout.request + 4, &1u32.to_le_bytes());
        self.write(q.layout.request + 8, &self.data.spawn_seq.to_le_bytes());
        self.write(q.layout.request + 16, &[0; 8]);
        self.write(q.layout.avail + 4, &0u16.to_le_bytes());
        let before = self.io.now_ms().map_err(|_| Error::Clock)?;
        if before < start {
            return Err(Error::Clock);
        }
        if before >= deadline {
            return Err(Error::Deadline);
        }
        self.io.barrier();
        self.write(q.layout.avail + 2, &1u16.to_le_bytes());
        self.io.barrier();
        self.io
            .notify16(u64::from(self.data.notify) + q.notify_offset, q.id);
        Ok(()) // Only one attempt; actual parent Kernel fault and close are separate.
    }
}
