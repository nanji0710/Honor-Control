# Honor Control — 荣耀电脑管家的轻量开源替代

[![最新版本](https://img.shields.io/github/v/release/nanji0710/Honor-Control?label=%E4%B8%8B%E8%BD%BD)](https://github.com/nanji0710/Honor-Control/releases/latest)
[![下载量](https://img.shields.io/github/downloads/nanji0710/Honor-Control/total)](https://github.com/nanji0710/Honor-Control/releases)
[![构建状态](https://github.com/nanji0710/Honor-Control/actions/workflows/build.yml/badge.svg)](https://github.com/nanji0710/Honor-Control/actions/workflows/build.yml)
[![平台](https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Windows%2010%20%7C%2011%20x64-blue)](#系统要求)
[![协议](https://img.shields.io/badge/%E5%8D%8F%E8%AE%AE-MIT-green)](LICENSE)

**简体中文** | [English](README.en.md) | [Русский](README.ru.md)

**Honor Control**（界面与窗口显示名称；可执行文件、计划任务、注册表与数据目录仍沿用 `HonorMagicBookHelper` 旧名以兼容升级与已有任务绑定）直接调用笔记本 BIOS 接口来管理荣耀笔记本的日常硬件设置（充电上限、键盘背光、智能/高能/狂战性能模式、显卡模式、风扇噪音模式与档位、GPU 超频、CPU 功耗限制、刷新率、护眼与色彩模式、触控板、音频及驱动更新）。**基础 BIOS/EC 控制不依赖运行荣耀电脑管家**；HNSDK 相关能力（风扇档位、CPU 功耗限制、GPU 超频、自定义调参）会读取本机已安装的荣耀 HunterCamp/HNSDK 与配置，未安装或未启用时自动隐藏对应卡片。本项目基于 [Wintego/Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper) 开发，硬件接口与托盘框架来自上游；当前版本使用 Rust 工作区与原生 Win32/GDI+ 控制面板重写，不依赖 WebView2。

- **免安装**：单个 `HonorMagicBookHelper.exe`，没有安装程序，不依赖 .NET 运行时，也不需要 WebView2 Runtime 或任何随附 DLL。
- **轻量**：只有一个托盘进程和一个按需创建的 Win32 原生控制面板；关闭面板后窗口和 GDI+ 资源会被释放，托盘空闲内存通常在数 MB 以内，没有常驻后台服务或 Chromium 子进程。
- **现代原生界面**：原生 Win32 + GDI+ 自绘面板，八页侧边栏布局、浅色/深色主题、简体中文/英语/俄语界面，以及可点击切换的概览快捷磁贴。
- **不收集数据**：无遥测，只在检查更新和查询驱动时联网，详见[联网与隐私](#联网与隐私)。

> [!NOTE]
> **适用范围与提示**：本程序为非官方开源工具，与荣耀（HONOR）无关。目前已在 **荣耀 WIN H7（`NWB2-G`，Core Ultra 7 251HX + RTX 5060，BIOS 3.06）** 上完整验证（性能模式、BIOS 能力探测、HNSDK 调优、2026 款 33 字节触控板、显示/音频探测等）；其他荣耀机型的可用项由运行时能力探测自动决定，支持度取决于各自 BIOS/EC 与已安装的驱动/HNSDK 配置，请按需评估使用。欢迎在控制面板「设置」页运行硬件兼容性自检，并通过 [Issues](https://github.com/nanji0710/Honor-Control/issues) 反馈机型兼容性。

## 目录

- [功能一览](#功能一览)
- [快速上手](#快速上手)
- [功能键](#功能键)
- [驱动与 BIOS](#驱动与-bios)
- [联网与隐私](#联网与隐私)
- [常见问题](#常见问题)
- [卸载](#卸载)
- [已知限制](#已知限制)
- [进阶](#进阶)
- [开发者与反馈](#开发者与反馈)
- [开源协议与致谢](#开源协议与致谢)

## 功能一览

| 模块 | 主要功能 | 入口 |
| --- | --- | --- |
| 电池与性能 | 充电上限四档（关闭 / 居家 40–70% / 办公 70–90% / 出行 95–100%）、临时充满一次、电池健康度/循环次数（电池 IOCTL）与 Windows 电池报告导出、开盖开机；智能 / 高能 / 狂战三档性能模式；显卡模式（集显 / 混合 / 独显直连，重启生效）；风扇噪音模式；风扇档位（HNSDK）；GPU 超频（HNSDK）；CPU 功耗与温度限制（HNSDK，暂存辅助进程）；Windows 电源模式 | 面板、命令行 |
| 键盘与功能键 | 背光三档、熄灭时间与定时开关；F1–F12 快捷键模式（Fn 锁定）；功能键重映射（F7/F8/F10/F12/Fn+R/YOYO）；固件 `OemWMIEvent` 功能键、麦克风静音与指示灯、摄像头开关；Windows 键禁用（正常 / 仅禁单按 / 完全禁用）及 Ctrl+Win 切换快捷键 | 面板、功能键 |
| 显示与护眼 | 动态枚举屏幕刷新率（插电/用电池自动切换、全屏跳过或手动切换）；保持亮屏（防休眠与定时关闭）；外接显示器 DDC/CI 亮度与同步；护眼模式三档色温与定时/夜间时段、类自然光亮度节律、3D LUT（IGCL）色彩模式与电子书/舒视显示模式，AMD 平台护眼色温走 ADL 白点后端，并检测 HDR/自动色彩管理状态 | 面板 |
| 触控 | 触控板手势（边缘滑动调亮度/音量、双指打开面板、角落按压最小化或关闭窗口，在 Edge、Chrome 等浏览器里只关闭当前标签页）；旧款压感触控板的按压灵敏度与振动强度；独立触摸屏开关 | 面板 |
| 音频 | 按检测到的厂商后端提供扬声器音效（Nahimic / HONOR Histen + Awinic / 独立 Awinic / DTS:X Ultra）和麦克风拾音（Realtek / Senary / ForteMedia），支持通话降噪的机型显示通话降噪开关 | 面板 |
| 系统状态与快捷入口 | CPU 温度/负载/功耗、风扇转速、电池温度与充放电功率、内存、GPU 显存/温度/占用/功耗（NVML 在短时辅助进程中读取，避免常驻占用）、网络速率，以及概览页快捷入口磁贴 | 面板概览页 |
| 荣耀服务 | 一键停用或恢复荣耀电脑管家后台服务与奇安信防护（危险操作需确认） | 面板 |
| 驱动与 BIOS | 在荣耀官方目录查询 BIOS/驱动更新，校验后下载；备份/恢复第三方驱动（zip 或文件夹、恢复 zip/INF/文件夹） | 面板「驱动与 BIOS」页 |
| 实用工具与设置 | 硬件兼容性自检（六态分类与离线诊断）、浅色/深色界面与 Windows 主题切换、壁纸同步、三语界面、窗口置顶、开机自启动、Windows 电源模式自动切换与低电量/低功率充电器提醒、后台更新检查、程序自更新、清理与卸载（撤销摄像头/ACPI ACL 授权与触摸屏清理） | 面板设置页、托盘菜单 |

某项功能仅在运行时探测到对应当前硬件、固件命令或厂商后端时显示，能力不写死在机型或固定设备列表里：性能模式及智能/高能/狂战三态的可用组合来自 HNSDK 能力位与 BIOS 只读探测；充电上限、一键充满、键盘背光（含超时）、Fn 锁定、开盖开机与性能模式由只读 WMI 探测（`0x1103`、`0x1306`、`0x1206`、`0x0604`、`0x1E06`、`0x0E04` 等）决定；刷新率要求内部屏幕枚举到可用模式，外接亮度要求 DDC/CI 探测成功；触控板从 HID 厂商集合（`FF00:0001`）与 HWID 运行时探测并用 `0E F0` 能力查询/写入验证，不依赖固定 VID/PID 白名单；按压与振动仅旧款 9 字节压感触控板显示；音频按检测到的厂商后端显示；色彩/显示模式按 IGCL/ADL 管线与面板配置显示；HNSDK 风扇档位、CPU 限制、GPU 超频与调优配置按本机 SDK 能力与 HunterCamp XML（按运行时 GPU 名称匹配启用块）决定。若只读探测因权限或超时无法判定，按旧行为保留对应卡片，实际写入结果仍如实显示。

**打开面板**　程序常驻系统托盘，左键单击托盘图标打开原生控制面板，关闭按钮会把面板窗口销毁并回到托盘（再次打开时重建）；右键菜单提供性能模式、充电上限、键盘背光与 Fn 模式、护眼与刷新率、保持亮屏、触摸屏、开机自启、检查更新、日志目录、自检、清理退出与退出等完整操作。面板是原生 Win32/GDI+ 窗口（不使用 WebView2），左侧边栏包含概览、电池与性能、键盘与触控、显示与护眼、音频、荣耀服务、设置、驱动与 BIOS 八个页面。顶部显示标题、电量状态以及最小化/最大化/关闭按钮。卡片会显示操作结果，风险操作会先弹出确认对话框。界面支持简体中文、英语和俄语，默认跟随系统语言，提供浅色与深色两套主题。

概览页的「快捷入口」默认显示电池保护、性能模式、刷新率、护眼模式、键盘背光和 Windows 深浅色六张磁贴。点击磁贴主体可直接切换或循环档位，点击右上角箭头跳转到对应设置页。点击「编辑」后可添加或移除磁贴，用左右箭头调整顺序，或一键恢复默认组合；最多 8 张，按 `Esc` 退出编辑。刷新率磁贴只即时切换当前刷新率，不修改随电源自动切换保存的插电/用电池档位规则，下次插拔电仍按自动规则恢复。

## 快速上手

### 系统要求

- Windows 10 或 11（x64）

- 荣耀笔记本（MagicBook / WIN 系列等；已在荣耀 WIN H7 `NWB2-G` 上完整验证）
- **不依赖运行荣耀电脑管家**：基础 BIOS/EC 功能可脱离电脑管家使用；如果已安装电脑管家，建议停用或卸载其主程序与后台服务（荣耀驱动保留），避免两者同时响应硬件设置。HNSDK 相关功能（风扇档位、CPU 功耗限制、GPU 超频、自定义调参）需要保留/安装荣耀 HunterCamp 提供的 `HNSDK.dll`、`OS2SOCService.dll` 与 XML 配置，缺少时对应卡片会自动隐藏。

### 安装与运行

1. 从[最新发布版本](https://github.com/nanji0710/Honor-Control/releases/latest)下载 `HonorMagicBookHelper.exe`。
2. 双击运行，系统托盘会出现图标。
3. 左键单击托盘图标打开控制面板，右键打开托盘菜单。首次启动会默认开启**开机自启动**，可在设置页随时关闭。

### SmartScreen 与文件校验

发布页的 `.exe` 由公开源码构建（仓库附带 [GitHub Actions](.github/workflows/build.yml) 构建工作流，也可按[开发者与反馈](#开发者与反馈)一节自行编译），未购买商业代码签名证书，因此首次运行可能触发 Windows SmartScreen 或杀毒软件提示。你可以在 PowerShell 中核对下载文件的 SHA-256 是否与 GitHub Releases 页面显示的摘要一致：

```powershell
Get-FileHash .\HonorMagicBookHelper.exe -Algorithm SHA256
```

### 关于管理员权限

- **日常操作**　调整刷新率、触控板手势、外接显示器 DDC/CI 亮度、护眼模式、Windows 键禁用等用户态设置，无需管理员权限；扬声器与麦克风后端在用户态可用时同样直接写入，仅在驱动拒绝访问时才提权。
- **需要提权的操作**　首次设置充电上限等功能时，Windows 可能弹出 UAC 确认。授权后，程序会尝试注册 **Honor MagicBook Helper Privileged Hardware** 计划任务。后续操作优先使用该任务；任务不可用或未能启动时，可能再次请求授权。任务已启动但结果未知时不会重复写入。驱动导入和导出各自单独请求提权。
- **计划任务身份**　计划任务绑定可执行文件的完整路径。请将程序放在固定目录，确保只有你或管理员可以修改文件；移动或改名后，下次需要提权时可能要求重新绑定。

## 功能键

本版本已接入固件 `OemWMIEvent` 事件服务：F3 切换触摸屏、F7 麦克风静音与指示灯、F8 摄像头开关、F10/YOYO 打开面板、F12 截图、Fn+R 循环刷新率、Fn+空格循环键盘背光，并支持媒体键与热键重映射（键盘页可设置 F7/F8/F10/F12/Fn+R/YOYO 的动作）。重映射保存到本机设置中的 `Hotkey.<键名>` 值，修改后立即生效、无需重启，每次固件事件触发时都会读取当前映射；选择“无”则忽略该键。Fn+P 仍由固件/系统处理，不提供软件重映射。摄像头/麦克风静音和热键卡片仅在固件或驱动支持时显示。

仍可使用的键盘相关功能：

| 功能 | 说明 |
| --- | --- |
| **Fn 锁定** | 在「键盘与触控」页切换 F1–F12 为多媒体键优先或功能键优先 |
| **Windows 键禁用** | 正常 / 仅禁用单独按下 / 完全禁用；默认开启 **Ctrl+Win** 切换快捷键（松开时触发，期间按第三键如切虚拟桌面时不生效，可在键盘页关闭） |
| **触控板手势** | 边缘滑动调亮度/音量、双指打开面板、角落按压最小化或关闭窗口（Edge、Chrome 等浏览器只关闭当前标签页） |
| **触摸屏开关** | 在「键盘与触控」页禁用或重新启用触摸屏 |

触控板手势由触控板固件上报，程序只负责执行对应动作。边缘手势和角落按压要求荣耀电脑管家的后台服务未运行，否则两者会冲突。程序启动时会按保存的偏好恢复护眼模式、刷新率规则和 GPU 超频；临时充满一次会在断开电源或重启后恢复原充电上限。

## 驱动与 BIOS

从侧边栏打开**驱动与 BIOS**页，可以查看本机 BIOS 版本与驱动列表：

- 按本机信息从荣耀官方更新平台与支持站查询 BIOS、驱动和软件更新：绿色为最新，红色有更新，灰色表示无法确定本机版本。
- 点击**下载**按钮下载更新包；仅接受荣耀官方域名，服务端提供哈希时校验 SHA-256，压缩包会安全解压并校验其中 `.exe` 的数字签名。
- **不会自动安装任何驱动或 BIOS**，下载后由你自行决定是否运行。
- 支持将系统中的第三方驱动备份为 zip 压缩包或新文件夹，并从 zip / `.inf` 文件/文件夹恢复安装；备份和恢复各需确认一次 UAC，并通过 `pnputil` 执行；传输过程中显示阶段、已处理数量、当前文件和百分比进度，完成后显示实际处理的驱动包数量。
- 本程序自身的更新只在**设置 → 关于与更新**中完成，驱动页不负责程序更新。

## 联网与隐私

本程序无遥测，不上传序列号或设备唯一标识。以下为联网的全部情况（访问荣耀服务器不使用系统代理；GitHub 程序更新在配置了系统代理时优先走代理，不可达时回退直连）：

| 时机 | 连接到 | 用途 |
| --- | --- | --- |
| 在设置页手动点击「检查更新」或「安装更新」时 | GitHub Releases | 检查本程序新版本并下载更新包；系统配置了代理时经代理请求，代理连不上时回退直连 |
| 程序启动约 2 分钟后、之后每 6 小时自动检查更新时 | GitHub Releases | 仅查询最新版本号以在托盘和设置页提示；不下载、不上传设备信息 |
| 打开驱动页并刷新或检查更新时 | 荣耀更新平台 `update.platform.hihonorcloud.com`、`update.hihonorcdn.com` 与支持站 `selfservice-{ap,eu,cn}.honor.com` | 发送机型、区域定制码、已装驱动/BIOS 版本、语言和系统版本以查询更新 |
| 点击驱动下载时 | 上述地址及荣耀官方下载域名 | 下载文件 |

**程序自身更新**：在「设置 → 关于与更新」检查到新版本后会显示更新按钮。下载完成后校验文件大小与 SHA-256，替换前把当前 exe 备份为 `.old`；替换失败时恢复原文件，目标目录需要提权时通过 UAC PowerShell 脚本完成替换，然后启动新版本。

## 常见问题

<details>
<summary><b>需要保留荣耀电脑管家吗？</b></summary>
<br>

基础 BIOS/EC 功能不需要电脑管家运行，可以卸载主程序和后台服务、只保留荣耀驱动；两者同时运行可能争抢同一套硬件控制，导致功能键失灵或指示灯状态错乱。狂战（HUNTER）模式、显卡模式与风扇噪音模式可以继续在本程序的「电池与性能」页切换；如果机型固件拒绝这些写入，再回到电脑管家操作。

HNSDK 相关功能（风扇档位、CPU 功耗限制、GPU 超频、自定义调参）需要保留系统已安装的荣耀 HunterCamp/HNSDK（`HNSDK.dll`、`OS2SOCService.dll` 及 XML 配置），部分机型还需要 HunterCampService 运行；卸载或停用这些组件后，对应卡片会按运行时探测自动隐藏或写入失败。如果暂时不想卸载电脑管家，可以先在「荣耀服务」页停用其后台服务试用；停用或卸载前建议先在电脑管家里切回普通模式，原因见下一条。
</details>

<details>
<summary><b>停用电脑管家后，用电池时更耗电怎么办？</b></summary>
<br>

常见原因有两个：

1. **残留了高性能电源计划**：电脑管家会把性能模式绑定到它创建的「Honor Performance」电源计划；停用或卸载后，系统会停留在它最后选中的计划上。在控制面板「电池与性能」页可一键切回「平衡」，或在命令行执行：
   ```powershell
   powercfg /setactive 381b4222-f694-41f0-9685-ff5bb260df2e
   ```
2. **TurboX 软件侧调度停止**：荣耀 **TurboX**（荣耀的系统级性能与功耗调度框架）分两层——底层的 BIOS/EC 温控功耗基线与 Intel IPF/DTT 动态调优在停用电脑管家后仍正常运行，但上层由电脑管家拉起的场景级动态功耗、后台进程限速/挂起、会议摄像头降帧与浏览器省电策略会停止（相关驱动保持加载但处于空转）。具体续航差异取决于后台负载，未做跨场景量化实测。
</details>

<details>
<summary><b>为什么页面里少了某些卡片或开关？</b></summary>
<br>

说明你的机型、固件命令或音频后端不支持该功能，或该功能在当前显卡/驱动上不可用，界面会自动隐藏；能力由运行时探测决定（含 BIOS 只读探测、HNSDK 能力位与 SDK 查询、HID/DDC/显示器枚举、音频后端探测和 HunterCamp XML 解析）。只读探测因权限或超时无法判定时按旧行为保留卡片，操作被拒绝时仍会失败并记录原因。详见[已知限制](#已知限制)。
</details>

<details>
<summary><b>为什么某项设置没有生效？</b></summary>
<br>

在「设置」页打开日志目录（`%LocalAppData%\HonorMagicBookHelper\HonorMagicBookHelper.log`），被硬件拒绝的操作会附带错误码记录在其中。若移动过 exe 文件位置，下次修改设置时重新弹出一次 UAC 属正常现象。
</details>

<details>
<summary><b>导出电池报告时提示诊断策略服务被禁用怎么办？</b></summary>
<br>

Windows 电池报告依赖**诊断策略服务**（Diagnostic Policy Service），部分系统优化工具会将其禁用。在管理员终端运行 `HonorMagicBookHelper.exe --enable-diagnostic-policy`，程序只启用这一项服务；也可以在 `services.msc` 中手动将其启动类型设为「自动」并启动。
</details>

<details>
<summary><b>为什么按 F10、F7、F8 等功能键没有反应？</b></summary>
<br>

先确认系统暴露了 `OemWMIEvent` 类，且「键盘与触控」页的功能键重映射未被设为“无”；如果荣耀电脑管家后台服务仍在运行，它可能抢先响应固件事件。Fn 锁定（F1–F12 模式）和 Windows 键禁用可在同一页设置。
</details>

<details>
<summary><b>角落按压或双指打开面板没有反应怎么办？</b></summary>
<br>

这两项触控板手势要求荣耀电脑管家的后台服务未运行，否则两者会冲突。请卸载电脑管家，或在「荣耀服务」页停用其服务。
</details>

<details>
<summary><b>驱动列表是空的怎么办？</b></summary>
<br>

检查防火墙是否拦截了 `hihonorcloud.com`、`hihonorcdn.com`、`hihonor.com` 和 `honor.com`。注意，驱动查询不使用系统代理。
</details>

## 卸载

1. 如需电池恢复充至 100%，先将**充电上限**设为**关闭**（该设置保存在硬件中，不会随删除程序恢复）。
2. 在控制面板的**设置 → 清理与退出**中点击**清理并退出**。确认后，程序会先通过特权任务移除计划任务，再移除开机自启、当前用户的注册表设置与 `%LocalAppData%\HonorMagicBookHelper`，然后退出。
3. 删除 `HonorMagicBookHelper.exe`。

**仅移除特权任务**也可从管理员终端运行 `HonorMagicBookHelper.exe --uninstall-privileged-tasks`。它会删除 `Honor MagicBook Helper Privileged Hardware` 及旧版任务名，保留开机自启与用户设置。两种方式都保留 BIOS/EC 中的充电上限。

## 已知限制

- **已测试机型有限**：目前主要在荣耀 WIN H7（`NWB2-G`，Core Ultra 7 251HX + RTX 5060，BIOS 3.06）上完整验证（基础 BIOS 接口也曾在 MagicBook Pro 14 2026 `ZQC-P` 上验证）；其他机型的支持度取决于各自 BIOS/EC 与已安装的驱动/HNSDK 配置，程序会按运行时探测自动显示或隐藏功能。
- **硬件功能键与摄像头/麦克风静音**：依赖固件 `OemWMIEvent` 类与荣耀摄像头隐私过滤驱动（`ASvidDMFT`）；缺少事件类、驱动或权限时对应卡片自动隐藏，Fn+P 不提供软件重映射。Fn 锁定、触控板手势与 Windows 键禁用不受影响。
- **色彩模式、显示模式与类自然光**：3D LUT 色彩模式与电子书/舒视显示需要 Intel IGCL 3D LUT 管线（`ControlLib.dll`），在 NVIDIA 独显直连等环境不可用时会自动隐藏；AMD 平台护眼色温使用 ADL 白点后端；类自然光需要内部亮度 WMI 可读可写，并且只在当前亮度为 53%–92% 且接通电源或电量不低于 60% 时运行；不满足条件或读取失败时开启会回滚为关闭并提示原因，不会误报已应用。开启 HDR 或 Windows 自动色彩管理时护眼模式不生效，页面会提示当前状态。
- **电源模式自动切换与提醒**：自动切换仅在 Windows 使用「平衡」电源计划时生效；低电量与低功率充电器提醒依赖电池/充电器读数，充电器功率不可读时不会误报。
- **不包含「好屏养护」与「AI 离焦护眼」**：前者在测试机型上电脑管家本身亦未提供，后者需常驻全屏进程，不符合本程序无常驻后台的定位。
- **TurboX 软件侧调度**：停用或卸载电脑管家后，底层 BIOS/EC 与 Intel IPF/DTT 仍正常运行，但上层软件级场景省电策略会停止，详见[常见问题](#常见问题)。
- **音频限制**：扬声器音效支持 Nahimic、HONOR Histen（联动 Awinic）、独立 Awinic 与 DTS:X Ultra（`DtsApo4Service` 本地 RPC），对部分正在播放的音频需重新开始播放才生效；麦克风拾音支持 Realtek、Senary（Elevoc 本地 RPC / 原生 `IPropertyStore`）与 ForteMedia（`FMAPOService` 本地 RPC）；通话降噪仅在检测到对应后端时显示，部分后端仍待更多机型验证。不支持的机型自动隐藏这些卡片。
- **显卡模式**：仅在提供 `\\.\MNDevice` 的荣耀双显卡机型上显示；切换写入的是下次开机的目标模式，当前开机模式不变，重启后生效。该接口通过 `HnPerfPowerNexus.exe` 路径的辅助进程调用，程序会在本地数据目录暂存指向自身的链接/副本。集成显卡/混合模式下部分显示与护眼功能可能不可用。
- **风扇噪音模式**：固件命令没有可用的回读方式，因此只保存本程序中的选择；部分机型可能拒绝该命令。HNSDK 报告支持智能风扇档位或识别为 Hunter/自定义平台的机型会隐藏环境噪音模式（新版固件会拒绝 `0x0C07`），其余机型在写入被拒绝时如实显示失败。
- **风扇档位**：通过荣耀 HNSDK 的智能风扇档位（`HNSDK_AdjustSmartFan`）调节；只要 HNSDK 暴露风扇档位接口且平台支持，就会显示档位选项，界面档位上限来自 SDK 探测并记住历史最大值（首次无法读取时使用常见上限）。部分机型只在狂战（HUNTER）模式下才允许写入档位，切换到 HUNTER 后生效；其他模式下操作会给出明确提示。
- **GPU 超频**：要求检测到已安装的荣耀 HunterCamp 自带 `HNSDK.dll`，且本机 `HunterCampCustomMode.xml` 的 `GPUAdvanced` 同时启用 `IsEnable` 与 `Overclocking`；核心 0–200 MHz、显存 0–400 MHz 可调，默认值读取 XML（如 +150 / +300 MHz），通过特权任务以管理员权限写入，重启或驱动重置后自动重新应用；不支持、未安装或配置未启用时自动隐藏。
- **CPU 功耗限制**：通过荣耀 HNSDK 调节 CPU 长时/短时功耗（PL1/PL2）、PL2 持续时间（Tau）与温度墙（TCC）。范围和默认值读取本机 `HunterCampCustomMode.xml`，按运行时 GPU 名称匹配 `IsEnable` 的 `CPUBase`/`GPUBase` 块（不再写死 5070Ti/非 5070Ti 两选一）；HNSDK 需要可执行文件同目录下的 `OS2SOCService.dll`，程序会在本地数据目录暂存辅助进程和系统已安装的该 DLL 并在此执行写入，不打包第三方文件；缺少 HNSDK 导出、安装的 DLL 或可解析配置时隐藏并拒绝写入。写入结果以 SDK 返回值为准，实际功耗仍受固件温控与供电策略约束。
- **功耗调节（显卡部分）**：`HunterCamp` 自定义模式中的显卡动态功耗、TGP、GPU 温度墙与 CPU 总功耗目标通过 WMI 命令 `0x1703` 写入；WIN H7 / NWB2-G 的 BIOS 对该命令返回错误码 238，因此本机只显示 CPU 限制。SDK 支持自定义模式的机型可通过 `--set-performance-tuning` 使用完整的 `HNSDK_SetBasicOptimizeItems` 十项调节。
- **触控板**：不再使用固定 VID/PID 白名单；程序从 `HKLM\SOFTWARE\HONOR\HWID` 的触控板条目和 HID 厂商集合（usage page `FF00`、usage `0001`、带输出报告）运行时发现设备，并用 `0E F0` 能力查询或写入验证。2026 款 33 字节新触控板显示手势设置，按压灵敏度与振动强度不适用；旧款 9 字节压感触控板支持全部选项。
- **性能模式与充电上限**：性能模式可用组合由 HNSDK 的 `HNSDK_IsHighPerformanceModAble`/`HNSDK_IsHunterModAble` 与 BIOS `0x0E04` 读回共同决定，只有固件支持的模式才会出现在面板与托盘菜单；充电上限与一键充满由 `0x1103` 只读探测决定，键盘背光、背光超时、Fn 锁定和开盖开机分别由 `0x1306`、`0x1206`、`0x0604`、`0x1E06` 读回决定。没有电池或没有荣耀 BIOS 接口时相应卡片自动隐藏。
- **Windows 键禁用边界**：低级键盘钩子运行在普通权限的托盘进程中（无内核驱动、无常驻提权服务），因此前台为任务管理器等管理员窗口时不拦截；另外固件层面 `Fn + Win` 不发独立事件，故内置切换键采用 `Ctrl + Win`。

## 进阶

<details>
<summary><b>数据存放位置（注册表、日志与本地缓存）</b></summary>
<br>

| 内容 | 位置 |
| --- | --- |
| 设置与偏好（兼容旧版本写入） | `HKCU\Software\HonorMagicBookHelper` |
| 开机自启动 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` → `HonorMagicBookHelper` |
| 触摸屏父控制器记录 | `HKLM\SOFTWARE\HonorMagicBookHelper`（`TouchscreenControllerId`） |
| 日志（最大 1 MB，保留 1 份旧日志） | `%LocalAppData%\HonorMagicBookHelper\HonorMagicBookHelper.log` |
| 电池报告（每次覆盖） | `%LocalAppData%\HonorMagicBookHelper\battery-report.html` |
| 硬件兼容性自检报告 | `%LocalAppData%\HonorMagicBookHelper\hardware-self-test.txt` |
| 硬件能力快照缓存 | `%LocalAppData%\HonorMagicBookHelper\capability-snapshot.json` |
| 驱动传输结果与实时进度 | `%ProgramData%\HonorMagicBookHelper\driver-transfer-{runId}.json`、`driver-transfer-progress-{runId}.json`、`driver-transfer.json` |
| 驱动暂存目录 | `%ProgramData%\HonorMagicBookHelper\Staging\` |
| 电脑管家通话降噪状态 | `HKCU\SOFTWARE\HONOR\PCManager\SmartAudio\CallNoiseStatus`，仅在已有该子键且手动设置成功时同步 |
| 下载临时文件（自动清理） | `%LocalAppData%\HonorMagicBookHelper\DriverUpdates`、`…\AppUpdates` |
| 计划任务 | 任务计划程序 → `Honor MagicBook Helper Privileged Hardware` |

充电上限、背光熄灭时间和 F1–F12 快捷键模式生效于硬件中；护眼模式、刷新率规则和 GPU 超频会在启动时按保存偏好恢复。程序同时在 `HKCU\Software\HonorMagicBookHelper` 记录偏好，供启动时恢复并在升级后保留设置。

</details>

<details>
<summary><b>命令行参数（脚本部署与内部调用）</b></summary>
<br>

日常使用无需这些参数。请在管理员终端中运行下表命令。`--set-*` 命令还会尝试注册计划任务，即使硬件拒绝了设置。

| 参数 | 用途 |
| --- | --- |
| `--set-battery-mode <Disabled\|Home\|Office\|Travel>` | 设置充电限制档位 |
| `--set-battery-thresholds <下限,上限>` | 设置充电区间，如 `40,80`。两值均为 0–100 的整数，下限不能大于上限，禁止 `0,0` |
| `--set-keyboard-backlight <Off\|Low\|High>` | 设置背光亮度 |
| `--set-keyboard-backlight-timeout <秒>` | 接受 0–65535 的整数秒数。`0` 表示常亮，超过 300 秒按 300 秒处理 |
| `--set-fn-lock <Multimedia\|FunctionKeys>` | 切换 F1–F12 快捷键模式 |
| `--set-power-unlock <true\|false\|Smart\|Performance\|Hunter>` | 设置性能模式并保存手动偏好（旧版 `true` / `false` 分别对应高能 / 智能） |
| `--set-noise-mode <Quiet\|Standard\|Noisy>` | 设置风扇噪音模式 |
| `--set-fan-level <档位>` | 设置 HNSDK 智能风扇档位（范围由本机 SDK 决定，通常为 0–4，0 为自动） |
| `--set-gpu-overclock <核心,显存>` | 设置 GPU 超频偏移（MHz，核心 0–200、显存 0–400，`0,0` 还原） |
| `--set-cpu-power-limits <PL1,PL2,Tau,TCC>` | 设置 CPU 功耗与温度限制（范围由本机 HunterCamp 配置决定） |
| `--set-performance-tuning <10项>` | 仅支持自定义模式的机型：按 HNSDK 顺序以逗号设置 10 项功耗/温度限值 |
| `--set-lid-open-power-on <true\|false>` | 开关开盖开机 |
| `--set-touchscreen-off <true\|false>` | `true` 禁用触摸屏，`false` 启用 |
| `--enable-diagnostic-policy` | 启用 Windows 诊断策略服务，用于修复电池报告导出 |
| `--install-privileged-tasks` | 为当前程序路径注册特权计划任务 |
| `--uninstall-privileged-tasks` | 移除特权计划任务（含旧版任务名） |
| `--export-drivers <存档.zip\|文件夹>` | 备份第三方驱动（zip 压缩包或新建文件夹） |
| `--import-drivers <存档.zip\|文件夹\|文件.inf>` | 导入并安装驱动 |

上表命令返回 `0` 表示成功，`1` 表示执行失败，`2` 表示参数无效或清理失败；`--remove-privileged-task` 在仍有硬件命令执行时返回 `3`。

以下参数供程序内部使用。

`--set-honor-services`, `--set-honor-security-sdk`, `--set-audio-profile`, `--set-microphone-scene`, `--apply-*`, `--read-sensors`, `--write-battery-report`, `--enable-diagnostic-policy`, `--remove-privileged-task`, `--run-pending-hardware-command`, `--gpu-mode-helper`, `--cpu-power-limits-helper`, `--probe-hnsdk`, `--probe-bios`, `--probe-touchpad`, `--probe-capabilities`, `--read-gpu-sensors`, `--restart-after`

只读探测辅助参数（`--probe-hnsdk`、`--probe-bios`、`--probe-touchpad`、`--probe-capabilities`、`--read-gpu-sensors`）由短时子进程执行并把 JSON 写到标准输出，用于自动检测能力且在正常使用中不常驻、不加载到主界面进程；可在故障排查时手动运行。

</details>

## 开发者与反馈

需要 Rust 工具链和 PowerShell 7。Windows GNU 工具链需在 `PATH` 中提供 WinLibs MinGW（`build.ps1` 会尝试加入 `~/.cargo/bin` 和 `~/.winlibs/mingw64/bin`）；也可以使用 MSVC 工具链并安装 Visual Studio Build Tools。界面是 `crates/honor-app/src/native/` 下的原生 Win32/GDI+ 代码，图标与版本资源由 `build.rs` 调用 `windres`（GNU）或 `rc.exe`（MSVC）嵌入，不需要 Node.js、npm 或前端构建步骤。

在仓库根目录运行：

```powershell
.\build.ps1
```

构建产物位于 `dist\HonorMagicBookHelper.exe`。也可直接运行 `cargo build --release -p honor-app`，产物位于 `target\release\HonorMagicBookHelper.exe`。GNU 与 MSVC 工具链均生成单个 exe，不需要 `WebView2Loader.dll` 或其它随附 DLL。运行 `.\verify.ps1` 会执行 `cargo test --workspace` 以及版本、原生面板资产、特权任务/CLI 契约等脚本检查。

代码分为 `honor-core`（无 Windows 依赖的协议、设置与状态）、`honor-platform`（Win32/WMI、特权任务、传感器与 `OemWMIEvent`）、`honor-devices`（显示、色彩管线、护眼、触控、钩子与壁纸）、`honor-audio`（音频后端）、`honor-net`（自更新与驱动目录）和 `honor-app`（后端、事件/后台服务、原生 Win32 托盘与 GDI+ 面板宿主）。

- **反馈机型兼容性 / 提 Issue**：欢迎提交 [Issue](https://github.com/nanji0710/Honor-Control/issues) 或 Pull Request。反馈新机型支持情况时，建议在面板「设置」页运行一次**硬件兼容性自检**并附上报告。
- 代码约定、架构规则与提交流程见 [`AGENTS.md`](AGENTS.md)。
- 版本历史见 [`RELEASE_NOTES.md`](RELEASE_NOTES.md)。

## 开源协议与致谢

本仓库采用 [MIT 协议](LICENSE)开源。本项目基于同样采用 [MIT 协议](https://github.com/Wintego/Honor-PC-Helper?tab=MIT-1-ov-file)的 [Wintego/Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper) 开发，上游的版权和许可声明保留在 [LICENSE](LICENSE) 中。

感谢 Wintego 开源的 [Honor-PC-Helper](https://github.com/Wintego/Honor-PC-Helper)，本项目的硬件接口与托盘框架来自上游，在此基础上继续迭代，陆续加入了控制面板以及更多显示、音频和快捷键功能。

本仓库不接受捐赠。如果这个工具让你可以卸载荣耀电脑管家，欢迎捐赠支持原作者：

[![Support the original author on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/wintego)

---

本项目与荣耀（HONOR）无关，未获其认可或支持。HONOR 与 MagicBook 为其各自所有者的商标。
