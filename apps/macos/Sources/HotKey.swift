import AppKit
import Carbon.HIToolbox

struct Shortcut: Codable, Equatable {
  let code: UInt32
  let flags: UInt32
  static let initial = Shortcut(code: 0, flags: UInt32(optionKey))
  static let labels: [UInt32: String] = [
    0: "A", 1: "S", 2: "D", 3: "F", 4: "H", 5: "G", 6: "Z", 7: "X", 8: "C", 9: "V", 11: "B",
    12: "Q",
    13: "W", 14: "E", 15: "R", 16: "Y", 17: "T", 18: "1", 19: "2", 20: "3", 21: "4", 22: "6",
    23: "5",
    24: "=", 25: "9", 26: "7", 27: "−", 28: "8", 29: "0", 30: "]", 31: "O", 32: "U", 33: "[",
    34: "I",
    35: "P", 37: "L", 38: "J", 39: "’", 40: "K", 41: ";", 42: "\\", 43: ",", 44: "/", 45: "N",
    46: "M",
    47: ".", 49: "空格", 50: "`", 122: "F1", 120: "F2", 99: "F3", 118: "F4", 96: "F5", 97: "F6",
    98: "F7", 100: "F8", 101: "F9", 109: "F10", 103: "F11", 111: "F12",
  ]
  var modifiers: [String] {
    var keys: [String] = []
    if flags & UInt32(controlKey) != 0 { keys.append("⌃") }
    if flags & UInt32(optionKey) != 0 { keys.append("⌥") }
    if flags & UInt32(shiftKey) != 0 { keys.append("⇧") }
    if flags & UInt32(cmdKey) != 0 { keys.append("⌘") }
    return keys
  }
  var keyName: String { Self.labels[code] ?? "?" }
  var description: String { modifiers.joined() + " " + keyName }
  static func parse(_ code: UInt32, _ m: NSEvent.ModifierFlags) throws -> Self {
    var flags: UInt32 = 0
    if m.contains(.command) { flags |= UInt32(cmdKey) }
    if m.contains(.option) { flags |= UInt32(optionKey) }
    if m.contains(.control) { flags |= UInt32(controlKey) }
    guard flags != 0, labels[code] != nil else { throw Failure("请按下 ⌘、⌥ 或 ⌃，再加字母、数字或功能键。") }
    if m.contains(.shift) { flags |= UInt32(shiftKey) }
    if flags == UInt32(cmdKey), [0, 6, 7, 8, 9, 12, 13, 43].contains(code) {
      throw Failure("这是常用的系统快捷键，请换一个组合。")
    }
    return Self(code: code, flags: flags)
  }
}

