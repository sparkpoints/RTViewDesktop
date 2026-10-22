//! 二进制私有的 CLI 解析与文案；不读取环境、文件或配置。
use rtview_desktop::lang::Lang;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub lang: Lang,
    pub explicit_lang: bool,
    pub demo: bool,
    pub folder: Option<String>,
    pub smoke_dir: Option<PathBuf>,
    pub smoke_cache_repeats: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Run(Options),
    Help(Lang),
}

#[derive(Debug, PartialEq, Eq)]
pub struct UsageError {
    pub message: String,
}

pub fn text<'a>(lang: Lang, cn: &'a str, en: &'a str) -> &'a str {
    match lang {
        Lang::Cn => cn,
        Lang::En => en,
    }
}

fn error(lang: Lang, cn: &str, en: &str) -> UsageError {
    UsageError {
        message: text(lang, cn, en).to_owned(),
    }
}

// 先确定文案语言，避免 --help 或较早的错误遮蔽后面的 --lang。
// 跳过其他选项的值，不能把用户路径误认作语言选项。
fn selected_language(args: &[String], default_lang: Lang) -> Lang {
    let mut lang = default_lang;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--lang" => {
                if let Some(selected) = args.next().and_then(Lang::from_code) {
                    lang = selected;
                }
            }
            "--folder" | "--smoke-dir" | "--smoke-cache-repeats" => {
                args.next();
            }
            _ => {}
        }
    }
    lang
}

/// 默认语言由调用者注入；解析过程不访问真实 HOME 或检查目录。
pub fn parse(args: &[String], default_lang: Lang) -> Result<Action, UsageError> {
    let lang = selected_language(args, default_lang);
    let mut options = Options {
        lang,
        explicit_lang: false,
        demo: false,
        folder: None,
        smoke_dir: None,
        smoke_cache_repeats: 0,
    };
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--lang" => {
                args.next().and_then(Lang::from_code).ok_or_else(|| {
                    error(lang, "--lang 需要 cn 或 en", "--lang requires cn or en")
                })?;
                options.explicit_lang = true;
            }
            "--demo" => options.demo = true,
            "--folder" => {
                options.folder = Some(
                    args.next()
                        .ok_or_else(|| {
                            error(
                                lang,
                                "--folder 需要 DICOM 目录路径",
                                "--folder requires a DICOM folder path",
                            )
                        })?
                        .to_owned(),
                );
            }
            "--smoke-dir" => {
                options.smoke_dir = Some(PathBuf::from(args.next().ok_or_else(|| {
                    error(
                        lang,
                        "--smoke-dir 需要已存在的空目录",
                        "--smoke-dir requires an existing empty directory",
                    )
                })?));
                options.demo = true;
            }
            "--smoke-cache-repeats" => {
                options.smoke_cache_repeats =
                    args.next().and_then(cache_repeats).ok_or_else(|| {
                        error(
                            lang,
                            "--smoke-cache-repeats 需要1至100的整数",
                            "--smoke-cache-repeats requires an integer from 1 to 100",
                        )
                    })?;
            }
            "--help" | "-h" => return Ok(Action::Help(lang)),
            _ => {
                return Err(error(
                    lang,
                    &format!("未知参数：{arg}；使用 --help 查看用法"),
                    &format!("Unknown argument: {arg}; use --help for usage"),
                ));
            }
        }
    }
    if options.smoke_cache_repeats > 0 && options.smoke_dir.is_none() {
        return Err(error(
            lang,
            "--smoke-cache-repeats 仅与 --smoke-dir 一起使用",
            "--smoke-cache-repeats can only be used with --smoke-dir",
        ));
    }
    if options.demo && options.folder.is_some() {
        return Err(error(
            lang,
            "演示/冒烟模式与 --folder 不能同时使用",
            "Demo/smoke mode cannot be used with --folder",
        ));
    }
    Ok(Action::Run(options))
}

fn cache_repeats(value: &str) -> Option<usize> {
    value.parse().ok().filter(|count| (1..=100).contains(count))
}

