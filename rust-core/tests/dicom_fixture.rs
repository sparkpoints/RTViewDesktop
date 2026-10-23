//! 真实 DICOM 文件解析回归；所有内容由测试生成，不依赖患者文件或外部样本。
use dicom::{core::{header::Header, DataElement, Length, PrimitiveValue, Tag, VR, value::{DataSetSequence, Value}}, dictionary_std::tags, object::{FileMetaTableBuilder, InMemDicomObject}};
use rtview_core::{compute_dvh, CoreError, CtSeriesIndex, DicomParser, RtSelection, StudySession};
use dicom::pixeldata::PixelDecoder;
use std::{path::{Path, PathBuf}, sync::{Arc, atomic::AtomicBool}, time::{SystemTime, UNIX_EPOCH}};

type Element = DataElement<InMemDicomObject>;
const CT: &str = "1.2.840.10008.5.1.4.1.1.2";
const MR: &str = "1.2.840.10008.5.1.4.1.1.4";
const STRUCT: &str = "1.2.840.10008.5.1.4.1.1.481.3";
const PLAN: &str = "1.2.840.10008.5.1.4.1.1.481.5";
const DOSE: &str = "1.2.840.10008.5.1.4.1.1.481.2";

fn uid(suffix: &str) -> String { format!("1.2.826.0.1.3680043.10.543.{suffix}") }
fn text(tag: Tag, vr: VR, value: impl Into<String>) -> Element {
    DataElement::new(tag, vr, PrimitiveValue::from(value.into()))
}
fn number(tag: Tag, value: u16) -> Element { DataElement::new(tag, VR::US, PrimitiveValue::from(value)) }
fn sequence(tag: Tag, items: Vec<Vec<Element>>) -> Element {
    DataElement::new(tag, VR::SQ, Value::Sequence(DataSetSequence::new(items.into_iter().map(InMemDicomObject::from_element_iter).collect::<Vec<_>>(), Length::UNDEFINED)))
}
fn base(modality: &str, class: &str, instance: &str) -> Vec<Element> {
    base_in_series(modality, class, instance, &uid("2"))
}
fn base_in_series(modality: &str, class: &str, instance: &str, series: &str) -> Vec<Element> {
    vec![text(tags::SOP_CLASS_UID, VR::UI, class), text(tags::SOP_INSTANCE_UID, VR::UI, instance),
        text(tags::MODALITY, VR::CS, modality), text(tags::PATIENT_NAME, VR::PN, "Synthetic^Fixture"),
        text(tags::PATIENT_ID, VR::LO, "NOT-A-PATIENT"), text(tags::STUDY_INSTANCE_UID, VR::UI, uid("1")),
        text(tags::SERIES_INSTANCE_UID, VR::UI, series)]
}
fn pixels(values: Vec<u16>) -> Vec<Element> {
    vec![number(tags::ROWS, 4), number(tags::COLUMNS, 4), number(tags::SAMPLES_PER_PIXEL, 1),
        text(tags::PHOTOMETRIC_INTERPRETATION, VR::CS, "MONOCHROME2"), number(tags::BITS_ALLOCATED, 16),
        number(tags::BITS_STORED, 16), number(tags::HIGH_BIT, 15), number(tags::PIXEL_REPRESENTATION, 0),
        text(tags::PIXEL_SPACING, VR::DS, "1\\1"), text(tags::IMAGE_ORIENTATION_PATIENT, VR::DS, "1\\0\\0\\0\\1\\0"),
        DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::U16(values.into()))]
}
fn write(directory: &Path, name: &str, elements: Vec<Element>) {
    InMemDicomObject::from_element_iter(elements).with_meta(FileMetaTableBuilder::new().transfer_syntax("1.2.840.10008.1.2.1")).unwrap().write_to_file(directory.join(name)).unwrap();
}
#[derive(Clone)]
struct DoseGeometry {
    position: Option<String>,
    spacing: Option<String>,
    orientation: Option<String>,
    frame_offsets: Option<String>,
    frames: u32,
    rows: u16,
    cols: u16,
    frame_uid: Option<String>,
}
impl Default for DoseGeometry {
    fn default() -> Self {
        Self {
            position: Some("0\\0\\0".into()),
            spacing: Some("1\\1".into()),
            orientation: Some("1\\0\\0\\0\\1\\0".into()),
            frame_offsets: Some("0\\1\\2".into()),
            frames: 3,
            rows: 4,
            cols: 4,
            frame_uid: Some(uid("90")),
        }
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn empty() -> Self {
        static NEXT_FIXTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let sequence = NEXT_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "rtview-synthetic-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).unwrap();
        Self(directory)
    }
    fn new() -> Self {
        Self::new_with_dose_units(Some("GY"), Some("GY"))
    }
    fn new_with_dose_units(first_units: Option<&str>, second_units: Option<&str>) -> Self {
        Self::new_with_dose_geometry(first_units, second_units, DoseGeometry::default())
    }
    fn new_with_dose_geometry(
        first_units: Option<&str>,
        second_units: Option<&str>,
        geometry: DoseGeometry,
    ) -> Self {
        let fixture = Self::empty();
        let directory = &fixture.0;
        for z in 0..3 {
            let mut obj = base("CT", CT, &uid(&format!("10.{z}")));
            obj.push(text(tags::FRAME_OF_REFERENCE_UID, VR::UI, uid("90")));
            obj.extend(pixels((0..16).map(|i| 100 * z + 10 * (i / 4) + i % 4).collect()));
            obj.push(text(tags::IMAGE_POSITION_PATIENT, VR::DS, format!("0\\0\\{z}")));
            obj.push(text(tags::RESCALE_SLOPE, VR::DS, "1")); obj.push(text(tags::RESCALE_INTERCEPT, VR::DS, "0"));
            write(&directory, &format!("ct-{z}.dcm"), obj);
        }
        for (index, name) in [(1, "A"), (2, "B")] {
            let structure = uid(&format!("20.{index}")); let plan = uid(&format!("30.{index}")); let dose = uid(&format!("40.{index}"));
            let mut obj = base("RTSTRUCT", STRUCT, &structure);
            obj.push(text(tags::STRUCTURE_SET_LABEL, VR::SH, format!("Structure {name}")));
            obj.push(sequence(Tag(0x3006, 0x0010), vec![vec![
                text(tags::FRAME_OF_REFERENCE_UID, VR::UI, uid("90")),
                sequence(tags::RT_REFERENCED_STUDY_SEQUENCE, vec![vec![
                    sequence(tags::RT_REFERENCED_SERIES_SEQUENCE, vec![vec![
                        text(tags::SERIES_INSTANCE_UID, VR::UI, uid("2")),
                        sequence(tags::CONTOUR_IMAGE_SEQUENCE, (0..3).map(|z| vec![
                            text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, CT),
                            text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, uid(&format!("10.{z}"))),
                        ]).collect()),
                    ]]),
                ]]),
            ]]));
            obj.push(sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, vec![vec![text(tags::ROI_NUMBER, VR::IS, "1"), text(tags::ROI_NAME, VR::LO, format!("Synthetic ROI {name}")), text(tags::REFERENCED_FRAME_OF_REFERENCE_UID, VR::UI, uid("90"))]]));
            obj.push(sequence(tags::ROI_CONTOUR_SEQUENCE, vec![vec![text(tags::REFERENCED_ROI_NUMBER, VR::IS, "1"), text(tags::ROI_DISPLAY_COLOR, VR::IS, "57\\135\\229"),
                sequence(tags::CONTOUR_SEQUENCE, vec![vec![text(tags::CONTOUR_GEOMETRIC_TYPE, VR::CS, "CLOSED_PLANAR"), text(tags::NUMBER_OF_CONTOUR_POINTS, VR::IS, "4"), text(tags::CONTOUR_DATA, VR::DS, "1\\1\\1\\3\\1\\1\\3\\3\\1\\1\\3\\1"),
                    sequence(tags::CONTOUR_IMAGE_SEQUENCE, vec![vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, CT), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, uid("10.1"))]])]])]]));
            write(&directory, &format!("struct-{name}.dcm"), obj);
            let mut obj = base("RTPLAN", PLAN, &plan);
            obj.push(text(tags::RT_PLAN_LABEL, VR::SH, format!("Plan {name}")));
            obj.push(sequence(tags::REFERENCED_STRUCTURE_SET_SEQUENCE, vec![vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, STRUCT), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, &structure)]]));
            obj.push(sequence(tags::FRACTION_GROUP_SEQUENCE, vec![vec![text(tags::FRACTION_GROUP_NUMBER, VR::IS, "1"), text(tags::NUMBER_OF_FRACTIONS_PLANNED, VR::IS, "5")], vec![text(tags::FRACTION_GROUP_NUMBER, VR::IS, "2"), text(tags::NUMBER_OF_FRACTIONS_PLANNED, VR::IS, "7")]]));
            obj.push(sequence(tags::BEAM_SEQUENCE, vec![vec![
                text(tags::TREATMENT_MACHINE_NAME, VR::SH, "Synthetic"),
                text(tags::BEAM_NUMBER, VR::IS, "1"),
                text(tags::BEAM_NAME, VR::LO, format!("Beam {name}")),
                text(tags::BEAM_TYPE, VR::CS, "DYNAMIC"),
                text(tags::RADIATION_TYPE, VR::CS, "PHOTON"),
                sequence(tags::CONTROL_POINT_SEQUENCE, vec![vec![
                    text(tags::NOMINAL_BEAM_ENERGY, VR::DS, "6"),
                    text(tags::GANTRY_ANGLE, VR::DS, "90"),
                ], vec![text(tags::GANTRY_ANGLE, VR::DS, "180")]]),
            ], vec![text(tags::BEAM_NUMBER, VR::IS, "2")]]));
            write(&directory, &format!("plan-{name}.dcm"), obj);
            let mut obj = base("RTDOSE", DOSE, &dose);
            obj.extend(
                pixels(vec![100 * index; geometry.rows as usize * geometry.cols as usize * geometry.frames as usize])
                    .into_iter()
                    .filter(|element| {
                        ![
                            tags::ROWS,
                            tags::COLUMNS,
                            tags::PIXEL_SPACING,
                            tags::IMAGE_ORIENTATION_PATIENT,
                        ]
                        .contains(&element.tag())
                    }),
            );
            obj.push(number(tags::ROWS, geometry.rows));
            obj.push(number(tags::COLUMNS, geometry.cols));
            if let Some(frame_uid) = &geometry.frame_uid {
                obj.push(text(tags::FRAME_OF_REFERENCE_UID, VR::UI, frame_uid));
            }
            if let Some(position) = &geometry.position {
                obj.push(text(tags::IMAGE_POSITION_PATIENT, VR::DS, position));
            }
            if let Some(spacing) = &geometry.spacing {
                obj.push(text(tags::PIXEL_SPACING, VR::DS, spacing));
            }
            if let Some(orientation) = &geometry.orientation {
                obj.push(text(tags::IMAGE_ORIENTATION_PATIENT, VR::DS, orientation));
            }
            obj.push(text(tags::NUMBER_OF_FRAMES, VR::IS, geometry.frames.to_string()));
            if let Some(frame_offsets) = &geometry.frame_offsets {
                obj.push(text(tags::GRID_FRAME_OFFSET_VECTOR, VR::DS, frame_offsets));
            }
            obj.push(text(tags::DOSE_GRID_SCALING, VR::DS, "0.1"));
            if let Some(units) = if index == 1 { first_units } else { second_units } {
                obj.push(text(tags::DOSE_UNITS, VR::CS, units));
            }
            obj.push(text(tags::DOSE_TYPE, VR::CS, "PHYSICAL")); obj.push(text(tags::DOSE_SUMMATION_TYPE, VR::CS, "PLAN"));
            obj.push(sequence(tags::REFERENCED_RT_PLAN_SEQUENCE, vec![vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, PLAN), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, &plan),
                sequence(tags::REFERENCED_FRACTION_GROUP_SEQUENCE, vec![vec![text(tags::REFERENCED_FRACTION_GROUP_NUMBER, VR::IS, "2")]])]]));
            write(&directory, &format!("dose-{name}.dcm"), obj);
        }
        fixture
    }
    fn folder(&self) -> &str { self.0.to_str().unwrap() }
    fn modify(&self, name: &str, remove: &[Tag], replace: Vec<Element>) {
        let path = self.0.join(name);
        let mut obj = dicom::object::open_file(&path).unwrap();
        for tag in remove { obj.remove_element(*tag); }
        for element in replace { obj.put(element); }
        obj.write_to_file(path).unwrap();
    }
    fn write_struct_frame_refs(&self, uid_value: &str, refs: &[&str]) {
        let nested = refs
            .iter()
            .map(|frame_uid| vec![text(tags::FRAME_OF_REFERENCE_UID, VR::UI, *frame_uid)])
            .collect();
        let mut obj = base("RTSTRUCT", STRUCT, uid_value);
        obj.push(sequence(Tag(0x3006, 0x0010), nested));
        obj.push(sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, vec![vec![
            text(tags::ROI_NUMBER, VR::IS, "1"),
            text(tags::ROI_NAME, VR::LO, "Synthetic ROI"),
            text(tags::REFERENCED_FRAME_OF_REFERENCE_UID, VR::UI, uid("90")),
        ]]));
        obj.push(sequence(tags::ROI_CONTOUR_SEQUENCE, vec![]));
        write(&self.0, &format!("struct-{}.dcm", uid_value.rsplit('.').next().unwrap()), obj);
    }
    fn write_struct_image_refs(
        &self,
        uid_value: &str,
        series_uid: &str,
        series_sops: &[&str],
        contour_sops: &[&str],
    ) {
        let image_refs = |sops: &[&str]| {
            sops.iter()
                .map(|sop_uid| vec![
                    text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, CT),
                    text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, *sop_uid),
                ])
                .collect()
        };
        let mut obj = base("RTSTRUCT", STRUCT, uid_value);
        obj.push(sequence(Tag(0x3006, 0x0010), vec![vec![
            text(tags::FRAME_OF_REFERENCE_UID, VR::UI, uid("90")),
            sequence(tags::RT_REFERENCED_STUDY_SEQUENCE, vec![vec![
                sequence(tags::RT_REFERENCED_SERIES_SEQUENCE, vec![vec![
                    text(tags::SERIES_INSTANCE_UID, VR::UI, series_uid),
                    sequence(tags::CONTOUR_IMAGE_SEQUENCE, image_refs(series_sops)),
                ]]),
            ]]),
        ]]));
        obj.push(sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, vec![vec![
            text(tags::ROI_NUMBER, VR::IS, "1"),
            text(tags::ROI_NAME, VR::LO, "Synthetic ROI"),
            text(tags::REFERENCED_FRAME_OF_REFERENCE_UID, VR::UI, uid("90")),
        ]]));
        obj.push(sequence(tags::ROI_CONTOUR_SEQUENCE, vec![vec![
            text(tags::REFERENCED_ROI_NUMBER, VR::IS, "1"),
            sequence(tags::CONTOUR_SEQUENCE, vec![vec![
                text(tags::CONTOUR_DATA, VR::DS, "1\\1\\1\\3\\1\\1\\3\\3\\1"),
                sequence(tags::CONTOUR_IMAGE_SEQUENCE, image_refs(contour_sops)),
            ]]),
        ]]));
        write(&self.0, &format!("struct-{}.dcm", uid_value.rsplit('.').next().unwrap()), obj);
    }
    fn write_ct(&self, name: &str, instance: &str, series: Option<&str>, modality: &str, z: u16) {
        self.write_ct_geometry(
            name,
            instance,
            series,
            modality,
            z,
            4,
            4,
            "1\\1",
            "1\\0\\0\\0\\1\\0",
            &format!("0\\0\\{z}"),
            true,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn write_ct_geometry(
        &self,
        name: &str,
        instance: &str,
        series: Option<&str>,
        modality: &str,
        z: u16,
        rows: u16,
        cols: u16,
        spacing: &str,
        orientation: &str,
        position: &str,
        include_geometry: bool,
    ) {
        self.write_ct_geometry_with_frame_uid(
            name, instance, series, modality, z, rows, cols, spacing, orientation, position,
            include_geometry, &uid("90"),
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn write_ct_geometry_with_frame_uid(
        &self,
        name: &str,
        instance: &str,
        series: Option<&str>,
        modality: &str,
        z: u16,
        rows: u16,
        cols: u16,
        spacing: &str,
        orientation: &str,
        position: &str,
        include_geometry: bool,
        frame_uid: &str,
    ) {
        let class = if modality == "MR" { MR } else { CT };
        let mut obj = match series {
            Some(series) => base_in_series(modality, class, instance, series),
            None => base(modality, class, instance)
                .into_iter()
                .filter(|element| element.tag() != tags::SERIES_INSTANCE_UID)
                .collect(),
        };
        obj.extend(
            pixels((0..16).map(|i| 100 * z + 10 * (i / 4) + i % 4).collect())
                .into_iter()
                .filter(|element| {
                    ![
                        tags::ROWS,
                        tags::COLUMNS,
                        tags::PIXEL_SPACING,
                        tags::IMAGE_ORIENTATION_PATIENT,
                    ]
                    .contains(&element.tag())
                }),
        );
        obj.push(text(tags::FRAME_OF_REFERENCE_UID, VR::UI, frame_uid));
        obj.push(number(tags::ROWS, rows));
        obj.push(number(tags::COLUMNS, cols));
        if include_geometry {
            obj.push(text(tags::PIXEL_SPACING, VR::DS, spacing));
            obj.push(text(tags::IMAGE_ORIENTATION_PATIENT, VR::DS, orientation));
            obj.push(text(tags::IMAGE_POSITION_PATIENT, VR::DS, position));
        }
        obj.push(text(tags::RESCALE_SLOPE, VR::DS, "1"));
        obj.push(text(tags::RESCALE_INTERCEPT, VR::DS, "0"));
        write(&self.0, name, obj);
    }
}
impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

#[test]
fn generated_dicom_switches_rt_and_reuses_revision_matched_snapshots() {
    let fixture = Fixture::new();
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let initial = session.snapshot();
    let initial_counts = session.store().cache_stats().loads;
    assert_eq!(initial_counts, rtview_core::LoadCounts {
        ct_decodes: 3, structure_parses: 1, plan_parses: 1, dose_decodes: 1,
    });
    assert_eq!(initial.pixel_data[[2, 1, 3]], 213);
    assert_eq!(initial.beams().len(), 2);
    let beam = &initial.beams()[0];
    assert_eq!((&*beam.number, &*beam.beam_type, &*beam.radiation_type), ("1", "DYNAMIC", "PHOTON"));
    assert_eq!((&*beam.machine, &*beam.energy, &*beam.gantry_angle, beam.control_points), ("Synthetic", "6", "90", 2));
    assert!(initial.beams()[1].energy.is_empty());
    assert_eq!(initial.beams()[1].control_points, 0);
    let mut fork = session.clone();
    let other = if initial.dose_uid == uid("40.1") { "2" } else { "1" };
    let other_structure = uid(&format!("20.{other}"));
    let structure_only = RtSelection {
        struct_uid: Some(other_structure.clone()),
        plan_uid: Some(initial.plan_uid.clone()),
        dose_uid: Some(initial.dose_uid.clone()),
    };
    let mixed = session.select_rt(&structure_only).unwrap();
    let mixed_counts = session.store().cache_stats().loads;
    assert_eq!(mixed_counts.ct_decodes, 3);
    assert_eq!(mixed_counts.dose_decodes, 1);
    assert_eq!(mixed_counts.plan_parses, 1);
    assert_eq!(mixed_counts.structure_parses, 2);
    assert_eq!(initial.beams()[0].name, mixed.beams()[0].name);
    assert!(Arc::ptr_eq(initial.dose_grid.as_ref().unwrap(), mixed.dose_grid.as_ref().unwrap()));
    assert!(!Arc::ptr_eq(&initial.rois, &mixed.rois));
    assert_ne!(initial.content_revision, mixed.content_revision);
    assert_eq!(initial.ct_content_revision, mixed.ct_content_revision);
    let plan_and_dose = RtSelection { dose_uid: Some(uid(&format!("40.{other}"))), ..Default::default() };
    let second = session.select_rt(&plan_and_dose).unwrap();
    assert_ne!(initial.beams()[0].name, second.beams()[0].name);
    assert!(Arc::ptr_eq(&mixed.rois, &second.rois));
    let counts = session.store().cache_stats().loads;
    assert_eq!(counts, rtview_core::LoadCounts {
        ct_decodes: 3, structure_parses: 2, plan_parses: 2, dose_decodes: 2,
    });
    let original = RtSelection {
        struct_uid: Some(initial.struct_uid.clone()),
        plan_uid: Some(initial.plan_uid.clone()),
        dose_uid: Some(initial.dose_uid.clone()),
    };
    let restored = session.select_rt(&original).unwrap();
    assert!(Arc::ptr_eq(&initial, &restored));
    assert_eq!(initial.content_revision, restored.content_revision);
    let second_again = fork.select_rt(&plan_and_dose).unwrap();
    assert!(Arc::ptr_eq(&second, &second_again));
    assert_eq!(session.store().cache_stats().loads, counts);
    assert!(session.store().cache_stats().hits >= 2);
    assert!(Arc::ptr_eq(&initial.pixel_data, &second.pixel_data));
    let mut curves = Vec::new();
    compute_dvh(&second, &[second.roi_id(&second.rois[0])], 1., &AtomicBool::new(false), |curve| curves.push(curve)).unwrap();
    assert_eq!(curves.len(), 1);
    assert!((curves[0].points.iter().map(|p| p.volume).fold(0_f32, f32::max) - 0.004).abs() < 1e-6);
}

#[test]
fn changed_sources_reject_warm_cache_without_committing_or_changing_revision() {
    for kind in ["dose", "struct", "plan", "ct"] {
        let fixture = Fixture::new();
        let mut session = StudySession::load(fixture.folder()).unwrap();
        let before = session.snapshot();
        let selection = RtSelection {
            struct_uid: Some(before.struct_uid.clone()),
            plan_uid: Some(before.plan_uid.clone()),
            dose_uid: Some(before.dose_uid.clone()),
        };
        session.select_rt(&selection).unwrap();
        let revision = session.snapshot_revision();
        let stats = session.store().cache_stats();
        let index = before.dose_uid.rsplit('.').next().unwrap();
        let letter = if index == "1" { "A" } else { "B" };
        let (file, tag, value) = match kind {
            "dose" => (format!("dose-{letter}.dcm"), tags::DOSE_GRID_SCALING, text(tags::DOSE_GRID_SCALING, VR::DS, "0.2")),
            "struct" => (format!("struct-{letter}.dcm"), tags::STRUCTURE_SET_LABEL, text(tags::STRUCTURE_SET_LABEL, VR::SH, "Changed")),
            "plan" => (format!("plan-{letter}.dcm"), tags::RT_PLAN_LABEL, text(tags::RT_PLAN_LABEL, VR::SH, "Changed")),
            _ => ("ct-0.dcm".into(), tags::RESCALE_INTERCEPT, text(tags::RESCALE_INTERCEPT, VR::DS, "-10")),
        };
        fixture.modify(&file, &[tag], vec![value]);
        assert!(matches!(session.select_rt(&selection), Err(CoreError::Load(_))), "{kind}");
        assert!(Arc::ptr_eq(&before, &session.snapshot()));
        assert_eq!(session.snapshot_revision(), revision);
        assert_eq!(session.store().cache_stats(), stats);
        let reloaded = StudySession::load(fixture.folder()).unwrap().snapshot();
        assert_ne!(before.content_revision, reloaded.content_revision, "{kind}");
    }
}

#[test]
fn store_budget_cancel_and_failed_selection_keep_existing_snapshots_valid() {
    let fixture = Fixture::new();
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let before = session.snapshot();
    let stats = session.store().cache_stats();
    assert!(stats.entries > 0 && stats.retained_bytes <= stats.budget_bytes);
    assert!(matches!(session.select_rt_with_cancel(&RtSelection::default(), &AtomicBool::new(true)), Err(CoreError::Cancelled)));
    assert!(matches!(session.select_rt(&RtSelection { dose_uid: Some("missing".into()), ..Default::default() }), Err(CoreError::Load(_))));
    assert_eq!(session.snapshot_revision(), 0);
    assert_eq!(session.store().cache_stats(), stats);
    session.store().set_cache_budget(0);
    assert_eq!(session.store().cache_stats().entries, 0);
    assert_eq!(session.store().cache_stats().retained_bytes, 0);
    let other = if before.dose_uid == uid("40.1") { "2" } else { "1" };
    session.select_rt(&RtSelection { dose_uid: Some(uid(&format!("40.{other}"))), ..Default::default() }).unwrap();
    assert_eq!(session.store().cache_stats().entries, 0);
    assert_eq!(before.pixel_data[[2, 1, 3]], 213);
    assert!(before.dose_grid.is_some());
    assert_eq!(session.store().cache_stats().loads.ct_decodes, 3);
    let restored = session.select_rt(&RtSelection {
        struct_uid: Some(before.struct_uid.clone()), plan_uid: Some(before.plan_uid.clone()),
        dose_uid: Some(before.dose_uid.clone()),
    }).unwrap();
    assert_eq!(restored.ct_content_revision, before.ct_content_revision);
    assert_eq!(restored.content_revision, before.content_revision);
}

#[test]
fn same_uids_with_different_ct_content_have_distinct_snapshot_revisions() {
    let fixture = Fixture::new();
    let mut first = StudySession::load(fixture.folder()).unwrap();
    let selection = RtSelection { dose_uid: Some(uid("40.1")), ..Default::default() };
    let a = first.select_rt(&selection).unwrap();
    fixture.modify("ct-0.dcm", &[tags::RESCALE_INTERCEPT], vec![
        text(tags::RESCALE_INTERCEPT, VR::DS, "-10"),
    ]);
    let mut second = StudySession::load(fixture.folder()).unwrap();
    let b = second.select_rt(&selection).unwrap();
    assert_eq!(a.series_instance_uid, b.series_instance_uid);
    assert_eq!(a.rt_content_revisions, b.rt_content_revisions);
    assert_ne!(a.ct_content_revision, b.ct_content_revision);
    assert_ne!(a.content_revision, b.content_revision);
}

#[test]
fn single_image_series_loads_and_mixed_series_are_rejected() {
    let fixture = Fixture::empty();
    for z in 0..3 {
        fixture.write_ct(&format!("MR-{z}.dcm"), &uid(&format!("50.{z}")), Some(&uid("51")), "MR", z);
    }
    let data = StudySession::load(fixture.folder()).unwrap().snapshot();
    assert_eq!((data.width, data.height, data.slice_count), (4, 4, 3));
    assert_eq!(data.pixel_data[[2, 1, 3]], 213);
    assert_eq!(data.pixel_spacing.2, 1.0);

    let fixture = Fixture::empty();
    fixture.write_ct("ct-a.dcm", &uid("60.1"), Some(&uid("61.1")), "CT", 0);
    fixture.write_ct("ct-b.dcm", &uid("60.2"), Some(&uid("61.2")), "CT", 1);
    assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))));

    let fixture = Fixture::empty();
    fixture.write_ct("ct.dcm", &uid("62.1"), Some(&uid("62.2")), "CT", 0);
    fixture.write_ct("mr.dcm", &uid("62.3"), Some(&uid("62.2")), "MR", 1);
    assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))));
}

