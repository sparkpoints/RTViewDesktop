//! RT-006 全 CT 参考路径，保留局部化前的填充、采样和累积顺序。
use super::{DvhCoverage, DvhCurve, DvhSample};
use crate::{CoreError, DicomData, RoiId, check_cancel};
use std::sync::atomic::AtomicBool;

/// CT 轮廓掩膜使用像素中心填充；剂量在 CT 体素位置三线性采样。
/// 保留旧行为：不在完整 8 邻域内的剂量样本不计入 DVH 体积。
pub(super) fn compute_dvh(
    data: &DicomData,
    roi_ids: &[RoiId],
    dose_step: f32,
    cancel: &AtomicBool,
    mut on_roi: impl FnMut(DvhCurve),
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
            let mut bins = vec![0.0f32; bin_count];
            let mut ct_mask = vec![false; ct_slice_count * ct_rows * ct_cols];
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
                for rr in min_r..=max_r {
                    check_cancel(cancel)?;
                    for cc in min_c..=max_c {
                        if point_in_polygon(cc as f64 + 0.5, rr as f64 + 0.5, &poly2d) {
                            let idx = k_u * ct_rows * ct_cols + rr * ct_cols + cc;
                            ct_mask[idx] = true;
                        }
                    }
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
            for s in 0..ct_slice_count {
                check_cancel(cancel)?;
                for r in 0..ct_rows {
                    check_cancel(cancel)?;
                    for c in 0..ct_cols {
                        let midx = s * ct_rows * ct_cols + r * ct_cols + c;
                        if !ct_mask[midx] {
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
                                bins[bin_idx] += ct_voxel_vol;
                                coverage.sampled_voxels += 1;
                            }
                        }
                    }
                }
            }

            let mut cumulative_vol = 0.0f32;
            let mut points = Vec::with_capacity(bin_count);
            for i in (0..bin_count).rev() {
                cumulative_vol += bins[i];
                if i % 4096 == 0 {
                    check_cancel(cancel)?;
                }
                points.push(DvhSample {
                    dose: i as f32 * dose_step,
                    volume: cumulative_vol,
                });
            }
            check_cancel(cancel)?;
            on_roi(DvhCurve {
                id: id.clone(),
                name: roi.name.clone(),
                color: roi.color,
                points,
                coverage,
            });
        }
    }
    check_cancel(cancel)?;
    Ok(())
}
