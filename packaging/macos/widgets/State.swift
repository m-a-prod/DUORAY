import AppKit
import OSLog
import WidgetKit

struct Server: Decodable {
    let name: String
    let flag: String?
    var active = false
    var description: String?
}

struct Ping: Decodable {
    let text: String
    let level: Int
}

struct Traffic: Decodable {
    let at: TimeInterval
    let summary: String
    let uploaded: String
    let downloaded: String
}

// The custom palettes (including OLED) come directly from the desktop app.
// Default colors match Theme in app.slint when following system appearance.
struct Palette: Decodable {
    let light: Bool
    let bg, fg, accent, on_accent, tonal, on_tonal: UInt32
    var outline: UInt32?

    static let oled = Self(light: false, bg: 0x000000, fg: 0xE6E6E6, accent: 0xD0BCFF, on_accent: 0x381E72,
                           tonal: 0x2A2A2E, on_tonal: 0xE6E6E6, outline: 0x2C2C30)
    static let dark = Self(light: false, bg: 0x2A282D, fg: 0xE6E1E5, accent: 0xD0BCFF, on_accent: 0x381E72,
                           tonal: 0x4A4458, on_tonal: 0xE8DEF8)
    static let day = Self(light: true, bg: 0xF8F3F9, fg: 0x1D1B20, accent: 0x6750A4, on_accent: 0xFFFFFF,
                          tonal: 0xE8DEF8, on_tonal: 0x1E192B)
}

enum Phase: String, Decodable {
    case idle, connecting, switching, connected, disconnecting, failed, blocked, locked, closed, unavailable
}

struct State: Decodable {
    var phase: Phase
    var english: Bool
    var pid: Int32
    var revision: String
    var favorites: [Server]
    var appearance: Int
    var palette: Palette?
    var server: Server?
    var exit: String?
    var node: String?
    var started: TimeInterval?
    var ping: Ping?
    var pings: [Ping?]
    var traffic: Traffic?

    var connected: Bool { phase == .connected }
    var canSelect: Bool { connected || phase == .idle || phase == .failed }
    var power: String? {
        if connected { return revision + "/disconnect" }
        if canSelect && server != nil { return revision + "/connect" }
        return nil
    }

    func theme(light: Bool) -> Palette {
        palette ?? ((appearance == 2 || (appearance == 0 && light)) ? .day : .dark)
    }

    func text(_ russian: String, _ translation: String) -> String {
        english ? translation : russian
    }

    var status: String {
        switch phase {
        case .connected: return text("Подключено", "Connected")
        case .connecting: return text("Подключение…", "Connecting…")
        case .switching: return text("Смена сервера…", "Switching…")
        case .disconnecting: return text("Отключение…", "Disconnecting…")
        case .idle: return text("Не подключено", "Disconnected")
        case .failed: return text("Ошибка подключения", "Connection failed")
        case .blocked: return text("Трафик заблокирован", "Traffic blocked")
        case .locked: return text("Нужен PIN", "PIN required")
        case .closed: return text("Приложение закрыто", "App closed")
        case .unavailable: return text("Нет данных от DUORAY", "Waiting for DUORAY")
        }
    }

    var powerLabel: String {
        if phase == .idle && server == nil { return text("Выбрать сервер", "Choose server") }
        if power == nil { return text("Открыть DUORAY", "Open DUORAY") }
        return connected ? text("Отключиться", "Disconnect") : text("Подключиться", "Connect")
    }

    func country(_ code: String?) -> String? {
        guard let code, code.count == 2 else { return nil }
        return Locale(identifier: english ? "en" : "ru").localizedString(forRegionCode: code)
    }

    var location: String {
        guard let server else { return status }
        return country(exit ?? server.flag) ?? (server.name.isEmpty ? status : server.name)
    }

    var subtitle: String {
        guard let server else { return "" }
        if let node, !node.isEmpty { return server.name + " → " + node }
        return server.name == location ? "" : server.name
    }

    static var systemEnglish: Bool { Locale.preferredLanguages.first?.hasPrefix("ru") != true }
    private static func empty(_ phase: Phase) -> Self {
        .init(phase: phase, english: systemEnglish, pid: 0, revision: "", favorites: [], appearance: 0, pings: [])
    }

    static func read() -> Self {
        let host = "space.dualizm.duoray"
        let running = NSRunningApplication.runningApplications(withBundleIdentifier: host).filter { !$0.isTerminated }
        guard let url = Shared.state else { return .empty(.unavailable) }
        do {
            let state = try JSONDecoder().decode(Self.self, from: Data(contentsOf: url))
            guard running.contains(where: { $0.processIdentifier == state.pid }) else {
                Shared.log.debug("Widget snapshot has no matching host")
                return .empty(running.isEmpty ? .closed : .unavailable)
            }
            Shared.log.debug("Widget decoded a current host snapshot")
            return state
        } catch {
            let error = error as NSError
            if running.isEmpty && error.domain == NSCocoaErrorDomain && error.code == NSFileReadNoSuchFileError {
                return .empty(.closed)
            }
            Shared.log.error("Widget snapshot unavailable (code \(error.code))")
            return .empty(.unavailable)
        }
    }

    // Only the system gallery and offline SwiftUI renderer use sample data.
    static func example(english: Bool = systemEnglish) -> Self {
        let favorites = [
            Server(name: english ? "Estonia · Tallinn №1" : "Эстония · Таллин №1", flag: "EE", active: true),
            Server(name: "LTE 3 · 1×", flag: "NL", description: english ? "Except MegaFon and MTS" : "Кроме Мегафона и МТС"),
            Server(name: "LTE 3 · 1×", flag: "SE", description: english ? "Except MegaFon and MTS" : "Кроме Мегафона и МТС"),
            Server(name: "LTE 4 · 1×", flag: "FI", description: english ? "All carriers" : "Все операторы"),
            Server(name: english ? "Germany · Frankfurt" : "Германия · Франкфурт", flag: "DE"),
            Server(name: english ? "Switzerland · Zurich" : "Швейцария · Цюрих", flag: "CH"),
        ]
        let pings = [193, 131, 151, 84, 125, 257].map { Ping(text: "\($0) " + (english ? "ms" : "мс"), level: $0 < 150 ? 1 : 2) }
        let now = Date().timeIntervalSince1970
        return .init(phase: .connected, english: english, pid: 0, revision: "sample", favorites: favorites,
                     appearance: 0, server: favorites.first, exit: "EE", started: now - 5025, ping: pings.first,
                     pings: pings, traffic: .init(at: now,
                         summary: english ? "↓ 5.9 KB/s · ↑ 2.3 KB/s · 201.2 MB" : "↓ 5.9 КБ/с · ↑ 2.3 КБ/с · 201.2 МБ",
                         uploaded: english ? "24.6 MB" : "24.6 МБ", downloaded: english ? "176.6 MB" : "176.6 МБ"))
    }
}
