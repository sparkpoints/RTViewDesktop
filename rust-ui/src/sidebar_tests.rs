use super::{Desktop, Event, RoiView, loaded};
use crate::{
    lang::{Lang, strings},
    workspace::{SidebarTab, ViewerLayout as Mode},
};
use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Entity, Point, ScrollDelta, TestAppContext, WindowBounds,
    WindowOptions, point, px, size, test::TestWindowExt,
};
use rtview_core::{RoiId, StudySession};
use std::{
    collections::HashSet,
    sync::{Arc, atomic::AtomicBool},
};

fn setup_sidebar(cx: &mut TestAppContext, demo: bool) -> (AnyWindowHandle, Entity<Desktop>) {
    let (handle, desktop) = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Point::default(),
                    size(px(1400.), px(900.)),
                ))),
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| Desktop::new(window, cx, false, None)),
        )
        .unwrap()
    });
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            // 只验证合成数据的 UI 回调，不启动工作线程或访问外部目录。
            view.pool.close();
            if demo {
                let ticket = view.requests.start(0);
                let study = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
                view.receive(Event::Loaded(ticket, Ok(study)), cx);
            }
            view.workspace.set_layout(Mode::ImageSingle);
            cx.notify();
        });
        window.render_frame(cx);
    })
    .unwrap();
    (handle, desktop)
}

#[::core::prelude::v1::test]
fn sidebar_catalog_and_pending_title_keep_two_distinct_entries_and_arguments() {
    assert_eq!(SidebarTab::ALL.len(), 1);
    assert_eq!(
        SidebarTab::ALL[0],
        (SidebarTab::DisplaySet, "sidebar-display", "患者")
    );
    let ids: HashSet<_> = SidebarTab::ALL.iter().map(|(_, id, _)| *id).collect();
    assert_eq!(ids, HashSet::from(["sidebar-display"]));
    for lang in [Lang::Cn, Lang::En] {
        let labels = strings(lang);
        let title = labels.format(
            "image_pending_title",
            &[
                labels.axes()[0].into(),
                "3".into(),
                "7".into(),
                labels.text("更新中").into(),
            ],
        );
        assert!(title.contains(labels.axes()[0]));
        assert!(title.contains('3') && title.contains('7'));
        assert!(title.contains(labels.text("更新中")));
        let counts = labels.format("roi_count", &["12".into(), "4".into()]);
        assert!(counts.contains("12") && counts.contains('4'));
    }
}

#[gpui_kit::test]
fn patient_sidebar_roi_image_column_keeps_default_visibility_and_fixed_header_scroll(
    cx: &mut TestAppContext,
) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            assert!(
                view.rois
                    .iter()
                    .all(|roi| roi.visible == [false; 3] && !roi.dvh_selected)
            );
            let struct_uid = view.rois[0].id.struct_uid.clone();
            for number in 1000..1040 {
                view.rois.push(RoiView {
                    id: RoiId {
                        struct_uid: struct_uid.clone(),
                        number,
                    },
                    name: format!("UI-only fixture {number}"),
                    color: [120, 160, 200],
                    visible: [false; 3],
                    dvh_selected: false,
                    picker: None,
                });
            }
            cx.notify();
        });
        window.render_frame(cx);
        let data = desktop.read(cx).data.as_ref().unwrap().clone();
        assert_eq!(
            desktop.read(cx).workspace.sidebar_tab,
            SidebarTab::DisplaySet
        );
        assert!(window.find("sidebar-display-view").visible());
        assert!(window.find("patient-info").visible());
        for id in [
            "roi-filter-all",
            "roi-filter-unassigned",
            "roi-group-unassigned",
            "roi-group-unassigned-0",
        ] {
            assert!(window.try_find(id).is_none());
        }
        let sections = ["patient-ct", "patient-rs", "patient-dose", "patient-plan"]
            .map(|id| window.find(id).bounds().origin.y);
        assert!(sections.windows(2).all(|pair| pair[0] < pair[1]));
        for id in [
            "sidebar-patient",
            "sidebar-roi",
            "sidebar-patient-view",
            "sidebar-roi-view",
        ] {
            assert!(window.try_find(id).is_none());
        }
        if !window.find("roi-0-0").visible() {
            window.scroll("sidebar", ScrollDelta::Pixels(point(px(0.), px(-200.))), cx);
        }
        assert_eq!(window.find("roi-0-0").checked(), Some(false));
        let cell = window.find("roi-0-0").bounds();
        assert!(cell.origin.x < window.find("roi-select-0").bounds().origin.x);
        assert_eq!(cell.origin.x, window.find("all-0").bounds().origin.x);
        for column in 1..3 {
            assert!(window.try_find(format!("roi-0-{column}")).is_none());
            assert!(window.try_find(format!("all-{column}")).is_none());
        }
        window.click("roi-0-0", cx);
        assert_eq!(desktop.read(cx).rois[0].visible, [true, false, false]);
        assert!(Arc::ptr_eq(desktop.read(cx).data.as_ref().unwrap(), &data));
        // ROI 列表为内部滚动 + 固定表头：滚 roi-rows 时表头不动，
        // 可见窗口外的行被虚拟化裁出元素树，滚回顶部后恢复渲染。
        let header = window.find("roi-table-header").bounds();
        window.scroll(
            "roi-rows",
            ScrollDelta::Pixels(point(px(0.), px(-500.))),
            cx,
        );
        assert_eq!(window.find("roi-table-header").bounds(), header);
        assert!(desktop.read(cx).roi_scroll.offset().y < px(0.));
        assert!(window.try_find("roi-select-0").is_none());
        assert!(window.try_find("roi-select-41").is_none());
        assert!(window.try_find("roi-select-20").is_some());
        window.scroll("roi-rows", ScrollDelta::Pixels(point(px(0.), px(500.))), cx);
        assert!(window.try_find("roi-select-0").is_some());
    })
    .unwrap();
}

