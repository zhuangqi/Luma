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

@MainActor
final class App: NSObject, NSApplicationDelegate, NSWindowDelegate {
  private let prefs = Preferences()
  private let key = HotKey()
  private var status: NSStatusItem!
  private var preferences: NSWindow?
  private var settingsShortcut: Any?
  private var overlay: [CaptureWindow] = []
  private var previousApp: NSRunningApplication?
  private var activity = AppActivity.idle
  private var activation = 0
  private let toast = Toast()
  private var cleanupTimer: Timer?
  private var cleanupWork: Progress?
  private let io = DispatchQueue(label: "app.luma.capture.io", qos: .userInitiated)
  private var lastURL: URL?
  private var captureItem: NSMenuItem!
  private var copyItem: NSMenuItem!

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
    prefs.saveShortcut = { [weak self] s in
      guard let self, self.key.register(s) else { return false }
      self.captureItem.title = "开始截图    " + s.description
      return true
    }
    prefs.onRetention = { [weak self] in self?.sweep() }
    key.trigger = { [weak self] in
      guard let self else { return }
      if self.prefs.recording { self.prefs.stopRecording() } else { self.start() }
    }
    setupMenu()
    if !key.register(prefs.shortcut) {
      prefs.error = "快捷键 \(prefs.shortcut.description) 已被占用，请点按快捷键重新录制。"
      captureItem.title = "开始截图"
    }
    NSWorkspace.shared.notificationCenter.addObserver(
      self, selector: #selector(wake), name: NSWorkspace.didWakeNotification, object: nil)
    NSWorkspace.shared.notificationCenter.addObserver(
      self, selector: #selector(screensChanged), name: NSWorkspace.screensDidSleepNotification,
      object: nil)
    NotificationCenter.default.addObserver(
      self, selector: #selector(screensChanged),
      name: NSApplication.didChangeScreenParametersNotification, object: nil)
    sweep()
    let first = !UserDefaults.standard.bool(forKey: "welcomed")
    if first || !prefs.error.isEmpty || CommandLine.arguments.contains("--settings") {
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
  func applicationDidBecomeActive(_ n: Notification) {
    if preferences?.isVisible == true { prefs.access.refresh() }
  }
  func applicationDidResignActive(_ n: Notification) {
    if !overlay.isEmpty { dismiss(restoreFocus: false) }
  }
  func windowWillClose(_ n: Notification) {
    if let win = n.object as? NSWindow, win === preferences {
      prefs.stopRecording()
      if let settingsShortcut { NSEvent.removeMonitor(settingsShortcut) }
      settingsShortcut = nil
      if NSColorPanel.sharedColorPanelExists { NSColorPanel.shared.orderOut(nil) }
      preferences = nil
    }
  }
  func windowDidResignKey(_ n: Notification) { prefs.stopRecording() }

  private func setupMenu() {
    status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    status.button?.image = lumaMenuIcon() ?? NSApp.applicationIconImage
    status.button?.toolTip = "Luma"
    status.button?.setAccessibilityLabel("Luma")
    let menu = NSMenu()
    func item(_ text: String, _ symbol: String, _ action: Selector, _ shortcut: String = "")
      -> NSMenuItem
    {
      let i = NSMenuItem(title: text, action: action, keyEquivalent: shortcut)
      i.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
      i.target = self
      menu.addItem(i)
      return i
    }
    captureItem = item(
      "开始截图    " + prefs.shortcut.description, "viewfinder", #selector(menuCapture))
    copyItem = item("复制上次截图路径", "doc.on.clipboard", #selector(copyLast))
    copyItem.isHidden = true
    _ = item("打开截图文件夹", "folder", #selector(showFolder))
    menu.addItem(.separator())
    _ = item("设置…", "gearshape", #selector(showSettings), ",")
    _ = item("退出 Luma", "power", #selector(quit), "q")
    status.menu = menu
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
  @objc private func menuCapture() {
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.12) { [weak self] in self?.start() }
  }
  @objc private func copyLast() {
    guard let lastURL, FileManager.default.fileExists(atPath: lastURL.path) else {
      copyItem.isHidden = true
      toast.show("上次截图已移动或清理", screen: nil)
      return
    }
    copy(lastURL, screen: nil)
  }
  private func copy(_ url: URL, screen: NSScreen?) {
    let copied = Library.copyPath(url)
    toast.show(copied ? "✓  已复制文件路径    ⌘ V 粘贴" : "已保存，剪贴板暂不可用", screen: screen)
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
    prefs.access.refresh()
    if preferences == nil {
      let window = makePreferencesWindow(prefs)
      window.delegate = self
      window.center()
      preferences = window
      settingsShortcut = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
        guard let self, self.preferences?.isKeyWindow == true,
          self.preferences?.attachedSheet == nil, !self.prefs.recording
        else { return event }
        return self.key.handleLocal(event) ? nil : event
      }
    }
    NSApp.unhideWithoutActivation()
    NSApp.activate()
    preferences?.makeKeyAndOrderFront(nil)
  }
  private func checkAccess() {
    guard activity == .idle, overlay.isEmpty else { return }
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
    key.unregister()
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
        if !key.register(prefs.shortcut) { prefs.error = "快捷键已被占用，请重新录制。" }
        alert("未能重启 Luma", error.localizedDescription)
      }
    }
  }

  private func handleCaptureError(_ error: Error, title: String) {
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
    guard activity == .idle, overlay.isEmpty, NSApp.modalWindow == nil,
      preferences?.attachedSheet == nil
    else {
      return
    }
    prefs.stopRecording()
    activity = .capturing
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
        image: frame.image, size: screen.frame.size,
        borderRGB: prefs.borderRGB, inkRGB: prefs.inkRGB)
      let window = CaptureWindow(screen: screen, canvas: view)
      view.onCancel = { [weak self] in self?.dismiss() }
      view.onSave = { [weak self] snap in self?.finish(snap, screen: screen) }
      view.onActivate = { [weak self, weak view] in
        guard let self else { return }
        for w in self.overlay where w.contentView !== view {
          if let canvas = w.contentView as? CaptureView, canvas.model.state.area.valid {
            canvas.action(.reset)
          }
        }
      }
      overlay.append(window)
    }
    guard !overlay.isEmpty else { throw Failure("未找到可用的显示器。") }
    NSApp.unhideWithoutActivation()
    NSApp.activate()
    for w in overlay { w.orderFrontRegardless() }
    let active = overlay.first(where: { $0.frame.contains(NSEvent.mouseLocation) }) ?? overlay[0]
    active.makeKeyAndOrderFront(nil)
    NSCursor.crosshair.set()
  }
  private func dismiss(restoreFocus: Bool = true) {
    let closing = overlay
    overlay.removeAll()
    for w in closing {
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
        let saved = try Library.standard.save(snap.png())
        DispatchQueue.main.async {
          self.lastURL = saved.url
          self.copyItem.isHidden = false
          self.copy(saved.url, screen: NSScreen.screens.first(where: { $0.displayID == displayID }))
          if let quit = self.activity.finishSaving(success: true) {
            NSApp.reply(toApplicationShouldTerminate: quit)
            return
          }
          if saved.tracked { self.sweep() } else { self.prefs.cleanupNotice = "本次截图未能登记，将自动保留。" }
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
    if preferences?.isVisible == true { prefs.access.refresh() }
    sweep()
  }
  @objc private func screensChanged() {
    activation += 1
    if !overlay.isEmpty { dismiss() }
  }
  private func sweep() {
    cleanupTimer?.invalidate()
    cleanupTimer = nil
    cleanupWork?.cancel()
    cleanupWork = nil
    let seconds = prefs.seconds
    prefs.cleanupNotice = ""
    guard seconds > 0 else { return }
    let work = Progress(totalUnitCount: 1)
    cleanupWork = work
    io.async { [weak self] in
      guard let self, !work.isCancelled else { return }
      let result = Library.standard.sweep(seconds: UInt64(seconds), progress: work)
      DispatchQueue.main.async { [self] in
        guard self.cleanupWork === work else { return }
        self.cleanupWork = nil
        if result.failures > 0 { self.prefs.cleanupNotice = "部分截图暂时无法移至废纸篓，稍后会重试。" }
        if let url = self.lastURL, !FileManager.default.fileExists(atPath: url.path) {
          self.copyItem.isHidden = true
        }
        if result.next_secs > 0 {
          self.cleanupTimer = Timer.scheduledTimer(
            withTimeInterval: TimeInterval(result.next_secs), repeats: false
          ) { [weak self] _ in
            Task { @MainActor in self?.sweep() }
          }
        }
      }
    }
  }
}
