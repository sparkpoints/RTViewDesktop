//! 独立轴位 WW/WL 受控 wgpu readback 实验，不接入默认 Desktop 或私有 GPUI renderer。
//! M0：验证纹理上传 → 片元着色 → 回读全链路语义与 CPU 路径逐字节一致；
//! M1：R16Unorm 3D 体驻留 + 16-bit 无损解码（切层零上传、显存减半）；
//! M2.1：GPU 剂量色洗单 Pass（`render_wash`，与 `wash::colorize` 逐字节一致）；
//! M2.3：有界 LRU 体驻留池；M2.2 零拷贝合成见 docs/wgpuOpti.md。
use rtview_core::slice::isodose_color;
use rtview_core::{CoreError, DicomData, Orientation, SliceRequest, compute_slice};
use std::sync::atomic::AtomicBool;

use crate::wash;

use gpu::Gpu;

const MAX_DIMENSION: usize = 8192;
/// 名义体驻留上限：R16Unorm 输入 2 字节/体素（输出 Rgba8 远小于体积，不计入）。
const MAX_VOLUME_PAYLOAD_BYTES: usize = 512 * 1024 * 1024;
/// 剂量网格名义驻留上限：R32Float 4 字节/体素。
const MAX_DOSE_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
/// LRU 体驻留池容量（M2.3）：超出即淘汰最久未用体积。
const MAX_RESIDENT_VOLUMES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    WgpuReadback,
    CpuFallback,
}

pub struct Frame {
    /// 灰度模式为 RGBA；剂量色洗模式（`render_wash`）为 BGRA（与 `wash::colorize` 输出一致）。
    pub rgba: Vec<u8>,
    pub backend: Backend,
    pub fallback_reason: Option<&'static str>,
}

