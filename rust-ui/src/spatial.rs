//! 受检验的 CT 体素与患者毫米坐标映射；不修改 Viewer 的屏幕像素数学。
use rtview_core::{DicomData, DicomRoi, RoiId};

const DIRECTION_TOLERANCE: f64 = 1e-5;
const POSITION_TOLERANCE_MM: f64 = 1e-4;

#[derive(Clone, Debug)]
pub struct PatientGeometry {
    size: [usize; 3],
    origin: [f64; 3],
    spacing: [f64; 3],
    directions: [[f64; 3]; 3],
}

fn triple(value: (f64, f64, f64)) -> [f64; 3] {
    [value.0, value.1, value.2]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.into_iter().zip(b).map(|(a, b)| a * b).sum()
}

impl PatientGeometry {
    pub fn from_data(data: &DicomData) -> Result<Self, &'static str> {
        let size = [data.width, data.height, data.slice_count];
        if size.contains(&0)
            || data.pixel_data.shape() != [data.slice_count, data.height, data.width]
        {
            return Err("影像尺寸与体素数据不一致，无法联动患者坐标");
        }
        if data.ct_content_revision.trim().is_empty() {
            return Err("缺少影像内容身份，无法联动患者坐标");
        }
        if data.frame_of_reference_uid.trim().is_empty()
            && !data.ct_content_revision.starts_with("demo:")
        {
            return Err("缺少 FrameOfReference，无法确认空间对应关系");
        }
        let origin = triple(data.origin);
        let spacing = triple(data.pixel_spacing);
        let row = triple(data.row_dir);
        let col = triple(data.col_dir);
        if origin
            .iter()
            .chain(&row)
            .chain(&col)
            .any(|v| !v.is_finite())
            || spacing.iter().any(|v| !v.is_finite() || *v <= 0.)
        {
            return Err("影像空间几何缺失或无效，无法联动患者坐标");
        }
        if (dot(row, row) - 1.).abs() > DIRECTION_TOLERANCE
            || (dot(col, col) - 1.).abs() > DIRECTION_TOLERANCE
            || dot(row, col).abs() > DIRECTION_TOLERANCE
        {
            return Err("影像方向不是有效正交单位方向，无法联动患者坐标");
        }
        let normal = [
            row[1] * col[2] - row[2] * col[1],
            row[2] * col[0] - row[0] * col[2],
            row[0] * col[1] - row[1] * col[0],
        ];
        Ok(Self {
            size,
            origin,
            spacing,
            directions: [row, col, normal],
        })
    }

    pub fn voxel_to_patient(&self, voxel: [usize; 3]) -> Option<[f64; 3]> {
        if (0..3).any(|axis| voxel[axis] >= self.size[axis]) {
            return None;
        }
        let patient = std::array::from_fn(|axis| {
            self.origin[axis]
                + (0..3)
                    .map(|i| voxel[i] as f64 * self.spacing[i] * self.directions[i][axis])
                    .sum::<f64>()
        });
        patient.iter().all(|v| v.is_finite()).then_some(patient)
    }

    pub fn patient_to_voxel(&self, patient: [f64; 3]) -> Option<[usize; 3]> {
        if patient.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let offset = std::array::from_fn(|axis| patient[axis] - self.origin[axis]);
        // 采用受检验方向矩阵的逆，而不是假定输入方向无浮点正交误差。
        let [row, col, normal] = self.directions;
        let denominator = dot(normal, normal);
        let projections = [dot(offset, row), dot(offset, col), dot(offset, normal)];
        let row_norm = dot(row, row);
        let col_norm = dot(col, col);
        let cross = dot(row, col);
        let distances = [
            (projections[0] * col_norm - projections[1] * cross) / denominator,
            (projections[1] * row_norm - projections[0] * cross) / denominator,
            projections[2] / denominator,
        ];
        let mut voxel = [0; 3];
        for axis in 0..3 {
            let max_distance = (self.size[axis] - 1) as f64 * self.spacing[axis];
            let distance = distances[axis];
            if !distance.is_finite()
                || distance < -POSITION_TOLERANCE_MM
                || distance > max_distance + POSITION_TOLERANCE_MM
            {
                return None;
            }
            // 单片只接收实际平面；不使用 parser 的 dz 占位值向平面外推。
            if self.size[axis] == 1 && distance.abs() > POSITION_TOLERANCE_MM {
                return None;
            }
            voxel[axis] = (distance / self.spacing[axis])
                .clamp(0., (self.size[axis] - 1) as f64)
                .round_ties_even() as usize;
        }
        Some(voxel)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpatialFocus {
    pub patient: [f64; 3],
    pub voxel: [usize; 3],
    pub revision: u64,
    pub ct_revision: String,
    pub frame_uid: String,
}

impl SpatialFocus {
    pub fn from_voxel(
        data: &DicomData,
        voxel: [usize; 3],
        previous: Option<&Self>,
    ) -> Result<Self, &'static str> {
        let patient = PatientGeometry::from_data(data)?
            .voxel_to_patient(voxel)
            .ok_or("空间焦点超出当前影像范围")?;
        let previous = previous.filter(|focus| focus.is_current(data));
        if let Some(focus) = previous.filter(|focus| focus.voxel == voxel) {
            return Ok(focus.clone());
        }
        let revision = previous
            .map_or(Some(1), |focus| focus.revision.checked_add(1))
            .ok_or("空间焦点版本已耗尽")?;
        Ok(Self {
            patient,
            voxel,
            revision,
            ct_revision: data.ct_content_revision.clone(),
            frame_uid: data.frame_of_reference_uid.clone(),
        })
    }

    pub fn is_current(&self, data: &DicomData) -> bool {
        if self.ct_revision != data.ct_content_revision
            || self.frame_uid != data.frame_of_reference_uid
        {
            return false;
        }
        PatientGeometry::from_data(data)
            .ok()
            .and_then(|geometry| geometry.voxel_to_patient(self.voxel))
            .is_some_and(|patient| {
                patient
                    .iter()
                    .zip(self.patient)
                    .all(|(a, b)| b.is_finite() && (*a - b).abs() <= POSITION_TOLERANCE_MM)
            })
    }
}

