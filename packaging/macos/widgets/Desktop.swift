// A native desktop surface for the same SwiftUI views, independent of
// WidgetKit's gallery and timeline budget. Only created at the user's request.
import AppKit
import SwiftUI

@available(macOS 14, *)
struct PanelButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.72 : 1)
            .scaleEffect(configuration.isPressed ? 0.98 : 1)
    }
}

@available(macOS 14, *)
private struct Card: View {
    let state: State
    let kind: Kind
    let large: Bool
    @Environment(\.colorScheme) var scheme

    var body: some View {
        let theme = state.theme(light: scheme == .light)
        let shape = RoundedRectangle(cornerRadius: 22, style: .continuous)
        Face(state: state, kind: kind, large: large)
            .padding(16)
            .frame(width: kind == .power ? 155 : 329, height: large ? 329 : 155)
            .background(Color(rgb: theme.bg), in: shape)
            .overlay {
                if let outline = theme.outline {
                    shape.strokeBorder(Color(rgb: outline), lineWidth: 1).allowsHitTesting(false)
                }
            }
    }
}

@available(macOS 14, *)
private final class CardView: NSHostingView<Card> {
    override var mouseDownCanMoveWindow: Bool { true }
}

@available(macOS 14, *)
@MainActor final class Desktop {
    static let shared = Desktop()
    // Indices correspond to the check items in tray.rs.
    private let layouts: [(Kind, Bool)] = [
        (.power, false), (.connection, false), (.details, false),
        (.details, true), (.favorites, false), (.favorites, true)
    ]
    private let key = "DUORAYDesktopWidgets"
    private var panels = [Int: NSPanel]()
    private var state: State?
    private(set) lazy var mask = UInt32(truncatingIfNeeded: UserDefaults.standard.integer(forKey: key)) & 63
    var send: (String) -> Void = { _ in }

    func toggle(_ index: Int) {
        guard layouts.indices.contains(index) else { return }
        mask ^= 1 << index
        UserDefaults.standard.set(Int(mask), forKey: key)
        update()
    }

    func show(_ snapshot: State?) {
        state = snapshot
        update()
    }

    private func update() {
        for (index, (kind, large)) in layouts.enumerated() {
            guard let state, mask & (1 << index) != 0 else {
                panels.removeValue(forKey: index)?.close()
                continue
            }
            let card = Card(state: state, kind: kind, large: large)
            if let panel = panels[index], let host = panel.contentView as? CardView {
                host.rootView = card
                continue
            }
            let host = CardView(rootView: card)
            let panel = NSPanel(contentRect: NSRect(origin: .zero, size: host.fittingSize),
                                styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
            panel.contentView = host
            panel.isReleasedWhenClosed = false
            panel.isOpaque = false
            panel.backgroundColor = .clear
            panel.hasShadow = true
            panel.hidesOnDeactivate = false
            panel.canHide = false
            panel.isExcludedFromWindowsMenu = true
            panel.isMovableByWindowBackground = true
            panel.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopIconWindow)) + 1)
            panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle, .fullScreenNone]
            let name = key + ".\(index)"
            if !panel.setFrameUsingName(name) || !NSScreen.screens.contains(where: { $0.visibleFrame.contains(panel.frame) }) {
                place(panel)
            }
            panel.setFrameAutosaveName(name)
            panels[index] = panel
            panel.orderFrontRegardless()
        }
    }

    // Fill an empty slot from the top left, avoiding previously placed panels.
    private func place(_ panel: NSPanel) {
        guard let screen = NSScreen.main else { return }
        let area = screen.visibleFrame.insetBy(dx: 18, dy: 18)
        for x in stride(from: area.minX, through: area.maxX - panel.frame.width, by: 174) {
            for y in stride(from: area.maxY - panel.frame.height, through: area.minY, by: -174) {
                let frame = NSRect(origin: NSPoint(x: x, y: y), size: panel.frame.size)
                if !panels.values.contains(where: { $0.frame.intersects(frame) }) {
                    panel.setFrameOrigin(frame.origin)
                    return
                }
            }
        }
        panel.setFrameTopLeftPoint(NSPoint(x: area.minX, y: area.maxY))
    }
}

@_cdecl("duoray_desktop_widgets")
@MainActor public func desktopWidgets(_ index: Int32) -> UInt32 {
    guard #available(macOS 14, *) else { return 0 }
    if index >= 0 { Desktop.shared.toggle(Int(index)) }
    return Desktop.shared.mask
}
