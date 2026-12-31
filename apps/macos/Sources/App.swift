import AppKit
import Carbon.HIToolbox

enum AppActivity {
  case idle, checkingAccess, restarting, capturing, saving, quittingAfterSave

  mutating func requestTermination() -> NSApplication.TerminateReply {
    guard self == .saving || self == .quittingAfterSave else { return .terminateNow }
    self = .quittingAfterSave
    return .terminateLater
  }

  // AppKit only expects a reply when a quit request was deferred.
  mutating func finishSaving(success: Bool) -> Bool? {
    defer { self = .idle }
    return self == .quittingAfterSave ? success : nil
  }
}

// A new receipt only adds a deadline. Older screenshots and failed trash
// operations may already need an earlier wake-up.
@MainActor
final class CleanupSchedule {
  private(set) var timer: Timer?

  func cancel() {
    timer?.invalidate()
    timer = nil
  }

  func schedule(after seconds: UInt64, action: @escaping @MainActor () -> Void) {
    guard seconds > 0 else { return }
    let due = Date(timeIntervalSinceNow: TimeInterval(seconds))
    if let timer, timer.isValid, timer.fireDate <= due { return }
    cancel()
    let next = Timer(fire: due, interval: 0, repeats: false) { [weak self] fired in
      MainActor.assumeIsolated {
        guard let self, self.timer === fired else { return }
        self.timer = nil
        action()
      }
    }
    timer = next
    RunLoop.main.add(next, forMode: .common)
  }
}

struct ScreenshotClipboard {
  let url: URL
  let png: Data
  private(set) var change: Int?
  private var asPath = false

  init(url: URL, png: Data) {
    self.url = url
    self.png = png
  }
  static func terminal(_ bundle: String?) -> Bool {
    switch bundle?.lowercased() {
    case "com.apple.terminal", "com.googlecode.iterm2", "com.mitchellh.ghostty",
      "dev.warp.warp-stable", "org.alacritty", "net.kovidgoyal.kitty",
      "com.github.wez.wezterm", "co.zeit.hyper":
      return true
    default: return false
    }
  }
  mutating func update(for bundle: String?, board: NSPasteboard = .general) -> Bool {
    let path = Self.terminal(bundle)
    if let change {
      guard change == board.changeCount else { return false }
      if path == asPath { return true }
    }
    let copied = path ? Library.copyPath(url, to: board) : Library.copyScreenshot(png, to: board)
    guard copied else { return false }
    asPath = path
    change = board.changeCount
    return true
  }
}

@MainActor
final class App: NSObject, NSApplicationDelegate, NSWindowDelegate {
  private let prefs = Preferences()
  private let keys = ShortcutBindings()
  private var status: NSStatusItem!
  private var preferences: NSWindow?
  private var settingsShortcut: Any?
  private var overlay: [CaptureWindow] = []
  private var ocrResult: OCRResultWindow?
  private var previousApp: NSRunningApplication?
  private var activity = AppActivity.idle
  private var activation = 0
  private let toast = Toast()
  private let cleanup = CleanupSchedule()
  private var cleanupWork: Progress?
  private let cleanupIO = DispatchQueue(label: "app.luma.capture.cleanup", qos: .utility)
  private let io = DispatchQueue(label: "app.luma.capture.io", qos: .userInitiated)
  private var lastURL: URL?
  private var clipboardShot: ScreenshotClipboard?
  private let drop = QuickDrop()

  private let notifications = TransferNotifications()
  private var transferWasEnabled: Bool?

  func applicationWillFinishLaunching(_ notification: Notification) {
    notifications.install(drop)
    drop.notifications = notifications
  }

