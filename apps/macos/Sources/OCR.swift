import AppKit
import CoreText
import QuartzCore
import SwiftUI

struct OCRKeyEditor: View {
  @Environment(\.dismiss) private var dismiss
  @ViewState private var input = ""
  @ViewState private var source: Int32 = 0
  @ViewState private var error = ""
  @ViewState private var removing = false
  @FocusState private var focused: Bool

  private var hint: String {
    switch source {
    case 1: return "已保存在钥匙串。输入新密钥可替换。"
    case 2: return "正在使用环境变量或 .env。这里保存的密钥将优先使用。"
    case -1: return "无法访问钥匙串，请检查当前账户的权限。"
    default: return "用于截图提取文字，保存到钥匙串后立即生效。"
    }
  }

  private func save(remove: Bool) {
    let failure = remove ? luma_ocr_set_key(nil) : luma_ocr_set_key(input)
    if let failure {
      error = String(cString: failure)
      luma_string_free(failure)
      return
    }
    input = ""
    dismiss()
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text("DeepSeek API Key").font(.headline)
      Text(hint).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      SecureField("输入 API Key", text: $input).focused($focused)
      if !error.isEmpty { Text(error).foregroundStyle(.red) }
      HStack {
        if source == 1 {
          Button("移除密钥", role: .destructive) { removing = true }
        }
        Spacer()
        Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
        Button("保存") { save(remove: false) }
          .keyboardShortcut(.defaultAction).disabled(input.isEmpty)
      }
    }
    .frame(width: 360).padding(22)
    .onAppear {
      source = luma_ocr_key_source(Library.standard.receipts.deletingLastPathComponent().path)
      focused = true
    }
    .alert("移除已保存的密钥？", isPresented: $removing) {
      Button("取消", role: .cancel) {}
      Button("移除", role: .destructive) { save(remove: true) }
    } message: { Text("环境变量和 .env 中的配置仍然有效。") }
  }
}

extension Snapshot {
  // Crop before converting to sRGB. Neither the full screen nor annotations
  // are passed across the OCR boundary.
  func recognizeText(layout: Bool) throws -> (String, CGImage) {
    guard let crop = image.cropping(to: area),
      let context = CGContext(
        data: nil, width: crop.width, height: crop.height, bitsPerComponent: 8,
        bytesPerRow: crop.width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue)
    else { throw Failure("无法裁剪选区。") }
    context.draw(crop, in: CGRect(origin: .zero, size: area.size))
    guard let pixels = context.data else { throw Failure("无法读取选区。") }
    var success: UInt8 = 0
    let directory = Library.standard.receipts.deletingLastPathComponent().path
    let result = withExtendedLifetime(context) {
      luma_ocr(
        pixels.assumingMemoryBound(to: UInt8.self), context.bytesPerRow * crop.height,
        UInt32(crop.width), UInt32(crop.height), layout ? 1 : 0, directory, &success)
    }
    guard let result else { throw Failure("识别结果异常。") }
    defer { luma_string_free(result) }
    let text = String(cString: result)
    guard success != 0 else { throw Failure(text) }
    // The cropped CGImage can retain the entire screen. Keep only the
    // independent sRGB bitmap already used by OCR.
    guard let preview = context.makeImage() else { throw Failure("无法创建预览。") }
    return (text, preview)
  }
}

enum OCRLanguage {
  static let names: [String] = {
    var result = [String]()
    while let name = luma_language(result.count) {
      result.append(String(cString: name))
      luma_string_free(name)
    }
    return result
  }()

  static func target(for text: String) -> Int {
    luma_translation_target(text)
  }

  static func translate(_ text: String, to target: Int) async throws -> String {
    try await Task.detached(priority: .userInitiated) {
      var ok: UInt8 = 0
      let dir = Library.standard.receipts.deletingLastPathComponent().path
      guard let result = luma_translate(text, target, dir, &ok) else { throw Failure("翻译失败。") }
      defer { luma_string_free(result) }
      let value = String(cString: result)
      guard ok != 0 else { throw Failure(value) }
      return value
    }.value
  }
}

// Rust returns crop-relative pixels. Core Text draws in bottom-up Quartz
// coordinates, independent of the screen's backing scale.
struct TranslatedBlock: Decodable {
  let x, y, w, h, extra: CGFloat
  let bg, ink: UInt32
  let title, centered: Bool
  let text: String

  static func translate(_ layout: String, on image: CGImage) throws -> CGImage {
    var ok: UInt8 = 0
    let dir = Library.standard.receipts.deletingLastPathComponent().path
    guard let result = luma_translate_layout(layout, dir, &ok) else { throw Failure("翻译失败。") }
    defer { luma_string_free(result) }
    let json = String(cString: result)
    guard ok != 0 else { throw Failure(json) }
    let blocks = try JSONDecoder().decode([TranslatedBlock].self, from: Data(json.utf8))
    return try render(blocks, on: image)
  }

