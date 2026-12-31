import AppKit
import ServiceManagement
import SwiftUI

// Use the property wrapper directly. The macOS 27 SDK also declares a State
// macro whose plugin is missing from standalone Command Line Tools.
typealias ViewState<Value> = SwiftUI.State<Value>

protocol LoginService {
  var status: SMAppService.Status { get }
  func register() throws
  func unregister() throws
}

extension SMAppService: LoginService {}

enum SettingsPage: String, CaseIterable, Identifiable {
  case general = "通用"
  case capture = "截图"
  case transfer = "快传"
  var id: Self { self }
}

final class Preferences: ObservableObject {
  static let periods = [0, 60, 300, 900, 1800, 3600, 21600, 86400, 259200, 604800, 2_592_000]
  static let defaultBorder: UInt32 = 0xffffff
  static let defaultInk = palette[0]
  @Published var borderRGB: UInt32 {
    didSet { defaults.set(Int(borderRGB), forKey: "borderRGB") }
  }
  @Published var inkRGB: UInt32 {
    didSet { defaults.set(Int(inkRGB), forKey: "inkRGB") }
  }
  @Published var showCustom = false
  @Published var custom = "7"
  @Published var unit = 86400
  @Published var pending: Int?
  let defaults: UserDefaults
  @Published var page = SettingsPage.general {
    didSet { if page != oldValue { stopRecording() } }
  }
  @Published var captureEnabled: Bool {
    didSet { changed(captureEnabled, "capture.enabled") }
  }
  @Published var transferEnabled: Bool {
    didSet { changed(transferEnabled, "drop.enabled") }
  }
  @Published var edgeEnabled: Bool {
    didSet { changed(!edgeEnabled, "drop.edgeDisabled") }
  }
  @Published var directEnabled: Bool {
    didSet { changed(!directEnabled, "drop.directDisabled") }
  }
  @Published private var shortcuts: [ShortcutAction: Shortcut]
  @Published var seconds: Int
  @Published private(set) var recordingAction: ShortcutAction?
  @Published var conflicts: Set<ShortcutAction> = []
  @Published private(set) var error = ""
  @Published private(set) var errorAction: ShortcutAction?
  var recording: Bool { recordingAction != nil }

  func shortcut(_ action: ShortcutAction) -> Shortcut {
    shortcuts[action] ?? action.initial
  }
  func enabled(_ action: ShortcutAction) -> Bool {
    switch action {
    case .capture: return captureEnabled
    case .panel: return transferEnabled
    case .direct: return transferEnabled && directEnabled
    }
  }
  func activeShortcut(_ action: ShortcutAction) -> Shortcut? {
    enabled(action) && !conflicts.contains(action) ? shortcut(action) : nil
  }
  var requestedShortcuts: [ShortcutAction: Shortcut] {
    shortcuts.filter { enabled($0.key) }
  }
  private func changed(_ value: Bool, _ name: String) {
    stopRecording()
    defaults.set(value, forKey: name)
    error = ""
    onFeaturesChanged()
  }
  private let loginService: LoginService
  @Published private(set) var loginStatus: SMAppService.Status = .notRegistered
  @Published private(set) var loginError = ""

  func refreshLogin() {
    loginStatus = loginService.status
    loginError = ""
  }

  func setLogin(_ enabled: Bool) {
    refreshLogin()
    guard enabled != (loginStatus == .enabled) else { return }
    if enabled && loginStatus == .requiresApproval {
      SMAppService.openSystemSettingsLoginItems()
      return
    }
    do {
      if enabled { try loginService.register() } else { try loginService.unregister() }
    } catch {
      loginError = "无法更改开机启动设置：" + error.localizedDescription
    }
    loginStatus = loginService.status
  }

  let access: ScreenAccess
  @Published var cleanupNotice = ""
  var checkAccess: () -> Void = {}
  var openPrivacy: () -> Void = {}
  var restart: () -> Void = {}
  var openFolder: () -> Void = {}
  var openInbox: () -> Void = {}
  var saveShortcut: (ShortcutAction, Shortcut) -> Bool = { _, _ in false }
  var onFeaturesChanged: () -> Void = {}
  var onRetention: () -> Void = {}
  private var keyMonitor: Any?

