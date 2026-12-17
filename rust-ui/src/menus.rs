//! 原生菜单只依赖 Desktop 的呈现状态，命令统一延迟路由到主窗口。
use std::cell::Cell;

use gpui_kit::{Action, AnyWindowHandle, App, Entity, Menu, MenuItem, actions};

use crate::app::{
    CancelTasks, Chinese, ClosePatient, Desktop, DoseAxial, DoseHorizontal, DoseThreeView,
    DoseVertical, English, FitAll, FitSelected, Import, Quit, Reset, ResetLayout, RestoreLayout,
    RevealModuleDvh, RevealModuleIsodose, RevealModulePlan, RevealModuleSfrt, RevealModuleSpatial,
    RevealModuleWash, RevealModuleWindow, ToggleInspector, ToggleSidebar, View2D, View2DRow,
    View2DSingle, View3D, ViewDoseDvh, ViewDvh, WorkspaceDose, WorkspaceSfrt, WorkspaceStructures,
    WorkspaceThreeD,
};
use crate::lang::Lang;
use crate::modules::Module;
use crate::workspace::{DoseImageMode, DoseOrientation, ViewerLayout, WorkspaceTab};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuState {
    pub lang: Lang,
    pub loaded: bool,
    pub closable: bool,
    pub fit_all: bool,
    pub fit_selected: bool,
    pub cancellable: bool,
    pub mode: ViewerLayout,
    pub tab: WorkspaceTab,
    pub dose_orientation: DoseOrientation,
    pub dose_image_mode: DoseImageMode,
    pub compact: bool,
    pub sidebar_open: bool,
    pub inspector_open: bool,
    pub restorable: bool,
    /// 模块启用状态，索引与 `Module::ALL` 一致；视图→模块子菜单据此打勾。
    pub modules: [bool; 7],
}