#[test]
fn regular_non_unit_axial_spacing_is_preserved() {
    let fixture = Fixture::empty();
    for z in [0, 2, 4] {
        fixture.write_ct_geometry(
            &format!("slice-{}.dcm", 4 - z),
            &uid(&format!("79.{z}")),
            Some(&uid("79")),
            "CT",
            z,
            4,
            4,
            "1\\1",
            "1\\0\\0\\0\\1\\0",
            &format!("0\\0\\{}", z * 2),
            true,
        );
    }
    let data = StudySession::load(fixture.folder()).unwrap().snapshot();
    assert_eq!(data.pixel_spacing.2, 4.0);
    assert_eq!(
        (data.pixel_data[[0, 0, 0]], data.pixel_data[[1, 0, 0]], data.pixel_data[[2, 0, 0]]),
        (0, 200, 400)
    );
}

#[test]
fn inconsistent_image_geometry_is_rejected_before_pixel_load() {
    let cases = [
        ("rows", 5, "1\\1", "1\\0\\0\\0\\1\\0", "0\\0\\1"),
        ("spacing", 4, "2\\1", "1\\0\\0\\0\\1\\0", "0\\0\\1"),
        ("orientation", 4, "1\\1", "0\\1\\0\\-1\\0\\0", "0\\0\\1"),
    ];
    for (case, rows, spacing, orientation, position) in cases {
        let fixture = Fixture::empty();
        fixture.write_ct_geometry(
            "ct-0.dcm", &uid(&format!("80.{case}.0")), Some(&uid("80")), "CT", 0,
            4, 4, "1\\1", "1\\0\\0\\0\\1\\0", "0\\0\\0", true,
        );
        fixture.write_ct_geometry(
            "ct-1.dcm", &uid(&format!("80.{case}.1")), Some(&uid("80")), "CT", 1,
            rows, 4, spacing, orientation, position, true,
        );
        assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))), "{case}");
    }

    let fixture = Fixture::empty();
    fixture.write_ct_geometry(
        "ct.dcm", &uid("81.1"), Some(&uid("81")), "CT", 0,
        4, 4, "1\\1", "1\\0\\0\\0\\1\\0", "0\\0\\0", false,
    );
    assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))));
}

