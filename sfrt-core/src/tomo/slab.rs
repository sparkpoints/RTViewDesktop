//! Tomo-Disk（§7）：横断层大圆盘，仅 Z 向峰谷。输出每层 2D 轮廓（非球）。
use crate::geometry::layers::RoiLayers;
use crate::Contour;
use std::sync::atomic::AtomicBool;

const R_MIN: f64 = 5.0;
const R_MAX: f64 = 15.0;

#[derive(Clone, Copy, Debug)]
pub struct TomoDiskParams {
    pub radius: f64,
    pub spacing_z: f64,
    pub thickness: f64,
    pub margin: f64,
    pub target_ratio: Option<f64>,
}

/// 侵蚀（margin → margin/2 → 原层）。
fn erode_fallback(layers: &RoiLayers, z: f64, margin: f64) -> Vec<bool> {
    if let Some(e) = layers.erode_layer(z, margin) {
        return e;
    }
    if let Some(e) = layers.erode_layer(z, margin / 2.0) {
        return e;
    }
    layers.layer(z).cloned().unwrap_or_default()
}

/// 生成 Tomo-Disk 每层圆盘轮廓。
pub fn generate_slabs(
    layers: &RoiLayers,
    p: &TomoDiskParams,
    ct_z: &[f64],
    cancel: &AtomicBool,
) -> Result<Vec<Contour>, rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    if layers.is_empty() {
        return Ok(Vec::new());
    }
    let [_, _, _, _, minz, maxz] = layers.bounds();
    let z_center = (minz + maxz) / 2.0;
    let d = p.spacing_z.max(1.0);
    let extra = d; // 两端各外扩一层
    let centers: Vec<f64> = {
        let mut v = Vec::new();
        let mut k = 0.0;
        while z_center + k * d <= maxz + extra {
            v.push(z_center + k * d);
            k += 1.0;
        }
        k = 1.0;
        while z_center - k * d >= minz - extra {
            v.push(z_center - k * d);
            k += 1.0;
        }
        v
    };
    let in_slab = |z: f64| centers.iter().any(|c| (z - c).abs() <= p.thickness / 2.0);

    // PASS 1：逐 CT 层收集候选 (z, center, r_used, max_r)
    let mut cands: Vec<(f64, [f64; 2], f64, f64)> = Vec::new();
    let mut gtv_area = 0.0;
    for &z in ct_z {
        crate::check_cancel(cancel)?;
        if layers.layer(z).is_none() {
            continue;
        }
        if !in_slab(z) {
            continue;
        }
        gtv_area += layers.layer_area(z);
        let eroded = erode_fallback(layers, z, p.margin);
        let Some((center, max_r)) = layers.pick_center(&eroded) else { continue };
        if max_r < R_MIN {
            continue;
        }
        let r_used = if p.radius > 0.0 {
            (p.radius.min(max_r).min(R_MAX)).clamp(R_MIN, R_MAX)
        } else {
            max_r.min(R_MAX).clamp(R_MIN, R_MAX)
        };
        cands.push((z, center, r_used, max_r));
    }

    // 体积比约束：总圆盘面积超 GTV 面积×ratio 时统一缩放
    let scale = match p.target_ratio {
        Some(ratio) if gtv_area > 0.0 => {
            let total: f64 = cands.iter().map(|(_, _, r, _)| std::f64::consts::PI * r * r).sum();
            let budget = gtv_area * ratio;
            if total > budget && total > 0.0 {
                (budget / total).sqrt()
            } else {
                1.0
            }
        }
        _ => 1.0,
    };

    // PASS 2：构建圆盘并与侵蚀层求交
    let mut out = Vec::new();
    for (z, center, r_used, max_r) in cands {
        crate::check_cancel(cancel)?;
        let r = (r_used * scale).clamp(R_MIN, max_r.min(R_MAX));
        let eroded = erode_fallback(layers, z, p.margin);
        out.extend(layers.disk_contours(center[0], center[1], r, &eroded, z));
    }
    crate::check_cancel(cancel)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square_layers() -> RoiLayers {
        let mut contours = Vec::new();
        for z in 0..=10 {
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
    fn inscribed_disk_radius() {
        let layers = square_layers();
        let params = TomoDiskParams {
            radius: 15.0,
            spacing_z: 30.0,
            thickness: 10.0,
            margin: 5.0,
            target_ratio: None,
        };
        let ct_z: Vec<f64> = (0..=10).map(|z| z as f64).collect();
        let out = generate_slabs(&layers, &params, &ct_z, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(!out.is_empty());
        // 圆盘应在 GTV 内
        let [minx, maxx, miny, maxy, _, _] = layers.bounds();
        for c in &out {
            for p in &c.points {
                assert!(p[0] >= minx - 1.0 && p[0] <= maxx + 1.0);
                assert!(p[1] >= miny - 1.0 && p[1] <= maxy + 1.0);
            }
        }
    }
}
