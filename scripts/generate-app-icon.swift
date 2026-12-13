#!/usr/bin/env swift
import AppKit
import Foundation

guard CommandLine.arguments.count == 2 else {
    fputs("usage: generate-app-icon.swift <output.xcassets>\n", stderr)
    exit(1)
}

let catalog = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let outputDir = catalog.appendingPathComponent("AppIcon.appiconset", isDirectory: true)
try FileManager.default.createDirectory(at: outputDir, withIntermediateDirectories: true)

let specs: [(points: Int, scale: Int)] = [
    (16, 1), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2), (256, 1), (256, 2), (512, 1),
]

func renderIcon(pixels: Int) -> Data? {
    guard let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: pixels,
        pixelsHigh: pixels,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .deviceRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ) else {
        return nil
    }
    rep.size = NSSize(width: pixels, height: pixels)

    guard let ctx = NSGraphicsContext(bitmapImageRep: rep) else {
        return nil
    }
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = ctx
    let cg = ctx.cgContext

    let s = CGFloat(pixels)
    let inset = s * 0.098
    let tile = CGRect(x: inset, y: inset, width: s - inset * 2, height: s - inset * 2)
    let corner = tile.width * 0.225
    let squircle = CGPath(roundedRect: tile, cornerWidth: corner, cornerHeight: corner, transform: nil)

    // Soft outer macOS icon shadow
    cg.saveGState()
    cg.setShadow(
        offset: CGSize(width: 0, height: -s * 0.022),
        blur: s * 0.045,
        color: CGColor(red: 0, green: 0, blue: 0, alpha: 0.26)
    )
    cg.addPath(squircle)
    cg.setFillColor(CGColor(red: 1.0, green: 0.42, blue: 0.14, alpha: 1.0))
    cg.fillPath()
    cg.restoreGState()

    // Gradient fill inside clipped squircle
    cg.saveGState()
    cg.addPath(squircle)
    cg.clip()

    let colorSpace = CGColorSpaceCreateDeviceRGB()
    let gradientColors = [
        CGColor(red: 1.00, green: 0.61, blue: 0.22, alpha: 1.0),
        CGColor(red: 1.00, green: 0.37, blue: 0.13, alpha: 1.0),
        CGColor(red: 0.85, green: 0.17, blue: 0.09, alpha: 1.0),
    ] as CFArray
    if let gradient = CGGradient(colorsSpace: colorSpace, colors: gradientColors, locations: [0.0, 0.52, 1.0]) {
        cg.drawLinearGradient(
            gradient,
            start: CGPoint(x: tile.minX, y: tile.maxY),
            end: CGPoint(x: tile.maxX, y: tile.minY),
            options: []
        )
    }

    // Subtle upper glass specular highlight
    let sheenCenter = CGPoint(x: tile.midX, y: tile.maxY + tile.height * 0.12)
    let sheenColors = [
        CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.26),
        CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.0),
    ] as CFArray
    if let sheen = CGGradient(colorsSpace: colorSpace, colors: sheenColors, locations: [0.0, 1.0]) {
        cg.drawRadialGradient(
            sheen,
            startCenter: sheenCenter,
            startRadius: 0,
            endCenter: sheenCenter,
            endRadius: tile.width * 0.72,
            options: []
        )
    }

    // Subtle inner rim highlight
    cg.addPath(squircle)
    cg.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.28))
    cg.setLineWidth(max(1.0, s * 0.014))
    cg.strokePath()

    // Subtle background signal arcs in bottom-right
    cg.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.16))
    cg.setLineCap(.round)
    cg.setLineWidth(max(1.0, s * 0.024))
    for factor in [0.22, 0.35] {
        let arcPath = CGMutablePath()
        arcPath.addArc(
            center: CGPoint(x: tile.maxX - tile.width * 0.12, y: tile.minY + tile.height * 0.12),
            radius: tile.width * factor,
            startAngle: .pi * 0.55,
            endAngle: .pi * 0.95,
            clockwise: false
        )
        cg.addPath(arcPath)
        cg.strokePath()
    }

    // Centered crisp white bidirectional transfer arrows
    cg.saveGState()
    cg.setShadow(
        offset: CGSize(width: 0, height: -s * 0.012),
        blur: s * 0.025,
        color: CGColor(red: 0.45, green: 0.05, blue: 0.0, alpha: 0.28)
    )
    cg.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.98))
    cg.setLineCap(.round)
    cg.setLineJoin(.round)
    cg.setLineWidth(max(1.8, tile.width * 0.088))

    let leftX = tile.minX + tile.width * 0.24
    let rightX = tile.maxX - tile.width * 0.24
    let upperY = tile.midY + tile.height * 0.145
    let lowerY = tile.midY - tile.height * 0.145
    let headW = tile.width * 0.145
    let headH = tile.height * 0.125

    // Upper arrow ->
    cg.move(to: CGPoint(x: leftX, y: upperY))
    cg.addLine(to: CGPoint(x: rightX, y: upperY))
    cg.move(to: CGPoint(x: rightX - headW, y: upperY + headH))
    cg.addLine(to: CGPoint(x: rightX, y: upperY))
    cg.addLine(to: CGPoint(x: rightX - headW, y: upperY - headH))

    // Lower arrow <-
    cg.move(to: CGPoint(x: rightX, y: lowerY))
    cg.addLine(to: CGPoint(x: leftX, y: lowerY))
    cg.move(to: CGPoint(x: leftX + headW, y: lowerY + headH))
    cg.addLine(to: CGPoint(x: leftX, y: lowerY))
    cg.addLine(to: CGPoint(x: leftX + headW, y: lowerY - headH))

    cg.strokePath()
    cg.restoreGState()
    cg.restoreGState()
    NSGraphicsContext.restoreGraphicsState()

    return rep.representation(using: .png, properties: [:])
}

var images: [[String: String]] = []
for (points, scale) in specs {
    let filename = "icon_\(points)x\(points)@\(scale)x.png"
    guard let data = renderIcon(pixels: points * scale) else {
        fputs("failed to render \(filename)\n", stderr)
        exit(1)
    }
    try data.write(to: outputDir.appendingPathComponent(filename))
    images.append([
        "filename": filename,
        "idiom": "mac",
        "scale": "\(scale)x",
        "size": "\(points)x\(points)",
    ])
}

let info: [String: Any] = ["author": "xcode", "version": 1]
try JSONSerialization.data(withJSONObject: ["info": info])
    .write(to: catalog.appendingPathComponent("Contents.json"))
try JSONSerialization.data(withJSONObject: ["images": images, "info": info])
    .write(to: outputDir.appendingPathComponent("Contents.json"))
