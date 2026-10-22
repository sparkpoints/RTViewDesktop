use crate::{statistics, DvhCurve, DvhStats};

/// 与 Avalonia 相同的九列 UTF-8 BOM CSV；所有数字固定小数点及两位小数。
/// ROI 名称若以公式前缀或 TAB/CR/LF 开头，会前置单引号并引用整个字段，降低电子表格公式解析风险。
pub fn stats_to_csv(stats: &[DvhStats]) -> Vec<u8> {
    let mut out = String::from(
        "\u{feff}ROI,Color,Volume(cm3),Min(Gy),Mean(Gy),Max(Gy),D98(Gy),D50(Gy),D2(Gy)\n",
    );
    for s in stats {
        let neutral = neutralized_name(&s.name);
        let quote = if neutral != s.name || neutral.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", neutral.replace('"', "\"\""))
        } else {
            neutral
        };
        let color = format!("#{:02X}{:02X}{:02X}", s.color[0], s.color[1], s.color[2]);
        let numbers = [s.volume, s.min, s.mean, s.max, s.d98, s.d50, s.d2]
            .map(|n| n.map(|n| format!("{n:.2}")).unwrap_or_default());
        out.push_str(&format!("{quote},{color},{}\n", numbers.join(",")));
    }
    out.into_bytes()
}

/// 只中和会触发电子表格公式解析的首字符；原始名称仍由导出 sidecar 如实记录。
fn neutralized_name(name: &str) -> String {
    match name.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r' | '\n') => format!("'{name}"),
        _ => name.to_string(),
    }
}

pub fn export_csv(curves: &[DvhCurve]) -> Vec<u8> {
    stats_to_csv(&curves.iter().map(statistics).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DvhSample, RoiId};
    #[test]
    fn bom_nine_columns_fixed_locale_unicode_and_quote_escaping() {
        let curve = DvhCurve {
            id: RoiId {
                struct_uid: "s".into(),
                number: 2,
            },
            name: "肿瘤,\"A\"\nB".into(),
            color: [10, 11, 12],
            points: vec![
                DvhSample {
                    dose: 0.0,
                    volume: 2.0,
                },
                DvhSample {
                    dose: 1.0,
                    volume: 0.0,
                },
            ],
            ..Default::default()
        };
        let csv = export_csv(&[curve]);
        assert!(csv.starts_with(&[0xef, 0xbb, 0xbf]));
        let text = String::from_utf8(csv).unwrap();
        assert!(text.contains("\"肿瘤,\"\"A\"\"\nB\",#0A0B0C,2.00,1.00,0.50,0.00,0.02,0.50,0.98\n"));
        assert_eq!(text.lines().next().unwrap().split(',').count(), 9);
    }
    #[test]
    fn formula_leading_names_are_neutralized_but_keep_nine_columns_and_escaping() {
        let curve = |name: &str| DvhCurve {
            id: RoiId {
                struct_uid: "s".into(),
                number: 1,
            },
            name: name.into(),
            color: [0, 0, 0],
            points: vec![DvhSample {
                dose: 0.0,
                volume: 1.0,
            }],
            ..Default::default()
        };
        for (name, expected) in [
            ("=1+1", "\"'=1+1\""),
            ("+SUM(A1)", "\"'+SUM(A1)\""),
            ("-2", "\"'-2\""),
            ("@cmd", "\"'@cmd\""),
            ("\t=1+1", "\"'\t=1+1\""),
            ("ROI-1", "ROI-1"),
            ("肿瘤", "肿瘤"),
        ] {
            let text = String::from_utf8(export_csv(&[curve(name)])).unwrap();
            let row = text.lines().nth(1).unwrap();
            assert!(row.starts_with(&format!("{expected},")), "{name} -> {row}");
            assert_eq!(row.split(',').count(), 9, "{name}");
        }
        for prefix in ['\r', '\n'] {
            let name = format!("{prefix}=1+1");
            let text = String::from_utf8(export_csv(&[curve(&name)])).unwrap();
            assert!(text.contains(&format!("\"'{name}\",#000000,")));
        }
        // 公式前缀与逗号/引号同时出现时仍按 RFC 4180 引用，且不会先被公式解析。
        let text = String::from_utf8(export_csv(&[curve("=a,b\"c")])).unwrap();
        assert!(text.contains("\"'=a,b\"\"c\",#000000,"));
    }

    #[test]
    fn missing_statistics_export_as_empty_fields() {
        let curve = DvhCurve {
            id: RoiId {
                struct_uid: "s".into(),
                number: 1,
            },
            name: "empty".into(),
            color: [0, 0, 0],
            points: vec![],
            ..Default::default()
        };
        let text = String::from_utf8(export_csv(&[curve])).unwrap();
        assert!(text.ends_with("empty,#000000,,,,,,,\n"));
    }
}
