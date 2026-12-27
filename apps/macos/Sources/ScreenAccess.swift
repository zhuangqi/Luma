import AppKit
import ScreenCaptureKit
import SwiftUI

// Keep observations local to the running application. A previous build's answer is not authority.
@MainActor
final class ScreenAccess: ObservableObject {
  enum Status: Equatable {
    case unknown, allowed, verified, denied, restart
    var prompt: String? {
      switch self {
      case .unknown: return "录屏权限待确认"
      case .allowed, .verified: return nil
      case .denied: return "录屏权限未生效"
      case .restart: return "请重启 Luma 后重试"
      }
    }
    var needsHelp: Bool { self == .denied || self == .restart }
  }

  enum Issue: Equatable {
    case denied, cancelled, other
    init(_ error: Error) {
      if error is CancellationError {
        self = .cancelled
        return
      }
      var cause = error as NSError
      // Some services wrap a framework error. Never classify errors by number alone.
      for _ in 0..<4 {
        if cause.domain == SCStreamError.errorDomain {
          switch SCStreamError.Code(rawValue: cause.code) {
          case .userDeclined:
            self = .denied
            return
          case .userStopped:
            self = .cancelled
            return
          default: break
          }
        }
        guard let inner = cause.userInfo[NSUnderlyingErrorKey] as? NSError else { break }
        cause = inner
      }
      self = .other
    }
  }

  @Published private(set) var status: Status = .unknown
  @Published private(set) var checking = false
  private let preflight: () -> Bool
  private var lastPreflight: Bool?

  init(preflight: @escaping () -> Bool = CGPreflightScreenCaptureAccess) {
    self.preflight = preflight
  }

  // Passive updates must never ask for permission or enumerate desktop windows.
  func refresh() {
    let value = preflight()
    guard value != lastPreflight else { return }
    lastPreflight = value
    status = value ? .allowed : .unknown
  }

  // A user action always goes through ScreenCaptureKit. An inconclusive preflight
  // must not trap the user in a loop before the framework can attempt capture.
  func perform<T>(_ operation: () async throws -> T) async throws -> T {
    do {
      let result = try await operation()
      if lastPreflight == nil || checking { lastPreflight = preflight() }
      status = .verified
      return result
    } catch {
      if Issue(error) == .denied {
        let value = preflight()
        lastPreflight = value
        status = value ? .restart : .denied
      }
      throw error
    }
  }

  func check(_ probe: () async throws -> Void) async throws {
    guard !checking else { return }
    checking = true
    defer { checking = false }
    try await perform(probe)
  }
}

struct ScreenAccessFooter: View {
  @ObservedObject var access: ScreenAccess
  let check: () -> Void
  let openSettings: () -> Void
  let restart: () -> Void

  var body: some View {
    let status = access.status
    if let prompt = status.prompt {
      VStack(alignment: .leading, spacing: 8) {
        HStack(spacing: 9) {
          Image(systemName: "lock.shield").font(.system(size: 15)).accessibilityHidden(true)
          Text(access.checking ? "正在检查录屏权限…" : prompt)
          Spacer(minLength: 4)
          Button("系统设置", action: openSettings)
          Button(status == .unknown ? "检查权限" : "重新检查", action: check)
            .help("检查系统提供的可用显示器，不截取或保存画面")
          if status.needsHelp {
            Button("重启 Luma", action: restart)
          }
        }
        if status.needsHelp {
          Text("在「录屏与系统录音」中开启 Luma 并重启应用。\n若仍未生效，请移除旧条目，再添加当前应用。")
            .foregroundStyle(SettingsColors.note)
            .fixedSize(horizontal: false, vertical: true)
        }
      }
      .font(.system(size: 12)).disabled(access.checking).padding(.horizontal, 4)
    }
  }
}
