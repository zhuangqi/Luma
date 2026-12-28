import AppKit
import SwiftUI

struct DropState: Decodable {
  struct Peer: Decodable, Identifiable {
    let id, name: String
    let online, trusted: Bool
  }
  var peers: [Peer] = []
  var target = "", status = "", prompt = "", local = "", detail = ""
  var token = 0, pending = 0, progress = -1, texts = 0
  var waiting = false
  var selected: Peer? { peers.first { $0.id == target && $0.trusted } }
  var ready: Bool { selected?.online == true }
}

private final class DropWindow: NSPanel {
  weak var owner: QuickDrop?
  override var canBecomeKey: Bool { true }
  override func performKeyEquivalent(with event: NSEvent) -> Bool {
    if event.keyCode == 53 {
      owner?.hide()
      return true
    }
    if event.keyCode == 9, event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command
    {
      if !event.isARepeat { owner?.paste(.general) }
      return true
    }
    return super.performKeyEquivalent(with: event)
  }
}

private final class DropHost: NSHostingView<DropFace> {
  weak var owner: QuickDrop?
  override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
    guard owner?.state.ready == true else { return [] }
    owner?.hover = true
    return .copy
  }
  override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
    owner?.state.ready == true ? .copy : []
  }
  override func draggingExited(_ sender: NSDraggingInfo?) { owner?.hover = false }
  override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
    owner?.state.ready == true
  }
  override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
    owner?.hover = false
    return owner?.paste(sender.draggingPasteboard) ?? false
  }
}

@MainActor
final class QuickDrop: NSObject, ObservableObject, NSWindowDelegate {
  static weak var active: QuickDrop?
  @Published var state = DropState()
  @Published var hover = false
  @Published var directShortcut: Shortcut?
  @Published var captureEnabled = true
  var icon = lumaMenuIcon()
  var screenshotChange: Int?
  private var lastDirect = -Double.infinity
  private var edge = true
  var latest: () -> URL? = { nil }
  var available: () -> Bool = { true }
  private let toast = Toast()
  private var handle: OpaquePointer?
  private var window: NSPanel?
  private var monitor: Any?
  private var edgeTimer: Timer?
  private var dismiss: DispatchWorkItem?
  private var fromEdge = false
  static let downloads = URL.downloadsDirectory.appendingPathComponent("Luma", isDirectory: true)

  func configure(enabled: Bool, edge: Bool, directShortcut: Shortcut?, captureEnabled: Bool) {
    self.directShortcut = directShortcut
    self.captureEnabled = captureEnabled
    if self.edge != edge {
      self.edge = edge
      if fromEdge { hide() }
      updateMonitor()
    }
    if enabled { start() } else if handle != nil { stop() }
  }
  private func start() {
    guard handle == nil else { return }
    Self.active = self
    let dir = URL.applicationSupportDirectory.appendingPathComponent(
      "Luma/Transfer", isDirectory: true)
    handle = luma_drop_new(dir.path, Self.downloads.path) {
      DispatchQueue.main.async { QuickDrop.active?.refresh() }
    }
    refresh()
  }

  func sendClipboard() {
    guard handle != nil, directShortcut != nil, available(), state.prompt.isEmpty else { return }
    let now = ProcessInfo.processInfo.systemUptime
    guard now - lastDirect >= 0.6 else { return }
    lastDirect = now
    guard state.ready else {
      show()
      report("请选择在线的已配对设备")
      return
    }
    paste(.general)
  }

