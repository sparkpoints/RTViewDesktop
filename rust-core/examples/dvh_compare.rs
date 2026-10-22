//! 有限 synthetic CPU 对照；可用 /usr/bin/time -l 分进程测量峰值 RSS。
use ndarray::Array3;
use rtview_core::{DvhBackend, RoiContour, StudySession, compute_dvh_with_backend};
use std::{
    hint::black_box,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        return Err("usage: dvh_compare reference|local small|medium|large|multi".into());
    }
    let backend = match args[0].as_str() {
        "reference" => DvhBackend::Reference,
        "local" => DvhBackend::Local,
        _ => return Err("invalid backend".into()),
    };
    let (side, depth, members) = match args[1].as_str() {
        "small" => (8, 8, 1),
        "medium" => (64, 48, 1),
        "large" => (240, 120, 1),
        "multi" => (64, 48, 4),
        _ => return Err("invalid scenario".into()),
    };
    let mut data = (*StudySession::demo().snapshot()).clone();
    (data.width, data.height, data.slice_count) = (256, 256, 128);
    data.pixel_data = Arc::new(Array3::zeros((128, 256, 256)));
    data.dose_grid = Some(Arc::new(Array3::from_shape_fn(
        (128, 256, 256),
        |(z, y, x)| (x + 2 * y + 3 * z) as f32 / 20.,
    )));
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
    let ids: Vec<_> = data.rois.iter().map(|roi| data.roi_id(roi)).collect();
    let cancel = AtomicBool::new(false);
    let calculate = || {
        let mut checksum = 0_u64;
        let mut masked = 0;
        let mut sampled = 0;
        compute_dvh_with_backend(black_box(&data), &ids, 0.1, &cancel, backend, |curve| {
            masked += curve.coverage.masked_voxels;
            sampled += curve.coverage.sampled_voxels;
            for point in curve.points {
                checksum = checksum
                    .wrapping_mul(31)
                    .wrapping_add(u64::from(point.dose.to_bits()))
                    .wrapping_add(u64::from(point.volume.to_bits()));
            }
        })
        .unwrap();
        black_box((checksum, masked, sampled))
    };
    let expected = calculate(); // 单次预热，不计入计时。
    let mut elapsed = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        assert_eq!(calculate(), expected);
        elapsed.push(start.elapsed().as_secs_f64() * 1000.);
    }
    elapsed.sort_by(f64::total_cmp);
    println!(
        "synthetic backend={} scenario={} iterations=5 median_ms={:.3} max_ms={:.3} checksum={} masked={} sampled={} peak_mask_payload_bytes={}",
        args[0],
        args[1],
        elapsed[2],
        elapsed[4],
        expected.0,
        expected.1,
        expected.2,
        if backend == DvhBackend::Reference {
            256 * 256 * 128
        } else {
            (side + 1) * (side + 1)
        }
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
