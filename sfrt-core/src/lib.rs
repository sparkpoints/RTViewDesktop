//! SFRT（立体分次放疗）轮廓生成核心：纯计算，无 GUI 依赖。
//!
//! 第一批（确定性子集）：Lattice（SCP/AC/HCP）、SCART（STV）、Tomo-Disk、
//! 球→每层轮廓栅格化、rings & body、RTSTRUCT 写回。
//! 第二批：CVT3D（质心 Voronoi）、NACVT（物理化自适应）、SFRTO(Auto)（R/D/位姿自动搜索）。
//!
//! 全部算法直接工作在患者坐标系（LPS），内部单位一律 mm。
pub mod contour;
pub mod geometry;
pub mod lattice;
pub mod nacvt;
pub mod output;
pub mod scart;
pub mod sfrto;
pub mod tomo;

pub use contour::{rasterize_spheres, rings_and_body, RingsConfig};
pub use geometry::layers::RoiLayers;
pub use lattice::{generate_points, LatticePattern};
pub use nacvt::{generate as nacvt_generate, NacvtParams, NacvtResult};
pub use output::rtstruct::write_rtstruct;
pub use scart::{generate as scart_generate, ScartMode};
pub use sfrto::{optimize as sfrto_optimize, SfrtoResult};
pub use tomo::{generate_slabs, TomoDiskParams};

use std::sync::atomic::{AtomicBool, Ordering};