  func stop() {
    hide()
    if let monitor { NSEvent.removeMonitor(monitor) }
    monitor = nil
    Self.active = nil
    lastDirect = -Double.infinity
    if let handle { luma_drop_free(handle) }
    handle = nil
    window?.contentView = nil
    window = nil
    state = DropState()
  }
  private func updateMonitor() {
    if let monitor { NSEvent.removeMonitor(monitor) }
    monitor = nil
    edgeTimer?.invalidate()
    edgeTimer = nil
    guard edge, handle != nil, state.ready else { return }
    // Finder can own the drag tracking loop. Check the pointer only while the
    // button is down, even if no further drag events reach the application.
    monitor = NSEvent.addGlobalMonitorForEvents(matching: .leftMouseDown) { [weak self] _ in
      guard let self, self.state.ready, self.available(), self.window?.isVisible != true else {
        return
      }
      let origin = NSEvent.mouseLocation
      self.edgeTimer?.invalidate()
      let timer = Timer(timeInterval: 0.07, repeats: true) { [weak self] t in
        MainActor.assumeIsolated {
          guard let self, self.edge, NSEvent.pressedMouseButtons & 1 != 0 else {
            t.invalidate()
            return
          }
          let point = NSEvent.mouseLocation
          if hypot(point.x - origin.x, point.y - origin.y) > 8 { self.checkEdge() }
        }
      }
      self.edgeTimer = timer
      RunLoop.main.add(timer, forMode: .common)
    }
  }
  static func edgeFrame(_ screen: NSRect, point: NSPoint, size: NSSize) -> NSRect? {
    guard screen.contains(point), point.x >= screen.maxX - 10 else { return nil }
    let y = min(max(screen.minY, point.y - size.height / 2), screen.maxY - size.height)
    return NSRect(x: screen.maxX - size.width, y: y, width: size.width, height: size.height)
  }
  private func checkEdge() {
    guard available(), state.ready, window?.isVisible != true else { return }
    let point = NSEvent.mouseLocation
    guard
      let frame = NSScreen.screens.compactMap({
        Self.edgeFrame($0.frame, point: point, size: Self.size)
      }).first
    else { return }
    show(at: frame)
    let timer = Timer(timeInterval: 0.15, repeats: true) { [weak self] timer in
      MainActor.assumeIsolated {
        guard let self, self.fromEdge, let win = self.window else {
          timer.invalidate()
          return
        }
        if NSEvent.pressedMouseButtons & 1 == 0
          || !win.frame.insetBy(dx: -48, dy: -48).contains(NSEvent.mouseLocation)
        {
          timer.invalidate()
          self.scheduleHide(after: 0.5)
        }
      }
    }
    edgeTimer = timer
    RunLoop.main.add(timer, forMode: .common)
  }
  static let size = NSSize(width: 368, height: 310)
  func makePanel() -> NSPanel {
    let panel = DropWindow(
      contentRect: NSRect(origin: .zero, size: Self.size),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    panel.owner = self
    panel.delegate = self
    panel.isReleasedWhenClosed = false
    panel.title = "Luma 快传"
    panel.isOpaque = false
    // DropFace draws the system window color inside the rounded corners.
    panel.backgroundColor = .clear
    panel.hasShadow = true
    panel.level = .floating
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
    panel.hidesOnDeactivate = false
    let host = DropHost(rootView: DropFace(model: self))
    host.owner = self
    host.registerForDraggedTypes([.fileURL, .string, .png, .tiff])
    panel.contentView = host
    return panel
  }
  func show(at frame: NSRect? = nil) {
    guard handle != nil, available() else { return }
    refresh()
    dismiss?.cancel()
    edgeTimer?.invalidate()
    fromEdge = frame != nil
    if window == nil { window = makePanel() }
    guard let window else { return }
    action("panel", frame == nil ? "open" : "closed")
    if let frame {
      window.setFrame(frame, display: true)
      window.orderFrontRegardless()
    } else {
      let point = NSEvent.mouseLocation
      if let s = NSScreen.screens.first(where: { $0.frame.contains(point) })?.visibleFrame {
        let x = min(max(s.minX + 12, point.x - Self.size.width / 2), s.maxX - Self.size.width - 12)
        window.setFrameOrigin(NSPoint(x: x, y: s.maxY - Self.size.height - 8))
      }
      window.makeKeyAndOrderFront(nil)
    }
  }
  func windowDidResignKey(_ notification: Notification) {
    if state.prompt.isEmpty && window?.attachedSheet == nil && !fromEdge { hide() }
  }
  func hide() {
    dismiss?.cancel()
    edgeTimer?.invalidate()
    fromEdge = false
    hover = false
    if state.token != 0 { action("confirm", "no", state.token) }
    action("panel", "closed")
    if window?.isVisible == true { window?.orderOut(nil) }
  }
  private func scheduleHide(after seconds: Double) {
    dismiss?.cancel()
    let work = DispatchWorkItem { [weak self] in
      if let self, !self.hover && self.state.prompt.isEmpty { self.hide() }
    }
    dismiss = work
    DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: work)
  }
  private func take(_ p: UnsafeMutablePointer<CChar>?) -> String {
    guard let p else { return "" }
    defer { luma_string_free(p) }
    return String(cString: p)
  }
  func report(_ s: String) { toast.show(String(s.prefix(56)), screen: window?.screen) }
  private func refresh() {
    guard let handle,
      let next = try? JSONDecoder().decode(
        DropState.self, from: Data(take(luma_drop_view(handle)).utf8))
    else { return }
    let wasReady = state.ready
    state = next
    if wasReady != next.ready {
      if !next.ready && fromEdge { hide() }
      updateMonitor()
    }
    let msg = take(luma_drop_notice(handle))
    if !msg.isEmpty {
      report(msg)
      if msg.hasPrefix("已送达") && state.pending == 0 { scheduleHide(after: 0.8) }
    }
  }
  @discardableResult func action(_ verb: String, _ value: String = "", _ token: Int = 0) -> Bool {
    guard let handle else { return false }
    if verb != "panel" { dismiss?.cancel() }
    if let e = luma_drop_action(handle, verb, value, token) {
      report(take(e))
      return false
    }
    return true
  }
  func copyText() {
    guard let handle else { return }
    let text = take(luma_drop_text(handle))
    if text.isEmpty { return }
    NSPasteboard.general.clearContents()
    if NSPasteboard.general.setString(text, forType: .string) {
      action("copied")
    } else {
      report("剪贴板暂不可用")
    }
  }
  func openInbox() {
    do {
      try FileManager.default.createDirectory(at: Self.downloads, withIntermediateDirectories: true)
      NSWorkspace.shared.open(Self.downloads)
    } catch { report(error.localizedDescription) }
  }
  func choose() {
    guard let window else { return }
    let p = NSOpenPanel()
    p.allowsMultipleSelection = true
    p.canChooseDirectories = true
    p.prompt = "发送"
    p.beginSheetModal(for: window) { [weak self] result in
      if result == .OK { _ = self?.send(p.urls) }
    }
  }
  @discardableResult func send(_ urls: [URL]) -> Bool {
    guard let data = try? JSONEncoder().encode(urls.map(\.path)) else { return false }
    return action("paths", String(decoding: data, as: UTF8.self))
  }
  @discardableResult func paste(_ board: NSPasteboard) -> Bool {
    guard state.prompt.isEmpty else { return false }
    guard state.ready, let handle else {
      report("请选择在线的已配对设备")
      return false
    }
    if board.availableType(from: [.fileURL]) != nil,
      let urls = board.readObjects(
        forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL], !urls.isEmpty
    {
      return send(urls)
    }
    if let png = board.data(forType: .png) {
      return png.withUnsafeBytes { raw in
        if let e = luma_drop_image(handle, raw.bindMemory(to: UInt8.self).baseAddress, raw.count) {
          report(take(e))
          return false
        }
        return true
      }
    }
    if let tiff = board.data(forType: .tiff) {
      let to = state.target
      DispatchQueue.global(qos: .userInitiated).async { [weak self] in
        let png = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:])
        DispatchQueue.main.async { [weak self] in
          guard let self, self.state.target == to, let h = self.handle, let png else {
            self?.report("图片转换失败或接收设备已变更")
            return
          }
          png.withUnsafeBytes { raw in
            if let e = luma_drop_image(h, raw.bindMemory(to: UInt8.self).baseAddress, raw.count) {
              self.report(self.take(e))
            }
          }
        }
      }
      return true
    }
    if let text = board.string(forType: .string), !text.contains("\0") {
      if board.name == .general, screenshotChange == board.changeCount,
        let last = latest(), text == last.path
      {
        return send([last])
      }
      return action("text", text)
    }
    report("请复制文件、图片或文本")
    return false
  }
}
