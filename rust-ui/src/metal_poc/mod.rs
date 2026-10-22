//! 独立轴位 WW/WL 受控 GPU readback 实验，不接入默认 Desktop 或私有 GPUI renderer。
use rtview_core::{CoreError, DicomData, Orientation, SliceRequest, compute_slice};
use std::sync::atomic::AtomicBool;

pub mod dvh;

const MAX_DIMENSION: usize = 8192;
const MAX_RESOURCE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    MetalReadback,
    CpuFallback,
}

pub struct Frame {
    pub rgba: Vec<u8>,
    pub backend: Backend,
    pub fallback_reason: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceKey {
    ct_revision: String,
    width: usize,
    height: usize,
    slice: usize,
}

fn validate(
    data: &DicomData,
    slice: usize,
    center: f32,
    width: f32,
) -> Result<SourceKey, CoreError> {
    if !center.is_finite() || !width.is_finite() || width <= 0. {
        return Err(CoreError::InvalidArgument(
            "window width must be finite and > 0".into(),
        ));
    }
    if slice >= data.slice_count {
        return Err(CoreError::OutOfRange("Axial index out of range".into()));
    }
    if data.width == 0
        || data.height == 0
        || data.pixel_data.shape() != [data.slice_count, data.height, data.width]
        || data.ct_content_revision.is_empty()
    {
        return Err(CoreError::InvalidArgument(
            "PoC requires a valid identified CT volume".into(),
        ));
    }
    Ok(SourceKey {
        ct_revision: data.ct_content_revision.clone(),
        width: data.width,
        height: data.height,
        slice,
    })
}

fn cpu_frame(
    data: &DicomData,
    slice: usize,
    center: f32,
    width: f32,
    reason: &'static str,
) -> Result<Frame, CoreError> {
    let image = compute_slice(
        data,
        &SliceRequest {
            orientation: Orientation::Axial,
            slice_index: slice,
            window_center: center,
            window_width: width,
            visible_rois: vec![],
            dose_percentages: vec![],
        },
        &AtomicBool::new(false),
    )?;
    let rgba = image
        .gray
        .into_iter()
        .flat_map(|g| [g, g, g, 255])
        .collect();
    Ok(Frame {
        rgba,
        backend: Backend::CpuFallback,
        fallback_reason: Some(reason),
    })
}

pub struct AxialRenderer {
    #[cfg(target_os = "macos")]
    gpu: Option<gpu::Gpu>,
    reason: &'static str,
    uploads: u64,
}

impl AxialRenderer {
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        {
            let result = objc::rc::autoreleasepool(gpu::Gpu::new);
            match result {
                Ok(gpu) => Self {
                    gpu: Some(gpu),
                    reason: "",
                    uploads: 0,
                },
                Err(reason) => Self {
                    gpu: None,
                    reason,
                    uploads: 0,
                },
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
            uploads: 0,
        }
    }

    pub fn uploads(&self) -> u64 {
        self.uploads
    }

    /// 名义 texture + output payload，不是设备实际驻留显存。
    pub fn resident_payload_bytes(&self) -> usize {
        #[cfg(target_os = "macos")]
        if let Some(gpu) = &self.gpu {
            return gpu.resident_bytes();
        }
        0
    }

    pub fn retire(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(gpu) = &mut self.gpu {
            gpu.retire();
        }
    }