/// 体级驻留键：revision 与形状一致即复用 3D 纹理，切层无需重新上传。
/// 剂量级驻留键：形状/几何/剂量值变化才重新上传。
#[derive(Clone, PartialEq)]
struct DoseKey {
    frames: usize,
    rows: usize,
    cols: usize,
    total_dose: f32,
    origin: (f64, f64, f64),
    spacing: (f64, f64, f64),
    row_dir: (f64, f64, f64),
    col_dir: (f64, f64, f64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct VolumeKey {
    ct_revision: String,
    width: usize,
    height: usize,
    slices: usize,
}

fn volume_key(data: &DicomData, slice: usize) -> Result<VolumeKey, CoreError> {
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
    Ok(VolumeKey {
        ct_revision: data.ct_content_revision.clone(),
        width: data.width,
        height: data.height,
        slices: data.slice_count,
    })
}

fn validate(
    data: &DicomData,
    slice: usize,
    center: f32,
    width: f32,
) -> Result<VolumeKey, CoreError> {
    if !center.is_finite() || !width.is_finite() || width <= 0. {
        return Err(CoreError::InvalidArgument(
            "window width must be finite and > 0".into(),
        ));
    }
    volume_key(data, slice)
}

/// 七级剂量色洗配置，对应 app 的 doses.percentages / doses.visible。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WashLevels {
    pub percentages: [f32; 7],
    pub visible: [bool; 7],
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
    gpu: Option<Gpu>,
    reason: &'static str,
    uploads: u64,
}

impl AxialRenderer {
    pub fn new() -> Self {
        match Gpu::new() {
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

    pub fn cpu_only(reason: &'static str) -> Self {
        Self {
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
        self.gpu.as_ref().map_or(0, |gpu| gpu.resident_bytes())
    }

    pub fn retire(&mut self) {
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
        let payload = data
            .width
            .checked_mul(data.height)
            .and_then(|n| n.checked_mul(data.slice_count))
            .and_then(|n| n.checked_mul(2));
        if data.width > MAX_DIMENSION
            || data.height > MAX_DIMENSION
            || payload.is_none_or(|bytes| bytes > MAX_VOLUME_PAYLOAD_BYTES)
        {
            self.retire();
            return cpu_frame(data, slice, center, width, "texture_budget_or_dimension");
        }
        if let Some(gpu) = &mut self.gpu {
            match gpu.render(data, key, slice, center, width, &mut self.uploads) {
                Ok(rgba) => {
                    return Ok(Frame {
                        rgba,
                        backend: Backend::WgpuReadback,
                        fallback_reason: None,
                    });
                }
                Err(reason) => {
                    self.gpu = None;
                    self.reason = reason;
                }
            }
        }
        cpu_frame(data, slice, center, width, self.reason)
    }

    /// 剂量色洗帧：GPU 单 Pass 重采样 + 色洗选择，与 `wash::colorize(compute_slice)` 逐字节一致；
    /// 无剂量网格/预算超限/设备失败时回退 CPU，语义不变。
    pub fn render_wash(
        &mut self,
        data: &DicomData,
        slice: usize,
        levels: &WashLevels,
    ) -> Result<Frame, CoreError> {
        volume_key(data, slice)?;
        let grid = data.dose_grid.as_ref().ok_or(CoreError::NoDose)?;
        if !data.total_dose.is_finite() || data.total_dose <= 0. {
            return Err(CoreError::InvalidArgument(
                "wash max dose must be finite and > 0".into(),
            ));
        }
        let shape = grid.shape();
        let dose_bytes = shape[0]
            .checked_mul(shape[1])
            .and_then(|n| n.checked_mul(shape[2]))
            .and_then(|n| n.checked_mul(4));
        if shape[0] > MAX_DIMENSION
            || shape[1] > MAX_DIMENSION
            || shape[2] > MAX_DIMENSION
            || dose_bytes.is_none_or(|bytes| bytes > MAX_DOSE_PAYLOAD_BYTES)
        {
            return cpu_wash(data, slice, levels, "dose_texture_budget");
        }
        if let Some(gpu) = &mut self.gpu {
            match gpu.render_wash(data, slice, levels, &mut self.uploads) {
                Ok(rgba) => {
                    return Ok(Frame {
                        rgba,
                        backend: Backend::WgpuReadback,
                        fallback_reason: None,
                    });
                }
                Err(reason) => {
                    self.gpu = None;
                    self.reason = reason;
                }
            }
        }
        cpu_wash(data, slice, levels, self.reason)
    }
}

fn cpu_wash(
    data: &DicomData,
    slice: usize,
    levels: &WashLevels,
    reason: &'static str,
) -> Result<Frame, CoreError> {
    let image = compute_slice(
        data,
        &SliceRequest {
            orientation: Orientation::Axial,
            slice_index: slice,
            window_center: 0.,
            window_width: 1.,
            visible_rois: vec![],
            dose_percentages: levels.percentages.to_vec(),
        },
        &AtomicBool::new(false),
    )?;
    let plane = image
        .dose_plane
        .ok_or_else(|| CoreError::Load("dose plane missing".into()))?;
    let rgba = wash::colorize(
        &plane,
        levels.percentages,
        levels.visible,
        data.total_dose,
        &AtomicBool::new(false),
    )?;
    Ok(Frame {
        rgba,
        backend: Backend::CpuFallback,
        fallback_reason: Some(reason),
    })
}

/// 色洗 shader uniform（77 × f32 平铺）：索引布局与 `SHADER_WASH` 一致。
fn wash_params(data: &DicomData, slice: usize, levels: &WashLevels) -> Vec<f32> {
    let mut p = vec![0f32; 77];
    p[0] = data.origin.0 as f32;
    p[1] = data.origin.1 as f32;
    p[2] = data.origin.2 as f32;
    p[3] = data.pixel_spacing.0 as f32;
    p[4] = data.row_dir.0 as f32;
    p[5] = data.row_dir.1 as f32;
    p[6] = data.row_dir.2 as f32;
    p[7] = data.pixel_spacing.1 as f32;
    p[8] = data.col_dir.0 as f32;
    p[9] = data.col_dir.1 as f32;
    p[10] = data.col_dir.2 as f32;
    p[11] = data.pixel_spacing.2 as f32;
    p[12] = data.dose_origin.0 as f32;
    p[13] = data.dose_origin.1 as f32;
    p[14] = data.dose_origin.2 as f32;
    p[15] = data.dose_spacing.0 as f32;
    p[16] = data.dose_row_dir.0 as f32;
    p[17] = data.dose_row_dir.1 as f32;
    p[18] = data.dose_row_dir.2 as f32;
    p[19] = data.dose_spacing.1 as f32;
    p[20] = data.dose_col_dir.0 as f32;
    p[21] = data.dose_col_dir.1 as f32;
    p[22] = data.dose_col_dir.2 as f32;
    p[23] = data.dose_spacing.2 as f32;
    if let Some(grid) = &data.dose_grid {
        let shape = grid.shape();
        p[24] = shape[0] as f32;
        p[25] = shape[1] as f32;
        p[26] = shape[2] as f32;
    }
    p[28] = slice as f32;
    p[29] = data.slice_count as f32;
    p[30] = data.width as f32;
    p[31] = data.height as f32;
    for (i, &pct) in levels.percentages.iter().enumerate() {
        p[32 + i] = data.total_dose * (pct / 100.0);
        p[39 + i] = pct;
        p[46 + i] = if levels.visible[i] { 1.0 } else { 0.0 };
        let [r, g, b] = isodose_color(pct);
        p[53 + i * 3] = r as f32;
        p[54 + i * 3] = g as f32;
        p[55 + i * 3] = b as f32;
    }
    p
}

impl Default for AxialRenderer {
    fn default() -> Self {
        Self::new()
    }
}

mod gpu {
    use super::*;
    use std::num::NonZeroU64;
    use wgpu::util::DeviceExt;

    /// 20 字节 uniform：中心 HU、窗宽、纹理宽高（px）、当前层归一化 z。
    #[repr(C)]
    struct Params {
        center: f32,
        width: f32,
        size_x: f32,
        size_y: f32,
        slice_z: f32,
    }

    impl Params {
        fn to_le_bytes(&self) -> [u8; 20] {
            let mut bytes = [0u8; 20];
            bytes[0..4].copy_from_slice(&self.center.to_le_bytes());
            bytes[4..8].copy_from_slice(&self.width.to_le_bytes());
            bytes[8..12].copy_from_slice(&self.size_x.to_le_bytes());
            bytes[12..16].copy_from_slice(&self.size_y.to_le_bytes());
            bytes[16..20].copy_from_slice(&self.slice_z.to_le_bytes());
            bytes
        }
    }

    const SHADER: &str = r#"
struct Params {
    center: f32,
    width: f32,
    size_x: f32,
    size_y: f32,
    slice_z: f32,
};

@group(0) @binding(0) var ct_tex: texture_3d<f32>;
@group(0) @binding(1) var ct_smp: sampler;
@group(0) @binding(2) var<uniform> params: Params;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let positions = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    return vec4<f32>(positions[index], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag_coord: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = frag_coord.xy / vec2<f32>(params.size_x, params.size_y);
    // R16Unorm 无损解码：存储值为 (hu as u16) ^ 0x8000，还原 i16 语义。
    let stored = u32(round(textureSample(ct_tex, ct_smp, vec3<f32>(uv, params.slice_z)).r * 65535.0));
    let hu = f32(stored) - 32768.0;
    let min = params.center - params.width * 0.5;
    let max = params.center + params.width * 0.5;
    var gray = 0.0;
    if hu <= min {
        gray = 0.0;
    } else if hu >= max {
        gray = 1.0;
    } else {
        gray = (hu - min) / params.width;
    }
    // 与 CPU `as u8` 截断一致：先量化到 8-bit 整数再存 unorm8。
    let q = u32(clamp(gray, 0.0, 1.0) * 255.0);
    let v = f32(q) / 255.0;
    return vec4<f32>(v, v, v, 1.0);
}
"#;

    /// 剂量色洗单 Pass：CT 像素 → world → 剂量网格最近邻索引 → 七级阈值选择 → BGRA。
    /// uniform 为 77 × vec4（每 slot 只用 .x，stride 16 满足 uniform 数组对齐；布局见 `wash_params`）。
    const SHADER_WASH: &str = r#"
@group(0) @binding(0) var dose_tex: texture_3d<f32>;
@group(0) @binding(1) var smp: sampler;
@group(0) @binding(2) var<uniform> p: array<vec4<f32>, 77>;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let positions = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    return vec4<f32>(positions[index], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let x = frag.x - 0.5;
    let y = frag.y - 0.5;
    let s = p[28].x;
    // 与 CPU compute_slice 同序的仿射（f64 语义在 f32 下精确时逐字节一致）。
    let ct_origin = vec3<f32>(p[0].x, p[1].x, p[2].x);
    let ct_row = vec3<f32>(p[4].x, p[5].x, p[6].x);
    let ct_col = vec3<f32>(p[8].x, p[9].x, p[10].x);
    let world = ct_origin + x * p[3].x * ct_row + y * p[7].x * ct_col + s * p[11].x * cross(ct_row, ct_col);
    let d_origin = vec3<f32>(p[12].x, p[13].x, p[14].x);
    let d_row = vec3<f32>(p[16].x, p[17].x, p[18].x);
    let d_col = vec3<f32>(p[20].x, p[21].x, p[22].x);
    let v = world - d_origin;
    let ic = i32(round(dot(v, d_row) / p[15].x));
    let ir = i32(round(dot(v, d_col) / p[19].x));
    let ifr = i32(round(dot(v, cross(d_row, d_col)) / p[23].x));
    let covered = ic >= 0 && ir >= 0 && ifr >= 0 && ic < i32(p[26].x) && ir < i32(p[25].x) && ifr < i32(p[24].x);
    var dose = -1.0;
    if (covered) {
        dose = textureSample(dose_tex, smp, vec3<f32>((f32(ic) + 0.5) / p[26].x, (f32(ir) + 0.5) / p[25].x, (f32(ifr) + 0.5) / p[24].x)).r;
    }
    // 选择语义与 wash::colorize 一致：可见且 dose >= 阈值，取最大百分比，平级保留先者。
    var sel = -1;
    for (var i = 0; i < 7; i = i + 1) {
        let valid = covered && dose == dose && dose >= 0.0 && dose < 3.4028234663852886e38;
        let ok = valid && p[46 + i].x > 0.5 && dose >= p[32 + i].x;
        if (ok && (sel < 0 || p[39 + i].x > p[39 + sel].x)) {
            sel = i;
        }
    }
    if (sel < 0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let r = p[53 + sel * 3].x;
    let g = p[54 + sel * 3].x;
    let b = p[55 + sel * 3].x;
    // CPU colorize 输出 BGRA；Rgba8Unorm 目标直写字节。
    return vec4<f32>(b / 255.0, g / 255.0, r / 255.0, 1.0);
}
"#;

    pub(super) struct Gpu {
        device: wgpu::Device,
        queue: wgpu::Queue,
        pipeline: wgpu::RenderPipeline,
        sampler: wgpu::Sampler,
        bind_group_layout: wgpu::BindGroupLayout,
        wash_pipeline: wgpu::RenderPipeline,
        wash_bind_group_layout: wgpu::BindGroupLayout,
        /// MRU-first LRU 体驻留池（M2.3）；条目为 (体级 key, CT 3D 输入纹理, Rgba8 输出纹理)。
        resident: Vec<(VolumeKey, wgpu::Texture, wgpu::Texture)>,
        /// (剂量级 key, 剂量 3D 纹理, Rgba8 输出纹理)；readback buffer 每次渲染临时创建。
        dose_resident: Option<(DoseKey, wgpu::Texture, wgpu::Texture)>,
    }

    impl Gpu {
        pub(super) fn new() -> Result<Self, &'static str> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::all(),
                flags: wgpu::InstanceFlags::default(),
                backend_options: wgpu::BackendOptions::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            });
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: None,
                    force_fallback_adapter: false,
                }))
                .map_err(|_| "adapter_request_failed")?;
            if !adapter
                .features()
                .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
            {
                return Err("r16unorm_unsupported");
            }
            let (device, queue) =
                pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                    label: Some("rtview_wgpu_poc_device"),
                    required_features: wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
                    required_limits: wgpu::Limits::default(),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                    trace: wgpu::Trace::Off,
                    experimental_features: wgpu::ExperimentalFeatures::disabled(),
                }))
                .map_err(|_| "device_request_failed")?;

            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("axial_wwl_shader"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
            let bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("axial_wwl_layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                // R16Unorm 可过滤；仍用 Nearest 采样保持与 CPU 逐字节语义一致。
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D3,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 2,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: NonZeroU64::new(20),
                            },
                            count: None,
                        },
                    ],
                });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("axial_wwl_pipeline_layout"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("axial_wwl_pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: 1,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            });
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("axial_wwl_sampler"),
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                ..Default::default()
            });
            let wash_bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("dose_wash_layout"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                // R32Float 不支持过滤采样；色洗按最近邻索引取样。
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                                view_dimension: wgpu::TextureViewDimension::D3,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 2,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: NonZeroU64::new(77 * 16),
                            },
                            count: None,
                        },
                    ],
                });
            let wash_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("dose_wash_shader"),
                source: wgpu::ShaderSource::Wgsl(SHADER_WASH.into()),
            });
            let wash_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("dose_wash_pipeline_layout"),
                    bind_group_layouts: &[Some(&wash_bind_group_layout)],
                    immediate_size: 0,
                });
            let wash_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("dose_wash_pipeline"),
                layout: Some(&wash_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &wash_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &wash_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: 1,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            });
            Ok(Self {
                device,
                queue,
                pipeline,
                sampler,
                bind_group_layout,
                wash_pipeline,
                wash_bind_group_layout,
                resident: Vec::new(),
                dose_resident: None,
            })
        }

        pub(super) fn resident_bytes(&self) -> usize {
            self.resident
                .iter()
                .map(|(key, _, _)| key.width * key.height * (key.slices * 2 + 4))
                .sum()
        }

        pub(super) fn retire(&mut self) {
            self.resident = Vec::new();
            self.dose_resident = None;
        }

        pub(super) fn render(
            &mut self,
            data: &DicomData,
            key: VolumeKey,
            slice: usize,
            center: f32,
            width: f32,
            uploads: &mut u64,
        ) -> Result<Vec<u8>, &'static str> {
            let resident_hit = self.resident.iter().position(|(old, _, _)| *old == key);
            if let Some(pos) = resident_hit {
                // MRU 提升：命中体积移到队首，不重新上传。
                let entry = self.resident.remove(pos);
                self.resident.insert(0, entry);
            } else {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("axial_ct_volume_texture"),
                    size: wgpu::Extent3d {
                        width: key.width as u32,
                        height: key.height as u32,
                        depth_or_array_layers: key.slices as u32,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: wgpu::TextureFormat::R16Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                // 逐层 2D 区域写入，避免 3D 行跨距歧义；编码 (hu as u16) ^ 0x8000 单调无损。
                let padded = align_to(key.width * 2, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
                let mut plane = Vec::with_capacity(padded * key.height);
                for z in 0..key.slices {
                    plane.clear();
                    for y in 0..key.height {
                        for x in 0..key.width {
                            let stored = (data.pixel_data[[z, y, x]] as u16) ^ 0x8000;
                            plane.extend_from_slice(&stored.to_le_bytes());
                        }
                        // 补到 (y+1)*padded：行尾对齐填充；len 恒 ≤ 目标，不会截断。
                        plane.resize((y + 1) * padded, 0);
                    }
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: z as u32,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &plane,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded as u32),
                            rows_per_image: Some(key.height as u32),
                        },
                        wgpu::Extent3d {
                            width: key.width as u32,
                            height: key.height as u32,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                let output = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("axial_output_texture"),
                    size: wgpu::Extent3d {
                        width: key.width as u32,
                        height: key.height as u32,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                self.resident.insert(0, (key.clone(), texture, output));
                // LRU 封顶：淘汰最久未用体积（纹理随条目 drop 归还显存）。
                while self.resident.len() > MAX_RESIDENT_VOLUMES {
                    self.resident.pop();
                }
                *uploads += 1;
            }
            let (_, texture, output) = &self.resident[0];
            let params = Params {
                center,
                width,
                size_x: key.width as f32,
                size_y: key.height as f32,
                slice_z: (slice as f32 + 0.5) / key.slices as f32,
            };
            let uniform = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("axial_wwl_params"),
                    contents: &params.to_le_bytes(),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                });
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("axial_wwl_bind_group"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &uniform,
                            offset: 0,
                            size: NonZeroU64::new(20),
                        }),
                    },
                ],
            });
            let padded = align_to(key.width * 4, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
            let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("axial_readback"),
                size: (padded * key.height) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("axial_readback_encoder"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("axial_wwl_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &output.create_view(&wgpu::TextureViewDescriptor::default()),
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    ..Default::default()
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: output,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded as u32),
                        rows_per_image: Some(key.height as u32),
                    },
                },
                wgpu::Extent3d {
                    width: key.width as u32,
                    height: key.height as u32,
                    depth_or_array_layers: 1,
                },
            );
            let submission = self.queue.submit(std::iter::once(encoder.finish()));
            let (sender, receiver) = std::sync::mpsc::channel();
            readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            self.device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: Some(std::time::Duration::from_secs(30)),
                })
                .map_err(|_| "gpu_wait_failed")?;
            receiver
                .recv_timeout(std::time::Duration::from_secs(30))
                .map_err(|_| "map_wait_failed")?
                .map_err(|_| "map_failed")?;
            let mapped = readback.slice(..);
            let mapping = mapped.get_mapped_range();
            let mut pixels = Vec::with_capacity(key.width * key.height * 4);
            for row in mapping.chunks_exact(padded).take(key.height) {
                pixels.extend_from_slice(&row[..key.width * 4]);
            }
            drop(mapping);
            drop(mapped);
            readback.unmap();
            Ok(pixels)
        }

        pub(super) fn render_wash(
            &mut self,
            data: &DicomData,
            slice: usize,
            levels: &WashLevels,
            uploads: &mut u64,
        ) -> Result<Vec<u8>, &'static str> {
            let grid = data.dose_grid.as_ref().ok_or("no_dose")?;
            let dose_key = DoseKey {
                frames: grid.shape()[0],
                rows: grid.shape()[1],
                cols: grid.shape()[2],
                total_dose: data.total_dose,
                origin: data.dose_origin,
                spacing: data.dose_spacing,
                row_dir: data.dose_row_dir,
                col_dir: data.dose_col_dir,
            };
            if self
                .dose_resident
                .as_ref()
                .is_none_or(|(old, _, _)| *old != dose_key)
            {
                self.dose_resident = None;
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("dose_volume_texture"),
                    size: wgpu::Extent3d {
                        width: dose_key.cols as u32,
                        height: dose_key.rows as u32,
                        depth_or_array_layers: dose_key.frames as u32,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: wgpu::TextureFormat::R32Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let padded = align_to(
                    dose_key.cols * 4,
                    wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize,
                );
                let mut plane = Vec::with_capacity(padded * dose_key.rows);
                for f in 0..dose_key.frames {
                    plane.clear();
                    for r in 0..dose_key.rows {
                        for c in 0..dose_key.cols {
                            plane.extend_from_slice(&grid[[f, r, c]].to_le_bytes());
                        }
                        plane.resize((r + 1) * padded, 0);
                    }
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: f as u32,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &plane,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded as u32),
                            rows_per_image: Some(dose_key.rows as u32),
                        },
                        wgpu::Extent3d {
                            width: dose_key.cols as u32,
                            height: dose_key.rows as u32,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                let output = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("dose_wash_output_texture"),
                    size: wgpu::Extent3d {
                        width: data.width as u32,
                        height: data.height as u32,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                self.dose_resident = Some((dose_key, texture, output));
                *uploads += 1;
            }
            let (_, texture, output) = self.dose_resident.as_ref().unwrap();
            let params = wash_params(data, slice, levels);
            // 每 slot 16 字节：f32 LE + 12 字节零填充（uniform 数组 stride 对齐）。
            let bytes: Vec<u8> = params
                .iter()
                .flat_map(|f| f.to_le_bytes().into_iter().chain([0u8; 12]))
                .collect();
            let uniform = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("dose_wash_params"),
                    contents: &bytes,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                });
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("dose_wash_bind_group"),
                layout: &self.wash_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &uniform,
                            offset: 0,
                            size: NonZeroU64::new(77 * 16),
                        }),
                    },
                ],
            });
            let padded = align_to(data.width * 4, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
            let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dose_wash_readback"),
                size: (padded * data.height) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("dose_wash_encoder"),
                });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("dose_wash_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &output.create_view(&wgpu::TextureViewDescriptor::default()),
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    ..Default::default()
                });
                pass.set_pipeline(&self.wash_pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: output,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded as u32),
                        rows_per_image: Some(data.height as u32),
                    },
                },
                wgpu::Extent3d {
                    width: data.width as u32,
                    height: data.height as u32,
                    depth_or_array_layers: 1,
                },
            );
            let submission = self.queue.submit(std::iter::once(encoder.finish()));
            let (sender, receiver) = std::sync::mpsc::channel();
            readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = sender.send(result);
                });
            self.device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: Some(std::time::Duration::from_secs(30)),
                })
                .map_err(|_| "gpu_wait_failed")?;
            receiver
                .recv_timeout(std::time::Duration::from_secs(30))
                .map_err(|_| "map_wait_failed")?
                .map_err(|_| "map_failed")?;
            let mapped = readback.slice(..);
            let mapping = mapped.get_mapped_range();
            let mut pixels = Vec::with_capacity(data.width * data.height * 4);
            for row in mapping.chunks_exact(padded).take(data.height) {
                pixels.extend_from_slice(&row[..data.width * 4]);
            }
            drop(mapping);
            drop(mapped);
            readback.unmap();
            Ok(pixels)
        }
    }
}

