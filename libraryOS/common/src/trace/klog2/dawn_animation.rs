impl sealed::Sealed for abi::klog2::KlogDawnAnimationTimingV1 {}
impl KlogPod for abi::klog2::KlogDawnAnimationTimingV1 {
    const BYTE_LEN: usize = 112;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, field) in [
            self.start_ticks,
            self.end_ticks,
            self.counter_hz,
            self.drawn,
            self.flush_2d,
            self.flush_virgl,
            self.restore_ticks,
            self.compute_ticks,
            self.raster_ticks,
            self.other_paint_ticks,
            self.compose_us,
            self.present_call_us,
            self.painted_spots,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, i * 8, field);
        }
        write_u32_le(out, 104, self.kind);
        write_u32_le(out, 108, self.ran_whole);
    }
}

impl sealed::Sealed for abi::klog2::KlogDawnRendererSelectedV1 {}
impl KlogPod for abi::klog2::KlogDawnRendererSelectedV1 {
    const BYTE_LEN: usize = 24;
    fn encode_le(&self, out: &mut [u8]) {
        write_u64_le(out, 0, self.generation);
        for (i, v) in [self.backend, self.capset, self.reason, self.fallback]
            .into_iter()
            .enumerate()
        {
            write_u32_le(out, 8 + 4 * i, v);
        }
    }
}

impl sealed::Sealed for abi::klog2::KlogDawnGpuFrameV1 {}
impl KlogPod for abi::klog2::KlogDawnGpuFrameV1 {
    const BYTE_LEN: usize = 72;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, v) in [
            self.generation,
            self.ordinal,
            self.fence,
            self.completed,
            self.hz,
            self.cpu_ticks,
            self.effect_start_ms,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, i * 8, v);
        }
        for (i, v) in [self.upload_bytes, self.instances, self.kind, self.sampled]
            .into_iter()
            .enumerate()
        {
            write_u32_le(out, 56 + 4 * i, v);
        }
    }
}
impl sealed::Sealed for abi::klog2::KlogDawnPixelComparisonV1 {}
impl KlogPod for abi::klog2::KlogDawnPixelComparisonV1 {
    const BYTE_LEN: usize = 136;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, v) in [self.generation, self.ordinal, self.readback_fence]
            .into_iter()
            .enumerate()
        {
            write_u64_le(out, i * 8, v);
        }
        for (i, v) in [self.flat_max, self.edge_max, self.touched, self.pixels]
            .into_iter()
            .enumerate()
        {
            write_u32_le(out, 24 + 4 * i, v);
        }
        out[40..72].copy_from_slice(&self.scene);
        out[72..104].copy_from_slice(&self.gpu);
        out[104..136].copy_from_slice(&self.cpu);
    }
}

impl sealed::Sealed for abi::klog2::KlogDawnFrameSubmissionV1 {}
impl KlogPod for abi::klog2::KlogDawnFrameSubmissionV1 {
    const BYTE_LEN: usize = 72;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, v) in [
            self.generation,
            self.ordinal,
            self.fence,
            self.counter_hz,
            self.scene_ticks,
            self.first_submit,
            self.completed,
            self.uploaded_bytes,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, i * 8, v);
        }
        write_u32_le(out, 64, self.transfers);
        write_u32_le(out, 68, self.submits_3d);
    }
}

impl sealed::Sealed for abi::klog2::KlogDawnSurfaceScanoutV1 {}
impl KlogPod for abi::klog2::KlogDawnSurfaceScanoutV1 {
    const BYTE_LEN: usize = 120;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, v) in [
            self.generation,
            self.ordinal,
            self.readback,
            self.flush,
            self.source.session,
            self.source.window_generation,
            self.source.commit,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, 8 * i, v);
        }
        for (i, v) in [
            self.source.client,
            self.source.surface,
            self.source.configure_serial,
            self.source.buffer,
            self.window,
            self.width,
            self.height,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            write_u32_le(out, 56 + 4 * i, v);
        }
        out[88..120].copy_from_slice(&self.digest);
    }
}

impl sealed::Sealed for abi::klog2::DawnSharedPageScanout {}
impl KlogPod for abi::klog2::DawnSharedPageScanout {
    const BYTE_LEN: usize = 152;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, v) in [
            self.generation,
            self.ordinal,
            self.session,
            self.commit,
            self.attach,
            self.transfer,
            self.detach,
            self.readback,
            self.flush,
            self.bytes,
            self.first_mapping,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, i * 8, v);
        }
        for (i, v) in [
            self.client,
            self.surface,
            self.buffer,
            self.kind,
            self.segments,
            self.domain,
            self.width,
            self.height,
        ]
        .into_iter()
        .enumerate()
        {
            write_u32_le(out, 88 + i * 4, v);
        }
        out[120..152].copy_from_slice(&self.digest);
    }
}
