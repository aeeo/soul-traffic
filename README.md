# SoulTraffic · 灵魂流量

下载突然变慢？点开菜单栏，查看过去一分钟的网速，再按上传或下载找出正在用网的应用。

**macOS 14+** · [AGPL-3.0-only](LICENSE) · [灵魂软件工厂](https://soul.wamodel.com/)

[下载预览版](https://github.com/aeeo/soul-traffic/releases/latest) · [从源码构建](#从源码构建) · [在线体验](https://soul.wamodel.com/#traffic) · [提交需求](mailto:hearhear@foxmail.com)

[![SoulTraffic 网页交互演示（示例数据）](docs/demo.gif)](https://soul.wamodel.com/#traffic)

*动图取自网页演示，使用示例数据。点击图片可以亲自试用。*

## 安装

到 [Releases](https://github.com/aeeo/soul-traffic/releases/latest) 下载 `SoulTraffic-<版本>.zip` 或 `.dmg`（arm64 + x86_64），解压或打开后把应用拖进「应用程序」。

预览包是 ad-hoc 签名、未公证的：首次打开会被 Gatekeeper 拦下，需要到「系统设置 → 隐私与安全性」点「仍要打开」，或在 Finder 里右键 App →「打开」→「仍要打开」。升级后可能需要重新授权。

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

## 从实时速度看到当天用量

- **菜单栏**　上下两行显示整机上传与下载速度，每秒更新。
- **实时**　查看最近 60 秒的曲线和用量最高的 10 个应用。
- **今日**　按应用查看累计用量。历史只在应用运行时收集，在本机保留 30 天。

应用统计字节数，不读取传输内容，不拦截或限制连接。应用排行依赖系统的 `nettop`，它不可用时，整机速度仍可显示。采样结果适合排查流量变化，不适合作为计费依据。

```bash
swift run soul-traffic status --json
swift run soul-traffic today
```

## 反馈与许可

欢迎把使用场景和想要的功能发到 [hearhear@foxmail.com](mailto:hearhear@foxmail.com)，我们会在当天答复。提交问题时请注明 macOS 版本，并移除日志中的个人信息。

本项目以 [GNU AGPL v3.0 only](LICENSE)（`AGPL-3.0-only`）发布。Copyright © 2026 aeeo。
