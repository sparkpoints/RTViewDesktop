//! rings & body 后处理（§8.3）：mask 法（共享 0.5mm 网格）。body=GTV−球；rings=球距离场等值环。
use crate::contour::mask_to_contours;
use crate::geometry::layers::RoiLayers;
use crate::{Contour, RingSet, Sphere};
use rayon::prelude::*;
use std::sync::atomic::AtomicBool;

/// 环配置：名称前缀 + 一组距离（mm，距球表面的等值环）。
#[derive(Clone, Debug)]
pub struct RingsConfig {
    pub prefix: String,
    pub distances: Vec<f64>,
}

/// 生成 body（GTV 减去球体）与若干等值环。
pub fn rings_and_body(
    spheres: &[Sphere],
    layers: &RoiLayers,
    rings: Option<&RingsConfig>,
    body: bool,
    cancel: &AtomicBool,
) -> Result<(Vec<Contour>, Vec<RingSet>), rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    if spheres.is_empty() || layers.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let (ox, oy, res, w, h) = layers.grid();
    let n = w * h;

    let out: Vec<(Vec<Contour>, Vec<RingSet>)> = layers
        .z_positions()
        .par_iter()
        .map(|&z| {
            let gtv = match layers.layer(z) {
                Some(m) => m.clone(),
                None => return (Vec::new(), Vec::new()),
            };
            let sphere_mask = sphere_mask(spheres, z, w, h, ox, oy, res);
            let mut body_c = Vec::new();
            if body {
                let mut bm = Vec::with_capacity(n);
                for i in 0..n {
                    bm.push(gtv[i] && !sphere_mask[i]);
                }
                body_c = mask_to_contours(&bm, w, h, ox, oy, res, z);
            }
            let mut ring_sets = Vec::new();
            if let Some(cfg) = rings {
                if !cfg.distances.is_empty() {
                    let dist_field = distance_field(&sphere_mask, w, h, res);
                    for d in &cfg.distances {
                        let band = band_mask(&dist_field, &gtv, n, *d, res);
                        let cs = mask_to_contours(&band, w, h, ox, oy, res, z);
                        if !cs.is_empty() {
                            ring_sets.push(RingSet {
                                name_suffix: format!("{}_r{d:.1}", cfg.prefix),
                                contours: cs,
                            });
                        }
                    }
                }
            }
            (body_c, ring_sets)
        })
        .collect();

    let mut body_acc = Vec::new();
    let mut ring_by_idx: Vec<Option<RingSet>> = Vec::new();
    for (bc, rs) in out {
        crate::check_cancel(cancel)?;
        body_acc.extend(bc);
        for (i, set) in rs.into_iter().enumerate() {
            match ring_by_idx.get_mut(i) {
                Some(slot) => *slot = Some(set),
                None => ring_by_idx.push(Some(set)),
            }
        }
    }
    let rings_acc: Vec<RingSet> = ring_by_idx.into_iter().flatten().collect();
    Ok((body_acc, rings_acc))
}

/// 球体在某层的并集圆盘 mask（共享网格）。
fn sphere_mask(
    spheres: &[Sphere],
    z: f64,
    w: usize,
    h: usize,
    ox: f64,
    oy: f64,
    res: f64,
) -> Vec<bool> {
    let mut mask = vec![false; w * h];
    for s in spheres {
        let dz = z - s.z;
        if dz.abs() > s.r {
            continue;
        }
        let r = (s.r * s.r - dz * dz).max(0.0).sqrt();
        let gi = ((s.x - ox) / res).round() as isize;
        let gj = ((s.y - oy) / res).round() as isize;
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
    mask
}

/// 多源 BFS 距离场：到最近前景（球）单元的距离（mm）。
fn distance_field(mask: &[bool], w: usize, h: usize, res: f64) -> Vec<f64> {
    let n = w * h;
    let mut dist = vec![f64::INFINITY; n];
    use std::collections::VecDeque;
    let mut q: VecDeque<usize> = VecDeque::new();
    for i in 0..n {
        if mask[i] {
            dist[i] = 0.0;
            q.push_back(i);
        }
    }
    let diag = res * 2.0_f64.sqrt();
    while let Some(idx) = q.pop_front() {
        let r = (idx / w) as isize;
        let c = (idx % w) as isize;
        let d = dist[idx];
        for (dr, dc, step) in [(-1, 0, res), (1, 0, res), (0, -1, res), (0, 1, res)] {
            let rr = r + dr;
            let cc = c + dc;
            if rr < 0 || rr >= h as isize || cc < 0 || cc >= w as isize {
                continue;
            }
            let ni = (rr * w as isize + cc) as usize;
            let nd = d + step;
            if nd < dist[ni] {
                dist[ni] = nd;
                q.push_back(ni);
            }
        }
        for (dr, dc) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
            let rr = r + dr;
            let cc = c + dc;
            if rr < 0 || rr >= h as isize || cc < 0 || cc >= w as isize {
                continue;
            }
            let ni = (rr * w as isize + cc) as usize;
            let nd = d + diag;
            if nd < dist[ni] {
                dist[ni] = nd;
                q.push_back(ni);
            }
        }
    }
    dist
}

/// 距离场中 `dist ∈ [d - bw/2, d + bw/2]` 且位于 gtv 内的单元（环带）。
fn band_mask(dist: &[f64], gtv: &[bool], n: usize, d: f64, res: f64) -> Vec<bool> {
    let bw = res * 2.0;
    let mut out = vec![false; n];
    for i in 0..n {
        out[i] = gtv[i] && dist[i] <= d + bw * 0.5 && dist[i] >= d - bw * 0.5;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_contour(z: f64, x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 3]> {
        vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    #[test]
    fn body_is_gtv_minus_sphere() {
        let mut contours = Vec::new();
        for i in 0..=20u32 {
            contours.push(box_contour(i as f64, 0.0, 0.0, 60.0, 60.0));
        }
        let layers = RoiLayers::from_contours(&contours);
        let spheres = vec![Sphere {
            x: 30.0,
            y: 30.0,
            z: 10.0,
            r: 10.0,
        }];
        let (body, rings) = rings_and_body(
            &spheres,
            &layers,
            Some(&RingsConfig {
                prefix: "ring".into(),
                distances: vec![5.0],
            }),
            true,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert!(!body.is_empty());
        // body 不应覆盖球心：z=10 处 body = 外框轮廓 + 球洞轮廓，
        // 球心同时落在两者内部，须按奇偶（XOR）判定才在 body 之外。
        let center_in = |z: f64| {
            let mut inside = false;
            for c in body.iter().filter(|c| (c.z - z).abs() < 0.5) {
                if point_in_poly([30.0, 30.0], &c.points) {
                    inside = !inside;
                }
            }
            inside
        };
        assert!(!center_in(10.0));
        assert!(!rings.is_empty());
    }

    fn point_in_poly(p: [f64; 2], pts: &[[f64; 2]]) -> bool {
        let mut inside = false;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            if (a[1] > p[1]) != (b[1] > p[1]) {
                let xint = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                if p[0] < xint {
                    inside = !inside;
                }
            }
        }
        inside
    }
}
