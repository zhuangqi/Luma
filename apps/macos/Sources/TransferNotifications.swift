import AppKit
import UserNotifications

// Matches luma_transfer::Arrival. Text is a status only, never clipboard content.
struct Arrival: Decodable {
  enum Kind: String, Decodable { case files, text }
  let kind: Kind
  let message: String
  let item: String?

  var content: UNMutableNotificationContent {
    let content = UNMutableNotificationContent()
    content.title = kind == .files ? "快传 · 收到文件" : "快传 · 收到文本"
    content.body = message
    content.threadIdentifier = "luma.transfer"
    content.userInfo = ["kind": kind.rawValue, "item": item ?? ""]
    return content
  }

  // A notification may outlive the transfer engine and its files.
  static func existingItem(_ name: String, in folder: URL) -> URL? {
    guard !name.isEmpty, name != ".", name != "..",
      !name.contains(where: { "/\\:\0".contains($0) }),
      let root = try? folder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey]),
      root.isDirectory == true, root.isSymbolicLink == false
    else { return nil }
    let item = folder.appendingPathComponent(name)
    guard let values = try? item.resourceValues(forKeys: [
      .isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey,
    ]), values.isSymbolicLink == false, values.isDirectory == true || values.isRegularFile == true
    else { return nil }
    return item
  }
}

final class TransferNotifications: NSObject, UNUserNotificationCenterDelegate {
  @MainActor private weak var drop: QuickDrop?
  @MainActor private var requested = false

  @MainActor func install(_ drop: QuickDrop) {
    self.drop = drop
    UNUserNotificationCenter.current().delegate = self
  }

  @MainActor func requestIfNeeded() {
    guard !requested else { return }
    requested = true
    Task {
      let center = UNUserNotificationCenter.current()
      guard await center.notificationSettings().authorizationStatus == .notDetermined else { return }
      _ = try? await center.requestAuthorization(options: [.alert])
    }
  }

  @MainActor func post(_ events: [Arrival]) {
    Task {
      let center = UNUserNotificationCenter.current()
      let settings = await center.notificationSettings()
      guard settings.authorizationStatus == .authorized || settings.authorizationStatus == .provisional
      else {
        if let last = events.last { drop?.showArrival(last) }
        return
      }
      for event in events {
        let request = UNNotificationRequest(
          identifier: UUID().uuidString, content: event.content, trigger: nil)
        do { try await center.add(request) } catch { drop?.showArrival(event) }
      }
    }
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
    withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
  ) {
    completionHandler([.banner, .list])
  }

  func userNotificationCenter(
    _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    let info = response.notification.request.content.userInfo
    guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
      let raw = info["kind"] as? String, let kind = Arrival.Kind(rawValue: raw)
    else {
      completionHandler()
      return
    }
    let item = info["item"] as? String
    DispatchQueue.main.async { [weak self] in
      defer { completionHandler() }
      self?.drop?.activate(kind, item: item)
    }
  }
}
