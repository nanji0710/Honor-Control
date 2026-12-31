# AGENTS.md

给在本仓库工作的 AI 编码代理看。产品说明见 [`README.md`](README.md)。只收两类内容：一直成立的约束，和照常识写会写错的坑（「做什么 —— 为什么」，原因只留一句）。一次性 bug 经过写在提交说明/`RELEASE_NOTES.md`，实现细节写在 `docs/`/注释。

## 速查

| 项 | 值 |
| --- | --- |
| 技术栈 | Rust 2024 edition 工作区 + 原生 Win32/GDI+ 面板；无 Tauri/WebView2、无 npm、无前端打包器 |
| 硬件接口 | 荣耀 BIOS WMI（`root\WMI` `OemWMIfun` / `OemWMIfunEx`）、ACPI/EC 命令、HID、NVML、DDC/CI、Core Audio 与本地 RPC |
| 工具链 | Rust 1.101（Windows GNU + WinLibs MinGW 在 `PATH`；MSVC + Build Tools 亦可）；`windows` crate 0.61（GDI+/DWM/HiDpi/Shell/WindowsAndMessaging） |
| 构建 | `cargo build --release -p honor-app`（0 编译警告 0 错误）；`.\build.ps1` → `dist\HonorMagicBookHelper.exe`（GNU/MSVC 均为单 exe，无 WebView2Loader） |
| 检查 | PowerShell 7（`pwsh`）；`.\verify.ps1` 跑 `cargo test --workspace --locked` 及版本、原生面板资产、特权任务/CLI/单实例契约检查；CI [`.github/workflows/build.yml`](.github/workflows/build.yml) 使用 Rust on `windows-latest` |
| 结构 | `crates/honor-{core,platform,devices,audio,net,app}`；界面在 `crates/honor-app/src/native/`；无参启动托盘；`--set-*`、`--apply-*`、`--*-helper`、`--probe-hnsdk`、`--probe-bios`、`--probe-touchpad`、`--probe-capabilities`、`--read-gpu-sensors` 在初始化窗口/GDI+ 前由 `headless::dispatch` 处理 |
| 运行环境 | Windows 10/11 x64；无 WebView2 Runtime、无安装程序、无常驻服务、无遥测 |
| 忽略目录 | `.verify/`、`.screenshots/`、`verification/`、`target/`、`dist/` 为本地验证或构建产物，`.gitignore` 已排除，不必读 |
| 定位/上游 | 上游 [Wintego/Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper)（保留版权，从 `v1.0.0` 重新计数） |

### 工作区地图

| 路径 | 职责 |
| --- | --- |
| `crates/honor-core` | 无 Windows 依赖的纯逻辑：协议编解码、设置键与跨版本 codec、传感器快照、概览磁贴、性能/电池/风扇/调优规则、更新版本策略、三语错误文案 |
| `crates/honor-platform` | Win32/COM/WMI 与注册表封装：`WmiSession`、计划任务与命令槽/UAC、HNSDK/NVML/MNDevice、CPU helper 暂存、传感器、`wmi_events`（`OemWMIEvent`）、启动项 |
| `crates/honor-devices` | 显示刷新率/DDC/CI/Gamma/WMI 亮度/ICC、`color`（IGCL 3D/1D LUT、AMD ADL 白点、色彩模式）、`eyecare`（护眼色温、定时、类自然光节律）、HID 触控板厂商通道（9 字节 ForcePad 与 33 字节 2026 款）、触控板监听与角落动作、触摸屏控制器、Win 键钩子、保持亮屏、壁纸 |
| `crates/honor-audio` | Core Audio、DTS/Senary/Forte/Nahimic/Realtek/Histen/Awinic 后端、麦克风场景、通话降噪 |
| `crates/honor-net` | GitHub 自更新、系统代理路由、荣耀驱动目录与支持站、下载/安全解压/pnputil 结果 |
| `crates/honor-app` | 后端、事件/后台服务（`events`/`background`）、原生 Win32 托盘与 GDI+ 面板（`native/`、`notifications`）、`updater`、`drivers`、`services`、自检、CLI/`headless`、单实例、日志、`uninstall` |
| `crates/honor-app/src/native/` | `mod.rs`（窗口/消息循环/命令调度）、`gfx.rs`（GDI+ 绘制）、`theme.rs`、`widgets.rs`、`pages/*.rs`（8 页）、`i18n.rs`（`[zh,en,ru]` 表） |

## 红线（未获用户明确同意不做）

1. 删除/改写 [LICENSE](LICENSE) 中的 `Wintego` 版权声明，或在未核实前宣称其他协议。
2. 搬入第三方项目、厂商 DLL 或未明确授权的代码/资源。
3. `git push`、打 tag、触发 CI/Release；改写已推送提交。
4. 绕开 `honor_platform::privileged` / 特权命令槽位写需要管理员权限的硬件接口（例外见不变量 1）。
5. 新增常驻服务、遥测，或 README 未写明的网络请求。
6. 无用户主动点击/显式传参时触发 `pnputil`、计划任务注册、安装/卸载、驱动导入导出。
7. 引入仓库没有的测试框架、前端依赖（npm、打包器、CDN、外部图片/字体）或把厂商 DLL 打进仓库/发布包。
8. 不清楚含义时改动硬件写入路径（命令码、EC 地址、WMI 方法名、ACPI GUID、IOCTL）。

## 架构不变量（违反前先停下问）

