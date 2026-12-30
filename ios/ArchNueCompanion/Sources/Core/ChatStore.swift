import Foundation
import os

public struct PersistedWorkspace: Codable, Equatable, Sendable {
    public var schemaVersion: Int
    public var archSessions: [ChatSession]
    public var nueMessages: [ChatMessage]
    public var enabledSkills: [LearningSkill]
    public var pendingShortcutPrompt: String?

    public init(
        schemaVersion: Int = 1,
        archSessions: [ChatSession] = [],
        nueMessages: [ChatMessage] = [],
        enabledSkills: [LearningSkill] = [],
        pendingShortcutPrompt: String? = nil
    ) {
        self.schemaVersion = schemaVersion
        self.archSessions = archSessions
        self.nueMessages = nueMessages
        self.enabledSkills = enabledSkills
        self.pendingShortcutPrompt = pendingShortcutPrompt
    }
}

/// Atomic, file-protected local persistence for Arch & Nue chat history.
/// Never stores API keys or credentials (those belong exclusively in `KeychainStore`).
public actor ChatPersistenceStore {
    private let fileURL: URL
    private let encoder: JSONEncoder
    private let decoder: JSONDecoder
    private static let logger = Logger(subsystem: "ke.co.archai.companion", category: "ChatStore")

    public init(fileURL: URL? = nil) {
        if let customURL = fileURL {
            self.fileURL = customURL
        } else {
            let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
                ?? FileManager.default.temporaryDirectory
            self.fileURL = base
                .appending(path: "ArchNueCompanion", directoryHint: .isDirectory)
                .appending(path: "workspace.json", directoryHint: .notDirectory)
        }

        let enc = JSONEncoder()
        enc.dateEncodingStrategy = .iso8601
        enc.outputFormatting = [.sortedKeys]
        self.encoder = enc

        let dec = JSONDecoder()
        dec.dateDecodingStrategy = .iso8601
        self.decoder = dec
    }

    public func load() -> PersistedWorkspace {
        guard FileManager.default.fileExists(atPath: fileURL.path) else {
            return PersistedWorkspace()
        }
        do {
            let data = try Data(contentsOf: fileURL)
            return try decoder.decode(PersistedWorkspace.self, from: data)
        } catch {
            Self.logger.error("Failed to decode workspace store: \(error.localizedDescription, privacy: .private)")
            return PersistedWorkspace()
        }
    }

    public func save(_ workspace: PersistedWorkspace) {
        do {
            let directory = fileURL.deletingLastPathComponent()
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let data = try encoder.encode(workspace)
            #if os(iOS)
            try data.write(to: fileURL, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            #else
            try data.write(to: fileURL, options: [.atomic])
            #endif
        } catch {
            Self.logger.error("Failed to persist workspace store: \(error.localizedDescription, privacy: .private)")
        }
    }

    /// Queues a prompt from Siri / App Shortcuts so the app picks it up on foreground.
    public func enqueueShortcutPrompt(_ prompt: String) {
        var workspace = load()
        workspace.pendingShortcutPrompt = prompt
        save(workspace)
    }

    public func consumeShortcutPrompt() -> String? {
        var workspace = load()
        guard let prompt = workspace.pendingShortcutPrompt, !prompt.isEmpty else {
            return nil
        }
        workspace.pendingShortcutPrompt = nil
        save(workspace)
        return prompt
    }

    public func wipeAllData() {
        try? FileManager.default.removeItem(at: fileURL)
    }
}
