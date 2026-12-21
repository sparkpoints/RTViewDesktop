use crate::{
    cache::ByteCache,
    camera::{self, BoundingBox, Camera, ProjectedPoint},
    display_tree::{TreeDirection, TreeEvent},
    draw,
    isodose::IsodoseLevels,
    lang::{Lang, Message, Strings, strings},
    modules::{Module, ModulePrefs},
    plot::{self, PlotBounds, PlotSettings},
    roi_explorer::{RoiExplorer, VisibilityState},
    spatial::{PatientGeometry, SpatialFocus, locate_roi},
    tasks::{CpuPool, RequestTicket, RequestTracker},
    trace::{Outcome, RequestTrace, Stage, TraceRecorder},
    view_math::{self, ViewTransform},
    wash::{self, WashFrame, WashKey},
    workspace::{
        AnalysisMode, AnalysisPane, CompactPanel, DoseImageMode, DoseOrientation, FocusedViewer,
        SidebarTab, ViewerLayout as Mode, WorkspaceState, WorkspaceTab,
    },
};
use gpui_kit::component::{
    Disableable, Selectable, Sizable, WindowExt,
    button::Button,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
    resizable::{ResizableState, h_resizable, resizable_panel, v_resizable},
    slider::{Slider, SliderEvent, SliderState},
};
#[cfg(test)]
use gpui_kit::test::TestSupportExt;
use gpui_kit::*;
use rayon::prelude::*;
use rtview_core::{
    CoreError, DicomData, DvhCurve, MeshGenerator, Orientation, RoiId, RtObjectInfo, RtSelection,
    SliceRequest, SliceResult, StudySession, Wireframe, compute_dvh, compute_slice, export_csv,
};
use sfrt_core::{
    LatticePattern, RingsConfig, RoiInput, ScartMode, SfRtAlgorithm, SfRtRequest, SfRtResult,
};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const ORIENTATIONS: [Orientation; 3] = [
    Orientation::Axial,
    Orientation::Coronal,
    Orientation::Sagittal,
];
const AXES: [usize; 3] = [2, 1, 0];

/// DVH 曲线流渲染通知的最大频率：批量计算期间按 100ms 节流，避免逐曲线全量重算绘图。
const CURVE_NOTIFY_INTERVAL: Duration = Duration::from_millis(100);

/// SFRT 参数输入默认值：Lattice R/D、SCART 数值、Tomo 半径/层间距/厚度/margin/体积比、环距离。
const SFRT_INPUT_DEFAULTS: [&str; 9] = ["5", "7.5", "3", "5", "2.5", "1", "2", "0.05", "2,4"];

/// SFRT 新生成 ROI 的调色板（按生成顺序循环取色）。
const SFRT_COLORS: [[u8; 3]; 6] = [
    [57, 135, 229],
    [217, 89, 38],
    [64, 180, 90],
    [160, 82, 200],
    [255, 165, 0],
    [32, 178, 170],
];

/// Lattice 变体默认参数（radius/spacing 生成时以面板输入为准）。
fn sfrt_lattice(pattern: LatticePattern) -> SfRtAlgorithm {
    SfRtAlgorithm::Lattice {
        pattern,
        radius: 5.0,
        spacing: 7.5,
        offset: [0.0; 3],
        rotation_deg: [0.0; 3],
        clip: true,
    }
}

/// SFRT 目标 ROI 判定：名称含 GTV/CTV/PTV（不区分大小写）的靶区类结构。
fn is_target_roi_name(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.contains("GTV") || upper.contains("CTV") || upper.contains("PTV")
}

/// ROI 列表虚拟化：固定行高、滚动区最大高度与上下 overscan 行数。
/// 行数超出视口时只渲染可见窗口，避免结构变化时全量大树重布局。
const ROI_ROW_H: Pixels = px(34.);
const ROI_LIST_MAX_H: Pixels = px(420.);
const ROI_OVERSCAN: usize = 4;

/// 树当前选中目标的类型；右侧「信息」面板据此动态显示关键内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectedTreeTarget {
    None,
    Image,
    Struct,
    Dose,
    Plan,
}

/// 后台 worker 线程数：随可用并行度自适应（核数-1，钳制 1..=6）；不可用时回退 3。
fn default_worker_count() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get().saturating_sub(1).clamp(1, 6))
        .unwrap_or(3)
}

#[path = "slice_view.rs"]
mod slice_view;

actions!(
    rtview,
    [
        Import,
        Quit,
        ClosePatient,
        View2D,
        View2DRow,
        View2DSingle,
        View3D,
        ViewDvh,
        ViewDoseDvh,
        Reset,
        WorkspaceStructures,
        WorkspaceDose,
        WorkspaceThreeD,
        WorkspaceSfrt,
        DoseVertical,
        DoseHorizontal,
        DoseAxial,
        DoseThreeView,
        ToggleSidebar,
        ToggleInspector,
        RestoreLayout,
        ResetLayout,
        FitAll,
        FitSelected,
        CancelTasks,
        Chinese,
        English,
        RevealModulePlan,
        RevealModuleIsodose,
        RevealModuleWindow,
        RevealModuleDvh,
        RevealModuleWash,
        RevealModuleSpatial,
        RevealModuleSfrt,
        TreeUp,
        TreeDown,
        TreeLeft,
        TreeRight,
        TreeSelect,
        TreeClear
    ]
);

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Select,
    Zoom,
    Pan,
    Window,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DvhNameSort {
    #[default]
    Original,
    Ascending,
    Descending,
}

impl DvhNameSort {
    /// 偏好持久化用的稳定键名；改名会破坏旧 settings.conf 的恢复。
    fn key(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Ascending => "ascending",
            Self::Descending => "descending",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "ascending" => Self::Ascending,
            "descending" => Self::Descending,
            _ => Self::Original,
        }
    }
}

struct DvhTableRow {
    index: usize,
    id: RoiId,
    name: String,
    display_name: String,
    color: [u8; 3],
    show: bool,
    stats: Option<rtview_core::DvhStats>,
    coverage: Option<f64>,
}

fn dvh_dose_text(value: f64, relative: bool) -> String {
    format!("{:.1}", if relative { value } else { value * 100. })
}

fn dvh_metric_text(value: Option<f64>, dose: bool) -> String {
    value.map_or_else(
        || "—".into(),
        |value| {
            if dose {
                dvh_dose_text(value, false)
            } else {
                format!("{value:.2}")
            }
        },
    )
}

struct RoiView {
    id: RoiId,
    name: String,
    color: [u8; 3],
    visible: [bool; 3],
    dvh_selected: bool,
    picker: Option<Entity<ColorPickerState>>,
}

enum RoiToggle {
    All,
    One(RoiId),
}

enum ImageOwner {
    Slice(std::sync::Weak<SliceFrame>),
    Wash(std::sync::Weak<WashFrame>),
}

impl ImageOwner {
    fn is_alive(&self) -> bool {
        match self {
            Self::Slice(frame) => frame.strong_count() != 0,
            Self::Wash(frame) => frame.strong_count() != 0,
        }
    }
}

#[derive(Clone)]
struct PaintedSlice {
    frame: Arc<SliceFrame>,
    trace: RequestTrace,
}

/// 覆盖层轮廓的屏幕坐标缓存：frame 与视图变换均未变时复用已变换的屏幕点，
/// 避免每帧对全部轮廓点重复 image_to_screen 与 Vec 分配。
/// 持弱引用：不延长帧生命周期，退役帧仍按既有规则回收。
struct OverlayScreenCache {
    frame: Weak<SliceFrame>,
    transform: ViewTransform,
    roi_points: Vec<Vec<[f32; 2]>>,
    dose_points: Vec<Vec<[f32; 2]>>,
}

struct UploadedImage {
    owner: ImageOwner,
    image: Arc<RenderImage>,
    paint_failed: bool,
    last_painted: u64,
}

pub struct SliceFrame {
    image: Arc<RenderImage>,
    geometry: Arc<SliceResult>,
    key: ImageKey,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SliceStatus {
    #[default]
    Idle,
    Pending,
    Ready,
    Failed,
    Cancelled,
}

#[derive(Clone, Hash, PartialEq, Eq, Debug)]
struct ImageKey {
    data_revision: String,
    axis: usize,
    index: usize,
    center: u32,
    width: u32,
    levels: [u32; 7],
    visible_rois: Vec<RoiId>,
}
type GeometryKey = (String, usize, usize, [u32; 7], Vec<RoiId>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DvhPlotKey {
    member_epoch: u64,
    settings: [bool; 3],
    max_dose: u64,
}

/// 逐曲线绘图点的有效性戳：显示设置与剂量网格基准（max_dose 位表示）；
/// 任一变化即需整体重算逐曲线点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlotStamp {
    settings: [bool; 3],
    max_dose: u64,
}

#[derive(Clone)]
struct DvhScreenSeries {
    points: Vec<[f32; 2]>,
    segments: Vec<[[f32; 2]; 2]>,
}

type DvhPlotSeries = Vec<Vec<[f64; 2]>>;
type DvhPlotCacheEntry = (DvhPlotKey, Arc<DvhPlotSeries>, PlotBounds);

#[derive(Default)]
struct DvhCache {
    member_epoch: u64,
    members: Option<(u64, Arc<Vec<usize>>)>,
    plot: Option<DvhPlotCacheEntry>,
    /// 逐曲线绘图点（曲线索引 → 点集）：批次内曲线只追加、索引稳定，新增曲线时增量复用；
    /// stamp（显示设置 + 剂量基准）变化时整体失效。
    per_curve: Option<(PlotStamp, HashMap<usize, Vec<[f64; 2]>>)>,
    stats: HashMap<usize, rtview_core::DvhStats>,
    screen: Option<(DvhPlotKey, [u32; 4], Arc<Vec<DvhScreenSeries>>)>,
}

impl DvhCache {
    fn curves_reset(&mut self) {
        self.member_epoch = self.member_epoch.wrapping_add(1);
        self.members = None;
        self.plot = None;
        self.per_curve = None;
        self.stats.clear();
        self.screen = None;
    }

    fn curve_appended(&mut self, visible: bool) {
        if visible {
            self.member_epoch = self.member_epoch.wrapping_add(1);
            self.members = None;
            self.plot = None;
            self.screen = None;
        }
        self.stats.clear();
    }

    fn visibility_changed(&mut self) {
        self.member_epoch = self.member_epoch.wrapping_add(1);
        self.members = None;
        self.plot = None;
        self.screen = None;
    }

    fn presentation_changed(&mut self) {
        self.screen = None;
    }
}

/// 偏好后台写入线程：把高频 save_prefs 调用在固定窗口内合并，只落盘最新一份，
/// 将磁盘写入（含 fsync）移出主线程。sender 被 drop（Desktop 销毁）后，
/// 线程写完最后一批偏好即退出。
struct PrefsWriter {
    tx: Option<Sender<crate::settings::Preferences>>,
    join: Option<JoinHandle<()>>,
}

impl PrefsWriter {
    fn spawn() -> Self {
        let (tx, rx) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("rtview-prefs-writer".to_string())
            .spawn(move || prefs_writer_loop(rx, |prefs| crate::settings::save_all(prefs)))
            .expect("cannot spawn preferences writer thread");
        Self {
            tx: Some(tx),
            join: Some(join),
        }
    }

    fn save(&self, prefs: crate::settings::Preferences) {
        if let Some(tx) = &self.tx {
            // 通道已关闭时静默丢弃；退出前 writer 线程会写完最后一批。
            let _ = tx.send(prefs);
        }
    }
}

impl Drop for PrefsWriter {
    fn drop(&mut self) {
        // 先关闭通道，再等待 writer 线程写完最后一批，确保退出时偏好不丢失。
        self.tx = None;
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// 固定窗口内只保留最新偏好并一次性落盘；通道断开时写完最后一批后退出。
fn prefs_writer_loop(
    rx: mpsc::Receiver<crate::settings::Preferences>,
    save: impl Fn(&crate::settings::Preferences) -> std::io::Result<()>,
) {
    const WINDOW: Duration = Duration::from_millis(300);
    loop {
        let Ok(mut latest) = rx.recv() else {
            return;
        };
        let deadline = Instant::now() + WINDOW;
        let mut disconnected = false;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(prefs) => latest = prefs,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if let Err(error) = save(&latest) {
            eprintln!("rtview: failed to save preferences: {error}");
        }
        if disconnected {
            return;
        }
    }
}

struct SliceCache {
    images: ByteCache<ImageKey, Arc<SliceFrame>>,
    geometry: ByteCache<GeometryKey, Arc<SliceResult>>,
    washes: ByteCache<WashKey, Arc<WashFrame>>,
}
impl SliceCache {
    fn new() -> Self {
        Self {
            images: ByteCache::new(128 * 1024 * 1024),
            geometry: ByteCache::new(64 * 1024 * 1024),
            washes: ByteCache::new(32 * 1024 * 1024),
        }
    }
    fn clear(&mut self) {
        self.images.clear();
        self.geometry.clear();
        self.washes.clear();
    }
    fn trace_bytes(&self, trace: &RequestTrace) {
        trace.value(Stage::ImageBytes, Some(self.images.used_bytes()));
        trace.value(Stage::GeometryBytes, Some(self.geometry.used_bytes()));
    }
}

struct Loaded {
    session: Arc<Mutex<StudySession>>,
    snapshot: Arc<DicomData>,
    objects: Vec<RtObjectInfo>,
    dose_disabled: bool,
}
/// P4-3：患者列表条目——保留已加载会话与快照，支持多患者间切换。
struct PatientEntry {
    name: String,
    session: Arc<Mutex<StudySession>>,
    snapshot: Arc<DicomData>,
    objects: Vec<RtObjectInfo>,
    dose_disabled: bool,
}
struct ProjectionResult {
    projected: Vec<Projected>,
    mesh_bounds: HashMap<RoiId, BoundingBox>,
    bbox: Option<BoundingBox>,
}
struct Projected {
    id: RoiId,
    mesh: Arc<Wireframe>,
    vertices: Vec<ProjectedPoint>,
}

#[derive(Clone, Debug, PartialEq)]
struct DvhBatchMetadata {
    generation: u64,
    revision: u64,
    dose_step: f32,
    ct_series_uid: String,
    struct_uid: String,
    plan_uid: String,
    dose_uid: Option<String>,
    dose_disabled: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
struct DvhExportRoi {
    name: String,
    struct_uid: String,
    number: i32,
    color: [u8; 3],
    masked_voxels: usize,
    sampled_voxels: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct DvhExportSnapshot {
    metadata: DvhBatchMetadata,
    curves: Vec<DvhCurve>,
    rois: Vec<DvhExportRoi>,
}

#[derive(serde::Serialize)]
struct DvhExportManifest<'a> {
    schema_version: u32,
    request_generation: u64,
    request_revision: u64,
    dose_step_gy: f32,
    dose_unit: &'static str,
    volume_unit: &'static str,
    statistics_semantics: &'static str,
    coverage_semantics: &'static str,
    roi_name_semantics: &'static str,
    ct_series_uid: &'a str,
    rtstruct_uid: &'a str,
    rtplan_uid: &'a str,
    rtdose_uid: Option<&'a str>,
    dose_disabled: bool,
    rois: &'a [DvhExportRoi],
}

#[derive(Clone)]
struct PendingExport {
    csv: Vec<u8>,
    metadata: Vec<u8>,
}

fn sidecar_path(csv_path: &std::path::Path) -> PathBuf {
    let mut name = csv_path
        .file_name()
        .map(std::ffi::OsString::from)
        .unwrap_or_default();
    name.push(".metadata.json");
    csv_path.with_file_name(name)
}

#[cfg(test)]
fn save_export_pair(
    csv_path: &std::path::Path,
    metadata_path: &std::path::Path,
    pending: PendingExport,
) -> Result<(), String> {
    let inspection = crate::export_files::inspect_pair(csv_path, metadata_path)
        .map_err(|error| error.to_string())?;
    crate::export_files::save_pair(
        inspection,
        &pending.csv,
        &pending.metadata,
        crate::export_files::OverwriteAuthorization::Allow,
    )
    .map_err(|error| error.to_string())
}

impl DvhExportSnapshot {
    fn new(metadata: DvhBatchMetadata, curves: Vec<DvhCurve>) -> Self {
        let rois = curves
            .iter()
            .map(|curve| DvhExportRoi {
                name: curve.name.clone(),
                struct_uid: curve.id.struct_uid.clone(),
                number: curve.id.number,
                color: curve.color,
                masked_voxels: curve.coverage.masked_voxels,
                sampled_voxels: curve.coverage.sampled_voxels,
            })
            .collect();
        Self {
            metadata,
            curves,
            rois,
        }
    }

    fn serialize(&self) -> Result<PendingExport, String> {
        let manifest = DvhExportManifest {
            schema_version: 2,
            request_generation: self.metadata.generation,
            request_revision: self.metadata.revision,
            dose_step_gy: self.metadata.dose_step,
            dose_unit: "Gy",
            volume_unit: "cm3",
            statistics_semantics: "rtview-core binned DVH statistics; volume reflects valid dose samples",
            coverage_semantics: "masked_voxels counts CT voxels inside the ROI contour mask; sampled_voxels counts those with a complete dose-grid neighborhood that contribute DVH volume",
            roi_name_semantics: "CSV formula-leading names are prefixed with an apostrophe; rois.name preserves the original ROI name",
            ct_series_uid: &self.metadata.ct_series_uid,
            rtstruct_uid: &self.metadata.struct_uid,
            rtplan_uid: &self.metadata.plan_uid,
            rtdose_uid: self.metadata.dose_uid.as_deref(),
            dose_disabled: self.metadata.dose_disabled,
            rois: &self.rois,
        };
        let csv = export_csv(&self.curves);
        let metadata = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
        Ok(PendingExport { csv, metadata })
    }
}

/// SFRT 后台生成结果：轮廓及提交时的目标 ROI 名（用于 ROI 命名）。
struct SfrtUiResult {
    base_name: String,
    result: SfRtResult,
}

#[derive(Clone, Copy)]
enum TaskKind {
    Load,
    Slice(usize),
    Wash(usize),
    Projection,
    Dvh,
    Sfrt,
}

impl TaskKind {
    fn lane(self) -> usize {
        match self {
            Self::Load => 0,
            Self::Slice(axis) => axis + 1,
            Self::Wash(axis) => axis + 7,
            Self::Projection => 4,
            Self::Dvh => 5,
            Self::Sfrt => 10,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Load => "加载",
            Self::Slice(_) => "切片",
            Self::Wash(_) => "色洗",
            Self::Projection => "投影",
            Self::Dvh => "DVH",
            Self::Sfrt => "SFRT",
        }
    }
}

#[derive(Clone, Copy)]
enum TaskFailure {
    Panicked,
    Rejected,
}

impl TaskFailure {
    fn outcome(self) -> Outcome {
        match self {
            Self::Panicked => Outcome::Panicked,
            Self::Rejected => Outcome::Rejected,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Panicked => "后台任务异常，请重试",
            Self::Rejected => "后台任务未被接收，请重试",
        }
    }
}

fn submit_guarded(
    pool: &CpuPool,
    lane: usize,
    trace: RequestTrace,
    sender: async_channel::Sender<Event>,
    panic_event: Event,
    action: impl FnOnce() + Send + 'static,
) -> bool {
    pool.submit_traced(lane, trace.clone(), move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)).is_err() {
            trace.mark(Stage::WorkerPanic);
            trace.finish(Outcome::Panicked);
            send_result(&sender, panic_event);
        }
    })
}

fn submit_export_job(
    pool: &CpuPool,
    trace: RequestTrace,
    sender: async_channel::Sender<Event>,
    action: impl FnOnce() + Send + 'static,
) -> bool {
    pool.submit_durable_traced(6, trace.clone(), move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)).is_err() {
            trace.mark(Stage::WorkerPanic);
            trace.finish(Outcome::Panicked);
            send_result(
                &sender,
                Event::Exported(trace, Err(TaskFailure::Panicked.message().into())),
            );
        }
    })
}

enum Event {
    TaskFailed(TaskKind, RequestTicket, TaskFailure),
    Loaded(RequestTicket, Result<Loaded, CoreError>),
    Slice(
        usize,
        RequestTicket,
        Result<Arc<SliceFrame>, CoreError>,
        u128,
    ),
    Wash(usize, RequestTicket, Result<Arc<WashFrame>, CoreError>),
    Projection(RequestTicket, Result<ProjectionResult, CoreError>),
    /// 第三字段为曲线提交时的数据版本（content_revision），用于落地过期校验（P4-2）。
    Curve(RequestTicket, DvhCurve, String),
    DvhDone(RequestTicket, Result<(), CoreError>, u128),
    /// SFRT 生成结果；第三字段为提交时的数据版本，用于落地过期校验。
    SfrtDone(RequestTicket, Result<SfrtUiResult, CoreError>, String),
    Exported(RequestTrace, Result<PathBuf, Message>),
    ExportRecovered(RequestTrace, Result<String, Message>),
}

fn send_result(sender: &async_channel::Sender<Event>, event: Event) {
    let trace = match &event {
        Event::TaskFailed(_, ticket, _)
        | Event::Loaded(ticket, _)
        | Event::Slice(_, ticket, _, _)
        | Event::Wash(_, ticket, _)
        | Event::Projection(ticket, _)
        | Event::Curve(ticket, _, _)
        | Event::DvhDone(ticket, _, _)
        | Event::SfrtDone(ticket, _, _) => ticket.trace.clone(),
        Event::Exported(trace, _) | Event::ExportRecovered(trace, _) => trace.clone(),
    };
    if sender.send_blocking(event).is_err() {
        trace.mark(Stage::ResultDropped);
        trace.finish(Outcome::Abandoned);
    }
}

fn result_outcome<T>(result: &Result<T, CoreError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Committed,
        Err(CoreError::Cancelled) => Outcome::Cancelled,
        Err(_) => Outcome::Failed,
    }
}

pub struct Desktop {
    lang: Lang,
    focus: FocusHandle,
    window: AnyWindowHandle,
    pool: CpuPool,
    requests: RequestTracker,
    tx: async_channel::Sender<Event>,
    /// P0：偏好防抖落盘的后台写入线程；测试构建为 None（save_prefs 不写盘）。
    prefs_writer: Option<PrefsWriter>,
    _subscriptions: Vec<Subscription>,
    color_subscriptions: Vec<Subscription>,
    session: Option<Arc<Mutex<StudySession>>>,
    data: Option<Arc<DicomData>>,
    objects: Vec<RtObjectInfo>,
    selection: RtSelection,
    rois: Vec<RoiView>,
    /// SFRT 模块：目标 ROI（None 时跟随树选择/首个 ROI）、算法、body/rings 开关与生成中标记。
    sfrt_roi: Option<RoiId>,
    sfrt_algorithm: SfRtAlgorithm,
    sfrt_body: bool,
    sfrt_rings: bool,
    sfrt_generating: bool,
    /// 本会话 SFRT 生成的 ROI id（按生成顺序；模块末尾结果列表展示，删除后清理）。
    sfrt_roi_ids: Vec<RoiId>,
    sfrt_inputs: [Entity<InputState>; 9],
    doses: IsodoseLevels,
    dose_inputs: [Entity<InputState>; 7],
    dose_display_key: Option<(bool, u32, [u32; 7])>,
    wash_opacity: f32,
    wash_slider: Entity<SliderState>,
    wash_frames: [Option<Arc<WashFrame>>; 3],
    requested_washes: [Option<WashKey>; 3],
    workspace: WorkspaceState,
    compact_layout: bool,
    viewer_demand: ([bool; 3], bool),
    sidebar_width: f32,
    inspector_width: f32,
    dose_split: Entity<ResizableState>,
    dose_stack: Entity<ResizableState>,
    analysis_split: Entity<ResizableState>,
    stats_scroll: ScrollHandle,
    /// ROI 列表滚动区（虚拟化：仅渲染可见行）。
    roi_scroll: ScrollHandle,
    /// UI 元素树规模快照（ROI 总数/已渲染、数据树节点数）；仅性能诊断，纯数字。
    last_tree_metrics: Option<(usize, usize, usize)>,
    tree_metrics_enabled: bool,
    dvh_selected_first: bool,
    dvh_name_sort: DvhNameSort,
    analysis_wide: Rc<Cell<bool>>,
    quad_rows: Entity<ResizableState>,
    quad_top: Entity<ResizableState>,
    quad_bottom: Entity<ResizableState>,
    tool: Tool,
    center: f32,
    width: f32,
    center_input: Entity<InputState>,
    width_input: Entity<InputState>,
    step_input: Entity<InputState>,
    voxel: [usize; 3],
    slice_sliders: [Entity<SliderState>; 3],
    views: [ViewTransform; 3],
    /// 切片画布独立子实体（方向 2）：切片/色洗 commit 只通知它们，
    /// Desktop 主树经 splice 从上一帧复用，避免全树重布局。
    slice_views: [Entity<slice_view::SliceView>; 3],
    frames: [Option<Arc<SliceFrame>>; 3],
    requested_frames: [Option<ImageKey>; 3],
    slice_status: [SliceStatus; 3],
    frame_traces: [RequestTrace; 3],
    painted_frames: Rc<RefCell<[Option<PaintedSlice>; 3]>>,
    overlay_screen_cache: Rc<RefCell<[Option<OverlayScreenCache>; 3]>>,
    paint_revisions: [Rc<Cell<u64>>; 3],
    cache: Arc<Mutex<SliceCache>>,
    meshes: Vec<(RoiId, Arc<Wireframe>)>,
    mesh_bounds: HashMap<RoiId, BoundingBox>,
    bbox: Option<BoundingBox>,
    camera: Camera,
    wire_bounds: [f32; 4],
    projected: Vec<Projected>,
    selected_roi: Option<RoiId>,
    roi_explorer: RoiExplorer,
    module_prefs: ModulePrefs,
    display_collapsed: HashSet<String>,
    tree_model: crate::display_tree::TreeModel,
    /// 树键盘焦点节点的 key（不含 `data:` 前缀）；None 表示树未聚焦。
    tree_focus: Option<String>,
    /// 数据树容器焦点句柄；`rtview-tree` 键上下文由此激活。
    tree_handle: FocusHandle,
    roi_search: Entity<InputState>,
    /// 正在重命名的 ROI（左栏行内编辑）；None 表示无重命名进行中。
    roi_renaming: Option<RoiId>,
    roi_rename_input: Entity<InputState>,
    spatial_focus: Option<SpatialFocus>,
    spatial_error: Option<&'static str>,
    cursor_patient: Option<[f64; 3]>,
    plot_settings: PlotSettings,
    curves: Vec<DvhCurve>,
    dvh_metadata: Option<DvhBatchMetadata>,
    dvh_batch_ids: Vec<RoiId>,
    dvh_batch_state: &'static str,
    dvh_cache: RefCell<DvhCache>,
    plot_bounds: [f32; 4],
    tracker: Option<plot::NearestPoint>,
    last_pointer: Option<[f32; 2]>,
    loading: bool,
    /// P4-1：导入队列——加载期间确认的目录，当前加载结束后按序处理。
    pending_loads: Vec<String>,
    /// P4-3：多患者列表与当前患者下标；session/data 仍是当前患者的派生状态。
    patients: Vec<PatientEntry>,
    current: Option<usize>,
    computing_dvh: bool,
    /// DVH 曲线流最近一次渲染通知时刻；批量计算期间按 ≤10Hz 节流。
    last_curve_notify: Option<Instant>,
    exporting: bool,
    uploaded_images: Rc<RefCell<HashMap<ImageId, UploadedImage>>>,
    image_draw_epoch: Rc<Cell<u64>>,
    #[cfg(test)]
    fail_next_upload: Rc<Cell<bool>>,
    status: Message,
    stats_window: Option<AnyWindowHandle>,
}

