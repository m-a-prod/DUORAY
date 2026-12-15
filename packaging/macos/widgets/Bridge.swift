// Loaded only by the macOS app, on Slint's main thread.
import AppKit
import OSLog
import WidgetKit

public typealias Receiver = @convention(c) (UnsafePointer<CChar>) -> Void

@MainActor private final class Bridge: NSObject {
    static let shared = Bridge()
    var receive: Receiver?
    var watcher: DispatchSourceFileSystemObject?

    @available(macOS 14, *)
    func start(_ callback: @escaping Receiver) {
        receive = callback
        Desktop.shared.send = { message in message.withCString { callback($0) } }
        NSAppleEventManager.shared().setEventHandler(
            self, andSelector: #selector(openURL(_:reply:)),
            forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL)
        )
        // A widget can be added after launch. Publish the initial snapshot
        // before any getCurrentConfigurations callback could report it.
        startSharing()
    }

    private func startSharing() {
        guard watcher == nil else { return }
        guard let directory = Shared.directory, let requests = Shared.requests else { return }
        do {
            for folder in [directory, requests] {
                try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true,
                                                        attributes: [.posixPermissions: 0o700])
            }
        } catch {
            Shared.log.error("Widget directory creation failed (code \((error as NSError).code))")
            return
        }
        let fd = open(requests.path, O_EVTONLY)
        guard fd >= 0 else { return }
        // Atomic renames wake us up without polling or opening a socket.
        let source = DispatchSource.makeFileSystemObjectSource(fileDescriptor: fd, eventMask: .write, queue: .main)
        source.setEventHandler { [weak self] in
            self?.consume(Shared.command)
            self?.consume(Shared.metrics)
        }
        source.setCancelHandler { close(fd) }
        watcher = source
        source.resume()
    }

    private func consume(_ file: URL?) {
        guard let file, let values = try? file.resourceValues(forKeys: [.contentModificationDateKey, .fileSizeKey]) else { return }
        defer { try? FileManager.default.removeItem(at: file) }
        guard (values.fileSize ?? 0) <= 64, let date = values.contentModificationDate,
              abs(date.timeIntervalSinceNow) < 10, let text = try? String(contentsOf: file, encoding: .utf8) else { return }
        text.withCString { receive?($0) }
    }

    @objc func openURL(_ event: NSAppleEventDescriptor, reply: NSAppleEventDescriptor) {
        guard let text = event.paramDescriptor(forKeyword: keyDirectObject)?.stringValue,
              text.utf8.count < 100, let url = URL(string: text), url.scheme == "duoray-widget" else { return }
        if url == Shared.open {
            WidgetCenter.shared.reloadAllTimelines()
            receive?("open")
        } else if url.host == "action" {
            String(url.path.dropFirst()).withCString { receive?($0) }
        }
    }

    func share(_ data: Data?, reload: Bool) {
        guard let file = Shared.state else { return }
        if let data {
            do { try data.write(to: file, options: .atomic) }
            catch {
                Shared.log.error("Widget snapshot write failed (code \((error as NSError).code))")
                // Never leave an unlocked snapshot on a failed lock update.
                try? FileManager.default.removeItem(at: file)
            }
        } else {
            watcher?.cancel()
            try? FileManager.default.removeItem(at: file)
        }
        if reload {
            WidgetCenter.shared.reloadAllTimelines()
            #if compiler(>=6.2) && !WIDGET_LINKS
            if #available(macOS 26, *) { ControlCenter.shared.reloadAllControls() }
            #endif
        }
    }
}

@_cdecl("duoray_widgets_start")
@MainActor public func startWidgets(_ receiver: @escaping Receiver) -> Bool {
    guard #available(macOS 14, *) else { return false }
    Bridge.shared.start(receiver)
    return true
}

@_cdecl("duoray_widgets_publish")
@MainActor public func publishWidgets(_ bytes: UnsafePointer<UInt8>?, _ count: Int, _ shared: Bool, _ reload: Bool) -> Bool {
    guard #available(macOS 14, *) else { return false }
    let data = bytes.map { Data(bytes: $0, count: count) }
    if let data {
        guard let state = try? JSONDecoder().decode(State.self, from: data) else { return false }
        Desktop.shared.show(state)
    } else {
        Desktop.shared.show(nil)
    }
    if shared { Bridge.shared.share(data, reload: reload) }
    return true
}
