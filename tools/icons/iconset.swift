// 旧式 ICNS 没有分层模板。仅在打包时为直角输入施加展示轮廓。
import AppKit

let directory = URL(fileURLWithPath: CommandLine.arguments[1])
let master = URL(fileURLWithPath: CommandLine.arguments[2])
for base in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let pixels = base * scale
        let size = CGFloat(pixels)
        let source = pixels > 64 ? master : master.deletingLastPathComponent()
            .appendingPathComponent("AppIcon-\(pixels).png")
        guard let image = NSImage(contentsOf: source),
              let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels,
                  pixelsHigh: pixels, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                  isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
              let context = NSGraphicsContext(bitmapImageRep: bitmap)
        else { fatalError("无法读取或渲染图标 \(source.path)") }
        let rect = NSRect(x: 0, y: 0, width: size, height: size)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        context.imageInterpolation = .high
        NSBezierPath(roundedRect: rect, xRadius: size / 4, yRadius: size / 4).addClip()
        image.draw(in: rect)
        NSGraphicsContext.restoreGraphicsState()
        let suffix = scale == 2 ? "@2x" : ""
        let target = directory.appendingPathComponent("icon_\(base)x\(base)\(suffix).png")
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
            fatalError("无法编码图标 \(target.path)")
        }
        try png.write(to: target)
    }
}
