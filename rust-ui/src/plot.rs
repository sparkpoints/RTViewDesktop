//! DVH 显示坐标与跟踪数学；不改写累计样本，不计算医学统计或生成 ROI。
//! 所有矩形都是 `[left, top, width, height]`，Y 屏幕轴向下。

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlotSettings {
    pub differential: bool,
    pub relative_dose: bool,
    pub relative_volume: bool,
}

/// 对照 C# UpdateDVHPlot：按 dose 排序、负数截零，差分为相邻累计量之差，
/// 最后一个 bin 减零，**不除 dose 步长**。百分比体积的分母始终为原累计最大量。
/// 相对剂量按调用方提供的 dose grid 最大剂量换算，而非各 ROI 自己的最大剂量。
/// max_dose 非正/非有限时保留 Gy 坐标（对应旧界面的无分母回退）。
/// 非有限样本无法绘制，整对跳过；其余样本不合并、不插值、不平滑。
pub fn plot_points(samples: &[(f64, f64)], max_dose: f64, settings: PlotSettings) -> Vec<[f64; 2]> {
    let mut sorted: Vec<_> = samples
        .iter()
        .copied()
        .filter(|(dose, volume)| dose.is_finite() && volume.is_finite())
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total_volume = sorted.iter().map(|p| p.1.max(0.0)).fold(0.0, f64::max);
    sorted
        .iter()
        .enumerate()
        .map(|(i, &(dose, volume))| {
            let mut x = dose.max(0.0);
            let mut y = volume.max(0.0);
            if settings.differential {
                let next = sorted.get(i + 1).map_or(0.0, |p| p.1.max(0.0));
                y = (y - next).max(0.0);
            }
            if settings.relative_dose && max_dose.is_finite() && max_dose > 0.0 {
                x = x / max_dose * 100.0;
            }
            if settings.relative_volume && total_volume > 0.0 {
                y = y / total_volume * 100.0;
            }
            [x, y]
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotBounds {
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
}

impl PlotBounds {
    /// 旧界面的非负轴、累计模式 5% / 差分 Y 10% 留白。
    /// 相对剂量至少 105%，但不会裁掉超出 dose grid 基准的异常样本。
    /// max_dose 应与 plot_points 使用同一 dose grid 基准。
    pub fn from_series(series: &[Vec<[f64; 2]>], max_dose: f64, settings: PlotSettings) -> Self {
        let (mut max_x, mut max_y) = (0.0_f64, 0.0_f64);
        for p in series.iter().flatten() {
            if p[0].is_finite() && p[1].is_finite() {
                max_x = max_x.max(p[0]);
                max_y = max_y.max(p[1]);
            }
        }
        let x_max = if settings.relative_dose {
            105.0_f64.max(max_x * 1.05)
        } else {
            let base = if max_dose.is_finite() {
                max_dose.max(0.0)
            } else {
                0.0
            };
            1.0_f64.max(max_x.max(base) * 1.05)
        };
        let y_max = if settings.differential {
            let floor: f64 = if settings.relative_volume { 5.0 } else { 1.0 };
            floor.max(max_y * 1.1)
        } else if settings.relative_volume {
            105.0_f64.max(max_y * 1.05)
        } else {
            1.0_f64.max(max_y * 1.05)
        };
        Self {
            x_min: 0.0,
            x_max,
            y_min: 0.0,
            y_max,
        }
    }

    pub fn to_screen(&self, point: [f64; 2], rect: [f32; 4]) -> [f32; 2] {
        let span_x = (self.x_max - self.x_min).max(1e-9);
        let span_y = (self.y_max - self.y_min).max(1e-9);
        [
            rect[0] + ((point[0] - self.x_min) / span_x) as f32 * rect[2],
            rect[1] + ((self.y_max - point[1]) / span_y) as f32 * rect[3],
        ]
    }

    /// 返回数据坐标；拒绝数据区以外和零面积/非有限矩形。
    pub fn from_screen(&self, point: [f32; 2], rect: [f32; 4]) -> Option<[f64; 2]> {
        if !valid_rect(rect)
            || !point.iter().all(|v| v.is_finite())
            || point[0] < rect[0]
            || point[0] > rect[0] + rect[2]
            || point[1] < rect[1]
            || point[1] > rect[1] + rect[3]
        {
            return None;
        }
        Some([
            self.x_min + ((point[0] - rect[0]) / rect[2]) as f64 * (self.x_max - self.x_min),
            self.y_max - ((point[1] - rect[1]) / rect[3]) as f64 * (self.y_max - self.y_min),
        ])
    }
}

fn valid_rect(rect: [f32; 4]) -> bool {
    rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearestPoint {
    pub series_index: usize,
    pub point_index: usize,
    pub point: [f64; 2],
    pub screen: [f32; 2],
    pub distance_squared: f32,
}

/// 对照 OnDvhTrackerMoved：每条已排序曲线二分 X，只评估左右相邻两个点；
/// 然后按屏幕二维欧氏距离跨曲线选 ROI，而不是只按 X 或全曲线扫描。
/// 输入应是 plot_points 的结果。不改样本/索引，平局保留先出现的曲线与候选。
/// 与旧 tracker 一样，仅 X 超出绘图区才隐藏（Y 允许略出界）。
pub fn nearest_point(
    series: &[Vec<[f64; 2]>],
    bounds: PlotBounds,
    rect: [f32; 4],
    mouse: [f32; 2],
) -> Option<NearestPoint> {
    if !valid_rect(rect)
        || !mouse.iter().all(|v| v.is_finite())
        || mouse[0] < rect[0]
        || mouse[0] > rect[0] + rect[2]
    {
        return None;
    }
    let data_x =
        bounds.x_min + ((mouse[0] - rect[0]) / rect[2]) as f64 * (bounds.x_max - bounds.x_min);
    let mut best: Option<NearestPoint> = None;
    for (series_index, points) in series.iter().enumerate() {
        if points.is_empty() {
            continue;
        }
        let lo = points
            .partition_point(|p| p[0] < data_x)
            .min(points.len() - 1);
        for point_index in [lo.saturating_sub(1), lo] {
            let point = points[point_index];
            if !point.iter().all(|v| v.is_finite()) {
                continue;
            }
            let screen = bounds.to_screen(point, rect);
            let distance_squared = (screen[0] - mouse[0]).powi(2) + (screen[1] - mouse[1]).powi(2);
            if distance_squared.is_finite()
                && best
                    .as_ref()
                    .is_none_or(|p| distance_squared < p.distance_squared)
            {
                best = Some(NearestPoint {
                    series_index,
                    point_index,
                    point,
                    screen,
                    distance_squared,
                });
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_single_and_non_finite_samples() {
        assert!(plot_points(&[], 0.0, PlotSettings::default()).is_empty());
        assert_eq!(
            plot_points(&[(3.0, 4.0)], 10.0, PlotSettings::default()),
            vec![[3.0, 4.0]]
        );
        assert_eq!(
            plot_points(
                &[(f64::NAN, 1.0), (1.0, f64::INFINITY), (-2.0, -3.0)],
                0.0,
                PlotSettings::default()
            ),
            vec![[0.0, 0.0]]
        );
        let s = PlotSettings {
            differential: true,
            ..PlotSettings::default()
        };
        assert_eq!(plot_points(&[(3.0, 4.0)], 10.0, s), vec![[3.0, 4.0]]);
    }

    #[test]
    fn relative_units_and_zero_denominators() {
        let s = PlotSettings {
            relative_dose: true,
            relative_volume: true,
            differential: false,
        };
        assert_eq!(
            plot_points(&[(5.0, 2.0), (0.0, 4.0)], 10.0, s),
            vec![[0.0, 100.0], [50.0, 50.0]]
        );
        assert_eq!(
            plot_points(&[(0.0, 0.0), (2.0, 0.0)], 0.0, s),
            vec![[0.0, 0.0], [2.0, 0.0]]
        );
        assert_eq!(plot_points(&[(2.0, 0.0)], f64::NAN, s), vec![[2.0, 0.0]]);
    }

    #[test]
    fn differential_conserves_volume_without_dividing_bin_width() {
        // 故意使用不等宽 bin，证明是 bin 体积而非密度。
        let samples = [(7.0, 1.0), (0.0, 10.0), (2.0, 6.0)];
        let s = PlotSettings {
            differential: true,
            ..PlotSettings::default()
        };
        let points = plot_points(&samples, 10.0, s);
        assert_eq!(points, vec![[0.0, 4.0], [2.0, 5.0], [7.0, 1.0]]);
        assert_eq!(points.iter().map(|p| p[1]).sum::<f64>(), 10.0);
        let percent = plot_points(
            &samples,
            10.0,
            PlotSettings {
                relative_volume: true,
                ..s
            },
        );
        assert_eq!(percent.iter().map(|p| p[1]).sum::<f64>(), 100.0);
        assert_eq!(samples[0], (7.0, 1.0));
    }

    #[test]
    fn difference_is_clamped_not_repaired_or_merged() {
        let s = PlotSettings {
            differential: true,
            ..PlotSettings::default()
        };
        assert_eq!(
            plot_points(&[(0.0, 3.0), (0.0, 5.0), (1.0, 2.0)], 1.0, s),
            vec![[0.0, 0.0], [0.0, 3.0], [1.0, 2.0]]
        );
    }

    #[test]
    fn bounds_modes_and_screen_round_trip() {
        let empty = PlotBounds::from_series(&[], 0.0, PlotSettings::default());
        assert_eq!(
            empty,
            PlotBounds {
                x_min: 0.0,
                x_max: 1.0,
                y_min: 0.0,
                y_max: 1.0
            }
        );
        let series = vec![vec![[0.0, 100.0], [50.0, 20.0]]];
        let b = PlotBounds::from_series(&series, 60.0, PlotSettings::default());
        assert_eq!(b.x_max, 63.0);
        assert_eq!(b.y_max, 105.0);
        let rect = [10.0, 20.0, 300.0, 200.0];
        let point = [21.0, 70.0];
        let restored = b.from_screen(b.to_screen(point, rect), rect).unwrap();
        assert!((restored[0] - point[0]).abs() < 1e-5);
        assert!((restored[1] - point[1]).abs() < 1e-5);
        assert!(b.from_screen([0.0, 20.0], rect).is_none());
        assert!(
            b.from_screen([10.0, 20.0], [10.0, 20.0, 0.0, 1.0])
                .is_none()
        );
        let relative = PlotBounds::from_series(
            &[],
            0.0,
            PlotSettings {
                relative_dose: true,
                relative_volume: true,
                differential: false,
            },
        );
        assert_eq!((relative.x_max, relative.y_max), (105.0, 105.0));
        let diff = PlotBounds::from_series(
            &[],
            0.0,
            PlotSettings {
                differential: true,
                relative_volume: true,
                relative_dose: false,
            },
        );
        assert_eq!(diff.y_max, 5.0);
    }

    #[test]
    fn nearest_uses_screen_y_to_choose_roi_and_preserves_indices() {
        let series = vec![
            vec![[0.0, 9.0], [5.0, 8.0], [10.0, 0.0]],
            vec![[0.0, 5.0], [5.0, 4.0], [10.0, 0.0]],
        ];
        let bounds = PlotBounds {
            x_min: 0.0,
            x_max: 10.0,
            y_min: 0.0,
            y_max: 10.0,
        };
        let rect = [10.0, 20.0, 100.0, 100.0];
        let hit = nearest_point(&series, bounds, rect, [59.0, 81.0]).unwrap();
        assert_eq!((hit.series_index, hit.point_index), (1, 1));
        assert_eq!(hit.point, [5.0, 4.0]);
        assert_eq!(hit.distance_squared, 2.0);
        assert!(nearest_point(&series, bounds, rect, [9.0, 20.0]).is_none());
        assert!(nearest_point(&[], bounds, rect, [50.0, 50.0]).is_none());
        let singleton = vec![vec![[5.0, 4.0]]];
        assert_eq!(
            nearest_point(&singleton, bounds, rect, [60.0, 80.0])
                .unwrap()
                .point_index,
            0
        );
    }
}
