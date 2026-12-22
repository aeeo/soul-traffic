# SoulTraffic · 灵魂流量

下载突然变慢？点开菜单栏，查看过去一分钟的网速，再按上传或下载找出正在用网的应用。

**macOS 14+** · [AGPL-3.0-only](LICENSE) · [灵魂软件工厂](https://soul.wamodel.com/)

[下载预览版](https://github.com/aeeo/soul-traffic/releases/latest) · [在线体验](https://soul.wamodel.com/traffic/) · [从源码构建](#从源码构建) · [提交需求](mailto:hearhear@foxmail.com)

[![SoulTraffic 网页交互演示（示例数据）](docs/demo.gif)](https://soul.wamodel.com/traffic/)

*网页交互演示，使用示例数据。点击图片可以亲自试用。*

## 能做什么

- **菜单栏实时网速**：分别显示整机的上传与下载速度，每秒更新；可切到仅下载或仅图标，单位可选 MB/s 或 Mbps。
- **最近 60 秒**：看实时曲线与用量最高的 10 个应用，按上传或下载排序。
- **今日用量**：按应用查看累计用量。应用运行时每分钟写入本机历史，保留 30 天。
- **本地统计**：只统计字节数，不读取传输内容，不拦截或限制连接。

## 安装

到 [Releases](https://github.com/aeeo/soul-traffic/releases/latest) 下载 `SoulTraffic-<版本>.zip` 或 `.dmg`（arm64 + x86_64），解压或打开后把应用拖进「应用程序」。要求 macOS 14 或更高版本。

预览包是 ad-hoc 签名、未公证的：首次打开会被 Gatekeeper 拦下，需要到「系统设置 → 隐私与安全性」点「仍要打开」，或在 Finder 里右键 App →「打开」→「仍要打开」。升级后可能需要重新授权。

发布页同时提供 `SHA256SUMS`；下载后可在文件所在目录运行 `shasum -a 256 -c SHA256SUMS --ignore-missing` 校验。

## 第一次使用

安装后点开菜单栏的 SoulTraffic 图标：

- **菜单栏**　上下两行显示整机上传与下载速度，每秒更新。
- **实时**　查看最近 60 秒的曲线和用量最高的 10 个应用。
- **今日**　按应用查看累计用量。历史只在应用运行时收集，在本机保留 30 天。

应用排行依赖系统的 `nettop`；它不可用时，整机速度仍可显示。采样结果适合排查流量变化，不适合作为计费依据。


## 权限与隐私

- 不需要辅助功能或屏幕录制权限。
- 历史数据库在 `~/Library/Application Support/SoulTraffic/data.sqlite`。
- 应用不联网、不上传数据、不收集遥测；不读取传输内容，也不拦截或限制连接。

## 从源码构建

需要 macOS 14 或更高版本、支持 Swift 6 的 Xcode 或 Command Line Tools、Node.js 24。以下命令从克隆仓库开始，在 Mac 上生成本机架构的应用。

```bash
git clone https://github.com/aeeo/soul-traffic.git
cd soul-traffic
swift test
bash scripts/build-app.sh
open build/SoulTraffic.app
```

构建脚本会在本机签名。找不到本地签名身份时使用 ad-hoc 签名，重新构建后可能需要重新授权。

## 命令行

以下命令从源码仓库运行：

```bash
swift run soul-traffic status --json          # 版本、数据库与采集能力
swift run soul-traffic live --seconds 3 --top 10
swift run soul-traffic today --top 10
swift run soul-traffic hours --json
swift run soul-traffic selftest --json
```

`swift run soul-traffic help` 查看全部用法。

## 反馈与许可

欢迎把使用场景和想要的功能发到 [hearhear@foxmail.com](mailto:hearhear@foxmail.com)，我们会在当天答复。提交问题时请注明 macOS 版本，并移除日志中的个人信息。

本项目以 [GNU AGPL v3.0 only](LICENSE)（`AGPL-3.0-only`）发布。Copyright © 2026 aeeo。
