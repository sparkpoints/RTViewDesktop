//! SFRTO（"Auto"，§4.6）：R/D 双层网格搜索 + 蒙特卡洛位姿搜索，收敛后以 HCP + 最优位姿生成。
//!
//! 关键观察：球数 N 只取决于 D 与位姿（侵蚀固定 5mm，R 不参与点计数），
//! 因此位姿搜索按 D 缓存一次，R 在体积比约束下取最大可行值（避免 11×11×51 次全网格遍历）。
//!
//! 约束（§4.6）：ratio = N·(4/3)πR³/V ≤ 5%（窄 ROI 或 V<50cc 时 ≤8%）；D > 2R（球不重叠）；
//! 评分 = 球数 N（N 相同时取大 R）。
use crate::geometry::layers::RoiLayers;
use crate::lattice::{generate_points, LatticePattern};
use crate::Sphere;
use rand::{rngs::StdRng, Rng, SeedableRng};
use rayon::prelude::*;
use rtview_core::CoreError;
use std::sync::atomic::AtomicBool;

/// SFRTO 优化结果：最优 (R, D, 位姿) 与生成的球集（每球 r 已置为最优 R）。
#[derive(Clone, Debug)]
pub struct SfrtoResult {
    pub spheres: Vec<Sphere>,
    pub radius: f64,
    pub spacing: f64,
    pub offset: [f64; 3],
    pub rotation_deg: [f64; 3],
    pub n: usize,
}

/// 统一入口：自动搜索 R/D/offset/rotation 并生成球集。
pub fn optimize(
    layers: &RoiLayers,
    seed: u64,
    cancel: &AtomicBool,
) -> Result<SfrtoResult, CoreError> {
    crate::check_cancel(cancel)?;
    if layers.is_empty() {
        return Err(CoreError::InvalidArgument("SFRTO 目标 ROI 为空".into()));
    }
    let v = layers.volume();
    if v <= 0.0 {
        return Err(CoreError::InvalidArgument("SFRTO 目标 ROI 体积为 0".into()));
    }

    // 几何分析：三向尺寸 / 窄 ROI / 体积比上限（§4.6 步骤 1）。
    let b = layers.bounds();
    let min_dim = (b[1] - b[0]).min(b[3] - b[2]).min(b[5] - b[4]);
    let is_narrow = min_dim < 20.0;
    let ratio_limit = if is_narrow || v / 1000.0 < 50.0 {
        0.08
    } else {
        0.05
    };

    // 侵蚀 5mm（§4.6 步骤 2）；空则失败。
    let eroded = layers.erode(5.0);
    if eroded.is_empty() {
        return Err(CoreError::InvalidArgument(
            "SFRTO：ROI 经 5mm 侵蚀后为空（ROI 过窄）".into(),
        ));
    }

    // D ∈ {20,22,…,40}（§4.6 步骤 3）：每个 D 位姿搜索（N 与 R 无关，缓存一次），
    // 再在体积比约束 + D>2R 下取最大可行 R。rayon 按 D 并行。
    let ds: Vec<f64> = (20..=40).step_by(2).map(|d| d as f64).collect();
    let candidates: Vec<Option<(f64, usize, [f64; 3], [f64; 3], f64)>> = ds
        .par_iter()
        .map(|&d| {
            crate::check_cancel(cancel)?;
            let (best_n, best_off, best_rot) = search_poses(&eroded, d, seed, cancel)?;
            if best_n == 0 {
                return Ok(None);
            }
            // D > 2R（球不重叠）：R ≤ (D−1)/2；另 R ∈ [5,15]，从大到小取首个可行。
            let r_cap = (((d - 1.0) / 2.0).floor()).min(15.0);
            let mut r = r_cap;
            while r >= 5.0 {
                let sphere_vol = best_n as f64 * (4.0 / 3.0) * std::f64::consts::PI * r.powi(3);
                if sphere_vol / v <= ratio_limit {
                    return Ok(Some((d, best_n, best_off, best_rot, r)));
                }
                r -= 1.0;
            }
            Ok(None)
        })
        .collect::<Result<Vec<_>, CoreError>>()?;

    // 评分（§4.6 步骤 5）：球数 N 最大；N 相同取大 R。
    let best = candidates.into_iter().flatten().max_by(|a, b| {
        a.1.cmp(&b.1)
            .then(a.4.partial_cmp(&b.4).unwrap_or(std::cmp::Ordering::Equal))
    });
    let Some((spacing, n, offset, rotation_deg, radius)) = best else {
        return Err(CoreError::InvalidArgument(
            "SFRTO：未找到可行 R/D 组合（体积比约束过严或 ROI 过小）".into(),
        ));
    };

    // 最终生成（§4.6 步骤 6）：HCP + 最优位姿；每球 r 置为最优 R。
    let mut spheres = generate_points(
        &eroded,
        LatticePattern::Hcp,
        spacing,
        offset,
        rotation_deg,
        cancel,
    )?;
    for s in &mut spheres {
        s.r = radius;
    }
    Ok(SfrtoResult {
        spheres,
        radius,
        spacing,
        offset,
        rotation_deg,
        n,
    })
}

