import SwiftUI

struct DropFace: View {
  @ObservedObject var model: QuickDrop
  private var state: DropState { model.state }
  private var devices: some View {
    Menu {
      Text("本机 · \(state.local)")
      if state.peers.isEmpty { Text("请在另一台电脑打开快传") }
      ForEach(state.peers) { p in
        Button {
          model.action(p.trusted ? "select" : "pair", p.id)
        } label: {
          Label(
            "\(p.name) · \(p.id.prefix(4))" + (p.trusted ? (p.online ? "" : "（离线）") : "（配对）"),
            systemImage: p.id == state.target ? "checkmark" : "desktopcomputer")
        }
      }
      if state.selected != nil || (state.texts > 0 && model.latest() != nil) { Divider() }
      if state.texts > 0, let url = model.latest() {
        Button("发送上次截图") { model.send([url]) }.disabled(!state.canSend)
      }
      if let peer = state.selected {
        Button("解除与 \(peer.name) 的配对", role: .destructive) { model.action("forget", peer.id) }
      }
    } label: {
      Text(String((state.selected?.name ?? "选择设备").prefix(12))).lineLimit(1)
        .font(.system(size: 13, weight: .medium))
    }.menuStyle(.borderlessButton)
  }
  var body: some View {
    VStack(spacing: 10) {
      HStack(spacing: 8) {
        if let icon = model.icon {
          Image(nsImage: icon).resizable().scaledToFit().frame(width: 26, height: 26)
        }
        Text("Luma").font(.system(size: 16, weight: .bold, design: .rounded))
        Spacer()
        Circle().fill(state.waiting ? Color.orange : state.ready ? .green : .secondary).frame(
          width: 7, height: 7)
        devices.fixedSize(horizontal: true, vertical: true)
        Button {
          model.hide()
        } label: {
          Image(systemName: "xmark.circle.fill").font(.system(size: 16)).foregroundStyle(.secondary)
        }.help("关闭")
      }.frame(height: 34).padding(.horizontal, 6)
      ZStack {
        RoundedRectangle(cornerRadius: 15).fill(
          model.hover ? Color.green.opacity(0.13) : WindowColors.panel)
        if state.token != 0 {
          VStack(spacing: 14) {
            Image(systemName: "lock.shield").font(.system(size: 30))
            Text("请核对两台电脑显示的验证码").foregroundStyle(.secondary)
            VStack(spacing: 4) {
              Text(String(state.prompt.dropLast(9))).lineLimit(1).truncationMode(.middle)
              Text(String(state.prompt.suffix(6))).font(.system(size: 24, weight: .semibold))
                .monospacedDigit()
            }
            let token = state.token
            HStack(spacing: 20) {
              Button("拒绝") { model.action("confirm", "no", token) }.buttonStyle(.bordered)
              Button("一致，配对") { model.action("confirm", "yes", token) }.buttonStyle(
                .borderedProminent
              ).tint(.accentColor)
            }.id(token)
          }.padding(12)
        } else {
          Button {
            if state.ready { model.choose() }
          } label: {
            VStack(spacing: 6) {
              DropArtwork(waiting: state.waiting).frame(width: 144, height: 88).scaleEffect(
                model.hover ? 1.06 : 1)
              Text(headline).font(.system(size: 16, weight: .semibold)).lineLimit(1).truncationMode(
                .middle)
              Text(hint).foregroundStyle(.secondary).font(.system(size: 12)).lineLimit(2)
                .multilineTextAlignment(.center)
              if state.progress >= 0 {
                ProgressView(value: Double(state.progress), total: 100).frame(width: 200).tint(
                  state.waiting ? .orange : .primary)
              }
            }.padding(10).frame(maxWidth: .infinity, maxHeight: .infinity).contentShape(Rectangle())
          }.help(state.ready ? "点按选择文件或文件夹" : "在右上角选择设备")
        }
      }.animation(.easeOut(duration: 0.15), value: model.hover)
      HStack(spacing: 14) {
        if state.texts > 0 {
          Button {
            model.copyText()
          } label: {
            Label("复制收到的文本 (\(state.texts))", systemImage: "doc.on.doc")
          }
        } else if model.captureEnabled {
          Button {
            if let url = model.latest() { model.send([url]) }
          } label: {
            Label("发送上次截图", systemImage: "viewfinder")
          }
          .disabled(!state.canSend || model.latest() == nil)
        }
        Spacer()
        if state.pending > 0 || state.waiting {
          let token = state.cancelToken
          Button(state.pending > 0 ? "取消发送 (\(state.pending))" : "取消接收") {
            model.action("cancel_at", "", token)
          }.id(token)
        } else {
          Button {
            model.openInbox()
          } label: {
            Label("接收文件夹", systemImage: "tray.and.arrow.down")
          }
        }
      }.frame(height: 30).padding(.horizontal, 7).font(.system(size: 12, weight: .medium))
    }.buttonStyle(.plain).padding(12).frame(
      width: QuickDrop.size.width, height: QuickDrop.size.height
    )
    .background(WindowColors.background, in: RoundedRectangle(cornerRadius: 22))
    .overlay(RoundedRectangle(cornerRadius: 22).strokeBorder(.primary.opacity(0.12)))
  }
  private var headline: String {
    if model.hover { return "松开发送到 " + (state.selected?.name ?? "") }
    if state.waiting || state.pending > 0 || state.progress >= 0 { return state.status }
    if state.selected == nil {
      return state.peers.contains(where: { $0.online }) ? "已发现附近的电脑" : "正在寻找附近的电脑"
    }
    return state.ready ? "拖到这里，松手即发" : "所选设备已离线"
  }
  private var hint: String {
    if state.waiting { return state.detail }
    if !state.ready && state.pending == 0 && state.progress < 0 {
      let online = state.peers.filter { $0.online }.count
      if online > 0 { return "有 \(online) 台电脑在线，点击右上角选择设备" }
    }
    if state.status.contains("失败") || state.status.contains("未完成") { return state.status }
    if state.progress >= 0 { return state.detail }
    if state.pending > 0 { return "队列中有 \(state.pending) 个任务" }
    if !state.ready { return "请在同一局域网的另一台电脑上打开快传" }
    guard let key = model.directShortcut else { return "拖入文件或按 ⌘ V 粘贴发送" }
    return "⌘ V 粘贴发送   ·   \(key.description) 全局直发"
  }
}

