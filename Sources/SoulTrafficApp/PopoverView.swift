import SwiftUI
import SoulTrafficCore

struct PopoverActions {
    var quit: () -> Void = {}
    var toggleLogin: (Bool) -> Void = { _ in }
    var loginEnabled: () -> Bool = { false }
    var onModeChange: (ListMode) -> Void = { _ in }
}

struct PopoverView: View {
    @ObservedObject var model: LiveModel
    @ObservedObject var prefs: Preferences
    var actions = PopoverActions()
    var solidBackground = false

    private let rowHeight: CGFloat = 30
    private let colWidth: CGFloat = 70

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            header
            Group {
                if model.mode == .today {
                    HourBars(values: model.todayHours)
                } else {
                    Sparkline(down: model.downHistory, up: model.upHistory)
                }
            }
            .frame(height: 44)
            .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
            Picker("", selection: Binding(get: { model.mode }, set: { model.mode = $0; actions.onModeChange($0) })) {
                Text("实时").tag(ListMode.live)
                Text("今日").tag(ListMode.today)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            listHeader
            list
            footer
        }
        .padding(14)
        .frame(width: 360)
        .background(solidBackground ? Color(nsColor: .windowBackgroundColor) : Color.clear)
    }

    // MARK: 头部

    private var header: some View {
        HStack(alignment: .top, spacing: 12) {
            speedBlock(title: "下载", symbol: "arrow.down", color: .accentColor, parts: headerParts(down: true))
            speedBlock(title: "上传", symbol: "arrow.up", color: .orange, parts: headerParts(down: false))
        }
    }

    private func headerParts(down: Bool) -> (value: String, unit: String) {
        switch model.mode {
        case .live:
            return Format.speedParts(down ? model.total.down : model.total.up, unit: prefs.unit)
        case .today:
            return Format.sizeParts(Double(down ? model.todayDown : model.todayUp))
        }
    }

    private func speedBlock(title: String, symbol: String, color: Color, parts: (value: String, unit: String)) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Label(title, systemImage: symbol)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(color)
            HStack(alignment: .firstTextBaseline, spacing: 3) {
                Text(parts.value)
                    .font(.system(size: 28, weight: .semibold, design: .rounded))
                    .monospacedDigit()
                    .contentTransition(.numericText())
                Text(parts.unit)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: 列表

    private var listHeader: some View {
        HStack(spacing: 0) {
            Text(model.mode == .live ? "应用 · 前 10" : "今日 · 前 10")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(.secondary)
            Spacer()
            sortButton("下载", .down)
            sortButton("上传", .up)
        }
        .padding(.horizontal, 6)
        .padding(.trailing, 0)
    }

    private func sortButton(_ title: String, _ key: SortKey) -> some View {
        Button {
            withAnimation(.snappy(duration: 0.4)) { model.sort = key }
        } label: {
            Text(model.sort == key ? "\(title) ▾" : title)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(model.sort == key ? Color.primary : Color.secondary)
                .frame(width: colWidth, alignment: .trailing)
        }
        .buttonStyle(.plain)
    }

    private var list: some View {
        let rows = model.rows
        let mx = max(rows.map { model.sort == .down ? $0.down : $0.up }.max() ?? 1, 1)
        return ZStack(alignment: .top) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                AppRowView(
                    row: row,
                    ratio: (model.sort == .down ? row.down : row.up) / mx,
                    live: model.mode == .live,
                    unit: prefs.unit,
                    colWidth: colWidth
                )
                .offset(y: CGFloat(index) * rowHeight)
            }
            if rows.isEmpty {
                Text(emptyText)
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .padding(.top, 24)
            }
        }
        .frame(maxWidth: .infinity, minHeight: rowHeight * 10, maxHeight: rowHeight * 10, alignment: .top)
    }

    private var emptyText: String {
        if model.mode == .today { return model.todayError ?? "今日暂无记录" }
        return model.appSamplingOK ? "正在采集…" : "无法读取应用流量"
    }

    private var footerText: String {
        if model.isDemo { return "演示数据" }
        if model.storeError != nil { return "历史无法保存" }
        if model.mode == .live { return model.appSamplingOK ? "每秒刷新" : "无法读取应用流量" }
        return "今日 · 5 秒刷新，历史每分钟写入"
    }

    // MARK: 页脚

    private var footer: some View {
        HStack {
            Text(footerText)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
            Spacer()
            Menu {
                Picker("状态栏显示", selection: $prefs.statusStyle) {
                    ForEach(StatusStyle.allCases) { Text($0.title).tag($0) }
                }
                Picker("速度单位", selection: $prefs.unit) {
                    ForEach(SpeedUnit.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                Divider()
                Toggle("登录时启动", isOn: Binding(get: { actions.loginEnabled() }, set: { actions.toggleLogin($0) }))
                Divider()
                Button("退出灵魂流量") { actions.quit() }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .frame(width: 28)
        }
        .padding(.horizontal, 6)
    }
}

struct AppRowView: View {
    let row: RowItem
    let ratio: Double
    let live: Bool
    let unit: SpeedUnit
    let colWidth: CGFloat

    var body: some View {
        HStack(spacing: 8) {
            AppIconView(path: row.bundlePath, name: row.name)
            Text(row.name)
                .font(.system(size: 13))
                .lineLimit(1)
                .truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
                .layoutPriority(1)
            Text(text(row.down))
                .foregroundStyle(.primary)
                .frame(width: colWidth, alignment: .trailing)
            Text(text(row.up))
                .foregroundStyle(.secondary)
                .frame(width: colWidth, alignment: .trailing)
        }
        .font(.system(size: 12, weight: .medium))
        .monospacedDigit()
        .padding(.horizontal, 6)
        .frame(height: 28)
        // 比例条画在整行最底部一条细线上，不再整块盖住文字。
        .overlay(alignment: .bottomLeading) {
            GeometryReader { g in
                Capsule()
                    .fill(Color.accentColor.opacity(0.55))
                    .frame(width: max(2, (g.size.width - 12) * min(max(ratio, 0), 1)), height: 2)
                    .offset(x: 6, y: g.size.height - 2)
            }
        }
    }

    private func text(_ v: Double) -> String {
        if v < 1 { return "—" }
        return live ? Format.speed(v, unit: unit) : Format.size(v)
    }
}

/// 应用图标：有 .app 用系统图标，没有就画名字首字的圆角方块（颜色由名字决定，同名同色）。
struct AppIconView: View {
    let path: String?
    let name: String

    var body: some View {
        Group {
            if let path, let image = IconCache.shared.icon(for: path) {
                Image(nsImage: image).resizable()
            } else {
                RoundedRectangle(cornerRadius: 5, style: .continuous)
                    .fill(color)
                    .overlay(
                        Text(String(name.first ?? "·").uppercased())
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(.white)
                    )
            }
        }
        .frame(width: 20, height: 20)
    }

    /// 用名字的 UTF-8 字节和取色相，避免 hashValue 每次启动不同导致颜色跳变。
    private var color: Color {
        let sum = name.utf8.reduce(0) { ($0 &* 31 &+ Int($1)) & 0xFFFF }
        return Color(hue: Double(sum % 360) / 360, saturation: 0.45, brightness: 0.78)
    }
}

/// 今日 24 小时柱状图：一根柱一个小时，未到的小时不画。
struct HourBars: View {
    let values: [Double]

    var body: some View {
        Canvas { ctx, size in
            let mx = max(values.max() ?? 0, 1)
            let bw = size.width / CGFloat(max(values.count, 1))
            for (i, v) in values.enumerated() where v > 0 {
                let h = max(2, CGFloat(v / mx) * (size.height - 6))
                let r = CGRect(x: CGFloat(i) * bw + 1, y: size.height - h, width: bw - 2, height: h)
                ctx.fill(Path(roundedRect: r, cornerRadius: 1.5), with: .color(Color.accentColor.opacity(0.75)))
            }
        }
        .background(Color.primary.opacity(0.05))
    }
}

/// 近 60 秒曲线：下载为强调色加面积，上传为橙色线。
struct Sparkline: View {
    let down: [Double]
    let up: [Double]

    var body: some View {
        Canvas { ctx, size in
            let mx = max(1_000_000, (down + up).max() ?? 0)
            func points(_ a: [Double]) -> [CGPoint] {
                a.enumerated().map { i, v in
                    CGPoint(
                        x: size.width * CGFloat(i) / CGFloat(max(a.count - 1, 1)),
                        y: size.height - 2 - CGFloat(v / mx) * (size.height - 6)
                    )
                }
            }
            let d = points(down)
            let u = points(up)
            var area = Path()
            area.move(to: CGPoint(x: 0, y: size.height))
            for p in d { area.addLine(to: p) }
            area.addLine(to: CGPoint(x: size.width, y: size.height))
            area.closeSubpath()
            ctx.fill(area, with: .color(Color.accentColor.opacity(0.10)))
            var area2 = Path()
            area2.move(to: CGPoint(x: 0, y: size.height))
            for p in u { area2.addLine(to: p) }
            area2.addLine(to: CGPoint(x: size.width, y: size.height))
            area2.closeSubpath()
            ctx.fill(area2, with: .color(Color.orange.opacity(0.10)))
            var line = Path()
            line.addLines(d)
            ctx.stroke(line, with: .color(Color.accentColor), style: StrokeStyle(lineWidth: 1.6, lineJoin: .round))
            var line2 = Path()
            line2.addLines(u)
            ctx.stroke(line2, with: .color(Color.orange), style: StrokeStyle(lineWidth: 1.4, lineJoin: .round))
        }
        .background(Color.primary.opacity(0.05))
    }
}
