import AppKit
import ImageIO

let output = URL(fileURLWithPath: CommandLine.arguments[1])
let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: "assets/Luma.png") as CFURL, nil)!
let artwork = CGImageSourceCreateImageAtIndex(source, 0, nil)!
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
func icon(_ size: Int) -> Data {
  let ctx = CGContext(
    data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0,
    space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  let scale = CGFloat(size) / 1024
  ctx.scaleBy(x: scale, y: scale)
  let inset: CGFloat = size <= 32 ? 50 : 100
  let box = CGRect(x: 0, y: 0, width: 1024, height: 1024).insetBy(dx: inset, dy: inset)
  let body = CGPath(
    roundedRect: box, cornerWidth: box.width * 0.225, cornerHeight: box.height * 0.225,
    transform: nil)
  ctx.saveGState()
  ctx.setShadow(
    offset: CGSize(width: 0, height: -12 * scale), blur: 23 * scale,
    color: CGColor(gray: 0, alpha: 0.36))
  ctx.addPath(body)
  ctx.fillPath()
  ctx.restoreGState()
  ctx.addPath(body)
  ctx.clip()
  ctx.interpolationQuality = .high
  ctx.draw(artwork, in: box)
  ctx.addPath(body)
  ctx.setLineWidth(7)
  ctx.setStrokeColor(CGColor(gray: 1, alpha: 0.22))
  ctx.strokePath()
  return NSBitmapImageRep(cgImage: ctx.makeImage()!).representation(using: .png, properties: [:])!
}
func big(_ n: Int) -> Data { withUnsafeBytes(of: UInt32(n).bigEndian) { Data($0) } }
func little(_ n: Int) -> Data { withUnsafeBytes(of: UInt32(n).littleEndian) { Data($0) } }
var sizes = [Int: Data]()
func bitmap(_ n: Int) -> Data {
  if let b = sizes[n] { return b }
  let b = icon(n)
  sizes[n] = b
  return b
}
var contents = Data()
for (tag, n) in [
  ("icp4", 16), ("ic11", 32), ("icp5", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256),
  ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024),
] {
  let b = bitmap(n)
  contents += Data(tag.utf8) + big(b.count + 8) + b
}
try (Data("icns".utf8) + big(contents.count + 8) + contents).write(
  to: output.appendingPathComponent("Luma.icns"))
let winSizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
var head = Data([0, 0, 1, 0, UInt8(winSizes.count), 0])
var payload = Data()
for n in winSizes {
  let b = bitmap(n)
  let dim = UInt8(truncatingIfNeeded: n)
  head +=
    Data([dim, dim, 0, 0, 1, 0, 32, 0]) + little(b.count)
    + little(6 + 16 * winSizes.count + payload.count)
  payload += b
}
try (head + payload).write(to: output.appendingPathComponent("Luma.ico"))
try bitmap(256).write(to: output.appendingPathComponent("icon.png"))