// 回归：滚动偏移瞬间超出内容高度（惯性滚动/过滤收缩/布局时序）时，
// roi_visible_range 必须钳制索引，避免 matched[start..end] 切片越界 panic。
#[gpui_kit::test]
fn roi_list_virtualization_clamps_offset_beyond_shrunk_content(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            let struct_uid = view.rois[0].id.struct_uid.clone();
            for number in 1000..1040 {
                view.rois.push(RoiView {
                    id: RoiId {
                        struct_uid: struct_uid.clone(),
                        number,
                    },
                    name: format!("UI-only fixture {number}"),
                    color: [120, 160, 200],
                    visible: [false; 3],
                    dvh_selected: false,
                    picker: None,
                });
            }
            cx.notify();
        });
        window.render_frame(cx);
        // 先深滚到底，再过滤收缩列表：旧偏移随之超出新内容高度。
        window.scroll(
            "roi-rows",
            ScrollDelta::Pixels(point(px(0.), px(-5000.))),
            cx,
        );
        window.render_frame(cx);
        desktop.update(cx, |view, cx| {
            view.roi_explorer.query = "UI-only fixture 1005".into();
            cx.notify();
        });
        // 修复前此处 matched[start..end] 越界 panic；修复后钳制索引、正常渲染。
        window.render_frame(cx);
        // 清除过滤后列表应恢复可渲染。
        desktop.update(cx, |view, cx| {
            view.roi_explorer.query = String::new();
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("roi-row-list").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn tps_roi_context_adds_overlapping_3d_without_changing_dvh_or_images(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    let ticket = cx
        .update_window(handle, |_, window, cx| {
            let ticket = desktop.update(cx, |view, cx| {
                view.workspace
                    .select(crate::workspace::WorkspaceTab::Structures);
                view.workspace.sidebar_tab = SidebarTab::DisplaySet;
                view.selected_roi = None;
                view.rois[0].visible = [true, true, false];
                view.rois[1].visible = [false, false, true];
                view.rois[0].dvh_selected = true;
                view.camera.yaw = 0.4;
                let ticket = view.requests.start(5);
                cx.notify();
                ticket
            });
            window.render_frame(cx);
            assert!(window.try_find("roi-0-1").is_none());
            assert!(window.try_find("roi-0-2").is_none());
            window.right_click("roi-select-1", cx);
            ticket
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
        window.within("popup-menu").click(0usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let view = desktop.read(cx);
        assert_eq!(view.workspace.layout, Mode::Wireframe);
        assert_eq!(view.workspace.tab, crate::workspace::WorkspaceTab::ThreeD);
        assert_eq!(view.selected_roi.as_ref(), Some(&view.rois[1].id));
        assert_eq!(view.rois[0].visible, [true, true, false]);
        assert_eq!(view.rois[1].visible, [false, true, true]);
        assert_eq!(view.rois.iter().filter(|roi| roi.visible[1]).count(), 2);
        assert_eq!(view.camera.yaw, 0.4);
        assert!(view.rois[0].dvh_selected && !view.rois[1].dvh_selected);
        assert!(view.requests.is_current(5, &ticket));
        assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
        assert!(window.try_find("roi-solo-1-1").is_none());
        assert!(window.try_find("roi-solo-1-2").is_none());
        let target = view.rois[1].id.clone();
        desktop.update(cx, |view, cx| {
            // 来源不再存在或仍在加载时，旧右键回调不得生成其它结构。
            view.generate_roi_3d(
                &RoiId {
                    struct_uid: "stale-structure".into(),
                    number: target.number,
                },
                cx,
            );
            assert_eq!(view.selected_roi.as_ref(), Some(&target));
            view.loading = true;
            let other = view.rois[0].id.clone();
            view.generate_roi_3d(&other, cx);
            assert_eq!(view.selected_roi.as_ref(), Some(&target));
            view.loading = false;
            view.generate_roi_3d(&target, cx);
            assert!(view.rois.iter().all(|roi| roi.visible[1]));
            assert_eq!(view.camera.yaw, 0.4);
            assert!(view.requests.is_current(5, &ticket));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_show_computes_and_displays_independently_of_image_sidebar(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    let step_ticket = cx
        .update_window(handle, |_, window, cx| {
            let ticket = desktop.update(cx, |view, cx| {
                view.workspace.set_layout(Mode::Dvh);
                view.workspace
                    .set_analysis_mode(crate::workspace::AnalysisMode::Statistics);
                view.workspace.sidebar_tab = SidebarTab::DisplaySet;
                assert_eq!(view.step_input.read(cx).value().as_str(), "0.01");
                let ticket = view.requests.start(5);
                cx.notify();
                ticket
            });
            window.render_frame(cx);
            assert!(window.find("statistics-table").visible());
            assert_eq!(window.find("stats-show-0").checked(), Some(false));
            assert!(window.try_find("stats-calc-0").is_none());
            assert!(window.try_find("stats-calc-all").is_none());
            window.click("stats-show-0", cx);
            assert!(desktop.read(cx).rois[0].dvh_selected);
            assert!(desktop.read(cx).rois[0].visible[2]);
            assert!(!desktop.read(cx).rois[0].visible[0]);
            assert!(!desktop.read(cx).requests.is_current(5, &ticket));
            assert_eq!(
                desktop.read(cx).dvh_batch_ids,
                vec![desktop.read(cx).rois[0].id.clone()]
            );
            assert_eq!(desktop.read(cx).dvh_batch_state, "失败");
            assert!(window.try_find("compute").is_none());
            let step_ticket = desktop.update(cx, |view, _| view.requests.start(5));
            desktop.update(cx, |view, cx| {
                view.step_input.update(cx, |input, cx| {
                    input.set_value("2", window, cx);
                    cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                        secondary: false,
                        shift: false,
                    });
                });
            });
            step_ticket
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!desktop.read(cx).requests.is_current(5, &step_ticket));
        assert_eq!(
            desktop.read(cx).dvh_batch_ids,
            vec![desktop.read(cx).rois[0].id.clone()]
        );
        window.click("roi-0-0", cx);
        assert!(desktop.read(cx).rois[0].visible[2]);
        window.click("stats-show-0", cx);
        assert_eq!(window.find("stats-show-0").checked(), Some(false));
        assert!(!desktop.read(cx).rois[0].dvh_selected);
        assert!(desktop.read(cx).rois[0].visible[0]);
        assert!(window.find("stats-roi-0").visible());
        window.click("stats-show-all", cx);
        assert!(
            desktop
                .read(cx)
                .rois
                .iter()
                .all(|roi| roi.visible[2] && roi.dvh_selected)
        );
        window.click("stats-show-all", cx);
        let view = desktop.read(cx);
        assert!(
            view.rois
                .iter()
                .all(|roi| !roi.visible[2] && !roi.dvh_selected)
        );
        assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
        assert!(!view.computing_dvh && view.dvh_batch_ids.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_sorting_preserves_stats_tickets_and_checkbox_identity(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        let (ids, ticket, curves, metadata) = desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::Dvh);
            view.workspace
                .set_analysis_mode(crate::workspace::AnalysisMode::Statistics);
            view.rois[0].name = "zeta".into();
            view.rois[1].name = "Alpha".into();
            view.rois[1].visible[2] = true;
            view.rois[1].dvh_selected = true;
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            rtview_core::compute_dvh(
                view.data.as_ref().unwrap(),
                &ids,
                1.,
                &AtomicBool::new(false),
                |curve| {
                    view.curves.push(curve);
                },
            )
            .unwrap();
            view.dvh_cache.get_mut().curves_reset();
            let ticket = view.requests.start(5);
            cx.notify();
            (ids, ticket, view.curves.clone(), view.dvh_metadata.clone())
        });
        window.render_frame(cx);
        window.click("stats-name-sort", cx);
        assert_eq!(
            desktop
                .read(cx)
                .dvh_rows()
                .iter()
                .map(|row| &row.id)
                .collect::<Vec<_>>(),
            vec![&ids[1], &ids[0]]
        );
        window.click("stats-name-sort", cx);
        assert_eq!(
            desktop
                .read(cx)
                .dvh_rows()
                .iter()
                .map(|row| &row.id)
                .collect::<Vec<_>>(),
            vec![&ids[0], &ids[1]]
        );
        window.click("stats-selected-first", cx);
        let rows = desktop.read(cx).dvh_rows();
        assert_eq!(
            rows.iter().map(|row| &row.id).collect::<Vec<_>>(),
            vec![&ids[1], &ids[0]]
        );
        assert_eq!(rows[0].stats, Some(rtview_core::statistics(&curves[1])));
        assert!(
            window.find("stats-roi-1").bounds().origin.y
                < window.find("stats-roi-0").bounds().origin.y
        );
        assert_eq!(desktop.read(cx).curves, curves);
        assert_eq!(desktop.read(cx).dvh_metadata, metadata);
        assert!(desktop.read(cx).requests.is_current(5, &ticket));
        window.click("stats-show-0", cx);
        assert!(desktop.read(cx).rois[0].visible[2] && desktop.read(cx).rois[0].dvh_selected);
        assert_eq!(desktop.read(cx).dvh_batch_ids, ids);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_table_headers_and_controls_stay_fixed_while_body_scrolls(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.simulate_window_resize(handle, size(px(1000.), px(700.)));
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::Dvh);
            view.workspace
                .set_analysis_mode(crate::workspace::AnalysisMode::Statistics);
            let struct_uid = view.rois[0].id.struct_uid.clone();
            for number in 1000..1040 {
                view.rois.push(RoiView {
                    id: RoiId {
                        struct_uid: struct_uid.clone(),
                        number,
                    },
                    name: format!("Long synthetic ROI name {number}"),
                    color: [120, 160, 200],
                    visible: [false; 3],
                    dvh_selected: false,
                    picker: None,
                });
            }
            cx.notify();
        });
        window.render_frame(cx);
        let header = window.find("stats-controls-header").bounds();
        let metric_header = window.find("stats-metrics-header").bounds();
        let first = window.find("stats-roi-0").bounds();
        window.scroll(
            "stats-control-rows",
            ScrollDelta::Pixels(point(px(0.), px(-400.))),
            cx,
        );
        assert_eq!(window.find("stats-controls-header").bounds(), header);
        assert_eq!(window.find("stats-metrics-header").bounds(), metric_header);
        assert!(window.find("stats-roi-0").bounds().origin.y < first.origin.y);
        assert!(desktop.read(cx).stats_scroll.offset().y < px(0.));
        let y = desktop.read(cx).stats_scroll.offset().y;
        window.scroll(
            "stats-metric-rows",
            ScrollDelta::Pixels(point(px(0.), px(-80.))),
            cx,
        );
        assert!(desktop.read(cx).stats_scroll.offset().y < y);
        window.scroll(
            "stats-metrics-scroll",
            ScrollDelta::Pixels(point(px(-200.), px(0.))),
            cx,
        );
        assert_eq!(window.find("stats-controls-header").bounds(), header);
        assert!(window.find("stats-metrics-header").bounds().origin.x < metric_header.origin.x);
        assert_eq!(desktop.read(cx).dvh_rows().len(), 42);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ui_polish_roi_names_only_disambiguate_duplicates_and_keep_original_identity(
    cx: &mut TestAppContext,
) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, _| {
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            view.rois[0].name = "Lung".into();
            view.rois[1].name = "Kidney".into();
            assert_eq!(view.roi_labels()[&ids[0]], "Lung");
            assert_eq!(view.roi_labels()[&ids[1]], "Kidney");
            view.rois[1].name = "Lung".into();
            view.roi_explorer.query = format!("#{}", ids[0].number);
            assert!(view.roi_explorer.matches(&ids[0], &view.rois[0].name));
            assert!(!view.roi_explorer.matches(&ids[1], &view.rois[1].name));
            let rows = view.dvh_rows();
            for (index, id) in ids.iter().enumerate() {
                let expected = format!("Lung · #{}", id.number);
                assert_eq!(view.roi_labels()[id], expected);
                assert_eq!(rows[index].display_name, expected);
                assert_eq!(rows[index].name, "Lung");
                assert_eq!(&rows[index].id, id);
            }
            view.rois[1].name = "  ".into();
            for lang in [Lang::Cn, Lang::En] {
                view.lang = lang;
                let label = format!("{} · #{}", strings(lang).text("未命名结构"), ids[1].number);
                assert_eq!(view.roi_labels()[&ids[1]], label);
                let details = view.roi_details(&ids[0], &view.rois[0].name);
                assert!(details.contains("Lung") && details.contains(&ids[0].number.to_string()));
            }
            assert_eq!(view.dvh_rows()[1].name, "  ");
            view.rois[1].name = "ROI_2".into();
            assert_eq!(view.roi_labels()[&ids[1]], "ROI_2");
            assert!(
                view.rois
                    .iter()
                    .all(|roi| roi.visible == [false; 3] && !roi.dvh_selected)
            );
            assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn ui_polish_toolbar_groups_and_window_enter(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        assert!(window.try_find("wl-apply").is_none());
        let actions = ["import", "close", "select", "zoom", "pan", "window"]
            .map(|id| window.find(id).bounds().origin.x);
        assert!(actions.windows(2).all(|pair| pair[0] < pair[1]));
        for (group, ids) in [
            ("toolbar-file", vec!["import", "close"]),
            ("toolbar-tools", vec!["select", "zoom", "pan"]),
            (
                "toolbar-window",
                vec!["window", "Head", "Abdomen", "Lung", "Bone"],
            ),
        ] {
            let bounds = window.find(group).bounds();
            for id in ids {
                let child = window.find(id).bounds();
                assert!(child.origin.x >= bounds.origin.x && child.right() <= bounds.right());
            }
        }
        desktop.update(cx, |view, cx| {
            view.menu_command(crate::menus::MenuCommand::ViewDvh, window, cx);
        });
        assert_eq!(desktop.read(cx).workspace.layout, Mode::Dvh);
        desktop.update(cx, |view, cx| {
            view.menu_command(crate::menus::MenuCommand::View2D, window, cx);
        });
        assert_eq!(desktop.read(cx).workspace.layout, Mode::ImageStack);
        window.click("zoom", cx);
        assert!(desktop.read(cx).tool == super::Tool::Zoom);
        window.click("pan", cx);
        assert!(desktop.read(cx).tool == super::Tool::Pan);
        window.click("select", cx);
        assert!(desktop.read(cx).tool == super::Tool::Select);
        desktop.update(cx, |view, cx| {
            view.width_input
                .update(cx, |input, cx| input.set_value("420", window, cx));
            view.center_input.update(cx, |input, cx| {
                input.set_value("65", window, cx);
                cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                });
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        let view = desktop.read(cx);
        assert_eq!(view.center, 65.);
        assert_eq!(view.width, 420.);
    })
    .unwrap();
}

#[gpui_kit::test]
fn roi_selection_keeps_tools_in_context_menu(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        let ticket = desktop.update(cx, |view, cx| {
            view.workspace
                .select(crate::workspace::WorkspaceTab::Structures);
            view.workspace.sidebar_tab = SidebarTab::DisplaySet;
            view.selected_roi = None;
            cx.notify();
            view.requests.start(5)
        });
        window.render_frame(cx);
        assert!(window.try_find("roi-solo-0-0").is_none());
        assert!(window.try_find("roi-locate-1").is_none());
        window.click("roi-select-0", cx);
        assert!(window.try_find("roi-solo-0-0").is_none());
        assert!(window.try_find("roi-solo-1-0").is_none());
        window.click("roi-select-1", cx);
        assert!(window.try_find("roi-solo-0-0").is_none());
        assert!(window.try_find("roi-locate-1").is_none());
        let view = desktop.read(cx);
        assert_eq!(view.selected_roi.as_ref(), Some(&view.rois[1].id));
        assert!(
            view.rois
                .iter()
                .all(|roi| roi.visible == [false; 3] && !roi.dvh_selected)
        );
        assert!(view.requests.is_current(5, &ticket));
        assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
        window.right_click("roi-select-0", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
        window.within("popup-menu").click(1usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let view = desktop.read(cx);
        assert_eq!(view.selected_roi.as_ref(), Some(&view.rois[0].id));
        assert!(view.rois[0].visible[0]);
        assert!(view.rois[1..].iter().all(|roi| !roi.visible[0]));
        window.right_click("roi-select-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // 菜单项顺序：显示 3D / 2D Solo / 定位 / 重命名 / 分隔线 / 修改颜色。
        window.within("popup-menu").click(5usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("roi-color-1").visible());
        let view = desktop.read(cx);
        assert_eq!(view.selected_roi.as_ref(), Some(&view.rois[1].id));
    })
    .unwrap();
}

#[gpui_kit::test]
fn ui_polish_analysis_uses_one_tab_set_and_restores_wide_split(cx: &mut TestAppContext) {
    use crate::workspace::{AnalysisMode, AnalysisPane};
    let (handle, desktop) = setup_sidebar(cx, true);
    let ticket = cx.update(|cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::Dvh);
            view.workspace.sidebar_open = false;
            cx.notify();
            view.requests.start(5)
        })
    });
    cx.simulate_window_resize(handle, size(px(800.), px(600.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("analysis-both-tab").is_none());
        assert!(window.try_find("analysis-narrow-curves").is_none());
        assert!(window.try_find("analysis-narrow-stats").is_none());
        window.click("analysis-stats-tab", cx);
        assert_eq!(
            desktop.read(cx).workspace.analysis_mode,
            AnalysisMode::SideBySide
        );
        assert_eq!(
            desktop.read(cx).workspace.analysis_fallback,
            AnalysisPane::Statistics
        );
        assert!(window.find("statistics-table").visible());
        assert!(window.find("stats-definition").visible());
        window.click("analysis-max-stats", cx);
        assert_eq!(
            desktop.read(cx).workspace.analysis_maximized,
            Some(AnalysisPane::Statistics)
        );
        window.click("analysis-max-stats", cx);
        assert!(desktop.read(cx).workspace.analysis_maximized.is_none());
    })
    .unwrap();
    cx.simulate_window_resize(handle, size(px(1440.), px(900.)));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.find("analysis-both-tab").visible());
        assert!(window.find("statistics-table").visible());
        let plot = desktop.read(cx).plot_bounds;
        assert!(plot[2] > 100. && plot[3] > 20., "{plot:?}");
    })
    .unwrap();
    cx.simulate_window_resize(handle, size(px(800.), px(600.)));
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.lang = Lang::En;
            cx.notify();
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.find("statistics-table").visible());
        assert!(window.try_find("analysis-both-tab").is_none());
        window.click("analysis-curves-tab", cx);
        let view = desktop.read(cx);
        assert_eq!(view.workspace.analysis_fallback, AnalysisPane::Curves);
        let plot = view.plot_bounds;
        assert!(
            plot[2] > 100. && plot[3] > 20. && plot[1] + plot[3] <= 600.,
            "{plot:?}"
        );
        assert!(view.requests.is_current(5, &ticket));
        assert!(view.rois.iter().all(|roi| !roi.dvh_selected));
        assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dose_radios_only_change_units_and_module_panel_keeps_unsubmitted_draft(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.inspector_open = true;
            // 仅展开本测试涉及的模块，保证 wash 区段在滚动区可视范围内。
            view.module_prefs.open = std::collections::BTreeSet::from([
                crate::modules::Module::Isodose,
                crate::modules::Module::Wash,
            ]);
            cx.notify();
        });
        window.render_frame(cx);
        let (key, tickets) = desktop.update(cx, |view, _| {
            (
                view.doses.percentages_key(),
                (0..10)
                    .map(|lane| view.requests.start(lane))
                    .collect::<Vec<_>>(),
            )
        });
        window.click("isodose-absolute", cx);
        assert!(desktop.read(cx).doses.absolute);
        assert_eq!(window.find("isodose-absolute").checked(), Some(true));
        window.click("isodose-relative", cx);
        assert!(!desktop.read(cx).doses.absolute);
        assert_eq!(desktop.read(cx).doses.percentages_key(), key);
        for (lane, ticket) in tickets.iter().enumerate() {
            assert!(desktop.read(cx).requests.is_current(lane, ticket));
        }
        for index in 0..7 {
            assert_eq!(window.find(format!("dose-{index}")).checked(), Some(true));
            assert!(window.try_find(format!("dose-apply-{index}")).is_none());
        }
        window.click("dose-0", cx);
        assert_eq!(window.find("dose-0").checked(), Some(false));
        assert!(
            desktop.read(cx).doses.visible[1..]
                .iter()
                .all(|visible| *visible)
        );
        window.click("dose-all", cx);
        assert!(
            desktop
                .read(cx)
                .doses
                .visible
                .iter()
                .all(|visible| *visible)
        );
        let display_key = desktop.update(cx, |view, cx| {
            view.dose_inputs[0].update(cx, |input, cx| input.set_value("37.5", window, cx));
            view.dose_display_key
        });
        window.render_frame(cx);
        let view = desktop.read(cx);
        assert_eq!(view.dose_inputs[0].read(cx).value().as_str(), "37.5");
        assert_eq!(view.dose_display_key, display_key);
        assert_eq!(view.doses.percentages_key(), key);
        assert!(window.find("color-wash-opacity").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn dose_without_grid_disables_absolute_unit_and_keeps_relative_available(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, false);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.inspector_open = true;
            view.module_prefs.open = std::collections::BTreeSet::from([
                crate::modules::Module::Isodose,
                crate::modules::Module::Wash,
            ]);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(window.find("isodose-absolute").checked(), Some(false));
        assert_eq!(window.find("isodose-relative").checked(), Some(true));
        // 当前 Radio 未暴露 disabled 语义，用实际点击验证禁用行为。
        window.click("isodose-absolute", cx);
        assert!(!desktop.read(cx).doses.absolute);
        window.click("isodose-relative", cx);
        assert_eq!(window.find("isodose-relative").checked(), Some(true));
        assert!(window.find("color-wash-opacity").visible());
        for index in 0..7 {
            assert!(window.find(format!("dose-{index}")).visible());
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn data_tree_flat_modality_rows_keep_legacy_ids_and_loaded_indicators(cx: &mut TestAppContext) {
    let (handle, _desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, _cx| {
        // 根行与 CT 行保留旧 id；各 modality 首行获得各自区段 id。
        for id in [
            "patient-info",
            "patient-ct",
            "patient-plan",
            "patient-dose",
            "patient-rs",
        ] {
            assert!(window.find(id).visible(), "{id} missing");
        }
        // 分组顺序：ct < rs < dose < plan。
        let ys = ["patient-ct", "patient-rs", "patient-dose", "patient-plan"]
            .map(|id| window.find(id).bounds().origin.y);
        assert!(ys.windows(2).all(|pair| pair[0] < pair[1]), "{ys:?}");
        // 已加载 RS 行可展开且默认展开：ROI 工具栏与表格可见。
        assert!(window.find("tree-expand-RTSTRUCT:demo.struct").visible());
        assert!(window.find("roi-toolbar").visible());
        assert!(window.find("roi-tree").visible());
        // demo 对象全部已加载：对象行复选框为选中态。
        for key in [
            "RTPLAN:demo.plan",
            "RTDOSE:demo.dose",
            "RTSTRUCT:demo.struct",
        ] {
            assert_eq!(
                window.find(format!("tree-select-{key}")).checked(),
                Some(true),
                "{key} should be checked"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn data_tree_object_checkbox_selects_rt_object_without_panic(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        // pool 已关闭：select_rt 同步 Rejected，仅验证回调路径不 panic 且状态回落。
        window.click("tree-select-RTPLAN:demo.plan", cx);
        assert!(!desktop.read(cx).loading);
        window.click("tree-select-RTSTRUCT:demo.struct", cx);
        assert!(!desktop.read(cx).loading);
        // 勾选态由加载目标决定；点击已加载对象不改变状态。
        assert_eq!(
            window.find("tree-select-RTPLAN:demo.plan").checked(),
            Some(true)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn data_tree_keyboard_navigation_steps_and_toggles_rows(cx: &mut TestAppContext) {
    use crate::display_tree::{TreeDirection, TreeEvent};
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        // 键上下文绑定的分发依赖渲染期上下文栈，测试环境不激活；
        // 此处直接驱动树事件单点入口（与按键 on_action 同路径）验证导航逻辑。
        // 点击 RS 行标签：激活并设置树焦点（select_rt 在 pool 关闭时 Rejected，不 panic）。
        window.click("tree-label-RTSTRUCT:demo.struct", cx);
        assert_eq!(
            desktop.read(cx).tree_focus.as_deref(),
            Some("RTSTRUCT:demo.struct")
        );
        // Up 步进到 RS 分组行（可见行序：patient < group-ct < ct < group-rs < RTSTRUCT）。
        desktop.update(cx, |view, cx| {
            view.apply_tree_event(TreeEvent::Move(TreeDirection::Up), cx);
        });
        assert_eq!(desktop.read(cx).tree_focus.as_deref(), Some("group-rs"));
        // Left 收起已展开的 RS 分组。
        desktop.update(cx, |view, cx| {
            view.apply_tree_event(TreeEvent::Move(TreeDirection::Left), cx);
        });
        assert!(desktop.read(cx).display_collapsed.contains("data:group-rs"));
        // 再次 Left 上移到父级根节点。
        desktop.update(cx, |view, cx| {
            view.apply_tree_event(TreeEvent::Move(TreeDirection::Left), cx);
        });
        assert_eq!(desktop.read(cx).tree_focus.as_deref(), Some("patient"));
        // Right 展开根节点并移到首个子级分组 CT（RS 分组保持收起）。
        desktop.update(cx, |view, cx| {
            view.apply_tree_event(TreeEvent::Move(TreeDirection::Right), cx);
        });
        assert_eq!(desktop.read(cx).tree_focus.as_deref(), Some("group-ct"));
        // Down 按可见行步进（RS 分组收起时：ct < group-rs < group-rd < RTDOSE）。
        for _ in 0..4 {
            desktop.update(cx, |view, cx| {
                view.apply_tree_event(TreeEvent::Move(TreeDirection::Down), cx);
            });
        }
        assert_eq!(
            desktop.read(cx).tree_focus.as_deref(),
            Some("RTDOSE:demo.dose")
        );
        // Enter（Activate）当前行：对象行重新加载对应 RT 对象（Rejected 不 panic）。
        desktop.update(cx, |view, cx| {
            let key = view.tree_focus.clone().unwrap();
            view.apply_tree_event(TreeEvent::Activate(key), cx);
        });
        assert_eq!(
            desktop.read(cx).tree_focus.as_deref(),
            Some("RTDOSE:demo.dose")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn roi_toolbar_duplicate_and_delete_edit_memory_working_copy(cx: &mut TestAppContext) {
    let (handle, desktop) = setup_sidebar(cx, true);
    cx.update_window(handle, |_, window, cx| {
        // 选择首个 ROI，启用复制/删除按钮。
        if !window.find("roi-select-0").visible() {
            window.scroll("sidebar", ScrollDelta::Pixels(point(px(0.), px(-200.))), cx);
        }
        window.click("roi-select-0", cx);
        assert!(desktop.read(cx).selected_roi.is_some());
        let before = desktop.read(cx).rois.len();
        // 复制：续编号追加新 ROI；session 工作副本同步；仅内存不落盘。
        window.click("roi-copy", cx);
        assert_eq!(desktop.read(cx).rois.len(), before + 1);
        assert!(
            desktop
                .read(cx)
                .rois
                .last()
                .is_some_and(|roi| roi.name.ends_with("(copy)"))
        );
        assert_eq!(
            desktop
                .read(cx)
                .session
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .snapshot()
                .rois
                .len(),
            before + 1
        );
        // 删除：移除当前选中（新复制）的 ROI。
        window.click("roi-del", cx);
        assert_eq!(desktop.read(cx).rois.len(), before);
        assert_eq!(
            desktop
                .read(cx)
                .session
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .snapshot()
                .rois
                .len(),
            before
        );
        // 删除选中项后选择清空，复制/删除按钮回到禁用。
        assert!(desktop.read(cx).selected_roi.is_none());
    })
    .unwrap();
}
