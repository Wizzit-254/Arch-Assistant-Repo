import Foundation

public enum GatewayValidationError: Error, LocalizedError, Equatable, Sendable {
    case offlineModeActive
    case missingAPIKey
    case invalidURL
    case insecureRemoteScheme
    case nonLocalHostForLANMode

    public var errorDescription: String? {
        switch self {
        case .offlineModeActive:
            return "Offline-Only mode is active. Switch to Online Gateway or Local Arch Desktop in Settings to send network requests."
        case .missingAPIKey:
            return "Add your Kilo Gateway API key in Settings (stored securely in iOS Keychain)."
        case .invalidURL:
            return "Enter a valid server address (for example http://192.168.1.20:9332)."
        case .insecureRemoteScheme:
            return "Remote AI endpoints must use HTTPS (TLS). Plain HTTP is blocked."
        case .nonLocalHostForLANMode:
            return "Local Desktop LAN mode only permits private Wi-Fi IP addresses, .local Bonjour hosts, or loopback."
        }
    }
}

/// Central network configuration matching desktop Arch & Nue (`src/nue_engine/src/main.rs`).
/// Strictly enforces HTTPS for remote endpoints and RFC-1918 / `.local` / loopback for LAN pairing.
public enum GatewayConfig {
    public static let kiloChatCompletionsURLString = "https://ai-gateway.kilo.ai/api/v1/chat/completions"
    public static let defaultLocalDesktopPort = 9332

    /// Ordered $0.00 zero-credit Kilo Gateway models per Arch tier (matches `nue_engine`).
    public static func kiloModels(for tier: ModelTier, isNue: Bool = false) -> [String] {
        if isNue {
            return [
                "upstage/solar-mini-4-5-free",
                "reflection/beam-contributor",
                "nvidia/nemotron-3.5-super-vl:free",
                "kilo-auto/free"
            ]
        }
        switch tier {
        case .canto:
            return [
                "reflection/beam-contributor",
                "nvidia/nemotron-3.5-lightning:free",
                "kilo-auto/free",
                "nvidia/nemotron-3.5-super-vl:free"
            ]
        case .fennec:
            return [
                "reflection/beam-contributor",
                "nvidia/nemotron-3.5-super-vl:free",
                "nvidia/nemotron-3.5-lightning:free",
                "kilo-auto/free"
            ]
        case .lithos:
            return [
                "prime-intellect/intellect-4:free",
                "reflection/beam-contributor",
                "nvidia/nemotron-3-ultra-550b-a55b:free",
                "nvidia/nemotron-3.5-super-vl:free",
                "kilo-auto/free"
            ]
        }
    }

    public static func validatedKiloEndpointURL() throws -> URL {
        guard let url = URL(string: kiloChatCompletionsURLString),
              url.scheme?.lowercased() == "https",
              let host = url.host,
              !host.isEmpty else {
            throw GatewayValidationError.insecureRemoteScheme
        }
        return url
    }

    /// Validates a user-entered Local Arch Desktop LAN base URL (e.g. `http://192.168.1.42:9332`).
    /// Blocks SSRF to public internet hosts over cleartext HTTP and blocks metadata IP ranges (`169.254.x.x`).
    public static func validatedLocalDesktopBaseURL(from rawInput: String) throws -> URL {
        let trimmed = rawInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw GatewayValidationError.invalidURL
        }

        let normalized: String
        if trimmed.contains("://") {
            normalized = trimmed
        } else {
            normalized = "http://\(trimmed)"
        }

        guard var components = URLComponents(string: normalized),
              let scheme = components.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = components.host?.lowercased(),
              !host.isEmpty else {
            throw GatewayValidationError.invalidURL
        }

        guard isPrivateOrLocalHost(host) else {
            throw GatewayValidationError.nonLocalHostForLANMode
        }

        if components.port == nil && scheme == "http" {
            components.port = defaultLocalDesktopPort
        }
        // Strip path/query/fragment so endpoint paths are always constructed cleanly via appending(path:)
        components.path = ""
        components.query = nil
        components.fragment = nil

        guard let url = components.url else {
            throw GatewayValidationError.invalidURL
        }
        return url
    }

    /// Returns true strictly for loopback, `.local` Bonjour names, or RFC-1918 private IPv4 ranges.
    /// Explicitly rejects cloud metadata link-local addresses (`169.254.0.0/16`) and public IPs.
    public static func isPrivateOrLocalHost(_ host: String) -> Bool {
        let lower = host.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        if lower == "localhost" || lower == "127.0.0.1" || lower == "::1" {
            return true
        }
        if lower.hasSuffix(".local"), lower.count > 6, !lower.contains("..") {
            let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-."))
            return lower.unicodeScalars.allSatisfy { allowed.contains($0) }
        }
        let octets = lower.split(separator: ".").compactMap { UInt8($0) }
        guard octets.count == 4, lower.split(separator: ".").count == 4 else {
            return false
        }
        // 10.0.0.0/8
        if octets[0] == 10 { return true }
        // 172.16.0.0/12
        if octets[0] == 172 && (16...31).contains(octets[1]) { return true }
        // 192.168.0.0/16
        if octets[0] == 192 && octets[1] == 168 { return true }
        return false
    }
}
