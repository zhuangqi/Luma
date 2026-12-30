import AppKit
import ImageIO
import SwiftUI

// Called on the Rust preparation worker. ImageIO reads the borrowed input
// synchronously and the sink takes its own copy before this function returns.
func encodeDropBitmap(
  _ bytes: UnsafePointer<UInt8>?, _ count: Int, _ context: UnsafeMutableRawPointer?,
  _ sink: LumaPngSink?
) {
  autoreleasepool {
    guard let bytes, let sink,
      let data = CFDataCreateWithBytesNoCopy(nil, bytes, count, kCFAllocatorNull),
      let source = CGImageSourceCreateWithData(data, nil),
      let info = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
      let w = info[kCGImagePropertyPixelWidth] as? Int,
      let h = info[kCGImagePropertyPixelHeight] as? Int,
      w > 0, h > 0, w <= 40_000_000 / h,
      let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
      let png = try? pngData(for: image)
    else { return }
    png.withUnsafeBytes { buffer in
      sink(context, buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count)
    }
  }
}

struct DropState: Decodable {
  struct Peer: Decodable, Identifiable {
    let id, name: String
    let online, trusted: Bool
  }
  var peers: [Peer] = []
  var target = "", status = "", prompt = "", local = "", detail = ""
  var token = 0, cancelToken = 0, pending = 0, progress = -1, texts = 0
  var notice = "", feedback = ""
  var arrivals: [Arrival] = []
  var waiting = false, autoHide = false
  var selected: Peer? { peers.first { $0.id == target && $0.trusted } }
  var ready: Bool { selected?.online == true }
  var canSend: Bool { token == 0 && ready }

  static func poll(
    _ handle: OpaquePointer, copyText: @convention(c) (UnsafePointer<CChar>?) -> UInt8
  ) throws -> Self {
    guard let json = luma_drop_poll_view(handle, copyText) else {
      throw Failure("无法读取快传状态")
    }
    defer { luma_string_free(json) }
    let data = Data(bytesNoCopy: json, count: strlen(json), deallocator: .none)
    return try JSONDecoder().decode(Self.self, from: data)
  }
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
    guard owner?.state.canSend == true else { return [] }
    owner?.hover = true
    return .copy
  }
  override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
    owner?.state.canSend == true ? .copy : []
  }
  override func draggingExited(_ sender: NSDraggingInfo?) { owner?.hover = false }
  override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
    owner?.state.canSend == true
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
  weak var notifications: TransferNotifications?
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
    if frame == nil { notifications?.requestIfNeeded() }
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
    guard let handle else { return }
    let next: DropState
    do {
      next = try DropState.poll(handle) { text in
        guard let text else { return 0 }
        return QuickDrop.writeText(String(cString: text)) ? 1 : 0
      }
    } catch {
      report("无法读取快传状态")
      return
    }
    let wasReady = state.ready
    state = next
    if !next.canSend { hover = false }
    if wasReady != next.ready {
      if !next.ready && fromEdge { hide() }
      updateMonitor()
    }
    if !next.feedback.isEmpty { report(next.feedback) }
    if !next.arrivals.isEmpty {
      if let notifications {
        notifications.post(next.arrivals)
      } else if let last = next.arrivals.last {
        showArrival(last)
      }
    }
    if next.autoHide {
      scheduleHide(after: 0.8)
    } else if next.pending > 0 || next.token != 0 || next.waiting || next.progress >= 0
      || !next.notice.isEmpty
    {
      dismiss?.cancel()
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
  static func writeText(_ text: String, to board: NSPasteboard = .general) -> Bool {
    board.clearContents()
    return board.setString(text, forType: .string)
  }
  func copyText() {
    guard let handle else { return }
    let text = take(luma_drop_text(handle))
    if text.isEmpty { return }
    if Self.writeText(text) {
      action("copied")
    } else {
      report("剪贴板暂不可用")
    }
  }
  func showArrival(_ event: Arrival) {
    toast.show(String(event.message.prefix(56)), screen: window?.screen) { [weak self] in
      self?.activate(event.kind, item: event.item)
    }
  }

  func activate(_ kind: Arrival.Kind, item: String?) {
    switch kind {
    case .files:
      if let item, let url = Arrival.existingItem(item, in: Self.downloads) {
        NSWorkspace.shared.activateFileViewerSelecting([url])
      } else {
        openInbox()
      }
    case .text:
      guard handle != nil else { report("快传已关闭"); return }
      show()
    }
  }

  func openInbox() {
    do {
      try FileManager.default.createDirectory(at: Self.downloads, withIntermediateDirectories: true)
      let values = try Self.downloads.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
      guard values.isDirectory == true, values.isSymbolicLink == false,
        NSWorkspace.shared.open(Self.downloads)
      else { report("无法打开快传接收文件夹"); return }
    } catch { report(error.localizedDescription) }
  }
  func choose() {
    guard let window, state.canSend else { return }
    let target = state.target
    let p = NSOpenPanel()
    p.allowsMultipleSelection = true
    p.canChooseDirectories = true
    p.prompt = "发送"
    p.beginSheetModal(for: window) { [weak self] result in
      guard let self, result == .OK else { return }
      guard self.state.target == target else {
        self.report("接收设备已切换，请重新选择文件")
        return
      }
      _ = self.send(p.urls)
    }
  }
  @discardableResult func send(_ urls: [URL]) -> Bool {
    guard state.canSend else { return false }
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
    if board.name == .general, screenshotChange == board.changeCount,
      let last = latest(), FileManager.default.fileExists(atPath: last.path),
      board.availableType(from: [.png]) != nil || board.string(forType: .string) == last.path
    {
      return send([last])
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
      return tiff.withUnsafeBytes { raw in
        if let e = luma_drop_bitmap(
          handle, raw.bindMemory(to: UInt8.self).baseAddress, raw.count, encodeDropBitmap)
        {
          report(take(e))
          return false
        }
        return true
      }
    }
    if let text = board.string(forType: .string), !text.contains("\0") {
      return action("text", text)
    }
    report("请复制文件、图片或文本")
    return false
  }
}
