import SwiftUI
import WidgetKit

enum Kind: String {
    case power, connection, details, favorites

    var title: LocalizedStringKey {
        switch self {
        case .power: "Power"
        case .connection: "Connection"
        case .details: "Details"
        case .favorites: "Favorites"
        }
    }

    var description: LocalizedStringKey {
        switch self {
        case .power: "Connect to the selected server or disconnect."
        case .connection: "Check the server and connection time."
        case .details: "See the latest latency and session traffic."
        case .favorites: "Switch between your favorite servers."
        }
    }

    var families: [WidgetFamily] {
        switch self {
        case .power: [.systemSmall]
        case .connection: [.systemMedium]
        case .details, .favorites: [.systemMedium, .systemLarge]
        }
    }
}

// These are the app's originals, including both connected logo variants.
// The mobile widget uses the same 36x36 Twemoji tiles, with ink at y=5...31.
enum Artwork {
    private static let cache = NSCache<NSString, NSImage>()

    static func image(_ name: String, flag: Bool = false) -> NSImage? {
        if let image = cache.object(forKey: name as NSString) { return image }
        #if WIDGET_PREVIEW
        let folder = flag ? "assets/flags" : "ui/assets"
        let url = URL(fileURLWithPath: "crates/duoray-gui/\(folder)/\(name).svg")
        #else
        #if DESKTOP
        guard let path = Bundle.main.builtInPlugInsURL?.appendingPathComponent("DUORAYWidgets.appex"),
              let bundle = Bundle(url: path) else { return nil }
        #else
        let bundle = Bundle.main
        #endif
        guard let url = bundle.url(forResource: name, withExtension: "svg",
                                   subdirectory: flag ? "Flags" : nil) else { return nil }
        #endif
        guard let image = NSImage(contentsOf: url) else { return nil }
        // Keep enough pixels for Retina even for SwiftUI's raster snapshots.
        if flag { image.size = NSSize(width: 144, height: 144) }
        cache.setObject(image, forKey: name as NSString)
        return image
    }

    @ViewBuilder
    static func original(_ image: NSImage) -> some View {
        let artwork = Image(nsImage: image).renderingMode(.original).resizable()
        if #available(macOS 15, *) {
            artwork.widgetAccentedRenderingMode(.fullColor)
        } else {
            artwork
        }
    }
}

extension Color {
    init(rgb: UInt32) {
        self.init(red: Double(rgb >> 16) / 255, green: Double(rgb >> 8 & 255) / 255, blue: Double(rgb & 255) / 255)
    }
}

@available(macOS 14, *)
struct Surface: View {
    let state: State
    @Environment(\.colorScheme) var scheme
    var body: some View {
        let theme = state.theme(light: scheme == .light)
        Color(rgb: theme.bg).overlay {
            if let outline = theme.outline {
                ContainerRelativeShape().strokeBorder(Color(rgb: outline), lineWidth: 1)
            }
        }
    }
}

@available(macOS 14, *)
struct WidgetContent: View {
    let state: State
    let kind: Kind
    @Environment(\.widgetFamily) private var family
    @Environment(\.widgetContentMargins) private var margins
    @Environment(\.widgetRenderingMode) private var mode
    @Environment(\.showsWidgetContainerBackground) private var showsBackground

    var body: some View {
        Face(state: state, kind: kind, large: family == .systemLarge)
            .padding(margins)
            .background {
                // Tahoe shades the widget container. Keep the OLED fill in the
                // content layer, including the margins, only in full color.
                if #available(macOS 26, *), mode == .fullColor, showsBackground,
                   state.palette?.bg == 0 {
                    Surface(state: state).allowsHitTesting(false)
                }
            }
    }
}

@available(macOS 14, *)
struct Face: View {
    let state: State
    let kind: Kind
    let large: Bool
    @Environment(\.widgetRenderingMode) private var mode
    @Environment(\.colorScheme) private var scheme

    private var palette: Palette { state.theme(light: scheme == .light) }
    private var fullColor: Bool { mode == .fullColor }
    private var ink: Color { fullColor ? Color(rgb: palette.fg) : .primary }
    private var muted: Color { ink.opacity(0.62) }

