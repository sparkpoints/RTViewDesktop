//! 与 C# Render3D / RotatePoint / Fit3DToVisible 对应的正交相机数学。
//! 共享 BoundingBox 即可批量投影多个 ROI，颜色与可见性由调用方保留。
//! 拾取改用实际投影线段，避免旧 rough vertex 命中与绘制坐标系不同的问题。

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoundingBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl BoundingBox {
    /// 此类型可直接缓存；忽略非有限顶点，空输入返回 None。
    pub fn from_vertices(vertices: &[[f32; 3]]) -> Option<Self> {
        Self::from_points(vertices.iter().copied())
    }

    pub fn from_points(vertices: impl IntoIterator<Item = [f32; 3]>) -> Option<Self> {
        let mut bbox: Option<Self> = None;
        for vertex in vertices {
            if !vertex.iter().all(|v| v.is_finite()) {
                continue;
            }
            match &mut bbox {
                None => {
                    bbox = Some(Self {
                        min: vertex,
                        max: vertex,
                    })
                }
                Some(b) => {
                    for (axis, value) in vertex.into_iter().enumerate() {
                        b.min[axis] = b.min[axis].min(value);
                        b.max[axis] = b.max[axis].max(value);
                    }
                }
            }
        }
        bbox
    }

    pub fn merge(self, other: Self) -> Self {
        Self {
            min: std::array::from_fn(|i| self.min[i].min(other.min[i])),
            max: std::array::from_fn(|i| self.max[i].max(other.max[i])),
        }
    }

    pub fn center(self) -> [f32; 3] {
        // 用 f64 中间值避免有限极值相加溢出。
        std::array::from_fn(|i| ((self.min[i] as f64 + self.max[i] as f64) * 0.5) as f32)
    }

    pub fn span(self) -> f32 {
        (0..3)
            .map(|i| self.max[i] - self.min[i])
            .fold(1e-6_f32, f32::max)
    }

    fn valid(self) -> bool {
        self.min
            .iter()
            .chain(self.max.iter())
            .all(|v| v.is_finite())
            && (0..3).all(|i| self.min[i] <= self.max[i])
            && self.span().is_finite()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// 弧度，先绕 Y 轴 yaw，再绕 X 轴 pitch。
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    /// 屏幕像素。
    pub pan: [f32; 2],
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: -0.5,
            pitch: 0.8,
            zoom: 1.0,
            pan: [0.0; 2],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedPoint {
    pub screen: [f32; 2],
    /// 中心化后旋转的 Z，不是屏幕坐标。
    pub depth: f32,
    /// 沿用 C# 的 `(rotated_z - original_bbox.min_z) / original_z_span`。
    /// 此值可能超出 0..1；调用方可沿用旧 alpha=(70+(1-depth_norm)*160).clamp(40,255)。
    pub depth_norm: f32,
}

impl Camera {
    /// bounds = `[left, top, width, height]`。单个 ROI 的便捷方法；多 ROI 请
    /// 使用共同缓存 BoundingBox 调用 projection_with_bbox，避免分别归一化位置。
    pub fn projection(&self, vertices: &[[f32; 3]], bounds: [f32; 4]) -> Vec<ProjectedPoint> {
        match BoundingBox::from_vertices(vertices) {
            Some(bbox) => self.projection_with_bbox(vertices, bounds, bbox),
            None => Vec::new(),
        }
    }

    pub fn projection_with_bbox(
        &self,
        vertices: &[[f32; 3]],
        bounds: [f32; 4],
        bbox: BoundingBox,
    ) -> Vec<ProjectedPoint> {
        if !bbox.valid()
            || !bounds.iter().all(|v| v.is_finite())
            || bounds[2] <= 0.0
            || bounds[3] <= 0.0
            || !self.yaw.is_finite()
            || !self.pitch.is_finite()
            || !self.zoom.is_finite()
            || self.zoom <= 0.0
            || !self.pan.iter().all(|v| v.is_finite())
        {
            return Vec::new();
        }
        // C# 给 canvas 的宽高设置 20px 下限。
        let width = bounds[2].max(20.0);
        let height = bounds[3].max(20.0);
        let center = bbox.center();
        let scale = width.min(height) * 0.75 / bbox.span() * self.zoom;
        let screen_center = [
            bounds[0] + width * 0.5 + self.pan[0],
            bounds[1] + height * 0.5 + self.pan[1],
        ];
        let depth_span = (bbox.max[2] - bbox.min[2]).max(1e-6);
        vertices
            .iter()
            .map(|v| {
                // 不删除坏顶点，否则会改变 Wireframe edge 的顶点索引。
                let centered = std::array::from_fn(|i| v[i] - center[i]);
                let rotated = rotate_point(centered, self.yaw, self.pitch);
                ProjectedPoint {
                    screen: [
                        screen_center[0] + rotated[0] * scale,
                        screen_center[1] - rotated[1] * scale,
                    ],
                    depth: rotated[2],
                    depth_norm: (rotated[2] - bbox.min[2]) / depth_span,
                }
            })
            .collect()
    }

    /// visible 是可见 ROI 的顶点集合；selected 也必须来自可见 ROI。
    /// 沿用 C#：全部 fit 的 zoom=1；选中 fit 的 zoom=visible_span/selected_span。
    /// 不重设角度，不把 selected 中心偷偷变成相机中心，只清除 pan。
    /// 空 visible/空 selected 返回 false，保留相机状态。
    pub fn fit(&mut self, visible: &[[f32; 3]], selected: Option<&[[f32; 3]]>) -> bool {
        let Some(visible_bbox) = BoundingBox::from_vertices(visible) else {
            return false;
        };
        let selected_bbox = match selected {
            Some(vertices) => {
                let Some(bbox) = BoundingBox::from_vertices(vertices) else {
                    return false;
                };
                Some(bbox)
            }
            None => None,
        };
        self.fit_bbox(visible_bbox, selected_bbox)
    }

    pub fn fit_bbox(&mut self, visible: BoundingBox, selected: Option<BoundingBox>) -> bool {
        if !visible.valid() || selected.is_some_and(|bbox| !bbox.valid()) {
            return false;
        }
        self.zoom = match selected {
            None => 1.0,
            Some(bbox) => (visible.span() / bbox.span()).clamp(0.1, 20.0),
        };
        self.pan = [0.0; 2];
        true
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn rotate_by(&mut self, delta: [f32; 2]) {
        if delta.iter().all(|v| v.is_finite()) {
            self.yaw += delta[0] * 0.01;
            self.pitch = (self.pitch + delta[1] * 0.01).clamp(-1.55, 1.55);
        }
    }

    pub fn pan_by(&mut self, delta: [f32; 2]) {
        if delta.iter().all(|v| v.is_finite()) {
            self.pan[0] += delta[0];
            self.pan[1] += delta[1];
        }
    }

    pub fn zoom_by(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.zoom = (self.zoom * factor).clamp(0.1, 20.0);
        }
    }
}

/// 原 RotatePoint 的顺序与符号，不是透视投影。
pub fn rotate_point(point: [f32; 3], yaw: f32, pitch: f32) -> [f32; 3] {
    let (siny, cosy) = yaw.sin_cos();
    let x1 = point[0] * cosy + point[2] * siny;
    let z1 = -point[0] * siny + point[2] * cosy;
    let (sinp, cosp) = pitch.sin_cos();
    [x1, point[1] * cosp - z1 * sinp, point[1] * sinp + z1 * cosp]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeHit {
    pub edge_index: usize,
    /// 线段最近点的屏幕坐标。
    pub screen: [f32; 2],
    pub distance: f32,
    /// 最近点在 a->b 的比例，可供主界面需要时插值其他属性。
    pub t: f32,
    pub depth_norm: f32,
}

/// 点到闭线段的屏幕距离；零长度线段等同点。返回 `(distance, t, closest)`。
pub fn projected_edge_distance(mouse: [f32; 2], a: [f32; 2], b: [f32; 2]) -> (f32, f32, [f32; 2]) {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let length_squared = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if length_squared > 0.0 {
        (((mouse[0] - a[0]) * ab[0] + (mouse[1] - a[1]) * ab[1]) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let closest = [a[0] + t * ab[0], a[1] + t * ab[1]];
    let distance = (mouse[0] - closest[0]).hypot(mouse[1] - closest[1]);
    (distance, t, closest)
}

/// 调用方仅传入可见 ROI。无效 edge 索引、非有限投影点跳过，平局保留先到的 edge。
/// 跨 ROI 遍历时按 distance 比较即可选择 ROI；max_distance 是屏幕像素阈值，
/// 可用 infinity 表示无阈值。这里不改变 ROI，也不做不符合旧界面的深度遮挡剔除。
pub fn nearest_edge(
    projected: &[ProjectedPoint],
    edges: &[[u32; 2]],
    mouse: [f32; 2],
    max_distance: f32,
) -> Option<EdgeHit> {
    if !mouse.iter().all(|v| v.is_finite()) || max_distance.is_nan() || max_distance < 0.0 {
        return None;
    }
    let mut best: Option<EdgeHit> = None;
    for (edge_index, edge) in edges.iter().enumerate() {
        let (Some(a), Some(b)) = (
            projected.get(edge[0] as usize),
            projected.get(edge[1] as usize),
        ) else {
            continue;
        };
        if !a
            .screen
            .iter()
            .chain(b.screen.iter())
            .all(|v| v.is_finite())
        {
            continue;
        }
        let (distance, t, screen) = projected_edge_distance(mouse, a.screen, b.screen);
        if distance.is_finite()
            && distance <= max_distance
            && best.as_ref().is_none_or(|hit| distance < hit.distance)
        {
            best = Some(EdgeHit {
                edge_index,
                screen,
                distance,
                t,
                depth_norm: a.depth_norm + t * (b.depth_norm - a.depth_norm),
            });
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} != {b}");
    }
    fn point(x: f32, y: f32) -> ProjectedPoint {
        ProjectedPoint {
            screen: [x, y],
            depth: 0.0,
            depth_norm: 0.5,
        }
    }

    #[test]
    fn rotate_matches_y_then_x_and_preserves_length() {
        let yaw = std::f32::consts::FRAC_PI_2;
        let rotated = rotate_point([1.0, 0.0, 0.0], yaw, 0.0);
        close(rotated[0], 0.0);
        close(rotated[2], -1.0);
        let combined = rotate_point([1.0, 0.0, 0.0], yaw, yaw);
        close(combined[0], 0.0);
        close(combined[1], 1.0);
        close(combined[2], 0.0);
        let p = rotate_point([2.0, -3.0, 5.0], -0.5, 0.8);
        close(p.iter().map(|v| v * v).sum(), 38.0);
    }

    #[test]
    fn projection_uses_shared_center_scale_pan_and_inverted_y() {
        let vertices = [[-1.0, -1.0, -1.0], [1.0, 1.0, 1.0]];
        let camera = Camera {
            yaw: 0.0,
            pitch: 0.0,
            zoom: 1.0,
            pan: [10.0, 20.0],
        };
        let bbox = BoundingBox::from_vertices(&vertices).unwrap();
        let p = camera.projection_with_bbox(&vertices, [30.0, 40.0, 200.0, 100.0], bbox);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].screen, [102.5, 147.5]);
        assert_eq!(p[1].screen, [177.5, 72.5]);
        close(p[0].depth_norm, 0.0);
        close(p[1].depth_norm, 1.0);
        assert_eq!(
            camera.projection_with_bbox(&vertices[..1], [30.0, 40.0, 200.0, 100.0], bbox)[0],
            p[0]
        );
    }

    #[test]
    fn fit_all_and_selected_preserve_angles_reset_pan() {
        let visible = [[0.0, 0.0, 0.0], [10.0, 8.0, 6.0]];
        let selected = [[1.0, 1.0, 1.0], [3.0, 2.0, 2.0]];
        let mut c = Camera {
            pan: [42.0, -12.0],
            ..Camera::default()
        };
        assert!(c.fit(&visible, Some(&selected)));
        close(c.zoom, 5.0);
        assert_eq!(c.pan, [0.0; 2]);
        assert_eq!((c.yaw, c.pitch), (-0.5, 0.8));
        assert!(c.fit(&visible, None));
        assert_eq!(c.zoom, 1.0);
        let before = c;
        assert!(!c.fit(&[], None));
        assert!(!c.fit(&visible, Some(&[])));
        assert_eq!(c, before);
    }

    #[test]
    fn degenerate_bbox_is_finite_and_fit_is_clamped() {
        let vertices = [[5.0, 7.0, 9.0]];
        let bbox = BoundingBox::from_vertices(&vertices).unwrap();
        assert_eq!(bbox.span(), 1e-6);
        assert_eq!(bbox.center(), vertices[0]);
        let mut c = Camera::default();
        let p = c.projection(&vertices, [0.0, 0.0, 100.0, 200.0]);
        assert_eq!(p[0].screen, [50.0, 100.0]);
        assert!(p[0].depth.is_finite() && p[0].depth_norm.is_finite());
        assert!(c.fit(&[[0.0; 3], [10.0; 3]], Some(&vertices)));
        assert_eq!(c.zoom, 20.0);
        assert!(c.projection(&[], [0.0, 0.0, 10.0, 10.0]).is_empty());
        assert!(c.projection(&vertices, [0.0; 4]).is_empty());
    }

    #[test]
    fn bbox_cache_merge_and_bad_vertices_preserve_edge_indices() {
        let a = BoundingBox::from_vertices(&[[-2.0, 1.0, 2.0]]).unwrap();
        let b = BoundingBox::from_vertices(&[[3.0, -1.0, 4.0]]).unwrap();
        assert_eq!(
            a.merge(b),
            BoundingBox {
                min: [-2.0, -1.0, 2.0],
                max: [3.0, 1.0, 4.0]
            }
        );
        assert!(BoundingBox::from_vertices(&[[f32::NAN, 0.0, 0.0]]).is_none());
        let vertices = [[0.0; 3], [f32::NAN, 1.0, 1.0], [1.0; 3]];
        let projected = Camera::default().projection(&vertices, [0.0, 0.0, 100.0, 100.0]);
        assert_eq!(projected.len(), vertices.len());
        assert!(nearest_edge(&projected, &[[0, 1]], [50.0, 50.0], f32::INFINITY).is_none());
    }

    #[test]
    fn nearest_edge_selects_segment_interior_not_vertices() {
        let projected = [
            point(0.0, 0.0),
            point(100.0, 0.0),
            point(48.0, 15.0),
            point(52.0, 15.0),
        ];
        let edges = [[0, 1], [2, 3], [9, 10]];
        let hit = nearest_edge(&projected, &edges, [50.0, 1.0], 8.0).unwrap();
        assert_eq!(hit.edge_index, 0);
        assert_eq!(hit.screen, [50.0, 0.0]);
        close(hit.distance, 1.0);
        close(hit.t, 0.5);
        assert!(nearest_edge(&projected, &edges, [50.0, 8.1], 5.0).is_none());
        let other_roi = [point(0.0, 3.0), point(100.0, 3.0)];
        let other = nearest_edge(&other_roi, &[[0, 1]], [50.0, 1.0], 8.0).unwrap();
        assert!(hit.distance < other.distance);
    }

    #[test]
    fn nearest_edge_degenerate_endpoint_and_threshold() {
        let projected = [point(2.0, 3.0), point(12.0, 3.0)];
        assert_eq!(
            nearest_edge(&projected, &[[0, 0]], [2.0, 3.0], 0.0)
                .unwrap()
                .t,
            0.0
        );
        let hit = nearest_edge(&projected, &[[0, 1]], [15.0, 7.0], 5.0).unwrap();
        assert_eq!(hit.t, 1.0);
        close(hit.distance, 5.0);
        assert!(nearest_edge(&projected, &[[0, 1]], [15.0, 7.0], -1.0).is_none());
        assert!(nearest_edge(&[], &[], [0.0; 2], 8.0).is_none());
    }
}
