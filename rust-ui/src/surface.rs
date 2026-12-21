//! M2.2 零拷贝合成 POC：Metal compute kernel → IOSurface 背衬 CVPixelBuffer → GPUI `surface()`。
//!
//! 验证 `docs/wgpuOpti.md` 优化步骤 3 的关键链路：
//! - wgpu 无法暴露其内部 MTLTexture，显示路径改用 Metal 直接渲染（先例：`metal_poc`）；
//! - HU 以 device buffer（i16，2 字节/体素）传入，BGRA8Unorm 输出纹理由 CVPixelBuffer 的
//!   IOSurface 包装，GPU 写入后直接交给 GPUI 合成，全程零 CPU 像素搬运；
//! - 灰度数学与 `wwl.metal` / CPU `compute_slice` 一致（测试逐字节验证）。
//!
//! 缓存失效边界：本 POC 每次 render 新建 CVPixelBuffer，不复用；M2.2b 接入 GPUI 时须双缓冲——
//! 生产者不得改写仍被上一帧 GPUI surface 元素引用的 IOSurface。
use std::fmt;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFDictionary, CFRetained, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBytesPerRow, CVPixelBufferGetIOSurface,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelFormatType_32BGRA, kCVReturnSuccess,
};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLPixelFormat,
    MTLResourceOptions, MTLSize, MTLTextureDescriptor, MTLTextureUsage,
};

const KERNEL_SRC: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct WindowLevel {
    float center;
    float width;
    uint columns;
    uint rows;
};

kernel void axial_wwl_surface(device const short* hu [[buffer(0)]],
                              constant WindowLevel& window [[buffer(1)]],
                              texture2d<uchar4, access::write> out [[texture(0)]],
                              uint2 pos [[thread_position_in_grid]]) {
    if (pos.x >= window.columns || pos.y >= window.rows) return;
    float value = float(hu[pos.y * window.columns + pos.x]);
    float lower = window.center - window.width / 2.0f;
    float upper = window.center + window.width / 2.0f;
    uchar gray = value <= lower ? uchar(0) : value >= upper ? uchar(255)
        : uchar(clamp((value - lower) / window.width * 255.0f, 0.0f, 255.0f));
    out.write(uchar4(gray, gray, gray, 255), pos);
}
"#;

/// 与 kernel 中 `WindowLevel` 逐字段对齐（16 字节，无填充）。
#[repr(C)]
#[derive(Clone, Copy)]
struct WindowLevel {
    center: f32,
    width: f32,
    columns: u32,
    rows: u32,
}

#[derive(Debug)]
pub enum SurfaceError {
    Device,
    Queue,
    Library(String),
    Function,
    Pipeline(String),
    PixelBuffer(i32),
    NotIosurface,
    Texture,
    Buffer,
    CommandBuffer,
    Encoder,
    InvalidInput(&'static str),
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device => write!(f, "no Metal device"),
            Self::Queue => write!(f, "command queue unavailable"),
            Self::Library(msg) => write!(f, "shader library: {msg}"),
            Self::Function => write!(f, "shader function not found"),
            Self::Pipeline(msg) => write!(f, "pipeline: {msg}"),
            Self::PixelBuffer(code) => write!(f, "CVPixelBufferCreate failed ({code})"),
            Self::NotIosurface => write!(f, "pixel buffer is not IOSurface-backed"),
            Self::Texture => write!(f, "IOSurface texture creation failed"),
            Self::Buffer => write!(f, "MTLBuffer creation failed"),
            Self::CommandBuffer => write!(f, "command buffer unavailable"),
            Self::Encoder => write!(f, "compute encoder unavailable"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
        }
    }
}

impl std::error::Error for SurfaceError {}

pub struct SurfaceEngine {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
}

/// 零拷贝帧：`pixel_buffer` 可直接交给 `gpui::surface()`，无需 CPU 像素搬运。
pub struct SurfaceFrame {
    pub pixel_buffer: CFRetained<CVPixelBuffer>,
    pub width: usize,
    pub height: usize,
    pub bytes_per_row: usize,
}

