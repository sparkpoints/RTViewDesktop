//! RT-006 合成工程对照；reference 保留原全 CT 算法，不作为独立医学参考。
use rtview_core::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn rectangle(x0: f32, y0: f32, x1: f32, y1: f32, z: f32) -> RoiContour {
    RoiContour {
        points: vec![x0, y0, z, x1, y0, z, x1, y1, z, x0, y1, z],
    }
}

fn run(
    data: &DicomData,
    ids: &[RoiId],
    step: f32,
    backend: DvhBackend,
) -> (Result<(), CoreError>, Vec<DvhCurve>) {
    let mut curves = Vec::new();
    let result =
        compute_dvh_with_backend(data, ids, step, &AtomicBool::new(false), backend, |curve| {
            curves.push(curve)
        });
    (result, curves)
}

fn compare(data: &DicomData) -> Vec<DvhCurve> {
    let mut ids: Vec<_> = data.rois.iter().map(|roi| data.roi_id(roi)).collect();
    ids.push(ids[0].clone()); // 重复请求保持回调顺序，未知身份静默跳过。
    ids.insert(
        0,
        RoiId {
            struct_uid: "missing".into(),
            number: 1,
        },
    );
    let expected = run(data, &ids, 0.07, DvhBackend::Reference);
    let actual = run(data, &ids, 0.07, DvhBackend::Local);
    assert_eq!(expected, actual);
    assert_eq!(actual.0, Ok(()));
    actual.1
}

#[test]
fn cached_maximum_tracks_grid_replacement_and_copy_on_write() {
    let mut data = (*StudySession::demo().snapshot()).clone();
    compare(&data);
    let original = data.clone();
    Arc::make_mut(data.dose_grid.as_mut().unwrap()).fill(90.0);
    data.total_dose = 0.0; // 显示摘要不作为 DVH 分箱的权威值。
    compare(&data);
    compare(&original);
    data.dose_grid = Some(Arc::new(ndarray::Array3::from_elem((6, 7, 8), 12.0)));
    compare(&data);
    // 仅剩一个强引用时，make_mut 仍必须使 Weak 缓存失效。
    Arc::make_mut(data.dose_grid.as_mut().unwrap()).fill(110.0);
    compare(&data);
    let ids: Vec<_> = data.rois.iter().map(|roi| data.roi_id(roi)).collect();
    assert_eq!(compute_dvh(&data, &ids, 0.07, &AtomicBool::new(true), |_| panic!("cancelled")), Err(CoreError::Cancelled));
}

#[test]
fn contours_use_union_clipping_and_empty_curve_semantics() {
    let mut data = (*StudySession::demo().snapshot()).clone();
    let rois = Arc::make_mut(&mut data.rois);
    let outer = rectangle(0., 0., 7., 6., 2.);
    let mut inner = rectangle(2., 2., 4., 4., 2.);
    inner.points = inner
        .points
        .as_chunks::<3>()
        .0
        .iter()
        .rev()
        .flatten()
        .copied()
        .collect();
    rois[0].contours = vec![
        outer.clone(),
        outer,
        inner,
        rectangle(6., 4., 12., 12., 2.),
        rectangle(-4., -3., 2., 2., 0.),
        rectangle(1., 1., 2., 2., 5.),
    ];
    rois[1].contours = vec![
        rectangle(30., 30., 40., 40., 2.),
        rectangle(-40., -40., -30., -30., 2.),
        rectangle(1., 1., 4., 4., -3.),
        RoiContour { points: vec![] },
        RoiContour {
            points: vec![0.; 6],
        },
        RoiContour {
            points: vec![0.; 10],
        },
    ];
    let curves = compare(&data);
    assert_eq!(curves[1].coverage, DvhCoverage::default());
    assert!(curves[1].points.iter().all(|p| p.volume == 0.));
    // 嵌套/反绕序内轮廓不挖孔，覆盖边缘仍保留完整邻域排除语义。
    assert!(curves[0].coverage.masked_voxels > curves[0].coverage.sampled_voxels);
}

#[test]
fn local_preserves_world_mapping_rounding_and_f32_accumulation() {
    let mut data = (*StudySession::demo().snapshot()).clone();
    Arc::make_mut(&mut data.rois)[0].contours.extend([
        rectangle(1., 1., 3., 3., 0.49),
        rectangle(3., 2., 6., 5., 0.50),
    ]);
    data.pixel_spacing = (1.3, 2.7, 3.1);
    data.origin = (17., -9., 23.);
    data.row_dir = (0., 1., 0.);
    data.col_dir = (-1., 0., 0.);
    data.dose_spacing = data.pixel_spacing;
    data.dose_origin = data.origin;
    data.dose_row_dir = data.row_dir;
    data.dose_col_dir = data.col_dir;
    for roi in Arc::make_mut(&mut data.rois) {
        for contour in &mut roi.contours {
            for p in contour.points.as_chunks_mut::<3>().0 {
                let [x, y, z] = [p[0], p[1], p[2]];
                p[0] = (17. - f64::from(y) * 2.7) as f32;
                p[1] = (-9. + f64::from(x) * 1.3) as f32;
                p[2] = (23. + f64::from(z) * 3.1) as f32;
            }
        }
    }
    compare(&data);
}

#[test]
fn partial_and_missing_dose_neighborhoods_keep_identical_coverage() {
    let mut data = (*StudySession::demo().snapshot()).clone();
    Arc::make_mut(&mut data.rois)[0].contours =
        vec![rectangle(0., 0., 8., 7., 0.), rectangle(0., 0., 8., 7., 5.)];
    for origin in [(0., 0., 0.), (-0.25, 0.5, 1.), (100., 100., 100.)] {
        data.dose_origin = origin;
        let curves = compare(&data);
        assert_eq!(curves[0].coverage.masked_voxels, 112);
        if origin.0 == 100. {
            assert_eq!(curves[0].coverage.sampled_voxels, 0);
        }
    }
}

#[test]
fn validation_unknown_roi_and_cancellation_match_the_reference() {
    let original = StudySession::demo().snapshot();
    let ids = [
        original.roi_id(&original.rois[0]),
        original.roi_id(&original.rois[1]),
    ];
    for step in [0., -1., f32::NAN, f32::INFINITY, 1e-10] {
        assert_eq!(
            run(&original, &ids, step, DvhBackend::Reference),
            run(&original, &ids, step, DvhBackend::Local)
        );
    }
    for case in 0..4 {
        let mut data = (*original).clone();
        match case {
            0 => data.dose_grid = None,
            1 => data.width = 0,
            2 => data.height = 0,
            _ => data.slice_count = 0,
        }
        assert_eq!(
            run(&data, &ids, 1., DvhBackend::Reference),
            run(&data, &ids, 1., DvhBackend::Local)
        );
    }
    for pre_cancelled in [false, true] {
        let mut outcomes = Vec::new();
        for backend in [DvhBackend::Reference, DvhBackend::Local] {
            let cancel = AtomicBool::new(pre_cancelled);
            let mut curves = Vec::new();
            let result = compute_dvh_with_backend(&original, &ids, 1., &cancel, backend, |curve| {
                curves.push(curve);
                cancel.store(true, Ordering::Relaxed);
            });
            assert_eq!(result, Err(CoreError::Cancelled));
            assert_eq!(curves.len(), usize::from(!pre_cancelled));
            outcomes.push((result, curves));
        }
        assert_eq!(outcomes[0], outcomes[1]);
    }
}
