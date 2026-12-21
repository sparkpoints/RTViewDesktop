use super::{Desktop, Event, Mode, loaded};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Entity, Point, TestAppContext, WindowBounds,
    WindowOptions, px, size,
};
use rtview_core::{StudySession, compute_dvh};
use std::sync::atomic::AtomicBool;

#[path = "slice_update_tests.rs"]
mod slice_updates;

fn setup(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Desktop>) {
    cx.update(|cx| {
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
    })
}

fn run_menu(
    desktop: &Entity<Desktop>,
    command: crate::menus::MenuCommand,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    desktop.update(cx, |view, cx| view.menu_command(command, window, cx));
    window.render_frame(cx);
}

fn select_workspace(
    desktop: &Entity<Desktop>,
    tab: crate::workspace::WorkspaceTab,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    use crate::{menus::MenuCommand, workspace::WorkspaceTab};
    run_menu(
        desktop,
        match tab {
            WorkspaceTab::Structures => MenuCommand::WorkspaceStructures,
            WorkspaceTab::Dose => MenuCommand::WorkspaceDose,
            WorkspaceTab::ThreeD => MenuCommand::WorkspaceThreeD,
            WorkspaceTab::Sfrt => MenuCommand::WorkspaceSfrt,
        },
        window,
        cx,
    );
}

/// 真实数据集加载分段测量（不依赖窗口，release 下运行才有意义）。
///
/// ```bash
/// RTVIEW_TEST_DATA=/path/to/dicom RTVIEW_TIMING=1 \
///   cargo test --release -p rtview-desktop -- --ignored measure_real_load --nocapture
/// ```
/// 目录由环境变量指定，仓库中不保存任何患者数据路径或标识。
#[test]
#[ignore = "需要 RTVIEW_TEST_DATA 指向本地真实 DICOM 目录"]
fn measure_real_load() {
    let folder = std::env::var("RTVIEW_TEST_DATA")
        .expect("显式设置 RTVIEW_TEST_DATA 后才能运行测量，未配置不代表已测");
    assert!(std::path::Path::new(&folder).is_dir(), "测试输入不是目录");
    let cancel = AtomicBool::new(false);
    let start = std::time::Instant::now();
    let session = StudySession::load_with_cancel(&folder, &cancel).expect("加载会话");
    let parsed = start.elapsed().as_millis();
    let start = std::time::Instant::now();
    let study = loaded(session, &cancel).expect("构建 Loaded");
    let meshed = start.elapsed().as_millis();
    // 只输出耗时：不打印任何数据维度、数量或内容。
    eprintln!("[timing] ui_session_load: {parsed} ms");
    eprintln!("[timing] ui_loaded_total: {meshed} ms");
    std::hint::black_box(&study);
}

fn inject_demo(handle: AnyWindowHandle, desktop: &Entity<Desktop>, cx: &mut TestAppContext) {
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            // 任务调度有独立线程测试；此处确定性注入结果，专测真实渲染和输入回调。
            view.pool.close();
            let ticket = view.requests.start(0);
            let study = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
            view.receive(Event::Loaded(ticket, Ok(study)), cx);
            // 交互用例显式启用 ROI；生产加载默认全部隐藏。
            for roi in &mut view.rois {
                roi.visible = [true; 3];
            }
            view.sync_viewer_demand(false);
        })
    })
    .unwrap();
}

fn trace_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "rtview-app-trace-{}-{}.jsonl",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ))
}

fn finish_trace(view: &mut Desktop) {
    view.requests.cancel_all();
    view.requests.trace_recorder().seal();
    view.requests = crate::tasks::RequestTracker::new(6);
}

fn trace_text(path: &std::path::Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(text.contains("\"footer\":true"));
    assert!(text.contains("\"overflow\":0"));
    text
}

#[gpui_kit::test]
fn close_patient_retires_study_and_rejects_every_stale_lane(cx: &mut TestAppContext) {
    use super::{ProjectionResult, SliceFrame, TaskFailure, TaskKind};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.clone().unwrap();
            let mut curves = Vec::new();
            compute_dvh(
                &data,
                &[view.rois[0].id.clone()],
                1.,
                &AtomicBool::new(false),
                |curve| curves.push(curve),
            )
            .unwrap();
            view.curves = curves.clone();
            set_demo_dvh_metadata(view, 1.);
            view.show_stats(cx);
            let stats_window = view.stats_window;
            let geometry = Arc::new(
                rtview_core::compute_slice(
                    &data,
                    &rtview_core::SliceRequest {
                        orientation: rtview_core::Orientation::Axial,
                        slice_index: view.voxel[2],
                        window_center: view.center,
                        window_width: view.width,
                        visible_rois: vec![],
                        dose_percentages: vec![],
                    },
                    &AtomicBool::new(false),
                )
                .unwrap(),
            );
            let frame = Arc::new(SliceFrame {
                image: Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
                geometry,
                key: view.slice_key(0).unwrap(),
            });
            view.frames[0] = Some(frame.clone());
            let old_cache = view.cache.clone();
            let tickets: Vec<_> = (0..6).map(|lane| view.requests.start(lane)).collect();
            view.loading = true;
            view.computing_dvh = true;
            view.exporting = true;
            view.selected_roi = Some(view.rois[0].id.clone());
            view.set_initial_language(crate::lang::Lang::En);
            let workspace = (
                view.workspace.tab,
                view.workspace.layout,
                view.workspace.sidebar_tab,
            );
            assert!(view.menu_state().closable);
            assert!(view.menu_state().cancellable);
            view.close_patient(window, cx);
            assert!(view.session.is_none() && view.data.is_none());
            assert!(view.rois.is_empty() && view.objects.is_empty() && view.curves.is_empty());
            assert!(view.frames.iter().all(Option::is_none));
            assert!(view.requested_frames.iter().all(Option::is_none));
            assert!(
                view.projected.is_empty() && view.meshes.is_empty() && view.mesh_bounds.is_empty()
            );
            assert!(
                view.spatial_focus.is_none()
                    && view.cursor_patient.is_none()
                    && view.selected_roi.is_none()
            );
            assert!(view.dvh_metadata.is_none() && view.export_snapshot().0.is_none());
            assert!(!view.loading && !view.computing_dvh && view.exporting);
            assert_eq!(view.stats_window, stats_window);
            assert_eq!(view.lang, crate::lang::Lang::En);
            assert_eq!(
                (
                    view.workspace.tab,
                    view.workspace.layout,
                    view.workspace.sidebar_tab
                ),
                workspace
            );
            assert!(!Arc::ptr_eq(&old_cache, &view.cache));
            // 模拟忽略取消的旧 worker 继续写其缓存，也不会污染关闭后的缓存。
            old_cache
                .lock()
                .unwrap()
                .images
                .insert(frame.key.clone(), frame.clone(), 4);
            assert_eq!(view.cache.lock().unwrap().images.used_bytes(), 0);
            let status = view.status.clone();
            view.receive(
                Event::Loaded(
                    tickets[0].clone(),
                    loaded(StudySession::demo(), &AtomicBool::new(false)),
                ),
                cx,
            );
            for axis in 0..3 {
                view.receive(
                    Event::Slice(axis, tickets[axis + 1].clone(), Ok(frame.clone()), 0),
                    cx,
                );
            }
            view.receive(
                Event::Projection(
                    tickets[4].clone(),
                    Ok(ProjectionResult {
                        projected: vec![],
                        mesh_bounds: Default::default(),
                        bbox: None,
                    }),
                ),
                cx,
            );
            view.receive(
                Event::Curve(
                    tickets[5].clone(),
                    curves.remove(0),
                    data.content_revision.clone(),
                ),
                cx,
            );
            view.receive(Event::DvhDone(tickets[5].clone(), Ok(()), 0), cx);
            view.receive(
                Event::TaskFailed(TaskKind::Load, tickets[0].clone(), TaskFailure::Panicked),
                cx,
            );
            assert!(
                view.data.is_none()
                    && view.frames.iter().all(Option::is_none)
                    && view.curves.is_empty()
            );
            assert_eq!(view.status, status);
            assert!(!view.menu_state().closable && !view.menu_state().cancellable);
            assert!(!view.menu_state().fit_all && !view.menu_state().fit_selected);
            for (lane, ticket) in tickets.iter().enumerate() {
                assert!(!view.requests.is_current(lane, ticket));
            }
        })
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("demo").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn import_queue_and_stale_data_versions_are_handled(cx: &mut TestAppContext) {
    use super::{ImageKey, SliceFrame, WashFrame, WashKey};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            // P4-1：加载中入队，按序处理。
            view.loading = true;
            view.request_load("folder-b".into(), cx);
            view.request_load("folder-c".into(), cx);
            assert_eq!(view.pending_loads.len(), 2);
            assert_eq!(view.pending_loads[0], "folder-b");
            assert_eq!(view.pending_loads[1], "folder-c");
            // 当前加载完成 → 出队下一个（线程池已关闭，加载立即被拒绝，队列保留其余）。
            let ticket = view.requests.start(0);
            view.receive(
                Event::Loaded(
                    ticket,
                    loaded(StudySession::demo(), &AtomicBool::new(false)),
                ),
                cx,
            );
            assert_eq!(view.pending_loads.len(), 1);
            assert_eq!(view.pending_loads[0], "folder-c");
            // 取消清空队列。
            view.cancel(cx);
            assert!(view.pending_loads.is_empty());
            // 非加载状态导入立即开始，不入队。
            view.request_load("folder-d".into(), cx);
            assert!(view.pending_loads.is_empty() && !view.loading);

            // P4-2：数据版本不一致的结果静默丢弃（即使票据当前）。
            let revision = view.data.as_ref().unwrap().content_revision.clone();
            let key = view.slice_key(0).unwrap();
            let geometry = Arc::new(
                rtview_core::compute_slice(
                    view.data.as_ref().unwrap(),
                    &rtview_core::SliceRequest {
                        orientation: rtview_core::Orientation::Axial,
                        slice_index: view.voxel[2],
                        window_center: view.center,
                        window_width: view.width,
                        visible_rois: vec![],
                        dose_percentages: vec![],
                    },
                    &AtomicBool::new(false),
                )
                .unwrap(),
            );
            let valid = Arc::new(SliceFrame {
                image: Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
                geometry: geometry.clone(),
                key: key.clone(),
            });
            view.frames[0] = Some(valid.clone());
            let stale_frame = Arc::new(SliceFrame {
                image: Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
                geometry,
                key: ImageKey {
                    data_revision: "stale-revision".into(),
                    ..key
                },
            });
            let slice_ticket = view.requests.start(1);
            view.receive(Event::Slice(0, slice_ticket, Ok(stale_frame), 0), cx);
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &valid));
            // 色洗：版本不一致丢弃。
            let valid_wash = Arc::new(WashFrame {
                key: WashKey {
                    data_revision: revision.clone(),
                    axis: 0,
                    index: 0,
                    levels: [0; 7],
                    visible: [false; 7],
                },
                image: Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
            });
            view.wash_frames[0] = Some(valid_wash.clone());
            let stale_wash = Arc::new(WashFrame {
                key: WashKey {
                    data_revision: "stale-revision".into(),
                    ..valid_wash.key.clone()
                },
                image: Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(1, 1),
                )])),
            });
            let wash_ticket = view.requests.start(7);
            view.receive(Event::Wash(0, wash_ticket, Ok(stale_wash)), cx);
            assert!(Arc::ptr_eq(
                view.wash_frames[0].as_ref().unwrap(),
                &valid_wash
            ));
            // DVH 曲线：版本不一致丢弃，一致时接受。
            let curves = demo_dvh_curves(view);
            let dvh_ticket = view.requests.start(5);
            view.computing_dvh = true;
            view.receive(
                Event::Curve(
                    dvh_ticket.clone(),
                    curves[0].clone(),
                    "stale-revision".into(),
                ),
                cx,
            );
            assert!(view.curves.is_empty());
            view.receive(Event::Curve(dvh_ticket, curves[0].clone(), revision), cx);
            assert_eq!(view.curves, vec![curves[0].clone()]);
        })
    })
    .unwrap();
}

/// P4-3：患者列表——异 store 导入追加条目、同 store 就地更新、
/// 点击列表项切换当前患者、关闭最后一个患者走全清流程。
#[gpui_kit::test]
fn patient_list_switch_and_close_routes_sessions(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            // 异 store → 追加新患者条目并置为当前。
            let ticket = view.requests.start(0);
            let study = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
            view.receive(Event::Loaded(ticket, Ok(study)), cx);
            assert_eq!(view.patients.len(), 2);
            assert_eq!(view.current, Some(1));
            // 同 store 重复导入 → 就地更新，列表长度不变。
            let session = view.session.clone().unwrap();
            let study = super::selected_study(
                &session,
                &rtview_core::RtSelection::default(),
                &AtomicBool::new(false),
            )
            .unwrap();
            let ticket = view.requests.start(0);
            view.receive(Event::Loaded(ticket, Ok(study)), cx);
            assert_eq!(view.patients.len(), 2);
            assert_eq!(view.current, Some(1));
        });
        window.render_frame(cx);
        // 点击第一个患者的列表项切换当前患者。
        window.click("patient-switch-0", cx);
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).current, Some(0));
        assert_eq!(desktop.read(cx).patients.len(), 2);
        // 关闭非当前患者：仅移除条目，当前不受影响。
        window.click("patient-close-1", cx);
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).current, Some(0));
        assert_eq!(desktop.read(cx).patients.len(), 1);
        // 关闭最后一个患者：走全清流程。
        window.click("patient-close-0", cx);
        window.render_frame(cx);
        assert!(desktop.read(cx).patients.is_empty());
        assert!(desktop.read(cx).session.is_none() && desktop.read(cx).data.is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn native_menu_commands_route_to_main_desktop_from_stats_window(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update(|cx| crate::menus::install(&desktop, handle, cx));
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| view.show_stats(cx))
    })
    .unwrap();
    let stats = cx.update(|cx| desktop.read(cx).stats_window.unwrap());
    cx.update_window(stats, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        window.dispatch_action(Box::new(super::View3D), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(desktop.read(cx).workspace.layout, Mode::Wireframe));
    cx.update_window(stats, |_, window, cx| {
        window.dispatch_action(Box::new(super::WorkspaceDose), cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            desktop.read(cx).workspace.tab,
            crate::workspace::WorkspaceTab::Dose
        );
        assert_eq!(desktop.read(cx).workspace.layout, Mode::Dvh);
    });
    cx.update_window(stats, |_, window, cx| {
        window.dispatch_action(Box::new(super::View2DSingle), cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert_eq!(
            desktop.read(cx).workspace.tab,
            crate::workspace::WorkspaceTab::Dose
        );
        assert_eq!(desktop.read(cx).workspace.layout, Mode::ImageSingle);
    });
    cx.update_window(stats, |_, window, cx| {
        window.dispatch_action(Box::new(super::ClosePatient), cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        assert!(desktop.read(cx).data.is_none());
        assert_eq!(desktop.read(cx).stats_window, Some(stats));
    });
}

#[gpui_kit::test]
fn trace_loaded_commit_survives_generation_switch_and_stale_is_not_success(
    cx: &mut TestAppContext,
) {
    use crate::{tasks::RequestTracker, trace::TraceRecorder};
    let (handle, desktop) = setup(cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool.close();
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 200).unwrap());
            let ticket = view.requests.start(0);
            let study = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
            view.receive(Event::Loaded(ticket, Ok(study)), cx);
            let stale = view.requests.start(0);
            let active = view.requests.start(0);
            let status = view.status.clone();
            view.receive(
                Event::Loaded(
                    stale,
                    Err(rtview_core::CoreError::Load("private-error-text".into())),
                ),
                cx,
            );
            assert_eq!(view.status, status);
            view.receive(
                Event::Loaded(active, Err(rtview_core::CoreError::Cancelled)),
                cx,
            );
            let failed = view.requests.start(0);
            view.receive(
                Event::Loaded(
                    failed,
                    Err(rtview_core::CoreError::Load("private-error-text".into())),
                ),
                cx,
            );
            assert!(view.data.is_some());
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    let load: String = text
        .lines()
        .filter(|line| line.contains("\"lane\":0,"))
        .collect::<Vec<_>>()
        .join("\n");
    for outcome in ["committed", "superseded", "cancelled", "failed"] {
        assert_eq!(
            load.matches(&format!("\"outcome\":\"{outcome}\"")).count(),
            1
        );
    }
    assert_eq!(load.matches("\"stage\":\"commit\"").count(), 1);
    assert_eq!(load.matches("\"stage\":\"stale_result\"").count(), 1);
    assert!(!text.contains("private-error-text"));
}

#[gpui_kit::test]
fn trace_dvh_first_curve_is_once_and_done_controls_terminal(cx: &mut TestAppContext) {
    use crate::{tasks::RequestTracker, trace::TraceRecorder};
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 100).unwrap());
            let data = view.data.as_ref().unwrap();
            let revision = data.content_revision.clone();
            let ids: Vec<_> = view.rois.iter().map(|r| r.id.clone()).collect();
            let mut curves = Vec::new();
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                curves.push(curve)
            })
            .unwrap();
            let ticket = view.requests.start(5);
            view.receive(
                Event::Curve(ticket.clone(), curves[0].clone(), revision.clone()),
                cx,
            );
            view.receive(
                Event::Curve(ticket.clone(), curves[1].clone(), revision),
                cx,
            );
            assert_eq!(view.curves.len(), 2);
            view.receive(Event::DvhDone(ticket, Ok(()), 0), cx);
            let failed = view.requests.start(5);
            view.receive(
                Event::DvhDone(failed, Err(rtview_core::CoreError::Cancelled), 0),
                cx,
            );
            assert!(view.curves.is_empty());
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    assert_eq!(text.matches("\"stage\":\"first_curve\"").count(), 1);
    assert_eq!(text.matches("\"stage\":\"commit\"").count(), 1);
    assert_eq!(text.matches("\"outcome\":\"committed\"").count(), 1);
    assert_eq!(text.matches("\"outcome\":\"cancelled\"").count(), 1);
    assert!(
        text.find("\"stage\":\"first_curve\"").unwrap()
            < text.find("\"stage\":\"commit\"").unwrap()
    );
}

#[gpui_kit::test]
fn trace_image_cache_hit_commits_new_request_without_queue(cx: &mut TestAppContext) {
    use super::{ImageKey, ORIENTATIONS, SliceFrame};
    use crate::{tasks::RequestTracker, trace::TraceRecorder};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, _| {
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 100).unwrap());
            view.requests.advance_generation();
            let data = view.data.as_ref().unwrap();
            let geometry = Arc::new(
                rtview_core::compute_slice(
                    data,
                    &rtview_core::SliceRequest {
                        orientation: ORIENTATIONS[0],
                        slice_index: view.voxel[2],
                        window_center: view.center,
                        window_width: view.width,
                        visible_rois: vec![],
                        dose_percentages: vec![],
                    },
                    &AtomicBool::new(false),
                )
                .unwrap(),
            );
            let key = ImageKey {
                data_revision: data.content_revision.clone(),
                axis: 0,
                index: view.voxel[2],
                center: view.center.to_bits(),
                width: view.width.to_bits(),
                levels: view.doses.percentages_key(),
                visible_rois: view
                    .rois
                    .iter()
                    .filter(|roi| roi.visible[0])
                    .map(|roi| roi.id.clone())
                    .collect(),
            };
            let image = Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(geometry.width as u32, geometry.height as u32),
            )]));
            let frame = Arc::new(SliceFrame {
                image,
                geometry,
                key: key.clone(),
            });
            view.cache
                .lock()
                .unwrap()
                .images
                .insert(key, frame.clone(), 17);
            view.request_slice(0);
            view.request_slice(0);
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    assert_eq!(text.matches("\"stage\":\"request\"").count(), 2);
    assert_eq!(text.matches("\"stage\":\"image_hit\"").count(), 2);
    assert_eq!(
        text.matches("\"stage\":\"image_bytes\",\"outcome\":null,\"value\":17")
            .count(),
        2
    );
    assert_eq!(
        text.matches("\"stage\":\"geometry_bytes\",\"outcome\":null,\"value\":0")
            .count(),
        2
    );
    assert_eq!(text.matches("\"stage\":\"commit\"").count(), 2);
    assert_eq!(text.matches("\"outcome\":\"committed\"").count(), 2);
    for stage in ["enqueue", "start", "compute_done", "worker_done"] {
        assert!(!text.contains(&format!("\"stage\":\"{stage}\"")));
    }
}

