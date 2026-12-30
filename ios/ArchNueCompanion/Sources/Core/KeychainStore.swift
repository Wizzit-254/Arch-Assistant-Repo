import Foundation
import Security
import os

public enum KeychainError: Error, LocalizedError, Equatable, Sendable {
    case encodingFailed
    case unexpectedData
    case osStatus(Int32)

    public var errorDescription: String? {
        switch self {
        case .encodingFailed:
            return "Could not encode credential as UTF-8."
        case .unexpectedData:
            return "Stored credential data could not be decoded."
        case .osStatus(let code):
            return "Keychain operation failed (status \(code))."
        }
    }
}

public protocol SecretStoring: Sendable {
    func save(account: String, value: String) throws
    func read(account: String) -> String?
    func delete(account: String) throws
    func exists(account: String) -> Bool
}

public extension SecretStoring {
    func exists(account: String) -> Bool {
        read(account: account) != nil
    }
}

/// Hardware-backed iOS Keychain credential store.
/// Updates credentials in place (`SecItemUpdate` -> `SecItemAdd`) so a failed write
/// never deletes a previously stored key, and binds entries to `WhenUnlockedThisDeviceOnly`.
public struct KeychainStore: SecretStoring, Sendable {
    public static let defaultService = "ke.co.archai.companion"
    public static let kiloAPIKeyAccount = "kilo_gateway_api_key"
    public static let localDesktopTokenAccount = "local_desktop_api_token"
    /// Legacy account migrated transparently from earlier v3.1.0 builds.
    public static let legacyProviderAPIKeyAccount = "provider_api_key"

    private let service: String
    private static let logger = Logger(subsystem: "ke.co.archai.companion", category: "Keychain")

    public init(service: String = KeychainStore.defaultService) {
        self.service = service
    }

    public func save(account: String, value: String) throws {
        guard let data = value.data(using: .utf8) else {
            throw KeychainError.encodingFailed
        }

        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account
        ]
        let update: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        ]

        var status = SecItemUpdate(query as CFDictionary, update as CFDictionary)
        if status == errSecItemNotFound {
            let attributes = query.merging(update) { _, new in new }
            status = SecItemAdd(attributes as CFDictionary, nil)
        }

        guard status == errSecSuccess else {
            Self.logger.error("Keychain save failed for account \(account, privacy: .private) status=\(status)")
            throw KeychainError.osStatus(status)
        }
    }

    public func read(account: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]
        var result: AnyObject?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        guard status == errSecSuccess,
              let data = result as? Data,
              let string = String(data: data, encoding: .utf8),
              !string.isEmpty else {
            return nil
        }
        return string
    }

    public func delete(account: String) throws {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account
        ]
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            Self.logger.error("Keychain delete failed for account \(account, privacy: .private) status=\(status)")
            throw KeychainError.osStatus(status)
        }
    }

    /// Reads the Kilo Gateway API key, transparently migrating any legacy v3.1.0 Keychain slot.
    public func readKiloAPIKey() -> String? {
        if let current = read(account: Self.kiloAPIKeyAccount) {
            return current
        }
        if let legacy = read(account: Self.legacyProviderAPIKeyAccount) {
            try? save(account: Self.kiloAPIKeyAccount, value: legacy)
            try? delete(account: Self.legacyProviderAPIKeyAccount)
            return legacy
        }
        return nil
    }
}
