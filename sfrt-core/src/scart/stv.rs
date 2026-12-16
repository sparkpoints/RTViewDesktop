//! STV = GTV 向内收缩体。两种模式：固定 margin / 体积百分比（二分搜索 margin）。
use crate::geometry::layers::RoiLayers;
use crate::Contour;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScartMode {
    Margin { mm: f64 },
    VolumeFraction { fraction: f64 },
}

/// 生成 STV 轮廓 + 可选低剂量壳（gtv − stv）+ 警告（GTV 窄于 2·margin 时空）。
pub fn generate(
    gtv: &RoiLayers,
    mode: ScartMode,
    shell: bool,
    cancel: &AtomicBool,
) -> Result<(Vec<Contour>, Option<Vec<Contour>>, Option<String>), rtview_core::CoreError> {
    use rtview_core::CoreError;
    crate::check_cancel(cancel)?;
    if gtv.is_empty() {
        return Err(CoreError::InvalidArgument("SCART 目标 ROI 为空".into()));
    }

    let margin = match mode {
        ScartMode::Margin { mm } => mm,
        ScartMode::VolumeFraction { fraction } => search_margin(gtv, fraction)?,
    };

    let stv = gtv.erode(margin);
    if stv.is_empty() {
        return Ok((
            Vec::new(),
            None,
            Some("GTV 最窄处小于 2×margin，STV 为空".into()),
        ));
    }

    let mut stv_contours = Vec::new();
    let mut shell_contours = Vec::new();
    let (gx, gy, res, gw, gh) = gtv.grid();
    for (k, stv_mask) in stv.layer_masks() {
        let z = k as f64 / 100.0;
        stv_contours.extend(crate::contour::mask_to_contours(
            stv_mask, gw, gh, gx, gy, res, z,
        ));
        if shell {
            if let Some(gtv_mask) = gtv.layer(z) {
                // 低剂量壳 = GTV − STV（逐单元差集）
                let diff: Vec<bool> = gtv_mask
                    .iter()
                    .zip(stv_mask.iter())
                    .map(|(a, b)| *a && !*b)
                    .collect();
                shell_contours.extend(crate::contour::mask_to_contours(
                    &diff, gw, gh, gx, gy, res, z,
                ));
            }
        }
    }
    crate::check_cancel(cancel)?;
    let shell_out = if shell { Some(shell_contours) } else { None };
    Ok((stv_contours, shell_out, None))
}

/// 二分搜索 margin 使 V_stv/V_gtv ≈ fraction。
fn search_margin(gtv: &RoiLayers, fraction: f64) -> Result<f64, rtview_core::CoreError> {
    use rtview_core::CoreError;
    let gtv_vol = gtv.volume();
    if gtv_vol <= 0.0 {
        return Err(CoreError::InvalidArgument("GTV 体积为 0".into()));
    }
    let [minx, maxx, miny, maxy, minz, maxz] = gtv.bounds();
    let upper = ((maxx - minx).min(maxy - miny).min(maxz - minz)) * 0.5;
    let target = gtv_vol * fraction.clamp(0.0, 1.0);

    let mut hi = upper;
    for _ in 0..24 {
        if gtv.erode(hi).volume() <= target {
            break;
        }
        hi *= 2.0;
    }
    let mut lo = 0.0;
    for _ in 0..64 {
        let mid = (lo + hi) / 2.0;
        if gtv.erode(mid).volume() > target {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < 0.05 {
            break;
        }
    }
    Ok((lo + hi) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_gtv() -> RoiLayers {
        let mut contours = Vec::new();
        for z in 0..=4 {
            contours.push(vec![
                [0.0, 0.0, z as f64],
                [40.0, 0.0, z as f64],
                [40.0, 40.0, z as f64],
                [0.0, 40.0, z as f64],
            ]);
        }
        RoiLayers::from_contours(&contours)
    }

    #[test]
    fn fixed_margin_shrinks() {
        let gtv = box_gtv();
        let (stv, _, warn) = generate(&gtv, ScartMode::Margin { mm: 5.0 }, false, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(warn.is_none());
        assert!(!stv.is_empty());
        // STV 应比 GTV 小
        let stv_layers = RoiLayers::from_contours(&stv.iter().map(|c| c.points.iter().map(|p| [p[0], p[1], c.z]).collect::<Vec<_>>()).collect::<Vec<_>>());
        assert!(stv_layers.volume() < gtv.volume());
    }

    #[test]
    fn narrow_gtv_empty_with_warning() {
        let contours = vec![vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0], [0.0, 4.0, 0.0]]];
        let gtv = RoiLayers::from_contours(&contours);
        let (stv, _, warn) = generate(&gtv, ScartMode::Margin { mm: 5.0 }, false, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(stv.is_empty());
        assert!(warn.is_some());
    }
}
