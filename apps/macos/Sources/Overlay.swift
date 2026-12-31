import AppKit
import QuartzCore

final class CaptureWindow: NSWindow {
  override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
    frameRect
  }
  override var canBecomeKey: Bool { true }
  override var canBecomeMain: Bool { false }
  init(screen: NSScreen, canvas: CaptureView) {
    super.init(
      contentRect: NSRect(origin: .zero, size: screen.frame.size), styleMask: .borderless,
      backing: .buffered, defer: false)
    isReleasedWhenClosed = false
    isMovable = false
    hasShadow = false
    isOpaque = true
    backgroundColor = .black
    isRestorable = false
    animationBehavior = .none
    level = .screenSaver
    collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
    acceptsMouseMovedEvents = true
    contentView = canvas
    setFrame(screen.frame, display: false)
    makeFirstResponder(canvas)
  }
  override func performKeyEquivalent(with event: NSEvent) -> Bool {
    if let v = contentView as? CaptureView, v.handleKey(event) { return true }
    return super.performKeyEquivalent(with: event)
  }
}

final class CaptureView: NSView {
  let model: CanvasModel
  var onCancel: () -> Void = {}
  var onSave: (Snapshot) -> Void = { _ in }
  var onOCR: (Snapshot, Bool) -> Void = { _, _ in }
  private let shimmer = SelectionShimmer()
  private let translatedLayer = CALayer()
  private var translation: (area: CGRect, image: CGImage)?
  private var showingTranslation = false

  func showTranslation(_ image: CGImage) {
    translation = (model.selection, image)
    showingTranslation = true
    ocrRequest = nil
  }
  var ocrRequest: UUID? { didSet { refresh() } }
  var onActivate: () -> Void = {}
  private let background = CALayer()
  private let shade = CAShapeLayer()
  private let frameBacking = CAShapeLayer()
  private let frameLine = CAShapeLayer()
  private let handles = CAShapeLayer()
  private let ink = CALayer()
  private let strokes = CALayer()
  private let cropMask = CAShapeLayer()
  private let hint = NSTextField(labelWithString: "")
  let toolbar: CaptureToolbar
  let toolbarTip = CaptureToolTip(frame: .zero)
  private var marks: [CAShapeLayer] = []
  private var toolbarHidden = false
  private var dragHit: UInt8 = 0
  private var mouseIsDown = false
  private var pointer: CGPoint?
  private var penCursor: (width: CGFloat, rgb: UInt32, cursor: NSCursor)?
  private(set) var windowPreview: CGRect?

  override var isFlipped: Bool { true }
  override var acceptsFirstResponder: Bool { true }
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
  init(
    image: CGImage, size: CGSize, windowRects: [LumaRect] = [],
    borderRGB: UInt32 = Preferences.defaultBorder,
    inkRGB: UInt32 = Preferences.defaultInk
  ) {
    let model = CanvasModel(image, size: size, windowRects: windowRects)
    self.model = model
    toolbar = CaptureToolbar(inkRGB: inkRGB, scale: model.sx)
    luma_tool(model.raw, DrawMode.select, inkRGB, model.state.width)
    super.init(frame: CGRect(origin: .zero, size: size))
    wantsLayer = true
    layerContentsRedrawPolicy = .onSetNeedsDisplay
    for item in [background, shade, translatedLayer, ink, frameBacking, frameLine, handles] {
      item.frame = bounds
      layer!.addSublayer(item)
    }
    background.contents = image
    background.contentsGravity = .resize
    background.magnificationFilter = .nearest
    shade.fillColor = CGColor(gray: 0, alpha: 0.45)
    shade.fillRule = .evenOdd
    cropMask.frame = bounds
    ink.mask = cropMask
    strokes.frame = bounds
    ink.addSublayer(strokes)
    // One physical pixel of contrast keeps the outline readable on mixed backgrounds.
    let (r, g, b) = (borderRGB >> 16, (borderRGB >> 8) & 255, borderRGB & 255)
    let light = 299 * r + 587 * g + 114 * b >= 140_000
    let edge = CGColor(gray: light ? 0 : 1, alpha: light ? 0.55 : 0.82)
    let pixel = 1 / model.sx
    for layer in [frameBacking, frameLine, handles, shade, cropMask] {
      layer.contentsScale = model.sx
    }
    frameLine.fillColor = nil
    frameLine.strokeColor = srgb(borderRGB)
    frameLine.lineWidth = max(1, model.sx.rounded()) * pixel
    frameBacking.fillColor = nil
    frameBacking.strokeColor = edge
    frameBacking.lineWidth = frameLine.lineWidth + 2 * pixel
    handles.lineWidth = max(pixel, 0.75)
    handles.strokeColor = edge
    handles.fillColor = frameLine.strokeColor
    hint.font = .monospacedDigitSystemFont(ofSize: 12, weight: .medium)
    hint.textColor = .white
    hint.alignment = .center
    hint.wantsLayer = true
    hint.layer?.backgroundColor = srgb(0x0c101d, alpha: 0.9)
    hint.layer?.cornerRadius = 7
    hint.isSelectable = false
    addSubview(hint)
    addSubview(toolbar)
    addSubview(toolbarTip)
    toolbar.onAction = { [weak self] in self?.action($0) }
    // Other displays must receive hover events without becoming the key window.
    addTrackingArea(NSTrackingArea(
      rect: .zero, options: [.inVisibleRect, .activeAlways, .mouseEnteredAndExited, .mouseMoved],
      owner: self, userInfo: nil))
    refresh()
  }
  required init?(coder: NSCoder) { fatalError() }
  override func hitTest(_ point: NSPoint) -> NSView? {
    let target = super.hitTest(point)
    return target === hint ? self : target
  }
  override func resetCursorRects() {
    addCursorRect(bounds, cursor: .crosshair)
    if model.state.mode == DrawMode.pen, let penCursor {
      let area = model.selection
      if area.width > 8 && area.height > 8 {
        addCursorRect(area.insetBy(dx: 4, dy: 4), cursor: penCursor.cursor)
      }
    }
    if !toolbar.isHidden { addCursorRect(toolbar.frame, cursor: .arrow) }
  }