#[gpui_kit::test]
fn trace_worker_cache_miss_then_geometry_hit_tracks_payload(cx: &mut TestAppContext) {
    use crate::{
        tasks::{CpuPool, RequestTracker},
        trace::TraceRecorder,
    };
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 200).unwrap());
            let (tx, rx) = async_channel::bounded(32);
            view.tx = tx;
            view.request_slice(0);
            view.receive(rx.recv_blocking().unwrap(), cx);
            let (first_image, first_geometry) = {
                let cache = view.cache.lock().unwrap();
                (cache.images.used_bytes(), cache.geometry.used_bytes())
            };
            assert!(first_image > 0 && first_geometry > 0);
            view.center += 1.;
            view.request_slice(0);
            view.receive(rx.recv_blocking().unwrap(), cx);
            let cache = view.cache.lock().unwrap();
            assert_eq!(cache.geometry.used_bytes(), first_geometry);
            assert_eq!(cache.images.used_bytes(), first_image * 2);
            drop(cache);
            view.pool.shutdown().recv_blocking().unwrap();
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    assert_eq!(text.matches("\"stage\":\"image_miss\"").count(), 2);
    assert_eq!(text.matches("\"stage\":\"geometry_miss\"").count(), 1);
    assert_eq!(text.matches("\"stage\":\"geometry_hit\"").count(), 1);
    assert_eq!(text.matches("\"outcome\":\"committed\"").count(), 2);
    assert!(text.contains("\"stage\":\"running\",\"outcome\":null,\"value\":0"));
    assert!(text.contains("\"stage\":\"running\",\"outcome\":null,\"value\":1"));
}

#[gpui_kit::test]
fn trace_smoke_repeats_use_same_session_cache_and_default_does_not_repeat(cx: &mut TestAppContext) {
    use crate::{
        tasks::{CpuPool, RequestTracker},
        trace::TraceRecorder,
    };
    let (handle, desktop) = setup(cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| assert!(!view.smoke_repeat_slices(cx)));
    })
    .unwrap();
    inject_demo(handle, &desktop, cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 3);
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 500).unwrap());
            let (tx, rx) = async_channel::bounded(32);
            view.tx = tx;
            assert!(!view.smoke_repeat_slices(cx));
            view.request_slices();
            for _ in 0..3 {
                view.receive(rx.recv_blocking().unwrap(), cx);
            }
            view.pool.shutdown().recv_blocking().unwrap();
            // 不调用 probe 就只有初始三请求；关池后 probe 仍可通过真实 image hit 完成。
            for _ in 0..3 {
                assert!(view.smoke_repeat_slices(cx));
            }
            assert_eq!(
                view.frames.iter().filter(|frame| frame.is_some()).count(),
                3
            );
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    assert_eq!(text.matches("\"stage\":\"image_miss\"").count(), 3);
    assert_eq!(text.matches("\"stage\":\"image_hit\"").count(), 9);
    assert_eq!(text.matches("\"stage\":\"start\"").count(), 3);
    assert_eq!(text.matches("\"outcome\":\"committed\"").count(), 12);
    assert!(!text.contains("\"outcome\":\"rejected\""));
}

#[gpui_kit::test]
fn trace_closed_result_channel_and_export_failure_are_not_success(cx: &mut TestAppContext) {
    use crate::{tasks::RequestTracker, trace::TraceRecorder};
    let (handle, desktop) = setup(cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool.close();
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 100).unwrap());
            let (tx, rx) = async_channel::bounded(1);
            rx.close();
            let dropped = view.requests.untracked_trace(6);
            super::send_result(
                &tx,
                Event::Exported(dropped, Err("private-error-text".into())),
            );
            let failed = view.requests.untracked_trace(6);
            view.receive(
                Event::Exported(failed, Err("private-error-text".into())),
                cx,
            );
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    assert_eq!(text.matches("\"outcome\":\"abandoned\"").count(), 1);
    assert_eq!(text.matches("\"outcome\":\"failed\"").count(), 1);
    assert_eq!(text.matches("\"stage\":\"result_dropped\"").count(), 1);
    assert!(!text.contains("\"stage\":\"commit\""));
    assert!(!text.contains("private-error-text"));
}

#[gpui_kit::test]
fn trace_normal_quit_seals_after_workers_even_with_desktop_reference(cx: &mut TestAppContext) {
    use crate::{tasks::RequestTracker, trace::TraceRecorder};
    let (handle, desktop) = setup(cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, _| {
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 100).unwrap());
            let _ticket = view.requests.start(0);
            // 真正线程 join 不由 GPUI 的模拟时钟驱动；先确定性等待池退出。
            view.pool.shutdown().recv_blocking().unwrap();
        });
    })
    .unwrap();
    cx.update(|cx| cx.shutdown());
    let text = trace_text(&path);
    assert_eq!(text.matches("\"footer\":true").count(), 1);
    assert_eq!(text.matches("\"outcome\":\"cancelled\"").count(), 1);
    // desktop 仍被测试持有；退出记录不依赖它先析构。
    drop(desktop);
}

#[gpui_kit::test]
fn worker_rejection_clears_loading_slice_and_dvh_states(cx: &mut TestAppContext) {
    use super::SliceStatus;

    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.request_slice(0);
            assert_eq!(view.slice_status[0], SliceStatus::Failed);
            assert!(view.status.contains("未被接收"));
            view.rois[0].dvh_selected = true;
            view.compute_dvh(cx);
            assert!(!view.computing_dvh);
            assert!(view.curves.is_empty());
            assert!(view.dvh_metadata.is_none());
            assert!(view.status.contains("DVH失败"));
            let data = view.data.clone().unwrap();
            view.load_demo(cx);
            assert!(!view.loading);
            assert!(view.status.contains("加载失败"));
            assert!(std::sync::Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn worker_panic_clears_partial_dvh_and_allows_retry(cx: &mut TestAppContext) {
    use super::{TaskFailure, TaskKind};
    use crate::{tasks::CpuPool, tasks::RequestTracker, trace::TraceRecorder};
    use std::sync::mpsc;
    use std::time::Duration;

    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let path = trace_path();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 200).unwrap());
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx.clone();
            let ticket = view.requests.start(5);
            view.computing_dvh = true;
            set_demo_dvh_metadata(view, 1.);
            let data = view.data.as_ref().unwrap();
            let ids = vec![view.rois[0].id.clone()];
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve);
            })
            .unwrap();
            assert!(!view.curves.is_empty());
            let (started_tx, started_rx) = mpsc::channel();
            view.submit_task(TaskKind::Dvh, ticket, move || {
                started_tx.send(()).unwrap();
                panic!("synthetic private panic payload");
            });
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let (done_tx, done_rx) = mpsc::channel();
            assert!(view.pool.submit(5, move || done_tx.send(()).unwrap()));
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            view.receive(rx.try_recv().unwrap(), cx);
            assert!(!view.computing_dvh);
            assert!(view.curves.is_empty());
            assert!(view.dvh_metadata.is_none());
            assert!(view.status.contains("后台任务异常"));
            let retry = view.requests.start(5);
            view.computing_dvh = true;
            let (done_tx, done_rx) = mpsc::channel();
            view.submit_task(TaskKind::Dvh, retry.clone(), move || {
                retry.trace.mark(super::Stage::ComputeDone);
                super::send_result(&tx, Event::DvhDone(retry, Ok(()), 0));
                done_tx.send(()).unwrap();
            });
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            view.receive(rx.try_recv().unwrap(), cx);
            assert!(!view.computing_dvh);
            assert!(view.status.contains("DVH 完成"));
            view.pool.shutdown().recv_blocking().unwrap();
            for kind in [TaskKind::Load, TaskKind::Slice(0), TaskKind::Dvh] {
                let stale = view.requests.start(kind.lane());
                let current = view.requests.start(kind.lane());
                view.loading = true;
                view.computing_dvh = true;
                view.slice_status[0] = super::SliceStatus::Pending;
                let status = view.status.clone();
                view.receive(Event::TaskFailed(kind, stale, TaskFailure::Panicked), cx);
                assert_eq!(view.status, status);
                assert!(view.loading && view.computing_dvh);
                assert_eq!(view.slice_status[0], super::SliceStatus::Pending);
                view.receive(Event::TaskFailed(kind, current, TaskFailure::Panicked), cx);
                match kind {
                    TaskKind::Load => assert!(!view.loading),
                    TaskKind::Slice(axis) => {
                        assert_eq!(view.slice_status[axis], super::SliceStatus::Failed);
                    }
                    TaskKind::Dvh => assert!(!view.computing_dvh),
                    TaskKind::Sfrt => assert!(!view.sfrt_generating),
                    TaskKind::Projection | TaskKind::Wash(_) => unreachable!(),
                }
            }
            finish_trace(view);
        });
    })
    .unwrap();
    let text = trace_text(&path);
    assert!(text.contains("\"outcome\":\"panicked\""));
    assert!(text.contains("\"stage\":\"worker_panic\""));
    assert!(!text.contains("synthetic private panic payload"));
}

#[gpui_kit::test]
fn requested_slice_tracks_pending_ready_failure_cancel_and_stale_results(cx: &mut TestAppContext) {
    use super::{ImageKey, SliceStatus};
    use crate::tasks::CpuPool;
    use std::sync::Arc;

    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;

            view.request_slice(0);
            assert_eq!(view.slice_status[0], SliceStatus::Pending);
            let requested = view.requested_frames[0].clone().unwrap();
            assert_eq!(requested.index, view.voxel[2]);
            let first = rx.recv_blocking().unwrap();
            let Event::Slice(0, first_ticket, Ok(frame), _) = first else {
                panic!("expected successful slice result");
            };
            view.receive(Event::Slice(0, first_ticket, Ok(frame.clone()), 0), cx);
            assert_eq!(view.slice_status[0], SliceStatus::Ready);
            assert_eq!(view.frames[0].as_ref().unwrap().key, requested);

            view.request_slice(0);
            assert_eq!(view.slice_status[0], SliceStatus::Ready);
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
            view.invalidate(false);
            assert!(view.cache.lock().unwrap().images.get(&requested).is_some());
            view.request_slice(0);
            assert_eq!(view.slice_status[0], SliceStatus::Ready);
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));

            let failed = view.requests.start(1);
            view.requested_frames[0] = Some(ImageKey {
                index: requested.index.saturating_add(1),
                ..requested.clone()
            });
            view.slice_status[0] = SliceStatus::Pending;
            view.receive(
                Event::Slice(
                    0,
                    failed,
                    Err(rtview_core::CoreError::Load("synthetic".into())),
                    0,
                ),
                cx,
            );
            assert_eq!(view.slice_status[0], SliceStatus::Failed);

            let cancelled = view.requests.start(1);
            view.slice_status[0] = SliceStatus::Pending;
            view.receive(
                Event::Slice(
                    0,
                    cancelled.clone(),
                    Err(rtview_core::CoreError::Cancelled),
                    0,
                ),
                cx,
            );
            assert_eq!(view.slice_status[0], SliceStatus::Cancelled);

            let stale = view.requests.start(1);
            let current = view.requests.start(1);
            view.slice_status[0] = SliceStatus::Pending;
            view.receive(Event::Slice(0, stale, Ok(frame), 0), cx);
            assert_eq!(view.slice_status[0], SliceStatus::Pending);
            assert!(view.requests.is_current(1, &current));
            view.pool.shutdown().recv_blocking().unwrap();
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn rt_selection_round_trip_reuses_frames_but_new_study_clears_cache(cx: &mut TestAppContext) {
    use super::SliceStatus;
    use crate::tasks::CpuPool;
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            view.request_slice(0);
            let event = rx.recv_blocking().unwrap();
            view.receive(event, cx);
            let original = view.frames[0].clone().unwrap();
            let old_ticket = view.requests.start(1);
            view.pool.shutdown().recv_blocking().unwrap();
            let original_session = view.session.as_ref().unwrap().clone();
            let disabled = super::selected_study(
                &original_session,
                &rtview_core::RtSelection {
                    dose_uid: Some(String::new()),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_ne!(
                disabled.snapshot.content_revision,
                original.key.data_revision
            );
            view.invalidate(false);
            let load = view.requests.start(0);
            view.receive(Event::Loaded(load, Ok(disabled)), cx);
            assert_eq!(view.slice_status[0], SliceStatus::Failed);
            assert!(view.frames[0].is_none());
            view.receive(Event::Slice(0, old_ticket, Ok(original.clone()), 0), cx);
            assert!(view.frames[0].is_none());
            let restored = super::selected_study(
                view.session.as_ref().unwrap(),
                &rtview_core::RtSelection::default(),
                &AtomicBool::new(false),
            )
            .unwrap();
            let load = view.requests.start(0);
            view.receive(Event::Loaded(load, Ok(restored)), cx);
            assert_eq!(view.slice_status[0], SliceStatus::Ready);
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &original));
            view.load_demo(cx);
            assert!(
                view.cache
                    .lock()
                    .unwrap()
                    .images
                    .get(&original.key)
                    .is_none()
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn trace_paint_follows_accepted_frame_and_cache_hit_not_latest_ticket(cx: &mut TestAppContext) {
    use super::{ImageKey, ORIENTATIONS, SliceFrame};
    use crate::{tasks::RequestTracker, trace::TraceRecorder};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let path = trace_path();
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.requests = RequestTracker::with_trace(6, TraceRecorder::open(&path, 200).unwrap());
            let data = view.data.as_ref().unwrap();
            let geometry = Arc::new(
                rtview_core::compute_slice(
                    data,
                    &rtview_core::SliceRequest {
                        orientation: ORIENTATIONS[0],
                        slice_index: view.voxel[2],
                        window_center: view.center,
                        window_width: view.width,
                        visible_rois: vec![],
                        dose_percentages: vec![],
                    },
                    &AtomicBool::new(false),
                )
                .unwrap(),
            );
            let ticket = view.requests.start(1);
            let key = ImageKey {
                data_revision: data.content_revision.clone(),
                axis: 0,
                index: view.voxel[2],
                center: view.center.to_bits(),
                width: view.width.to_bits(),
                levels: view.doses.percentages_key(),
                visible_rois: view
                    .rois
                    .iter()
                    .filter(|roi| roi.visible[0])
                    .map(|roi| roi.id.clone())
                    .collect(),
            };
            let image = Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(geometry.width as u32, geometry.height as u32),
            )]));
            let frame = Arc::new(SliceFrame {
                image,
                geometry,
                key: key.clone(),
            });
            view.cache
                .lock()
                .unwrap()
                .images
                .insert(key.clone(), frame.clone(), 17);
            view.requested_frames[0] = Some(key);
            view.slice_status[0] = super::SliceStatus::Pending;
            view.receive(Event::Slice(0, ticket, Ok(frame), 0), cx);
        });
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        // 请求在途/失败都保留当前画面及其诊断来源。
        let pending = desktop.update(cx, |view, cx| {
            let ticket = view.requests.start(1);
            cx.notify();
            ticket
        });
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        desktop.update(cx, |view, cx| {
            view.receive(
                Event::Slice(0, pending, Err(rtview_core::CoreError::Cancelled), 0),
                cx,
            )
        });
        window.render_frame(cx);
        window.simulate_next_frame(cx);
        desktop.update(cx, |view, cx| {
            view.request_slice(0);
            cx.notify();
        });
        for _ in 0..3 {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
        }
        desktop.update(cx, |view, _| finish_trace(view));
    })
    .unwrap();
    let text = trace_text(&path);
    for id in [1, 3] {
        let prefix = format!("{{\"request\":{id},");
        let lines = text
            .lines()
            .filter(|line| line.starts_with(&prefix))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(lines.matches("\"stage\":\"paint\"").count(), 1);
        assert_eq!(lines.matches("\"stage\":\"frame_callback\"").count(), 1);
        assert_eq!(lines.matches("\"stage\":\"commit\"").count(), 1);
        assert_eq!(lines.matches("\"outcome\":\"committed\"").count(), 1);
    }
    let rejected = text
        .lines()
        .filter(|line| line.starts_with("{\"request\":2,"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!rejected.contains("\"stage\":\"paint\""));
    assert!(!rejected.contains("\"stage\":\"frame_callback\""));
    assert!(text.contains("\"present\":null"));
}

#[gpui_kit::test]
fn menu_commands_switch_views_and_analysis_roi_visibility(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("mode2d").is_none());
        assert_eq!(desktop.read(cx).menu_state().mode, Mode::ImageStack);
        run_menu(&desktop, crate::menus::MenuCommand::View3D, window, cx);
        assert!(matches!(desktop.read(cx).workspace.layout, Mode::Wireframe));
        run_menu(&desktop, crate::menus::MenuCommand::ViewDvh, window, cx);
        assert!(matches!(desktop.read(cx).workspace.layout, Mode::Dvh));
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap().clone();
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve)
            })
            .unwrap();
            cx.notify();
        });
        window.render_frame(cx);
        window.click("analysis-stats-tab", cx);
        window.click("stats-show-0", cx);
        assert!(!desktop.read(cx).rois[0].visible[2]);
        window.click("stats-show-all", cx);
        assert!(desktop.read(cx).rois.iter().all(|r| r.visible[2]));
        run_menu(
            &desktop,
            crate::menus::MenuCommand::ToggleInspector,
            window,
            cx,
        );
        window.click("dose-all", cx);
        assert!(desktop.read(cx).doses.visible.iter().all(|v| !v));
        run_menu(&desktop, crate::menus::MenuCommand::View2D, window, cx);
        assert!(matches!(
            desktop.read(cx).workspace.layout,
            Mode::ImageStack
        ));
    })
    .unwrap();
}

