//! RTSTRUCT 写回往返：demo 数据 + 匹配 CT → write_rtstruct → DicomParser 回读 → 断言 ROI。
use dicom::core::{header::Header, value::Value, DataElement, PrimitiveValue, Tag, VR};
use dicom::dictionary_std::tags;
use dicom::object::{FileMetaTableBuilder, InMemDicomObject};
use rtview_core::{DicomRoi, RoiContour, StudySession};
use std::path::Path;

type Element = DataElement<InMemDicomObject>;

fn text(tag: Tag, vr: VR, value: impl Into<String>) -> Element {
    DataElement::new(tag, vr, PrimitiveValue::from(value.into()))
}
fn number(tag: Tag, value: u16) -> Element {
    DataElement::new(tag, VR::US, PrimitiveValue::from(value))
}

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
        text(tags::PATIENT_NAME, VR::PN, "Synthetic^Fixture"),
        text(tags::PATIENT_ID, VR::LO, "NOT-A-PATIENT"),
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
fn rtstruct_roundtrip_preserves_rois() {
    let data = StudySession::demo().snapshot();
    let dir = std::env::temp_dir().join(format!(
        "sfrt-rtstruct-{}-{}",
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

    let rois = vec![
        DicomRoi {
            name: "SFRT_main".into(),
            number: 10,
            color: [57, 135, 229],
            contours: (1..=4)
                .map(|z| RoiContour {
                    points: vec![
                        1.0, 1.0, z as f32, 5.0, 1.0, z as f32, 5.0, 4.0, z as f32, 1.0, 4.0, z as f32,
                    ],
                })
                .collect(),
        },
        DicomRoi {
            name: "SFRT_body".into(),
            number: 11,
            color: [217, 89, 38],
            contours: vec![RoiContour {
                points: vec![
                    2.0, 2.0, 2.0, 6.0, 2.0, 2.0, 6.0, 6.0, 2.0, 2.0, 6.0, 2.0,
                ],
            }],
        },
    ];
    let path = dir.join("struct.dcm");
    sfrt_core::write_rtstruct(&data, &rois, &path).unwrap();

    let reloaded = StudySession::load(dir.to_str().unwrap()).unwrap().snapshot();
    let by_name = |name: &str| reloaded.rois.iter().find(|r| r.name == name);
    let main = by_name("SFRT_main").expect("SFRT_main 缺失");
    assert_eq!(main.number, 10);
    assert_eq!(main.contours.len(), 4);
    // 每层 4 点，坐标精确往返
    let c0 = &main.contours[0].points;
    assert_eq!(c0, &vec![1.0, 1.0, 1.0, 5.0, 1.0, 1.0, 5.0, 4.0, 1.0, 1.0, 4.0, 1.0][..]);
    let body = by_name("SFRT_body").expect("SFRT_body 缺失");
    assert_eq!(body.contours.len(), 1);
    assert_eq!(body.contours[0].points.len(), 12);

    let _ = std::fs::remove_dir_all(&dir);
}
