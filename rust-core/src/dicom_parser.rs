use crate::image_decode::decode_image_into;
use crate::revision::{file_revision, read_object};
use crate::{check_cancel, CoreError, Rgb};
use dicom::dictionary_std::tags;
use dicom::object::{DefaultDicomObject, InMemDicomObject};
use dicom::pixeldata::{ConvertOptions, ModalityLutOption, PixelDecoder};
use ndarray::Array3;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc, Mutex, Weak};
use std::time::Instant;
use walkdir::WalkDir;

/// 加载分段计时：设置 `RTVIEW_TIMING` 时输出（存在即开启，保留原兼容行为）。
///
/// 输出形如 `[timing] scan: 123 ms (累计 123 ms)`；`lap` 之间是互斥区间。
struct Timing {
    enabled: bool,
    last: Instant,
    start: Instant,
}

impl Timing {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            enabled: std::env::var_os("RTVIEW_TIMING").is_some(),
            last: now,
            start: now,
        }
    }

    fn lap(&mut self, label: &str) {
        let now = Instant::now();
        if self.enabled {
            eprintln!(
                "[timing] {label}: {} ms (累计 {} ms)",
                (now - self.last).as_millis(),
                (now - self.start).as_millis()
            );
        }
        self.last = now;
    }

    fn total_ms_at(&self, now: Instant) -> u128 {
        (now - self.start).as_millis()
    }

    fn total(&self) {
        if self.enabled {
            let millis = self.total_ms_at(Instant::now());
            eprintln!("[timing] total: {millis} ms (累计 {millis} ms)");
        }
    }
}

#[derive(Clone, Debug)]
pub struct RoiContour {
    pub points: Vec<f32>, // [x0, y0, z0, x1, y1, z1, ...]
}

/// 单条轮廓在 CT 体素坐标系下的包围盒（c/r/s 三轴）。
/// 用于 compute_slice 按层快速跳过必然不匹配的轮廓；由解析阶段一次性构建。
/// 构建公式与 slice.rs 的 world_to_ct 完全一致；NaN 点被 min/max 忽略。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContourZBounds {
    pub c: (f64, f64),
    pub r: (f64, f64),
    pub s: (f64, f64),
}

/// 构建与 DicomRoi.contours 平行的包围盒索引（per-ROI → per-contour）。
/// 与 DicomData 其他字段同批构建；长度不一致时 compute_slice 自动回退暴力扫描。
pub(crate) fn build_roi_contour_z_bounds(
    origin: (f64, f64, f64),
    spacing: (f64, f64, f64),
    row_dir: (f64, f64, f64),
    col_dir: (f64, f64, f64),
    rois: &[DicomRoi],
) -> Arc<Vec<Vec<ContourZBounds>>> {
    let slice_dir = (
        row_dir.1 * col_dir.2 - row_dir.2 * col_dir.1,
        row_dir.2 * col_dir.0 - row_dir.0 * col_dir.2,
        row_dir.0 * col_dir.1 - row_dir.1 * col_dir.0,
    );
    // 空集边界：min/max 收敛到真实极值；若全 NaN 点保持空集，compute_slice 会安全跳过。
    let empty = (f64::INFINITY, f64::NEG_INFINITY);
    // 畸形轮廓（点不足或非法）哨兵：永不跳过，点循环照常处理。
    let sentinel = (-f64::INFINITY, f64::INFINITY);
    let rois = rois
        .iter()
        .map(|roi| {
            roi.contours
                .iter()
                .map(|contour| {
                    if contour.points.len() < 3 || contour.points.len() % 3 != 0 {
                        return ContourZBounds {
                            c: sentinel,
                            r: sentinel,
                            s: sentinel,
                        };
                    }
                    let mut c = empty;
                    let mut r = empty;
                    let mut s = empty;
                    let mut i = 0;
                    while i < contour.points.len() {
                        let vx = contour.points[i] as f64 - origin.0;
                        let vy = contour.points[i + 1] as f64 - origin.1;
                        let vz = contour.points[i + 2] as f64 - origin.2;
                        let cv = (vx * row_dir.0 + vy * row_dir.1 + vz * row_dir.2) / spacing.0;
                        let rv = (vx * col_dir.0 + vy * col_dir.1 + vz * col_dir.2) / spacing.1;
                        let sv =
                            (vx * slice_dir.0 + vy * slice_dir.1 + vz * slice_dir.2) / spacing.2;
                        c = (c.0.min(cv), c.1.max(cv));
                        r = (r.0.min(rv), r.1.max(rv));
                        s = (s.0.min(sv), s.1.max(sv));
                        i += 3;
                    }
                    ContourZBounds { c, r, s }
                })
                .collect()
        })
        .collect();
    Arc::new(rois)
}

#[derive(Clone, Debug)]
pub struct DicomRoi {
    pub name: String,
    pub number: i32,
    pub contours: Vec<RoiContour>,
    pub color: Rgb,
}

/// 文件夹内扫描到的一个 RT 对象（RTSTRUCT / RTPLAN / RTDOSE）
#[derive(Clone, Debug)]
pub struct RtObjectInfo {
    pub uid: String,      // SOPInstanceUID
    pub modality: String, // "RTSTRUCT" | "RTPLAN" | "RTDOSE"
    pub label: String,
    pub description: String,
    pub file_path: PathBuf,
    pub file_name: String,
    pub roi_count: i32,                // RTSTRUCT 有效
    pub total_dose: f32,               // RTDOSE 预留（快速扫描阶段为 0 表示未知）
    pub ref_plan_uid: String,          // RTDOSE -> 引用的 RTPLAN SOPInstanceUID
    pub ref_struct_uid: String,        // RTPLAN -> 引用的 RTSTRUCT SOPInstanceUID
    pub ref_fraction_groups: Vec<i32>, // RTDOSE -> 引用的 FractionGroup 编号（对应处方 1/2/...）
    /// 原始文件内容 SHA-256；仅用于进程内来源/缓存一致性。
    pub content_revision: String,
}

