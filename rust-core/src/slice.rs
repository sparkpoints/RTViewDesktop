use crate::marching_squares::MarchingSquares;
use crate::{check_cancel, CoreError, DicomData, Rgb, RoiId};
use std::sync::{atomic::AtomicBool, Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    #[default]
    Axial,
    Coronal,
    Sagittal,
}

#[derive(Clone, Debug)]
pub struct SliceRequest {
    pub orientation: Orientation,
    pub slice_index: usize,
    pub window_center: f32,
    pub window_width: f32,
    pub visible_rois: Vec<RoiId>,
    pub dose_percentages: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct RoiContour2D {
    pub id: RoiId,
    pub name: String,
    pub color: Rgb,
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Debug)]
pub struct DoseContour2D {
    pub percentage: f32,
    pub color: Rgb,
    pub points: Vec<[f32; 2]>,
}

/// 与切片灰度像素同序的最近邻剂量采样；未覆盖像素保留零值，由 covered 区分。
#[derive(Clone, Debug)]
pub struct DosePlane {
    pub width: usize,
    pub height: usize,
    pub values: Vec<f32>,
    pub covered: Vec<bool>,
}

/// 保留既有整数截断与四区间配色语义，供轮廓和剂量色洗共用。
pub fn isodose_color(percentage: f32) -> Rgb {
    match percentage as i32 {
        95..=100 => [255, 0, 0],
        85..=94 => [255, 165, 0],
        50..=84 => [255, 255, 0],
        _ => [0, 255, 0],
    }
}

#[derive(Clone, Debug)]
pub struct SliceResult {
    pub width: usize,
    pub height: usize,
    pub gray: Vec<u8>,
    pub roi_contours: Vec<RoiContour2D>,
    pub dose_contours: Vec<DoseContour2D>,
    pub dose_plane: Option<Arc<DosePlane>>,
}