  @MainActor init(
    defaults: UserDefaults = .standard, access: ScreenAccess? = nil,
    loginService: LoginService = SMAppService.mainApp
  ) {
    self.loginService = loginService
    self.access = access ?? ScreenAccess()
    self.defaults = defaults
    func rgb(_ key: String, _ fallback: UInt32) -> UInt32 {
      guard let n = defaults.object(forKey: key) as? Int, (0...0xffffff).contains(n) else {
        return fallback
      }
      return UInt32(n)
    }
    self.borderRGB = rgb("borderRGB", Self.defaultBorder)
    self.inkRGB = rgb("inkRGB", Self.defaultInk)
    captureEnabled = defaults.object(forKey: "capture.enabled") as? Bool ?? true
    transferEnabled = defaults.bool(forKey: "drop.enabled")
    edgeEnabled = !defaults.bool(forKey: "drop.edgeDisabled")
    directEnabled = !defaults.bool(forKey: "drop.directDisabled")
    shortcuts = Dictionary(
      uniqueKeysWithValues: ShortcutAction.allCases.map { action in
        let saved = defaults.data(forKey: action.storage).flatMap {
          try? JSONDecoder().decode(Shortcut.self, from: $0)
        }
        if let saved, (try? Shortcut.parse(saved.code, saved.menuFlags)) == saved {
          return (action, saved)
        }
        return (action, action.initial)
      })
    self.seconds = max(0, defaults.integer(forKey: "retention"))
  }
  static func period(_ n: Int) -> String {
    if n == 0 { return "永不" }
    if n % 86400 == 0 { return "\(n/86400) 天后" }
    if n % 3600 == 0 { return "\(n/3600) 小时后" }
    return "\(n/60) 分钟后"
  }
  func setRetention(_ n: Int) {
    seconds = n
    defaults.set(n, forKey: "retention")
    onRetention()
  }
  func setShortcut(_ new: Shortcut, for action: ShortcutAction = .capture) {
    errorAction = action
    if let other = ShortcutAction.allCases.first(where: {
      $0 != action && enabled($0) && shortcut($0) == new
    }) {
      error = "与「\(other.title)」重复，请换一个组合键。"
      return
    }
    guard !enabled(action) || saveShortcut(action, new) else {
      error = "组合键已被占用，请换一个快捷键。"
      return
    }
    shortcuts[action] = new
    error = ""
    defaults.set(try? JSONEncoder().encode(new), forKey: action.storage)
    onFeaturesChanged()
  }

  func stopRecording() {
    if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
    keyMonitor = nil
    recordingAction = nil
  }

  func record(_ action: ShortcutAction = .capture) {
    let cancel = recordingAction == action
    stopRecording()
    if cancel { return }
    recordingAction = action
    error = ""
    keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
      guard let self, self.recordingAction == action else { return event }
      if event.isARepeat { return nil }
      self.stopRecording()
      if event.keyCode == 53 { return nil }
      do {
        self.setShortcut(
          try Shortcut.parse(UInt32(event.keyCode), event.modifierFlags), for: action)
      } catch {
        self.errorAction = action
        self.error = error.localizedDescription
      }
      return nil
    }
  }
}

@MainActor func makePreferencesWindow(_ model: Preferences) -> NSWindow {
  let view = NSHostingView(rootView: PreferencesView(model: model))
  let window = NSWindow(
    contentRect: NSRect(origin: .zero, size: view.fittingSize),
    styleMask: [.titled, .closable, .miniaturizable], backing: .buffered, defer: false)
  window.title = "Luma 设置"
  window.isReleasedWhenClosed = false
  window.isRestorable = false
  window.titlebarAppearsTransparent = true
  window.backgroundColor = .windowBackgroundColor
  window.contentView = view
  return window
}

extension View {
  fileprivate func settingsControl() -> some View {
    self.font(.system(size: 12, weight: .medium))
      .fixedSize().padding(.horizontal, 11).frame(minWidth: 108, minHeight: 29)
      .background(WindowColors.control, in: RoundedRectangle(cornerRadius: 8))
      .contentShape(Rectangle())
  }
}

