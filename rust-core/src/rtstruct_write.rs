//! 最小合法 RTSTRUCT 写回：患者 + 结构集引用 + ROI + 每层 CLOSED_PLANAR 轮廓。
use crate::{CoreError, DicomData, DicomRoi};
use dicom::core::{
    value::{DataSetSequence, Value},
    DataElement, Length, PrimitiveValue, Tag, VR,
};
use dicom::dictionary_std::tags;
use dicom::object::{FileMetaTableBuilder, InMemDicomObject};
use std::path::Path;

type Element = DataElement<InMemDicomObject>;

const RTSTRUCT: &str = "1.2.840.10008.5.1.4.1.1.481.3";
const CT: &str = "1.2.840.10008.5.1.4.1.1.2";
/// RTReferencedFrameOfReferenceSequence (0008,1115) 不属结构集组，用 (3006,0010) 承载 Frame 序列。
const REFERENCED_FRAME_SEQ: Tag = Tag(0x3006, 0x0010);

fn text(tag: Tag, vr: VR, value: impl Into<String>) -> Element {
    DataElement::new(tag, vr, PrimitiveValue::from(value.into()))
}
fn seq(tag: Tag, items: Vec<Vec<Element>>) -> Element {
    DataElement::new(
        tag,
        VR::SQ,
        Value::Sequence(DataSetSequence::new(
            items
                .into_iter()
                .map(InMemDicomObject::from_element_iter)
                .collect::<Vec<_>>(),
            Length::UNDEFINED,
        )),
    )
}

/// 生成一个基于纳秒时间戳与序列号的合法 UID。
fn gen_uid(counter: &mut u32) -> String {
    *counter += 1;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("1.2.826.0.1.{now}.{counter}")
}

/// 将轮廓 z（患者坐标）映射到对应 CT 切片的 SOPInstanceUID（z 升序索引）。
fn z_to_sop(data: &DicomData, z: f64) -> Option<String> {
    if data.sop_instance_uids_ordered.is_empty() {
        return None;
    }
    let dz = data.pixel_spacing.2;
    let z0 = data.origin.2;
    let index = if dz > 0.0 {
        (((z - z0) / dz).round()).clamp(0.0, (data.sop_instance_uids_ordered.len() - 1) as f64)
    } else {
        0.0
    } as usize;
    data.sop_instance_uids_ordered.get(index).cloned()
}