private struct DropArtwork: View {
  let waiting: Bool
  var body: some View {
    ZStack {
      Capsule().fill(.gray.opacity(0.14)).frame(width: 98, height: 6).offset(y: 37)
      RoundedRectangle(cornerRadius: 3).fill(
        .linearGradient(colors: [.gray, .gray.opacity(0.6)], startPoint: .top, endPoint: .bottom)
      ).frame(width: 18, height: 20).offset(y: 25)
      Capsule().fill(.gray).frame(width: 41, height: 4).offset(y: 35)
      ZStack {
        LinearGradient(
          colors: [
            Color(red: 0.53, green: 0.72, blue: 0.79), Color(red: 1, green: 0.84, blue: 0.64),
          ], startPoint: .topLeading, endPoint: .bottomTrailing)
        Circle().fill(Color(red: 1, green: 0.96, blue: 0.8)).frame(width: 18, height: 18).offset(
          x: 20, y: -9)
        Ellipse().fill(Color(red: 0.8, green: 0.57, blue: 0.44)).frame(width: 136, height: 58)
          .offset(x: -26, y: 31)
        Ellipse().fill(Color(red: 0.39, green: 0.5, blue: 0.47)).frame(width: 120, height: 56)
          .rotationEffect(.degrees(-16)).offset(x: 38, y: 26)
        Ellipse().fill(Color(red: 0.15, green: 0.29, blue: 0.27)).frame(width: 130, height: 52)
          .rotationEffect(.degrees(13)).offset(x: -30, y: 38)
      }.frame(width: 98, height: 56).clipShape(RoundedRectangle(cornerRadius: 4))
        .overlay(RoundedRectangle(cornerRadius: 5).stroke(Color(white: 0.16), lineWidth: 4)).offset(
          y: -8)
      Image(systemName: waiting ? "pause.fill" : "arrow.up").font(
        .system(size: waiting ? 15 : 20, weight: .semibold)
      ).foregroundStyle(
        .black
      ).frame(width: 31, height: 35)
        .background(Color(white: 0.99), in: RoundedRectangle(cornerRadius: 8)).shadow(
          color: .black.opacity(0.17), radius: 2, y: 2
        )
        .rotationEffect(.degrees(10)).offset(x: 44, y: 20)
    }.accessibilityHidden(true)
  }
}