#[test]
fn irregular_or_oblique_image_positions_are_rejected() {
    for positions in [
        ["0\\0\\0", "0\\0\\1", "0\\0\\3"],
        ["0\\0\\0", "0\\0\\1", "0\\0\\1"],
        ["0\\0\\0", "0.2\\0\\1", "0\\0\\2"],
    ] {
        let fixture = Fixture::empty();
        for (z, position) in positions.iter().enumerate() {
            fixture.write_ct_geometry(
                &format!("ct-{z}.dcm"), &uid(&format!("82.{z}")), Some(&uid("82")), "CT", z as u16,
                4, 4, "1\\1", "1\\0\\0\\0\\1\\0", position, true,
            );
        }
        assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))));
    }

    let fixture = Fixture::empty();
    for z in 0..2 {
        fixture.write_ct_geometry(
            &format!("ct-{z}.dcm"), &uid(&format!("83.{z}")), Some(&uid("83")), "CT", z as u16,
            4, 4, "1\\1", "0.999\\0.045\\0\\-0.045\\0.999\\0", &format!("0\\0\\{z}"), true,
        );
    }
    assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))));
}

#[test]
fn standard_rtstruct_frame_uid_tags_load_and_switch_with_cached_ct() {
    let fixture = Fixture::new();
    // 独立使用标准数值标签，防止实现和共用 fixture 再次混淆两个层级。
    fixture.modify("struct-B.dcm", &[], vec![
        sequence(Tag(0x3006, 0x0010), vec![vec![text(Tag(0x0020, 0x0052), VR::UI, uid("90"))]]),
        sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, vec![vec![
            text(tags::ROI_NUMBER, VR::IS, "1"), text(tags::ROI_NAME, VR::LO, "Synthetic ROI B"),
            text(Tag(0x3006, 0x0024), VR::UI, uid("90")),
        ]]),
    ]);
    let selection = RtSelection { dose_uid: Some(uid("40.2")), ..Default::default() };
    let direct = DicomParser::new().load_folder_with_selection(fixture.folder(), &selection).unwrap();
    assert_eq!(direct.struct_uid, uid("20.2"));
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let before = session.select_rt(&RtSelection { dose_uid: Some(uid("40.1")), ..Default::default() }).unwrap();
    let switched = session.select_rt(&selection).unwrap();
    assert_eq!(switched.struct_uid, direct.struct_uid);
    assert_ne!(before.struct_uid, switched.struct_uid);
    assert!(Arc::ptr_eq(&before.pixel_data, &switched.pixel_data));
}

