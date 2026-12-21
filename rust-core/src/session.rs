use crate::dicom_parser::{select_rt_objects, LoadCounts, PlanMetadata, RtReuse};
use crate::revision::file_revision;
use crate::{
    check_cancel, CoreError, DicomData, DicomParser, DicomRoi, RoiContour, RtObjectInfo,
    RtSelection,
};
use ndarray::Array3;
use std::{
    collections::VecDeque,
    path::Path,
    sync::{atomic::AtomicBool, Arc, Mutex},
};

const CACHE_BYTES: usize = 256 * 1024 * 1024;
const CACHE_ENTRIES: usize = 16;

/// 已解码对象的保留预算；不含当前/后台快照、共享 CT 或 GPU 资源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreCacheStats {
    pub entries: usize,
    pub retained_bytes: usize,
    pub budget_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub loads: LoadCounts,
}

struct ObjectRegistry {
    snapshots: VecDeque<(Arc<DicomData>, usize)>,
    stats: StoreCacheStats,
}

impl ObjectRegistry {
    fn new() -> Self {
        Self {
            snapshots: VecDeque::new(),
            stats: StoreCacheStats {
                budget_bytes: CACHE_BYTES,
                ..Default::default()
            },
        }
    }

    fn trim(&mut self) {
        while self.stats.retained_bytes > self.stats.budget_bytes
            || self.snapshots.len() > CACHE_ENTRIES
        {
            if let Some((_, bytes)) = self.snapshots.pop_front() {
                self.stats.retained_bytes -= bytes;
            }
        }
        self.stats.entries = self.snapshots.len();
    }

    fn insert(&mut self, data: Arc<DicomData>) {
        if self
            .snapshots
            .iter()
            .any(|(old, _)| old.content_revision == data.content_revision)
        {
            return;
        }
        // 共享对象可重复计费，保证预算保守，不把名义缓存字节当作 RSS。
        let mut bytes = std::mem::size_of::<DicomData>();
        bytes = bytes.saturating_add(
            data.dose_grid
                .as_ref()
                .map_or(0, |dose| dose.len().saturating_mul(4)),
        );
        bytes = bytes.saturating_add(
            data.rois
                .capacity()
                .saturating_mul(std::mem::size_of::<DicomRoi>()),
        );
        for roi in data.rois.iter() {
            bytes = bytes.saturating_add(roi.name.capacity());
            bytes = bytes.saturating_add(
                roi.contours
                    .capacity()
                    .saturating_mul(std::mem::size_of::<RoiContour>()),
            );
            for contour in &roi.contours {
                bytes = bytes.saturating_add(contour.points.capacity().saturating_mul(4));
            }
        }
        bytes = bytes
            .saturating_add(data.plan_metadata.label.capacity())
            .saturating_add(data.plan_metadata.name.capacity())
            .saturating_add(data.plan_metadata.machine.capacity())
            .saturating_add(
                data.plan_metadata
                    .fraction_groups
                    .capacity()
                    .saturating_mul(8),
            );
        if bytes > self.stats.budget_bytes {
            return;
        }
        self.stats.retained_bytes = self.stats.retained_bytes.saturating_add(bytes);
        self.snapshots.push_back((data, bytes));
        self.trim();
    }
}

/// 来源目录不可变；共享 registry 按内容 revision 保留不可变对象 Arc。
pub struct StudyStore {
    folder: Option<String>,
    objects: Vec<RtObjectInfo>,
    demo_data: Option<Arc<DicomData>>,
    registry: Mutex<ObjectRegistry>,
}

impl StudyStore {
    /// 导入目录；合成演示不关联文件系统来源。
    pub fn source_folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    pub fn rt_objects(&self) -> &[RtObjectInfo] {
        &self.objects
    }
    pub fn is_demo(&self) -> bool {
        self.folder.is_none()
    }
    pub fn cache_stats(&self) -> StoreCacheStats {
        self.registry.lock().unwrap().stats
    }
    pub fn set_cache_budget(&self, bytes: usize) {
        let mut registry = self.registry.lock().unwrap();
        registry.stats.budget_bytes = bytes;
        registry.trim();
    }
}

#[derive(Clone)]
pub struct StudySession {
    store: Arc<StudyStore>,
    data: Arc<DicomData>,
    snapshot_revision: u64,
}

