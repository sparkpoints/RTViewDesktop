//! 三视图的像素适配、平移缩放和十字线坐标数学；不使用 GPUI。
//! 保持旧 Viewbox Uniform 的图像像素宽高比，不引入体素 spacing 修正。
use rtview_core::Orientation;

/// bounds = `[left, top, width, height]`；pan 为屏幕像素，不是图像像素。
/// 图像坐标使用旧 C# 十字线的整数像素位置（不额外加半像素偏移）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewTransform {
    pub bounds: [f32; 4],
    pub image_size: [f32; 2],
    pub zoom: f32,
    pub pan: [f32; 2],
}

pub type ViewportTransform = ViewTransform;

impl ViewTransform {
    pub fn new(
        bounds: [f32; 4],
        image_width: f32,
        image_height: f32,
        zoom: f32,
        pan: [f32; 2],
    ) -> Self {
        Self {
            bounds,
            image_size: [image_width, image_height],
            zoom: if zoom.is_finite() {
                zoom.clamp(0.1, 20.0)
            } else {
                1.0
            },
            pan: pan.map(|v| if v.is_finite() { v } else { 0.0 }),
        }
    }

    /// 原图每像素对应屏幕像素数；空图/零面积/非有限尺寸返回零。
    pub fn scale(&self) -> f32 {
        if !self
            .bounds
            .iter()
            .chain(self.image_size.iter())
            .all(|v| v.is_finite())
            || self.bounds[2] <= 0.0
            || self.bounds[3] <= 0.0
            || self.image_size[0] <= 0.0
            || self.image_size[1] <= 0.0
            || !self.zoom.is_finite()
            || self.zoom <= 0.0
            || !self.pan.iter().all(|v| v.is_finite())
        {
            return 0.0;
        }
        let scale = (self.bounds[2] / self.image_size[0]).min(self.bounds[3] / self.image_size[1])
            * self.zoom;
        if scale.is_finite() { scale } else { 0.0 }
    }

    pub fn image_rect(&self) -> [f32; 4] {
        let scale = self.scale();
        let width = self.image_size[0] * scale;
        let height = self.image_size[1] * scale;
        [
            self.bounds[0] + (self.bounds[2] - width) * 0.5 + self.pan[0],
            self.bounds[1] + (self.bounds[3] - height) * 0.5 + self.pan[1],
            width,
            height,
        ]
    }

    pub fn image_to_screen(&self, point: [f32; 2]) -> [f32; 2] {
        let rect = self.image_rect();
        let scale = self.scale();
        [rect[0] + point[0] * scale, rect[1] + point[1] * scale]
    }

    /// 拒绝视口外、Uniform 留白、图像外和无效输入；图像右/下边界为开区间。
    pub fn screen_to_image(&self, point: [f32; 2]) -> Option<[f32; 2]> {
        let scale = self.scale();
        if scale <= 0.0
            || !point.iter().all(|v| v.is_finite())
            || point[0] < self.bounds[0]
            || point[0] >= self.bounds[0] + self.bounds[2]
            || point[1] < self.bounds[1]
            || point[1] >= self.bounds[1] + self.bounds[3]
        {
            return None;
        }
        let rect = self.image_rect();
        let image = [(point[0] - rect[0]) / scale, (point[1] - rect[1]) / scale];
        if image[0] < 0.0
            || image[0] >= self.image_size[0]
            || image[1] < 0.0
            || image[1] >= self.image_size[1]
        {
            None
        } else {
            Some(image)
        }
    }

    /// 鼠标为缩放锚点；允许锚点处于留白。缩放范围沿用 C# 的 0.1..20。
    /// 返回 false 表示无效输入/视口，不改变状态。
    pub fn zoom_at(&mut self, screen: [f32; 2], factor: f32) -> bool {
        let old_scale = self.scale();
        if old_scale <= 0.0
            || !factor.is_finite()
            || factor <= 0.0
            || !screen.iter().all(|v| v.is_finite())
        {
            return false;
        }
        let old_rect = self.image_rect();
        let image = [
            (screen[0] - old_rect[0]) / old_scale,
            (screen[1] - old_rect[1]) / old_scale,
        ];
        self.zoom = (self.zoom * factor).clamp(0.1, 20.0);
        let after = self.image_to_screen(image);
        self.pan[0] += screen[0] - after[0];
        self.pan[1] += screen[1] - after[1];
        true
    }

