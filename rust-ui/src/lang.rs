//! 只本地化应用生成的文案；患者原文、协议标识与医学数值保持不变。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    Cn,
    En,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::Cn => "cn",
            Self::En => "en",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "cn" => Some(Self::Cn),
            "en" => Some(Self::En),
            _ => None,
        }
    }
}

pub struct Strings {
    pub(crate) lang: Lang,
}

static CN: Strings = Strings { lang: Lang::Cn };
static EN: Strings = Strings { lang: Lang::En };

pub fn strings(lang: Lang) -> &'static Strings {
    match lang {
        Lang::Cn => &CN,
        Lang::En => &EN,
    }
}

impl Strings {
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        let translated = TEXT.iter().find(|(key, _, _)| *key == source);
        match translated {
            Some((_, cn, en)) => match self.lang {
                Lang::Cn => cn,
                Lang::En => en,
            },
            None => source,
        }
    }
}

/// 保留消息的两个呈现版本，使切换语言时不需要重放后台事件。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    cn: String,
    en: String,
}

impl Message {
    pub fn new(cn: impl Into<String>, en: impl Into<String>) -> Self {
        Self {
            cn: cn.into(),
            en: en.into(),
        }
    }
    pub fn render(&self, lang: Lang) -> &str {
        match lang {
            Lang::Cn => &self.cn,
            Lang::En => &self.en,
        }
    }
    pub fn contains(&self, needle: &str) -> bool {
        self.cn.contains(needle)
    }
}
impl From<&str> for Message {
    fn from(value: &str) -> Self {
        Self::new(strings(Lang::Cn).text(value), strings(Lang::En).text(value))
    }
}
impl From<String> for Message {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}
impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cn.fmt(f)
    }
}
impl PartialEq<&str> for Message {
    fn eq(&self, other: &&str) -> bool {
        self.cn == *other
    }
}

