//! 球→每层轮廓栅格化（§8）与 rings/body（§8.3）。
//! 共享：布尔 mask → marching squares → 折线拼接 → Douglas-Peucker 简化 → 闭合 ≥4 点。
mod rasterize;
mod rings;

pub use rasterize::rasterize_spheres;
pub use rings::{rings_and_body, RingsConfig};

use crate::Contour;
use std::collections::HashMap;

/// 布尔 mask 提取闭合轮廓（世界坐标，简化，闭合 ≥4 点）。
pub(crate) fn mask_to_contours(
    mask: &[bool],
    w: usize,
    h: usize,
    ox: f64,
    oy: f64,
    res: f64,
    z: f64,
) -> Vec<Contour> {
    if w < 2 || h < 2 {
        return Vec::new();
    }
    let segs = marching_segments(mask, w, h, res, ox, oy);
    let lines = chain_segments(segs, res);
    lines
        .into_iter()
        .filter(|pts| pts.len() >= 3)
        .map(|mut pts| {
            pts = simplify(pts, 0.15);
            ensure_closed_4(&mut pts);
            pts
        })
        .filter(|pts| pts.len() >= 4)
        .map(|points| Contour { z, points })
        .collect()
}

/// 16-case marching squares（二进制 mask，阈值 0.5 → 边中点）。输出世界坐标线段。
fn marching_segments(
    mask: &[bool],
    w: usize,
    h: usize,
    res: f64,
    ox: f64,
    oy: f64,
) -> Vec<[[f64; 2]; 2]> {
    let mut segs = Vec::new();
    for r in 0..h - 1 {
        for c in 0..w - 1 {
            let b0 = mask[r * w + c] as u32; // BL
            let b1 = mask[r * w + c + 1] as u32; // BR
            let b2 = mask[(r + 1) * w + c + 1] as u32; // TR
            let b3 = mask[(r + 1) * w + c] as u32; // TL
            let trans = [b3 != b2, b1 != b2, b0 != b1, b0 != b3]; // top, right, bottom, left
            let (cf, rf) = (c as f64, r as f64);
            // 边中点须与 trans 对齐：top=b3≠b2（row r+1 边），bottom=b0≠b1（row r 边）。
            let etop = [ox + (cf + 0.5) * res, oy + (rf + 1.0) * res];
            let eright = [ox + (cf + 1.0) * res, oy + (rf + 0.5) * res];
            let ebottom = [ox + (cf + 0.5) * res, oy + rf * res];
            let eleft = [ox + cf * res, oy + (rf + 0.5) * res];
            let mids = [etop, eright, ebottom, eleft];
            let idx: Vec<usize> = (0..4).filter(|i| trans[*i]).collect();
            match idx.len() {
                2 => segs.push([mids[idx[0]], mids[idx[1]]]),
                4 => {
                    segs.push([mids[3], mids[2]]);
                    segs.push([mids[0], mids[1]]);
                }
                _ => {}
            }
        }
    }
    segs
}

/// 端点量化拼接线段为折线。
fn chain_segments(segs: Vec<[[f64; 2]; 2]>, res: f64) -> Vec<Vec<[f64; 2]>> {
    // 边中点落在 res/2 网格上；量化步距须为 res/2（q=2/res），
    // 否则同格相邻的两类中点（如底边与右边中点）会碰撞到同一键，导致错接。
    let q = 2.0 / res;
    let key = |p: [f64; 2]| ((p[0] * q).round() as i64, (p[1] * q).round() as i64);
    let mut adj: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, s) in segs.iter().enumerate() {
        adj.entry(key(s[0])).or_default().push(i);
        adj.entry(key(s[1])).or_default().push(i);
    }
    let mut used = vec![false; segs.len()];
    let mut out = Vec::new();
    for i in 0..segs.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut line = vec![segs[i][0], segs[i][1]];
        // 向两端扩展
        for backward in [false, true] {
            let mut cur_end = if backward { segs[i][0] } else { segs[i][1] };
            let mut guard = 0;
            while guard < segs.len() {
                guard += 1;
                let ck = key(cur_end);
                let next = adj
                    .get(&ck)
                    .and_then(|v| v.iter().find(|&&si| !used[si]).copied());
                let Some(si) = next else { break };
                used[si] = true;
                let s = segs[si];
                let b = if backward {
                    s[1]
                } else if key(s[0]) == ck {
                    s[1]
                } else {
                    s[0]
                };
                if backward {
                    line.insert(0, b);
                } else {
                    line.push(b);
                }
                cur_end = b;
            }
        }
        out.push(line);
    }
    out
}

fn point_line_dist(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let apx = p[0] - a[0];
    let apy = p[1] - a[1];
    let ab2 = abx * abx + aby * aby;
    let t = if ab2 > 0.0 {
        (apx * abx + apy * aby) / ab2
    } else {
        0.0
    };
    let tc = t.clamp(0.0, 1.0);
    let cx = a[0] + tc * abx;
    let cy = a[1] + tc * aby;
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    (dx * dx + dy * dy).sqrt()
}

/// Douglas-Peucker 简化（保持闭合）。
fn simplify(pts: Vec<[f64; 2]>, tol: f64) -> Vec<[f64; 2]> {
    if pts.len() < 4 {
        return pts;
    }
    let last = *pts.last().unwrap();
    let closed = (pts[0][0] - last[0]).abs() < 1e-6 && (pts[0][1] - last[1]).abs() < 1e-6;
    let open: Vec<[f64; 2]> = if closed {
        pts[..pts.len() - 1].to_vec()
    } else {
        pts.clone()
    };
    if open.len() < 3 {
        return pts;
    }
    let mut keep = vec![false; open.len()];
    keep[0] = true;
    keep[open.len() - 1] = true;
    let mut stack = vec![(0usize, open.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let [ax, ay] = open[a];
        let [bx, by] = open[b];
        let mut maxd = 0.0;
        let mut idx = a;
        for i in (a + 1)..b {
            let d = point_line_dist(open[i], [ax, ay], [bx, by]);
            if d > maxd {
                maxd = d;
                idx = i;
            }
        }
        if maxd > tol {
            keep[idx] = true;
            stack.push((a, idx));
            stack.push((idx, b));
        }
    }
    let mut out: Vec<[f64; 2]> = open
        .iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, p)| *p)
        .collect();
    if closed && out.len() >= 2 {
        out.push(out[0]);
    }
    out
}

/// 确保闭合且 ≥4 点（不足时用原始点补）。
fn ensure_closed_4(pts: &mut Vec<[f64; 2]>) {
    if pts.len() < 3 {
        return;
    }
    let last = *pts.last().unwrap();
    if (pts[0][0] - last[0]).abs() > 1e-6 || (pts[0][1] - last[1]).abs() > 1e-6 {
        pts.push(pts[0]);
    }
    if pts.len() < 4 {
        // 3 点 + 闭合点 → 在中间补一个点
        if pts.len() == 3 {
            let mid = [(pts[1][0] + pts[2][0]) / 2.0, (pts[1][1] + pts[2][1]) / 2.0];
            pts.insert(2, mid);
            pts.push(pts[0]);
        }
    }
}