    /// 滚轮正/负分别乘 1.1/0.9；零增量不改变状态。
    pub fn wheel_zoom_at(&mut self, screen: [f32; 2], wheel_delta: f32) -> bool {
        if !wheel_delta.is_finite() || wheel_delta == 0.0 {
            return false;
        }
        self.zoom_at(screen, if wheel_delta > 0.0 { 1.1 } else { 0.9 })
    }

    pub fn pan_by(&mut self, delta: [f32; 2]) {
        if delta.iter().all(|v| v.is_finite()) {
            self.pan[0] += delta[0];
            self.pan[1] += delta[1];
        }
    }

    pub fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = [0.0; 2];
    }

    pub fn reset(&mut self) {
        self.fit();
    }
}

/// size 与 voxel 均为 `[col, row, slice]`，视图尺寸为 `[width, height]`。
pub fn view_size(orientation: Orientation, size: [usize; 3]) -> [usize; 2] {
    match orientation {
        Orientation::Axial => [size[0], size[1]],
        Orientation::Coronal => [size[0], size[2]],
        Orientation::Sagittal => [size[1], size[2]],
    }
}

/// 将一次图像内点击映射为体素。fixed_index 是当前视图的固定轴：
/// Axial=slice，Coronal=row，Sagittal=col。冠/矢 Z 倒序。
/// 四舍六入五成双对应 C# Math.Round；末像素的尾部先 clamp 再取整。
pub fn view_to_voxel(
    orientation: Orientation,
    view: [f32; 2],
    fixed_index: usize,
    size: [usize; 3],
) -> Option<[usize; 3]> {
    if size.contains(&0) || !view.iter().all(|v| v.is_finite()) {
        return None;
    }
    let dimensions = view_size(orientation, size);
    if view[0] < 0.0
        || view[1] < 0.0
        || view[0] >= dimensions[0] as f32
        || view[1] >= dimensions[1] as f32
    {
        return None;
    }
    let index = |v: f32, count: usize| v.clamp(0.0, (count - 1) as f32).round_ties_even() as usize;
    let horizontal = index(view[0], dimensions[0]);
    match orientation {
        Orientation::Axial if fixed_index < size[2] => {
            Some([horizontal, index(view[1], size[1]), fixed_index])
        }
        Orientation::Coronal if fixed_index < size[1] => Some([
            horizontal,
            fixed_index,
            index((size[2] - 1) as f32 - view[1], size[2]),
        ]),
        Orientation::Sagittal if fixed_index < size[0] => Some([
            fixed_index,
            horizontal,
            index((size[2] - 1) as f32 - view[1], size[2]),
        ]),
        _ => None,
    }
}