const TEXT: &[(&str, &str, &str)] = &[
    ("文件", "文件", "File"),
    ("加载此对象", "加载此对象", "Load object"),
    (
        "步长已更改 · 按 Enter 重新计算已勾选的 ROI",
        "步长已更改 · 按 Enter 重新计算已勾选的 ROI",
        "Step changed · press Enter to recompute checked ROIs",
    ),
    (
        "选择 DICOM 目录",
        "选择 DICOM 目录",
        "Choose a DICOM folder",
    ),
    ("投影", "投影", "Projection"),
    (
        "剂量级别必须是有限非负数",
        "剂量级别必须是有限非负数",
        "Dose level must be finite and nonnegative",
    ),
    (
        "等剂量级别必须是有限非负数",
        "等剂量级别必须是有限非负数",
        "Isodose levels must be finite and nonnegative",
    ),
    (
        "Gy 编辑需要有限且大于零的剂量网格最大值",
        "Gy 编辑需要有限且大于零的剂量网格最大值",
        "Gy editing requires a finite positive grid maximum",
    ),
    (
        "转换后的等剂量百分比必须有限",
        "转换后的等剂量百分比必须有限",
        "Converted isodose percentages must be finite",
    ),
    (
        "研究切换中，不能提交空间焦点",
        "研究切换中，不能提交空间焦点",
        "Cannot commit spatial focus while switching studies",
    ),
    (
        "空间来源未配准或不属于当前影像",
        "空间来源未配准或不属于当前影像",
        "Spatial source is unregistered or does not belong to this image",
    ),
    (
        "患者坐标不在当前影像范围",
        "患者坐标不在当前影像范围",
        "Patient coordinates lie outside the image",
    ),
    (
        "无法提交空间焦点",
        "无法提交空间焦点",
        "Cannot commit spatial focus",
    ),
    (
        "影像尺寸与体素数据不一致，无法联动患者坐标",
        "影像尺寸与体素数据不一致，无法联动患者坐标",
        "Image dimensions and voxel data disagree; patient linkage unavailable",
    ),
    (
        "缺少影像内容身份，无法联动患者坐标",
        "缺少影像内容身份，无法联动患者坐标",
        "Image content identity missing; patient linkage unavailable",
    ),
    (
        "缺少 FrameOfReference，无法确认空间对应关系",
        "缺少 FrameOfReference，无法确认空间对应关系",
        "Frame of Reference missing; spatial correspondence cannot be confirmed",
    ),
    (
        "影像空间几何缺失或无效，无法联动患者坐标",
        "影像空间几何缺失或无效，无法联动患者坐标",
        "Image geometry missing or invalid; patient linkage unavailable",
    ),
    (
        "影像方向不是有效正交单位方向，无法联动患者坐标",
        "影像方向不是有效正交单位方向，无法联动患者坐标",
        "Image directions are not orthonormal; patient linkage unavailable",
    ),
    (
        "空间焦点超出当前影像范围",
        "空间焦点超出当前影像范围",
        "Spatial focus is outside the image",
    ),
    (
        "空间焦点版本已耗尽",
        "空间焦点版本已耗尽",
        "Spatial focus revision exhausted",
    ),
    (
        "ROI 身份不属于当前结构集",
        "ROI 身份不属于当前结构集",
        "ROI identity does not belong to this structure set",
    ),
    (
        "ROI 轮廓为空或包含无效坐标，无法定位",
        "ROI 轮廓为空或包含无效坐标，无法定位",
        "ROI contours are empty or invalid; cannot locate",
    ),
    (
        "ROI 无轮廓点落在当前 CT 范围，无法定位",
        "ROI 无轮廓点落在当前 CT 范围，无法定位",
        "No ROI contour point lies inside the CT; cannot locate",
    ),
    (
        "两个导出目标必须位于同一目录",
        "两个导出目标必须位于同一目录",
        "Both export targets must be in the same directory",
    ),
    ("读取目标", "读取目标", "Read target"),
    ("打开目标", "打开目标", "Open target"),
    ("检查已打开目标", "检查已打开目标", "Inspect open target"),
    ("解析目标目录", "解析目标目录", "Resolve target directory"),
    ("检查目标", "检查目标", "Inspect target"),
    (
        "检查事务目录",
        "检查事务目录",
        "Inspect transaction directory",
    ),
    (
        "创建事务目录",
        "创建事务目录",
        "Create transaction directory",
    ),
    (
        "独占创建事务文件",
        "独占创建事务文件",
        "Exclusively create transaction file",
    ),
    ("写入事务文件", "写入事务文件", "Write transaction file"),
    ("同步事务目录", "同步事务目录", "Sync transaction directory"),
    ("安装导出文件", "安装导出文件", "Install export file"),
    ("同步提交记录", "同步提交记录", "Sync commit record"),
    ("保护原文件", "保护原文件", "Protect original file"),
    (
        "同步原文件保护",
        "同步原文件保护",
        "Sync original-file protection",
    ),
    ("更新事务记录", "更新事务记录", "Update transaction record"),
    ("同步事务记录", "同步事务记录", "Sync transaction record"),
    ("读取事务记录", "读取事务记录", "Read transaction record"),
    ("同步恢复结果", "同步恢复结果", "Sync recovery result"),
    ("编码", "编码", "encoding"),
    ("格式", "格式", "format"),
    ("状态", "状态", "state"),
    ("文件名", "文件名", "filename"),
    ("目标名称", "目标名称", "target name"),
    ("原文件记录", "原文件记录", "original-file record"),
    (
        "原 sidecar 记录",
        "原 sidecar 记录",
        "original sidecar record",
    ),
    ("新文件记录", "新文件记录", "new-file record"),
    ("新 sidecar 记录", "新 sidecar 记录", "new sidecar record"),
    ("校验和", "校验和", "checksum"),
    (
        "事务路径不是普通目录",
        "事务路径不是普通目录",
        "transaction path is not a directory",
    ),
    ("WC", "WC", "Window center"),
    ("WW", "WW", "Window width"),
    ("概览", "概览", "Overview"),
    ("结构", "结构", "Structures"),
    ("结构集", "结构集", "RT structures"),
    ("剂量", "剂量", "Dose"),
    ("计划", "计划", "Plans"),
    ("影像尺寸", "影像尺寸", "Image size"),
    ("ROI 数量", "ROI 数量", "ROI count"),
    ("剂量与 DVH", "剂量与 DVH", "Dose & DVH"),
    ("数据", "数据", "Data"),
    ("患者信息", "患者信息", "Patient"),
    ("患者", "患者", "Patient"),
    ("自动", "自动", "Auto"),
    ("搜索结构", "搜索结构", "Search structures"),
    ("显示集", "显示集", "Display set"),
    ("等剂量", "等剂量", "Isodose"),
    ("ROI", "ROI", "ROI"),
    ("ROI 名称", "ROI 名称", "ROI name"),
    ("未命名结构", "未命名结构", "Unnamed structure"),
    ("放大", "放大", "Maximize"),
    ("恢复", "恢复", "Restore"),
    ("相对 %", "相对 %", "Relative %"),
    ("绝对 Gy", "绝对 Gy", "Absolute Gy"),
    ("色洗不透明度", "色洗不透明度", "Color Wash opacity"),
    ("显示全部", "显示全部", "Show all"),
    ("全部隐藏", "全部隐藏", "Hide all"),
    ("复制", "复制", "Duplicate"),
    ("删除", "删除", "Delete"),
    ("复制为新 ROI", "复制为新 ROI", "Duplicate as new ROI"),
    (
        "从结构中删除所选 ROI",
        "从结构中删除所选 ROI",
        "Delete selected ROI from structure",
    ),
    ("导出", "导出", "Export"),
    (
        "将当前 ROI 结构写回为 RTSTRUCT 文件",
        "将当前 ROI 结构写回为 RTSTRUCT 文件",
        "Write the current ROI structure back as an RTSTRUCT file",
    ),
    (
        "请选择结构集保存路径",
        "请选择结构集保存路径",
        "Choose a structure set path",
    ),
    (
        "已取消结构集导出",
        "已取消结构集导出",
        "Structure set export cancelled",
    ),
    (
        "无研究会话，无法导出结构集",
        "无研究会话，无法导出结构集",
        "No study session; cannot export the structure set",
    ),
    ("总剂量", "总剂量", "Total dose"),
    ("无匹配 ROI", "无匹配 ROI", "No matching ROIs"),
    ("导入 DICOM", "导入 DICOM", "Import DICOM"),
    ("合成演示", "合成演示", "Synthetic demo"),
    ("轴位聚焦", "轴位聚焦", "Axial focus"),
    ("三视图审阅", "三视图审阅", "Three-plane review"),
    ("上下排列", "上下排列", "Top / bottom"),
    ("左右排列", "左右排列", "Left / right"),
    ("影像 + DVH", "影像 + DVH", "Image + DVH"),
    ("重置布局", "重置布局", "Reset layout"),
    ("收起侧栏", "收起侧栏", "Hide sidebar"),
    ("展开侧栏", "展开侧栏", "Show sidebar"),
    ("最大化", "最大化", "Maximize"),
    ("还原", "还原", "Restore"),
    (
        "SFRT 工作流尚未在本分支集成",
        "SFRT 工作流尚未在本分支集成",
        "SFRT workflow is not integrated in this branch",
    ),
    ("检查器", "检查器", "Inspector"),
    ("恢复布局", "恢复布局", "Restore layout"),
    ("十字线", "十字线", "Crosshair"),
    ("缩放", "缩放", "Zoom"),
    ("平移", "平移", "Pan"),
    ("窗位", "窗位", "Window/level"),
    ("应用", "应用", "Apply"),
    ("修改颜色", "修改颜色", "Change color"),
    ("网格最大剂量", "网格最大剂量", "Grid maximum dose"),
    ("剂量网格", "剂量网格", "Dose grid"),
    ("体素间距", "体素间距", "Voxel spacing"),
    ("分次数", "分次数", "Fractions"),
    (
        "暂无 Beam 信息",
        "暂无 Beam 信息",
        "No Beam information available",
    ),
    ("标称能量", "标称能量", "Nominal energy"),
    ("起始机架角", "起始机架角", "Initial gantry angle"),
    ("控制点数", "控制点数", "Control points"),
    (
        "修改数值后按 Enter 提交",
        "修改数值后按 Enter 提交",
        "Press Enter to apply edited values",
    ),
    ("取消任务", "取消任务", "Cancel tasks"),
    ("关闭", "关闭", "Close"),
    ("打开", "打开", "Open"),
    ("收起", "收起", "Collapse"),
    ("信息", "信息", "Info"),
    ("暂无影像数据", "暂无影像数据", "No image data"),
    (
        "暂无影像数据，请先导入研究。",
        "暂无影像数据，请先导入研究。",
        "No image data. Import a study first.",
    ),
    ("自动 / 引用链", "自动 / 引用链", "Auto / references"),
    ("不加载", "不加载", "Do not load"),
    (
        "文件声明引用链；影像节点仅为研究容器，选择可显式覆盖引用。",
        "文件声明引用链；影像节点仅为研究容器，选择可显式覆盖引用。",
        "Declared references; image node is a study container only. Explicit selection can override references.",
    ),
    ("2D 全选", "2D 全选", "All 2D"),
    ("3D 全选", "3D 全选", "All 3D"),
    ("DVH 全选", "DVH 全选", "All DVH"),
    ("影像", "影像", "Image"),
    ("DVH 显示", "DVH 显示", "Show DVH"),
    ("显示 DVH", "显示 DVH", "Show DVH"),
    ("参与计算", "参与计算", "Include in calculation"),
    ("全部 ROI", "全部 ROI", "All ROIs"),
    ("当前 ROI", "当前 ROI", "Current ROI"),
    ("全部已加载 ROI", "全部已加载 ROI", "All loaded ROIs"),
    (
        "当前搜索匹配 ROI",
        "当前搜索匹配 ROI",
        "ROIs matching the current search",
    ),
    (
        "组框仅影响当前搜索匹配 ROI",
        "组框仅影响当前搜索匹配 ROI",
        "Group checkboxes affect only ROIs matching the current search",
    ),
    (
        "搜索名称/编号，#精确编号，uid:结构UID",
        "搜索名称/编号，#精确编号，uid:结构UID",
        "Search name/number, #exact number, uid:structure UID",
    ),
    ("全部分类", "全部分类", "All groups"),
    (
        "分类由用户指定，不按名称推断。",
        "分类由用户指定，不按名称推断。",
        "Groups are user-assigned, not inferred from names.",
    ),
    ("清除搜索", "清除搜索", "Clear search"),
    ("恢复 2D Solo", "恢复 2D Solo", "Restore 2D Solo"),
    ("恢复 3D Solo", "恢复 3D Solo", "Restore 3D Solo"),
    ("恢复 DVH Solo", "恢复 DVH Solo", "Restore DVH Solo"),
    ("组 2D", "组 2D", "Group 2D"),
    ("组 3D", "组 3D", "Group 3D"),
    ("组 DVH", "组 DVH", "Group DVH"),
    ("定位", "定位", "Locate"),
    ("未分类", "未分类", "Unassigned"),
    ("其他", "其他", "Other"),
    ("隐藏", "隐藏", "Hidden"),
    ("混合", "混合", "Mixed"),
    ("全部", "全部", "All"),
    (
        "当前工作区不显示等剂量设置，请切换到概览或剂量与 DVH。",
        "当前工作区不显示等剂量设置，请切换到概览或剂量与 DVH。",
        "Isodose settings are available in Overview or Dose & DVH.",
    ),
    (
        "等剂量线 · 全部开/关",
        "等剂量线 · 全部开/关",
        "Isodose lines · all on/off",
    ),
    ("等剂量 Gy", "等剂量 Gy", "Isodose Gy"),
    ("等剂量 %", "等剂量 %", "Isodose %"),
    (
        "% 基于网格最大值，非处方 · Enter/应用提交",
        "% 基于网格最大值，非处方 · Enter/应用提交",
        "% of grid maximum, not prescription · Enter/Apply to commit",
    ),
    (
        "无有效剂量，Gy 编辑不可用",
        "无有效剂量，Gy 编辑不可用",
        "No valid dose; Gy editing is unavailable",
    ),
    ("空闲", "空闲", "Idle"),
    ("更新中", "更新中", "Updating"),
    ("已显示", "已显示", "Displayed"),
    ("失败", "失败", "Failed"),
    ("已取消", "已取消", "Cancelled"),
    ("切片更新中", "切片更新中", "Updating slice"),
    ("切片加载失败", "切片加载失败", "Slice load failed"),
    (
        "切片请求已取消",
        "切片请求已取消",
        "Slice request cancelled",
    ),
    ("暂无影像", "暂无影像", "No image"),
    (
        "切片图像上传失败",
        "切片图像上传失败",
        "Slice image upload failed",
    ),
    (
        "切片图像上传失败，请重试",
        "切片图像上传失败，请重试",
        "Slice image upload failed. Retry.",
    ),
    (
        "3D 轮廓线框 · 双击最大化/恢复",
        "3D 轮廓线框 · 双击最大化/恢复",
        "3D contour wireframe · double-click to maximize/restore",
    ),
    (
        "轮廓线框 · 拖动旋转 · 右键平移 · 滚轮缩放",
        "轮廓线框 · 拖动旋转 · 右键平移 · 滚轮缩放",
        "Contour wireframe · drag to rotate · right-drag to pan · scroll to zoom",
    ),
    (
        "DVH · 双击最大化/恢复",
        "DVH · 双击最大化/恢复",
        "DVH · double-click to maximize/restore",
    ),
    ("计算 DVH", "计算 DVH", "Compute DVH"),
    ("计算所选", "计算所选", "Compute selected"),
    ("显示", "显示", "Show"),
    ("选中优先排列", "选中优先排列", "Show selected ROIs first"),
    (
        "按 ROI 名称升序/降序排列",
        "按 ROI 名称升序/降序排列",
        "Sort ROI names ascending / descending",
    ),
    ("导出可见曲线", "导出可见曲线", "Export visible curves"),
    ("显示本批结果", "显示本批结果", "Show batch results"),
    ("未计算", "未计算", "Not computed"),
    ("计算中", "计算中", "Computing"),
    ("已完成", "已完成", "Completed"),
    ("部分结果", "部分结果", "Partial results"),
    ("已完成/隐藏", "已完成/隐藏", "Completed / hidden"),
    ("采样覆盖", "采样覆盖", "Sampling coverage"),
    ("D98 cGy", "D98 cGy", "D98 cGy"),
    ("D50 cGy", "D50 cGy", "D50 cGy"),
    ("D2 cGy", "D2 cGy", "D2 cGy"),
    ("曲线", "曲线", "Curves"),
    ("剂量统计", "剂量统计", "Dose statistics"),
    ("曲线+统计", "曲线+统计", "Curves + statistics"),
    (
        "曲线 · 放大/恢复",
        "曲线 · 放大/恢复",
        "Curves · maximize/restore",
    ),
    (
        "统计 · 放大/恢复",
        "统计 · 放大/恢复",
        "Statistics · maximize/restore",
    ),
    (
        "分析区 · 双击最大化/恢复",
        "分析区 · 双击最大化/恢复",
        "Analysis · double-click to maximize/restore",
    ),
    (
        "原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例",
        "原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例",
        "Original cumulative cGy / cm³ · coverage=fraction of contour-mask voxels included in volume",
    ),
    (
        "全部 ROI · 原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例",
        "全部 ROI · 原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例",
        "All ROIs · original cumulative cGy / cm³ · coverage=fraction of contour-mask voxels included in volume",
    ),
    (
        "请先选择参与计算的 ROI",
        "请先勾选需要显示的 ROI",
        "Select ROIs to show first",
    ),
    (
        "未计算 · 勾选显示即自动计算并显示",
        "未计算 · 勾选显示即自动计算并显示",
        "Not computed · check Show to compute and display automatically",
    ),
    (
        "本批曲线全部隐藏 · 可点击显示本批结果",
        "本批曲线全部隐藏 · 可点击显示本批结果",
        "All batch curves are hidden · click Show batch results to display them",
    ),
    (
        "导出仅包含已有且显示开启的曲线",
        "导出仅包含已有且显示开启的曲线",
        "Export includes only existing curves with Show DVH enabled",
    ),
    (
        "DVH 剂量 % 基于当前剂量网格最大值；统计显示 cGy / cm³（内部计算使用 Gy）",
        "DVH 剂量 % 基于当前剂量网格最大值；统计显示 cGy / cm³（内部计算使用 Gy）",
        "DVH dose % uses the current dose grid maximum; statistics display cGy / cm³ (computed internally in Gy)",
    ),
    ("微分", "微分", "Differential"),
    ("累计", "累计", "Cumulative"),
    (
        "未选择 ROI，可在 ROI 列表、3D 或 DVH 中选取。",
        "未选择 ROI，可在 ROI 列表、3D 或 DVH 中选取。",
        "Select an ROI in the list, 3D view or DVH.",
    ),
    ("当前未加载剂量", "当前未加载剂量", "No dose loaded"),
    ("未加载计划", "未加载计划", "No plan loaded"),
    ("未加载结构", "未加载结构", "No structure set loaded"),
    ("未加载剂量", "未加载剂量", "No dose loaded"),
    ("成功加载", "成功加载", "Successfully loaded"),
    ("正在加载…", "正在加载…", "Loading…"),
    (
        "关联状态以显示集声明引用为准",
        "关联状态以显示集声明引用为准",
        "Association status follows the declared references in the display set",
    ),
    ("色洗关闭", "色洗关闭", "Color Wash off"),
    (
        "等剂量百分比以剂量网格最大值归一化，非处方剂量。",
        "等剂量百分比以剂量网格最大值归一化，非处方剂量。",
        "Isodose percentages are normalized to the dose grid maximum, not prescription dose.",
    ),
    (
        "研究对象与引用",
        "研究对象与引用",
        "Study objects and references",
    ),
    (" · 当前", " · 当前", " · current"),
    (
        "DVH 计算中 · 当前为部分结果，不可导出",
        "DVH 计算中 · 当前为部分结果，不可导出",
        "DVH computing · partial results, export unavailable",
    ),
    (
        "DVH Statistics · 当前可见 ROI · 原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例",
        "DVH Statistics · 全部 ROI · 原始累计 cGy / cm³ · 覆盖=计入体积的轮廓掩膜体素比例",
        "DVH statistics · all ROIs · original cumulative cGy / cm³ · coverage=fraction of contour-mask voxels included in volume",
    ),
    ("覆盖", "覆盖", "Coverage"),
    (
        "当前研究影像（仅组织容器）",
        "当前研究影像（仅组织容器）",
        "Current study image (container only)",
    ),
    (
        "研究影像（尚未加载）",
        "研究影像（尚未加载）",
        "Study image (not loaded)",
    ),
    ("当前加载组合", "当前加载组合", "Loaded combination"),
    ("剂量来源", "剂量来源", "Dose source"),
    ("跟随剂量引用", "跟随剂量引用", "Follow dose references"),
    ("跟随计划引用", "跟随计划引用", "Follow plan references"),
    ("自动选择剂量", "自动选择剂量", "Auto-select dose"),
    ("显示 3D", "显示 3D", "Show 3D"),
    (
        "右键 ROI 可显示 3D，支持多个 ROI 叠加；DVH 在分析区控制。",
        "右键 ROI 可显示 3D，支持多个 ROI 叠加；DVH 在分析区控制。",
        "Right-click ROIs to show overlapping 3D views; control DVH in the analysis panel.",
    ),
    ("RTPLAN 计划", "RTPLAN 计划", "RTPLAN Plan"),
    ("RTDOSE 剂量", "RTDOSE 剂量", "RTDOSE Dose"),
    ("关联剂量数：", "关联剂量数：", "Linked doses:"),
    ("（当前已加载）", "（当前已加载）", " (currently loaded)"),
    ("（未加载）", "（未加载）", " (not loaded)"),
    (
        "（已加载 UID，具体对象有歧义）",
        "（已加载 UID，具体对象有歧义）",
        " (loaded UID; object identity ambiguous)",
    ),
    (
        "当前 PLAN→STRUCT 关系无法确认（扫描对象缺失或 UID 重复）",
        "当前 PLAN→STRUCT 关系无法确认（扫描对象缺失或 UID 重复）",
        "Cannot confirm the loaded PLAN→STRUCT relationship (scan object missing or duplicate UID)",
    ),
    (
        "当前 PLAN 未声明 STRUCT 引用，不能确认与已加载结构的关联",
        "当前 PLAN 未声明 STRUCT 引用，不能确认与已加载结构的关联",
        "The loaded PLAN declares no STRUCT reference; association with the loaded structure is unconfirmed",
    ),
    (
        "当前已加载 PLAN / STRUCT 组合与文件声明不一致",
        "当前已加载 PLAN / STRUCT 组合与文件声明不一致",
        "The loaded PLAN / STRUCT combination differs from the file's declared reference",
    ),
    (
        "当前 DOSE→PLAN 关系无法确认（扫描对象缺失或 UID 重复）",
        "当前 DOSE→PLAN 关系无法确认（扫描对象缺失或 UID 重复）",
        "Cannot confirm the loaded DOSE→PLAN relationship (scan object missing or duplicate UID)",
    ),
    (
        "当前 DOSE 未声明 PLAN 引用，不能确认与已加载计划的关联",
        "当前 DOSE 未声明 PLAN 引用，不能确认与已加载计划的关联",
        "The loaded DOSE declares no PLAN reference; association with the loaded plan is unconfirmed",
    ),
    (
        "当前已加载 DOSE / PLAN 组合与文件声明不一致",
        "当前已加载 DOSE / PLAN 组合与文件声明不一致",
        "The loaded DOSE / PLAN combination differs from the file's declared reference",
    ),
    ("（已加载）", "（已加载）", " (loaded)"),
    ("（待加载验证）", "（待加载验证）", " (load to validate)"),
    (
        "（UID 重复，引用有歧义）",
        "（UID 重复，引用有歧义）",
        " (duplicate UID; ambiguous reference)",
    ),
    (
        "RTSTRUCT 当前已加载结构（扫描列表中无对应对象）",
        "RTSTRUCT 当前已加载结构（扫描列表中无对应对象）",
        "RTSTRUCT currently loaded (absent from scan list)",
    ),
    (
        "引用有歧义，存在多个同 UID 对象",
        "引用有歧义，存在多个同 UID 对象",
        "Ambiguous reference: multiple objects share this UID",
    ),
    ("引用对象缺失", "引用对象缺失", "Referenced object missing"),
    (
        "未关联对象（引用为空或父级未知）",
        "未关联对象（引用为空或父级未知）",
        "Unassociated objects (empty reference or unknown parent)",
    ),
    (
        "导入 DICOM 目录 · 非临床验证软件",
        "导入 DICOM 目录 · 非临床验证软件",
        "Import a DICOM folder · not clinically validated",
    ),
    (
        "正在加载合成演示（无患者数据）…",
        "正在加载合成演示（无患者数据）…",
        "Loading synthetic demo (no patient data)…",
    ),
    (
        "正在解析 DICOM 目录…",
        "正在解析 DICOM 目录…",
        "Parsing DICOM folder…",
    ),
    (
        "正在切换 RT 对象（复用影像体积）…",
        "正在切换 RT 对象（复用影像体积）…",
        "Switching RT objects (reusing image volume)…",
    ),
    (
        "数据已加载 · 三视图滚轮翻片，点击联动十字线",
        "数据已加载 · 三视图滚轮翻片，点击联动十字线",
        "Data loaded · scroll to change slices, click to link crosshairs",
    ),
    (
        "窗位必须有限，窗宽必须大于 0",
        "窗位必须有限，窗宽必须大于 0",
        "Window center must be finite and width must be greater than 0",
    ),
    (
        "等剂量级别已更新 · 百分比基于剂量网格最大值，非处方剂量",
        "等剂量级别已更新 · 百分比基于剂量网格最大值，非处方剂量",
        "Isodose levels updated · percentages use grid maximum, not prescription dose",
    ),
    (
        "剂量步长必须是正数",
        "剂量步长必须是正数",
        "Dose step must be positive",
    ),
    (
        "剂量步长必须是有限正数",
        "剂量步长必须是有限正数",
        "Dose step must be finite and positive",
    ),
    (
        "请先选择 DVH ROI",
        "请先选择 DVH ROI",
        "Select DVH ROIs first",
    ),
    ("正在计算 DVH…", "正在计算 DVH…", "Computing DVH…"),
    (
        "已取消后台任务",
        "已取消后台任务",
        "Background tasks cancelled",
    ),
    (
        "已定位到原始轮廓点对应体素（非几何质心）",
        "已定位到原始轮廓点对应体素（非几何质心）",
        "Located voxel of an original contour point (not geometric centroid)",
    ),
    (
        "已有导出正在选择路径或保存，请等待完成后重试",
        "已有导出正在选择路径或保存，请等待完成后重试",
        "An export is choosing a path or saving. Wait before retrying.",
    ),
    (
        "DVH 仍在计算，完成后才能导出完整结果",
        "DVH 仍在计算，完成后才能导出完整结果",
        "DVH is still computing. Export complete results after it finishes.",
    ),
    (
        "DVH 来源信息不可用，请重新计算后导出",
        "DVH 来源信息不可用，请重新计算后导出",
        "DVH source information unavailable. Recompute before exporting.",
    ),
    (
        "没有可见且已计算的 DVH，请先选择 ROI 并计算",
        "没有可见且已计算的 DVH，请先选择 ROI 并计算",
        "No visible computed DVH. Select ROIs and compute first.",
    ),
    (
        "请选择导出保存路径",
        "请选择导出保存路径",
        "Choose an export path",
    ),
    ("已取消导出", "已取消导出", "Export cancelled"),
    (
        "恢复任务未被接收，请重试",
        "恢复任务未被接收，请重试",
        "Recovery task was not accepted. Retry.",
    ),
    (
        "已取消恢复，原文件未更改",
        "已取消恢复，原文件未更改",
        "Recovery cancelled; original files unchanged",
    ),
    (
        "已取消覆盖，原文件未更改",
        "已取消覆盖，原文件未更改",
        "Overwrite cancelled; original files unchanged",
    ),
    (
        "正在保存 CSV 与来源 sidecar…",
        "正在保存 CSV 与来源 sidecar…",
        "Saving CSV and source sidecar…",
    ),
    (
        "导出事务已恢复，请重新导出",
        "导出事务已恢复，请重新导出",
        "Export transaction recovered. Export again.",
    ),
    (
        "发现未完成的导出",
        "发现未完成的导出",
        "Incomplete export detected",
    ),
    (
        "恢复会根据事务记录检查并恢复原文件；如果文件已被外部更改，将停止并保留现场。恢复后请重新导出。",
        "恢复会根据事务记录检查并恢复原文件；如果文件已被外部更改，将停止并保留现场。恢复后请重新导出。",
        "Recovery checks the transaction record and restores original files. If files changed externally, it stops and preserves them. Export again after recovery.",
    ),
    ("取消", "取消", "Cancel"),
    ("恢复原文件", "恢复原文件", "Restore originals"),
    (
        "确认替换导出文件？",
        "确认替换导出文件？",
        "Replace export files?",
    ),
    ("替换文件", "替换文件", "Replace files"),
    (
        "后台任务未被接收，请重试",
        "后台任务未被接收，请重试",
        "Background task was not accepted. Retry.",
    ),
    (
        "后台任务异常，请重试",
        "后台任务异常，请重试",
        "Background task failed unexpectedly. Retry.",
    ),
    ("加载", "加载", "Load"),
    ("切片", "切片", "Slice"),
    ("色洗", "色洗", "Color Wash"),
    ("线框", "线框", "Wireframe"),
    (
        "后台任务未被接收",
        "后台任务未被接收",
        "Background task was not accepted",
    ),
    (
        "后台任务异常",
        "后台任务异常",
        "Unexpected background-task failure",
    ),
    ("Head", "头部", "Head"),
    ("Abdomen", "腹部", "Abdomen"),
    ("Lung", "肺", "Lung"),
    ("Bone", "骨", "Bone"),
    ("Fit All", "适配全部", "Fit all"),
    ("Fit Selected", "适配所选", "Fit selected"),
    ("Reset", "重置", "Reset"),
    ("Statistics", "统计", "Statistics"),
    ("DVH Statistics", "DVH 统计", "DVH statistics"),
    ("Export CSV", "导出 CSV", "Export CSV"),
    (
        "Export CSV + Source",
        "导出 CSV 与来源",
        "Export CSV + source",
    ),
    ("Step Gy", "步长 Gy", "Step Gy"),
    ("Dose %", "剂量 %", "Dose %"),
    ("Dose cGy", "剂量 cGy", "Dose cGy"),
    ("Volume %", "体积 %", "Volume %"),
    ("Volume cm³", "体积 cm³", "Volume cm³"),
    ("Volume (%)", "体积 (%)", "Volume (%)"),
    ("Volume (cm³)", "体积 (cm³)", "Volume (cm³)"),
    (
        "Dose (% of grid max)",
        "剂量（网格最大值 %）",
        "Dose (% of grid max)",
    ),
    ("Dose (cGy)", "剂量 (cGy)", "Dose (cGy)"),
    ("Min cGy", "最小 cGy", "Min cGy"),
    ("Mean cGy", "平均 cGy", "Mean cGy"),
    ("Max cGy", "最大 cGy", "Max cGy"),
    ("Targets", "靶区", "Targets"),
    ("OAR", "危及器官", "OAR"),
];

