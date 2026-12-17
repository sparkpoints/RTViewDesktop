use super::*;

impl Desktop {
    pub(super) fn slice_canvas(&self, axis: usize, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.s();
        let status = self.slice_status[axis];
        let requested = self.requested_frames[axis].clone();
        let candidate = self.frames[axis]
            .as_ref()
            .filter(|frame| {
                self.data
                    .as_ref()
                    .is_some_and(|data| frame.key.data_revision == data.content_revision)
            })
            .map(|frame| PaintedSlice {
                frame: frame.clone(),
                trace: self.frame_traces[axis].clone(),
            });
        let painted = self.painted_frames.clone();
        let revision = self.paint_revisions[axis].clone();
        let expected_revision = revision.get();
        let actual: Rc<RefCell<Option<PaintedSlice>>> = Rc::new(RefCell::new(None));
        let uploaded = self.uploaded_images.clone();
        let epoch = self.image_draw_epoch.get();
        let view = self.views[axis];
        let weak = cx.entity().downgrade();
        #[cfg(test)]
        let fail_next_upload = self.fail_next_upload.clone();
        let base_actual = actual.clone();
        let base_uploaded = uploaded.clone();
        let base_revision = revision.clone();
        let bounds_owner = weak.clone();
        let base = canvas(
            move |bounds, _, cx| {
                let _ =
                    bounds_owner.update(cx, |this, _| this.views[axis].bounds = draw::rect(bounds));
            },
            move |bounds, _, window, cx| {
                *base_actual.borrow_mut() = None;
                if base_revision.get() != expected_revision {
                    return;
                }
                let fallback = painted.borrow()[axis].clone();
                for (attempt, item) in [candidate.clone(), fallback].into_iter().enumerate() {
                    let Some(item) = item else {
                        continue;
                    };
                    let frame = &item.frame;
                    let transform = ViewTransform::new(
                        draw::rect(bounds),
                        frame.geometry.width as f32,
                        frame.geometry.height as f32,
                        view.zoom,
                        view.pan,
                    );
                    let known_failure = {
                        let mut images = base_uploaded.borrow_mut();
                        let entry = images
                            .entry(frame.image.id)
                            .or_insert_with(|| UploadedImage {
                                owner: ImageOwner::Slice(Arc::downgrade(frame)),
                                image: frame.image.clone(),
                                paint_failed: false,
                                last_painted: epoch,
                            });
                        entry.last_painted = epoch;
                        entry.paint_failed
                    };
                    #[cfg(test)]
                    let injected = attempt == 0 && fail_next_upload.replace(false);
                    #[cfg(not(test))]
                    let injected = false;
                    let result = if injected || attempt == 0 && known_failure {
                        Err(())
                    } else {
                        window
                            .paint_image(
                                bounds,
                                draw::bounds(transform.image_rect()),
                                Corners::default(),
                                frame.image.clone(),
                                0,
                                false,
                            )
                            .map_err(|_| ())
                    };
                    if result.is_err() {
                        let first_failure = {
                            let mut images = base_uploaded.borrow_mut();
                            !std::mem::replace(
                                &mut images.get_mut(&frame.image.id).unwrap().paint_failed,
                                true,
                            )
                        };
                        if attempt == 0 && first_failure {
                            let failed = frame.clone();
                            let weak = weak.clone();
                            window.defer(cx, move |_, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    if this.paint_revisions[axis].get() == expected_revision
                                        && this.frames[axis]
                                            .as_ref()
                                            .is_some_and(|current| Arc::ptr_eq(current, &failed))
                                    {
                                        this.slice_status[axis] = SliceStatus::Failed;
                                        this.status = "切片图像上传失败，请重试".into();
                                        cx.notify();
                                    }
                                });
                            });
                        }
                        continue;
                    }
                    *painted.borrow_mut().get_mut(axis).unwrap() = Some(item.clone());
                    *base_actual.borrow_mut() = Some(item);
                    return;
                }
                let message = match status {
                    SliceStatus::Pending => labels.text("切片更新中"),
                    SliceStatus::Failed => labels.text("切片加载失败"),
                    SliceStatus::Cancelled => labels.text("切片请求已取消"),
                    SliceStatus::Idle | SliceStatus::Ready => labels.text("暂无影像"),
                };
                draw::text(
                    window,
                    cx,
                    message,
                    [bounds.origin.x.into(), bounds.origin.y.into()],
                    rgb(0x778393).into(),
                    12.,
                );
            },
        )
        .size_full();

        let wash = self.wash_frames[axis].clone();
        let wash_actual = actual.clone();
        let wash_uploaded = uploaded;
        let visibility = self.doses.visible;
        let levels = self.doses.percentages_key();
        let wash_layer = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .opacity(self.wash_opacity)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let actual = wash_actual.borrow();
                        let Some(item) = actual.as_ref() else {
                            return;
                        };
                        let Some(wash) = wash.as_ref().filter(|wash| {
                            wash.key.data_revision == item.frame.key.data_revision
                                && wash.key.axis == axis
                                && wash.key.index == item.frame.key.index
                                && wash.key.levels == item.frame.key.levels
                                && wash.key.levels == levels
                                && wash.key.visible == visibility
                        }) else {
                            return;
                        };
                        let transform = ViewTransform::new(
                            draw::rect(bounds),
                            item.frame.geometry.width as f32,
                            item.frame.geometry.height as f32,
                            view.zoom,
                            view.pan,
                        );
                        wash_uploaded
                            .borrow_mut()
                            .entry(wash.image.id)
                            .or_insert_with(|| UploadedImage {
                                owner: ImageOwner::Wash(Arc::downgrade(wash)),
                                image: wash.image.clone(),
                                paint_failed: false,
                                last_painted: epoch,
                            })
                            .last_painted = epoch;
                        let failed = window
                            .paint_image(
                                bounds,
                                draw::bounds(transform.image_rect()),
                                Corners::default(),
                                wash.image.clone(),
                                0,
                                false,
                            )
                            .is_err();
                        wash_uploaded
                            .borrow_mut()
                            .get_mut(&wash.image.id)
                            .unwrap()
                            .paint_failed = failed;
                    },
                )
                .size_full(),
            );

        let roi_styles: HashMap<RoiId, _> = self
            .rois
            .iter()
            .map(|r| (r.id.clone(), (r.color, r.visible[0])))
            .collect();
        let overlay_cache = self.overlay_screen_cache.clone();
        let doses = self.doses.clone();
        let selected = self.selected_roi.clone();
        // 模块联动关注集：每帧重算，折叠即消失。
        let focused = self.focused_rois();
        let voxel = self.voxel;
        let size = self
            .data
            .as_ref()
            .map(|d| [d.width, d.height, d.slice_count]);
        let overlay = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                if revision.get() != expected_revision {
                    return;
                }
                let actual = actual.borrow();
                let Some(item) = actual.as_ref() else {
                    return;
                };
                let frame = &item.frame;
                let transform = ViewTransform::new(
                    draw::rect(bounds),
                    frame.geometry.width as f32,
                    frame.geometry.height as f32,
                    view.zoom,
                    view.pan,
                );
                {
                    let mut cache = overlay_cache.borrow_mut();
                    let stale = match cache[axis].as_ref() {
                        Some(entry) => {
                            let replaced = match entry.frame.upgrade() {
                                Some(current) => !Arc::ptr_eq(&current, frame),
                                None => true,
                            };
                            replaced || entry.transform != transform
                        }
                        None => true,
                    };
                    if stale {
                        let entry = cache[axis].get_or_insert_with(|| OverlayScreenCache {
                            frame: Arc::downgrade(frame),
                            transform,
                            roi_points: Vec::new(),
                            dose_points: Vec::new(),
                        });
                        entry.frame = Arc::downgrade(frame);
                        entry.transform = transform;
                        entry.roi_points = frame
                            .geometry
                            .roi_contours
                            .iter()
                            .map(|c| {
                                c.points
                                    .iter()
                                    .map(|p| transform.image_to_screen(*p))
                                    .collect()
                            })
                            .collect();
                        entry.dose_points = frame
                            .geometry
                            .dose_contours
                            .iter()
                            .map(|c| {
                                c.points
                                    .iter()
                                    .map(|p| transform.image_to_screen(*p))
                                    .collect()
                            })
                            .collect();
                    }
                    // stale 为假时槽位必已存在且点阵有效；为真时上方刚写入。
                    let entry = cache[axis].as_ref().unwrap();
                    for (index, contour) in frame.geometry.roi_contours.iter().enumerate() {
                        if let Some((color, true)) = roi_styles.get(&contour.id) {
                            draw::path(
                                window,
                                &entry.roi_points[index],
                                draw::color(*color),
                                if selected.as_ref() == Some(&contour.id)
                                    || focused.contains(&contour.id)
                                {
                                    2.8
                                } else {
                                    1.5
                                },
                            );
                        }
                    }
                    for (index, contour) in frame.geometry.dose_contours.iter().enumerate() {
                        if doses
                            .percentages
                            .iter()
                            .enumerate()
                            .any(|(i, p)| *p == contour.percentage && doses.visible[i])
                        {
                            draw::path(
                                window,
                                &entry.dose_points[index],
                                draw::color(contour.color),
                                1.,
                            );
                        }
                    }
                }
                if status == SliceStatus::Ready && requested.as_ref() == Some(&frame.key) {
                    if let Some(p) = size
                        .and_then(|size| view_math::voxel_to_view(ORIENTATIONS[axis], voxel, size))
                    {
                        let p = transform.image_to_screen(p);
                        let r = draw::rect(bounds);
                        draw::segments(
                            window,
                            &[
                                [[r[0], p[1]], [r[0] + r[2], p[1]]],
                                [[p[0], r[1]], [p[0], r[1] + r[3]]],
                            ],
                            rgb(0x70bac5).into(),
                            0.8,
                        );
                    }
                }
                let state = match status {
                    SliceStatus::Idle => labels.text("空闲"),
                    SliceStatus::Pending => labels.text("更新中"),
                    SliceStatus::Ready => labels.text("已显示"),
                    SliceStatus::Failed => labels.text("失败"),
                    SliceStatus::Cancelled => labels.text("已取消"),
                };
                let text = labels.format(
                    "image_pending_title",
                    &[
                        labels.axes()[axis].to_string(),
                        frame.key.index.to_string(),
                        voxel[AXES[axis]].to_string(),
                        state.to_string(),
                    ],
                );
                draw::text(
                    window,
                    cx,
                    text,
                    [
                        f32::from(bounds.origin.x) + 10.,
                        f32::from(bounds.origin.y) + 8.,
                    ],
                    rgb(0x9bb8d5).into(),
                    11.,
                );
                let coord_text = format!("x:{}  y:{}  z:{}", voxel[0], voxel[1], voxel[2]);
                draw::text(
                    window,
                    cx,
                    coord_text,
                    [
                        f32::from(bounds.origin.x) + 10.,
                        f32::from(bounds.origin.y) + 22.,
                    ],
                    rgb(0x9bb8d5).into(),
                    11.,
                );
                if item.trace.try_mark_once(Stage::Paint) {
                    let trace = item.trace.clone();
                    window.on_next_frame(move |_, _| {
                        trace.mark_once(Stage::FrameCallback);
                    });
                }
            },
        )
        .size_full();
        div()
            .relative()
            .size_full()
            .child(base)
            .child(wash_layer)
            .child(div().absolute().top_0().left_0().size_full().child(overlay))
            .into_any_element()
    }
}
