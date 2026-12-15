import SwiftUI
import WidgetKit

struct Entry: TimelineEntry {
    let date = Date()
    let state: State
}

struct Provider: TimelineProvider {
    let kind: Kind

    func placeholder(in context: Context) -> Entry { Entry(state: .example()) }

    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        completion(Entry(state: context.isPreview ? .example() : .read()))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        Task {
            var state = State.read()
            if (kind == .details || kind == .connection) && state.connected {
                let last = state.traffic?.at ?? 0
                if Date().timeIntervalSince1970 - last >= 30 {
                    try? Shared.send(state.revision + "/metrics", to: Shared.metrics)
                    for _ in 0..<8 {
                        try? await Task.sleep(nanoseconds: 100_000_000)
                        state = .read()
                        if !state.connected || (state.traffic?.at ?? 0) > last { break }
                    }
                }
            }
            // Connection events explicitly reload widgets. Only SwiftUI's
            // timer advances every second. WidgetKit schedules the readings.
            let delay: TimeInterval = state.phase == .unavailable ? 60 : (state.connected ? 900 : 3600)
            completion(Timeline(entries: [Entry(state: state)], policy: .after(Date().addingTimeInterval(delay))))
        }
    }
}

private protocol DuoWidget: Widget {
    var kind: Kind { get }
}

private struct PowerWidget: DuoWidget { let kind = Kind.power }
private struct ConnectionWidget: DuoWidget { let kind = Kind.connection }
private struct DetailsWidget: DuoWidget { let kind = Kind.details }
private struct FavoritesWidget: DuoWidget { let kind = Kind.favorites }

extension DuoWidget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "space.dualizm.duoray." + kind.rawValue, provider: Provider(kind: kind)) { entry in
            WidgetContent(state: entry.state, kind: kind)
                .containerBackground(for: .widget) { Surface(state: entry.state) }
                .widgetURL(destination(entry.state))
        }
        .configurationDisplayName(kind.title)
        .description(kind.description)
        .supportedFamilies(kind.families)
        .contentMarginsDisabled()
    }

    private func destination(_ state: State) -> URL {
        #if WIDGET_LINKS
        if kind == .power { return Shared.url(state.power) }
        #endif
        return Shared.open
    }
}

@main
struct DuoWidgets: WidgetBundle {
    var body: some Widget {
        PowerWidget()
        ConnectionWidget()
        DetailsWidget()
        FavoritesWidget()
        #if compiler(>=6.2) && !WIDGET_LINKS
        if #available(macOS 26, *) { VPNControl() }
        #endif
    }
}