const FORMATS: &[(&str, &str, &str)] = &[
    (
        "dvh_batch_step",
        "本批实际步长：{} · 上方 Step 为下批草稿",
        "Actual batch step: {} · Step above is a draft for the next batch",
    ),
    (
        "dvh_counts",
        "已选计算 {} · 已计算 {} · 可见曲线 {}",
        "Selected for calculation {} · Computed {} · Visible curves {}",
    ),
    (
        "loaded_context",
        "PLAN：{} · STRUCT：{} · DOSE：{}",
        "PLAN: {} · STRUCT: {} · DOSE: {}",
    ),
    ("roi_count", "总数 {} · 匹配 {}", "Total {} · Matching {}"),
    (
        "image_pending_title",
        "{} · 显示 {} → 目标 {} · {}",
        "{} · displayed {} → target {} · {}",
    ),
    ("solo", "仅显示 {}", "Solo {}"),
    ("export_io", "{} {}：{}", "{} {}:{}"),
    (
        "export_invalid",
        "导出目标不是普通文件或目标路径无效：{}",
        "Export target is not a regular file or the path is invalid: {}",
    ),
    (
        "export_unsupported",
        "导出路径名称无法安全记录：{}",
        "Export path name cannot be recorded safely: {}",
    ),
    (
        "export_confirm",
        "需要确认覆盖 {} 个已存在文件",
        "Confirmation required to overwrite {} existing files",
    ),
    (
        "export_changed",
        "确认后导出目标已发生变化：{}",
        "Export target changed after confirmation: {}",
    ),
    (
        "export_recovery",
        "存在未完成的导出事务，请先恢复：{}",
        "Incomplete export transaction; recover first: {}",
    ),
    (
        "export_journal",
        "导出事务记录损坏（{}），已保留现场：{}",
        "Invalid export transaction record ({}); preserved at: {}",
    ),
    (
        "export_conflict",
        "恢复发现文件已被外部更改，未覆盖：{}",
        "Recovery detected externally modified files; not overwritten: {}",
    ),
    (
        "export_rollback",
        "导出与回滚未完成，请保留原文件并检查事务资料：{} · 原因：{} · 回滚：{}",
        "Export and rollback did not complete. Preserve original files and inspect transaction records at: {} · Cause (original): {} · Rollback diagnostic (original): {}",
    ),
    (
        "export_cleanup",
        "事务清理失败（{}），路径 {}：{}",
        "Transaction cleanup failed ({}), path {}: {}",
    ),
    (
        "image_title",
        "{} · {} · {} · 双击标题放大/恢复",
        "{} · {} · {} · double-click title to maximize/restore",
    ),
    (
        "dvh_point",
        "{} · 剂量 {} · 体积 {}",
        "{} · dose {} · volume {}",
    ),
    ("plan", "计划：{}", "Plan: {}"),
    ("dose_summary", "网格最大剂量：{} Gy", "Grid maximum: {} Gy"),
    (
        "selected_roi",
        "已选 ROI：{}\n编号：{}",
        "Selected ROI: {}\nNumber: {}",
    ),
    ("roi_details", "{}\n编号：{}", "{}\nNumber: {}"),
    ("contours", "轮廓数：{}", "Contours: {}"),
    (
        "roi_style",
        "颜色 RGB：{}\n显隐 2D/3D/DVH：{}",
        "RGB: {}\nVisibility 2D/3D/DVH: {}",
    ),
    (
        "roi_bounds",
        "轮廓包围盒 mm：{} → {}",
        "Contour bounds mm: {} → {}",
    ),
    (
        "dvh_summary",
        "已有 DVH 体积：{} cm³\n覆盖率：{}",
        "Computed DVH volume: {} cm³\nCoverage: {}",
    ),
    (
        "focus",
        "患者坐标 mm：{}, {}, {}\n体素：{}\n焦点 revision：{}",
        "Patient mm: {}, {}, {}\nVoxel: {}\nFocus revision: {}",
    ),
    (
        "spatial_error",
        "空间联动不可用：{}",
        "Spatial linkage unavailable: {}",
    ),
    (
        "patient_summary",
        "计划：{}\n网格最大值：{} Gy · {} 次分割\n设备：{}",
        "Plan: {}\nGrid max: {} Gy · {} fractions\nMachine: {}",
    ),
    ("grid", "影像网格：{} × {} × {}", "Image grid: {} × {} × {}"),
    (
        "references",
        "计划引用：{} · 结构引用：{}",
        "Plan reference: {} · Structure reference: {}",
    ),
    (
        "cursor",
        " · 光标 LPS mm [{}, {}, {}]",
        " · Cursor LPS mm [{}, {}, {}]",
    ),
    (
        "folder_failed",
        "目录选择失败：{}",
        "Folder selection failed: {}",
    ),
    ("task_failed", "{}失败：{}", "{} failed: {}"),
    ("recovery_failed", "恢复失败：{}", "Recovery failed: {}"),
    ("load_failed", "加载失败：{}", "Load failed: {}"),
    ("roi_edit_failed", "ROI 编辑失败：{}", "ROI edit failed: {}"),
    (
        "slice_loaded",
        "{} · 切片 {} · {} ms",
        "{} · slice {} · {} ms",
    ),
    ("slice_failed", "切片失败：{}", "Slice failed: {}"),
    ("wash_failed", "色洗失败：{}", "Color Wash failed: {}"),
    (
        "wire_failed",
        "线框生成失败：{}",
        "Wireframe generation failed: {}",
    ),
    (
        "dvh_progress",
        "DVH 已完成 {} 个 ROI…",
        "DVH completed {} ROIs…",
    ),
    (
        "dvh_done",
        "DVH 完成 · {} 个 ROI · {} ms",
        "DVH complete · {} ROIs · {} ms",
    ),
    ("dvh_failed", "DVH：{}", "DVH: {}"),
    (
        "export_done",
        "CSV 与来源 sidecar 已导出到 {}",
        "CSV and source sidecar exported to {}",
    ),
    (
        "struct_export_done",
        "结构集已导出到 {}",
        "Structure set exported to {}",
    ),
    ("export_failed", "导出失败：{}", "Export failed: {}"),
    (
        "sfrt_done",
        "SFRT 生成完成：{} 个 ROI · 体积比 {}% · {} ms",
        "SFRT done: {} ROIs · volume ratio {}% · {} ms",
    ),
    (
        "sfrt_failed",
        "SFRT 生成失败：{}",
        "SFRT generation failed: {}",
    ),
    ("locate_failed", "无法定位：{}", "Cannot locate: {}"),
    (
        "serialize_failed",
        "导出快照序列化失败：{}",
        "Export snapshot serialization failed: {}",
    ),
    (
        "save_path_failed",
        "保存路径选择失败：{}",
        "Save path selection failed: {}",
    ),
    (
        "overwrite_detail",
        "已有 {} 个同名文件存在。确认后会替换文件对；保存前还会核对文件是否被外部更改。",
        "{} existing files found. Confirmation replaces the file pair; files are checked again for external changes before saving.",
    ),
    (
        "stats_failed",
        "统计窗口失败：{}",
        "Statistics window failed: {}",
    ),
];