impl SurfaceEngine {
    pub fn new() -> Result<Self, SurfaceError> {
        let device = MTLCreateSystemDefaultDevice().ok_or(SurfaceError::Device)?;
        let queue = device.newCommandQueue().ok_or(SurfaceError::Queue)?;
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(KERNEL_SRC), None)
            .map_err(|err| SurfaceError::Library(err.localizedDescription().to_string()))?;
        let function = library
            .newFunctionWithName(&NSString::from_str("axial_wwl_surface"))
            .ok_or(SurfaceError::Function)?;
        let pipeline = device
            .newComputePipelineStateWithFunction_error(&function)
            .map_err(|err| SurfaceError::Pipeline(err.localizedDescription().to_string()))?;
        Ok(Self {
            device,
            queue,
            pipeline,
        })
    }

    /// 渲染一帧轴位：`hu` 为行主序 i16 HU（columns × rows），输出 BGRA8 CVPixelBuffer。
    pub fn render(
        &self,
        hu: &[i16],
        window_center: f32,
        window_width: f32,
        columns: usize,
        rows: usize,
    ) -> Result<SurfaceFrame, SurfaceError> {
        if columns == 0 || rows == 0 {
            return Err(SurfaceError::InvalidInput("empty slice"));
        }
        if !window_center.is_finite() || !window_width.is_finite() || window_width <= 0.0 {
            return Err(SurfaceError::InvalidInput(
                "window width must be finite and > 0",
            ));
        }
        if hu.len() != columns * rows {
            return Err(SurfaceError::InvalidInput("hu length mismatch"));
        }

        let pixel_buffer = create_iosurface_pixel_buffer(columns, rows)?;
        let surface =
            CVPixelBufferGetIOSurface(Some(&pixel_buffer)).ok_or(SurfaceError::NotIosurface)?;

        let descriptor = MTLTextureDescriptor::new();
        descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // SAFETY: 描述符在首次使用前配置，宽度/高度 setter 仅限此时调用。
        unsafe {
            descriptor.setWidth(columns as _);
            descriptor.setHeight(rows as _);
        }
        descriptor.setUsage(MTLTextureUsage::ShaderWrite);
        let texture = self
            .device
            .newTextureWithDescriptor_iosurface_plane(&descriptor, &surface, 0)
            .ok_or(SurfaceError::Texture)?;

        let hu_bytes = hu.len() * std::mem::size_of::<i16>();
        let hu_buffer = self.make_buffer(hu_bytes)?;
        // SAFETY: Shared 存储模式下 contents 指针指向本次分配的缓冲；拷贝长度一致。
        unsafe {
            std::ptr::copy_nonoverlapping(
                hu.as_ptr().cast::<u8>(),
                hu_buffer.contents().as_ptr().cast::<u8>(),
                hu_bytes,
            );
        }
        let window = WindowLevel {
            center: window_center,
            width: window_width,
            columns: columns as u32,
            rows: rows as u32,
        };
        let window_buffer = self.make_buffer(std::mem::size_of::<WindowLevel>())?;
        // SAFETY: 同上，拷贝 sizeof::<WindowLevel>() 字节。
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&window as *const WindowLevel).cast::<u8>(),
                window_buffer.contents().as_ptr().cast::<u8>(),
                std::mem::size_of::<WindowLevel>(),
            );
        }

        let command_buffer = self
            .queue
            .commandBuffer()
            .ok_or(SurfaceError::CommandBuffer)?;
        let encoder = command_buffer
            .computeCommandEncoder()
            .ok_or(SurfaceError::Encoder)?;
        encoder.setComputePipelineState(&self.pipeline);
        // SAFETY: 绑定对象均在本函数作用域内存活至 waitUntilCompleted 之后。
        unsafe {
            encoder.setTexture_atIndex(Some(&texture), 0);
            encoder.setBuffer_offset_atIndex(Some(&hu_buffer), 0, 0);
            encoder.setBuffer_offset_atIndex(Some(&window_buffer), 0, 1);
        }
        encoder.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: ((columns + 15) / 16) as _,
                height: ((rows + 15) / 16) as _,
                depth: 1,
            },
            MTLSize {
                width: 16,
                height: 16,
                depth: 1,
            },
        );
        encoder.endEncoding();
        command_buffer.commit();
        command_buffer.waitUntilCompleted();

        let bytes_per_row = CVPixelBufferGetBytesPerRow(&pixel_buffer);
        Ok(SurfaceFrame {
            pixel_buffer,
            width: columns,
            height: rows,
            bytes_per_row,
        })
    }

    fn make_buffer(
        &self,
        length: usize,
    ) -> Result<Retained<ProtocolObject<dyn MTLBuffer>>, SurfaceError> {
        self.device
            .newBufferWithLength_options(length, MTLResourceOptions::StorageModeShared)
            .ok_or(SurfaceError::Buffer)
    }
}

