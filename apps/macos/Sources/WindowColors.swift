import SwiftUI

/// Shared macOS window and group colors. Keep these dynamic so open panels
/// update when the system changes its appearance.
enum WindowColors {
  static let background = Color(nsColor: .windowBackgroundColor)
  static let ink = Color(nsColor: .labelColor)
  static let note = Color(nsColor: .secondaryLabelColor)
  static let panel = ink.opacity(0.035)
  static let rule = Color(nsColor: .tertiarySystemFill)
  static let control = Color(nsColor: .secondarySystemFill)
}