  func applicationDidFinishLaunching(_ n: Notification) {
    if let name = Bundle.main.object(forInfoDictionaryKey: "CFBundleIconFile") as? String,
      let url = Bundle.main.url(forResource: name, withExtension: "icns"),
      let icon = NSImage(contentsOf: url)
    {
      NSApp.applicationIconImage = icon
    }
    prefs.openFolder = { [weak self] in self?.showFolder() }
    prefs.checkAccess = { [weak self] in self?.checkAccess() }
    prefs.openPrivacy = { [weak self] in self?.openPrivacy() }
    prefs.restart = { [weak self] in self?.restart() }
    prefs.openInbox = { [weak self] in self?.inbox() }
    prefs.saveShortcut = { [weak self] action, shortcut in
      self?.keys.register(shortcut, for: action) ?? false
    }
    prefs.onFeaturesChanged = { [weak self] in self?.updateFeatures() }
    prefs.onRetention = { [weak self] in self?.sweep() }
    keys.trigger = { [weak self] action in
      guard let self, let shortcut = self.prefs.activeShortcut(action) else { return }
      if let target = self.prefs.recordingAction {
        self.prefs.stopRecording()
        self.prefs.setShortcut(shortcut, for: target)
        return
      }
      switch action {
      case .capture: self.start()
      case .panel: self.showDrop()
      case .direct: self.drop.sendClipboard()
      }
    }
    setupMenu()
    drop.latest = { [weak self] in
      guard let self, self.prefs.captureEnabled else { return nil }
      return self.lastURL
    }
    drop.available = { [weak self] in
      guard let self else { return false }
      return self.prefs.transferEnabled && self.activity == .idle && self.overlay.isEmpty
        && !self.prefs.recording && NSApp.modalWindow == nil
        && self.preferences?.attachedSheet == nil
    }
    updateFeatures()
    NSWorkspace.shared.notificationCenter.addObserver(
      self, selector: #selector(pasteTargetChanged), name: NSWorkspace.didActivateApplicationNotification,
      object: nil)
    NSWorkspace.shared.notificationCenter.addObserver(
      self, selector: #selector(wake), name: NSWorkspace.didWakeNotification, object: nil)
    NSWorkspace.shared.notificationCenter.addObserver(
      self, selector: #selector(screensChanged), name: NSWorkspace.screensDidSleepNotification,
      object: nil)
    NotificationCenter.default.addObserver(
      self, selector: #selector(screensChanged),
      name: NSApplication.didChangeScreenParametersNotification, object: nil)
    NotificationCenter.default.addObserver(
      self, selector: #selector(sweep), name: .NSSystemClockDidChange, object: nil)
    let first = !UserDefaults.standard.bool(forKey: "welcomed")
    if let conflict = ShortcutAction.allCases.first(where: { prefs.conflicts.contains($0) }) {
      prefs.page = conflict == .capture ? .capture : .transfer
    } else if CommandLine.arguments.contains("--settings") && prefs.captureEnabled {
      prefs.page = .capture
    }
    if first || !prefs.conflicts.isEmpty || CommandLine.arguments.contains("--settings") {
      showSettings()
      UserDefaults.standard.set(true, forKey: "welcomed")
    }
  }
  func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
    if overlay.isEmpty { showSettings() }
    return true
  }
  func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
    activity.requestTermination()
  }
  func applicationWillTerminate(_ notification: Notification) {
    cleanup.cancel()
    cleanupWork?.cancel()
    keys.unregisterAll()
    drop.stop()
  }
  func applicationDidBecomeActive(_ n: Notification) {
    if preferences?.isVisible == true {
      prefs.refreshLogin()
      if prefs.captureEnabled { prefs.access.refresh() }
    }
  }
  func applicationDidResignActive(_ n: Notification) {
    if !overlay.isEmpty { dismiss(restoreFocus: false) }
  }
  func windowWillClose(_ n: Notification) {
    if let result = n.object as? OCRResultWindow, result === ocrResult {
      result.stopTranslation()
      ocrResult = nil
    }
    if let win = n.object as? NSWindow, win === preferences {
      prefs.stopRecording()
      if let settingsShortcut { NSEvent.removeMonitor(settingsShortcut) }
      settingsShortcut = nil
      if NSColorPanel.sharedColorPanelExists { NSColorPanel.shared.orderOut(nil) }
      preferences = nil
    }
  }
  func windowDidResignKey(_ n: Notification) { prefs.stopRecording() }

  private var lastCaptureEnabled: Bool?
  private func updateFeatures() {
    if transferWasEnabled == false && prefs.transferEnabled { notifications.requestIfNeeded() }
    transferWasEnabled = prefs.transferEnabled
    prefs.conflicts = keys.update(prefs.requestedShortcuts)
    drop.configure(
      enabled: prefs.transferEnabled, edge: prefs.edgeEnabled,
      directShortcut: prefs.activeShortcut(.direct), captureEnabled: prefs.captureEnabled)
    updateMenu()
    if lastCaptureEnabled != prefs.captureEnabled {
      if !prefs.captureEnabled { clipboardShot = nil }
      lastCaptureEnabled = prefs.captureEnabled
      if prefs.captureEnabled, preferences?.isVisible == true { prefs.access.refresh() }
      sweep()
    }
  }

  private func updateMenu() {
    status.menu = Self.makeStatusMenu(prefs, target: self, hasScreenshot: lastURL != nil)
  }

