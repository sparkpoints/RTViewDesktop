# RTView-Hybrid

RTView-Hybrid 是用于 DICOM-RT 数据查看与分析的桌面研究工具。主程序采用 **Rust + GPUI**：桌面由 Rust 直接调用共享计算核心，不启动 gRPC 服务，也不依赖 .NET 运行时。旧 C#/Avalonia 客户端及其专用 adapter、协议和启动脚本已移入 [`backup/`](backup/README.md)，不参与主程序构建、测试或打包。

> 本项目未经临床用途验证，不应作为治疗计划审批、剂量交付或临床决策的唯一依据。pre1 不是稳定 1.0 发行；界面、依赖 API、打包兼容性及医学算法仍需验证。

## 快速开始

在仓库根目录执行：

```bash
# 默认：纯 Rust GPUI 桌面
cargo run -p rtview-desktop --release --locked
# 等价入口，可透传桌面 CLI 参数
./run-gui.sh

# 无患者数据演示；不能用于医学结果验证
./run-gui.sh --demo
# 载入 DICOM 文件夹；包含空格的路径请加引号
./run-gui.sh --folder "/path/to/dicom"
```

默认入口不监听服务端口，无需独立后台服务。源码构建环境、测试及 macOS 打包见 [build.md](build.md)；启动、界面操作与排错见 [RUN.md](RUN.md)。

## 当前界面与菜单

顶部提供概览、结构、剂量+DVH、3D、数据五个工作区；左侧栏独立分为患者信息 / 显示集 / 等剂量三子页，默认显示集。显示集按 STRUCT→PLAN→DOSE 引用组织，已加载 ROI 使用二维/三维/DVH 三态框和父节点批量控制；缺失或歧义引用不等于已验证关联。

macOS 使用 `gpui-pre 0.3.9` 的 `App::set_menus` 安装屏幕顶部原生菜单，无窗口内 `AppMenuBar`（`set_app_menus` 不是原生菜单接口）。首个 RTView 系统应用菜单含退出；File 提供导入 DICOM（Cmd+O）、Close Patient（Cmd+Shift+W）、Quit（Cmd+Q），View 提供 2D/3D/DVH（Cmd+1/2/3）及 Reset（Cmd+0），Tools 提供 Fit All/Fit Selected/取消任务，Language 提供中文/English。菜单按当前视图、语言及数据/任务状态勾选或禁用；详细边界见 [RUN.md](RUN.md#原生菜单与关闭患者)。

Close Patient 无确认，会清空研究及派生显示并取消普通计算；保留语言/布局/显示参数，以及已接纳导出的独立冻结快照事务和忙碌位。统计窗保留并观察空研究，移除图像 atlas 项不代表物理 GPU 显存释放。语言切换只重绘并保存偏好，失败提示但继续当前语言，不重载研究或重算医学结果。

界面不再显示 demo 按钮或空研究演示引导；合成演示仍通过 `./run-gui.sh --demo` 启动，自动冒烟入口 `--smoke-dir` 及内部演示/测试基础设施保留。D/E 工程完成，本轮 `cargo test -p rtview-desktop --locked` 为库 131 passed / 0 failed / 1 ignored、CLI 5 passed；未新增 release/Smoke、真实 macOS 菜单点击、中英截图、患者或性能验收，不把工程完成当作外部验收通过。

## 功能边界

GPUI pre1 的查看与分析范围为：

- CT 轴位、冠状位、矢状位三视图，切片与窗宽/窗位交互。
- RTSTRUCT ROI 显隐与二维轮廓、等剂量线查看。
- DVH 曲线、统计及结果导出；对象选择与计算使用共享 Rust 核心。
- ROI 三维**轮廓线框**及相机交互，而不是实体表面重建或体渲染。

具体操作及验证状态以 [RUN.md](RUN.md) 为准。不得把剂量网格的最大值解释为处方剂量；等剂量线数值与单位需结合实际 RTDOSE 数据核对。本文不承诺未测量的加载时间、帧率、内存占用或跨平台性能。

## 工作区架构

| 目录 | Cargo 包 / 用途 |
| --- | --- |
| `rust-core/` | `rtview-core`，纯 library；DICOM 解析、会话、切片、DVH、轮廓线框与导出 |
| `rust-ui/` | `rtview-desktop`，默认 GPUI 桌面；进程内调用核心 |
| `backup/` | 旧 C#/Avalonia 客户端、专用 gRPC adapter/协议、历史启动脚本及对照资料，不属于主 workspace |
| `assets/` | 新桌面产品图标；复制自仓库既有图标 |
| `scripts/` | macOS 打包与可选图标开发工具 |

根 `Cargo.lock` 是工作区可重复构建的锁文件，应纳入版本控制；根 `target/` 不纳入跟踪。默认构建和运行使用 `--locked`，不会自行更新依赖锁定。

## GPUI 依赖与资源

桌面固定使用 **`gpui-kit = "=0.7.3"`，upstream 默认后端**，没有切换到 GPUI Fast。Kit 底层使用 pre 系列 GPUI 包；Kit 版本固定不等于应用已经具备 1.0 稳定性。升级 Kit 或修改锁文件后，需要重新测试核心、UI、资源加载和原生链接。

Kit 默认图标为原生嵌入资源，应用入口需要注册 `gpui_kit::assets::Assets`；macOS Metal 着色器由上游嵌入。应用产品图标位于 `assets/icon.png` / `assets/icon.ico`，macOS bundle 图标由打包脚本转换为 `.icns`。不复制旧 Avalonia 的 SkiaSharp/HarfBuzz/.NET 库。

## 医学算法与兼容性限制

- 迁移复用既有算法，不代表重新验证全部 DICOM 方位、非均匀切片、复杂轮廓拓扑、孔洞、重叠 ROI 或所有压缩像素格式。
- 当前 DVH 使用 CT 体素掩膜及剂量三线性采样；缺少完整八邻域的剂量样本不计入有效 DVH 体积。剂量网格覆盖边界可能影响体积与统计，不应将结果直接当作完整 ROI 的临床结论。
- 三维输出闭合每条已有轮廓以形成线框，不是三角网格、器官体积重建或体渲染；质量参数不能解释为表面重建精度。
- 多套 RT 对象的选择、坐标配准、单位、剂量覆盖与无剂量情形应结合实际数据核对。演示数据只用于交互冒烟检查。
- 当前优先验证 macOS。打包脚本默认构建目标为 macOS 12.0，并核对二进制记录的最低系统要求；这不等于已在 macOS 12 实机验证。Windows/Linux 尚不能仅凭 GPUI 跨平台能力宣称支持。

## 旧版归档

旧客户端、解决方案、gRPC adapter、协议和两个旧启动脚本统一保存在 [`backup/`](backup/README.md)。归档脚本保留历史 workspace 命令，不是当前可直接运行的入口；主项目无需安装 .NET、生成协议或启动 adapter。旧版取证资料也保留在该目录，历史验收记录不代表归档系统已重新验证。

## 许可证

项目代码使用 [MIT License](LICENSE)。GPUI Kit 及其第三方依赖各自遵循其许可证，分发时应核对适用的第三方许可要求。