    pub fn render(
        &mut self,
        data: &DicomData,
        slice: usize,
        center: f32,
        width: f32,
    ) -> Result<Frame, CoreError> {
        let key = validate(data, slice, center, width)?;
        let resources = data
            .width
            .checked_mul(data.height)
            .and_then(|n| n.checked_mul(6));
        if data.width > MAX_DIMENSION
            || data.height > MAX_DIMENSION
            || resources.is_none_or(|bytes| bytes > MAX_RESOURCE_BYTES)
        {
            self.retire();
            return cpu_frame(data, slice, center, width, "texture_budget_or_dimension");
        }
        #[cfg(target_os = "macos")]
        if let Some(gpu) = &mut self.gpu {
            match objc::rc::autoreleasepool(|| {
                gpu.render(data, key, center, width, &mut self.uploads)
            }) {
                Ok(rgba) => {
                    return Ok(Frame {
                        rgba,
                        backend: Backend::MetalReadback,
                        fallback_reason: None,
                    });
                }
                Err(reason) => {
                    self.gpu = None;
                    self.reason = reason;
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = key;
        cpu_frame(data, slice, center, width, self.reason)
    }
}

impl Default for AxialRenderer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2 的消息宏包含旧 cargo-clippy cfg。
mod gpu {
    use super::*;
    use metal::foreign_types::{ForeignType, ForeignTypeRef};
    use metal::*;
    use objc::{msg_send, sel, sel_impl};

    #[repr(C)]
    struct Uniforms {
        center: f32,
        width: f32,
        columns: u32,
        rows: u32,
    }

    pub(super) struct Gpu {
        device: Device,
        queue: CommandQueue,
        pipeline: ComputePipelineState,
        resident: Option<(SourceKey, Texture, Buffer)>,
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
                .new_library_with_source(include_str!("wwl.metal"), &options)
                .map_err(|_| "shader_compilation_failed")?;
            let function = library
                .get_function("axial_wwl", None)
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
                resident: None,
            })
        }

        pub(super) fn resident_bytes(&self) -> usize {
            self.resident
                .as_ref()
                .map_or(0, |(key, _, _)| key.width * key.height * 6)
        }

        pub(super) fn retire(&mut self) {
            self.resident = None;
        }

        pub(super) fn render(
            &mut self,
            data: &DicomData,
            key: SourceKey,
            center: f32,
            width: f32,
            uploads: &mut u64,
        ) -> Result<Vec<u8>, &'static str> {
            if self.resident.as_ref().is_none_or(|(old, _, _)| *old != key) {
                // 前一 command 已 wait_until_completed；先退休再分配，始终只持一个轴位 slab。
                self.resident = None;
                let descriptor = TextureDescriptor::new();
                descriptor.set_texture_type(MTLTextureType::D2);
                descriptor.set_pixel_format(MTLPixelFormat::R16Sint);
                descriptor.set_width(key.width as u64);
                descriptor.set_height(key.height as u64);
                descriptor.set_storage_mode(MTLStorageMode::Shared);
                descriptor.set_usage(MTLTextureUsage::ShaderRead);
                let texture = unsafe {
                    let raw: *mut MTLTexture =
                        msg_send![self.device, newTextureWithDescriptor:descriptor];
                    if raw.is_null() {
                        return Err("texture_allocation_failed");
                    }
                    Texture::from_ptr(raw)
                };
                let mut plane = Vec::with_capacity(key.width * key.height);
                for r in 0..key.height {
                    for c in 0..key.width {
                        plane.push(data.pixel_data[[key.slice, r, c]]);
                    }
                }
                texture.replace_region(
                    MTLRegion::new_2d(0, 0, key.width as u64, key.height as u64),
                    0,
                    plane.as_ptr().cast(),
                    (key.width * 2) as u64,
                );
                let output = unsafe {
                    let length = (key.width * key.height * 4) as u64;
                    let options = MTLResourceOptions::StorageModeShared;
                    let raw: *mut MTLBuffer =
                        msg_send![self.device, newBufferWithLength:length options:options];
                    if raw.is_null() {
                        return Err("output_allocation_failed");
                    }
                    let buffer = Buffer::from_ptr(raw);
                    if buffer.contents().is_null() {
                        return Err("shared_output_unavailable");
                    }
                    buffer
                };
                self.resident = Some((key.clone(), texture, output));
                *uploads += 1;
            }
            let (_, texture, output) = self.resident.as_ref().unwrap();
            let uniforms = Uniforms {
                center,
                width,
                columns: key.width as u32,
                rows: key.height as u32,
            };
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
            encoder.set_texture(0, Some(texture));
            encoder.set_buffer(0, Some(output), 0);
            encoder.set_bytes(
                1,
                std::mem::size_of::<Uniforms>() as u64,
                (&uniforms as *const Uniforms).cast(),
            );
            let group_width = self.pipeline.thread_execution_width().max(1);
            encoder.dispatch_thread_groups(
                MTLSize::new(
                    (key.width as u64).div_ceil(group_width),
                    key.height as u64,
                    1,
                ),
                MTLSize::new(group_width, 1, 1),
            );
            encoder.end_encoding();
            command.commit();
            command.wait_until_completed();
            if command.status() != MTLCommandBufferStatus::Completed {
                return Err("command_execution_failed");
            }
            let length = key.width * key.height * 4;
            // CPU 仅在 command 完成后读取 shared buffer，长度等于已分配字节数。
            Ok(
                unsafe { std::slice::from_raw_parts(output.contents().cast::<u8>(), length) }
                    .to_vec(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtview_core::StudySession;

    #[test]
    fn explicit_cpu_fallback_and_invalid_requests_keep_core_semantics() {
        let data = StudySession::demo().snapshot();
        let mut renderer = AxialRenderer::cpu_only("injected_device_failure");
        let frame = renderer.render(&data, 2, 40., 80.).unwrap();
        assert_eq!(frame.backend, Backend::CpuFallback);
        assert_eq!(frame.fallback_reason, Some("injected_device_failure"));
        assert_eq!(renderer.uploads(), 0);
        let cpu = compute_slice(
            &data,
            &SliceRequest {
                orientation: Orientation::Axial,
                slice_index: 2,
                window_center: 40.,
                window_width: 80.,
                visible_rois: vec![],
                dose_percentages: vec![],
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            frame.rgba,
            cpu.gray
                .into_iter()
                .flat_map(|g| [g, g, g, 255])
                .collect::<Vec<_>>()
        );
        assert!(renderer.render(&data, data.slice_count, 40., 80.).is_err());
        for (center, width) in [
            (40., 0.),
            (40., -1.),
            (f32::NAN, 80.),
            (f32::INFINITY, 80.),
            (40., f32::NAN),
            (40., f32::INFINITY),
        ] {
            assert!(renderer.render(&data, 0, center, width).is_err());
        }
        let mut invalid = (*data).clone();
        invalid.width += 1;
        assert!(renderer.render(&invalid, 0, 40., 80.).is_err());
        invalid.width = data.width;
        invalid.ct_content_revision.clear();
        assert!(renderer.render(&invalid, 0, 40., 80.).is_err());
        assert_eq!(renderer.resident_payload_bytes(), 0);
        renderer.retire();
    }

    #[test]
    fn dimension_limit_uses_cpu_fallback_without_uploading() {
        use std::sync::Arc;
        let mut data = (*StudySession::demo().snapshot()).clone();
        data.width = MAX_DIMENSION + 1;
        data.height = 1;
        data.slice_count = 1;
        data.pixel_data = Arc::new(ndarray::Array3::zeros((1, 1, data.width)));
        let mut renderer = AxialRenderer::cpu_only("disabled");
        let frame = renderer.render(&data, 0, 0., 80.).unwrap();
        assert_eq!(frame.backend, Backend::CpuFallback);
        assert_eq!(frame.fallback_reason, Some("texture_budget_or_dimension"));
        assert_eq!(frame.rgba.len(), data.width * 4);
        assert_eq!(renderer.uploads(), 0);
        assert_eq!(renderer.resident_payload_bytes(), 0);
    }
}