impl StudySession {
    pub fn load(folder: &str) -> Result<Self, CoreError> {
        Self::load_with_cancel(folder, &AtomicBool::new(false))
    }
    pub fn load_with_cancel(folder: &str, cancel: &AtomicBool) -> Result<Self, CoreError> {
        let (data, objects, counts) = DicomParser::new().load_session_data(folder, cancel)?;
        check_cancel(cancel)?;
        let data = Arc::new(data);
        let mut registry = ObjectRegistry::new();
        registry.stats.loads = counts;
        registry.insert(data.clone());
        Ok(Self {
            store: Arc::new(StudyStore {
                folder: Some(folder.to_owned()),
                objects,
                demo_data: None,
                registry: Mutex::new(registry),
            }),
            data,
            snapshot_revision: 0,
        })
    }
    pub fn snapshot(&self) -> Arc<DicomData> {
        Arc::clone(&self.data)
    }
    pub fn rt_objects(&self) -> &[RtObjectInfo] {
        self.store.rt_objects()
    }
    pub fn store(&self) -> &Arc<StudyStore> {
        &self.store
    }
    /// 会话内成功提交序号，与缓存使用的内容 revision 无关。
    pub fn snapshot_revision(&self) -> u64 {
        self.snapshot_revision
    }

    /// P5：复制指定 ROI 为新对象（续编号）；仅修改内存工作副本，不写盘。
    pub fn duplicate_roi(&mut self, index: usize) -> Result<Arc<DicomData>, CoreError> {
        let Some(source) = self.data.rois.get(index) else {
            return Err(CoreError::Load("ROI 索引不存在。".into()));
        };
        let max_number = self
            .data
            .rois
            .iter()
            .map(|r| r.number)
            .fold(0_i32, i32::max);
        let mut rois: Vec<DicomRoi> = (*self.data.rois).clone();
        rois.push(DicomRoi {
            name: format!("{} (copy)", source.name),
            number: max_number + 1,
            contours: source.contours.clone(),
            color: source.color,
        });
        self.commit_roi_edit(rois)
    }

    /// P5：重命名指定 ROI；仅修改内存工作副本，不写盘。
    pub fn rename_roi(&mut self, index: usize, name: String) -> Result<Arc<DicomData>, CoreError> {
        if index >= self.data.rois.len() {
            return Err(CoreError::Load("ROI 索引不存在。".into()));
        }
        let mut rois: Vec<DicomRoi> = (*self.data.rois).clone();
        rois[index].name = name;
        self.commit_roi_edit(rois)
    }

    /// P5：从当前结构删除指定 ROI；仅修改内存工作副本，不写盘。
    pub fn delete_roi(&mut self, index: usize) -> Result<Arc<DicomData>, CoreError> {
        if index >= self.data.rois.len() {
            return Err(CoreError::Load("ROI 索引不存在。".into()));
        }
        let mut rois: Vec<DicomRoi> = (*self.data.rois).clone();
        rois.remove(index);
        self.commit_roi_edit(rois)
    }

    /// 将当前工作副本的 ROI 结构集写回为 RTSTRUCT 文件（标签 "RTView"）；不修改会话。
    pub fn export_structure_set(&self, path: &Path) -> Result<(), CoreError> {
        let data = self.snapshot();
        crate::rtstruct_write::write_rtstruct(&data, &data.rois, path, "RTView")
    }

    /// 提交 ROI 工作副本：克隆数据、替换 ROI 列表、赋新内容 revision；不入来源缓存。
    fn commit_roi_edit(&mut self, rois: Vec<DicomRoi>) -> Result<Arc<DicomData>, CoreError> {
        let mut data = (*self.data).clone();
        data.rois = Arc::new(rois);
        data.content_revision = format!(
            "runtime:roi-edit:{}:{}",
            self.data.content_revision, self.snapshot_revision
        );
        self.snapshot_revision = self
            .snapshot_revision
            .checked_add(1)
            .expect("study snapshot revision exhausted");
        self.data = Arc::new(data);
        Ok(self.snapshot())
    }

