//! RTSTRUCT 导出往返：demo 会话 ROI 编辑 → export_structure_set → 回读 → 断言 ROI 保留。
use dicom::core::{DataElement, PrimitiveValue, Tag, VR};
use dicom::dictionary_std::tags;
use dicom::object::{FileMetaTableBuilder, InMemDicomObject};
use rtview_core::StudySession;
use std::path::Path;

type Element = DataElement<InMemDicomObject>;

fn text(tag: Tag, vr: VR, value: impl Into<String>) -> Element {
    DataElement::new(tag, vr, PrimitiveValue::from(value.into()))
}
fn number(tag: Tag, value: u16) -> Element {
    DataElement::new(tag, VR::US, PrimitiveValue::from(value))
}

/// CT 切片 SOP UID 必须与 demo 会话的 sop_instance_uids_ordered（demo.sop.0..5）一致。
fn write_ct(directory: &Path, name: &str, sop: &str, z: u16) {
    let width = 8u16;
    let height = 7u16;
    let pixels = vec![
        number(tags::ROWS, height),
        number(tags::COLUMNS, width),
        number(tags::SAMPLES_PER_PIXEL, 1),
        text(tags::PHOTOMETRIC_INTERPRETATION, VR::CS, "MONOCHROME2"),
        number(tags::BITS_ALLOCATED, 16),
        number(tags::BITS_STORED, 16),
        number(tags::HIGH_BIT, 15),
        number(tags::PIXEL_REPRESENTATION, 0),
        text(tags::PIXEL_SPACING, VR::DS, "1\\1"),
        text(tags::IMAGE_ORIENTATION_PATIENT, VR::DS, "1\\0\\0\\0\\1\\0"),
        text(tags::IMAGE_POSITION_PATIENT, VR::DS, format!("0\\0\\{z}")),
        text(tags::RESCALE_SLOPE, VR::DS, "1"),
        text(tags::RESCALE_INTERCEPT, VR::DS, "0"),
        DataElement::new(
            tags::PIXEL_DATA,
            VR::OW,
            PrimitiveValue::U16(vec![0u16; (width * height) as usize].into()),
        ),
    ];
    let mut obj = vec![
        text(tags::SOP_CLASS_UID, VR::UI, "1.2.840.10008.5.1.4.1.1.2"),
        text(tags::SOP_INSTANCE_UID, VR::UI, sop),
        text(tags::MODALITY, VR::CS, "CT"),
        text(tags::PATIENT_NAME, VR::PN, "Synthetic Demo"),
        text(tags::PATIENT_ID, VR::LO, "DEMO-NOT-PATIENT"),
        text(tags::STUDY_INSTANCE_UID, VR::UI, "demo.study"),
        text(tags::SERIES_INSTANCE_UID, VR::UI, "demo.series"),
        text(tags::FRAME_OF_REFERENCE_UID, VR::UI, "demo.frame"),
    ];
    obj.extend(pixels);
    InMemDicomObject::from_element_iter(obj)
        .with_meta(FileMetaTableBuilder::new().transfer_syntax("1.2.840.10008.1.2"))
        .unwrap()
        .write_to_file(directory.join(name))
        .unwrap();
}

#[test]
fn export_structure_set_persists_roi_edits() {
    let dir = std::env::temp_dir().join(format!(
        "rtview-rtstruct-export-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for z in 0..6u16 {
        write_ct(&dir, &format!("ct-{z}.dcm"), &format!("demo.sop.{z}"), z);
    }

    let mut session = StudySession::demo();
    // 复制 ROI 0 → "Rectangle (copy)" 编号 3（内存工作副本），再导出结构集。
    session.duplicate_roi(0).unwrap();
    let path = dir.join("struct_rtview.dcm");
    session.export_structure_set(&path).unwrap();

    let reloaded = StudySession::load(dir.to_str().unwrap())
        .unwrap()
        .snapshot();
    let by_name = |name: &str| reloaded.rois.iter().find(|r| r.name == name);
    // 原有 2 个 ROI + 副本 = 3；副本坐标精确往返。
    assert_eq!(reloaded.rois.len(), 3);
    assert!(by_name("Rectangle").is_some());
    assert!(by_name("Rectangle shifted").is_some());
    let copy = by_name("Rectangle (copy)").expect("复制的 ROI 缺失");
    assert_eq!(copy.number, 3);
    assert_eq!(copy.contours.len(), 4);
    assert_eq!(
        &copy.contours[0].points,
        &vec![1.0, 1.0, 1.0, 5.0, 1.0, 1.0, 5.0, 4.0, 1.0, 1.0, 4.0, 1.0][..]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rename_roi_persists_after_export() {
    let dir = std::env::temp_dir().join(format!(
        "rtview-rename-roi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    for z in 0..6u16 {
        write_ct(&dir, &format!("ct-{z}.dcm"), &format!("demo.sop.{z}"), z);
    }

    let mut session = StudySession::demo();
    // 重命名 ROI 0 → 导出结构集 → 回读；名称更新持久化，编号/坐标不变。
    let before = session.snapshot();
    let original = &before.rois[0];
    session.rename_roi(0, "GTV_renamed".into()).unwrap();
    let path = dir.join("struct_rtview.dcm");
    session.export_structure_set(&path).unwrap();

    let reloaded = StudySession::load(dir.to_str().unwrap())
        .unwrap()
        .snapshot();
    assert_eq!(reloaded.rois.len(), before.rois.len());
    let renamed = &reloaded.rois[0];
    assert_eq!(renamed.name, "GTV_renamed");
    assert_eq!(renamed.number, original.number);
    assert_eq!(renamed.contours.len(), original.contours.len());
    assert_eq!(renamed.contours[0].points, original.contours[0].points);
    // 越界索引拒绝重命名。
    assert!(session.rename_roi(before.rois.len(), "x".into()).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}
