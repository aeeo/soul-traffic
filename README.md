# SoulTraffic · 灵魂流量

下载突然变慢？点开托盘或菜单栏，查看过去一分钟的网速，再按上传或下载找出正在用网的应用。

**macOS 14+ · Windows 10/11 x64** · [AGPL-3.0-only](LICENSE) · [灵魂软件工厂](https://soul.wamodel.com/)

[下载预览版](https://github.com/aeeo/soul-traffic/releases/latest) · [在线体验](https://soul.wamodel.com/traffic/) · [从源码构建](#从源码构建) · [提交需求](mailto:hearhear@foxmail.com)

[![SoulTraffic 网页交互演示（示例数据）](docs/demo.gif)](https://soul.wamodel.com/traffic/)

*网页交互演示，使用示例数据。点击图片可以亲自试用。*

## 能做什么

- **实时网速**：macOS 在菜单栏显示上下行速度；Windows 在托盘 tooltip 和可拖动的小浮窗里显示上下行两行速度。每秒更新，单位可选 MB/s 或 Mbps。
- **最近 60 秒**：看实时曲线与用量最高的 10 个应用，按上传或下载排序。
- **今日用量**：按应用查看累计用量，以及今日各小时柱状图。应用运行时每分钟写入本机历史，保留 30 天。
- **本地统计**：只统计字节数，不读取传输内容，不拦截或限制连接，也不联网。
- **Windows 应用排行需要一次性安装流量服务**：整机速度与整机历史不需要服务；没有服务时应用排行显示「无法读取应用流量」，不会显示成 0。

两个平台使用各自的原生实现：macOS 由设计者维护 Swift（AppKit + SwiftUI）界面；Windows 版是 Tauri 2 + Rust（`windows/` 目录），托盘、浮窗与面板都在本地渲染，没有网页构建链。

## 安装

### macOS

到 [Releases](https://github.com/aeeo/soul-traffic/releases/latest) 下载 `SoulTraffic-<版本>.zip` 或 `.dmg`（arm64 + x86_64），解压或打开后把应用拖进「应用程序」。要求 macOS 14 或更高版本。

预览包是 ad-hoc 签名、未公证的：首次打开会被 Gatekeeper 拦下，需要到「系统设置 → 隐私与安全性」点「仍要打开」，或在 Finder 里右键 App →「打开」→「仍要打开」。升级后可能需要重新授权。

### Windows

到 [Releases](https://github.com/aeeo/soul-traffic/releases/latest) 下载 `SoulTraffic-<版本>-windows-x64.zip`，解压到一个文件夹后双击 `SoulTraffic.exe`。要求 Windows 10 1903 及以上 / Windows 11，x64；需要 Microsoft Edge WebView2 运行时（Windows 11 自带，Windows 10 通常已随 Edge 安装，**缺少 WebView2 Runtime 时 `SoulTraffic.exe` 无法启动**，请先从 Microsoft 官网安装）。包内不附带 WebView2 运行库。

预览包**未签名、未公证、仅 x64**：首次运行可能被 SmartScreen 拦下，点「更多信息 → 仍要运行」。没有自动更新，也没有 MSI 安装器。

Windows 应用级流量需要安装一次流量服务（以 `NT AUTHORITY\LocalService` 运行，会弹一次 UAC 管理员确认；应用本身不提权）：

```powershell
.\soul-traffic-cli.exe service install      # 安装或更新服务并启动（弹一次 UAC）
.\soul-traffic-cli.exe service status       # 查看服务、管道与 ETW 状态（无需管理员）
.\soul-traffic-cli.exe service uninstall    # 卸载服务（弹一次 UAC；保留历史数据库）
```

也可以在面板「设置 → Windows 流量服务」里点「安装服务」/「卸载服务」，效果相同。服务程序会复制到 `C:\Program Files\SoulTraffic\`，开机自动启动；卸载时停止并删除服务、清理程序目录、注册表项和 ETW 会话，历史数据库不动。

发布页同时提供 `SHA256SUMS-windows-x64`；在 zip 所在目录用 PowerShell 校验：

```powershell
(Get-FileHash .\SoulTraffic-<版本>-windows-x64.zip -Algorithm SHA256).Hash
Get-Content .\SHA256SUMS-windows-x64
```

macOS 的 `SHA256SUMS` 可在下载目录运行 `shasum -a 256 -c SHA256SUMS --ignore-missing` 校验。

## 第一次使用

### macOS

安装后点开菜单栏的 SoulTraffic 图标：

- **菜单栏**　上下两行显示整机上传与下载速度，每秒更新。
- **实时**　查看最近 60 秒的曲线和用量最高的 10 个应用。
- **今日**　按应用查看累计用量。历史只在应用运行时收集，在本机保留 30 天。

应用排行依赖系统的 `nettop`；它不可用时，整机速度仍可显示。采样结果适合排查流量变化，不适合作为计费依据。

### Windows

运行 `SoulTraffic.exe` 后：

- **托盘**　常驻通知区；鼠标悬停 tooltip 显示当前上下行速度。左键打开/关闭面板，右键菜单有「打开/关闭面板」「显示/隐藏浮窗」「服务状态与设置」「退出」。
- **小浮窗**　置顶、不抢焦点、可拖动、可关闭，显示上下行两行数值与单位；位置和显隐写入偏好，重启恢复。可从托盘菜单重新打开。
- **面板**　当前上下行、近 60 秒曲线、前 10 应用、实时/今日切换、下载/上传排序、今日各小时柱状图、速度单位、服务状态与安装入口、开机自启、浮窗显隐和退出。点击外部或再点托盘收起。
- **应用排行**　来自 Windows 流量服务：未安装/未运行时显示「无法读取应用流量」并给出设置入口；整机速度与整机历史继续工作。

验收/截图时可以直接用启动参数（不依赖已安装的服务）：

```powershell
.\SoulTraffic.exe --demo --show-panel   # 假数据并直接显示面板；不读系统、不写数据库
.\SoulTraffic.exe --show-panel          # 真实整机数据并直接显示面板
```

正常不带参数启动仍是托盘常驻 + 浮窗（按偏好显示）。

## 权限与隐私

### 两个平台

- 不读取传输内容，不统计域名，不拦截或限制连接；不联网、不上传数据、不收集遥测、无账号。
- 只统计字节数；采样结果适合排查流量变化，不适合作为计费依据。

### macOS

- 不需要辅助功能或屏幕录制权限。
- 历史数据库在 `~/Library/Application Support/SoulTraffic/data.sqlite`。
- 开机自启只在用户拨开关时注册登录项（`SMAppService`）。

### Windows

- 应用本身不申请管理员权限；只有用户显式点击安装/卸载/启动服务时，才会通过系统的 UAC 弹窗拉起 helper（helper 校验管理员权限后把自身复制到 `C:\Program Files\SoulTraffic\`）。
- 服务账户是 `NT AUTHORITY\LocalService`，只订阅 `Microsoft-Windows-Kernel-Network` 的 8 个字节计数事件（TCP/UDP v4/v6 的 send/recv），不读取包内容、地址或域名。地址只在事件回调里用于判断回环并随即丢弃。
- 过滤 PID ≤ 4、size = 0、回环地址（127.0.0.0/8、`::1`、`::ffff:127.0.0.0/104`）；只返回与管道客户端同一 Windows 会话的进程。回环流量不双计。
- 本机命名管道 `\\.\pipe\SoulTraffic.Traffic`：拒绝远程客户端，DACL 只允许 SYSTEM、LOCAL SERVICE（服务自身，用于创建后续管道实例）、管理员与安装时记录的用户 SID；服务同时按管道客户端 session id 过滤快照。安装/卸载需要管理员，普通用户不能改服务配置。
- 数据在 `%LOCALAPPDATA%\SoulTraffic\data.sqlite`，偏好在 `%LOCALAPPDATA%\SoulTraffic\config.json`；可用环境变量 `SOUL_TRAFFIC_HOME` 覆盖数据目录（测试用）。
- 应用标识会去除用户名：`C:\Users\<name>\...` 写成 `~\...`；其他 exe 路径（如 `C:\Program Files\...`）会作为本机历史数据库里的应用 id 保存。界面只显示应用名、不上传；允许的本机管道客户端也能拿到进程路径。系统进程与未知 PID 不伪造应用名。当前版本不显示真实应用图标。
- 开机自启只在用户打开开关时写当前用户注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，不需要管理员。
- Windows 服务没有实现用户白名单之外的额外 ETW 会话描述符收紧；ETW 会话 GUID 固定，命名管道与快照按允许 SID/session 限制。详见 `windows/README-windows.txt` 与 `windows/NOTICE.txt`。

## 从源码构建

### macOS

需要 macOS 14 或更高版本、支持 Swift 6 的 Xcode 或 Command Line Tools、Node.js 24。以下命令从克隆仓库开始，在 Mac 上生成本机架构的应用。

```bash
git clone https://github.com/aeeo/soul-traffic.git
cd soul-traffic
swift test
bash scripts/build-app.sh
open build/SoulTraffic.app
```

构建脚本会在本机签名。找不到本地签名身份时使用 ad-hoc 签名，重新构建后可能需要重新授权。

### Windows

需要 Windows 10 1903+ / Windows 11 x64、Rust 1.92 或更新（MSVC 工具链；`windows/Cargo.toml` 的 `rust-version = "1.92"`，CI 固定在 1.92.0 验证最低版本）、Visual Studio Build Tools（MSVC）、Node.js 24 和 WebView2 运行时（Windows 10 需要预先安装）。以下命令从克隆仓库开始：

```powershell
git clone https://github.com/aeeo/soul-traffic.git
cd soul-traffic
cargo test --locked --manifest-path windows/Cargo.toml
node scripts/package-windows.mjs
.\build\windows-x64\SoulTraffic.exe
```

`scripts/package-windows.mjs` 会校验版本号（唯一事实源是 `Sources/SoulTrafficCore/Version.swift`，并与 `windows/Cargo.toml`、`windows/app/tauri.conf.json` 一致），构建 `windows/` 下的四个 crate（core / cli / service / app），组装 `build/windows-x64/`（`SoulTraffic.exe`、`soul-traffic-cli.exe`、`soul-traffic-service.exe`、`README.txt`、`LICENSE`、`NOTICE.txt`），并产出 `dist/SoulTraffic-<版本>-windows-x64.zip` 与 `dist/SHA256SUMS-windows-x64`。产物未签名、仅 x64。

Windows 代码结构：

```
windows/core       历史存储、整机/应用级采集、ETW 解析、服务协议、安装辅助
windows/cli        soul-traffic-cli.exe
windows/service    soul-traffic-service.exe（LocalService）
windows/app        SoulTraffic.exe（Tauri 2 + Rust）
windows/app/web    本地 HTML/CSS/JS（无 npm 构建链）
```

macOS 的 `Package.swift` 与 Windows 的 Cargo workspace 互相独立；macOS 代码与打包脚本保持原样。

## 命令行

### macOS

以下命令从源码仓库运行：

```bash
swift run soul-traffic status --json          # 版本、数据库与采集能力
swift run soul-traffic live --seconds 3 --top 10
swift run soul-traffic today --top 10
swift run soul-traffic hours --json
swift run soul-traffic selftest --json
```

`swift run soul-traffic help` 查看全部用法。

### Windows

解压目录中运行（或从 `windows/target/release/` 运行同名的 exe）：

```powershell
.\soul-traffic-cli.exe status --json                 # 整机采集、服务/ETW、数据库状态
.\soul-traffic-cli.exe live --seconds 3 --top 10     # 连续采样，列出前 10 应用
.\soul-traffic-cli.exe today --top 10
.\soul-traffic-cli.exe hours --json
.\soul-traffic-cli.exe selftest --json               # 临时数据库与命名管道往返自检
.\soul-traffic-cli.exe service status                # 服务状态（无需管理员）
.\soul-traffic-cli.exe service install|uninstall|start  # 会弹一次 UAC
```

`--json` 报告都带 `version: 1`。退出码：0 成功；1 没有数据或失败；2 应用级采样不可用；64 用法错误。没有安装/没有运行服务时，`live` 以退出码 2 结束，`appSamplingOK` 为 `false`，不会把应用级不可用显示成 0；`status` 分别报告整机采集、服务/管道/ETW 与数据库状态。

## Windows 服务验收（需要管理员）

维护者已在 2026-12-23 的 Windows 11 x64 上完成真实 UAC 验收：从普通用户启动 `soul-traffic-cli.exe service install` 并确认一次 UAC 后，`SoulTrafficService` 运行、`pipeOk=true`、`etwOk=true`；真实下载期间 `live --json` 返回 `appSamplingOK=true`（本机系统代理接管下载，ETW 把字节归到 `verge-mihomo.exe`，约 8.76 MB；直连归因本轮未单独实测）；非 demo GUI 显示「服务运行中」与真实应用排行；`service uninstall` 再确认一次 UAC 后 SCM 服务、`C:\Program Files\SoulTraffic`、`HKLM\SOFTWARE\SoulTraffic` 均清理且无残留进程。GUI 与 live 采样使用临时 `SOUL_TRAFFIC_HOME`；默认路径的 `status` 查询打开过（并可能创建了）`%LOCALAPPDATA%\SoulTraffic\data.sqlite`，卸载不删除历史数据库。多用户真实卸载、以管理员身份启动 CLI/GUI、UAC 取消与真实符号链接仍未在真机覆盖。

下方脚本可用于可重复的管理员核对；默认执行需要管理员会话（`-PlanOnly` 不需要），并且要在能找到 `curl.exe` 的机器上运行：

```powershell
# 在“以管理员身份运行”的 PowerShell 中
powershell -ExecutionPolicy Bypass -File .\scripts\verify-windows-elevated.ps1
```

脚本会安装服务、查看 `sc query/qc/sdshow SoulTrafficService`，并断言服务账户为 `LocalService`、服务 DACL 包含 SYSTEM/管理员/允许用户 SID、`C:\Program Files\SoulTraffic\` 与注册表状态；用 `soul-traffic-cli status --json` 读取管道 hello 并确认 `etwOk`；用 `curl.exe` 做一段限速、限时的较长下载（默认 `--limit-rate 512k --max-time 12`，`live --seconds 20` 覆盖下载窗口），断言 curl 进程的 `bytesDown` 与下载文件大小在 60–140% 内。缺少 `curl.exe`、下载失败、`live` 非 0、找不到 curl 进程或 ETW 字节对照未通过都会记为失败（不会跳过仍显示 ALL CHECKS PASSED）。最后卸载并检查服务、程序目录、ETW 会话已清理且历史数据库保留。加 `-PlanOnly` 只打印步骤，不做修改；加 `-KeepService` 可在测试后保留服务。也可以从普通用户终端手动执行 `.\soul-traffic-cli.exe service install`，由 CLI 触发一次 UAC。

脚本针对 `curl.exe` 的字节断言不适用于系统代理接管下载的环境（这时应看代理进程）；`--max-time 12` 也只是在限速下载中途取一段，不是完整文件校验。以管理员身份直接启动 CLI/GUI 时，helper 写回的结果文件属主会是 `BUILTIN\Administrators`，属主校验会拒绝写入并回退到退出码文案（服务操作仍会执行）；请以普通用户启动，由 GUI/CLI 自己触发一次 UAC。

## 已知限制

### macOS

见上文「第一次使用」与仓库历史；`nettop` 不可用或卡住时应用排行不可用，整机速度仍有读数。窗口在两次采样之间退出、已关闭连接的字节回退会少记，验收时用已知大小的下载对照。

### Windows

- 本轮是 M1 功能对齐：只有托盘、小浮窗与小面板；不含完整主窗口、额度、预测、异常提示、导出、MCP、MSI、代码签名、自动更新、ARM64、Linux/Android。
- 服务未安装/未运行时，应用级实时排行不可用，整机速度与整机历史仍正常；服务启动失败时仍能响应 `hello`（`etwOk=false`），界面显示「无法读取应用流量」。
- 应用级累计计数从服务第一次看见进程开始；应用首次看到进程只建基线（采样开始后新启动的进程首次整段计入一次），服务重启后重建基线。进程在两次采样之间退出、空闲采样间隔内退出的进程可能漏掉最后一段。
- 回环流量不计入应用统计；短命进程（如 `curl`）可能只被部分记到。
- 历史小时桶按 UTC 整点对齐，半小时时区「今日」会差半小时；「今日」把内存未落库增量并入数据库读数；写库失败时整批保留重试并显示「历史无法保存」。
- 系统代理（如 `verge-mihomo.exe`）接管下载时，ETW 会把字节归到代理进程，而不是实际下载的应用；直连时按进程归因是设计预期，本轮未单独实测。
- 以管理员身份直接启动 GUI/CLI 时，结果文件属主校验会拒绝 helper 回传并退回退出码文案（安装/卸载仍执行，多用户卸载提示可能不准确）；从普通用户启动时由 GUI/CLI 触发一次 UAC，属正常路径。
- 多用户真实卸载、以管理员身份启动 GUI/CLI、UAC 取消和真实符号链接攻击尚未在真机验收；多用户卸载与结果文件校验有单测，UAC 取消没有单测，符号链接只有合成校验。
- 未签名、仅 x64，Windows 10 1903+ / Windows 11；不支持 ARM64。
- 不随包附带 WebView2 Runtime：Windows 11 通常自带；Windows 10 若缺少则 `SoulTraffic.exe` 无法启动，需先从 Microsoft 官网安装 WebView2 Runtime。

## 反馈与许可

欢迎把使用场景和想要的功能发到 [hearhear@foxmail.com](mailto:hearhear@foxmail.com)，我们会在当天答复。提交问题时请注明 macOS 或 Windows 版本，并移除日志中的个人信息。

本项目以 [GNU AGPL v3.0 only](LICENSE)（`AGPL-3.0-only`）发布。Copyright © 2026 aeeo。
