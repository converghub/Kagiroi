//! Current exact QEMU cursorq uses a request-only56 descriptor and used len0.
//! This is queue-consumption data, never a FENCE response or physical input.
use super::command::{Command, Error, Io};
use sha2::{Digest, Sha256};
const RESOURCE: u32 = 2;
const BACKING: u64 = 327680;
impl<I: Io> Command<I> {
    fn cursor_request(
        &mut self,
        op: u32,
        resource: u32,
        x: u32,
        y: u32,
        end: u64,
        clock: &mut u64,
        hash: &mut Sha256,
    ) -> Result<(), Error> {
        let q = self.prepared.queues[1];
        let ordinal = self.cursor_used.checked_add(1).ok_or(Error::Shape)?;
        let now = self.io.now_ms().map_err(|_| Error::Clock)?;
        if now < *clock {
            return Err(Error::Clock);
        }
        *clock = now;
        let deadline = now.checked_add(1000).ok_or(Error::Clock)?.min(end);
        if now >= deadline || ordinal > 3 {
            return Err(Error::Deadline);
        }
        if q.id != 1
            || q.ram_offset != 8192
            || q.notify_offset
                .checked_add(2)
                .is_none_or(|n| n > u64::from(self.data.notify_len))
            || u16::from_le_bytes(self.read::<2>(q.ram_offset + q.layout.used + 2))
                != self.cursor_used
            || u16::from_le_bytes(self.read::<2>(q.ram_offset + q.layout.avail + 2))
                != self.cursor_used
        {
            return Err(Error::Shape);
        }
        let mut request = [0; 56];
        request[..4].copy_from_slice(&op.to_le_bytes());
        for (o, v) in [(28, x), (32, y), (40, resource)] {
            request[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        self.cursor_used = ordinal; // Consumed before the new availability/effect.
        let addr = self
            .data
            .ram_iova
            .checked_add(q.ram_offset)
            .and_then(|n| n.checked_add(q.layout.request))
            .ok_or(Error::Shape)?;
        self.write(q.ram_offset, &addr.to_le_bytes());
        self.write(q.ram_offset + 8, &56u32.to_le_bytes());
        self.write(q.ram_offset + 12, &[0; 4]);
        self.write(q.ram_offset + q.layout.request, &request);
        self.write(
            q.ram_offset + q.layout.avail + 4 + 2 * u64::from((ordinal - 1) % 8),
            &0u16.to_le_bytes(),
        );
        let before = self.io.now_ms().map_err(|_| Error::Clock)?;
        if before < *clock {
            return Err(Error::Clock);
        }
        *clock = before;
        if before >= deadline {
            return Err(Error::Deadline);
        }
        self.io.barrier();
        self.write(q.ram_offset + q.layout.avail + 2, &ordinal.to_le_bytes());
        self.io.barrier();
        self.io
            .notify16(u64::from(self.data.notify) + q.notify_offset, q.id);
        for _ in 0..1000 {
            let now = self.io.now_ms().map_err(|_| Error::Clock)?;
            if now < *clock {
                return Err(Error::Clock);
            }
            *clock = now;
            if now >= deadline {
                return Err(Error::Deadline);
            }
            self.io.barrier();
            let used = u16::from_le_bytes(self.read::<2>(q.ram_offset + q.layout.used + 2));
            if used == ordinal {
                self.io.barrier();
                let slot = q.ram_offset + q.layout.used + 4 + 8 * u64::from((ordinal - 1) % 8);
                if u32::from_le_bytes(self.read::<4>(slot)) != 0
                    || u32::from_le_bytes(self.read::<4>(slot + 4)) != 0
                {
                    return Err(Error::Used);
                }
                if self.io.read8(20) != 15 || self.io.read8(21) != self.prepared.config_generation {
                    return Err(Error::Device);
                }
                let after = self.io.now_ms().map_err(|_| Error::Clock)?;
                if after < *clock {
                    return Err(Error::Clock);
                }
                *clock = after;
                if after >= deadline {
                    return Err(Error::Deadline);
                }
                hash.update(request);
                hash.update(ordinal.to_le_bytes());
                return Ok(());
            }
            if used != ordinal - 1 {
                return Err(Error::Used);
            }
            self.io.park_ms(1).map_err(|_| Error::Clock)?;
        }
        Err(Error::Deadline)
    }
    pub(crate) fn actual_cursor_sequence(
        &mut self,
        end: u64,
        clock: &mut u64,
        control: &mut Sha256,
    ) -> Result<[u8; 32], Error> {
        if self.cursor_used != 0
            || self.used
                != 4 + 2 * libos_common::virtio::gpu_probe::scanout::frame_count(self.data.mode)
        {
            return Err(Error::Replay);
        }
        if BACKING + 16384 > u64::from(self.data.ram_pages) * 4096 {
            return Err(Error::Shape);
        }
        for y in 0..64u64 {
            for x in 0..64u64 {
                let p = if x <= y / 2 && y < 48 {
                    [0xf0, 0xf0, 0xf0, 0xff]
                } else {
                    [0; 4]
                };
                self.write(BACKING + 4 * (y * 64 + x), &p);
            }
        }
        self.io.barrier();
        let mut create = [0; 16];
        for (o, v) in [(0, RESOURCE), (4, 1), (8, 64), (12, 64)] {
            create[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        self.next_fenced(0x101, &create, end, clock, control)?;
        let mut attach = [0; 24];
        attach[..4].copy_from_slice(&RESOURCE.to_le_bytes());
        attach[4..8].copy_from_slice(&1u32.to_le_bytes());
        attach[8..16].copy_from_slice(
            &self
                .data
                .ram_iova
                .checked_add(BACKING)
                .ok_or(Error::Shape)?
                .to_le_bytes(),
        );
        attach[16..20].copy_from_slice(&16384u32.to_le_bytes());
        self.next_fenced(0x106, &attach, end, clock, control)?;
        let mut transfer = [0; 32];
        transfer[8..12].copy_from_slice(&64u32.to_le_bytes());
        transfer[12..16].copy_from_slice(&64u32.to_le_bytes());
        transfer[24..28].copy_from_slice(&RESOURCE.to_le_bytes());
        self.next_fenced(0x105, &transfer, end, clock, control)?;
        let mut hash = Sha256::new();
        self.cursor_request(0x300, RESOURCE, 20, 20, end, clock, &mut hash)?;
        // Current QEMU passes resource_id to qemu_console_set_mouse even for
        // MOVE. Keep it visible; only the final UPDATE uses zero to hide it.
        self.cursor_request(0x301, RESOURCE, 60, 40, end, clock, &mut hash)?;
        self.cursor_request(0x300, 0, 60, 40, end, clock, &mut hash)?;
        let mut resource = [0; 8];
        resource[..4].copy_from_slice(&RESOURCE.to_le_bytes());
        self.next_fenced(0x107, &resource, end, clock, control)?;
        self.next_fenced(0x102, &resource, end, clock, control)?;
        Ok(hash.finalize().into())
    }
}