fn create_iosurface_pixel_buffer(
    width: usize,
    height: usize,
) -> Result<CFRetained<CVPixelBuffer>, SurfaceError> {
    let properties = CFDictionary::<CFType, CFType>::empty();
    // SAFETY: extern static 只读访问；CVPixelBufferCreate 的 attributes/out 指针均为合法引用；
    // 成功时向 raw 写入 +1 引用对象。
    unsafe {
        let attributes = CFDictionary::<CFType, CFType>::from_slices(
            &[kCVPixelBufferIOSurfacePropertiesKey.as_ref()],
            &[properties.as_ref()],
        );
        let mut raw: *mut CVPixelBuffer = std::ptr::null_mut();
        let status = CVPixelBufferCreate(
            None,
            width,
            height,
            kCVPixelFormatType_32BGRA,
            Some(attributes.as_opaque()),
            NonNull::from(&mut raw),
        );
        if status != kCVReturnSuccess {
            return Err(SurfaceError::PixelBuffer(status));
        }
        let raw = NonNull::new(raw).ok_or(SurfaceError::PixelBuffer(status))?;
        Ok(CFRetained::from_raw(raw))
    }
}

/// M2.2b 集成点：零拷贝帧交给 GPUI 合成（POC 编译期断言，未接入默认 UI）。
#[allow(dead_code)]
pub fn surface_element(frame: &SurfaceFrame) -> gpui::Surface {
    gpui::surface(frame.pixel_buffer.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferUnlockBaseAddress,
    };
    use rtview_core::{Orientation, SliceRequest, StudySession, compute_slice};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    /// M2.2：Metal 零拷贝输出与 CPU `compute_slice` 灰度逐字节一致。
    /// 合成 16×16×2 体积，窗宽窗位覆盖 0/中档/255 三个分支；灰度下 BGRA 通道序无关。
    #[test]
    fn surface_zero_copy_matches_cpu_gray_byte_exact() {
        let engine = match SurfaceEngine::new() {
            Ok(engine) => engine,
            // 无可用 GPU（CI/无头环境）：跳过精度对比。
            Err(_) => return,
        };
        let mut data = (*StudySession::demo().snapshot()).clone();
        data.width = 16;
        data.height = 16;
        data.slice_count = 2;
        data.pixel_data = Arc::new(ndarray::Array3::from_shape_fn((2, 16, 16), |(z, y, x)| {
            ((x as i32 * 3 + y as i32 * 5 + z as i32 * 7) % 400 - 200) as i16
        }));
        let (center, width) = (40.0f32, 300.0f32);
        let request = SliceRequest {
            orientation: Orientation::Axial,
            slice_index: 1,
            window_center: center,
            window_width: width,
            visible_rois: vec![],
            dose_percentages: vec![],
        };
        let cpu = compute_slice(&data, &request, &AtomicBool::new(false)).unwrap();
        let pixel_data = &data.pixel_data;
        let hu: Vec<i16> = (0..16)
            .flat_map(|y| (0..16).map(move |x| pixel_data[[1, y, x]]))
            .collect();
        let frame = engine.render(&hu, center, width, 16, 16).unwrap();
        assert_eq!((frame.width, frame.height), (16, 16));

        let mut mismatches = 0usize;
        // SAFETY: 只读锁定；基地址仅在本作用域内按 bytesPerRow 行跨度读取比较。
        unsafe {
            CVPixelBufferLockBaseAddress(&frame.pixel_buffer, CVPixelBufferLockFlags::ReadOnly);
            let base = CVPixelBufferGetBaseAddress(&frame.pixel_buffer) as *const u8;
            for (idx, gray) in cpu.gray.iter().enumerate() {
                let (x, y) = (idx % 16, idx / 16);
                let px = base.add(y * frame.bytes_per_row + x * 4);
                let expected = [*gray, *gray, *gray, 255];
                let actual = std::slice::from_raw_parts(px, 4);
                if actual != expected {
                    mismatches += 1;
                }
            }
            CVPixelBufferUnlockBaseAddress(&frame.pixel_buffer, CVPixelBufferLockFlags::ReadOnly);
        }
        assert_eq!(
            mismatches, 0,
            "GPU gray must match CPU compute_slice byte-exact"
        );

        // 非法输入保持 core 语义。
        assert!(engine.render(&hu, center, 0.0, 16, 16).is_err());
        assert!(engine.render(&hu, center, f32::NAN, 16, 16).is_err());
        assert!(engine.render(&hu[..100], center, width, 16, 16).is_err());
    }
}
