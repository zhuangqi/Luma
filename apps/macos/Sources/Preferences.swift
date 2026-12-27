import AppKit
import SwiftUI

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
  @Published var shortcut: Shortcut
  @Published var seconds: Int
  @Published var recording = false
  @Published var error = ""
  let access: ScreenAccess
  @Published var cleanupNotice = ""
  var checkAccess: () -> Void = {}
  var openPrivacy: () -> Void = {}
  var restart: () -> Void = {}
  var openFolder: () -> Void = {}
  var saveShortcut: (Shortcut) -> Bool = { _ in false }
  var onRetention: () -> Void = {}
  private var keyMonitor: Any?

  @MainActor init(defaults: UserDefaults = .standard, access: ScreenAccess? = nil) {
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
    self.shortcut =
      defaults.data(forKey: "shortcut").flatMap {
        try? JSONDecoder().decode(Shortcut.self, from: $0)
      } ?? .initial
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
  func setShortcut(_ new: Shortcut) {
    guard saveShortcut(new) else {
      error = "组合键已被占用，请换一个快捷键。"
      return
    }
    shortcut = new
    error = ""
    defaults.set(try? JSONEncoder().encode(new), forKey: "shortcut")
  }
  func stopRecording() {
    if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
    keyMonitor = nil
    recording = false
  }
  func record() {
    if recording {
      stopRecording()
      return
    }
    recording = true
    error = ""
    keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
      guard let self, self.recording else { return event }
      if event.isARepeat { return nil }
      self.stopRecording()
      if event.keyCode == 53 { return nil }
      do { self.setShortcut(try Shortcut.parse(UInt32(event.keyCode), event.modifierFlags)) } catch
      { self.error = error.localizedDescription }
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
  window.backgroundColor = SettingsColors.window
  window.contentView = view
  return window
}

// Use the same warm ivory and charcoal in the title bar and in SwiftUI.
enum SettingsColors {
  private static func adaptive(_ light: UInt32, _ dark: UInt32) -> NSColor {
    NSColor(name: nil) { appearance in
      let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
      return NSColor(cgColor: srgb(isDark ? dark : light))!
    }
  }
  static let window = adaptive(0xfbf5eb, 0x1d1c1d)
  static let bottom = Color(nsColor: adaptive(0xf2e9dc, 0x171718))
  static let panel = Color(nsColor: adaptive(0xfffdf9, 0x292829))
  static let ink = Color(nsColor: adaptive(0x252425, 0xfbf5eb))
  static let note = Color(nsColor: adaptive(0x706961, 0xbdb6ae))
  static let rule = ink.opacity(0.11)
  static let control = ink.opacity(0.065)
}

extension View {
  fileprivate func settingsControl() -> some View {
    self.font(.system(size: 12, weight: .medium))
      .fixedSize().padding(.horizontal, 11).frame(minWidth: 108, minHeight: 29)
      .background(SettingsColors.control, in: RoundedRectangle(cornerRadius: 8))
      .contentShape(Rectangle())
  }
}

struct PreferencesView: View {
  @ObservedObject var model: Preferences

  private func group<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
    let shape = RoundedRectangle(cornerRadius: 16, style: .continuous)
    return VStack(spacing: 0, content: content)
      .background(SettingsColors.panel, in: shape)
      .clipShape(shape)
      .overlay(shape.strokeBorder(SettingsColors.rule, lineWidth: 0.75))
  }

  private var separator: some View {
    Rectangle().fill(SettingsColors.rule).frame(height: 0.5)
      .padding(.leading, 60).padding(.trailing, 16)
  }

  private func row<T: View>(
    _ icon: String, _ title: String, _ note: String, @ViewBuilder _ action: () -> T
  ) -> some View {
    HStack(spacing: 12) {
      Image(systemName: icon)
        .font(.system(size: 16, weight: .medium))
        .frame(width: 32, height: 32)
        .background(SettingsColors.control, in: RoundedRectangle(cornerRadius: 9))
        .accessibilityHidden(true)
      VStack(alignment: .leading, spacing: 4) {
        Text(title).font(.system(size: 13, weight: .semibold))
        Text(note).font(.system(size: 12)).foregroundStyle(SettingsColors.note)
          .lineLimit(2).truncationMode(.middle).fixedSize(horizontal: false, vertical: true)
      }
      Spacer(minLength: 0)
      action().fixedSize()
    }.padding(.horizontal, 16).frame(minHeight: 66)
  }

  private var shortcutButton: some View {
    Button(action: model.record) {
      HStack(spacing: 4) {
        ForEach(
          model.recording ? ["正在录制…"] : model.shortcut.modifiers + [model.shortcut.keyName],
          id: \.self
        ) { key in
          Text(key)
            .font(.system(size: 13, weight: .semibold, design: .rounded))
            .padding(.horizontal, 8).frame(minWidth: 29, minHeight: 28)
            .foregroundStyle(SettingsColors.panel)
            .background(SettingsColors.ink, in: RoundedRectangle(cornerRadius: 7))
        }
      }.contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .accessibilityLabel(model.recording ? "取消录制" : "修改截图快捷键")
    .accessibilityValue(model.recording ? "正在录制" : model.shortcut.description)
    .help(model.recording ? "取消录制" : "录制截图快捷键")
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

  var body: some View {
    VStack(spacing: 14) {
      group {
        row("keyboard", "全局截图快捷键", model.recording ? "按下新组合键，按 Esc 取消" : "点按右侧按键即可修改") {
          shortcutButton
        }
        if !model.error.isEmpty { notice(model.error) }
        separator
        row("paintpalette", "默认颜色", "选区边框不会出现在截图中") {
          colorControls
        }
      }
      group {
        row(
          "folder", "保存位置", (Library.standard.folder.path as NSString).abbreviatingWithTildeInPath
        ) {
          Button(action: model.openFolder) {
            Text("在访达中打开").settingsControl()
          }.buttonStyle(.plain)
        }
        separator
        row("clock.arrow.circlepath", "自动清理", "到期移至废纸篓，保留已修改的截图") {
          retentionMenu
        }
        if !model.cleanupNotice.isEmpty { notice(model.cleanupNotice) }
        HStack(spacing: 12) {
          Image(systemName: "doc.on.clipboard").frame(width: 32).accessibilityHidden(true)
          Text("截图后自动复制文件路径，按 ⌘V 粘贴")
          Spacer()
        }
        .font(.system(size: 12)).foregroundStyle(SettingsColors.note)
        .padding(.horizontal, 16).frame(height: 38)
        .background { Rectangle().fill(SettingsColors.ink.opacity(0.035)) }
      }
      ScreenAccessFooter(
        access: model.access,
        check: {
          model.stopRecording()
          model.checkAccess()
        },
        openSettings: {
          model.stopRecording()
          model.openPrivacy()
        }, restart: model.restart)
    }
    .padding(.top, 12).padding(.bottom, 20).padding(.horizontal, 20)
    .frame(width: 518).fixedSize(horizontal: false, vertical: true)
    .foregroundStyle(SettingsColors.ink)
    .background(
      LinearGradient(
        colors: [Color(nsColor: SettingsColors.window), SettingsColors.bottom],
        startPoint: .top, endPoint: .bottom)
    )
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