/// 体素映射为图像像素位置，用同一 ViewTransform 绘制十字线/轮廓。
pub fn voxel_to_view(
    orientation: Orientation,
    voxel: [usize; 3],
    size: [usize; 3],
) -> Option<[f32; 2]> {
    if (0..3).any(|axis| voxel[axis] >= size[axis]) {
        return None;
    }
    Some(match orientation {
        Orientation::Axial => [voxel[0] as f32, voxel[1] as f32],
        Orientation::Coronal => [voxel[0] as f32, (size[2] - 1 - voxel[2]) as f32],
        Orientation::Sagittal => [voxel[1] as f32, (size[2] - 1 - voxel[2]) as f32],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 2], b: [f32; 2]) {
        assert!((a[0] - b[0]).abs() < 1e-4, "{a:?} != {b:?}");
        assert!((a[1] - b[1]).abs() < 1e-4, "{a:?} != {b:?}");
    }

    #[test]
    fn uniform_fit_preserves_pixel_aspect_and_rejects_letterbox() {
        let t = ViewTransform::new([10.0, 20.0, 400.0, 300.0], 200.0, 100.0, 1.0, [0.0; 2]);
        assert_eq!(t.scale(), 2.0);
        assert_eq!(t.image_rect(), [10.0, 70.0, 400.0, 200.0]);
        close(t.image_to_screen([100.0, 50.0]), [210.0, 170.0]);
        close(t.screen_to_image([210.0, 170.0]).unwrap(), [100.0, 50.0]);
        assert!(t.screen_to_image([210.0, 69.0]).is_none());
        assert!(t.screen_to_image([210.0, 270.0]).is_none());
        assert!(t.screen_to_image([410.0, 170.0]).is_none());
    }

    #[test]
    fn zoom_pan_round_trip_and_clipping() {
        let t = ViewTransform::new([10.0, 20.0, 400.0, 300.0], 200.0, 100.0, 2.0, [13.0, -7.0]);
        let point = [100.0, 50.0];
        close(t.screen_to_image(t.image_to_screen(point)).unwrap(), point);
        assert!(t.screen_to_image(t.image_to_screen([0.0, 0.0])).is_none());
    }

    #[test]
    fn anchored_zoom_and_fit() {
        let mut t = ViewTransform::new([0.0, 0.0, 400.0, 300.0], 200.0, 100.0, 1.0, [0.0; 2]);
        let screen = [70.0, 110.0];
        let before = t.screen_to_image(screen).unwrap();
        assert!(t.zoom_at(screen, 2.0));
        close(t.image_to_screen(before), screen);
        t.pan_by([12.0, -4.0]);
        t.reset();
        assert_eq!(t.zoom, 1.0);
        assert_eq!(t.pan, [0.0; 2]);
        assert!(t.zoom_at(screen, 100.0));
        assert_eq!(t.zoom, 20.0);
        assert!(!t.zoom_at(screen, f32::NAN));
        assert!(!t.wheel_zoom_at(screen, 0.0));
    }

    #[test]
    fn invalid_and_empty_dimensions_do_not_hit() {
        for (bounds, width, height) in [
            ([0.0; 4], 200.0, 100.0),
            ([0.0, 0.0, 100.0, 100.0], 0.0, 1.0),
            ([0.0, 0.0, f32::NAN, 10.0], 10.0, 10.0),
        ] {
            let mut t = ViewTransform::new(bounds, width, height, 1.0, [0.0; 2]);
            assert_eq!(t.scale(), 0.0);
            assert!(t.screen_to_image([0.0; 2]).is_none());
            assert!(!t.zoom_at([0.0; 2], 1.1));
        }
    }

    #[test]
    fn three_orientations_and_z_reversal_round_trip() {
        let size = [7, 9, 5];
        let voxel = [2, 3, 1];
        for (orientation, fixed, expected) in [
            (Orientation::Axial, 1, [2.0, 3.0]),
            (Orientation::Coronal, 3, [2.0, 3.0]),
            (Orientation::Sagittal, 2, [3.0, 3.0]),
        ] {
            assert_eq!(voxel_to_view(orientation, voxel, size), Some(expected));
            assert_eq!(
                view_to_voxel(orientation, expected, fixed, size),
                Some(voxel)
            );
        }
        assert_eq!(
            view_to_voxel(Orientation::Coronal, [0.0, 0.0], 0, size),
            Some([0, 0, 4])
        );
        assert_eq!(
            view_to_voxel(Orientation::Sagittal, [0.0, 4.9], 0, size),
            Some([0, 0, 0])
        );
    }

    #[test]
    fn clicks_use_csharp_ties_even_and_reject_invalid_indices() {
        let size = [5, 7, 3];
        assert_eq!(
            view_to_voxel(Orientation::Axial, [2.5, 3.5], 1, size),
            Some([2, 4, 1])
        );
        assert_eq!(
            view_to_voxel(Orientation::Axial, [4.9, 6.9], 1, size),
            Some([4, 6, 1])
        );
        assert!(view_to_voxel(Orientation::Axial, [5.0, 1.0], 1, size).is_none());
        assert!(view_to_voxel(Orientation::Axial, [1.0, 1.0], 3, size).is_none());
        assert!(view_to_voxel(Orientation::Axial, [0.0; 2], 0, [0, 7, 3]).is_none());
        assert!(voxel_to_view(Orientation::Coronal, [0, 0, 3], size).is_none());
    }
}
