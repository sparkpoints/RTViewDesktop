use crate::{DvhCurve, DvhSample, Rgb, RoiId};

/// None 与原 C# 表格的空白单元格对应；剂量单位 Gy，体积单位 cm³。
#[derive(Clone, Debug, PartialEq)]
pub struct DvhStats {
    pub id: RoiId,
    pub name: String,
    pub color: Rgb,
    pub volume: Option<f64>,
    pub min: Option<f64>,
    pub mean: Option<f64>,
    pub max: Option<f64>,
    pub d98: Option<f64>,
    pub d50: Option<f64>,
    pub d2: Option<f64>,
}

/// 复用 Avalonia 的分箱统计语义，而非重新定义为原始体素统计。
pub fn statistics(curve: &DvhCurve) -> DvhStats {
    let mut stats = DvhStats {
        id: curve.id.clone(),
        name: curve.name.clone(),
        color: curve.color,
        volume: None,
        min: None,
        mean: None,
        max: None,
        d98: None,
        d50: None,
        d2: None,
    };
    let mut p = curve.points.clone();
    p.sort_by(|a, b| a.dose.total_cmp(&b.dose));
    let Some(first) = p.first() else {
        return stats;
    };
    let v0 = first.volume as f64;
    stats.volume = Some(v0);
    if v0 <= 0.0 || p.len() < 2 {
        return stats;
    }
    let mean_sum: f64 = p
        .windows(2)
        .map(|w| {
            (w[0].volume as f64 - w[1].volume as f64) * (w[0].dose as f64 + w[1].dose as f64) / 2.0
        })
        .sum();
    stats.mean = Some((mean_sum / v0).max(0.0));
    stats.min = Some(
        p.iter()
            .find(|q| (q.volume as f64) < v0 * 0.999999)
            .map_or(first.dose as f64, |q| q.dose as f64),
    );
    let mut max_dose = p.last().unwrap().dose as f64;
    if let Some(i) = p.iter().rposition(|q| q.volume > 1e-9) {
        let step = if i > 0 {
            p[i].dose as f64 - p[i - 1].dose as f64
        } else {
            0.0
        };
        max_dose = p[i].dose as f64 + step;
    }
    stats.max = Some(max_dose);
    stats.d98 = dose_at_volume_sorted(&p, v0 * 0.98);
    stats.d50 = dose_at_volume_sorted(&p, v0 * 0.50);
    stats.d2 = dose_at_volume_sorted(&p, v0 * 0.02);
    stats
}

/// 累积曲线上体积等于 target(cm³) 的线性插值剂量。允许传入旧 RPC 的降序点。
pub fn dose_at_volume(points: &[DvhSample], target: f64) -> Option<f64> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.dose.total_cmp(&b.dose));
    dose_at_volume_sorted(&p, target)
}

fn dose_at_volume_sorted(p: &[DvhSample], target: f64) -> Option<f64> {
    for (i, q) in p.iter().enumerate() {
        if q.volume as f64 <= target {
            if i == 0 {
                return Some(q.dose as f64);
            }
            let (d0, va) = (p[i - 1].dose as f64, p[i - 1].volume as f64);
            let (d1, vb) = (q.dose as f64, q.volume as f64);
            if (vb - va).abs() < 1e-12 {
                return Some(d1);
            }
            return Some(d0 + (target - va) / (vb - va) * (d1 - d0));
        }
    }
    p.last().map(|q| q.dose as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn curve(points: &[(f32, f32)]) -> DvhCurve {
        DvhCurve {
            id: RoiId {
                struct_uid: "s".into(),
                number: 1,
            },
            name: "ROI".into(),
            color: [1, 2, 3],
            points: points
                .iter()
                .map(|&(dose, volume)| DvhSample { dose, volume })
                .collect(),
            ..Default::default()
        }
    }
    #[test]
    fn avalonia_bin_statistics_and_interpolation() {
        let s = statistics(&curve(&[
            (30.0, 0.0),
            (20.0, 2.0),
            (10.0, 10.0),
            (0.0, 10.0),
        ]));
        assert_eq!(s.volume, Some(10.0));
        assert_eq!(s.min, Some(20.0));
        assert_eq!(s.mean, Some(17.0));
        assert_eq!(s.max, Some(30.0));
        assert!((s.d98.unwrap() - 10.25).abs() < 1e-8);
        assert!((s.d50.unwrap() - 16.25).abs() < 1e-8);
        assert!((s.d2.unwrap() - 29.0).abs() < 1e-8);
    }
    #[test]
    fn empty_zero_and_single_sample_keep_blank_cells() {
        assert_eq!(statistics(&curve(&[])).volume, None);
        let zero = statistics(&curve(&[(0.0, 0.0), (1.0, 0.0)]));
        assert_eq!(zero.volume, Some(0.0));
        assert_eq!(zero.mean, None);
        let one = statistics(&curve(&[(0.0, 2.0)]));
        assert_eq!(one.volume, Some(2.0));
        assert_eq!(one.d98, None);
        assert_eq!(dose_at_volume(&[], 1.0), None);
        assert_eq!(
            dose_at_volume(
                &[DvhSample {
                    dose: 1.0,
                    volume: 1.0
                }],
                2.0
            ),
            Some(1.0)
        );
    }
}
