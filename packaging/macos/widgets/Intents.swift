#if !WIDGET_LINKS
import AppIntents
import SwiftUI
import WidgetKit

// The containing app is the only owner of the tunnel. Wait briefly for its
// acknowledgement so WidgetKit reads the new state when perform() returns.
private func send(_ message: String?) async throws {
    let current = State.read()
    guard let message, current.canSelect else {
        _ = NSWorkspace.shared.open(Shared.open)
        return
    }
    guard message.hasPrefix(current.revision + "/") else { return }
    try Shared.send(message, to: Shared.command)
    for _ in 0..<12 {
        try await Task.sleep(nanoseconds: 80_000_000)
        if State.read().revision != current.revision { break }
    }
}

struct WidgetAction: AppIntent {
    static var title: LocalizedStringResource = "Manage connection"
    static var isDiscoverable: Bool { false }
    @Parameter(title: "Action") var message: String

    init() {}
    init(_ message: String) { self.message = message }

    func perform() async throws -> some IntentResult {
        try await send(message)
        return .result()
    }
}

#if compiler(>=6.2)
@available(macOS 26, *)
struct SetConnection: SetValueIntent {
    static var title: LocalizedStringResource = "Manage connection"
    static var isDiscoverable: Bool { false }
    @Parameter(title: "Connected") var value: Bool

    func perform() async throws -> some IntentResult {
        let state = State.read()
        if value != state.connected { try await send(state.power) }
        return .result()
    }
}

@available(macOS 26, *)
struct ConnectionProvider: ControlValueProvider {
    var previewValue: State { .example() }
    func currentValue() async throws -> State { .read() }
}

@available(macOS 26, *)
struct VPNControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "space.dualizm.duoray.control", provider: ConnectionProvider()) { state in
            ControlWidgetToggle("DUORAY", isOn: state.connected, action: SetConnection()) { _ in
                Label(state.status, systemImage: state.connected ? "checkmark.shield.fill" : "shield")
            }
        }
        .displayName("DUORAY")
        .description("Connect to the selected server or disconnect.")
    }
}
#endif
#endif
