# RT-009 ROI Explorer 与患者空间焦点工程验收

日期：2026-10-17。本项只实现当前已加载研究内的 ROI 操作和三视图空间联动，不实现跨研究配准，不改变 DVH、统计、切片采样或 CSV 数学语义。

## 功能与身份边界

| 功能 | 实现与限制 |
|---|---|
| typed ROI | 所有可见性、选择、分类、Solo、Locate 闭包捕获 `(struct_uid, roi_number)`；执行时查找当前成员，筛选后不会误用局部数组下标 |
| 搜索 | 名称不区分大小写，支持 Unicode；普通数字匹配名称/编号，`#2` 为精确编号，`uid:...` 搜索结构 UID，避免 DICOM UID 常见数字污染编号筛选 |
| 手工分组 | 未分类 / Targets / OAR / 其他；在选中 ROI 的 Inspector 中明确指定，不按名称猜测医学类别；支持分类过滤、分组折叠 |
| 批量显隐 | 原全局 2D/3D/DVH 开关保留；组按钮只操作当前组且匹配搜索/过滤的 ROI；显示全部/混合/隐藏状态 |
| Solo | 三个通道各自排他显示并保存首次 Solo 前显隐；可恢复；普通显隐/批量操作使对应旧 Solo 快照失效，避免覆盖后来的手工修改 |
| 共享选择 | Explorer、DVH 最近点点击、3D 线框选取共用 `RoiId`；2D/3D/DVH 高亮、Inspector 使用同一身份；隐藏 3D ROI 不取消跨视图选择，Fit Selected 仍检查可见性 |
| Inspector | 原始 ROI 名称/编号/结构 UID，当前 UI 颜色和三通道可见性，用户分类，原始患者坐标包围盒，已有 DVH 统计/coverage；打开 Inspector 不主动计算 DVH |
| Locate | 使用首个落在 CT 内的有效原始轮廓点，取最近体素，明确不是质心或 ROI 内部保证；未知身份、空/畸形/非有限轮廓、全部轮廓点越界或无效几何拒绝，不把越界点静默 clamp 到原点 |
| 来源变化 | 同 Store、同 STRUCT 内容保留 UI 选择/分类；新研究或 STRUCT 内容变化清理分类、Solo、选择和旧可见性继承；同 CT 切 RT 保留空间焦点，新研究重新建立焦点 |

分组和搜索偏好仅在当前窗口会话内保存，不写入 DICOM，不持久化到磁盘。

## 空间映射与联动

`spatial.rs` 独立于 Viewer 的像素适配实现受检验的 `PatientGeometry`：

```text
patient_mm = origin + col*dx*row_dir + row*dy*col_dir + slice*dz*(row_dir × col_dir)
```

检查体积尺寸/数组 shape、有限 origin/spacing/方向、正间距、单位正交方向，以及真实输入的 FrameOfReferenceUID 和 CT 内容身份。逆映射使用方向矩阵的受检验逆；体积外/非有限输入拒绝，原有 ties-even 体素取整保留。单片仅接收实际平面，不把 parser 的 dz=1 占位外推为真实层厚。

`SpatialFocus` 保存患者毫米坐标、体素、revision、CT 内容 revision 与 Frame UID。同来源同体素不递增，同 CT RT 切换保留；不同 CT/Frame 或不属于当前来源的患者坐标请求拒绝。无配准关系时不跨研究同步。

点击先复用 `screen_to_image` / `view_to_voxel`，滑块、滚轮和 Locate 统一提交焦点。点击要求 Ready 且 frame key/source/fixed index 匹配；loading/pending/failed/过期帧不参与定位。新切片请求、离开图像或导航时清理旧光标读数。焦点读数与光标读数分开标示；只给患者坐标，不新增剂量采样读数。无效几何在 Inspector 明确给出不可联动原因。

zoom/pan、窗位、布局和 Tab 不修改焦点；只更新需要的切片，不把窗口布局同步为无条件 zoom 或图层同步。

## 实际验证

- `cargo test --workspace --locked -- --test-threads=1`：156 passed、0 failed、4 ignored；其中 desktop 106 passed/0 failed/1 ignored、main 1 passed。
- `cargo check --workspace --all-targets --locked` 与 desktop all-targets clippy：通过；其他模块既有告警及 app 既有嵌套 if 风格告警保留。新增两个模块定向 rustfmt 通过，diff-check 通过。
- `roi_explorer` 单测：同名/同编号不同结构身份、分类/数字/UID 搜索、三态显示、Solo 首快照及来源失效。
- `spatial` 五项单测：旋转方向/非零 origin/各向异性坐标往返、ties-even、非法几何/Frame 缺失拒绝、单片平面、焦点 revision 和源隔离、原始轮廓定位及空/非有限/越界拒绝。
- GPUI 回归：真实键盘搜索和 ROI 按钮操作、同名 ROI 不混淆、分类/筛选/组显隐、三通道 Solo/恢复、Locate；患者焦点滑块更新、重复值不递增、过期/加载中切片点击拒绝、源不匹配拒绝；同 CT RT 切换保留/新研究清理；DVH/3D 真实 pointer 选取共享身份；原显隐、相机 Fit、布局尺寸/缩放、缓存、DVH 单位/导出回归继续通过。
- release 真实窗口 synthetic 冒烟：`python3 -I scripts/run_smoke.py --output /tmp/rtview-rt009-final-smoke --repeats 1 --timeout 120` 完成；6 阶段、162 trace events、6 slice requests，三轴各 1 miss + 1 image hit，10 项产物均在仓库外。该入口不自动操作所有新增 ROI 控件，控件交互由上述 GPUI 测试覆盖；present 仍不可用。

## 验收边界

仅为合成数据、确定性几何和 GPUI 测试平台工程验证。未运行患者输入，不宣称临床准确性、跨研究配准、患者性能或真实 Retina 人工验收。RT-009 工程步骤完成；人工工作流/极长名称/大量 ROI 的实机体验作为 RT-012 QA 保留。
