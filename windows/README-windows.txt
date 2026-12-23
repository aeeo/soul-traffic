灵魂流量（SoulTraffic）Windows x64 预览版
==========================================

系统要求：Windows 10 1903 及以上 / Windows 11，x64；需要 Microsoft Edge WebView2 运行时
（Windows 11 自带；Windows 10 一般已随 Edge 安装，若缺失请从 Microsoft 官网安装）。
若缺少 WebView2 Runtime，SoulTraffic.exe 无法启动；包内不附带 WebView2 运行库。
本包未做代码签名、未公证；首次运行可能被 SmartScreen 提示，请选择「更多信息 → 仍要运行」。

文件
----
SoulTraffic.exe              托盘应用（面板、小浮窗、设置）
soul-traffic-cli.exe         命令行：status / live / today / hours / selftest / service
soul-traffic-service.exe     Windows 服务 helper：采集各进程流量（ETW，仅服务账户可启用）

运行
----
1. 双击 SoulTraffic.exe。正常启动后常驻托盘，并显示小浮窗（可在设置里隐藏，或从托盘菜单重新打开）。
2. 左键托盘图标打开/关闭面板；右键菜单有「打开/关闭面板」「显示/隐藏浮窗」「服务状态与设置」「退出」。
3. 面板里可看当前上下行、近 60 秒曲线、前 10 应用（实时/今日、按下载/上传排序）、今日各小时柱状图、
   速度单位（MB/s 或 Mbps）、服务状态、开机自启、浮窗显隐与退出。
4. 整机速度不需要服务；各应用的实时速度需要安装一次 Windows 流量服务。

验收/演示
---------
  SoulTraffic.exe --demo --show-panel
使用假数据并直接显示面板，不读取系统、不写数据库、不连接服务；界面右下角标注「演示模式」。
  SoulTraffic.exe --show-panel
用真实整机数据并直接显示面板；未安装服务时应用排行会明确显示「无法读取应用流量」。

安装/卸载流量服务（会弹一次 UAC 管理员确认）
------------------------------------------
在解压目录打开 PowerShell 或终端：

  .\soul-traffic-cli.exe service install     安装或更新服务并启动（弹一次 UAC）
  .\soul-traffic-cli.exe service status      查看服务与管道状态（无需管理员）
  .\soul-traffic-cli.exe service uninstall   卸载服务（弹一次 UAC；保留历史数据库）

也可以在面板「设置 → Windows 流量服务」里点「安装服务」或「卸载服务」，效果相同。
服务以 NT AUTHORITY\LocalService 运行，程序安装到 C:\Program Files\SoulTraffic\，
开机自动启动；卸载时停止并删除服务、清理程序目录与 ETW 会话。应用本身不提权。
请从普通用户启动 SoulTraffic 与 CLI；不要以管理员身份直接启动它们。以管理员身份
直接启动时，服务命令的结果文案可能退回通用文案（安装/卸载操作本身仍会执行）。

命令行
------
  .\soul-traffic-cli.exe status [--json]
  .\soul-traffic-cli.exe live [--seconds 3] [--top 10] [--json]
  .\soul-traffic-cli.exe today [--top 10] [--json]
  .\soul-traffic-cli.exe hours [--json]
  .\soul-traffic-cli.exe selftest [--json]

退出码：0 成功；1 没有数据或失败；2 应用级采样不可用（live）；64 用法错误。
没有安装或没有运行服务时，live 会以退出码 2 结束，不会把应用级不可用显示成 0 流量。

数据与隐私
----------
- 历史数据库：%LOCALAPPDATA%\SoulTraffic\data.sqlite（保留 30 天）；偏好：%LOCALAPPDATA%\SoulTraffic\config.json。
- 可用环境变量 SOUL_TRAFFIC_HOME 覆盖数据目录（测试用）。
- 只统计字节数：不读取传输内容，不统计域名，不联网、不上传、无账号。
- 服务只订阅 Microsoft-Windows-Kernel-Network 的 8 个字节计数事件；过滤 PID ≤ 4、size = 0 与回环地址
  （127.0.0.0/8、::1、::ffff:127.0.0.0/104）；只返回与管道客户端同一 Windows 会话的进程。
- 命名管道 \\.\pipe\SoulTraffic.Traffic 只允许 SYSTEM、LOCAL SERVICE（服务自身）、管理员与安装时记录的用户 SID 访问，并拒绝远程客户端。
- 应用标识不含用户名（C:\Users\<name>\ 写成 ~\）；其他 exe 路径会作为本机历史数据库里的应用 id 保存（界面只显示应用名、不上传）；系统进程与未知 PID 不伪造应用名。
- 开机自启只在用户打开开关时写当前用户注册表 HKCU\Software\Microsoft\Windows\CurrentVersion\Run。

已知限制（M1）
--------------
- 只提供托盘小面板，不含完整主窗口、额度、预测、异常提示、导出与 MCP。
- 未安装/未运行服务时只有整机速度与整机历史；应用排行显示「无法读取应用流量」。
- 服务累计计数从服务第一次看见进程开始；应用首次看到进程只建基线，服务重启会重建基线。
- 回环流量不计入应用统计；短命进程与空闲采样间隔内退出的进程可能少记最后一段流量。
- 系统代理（例如 verge-mihomo.exe）接管下载时，ETW 会把字节计入代理进程，而不是实际下载的应用；直连归因未单独实测。
- 多用户真实卸载、UAC 取消与真实符号链接攻击尚未真机验收。
- 小时桶按 UTC 整点对齐（半小时时区「今日」会差半小时）；历史只在应用运行时写入。
- 本预览包仅 x64、未签名，没有自动更新；不支持 ARM64、Linux、Android。

许可
----
本程序以 GNU AGPL v3.0 only（AGPL-3.0-only）发布，见 LICENSE。
Windows 服务设计参考了 zoefix/agent-speed（MIT License），见 NOTICE.txt。