#[gpui_kit::test]
fn language_redraw_preserves_data_inputs_caches_export_and_all_request_lanes(
    cx: &mut TestAppContext,
) {
    use crate::{
        lang::{Lang, Message},
        tasks::CpuPool,
        workspace::WorkspaceTab,
    };
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    cx.update(|cx| assert_eq!(desktop.read(cx).lang, Lang::Cn));
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::ImageSingle);
            cx.notify();
        });
        window.render_frame(cx);
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            view.request_slice(0);
            view.receive(rx.recv_blocking().unwrap(), cx);
            view.pool.shutdown().recv_blocking().unwrap();
            let data = view.data.as_ref().unwrap().clone();
            let session = view.session.as_ref().unwrap().clone();
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve)
            })
            .unwrap();
            set_demo_dvh_metadata(view, 1.);
            let export = view.export_snapshot().0.unwrap().serialize().unwrap();
            let frame = view.frames[0].clone().unwrap();
            let curves = view.curves.clone();
            let series = view.plot_series().0;
            let stats = view.curve_stats(0).unwrap();
            let store_stats = session.lock().unwrap().store().cache_stats();
            let bytes = {
                let cache = view.cache.lock().unwrap();
                (cache.images.used_bytes(), cache.geometry.used_bytes())
            };
            view.status = Message::formatted("dvh_done", &["2".into(), "7".into()]);
            view.roi_search
                .update(cx, |input, cx| input.set_value("草稿 {ROI}", window, cx));
            view.dose_inputs[0].update(cx, |input, cx| input.set_value("37.5", window, cx));
            view.center_input
                .update(cx, |input, cx| input.set_value("42", window, cx));
            view.step_input
                .update(cx, |input, cx| input.set_value("0.25", window, cx));
            let inputs = [
                view.roi_search.clone(),
                view.dose_inputs[0].clone(),
                view.center_input.clone(),
                view.step_input.clone(),
            ];
            let tickets: [crate::tasks::RequestTicket; 6] =
                std::array::from_fn(|lane| view.requests.start(lane));
            for lang in [Lang::En, Lang::Cn, Lang::En] {
                view.set_language(lang, cx);
                assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
                assert!(Arc::ptr_eq(view.session.as_ref().unwrap(), &session));
                assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
                assert!(Arc::ptr_eq(&view.plot_series().0, &series));
                assert_eq!(view.curves, curves);
                assert_eq!(view.curve_stats(0).unwrap().volume, stats.volume);
                assert_eq!(session.lock().unwrap().store().cache_stats(), store_stats);
                for (lane, ticket) in tickets.iter().enumerate() {
                    assert!(view.requests.is_current(lane, ticket));
                }
                let cache = view.cache.lock().unwrap();
                assert_eq!(
                    (cache.images.used_bytes(), cache.geometry.used_bytes()),
                    bytes
                );
                drop(cache);
                let current = view.export_snapshot().0.unwrap().serialize().unwrap();
                assert_eq!(current.csv, export.csv);
                assert_eq!(current.metadata, export.metadata);
                assert_eq!(
                    [
                        view.roi_search.clone(),
                        view.dose_inputs[0].clone(),
                        view.center_input.clone(),
                        view.step_input.clone()
                    ],
                    inputs
                );
                assert_eq!(view.status.render(Lang::En), "DVH complete · 2 ROIs · 7 ms");
            }
            for (input, expected) in inputs.iter().zip(["草稿 {ROI}", "37.5", "42", "0.25"]) {
                assert_eq!(input.read(cx).value().as_str(), expected);
            }
            view.roi_search
                .update(cx, |input, cx| input.set_value("", window, cx));
            view.roi_explorer.query.clear();
        });
        // 两种语言都实际构建所有工作区；控件身份与原回调保持不变。
        for lang in [Lang::En, Lang::Cn] {
            desktop.update(cx, |view, cx| view.set_language(lang, cx));
            for (tab, _, _) in WorkspaceTab::ALL {
                select_workspace(&desktop, tab, window, cx);
            }
            run_menu(
                &desktop,
                crate::menus::MenuCommand::WorkspaceStructures,
                window,
                cx,
            );
            assert!(window.find("patient-info").visible());
            run_menu(
                &desktop,
                crate::menus::MenuCommand::ToggleInspector,
                window,
                cx,
            );
            window.click("module-toggle-isodose", cx);
            run_menu(
                &desktop,
                crate::menus::MenuCommand::ToggleInspector,
                window,
                cx,
            );
            window.scroll(
                "workspace-toolbar",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(-3000.), px(0.))),
                cx,
            );
            window.click("Head", cx);
            assert_eq!(desktop.read(cx).center, 40.);
            assert_eq!(desktop.read(cx).width, 80.);
        }
        desktop.update(cx, |view, cx| view.show_stats(cx));
    })
    .unwrap();
    let stats = cx.update(|cx| desktop.read(cx).stats_window.unwrap());
    for lang in [crate::lang::Lang::En, crate::lang::Lang::Cn] {
        cx.update_window(handle, |_, _, cx| {
            desktop.update(cx, |view, cx| view.set_language(lang, cx))
        })
        .unwrap();
        cx.update_window(stats, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("stats-export").visible());
            assert_eq!(cx.windows().len(), 2);
        })
        .unwrap();
        assert_eq!(cx.update(|cx| desktop.read(cx).stats_window), Some(stats));
    }
}

#[gpui_kit::test]
fn sidebar_tabs_preserve_inputs_data_caches_and_all_request_lanes(cx: &mut TestAppContext) {
    use crate::{tasks::CpuPool, workspace::SidebarTab};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::ImageSingle);
            cx.notify();
        });
        window.render_frame(cx);
        let (data, session, frame, curves, series, stats, tickets, cache_bytes, search, dose_input) =
            desktop.update(cx, |view, cx| {
                view.pool = CpuPool::new(7, 1);
                let (tx, rx) = async_channel::bounded(8);
                view.tx = tx;
                view.request_slice(0);
                view.receive(rx.recv_blocking().unwrap(), cx);
                view.pool.shutdown().recv_blocking().unwrap();
                let data = view.data.as_ref().unwrap().clone();
                let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
                compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |curve| view.curves.push(curve)).unwrap();
                let series = view.plot_series().0;
                view.roi_search.update(cx, |input, cx| input.set_value("draft-search", window, cx));
                view.dose_inputs[0].update(cx, |input, cx| input.set_value("37.5", window, cx));
                let tickets: [crate::tasks::RequestTicket; 6] = std::array::from_fn(|lane| view.requests.start(lane));
                let cache = view.cache.lock().unwrap();
                (data, view.session.as_ref().unwrap().clone(), view.frames[0].clone().unwrap(),
                    view.curves.clone(), series, view.session.as_ref().unwrap().lock().unwrap().store().cache_stats(),
                    tickets, (cache.images.used_bytes(), cache.geometry.used_bytes()), view.roi_search.clone(),
                    view.dose_inputs[0].clone())
            });
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).workspace.sidebar_tab, SidebarTab::DisplaySet);
        for (tab, _, _) in SidebarTab::ALL {
            assert_eq!(desktop.read(cx).workspace.sidebar_tab, tab);
            assert_eq!(window.try_find("sidebar-display-view").is_some(), tab == SidebarTab::DisplaySet);
            assert!(window.try_find("sidebar-dose-view").is_none());
            for removed_id in ["sidebar-patient", "sidebar-roi", "sidebar-patient-view", "sidebar-roi-view"] {
                assert!(window.try_find(removed_id).is_none());
            }
            assert_eq!(window.try_find("patient-info").is_some(), tab == SidebarTab::DisplaySet);
            assert_eq!(window.try_find("loaded-context").is_some(), tab == SidebarTab::DisplaySet);
            desktop.update(cx, |view, _| {
                assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
                assert!(Arc::ptr_eq(view.session.as_ref().unwrap(), &session));
                assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
                assert_eq!(view.curves, curves);
                assert!(Arc::ptr_eq(&view.plot_series().0, &series));
                assert_eq!(view.session.as_ref().unwrap().lock().unwrap().store().cache_stats(), stats);
                for (lane, ticket) in tickets.iter().enumerate() {
                    assert!(view.requests.is_current(lane, ticket));
                }
                let cache = view.cache.lock().unwrap();
                assert_eq!((cache.images.used_bytes(), cache.geometry.used_bytes()), cache_bytes);
                assert_eq!(view.roi_search, search);
                assert_eq!(view.dose_inputs[0], dose_input);
            });
            assert_eq!(search.read(cx).value().as_str(), "draft-search");
            assert_eq!(dose_input.read(cx).value().as_str(), "37.5");
        }
        window.click("sidebar-close", cx);
        run_menu(&desktop, crate::menus::MenuCommand::ToggleSidebar, window, cx);
        assert_eq!(desktop.read(cx).workspace.sidebar_tab, SidebarTab::DisplaySet);
        assert!(window.try_find("dose-all").is_none());
        run_menu(&desktop, crate::menus::MenuCommand::WorkspaceStructures, window, cx);
        assert_eq!(desktop.read(cx).workspace.sidebar_tab, SidebarTab::DisplaySet);
        assert!(window.try_find("dose-all").is_none());
    }).unwrap();
}

#[gpui_kit::test]
fn workspace_navigation_preserves_data_frames_curves_cache_and_tickets(cx: &mut TestAppContext) {
    use crate::{
        tasks::CpuPool,
        workspace::{ViewerLayout, WorkspaceTab},
    };
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        let (
            data,
            session,
            frame,
            curves,
            series,
            stats,
            ticket,
            image_bytes,
            geometry_bytes,
            voxel,
            center,
            width,
        ) = desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            view.request_slice(0);
            let event = rx.recv_blocking().unwrap();
            view.receive(event, cx);
            view.pool.shutdown().recv_blocking().unwrap();
            let data = view.data.as_ref().unwrap().clone();
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve)
            })
            .unwrap();
            let series = view.plot_series().0;
            let ticket = view.requests.start(5);
            let cache = view.cache.lock().unwrap();
            (
                data,
                view.session.as_ref().unwrap().clone(),
                view.frames[0].clone().unwrap(),
                view.curves.clone(),
                series,
                view.session
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .store()
                    .cache_stats(),
                ticket,
                cache.images.used_bytes(),
                cache.geometry.used_bytes(),
                view.voxel,
                view.center,
                view.width,
            )
        });
        window.render_frame(cx);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::View2DSingle,
            window,
            cx,
        );
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::ImageSingle);
        for (tab, _, _) in WorkspaceTab::ALL {
            select_workspace(&desktop, tab, window, cx);
            assert_eq!(desktop.read(cx).workspace.tab, tab);
            window.render_frame(cx);
            desktop.update(cx, |view, _| {
                assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
                assert!(Arc::ptr_eq(view.session.as_ref().unwrap(), &session));
                assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
                assert_eq!(view.curves, curves);
                assert!(Arc::ptr_eq(&view.plot_series().0, &series));
                assert!(view.requests.is_current(5, &ticket));
                assert_eq!(
                    view.session
                        .as_ref()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .store()
                        .cache_stats(),
                    stats
                );
                let cache = view.cache.lock().unwrap();
                assert_eq!(
                    (cache.images.used_bytes(), cache.geometry.used_bytes()),
                    (image_bytes, geometry_bytes)
                );
                assert_eq!(
                    (view.voxel, view.center, view.width),
                    (voxel, center, width)
                );
            });
        }
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::Dvh);
        assert!(desktop.read(cx).workspace.shows_dvh());
        // 默认布局已改为纯 DVH；几何段显式切回影像+DVH 验证分面与拖拽。
        run_menu(&desktop, crate::menus::MenuCommand::ViewDoseDvh, window, cx);
        assert_eq!(
            desktop.read(cx).workspace.dose_orientation,
            crate::workspace::DoseOrientation::Vertical
        );
        run_menu(
            &desktop,
            crate::menus::MenuCommand::DoseHorizontal,
            window,
            cx,
        );
        // 明确测试单曲线分面的放大；窄区页签仅改 fallback，不能假设宽区也不恢复统计。
        desktop.update(cx, |view, cx| {
            view.workspace
                .set_analysis_mode(crate::workspace::AnalysisMode::Curves);
            cx.notify();
        });
        window.render_frame(cx);
        let image_bounds = desktop.read(cx).views[0].bounds;
        let plot_bounds = desktop.read(cx).plot_bounds;
        assert!(image_bounds[2] > 0. && image_bounds[3] > 0.);
        assert!(plot_bounds[2] > 1. && plot_bounds[3] > 1.);
        assert!(image_bounds[0] + image_bounds[2] <= plot_bounds[0]);
        // dvh_panel 无独立"计算"按钮（曲线勾选即自动计算），断言实际存在的统计按钮。
        assert!(window.find("statistics").visible());
        let sizes = desktop.read(cx).dose_split.read(cx).sizes().clone();
        assert_eq!(sizes.len(), 2);
        let from = gpui_kit::point(
            px(image_bounds[0] + image_bounds[2]),
            px(image_bounds[1] + image_bounds[3] * 0.5),
        );
        window.drag(from, gpui_kit::point(from.x + px(70.), from.y), cx);
        window.render_frame(cx);
        let resized = desktop.read(cx).dose_split.read(cx).sizes().clone();
        assert!(resized[0] > sizes[0]);
        assert!(resized[1] < sizes[1]);
        assert!(desktop.read(cx).requests.is_current(5, &ticket));
        window.double_click("dvh-title", cx);
        assert_eq!(
            desktop.read(cx).workspace.maximized,
            Some(super::FocusedViewer::Dvh)
        );
        assert!(desktop.read(cx).workspace.shows_dvh());
        assert!(window.try_find(("image-title", 0_usize)).is_none());
        assert!(desktop.read(cx).plot_bounds[2] > plot_bounds[2]);
        window.double_click("dvh-title", cx);
        assert!(desktop.read(cx).workspace.maximized.is_none());
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).dose_split.read(cx).sizes(), &resized);
        window.double_click(("image-title", 0_usize), cx);
        assert_eq!(
            desktop.read(cx).workspace.maximized,
            Some(super::FocusedViewer::Image(0))
        );
        assert!(!desktop.read(cx).workspace.shows_dvh());
        assert_eq!(desktop.read(cx).voxel, voxel);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::RestoreLayout,
            window,
            cx,
        );
        assert!(desktop.read(cx).workspace.maximized.is_none());
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).dose_split.read(cx).sizes(), &resized);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).dose_split.read(cx).sizes(), &resized);
        run_menu(&desktop, crate::menus::MenuCommand::ResetLayout, window, cx);
        window.render_frame(cx);
        let reset = desktop.read(cx).dose_split.read(cx).sizes();
        assert!((f32::from(reset[0]) - f32::from(reset[1])).abs() < 2.);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::ToggleInspector,
            window,
            cx,
        );
        assert!(desktop.read(cx).workspace.inspector_open);
        assert!(window.find("inspector-close").visible());
        window.render_frame(cx);
        assert!(desktop.read(cx).views[0].bounds[2] > 0.);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        assert!(desktop.read(cx).workspace.inspector_open);
        window.click("inspector-close", cx);
        assert!(!desktop.read(cx).workspace.inspector_open);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        // ResetLayout 已将 Dose 页默认布局重置为纯 DVH；显式恢复影像+DVH 以验证侧栏收起后影像加宽。
        run_menu(&desktop, crate::menus::MenuCommand::ViewDoseDvh, window, cx);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::ToggleSidebar,
            window,
            cx,
        );
        assert!(!desktop.read(cx).workspace.sidebar_open);
        window.render_frame(cx);
        assert!(desktop.read(cx).views[0].bounds[2] > image_bounds[2]);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        assert!(!desktop.read(cx).workspace.sidebar_open);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::DoseDvh);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::ToggleSidebar,
            window,
            cx,
        );
        assert!(desktop.read(cx).workspace.sidebar_open);
        run_menu(&desktop, crate::menus::MenuCommand::ViewDvh, window, cx);
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::Dvh);
        run_menu(&desktop, crate::menus::MenuCommand::ViewDoseDvh, window, cx);
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::DoseDvh);
        desktop.update(cx, |view, _| {
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
            assert_eq!(view.curves, curves);
            assert!(Arc::ptr_eq(&view.plot_series().0, &series));
            assert!(view.requests.is_current(5, &ticket));
            assert_eq!(
                view.session
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .store()
                    .cache_stats(),
                stats
            );
            let cache = view.cache.lock().unwrap();
            assert_eq!(
                (cache.images.used_bytes(), cache.geometry.used_bytes()),
                (image_bytes, geometry_bytes)
            );
        });
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        run_menu(&desktop, crate::menus::MenuCommand::ResetLayout, window, cx);
        assert_eq!(desktop.read(cx).workspace.tab, WorkspaceTab::Structures);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceThreeD,
            window,
            cx,
        );
        assert_eq!(desktop.read(cx).workspace.tab, WorkspaceTab::ThreeD);
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::Wireframe);
        assert!(desktop.read(cx).requests.is_current(5, &ticket));
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::ImageStack);
        run_menu(&desktop, crate::menus::MenuCommand::ResetLayout, window, cx);
        assert_eq!(desktop.read(cx).workspace.layout, ViewerLayout::ImageStack);
        window.render_frame(cx);
        window.double_click(("image-title", 1_usize), cx);
        assert_eq!(
            desktop.read(cx).workspace.maximized,
            Some(super::FocusedViewer::Image(1))
        );
        assert!(window.try_find(("image-title", 0_usize)).is_none());
        window.double_click(("image-title", 1_usize), cx);
        assert!(desktop.read(cx).workspace.maximized.is_none());
        let selected = desktop.read(cx).selected_roi.clone();
        // wireframe 只在 3D 标签页渲染：先切 3D 验证线框最大化，再回 2D 验证影像最大化。
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceThreeD,
            window,
            cx,
        );
        window.double_click("wire-title", cx);
        assert_eq!(
            desktop.read(cx).workspace.maximized,
            Some(super::FocusedViewer::Wireframe)
        );
        assert_eq!(desktop.read(cx).selected_roi, selected);
        window.double_click("wire-title", cx);
        assert!(desktop.read(cx).workspace.maximized.is_none());
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        window.double_click(("image-title", 2_usize), cx);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        assert!(desktop.read(cx).workspace.maximized.is_none());
        assert!(desktop.read(cx).requests.is_current(5, &ticket));
        assert_eq!(desktop.read(cx).voxel, voxel);
    })
    .unwrap();
}

#[gpui_kit::test]
fn panel_edges_and_shortcut_bindings_restore_collapsed_panels(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    cx.update(|cx| {
        cx.bind_keys([
            gpui_kit::KeyBinding::new("cmd-b", super::ToggleSidebar, Some("rtview")),
            gpui_kit::KeyBinding::new("cmd-i", super::ToggleInspector, Some("rtview")),
        ])
    });
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        // 收起侧栏后出现可点击的折叠条，点击恢复且折叠条消失。
        window.click("sidebar-close", cx);
        window.render_frame(cx);
        assert!(!desktop.read(cx).workspace.sidebar_open);
        assert!(window.find("sidebar-edge").visible());
        window.click("sidebar-edge", cx);
        window.render_frame(cx);
        assert!(desktop.read(cx).workspace.sidebar_open);
        assert!(window.try_find("sidebar-edge").is_none());

        run_menu(
            &desktop,
            crate::menus::MenuCommand::ToggleInspector,
            window,
            cx,
        );
        window.render_frame(cx);
        assert!(desktop.read(cx).workspace.inspector_open);
        window.click("inspector-close", cx);
        window.render_frame(cx);
        assert!(!desktop.read(cx).workspace.inspector_open);
        assert!(window.find("inspector-edge").visible());

        // 快捷键与菜单等效：cmd-i 重新打开检查器，cmd-b 收起侧栏。
        window.press("cmd-i", cx);
        assert!(desktop.read(cx).workspace.inspector_open);
        window.press("cmd-b", cx);
        assert!(!desktop.read(cx).workspace.sidebar_open);
        window.click("sidebar-edge", cx);
        window.render_frame(cx);
        assert!(desktop.read(cx).workspace.sidebar_open);
    })
    .unwrap();
}