fn valid_contours(roi: &DicomRoi) -> bool {
    !roi.contours.is_empty()
        && roi.contours.iter().all(|contour| {
            contour.points.len() >= 9
                && contour.points.len() % 3 == 0
                && contour.points.iter().all(|point| point.is_finite())
        })
}

/// 选取首个落在 CT 内的原始轮廓点；不是质心，也不把越界点 clamp 成有效位置。
pub fn locate_roi(data: &DicomData, id: &RoiId) -> Result<[usize; 3], &'static str> {
    let geometry = PatientGeometry::from_data(data)?;
    let roi = data.roi(id).ok_or("ROI 身份不属于当前结构集")?;
    if !valid_contours(roi) {
        return Err("ROI 轮廓为空或包含无效坐标，无法定位");
    }
    roi.contours
        .iter()
        .flat_map(|contour| contour.points.as_chunks::<3>().0.iter())
        .find_map(|p| {
            geometry.patient_to_voxel([f64::from(p[0]), f64::from(p[1]), f64::from(p[2])])
        })
        .ok_or("ROI 无轮廓点落在当前 CT 范围，无法定位")
}

/// 原始患者空间坐标包围盒；不把空或畸形轮廓当作零体积包围盒。
pub fn roi_bounds(roi: &DicomRoi) -> Option<([f64; 3], [f64; 3])> {
    if !valid_contours(roi) {
        return None;
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for p in roi
        .contours
        .iter()
        .flat_map(|contour| contour.points.as_chunks::<3>().0.iter())
    {
        for axis in 0..3 {
            min[axis] = min[axis].min(f64::from(p[axis]));
            max[axis] = max[axis].max(f64::from(p[axis]));
        }
    }
    Some((min, max))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtview_core::{RoiContour, StudySession};
    use std::sync::Arc;

    fn demo() -> DicomData {
        (*StudySession::demo().snapshot()).clone()
    }

    #[test]
    fn anisotropic_rotated_patient_mapping_and_ties_even() {
        let mut data = demo();
        data.origin = (10., -20., 30.);
        data.pixel_spacing = (2., 3., 4.);
        data.row_dir = (0., 1., 0.);
        data.col_dir = (-1., 0., 0.);
        let geometry = PatientGeometry::from_data(&data).unwrap();
        assert_eq!(geometry.voxel_to_patient([2, 3, 1]), Some([1., -16., 34.]));
        assert_eq!(geometry.patient_to_voxel([1., -16., 34.]), Some([2, 3, 1]));
        assert_eq!(
            geometry.patient_to_voxel([-0.5, -15., 34.]),
            Some([2, 4, 1])
        );
        assert_eq!(geometry.voxel_to_patient([data.width, 0, 0]), None);
        assert_eq!(geometry.patient_to_voxel([1000., 0., 0.]), None);
        assert_eq!(geometry.patient_to_voxel([f64::NAN, 0., 0.]), None);
        for z in 0..data.slice_count {
            for y in 0..data.height {
                for x in 0..data.width {
                    let voxel = [x, y, z];
                    assert_eq!(
                        geometry.patient_to_voxel(geometry.voxel_to_patient(voxel).unwrap()),
                        Some(voxel)
                    );
                }
            }
        }
    }

    #[test]
    fn invalid_geometry_and_unidentified_real_space_are_rejected() {
        for case in 0..8 {
            let mut data = demo();
            match case {
                0 => data.pixel_spacing.0 = 0.,
                1 => data.pixel_spacing.2 = f64::NAN,
                2 => data.origin.1 = f64::INFINITY,
                3 => data.col_dir = data.row_dir,
                4 => data.row_dir.0 = 2.,
                5 => data.width += 1,
                6 => data.ct_content_revision.clear(),
                // demo() 现携带已识别的 frame uid，清空以保留"未识别空间"用例。
                _ => {
                    data.ct_content_revision = "sha256:real-input".into();
                    data.frame_of_reference_uid.clear();
                }
            }
            assert!(PatientGeometry::from_data(&data).is_err(), "{case}");
        }
        let mut data = demo();
        data.ct_content_revision = "sha256:real-input".into();
        data.frame_of_reference_uid = "synthetic.frame".into();
        assert!(PatientGeometry::from_data(&data).is_ok());
    }

    #[test]
    fn single_slice_does_not_extrapolate_placeholder_spacing() {
        let mut data = demo();
        data.width *= data.slice_count;
        data.slice_count = 1;
        data.pixel_data = Arc::new(
            data.pixel_data
                .as_ref()
                .clone()
                .into_shape((1, data.height, data.width))
                .unwrap(),
        );
        let geometry = PatientGeometry::from_data(&data).unwrap();
        assert_eq!(geometry.patient_to_voxel([2., 2., 0.]), Some([2, 2, 0]));
        assert_eq!(geometry.patient_to_voxel([2., 2., 0.25]), None);
    }

    #[test]
    fn focus_revision_is_stable_and_source_scoped() {
        let data = demo();
        let first = SpatialFocus::from_voxel(&data, [1, 2, 3], None).unwrap();
        assert_eq!(first.revision, 1);
        assert_eq!(
            SpatialFocus::from_voxel(&data, first.voxel, Some(&first)).unwrap(),
            first
        );
        let next = SpatialFocus::from_voxel(&data, [2, 2, 3], Some(&first)).unwrap();
        assert_eq!(next.revision, 2);
        for frame_change in [false, true] {
            let mut changed = data.clone();
            if frame_change {
                changed.frame_of_reference_uid = "another.frame".into();
            } else {
                changed.ct_content_revision = "demo:other-ct".into();
            }
            assert!(!first.is_current(&changed));
            let replacement =
                SpatialFocus::from_voxel(&changed, first.voxel, Some(&first)).unwrap();
            assert_eq!(replacement.revision, 1);
            assert!(replacement.is_current(&changed));
        }
        let mut changed = data;
        changed.origin.0 = 5.;
        assert!(!first.is_current(&changed));
    }

    #[test]
    fn locate_uses_typed_identity_and_real_points_and_rejects_invalid_contours() {
        let mut data = demo();
        let id = data.roi_id(&data.rois[0]);
        assert_eq!(locate_roi(&data, &id), Ok([1, 1, 1]));
        assert_eq!(
            roi_bounds(&data.rois[0]),
            Some(([1., 1., 1.], [5., 4., 4.]))
        );
        assert!(
            locate_roi(
                &data,
                &RoiId {
                    struct_uid: "other".into(),
                    number: id.number
                }
            )
            .is_err()
        );
        Arc::make_mut(&mut data.rois)[1].name = data.rois[0].name.clone();
        let other = data.roi_id(&data.rois[1]);
        assert_eq!(locate_roi(&data, &other), Ok([2, 2, 2]));
        let original = data.rois[0].contours.clone();
        for contours in [
            vec![],
            vec![RoiContour {
                points: vec![0.; 8],
            }],
            vec![RoiContour {
                points: vec![f32::NAN; 9],
            }],
            vec![RoiContour {
                points: vec![1000.; 9],
            }],
        ] {
            Arc::make_mut(&mut data.rois)[0].contours = contours;
            assert!(locate_roi(&data, &id).is_err());
        }
        Arc::make_mut(&mut data.rois)[0].contours = original;
        Arc::make_mut(&mut data.rois)[0].contours.push(RoiContour {
            points: vec![f32::NAN; 9],
        });
        assert!(locate_roi(&data, &id).is_err());
        assert_eq!(roi_bounds(&data.rois[0]), None);
    }
}