  static func makeStatusMenu(_ prefs: Preferences, target: AnyObject, hasScreenshot: Bool) -> NSMenu
  {
    let menu = NSMenu()
    @discardableResult func item(
      _ text: String, _ symbol: String, _ action: Selector,
      key: Shortcut? = nil, command: String = "", in parent: NSMenu
    ) -> NSMenuItem {
      let i = NSMenuItem(title: text, action: action, keyEquivalent: key?.menuKey ?? command)
      if let key { i.keyEquivalentModifierMask = key.menuFlags }
      i.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
      i.target = target
      parent.addItem(i)
      return i
    }
    if prefs.captureEnabled {
      item(
        "开始截图", "viewfinder", #selector(menuCapture), key: prefs.activeShortcut(.capture), in: menu)
    }
    if prefs.transferEnabled {
      item("局域网快传", "paperplane", #selector(showDrop), key: prefs.activeShortcut(.panel), in: menu)
    }
    if prefs.captureEnabled || prefs.transferEnabled {
      menu.addItem(.separator())
      if prefs.captureEnabled && hasScreenshot {
        item("复制上次截图路径", "doc.on.clipboard", #selector(copyLast), in: menu)
      }
      if prefs.captureEnabled && prefs.transferEnabled {
        let folders = NSMenu(title: "打开文件夹")
        item("截图文件夹", "viewfinder", #selector(showFolder), in: folders)
        item("快传接收文件夹", "tray.and.arrow.down", #selector(inbox), in: folders)
        let parent = NSMenuItem(title: folders.title, action: nil, keyEquivalent: "")
        parent.image = NSImage(systemSymbolName: "folder", accessibilityDescription: nil)
        parent.submenu = folders
        menu.addItem(parent)
      } else {
        item(
          "打开文件夹", "folder", prefs.captureEnabled ? #selector(showFolder) : #selector(inbox),
          in: menu)
      }
      menu.addItem(.separator())
    }
    item("设置…", "gearshape", #selector(showSettings), command: ",", in: menu)
    item("退出 Luma", "power", #selector(quit), command: "q", in: menu)
    return menu
  }

  private func setupMenu() {
    status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    status.button?.image = lumaMenuIcon() ?? NSApp.applicationIconImage
    status.button?.toolTip = "Luma"
    status.button?.setAccessibilityLabel("Luma")
    let main = NSMenu()
    let appMenu = NSMenu()
    appMenu.addItem(
      withTitle: "关闭窗口", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
    appMenu.addItem(
      withTitle: "退出 Luma", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
    let first = NSMenuItem()
    main.addItem(first)
    first.submenu = appMenu
    let edit = NSMenu(title: "编辑")
    edit.addItem(withTitle: "剪切", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
    edit.addItem(withTitle: "复制", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
    edit.addItem(withTitle: "粘贴", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
    edit.addItem(withTitle: "全选", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
    let e = NSMenuItem()
    main.addItem(e)
    e.submenu = edit
    NSApp.mainMenu = main
  }
  @objc private func quit() { NSApp.terminate(nil) }
  @objc private func showDrop() { drop.show() }
  @objc private func inbox() { drop.openInbox() }
  @objc private func menuCapture() {
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) { [weak self] in self?.start() }
  }
  @objc private func copyLast() {
    guard prefs.captureEnabled else { return }
    guard let lastURL, FileManager.default.fileExists(atPath: lastURL.path) else {
      self.lastURL = nil
      updateMenu()
      toast.show("上次截图已移动或清理", screen: nil)
      return
    }
    copy(lastURL, screen: nil)
  }
  @objc private func pasteTargetChanged() {
    guard var shot = clipboardShot else { return }
    guard let front = NSWorkspace.shared.frontmostApplication, front != .current else { return }
    guard shot.update(for: front.bundleIdentifier) else {
      clipboardShot = nil
      drop.screenshotChange = nil
      return
    }
    clipboardShot = shot
    drop.screenshotChange = shot.change
  }
  private func copy(_ url: URL, png: Data? = nil, screen: NSScreen?) {
    clipboardShot = nil
    let copied: Bool
    if let png {
      var shot = ScreenshotClipboard(url: url, png: png)
      copied = shot.update(for: NSWorkspace.shared.frontmostApplication?.bundleIdentifier)
      if copied { clipboardShot = shot }
    } else {
      copied = Library.copyPath(url)
    }
    drop.screenshotChange = copied ? NSPasteboard.general.changeCount : nil
    let message = png != nil ? "✓  已复制截图，终端粘贴路径，其他窗口粘贴图片" : "✓  已复制文件路径    ⌘ V 粘贴"
    toast.show(copied ? message : "已保存，剪贴板暂不可用", screen: screen)
  }
  @objc private func showFolder() {
    do {
      try FileManager.default.createDirectory(
        at: Library.standard.folder, withIntermediateDirectories: true)
      NSWorkspace.shared.open(Library.standard.folder)
    } catch { alert("无法打开截图文件夹", error.localizedDescription) }
  }
  @objc private func showSettings() {
    guard overlay.isEmpty else { return }
    prefs.refreshLogin()
    if prefs.captureEnabled { prefs.access.refresh() }
    if preferences == nil {
      let window = makePreferencesWindow(prefs)
      window.delegate = self
      window.center()
      preferences = window
      settingsShortcut = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
        guard let self, self.preferences?.isKeyWindow == true,
          self.preferences?.attachedSheet == nil, !self.prefs.recording
        else { return event }
        return self.keys.handleLocal(event) ? nil : event
      }
    }
    NSApp.unhideWithoutActivation()
    NSApp.activate()
    preferences?.makeKeyAndOrderFront(nil)
  }
  private func checkAccess() {
    guard prefs.captureEnabled, activity == .idle, overlay.isEmpty else { return }
    activity = .checkingAccess
    Task {
      defer { activity = .idle }
      do {
        try await prefs.access.check(Screens.checkAccess)
      } catch {
        handleCaptureError(error, title: "无法检查录屏权限")
      }
    }
  }

  private func openPrivacy() {
    if let url = URL(
      string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"),
      NSWorkspace.shared.open(url)
    {
      return
    }
    alert("未能打开系统设置", "请前往「隐私与安全」中的「录屏与系统录音」。")
  }

  private func restart() {
    guard activity == .idle, overlay.isEmpty, preferences?.attachedSheet == nil else { return }
    activity = .restarting
    prefs.stopRecording()
    keys.unregisterAll()
    drop.stop()
    let config = NSWorkspace.OpenConfiguration()
    config.createsNewApplicationInstance = true
    config.arguments = ["--settings"]
    Task {
      do {
        let app = try await NSWorkspace.shared.openApplication(
          at: Bundle.main.bundleURL, configuration: config)
        guard app.processIdentifier != ProcessInfo.processInfo.processIdentifier else {
          throw Failure("请退出后重新打开 Luma。")
        }
        NSApp.terminate(nil)
      } catch {
        activity = .idle
        updateFeatures()
        alert("未能重启 Luma", error.localizedDescription)
      }
    }
  }

  private func handleCaptureError(_ error: Error, title: String) {
    guard prefs.captureEnabled else { return }
    prefs.page = .capture
    switch ScreenAccess.Issue(error) {
    case .cancelled: break
    case .denied: showSettings()
    case .other:
      showSettings()
      alert(title, error.localizedDescription)
    }
  }
  private func alert(_ title: String, _ message: String) {
    NSApp.activate()
    let a = NSAlert()
    a.messageText = title
    a.informativeText = message
    a.addButton(withTitle: "好")
    a.runModal()
  }

  private func start() {
    guard prefs.captureEnabled, activity == .idle, overlay.isEmpty, NSApp.modalWindow == nil,
      preferences?.attachedSheet == nil
    else {
      return
    }
    prefs.stopRecording()
    activity = .capturing
    drop.hide()
    toast.hide()
    let front = NSWorkspace.shared.frontmostApplication
    previousApp =
      front?.processIdentifier == ProcessInfo.processInfo.processIdentifier ? nil : front
    preferences?.close()
    let token = activation
    Task {
      defer { activity = .idle }
      do {
        let frames = try await prefs.access.perform(Screens.capture)
        guard activation == token else { return }
        try present(frames)
      } catch {
        handleCaptureError(error, title: "未能截取屏幕")
      }
    }
  }
  private func present(_ frames: [ScreenFrame]) throws {
    for screen in NSScreen.screens {
      guard let frame = frames.first(where: { $0.id == screen.displayID }) else { continue }
      let view = CaptureView(
        image: frame.image, size: screen.frame.size, windowRects: frame.windowRects,
        borderRGB: prefs.borderRGB, inkRGB: prefs.inkRGB)
      let window = CaptureWindow(screen: screen, canvas: view)
      view.onCancel = { [weak self] in self?.dismiss() }
      view.onSave = { [weak self] snap in self?.finish(snap, screen: screen) }
      view.onOCR = { [weak self, weak view] snap, translate in
        view?.requestOCR(snap, translate: translate) { [weak self] page in
          guard let self else { return }
          self.dismiss(restoreFocus: false)
          let result = self.ocrResult ?? OCRResultWindow(screen: screen)
          result.append(page)
          result.delegate = self
          result.onCopy = { [weak self] in
            self?.clipboardShot = nil
            self?.drop.screenshotChange = nil
          }
          self.ocrResult = result
          if result.isMiniaturized { result.deminiaturize(nil) }
          result.makeKeyAndOrderFront(nil)
        }
      }
      view.onActivate = { [weak self, weak view] in
        guard let self else { return }
        for w in self.overlay where w.contentView !== view {
          guard let canvas = w.contentView as? CaptureView else { continue }
          if let sheet = w.attachedSheet { w.endSheet(sheet, returnCode: .cancel) }
          canvas.hover(at: nil)
          if canvas.model.state.area.valid { canvas.action(.reset) }
        }
      }
      overlay.append(window)
    }
    guard !overlay.isEmpty else { throw Failure("未找到可用的显示器。") }
    NSApp.unhideWithoutActivation()
    NSApp.activate()
    let pointer = NSEvent.mouseLocation
    let active = overlay.first(where: { $0.frame.contains(pointer) }) ?? overlay[0]
    if let canvas = active.contentView as? CaptureView {
      canvas.hover(at: canvas.convert(active.convertPoint(fromScreen: pointer), from: nil))
    }
    for w in overlay { w.orderFrontRegardless() }
    active.makeKeyAndOrderFront(nil)
    NSCursor.crosshair.set()
  }
  private func dismiss(restoreFocus: Bool = true) {
    let closing = overlay
    overlay.removeAll()
    for w in closing {
      if let sheet = w.attachedSheet { w.endSheet(sheet, returnCode: .cancel) }
      (w.contentView as? CaptureView)?.ocrRequest = nil
      w.orderOut(nil)
      w.close()
    }
    NSCursor.arrow.set()
    guard restoreFocus else {
      previousApp = nil
      return
    }
    if let previousApp, !previousApp.isTerminated {
      previousApp.activate(options: [])
    } else if let ocrResult, ocrResult.isVisible, !ocrResult.isMiniaturized {
      ocrResult.makeKeyAndOrderFront(nil)
    } else {
      NSApp.hide(nil)
    }
    previousApp = nil
  }
  private func finish(_ snap: Snapshot, screen: NSScreen) {
    guard activity == .idle else { return }
    activity = .saving
    let displayID = screen.displayID
    dismiss()
    io.async {
      do {
        let png = try snap.png()
        let saved = try Library.standard.save(png)
        DispatchQueue.main.async {
          self.lastURL = saved.url
          self.updateMenu()
          self.copy(
            saved.url, png: png, screen: NSScreen.screens.first(where: { $0.displayID == displayID }))
          if let quit = self.activity.finishSaving(success: true) {
            NSApp.reply(toApplicationShouldTerminate: quit)
            return
          }
          if !saved.tracked {
            self.prefs.cleanupNotice = "本次截图未能登记，将自动保留。"
          } else if self.prefs.captureEnabled {
            self.scheduleSweep(after: UInt64(self.prefs.seconds))
          }
        }
      } catch {
        DispatchQueue.main.async {
          if let quit = self.activity.finishSaving(success: false) {
            NSApp.reply(toApplicationShouldTerminate: quit)
          }
          self.alert("截图保存失败", error.localizedDescription)
        }
      }
    }
  }
  @objc private func wake() {
    if preferences?.isVisible == true {
      prefs.refreshLogin()
      if prefs.captureEnabled { prefs.access.refresh() }
    }
    sweep()
  }
  @objc private func screensChanged() {
    activation += 1
    if !overlay.isEmpty { dismiss() }
  }
  private func scheduleSweep(after seconds: UInt64) {
    cleanup.schedule(after: seconds) { [weak self] in self?.sweep() }
  }
  @objc private func sweep() {
    cleanup.cancel()
    cleanupWork?.cancel()
    cleanupWork = nil
    let seconds = prefs.seconds
    prefs.cleanupNotice = ""
    guard prefs.captureEnabled, seconds > 0 else { return }
    let work = Progress(totalUnitCount: 1)
    cleanupWork = work
    cleanupIO.async { [weak self] in
      guard let self, !work.isCancelled else { return }
      let result = Library.standard.sweep(seconds: UInt64(seconds), progress: work)
      DispatchQueue.main.async { [self] in
        guard self.cleanupWork === work else { return }
        self.cleanupWork = nil
        if result.failures > 0 { self.prefs.cleanupNotice = "部分截图暂时无法移至废纸篓，稍后会重试。" }
        if let url = self.lastURL, !FileManager.default.fileExists(atPath: url.path) {
          self.clipboardShot = nil
          self.lastURL = nil
          self.updateMenu()
        }
        self.scheduleSweep(after: result.next_secs)
      }
    }
  }
}