/// 指定 modality 首个对象的树键；驱动「信息」面板选择联动。
fn object_tree_key(view: &Desktop, modality: &str) -> String {
    let index = view
        .objects
        .iter()
        .position(|object| object.modality == modality)
        .unwrap_or_else(|| panic!("缺少 {modality} 对象"));
    fn find(nodes: &[crate::display_tree::DisplayNode], index: usize) -> Option<String> {
        for node in nodes {
            if node.object == Some(index) {
                return Some(node.key.clone());
            }
            if let Some(key) = find(&node.children, index) {
                return Some(key);
            }
        }
        None
    }
    let nodes = view
        .tree_model
        .nodes(&view.objects, view.data.as_deref(), view.lang);
    find(&nodes, index).unwrap_or_else(|| panic!("缺少 {modality} 树节点"))
}

#[gpui_kit::test]
fn tree_focus_survives_rt_switch_and_info_panel_tracks_dose_and_plan(cx: &mut TestAppContext) {
    use crate::{display_tree::TreeEvent, tasks::CpuPool};
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        // 打开检查器使「信息」面板参与渲染；未选择时仅回退概要。
        run_menu(
            &desktop,
            crate::menus::MenuCommand::ToggleInspector,
            window,
            cx,
        );
        let (tx, rx) = async_channel::bounded(8);
        let dose_key = desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            view.tx = tx;
            let key = object_tree_key(view, "RTDOSE");
            view.apply_tree_event(TreeEvent::Activate(key.clone()), cx);
            key
        });
        // 加载完成可能附带切片/计算事件，仅拾取关心的 Loaded。
        let next_loaded = |rx: &async_channel::Receiver<Event>| loop {
            if let event @ Event::Loaded(_, _) = rx.recv_blocking().unwrap() {
                return event;
            }
        };
        desktop.update(cx, |view, cx| view.receive(next_loaded(&rx), cx));
        // RT 切换加载完成后焦点保留，「信息」面板才能持续联动剂量；
        // 旧实现每次加载都清除焦点，面板只能显示回退概要。
        desktop.update(cx, |view, _| {
            assert_eq!(view.tree_focus.as_deref(), Some(dose_key.as_str()));
            assert!(matches!(
                view.selected_tree_target(),
                super::SelectedTreeTarget::Dose
            ));
            let data = view.data.as_ref().unwrap();
            assert!(view.dose_basic_info(data, Some("RD")).is_some());
        });

        let plan_key = desktop.update(cx, |view, cx| {
            let key = object_tree_key(view, "RTPLAN");
            view.apply_tree_event(TreeEvent::Activate(key.clone()), cx);
            key
        });
        desktop.update(cx, |view, cx| view.receive(next_loaded(&rx), cx));
        desktop.update(cx, |view, _| {
            assert_eq!(view.tree_focus.as_deref(), Some(plan_key.as_str()));
            assert!(matches!(
                view.selected_tree_target(),
                super::SelectedTreeTarget::Plan
            ));
            let data = view.data.as_ref().unwrap();
            assert!(view.beam_info(data).is_some());
        });
        // 以新状态执行一次渲染，确认信息面板无渲染错误。
        window.render_frame(cx);
        desktop.update(cx, |view, _| {
            view.pool.shutdown().recv_blocking().unwrap();
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_context_and_responsive_layout_matrix(cx: &mut TestAppContext) {
    use crate::{tasks::CpuPool, workspace::CompactPanel};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    cx.update(|cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            "cmd-3",
            super::ViewDvh,
            Some("rtview"),
        )])
    });
    inject_demo(handle, &desktop, cx);
    let (data, frame, ticket, stats, curves) = cx
        .update_window(handle, |_, _, cx| {
            desktop.update(cx, |view, cx| {
                view.pool = CpuPool::new(7, 1);
                let (tx, rx) = async_channel::bounded(8);
                view.tx = tx;
                view.request_slice(0);
                view.receive(rx.recv_blocking().unwrap(), cx);
                view.pool.shutdown().recv_blocking().unwrap();
                let data = view.data.as_ref().unwrap().clone();
                let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
                compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |c| {
                    view.curves.push(c)
                })
                .unwrap();
                // 宽屏显式选择左右；窄屏仍回退上下，返回宽屏保留横向比例。
                view.workspace
                    .set_dose_orientation(crate::workspace::DoseOrientation::Horizontal);
                (
                    data,
                    view.frames[0].clone().unwrap(),
                    view.requests.start(5),
                    view.session
                        .as_ref()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .store()
                        .cache_stats(),
                    view.curves.clone(),
                )
            })
        })
        .unwrap();
    for scale in [1., 2.] {
        cx.simulate_window_scale_factor_change(handle, scale);
        for (width, height) in [(1440., 900.), (1024., 768.), (800., 600.)] {
            cx.simulate_window_resize(handle, size(px(width), px(height)));
            cx.update_window(handle, |_, window, cx| {
                desktop.update(cx, |view, cx| {
                    view.workspace.compact_panel = None;
                    cx.notify();
                });
                window.render_frame(cx);
                run_menu(
                    &desktop,
                    crate::menus::MenuCommand::WorkspaceDose,
                    window,
                    cx,
                );
                // Dose 页默认布局为纯 DVH；几何矩阵显式验证影像+DVH 分面。
                run_menu(&desktop, crate::menus::MenuCommand::ViewDoseDvh, window, cx);
                window.render_frame(cx);
                window.render_frame(cx);
                for id in ["sidebar-toggle", "inspector-toggle", "layout-dose-dvh"] {
                    assert!(window.try_find(id).is_none());
                }
                let toolbar = window.find("workspace-toolbar").bounds();
                assert!(toolbar.origin.x >= px(0.) && toolbar.right() <= px(width));
                assert_eq!(desktop.read(cx).menu_state().compact, width < 1180.);
                if width < 1180. {
                    let orientation = desktop.read(cx).workspace.dose_orientation;
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::DoseHorizontal,
                        window,
                        cx,
                    );
                    assert_eq!(desktop.read(cx).workspace.dose_orientation, orientation);
                }
                let image = desktop.read(cx).views[0].bounds;
                let plot = desktop.read(cx).plot_bounds;
                assert!(
                    image[2] > 100. && image[3] > 20.,
                    "{width}/{height}/{scale}: {image:?}"
                );
                assert!(
                    plot[2] > 1. && plot[3] > 1.,
                    "{width}/{height}/{scale}: plot={plot:?}, image={image:?}, stack={:?}",
                    desktop.read(cx).dose_stack.read(cx).sizes()
                );
                assert!(image[0] >= 0. && image[0] + image[2] <= width + 1.);
                assert!(plot[0] + plot[2] <= width + 1. && plot[1] + plot[3] <= height + 1.);
                if width < 1180. {
                    assert!(image[1] + image[3] <= plot[1]);
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::ToggleSidebar,
                        window,
                        cx,
                    );
                    assert_eq!(
                        desktop.read(cx).workspace.compact_panel,
                        Some(CompactPanel::Sidebar)
                    );
                    assert!(window.try_find("rt-select-RTDOSE").is_some());
                    assert!(window.try_find("rt-select-RTSTRUCT").is_some());
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::ToggleInspector,
                        window,
                        cx,
                    );
                    assert_eq!(
                        desktop.read(cx).workspace.compact_panel,
                        Some(CompactPanel::Inspector)
                    );
                    assert!(window.find("dose-all").visible());
                    assert!(window.try_find("rt-select-RTDOSE").is_none());
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::ToggleSidebar,
                        window,
                        cx,
                    );
                    assert_eq!(
                        desktop.read(cx).workspace.compact_panel,
                        Some(CompactPanel::Sidebar)
                    );
                    window.click("sidebar-close", cx);
                    window.press("cmd-3", cx);
                    assert_eq!(desktop.read(cx).workspace.layout, Mode::Dvh);
                    assert!(desktop.read(cx).requests.is_current(5, &ticket));
                    run_menu(&desktop, crate::menus::MenuCommand::ViewDoseDvh, window, cx);
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::ToggleInspector,
                        window,
                        cx,
                    );
                    assert_eq!(
                        desktop.read(cx).workspace.compact_panel,
                        Some(CompactPanel::Inspector)
                    );
                    assert!(window.find("inspector-close").visible());
                    window.click("inspector-close", cx);
                    assert!(desktop.read(cx).workspace.compact_panel.is_none());
                    assert!(desktop.read(cx).workspace.sidebar_open);
                } else {
                    assert!(image[0] + image[2] <= plot[0]);
                    assert!(window.try_find("rt-select-RTDOSE").is_some());
                    assert!(window.try_find("rt-select-RTSTRUCT").is_some());
                    // 检查器关闭时记录分割比例，关闭后应恢复。
                    let widths = desktop.read(cx).dose_split.read(cx).sizes().clone();
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::ToggleInspector,
                        window,
                        cx,
                    );
                    window.render_frame(cx);
                    assert!(window.find("dose-all").visible());
                    // dose-all 与 inspector-close 同在模块面板内，无需再次切换即可读取其边界。
                    window.render_frame(cx);
                    let image = desktop.read(cx).views[0].bounds;
                    let plot = desktop.read(cx).plot_bounds;
                    let inspector = window.find("inspector-close").bounds();
                    assert!(image[2] > 0. && plot[2] > 1.);
                    assert!(plot[0] + plot[2] <= f32::from(inspector.right()));
                    assert!(inspector.right() <= px(width));
                    window.click("inspector-close", cx);
                    window.render_frame(cx);
                    let restored = desktop.read(cx).dose_split.read(cx).sizes();
                    assert!((f32::from(restored[0]) - f32::from(widths[0])).abs() < 2.);
                }
                run_menu(
                    &desktop,
                    crate::menus::MenuCommand::WorkspaceStructures,
                    window,
                    cx,
                );
                if width < 1180. {
                    run_menu(
                        &desktop,
                        crate::menus::MenuCommand::ToggleSidebar,
                        window,
                        cx,
                    );
                }
                if !window.find("roi-0-0").visible() {
                    window.scroll(
                        "sidebar",
                        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-260.))),
                        cx,
                    );
                }
                assert!(window.find("roi-0-0").visible());
                assert!(window.try_find("dose-all").is_none());
                assert!(window.try_find("rt-select-RTPLAN").is_some());
                assert!(window.try_find("sidebar-dose-view").is_none());
                assert!(window.try_find("dose-all").is_none());
                assert!(window.find("sidebar-display-view").visible());
                assert!(window.try_find("patient-info").is_some());
                assert!(window.try_find("roi-0-0").is_some());
                run_menu(
                    &desktop,
                    crate::menus::MenuCommand::WorkspaceStructures,
                    window,
                    cx,
                );
                window.render_frame(cx);
                for axis in 0..3 {
                    let bounds = desktop.read(cx).views[axis].bounds;
                    assert!(bounds[2] > 0. && bounds[3] > 0.);
                    assert!(bounds[0] + bounds[2] <= width + 1.);
                }
                let view = desktop.read(cx);
                assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
                assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
                assert_eq!(view.curves, curves);
                assert!(view.requests.is_current(5, &ticket));
                assert_eq!(
                    view.session
                        .as_ref()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .store()
                        .cache_stats(),
                    stats
                );
            })
            .unwrap();
        }
        cx.simulate_window_resize(handle, size(px(1440.), px(900.)));
        cx.update_window(handle, |_, window, cx| {
            run_menu(
                &desktop,
                crate::menus::MenuCommand::WorkspaceDose,
                window,
                cx,
            );
            window.render_frame(cx);
            window.render_frame(cx);
            let from = {
                let bounds = desktop.read(cx).views[0].bounds;
                gpui_kit::point(px(bounds[0] + bounds[2]), px(bounds[1] + bounds[3] * 0.5))
            };
            window.drag(from, gpui_kit::point(from.x + px(40.), from.y), cx);
        })
        .unwrap();
        let wide_sizes = cx.update(|cx| desktop.read(cx).dose_split.read(cx).sizes().clone());
        cx.simulate_window_resize(handle, size(px(800.), px(600.)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        cx.simulate_window_resize(handle, size(px(1440.), px(900.)));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(desktop.read(cx).dose_split.read(cx).sizes(), &wide_sizes);
            assert!(desktop.read(cx).requests.is_current(5, &ticket));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn workspace_empty_and_no_dose_layouts_remain_navigable(cx: &mut TestAppContext) {
    use crate::workspace::WorkspaceTab;
    let (handle, desktop) = setup(cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for (tab, _, _) in WorkspaceTab::ALL {
            select_workspace(&desktop, tab, window, cx);
            assert_eq!(desktop.read(cx).workspace.tab, tab);
            assert!(desktop.read(cx).data.is_none());
            for (sidebar_tab, _, _) in crate::workspace::SidebarTab::ALL {
                assert_eq!(desktop.read(cx).workspace.sidebar_tab, sidebar_tab);
                assert!(desktop.read(cx).data.is_none());
            }
        }
    })
    .unwrap();
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            let study = super::selected_study(
                view.session.as_ref().unwrap(),
                &rtview_core::RtSelection {
                    dose_uid: Some(String::new()),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            let ticket = view.requests.start(0);
            view.receive(Event::Loaded(ticket, Ok(study)), cx);
        });
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        window.render_frame(cx);
        assert!(desktop.read(cx).data.as_ref().unwrap().dose_grid.is_none());
        assert!(desktop.read(cx).curves.is_empty());
        // dvh_panel 无独立"计算"按钮，断言实际存在的统计按钮以验证面板已渲染。
        assert!(window.find("statistics").visible());
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceStructures,
            window,
            cx,
        );
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceDose,
            window,
            cx,
        );
        assert!(desktop.read(cx).curves.is_empty());
        assert!(!desktop.read(cx).computing_dvh);
    })
    .unwrap();
}

#[gpui_kit::test]
fn patient_rs_collapse_and_roi_header_checks_preserve_identity_and_channel_scope(
    cx: &mut TestAppContext,
) {
    use crate::{roi_explorer::VisibilityState, tasks::RequestTicket, workspace::WorkspaceTab};
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        let (data, session, tickets, selection) = desktop.update(cx, |view, cx| {
            view.workspace.select(WorkspaceTab::Structures);
            view.roi_explorer.query = "#1".into();
            let tickets: [RequestTicket; 6] = std::array::from_fn(|lane| view.requests.start(lane));
            view.selected_roi = Some(view.rois[0].id.clone());
            cx.notify();
            (
                view.data.as_ref().unwrap().clone(),
                view.session.as_ref().unwrap().clone(),
                tickets,
                view.selected_roi.clone(),
            )
        });
        window.render_frame(cx);
        assert!(window.try_find("roi-select-1").is_none());
        window.click("tree-expand-RTSTRUCT:demo.struct", cx);
        assert!(window.try_find("roi-select-0").is_none());
        assert!(window.try_find("all-0").is_none());
        assert!(
            desktop
                .read(cx)
                .display_collapsed
                .contains("data:RTSTRUCT:demo.struct")
        );
        assert_eq!(desktop.read(cx).selected_roi, selection);
        assert!(
            desktop
                .read(cx)
                .rois
                .iter()
                .all(|roi| roi.visible == [true; 3])
        );
        for (lane, ticket) in tickets.iter().enumerate() {
            assert!(desktop.read(cx).requests.is_current(lane, ticket));
        }
        window.click("tree-expand-RTSTRUCT:demo.struct", cx);
        // 唯一的表头批量框覆盖全部已加载 ROI，包括搜索隐藏的结构。
        window.click("all-0", cx);
        assert!(desktop.read(cx).rois.iter().all(|roi| !roi.visible[0]));
        assert!(
            desktop
                .read(cx)
                .rois
                .iter()
                .all(|roi| roi.visible[1] && roi.visible[2])
        );
        window.click("all-0", cx);
        assert!(desktop.read(cx).rois.iter().all(|roi| roi.visible[0]));
        window.click("roi-0-0", cx);
        assert_eq!(
            VisibilityState::from_values(desktop.read(cx).rois.iter().map(|roi| roi.visible[0])),
            VisibilityState::Mixed
        );
        window.click("all-0", cx);
        assert!(desktop.read(cx).rois.iter().all(|roi| roi.visible[0]));
        desktop.update(cx, |view, cx| {
            let id = view.rois[0].id.clone();
            view.solo_roi(&id, 1, cx);
            view.solo_roi(&id, 2, cx);
            view.toggle_roi_subset(
                &[rtview_core::RoiId {
                    struct_uid: "other".into(),
                    number: 1,
                }],
                1,
                cx,
            );
            assert!(view.roi_explorer.has_solo(1));
        });
        window.render_frame(cx);
        let other_channels: Vec<_> = desktop
            .read(cx)
            .rois
            .iter()
            .map(|roi| [roi.visible[1], roi.visible[2]])
            .collect();
        window.click("all-0", cx);
        let view = desktop.read(cx);
        assert!(view.rois.iter().all(|roi| !roi.visible[0]));
        assert_eq!(
            view.rois
                .iter()
                .map(|roi| [roi.visible[1], roi.visible[2]])
                .collect::<Vec<_>>(),
            other_channels
        );
        assert!(view.roi_explorer.has_solo(1));
        assert!(view.roi_explorer.has_solo(2));
        assert_eq!(view.selected_roi, selection);
        assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
        assert!(Arc::ptr_eq(view.session.as_ref().unwrap(), &session));
        assert!(view.requests.is_current(0, &tickets[0]));
    })
    .unwrap();
}