    var body: some View {
        Group {
            switch kind {
            case .power: small
            case .connection, .details: connection
            case .favorites: favorites
            }
        }
        .font(.system(size: 13))
        .foregroundStyle(ink)
        .lineLimit(1)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder
    private func action<Content: View>(_ message: String?, label: String, @ViewBuilder content: () -> Content) -> some View {
        #if WIDGET_PREVIEW
        content()
        #elseif DESKTOP
        Button { Desktop.shared.send(message ?? "open") } label: { content() }
            .buttonStyle(PanelButtonStyle()).accessibilityLabel(label)
        #elseif WIDGET_LINKS
        if kind == .power { content().accessibilityLabel(label) }
        else { Link(destination: Shared.url(message), label: content).buttonStyle(.plain).accessibilityLabel(label) }
        #else
        if let message {
            Button(intent: WidgetAction(message), label: content)
                .buttonStyle(.plain).accessibilityLabel(label).invalidatableContent()
        } else {
            Link(destination: Shared.open, label: content).buttonStyle(.plain).accessibilityLabel(label)
        }
        #endif
    }

    private var logo: some View {
        let name = state.connected ? (palette.light ? "logo-on-light" : "logo-on") : "logo-off"
        return Group {
            if let image = Artwork.image(name) {
                Artwork.original(image)
                    .aspectRatio(206.0 / 169, contentMode: .fit)
                    .transition(.opacity)
                    .id(name)
            }
        }
        .accessibilityHidden(true)
    }

    private var brand: some View {
        HStack(spacing: 7) {
            logo.frame(width: 21, height: 17)
            Text("DUORAY").font(.system(size: 12, weight: .bold)).tracking(0.6)
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("DUORAY, \(state.status)")
        #if DESKTOP
        .onTapGesture { Desktop.shared.send("open") }
        #endif
    }

    private var duration: some View {
        Group {
            if state.connected, let started = state.started {
                Text(Date(timeIntervalSince1970: started), style: .timer)
                    .monospacedDigit().contentTransition(.numericText())
            } else {
                Text(state.status)
            }
        }
        .font(.subheadline.weight(.medium))
        .foregroundStyle(.secondary)
    }

    @ViewBuilder
    private func flag(_ code: String?, size: CGFloat) -> some View {
        Group {
            if let code, code.utf8.count == 2, code.utf8.allSatisfy({ (65...90).contains($0) }),
               let image = Artwork.image(code.lowercased(), flag: true) {
                Artwork.original(image)
                    .frame(width: size, height: size)
                    .frame(height: size * 26 / 36)
            } else {
                logo.frame(width: size * 0.88)
            }
        }
        .frame(width: size, height: size * 26 / 36)
        .privacySensitive()
        .accessibilityHidden(true)
    }

    // The same 22pt badge, tone thresholds and 14% fill as Slint's PingChip.
    private func ping(_ value: Ping) -> some View {
        let tone: Color = switch value.level {
        case 1: Color(rgb: palette.light ? 0x218358 : 0x30A46C)
        case 2: Color(rgb: palette.light ? 0xAB6400 : 0xF5A524)
        case 3, 4: Color(rgb: palette.light ? 0xCE2C31 : 0xE5484D)
        default: muted
        }
        return Text(value.text)
            .font(.system(size: 11, weight: .bold))
            .foregroundStyle(fullColor ? tone : ink)
            .padding(.horizontal, 8)
            .frame(minWidth: 54, minHeight: 22)
            .background((fullColor ? tone : ink).opacity(0.14), in: RoundedRectangle(cornerRadius: 6))
            .fixedSize()
    }

    private var power: some View {
        let primary = !state.connected && state.canSelect
        let fill = Color(rgb: primary ? palette.accent : palette.tonal)
        let text = Color(rgb: primary ? palette.on_accent : palette.on_tonal)
        return action(state.power, label: state.powerLabel) {
            Text(state.powerLabel)
                .font(.system(size: 13, weight: .semibold)).minimumScaleFactor(0.82)
                .foregroundStyle(fullColor ? text : ink)
                .frame(maxWidth: .infinity, minHeight: kind == .power ? 33 : 38)
                .background(fullColor ? fill : ink.opacity(0.16), in: Capsule())
                .widgetAccentable(primary)
                .contentShape(Capsule())
        }
    }

    private var small: some View {
        VStack(alignment: .leading, spacing: 4) {
            brand
            Spacer(minLength: 0)
            HStack(spacing: 7) {
                if state.server != nil { flag(state.exit ?? state.server?.flag, size: 28) }
                VStack(alignment: .leading, spacing: 1) {
                    Text(state.location).font(.system(size: 13, weight: .bold)).privacySensitive()
                    if state.server != nil { duration.font(.caption) }
                }
            }
            Spacer(minLength: 0)
            power
        }
    }

    private var connection: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                brand
                Spacer(minLength: 2)
                if kind == .details && !large && state.connected {
                    duration.multilineTextAlignment(.trailing).padding(.trailing, 4)
                }
                if let value = state.ping {
                    ping(value)
                } else if state.server != nil && !state.connected {
                    Text(state.status).foregroundStyle(muted).font(.system(size: 11, weight: .medium))
                }
            }
            .frame(height: 22)
            Spacer(minLength: 0)
            HStack(spacing: 12) {
                if state.server != nil { flag(state.exit ?? state.server?.flag, size: 42) }
                VStack(alignment: .leading, spacing: 1) {
                    Text(state.location).font(.system(size: 14, weight: .bold))
                    if !state.subtitle.isEmpty { Text(state.subtitle).foregroundStyle(muted) }
                    if let traffic = state.traffic {
                        Text(traffic.summary).foregroundStyle(muted).minimumScaleFactor(0.81)
                    }
                }
                .font(.system(size: 11))
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .privacySensitive()
            Spacer(minLength: 0)
            if large && state.connected {
                session
                Spacer(minLength: 0)
            }
            power
        }
    }

