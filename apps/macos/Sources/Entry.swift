import AppKit

@main struct Entry {
  @MainActor static func main() {
    let application = NSApplication.shared
    application.setActivationPolicy(.accessory)
    let controller = App()
    application.delegate = controller
    withExtendedLifetime(controller) { application.run() }
  }
}
