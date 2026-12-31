import AppKit

enum Tool: Hashable {
  case select, rectangle, pen
  case color(UInt32)
  case width(Int), undo, redo, reset, ocr, translate, cancel, finish
}

private final class ToolButton: NSButton {
  var tool: Tool = .select
  var selected = false { didSet { needsDisplay = true } }
  var hover = false { didSet { needsDisplay = true } }
  override var acceptsFirstResponder: Bool { false }
  override func draw(_ dirtyRect: NSRect) {
    let c = NSGraphicsContext.current!.cgContext
    let mid = CGPoint(x: bounds.midX, y: bounds.midY)
    c.saveGState()
    if isEnabled && (tool == .finish || selected || hover || isHighlighted) {
      let color: NSColor
      if tool == .finish {
        color = NSColor(srgbRed: 0.12, green: hover ? 0.60 : 0.51, blue: 1, alpha: 1)
      } else if selected {
        color = .white.withAlphaComponent(0.20)
      } else {
        color = .white.withAlphaComponent(0.12)
      }
      color.setFill()
      NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 7, yRadius: 7).fill()
    }
    switch tool {
    case .color(let rgb):
      if selected {
        c.setStrokeColor(CGColor(gray: 1, alpha: 0.92))
        c.setLineWidth(1.5)
        c.strokeEllipse(in: CGRect(x: mid.x - 9.5, y: mid.y - 9.5, width: 19, height: 19))
      }
      c.setFillColor(srgb(rgb))
      let circle = CGRect(x: mid.x - 7, y: mid.y - 7, width: 14, height: 14)
      c.fillEllipse(in: circle)
      c.setStrokeColor(CGColor(gray: 1, alpha: 0.35))
      c.setLineWidth(0.65)
      c.strokeEllipse(in: circle)
    case .width(let i):
      c.setFillColor(CGColor(gray: 1, alpha: 1))
      let r: CGFloat = [2, 3, 5, 7][i]
      c.fillEllipse(in: CGRect(x: mid.x - r, y: mid.y - r, width: r * 2, height: r * 2))
    default:
      if let img = image {
        let size = img.size
        img.draw(
          in: NSRect(
            x: mid.x - size.width / 2, y: mid.y - size.height / 2, width: size.width,
            height: size.height),
          from: .zero, operation: .sourceOver, fraction: isEnabled ? 1 : 0.32,
          respectFlipped: true, hints: nil)
      }
    }
    c.restoreGState()
  }
}

// Keep tips inside the screen-saver-level capture window, above the frozen image.
final class CaptureToolTip: NSView {
  private let label = NSTextField(labelWithString: "")
  var text: String { label.stringValue }

  override init(frame: NSRect) {
    super.init(frame: frame)
    wantsLayer = true
    layer?.backgroundColor = srgb(0x171a23, alpha: 0.98)
    layer?.cornerRadius = 7
    layer?.borderColor = CGColor(gray: 1, alpha: 0.18)
    layer?.borderWidth = 0.75
    label.font = .systemFont(ofSize: 12, weight: .medium)
    label.textColor = .white
    addSubview(label)
  }
  required init?(coder: NSCoder) { fatalError() }
  override func hitTest(_ point: NSPoint) -> NSView? { nil }

  func show(_ title: String, center: CGFloat, bar: CGRect, in bounds: CGRect, below: Bool) {
    if text != title {
      label.stringValue = title
      label.sizeToFit()
      label.setFrameOrigin(CGPoint(x: 9, y: 5))
      setFrameSize(NSSize(width: label.frame.width + 18, height: label.frame.height + 10))
    }
    let x = min(max(6, center - frame.width / 2), bounds.width - frame.width - 6)
    let top = bar.minY - frame.height - 6
    let bottom = bar.maxY + 6
    let fitsBelow = bottom + frame.height <= bounds.maxY - 6
    let y = top < 6 || (below && fitsBelow) ? bottom : top
    setFrameOrigin(CGPoint(x: round(x), y: y))
    isHidden = false
  }
}

final class CaptureToolbar: NSView {
  var onAction: (Tool) -> Void = { _ in }
  private var buttons: [ToolButton] = []
  private var dividers: [NSView] = []
  private var hovered: ToolButton?
  var hoverCursor: NSCursor { hovered?.isEnabled == true ? .pointingHand : .arrow }

  func updateHover(at point: CGPoint?) -> NSButton? {
    let button = point.flatMap { frame.contains($0) ? hitTest($0) as? ToolButton : nil }
    if hovered !== button {
      hovered?.hover = false
      hovered = button
      button?.hover = true
    }
    return button
  }

