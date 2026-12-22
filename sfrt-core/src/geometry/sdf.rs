//! NACVT SDF 网格（§6.3）：1mm 体素化 + 两遍 chamfer 距离变换 + 三线性插值。
//!
//! - bbox 外扩 pad=5mm；z 匹配容差 `max(0.51·最大层间距, 1.5·resolution)`，超差层不填充。
//! - 层 mask 由 0.5mm 网格按体素中心采样降采样到 1mm。
//! - `sdf_at`：三线性插值；越界返回 0（= 边界）。
use crate::geometry::layers::RoiLayers;

const RES: f64 = 1.0;
const PAD: f64 = 5.0;

pub struct SdfGrid {
    ox: f64,
    oy: f64,
    oz: f64,
    nx: usize,
    ny: usize,
    nz: usize,
    sdf: Vec<f64>,
    max_sdf: f64,
    centroid: [f64; 3],
}

impl SdfGrid {
    /// 由 ROI 层构建 SDF 网格（体素中心 = 到最近背景单元的距离，mm）。
    pub fn from_layers(layers: &RoiLayers) -> Self {
        let [minx, maxx, miny, maxy, minz, maxz] = layers.bounds();
        if layers.is_empty() || !minx.is_finite() {
            return Self::default_empty();
        }
        let ox = minx - PAD;
        let oy = miny - PAD;
        let oz = minz - PAD;
        let nx = ((maxx + PAD - ox) / RES).ceil() as usize;
        let ny = ((maxy + PAD - oy) / RES).ceil() as usize;
        let nz = ((maxz + PAD - oz) / RES).ceil() as usize;
        let nx = nx.max(1);
        let ny = ny.max(1);
        let nz = nz.max(1);
        let n = nx * ny * nz;
        let mut mask = vec![false; n];

        // z 匹配容差：轮廓层间距的最大值决定容差。
        let zs = layers.z_positions();
        let mut max_spacing = 0.0_f64;
        for w in zs.windows(2) {
            max_spacing = max_spacing.max((w[1] - w[0]).abs());
        }
        let z_tol = (0.51 * max_spacing).max(1.5 * RES);

        // 层 mask 降采样：体素中心落入的 0.5mm 单元为真者填充。
        let (lox, loy, lres, lw, lh) = layers.grid();
        for k in 0..nz {
            let zc = oz + (k as f64 + 0.5) * RES;
            // 仅在轮廓 z 范围 [minz, maxz] 内填充：首/末层之外不外扩，
            // 避免 SDF 网格在 z 极部超出真实 GTV（NACVT 球 z 向越界的根源）。
            if zc < minz - 1e-9 || zc > maxz + 1e-9 {
                continue;
            }
            let Some(z_layer) = nearest_z(&zs, zc) else {
                continue;
            };
            if (zc - z_layer).abs() > z_tol {
                continue;
            }
            let Some(src) = layers.layer(z_layer) else {
                continue;
            };
            for j in 0..ny {
                let yc = oy + (j as f64 + 0.5) * RES;
                let mj = (((yc - loy) / lres).floor() as isize).clamp(0, lh as isize - 1);
                for i in 0..nx {
                    let xc = ox + (i as f64 + 0.5) * RES;
                    let mi = (((xc - lox) / lres).floor() as isize).clamp(0, lw as isize - 1);
                    if src[(mj as usize) * lw + mi as usize] {
                        mask[k * ny * nx + j * nx + i] = true;
                    }
                }
            }
        }

        let sdf = chamfer_distance_3d(&mask, nx, ny, nz, RES);
        let max_sdf = sdf.iter().cloned().fold(0.0_f64, f64::max);
        // 有效体素质心（SDF 投影方向参考）。
        let mut cx = 0.0;
        let mut cy = 0.0;
        let mut cz = 0.0;
        let mut count = 0u64;
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    if sdf[k * ny * nx + j * nx + i] > 0.0 {
                        cx += ox + (i as f64 + 0.5) * RES;
                        cy += oy + (j as f64 + 0.5) * RES;
                        cz += oz + (k as f64 + 0.5) * RES;
                        count += 1;
                    }
                }
            }
        }
        let centroid = if count > 0 {
            [cx / count as f64, cy / count as f64, cz / count as f64]
        } else {
            [
                (minx + maxx) / 2.0,
                (miny + maxy) / 2.0,
                (minz + maxz) / 2.0,
            ]
        };
        Self {
            ox,
            oy,
            oz,
            nx,
            ny,
            nz,
            sdf,
            max_sdf,
            centroid,
        }
    }

    fn default_empty() -> Self {
        Self {
            ox: 0.0,
            oy: 0.0,
            oz: 0.0,
            nx: 1,
            ny: 1,
            nz: 1,
            sdf: vec![0.0],
            max_sdf: 0.0,
            centroid: [0.0; 3],
        }
    }

    pub fn max_sdf(&self) -> f64 {
        self.max_sdf
    }

    pub fn centroid(&self) -> [f64; 3] {
        self.centroid
    }

    /// 三线性插值 SDF（mm）；超出网格返回 0（边界）。
    pub fn sdf_at(&self, p: [f64; 3]) -> f64 {
        if self.nx < 2 || self.ny < 2 || self.nz < 2 {
            return 0.0;
        }
        let ux = (p[0] - self.ox) / RES - 0.5;
        let uy = (p[1] - self.oy) / RES - 0.5;
        let uz = (p[2] - self.oz) / RES - 0.5;
        if !(0.0..=self.nx.max(1) as f64 - 1.0).contains(&ux)
            || !(0.0..=self.ny.max(1) as f64 - 1.0).contains(&uy)
            || !(0.0..=self.nz.max(1) as f64 - 1.0).contains(&uz)
        {
            return 0.0;
        }
        let i0 = (ux.floor() as usize).min(self.nx - 2);
        let j0 = (uy.floor() as usize).min(self.ny - 2);
        let k0 = (uz.floor() as usize).min(self.nz - 2);
        let tx = ux - i0 as f64;
        let ty = uy - j0 as f64;
        let tz = uz - k0 as f64;
        let g = |k: usize, j: usize, i: usize| self.sdf[k * self.ny * self.nx + j * self.nx + i];
        let c00 = g(k0, j0, i0) * (1.0 - tx) + g(k0, j0, i0 + 1) * tx;
        let c01 = g(k0, j0 + 1, i0) * (1.0 - tx) + g(k0, j0 + 1, i0 + 1) * tx;
        let c10 = g(k0 + 1, j0, i0) * (1.0 - tx) + g(k0 + 1, j0, i0 + 1) * tx;
        let c11 = g(k0 + 1, j0 + 1, i0) * (1.0 - tx) + g(k0 + 1, j0 + 1, i0 + 1) * tx;
        let c0 = c00 * (1.0 - ty) + c01 * ty;
        let c1 = c10 * (1.0 - ty) + c11 * ty;
        c0 * (1.0 - tz) + c1 * tz
    }

    /// 有效体素（sdf > 0）：(世界坐标, sdf)。供 NACVT 采样/Lloyd/最远点搜索。
    pub fn valid_voxels(&self) -> Vec<([f64; 3], f64)> {
        let mut out = Vec::new();
        for k in 0..self.nz {
            for j in 0..self.ny {
                for i in 0..self.nx {
                    let d = self.sdf[k * self.ny * self.nx + j * self.nx + i];
                    if d > 0.0 {
                        out.push((
                            [
                                self.ox + (i as f64 + 0.5) * RES,
                                self.oy + (j as f64 + 0.5) * RES,
                                self.oz + (k as f64 + 0.5) * RES,
                            ],
                            d,
                        ));
                    }
                }
            }
        }
        out
    }
}