1. **交互式硬件提权统一走特权命令槽位**。UI/托盘经 `backend::run_task` 调用 `honor_platform::privileged::run_privileged_command_short/long`；优先交给计划任务 `Honor MagicBook Helper Privileged Hardware`，仅任务不可用或确认未启动时才回退 UAC。任务已启动但结果未知时禁止重复写入，必须显示未确认。`hardware::apply_core` 是任务与 CLI 的共享写入实现。用户态直写例外：DDC/CI、Gamma、内部亮度 WMI、触控板 HID `TouchpadVendorLink`、Win 键钩子、Keep-awake、NVML、壁纸，以及按设计运行在用户态的音频后端（仅访问被拒时提权）。GPU 模式只经暂存的 `HnPerfPowerNexus.exe` 调用 `\\.\MNDevice`；CPU 功耗限制只经暂存 `OS2SOCService.dll` 的 helper 写入。
2. **单一命令槽位 `PendingHardwareCommand`**：`requestId<US>argument<US>value`，连同 `PendingHardwareCommandStamp`；120 s 过期，托盘启动调用 `privileged::clear_pending_command()` 清过期占用（否则崩溃后永久报忙）。结果写 `HardwareCommandResult`（`requestId<US>exitCode[<US>message]`）。
3. **exe 完整路径即任务身份**：`inspect_task` / `are_tasks_available` 比对完整路径、参数 `--run-pending-hardware-command`、任务版本与 principal；挪路径或改名后下次写入会重弹 UAC。
4. **注册表是跨版本契约**：`HKCU\Software\HonorMagicBookHelper` 的值名、类型和语义保持与旧 C# 安装兼容——布尔为 DWORD `0/1`，枚举存名称（如 `"Docked"`、`"Home"`），`SensorSnapshot` 保持管道分隔字符串。任务名/参数、CLI 参数、日志/报告/驱动暂存路径同样不可随意改名；新增字段走 `honor-core::settings` 的 codec，不静默删旧备份记录。
5. **状态唯一来源 `backend::state_json()`**：由 `honor-core` 快照/设置与 `capabilities_json()` 组装；UI 只经 `bootstrap` / `get_state` / `get_page` 读取 JSON，不在页面里解析注册表或重复归一化。
6. **传感器只由托盘/后台读**：后台线程每秒发 `sensors-changed`（CPU/内存/网络等用户态读数），仅在特权任务就绪且距上次满 30 s 时执行 `--read-sensors`；UI 只订阅事件并刷新展示，页面不得自己起特权读。CPU/内存/磁盘/网络走用户态 API。
7. **不支持的功能不显示**：能力由 `capabilities_json()` 运行时决定（不再有“始终显示”的硬编码例外），原生页面用 `caps(state, key)` 隐藏卡片或开关，不置灰、不点击后报错。`hotkeys`/`hardwareHotkeys` 跟随 `events::wmi_events_available()`；`performanceModes`/`performanceModeList` 跟随 HNSDK 模式能力位、BIOS `0x0E04` 只读探测与 `0x0F04` 写入证据（固件明确拒绝读写时隐藏）；`chargeLimit`/`oneTimeCharge`/`backlight`/`backlightTimeout`/`fnLock`/`lidOpenPowerOn` 跟随只读 WMI 探测（`0x1103`/`0x1306`/`0x1206`/`0x0604`/`0x1E06`）与电池存在性；`refreshRate`/`refreshRateAuto` 跟随内部屏模式枚举；`externalBrightness` 跟随外接 DDC/CI 探测；`colorModes`/`screenModes` 跟随 IGCL 色彩管线与面板配置；`naturalLight`/`eyeCare`/`eyeCareSchedule` 跟随设备能力；`fanLevel`/`fanLevelMax`、`gpuOverclock`、`cpuLimits` 跟随 HNSDK 实时查询与 HunterCamp XML；触控板手势分别由 `gestureBrightness`/`gestureVolume`/`gestureControlCenter`/`gestureWindowCorners` 控制。只读探测无法判定（权限/超时）时按旧行为保留，明确拒绝或无接口/无电池时隐藏。托盘菜单用 `TrayState` 中对应能力字段同步隐藏。新功能必须有对应 key。
8. **「已应用」只来自真实结果**：只有 `ExecResult::Applied` / `CommandOutcome::Applied` 能显示已应用；`failed`、`busy`、`unconfirmed`、`declined` 各自显示对应状态。任务已启动但未确认时不得重发写入。
9. **硬件常量与编码单一来源**：性能模式三态（`0x0E04` 读 / `0x0F04` 写字节 2 = 0 智能 / 1 高能 / 3 狂战）只在 `honor-core::performance::PerformanceMode`；WMI 命令拼装只在 `honor-platform::sensors`。旧版两个布尔键 `PerformanceModeActive` / `HunterModeActive` 由性能模式投影，`PreferredPerformanceModeActive` 保留旧兼容。Fn+P 由固件/Windows 处理，不提供软件重映射，勿在文档或 UI 暗示可重映射。
10. **不按机型写死、不打包厂商 DLL**：HNSDK 动态加载已安装的 `HNSDK.dll` 并 `HNSDK_Init(1)`，所有能力用 SDK 查询；GPU 超频参数是 kHz（MHz × 1000）；CPU 限制/风扇档位/功耗调节按 SDK 与 `HunterCampCustomMode.xml`/`HunterCampSmartFan.xml` 探测。`HunterCampCustomMode.xml` 的 `CPUBase`/`GPUBase` 按运行时 GPU 名称匹配名称（`/` 分隔的代号）且跳过 `IsEnable="false"` 块，多块无法唯一匹配时失败关闭，不按 `Is5070TiGpu` 布尔值硬选两块；`GPUAdvanced` 的 `IsEnable`/`Overclocking` 决定 GPU 超频能力。HNSDK/XML/OS2SOC 路径从 `ProgramW6432`/`ProgramFiles`/`ProgramFiles(x86)` 全部根目录和已解析 SDK 目录推导。只允许在运行时把自身副本与系统已安装 DLL 暂存到本地数据目录。
11. **单实例与无窗口 helper**：互斥量 `HonorMagicBookHelper.SingleInstance`、激活事件 `HonorMagicBookHelper.ActivatePanel` 是跨版本名字；第二个托盘实例只发事件后退出。`--set-*`、`--apply-*`、`--run-pending-hardware-command`、`--gpu-mode-helper`、`--cpu-power-limits-helper`、`--probe-hnsdk`、`--probe-bios`、`--probe-touchpad`、`--probe-capabilities`、`--read-gpu-sensors`、`--restart-after` 等必须在 `headless::dispatch` 处理，不能先初始化窗口/GDI+。
12. **自更新唯一入口 `honor-app::updater`**：下载、SHA-256 校验、备份 `.old`、替换、UAC 提升回退与重启都在 `honor-net::update` + `updater`；设置页经 `settings.install_update` 调用，驱动页绝不更新程序。替换前先恢复遗留备份。
13. **日志、发布与启动边界**：日志固定 `%LocalAppData%\HonorMagicBookHelper\HonorMagicBookHelper.log`，超过 1 MB 轮转到 `.log.1`；启动/headless/backend 路径不得对不可信输入 `unwrap()`。release 保持 `opt-level = "s"`、`lto = true`、`codegen-units = 1`、`strip = true` 与 Windows GUI 子系统（`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`），不要引入控制台窗口。图标/版本资源由 `build.rs` 用 `windres`/`rc.exe` 嵌入，`ProductName`/`FileDescription` 为 `Honor Control`，exe/任务/注册表/数据路径保持 `HonorMagicBookHelper` 旧名。
14. **内存预算**：托盘空闲（后台）与面板打开（前台）时主进程私有工作集都必须稳定低于 15 MB。所有能力探测走短时辅助进程，不在主进程加载 `HNSDK.dll`/`nvml.dll` 或在主进程创建 WMI 探测会话：`--probe-hnsdk` 与 `--probe-bios` 的只读结果统一缓存到 `%LocalAppData%\HonorMagicBookHelper\capability-snapshot.json`（按机型/BIOS/DeviceTypeEx/CVersion 指纹失效；HNSDK 60 s、BIOS 24 h，未决/瞬态失败 30 s 后重试；记录 `0x0F04` 写入证据 Confirmed/Rejected；性能模式切换成功后调用 `backend::invalidate_hnsdk_probe()` 仅清 HNSDK 部分并重新探测）；`--probe-touchpad` 用于 HID 发现诊断；`--probe-capabilities` 输出当前能力 JSON；NVML GPU 读数走 `--read-gpu-sensors` 辅助进程（`backend::gpu_sensors_cached`，5 s TTL）。面板关闭时不计算完整 `state_json()`，只在面板打开或托盘菜单需要时刷新；关闭面板销毁窗口并释放 GDI+/后台缓冲。面板关闭/销毁后与后台刷新时调用 `SetProcessWorkingSetSize` 回收常驻工作集；面板打开期间不要在每帧绘制后回收（会导致下一页全部缺页而卡顿），改用有界文字测量/路径缓存、按当前页跳过仅传感器变化的重绘，保证前台/后台 Task Manager 内存均稳定低于 15 MB（实测前台约 6–8 MB、后台约 1.5 MB）。