struct PreferencesView: View {
  @ObservedObject var model: Preferences
  @ViewState private var showOCRKey = false

  private func group<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
    return VStack(spacing: 0, content: content)
      .background(WindowColors.panel, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
  }

  private var separator: some View {
    Rectangle().fill(WindowColors.rule).frame(height: 1)
      .padding(.leading, 60).padding(.trailing, 16)
  }

  private func row<T: View>(
    _ icon: String, _ title: String, _ note: String, @ViewBuilder _ action: () -> T
  ) -> some View {
    HStack(spacing: 12) {
      Image(systemName: icon)
        .font(.system(size: 16, weight: .medium))
        .frame(width: 32, height: 32)
        .background(WindowColors.control, in: RoundedRectangle(cornerRadius: 9))
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 4) {
        Text(title).font(.system(size: 13, weight: .semibold))
        Text(note).font(.system(size: 12)).foregroundStyle(WindowColors.note)
          .lineLimit(2).truncationMode(.middle).fixedSize(horizontal: false, vertical: true)
      }
      Spacer(minLength: 0)
      action().fixedSize()
    }.padding(.horizontal, 16).frame(minHeight: 66)
  }

  private func shortcutButton(_ action: ShortcutAction) -> some View {
    let key = model.shortcut(action)
    let recording = model.recordingAction == action
    return Button {
      model.record(action)
    } label: {
      HStack(spacing: 4) {
        ForEach(recording ? ["正在录制…"] : key.modifiers + [key.keyName], id: \.self) { part in
          Text(part)
            .font(.system(size: 13, weight: .semibold, design: .rounded))
            .padding(.horizontal, 8).frame(minWidth: 29, minHeight: 28)
            .foregroundStyle(WindowColors.background)
            .background(WindowColors.ink, in: RoundedRectangle(cornerRadius: 7))
        }
      }.contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .accessibilityLabel(recording ? "取消录制" : "修改「\(action.title)」快捷键")
    .accessibilityValue(recording ? "正在录制" : key.description)
    .help(recording ? "取消录制" : "录制「\(action.title)」快捷键")
  }

  @ViewBuilder private func shortcutRow(_ action: ShortcutAction, _ icon: String, _ hint: String)
    -> some View
  {
    let editing = model.recordingAction == action
    row(icon, action.title, editing ? "按下新组合键，按 Esc 取消" : hint) {
      HStack(spacing: 14) {
        if action != .direct || model.directEnabled { shortcutButton(action) }
        if action == .direct {
          Toggle("启用剪贴板直发", isOn: $model.directEnabled).labelsHidden().toggleStyle(.switch)
        }
      }
    }
    if model.errorAction == action && !model.error.isEmpty {
      notice(model.error)
    } else if model.conflicts.contains(action) {
      notice("快捷键 \(model.shortcut(action).description) 已被占用，请点按按键重新录制。")
    }
  }

  private func swatch(_ name: String, _ rgb: Binding<UInt32>) -> some View {
    let color = Binding<Color>(
      get: { Color(cgColor: srgb(rgb.wrappedValue)) },
      set: { value in
        guard let c = NSColor(value).usingColorSpace(.sRGB) else { return }
        func channel(_ x: CGFloat) -> UInt32 { UInt32((min(1, max(0, x)) * 255).rounded()) }
        rgb.wrappedValue =
          channel(c.redComponent) << 16 | channel(c.greenComponent) << 8 | channel(c.blueComponent)
      })
    return ColorPicker(name, selection: color, supportsOpacity: false)
      .font(.system(size: 12)).fixedSize()
      .help(name == "选区" ? "设置截图时的选区边框颜色" : "设置矩形和画笔的初始颜色")
  }
  private func change(_ n: Int) {
    model.stopRecording()
    if n == model.seconds { return }
    if n > 0 && (model.seconds == 0 || n < model.seconds) {
      model.pending = n
    } else {
      model.setRetention(n)
    }
  }
  private var colorControls: some View {
    HStack(spacing: 12) {
      swatch("选区", $model.borderRGB)
      swatch("标注", $model.inkRGB)
      Button {
        model.borderRGB = Preferences.defaultBorder
        model.inkRGB = Preferences.defaultInk
      } label: {
        Image(systemName: "arrow.counterclockwise")
          .frame(width: 22, height: 26).contentShape(Rectangle())
      }.buttonStyle(.plain)
        .accessibilityLabel("恢复默认颜色").help("恢复默认颜色")
        .disabled(
          model.borderRGB == Preferences.defaultBorder && model.inkRGB == Preferences.defaultInk)
    }
  }

  private var retentionMenu: some View {
    Menu {
      ForEach(Preferences.periods, id: \.self) { n in
        Button {
          change(n)
        } label: {
          if n == model.seconds {
            Label(Preferences.period(n), systemImage: "checkmark")
          } else {
            Text(Preferences.period(n))
          }
        }
      }
      Divider()
      Button("自定义…") {
        model.stopRecording()
        model.showCustom = true
      }
    } label: {
      Text(Preferences.period(model.seconds))
    }
    .menuStyle(.borderlessButton).menuIndicator(.visible)
    .settingsControl()
    .accessibilityLabel("自动清理")
    .accessibilityValue(Preferences.period(model.seconds))
  }

  private func notice(_ message: String) -> some View {
    Label(message, systemImage: "exclamationmark.triangle")
      .font(.system(size: 12)).fixedSize(horizontal: false, vertical: true)
      .frame(maxWidth: .infinity, alignment: .leading)
      .padding(.horizontal, 16).padding(.bottom, 12)
  }

  private var general: some View {
    VStack(spacing: 14) {
      group {
        row("viewfinder", "截图", model.captureEnabled ? "框选屏幕、标注并复制图片路径" : "开启后可用快捷键截图和标注") {
          Toggle("截图", isOn: $model.captureEnabled).labelsHidden().toggleStyle(.switch)
        }
        separator
        row(
          "paperplane", "局域网快传", model.transferEnabled ? "关闭后暂停收发，重新开启时自动续传" : "开启后可在同一局域网收发文件和文本"
        ) {
          Toggle("局域网快传", isOn: $model.transferEnabled).labelsHidden().toggleStyle(.switch)
        }
      }
      group {
        row(
          "power", "开机启动",
          model.loginStatus == .requiresApproval
            ? "请在系统设置的登录项中允许 Luma" : "登录后自动在菜单栏运行 Luma"
        ) {
          if model.loginStatus == .requiresApproval {
            Button("打开登录项") { SMAppService.openSystemSettingsLoginItems() }
          }
          Toggle(
            "开机启动",
            isOn: Binding(
              get: { model.loginStatus == .enabled }, set: model.setLogin)
          ).labelsHidden().toggleStyle(.switch)
        }
        if !model.loginError.isEmpty { notice(model.loginError) }
      }
      if !model.conflicts.isEmpty {
        notice("有快捷键被占用，请在对应的功能页修改。")
      }
    }
  }

  private func enableRow(_ name: String, _ binding: Binding<Bool>) -> some View {
    HStack {
      Text("\(name)已关闭").foregroundStyle(WindowColors.note)
      Spacer()
      Button("开启\(name)") { binding.wrappedValue = true }
    }.font(.system(size: 12)).padding(.horizontal, 4)
  }

  private var capture: some View {
    VStack(spacing: 14) {
      if !model.captureEnabled { enableRow("截图", $model.captureEnabled) }
      group {
        shortcutRow(.capture, "keyboard", "点按右侧按键即可修改")
        separator
        row("paintpalette", "默认颜色", "选区边框不会出现在截图中") { colorControls }
      }
      group {
        row(
          "folder", "保存位置", (Library.standard.folder.path as NSString).abbreviatingWithTildeInPath
        ) {
          Button(action: model.openFolder) { Text("在访达中打开").settingsControl() }.buttonStyle(.plain)
        }
        separator
        row("clock.arrow.circlepath", "自动清理", "到期移至废纸篓，保留已修改的截图") {
          retentionMenu
        }
        if !model.cleanupNotice.isEmpty { notice(model.cleanupNotice) }
        separator
        row("text.viewfinder", "提取文字", "T 提取文字，Shift + T 翻译选区") {
          Button {
            model.stopRecording()
            showOCRKey = true
          } label: { Text("配置 API Key").settingsControl() }
            .buttonStyle(.plain)
        }
        separator
        HStack(spacing: 12) {
          Image(systemName: "doc.on.clipboard").frame(width: 32).accessibilityHidden(true)
          Text("独立终端粘贴路径，其他窗口粘贴图片")
          Spacer()
        }.font(.system(size: 12)).foregroundStyle(WindowColors.note)
          .padding(.horizontal, 16).frame(height: 38)
      }
      if model.captureEnabled {
        ScreenAccessFooter(
          access: model.access,
          check: {
            model.stopRecording()
            model.checkAccess()
          },
          openSettings: {
            model.stopRecording()
            model.openPrivacy()
          },
          restart: model.restart)
      }
    }
  }

  private var transfer: some View {
    VStack(spacing: 14) {
      if !model.transferEnabled { enableRow("快传", $model.transferEnabled) }
      group {
        shortcutRow(.panel, "keyboard", "打开后，拖入文件或按 ⌘V 发送")
        separator
        shortcutRow(.direct, "paperplane", "直接发送剪贴板内容给默认设备")
        separator
        row("rectangle.righthalf.inset.filled", "拖文件到屏幕右侧打开快传", "默认设备在线时，拖到面板上松手即发") {
          Toggle("拖文件到屏幕右侧打开快传", isOn: $model.edgeEnabled).labelsHidden().toggleStyle(.switch)
        }
      }
      group {
        row(
          "tray.and.arrow.down", "接收位置",
          (QuickDrop.downloads.path as NSString).abbreviatingWithTildeInPath
        ) {
          Button(action: model.openInbox) { Text("在访达中打开").settingsControl() }.buttonStyle(.plain)
        }
      }
      Text("关闭面板仍可接收。关闭快传后暂停收发，重新开启时自动续传。")
        .font(.system(size: 12)).foregroundStyle(WindowColors.note)
        .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 4)
    }
  }

  var body: some View {
    VStack(spacing: 16) {
      Picker("设置分类", selection: $model.page) {
        ForEach(SettingsPage.allCases) { page in Text(page.rawValue).tag(page) }
      }.pickerStyle(.segmented).labelsHidden().frame(width: 248)
      switch model.page {
      case .general: general
      case .capture: capture
      case .transfer: transfer
      }
    }
    .padding(.top, 12).padding(.bottom, 20).padding(.horizontal, 20)
    .frame(width: 518).fixedSize(horizontal: false, vertical: true)
    .foregroundStyle(WindowColors.ink)
    .background(WindowColors.background)
    .alert(
      "更改自动清理时间？",
      isPresented: Binding(get: { model.pending != nil }, set: { if !$0 { model.pending = nil } }),
      presenting: model.pending
    ) { n in
      Button("取消", role: .cancel) {}
      Button("确认") { model.setRetention(n) }
    } message: { n in
      Text("Luma 创建的截图将在 \(Preferences.period(n))移至废纸篓。此规则也适用于之前保存的截图，已到期的会立即清理。")
    }
    .sheet(isPresented: $showOCRKey) { OCRKeyEditor() }
    .sheet(isPresented: $model.showCustom) {
      VStack(alignment: .leading, spacing: 16) {
        Text("自定义保留时间").font(.headline)
        HStack {
          TextField("数量", text: $model.custom).frame(width: 100)
          Picker("", selection: $model.unit) {
            Text("分钟").tag(60)
            Text("小时").tag(3600)
            Text("天").tag(86400)
          }.labelsHidden().frame(width: 92)
        }
        HStack {
          Spacer()
          Button("取消") { model.showCustom = false }.keyboardShortcut(.cancelAction)
          Button("继续") {
            model.showCustom = false
            let n = (Int(model.custom) ?? 0) * model.unit
            DispatchQueue.main.async { change(n) }
          }.keyboardShortcut(.defaultAction).disabled(!(1...9999).contains(Int(model.custom) ?? 0))
        }
      }.padding(24)
    }
  }
}