  private func updatePenCursor(_ s: LumaState) {
    let width = CGFloat(s.width)
    let rgb = s.rgb
    guard s.mode == DrawMode.pen, penCursor?.width != width || penCursor?.rgb != rgb else {
      return
    }
    let image = NSImage(size: NSSize(width: 24, height: 24), flipped: false) { _ in
      guard let c = NSGraphicsContext.current?.cgContext else { return false }
      c.translateBy(x: 12, y: 12)
      let tip = CGRect(x: -width / 2, y: -width / 2, width: width, height: width)
      for pad in [CGFloat(2), 1] {
        c.setFillColor(CGColor(gray: pad == 2 ? 0 : 1, alpha: 1))
        c.fillEllipse(in: tip.insetBy(dx: -pad, dy: -pad))
        for _ in 0..<4 {
          let tick = CGRect(x: 8, y: -0.5, width: 3, height: 1)
          c.fill(tick.insetBy(dx: 1 - pad, dy: 1 - pad))
          c.rotate(by: .pi / 2)
        }
      }
      c.setFillColor(srgb(rgb))
      c.fillEllipse(in: tip)
      return true
    }
    penCursor = (width, rgb, NSCursor(image: image, hotSpot: NSPoint(x: 12, y: 12)))
  }

  private func updateMarks(_ s: LumaState) {
    // Move a single layer behind the crop mask. On release, reuse its children
    // and rebuild each path once at the committed pixel coordinates.
    if dragHit == 16 {
      let delta = luma_preview_offset(model.raw)
      strokes.setAffineTransform(
        CGAffineTransform(translationX: delta.x / model.sx, y: delta.y / model.sy))
      if s.idle == 0 { return }
    }
    while marks.count > s.count { marks.removeLast().removeFromSuperlayer() }
    var first = marks.count
    if dragHit == 16 { first = 0 }
    if dragHit == 32 && first == s.count && first > 0 { first -= 1 }
    for i in first..<s.count {
      let shape: CAShapeLayer
      if i >= marks.count {
        shape = CAShapeLayer()
        shape.frame = bounds
        shape.fillColor = nil
        shape.lineCap = .round
        shape.lineJoin = .round
        shape.contentsScale = model.sx
        strokes.addSublayer(shape)
        marks.append(shape)
      } else {
        shape = marks[i]
      }
      let stroke = luma_stroke(model.raw, i)
      var t = CGAffineTransform(scaleX: 1 / model.sx, y: 1 / model.sy)
      shape.path = Ink.previewPath(stroke).copy(using: &t)
      shape.lineWidth = stroke.width / model.sx
      shape.strokeColor = srgb(stroke.rgb)
    }
  }
  func hover(at point: CGPoint?) {
    guard !mouseIsDown else { return }
    pointer = point
    refresh(hoverOnly: true)
  }
  private func updateToolTip() {
    let point = toolbar.isHidden || mouseIsDown ? nil : pointer
    guard let button = toolbar.updateHover(at: point), let text = button.accessibilityLabel() else {
      toolbarTip.isHidden = true
      return
    }
    let bar = toolbar.frame
    toolbarTip.show(text, center: bar.minX + button.frame.midX, bar: bar, in: bounds,
      below: bar.minY >= model.selection.maxY)
  }
  func refresh(hoverOnly: Bool = false) {
    let s = model.state
    let exists = s.area.valid
    let preview = exists ? nil : pointer.flatMap { model.windowPreview(at: $0) }
    if hoverOnly && preview == windowPreview {
      if !toolbar.isHidden { updateToolTip() }
      return
    }
    windowPreview = preview
    // Only the shade and outline follow a candidate. Handles, annotations, the
    // toolbar and export continue to use the committed selection.
    let a = model.selection
    let outline = preview ?? a
    let showOutline = exists || preview != nil
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    if let translation, translation.area != a {
      self.translation = nil
      showingTranslation = false
    }
    translatedLayer.frame = a
    translatedLayer.contents = translation?.image
    translatedLayer.isHidden = !showingTranslation
    let cutout = CGMutablePath()
    cutout.addRect(bounds)
    if showOutline { cutout.addRect(outline) }
    shade.path = cutout
    cropMask.path = CGPath(rect: a, transform: nil)
    // Align odd-pixel strokes on non-Retina displays without changing the actual crop.
    let offset = Int(model.sx.rounded()) % 2 == 1 ? 0.5 / model.sx : 0
    frameLine.path = showOutline
      ? CGPath(rect: outline.insetBy(dx: offset, dy: offset), transform: nil) : nil
    frameBacking.path = frameLine.path
    let dots = CGMutablePath()
    if exists && s.idle != 0 {
      for x in [a.minX, a.midX, a.maxX] {
        for y in [a.minY, a.midY, a.maxY] where !(x == a.midX && y == a.midY) {
          dots.addEllipse(in: CGRect(x: x - 3, y: y - 3, width: 6, height: 6))
        }
      }
    }
    handles.path = dots
    handles.isHidden = ocrRequest != nil
    frameBacking.isHidden = ocrRequest != nil
    frameLine.isHidden = ocrRequest != nil
    shimmer.update(on: layer, rect: ocrRequest != nil ? a : nil)
    updateMarks(s)
    hint.isHidden = !exists || toolbarHidden || ocrRequest != nil || (s.idle == 0 && dragHit == 32)
    if !hint.isHidden {
      let label = "\(Int(s.area.w)) × \(Int(s.area.h)) px"
      if hint.stringValue != label {
        hint.stringValue = label
        hint.sizeToFit()
        hint.setFrameSize(.init(width: hint.frame.width + 20, height: hint.frame.height + 10))
      }
      let x = min(a.minX, bounds.width - hint.frame.width - 8)
      let y = a.minY > 40 ? a.minY - hint.frame.height - 8 : a.minY + 8
      hint.setFrameOrigin(CGPoint(x: max(8, x), y: min(bounds.height - hint.frame.height - 4, y)))
    }
    toolbar.isHidden = ocrRequest != nil || !exists || toolbarHidden || (s.idle == 0 && dragHit != 32)
    if !toolbar.isHidden && s.idle != 0 {
      toolbar.refresh(s, translated: showingTranslation)
      let x = max(8, min(a.maxX - toolbar.frame.width, bounds.width - toolbar.frame.width - 8))
      var y = a.maxY + 11
      if y + toolbar.frame.height + 8 > bounds.height {
        y = a.minY - toolbar.frame.height - 11
        if y < 8 { y = min(bounds.height - 56, a.maxY - 55) }
      }
      toolbar.setFrameOrigin(CGPoint(x: round(x), y: max(8, round(y))))
      if toolbar.frame.intersects(hint.frame) { hint.isHidden = true }
    }
    updateToolTip()
    CATransaction.commit()
    if !hoverOnly && s.idle != 0 {
      updatePenCursor(s)
      window?.invalidateCursorRects(for: self)
      if let pointer, window?.isKeyWindow == true { updateCursor(at: pointer) }
    }
  }

