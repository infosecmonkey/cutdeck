// Draws the app icon: swift scripts/make-icon.swift assets/icon-1024.png
import AppKit
let n = 1024
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: n, pixelsHigh: n, bitsPerSample: 8, samplesPerPixel: 4,
    hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
func color(_ h: Int) -> NSColor {
    NSColor(red: CGFloat(h >> 16 & 255) / 255, green: CGFloat(h >> 8 & 255) / 255, blue: CGFloat(h & 255) / 255, alpha: 1)
}
func round(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat) -> NSBezierPath {
    NSBezierPath(roundedRect: NSRect(x: x, y: y, width: w, height: h), xRadius: r, yRadius: r)
}
let plate = round(100, 100, 824, 824, 185)
NSGradient(starting: color(0x2A3350), ending: color(0x141826))!.draw(in: plate, angle: -90)
// Film strip, cut in two and pulled apart.
for (x, w, c) in [(190.0, 330.0, 0x4AA3FF), (580.0, 254.0, 0xFF8A4A)] {
    color(c).setFill(); round(x, 352, w, 320, 34).fill()
    color(0x141826).setFill()
    var hx = x + 30
    while hx + 38 <= x + w - 20 {
        round(hx, 376, 38, 38, 9).fill(); round(hx, 610, 38, 38, 9).fill()
        hx += 72
    }
}
// Playhead in the gap.
color(0xFFFFFF).setFill()
round(541, 262, 18, 470, 9).fill()
let head = NSBezierPath()
head.move(to: NSPoint(x: 500, y: 790)); head.line(to: NSPoint(x: 600, y: 790)); head.line(to: NSPoint(x: 550, y: 716)); head.close()
head.fill()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
