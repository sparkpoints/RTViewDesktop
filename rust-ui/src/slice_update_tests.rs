use super::*;
use crate::app::{ORIENTATIONS, SliceFrame, SliceStatus};
use crate::tasks::{CpuPool, RequestTracker};
use std::sync::Arc;

fn frame_for(view: &Desktop, index: usize) -> Arc<SliceFrame> {
    let mut key = view.slice_key(0).unwrap();
    key.index = index;
    let geometry = Arc::new(
        rtview_core::compute_slice(
            view.data.as_ref().unwrap(),
            &rtview_core::SliceRequest {
                orientation: ORIENTATIONS[0],
                slice_index: index,
                window_center: view.center,
                window_width: view.width,
                visible_rois: key.visible_rois.clone(),
                dose_percentages: view.doses.percentages.to_vec(),
            },
            &AtomicBool::new(false),
        )
        .unwrap(),
    );
    let pixels = geometry
        .gray
        .iter()
        .flat_map(|g| [*g, *g, *g, 255])
        .collect();
    let buffer =
        image::RgbaImage::from_raw(geometry.width as u32, geometry.height as u32, pixels).unwrap();
    Arc::new(SliceFrame {
        image: Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(buffer)])),
        geometry,
        key,
    })
}

fn accept(view: &mut Desktop, frame: Arc<SliceFrame>, cx: &mut gpui_kit::Context<Desktop>) {
    view.voxel[2] = frame.key.index;
    view.paint_revisions[0].set(view.paint_revisions[0].get().wrapping_add(1));
    let ticket = view.requests.start(1);
    view.requested_frames[0] = Some(frame.key.clone());
    view.slice_status[0] = SliceStatus::Pending;
    view.receive(Event::Slice(0, ticket, Ok(frame), 0), cx);
}

#[gpui_kit::test]
fn slice_update_keeps_painted_frame_deduplicates_pending_and_accepts_latest(
    cx: &mut TestAppContext,
) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        let (rx, original, first_ticket) = desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::ImageSingle);
            view.sync_viewer_demand(false);
            view.pool = CpuPool::new(10, 1);
            view.requests = RequestTracker::new(10);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            view.request_slice(0);
            let Event::Slice(0, ticket, Ok(frame), _) = rx.recv_blocking().unwrap() else {
                panic!("expected initial slice");
            };
            view.request_slice(0);
            assert!(view.requests.is_current(1, &ticket));
            assert!(view.requests.is_pending(1));
            assert!(!ticket.cancel.load(std::sync::atomic::Ordering::Acquire));
            view.receive(Event::Slice(0, ticket.clone(), Ok(frame.clone()), 0), cx);
            (rx, frame, ticket)
        });
        window.render_frame(cx);
        assert!(desktop.read(cx).frame_is_displayed(0, &original));
        let target = desktop.update(cx, |view, cx| {
            let count = view.data.as_ref().unwrap().slice_count;
            assert!(count >= 3);
            view.set_slice(0, ((original.key.index + 1) % count) as f32, cx);
            view.set_slice(0, ((original.key.index + 2) % count) as f32, cx);
            assert_eq!(view.slice_status[0], SliceStatus::Pending);
            view.receive(Event::Slice(0, first_ticket, Ok(original.clone()), 0), cx);
            assert_eq!(view.slice_status[0], SliceStatus::Pending);
            view.voxel[2]
        });
        window.render_frame(cx);
        assert!(desktop.read(cx).frame_is_displayed(0, &original));
        assert!(desktop.read(cx).cursor_patient.is_none());
        desktop.update(cx, |view, cx| {
            while view.slice_status[0] == SliceStatus::Pending {
                view.receive(rx.recv_blocking().unwrap(), cx);
            }
            assert_eq!(view.slice_status[0], SliceStatus::Ready);
            assert_eq!(view.frames[0].as_ref().unwrap().key.index, target);
            view.pool.shutdown().recv_blocking().unwrap();
        });
        window.render_frame(cx);
        let view = desktop.read(cx);
        assert!(view.frame_is_displayed(0, view.frames[0].as_ref().unwrap()));
        assert!(!view.frame_is_displayed(0, &original));
    })
    .unwrap();
}