/// 写回一份包含 `rois` 的 RTSTRUCT 文件到 `path`；`label` 为结构集标签（截断至 16 字符）。
pub fn write_rtstruct(
    data: &DicomData,
    rois: &[DicomRoi],
    path: &Path,
    label: &str,
) -> Result<(), CoreError> {
    let mut counter = 0u32;
    let struct_uid = gen_uid(&mut counter);
    let struct_label: String = label.chars().take(16).collect();

    let mut obj = vec![
        text(tags::SOP_CLASS_UID, VR::UI, RTSTRUCT),
        text(tags::SOP_INSTANCE_UID, VR::UI, &struct_uid),
        text(tags::MODALITY, VR::CS, "RTSTRUCT"),
        text(tags::PATIENT_NAME, VR::PN, data.patient_name.clone()),
        text(tags::PATIENT_ID, VR::LO, data.patient_id.clone()),
        text(
            tags::STUDY_INSTANCE_UID,
            VR::UI,
            data.study_instance_uid.clone(),
        ),
        text(
            tags::SERIES_INSTANCE_UID,
            VR::UI,
            data.series_instance_uid.clone(),
        ),
        text(Tag(0x0020, 0x000D), VR::UI, &struct_uid), // StructureSetUID
        text(tags::STRUCTURE_SET_LABEL, VR::SH, struct_label),
    ];

    // 结构集引用的影像序列（引用全部 CT 切片）。
    let ct_sops: Vec<Vec<Element>> = data
        .sop_instance_uids_ordered
        .iter()
        .map(|sop| {
            vec![
                text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, CT),
                text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, sop),
            ]
        })
        .collect();
    let frame = data.frame_of_reference_uid.clone();
    obj.push(seq(
        REFERENCED_FRAME_SEQ,
        vec![vec![
            text(tags::FRAME_OF_REFERENCE_UID, VR::UI, &frame),
            seq(
                tags::RT_REFERENCED_STUDY_SEQUENCE,
                vec![vec![seq(
                    tags::RT_REFERENCED_SERIES_SEQUENCE,
                    vec![vec![
                        text(
                            tags::SERIES_INSTANCE_UID,
                            VR::UI,
                            data.series_instance_uid.clone(),
                        ),
                        seq(tags::CONTOUR_IMAGE_SEQUENCE, ct_sops),
                    ]],
                )]],
            ),
        ]],
    ));

    // ROI 序列。
    let roi_items: Vec<Vec<Element>> = rois
        .iter()
        .map(|roi| {
            vec![
                text(tags::ROI_NUMBER, VR::IS, roi.number.to_string()),
                text(tags::ROI_NAME, VR::LO, roi.name.clone()),
                text(tags::REFERENCED_FRAME_OF_REFERENCE_UID, VR::UI, &frame),
            ]
        })
        .collect();
    obj.push(seq(tags::STRUCTURE_SET_ROI_SEQUENCE, roi_items));

    // 轮廓序列：每 ROI 一个 ROI_CONTOUR_SEQUENCE item（与解析器/fixture 一致），
    // 其 CONTOUR_SEQUENCE 内每条切片轮廓为一个 inner item（CLOSED_PLANAR）。
    let contour_items: Vec<Vec<Element>> = rois
        .iter()
        .filter_map(|roi| {
            let number = roi.number;
            let color = format!("{}\\{}\\{}", roi.color[0], roi.color[1], roi.color[2]);
            let contours: Vec<Vec<Element>> = roi
                .contours
                .iter()
                .filter_map(|c| {
                    let pts = &c.points;
                    if pts.len() < 9 {
                        return None; // 至少 3 点
                    }
                    let z = pts[2];
                    let sop = z_to_sop(data, z as f64)?;
                    let n_points = pts.len() / 3;
                    let contour_data: String = pts
                        .iter()
                        .map(|v| trim_ds(*v as f64))
                        .collect::<Vec<_>>()
                        .join("\\");
                    Some(vec![
                        text(tags::CONTOUR_GEOMETRIC_TYPE, VR::CS, "CLOSED_PLANAR"),
                        text(tags::NUMBER_OF_CONTOUR_POINTS, VR::IS, n_points.to_string()),
                        text(tags::CONTOUR_DATA, VR::DS, contour_data),
                        seq(
                            tags::CONTOUR_IMAGE_SEQUENCE,
                            vec![vec![
                                text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, CT),
                                text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, sop),
                            ]],
                        ),
                    ])
                })
                .collect();
            if contours.is_empty() {
                return None;
            }
            Some(vec![
                text(tags::REFERENCED_ROI_NUMBER, VR::IS, number.to_string()),
                text(tags::ROI_DISPLAY_COLOR, VR::IS, color),
                seq(tags::CONTOUR_SEQUENCE, contours),
            ])
        })
        .collect();
    obj.push(seq(tags::ROI_CONTOUR_SEQUENCE, contour_items));

    InMemDicomObject::from_element_iter(obj)
        .with_meta(FileMetaTableBuilder::new().transfer_syntax("1.2.840.10008.1.2"))
        .expect("build rtstruct object")
        .write_to_file(path)
        .map_err(|e| CoreError::Load(format!("RTSTRUCT 写回失败: {e}")))
}

/// DICOM DS 数值：最多 6 位小数，去尾零。
fn trim_ds(v: f64) -> String {
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() {
        "0".to_string()
    } else {
        s.to_string()
    }
}
