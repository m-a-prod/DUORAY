import Foundation
import OSLog

// No access to DUORAY's settings, logs, helpers or VPN credentials.
enum Shared {
    static let log = Logger(subsystem: "space.dualizm.duoray.widgets", category: "state")
    #if LOCAL_SIGNING
    // macOS can return a group container URL to an ad-hoc app and still
    // deny the extension access. Use the same dedicated directory in both
    // processes. The extension's own home is its sandbox, not the user's.
    static let directory: URL? = {
        var entry = passwd()
        var result: UnsafeMutablePointer<passwd>?
        var buffer = [CChar](repeating: 0, count: 16_384)
        return buffer.withUnsafeMutableBufferPointer { bytes in
            guard getpwuid_r(getuid(), &entry, bytes.baseAddress!, bytes.count, &result) == 0,
                  result != nil, let home = entry.pw_dir else { return nil }
            return URL(fileURLWithPath: String(cString: home), isDirectory: true)
                .appendingPathComponent("Library/Application Support/DUORAY Widgets", isDirectory: true)
        }
    }()
    #else
    static let directory = FileManager.default.containerURL(
        forSecurityApplicationGroupIdentifier: "group.space.dualizm.duoray"
    )?.appendingPathComponent("WidgetKit-v1", isDirectory: true)
    #endif
    static let state = directory?.appendingPathComponent("state.json")
    static let requests = directory?.appendingPathComponent("Requests", isDirectory: true)
    static let command = requests?.appendingPathComponent("command")
    static let metrics = requests?.appendingPathComponent("metrics")
    static let open = URL(string: "duoray-widget://open")!

    static func url(_ message: String?) -> URL {
        guard let message else { return open }
        return URL(string: "duoray-widget://action/" + message) ?? open
    }

    static func send(_ message: String, to file: URL?) throws {
        guard let file else { throw CocoaError(.fileNoSuchFile) }
        try Data(message.utf8).write(to: file, options: .atomic)
    }
}
