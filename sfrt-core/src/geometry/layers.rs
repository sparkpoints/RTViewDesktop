//! 每 Z 层（mm, 患者坐标系）的布尔 mask 基座。z 键整数化：round(z*100) → i32。
//! 网格分辨率 0.5mm，供 rasterize / rings / tomo 共享同一坐标系。
use std::collections::BTreeMap;

use crate::Contour;

const RES: f64 = 0.5;
const PAD: f64 = 10.0;

pub struct RoiLayers {
    ox: f64,
    oy: f64,
    w: usize,
    h: usize,
    layers: BTreeMap<i32, Vec<bool>>,
    minx: f64,
    maxx: f64,
    miny: f64,
    maxy: f64,
    minz: f64,
    maxz: f64,
}

impl RoiLayers {
    /// 由 f64 LPS 轮廓点集构建；每个 `contour` 是一个单切片闭合环，按 z 分组同层 mask OR。
    pub fn from_contours(contours: &[Vec<[f64; 3]>]) -> Self {
        let mut minx = f64::INFINITY;
        let mut maxx = f64::NEG_INFINITY;
        let mut miny = f64::INFINITY;
        let mut maxy = f64::NEG_INFINITY;
        for c in contours {
            for p in c {
                minx = minx.min(p[0]);
                maxx = maxx.max(p[0]);
                miny = miny.min(p[1]);
                maxy = maxy.max(p[1]);
            }
        }
        if !minx.is_finite() {
            return Self::empty();
        }
        let ox = minx - PAD;
        let oy = miny - PAD;
        let w = (((maxx + PAD) - ox) / RES).ceil() as usize + 1;
        let h = (((maxy + PAD) - oy) / RES).ceil() as usize + 1;

        let mut by_z: BTreeMap<i32, Vec<bool>> = BTreeMap::new();
        for c in contours {
            if c.len() < 3 {
                continue;
            }
            let key = (c[0][2] * 100.0).round() as i32;
            let pts2d: Vec<[f64; 2]> = c.iter().map(|p| [p[0], p[1]]).collect();
            let ring = fill_ring(&pts2d, w, h, ox, oy, RES);
            match by_z.get_mut(&key) {
                Some(slot) => {
                    for i in 0..slot.len() {
                        if ring[i] {
                            slot[i] = true;
                        }
                    }
                }
                None => {
                    by_z.insert(key, ring);
                }
            }
        }
        // 紧致 XY bounds（扫真值单元）
        let mut mnx = f64::INFINITY;
        let mut mxx = f64::NEG_INFINITY;
        let mut mny = f64::INFINITY;
        let mut mxy = f64::NEG_INFINITY;
        let mut has = false;
        for mask in by_z.values() {
            for i in 0..mask.len() {
                if mask[i] {
                    has = true;
                    let r = i / w;
                    let c = i % w;
                    let x = ox + (c as f64 + 0.5) * RES;
                    let y = oy + (r as f64 + 0.5) * RES;
                    mnx = mnx.min(x);
                    mxx = mxx.max(x);
                    mny = mny.min(y);
                    mxy = mxy.max(y);
                }
            }
        }
        let (mnx, mxx, mny, mxy) = if has {
            (mnx, mxx, mny, mxy)
        } else {
            (ox, ox, oy, oy)
        };
        Self {
            ox,
            oy,
            w,
            h,
            layers: BTreeMap::new(),
            minx: mnx,
            maxx: mxx,
            miny: mny,
            maxy: mxy,
            minz: f64::INFINITY,
            maxz: f64::NEG_INFINITY,
        }
        .with_z_range(by_z)
    }

    fn empty() -> Self {
        Self {
            ox: 0.0,
            oy: 0.0,
            w: 1,
            h: 1,
            layers: BTreeMap::new(),
            minx: 0.0,
            maxx: 0.0,
            miny: 0.0,
            maxy: 0.0,
            minz: 0.0,
            maxz: 0.0,
        }
    }

    fn with_z_range(mut self, by_z: BTreeMap<i32, Vec<bool>>) -> Self {
        if let (Some(f), Some(l)) = (by_z.first_key_value(), by_z.last_key_value()) {
            self.minz = *f.0 as f64 / 100.0;
            self.maxz = *l.0 as f64 / 100.0;
        }
        self.layers = by_z;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    pub fn z_positions(&self) -> Vec<f64> {
        self.layers.keys().map(|k| (*k as f64) / 100.0).collect()
    }

    /// 公开迭代各层 (z 键, mask)。
    pub fn layer_masks(&self) -> impl Iterator<Item = (i32, &Vec<bool>)> + '_ {
        self.layers.iter().map(|(k, v)| (*k, v))
    }