    private var session: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(state.text("ЗА СЕАНС", "SESSION")).tracking(0.6)
                .font(.system(size: 11, weight: .bold)).foregroundStyle(muted)
            HStack {
                Text(state.text("Длительность", "Duration"))
                Spacer()
                duration.multilineTextAlignment(.trailing)
            }
            if let traffic = state.traffic {
                HStack {
                    Text(state.text("Скачано", "Downloaded"))
                    Spacer()
                    Text(traffic.downloaded).monospacedDigit()
                }
                HStack {
                    Text(state.text("Отправлено", "Uploaded"))
                    Spacer()
                    Text(traffic.uploaded).monospacedDigit()
                }
                HStack(spacing: 4) {
                    Text(state.text("Трафик на", "Traffic as of"))
                    Text(Date(timeIntervalSince1970: traffic.at), style: .time)
                }
                .font(.system(size: 11)).foregroundStyle(muted)
            }
        }
    }

    private var favorites: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(state.text("Избранное", "Favorites")).font(.system(size: 14, weight: .bold))
                Spacer()
                brand
            }
            .padding(.bottom, large ? 9 : 4)
            if state.favorites.isEmpty {
                Spacer(minLength: 2)
                Text(state.canSelect ? state.text("Отметьте серверы звёздочкой в DUORAY", "Star servers in DUORAY") : state.status)
                    .multilineTextAlignment(.center).lineLimit(2)
                    .foregroundStyle(muted).frame(maxWidth: .infinity)
                Spacer(minLength: 2)
            } else {
                let rows = Array(state.favorites.prefix(large ? 6 : 3))
                ForEach(rows.indices, id: \.self) { i in
                    let row = rows[i]
                    let name = row.name.isEmpty ? state.country(row.flag) ?? "DUORAY" : row.name
                    let message = state.canSelect && !row.active ? state.revision + "/\(i)" : nil
                    action(message, label: name + (row.active ? ", " + state.status : "")) {
                        HStack(spacing: 10) {
                            flag(row.flag, size: large ? 34 : 26)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(name).font(.system(size: 13, weight: .semibold))
                                if large, let detail = row.description {
                                    Text(detail).font(.system(size: 11)).foregroundStyle(muted)
                                }
                            }
                            .privacySensitive()
                            Spacer(minLength: 0)
                            if let value = row.active ? state.ping : (state.pings.indices.contains(i) ? state.pings[i] : nil) {
                                ping(value)
                            }
                        }
                        .padding(.horizontal, 8)
                        .frame(maxWidth: .infinity, maxHeight: large ? 45 : 34)
                        .background(row.active ? (fullColor ? Color(rgb: palette.accent) : ink).opacity(0.23) : .clear,
                                    in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                        .contentShape(Rectangle())
                    }
                }
                Spacer(minLength: 0)
            }
        }
    }
}