/// 使用旧 RPC 的窗位/切片翻转/最近邻剂量显示语义；ROI 与剂量轮廓分开返回。
pub fn compute_slice(
    dicom_data: &DicomData,
    inner: &SliceRequest,
    cancel: &AtomicBool,
) -> Result<SliceResult, CoreError> {
    check_cancel(cancel)?;
    if !inner.window_center.is_finite()
        || !inner.window_width.is_finite()
        || inner.window_width <= 0.0
    {
        return Err(CoreError::InvalidArgument(
            "window width must be finite and > 0".into(),
        ));
    }
    if inner.dose_percentages.iter().any(|p| !p.is_finite()) {
        return Err(CoreError::InvalidArgument(
            "dose percentages must be finite".into(),
        ));
    }
    let orientation = inner.orientation;
    let idx = inner.slice_index;
    let (width, height, pixels) = match orientation {
        Orientation::Axial => {
            if idx >= dicom_data.slice_count {
                return Err(CoreError::OutOfRange("Axial index out of range".into()));
            }
            let w = dicom_data.width;
            let h = dicom_data.height;
            let mut p = Vec::with_capacity(w * h);
            for r in 0..h {
                check_cancel(cancel)?;
                for c in 0..w {
                    p.push(dicom_data.pixel_data[[idx, r, c]]);
                }
            }
            (w, h, p)
        }
        Orientation::Coronal => {
            if idx >= dicom_data.height {
                return Err(CoreError::OutOfRange("Coronal index out of range".into()));
            }
            let w = dicom_data.width;
            let h = dicom_data.slice_count;
            let mut p = Vec::with_capacity(w * h);
            for s in (0..h).rev() {
                check_cancel(cancel)?;
                // Standard medical view flip
                for c in 0..w {
                    p.push(dicom_data.pixel_data[[s, idx, c]]);
                }
            }
            (w, h, p)
        }
        Orientation::Sagittal => {
            if idx >= dicom_data.width {
                return Err(CoreError::OutOfRange("Sagittal index out of range".into()));
            }
            let w = dicom_data.height;
            let h = dicom_data.slice_count;
            let mut p = Vec::with_capacity(w * h);
            for s in (0..h).rev() {
                check_cancel(cancel)?;
                for r in 0..w {
                    p.push(dicom_data.pixel_data[[s, r, idx]]);
                }
            }
            (w, h, p)
        }
    };

    // Apply Window/Level
    let wc = inner.window_center;
    let ww = inner.window_width;
    let min = wc - ww / 2.0;
    let max = wc + ww / 2.0;

    let image_data: Vec<u8> = pixels
        .into_iter()
        .map(|hu| {
            let hu = hu as f32;
            if hu <= min {
                0
            } else if hu >= max {
                255
            } else {
                ((hu - min) / ww * 255.0) as u8
            }
        })
        .collect::<Vec<u8>>();

    // --- 计算 2D 轮廓 ---
    let mut response_contours = Vec::new();
    let mut dose_contours = Vec::new();
    let spacing = dicom_data.pixel_spacing; // (dx, dy, dz)
    let origin = dicom_data.origin; // (x0, y0, z0)
    let row_dir = dicom_data.row_dir;
    let col_dir = dicom_data.col_dir;
    let slice_dir = (
        row_dir.1 * col_dir.2 - row_dir.2 * col_dir.1,
        row_dir.2 * col_dir.0 - row_dir.0 * col_dir.2,
        row_dir.0 * col_dir.1 - row_dir.1 * col_dir.0,
    );
    let world_to_ct = |x: f64, y: f64, z: f64| -> (f64, f64, f64) {
        let vx = x - origin.0;
        let vy = y - origin.1;
        let vz = z - origin.2;
        let col = (vx * row_dir.0 + vy * row_dir.1 + vz * row_dir.2) / spacing.0;
        let row = (vx * col_dir.0 + vy * col_dir.1 + vz * col_dir.2) / spacing.1;
        let slice = (vx * slice_dir.0 + vy * slice_dir.1 + vz * slice_dir.2) / spacing.2;
        (col, row, slice)
    };
    let ct_to_world = |c: f64, r: f64, s: f64| -> (f64, f64, f64) {
        (
            origin.0
                + c * spacing.0 * row_dir.0
                + r * spacing.1 * col_dir.0
                + s * spacing.2 * slice_dir.0,
            origin.1
                + c * spacing.0 * row_dir.1
                + r * spacing.1 * col_dir.1
                + s * spacing.2 * slice_dir.1,
            origin.2
                + c * spacing.0 * row_dir.2
                + r * spacing.1 * col_dir.2
                + s * spacing.2 * slice_dir.2,
        )
    };

    for roi_id in &inner.visible_rois {
        check_cancel(cancel)?;
        if let Some(roi) = dicom_data.roi(roi_id) {
            for contour in &roi.contours {
                check_cancel(cancel)?;
                if contour.points.len() < 3 || contour.points.len() % 3 != 0 {
                    continue;
                }

                let mut points_2d = Vec::new();
                let mut matched = false;

                match orientation {
                    Orientation::Axial => {
                        let target_slice = idx as f64;
                        for i in (0..contour.points.len()).step_by(3) {
                            let (c, r, s) = world_to_ct(
                                contour.points[i] as f64,
                                contour.points[i + 1] as f64,
                                contour.points[i + 2] as f64,
                            );
                            if (s - target_slice).abs() < 0.5 {
                                matched = true;
                                points_2d.push(c as f32);
                                points_2d.push(r as f32);
                            }
                        }
                    }
                    Orientation::Coronal => {
                        let target_row = idx as f64;
                        for i in (0..contour.points.len()).step_by(3) {
                            let (c, r, s) = world_to_ct(
                                contour.points[i] as f64,
                                contour.points[i + 1] as f64,
                                contour.points[i + 2] as f64,
                            );
                            if (r - target_row).abs() < 0.5 {
                                matched = true;
                                points_2d.push(c as f32);
                                points_2d.push(((dicom_data.slice_count - 1) as f64 - s) as f32);
                            }
                        }
                    }
                    Orientation::Sagittal => {
                        let target_col = idx as f64;
                        for i in (0..contour.points.len()).step_by(3) {
                            let (c, r, s) = world_to_ct(
                                contour.points[i] as f64,
                                contour.points[i + 1] as f64,
                                contour.points[i + 2] as f64,
                            );
                            if (c - target_col).abs() < 0.5 {
                                matched = true;
                                points_2d.push(r as f32);
                                points_2d.push(((dicom_data.slice_count - 1) as f64 - s) as f32);
                            }
                        }
                    }
                };

                if matched && !points_2d.is_empty() {
                    response_contours.push(RoiContour2D {
                        id: roi_id.clone(),
                        name: roi.name.clone(),
                        points: points_2d.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
                        color: roi.color,
                    });
                }
            }
        }
    }

    // --- 计算剂量等值线 ---
    let mut dose_plane = None;
    if let Some(dose_grid) = &dicom_data.dose_grid {
        if !inner.dose_percentages.is_empty() {
            let total_dose = dicom_data.total_dose;
            let d_origin = dicom_data.dose_origin;
            let d_spacing = dicom_data.dose_spacing;
            let d_row_dir = dicom_data.dose_row_dir;
            let d_col_dir = dicom_data.dose_col_dir;
            let d_slice_dir = (
                d_row_dir.1 * d_col_dir.2 - d_row_dir.2 * d_col_dir.1,
                d_row_dir.2 * d_col_dir.0 - d_row_dir.0 * d_col_dir.2,
                d_row_dir.0 * d_col_dir.1 - d_row_dir.1 * d_col_dir.0,
            );
            let world_to_dose = |x: f64, y: f64, z: f64| -> (f64, f64, f64) {
                let vx = x - d_origin.0;
                let vy = y - d_origin.1;
                let vz = z - d_origin.2;
                let dc = (vx * d_row_dir.0 + vy * d_row_dir.1 + vz * d_row_dir.2) / d_spacing.0;
                let dr = (vx * d_col_dir.0 + vy * d_col_dir.1 + vz * d_col_dir.2) / d_spacing.1;
                let df =
                    (vx * d_slice_dir.0 + vy * d_slice_dir.1 + vz * d_slice_dir.2) / d_spacing.2;
                (dc, dr, df)
            };

            // 将剂量重采样到当前 CT 视图像素网格，保证空间对齐
            let mut dose_slice = ndarray::Array2::<f32>::zeros((height, width));
            let mut covered = vec![false; width * height];
            for y in 0..height {
                check_cancel(cancel)?;
                for x in 0..width {
                    let (c_ct, r_ct, s_ct) = match orientation {
                        Orientation::Axial => (x as f64, y as f64, idx as f64),
                        Orientation::Coronal => (
                            x as f64,
                            idx as f64,
                            (dicom_data.slice_count - 1 - y) as f64,
                        ),
                        Orientation::Sagittal => (
                            idx as f64,
                            x as f64,
                            (dicom_data.slice_count - 1 - y) as f64,
                        ),
                    };
                    let (wx, wy, wz) = ct_to_world(c_ct, r_ct, s_ct);
                    let (dc, dr, df) = world_to_dose(wx, wy, wz);
                    let ic = dc.round() as i32;
                    let ir = dr.round() as i32;
                    let ifr = df.round() as i32;
                    if ifr >= 0
                        && ir >= 0
                        && ic >= 0
                        && (ifr as usize) < dose_grid.shape()[0]
                        && (ir as usize) < dose_grid.shape()[1]
                        && (ic as usize) < dose_grid.shape()[2]
                    {
                        dose_slice[[y, x]] = dose_grid[[ifr as usize, ir as usize, ic as usize]];
                        covered[y * width + x] = true;
                    }
                }
            }

            for &percentage in &inner.dose_percentages {
                check_cancel(cancel)?;
                let threshold = total_dose * (percentage / 100.0);
                let color = isodose_color(percentage);

                let ms = MarchingSquares { threshold };
                let segments = ms.compute_with_cancel(&dose_slice, cancel)?;
                for seg in segments {
                    dose_contours.push(DoseContour2D {
                        percentage,
                        points: seg.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
                        color,
                    });
                }
            }
            dose_plane = Some(Arc::new(DosePlane {
                width,
                height,
                values: dose_slice.into_raw_vec(),
                covered,
            }));
        }
    }
    check_cancel(cancel)?;
    Ok(SliceResult {
        width,
        height,
        gray: image_data,
        roi_contours: response_contours,
        dose_contours,
        dose_plane,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StudySession;

    fn request(orientation: Orientation, slice_index: usize) -> SliceRequest {
        SliceRequest {
            orientation,
            slice_index,
            window_center: 350.0,
            window_width: 700.0,
            visible_rois: vec![],
            dose_percentages: vec![50.0, 95.0],
        }
    }

    #[test]
    fn dose_plane_three_axes_preserves_gray_flip_nearest_and_contours() {
        let data = StudySession::demo().snapshot();
        let mut nearest = (*data).clone();
        nearest.dose_origin = (-0.25, -0.25, -0.25);
        let cancel = AtomicBool::new(false);
        for (axis, index, width, height) in [
            (Orientation::Axial, 2, 8, 7),
            (Orientation::Coronal, 3, 8, 6),
            (Orientation::Sagittal, 4, 7, 6),
        ] {
            let req = request(axis, index);
            let result = compute_slice(&nearest, &req, &cancel).unwrap();
            let plane = result.dose_plane.as_ref().unwrap();
            assert_eq!((plane.width, plane.height), (width, height));
            let mut expected = ndarray::Array2::zeros((height, width));
            for y in 0..height {
                for x in 0..width {
                    let (c, r, s) = match axis {
                        Orientation::Axial => (x, y, index),
                        Orientation::Coronal => (x, index, 5 - y),
                        Orientation::Sagittal => (index, x, 5 - y),
                    };
                    let pixel = y * width + x;
                    let dose = (c + 2 * r + 3 * s) as f32;
                    expected[[y, x]] = dose;
                    assert!(plane.covered[pixel]);
                    assert_eq!(plane.values[pixel], dose);
                    assert_eq!(
                        result.gray[pixel],
                        ((100 * s + 10 * r + c) as f32 / 700.0 * 255.0) as u8
                    );
                }
            }
            for percentage in req.dose_percentages {
                let expected_segments = MarchingSquares {
                    threshold: data.total_dose * (percentage / 100.0),
                }
                .compute(&expected);
                let actual: Vec<_> = result
                    .dose_contours
                    .iter()
                    .filter(|contour| contour.percentage == percentage)
                    .map(|contour| {
                        assert_eq!(contour.color, isodose_color(percentage));
                        contour
                            .points
                            .iter()
                            .flat_map(|p| p.iter().copied())
                            .collect::<Vec<_>>()
                    })
                    .collect();
                assert_eq!(actual, expected_segments);
            }
            let cloned = result.clone();
            assert!(Arc::ptr_eq(plane, cloned.dose_plane.as_ref().unwrap()));
        }
    }

    #[test]
    fn coverage_distinguishes_zero_from_outside_and_gray_only_skips_dose() {
        let original = StudySession::demo().snapshot();
        let mut shifted = (*original).clone();
        shifted.dose_origin = (2.25, 1.25, 1.25);
        let cancel = AtomicBool::new(false);
        for (axis, index) in [
            (Orientation::Axial, 1),
            (Orientation::Coronal, 1),
            (Orientation::Sagittal, 2),
        ] {
            let mut req = request(axis, index);
            req.visible_rois = vec![original.roi_id(&original.rois[0])];
            let baseline = compute_slice(&original, &req, &cancel).unwrap();
            let result = compute_slice(&shifted, &req, &cancel).unwrap();
            assert_eq!(result.gray, baseline.gray);
            assert_eq!(result.roi_contours.len(), baseline.roi_contours.len());
            for (actual, old) in result.roi_contours.iter().zip(&baseline.roi_contours) {
                assert_eq!(actual.id, old.id);
                assert_eq!(actual.color, old.color);
                assert_eq!(actual.points, old.points);
            }
            let mut gray_request = req.clone();
            gray_request.visible_rois.clear();
            gray_request.dose_percentages.clear();
            let gray_only = compute_slice(&shifted, &gray_request, &cancel).unwrap();
            assert_eq!(gray_only.gray, result.gray);
            assert!(gray_only.roi_contours.is_empty());
            assert!(gray_only.dose_contours.is_empty());
            assert!(gray_only.dose_plane.is_none());
            let plane = result.dose_plane.as_ref().unwrap();
            let mut covered_zero = false;
            let mut uncovered_zero = false;
            for y in 0..result.height {
                for x in 0..result.width {
                    let (c, r, s) = match axis {
                        Orientation::Axial => (x, y, index),
                        Orientation::Coronal => (x, index, 5 - y),
                        Orientation::Sagittal => (index, x, 5 - y),
                    };
                    let pixel = y * result.width + x;
                    let covered = c >= 2 && r >= 1 && s >= 1;
                    assert_eq!(plane.covered[pixel], covered);
                    let expected = if covered {
                        (c - 2 + 2 * (r - 1) + 3 * (s - 1)) as f32
                    } else {
                        0.0
                    };
                    assert_eq!(plane.values[pixel], expected);
                    covered_zero |= covered && expected == 0.0;
                    uncovered_zero |= !covered && expected == 0.0;
                }
            }
            assert!(covered_zero && uncovered_zero);
        }
        shifted.dose_grid = None;
        assert!(
            compute_slice(&shifted, &request(Orientation::Axial, 0), &cancel)
                .unwrap()
                .dose_plane
                .is_none()
        );
    }

    #[test]
    fn shared_isodose_palette_preserves_integer_cast_boundaries() {
        for (percentage, color) in [
            (0.0, [0, 255, 0]),
            (49.99, [0, 255, 0]),
            (50.0, [255, 255, 0]),
            (84.99, [255, 255, 0]),
            (85.0, [255, 165, 0]),
            (94.99, [255, 165, 0]),
            (95.0, [255, 0, 0]),
            (100.99, [255, 0, 0]),
            (101.0, [0, 255, 0]),
        ] {
            assert_eq!(isodose_color(percentage), color);
        }
    }
}
