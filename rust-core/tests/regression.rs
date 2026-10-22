use rtview_core::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

fn request(data: &DicomData, orientation: Orientation, slice_index: usize) -> SliceRequest {
    SliceRequest {
        orientation,
        slice_index,
        window_center: 350.0,
        window_width: 700.0,
        visible_rois: vec![data.roi_id(&data.rois[0])],
        dose_percentages: vec![50.0, 95.0],
    }
}
fn gray(hu: usize) -> u8 {
    (hu as f32 / 700.0 * 255.0) as u8
}
fn curve(data: &DicomData, step: f32) -> DvhCurve {
    let mut curves = vec![];
    compute_dvh(
        data,
        &[data.roi_id(&data.rois[0])],
        step,
        &AtomicBool::new(false),
        |c| curves.push(c),
    )
    .unwrap();
    curves.pop().unwrap()
}

#[test]
fn coordinate_encoded_hu_three_orientations_and_window() {
    let data = StudySession::demo().snapshot();
    let cancel = AtomicBool::new(false);
    for (orientation, index, width, height) in [
        (Orientation::Axial, 2, 8, 7),
        (Orientation::Coronal, 3, 8, 6),
        (Orientation::Sagittal, 4, 7, 6),
    ] {
        let image = compute_slice(&data, &request(&data, orientation, index), &cancel).unwrap();
        assert_eq!((image.width, image.height), (width, height));
        for y in 0..height {
            for x in 0..width {
                let hu = match orientation {
                    Orientation::Axial => 200 + 10 * y + x,
                    Orientation::Coronal => 100 * (5 - y) + 30 + x,
                    Orientation::Sagittal => 100 * (5 - y) + 10 * x + 4,
                };
                assert_eq!(image.gray[y * width + x], gray(hu));
            }
        }
    }
    let mut req = request(&data, Orientation::Axial, 0);
    req.window_center = 30.0;
    req.window_width = 20.0;
    let image = compute_slice(&data, &req, &cancel).unwrap();
    assert_eq!(image.gray[0], 0);
    assert_eq!(image.gray[3 * 8], 127);
    assert_eq!(image.gray[6 * 8], 255);
}