#[test]
fn rtstruct_frame_uid_tags_are_not_interchangeable_or_inferred() {
    for (case, frame_elements, roi_elements, expected) in [
        ("frame-wrong-tag", vec![text(Tag(0x3006, 0x0024), VR::UI, uid("90"))],
            vec![text(Tag(0x3006, 0x0024), VR::UI, uid("90"))],
            "所选 RTSTRUCT 的 FrameOfReference UID 缺失或无效。"),
        ("frame-empty", vec![text(Tag(0x0020, 0x0052), VR::UI, "")],
            vec![text(Tag(0x3006, 0x0024), VR::UI, uid("90"))],
            "所选 RTSTRUCT 的 FrameOfReference UID 缺失或无效。"),
        ("roi-missing", vec![text(Tag(0x0020, 0x0052), VR::UI, uid("90"))], vec![],
            "所选 RTSTRUCT 的 ROI ReferencedFrameOfReferenceUID 缺失或无效。"),
        ("roi-wrong-tag", vec![text(Tag(0x0020, 0x0052), VR::UI, uid("90"))],
            vec![text(Tag(0x0020, 0x0052), VR::UI, uid("90"))],
            "所选 RTSTRUCT 的 ROI ReferencedFrameOfReferenceUID 缺失或无效。"),
        ("roi-empty", vec![text(Tag(0x0020, 0x0052), VR::UI, uid("90"))],
            vec![text(Tag(0x3006, 0x0024), VR::UI, "")],
            "所选 RTSTRUCT 的 ROI ReferencedFrameOfReferenceUID 缺失或无效。"),
        ("roi-mismatch", vec![text(Tag(0x0020, 0x0052), VR::UI, uid("90"))],
            vec![text(Tag(0x3006, 0x0024), VR::UI, uid("999"))],
            "所选 RTSTRUCT 的 ROI FrameOfReference 与影像序列不一致。"),
    ] {
        let fixture = Fixture::new();
        let mut roi = vec![text(tags::ROI_NUMBER, VR::IS, "1"), text(tags::ROI_NAME, VR::LO, "Synthetic ROI B")];
        roi.extend(roi_elements);
        fixture.modify("struct-B.dcm", &[], vec![
            // 顶层 UID 和另一层的正确值不能补救必需位置的缺失/错误。
            text(tags::FRAME_OF_REFERENCE_UID, VR::UI, uid("90")),
            sequence(tags::REFERENCED_FRAME_OF_REFERENCE_SEQUENCE, vec![frame_elements]),
            sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, vec![roi]),
        ]);
        let result = DicomParser::new().load_folder_with_selection(fixture.folder(),
            &RtSelection { dose_uid: Some(uid("40.2")), ..Default::default() });
        assert!(matches!(result, Err(CoreError::Load(ref message)) if message == expected), "{case}");
    }
}