impl Strings {
    pub fn axes(&self) -> [&'static str; 3] {
        match self.lang {
            Lang::Cn => ["轴位", "冠状位", "矢状位"],
            Lang::En => ["Axial", "Coronal", "Sagittal"],
        }
    }
    pub fn format(&self, key: &str, values: &[String]) -> String {
        let (_, cn, en) = FORMATS
            .iter()
            .find(|(id, _, _)| *id == key)
            .expect("known UI template");
        let template = match self.lang {
            Lang::Cn => cn,
            Lang::En => en,
        };
        assert_eq!(
            template.matches("{}").count(),
            values.len(),
            "UI template arity: {key}"
        );
        let mut parts = template.split("{}");
        let mut result = parts.next().unwrap_or_default().to_string();
        for (part, value) in parts.zip(values) {
            result.push_str(value);
            result.push_str(part);
        }
        result
    }
}
impl Message {
    pub fn wrap(key: &str, detail: Self) -> Self {
        Self::new(
            strings(Lang::Cn).format(key, &[detail.cn]),
            strings(Lang::En).format(key, &[detail.en]),
        )
    }
    pub fn formatted(key: &str, values: &[String]) -> Self {
        Self::new(
            strings(Lang::Cn).format(key, values),
            strings(Lang::En).format(key, values),
        )
    }
    pub fn failure(key: &str, error: impl std::fmt::Display) -> Self {
        let error = error.to_string();
        Self::new(
            strings(Lang::Cn).format(key, &[strings(Lang::Cn).text(&error).to_owned()]),
            strings(Lang::En).format(key, &[strings(Lang::En).text(&error).to_owned()]),
        )
    }
    pub fn task_failed(kind: &str, detail: &str) -> Self {
        Self::new(
            strings(Lang::Cn).format(
                "task_failed",
                &[
                    strings(Lang::Cn).text(kind).into(),
                    strings(Lang::Cn).text(detail).into(),
                ],
            ),
            strings(Lang::En).format(
                "task_failed",
                &[
                    strings(Lang::En).text(kind).into(),
                    strings(Lang::En).text(detail).into(),
                ],
            ),
        )
    }
    pub fn slice_loaded(axis: usize, index: usize, millis: u128) -> Self {
        Self::new(
            strings(Lang::Cn).format(
                "slice_loaded",
                &[
                    strings(Lang::Cn).axes()[axis].into(),
                    index.to_string(),
                    millis.to_string(),
                ],
            ),
            strings(Lang::En).format(
                "slice_loaded",
                &[
                    strings(Lang::En).axes()[axis].into(),
                    index.to_string(),
                    millis.to_string(),
                ],
            ),
        )
    }
}

