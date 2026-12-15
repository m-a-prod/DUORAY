// Offline contact sheet. No app, tunnel or real profile data is used.
import SwiftUI

struct Gallery: View {
    let example: State
    let idle: State
    @Environment(\.colorScheme) var scheme

    private func tile(_ kind: Kind, _ state: State, large: Bool = false) -> some View {
        Face(state: state, kind: kind, large: large)
            .padding(16)
            .frame(width: kind == .power ? 155 : 329, height: large ? 329 : 155)
            .background { Surface(state: state) }
            .containerShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
            .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
            .compositingGroup()
            .shadow(color: .black.opacity(0.13), radius: 5, y: 3)
    }

    var body: some View {
        VStack(spacing: 19) {
            HStack(spacing: 19) {
                tile(.power, example)
                tile(.connection, example)
                tile(.power, idle)
            }
            HStack(spacing: 19) {
                tile(.details, example, large: true)
                tile(.favorites, example, large: true)
            }
            HStack(spacing: 19) {
                tile(.details, example)
                tile(.favorites, example)
            }
        }
        .padding(28)
        .background(Color(rgb: scheme == .light ? 0xE2DFE6 : 0x141416))
    }
}

@main
enum Preview {
    @MainActor static func main() throws {
        _ = NSApplication.shared
        let folder = URL(fileURLWithPath: CommandLine.arguments[1])
        for scheme in [ColorScheme.dark, .light] {
            NSApp.appearance = NSAppearance(named: scheme == .light ? .aqua : .darkAqua)
            var sample = State.example(english: CommandLine.arguments.contains("--english"))
            if scheme == .dark { sample.palette = .oled }
            var idle = sample
            idle.phase = .idle
            idle.started = nil
            idle.exit = nil
            idle.ping = nil
            idle.traffic = nil
            idle.favorites[0].active = false
            let sheet = Gallery(example: sample, idle: idle).environment(\.colorScheme, scheme)
            let renderer = ImageRenderer(content: sheet)
            renderer.scale = 2
            let image = NSBitmapImageRep(cgImage: renderer.cgImage!)
            let data = image.representation(using: .png, properties: [:])!
            try data.write(to: folder.appendingPathComponent("DUORAY-widgets-\(scheme == .light ? "light" : "dark").png"))
        }
    }
}