#[test]
fn ct_and_selected_rtstruct_frame_of_reference_must_match() {
    let fixture = Fixture::empty();
    for z in 0..2 {
        fixture.write_ct_geometry_with_frame_uid(
            &format!("ct-{z}.dcm"), &uid(&format!("91.{z}")), Some(&uid("91")), "CT", z,
            4, 4, "1\\1", "1\\0\\0\\0\\1\\0", &format!("0\\0\\{z}"), true, &uid("90"),
        );
    }
    fixture.write_struct_frame_refs(&uid("92.1"), &[&uid("90")]);
    fixture.write_struct_frame_refs(&uid("92.2"), &[&uid("90")]);
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let before = session.snapshot();
    fixture.write_struct_frame_refs(&uid("92.2"), &[&uid("99")]);
    let selection = RtSelection { struct_uid: Some(uid("92.2")), ..Default::default() };
    // 新扫描显式选择，确保到达 Frame 校验而非先被来源变更校验拦截。
    assert!(matches!(DicomParser::new().load_folder_with_selection(fixture.folder(), &selection),
        Err(CoreError::Load(message)) if message == "所选 RTSTRUCT 与影像序列的 FrameOfReference 不一致。"));
    assert!(matches!(session.select_rt(&selection), Err(CoreError::Load(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot()));

    for (suffix, refs) in [("missing", vec![]), ("multiple", vec![uid("90"), uid("99")])] {
        let bad = Fixture::empty();
        for z in 0..2 {
            bad.write_ct_geometry_with_frame_uid(
                &format!("ct-{z}.dcm"), &uid(&format!("93.{z}")), Some(&uid("93")), "CT", z,
                4, 4, "1\\1", "1\\0\\0\\0\\1\\0", &format!("0\\0\\{z}"), true, &uid("90"),
            );
        }
        let ref_strings: Vec<&str> = refs.iter().map(String::as_str).collect();
        bad.write_struct_frame_refs(&uid(&format!("94.{suffix}")), &ref_strings);
        assert!(matches!(StudySession::load(bad.folder()), Err(CoreError::Load(_))), "{suffix}");
    }

    let mixed = Fixture::empty();
    mixed.write_ct_geometry_with_frame_uid(
        "ct-0.dcm", &uid("95.0"), Some(&uid("95")), "CT", 0, 4, 4, "1\\1",
        "1\\0\\0\\0\\1\\0", "0\\0\\0", true, &uid("90"),
    );
    mixed.write_ct_geometry_with_frame_uid(
        "ct-1.dcm", &uid("95.1"), Some(&uid("95")), "CT", 1, 4, 4, "1\\1",
        "1\\0\\0\\0\\1\\0", "0\\0\\1", true, &uid("99"),
    );
    mixed.write_struct_frame_refs(&uid("96.1"), &[&uid("90")]);
    assert!(matches!(StudySession::load(mixed.folder()), Err(CoreError::Load(_))));
}

#[test]
fn selected_rtstruct_image_references_must_match_loaded_ct() {
    let ct_sops = [uid("10.0"), uid("10.1"), uid("10.2")];
    let sop_refs: Vec<&str> = ct_sops.iter().map(String::as_str).collect();

    let matching = Fixture::empty();
    for z in 0..3 {
        matching.write_ct(&format!("ct-{z}.dcm"), &ct_sops[z as usize], Some(&uid("2")), "CT", z);
    }
    matching.write_struct_image_refs(&uid("97.1"), &uid("2"), &sop_refs, &sop_refs[..1]);
    assert!(StudySession::load(matching.folder()).is_ok());

    for (case, series_uid, series_refs, contour_refs) in [
        ("series", uid("999"), ct_sops.to_vec(), Vec::<String>::new()),
        ("series-sop", uid("2"), vec![uid("998")], Vec::new()),
        ("contour-sop", uid("2"), ct_sops.to_vec(), vec![uid("997")]),
        ("empty-series-images", uid("2"), Vec::new(), ct_sops.to_vec()),
        ("empty-contour-images", uid("2"), ct_sops.to_vec(), Vec::new()),
    ] {
        let fixture = Fixture::empty();
        for z in 0..3 {
            fixture.write_ct(&format!("ct-{z}.dcm"), &ct_sops[z as usize], Some(&uid("2")), "CT", z);
        }
        let series_refs: Vec<&str> = series_refs.iter().map(String::as_str).collect();
        let contour_refs: Vec<&str> = contour_refs.iter().map(String::as_str).collect();
        fixture.write_struct_image_refs(&uid("98.1"), &series_uid, &series_refs, &contour_refs);
        assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))), "{case}");
    }

    let fixture = Fixture::empty();
    for z in 0..3 {
        fixture.write_ct(&format!("ct-{z}.dcm"), &ct_sops[z as usize], Some(&uid("2")), "CT", z);
    }
    fixture.write_struct_frame_refs(&uid("99.1"), &[&uid("90")]);
    fixture.write_struct_image_refs(&uid("99.2"), &uid("2"), &sop_refs, &[&uid("997")]);
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let before = session.snapshot();
    let selection = RtSelection { struct_uid: Some(uid("99.2")), ..Default::default() };
    assert!(matches!(session.select_rt(&selection), Err(CoreError::Load(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot()));
}

#[test]
fn missing_image_series_uid_is_rejected() {
    let fixture = Fixture::empty();
    fixture.write_ct("ct.dcm", &uid("70.1"), None, "CT", 0);
    assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))));
}

