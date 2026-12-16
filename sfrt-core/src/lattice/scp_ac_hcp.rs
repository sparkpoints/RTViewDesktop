//! SCP / AC / HCP 网格点生成（§4.1-4.4）。输入为**已侵蚀**的层。
use crate::geometry::layers::RoiLayers;
use crate::Sphere;
use rayon::prelude::*;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatticePattern {
    Scp,
    Ac,
    Hcp,
}

fn arange(start: f64, end: f64, step: f64) -> Vec<f64> {
    if step <= 0.0 || end <= start {
        return vec![];
    }
    let mut v = Vec::new();
    let mut cur = start;
    while cur < end {
        v.push(cur);
        cur += step;
    }
    v
}

/// 绕中心 c 的欧拉旋转，顺序 X→Y→Z（§4.4）。
pub fn rotate_point(p: [f64; 3], rot_deg: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let (x, y, z) = (p[0] - c[0], p[1] - c[1], p[2] - c[2]);
    let (ax, ay, az) = (
        rot_deg[0].to_radians(),
        rot_deg[1].to_radians(),
        rot_deg[2].to_radians(),
    );
    // RotX
    let y1 = y * ax.cos() - z * ax.sin();
    let z1 = y * ax.sin() + z * ax.cos();
    // RotY
    let x2 = x * ay.cos() + z1 * ay.sin();
    let z2 = -x * ay.sin() + z1 * ay.cos();
    // RotZ
    let x3 = x2 * az.cos() - y1 * az.sin();
    let y3 = x2 * az.sin() + y1 * az.cos();
    [x3 + c[0], y3 + c[1], z2 + c[2]]
}

fn in_bounds(p: [f64; 3], b: [f64; 6]) -> bool {
    p[0] >= b[0] && p[0] <= b[1] && p[1] >= b[2] && p[1] <= b[3] && p[2] >= b[4] && p[2] <= b[5]
}

/// 在已侵蚀层内按 pattern 生成球心（半径由调用方/rasterize 决定，此处只产点）。
pub fn generate_points(
    layers: &RoiLayers,
    pattern: LatticePattern,
    spacing: f64,
    offset: [f64; 3],
    rotation_deg: [f64; 3],
    cancel: &AtomicBool,
) -> Result<Vec<Sphere>, rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    let b = layers.bounds();
    let (dx, dy, dz) = (b[1] - b[0], b[3] - b[2], b[5] - b[4]);
    let pad = (dx * dx + dy * dy + dz * dz).sqrt() * 0.5;
    let has_rot = rotation_deg.iter().any(|a| *a != 0.0);
    let center = [(b[0] + b[1]) / 2.0, (b[2] + b[3]) / 2.0, (b[4] + b[5]) / 2.0];
    let radius = 0.0; // 半径不在此处约束；由 rasterize 用 GUI R

    let candidates: Vec<[f64; 3]> = match pattern {
        LatticePattern::Scp => {
            let xs = arange(b[0] - pad, b[1] + pad, spacing);
            let ys = arange(b[2] - pad, b[3] + pad, spacing);
            let zs = arange(b[4] - pad, b[5] + pad, spacing);
            let mut v = Vec::new();
            for z in &zs {
                for y in &ys {
                    for x in &xs {
                        v.push([*x, *y, *z]);
                    }
                }
            }
            v
        }
        LatticePattern::Ac => {
            let xs = arange(b[0] - pad, b[1] + pad, spacing);
            let ys = arange(b[2] - pad, b[3] + pad, spacing);
            let zs = arange(b[4] - pad, b[5] + pad, spacing);
            let shift = spacing / 2.0;
            let mut v = Vec::new();
            for (k, z) in zs.iter().enumerate() {
                let s = if k % 2 == 1 { shift } else { 0.0 };
                for y in &ys {
                    for x in &xs {
                        v.push([*x + s, *y + s, *z]);
                    }
                }
            }
            v
        }
        LatticePattern::Hcp => {
            let dyy = spacing * (3.0_f64.sqrt() / 2.0);
            let dzz = spacing * (2.0_f64.sqrt() / 3.0_f64.sqrt()).sqrt();
            let ys = arange(b[2] - pad, b[3] + pad, dyy);
            let zs = arange(b[4] - pad, b[5] + pad, dzz);
            let xs = arange(b[0] - pad - spacing, b[1] + pad + spacing, spacing);
            let half = spacing / 2.0;
            let mut v = Vec::new();
            for (k, z) in zs.iter().enumerate() {
                for (j, y) in ys.iter().enumerate() {
                    let mut xoff = 0.0;
                    if k % 2 == 1 {
                        xoff += half;
                    }
                    if j % 2 == 1 {
                        xoff += half;
                    }
                    for x in &xs {
                        v.push([*x + xoff, *y, *z]);
                    }
                }
            }
            v
        }
    };

    // offset → 旋转 → bounds 预检 → is_inside（并行过滤）
    let accepted: Vec<[f64; 3]> = candidates
        .par_iter()
        .filter_map(|p| {
            crate::check_cancel(cancel).ok()?;
            let mut q = [p[0] + offset[0], p[1] + offset[1], p[2] + offset[2]];
            if has_rot {
                q = rotate_point(q, rotation_deg, center);
            }
            if in_bounds(q, b) && layers.contains_point(q) {
                Some(q)
            } else {
                None
            }
        })
        .collect();

    crate::check_cancel(cancel)?;
    Ok(accepted
        .into_iter()
        .map(|p| Sphere {
            x: p[0],
            y: p[1],
            z: p[2],
            r: radius,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_layers() -> RoiLayers {
        // 每个 contour 是单切片闭合环：z=0 与 z=30 各一个矩形。
        RoiLayers::from_contours(&[
            vec![
                [0.0, 0.0, 0.0],
                [60.0, 0.0, 0.0],
                [60.0, 60.0, 0.0],
                [0.0, 60.0, 0.0],
            ],
            vec![
                [0.0, 0.0, 30.0],
                [60.0, 0.0, 30.0],
                [60.0, 60.0, 30.0],
                [0.0, 60.0, 30.0],
            ],
        ])
    }

    #[test]
    fn scp_point_count_on_box() {
        let layers = box_layers();
        let pts = generate_points(&layers, LatticePattern::Scp, 10.0, [0.0; 3], [0.0; 3], &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(!pts.is_empty());
        // 所有点在 bounds 内
        let b = layers.bounds();
        for p in &pts {
            assert!(p.x >= b[0] - 1e-6 && p.x <= b[1] + 1e-6);
        }
    }

    #[test]
    fn hcp_min_spacing_approx_d() {
        let layers = box_layers();
        let pts = generate_points(&layers, LatticePattern::Hcp, 10.0, [0.0; 3], [0.0; 3], &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert!(pts.len() > 1);
        let mut mind = f64::INFINITY;
        for i in 0..pts.len() {
            for j in (i + 1)..pts.len() {
                let dx = pts[i].x - pts[j].x;
                let dy = pts[i].y - pts[j].y;
                let dz = pts[i].z - pts[j].z;
                mind = mind.min((dx * dx + dy * dy + dz * dz).sqrt());
            }
        }
        assert!(mind > 7.0 && mind <= 10.5, "min spacing {mind}");
    }
}
