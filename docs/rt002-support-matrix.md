# RT-002 影像/引用/几何/单位 支持与拒绝矩阵

本文档记录 `rust-core` DICOM 解析路径（`rust-core/src/dicom_parser.rs`）在 RT-002 范围内
**代码可确认**的支持与拒绝边界，以及尚需独立医学验收的条目。所有结论来自合成 fixture /
单元测试与源码阅读，**不代表患者验收、临床准确性或完整 DICOM 兼容性**。

范围约定：规则轴位（axial）CT/MR 影像栈与规则轴向剂量网格；不扩展倾斜、非均匀、非笛卡尔
等新算法。文档不包含患者数据、UID、私有路径或截图。

## 1. 影像序列（CT/MR）

| 输入 | 结论 | 依据 |
|------|------|------|
| 单一 CT 或单一 MR `SeriesInstanceUID` 序列 | 支持 | `dicom_fixture::single_image_series_loads_and_mixed_series_are_rejected` |
| 目录内多序列、CT/MR 混合 modality、缺失 `SeriesInstanceUID` | 拒绝（解码前） | 同上 |
| `Rows`/`Columns` 缺失或非正 | 拒绝 | `dicom_parser` 加载分支 + `inconsistent_image_geometry_is_rejected_before_pixel_load` |
| `PixelSpacing` 缺失、长度≠2、非有限、≤0，或序列内不一致 | 拒绝 | `validate_image_geometry` |
| `ImageOrientationPatient` 长度≠6、非有限、非单位正交，或序列内不一致 | 拒绝，仅接受轴向（法向≈+Z） | `irregular_or_oblique_image_positions_are_rejected` |
| `ImagePositionPatient` 缺失/非有限、平面内漂移、Z 重复、层间距不均匀 | 拒绝 | 同上 |
| 规则非单位层间距 | 支持（保留实际 dz） | `regular_non_unit_axial_spacing_is_preserved` |
| `FrameOfReferenceUID` 缺失或 CT/MR 序列内不一致 | 拒绝 | `ct_and_selected_rtstruct_frame_of_reference_must_match` |
| CT 切片 SOPInstanceUID 缺失或重复 | 拒绝 | `dicom_parser` `sop_uids` 集合校验 |
| 单帧多帧/`NumberOfFrames`≠1、`SamplesPerPixel`≠1、非 MONOCHROME1/2 | 拒绝 | `image_pixel_failures_and_multiframe_inputs_are_rejected` |
| 像素字节数与 `rows*cols*bits/8` 不符（末字节 0 偶数填充除外）、解码失败 | 拒绝 | 同上 |
| `RescaleSlope`=0/NaN/∞、多值或 rescale 后超出 i16 | 拒绝 | 同上 |
| Rescale 正常范围 | 支持，**恰好应用一次** Modality LUT | `image_pixel_failures_and_multiframe_inputs_are_rejected` 高值用例 |

## 2. RT 引用链（RTDOSE → RTPLAN → RTSTRUCT）

| 输入 | 结论 | 依据 |
|------|------|------|
| 未显式选择时按 RTDOSE→RTPLAN→RTSTRUCT 引用跟随 | 支持 | 选择器单测 |
| 显式 `RtSelection` UID 命中 | 支持，且优先于引用跟随 | `explicit_plan_overrides_dose_reference_and_unknown_uid_returns_error` |
| 显式 UID 未命中、对象 UID 缺失或重复 | 拒绝 | `declared_rt_references_and_object_identity_must_be_unambiguous` |
| RTDOSE 声明 `ReferencedRTPlanSequence` 为空/多目标/缺 SOPClassUID 或 SOPInstanceUID/指向不存在计划 | 拒绝 | 同上 |
| RTPLAN 声明 `ReferencedStructureSetSequence` 同上 | 拒绝 | 同上 |
| RTSTRUCT `ReferencedFrameOfReferenceSequence (3006,0010)` item 使用 `FrameOfReferenceUID (0020,0052)`，与已加载影像一致；ROI item 使用 `ReferencedFrameOfReferenceUID (3006,0024)` | 支持标准层级；可初载并复用 CT 切换结构 | `standard_rtstruct_frame_uid_tags_load_and_switch_with_cached_ct` |
| RTSTRUCT 坐标系序列缺失/空/引用不同坐标系、item 的 `(0020,0052)` 缺失/空/与影像不一致 | 拒绝；不从顶层、ROI 或 CT 推断补值 | `ct_and_selected_rtstruct_frame_of_reference_must_match`、`rtstruct_frame_uid_tags_are_not_interchangeable_or_inferred` |
| 已声明 ROI item 的 `(3006,0024)` 缺失/空/与影像不一致，或错用 `(0020,0052)` | 拒绝；两个层级的 UID 标签不能互换 | `rtstruct_frame_uid_tags_are_not_interchangeable_or_inferred` |
| RTSTRUCT 声明的 `RTReferencedSeriesSequence`/两层 `ContourImageSequence` 引用不匹配 CT series/SOP | 拒绝 | `selected_rtstruct_image_references_must_match_loaded_ct` |
| 可选引用序列整组缺失 | 兼容加载（不强制要求） | 同上“匹配”用例 |
| 声明的引用序列存在但为空/结构不完整 | 拒绝 | `empty-series-images`/`empty-contour-images` 用例 |
| 扫描后文件被替换/删除（UID 或引用与缓存清单不一致） | 拒绝，且失败不替换已有快照 | `declared_rt_references_and_object_identity_must_be_unambiguous` |

