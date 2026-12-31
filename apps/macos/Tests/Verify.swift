import AppKit
import Carbon.HIToolbox
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import UserNotifications

private func expect(_ condition: @autoclosure () -> Bool, _ text: String) throws {
  if !condition() { throw Failure("FAIL: " + text) }
}

// An asymmetric source detects output flips. No screen is read and no global clipboard is touched.
private func fixture(_ w: Int = 1440, _ h: Int = 920) -> CGImage {
  let cs = CGColorSpace(name: CGColorSpace.sRGB)!
  let c = CGContext(
    data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: cs,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  c.setFillColor(srgb(0xe8eef8))
  c.fill(CGRect(x: 0, y: 0, width: w, height: h))
  c.setFillColor(srgb(0x294a6e))
  c.fill(CGRect(x: 0, y: h / 2, width: w, height: h / 2))
  c.setFillColor(srgb(0x15967a))
  c.fill(CGRect(x: 0, y: h - 180, width: 320, height: 180))
  return c.makeImage()!
}
private func rgb(_ img: CGImage, x: Int, y: Int) -> UInt32 {
  let c = CGContext(
    data: nil, width: 1, height: 1, bitsPerComponent: 8, bytesPerRow: 4,
    space: CGColorSpace(name: CGColorSpace.sRGB)!,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  c.draw(
    img.cropping(to: CGRect(x: x, y: y, width: 1, height: 1))!,
    in: CGRect(x: 0, y: 0, width: 1, height: 1))
  let px = c.data!.assumingMemoryBound(to: UInt8.self)
  return UInt32(px[0]) << 16 | UInt32(px[1]) << 8 | UInt32(px[2])
}

private let out = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
  .appendingPathComponent("build")
private let dropWake = DispatchSemaphore(value: 0)

private func verifyDropBridge() throws {
  // A non-directory fails before the engine can load a real identity, access
  // Keychain, or open a socket. Exercise the production C callback and JSON.
  guard let hub = luma_drop_new("/dev/null/Luma", "/dev/null/Luma", { dropWake.signal() }) else {
    throw Failure("create Quick Drop test handle")
  }
  defer { luma_drop_free(hub) }
  try expect(dropWake.wait(timeout: .now() + 5) == .success, "transfer worker wake")
  let first = try DropState.poll(hub) { _ in fatalError("unexpected clipboard write") }
  try expect(!first.feedback.isEmpty && first.notice == first.feedback, "read startup error once")
  try expect(first.arrivals.isEmpty && !first.autoHide && !first.canSend, "idle panel state")
  try expect(first.progress == -1 && first.pending == 0 && first.texts == 0, "idle transfer counts")
  let second = try DropState.poll(hub) { _ in 0 }
  try expect(second.notice.isEmpty && second.feedback.isEmpty, "no duplicate feedback")
  try expect(first.cancelToken == second.cancelToken && first.status == second.status, "stable snapshot")
  print("PASS  Quick Drop · Rust worker wake · Swift state decoding · single delivery")
}

private func verifyArrivals() throws {
  let input = #"[{"kind":"files","message":"已收到","item":"文件 (1).png"},{"kind":"text","message":"可直接粘贴"},{"kind":"files","message":"已收到 2 个项目","item":null}]"#
  let batch = try JSONDecoder().decode([Arrival].self, from: Data(input.utf8))
  let a = batch[0].content, b = batch[1].content, c = batch[2].content
  try expect(a.userInfo["item"] as? String == "文件 (1).png", "final local filename")
  try expect(b.userInfo["kind"] as? String == "text" && b.body == "可直接粘贴", "text status")
  try expect(b.userInfo["item"] as? String == "" && c.userInfo["item"] as? String == "", "no stale path")

  let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
  let fm = FileManager.default
  try fm.createDirectory(at: folder, withIntermediateDirectories: true)
  defer { try? fm.removeItem(at: folder) }
  let file = folder.appendingPathComponent("文件 (1).png")
  try Data().write(to: file)
  try fm.createDirectory(at: folder.appendingPathComponent("project"), withIntermediateDirectories: true)
  try fm.createSymbolicLink(at: folder.appendingPathComponent("link"), withDestinationURL: file)
  try expect(Arrival.existingItem(file.lastPathComponent, in: folder)?.path == file.path, "reveal file")
  try expect(Arrival.existingItem("project", in: folder) != nil, "reveal folder")
  for name in ["", ".", "..", "../tmp", "/tmp", "link", "missing", "C:\\test"] {
    try expect(Arrival.existingItem(name, in: folder) == nil, "inbox fallback for \(name)")
  }
  print("PASS  Notifications · routing · renamed files · directories · unsafe or missing targets")
}

@MainActor private func verifyQuitDuringSave() throws {
  for var state in [AppActivity.idle, .checkingAccess, .capturing, .restarting] {
    try expect(state.requestTermination() == .terminateNow, "only a save defers quitting")
  }
  for success in [true, false] {
    var state = AppActivity.saving
    try expect(state.finishSaving(success: success) == nil, "ordinary save needs no quit reply")
    try expect(state == .idle, "ordinary save resets activity")
    state = .saving
    try expect(state.requestTermination() == .terminateLater, "wait for the PNG write")
    try expect(state.requestTermination() == .terminateLater, "repeated quit still waits")
    try expect(state.finishSaving(success: success) == success, "cancel quit if the write fails")
    try expect(
      state == .idle && state.requestTermination() == .terminateNow, "quit after completion")
  }
  print("PASS  Quit during save · wait for write · keep open on failure")
}

@MainActor private func verifyCleanupSchedule() throws {
  let schedule = CleanupSchedule()
  var fired = 0
  schedule.schedule(after: 0) { fired += 1 }
  try expect(schedule.timer == nil, "never expire does not arm a timer")
  schedule.schedule(after: 300) { fired += 1 }
  let original = schedule.timer
  for _ in 0..<1000 {
    schedule.schedule(after: 300) { fired += 1 }
  }
  try expect(schedule.timer === original, "new screenshots preserve the earliest deadline")
  schedule.schedule(after: 60) { fired += 1 }
  try expect(original?.isValid == false && schedule.timer?.isValid == true, "earlier deadline wins")
  schedule.timer?.fire()
  try expect(fired == 1 && schedule.timer == nil, "fire once")
  schedule.schedule(after: 60) { fired += 1 }
  let pending = schedule.timer
  schedule.cancel()
  try expect(pending?.isValid == false && schedule.timer == nil, "policy change disarms timer")
  print("PASS  Cleanup · earliest deadline · repeated saves · cancellation")
}

private func convertedBitmap(_ input: Data) -> Data? {
  var output: Data?
  withUnsafeMutablePointer(to: &output) { result in
    input.withUnsafeBytes { bytes in
      encodeDropBitmap(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, result) {
        context, png, count in
        guard let context, let png else { return }
        context.assumingMemoryBound(to: Data?.self).pointee = Data(bytes: png, count: count)
      }
    }
  }
  return output
}

@MainActor private func verifyBitmap() async throws {
  let tiff = NSBitmapImageRep(cgImage: fixture(420, 300)).tiffRepresentation!
  let result = await Task.detached { convertedBitmap(tiff) }.value
  guard let result, result.starts(with: [137, 80, 78, 71, 13, 10, 26, 10]),
    let image = NSBitmapImageRep(data: result)?.cgImage
  else { throw Failure("TIFF conversion failed") }
  try expect(image.width == 420 && image.height == 300, "bitmap dimensions")
  try expect(rgb(image, x: 10, y: 10) == 0x15967a, "bitmap orientation and color")
  try expect(convertedBitmap(Data("invalid".utf8)) == nil, "reject malformed bitmaps")
  print("PASS  Background TIFF conversion · orientation · invalid data")
}

private func verifyWindowGeometry() throws {
  let display = CGRect(x: -720, y: -40, width: 720, height: 460)
  let rects = Screens.windowRects(
    [
      CGRect(x: -730, y: -60, width: 40, height: 120),
      CGRect(x: -699.75, y: -19.25, width: 100.25, height: 80.25),
      CGRect(x: -100, y: 350, width: 180, height: 100),
      CGRect(x: 0, y: -20, width: 200, height: 20),
      CGRect(x: -0.45, y: 0, width: 25, height: 30),
    ], display: display, pixels: CGSize(width: 1440, height: 690))
  try expect(
    rects.map(\.rect) == [
      CGRect(x: 0, y: 0, width: 60, height: 150),
      CGRect(x: 41, y: 31, width: 200, height: 121),
      CGRect(x: 1240, y: 585, width: 200, height: 105),
    ], "clip to the display, round each edge, drop slivers and preserve front-to-back order")
  let model = CanvasModel(fixture(1440, 690), size: display.size, windowRects: rects)
  try expect(
    model.windowPreview(at: CGPoint(x: 25, y: 40)) == CGRect(x: 0, y: 0, width: 30, height: 100),
    "overlap picks the front window in view points")
  try expect(model.snapshot() == nil, "a window preview is not a selection")
  print("PASS  Window geometry · negative origin · mixed scales · clipped edges · overlap")
}

@MainActor private func verifyCore() throws {
  let model = CanvasModel(fixture(), size: CGSize(width: 720, height: 460))
  let h = model.raw
  luma_down(h, model.pixel(CGPoint(x: 630, y: 365)))
  luma_drag(h, model.pixel(CGPoint(x: 140, y: 120)))
  luma_up(h, model.pixel(CGPoint(x: 80, y: 60)))
  try expect(model.selection == CGRect(x: 80, y: 60, width: 550, height: 305), "reverse selection")
  let raw = try model.snapshot()!.rendered()
  try expect(raw.width == 1100 && raw.height == 610, "2x crop")
  try expect(rgb(raw, x: 0, y: 0) == 0x15967a, "top-left source")
  luma_tool(h, DrawMode.pen, 0xff514c, 6)
  luma_down(h, LumaPoint(x: 210, y: 200))
  luma_drag(h, LumaPoint(x: 270, y: 200))
  luma_up(h, LumaPoint(x: 330, y: 200))
  try expect(model.state.count == 1, "pen commit")
  luma_undo(h)
  try expect(model.state.count == 0 && model.state.redo != 0, "undo")
  luma_redo(h)
  let snapshot = model.snapshot()!
  luma_clear(h)
  try expect(model.state.count == 0 && snapshot.strokes.count == 1, "snapshot owns its strokes")
  let png = try snapshot.png()
  let tmp = FileManager.default.temporaryDirectory.appendingPathComponent(
    "Luma 测试 \(UUID().uuidString)")
  defer { try? FileManager.default.removeItem(at: tmp) }
  let library = Library(
    folder: tmp.appendingPathComponent("图片"), receipts: tmp.appendingPathComponent("private"))
  let saved = try library.save(png)
  let file = try Data(contentsOf: saved.url)
  try expect(file == png && saved.tracked, "PNG + receipt")
  let source = CGImageSourceCreateWithURL(saved.url as CFURL, nil)!
  let pic = CGImageSourceCreateImageAtIndex(source, 0, nil)!
  try expect(rgb(pic, x: 85, y: 80) == 0xff514c, "stroke position")
  try expect(rgb(pic, x: 85, y: 530) == 0xe8eef8, "not flipped")
  try expect(rgb(pic, x: 0, y: 0) == 0x15967a, "background is intact")
  try expect(library.sweep(seconds: 0).moved == 0, "never expire")
  let cancelled = Progress(totalUnitCount: 1)
  cancelled.cancel()
  let stopped = library.sweep(seconds: 3600, progress: cancelled)
  try expect(
    stopped.moved == 0 && stopped.failures == 0 && stopped.next_secs == 0,
    "cancelled cleanup leaves pending receipts for the next policy")
  let sweep = library.sweep(seconds: 3600)
  try expect(
    sweep.moved == 0 && sweep.next_secs > 3500 && sweep.next_secs <= 3600, "retention timer")
  let blocked = tmp.appendingPathComponent("blocked-receipts")
  try Data("unrelated".utf8).write(to: blocked)
  let untracked = try Library(folder: library.folder, receipts: blocked).save(png)
  let untrackedBytes = try Data(contentsOf: untracked.url)
  try expect(!untracked.tracked && untrackedBytes == png, "unavailable receipts preserve the PNG")
  try expect((try? Shortcut.parse(9, [.command])) == nil, "preserve paste")
  try expect((try? Shortcut.parse(0, [])) == nil, "require modifier")
  try expect((try? Shortcut.parse(0, [.option])) == .initial, "default shortcut")
  let chord = try Shortcut.parse(103, [.command, .option, .control, .shift])
  try expect(chord.description == "⌃⌥⇧⌘ F11", "menu and keycaps preserve modifier order")
  let suite = "test.luma." + UUID().uuidString
  let defaults = UserDefaults(suiteName: suite)!
  defer { defaults.removePersistentDomain(forName: suite) }
  let p = Preferences(defaults: defaults)
  try expect(p.borderRGB == 0xffffff && p.inkRGB == 0xff514c, "white selection and red ink")
  p.borderRGB = 0x000000
  p.inkRGB = 0xe37509
  p.saveShortcut = { _, _ in true }
  p.setShortcut(try .parse(4, [.option, .control]))
  p.setRetention(7200)
  let restored = Preferences(defaults: defaults)
  try expect(
    restored.shortcut(.capture) == p.shortcut(.capture) && restored.seconds == 7200,
    "settings round trip")
  try expect(restored.borderRGB == 0 && restored.inkRGB == 0xe37509, "independent saved colors")
  defaults.set(-1, forKey: "borderRGB")
  defaults.set(0x1000000, forKey: "inkRGB")
  let fallback = Preferences(defaults: defaults)
  try expect(
    fallback.borderRGB == 0xffffff && fallback.inkRGB == 0xff514c, "invalid color fallback")
  restored.setShortcut(.initial)
  try expect(
    restored.shortcut(.capture) == p.shortcut(.capture) && !restored.error.isEmpty,
    "registration conflict keeps previous key")
  print(
    "PASS  Swift ↔ Rust · reverse 2x crop · ink coordinates · undo/redo · PNG round trip · receipt · schedule · preferences"
  )
}

private func streamError(_ code: SCStreamError.Code) -> NSError {
  NSError(domain: SCStreamError.errorDomain, code: code.rawValue)
}

@MainActor private func verifyAccess() async throws {
  var allowed = false
  var requests = 0
  let access = ScreenAccess(preflight: { allowed })
  access.refresh()
  try expect(access.status == .unknown && !access.checking, "negative preflight is inconclusive")
  let width = try await access.perform {
    requests += 1
    return 720
  }
  access.refresh()
  try expect(
    width == 720 && requests == 1 && access.status == .verified,
    "SCK can succeed despite a stale preflight")
  let declined = streamError(.userDeclined)
  let wrapped = NSError(domain: "test", code: 50, userInfo: [NSUnderlyingErrorKey: declined])
  do {
    try await access.check { throw wrapped }
    throw Failure("probe should have failed")
  } catch {
    try expect(ScreenAccess.Issue(error) == .denied, "wrapped SCK denial propagated")
  }
  access.refresh()
  try expect(
    access.status == .denied && !access.checking, "show recovery actions after actual denial")
  allowed = true
  access.refresh()
  try expect(access.status == .allowed, "activation notices a new grant")
  do {
    try await access.perform { throw declined }
    throw Failure("operation should have failed")
  } catch {
    try expect(
      access.status == .restart && ScreenAccess.Issue(error) == .denied, "grant may need a relaunch"
    )
  }
  try await access.check {
    try expect(access.checking, "probe in flight")
    try await access.check { throw Failure("concurrent probe must be ignored") }
  }
  try expect(access.status == .verified && !access.checking, "recheck recovered")
  for error in [
    streamError(.noDisplayList), streamError(.missingEntitlements),
    NSError(domain: "other", code: declined.code),
  ] {
    do {
      try await access.check { throw error }
      throw Failure("error not propagated")
    } catch let actual as NSError {
      try expect(
        actual == error && ScreenAccess.Issue(actual) == .other && access.status == .verified,
        "unrelated errors do not invalidate permissions")
    }
  }
  try expect(ScreenAccess.Issue(streamError(.userStopped)) == .cancelled, "user cancellation")
  try expect(ScreenAccess.Issue(CancellationError()) == .cancelled, "task cancellation")
  allowed = false
  access.refresh()
  try expect(access.status == .unknown, "revoked access is not cached")
  let nextLaunch = ScreenAccess(preflight: { false })
  nextLaunch.refresh()
  try expect(nextLaunch.status == .unknown, "authorization does not leak across launches")
  print(
    "PASS  Screen access · stale preflight · denial · restart · recheck · revocation · unrelated failures"
  )
}

@MainActor @discardableResult private func render(_ view: NSView, _ name: String) throws -> CGImage
{
  view.layoutSubtreeIfNeeded()
  view.displayIfNeeded()
  CATransaction.flush()
  guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else {
    throw Failure("Unable to create fixture")
  }
  view.cacheDisplay(in: view.bounds, to: rep)
  try rep.representation(using: .png, properties: [:])!.write(
    to: out.appendingPathComponent(name + ".png"))
  return rep.cgImage!
}

@MainActor private func verifyDrop() throws {
  let screen = NSRect(x: -1440, y: -400, width: 1440, height: 900)
  try expect(
    QuickDrop.edgeFrame(screen, point: NSPoint(x: -20, y: 20), size: QuickDrop.size) == nil,
    "edge only")
  for y in [-399, 20, 499] {
    let pt = NSPoint(x: -1, y: y)
    let frame = QuickDrop.edgeFrame(screen, point: pt, size: QuickDrop.size)!
    try expect(
      screen.contains(frame) && frame.contains(pt), "edge under cursor on auxiliary display")
  }
  let model = QuickDrop()
  model.icon = lumaMenuIcon(in: out.deletingLastPathComponent().appendingPathComponent("assets"))
  model.state.peers = [.init(id: "abcde", name: "工作室 PC", online: true, trusted: true)]
  model.state.target = "abcde"
  model.directShortcut = ShortcutAction.direct.initial
  model.latest = { out.appendingPathComponent("test-selection.png") }
  try expect(model.state.ready, "paired target")
  let panel = model.makePanel()
  defer { panel.close() }
  let face = panel.contentView!
  func preview(_ name: String, dark: Bool = false) throws {
    panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    try expect(face.fittingSize == QuickDrop.size, "drop panel geometry")
    try render(face, name)
  }
  try preview("test-drop")
  try preview("test-drop-dark", dark: true)
  model.state.progress = 62
  model.state.pending = 2
  model.state.status = "发往 工作室 PC · 设计素材.zip"
  model.state.detail = "62%  ·  106.8 MB/s  ·  1536.0 MB"
  try preview("test-drop-progress")
  model.state.waiting = true
  model.state.status = "等待网络恢复 · 发往 工作室 PC"
  model.state.detail = "中断前进度 62%  ·  联网后自动续传"
  try preview("test-drop-waiting")
  model.state.pending = 0
  model.state.status = "等待恢复接收 · 工作室 PC"
  model.state.detail = "已保存 62%  ·  对方上线后自动续传"
  try preview("test-drop-restart", dark: true)
  model.state.progress = -1
  model.state.pending = 2
  model.state.status = "等待设备上线 · 工作室 PC"
  model.state.detail = "已保留上次任务  ·  连接后自动续传"
  try preview("test-drop-queued")
  model.state.waiting = false
  model.state.token = 1
  model.state.prompt = "工作室 PC · 123456"
  try preview("test-drop-pair", dark: true)
  model.state.target = "missing"
  try expect(!model.state.ready, "no automatic fallback to another device")
  print("PASS  Quick Drop · pinned device · auxiliary display edge · light/dark")
}

@MainActor private func verifyFeatureMenu() throws {
  let suite = "test.luma.features." + UUID().uuidString
  let store = UserDefaults(suiteName: suite)!
  defer { store.removePersistentDomain(forName: suite) }
  let model = Preferences(defaults: store)
  let target = App()
  func menu() -> NSMenu {
    App.makeStatusMenu(model, target: target, hasScreenshot: true)
  }
  let panel = ShortcutAction.panel.initial
  let direct = ShortcutAction.direct.initial
  try expect(model.requestedShortcuts == [.capture: .initial], "no LAN keys before opt-in")
  try expect(menu().item(withTitle: "局域网快传") == nil, "no disabled menu item")
  model.transferEnabled = true
  let full = menu()
  full.update()
  let items = full.items.filter { !$0.isSeparatorItem }
  try expect(full.size.width > 0 && full.size.height > 0, "native menu layout")
  try expect(items.allSatisfy { $0.isEnabled }, "AppKit enables all displayed menu actions")
  let firstUse = App.makeStatusMenu(model, target: target, hasScreenshot: false)
  try expect(
    firstUse.items.filter { !$0.isSeparatorItem }.map(\.title) == [
      "开始截图", "局域网快传", "打开文件夹", "设置…", "退出 Luma",
    ], "compact menu before the first screenshot")
  try expect(
    items.map(\.title) == ["开始截图", "局域网快传", "复制上次截图路径", "打开文件夹", "设置…", "退出 Luma"],
    "actions before files")
  try expect(
    items[0].keyEquivalent == "a" && items[0].keyEquivalentModifierMask == .option,
    "native capture shortcut")
  try expect(
    items[1].keyEquivalent.lowercased() == "s"
      && items[1].keyEquivalentModifierMask.contains([.option, .shift]),
    "panel key is distinct from direct")
  let folders = items[3].submenu
  folders?.update()
  try expect(folders?.items.map(\.title) == ["截图文件夹", "快传接收文件夹"], "one folder submenu")
  try expect(
    folders?.items.allSatisfy({ $0.isEnabled && $0.action != nil }) == true,
    "both folder commands are active")
  try expect(
    model.requestedShortcuts == [.capture: .initial, .panel: panel, .direct: direct],
    "three separate global shortcuts")
  model.saveShortcut = { _, _ in true }
  model.setShortcut(direct, for: .panel)
  try expect(!model.error.isEmpty && model.shortcut(.panel) == panel, "reject duplicate direct key")
  let custom = try Shortcut.parse(4, [.option, .control])
  model.setShortcut(custom, for: .panel)
  try expect(menu().item(withTitle: "局域网快传")?.keyEquivalent == "h", "panel menu updates")
  model.conflicts = [.panel]
  try expect(
    menu().item(withTitle: "局域网快传")?.keyEquivalent == "", "no fake shortcut if registration failed")
  model.conflicts = []
  model.directEnabled = false
  model.edgeEnabled = false
  model.captureEnabled = false
  try expect(model.requestedShortcuts == [.panel: custom], "panel only")
  try expect(
    menu().item(withTitle: "打开文件夹")?.submenu == nil && menu().item(withTitle: "复制上次截图路径") == nil,
    "single destination without stale capture action")
  let restored = Preferences(defaults: store)
  try expect(
    restored.requestedShortcuts == [.panel: custom] && !restored.edgeEnabled
      && !restored.directEnabled, "restore switches and shortcuts")
  model.transferEnabled = false
  try expect(
    menu().items.map(\.title) == ["设置…", "退出 Luma"] && model.requestedShortcuts.isEmpty,
    "settings stay reachable with both off")
  model.transferEnabled = true
  try expect(
    !model.edgeEnabled && !model.directEnabled && model.shortcut(.panel) == custom,
    "preserve child choices on resume")
  print("PASS  Menu · folder grouping · feature switches · shortcut persistence and conflicts")
}

@MainActor private func verifyUI() throws {
  let app = NSApplication.shared
  app.setActivationPolicy(.accessory)
  app.finishLaunching()
  try verifyFeatureMenu()
  try verifyDrop()
  app.applicationIconImage = NSImage(contentsOf: out.appendingPathComponent("Luma.icns"))
  let menuIcon = lumaMenuIcon(in: out.deletingLastPathComponent().appendingPathComponent("assets"))
  try expect(menuIcon?.isTemplate == true, "monochrome menu icon")
  try expect(menuIcon?.size == NSSize(width: 20, height: 18), "menu icon fits the status bar")
  let board = NSPasteboard.withUniqueName()
  defer { board.releaseGlobally() }
  let url = out.appendingPathComponent("临时 测试.png")
  let clipboardPNG = try pngData(for: fixture(32, 24))
  var shotClipboard = ScreenshotClipboard(url: url, png: clipboardPNG)
  try expect(shotClipboard.update(for: "example.editor", board: board), "copy screenshot")
  try expect(board.data(forType: .png) == clipboardPNG, "original PNG bytes")
  try expect(board.string(forType: .string) == nil, "no path outside terminals")
  let imageChange = board.changeCount
  try expect(shotClipboard.update(for: "other.app", board: board), "same format")
  try expect(board.changeCount == imageChange, "avoid redundant writes")
  try expect(shotClipboard.update(for: "com.apple.Terminal", board: board), "switch to terminal")
  try expect(board.string(forType: .string) == url.path, "terminal gets absolute path")
  try expect(board.data(forType: .png) == nil, "no image in terminal")
  try expect(shotClipboard.update(for: nil, board: board), "unknown app gets image")
  try expect(board.data(forType: .png) == clipboardPNG, "switch back to image")
  try expect(board.string(forType: .string) == nil, "path removed")
  try expect(board.string(forType: .fileURL) == nil, "screenshot is not a file drop")
  try expect(Library.copyPath(url, to: board), "copy")
  try expect(board.data(forType: .png) == nil, "copy path explicitly removes image")
  try expect(board.string(forType: .string) == url.path, "absolute plain text with spaces")
  try expect(board.string(forType: .fileURL) == nil, "no file URL")
  let received = "你好 👋\nMac ⇄ PC"
  try expect(QuickDrop.writeText(received, to: board), "copy received text")
  try expect(!shotClipboard.update(for: "com.apple.Terminal", board: board), "stop after new copy")
  try expect(board.string(forType: .string) == received, "received text replaces screenshot path")
  let hk = HotKey()
  let test = try Shortcut.parse(103, [.command, .option, .control, .shift])
  try expect(hk.register(test), "register a global shortcut")
  var activations = 0
  hk.trigger = { activations += 1 }
  func hotkeyEvent(_ flags: NSEvent.ModifierFlags, repeated: Bool = false) -> NSEvent {
    NSEvent.keyEvent(
      with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
      windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
      isARepeat: repeated, keyCode: 103)!
  }
  let modifiers: NSEvent.ModifierFlags = [.command, .option, .control, .shift]
  try expect(hk.handleLocal(hotkeyEvent(modifiers)) && activations == 1, "settings key-down")
  try expect(
    hk.handleLocal(hotkeyEvent(modifiers, repeated: true)) && activations == 1, "no repeat")
  try expect(
    !hk.handleLocal(hotkeyEvent([.control])) && activations == 1, "preserve unrelated keys")
  hk.unregister()
  try expect(!hk.handleLocal(hotkeyEvent(modifiers)), "unregistered shortcuts ignored")
  let newHotkey = HotKey()
  try expect(newHotkey.register(test), "release shortcut before relaunch")
  newHotkey.unregister()
  let bindings = ShortcutBindings()
  var actions: [ShortcutAction] = []
  bindings.trigger = { actions.append($0) }
  let other = try Shortcut.parse(103, [.command, .control, .option])
  try expect(
    bindings.update([.panel: test, .direct: other]).isEmpty, "independent panel and direct keys")
  _ = bindings.handleLocal(hotkeyEvent(modifiers))
  _ = bindings.handleLocal(hotkeyEvent([.command, .control, .option]))
  try expect(actions == [.panel, .direct], "open panel and direct send have different callbacks")
  func carbonPress(_ action: ShortcutAction, generation: UInt32 = 1) throws {
    var event: EventRef?
    guard
      CreateEvent(
        nil, OSType(kEventClassKeyboard), UInt32(kEventHotKeyPressed), 0,
        0, &event) == noErr, let event
    else { throw Failure("Unable to create hot key fixture") }
    defer { ReleaseEvent(event) }
    var id = EventHotKeyID(signature: action.signature, id: generation)
    try expect(
      SetEventParameter(
        event, EventParamName(kEventParamDirectObject),
        EventParamType(typeEventHotKeyID), MemoryLayout<EventHotKeyID>.size, &id) == noErr,
      "attach hotkey action")
    _ = SendEventToEventTarget(event, GetApplicationEventTarget())
  }
  actions = []
  try carbonPress(.panel)
  try carbonPress(.direct)
  try expect(
    actions == [.panel, .direct], "separate Carbon event signatures route to the correct action")
  try expect(
    bindings.update([.panel: test, .direct: other, .capture: test]) == [.capture],
    "activation collision cannot steal another action")
  _ = bindings.update([.panel: test])
  try carbonPress(.direct)
  try expect(actions == [.panel, .direct], "stale direct event ignored after disabling")
  try expect(
    !bindings.handleLocal(hotkeyEvent([.command, .control, .option])),
    "disabled direct shortcut released")
  _ = bindings.update([:])
  try expect(!bindings.handleLocal(hotkeyEvent(modifiers)), "panel shortcut released")
  try expect(hk.register(test), "recover shortcut on failed relaunch")
  let front = CGRect(x: 70, y: 70, width: 580, height: 295)
  let back = CGRect(x: 20, y: 40, width: 680, height: 380)
  let view = CaptureView(
    image: fixture(), size: NSSize(width: 720, height: 460),
    windowRects: [
      LumaRect(x: 140, y: 140, w: 1160, h: 590),
      LumaRect(x: 40, y: 80, w: 1360, h: 760),
    ])
  let w = NSWindow(
    contentRect: view.bounds, styleMask: .borderless, backing: .buffered, defer: false)
  w.isReleasedWhenClosed = false
  w.contentView = view
  w.makeFirstResponder(view)
  func mouse(_ type: NSEvent.EventType, _ x: CGFloat, _ y: CGFloat) {
    let event = NSEvent.mouseEvent(
      with: type, location: NSPoint(x: x, y: 460 - y), modifierFlags: [], timestamp: 0,
      windowNumber: w.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 0.75)!
    switch type {
    case .mouseMoved: view.mouseMoved(with: event)
    case .leftMouseDown: view.mouseDown(with: event)
    case .leftMouseDragged: view.mouseDragged(with: event)
    default: view.mouseUp(with: event)
    }
  }
  func key(_ code: UInt16, _ flags: NSEvent.ModifierFlags = []) {
    let e = NSEvent.keyEvent(
      with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
      windowNumber: w.windowNumber, context: nil, characters: "x", charactersIgnoringModifiers: "x",
      isARepeat: false, keyCode: code)!
    view.keyDown(with: e)
  }
  let otherDisplay = CanvasModel(view.model.image, size: view.bounds.size)
  luma_all(otherDisplay.raw)
  luma_down(otherDisplay.raw, LumaPoint(x: 120, y: 120))
  luma_up(otherDisplay.raw, LumaPoint(x: 210, y: 190))
  var clicked: Snapshot?
  var ocr: Snapshot?
  var requestedTranslation = false
  view.onOCR = { ocr = $0; requestedTranslation = $1 }
  view.onActivate = { luma_clear(otherDisplay.raw) }
  view.onSave = { clicked = $0 }
  view.hover(at: CGPoint(x: 90, y: 90))
  try expect(view.windowPreview == front && view.toolbar.isHidden, "preview before the first move")
  key(36)
  try expect(clicked == nil && !view.model.state.area.valid, "return ignores a preview")
  key(17)
  try expect(ocr == nil, "OCR ignores a window preview")
  let previewImage = try render(view, "test-window-preview")
  let previewScale = previewImage.width / 720
  try expect(
    rgb(previewImage, x: 70 * previewScale, y: 156 * previewScale) == 0xffffff,
    "candidate outline matches the crop border")
  mouse(.mouseMoved, 50, 140)
  try expect(view.windowPreview == back, "hover switches windows")
  view.hover(at: nil)
  try expect(
    view.windowPreview == nil && otherDisplay.state.count == 1,
    "hover and exit keep the other display's annotations")
  mouse(.leftMouseDown, 71, 71)
  mouse(.leftMouseDragged, 69, 69)
  try expect(view.windowPreview == front && view.toolbar.isHidden, "press locks the actual target")
  mouse(.leftMouseUp, 69, 69)
  try expect(
    view.windowPreview == nil && view.model.selection == front && !view.toolbar.isHidden
      && view.model.state.mode == DrawMode.rectangle && !otherDisplay.state.area.valid,
    "a click selects a window and enables annotations")
  mouse(.leftMouseDown, 150, 140)
  mouse(.leftMouseUp, 250, 190)
  mouse(.mouseMoved, 50, 50)
  try expect(view.windowPreview == nil && view.model.state.count == 1, "hover preserves annotated area")
  key(17)
  try expect(ocr?.area == view.model.state.area.rect && clicked == nil, "OCR uses the committed crop")
  try expect(!requestedTranslation, "plain T only extracts text")
  key(17, [.shift])
  try expect(requestedTranslation, "shift T translates the same crop")
  if let screen = NSScreen.main, let ocr, let preview = ocr.image.cropping(to: ocr.area) {
    let text = "文字\n    Q4_2026.xlsx"
    let result = OCRResultWindow(screen: screen)
    try expect(OCRLanguage.names[OCRLanguage.target(for: "待机私有内存 46.7 MiB")] == "英语",
      "Chinese text with units targets English")
    try expect(OCRLanguage.names[OCRLanguage.target(for: "Copy text")] == "简体中文",
      "English text targets Simplified Chinese")
    let block = TranslatedBlock(x: 10, y: 10, w: 140, h: 42, extra: 0, bg: 0x185bb2,
      ink: 0xffffff, title: false, centered: true, text: "复制文本")
    let translated = try TranslatedBlock.render([block], on: preview)
    view.showTranslation(translated)
    guard let toggle = view.toolbar.subviews.first(where: {
      $0.accessibilityLabel()?.hasPrefix("显示原图") == true
    }) else { throw Failure("Missing translation toggle") }
    let toggleRect = toggle.convert(toggle.bounds, to: view)
    mouse(.mouseMoved, toggleRect.midX, toggleRect.midY)
    try expect(view.toolbarTip.text == "显示原图  ⇧T", "hover describes the translation toggle")
    key(36)
    guard let translatedShot = clicked else { throw Failure("Missing translated selection") }
    let exported = try translatedShot.rendered()
    try expect(rgb(exported, x: 11, y: 11) == 0x185bb2, "export uses translated crop")
    clicked = nil
    requestedTranslation = false
    key(17, [.shift])
    try expect(view.toolbarTip.text == "截图翻译  ⇧T", "tooltip updates under a stationary cursor")
    mouse(.mouseMoved, 50, 50)
    key(36)
    try expect(!requestedTranslation && clicked?.translated == nil, "toggle restores source without a request")
    clicked = nil
    result.append(OCRPage(text: text, image: preview))
    guard let root = result.contentView, let editor = result.initialFirstResponder as? NSTextView,
      let image = root.subviews.compactMap({ $0 as? NSImageView }).first
    else { throw Failure("Missing result preview or editor") }
    let buttons = root.subviews.flatMap { $0.subviews }.compactMap { $0 as? NSButton }
    try expect(buttons.map { $0.title } == ["复制全文"], "single copy action")
    let actions = root.subviews.flatMap { $0.subviews }.compactMap { $0 as? NSStackView }
      .flatMap { $0.arrangedSubviews }.compactMap { $0 as? NSButton }
    try expect(actions.count == 10 && actions.allSatisfy { $0.toolTip != nil },
      "complete viewer toolbar with tooltips")
    try expect(result.sheetParent == nil && editor.isEditable && editor.string == text,
      "independent editable OCR result preserves line breaks")
    for width in [540, 960] {
      result.setContentSize(NSSize(width: CGFloat(width), height: 400))
      root.layoutSubtreeIfNeeded()
      try expect(image.frame.width > 0 && image.frame.maxX <= editor.convert(editor.bounds, to: root).minX,
        "result preview stays to the left of editable text")
    }
    result.close()
  }
  view.ocrRequest = UUID()
  key(36)
  key(53)
  try expect(
    clicked == nil && view.ocrRequest == nil && view.model.state.count == 1,
    "escape cancels OCR without saving or discarding annotations")
  key(36)
  guard let clicked else { throw Failure("window selection did not finish") }
  let crop = try clicked.rendered()
  try expect(
    crop.width == 1160 && crop.height == 590 && rgb(crop, x: 0, y: 0) == 0x15967a,
    "2x window export uses source pixels without the preview outline")
  key(45)
  try expect(view.windowPreview == back && view.toolbar.isHidden, "reset restores the current hover")
  mouse(.leftMouseDown, 70, 70)
  mouse(.leftMouseDragged, 600, 310)
  try expect(
    view.windowPreview == nil && view.model.selection == CGRect(x: 70, y: 70, width: 530, height: 240),
    "dragging from inside a window selects freely")
  mouse(.leftMouseUp, 650, 365)
  try expect(
    view.model.selection == NSRect(x: 70, y: 70, width: 580, height: 295),
    "view event coordinate conversion")
  try expect(!view.toolbar.isHidden, "toolbar appears")
  try expect(view.model.state.mode == DrawMode.rectangle, "default rectangle after selecting")
  try expect(view.model.state.rgb == Preferences.defaultInk, "default ink after selecting")
  let selectionImage = try render(view, "test-selection")
  let factor = selectionImage.width / 720
  try expect(
    rgb(selectionImage, x: 70 * factor, y: 156 * factor) == 0xffffff,
    "white crop border on dark content")
  try expect(
    rgb(selectionImage, x: 70 * factor, y: 315 * factor) == 0xffffff,
    "white crop border on light content")
  view.action(.color(0xffcd31))
  let tools = view.toolbar.subviews.compactMap { $0 as? NSButton }
  for name in ["撤销", "重做", "重选", "提取文字", "截图翻译", "取消", "完成"] {
    try expect(tools.contains { $0.image != nil && $0.accessibilityLabel()?.hasPrefix(name) == true },
      "action icon and tooltip for \(name)")
  }
  guard let undo = tools.first(where: { $0.accessibilityLabel()?.hasPrefix("撤销") == true }),
    let redo = tools.first(where: { $0.accessibilityLabel()?.hasPrefix("重做") == true })
  else { throw Failure("missing history buttons") }
  // Both arrows cross the center column. Check the rendered symbol, not just isEnabled.
  func arrowBrightness(_ button: NSButton, in image: CGImage) -> UInt32 {
    let rect = button.convert(button.bounds, to: view)
    let x = Int(rect.midX) * factor
    return (Int(rect.minY) * factor..<Int(rect.maxY) * factor)
      .map { rgb(image, x: x, y: $0) >> 16 }.max() ?? 0
  }
  for button in [undo, redo] {
    try expect(!button.isEnabled && (50...160).contains(arrowBrightness(button, in: selectionImage)),
      "disabled history icons are visible and gray")
  }
  let widths = tools.filter { $0.accessibilityLabel()?.hasPrefix("笔画粗细") == true }
  try expect(widths.count == 4 && view.model.state.width == 3, "four presets, second selected")
  try expect(widths[0].accessibilityLabel() == "笔画粗细 3 px", "width tooltip uses 2x source pixels")
  for button in tools {
    let rect = button.convert(button.bounds, to: view)
    mouse(.mouseMoved, rect.midX, rect.midY)
    let tip = view.toolbarTip
    try expect(!tip.isHidden && tip.text == button.accessibilityLabel()
      && view.bounds.contains(tip.frame) && !view.toolbar.frame.intersects(tip.frame),
      "hover shows a visible, on-screen tooltip for every toolbar button")
  }
  try render(view, "test-toolbar-tip")
  key(48)
  try expect(view.toolbarTip.isHidden, "hiding toolbar also hides its tooltip")
  key(48)
  mouse(.mouseMoved, 300, 150)
  try expect(view.toolbarTip.isHidden, "leaving toolbar clears tooltip")
  widths[3].performClick(nil)
  key(30)
  try expect(view.model.state.width == 10, "right bracket stops at the thickest width")
  widths[0].performClick(nil)
  key(33)
  try expect(view.model.state.width == 1.5, "left bracket stops at the finest width")
  widths[2].performClick(nil)
  try expect(
    view.model.state.mode == DrawMode.rectangle && view.model.state.width == 6,
    "changing color and width preserves mode")
  mouse(.leftMouseDown, 510, 210)
  mouse(.leftMouseDragged, 350, 145)
  mouse(.leftMouseUp, 190, 98)
  try expect(
    view.model.state.count == 1 && view.model.selection.minX == 70,
    "drawing does not move selection")
  key(11)
  view.action(.color(0xff514c))
  try expect(view.model.state.mode == DrawMode.pen, "B activates brush")
  key(33)
  try expect(view.model.state.width == 3, "left bracket decreases pen width")
  key(30)
  mouse(.leftMouseDown, 240, 150)
  key(33)
  try expect(view.model.state.width == 6, "shortcuts cannot change an active stroke")
  for n in 0..<60 {
    mouse(.leftMouseDragged, 240 + CGFloat(n) * 3.5, 150 + 32 * sin(Double(n) / 9))
  }
  mouse(.leftMouseUp, 450, 162)
  try expect(view.model.state.count == 2, "mouse brush")
  key(6, [.command])
  try expect(view.model.state.count == 1, "command z")
  try expect(undo.isEnabled && redo.isEnabled, "both history actions available after undo")
  key(6, [.command, .shift])
  try expect(view.model.state.count == 2, "redo")
  key(15)
  try expect(view.model.state.mode == DrawMode.rectangle, "R restores rectangle mode")
  let overlay = try render(view, "test-overlay")
  try expect(arrowBrightness(undo, in: overlay) > 190 && arrowBrightness(redo, in: overlay) < 160,
    "only undo is bright after redoing the last stroke")
  // Views are cached in the display profile. Compare with the original
  // preview and check the exact sRGB values on the exported image below.
  let yellow = rgb(overlay, x: 190 * factor, y: 175 * factor)
  try expect(yellow >> 16 > 240 && yellow & 255 < 80, "yellow rectangle in preview")
  key(48)
  try expect(view.toolbar.isHidden, "Tab hides toolbar")
  key(48)
  var image: Snapshot?
  view.onSave = { image = $0 }
  key(36)
  try expect(image?.strokes.count == 2, "return completes")
  let result = try image!.rendered()
  try expect(result.width == 1160 && result.height == 590, "export selection only")
  try expect(
    rgb(result, x: 0, y: 0) == 0x15967a && rgb(result, x: 1159, y: 589) == 0xe8eef8,
    "selection frame excluded from export")
  try expect(rgb(result, x: 240, y: 100) == 0xffcd31, "yellow rectangle left edge")
  try expect(rgb(result, x: 640, y: 280) == 0xffcd31, "yellow rectangle lower edge")
  try expect(rgb(result, x: 310, y: 120) == 0x294a6e, "unfilled inner area")
  try expect(rgb(result, x: 340, y: 160) == 0xff514c, "red curve inside rectangle")
  key(9)
  key(33)
  try expect(widths.allSatisfy { $0.isHidden } && view.model.state.width == 6,
    "selection mode hides and ignores stroke widths")
  mouse(.leftMouseDown, 280, 250)
  mouse(.leftMouseDragged, 310, 270)
  let preview = try render(view, "test-move-preview")
  try expect(rgb(preview, x: 220 * factor, y: 175 * factor) == yellow, "preview follows drag")
  try expect(rgb(preview, x: 190 * factor, y: 175 * factor) != yellow, "no stale stroke")
  mouse(.leftMouseUp, 316, 272)
  let committed = try render(view, "test-move-committed")
  try expect(rgb(committed, x: 226 * factor, y: 175 * factor) == yellow, "use final release point")
  let moved = try view.model.snapshot()!.rendered()
  try expect(rgb(moved, x: 240, y: 100) == 0xffcd31, "rectangle stays aligned after move")
  try expect(rgb(moved, x: 340, y: 160) == 0xff514c, "brush stays aligned after move")
  key(45)
  key(0, [.command])
  try expect(view.model.state.mode == DrawMode.rectangle, "full display defaults to rectangles")
  try expect(view.model.state.area.w == 1440, "reset + full screen")
  let undoRect = undo.convert(undo.bounds, to: view)
  mouse(.mouseMoved, undoRect.midX, undoRect.midY)
  try expect(!view.toolbarTip.isHidden && view.toolbarTip.frame.maxY < view.toolbar.frame.minY,
    "tooltip moves above the toolbar near the bottom edge")
  var cancelled = false
  view.onCancel = { cancelled = true }
  key(53)
  try expect(cancelled, "escape")
  let custom = CaptureView(
    image: fixture(), size: NSSize(width: 720, height: 460),
    borderRGB: 0, inkRGB: 0xdb7327)
  w.contentView = custom
  let h = custom.model.raw
  luma_down(h, LumaPoint(x: 140, y: 140))
  luma_up(h, LumaPoint(x: 1300, y: 730))
  custom.refresh()
  let newImage = try render(custom, "test-selection-custom")
  try expect(rgb(newImage, x: 70 * factor, y: 156 * factor) == 0, "custom black selection")
  try expect(
    custom.model.state.rgb == 0xdb7327 && custom.model.state.mode == DrawMode.rectangle,
    "custom default ink")
  luma_down(h, LumaPoint(x: 200, y: 220))
  luma_up(h, LumaPoint(x: 340, y: 300))
  let annotated = try custom.model.snapshot()!.rendered()
  try expect(rgb(annotated, x: 60, y: 120) == 0xdb7327, "custom ink rendered")
  try expect(rgb(annotated, x: 0, y: 0) == 0x15967a, "custom selection excluded from PNG")
  print(
    "PASS  AppKit · isolated pasteboard · Carbon shortcut · simulated selection, default rectangles, brush, keyboard, save and cancel · render fixtures"
  )
}

@MainActor private func verifySettings() async throws {
  let suite = "test.luma." + UUID().uuidString
  let defaults = UserDefaults(suiteName: suite)!
  defer { defaults.removePersistentDomain(forName: suite) }
  var preflight = false
  let access = ScreenAccess(preflight: { preflight })
  final class LoginStub: LoginService {
    var status = SMAppService.Status.notRegistered
    var fail = false
    func register() throws {
      if fail { throw Failure("registration failed") }
      status = .enabled
    }
    func unregister() throws { status = .notRegistered }
  }
  let login = LoginStub()
  let model = Preferences(defaults: defaults, access: access, loginService: login)
  model.setLogin(true)
  try expect(model.loginStatus == .enabled, "register login item")
  model.setLogin(false)
  try expect(model.loginStatus == .notRegistered, "remove login item")
  login.fail = true
  model.setLogin(true)
  try expect(!model.loginError.isEmpty && model.loginStatus == .notRegistered, "login error")
  login.status = .requiresApproval
  model.refreshLogin()
  try expect(model.loginStatus == .requiresApproval && model.loginError.isEmpty, "external change")
  login.status = .notRegistered
  model.refreshLogin()
  access.refresh()
  let window = makePreferencesWindow(model)
  defer { window.close() }
  let host = window.contentView!
  // Switch the same idle panel between appearances without starting LAN discovery.
  let transfer = QuickDrop()
  transfer.icon = lumaMenuIcon(in: out.deletingLastPathComponent().appendingPathComponent("assets"))
  let dropWindow = transfer.makePanel()
  defer { dropWindow.close() }
  let drop = dropWindow.contentView!
  func layout() throws -> NSSize {
    dropWindow.appearance = window.appearance
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    host.layoutSubtreeIfNeeded()
    try expect(host.bounds.size == host.fittingSize, "settings window follows its content")
    try expect(host.bounds.width == 518, "settings controls fit the window")
    return host.bounds.size
  }
  func checkGroupTint(_ image: CGImage, dark: Bool) throws {
    // Sample the window margin and the empty inset before the first row's icon.
    let scale = image.width / Int(host.bounds.width)
    let background = rgb(image, x: 10 * scale, y: 82 * scale)
    let group = rgb(image, x: 28 * scale, y: 82 * scale)
    try expect(
      dark ? group > background : group < background, "settings group contrasts with window")
    let panel = try render(drop, dark ? "test-drop-search-dark" : "test-drop-search")
    let factor = panel.width / Int(QuickDrop.size.width)
    try expect(
      rgb(panel, x: 6 * factor, y: 80 * factor) == background,
      "Quick Drop and Settings share the system window background")
    try expect(
      rgb(panel, x: 30 * factor, y: 80 * factor) == group,
      "Quick Drop and Settings share the group tint")
    print(
      "PASS  Settings and Quick Drop · \(dark ? "dark" : "light") · "
        + String(format: "window #%06X · group #%06X", background, group))
  }

  window.appearance = NSAppearance(named: .aqua)
  let general = try layout()
  try render(host, "test-settings-general-default")
  model.transferEnabled = true
  try await Task.sleep(for: .milliseconds(350))
  let both = try layout()
  try expect(both == general, "stable general settings when enabling both features")
  try checkGroupTint(render(host, "test-settings-general"), dark: false)
  window.appearance = NSAppearance(named: .darkAqua)
  _ = try layout()
  try checkGroupTint(render(host, "test-settings-general-dark"), dark: true)
  model.page = .transfer
  let quick = try layout()
  try checkGroupTint(render(host, "test-settings-quick-dark"), dark: true)
  window.appearance = NSAppearance(named: .aqua)
  _ = try layout()
  try checkGroupTint(render(host, "test-settings-quick"), dark: false)
  model.record(.panel)
  let recordingPanel = try layout()
  try expect(quick == recordingPanel, "recording a panel shortcut keeps the same size")
  model.directEnabled = false
  try expect(!model.recording, "feature switches stop recording")
  _ = try layout()
  try render(host, "test-settings-quick-no-direct")
  model.transferEnabled = false
  _ = try layout()
  try render(host, "test-settings-quick-paused")
  model.page = .capture
  let pending = try layout()
  try render(host, "test-settings-pending")
  preflight = true
  access.refresh()
  let compact = try layout()
  try expect(compact.height < pending.height, "grant removes the entire permission footer")
  try checkGroupTint(render(host, "test-settings"), dark: false)
  window.appearance = NSAppearance(named: .darkAqua)
  model.seconds = 900
  try await access.check {}
  let verified = try layout()
  try expect(verified == compact, "verified access needs no permission controls")
  try checkGroupTint(render(host, "test-settings-dark"), dark: true)
  if let frame = host.superview {
    try render(frame, "test-settings-window")
  }

  do { try await access.check { throw streamError(.userDeclined) } } catch {
    try expect(access.status == .restart, "grant with failed capture needs restart guidance")
  }
  let restart = try layout()
  try expect(restart.height > pending.height, "show help when the system grant is ineffective")
  try render(host, "test-settings-restart")

  preflight = false
  access.refresh()
  let revoked = try layout()
  try expect(revoked == pending, "revocation restores permission controls")
  do { try await access.check { throw streamError(.userDeclined) } } catch {
    try expect(access.status == .denied, "simulate recovery UI")
  }
  let denied = try layout()
  try expect(denied.height > pending.height, "recovery guidance fits after denial")
  try render(host, "test-settings-denied")
  try await access.check {}
  let restored = try layout()
  try expect(restored == compact, "successful recheck removes recovery guidance")

  model.saveShortcut = { _, _ in true }
  model.setShortcut(try Shortcut.parse(103, [.command, .option, .control, .shift]))
  model.seconds = 9999 * 60
  let custom = try layout()
  try expect(custom == compact, "long shortcuts and custom periods fit the original rows")
  try render(host, "test-settings-custom")
  model.record()
  let recording = try layout()
  try expect(recording == compact, "shortcut recording keeps the window stable")
  model.stopRecording()
  print(
    "PASS  Settings · light/dark · grant · verification · restart · revocation · denial · recovery · custom values"
  )
}

@main struct Verify {
  @MainActor static func main() async {
    do {
      if CommandLine.arguments.contains("--ui-test") {
        try verifyUI()
        try await verifySettings()
      } else {
        try verifyDropBridge()
        try verifyArrivals()
        try verifyQuitDuringSave()
        try verifyCleanupSchedule()
        try await verifyBitmap()
        try verifyWindowGeometry()
        try verifyCore()
        try await verifyAccess()
      }
    } catch {
      FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
      exit(1)
    }
  }
}
