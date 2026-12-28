import AppKit
import ScreenCaptureKit

struct ScreenFrame {
  let id: CGDirectDisplayID
  let image: CGImage
}

enum Screens {
  // Called only by the explicit permission check. No pixel or audio capture.
  static func checkAccess() async throws {
    let content = try await SCShareableContent.excludingDesktopWindows(
      true, onScreenWindowsOnly: true)
    guard !content.displays.isEmpty else { throw Failure("未找到可用的显示器。") }
  }

  @MainActor static func capture() async throws -> [ScreenFrame] {
    let content = try await SCShareableContent.excludingDesktopWindows(
      false, onScreenWindowsOnly: true)
    let selfApps = content.applications.filter {
      $0.processID == ProcessInfo.processInfo.processIdentifier
    }
    let displays = Set(NSScreen.screens.compactMap(\.displayID))
    let jobs = content.displays.filter { displays.contains($0.displayID) }.map { display in
      Task { @MainActor in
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
        return ScreenFrame(id: display.displayID, image: image)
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