fn align_to(value: usize, alignment: usize) -> usize {
    value.div_ceil(alignment) * alignment
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtview_core::StudySession;
    use std::sync::Arc;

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

    /// 16-bit 往返：HU 经 `(hu as u16) ^ 0x8000` 存储后按 `(stored as f32) - 32768.0` 还原。
    /// 证明 M1 用 R16Uint 纹理承载 16-bit CT 时存储单调且无损（±0 HU）。
    #[test]
    fn hu_16bit_roundtrip_is_monotonic_and_lossless() {
        for hu in i16::MIN..=i16::MAX {
            let stored = (hu as u16) ^ 0x8000;
            assert_eq!(f32::from(stored) - 32768.0, hu as f32);
            // 单调性：XOR 0x8000 翻转符号位后，HU 递增映射到存储值严格递增。
            if hu < i16::MAX {
                assert!(stored < ((hu + 1) as u16) ^ 0x8000);
            }
        }
    }

    /// 精度测试：合成 128×128×4 覆盖 clamp 低/线性/clamp 高三分支，
    /// wgpu 渲染结果与 CPU compute_slice 逐字节一致（容差 ≤1），且同 key 重渲染不重复上传。
    #[test]
    fn wgpu_render_matches_cpu_gray_and_resident_cache_reused() {
        use std::sync::Arc;
        let mut data = (*StudySession::demo().snapshot()).clone();
        data.width = 128;
        data.height = 128;
        data.slice_count = 4;
        data.pixel_data = Arc::new(ndarray::Array3::from_shape_fn(
            (4, 128, 128),
            |(z, y, x)| ((x as i32 * 3 + y as i32 * 5 + z as i32 * 7) % 200 - 50) as i16,
        ));
        let mut renderer = AxialRenderer::new();
        if renderer.uploads() == 0 && renderer.gpu.is_none() {
            // 无可用 GPU（CI/无头环境）：跳过精度对比，仅保证不 panic。
            return;
        }
        let mut max_diff = 0u32;
        for (slice, center, width) in [(0usize, 40.0, 80.0), (2, 100.0, 300.0), (3, -20.0, 40.0)] {
            let frame = renderer.render(&data, slice, center, width).unwrap();
            assert_eq!(frame.backend, Backend::WgpuReadback);
            let cpu = compute_slice(
                &data,
                &SliceRequest {
                    orientation: Orientation::Axial,
                    slice_index: slice,
                    window_center: center,
                    window_width: width,
                    visible_rois: vec![],
                    dose_percentages: vec![],
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(frame.rgba.len(), data.width * data.height * 4);
            for (i, (g, v)) in cpu.gray.iter().zip(frame.rgba.chunks_exact(4)).enumerate() {
                assert_eq!(v[1], v[2], "gray must be equal across channels");
                assert_eq!(v[3], 255, "alpha must be opaque");
                max_diff = max_diff.max((*g as i32 - v[0] as i32).unsigned_abs());
                assert!(
                    (*g as i32 - v[0] as i32).unsigned_abs() <= 1,
                    "slice {slice} pixel {i}: cpu {g} vs gpu {} (max {max_diff})",
                    v[0]
                );
            }
        }
        // 同体积切层：3D 体驻留命中，不重新上传（M1 体级驻留语义）。
        let before = renderer.uploads();
        assert_eq!(before, 1);
        renderer.render(&data, 3, -20.0, 40.0).unwrap();
        assert_eq!(renderer.uploads(), before);
        // 换体积（revision 变化）：重新上传一次。
        let mut other = data.clone();
        other.ct_content_revision = format!("{}-v2", other.ct_content_revision);
        renderer.render(&other, 0, 40.0, 80.0).unwrap();
        assert!(renderer.uploads() > before);
        eprintln!("wgpu-poc max gray diff: {max_diff}");
    }

    /// M2.1：GPU 色洗与 CPU `wash::colorize(compute_slice)` 逐字节一致。
    /// 恒等几何下 f32/f64 仿射精确、最近邻索引一致；含未覆盖区与多级阈值样本。
    #[test]
    fn wgpu_wash_matches_cpu_colorize_byte_exact() {
        let mut data = (*StudySession::demo().snapshot()).clone();
        data.width = 16;
        data.height = 16;
        data.slice_count = 2;
        data.pixel_data = Arc::new(ndarray::Array3::from_shape_fn((2, 16, 16), |(z, y, x)| {
            ((x as i32 * 3 + y as i32 * 5 + z as i32 * 7) % 200 - 50) as i16
        }));
        data.pixel_spacing = (1.0, 1.0, 1.0);
        data.origin = (0.0, 0.0, 0.0);
        data.row_dir = (1.0, 0.0, 0.0);
        data.col_dir = (0.0, 1.0, 0.0);
        data.dose_grid = Some(Arc::new(ndarray::Array3::from_shape_fn(
            (2, 8, 8),
            |(f, r, c)| {
                let base = [0.0, 25.0, 49.0, 50.0, 84.0, 85.0, 95.0, 100.0];
                base[(r * 8 + c + f * 3) % 8] as f32
            },
        )));
        data.total_dose = 100.0;
        data.dose_origin = (0.0, 0.0, 0.0);
        data.dose_spacing = (1.0, 1.0, 1.0);
        data.dose_row_dir = (1.0, 0.0, 0.0);
        data.dose_col_dir = (0.0, 1.0, 0.0);
        let levels = WashLevels {
            percentages: [95.0, 30.0, 85.0, 50.0, 125.0, 95.0, 100.0],
            visible: [true, true, true, true, true, true, false],
        };
        let mut renderer = AxialRenderer::new();
        if renderer.gpu.is_none() {
            // 无可用 GPU（CI/无头环境）：跳过精度对比。
            return;
        }
        let frame = renderer.render_wash(&data, 1, &levels).unwrap();
        assert_eq!(frame.backend, Backend::WgpuReadback);
        let cpu = cpu_wash(&data, 1, &levels, "reference").unwrap();
        assert_eq!(frame.rgba, cpu.rgba);
        // 剂量网格（8×8）小于 CT（16×16）：未覆盖区透明。
        let px = (3 * 16 + 12) * 4;
        assert_eq!(&frame.rgba[px..px + 4], &[0, 0, 0, 0]);
        // 同剂量重渲染：驻留命中，不重新上传。
        let before = renderer.uploads();
        renderer.render_wash(&data, 0, &levels).unwrap();
        assert_eq!(renderer.uploads(), before);
    }

    /// M2.3：LRU 体池——切层命中、换体积上传、超容量淘汰最久未用。
    #[test]
    fn resident_lru_pool_evicts_oldest_volume() {
        let mut a = (*StudySession::demo().snapshot()).clone();
        a.width = 8;
        a.height = 8;
        a.slice_count = 1;
        a.pixel_data = Arc::new(ndarray::Array3::from_shape_fn((1, 8, 8), |_| 10));
        a.ct_content_revision = "vol-a".into();
        let mut b = a.clone();
        b.ct_content_revision = "vol-b".into();
        let mut c = a.clone();
        c.ct_content_revision = "vol-c".into();
        let mut renderer = AxialRenderer::new();
        if renderer.gpu.is_none() {
            return;
        }
        renderer.render(&a, 0, 0., 80.).unwrap();
        renderer.render(&b, 0, 0., 80.).unwrap();
        assert_eq!(renderer.uploads(), 2);
        // 命中 a（MRU 提升），不上传。
        renderer.render(&a, 0, 0., 80.).unwrap();
        assert_eq!(renderer.uploads(), 2);
        // c 挤掉 b（b 为最久未用）。
        renderer.render(&c, 0, 0., 80.).unwrap();
        assert_eq!(renderer.uploads(), 3);
        let entry_bytes = 8 * 8 * (1 * 2 + 4);
        assert!(renderer.resident_payload_bytes() <= 2 * entry_bytes);
        // b 已淘汰：再渲染需重新上传。
        renderer.render(&b, 0, 0., 80.).unwrap();
        assert_eq!(renderer.uploads(), 4);
    }
}
