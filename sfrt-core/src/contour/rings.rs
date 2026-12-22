//! rings & body 后处理（§8.3）：mask 法（共享 0.5mm 网格）。
//! body=GTV−球；rings=球距离场环形带（逐级外扩差集，外环不含内环，默认裁剪至 GTV⊆body）；
//! NT1=患者 body−球−全部环（即 body 中距球表面 > d_max 的细胞，对应原 Python body-spheres2）。
use crate::contour::mask_to_contours;
use crate::geometry::layers::RoiLayers;
use crate::{Contour, RingSet, Sphere};
use rayon::prelude::*;
use std::sync::atomic::AtomicBool;

/// 环配置：名称前缀 + 一组外扩距离（mm，距球表面）。
/// 距离升序解释：ring_i = 距离场 (d_{i-1}, d_i] 的环形带（d_0=0 为球面），
/// 各级互斥、外环不包含内环（对应原 Python buffer 逐级差集逻辑）。
#[derive(Clone, Debug)]
pub struct RingsConfig {
    pub prefix: String,
    pub distances: Vec<f64>,
}

/// 生成 body（GTV−球）、等值环与 NT1（患者 body−球−全部环）。
/// `body_layers` 为可选患者体轮廓（NAME 含 BODY/EXTERNAL/PATIENT）；缺省时 NT1 为空。
/// 返回 (body, rings, nt1)。
pub fn rings_and_body(
    spheres: &[Sphere],
    layers: &RoiLayers,
    rings: Option<&RingsConfig>,
    body: bool,
    body_layers: Option<&RoiLayers>,
    cancel: &AtomicBool,
) -> Result<(Vec<Contour>, Vec<RingSet>, Vec<Contour>), rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    if spheres.is_empty() || layers.is_empty() {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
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
                    // 距离升序：ring_i = (d_{i-1}, d_i] 环形带，首级内缘为球面（d_0=0）。
                    let mut distances = cfg.distances.clone();
                    distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let mut prev = 0.0;
                    for d in distances {
                        let band = band_mask(&dist_field, &gtv, n, prev, d);
                        let cs = mask_to_contours(&band, w, h, ox, oy, res, z);
                        // 每级恒产出一个 RingSet（contours 可空），保证跨层索引对齐；
                        // 空环在汇总末尾统一过滤。
                        ring_sets.push(RingSet {
                            name_suffix: format!("{}_r{d:.1}", cfg.prefix),
                            contours: cs,
                        });
                        prev = d;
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
            // 按距离级索引合并各层 contours（与 body 的 extend 语义一致），
            // 而非整组覆盖——否则环只保留最后一层的轮廓。
            match ring_by_idx.get_mut(i) {
                Some(Some(slot)) => slot.contours.extend(set.contours),
                Some(slot) => *slot = Some(set),
                None => ring_by_idx.push(Some(set)),
            }
        }
    }
    let rings_acc: Vec<RingSet> = ring_by_idx
        .into_iter()
        .flatten()
        .filter(|r| !r.contours.is_empty())
        .collect();

    // NT1 = 患者 body − 球 − 全部环（body 中距球表面 > d_max 的区域）。
    let nt1_acc = if body {
        if let Some(bl) = body_layers {
            let d_max = rings
                .map(|r| r.distances.iter().cloned().fold(0.0_f64, f64::max))
                .unwrap_or(0.0);
            nt1_contours(bl, spheres, d_max, cancel)?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    Ok((body_acc, rings_acc, nt1_acc))
}

/// NT1 轮廓：患者 body 层 mask 中距最近球表面 > d_max 的细胞（逐层 2D 距离场，
/// 与 rings 的逐层 buffer 语义一致；在 body 自身网格上计算，可超出 GTV）。
/// d_max=0（未配环）时退化为 body−球。
fn nt1_contours(
    body: &RoiLayers,
    spheres: &[Sphere],
    d_max: f64,
    cancel: &AtomicBool,
) -> Result<Vec<Contour>, rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    if spheres.is_empty() || body.is_empty() {
        return Ok(Vec::new());
    }
    let (ox, oy, res, w, h) = body.grid();
    let n = w * h;
    let out: Vec<Vec<Contour>> = body
        .z_positions()
        .par_iter()
        .map(|&z| {
            let Some(bmask) = body.layer(z) else {
                return Vec::new();
            };
            let sphere_m = sphere_mask(spheres, z, w, h, ox, oy, res);
            let dist = distance_field(&sphere_m, w, h, res);
            let mut nt1 = Vec::with_capacity(n);
            for i in 0..n {
                nt1.push(bmask[i] && dist[i] > d_max);
            }
            mask_to_contours(&nt1, w, h, ox, oy, res, z)
        })
        .collect();
    let mut acc = Vec::new();
    for cs in out {
        crate::check_cancel(cancel)?;
        acc.extend(cs);
    }
    Ok(acc)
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

/// 距离场中 `dist ∈ (d_prev, d]` 且位于 gtv 内的单元（环形带）。
/// 内缘开区间、外缘闭区间 → 相邻环带互斥（外环不包含内环）；
/// d_prev=0 时排除球体内部（dist=0），环带天然位于 body（GTV−球）内。
fn band_mask(dist: &[f64], gtv: &[bool], n: usize, d_prev: f64, d: f64) -> Vec<bool> {
    let mut out = vec![false; n];
    for i in 0..n {
        out[i] = gtv[i] && dist[i] > d_prev && dist[i] <= d;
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
        let (body, rings, _nt1) = rings_and_body(
            &spheres,
            &layers,
            Some(&RingsConfig {
                prefix: "ring".into(),
                distances: vec![5.0],
            }),
            true,
            None,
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

    #[test]
    fn rings_are_disjoint_annuli_accumulated_over_layers() {
        // 球 (30,30,10) r=10；环距离 [2,4] → ring_0=(0,2]、ring_1=(2,4] 互斥环形带。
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
        let (_, rings, _) = rings_and_body(
            &spheres,
            &layers,
            Some(&RingsConfig {
                prefix: "ring".into(),
                distances: vec![2.0, 4.0],
            }),
            false,
            None,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(rings.len(), 2, "两个距离级应产出两组环");
        // 环形带须跨全部球层累积 contours（而非仅最后一层）。
        let mut zs: Vec<f64> = rings[1].contours.iter().map(|c| c.z).collect();
        zs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        zs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        assert!(zs.len() > 5, "环 contours 应覆盖多层，实际 {} 层", zs.len());
        // 球面外 3.5mm（距心 13.5mm）的点：属 ring_1 (2,4]，不属 ring_0 (0,2]。
        let in_set = |set: &RingSet, p: [f64; 2], z: f64| {
            let mut inside = false;
            for c in set.contours.iter().filter(|c| (c.z - z).abs() < 0.5) {
                if point_in_poly(p, &c.points) {
                    inside = !inside;
                }
            }
            inside
        };
        assert!(
            in_set(&rings[1], [43.5, 30.0], 10.0),
            "3.5mm 点应落入 ring_1"
        );
        assert!(
            !in_set(&rings[0], [43.5, 30.0], 10.0),
            "3.5mm 点不应落入 ring_0"
        );
        // 球心在球体内，不属任何环形带。
        assert!(!in_set(&rings[0], [30.0, 30.0], 10.0));
        assert!(!in_set(&rings[1], [30.0, 30.0], 10.0));
    }

    #[test]
    fn nt1_is_body_minus_vertex_minus_rings() {
        // GTV (40-60)² 内含球 (50,50,10) r=5；患者 body (0-100)²。
        // 环距离 [5] → d_max=5；NT1 = body 中距球表面 > 5mm 的区域（可超出 GTV）。
        let mut gtv_contours = Vec::new();
        let mut body_contours = Vec::new();
        for i in 0..=20u32 {
            let z = i as f64;
            gtv_contours.push(box_contour(z, 40.0, 40.0, 60.0, 60.0));
            body_contours.push(box_contour(z, 0.0, 0.0, 100.0, 100.0));
        }
        let gtv = RoiLayers::from_contours(&gtv_contours);
        let body = RoiLayers::from_contours(&body_contours);
        let spheres = vec![Sphere {
            x: 50.0,
            y: 50.0,
            z: 10.0,
            r: 5.0,
        }];
        let (_, _, nt1) = rings_and_body(
            &spheres,
            &gtv,
            Some(&RingsConfig {
                prefix: "ring".into(),
                distances: vec![5.0],
            }),
            true,
            Some(&body),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert!(!nt1.is_empty(), "NT1 不应为空");
        let in_nt1 = |p: [f64; 2]| {
            let mut inside = false;
            for c in nt1.iter().filter(|c| (c.z - 10.0).abs() < 0.5) {
                if point_in_poly(p, &c.points) {
                    inside = !inside;
                }
            }
            inside
        };
        // 距球心 15mm（距球面 10mm > 5）且在 GTV 外、body 内 → 属 NT1。
        assert!(in_nt1([50.0, 65.0]), "GTV 外 10mm 处应属 NT1");
        // 距球心 8mm（距球面 3mm ≤ 5，环壳内）→ 不属 NT1。
        assert!(!in_nt1([50.0, 58.0]), "环壳内不应属 NT1");
        // 球心 → 不属 NT1。
        assert!(!in_nt1([50.0, 50.0]), "球心不应属 NT1");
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
