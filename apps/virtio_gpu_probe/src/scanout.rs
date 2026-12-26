//! Fixed 2D scanout sequence; every dependent effect waits its actual fence.
use super::command::{Command, Error, Io};
use libos_common::virtio::gpu_probe::scanout::{
    FRAME_INTERVAL_MS, HEIGHT, ScanoutV3, WIDTH, command_count, frame_count,
};
use sha2::{Digest, Sha256};
const BACKING: u64 = 16384;
const PIXEL_BYTES: u64 = WIDTH as u64 * HEIGHT as u64 * 4;
const RESOURCE: u32 = 1;
const PATCH: [u32; 4] = [80, 60, 80, 60];
fn request(op: u32, fence: u64, body: &[u8]) -> ([u8; 64], usize) {
    let mut b = [0; 64];
    b[..4].copy_from_slice(&op.to_le_bytes());
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    b[8..16].copy_from_slice(&fence.to_le_bytes());
    b[24..24 + body.len()].copy_from_slice(body);
    (b, 24 + body.len())
}

#[cfg(test)]
mod tests {
    use super::super::driver::{Io as DeviceIo, Prepared, Queue};
    use super::*;
    struct Model {
        ram: std::vec::Vec<u8>,
        now: u64,
        notifications: u16,
        failure_at: u16,
        paint_reaches_deadline: bool,
        cursor_fault: u8,
        negative_guard: Option<u64>,
        ops: std::vec::Vec<u32>,
    }
    impl DeviceIo for Model {
        fn read8(&mut self, o: u64) -> u8 {
            if o == 20 {
                15
            } else if o == 21 {
                1
            } else {
                0
            }
        }
        fn read16(&mut self, _: u64) -> u16 {
            0
        }
        fn read32(&mut self, _: u64) -> u32 {
            0
        }
        fn write8(&mut self, _: u64, _: u8) {}
        fn write16(&mut self, _: u64, _: u16) {}
        fn write32(&mut self, _: u64, _: u32) {}
        fn clear_ram(&mut self, o: u64, n: u64) {
            self.ram[o as usize..(o + n) as usize].fill(0);
        }
        fn barrier(&mut self) {}
        fn now_ms(&mut self) -> Result<u64, super::super::driver::Error> {
            Ok(self.now)
        }
    }
    impl Io for Model {
        fn ram_read8(&mut self, o: u64) -> u8 {
            if self.paint_reaches_deadline && o == BACKING {
                self.now = 10000;
            }
            self.ram[o as usize]
        }
        fn ram_write8(&mut self, o: u64, b: u8) {
            self.ram[o as usize] = b;
        }
        fn park_ms(&mut self, n: u64) -> Result<(), ()> {
            self.now += n;
            Ok(())
        }
        fn notify16(&mut self, o: u64, v: u16) {
            if v == 1 {
                assert_eq!(o, 4100);
                let layout = libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1::for_split(
                    8, 4096, 1024, 8192,
                )
                .unwrap();
                let n = u16::from_le_bytes(
                    self.ram[8192 + layout.avail as usize + 2..8192 + layout.avail as usize + 4]
                        .try_into()
                        .unwrap(),
                );
                let r = 8192 + layout.request as usize;
                self.ops
                    .push(u32::from_le_bytes(self.ram[r..r + 4].try_into().unwrap()));
                let resource = u32::from_le_bytes(self.ram[r + 40..r + 44].try_into().unwrap());
                assert_eq!(
                    resource,
                    if n < 3 { 2 } else { 0 },
                    "move stays visible; final update hides"
                );
                if self.cursor_fault == 1 {
                    return;
                }
                let slot = 8192 + layout.used as usize + 4 + 8 * ((n - 1) % 8) as usize;
                self.ram[slot..slot + 8].fill(0);
                if self.cursor_fault == 2 {
                    self.ram[slot] = 1;
                }
                if self.cursor_fault == 3 {
                    self.ram[slot + 4] = 1;
                }
                self.ram[8192 + layout.used as usize + 2..8192 + layout.used as usize + 4]
                    .copy_from_slice(&n.to_le_bytes());
                return;
            }
            assert_eq!((o, v), (4096, 0));
            self.notifications += 1;
            let layout = libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1::for_split(
                8, 4096, 1024, 8192,
            )
            .unwrap();
            let n = u16::from_le_bytes(
                self.ram[layout.avail as usize + 2..layout.avail as usize + 4]
                    .try_into()
                    .unwrap(),
            );
            assert_eq!(n, self.notifications);
            let r = layout.request as usize;
            let response = layout.response as usize;
            let op = u32::from_le_bytes(self.ram[r..r + 4].try_into().unwrap());
            self.ops.push(op);
            assert_eq!(
                u64::from_le_bytes(self.ram[0..8].try_into().unwrap()),
                0x40000000 + layout.request
            );
            assert_eq!(
                u64::from_le_bytes(self.ram[16..24].try_into().unwrap()),
                self.negative_guard.unwrap_or(0x40000000 + layout.response)
            );
            if n == self.failure_at {
                return;
            }
            let len = if n == 1 { 408 } else { 24 };
            let kind = if n == 1 { 0x1101u32 } else { 0x1100 };
            self.ram[response..response + 4].copy_from_slice(&kind.to_le_bytes());
            let echoed = self.ram[r + 4..r + 24].to_vec();
            self.ram[response + 4..response + 24].copy_from_slice(&echoed);
            let used = layout.used as usize + 4 + 8 * ((n - 1) % 8) as usize;
            self.ram[used..used + 4].copy_from_slice(&0u32.to_le_bytes());
            self.ram[used + 4..used + 8].copy_from_slice(&(len as u32).to_le_bytes());
            self.ram[layout.used as usize + 2..layout.used as usize + 4]
                .copy_from_slice(&n.to_le_bytes());
        }
    }
    fn command(failure_at: u16) -> Command<Model> {
        let layout =
            libos_common::virtio::gpu_probe::GpuQueueMemoryLayoutV1::for_split(8, 4096, 1024, 8192)
                .unwrap();
        let data = libos_common::virtio::gpu_probe::ExecutionDataV3 {
            mode: abi::gpu_arm::Mode::ScanoutClose,
            pid: 0x1007,
            endpoint: 24,
            endpoint_resource: 0xf0000001,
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
            spawn_trace: (1 << 63) | 7,
            spawn_seq: 7,
            image_digest: [3; 32],
            ram_mapping_generation: 9,
        };
        let prepared = Prepared {
            offered: 3 << 32,
            config_generation: 1,
            ram_mapping_generation: 9,
            queues: core::array::from_fn(|id| Queue {
                id: id as u16,
                ram_offset: id as u64 * 8192,
                notify_offset: id as u64 * 4,
                layout,
            }),
        };
        Command::new(
            Model {
                ram: std::vec![0;800000],
                now: 0,
                notifications: 0,
                failure_at,
                paint_reaches_deadline: false,
                cursor_fault: 0,
                negative_guard: None,
                ops: std::vec![],
            },
            data,
            prepared,
        )
    }
    #[test]
    fn scanout_real_queue_methods_wrap_slots_wait_fences_and_never_repeat_unknown() {
        for failure in [0, 2, 5, 7, 9, 11] {
            let mut c = command(failure);
            c.prepare_before_fence().unwrap();
            c.after_actual_arm(1, 2, 8000).unwrap();
            let result = c.after_mapped_display_info(1, 2, 8000);
            assert_eq!(result.is_ok(), failure == 0);
            let notifies = c.io.notifications;
            assert_eq!(c.after_mapped_display_info(1, 2, 8000), Err(Error::Replay));
            assert_eq!(c.io.notifications, notifies);
            if let Ok(v) = result {
                assert_eq!(v.used, 16);
                assert_eq!(v.cursor_used, 3);
                assert_ne!(v.first_frame, v.second_frame);
                assert_eq!(
                    c.io.ops,
                    [
                        0x100, 0x101, 0x106, 0x103, 0x105, 0x104, 0x105, 0x104, 0x101, 0x106,
                        0x105, 0x300, 0x301, 0x300, 0x107, 0x102, 0x103, 0x107, 0x102
                    ]
                );
                // A second patch changes only its bounded rectangle.
                assert_eq!(
                    &c.io.ram[BACKING as usize..BACKING as usize + 4],
                    &[0x70, 0x30, 0x10, 0xff]
                );
                let p = BACKING as usize + 4 * (60 * WIDTH as usize + 80);
                assert_eq!(&c.io.ram[p..p + 4], &[0xc0, 0x60, 0x20, 0xff]);
            }
        }
    }
    #[test]
    fn negative_actual_publisher_keeps_pre_arm_queue_empty_and_consumes_one_attempt() {
        let mut c = command(1);
        c.data.mode = abi::gpu_arm::Mode::NegativeFaultClose;
        // Device negotiation returns an empty queue; negative mode does not use
        // prepare_before_fence's positive avail publication.
        assert_eq!(c.prepare_before_fence(), Err(Error::Shape));
        assert_eq!(c.io.notifications, 0);
        let q = c.prepared.queues[0];
        assert_eq!(c.read::<2>(q.layout.avail + 2), [0; 2]);
        assert_eq!(c.publish_negative_after_arm(0, 8000), Err(Error::Shape));
        assert_eq!(
            c.publish_negative_after_arm(c.data.ram_iova, 8000),
            Err(Error::Shape)
        );
        // Model response address assertion belongs to positive mode; the exact
        // negative request is inspected before the model returns without DMA.
        c.io.negative_guard = Some(0x20000000);
        c.publish_negative_after_arm(0x20000000, 8000).unwrap();
        assert_eq!(c.read::<8>(16), 0x20000000u64.to_le_bytes());
        assert_eq!(
            c.read::<4>(24),
            1u32.to_le_bytes(),
            "one-byte negative writeback bound"
        );
        assert_eq!(c.io.notifications, 1);
        assert_eq!(
            c.publish_negative_after_arm(0x20000000, 8000),
            Err(Error::Replay)
        );
        assert_eq!(c.io.notifications, 1);
    }
}
fn words(values: &[u32]) -> [u8; 32] {
    let mut b = [0; 32];
    for (n, v) in values.iter().enumerate() {
        b[n * 4..n * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    b
}
impl<I: Io> Command<I> {
    pub(crate) fn next_fenced(
        &mut self,
        op: u32,
        body: &[u8],
        end: u64,
        clock: &mut u64,
        transcript: &mut Sha256,
    ) -> Result<(), Error> {
        let q = self.prepared.queues[0];
        let ordinal = self.used.checked_add(1).ok_or(Error::Shape)?;
        let now = self.io.now_ms().map_err(|_| Error::Clock)?;
        if now < *clock {
            return Err(Error::Clock);
        }
        *clock = now;
        let deadline = now.checked_add(1000).ok_or(Error::Clock)?.min(end);
        if now >= deadline || ordinal > command_count(self.data.mode) {
            return Err(Error::Deadline);
        }
        if u16::from_le_bytes(self.read::<2>(q.layout.used + 2)) != self.used
            || u16::from_le_bytes(self.read::<2>(q.layout.avail + 2)) != self.used
        {
            return Err(Error::Used);
        }
        let fence = self
            .data
            .spawn_seq
            .checked_mul(128)
            .and_then(|n| n.checked_add(u64::from(ordinal)))
            .ok_or(Error::Shape)?;
        let (req, len) = request(op, fence, body);
        // This field is consumed before avail publication; failure never rolls it back.
        self.used = ordinal;
        self.write(q.layout.response, &[0; 24]);
        self.write(q.layout.request, &req[..len]);
        self.write(8, &(len as u32).to_le_bytes());
        self.write(24, &24u32.to_le_bytes());
        self.write(
            q.layout.avail + 4 + 2 * u64::from((ordinal - 1) % 8),
            &0u16.to_le_bytes(),
        );
        self.io.barrier();
        self.write(q.layout.avail + 2, &ordinal.to_le_bytes());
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
            let used = u16::from_le_bytes(self.read::<2>(q.layout.used + 2));
            if used == ordinal {
                self.io.barrier();
                let slot = q.layout.used + 4 + 8 * u64::from((ordinal - 1) % 8);
                if u32::from_le_bytes(self.read::<4>(slot)) != 0
                    || u32::from_le_bytes(self.read::<4>(slot + 4)) != 24
                {
                    return Err(Error::Used);
                }
                let b = self.read::<24>(q.layout.response);
                if b[..4] != 0x1100u32.to_le_bytes()
                    || b[4..8] != 1u32.to_le_bytes()
                    || b[8..16] != fence.to_le_bytes()
                    || b[16..] != [0; 8]
                {
                    return Err(Error::Response);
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
                transcript.update(op.to_le_bytes());
                transcript.update(ordinal.to_le_bytes());
                transcript.update(b);
                return Ok(());
            }
            if used != ordinal - 1 {
                return Err(Error::Used);
            }
            self.io.park_ms(1).map_err(|_| Error::Clock)?;
        }
        Err(Error::Deadline)
    }
    fn paint(&mut self, patch: bool) -> [u8; 32] {
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if patch && !(PATCH[0]..PATCH[0] + PATCH[2]).contains(&x) {
                    continue;
                }
                if patch && !(PATCH[1]..PATCH[1] + PATCH[3]).contains(&y) {
                    continue;
                }
                let pixel = if patch {
                    [0xc0, 0x60, 0x20, 0xff]
                } else if (x / 40 + y / 40) % 2 == 0 {
                    [0x70, 0x30, 0x10, 0xff]
                } else {
                    [0x20, 0x18, 0x10, 0xff]
                };
                self.write(
                    BACKING + 4 * (u64::from(y) * u64::from(WIDTH) + u64::from(x)),
                    &pixel,
                );
            }
        }
        self.io.barrier();
        let mut hash = Sha256::new();
        for n in 0..PIXEL_BYTES {
            hash.update([self.io.ram_read8(BACKING + n)]);
        }
        hash.finalize().into()
    }
    fn pace(&mut self, target: u64, end: u64, clock: &mut u64) -> Result<(), Error> {
        if target >= end {
            return Err(Error::Deadline);
        }
        loop {
            let now = self.io.now_ms().map_err(|_| Error::Clock)?;
            if now < *clock {
                return Err(Error::Clock);
            }
            *clock = now;
            if now >= end {
                return Err(Error::Deadline);
            }
            if now >= target {
                return Ok(());
            }
            self.io
                .park_ms((target - now).min(10))
                .map_err(|_| Error::Clock)?;
        }
    }
    fn prepare_cpu_surfaces(&mut self) -> Result<(), Error> {
        const SURFACES: [u64; 2] = [393216, 425984];
        if SURFACES[1] + 80 * 60 * 4 > u64::from(self.data.ram_pages) * 4096 {
            return Err(Error::Shape);
        }
        for (index, base) in SURFACES.into_iter().enumerate() {
            for y in 0..60u64 {
                for x in 0..80u64 {
                    let pixel = if index == 0 {
                        [0x10, 0x90, 0xe0, 0xff]
                    } else {
                        [0xe0, 0x50, 0x70, 0xa0]
                    };
                    self.write(base + 4 * (y * 80 + x), &pixel);
                }
            }
        }
        self.io.barrier();
        Ok(())
    }
    fn compose_cpu_surfaces(&mut self, frame: u16) -> [u8; 32] {
        let origins = [
            (
                25 + u32::from(frame) * 4,
                55 + u32::from(frame) * 3,
                393216u64,
            ),
            (
                180 - u32::from(frame) * 6,
                125 - u32::from(frame) * 2,
                425984u64,
            ),
        ];
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let mut pixel = if (x / 40 + y / 40) % 2 == 0 {
                    [0x70u8, 0x30, 0x10, 0xff]
                } else {
                    [0x20, 0x18, 0x10, 0xff]
                };
                for (left, top, base) in origins {
                    if x >= left && x < left + 80 && y >= top && y < top + 60 {
                        let source = self
                            .read::<4>(base + 4 * (u64::from(y - top) * 80 + u64::from(x - left)));
                        let alpha = u32::from(source[3]);
                        for c in 0..3 {
                            pixel[c] = ((u32::from(source[c]) * alpha
                                + u32::from(pixel[c]) * (255 - alpha)
                                + 127)
                                / 255) as u8;
                        }
                    }
                }
                self.write(
                    BACKING + 4 * (u64::from(y) * u64::from(WIDTH) + u64::from(x)),
                    &pixel,
                );
            }
        }
        self.io.barrier();
        let mut hash = Sha256::new();
        for n in 0..PIXEL_BYTES {
            hash.update([self.io.ram_read8(BACKING + n)]);
        }
        hash.finalize().into()
    }
    pub(crate) fn after_mapped_display_info(
        &mut self,
        nonce: u64,
        projection: u64,
        end: u64,
    ) -> Result<ScanoutV3, Error> {
        if self.scanout_attempted || self.used != 1 {
            return Err(Error::Replay);
        }
        if !self.data.mode.has_scanout()
            || nonce == 0
            || projection == 0
            || BACKING
                .checked_add(PIXEL_BYTES)
                .is_none_or(|n| n > u64::from(self.data.ram_pages) * 4096)
        {
            return Err(Error::Shape);
        }
        self.scanout_attempted = true;
        let mut clock = self.io.now_ms().map_err(|_| Error::Clock)?;
        if clock >= end {
            return Err(Error::Deadline);
        }
        let mut transcript = Sha256::new();
        let first_frame = self.paint(false);
        let create = words(&[RESOURCE, 1, WIDTH, HEIGHT]);
        self.next_fenced(0x0101, &create[..16], end, &mut clock, &mut transcript)?;
        let mut attach = words(&[RESOURCE, 1]);
        let addr = self
            .data
            .ram_iova
            .checked_add(BACKING)
            .ok_or(Error::Shape)?;
        attach[8..16].copy_from_slice(&addr.to_le_bytes());
        attach[16..20].copy_from_slice(&(PIXEL_BYTES as u32).to_le_bytes());
        self.next_fenced(0x0106, &attach[..24], end, &mut clock, &mut transcript)?;
        let scanout = words(&[0, 0, WIDTH, HEIGHT, 0, RESOURCE]);
        self.next_fenced(0x0103, &scanout[..24], end, &mut clock, &mut transcript)?;
        let mut transfer = words(&[0, 0, WIDTH, HEIGHT]);
        transfer[24..28].copy_from_slice(&RESOURCE.to_le_bytes());
        self.next_fenced(0x0105, &transfer, end, &mut clock, &mut transcript)?;
        let flush = words(&[0, 0, WIDTH, HEIGHT, RESOURCE, 0]);
        self.next_fenced(0x0104, &flush[..24], end, &mut clock, &mut transcript)?;
        let first_present_ms = clock;
        let mut frames = Sha256::new();
        frames.update(0u16.to_le_bytes());
        frames.update(clock.to_le_bytes());
        frames.update(first_frame);
        if self.data.mode == abi::gpu_arm::Mode::FrameCycleClose {
            self.pace(
                first_present_ms
                    .checked_add(FRAME_INTERVAL_MS)
                    .ok_or(Error::Clock)?,
                end,
                &mut clock,
            )?;
        }
        let mut second_frame = self.paint(true);
        let mut transfer = words(&PATCH);
        let offset = 4 * (u64::from(PATCH[1]) * u64::from(WIDTH) + u64::from(PATCH[0]));
        transfer[16..24].copy_from_slice(&offset.to_le_bytes());
        transfer[24..28].copy_from_slice(&RESOURCE.to_le_bytes());
        self.next_fenced(0x0105, &transfer, end, &mut clock, &mut transcript)?;
        let flush = words(&[PATCH[0], PATCH[1], PATCH[2], PATCH[3], RESOURCE, 0]);
        self.next_fenced(0x0104, &flush[..24], end, &mut clock, &mut transcript)?;
        frames.update(1u16.to_le_bytes());
        frames.update(clock.to_le_bytes());
        frames.update(second_frame);
        if self.data.mode == abi::gpu_arm::Mode::FrameCycleClose {
            self.prepare_cpu_surfaces()?;
            for frame in 2..frame_count(self.data.mode) {
                let target = first_present_ms
                    .checked_add(u64::from(frame) * FRAME_INTERVAL_MS)
                    .ok_or(Error::Clock)?;
                self.pace(target, end, &mut clock)?;
                second_frame = self.compose_cpu_surfaces(frame);
                let mut transfer = words(&[0, 0, WIDTH, HEIGHT]);
                transfer[24..28].copy_from_slice(&RESOURCE.to_le_bytes());
                self.next_fenced(0x105, &transfer, end, &mut clock, &mut transcript)?;
                let flush = words(&[0, 0, WIDTH, HEIGHT, RESOURCE, 0]);
                self.next_fenced(0x104, &flush[..24], end, &mut clock, &mut transcript)?;
                frames.update(frame.to_le_bytes());
                frames.update(clock.to_le_bytes());
                frames.update(second_frame);
            }
        }
        let last_present_ms = clock;
        if self.data.mode == abi::gpu_arm::Mode::FrameCycleClose {
            self.pace(
                clock.checked_add(FRAME_INTERVAL_MS).ok_or(Error::Clock)?,
                end,
                &mut clock,
            )?;
        }
        let cursor_digest = self.actual_cursor_sequence(end, &mut clock, &mut transcript)?;
        self.next_fenced(0x0103, &[0; 24], end, &mut clock, &mut transcript)?;
        let resource = words(&[RESOURCE, 0]);
        self.next_fenced(0x0107, &resource[..8], end, &mut clock, &mut transcript)?;
        self.next_fenced(0x0102, &resource[..8], end, &mut clock, &mut transcript)?;
        let v = ScanoutV3 {
            mode: self.data.mode,
            frame_count: frame_count(self.data.mode),
            first_present_ms,
            last_present_ms,
            frames: frames.finalize().into(),
            pid: self.data.pid,
            trace: self.data.spawn_trace,
            seq: self.data.spawn_seq,
            nonce,
            projection,
            mapping: self.data.ram_mapping_generation,
            used: self.used,
            cursor_used: self.cursor_used,
            cursor_digest,
            first_frame,
            second_frame,
            responses: transcript.finalize().into(),
        };
        if self.used != command_count(self.data.mode) || !v.canonical() {
            return Err(Error::Response);
        }
        Ok(v)
    }
}