/// 选择的目标 RT 对象：None 按 DOSE→PLAN→STRUCT 引用链跟随，否则回退默认项。
/// 任一字段 Some(空串) 表示明确不加载该对象（取消选择）；None/空串回退引用链。
#[derive(Clone, Debug, Default)]
pub struct RtSelection {
    pub struct_uid: Option<String>,
    pub plan_uid: Option<String>,
    pub dose_uid: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DicomData {
    pub patient_name: String,
    pub patient_id: String,
    pub plan_name: String,
    pub slice_count: usize,
    pub width: usize,
    pub height: usize,
    pub pixel_data: Arc<Array3<i16>>, // HU values
    pub rois: Arc<Vec<DicomRoi>>,
    /// 与 rois/contours 平行的轮廓包围盒索引；空（demo/synth）时 compute_slice 回退暴力扫描。
    pub(crate) roi_contour_z: Arc<Vec<Vec<ContourZBounds>>>,
    pub dose_grid: Option<Arc<Array3<f32>>>, // Dose in Gy
    pub(crate) dose_maximum: Arc<Mutex<DoseMaximum>>,
    pub total_dose: f32,                // Used for percentage calculation
    pub pixel_spacing: (f64, f64, f64), // CT dx, dy, dz
    pub origin: (f64, f64, f64),        // CT ImagePositionPatient
    pub frame_of_reference_uid: String, // CT FrameOfReferenceUID
    pub series_instance_uid: String,    // CT SeriesInstanceUID
    pub study_instance_uid: String,     // CT StudyInstanceUID（RTSTRUCT 写回引用）
    pub sop_instance_uids: std::collections::HashSet<String>, // CT slice SOPInstanceUIDs
    pub sop_instance_uids_ordered: Vec<String>, // CT slice SOPInstanceUID（z 升序，写回 z→SOP 映射）
    pub dose_origin: (f64, f64, f64),           // RTDOSE ImagePositionPatient
    pub dose_spacing: (f64, f64, f64),          // RTDOSE PixelSpacing / FrameOffset
    pub row_dir: (f64, f64, f64),               // ImageOrientationPatient row direction
    pub col_dir: (f64, f64, f64),               // ImageOrientationPatient column direction
    pub dose_row_dir: (f64, f64, f64),          // RTDOSE ImageOrientationPatient row direction
    pub dose_col_dir: (f64, f64, f64),          // RTDOSE ImageOrientationPatient column direction
    pub fractions: i32,                         // NumberOfFractionsPlanned
    pub machine_id: String,                     // TreatmentMachineName
    pub struct_uid: String,                     // 当前使用的 RTSTRUCT SOPInstanceUID
    pub plan_uid: String,                       // 当前使用的 RTPLAN SOPInstanceUID
    pub dose_uid: String,                       // 当前使用的 RTDOSE SOPInstanceUID（无则为空）
    pub(crate) ct_source_files: Vec<(PathBuf, String)>,
    pub(crate) plan_metadata: Arc<PlanMetadata>,
    pub rt_content_revisions: [Option<String>; 3],
    pub ct_content_revision: String,
    pub content_revision: String,
}

pub(crate) fn image_slice_metadata(
    path: &std::path::Path,
    obj: &DefaultDicomObject,
    source_revision: String,
) -> Result<ImageSliceMetadata, CoreError> {
    let sop_class = elem_str(obj, tags::SOP_CLASS_UID);
    let rows = obj
        .element(tags::ROWS)
        .ok()
        .and_then(|e| e.to_int::<u16>().ok());
    let cols = obj
        .element(tags::COLUMNS)
        .ok()
        .and_then(|e| e.to_int::<u16>().ok());

    if let (Some(r), Some(c)) = (rows, cols) {
        let pos = obj
            .element(tags::IMAGE_POSITION_PATIENT)
            .ok()
            .and_then(|e| e.to_multi_float64().ok());
        let spacing = obj
            .element(tags::PIXEL_SPACING)
            .ok()
            .and_then(|e| e.to_multi_float64().ok());
        let iop = obj
            .element(tags::IMAGE_ORIENTATION_PATIENT)
            .ok()
            .and_then(|e| e.to_multi_float64().ok());
        let geometry_valid = rows.is_some_and(|value| value > 0)
            && cols.is_some_and(|value| value > 0)
            && pos
                .as_ref()
                .is_some_and(|values| values.len() == 3 && values.iter().all(|v| v.is_finite()))
            && spacing.as_ref().is_some_and(|values| {
                values.len() == 2 && values.iter().all(|v| v.is_finite() && *v > 0.0)
            })
            && iop
                .as_ref()
                .is_some_and(|values| values.len() == 6 && values.iter().all(|v| v.is_finite()));
        let pos = pos.unwrap_or_else(|| vec![0.0; 3]);
        let spacing = spacing.unwrap_or_else(|| vec![1.0; 2]);
        let iop = iop.unwrap_or_else(|| vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        let row_dir = (
            *iop.get(0).unwrap_or(&1.0),
            *iop.get(1).unwrap_or(&0.0),
            *iop.get(2).unwrap_or(&0.0),
        );
        let col_dir = (
            *iop.get(3).unwrap_or(&0.0),
            *iop.get(4).unwrap_or(&1.0),
            *iop.get(5).unwrap_or(&0.0),
        );

        Ok(ImageSliceMetadata {
            path: path.to_owned(),
            modality: if sop_class == "1.2.840.10008.5.1.4.1.1.2" {
                "CT"
            } else {
                "MR"
            },
            series_uid: elem_str(obj, tags::SERIES_INSTANCE_UID),
            study_instance_uid: elem_str(obj, tags::STUDY_INSTANCE_UID),
            frame_of_reference_uid: elem_str(obj, tags::FRAME_OF_REFERENCE_UID),
            sop_instance_uid: elem_str(obj, tags::SOP_INSTANCE_UID),
            z_pos: pos.get(2).cloned().unwrap_or(0.0),
            x_pos: pos.get(0).cloned().unwrap_or(0.0),
            y_pos: pos.get(1).cloned().unwrap_or(0.0),
            spacing_x: spacing.get(1).cloned().unwrap_or(1.0),
            spacing_y: spacing.get(0).cloned().unwrap_or(1.0),
            row_dir,
            col_dir,
            rows: r as usize,
            cols: c as usize,
            geometry_valid,
            content_revision: source_revision,
            object: None,
        })
    } else {
        Err(CoreError::Load(
            "影像切片缺少有效的 Rows/Columns，无法加载。".into(),
        ))
    }
}

pub(crate) fn validate_image_series(
    slices_meta: &mut [ImageSliceMetadata],
) -> Result<(), CoreError> {
    let Some(first_slice) = slices_meta.first() else {
        return Err(CoreError::Load(
            "未找到有效的 CT 或 MR 影像切片（需包含 Rows/Cols 标签）。".into(),
        ));
    };
    if first_slice.series_uid.is_empty() {
        return Err(CoreError::Load(
            "影像切片缺少 SeriesInstanceUID，无法确定唯一序列。".into(),
        ));
    }
    if slices_meta
        .iter()
        .any(|slice| slice.modality != first_slice.modality || slice.series_uid.is_empty())
    {
        return Err(CoreError::Load(
            "目录包含混合影像类型或缺少 SeriesInstanceUID 的切片，请拆分序列后加载。".into(),
        ));
    }
    if slices_meta
        .iter()
        .any(|slice| slice.series_uid != first_slice.series_uid)
    {
        return Err(CoreError::Load(
            "目录包含多个影像序列，请拆分序列后加载。".into(),
        ));
    }
    validate_image_geometry(slices_meta)?;
    let frame_uid = &slices_meta[0].frame_of_reference_uid;
    if frame_uid.is_empty()
        || slices_meta
            .iter()
            .any(|slice| slice.frame_of_reference_uid != *frame_uid)
    {
        return Err(CoreError::Load(
            "影像序列缺少有效且一致的 FrameOfReferenceUID。".into(),
        ));
    }
    let mut sop_uids = std::collections::HashSet::new();
    if slices_meta.iter().any(|slice| {
        slice.sop_instance_uid.is_empty() || !sop_uids.insert(slice.sop_instance_uid.clone())
    }) {
        return Err(CoreError::Load(
            "影像序列缺少有效或唯一的 SOPInstanceUID。".into(),
        ));
    }
    Ok(())
}

fn decode_image_volume(
    slices: &mut [ImageSliceMetadata],
    cancel: &AtomicBool,
) -> Result<(Array3<i16>, i16, i16), CoreError> {
    let rows = slices[0].rows;
    let cols = slices[0].cols;
    let plane = rows
        .checked_mul(cols)
        .ok_or_else(|| CoreError::Load("影像体积过大。".into()))?;
    let len = plane
        .checked_mul(slices.len())
        .ok_or_else(|| CoreError::Load("影像体积过大。".into()))?;
    let mut buffer = vec![0; len];
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4)
        .min(slices.len());
    let batch = slices.len().div_ceil(workers);
    let (min, max) = std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for (metadata, target) in slices
            .chunks_mut(batch)
            .zip(buffer.chunks_mut(batch * plane))
        {
            jobs.push(scope.spawn(move || {
                let mut min = i16::MAX;
                let mut max = i16::MIN;
                for (meta, target) in metadata.iter_mut().zip(target.chunks_exact_mut(plane)) {
                    check_cancel(cancel)?;
                    // A4：复核完整来源摘要，但消费扫描对象而非重复解析。
                    if file_revision(&meta.path, cancel)? != meta.content_revision {
                        return Err(CoreError::Load("DICOM 对象内容已变化，请重新加载。".into()));
                    }
                    let obj = meta.object.take().ok_or_else(|| {
                        CoreError::Load("扫描得到的影像对象不可用，请重新加载。".into())
                    })?;
                    let (slice_min, slice_max) =
                        decode_image_into(&obj, rows, cols, target, cancel)?;
                    min = min.min(slice_min);
                    max = max.max(slice_max);
                }
                Ok((min, max))
            }));
        }
        let mut min = i16::MAX;
        let mut max = i16::MIN;
        let mut failure = None;
        // 按排序后的区间收集，线程完成顺序不影响输出或首个错误。
        for job in jobs {
            match job
                .join()
                .unwrap_or_else(|_| Err(CoreError::Load("影像解码线程异常退出。".into())))
            {
                Ok((low, high)) => {
                    min = min.min(low);
                    max = max.max(high);
                }
                Err(error) => {
                    if failure.is_none() {
                        failure = Some(error);
                    }
                }
            }
        }
        check_cancel(cancel)?;
        match failure {
            Some(error) => Err(error),
            None => Ok((min, max)),
        }
    })?;
    let volume = Array3::from_shape_vec((slices.len(), rows, cols), buffer)
        .map_err(|_| CoreError::Load("影像体积尺寸无效。".into()))?;
    Ok((volume, min, max))
}

pub(crate) struct ImageSliceMetadata {
    pub(crate) path: PathBuf,
    pub(crate) modality: &'static str,
    pub(crate) series_uid: String,
    pub(crate) study_instance_uid: String,
    pub(crate) frame_of_reference_uid: String,
    pub(crate) sop_instance_uid: String,
    pub(crate) z_pos: f64,
    pub(crate) x_pos: f64,
    pub(crate) y_pos: f64,
    pub(crate) spacing_x: f64,
    pub(crate) spacing_y: f64,
    pub(crate) row_dir: (f64, f64, f64),
    pub(crate) col_dir: (f64, f64, f64),
    pub(crate) rows: usize,
    pub(crate) cols: usize,
    pub(crate) geometry_valid: bool,
    pub(crate) content_revision: String,
    // 仅加载期间持有，按排序后的解码顺序 take，避免再次解析同一文件。
    pub(crate) object: Option<DefaultDicomObject>,
}

#[derive(Clone, Debug, Default)]
pub struct BeamInfo {
    pub number: String,
    pub name: String,
    pub beam_type: String,
    pub radiation_type: String,
    pub machine: String,
    pub energy: String,
    pub gantry_angle: String,
    pub control_points: usize,
}

#[derive(Debug, Default)]
pub(crate) struct DoseMaximum {
    grid: Weak<Array3<f32>>,
    value: f32,
}

impl DicomData {
    /// Weak 绑定实际网格；替换网格或 Arc::make_mut 后不会复用旧值。
    pub(crate) fn maximum_dose(&self, cancel: &AtomicBool) -> Result<f32, CoreError> {
        check_cancel(cancel)?;
        let grid = self.dose_grid.as_ref().ok_or(CoreError::NoDose)?;
        {
            let cached = self
                .dose_maximum
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if cached
                .grid
                .upgrade()
                .is_some_and(|previous| Arc::ptr_eq(&previous, grid))
            {
                return Ok(cached.value);
            }
        }
        let mut value = 0.0f32;
        for (index, &dose) in grid.iter().enumerate() {
            if index % 4096 == 0 {
                check_cancel(cancel)?;
            }
            value = value.max(dose);
        }
        check_cancel(cancel)?;
        *self
            .dose_maximum
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = DoseMaximum {
            grid: Arc::downgrade(grid),
            value,
        };
        Ok(value)
    }