    pub fn select_rt(&mut self, selection: &RtSelection) -> Result<Arc<DicomData>, CoreError> {
        self.select_rt_with_cancel(selection, &AtomicBool::new(false))
    }
    pub fn select_rt_with_cancel(
        &mut self,
        selection: &RtSelection,
        cancel: &AtomicBool,
    ) -> Result<Arc<DicomData>, CoreError> {
        check_cancel(cancel)?;
        let next = if let Some(folder) = &self.store.folder {
            let (dose, plan, structure) = select_rt_objects(&self.store.objects, selection)?;
            let selected = [structure, plan, dose];
            // 复用前检查磁盘来源；哈希读流有取消检查，不在 UI 线程执行。
            for (path, expected) in &self.data.ct_source_files {
                if file_revision(path, cancel)? != *expected {
                    return Err(CoreError::Load("影像序列内容已变化，请重新加载。".into()));
                }
            }
            for object in selected.into_iter().flatten() {
                if file_revision(&object.file_path, cancel)? != object.content_revision {
                    return Err(CoreError::Load("RT 对象内容已变化，请重新加载。".into()));
                }
            }
            let revisions =
                selected.map(|object| object.map(|object| object.content_revision.clone()));
            let uids = selected.map(|object| object.map_or("", |object| object.uid.as_str()));
            let matches = |data: &DicomData, index: usize| {
                let uid = match index {
                    0 => data.struct_uid.as_str(),
                    1 => data.plan_uid.as_str(),
                    _ => data.dose_uid.as_str(),
                };
                uid == uids[index]
                    && data.rt_content_revisions[index] == revisions[index]
                    && data.ct_content_revision == self.data.ct_content_revision
            };
            let mut registry = self
                .store
                .registry
                .lock()
                .map_err(|_| CoreError::Load("研究 Store 缓存锁不可用。".into()))?;
            check_cancel(cancel)?;
            if let Some(index) = registry
                .snapshots
                .iter()
                .position(|(data, _)| (0..3).all(|i| matches(data, i)))
            {
                let entry = registry.snapshots.remove(index).unwrap();
                let result = entry.0.clone();
                registry.snapshots.push_back(entry);
                registry.stats.hits += 1;
                result
            } else {
                registry.stats.misses += 1;
                let find = |index| {
                    if matches(&self.data, index) {
                        return Some(self.data.clone());
                    }
                    registry
                        .snapshots
                        .iter()
                        .rev()
                        .find(|(data, _)| matches(data, index))
                        .map(|(data, _)| data.clone())
                };
                let reuse = RtReuse {
                    structure: find(0),
                    plan: find(1),
                    dose: find(2),
                };
                // 共享 Store 的并发选择只解析一次；锁不涉及 UI 或结果通道。
                let result = DicomParser::new().load_rt_with_cached_ct(
                    folder,
                    selection,
                    &self.data,
                    &self.store.objects,
                    cancel,
                    &reuse,
                    &mut registry.stats.loads,
                );
                let data = Arc::new(result?);
                check_cancel(cancel)?;
                registry.insert(data.clone());
                data
            }
        } else {
            let mut data = (**self.store.demo_data.as_ref().expect("demo session")).clone();
            if selection.dose_uid.as_deref() == Some("") {
                data.dose_grid = None;
                data.dose_uid.clear();
                data.total_dose = 0.0;
                data.rt_content_revisions[2] = None;
                data.content_revision = "demo:study-v1:no-dose".into();
            }
            let mut registry = self.store.registry.lock().unwrap();
            if let Some((snapshot, _)) = registry
                .snapshots
                .iter()
                .find(|(snapshot, _)| snapshot.content_revision == data.content_revision)
            {
                let result = snapshot.clone();
                registry.stats.hits += 1;
                result
            } else {
                registry.stats.misses += 1;
                let result = Arc::new(data);
                registry.insert(result.clone());
                result
            }
        };
        check_cancel(cancel)?;
        self.snapshot_revision = self
            .snapshot_revision
            .checked_add(1)
            .expect("study snapshot revision exhausted");
        self.data = next;
        Ok(self.snapshot())
    }

    /// 提交运行时生成的 ROI（如 SFRT 结果）：克隆当前数据、续编号、新内容 revision、入缓存并替换。
    pub fn add_rois(&mut self, rois: Vec<DicomRoi>) -> Result<Arc<DicomData>, CoreError> {
        let max_number = self
            .data
            .rois
            .iter()
            .map(|r| r.number)
            .fold(0_i32, i32::max);
        let mut new_rois: Vec<DicomRoi> = (*self.data.rois).clone();
        let mut next = max_number + 1;
        for roi in rois {
            new_rois.push(DicomRoi {
                name: roi.name,
                number: next,
                contours: roi.contours,
                color: roi.color,
            });
            next += 1;
        }
        let mut data = (*self.data).clone();
        data.rois = Arc::new(new_rois);
        let suffix = self.snapshot_revision;
        data.content_revision = format!("runtime:sfrt:{}:{}", self.data.content_revision, suffix);
        let mut registry = self
            .store
            .registry
            .lock()
            .map_err(|_| CoreError::Load("研究 Store 缓存锁不可用。".into()))?;
        registry.stats.misses += 1;
        let result = Arc::new(data);
        registry.insert(result.clone());
        self.snapshot_revision = suffix + 1;
        self.data = result.clone();
        Ok(result)
    }

