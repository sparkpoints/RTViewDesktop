//! 球→每 CT 层轮廓栅格化（§8）：共享 0.5mm 网格画圆盘 → marching squares → 简化 → 闭合。
use crate::contour::mask_to_contours;
use crate::geometry::layers::RoiLayers;
use crate::{Contour, Sphere};
use rayon::prelude::*;
use std::sync::atomic::AtomicBool;

/// 将峰区球栅格化为每 CT 层轮廓。`clip=true` 时与 ROI 层 mask 求交裁剪。
pub fn rasterize_spheres(
    spheres: &[Sphere],
    layers: &RoiLayers,
    clip: bool,
    ct_z: &[f64],
    res: f64,
    cancel: &AtomicBool,
) -> Result<Vec<Contour>, rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    if spheres.is_empty() || layers.is_empty() {
        return Ok(Vec::new());
    }
    let (ox, oy, _, w, h) = layers.grid();
    let n = w * h;

    let out: Vec<Option<Vec<Contour>>> = ct_z
        .par_iter()
        .map(|&z| {
            let mut mask = vec![false; n];
            for s in spheres {
                let dz = z - s.z;
                if dz.abs() > s.r {
                    continue;
                }
                let r2 = (s.r * s.r - dz * dz).max(0.0);
                fill_disk(&mut mask, w, h, ox, oy, res, s.x, s.y, r2.sqrt());
            }
            if clip {
                if let Some(roi) = layers.layer(z) {
                    for i in 0..n {
                        mask[i] &= roi[i];
                    }
                }
            }
            if mask.iter().any(|&b| b) {
                Some(mask_to_contours(&mask, w, h, ox, oy, res, z))
            } else {
                None
            }
        })
        .collect();

    let mut acc = Vec::new();
    for slice in out {
        crate::check_cancel(cancel)?;
        if let Some(cs) = slice {
            acc.extend(cs);
        }
    }
    Ok(acc)
}

/// 在布尔网格上填充一个圆盘（半径 r，中心 (cx,cy) 世界坐标）。
fn fill_disk(
    mask: &mut [bool],
    w: usize,
    h: usize,
    ox: f64,
    oy: f64,
    res: f64,
    cx: f64,
    cy: f64,
    r: f64,
) {
    let gi = ((cx - ox) / res).round() as isize;
    let gj = ((cy - oy) / res).round() as isize;
    let gr = (r / res).ceil() as isize + 1;
    for di in -gr..=gr {
        let row = gj + di;
        if row < 0 || row >= h as isize {
            continue;
        }
        for dj in -gr..=gr {
            let col = gi + dj;
            if col < 0 || col >= w as isize {
                continue;
            }
            if (di as f64).powi(2) + (dj as f64).powi(2) <= (r / res + 0.5).powi(2) {
                mask[(row as usize) * w + col as usize] = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::layers::RoiLayers;

    fn box_contour(z: f64, x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 3]> {
        vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    #[test]
    fn single_sphere_per_layer_contours() {
        let mut contours = Vec::new();
        for i in 0..=20u32 {
            contours.push(box_contour(i as f64, 0.0, 0.0, 60.0, 60.0));
        }
        let layers = RoiLayers::from_contours(&contours);
        let spheres = vec![Sphere {
            x: 30.0,
            y: 30.0,
            z: 10.0,
            r: 8.0,
        }];
        let ct_z: Vec<f64> = (0..=20).map(|i| i as f64).collect();
        let out = rasterize_spheres(
            &spheres,
            &layers,
            false,
            &ct_z,
            0.5,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert!(!out.is_empty());
        for c in &out {
            assert!(c.points.len() >= 4);
            let first = c.points[0];
            let last = *c.points.last().unwrap();
            assert!((first[0] - last[0]).abs() < 1e-3 && (first[1] - last[1]).abs() < 1e-3);
            for p in &c.points {
                assert!(p[0] >= -0.5 && p[0] <= 60.5);
                assert!(p[1] >= -0.5 && p[1] <= 60.5);
            }
        }
        // 球截面随 z 锥形收敛，平均面积必小于赤道截面；
        // 断言最大截面（赤道层 z=10）面积 ≈ πr²。
        let mut max_area: f64 = 0.0;
        for c in &out {
            let mut a = 0.0;
            for i in 0..c.points.len() {
                let p = c.points[i];
                let q = c.points[(i + 1) % c.points.len()];
                a += p[0] * q[1] - q[0] * p[1];
            }
            max_area = max_area.max((a / 2.0).abs());
        }
        let expected = std::f64::consts::PI * 8.0 * 8.0;
        assert!(
            (max_area - expected).abs() / expected < 0.10,
            "赤道截面面积 {max_area}"
        );
    }
}