    pub fn beams(&self) -> &[BeamInfo] {
        &self.plan_metadata.beams
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PlanMetadata {
    pub label: String,
    pub name: String,
    pub machine: String,
    pub fraction_groups: Vec<(i32, i32)>,
    pub beams: Vec<BeamInfo>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadCounts {
    pub ct_decodes: u64,
    pub structure_parses: u64,
    pub plan_parses: u64,
    pub dose_decodes: u64,
}

#[derive(Default)]
pub(crate) struct RtReuse {
    pub structure: Option<Arc<DicomData>>,
    pub plan: Option<Arc<DicomData>>,
    pub dose: Option<Arc<DicomData>>,
}

pub struct DicomParser {}

fn elem_str(
    obj: &dicom::object::FileDicomObject<InMemDicomObject>,
    tag: dicom::core::Tag,
) -> String {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_str().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn elem_str_item(obj: &InMemDicomObject, tag: dicom::core::Tag) -> String {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_str().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn close_enough(a: f64, b: f64, tolerance: f64) -> bool {
    (a - b).abs() <= tolerance
}

fn validate_dose_geometry(
    position: &[f64],
    spacing: &[f64],
    orientation: &[f64],
    frame_offsets: &[f64],
    rows: usize,
    cols: usize,
    frames: usize,
) -> Result<f64, CoreError> {
    const DIRECTION_TOLERANCE: f64 = 1e-5;
    const POSITION_TOLERANCE: f64 = 0.05;
    let invalid = || CoreError::Load("RTDOSE 几何缺失、无效或当前不受支持。".into());

    if rows == 0
        || cols == 0
        || frames < 2
        || position.len() != 3
        || position.iter().any(|value| !value.is_finite())
        || spacing.len() != 2
        || spacing
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
        || orientation.len() != 6
        || orientation.iter().any(|value| !value.is_finite())
        || frame_offsets.len() != frames
        || frame_offsets.iter().any(|value| !value.is_finite())
        || frame_offsets[0] != 0.0
    {
        return Err(invalid());
    }

    let row = (orientation[0], orientation[1], orientation[2]);
    let col = (orientation[3], orientation[4], orientation[5]);
    let norm = |vector: (f64, f64, f64)| {
        (vector.0 * vector.0 + vector.1 * vector.1 + vector.2 * vector.2).sqrt()
    };
    let dot = row.0 * col.0 + row.1 * col.1 + row.2 * col.2;
    let normal = (
        row.1 * col.2 - row.2 * col.1,
        row.2 * col.0 - row.0 * col.2,
        row.0 * col.1 - row.1 * col.0,
    );
    if !close_enough(norm(row), 1.0, DIRECTION_TOLERANCE)
        || !close_enough(norm(col), 1.0, DIRECTION_TOLERANCE)
        || dot.abs() > DIRECTION_TOLERANCE
        || normal.0.abs() > DIRECTION_TOLERANCE
        || normal.1.abs() > DIRECTION_TOLERANCE
        || !close_enough(normal.2, 1.0, DIRECTION_TOLERANCE)
    {
        return Err(invalid());
    }

    let dz = frame_offsets[1] - frame_offsets[0];
    if dz <= POSITION_TOLERANCE
        || frame_offsets.windows(2).any(|pair| pair[1] <= pair[0])
        || frame_offsets.windows(2).any(|pair| {
            !close_enough(
                pair[1] - pair[0],
                dz,
                POSITION_TOLERANCE.max(dz.abs() * 0.01),
            )
        })
    {
        return Err(invalid());
    }

    Ok(dz)
}

fn validate_rtstruct_image_references(
    object: &RtObjectInfo,
    cancel: &AtomicBool,
    expected_frame_uid: &str,
    expected_series_uid: &str,
    expected_sop_uids: &std::collections::HashSet<String>,
) -> Result<(), CoreError> {
    let (obj, _) = read_object(&object.file_path, Some(&object.content_revision), cancel)?;
    let frame_sequence_tag = tags::REFERENCED_FRAME_OF_REFERENCE_SEQUENCE;
    let frame_uid_tag = tags::FRAME_OF_REFERENCE_UID;
    let roi_frame_uid_tag = tags::REFERENCED_FRAME_OF_REFERENCE_UID;
    let study_sequence_tag = tags::RT_REFERENCED_STUDY_SEQUENCE;
    let series_sequence_tag = tags::RT_REFERENCED_SERIES_SEQUENCE;
    let contour_image_tag = tags::CONTOUR_IMAGE_SEQUENCE;
    let series_uid_tag = tags::SERIES_INSTANCE_UID;
    let sop_uid_tag = tags::REFERENCED_SOP_INSTANCE_UID;
    let frame_sequence = obj
        .element(frame_sequence_tag)
        .map_err(|_| CoreError::Load("所选 RTSTRUCT 缺少 FrameOfReference 引用。".into()))?;
    let frame_items = frame_sequence
        .items()
        .ok_or_else(|| CoreError::Load("所选 RTSTRUCT 的 FrameOfReference 引用无效。".into()))?;
    let mut frame_uids = std::collections::HashSet::new();
    let mut referenced_sop_uids = Vec::new();
    for frame_item in frame_items {
        let frame_uid = elem_str_item(frame_item, frame_uid_tag);
        if frame_uid.is_empty() {
            return Err(CoreError::Load(
                "所选 RTSTRUCT 的 FrameOfReference UID 缺失或无效。".into(),
            ));
        }
        frame_uids.insert(frame_uid);
        if let Ok(study_sequence) = frame_item.element(study_sequence_tag) {
            let studies = study_sequence
                .items()
                .ok_or_else(|| CoreError::Load("所选 RTSTRUCT 的影像 study 引用无效。".into()))?;
            if studies.is_empty() {
                return Err(CoreError::Load(
                    "所选 RTSTRUCT 的影像 study 引用为空。".into(),
                ));
            }
            for study in studies {
                let series_sequence = study.element(series_sequence_tag).map_err(|_| {
                    CoreError::Load("所选 RTSTRUCT 的影像 study 缺少 series 引用。".into())
                })?;
                let series = series_sequence.items().ok_or_else(|| {
                    CoreError::Load("所选 RTSTRUCT 的影像 series 引用无效。".into())
                })?;
                if series.is_empty() {
                    return Err(CoreError::Load(
                        "所选 RTSTRUCT 的影像 series 引用为空。".into(),
                    ));
                }
                for series_item in series {
                    let series_uid = elem_str_item(series_item, series_uid_tag);
                    if series_uid.is_empty() || series_uid != expected_series_uid {
                        return Err(CoreError::Load(
                            "所选 RTSTRUCT 引用的影像序列与已加载序列不一致。".into(),
                        ));
                    }
                    let before = referenced_sop_uids.len();
                    collect_contour_image_refs(
                        series_item,
                        contour_image_tag,
                        sop_uid_tag,
                        &mut referenced_sop_uids,
                    )?;
                    if referenced_sop_uids.len() == before {
                        return Err(CoreError::Load(
                            "所选 RTSTRUCT 的影像 series 缺少 ContourImageSequence。".into(),
                        ));
                    }
                }
            }
        }
    }
    if frame_uids.len() != 1 {
        return Err(CoreError::Load(
            "所选 RTSTRUCT 必须引用唯一的 FrameOfReference。".into(),
        ));
    }
    if frame_uids
        .iter()
        .next()
        .is_none_or(|uid| uid != expected_frame_uid)
    {
        return Err(CoreError::Load(
            "所选 RTSTRUCT 与影像序列的 FrameOfReference 不一致。".into(),
        ));
    }
    if let Ok(sequence) = obj.element(tags::STRUCTURE_SET_ROI_SEQUENCE) {
        let items = sequence.items().ok_or_else(|| {
            CoreError::Load("所选 RTSTRUCT 的 StructureSetROISequence 无效。".into())
        })?;
        for item in items {
            let roi_frame_uid = elem_str_item(item, roi_frame_uid_tag);
            if roi_frame_uid.is_empty() {
                return Err(CoreError::Load(
                    "所选 RTSTRUCT 的 ROI ReferencedFrameOfReferenceUID 缺失或无效。".into(),
                ));
            }
            if roi_frame_uid != expected_frame_uid {
                return Err(CoreError::Load(
                    "所选 RTSTRUCT 的 ROI FrameOfReference 与影像序列不一致。".into(),
                ));
            }
        }
    }
    let roi_contour_tag = tags::ROI_CONTOUR_SEQUENCE;
    let contour_tag = tags::CONTOUR_SEQUENCE;
    if let Ok(roi_contours) = obj.element(roi_contour_tag) {
        let roi_items = roi_contours
            .items()
            .ok_or_else(|| CoreError::Load("所选 RTSTRUCT 的 ROIContourSequence 无效。".into()))?;
        for roi_item in roi_items {
            if let Ok(contours) = roi_item.element(contour_tag) {
                let contour_items = contours.items().ok_or_else(|| {
                    CoreError::Load("所选 RTSTRUCT 的 ContourSequence 无效。".into())
                })?;
                for contour in contour_items {
                    collect_contour_image_refs(
                        contour,
                        contour_image_tag,
                        sop_uid_tag,
                        &mut referenced_sop_uids,
                    )?;
                }
            }
        }
    }
    if referenced_sop_uids
        .iter()
        .any(|uid| !expected_sop_uids.contains(uid))
    {
        return Err(CoreError::Load(
            "所选 RTSTRUCT 引用的影像切片与已加载序列不一致。".into(),
        ));
    }
    Ok(())
}

fn collect_contour_image_refs(
    parent: &InMemDicomObject,
    sequence_tag: dicom::core::Tag,
    sop_uid_tag: dicom::core::Tag,
    referenced_sop_uids: &mut Vec<String>,
) -> Result<(), CoreError> {
    let Ok(sequence) = parent.element(sequence_tag) else {
        return Ok(());
    };
    let items = sequence
        .items()
        .ok_or_else(|| CoreError::Load("所选 RTSTRUCT 的 ContourImageSequence 无效。".into()))?;
    if items.is_empty() {
        return Err(CoreError::Load(
            "所选 RTSTRUCT 的 ContourImageSequence 为空。".into(),
        ));
    }
    for item in items {
        let sop_uid = elem_str_item(item, sop_uid_tag);
        if sop_uid.is_empty() {
            return Err(CoreError::Load(
                "所选 RTSTRUCT 的 ContourImageSequence 缺少 SOPInstanceUID。".into(),
            ));
        }
        referenced_sop_uids.push(sop_uid);
    }
    Ok(())
}

fn validate_image_geometry(slices: &mut [ImageSliceMetadata]) -> Result<(), CoreError> {
    const DIRECTION_TOLERANCE: f64 = 1e-5;
    const SPACING_TOLERANCE: f64 = 1e-4;
    const POSITION_TOLERANCE: f64 = 0.05;

    let Some(first) = slices.first() else {
        return Err(CoreError::Load("未找到有效的影像几何。".into()));
    };
    if slices.iter().any(|slice| !slice.geometry_valid) {
        return Err(CoreError::Load(
            "影像几何标签缺失或无效，无法安全加载。".into(),
        ));
    }
    if slices.iter().any(|slice| {
        slice.rows != first.rows
            || slice.cols != first.cols
            || !close_enough(slice.spacing_x, first.spacing_x, SPACING_TOLERANCE)
            || !close_enough(slice.spacing_y, first.spacing_y, SPACING_TOLERANCE)
            || [slice.row_dir.0, slice.row_dir.1, slice.row_dir.2]
                .into_iter()
                .zip([first.row_dir.0, first.row_dir.1, first.row_dir.2])
                .any(|(a, b)| !close_enough(a, b, DIRECTION_TOLERANCE))
            || [slice.col_dir.0, slice.col_dir.1, slice.col_dir.2]
                .into_iter()
                .zip([first.col_dir.0, first.col_dir.1, first.col_dir.2])
                .any(|(a, b)| !close_enough(a, b, DIRECTION_TOLERANCE))
    }) {
        return Err(CoreError::Load(
            "影像切片尺寸、像素间距或方向不一致。".into(),
        ));
    }

    let row = first.row_dir;
    let col = first.col_dir;
    let norm = |v: (f64, f64, f64)| (v.0 * v.0 + v.1 * v.1 + v.2 * v.2).sqrt();
    let dot = row.0 * col.0 + row.1 * col.1 + row.2 * col.2;
    let normal = (
        row.1 * col.2 - row.2 * col.1,
        row.2 * col.0 - row.0 * col.2,
        row.0 * col.1 - row.1 * col.0,
    );
    if !close_enough(norm(row), 1.0, DIRECTION_TOLERANCE)
        || !close_enough(norm(col), 1.0, DIRECTION_TOLERANCE)
        || dot.abs() > DIRECTION_TOLERANCE
        || normal.0.abs() > DIRECTION_TOLERANCE
        || normal.1.abs() > DIRECTION_TOLERANCE
        || !close_enough(normal.2, 1.0, DIRECTION_TOLERANCE)
    {
        return Err(CoreError::Load(
            "当前仅支持轴向影像序列，旋转或斜位几何不受支持。".into(),
        ));
    }

    slices.sort_by(|a, b| {
        a.z_pos
            .partial_cmp(&b.z_pos)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for slice in &slices[1..] {
        if !close_enough(slice.x_pos, slices[0].x_pos, POSITION_TOLERANCE)
            || !close_enough(slice.y_pos, slices[0].y_pos, POSITION_TOLERANCE)
        {
            return Err(CoreError::Load("影像切片位置存在平面内偏移。".into()));
        }
    }
    if slices.len() > 1 {
        let first_gap = slices[1].z_pos - slices[0].z_pos;
        if first_gap <= POSITION_TOLERANCE {
            return Err(CoreError::Load("影像切片位置重复或间距无效。".into()));
        }
        if slices.windows(2).any(|pair| {
            let gap = pair[1].z_pos - pair[0].z_pos;
            !close_enough(
                gap,
                first_gap,
                POSITION_TOLERANCE.max(first_gap.abs() * 0.01),
            )
        }) {
            return Err(CoreError::Load("影像切片层间距不均匀。".into()));
        }
    }
    Ok(())
}

/// 从已打开的 DICOM 对象提取 RT 对象描述信息（轻量元数据，不解码像素）
fn build_rt_object_info(
    path: &std::path::Path,
    obj: &dicom::object::FileDicomObject<InMemDicomObject>,
    modality: &str,
    content_revision: String,
) -> RtObjectInfo {
    let uid = elem_str(obj, tags::SOP_INSTANCE_UID);
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let (label, description, roi_count, ref_plan_uid, ref_struct_uid, ref_fraction_groups) =
        match modality {
            "RTSTRUCT" => {
                let label = elem_str(obj, tags::STRUCTURE_SET_LABEL);
                let desc = elem_str(obj, tags::STRUCTURE_SET_DESCRIPTION);
                let roi_count = obj
                    .element(tags::STRUCTURE_SET_ROI_SEQUENCE)
                    .ok()
                    .and_then(|e| e.items().map(|i| i.len() as i32))
                    .unwrap_or(0);
                (
                    label,
                    desc,
                    roi_count,
                    String::new(),
                    String::new(),
                    Vec::new(),
                )
            }
            "RTPLAN" => {
                let label = elem_str(obj, tags::RT_PLAN_LABEL);
                let desc = {
                    let name = elem_str(obj, tags::RT_PLAN_NAME);
                    let d = elem_str(obj, tags::RT_PLAN_DESCRIPTION);
                    if d.is_empty() {
                        name
                    } else {
                        d
                    }
                };
                // 引用的结构集（ReferencedStructureSetSequence -> ReferencedSOPInstanceUID）
                let ref_struct = obj
                    .element(tags::REFERENCED_STRUCTURE_SET_SEQUENCE)
                    .ok()
                    .and_then(|e| e.items().and_then(|i| i.first().cloned()))
                    .map(|item| elem_str_item(&item, tags::REFERENCED_SOP_INSTANCE_UID))
                    .unwrap_or_default();
                (label, desc, 0, String::new(), ref_struct, Vec::new())
            }
            "RTDOSE" => {
                let sum_type = elem_str(obj, tags::DOSE_SUMMATION_TYPE);
                // 引用的计划及处方分组（ReferencedRTPlanSequence ->
                //   ReferencedSOPInstanceUID / ReferencedFractionGroupSequence）
                let (ref_plan, ref_groups) = match obj
                    .element(tags::REFERENCED_RT_PLAN_SEQUENCE)
                    .ok()
                    .and_then(|e| e.items().and_then(|i| i.first().cloned()))
                {
                    Some(item) => {
                        let plan = elem_str_item(&item, tags::REFERENCED_SOP_INSTANCE_UID);
                        let mut groups = Vec::new();
                        if let Ok(fg) = item.element(tags::REFERENCED_FRACTION_GROUP_SEQUENCE) {
                            if let Some(items) = fg.items() {
                                for g in items {
                                    let n = g
                                        .element(tags::REFERENCED_FRACTION_GROUP_NUMBER)
                                        .ok()
                                        .and_then(|e| e.to_int::<i32>().ok());
                                    if let Some(n) = n {
                                        groups.push(n);
                                    }
                                }
                            }
                        }
                        (plan, groups)
                    }
                    None => (String::new(), Vec::new()),
                };
                // 标签区分处方：如 "FRACTION (Rx 1)" / "PLAN (Rx 1+2)"
                let label = if !ref_groups.is_empty() {
                    let rx = ref_groups
                        .iter()
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join("+");
                    if sum_type.is_empty() {
                        format!("Prescription {rx}")
                    } else {
                        format!("{sum_type} (Rx {rx})")
                    }
                } else {
                    sum_type
                };
                (label, String::new(), 0, ref_plan, String::new(), ref_groups)
            }
            _ => (
                String::new(),
                String::new(),
                0,
                String::new(),
                String::new(),
                Vec::new(),
            ),
        };
    RtObjectInfo {
        uid,
        modality: modality.to_string(),
        label: if label.is_empty() {
            file_name.clone()
        } else {
            label
        },
        description,
        file_path: path.to_owned(),
        file_name,
        roi_count,
        total_dose: 0.0,
        ref_plan_uid,
        ref_struct_uid,
        ref_fraction_groups,
        content_revision,
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    hex
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

pub(crate) fn ct_content_revision(slices: &[ImageSliceMetadata]) -> String {
    let mut revisions: Vec<_> = slices
        .iter()
        .map(|slice| slice.content_revision.clone())
        .collect();
    revisions.sort_unstable();
    format!("sha256:{}", sha256_hex(revisions.join("\n").as_bytes()))
}

fn data_content_revision(
    ct_revision: &str,
    structure: Option<&RtObjectInfo>,
    plan: Option<&RtObjectInfo>,
    dose: Option<&RtObjectInfo>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rtview-snapshot-v1\0");
    hasher.update(ct_revision.as_bytes());
    for object in [structure, plan, dose] {
        hasher.update([0]);
        if let Some(object) = object {
            hasher.update(object.uid.as_bytes());
            hasher.update([0]);
            hasher.update(object.content_revision.as_bytes());
        }
    }
    format!("sha256:{}", hex_digest(&hasher.finalize()))
}

fn pick_rt<'a>(
    objects: &'a [RtObjectInfo],
    modality: &str,
    want: &Option<String>,
) -> Result<Option<&'a RtObjectInfo>, CoreError> {
    if let Some(uid) = want {
        return objects
            .iter()
            .find(|object| object.modality == modality && object.uid == *uid)
            .map(Some)
            .ok_or_else(|| CoreError::Load(format!("未找到 UID 为 {uid} 的 {modality} 对象。")));
    }
    Ok(objects.iter().find(|object| object.modality == modality))
}

pub(crate) fn select_rt_objects<'a>(
    objects: &'a [RtObjectInfo],
    selection: &RtSelection,
) -> Result<
    (
        Option<&'a RtObjectInfo>,
        Option<&'a RtObjectInfo>,
        Option<&'a RtObjectInfo>,
    ),
    CoreError,
> {
    let mut uids = std::collections::HashSet::new();
    if objects
        .iter()
        .any(|object| object.uid.is_empty() || !uids.insert(&object.uid))
    {
        return Err(CoreError::Load(
            "RT 对象缺少有效或唯一的 SOPInstanceUID。".into(),
        ));
    }
    // Some("") 表示明确不加载（取消选择）；None/空串回退引用链自动选择。
    let dose = match selection.dose_uid.as_deref() {
        Some("") => None,
        _ => pick_rt(objects, "RTDOSE", &selection.dose_uid)?,
    };
    let plan = match selection.plan_uid.as_deref() {
        Some("") => None,
        _ => {
            let plan_want = selection
                .plan_uid
                .clone()
                .filter(|uid| !uid.is_empty())
                .or_else(|| {
                    dose.map(|dose| dose.ref_plan_uid.clone())
                        .filter(|uid| !uid.is_empty())
                });
            pick_rt(objects, "RTPLAN", &plan_want)?
        }
    };
    let structure = match selection.struct_uid.as_deref() {
        Some("") => None,
        _ => {
            let struct_want = selection
                .struct_uid
                .clone()
                .filter(|uid| !uid.is_empty())
                .or_else(|| {
                    plan.map(|plan| plan.ref_struct_uid.clone())
                        .filter(|uid| !uid.is_empty())
                });
            pick_rt(objects, "RTSTRUCT", &struct_want)?
        }
    };
    Ok((dose, plan, structure))
}

fn validate_rt_reference(
    object: &RtObjectInfo,
    objects: &[RtObjectInfo],
    cancel: &AtomicBool,
) -> Result<(), CoreError> {
    let (obj, _) = read_object(&object.file_path, Some(&object.content_revision), cancel)?;
    if elem_str(&obj, tags::SOP_INSTANCE_UID) != object.uid {
        return Err(CoreError::Load(
            "所选 RT 对象在扫描后发生变化，请重新加载。".into(),
        ));
    }
    let (tag, modality, class, cached_reference) = match object.modality.as_str() {
        "RTDOSE" => (
            tags::REFERENCED_RT_PLAN_SEQUENCE,
            "RTPLAN",
            "1.2.840.10008.5.1.4.1.1.481.5",
            &object.ref_plan_uid,
        ),
        "RTPLAN" => (
            tags::REFERENCED_STRUCTURE_SET_SEQUENCE,
            "RTSTRUCT",
            "1.2.840.10008.5.1.4.1.1.481.3",
            &object.ref_struct_uid,
        ),
        _ => return Ok(()),
    };
    let Ok(sequence) = obj.element(tag) else {
        if cached_reference.is_empty() {
            return Ok(());
        }
        return Err(CoreError::Load(
            "所选 RT 对象在扫描后发生变化，请重新加载。".into(),
        ));
    };
    let items = sequence
        .items()
        .filter(|items| items.len() == 1)
        .ok_or_else(|| {
            CoreError::Load("RT 引用序列无效、为空或引用多个对象，当前不受支持。".into())
        })?;
    let uid = elem_str_item(&items[0], tags::REFERENCED_SOP_INSTANCE_UID);
    if uid.is_empty() || elem_str_item(&items[0], tags::REFERENCED_SOP_CLASS_UID) != class {
        return Err(CoreError::Load(
            "RT 引用缺少有效的 SOPInstanceUID 或 SOPClassUID。".into(),
        ));
    }
    if &uid != cached_reference {
        return Err(CoreError::Load(
            "所选 RT 对象在扫描后发生变化，请重新加载。".into(),
        ));
    }
    pick_rt(objects, modality, &Some(uid))?;
    Ok(())
}

impl DicomParser {
    pub fn new() -> Self {
        Self {}
    }

    /// 扫描文件夹，列出所有并列的 RTSTRUCT / RTPLAN / RTDOSE 对象
    pub fn scan_rt_objects(&self, folder_path: &str) -> Vec<RtObjectInfo> {
        self.scan_rt_objects_with_cancel(folder_path, &AtomicBool::new(false))
            .expect("uncancelled")
    }

    pub fn scan_rt_objects_with_cancel(
        &self,
        folder_path: &str,
        cancel: &AtomicBool,
    ) -> Result<Vec<RtObjectInfo>, CoreError> {
        check_cancel(cancel)?;
        let mut objects = Vec::new();
        for entry in WalkDir::new(folder_path).into_iter().filter_map(|e| e.ok()) {
            check_cancel(cancel)?;
            if !entry.file_type().is_file() {
                continue;
            }
            if let Ok((obj, source_revision)) = read_object(entry.path(), None, cancel) {
                let sop_class = obj
                    .element(tags::SOP_CLASS_UID)
                    .ok()
                    .and_then(|e| e.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let modality = match sop_class.as_str() {
                    "1.2.840.10008.5.1.4.1.1.481.3" => Some("RTSTRUCT"),
                    "1.2.840.10008.5.1.4.1.1.481.5" => Some("RTPLAN"),
                    "1.2.840.10008.5.1.4.1.1.481.2" => Some("RTDOSE"),
                    _ => None,
                };
                if let Some(m) = modality {
                    objects.push(build_rt_object_info(entry.path(), &obj, m, source_revision));
                }
            }
        }
        check_cancel(cancel)?;
        Ok(objects)
    }

    /// 使用默认选择（每个类型的第一个对象）加载文件夹；仅供测试与脚本调用
    #[allow(dead_code)]
    pub fn load_folder(&self, folder_path: &str) -> Result<DicomData, CoreError> {
        self.load_folder_with_selection(folder_path, &RtSelection::default())
    }

    pub fn load_folder_with_selection(
        &self,
        folder_path: &str,
        selection: &RtSelection,
    ) -> Result<DicomData, CoreError> {
        self.load_folder_with_cancel(folder_path, selection, &AtomicBool::new(false))
    }

    pub fn load_folder_with_cancel(
        &self,
        folder_path: &str,
        selection: &RtSelection,
        cancel: &AtomicBool,
    ) -> Result<DicomData, CoreError> {
        self.load_internal(
            folder_path,
            selection,
            None,
            cancel,
            &RtReuse::default(),
            &mut LoadCounts::default(),
        )
        .map(|(data, _)| data)
    }

    /// 初次扫描同时返回 RT 清单，避免 StudySession 另扫描一遍 CT 文件。
    pub(crate) fn load_session_data(
        &self,
        folder_path: &str,
        cancel: &AtomicBool,
    ) -> Result<(DicomData, Vec<RtObjectInfo>, LoadCounts), CoreError> {
        let mut counts = LoadCounts::default();
        let (data, objects) = self.load_internal(
            folder_path,
            &RtSelection::default(),
            None,
            cancel,
            &RtReuse::default(),
            &mut counts,
        )?;
        Ok((data, objects, counts))
    }

    /// 使用初次加载的 CT 和 RT 对象清单；不重新扫描文件夹或解码 CT。
    pub(crate) fn load_rt_with_cached_ct(
        &self,
        folder_path: &str,
        selection: &RtSelection,
        previous: &DicomData,
        objects: &[RtObjectInfo],
        cancel: &AtomicBool,
        reuse: &RtReuse,
        counts: &mut LoadCounts,
    ) -> Result<DicomData, CoreError> {
        self.load_internal(
            folder_path,
            selection,
            Some((previous, objects)),
            cancel,
            reuse,
            counts,
        )
        .map(|(data, _)| data)
    }

    fn load_internal(
        &self,
        folder_path: &str,
        selection: &RtSelection,
        cached: Option<(&DicomData, &[RtObjectInfo])>,
        cancel: &AtomicBool,
        reuse: &RtReuse,
        counts: &mut LoadCounts,
    ) -> Result<(DicomData, Vec<RtObjectInfo>), CoreError> {
        check_cancel(cancel)?;
        let mut timing = Timing::new();
        let mut slices_meta = Vec::new();
        let mut rt_objects: Vec<RtObjectInfo> = Vec::new();
        let mut patient_name = "Unknown".to_string();
        let mut patient_id = "Unknown".to_string();

        if let Some((previous, objects)) = cached {
            rt_objects = objects.to_vec();
            patient_name = previous.patient_name.clone();
            patient_id = previous.patient_id.clone();
        } else {
            // 扫描并行化：目录遍历保持串行（开销低），逐文件 open+SHA256+解析/分类
            // 交给 ≤4 个工作线程；结果按发现顺序归位，保证 patient_name 取首个影像
            // 文件、RT 对象顺序与串行版本一致（select_rt_objects 回退取首个 RT 对象）。
            let paths: Vec<std::path::PathBuf> = WalkDir::new(folder_path)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .map(|e| e.into_path())
                .collect();
            check_cancel(cancel)?;
            if !paths.is_empty() {
                enum ScanItem {
                    Image {
                        metadata: ImageSliceMetadata,
                        patient_name: String,
                        patient_id: String,
                    },
                    Rt(RtObjectInfo),
                }
                let workers = std::thread::available_parallelism()
                    .map_or(1, usize::from)
                    .min(4)
                    .min(paths.len());
                let batch = paths.len().div_ceil(workers);
                let mut slots: Vec<Option<Result<Option<ScanItem>, CoreError>>> =
                    (0..paths.len()).map(|_| None).collect();
                std::thread::scope(|scope| {
                    let mut jobs = Vec::new();
                    for (worker_base, chunk) in paths.chunks(batch).enumerate() {
                        jobs.push(scope.spawn(move || {
                            let mut out = Vec::with_capacity(chunk.len());
                            for (offset, path) in chunk.iter().enumerate() {
                                let index = worker_base * batch + offset;
                                if let Err(error) = check_cancel(cancel) {
                                    out.push((index, Err(error)));
                                    break;
                                }
                                // 保持串行语义：无法解析的文件静默跳过。
                                let scanned = match read_object(path, None, cancel) {
                                    Ok((obj, source_revision)) => {
                                        let sop_class = obj
                                            .element(tags::SOP_CLASS_UID)
                                            .ok()
                                            .and_then(|e| e.to_str().ok())
                                            .unwrap_or_else(|| "Unknown".into());

                                        if sop_class == "1.2.840.10008.5.1.4.1.1.2"
                                            || sop_class == "1.2.840.10008.5.1.4.1.1.4"
                                        {
                                            let patient_name = obj
                                                .element(tags::PATIENT_NAME)
                                                .ok()
                                                .and_then(|e| e.to_str().ok())
                                                .unwrap_or_else(|| "Unknown".into())
                                                .to_string();
                                            let patient_id = obj
                                                .element(tags::PATIENT_ID)
                                                .ok()
                                                .and_then(|e| e.to_str().ok())
                                                .unwrap_or_else(|| "Unknown".into())
                                                .to_string();

                                            match image_slice_metadata(path, &obj, source_revision)
                                            {
                                                Ok(mut metadata) => {
                                                    metadata.object = Some(obj);
                                                    Ok(Some(ScanItem::Image {
                                                        metadata,
                                                        patient_name,
                                                        patient_id,
                                                    }))
                                                }
                                                Err(error) => Err(error),
                                            }
                                        } else if sop_class == "1.2.840.10008.5.1.4.1.1.481.3" {
                                            Ok(Some(ScanItem::Rt(build_rt_object_info(
                                                path,
                                                &obj,
                                                "RTSTRUCT",
                                                source_revision,
                                            ))))
                                        } else if sop_class == "1.2.840.10008.5.1.4.1.1.481.5" {
                                            Ok(Some(ScanItem::Rt(build_rt_object_info(
                                                path,
                                                &obj,
                                                "RTPLAN",
                                                source_revision,
                                            ))))
                                        } else if sop_class == "1.2.840.10008.5.1.4.1.1.481.2" {
                                            Ok(Some(ScanItem::Rt(build_rt_object_info(
                                                path,
                                                &obj,
                                                "RTDOSE",
                                                source_revision,
                                            ))))
                                        } else {
                                            Ok(None)
                                        }
                                    }
                                    Err(_) => Ok(None),
                                };
                                out.push((index, scanned));
                            }
                            out
                        }));
                    }
                    for job in jobs {
                        let results = match job.join() {
                            Ok(results) => results,
                            Err(_) => {
                                return Err(CoreError::Load("扫描线程异常退出。".into()));
                            }
                        };
                        for (index, result) in results {
                            slots[index] = Some(result);
                        }
                    }
                    Ok::<(), CoreError>(())
                })?;
                check_cancel(cancel)?;
                // 按发现顺序归位：patient_name 取首个非 Unknown 的影像文件，
                // RT 对象保持目录顺序。
                for slot in slots {
                    let Some(result) = slot else {
                        return Err(CoreError::Load("扫描线程异常退出。".into()));
                    };
                    if let Some(item) = result? {
                        match item {
                            ScanItem::Image {
                                metadata,
                                patient_name: name,
                                patient_id: id,
                            } => {
                                if patient_name == "Unknown" {
                                    patient_name = name;
                                    patient_id = id;
                                }
                                slices_meta.push(metadata);
                            }
                            ScanItem::Rt(info) => rt_objects.push(info),
                        }
                    }
                }
            }
        }

        if cached.is_none() {
            validate_image_series(&mut slices_meta)?;
        }

        let (image_frame_uid, image_series_uid, image_sop_uids) =
            if let Some((previous, _)) = cached {
                (
                    previous.frame_of_reference_uid.clone(),
                    previous.series_instance_uid.clone(),
                    previous.sop_instance_uids.clone(),
                )
            } else {
                (
                    slices_meta[0].frame_of_reference_uid.clone(),
                    slices_meta[0].series_uid.clone(),
                    slices_meta
                        .iter()
                        .map(|slice| slice.sop_instance_uid.clone())
                        .collect(),
                )
            };

        // 根据 selection 选出目标对象，按 DICOM-RT 引用链联动：
        //   RTDOSE --引用--> RTPLAN --引用--> RTSTRUCT
        // 显式指定的 uid 必须匹配；未指定时按上一级对象的引用跟随，否则回退第一个。
        // dose 特殊规则：Some(空串) 表示明确不加载剂量。
        timing.lap("scan");
        let (dose_info, plan_info_obj, struct_info) = select_rt_objects(&rt_objects, selection)?;
        for object in [dose_info, plan_info_obj, struct_info]
            .into_iter()
            .flatten()
        {
            validate_rt_reference(object, &rt_objects, cancel)?;
        }
        let (dose_info, plan_info_obj, struct_info) = (
            dose_info.cloned(),
            plan_info_obj.cloned(),
            struct_info.cloned(),
        );
        if let Some(struct_info) = &struct_info {
            if !image_frame_uid.is_empty() {
                validate_rtstruct_image_references(
                    struct_info,
                    cancel,
                    &image_frame_uid,
                    &image_series_uid,
                    &image_sop_uids,
                )?;
            }
        }

        let (slices, rows, cols, volume, pixel_spacing, origin, row_dir, col_dir) =
            if let Some((previous, _)) = cached {
                (
                    previous.slice_count,
                    previous.height,
                    previous.width,
                    Arc::clone(&previous.pixel_data),
                    previous.pixel_spacing,
                    previous.origin,
                    previous.row_dir,
                    previous.col_dir,
                )
            } else {
                if slices_meta.is_empty() {
                    return Err(CoreError::Load(
                        "未找到有效的 CT 或 MR 影像切片（需包含 Rows/Cols 标签）。".into(),
                    ));
                }

                slices_meta.sort_by(|a, b| {
                    a.z_pos
                        .partial_cmp(&b.z_pos)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });

                let rows = slices_meta[0].rows;
                let cols = slices_meta[0].cols;
                let slices = slices_meta.len();

                let (volume, min_hu, max_hu) = decode_image_volume(&mut slices_meta, cancel)?;
                counts.ct_decodes += slices as u64;

                eprintln!("[诊断] 影像加载完成。HU 范围: [{}, {}]", min_hu, max_hu);
                if min_hu > -500 {
                    eprintln!(
                        "[警告] 检测到异常的高最小 HU 值 ({})，Rescale Intercept 可能未正确应用。",
                        min_hu
                    );
                }

                let dz = if slices > 1 {
                    (slices_meta[1].z_pos - slices_meta[0].z_pos).abs()
                } else {
                    1.0
                };
                (
                    slices,
                    rows,
                    cols,
                    Arc::new(volume),
                    (slices_meta[0].spacing_x, slices_meta[0].spacing_y, dz),
                    (
                        slices_meta[0].x_pos,
                        slices_meta[0].y_pos,
                        slices_meta[0].z_pos,
                    ),
                    slices_meta[0].row_dir,
                    slices_meta[0].col_dir,
                )
            };
        timing.lap(if cached.is_some() {
            "ct_cached"
        } else {
            "ct_decode"
        });
        check_cancel(cancel)?;

        let rois = if let Some(previous) = &reuse.structure {
            Arc::clone(&previous.rois)
        } else {
            counts.structure_parses += u64::from(struct_info.is_some());
            let mut rois = Vec::new();
            let clinical_palette = [
                [255, 0, 0],
                [0, 255, 0],
                [0, 0, 255],
                [255, 255, 0],
                [255, 0, 255],
                [0, 255, 255],
                [255, 165, 0],
                [127, 255, 0],
                [30, 144, 255],
                [255, 20, 147],
                [160, 82, 45],
                [147, 112, 219],
                [32, 178, 170],
                [255, 215, 0],
                [220, 20, 60],
                [0, 206, 209],
                [173, 255, 47],
                [65, 105, 225],
            ];
            if let Some(struct_info) = &struct_info {
                let (obj, _) = read_object(
                    &struct_info.file_path,
                    Some(&struct_info.content_revision),
                    cancel,
                )?;
                {
                    // 1. 建立 ROI 编号到名称的映射
                    let mut name_map = std::collections::HashMap::new();
                    let mut color_map = std::collections::HashMap::new();
                    if let Ok(ss_seq) = obj.element(tags::STRUCTURE_SET_ROI_SEQUENCE) {
                        if let Some(items) = ss_seq.items() {
                            for item in items {
                                let num = item
                                    .element(tags::ROI_NUMBER)
                                    .ok()
                                    .and_then(|e: &_| e.to_int::<i32>().ok())
                                    .unwrap_or(0);
                                let name = item
                                    .element(tags::ROI_NAME)
                                    .ok()
                                    .and_then(|e: &_| e.to_str().ok())
                                    .map(|s: std::borrow::Cow<str>| s.to_string())
                                    .unwrap_or_else(|| "Unknown".into());
                                name_map.insert(num, name);
                            }
                        }
                    }

                    // 2. 提取颜色 (ROI Display Color, 3006,002A)
                    if let Ok(contour_seq) = obj.element(tags::ROI_CONTOUR_SEQUENCE) {
                        if let Some(items) = contour_seq.items() {
                            for item in items {
                                let roi_num = item
                                    .element(tags::REFERENCED_ROI_NUMBER)
                                    .ok()
                                    .and_then(|e: &_| e.to_int::<i32>().ok())
                                    .unwrap_or(0);
                                if let Ok(c) = item.element(tags::ROI_DISPLAY_COLOR) {
                                    if let Ok(rgb) = c.to_multi_int::<i32>() {
                                        if rgb.len() >= 3 {
                                            let r = rgb[0].clamp(0, 255) as u8;
                                            let g = rgb[1].clamp(0, 255) as u8;
                                            let b = rgb[2].clamp(0, 255) as u8;
                                            color_map.insert(roi_num, [r, g, b]);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // 3. 提取轮廓
                    if let Ok(contour_seq) = obj.element(tags::ROI_CONTOUR_SEQUENCE) {
                        if let Some(items) = contour_seq.items() {
                            for (roi_idx, item) in items.iter().enumerate() {
                                check_cancel(cancel)?;
                                let roi_num = item
                                    .element(tags::REFERENCED_ROI_NUMBER)
                                    .ok()
                                    .and_then(|e: &_| e.to_int::<i32>().ok())
                                    .unwrap_or(0);
                                let name = name_map
                                    .get(&roi_num)
                                    .cloned()
                                    .unwrap_or_else(|| format!("ROI_{}", roi_num));

                                let mut contours = Vec::new();
                                if let Ok(c_seq) = item.element(tags::CONTOUR_SEQUENCE) {
                                    if let Some(inner_items) = c_seq.items() {
                                        for c_item in inner_items {
                                            check_cancel(cancel)?;
                                            if let Ok(c_data) = c_item.element(tags::CONTOUR_DATA) {
                                                if let Ok(coords) = c_data.to_multi_float64() {
                                                    contours.push(RoiContour {
                                                        points: coords
                                                            .into_iter()
                                                            .map(|f| f as f32)
                                                            .collect::<Vec<f32>>(),
                                                    });
                                                }
                                            }
                                        }
                                    }
                                }

                                rois.push(DicomRoi {
                                    name,
                                    number: roi_num,
                                    contours,
                                    color: color_map.get(&roi_num).cloned().unwrap_or_else(|| {
                                        clinical_palette[roi_idx % clinical_palette.len()]
                                    }),
                                });
                            }
                        }
                    }
                }
            }

            if rois.is_empty() {
                rois.push(DicomRoi {
                    name: "(No ROIs found)".into(),
                    number: 0,
                    contours: vec![],
                    color: [136, 136, 136],
                });
            }

            Arc::new(rois)
        };
        check_cancel(cancel)?;
        // --- 解析 RTPLAN 元数据 ---
        let plan_metadata = if let Some(previous) = &reuse.plan {
            Arc::clone(&previous.plan_metadata)
        } else {
            counts.plan_parses += u64::from(plan_info_obj.is_some());
            let mut plan_label = String::new();
            let mut plan_display_name = String::new();
            let mut machine_id = String::new();
            let mut beams = Vec::new();
            // 所有处方分组：(FractionGroupNumber, NumberOfFractionsPlanned)
            let mut fraction_groups: Vec<(i32, i32)> = Vec::new();
            if let Some(plan) = &plan_info_obj {
                let (obj, _) = read_object(&plan.file_path, Some(&plan.content_revision), cancel)?;
                {
                    plan_label = elem_str(&obj, tags::RT_PLAN_LABEL);
                    plan_display_name = elem_str(&obj, tags::RT_PLAN_NAME);
                    if plan_display_name.is_empty() {
                        plan_display_name = plan_label.clone();
                    }
                    if let Ok(fg_seq) = obj.element(tags::FRACTION_GROUP_SEQUENCE) {
                        if let Some(items) = fg_seq.items() {
                            for g in items {
                                let num = g
                                    .element(tags::FRACTION_GROUP_NUMBER)
                                    .ok()
                                    .and_then(|e| e.to_int::<i32>().ok())
                                    .unwrap_or(0);
                                let f = g
                                    .element(tags::NUMBER_OF_FRACTIONS_PLANNED)
                                    .ok()
                                    .and_then(|e| e.to_int::<i32>().ok())
                                    .unwrap_or(0);
                                fraction_groups.push((num, f));
                            }
                        }
                    }
                    if let Ok(beam_seq) = obj.element(tags::BEAM_SEQUENCE) {
                        if let Some(items) = beam_seq.items() {
                            for beam in items {
                                let points = beam
                                    .element(tags::CONTROL_POINT_SEQUENCE)
                                    .ok()
                                    .and_then(|element| element.items());
                                let first = points.and_then(|items| items.first());
                                beams.push(BeamInfo {
                                    number: elem_str_item(beam, tags::BEAM_NUMBER),
                                    name: elem_str_item(beam, tags::BEAM_NAME),
                                    beam_type: elem_str_item(beam, tags::BEAM_TYPE),
                                    radiation_type: elem_str_item(beam, tags::RADIATION_TYPE),
                                    machine: elem_str_item(beam, tags::TREATMENT_MACHINE_NAME),
                                    energy: first
                                        .map(|point| {
                                            elem_str_item(point, tags::NOMINAL_BEAM_ENERGY)
                                        })
                                        .unwrap_or_default(),
                                    gantry_angle: first
                                        .map(|point| elem_str_item(point, tags::GANTRY_ANGLE))
                                        .unwrap_or_default(),
                                    control_points: points.map_or(0, |items| items.len()),
                                });
                            }
                            if let Some(first) = items.first() {
                                machine_id = elem_str_item(first, tags::TREATMENT_MACHINE_NAME);
                            }
                        }
                    }
                }
            }
            Arc::new(PlanMetadata {
                label: plan_label,
                name: plan_display_name,
                machine: machine_id,
                fraction_groups,
                beams,
            })
        };
        let plan_label = plan_metadata.label.clone();
        let plan_display_name = plan_metadata.name.clone();
        let machine_id = plan_metadata.machine.clone();
        let fraction_groups = &plan_metadata.fraction_groups;
        // 当前剂量的分次数：
        //   剂量明确引用了本计划的某些处方分组 -> 取这些分组的分次数之和
        //   否则（如 Prescription1+2 汇总剂量或无引用）-> 取全部分组之和（单分组计划与原行为一致）
        let total_fractions: i32 = fraction_groups.iter().map(|g| g.1).sum();
        let fractions = match (&dose_info, &plan_info_obj) {
            (Some(d), Some(p))
                if !d.ref_fraction_groups.is_empty()
                    && (d.ref_plan_uid.is_empty() || d.ref_plan_uid == p.uid) =>
            {
                let sum: i32 = d
                    .ref_fraction_groups
                    .iter()
                    .filter_map(|n| fraction_groups.iter().find(|g| &g.0 == n))
                    .map(|g| g.1)
                    .sum();
                if sum > 0 {
                    sum
                } else {
                    total_fractions
                }
            }
            _ => total_fractions,
        };
        eprintln!(
            "RTPLAN 元数据: label={:?}, name={:?}, groups={:?}, dose_refs={:?}, fractions={}, machine={:?}",
            plan_label,
            plan_display_name,
            fraction_groups,
            dose_info.as_ref().map(|d| d.ref_fraction_groups.clone()),
            fractions,
            machine_id
        );

        check_cancel(cancel)?;
        // --- 加载 RTDOSE ---
        let mut dose_grid = None;
        let mut dose_origin = (0.0, 0.0, 0.0);
        let mut dose_spacing = (1.0, 1.0, 1.0);
        let mut dose_row_dir = (1.0, 0.0, 0.0);
        let mut dose_col_dir = (0.0, 1.0, 0.0);
        let mut total_dose: f32 = 0.0;

        timing.lap("rtstruct");
        if let Some(previous) = &reuse.dose {
            dose_grid = previous.dose_grid.clone();
            dose_origin = previous.dose_origin;
            dose_spacing = previous.dose_spacing;
            dose_row_dir = previous.dose_row_dir;
            dose_col_dir = previous.dose_col_dir;
            total_dose = previous.total_dose;
        } else if let Some(dose_file) = &dose_info {
            {
                let (obj, _) = read_object(
                    &dose_file.file_path,
                    Some(&dose_file.content_revision),
                    cancel,
                )?;
                let dose_units = elem_str(&obj, tags::DOSE_UNITS);
                if !dose_units.eq_ignore_ascii_case("GY") {
                    return Err(CoreError::Load(
                        "RTDOSE 的 DoseUnits 缺失或不受支持；当前仅支持 GY。".into(),
                    ));
                }
                if !elem_str(&obj, tags::DOSE_TYPE).eq_ignore_ascii_case("PHYSICAL") {
                    return Err(CoreError::Load(
                        "RTDOSE 的 DoseType 当前仅支持 PHYSICAL。".into(),
                    ));
                }
                let dose_frame_uid = elem_str(&obj, tags::FRAME_OF_REFERENCE_UID);
                if image_frame_uid.is_empty()
                    || dose_frame_uid.is_empty()
                    || dose_frame_uid != image_frame_uid
                {
                    return Err(CoreError::Load(
                        "RTDOSE 与影像序列的 FrameOfReference 不一致或缺失。".into(),
                    ));
                }

                // 提取并验证规则、正向、轴向剂量网格几何。
                let invalid_geometry =
                    || CoreError::Load("RTDOSE 几何缺失、无效或当前不受支持。".into());
                let pos = obj
                    .element(tags::IMAGE_POSITION_PATIENT)
                    .ok()
                    .and_then(|element| element.to_multi_float64().ok())
                    .ok_or_else(invalid_geometry)?;
                let spacing = obj
                    .element(tags::PIXEL_SPACING)
                    .ok()
                    .and_then(|element| element.to_multi_float64().ok())
                    .ok_or_else(invalid_geometry)?;
                let dose_iop = obj
                    .element(tags::IMAGE_ORIENTATION_PATIENT)
                    .ok()
                    .and_then(|element| element.to_multi_float64().ok())
                    .ok_or_else(invalid_geometry)?;
                let frame_offsets = obj
                    .element(tags::GRID_FRAME_OFFSET_VECTOR)
                    .ok()
                    .and_then(|element| element.to_multi_float64().ok())
                    .ok_or_else(invalid_geometry)?;
                let rows = obj
                    .element(tags::ROWS)
                    .ok()
                    .and_then(|element| element.to_int::<u16>().ok())
                    .ok_or_else(invalid_geometry)? as usize;
                let cols = obj
                    .element(tags::COLUMNS)
                    .ok()
                    .and_then(|element| element.to_int::<u16>().ok())
                    .ok_or_else(invalid_geometry)? as usize;
                let frames = obj
                    .element(tags::NUMBER_OF_FRAMES)
                    .ok()
                    .and_then(|element| element.to_int::<u32>().ok())
                    .ok_or_else(invalid_geometry)? as usize;
                let dz = validate_dose_geometry(
                    &pos,
                    &spacing,
                    &dose_iop,
                    &frame_offsets,
                    rows,
                    cols,
                    frames,
                )?;
                dose_origin = (pos[0], pos[1], pos[2]);
                dose_spacing = (spacing[1], spacing[0], dz);
                dose_row_dir = (dose_iop[0], dose_iop[1], dose_iop[2]);
                dose_col_dir = (dose_iop[3], dose_iop[4], dose_iop[5]);

                let scaling = obj
                    .element(tags::DOSE_GRID_SCALING)
                    .ok()
                    .and_then(|element| element.to_multi_float64().ok())
                    .filter(|values| values.len() == 1)
                    .map(|values| values[0])
                    .filter(|value| value.is_finite() && *value > 0.0)
                    .ok_or_else(|| {
                        CoreError::Load("RTDOSE 的 DoseGridScaling 缺失、无效或非正数。".into())
                    })?;
                let bits_allocated = obj
                    .element(tags::BITS_ALLOCATED)
                    .ok()
                    .and_then(|element| element.to_int::<u16>().ok())
                    .filter(|bits| matches!(bits, 16 | 32))
                    .ok_or_else(|| {
                        CoreError::Load("RTDOSE 的 BitsAllocated 当前仅支持 16 或 32。".into())
                    })?;
                let pixel_repr = obj
                    .element(tags::PIXEL_REPRESENTATION)
                    .ok()
                    .and_then(|element| element.to_int::<u16>().ok())
                    .filter(|representation| *representation == 0)
                    .ok_or_else(|| {
                        CoreError::Load(
                            "RTDOSE 的 PixelRepresentation 当前仅支持无符号像素。".into(),
                        )
                    })?;
                let samples_per_pixel = obj
                    .element(tags::SAMPLES_PER_PIXEL)
                    .ok()
                    .and_then(|element| element.to_int::<u16>().ok())
                    .filter(|samples| *samples == 1)
                    .ok_or_else(|| {
                        CoreError::Load("RTDOSE 的 SamplesPerPixel 必须为 1。".into())
                    })?;
                let voxel_count = frames
                    .checked_mul(rows)
                    .and_then(|count| count.checked_mul(cols))
                    .ok_or_else(|| CoreError::Load("RTDOSE 体素数量溢出。".into()))?;
                eprintln!(
                    "RTDOSE 元数据 rows={}, cols={}, frames={}, bits_allocated={}, pixel_repr={}",
                    rows, cols, frames, bits_allocated, pixel_repr
                );

                let invalid_pixels =
                    || CoreError::Load("RTDOSE 像素布局、数量或解码结果无效。".into());
                for (tag, expected) in [
                    (tags::BITS_STORED, bits_allocated),
                    (tags::HIGH_BIT, bits_allocated - 1),
                ] {
                    if obj
                        .element(tag)
                        .ok()
                        .and_then(|element| element.to_int::<u16>().ok())
                        != Some(expected)
                    {
                        return Err(invalid_pixels());
                    }
                }
                if elem_str(&obj, tags::PHOTOMETRIC_INTERPRETATION) != "MONOCHROME2" {
                    return Err(invalid_pixels());
                }
                // dicom-rs 0.9 的数值转换仅支持 8/16 位；32 位只接受原生小端像素，
                // 禁止把压缩流或未知传输语法的 bytes 当作原始整数回退解析。
                if bits_allocated == 32
                    && !matches!(
                        obj.meta().transfer_syntax(),
                        "1.2.840.10008.1.2" | "1.2.840.10008.1.2.1"
                    )
                {
                    return Err(CoreError::Load(
                        "32 位 RTDOSE 当前仅支持原生小端传输语法。".into(),
                    ));
                }
                counts.dose_decodes += 1;
                let pixels = obj.decode_pixel_data().map_err(|_| invalid_pixels())?;
                let expected_bytes = voxel_count
                    .checked_mul(usize::from(bits_allocated / 8))
                    .ok_or_else(invalid_pixels)?;
                if pixels.rows() as usize != rows
                    || pixels.columns() as usize != cols
                    || pixels.number_of_frames() as usize != frames
                    || pixels.samples_per_pixel() != samples_per_pixel
                    || pixels.bits_allocated() != bits_allocated
                    || pixels.data().len() != expected_bytes
                {
                    return Err(invalid_pixels());
                }
                let raw_dose_vals: Vec<f64> = if bits_allocated == 32 {
                    pixels
                        .data()
                        .chunks_exact(4)
                        .map(|chunk| {
                            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64
                        })
                        .collect()
                } else {
                    pixels
                        .to_vec_with_options::<f64>(
                            &ConvertOptions::new().with_modality_lut(ModalityLutOption::None),
                        )
                        .map_err(|_| invalid_pixels())?
                };
                if raw_dose_vals.len() != voxel_count {
                    return Err(invalid_pixels());
                }
                let mut dose = Array3::<f32>::zeros((frames, rows, cols));
                for (index, value) in dose.iter_mut().enumerate() {
                    if index % (rows * cols) == 0 {
                        check_cancel(cancel)?;
                    }
                    let scaled = raw_dose_vals[index] * scaling;
                    if !scaled.is_finite() || scaled < 0.0 || scaled > f32::MAX as f64 {
                        return Err(CoreError::Load(
                            "RTDOSE 缩放后的剂量超出有效数值范围。".into(),
                        ));
                    }
                    *value = scaled as f32;
                    total_dose = total_dose.max(*value);
                }
                dose_grid = Some(Arc::new(dose));
                eprintln!(
                    "[成功] RTDOSE 加载完成 ({}x{}x{}), MaxDose: {} Gy",
                    cols, rows, frames, total_dose
                );
            }
        }

        // 计划名优先级：RTPlanName/Label > 结构集标签 > 默认值
        let final_plan_name = if !plan_display_name.is_empty() {
            plan_display_name
        } else if !plan_label.is_empty() {
            plan_label.clone()
        } else if let Some(s) = &struct_info {
            if s.label.is_empty() {
                "Loaded Plan".to_string()
            } else {
                s.label.clone()
            }
        } else {
            "Loaded Plan".to_string()
        };

        let ct_revision = cached.map_or_else(
            || ct_content_revision(&slices_meta),
            |(previous, _)| previous.ct_content_revision.clone(),
        );
        let rt_revisions = [
            struct_info.as_ref(),
            plan_info_obj.as_ref(),
            dose_info.as_ref(),
        ]
        .map(|object| object.map(|object| object.content_revision.clone()));
        let content_revision = data_content_revision(
            &ct_revision,
            struct_info.as_ref(),
            plan_info_obj.as_ref(),
            dose_info.as_ref(),
        );
        timing.lap("rtdose");
        timing.total();
        check_cancel(cancel)?;
        // 构建与 rois 平行的轮廓包围盒索引，供 compute_slice 按层跳过轮廓。
        let roi_contour_z =
            build_roi_contour_z_bounds(origin, pixel_spacing, row_dir, col_dir, rois.as_ref());
        // 排序后构建 RTSTRUCT 写回所需的 study UID 与 z 升序 SOP 列表。
        let (study_instance_uid, sop_instance_uids_ordered) = if let Some((previous, _)) = cached {
            (
                previous.study_instance_uid.clone(),
                previous.sop_instance_uids_ordered.clone(),
            )
        } else {
            (
                slices_meta[0].study_instance_uid.clone(),
                slices_meta
                    .iter()
                    .map(|slice| slice.sop_instance_uid.clone())
                    .collect(),
            )
        };
        Ok((
            DicomData {
                patient_name,
                patient_id,
                plan_name: final_plan_name,
                slice_count: slices,
                width: cols,
                height: rows,
                pixel_data: volume,
                rois,
                roi_contour_z,
                dose_grid,
                dose_maximum: Default::default(),
                total_dose,
                pixel_spacing,
                origin,
                frame_of_reference_uid: image_frame_uid,
                series_instance_uid: image_series_uid,
                study_instance_uid,
                sop_instance_uids: image_sop_uids,
                sop_instance_uids_ordered,
                dose_origin,
                dose_spacing,
                row_dir,
                col_dir,
                dose_row_dir,
                dose_col_dir,
                fractions,
                machine_id,
                struct_uid: struct_info
                    .as_ref()
                    .map(|i| i.uid.clone())
                    .unwrap_or_default(),
                plan_uid: plan_info_obj
                    .as_ref()
                    .map(|i| i.uid.clone())
                    .unwrap_or_default(),
                dose_uid: dose_info
                    .as_ref()
                    .map(|i| i.uid.clone())
                    .unwrap_or_default(),
                ct_source_files: if let Some((previous, _)) = cached {
                    previous.ct_source_files.clone()
                } else {
                    slices_meta
                        .iter()
                        .map(|slice| (slice.path.clone(), slice.content_revision.clone()))
                        .collect()
                },
                ct_content_revision: ct_revision,
                rt_content_revisions: rt_revisions,
                content_revision,
                plan_metadata,
            },
            rt_objects,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{DicomParser, RtSelection, Timing};

    #[test]
    fn timing_total_measures_start_not_last_lap() {
        let now = std::time::Instant::now();
        let timing = Timing {
            enabled: false,
            start: now - std::time::Duration::from_millis(50),
            last: now,
        };
        assert_eq!(timing.total_ms_at(now), 50);
    }

    #[test]
    #[ignore = "需要 RTVIEW_DOSE_TEST_DATA；数据须包含可用 RTDOSE"]
    fn test_load_external_dose_grid() {
        let path = std::env::var("RTVIEW_DOSE_TEST_DATA")
            .expect("显式设置 RTVIEW_DOSE_TEST_DATA 后才能运行此用例");
        assert!(std::path::Path::new(&path).is_dir(), "测试输入不是目录");
        let parser = DicomParser::new();
        let data = parser.load_folder(&path).expect("load folder failed");
        assert!(data.dose_grid.is_some(), "dose_grid should be loaded");
        assert!(data.total_dose > 0.0, "total_dose should be > 0");
    }

    /// 专用外部 fixture 须包含 1 RS + 1 RP + 3 RD，不是任意患者的通用用例。
    #[test]
    #[ignore = "需要 RTVIEW_MULTI_RT_TEST_DATA；专用多 RT fixture"]
    fn test_multiple_rt_objects_selection() {
        let folder = std::env::var("RTVIEW_MULTI_RT_TEST_DATA")
            .expect("显式设置 RTVIEW_MULTI_RT_TEST_DATA 后才能运行此用例");
        assert!(std::path::Path::new(&folder).is_dir(), "测试输入不是目录");
        let path = folder.as_str();
        let parser = DicomParser::new();

        // 1. 扫描：应识别 1 RTSTRUCT / 1 RTPLAN / 3 RTDOSE
        let objects = parser.scan_rt_objects(path);
        let n_struct = objects.iter().filter(|o| o.modality == "RTSTRUCT").count();
        let n_plan = objects.iter().filter(|o| o.modality == "RTPLAN").count();
        let n_dose = objects.iter().filter(|o| o.modality == "RTDOSE").count();
        assert_eq!(n_struct, 1, "should find 1 RTSTRUCT");
        assert_eq!(n_plan, 1, "should find 1 RTPLAN");
        assert_eq!(n_dose, 3, "should find 3 RTDOSE");
        for o in &objects {
            assert!(!o.uid.is_empty(), "SOPInstanceUID should be present");
            assert!(!o.label.is_empty(), "label should fall back to file name");
        }

        // 2. 默认加载：应选中第一个 dose
        let default = parser.load_folder(path).expect("default load failed");
        let first_dose_uid = objects
            .iter()
            .find(|o| o.modality == "RTDOSE")
            .unwrap()
            .uid
            .clone();
        assert_eq!(
            default.dose_uid, first_dose_uid,
            "default selection should be the first dose"
        );
        assert!(
            default.dose_grid.is_some(),
            "dose_grid should be loaded by default"
        );
        assert!(!default.plan_uid.is_empty(), "plan_uid should be set");
        assert!(!default.struct_uid.is_empty(), "struct_uid should be set");

        // 2.1 引用链：若第一个 dose 引用了文件夹内存在的计划，则默认选择应跟随它
        let first_dose = objects
            .iter()
            .find(|o| o.modality == "RTDOSE")
            .unwrap()
            .clone();
        if !first_dose.ref_plan_uid.is_empty()
            && objects.iter().any(|o| o.uid == first_dose.ref_plan_uid)
        {
            assert_eq!(
                default.plan_uid, first_dose.ref_plan_uid,
                "plan should follow the dose's referenced plan"
            );
        }

        // 3. 指定第三个 dose：应选中它
        let third = objects
            .iter()
            .filter(|o| o.modality == "RTDOSE")
            .nth(2)
            .unwrap()
            .clone();
        let sel = RtSelection {
            dose_uid: Some(third.uid.clone()),
            ..Default::default()
        };
        let picked = parser
            .load_folder_with_selection(path, &sel)
            .expect("selection load failed");
        assert_eq!(
            picked.dose_uid, third.uid,
            "should select the requested dose"
        );
        assert!(
            picked.dose_grid.is_some(),
            "dose_grid should be loaded for selected dose"
        );

        // 4. Some(空串) 表示明确不加载剂量
        let none = parser
            .load_folder_with_selection(
                path,
                &RtSelection {
                    dose_uid: Some(String::new()),
                    ..Default::default()
                },
            )
            .expect("no-dose load failed");
        assert!(none.dose_grid.is_none(), "dose_grid should NOT be loaded");
        assert_eq!(none.total_dose, 0.0);
        assert_eq!(none.dose_uid, "");
    }
}
