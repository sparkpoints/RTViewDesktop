//! 有限 synthetic Metal readback 对照，输出无设备/患者身份的工程指标。
use ndarray::Array3;
use rtview_core::{DicomData, Orientation, SliceRequest, StudySession, compute_slice};
use rtview_desktop::metal_poc::{AxialRenderer, Backend};
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

fn cpu(data: &DicomData, slice: usize, center: f32, width: f32) -> Vec<u8> {
    compute_slice(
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
    )
    .unwrap()
    .gray
    .into_iter()
    .flat_map(|g| [g, g, g, 255])
    .collect()
}

fn percentile(samples: &mut [f64], fraction: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[(samples.len() as f64 * fraction).ceil() as usize - 1]
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (strict, force_cpu) = match args.as_slice() {
        [] => (false, false),
        [flag] if flag == "--require-metal" => (true, false),
        [flag] if flag == "--cpu-only" => (false, true),
        _ => {
            eprintln!("usage: metal_wwl [--require-metal | --cpu-only]");
            std::process::exit(2);
        }
    };
    let start = Instant::now();
    let mut renderer = if force_cpu {
        AxialRenderer::cpu_only("explicit_cpu_only")
    } else {
        AxialRenderer::new()
    };
    println!(
        "synthetic init_ms={:.3} present=null gpu_residency=null",
        start.elapsed().as_secs_f64() * 1000.
    );
    for side in [64, 256, 1024] {
        let mut data = (*StudySession::demo().snapshot()).clone();
        data.width = side;
        data.height = side;
        data.slice_count = 2;
        data.ct_content_revision = format!("demo:wwl-{side}");
        data.pixel_data = Arc::new(Array3::from_shape_fn((2, side, side), |(z, r, c)| {
            ((z * 97 + r * 31 + c * 13) % 65536) as u16 as i16
        }));
        let uploads_before = renderer.uploads();
        let start = Instant::now();
        let first = renderer.render(&data, 1, 40., 80.).unwrap();
        let cold_ms = start.elapsed().as_secs_f64() * 1000.;
        if strict && first.backend != Backend::MetalReadback {
            eprintln!("required Metal unavailable: {:?}", first.fallback_reason);
            std::process::exit(3);
        }
        let uploads = renderer.uploads();
        let windows = [
            (40., 80.),
            (-600., 1500.),
            (400., 2000.),
            (0., 1.),
            (32760., 16.),
            (-32760., 16.),
            (0.25, 7.5),
        ];
        for &(center, width) in &windows {
            let warm = renderer.render(&data, 1, center, width).unwrap();
            assert_eq!(warm.backend, first.backend);
            std::hint::black_box(warm);
            std::hint::black_box(cpu(&data, 1, center, width));
        }
        let mut max_error = 0;
        let mut render_ms = Vec::new();
        let mut cpu_ms = Vec::new();
        for i in 0..35 {
            let (center, width) = windows[i % windows.len()];
            let mut measure_cpu = || {
                let start = Instant::now();
                let expected = cpu(&data, 1, center, width);
                cpu_ms.push(start.elapsed().as_secs_f64() * 1000.);
                expected
            };
            // 交替顺序，避免所有样本都先测同一后端；像素对照不计入时延。
            let expected = (i % 2 == 0).then(&mut measure_cpu);
            let start = Instant::now();
            let actual = renderer.render(&data, 1, center, width).unwrap();
            render_ms.push(start.elapsed().as_secs_f64() * 1000.);
            assert_eq!(
                actual.backend, first.backend,
                "backend changed during sampling"
            );
            let expected = expected.unwrap_or_else(measure_cpu);
            assert_eq!(actual.rgba.len(), expected.len());
            for (a, b) in actual.rgba.iter().zip(&expected) {
                max_error = max_error.max(a.abs_diff(*b));
            }
        }
        assert!(
            max_error <= 1,
            "display-only color tolerance exceeded: {max_error}"
        );
        if first.backend == Backend::MetalReadback {
            assert_eq!(
                renderer.uploads(),
                uploads,
                "WW/WL must not upload CT again"
            );
        }
        println!(
            "side={side} backend={:?} fallback={:?} cold_upload_render_ms={cold_ms:.3} render_call_p50_ms={:.3} render_call_p95_ms={:.3} cpu_rgba_p50_ms={:.3} cpu_rgba_p95_ms={:.3} n=35 warmup=7 max_channel_error={max_error} uploads_after_window_changes={} resident_payload_bytes={}",
            first.backend,
            first.fallback_reason,
            percentile(&mut render_ms, 0.5),
            percentile(&mut render_ms, 0.95),
            percentile(&mut cpu_ms, 0.5),
            percentile(&mut cpu_ms, 0.95),
            renderer.uploads() - uploads_before,
            renderer.resident_payload_bytes()
        );
        // 有限极值不纳入时延样本；包括中间除法超过 [0, 255] 的饱和转换。
        for (center, width) in [
            (0., f32::MIN_POSITIVE),
            (0., f32::MAX),
            (f32::MAX, f32::MAX),
            (-f32::MAX, f32::MAX),
        ] {
            let frame = renderer.render(&data, 1, center, width).unwrap();
            assert_eq!(frame.backend, first.backend);
            assert_eq!(frame.rgba, cpu(&data, 1, center, width));
        }
        let next = renderer.render(&data, 0, 40., 80.).unwrap();
        assert_eq!(next.backend, first.backend);
        assert_eq!(next.rgba, cpu(&data, 0, 40., 80.));
        if strict {
            assert_eq!(next.backend, Backend::MetalReadback);
            assert_eq!(renderer.uploads(), uploads + 1);
        }
        let mut changed = data.clone();
        changed.ct_content_revision.push_str(":new");
        Arc::make_mut(&mut changed.pixel_data)[[0, 0, 0]] = i16::MAX;
        let revised = renderer.render(&changed, 0, 40., 80.).unwrap();
        assert_eq!(revised.backend, first.backend);
        assert_eq!(revised.rgba, cpu(&changed, 0, 40., 80.));
        assert_ne!(next.rgba[0], revised.rgba[0]);
        if strict {
            assert_eq!(renderer.uploads(), uploads + 2);
        }
        renderer.retire();
        assert_eq!(renderer.resident_payload_bytes(), 0);
    }
    // 非线程组整数倍尺寸，验证 shader 边界保护；不纳入计时样本。
    let mut odd = (*StudySession::demo().snapshot()).clone();
    odd.width = 7;
    odd.height = 5;
    odd.slice_count = 2;
    odd.ct_content_revision = "demo:wwl-odd".into();
    odd.pixel_data = Arc::new(Array3::from_shape_fn((2, 5, 7), |(z, r, c)| {
        (z * 100 + r * 10 + c) as i16
    }));
    let frame = renderer.render(&odd, 1, 40., 80.).unwrap();
    if strict {
        assert_eq!(frame.backend, Backend::MetalReadback);
    }
    assert_eq!(frame.rgba, cpu(&odd, 1, 40., 80.));
    renderer.retire();
    assert_eq!(renderer.resident_payload_bytes(), 0);
    println!("status=complete correctness=synthetic_display_only color_tolerance=1 present=null");
}
