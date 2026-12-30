import Foundation

// MARK: - Arch Model Tiers (Faithful to Desktop Arch: Canto, Fennec, Lithos)

public enum ModelTier: String, CaseIterable, Codable, Identifiable, Equatable, Sendable {
    case canto
    case fennec
    case lithos

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .canto: return "Canto"
        case .fennec: return "Fennec"
        case .lithos: return "Lithos"
        }
    }

    public var badgeText: String {
        switch self {
        case .canto: return "FAST"
        case .fennec: return "RELIABLE"
        case .lithos: return "HIGH THINKING"
        }
    }

    public var subtitle: String {
        switch self {
        case .canto:
            return "Quick explanations, concept checks, summaries, and everyday study"
        case .fennec:
            return "Balanced multi-step reasoning, science, writing, and coursework"
        case .lithos:
            return "Deep, deliberate reasoning for difficult math, proofs, and complex questions"
        }
    }

    /// Identifier forwarded when paired with a local Arch Desktop backend (`:9332`).
    public var desktopModelIdentifier: String {
        switch self {
        case .canto: return "canto"
        case .fennec: return "fennec"
        case .lithos: return "lithos"
        }
    }
}

// MARK: - Connection Mode

public enum ConnectionMode: String, CaseIterable, Codable, Identifiable, Equatable, Sendable {
    case offlineOnly
    case kiloOnline
    case localDesktopLAN

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .offlineOnly: return "Offline-Only (Zero Egress)"
        case .kiloOnline: return "Online Gateway (BYOK Keychain)"
        case .localDesktopLAN: return "Local Arch Desktop (Wi-Fi LAN)"
        }
    }

    public var shortLabel: String {
        switch self {
        case .offlineOnly: return "Offline"
        case .kiloOnline: return "Online"
        case .localDesktopLAN: return "Desktop LAN"
        }
    }

    public var summary: String {
        switch self {
        case .offlineOnly:
            return "Zero network egress. On-device Vision OCR, speech dictation, and offline study tools only."
        case .kiloOnline:
            return "Streams over TLS HTTPS using your Keychain-stored Kilo API key and free ($0.00) open models."
        case .localDesktopLAN:
            return "Connects over your local Wi-Fi network to your Windows or macOS Arch backend (:9332) for local Canto/Fennec/Lithos inference."
        }
    }
}

// MARK: - Theme Preference

public enum AppThemePreference: String, CaseIterable, Codable, Identifiable, Equatable, Sendable {
    case dark
    case light
    case system

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .dark: return "Dark (Obsidian)"
        case .light: return "Light (Paper)"
        case .system: return "System"
        }
    }
}

// MARK: - Chat Domain Models

public enum MessageRole: String, Codable, Equatable, Sendable {
    case user
    case assistant
}

public struct ChatMessage: Identifiable, Codable, Equatable, Sendable {
    public let id: UUID
    public let role: MessageRole
    public var text: String
    public var attachmentOCRText: String?
    public var modelLabel: String?
    public let timestamp: Date
    public var isError: Bool

    public init(
        id: UUID = UUID(),
        role: MessageRole,
        text: String,
        attachmentOCRText: String? = nil,
        modelLabel: String? = nil,
        timestamp: Date = Date(),
        isError: Bool = false
    ) {
        self.id = id
        self.role = role
        self.text = text
        self.attachmentOCRText = attachmentOCRText
        self.modelLabel = modelLabel
        self.timestamp = timestamp
        self.isError = isError
    }
}

public struct ChatSession: Identifiable, Codable, Equatable, Sendable {
    public let id: UUID
    public var title: String
    public var tier: ModelTier
    public var messages: [ChatMessage]
    public var updatedAt: Date
    public var isArchived: Bool

    public init(
        id: UUID = UUID(),
        title: String = "New chat",
        tier: ModelTier = .canto,
        messages: [ChatMessage] = [],
        updatedAt: Date = Date(),
        isArchived: Bool = false
    ) {
        self.id = id
        self.title = title
        self.tier = tier
        self.messages = messages
        self.updatedAt = updatedAt
        self.isArchived = isArchived
    }
}

// MARK: - Nue Visual & Audio State

public enum NueVisualState: Equatable, Sendable {
    case idle
    case listening
    case dictating
    case thinking
    case speaking
    case scanningOCR
    case error(String)

    public var statusText: String {
        switch self {
        case .idle: return "Ready · Tap Mic or Share Screenshot"
        case .listening: return "Listening..."
        case .dictating: return "Dictating on-device..."
        case .thinking: return "Thinking..."
        case .speaking: return "Speaking · Tap or speak to interrupt"
        case .scanningOCR: return "Reading image with Vision OCR..."
        case .error(let msg): return msg
        }
    }

    public var isBusy: Bool {
        switch self {
        case .idle, .error:
            return false
        case .listening, .dictating, .thinking, .speaking, .scanningOCR:
            return true
        }
    }
}

// MARK: - Honest iOS Platform Capability Declaration

public struct PlatformCapabilityResult: Equatable, Sendable {
    public let supported: Bool
    public let code: String
    public let message: String

    public init(supported: Bool, code: String, message: String) {
        self.supported = supported
        self.code = code
        self.message = message
    }
}

public enum IOSPlatformCapabilities {
    public static func requestUnsupportedDesktopControl(action: String) -> PlatformCapabilityResult {
        PlatformCapabilityResult(
            supported: false,
            code: "NOT_SUPPORTED",
            message: "iOS sandboxing prevents third-party apps from performing '\(action)' across other apps. Share a screenshot with Nue for on-device Vision OCR, use in-app dictation, or trigger an App Shortcut."
        )
    }

    public static let supportedCapabilities: [String] = [
        "Keychain-encrypted BYOK credential storage (WhenUnlockedThisDeviceOnly)",
        "Zero-egress Offline-Only mode enforced in the network layer",
        "Streaming Arch & Nue chat over TLS HTTPS or local Wi-Fi Arch Desktop (:9332)",
        "100% on-device Apple Vision OCR on user-selected screenshots and photos",
        "On-device preferred Speech Recognition dictation & fast voice narration with barge-in",
        "Siri & Shortcuts integration via native App Intents (Ask Arch / Dictate to Nue)"
    ]
}