pub fn help(lang: Lang) -> &'static str {
    text(
        lang,
        "RTView-Hybrid · Rust + GPUI\n用法：rtview-desktop [--lang cn|en] [--demo | --folder <DICOM目录>]\n语言：--lang cn|en（默认读取已保存设置；正常启动后保存显式选择）\n验证：rtview-desktop [--lang cn|en] --smoke-dir <空目录>（演示、线框、DVH、统计、CSV、退出）\n缓存探测：--smoke-cache-repeats <1..100>（仅synthetic冒烟，默认关闭）\n快捷键：Cmd+O 导入，Cmd+1/2/3 切换 2D/3D/DVH，Cmd+0 重置，Cmd+Q 退出",
        "RTView-Hybrid · Rust + GPUI\nUsage: rtview-desktop [--lang cn|en] [--demo | --folder <DICOM folder>]\nLanguage: --lang cn|en (defaults to saved settings; explicit choice is saved after startup)\nValidation: rtview-desktop [--lang cn|en] --smoke-dir <empty directory> (demo, wireframe, DVH, statistics, CSV, quit)\nCache probe: --smoke-cache-repeats <1..100> (synthetic smoke only, disabled by default)\nShortcuts: Cmd+O import, Cmd+1/2/3 switch 2D/3D/DVH, Cmd+0 reset, Cmd+Q quit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_with(args: &[&str], lang: Lang) -> Result<Action, UsageError> {
        parse(
            &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
            lang,
        )
    }

    fn run(args: &[&str], lang: Lang) -> Options {
        let Action::Run(options) = parse_with(args, lang).unwrap() else {
            panic!("预期启动选项");
        };
        options
    }

    #[test]
    fn injected_default_and_explicit_language() {
        for lang in [Lang::Cn, Lang::En] {
            let options = run(&[], lang);
            assert_eq!(options.lang, lang);
            assert!(!options.explicit_lang);
            assert!(!options.demo);
            assert_eq!(parse_with(&["--help"], lang), Ok(Action::Help(lang)));
        }
        for args in [
            vec!["--lang", "en", "--demo"],
            vec!["--demo", "--lang", "en"],
        ] {
            let options = run(&args, Lang::Cn);
            assert_eq!(options.lang, Lang::En);
            assert!(options.explicit_lang && options.demo);
        }
        assert_eq!(run(&["--lang", "cn"], Lang::En).lang, Lang::Cn);
        assert_eq!(
            run(&["--lang", "cn", "--lang", "en"], Lang::Cn).lang,
            Lang::En
        );
    }

    #[test]
    fn help_language_is_order_independent() {
        for (code, lang) in [("cn", Lang::Cn), ("en", Lang::En)] {
            for args in [vec!["--help", "--lang", code], vec!["--lang", code, "-h"]] {
                assert_eq!(parse_with(&args, Lang::Cn), Ok(Action::Help(lang)));
            }
        }
        assert!(help(Lang::Cn).contains("用法："));
        assert!(help(Lang::En).contains("Usage:"));
        assert!(help(Lang::En).contains("--smoke-cache-repeats <1..100>"));
    }

    #[test]
    fn usage_error_language_is_order_independent() {
        for (code, prefix) in [("cn", "未知参数"), ("en", "Unknown argument")] {
            for args in [vec!["--bad", "--lang", code], vec!["--lang", code, "--bad"]] {
                let error = parse_with(&args, Lang::Cn).unwrap_err();
                assert!(error.message.starts_with(prefix));
                assert!(error.message.contains("--bad"));
            }
        }
        assert_eq!(
            parse_with(&["--folder"], Lang::En).unwrap_err().message,
            "--folder requires a DICOM folder path"
        );
        assert_eq!(
            parse_with(&["--lang"], Lang::Cn).unwrap_err().message,
            "--lang 需要 cn 或 en"
        );
        assert_eq!(
            parse_with(&["--lang", "invalid"], Lang::En)
                .unwrap_err()
                .message,
            "--lang requires cn or en"
        );
        assert!(parse_with(&["--smoke-dir"], Lang::En).is_err());
    }

    #[test]
    fn paths_and_existing_modes_are_preserved() {
        let path = "用户输入/合成演示 DICOM";
        let options = run(&["--folder", path, "--lang", "en"], Lang::Cn);
        assert_eq!(options.folder.as_deref(), Some(path));
        assert!(!options.demo);
        let options = run(&["--folder", "--lang"], Lang::Cn);
        assert_eq!(options.folder.as_deref(), Some("--lang"));
        assert!(!options.explicit_lang);
        let options = run(
            &["--smoke-cache-repeats", "100", "--smoke-dir", path],
            Lang::En,
        );
        assert!(options.demo);
        assert_eq!(options.smoke_dir, Some(PathBuf::from(path)));
        assert_eq!(options.smoke_cache_repeats, 100);
        assert_eq!(run(&["--smoke-dir", path], Lang::Cn).smoke_cache_repeats, 0);
        for args in [
            vec!["--demo", "--folder", path],
            vec!["--smoke-dir", path, "--folder", path],
            vec!["--smoke-cache-repeats", "1"],
        ] {
            assert!(parse_with(&args, Lang::Cn).is_err());
        }
    }

    #[test]
    fn cache_repeat_count_is_bounded() {
        for count in ["1", "100"] {
            assert!(cache_repeats(count).is_some());
        }
        for count in ["0", "101", "-1", "NaN", "private-text", ""] {
            assert!(cache_repeats(count).is_none());
            assert!(
                parse_with(
                    &["--smoke-dir", "empty", "--smoke-cache-repeats", count],
                    Lang::En
                )
                .is_err()
            );
        }
        assert!(parse_with(&["--smoke-cache-repeats"], Lang::En).is_err());
    }
}