/// 位姿搜索（§4.6 步骤 4）：基准 HCP（无位姿）+ 50 次随机位姿
/// （offset ~ U(−D/2, D/2)³，rotation ~ U(−45°, 45°)³），取球数最大者；并列保留先发现者。
fn search_poses(
    eroded: &RoiLayers,
    d: f64,
    seed: u64,
    cancel: &AtomicBool,
) -> Result<(usize, [f64; 3], [f64; 3]), CoreError> {
    let count = |off: [f64; 3], rot: [f64; 3]| -> Result<usize, CoreError> {
        Ok(generate_points(eroded, LatticePattern::Hcp, d, off, rot, cancel)?.len())
    };
    let mut best_n = count([0.0; 3], [0.0; 3])?;
    let mut best_off = [0.0; 3];
    let mut best_rot = [0.0; 3];
    // 每个 D 独立 RNG 流（seed ^ D），保证跨 D 并行时结果确定。
    let mut rng = StdRng::seed_from_u64(seed ^ (d as u64));
    for _ in 0..50 {
        crate::check_cancel(cancel)?;
        let mut off = [0.0; 3];
        let mut rot = [0.0; 3];
        for i in 0..3 {
            off[i] = rng.gen_range(-d / 2.0..d / 2.0);
            rot[i] = rng.gen_range(-45.0..45.0);
        }
        let n = count(off, rot)?;
        if n > best_n {
            best_n = n;
            best_off = off;
            best_rot = rot;
        }
    }
    Ok((best_n, best_off, best_rot))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 80×80×60mm 近似椭球 ROI（约 200cc）：有足够空间让 SFRTO 找到可行 (R, D)。
    fn ellipsoid_layers() -> RoiLayers {
        let mut contours = Vec::new();
        for zi in 0..=15 {
            let z = zi as f64 * 4.0;
            let t = (zi as f64 / 15.0 - 0.5) * 2.0;
            let rx = 40.0 * (1.0 - t * t).max(0.05).sqrt();
            let pts: Vec<[f64; 3]> = (0..24)
                .map(|i| {
                    let a = i as f64 / 24.0 * 2.0 * std::f64::consts::PI;
                    [40.0 + rx * a.cos(), 40.0 + rx * a.sin(), z]
                })
                .collect();
            contours.push(pts);
        }
        RoiLayers::from_contours(&contours)
    }

    #[test]
    fn deterministic_with_same_seed() {
        let layers = ellipsoid_layers();
        let cancel = AtomicBool::new(false);
        let a = optimize(&layers, 42, &cancel).unwrap();
        let b = optimize(&layers, 42, &cancel).unwrap();
        assert_eq!(a.n, b.n);
        assert_eq!(a.radius, b.radius);
        assert_eq!(a.spacing, b.spacing);
        assert_eq!(a.offset, b.offset);
        assert_eq!(a.rotation_deg, b.rotation_deg);
        for (x, y) in a.spheres.iter().zip(&b.spheres) {
            assert!((x.x - y.x).abs() < 1e-9 && (x.r - y.r).abs() < 1e-9);
        }
    }

    #[test]
    fn spheres_inside_eroded_and_constraints_hold() {
        let layers = ellipsoid_layers();
        let cancel = AtomicBool::new(false);
        let out = optimize(&layers, 42, &cancel).unwrap();
        assert!(!out.spheres.is_empty());
        assert_eq!(out.spheres.len(), out.n);

        let eroded = layers.erode(5.0);
        let v = layers.volume();
        for s in &out.spheres {
            assert!(
                eroded.contains_point([s.x, s.y, s.z]),
                "sphere outside eroded ROI: {:?}",
                [s.x, s.y, s.z]
            );
            assert!((s.r - out.radius).abs() < 1e-9, "sphere r != best R");
        }
        // 体积比约束（§4.6 步骤 5）。
        let sphere_vol: f64 = out
            .spheres
            .iter()
            .map(|s| (4.0 / 3.0) * std::f64::consts::PI * s.r.powi(3))
            .sum();
        let b = layers.bounds();
        let min_dim = (b[1] - b[0]).min(b[3] - b[2]).min(b[5] - b[4]);
        let limit = if min_dim < 20.0 || v / 1000.0 < 50.0 {
            0.08
        } else {
            0.05
        };
        assert!(
            sphere_vol / v <= limit + 1e-9,
            "ratio {} > {}",
            sphere_vol / v,
            limit
        );
        // D/R 范围与 D > 2R。
        assert!((20.0..=40.0).contains(&out.spacing));
        assert!((5.0..=15.0).contains(&out.radius));
        assert!(out.spacing > 2.0 * out.radius);
    }

    #[test]
    fn tiny_roi_erodes_to_empty_and_errors() {
        // 4×3×3mm 演示级 ROI：5mm 侵蚀后为空 → Err（不应 panic）。
        let contours = vec![
            vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 3.0, 0.0],
                [0.0, 3.0, 0.0],
            ],
            vec![
                [0.0, 0.0, 3.0],
                [4.0, 0.0, 3.0],
                [4.0, 3.0, 3.0],
                [0.0, 3.0, 3.0],
            ],
        ];
        let layers = RoiLayers::from_contours(&contours);
        let cancel = AtomicBool::new(false);
        assert!(optimize(&layers, 42, &cancel).is_err());
    }
}