#[test]
fn typed_roi_identity_and_legacy_contour_projection() {
    let data = StudySession::demo().snapshot();
    let image = compute_slice(
        &data,
        &request(&data, Orientation::Axial, 2),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(image.roi_contours.len(), 1);
    assert_eq!(
        image.roi_contours[0].points,
        vec![[1.0, 1.0], [5.0, 1.0], [5.0, 4.0], [1.0, 4.0]]
    );
    assert_eq!(image.roi_contours[0].id, data.roi_id(&data.rois[0]));
    let coronal = compute_slice(
        &data,
        &request(&data, Orientation::Coronal, 1),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(coronal.roi_contours.len(), 4);
    assert_eq!(coronal.roi_contours[0].points, vec![[1.0, 4.0], [5.0, 4.0]]);
    let sagittal = compute_slice(
        &data,
        &request(&data, Orientation::Sagittal, 1),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        sagittal.roi_contours[0].points,
        vec![[1.0, 4.0], [4.0, 4.0]]
    );
    let mut req = request(&data, Orientation::Axial, 2);
    req.visible_rois[0].struct_uid = "different-structure".into();
    assert!(compute_slice(&data, &req, &AtomicBool::new(false))
        .unwrap()
        .roi_contours
        .is_empty());
    let mut renamed = (*data).clone();
    Arc::make_mut(&mut renamed.rois)[1].name = renamed.rois[0].name.clone();
    req.visible_rois = vec![renamed.roi_id(&renamed.rois[1])];
    assert_eq!(
        compute_slice(&renamed, &req, &AtomicBool::new(false))
            .unwrap()
            .roi_contours[0]
            .id
            .number,
        2
    );
}

#[test]
fn gradient_dose_thresholds_are_spatially_aligned_and_separate_from_roi() {
    let data = StudySession::demo().snapshot();
    let mut req = request(&data, Orientation::Axial, 2);
    req.visible_rois.clear();
    req.dose_percentages = vec![50.0]; // 17 Gy, x+2*y+6=17
    let image = compute_slice(&data, &req, &AtomicBool::new(false)).unwrap();
    assert!(image.roi_contours.is_empty());
    assert!(!image.dose_contours.is_empty());
    for segment in &image.dose_contours {
        assert_eq!(segment.percentage, 50.0);
        assert_eq!(segment.color, [255, 255, 0]);
        assert_eq!(segment.points.len(), 2);
        for &[x, y] in &segment.points {
            assert!((x + 2.0 * y + 6.0 - 17.0).abs() < 1e-4);
        }
    }
    // 同一重采样平面，多阈值输出与分别请求相同。
    req.dose_percentages = vec![50.0, 80.0];
    let both = compute_slice(&data, &req, &AtomicBool::new(false)).unwrap();
    for percentage in [50.0, 80.0] {
        req.dose_percentages = vec![percentage];
        let single = compute_slice(&data, &req, &AtomicBool::new(false)).unwrap();
        let combined: Vec<_> = both
            .dose_contours
            .iter()
            .filter(|c| c.percentage == percentage)
            .map(|c| &c.points)
            .collect();
        assert_eq!(
            combined,
            single
                .dose_contours
                .iter()
                .map(|c| &c.points)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn dvh_gradient_has_exact_voxel_histogram_volume_and_descending_bins() {
    let data = StudySession::demo().snapshot();
    let c = curve(&data, 1.0);
    assert_eq!(c.points.len(), 35);
    assert_eq!(c.points.first().unwrap().dose, 34.0);
    assert_eq!(c.points.last().unwrap().dose, 0.0);
    for p in &c.points {
        let count = (1..=4)
            .flat_map(|z| (1..=3).flat_map(move |y| (1..=4).map(move |x| x + 2 * y + 3 * z)))
            .filter(|&dose| dose as f32 >= p.dose)
            .count();
        assert!(
            (p.volume - count as f32 * 0.001).abs() < 1e-6,
            "dose {}",
            p.dose
        );
    }
    assert!((statistics(&c).volume.unwrap() - 0.048).abs() < 1e-6);
}

#[test]
fn dvh_coverage_counts_masked_voxels_and_keeps_sampled_within_mask() {
    let data = StudySession::demo().snapshot();
    let cancelled = curve(&data, 1.0);
    assert!(cancelled.coverage.masked_voxels > 0);
    assert!(cancelled.coverage.sampled_voxels <= cancelled.coverage.masked_voxels);
    let fraction = cancelled.coverage.sampled_fraction().unwrap();
    assert!((0.0..=1.0).contains(&fraction));
    // 计费体积只统计已采样体素，二者必须自洽。
    let voxel_volume = cancelled.coverage.sampled_voxels as f64 * 0.001;
    assert!((statistics(&cancelled).volume.unwrap() - voxel_volume).abs() < 1e-6);
    // 没有掩膜体素时覆盖率无定义。
    assert_eq!(DvhCoverage::default().sampled_fraction(), None);
}

#[test]
fn nearest_display_and_trilinear_dvh_keep_distinct_sampling() {
    let original = StudySession::demo().snapshot();
    let mut shifted = (*original).clone();
    shifted.dose_origin = (-0.25, -0.25, -0.25); // 最近邻仍采原voxel，三线性增加1.5Gy。
    let req = request(&original, Orientation::Axial, 2);
    let a = compute_slice(&original, &req, &AtomicBool::new(false)).unwrap();
    let b = compute_slice(&shifted, &req, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        a.dose_contours
            .iter()
            .map(|c| &c.points)
            .collect::<Vec<_>>(),
        b.dose_contours
            .iter()
            .map(|c| &c.points)
            .collect::<Vec<_>>()
    );
    let c = curve(&shifted, 0.5);
    for p in c.points {
        let count = (1..=4)
            .flat_map(|z| (1..=3).flat_map(move |y| (1..=4).map(move |x| x + 2 * y + 3 * z)))
            .filter(|&d| d as f32 + 1.5 >= p.dose)
            .count();
        assert!((p.volume - count as f32 * 0.001).abs() < 1e-6);
    }
}

#[test]
fn oriented_anisotropic_geometry_preserves_pixels_contours_and_scales_volume() {
    let original = StudySession::demo().snapshot();
    let mut data = (*original).clone();
    data.pixel_spacing = (2.0, 3.0, 4.0);
    data.dose_spacing = data.pixel_spacing;
    data.origin = (10.0, -20.0, 30.0);
    data.dose_origin = data.origin;
    data.row_dir = (0.0, 1.0, 0.0);
    data.col_dir = (-1.0, 0.0, 0.0);
    data.dose_row_dir = data.row_dir;
    data.dose_col_dir = data.col_dir;
    for roi in Arc::make_mut(&mut data.rois) {
        for contour in &mut roi.contours {
            for p in contour.points.chunks_exact_mut(3) {
                let (x, y, z) = (p[0], p[1], p[2]);
                p[0] = 10.0 - 3.0 * y;
                p[1] = -20.0 + 2.0 * x;
                p[2] = 30.0 + 4.0 * z;
            }
        }
    }
    for (o, i) in [
        (Orientation::Axial, 2),
        (Orientation::Coronal, 1),
        (Orientation::Sagittal, 1),
    ] {
        let a = compute_slice(
            &original,
            &request(&original, o, i),
            &AtomicBool::new(false),
        )
        .unwrap();
        let b = compute_slice(&data, &request(&data, o, i), &AtomicBool::new(false)).unwrap();
        assert_eq!(a.gray, b.gray);
        assert_eq!(
            a.roi_contours.iter().map(|c| &c.points).collect::<Vec<_>>(),
            b.roi_contours.iter().map(|c| &c.points).collect::<Vec<_>>()
        );
        assert_eq!(
            a.dose_contours
                .iter()
                .map(|c| &c.points)
                .collect::<Vec<_>>(),
            b.dose_contours
                .iter()
                .map(|c| &c.points)
                .collect::<Vec<_>>()
        );
    }
    for (a, b) in curve(&original, 1.0)
        .points
        .iter()
        .zip(curve(&data, 1.0).points)
    {
        assert_eq!(a.dose, b.dose);
        assert!((a.volume * 24.0 - b.volume).abs() < 1e-5);
    }
}

#[test]
fn snapshots_share_large_data_and_cancelled_selection_is_transactional() {
    let mut session = StudySession::demo();
    let before = session.snapshot();
    assert!(Arc::ptr_eq(&before, &session.snapshot()));
    let store = Arc::clone(session.store());
    let fork = session.clone();
    assert!(Arc::ptr_eq(&store, fork.store()));
    assert!(store.is_demo());
    assert_eq!(store.rt_objects().len(), 3);
    assert_eq!(session.snapshot_revision(), 0);
    let mut fork = fork;
    let fork_no_dose = fork
        .select_rt(&RtSelection {
            dose_uid: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(fork.snapshot_revision(), 1);
    assert_eq!(session.snapshot_revision(), 0);
    assert!(fork_no_dose.dose_grid.is_none());
    assert!(session.snapshot().dose_grid.is_some());
    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        session.select_rt_with_cancel(&RtSelection::default(), &cancelled),
        Err(CoreError::Cancelled)
    ));
    assert!(Arc::ptr_eq(&before, &session.snapshot()));
    assert_eq!(session.snapshot_revision(), 0);
    let no_dose = session
        .select_rt(&RtSelection {
            dose_uid: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(session.snapshot_revision(), 1);
    assert!(Arc::ptr_eq(&before.pixel_data, &no_dose.pixel_data));
    assert!(no_dose.dose_grid.is_none());
    assert!(before.dose_grid.is_some());
    let restored = session.select_rt(&RtSelection::default()).unwrap();
    assert_eq!(session.snapshot_revision(), 2);
    assert!(Arc::ptr_eq(
        before.dose_grid.as_ref().unwrap(),
        restored.dose_grid.as_ref().unwrap()
    ));
}

#[test]
fn cooperative_cancel_cpu_operations_and_per_roi_callback() {
    let data = StudySession::demo().snapshot();
    let cancel = AtomicBool::new(true);
    assert!(matches!(
        compute_slice(&data, &request(&data, Orientation::Axial, 0), &cancel),
        Err(CoreError::Cancelled)
    ));
    assert!(matches!(
        StudySession::load_with_cancel("/not/a/study", &cancel),
        Err(CoreError::Cancelled)
    ));
    assert_eq!(
        MeshGenerator::new().generate_with_cancel(&data.rois[0], 1.0, &cancel),
        Err(CoreError::Cancelled)
    );
    cancel.store(false, Ordering::Relaxed);
    let mut received = 0;
    let result = compute_dvh(
        &data,
        &data.rois.iter().map(|r| data.roi_id(r)).collect::<Vec<_>>(),
        1.0,
        &cancel,
        |_| {
            received += 1;
            cancel.store(true, Ordering::Relaxed);
        },
    );
    assert_eq!(received, 1);
    assert_eq!(result, Err(CoreError::Cancelled));
}

#[test]
fn malformed_requests_fail_explicitly_and_missing_dose_is_not_silent() {
    let data = StudySession::demo().snapshot();
    let mut req = request(&data, Orientation::Axial, usize::MAX);
    assert!(matches!(
        compute_slice(&data, &req, &AtomicBool::new(false)),
        Err(CoreError::OutOfRange(_))
    ));
    req.slice_index = 0;
    for w in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        req.window_width = w;
        assert!(matches!(
            compute_slice(&data, &req, &AtomicBool::new(false)),
            Err(CoreError::InvalidArgument(_))
        ));
    }
    for step in [0.0, -1.0, f32::NAN, f32::INFINITY, 1e-12] {
        assert!(matches!(
            compute_dvh(&data, &[], step, &AtomicBool::new(false), |_| {}),
            Err(CoreError::InvalidArgument(_))
        ));
    }
    let mut no_dose = (*data).clone();
    no_dose.dose_grid = None;
    assert_eq!(
        compute_dvh(&no_dose, &[], 1.0, &AtomicBool::new(false), |_| {}),
        Err(CoreError::NoDose)
    );
}

#[test]
fn wireframe_preserves_closed_contour_topology_and_quality_semantics() {
    let data = StudySession::demo().snapshot();
    let mesh = MeshGenerator::new().generate(&data.rois[0], 1.0);
    assert_eq!(mesh.vertices.len(), 16);
    assert_eq!(mesh.edges.len(), 16);
    assert_eq!(mesh.vertices[0], [1.0, 1.0, 1.0]);
    assert_eq!(&mesh.edges[..4], &[[0, 1], [1, 2], [2, 3], [3, 0]]);
    assert_eq!(mesh.edges[7], [7, 4]);
    assert_eq!(mesh, MeshGenerator::new().generate(&data.rois[0], 0.1));
}

#[test]
fn marching_squares_all_cases_saddles_and_degenerate_planes() {
    use ndarray::Array2;
    use rtview_core::marching_squares::MarchingSquares;
    let ms = MarchingSquares { threshold: 0.5 };
    for case in 0..16 {
        let v = |bit| if case & bit != 0 { 1.0 } else { 0.0 };
        let grid = ndarray::array![[v(1), v(2)], [v(8), v(4)]];
        let segments = ms.compute(&grid);
        let count = match case {
            0 | 15 => 0,
            5 | 10 => 2,
            _ => 1,
        };
        assert_eq!(segments.len(), count, "case {case}");
        for segment in segments {
            assert_eq!(segment.len(), 4);
            assert!(segment
                .iter()
                .all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0));
        }
    }
    for shape in [(0, 0), (1, 1), (1, 5), (5, 1)] {
        assert!(ms.compute(&Array2::zeros(shape)).is_empty());
    }
    assert_eq!(
        ms.compute_with_cancel(&Array2::zeros((2, 2)), &AtomicBool::new(true)),
        Err(CoreError::Cancelled)
    );
}