  func action(_ tool: Tool) {
    if ocrRequest != nil {
      if tool == .cancel || tool == .reset { ocrRequest = nil }
      if tool != .reset { return }
    }
    let m = model.raw
    let s = model.state
    if tool == .cancel {
      onCancel()
      return
    }
    guard !mouseIsDown else { return }
    switch tool {
    case .select: luma_tool(m, DrawMode.select, s.rgb, s.width)
    case .pen: luma_tool(m, DrawMode.pen, s.rgb, s.width)
    case .rectangle: luma_tool(m, DrawMode.rectangle, s.rgb, s.width)
    case .color(let c): luma_tool(m, s.mode, c, s.width)
    case .width(let i): luma_tool(m, s.mode, s.rgb, thickness[i])
    case .undo: luma_undo(m)
    case .redo: luma_redo(m)
    case .reset:
      luma_clear(m)
      toolbarHidden = false
    case .ocr, .translate:
      if tool == .translate, translation != nil {
        showingTranslation.toggle()
        refresh()
      } else if let snapshot = model.snapshot() {
        onOCR(snapshot, tool == .translate)
      }
      return
    case .finish:
      if var result = model.snapshot() {
        if showingTranslation { result.translated = translation?.image }
        onSave(result)
      }
      return
    case .cancel: return
    }
    refresh()
    window?.makeFirstResponder(self)
  }
  func handleKey(_ event: NSEvent) -> Bool {
    if window?.attachedSheet != nil { return false }
    if ocrRequest != nil {
      if event.keyCode == 53 { action(.cancel) }
      return true
    }
    let command = event.modifierFlags.contains(.command)
    if command {
      if event.keyCode == 6 {
        action(event.modifierFlags.contains(.shift) ? .redo : .undo)
        return true
      }
      if event.keyCode == 0 && !mouseIsDown {
        onActivate()
        luma_all(model.raw)
        refresh()
        return true
      }
      if event.keyCode == 8 {
        action(.finish)
        return true
      }
      if event.keyCode == 13 {
        action(.cancel)
        return true
      }
      return false
    }
    switch event.keyCode {
    case 53: action(.cancel)
    case 36, 76: action(.finish)
    case 11: action(.pen)
    case 9: action(.select)
    case 15: action(.rectangle)
    case 17:
      guard !event.isARepeat, event.modifierFlags.intersection([.control, .option]).isEmpty
      else { return false }
      action(event.modifierFlags.contains(.shift) ? .translate : .ocr)
    case 33, 30:  // [ and ]
      let s = model.state
      guard event.modifierFlags.intersection([.shift, .control, .option]).isEmpty,
        s.area.valid, s.mode != DrawMode.select, let i = thickness.firstIndex(of: s.width)
      else { return false }
      let step = event.keyCode == 33 ? -1 : 1
      action(.width(min(max(i + step, 0), thickness.count - 1)))
    case 45: action(.reset)
    case 48:
      if model.state.area.valid {
        toolbarHidden.toggle()
        refresh()
      }
    case 51: action(.undo)
    default: return false
    }
    return true
  }
  override func keyDown(with event: NSEvent) { _ = handleKey(event) }
  private func point(_ event: NSEvent) -> CGPoint { convert(event.locationInWindow, from: nil) }
  override func mouseDown(with event: NSEvent) {
    guard ocrRequest == nil else { return }
    window?.makeKey()
    window?.makeFirstResponder(self)
    onActivate()
    let location = point(event)
    pointer = location
    let p = model.pixel(location)
    dragHit = luma_hit(model.raw, p)
    if event.clickCount == 2
      && (dragHit == 16 || (dragHit == 32 && model.state.mode == DrawMode.rectangle))
    {
      action(.finish)
      return
    }
    mouseIsDown = true
    luma_down(model.raw, p)
    refresh()
  }
  override func mouseDragged(with event: NSEvent) {
    guard mouseIsDown else { return }
    let p = point(event)
    pointer = p
    luma_drag(model.raw, model.pixel(p))
    refresh(hoverOnly: windowPreview != nil)
  }
  override func mouseUp(with event: NSEvent) {
    guard mouseIsDown else { return }
    mouseIsDown = false
    let p = point(event)
    pointer = p
    luma_up(model.raw, model.pixel(p))
    refresh()
    dragHit = 0
  }
  override func rightMouseDown(with event: NSEvent) { action(.cancel) }
  override func mouseEntered(with event: NSEvent) { hover(at: point(event)) }
  override func mouseExited(with event: NSEvent) { hover(at: nil) }
  override func mouseMoved(with event: NSEvent) {
    let p = point(event)
    hover(at: p)
    updateCursor(at: p)
  }
  private func updateCursor(at p: CGPoint) {
    // The canvas already has a crosshair. A preview has no handles or tools.
    if windowPreview != nil { return }
    if !toolbar.isHidden && toolbar.frame.contains(p) {
      toolbar.hoverCursor.set()
      return
    }
    switch luma_hit(model.raw, model.pixel(p)) {
    case 1, 2: NSCursor.resizeLeftRight.set()
    case 4, 8: NSCursor.resizeUpDown.set()
    case 16: NSCursor.openHand.set()
    case 32 where model.state.mode == DrawMode.pen: (penCursor?.cursor ?? .crosshair).set()
    default: NSCursor.crosshair.set()
    }
  }
}
