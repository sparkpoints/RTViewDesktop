//! 工作区导航与布局只保存呈现状态，不持有医学数据或计算任务。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceTab {
    Overview,
    Structures,
    Dose,
    ThreeD,
    Data,
}

impl WorkspaceTab {
    pub const ALL: [(Self, &'static str, &'static str); 5] = [
        (Self::Overview, "workspace-overview", "概览"),
        (Self::Structures, "workspace-structures", "结构"),
        (Self::Dose, "workspace-dose", "剂量与 DVH"),
        (Self::ThreeD, "workspace-3d", "3D"),
        (Self::Data, "workspace-data", "患者数据管理"),
    ];

    fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Structures => 1,
            Self::Dose => 2,
            Self::ThreeD => 3,
            Self::Data => 4,
        }
    }

    /// 偏好持久化用的稳定键名；改名会破坏旧 settings.conf 的恢复。
    pub fn key(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Structures => "structures",
            Self::Dose => "dose",
            Self::ThreeD => "3d",
            Self::Data => "data",
        }
    }

    pub fn default_layout(self) -> ViewerLayout {
        match self {
            Self::Overview | Self::Structures | Self::Data => ViewerLayout::Image,
            Self::Dose => ViewerLayout::DoseDvh,
            Self::ThreeD => ViewerLayout::Wireframe,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerLayout {
    Image,
    AxialFocus,
    Wireframe,
    Dvh,
    DoseDvh,
}

impl ViewerLayout {
    /// 偏好持久化用的稳定键名；改名会破坏旧 settings.conf 的恢复。
    pub fn key(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::AxialFocus => "axial_focus",
            Self::Wireframe => "wireframe",
            Self::Dvh => "dvh",
            Self::DoseDvh => "dose_dvh",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "image" => Some(Self::Image),
            "axial_focus" => Some(Self::AxialFocus),
            "wireframe" => Some(Self::Wireframe),
            "dvh" => Some(Self::Dvh),
            "dose_dvh" => Some(Self::DoseDvh),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoseOrientation {
    Vertical,
    Horizontal,
}

impl DoseOrientation {
    pub fn key(self) -> &'static str {
        match self {
            Self::Vertical => "vertical",
            Self::Horizontal => "horizontal",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "vertical" => Some(Self::Vertical),
            "horizontal" => Some(Self::Horizontal),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoseImageMode {
    Axial,
    ThreeView,
}

impl DoseImageMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Axial => "axial",
            Self::ThreeView => "three_view",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "axial" => Some(Self::Axial),
            "three_view" => Some(Self::ThreeView),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisMode {
    Curves,
    Statistics,
    SideBySide,
}

impl AnalysisMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Curves => "curves",
            Self::Statistics => "statistics",
            Self::SideBySide => "side_by_side",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "curves" => Some(Self::Curves),
            "statistics" => Some(Self::Statistics),
            "side_by_side" => Some(Self::SideBySide),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisPane {
    Curves,
    Statistics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusedViewer {
    Image(usize),
    Wireframe,
    Dvh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactPanel {
    Sidebar,
    Inspector,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarTab {
    DisplaySet,
}

impl SidebarTab {
    pub const ALL: [(Self, &'static str, &'static str); 1] =
        [(Self::DisplaySet, "sidebar-display", "患者")];
}

pub struct WorkspaceState {
    pub tab: WorkspaceTab,
    pub sidebar_tab: SidebarTab,
    pub layout: ViewerLayout,
    pub dose_orientation: DoseOrientation,
    pub dose_image_mode: DoseImageMode,
    pub analysis_mode: AnalysisMode,
    pub analysis_fallback: AnalysisPane,
    pub analysis_maximized: Option<AnalysisPane>,
    layouts: [ViewerLayout; 5],
    pub sidebar_open: bool,
    pub inspector_open: bool,
    pub maximized: Option<FocusedViewer>,
    pub compact_panel: Option<CompactPanel>,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            tab: WorkspaceTab::Overview,
            sidebar_tab: SidebarTab::DisplaySet,
            layout: ViewerLayout::Image,
            dose_orientation: DoseOrientation::Vertical,
            dose_image_mode: DoseImageMode::Axial,
            analysis_mode: AnalysisMode::SideBySide,
            analysis_fallback: AnalysisPane::Curves,
            analysis_maximized: None,
            sidebar_open: true,
            inspector_open: false,
            maximized: None,
            compact_panel: None,
            layouts: WorkspaceTab::ALL.map(|(tab, _, _)| tab.default_layout()),
        }
    }
}

impl WorkspaceState {
    pub fn select(&mut self, tab: WorkspaceTab) {
        self.compact_panel = None;
        self.maximized = None;
        self.analysis_maximized = None;
        self.layouts[self.tab.index()] = self.layout;
        self.tab = tab;
        self.layout = self.layouts[tab.index()];
    }

    pub fn set_layout(&mut self, layout: ViewerLayout) {
        self.compact_panel = None;
        self.maximized = None;
        self.analysis_maximized = None;
        if self.tab == WorkspaceTab::Data {
            self.select(match layout {
                ViewerLayout::Image | ViewerLayout::AxialFocus => WorkspaceTab::Overview,
                ViewerLayout::Wireframe => WorkspaceTab::ThreeD,
                ViewerLayout::Dvh | ViewerLayout::DoseDvh => WorkspaceTab::Dose,
            });
        }
        self.layout = layout;
        self.layouts[self.tab.index()] = layout;
    }

    pub fn set_dose_orientation(&mut self, orientation: DoseOrientation) {
        self.dose_orientation = orientation;
    }

    pub fn set_dose_image_mode(&mut self, mode: DoseImageMode) {
        self.maximized = None;
        self.analysis_maximized = None;
        self.compact_panel = None;
        self.dose_image_mode = mode;
    }

    pub fn set_analysis_mode(&mut self, mode: AnalysisMode) {
        self.maximized = None;
        self.analysis_maximized = None;
        self.compact_panel = None;
        self.analysis_mode = mode;
    }

    pub fn is_compact(width: f32) -> bool {
        width < 1180.
    }

    pub fn toggle_panel(&mut self, panel: CompactPanel, compact: bool) {
        if compact {
            self.compact_panel = if self.compact_panel == Some(panel) {
                None
            } else {
                Some(panel)
            };
        } else {
            match panel {
                CompactPanel::Sidebar => self.sidebar_open = !self.sidebar_open,
                CompactPanel::Inspector => self.inspector_open = !self.inspector_open,
            }
        }
    }

    pub fn has_objects(&self) -> bool {
        matches!(
            self.tab,
            WorkspaceTab::Overview | WorkspaceTab::Dose | WorkspaceTab::Data
        )
    }

    pub fn has_rois(&self) -> bool {
        self.tab != WorkspaceTab::Data
    }

    pub fn visible_viewers(&self, compact: bool) -> ([bool; 3], bool) {
        if self.tab == WorkspaceTab::Data || compact && self.compact_panel.is_some() {
            return ([false; 3], false);
        }
        match self.maximized {
            Some(FocusedViewer::Image(axis)) => (std::array::from_fn(|i| i == axis), false),
            Some(FocusedViewer::Wireframe) => ([false; 3], true),
            Some(FocusedViewer::Dvh) => ([false; 3], false),
            None => match self.layout {
                ViewerLayout::Image => ([true; 3], true),
                ViewerLayout::AxialFocus => ([true, false, false], false),
                ViewerLayout::DoseDvh if self.analysis_maximized.is_some() => ([false; 3], false),
                ViewerLayout::DoseDvh => match self.dose_image_mode {
                    DoseImageMode::Axial => ([true, false, false], false),
                    DoseImageMode::ThreeView => ([true; 3], false),
                },
                ViewerLayout::Wireframe => ([false; 3], true),
                ViewerLayout::Dvh => ([false; 3], false),
            },
        }
    }

    pub fn shows_dvh(&self) -> bool {
        self.shows_analysis_pane(AnalysisPane::Curves)
    }

    pub fn shows_statistics(&self) -> bool {
        self.shows_analysis_pane(AnalysisPane::Statistics)
    }

    fn shows_analysis_pane(&self, pane: AnalysisPane) -> bool {
        let shows_analysis = self.tab != WorkspaceTab::Data
            && match self.maximized {
                Some(FocusedViewer::Dvh) => true,
                Some(_) => false,
                None => matches!(self.layout, ViewerLayout::Dvh | ViewerLayout::DoseDvh),
            };
        shows_analysis
            && match self.analysis_maximized {
                Some(maximized) => maximized == pane,
                None => match self.analysis_mode {
                    AnalysisMode::Curves => pane == AnalysisPane::Curves,
                    AnalysisMode::Statistics => pane == AnalysisPane::Statistics,
                    AnalysisMode::SideBySide => true,
                },
            }
    }

    pub fn toggle_analysis_maximized(&mut self, pane: AnalysisPane) {
        if self.tab == WorkspaceTab::Data
            || !matches!(self.layout, ViewerLayout::Dvh | ViewerLayout::DoseDvh)
        {
            return;
        }
        self.maximized = None;
        self.compact_panel = None;
        // 不改 analysis_mode，恢复时仍回到原来的曲线/统计组合。
        self.analysis_maximized = if self.analysis_maximized == Some(pane) {
            None
        } else {
            Some(pane)
        };
    }

    pub fn toggle_maximized(&mut self, viewer: FocusedViewer) {
        self.analysis_maximized = None;
        self.maximized = if self.maximized == Some(viewer) {
            None
        } else {
            Some(viewer)
        };
    }

    pub fn reset_layout(&mut self) {
        self.maximized = None;
        self.analysis_maximized = None;
        self.compact_panel = None;
        self.dose_orientation = DoseOrientation::Vertical;
        self.dose_image_mode = DoseImageMode::Axial;
        self.analysis_mode = AnalysisMode::SideBySide;
        self.analysis_fallback = AnalysisPane::Curves;
        self.layout = self.tab.default_layout();
        self.layouts[self.tab.index()] = self.layout;
    }

    /// 全部标签页的布局快照，供偏好持久化读取。
    pub fn layouts(&self) -> [ViewerLayout; 5] {
        self.layouts
    }

    /// 由落盘偏好恢复各标签页布局；当前标签页立即生效。
    pub fn set_layouts(&mut self, layouts: [ViewerLayout; 5]) {
        self.layouts = layouts;
        self.layout = layouts[self.tab.index()];
    }
}
