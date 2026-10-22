//! RT-011 synthetic 三后端 DVH 对照；不接入默认 Desktop。
use ndarray::Array3;
use rtview_core::{
    DicomData, DvhBackend, DvhCurve, RoiContour, RoiId, StudySession, compute_dvh_with_backend,
};
use rtview_desktop::metal_poc::dvh::{DvhHistogramRenderer, HistogramBackend, HistogramResult};
use std::{
    hint::black_box,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

fn fixture(scenario: &str) -> Result<(DicomData, Vec<RoiId>), &'static str> {
    let (side, depth, members) = match scenario {
        "small" => (8, 8, 1),
        "medium" => (64, 48, 1),
        "large" => (240, 120, 1),
        "multi" => (64, 48, 4),
        _ => return Err("invalid scenario"),
    };
    let mut data = (*StudySession::demo().snapshot()).clone();
    (data.width, data.height, data.slice_count) = (256, 256, 128);
    data.pixel_data = Arc::new(Array3::zeros((128, 256, 256)));
    data.dose_grid = Some(Arc::new(Array3::from_shape_fn(
        (128, 256, 256),
        |(z, y, x)| (x + 2 * y + 3 * z) as f32 / 20.,
    )));
    data.content_revision = format!("demo:metal-dvh:{scenario}");
    let mut rois = Vec::new();
    for number in 0..members {
        let mut roi = data.rois[0].clone();
        roi.number = number;
        roi.name = format!("Synthetic {number}");
        let start = 4 + number as usize;
        let end = start + side;
        roi.contours = (2..depth + 2)
            .map(|z| RoiContour {
                points: vec![
                    start as f32,
                    start as f32,
                    z as f32,
                    end as f32,
                    start as f32,
                    z as f32,
                    end as f32,
                    end as f32,
                    z as f32,
                    start as f32,
                    end as f32,
                    z as f32,
                ],
            })
            .collect();
        rois.push(roi);
    }
    data.rois = Arc::new(rois);
    let ids = data.rois.iter().map(|roi| data.roi_id(roi)).collect();
    Ok((data, ids))
}

fn cpu(data: &DicomData, ids: &[RoiId], backend: DvhBackend) -> Vec<DvhCurve> {
    let mut curves = Vec::new();
    compute_dvh_with_backend(data, ids, 0.1, &AtomicBool::new(false), backend, |curve| {
        curves.push(curve)
    })
    .unwrap();
    curves
}

fn histogram(
    renderer: &mut DvhHistogramRenderer,
    data: &DicomData,
    ids: &[RoiId],
) -> Vec<HistogramResult> {
    let mut results = Vec::new();
    renderer
        .compute(data, ids, 0.1, &AtomicBool::new(false), |result| {
            results.push(result)
        })
        .unwrap();
    results
}

fn percentile(samples: &mut [f64], fraction: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[(samples.len() as f64 * fraction).ceil() as usize - 1]
}

fn checksum(curves: &[DvhCurve]) -> u64 {
    curves.iter().fold(0_u64, |mut checksum, curve| {
        checksum = checksum
            .wrapping_mul(31)
            .wrapping_add(curve.coverage.masked_voxels as u64)
            .wrapping_add(curve.coverage.sampled_voxels as u64);
        for point in &curve.points {
            checksum = checksum
                .wrapping_mul(31)
                .wrapping_add(u64::from(point.dose.to_bits()))
                .wrapping_add(u64::from(point.volume.to_bits()));
        }
        checksum
    })
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (strict, force_cpu) = match args.as_slice() {
        [] => (false, false),
        [flag] if flag == "--require-metal" => (true, false),
        [flag] if flag == "--cpu-only" => (false, true),
        _ => {
            eprintln!("usage: metal_dvh [--require-metal | --cpu-only]");
            std::process::exit(2);
        }
    };
    let start = Instant::now();
    let mut renderer = if force_cpu {
        DvhHistogramRenderer::cpu_only("explicit_cpu_only")
    } else {
        DvhHistogramRenderer::new()
    };
    println!(
        "synthetic init_ms={:.3} present=null gpu_residency=null",
        start.elapsed().as_secs_f64() * 1000.
    );
    for scenario in ["small", "medium", "large", "multi"] {
        let (data, ids) = fixture(scenario).unwrap();
        let reference = cpu(&data, &ids, DvhBackend::Reference);
        let local = cpu(&data, &ids, DvhBackend::Local);
        assert_eq!(local, reference, "Local/reference mismatch: {scenario}");
        let first = histogram(&mut renderer, &data, &ids);
        let first_backend = first.first().map(|result| result.backend);
        let fallback = first.first().and_then(|result| result.fallback_reason);
        if strict {
            assert_eq!(first_backend, Some(HistogramBackend::MetalAtomic));
        }
        assert!(
            first
                .iter()
                .all(|result| result.backend == first_backend.unwrap())
        );
        assert_eq!(
            first.iter().map(|result| &result.curve).collect::<Vec<_>>(),
            reference.iter().collect::<Vec<_>>(),
            "histogram/reference mismatch: {scenario}"
        );
        let mut reference_ms = Vec::new();
        let mut local_ms = Vec::new();
        let mut histogram_ms = Vec::new();
        for i in 0..5 {
            let order = i % 3;
            let mut measured_reference = None;
            let mut measured_local = None;
            let mut measured_histogram = None;
            for backend in [order, (order + 1) % 3, (order + 2) % 3] {
                let start = Instant::now();
                match backend {
                    0 => measured_reference = Some(cpu(&data, &ids, DvhBackend::Reference)),
                    1 => measured_local = Some(cpu(&data, &ids, DvhBackend::Local)),
                    _ => measured_histogram = Some(histogram(&mut renderer, &data, &ids)),
                }
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                match backend {
                    0 => reference_ms.push(elapsed),
                    1 => local_ms.push(elapsed),
                    _ => histogram_ms.push(elapsed),
                }
            }
            let actual = measured_histogram.unwrap();
            assert!(
                actual
                    .iter()
                    .all(|result| result.backend == first_backend.unwrap())
            );
            assert_eq!(measured_reference.unwrap(), reference);
            assert_eq!(measured_local.unwrap(), reference);
            assert_eq!(
                actual
                    .into_iter()
                    .map(|result| result.curve)
                    .collect::<Vec<_>>(),
                reference
            );
        }
        let checksum = black_box(checksum(&reference));
        println!(
            "scenario={scenario} histogram_backend={first_backend:?} fallback={fallback:?} iterations=5 reference_p50_ms={:.3} reference_p95_ms={:.3} local_p50_ms={:.3} local_p95_ms={:.3} histogram_e2e_p50_ms={:.3} histogram_e2e_p95_ms={:.3} rois={} bins={} sampled={} checksum={checksum}",
            percentile(&mut reference_ms, 0.5),
            percentile(&mut reference_ms, 0.95),
            percentile(&mut local_ms, 0.5),
            percentile(&mut local_ms, 0.95),
            percentile(&mut histogram_ms, 0.5),
            percentile(&mut histogram_ms, 0.95),
            reference.len(),
            reference.first().map_or(0, |curve| curve.points.len()),
            reference
                .iter()
                .map(|curve| curve.coverage.sampled_voxels)
                .sum::<usize>(),
        );
    }
    println!("status=complete correctness=synthetic_engineering_only present=null");
}
