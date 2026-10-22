//! 剂量平面的纯 CPU 色洗；输出 BGRA，不包含显示层 opacity。

use gpui::RenderImage;
use rtview_core::{
    slice::{isodose_color, DosePlane},
    CoreError,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub struct WashKey {
    pub data_revision: String,
    pub axis: usize,
    pub index: usize,
    pub levels: [u32; 7],
    pub visible: [bool; 7],
}

pub struct WashFrame {
    pub key: WashKey,
    pub image: Arc<RenderImage>,
}

const CHUNK_PIXELS: usize = 4096;

fn check_cancel(cancel: &AtomicBool) -> Result<(), CoreError> {
    if cancel.load(Ordering::Relaxed) {
        Err(CoreError::Cancelled)
    } else {
        Ok(())
    }
}

/// 取像素已达到的最大可见百分比，重复级别保留原数组中首个可见项。
/// 百分比允许零和 >100；非法参数报错，未覆盖及非有限/负剂量像素透明。
/// max_dose 必须是有限正数；每 4096 像素检查取消，不排序或修改级别数组。
pub fn colorize(
    plane: &DosePlane,
    percentages: [f32; 7],
    visible: [bool; 7],
    max_dose: f32,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, CoreError> {
    check_cancel(cancel)?;
    if !max_dose.is_finite() || max_dose <= 0.0 {
        return Err(CoreError::InvalidArgument(
            "wash max dose must be finite and > 0".into(),
        ));
    }
    if percentages.iter().any(|p| !p.is_finite() || *p < 0.0) {
        return Err(CoreError::InvalidArgument(
            "wash percentages must be finite and nonnegative".into(),
        ));
    }
    let pixel_count = plane
        .width
        .checked_mul(plane.height)
        .ok_or_else(|| CoreError::InvalidArgument("wash plane dimensions overflow".into()))?;
    let byte_count = pixel_count
        .checked_mul(4)
        .filter(|&n| n <= isize::MAX as usize)
        .ok_or_else(|| CoreError::InvalidArgument("wash byte count overflow".into()))?;
    if plane.values.len() != pixel_count || plane.covered.len() != pixel_count {
        return Err(CoreError::InvalidArgument(
            "wash plane lengths must match dimensions".into(),
        ));
    }

    // 与 core 等剂量线保持相同的 f32 运算顺序及边界分类。
    let thresholds = percentages.map(|p| max_dose * (p / 100.0));
    let colors = percentages.map(|p| {
        let [r, g, b] = isodose_color(p);
        [b, g, r, 255]
    });
    let mut bgra = Vec::with_capacity(byte_count);
    for start in (0..pixel_count).step_by(CHUNK_PIXELS) {
        check_cancel(cancel)?;
        let end = start.saturating_add(CHUNK_PIXELS).min(pixel_count);
        for pixel in start..end {
            let dose = plane.values[pixel];
            let mut selected: Option<usize> = None;
            if plane.covered[pixel] && dose.is_finite() && dose >= 0.0 {
                for level in 0..7 {
                    if visible[level]
                        && dose >= thresholds[level]
                        && selected.map_or(true, |old| percentages[level] > percentages[old])
                    {
                        selected = Some(level);
                    }
                }
            }
            bgra.extend_from_slice(&selected.map_or([0; 4], |level| colors[level]));
        }
    }
    check_cancel(cancel)?;
    Ok(bgra)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plane(values: Vec<f32>) -> DosePlane {
        DosePlane {
            width: values.len(),
            height: 1,
            covered: vec![true; values.len()],
            values,
        }
    }

    fn render(plane: &DosePlane, percentages: [f32; 7], visible: [bool; 7]) -> Vec<[u8; 4]> {
        colorize(plane, percentages, visible, 100.0, &AtomicBool::new(false))
            .unwrap()
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2], p[3]])
            .collect()
    }

    #[test]
    fn zero_level_preserves_coverage_and_all_hidden_is_transparent() {
        let mut p = plane(vec![0.0, 0.0, 10.0]);
        p.covered[1] = false;
        assert_eq!(
            render(&p, [0.0; 7], [true; 7]),
            vec![[0, 255, 0, 255], [0; 4], [0, 255, 0, 255]],
        );
        assert_eq!(render(&p, [0.0; 7], [false; 7]), vec![[0; 4]; 3]);
    }

    #[test]
    fn unsorted_duplicate_levels_choose_largest_visible_threshold_in_bgra() {
        let p = plane(vec![
            29.0,
            100.0 * (30.0_f32 / 100.0),
            50.0,
            84.0,
            85.0,
            95.0,
            99.0,
            125.0,
        ]);
        let percentages = [95.0, 30.0, 85.0, 50.0, 125.0, 95.0, 100.0];
        let visible = [true, true, true, true, true, true, false];
        assert_eq!(
            render(&p, percentages, visible),
            vec![
                [0; 4],
                [0, 255, 0, 255],
                [0, 255, 255, 255],
                [0, 255, 255, 255],
                [0, 165, 255, 255],
                [0, 0, 255, 255],
                [0, 0, 255, 255],
                [0, 255, 0, 255],
            ],
        );
        let mut hidden_first_duplicate = visible;
        hidden_first_duplicate[0] = false;
        assert_eq!(
            render(&p, percentages, visible),
            render(&p, percentages, hidden_first_duplicate)
        );
        assert_eq!(percentages, [95.0, 30.0, 85.0, 50.0, 125.0, 95.0, 100.0]);
    }

    #[test]
    fn invalid_percentages_maximum_and_plane_shapes_are_rejected() {
        let p = plane(vec![0.0]);
        let cancel = AtomicBool::new(false);
        for value in [-1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut levels = [50.0; 7];
            levels[3] = value;
            assert!(matches!(
                colorize(&p, levels, [false; 7], 100.0, &cancel),
                Err(CoreError::InvalidArgument(_))
            ));
        }
        for max_dose in [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(matches!(
                colorize(&p, [0.0; 7], [true; 7], max_dose, &cancel),
                Err(CoreError::InvalidArgument(_))
            ));
        }
        for invalid in [
            DosePlane {
                width: 2,
                ..plane(vec![0.0])
            },
            DosePlane {
                covered: vec![],
                ..plane(vec![0.0])
            },
            DosePlane {
                width: usize::MAX,
                height: 2,
                values: vec![],
                covered: vec![],
            },
            DosePlane {
                width: usize::MAX / 4 + 1,
                height: 1,
                values: vec![],
                covered: vec![],
            },
        ] {
            assert!(matches!(
                colorize(&invalid, [0.0; 7], [true; 7], 100.0, &cancel),
                Err(CoreError::InvalidArgument(_))
            ));
        }
    }

    #[test]
    fn nonfinite_and_negative_samples_are_transparent() {
        assert_eq!(
            render(
                &plane(vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0]),
                [0.0; 7],
                [true; 7]
            ),
            vec![[0; 4]; 4],
        );
    }

    #[test]
    fn threshold_boundaries_and_extremes_match_core_f32_expression() {
        let cancel = AtomicBool::new(false);
        for (max_dose, percentage) in [
            (100.0_f32, 30.0_f32),
            (34.0, 95.0),
            (f32::MAX, 100.0),
            (f32::MAX, f32::MAX),
            (f32::from_bits(1), 1.0),
            (1.0, f32::from_bits(1)),
        ] {
            let threshold = max_dose * (percentage / 100.0);
            let mut values = vec![0.0, f32::MAX];
            if threshold.is_finite() {
                values.push(threshold);
                values.push(f32::from_bits(threshold.to_bits().saturating_sub(1)));
            }
            let p = plane(values);
            let result = colorize(&p, [percentage; 7], [true; 7], max_dose, &cancel).unwrap();
            let [r, g, b] = isodose_color(percentage);
            for (dose, pixel) in p.values.iter().zip(result.chunks_exact(4)) {
                let expected = if *dose >= threshold {
                    [b, g, r, 255]
                } else {
                    [0; 4]
                };
                assert_eq!(
                    pixel, expected,
                    "max={max_dose}, percentage={percentage}, dose={dose}"
                );
            }
        }
    }

    #[test]
    fn cancellation_and_chunk_boundaries() {
        let p = plane(vec![95.0; CHUNK_PIXELS + 1]);
        let cancel = AtomicBool::new(true);
        for visible in [[true; 7], [false; 7]] {
            assert_eq!(
                colorize(&p, [95.0; 7], visible, 100.0, &cancel),
                Err(CoreError::Cancelled)
            );
        }
        cancel.store(false, Ordering::Relaxed);
        let result = colorize(&p, [95.0; 7], [true; 7], 100.0, &cancel).unwrap();
        assert_eq!(result.len(), p.width * 4);
        assert!(result
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 255, 255]));
    }
}
