//! RT-011 独立 DVH histogram PoC：core 负责掩膜/采样/曲线，Metal 只计数 bin。
use rtview_core::{
    CoreError, DicomData, DvhCurve, DvhHistogramInput, RoiId, prepare_dvh_histograms,
};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_HISTOGRAM_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistogramBackend {
    MetalAtomic,
    CpuFallback,
}

pub struct HistogramResult {
    pub curve: DvhCurve,
    pub backend: HistogramBackend,
    pub fallback_reason: Option<&'static str>,
}

pub struct DvhHistogramRenderer {
    #[cfg(target_os = "macos")]
    gpu: Option<gpu::Gpu>,
    reason: &'static str,
}

impl DvhHistogramRenderer {
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        {
            match objc::rc::autoreleasepool(gpu::Gpu::new) {
                Ok(gpu) => Self {
                    gpu: Some(gpu),
                    reason: "",
                },
                Err(reason) => Self { gpu: None, reason },
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::cpu_only("unsupported_platform")
        }
    }

    pub fn cpu_only(reason: &'static str) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            gpu: None,
            reason,
        }
    }

    pub fn compute(
        &mut self,
        data: &DicomData,
        roi_ids: &[RoiId],
        dose_step: f32,
        cancel: &AtomicBool,
        mut on_roi: impl FnMut(HistogramResult),
    ) -> Result<(), CoreError> {
        prepare_dvh_histograms(data, roi_ids, dose_step, cancel, |input| {
            if cancel.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            let (counts, backend, fallback_reason) = self.count_input(&input);
            if cancel.load(Ordering::Relaxed) {
                return Err(CoreError::Cancelled);
            }
            let curve = input.into_curve(&counts, cancel)?;
            on_roi(HistogramResult {
                curve,
                backend,
                fallback_reason,
            });
            Ok(())
        })
    }

    fn count_input(
        &mut self,
        input: &DvhHistogramInput,
    ) -> (Vec<u32>, HistogramBackend, Option<&'static str>) {
        self.count_with_bin_count(&input.bin_indices, input.bin_count)
    }

    fn count_with_bin_count(
        &mut self,
        indices: &[u32],
        bin_count: usize,
    ) -> (Vec<u32>, HistogramBackend, Option<&'static str>) {
        let payload = indices
            .len()
            .checked_add(bin_count)
            .and_then(|count| count.checked_mul(std::mem::size_of::<u32>()));
        if bin_count == 0
            || indices.len() > u32::MAX as usize
            || bin_count > u32::MAX as usize
            || payload.is_none_or(|bytes| bytes > MAX_HISTOGRAM_PAYLOAD_BYTES)
        {
            return (
                cpu_counts(indices, bin_count),
                HistogramBackend::CpuFallback,
                Some("histogram_budget_or_dimension"),
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(gpu) = &mut self.gpu {
            match objc::rc::autoreleasepool(|| gpu.count(indices, bin_count)) {
                Ok(counts) => return (counts, HistogramBackend::MetalAtomic, None),
                Err(reason) => {
                    self.gpu = None;
                    self.reason = reason;
                }
            }
        }
        (
            cpu_counts(indices, bin_count),
            HistogramBackend::CpuFallback,
            Some(self.reason),
        )
    }
}

impl Default for DvhHistogramRenderer {
    fn default() -> Self {
        Self::new()
    }
}

fn cpu_counts(indices: &[u32], bin_count: usize) -> Vec<u32> {
    let mut counts = vec![0_u32; bin_count];
    for &index in indices {
        if let Some(count) = counts.get_mut(index as usize) {
            *count = count.saturating_add(1);
        }
    }
    counts
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2 的消息宏包含旧 cargo-clippy cfg。
mod gpu {
    use metal::foreign_types::{ForeignType, ForeignTypeRef};
    use metal::*;
    use objc::{msg_send, sel, sel_impl};

    pub(super) struct Gpu {
        device: Device,
        queue: CommandQueue,
        pipeline: ComputePipelineState,
    }

    impl Gpu {
        pub(super) fn new() -> Result<Self, &'static str> {
            let device = Device::system_default().ok_or("device_unavailable")?;
            if !device.has_unified_memory() {
                return Err("shared_readback_requires_unified_memory");
            }
            let options = CompileOptions::new();
            options.set_fast_math_enabled(false);
            let library = device
                .new_library_with_source(include_str!("dvh.metal"), &options)
                .map_err(|_| "shader_compilation_failed")?;
            let function = library
                .get_function("dvh_histogram", None)
                .map_err(|_| "shader_function_unavailable")?;
            let pipeline = device
                .new_compute_pipeline_state_with_function(&function)
                .map_err(|_| "pipeline_creation_failed")?;
            let queue = unsafe {
                let raw: *mut MTLCommandQueue = msg_send![device, newCommandQueue];
                if raw.is_null() {
                    return Err("queue_creation_failed");
                }
                CommandQueue::from_ptr(raw)
            };
            Ok(Self {
                device,
                queue,
                pipeline,
            })
        }

        pub(super) fn count(
            &mut self,
            indices: &[u32],
            bin_count: usize,
        ) -> Result<Vec<u32>, &'static str> {
            if indices.is_empty() {
                return Ok(vec![0; bin_count]);
            }
            let input_bytes = indices
                .len()
                .checked_mul(std::mem::size_of::<u32>())
                .ok_or("histogram_size_overflow")?;
            let output_bytes = bin_count
                .checked_mul(std::mem::size_of::<u32>())
                .ok_or("histogram_size_overflow")?;
            if input_bytes > self.device.max_buffer_length() as usize
                || output_bytes > self.device.max_buffer_length() as usize
            {
                return Err("device_buffer_limit");
            }
            let input = unsafe {
                let raw: *mut MTLBuffer = msg_send![
                    self.device,
                    newBufferWithBytes: indices.as_ptr()
                    length: input_bytes as u64
                    options: MTLResourceOptions::StorageModeShared
                ];
                if raw.is_null() {
                    return Err("input_allocation_failed");
                }
                Buffer::from_ptr(raw)
            };
            let output = unsafe {
                let raw: *mut MTLBuffer = msg_send![
                    self.device,
                    newBufferWithLength: output_bytes as u64
                    options: MTLResourceOptions::StorageModeShared
                ];
                if raw.is_null() {
                    return Err("output_allocation_failed");
                }
                let buffer = Buffer::from_ptr(raw);
                if buffer.contents().is_null() {
                    return Err("shared_output_unavailable");
                }
                std::ptr::write_bytes(buffer.contents().cast::<u8>(), 0, output_bytes);
                buffer
            };
            let sample_count = indices.len() as u32;
            let bin_count_u32 = bin_count as u32;
            let command = unsafe {
                let raw: *mut MTLCommandBuffer = msg_send![self.queue, commandBuffer];
                if raw.is_null() {
                    return Err("command_buffer_unavailable");
                }
                CommandBufferRef::from_ptr(raw)
            };
            let encoder = unsafe {
                let raw: *mut MTLComputeCommandEncoder = msg_send![command, computeCommandEncoder];
                if raw.is_null() {
                    return Err("command_encoder_unavailable");
                }
                ComputeCommandEncoderRef::from_ptr(raw)
            };
            encoder.set_compute_pipeline_state(&self.pipeline);
            encoder.set_buffer(0, Some(&input), 0);
            encoder.set_buffer(1, Some(&output), 0);
            encoder.set_bytes(
                2,
                std::mem::size_of::<u32>() as u64,
                (&sample_count as *const u32).cast(),
            );
            encoder.set_bytes(
                3,
                std::mem::size_of::<u32>() as u64,
                (&bin_count_u32 as *const u32).cast(),
            );
            let group_width = self.pipeline.thread_execution_width().max(1);
            encoder.dispatch_thread_groups(
                MTLSize::new((indices.len() as u64).div_ceil(group_width), 1, 1),
                MTLSize::new(group_width, 1, 1),
            );
            encoder.end_encoding();
            command.commit();
            command.wait_until_completed();
            if command.status() != MTLCommandBufferStatus::Completed {
                return Err("command_execution_failed");
            }
            Ok(unsafe {
                std::slice::from_raw_parts(output.contents().cast::<u32>(), bin_count).to_vec()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtview_core::{DvhBackend, StudySession, compute_dvh_with_backend};

    #[test]
    fn explicit_cpu_fallback_rebuilds_local_curves() {
        let data = StudySession::demo().snapshot();
        let ids: Vec<_> = data.rois.iter().map(|roi| data.roi_id(roi)).collect();
        let cancel = AtomicBool::new(false);
        let mut expected = Vec::new();
        compute_dvh_with_backend(&data, &ids, 0.1, &cancel, DvhBackend::Local, |curve| {
            expected.push(curve)
        })
        .unwrap();
        let mut renderer = DvhHistogramRenderer::cpu_only("injected_device_failure");
        let mut actual = Vec::new();
        renderer
            .compute(&data, &ids, 0.1, &cancel, |result| {
                assert_eq!(result.backend, HistogramBackend::CpuFallback);
                assert_eq!(result.fallback_reason, Some("injected_device_failure"));
                actual.push(result.curve);
            })
            .unwrap();
        assert_eq!(actual, expected);
    }
}
