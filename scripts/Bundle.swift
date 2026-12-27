import CryptoKit
import Foundation
import Security

// A fresh signed bundle avoids leaving previously built icons in Resources.
// Give each distinct icon its own name so Launch Services can invalidate its cached image.
let manager = FileManager.default
let build = URL(fileURLWithPath: "build", isDirectory: true)
let destination = build.appendingPathComponent("Luma.app")
let staging = build.appendingPathComponent(".package-" + UUID().uuidString)
let app = staging.appendingPathComponent("Luma.app")
let contents = app.appendingPathComponent("Contents")
let resources = contents.appendingPathComponent("Resources")
let binary = contents.appendingPathComponent("MacOS/Luma")

func codesign(_ arguments: String...) throws {
  let command = Process()
  command.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
  command.arguments = arguments
  try command.run()
  command.waitUntilExit()
  guard command.terminationStatus == 0 else {
    throw NSError(domain: "Luma.codesign", code: Int(command.terminationStatus))
  }
}

struct SigningFailure: LocalizedError {
  let message: String
  var errorDescription: String? { message }
}

func existingTeam() -> String? {
  var code: SecStaticCode?
  var info: CFDictionary?
  guard SecStaticCodeCreateWithPath(destination as CFURL, [], &code) == errSecSuccess,
    let code,
    SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info)
      == errSecSuccess,
    let fields = info as? [String: Any]
  else { return nil }
  return fields[kSecCodeInfoTeamIdentifier as String] as? String
}

func signingIdentity() throws -> String {
  if let explicit = ProcessInfo.processInfo.environment["SIGN_IDENTITY"], !explicit.isEmpty {
    return explicit
  }
  let local = URL(fileURLWithPath: ".toolchain/signing-identity")
  if manager.fileExists(atPath: local.path) {
    let name = try String(contentsOf: local, encoding: .utf8)
      .trimmingCharacters(in: .whitespacesAndNewlines)
    guard !name.isEmpty, name != "-", !name.contains("\n") else {
      throw SigningFailure(message: "请在 .toolchain/signing-identity 指定一个有效签名身份。")
    }
    return name
  }
  guard existingTeam() == nil else {
    throw SigningFailure(message: "旧版本已使用开发者证书。请恢复 .toolchain/signing-identity 或指定 SIGN_IDENTITY。")
  }
  return "-"
}

func package() throws {
  let identity = try signingIdentity()
  let icon = try Data(contentsOf: build.appendingPathComponent("Luma.icns"))
  let suffix = SHA256.hash(data: icon).prefix(6).map { String(format: "%02x", $0) }.joined()
  let plist = try Data(contentsOf: URL(fileURLWithPath: "apps/macos/Info.plist"))
  var info = try PropertyListSerialization.propertyList(from: plist, format: nil) as! [String: Any]
  let name = (info["CFBundleIconFile"] as! String) + "-" + suffix
  info["CFBundleIconFile"] = name
  try manager.createDirectory(at: resources, withIntermediateDirectories: true)
  defer { try? manager.removeItem(at: staging) }
  try manager.createDirectory(
    at: binary.deletingLastPathComponent(), withIntermediateDirectories: true)
  try manager.copyItem(at: build.appendingPathComponent("Luma"), to: binary)
  try icon.write(to: resources.appendingPathComponent(name + ".icns"))
  try manager.copyItem(
    at: URL(fileURLWithPath: "assets/MenuBar.svg"),
    to: resources.appendingPathComponent("MenuBar.svg"))
  try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
    .write(to: contents.appendingPathComponent("Info.plist"))
  // This is an offline local build. No submission or timestamp request is made.
  if identity == "-" {
    try codesign(
      "--force", "--sign", "-", "--identifier", info["CFBundleIdentifier"] as! String, app.path)
  } else {
    try codesign(
      "--force", "--options", "runtime", "--timestamp=none", "--sign", identity,
      "--identifier", info["CFBundleIdentifier"] as! String, app.path)
  }
  try codesign("--verify", "--strict", app.path)
  if manager.fileExists(atPath: destination.path) {
    _ = try manager.replaceItemAt(destination, withItemAt: app, options: .usingNewMetadataOnly)
  } else {
    try manager.moveItem(at: app, to: destination)
  }
  try codesign("--verify", "--strict", destination.path)
}

do {
  try package()
} catch {
  FileHandle.standardError.write(
    Data(("Luma 构建失败，未自动切换到临时签名。\(error.localizedDescription)\n").utf8))
  exit(1)
}
