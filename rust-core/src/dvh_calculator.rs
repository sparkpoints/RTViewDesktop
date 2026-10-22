use crate::{CoreError, DicomData, Rgb, RoiId, check_cancel};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DvhSample {
    pub dose: f32,
    pub volume: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DvhCoverage {
    /// 落在 ROI 轮廓掩膜内的 CT 体素数。
    pub masked_voxels: usize,
    /// 掩膜内同时处于剂量网格完整 8 邻域、计入 DVH 体积的体素数。
    pub sampled_voxels: usize,
}

impl DvhCoverage {
    /// 计入 DVH 体积的掩膜体素比例；没有掩膜体素时返回 None。
    pub fn sampled_fraction(self) -> Option<f64> {
        (self.masked_voxels > 0).then(|| self.sampled_voxels as f64 / self.masked_voxels as f64)
    }
}

/// RT-011 实验接口：复用 Local 路径得到的逐体素 histogram bin。
/// 掩膜与剂量三线性采样仍由 core 完成，调用方只能替换 histogram 计数后端。
#[derive(Clone, Debug, PartialEq)]
pub struct DvhHistogramInput {
    pub id: RoiId,
    pub name: String,
    pub color: Rgb,
    pub dose_step: f32,
    pub bin_count: usize,
    pub voxel_volume: f32,
    pub bin_indices: Vec<u32>,
    pub coverage: DvhCoverage,
}

impl DvhHistogramInput {
    pub fn cpu_counts(&self) -> Result<Vec<u32>, CoreError> {
        let mut counts = vec![0_u32; self.bin_count];
        for &index in &self.bin_indices {
            let count = counts.get_mut(index as usize).ok_or_else(|| {
                CoreError::InvalidArgument("DVH histogram bin index out of range".into())
            })?;
            *count = count.checked_add(1).ok_or_else(|| {
                CoreError::InvalidArgument("DVH histogram bin count overflow".into())
            })?;
        }
        Ok(counts)
    }

    /// 将后端计数恢复为既有 f32 histogram 累积顺序，避免改变曲线口径。
    pub fn into_curve(self, counts: &[u32], cancel: &AtomicBool) -> Result<DvhCurve, CoreError> {
        if self.bin_count == 0
            || !self.dose_step.is_finite()
            || self.dose_step <= 0.0
            || !self.voxel_volume.is_finite()
            || self.voxel_volume < 0.0
            || counts.len() != self.bin_count
        {
            return Err(CoreError::InvalidArgument(
                "invalid DVH histogram result shape".into(),
            ));
        }
        let total = counts.iter().try_fold(0_u64, |total, &count| {
            total.checked_add(u64::from(count)).ok_or_else(|| {
                CoreError::InvalidArgument("DVH histogram sample count overflow".into())
            })
        })?;
        if usize::try_from(total).ok() != Some(self.coverage.sampled_voxels) {
            return Err(CoreError::InvalidArgument(
                "DVH histogram sample count mismatch".into(),
            ));
        }
        let mut bins = vec![0.0_f32; self.bin_count];
        let mut visited = 0_usize;
        for (bin, &count) in bins.iter_mut().zip(counts) {
            for _ in 0..count {
                *bin += self.voxel_volume;
                visited += 1;
                if visited.is_multiple_of(4096) {
                    check_cancel(cancel)?;
                }
            }
        }
        let mut cumulative_vol = 0.0_f32;
        let mut points = Vec::with_capacity(self.bin_count);
        for i in (0..self.bin_count).rev() {
            cumulative_vol += bins[i];
            if i % 4096 == 0 {
                check_cancel(cancel)?;
            }
            points.push(DvhSample {
                dose: i as f32 * self.dose_step,
                volume: cumulative_vol,
            });
        }
        check_cancel(cancel)?;
        Ok(DvhCurve {
            id: self.id,
            name: self.name,
            color: self.color,
            points,
            coverage: self.coverage,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DvhCurve {
    pub id: RoiId,
    pub name: String,
    pub color: Rgb,
    /// 兼容旧 RPC：按剂量降序排列，体积单位 cm³。
    pub points: Vec<DvhSample>,
    /// 采样覆盖来源统计；不参与曲线点或 `statistics` 数值。
    pub coverage: DvhCoverage,
}

#[derive(Default)]
pub struct DvhCalculator;
impl DvhCalculator {
    pub fn new() -> Self {
        Self
    }
    pub fn compute(
        &self,
        data: &DicomData,
        roi_ids: &[RoiId],
        dose_step: f32,
        cancel: &AtomicBool,
        on_roi: impl FnMut(DvhCurve),
    ) -> Result<(), CoreError> {
        compute_dvh(data, roi_ids, dose_step, cancel, on_roi)
    }
}

/// 可显式选择原全 CT 路径进行工程数值对照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DvhBackend {
    Reference,
    Local,
}

#[path = "dvh_reference.rs"]
mod reference;

/// CT 轮廓掩膜使用像素中心填充；默认仅为有轮廓的切片分配局部掩膜。
pub fn compute_dvh(
    data: &DicomData,
    roi_ids: &[RoiId],
    dose_step: f32,
    cancel: &AtomicBool,
    on_roi: impl FnMut(DvhCurve),
) -> Result<(), CoreError> {
    compute_dvh_with_backend(data, roi_ids, dose_step, cancel, DvhBackend::Local, on_roi)
}

pub fn compute_dvh_with_backend(
    data: &DicomData,
    roi_ids: &[RoiId],
    dose_step: f32,
    cancel: &AtomicBool,
    backend: DvhBackend,
    on_roi: impl FnMut(DvhCurve),
) -> Result<(), CoreError> {
    match backend {
        DvhBackend::Reference => reference::compute_dvh(data, roi_ids, dose_step, cancel, on_roi),
        DvhBackend::Local => compute_local(data, roi_ids, dose_step, cancel, on_roi),
    }
}

/// 仅供显式实验后端使用；默认 `compute_dvh` 不分配逐体素 bin index。
pub fn prepare_dvh_histograms(
    data: &DicomData,
    roi_ids: &[RoiId],
    dose_step: f32,
    cancel: &AtomicBool,
    mut on_roi: impl FnMut(DvhHistogramInput) -> Result<(), CoreError>,
) -> Result<(), CoreError> {
    compute_local_histograms(data, roi_ids, dose_step, cancel, true, |histogram| {
        let LocalBins::Indices(bin_indices) = histogram.bins else {
            unreachable!()
        };
        on_roi(DvhHistogramInput {
            id: histogram.id,
            name: histogram.name,
            color: histogram.color,
            dose_step: histogram.dose_step,
            bin_count: histogram.bin_count,
            voxel_volume: histogram.voxel_volume,
            bin_indices,
            coverage: histogram.coverage,
        })
    })
}

struct Polygon {
    points: Vec<(f64, f64)>,
    min_r: usize,
    max_r: usize,
    min_c: usize,
    max_c: usize,
}

/// 同切片轮廓保持原并集语义；只保留与 CT 网格相交的包围矩形。
struct PlaneMask {
    min_r: usize,
    max_r: usize,
    min_c: usize,
    max_c: usize,
    mask: Vec<bool>,
}

impl PlaneMask {
    fn new(polygons: &[Polygon]) -> Self {
        let min_r = polygons.iter().map(|p| p.min_r).min().unwrap();
        let max_r = polygons.iter().map(|p| p.max_r).max().unwrap();
        let min_c = polygons.iter().map(|p| p.min_c).min().unwrap();
        let max_c = polygons.iter().map(|p| p.max_c).max().unwrap();
        Self {
            min_r,
            max_r,
            min_c,
            max_c,
            mask: vec![false; (max_r - min_r + 1) * (max_c - min_c + 1)],
        }
    }

    fn index(&self, row: usize, col: usize) -> usize {
        (row - self.min_r) * (self.max_c - self.min_c + 1) + col - self.min_c
    }
}

enum LocalBins {
    Volumes(Vec<f32>),
    Indices(Vec<u32>),
}

struct LocalHistogram {
    id: RoiId,
    name: String,
    color: Rgb,
    dose_step: f32,
    bin_count: usize,
    voxel_volume: f32,
    bins: LocalBins,
    coverage: DvhCoverage,
}

/// CT 轮廓掩膜使用像素中心填充；剂量在 CT 体素位置三线性采样。
/// 保留旧行为：不在完整 8 邻域内的剂量样本不计入 DVH 体积。
fn compute_local(
    data: &DicomData,
    roi_ids: &[RoiId],
    dose_step: f32,
    cancel: &AtomicBool,
    mut on_roi: impl FnMut(DvhCurve),
) -> Result<(), CoreError> {
    compute_local_histograms(data, roi_ids, dose_step, cancel, false, |histogram| {
        let LocalBins::Volumes(bins) = histogram.bins else {
            unreachable!()
        };
        let mut cumulative_vol = 0.0f32;
        let mut points = Vec::with_capacity(bins.len());
        for i in (0..bins.len()).rev() {
            cumulative_vol += bins[i];
            if i % 4096 == 0 {
                check_cancel(cancel)?;
            }
            points.push(DvhSample {
                dose: i as f32 * histogram.dose_step,
                volume: cumulative_vol,
            });
        }
        check_cancel(cancel)?;
        on_roi(DvhCurve {
            id: histogram.id,
            name: histogram.name,
            color: histogram.color,
            points,
            coverage: histogram.coverage,
        });
        Ok(())
    })
}

fn compute_local_histograms(
    data: &DicomData,
    roi_ids: &[RoiId],
    dose_step: f32,
    cancel: &AtomicBool,
    collect_indices: bool,
    mut on_roi: impl FnMut(LocalHistogram) -> Result<(), CoreError>,
) -> Result<(), CoreError> {
    check_cancel(cancel)?;
    if !dose_step.is_finite() || dose_step <= 0.0 {
        return Err(CoreError::InvalidArgument(
            "dose_step must be finite and > 0".into(),
        ));
    }
    let dose_grid = data.dose_grid.as_ref().ok_or(CoreError::NoDose)?;
    let mut max_dose = 0.0f32;
    for (i, &dose) in dose_grid.iter().enumerate() {
        if i % 4096 == 0 {
            check_cancel(cancel)?;
        }
        max_dose = max_dose.max(dose);
    }
    let n_bins = (max_dose / dose_step).ceil();
    if !n_bins.is_finite() || n_bins > 10_000_000.0 {
        return Err(CoreError::InvalidArgument(
            "dose_step requires too many histogram bins".into(),
        ));
    }
    let bin_count = n_bins as usize + 1;
    let d_origin = data.dose_origin;
    let d_spacing = data.dose_spacing;
    let d_row_dir = data.dose_row_dir;
    let d_col_dir = data.dose_col_dir;
    let ct_origin = data.origin;
    let ct_spacing = data.pixel_spacing;
    let ct_row_dir = data.row_dir;
    let ct_col_dir = data.col_dir;
    let ct_slice_count = data.slice_count;
    let ct_rows = data.height;
    let ct_cols = data.width;
    if ct_rows == 0 || ct_cols == 0 {
        return Err(CoreError::InvalidArgument("empty CT grid".into()));
    }
    let (d_frames, d_rows, d_cols) = (
        dose_grid.shape()[0],
        dose_grid.shape()[1],
        dose_grid.shape()[2],
    );
    let ct_slice_dir = (
        ct_row_dir.1 * ct_col_dir.2 - ct_row_dir.2 * ct_col_dir.1,
        ct_row_dir.2 * ct_col_dir.0 - ct_row_dir.0 * ct_col_dir.2,
        ct_row_dir.0 * ct_col_dir.1 - ct_row_dir.1 * ct_col_dir.0,
    );
    let d_slice_dir = (
        d_row_dir.1 * d_col_dir.2 - d_row_dir.2 * d_col_dir.1,
        d_row_dir.2 * d_col_dir.0 - d_row_dir.0 * d_col_dir.2,
        d_row_dir.0 * d_col_dir.1 - d_row_dir.1 * d_col_dir.0,
    );
    let world_to_ct = |x: f64, y: f64, z: f64| -> (f64, f64, f64) {
        let vx = x - ct_origin.0;
        let vy = y - ct_origin.1;
        let vz = z - ct_origin.2;
        let c = (vx * ct_row_dir.0 + vy * ct_row_dir.1 + vz * ct_row_dir.2) / ct_spacing.0;
        let r = (vx * ct_col_dir.0 + vy * ct_col_dir.1 + vz * ct_col_dir.2) / ct_spacing.1;
        let s = (vx * ct_slice_dir.0 + vy * ct_slice_dir.1 + vz * ct_slice_dir.2) / ct_spacing.2;
        (c, r, s)
    };
    let point_in_polygon = |x: f64, y: f64, poly: &[(f64, f64)]| -> bool {
        if poly.len() < 3 {
            return false;
        }
        let mut inside = false;
        let mut j = poly.len() - 1;
        for i in 0..poly.len() {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            let denom = (yj - yi).abs().max(1e-12);
            let x_cross = (xj - xi) * (y - yi) / denom * if yj >= yi { 1.0 } else { -1.0 } + xi;
            let intersect = ((yi > y) != (yj > y)) && (x < x_cross);
            if intersect {
                inside = !inside;
            }
            j = i;
        }
        inside
    };

    for id in roi_ids {
        check_cancel(cancel)?;
        if let Some(roi) = data.roi(id) {
            let mut bins = if collect_indices {
                LocalBins::Indices(Vec::new())
            } else {
                LocalBins::Volumes(vec![0.0f32; bin_count])
            };
            let mut polygons = std::collections::BTreeMap::<usize, Vec<Polygon>>::new();
            let ct_voxel_vol = (ct_spacing.0 * ct_spacing.1 * ct_spacing.2) as f32 / 1000.0;

            for contour in &roi.contours {
                check_cancel(cancel)?;
                if contour.points.len() < 9 || contour.points.len() % 3 != 0 {
                    continue;
                }
                let mut poly = Vec::<(f64, f64, f64)>::new();
                for i in (0..contour.points.len()).step_by(3) {
                    let (c, r, s) = world_to_ct(
                        contour.points[i] as f64,
                        contour.points[i + 1] as f64,
                        contour.points[i + 2] as f64,
                    );
                    poly.push((c, r, s));
                }
                let k = poly.iter().map(|p| p.2).sum::<f64>() / poly.len() as f64;
                let k_i = k.round() as i32;
                if k_i < 0 || k_i >= ct_slice_count as i32 {
                    continue;
                }
                let k_u = k_i as usize;
                let poly2d: Vec<(f64, f64)> = poly.iter().map(|p| (p.0, p.1)).collect();
                let min_r = poly2d
                    .iter()
                    .map(|p| p.1)
                    .fold(f64::INFINITY, f64::min)
                    .floor()
                    .max(0.0) as usize;
                let max_r = poly2d
                    .iter()
                    .map(|p| p.1)
                    .fold(f64::NEG_INFINITY, f64::max)
                    .ceil()
                    .min((ct_rows - 1) as f64) as usize;
                let min_c = poly2d
                    .iter()
                    .map(|p| p.0)
                    .fold(f64::INFINITY, f64::min)
                    .floor()
                    .max(0.0) as usize;
                let max_c = poly2d
                    .iter()
                    .map(|p| p.0)
                    .fold(f64::NEG_INFINITY, f64::max)
                    .ceil()
                    .min((ct_cols - 1) as f64) as usize;
                if min_r <= max_r && min_c <= max_c {
                    polygons.entry(k_u).or_default().push(Polygon {
                        points: poly2d,
                        min_r,
                        max_r,
                        min_c,
                        max_c,
                    });
                }
            }

            let sample_dose_world = |wx: f64, wy: f64, wz: f64| -> Option<f32> {
                let vx = wx - d_origin.0;
                let vy = wy - d_origin.1;
                let vz = wz - d_origin.2;
                let dc = (vx * d_row_dir.0 + vy * d_row_dir.1 + vz * d_row_dir.2) / d_spacing.0;
                let dr = (vx * d_col_dir.0 + vy * d_col_dir.1 + vz * d_col_dir.2) / d_spacing.1;
                let df =
                    (vx * d_slice_dir.0 + vy * d_slice_dir.1 + vz * d_slice_dir.2) / d_spacing.2;
                let c0 = dc.floor() as i32;
                let c1 = c0 + 1;
                let r0 = dr.floor() as i32;
                let r1 = r0 + 1;
                let f0 = df.floor() as i32;
                let f1 = f0 + 1;
                if c0 < 0
                    || r0 < 0
                    || f0 < 0
                    || c1 >= d_cols as i32
                    || r1 >= d_rows as i32
                    || f1 >= d_frames as i32
                {
                    return None;
                }
                let tc = (dc - c0 as f64) as f32;
                let tr = (dr - r0 as f64) as f32;
                let tf = (df - f0 as f64) as f32;
                let v000 = dose_grid[[f0 as usize, r0 as usize, c0 as usize]];
                let v001 = dose_grid[[f0 as usize, r0 as usize, c1 as usize]];
                let v010 = dose_grid[[f0 as usize, r1 as usize, c0 as usize]];
                let v011 = dose_grid[[f0 as usize, r1 as usize, c1 as usize]];
                let v100 = dose_grid[[f1 as usize, r0 as usize, c0 as usize]];
                let v101 = dose_grid[[f1 as usize, r0 as usize, c1 as usize]];
                let v110 = dose_grid[[f1 as usize, r1 as usize, c0 as usize]];
                let v111 = dose_grid[[f1 as usize, r1 as usize, c1 as usize]];
                let c00 = v000 * (1.0 - tc) + v001 * tc;
                let c01 = v010 * (1.0 - tc) + v011 * tc;
                let c10 = v100 * (1.0 - tc) + v101 * tc;
                let c11 = v110 * (1.0 - tc) + v111 * tc;
                let c0v = c00 * (1.0 - tr) + c01 * tr;
                let c1v = c10 * (1.0 - tr) + c11 * tr;
                Some(c0v * (1.0 - tf) + c1v * tf)
            };

            let mut coverage = DvhCoverage::default();
            // BTreeMap 保证 z 升序，局部行列也升序，维持 f32 histogram 累积顺序。
            for (s, polygons) in polygons {
                check_cancel(cancel)?;
                let mut plane = PlaneMask::new(&polygons);
                for polygon in &polygons {
                    for r in polygon.min_r..=polygon.max_r {
                        check_cancel(cancel)?;
                        for c in polygon.min_c..=polygon.max_c {
                            if point_in_polygon(c as f64 + 0.5, r as f64 + 0.5, &polygon.points) {
                                let index = plane.index(r, c);
                                plane.mask[index] = true;
                            }
                        }
                    }
                }
                for r in plane.min_r..=plane.max_r {
                    check_cancel(cancel)?;
                    for c in plane.min_c..=plane.max_c {
                        if !plane.mask[plane.index(r, c)] {
                            continue;
                        }
                        coverage.masked_voxels += 1;
                        let (wx, wy, wz) = (
                            ct_origin.0
                                + c as f64 * ct_spacing.0 * ct_row_dir.0
                                + r as f64 * ct_spacing.1 * ct_col_dir.0
                                + s as f64 * ct_spacing.2 * ct_slice_dir.0,
                            ct_origin.1
                                + c as f64 * ct_spacing.0 * ct_row_dir.1
                                + r as f64 * ct_spacing.1 * ct_col_dir.1
                                + s as f64 * ct_spacing.2 * ct_slice_dir.1,
                            ct_origin.2
                                + c as f64 * ct_spacing.0 * ct_row_dir.2
                                + r as f64 * ct_spacing.1 * ct_col_dir.2
                                + s as f64 * ct_spacing.2 * ct_slice_dir.2,
                        );
                        if let Some(d) = sample_dose_world(wx, wy, wz) {
                            let bin_idx = (d / dose_step) as usize;
                            if bin_idx < bin_count {
                                match &mut bins {
                                    LocalBins::Volumes(bins) => bins[bin_idx] += ct_voxel_vol,
                                    LocalBins::Indices(indices) => indices.push(bin_idx as u32),
                                }
                                coverage.sampled_voxels += 1;
                            }
                        }
                    }
                }
            }

            check_cancel(cancel)?;
            on_roi(LocalHistogram {
                id: id.clone(),
                name: roi.name.clone(),
                color: roi.color,
                dose_step,
                bin_count,
                voxel_volume: ct_voxel_vol,
                bins,
                coverage,
            })?;
        }
    }
    check_cancel(cancel)?;
    Ok(())
}