#[test]
fn rtdose_geometry_requires_supported_regular_axial_volume() {
    let supported = Fixture::new_with_dose_geometry(
        Some("GY"),
        Some("GY"),
        DoseGeometry {
            position: Some("4\\5\\6".into()),
            spacing: Some("2\\3".into()),
            orientation: Some("0\\1\\0\\-1\\0\\0".into()),
            frame_offsets: Some("0\\2\\4".into()),
            ..DoseGeometry::default()
        },
    );
    let data = DicomParser::new()
        .load_folder_with_selection(
            supported.folder(),
            &RtSelection { dose_uid: Some(uid("40.1")), ..Default::default() },
        )
        .unwrap();
    assert_eq!(data.dose_origin, (4.0, 5.0, 6.0));
    assert_eq!(data.dose_spacing, (3.0, 2.0, 2.0));
    assert_eq!(data.dose_row_dir, (0.0, 1.0, 0.0));

    let cases = [
        ("missing-position", DoseGeometry { position: None, ..DoseGeometry::default() }),
        ("short-position", DoseGeometry { position: Some("0\\0".into()), ..DoseGeometry::default() }),
        ("missing-spacing", DoseGeometry { spacing: None, ..DoseGeometry::default() }),
        ("short-spacing", DoseGeometry { spacing: Some("1".into()), ..DoseGeometry::default() }),
        ("zero-spacing", DoseGeometry { spacing: Some("0\\1".into()), ..DoseGeometry::default() }),
        ("nan-position", DoseGeometry { position: Some("0\\0\\NaN".into()), ..DoseGeometry::default() }),
        ("non-finite-spacing", DoseGeometry { spacing: Some("1\\Infinity".into()), ..DoseGeometry::default() }),
        ("zero-rows", DoseGeometry { rows: 0, ..DoseGeometry::default() }),
        ("zero-columns", DoseGeometry { cols: 0, ..DoseGeometry::default() }),
        ("missing-orientation", DoseGeometry { orientation: None, ..DoseGeometry::default() }),
        ("short-orientation", DoseGeometry { orientation: Some("1\\0\\0".into()), ..DoseGeometry::default() }),
        ("non-unit-orientation", DoseGeometry { orientation: Some("2\\0\\0\\0\\1\\0".into()), ..DoseGeometry::default() }),
        ("non-orthogonal-orientation", DoseGeometry { orientation: Some("1\\0\\0\\0.1\\0.99\\0".into()), ..DoseGeometry::default() }),
        ("oblique-orientation", DoseGeometry { orientation: Some("0.999\\0\\0.045\\0\\1\\0".into()), ..DoseGeometry::default() }),
        ("missing-offsets", DoseGeometry { frame_offsets: None, ..DoseGeometry::default() }),
        ("offset-count", DoseGeometry { frame_offsets: Some("0\\1".into()), ..DoseGeometry::default() }),
        ("nonzero-first-offset", DoseGeometry { frame_offsets: Some("2\\4\\6".into()), ..DoseGeometry::default() }),
        ("decreasing-offsets", DoseGeometry { frame_offsets: Some("0\\-1\\-2".into()), ..DoseGeometry::default() }),
        ("irregular-offsets", DoseGeometry { frame_offsets: Some("0\\1\\3".into()), ..DoseGeometry::default() }),
        ("single-frame", DoseGeometry { frames: 1, ..DoseGeometry::default() }),
        ("missing-frame-of-reference", DoseGeometry { frame_uid: None, ..DoseGeometry::default() }),
        ("mismatched-frame-of-reference", DoseGeometry { frame_uid: Some(uid("999")), ..DoseGeometry::default() }),
    ];
    for (case, geometry) in cases {
        let fixture = Fixture::new_with_dose_geometry(Some("GY"), Some("GY"), geometry);
        let result = DicomParser::new().load_folder_with_selection(
            fixture.folder(),
            &RtSelection { dose_uid: Some(uid("40.1")), ..Default::default() },
        );
        assert!(matches!(result, Err(CoreError::Load(_))), "{case}");
    }
}

#[test]
fn rtdose_requires_absolute_gy_units() {
    for (label, first_units) in [
        ("relative", Some("RELATIVE")),
        ("missing", None),
        ("empty", Some("")),
        ("unknown", Some("CGY")),
    ] {
        let fixture = Fixture::new_with_dose_units(Some("GY"), first_units);
        let selection = RtSelection { dose_uid: Some(uid("40.2")), ..Default::default() };
        let result = DicomParser::new().load_folder_with_selection(fixture.folder(), &selection);
        assert!(matches!(result, Err(CoreError::Load(_))), "{label}");
    }

    let fixture = Fixture::new_with_dose_units(Some("gy"), Some("GY"));
    let selection = RtSelection { dose_uid: Some(uid("40.1")), ..Default::default() };
    let data = DicomParser::new()
        .load_folder_with_selection(fixture.folder(), &selection)
        .unwrap();
    assert!((data.total_dose - 10.).abs() < 1e-6);
    assert!(data.dose_grid.as_ref().is_some_and(|dose| (dose[[0, 0, 0]] - 10.).abs() < 1e-6));

    let fixture = Fixture::new_with_dose_units(Some("RELATIVE"), Some("GY"));
    let no_dose = DicomParser::new()
        .load_folder_with_selection(
            fixture.folder(),
            &RtSelection { dose_uid: Some(String::new()), ..Default::default() },
        )
        .unwrap();
    assert!(no_dose.dose_grid.is_none());
}

#[test]
fn rtdose_scaling_and_pixel_payload_must_be_valid_and_complete() {
    let mut cases = vec![("missing-scaling", vec![tags::DOSE_GRID_SCALING], vec![])];
    for value in ["", "bad", "0", "-0.1", "NaN", "Infinity", "0.1\\0.2", "1e308"] {
        cases.push((value, vec![], vec![text(tags::DOSE_GRID_SCALING, VR::DS, value)]));
    }
    for (name, count) in [("short-pixels", 47), ("extra-pixels", 49), ("empty-pixels", 0)] {
        cases.push((name, vec![], vec![DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::U16(vec![100; count].into()))]));
    }
    cases.extend([
        ("missing-pixels", vec![tags::PIXEL_DATA], vec![]),
        ("missing-bits", vec![tags::BITS_ALLOCATED], vec![]),
        ("signed", vec![], vec![number(tags::PIXEL_REPRESENTATION, 1)]),
        ("rgb", vec![], vec![number(tags::SAMPLES_PER_PIXEL, 3)]),
        ("stored-bits", vec![], vec![number(tags::BITS_STORED, 12)]),
        ("high-bit", vec![], vec![number(tags::HIGH_BIT, 14)]),
        ("missing-frames", vec![tags::NUMBER_OF_FRAMES], vec![]),
        ("invalid-frames", vec![], vec![text(tags::NUMBER_OF_FRAMES, VR::IS, "bad")]),
    ]);
    for (case, remove, replace) in cases {
        let fixture = Fixture::new();
        let mut session = StudySession::load(fixture.folder()).unwrap();
        let before = session.snapshot();
        fixture.modify("dose-B.dcm", &remove, replace);
        let selection = RtSelection { dose_uid: Some(uid("40.2")), ..Default::default() };
        assert!(matches!(session.select_rt(&selection), Err(CoreError::Load(_))), "{case}");
        assert!(Arc::ptr_eq(&before, &session.snapshot()), "{case}");
        assert!(matches!(DicomParser::new().load_folder_with_selection(fixture.folder(), &selection), Err(CoreError::Load(_))), "initial {case}");
        assert!(session.select_rt(&RtSelection { dose_uid: Some(String::new()), ..Default::default() }).unwrap().dose_grid.is_none());
    }
}

