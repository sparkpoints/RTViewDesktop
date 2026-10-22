//! 等剂量级别的显示单位与显隐状态；内部始终保存百分比。

pub const DEFAULT_PERCENTAGES: [f32; 7] = [100., 95., 90., 80., 70., 50., 30.];

#[derive(Clone, Debug)]
pub struct IsodoseLevels {
    pub percentages: [f32; 7],
    pub visible: [bool; 7],
    pub absolute: bool,
}

impl Default for IsodoseLevels {
    fn default() -> Self {
        Self {
            percentages: DEFAULT_PERCENTAGES,
            visible: [true; 7],
            absolute: false,
        }
    }
}

impl IsodoseLevels {
    /// 按当前单位返回级别；切换单位或最大剂量不会修改内部百分比。
    pub fn display_value(&self, index: usize, max_dose: f32) -> f32 {
        let percentage = self.percentages[index];
        if self.absolute {
            // 使用更宽的中间值，避免最终可表示的剂量在乘法阶段溢出。
            (f64::from(percentage) * f64::from(max_dose) / 100.0) as f32
        } else {
            percentage
        }
    }

    /// 将显示值转换为百分比；失败时不改变已有级别。
    pub fn set_display_value(
        &mut self,
        index: usize,
        value: f32,
        max_dose: f32,
    ) -> Result<(), &'static str> {
        if !value.is_finite() || value < 0.0 {
            return Err("等剂量级别必须是有限非负数");
        }

        let percentage = if self.absolute {
            if !max_dose.is_finite() || max_dose <= 0.0 {
                return Err("Gy 编辑需要有限且大于零的剂量网格最大值");
            }
            (f64::from(value) * 100.0 / f64::from(max_dose)) as f32
        } else {
            value
        };

        if !percentage.is_finite() {
            return Err("转换后的等剂量百分比必须有限");
        }

        self.percentages[index] = percentage;
        Ok(())
    }

    /// 全部显示时全部隐藏，否则全部显示。
    pub fn toggle_all(&mut self) {
        self.visible = [!self.visible.iter().all(|&visible| visible); 7];
    }

    /// 为按百分比缓存的计算提供精确的浮点位模式键。
    pub fn percentages_key(&self) -> [u32; 7] {
        self.percentages.map(f32::to_bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_show_all_levels_in_percent() {
        let levels = IsodoseLevels::default();
        assert_eq!(levels.percentages, DEFAULT_PERCENTAGES);
        assert_eq!(levels.visible, [true; 7]);
        assert!(!levels.absolute);
        for (index, percentage) in DEFAULT_PERCENTAGES.into_iter().enumerate() {
            assert_eq!(levels.display_value(index, 0.0), percentage);
        }
    }

    #[test]
    fn percent_and_gy_round_trip_preserves_hotspots() {
        let mut levels = IsodoseLevels::default();
        levels.set_display_value(0, 125.0, 0.0).unwrap();
        let key = levels.percentages_key();

        levels.absolute = true;
        assert_eq!(levels.display_value(0, 80.0), 100.0);
        levels.set_display_value(0, 100.0, 80.0).unwrap();
        assert_eq!(levels.percentages_key(), key);

        levels.absolute = false;
        assert_eq!(levels.display_value(0, 80.0), 125.0);
    }

    #[test]
    fn maximum_dose_only_changes_display() {
        let mut levels = IsodoseLevels::default();
        levels.absolute = true;
        let key = levels.percentages_key();
        assert_eq!(levels.display_value(1, 60.0), 57.0);
        assert_eq!(levels.display_value(1, 80.0), 76.0);
        assert_eq!(levels.percentages_key(), key);
    }

    #[test]
    fn gy_edit_requires_known_positive_finite_dose() {
        let mut levels = IsodoseLevels::default();
        levels.absolute = true;
        let key = levels.percentages_key();
        for max_dose in [0.0, -0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for value in [0.0, 45.0] {
                assert!(levels.set_display_value(1, value, max_dose).is_err());
                assert_eq!(levels.percentages_key(), key);
            }
        }
    }

    #[test]
    fn invalid_values_leave_percentages_unchanged_in_both_units() {
        let mut levels = IsodoseLevels::default();
        let key = levels.percentages_key();
        for absolute in [false, true] {
            levels.absolute = absolute;
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
                assert!(levels.set_display_value(2, value, 80.0).is_err());
                assert_eq!(levels.percentages_key(), key);
            }
        }
    }

    #[test]
    fn conversion_overflow_leaves_percentages_unchanged() {
        let mut levels = IsodoseLevels::default();
        levels.absolute = true;
        let key = levels.percentages_key();
        for max_dose in [1.0, f32::MIN_POSITIVE, f32::from_bits(1)] {
            assert!(levels.set_display_value(0, f32::MAX, max_dose).is_err());
            assert_eq!(levels.percentages_key(), key);
        }
    }

    #[test]
    fn wide_intermediates_allow_representable_extreme_values() {
        let mut levels = IsodoseLevels::default();
        levels.absolute = true;
        assert_eq!(levels.display_value(0, f32::MAX), f32::MAX);
        levels.set_display_value(0, f32::MAX, f32::MAX).unwrap();
        assert_eq!(levels.percentages[0], 100.0);
    }

    #[test]
    fn zero_and_unbounded_percentages_are_valid_without_dose() {
        let mut levels = IsodoseLevels::default();
        for max_dose in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            for value in [0.0, 150.0, f32::MAX] {
                levels.set_display_value(0, value, max_dose).unwrap();
                assert_eq!(levels.percentages[0], value);
            }
        }
        levels.absolute = true;
        levels.set_display_value(0, 0.0, 80.0).unwrap();
        assert_eq!(levels.percentages[0], 0.0);
    }

    #[test]
    fn toggle_all_handles_visible_hidden_and_mixed_levels() {
        let mut levels = IsodoseLevels::default();
        let key = levels.percentages_key();
        levels.toggle_all();
        assert_eq!(levels.visible, [false; 7]);
        levels.toggle_all();
        assert_eq!(levels.visible, [true; 7]);
        levels.visible[3] = false;
        levels.toggle_all();
        assert_eq!(levels.visible, [true; 7]);
        assert_eq!(levels.percentages_key(), key);
        assert!(!levels.absolute);
    }
}