    /// 共享网格参数 (ox, oy, res, w, h)。
    pub fn grid(&self) -> (f64, f64, f64, usize, usize) {
        (self.ox, self.oy, RES, self.w, self.h)
    }

    /// 最近 z 层的 mask（无 z 容差，与 Python 一致）。
    pub fn layer(&self, z: f64) -> Option<&Vec<bool>> {
        self.nearest_key(z).and_then(|k| self.layers.get(&k))
    }

    fn nearest_key(&self, z: f64) -> Option<i32> {
        if self.layers.is_empty() {
            return None;
        }
        let key = (z * 100.0).round() as i32;
        if self.layers.contains_key(&key) {
            return Some(key);
        }
        let target = z * 100.0;
        self.layers
            .keys()
            .min_by(|a, b| {
                let da = (**a as f64 - target).abs();
                let db = (**b as f64 - target).abs();
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .copied()
    }

    /// 每层面积（mm²）= 真值单元数 × res²。
    pub fn layer_area(&self, z: f64) -> f64 {
        self.layer(z)
            .map(|m| m.iter().filter(|&&b| b).count() as f64 * RES * RES)
            .unwrap_or(0.0)
    }

    /// 梯形棱柱体积：Σ (A_i + A_{i+1})/2 · Δz
    pub fn volume(&self) -> f64 {
        let zs: Vec<f64> = self.layers.keys().map(|k| (*k as f64) / 100.0).collect();
        let areas: Vec<f64> = zs.iter().map(|&z| self.layer_area(z)).collect();
        let mut v = 0.0;
        for i in 0..zs.len().saturating_sub(1) {
            let dz = (zs[i + 1] - zs[i]).abs();
            v += (areas[i] + areas[i + 1]) * 0.5 * dz;
        }
        v
    }

    /// 总层面积和（用于 Tomo 面积预算）。
    pub fn total_area(&self) -> f64 {
        self.layers
            .values()
            .map(|m| m.iter().filter(|&&b| b).count() as f64 * RES * RES)
            .sum()
    }

    /// (min_x, max_x, min_y, max_y, min_z, max_z)
    pub fn bounds(&self) -> [f64; 6] {
        [
            self.minx, self.maxx, self.miny, self.maxy, self.minz, self.maxz,
        ]
    }

    /// 点判入：最近层 + 单元查表。
    pub fn contains_point(&self, p: [f64; 3]) -> bool {
        match self.layer(p[2]) {
            Some(m) => {
                let c = (((p[0] - self.ox) / RES).floor() as isize).clamp(0, self.w as isize - 1);
                let r = (((p[1] - self.oy) / RES).floor() as isize).clamp(0, self.h as isize - 1);
                m[(r as usize) * self.w + c as usize]
            }
            None => false,
        }
    }

    /// 侵蚀：每层距离场（到最近背景）≥ margin 的单元保留。
    pub fn erode(&self, margin: f64) -> Self {
        let mut by_z = BTreeMap::new();
        for (&k, mask) in &self.layers {
            let e = erode_mask(mask, self.w, self.h, margin);
            if e.iter().any(|&b| b) {
                by_z.insert(k, e);
            }
        }
        self.rebuild(by_z)
    }

    /// 膨胀：距前景 ≤ margin 的单元保留（NACVT 闭运算用，§6.1）。
    pub fn dilate(&self, margin: f64) -> Self {
        let mut by_z = BTreeMap::new();
        for (&k, mask) in &self.layers {
            let dist = distance_to_foreground(mask, self.w, self.h);
            let d: Vec<bool> = dist.iter().map(|&d| d <= margin).collect();
            if d.iter().any(|&b| b) {
                by_z.insert(k, d);
            }
        }
        self.rebuild(by_z)
    }

    /// 形态学闭运算：膨胀(margin) 后侵蚀(margin)——填充小凹陷/间隙（§6.1 Medium 类）。
    pub fn close(&self, margin: f64) -> Self {
        self.dilate(margin).erode(margin)
    }

    /// 由新层 mask 重建（紧致 XY bounds 按单元重算，与 from_contours 同口径：单元中心）。
    fn rebuild(&self, by_z: BTreeMap<i32, Vec<bool>>) -> Self {
        let mut mnx = f64::INFINITY;
        let mut mxx = f64::NEG_INFINITY;
        let mut mny = f64::INFINITY;
        let mut mxy = f64::NEG_INFINITY;
        for mask in by_z.values() {
            for i in 0..mask.len() {
                if mask[i] {
                    let r = i / self.w;
                    let c = i % self.w;
                    let x = self.ox + (c as f64 + 0.5) * RES;
                    let y = self.oy + (r as f64 + 0.5) * RES;
                    mnx = mnx.min(x);
                    mxx = mxx.max(x);
                    mny = mny.min(y);
                    mxy = mxy.max(y);
                }
            }
        }
        let (mnx, mxx, mny, mxy) = if mnx.is_finite() {
            (mnx, mxx, mny, mxy)
        } else {
            (self.ox, self.ox, self.oy, self.oy)
        };
        Self {
            ox: self.ox,
            oy: self.oy,
            w: self.w,
            h: self.h,
            layers: BTreeMap::new(),
            minx: mnx,
            maxx: mxx,
            miny: mny,
            maxy: mxy,
            minz: self.minz,
            maxz: self.maxz,
        }
        .with_z_range(by_z)
    }

    /// 单层侵蚀（供 Tomo）。
    pub fn erode_layer(&self, z: f64, margin: f64) -> Option<Vec<bool>> {
        let m = self.layer(z)?;
        let e = erode_mask(m, self.w, self.h, margin);
        if e.iter().any(|&b| b) {
            Some(e)
        } else {
            None
        }
    }

    /// 选最大内切圆中心：候选=质心（若在前景）+ 前景单元，取到边界距离最大者。
    pub fn pick_center(&self, mask: &Vec<bool>) -> Option<([f64; 2], f64)> {
        let dist = distance_to_background(mask, self.w, self.h);
        let mut sumx = 0.0;
        let mut sumy = 0.0;
        let mut n = 0u64;
        for i in 0..mask.len() {
            if mask[i] {
                let r = i / self.w;
                let c = i % self.w;
                sumx += self.ox + (c as f64 + 0.5) * RES;
                sumy += self.oy + (r as f64 + 0.5) * RES;
                n += 1;
            }
        }
        if n == 0 {
            return None;
        }
        let cx = sumx / n as f64;
        let cy = sumy / n as f64;
        let mut best: Option<([f64; 2], f64)> = None;
        let consider = |idx: usize, best: &mut Option<([f64; 2], f64)>| {
            if mask[idx] && dist[idx].is_finite() {
                let r = idx / self.w;
                let c = idx % self.w;
                let x = self.ox + (c as f64 + 0.5) * RES;
                let y = self.oy + (r as f64 + 0.5) * RES;
                let d = dist[idx];
                if best.map_or(true, |(_, bd)| d > bd) {
                    *best = Some(([x, y], d));
                }
            }
        };
        let centroid_idx = (((cy - self.oy) / RES).floor() as isize).clamp(0, self.h as isize - 1)
            * self.w as isize
            + (((cx - self.ox) / RES).floor() as isize).clamp(0, self.w as isize - 1);
        consider(centroid_idx as usize, &mut best);
        for i in 0..mask.len() {
            consider(i, &mut best);
        }
        best
    }

    /// 圆盘 mask（中心 (cx,cy) 世界坐标、半径 r）与 `inner`（已侵蚀层）求交，提取轮廓。
    pub fn disk_contours(
        &self,
        cx: f64,
        cy: f64,
        r: f64,
        inner: &Vec<bool>,
        z: f64,
    ) -> Vec<Contour> {
        let mut disk = vec![false; self.w * self.h];
        let gr = (r / RES).ceil() as isize + 1;
        let gi = ((cx - self.ox) / RES).round() as isize;
        let gj = ((cy - self.oy) / RES).round() as isize;
        for di in -gr..=gr {
            let row = gj + di;
            if row < 0 || row >= self.h as isize {
                continue;
            }
            for dj in -gr..=gr {
                let col = gi + dj;
                if col < 0 || col >= self.w as isize {
                    continue;
                }
                if (di as f64).powi(2) + (dj as f64).powi(2) <= (r / RES + 0.5).powi(2) {
                    disk[(row as usize) * self.w + col as usize] = true;
                }
            }
        }
        for i in 0..disk.len() {
            disk[i] &= inner[i];
        }
        crate::contour::mask_to_contours(&disk, self.w, self.h, self.ox, self.oy, RES, z)
    }
}

/// 扫描线 even-odd 填充一个 2D 环为布尔 mask。
fn fill_ring(pts: &[[f64; 2]], w: usize, h: usize, ox: f64, oy: f64, res: f64) -> Vec<bool> {
    let mut mask = vec![false; w * h];
    if pts.len() < 3 {
        return mask;
    }
    for r in 0..h {
        let y = oy + (r as f64 + 0.5) * res;
        let mut xs: Vec<f64> = Vec::new();
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            if (a[1] <= y && b[1] > y) || (b[1] <= y && a[1] > y) {
                let t = (y - a[1]) / (b[1] - a[1]);
                xs.push(a[0] + t * (b[0] - a[0]));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in xs.chunks_exact(2) {
            let c0 = (((pair[0] - ox) / res).floor() as isize)
                .max(0)
                .min(w as isize);
            let c1 = (((pair[1] - ox) / res).ceil() as isize)
                .max(0)
                .min(w as isize);
            for c in c0..c1 {
                mask[r * w + c as usize] = true;
            }
        }
    }
    mask
}

/// 多源 BFS：每个单元到最近背景（false）单元的距离（mm）。
fn distance_to_background(mask: &[bool], w: usize, h: usize) -> Vec<f64> {
    let seeds: Vec<bool> = mask.iter().map(|&b| !b).collect();
    distance_to_seeds(&seeds, w, h)
}

/// 多源 BFS：每个单元到最近前景（true）单元的距离（mm）。
fn distance_to_foreground(mask: &[bool], w: usize, h: usize) -> Vec<f64> {
    distance_to_seeds(mask, w, h)
}

/// 多源 BFS：每个单元到最近种子单元的距离（mm，8 邻域）。
fn distance_to_seeds(seeds: &[bool], w: usize, h: usize) -> Vec<f64> {
    let n = w * h;
    let res = RES;
    let mut dist = vec![f64::INFINITY; n];
    use std::collections::VecDeque;
    let mut q: VecDeque<usize> = VecDeque::new();
    for i in 0..n {
        if seeds[i] {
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

fn erode_mask(mask: &[bool], w: usize, h: usize, margin: f64) -> Vec<bool> {
    let dist = distance_to_background(mask, w, h);
    dist.iter()
        .zip(mask.iter())
        .map(|(d, _)| *d >= margin)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_contour(z: f64, x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 3]> {
        vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    #[test]
    fn groups_same_z_and_unions() {
        let contours = vec![
            box_contour(10.001, 0.0, 0.0, 10.0, 10.0),
            box_contour(10.004, 10.0, 0.0, 20.0, 10.0), // 同层 (round→1000)
        ];
        let layers = RoiLayers::from_contours(&contours);
        assert_eq!(layers.z_positions().len(), 1);
        assert!((layers.total_area() - 200.0).abs() < 20.0); // 20×10 单层
    }

    #[test]
    fn box_volume_matches_trapezoid() {
        let contours: Vec<Vec<[f64; 3]>> = (0..=3)
            .map(|z| box_contour(z as f64, 0.0, 0.0, 10.0, 10.0))
            .collect();
        let layers = RoiLayers::from_contours(&contours);
        assert!((layers.volume() - 100.0 * 3.0).abs() < 30.0);
    }

    #[test]
    fn erode_shrinks_bounds() {
        let contours = vec![box_contour(0.0, 0.0, 0.0, 20.0, 20.0)];
        let layers = RoiLayers::from_contours(&contours);
        let eroded = layers.erode(5.0);
        let [minx, maxx, miny, maxy, _, _] = eroded.bounds();
        assert!(minx >= 4.0 && maxx <= 16.0 && miny >= 4.0 && maxy <= 16.0);
    }

    #[test]
    fn contains_point_nearest_layer() {
        let contours = vec![box_contour(5.0, 0.0, 0.0, 10.0, 10.0)];
        let layers = RoiLayers::from_contours(&contours);
        assert!(layers.contains_point([5.0, 5.0, 5.3])); // 最近层 5.0
        assert!(!layers.contains_point([15.0, 5.0, 5.3]));
    }
}