#[test]
fn unsigned_32bit_dose_and_scaling_are_applied_once_without_modality_lut() {
    let fixture = Fixture::new();
    let values: Vec<u32> = (0..48).map(|index| 70_000 + index).collect();
    let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
    fixture.modify("dose-A.dcm", &[], vec![
        number(tags::BITS_ALLOCATED, 32), number(tags::BITS_STORED, 32), number(tags::HIGH_BIT, 31),
        DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::U8(bytes.into())),
        text(tags::RESCALE_SLOPE, VR::DS, "2"), text(tags::RESCALE_INTERCEPT, VR::DS, "100"),
        text(tags::DOSE_GRID_SCALING, VR::DS, "0.01"),
    ]);
    let data = DicomParser::new().load_folder_with_selection(fixture.folder(), &RtSelection {
        dose_uid: Some(uid("40.1")), ..Default::default()
    }).unwrap();
    let dose = data.dose_grid.as_ref().unwrap();
    assert!((dose[[0, 0, 0]] - 700.0).abs() < 1e-4);
    assert!((dose[[2, 3, 3]] - 700.47).abs() < 1e-4);
    assert!((data.total_dose - 700.47).abs() < 1e-4);

    fixture.modify("dose-B.dcm", &[], vec![
        text(tags::RESCALE_SLOPE, VR::DS, "2"), text(tags::RESCALE_INTERCEPT, VR::DS, "100"),
    ]);
    let data = DicomParser::new().load_folder_with_selection(fixture.folder(), &RtSelection {
        dose_uid: Some(uid("40.2")), ..Default::default()
    }).unwrap();
    assert!((data.dose_grid.as_ref().unwrap()[[0, 0, 0]] - 20.0).abs() < 1e-6);
}

#[test]
fn image_i16_paths_match_float_conversion_before_truncation() {
    // 全域安全直出、仅实际样本安全的 fallback、signed BitsStored 及负/小数 rescale。
    for (bits, signed, slope, intercept, samples) in [
        (8, 0, "1", "-128", vec![0, 1, 128, 255]),
        (8, 1, "-0.5", "0.25", vec![0, 1, 128, 255]),
        (12, 0, "1", "-1024", vec![0, 1, 2048, 4095]),
        (12, 1, "1", "0", vec![0, 2047, 2048, 4095]),
        (16, 1, "1", "0", vec![0, 32767, 32768, 65535]),
        (12, 1, "-0.5", "0.25", vec![0, 1, 2048, 4095]),
        (16, 0, "2", "-1024", vec![0, 1, 4000, 10000]),
    ] {
        let fixture = Fixture::empty();
        fixture.write_ct("ct.dcm", &uid("120"), Some(&uid("121")), "CT", 0);
        fixture.modify(
            "ct.dcm",
            &[],
            vec![
                number(tags::BITS_ALLOCATED, if bits == 8 { 8 } else { 16 }),
                number(tags::BITS_STORED, bits),
                number(tags::HIGH_BIT, bits - 1),
                number(tags::PIXEL_REPRESENTATION, signed),
                text(tags::RESCALE_SLOPE, VR::DS, slope),
                text(tags::RESCALE_INTERCEPT, VR::DS, intercept),
                if bits == 8 {
                    DataElement::new(
                        tags::PIXEL_DATA,
                        VR::OB,
                        PrimitiveValue::U8(
                            samples.repeat(4).into_iter().map(|v| v as u8).collect(),
                        ),
                    )
                } else {
                    DataElement::new(
                        tags::PIXEL_DATA,
                        VR::OW,
                        PrimitiveValue::U16(samples.repeat(4).into()),
                    )
                },
            ],
        );
        let object = dicom::object::open_file(fixture.0.join("ct.dcm")).unwrap();
        let values = object.decode_pixel_data().unwrap().to_vec::<f64>().unwrap();
        assert!(values
            .iter()
            .all(|v| v.is_finite() && *v >= -32768.0 && *v <= 32767.0));
        let expected: Vec<i16> = values.into_iter().map(|value| value as i16).collect();
        let full = StudySession::load(fixture.folder()).unwrap().snapshot();
        assert_eq!(full.pixel_data.as_slice().unwrap(), expected);
        let index = CtSeriesIndex::open(fixture.folder()).unwrap();
        assert_eq!(
            index.decode_slice(0, &AtomicBool::new(false)).unwrap(),
            expected
        );
        assert_eq!(index.content_revision(), full.ct_content_revision);
    }
    // 截断后似乎可放入 i16 也必须拒绝，不能悄悄饱和/截断越界值。
    for intercept in ["32767.5", "-32768.5"] {
        let fixture = Fixture::empty();
        fixture.write_ct("ct.dcm", &uid("120"), Some(&uid("121")), "CT", 0);
        fixture.modify(
            "ct.dcm",
            &[],
            vec![
                DataElement::new(
                    tags::PIXEL_DATA,
                    VR::OW,
                    PrimitiveValue::U16(vec![0; 16].into()),
                ),
                text(tags::RESCALE_INTERCEPT, VR::DS, intercept),
            ],
        );
        let index = CtSeriesIndex::open(fixture.folder()).unwrap();
        assert!(matches!(
            index.decode_slice(0, &AtomicBool::new(false)),
            Err(CoreError::Load(_))
        ));
        assert!(matches!(
            StudySession::load(fixture.folder()),
            Err(CoreError::Load(_))
        ));
    }
}

#[test]
fn parallel_volume_and_progressive_ct_have_identical_sorted_pixels() {
    let fixture = Fixture::empty();
    for z in (0..9).rev() {
        fixture.write_ct(
            &format!("ct-{}.dcm", 9 - z),
            &uid(&format!("140.{z}")),
            Some(&uid("141")),
            "CT",
            z,
        );
    }
    let session = StudySession::load(fixture.folder()).unwrap();
    let data = session.snapshot();
    let cancel = AtomicBool::new(false);
    let index = CtSeriesIndex::open_with_cancel(fixture.folder(), &cancel).unwrap();
    assert_eq!(index.shape(), (9, 4, 4));
    assert_eq!(index.spacing(), data.pixel_spacing);
    assert_eq!(index.origin(), data.origin);
    assert_eq!(index.directions(), (data.row_dir, data.col_dir));
    assert_eq!(index.content_revision(), data.ct_content_revision);
    for z in 0..9 {
        let expected: Vec<i16> = (0..16)
            .map(|i| (100 * z + 10 * (i / 4) + i % 4) as i16)
            .collect();
        assert_eq!(index.decode_slice(z, &cancel).unwrap(), expected);
        assert_eq!(
            &data.pixel_data.as_slice().unwrap()[z * 16..(z + 1) * 16],
            expected
        );
    }
    assert_eq!(*index.materialize(&cancel).unwrap(), *data.pixel_data);
    assert!(matches!(
        index.decode_slice(9, &cancel),
        Err(CoreError::OutOfRange(_))
    ));
    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        index.decode_slice(0, &cancelled),
        Err(CoreError::Cancelled)
    ));
    assert!(matches!(
        index.materialize(&cancelled),
        Err(CoreError::Cancelled)
    ));
    assert!(matches!(
        CtSeriesIndex::open_with_cancel(fixture.folder(), &cancelled),
        Err(CoreError::Cancelled)
    ));
    fixture.modify(
        "ct-9.dcm",
        &[],
        vec![text(tags::RESCALE_INTERCEPT, VR::DS, "-100")],
    );
    assert!(matches!(
        index.decode_slice(0, &cancel),
        Err(CoreError::Load(_))
    ));
    assert!(matches!(
        index.materialize(&cancel),
        Err(CoreError::Load(_))
    ));
}