#[gpui_kit::test]
fn slice_update_upload_failure_falls_back_and_close_rejects_deferred_failure(
    cx: &mut TestAppContext,
) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    let original = cx
        .update_window(handle, |_, window, cx| {
            let frame = desktop.update(cx, |view, cx| {
                view.workspace.set_layout(Mode::ImageSingle);
                let frame = frame_for(view, view.voxel[2]);
                accept(view, frame.clone(), cx);
                frame
            });
            window.render_frame(cx);
            assert!(desktop.read(cx).frame_is_displayed(0, &frame));
            desktop.update(cx, |view, cx| {
                let next = (view.voxel[2] + 1) % view.data.as_ref().unwrap().slice_count;
                let frame = frame_for(view, next);
                accept(view, frame, cx);
                view.fail_next_upload.set(true);
            });
            window.render_frame(cx);
            assert!(desktop.read(cx).frame_is_displayed(0, &frame));
            frame
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(desktop.read(cx).slice_status[0], SliceStatus::Failed);
        assert!(desktop.read(cx).frame_is_displayed(0, &original));
        desktop.update(cx, |view, cx| {
            let frame = frame_for(view, view.voxel[2]);
            accept(view, frame, cx);
            view.fail_next_upload.set(true);
        });
        window.render_frame(cx);
        desktop.update(cx, |view, cx| view.close_patient(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let view = desktop.read(cx);
        assert!(view.frames.iter().all(Option::is_none));
        assert!(view.painted_frames.borrow().iter().all(Option::is_none));
        assert!(view.wash_frames.iter().all(Option::is_none));
        assert!(
            view.slice_status
                .iter()
                .all(|status| *status == SliceStatus::Idle)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn slice_update_wash_opacity_and_visibility_do_not_restart_ct_or_accept_stale_wash(
    cx: &mut TestAppContext,
) {
    let (handle, desktop) = setup(cx);
    inject_demo(handle, &desktop, cx);
    cx.update_window(handle, |_, window, cx| {
        desktop.update(cx, |view, cx| {
            view.workspace.set_layout(Mode::ImageSingle);
            view.sync_viewer_demand(false);
            view.pool = CpuPool::new(10, 1);
            view.requests = RequestTracker::new(10);
            let (tx, rx) = async_channel::bounded(8);
            view.tx = tx;
            let frame = frame_for(view, view.voxel[2]);
            assert!(frame.geometry.dose_plane.is_some());
            accept(view, frame.clone(), cx);
            let slice = view.requests.start(1);
            view.requests.detach_trace(1, &slice);
            view.wash_opacity = 0.6;
            view.refresh_washes();
            let Event::Wash(0, wash_ticket, Ok(wash)) = rx.recv_blocking().unwrap() else {
                panic!("expected wash");
            };
            view.wash_opacity = 0.3;
            view.refresh_washes();
            assert!(view.requests.is_current(7, &wash_ticket));
            assert!(view.requests.is_current(1, &slice));
            view.receive(Event::Wash(0, wash_ticket.clone(), Ok(wash.clone())), cx);
            view.refresh_washes();
            assert!(!view.requests.is_pending(7));
            assert!(rx.try_recv().is_err());
            assert!(Arc::ptr_eq(view.frames[0].as_ref().unwrap(), &frame));
            view.doses.visible[0] = false;
            view.refresh_washes();
            assert!(view.requests.is_current(1, &slice));
            view.receive(Event::Wash(0, wash_ticket, Ok(wash)), cx);
            let event = rx.recv_blocking().unwrap();
            view.receive(event, cx);
            assert!(!view.wash_frames[0].as_ref().unwrap().key.visible[0]);
            assert_eq!(view.requested_frames[0].as_ref(), Some(&frame.key));
            let displayed = view.wash_frames[0].clone().unwrap();
            view.doses.visible[1] = false;
            view.refresh_washes();
            let Event::Wash(0, obsolete, result) = rx.recv_blocking().unwrap() else {
                panic!("expected recolored wash");
            };
            view.doses.visible[1] = true;
            view.refresh_washes();
            assert!(!view.requests.is_current(7, &obsolete));
            view.receive(Event::Wash(0, obsolete, result), cx);
            assert!(Arc::ptr_eq(view.wash_frames[0].as_ref().unwrap(), &displayed));
            assert!(view.requests.is_current(1, &slice));
            view.pool.shutdown().recv_blocking().unwrap();
        });
        window.render_frame(cx);
        let view = desktop.read(cx);
        assert!(view.frame_is_displayed(0, view.frames[0].as_ref().unwrap()));
        assert!(window.has_image_atlas_entry(&view.wash_frames[0].as_ref().unwrap().image));
    })
    .unwrap();
}
