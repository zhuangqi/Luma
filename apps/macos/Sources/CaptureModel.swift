import AppKit
import ImageIO
import UniformTypeIdentifiers

let palette: [UInt32] = [0xff514c, 0xffcd31, 0x26d990, 0x3095ff, 0xffffff, 0x172032]
let thickness: [CGFloat] = [1.5, 3, 6, 10]

func srgb(_ rgb: UInt32, alpha: CGFloat = 1) -> CGColor {
  CGColor(
    srgbRed: CGFloat(rgb >> 16 & 255) / 255, green: CGFloat(rgb >> 8 & 255) / 255,
    blue: CGFloat(rgb & 255) / 255, alpha: alpha)
}

enum DrawMode {
  static let select: UInt8 = 0, pen: UInt8 = 1, rectangle: UInt8 = 2
}

struct Ink: Sendable {
  private let points: [CGPoint]
  private let isRectangle: Bool
  let width: CGFloat
  let color: CGColor

  init(_ view: LumaStroke) {
    // A stroke view borrows Rust storage only until the next edit. The PNG worker
    // owns these coordinates and builds its own path after the editor closes.
    points = UnsafeBufferPointer(start: view.points, count: view.count).map {
      CGPoint(x: $0.x, y: $0.y)
    }
    isRectangle = view.mode == DrawMode.rectangle
    width = view.width
    color = srgb(view.rgb)
  }

  // During a drag, consume the borrowed buffer synchronously instead of copying
  // the whole stroke on every mouse event.
  static func previewPath(_ view: LumaStroke) -> CGPath {
    let points = UnsafeBufferPointer(start: view.points, count: view.count).lazy.map {
      CGPoint(x: $0.x, y: $0.y)
    }
    return path(points, rectangle: view.mode == DrawMode.rectangle)
  }

  private static func path<Points: RandomAccessCollection>(_ points: Points, rectangle: Bool)
    -> CGPath where Points.Index == Int, Points.Element == CGPoint
  {
    let p = CGMutablePath()
    guard let first = points.first, let last = points.last else { return p }
    if rectangle, points.count == 2 {
      let size = CGSize(width: last.x - first.x, height: last.y - first.y)
      p.addRect(CGRect(origin: first, size: size).standardized)
    } else {
      p.move(to: first)
      if points.count == 1 {
        p.addLine(to: CGPoint(x: first.x + 0.01, y: first.y))
      } else {
        for i in points.indices.dropFirst().dropLast() {
          let a = points[i]
          let b = points[i + 1]
          p.addQuadCurve(to: CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2), control: a)
        }
        p.addLine(to: last)
      }
    }
    return p
  }

  func draw(_ c: CGContext) {
    c.setStrokeColor(color)
    c.setLineWidth(width)
    c.setLineJoin(.round)
    c.setLineCap(.round)
    c.addPath(Self.path(points, rectangle: isRectangle))
    c.strokePath()
  }
}

extension LumaRect {
  var rect: CGRect { CGRect(x: x, y: y, width: w, height: h) }
  var valid: Bool { w >= 2 && h >= 2 }
}

final class CanvasModel {
  let raw: OpaquePointer
  let image: CGImage
  let sx: CGFloat
  let sy: CGFloat
  init(_ image: CGImage, size: CGSize, windowRects: [LumaRect] = []) {
    self.image = image
    sx = CGFloat(image.width) / size.width
    sy = CGFloat(image.height) / size.height
    raw = luma_new(Double(image.width), Double(image.height), sx)
    windowRects.withUnsafeBufferPointer {
      luma_set_window_rects(raw, $0.baseAddress, $0.count)
    }
  }
  deinit { luma_free(raw) }
  var state: LumaState { luma_state(raw) }
  func pixel(_ p: CGPoint) -> LumaPoint { LumaPoint(x: p.x * sx, y: p.y * sy) }
  private func viewRect(_ a: LumaRect) -> CGRect {
    return CGRect(x: a.x / sx, y: a.y / sy, width: a.w / sx, height: a.h / sy)
  }
  var selection: CGRect { viewRect(state.area) }
  func windowPreview(at point: CGPoint) -> CGRect? {
    let a = luma_window_preview(raw, pixel(point))
    return a.valid ? viewRect(a) : nil
  }
  func snapshot() -> Snapshot? {
    let s = state
    guard s.area.valid, s.idle != 0 else { return nil }
    return Snapshot(
      image: image, area: s.area.rect, strokes: (0..<s.count).map { Ink(luma_stroke(raw, $0)) })
  }
}