#[test]
fn ct_index_validates_series_before_pixels_but_decodes_only_on_demand() {
    let fixture = Fixture::empty();
    fixture.write_ct("first.dcm", &uid("150.0"), Some(&uid("151")), "CT", 0);
    fixture.write_ct("second.dcm", &uid("150.1"), Some(&uid("151")), "CT", 1);
    fixture.modify("second.dcm", &[tags::PIXEL_DATA], vec![]);
    let cancel = AtomicBool::new(false);
    let index = CtSeriesIndex::open(fixture.folder()).unwrap();
    assert!(index.decode_slice(0, &cancel).is_ok());
    assert!(matches!(
        index.decode_slice(1, &cancel),
        Err(CoreError::Load(_))
    ));
    assert!(matches!(
        index.materialize(&cancel),
        Err(CoreError::Load(_))
    ));
    fixture.modify(
        "second.dcm",
        &[],
        vec![text(tags::SERIES_INSTANCE_UID, VR::UI, uid("152"))],
    );
    assert!(matches!(
        CtSeriesIndex::open(fixture.folder()),
        Err(CoreError::Load(_))
    ));
    fixture.write_ct("second.dcm", &uid("150.1"), Some(&uid("151")), "CT", 1);
    fixture.modify(
        "second.dcm",
        &[],
        vec![text(tags::IMAGE_POSITION_PATIENT, VR::DS, "0\\0\\0")],
    );
    assert!(matches!(
        CtSeriesIndex::open(fixture.folder()),
        Err(CoreError::Load(_))
    ));
    fixture.write_ct("second.dcm", &uid("150.1"), Some(&uid("151")), "MR", 1);
    assert!(matches!(
        CtSeriesIndex::open(fixture.folder()),
        Err(CoreError::Load(_))
    ));
}

#[test]
fn image_pixel_failures_and_multiframe_inputs_are_rejected() {
    for (case, remove, replace) in [
        ("short", vec![], vec![DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::U16(vec![10; 15].into()))]),
        ("extra", vec![], vec![DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::U16(vec![10; 17].into()))]),
        ("missing", vec![tags::PIXEL_DATA], vec![]),
        ("multiframe", vec![], vec![text(tags::NUMBER_OF_FRAMES, VR::IS, "2")]),
        ("invalid-frame-count", vec![], vec![text(tags::NUMBER_OF_FRAMES, VR::IS, "bad")]),
        ("rgb", vec![], vec![number(tags::SAMPLES_PER_PIXEL, 3)]),
        ("nan-rescale", vec![], vec![text(tags::RESCALE_SLOPE, VR::DS, "NaN")]),
        ("overflow-rescale", vec![], vec![text(tags::RESCALE_SLOPE, VR::DS, "1000")]),
    ] {
        let fixture = Fixture::new();
        fixture.modify("ct-1.dcm", &remove, replace);
        assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))), "{case}");
    }
    let fixture = Fixture::empty();
    fixture.write_ct("ct.dcm", &uid("120"), Some(&uid("121")), "CT", 0);
    fixture.modify("ct.dcm", &[], vec![
        DataElement::new(tags::PIXEL_DATA, VR::OW, PrimitiveValue::U16(vec![4000; 16].into())),
        text(tags::RESCALE_SLOPE, VR::DS, "2"), text(tags::RESCALE_INTERCEPT, VR::DS, "-1024"),
    ]);
    let data = StudySession::load(fixture.folder()).unwrap().snapshot();
    assert_eq!(data.pixel_data[[0, 0, 0]], 6976);
}

#[test]
fn declared_rt_references_and_object_identity_must_be_unambiguous() {
    for (case, name, tag, replacements) in [
        ("empty-dose-ref", "dose-B.dcm", tags::REFERENCED_RT_PLAN_SEQUENCE, vec![]),
        ("empty-plan-ref", "plan-B.dcm", tags::REFERENCED_STRUCTURE_SET_SEQUENCE, vec![]),
        ("multiple-dose-refs", "dose-B.dcm", tags::REFERENCED_RT_PLAN_SEQUENCE, vec![
            vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, PLAN), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, uid("30.1"))],
            vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, PLAN), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, uid("30.2"))],
        ]),
        ("wrong-ref-class", "dose-B.dcm", tags::REFERENCED_RT_PLAN_SEQUENCE, vec![
            vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, STRUCT), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, uid("30.2"))],
        ]),
        ("missing-ref-uid", "dose-B.dcm", tags::REFERENCED_RT_PLAN_SEQUENCE, vec![
            vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, PLAN)],
        ]),
        ("dangling-plan-ref", "dose-B.dcm", tags::REFERENCED_RT_PLAN_SEQUENCE, vec![
            vec![text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, PLAN), text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, uid("999"))],
        ]),
    ] {
        let fixture = Fixture::new();
        fixture.modify(name, &[], vec![sequence(tag, replacements)]);
        // 显式选择也不能绕过文件中已声明但无效的引用。
        let selection = RtSelection { dose_uid: Some(uid("40.2")), plan_uid: Some(uid("30.2")), ..Default::default() };
        assert!(matches!(DicomParser::new().load_folder_with_selection(fixture.folder(), &selection), Err(CoreError::Load(_))), "{case}");
    }
    for (case, remove, replace) in [
        ("missing-uid", vec![tags::SOP_INSTANCE_UID], vec![]),
        ("duplicate-uid", vec![], vec![text(tags::SOP_INSTANCE_UID, VR::UI, uid("40.1"))]),
    ] {
        let fixture = Fixture::new();
        fixture.modify("dose-B.dcm", &remove, replace);
        assert!(matches!(StudySession::load(fixture.folder()), Err(CoreError::Load(_))), "{case}");
    }
    let fixture = Fixture::new();
    fixture.modify("struct-B.dcm", &[], vec![sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, vec![vec![
        text(tags::ROI_NUMBER, VR::IS, "1"), text(tags::ROI_NAME, VR::LO, "Synthetic ROI"),
        text(tags::REFERENCED_FRAME_OF_REFERENCE_UID, VR::UI, uid("999")),
    ]])]);
    assert!(matches!(DicomParser::new().load_folder_with_selection(fixture.folder(), &RtSelection {
        dose_uid: Some(uid("40.2")), ..Default::default()
    }), Err(CoreError::Load(_))));

    let fixture = Fixture::new();
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let before = session.snapshot();
    std::fs::remove_file(fixture.0.join("dose-B.dcm")).unwrap();
    assert!(matches!(session.select_rt(&RtSelection { dose_uid: Some(uid("40.2")), ..Default::default() }), Err(CoreError::Load(_))));
    assert!(Arc::ptr_eq(&before, &session.snapshot()));
}

#[test]
fn generated_dicom_no_dose_and_cancel_keep_explicit_semantics() {
    let fixture = Fixture::new();
    let mut session = StudySession::load(fixture.folder()).unwrap();
    let no_dose = session.select_rt(&RtSelection { dose_uid: Some(String::new()), ..Default::default() }).unwrap();
    assert!(no_dose.dose_grid.is_none());
    let result = compute_dvh(&no_dose, &[no_dose.roi_id(&no_dose.rois[0])], 1., &AtomicBool::new(false), |_| panic!("无剂量不可返回伪造曲线"));
    assert_eq!(result, Err(CoreError::NoDose));
    let before = session.snapshot();
    assert!(matches!(session.select_rt_with_cancel(&RtSelection::default(), &AtomicBool::new(true)), Err(CoreError::Cancelled)));
    assert!(Arc::ptr_eq(&before, &session.snapshot()));
}
