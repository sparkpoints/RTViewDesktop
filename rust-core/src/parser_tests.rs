use crate::dicom_parser::select_rt_objects;
use crate::*;

fn object(modality: &str, uid: &str, plan: &str, structure: &str) -> RtObjectInfo {
    RtObjectInfo {
        uid: uid.into(),
        modality: modality.into(),
        label: uid.into(),
        description: String::new(),
        file_path: "/no/such/synthetic-file.dcm".into(),
        file_name: "synthetic.dcm".into(),
        roi_count: 0,
        total_dose: 0.0,
        ref_plan_uid: plan.into(),
        ref_struct_uid: structure.into(),
        ref_fraction_groups: vec![],
        content_revision: format!("test:{uid}"),
    }
}
fn objects() -> Vec<RtObjectInfo> {
    vec![
        object("RTSTRUCT", "s1", "", ""),
        object("RTSTRUCT", "s2", "", ""),
        object("RTPLAN", "p1", "", "s1"),
        object("RTPLAN", "p2", "", "s2"),
        object("RTDOSE", "d1", "p2", ""),
        object("RTDOSE", "d2", "p1", ""),
    ]
}
fn select(selection: RtSelection) -> Result<(String, String, String), CoreError> {
    // 只检验生产选择器；实际文件校验与缓存 CT 共享/失败事务由 dicom_fixture 覆盖。
    let objects = objects();
    let (dose, plan, structure) = select_rt_objects(&objects, &selection)?;
    Ok((
        dose.map(|object| object.uid.clone()).unwrap_or_default(),
        plan.map(|object| object.uid.clone()).unwrap_or_default(),
        structure
            .map(|object| object.uid.clone())
            .unwrap_or_default(),
    ))
}

#[test]
fn selection_follows_dose_plan_structure_reference_chain() {
    assert_eq!(
        select(RtSelection::default()).unwrap(),
        ("d1".into(), "p2".into(), "s2".into())
    );
    assert_eq!(
        select(RtSelection {
            dose_uid: Some("d2".into()),
            ..Default::default()
        })
        .unwrap(),
        ("d2".into(), "p1".into(), "s1".into())
    );
}

#[test]
fn explicit_plan_overrides_dose_reference_and_unknown_uid_returns_error() {
    assert_eq!(
        select(RtSelection {
            plan_uid: Some("p1".into()),
            ..Default::default()
        })
        .unwrap(),
        ("d1".into(), "p1".into(), "s1".into())
    );
    assert_eq!(
        select(RtSelection {
            dose_uid: Some("not-found".into()),
            struct_uid: Some("s1".into()),
            ..Default::default()
        })
        .unwrap_err(),
        CoreError::Load("未找到 UID 为 not-found 的 RTDOSE 对象。".into())
    );
}

#[test]
fn unknown_plan_or_structure_uid_returns_error() {
    for selection in [
        RtSelection {
            plan_uid: Some("missing-plan".into()),
            ..Default::default()
        },
        RtSelection {
            struct_uid: Some("missing-structure".into()),
            ..Default::default()
        },
    ] {
        assert!(matches!(select(selection), Err(CoreError::Load(_))));
    }
}

#[test]
fn no_dose_selects_default_plan() {
    assert_eq!(
        select(RtSelection {
            dose_uid: Some(String::new()),
            ..Default::default()
        })
        .unwrap(),
        (String::new(), "p1".into(), "s1".into())
    );
}

#[test]
fn empty_uid_means_explicit_unload_for_every_modality() {
    // 取消剂量：计划与结构回退到首个可用对象（无引用链可跟随）。
    assert_eq!(
        select(RtSelection {
            dose_uid: Some(String::new()),
            ..Default::default()
        })
        .unwrap(),
        (String::new(), "p1".into(), "s1".into())
    );
    // 取消计划：剂量仍显式选择；结构无计划引用可跟随，回退首个结构。
    assert_eq!(
        select(RtSelection {
            dose_uid: Some("d1".into()),
            plan_uid: Some(String::new()),
            ..Default::default()
        })
        .unwrap(),
        ("d1".into(), String::new(), "s1".into())
    );
    // 取消结构：计划显式选择，结构不回退；剂量无计划引用可跟随，回退首个剂量。
    assert_eq!(
        select(RtSelection {
            plan_uid: Some("p1".into()),
            struct_uid: Some(String::new()),
            ..Default::default()
        })
        .unwrap(),
        ("d1".into(), "p1".into(), String::new())
    );
    // 三者全部取消。
    assert_eq!(
        select(RtSelection {
            dose_uid: Some(String::new()),
            plan_uid: Some(String::new()),
            struct_uid: Some(String::new()),
        })
        .unwrap(),
        (String::new(), String::new(), String::new())
    );
}
