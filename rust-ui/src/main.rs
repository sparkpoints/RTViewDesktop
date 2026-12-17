extern crate gpui_kit as gpui;

mod cli;

use gpui_kit::*;
use rtview_desktop::{
    app::{
        ClosePatient, Desktop, Import, Quit, Reset, RevealModuleDvh, RevealModuleExport,
        RevealModuleIsodose, RevealModulePlan, RevealModuleSpatial, RevealModuleStructures,
        RevealModuleWash, RevealModuleWindow, ToggleInspector, ToggleSidebar, TreeClear, TreeDown,
        TreeLeft, TreeRight, TreeSelect, TreeUp, View2D, View2DSingle, View3D, ViewDoseDvh,
        ViewDvh,
    },
    menus, settings,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    // 一次读盘同时取得语言与模块面板偏好；语言缺省值交给 CLI 解析。
    let saved_prefs = settings::load_all();
    let options = match cli::parse(&args, saved_prefs.lang) {
        Ok(cli::Action::Help(lang)) => {
            println!("{}", cli::help(lang));
            return;
        }
        Ok(cli::Action::Run(options)) => options,
        Err(error) => usage_error(&error.message),
    };
    let cli::Options {
        lang,
        explicit_lang,
        demo,
        folder,
        smoke_dir,
        smoke_cache_repeats,
    } = options;
    if let Some(directory) = &smoke_dir {
        let empty = std::fs::read_dir(directory)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty {
            usage_error(cli::text(
                lang,
                "冒烟输出必须是已存在的空目录；不会覆盖已有文件",
                "Smoke output must be an existing empty directory; existing files will not be overwritten",
            ));
        }
    }
    let smoke_success = Arc::new(AtomicBool::new(smoke_dir.is_none()));
    let success = smoke_success.clone();
    // 冒烟模式不恢复用户工作区布局：冒烟验证数据/渲染管线，而已存布局（如 overview=dvh）
    // 会隐藏影像视图使帧永不就绪；正常启动不受影响。
    let is_smoke = smoke_dir.is_some();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            cx.bind_keys([
                KeyBinding::new("cmd-o", Import, None),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-shift-w", ClosePatient, None),
                KeyBinding::new("cmd-1", View2D, None),
                KeyBinding::new("cmd-2", View3D, None),
                KeyBinding::new("cmd-3", ViewDvh, None),
                KeyBinding::new("cmd-0", Reset, None),
                // 面板开关、补齐布局切换与模块 reveal 快捷键。
                KeyBinding::new("cmd-b", ToggleSidebar, None),
                KeyBinding::new("cmd-i", ToggleInspector, None),
                KeyBinding::new("cmd-4", View2DSingle, None),
                KeyBinding::new("cmd-5", ViewDoseDvh, None),
                KeyBinding::new("cmd-shift-1", RevealModulePlan, None),
                KeyBinding::new("cmd-shift-2", RevealModuleStructures, None),
                KeyBinding::new("cmd-shift-3", RevealModuleIsodose, None),
                KeyBinding::new("cmd-shift-4", RevealModuleWindow, None),
                KeyBinding::new("cmd-shift-5", RevealModuleDvh, None),
                KeyBinding::new("cmd-shift-6", RevealModuleWash, None),
                KeyBinding::new("cmd-shift-7", RevealModuleExport, None),
                KeyBinding::new("cmd-shift-8", RevealModuleSpatial, None),
                // 树键盘导航：仅当树容器聚焦（rtview-tree 上下文）时生效，不与输入框冲突。
                KeyBinding::new("up", TreeUp, Some("rtview-tree")),
                KeyBinding::new("down", TreeDown, Some("rtview-tree")),
                KeyBinding::new("left", TreeLeft, Some("rtview-tree")),
                KeyBinding::new("right", TreeRight, Some("rtview-tree")),
                KeyBinding::new("enter", TreeSelect, Some("rtview-tree")),
                KeyBinding::new("delete", TreeClear, Some("rtview-tree")),
                KeyBinding::new("backspace", TreeClear, Some("rtview-tree")),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("RTView-Hybrid · Rust + GPUI".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1400.), px(900.)),
                    cx,
                ))),
                ..Default::default()
            };
            let (main_window, desktop) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut view = Desktop::new(window, cx, demo, folder);
                    view.set_initial_language(lang);
                    view.set_initial_module_prefs(saved_prefs.modules);
                    if !is_smoke {
                        view.set_initial_workspace_prefs(saved_prefs.workspace);
                    }
                    view
                })
            })
            .unwrap_or_else(|error| {
                eprintln!("{}: {error}", cli::text(
                    lang,
                    "无法打开桌面窗口",
                    "Failed to open desktop window",
                ));
                std::process::exit(1);
            });
            menus::install(&desktop, main_window, cx);
            // 仅在参数校验通过且原生窗口打开后保存显式选择。
            if explicit_lang {
                if let Err(error) = settings::save(lang) {
                    eprintln!("{}: {error}", cli::text(
                        lang,
                        "保存语言配置失败",
                        "Failed to save language settings",
                    ));
                }
            }
            cx.on_window_closed(move |cx, id| {
                if id == main_window.window_id() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
            if let Some(directory) = smoke_dir {
                cx.spawn(async move |cx| {
                    let deadline = Instant::now() + Duration::from_secs(30);
                    let mut stage = 0;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(50))
                            .await;
                        let result =
                            desktop.update(cx, |view, cx| view.smoke_step(stage, &directory, cx));
                        match result {
                            Ok(true) => {
                                if stage == 5 {
                                    success.store(true, Ordering::Relaxed);
                                    cx.update(|cx| cx.quit());
                                    break;
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(1500))
                                    .await;
                                #[cfg(feature = "visual-test")]
                                if [0, 1, 3].contains(&stage) {
                                    let captured = main_window.update(cx, |_, window, cx| {
                                        window.draw(cx).clear(cx);
                                        let image = window.render_to_image().map_err(|e| e.to_string())?;
                                        let path = directory.join(format!("stage-{stage}.png"));
                                        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| e.to_string())?;
                                        image.write_to(&mut file, image::ImageFormat::Png).map_err(|e| e.to_string())
                                    });
                                    if !matches!(captured, Ok(Ok(()))) {
                                        eprintln!("RTVIEW_SMOKE GPU_CAPTURE_FAILED stage={stage}: {captured:?}");
                                        cx.update(|cx| cx.quit());
                                        break;
                                    }
                                    println!("RTVIEW_SMOKE GPU_CAPTURED stage={stage}");
                                }
                                if stage == 0 {
                                    for _ in 0..smoke_cache_repeats {
                                        let repeated = desktop.update(cx, |view, cx| {
                                            view.smoke_repeat_slices(cx)
                                        });
                                        if !repeated {
                                            eprintln!("RTVIEW_SMOKE CACHE_PROBE_FAILED");
                                            cx.update(|cx| cx.quit());
                                            return;
                                        }
                                        cx.background_executor()
                                            .timer(Duration::from_millis(100))
                                            .await;
                                    }
                                }
                                stage += 1;
                            }
                            Ok(false) if Instant::now() < deadline => {}
                            other => {
                                eprintln!("RTVIEW_SMOKE FAILED stage={stage}: {other:?}");
                                cx.update(|cx| cx.quit());
                                break;
                            }
                        }
                    }
                })
                .detach();
            }
        });
    if !smoke_success.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}

fn usage_error(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2);
}
