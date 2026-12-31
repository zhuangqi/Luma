import AppKit

@MainActor
final class OCRPage {
  var image: NSImage
  var original: String
  var translation: (Int, String)?
  var translated = false
  var zoom: CGFloat?
  var pan = CGPoint.zero
  var marks: [NSBezierPath] = []
  var bytes: Int {
    Int(image.size.width * image.size.height) * 4 + original.utf8.count
      + (translation?.1.utf8.count ?? 0)
  }
  var text: String { translated ? translation?.1 ?? original : original }

  init(text: String, image: CGImage) {
    original = text
    let size = NSSize(width: CGFloat(image.width), height: CGFloat(image.height))
    self.image = NSImage(cgImage: image, size: size)
  }
  func save(_ text: String) {
    if translated { translation?.1 = text }
    else if text != original {
      original = text
      translation = nil
    }
  }
  func rotate() {
    let size = image.size
    guard let src = image.cgImage(forProposedRect: nil, context: nil, hints: nil),
      let ctx = CGContext(data: nil, width: src.height, height: src.width, bitsPerComponent: 8,
        bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { return }
    ctx.translateBy(x: 0, y: size.width)
    ctx.rotate(by: -.pi / 2)
    ctx.draw(src, in: CGRect(origin: .zero, size: size))
    guard let result = ctx.makeImage() else { return }
    image = NSImage(cgImage: result, size: NSSize(width: size.height, height: size.width))
    var transform = AffineTransform()
    transform.translate(x: 0, y: size.width)
    transform.rotate(byDegrees: -90)
    for mark in marks { mark.transform(using: transform) }
    zoom = nil
    pan = .zero
  }

  func draw() {
    image.draw(in: CGRect(origin: .zero, size: image.size))
    NSColor.systemRed.setStroke()
    for path in marks { path.stroke() }
  }

  func annotated() -> NSImage? {
    let size = image.size
    guard let ctx = CGContext(data: nil, width: Int(size.width), height: Int(size.height),
      bitsPerComponent: 8, bytesPerRow: 0, space: CGColorSpace(name: CGColorSpace.sRGB)!,
      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
    draw()
    NSGraphicsContext.restoreGraphicsState()
    guard let result = ctx.makeImage() else { return nil }
    return NSImage(cgImage: result, size: size)
  }
}

private final class ResultPreview: NSImageView {
  var page: OCRPage?
  var editing = false
  var loading = false
  var onChange: () -> Void = {}
  private let shimmer = SelectionShimmer()
  private var previous: CGPoint?
  var dest: CGRect {
    guard let page else { return .zero }
    let size = page.image.size
    let scale = page.zoom ?? min(bounds.width / size.width, bounds.height / size.height)
    let w = size.width * scale
    let h = size.height * scale
    let x = max(0, (w - bounds.width) / 2)
    let y = max(0, (h - bounds.height) / 2)
    return CGRect(x: bounds.midX - w / 2 + min(x, max(-x, page.pan.x)),
      y: bounds.midY - h / 2 + min(y, max(-y, page.pan.y)), width: w, height: h)
  }
  func redraw() {
    needsDisplay = true
    shimmer.update(on: layer, rect: loading ? dest.intersection(bounds) : nil)
  }
  override func draw(_ dirtyRect: NSRect) {
    guard let page, let context = NSGraphicsContext.current?.cgContext else { return }
    let r = dest
    context.saveGState()
    context.clip(to: bounds.intersection(r))
    context.translateBy(x: r.minX, y: r.minY)
    let scale = r.width / page.image.size.width
    context.scaleBy(x: scale, y: scale)
    page.draw()
    context.restoreGState()
  }
  func magnify(by factor: CGFloat) {
    guard let page, !loading else { return }
    page.zoom = min(128, max(0.01, dest.width / page.image.size.width * factor))
    page.pan = .zero
    redraw()
    onChange()
  }
  override func scrollWheel(with event: NSEvent) {
    if event.scrollingDeltaY != 0 { magnify(by: event.scrollingDeltaY > 0 ? 1.12 : 1 / 1.12) }
  }
  override func mouseDown(with event: NSEvent) {
    guard !loading, let page else { return }
    let p = convert(event.locationInWindow, from: nil)
    guard dest.contains(p) else { return }
    previous = p
    if editing {
      let path = NSBezierPath()
      let scale = page.image.size.width / dest.width
      path.lineWidth = max(1, 3 * scale)
      path.lineCapStyle = .round
      path.lineJoinStyle = .round
      path.move(to: CGPoint(x: (p.x - dest.minX) * scale, y: (p.y - dest.minY) * scale))
      page.marks.append(path)
      onChange()
    }
  }
  override func mouseDragged(with event: NSEvent) {
    guard let previous, let page, !loading else { return }
    let p = convert(event.locationInWindow, from: nil)
    if editing {
      let r = dest
      let scale = page.image.size.width / r.width
      page.marks.last?.line(to: CGPoint(
        x: min(r.width, max(0, p.x - r.minX)) * scale,
        y: min(r.height, max(0, p.y - r.minY)) * scale))
    } else {
      let x = max(0, (dest.width - bounds.width) / 2)
      let y = max(0, (dest.height - bounds.height) / 2)
      page.pan.x = max(-x, min(x, page.pan.x + p.x - previous.x))
      page.pan.y = max(-y, min(y, page.pan.y + p.y - previous.y))
    }
    self.previous = p
    redraw()
  }
  override func mouseUp(with event: NSEvent) { previous = nil }
  override func rightMouseDown(with event: NSEvent) { undoMark() }
  func undoMark() {
    if editing { _ = page?.marks.popLast(); redraw(); onChange() }
  }
}

private enum ReviewTool: Int, CaseIterable {
  case pin, previous, next, plus, minus, actual, rotate, edit, translate, original
  var details: (String, String) {
    switch self {
    case .pin: return ("pin", "置顶")
    case .previous: return ("arrow.left", "上一张")
    case .next: return ("arrow.right", "下一张")
    case .plus: return ("plus.magnifyingglass", "放大")
    case .minus: return ("minus.magnifyingglass", "缩小")
    case .actual: return ("", "原始大小 / 适应窗口")
    case .rotate: return ("rotate.right", "顺时针旋转")
    case .edit: return ("square.and.pencil", "画笔标注 · 右键撤销")
    case .translate: return ("character.bubble", "翻译")
    case .original: return ("text.viewfinder", "提取文字 · 查看原文")
    }
  }
}

private final class ResultContent: NSView {
  let preview = ResultPreview()
  let controls = NSStackView()
  let pane = NSView()
  let heading = NSTextField(labelWithString: "")
  let count = NSTextField(labelWithString: "")
  let scroll = NSTextView.scrollableTextView()
  let copyButton = NSButton(title: "复制全文", target: nil, action: nil)
  let bar = NSView()
  var editor: NSTextView { scroll.documentView as! NSTextView }

  override init(frame: NSRect) {
    super.init(frame: frame)
    wantsLayer = true
    layer?.backgroundColor = srgb(0xf2f5fa)
    preview.wantsLayer = true
    preview.setAccessibilityLabel("选区原图")
    for view in [bar, pane] {
      view.wantsLayer = true
      view.layer?.backgroundColor = NSColor.white.cgColor
      addSubview(view)
    }
    addSubview(preview)
    bar.addSubview(controls)
    bar.addSubview(count)
    count.textColor = .secondaryLabelColor
    controls.orientation = .horizontal
    controls.alignment = .centerY
    controls.spacing = 4
    heading.font = .systemFont(ofSize: 15, weight: .semibold)
    heading.textColor = .labelColor
    pane.addSubview(heading)
    pane.addSubview(scroll)
    pane.addSubview(copyButton)
    scroll.borderType = .noBorder
    scroll.autohidesScrollers = true
    editor.isRichText = false
    editor.allowsUndo = true
    editor.isAutomaticQuoteSubstitutionEnabled = false
    editor.isAutomaticDashSubstitutionEnabled = false
    editor.isAutomaticSpellingCorrectionEnabled = false
    editor.font = .systemFont(ofSize: 15)
    editor.textContainerInset = NSSize(width: 14, height: 4)
    copyButton.isBordered = false
    copyButton.imagePosition = .imageLeading
    copyButton.font = .systemFont(ofSize: 15, weight: .semibold)
    copyButton.wantsLayer = true
    copyButton.layer?.cornerRadius = 10
    copyButton.contentTintColor = .white
    appearance = NSAppearance(named: .aqua)
  }
  required init?(coder: NSCoder) { fatalError() }
  override func layout() {
    super.layout()
    let w = bounds.width
    let h = bounds.height
    let split = min(w * 0.65, w - 252).rounded()
    bar.frame = NSRect(x: 0, y: h - 54, width: w, height: 54)
    controls.frame = NSRect(x: 12, y: 9, width: controls.fittingSize.width, height: 36)
    count.isHidden = w < 562
    count.sizeToFit()
    count.setFrameOrigin(NSPoint(x: w - count.frame.width - 22, y: (54 - count.frame.height) / 2))
    pane.frame = NSRect(x: split, y: 0, width: w - split, height: h - 55)
    preview.frame = NSRect(x: 16, y: 16, width: split - 32, height: h - 86)
    heading.frame = NSRect(x: 19, y: h - 95, width: w - split - 38, height: 24)
    scroll.frame = NSRect(x: 0, y: 82, width: w - split, height: h - 190)
    copyButton.frame = NSRect(x: 19, y: 20, width: w - split - 38, height: 42)
    preview.redraw()
  }
}

final class OCRResultWindow: NSWindow, NSTextViewDelegate {
  private let ui = ResultContent(frame: .zero)
  private var buttons: [ReviewTool: NSButton] = [:]
  private var pages: [OCRPage] = []
  private var index = 0
  private var page: OCRPage { pages[index] }
  private var job: UUID?
  var onCopy: () -> Void = {}

  init(screen: NSScreen) {
    let bounds = screen.visibleFrame
    let size = NSSize(width: min(980, bounds.width * 0.9), height: min(560, bounds.height * 0.9))
    super.init(contentRect: NSRect(origin: .zero, size: size),
      styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: true)
    isReleasedWhenClosed = false
    isRestorable = false
    contentMinSize = NSSize(width: 512, height: 320)
    setFrameOrigin(NSPoint(x: bounds.midX - frame.width / 2, y: bounds.midY - frame.height / 2))
    contentView = ui
    for tool in ReviewTool.allCases {
      if [ReviewTool.previous, .plus, .rotate, .translate].contains(tool) {
        let separator = NSBox()
        separator.boxType = .separator
        separator.widthAnchor.constraint(equalToConstant: 1).isActive = true
        separator.heightAnchor.constraint(equalToConstant: 19).isActive = true
        ui.controls.addArrangedSubview(separator)
      }
      let (symbol, tip) = tool.details
      let button = NSButton(title: "", target: self, action: #selector(pressed(_:)))
      button.tag = tool.rawValue
      button.isBordered = false
      button.toolTip = tip
      button.setAccessibilityLabel(tip)
      button.wantsLayer = true
      button.layer?.cornerRadius = 8
      if tool == .actual {
        button.title = "1:1"
        button.font = .systemFont(ofSize: 12, weight: .semibold)
      } else {
        button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tip)?
          .withSymbolConfiguration(.init(pointSize: 16, weight: .medium))
        button.imagePosition = .imageOnly
      }
      button.widthAnchor.constraint(equalToConstant: 36).isActive = true
      button.heightAnchor.constraint(equalToConstant: 36).isActive = true
      ui.controls.addArrangedSubview(button)
      buttons[tool] = button
    }
    ui.preview.onChange = { [weak self] in self?.updateControls() }
    ui.copyButton.target = self
    ui.copyButton.action = #selector(copyAll)
    ui.editor.delegate = self
    initialFirstResponder = ui.editor
  }

  func append(_ next: OCRPage) {
    stopTranslation()
    if !pages.isEmpty { page.save(ui.editor.string) }
    pages.append(next)
    while pages.count > 1 && (pages.count > 8 || pages.reduce(0, { $0 + $1.bytes }) > 48 * 1024 * 1024) {
      pages.removeFirst()
    }
    index = pages.count - 1
    displayPage()
  }
  private func displayPage() {
    ui.preview.page = page
    ui.preview.editing = false
    ui.editor.string = page.text
    ui.editor.undoManager?.removeAllActions(withTarget: ui.editor)
    ui.editor.setSelectedRange(NSRange(location: 0, length: 0))
    ui.editor.scrollRangeToVisible(NSRange(location: 0, length: 0))
    title = page.translated ? "截图翻译" : "提取文字"
    if page.translated, let (target, _) = page.translation {
      ui.heading.stringValue = "译文  ·  " + OCRLanguage.names[target]
    } else {
      ui.heading.stringValue = "识别原文"
    }
    ui.count.stringValue = pages.count > 1 ? "\(index + 1) / \(pages.count)" : ""
    ui.needsLayout = true
    updateControls()
  }
  private func updateControls() {
    guard !pages.isEmpty else { return }
    let loading = job != nil
    ui.editor.isEditable = !loading
    ui.preview.loading = loading
    ui.preview.redraw()
    for (tool, button) in buttons {
      let selected: Bool
      switch tool {
      case .pin: selected = level == .floating
      case .actual: selected = page.zoom == 1 / backingScaleFactor
      case .edit: selected = ui.preview.editing
      case .translate: selected = loading || page.translated
      case .original: selected = !loading && !page.translated
      default: selected = false
      }
      button.isEnabled = (!loading || tool == .pin || tool == .original)
        && (tool != .previous || index > 0) && (tool != .next || index + 1 < pages.count)
      button.layer?.backgroundColor = selected ? srgb(0xe4f0ff) : NSColor.clear.cgColor
      button.contentTintColor = selected ? .systemBlue : .labelColor
    }
    updateCopyButton()
  }
  private func updateCopyButton(copied: Bool = false) {
    ui.copyButton.title = copied ? "已复制" : (ui.preview.editing ? "复制图片" : "复制全文")
    ui.copyButton.image = NSImage(systemSymbolName: copied ? "checkmark" : "doc.on.doc",
      accessibilityDescription: nil)
    ui.copyButton.layer?.backgroundColor = srgb(copied ? 0x098567 : 0x2469df)
  }
  func stopTranslation() {
    job = nil
    updateControls()
  }
  func report(_ error: Error) {
    let alert = NSAlert()
    alert.messageText = "翻译失败，已保留原文。"
    alert.informativeText = error.localizedDescription
    alert.beginSheetModal(for: self, completionHandler: nil)
  }
  private func translate() {
    page.save(ui.editor.string)
    let target = OCRLanguage.target(for: page.original)
    if page.translation?.0 == target {
      page.translated = true
      displayPage()
      return
    }
    ui.preview.editing = false
    let text = page.original
    let token = UUID()
    job = token
    updateControls()
    Task { [weak self] in
      do {
        let translated = try await OCRLanguage.translate(text, to: target)
        guard let self, self.job == token else { return }
        self.job = nil
        self.page.translation = (target, translated)
        self.page.translated = true
        self.displayPage()
      } catch {
        guard let self, self.job == token else { return }
        self.stopTranslation()
        self.report(error)
      }
    }
  }
  @objc private func pressed(_ button: NSButton) {
    guard let tool = ReviewTool(rawValue: button.tag) else { return }
    switch tool {
    case .pin: level = level == .normal ? .floating : .normal
    case .previous, .next:
      page.save(ui.editor.string)
      index = min(pages.count - 1, max(0, index + (tool == .previous ? -1 : 1)))
      displayPage()
      return
    case .plus: ui.preview.magnify(by: 1.25)
    case .minus: ui.preview.magnify(by: 0.8)
    case .actual:
      let scale = 1 / backingScaleFactor
      page.zoom = page.zoom == scale ? nil : scale
      page.pan = .zero
    case .rotate: page.rotate()
    case .edit: ui.preview.editing.toggle()
    case .translate: translate(); return
    case .original:
      job = nil
      page.save(ui.editor.string)
      page.translated = false
      displayPage()
      return
    }
    updateControls()
  }

  override func cancelOperation(_ sender: Any?) {
    if job != nil { stopTranslation() }
    else if ui.preview.editing { ui.preview.editing = false; updateControls() }
    else { close() }
  }
  override func performKeyEquivalent(with event: NSEvent) -> Bool {
    if event.keyCode == 53 { cancelOperation(nil); return true }
    if ui.preview.editing && event.modifierFlags.contains(.command) {
      if event.keyCode == 6 { ui.preview.undoMark(); return true }
      if event.keyCode == 8 { copyAll(); return true }
    }
    return super.performKeyEquivalent(with: event)
  }
  func textDidChange(_ notification: Notification) { updateCopyButton() }
  @objc private func copyAll() {
    let board = NSPasteboard.general
    let ok: Bool
    if ui.preview.editing {
      guard let image = page.annotated() else { NSSound.beep(); return }
      board.clearContents()
      ok = board.writeObjects([image])
    } else {
      guard !ui.editor.string.isEmpty else { NSSound.beep(); return }
      board.clearContents()
      ok = board.setString(ui.editor.string, forType: .string)
    }
    if ok { updateCopyButton(copied: true); onCopy() }
    else { NSSound.beep() }
  }
}
