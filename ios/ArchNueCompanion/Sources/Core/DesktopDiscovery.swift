import Foundation
import Network
import Observation
import os

public struct DiscoveredDesktopHost: Identifiable, Equatable, Hashable, Sendable {
    public let id: String
    public let displayName: String
    public let suggestedURL: String

    public init(id: String, displayName: String, suggestedURL: String) {
        self.id = id
        self.displayName = displayName
        self.suggestedURL = suggestedURL
    }
}

/// Optional user-initiated Bonjour LAN discovery (`_arch-assistant._tcp`) for pairing
/// iOS Arch & Nue with a Windows or macOS Arch backend on the same Wi-Fi network.
/// Strictly disabled in Offline-Only mode.
@MainActor
@Observable
public final class DesktopDiscoveryService {
    public private(set) var isScanning: Bool = false
    public private(set) var hosts: [DiscoveredDesktopHost] = []

    @ObservationIgnored private var browser: NWBrowser?
    @ObservationIgnored private let logger = Logger(subsystem: "ke.co.archai.companion", category: "Discovery")

    public init() {}

    public func startScanning(offlineOnly: Bool) {
        guard !offlineOnly else {
            stopScanning()
            return
        }
        stopScanning()

        let params = NWParameters()
        params.includePeerToPeer = false
        let descriptor = NWBrowser.Descriptor.bonjour(type: "_arch-assistant._tcp", domain: "local.")
        let nwBrowser = NWBrowser(for: descriptor, using: params)

        nwBrowser.browseResultsChangedHandler = { [weak self] results, _ in
            let parsed: [DiscoveredDesktopHost] = results.compactMap { result in
                guard case let .service(name, _, domain, _) = result.endpoint else {
                    return nil
                }
                let cleanDomain = domain.hasSuffix(".") ? String(domain.dropLast()) : domain
                let hostLabel = name
                    .lowercased()
                    .replacingOccurrences(of: " ", with: "-")
                let url = "http://\(hostLabel).\(cleanDomain):\(GatewayConfig.defaultLocalDesktopPort)"
                return DiscoveredDesktopHost(id: "\(name).\(domain)", displayName: name, suggestedURL: url)
            }
            Task { @MainActor [weak self] in
                self?.hosts = parsed
            }
        }

        nwBrowser.stateUpdateHandler = { [weak self] state in
            Task { @MainActor [weak self] in
                guard let self else { return }
                switch state {
                case .ready:
                    self.isScanning = true
                case .failed(let error):
                    self.logger.error("Bonjour scan failed: \(error.localizedDescription, privacy: .private)")
                    self.isScanning = false
                case .cancelled:
                    self.isScanning = false
                default:
                    break
                }
            }
        }

        self.browser = nwBrowser
        // Network.framework requires a DispatchQueue parameter to start NWBrowser.
        nwBrowser.start(queue: DispatchQueue(label: "ke.co.archai.companion.bonjour", qos: .utility))
        isScanning = true
    }

    public func stopScanning() {
        browser?.cancel()
        browser = nil
        isScanning = false
    }
}
