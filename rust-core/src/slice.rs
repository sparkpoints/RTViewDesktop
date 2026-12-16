use crate::marching_squares::MarchingSquares;
use crate::{check_cancel, CoreError, DicomData, Rgb, RoiId};
use rayon::prelude::*;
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
    let (width, height) = match orientation {
        Orientation::Axial => {
            if idx >= dicom_data.slice_count {
                return Err(CoreError::OutOfRange("Axial index out of range".into()));
            }
            (dicom_data.width, dicom_data.height)
        }
        Orientation::Coronal => {
            if idx >= dicom_data.height {
                return Err(CoreError::OutOfRange("Coronal index out of range".into()));
            }
            (dicom_data.width, dicom_data.slice_count)
        }
        Orientation::Sagittal => {
            if idx >= dicom_data.width {
                return Err(CoreError::OutOfRange("Sagittal index out of range".into()));
            }
            (dicom_data.height, dicom_data.slice_count)
        }
    };

    // Apply Window/Level；提取与窗宽窗位融合，按输出行并行（行区间互不重叠）。
    let wc = inner.window_center;
    let ww = inner.window_width;
    let min = wc - ww / 2.0;
    let max = wc + ww / 2.0;
    let mut image_data = vec![0u8; width * height];
    if width > 0 && height > 0 {
        image_data
            .par_chunks_mut(width)
            .enumerate()
            .try_for_each(|(y, row)| {
                check_cancel(cancel)?;
                for (x, out) in row.iter_mut().enumerate() {
                    let hu = match orientation {
                        Orientation::Axial => dicom_data.pixel_data[[idx, y, x]],
                        // Standard medical view flip
                        Orientation::Coronal => dicom_data.pixel_data[[height - 1 - y, idx, x]],
                        Orientation::Sagittal => dicom_data.pixel_data[[height - 1 - y, x, idx]],
                    };
                    let hu = hu as f32;
                    *out = if hu <= min {
                        0
                    } else if hu >= max {
                        255
                    } else {
                        ((hu - min) / ww * 255.0) as u8
                    };
                }
                Ok(())
            })?;
    }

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

    // ROI 轮廓：按 ROI 并行，输出保持 visible_rois 顺序与 ROI 内轮廓顺序。
    let per_roi: Vec<Result<Vec<RoiContour2D>, CoreError>> = inner
        .visible_rois
        .par_iter()
        .map(|roi_id| {
            check_cancel(cancel)?;
            let mut matched_contours = Vec::new();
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
                                    points_2d
                                        .push(((dicom_data.slice_count - 1) as f64 - s) as f32);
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
                                    points_2d
                                        .push(((dicom_data.slice_count - 1) as f64 - s) as f32);
                                }
                            }
                        }
                    };

                    if matched && !points_2d.is_empty() {
                        matched_contours.push(RoiContour2D {
                            id: roi_id.clone(),
                            name: roi.name.clone(),
                            points: points_2d.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
                            color: roi.color,
                        });
                    }
                }
            }
            Ok(matched_contours)
        })
        .collect();
    for contours in per_roi {
        response_contours.extend(contours?);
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

            // 将剂量重采样到当前 CT 视图像素网格，保证空间对齐；按行并行（行区间互不重叠）。
            let mut dose_flat = vec![0f32; width * height];
            let mut covered = vec![false; width * height];
            if width > 0 && height > 0 {
                dose_flat
                    .par_chunks_mut(width)
                    .zip(covered.par_chunks_mut(width))
                    .enumerate()
                    .try_for_each(|(y, (dose_row, covered_row))| {
                        check_cancel(cancel)?;
                        for (x, (dose_cell, covered_cell)) in
                            dose_row.iter_mut().zip(covered_row.iter_mut()).enumerate()
                        {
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
                                *dose_cell = dose_grid[[ifr as usize, ir as usize, ic as usize]];
                                *covered_cell = true;
                            }
                        }
                        Ok(())
                    })?;
            }
            let dose_slice = ndarray::Array2::from_shape_vec((height, width), dose_flat)
                .map_err(|_| CoreError::Load("dose plane size mismatch".into()))?;

            // 等剂量线：按百分比级别并行，输出保持级别顺序与级别内段顺序。
            let per_level: Vec<Result<Vec<DoseContour2D>, CoreError>> = inner
                .dose_percentages
                .par_iter()
                .map(|&percentage| {
                    check_cancel(cancel)?;
                    let threshold = total_dose * (percentage / 100.0);
                    let color = isodose_color(percentage);

                    let ms = MarchingSquares { threshold };
                    let segments = ms.compute_with_cancel(&dose_slice, cancel)?;
                    Ok(segments
                        .into_iter()
                        .map(|seg| DoseContour2D {
                            percentage,
                            points: seg.chunks_exact(2).map(|p| [p[0], p[1]]).collect(),
                            color,
                        })
                        .collect())
                })
                .collect();
            for level in per_level {
                dose_contours.extend(level?);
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

    /// 真实量级合成基准（非患者数据，不参与常规验证）：
    /// `cargo test -p rtview-core --release --lib -- --ignored --nocapture bench_realistic`
    #[test]
    #[ignore]
    fn bench_realistic_compute_slice_breakdown() {
        use crate::dicom_parser::{DicomRoi, PlanMetadata, RoiContour};
        use std::time::Instant;

        fn synth(
            width: usize,
            height: usize,
            slices: usize,
            dose_slices: usize,
            rois: usize,
        ) -> DicomData {
            let pixels = ndarray::Array3::from_shape_fn((slices, height, width), |(z, y, x)| {
                (100 * (z % 100) + 10 * (y % 100) + (x % 100)) as i16
            });
            let dose = ndarray::Array3::from_shape_fn((dose_slices, height, width), |(z, y, x)| {
                ((x + 2 * y + 3 * z) % 200) as f32
            });
            let roi_list: Vec<DicomRoi> = (0..rois)
                .map(|r| {
                    let radius = 30.0 + r as f32;
                    let contours = (0..30)
                        .map(|z| {
                            let pts: Vec<f32> = (0..100)
                                .flat_map(|i| {
                                    let a = 2.0 * std::f32::consts::PI * (i as f32) / 100.0;
                                    vec![
                                        256.0 + radius * a.cos(),
                                        256.0 + radius * a.sin(),
                                        z as f32,
                                    ]
                                })
                                .collect();
                            RoiContour { points: pts }
                        })
                        .collect();
                    DicomRoi {
                        name: format!("ROI{r}"),
                        number: r as i32 + 1,
                        color: [(r * 7) as u8, 100, 200],
                        contours,
                    }
                })
                .collect();
            DicomData {
                patient_name: "Bench".into(),
                patient_id: "BENCH-NOT-PATIENT".into(),
                plan_name: "bench".into(),
                slice_count: slices,
                width,
                height,
                pixel_data: Arc::new(pixels),
                rois: Arc::new(roi_list),
                dose_grid: Some(Arc::new(dose)),
                dose_maximum: Default::default(),
                total_dose: 60.0,
                pixel_spacing: (0.98, 0.98, 2.5),
                origin: (-250.0, -250.0, -100.0),
                frame_of_reference_uid: "bench.fridor".into(),
                series_instance_uid: "bench.series".into(),
                study_instance_uid: "bench.study".into(),
                sop_instance_uids: std::collections::HashSet::new(),
                sop_instance_uids_ordered: Vec::new(),
                ct_source_files: Vec::new(),
                dose_origin: (-250.0, -250.0, -100.0),
                dose_spacing: (0.98, 0.98, 2.5),
                row_dir: (1.0, 0.0, 0.0),
                col_dir: (0.0, 1.0, 0.0),
                dose_row_dir: (1.0, 0.0, 0.0),
                dose_col_dir: (0.0, 1.0, 0.0),
                fractions: 1,
                machine_id: "Bench".into(),
                struct_uid: "bench.struct".into(),
                plan_uid: "bench.plan".into(),
                dose_uid: "bench.dose".into(),
                ct_content_revision: "bench:ct-v1".into(),
                content_revision: "bench:study-v1".into(),
                rt_content_revisions: [
                    Some("bench:bench.struct".into()),
                    Some("bench:bench.plan".into()),
                    Some("bench:bench.dose".into()),
                ],
                plan_metadata: Arc::new(PlanMetadata::default()),
            }
        }

        fn time_slice(
            data: &DicomData,
            request: &SliceRequest,
            slices: &[usize],
        ) -> (f64, f64, f64) {
            let cancel = AtomicBool::new(false);
            let mut total = 0f64;
            let mut min = f64::MAX;
            let mut max = f64::MIN;
            for &index in slices {
                let req = SliceRequest {
                    slice_index: index,
                    ..request.clone()
                };
                let start = Instant::now();
                let result = compute_slice(data, &req, &cancel).unwrap();
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                std::hint::black_box(&result);
                total += ms;
                min = min.min(ms);
                max = max.max(ms);
            }
            let n = slices.len() as f64;
            (total / n, min, max)
        }

        // 真实量级：512x512 CT x200 层，RTDOSE 512x512 x120，20 个 ROI 各 30 轮廓 x100 点。
        let data = synth(512, 512, 200, 120, 20);
        let ids: Vec<RoiId> = data.rois.iter().map(|roi| data.roi_id(roi)).collect();
        let slices: Vec<usize> = (0..50).map(|i| i * 4 % 200).collect();
        let base = SliceRequest {
            orientation: Orientation::Axial,
            slice_index: 0,
            window_center: 40.0,
            window_width: 400.0,
            visible_rois: vec![],
            dose_percentages: vec![],
        };

        println!("fixture=synthetic-realistic CT=512x512x200 dose=512x512x120 rois=20x30x100");
        let (avg, min, max) = time_slice(&data, &base, &slices);
        println!("ct_only            avg={avg:.2}ms min={min:.2} max={max:.2}");

        let with_rois = SliceRequest {
            visible_rois: ids.clone(),
            ..base.clone()
        };
        let (avg, min, max) = time_slice(&data, &with_rois, &slices);
        println!("ct+roi             avg={avg:.2}ms min={min:.2} max={max:.2}");

        let with_dose = SliceRequest {
            dose_percentages: vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0],
            ..base.clone()
        };
        let (avg, min, max) = time_slice(&data, &with_dose, &slices);
        println!("ct+dose(7)         avg={avg:.2}ms min={min:.2} max={max:.2}");

        let full = SliceRequest {
            visible_rois: ids,
            dose_percentages: vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0],
            ..base
        };
        let (avg, min, max) = time_slice(&data, &full, &slices);
        println!("ct+roi+dose(7)     avg={avg:.2}ms min={min:.2} max={max:.2}");
    }
}
