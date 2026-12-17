//! CVT3D（§4.5，复现 MAAS SphereLattice 的 CVT 选项）：密度云 K-Means 近似 3D 质心 Voronoi。
//!
//! 流程：种子数 → bbox 拒绝采样 → 密度云（100×种子）→ K-Means（20 轮 Lloyd）→
//! 贪心去重（shuffle + ROI 内 + ≥0.9D）。随机源固定 seed（双独立流：采样 / shuffle）。
//!
//! 与 Lattice 族不同：不做 5mm 侵蚀（§4.5 未定义侵蚀；`is_inside` 直接判 ROI），
//! 球溢出由栅格化 clip 处理。
use crate::geometry::layers::RoiLayers;
use crate::Sphere;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use rayon::prelude::*;
use std::sync::atomic::AtomicBool;

const MAX_SEEDS: usize = 200;
const DENSITY_FACTOR: usize = 100;
const KMEANS_ITERS: usize = 20;

/// 在 ROI 内生成 CVT3D 球心（r=0，半径由调用方设定）。
pub fn generate_cvt(
    layers: &RoiLayers,
    spacing: f64,
    seed: u64,
    cancel: &AtomicBool,
) -> Result<Vec<Sphere>, rtview_core::CoreError> {
    crate::check_cancel(cancel)?;
    if layers.is_empty() || spacing <= 0.0 {
        return Ok(Vec::new());
    }
    let b = layers.bounds();
    let v_bbox = (b[1] - b[0]) * (b[3] - b[2]) * (b[5] - b[4]);
    let n_seeds = ((0.5 * v_bbox / spacing.powi(3)).round() as usize).clamp(1, MAX_SEEDS);

    // 1) 拒绝采样种子（上限 100× 尝试）。
    let mut rng = StdRng::seed_from_u64(seed);
    let seeds = sample_inside(layers, &b, n_seeds, &mut rng, cancel)?;
    if seeds.is_empty() {
        return Ok(Vec::new());
    }
    // 2) 密度云：100×n_seeds 个有效点。
    let density = sample_inside(layers, &b, n_seeds * DENSITY_FACTOR, &mut rng, cancel)?;
    if density.len() < seeds.len() {
        return Ok(seeds.into_iter().map(to_sphere).collect());
    }
    // 3) K-Means（minit='points'：种子为初值；空簇随机重投密度点）。
    let mut centroids = seeds;
    for _ in 0..KMEANS_ITERS {
        crate::check_cancel(cancel)?;
        // 分配：并行最近质心标签。
        let labels: Vec<usize> = density
            .par_iter()
            .map(|p| {
                let mut best = f64::INFINITY;
                let mut bi = 0_usize;
                for (ci, c) in centroids.iter().enumerate() {
                    let d = dist2(c, p);
                    if d < best {
                        best = d;
                        bi = ci;
                    }
                }
                bi
            })
            .collect();
        // 聚合：串行 O(N) 求质心均值。
        let mut sums = vec![[0.0_f64; 3]; centroids.len()];
        let mut counts = vec![0_u64; centroids.len()];
        for (li, p) in labels.iter().zip(density.iter()) {
            sums[*li][0] += p[0];
            sums[*li][1] += p[1];
            sums[*li][2] += p[2];
            counts[*li] += 1;
        }
        for ci in 0..centroids.len() {
            if counts[ci] > 0 {
                let n = counts[ci] as f64;
                centroids[ci] = [sums[ci][0] / n, sums[ci][1] / n, sums[ci][2] / n];
            } else {
                centroids[ci] = density[rng.gen_range(0..density.len())];
            }
        }
    }
    // 4) 贪心去重：shuffle（独立随机流）→ ROI 内且与已保留点距离 ≥ 0.9D。
    let mut rng_shuffle = StdRng::seed_from_u64(seed);
    centroids.shuffle(&mut rng_shuffle);
    let min_d = 0.9 * spacing;
    let mut kept: Vec<[f64; 3]> = Vec::new();
    for c in &centroids {
        if !layers.contains_point(*c) {
            continue;
        }
        if kept.iter().any(|k| dist2(k, c) < min_d * min_d) {
            continue;
        }
        kept.push(*c);
    }
    crate::check_cancel(cancel)?;
    Ok(kept.into_iter().map(to_sphere).collect())
}