fn nearest_z(zs: &[f64], z: f64) -> Option<f64> {
    zs.iter()
        .min_by(|a, b| {
            let da = (**a - z).abs();
            let db = (**b - z).abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .copied()
}

/// 两遍 chamfer 距离变换：背景=0，前景=到最近背景的距离（26 邻域，精确权重 res·{1,√2,√3}）。
fn chamfer_distance_3d(mask: &[bool], nx: usize, ny: usize, nz: usize, res: f64) -> Vec<f64> {
    let n = nx * ny * nz;
    let mut dist = vec![f64::INFINITY; n];
    for i in 0..n {
        if !mask[i] {
            dist[i] = 0.0;
        }
    }
    let w1 = res;
    let w2 = res * 2.0_f64.sqrt();
    let w3 = res * 3.0_f64.sqrt();
    // 26 邻域偏移 (dk, dj, di, weight)。
    let mut offsets: Vec<(isize, isize, isize, f64)> = Vec::with_capacity(26);
    for dk in -1_isize..=1 {
        for dj in -1_isize..=1 {
            for di in -1_isize..=1 {
                if dk == 0 && dj == 0 && di == 0 {
                    continue;
                }
                let steps = (dk.abs() + dj.abs() + di.abs()) as usize;
                let w = match steps {
                    1 => w1,
                    2 => w2,
                    _ => w3,
                };
                offsets.push((dk, dj, di, w));
            }
        }
    }
    let relax = |dist: &mut Vec<f64>, forward: bool| {
        let (k_range, j_range, i_range): (Vec<usize>, Vec<usize>, Vec<usize>) = if forward {
            ((0..nz).collect(), (0..ny).collect(), (0..nx).collect())
        } else {
            (
                (0..nz).rev().collect(),
                (0..ny).rev().collect(),
                (0..nx).rev().collect(),
            )
        };
        for &k in &k_range {
            for &j in &j_range {
                for &i in &i_range {
                    let c = k * ny * nx + j * nx + i;
                    if dist[c] == 0.0 {
                        continue;
                    }
                    let mut best = f64::INFINITY;
                    for (dk, dj, di, w) in &offsets {
                        let kk = k as isize + dk;
                        let jj = j as isize + dj;
                        let ii = i as isize + di;
                        if kk < 0 || jj < 0 || ii < 0 {
                            continue;
                        }
                        if kk >= nz as isize || jj >= ny as isize || ii >= nx as isize {
                            continue;
                        }
                        let ni = (kk as usize) * ny * nx + (jj as usize) * nx + ii as usize;
                        let v = dist[ni] + w;
                        if v < best {
                            best = v;
                        }
                    }
                    if best < dist[c] {
                        dist[c] = best;
                    }
                }
            }
        }
    };
    relax(&mut dist, true);
    relax(&mut dist, false);
    // 全背景网格（无前景）时 INF→0；正常网格前景距离有限（pad 保证背景存在）。
    for d in dist.iter_mut() {
        if d.is_infinite() {
            *d = 0.0;
        }
    }
    dist
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_layers() -> RoiLayers {
        let mut contours = Vec::new();
        for z in 0..=20 {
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
    fn center_sdf_near_half_min_dim() {
        let layers = box_layers();
        let grid = SdfGrid::from_layers(&layers);
        // 40×40×20 盒：中心 (20,20,10) 理论最小距离 = 10mm（z 半厚）；
        // z 填充钳制在 [0,20] 内，背景最近于 z=−0.5/20.5 → 实测 ≈10。
        let d = grid.sdf_at([20.0, 20.0, 10.0]);
        assert!(d >= 9.0 && d <= 13.0, "center sdf {d}");
    }

    #[test]
    fn outside_is_zero() {
        let layers = box_layers();
        let grid = SdfGrid::from_layers(&layers);
        assert_eq!(grid.sdf_at([100.0, 100.0, 100.0]), 0.0);
        assert_eq!(grid.sdf_at([-50.0, 20.0, 10.0]), 0.0);
    }

    #[test]
    fn max_sdf_positive_and_monotone() {
        let layers = box_layers();
        let grid = SdfGrid::from_layers(&layers);
        assert!(grid.max_sdf() > 5.0);
        // 越靠近中心 sdf 越大。
        assert!(grid.sdf_at([20.0, 20.0, 10.0]) > grid.sdf_at([5.0, 20.0, 10.0]));
    }

    #[test]
    fn pad_beyond_tolerance_not_filled() {
        // 两层间距 8mm → z_tol = 0.51·8 = 4.08mm；网格 pad 5mm，外缘体素中心距最近层 4.5mm 超差 → 不填充。
        let contours = vec![
            vec![
                [0.0, 0.0, 0.0],
                [20.0, 0.0, 0.0],
                [20.0, 20.0, 0.0],
                [0.0, 20.0, 0.0],
            ],
            vec![
                [0.0, 0.0, 8.0],
                [20.0, 0.0, 8.0],
                [20.0, 20.0, 8.0],
                [0.0, 20.0, 8.0],
            ],
        ];
        let layers = RoiLayers::from_contours(&contours);
        let grid = SdfGrid::from_layers(&layers);
        // z 填充钳制在轮廓范围 [0,8]：z=−4.5 / z=−3.5 / z=11.5 均在范围外 → 不填充。
        assert_eq!(grid.sdf_at([10.0, 10.0, -4.5]), 0.0);
        assert_eq!(grid.sdf_at([10.0, 10.0, -3.5]), 0.0);
        assert_eq!(grid.sdf_at([10.0, 10.0, 11.5]), 0.0);
        // 中间 z=4（在 [0,8] 内，距两层各 4 ≤ 4.08）填充（断层间隙连续）。
        assert!(grid.sdf_at([10.0, 10.0, 4.0]) > 0.0);
    }
}