#[gpui_kit::test]
fn patient_rt_dropdown_selection_uses_transaction_and_empty_subset_is_noop(
    cx: &mut TestAppContext,
) {
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let data = cx
        .update_window(handle, |_, window, cx| {
            let data = desktop.update(cx, |view, cx| {
                let ticket = view.requests.start(0);
                view.toggle_roi_subset(&[], 0, cx);
                assert!(view.requests.is_current(0, &ticket));
                assert!(view.rois.iter().all(|roi| roi.visible == [true; 3]));
                cx.notify();
                view.data.as_ref().unwrap().clone()
            });
            window.render_frame(cx);
            data
        })
        .unwrap();
    for id in ["rt-select-RTSTRUCT", "rt-select-RTPLAN"] {
        let ticket = cx
            .update_window(handle, |_, window, cx| {
                let ticket = desktop.update(cx, |view, _| view.requests.start(0));
                window.click(id, cx);
                ticket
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
            // 已关闭的测试 worker 拒绝请求，不能提前提交选择或快照。
            assert!(!view.requests.is_current(0, &ticket));
            assert!(!view.loading);
            assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
            assert_eq!(
                view.selection.struct_uid.as_deref(),
                Some(data.struct_uid.as_str())
            );
            assert_eq!(
                view.selection.plan_uid.as_deref(),
                Some(data.plan_uid.as_str())
            );
            assert_eq!(
                view.selection.dose_uid.as_deref(),
                Some(data.dose_uid.as_str())
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn patient_dose_dropdown_handles_multiple_objects_none_and_auto(cx: &mut TestAppContext) {
    use crate::tasks::CpuPool;
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let (data, alternate, rx) = cx
        .update_window(handle, |_, _, cx| {
            desktop.update(cx, |view, cx| {
                // 隐藏查看器（原 Data 页语义）：apply_loaded 不再发切片/投影任务，事件通道只含 RT 加载结果。
                view.workspace.layout = crate::workspace::ViewerLayout::Dvh;
                view.pool = CpuPool::new(7, 1);
                let (tx, rx) = async_channel::bounded(32);
                view.tx = tx;
                let mut alternate = view
                    .objects
                    .iter()
                    .find(|object| object.modality == "RTDOSE")
                    .unwrap()
                    .clone();
                alternate.uid = "synthetic.other-dose".into();
                alternate.label = "Synthetic alternate dose".into();
                cx.notify();
                (view.data.as_ref().unwrap().clone(), alternate, rx)
            })
        })
        .unwrap();
    // Dose: 自动、不加载、合成附加对象、原始对象；原始对象不是首个真实条目。
    for (item, disabled) in [(1usize, true), (3, false), (1, true), (0, false)] {
        cx.update_window(handle, |_, window, cx| {
            desktop.update(cx, |view, cx| {
                view.objects.retain(|object| object.uid != alternate.uid);
                view.objects.insert(0, alternate.clone());
                cx.notify();
            });
            window.render_frame(cx);
            window.scroll(
                "sidebar",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.))),
                cx,
            );
            window.click("rt-select-RTDOSE", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("popup-menu").visible());
            window.within("popup-menu").click(item, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, _, cx| {
            desktop.update(cx, |view, cx| {
                let event = rx.recv_blocking().unwrap();
                assert!(matches!(&event, Event::Loaded(_, Ok(_))));
                view.receive(event, cx);
                let current = view.data.as_ref().unwrap();
                assert_eq!(current.dose_grid.is_none(), disabled);
                assert_eq!(
                    view.selection.dose_uid.as_deref(),
                    Some(if disabled { "" } else { data.dose_uid.as_str() })
                );
                assert_eq!(current.struct_uid, data.struct_uid);
                assert_eq!(current.plan_uid, data.plan_uid);
                assert!(Arc::ptr_eq(&current.pixel_data, &data.pixel_data));
                assert!(!view.loading);
            });
        })
        .unwrap();
        cx.run_until_parked();
    }
    cx.update(|cx| desktop.read(cx).pool.shutdown().recv_blocking().unwrap());
}

#[gpui_kit::test]
fn typed_roi_explorer_flat_search_solo_and_locate_are_identity_safe(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let (data, ticket, _ids) = cx
        .update_window(handle, |_, window, cx| {
            let (data, ticket, ids) = desktop.update(cx, |view, cx| {
                let mut data = (**view.data.as_ref().unwrap()).clone();
                Arc::make_mut(&mut data.rois)[1].name = data.rois[0].name.clone();
                view.rois[1].name = view.rois[0].name.clone();
                view.data = Some(Arc::new(data));
                let ids: Vec<_> = view.rois.iter().map(|r| r.id.clone()).collect();
                let ids_copy = ids.clone();
                let data = view.data.as_ref().unwrap().clone();
                compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |curve| {
                    view.curves.push(curve)
                })
                .unwrap();
                let ticket = view.requests.start(5);
                view.workspace
                    .select(crate::workspace::WorkspaceTab::Structures);
                cx.notify();
                (data, ticket, ids_copy)
            });
            window.render_frame(cx);
            window.click("roi-select-1", cx);
            assert_eq!(desktop.read(cx).selected_roi.as_ref(), Some(&ids[1]));
            run_menu(
                &desktop,
                crate::menus::MenuCommand::ToggleInspector,
                window,
                cx,
            );
            window.click("inspector-close", cx);
            desktop.update(cx, |view, cx| {
                view.roi_search
                    .update(cx, |input, cx| input.focus(window, cx))
            });
            window.render_frame(cx);
            window.input("2", cx);
            window.press("enter", cx);
            assert_eq!(
                desktop.read(cx).roi_search.read(cx).value().as_str(),
                "2",
                "input text"
            );
            (data, ticket, ids)
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).roi_explorer.query, "2");
        assert!(window.try_find("roi-select-0").is_none());
        window.click("roi-1-0", cx);
        assert!(!desktop.read(cx).rois[1].visible[0]);
        assert!(desktop.read(cx).rois[0].visible[0]);
        window.right_click("roi-select-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(1usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!desktop.read(cx).rois[0].visible[0]);
        assert!(desktop.read(cx).rois[1].visible[0]);
        assert!(
            desktop
                .read(cx)
                .rois
                .iter()
                .all(|r| r.visible[1] && r.visible[2])
        );
        window.right_click("roi-select-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // 菜单项顺序：显示 3D / 2D Solo / 定位 / 重命名 / 分隔线 / 修改颜色 / 恢复 2D Solo。
        window.within("popup-menu").click(6usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(desktop.read(cx).rois[0].visible[0]);
        assert!(!desktop.read(cx).rois[1].visible[0]);
        window.click("roi-1-0", cx);
        assert!(desktop.read(cx).rois[1].visible[0]);
        window.right_click("roi-select-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(2usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(desktop.read(cx).voxel, [2, 2, 2]);
        let focus = desktop.read(cx).spatial_focus.clone().unwrap();
        assert_eq!(focus.patient, [2., 2., 2.]);
        window.click("roi-search-clear", cx);
        assert!(window.try_find("roi-filter-unassigned").is_none());
        assert!(window.try_find("roi-group-targets-0").is_none());
        assert!(window.find("roi-select-0").visible());
        assert!(window.find("roi-select-1").visible());
        desktop.update(cx, |view, cx| {
            let wrong = rtview_core::RoiId {
                struct_uid: "other".into(),
                number: 2,
            };
            view.toggle_roi_id(&wrong, 0, cx);
            view.locate_selected_roi(&wrong, cx);
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            assert!(Arc::ptr_eq(view.data.as_ref().unwrap(), &data));
            assert!(view.requests.is_current(5, &ticket));
            assert_eq!(view.curves.len(), 2);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn patient_focus_tracks_slices_and_rejects_stale_frames_and_unregistered_sources(
    cx: &mut TestAppContext,
) {
    use super::{SliceStatus, Tool};
    use crate::tasks::CpuPool;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(7, 1);
            let (tx, rx) = async_channel::bounded(16);
            view.tx = tx;
            view.request_slice(0);
            view.receive(rx.recv_blocking().unwrap(), cx);
            let first = view.spatial_focus.clone().unwrap();
            view.set_slice(0, 1., cx);
            let event = rx.recv_blocking().unwrap();
            assert_eq!(view.spatial_focus.as_ref().unwrap().voxel[2], 1);
            assert!(view.spatial_focus.as_ref().unwrap().revision > first.revision);
            view.receive(event, cx);
            let focus = view.spatial_focus.clone().unwrap();
            view.set_slice(0, 1., cx);
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            let data = view.data.as_ref().unwrap().clone();
            assert!(
                view.focus_patient([1., 1., 1.], "other", &data.frame_of_reference_uid)
                    .is_err()
            );
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            // 本用例只测坐标交互，显式提供已显示的整帧身份。
            view.painted_frames.borrow_mut()[0] = Some(super::PaintedSlice {
                frame: view.frames[0].clone().unwrap(),
                trace: view.frame_traces[0].clone(),
            });
            view.views[0].bounds = [0., 0., 800., 700.];
            view.tool = Tool::Select;
            let screen = view.views[0].image_to_screen([1., 1.]);
            view.slice_status[0] = SliceStatus::Pending;
            view.image_mouse(0, screen, true, window, cx);
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            view.slice_status[0] = SliceStatus::Ready;
            view.loading = true;
            view.image_mouse(0, screen, true, window, cx);
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            view.loading = false;
            view.image_mouse(0, screen, true, window, cx);
            assert_eq!(view.voxel, [1, 1, 1]);
            assert_eq!(view.spatial_focus.as_ref().unwrap().patient, [1., 1., 1.]);
            assert!(view.cursor_patient.is_none()); // 新切片请求不沿用旧帧光标读数。
            view.pool.shutdown().recv_blocking().unwrap();
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn roi_selection_and_spatial_focus_follow_same_source_but_reset_on_new_study(
    cx: &mut TestAppContext,
) {
    use crate::roi_explorer::RoiGroup;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let id = view.rois[1].id.clone();
            view.roi_explorer.assign(id.clone(), RoiGroup::Oar);
            for column in 0..3 {
                let before: Vec<_> = view.rois.iter().map(|r| r.visible[column]).collect();
                view.solo_roi(&id, column, cx);
                assert!(view.rois[1].visible[column]);
                assert!(!view.rois[0].visible[column]);
                view.restore_solo(column, cx);
                assert_eq!(
                    view.rois
                        .iter()
                        .map(|r| r.visible[column])
                        .collect::<Vec<_>>(),
                    before
                );
            }
            view.locate_selected_roi(&id, cx);
            let focus = view.spatial_focus.clone().unwrap();
            view.display_collapsed.insert("ct".into());
            let next = super::selected_study(
                view.session.as_ref().unwrap(),
                &rtview_core::RtSelection {
                    dose_uid: Some(String::new()),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            let ticket = view.requests.start(0);
            view.receive(Event::Loaded(ticket, Ok(next)), cx);
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            assert_eq!(view.selected_roi.as_ref(), Some(&id));
            assert_eq!(view.roi_explorer.group(&id), RoiGroup::Oar);
            assert!(view.display_collapsed.contains("ct"));
            view.solo_roi(&id, 0, cx);
            let next = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
            let stale = view.requests.start(0);
            let current = view.requests.start(0);
            view.receive(Event::Loaded(stale, Ok(next)), cx);
            assert!(view.display_collapsed.contains("ct"));
            assert_eq!(view.spatial_focus.as_ref(), Some(&focus));
            let next = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
            view.receive(Event::Loaded(current, Ok(next)), cx);
            assert_eq!(view.spatial_focus.as_ref().unwrap().revision, 1);
            assert_ne!(view.voxel, focus.voxel);
            assert!(view.selected_roi.is_none());
            assert_eq!(view.roi_explorer.group(&id), RoiGroup::Unassigned);
            assert!(!view.roi_explorer.has_solo(0));
            assert!(view.display_collapsed.is_empty());
            assert!(view.rois.iter().all(|r| r.visible == [false; 3]));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_and_wireframe_clicks_share_typed_roi_selection(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        let (id, curve_points) = desktop.update(cx, |view, cx| {
            let mut data = (**view.data.as_ref().unwrap()).clone();
            Arc::make_mut(&mut data.rois)[1].name = data.rois[0].name.clone();
            view.rois[1].name = view.rois[0].name.clone();
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            compute_dvh(&data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve)
            })
            .unwrap();
            view.workspace.set_layout(Mode::Dvh);
            cx.notify();
            (ids[1].clone(), view.curves.clone())
        });
        window.render_frame(cx);
        let screen = desktop.update(cx, |view, _| {
            let (series, bounds) = view.plot_series();
            series[1]
                .iter()
                .map(|point| bounds.to_screen(*point, view.plot_bounds))
                .find(|screen| {
                    super::plot::nearest_point(&series, bounds, view.plot_bounds, *screen)
                        .is_some_and(|hit| hit.series_index == 1)
                })
                .unwrap()
        });
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: gpui_kit::point(px(screen[0]), px(screen[1])),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        assert_eq!(desktop.read(cx).selected_roi.as_ref(), Some(&id));
        assert_eq!(desktop.read(cx).curves, curve_points);
        run_menu(
            &desktop,
            crate::menus::MenuCommand::WorkspaceThreeD,
            window,
            cx,
        );
        window.render_frame(cx);
        let position = desktop.update(cx, |view, _| {
            let bounds = view.wire_bounds;
            let p = [bounds[0] + 40., bounds[1] + 50.];
            let geometry = Arc::new(rtview_core::Wireframe {
                vertices: vec![],
                edges: vec![[0, 1]],
            });
            view.projected = vec![super::Projected {
                id: id.clone(),
                mesh: geometry,
                vertices: vec![
                    super::ProjectedPoint {
                        screen: p,
                        depth: 0.,
                        depth_norm: 0.5,
                    },
                    super::ProjectedPoint {
                        screen: [p[0] + 40., p[1]],
                        depth: 0.,
                        depth_norm: 0.5,
                    },
                ],
            }];
            view.selected_roi = None;
            p
        });
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: gpui_kit::point(px(position[0]), px(position[1])),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        assert_eq!(desktop.read(cx).selected_roi.as_ref(), Some(&id));
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_units_keep_original_curves_and_stats_window_opens(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap();
            let ids: Vec<_> = view.rois.iter().map(|r| r.id.clone()).collect();
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve)
            })
            .unwrap();
            cx.notify();
        });
        run_menu(&desktop, crate::menus::MenuCommand::ViewDvh, window, cx);
        let before = desktop.read(cx).curves[0].points.clone();
        window.click("dose-unit", cx);
        window.click("volume-unit", cx);
        window.click("cumulative", cx);
        let view = desktop.read(cx);
        assert!(
            view.plot_settings.relative_dose
                && !view.plot_settings.relative_volume
                && view.plot_settings.differential
        );
        assert_eq!(view.curves[0].points.len(), before.len());
        for (old, current) in before.iter().zip(&view.curves[0].points) {
            assert_eq!((old.dose, old.volume), (current.dose, current.volume));
        }
        window.click("statistics", cx);
    })
    .unwrap();
    cx.update(|cx| assert_eq!(cx.windows().len(), 2));
}

#[gpui_kit::test]
fn stale_generation_cannot_replace_loaded_study_or_append_dvh(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let old_ticket = view.requests.start(0);
            let old_dvh = view.requests.start(5);
            let previous = view.data.as_ref().unwrap().clone();
            let stale = loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap();
            let ids: Vec<_> = view.rois.iter().map(|r| r.id.clone()).collect();
            let mut curves = Vec::new();
            compute_dvh(&previous, &ids, 1., &AtomicBool::new(false), |curve| {
                curves.push(curve)
            })
            .unwrap();
            view.invalidate(false);
            view.receive(Event::Loaded(old_ticket, Ok(stale)), cx);
            view.receive(
                Event::Curve(old_dvh, curves.remove(0), previous.content_revision.clone()),
                cx,
            );
            assert!(std::sync::Arc::ptr_eq(
                &previous,
                view.data.as_ref().unwrap()
            ));
            assert!(view.curves.is_empty());
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn invalid_window_input_is_rejected_and_view_dimensions_match_data(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            assert_eq!(view.views[0].image_size, [8., 7.]);
            assert_eq!(view.views[1].image_size, [8., 6.]);
            assert_eq!(view.views[2].image_size, [7., 6.]);
            view.width_input
                .update(cx, |input, cx| input.set_value("0", window, cx));
            let width = view.width;
            view.apply_window(cx);
            assert_eq!(view.width, width);
            assert!(view.status.contains("大于 0"));
        })
    })
    .unwrap();
}

#[test]
fn rt_selection_follows_dependency_chain_from_committed_uids() {
    let current = rtview_core::RtSelection {
        struct_uid: Some("struct-a".into()),
        plan_uid: Some("plan-a".into()),
        dose_uid: Some("dose-a".into()),
    };
    let structure = super::selection_for(&current, "RTSTRUCT", Some("struct-b".into()));
    assert_eq!(structure.struct_uid.as_deref(), Some("struct-b"));
    assert_eq!(structure.plan_uid, current.plan_uid);
    assert_eq!(structure.dose_uid, current.dose_uid);
    let plan = super::selection_for(&current, "RTPLAN", Some("plan-b".into()));
    assert!(plan.struct_uid.is_none());
    assert_eq!(plan.plan_uid.as_deref(), Some("plan-b"));
    assert_eq!(plan.dose_uid, current.dose_uid);
    for dose in [None, Some(String::new()), Some("dose-b".into())] {
        let next = super::selection_for(&current, "RTDOSE", dose.clone());
        assert!(next.struct_uid.is_none() && next.plan_uid.is_none());
        assert_eq!(next.dose_uid, dose);
    }
}

#[test]
fn unselection_marks_explicit_unload_and_selection_preserves_it() {
    let current = rtview_core::RtSelection {
        struct_uid: Some("struct-a".into()),
        plan_uid: Some("plan-a".into()),
        dose_uid: Some("dose-a".into()),
    };
    // 取消结构：仅 struct 置空，其余保持。
    let unselected = super::unselection_for(&current, "RTSTRUCT");
    assert_eq!(unselected.struct_uid.as_deref(), Some(""));
    assert_eq!(unselected.plan_uid.as_deref(), Some("plan-a"));
    assert_eq!(unselected.dose_uid.as_deref(), Some("dose-a"));
    // 取消后选择计划：结构保持明确不加载，不被引用链重新带出。
    let plan = super::selection_for(&unselected, "RTPLAN", Some("plan-b".into()));
    assert_eq!(plan.struct_uid.as_deref(), Some(""));
    assert_eq!(plan.plan_uid.as_deref(), Some("plan-b"));
    // 取消后选择剂量：结构保持明确不加载；计划按剂量引用链自动回退（既有语义）。
    let dose = super::selection_for(&unselected, "RTDOSE", Some("dose-b".into()));
    assert_eq!(dose.struct_uid.as_deref(), Some(""));
    assert!(dose.plan_uid.is_none());
    assert_eq!(dose.dose_uid.as_deref(), Some("dose-b"));
    // 未取消时选择计划仍清空结构（自动回退语义不变）。
    let plan = super::selection_for(&current, "RTPLAN", Some("plan-b".into()));
    assert!(plan.struct_uid.is_none());
}

#[test]
fn staged_rt_selection_never_mutates_committed_session() {
    use std::sync::{Arc, Mutex};
    let session = Arc::new(Mutex::new(StudySession::demo()));
    let before = session.lock().unwrap().snapshot();
    let selection = rtview_core::RtSelection {
        dose_uid: Some(String::new()),
        ..Default::default()
    };
    let staged = super::selected_study(&session, &selection, &AtomicBool::new(false)).unwrap();
    assert!(staged.snapshot.dose_grid.is_none());
    assert!(staged.dose_disabled);
    assert!(Arc::ptr_eq(&before.pixel_data, &staged.snapshot.pixel_data));
    assert!(Arc::ptr_eq(&before, &session.lock().unwrap().snapshot()));
    assert!(super::selected_study(&session, &selection, &AtomicBool::new(true)).is_err());
    assert!(Arc::ptr_eq(&before, &session.lock().unwrap().snapshot()));
}

#[gpui_kit::test]
fn loaded_selection_resets_old_uids_and_failed_or_cancelled_rt_is_not_committed(
    cx: &mut TestAppContext,
) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let before = view.data.as_ref().unwrap().clone();
            assert_eq!(view.selection.plan_uid.as_deref(), Some("demo.plan"));
            let old_session = view.session.as_ref().unwrap().clone();
            let selection = super::selection_for(&view.selection, "RTDOSE", Some(String::new()));
            let staged =
                super::selected_study(&old_session, &selection, &AtomicBool::new(false)).unwrap();
            let ticket = view.requests.start(0);
            view.requests.cancel(0);
            view.receive(Event::Loaded(ticket, Ok(staged)), cx);
            assert!(std::sync::Arc::ptr_eq(&before, view.data.as_ref().unwrap()));
            assert_eq!(view.selection.dose_uid.as_deref(), Some("demo.dose"));
            assert!(std::sync::Arc::ptr_eq(
                &before,
                &view.session.as_ref().unwrap().lock().unwrap().snapshot()
            ));
            view.select_rt("RTPLAN", Some("failed-plan".into()), cx);
            let ticket = view.requests.start(0);
            view.receive(
                Event::Loaded(
                    ticket,
                    Err(rtview_core::CoreError::Load("fixture failure".into())),
                ),
                cx,
            );
            assert_eq!(view.selection.plan_uid.as_deref(), Some("demo.plan"));
            view.selection.struct_uid = Some("old-directory".into());
            view.selection.dose_uid = Some(String::new());
            let ticket = view.requests.start(0);
            view.receive(
                Event::Loaded(
                    ticket,
                    Ok(loaded(StudySession::demo(), &AtomicBool::new(false)).unwrap()),
                ),
                cx,
            );
            assert_eq!(view.selection.struct_uid.as_deref(), Some("demo.struct"));
            assert_eq!(view.selection.dose_uid.as_deref(), Some("demo.dose"));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn fit_uses_visible_span_but_preserves_global_projection_bbox(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap();
            for roi in data.rois.iter() {
                let mesh = rtview_core::MeshGenerator::new().generate(roi, 1.);
                if let Some(bounds) = super::BoundingBox::from_vertices(&mesh.vertices) {
                    view.mesh_bounds.insert(data.roi_id(roi), bounds);
                    view.bbox = Some(view.bbox.map_or(bounds, |old| old.merge(bounds)));
                }
            }
            let global = view.bbox;
            view.selected_roi = Some(view.rois[0].id.clone());
            view.rois[1].visible[1] = false;
            view.mesh_bounds.insert(
                view.rois[1].id.clone(),
                super::BoundingBox {
                    min: [-1000.; 3],
                    max: [1000.; 3],
                },
            );
            view.fit_wireframe(true, cx);
            assert_eq!(view.camera.zoom, 1.);
            assert_eq!(view.bbox, global);
            view.toggle_roi(0, 1, cx);
            assert_eq!(view.selected_roi, Some(view.rois[0].id.clone()));
            assert!(view.projected.is_empty());
            assert!(view.visible_bbox().is_none());
            view.camera.zoom = 3.;
            view.camera.pan = [7., 9.];
            let camera = view.camera;
            view.fit_wireframe(false, cx);
            assert_eq!(view.camera, camera);
            view.selected_roi = Some(view.rois[0].id.clone());
            view.rois[1].visible[1] = true;
            view.fit_wireframe(true, cx);
            assert_eq!(view.camera, camera);
        });
    })
    .unwrap();
}