fn to_sphere(p: [f64; 3]) -> Sphere {
    Sphere {
        x: p[0],
        y: p[1],
        z: p[2],
        r: 0.0,
    }
}

/// bbox 内拒绝采样 n 个 ROI 内点（上限 100×n 次尝试）。
fn sample_inside(
    layers: &RoiLayers,
    b: &[f64; 6],
    n: usize,
    rng: &mut StdRng,
    cancel: &AtomicBool,
) -> Result<Vec<[f64; 3]>, rtview_core::CoreError> {
    let mut out = Vec::with_capacity(n);
    let max_attempts = n.saturating_mul(100).max(1000);
    let mut attempts = 0;
    while out.len() < n && attempts < max_attempts {
        crate::check_cancel(cancel)?;
        attempts += 1;
        let p = [
            rng.gen_range(b[0]..=b[1]),
            rng.gen_range(b[2]..=b[3]),
            rng.gen_range(b[4]..=b[5]),
        ];
        if layers.contains_point(p) {
            out.push(p);
        }
    }
    Ok(out)
}

fn dist2(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_layers() -> RoiLayers {
        let mut contours = Vec::new();
        for z in 0..=30 {
            contours.push(vec![
                [0.0, 0.0, z as f64],
                [60.0, 0.0, z as f64],
                [60.0, 60.0, z as f64],
                [0.0, 60.0, z as f64],
            ]);
        }
        RoiLayers::from_contours(&contours)
    }

    #[test]
    fn deterministic_with_same_seed() {
        let layers = box_layers();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let a = generate_cvt(&layers, 15.0, 42, &cancel).unwrap();
        let b = generate_cvt(&layers, 15.0, 42, &cancel).unwrap();
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert!(
                (x.x - y.x).abs() < 1e-9 && (x.y - y.y).abs() < 1e-9 && (x.z - y.z).abs() < 1e-9
            );
        }
    }

    #[test]
    fn points_inside_roi_and_spaced() {
        let layers = box_layers();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let pts = generate_cvt(&layers, 15.0, 42, &cancel).unwrap();
        assert!(!pts.is_empty());
        assert!(pts.len() <= MAX_SEEDS);
        let b = layers.bounds();
        for p in &pts {
            // 球心在 ROI bounds 内且落在 ROI（K-Means 质心可能漂移，去重门已校验）。
            assert!(p.x >= b[0] - 1.0 && p.x <= b[1] + 1.0);
            assert!(layers.contains_point([p.x, p.y, p.z]));
        }
        // 贪心去重保证最小间距 ≥ 0.9D（浮点容差）。
        let min_d = 0.9 * 15.0;
        for i in 0..pts.len() {
            for j in (i + 1)..pts.len() {
                let d = ((pts[i].x - pts[j].x).powi(2)
                    + (pts[i].y - pts[j].y).powi(2)
                    + (pts[i].z - pts[j].z).powi(2))
                .sqrt();
                assert!(d >= min_d - 1e-6, "min spacing {d}");
            }
        }
    }

    #[test]
    fn seed_count_scales_with_spacing() {
        let layers = box_layers();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        // 60×60×30=108000mm³；D=15 → 0.5·108000/3375 ≈ 16；D=30 → ≈ 2。
        let dense = generate_cvt(&layers, 15.0, 42, &cancel).unwrap();
        let sparse = generate_cvt(&layers, 30.0, 42, &cancel).unwrap();
        assert!(
            dense.len() > sparse.len(),
            "{} vs {}",
            dense.len(),
            sparse.len()
        );
    }
}
