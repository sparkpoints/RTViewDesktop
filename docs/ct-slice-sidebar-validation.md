# CT 连续切层与 ROI／Dose 侧栏

日期：2026-10-20。范围：GPUI 切片呈现、请求调度与侧栏；不修改 DVH、统计口径、DICOM 坐标或旧 UI／gRPC 迁移边界。

## 行为变化

- 切层在途、失败或取消时，同一研究／轴继续显示可用整帧；CT、ROI 和剂量轮廓使用同一展示层。画面分别标注实际层与目标层，不把旧帧当作新层取点，等待期间隐藏不匹配的十字线。
- 有效 Pending 同键请求不重新启动或取消原 ticket；不同层沿用每 lane latest-wins 和世代校验。新候选上传失败时保留最后成功绘制的整帧；延迟失败回调校验绘制 revision 和帧身份。
- 关闭患者、研究／RT 失效时清除展示回退与色洗引用；隐藏视图释放额外展示引用，继续使用现有 atlas 延后回收。
- 独立 ROI 页保留显示集引用树；固定 2D／3D／DVH 三列表头、三态批量控制，行内依次排列三列开关、名称和右侧颜色圆点。名称可悬停查看，列表独立滚动；保留搜索、分组、选择、颜色、Solo 和定位。新来源 ROI 默认仍全部隐藏。
- Dose 页使用 Relative (%)／Absolute (Gy) 单选、七档复选框／数值／颜色、全部显示和真实色洗透明度滑块。Enter／应用提交数值，侧栏切页保留未提交草稿。无有效剂量时禁用 Gy 和色洗相关交互。

## 剂量与缓存边界

- 相对值基于剂量网格最大值，不是处方剂量。%／Gy 切换只改显示和输入单位；阈值继续使用 `max_dose * (percentage / 100.0)` 的原 f32 语义。允许 0% 和 >100%，不改变旧分段配色。
- core 复用已有剂量采样，保存与像素同序的平面及覆盖 mask；三方向翻转、最近邻和等值线算法不变。窗宽窗位的 gray-only 缓存命中路径仍不进行剂量采样。
- 色洗按达到的最高可见级别着色；网格外透明，不把有效零剂量与未覆盖区域混淆。乱序、重复级别保持稳定规则；低于所有可见阈值或全部隐藏时透明。
- 色洗独立叠加在 CT 上方、轮廓下方；初始透明度为 0，保持原纯线显示。透明度不是 CT／几何／色洗栅格 key，不重新采样、生成 CT、计算轮廓或 DVH。级别显隐仅触发色洗着色和重绘。
- 剂量平面计入现有切片／几何缓存预算；色洗使用独立 32 MiB 字节缓存。key 包含内容 revision、方向、层号、级别和显隐。使用现有 3 个 worker 的独立 lane 7–9；不替代切片 lane 1–3，不改变 durable export lane 6。
- 显隐快速往返时取消与当前已缓存色洗不匹配的在途结果；实际绘制再次核对展示帧身份，避免异层叠加。

## 实际验证

仅使用合成数据，未访问患者目录。开发中暴露并修复了 GPUI 测试宏递归、观测容器缺少 ElementId，以及新增任务类型的测试穷尽匹配问题；下列为修复后的结果。

| 范围 | 实际结果 |
|---|---|
| `cargo test -p rtview-core --lib --locked slice::tests` | 3 passed：三方向平面／灰度／轮廓一致、覆盖和 gray-only 边界、共享配色 |
| `cargo test -p rtview-core --test regression --locked` | 12 passed |
| 桌面 `isodose::tests` 与 `pending_tracks` | 10 passed |
| 桌面 `wash::tests` | 6 passed |
| 桌面 `sidebar_tests` | 4 passed：ROI 默认显隐及滚动、Dose 单位／草稿、无剂量、双语目录 |
| `slice_updates`、`requested_slice`、`trace_paint`、`retired_slice`、`patient_focus`、`isodose_edit` | 8 passed：在途去重、快速切层、实际旧帧、上传失败回退、关闭后旧回调、资源回收及追踪 |
| 侧栏／语言／ROI／关闭患者／独立导出相关定向回归 | 9 passed；包含与前述重复的色洗用例，不作为独立新增数量 |
| 最终三列对齐及独立滚动补充断言 | 1 passed |
| 色洗显隐往返、实际 atlas 绘制入口与双语目录最终补充断言 | 3 passed |
| `cargo check --workspace --locked` | 通过，确认共享切片结果接口与旧 adapter 编译兼容 |
| `cargo build -p rtview-desktop --release --locked` | 成功，42.98s；产物 `target/release/rtview-desktop` |
| `git diff --check` | 通过 |

保留既有 `block v0.1.6` future-incompatibility 告警。未运行全 workspace 测试、未做患者／临床验收、实机 GPU present 或切层耗时量化；GPUI 测试通过不等同于真实窗口像素观感验证。

## Release 人工复测

退出旧进程后，在仓库目录启动：

```sh
./target/release/rtview-desktop
```

1. 导入自己的目录，首帧显示后快速连续滚动三方向；检查等待中不闪白，实际层／目标层清楚，停止后为最后目标层。检查轮廓与实际 CT 同层，等待时不能错误取点。
2. 切 ROI 页，检查三列单项／批量状态、长名称、颜色、搜索和独立滚动；显示集引用树仍可使用。
3. 切 Dose 页，检查 %／Gy 切换不改变实际阈值，编辑 Enter／应用生效，单项／全部显隐同步。提高初始为 0 的透明度后应出现色洗，拖动只改变叠加强度；检查三方向空间对齐和网格外透明。
4. 连续切层后关闭患者，确认影像立即清空；重新导入时不得出现上一个研究的旧影像。

以上人工项仍待用户复测，不将合成测试或主观流畅度表述为医学准确性或性能基线。