fn set_demo_dvh_metadata(view: &mut Desktop, dose_step: f32) {
    let data = view.data.as_ref().unwrap();
    view.dvh_metadata = Some(super::DvhBatchMetadata {
        generation: 7,
        revision: 3,
        dose_step,
        ct_series_uid: data.series_instance_uid.clone(),
        struct_uid: data.struct_uid.clone(),
        plan_uid: data.plan_uid.clone(),
        dose_uid: (!data.dose_uid.is_empty()).then(|| data.dose_uid.clone()),
        dose_disabled: false,
    });
}

#[gpui_kit::test]
fn retired_slice_frame_releases_only_frames_no_longer_displayed(cx: &mut TestAppContext) {
    use super::{ImageKey, ORIENTATIONS, SliceFrame, SliceStatus};
    use std::sync::Arc;

    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, _| {
            view.requests.advance_generation();
            let data = view.data.as_ref().unwrap();
            let geometry = Arc::new(
                rtview_core::compute_slice(
                    data,
                    &rtview_core::SliceRequest {
                        orientation: ORIENTATIONS[0],
                        slice_index: view.voxel[2],
                        window_center: view.center,
                        window_width: view.width,
                        visible_rois: vec![],
                        dose_percentages: vec![],
                    },
                    &AtomicBool::new(false),
                )
                .unwrap(),
            );
            let key = ImageKey {
                data_revision: data.content_revision.clone(),
                axis: 0,
                index: view.voxel[2],
                center: view.center.to_bits(),
                width: view.width.to_bits(),
                levels: view.doses.percentages_key(),
                visible_rois: view
                    .rois
                    .iter()
                    .filter(|roi| roi.visible[0])
                    .map(|roi| roi.id.clone())
                    .collect(),
            };
            let image = Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(geometry.width as u32, geometry.height as u32),
            )]));
            let frame = Arc::new(SliceFrame {
                image,
                geometry,
                key: key.clone(),
            });
            view.cache
                .lock()
                .unwrap()
                .images
                .insert(key.clone(), frame.clone(), 17);
            view.frames[0] = Some(frame);
            view.requested_frames[0] = Some(key);
            view.slice_status[0] = SliceStatus::Ready;
        });
    })
    .unwrap();
    let image = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            desktop.read(cx).frames[0].as_ref().unwrap().image.clone()
        })
        .unwrap();
    cx.update_window(handle, |_, window, cx| {
        assert!(window.has_image_atlas_entry(&image));
        // 即使缓存淘汰，当前槽位仍持帧，atlas 必须保留。
        desktop.update(cx, |view, _| {
            view.cache.lock().unwrap().images.clear();
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        assert!(window.has_image_atlas_entry(&image));
        desktop.update(cx, |view, _| {
            view.frames[0] = None;
            view.slice_status[0] = SliceStatus::Failed;
            view.workspace.set_layout(Mode::Wireframe);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle, |_, window, cx| {
        // 无切片 canvas 的模式也必须回收，不能依赖绘制新影像。
        assert!(!window.has_image_atlas_entry(&image));
        assert!(desktop.read(cx).uploaded_images.borrow().is_empty());
    })
    .unwrap();
}

#[test]
fn export_pair_stages_both_files_and_preserves_existing_csv_on_sidecar_stage_failure() {
    use super::{PendingExport, save_export_pair, sidecar_path};

    let directory = trace_path().with_extension("export-transaction");
    std::fs::create_dir(&directory).unwrap();
    let csv_path = directory.join("result.csv");
    let metadata_path = sidecar_path(&csv_path);
    std::fs::write(&csv_path, b"old csv").unwrap();
    std::fs::write(&metadata_path, b"old metadata").unwrap();

    save_export_pair(
        &csv_path,
        &metadata_path,
        PendingExport {
            csv: b"new csv".to_vec(),
            metadata: b"new metadata".to_vec(),
        },
    )
    .unwrap();
    assert_eq!(std::fs::read(&csv_path).unwrap(), b"new csv");
    assert_eq!(std::fs::read(&metadata_path).unwrap(), b"new metadata");

    std::fs::write(&csv_path, b"preserved csv").unwrap();
    std::fs::remove_file(&metadata_path).unwrap();
    let error = save_export_pair(
        &csv_path,
        &directory
            .join("missing-parent")
            .join("result.metadata.json"),
        PendingExport {
            csv: b"partial csv must not land".to_vec(),
            metadata: b"new metadata".to_vec(),
        },
    )
    .unwrap_err();
    assert!(!error.is_empty());
    assert_eq!(std::fs::read(&csv_path).unwrap(), b"preserved csv");
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
    std::fs::remove_dir_all(directory).unwrap();
}

#[gpui_kit::test]
fn export_busy_rejects_duplicates_and_releases_after_cancel_or_rejection(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap();
            let ids = vec![view.rois[0].id.clone()];
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve);
            })
            .unwrap();
            set_demo_dvh_metadata(view, 1.);
            view.export(cx);
            assert!(view.exporting);
            view.export(cx);
            assert!(view.status.contains("已有导出"));
        });
    })
    .unwrap();
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| None);
    assert!(!cx.did_prompt_for_new_path());
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            assert!(!view.exporting);
            assert_eq!(view.status, "已取消导出");
            view.export(cx);
            assert!(view.exporting);
        });
    })
    .unwrap();
    cx.simulate_new_path_selection(|_| Some(trace_path().with_extension("csv")));
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            assert!(!view.exporting);
            assert!(view.status.contains("未被接收"));
            view.exporting = true;
            let trace = view.requests.untracked_trace(6);
            view.receive(
                Event::Exported(trace, Err("synthetic write failure".into())),
                cx,
            );
            assert!(!view.exporting);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn export_busy_preserves_queued_snapshot_across_patient_close(cx: &mut TestAppContext) {
    use crate::tasks::CpuPool;
    use std::sync::mpsc;
    use std::time::Duration;

    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let directory = trace_path().with_extension("export");
    std::fs::create_dir(&directory).unwrap();
    let csv_path = directory.join("dvh.csv");
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (tx, rx) = async_channel::bounded(8);
    let expected = cx
        .update_window(handle, |_, _, cx| {
            desktop.update(cx, |view, cx| {
                view.pool = CpuPool::new(7, 1);
                view.tx = tx;
                assert!(view.pool.submit(0, move || {
                    started_tx.send(()).unwrap();
                    release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                }));
                started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                let data = view.data.as_ref().unwrap();
                let ids = vec![view.rois[0].id.clone()];
                compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                    view.curves.push(curve);
                })
                .unwrap();
                set_demo_dvh_metadata(view, 1.);
                let expected = view.export_snapshot().0.unwrap().serialize().unwrap();
                view.export(cx);
                expected
            })
        })
        .unwrap();
    cx.simulate_new_path_selection(|_| Some(csv_path.clone()));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            assert!(view.exporting);
            view.export(cx);
            assert!(view.status.contains("已有导出"));
            view.close_patient(window, cx);
            assert!(view.data.is_none());
            assert!(view.exporting);
            view.export(cx);
            assert!(view.status.contains("已有导出"));
        });
    })
    .unwrap();
    assert!(!cx.did_prompt_for_new_path());
    release_tx.send(()).unwrap();
    let result = rx.recv_blocking().unwrap();
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.receive(result, cx);
            assert!(!view.exporting);
            assert!(view.status.contains("已导出"));
            view.pool.shutdown().recv_blocking().unwrap();
        });
    })
    .unwrap();
    assert_eq!(std::fs::read(&csv_path).unwrap(), expected.csv);
    assert_eq!(
        std::fs::read(super::sidecar_path(&csv_path)).unwrap(),
        expected.metadata
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[gpui_kit::test]
fn visible_dvh_stats_and_export_share_roi_identity_and_current_color(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap();
            let ids: Vec<_> = view.rois.iter().map(|r| r.id.clone()).collect();
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |mut curve| {
                curve.name = "同名 ROI".into();
                view.curves.push(curve);
            })
            .unwrap();
            set_demo_dvh_metadata(view, 1.);
            view.toggle_roi(0, 2, cx);
            view.rois[1].color = [12, 34, 56];
            let shown = view.displayed_curves();
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].id, view.rois[1].id);
            let stats: Vec<_> = shown.into_iter().map(rtview_core::statistics).collect();
            assert_eq!(stats.len(), 1);
            let exported = view.export_curves();
            assert_eq!(exported.len(), 1);
            let snapshot = view.export_snapshot().0.unwrap();
            assert_eq!(snapshot.curves, exported);
            assert_eq!(exported[0].color, [12, 34, 56]);
            let csv = String::from_utf8(rtview_core::export_csv(&exported)).unwrap();
            assert_eq!(csv.lines().count(), 2);
            let pending = snapshot.serialize().unwrap();
            let metadata_text = String::from_utf8(pending.metadata).unwrap();
            let metadata: serde_json::Value = serde_json::from_str(&metadata_text).unwrap();
            assert_eq!(metadata["schema_version"], 2);
            assert_eq!(metadata["request_generation"], 7);
            assert_eq!(metadata["request_revision"], 3);
            assert_eq!(metadata["dose_step_gy"], 1.0);
            assert_eq!(metadata["dose_unit"], "Gy");
            assert_eq!(metadata["volume_unit"], "cm3");
            assert_eq!(
                metadata["ct_series_uid"],
                view.data.as_ref().unwrap().series_instance_uid
            );
            assert_eq!(
                metadata["rtstruct_uid"],
                view.data.as_ref().unwrap().struct_uid
            );
            assert_eq!(metadata["rtplan_uid"], view.data.as_ref().unwrap().plan_uid);
            assert_eq!(metadata["dose_disabled"], false);
            assert_eq!(metadata["rois"].as_array().unwrap().len(), 1);
            assert_eq!(metadata["rois"][0]["number"], exported[0].id.number);
            assert_eq!(metadata["rois"][0]["name"], exported[0].name);
            // 覆盖计数随曲线进入 sidecar；CSV 九列不受影响。
            let masked = metadata["rois"][0]["masked_voxels"].as_u64().unwrap();
            let sampled = metadata["rois"][0]["sampled_voxels"].as_u64().unwrap();
            assert!(sampled > 0 && sampled <= masked);
            assert_eq!(sampled, exported[0].coverage.sampled_voxels as u64);
            assert_eq!(pending.csv, rtview_core::export_csv(&exported));
            let frozen = snapshot.serialize().unwrap();
            view.rois[1].color = [90, 80, 70];
            view.rois[1].visible[2] = false;
            view.selection.dose_uid = Some(String::new());
            view.dvh_metadata = None;
            assert_eq!(snapshot.serialize().unwrap().csv, frozen.csv);
            assert_eq!(snapshot.serialize().unwrap().metadata, frozen.metadata);
            view.rois[0].visible[2] = false;
            view.dvh_cache.get_mut().visibility_changed();
            set_demo_dvh_metadata(view, 1.);
            assert!(view.displayed_curves().is_empty());
            assert!(view.export_curves().is_empty());
            view.export(cx);
            assert!(view.status.contains("没有可见"));
            view.rois[0].visible[2] = true;
            view.computing_dvh = true;
            view.export(cx);
            assert!(view.status.contains("仍在计算"));
            view.cancel(cx);
            assert!(view.curves.is_empty());
        });
    })
    .unwrap();
}

#[test]
fn dvh_display_units_use_tenth_cgy_without_rounding_raw_statistics() {
    assert_eq!(super::dvh_dose_text(1.234, false), "123.4");
    assert_eq!(super::dvh_dose_text(0.001, false), "0.1");
    assert_eq!(super::dvh_dose_text(0., false), "0.0");
    assert_eq!(super::dvh_dose_text(50., true), "50.0");
    assert_eq!(super::dvh_metric_text(Some(1.234), true), "123.4");
    assert_eq!(super::dvh_metric_text(Some(1.234), false), "1.23");
    assert_eq!(super::dvh_metric_text(None, true), "—");
}

#[gpui_kit::test]
fn dvh_ui_show_finishes_with_default_gy_step_and_visible_raw_curve(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            for roi in &mut view.rois {
                roi.visible[2] = false;
            }
            view.pool = crate::tasks::CpuPool::new(7, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            let id = view.rois[0].id.clone();
            view.toggle_dvh_selection(Some(&id), cx);
            assert!(view.computing_dvh);
            assert_eq!(view.dvh_metadata.as_ref().unwrap().dose_step, 0.01);
            for _ in 0..2 {
                view.receive(rx.recv_blocking().unwrap(), cx);
            }
            assert!(!view.computing_dvh);
            assert_eq!(view.curves.len(), 1);
            assert_eq!(view.curves[0].id, id);
            assert_eq!(
                view.displayed_curves(),
                view.curves.iter().collect::<Vec<_>>()
            );
            assert_eq!(
                view.curve_stats(0),
                Some(rtview_core::statistics(&view.curves[0]))
            );
            assert_eq!(view.dvh_metadata.as_ref().unwrap().dose_step, 0.01);
            view.pool.shutdown().recv_blocking().unwrap();
        })
    })
    .unwrap();
}

fn demo_dvh_curves(view: &Desktop) -> Vec<rtview_core::DvhCurve> {
    let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
    let mut curves = Vec::new();
    compute_dvh(
        view.data.as_ref().unwrap(),
        &ids,
        1.,
        &AtomicBool::new(false),
        |curve| {
            curves.push(curve);
        },
    )
    .unwrap();
    curves
}