/// 协作式取消（与 rtview-core 同语义；其 check_cancel 为 pub(crate) 不可外部复用）。
pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<(), rtview_core::CoreError> {
    if cancel.load(Ordering::Relaxed) {
        Err(rtview_core::CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// 算法族与参数。
#[derive(Clone, Debug)]
pub enum SfRtAlgorithm {
    Lattice {
        pattern: LatticePattern,
        radius: f64,
        spacing: f64,
        offset: [f64; 3],
        rotation_deg: [f64; 3],
        clip: bool,
    },
    Scart {
        mode: ScartMode,
        shell: bool,
    },
    TomoDisk {
        radius: f64,
        spacing_z: f64,
        thickness: f64,
        margin: f64,
        target_ratio: Option<f64>,
    },
    /// CVT3D（§4.5）：质心 Voronoi 均匀分布；球半径由 GUI R 设定，D 决定密度。
    Cvt3D {
        radius: f64,
        spacing: f64,
        clip: bool,
    },
    /// NACVT（§6）：体积比约束的自适应球集合；R/D 由内部物理推导，GUI 仅提供可选目标比。
    Nacvt {
        target_ratio: Option<f64>,
        iterations: usize,
        clip: bool,
    },
    /// SFRTO(Auto)（§4.6）：自动搜索 R/D/offset/rotation，以 HCP + 最优位姿生成。
    Sfrto {
        clip: bool,
    },
}

/// 输入 ROI：名称 + 每轮廓的 f64 LPS 点集（由 `DicomRoi` 转换而来）。
#[derive(Clone, Debug)]
pub struct RoiInput {
    pub name: String,
    pub contours: Vec<Vec<[f64; 3]>>,
}

impl RoiInput {
    /// 由 `rtview-core` 的 `DicomRoi` 构造输入；f32→f64。
    pub fn from_dicom(roi: &rtview_core::DicomRoi) -> Self {
        let contours = roi
            .contours
            .iter()
            .map(|c| {
                c.points
                    .chunks_exact(3)
                    .map(|p| [p[0] as f64, p[1] as f64, p[2] as f64])
                    .collect()
            })
            .collect();
        Self {
            name: roi.name.clone(),
            contours,
        }
    }
}

/// 单个峰区球（mm）。
#[derive(Clone, Copy, Debug)]
pub struct Sphere {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub r: f64,
}

/// 单层闭合轮廓（mm，2D，z 已重打到目标层）。
#[derive(Clone, Debug)]
pub struct Contour {
    pub z: f64,
    pub points: Vec<[f64; 2]>,
}

/// 一组同心环轮廓（用于 rings 后处理）。
#[derive(Clone, Debug)]
pub struct RingSet {
    pub name_suffix: String,
    pub contours: Vec<Contour>,
}

/// 结果统计量。
#[derive(Clone, Copy, Debug, Default)]
pub struct SfRtStats {
    pub sphere_count: usize,
    pub volume_ratio: f64,
    pub mean_r: f64,
    pub mean_d: f64,
    pub min_d: f64,
    pub elapsed_ms: u128,
}

/// 算法输出。
#[derive(Clone, Debug, Default)]
pub struct SfRtResult {
    pub spheres: Vec<Sphere>,
    pub main: Vec<Contour>,
    /// GTV − 球（峰谷避让结构）。
    pub body: Vec<Contour>,
    /// NT1 = 患者 body − 球 − 全部环（需 body_roi；正常组织区）。
    pub nt1: Vec<Contour>,
    pub rings: Vec<RingSet>,
    pub stats: SfRtStats,
}

impl SfRtResult {
    /// 转为 `DicomRoi` 列表（峰区 + body + rings）；z 取 CT 层位，每 contour ≥4 点。
    pub fn to_dicom_rois(&self, base_name: &str, next_number: i32) -> Vec<rtview_core::DicomRoi> {
        let mut out = Vec::new();
        let mut number = next_number;
        let push = |out: &mut Vec<rtview_core::DicomRoi>,
                    number: &mut i32,
                    name: String,
                    contours: &[Contour]| {
            let roi_contours = contours
                .iter()
                .filter(|c| !c.points.is_empty())
                .map(|c| {
                    let pts: Vec<f32> = c
                        .points
                        .iter()
                        .flat_map(|p| [p[0] as f32, p[1] as f32, c.z as f32])
                        .collect();
                    rtview_core::RoiContour { points: pts }
                })
                .collect();
            out.push(rtview_core::DicomRoi {
                name,
                number: *number,
                contours: roi_contours,
                color: [0, 0, 0],
            });
            *number += 1;
        };

        if !self.main.is_empty() {
            let (r, d) = (self.stats.mean_r, self.stats.mean_d);
            let name = if r > 0.0 {
                format!("{}_sfrt_{r:.1}_{d:.1}", base_name)
            } else {
                format!("{base_name}_sfrt")
            };
            push(&mut out, &mut number, name, &self.main);
        }
        if !self.body.is_empty() {
            push(
                &mut out,
                &mut number,
                format!("{base_name}_GTV-Vertex"),
                &self.body,
            );
        }
        if !self.nt1.is_empty() {
            push(&mut out, &mut number, format!("{base_name}_NT1"), &self.nt1);
        }
        for ring in &self.rings {
            push(
                &mut out,
                &mut number,
                format!("{base_name}_{}", ring.name_suffix),
                &ring.contours,
            );
        }
        out
    }
}

/// 统一入口：按算法生成 SFRT 轮廓。
pub fn run(req: &SfRtRequest, cancel: &AtomicBool) -> Result<SfRtResult, rtview_core::CoreError> {
    let start = std::time::Instant::now();
    let layers = RoiLayers::from_contours(&req.roi.contours);
    let mut result = match &req.algorithm {
        SfRtAlgorithm::Lattice {
            pattern,
            radius,
            spacing,
            offset,
            rotation_deg,
            clip,
        } => {
            let eroded = layers.erode(5.0);
            let spheres = lattice::generate_points(
                &eroded,
                *pattern,
                *spacing,
                *offset,
                *rotation_deg,
                cancel,
            )?;
            let mut res = SfRtResult::default();
            res.spheres = spheres.clone();
            res.main =
                contour::rasterize_spheres(&spheres, &layers, *clip, &req.ct_z, 0.5, cancel)?;
            if req.body || req.rings.is_some() {
                let body_layers = req
                    .body_roi
                    .as_ref()
                    .map(|b| RoiLayers::from_contours(&b.contours));
                let (body, rings, nt1) = contour::rings_and_body(
                    &spheres,
                    &layers,
                    req.rings.as_ref(),
                    req.body,
                    body_layers.as_ref(),
                    cancel,
                )?;
                res.body = body;
                res.rings = rings;
                res.nt1 = nt1;
            }
            fill_stats(&mut res, &layers, *radius, *spacing);
            res
        }
        SfRtAlgorithm::Scart { mode, shell } => {
            let (stv, shell_c, _warn) = scart::generate(&layers, *mode, *shell, cancel)?;
            let mut res = SfRtResult::default();
            res.main = stv;
            res.body = shell_c.unwrap_or_default();
            res
        }
        SfRtAlgorithm::TomoDisk {
            radius,
            spacing_z,
            thickness,
            margin,
            target_ratio,
        } => {
            let params = tomo::TomoDiskParams {
                radius: *radius,
                spacing_z: *spacing_z,
                thickness: *thickness,
                margin: *margin,
                target_ratio: *target_ratio,
            };
            let main = tomo::generate_slabs(&layers, &params, &req.ct_z, cancel)?;
            let mut res = SfRtResult::default();
            res.main = main;
            res
        }
        SfRtAlgorithm::Cvt3D {
            radius,
            spacing,
            clip,
        } => {
            // CVT3D 不侵蚀（§4.5 无侵蚀定义；越界由 clip 处理）；球半径由 GUI R 设定。
            let mut spheres = lattice::generate_cvt(&layers, *spacing, 42, cancel)?;
            for s in &mut spheres {
                s.r = *radius;
            }
            let mut res = SfRtResult::default();
            res.spheres = spheres;
            res.main =
                contour::rasterize_spheres(&res.spheres, &layers, *clip, &req.ct_z, 0.5, cancel)?;
            if req.body || req.rings.is_some() {
                let body_layers = req
                    .body_roi
                    .as_ref()
                    .map(|b| RoiLayers::from_contours(&b.contours));
                let (body, rings, nt1) = contour::rings_and_body(
                    &res.spheres,
                    &layers,
                    req.rings.as_ref(),
                    req.body,
                    body_layers.as_ref(),
                    cancel,
                )?;
                res.body = body;
                res.rings = rings;
                res.nt1 = nt1;
            }
            fill_stats(&mut res, &layers, *radius, *spacing);
            res
        }
        SfRtAlgorithm::Nacvt {
            target_ratio,
            iterations,
            clip,
        } => {
            // NACVT 直接工作在原始 layers（内部按体积分档做形态学处理）；球半径自适应。
            let params = nacvt::NacvtParams {
                target_ratio: *target_ratio,
                iterations: *iterations,
                ..Default::default()
            };
            let out = nacvt::generate(&layers, &params, cancel)?;
            let mut res = SfRtResult::default();
            res.spheres = out.spheres.clone();
            res.main =
                contour::rasterize_spheres(&res.spheres, &layers, *clip, &req.ct_z, 0.5, cancel)?;
            if req.body || req.rings.is_some() {
                let body_layers = req
                    .body_roi
                    .as_ref()
                    .map(|b| RoiLayers::from_contours(&b.contours));
                let (body, rings, nt1) = contour::rings_and_body(
                    &res.spheres,
                    &layers,
                    req.rings.as_ref(),
                    req.body,
                    body_layers.as_ref(),
                    cancel,
                )?;
                res.body = body;
                res.rings = rings;
                res.nt1 = nt1;
            }
            res.stats.sphere_count = out.spheres.len();
            res.stats.mean_r = out.mean_r;
            res.stats.volume_ratio = out.volume_ratio;
            if out.spheres.len() > 1 {
                res.stats.min_d = min_pair_dist(&out.spheres);
                res.stats.mean_d = mean_pair_dist(&out.spheres);
            }
            res
        }
        SfRtAlgorithm::Sfrto { clip } => {
            let out = sfrto::optimize(&layers, 42, cancel)?;
            let mut res = SfRtResult::default();
            res.spheres = out.spheres.clone();
            res.main =
                contour::rasterize_spheres(&res.spheres, &layers, *clip, &req.ct_z, 0.5, cancel)?;
            if req.body || req.rings.is_some() {
                let body_layers = req
                    .body_roi
                    .as_ref()
                    .map(|b| RoiLayers::from_contours(&b.contours));
                let (body, rings, nt1) = contour::rings_and_body(
                    &res.spheres,
                    &layers,
                    req.rings.as_ref(),
                    req.body,
                    body_layers.as_ref(),
                    cancel,
                )?;
                res.body = body;
                res.rings = rings;
                res.nt1 = nt1;
            }
            fill_stats(&mut res, &layers, out.radius, out.spacing);
            res
        }
    };
    result.stats.elapsed_ms = start.elapsed().as_millis();
    Ok(result)
}

/// 运行请求。
#[derive(Clone, Debug)]
pub struct SfRtRequest {
    pub roi: RoiInput,
    pub algorithm: SfRtAlgorithm,
    pub rings: Option<RingsConfig>,
    pub body: bool,
    /// 患者体轮廓（NAME 含 BODY/EXTERNAL/PATIENT）：用于 NT1 = body−球−全部环；None 时 NT1 为空。
    pub body_roi: Option<RoiInput>,
    pub ct_z: Vec<f64>,
}

fn fill_stats(res: &mut SfRtResult, layers: &RoiLayers, r: f64, d: f64) {
    let n = res.spheres.len();
    res.stats.sphere_count = n;
    res.stats.mean_r = r;
    res.stats.mean_d = d;
    res.stats.min_d = d;
    if n > 1 {
        res.stats.min_d = min_pair_dist(&res.spheres);
        res.stats.mean_d = mean_pair_dist(&res.spheres);
    }
    let sphere_vol: f64 = res
        .spheres
        .iter()
        .map(|s| (4.0 / 3.0) * std::f64::consts::PI * s.r.powi(3))
        .sum();
    let vol = layers.volume();
    res.stats.volume_ratio = if vol > 0.0 { sphere_vol / vol } else { 0.0 };
}

fn dist(a: &Sphere, b: &Sphere) -> f64 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let dz = a.z - b.z;
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn min_pair_dist(spheres: &[Sphere]) -> f64 {
    let mut m = f64::INFINITY;
    for i in 0..spheres.len() {
        for j in (i + 1)..spheres.len() {
            m = m.min(dist(&spheres[i], &spheres[j]));
        }
    }
    m
}

fn mean_pair_dist(spheres: &[Sphere]) -> f64 {
    if spheres.len() < 2 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut count = 0u64;
    for i in 0..spheres.len() {
        for j in (i + 1)..spheres.len() {
            sum += dist(&spheres[i], &spheres[j]);
            count += 1;
        }
    }
    sum / count as f64
}