  override var isFlipped: Bool { true }
  init(inkRGB: UInt32, scale: CGFloat) {
    super.init(frame: .zero)
    wantsLayer = true
    layer?.backgroundColor = srgb(0x171a23, alpha: 0.975)
    layer?.cornerRadius = 12
    layer?.borderColor = CGColor(gray: 1, alpha: 0.20)
    layer?.borderWidth = 0.75
    layer?.shadowColor = CGColor(gray: 0, alpha: 0.5)
    layer?.shadowOpacity = 0.8
    layer?.shadowRadius = 9
    layer?.shadowOffset = CGSize(width: 0, height: -2)
    appearance = NSAppearance(named: .darkAqua)
    func add(_ tool: Tool, _ icon: String?, _ text: String, _ w: CGFloat = 32) {
      let button = ToolButton(frame: NSRect(x: 0, y: 5, width: w, height: 32))
      button.tool = tool
      if let icon {
        button.image = NSImage(systemSymbolName: icon, accessibilityDescription: text)?
          .withSymbolConfiguration(
            .init(pointSize: 14, weight: .medium).applying(.init(paletteColors: [.white])))
      }
      button.setAccessibilityLabel(text)
      button.isBordered = false
      button.target = self
      button.action = #selector(pressed(_:))
      button.setButtonType(.momentaryChange)
      button.focusRingType = .none
      addSubview(button)
      buttons.append(button)
    }
    add(.select, "cursorarrow", "移动或调整选区  V")
    add(.rectangle, "rectangle", "矩形  R")
    add(.pen, "pencil", "画笔  B")
    for (i, c) in palette.enumerated() {
      add(.color(c), nil, ["红色", "黄色", "绿色", "蓝色", "白色", "黑色"][i], 24)
    }
    if !palette.contains(inkRGB) {
      add(.color(inkRGB), nil, "自定义标注色", 24)
    }
    for (i, width) in thickness.enumerated() {
      add(.width(i), nil, "笔画粗细 \((width * scale).formatted()) px", 24)
    }
    add(.undo, "arrow.uturn.backward", "撤销  ⌘Z")
    add(.redo, "arrow.uturn.forward", "重做  ⇧⌘Z")
    add(.reset, "viewfinder", "重选  N")
    add(.ocr, "text.viewfinder", "提取文字  T")
    add(.translate, "character.bubble", "截图翻译  ⇧T")
    add(.cancel, "xmark", "取消  Esc")
    add(.finish, "checkmark", "完成 · 保存并复制截图  ↩")
    for _ in 0..<4 {
      let v = NSView(frame: CGRect(x: 0, y: 12, width: 1, height: 18))
      v.wantsLayer = true
      v.layer?.backgroundColor = CGColor(gray: 1, alpha: 0.18)
      addSubview(v)
      dividers.append(v)
    }
  }
  required init?(coder: NSCoder) { fatalError() }
  @objc private func pressed(_ button: ToolButton) { onAction(button.tool) }
  func refresh(_ s: LumaState, translated: Bool = false) {
    var x: CGFloat = 6
    var i = 0
    for divider in dividers { divider.isHidden = true }
    for b in buttons {
      b.isHidden = false
      switch b.tool {
      case .select: b.selected = s.mode == DrawMode.select
      case .rectangle: b.selected = s.mode == DrawMode.rectangle
      case .pen: b.selected = s.mode == DrawMode.pen
      case .width(let index):
        b.isHidden = s.mode == DrawMode.select
        b.selected = s.width == thickness[index]
        b.setAccessibilityValue(b.selected ? 1 : 0)
      case .color(let c):
        b.isHidden = s.mode == DrawMode.select
        b.selected = c == s.rgb
      case .translate:
        b.selected = translated
        let label = translated ? "显示原图  ⇧T" : "截图翻译  ⇧T"
        if b.accessibilityLabel() != label { b.setAccessibilityLabel(label) }
      case .undo: b.isEnabled = s.count > 0
      case .redo: b.isEnabled = s.redo != 0
      default: break
      }
      if b.isHidden { continue }
      if b.tool == .color(palette[0]) || b.tool == .width(0) || b.tool == .undo || b.tool == .cancel {
        dividers[i].isHidden = false
        dividers[i].setFrameOrigin(CGPoint(x: x + 5, y: 12))
        i += 1
        x += 11
      }
      b.setFrameOrigin(CGPoint(x: x, y: 5))
      x += b.frame.width
      b.needsDisplay = true
    }
    setFrameSize(NSSize(width: x + 6, height: 42))
  }
}