fn loaded(
    session: StudySession,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Loaded, CoreError> {
    let snapshot = session.snapshot();
    let objects = session.rt_objects().to_vec();
    if cancel.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    Ok(Loaded {
        session: Arc::new(Mutex::new(session)),
        snapshot,
        objects,
        dose_disabled: false,
    })
}

/// P4-3：判断两个会话是否指向同一底层 store（同一患者/重复导入），用于患者列表就地更新。
fn same_session_store(
    old: Option<&Arc<Mutex<StudySession>>>,
    next: &Arc<Mutex<StudySession>>,
) -> bool {
    let Some(old) = old else {
        return false;
    };
    if Arc::ptr_eq(old, next) {
        return true;
    }
    old.lock()
        .ok()
        .zip(next.lock().ok())
        .is_some_and(|(old, next)| Arc::ptr_eq(old.store(), next.store()))
}

fn selection_for(current: &RtSelection, modality: &str, uid: Option<String>) -> RtSelection {
    let mut next = current.clone();
    // 已明确取消（Some("")）的字段在选择其他对象时保持不变，避免引用链重新带出。
    match modality {
        "RTSTRUCT" => next.struct_uid = uid,
        "RTPLAN" => {
            if next.struct_uid.as_deref() != Some("") {
                next.struct_uid = None;
            }
            next.plan_uid = uid;
        }
        "RTDOSE" => {
            if next.struct_uid.as_deref() != Some("") {
                next.struct_uid = None;
            }
            if next.plan_uid.as_deref() != Some("") {
                next.plan_uid = None;
            }
            next.dose_uid = uid;
        }
        _ => {}
    }
    next
}

/// 取消选择：对应字段置为 Some("")（明确不加载），其余保持当前选择。
fn unselection_for(current: &RtSelection, modality: &str) -> RtSelection {
    let mut next = current.clone();
    match modality {
        "RTSTRUCT" => next.struct_uid = Some(String::new()),
        "RTPLAN" => next.plan_uid = Some(String::new()),
        "RTDOSE" => next.dose_uid = Some(String::new()),
        _ => {}
    }
    next
}

fn resolved_selection(data: &DicomData, dose_disabled: bool) -> RtSelection {
    // 快照空 uid 表示该对象当前明确不加载（取消选择），保留 Some("") 语义。
    let uid = |value: &str| Some(value.to_owned());
    RtSelection {
        struct_uid: uid(&data.struct_uid),
        plan_uid: uid(&data.plan_uid),
        dose_uid: if dose_disabled {
            Some(String::new())
        } else {
            uid(&data.dose_uid)
        },
    }
}

fn selected_study(
    session: &Arc<Mutex<StudySession>>,
    selection: &RtSelection,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Loaded, CoreError> {
    // 后台只修改共享 CT 的会话副本；取消/失败不会提前提交主窗口的会话。
    let mut next = session
        .lock()
        .map_err(|_| CoreError::Load("会话锁不可用".into()))?
        .clone();
    next.select_rt_with_cancel(selection, cancel)?;
    let mut study = loaded(next, cancel)?;
    study.dose_disabled = selection.dose_uid.as_deref() == Some("");
    Ok(study)
}

impl Desktop {
    fn s(&self) -> &'static Strings {
        strings(self.lang)
    }

    /// 初始化与测试可显式指定语言；只失效本地化树，不读写用户偏好或启动任务。
    pub fn set_initial_language(&mut self, lang: Lang) {
        if self.lang != lang {
            self.tree_model.invalidate();
        }
        self.lang = lang;
    }

    pub fn set_language(&mut self, lang: Lang, cx: &mut Context<Self>) {
        self.set_initial_language(lang);
        cx.notify();
    }

    /// 由 main 注入已落盘的模块开关/展开状态；测试保持默认值。
    pub fn set_initial_module_prefs(&mut self, prefs: ModulePrefs) {
        self.module_prefs = prefs;
    }

    /// 由 main 注入已落盘的工作区偏好；测试保持默认值。
    pub fn set_initial_workspace_prefs(&mut self, prefs: crate::settings::WorkspacePrefs) {
        self.sidebar_width = prefs.sidebar_width;
        self.inspector_width = prefs.inspector_width;
        self.workspace.sidebar_open = prefs.sidebar_open;
        self.workspace.inspector_open = prefs.inspector_open;
        self.workspace.set_dose_orientation(prefs.dose_orientation);
        self.workspace.set_dose_image_mode(prefs.dose_image_mode);
        self.workspace.set_analysis_mode(prefs.analysis_mode);
        self.dvh_name_sort = DvhNameSort::from_key(&prefs.dvh_sort);
    }

    /// 全量落盘当前偏好（语言、模块、工作区）；经后台线程防抖写入，测试不写用户目录。
    /// 写入失败仅输出到 stderr（后台化后不再占用状态栏）。
    fn save_prefs(&mut self) {
        if cfg!(test) {
            return;
        }
        let Some(writer) = &self.prefs_writer else {
            return;
        };
        writer.save(crate::settings::Preferences {
            lang: self.lang,
            modules: self.module_prefs.clone(),
            workspace: crate::settings::WorkspacePrefs {
                sidebar_width: self.sidebar_width,
                inspector_width: self.inspector_width,
                sidebar_open: self.workspace.sidebar_open,
                inspector_open: self.workspace.inspector_open,
                dose_orientation: self.workspace.dose_orientation,
                dose_image_mode: self.workspace.dose_image_mode,
                analysis_mode: self.workspace.analysis_mode,
                dvh_sort: self.dvh_name_sort.key().to_string(),
            },
        });
    }

    /// 打开指定模块并展开其区段；紧凑窗口下切到检查器面板。
    pub fn reveal_module(&mut self, module: Module, cx: &mut Context<Self>) {
        self.module_prefs.enabled.insert(module);
        self.module_prefs.open.insert(module);
        if self.compact_layout {
            self.workspace.compact_panel = Some(CompactPanel::Inspector);
        } else if !self.workspace.inspector_open {
            self.workspace.inspector_open = true;
        }
        self.save_prefs();
        cx.notify();
    }

    pub fn toggle_module_enabled(&mut self, module: Module, cx: &mut Context<Self>) {
        if self.module_prefs.enabled.remove(&module) {
            self.module_prefs.open.remove(&module);
        } else {
            self.module_prefs.enabled.insert(module);
        }
        self.save_prefs();
        cx.notify();
    }

    /// 菜单与快捷键入口：已启用则停用；未启用则启用并展开定位（勾选语义）。
    pub fn toggle_module_from_menu(&mut self, module: Module, cx: &mut Context<Self>) {
        if self.module_prefs.is_enabled(module) {
            self.toggle_module_enabled(module, cx);
        } else {
            self.reveal_module(module, cx);
        }
    }

    pub fn toggle_module_open(&mut self, module: Module, cx: &mut Context<Self>) {
        if !self.module_prefs.open.remove(&module) {
            self.module_prefs.open.insert(module);
        }
        self.save_prefs();
        cx.notify();
    }

    /// 模块联动关注集：展开的模块声明的当前焦点 ROI，视图据此加粗轮廓。
    fn focused_rois(&self) -> Vec<RoiId> {
        let mut focused = HashSet::new();
        if self.module_prefs.focus_source(Module::Dvh)
            || self.module_prefs.focus_source(Module::Spatial)
        {
            if let Some(id) = &self.selected_roi {
                focused.insert(id.clone());
            }
        }
        focused.into_iter().collect()
    }

    pub fn menu_state(&self) -> crate::menus::MenuState {
        let selected = self.selected_roi.as_ref().is_some_and(|id| {
            self.rois.iter().any(|roi| roi.id == *id && roi.visible[1])
                && self.mesh_bounds.contains_key(id)
        });
        crate::menus::MenuState {
            lang: self.lang,
            loaded: self.data.is_some() && !self.loading,
            closable: self.data.is_some() || self.loading,
            fit_all: !self.loading && self.visible_bbox().is_some(),
            fit_selected: !self.loading && selected,
            cancellable: self.requests.has_pending(),
            mode: self.workspace.layout,
            tab: self.workspace.tab,
            dose_orientation: self.workspace.dose_orientation,
            dose_image_mode: self.workspace.dose_image_mode,
            compact: self.compact_layout,
            sidebar_open: if self.compact_layout {
                self.workspace.compact_panel == Some(CompactPanel::Sidebar)
            } else {
                self.workspace.sidebar_open
            },
            inspector_open: if self.compact_layout {
                self.workspace.compact_panel == Some(CompactPanel::Inspector)
            } else {
                self.workspace.inspector_open
            },
            restorable: self.workspace.maximized.is_some()
                || self.workspace.analysis_maximized.is_some(),
            modules: std::array::from_fn(|index| self.module_prefs.is_enabled(Module::ALL[index])),
        }
    }

    pub fn menu_command(
        &mut self,
        command: crate::menus::MenuCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::menus::MenuCommand;
        let state = self.menu_state();
        match command {
            MenuCommand::Import => self.import(cx),
            MenuCommand::ClosePatient if state.closable => self.close_patient(window, cx),
            MenuCommand::WorkspaceStructures
            | MenuCommand::WorkspaceDose
            | MenuCommand::WorkspaceThreeD
            | MenuCommand::WorkspaceSfrt => {
                self.workspace.select(match command {
                    MenuCommand::WorkspaceStructures => WorkspaceTab::Structures,
                    MenuCommand::WorkspaceDose => WorkspaceTab::Dose,
                    MenuCommand::WorkspaceThreeD => WorkspaceTab::ThreeD,
                    _ => WorkspaceTab::Sfrt,
                });
                self.cursor_patient = None;
                self.tracker = None;
                self.save_prefs();
            }
            MenuCommand::View2D
            | MenuCommand::View2DRow
            | MenuCommand::View2DSingle
            | MenuCommand::View3D
            | MenuCommand::ViewDvh
            | MenuCommand::ViewDoseDvh => {
                self.workspace.set_layout(match command {
                    MenuCommand::View2D => Mode::ImageStack,
                    MenuCommand::View2DRow => Mode::ImageRow,
                    MenuCommand::View2DSingle => Mode::ImageSingle,
                    MenuCommand::View3D => Mode::Wireframe,
                    MenuCommand::ViewDvh => Mode::Dvh,
                    _ => Mode::DoseDvh,
                });
                self.tracker = None;
                self.save_prefs();
            }
            MenuCommand::DoseVertical | MenuCommand::DoseHorizontal
                if state.mode == Mode::DoseDvh =>
            {
                let compact = WorkspaceState::is_compact(window.viewport_size().width.into());
                if compact && command == MenuCommand::DoseHorizontal {
                    return;
                }
                self.workspace
                    .set_dose_orientation(if command == MenuCommand::DoseVertical {
                        DoseOrientation::Vertical
                    } else {
                        DoseOrientation::Horizontal
                    });
                self.tracker = None;
                self.save_prefs();
            }
            MenuCommand::DoseAxial | MenuCommand::DoseThreeView if state.mode == Mode::DoseDvh => {
                self.workspace
                    .set_dose_image_mode(if command == MenuCommand::DoseAxial {
                        DoseImageMode::Axial
                    } else {
                        DoseImageMode::ThreeView
                    });
                self.tracker = None;
                self.save_prefs();
            }
            MenuCommand::ToggleSidebar | MenuCommand::ToggleInspector => {
                let panel = if command == MenuCommand::ToggleSidebar {
                    CompactPanel::Sidebar
                } else {
                    CompactPanel::Inspector
                };
                let compact = WorkspaceState::is_compact(window.viewport_size().width.into());
                self.workspace.toggle_panel(panel, compact);
                self.save_prefs();
            }
            MenuCommand::RestoreLayout if state.restorable => {
                self.workspace.maximized = None;
                self.workspace.analysis_maximized = None;
                self.tracker = None;
            }
            MenuCommand::ResetLayout => {
                self.workspace.reset_layout();
                for (split, ratio) in [
                    (&self.dose_stack, 0.65),
                    (&self.dose_split, 0.5),
                    (&self.analysis_split, 0.5),
                    (&self.quad_rows, 0.5),
                    (&self.quad_top, 0.5),
                    (&self.quad_bottom, 0.5),
                ] {
                    split.update(cx, |split, cx| {
                        split.resize_panel(0, split.container_size() * ratio, window, cx);
                    });
                }
                self.tracker = None;
                self.save_prefs();
            }
            MenuCommand::Reset if state.loaded => {
                self.views.iter_mut().for_each(ViewTransform::reset);
                self.camera.reset();
                self.request_projection();
            }
            MenuCommand::FitAll if state.fit_all => self.fit_wireframe(false, cx),
            MenuCommand::FitSelected if state.fit_selected => self.fit_wireframe(true, cx),
            MenuCommand::CancelTasks if state.cancellable => self.cancel(cx),
            MenuCommand::Chinese | MenuCommand::English => {
                let lang = if matches!(command, MenuCommand::Chinese) {
                    Lang::Cn
                } else {
                    Lang::En
                };
                self.set_language(lang, cx);
                if let Err(error) = crate::settings::save(lang) {
                    self.status = Message::new(
                        format!("保存语言配置失败: {error}"),
                        format!("Failed to save language settings: {error}"),
                    );
                }
            }
            MenuCommand::RevealModule(module) => self.reveal_module(module, cx),
            _ => return,
        }
        cx.notify();
    }

    fn close_patient(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // P4-3：多患者时关闭当前患者并切换相邻项；单患者或加载中仍全清。
        if !self.loading {
            if let Some(index) = self.current {
                if self.patients.len() > 1 {
                    self.patients.remove(index);
                    self.current = None;
                    let next = index.min(self.patients.len() - 1);
                    self.switch_patient(next, cx);
                    self.status = Message::new("已关闭患者", "Patient closed");
                    cx.notify();
                    return;
                }
            }
        }
        self.current = None;
        self.patients.clear();
        self.invalidate(true);
        // 已运行的旧切片可能继续写其缓存；新研究使用独立实例。
        self.cache = Arc::new(Mutex::new(SliceCache::new()));
        self.session = None;
        self.data = None;
        self.selection = RtSelection::default();
        self.objects.clear();
        self.tree_model.invalidate();
        self.tree_focus = None;
        self.rois.clear();
        self.sfrt_roi_ids.clear();
        self.sfrt_roi = None;
        self.roi_renaming = None;
        self.color_subscriptions.clear();
        self.meshes.clear();
        self.mesh_bounds.clear();
        self.bbox = None;
        self.camera.reset();
        self.wire_bounds = [0.; 4];
        self.selected_roi = None;
        self.roi_explorer = RoiExplorer::default();
        self.roi_search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.display_collapsed.clear();
        self.spatial_focus = None;
        self.spatial_error = None;
        self.voxel = [0; 3];
        self.views = std::array::from_fn(|_| ViewTransform::new([0.; 4], 1., 1., 1., [0.; 2]));
        self.plot_bounds = [0.; 4];
        self.last_pointer = None;
        self.loading = false;
        self.pending_loads.clear();
        let retired: Vec<_> = self
            .uploaded_images
            .borrow_mut()
            .drain()
            .map(|(_, entry)| entry.image)
            .collect();
        window.defer(cx, move |window, _| {
            for image in retired {
                let _ = window.drop_image(image);
            }
        });
        // 保留语言、布局、显示参数与已接纳导出；统计窗观察空研究后自行重绘。
        self.status = Message::new("已关闭患者数据", "Patient closed");
        cx.notify();
    }

    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        demo: bool,
        folder: Option<String>,
    ) -> Self {
        let (tx, rx) = async_channel::bounded(32);
        let center_input = cx.new(|cx| InputState::new(window, cx).default_value("40"));
        let width_input = cx.new(|cx| InputState::new(window, cx).default_value("350"));
        let step_input = cx.new(|cx| InputState::new(window, cx).default_value("0.01"));
        let roi_search = cx.new(|cx| InputState::new(window, cx).default_value(""));
        let roi_rename_input = cx.new(|cx| InputState::new(window, cx).default_value(""));
        let doses = IsodoseLevels::default();
        let dose_inputs = std::array::from_fn(|i| {
            cx.new(|cx| {
                InputState::new(window, cx).default_value(format!("{}", doses.percentages[i]))
            })
        });
        let sfrt_inputs = std::array::from_fn(|i| {
            cx.new(|cx| InputState::new(window, cx).default_value(SFRT_INPUT_DEFAULTS[i]))
        });
        let slice_sliders = std::array::from_fn(|_| cx.new(|_| SliderState::new().max(0.)));
        let wash_slider = cx.new(|_| SliderState::new().max(100.));
        // 方向 2：切片画布子实体。先取 Desktop 自身弱句柄（insert 后可解析），再创建三个子实体。
        let desktop_weak = cx.weak_entity();
        let slice_views = std::array::from_fn(|axis| {
            let desktop_weak = desktop_weak.clone();
            cx.new(|_| slice_view::SliceView {
                axis,
                desktop: desktop_weak,
            })
        });
        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe(&wash_slider, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    this.wash_opacity = (value.end() / 100.).clamp(0., 1.);
                    this.refresh_washes();
                    cx.notify();
                }
            }),
        );
        subscriptions.push(
            cx.subscribe(&roi_search, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    this.roi_explorer.query = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
        );
        for (axis, slider) in slice_sliders.iter().enumerate() {
            subscriptions.push(
                cx.subscribe(slider, move |this, _, event: &SliderEvent, cx| {
                    if let SliderEvent::Change(value) = event {
                        this.set_slice(axis, value.end(), cx);
                    }
                }),
            );
        }
        for (i, input) in dose_inputs.iter().enumerate() {
            subscriptions.push(cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_dose_level(i, cx);
                }
            }));
        }
        subscriptions.push(
            cx.subscribe(&step_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.refresh_selected_dvh(cx);
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        );
        for input in [&center_input, &width_input] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_window(cx);
                }
            }));
        }
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        subscriptions.push(cx.on_app_quit(|this, _| {
            this.requests.cancel_all();
            this.tx.close();
            let done = this.pool.shutdown();
            let trace = this.requests.trace_recorder();
            async move {
                if done.recv().await.is_ok() {
                    trace.seal();
                }
            }
        }));
        subscriptions.push(cx.on_release(|this, cx| {
            let images: Vec<_> = this
                .uploaded_images
                .borrow_mut()
                .drain()
                .map(|(_, entry)| entry.image)
                .collect();
            cx.defer(move |cx| {
                for image in images {
                    cx.drop_image(image, None);
                }
            });
        }));
        let focus = cx.focus_handle();
        let tree_handle = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            focus,
            window: window.window_handle(),
            pool: CpuPool::new(11, default_worker_count()),
            requests: RequestTracker::with_trace(11, TraceRecorder::from_env()),
            tx,
            prefs_writer: if cfg!(test) {
                None
            } else {
                Some(PrefsWriter::spawn())
            },
            _subscriptions: subscriptions,
            color_subscriptions: Vec::new(),
            session: None,
            data: None,
            objects: Vec::new(),
            selection: RtSelection::default(),
            rois: Vec::new(),
            sfrt_roi: None,
            sfrt_algorithm: SfRtAlgorithm::Lattice {
                pattern: LatticePattern::Scp,
                radius: 5.0,
                spacing: 7.5,
                offset: [0.0; 3],
                rotation_deg: [0.0; 3],
                clip: true,
            },
            sfrt_body: true,
            sfrt_rings: false,
            sfrt_generating: false,
            sfrt_roi_ids: Vec::new(),
            sfrt_inputs,
            doses,
            dose_inputs,
            dose_display_key: None,
            wash_opacity: 0.,
            wash_slider,
            wash_frames: std::array::from_fn(|_| None),
            requested_washes: std::array::from_fn(|_| None),
            workspace: WorkspaceState::default(),
            compact_layout: WorkspaceState::is_compact(window.viewport_size().width.into()),
            viewer_demand: ([false; 3], false),
            sidebar_width: crate::settings::SIDEBAR_WIDTH_DEFAULT,
            inspector_width: crate::settings::INSPECTOR_WIDTH_DEFAULT,
            dose_split: cx.new(|_| ResizableState::default()),
            dose_stack: cx.new(|_| ResizableState::default()),
            analysis_split: cx.new(|_| ResizableState::default()),
            stats_scroll: ScrollHandle::new(),
            roi_scroll: ScrollHandle::new(),
            last_tree_metrics: None,
            tree_metrics_enabled: std::env::var_os("RTVIEW_TREE_METRICS").is_some(),
            dvh_selected_first: false,
            dvh_name_sort: DvhNameSort::default(),
            analysis_wide: Rc::new(Cell::new(false)),
            quad_rows: cx.new(|_| ResizableState::default()),
            quad_top: cx.new(|_| ResizableState::default()),
            quad_bottom: cx.new(|_| ResizableState::default()),
            tool: Tool::Select,
            center: 40.,
            width: 350.,
            center_input,
            width_input,
            step_input,
            voxel: [0; 3],
            slice_sliders,
            views: std::array::from_fn(|_| ViewTransform::new([0.; 4], 1., 1., 1., [0.; 2])),
            slice_views,
            frames: std::array::from_fn(|_| None),
            requested_frames: std::array::from_fn(|_| None),
            slice_status: [SliceStatus::Idle; 3],
            frame_traces: std::array::from_fn(|_| RequestTrace::default()),
            painted_frames: Rc::new(RefCell::new(std::array::from_fn(|_| None))),
            overlay_screen_cache: Rc::new(RefCell::new(std::array::from_fn(|_| None))),
            paint_revisions: std::array::from_fn(|_| Rc::new(Cell::new(0))),
            cache: Arc::new(Mutex::new(SliceCache::new())),
            meshes: Vec::new(),
            mesh_bounds: HashMap::new(),
            bbox: None,
            camera: Camera::default(),
            wire_bounds: [0.; 4],
            projected: Vec::new(),
            selected_roi: None,
            roi_explorer: RoiExplorer::default(),
            module_prefs: ModulePrefs::default(),
            lang: Lang::Cn,
            display_collapsed: HashSet::new(),
            tree_model: crate::display_tree::TreeModel::new(),
            tree_focus: None,
            tree_handle,
            roi_search,
            roi_renaming: None,
            roi_rename_input,
            spatial_focus: None,
            spatial_error: None,
            cursor_patient: None,
            plot_settings: PlotSettings {
                relative_volume: true,
                ..Default::default()
            },
            curves: Vec::new(),
            dvh_metadata: None,
            dvh_batch_ids: Vec::new(),
            dvh_batch_state: "未计算",
            dvh_cache: RefCell::new(DvhCache::default()),
            plot_bounds: [0.; 4],
            tracker: None,
            last_pointer: None,
            loading: false,
            pending_loads: Vec::new(),
            patients: Vec::new(),
            current: None,
            computing_dvh: false,
            last_curve_notify: None,
            exporting: false,
            uploaded_images: Rc::new(RefCell::new(HashMap::new())),
            image_draw_epoch: Rc::new(Cell::new(0)),
            #[cfg(test)]
            fail_next_upload: Rc::new(Cell::new(false)),
            status: "导入 DICOM 目录 · 非临床验证软件".into(),
            stats_window: None,
        };
        if demo {
            this.load_demo(cx);
        } else if let Some(folder) = folder {
            this.load_folder(folder, cx);
        }
        this
    }

    fn invalidate(&mut self, clear_cache: bool) {
        self.requests.advance_generation();
        if clear_cache {
            self.cache.lock().unwrap().clear();
        }
        self.cursor_patient = None;
        self.frames = std::array::from_fn(|_| None);
        *self.painted_frames.borrow_mut() = std::array::from_fn(|_| None);
        *self.overlay_screen_cache.borrow_mut() = std::array::from_fn(|_| None);
        for revision in &self.paint_revisions {
            revision.set(revision.get().wrapping_add(1));
        }
        self.wash_frames = std::array::from_fn(|_| None);
        self.requested_washes = std::array::from_fn(|_| None);
        self.requested_frames = std::array::from_fn(|_| None);
        self.slice_status = [SliceStatus::Idle; 3];
        self.frame_traces = std::array::from_fn(|_| RequestTrace::default());
        self.curves.clear();
        self.dvh_metadata = None;
        self.dvh_batch_ids.clear();
        self.dvh_batch_state = "未计算";
        self.dvh_cache.get_mut().curves_reset();
        self.tracker = None;
        self.projected.clear();
        self.computing_dvh = false;
    }

    fn load_demo(&mut self, cx: &mut Context<Self>) {
        self.invalidate(true);
        self.loading = true;
        self.status = "正在加载合成演示（无患者数据）…".into();
        let ticket = self.requests.start(0);
        let tx = self.tx.clone();
        self.submit_task(TaskKind::Load, ticket.clone(), move || {
            let result = loaded(StudySession::demo(), &ticket.cancel);
            ticket.trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Loaded(ticket, result));
        });
        cx.notify();
    }
    fn load_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        self.invalidate(true);
        self.loading = true;
        self.status = "正在解析 DICOM 目录…".into();
        let ticket = self.requests.start(0);
        let tx = self.tx.clone();
        self.submit_task(TaskKind::Load, ticket.clone(), move || {
            let result = StudySession::load_with_cancel(&folder, &ticket.cancel)
                .and_then(|session| loaded(session, &ticket.cancel));
            ticket.trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Loaded(ticket, result));
        });
        cx.notify();
    }
    /// P4-1 导入确认入口：加载中入队（串行，当前加载结束后按序处理），否则立即开始。
    fn request_load(&mut self, folder: String, cx: &mut Context<Self>) {
        if self.loading {
            self.pending_loads.push(folder);
            let count = self.pending_loads.len();
            self.status = Message::new(
                format!("导入已排队（{} 个等待）", count),
                format!("Import queued ({} pending)", count),
            );
        } else {
            self.load_folder(folder, cx);
        }
        cx.notify();
    }

    /// 取出队列中的下一个导入；队列为空返回 None。
    fn dequeue_load(&mut self) -> Option<String> {
        if self.pending_loads.is_empty() {
            None
        } else {
            Some(self.pending_loads.remove(0))
        }
    }

    /// P4-2：结果携带的数据版本（Slice/Wash 帧与 DVH 曲线在提交时携带）。
    fn result_revision<'a>(&self, event: &'a Event) -> Option<&'a str> {
        match event {
            Event::Slice(_, _, Ok(frame), _) => Some(frame.key.data_revision.as_str()),
            Event::Wash(_, _, Ok(frame)) => Some(frame.key.data_revision.as_str()),
            Event::Curve(_, _, revision) => Some(revision.as_str()),
            Event::SfrtDone(_, Ok(_), revision) => Some(revision.as_str()),
            _ => None,
        }
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.s().text("选择 DICOM 目录").into()),
        });
        cx.spawn(async move |this, cx| match paths.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.first() {
                    let folder = path.to_string_lossy().into_owned();
                    let _ = this.update(cx, |this, cx| this.request_load(folder, cx));
                }
            }
            Ok(Ok(None)) => {}
            other => {
                let _ = this.update(cx, |this, cx| {
                    this.status = Message::failure("folder_failed", format!("{:?}", other));
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn select_rt(&mut self, modality: &str, uid: Option<String>, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let selection = selection_for(&self.selection, modality, uid);
        self.invalidate(false);
        self.loading = true;
        self.status = "正在切换 RT 对象（复用影像体积）…".into();
        let ticket = self.requests.start(0);
        let tx = self.tx.clone();
        self.submit_task(TaskKind::Load, ticket.clone(), move || {
            let result = selected_study(&session, &selection, &ticket.cancel);
            ticket.trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Loaded(ticket, result));
        });
        cx.notify();
    }

    /// 取消选择：对应 RT 对象从工作区移除（明确不加载），其余对象保持当前选择。
    fn unselect_rt(&mut self, modality: &str, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let selection = unselection_for(&self.selection, modality);
        self.invalidate(false);
        self.loading = true;
        self.status = "正在取消 RT 对象（复用影像体积）…".into();
        let ticket = self.requests.start(0);
        let tx = self.tx.clone();
        self.submit_task(TaskKind::Load, ticket.clone(), move || {
            let result = selected_study(&session, &selection, &ticket.cancel);
            ticket.trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Loaded(ticket, result));
        });
        cx.notify();
    }

    fn submit_task(
        &mut self,
        kind: TaskKind,
        ticket: RequestTicket,
        action: impl FnOnce() + Send + 'static,
    ) {
        if !submit_guarded(
            &self.pool,
            kind.lane(),
            ticket.trace.clone(),
            self.tx.clone(),
            Event::TaskFailed(kind, ticket.clone(), TaskFailure::Panicked),
            action,
        ) {
            self.task_failed(kind, &ticket, TaskFailure::Rejected);
        }
    }

    fn task_failed(&mut self, kind: TaskKind, ticket: &RequestTicket, failure: TaskFailure) {
        if !self.requests.is_current(kind.lane(), ticket) {
            return;
        }
        self.requests.detach_trace(kind.lane(), ticket);
        match kind {
            TaskKind::Load => self.loading = false,
            TaskKind::Slice(axis) => self.slice_status[axis] = SliceStatus::Failed,
            TaskKind::Wash(axis) => self.requested_washes[axis] = None,
            TaskKind::Projection => self.projected.clear(),
            TaskKind::Dvh => {
                self.dvh_batch_state = "失败";
                self.computing_dvh = false;
                self.curves.clear();
                self.dvh_metadata = None;
                self.dvh_cache.get_mut().curves_reset();
                self.tracker = None;
            }
            TaskKind::Sfrt => self.sfrt_generating = false,
        }
        self.status = Message::task_failed(kind.label(), failure.message());
    }

    fn observe_result(
        &mut self,
        lane: usize,
        ticket: &RequestTicket,
        outcome: Option<Outcome>,
    ) -> (RequestTrace, Option<Outcome>) {
        if self.requests.is_current(lane, ticket) {
            if outcome.is_some() {
                self.requests.detach_trace(lane, ticket);
            }
        } else {
            ticket.trace.mark(Stage::StaleResult);
            ticket.trace.finish(Outcome::Stale);
        }
        (ticket.trace.clone(), outcome)
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        // P4-2 数据版本过期：长任务结果（切片/色洗/DVH 曲线）携带提交时的数据版本，
        // 与当前数据（研究切换/RT 对象切换/患者关闭）不一致即视为过期，静默丢弃。
        if let Some(revision) = self.result_revision(&event) {
            if !self
                .data
                .as_ref()
                .is_some_and(|data| data.content_revision == revision)
            {
                match &event {
                    Event::Slice(_, ticket, _, _)
                    | Event::Wash(_, ticket, _)
                    | Event::Curve(ticket, _, _)
                    | Event::SfrtDone(ticket, _, _) => {
                        ticket.trace.mark(Stage::StaleResult);
                        ticket.trace.finish(Outcome::Stale);
                    }
                    _ => {}
                }
                cx.notify();
                return;
            }
        }
        let (trace, outcome) = match &event {
            Event::TaskFailed(kind, ticket, failure) => {
                self.observe_result(kind.lane(), ticket, Some(failure.outcome()))
            }
            Event::Loaded(ticket, result) => {
                self.observe_result(0, ticket, Some(result_outcome(result)))
            }
            Event::Slice(axis, ticket, result, _) => {
                self.observe_result(axis + 1, ticket, Some(result_outcome(result)))
            }
            Event::Wash(axis, ticket, result) => {
                self.observe_result(axis + 7, ticket, Some(result_outcome(result)))
            }
            Event::Projection(ticket, result) => {
                self.observe_result(4, ticket, Some(result_outcome(result)))
            }
            Event::Curve(ticket, _, _) => self.observe_result(5, ticket, None),
            Event::DvhDone(ticket, result, _) => {
                self.observe_result(5, ticket, Some(result_outcome(result)))
            }
            Event::SfrtDone(ticket, result, _) => {
                self.observe_result(10, ticket, Some(result_outcome(result)))
            }
            Event::ExportRecovered(trace, result) => (
                trace.clone(),
                Some(if result.is_ok() {
                    Outcome::Committed
                } else {
                    Outcome::Failed
                }),
            ),
            Event::Exported(trace, result) => (
                trace.clone(),
                Some(if result.is_ok() {
                    Outcome::Committed
                } else {
                    Outcome::Failed
                }),
            ),
        };
        let mut suppress_curve_notify = false;
        // 方向 2：Slice/Wash 事件改为只通知对应画布子实体；None 表示仍通知 Desktop。
        let mut slice_view_notify: Option<usize> = None;
        match event {
            Event::ExportRecovered(_, result) => {
                self.exporting = false;
                self.status = match result {
                    Ok(message) => message.into(),
                    Err(error) => Message::wrap("recovery_failed", error),
                };
            }
            Event::TaskFailed(kind, ticket, failure)
                if self.requests.is_current(kind.lane(), &ticket) =>
            {
                self.task_failed(kind, &ticket, failure);
                if matches!(kind, TaskKind::Load) {
                    // P4-1：加载被拒绝/异常时继续处理队列中的下一个导入。
                    if let Some(next) = self.dequeue_load() {
                        self.load_folder(next, cx);
                    } else if matches!(failure, TaskFailure::Panicked) {
                        self.request_slices();
                        self.request_projection();
                    }
                }
            }
            Event::Loaded(ticket, result) if self.requests.is_current(0, &ticket) => {
                self.loading = false;
                match result {
                    Ok(study) => {
                        // P4-3：同步患者列表条目后应用加载结果；队列非空时跳过当前研究的切片/线框请求。
                        self.sync_patient_entry(&study);
                        let queue_pending = !self.pending_loads.is_empty();
                        self.apply_loaded(study, !queue_pending, cx);
                        if let Some(next) = self.dequeue_load() {
                            self.load_folder(next, cx);
                        }
                    }
                    Err(error) => {
                        // 用户主动取消不视为失败（cancel() 已设置状态）。
                        if !matches!(error, CoreError::Cancelled) {
                            self.status = Message::failure("load_failed", format!("{}", error));
                        }
                        // P4-1：加载失败/取消后继续处理队列中的下一个导入。
                        if let Some(next) = self.dequeue_load() {
                            self.load_folder(next, cx);
                        } else {
                            self.request_slices();
                            self.request_projection();
                        }
                    }
                }
            }
            Event::Slice(axis, ticket, result, millis)
                if self.requests.is_current(axis + 1, &ticket) =>
            {
                slice_view_notify = Some(axis);
                match result {
                    Ok(frame) => {
                        self.frames[axis] = Some(frame);
                        self.frame_traces[axis] = ticket.trace.clone();
                        self.slice_status[axis] = SliceStatus::Ready;
                        self.request_wash(axis);
                        if !self.loading && !self.computing_dvh {
                            self.status =
                                Message::slice_loaded(axis, self.voxel[AXES[axis]], millis);
                        }
                    }
                    Err(CoreError::Cancelled) => {
                        self.slice_status[axis] = SliceStatus::Cancelled;
                    }
                    Err(e) => {
                        self.slice_status[axis] = SliceStatus::Failed;
                        self.status = Message::failure("slice_failed", format!("{}", e));
                    }
                }
            }
            Event::Wash(axis, ticket, result) if self.requests.is_current(axis + 7, &ticket) => {
                slice_view_notify = Some(axis);
                match result {
                    Ok(frame) if self.requested_washes[axis].as_ref() == Some(&frame.key) => {
                        self.wash_frames[axis] = Some(frame);
                    }
                    Err(error) if !matches!(error, CoreError::Cancelled) => {
                        self.requested_washes[axis] = None;
                        self.status = Message::failure("wash_failed", error.to_string());
                    }
                    _ => {}
                }
            }
            Event::Projection(ticket, result) if self.requests.is_current(4, &ticket) => {
                match result {
                    Ok(result) => {
                        self.bbox = result.bbox;
                        self.mesh_bounds.extend(result.mesh_bounds);
                        for projected in &result.projected {
                            if !self.meshes.iter().any(|(id, _)| *id == projected.id) {
                                self.meshes
                                    .push((projected.id.clone(), projected.mesh.clone()));
                            }
                        }
                        self.projected = result.projected;
                    }
                    Err(CoreError::Cancelled) => {}
                    Err(error) => {
                        self.status = Message::failure("wire_failed", format!("{}", error))
                    }
                }
            }
            Event::Curve(ticket, curve, _) if self.requests.is_current(5, &ticket) => {
                let visible = self
                    .rois
                    .iter()
                    .any(|roi| roi.id == curve.id && roi.visible[2]);
                self.curves.push(curve);
                self.dvh_cache.get_mut().curve_appended(visible);
                if visible {
                    self.tracker = None;
                }
                self.status =
                    Message::formatted("dvh_progress", &[format!("{}", self.curves.len())]);
                // P0：曲线流渲染通知节流（≤10Hz）；状态同步更新不丢，
                // DvhDone/取消/失败仍会 notify，最终渲染不受影响。
                let now = Instant::now();
                if self
                    .last_curve_notify
                    .is_none_or(|last| now.duration_since(last) >= CURVE_NOTIFY_INTERVAL)
                {
                    self.last_curve_notify = Some(now);
                } else {
                    suppress_curve_notify = true;
                }
            }
            Event::DvhDone(ticket, result, millis) if self.requests.is_current(5, &ticket) => {
                self.dvh_batch_state = match &result {
                    Ok(()) => "已完成",
                    Err(CoreError::Cancelled) => "已取消",
                    Err(_) => "失败",
                };
                self.computing_dvh = false;
                let succeeded = result.is_ok();
                self.status = match result {
                    Ok(()) => Message::formatted(
                        "dvh_done",
                        &[format!("{}", self.curves.len()), format!("{}", millis)],
                    ),
                    Err(e) => {
                        self.curves.clear();
                        self.dvh_metadata = None;
                        self.dvh_cache.get_mut().curves_reset();
                        self.tracker = None;
                        Message::failure("dvh_failed", format!("{}", e))
                    }
                };
                // 计算完成自动打开并展开 DVH 模块，便于查看曲线与统计。
                if succeeded {
                    self.reveal_module(Module::Dvh, cx);
                }
            }
            Event::SfrtDone(ticket, result, _) if self.requests.is_current(10, &ticket) => {
                self.sfrt_generating = false;
                match result {
                    Ok(ui) => self.apply_sfrt_result(ui, cx),
                    Err(error) => {
                        self.status = Message::failure("sfrt_failed", error);
                        cx.notify();
                    }
                }
            }
            Event::Exported(_, result) => {
                self.exporting = false;
                self.status = match result {
                    Ok(path) => Message::formatted("export_done", &[format!("{}", path.display())]),
                    Err(e) => Message::wrap("export_failed", e),
                }
            }
            _ => {
                // 过期切片也可能完成了缓存淘汰，需要一次 UI sweep。
                cx.notify();
                return;
            }
        }
        if let Some(outcome) = outcome {
            if matches!(outcome, Outcome::Committed) {
                trace.mark(Stage::Commit);
            }
            trace.finish(outcome);
        } else {
            trace.mark_once(Stage::FirstCurve);
        }
        if suppress_curve_notify {
            return;
        }
        // 方向 2：切片/色洗 commit 只通知对应画布子实体；Desktop 不重渲染，
        // 整树（含侧栏）经 splice 从上一帧复用。其余事件仍通知 Desktop。
        match slice_view_notify {
            Some(axis) => {
                self.slice_views[axis].update(cx, |_, cx| cx.notify());
            }
            None => cx.notify(),
        }
    }

    fn sync_viewer_demand(&mut self, compact: bool) {
        self.compact_layout = compact;
        let demand = self.workspace.visible_viewers(compact);
        if self.viewer_demand == demand {
            return;
        }
        let previous = std::mem::replace(&mut self.viewer_demand, demand);
        for axis in 0..3 {
            if !demand.0[axis] {
                self.requests.cancel(axis + 1);
                self.requests.cancel(axis + 7);
                self.requested_washes[axis] = None;
                self.painted_frames.borrow_mut()[axis] = None;
                self.wash_frames[axis] = None;
                if self.slice_status[axis] == SliceStatus::Pending {
                    self.slice_status[axis] = SliceStatus::Cancelled;
                }
            } else if !previous.0[axis] {
                let current = self.slice_key(axis).is_some_and(|key| {
                    self.requested_frames[axis].as_ref() == Some(&key)
                        && (self.slice_status[axis] == SliceStatus::Pending
                            || self.slice_status[axis] == SliceStatus::Ready
                                && self.frames[axis]
                                    .as_ref()
                                    .is_some_and(|frame| frame.key == key))
                });
                if !current {
                    self.request_slice(axis);
                }
            }
        }
        self.refresh_washes();
        if !demand.1 {
            self.requests.cancel(4);
            self.projected.clear();
            self.wire_bounds = [0.; 4];
        }
    }

    fn request_slices(&mut self) {
        for axis in 0..3 {
            self.request_slice(axis);
        }
    }
    fn slice_key(&self, axis: usize) -> Option<ImageKey> {
        let data = self.data.as_ref()?;
        Some(ImageKey {
            data_revision: data.content_revision.clone(),
            axis,
            index: self.voxel[AXES[axis]],
            center: self.center.to_bits(),
            width: self.width.to_bits(),
            levels: self.doses.percentages_key(),
            visible_rois: self
                .rois
                .iter()
                .filter(|roi| roi.visible[0])
                .map(|roi| roi.id.clone())
                .collect(),
        })
    }

    fn request_slice(&mut self, axis: usize) {
        if self.loading || !self.workspace.visible_viewers(self.compact_layout).0[axis] {
            return;
        }
        let Some(data) = self.data.clone() else {
            return;
        };
        let Some(key) = self.slice_key(axis) else {
            return;
        };
        if self.requested_frames[axis].as_ref() == Some(&key) && self.requests.is_pending(axis + 1)
        {
            return;
        }
        self.cursor_patient = None;
        self.requests.cancel(axis + 7);
        self.requested_washes[axis] = None;
        self.paint_revisions[axis].set(self.paint_revisions[axis].get().wrapping_add(1));
        let ticket = self.requests.start(axis + 1);
        self.requested_frames[axis] = Some(key.clone());
        self.slice_status[axis] = SliceStatus::Pending;
        let cached = {
            let mut cache = self.cache.lock().unwrap();
            let frame = cache.images.get(&key).cloned();
            ticket.trace.mark(if frame.is_some() {
                Stage::ImageHit
            } else {
                Stage::ImageMiss
            });
            cache.trace_bytes(&ticket.trace);
            frame
        };
        if let Some(frame) = cached {
            if let Some(entry) = self.uploaded_images.borrow_mut().get_mut(&frame.image.id) {
                entry.paint_failed = false;
            }
            self.frames[axis] = Some(frame);
            self.frame_traces[axis] = ticket.trace.clone();
            self.slice_status[axis] = SliceStatus::Ready;
            ticket.trace.mark(Stage::Commit);
            ticket.trace.finish(Outcome::Committed);
            self.requests.detach_trace(axis + 1, &ticket);
            self.request_wash(axis);
            return;
        }
        let request = SliceRequest {
            orientation: ORIENTATIONS[axis],
            slice_index: key.index,
            window_center: self.center,
            window_width: self.width,
            visible_rois: key.visible_rois.clone(),
            dose_percentages: self.doses.percentages.to_vec(),
        };
        let cache = self.cache.clone();
        let tx = self.tx.clone();
        self.submit_task(TaskKind::Slice(axis), ticket.clone(), move || {
            let start = Instant::now();
            let result = (|| {
                let geometry_key = (
                    key.data_revision.clone(),
                    axis,
                    key.index,
                    key.levels,
                    key.visible_rois.clone(),
                );
                let cached = {
                    let mut cache = cache.lock().unwrap();
                    let geometry = cache.geometry.get(&geometry_key).cloned();
                    ticket.trace.mark(if geometry.is_some() {
                        Stage::GeometryHit
                    } else {
                        Stage::GeometryMiss
                    });
                    cache.trace_bytes(&ticket.trace);
                    geometry
                };
                let (geometry, gray) = if let Some(geometry) = cached {
                    let gray_request = SliceRequest {
                        visible_rois: vec![],
                        dose_percentages: vec![],
                        ..request
                    };
                    let gray = compute_slice(&data, &gray_request, &ticket.cancel)?.gray;
                    (geometry, Some(gray))
                } else {
                    let geometry = Arc::new(compute_slice(&data, &request, &ticket.cancel)?);
                    (geometry, None)
                };
                if ticket.cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                let gray = gray.as_deref().unwrap_or(&geometry.gray);
                let mut bgra = Vec::with_capacity(gray.len() * 4);
                for &g in gray {
                    bgra.extend_from_slice(&[g, g, g, 255]);
                }
                let buffer =
                    image::RgbaImage::from_raw(geometry.width as u32, geometry.height as u32, bgra)
                        .ok_or_else(|| CoreError::Load("图像尺寸无效".into()))?;
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                let bytes = geometry.gray.len() * 4;
                let plane_bytes = geometry.dose_plane.as_ref().map_or(0, |plane| {
                    plane.values.len() * std::mem::size_of::<f32>() + plane.covered.len()
                });
                let overlay_bytes = geometry.gray.len()
                    + plane_bytes
                    + geometry
                        .roi_contours
                        .iter()
                        .map(|c| c.points.len() * 8)
                        .sum::<usize>()
                    + geometry
                        .dose_contours
                        .iter()
                        .map(|c| c.points.len() * 8)
                        .sum::<usize>();
                let frame = Arc::new(SliceFrame {
                    image,
                    geometry: geometry.clone(),
                    key: key.clone(),
                });
                if ticket.cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                let mut cache = cache.lock().unwrap();
                if ticket.cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                cache.geometry.insert(geometry_key, geometry, overlay_bytes);
                cache
                    .images
                    .insert(key, frame.clone(), bytes.saturating_add(overlay_bytes));
                cache.trace_bytes(&ticket.trace);
                Ok(frame)
            })();
            ticket.trace.mark(Stage::ComputeDone);
            send_result(
                &tx,
                Event::Slice(axis, ticket, result, start.elapsed().as_millis()),
            );
        });
    }
    fn refresh_washes(&mut self) {
        for axis in 0..3 {
            self.request_wash(axis);
        }
    }

    fn request_wash(&mut self, axis: usize) {
        let lane = axis + 7;
        if self.loading
            || self.wash_opacity <= 0.
            || !self.workspace.visible_viewers(self.compact_layout).0[axis]
            || self.slice_status[axis] != SliceStatus::Ready
        {
            self.requests.cancel(lane);
            self.requested_washes[axis] = None;
            return;
        }
        let Some(frame) = self.frames[axis].clone() else {
            return;
        };
        let Some(plane) = frame.geometry.dose_plane.clone() else {
            return;
        };
        let max_dose = self.max_dose();
        if !max_dose.is_finite() || max_dose <= 0. || !self.doses.visible.iter().any(|v| *v) {
            self.requests.cancel(lane);
            self.requested_washes[axis] = None;
            self.wash_frames[axis] = None;
            return;
        }
        if self.requested_frames[axis].as_ref() != Some(&frame.key)
            || frame.key.levels != self.doses.percentages_key()
        {
            return;
        }
        let key = WashKey {
            data_revision: frame.key.data_revision.clone(),
            axis,
            index: frame.key.index,
            levels: frame.key.levels,
            visible: self.doses.visible,
        };
        if self.wash_frames[axis]
            .as_ref()
            .is_some_and(|wash| wash.key == key)
        {
            if self.requested_washes[axis]
                .as_ref()
                .is_some_and(|requested| *requested != key)
            {
                self.requests.cancel(lane);
                self.requested_washes[axis] = None;
            }
            return;
        }
        if self.requested_washes[axis].as_ref() == Some(&key) && self.requests.is_pending(lane) {
            return;
        }
        let ticket = self.requests.start(lane);
        self.requested_washes[axis] = Some(key.clone());
        let cached = self.cache.lock().unwrap().washes.get(&key).cloned();
        if let Some(frame) = cached {
            self.wash_frames[axis] = Some(frame);
            self.requests.detach_trace(lane, &ticket);
            ticket.trace.mark(Stage::Commit);
            ticket.trace.finish(Outcome::Committed);
            return;
        }
        let percentages = self.doses.percentages;
        let cache = self.cache.clone();
        let tx = self.tx.clone();
        self.submit_task(TaskKind::Wash(axis), ticket.clone(), move || {
            let result = (|| {
                let pixels =
                    wash::colorize(&plane, percentages, key.visible, max_dose, &ticket.cancel)?;
                let bytes = pixels.len();
                let buffer =
                    image::RgbaImage::from_raw(plane.width as u32, plane.height as u32, pixels)
                        .ok_or_else(|| CoreError::Load("图像尺寸无效".into()))?;
                let frame = Arc::new(WashFrame {
                    key: key.clone(),
                    image: Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])),
                });
                if ticket.cancel.load(Ordering::Acquire) {
                    return Err(CoreError::Cancelled);
                }
                let mut cache = cache.lock().unwrap();
                if ticket.cancel.load(Ordering::Acquire) {
                    return Err(CoreError::Cancelled);
                }
                cache.washes.insert(key, frame.clone(), bytes);
                Ok(frame)
            })();
            ticket.trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Wash(axis, ticket, result));
        });
    }

    fn apply_window(&mut self, cx: &mut Context<Self>) {
        let values = (
            self.center_input.read(cx).value().parse::<f32>(),
            self.width_input.read(cx).value().parse::<f32>(),
        );
        match values {
            (Ok(c), Ok(w)) if c.is_finite() && w.is_finite() && w > 0. => {
                self.center = c;
                self.width = w;
                self.request_slices();
            }
            _ => self.status = "窗位必须有限，窗宽必须大于 0".into(),
        }
        cx.notify();
    }
    fn set_window(&mut self, c: f32, w: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.center = c;
        self.width = w.max(1.);
        self.center_input.update(cx, |input, cx| {
            input.set_value(format!("{c:.0}"), window, cx)
        });
        self.width_input.update(cx, |input, cx| {
            input.set_value(format!("{:.0}", self.width), window, cx)
        });
        self.request_slices();
        cx.notify();
    }
    fn max_dose(&self) -> f32 {
        self.data.as_ref().map_or(0., |data| data.total_dose)
    }
    fn sync_dose_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let max = self.max_dose();
        let key = (
            self.doses.absolute,
            max.to_bits(),
            self.doses.percentages_key(),
        );
        if self.dose_display_key == Some(key) {
            return;
        }
        for (i, input) in self.dose_inputs.iter().enumerate() {
            let value = self.doses.display_value(i, max).to_string();
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.dose_display_key = Some(key);
    }
    fn apply_dose_level(&mut self, index: usize, cx: &mut Context<Self>) {
        let max = self.max_dose();
        let result = self.dose_inputs[index]
            .read(cx)
            .value()
            .parse::<f32>()
            .map_err(|_| "剂量级别必须是有限非负数")
            .and_then(|value| self.doses.set_display_value(index, value, max));
        match result {
            Ok(()) => {
                self.request_slices();
                self.status = "等剂量级别已更新 · 百分比基于剂量网格最大值，非处方剂量".into();
            }
            Err(error) => self.status = error.into(),
        }
        cx.notify();
    }
    fn compute_dvh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let Some(data) = self.data.clone().filter(|data| data.dose_grid.is_some()) else {
            self.status = "当前未加载剂量".into();
            cx.notify();
            return;
        };
        let Ok(step) = self.step_input.read(cx).value().parse::<f32>() else {
            self.status = "剂量步长必须是正数".into();
            cx.notify();
            return;
        };
        if !step.is_finite() || step <= 0. {
            self.status = "剂量步长必须是有限正数".into();
            cx.notify();
            return;
        }
        let ids: Vec<_> = self
            .rois
            .iter()
            .filter(|r| r.dvh_selected)
            .map(|r| r.id.clone())
            .collect();
        if ids.is_empty() {
            self.status = "请先选择参与计算的 ROI".into();
            cx.notify();
            return;
        }
        let ticket = self.requests.start(5);
        let metadata = DvhBatchMetadata {
            generation: ticket.generation,
            revision: ticket.revision,
            dose_step: step,
            ct_series_uid: data.series_instance_uid.clone(),
            struct_uid: data.struct_uid.clone(),
            plan_uid: data.plan_uid.clone(),
            dose_uid: (!data.dose_uid.is_empty()).then(|| data.dose_uid.clone()),
            dose_disabled: self.selection.dose_uid.as_deref() == Some(""),
        };
        let tx = self.tx.clone();
        // P4-2：曲线携带批次提交时的数据版本，用于落地过期校验。
        let revision = data.content_revision.clone();
        self.curves.clear();
        self.dvh_metadata = Some(metadata);
        self.dvh_batch_ids = ids.clone();
        self.dvh_batch_state = "计算中";
        self.dvh_cache.get_mut().curves_reset();
        self.last_curve_notify = None;
        self.tracker = None;
        self.computing_dvh = true;
        self.status = "正在计算 DVH…".into();
        self.submit_task(TaskKind::Dvh, ticket.clone(), move || {
            let start = Instant::now();
            let result = compute_dvh(&data, &ids, step, &ticket.cancel, |curve| {
                send_result(&tx, Event::Curve(ticket.clone(), curve, revision.clone()));
            });
            ticket.trace.mark(Stage::ComputeDone);
            send_result(
                &tx,
                Event::DvhDone(ticket, result, start.elapsed().as_millis()),
            );
        });
        cx.notify();
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        // P4-1：取消同时清空导入队列。
        self.pending_loads.clear();
        self.requests.cancel_all();
        if self.computing_dvh {
            self.dvh_batch_state = "已取消";
            self.curves.clear();
            self.dvh_metadata = None;
            self.dvh_cache.get_mut().curves_reset();
            self.tracker = None;
        }
        self.loading = false;
        self.computing_dvh = false;
        self.sfrt_generating = false;
        self.status = "已取消后台任务".into();
        self.request_slices();
        self.request_projection();
        cx.notify();
    }

    /// 状态栏任务指示：导入队列计数、DVH 批次进度条、取消按钮（P4-1）。
    fn task_indicators(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut indicators = div().flex().items_center().gap_2();
        if !self.pending_loads.is_empty() {
            indicators = indicators.child(
                div()
                    .id("load-queue")
                    .text_color(rgb(0x8fa3bf))
                    .child(format!("⏳ 已排队 {}", self.pending_loads.len())),
            );
        }
        if self.computing_dvh && !self.dvh_batch_ids.is_empty() {
            let fraction =
                (self.curves.len() as f32 / self.dvh_batch_ids.len() as f32).clamp(0., 1.);
            indicators = indicators.child(
                div()
                    .id("dvh-progress")
                    .w(px(56.))
                    .h_1()
                    .bg(rgb(0x3a4656))
                    .child(div().h_1().w(px(56. * fraction)).bg(rgb(0x4f8ef7))),
            );
        }
        if self.loading || !self.pending_loads.is_empty() || self.computing_dvh {
            indicators = indicators.child(
                button("task-cancel", self.s().text("取消"), false)
                    .tooltip(self.s().text("取消后台任务并清空导入队列"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            );
        }
        indicators
    }

    /// P4-3：将成功加载的研究应用到当前患者视图；request_viewers 为 false 时跳过切片/线框/DVH 请求。
    fn apply_loaded(&mut self, study: Loaded, request_viewers: bool, cx: &mut Context<Self>) {
        self.invalidate(false);
        let same_store = same_session_store(self.session.as_ref(), &study.session);
        let same_structure = same_store
            && self.data.as_ref().is_some_and(|old| {
                old.struct_uid == study.snapshot.struct_uid
                    && old.rt_content_revisions[0] == study.snapshot.rt_content_revisions[0]
            });
        let previous: HashMap<_, _> = self
            .rois
            .iter()
            .filter(|_| same_structure)
            .map(|r| (r.id.clone(), (r.color, r.visible, r.dvh_selected)))
            .collect();
        self.color_subscriptions.clear();
        self.rois = study
            .snapshot
            .rois
            .iter()
            .map(|roi| {
                let id = study.snapshot.roi_id(roi);
                let (color, visible, dvh_selected) = previous
                    .get(&id)
                    .copied()
                    .unwrap_or((roi.color, [false; 3], false));
                RoiView {
                    id,
                    name: roi.name.clone(),
                    color,
                    visible,
                    dvh_selected,
                    picker: None,
                }
            })
            .collect();
        // 切换患者后旧 SFRT 生成记录失效，仅保留仍存在的 ROI。
        self.sfrt_roi_ids
            .retain(|id| self.rois.iter().any(|roi| &roi.id == id));
        let same_image = self
            .data
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(&old.pixel_data, &study.snapshot.pixel_data));
        if !same_image {
            self.voxel = [
                study.snapshot.width / 2,
                study.snapshot.height / 2,
                study.snapshot.slice_count / 2,
            ];
            self.views.iter_mut().for_each(ViewTransform::reset);
        }
        for (axis, view) in self.views.iter_mut().enumerate() {
            let dims = view_math::view_size(
                ORIENTATIONS[axis],
                [
                    study.snapshot.width,
                    study.snapshot.height,
                    study.snapshot.slice_count,
                ],
            );
            view.image_size = [dims[0] as f32, dims[1] as f32];
        }
        self.selection = resolved_selection(&study.snapshot, study.dose_disabled);
        self.data = Some(study.snapshot);
        self.session = Some(study.session);
        self.objects = study.objects;
        self.tree_model.invalidate();
        // 对象集合不随 RT 选择变化，焦点键通常仍有效；保留焦点使「信息」面板在
        // RD/RP 切换后持续联动，仅当键失效（如切换患者）才清除。
        let focus = self.tree_focus.take();
        if focus
            .as_deref()
            .is_some_and(|key| self.node_info(key).is_some())
        {
            self.tree_focus = focus;
        }
        if !same_structure {
            self.meshes.clear();
            self.mesh_bounds.clear();
            self.bbox = None;
        }
        if !same_store {
            let query = self.roi_explorer.query.clone();
            self.roi_explorer = RoiExplorer::default();
            self.roi_explorer.query = query;
            self.spatial_focus = None;
        }
        let data = self.data.as_ref().unwrap();
        let changed = self.roi_explorer.bind_source(
            &data.ct_content_revision,
            &data.struct_uid,
            data.rt_content_revisions[0].as_deref().unwrap_or(""),
        );
        if changed || !same_store {
            self.display_collapsed.clear();
        }
        if changed
            || self
                .selected_roi
                .as_ref()
                .is_some_and(|id| data.roi(id).is_none())
        {
            self.selected_roi = None;
        }
        self.update_spatial_focus();
        self.camera.reset();
        self.status = "数据已加载 · 三视图滚轮翻片，点击联动十字线".into();
        if request_viewers {
            self.request_slices();
            self.request_projection();
            if self.rois.iter().any(|roi| roi.dvh_selected)
                && self
                    .data
                    .as_ref()
                    .is_some_and(|data| data.dose_grid.is_some())
            {
                self.compute_dvh(cx);
            }
        }
    }

    /// P4-3：同步患者列表条目——同 store 就地更新，异 store 追加新条目并置为当前。
    fn sync_patient_entry(&mut self, study: &Loaded) {
        if same_session_store(self.session.as_ref(), &study.session) {
            if let Some(index) = self.current {
                if let Some(entry) = self.patients.get_mut(index) {
                    entry.session = study.session.clone();
                    entry.snapshot = study.snapshot.clone();
                    entry.objects = study.objects.clone();
                    entry.dose_disabled = study.dose_disabled;
                    return;
                }
            }
        }
        let name = study.snapshot.patient_name.clone();
        self.patients.push(PatientEntry {
            name,
            session: study.session.clone(),
            snapshot: study.snapshot.clone(),
            objects: study.objects.clone(),
            dose_disabled: study.dose_disabled,
        });
        self.current = Some(self.patients.len() - 1);
    }

    /// P4-3：切换到指定下标的患者，从保留条目重建当前视图。
    fn switch_patient(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.current == Some(index) || index >= self.patients.len() {
            return;
        }
        let study = {
            let entry = &self.patients[index];
            Loaded {
                session: entry.session.clone(),
                snapshot: entry.snapshot.clone(),
                objects: entry.objects.clone(),
                dose_disabled: entry.dose_disabled,
            }
        };
        self.current = Some(index);
        self.apply_loaded(study, true, cx);
        cx.notify();
    }

    /// P4-3：关闭指定下标的患者；当前患者切相邻项，最后一个走全清流程。
    fn close_patient_at(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.patients.len() {
            return;
        }
        let was_current = self.current == Some(index);
        if was_current && self.loading {
            return;
        }
        self.patients.remove(index);
        if self.patients.is_empty() {
            self.close_patient(window, cx);
            return;
        }
        if was_current {
            self.current = None;
            let next = index.min(self.patients.len() - 1);
            self.switch_patient(next, cx);
        } else if let Some(current) = self.current {
            if current > index {
                self.current = Some(current - 1);
            }
        }
        cx.notify();
    }

    fn visible_bbox(&self) -> Option<BoundingBox> {
        self.rois
            .iter()
            .filter(|r| r.visible[1])
            .filter_map(|r| self.mesh_bounds.get(&r.id).copied())
            .reduce(BoundingBox::merge)
    }
    fn fit_wireframe(&mut self, selected: bool, cx: &mut Context<Self>) {
        let Some(visible) = self.visible_bbox() else {
            return;
        };
        let selected_bbox = if selected {
            let Some(id) = self
                .selected_roi
                .as_ref()
                .filter(|id| self.rois.iter().any(|r| r.id == **id && r.visible[1]))
            else {
                return;
            };
            let Some(bbox) = self.mesh_bounds.get(id).copied() else {
                return;
            };
            Some(bbox)
        } else {
            None
        };
        self.camera.fit_bbox(visible, selected_bbox);
        self.request_projection();
        cx.notify();
    }
    fn request_projection(&mut self) {
        if self.loading || !self.workspace.visible_viewers(self.compact_layout).1 {
            return;
        }
        let ids: Vec<_> = self
            .rois
            .iter()
            .filter(|roi| roi.visible[1])
            .map(|roi| roi.id.clone())
            .collect();
        if ids.is_empty() {
            self.requests.cancel(4);
            self.projected.clear();
            return;
        }
        let bounds = self.wire_bounds;
        if !bounds.iter().all(|value| value.is_finite()) || bounds[2] <= 0. || bounds[3] <= 0. {
            return;
        }
        let Some(data) = self.data.clone() else {
            return;
        };
        let ticket = self.requests.start(4);
        let tx = self.tx.clone();
        let camera = self.camera;
        let bbox = self.bbox;
        let meshes: HashMap<_, _> = self
            .meshes
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .cloned()
            .collect();
        self.submit_task(TaskKind::Projection, ticket.clone(), move || {
            let result = (|| {
                // 首次 3D 需求才扫描全结构边界，不分配隐藏 ROI 的线框。
                let bbox = match bbox {
                    Some(bbox) => Some(bbox),
                    None => {
                        let mut bounds: Option<BoundingBox> = None;
                        for roi in data.rois.iter() {
                            for contour in &roi.contours {
                                for chunk in contour.points.chunks(4096 * 3) {
                                    if ticket.cancel.load(Ordering::Relaxed) {
                                        return Err(CoreError::Cancelled);
                                    }
                                    if let Some(next) = BoundingBox::from_points(
                                        chunk
                                            .chunks_exact(3)
                                            .map(|point| [point[0], point[1], point[2]]),
                                    ) {
                                        bounds = Some(bounds.map_or(next, |old| old.merge(next)));
                                    }
                                }
                            }
                        }
                        bounds
                    }
                };
                let mut projected = Vec::new();
                let mut mesh_bounds = HashMap::new();
                if let Some(bbox) = bbox {
                    // 未缓存 ROI 的线框生成跨 ROI 并行；输出保持 ids 顺序。
                    let generated: HashMap<RoiId, Option<(Arc<Wireframe>, Option<BoundingBox>)>> =
                        ids.par_iter()
                            .filter(|id| !meshes.contains_key(*id))
                            .map(|id| {
                                if ticket.cancel.load(Ordering::Relaxed) {
                                    return Err(CoreError::Cancelled);
                                }
                                let Some(roi) = data.roi(id) else {
                                    return Ok((id.clone(), None));
                                };
                                let mesh = Arc::new(MeshGenerator::new().generate_with_cancel(
                                    roi,
                                    1.,
                                    &ticket.cancel,
                                )?);
                                let bounds = BoundingBox::from_vertices(&mesh.vertices);
                                Ok((id.clone(), Some((mesh, bounds))))
                            })
                            .collect::<Result<HashMap<_, _>, CoreError>>()?;
                    for id in &ids {
                        let mesh = match meshes.get(id) {
                            Some(mesh) => mesh.clone(),
                            None => match generated.get(id).and_then(|entry| entry.as_ref()) {
                                Some((mesh, bounds)) => {
                                    if let Some(bounds) = bounds {
                                        mesh_bounds.insert(id.clone(), *bounds);
                                    }
                                    mesh.clone()
                                }
                                // ROI 缺失：跳过（保持原语义）。
                                None => continue,
                            },
                        };
                        let vertices = camera.projection_with_bbox(&mesh.vertices, bounds, bbox);
                        projected.push(Projected {
                            id: id.clone(),
                            mesh,
                            vertices,
                        });
                    }
                }
                if ticket.cancel.load(Ordering::Relaxed) {
                    return Err(CoreError::Cancelled);
                }
                Ok(ProjectionResult {
                    projected,
                    mesh_bounds,
                    bbox,
                })
            })();
            ticket.trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Projection(ticket, result));
        });
    }
    fn visibility_changed(&mut self, column: usize, cx: &mut Context<Self>) {
        if column == 2 {
            self.dvh_cache.get_mut().visibility_changed();
        }
        if column == 0 {
            self.request_slices();
        } else if column == 1 {
            self.projected.clear();
            self.request_projection();
        }
        self.tracker = None;
        cx.notify();
    }
    fn refresh_selected_dvh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.requests.cancel(5);
        self.curves.clear();
        self.dvh_metadata = None;
        self.dvh_batch_ids.clear();
        self.dvh_batch_state = "未计算";
        self.dvh_cache.get_mut().curves_reset();
        self.tracker = None;
        self.computing_dvh = false;
        if self.rois.iter().any(|roi| roi.dvh_selected) {
            self.compute_dvh(cx);
        } else {
            self.status = "请先选择参与计算的 ROI".into();
            cx.notify();
        }
    }

    fn toggle_dvh_selection(&mut self, id: Option<&RoiId>, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.roi_explorer.clear_solo(2);
        if let Some(id) = id {
            let Some(roi) = self.rois.iter_mut().find(|roi| &roi.id == id) else {
                return;
            };
            roi.visible[2] = !roi.visible[2];
            roi.dvh_selected = roi.visible[2];
        } else {
            if self.rois.is_empty() {
                return;
            }
            let selected = !self.rois.iter().all(|roi| roi.visible[2]);
            for roi in &mut self.rois {
                roi.visible[2] = selected;
                roi.dvh_selected = selected;
            }
        }
        self.refresh_selected_dvh(cx);
    }

    fn show_batch_results(&mut self, cx: &mut Context<Self>) {
        self.roi_explorer.clear_solo(2);
        for roi in &mut self.rois {
            if self.curves.iter().any(|curve| curve.id == roi.id) {
                roi.visible[2] = true;
                roi.dvh_selected = true;
            }
        }
        self.visibility_changed(2, cx);
    }

    fn toggle_roi(&mut self, index: usize, column: usize, cx: &mut Context<Self>) {
        self.roi_explorer.clear_solo(column);
        self.rois[index].visible[column] = !self.rois[index].visible[column];
        self.visibility_changed(column, cx);
    }
    fn toggle_all(&mut self, column: usize, cx: &mut Context<Self>) {
        self.roi_explorer.clear_solo(column);
        let on = !self.rois.iter().all(|r| r.visible[column]);
        for roi in &mut self.rois {
            roi.visible[column] = on;
        }
        self.visibility_changed(column, cx);
    }
    fn select_roi(&mut self, id: RoiId, cx: &mut Context<Self>) {
        if self
            .data
            .as_ref()
            .is_some_and(|data| data.roi(&id).is_some())
        {
            self.selected_roi = Some(id);
            cx.notify();
        }
    }

    fn toggle_roi_id(&mut self, id: &RoiId, column: usize, cx: &mut Context<Self>) {
        if let Some(index) = self.rois.iter().position(|roi| &roi.id == id) {
            self.toggle_roi(index, column, cx);
        }
    }

    fn solo_roi(&mut self, id: &RoiId, column: usize, cx: &mut Context<Self>) {
        if !self.rois.iter().any(|roi| &roi.id == id) {
            return;
        }
        self.roi_explorer.save_solo(
            column,
            self.rois
                .iter()
                .map(|roi| (roi.id.clone(), roi.visible[column])),
        );
        for roi in &mut self.rois {
            roi.visible[column] = &roi.id == id;
        }
        self.selected_roi = Some(id.clone());
        self.visibility_changed(column, cx);
    }

    fn generate_roi_3d(&mut self, id: &RoiId, cx: &mut Context<Self>) {
        if self.loading
            || !self
                .data
                .as_ref()
                .is_some_and(|data| data.roi(id).is_some())
        {
            return;
        }
        self.workspace.select(WorkspaceTab::ThreeD);
        self.workspace.set_layout(Mode::Wireframe);
        self.workspace.compact_panel = None;
        if !self.rois.iter().any(|roi| roi.visible[1]) {
            self.camera.reset();
        }
        self.roi_explorer.clear_solo(1);
        if let Some(roi) = self.rois.iter_mut().find(|roi| &roi.id == id) {
            roi.visible[1] = true;
        }
        self.selected_roi = Some(id.clone());
        self.visibility_changed(1, cx);
    }

    fn restore_solo(&mut self, column: usize, cx: &mut Context<Self>) {
        if let Some(states) = self.roi_explorer.take_solo(column) {
            for roi in &mut self.rois {
                if let Some(visible) = states.get(&roi.id) {
                    roi.visible[column] = *visible;
                }
            }
            self.visibility_changed(column, cx);
        }
    }

    #[cfg(test)]
    fn toggle_roi_subset(&mut self, ids: &[RoiId], column: usize, cx: &mut Context<Self>) {
        let ids: HashSet<_> = ids.iter().collect();
        let members: Vec<_> = self
            .rois
            .iter()
            .enumerate()
            .filter(|(_, roi)| ids.contains(&roi.id))
            .map(|(index, _)| index)
            .collect();
        if members.is_empty() {
            return;
        }
        let on = !members
            .iter()
            .all(|&index| self.rois[index].visible[column]);
        self.roi_explorer.clear_solo(column);
        for index in members {
            self.rois[index].visible[column] = on;
        }
        self.visibility_changed(column, cx);
    }

    fn locate_selected_roi(&mut self, id: &RoiId, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let result = self
            .data
            .as_ref()
            .ok_or("暂无影像数据")
            .and_then(|data| locate_roi(data, id));
        match result {
            Ok(voxel) => {
                self.selected_roi = Some(id.clone());
                let data = self.data.as_ref().unwrap();
                let patient = PatientGeometry::from_data(data)
                    .unwrap()
                    .voxel_to_patient(voxel)
                    .unwrap();
                let source = (
                    data.ct_content_revision.clone(),
                    data.frame_of_reference_uid.clone(),
                );
                if let Err(error) = self.focus_patient(patient, &source.0, &source.1) {
                    self.status = Message::failure("locate_failed", format!("{}", error));
                    cx.notify();
                    return;
                }
                self.request_slices();
                self.status = "已定位到原始轮廓点对应体素（非几何质心）".into();
                self.workspace.compact_panel = None;
            }
            Err(error) => self.status = Message::failure("locate_failed", format!("{}", error)),
        }
        cx.notify();
    }

    fn update_spatial_focus(&mut self) {
        let Some(data) = &self.data else {
            self.spatial_focus = None;
            return;
        };
        match SpatialFocus::from_voxel(data, self.voxel, self.spatial_focus.as_ref()) {
            Ok(focus) => {
                self.spatial_focus = Some(focus);
                self.spatial_error = None;
            }
            Err(error) => {
                self.spatial_focus = None;
                self.spatial_error = Some(error);
            }
        }
    }

    fn focus_patient(
        &mut self,
        patient: [f64; 3],
        ct_revision: &str,
        frame_uid: &str,
    ) -> Result<(), &'static str> {
        if self.loading {
            return Err("研究切换中，不能提交空间焦点");
        }
        let data = self.data.as_ref().ok_or("暂无影像数据")?;
        if data.ct_content_revision != ct_revision || data.frame_of_reference_uid != frame_uid {
            return Err("空间来源未配准或不属于当前影像");
        }
        let voxel = PatientGeometry::from_data(data)?
            .patient_to_voxel(patient)
            .ok_or("患者坐标不在当前影像范围");
        match voxel {
            Ok(voxel) if self.commit_spatial_voxel(voxel) => Ok(()),
            Ok(_) => Err("无法提交空间焦点"),
            Err(error) => Err(error),
        }
    }

    fn commit_spatial_voxel(&mut self, voxel: [usize; 3]) -> bool {
        let Some(data) = &self.data else {
            return false;
        };
        self.cursor_patient = None;
        match SpatialFocus::from_voxel(data, voxel, self.spatial_focus.as_ref()) {
            Ok(focus) => {
                self.voxel = focus.voxel;
                self.spatial_focus = Some(focus);
                self.spatial_error = None;
                true
            }
            Err(error) => {
                if self
                    .spatial_focus
                    .as_ref()
                    .is_some_and(|focus| !focus.is_current(data))
                {
                    self.spatial_focus = None;
                }
                self.spatial_error = Some(error);
                false
            }
        }
    }

    fn ensure_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for i in 0..self.rois.len() {
            if self.rois[i].picker.is_some() {
                continue;
            }
            let state = cx.new(|cx| {
                ColorPickerState::new(window, cx).default_value(draw::color(self.rois[i].color))
            });
            let id = self.rois[i].id.clone();
            self.color_subscriptions.push(cx.subscribe(
                &state,
                move |this, _, event: &ColorPickerEvent, cx| {
                    if let ColorPickerEvent::Change(Some(color)) = event {
                        if let Some(roi) = this.rois.iter_mut().find(|r| r.id == id) {
                            let rgb = color.to_rgb();
                            roi.color = [
                                (rgb.r * 255.).round() as u8,
                                (rgb.g * 255.).round() as u8,
                                (rgb.b * 255.).round() as u8,
                            ];
                            cx.notify();
                        }
                    }
                },
            ));
            self.rois[i].picker = Some(state);
        }
    }
    fn export_curves(&self) -> Vec<DvhCurve> {
        self.displayed_curves()
            .into_iter()
            .map(|curve| {
                let mut curve = curve.clone();
                if let Some(roi) = self.rois.iter().find(|r| r.id == curve.id) {
                    curve.color = roi.color;
                }
                curve
            })
            .collect()
    }

    fn export_snapshot(&self) -> (Option<DvhExportSnapshot>, bool) {
        let curves = self.export_curves();
        let snapshot = self
            .dvh_metadata
            .clone()
            .filter(|_| !self.computing_dvh && !curves.is_empty())
            .map(|metadata| DvhExportSnapshot::new(metadata, curves));
        (snapshot, self.computing_dvh)
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        if self.exporting {
            self.status = "已有导出正在选择路径或保存，请等待完成后重试".into();
            cx.notify();
            return;
        }
        if self.computing_dvh {
            self.status = "DVH 仍在计算，完成后才能导出完整结果".into();
            cx.notify();
            return;
        }
        let Some(snapshot) = self.export_snapshot().0 else {
            self.status = if self.dvh_metadata.is_none() {
                "DVH 来源信息不可用，请重新计算后导出".into()
            } else {
                "没有可见且已计算的 DVH，请先选择 ROI 并计算".into()
            };
            cx.notify();
            return;
        };
        self.begin_export(snapshot, cx);
    }

    fn begin_export(&mut self, snapshot: DvhExportSnapshot, cx: &mut Context<Self>) {
        let pending = match snapshot.serialize() {
            Ok(pending) => pending,
            Err(error) => {
                self.status = Message::failure("serialize_failed", format!("{}", error));
                cx.notify();
                return;
            }
        };
        self.exporting = true;
        self.status = "请选择导出保存路径".into();
        cx.notify();
        let trace = self.requests.untracked_trace(6);
        let path = cx.prompt_for_new_path(
            &std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            Some("dvh_stats.csv"),
        );
        cx.spawn(async move |this, cx| match path.await {
            Ok(Ok(Some(path))) => {
                let _ = this.update(cx, |this, cx| {
                    this.save_export(path, pending, trace, cx);
                });
            }
            Ok(Ok(None)) => {
                trace.finish(Outcome::Cancelled);
                let _ = this.update(cx, |this, cx| {
                    this.exporting = false;
                    this.status = "已取消导出".into();
                    cx.notify();
                });
            }
            other => {
                trace.finish(Outcome::Failed);
                let _ = this.update(cx, |this, cx| {
                    this.exporting = false;
                    this.status = Message::failure("save_path_failed", format!("{:?}", other));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn save_export(
        &mut self,
        path: PathBuf,
        pending: PendingExport,
        trace: RequestTrace,
        cx: &mut Context<Self>,
    ) {
        use crate::export_files::{self, ExportError, OverwriteAuthorization};
        let labels = self.s();
        let metadata_path = sidecar_path(&path);
        let inspection = match export_files::inspect_pair(&path, &metadata_path) {
            Ok(inspection) => inspection,
            Err(ExportError::RecoveryRequired { .. }) => {
                let window = self.window;
                cx.spawn(async move |this, cx| {
                    let prompt = cx.update_window(window, |_, window, cx| window.prompt(
                        PromptLevel::Warning, labels.text("发现未完成的导出"), Some(labels.text("恢复会根据事务记录检查并恢复原文件；如果文件已被外部更改，将停止并保留现场。恢复后请重新导出。")),
                        &[labels.text("取消"), labels.text("恢复原文件")], cx));
                    if let Ok(prompt) = prompt {
                            if matches!(prompt.await, Ok(1)) {
                                let _ = this.update(cx, |this, cx| {
                                    let tx = this.tx.clone();
                                    let accepted = submit_export_job(&this.pool, trace.clone(), tx.clone(), move || {
                                        let result = export_files::recover_pair(&path, &metadata_path)
                                            .map(|_| "导出事务已恢复，请重新导出".to_string()).map_err(|e| e.ui_message());
                                        trace.mark(Stage::ComputeDone);
                                        send_result(&tx, Event::ExportRecovered(trace, result));
                                    });
                                    if !accepted { this.exporting = false; this.status = "恢复任务未被接收，请重试".into(); }
                                    cx.notify();
                                });
                                return;
                            }
                    }
                    trace.finish(Outcome::Cancelled);
                    let _ = this.update(cx, |this, cx| { this.exporting = false; this.status = "已取消恢复，原文件未更改".into(); cx.notify(); });
                }).detach();
                return;
            }
            Err(error) => {
                trace.finish(Outcome::Failed);
                self.exporting = false;
                self.status = Message::wrap("export_failed", error.ui_message());
                cx.notify();
                return;
            }
        };
        if inspection.requires_overwrite() {
            let window = self.window;
            let detail = self.s().format(
                "overwrite_detail",
                &[format!("{}", inspection.existing_paths().len())],
            );
            cx.spawn(async move |this, cx| {
                let prompt = cx.update_window(window, |_, window, cx| {
                    window.prompt(
                        PromptLevel::Warning,
                        labels.text("确认替换导出文件？"),
                        Some(detail.as_str()),
                        &[labels.text("取消"), labels.text("替换文件")],
                        cx,
                    )
                });
                if let Ok(prompt) = prompt {
                    if matches!(prompt.await, Ok(1)) {
                        let _ = this.update(cx, |this, cx| {
                            this.write_export(
                                path,
                                pending,
                                inspection,
                                OverwriteAuthorization::Allow,
                                trace,
                                cx,
                            )
                        });
                        return;
                    }
                }
                trace.finish(Outcome::Cancelled);
                let _ = this.update(cx, |this, cx| {
                    this.exporting = false;
                    this.status = "已取消覆盖，原文件未更改".into();
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.write_export(
                path,
                pending,
                inspection,
                OverwriteAuthorization::Deny,
                trace,
                cx,
            );
        }
    }

    fn write_export(
        &mut self,
        path: PathBuf,
        pending: PendingExport,
        inspection: crate::export_files::ExportInspection,
        authorization: crate::export_files::OverwriteAuthorization,
        trace: RequestTrace,
        cx: &mut Context<Self>,
    ) {
        self.status = "正在保存 CSV 与来源 sidecar…".into();
        let tx = self.tx.clone();
        let accepted = submit_export_job(&self.pool, trace.clone(), tx.clone(), move || {
            let result = crate::export_files::save_pair(
                inspection,
                &pending.csv,
                &pending.metadata,
                authorization,
            )
            .map(|_| path)
            .map_err(|error| error.ui_message());
            trace.mark(Stage::ComputeDone);
            send_result(&tx, Event::Exported(trace, result));
        });
        if !accepted {
            self.exporting = false;
            self.status = Message::failure(
                "export_failed",
                format!("{}", TaskFailure::Rejected.message()),
            );
        }
        cx.notify();
    }

    fn show_stats(&mut self, cx: &mut Context<Self>) {
        let owner = cx.entity().downgrade();
        let previous = self.stats_window;
        let labels = self.s();
        // 新窗口的初次绘制会读取主窗口状态，必须先结束当前实体更新。
        cx.defer(move |cx| {
            if owner.upgrade().is_none() {
                return;
            }
            if let Some(handle) = previous {
                if handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
                {
                    return;
                }
            }
            let content_owner = owner.clone();
            let result = gpui_kit::open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some(labels.text("DVH Statistics").into()),
                        ..Default::default()
                    }),
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1050.), px(420.)),
                        cx,
                    ))),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|cx| StatsWindow::new(content_owner, cx)),
            );
            let _ = owner.update(cx, |this, cx| {
                match result {
                    Ok((handle, _)) => this.stats_window = Some(handle),
                    Err(e) => this.status = Message::failure("stats_failed", format!("{}", e)),
                }
                cx.notify();
            });
        });
    }
    /// 仅用于 synthetic 冒烟：同一会话/参数重发三方位请求，实际 hit/miss 由 trace 判定。
    pub fn smoke_repeat_slices(&mut self, cx: &mut Context<Self>) -> bool {
        if self.loading || self.data.is_none() || self.frames.iter().any(Option::is_none) {
            return false;
        }
        self.request_slices();
        cx.notify();
        true
    }

    /// 驱动实际窗口的确定性冒烟流程；只写入调用方指定的新输出目录。
    pub fn smoke_step(
        &mut self,
        stage: usize,
        directory: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        let ready = match stage {
            0 => !self.loading && self.data.is_some() && self.frames.iter().all(Option::is_some),
            1 => {
                // synthetic 驱动显式选择分析对象，不依赖生产默认显隐。
                for roi in &mut self.rois {
                    roi.visible[1] = true;
                    roi.visible[2] = true;
                    roi.dvh_selected = true;
                }
                self.dvh_cache.get_mut().visibility_changed();
                self.workspace.set_layout(Mode::Wireframe);
                self.request_projection();
                cx.notify();
                true
            }
            2 => {
                if self.projected.is_empty() {
                    false
                } else {
                    self.workspace.set_layout(Mode::Dvh);
                    self.compute_dvh(cx);
                    true
                }
            }
            3 => {
                if self.computing_dvh {
                    false
                } else if self.curves.is_empty() {
                    return Err(format!("DVH 无结果：{}", self.status));
                } else {
                    // 实际窗口合成审阅：隐藏不丢行/统计，再恢复本批显示，不提交新计算。
                    let count = self.curves.len();
                    let metadata = self.dvh_metadata.clone();
                    self.toggle_all(2, cx);
                    if !self.displayed_indices().is_empty()
                        || self.dvh_rows().len() != self.rois.len()
                        || self.dvh_rows().iter().any(|row| row.stats.is_none())
                    {
                        return Err("synthetic Show/统计状态不一致".into());
                    }
                    self.show_batch_results(cx);
                    if self.curves.len() != count || self.dvh_metadata != metadata {
                        return Err("synthetic Show 改变了计算结果".into());
                    }
                    self.workspace.set_layout(Mode::DoseDvh);
                    self.workspace.set_dose_image_mode(DoseImageMode::ThreeView);
                    self.show_stats(cx);
                    true
                }
            }
            4 => {
                if self.stats_window.is_none() {
                    false
                } else {
                    use std::io::Write;
                    let path = directory.join("dvh_stats.csv");
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                        .map_err(|e| e.to_string())?;
                    file.write_all(&export_csv(&self.export_curves()))
                        .map_err(|e| e.to_string())?;
                    true
                }
            }
            _ => true,
        };
        if ready {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join(format!("stage-{stage}.ready")))
                .map_err(|e| e.to_string())?;
            writeln!(
                file,
                "stage={stage} frames={} curves={}",
                self.frames.iter().filter(|f| f.is_some()).count(),
                self.curves.len()
            )
            .map_err(|e| e.to_string())?;
            println!(
                "RTVIEW_SMOKE stage={stage} frames={} curves={}",
                self.frames.iter().filter(|f| f.is_some()).count(),
                self.curves.len()
            );
        }
        Ok(ready)
    }

    fn displayed_indices(&self) -> Arc<Vec<usize>> {
        let mut cache = self.dvh_cache.borrow_mut();
        if let Some((member_epoch, indices)) = &cache.members
            && *member_epoch == cache.member_epoch
        {
            return indices.clone();
        }
        let indices = Arc::new(
            self.curves
                .iter()
                .enumerate()
                .filter_map(|(index, curve)| {
                    self.rois
                        .iter()
                        .any(|roi| roi.id == curve.id && roi.visible[2])
                        .then_some(index)
                })
                .collect::<Vec<_>>(),
        );
        cache.members = Some((cache.member_epoch, indices.clone()));
        indices
    }
    fn displayed_curves(&self) -> Vec<&DvhCurve> {
        self.displayed_indices()
            .iter()
            .copied()
            .filter_map(|index| self.curves.get(index))
            .collect()
    }
    fn plot_key(&self) -> DvhPlotKey {
        let cache = self.dvh_cache.borrow();
        DvhPlotKey {
            member_epoch: cache.member_epoch,
            settings: [
                self.plot_settings.differential,
                self.plot_settings.relative_dose,
                self.plot_settings.relative_volume,
            ],
            max_dose: self
                .data
                .as_ref()
                .map_or(0., |data| data.total_dose as f64)
                .to_bits(),
        }
    }
    fn plot_series(&self) -> (Arc<Vec<Vec<[f64; 2]>>>, PlotBounds) {
        let key = self.plot_key();
        let cached = self.dvh_cache.borrow().plot.clone();
        if let Some((cached_key, series, bounds)) = cached
            && cached_key == key
        {
            return (series, bounds);
        }
        let max_dose = f64::from_bits(key.max_dose);
        let indices = self.displayed_indices();
        let stamp = PlotStamp {
            settings: key.settings,
            max_dose: key.max_dose,
        };
        // P0：逐曲线增量复用——批次内曲线索引稳定（只追加），新增曲线时只计算新点集；
        // 满缓存命中路径不变，仍返回同一 Arc。
        let series: Vec<_> = indices
            .iter()
            .filter_map(|&index| {
                let mut cache = self.dvh_cache.borrow_mut();
                let (curve_stamp, points) = cache
                    .per_curve
                    .get_or_insert_with(|| (stamp, HashMap::new()));
                if *curve_stamp != stamp {
                    *curve_stamp = stamp;
                    points.clear();
                }
                if let Some(existing) = points.get(&index) {
                    return Some(existing.clone());
                }
                let computed = self.curves.get(index).map(|curve| {
                    plot::plot_points(
                        &curve
                            .points
                            .iter()
                            .map(|p| (p.dose as f64, p.volume as f64))
                            .collect::<Vec<_>>(),
                        max_dose,
                        self.plot_settings,
                    )
                })?;
                points.insert(index, computed.clone());
                Some(computed)
            })
            .collect();
        let bounds = PlotBounds::from_series(&series, max_dose, self.plot_settings);
        self.dvh_cache.borrow_mut().plot = Some((key, Arc::new(series), bounds));
        let series = self
            .dvh_cache
            .borrow()
            .plot
            .as_ref()
            .map(|(_, series, _)| series.clone())
            .expect("plot cache was just populated");
        (series, bounds)
    }
    fn curve_stats(&self, index: usize) -> Option<rtview_core::DvhStats> {
        if let Some(stats) = self.dvh_cache.borrow().stats.get(&index) {
            return Some(stats.clone());
        }
        let stats = rtview_core::statistics(self.curves.get(index)?);
        self.dvh_cache
            .borrow_mut()
            .stats
            .insert(index, stats.clone());
        Some(stats)
    }
    fn screen_series(
        &self,
        key: DvhPlotKey,
        bounds: PlotBounds,
        rect: [f32; 4],
        series: &[Vec<[f64; 2]>],
        dashed: &[bool],
    ) -> Arc<Vec<DvhScreenSeries>> {
        let rect_key = rect.map(f32::to_bits);
        let cached = self.dvh_cache.borrow().screen.clone();
        if let Some((cached_key, cached_rect, screen)) = cached
            && cached_key == key
            && cached_rect == rect_key
        {
            return screen;
        }
        let screen = Arc::new(
            series
                .iter()
                .enumerate()
                .map(|(index, points)| {
                    let points = points
                        .iter()
                        .map(|point| bounds.to_screen(*point, rect))
                        .collect::<Vec<_>>();
                    let segments = points
                        .windows(2)
                        .enumerate()
                        .filter(|(segment, _)| {
                            !dashed.get(index).copied().unwrap_or(false) || segment % 3 != 2
                        })
                        .map(|(_, pair)| [pair[0], pair[1]])
                        .collect();
                    DvhScreenSeries { points, segments }
                })
                .collect::<Vec<_>>(),
        );
        self.dvh_cache.borrow_mut().screen = Some((key, rect_key, screen.clone()));
        screen
    }

    fn set_slice(&mut self, axis: usize, index: f32, cx: &mut Context<Self>) {
        if self.loading || !index.is_finite() {
            return;
        }
        let Some(data) = self.data.as_ref() else {
            return;
        };
        let max = [data.width, data.height, data.slice_count][AXES[axis]].saturating_sub(1);
        let index = (index.round().max(0.) as usize).min(max);
        if self.voxel[AXES[axis]] != index {
            let mut voxel = self.voxel;
            voxel[AXES[axis]] = index;
            if !self.commit_spatial_voxel(voxel) {
                cx.notify();
                return;
            }
            self.request_slice(axis);
            cx.notify();
        }
    }
    fn sync_slice_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = self
            .data
            .as_ref()
            .map_or([0; 3], |data| [data.width, data.height, data.slice_count]);
        for (axis, slider) in self.slice_sliders.iter().enumerate() {
            let max = size[AXES[axis]].saturating_sub(1) as f32;
            let value = self.voxel[AXES[axis]] as f32;
            slider.update(cx, |slider, cx| {
                if slider.max_value() != max {
                    *slider = SliderState::new().max(max).step(1.).default_value(value);
                    cx.notify();
                } else if slider.value().end() != value {
                    slider.set_value(value, window, cx);
                }
            });
        }
    }
    fn frame_is_displayed(&self, axis: usize, frame: &Arc<SliceFrame>) -> bool {
        self.painted_frames.borrow()[axis]
            .as_ref()
            .is_some_and(|painted| Arc::ptr_eq(&painted.frame, frame))
    }

    fn update_cursor_patient(&mut self, axis: usize, position: [f32; 2]) {
        self.cursor_patient = (|| {
            let data = self.data.as_ref()?;
            let frame = self.frames[axis].as_ref()?;
            if self.loading
                || self.slice_status[axis] != SliceStatus::Ready
                || self.requested_frames[axis].as_ref() != Some(&frame.key)
                || !self.frame_is_displayed(axis, frame)
                || frame.key.index != self.voxel[AXES[axis]]
                || frame.key.data_revision != data.content_revision
            {
                return None;
            }
            let point = self.views[axis].screen_to_image(position)?;
            let voxel = view_math::view_to_voxel(
                ORIENTATIONS[axis],
                point,
                frame.key.index,
                [data.width, data.height, data.slice_count],
            )?;
            PatientGeometry::from_data(data)
                .ok()?
                .voxel_to_patient(voxel)
        })();
    }

    fn image_mouse(
        &mut self,
        axis: usize,
        position: [f32; 2],
        dragging: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_cursor_patient(axis, position);
        let previous = self.last_pointer.replace(position).unwrap_or(position);
        let delta = [position[0] - previous[0], position[1] - previous[1]];
        if !dragging {
            cx.notify();
            return;
        }
        match self.tool {
            Tool::Pan => self.views[axis].pan_by(delta),
            Tool::Zoom => {
                self.views[axis].zoom_at(previous, (delta[1] * 0.008).exp());
            }
            Tool::Window => self.set_window(
                self.center - delta[1],
                self.width + delta[0] * 2.,
                window,
                cx,
            ),
            Tool::Select => {
                if self.loading
                    || self.slice_status[axis] != SliceStatus::Ready
                    || !self.frames[axis].as_ref().is_some_and(|frame| {
                        self.requested_frames[axis].as_ref() == Some(&frame.key)
                            && self.frame_is_displayed(axis, frame)
                            && frame.key.index == self.voxel[AXES[axis]]
                            && self.data.as_ref().is_some_and(|data| {
                                frame.key.data_revision == data.content_revision
                            })
                    })
                {
                    return;
                }
                if let Some(data) = &self.data {
                    if let Some(p) = self.views[axis].screen_to_image(position) {
                        if let Some(voxel) = view_math::view_to_voxel(
                            ORIENTATIONS[axis],
                            p,
                            self.voxel[AXES[axis]],
                            [data.width, data.height, data.slice_count],
                        ) {
                            if self.commit_spatial_voxel(voxel) {
                                self.request_slices();
                            }
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    fn image_view(&self, axis: usize, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.s();
        // 标题显示十字线患者坐标（cm）；几何不可用时仅显示平面名。
        let title = match self
            .data
            .as_ref()
            .and_then(|data| PatientGeometry::from_data(data).ok())
            .and_then(|geo| geo.voxel_to_patient(self.voxel))
        {
            Some(patient) => format!(
                "{} · x:{:.1} y:{:.1} z:{:.1} cm",
                labels.axes()[axis],
                patient[0] / 10.,
                patient[1] / 10.,
                patient[2] / 10.
            ),
            None => labels.axes()[axis].to_string(),
        };
        div()
            .id(("image-view", axis))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(0x080b10))
            .border_1()
            .border_color(rgb(0x313947))
            .child(
                div()
                    .h_7()
                    .px_3()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(rgb(0x9bb8d5))
                    .gap_3()
                    .child(self.viewer_title(
                        ("image-title", axis),
                        title,
                        FocusedViewer::Image(axis),
                        cx,
                    ))
                    .child(
                        div().id(("slice-slider", axis)).flex_1().child(
                            Slider::new(&self.slice_sliders[axis])
                                .disabled(self.loading || self.data.is_none()),
                        ),
                    ),
            )
            .child(
                div()
                    .id(("image-interaction", axis))
                    .flex_1()
                    .relative()
                    .overflow_hidden()
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !*hovered && this.cursor_patient.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let p = [event.position.x.into(), event.position.y.into()];
                            this.last_pointer = Some(p);
                            this.image_mouse(axis, p, true, window, cx);
                        }),
                    )
                    .on_mouse_move(
                        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                            this.image_mouse(
                                axis,
                                [event.position.x.into(), event.position.y.into()],
                                event.dragging(),
                                window,
                                cx,
                            )
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.last_pointer = None),
                    )
                    .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, _, cx| {
                        let dy = f32::from(event.delta.pixel_delta(px(20.)).y);
                        if event.modifiers.control || this.tool == Tool::Zoom {
                            this.views[axis].wheel_zoom_at(
                                [event.position.x.into(), event.position.y.into()],
                                dy,
                            );
                        } else if let Some(data) = &this.data {
                            let max = [data.width, data.height, data.slice_count][AXES[axis]];
                            if max > 0 && dy != 0. {
                                let index = this.voxel[AXES[axis]]
                                    .saturating_add_signed(if dy > 0. { 1 } else { -1 })
                                    .min(max - 1);
                                this.set_slice(axis, index as f32, cx);
                            }
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(self.slice_views[axis].clone()),
            )
            .into_any_element()
    }

    /// 页面 3：单窗口，顶部轴位/冠状/矢状平面跳转按钮。
    fn image_single(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.s();
        let mut bar = div().flex().flex_row().items_center().gap_1().px_2().py_1();
        for (axis, name) in labels.axes().iter().enumerate() {
            bar = bar.child(
                button(
                    format!("single-axis-{axis}"),
                    *name,
                    self.workspace.single_axis == axis,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.workspace.set_single_axis(axis);
                    cx.notify();
                })),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(bar)
            .child(self.image_view(self.workspace.single_axis, cx))
            .into_any_element()
    }

    /// SFRT 模块区段：目标 ROI、算法与参数、生成与导出；结果追加到
    /// 会话 ROI 工作副本（仅内存），可经「导出结构集」写回 RTSTRUCT；
    /// 本会话生成的 ROI 列于模块末尾。
    fn sfrt_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.s();
        let interactive = self.sfrt_interactive();
        let mut view = div().id("sfrt-panel").flex().flex_col().gap_2();
        // 数据未就绪时保留完整模块结构，仅禁用控件并在提示区说明原因（避免坍缩）。
        // 目标 ROI 与算法下拉（各占一行，全宽）。
        let owner = cx.entity().downgrade();
        let target = self.sfrt_target();
        let target_id = target.map(|roi| roi.id.clone());
        let target_label = match target {
            Some(roi) => format!("{} #{}", roi.name, roi.id.number),
            None => labels.text("未选择").to_string(),
        };
        // 目标 ROI 限定为 GTV/CTV/PTV 靶区类结构；无候选时提示。
        let choices: Vec<(RoiId, String)> = self
            .sfrt_target_rois()
            .into_iter()
            .map(|roi| (roi.id.clone(), format!("{} #{}", roi.name, roi.id.number)))
            .collect();
        let algo_owner = cx.entity().downgrade();
        let current_algo = self.sfrt_algorithm_label();
        view = view
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(72.))
                            .text_sm()
                            .text_right()
                            .flex_none()
                            .child(labels.text("目标 ROI")),
                    )
                    .child(
                        button("sfrt-target", format!("{target_label} ▾"), false)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .disabled(!interactive)
                            .tooltip(labels.text("选择生成目标 ROI"))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu;
                                for (id, label) in &choices {
                                    let owner = owner.clone();
                                    let id = id.clone();
                                    let checked = target_id.as_ref() == Some(&id);
                                    menu = menu.item(
                                        PopupMenuItem::new(label.clone())
                                            .checked(checked)
                                            .on_click(move |_, _, cx| {
                                                let _ = owner.update(cx, |this, cx| {
                                                    this.sfrt_roi = Some(id.clone());
                                                    cx.notify();
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(72.))
                            .text_sm()
                            .text_right()
                            .flex_none()
                            .child(labels.text("算法")),
                    )
                    .child(
                        button("sfrt-algorithm", format!("{current_algo} ▾"), false)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .disabled(!interactive)
                            .tooltip(labels.text("选择生成算法"))
                            .dropdown_menu(move |menu, _, _| {
                                let mut menu = menu;
                                for (index, label, enabled) in [
                                    (0, "SCP", true),
                                    (1, "AC", true),
                                    (2, "HCP", true),
                                    (3, "CVT3D", true),
                                    (4, "NACVT", true),
                                    (5, "SFRTO", true),
                                    (6, "SCART", true),
                                    (7, "SFRTtomo", true),
                                ] {
                                    let algo_owner = algo_owner.clone();
                                    let checked = enabled && current_algo == label;
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .checked(checked)
                                            .disabled(!enabled)
                                            .on_click(move |_, _, cx| {
                                                let _ = algo_owner.update(cx, |this, cx| {
                                                    this.sfrt_algorithm = match index {
                                                        0 => sfrt_lattice(LatticePattern::Scp),
                                                        1 => sfrt_lattice(LatticePattern::Ac),
                                                        2 => sfrt_lattice(LatticePattern::Hcp),
                                                        3 => SfRtAlgorithm::Cvt3D {
                                                            radius: 7.5,
                                                            spacing: 30.0,
                                                            clip: true,
                                                        },
                                                        4 => SfRtAlgorithm::Nacvt {
                                                            target_ratio: None,
                                                            iterations: 50,
                                                            clip: true,
                                                        },
                                                        5 => SfRtAlgorithm::Sfrto { clip: true },
                                                        6 => SfRtAlgorithm::Scart {
                                                            mode: ScartMode::Margin { mm: 3.0 },
                                                            shell: false,
                                                        },
                                                        _ => SfRtAlgorithm::TomoDisk {
                                                            radius: 5.0,
                                                            spacing_z: 2.5,
                                                            thickness: 1.0,
                                                            margin: 2.0,
                                                            target_ratio: Some(0.05),
                                                        },
                                                    };
                                                    cx.notify();
                                                });
                                            }),
                                    );
                                }
                                menu
                            }),
                    ),
            );
        // 参数区：每行一个参数单元（标签固定宽右对齐），开关组独立一行，整齐垂直排布。
        let mut controls = div().flex().flex_col().gap_1();
        match &self.sfrt_algorithm {
            SfRtAlgorithm::Lattice { .. } => {
                controls = controls
                    .child(self.sfrt_param_cell(0, "球半径 R", "mm"))
                    .child(self.sfrt_param_cell(1, "间距 D", "mm"))
                    .child(self.sfrt_sphere_controls(cx));
            }
            SfRtAlgorithm::Cvt3D { .. } => {
                controls = controls
                    .child(self.sfrt_param_cell(0, "球半径 R", "mm"))
                    .child(self.sfrt_param_cell(1, "间距 D", "mm"))
                    .child(self.sfrt_sphere_controls(cx));
            }
            // NACVT 的 R/D 由内部物理自适应（§6.1），GUI 仅提供可选目标体积比。
            SfRtAlgorithm::Nacvt { .. } => {
                controls = controls
                    .child(self.sfrt_param_cell(7, "目标体积比", "0–1 · 留空自适应"))
                    .child(self.sfrt_sphere_controls(cx));
            }
            SfRtAlgorithm::Sfrto { .. } => {
                controls = controls.child(self.sfrt_sphere_controls(cx));
            }
            SfRtAlgorithm::Scart { mode, shell } => {
                let shell = *shell;
                let (name, unit) = match mode {
                    ScartMode::Margin { .. } => ("边界 Margin", "mm"),
                    ScartMode::VolumeFraction { .. } => ("体积分数", "0–1"),
                };
                let mode_label = match mode {
                    ScartMode::Margin { .. } => "固定边界",
                    ScartMode::VolumeFraction { .. } => "体积百分比",
                };
                let mode_owner = cx.entity().downgrade();
                controls = controls
                    .child(self.sfrt_param_cell(2, name, unit))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(72.))
                                    .text_sm()
                                    .text_right()
                                    .flex_none()
                                    .child(labels.text("模式")),
                            )
                            .child(
                                button("sfrt-scart-mode", format!("{mode_label} ▾"), false)
                                    .w(px(130.))
                                    .disabled(!interactive)
                                    .dropdown_menu(move |menu, _, _| {
                                        let mut menu = menu;
                                        for (index, label) in [(0, "固定边界"), (1, "体积百分比")]
                                        {
                                            let mode_owner = mode_owner.clone();
                                            menu = menu.item(PopupMenuItem::new(label).on_click(
                                                move |_, _, cx| {
                                                    let _ = mode_owner.update(cx, |this, cx| {
                                                        this.sfrt_algorithm = match index {
                                                            0 => SfRtAlgorithm::Scart {
                                                                mode: ScartMode::Margin { mm: 3.0 },
                                                                shell,
                                                            },
                                                            _ => SfRtAlgorithm::Scart {
                                                                mode: ScartMode::VolumeFraction {
                                                                    fraction: 0.05,
                                                                },
                                                                shell,
                                                            },
                                                        };
                                                        cx.notify();
                                                    });
                                                },
                                            ));
                                        }
                                        menu
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(72.))
                                    .text_sm()
                                    .text_right()
                                    .flex_none()
                                    .child(labels.text("低剂量壳")),
                            )
                            .child(
                                button("sfrt-shell", if shell { "开" } else { "关" }, shell)
                                    .w(px(130.))
                                    .disabled(!interactive)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let SfRtAlgorithm::Scart { shell, .. } =
                                            &mut this.sfrt_algorithm
                                        {
                                            *shell = !*shell;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
            }
            SfRtAlgorithm::TomoDisk { .. } => {
                controls = controls
                    .child(self.sfrt_param_cell(3, "盘半径", "mm"))
                    .child(self.sfrt_param_cell(4, "层间距", "mm"))
                    .child(self.sfrt_param_cell(5, "盘厚度", "mm"))
                    .child(self.sfrt_param_cell(6, "边界 Margin", "mm"))
                    .child(self.sfrt_param_cell(7, "体积比", "0–1"));
            }
        }
        view = view.child(controls);
        // 操作行与提示区：数据未就绪时显示原因；说明结果仅内存与第二批算法。
        let reason = if self.session.is_none() {
            Some("请先加载患者数据")
        } else if self.loading {
            Some("正在加载…")
        } else if self.rois.is_empty() {
            Some("暂无可用 ROI 结构")
        } else {
            None
        };
        let mut hint = div().flex_col().gap_1();
        if let Some(reason) = reason {
            hint = hint.child(
                div()
                    .text_sm()
                    .text_color(rgb(0xd9a441))
                    .child(labels.text(reason)),
            );
        }
        view = view
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("sfrt-create", labels.text("生成"), false)
                            .disabled(!interactive || self.sfrt_generating)
                            .on_click(cx.listener(|this, _, _, cx| this.create_sfrt(cx))),
                    )
                    .child(
                        button("sfrt-export", labels.text("导出结构集"), false)
                            .disabled(!interactive || self.exporting)
                            .on_click(cx.listener(|this, _, _, cx| this.export_structure_set(cx))),
                    ),
            )
            .child(
                hint.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x6b7a8a))
                        .child(labels.text(
                            "生成结果仅追加到当前 ROI 工作副本（内存，不落盘）；「导出结构集」写回 RTSTRUCT。",
                        )),
                ),
            );
        // SFRT 生成结果：本会话生成的 ROI（可见性勾选 + 名称 + 色块），置于模块末尾。
        let generated: Vec<&RoiView> = self
            .sfrt_roi_ids
            .iter()
            .filter_map(|id| self.rois.iter().find(|roi| &roi.id == id))
            .collect();
        if !generated.is_empty() {
            view = view.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x9faebe))
                            .child(labels.text("生成结果")),
                    )
                    .child(div().flex_1().border_t_1().border_color(rgb(0x303b4b))),
            );
            for (i, roi) in generated.into_iter().enumerate() {
                let [r, g, b] = roi.color;
                view =
                    view.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(self.roi_checkbox(
                                format!("sfrt-roi-{i}-0"),
                                "",
                                RoiToggle::One(roi.id.clone()),
                                Some(roi),
                                0,
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(SharedString::from(roi.name.clone())),
                            )
                            .child(div().w(px(8.)).h(px(8.)).rounded_full().flex_shrink_0().bg(
                                rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)),
                            )),
                    );
            }
        }
        view.into_any_element()
    }

    /// SFRT 面板是否可交互：已加载会话、非加载中且存在 ROI 结构。
    fn sfrt_interactive(&self) -> bool {
        self.session.is_some() && !self.loading && !self.rois.is_empty()
    }

    /// 当前算法的显示名（与算法下拉菜单项一致）。
    fn sfrt_algorithm_label(&self) -> &'static str {
        match &self.sfrt_algorithm {
            SfRtAlgorithm::Lattice { pattern, .. } => match pattern {
                LatticePattern::Scp => "SCP",
                LatticePattern::Ac => "AC",
                LatticePattern::Hcp => "HCP",
            },
            SfRtAlgorithm::Scart { .. } => "SCART",
            SfRtAlgorithm::TomoDisk { .. } => "SFRTtomo",
            SfRtAlgorithm::Cvt3D { .. } => "CVT3D",
            SfRtAlgorithm::Nacvt { .. } => "NACVT",
            SfRtAlgorithm::Sfrto { .. } => "SFRTO",
        }
    }

    /// 单个 SFRT 参数输入单元：标签固定宽右对齐 + 输入框 + 单位固定宽，网格对齐。
    fn sfrt_param_cell(
        &self,
        index: usize,
        name: &'static str,
        unit: &'static str,
    ) -> impl IntoElement {
        let labels = self.s();
        let disabled = !self.sfrt_interactive();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .w(px(72.))
                    .text_sm()
                    .text_right()
                    .flex_none()
                    .child(labels.text(name)),
            )
            .child(
                Input::new(&self.sfrt_inputs[index])
                    .small()
                    .w(px(64.))
                    .disabled(disabled),
            )
            .child(
                div()
                    .w(px(56.))
                    .text_xs()
                    .text_color(rgb(0x6b7a8a))
                    .flex_none()
                    .child(unit),
            )
    }

    /// 球类算法（Lattice/CVT3D/NACVT/SFRTO）共用开关组：裁剪至 ROI / body 环 / 等值环 + 环距离输入。
    fn sfrt_sphere_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let interactive = self.sfrt_interactive();
        let clip = match &self.sfrt_algorithm {
            SfRtAlgorithm::Lattice { clip, .. }
            | SfRtAlgorithm::Cvt3D { clip, .. }
            | SfRtAlgorithm::Nacvt { clip, .. }
            | SfRtAlgorithm::Sfrto { clip } => *clip,
            _ => false,
        };
        // 开关组：标签固定宽右对齐 + 开关按钮，紧凑垂直排布（与参数单元对齐）。
        let mut controls = div().flex().flex_col().gap_1();
        controls = controls
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(px(72.))
                            .text_sm()
                            .text_right()
                            .flex_none()
                            .child(self.s().text("裁剪至 ROI")),
                    )
                    .child(
                        button("sfrt-clip", if clip { "开" } else { "关" }, clip)
                            .w(px(130.))
                            .disabled(!interactive)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sfrt_toggle_clip();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(px(72.))
                            .text_sm()
                            .text_right()
                            .flex_none()
                            .child(self.s().text("body 环")),
                    )
                    .child(
                        button(
                            "sfrt-body",
                            if self.sfrt_body { "开" } else { "关" },
                            self.sfrt_body,
                        )
                        .w(px(130.))
                        .disabled(!interactive)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sfrt_body = !this.sfrt_body;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(px(72.))
                            .text_sm()
                            .text_right()
                            .flex_none()
                            .child(self.s().text("等值环")),
                    )
                    .child(
                        button(
                            "sfrt-rings",
                            if self.sfrt_rings { "开" } else { "关" },
                            self.sfrt_rings,
                        )
                        .w(px(130.))
                        .disabled(!interactive)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sfrt_rings = !this.sfrt_rings;
                            cx.notify();
                        })),
                    ),
            );
        // 环距离（逗号分隔正数，mm）：仅等值环开启时显示。
        if self.sfrt_rings {
            controls = controls.child(self.sfrt_param_cell(8, "环距离", "mm · 逗号分隔"));
        }
        controls.into_any_element()
    }

    /// 切换当前球类算法的 clip 开关（Lattice/CVT3D/NACVT/SFRTO 共用）。
    fn sfrt_toggle_clip(&mut self) {
        match &mut self.sfrt_algorithm {
            SfRtAlgorithm::Lattice { clip, .. }
            | SfRtAlgorithm::Cvt3D { clip, .. }
            | SfRtAlgorithm::Nacvt { clip, .. }
            | SfRtAlgorithm::Sfrto { clip } => *clip = !*clip,
            _ => {}
        }
    }

    /// SFRT 目标 ROI 候选：名称含 GTV/CTV/PTV（不区分大小写）的靶区类结构。
    fn sfrt_target_rois(&self) -> Vec<&RoiView> {
        self.rois
            .iter()
            .filter(|roi| is_target_roi_name(&roi.name))
            .collect()
    }

    /// SFRT 目标 ROI：显式选择优先，其次树当前选择，最后靶区类候选首个。
    fn sfrt_target(&self) -> Option<&RoiView> {
        self.sfrt_roi
            .as_ref()
            .and_then(|id| self.rois.iter().find(|roi| roi.id == *id))
            .or_else(|| {
                self.selected_roi
                    .as_ref()
                    .and_then(|id| self.rois.iter().find(|roi| roi.id == *id))
            })
            .or_else(|| self.sfrt_target_rois().first().copied())
    }

    /// 读取并校验 SFRT 参数输入；失败时写状态栏并返回 None。
    fn sfrt_param(
        &mut self,
        cx: &mut Context<Self>,
        index: usize,
        name: &str,
        positive: bool,
    ) -> Option<f64> {
        let text = self.sfrt_inputs[index].read(cx).value().to_string();
        match text.parse::<f64>() {
            Ok(value) if value.is_finite() && (!positive || value > 0.) => Some(value),
            _ => {
                self.status = if positive {
                    format!("{name} 必须是有限正数")
                } else {
                    format!("{name} 必须是有限数")
                }
                .into();
                None
            }
        }
    }

    /// 由面板输入构建算法参数（数值以输入为准，变体结构以当前选择为准）。
    fn sfrt_build_algorithm(&mut self, cx: &mut Context<Self>) -> Option<SfRtAlgorithm> {
        let template = self.sfrt_algorithm.clone();
        match template {
            SfRtAlgorithm::Lattice { pattern, clip, .. } => {
                let radius = self.sfrt_param(cx, 0, "球半径 R", true)?;
                let spacing = self.sfrt_param(cx, 1, "间距 D", true)?;
                Some(SfRtAlgorithm::Lattice {
                    pattern,
                    radius,
                    spacing,
                    offset: [0.0; 3],
                    rotation_deg: [0.0; 3],
                    clip,
                })
            }
            SfRtAlgorithm::Scart { mode, shell } => {
                let mode = match mode {
                    ScartMode::Margin { .. } => ScartMode::Margin {
                        mm: self.sfrt_param(cx, 2, "边界 Margin", true)?,
                    },
                    ScartMode::VolumeFraction { .. } => {
                        let fraction = self.sfrt_param(cx, 2, "体积分数", false)?;
                        if !(fraction > 0. && fraction < 1.) {
                            self.status = "体积分数必须在 0 到 1 之间".into();
                            return None;
                        }
                        ScartMode::VolumeFraction { fraction }
                    }
                };
                Some(SfRtAlgorithm::Scart { mode, shell })
            }
            SfRtAlgorithm::TomoDisk { .. } => {
                let radius = self.sfrt_param(cx, 3, "盘半径", true)?;
                let spacing_z = self.sfrt_param(cx, 4, "层间距", true)?;
                let thickness = self.sfrt_param(cx, 5, "盘厚度", true)?;
                let margin = self.sfrt_param(cx, 6, "边界 Margin", true)?;
                let ratio_text = self.sfrt_inputs[7].read(cx).value().to_string();
                let target_ratio = if ratio_text.trim().is_empty() {
                    None
                } else {
                    match ratio_text.parse::<f64>() {
                        Ok(value) if value.is_finite() && value > 0. => Some(value),
                        _ => {
                            self.status = "体积比必须是有限正数或留空".into();
                            return None;
                        }
                    }
                };
                Some(SfRtAlgorithm::TomoDisk {
                    radius,
                    spacing_z,
                    thickness,
                    margin,
                    target_ratio,
                })
            }
            SfRtAlgorithm::Cvt3D { clip, .. } => {
                let radius = self.sfrt_param(cx, 0, "球半径 R", true)?;
                let spacing = self.sfrt_param(cx, 1, "间距 D", true)?;
                Some(SfRtAlgorithm::Cvt3D {
                    radius,
                    spacing,
                    clip,
                })
            }
            SfRtAlgorithm::Nacvt {
                iterations, clip, ..
            } => {
                let ratio_text = self.sfrt_inputs[7].read(cx).value().to_string();
                let target_ratio = if ratio_text.trim().is_empty() {
                    None
                } else {
                    match ratio_text.parse::<f64>() {
                        Ok(value) if value.is_finite() && value > 0. => Some(value),
                        _ => {
                            self.status = "体积比必须是有限正数或留空".into();
                            return None;
                        }
                    }
                };
                Some(SfRtAlgorithm::Nacvt {
                    target_ratio,
                    iterations,
                    clip,
                })
            }
            SfRtAlgorithm::Sfrto { clip } => Some(SfRtAlgorithm::Sfrto { clip }),
        }
    }

    /// 解析环距离输入：逗号分隔正数（mm）；空输入回退默认 2/4 mm，非法项拒绝生成。
    fn sfrt_ring_distances(&mut self, cx: &mut Context<Self>) -> Option<Vec<f64>> {
        let text = self.sfrt_inputs[8].read(cx).value().to_string();
        let parts: Vec<&str> = text
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return Some(vec![2.0, 4.0]);
        }
        let mut distances = Vec::with_capacity(parts.len());
        for part in parts {
            match part.parse::<f64>() {
                Ok(value) if value.is_finite() && value > 0. => distances.push(value),
                _ => {
                    self.status = "环距离必须是逗号分隔的正数（如 2,4）".into();
                    return None;
                }
            }
        }
        Some(distances)
    }

    /// SFRT 生成：由目标 ROI 与参数构建请求，提交后台 lane 10。
    fn create_sfrt(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.sfrt_generating {
            return;
        }
        let Some(data) = self.data.clone() else {
            self.status = "未加载研究".into();
            cx.notify();
            return;
        };
        if self.session.is_none() {
            self.status = "无研究会话".into();
            cx.notify();
            return;
        }
        let Some(target) = self.sfrt_target() else {
            self.status = "请先选择目标 ROI".into();
            cx.notify();
            return;
        };
        let roi_id = target.id.clone();
        let base_name = target.name.clone();
        let Some(dicom_roi) = data.roi(&roi_id).cloned() else {
            self.status = "目标 ROI 不存在".into();
            cx.notify();
            return;
        };
        if dicom_roi.contours.is_empty() {
            self.status = "目标 ROI 无轮廓".into();
            cx.notify();
            return;
        }
        let Some(algorithm) = self.sfrt_build_algorithm(cx) else {
            cx.notify();
            return;
        };
        let rings = if self.sfrt_rings {
            match self.sfrt_ring_distances(cx) {
                Some(distances) => Some(RingsConfig {
                    prefix: "ring".into(),
                    distances,
                }),
                None => {
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        // CT 层 z 位置（患者坐标）：第 i 层位于 origin + i·dz·slice_dir。
        let slice_dir = (
            data.row_dir.1 * data.col_dir.2 - data.row_dir.2 * data.col_dir.1,
            data.row_dir.2 * data.col_dir.0 - data.row_dir.0 * data.col_dir.2,
            data.row_dir.0 * data.col_dir.1 - data.row_dir.1 * data.col_dir.0,
        );
        let ct_z: Vec<f64> = (0..data.slice_count)
            .map(|i| data.origin.2 + i as f64 * data.pixel_spacing.2 * slice_dir.2)
            .collect();
        let request = SfRtRequest {
            roi: RoiInput::from_dicom(&dicom_roi),
            algorithm,
            rings,
            body: self.sfrt_body,
            ct_z,
        };
        let revision = data.content_revision.clone();
        let ticket = self.requests.start(10);
        let tx = self.tx.clone();
        self.sfrt_generating = true;
        self.status = "正在生成 SFRT 轮廓…".into();
        self.submit_task(TaskKind::Sfrt, ticket.clone(), move || {
            let result = sfrt_core::run(&request, &ticket.cancel)
                .map(|result| SfrtUiResult { base_name, result });
            send_result(&tx, Event::SfrtDone(ticket, result, revision));
        });
        cx.notify();
    }

    /// 落地 SFRT 生成结果：ROI 追加到会话工作副本，重建 ROI 列表并失效几何与缓存。
    fn apply_sfrt_result(&mut self, ui: SfrtUiResult, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            self.status = "无研究会话".into();
            cx.notify();
            return;
        };
        let rois = ui.result.to_dicom_rois(&ui.base_name, 1);
        let count = rois.len();
        if count == 0 {
            self.status = Message::new(
                "SFRT 结果为空：请检查参数与目标 ROI",
                "SFRT result is empty: check parameters and target ROI",
            );
            cx.notify();
            return;
        }
        let outcome = {
            let mut guard = session.lock().unwrap_or_else(|error| error.into_inner());
            guard.add_rois(rois)
        };
        let snapshot = match outcome {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.status = Message::failure("sfrt_failed", error);
                cx.notify();
                return;
            }
        };
        self.invalidate(false);
        let previous: HashMap<RoiId, ([u8; 3], [bool; 3], bool)> = self
            .rois
            .iter()
            .map(|roi| (roi.id.clone(), (roi.color, roi.visible, roi.dvh_selected)))
            .collect();
        let mut fresh = 0usize;
        self.rois = snapshot
            .rois
            .iter()
            .map(|roi| {
                let id = snapshot.roi_id(roi);
                match previous.get(&id) {
                    Some((color, visible, dvh_selected)) => RoiView {
                        id,
                        name: roi.name.clone(),
                        color: *color,
                        visible: *visible,
                        dvh_selected: *dvh_selected,
                        picker: None,
                    },
                    None => {
                        let color = SFRT_COLORS[fresh % SFRT_COLORS.len()];
                        fresh += 1;
                        RoiView {
                            id,
                            name: roi.name.clone(),
                            color,
                            visible: [true, true, false],
                            dvh_selected: false,
                            picker: None,
                        }
                    }
                }
            })
            .collect();
        // 记录本批生成 ROI 的 id（快照尾部，按生成顺序），供 SFRT 模块结果列表展示。
        for roi in snapshot
            .rois
            .iter()
            .skip(snapshot.rois.len().saturating_sub(count))
        {
            let id = snapshot.roi_id(roi);
            if !self.sfrt_roi_ids.contains(&id) {
                self.sfrt_roi_ids.push(id);
            }
        }
        let struct_uid = snapshot.struct_uid.clone();
        for object in &mut self.objects {
            if object.modality == "RTSTRUCT" && object.uid == struct_uid {
                object.roi_count = snapshot.rois.len() as i32;
            }
        }
        // 几何已变更：线框与包围盒必须重建。
        self.meshes.clear();
        self.mesh_bounds.clear();
        self.bbox = None;
        self.data = Some(snapshot);
        self.tree_model.invalidate();
        self.request_slices();
        self.request_projection();
        let stats = ui.result.stats;
        self.status = Message::formatted(
            "sfrt_done",
            &[
                format!("{}", count),
                format!("{:.1}", stats.volume_ratio * 100.0),
                format!("{}", stats.elapsed_ms),
            ],
        );
        cx.notify();
    }

    fn wire_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.s();
        let weak = cx.entity().downgrade();
        let owner = cx.entity().downgrade();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.viewer_title(
                "wire-title",
                labels.text("3D 轮廓线框 · 双击最大化/恢复"),
                FocusedViewer::Wireframe,
                cx,
            ))
            .child(
                div()
                    .id("wire-view")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .bg(rgb(0x11151c))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            let p = [event.position.x.into(), event.position.y.into()];
                            this.last_pointer = Some(p);
                            this.selected_roi = this
                                .projected
                                .iter()
                                .filter_map(|roi| {
                                    camera::nearest_edge(&roi.vertices, &roi.mesh.edges, p, 12.)
                                        .map(|hit| (roi.id.clone(), hit.distance))
                                })
                                .min_by(|a, b| a.1.total_cmp(&b.1))
                                .map(|p| p.0);
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _, _| {
                            this.last_pointer =
                                Some([event.position.x.into(), event.position.y.into()])
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        let p = [event.position.x.into(), event.position.y.into()];
                        let previous = this.last_pointer.replace(p).unwrap_or(p);
                        let delta = [p[0] - previous[0], p[1] - previous[1]];
                        if event.pressed_button == Some(MouseButton::Right)
                            || event.modifiers.shift && event.dragging()
                        {
                            this.camera.pan_by(delta);
                            this.request_projection();
                        } else if event.dragging() {
                            this.camera.rotate_by(delta);
                            this.request_projection();
                        }
                        cx.notify();
                    }))
                    .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                        let dy = f32::from(event.delta.pixel_delta(px(20.)).y);
                        this.camera.zoom_by(if dy > 0. { 1.1 } else { 0.9 });
                        this.request_projection();
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let r = draw::rect(bounds);
                                let _ = weak.update(cx, |this, cx| {
                                    if this.wire_bounds != r {
                                        this.wire_bounds = r;
                                        this.request_projection();
                                        cx.notify();
                                    }
                                });
                            },
                            move |bounds, _, window, cx| {
                                let Some(view) = owner.upgrade() else {
                                    return;
                                };
                                let view = view.read(cx);
                                // 模块联动关注集：每帧重算，折叠即消失。
                                let focused_list = view.focused_rois();
                                let focused: HashSet<&RoiId> = focused_list.iter().collect();
                                for projected in &view.projected {
                                    let Some(roi) = view
                                        .rois
                                        .iter()
                                        .find(|r| r.id == projected.id && r.visible[1])
                                    else {
                                        continue;
                                    };
                                    let selected = view.selected_roi.as_ref() == Some(&roi.id)
                                        || focused.contains(&roi.id);
                                    let mut batches = std::collections::BTreeMap::<
                                        (u8, u16),
                                        Vec<[[f32; 2]; 2]>,
                                    >::new();
                                    for [a, b] in &projected.mesh.edges {
                                        let (Some(a), Some(b)) = (
                                            projected.vertices.get(*a as usize),
                                            projected.vertices.get(*b as usize),
                                        ) else {
                                            continue;
                                        };
                                        let depth = (a.depth_norm + b.depth_norm) * 0.5;
                                        let alpha =
                                            (70. + (1. - depth) * 160.).clamp(40., 255.) as u8;
                                        let width = if selected {
                                            2.4
                                        } else {
                                            (1. + (1. - depth) * 0.6).max(0.1)
                                        };
                                        let key = (alpha, (width * 100.).round() as u16);
                                        batches.entry(key).or_default().push([a.screen, b.screen]);
                                    }
                                    for ((alpha, width), segments) in batches {
                                        let mut color = draw::color(roi.color);
                                        color.a = alpha as f32 / 255.;
                                        draw::segments(
                                            window,
                                            &segments,
                                            color,
                                            width as f32 / 100.,
                                        );
                                    }
                                }
                                draw::text(
                                    window,
                                    cx,
                                    labels.text("轮廓线框 · 拖动旋转 · 右键平移 · 滚轮缩放"),
                                    [
                                        f32::from(bounds.origin.x) + 12.,
                                        f32::from(bounds.origin.y) + 10.,
                                    ],
                                    rgb(0x9ba9b9).into(),
                                    11.,
                                );
                            },
                        )
                        .size_full(),
                    ),
            )
            .into_any_element()
    }

    fn dvh_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.s();
        let (series, plot) = self.plot_series();
        let plot_key = self.plot_key();
        let tracker = self.tracker;
        let settings = self.plot_settings;
        let max_dose = self.max_dose();
        let relative_dose = settings.relative_dose && max_dose.is_finite() && max_dose > 0.;
        let roi_labels = self.roi_labels();
        let curves: Vec<_> = self
            .displayed_curves()
            .iter()
            .map(|c| {
                let color = self
                    .rois
                    .iter()
                    .find(|r| r.id == c.id)
                    .map_or(c.color, |r| r.color);
                let name = roi_labels
                    .get(&c.id)
                    .cloned()
                    .unwrap_or_else(|| c.name.clone());
                (name, color, c.id.number)
            })
            .collect();
        let dashed: Vec<_> = curves
            .iter()
            .map(|(_, _, number)| number % 2 == 0)
            .collect();
        let selected_curve = self
            .displayed_curves()
            .iter()
            .position(|curve| self.selected_roi.as_ref() == Some(&curve.id));
        let weak = cx.entity().downgrade();
        let weak_screen = cx.entity().downgrade();
        div()
            .id("dvh-view")
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(0x1a1a19))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let (series, bounds) = this.plot_series();
                    if let Some(point) = plot::nearest_point(
                        &series,
                        bounds,
                        this.plot_bounds,
                        [event.position.x.into(), event.position.y.into()],
                    ) {
                        let id = this
                            .displayed_indices()
                            .get(point.series_index)
                            .and_then(|index| this.curves.get(*index))
                            .map(|curve| curve.id.clone());
                        if let Some(id) = id {
                            this.select_roi(id, cx);
                        }
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let (series, bounds) = this.plot_series();
                this.tracker = plot::nearest_point(
                    &series,
                    bounds,
                    this.plot_bounds,
                    [event.position.x.into(), event.position.y.into()],
                );
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let r = draw::rect(bounds);
                        let _ = weak.update(cx, |this, _| {
                            this.plot_bounds = [
                                r[0] + 64.,
                                r[1] + 46.,
                                (r[2] - 95.).max(1.),
                                (r[3] - 105.).max(1.),
                            ]
                        });
                    },
                    move |bounds, _, window, cx| {
                        let r = draw::rect(bounds);
                        let rect = [
                            r[0] + 64.,
                            r[1] + 46.,
                            (r[2] - 95.).max(1.),
                            (r[3] - 105.).max(1.),
                        ];
                        let _ = weak_screen.update(cx, |this, _| {
                            this.plot_bounds = rect;
                        });
                        for i in 0..=5 {
                            let x = rect[0] + rect[2] * i as f32 / 5.;
                            let y = rect[1] + rect[3] * i as f32 / 5.;
                            draw::segments(
                                window,
                                &[
                                    [[x, rect[1]], [x, rect[1] + rect[3]]],
                                    [[rect[0], y], [rect[0] + rect[2], y]],
                                ],
                                rgb(0x34393d).into(),
                                0.6,
                            );
                            draw::text(
                                window,
                                cx,
                                dvh_dose_text(plot.x_max * i as f64 / 5., relative_dose),
                                [x - 12., rect[1] + rect[3] + 8.],
                                rgb(0xaeb7c2).into(),
                                11.,
                            );
                            draw::text(
                                window,
                                cx,
                                format!("{:.2}", plot.y_max * (5 - i) as f64 / 5.),
                                [r[0] + 8., y - 7.],
                                rgb(0xaeb7c2).into(),
                                11.,
                            );
                        }
                        draw::text(
                            window,
                            cx,
                            if settings.relative_volume {
                                labels.text("Volume (%)")
                            } else {
                                labels.text("Volume (cm³)")
                            },
                            [r[0] + 12., r[1] + 10.],
                            rgb(0xe1e7ee).into(),
                            12.,
                        );
                        draw::text(
                            window,
                            cx,
                            if relative_dose {
                                labels.text("Dose (% of grid max)")
                            } else {
                                labels.text("Dose (cGy)")
                            },
                            [rect[0] + rect[2] * 0.35, r[1] + r[3] - 26.],
                            rgb(0xe1e7ee).into(),
                            12.,
                        );
                        let screen = weak_screen
                            .update(cx, |this, _| {
                                this.screen_series(plot_key, plot, rect, &series, &dashed)
                            })
                            .unwrap_or_default();
                        for (index, prepared) in screen.iter().enumerate() {
                            if let Some((name, color, roi_number)) = curves.get(index) {
                                if *roi_number % 2 == 0 {
                                    draw::segments(
                                        window,
                                        &prepared.segments,
                                        draw::color(*color),
                                        if selected_curve == Some(index) {
                                            3.5
                                        } else {
                                            2.
                                        },
                                    );
                                } else {
                                    draw::path(
                                        window,
                                        &prepared.points,
                                        draw::color(*color),
                                        if selected_curve == Some(index) {
                                            3.5
                                        } else {
                                            2.
                                        },
                                    );
                                }
                                if series.len() <= 4 {
                                    if let Some(p) = prepared.points.get(prepared.points.len() / 3)
                                    {
                                        draw::text(
                                            window,
                                            cx,
                                            name.clone(),
                                            [p[0] + 6., p[1] - 18. - index as f32 * 2.],
                                            rgb(0xe1e7ee).into(),
                                            11.,
                                        );
                                    }
                                }
                            }
                        }
                        if let Some(tracker) = tracker {
                            if let Some((name, color, _)) = curves.get(tracker.series_index) {
                                let p = tracker.screen;
                                draw::segments(
                                    window,
                                    &[
                                        [[p[0], rect[1]], [p[0], rect[1] + rect[3]]],
                                        [[p[0] - 4., p[1]], [p[0] + 4., p[1]]],
                                    ],
                                    draw::color(*color),
                                    1.,
                                );
                                draw::text(
                                    window,
                                    cx,
                                    labels.format(
                                        "dvh_point",
                                        &[
                                            format!("{}", name),
                                            format!(
                                                "{} {}",
                                                dvh_dose_text(tracker.point[0], relative_dose),
                                                if relative_dose { "%" } else { "cGy" }
                                            ),
                                            format!("{:.3}", tracker.point[1]),
                                        ],
                                    ),
                                    [rect[0] + 8., rect[1] + 8.],
                                    rgb(0xf0efec).into(),
                                    12.,
                                );
                            }
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn viewer_title(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        viewer: FocusedViewer,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let maximized = self.workspace.maximized == Some(viewer);
        let max_id = match viewer {
            FocusedViewer::Image(axis) => format!("maximize-image-{axis}"),
            FocusedViewer::Wireframe => "maximize-wireframe".to_string(),
            FocusedViewer::Dvh => "maximize-dvh".to_string(),
        };
        let title = div()
            .id(id)
            .h_7()
            .flex_shrink_0()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .bg(rgb(0x252d39))
            .child(label.into())
            .child(
                // 包装层拦截 mouse-down 冒泡：双击最大化按钮只触发按钮点击，
                // 不与标题双击处理器叠加为双重 toggle。
                div()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_: &mut Desktop, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        button(
                            max_id,
                            self.s().text(if maximized { "还原" } else { "最大化" }),
                            maximized,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace.toggle_maximized(viewer);
                            this.tracker = None;
                            cx.notify();
                        })),
                    ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if event.click_count == 2 {
                        this.workspace.toggle_maximized(viewer);
                        this.tracker = None;
                        cx.notify();
                    }
                    cx.stop_propagation();
                }),
            );
        #[cfg(test)]
        let title = title.test_support();
        title.into_any_element()
    }

    fn roi_labels(&self) -> HashMap<&RoiId, String> {
        let mut counts = HashMap::new();
        for roi in &self.rois {
            *counts.entry(roi.name.trim()).or_insert(0_usize) += 1;
        }
        self.rois
            .iter()
            .map(|roi| {
                let name = roi.name.trim();
                let label = if name.is_empty() {
                    format!("{} · #{}", self.s().text("未命名结构"), roi.id.number)
                } else if counts[name] > 1 {
                    format!("{} · #{}", roi.name, roi.id.number)
                } else {
                    roi.name.clone()
                };
                (&roi.id, label)
            })
            .collect()
    }

    fn roi_details(&self, id: &RoiId, name: &str) -> String {
        self.s()
            .format("roi_details", &[name.into(), id.number.to_string()])
    }

    fn dvh_rows(&self) -> Vec<DvhTableRow> {
        let labels = self.roi_labels();
        let indices: HashMap<_, _> = self
            .curves
            .iter()
            .enumerate()
            .map(|(index, curve)| (&curve.id, index))
            .collect();
        let mut rows: Vec<_> = self
            .rois
            .iter()
            .enumerate()
            .map(|(roi_index, roi)| {
                let index = indices.get(&roi.id).copied();
                DvhTableRow {
                    index: roi_index,
                    id: roi.id.clone(),
                    name: roi.name.clone(),
                    display_name: labels[&roi.id].clone(),
                    color: roi.color,
                    show: roi.visible[2],
                    stats: index.and_then(|index| self.curve_stats(index)),
                    coverage: index
                        .and_then(|index| self.curves[index].coverage.sampled_fraction()),
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            let selected = if self.dvh_selected_first {
                b.show.cmp(&a.show)
            } else {
                std::cmp::Ordering::Equal
            };
            selected.then_with(|| match self.dvh_name_sort {
                DvhNameSort::Original => std::cmp::Ordering::Equal,
                DvhNameSort::Ascending => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                DvhNameSort::Descending => b.name.to_lowercase().cmp(&a.name.to_lowercase()),
            })
        });
        rows
    }

    fn dvh_table_checkbox(
        &self,
        id: String,
        roi: Option<RoiId>,
        value: Option<bool>,
        owner: WeakEntity<Desktop>,
    ) -> gpui_kit::base::Checkbox {
        use gpui_kit::base::CheckboxState;
        let state = value.map_or_else(
            || VisibilityState::from_values(self.rois.iter().map(|r| r.visible[2])),
            |value| VisibilityState::from_values([value]),
        );
        let (semantic, mark) = match state {
            VisibilityState::Hidden => (CheckboxState::Unchecked, " "),
            VisibilityState::Mixed => (CheckboxState::Indeterminate, "−"),
            VisibilityState::Visible => (CheckboxState::Checked, "✓"),
        };
        let label = self.s().text("显示");
        gpui_kit::base::Checkbox::new(ElementId::Name(id.into()))
            .state(semantic)
            .disabled(self.rois.is_empty() || self.loading)
            .accessibility_label(format!(
                "{label} · {} · {}",
                self.s().text(if roi.is_none() {
                    "全部 ROI"
                } else {
                    "当前 ROI"
                }),
                self.s().text(state.label())
            ))
            .flex()
            .items_center()
            .justify_center()
            .p_1()
            .child(
                div()
                    .w(px(14.))
                    .h(px(14.))
                    .border_1()
                    .rounded_sm()
                    .border_color(rgb(0x718096))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .on_change(move |_, _, _, cx| {
                cx.stop_propagation();
                let _ = owner.update(cx, |this, cx| {
                    this.toggle_dvh_selection(roi.as_ref(), cx);
                });
            })
    }

    fn dvh_table(&self, scroll: &ScrollHandle, owner: WeakEntity<Desktop>) -> AnyElement {
        let labels = self.s();
        let sort_owner = owner.clone();
        let name_owner = owner.clone();
        let name_label = format!(
            "{} {}",
            labels.text("ROI 名称"),
            match self.dvh_name_sort {
                DvhNameSort::Original => "↕",
                DvhNameSort::Ascending => "↑",
                DvhNameSort::Descending => "↓",
            }
        );
        let controls_header = div()
            .id("stats-controls-header")
            .h_12()
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(rgb(0x2b3442))
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_xs()
                    .child(
                        button(
                            "stats-selected-first",
                            labels.text("显示"),
                            self.dvh_selected_first,
                        )
                        .tooltip(labels.text("选中优先排列"))
                        .on_click(move |_, _, cx| {
                            let _ = sort_owner.update(cx, |this, cx| {
                                this.dvh_selected_first = !this.dvh_selected_first;
                                cx.notify();
                            });
                        }),
                    )
                    .child(self.dvh_table_checkbox(
                        "stats-show-all".into(),
                        None,
                        None,
                        owner.clone(),
                    )),
            )
            .child(
                div().flex_1().min_w_0().child(
                    button("stats-name-sort", name_label, false)
                        .tooltip(labels.text("按 ROI 名称升序/降序排列"))
                        .on_click(move |_, _, cx| {
                            let _ = name_owner.update(cx, |this, cx| {
                                this.dvh_name_sort = if this.dvh_name_sort == DvhNameSort::Ascending
                                {
                                    DvhNameSort::Descending
                                } else {
                                    DvhNameSort::Ascending
                                };
                                this.save_prefs();
                                cx.notify();
                            });
                        }),
                ),
            );
        // 固定表头/控制列；两个等高表体共享纵向偏移，指标表头和表体一起横向滚动。
        let mut controls = div()
            .id("stats-control-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .flex()
            .flex_col();
        let mut metrics_header = div()
            .id("stats-metrics-header")
            .h_12()
            .flex_shrink_0()
            .flex()
            .items_center()
            .bg(rgb(0x2b3442));
        for label in [
            "Volume cm³",
            "Min cGy",
            "Mean cGy",
            "Max cGy",
            "D98 cGy",
            "D50 cGy",
            "D2 cGy",
            "采样覆盖",
        ] {
            metrics_header = metrics_header.child(
                div()
                    .w(px(100.))
                    .flex_shrink_0()
                    .px_2()
                    .child(labels.text(label)),
            );
        }
        let mut metrics = div()
            .id("stats-metric-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(scroll)
            .flex()
            .flex_col();
        for row in self.dvh_rows() {
            let index = row.index;
            let selected = self.selected_roi.as_ref() == Some(&row.id);
            let id = row.id.clone();
            let focus_owner = owner.clone();
            let mut control = div()
                .h_8()
                .flex_shrink_0()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(rgb(0x303b4b));
            if selected {
                control = control.bg(rgb(0x243d5a));
            }
            control = control
                .child(
                    div()
                        .w(px(64.))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .child(self.dvh_table_checkbox(
                            format!("stats-show-{index}"),
                            Some(row.id.clone()),
                            Some(row.show),
                            owner.clone(),
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .w(px(8.))
                                .h(px(8.))
                                .flex_shrink_0()
                                .bg(draw::color(row.color)),
                        )
                        .child(
                            button(format!("stats-roi-{index}"), row.display_name, false)
                                .min_w_0()
                                .truncate()
                                .tooltip(self.roi_details(&row.id, &row.name))
                                .on_click(move |_, _, cx| {
                                    let _ = focus_owner
                                        .update(cx, |this, cx| this.select_roi(id.clone(), cx));
                                }),
                        ),
                );
            controls = controls.child(control);
            let mut metric = div()
                .h_8()
                .flex_shrink_0()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(rgb(0x303b4b));
            let values = row
                .stats
                .map(|s| [s.volume, s.min, s.mean, s.max, s.d98, s.d50, s.d2])
                .unwrap_or([None; 7]);
            for (column, value) in values.into_iter().enumerate() {
                metric = metric.child(
                    div()
                        .w(px(100.))
                        .flex_shrink_0()
                        .px_2()
                        .child(dvh_metric_text(value, column != 0)),
                );
            }
            metrics = metrics.child(
                metric.child(
                    div().w(px(100.)).flex_shrink_0().px_2().child(
                        row.coverage
                            .map_or_else(|| "—".into(), |v| format!("{:.0}%", v * 100.)),
                    ),
                ),
            );
        }
        #[cfg(test)]
        let controls_header = controls_header.test_support();
        #[cfg(test)]
        let controls = controls.test_support();
        #[cfg(test)]
        let metrics = metrics.test_support();
        #[cfg(test)]
        let metrics_header = metrics_header.test_support();
        let metrics_scroll = div()
            .id("stats-metrics-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_x_scroll()
            .child(
                div()
                    .w(px(800.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(metrics_header)
                    .child(metrics),
            );
        #[cfg(test)]
        let metrics_scroll = metrics_scroll.test_support();
        let table = div()
            .id("statistics-table")
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .text_xs()
            .child(
                div()
                    .w(px(320.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(controls_header)
                    .child(controls),
            )
            .child(metrics_scroll);
        #[cfg(test)]
        let table = table.test_support();
        table.into_any_element()
    }

    fn analysis_heading(&self, pane: AnalysisPane, cx: &mut Context<Self>) -> AnyElement {
        let (id, title) = match pane {
            AnalysisPane::Curves => ("analysis-max-curves", "曲线"),
            AnalysisPane::Statistics => ("analysis-max-stats", "剂量统计"),
        };
        let mut heading = div()
            .h_7()
            .flex_shrink_0()
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(div().flex_1().child(self.s().text(title)));
        if pane == AnalysisPane::Statistics {
            heading = heading.child(
                button("stats-definition", "cGy / cm³ ⓘ", false).tooltip(
                    self.s()
                        .text("原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例"),
                ),
            );
        }
        heading
            .child(
                button(
                    id,
                    self.s()
                        .text(if self.workspace.analysis_maximized == Some(pane) {
                            "恢复"
                        } else {
                            "放大"
                        }),
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.workspace.toggle_analysis_maximized(pane);
                    this.tracker = None;
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    fn dvh_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let wide = self.analysis_wide.get();
        let tabbed = self.workspace.analysis_mode == AnalysisMode::SideBySide
            && !wide
            && self.workspace.analysis_maximized.is_none();
        let mut tabs = div().flex().flex_wrap().items_center().gap_2().px_2();
        for (mode, id, label) in [
            (AnalysisMode::Curves, "analysis-curves-tab", "曲线"),
            (AnalysisMode::Statistics, "analysis-stats-tab", "剂量统计"),
            (AnalysisMode::SideBySide, "analysis-both-tab", "曲线+统计"),
        ] {
            if !wide && mode == AnalysisMode::SideBySide {
                continue;
            }
            let pane = if mode == AnalysisMode::Statistics {
                AnalysisPane::Statistics
            } else {
                AnalysisPane::Curves
            };
            let selected = if let Some(maximized) = self.workspace.analysis_maximized {
                mode != AnalysisMode::SideBySide && maximized == pane
            } else if tabbed {
                self.workspace.analysis_fallback == pane
            } else {
                self.workspace.analysis_mode == mode
            };
            tabs = tabs.child(
                button(id, self.s().text(label), selected).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if tabbed {
                            this.workspace.analysis_fallback = pane;
                        } else {
                            this.workspace.set_analysis_mode(mode);
                            this.save_prefs();
                        }
                        this.tracker = None;
                        cx.notify();
                    },
                )),
            );
        }
        tabs = tabs.child(
            button("show-batch-results", self.s().text("显示本批结果"), false)
                .disabled(self.curves.is_empty())
                .on_click(cx.listener(|this, _, _, cx| this.show_batch_results(cx))),
        );
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.viewer_title(
                "dvh-title",
                self.s().text("分析区 · 双击最大化/恢复"),
                FocusedViewer::Dvh,
                cx,
            ))
            .child(tabs);
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .p_2()
                .child(self.s().text("Step Gy"))
                .child(Input::new(&self.step_input).small().w(px(70.)))
                .child(
                    button(
                        "cumulative",
                        if self.plot_settings.differential {
                            self.s().text("微分")
                        } else {
                            self.s().text("累计")
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.plot_settings.differential = !this.plot_settings.differential;
                        this.dvh_cache.get_mut().presentation_changed();
                        this.tracker = None;
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "dose-unit",
                        if self.plot_settings.relative_dose {
                            self.s().text("Dose %")
                        } else {
                            self.s().text("Dose cGy")
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.plot_settings.relative_dose = !this.plot_settings.relative_dose;
                        this.dvh_cache.get_mut().presentation_changed();
                        this.tracker = None;
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "volume-unit",
                        if self.plot_settings.relative_volume {
                            self.s().text("Volume %")
                        } else {
                            self.s().text("Volume cm³")
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.plot_settings.relative_volume = !this.plot_settings.relative_volume;
                        this.dvh_cache.get_mut().presentation_changed();
                        this.tracker = None;
                        cx.notify();
                    })),
                )
                .child(
                    button("statistics", self.s().text("Statistics"), false)
                        .on_click(cx.listener(|this, _, _, cx| this.show_stats(cx))),
                )
                .child(
                    button("export", self.s().text("导出可见曲线"), false)
                        .tooltip(self.s().text("导出仅包含已有且显示开启的曲线"))
                        .disabled(
                            self.exporting
                                || self.computing_dvh
                                || self.displayed_curves().is_empty(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                ),
        );
        let show_curves = self.workspace.shows_dvh()
            && (!tabbed || self.workspace.analysis_fallback == AnalysisPane::Curves);
        let show_stats = self.workspace.shows_statistics()
            && (!tabbed || self.workspace.analysis_fallback == AnalysisPane::Statistics);
        let curves = if show_curves {
            let curves = div()
                .id("analysis-curves")
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.analysis_heading(AnalysisPane::Curves, cx))
                .child(self.dvh_view(cx));
            let roi_labels = self.roi_labels();
            let mut legend = div()
                .id("dvh-legend")
                .flex()
                .flex_wrap()
                .gap_3()
                .p_2()
                .max_h(px(48.))
                .flex_shrink_0()
                .overflow_y_scroll();
            for curve in self.displayed_curves() {
                let color = self
                    .rois
                    .iter()
                    .find(|r| r.id == curve.id)
                    .map_or(curve.color, |r| r.color);
                legend = legend.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().w_4().h(px(2.)).bg(draw::color(color)))
                        .child(
                            roi_labels
                                .get(&curve.id)
                                .cloned()
                                .unwrap_or_else(|| curve.name.clone()),
                        ),
                );
            }
            Some(curves.child(legend))
        } else {
            None
        };
        let stats = if show_stats {
            Some(
                div()
                    .id("analysis-statistics")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.analysis_heading(AnalysisPane::Statistics, cx))
                    .child(self.dvh_table(&self.stats_scroll, cx.entity().downgrade())),
            )
        } else {
            None
        };
        body = match (curves, stats) {
            (Some(curves), Some(stats)) => body.child(
                h_resizable("analysis-split")
                    .with_state(&self.analysis_split)
                    .child(
                        resizable_panel()
                            .size_range(px(280.)..px(f32::MAX))
                            .child(curves),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(400.)..px(f32::MAX))
                            .child(stats),
                    ),
            ),
            (Some(curves), None) => body.child(curves),
            (None, Some(stats)) => body.child(stats),
            (None, None) => body,
        };
        let empty = if !self
            .data
            .as_ref()
            .is_some_and(|data| data.dose_grid.is_some())
        {
            "当前未加载剂量"
        } else if self.computing_dvh {
            "DVH 计算中 · 当前为部分结果，不可导出"
        } else if self.curves.is_empty() {
            "未计算 · 勾选显示即自动计算并显示"
        } else if self.displayed_indices().is_empty() {
            "本批曲线全部隐藏 · 可点击显示本批结果"
        } else {
            ""
        };
        let batch_step = self
            .dvh_metadata
            .as_ref()
            .map_or_else(|| "—".into(), |m| format!("{} Gy", m.dose_step));
        let step_changed = self.dvh_metadata.as_ref().is_some_and(|metadata| {
            self.step_input.read(cx).value().parse::<f32>().ok() != Some(metadata.dose_step)
        });
        if step_changed {
            body = body.child(
                div()
                    .text_xs()
                    .px_2()
                    .child(self.s().text("步长已更改 · 按 Enter 重新计算已勾选的 ROI")),
            );
        }
        let mut status = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .text_xs()
            .px_2();
        if !empty.is_empty() {
            status = status.child(self.s().text(empty));
        }
        body =
            body.child(status.child(self.s().format("dvh_batch_step", &[batch_step])))
                .child(div().text_xs().px_2().child(self.s().text(
                    "DVH 剂量 % 基于当前剂量网格最大值；统计显示 cGy / cm³（内部计算使用 Gy）",
                )));
        let wide_state = self.analysis_wide.clone();
        let owner = cx.entity().downgrade();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(body)
            .on_children_prepainted(move |bounds, _, cx| {
                let wide = bounds
                    .first()
                    .is_some_and(|bounds| bounds.size.width >= px(1000.));
                if wide_state.replace(wide) != wide {
                    let owner = owner.clone();
                    cx.defer(move |cx| {
                        let _ = owner.update(cx, |_, cx| cx.notify());
                    });
                }
            })
            .id("analysis-panel")
            .into_any_element()
    }

    /// 右侧模块面板顺序：SFRT 工作区时 SFRT 前置到「信息」之后（第二位置），
    /// 其余工作区保持 `Module::ALL` 默认顺序。
    fn module_order(&self) -> [Module; 7] {
        if self.workspace.tab == WorkspaceTab::Sfrt {
            [
                Module::Plan,
                Module::Sfrt,
                Module::Isodose,
                Module::Window,
                Module::Dvh,
                Module::Wash,
                Module::Spatial,
            ]
        } else {
            Module::ALL
        }
    }

    /// 右侧模块面板：按模块顺序渲染可折叠区段；启停在视图→模块菜单，展开状态持久化。
    fn module_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        // 宽度由外层容器（可拖拽分组或紧凑模式包装）提供。
        let mut panel = div()
            .id("workspace-inspector")
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .bg(rgb(0x202630))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.s().text("模块"))
                    .child(
                        button("inspector-close", self.s().text("关闭"), false).on_click(
                            cx.listener(|this, _, window, cx| {
                                if WorkspaceState::is_compact(window.viewport_size().width.into()) {
                                    this.workspace.compact_panel = None;
                                } else {
                                    this.workspace.inspector_open = false;
                                }
                                this.save_prefs();
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }),
                        ),
                    ),
            );
        for module in self.module_order() {
            if !self.module_prefs.is_enabled(module) {
                continue;
            }
            panel = panel.child(self.module_section(module, cx));
        }
        panel.text_xs().into_any_element()
    }

    /// 单点分发：新增模块 = 一个枚举变体 + 此处一个分支 + 一个 `*_section` 函数。
    fn module_section(&self, module: Module, cx: &mut Context<Self>) -> AnyElement {
        let open = self.module_prefs.is_open(module);
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                button(
                    format!("module-toggle-{}", module.key()),
                    if open { "▾" } else { "▸" },
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_module_open(module, cx);
                })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.s().text(module.label())),
            );
        let mut section = div()
            .id(format!("module-{}", module.key()))
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(rgb(0x303b4b))
            .child(div().p_2().child(header));
        if open {
            let body = match module {
                Module::Plan => self.plan_section(cx),
                Module::Isodose => self.isodose_section(cx),
                Module::Window => self.window_section(cx),
                Module::Dvh => self.dvh_section(cx),
                Module::Wash => self.wash_section(cx),
                Module::Spatial => self.spatial_section(cx),
                Module::Sfrt => self.sfrt_section(cx),
            };
            section = section.child(div().px_2().pb_2().child(body));
        }
        section.into_any_element()
    }

    /// 当前树选择对应的目标类型；供「信息」面板动态分发。
    fn selected_tree_target(&self) -> SelectedTreeTarget {
        let Some(key) = self.tree_focus.as_deref() else {
            return SelectedTreeTarget::None;
        };
        if key == "ct" {
            return SelectedTreeTarget::Image;
        }
        if let Some(index) = self.object_index_for_key(key) {
            return match self.objects[index].modality.as_str() {
                "RTSTRUCT" => SelectedTreeTarget::Struct,
                "RTDOSE" => SelectedTreeTarget::Dose,
                "RTPLAN" => SelectedTreeTarget::Plan,
                _ => SelectedTreeTarget::None,
            };
        }
        SelectedTreeTarget::None
    }

    /// 「信息」面板：依树选择动态显示关键内容（影像/结构/剂量/计划），
    /// 未选中对象时回退到计划名 + 剂量概要。
    fn plan_section(&self, _cx: &mut Context<Self>) -> AnyElement {
        let mut view = div().flex().flex_col().gap_1();
        match self.selected_tree_target() {
            SelectedTreeTarget::Image => {
                if let Some(data) = &self.data {
                    view = view
                        .child(format!(
                            "{}: {} × {} × {}",
                            self.s().text("影像尺寸"),
                            data.width,
                            data.height,
                            data.slice_count
                        ))
                        .child(format!(
                            "{}: {:.2} × {:.2} × {:.2} mm",
                            self.s().text("体素间距"),
                            data.pixel_spacing.0,
                            data.pixel_spacing.1,
                            data.pixel_spacing.2
                        ));
                } else {
                    view = view.child(self.s().text("暂无影像数据，请先导入研究。"));
                }
            }
            SelectedTreeTarget::Struct => {
                let index = self
                    .tree_focus
                    .as_deref()
                    .and_then(|key| self.object_index_for_key(key));
                if let Some(index) = index {
                    let object = &self.objects[index];
                    view = view.child(object.label.clone()).child(format!(
                        "{}: {}",
                        self.s().text("ROI 数量"),
                        object.roi_count
                    ));
                }
            }
            SelectedTreeTarget::Dose => {
                if let Some(data) = &self.data {
                    let label = self
                        .tree_focus
                        .as_deref()
                        .and_then(|key| self.object_index_for_key(key))
                        .map(|index| self.objects[index].label.clone());
                    if let Some(info) = self.dose_basic_info(data, label.as_deref()) {
                        view = view.child(info);
                    }
                }
            }
            SelectedTreeTarget::Plan => {
                if let Some(data) = &self.data {
                    if let Some(info) = self.beam_info(data) {
                        view = view.child(info);
                    }
                }
            }
            SelectedTreeTarget::None => {
                if let Some(data) = &self.data {
                    view = view
                        .child(self.s().format("plan", &[format!("{}", data.plan_name)]))
                        .child(if data.dose_grid.is_some() {
                            self.s()
                                .format("dose_summary", &[format!("{:.2}", data.total_dose)])
                        } else {
                            self.s().text("当前未加载剂量").into()
                        });
                } else {
                    view = view.child(self.s().text("暂无影像数据，请先导入研究。"));
                }
            }
        }
        view.into_any_element()
    }

    fn isodose_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let max = self.max_dose();
        let has_dose = max.is_finite() && max > 0.;
        let mut view = div().id("isodose-section").flex().flex_col().gap_3();
        let mut units = div()
            .id("isodose-unit")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3();
        for (absolute, id, label) in [
            (false, "isodose-relative", self.s().text("相对 %")),
            (true, "isodose-absolute", self.s().text("绝对 Gy")),
        ] {
            let owner = cx.entity().downgrade();
            units = units.child(
                gpui_kit::component::radio::Radio::new(id)
                    .label(label)
                    .small()
                    .checked(self.doses.absolute == absolute)
                    .disabled(absolute && !has_dose)
                    .on_change(move |_, _, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            // 仅改变显示单位；原有 dose_display_key 在 render 中同步输入。
                            this.doses.absolute = absolute;
                            cx.notify();
                        });
                    }),
            );
        }
        view = view
            .child(units)
            .child(
                div().text_xs().text_color(rgb(0x9faebe)).child(
                    self.s()
                        .text("等剂量百分比以剂量网格最大值归一化，非处方剂量。"),
                ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9faebe))
                    .child(self.s().text("修改数值后按 Enter 提交")),
            )
            .child(self.dose_checkbox(None, cx));
        if !has_dose {
            view = view.child(self.s().text("当前未加载剂量"));
        }
        let mut levels = div().id("dose-level-rows").flex().flex_col().gap_2();
        for (i, percentage) in self.doses.percentages.iter().enumerate() {
            let [r, g, b] = rtview_core::slice::isodose_color(*percentage);
            levels = levels.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.dose_checkbox(Some(i), cx))
                    .child(
                        Input::new(&self.dose_inputs[i])
                            .small()
                            .w(px(75.))
                            .disabled(!has_dose),
                    )
                    .child(div().w(px(20.)).text_xs().child(if self.doses.absolute {
                        "Gy"
                    } else {
                        "%"
                    }))
                    .child(
                        div()
                            .w(px(24.))
                            .h(px(16.))
                            .rounded_sm()
                            .flex_shrink_0()
                            .bg(rgb((u32::from(r) << 16)
                                | (u32::from(g) << 8)
                                | u32::from(b))),
                    ),
            );
        }
        view = view.child(levels);
        #[cfg(test)]
        let view = view.test_support();
        view.into_any_element()
    }

    fn window_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut view = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(self.s().text("WC"))
                    .child(format!("{:.0}", self.center))
                    .child(self.s().text("WW"))
                    .child(format!("{:.0}", self.width)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9faebe))
                    .child(self.s().text("WC/WW 输入在顶部工具栏；此处预设一键套用。")),
            );
        for (name, center, width) in [
            ("Head", 40., 80.),
            ("Abdomen", 40., 350.),
            ("Lung", -600., 1500.),
            ("Bone", 400., 2000.),
        ] {
            view = view.child(
                button(format!("window-preset-{name}"), self.s().text(name), false).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.set_window(center, width, window, cx)
                    }),
                ),
            );
        }
        view.into_any_element()
    }

    fn dvh_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let owner = cx.entity().downgrade();
        let mut view = div().flex().flex_col().gap_2();
        view = view.child(
            div()
                .flex()
                .gap_1()
                .child(
                    button(
                        "module-dvh-selected-first",
                        self.s().text("选中优先"),
                        self.dvh_selected_first,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dvh_selected_first = !this.dvh_selected_first;
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "module-dvh-name-sort",
                        match self.dvh_name_sort {
                            DvhNameSort::Original => "顺序",
                            DvhNameSort::Ascending => "名称 ↑",
                            DvhNameSort::Descending => "名称 ↓",
                        },
                        false,
                    )
                    .tooltip(self.s().text("循环 原始顺序 / 名称升序 / 名称降序"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dvh_name_sort = match this.dvh_name_sort {
                            DvhNameSort::Original => DvhNameSort::Ascending,
                            DvhNameSort::Ascending => DvhNameSort::Descending,
                            DvhNameSort::Descending => DvhNameSort::Original,
                        };
                        this.save_prefs();
                        cx.notify();
                    })),
                ),
        );
        let mut rows = div().flex().flex_col();
        let mut count = 0;
        for row in self.dvh_rows() {
            count += 1;
            let id = row.id.clone();
            let selected = self.selected_roi.as_ref() == Some(&row.id);
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(self.dvh_table_checkbox(
                        format!("module-dvh-show-{}", row.index),
                        Some(row.id.clone()),
                        Some(row.show),
                        owner.clone(),
                    ))
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .flex_shrink_0()
                            .bg(draw::color(row.color)),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            button(
                                format!("module-dvh-roi-{}", row.index),
                                row.display_name,
                                selected,
                            )
                            .min_w_0()
                            .truncate()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.select_roi(id.clone(), cx)),
                            ),
                        ),
                    ),
            );
        }
        if count == 0 {
            rows = rows.child(self.s().text("暂无已加载 ROI"));
        }
        view = view.child(rows).child(
            div()
                .flex()
                .gap_1()
                .child(
                    button("module-dvh-statistics", self.s().text("剂量统计"), false)
                        .on_click(cx.listener(|this, _, _, cx| this.show_stats(cx))),
                )
                .child(
                    button("module-dvh-export", self.s().text("导出可见曲线"), false)
                        .disabled(
                            self.exporting
                                || self.computing_dvh
                                || self.displayed_curves().is_empty(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                ),
        );
        view.into_any_element()
    }

    fn wash_section(&self, _cx: &mut Context<Self>) -> AnyElement {
        let max = self.max_dose();
        let has_dose = max.is_finite() && max > 0.;
        let wash = div()
            .id("color-wash-opacity")
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .child(self.s().text("色洗不透明度"))
                    .child(if self.wash_opacity <= 0. {
                        format!("0% · {}", self.s().text("色洗关闭"))
                    } else {
                        format!("{:.0}%", self.wash_opacity.clamp(0., 1.) * 100.)
                    }),
            )
            .child(Slider::new(&self.wash_slider).disabled(!has_dose));
        #[cfg(test)]
        let wash = wash.test_support();
        wash.into_any_element()
    }

    fn spatial_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut view = div().flex().flex_col().gap_1();
        if let Some(focus) = &self.spatial_focus {
            view = view.child(self.s().format(
                "focus",
                &[
                    format!("{:.2}", focus.patient[0]),
                    format!("{:.2}", focus.patient[1]),
                    format!("{:.2}", focus.patient[2]),
                    format!("{:?}", focus.voxel),
                    format!("{}", focus.revision),
                ],
            ));
        }
        if let Some(error) = self.spatial_error {
            view = view.child(
                self.s()
                    .format("spatial_error", &[self.s().text(error).into()]),
            );
        }
        view = view.child(
            button("module-fit-selected", self.s().text("适应选中 ROI"), false)
                .disabled(!self.menu_state().fit_selected)
                .on_click(cx.listener(|this, _, _, cx| this.fit_wireframe(true, cx))),
        );
        view.into_any_element()
    }

    /// 面板收起后的细条：点击恢复对应面板，仅非紧凑模式渲染。
    fn panel_edge(&self, panel: CompactPanel, cx: &mut Context<Self>) -> AnyElement {
        let (id, arrow) = match panel {
            CompactPanel::Sidebar => ("sidebar-edge", "›"),
            CompactPanel::Inspector => ("inspector-edge", "‹"),
        };
        let edge = div()
            .id(id)
            .w(px(16.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(0x202630))
            .hover(|this| this.bg(rgb(0x2b3442)))
            .on_click(cx.listener(move |this, _, window, cx| {
                match panel {
                    CompactPanel::Sidebar => this.workspace.sidebar_open = true,
                    CompactPanel::Inspector => this.workspace.inspector_open = true,
                }
                this.save_prefs();
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .child(arrow);
        #[cfg(test)]
        let edge = edge.test_support();
        edge.into_any_element()
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        // 左栏不设「患者」页签头，数据树完全占据。
        let content = match self.workspace.sidebar_tab {
            SidebarTab::DisplaySet => self.display_set(cx),
        };
        let sidebar = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3();
        let sidebar = sidebar.overflow_y_scroll().child(content);
        #[cfg(test)]
        let sidebar = sidebar.test_support();
        // 宽度由外层容器（可拖拽分组或紧凑模式包装）提供。
        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(rgb(0x202630))
            .child(
                button("sidebar-close", self.s().text("收起"), false).on_click(cx.listener(
                    |this, _, window, cx| {
                        if WorkspaceState::is_compact(window.viewport_size().width.into()) {
                            this.workspace.compact_panel = None;
                        } else {
                            this.workspace.sidebar_open = false;
                        }
                        this.save_prefs();
                        window.focus(&this.focus, cx);
                        cx.notify();
                    },
                )),
            )
            .child(sidebar)
            .into_any_element()
    }

    /// P4-3：患者列表——点击切换当前患者，× 关闭对应患者。
    fn patient_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().id("patient-list").flex().flex_col().gap_1();
        for (index, patient) in self.patients.iter().enumerate() {
            let current = self.current == Some(index);
            let mut row = div()
                .id(format!("patient-row-{index}"))
                .flex()
                .items_center()
                .gap_1()
                .bg(rgb(if current { 0x2c3a4f } else { 0x252d39 }))
                .rounded_sm()
                .px_2()
                .py_1();
            let switch = div()
                .id(format!("patient-switch-{index}"))
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .text_sm()
                .truncate()
                .child(patient.name.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_patient(index, cx);
                    cx.notify();
                }));
            #[cfg(test)]
            let switch = switch.test_support();
            row = row.child(switch);
            row = row.child(
                button(format!("patient-close-{index}"), "×", false).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.close_patient_at(index, window, cx);
                    },
                )),
            );
            list = list.child(row);
        }
        #[cfg(test)]
        let list = list.test_support();
        list.into_any_element()
    }

    fn rt_selector(&self, modality: &str, cx: &mut Context<Self>) -> AnyElement {
        let modality = modality.to_owned();
        let uid = self
            .data
            .as_ref()
            .map(|data| match modality.as_str() {
                "RTSTRUCT" => data.struct_uid.as_str(),
                "RTPLAN" => data.plan_uid.as_str(),
                _ => data.dose_uid.as_str(),
            })
            .unwrap_or("");
        let objects: Vec<_> = self
            .objects
            .iter()
            .filter(|object| object.modality == modality)
            .collect();
        let name = |object: &RtObjectInfo| {
            if object.label.trim().is_empty() {
                object.file_name.clone()
            } else {
                object.label.clone()
            }
        };
        let selected = objects.iter().find(|object| object.uid == uid);
        let label = selected.map(|object| name(object)).unwrap_or_else(|| {
            if !uid.is_empty() {
                return self.s().text("成功加载").to_owned();
            }
            self.s()
                .text(match modality.as_str() {
                    "RTSTRUCT" => "未加载结构",
                    "RTPLAN" => "未加载计划",
                    _ => "未加载剂量",
                })
                .to_owned()
        });
        let mut choices = vec![(None, self.s().text("自动").to_owned(), false, false)];
        let mut uid_counts = HashMap::new();
        let mut name_counts = HashMap::new();
        for object in &objects {
            *uid_counts.entry(object.uid.as_str()).or_insert(0usize) += 1;
            let name = if object.label.trim().is_empty() {
                &object.file_name
            } else {
                &object.label
            };
            *name_counts.entry(name.as_str()).or_insert(0usize) += 1;
        }
        if modality == "RTDOSE" {
            choices.push((
                Some(String::new()),
                self.s().text("不加载").to_owned(),
                self.selection.dose_uid.as_deref() == Some(""),
                false,
            ));
        }
        for object in &objects {
            let duplicate = uid_counts[object.uid.as_str()] > 1;
            let mut label = name(object);
            if name_counts[label.as_str()] > 1 {
                label = format!("{} · {}", label, object.file_name);
            }
            if duplicate {
                label.push_str(self.s().text("（UID 重复，引用有歧义）"));
            }
            choices.push((
                Some(object.uid.clone()),
                label,
                !duplicate && !uid.is_empty() && object.uid == uid,
                duplicate || object.uid.is_empty(),
            ));
        }
        let owner = cx.entity().downgrade();
        let source = self
            .data
            .as_ref()
            .map(|data| data.ct_content_revision.clone());
        button(format!("rt-select-{modality}"), format!("{label} ▾"), false)
            .w_full()
            .min_w_0()
            .truncate()
            .tooltip(format!("{label}"))
            .disabled(self.loading || self.session.is_none())
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu;
                for (uid, label, checked, disabled) in &choices {
                    let owner = owner.clone();
                    let source = source.clone();
                    let uid = uid.clone();
                    let modality = modality.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(*checked)
                            .disabled(*disabled)
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    if this
                                        .data
                                        .as_ref()
                                        .map(|data| data.ct_content_revision.clone())
                                        != source
                                    {
                                        return;
                                    }
                                    if let Some(uid) = uid.as_ref().filter(|uid| !uid.is_empty()) {
                                        if !this.objects.iter().any(|object| {
                                            object.modality == modality && &object.uid == uid
                                        }) {
                                            return;
                                        }
                                    }
                                    this.select_rt(&modality, uid.clone(), cx);
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    /// 树行事件（鼠标点击与键盘导航）单点应用。
    fn apply_tree_event(&mut self, event: TreeEvent, cx: &mut Context<Self>) {
        match event {
            TreeEvent::Toggle(key) => {
                if !self.display_collapsed.remove(&key) {
                    self.display_collapsed.insert(key);
                }
            }
            TreeEvent::Activate(key) => {
                self.tree_focus = Some(key.clone());
                // 对象行激活同时加载对应 RT 对象（复选框幂等；空/重复 UID 交由下拉消歧）。
                if let Some(index) = self.object_index_for_key(&key) {
                    let (modality, uid) = {
                        let object = &self.objects[index];
                        (
                            object.modality.clone(),
                            if object.uid.is_empty() {
                                None
                            } else {
                                Some(object.uid.clone())
                            },
                        )
                    };
                    self.select_rt(&modality, uid, cx);
                }
            }
            TreeEvent::Move(direction) => self.tree_move(direction),
            TreeEvent::Clear => {
                self.selected_roi = None;
                self.tree_focus = None;
            }
        }
        cx.notify();
    }

    /// 键盘导航：Up/Down 按显示顺序步进可见行，Left/Right 收起/展开或升降层级。
    fn tree_move(&mut self, direction: TreeDirection) {
        let Some(focus_key) = self.tree_focus.clone() else {
            return;
        };
        let nodes = self
            .tree_model
            .nodes(&self.objects, self.data.as_deref(), self.lang);
        let mut rows = Vec::new();
        flatten_visible(&nodes, &self.display_collapsed, None, &mut rows);
        let Some(current) = rows.iter().position(|row| row.key == focus_key) else {
            // 焦点行已不存在（树重建或父级收起），清除焦点。
            self.tree_focus = None;
            return;
        };
        let collapsed_key = format!("data:{}", focus_key);
        // 可展开性：有子节点，或已加载对象行/已加载结构容器（展开区为 ROI 表/信息面板）。
        let expandable = rows[current].has_children || self.node_expandable(&rows[current].key);
        match direction {
            TreeDirection::Up | TreeDirection::Down => {
                // 按显示顺序步进全部可见行（标准树导航，可跨分组边界；
                // 避免分组各仅一个子节点时无法跨组移动）。
                let target = match direction {
                    TreeDirection::Down => current.checked_add(1),
                    _ => current.checked_sub(1),
                };
                if let Some(row) = target.and_then(|index| rows.get(index)) {
                    self.tree_focus = Some(row.key.clone());
                }
            }
            TreeDirection::Right => {
                if !expandable {
                    return;
                }
                if self.display_collapsed.remove(&collapsed_key) {
                    return; // 原为收起：本次按键展开。
                }
                if let Some(&first) = rows[current].children.first() {
                    self.tree_focus = Some(rows[first].key.clone());
                }
            }
            TreeDirection::Left => {
                if expandable && !self.display_collapsed.contains(&collapsed_key) {
                    self.display_collapsed.insert(collapsed_key);
                    return; // 原为展开：本次按键收起。
                }
                if let Some(parent) = rows[current].parent {
                    self.tree_focus = Some(rows[parent].key.clone());
                }
            }
        }
    }

    fn display_set(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut sidebar = div()
            .id("sidebar-display-view")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_3();
        // P4-3：加载多个患者时显示患者列表。
        if !self.patients.is_empty() {
            sidebar = sidebar.child(self.patient_list(cx));
        }
        // P5 #1：RustStation 式数据树——患者根节点；CT/RP/RD/RS 同级平铺，
        // 依赖关系由 related_object_indices 后台计算做连带高亮，不嵌套。
        sidebar = sidebar.child(self.data_tree(cx));
        if let Some(data) = &self.data {
            let warnings = crate::display_tree::loaded_relationship_warnings(
                &self.objects,
                &data.struct_uid,
                &data.plan_uid,
                &data.dose_uid,
            );
            if !warnings.is_empty() {
                let warning = warnings
                    .iter()
                    .map(|warning| self.s().text(warning))
                    .collect::<Vec<_>>()
                    .join("\n");
                sidebar = sidebar.child(
                    div()
                        .id("loaded-relationship-warning")
                        .text_xs()
                        .child(warning),
                );
            }
        }
        #[cfg(test)]
        let sidebar = sidebar.test_support();
        sidebar.into_any_element()
    }

    /// P5 #1：数据树容器——`rtview-tree` 键上下文与焦点；焦点对象的 UID 引用链做连带高亮。
    fn data_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let nodes = self
            .tree_model
            .nodes(&self.objects, self.data.as_deref(), self.lang);
        let related: HashSet<usize> = self
            .tree_focus
            .as_ref()
            .and_then(|key| self.object_index_for_key(key))
            .map(|index| {
                crate::display_tree::related_object_indices(&self.objects, index)
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default();
        let mut tree = div()
            .id("sidebar-tree")
            .key_context("rtview-tree")
            .track_focus(&self.tree_handle)
            .flex()
            .flex_col()
            .gap_1();
        for node in nodes.iter() {
            tree = tree.child(self.tree_node(node, 0, &related, cx));
        }
        #[cfg(test)]
        let tree = tree.test_support();
        tree.into_any_element()
    }

    /// 单个树行：缩进、展开箭头、对象复选框、标签与该 modality 首行的选择下拉。
    fn tree_node(
        &self,
        node: &crate::display_tree::DisplayNode,
        depth: usize,
        related: &HashSet<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed = self
            .display_collapsed
            .contains(&format!("data:{}", node.key));
        // 分组（有子节点）与已加载对象行均可展开。
        let expandable = !node.children.is_empty() || self.node_expandable(&node.key);
        let row_id = self.tree_row_id(node, depth);
        let focused = self.tree_focus.as_deref() == Some(node.key.as_str());
        let is_related = node.object.is_some_and(|index| related.contains(&index));
        let mut row = div()
            .id(row_id)
            .flex()
            .items_center()
            .gap_1()
            .rounded_sm()
            .px_1();
        // 缩进标记线：每层级一条竖线，逐行连接形成层级引导线。
        if depth > 0 {
            let mut guides = div().flex().flex_row().flex_shrink_0().self_stretch();
            for _ in 0..depth {
                guides = guides.child(
                    div()
                        .w(px(12.))
                        .self_stretch()
                        .flex()
                        .justify_center()
                        .child(div().w(px(1.)).self_stretch().bg(rgb(0x2f3d4d))),
                );
            }
            row = row.child(guides);
        }
        if focused {
            row = row.bg(rgb(0x243d5a));
        } else if is_related {
            row = row.bg(rgb(0x2c3a4f));
        }
        if expandable {
            let collapsed_key = format!("data:{}", node.key);
            row = row.child(
                button(
                    format!("tree-expand-{}", node.key),
                    if collapsed { "▸" } else { "▾" },
                    false,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.apply_tree_event(TreeEvent::Toggle(collapsed_key.clone()), cx);
                })),
            );
        }
        if let Some(index) = node.object {
            let object = &self.objects[index];
            row = row.child(self.object_checkbox(&node.key, object, cx));
        }
        // 行标签保持简洁；剂量/Beam 详情移至右侧「信息」按选择动态显示。
        let label = node.label.clone();
        let key = node.key.clone();
        if depth == 0 && self.data.is_some() {
            let details = self.data.as_ref().map(|data| {
                self.s().format(
                    "patient_summary",
                    &[
                        data.plan_name.clone(),
                        format!("{:.2}", data.total_dose),
                        data.fractions.to_string(),
                        data.machine_id.clone(),
                    ],
                )
            });
            let label = button("loaded-context", label, false)
                .w_full()
                .min_w_0()
                .truncate()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_tree_event(TreeEvent::Activate(key.clone()), cx);
                    window.focus(&this.tree_handle, cx);
                }));
            let label = match details {
                Some(details) => label.tooltip(details),
                None => label,
            };
            row = row.child(label);
        } else {
            let label_div = div()
                .id(format!("tree-label-{}", node.key))
                .flex_1()
                .min_w_0()
                .text_sm()
                .truncate()
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_tree_event(TreeEvent::Activate(key.clone()), cx);
                    window.focus(&this.tree_handle, cx);
                }));
            #[cfg(test)]
            let label_div = label_div.test_support();
            row = row.child(label_div);
        }
        // 每个 modality 的首行携带 rt_selector 下拉（自动 / 不加载 / 重复 UID 消歧）。
        if let Some(index) = node.object {
            let object = &self.objects[index];
            let modality = object.modality.as_str();
            let first = self
                .objects
                .iter()
                .position(|other| other.modality == modality)
                == Some(index);
            if first && matches!(modality, "RTPLAN" | "RTDOSE" | "RTSTRUCT") {
                row = row.child(
                    div()
                        .w(px(110.))
                        .flex_shrink_0()
                        .child(self.rt_selector(modality, cx)),
                );
            }
        }
        #[cfg(test)]
        let row = row.test_support();
        // 仅已加载对象行/已加载结构容器展开附加信息区；分组只渲染子节点。
        let show_expand = !collapsed && expandable && (node.object.is_some() || node.loaded_struct);
        let has_children = !collapsed && !node.children.is_empty();
        // 叶子行无展开区且无子节点：直接返回行，省去一层 flex_col 包裹（减少 taffy 节点）。
        if !show_expand && !has_children {
            return row.into_any_element();
        }
        let mut column = div().flex().flex_col().gap_1();
        column = column.child(row.into_any_element());
        if show_expand {
            column = column.child(self.tree_expand_area(node, cx));
        }
        for child in &node.children {
            column = column.child(self.tree_node(child, depth + 1, related, cx));
        }
        column.into_any_element()
    }

    /// 行 id：根行与各 modality 首行保留旧 id；其余为 `tree-row-{key}`。
    fn tree_row_id(&self, node: &crate::display_tree::DisplayNode, depth: usize) -> String {
        if depth == 0 {
            return "patient-info".to_owned();
        }
        if node.key == "ct" {
            return "patient-ct".to_owned();
        }
        if let Some(index) = node.object {
            let modality = self.objects[index].modality.as_str();
            let first = self
                .objects
                .iter()
                .position(|object| object.modality == modality)
                == Some(index);
            if first {
                match modality {
                    "RTPLAN" => return "patient-plan".to_owned(),
                    "RTDOSE" => return "patient-dose".to_owned(),
                    "RTSTRUCT" => return "patient-rs".to_owned(),
                    _ => {}
                }
            }
        }
        format!("tree-row-{}", node.key)
    }

    /// 展开区：仅 RS 已加载行/已加载结构容器显示 ROI 工具栏与表格（ROI 内容保留）；
    /// 剂量/Beam 信息已移至右侧「信息」，按树选择动态显示。
    fn tree_expand_area(
        &self,
        node: &crate::display_tree::DisplayNode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_rs = node.loaded_struct
            || node.object.is_some_and(|index| {
                let object = &self.objects[index];
                object.modality == "RTSTRUCT" && self.object_loaded(object)
            });
        let mut area = div().flex().flex_col().gap_2().pl(px(24.));
        if is_rs && !self.rois.is_empty() {
            area = area.child(self.roi_toolbar(cx));
            area = area.child(self.roi_tree(cx));
        }
        area.into_any_element()
    }

    /// 剂量基础信息（原侧栏 RD 区面板）；`rd_label` 为选中剂量对象的显示名。
    fn dose_basic_info(&self, data: &DicomData, rd_label: Option<&str>) -> Option<AnyElement> {
        let grid = data.dose_grid.as_ref()?;
        let shape = grid.shape();
        let mut info = div()
            .id("dose-basic-info")
            .min_w_0()
            .p_2()
            .rounded_md()
            .bg(rgb(0x18232e))
            .border_1()
            .border_color(rgb(0x344b5f))
            .text_color(rgb(0xc5d5e3))
            .text_xs()
            .flex()
            .flex_col()
            .gap_1();
        if let Some(label) = rd_label.filter(|l| !l.trim().is_empty()) {
            info = info.child(format!("{}: {}", self.s().text("剂量"), label));
        }
        info = info
            .child(format!(
                "{}: {:.2} Gy",
                self.s().text("网格最大剂量"),
                data.total_dose
            ))
            .child(format!(
                "{}: {} × {} × {}",
                self.s().text("剂量网格"),
                shape[2],
                shape[1],
                shape[0]
            ))
            .child(format!(
                "{}: {:.2} × {:.2} × {:.2} mm",
                self.s().text("体素间距"),
                data.dose_spacing.0,
                data.dose_spacing.1,
                data.dose_spacing.2
            ));
        Some(info.into_any_element())
    }

    /// Beam 信息（原侧栏 RP 区面板）。
    fn beam_info(&self, data: &DicomData) -> Option<AnyElement> {
        if data.plan_uid.is_empty() {
            return None;
        }
        let mut info = div()
            .id("beam-info")
            .min_w_0()
            .p_2()
            .rounded_md()
            .bg(rgb(0x18232e))
            .border_1()
            .border_color(rgb(0x344b5f))
            .text_color(rgb(0xc5d5e3))
            .text_xs()
            .flex()
            .flex_col()
            .gap_2()
            .child(format!("{}: {}", self.s().text("计划"), data.plan_name))
            .child(format!("{}: {}", self.s().text("分次数"), data.fractions));
        if data.beams().is_empty() {
            info = info.child(self.s().text("暂无 Beam 信息"));
        }
        let value = |text: &str| {
            if text.is_empty() {
                "—".to_owned()
            } else {
                text.to_owned()
            }
        };
        for beam in data.beams() {
            info = info.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .border_t_1()
                    .border_color(rgb(0x344252))
                    .pt_1()
                    .child(
                        div()
                            .text_color(rgb(0xe2edf5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!(
                                "Beam {} · {}",
                                value(&beam.number),
                                value(&beam.name)
                            )),
                    )
                    .child(format!(
                        "{} · {} · {}",
                        value(&beam.beam_type),
                        value(&beam.radiation_type),
                        value(&beam.machine)
                    ))
                    .child(format!(
                        "{}: {} · {}: {}°",
                        self.s().text("标称能量"),
                        value(&beam.energy),
                        self.s().text("起始机架角"),
                        value(&beam.gantry_angle)
                    ))
                    .child(format!(
                        "{}: {}",
                        self.s().text("控制点数"),
                        beam.control_points
                    )),
            );
        }
        Some(info.into_any_element())
    }

    /// 对象行复选框：当前加载目标指示；点击选择该对象（幂等），空 UID 禁用。
    fn object_checkbox(
        &self,
        key: &str,
        object: &RtObjectInfo,
        cx: &mut Context<Self>,
    ) -> gpui_kit::base::Checkbox {
        use gpui_kit::base::CheckboxState;
        let checked = self.object_loaded(object);
        let uid = object.uid.clone();
        let modality = object.modality.clone();
        let owner = cx.entity().downgrade();
        gpui_kit::base::Checkbox::new(ElementId::Name(format!("tree-select-{key}").into()))
            .state(if checked {
                CheckboxState::Checked
            } else {
                CheckboxState::Unchecked
            })
            .disabled(uid.is_empty())
            .accessibility_label(format!(
                "{} {}",
                object.modality.as_str(),
                if checked {
                    self.s().text("（已加载）")
                } else {
                    self.s().text("（未加载）")
                }
            ))
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .text_xs()
            .text_color(rgb(if checked { 0xd6e1ec } else { 0x718096 }))
            .child(
                div()
                    .w(px(14.))
                    .h(px(14.))
                    .border_1()
                    .rounded_sm()
                    .border_color(rgb(0x718096))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if checked { "✓" } else { " " }),
            )
            .on_change(move |_, _, _, cx| {
                cx.stop_propagation();
                if uid.is_empty() {
                    return;
                }
                let _ = owner.update(cx, |this, cx| {
                    if this.object_loaded_uid(&modality, &uid) {
                        this.unselect_rt(&modality, cx);
                    } else {
                        this.select_rt(&modality, Some(uid.clone()), cx);
                    }
                });
            })
    }

    /// 对象是否为当前加载目标（uid 非空且与快照对应 uid 匹配）。
    fn object_loaded(&self, object: &RtObjectInfo) -> bool {
        if object.uid.is_empty() {
            return false;
        }
        self.data
            .as_ref()
            .is_some_and(|data| match object.modality.as_str() {
                "RTSTRUCT" => data.struct_uid == object.uid,
                "RTPLAN" => data.plan_uid == object.uid,
                _ => data.dose_uid == object.uid,
            })
    }

    /// 按 modality + uid 判断对象是否为当前加载目标（供复选框闭包使用）。
    fn object_loaded_uid(&self, modality: &str, uid: &str) -> bool {
        if uid.is_empty() {
            return false;
        }
        self.data.as_ref().is_some_and(|data| match modality {
            "RTSTRUCT" => data.struct_uid == uid,
            "RTPLAN" => data.plan_uid == uid,
            _ => data.dose_uid == uid,
        })
    }

    /// 节点是否可展开：仅 RS 相关行（已加载结构容器或已加载 RTSTRUCT）；
    /// RD/RP 信息已移至右侧信息面板，行不再提供展开区。
    fn node_expandable(&self, key: &str) -> bool {
        self.node_info(key).is_some_and(|(object, loaded_struct)| {
            loaded_struct
                || object.is_some_and(|index| {
                    self.objects[index].modality == "RTSTRUCT"
                        && self.object_loaded(&self.objects[index])
                })
        })
    }

    fn object_index_for_key(&self, key: &str) -> Option<usize> {
        self.node_info(key).and_then(|(object, _)| object)
    }

    /// 按 key 查找节点，返回（对象索引，已加载结构容器）；引用不逃逸局部树。
    fn node_info(&self, key: &str) -> Option<(Option<usize>, bool)> {
        fn find<'a>(
            nodes: &'a [crate::display_tree::DisplayNode],
            key: &str,
        ) -> Option<&'a crate::display_tree::DisplayNode> {
            for node in nodes {
                if node.key == key {
                    return Some(node);
                }
                if let Some(found) = find(&node.children, key) {
                    return Some(found);
                }
            }
            None
        }
        let nodes = self
            .tree_model
            .nodes(&self.objects, self.data.as_deref(), self.lang);
        find(&nodes, key).map(|node| (node.object, node.loaded_struct))
    }

    /// ROI 工具栏：显示全部 / 全部隐藏 / 复制 / 删除 / 导出（复制/删除操作内存工作副本；导出写回 RTSTRUCT 文件）。
    fn roi_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let disabled = self.selected_roi.is_none() || self.loading;
        let toolbar = div()
            .id("roi-toolbar")
            .flex()
            .items_center()
            .gap_1()
            .child(
                button("roi-all", self.s().text("显示全部"), false)
                    .on_click(cx.listener(|this, _, _, cx| this.set_all_rois(true, cx))),
            )
            .child(
                button("roi-none", self.s().text("全部隐藏"), false)
                    .on_click(cx.listener(|this, _, _, cx| this.set_all_rois(false, cx))),
            )
            .child(
                button("roi-copy", self.s().text("复制"), false)
                    .disabled(disabled)
                    .tooltip(self.s().text("复制为新 ROI"))
                    .on_click(cx.listener(|this, _, _, cx| this.duplicate_selected_roi(cx))),
            )
            .child(
                button("roi-del", self.s().text("删除"), false)
                    .disabled(disabled)
                    .tooltip(self.s().text("从结构中删除所选 ROI"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete_selected_roi(cx))),
            )
            .child(
                button("roi-export", self.s().text("导出"), false)
                    .disabled(self.loading)
                    .tooltip(self.s().text("将当前 ROI 结构写回为 RTSTRUCT 文件"))
                    .on_click(cx.listener(|this, _, _, cx| this.export_structure_set(cx))),
            );
        #[cfg(test)]
        let toolbar = toolbar.test_support();
        toolbar.into_any_element()
    }

    fn set_all_rois(&mut self, on: bool, cx: &mut Context<Self>) {
        self.roi_explorer.clear_solo(0);
        for roi in &mut self.rois {
            roi.visible[0] = on;
        }
        self.visibility_changed(0, cx);
    }

    fn duplicate_selected_roi(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_roi.clone() else {
            return;
        };
        let Some(index) = self.rois.iter().position(|roi| roi.id == id) else {
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        let outcome = {
            let mut guard = session.lock().unwrap_or_else(|error| error.into_inner());
            guard.duplicate_roi(index)
        };
        match outcome {
            Ok(snapshot) => {
                // 副本以 max+1 编号，提交后即快照中的最高编号；直接取用以对齐 selected_roi，避免差一错位。
                let number = snapshot
                    .rois
                    .iter()
                    .map(|roi| roi.number)
                    .max()
                    .unwrap_or(0);
                let new_id = RoiId {
                    struct_uid: snapshot.struct_uid.clone(),
                    number,
                };
                self.apply_roi_edit(snapshot, Some(new_id), cx);
            }
            Err(error) => {
                self.status = Message::failure("roi_edit_failed", error);
                cx.notify();
            }
        }
    }

    fn delete_selected_roi(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_roi.clone() else {
            return;
        };
        let Some(index) = self.rois.iter().position(|roi| roi.id == id) else {
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        let outcome = {
            let mut guard = session.lock().unwrap_or_else(|error| error.into_inner());
            guard.delete_roi(index)
        };
        match outcome {
            Ok(snapshot) => self.apply_roi_edit(snapshot, None, cx),
            Err(error) => {
                self.status = Message::failure("roi_edit_failed", error);
                cx.notify();
            }
        }
    }

    /// 将当前 ROI 工作副本导出为 RTSTRUCT 结构集文件（ROI 编辑持久化）。
    fn export_structure_set(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            self.status = "无研究会话，无法导出结构集".into();
            cx.notify();
            return;
        };
        self.status = "请选择结构集保存路径".into();
        cx.notify();
        let path = cx.prompt_for_new_path(
            &std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            Some("struct_rtview.dcm"),
        );
        cx.spawn(async move |this, cx| match path.await {
            Ok(Ok(Some(path))) => {
                let _ = this.update(cx, |this, cx| {
                    let outcome = {
                        let guard = session.lock().unwrap_or_else(|error| error.into_inner());
                        guard.export_structure_set(&path)
                    };
                    this.status = match outcome {
                        Ok(()) => {
                            Message::formatted("struct_export_done", &[path.display().to_string()])
                        }
                        Err(error) => Message::failure("export_failed", error),
                    };
                    cx.notify();
                });
            }
            Ok(Ok(None)) => {
                let _ = this.update(cx, |this, cx| {
                    this.status = "已取消结构集导出".into();
                    cx.notify();
                });
            }
            other => {
                let _ = this.update(cx, |this, cx| {
                    this.status = Message::failure("save_path_failed", format!("{:?}", other));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 应用 session 返回的 ROI 工作副本：重建 ROI 列表、失效几何与 DVH 缓存。
    /// 编辑仅存内存不落盘；切换 RT 对象即从来源重载并丢弃。
    fn apply_roi_edit(
        &mut self,
        snapshot: Arc<DicomData>,
        select: Option<RoiId>,
        cx: &mut Context<Self>,
    ) {
        self.invalidate(false);
        let previous: HashMap<RoiId, ([u8; 3], [bool; 3], bool)> = self
            .rois
            .iter()
            .map(|roi| (roi.id.clone(), (roi.color, roi.visible, roi.dvh_selected)))
            .collect();
        self.rois = snapshot
            .rois
            .iter()
            .map(|roi| {
                let id = snapshot.roi_id(roi);
                let (color, visible, dvh_selected) = previous
                    .get(&id)
                    .copied()
                    .unwrap_or((roi.color, [false; 3], false));
                RoiView {
                    id,
                    name: roi.name.clone(),
                    color,
                    visible,
                    dvh_selected,
                    picker: None,
                }
            })
            .collect();
        // 清理已删除 ROI 的 id，避免 SFRT 模块结果列表悬空引用。
        self.sfrt_roi_ids
            .retain(|id| self.rois.iter().any(|roi| &roi.id == id));
        let struct_uid = snapshot.struct_uid.clone();
        for object in &mut self.objects {
            if object.modality == "RTSTRUCT" && object.uid == struct_uid {
                object.roi_count = snapshot.rois.len() as i32;
            }
        }
        // 几何已变更：线框与包围盒必须重建（apply_loaded 的 same_structure 路径不会清）。
        self.meshes.clear();
        self.mesh_bounds.clear();
        self.bbox = None;
        self.data = Some(snapshot);
        match select {
            Some(id) => self.selected_roi = Some(id),
            None => {
                let stale = self.selected_roi.as_ref().is_some_and(|id| {
                    self.data
                        .as_ref()
                        .map_or(true, |data| data.roi(id).is_none())
                });
                if stale {
                    self.selected_roi = None;
                }
            }
        }
        self.tree_model.invalidate();
        self.status = Message::new(
            "ROI 工作副本已更新（仅内存，不落盘）",
            "ROI working copy updated (memory only, not saved)",
        );
        self.request_slices();
        self.request_projection();
        cx.notify();
    }

    /// 提交行内重命名：校验名称 → session.rename_roi → 重建 ROI 列表；空名称或目标缺失时拒绝。
    fn commit_roi_rename(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.roi_renaming.take() else {
            return;
        };
        let name = self.roi_rename_input.read(cx).value().to_string();
        let name = name.trim().to_string();
        if name.is_empty() {
            self.status = "ROI 名称不能为空".into();
            cx.notify();
            return;
        }
        let Some(session) = self.session.clone() else {
            self.status = "无研究会话".into();
            cx.notify();
            return;
        };
        let Some(data) = self.data.clone() else {
            self.status = "未加载研究".into();
            cx.notify();
            return;
        };
        let Some(index) = data.rois.iter().position(|roi| data.roi_id(roi) == id) else {
            self.status = "目标 ROI 不存在".into();
            cx.notify();
            return;
        };
        let outcome = {
            let mut guard = session.lock().unwrap_or_else(|error| error.into_inner());
            guard.rename_roi(index, name)
        };
        match outcome {
            Ok(snapshot) => self.apply_roi_edit(snapshot, Some(id), cx),
            Err(error) => {
                self.status = Message::new("重命名失败", format!("Rename failed: {error}"));
                cx.notify();
            }
        }
    }

    fn roi_checkbox(
        &self,
        id: String,
        label: &str,
        action: RoiToggle,
        roi: Option<&RoiView>,
        column: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::base::Checkbox {
        use gpui_kit::base::CheckboxState;
        let (state, empty) = match &action {
            RoiToggle::All => (
                VisibilityState::from_values(self.rois.iter().map(|roi| roi.visible[column])),
                self.rois.is_empty(),
            ),
            RoiToggle::One(_) => (
                VisibilityState::from_values(roi.map(|roi| roi.visible[column])),
                roi.is_none(),
            ),
        };
        let (semantic, mark) = match state {
            VisibilityState::Hidden => (CheckboxState::Unchecked, " "),
            VisibilityState::Mixed => (CheckboxState::Indeterminate, "−"),
            VisibilityState::Visible => (CheckboxState::Checked, "✓"),
        };
        let owner = cx.entity().downgrade();
        gpui_kit::base::Checkbox::new(ElementId::Name(id.into()))
            .state(semantic)
            .disabled(empty)
            .accessibility_label(format!(
                "{} · {}",
                if label.is_empty() {
                    [self.s().text("影像"), "3D", self.s().text("DVH 显示")][column]
                } else {
                    label
                },
                self.s().text(state.label())
            ))
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .text_xs()
            .text_color(rgb(if empty { 0x718096 } else { 0xd6e1ec }))
            .child(
                div()
                    .w(px(14.))
                    .h(px(14.))
                    .border_1()
                    .rounded_sm()
                    .border_color(rgb(0x718096))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .child(label.to_owned())
            .on_change(move |_, _, _, cx| {
                cx.stop_propagation();
                let _ = owner.update(cx, |this, cx| match &action {
                    RoiToggle::All => this.toggle_all(column, cx),
                    RoiToggle::One(id) => this.toggle_roi_id(id, column, cx),
                });
            })
    }

    fn roi_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut sidebar = div().id("roi-controls").flex().flex_col().gap_2().child(
            div()
                .id("roi-search")
                .child(Input::new(&self.roi_search).small()),
        );
        if !self.roi_explorer.query.is_empty() {
            sidebar = sidebar.child(
                button("roi-search-clear", self.s().text("清除搜索"), false).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.roi_explorer.query.clear();
                        this.roi_search
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.notify();
                    },
                )),
            );
        }
        let headers = div()
            .id("roi-table-header")
            .flex()
            .items_center()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(0x344252))
            .pb_1()
            .child(
                div()
                    .w(px(36.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(self.roi_checkbox("all-0".into(), "", RoiToggle::All, None, 0, cx)),
            );
        let headers = headers
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .child(self.s().text("ROI 名称")),
            )
            .child(div().w(px(8.)).flex_shrink_0());
        #[cfg(test)]
        let headers = headers.test_support();
        let rows = div()
            .id("roi-rows")
            .max_h(ROI_LIST_MAX_H)
            .overflow_y_scroll()
            .track_scroll(&self.roi_scroll)
            // 阻断 gpui bubble 滚动穿透：滚轮落在 ROI 列表时仅内部滚动，
            // 不带动外层 sidebar 同步滚动（否则固定表头会随外层位移）。
            .occlude()
            .flex()
            .flex_col()
            .child(self.roi_rows(cx));
        let rows = rows.flex_shrink_0();
        #[cfg(test)]
        let rows = rows.test_support();
        let sidebar = div()
            .id("roi-tree")
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .child(sidebar.flex_shrink_0())
            .child(headers)
            .child(rows);
        #[cfg(test)]
        let sidebar = sidebar.test_support();
        sidebar.into_any_element()
    }

    fn roi_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.roi_labels();
        // 虚拟化：收集匹配过滤条件的行，仅渲染可见窗口（含 overscan），
        // 上下用占位 spacer 补足总滚动高度，保持滚动条与偏移语义不变。
        let matched: Vec<(usize, &RoiView)> = self
            .rois
            .iter()
            .enumerate()
            .filter(|(_, roi)| self.roi_explorer.matches(&roi.id, &roi.name))
            .collect();
        let total = matched.len();
        let (start, end) = self.roi_visible_range(total);
        let mut sidebar = div().id("roi-row-list").flex().flex_col().flex_shrink_0();
        if total == 0 {
            sidebar = sidebar.child(self.s().text("无匹配 ROI"));
        }
        if start > 0 {
            sidebar = sidebar.child(
                div()
                    .id("roi-spacer-top")
                    .flex_shrink_0()
                    .h(ROI_ROW_H * (start as f32)),
            );
        }
        for &(i, roi) in &matched[start..end] {
            let id = roi.id.clone();
            let selected = self.selected_roi.as_ref() == Some(&roi.id);
            let [r, g, b] = roi.color;
            let cells = div().flex().items_center().child(
                div()
                    .w(px(36.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(self.roi_checkbox(
                        format!("roi-{i}-0"),
                        "",
                        RoiToggle::One(roi.id.clone()),
                        Some(roi),
                        0,
                        cx,
                    )),
            );
            // 重命名中：行内输入框 + 确认/取消按钮；否则为普通选择按钮。
            let renaming = self.roi_renaming.as_ref() == Some(&roi.id);
            let name_cell: AnyElement = if renaming {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.roi_rename_input).small()),
                    )
                    .child(
                        button("roi-rename-commit", "✓", false)
                            .tooltip(self.s().text("确认重命名"))
                            .on_click(cx.listener(|this, _, _, cx| this.commit_roi_rename(cx))),
                    )
                    .child(
                        button("roi-rename-cancel", "✕", false)
                            .tooltip(self.s().text("取消重命名"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.roi_renaming = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        button(format!("roi-select-{i}"), labels[&roi.id].clone(), selected)
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .tooltip(self.roi_details(&roi.id, &roi.name))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.select_roi(id.clone(), cx)),
                            ),
                    )
                    .into_any_element()
            };
            let cells = cells.child(name_cell).child(
                div()
                    .w(px(8.))
                    .h(px(8.))
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(rgb((u32::from(r) << 16)
                        | (u32::from(g) << 8)
                        | u32::from(b))),
            );
            let mut row = div()
                .id(ElementId::Name(format!("roi-row-{i}").into()))
                .flex()
                .flex_col()
                .justify_center()
                .h(ROI_ROW_H)
                .flex_shrink_0()
                .child(cells);
            if selected {
                row = row.bg(rgb(0x243d5a));
            }
            let owner = cx.entity().downgrade();
            let id = roi.id.clone();
            let label = self.s().text("显示 3D");
            let solo_label = self.s().format("solo", &["2D".into()]);
            let locate_label = self.s().text("定位");
            let rename_label = self.s().text("重命名");
            let color_label = self.s().text("修改颜色");
            let restore_label = self.s().text("恢复 2D Solo");
            let has_solo = self.roi_explorer.has_solo(0);
            let picker = roi.picker.clone();
            let disabled = self.loading;
            sidebar = sidebar.child(row.context_menu(move |menu, _, _| {
                let target = id.clone();
                let view = owner.clone();
                let menu = menu.item(PopupMenuItem::new(label).disabled(disabled).on_click(
                    move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| this.generate_roi_3d(&target, cx));
                    },
                ));
                let target = id.clone();
                let view = owner.clone();
                let menu = menu.item(
                    PopupMenuItem::new(solo_label.clone())
                        .disabled(disabled)
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if this.loading || !this.rois.iter().any(|roi| roi.id == target) {
                                    return;
                                }
                                this.select_roi(target.clone(), cx);
                                this.solo_roi(&target, 0, cx);
                            });
                        }),
                );
                let target = id.clone();
                let view = owner.clone();
                let mut menu = menu.item(
                    PopupMenuItem::new(locate_label)
                        .disabled(disabled)
                        .on_click(move |_, _, cx| {
                            let _ =
                                view.update(cx, |this, cx| this.locate_selected_roi(&target, cx));
                        }),
                );
                let target = id.clone();
                let view = owner.clone();
                menu = menu.item(
                    PopupMenuItem::new(rename_label)
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                if this.loading {
                                    return;
                                }
                                let Some(roi) = this.rois.iter().find(|roi| roi.id == target)
                                else {
                                    return;
                                };
                                let name = roi.name.clone();
                                this.roi_renaming = Some(target.clone());
                                this.roi_rename_input.update(cx, |input, cx| {
                                    input.set_value(name.as_str(), window, cx)
                                });
                                cx.notify();
                            });
                        }),
                );
                if let Some(picker) = picker.clone() {
                    let view = owner.clone();
                    let target = id.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(color_label).disabled(disabled).on_click(
                            move |_, window, cx| {
                                let current = view
                                    .update(cx, |this, cx| {
                                        if this.loading {
                                            return false;
                                        }
                                        if !this.rois.iter().any(|roi| {
                                            roi.id == target && roi.picker.as_ref() == Some(&picker)
                                        }) {
                                            return false;
                                        }
                                        this.select_roi(target.clone(), cx);
                                        true
                                    })
                                    .unwrap_or(false);
                                if !current {
                                    return;
                                }
                                let picker = picker.clone();
                                window.open_dialog(cx, move |dialog, _, _| {
                                    let control = div()
                                        .id(ElementId::Name(format!("roi-color-{i}").into()))
                                        .child(ColorPicker::new(&picker).label(color_label));
                                    #[cfg(test)]
                                    let control = control.test_support();
                                    dialog.title(color_label).width(px(340.)).child(control)
                                });
                            },
                        ),
                    );
                }
                if has_solo {
                    let view = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(restore_label)
                            .disabled(disabled)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    if !this.loading {
                                        this.restore_solo(0, cx);
                                    }
                                });
                            }),
                    );
                }
                menu
            }));
        }
        if end < total {
            sidebar = sidebar.child(
                div()
                    .id("roi-spacer-bottom")
                    .flex_shrink_0()
                    .h(ROI_ROW_H * ((total - end) as f32)),
            );
        }
        #[cfg(test)]
        let sidebar = sidebar.test_support();
        sidebar.into_any_element()
    }

    /// ROI 列表可见窗口 [start, end)；视口尚未布局时按最大高度估计（冷启动自愈）。
    fn roi_visible_range(&self, total: usize) -> (usize, usize) {
        if total == 0 {
            return (0, 0);
        }
        let viewport_h = {
            let h = self.roi_scroll.bounds().size.height;
            if h > px(0.) { h } else { ROI_LIST_MAX_H }
        };
        let scrolled = (-self.roi_scroll.offset().y).max(px(0.));
        let first = (scrolled / ROI_ROW_H).floor().max(0.) as usize;
        let in_view = (viewport_h / ROI_ROW_H).ceil() as usize;
        // 滚动偏移可能瞬间超出内容高度（惯性滚动、过滤后列表收缩、布局时序），
        // 钳制索引到 [0, total] 避免切片越界；偏移由 gpui 在下一帧重新钳制后自愈。
        let start = first.saturating_sub(ROI_OVERSCAN).min(total);
        let end = (first + in_view + ROI_OVERSCAN).min(total).max(start);
        (start, end)
    }

    /// UI 元素树规模快照：(ROI 总数, 当前可见窗口渲染的 ROI 数, 数据树节点数)。
    /// 仅数字、不含患者内容；供 RTVIEW_TREE_METRICS 诊断使用。
    fn ui_tree_metrics(&self) -> (usize, usize, usize) {
        let matched = self
            .rois
            .iter()
            .filter(|roi| self.roi_explorer.matches(&roi.id, &roi.name))
            .count();
        let (_, rendered) = self.roi_visible_range(matched);
        let tree_nodes = self
            .tree_model
            .nodes(&self.objects, self.data.as_deref(), self.lang)
            .iter()
            .map(count_tree_nodes)
            .sum();
        (self.rois.len(), rendered, tree_nodes)
    }

    fn dose_checkbox(
        &self,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::base::Checkbox {
        use gpui_kit::base::CheckboxState;
        let state = VisibilityState::from_values(match index {
            Some(i) => vec![self.doses.visible[i]],
            None => self.doses.visible.to_vec(),
        });
        let (semantic, mark) = match state {
            VisibilityState::Hidden => (CheckboxState::Unchecked, " "),
            VisibilityState::Mixed => (CheckboxState::Indeterminate, "−"),
            VisibilityState::Visible => (CheckboxState::Checked, "✓"),
        };
        let (id, label) = match index {
            Some(i) => (
                format!("dose-{i}"),
                format!(
                    "{:.2} {}",
                    self.doses.display_value(i, self.max_dose()),
                    if self.doses.absolute { "Gy" } else { "%" }
                ),
            ),
            None => (
                "dose-all".into(),
                self.s().text("等剂量线 · 全部开/关").into(),
            ),
        };
        let owner = cx.entity().downgrade();
        gpui_kit::base::Checkbox::new(ElementId::Name(id.into()))
            .state(semantic)
            .disabled(!self.max_dose().is_finite() || self.max_dose() <= 0.)
            .accessibility_label(format!("{label} · {}", self.s().text(state.label())))
            .flex()
            .items_center()
            .gap_2()
            .p_1()
            .text_xs()
            .child(
                div()
                    .w(px(14.))
                    .h(px(14.))
                    .border_1()
                    .rounded_sm()
                    .border_color(rgb(0x718096))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .child(if index.is_none() {
                self.s().text("显示全部")
            } else {
                ""
            })
            .on_change(move |_, _, _, cx| {
                cx.stop_propagation();
                let _ = owner.update(cx, |this, cx| {
                    if let Some(i) = index {
                        this.doses.visible[i] = !this.doses.visible[i];
                    } else {
                        this.doses.toggle_all();
                    }
                    this.refresh_washes();
                    cx.notify();
                });
            })
    }
}

/// 递归统计数据树节点数（含自身）；仅供 ui_tree_metrics 规模诊断。
fn count_tree_nodes(node: &crate::display_tree::DisplayNode) -> usize {
    1 + node.children.iter().map(count_tree_nodes).sum::<usize>()
}

fn button(id: impl Into<SharedString>, label: impl Into<SharedString>, selected: bool) -> Button {
    let mut btn = Button::new(ElementId::Name(id.into()))
        .label(label)
        .small()
        .selected(selected);
    if selected {
        btn = btn.bg(rgb(0x3b82f6)).text_color(rgb(0xffffff));
    }
    btn
}

fn toolbar_group(id: &'static str) -> impl IntoElement + ParentElement {
    let group = div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .p_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(0x344252))
        .bg(rgb(0x202630));
    #[cfg(test)]
    let group = group.test_support();
    group
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tree_metrics_enabled {
            let metrics = self.ui_tree_metrics();
            if self.last_tree_metrics != Some(metrics) {
                self.last_tree_metrics = Some(metrics);
                eprintln!(
                    "RTVIEW_TREE rois={} rendered={} tree_nodes={}",
                    metrics.0, metrics.1, metrics.2
                );
            }
        }
        let compact = WorkspaceState::is_compact(window.viewport_size().width.into());
        let pending = self.requests.has_pending();
        let resized = self.compact_layout != compact;
        self.sync_viewer_demand(compact);
        if resized || pending != self.requests.has_pending() {
            cx.notify();
        }
        let uploaded = self.uploaded_images.clone();
        let epoch = self.image_draw_epoch.get().wrapping_add(1);
        self.image_draw_epoch.set(epoch);
        window.defer(cx, move |window, _| {
            let mut retired = Vec::new();
            uploaded.borrow_mut().retain(|_, entry| {
                if !entry.owner.is_alive() && entry.last_painted != epoch {
                    retired.push(entry.image.clone());
                    false
                } else {
                    true
                }
            });
            for image in retired {
                let _ = window.drop_image(image);
            }
        });
        self.ensure_colors(window, cx);
        self.sync_dose_inputs(window, cx);
        self.sync_slice_sliders(window, cx);
        let search_placeholder = self.s().text("搜索结构");
        if self
            .roi_search
            .read(cx)
            .presentation()
            .placeholder()
            .as_str()
            != search_placeholder
        {
            self.roi_search.update(cx, |input, cx| {
                input.set_placeholder(search_placeholder, window, cx)
            });
        }
        let closable = self.data.is_some() || self.loading;
        let file_controls = toolbar_group("toolbar-file")
            .child(
                button("import", self.s().text("打开"), false)
                    .tooltip(self.s().text("导入 DICOM"))
                    .on_click(cx.listener(|this, _, _, cx| this.import(cx))),
            )
            .child(
                button("close", self.s().text("关闭"), false)
                    .tooltip(self.s().text("关闭患者"))
                    .disabled(!closable)
                    .on_click(cx.listener(|this, _, window, cx| this.close_patient(window, cx))),
            );
        let mut tools = toolbar_group("toolbar-tools");
        for (tool, label, id) in [
            (Tool::Select, self.s().text("十字线"), "select"),
            (Tool::Zoom, self.s().text("缩放"), "zoom"),
            (Tool::Pan, self.s().text("平移"), "pan"),
        ] {
            tools = tools.child(button(id, label, self.tool == tool).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.tool = tool;
                    cx.notify();
                },
            )));
        }
        let mut window_controls = toolbar_group("toolbar-window")
            .child(
                button("window", self.s().text("窗位"), self.tool == Tool::Window).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.tool = Tool::Window;
                        cx.notify();
                    }),
                ),
            )
            .child(self.s().text("WC"))
            .child(Input::new(&self.center_input).small().w(px(52.)))
            .child(self.s().text("WW"))
            .child(Input::new(&self.width_input).small().w(px(52.)));
        for (name, center, width) in [
            ("Head", 40., 80.),
            ("Abdomen", 40., 350.),
            ("Lung", -600., 1500.),
            ("Bone", 400., 2000.),
        ] {
            window_controls = window_controls.child(
                button(name, self.s().text(name), false).on_click(cx.listener(
                    move |this, _, window, cx| this.set_window(center, width, window, cx),
                )),
            );
        }
        // 工具控件嵌入页签行空余位置：弹性填充剩余宽度，溢出时组内横向滚动。
        let toolbar_row = div()
            .id("workspace-toolbar")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .overflow_x_scroll()
            .child(file_controls)
            .child(tools)
            .child(window_controls);
        #[cfg(test)]
        let toolbar_row = toolbar_row.test_support();
        let mut tabs = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(0x18232e));
        for (tab, id, label) in WorkspaceTab::ALL {
            let command = match tab {
                WorkspaceTab::Structures => crate::menus::MenuCommand::WorkspaceStructures,
                WorkspaceTab::Dose => crate::menus::MenuCommand::WorkspaceDose,
                WorkspaceTab::ThreeD => crate::menus::MenuCommand::WorkspaceThreeD,
                WorkspaceTab::Sfrt => crate::menus::MenuCommand::WorkspaceSfrt,
            };
            tabs = tabs.child(
                button(id, self.s().text(label), self.workspace.tab == tab).on_click(
                    cx.listener(move |this, _, window, cx| this.menu_command(command, window, cx)),
                ),
            );
        }
        tabs = tabs.child(toolbar_row);
        let mut body = div().flex().flex_col().flex_1().min_w_0().min_h_0();
        // SFRT 页签与 2D 页签同样渲染影像布局（参数/生成已移入右栏 SFRT 模块）。
        if let Some(viewer) = self.workspace.maximized {
            body = body.child(match viewer {
                FocusedViewer::Image(axis) => self.image_view(axis, cx),
                FocusedViewer::Wireframe => self.wire_view(cx),
                FocusedViewer::Dvh => self.dvh_panel(cx),
            });
        } else if self.workspace.analysis_maximized.is_some() {
            body = body.child(self.dvh_panel(cx));
        } else {
            match self.workspace.layout {
                Mode::ImageStack => {
                    // 页面 1：横断面上方，矢状/冠状下方并排。
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.image_view(0, cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .child(self.image_view(1, cx))
                                    .child(self.image_view(2, cx)),
                            ),
                    );
                }
                Mode::ImageRow => {
                    // 页面 2：左中右三个均分。
                    body = body.child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.image_view(0, cx))
                            .child(self.image_view(1, cx))
                            .child(self.image_view(2, cx)),
                    );
                }
                Mode::ImageSingle => {
                    // 页面 3：单窗口 + 平面跳转。
                    body = body.child(self.image_single(cx));
                }
                Mode::Wireframe => {
                    body = body.child(self.wire_view(cx));
                }
                Mode::Dvh => {
                    body = body.child(self.dvh_panel(cx));
                }
                Mode::DoseDvh => {
                    let images = if self.workspace.dose_image_mode == DoseImageMode::ThreeView {
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.image_view(0, cx))
                            .child(self.image_view(1, cx))
                            .child(self.image_view(2, cx))
                            .into_any_element()
                    } else {
                        self.image_view(0, cx)
                    };
                    if compact || self.workspace.dose_orientation == DoseOrientation::Vertical {
                        let height: f32 = window.viewport_size().height.into();
                        body = body.child(
                            v_resizable("dose-dvh-stack")
                                .with_state(&self.dose_stack)
                                .child(
                                    resizable_panel()
                                        .size(px(((height - 180.) * 0.65).max(90.)))
                                        .size_range(px(90.)..px(f32::MAX))
                                        .child(images),
                                )
                                .child(
                                    resizable_panel()
                                        .size_range(px(360.)..px(f32::MAX))
                                        .child(self.dvh_panel(cx)),
                                ),
                        );
                    } else {
                        body = body.child(
                            h_resizable("dose-dvh-split")
                                .with_state(&self.dose_split)
                                .child(
                                    resizable_panel()
                                        .size_range(px(160.)..px(f32::MAX))
                                        .child(images),
                                )
                                .child(
                                    resizable_panel()
                                        .size_range(px(400.)..px(f32::MAX))
                                        .child(self.dvh_panel(cx)),
                                ),
                        );
                    }
                }
            }
        }
        let mut content = div().flex().flex_1().min_w_0().min_h_0();
        if compact {
            content = match self.workspace.compact_panel {
                Some(CompactPanel::Sidebar) => content.child(
                    div()
                        .w(px(self.sidebar_width))
                        .h_full()
                        .flex_shrink_0()
                        .child(self.sidebar(cx)),
                ),
                Some(CompactPanel::Inspector) => content.child(
                    div()
                        .w(px(self.inspector_width))
                        .h_full()
                        .flex_shrink_0()
                        .child(self.module_panel(cx)),
                ),
                None => content.child(body),
            };
        } else {
            let sidebar_open = self.workspace.sidebar_open;
            let inspector_open = self.workspace.inspector_open;
            // 侧栏/检查器为持久化固定宽度，主体弹性填充；面板关闭时显示折叠条。
            let mut row = div().flex().flex_1().min_w_0().min_h_0();
            if sidebar_open {
                row = row.child(
                    div()
                        .w(px(self.sidebar_width))
                        .h_full()
                        .flex_shrink_0()
                        .child(self.sidebar(cx)),
                );
            } else {
                row = row.child(self.panel_edge(CompactPanel::Sidebar, cx));
            }
            row = row.child(body);
            if inspector_open {
                row = row.child(
                    div()
                        .w(px(self.inspector_width))
                        .h_full()
                        .flex_shrink_0()
                        .child(self.module_panel(cx)),
                );
            } else {
                row = row.child(self.panel_edge(CompactPanel::Inspector, cx));
            }
            content = row;
        }
        div()
            .key_context("rtview")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .bg(rgb(0x171b22))
            .text_color(rgb(0xeaf0f7))
            .on_action(cx.listener(|this, _: &Import, window, cx| {
                this.menu_command(crate::menus::MenuCommand::Import, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ClosePatient, window, cx| {
                this.menu_command(crate::menus::MenuCommand::ClosePatient, window, cx)
            }))
            .on_action(cx.listener(|this, _: &View2D, window, cx| {
                this.menu_command(crate::menus::MenuCommand::View2D, window, cx)
            }))
            .on_action(cx.listener(|this, _: &View2DRow, window, cx| {
                this.menu_command(crate::menus::MenuCommand::View2DRow, window, cx)
            }))
            .on_action(cx.listener(|this, _: &View2DSingle, window, cx| {
                this.menu_command(crate::menus::MenuCommand::View2DSingle, window, cx)
            }))
            .on_action(cx.listener(|this, _: &View3D, window, cx| {
                this.menu_command(crate::menus::MenuCommand::View3D, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ViewDvh, window, cx| {
                this.menu_command(crate::menus::MenuCommand::ViewDvh, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ViewDoseDvh, window, cx| {
                this.menu_command(crate::menus::MenuCommand::ViewDoseDvh, window, cx)
            }))
            .on_action(cx.listener(|this, _: &WorkspaceStructures, window, cx| {
                this.menu_command(crate::menus::MenuCommand::WorkspaceStructures, window, cx)
            }))
            .on_action(cx.listener(|this, _: &WorkspaceDose, window, cx| {
                this.menu_command(crate::menus::MenuCommand::WorkspaceDose, window, cx)
            }))
            .on_action(cx.listener(|this, _: &WorkspaceThreeD, window, cx| {
                this.menu_command(crate::menus::MenuCommand::WorkspaceThreeD, window, cx)
            }))
            .on_action(cx.listener(|this, _: &WorkspaceSfrt, window, cx| {
                this.menu_command(crate::menus::MenuCommand::WorkspaceSfrt, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DoseVertical, window, cx| {
                this.menu_command(crate::menus::MenuCommand::DoseVertical, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DoseHorizontal, window, cx| {
                this.menu_command(crate::menus::MenuCommand::DoseHorizontal, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DoseAxial, window, cx| {
                this.menu_command(crate::menus::MenuCommand::DoseAxial, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DoseThreeView, window, cx| {
                this.menu_command(crate::menus::MenuCommand::DoseThreeView, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.menu_command(crate::menus::MenuCommand::ToggleSidebar, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleInspector, window, cx| {
                this.menu_command(crate::menus::MenuCommand::ToggleInspector, window, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModulePlan, _, cx| {
                this.toggle_module_from_menu(Module::Plan, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModuleIsodose, _, cx| {
                this.toggle_module_from_menu(Module::Isodose, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModuleWindow, _, cx| {
                this.toggle_module_from_menu(Module::Window, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModuleDvh, _, cx| {
                this.toggle_module_from_menu(Module::Dvh, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModuleWash, _, cx| {
                this.toggle_module_from_menu(Module::Wash, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModuleSpatial, _, cx| {
                this.toggle_module_from_menu(Module::Spatial, cx)
            }))
            .on_action(cx.listener(|this, _: &RevealModuleSfrt, _, cx| {
                this.toggle_module_from_menu(Module::Sfrt, cx)
            }))
            .on_action(cx.listener(|this, _: &TreeUp, _, cx| {
                this.apply_tree_event(TreeEvent::Move(TreeDirection::Up), cx)
            }))
            .on_action(cx.listener(|this, _: &TreeDown, _, cx| {
                this.apply_tree_event(TreeEvent::Move(TreeDirection::Down), cx)
            }))
            .on_action(cx.listener(|this, _: &TreeLeft, _, cx| {
                this.apply_tree_event(TreeEvent::Move(TreeDirection::Left), cx)
            }))
            .on_action(cx.listener(|this, _: &TreeRight, _, cx| {
                this.apply_tree_event(TreeEvent::Move(TreeDirection::Right), cx)
            }))
            .on_action(cx.listener(|this, _: &TreeSelect, _, cx| {
                if let Some(key) = this.tree_focus.clone() {
                    this.apply_tree_event(TreeEvent::Activate(key), cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &TreeClear, _, cx| {
                    this.apply_tree_event(TreeEvent::Clear, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &RestoreLayout, window, cx| {
                this.menu_command(crate::menus::MenuCommand::RestoreLayout, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ResetLayout, window, cx| {
                this.menu_command(crate::menus::MenuCommand::ResetLayout, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Reset, window, cx| {
                this.menu_command(crate::menus::MenuCommand::Reset, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FitAll, window, cx| {
                this.menu_command(crate::menus::MenuCommand::FitAll, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FitSelected, window, cx| {
                this.menu_command(crate::menus::MenuCommand::FitSelected, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CancelTasks, window, cx| {
                this.menu_command(crate::menus::MenuCommand::CancelTasks, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Chinese, window, cx| {
                this.menu_command(crate::menus::MenuCommand::Chinese, window, cx)
            }))
            .on_action(cx.listener(|this, _: &English, window, cx| {
                this.menu_command(crate::menus::MenuCommand::English, window, cx)
            }))
            .child(tabs)
            .child(content)
            .child(
                div()
                    .h_7()
                    .px_3()
                    .flex()
                    .items_center()
                    .text_xs()
                    .bg(rgb(0x252d39))
                    // 状态栏仅保留状态消息与任务指示；计数与坐标详情已在视图内显示。
                    .child(self.status.render(self.lang).to_owned())
                    .child(self.task_indicators(cx)),
            )
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.requests.cancel_all();
        self.tx.close();
        self.pool.close();
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;

struct StatsWindow {
    scroll: ScrollHandle,
    title_lang: Option<Lang>,
    owner: WeakEntity<Desktop>,
    _subscription: Option<Subscription>,
}
impl StatsWindow {
    fn new(owner: WeakEntity<Desktop>, cx: &mut Context<Self>) -> Self {
        let subscription = owner
            .upgrade()
            .map(|entity| cx.observe(&entity, |_, _, cx| cx.notify()));
        Self {
            scroll: ScrollHandle::new(),
            owner,
            _subscription: subscription,
            title_lang: None,
        }
    }
}
impl Render for StatsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (table, computing, exporting, has_stats, lang) = self
            .owner
            .upgrade()
            .map(|owner| {
                owner.update(cx, |desktop, _| {
                    (
                        desktop.dvh_table(&self.scroll, self.owner.clone()),
                        desktop.computing_dvh,
                        desktop.exporting,
                        !desktop.displayed_indices().is_empty(),
                        desktop.lang,
                    )
                })
            })
            .unwrap_or_else(|| (div().into_any_element(), false, false, false, Lang::Cn));
        let labels = strings(lang);
        if self.title_lang != Some(lang) {
            window.set_window_title(labels.text("DVH Statistics"));
            self.title_lang = Some(lang);
        }
        let owner = self.owner.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(rgb(0x171b22))
            .text_color(rgb(0xeaf0f7))
            .text_sm()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(if computing {
                        labels.text("DVH 计算中 · 当前为部分结果，不可导出")
                    } else {
                        labels
                            .text("全部 ROI · 原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例")
                    })
                    .child(
                        button("stats-export", labels.text("Export CSV + Source"), false)
                            .disabled(exporting || computing || !has_stats)
                            .on_click(move |_, _, cx| {
                                let _ = owner.update(cx, |this, cx| this.export(cx));
                            }),
                    ),
            )
            .child(table)
    }
}

/// 展平可见树的一行；用于键盘导航定位（children 仅含可见子级）。
struct FlatRow {
    key: String,
    parent: Option<usize>,
    children: Vec<usize>,
    has_children: bool,
}

fn flatten_visible(
    nodes: &[crate::display_tree::DisplayNode],
    collapsed: &HashSet<String>,
    parent: Option<usize>,
    out: &mut Vec<FlatRow>,
) {
    for node in nodes {
        let index = out.len();
        out.push(FlatRow {
            key: node.key.clone(),
            parent,
            children: Vec::new(),
            has_children: !node.children.is_empty(),
        });
        if !collapsed.contains(&format!("data:{}", node.key)) {
            // 逐个子级记录直接子索引；子级子树连续推送，不能用 base..out.len()（会含孙级）。
            let mut child_indices = Vec::new();
            for child in &node.children {
                let child_index = out.len();
                flatten_visible(std::slice::from_ref(child), collapsed, Some(index), out);
                child_indices.push(child_index);
            }
            out[index].children = child_indices;
        }
    }
}

#[cfg(test)]
#[path = "sidebar_tests.rs"]
mod sidebar_tests;