## 工作流程

### 1. 动手前先读

`docs/control-panel-design.md` 是本地 `.gitignore` 排除的面板记录，存在时先读顶部索引与末尾，按标题定位，勿整文件读入；已归档方案只供溯源，不执行旧步骤。

| 改动范围 | 先读 |
| --- | --- |
| 任意 UI 页面 | `crates/honor-app/src/native/pages/mod.rs`（命令常量与布局）、`native/widgets.rs`、`native/i18n.rs`、`native/theme.rs`、`docs/control-panel-design.md`（存在时） |
| 性能模式/电源/功耗 BIOS 命令 | 本文件「硬件写入与特权命令」、`honor-core/src/performance.rs`、`honor-core/src/tuning.rs` |
| 协议相关文字 | README [开源协议](README.md#开源协议与致谢) |

改完 UI 后同步 `native/i18n.rs` 三语表，并在 `docs/control-panel-design.md` 末尾追加新节（若该本地记录存在）。另读下方对应[按区域规则](#按区域规则)。

### 2. 构建与验证

- 一律用 `pwsh`，不用 Windows PowerShell 5.1（编码、`ConvertFrom-Json` 等行为不同）。例外：`updater` 故意调用系统自带的 `powershell.exe` 做提权替换，勿改。从 PS 5.1 调 `pwsh -Command` 会提前展开 `$变量` 与剥离内层双引号，带变量一律用 `-File` 或单引号。
- 构建用 `cargo build --release -p honor-app` 或 `.\build.ps1`。Windows GNU 工具链要求 WinLibs MinGW 在 `PATH`（`build.ps1` 会加入 `~/.cargo/bin`、`~/.winlibs/mingw64/bin`；MSVC 工具链配 Visual Studio Build Tools 亦可）。仓库不使用 .NET 或 npm。
- `.\verify.ps1` 必须全过（`cargo test --workspace --locked` + 静态契约检查）。不依赖 Windows/WMI 的纯逻辑写进 `honor-core` 或设备的纯函数模块并加单元测试；临时探针放仓库外，跑完即删。
- 多数硬件命令依赖管理员权限与荣耀真机；改硬件代码须在回复里说明他机或无响应时的降级行为。原生面板的离屏截图只能验证布局与交互，不能代替真机验证；未真机验证的须在回复与设计文档注明。
- **异步/并发/生命周期改动**提交前做调用链对抗自审：UI 线程只做布局/绘制，阻塞命令在后台线程执行并经 `UiBridge` 投递 `UiEvent`；不要在持 `Mutex<Inner>` 时调用会发消息的 Win32 API（`CreateWindowExW`/`SetWindowPos`/`TrackPopupMenuEx`/`DestroyWindow`）以免重入死锁；共享 `Mutex`/`OnceLock` 是否跨阻塞调用持锁、任务超时后的 `Unconfirmed` 是否被外层吞掉、提前 `return` 漏收尾、`Drop` 与后台线程/监听器先后、关闭窗口销毁面板但进程与托盘继续存活。
- **持久化状态与守卫改动**：按「全新安装 / 上个已发布版本旧状态（含旧 C# 注册表）/ 混合或外部改写」列矩阵，在 `honor-core` 单测或 `verify.ps1` 中测多步闭环（旧写入 → 升级 → 恢复 → 再禁用 → 再恢复），不能只测单步纯函数。判定不确定时勿顺手删原始备份记录，显式恢复须留兜底出口，不能静默死锁。

### 3. 替换本机正在运行的版本

产出新版本后执行，保持 exe 路径不变。本机验证默认部署到 `%USERPROFILE%\Downloads\HonorMagicBookHelper.exe`：

1. 对照 `(Get-Process HonorMagicBookHelper).Path` 与计划任务 `Honor MagicBook Helper Privileged Hardware` 的 `Actions.Execute`；确认无硬件命令、提权实例或任务在跑。
2. 退出运行实例（目标在 `dist\` 下必须在构建前退出，否则被锁），运行 `.\build.ps1`。
3. 把 `dist\HonorMagicBookHelper.exe` 复制到目标路径（默认 `%USERPROFILE%\Downloads\HonorMagicBookHelper.exe`）。不可写目录需管理员权限，勿关 UAC。从目标路径启动并用 `Get-Process` 确认，同时检查托盘空闲与面板打开时私有工作集均不超过 15 MB。
4. 核对 `dist\` 与目标文件的 `VersionInfo.FileVersion` 均等于 `Cargo.toml` 的 `[workspace.package].version`，`FileDescription`/`ProductName` 为 `Honor Control`。若本机无实例则仅构建；用户自挪路径则重跑 `--install-privileged-tasks`。

### 4. 提交（不用问）

满足 `cargo build --release -p honor-app` 0/0、`.\verify.ps1` 全过、文档同步与对抗自审完成、临时文件已清理后直接提交当前分支。标题用一句英文祈使句，正文用要点写**为什么**及放弃的方案；一次只做一件事，只改约定/文档的单独提交。

### 5. 推送与发布（必须先问）

- 版本号按「大更新.新功能.提交数」（已发布 tag 不删改）：第 1 位大架构/不兼容变更，第 2 位新功能/新硬件后端（升第 1/2 位时第 3 位归零）；仅修复/小调整发版时第 3 位 = `git rev-list --count --first-parent vX.Y.0..HEAD`（**合并提交算 1 次，改版本号提交本身不算**，在改版本号之前计算；日常提交不改版本号）。改版本号时同步 `Cargo.toml` workspace version（`build.rs` 自动读取）。
- `git push`、打 tag、触发 CI/Release 必先获同意；已推送提交不 `--amend`/rebase/force push。
- CI 只发布 `RELEASE_NOTES.md` 第一节 `## ` 并校验其标题含 workspace 版本：顶部一节未发布（`git tag -l v<Version>` 为空）时直接并入或改标题，勿另起新节；同节内自引自修的问题直接改原条。

## 按区域规则

### 硬件写入与特权命令

- 结果等待不能短于最长耗时：普通写入 30 s，荣耀服务启停/电池报告/诊断策略等 120 s，任务 `ExecutionTimeLimit` 为 `PT5M`。任务启动后 15 s 内未取走不再回退 UAC：原子撤槽成功报未取走已取消，槽位已空返回 `Unconfirmed`（「可能仍在应用」，防写两次寄存器）；仅任务启动之前失败/未启动时回退 UAC。
- 等结果用 `RegNotifyChangeKeyValue`，先注册通知再查结果，勿 sleep 轮询。托盘命令槽锁（`Local\HonorMagicBookHelper.CommandSlot`）只开托盘已创建的对象，特权任务不得重建高完整性互斥量。
- 写入成功后用 `store::patch_snapshot` 回填刚写入的阈值/背光/性能模式等字段，保留快照其余值（防 EC 滞后回旧值）；不要改成无条件重读覆盖。
- 固件事件 ≠ 固件动作：触控板 `0E` 只上报手势/按压，窗口动作须自实现（`honor-app/src/gestures.rs`）；启动时必须把保存的手势开关重新写回固件（重连/唤醒会重置），不认识的 `0E` 字节至少记一行日志。固件 `OemWMIEvent` 由 `honor-platform::wmi_events` + `honor-app::events` 处理（功能键、摄像头/麦克风静音、热键重映射）；不要用键盘钩子伪造 Fn 组合或假称接管。
- 性能模式三态：`PerformanceMode` 是唯一编码/解析处；旧布尔键投影见不变量 9。Fn+P 不提供软件重映射。
- 显卡模式走 `\\.\MNDevice`（IOCTL `0x80002000`，输入 `{version=1, packed}`，输出 4 字节）：查询 `0x2B06`，设置 `0x3A06 | mode<<16`（0 集显 / 1 独显直连 / 2 混合，重启生效）。驱动只接受镜像路径以 `\HONOR\PCManager\HnPerfPowerNexus.exe` 结尾的进程，所以 `honor_platform::gpu` 在本地数据目录硬链接（跨卷时复制）自身并以 `--gpu-mode-helper` 运行，不得在主进程直接打开 MNDevice；待重启目标存 `GpuModePending`。
- 风扇噪音模式：`0x0C07` 字节 2 写 mode-1（1 安静 / 2 常规 / 3 嘈杂）；固件无已验证的回读命令，选择存 `FanNoiseMode`。新版游戏本固件会以 code 1 拒绝该命令，因此 HNSDK 报告风扇档位支持或识别为 Hunter/自定义平台时隐藏噪音卡片（`fanNoise = !fanLevel && !hunterPlatform`），不要继续显示必然失败的选项；其余机型失败时如实上报。
- 荣耀 HNSDK：动态加载已安装的 HunterCamp `HNSDK.dll` 并调用 `HNSDK_Init(1)`，能力全部用 SDK 查询（不得按机型/型号写死）；普通权限写入失败时统一走特权任务（`--apply-fan-level` / `--apply-gpu-overclock` / `--apply-performance-tuning` / `--apply-cpu-power-limits`），不得把厂商 DLL 打包进仓库。探测结果统一落在能力快照；`--probe-hnsdk` 输出包含 `fanLevelMax`、`fanLevelCount`、`systemFan`、`highPerformanceMode`、`hunterMode`、`modeFlagsAvailable`、`basicTuning`、`cpuLimits`、`gpuOverclock`、`supportMode`、`gpuName`（NVML 名称，仅 helper 内加载）和 `resolvedPath`；性能模式可用列表由 `highPerformanceMode`/`hunterMode` 与 `performanceModeRaw` 组合，旧 SDK 缺少模式导出时回退为智能+高能（读回为狂战时加狂战）。
- 风扇档位：当 HNSDK 暴露 `HNSDK_AdjustSmartFan` 且原始 `HNSDK_IsFanLevelEnable` 为真、平台为 Hunter/高能时显示档位卡片；`HNSDK_GetHunterSurpportFanLevel >= 2` 时直接取 count-1 作最大值，否则使用 `%LocalAppData%\HonorMagicBookHelper\hnsdk-fan-level-max.txt` 记住的历史最大值（首次未知回退 4），界面按 `capabilities.fanLevelMax` 动态生成；选择存 `FanLevel`。部分机型只在狂战（HUNTER）模式下才报告档位数量并接受 `AdjustSmartFan` 写入：非 HUNTER 模式写入返回明确提示（「Fan levels are only available in HUNTER mode」），性能模式切换成功后仍须失效 HNSDK 探测缓存重新探测。`--probe-hnsdk` 必须输出原始 `fanLevelEnable`，缓存版本当前为 3。
- GPU 超频：`HNSDK_SetGpuOverClockG/M` 的参数是 kHz（MHz × 1000），必须先 Init 且经特权任务写入；核心 0–200 / 显存 0–400 MHz；必须同时满足 HNSDK 导出存在且 `HunterCampCustomMode.xml` 的 `GPUAdvanced` 中 `IsEnable`/`Overclocking` 均为真（缺 XML 或禁用时隐藏并拒绝写入），默认值读 XML 的 `EVGAPrecision`/`VideoMemoryOverclocking`（无回退常量，缺失时隐藏），偏移存 `GpuOverclockCoreOffset`/`GpuOverclockMemoryOffset` 并在启动时（仅在 XML 启用时）静默重应用。
- CPU 功耗限制：全量 `HNSDK_SetBasicOptimizeItems` 仅用于自定义模式机型（`HNSDK_GetSupportMode()` bit11 且 bit4；仅 `IsHighPerformanceModAble`/`IsHunterModAble` 为真不代表可用）；本机 BIOS 对 `0x1703` 返回 238，故细粒度 CPU 设置走 `HNSDK_SetCPUPLx/SetTau/SetTcc`（返回 0 成功）。这些函数由 HNSDK 从**当前 exe 目录**加载 `OS2SOCService.dll`，故 `honor_platform::gpu` 暂存自身副本+系统已安装 DLL 并以 `--cpu-power-limits-helper` 运行（原生面板不再依赖 WebView2Loader，helper 目录只需自身 exe 与系统 DLL）；参数范围/默认值从 `HunterCampCustomMode.xml` 按运行时 GPU 名称（NVML）匹配 `IsEnable` 的 CPUBase/GPUBase 块解析（多个启用块无法匹配时失败关闭，不按 `Is5070TiGpu` 布尔值硬选）；缺少可解析配置时隐藏并拒绝写入。`state_json()` 的 `device.cpuLimitRanges` 暴露范围供 UI 动态生成滑块。
- 触控板不写死 VID/PID：通过 `HKLM\SOFTWARE\HONOR\HWID` 的触控板标记条目（forcepad/touchpad/goodix）与 HID 厂商集合（usage page `0xFF00`、usage `0x0001`、带输出报告）运行时发现；对未在 HWID 声明的集合发送 `0E F0 00` 能力查询并等待 `0E F0` 位图回包，或接受写入后作为唯一候选。2026 新触控板（33 字节厂商集合）手势子命令 `0x07`–`0x0A` 与旧款相同，按压灵敏度/振动子命令 `0x01`/`0x02` 不适用；`force_pad_feel_supported` 以报告长度 ≤ 9 区分旧 ForcePad。33 字节设备必须用 `HidD_SetOutputReport`（`WriteFile` 返回 87/`ERROR_INVALID_PARAMETER`），旧 9 字节设备继续用 `WriteFile`。`win::enum_string_values` 同时解析 `REG_SZ`/`REG_EXPAND_SZ`/`REG_MULTI_SZ`。
- BIOS 只读能力探测：`--probe-bios` 用 `WmiSession` 只读调用 `0x0E04`/`0x1103`/`0x1306`/`0x1206`/`0x0604`/`0x1E06`/`0x0802`/`0x0202`，结果写入统一 `capability-snapshot.json`（指纹匹配时 BIOS 完整结果 24 h、瞬态未决 30 s 重试；旧 `bios-probe.json`/`hnsdk-probe.json` 不再读取）。`BiosRejected`/`InterfaceNotFound` 视为不支持，`AccessDenied`/超时保持 `null`（按旧行为保留卡片）；不得用写命令探测。自动性能切换前先经 `backend::performance_switch_allowed()` 刷新陈旧能力；`0x0F04` 明确拒绝时隐藏性能模式并记录证据，自动切换只回退应用 Windows 电源模式。`physical capability` 与旧 `SensorSnapshot` 分开，不能把两者时间戳混用。
- 需提权的一次性系统工具（如 `powercfg /batteryreport`、诊断策略服务修复）走特权任务，勿另开 UAC；特例：`drivers` 导入导出有意每次弹 UAC。
- WMI 连接细节：`honor-platform::wmi` 的 worker 在 MTA 线程里必须调用 `CoInitializeSecurity`（默认认证级别 + Impersonate）、启用进程令牌已有特权，并用 `RPC_C_AUTHN_LEVEL_PKT_PRIVACY` 设置 `IWbemServices` 代理；缺少任一步时高完整性管理员任务也会在 `OemWMIfun` 收到拒绝访问。
- 主循环每 30 秒（且任务就绪）才起一次 `--read-sensors` 特权进程；每秒循环只做用户态读数和事件投递。
- 卸载只删自有项：计划任务走 `--remove-privileged-task`；Run 值、`HKCU\Software\HonorMagicBookHelper`、`%LocalAppData%\HonorMagicBookHelper` 由清理流程移除；不改硬件充电上限，不删用户驱动或荣耀服务。

### 桌面壁纸

- 写 `HKCU` 与 `SystemParametersInfo`，不走特权任务。`SPI_SETDESKWALLPAPER` 耗时 190–235 ms，只在后台线程调用且与 `desktop_wallpaper_current()` 相同时跳过。
- 启用同步时后台每 10 秒比较 `AppsUseLightTheme` 与上次值（一次设置可能连发多事件），只在非幻灯片、已选对应图片时切换；启动时对反向主题的残留壁纸做一次后台校正。幻灯片提示仅在实际播放幻灯片时出现。

### 键盘与热键钩子

- `WinKeyLockService`（`WH_KEYBOARD_LL`）在 `honor-devices/src/input.rs` 的独立消息循环线程运行、受 UIPI 限制（不拦管理员窗口），不经特权任务。`honor-app/src/hooks.rs` 只负责读写设置与转发模式变更。
- 物理 `Fn` 键由 EC 处理、不产生 OS 虚拟键（`Fn + Win` 与单按 `Win` 无异），勿尝试用系统钩子识别 `Fn` 组合。
- 钩子回调只做纯内存判定（`WinKeyHookFilter`）；写设置与通知必须 `PostThreadMessageW` 异步投递到钩子线程，禁止在回调里阻塞或同步写注册表，否则触发 `LowLevelHooksTimeout`。
- 注入 `0xE8` 掩码键须带 `WinKeyHookFilter::OWN_EXTRA_INFO`（`0x484D4257`）并在回调开头放行防重入；切模式仅在卸载钩子时清状态，只吞拦截过 `KeyDown` 的对应 `KeyUp`，并挂 `EVENT_SYSTEM_DESKTOPSWITCH` 防安全桌面丢 `KeyUp` 卡键。

### 状态与读数

- 背景每秒只向 UI 发 `sensors-changed` 并处理 Keep-awake/电源状态；每 10 秒才检查一次性充满恢复、背光时段与壁纸主题变化；WMI 传感器刷新 30 秒一次且必须任务就绪。不要把 WMI 读放进每秒循环。
- UI 的 `state-changed` 触发整页刷新，`sensors-changed` 只更新实时读数；页面用 `revision` 与 `sensorsFreshness` 判断数据新旧，避免旧响应覆盖草稿或刚写入的值。
- 周期读数不用 `Win32_PerfFormattedData_*`（卡 UI），用 PDH（`PdhAddEnglishCounter`）或 P/Invoke。网络速率只统计默认路由网卡（`GetBestInterface`），防虚拟网卡双计。

### 异步、并发与 WMI 订阅

- `WmiSession` 独占一个 MTA 工作线程并缓存 COM 连接，COM 对象绝不跨线程；每次调用带 20 秒超时，超时后放弃该工作线程并在下次调用重连。`ExecMethod` 一旦进入，超时后不得重试同一条写入。
- 原生面板的阻塞命令在独立线程执行并通过 `UiBridge`/`UiEvent` 回传；不要在 UI 线程等网络、驱动、WMI 或辅助进程，也不要在持共享 `Mutex` 时做阻塞网络请求或 COM 调用。
- `OnceLock`/`Mutex`/`Arc` 缓存要限制锁作用域与并发；探测失效时仍跟踪未结束的底层调用，丢弃结果不会取消 COM/RPC 调用。音频后端探测在启动后台线程做一次，结果到达后发事件刷新能力，不要在 UI 线程同步探测。
- 每个异步命令返回后核对 revision/代数/`_busy` 与当前页，旧结果不得回写新状态或覆盖正在应用的用户输入；`Outcome` 映射不得把 `Busy`/`Unconfirmed`/`Failed` 当成功。
- 停止 `TouchpadMonitor`、Win 键钩子、后台轮询与 helper 线程时，先置停止标记/发消息再 `join`，不要在排空完成前释放其仍读取的共享状态。`Drop` 里不要阻塞 UI 线程过久。
- 涉及取消或关闭的路径不得用宽泛 `catch`/`let _ =` 吞掉关键错误；至少写日志并返回真实失败原因。

### 异常与日志

- 用 `thiserror` 定义有类型的错误，按外部接口真实契约映射：WMI 拒绝访问是 `WmiError::AccessDenied`，固件拒绝是 `BiosRejected(code)`（保留错误码），不要伪造成功或读残留 Win32 错误码。日志保留真实原因。
- `main` 开头安装 `log::install_panic_hook`，panic 消息/源码位置/回溯直接追加到日志（不取 `LOG_LOCK`，避免锁内 panic 卡死）；Win32/COM 回调必须在回调内部 `catch_unwind` 且用普通 `unsafe fn` 承载内部实现（`extern "system"` 内 panic 无法跨 ABI 展开，会直接终止进程并由 WER 记为 `0xc0000409`）。
- 辅助模式失败必须写日志并返回约定退出码：`0` 成功、`1` 执行失败、`2` 参数无效/清理失败、`3` 仍有硬件命令占用（`--remove-privileged-task`）。启动/headless/backend 路径不可用 `unwrap()` 处理不可信输入。
- 日志超过 1 MB 轮转到 `HonorMagicBookHelper.log.1`；不要在运行中删除整个数据目录（会重建），清理只在退出流程做。

### 驱动检查与下载

- 双源互补：荣耀更新平台（无 BIOS，10 秒超时）与支持站（含 BIOS，30 秒超时），按组件覆盖决定是否跳过支持站。平台文件在 `<目录>/full/update.zip`。
- 域名白名单（`honor.com` / `hihonor.com` / `hihonorcloud.com` / `hihonorcdn.com`）须「等于或 `.域名` 结尾」；连接/传输分别受 `ConnectTimeout`/`StallTimeout` 限制并反馈进度。
- 安全解压拒绝绝对路径、`..`、符号链接/重解析点并限制展开预算；下载的 `.exe` 校验数字签名，驱动导入导出由 `pnputil` 在提权进程中执行，下载后不自动安装。
- 驱动目录匹配必须保留边界保护（`honor-net::catalog_match`）：模板（`BRN-HXXB`）仅在无精确匹配时按 CPU 档位回退，`MRA-XXX` 等占位符不得放松前缀匹配，具体主板代码按非字母数字边界精确匹配（`MRA-W5651` 不匹配 `MRA-W56510`），排除 GPU/显示/PCI 等数值规格，并隔离 CPU 平台、型号年份、CPU 档位/型号冲突；相关边界测试随实现走。
- 驱动备份/恢复统一走提权子进程：支持 zip 或文件夹备份（目标文件夹必须不存在且不能是盘符根）、zip/INF/文件夹恢复；zip 导出与恢复共用条目数/单文件/总量上限（超限提示改用文件夹）；子进程写进度文件供父进程轮询显示阶段/已处理数量/当前文件，写循环 15 分钟超时、`pnputil` 10 分钟、父进程 28 分钟；结果文件是唯一成功依据（记录驱动包数量与重启标记），面板关闭不取消传输。
- 自检报告 `hardware-self-test.txt` 使用六态 `Supported/Unsupported/NotPresent/Unavailable/Unverified/Attention`（标签 `[OK]/[--]/[NP]/[UA]/[UV]/[!]`），可选硬件缺失记为 NotPresent 而非失败；状态 JSON 同时提供 `supported/unsupported/notPresent/unavailable/unverified/attention` 计数，摘要需三语同步。
- 代理分链：GitHub 自更新走 `SystemProxyRoute` 并在不可达时回退直连；荣耀平台与支持站保持直连（`no_proxy`）。

### UI 规则（原生 Win32 + GDI+ 面板）

- **唯一命令入口**：页面只产生 `native::widgets::Action`（命令常量在 `native/pages/mod.rs` 的 `cmd` 模块），由 `native/mod.rs` 的 `dispatch_command` 调用 `Backend::execute`；新增后端命令必须同步页面动作、`backend::dispatch` 与 `verify.ps1` 的 CLI/契约检查。
- **状态 schema 以 `backend::state_json()` 为准**：顶层 `revision/device/system/display/audio/services/settings/tiles/drivers/capabilities/sensorsFreshness`，字段 camelCase；页面通过 `native::pages` 的访问器读取，不另造前端缓存。面板关闭时不要主动调用完整 `state_json()`（会加载探测/驱动数据）；托盘菜单不在 UI 线程调用 `state_json()`（只读缓存状态，状态未就绪时等刷新事件再开菜单），状态由打开面板或后台刷新更新。
- **能力驱动**：禁止在 UI 写死机型、VID/PID 或可用性；按 `caps(state, key)` / `caps_list(state, key)` 隐藏卡片/开关/磁贴，不再有始终显示的例外。性能模式卡片按 `performanceModeList` 生成选项（不再固定三张磁贴），托盘菜单同步用 `TrayState` 中的能力字段；风扇档位按 `fanLevelMax` 生成 0..max；触控板手势按 `gestureBrightness`/`gestureVolume`/`gestureControlCenter`/`gestureWindowCorners` 分别隐藏；CPU 限制滑块的 min/max/step 取 `device.cpuLimitRanges`；刷新率自动切换按 `refreshRateAuto`。能力 key 与 `capabilities_json()` 同名。
- **三语**：所有可见文案写进 `crates/honor-app/src/native/i18n.rs` 的 `[zh, en, ru]` 三元组（`Lang::{Zh,En,Ru}`），三种语言同时补齐；不要在页面里拼接未翻译的英文。固定叫法：定时、电脑管家、奇安信防护、触摸屏、色彩模式。可见产品名为 **Honor Control**（`app.name`），内部 exe/任务/注册表/数据路径保持旧名。
- **无外部资源**：不引用 CDN、外部字体/图片/脚本；图标使用 `widgets::icon_glyph` 映射到系统 Segoe Fluent Icons/MDL2 字形；不引入 npm、打包器或前端框架。`verify.ps1` 扫描 `native/` 中的外部 URL。
- **样式与主题**：颜色、圆角、字号走 `native/theme.rs` 的语义 token，主题由 `settings.theme` 与 Windows 主题决定；控件用 `native/widgets.rs` 的既有方法（`card`/`row_switch`/`segmented`/`choice_tiles`/`slider`/`button` 等），不在页面里散落原始色值。绘制坐标统一使用逻辑像素，`Gfx::present` 应用 DPI 世界缩放；鼠标坐标需除以 `inner.scale`。
- **操作结果**：按钮/开关/命令通过 `StatusMap`（key 为 `"page|status"`）显示 `applying/applied/failed/busy/unconfirmed/declined`；危害操作必须带 `ConfirmSpec`（危险样式）并走模态确认；只有真实 `applied` 才能显示已应用。
- **窗口行为**：窗口为无边框 `WS_POPUP|WS_THICKFRAME`，`WM_NCHITTEST` 提供标题栏拖动/缩放/自定义标题栏按钮；关闭按钮销毁面板窗口回到托盘（再次打开重建），退出只由托盘菜单或清理流程负责；最小化/最大化/置顶/重置位置走 `WindowAction`。
- **无边框与 DWM**：保留 `WS_THICKFRAME` 缩放时 Windows 11 会沿客户区画 1 px DWM 边框；`apply_dwm_theme` 设 `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE`，面板处理 `WM_NCPAINT`/`WM_NCACTIVATE`，back buffer 尺寸取 `GetClientRect` 的实际物理像素。
- **最小化与动态范围**：最小化时 `WM_SIZE` 报告 0×0，`logical_w/h` 仍按最小 100 逻辑像素排版，滚动条 `track_h` 可能只有 20 px；`f32::clamp` 前必须把下界限制为 `28.0_f32.min(track_h)`，动态滑块与 CPU 范围同样先保证 `min <= max`，否则 panic 发生在 Win32 回调内会直接终止进程。
- **弹出菜单**：下拉与托盘菜单都只在鼠标事件返回后经 posted 消息进入 `TrackPopupMenuEx`（带 `TPM_RETURNCMD|TPM_NOANIMATION`），不要在按下或托盘回调里直接开模态菜单；托盘右键合并重复请求，禁止在 UI 线程调用 `state_json()`。
- **页面**：固定 8 页（overview/power/keyboard/display/audio/services/settings/drivers），在 `native/pages/mod.rs` 的 `build_page` 与 `native/mod.rs` 的 `PAGE_DEFS` 注册。每页导出 `build(...) -> (Vec<Cmd>, Vec<Hit>, f32)`，只做布局与命中区域，不发请求、不阻塞。
- **窗口/线程边界**：所有 GDI+、窗口和托盘操作只在 UI 线程；后台线程只通过 `UiBridge::post` 发事件并用 `PostMessageW(WM_APP_WAKE)` 唤醒；关闭/退出时先停止事件运行时与更新 watcher，再销毁窗口并调用 `backend::shutdown_eye_care()`。

### 协议与第三方代码

- 本仓库为 MIT（见 [`LICENSE`](LICENSE)），保留上游 `Wintego` 声明；改相关文字前读 README [开源协议](README.md#开源协议与致谢)。引入第三方代码前先核其原仓库协议；厂商 DLL、HNSDK 与音频组件只在运行时从系统已安装位置加载/暂存，不进仓库和发布包。

### 代码风格

- Rust 2024 edition；纯逻辑放 `honor-core` 或模块内可单测的纯函数，Windows/COM/WMI/注册表调用放 `honor-platform` 或各 crate 的 `cfg(windows)` 私有模块；`unsafe` 只包住必须的 FFI，公开 API 保持安全、带类型。
- 模块用 `snake_case`，类型/枚举 PascalCase，常量 SCREAMING_SNAKE_CASE；用 `thiserror` 表达错误，不返回裸字符串错误给内部调用（跨 UI 边界再转 `ExecResult`）。英语「为什么」注释；新增注释解释约束而非复述代码。
- JSON 结构体用 `#[serde(rename_all = "camelCase")]` 对齐 UI；跨版本枚举保持字符串名称。原生页面沿用 `native::pages` 的访问器与 `cmd` 常量，不引入构建产物。
- 默认 `cargo build --release -p honor-app` 与 `cargo test --workspace` 零警告；提交前 `.\verify.ps1` 全过。

## 停下来确认

- 不确定寄存器、WMI 方法名、ACPI GUID、IOCTL 含义或后果 → 只读不写。
- 第三方代码协议不清；README、`AGENTS.md`、`docs/` 矛盾。
- 看似需引入新依赖、前端构建链、常驻服务或自动触发的系统命令。
- 改动要违反[架构不变量](#架构不变量违反前先停下问)或把厂商 DLL 打进仓库/发布包。

## 完成前检查（文档同步）

| 改动内容 | 同步更新 |
| --- | --- |
| 功能一览、命令行参数、功能键 | `README.md`、`README.en.md`、`README.ru.md` 同步改 |
| 新增网络请求 | 三份 README「联网与隐私」 |
| UI 任意改动 | `native/i18n.rs` 三语、`native/pages` 命令/capability；若保留本地记录则更新 `docs/control-panel-design.md` 末尾 |
| 用户可感知变化 | `RELEASE_NOTES.md` 顶部一节（英文 Added/Changed/Fixed；仅已发布过才新开节并同步 `Cargo.toml` 版本） |
| 反复出现的约束/易错坑 | 本文件对应小节（先过精简标准） |
| 特权任务/CLI/单实例/版本契约 | `verify.ps1` 与相关单元测试同步 |

完成后进入[提交](#4-提交不用问)。
