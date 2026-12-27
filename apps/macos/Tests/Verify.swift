import AppKit
import ImageIO
import ScreenCaptureKit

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
  p.saveShortcut = { _ in true }
  p.setShortcut(try .parse(4, [.option, .control]))
  p.setRetention(7200)
  let restored = Preferences(defaults: defaults)
  try expect(restored.shortcut == p.shortcut && restored.seconds == 7200, "settings round trip")
  try expect(restored.borderRGB == 0 && restored.inkRGB == 0xe37509, "independent saved colors")
  defaults.set(-1, forKey: "borderRGB")
  defaults.set(0x1000000, forKey: "inkRGB")
  let fallback = Preferences(defaults: defaults)
  try expect(
    fallback.borderRGB == 0xffffff && fallback.inkRGB == 0xff514c, "invalid color fallback")
  restored.setShortcut(.initial)
  try expect(
    restored.shortcut == p.shortcut && !restored.error.isEmpty,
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

@MainActor private func verifyUI() throws {
  let app = NSApplication.shared
  app.setActivationPolicy(.accessory)
  app.finishLaunching()
  app.applicationIconImage = NSImage(contentsOf: out.appendingPathComponent("Luma.icns"))
  let menuIcon = lumaMenuIcon(in: out.deletingLastPathComponent().appendingPathComponent("assets"))
  try expect(menuIcon?.isTemplate == true, "monochrome menu icon")
  try expect(menuIcon?.size == NSSize(width: 20, height: 18), "menu icon fits the status bar")
  let board = NSPasteboard.withUniqueName()
  defer { board.releaseGlobally() }
  let url = out.appendingPathComponent("临时 测试.png")
  try expect(Library.copyPath(url, to: board), "copy")
  try expect(board.string(forType: .string) == url.path, "absolute plain text with spaces")
  try expect(board.string(forType: .fileURL) == nil, "no file URL")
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
  try expect(hk.register(test), "recover shortcut on failed relaunch")
  let view = CaptureView(image: fixture(), size: NSSize(width: 720, height: 460))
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
  mouse(.leftMouseDown, 70, 70)
  mouse(.leftMouseDragged, 600, 310)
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
  view.action(.width)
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
  mouse(.leftMouseDown, 240, 150)
  for n in 0..<60 {
    mouse(.leftMouseDragged, 240 + CGFloat(n) * 3.5, 150 + 32 * sin(Double(n) / 9))
  }
  mouse(.leftMouseUp, 450, 162)
  try expect(view.model.state.count == 2, "mouse brush")
  key(6, [.command])
  try expect(view.model.state.count == 1, "command z")
  key(6, [.command, .shift])
  try expect(view.model.state.count == 2, "redo")
  key(15)
  try expect(view.model.state.mode == DrawMode.rectangle, "R restores rectangle mode")
  try render(view, "test-overlay")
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
  key(45)
  key(0, [.command])
  try expect(view.model.state.mode == DrawMode.rectangle, "full display defaults to rectangles")
  try expect(view.model.state.area.w == 1440, "reset + full screen")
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
  let model = Preferences(defaults: defaults, access: access)
  access.refresh()
  let window = makePreferencesWindow(model)
  defer { window.close() }
  let host = window.contentView!
  func layout() throws -> NSSize {
    RunLoop.main.run(until: Date().addingTimeInterval(0.1))
    host.layoutSubtreeIfNeeded()
    try expect(host.bounds.size == host.fittingSize, "settings window follows its content")
    try expect(host.bounds.width == 518, "settings controls fit the window")
    return host.bounds.size
  }

  window.appearance = NSAppearance(named: .aqua)
  let pending = try layout()
  try render(host, "test-settings-pending")
  preflight = true
  access.refresh()
  let compact = try layout()
  try expect(compact.height < pending.height, "grant removes the entire permission footer")
  try render(host, "test-settings")
  window.appearance = NSAppearance(named: .darkAqua)
  model.seconds = 900
  try await access.check {}
  let verified = try layout()
  try expect(verified == compact, "verified access needs no permission controls")
  try render(host, "test-settings-dark")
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

  model.shortcut = try Shortcut.parse(103, [.command, .option, .control, .shift])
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
        try verifyQuitDuringSave()
        try verifyCore()
        try await verifyAccess()
      }
    } catch {
      FileHandle.standardError.write(Data((error.localizedDescription + "\n").utf8))
      exit(1)
    }
  }
}