    /// 确定性无患者数据研究：HU=100*z+10*y+x，矩形 ROI，Gy=x+2*y+3*z。
    /// origin/spacing 为单位坐标，尺寸为 8×7×6，支持所有方向回归和 UI --demo。
    pub fn demo() -> Self {
        let (width, height, slices) = (8, 7, 6);
        let pixels = Array3::from_shape_fn((slices, height, width), |(z, y, x)| {
            (100 * z + 10 * y + x) as i16
        });
        let dose = Array3::from_shape_fn((slices, height, width), |(z, y, x)| {
            (x + 2 * y + 3 * z) as f32
        });
        let mut contours = Vec::new();
        for z in 1..=4 {
            contours.push(RoiContour {
                points: vec![
                    1.0, 1.0, z as f32, 5.0, 1.0, z as f32, 5.0, 4.0, z as f32, 1.0, 4.0, z as f32,
                ],
            });
        }
        let data = Arc::new(DicomData {
            patient_name: "Synthetic Demo".into(),
            patient_id: "DEMO-NOT-PATIENT".into(),
            plan_name: "Coordinate phantom".into(),
            slice_count: slices,
            width,
            height,
            pixel_data: Arc::new(pixels),
            rois: Arc::new(vec![
                DicomRoi {
                    name: "Rectangle".into(),
                    number: 1,
                    color: [57, 135, 229],
                    contours,
                },
                DicomRoi {
                    name: "Rectangle shifted".into(),
                    number: 2,
                    color: [217, 89, 38],
                    contours: (2..=4)
                        .map(|z| RoiContour {
                            points: vec![
                                2.0, 2.0, z as f32, 6.0, 2.0, z as f32, 6.0, 5.0, z as f32, 2.0,
                                5.0, z as f32,
                            ],
                        })
                        .collect(),
                },
            ]),
            // 空索引：demo 走暴力扫描路径，行为与旧版一致。
            roi_contour_z: Arc::new(Vec::new()),
            dose_grid: Some(Arc::new(dose)),
            dose_maximum: Default::default(),
            total_dose: 34.0,
            pixel_spacing: (1.0, 1.0, 1.0),
            origin: (0.0, 0.0, 0.0),
            frame_of_reference_uid: "demo.frame".into(),
            series_instance_uid: "demo.series".into(),
            study_instance_uid: "demo.study".into(),
            sop_instance_uids: std::collections::HashSet::new(),
            sop_instance_uids_ordered: (0..slices).map(|i| format!("demo.sop.{i}")).collect(),
            ct_source_files: Vec::new(),
            dose_origin: (0.0, 0.0, 0.0),
            dose_spacing: (1.0, 1.0, 1.0),
            row_dir: (1.0, 0.0, 0.0),
            col_dir: (0.0, 1.0, 0.0),
            dose_row_dir: (1.0, 0.0, 0.0),
            dose_col_dir: (0.0, 1.0, 0.0),
            fractions: 1,
            machine_id: "Synthetic".into(),
            struct_uid: "demo.struct".into(),
            plan_uid: "demo.plan".into(),
            dose_uid: "demo.dose".into(),
            ct_content_revision: "demo:ct-v1".into(),
            content_revision: "demo:study-v1".into(),
            rt_content_revisions: [
                Some("demo:demo.struct".into()),
                Some("demo:demo.plan".into()),
                Some("demo:demo.dose".into()),
            ],
            plan_metadata: Arc::new(PlanMetadata::default()),
        });
        let objects = [
            ("RTSTRUCT", "demo.struct"),
            ("RTPLAN", "demo.plan"),
            ("RTDOSE", "demo.dose"),
        ]
        .into_iter()
        .map(|(modality, uid)| RtObjectInfo {
            uid: uid.into(),
            modality: modality.into(),
            label: format!("Synthetic {modality}"),
            description: "Deterministic phantom, no patient data".into(),
            file_path: Default::default(),
            file_name: String::new(),
            roi_count: if modality == "RTSTRUCT" { 2 } else { 0 },
            total_dose: if modality == "RTDOSE" { 34.0 } else { 0.0 },
            ref_plan_uid: if modality == "RTDOSE" {
                "demo.plan".into()
            } else {
                String::new()
            },
            ref_struct_uid: if modality == "RTPLAN" {
                "demo.struct".into()
            } else {
                String::new()
            },
            ref_fraction_groups: Vec::new(),
            content_revision: format!("demo:{}", uid),
        })
        .collect();
        let mut registry = ObjectRegistry::new();
        registry.insert(data.clone());
        Self {
            store: Arc::new(StudyStore {
                folder: None,
                objects,
                demo_data: Some(data.clone()),
                registry: Mutex::new(registry),
            }),
            data,
            snapshot_revision: 0,
        }
    }
}