#[gpui_kit::test]
fn dvh_ui_new_source_and_show_without_results_never_submit(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.pool.close();
            let ticket = view.requests.start(0);
            view.receive(
                Event::Loaded(
                    ticket,
                    loaded(StudySession::demo(), &AtomicBool::new(false)),
                ),
                cx,
            );
            assert!(
                view.rois
                    .iter()
                    .all(|roi| roi.visible == [false; 3] && !roi.dvh_selected)
            );
            assert!(!view.computing_dvh);
            assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
            assert!(view.dvh_batch_ids.is_empty());
            assert_eq!(view.dvh_batch_state, "未计算");
            let ticket = view.requests.start(5);
            let id = view.rois[0].id.clone();
            view.toggle_roi_id(&id, 2, cx);
            assert!(view.rois[0].visible[2]);
            view.toggle_all(2, cx);
            view.toggle_all(2, cx);
            view.solo_roi(&id, 2, cx);
            view.restore_solo(2, cx);
            assert!(view.rois.iter().all(|roi| !roi.dvh_selected));
            assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
            assert!(view.displayed_indices().is_empty());
            assert!(!view.computing_dvh && view.requests.is_current(5, &ticket));
            assert!(!ticket.cancel.load(std::sync::atomic::Ordering::Relaxed));
            assert_eq!(view.dvh_batch_state, "未计算");
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_show_round_trip_keeps_results_metadata_stats_and_ticket(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.curves = demo_dvh_curves(view);
            set_demo_dvh_metadata(view, 1.);
            let curves = view.curves.clone();
            let metadata = view.dvh_metadata.clone();
            let stats = view.curve_stats(0).unwrap();
            let ticket = view.requests.start(5);
            view.computing_dvh = true;
            view.dvh_batch_ids = view.rois.iter().map(|roi| roi.id.clone()).collect();
            view.dvh_batch_state = "计算中";
            let batch = view.dvh_batch_ids.clone();
            let members = view.displayed_indices();
            let (plot, bounds) = view.plot_series();
            let key = view.plot_key();
            view.screen_series(
                key,
                bounds,
                [0., 0., 400., 200.],
                &plot,
                &vec![false; plot.len()],
            );
            view.tracker =
                crate::plot::nearest_point(&plot, bounds, [0., 0., 400., 200.], [20., 20.]);
            assert!(view.tracker.is_some());
            view.toggle_all(2, cx);
            assert!(view.tracker.is_none());
            assert!(
                view.rois
                    .iter()
                    .all(|roi| !roi.visible[2] && !roi.dvh_selected)
            );
            assert!(view.dvh_cache.borrow().screen.is_none());
            assert!(view.displayed_indices().is_empty());
            assert!(view.plot_series().0.is_empty());
            assert_eq!(view.dvh_cache.borrow().stats.get(&0), Some(&stats));
            assert!(view.export_curves().is_empty());
            assert!(view.computing_dvh && view.requests.is_current(5, &ticket));
            assert!(!ticket.cancel.load(std::sync::atomic::Ordering::Relaxed));
            view.toggle_all(2, cx);
            assert_eq!(*view.displayed_indices(), *members);
            let (shown, shown_bounds) = view.plot_series();
            assert!(!Arc::ptr_eq(&plot, &shown));
            assert_eq!(*shown, *plot);
            assert_eq!(shown_bounds, bounds);
            assert_eq!(view.curves, curves);
            assert_eq!(view.dvh_metadata, metadata);
            assert_eq!(view.curve_stats(0), Some(stats));
            assert_eq!(view.dvh_batch_ids, batch);
            assert_eq!(view.dvh_batch_state, "计算中");
            assert!(view.computing_dvh && view.requests.is_current(5, &ticket));
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_calculation_selection_auto_submits_by_stable_identity(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.curves = demo_dvh_curves(view);
            let stale_curve = view.curves[0].clone();
            set_demo_dvh_metadata(view, 1.);
            assert!(view.curve_stats(0).is_some());
            view.rois[1].name = view.rois[0].name.clone();
            for roi in &mut view.rois {
                roi.visible[2] = false;
            }
            let id = view.rois[1].id.clone();
            view.select_roi(view.rois[0].id.clone(), cx);
            let focus = view.selected_roi.clone();
            let visible: Vec<_> = view.rois.iter().map(|roi| roi.visible).collect();
            let ticket = view.requests.start(5);
            view.computing_dvh = true;
            view.toggle_dvh_selection(Some(&id), cx);
            assert!(!view.rois[0].dvh_selected && view.rois[1].dvh_selected);
            assert_eq!(view.dvh_batch_ids, vec![id.clone()]);
            // 已关闭线程池，自动提交会立即失败，但必须取消旧批次并清空旧缓存。
            assert_eq!(view.dvh_batch_state, "失败");
            assert!(!view.requests.is_current(5, &ticket));
            assert!(ticket.cancel.load(std::sync::atomic::Ordering::Relaxed));
            assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
            assert!(view.dvh_cache.borrow().stats.is_empty());
            let revision = view.data.as_ref().unwrap().content_revision.clone();
            view.receive(Event::Curve(ticket.clone(), stale_curve, revision), cx);
            view.receive(Event::DvhDone(ticket, Ok(()), 1), cx);
            assert!(view.curves.is_empty());
            assert_eq!(view.dvh_batch_state, "失败");
            let unknown = rtview_core::RoiId {
                struct_uid: "other-struct".into(),
                number: id.number,
            };
            view.toggle_dvh_selection(Some(&unknown), cx);
            assert_eq!(view.dvh_batch_ids, vec![id]);
            view.toggle_dvh_selection(None, cx);
            assert!(view.rois.iter().all(|roi| roi.dvh_selected));
            assert_eq!(
                view.dvh_batch_ids,
                view.rois
                    .iter()
                    .map(|roi| roi.id.clone())
                    .collect::<Vec<_>>()
            );
            let ticket = view.requests.start(5);
            view.computing_dvh = true;
            view.toggle_dvh_selection(None, cx);
            assert!(view.rois.iter().all(|roi| !roi.dvh_selected));
            assert!(!view.requests.is_current(5, &ticket));
            assert!(!view.computing_dvh);
            assert!(view.dvh_batch_ids.is_empty());
            assert_eq!(view.dvh_batch_state, "未计算");
            assert_eq!(view.selected_roi, focus);
            assert!(view.tracker.is_none());
            assert_eq!(
                view.rois.iter().map(|roi| roi.visible).collect::<Vec<_>>(),
                visible
            );
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_empty_selection_preserves_completed_or_running_batch(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            view.curves = demo_dvh_curves(view);
            set_demo_dvh_metadata(view, 1.);
            view.dvh_batch_ids = view.rois.iter().map(|roi| roi.id.clone()).collect();
            let curves = view.curves.clone();
            let metadata = view.dvh_metadata.clone();
            let batch = view.dvh_batch_ids.clone();
            let stats = view.curve_stats(0);
            let members = view.displayed_indices();
            let (plot, _) = view.plot_series();
            let ticket = view.requests.start(5);
            assert!(view.rois.iter().all(|roi| !roi.dvh_selected));
            for computing in [false, true] {
                view.computing_dvh = computing;
                view.dvh_batch_state = if computing { "计算中" } else { "已完成" };
                let state = view.dvh_batch_state;
                view.compute_dvh(cx);
                assert!(view.status.contains("请先勾选"));
                assert_eq!(view.curves, curves);
                assert_eq!(view.dvh_metadata, metadata);
                assert_eq!(view.dvh_batch_ids, batch);
                assert_eq!(view.dvh_batch_state, state);
                assert_eq!(view.computing_dvh, computing);
                assert_eq!(view.curve_stats(0), stats);
                assert!(Arc::ptr_eq(&members, &view.displayed_indices()));
                assert!(Arc::ptr_eq(&plot, &view.plot_series().0));
                assert!(view.requests.is_current(5, &ticket));
                assert!(!ticket.cancel.load(std::sync::atomic::Ordering::Relaxed));
            }
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_explicit_submission_uses_calculation_selection_not_show(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            // 已关闭线程池：提交立即拒绝，仍可检查真实 handler 冻结的计算集合。
            view.rois[0].visible[2] = true;
            view.rois[0].dvh_selected = false;
            view.rois[1].visible[2] = false;
            view.rois[1].dvh_selected = true;
            let selected = view.rois[1].id.clone();
            let previous = view.requests.start(5);
            view.compute_dvh(cx);
            assert_eq!(view.dvh_batch_ids, vec![selected]);
            assert!(!view.requests.is_current(5, &previous));
            assert_eq!(view.dvh_batch_state, "失败");
            assert!(view.status.contains("DVH失败"));
            assert!(!view.computing_dvh);
            assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
            assert!(view.rois[0].visible[2] && !view.rois[0].dvh_selected);
            assert!(!view.rois[1].visible[2] && view.rois[1].dvh_selected);
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_running_batch_accepts_hidden_results_before_step_is_confirmed(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            let curves = demo_dvh_curves(view);
            let submitted = curves[0].id.clone();
            view.rois[0].dvh_selected = true;
            view.rois[1].dvh_selected = false;
            let ticket = view.requests.start(5);
            view.dvh_batch_ids = vec![submitted.clone()];
            view.dvh_batch_state = "计算中";
            view.computing_dvh = true;
            set_demo_dvh_metadata(view, 1.);
            let metadata = view.dvh_metadata.clone();
            view.toggle_all(2, cx);
            // 隐藏曲线或编辑尚未按 Enter 确认的步长，不改变当前批次。
            view.step_input
                .update(cx, |input, cx| input.set_value("2", window, cx));
            assert!(view.requests.is_current(5, &ticket) && view.computing_dvh);
            assert_eq!(view.dvh_batch_ids, vec![submitted.clone()]);
            assert_eq!(view.dvh_metadata, metadata);
            let hidden_members = view.displayed_indices();
            let (hidden_plot, _) = view.plot_series();
            let revision = view.data.as_ref().unwrap().content_revision.clone();
            view.receive(
                Event::Curve(ticket.clone(), curves[0].clone(), revision),
                cx,
            );
            assert_eq!(view.curves, vec![curves[0].clone()]);
            assert!(!view.rois[0].visible[2] && view.rois[0].dvh_selected);
            assert!(Arc::ptr_eq(&hidden_members, &view.displayed_indices()));
            assert!(Arc::ptr_eq(&hidden_plot, &view.plot_series().0));
            assert!(view.export_curves().is_empty());
            view.receive(Event::DvhDone(ticket.clone(), Ok(()), 1), cx);
            assert_eq!(view.dvh_batch_state, "已完成");
            assert!(!view.computing_dvh);
            assert_eq!(view.dvh_metadata, metadata);
            assert_eq!(view.dvh_batch_ids, vec![submitted.clone()]);
            let stats = view.curve_stats(0);
            assert!(stats.is_some());
            view.toggle_roi_id(&submitted, 2, cx);
            assert_eq!(&*view.displayed_indices(), &[0]);
            assert_eq!(view.export_curves().len(), 1);
            assert_eq!(view.curve_stats(0), stats);
            assert!(view.rois[0].dvh_selected && !view.rois[1].dvh_selected);
            assert!(view.requests.is_current(5, &ticket));
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_cancel_failure_and_stale_callbacks_preserve_retry_selection(cx: &mut TestAppContext) {
    use super::{TaskFailure, TaskKind};
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let curves = demo_dvh_curves(view);
            for roi in &mut view.rois {
                roi.visible[2] = false;
            }
            let id = view.rois[0].id.clone();
            view.toggle_dvh_selection(Some(&id), cx);
            let show: Vec<_> = view.rois.iter().map(|roi| roi.visible).collect();
            let revision = view.data.as_ref().unwrap().content_revision.clone();
            for terminal in 0..3 {
                let stale = view.requests.start(5);
                let ticket = view.requests.start(5);
                view.computing_dvh = true;
                view.dvh_batch_state = "计算中";
                view.dvh_batch_ids = vec![id.clone()];
                set_demo_dvh_metadata(view, 1.);
                view.receive(
                    Event::Curve(ticket.clone(), curves[0].clone(), revision.clone()),
                    cx,
                );
                assert!(view.curve_stats(0).is_some());
                let metadata = view.dvh_metadata.clone();
                view.receive(
                    Event::Curve(stale.clone(), curves[1].clone(), revision.clone()),
                    cx,
                );
                view.receive(Event::DvhDone(stale.clone(), Ok(()), 1), cx);
                view.receive(
                    Event::TaskFailed(TaskKind::Dvh, stale, TaskFailure::Panicked),
                    cx,
                );
                assert_eq!(view.curves, vec![curves[0].clone()]);
                assert_eq!(view.dvh_metadata, metadata);
                assert!(view.computing_dvh);
                assert_eq!(view.dvh_batch_state, "计算中");
                match terminal {
                    0 => view.cancel(cx),
                    1 => view.receive(
                        Event::DvhDone(ticket, Err(rtview_core::CoreError::Cancelled), 1),
                        cx,
                    ),
                    _ => view.receive(
                        Event::TaskFailed(TaskKind::Dvh, ticket, TaskFailure::Panicked),
                        cx,
                    ),
                }
                assert_eq!(
                    view.dvh_batch_state,
                    if terminal < 2 { "已取消" } else { "失败" }
                );
                assert!(!view.computing_dvh);
                assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
                assert!(view.dvh_cache.borrow().stats.is_empty());
                assert!(view.displayed_indices().is_empty());
                assert!(view.export_snapshot().0.is_none());
                assert!(view.rois[0].dvh_selected && !view.rois[1].dvh_selected);
                assert_eq!(
                    view.rois.iter().map(|roi| roi.visible).collect::<Vec<_>>(),
                    show
                );
            }
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_source_inherits_selection_by_identity_but_invalidates_results(cx: &mut TestAppContext) {
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let selected = view.rois[0].id.clone();
            view.rois[0].dvh_selected = true;
            view.rois[0].visible = [true, false, true];
            view.rois[1].visible = [false, true, false];
            view.curves = demo_dvh_curves(view);
            set_demo_dvh_metadata(view, 1.);
            view.dvh_batch_ids = vec![selected.clone()];
            view.dvh_batch_state = "计算中";
            view.computing_dvh = true;
            let curves = view.curves.clone();
            let stale_dvh = view.requests.start(5);
            let stats = view.curve_stats(0);
            assert!(stats.is_some());
            let mut next = super::selected_study(
                view.session.as_ref().unwrap(),
                &rtview_core::RtSelection {
                    dose_uid: Some(String::new()),
                    ..Default::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            // 即使展示顺序变化，也只按完整 RoiId 继承，不按下标继承。
            Arc::make_mut(&mut Arc::make_mut(&mut next.snapshot).rois).reverse();
            let load = view.requests.start(0);
            view.receive(Event::Loaded(load, Ok(next)), cx);
            assert!(view.data.as_ref().unwrap().dose_grid.is_none());
            assert_eq!(
                view.rois
                    .iter()
                    .filter(|roi| roi.dvh_selected)
                    .map(|roi| &roi.id)
                    .collect::<Vec<_>>(),
                vec![&selected]
            );
            assert_eq!(
                view.rois
                    .iter()
                    .find(|roi| roi.id == selected)
                    .unwrap()
                    .visible,
                [true, false, true]
            );
            assert!(!view.computing_dvh && view.curves.is_empty() && view.dvh_metadata.is_none());
            assert!(view.dvh_cache.borrow().stats.is_empty());
            assert!(view.dvh_batch_ids.is_empty());
            assert_eq!(view.dvh_batch_state, "未计算");
            let revision = view.data.as_ref().unwrap().content_revision.clone();
            view.receive(
                Event::Curve(stale_dvh.clone(), curves[0].clone(), revision),
                cx,
            );
            view.receive(Event::DvhDone(stale_dvh, Ok(()), 1), cx);
            assert!(view.curves.is_empty());
            assert_eq!(view.dvh_batch_state, "未计算");
            // 同结构恢复剂量时，沿用已勾选的 ROI 并自动提交新批次。
            let next = super::selected_study(
                view.session.as_ref().unwrap(),
                &rtview_core::RtSelection::default(),
                &AtomicBool::new(false),
            )
            .unwrap();
            let load = view.requests.start(0);
            view.receive(Event::Loaded(load, Ok(next)), cx);
            assert_eq!(view.dvh_batch_ids, vec![selected]);
            assert_eq!(view.dvh_batch_state, "失败"); // 夹具线程池已关闭。
            // 同一 Store、相同 UID 但 STRUCT 内容变更，计算选择也必须回到默认。
            let mut next = super::selected_study(
                view.session.as_ref().unwrap(),
                &rtview_core::RtSelection::default(),
                &AtomicBool::new(false),
            )
            .unwrap();
            Arc::make_mut(&mut next.snapshot).rt_content_revisions[0] =
                Some("ui-changed-struct".into());
            let load = view.requests.start(0);
            view.receive(Event::Loaded(load, Ok(next)), cx);
            assert!(
                view.rois
                    .iter()
                    .all(|roi| !roi.dvh_selected && roi.visible == [false; 3])
            );
            view.rois[0].dvh_selected = true;
            view.rois[0].visible[2] = true;
            let load = view.requests.start(0);
            view.receive(
                Event::Loaded(load, loaded(StudySession::demo(), &AtomicBool::new(false))),
                cx,
            );
            // 新 Store 即便复用 demo UID，也不继承旧来源的选择。
            assert!(
                view.rois
                    .iter()
                    .all(|roi| !roi.dvh_selected && roi.visible == [false; 3])
            );
            assert!(view.curves.is_empty() && view.dvh_metadata.is_none());
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_table_keeps_all_rois_and_hidden_raw_stats_by_identity(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let curves = demo_dvh_curves(view);
            // 仅第二个 ROI 有结果：表格行号与曲线下标不同，同名也不能串行。
            view.curves = vec![curves[1].clone()];
            view.rois[1].name = view.rois[0].name.clone();
            view.rois[1].color = [12, 34, 56];
            view.rois[1].visible[2] = false;
            view.rois[0].dvh_selected = true;
            view.dvh_batch_ids = vec![view.rois[1].id.clone()];
            view.dvh_batch_state = "已完成";
            set_demo_dvh_metadata(view, 1.);
            let expected = view.curve_stats(0);
            let rows = view.dvh_rows();
            assert_eq!(rows.len(), view.rois.len());
            assert_eq!(rows[0].id, view.rois[0].id);
            assert_eq!(rows[0].name, rows[1].name);
            assert!(rows[0].show);
            assert!(rows[0].stats.is_none() && rows[0].coverage.is_none());
            assert_eq!(rows[1].id, curves[1].id);
            assert_eq!(rows[1].color, [12, 34, 56]);
            assert!(!rows[1].show);
            assert_eq!(rows[1].stats, expected);
            assert_eq!(rows[1].coverage, curves[1].coverage.sampled_fraction());
            assert!(view.displayed_indices().is_empty() && view.export_curves().is_empty());
            assert_eq!(view.dvh_cache.borrow().stats.len(), 1);
            let id = view.rois[1].id.clone();
            view.toggle_roi_id(&id, 2, cx);
            view.plot_settings.differential = true;
            view.plot_settings.relative_dose = true;
            view.plot_settings.relative_volume = true;
            view.dvh_cache.get_mut().presentation_changed();
            let shown = view.dvh_rows();
            assert_eq!(shown.len(), rows.len());
            assert_eq!(shown[1].stats, expected);
            assert_eq!(shown[1].coverage, rows[1].coverage);
            assert!(shown[1].show);
            assert_eq!(view.curves, vec![curves[1].clone()]);
            assert_eq!(view.export_curves().len(), 1);
            // 部分批次的统计可审阅，但仍不得导出为完整结果。
            view.computing_dvh = true;
            assert_eq!(view.dvh_rows()[1].stats, expected);
            assert!(view.export_snapshot().0.is_none());
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_ui_analysis_layout_changes_preserve_batch_and_restore_defaults(cx: &mut TestAppContext) {
    use crate::workspace::{
        AnalysisMode, AnalysisPane, DoseImageMode, DoseOrientation, WorkspaceTab,
    };
    use std::sync::Arc;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, _| {
            view.curves = demo_dvh_curves(view);
            set_demo_dvh_metadata(view, 1.);
            let curves = view.curves.clone();
            let metadata = view.dvh_metadata.clone();
            let stats = view.curve_stats(0);
            let (plot, _) = view.plot_series();
            let ticket = view.requests.start(5);
            view.workspace.select(WorkspaceTab::Dose);
            assert_eq!(view.workspace.layout, Mode::Dvh);
            // 剂量图像模式/排列仅影响影像+DVH 布局；显式切换后验证分面可见性。
            view.workspace.set_layout(Mode::DoseDvh);
            for orientation in [DoseOrientation::Horizontal, DoseOrientation::Vertical] {
                view.workspace.set_dose_orientation(orientation);
                assert_eq!(view.workspace.dose_orientation, orientation);
                for image_mode in [DoseImageMode::ThreeView, DoseImageMode::Axial] {
                    view.workspace.set_dose_image_mode(image_mode);
                    let expected = if image_mode == DoseImageMode::ThreeView {
                        [true; 3]
                    } else {
                        [true, false, false]
                    };
                    for compact in [false, true] {
                        assert_eq!(view.workspace.visible_viewers(compact), (expected, false));
                    }
                    for mode in [
                        AnalysisMode::Curves,
                        AnalysisMode::Statistics,
                        AnalysisMode::SideBySide,
                    ] {
                        view.workspace.set_analysis_mode(mode);
                        assert_eq!(view.workspace.shows_dvh(), mode != AnalysisMode::Statistics);
                        assert_eq!(
                            view.workspace.shows_statistics(),
                            mode != AnalysisMode::Curves
                        );
                        for pane in [AnalysisPane::Curves, AnalysisPane::Statistics] {
                            view.workspace.toggle_analysis_maximized(pane);
                            assert_eq!(view.workspace.visible_viewers(false), ([false; 3], false));
                            assert_eq!(view.workspace.shows_dvh(), pane == AnalysisPane::Curves);
                            assert_eq!(
                                view.workspace.shows_statistics(),
                                pane == AnalysisPane::Statistics
                            );
                            view.workspace.toggle_analysis_maximized(pane);
                            assert_eq!(view.workspace.analysis_mode, mode);
                            assert_eq!(view.workspace.visible_viewers(false), (expected, false));
                        }
                    }
                }
            }
            view.workspace
                .set_dose_orientation(DoseOrientation::Horizontal);
            view.workspace.set_dose_image_mode(DoseImageMode::ThreeView);
            view.workspace.set_analysis_mode(AnalysisMode::Statistics);
            view.workspace
                .toggle_analysis_maximized(AnalysisPane::Statistics);
            view.workspace.reset_layout();
            assert_eq!(view.workspace.dose_orientation, DoseOrientation::Vertical);
            assert_eq!(view.workspace.dose_image_mode, DoseImageMode::Axial);
            assert_eq!(view.workspace.analysis_mode, AnalysisMode::SideBySide);
            assert!(view.workspace.analysis_maximized.is_none());
            assert_eq!(view.curves, curves);
            assert_eq!(view.dvh_metadata, metadata);
            assert_eq!(view.curve_stats(0), stats);
            assert!(Arc::ptr_eq(&plot, &view.plot_series().0));
            assert!(view.requests.is_current(5, &ticket));
            assert!(!view.computing_dvh);
        })
    })
    .unwrap();
}

#[gpui_kit::test]
fn dvh_lazy_caches_reuse_results_and_invalidate_by_dependency(cx: &mut TestAppContext) {
    use std::sync::Arc;

    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap();
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                view.curves.push(curve);
            })
            .unwrap();

            let members = view.displayed_indices();
            let members_again = view.displayed_indices();
            assert!(Arc::ptr_eq(&members, &members_again));
            let (first, bounds) = view.plot_series();
            let (again, again_bounds) = view.plot_series();
            assert!(Arc::ptr_eq(&first, &again));
            assert_eq!(bounds, again_bounds);
            assert_eq!(first.len(), view.displayed_curves().len());

            let visible_index = view.displayed_indices()[0];
            let expected = rtview_core::statistics(&view.curves[visible_index]);
            assert_eq!(view.curve_stats(visible_index), Some(expected.clone()));
            assert_eq!(view.dvh_cache.borrow().stats.len(), 1);
            assert_eq!(view.curve_stats(visible_index), Some(expected));
            assert_eq!(view.dvh_cache.borrow().stats.len(), 1);

            let key = view.plot_key();
            let rect = [10., 20., 300., 200.];
            let dashed = vec![true; first.len()];
            let screen = view.screen_series(key, bounds, rect, &first, &dashed);
            let screen_again = view.screen_series(key, bounds, rect, &first, &dashed);
            assert!(Arc::ptr_eq(&screen, &screen_again));
            assert_eq!(screen[0].points[0], bounds.to_screen(first[0][0], rect));
            let resized = view.screen_series(
                key,
                bounds,
                [rect[0], rect[1], rect[2] + 1., rect[3]],
                &first,
                &dashed,
            );
            assert!(!Arc::ptr_eq(&screen, &resized));

            view.rois[0].color = [12, 34, 56];
            let current_rect = [rect[0], rect[1], rect[2] + 1., rect[3]];
            assert!(Arc::ptr_eq(
                &resized,
                &view.screen_series(key, bounds, current_rect, &first, &dashed)
            ));

            view.toggle_roi(0, 2, cx);
            assert!(view.dvh_cache.borrow().screen.is_none());
            let (hidden, _) = view.plot_series();
            assert_eq!(hidden.len(), first.len() - 1);
            assert!(!Arc::ptr_eq(&first, &hidden));

            view.plot_settings.differential = true;
            view.dvh_cache.get_mut().presentation_changed();
            let (differential, _) = view.plot_series();
            assert!(!Arc::ptr_eq(&hidden, &differential));
            assert_eq!(view.dvh_cache.borrow().stats.len(), 1);

            let (before_hidden_append, _) = view.plot_series();
            let hidden_curve = view.curves[0].clone();
            view.rois[0].visible[2] = false;
            view.visibility_changed(2, cx);
            let (without_curve, _) = view.plot_series();
            view.curves.push(hidden_curve);
            let (after_hidden_append, _) = view.plot_series();
            assert!(Arc::ptr_eq(&without_curve, &after_hidden_append));
            assert!(!Arc::ptr_eq(&before_hidden_append, &after_hidden_append));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn isodose_edit_changes_both_cache_keys_without_changing_gray_or_accepting_stale_frames(
    cx: &mut TestAppContext,
) {
    use rtview_core::{Orientation, SliceRequest, compute_slice};
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            let ticket = view.requests.start(1);
            let key = super::ImageKey {
                data_revision: view.data.as_ref().unwrap().content_revision.clone(),
                axis: 0,
                index: view.voxel[2],
                center: view.center.to_bits(),
                width: view.width.to_bits(),
                levels: view.doses.percentages_key(),
                visible_rois: view
                    .rois
                    .iter()
                    .filter(|roi| roi.visible[0])
                    .map(|roi| roi.id.clone())
                    .collect(),
            };
            let request = SliceRequest {
                orientation: Orientation::Axial,
                slice_index: key.index,
                window_center: view.center,
                window_width: view.width,
                visible_rois: vec![],
                dose_percentages: view.doses.percentages.to_vec(),
            };
            let before = compute_slice(
                view.data.as_ref().unwrap(),
                &request,
                &AtomicBool::new(false),
            )
            .unwrap();
            let frame = std::sync::Arc::new(super::SliceFrame {
                image: std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
                    image::RgbaImage::new(before.width as u32, before.height as u32),
                )])),
                geometry: std::sync::Arc::new(before),
                key: key.clone(),
            });
            view.cache
                .lock()
                .unwrap()
                .images
                .insert(key.clone(), frame.clone(), 1);
            view.cache.lock().unwrap().geometry.insert(
                (
                    key.data_revision.clone(),
                    0,
                    key.index,
                    key.levels,
                    key.visible_rois.clone(),
                ),
                frame.geometry.clone(),
                1,
            );
            view.dose_inputs[5].update(cx, |input, cx| input.set_value("20", window, cx));
            view.apply_dose_level(5, cx);
            let mut next_key = key.clone();
            next_key.levels = view.doses.percentages_key();
            assert!(view.cache.lock().unwrap().images.get(&next_key).is_none());
            assert!(
                view.cache
                    .lock()
                    .unwrap()
                    .geometry
                    .get(&(
                        next_key.data_revision.clone(),
                        0,
                        next_key.index,
                        next_key.levels,
                        next_key.visible_rois.clone()
                    ))
                    .is_none()
            );
            let after = compute_slice(
                view.data.as_ref().unwrap(),
                &SliceRequest {
                    dose_percentages: view.doses.percentages.to_vec(),
                    ..request
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(frame.geometry.gray, after.gray);
            assert!(
                frame
                    .geometry
                    .dose_contours
                    .iter()
                    .any(|c| c.percentage == 50.)
            );
            assert!(!after.dose_contours.iter().any(|c| c.percentage == 50.));
            view.receive(Event::Slice(0, ticket, Ok(frame), 0), cx);
            assert!(view.frames[0].is_none());
            let levels = view.doses.percentages_key();
            let current = view.requests.start(1);
            view.doses.absolute = true;
            view.sync_dose_inputs(window, cx);
            assert_eq!(view.doses.percentages_key(), levels);
            assert!(view.requests.is_current(1, &current));
            view.dose_inputs[5].update(cx, |input, cx| input.set_value("NaN", window, cx));
            view.apply_dose_level(5, cx);
            assert_eq!(view.doses.percentages_key(), levels);
            assert!(view.requests.is_current(1, &current));
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn slider_events_update_slice_and_crosshair_without_feedback_loops(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let slider = desktop.read(cx).slice_sliders[1].clone();
        assert_eq!(slider.read(cx).max_value(), 6.);
        let bounds = slider.read(cx).bounds();
        assert!(bounds.size.width > px(0.));
        slider.update(cx, |slider, cx| {
            slider.update_value_by_position(
                gpui_kit::Axis::Horizontal,
                bounds.top_right(),
                false,
                window,
                cx,
            )
        });
        assert_eq!(slider.read(cx).value().end(), 6.);
    })
    .unwrap();
    // GPUI 在本轮实体更新结束后派发订阅事件。
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(desktop.read(cx).voxel, [4, 6, 3]);
        desktop.update(cx, |view, cx| {
            view.set_slice(0, f32::NAN, cx);
            assert_eq!(view.voxel[2], 3);
            view.set_slice(0, 99., cx);
            view.sync_slice_sliders(window, cx);
            assert_eq!(view.voxel[2], 5);
            assert_eq!(view.slice_sliders[0].read(cx).value().end(), 5.);
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn statistics_window_closes_and_reopens_without_duplicate_windows(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| view.show_stats(cx))
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(cx.windows().len(), 2);
        desktop
            .read(cx)
            .stats_window
            .unwrap()
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    });
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| view.show_stats(cx))
    })
    .unwrap();
    cx.update(|cx| assert_eq!(cx.windows().len(), 2));
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| view.show_stats(cx))
    })
    .unwrap();
    cx.update(|cx| assert_eq!(cx.windows().len(), 2));
}