**2026-10-19 RTSTRUCT 标签修复**：原实现与三处合成夹具均误将坐标系序列 item 的 `(0020,0052)` 写作 ROI 层级的 `(3006,0024)`，导致标准层级输入被误报“FrameOfReference UID 缺失或无效”。修复后分别读取两种标签，并要求已声明的 ROI item 提供其必需引用；不增加缺失值 fallback，不放宽影像/坐标系/切片引用及来源 revision 校验。新增回归独立使用数值标签，修复前可复现同一错误；坐标系不一致用例通过新扫描显式选择核对具体错误，避免仅由来源变更拦截造成假覆盖。标准依据见 [DICOM PS3.3 C.8.8.5](https://dicom.nema.org/medical/dicom/current/output/chtml/part03/sect_C.8.8.5.html)。未读取患者文件，不能据此宣称实际输入或医学结果已验收。

本次实际验证：`cargo test -p rtview-core --test dicom_fixture --locked`（23 通过、0 失败）；`git diff --check` 通过；`cargo build -p rtview-desktop --release --locked` 成功，仅保留既有 `block v0.1.6` future-incompatibility 告警。未运行全 workspace 测试，实际目录导入仍待人工复测。

## 3. 剂量几何与单位

| 输入 | 结论 | 依据 |
|------|------|------|
| 规则轴向剂量网格：≥2 帧、`GridFrameOffsetVector` 从 0 起严格等距递增、单位正交方向、允许轴向平面内旋转 | 支持 | `rtdose_geometry_requires_supported_regular_axial_volume` |
| IPP/PixelSpacing/IOP/Rows/Cols/NumberOfFrames/GridFrameOffsetVector 缺失、畸形、非有限、非正 spacing | 拒绝 | 同上 |
| 倾斜/非轴向方向、offset 数量不符/非零起始/递减/不均匀、单帧 | 拒绝（不回退、不猜测） | 同上 |
| RTDOSE 与 CT/MR `FrameOfReferenceUID` 缺失或不一致 | 拒绝 | 同上 |
| `DoseUnits` 为 GY（大小写不敏感） | 支持 | `rtdose_requires_absolute_gy_units` |
| `DoseUnits` 为 RELATIVE/CGY/缺失/空/未知 | 拒绝 | 同上，不做单位归一化 |
| `DoseType` 非 PHYSICAL/缺失 | 拒绝 | `rtdose_scaling_and_pixel_payload_must_be_valid_and_complete` |
| `DoseGridScaling` 缺失/非有限/≤0/多值 | 拒绝 | 同上（原先回退 1.0 已移除） |
| 像素：BitsAllocated 仅 16/32、PixelRepresentation 仅无符号、SamplesPerPixel=1、BitsStored=HighBit+1=BitsAllocated、MONOCHROME2、解码尺寸与 `frames*rows*cols` 一致 | 支持 | 同上 |
| 像素数量不足/多余/为空、缺失 PixelData、有符号、RGB、BitStored/HighBit 不符、非单帧、NumberOfFrames 非法 | 拒绝（原先补零/忽略多余已移除） | 同上 |
| 32 位传输语法非原生小端（隐式/显式 LE） | 拒绝 | 同上 |
| 32 位像素值超 u16 范围 | 支持按无符号 32 位读取，不被截断 | `unsigned_32bit_dose_and_scaling_are_applied_once_without_modality_lut` |
| 剂量 RescaleSlope/Intercept 存在 | 不应用于剂量值（仅乘 `DoseGridScaling`） | 同上 |

## 4. 导出与统计（仅记录，不改统计口径）

| 项 | 现状 | 说明 |
|----|------|------|
| `statistics` 与 DVH 曲线点 | 权威口径未改 | `rust-core/src/dvh_stats.rs`、`dvh_calculator.rs` |
| `DvhCurve.coverage` | 仅记录采样覆盖计数，不参与曲线点/统计数值 | `dvh_coverage_counts_masked_voxels_and_keeps_sampled_within_mask` |
| 九列 CSV | 列结构不变 | `export.rs` |
| ROI 名称首字符为 `=`/`+`/`-`/`@`/TAB/CR/LF | 前置单引号并整字段 RFC 4180 引用；其余名称原样 | `formula_leading_names_are_neutralized_but_keep_nine_columns_and_escaping` |
| sidecar CSV 的“原始名称”字段 | 由 `rust-ui` 导出侧维护；`rust-core` 只提供 CSV bytes | 不在本任务范围，未改 UI |
| 导出覆盖率/列声明 | `coverage_semantics`/覆盖列的 UI 文案需在 UI 侧核对；本任务不编辑 `rust-ui/**` | — |

## 5. 尚需独立医学/外部验收（未闭合）

以下不是“代码可拒绝”的边界，而是需要医学物理、剂量学或独立参考实现确认的项：

1. **剂量数值语义**：`DoseGridScaling` 乘法与无符号原始像素的解读需对照 DICOM-RT 与治疗计划系统输出做独立体积/剂量点比对；当前仅合成 fixture 验证数学一致性。
2. **DVH/统计准确性**：`statistics` 与曲线点未做独立参考比对；`coverage` 仅为工程自洽性提示。
3. **空间坐标一致性**：仅比对 `FrameOfReferenceUID` 与 UID 级引用，未做轮廓点/剂量网格的几何配准或像素中心体素归属验证。
4. **几何支持范围外部确认**：规则轴向网格之外的倾斜/非均匀/单帧剂量尚无映射设计，需独立设计评审后再扩展。
5. **真实数据兼容性**：RT-001.6 的三组匿名数据仅为工程兼容性检查，不构成临床验收；未覆盖的生产传输语法/多帧 CT/增强 CT 等需另行评估。
6. **取消/并发语义**：`check_cancel` 在新增循环中保留，但未做并发压力或长耗时剂量网格的性能/内存验收。