final class HotKey {
  private let signature: OSType
  private var token: EventHotKeyRef?
  private var handler: EventHandlerRef?
  fileprivate private(set) var current: Shortcut?
  private var sequence: UInt32 = 0
  var trigger: () -> Void = {}
  init(signature: OSType = 0x4c55_4d41) {
    self.signature = signature
    var type = EventTypeSpec(
      eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
    InstallEventHandler(
      GetApplicationEventTarget(),
      { _, event, info in
        guard let info, let event else { return OSStatus(eventNotHandledErr) }
        var id = EventHotKeyID()
        let ok = GetEventParameter(
          event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
          nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
        let hotkey = Unmanaged<HotKey>.fromOpaque(info).takeUnretainedValue()
        guard ok == noErr, id.signature == hotkey.signature else {
          return OSStatus(eventNotHandledErr)
        }
        if id.id == hotkey.sequence { hotkey.trigger() }
        return noErr
      }, 1, &type, Unmanaged.passUnretained(self).toOpaque(), &handler)
  }
  func register(_ key: Shortcut) -> Bool {
    if key == current { return true }
    guard handler != nil else { return false }
    var proposed: EventHotKeyRef?
    let id = EventHotKeyID(signature: signature, id: sequence &+ 1)
    guard
      RegisterEventHotKey(key.code, key.flags, id, GetApplicationEventTarget(), 0, &proposed)
        == noErr
    else { return false }
    if let old = token { UnregisterEventHotKey(old) }
    token = proposed
    current = key
    sequence = id.id
    return true
  }
  // Some input sources deliver key-down directly to the key window, bypassing Carbon.
  // Only match the registered combination while the settings window has focus.
  func handleLocal(_ event: NSEvent) -> Bool {
    guard event.type == .keyDown, let current, current.code == UInt32(event.keyCode),
      (try? Shortcut.parse(current.code, event.modifierFlags)) == current
    else { return false }
    if !event.isARepeat { trigger() }
    return true
  }

  func unregister() {
    guard token != nil else { return }
    if let token { UnregisterEventHotKey(token) }
    token = nil
    current = nil
    sequence &+= 1
  }
  deinit {
    unregister()
    if let handler { RemoveEventHandler(handler) }
  }
}

enum ShortcutAction: Int, CaseIterable {
  case capture, panel, direct

  var signature: OSType { 0x4c55_4d41 + UInt32(rawValue) }
  var title: String {
    switch self {
    case .capture: return "开始截图"
    case .panel: return "打开快传面板"
    case .direct: return "剪贴板直发"
    }
  }
  var storage: String {
    switch self {
    case .capture: return "shortcut"
    case .panel: return "drop.panelShortcut"
    case .direct: return "drop.directShortcut"
    }
  }
  var initial: Shortcut {
    switch self {
    case .capture: return .initial
    case .panel: return Shortcut(code: 1, flags: UInt32(optionKey | shiftKey))
    case .direct: return Shortcut(code: 1, flags: UInt32(optionKey))
    }
  }
}

extension Shortcut {
  var menuFlags: NSEvent.ModifierFlags {
    var result = NSEvent.ModifierFlags()
    if flags & UInt32(cmdKey) != 0 { result.insert(.command) }
    if flags & UInt32(optionKey) != 0 { result.insert(.option) }
    if flags & UInt32(shiftKey) != 0 { result.insert(.shift) }
    if flags & UInt32(controlKey) != 0 { result.insert(.control) }
    return result
  }

  var menuKey: String {
    switch code {
    case 49: return " "
    case 27: return "-"
    case 39: return "'"
    default:
      if keyName.hasPrefix("F"), let number = Int(keyName.dropFirst()),
        let scalar = UnicodeScalar(NSF1FunctionKey + number - 1)
      {
        return String(scalar)
      }
      return keyName.lowercased()
    }
  }
}

/// Each action has its own Carbon signature. Disabled actions hold no global keys.
final class ShortcutBindings {
  private let keys = ShortcutAction.allCases.map { HotKey(signature: $0.signature) }
  var trigger: (ShortcutAction) -> Void = { _ in }

  init() {
    for action in ShortcutAction.allCases {
      keys[action.rawValue].trigger = { [weak self] in self?.trigger(action) }
    }
  }

  func register(_ key: Shortcut, for action: ShortcutAction) -> Bool {
    let binding = keys[action.rawValue]
    guard !keys.contains(where: { $0 !== binding && $0.current == key }) else { return false }
    return binding.register(key)
  }

  func unregisterAll() { keys.forEach { $0.unregister() } }

  func update(_ requested: [ShortcutAction: Shortcut]) -> Set<ShortcutAction> {
    for action in ShortcutAction.allCases where requested[action] == nil {
      keys[action.rawValue].unregister()
    }
    var conflicts: Set<ShortcutAction> = []
    for action in ShortcutAction.allCases {
      if let key = requested[action], !register(key, for: action) {
        conflicts.insert(action)
      }
    }
    return conflicts
  }
  func handleLocal(_ event: NSEvent) -> Bool {
    keys.contains { $0.handleLocal(event) }
  }
}
