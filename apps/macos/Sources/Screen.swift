import AppKit
import ScreenCaptureKit

struct ScreenFrame {
  let id: CGDirectDisplayID
  let image: CGImage
  let windowRects: [LumaRect]
}

enum Screens {
  // Called only by the explicit permission check. No pixel or audio capture.
  static func checkAccess() async throws {
    let content = try await SCShareableContent.excludingDesktopWindows(
      true, onScreenWindowsOnly: true)
    guard !content.displays.isEmpty else { throw Failure("未找到可用的显示器。") }
  }

  // The on-screen Quartz list supplies front-to-back order. Keep only shareable
  // application windows and dialogs, never Luma's own panels or desktop elements.
  @MainActor private static func windowIDs(_ content: SCShareableContent) -> Set<CGWindowID> {
    let ownPID = ProcessInfo.processInfo.processIdentifier
    let levels: [NSWindow.Level] = [.normal, .floating, .modalPanel]
    return Set(content.windows.compactMap { window -> CGWindowID? in
      guard let owner = window.owningApplication, owner.processID != ownPID,
        levels.contains(NSWindow.Level(rawValue: window.windowLayer))
      else { return nil }
      return window.windowID
    })
  }

  private static func windowBounds(_ eligible: Set<CGWindowID>) -> [CGRect] {
    guard !eligible.isEmpty,
      let info = CGWindowListCopyWindowInfo(
        [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [NSDictionary]
    else { return [] }
    return info.compactMap { entry in
      guard let id = entry[kCGWindowNumber] as? CGWindowID, eligible.contains(id),
        let alpha = entry[kCGWindowAlpha] as? NSNumber, alpha.doubleValue > 0,
        let bounds = entry[kCGWindowBounds] as? NSDictionary
      else { return nil }
      return CGRect(dictionaryRepresentation: bounds as CFDictionary)
    }
  }

  // Both inputs use Quartz's global top-left coordinates. Project the clipped
  // edges independently so adjacent windows share a pixel boundary at any scale.
  static func windowRects(_ windows: [CGRect], display: CGRect, pixels: CGSize) -> [LumaRect] {
    guard !display.isEmpty else { return [] }
    let sx = pixels.width / display.width, sy = pixels.height / display.height
    var rects: [LumaRect] = []
    for window in windows {
      let clip = window.intersection(display)
      guard !clip.isEmpty else { continue }
      let x = ((clip.minX - display.minX) * sx).rounded()
      let y = ((clip.minY - display.minY) * sy).rounded()
      let w = ((clip.maxX - display.minX) * sx).rounded() - x
      let h = ((clip.maxY - display.minY) * sy).rounded() - y
      guard w >= 2, h >= 2 else { continue }
      rects.append(LumaRect(x: x, y: y, w: w, h: h))
      if clip == display { break }
    }
    return rects
  }

  @MainActor static func capture() async throws -> [ScreenFrame] {
    let content = try await SCShareableContent.excludingDesktopWindows(
      false, onScreenWindowsOnly: true)
    let selfApps = content.applications.filter {
      $0.processID == ProcessInfo.processInfo.processIdentifier
    }
    let displays = Set(NSScreen.screens.compactMap(\.displayID))
    // Query Quartz once in parallel with the display grabs. Only immutable
    // window IDs cross threads, not AppKit objects or screen buffers.
    let ids = windowIDs(content)
    let windows = Task.detached(priority: .userInitiated) { windowBounds(ids) }
    let jobs = content.displays.filter { displays.contains($0.displayID) }.map { display in
      Task { @MainActor in
        let bounds = CGDisplayBounds(display.displayID)
        let filter = SCContentFilter(
          display: display, excludingApplications: selfApps, exceptingWindows: [])
        let settings = SCStreamConfiguration()
        let scale = CGFloat(filter.pointPixelScale)
        settings.width = Int((filter.contentRect.width * scale).rounded())
        settings.height = Int((filter.contentRect.height * scale).rounded())
        settings.showsCursor = false
        settings.captureResolution = .best
        let image = try await SCScreenshotManager.captureImage(
          contentFilter: filter, configuration: settings)
        let pixels = CGSize(width: image.width, height: image.height)
        return ScreenFrame(
          id: display.displayID, image: image,
          windowRects: windowRects(await windows.value, display: bounds, pixels: pixels))
      }
    }
    var frames = [ScreenFrame]()
    for job in jobs { frames.append(try await job.value) }
    return frames
  }
}

extension NSScreen {
  var displayID: CGDirectDisplayID? {
    (deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value
  }
}

func lumaMenuIcon(in resources: URL? = Bundle.main.resourceURL) -> NSImage? {
  guard let file = resources?.appendingPathComponent("MenuBar.svg"),
    let image = NSImage(contentsOf: file), image.isValid
  else { return nil }
  image.isTemplate = true
  return image
}

@MainActor final class Toast: NSObject {
  private var action: (() -> Void)?
  @objc private func clicked() {
    let run = action
    hide()
    run?()
  }
  private var panel: NSPanel?
  private var dismiss: DispatchWorkItem?
  func hide() {
    dismiss?.cancel()
    dismiss = nil
    panel?.orderOut(nil)
    panel = nil
    action = nil
  }
  func show(_ text: String, screen: NSScreen?, action: (() -> Void)? = nil) {
    hide()
    guard let screen = screen ?? NSScreen.main else { return }
    self.action = action
    let label = NSTextField(labelWithString: text)
    label.font = .systemFont(ofSize: 13, weight: .medium)
    label.textColor = .white
    label.sizeToFit()
    let visible = screen.visibleFrame
    let rect = NSRect(
      x: visible.midX - label.frame.width / 2 - 23, y: visible.minY + 56,
      width: label.frame.width + 46, height: 42)
    let p = NSPanel(
      contentRect: rect, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered,
      defer: false)
    p.isReleasedWhenClosed = false
    p.backgroundColor = .clear
    p.hasShadow = true
    p.ignoresMouseEvents = action == nil
    p.isOpaque = false
    p.hidesOnDeactivate = false
    p.level = .statusBar
    p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
    let base = NSView(frame: NSRect(origin: .zero, size: rect.size))
    base.wantsLayer = true
    base.layer?.backgroundColor = srgb(0x111827, alpha: 0.95)
    base.layer?.cornerRadius = 13
    label.setFrameOrigin(.init(x: 23, y: round((rect.height - label.frame.height) / 2)))
    base.addSubview(label)
    if action != nil {
      let button = NSButton(title: "", target: self, action: #selector(clicked))
      button.setAccessibilityLabel(text)
      button.frame = base.bounds
      button.isTransparent = true
      base.addSubview(button)
    }
    p.contentView = base
    p.orderFrontRegardless()
    panel = p
    let op = DispatchWorkItem { [weak self] in self?.hide() }
    dismiss = op
    DispatchQueue.main.asyncAfter(deadline: .now() + (action == nil ? 1.55 : 4), execute: op)
  }
}