// 在错误仍有结构化类型时生成呈现版本，绝不在拼接后的路径/患者原文上替换。
impl crate::export_files::ExportError {
    pub(crate) fn ui_message(&self) -> Message {
        use crate::export_files::ExportError::*;
        let en = strings(Lang::En);
        let detail = match self {
            Io {
                operation,
                path,
                source,
            } => en.format(
                "export_io",
                &[
                    en.text(operation).into(),
                    path.display().to_string(),
                    source.to_string(),
                ],
            ),
            DifferentDirectories => en.text("两个导出目标必须位于同一目录").into(),
            InvalidTarget(path) => en.format("export_invalid", &[path.display().to_string()]),
            UnsupportedPath(path) => en.format("export_unsupported", &[path.display().to_string()]),
            OverwriteRequired(paths) => en.format("export_confirm", &[paths.len().to_string()]),
            TargetChanged(path) => en.format("export_changed", &[path.display().to_string()]),
            RecoveryRequired { transaction } => {
                en.format("export_recovery", &[transaction.display().to_string()])
            }
            InvalidJournal {
                transaction,
                reason,
            } => en.format(
                "export_journal",
                &[en.text(reason).into(), transaction.display().to_string()],
            ),
            RecoveryConflict(path) => en.format("export_conflict", &[path.display().to_string()]),
            // 嵌套诊断已是不透明原文，保留明细而不解析其中可能出现的路径。
            RollbackFailed {
                transaction,
                cause,
                rollback,
            } => en.format(
                "export_rollback",
                &[
                    transaction.display().to_string(),
                    cause.clone(),
                    rollback.clone(),
                ],
            ),
            CleanupFailed {
                outcome,
                path,
                source,
            } => en.format(
                "export_cleanup",
                &[
                    format!("{outcome:?}"),
                    path.display().to_string(),
                    source.to_string(),
                ],
            ),
        };
        Message::new(self.to_string(), detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalogs_are_complete_unique_and_have_matching_arity() {
        let mut keys = HashSet::new();
        for (key, cn, en) in TEXT {
            assert!(keys.insert(key), "duplicate text key {key}");
            assert!(!cn.is_empty() && !en.is_empty(), "empty translation {key}");
            assert!(
                !en.chars().any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
                "untranslated {key}"
            );
        }
        keys.clear();
        for (key, cn, en) in FORMATS {
            assert!(keys.insert(key), "duplicate format key {key}");
            let count = cn.matches("{}").count();
            assert_eq!(count, en.matches("{}").count(), "template {key}");
            let values = vec!["原文{} {name} / unchanged".into(); count];
            for lang in [Lang::Cn, Lang::En] {
                let rendered = strings(lang).format(key, &values);
                assert_eq!(rendered.matches("原文{} {name} / unchanged").count(), count);
            }
        }
        assert_eq!(Lang::from_code("en"), Some(Lang::En));
        assert_eq!(Lang::from_code("bad"), None);
    }

    #[test]
    fn messages_keep_both_languages_and_never_translate_interpolated_data() {
        let msg = Message::formatted("plan", &["取消 {计划} %".into()]);
        assert_eq!(msg.render(Lang::Cn), "计划：取消 {计划} %");
        assert_eq!(msg.render(Lang::En), "Plan: 取消 {计划} %");
        let status: Message = "正在计算 DVH…".into();
        assert_eq!(status.render(Lang::En), "Computing DVH…");
        let failure = Message::failure("locate_failed", "ROI 身份不属于当前结构集");
        assert!(failure.render(Lang::En).contains("ROI identity"));
        let path = std::path::PathBuf::from("/original/取消 {路径}.csv");
        let failure = crate::export_files::ExportError::InvalidTarget(path.clone()).ui_message();
        assert!(failure.render(Lang::En).contains(path.to_str().unwrap()));
        assert!(failure.render(Lang::En).starts_with("Export target"));
    }
}