struct Snapshot: Sendable {
  let image: CGImage
  let area: CGRect
  let strokes: [Ink]
  var translated: CGImage? = nil
  func rendered() throws -> CGImage {
    guard let base = translated ?? image.cropping(to: area) else { throw Failure("无法裁剪选区") }
    if strokes.isEmpty { return base }
    let cs =
      base.colorSpace.flatMap { $0.model == .rgb && $0.supportsOutput ? $0 : nil } ?? CGColorSpace(
        name: CGColorSpace.sRGB)!
    guard
      let c = CGContext(
        data: nil, width: base.width, height: base.height, bitsPerComponent: 8,
        bytesPerRow: 0, space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { throw Failure("无法创建标注画布") }
    c.draw(base, in: CGRect(origin: .zero, size: area.size))
    c.translateBy(x: 0, y: area.height)
    c.scaleBy(x: 1, y: -1)
    c.translateBy(x: -area.minX, y: -area.minY)
    for stroke in strokes { stroke.draw(c) }
    guard let result = c.makeImage() else { throw Failure("无法合成截图") }
    return result
  }
  func png() throws -> Data {
    try pngData(for: rendered())
  }
}

func pngData(for image: CGImage) throws -> Data {
  let data = NSMutableData()
  guard
    let target = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil)
  else { throw Failure("无法创建 PNG 文件") }
  CGImageDestinationAddImage(target, image, nil)
  guard CGImageDestinationFinalize(target) else { throw Failure("PNG 编码失败") }
  return data as Data
}

struct Failure: LocalizedError {
  let message: String
  init(_ message: String) { self.message = message }
  var errorDescription: String? { message }
}

struct Library {
  let folder: URL
  let receipts: URL
  static let standard = Library(
    folder: FileManager.default.urls(for: .picturesDirectory, in: .userDomainMask)[0]
      .appendingPathComponent("Luma", isDirectory: true),
    receipts: FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
      .appendingPathComponent("Luma/Receipts", isDirectory: true)
  )
  func save(_ png: Data) throws -> (url: URL, tracked: Bool) {
    let df = DateFormatter()
    df.locale = Locale(identifier: "en_US_POSIX")
    df.dateFormat = "yyyyMMdd-HHmmss"
    let stamp = df.string(from: Date())
    guard !png.isEmpty else { throw Failure("截图为空") }
    let result = png.withUnsafeBytes { raw in
      luma_save(
        folder.path, receipts.path, stamp, raw.bindMemory(to: UInt8.self).baseAddress, raw.count)
    }
    defer { luma_string_free(result.value) }
    let str = String(cString: result.value)
    guard result.status >= 0 else { throw Failure(str) }
    return (URL(fileURLWithPath: str), result.status == 0)
  }
  func sweep(seconds: UInt64, progress: Progress = Progress(totalUnitCount: 1)) -> LumaSweep {
    withExtendedLifetime(progress) {
      luma_sweep_cancellable(
        folder.path, receipts.path, seconds, Unmanaged.passUnretained(progress).toOpaque(),
        { context in
          guard let context else { return 1 }
          return Unmanaged<Progress>.fromOpaque(context).takeUnretainedValue().isCancelled ? 1 : 0
        }
      ) { path in
        guard let path else { return 0 }
        do {
          try FileManager.default.trashItem(
            at: URL(fileURLWithPath: String(cString: path)), resultingItemURL: nil)
          return 1
        } catch { return 0 }
      }
    }
  }
  static func copyScreenshot(_ png: Data, to board: NSPasteboard = .general) -> Bool {
    board.clearContents()
    return board.setData(png, forType: .png)
  }
  @discardableResult static func copyPath(_ url: URL, to board: NSPasteboard = .general) -> Bool {
    board.clearContents()
    return board.setString(url.path, forType: .string)
  }
}