  static func render(_ blocks: [TranslatedBlock], on image: CGImage) throws -> CGImage {
    if blocks.isEmpty { return image }
    guard let context = CGContext(
      data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
      space: CGColorSpace(name: CGColorSpace.sRGB)!,
      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { throw Failure("无法创建翻译预览。") }
    let height = CGFloat(image.height)
    context.draw(image, in: CGRect(x: 0, y: 0, width: CGFloat(image.width), height: height))
    for b in blocks {
      context.setFillColor(srgb(b.bg))
      context.fill(CGRect(x: b.x, y: height - b.y - b.h, width: b.w, height: b.h))
    }
    for b in blocks {
      let left = b.centered ? b.extra : 0
      let area = CGRect(x: b.x - left, y: height - b.y - b.h,
                        width: b.w + left + b.extra, height: b.h)
      try b.draw(in: context, area: area)
    }
    guard let result = context.makeImage() else { throw Failure("无法合成译文。") }
    return result
  }

  private func draw(in context: CGContext, area: CGRect) throws {
    let paragraph = NSMutableParagraphStyle()
    paragraph.alignment = centered ? .center : .left
    var low = 1
    var high = min(160, max(1, Int(h * 2 / 3)))
    var best: (CTFrame, CGFloat)?
    let path = CGPath(rect: area, transform: nil)
    while low <= high {
      let size = (low + high) / 2
      let font = CTFontCreateWithName((title ? "HelveticaNeue-Bold" : "HelveticaNeue") as CFString,
                                      CGFloat(size), nil)
      let value = NSAttributedString(string: text, attributes: [
        .font: font, .foregroundColor: srgb(ink), .paragraphStyle: paragraph
      ])
      let setter = CTFramesetterCreateWithAttributedString(value as CFAttributedString)
      let range = CFRange(location: 0, length: value.length)
      let frame = CTFramesetterCreateFrame(setter, range, path, nil)
      if CTFrameGetVisibleStringRange(frame).length == value.length {
        let measured = CTFramesetterSuggestFrameSizeWithConstraints(
          setter, range, nil, area.size, nil)
        best = (frame, max(0, floor((h - measured.height) / 2)))
        low = size + 1
      } else {
        high = size - 1
      }
    }
    guard let (frame, offset) = best else { throw Failure("无法排版译文，请调整选区。") }
    context.saveGState()
    context.clip(to: area)
    context.translateBy(x: 0, y: -offset)
    context.textMatrix = .identity
    CTFrameDraw(frame, context)
    context.restoreGState()
  }
}

extension CaptureView {
  func requestOCR(_ snapshot: Snapshot, translate: Bool, completed: @escaping (OCRPage) -> Void) {
    guard window?.isVisible == true, window?.attachedSheet == nil, ocrRequest == nil else { return }
    let token = UUID()
    ocrRequest = token
    Task { [weak self] in
      do {
        let (text, image) = try await Task.detached(priority: .userInitiated) {
          try snapshot.recognizeText(layout: translate)
        }.value
        guard let self, self.ocrRequest == token, self.window?.isVisible == true else { return }
        if translate {
          let preview = try await Task.detached(priority: .userInitiated) {
            try TranslatedBlock.translate(text, on: image)
          }.value
          guard self.ocrRequest == token, self.window?.isVisible == true else { return }
          self.showTranslation(preview)
        } else {
          completed(OCRPage(text: text, image: image))
        }
      } catch {
        guard let self, self.ocrRequest == token, let window = self.window, window.isVisible else { return }
        self.ocrRequest = nil
        let alert = NSAlert()
        alert.messageText = translate ? "无法翻译选区" : "无法提取文字"
        alert.informativeText = error.localizedDescription
        alert.beginSheetModal(for: window, completionHandler: nil)
      }
    }
  }
}

// Animate only the position of a translucent band. Core Animation clips
// the sweep to the visible crop and the image underneath stays untouched.
final class SelectionShimmer {
  private let clip = CALayer()
  private let band = CAGradientLayer()

  init() {
    clip.masksToBounds = true
    band.startPoint = CGPoint(x: 0, y: 0.5)
    band.endPoint = CGPoint(x: 1, y: 0.5)
    band.colors = [
      srgb(0x8762ff, alpha: 0), srgb(0x8762ff, alpha: 0.17),
      srgb(0x508cff, alpha: 0.29), srgb(0xe4faff, alpha: 0.41),
      srgb(0x38dcf4, alpha: 0.31), srgb(0x5198ff, alpha: 0.15),
      srgb(0x5198ff, alpha: 0),
    ]
    band.locations = [0, 0.21, 0.37, 0.5, 0.61, 0.79, 1]
    clip.addSublayer(band)
  }

  func update(on parent: CALayer?, rect: CGRect?) {
    guard let parent, let rect, !rect.isEmpty else {
      if clip.superlayer != nil {
        band.removeAnimation(forKey: "sweep")
        clip.removeFromSuperlayer()
      }
      return
    }
    if clip.superlayer === parent && clip.frame == rect { return }
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    defer { CATransaction.commit() }
    clip.frame = rect
    if clip.superlayer !== parent { parent.addSublayer(clip) }
    let span = min(1280, rect.width * 0.7)
    let skew = min(rect.height * 0.32, span * 0.26)
    band.bounds = CGRect(x: 0, y: 0, width: span - skew, height: rect.height)
    band.setAffineTransform(CGAffineTransform(
      a: 1, b: 0, c: -skew / rect.height, d: 1, tx: 0, ty: 0))
    band.position = CGPoint(x: -span / 2, y: rect.height / 2)
    let sweep = CABasicAnimation(keyPath: "position.x")
    sweep.fromValue = -span / 2
    sweep.toValue = rect.width + span / 2
    sweep.duration = 1.7
    sweep.timeOffset = 0.19
    sweep.repeatCount = .infinity
    sweep.timingFunction = CAMediaTimingFunction(name: .linear)
    band.add(sweep, forKey: "sweep")
  }
}