impl MenuState {
    pub fn module_enabled(&self, module: Module) -> bool {
        Module::ALL
            .iter()
            .position(|m| *m == module)
            .is_some_and(|index| self.modules[index])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCommand {
    Import,
    ClosePatient,
    WorkspaceStructures,
    WorkspaceDose,
    WorkspaceThreeD,
    WorkspaceSfrt,
    View2D,
    View2DRow,
    View2DSingle,
    View3D,
    ViewDvh,
    ViewDoseDvh,
    DoseVertical,
    DoseHorizontal,
    DoseAxial,
    DoseThreeView,
    ToggleSidebar,
    ToggleInspector,
    RestoreLayout,
    ResetLayout,
    Reset,
    FitAll,
    FitSelected,
    CancelTasks,
    Chinese,
    English,
    RevealModule(Module),
}

// 不注册此 action 的处理器：macOS 会用 action availability 覆盖 disabled 标记。
actions!(rtview_menus, [DisabledMenuItem]);

/// 每个应用安装一次；Quit 沿用 main 中的全局处理器。
pub fn install(desktop: &Entity<Desktop>, main_window: AnyWindowHandle, cx: &mut App) {
    register::<Import>(desktop, main_window, MenuCommand::Import, cx);
    register::<ClosePatient>(desktop, main_window, MenuCommand::ClosePatient, cx);
    register::<WorkspaceStructures>(desktop, main_window, MenuCommand::WorkspaceStructures, cx);
    register::<WorkspaceDose>(desktop, main_window, MenuCommand::WorkspaceDose, cx);
    register::<WorkspaceThreeD>(desktop, main_window, MenuCommand::WorkspaceThreeD, cx);
    register::<WorkspaceSfrt>(desktop, main_window, MenuCommand::WorkspaceSfrt, cx);
    register::<View2D>(desktop, main_window, MenuCommand::View2D, cx);
    register::<View2DRow>(desktop, main_window, MenuCommand::View2DRow, cx);
    register::<View2DSingle>(desktop, main_window, MenuCommand::View2DSingle, cx);
    register::<View3D>(desktop, main_window, MenuCommand::View3D, cx);
    register::<ViewDvh>(desktop, main_window, MenuCommand::ViewDvh, cx);
    register::<ViewDoseDvh>(desktop, main_window, MenuCommand::ViewDoseDvh, cx);
    register::<DoseVertical>(desktop, main_window, MenuCommand::DoseVertical, cx);
    register::<DoseHorizontal>(desktop, main_window, MenuCommand::DoseHorizontal, cx);
    register::<DoseAxial>(desktop, main_window, MenuCommand::DoseAxial, cx);
    register::<DoseThreeView>(desktop, main_window, MenuCommand::DoseThreeView, cx);
    register::<ToggleSidebar>(desktop, main_window, MenuCommand::ToggleSidebar, cx);
    register::<ToggleInspector>(desktop, main_window, MenuCommand::ToggleInspector, cx);
    register::<RestoreLayout>(desktop, main_window, MenuCommand::RestoreLayout, cx);
    register::<ResetLayout>(desktop, main_window, MenuCommand::ResetLayout, cx);
    register::<Reset>(desktop, main_window, MenuCommand::Reset, cx);
    register::<FitAll>(desktop, main_window, MenuCommand::FitAll, cx);
    register::<FitSelected>(desktop, main_window, MenuCommand::FitSelected, cx);
    register::<CancelTasks>(desktop, main_window, MenuCommand::CancelTasks, cx);
    register::<Chinese>(desktop, main_window, MenuCommand::Chinese, cx);
    register::<English>(desktop, main_window, MenuCommand::English, cx);

    let state = desktop.read(cx).menu_state();
    cx.set_menus(build_menus(state));
    let last_state = Cell::new(state);
    cx.observe(desktop, move |desktop, cx| {
        let state = desktop.read(cx).menu_state();
        if last_state.replace(state) != state {
            cx.set_menus(build_menus(state));
        }
    })
    .detach();
}

fn register<A: Action>(
    desktop: &Entity<Desktop>,
    main_window: AnyWindowHandle,
    command: MenuCommand,
    cx: &mut App,
) {
    let weak = desktop.downgrade();
    cx.on_action(move |_: &A, cx| {
        let weak = weak.clone();
        cx.defer(move |cx| {
            let _ = main_window.update(cx, |_, window, cx| {
                let _ = weak.update(cx, |view, cx| view.menu_command(command, window, cx));
            });
        });
    });
}

fn item(name: &'static str, action: impl Action, enabled: bool) -> MenuItem {
    if enabled {
        MenuItem::action(name, action)
    } else {
        MenuItem::action(name, DisabledMenuItem).disabled(true)
    }
}

fn text(lang: Lang, cn: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Cn => cn,
        Lang::En => en,
    }
}

fn build_menus(state: MenuState) -> Vec<Menu> {
    let label = |cn, en| text(state.lang, cn, en);
    let dose = state.mode == ViewerLayout::DoseDvh;
    vec![
        // macOS 将首个菜单用作应用菜单，文件等业务菜单单独保留。
        Menu::new("RTView").items(vec![MenuItem::action(
            label("退出 RTView", "Quit RTView"),
            Quit,
        )]),
        Menu::new(label("文件", "File")).items(vec![
            MenuItem::action(label("导入 DICOM…", "Import DICOM…"), Import),
            item(
                label("关闭患者", "Close Patient"),
                ClosePatient,
                state.closable,
            ),
            MenuItem::separator(),
            MenuItem::action(label("退出", "Quit"), Quit),
        ]),
        Menu::new(label("视图", "View")).items(vec![
            MenuItem::submenu(Menu::new(label("工作区", "Workspace")).items(vec![
                MenuItem::action(label("2D", "2D"), WorkspaceStructures)
                    .checked(state.tab == WorkspaceTab::Structures),
                MenuItem::action(label("DVH", "DVH"), WorkspaceDose)
                    .checked(state.tab == WorkspaceTab::Dose),
                MenuItem::action("3D", WorkspaceThreeD).checked(state.tab == WorkspaceTab::ThreeD),
                MenuItem::action("SFRT", WorkspaceSfrt).checked(state.tab == WorkspaceTab::Sfrt),
            ])),
            // 总布局与剂量布局合并：2D 三页面 + 3D/DVH/影像+DVH + 剂量排列/平面。
            MenuItem::submenu(Menu::new(label("布局", "Layout")).items(vec![
                MenuItem::action(label("页面 1 · 轴位+矢冠", "Page 1 · Axial + Sag/Cor"), View2D)
                    .checked(state.mode == ViewerLayout::ImageStack),
                MenuItem::action(label("页面 2 · 三均分", "Page 2 · Three Columns"), View2DRow)
                    .checked(state.mode == ViewerLayout::ImageRow),
                MenuItem::action(label("页面 3 · 单窗口", "Page 3 · Single View"), View2DSingle)
                    .checked(state.mode == ViewerLayout::ImageSingle),
                MenuItem::separator(),
                MenuItem::action(label("三维视图", "3D View"), View3D)
                    .checked(state.mode == ViewerLayout::Wireframe),
                MenuItem::action(label("DVH 视图", "DVH View"), ViewDvh)
                    .checked(state.mode == ViewerLayout::Dvh),
                MenuItem::action(label("影像 + DVH", "Image + DVH"), ViewDoseDvh)
                    .checked(state.mode == ViewerLayout::DoseDvh),
                MenuItem::separator(),
                item(label("上下排列", "Vertical"), DoseVertical, dose).checked(
                    dose && (state.compact
                        || state.dose_orientation == DoseOrientation::Vertical),
                ),
                item(
                    label("左右排列", "Horizontal"),
                    DoseHorizontal,
                    dose && !state.compact,
                )
                .checked(
                    dose && !state.compact
                        && state.dose_orientation == DoseOrientation::Horizontal,
                ),
                MenuItem::separator(),
                item(label("轴位聚焦", "Axial Focus"), DoseAxial, dose)
                    .checked(dose && state.dose_image_mode == DoseImageMode::Axial),
                item(
                    label("三视图审阅", "Three-view Review"),
                    DoseThreeView,
                    dose,
                )
                .checked(dose && state.dose_image_mode == DoseImageMode::ThreeView),
            ])),
            MenuItem::submenu(Menu::new(label("模块", "Modules")).items(vec![
                MenuItem::action("信息", RevealModulePlan)
                    .checked(state.module_enabled(Module::Plan)),
                MenuItem::action("等剂量", RevealModuleIsodose)
                    .checked(state.module_enabled(Module::Isodose)),
                MenuItem::action("窗宽窗位", RevealModuleWindow)
                    .checked(state.module_enabled(Module::Window)),
                MenuItem::action("DVH", RevealModuleDvh)
                    .checked(state.module_enabled(Module::Dvh)),
                MenuItem::action("剂量叠加", RevealModuleWash)
                    .checked(state.module_enabled(Module::Wash)),
                MenuItem::action("空间定位", RevealModuleSpatial)
                    .checked(state.module_enabled(Module::Spatial)),
                MenuItem::action("SFRT", RevealModuleSfrt)
                    .checked(state.module_enabled(Module::Sfrt)),
            ])),
            MenuItem::separator(),
            MenuItem::action(label("侧栏", "Sidebar"), ToggleSidebar).checked(state.sidebar_open),
            MenuItem::action(label("检查器", "Inspector"), ToggleInspector)
                .checked(state.inspector_open),
            MenuItem::separator(),
            item(
                label("恢复布局", "Restore Layout"),
                RestoreLayout,
                state.restorable,
            ),
            MenuItem::action(label("重置布局", "Reset Layout"), ResetLayout),
            item(label("重置视图", "Reset View"), Reset, state.loaded),
        ]),
        Menu::new(label("工具", "Tools")).items(vec![
            item(label("适应全部", "Fit All"), FitAll, state.fit_all),
            item(
                label("适应选中", "Fit Selected"),
                FitSelected,
                state.fit_selected,
            ),
            item(
                label("取消任务", "Cancel Tasks"),
                CancelTasks,
                state.cancellable,
            ),
        ]),
        Menu::new(label("语言", "Language")).items(vec![
            MenuItem::action("中文", Chinese).checked(state.lang == Lang::Cn),
            MenuItem::action("English", English).checked(state.lang == Lang::En),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> MenuState {
        MenuState {
            lang: Lang::Cn,
            loaded: false,
            closable: false,
            fit_all: false,
            fit_selected: false,
            cancellable: false,
            mode: ViewerLayout::ImageStack,
            tab: WorkspaceTab::Structures,
            dose_orientation: DoseOrientation::Vertical,
            dose_image_mode: DoseImageMode::Axial,
            compact: false,
            sidebar_open: true,
            inspector_open: false,
            restorable: false,
            modules: [true; 7],
        }
    }

    fn submenu(item: &MenuItem) -> &[MenuItem] {
        match item {
            MenuItem::Submenu(menu) => &menu.items,
            _ => panic!("expected submenu"),
        }
    }

    fn assert_action<A: Action>(item: &MenuItem, expected_checked: bool, expected_disabled: bool) {
        match item {
            MenuItem::Action {
                action,
                checked,
                disabled,
                ..
            } => {
                assert!(action.as_any().is::<A>());
                assert_eq!(*checked, expected_checked);
                assert_eq!(*disabled, expected_disabled);
            }
            _ => panic!("expected action menu item"),
        }
    }

    #[test]
    fn unavailable_items_use_disabled_placeholder() {
        let menus = build_menus(state());
        assert_action::<DisabledMenuItem>(&menus[1].items[1], false, true);
        // 合并布局后：恢复布局/重置视图位于 7/9（ResetLayout 在 8 始终可用）。
        for index in [7, 9] {
            assert_action::<DisabledMenuItem>(&menus[2].items[index], false, true);
        }
        // 剂量排列/平面项并入布局子菜单，mode 非 DoseDvh 时禁用。
        for index in [8, 9, 11, 12] {
            assert_action::<DisabledMenuItem>(&submenu(&menus[2].items[1])[index], false, true);
        }
        for item in &menus[3].items {
            assert_action::<DisabledMenuItem>(item, false, true);
        }
        assert_action::<ResetLayout>(&menus[2].items[8], false, false);
        assert_action::<View2D>(&submenu(&menus[2].items[1])[0], true, false);
    }

    #[test]
    fn available_items_keep_commands_and_language_labels() {
        let menus = build_menus(MenuState {
            lang: Lang::En,
            loaded: true,
            closable: true,
            fit_all: true,
            fit_selected: true,
            cancellable: true,
            restorable: true,
            ..state()
        });
        assert_eq!(menus[1].name.as_ref(), "File");
        assert_eq!(menus[2].name.as_ref(), "View");
        assert_eq!(menus[3].name.as_ref(), "Tools");
        assert_eq!(menus[4].name.as_ref(), "Language");
        assert_action::<ClosePatient>(&menus[1].items[1], false, false);
        assert_action::<RestoreLayout>(&menus[2].items[7], false, false);
        assert_action::<ResetLayout>(&menus[2].items[8], false, false);
        assert_action::<Reset>(&menus[2].items[9], false, false);
        assert_action::<FitAll>(&menus[3].items[0], false, false);
        assert_action::<FitSelected>(&menus[3].items[1], false, false);
        assert_action::<CancelTasks>(&menus[3].items[2], false, false);
        assert_action::<Chinese>(&menus[4].items[0], false, false);
        assert_action::<English>(&menus[4].items[1], true, false);
    }

    #[test]
    fn workspace_layout_and_language_checks_follow_state() {
        for (tab, _, _) in WorkspaceTab::ALL {
            let menus = build_menus(MenuState { tab, ..state() });
            for (item, (candidate, _, _)) in
                submenu(&menus[2].items[0]).iter().zip(WorkspaceTab::ALL)
            {
                assert_eq!(item.is_checked(), tab == candidate);
                assert!(!item.is_disabled());
            }
            assert_action::<Chinese>(&menus[4].items[0], true, false);
            assert_action::<English>(&menus[4].items[1], false, false);
        }
        // 布局子菜单勾选随 mode 变化（索引 3/7/10 为分隔符）。
        for mode in [
            ViewerLayout::ImageStack,
            ViewerLayout::ImageRow,
            ViewerLayout::ImageSingle,
            ViewerLayout::Wireframe,
            ViewerLayout::Dvh,
            ViewerLayout::DoseDvh,
        ] {
            let menus = build_menus(MenuState { mode, ..state() });
            let layout = submenu(&menus[2].items[1]);
            assert_action::<View2D>(&layout[0], mode == ViewerLayout::ImageStack, false);
            assert_action::<View2DRow>(&layout[1], mode == ViewerLayout::ImageRow, false);
            assert_action::<View2DSingle>(&layout[2], mode == ViewerLayout::ImageSingle, false);
            assert_action::<View3D>(&layout[4], mode == ViewerLayout::Wireframe, false);
            assert_action::<ViewDvh>(&layout[5], mode == ViewerLayout::Dvh, false);
            assert_action::<ViewDoseDvh>(&layout[6], mode == ViewerLayout::DoseDvh, false);
        }
    }

    #[test]
    fn dose_and_panel_checks_follow_presentation_and_compact_constraints() {
        for compact in [false, true] {
            for orientation in [DoseOrientation::Vertical, DoseOrientation::Horizontal] {
                for image in [DoseImageMode::Axial, DoseImageMode::ThreeView] {
                    let menus = build_menus(MenuState {
                        mode: ViewerLayout::DoseDvh,
                        dose_orientation: orientation,
                        dose_image_mode: image,
                        compact,
                        sidebar_open: false,
                        inspector_open: true,
                        ..state()
                    });
                    let layout = submenu(&menus[2].items[1]);
                    assert_action::<DoseVertical>(
                        &layout[8],
                        compact || orientation == DoseOrientation::Vertical,
                        false,
                    );
                    if compact {
                        assert_action::<DisabledMenuItem>(&layout[9], false, true);
                    } else {
                        assert_action::<DoseHorizontal>(
                            &layout[9],
                            orientation == DoseOrientation::Horizontal,
                            false,
                        );
                    }
                    assert_action::<DoseAxial>(&layout[11], image == DoseImageMode::Axial, false);
                    assert_action::<DoseThreeView>(
                        &layout[12],
                        image == DoseImageMode::ThreeView,
                        false,
                    );
                    assert_action::<ToggleSidebar>(&menus[2].items[4], false, false);
                    assert_action::<ToggleInspector>(&menus[2].items[5], true, false);
                }
            }
        }
    }

    #[test]
    fn module_menu_checks_follow_enabled_state() {
        let mut modules = [false; 7];
        // ALL[0]=Plan、ALL[5]=Spatial、ALL[6]=Sfrt；索引与 Module::ALL 顺序一致。
        modules[0] = true;
        modules[5] = true;
        let menus = build_menus(MenuState { modules, ..state() });
        let modules_menu = submenu(&menus[2].items[2]);
        assert_action::<RevealModulePlan>(&modules_menu[0], true, false);
        assert_action::<RevealModuleIsodose>(&modules_menu[1], false, false);
        assert_action::<RevealModuleWindow>(&modules_menu[2], false, false);
        assert_action::<RevealModuleDvh>(&modules_menu[3], false, false);
        assert_action::<RevealModuleWash>(&modules_menu[4], false, false);
        assert_action::<RevealModuleSpatial>(&modules_menu[5], true, false);
        assert_action::<RevealModuleSfrt>(&modules_menu[6], false, false);
        // 全启用时 SFRT 项打勾。
        let menus = build_menus(MenuState {
            modules: [true; 7],
            ..state()
        });
        let modules_menu = submenu(&menus[2].items[2]);
        assert_action::<RevealModuleSfrt>(&modules_menu[6], true, false);
    }
}
