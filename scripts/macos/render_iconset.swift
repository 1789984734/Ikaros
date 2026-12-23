import AppKit

let source = URL(fileURLWithPath: CommandLine.arguments[1])
let output = URL(fileURLWithPath: CommandLine.arguments[2], isDirectory: true)
guard let image = NSBitmapImageRep(data: try Data(contentsOf: source))?.cgImage,
      image.width == 1024, image.height == 1024 else {
    fputs("图标主图必须是 1024×1024 像素的 PNG。\n", stderr)
    exit(1)
}

// 主图蓝色底板的实心区域，不包含透明留白和边缘的半透明像素。
let artwork = CGRect(x: 70, y: 84, width: 884, height: 856)

func renderIcon(pixels: Int) throws -> Data {
    let size = CGFloat(pixels)
    let canvas = CGRect(x: 0, y: 0, width: size, height: size)
    // 在 1024 画布上居中放置 824 的不透明圆角底板，避免系统再套一层灰底。
    let inset = (size * 100 / 1024).rounded()
    let tile = canvas.insetBy(dx: inset, dy: inset)
    let radius = tile.width * 0.225
    guard let bitmap = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
    ), let context = NSGraphicsContext(bitmapImageRep: bitmap)?.cgContext else {
        throw CocoaError(.fileWriteUnknown)
    }
    context.clear(canvas)
    context.addPath(CGPath(roundedRect: tile, cornerWidth: radius, cornerHeight: radius, transform: nil))
    context.clip()
    context.setFillColor(red: 0.03, green: 0.1, blue: 0.35, alpha: 1)
    context.fill(tile)
    context.interpolationQuality = .high
    context.translateBy(x: tile.minX, y: tile.minY)
    context.scaleBy(x: tile.width / artwork.width, y: tile.height / artwork.height)
    context.translateBy(x: -artwork.minX, y: -artwork.minY)
    context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    guard let png = bitmap.representation(using: .png, properties: [:]) else {
        throw CocoaError(.fileWriteUnknown)
    }
    return png
}

// 直接提供 16/32 像素图层时，macOS 会再次加灰底。小尺寸交给系统从 64 像素缩放。
for points in [32, 128, 256, 512] {
    for scale in [1, 2] where points * scale >= 64 {
        let suffix = scale == 2 ? "@2x" : ""
        let file = output.appendingPathComponent("icon_\(points)x\(points)\(suffix).png")
        try renderIcon(pixels: points * scale).write(to: file)
    }
}