/// P0：逐曲线绘图点缓存——新增曲线时复用旧点集，stamp/curves_reset 失效。
#[gpui_kit::test]
fn dvh_per_curve_points_reuse_on_append_and_invalidate_by_stamp(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, cx| {
            let data = view.data.as_ref().unwrap();
            let ids: Vec<_> = view.rois.iter().map(|roi| roi.id.clone()).collect();
            let mut curves = Vec::new();
            compute_dvh(data, &ids, 1., &AtomicBool::new(false), |curve| {
                curves.push(curve);
            })
            .unwrap();
            assert!(curves.len() >= 2);

            view.curves.push(curves[0].clone());
            view.dvh_cache.get_mut().curve_appended(true);
            let (first, _) = view.plot_series();
            assert_eq!(first.len(), 1);
            let per_curve = view
                .dvh_cache
                .borrow()
                .per_curve
                .clone()
                .expect("per_curve populated");
            assert_eq!(per_curve.1.len(), 1);

            // 追加曲线：旧曲线点集复用，仅新曲线计算。
            view.curves.push(curves[1].clone());
            view.dvh_cache.get_mut().curve_appended(true);
            let (second, _) = view.plot_series();
            assert_eq!(second.len(), 2);
            let per_curve = view.dvh_cache.borrow().per_curve.clone().unwrap();
            assert_eq!(per_curve.1.len(), 2);

            // 显示设置变化：stamp 失效，全部重算。
            view.plot_settings.differential = true;
            view.dvh_cache.get_mut().presentation_changed();
            let (differential, _) = view.plot_series();
            assert_eq!(differential.len(), 2);
            let per_curve = view.dvh_cache.borrow().per_curve.clone().unwrap();
            assert!(per_curve.0.settings[0]);
            assert_eq!(per_curve.1.len(), 2);

            // curves_reset 清空逐曲线缓存。
            view.dvh_cache.get_mut().curves_reset();
            assert!(view.dvh_cache.borrow().per_curve.is_none());
        })
    })
    .unwrap();
}

/// P0：偏好后台写入——固定窗口内合并为最新一份，通道关闭后写完退出。
#[test]
fn prefs_writer_coalesces_rapid_saves_and_writes_latest() {
    use crate::settings::Preferences;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    let (tx, rx) = mpsc::channel();
    let mut expected = String::new();
    for index in 0..3 {
        let mut prefs = Preferences::default();
        prefs.workspace.dvh_sort = format!("batch-{index}");
        expected = format!("batch-{index}");
        tx.send(prefs).unwrap();
    }
    let writes = Arc::new(Mutex::new(Vec::new()));
    let sink = writes.clone();
    // 先入队再启动 writer：三条偏好确定性地落在同一窗口内，触发“合并为最新”路径。
    let handle = std::thread::spawn(move || {
        super::prefs_writer_loop(rx, |prefs| {
            sink.lock().unwrap().push(prefs.clone());
            Ok(())
        })
    });
    drop(tx);
    handle.join().unwrap();
    let writes = writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].workspace.dvh_sort, expected);
}

/// SFRT 全链路：创建请求 → 后台 lane 10 生成 → SfrtDone 落地 ROI 工作副本，并渲染右栏 SFRT 模块。
#[gpui_kit::test]
fn sfrt_create_lands_generated_rois_through_task_pipeline(cx: &mut TestAppContext) {
    use crate::tasks::CpuPool;
    use sfrt_core::{ScartMode, SfRtAlgorithm};
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(11, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            // SCART 小 margin：demo ROI（4×3×3mm）侵蚀 0.5mm 后产生非空 STV。
            view.sfrt_algorithm = SfRtAlgorithm::Scart {
                mode: ScartMode::Margin { mm: 0.5 },
                shell: false,
            };
            view.sfrt_inputs[2].update(cx, |input, cx| input.set_value("0.5", window, cx));
            // demo ROI 无 GTV/CTV/PTV 名称：显式指定目标（显式选择优先于靶区过滤）。
            view.sfrt_roi = Some(view.rois[0].id.clone());
            let before = view.rois.len();
            view.create_sfrt(cx);
            assert!(view.sfrt_generating);
            let event = rx.recv_blocking().unwrap();
            view.receive(event, cx);
            assert!(!view.sfrt_generating);
            assert_eq!(view.rois.len(), before + 1);
            let last = view.rois.last().unwrap();
            assert!(last.visible[0] && last.visible[1] && !last.dvh_selected);
            assert!(
                view.data
                    .as_ref()
                    .unwrap()
                    .content_revision
                    .contains("runtime:sfrt")
            );
            assert!(view.status.contains("SFRT"));
            view.pool.shutdown().recv_blocking().unwrap();
        });
        // SFRT 参数已移入右栏模块：打开检查器与 SFRT 模块，验证渲染不 panic 且控件可见。
        desktop.update(cx, |view, cx| {
            view.reveal_module(crate::modules::Module::Sfrt, cx);
            // 仅展开 SFRT 模块：其余模块会把内容推出检查器视口（visible 要求未被裁剪）。
            view.module_prefs.open.clear();
            view.module_prefs.open.insert(crate::modules::Module::Sfrt);
            // SCART 无 rings/body 仅产生 1 个主轮廓 ROI。
            assert_eq!(view.sfrt_roi_ids.len(), 1);
        });
        window.render_frame(cx);
        assert!(window.find("sfrt-target").visible());
        assert!(window.find("sfrt-create").visible());
        assert!(window.find("sfrt-roi-0-0").visible());
    });
}

/// CVT3D 全链路：不侵蚀，demo ROI 质心生成单球（R/D 取输入槽默认 5/7.5），clip 栅格化落地非空轮廓。
#[gpui_kit::test]
fn sfrt_cvt3d_lands_generated_roi_through_task_pipeline(cx: &mut TestAppContext) {
    use crate::tasks::CpuPool;
    use sfrt_core::SfRtAlgorithm;
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.pool = CpuPool::new(11, 1);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            view.sfrt_algorithm = SfRtAlgorithm::Cvt3D {
                radius: 7.5,
                spacing: 30.0,
                clip: true,
            };
            // demo ROI 无 GTV/CTV/PTV 名称：显式指定目标（显式选择优先于靶区过滤）。
            view.sfrt_roi = Some(view.rois[0].id.clone());
            let before = view.rois.len();
            view.create_sfrt(cx);
            assert!(view.sfrt_generating);
            let event = rx.recv_blocking().unwrap();
            view.receive(event, cx);
            assert!(!view.sfrt_generating);
            assert_eq!(view.rois.len(), before + 1);
            let last = view.rois.last().unwrap();
            assert!(last.visible[0] && last.visible[1] && !last.dvh_selected);
            assert!(
                view.data
                    .as_ref()
                    .unwrap()
                    .content_revision
                    .contains("runtime:sfrt")
            );
            view.pool.shutdown().recv_blocking().unwrap();
        });
        desktop.update(cx, |view, cx| {
            view.reveal_module(crate::modules::Module::Sfrt, cx);
            view.module_prefs.open.clear();
            view.module_prefs.open.insert(crate::modules::Module::Sfrt);
            // CVT3D 无 rings/body 仅产生 1 个主轮廓 ROI。
            assert_eq!(view.sfrt_roi_ids.len(), 1);
        });
        window.render_frame(cx);
        // CVT3D 控制臂：R/D 参数单元与 clip/body/rings 开关可见。
        assert!(window.find("sfrt-clip").visible());
        assert!(window.find("sfrt-body").visible());
        assert!(window.find("sfrt-rings").visible());
    });
}

#[gpui_kit::test]
fn sfrt_workspace_moves_sfrt_module_second_after_info(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, _, cx| {
        desktop.update(cx, |view, _| {
            use crate::modules::Module;
            use crate::workspace::WorkspaceTab;
            // 默认工作区：Module::ALL 顺序。
            assert_eq!(view.module_order()[0], Module::Plan);
            assert_eq!(view.module_order()[1], Module::Isodose);
            // 切换到 SFRT 工作区：SFRT 前置到第二位置（信息之后）。
            view.workspace.tab = WorkspaceTab::Sfrt;
            let order = view.module_order();
            assert_eq!(order[0], Module::Plan);
            assert_eq!(order[1], Module::Sfrt);
            assert_eq!(order[2], Module::Isodose);
            // 切回 2D 工作区：恢复默认顺序。
            view.workspace.tab = WorkspaceTab::Structures;
            assert_eq!(view.module_order()[1], Module::Isodose);
        });
    });
}

#[test]
fn sfrt_target_rois_filter_limits_to_target_names() {
    assert!(super::is_target_roi_name("GTV"));
    assert!(super::is_target_roi_name("GTVn"));
    assert!(super::is_target_roi_name("ctv-1"));
    assert!(super::is_target_roi_name("PTV_70"));
    assert!(!super::is_target_roi_name("Rectangle"));
    assert!(!super::is_target_roi_name("Bladder"));
    // 子串匹配（宽松语义）：GTVM 含 GTV 视为靶区类。
    assert!(super::is_target_roi_name("GTVM"));
}

#[gpui_kit::test]
fn sfrt_module_keeps_algorithm_dropdown_after_target_roi_switch(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            // 模拟在目标 ROI 下拉中选择第二个结构。
            view.sfrt_roi = Some(view.rois[1].id.clone());
            cx.notify();
            // SFRT 参数已移入右栏模块：打开检查器与 SFRT 模块，仅展开它使控件位于视口内。
            view.reveal_module(crate::modules::Module::Sfrt, cx);
            view.module_prefs.open.clear();
            view.module_prefs.open.insert(crate::modules::Module::Sfrt);
        });
        window.render_frame(cx);
        // 回归保护：切换目标 ROI 后模块不再因提前返回而坍缩，目标/算法下拉保持可见。
        assert!(window.find("sfrt-algorithm").visible());
        assert!(window.find("sfrt-target").visible());
        desktop.update(cx, |view, _| {
            assert_eq!(
                view.sfrt_target().map(|roi| roi.id.clone()),
                Some(view.rois[1].id.clone())
            );
        });
    });
}

#[gpui_kit::test]
fn roi_rename_updates_session_and_list(cx: &mut TestAppContext) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        let id = desktop.read(cx).rois[0].id.clone();
        desktop.update(cx, |view, cx| {
            // 进入重命名：行内渲染输入框与确认/取消按钮。
            view.roi_renaming = Some(id.clone());
            view.roi_rename_input
                .update(cx, |input, cx| input.set_value("GTV_new", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("roi-rename-commit").is_some());
        assert!(window.try_find("roi-rename-cancel").is_some());
        desktop.update(cx, |view, cx| {
            view.commit_roi_rename(cx);
            assert!(view.roi_renaming.is_none());
            assert_eq!(view.rois[0].name, "GTV_new");
            assert!(
                view.data
                    .as_ref()
                    .unwrap()
                    .roi(&id)
                    .is_some_and(|roi| roi.name == "GTV_new")
            );
            // 空名称拒绝重命名，原名保持不变。
            view.roi_renaming = Some(id.clone());
            view.roi_rename_input
                .update(cx, |input, cx| input.set_value("   ", window, cx));
            view.commit_roi_rename(cx);
            assert_eq!(view.rois[0].name, "GTV_new");
            assert!(view.roi_renaming.is_none());
        });
    });
}
