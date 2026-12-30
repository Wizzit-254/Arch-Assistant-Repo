import Foundation
import Observation
import os

/// Central `@MainActor` `@Observable` state store for Arch & Nue on iOS.
/// Supports concurrent background streaming across multiple Arch chats,
/// separate Nue voice/dictation/OCR state, and hardware Keychain credentials.
@MainActor
@Observable
public final class CompanionStore {
    // MARK: - Arch State
    public var archSessions: [ChatSession] = []
    public var activeArchSessionID: UUID
    public var selectedTier: ModelTier = .canto {
        didSet { persistPreferences() }
    }
    public var enabledSkills: Set<LearningSkill> = []
    public var streamingSessionIDs: Set<UUID> = []
    public var pendingArchOCRText: String?
    public var isRunningArchOCR: Bool = false
    public var archBannerError: String?

    // MARK: - Nue State
    public var nueMessages: [ChatMessage] = []
    public var nueVisualState: NueVisualState = .idle
    public var lastOCRText: String = ""
    public var nueAutoSpeak: Bool = true {
        didSet { persistPreferences() }
    }
    public var nueVoiceRate: Double = 1.15 {
        didSet {
            voiceEngine.speechRateMultiplier = nueVoiceRate
            persistPreferences()
        }
    }

    // MARK: - Connection & Preferences (Non-Secret Only)
    public var connectionMode: ConnectionMode = .offlineOnly {
        didSet {
            if connectionMode == .offlineOnly {
                discovery.stopScanning()
            }
            persistPreferences()
        }
    }
    public var localDesktopURL: String = "http://192.168.1.10:9332" {
        didSet { persistPreferences() }
    }
    public var themePreference: AppThemePreference = .dark {
        didSet { persistPreferences() }
    }

    // MARK: - Keychain Credential Presence (Never Exposes Raw Secret Strings to Views)
    public private(set) var hasKiloAPIKey: Bool = false
    public private(set) var hasLocalDesktopToken: Bool = false
    public private(set) var keychainFeedback: String?

    // MARK: - Desktop LAN Health Probe
    public private(set) var desktopHealth: DesktopHealthStatus?
    public private(set) var desktopHealthError: String?
    public private(set) var isCheckingDesktopHealth: Bool = false

    // MARK: - Sub-Services
    public let voiceEngine: VoiceEngine
    public let discovery: DesktopDiscoveryService

    @ObservationIgnored private let transport: ChatTransporting
    @ObservationIgnored private let secrets: SecretStoring
    @ObservationIgnored private let persistence: ChatPersistenceStore
    @ObservationIgnored private let ocrService: LocalVisionOCR
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var archTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored private var nueTask: Task<Void, Never>?
    @ObservationIgnored private let logger = Logger(subsystem: "ke.co.archai.companion", category: "Store")

    private enum PrefKeys {
        static let connectionMode = "arch.ios.connectionMode"
        static let localDesktopURL = "arch.ios.localDesktopURL"
        static let theme = "arch.ios.theme"
        static let tier = "arch.ios.tier"
        static let nueAutoSpeak = "arch.ios.nueAutoSpeak"
        static let nueVoiceRate = "arch.ios.nueVoiceRate"
    }

    public init(
        transport: ChatTransporting = StreamingChatClient(),
        secrets: SecretStoring = KeychainStore(),
        persistence: ChatPersistenceStore = ChatPersistenceStore(),
        ocrService: LocalVisionOCR = LocalVisionOCR(),
        voiceEngine: VoiceEngine? = nil,
        discovery: DesktopDiscoveryService? = nil,
        defaults: UserDefaults = .standard,
        isUITestMode: Bool = false
    ) {
        self.transport = transport
        self.secrets = secrets
        self.persistence = persistence
        self.ocrService = ocrService
        self.voiceEngine = voiceEngine ?? VoiceEngine()
        self.discovery = discovery ?? DesktopDiscoveryService()
        self.defaults = defaults

        let initialSession = ChatSession()
        self.archSessions = [initialSession]
        self.activeArchSessionID = initialSession.id

        if !isUITestMode {
            loadPreferences()
        }
        refreshCredentialStatus()
        self.voiceEngine.speechRateMultiplier = self.nueVoiceRate
    }

    // MARK: - Derived Arch Properties

    public var activeArchSession: ChatSession {
        archSessions.first(where: { $0.id == activeArchSessionID })
            ?? archSessions.first
            ?? ChatSession()
    }

    public var isCurrentArchSessionStreaming: Bool {
        streamingSessionIDs.contains(activeArchSessionID)
    }

    public var activeArchSessions: [ChatSession] {
        archSessions.filter { !$0.isArchived }
    }

    public var archivedArchSessions: [ChatSession] {
        archSessions.filter { $0.isArchived }
    }

    public var isOfflineOnly: Bool {
        connectionMode == .offlineOnly
    }

    // MARK: - Lifecycle

    public func hydrate() async {
        let loaded = await persistence.load()
        if !loaded.archSessions.isEmpty {
            archSessions = loaded.archSessions
            if let firstActive = loaded.archSessions.first(where: { !$0.isArchived }) {
                activeArchSessionID = firstActive.id
            } else if let first = loaded.archSessions.first {
                activeArchSessionID = first.id
            }
        }
        nueMessages = loaded.nueMessages
        enabledSkills = Set(loaded.enabledSkills)
        await consumePendingShortcutIfNeeded()
    }

    public func consumePendingShortcutIfNeeded() async {
        guard let prompt = await persistence.consumeShortcutPrompt() else { return }
        createNewArchChat()
        sendArchMessage(prompt)
    }

    public func handleBackgroundTransition() {
        voiceEngine.stopListening()
        if nueVisualState == .listening || nueVisualState == .dictating {
            nueVisualState = .idle
        }
        discovery.stopScanning()
        persistWorkspaceAsync()
    }

    // MARK: - Arch Session Management

    public func createNewArchChat() {
        // Reuse an empty active session if already blank
        if let current = archSessions.first(where: { $0.id == activeArchSessionID }),
           current.messages.isEmpty,
           !current.isArchived {
            return
        }
        let session = ChatSession(tier: selectedTier)
        archSessions.insert(session, at: 0)
        activeArchSessionID = session.id
        pendingArchOCRText = nil
        archBannerError = nil
        persistWorkspaceAsync()
    }

    public func selectArchSession(_ sessionID: UUID) {
        guard archSessions.contains(where: { $0.id == sessionID }) else { return }
        activeArchSessionID = sessionID
        archBannerError = nil
    }

    public func archiveArchSession(_ sessionID: UUID) {
        guard let idx = archSessions.firstIndex(where: { $0.id == sessionID }) else { return }
        archSessions[idx].isArchived = true
        if activeArchSessionID == sessionID {
            if let next = activeArchSessions.first {
                activeArchSessionID = next.id
            } else {
                let fresh = ChatSession(tier: selectedTier)
                archSessions.insert(fresh, at: 0)
                activeArchSessionID = fresh.id
            }
        }
        persistWorkspaceAsync()
    }

    public func restoreArchSession(_ sessionID: UUID) {
        guard let idx = archSessions.firstIndex(where: { $0.id == sessionID }) else { return }
        archSessions[idx].isArchived = false
        activeArchSessionID = sessionID
        persistWorkspaceAsync()
    }

    public func deleteArchSession(_ sessionID: UUID) {
        stopArchStreaming(for: sessionID)
        archSessions.removeAll { $0.id == sessionID }
        if activeArchSessions.isEmpty {
            let fresh = ChatSession(tier: selectedTier)
            archSessions.insert(fresh, at: 0)
            activeArchSessionID = fresh.id
        } else if activeArchSessionID == sessionID, let first = activeArchSessions.first {
            activeArchSessionID = first.id
        }
        persistWorkspaceAsync()
    }

    public func toggleSkill(_ skill: LearningSkill) {
        if enabledSkills.contains(skill) {
            enabledSkills.remove(skill)
        } else {
            enabledSkills.insert(skill)
        }
        persistWorkspaceAsync()
    }

    // MARK: - Arch Messaging (Concurrent Per-Session Streaming)

    public func sendArchMessage(_ rawText: String) {
        let trimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        let ocrContext = pendingArchOCRText?.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty || (ocrContext != nil && !(ocrContext?.isEmpty ?? true)) else { return }

        archBannerError = nil
        let targetSessionID = activeArchSessionID
        guard let sessionIdx = archSessions.firstIndex(where: { $0.id == targetSessionID }) else { return }

        let displayPrompt = trimmed.isEmpty ? "Explain the text in this image." : trimmed
        let userMessage = ChatMessage(
            role: .user,
            text: displayPrompt,
            attachmentOCRText: ocrContext
        )
        archSessions[sessionIdx].messages.append(userMessage)
        archSessions[sessionIdx].tier = selectedTier
        archSessions[sessionIdx].updatedAt = Date()
        if archSessions[sessionIdx].title == "New chat" {
            archSessions[sessionIdx].title = String(displayPrompt.prefix(42))
        }
        pendingArchOCRText = nil

        // Fast local answer for Offline-Only mode (silent, no nagging banner prefix)
        if connectionMode == .offlineOnly {
            let localReply = buildOfflineArchReply(prompt: displayPrompt, ocrText: ocrContext)
            archSessions[sessionIdx].messages.append(
                ChatMessage(role: .assistant, text: localReply, modelLabel: "\(selectedTier.displayName) · On-Device")
            )
            archSessions[sessionIdx].updatedAt = Date()
            persistWorkspaceAsync()
            return
        }

        // Cancel any previous task only for this specific session (other chats keep streaming!)
        archTasks[targetSessionID]?.cancel()

        let assistantID = UUID()
        archSessions[sessionIdx].messages.append(
            ChatMessage(id: assistantID, role: .assistant, text: "", modelLabel: selectedTier.displayName)
        )
        streamingSessionIDs.insert(targetSessionID)

        let historyTurns = buildTurns(from: archSessions[sessionIdx].messages.dropLast())
        let tierSnapshot = selectedTier
        let modeSnapshot = connectionMode
        let desktopURLSnapshot = localDesktopURL
        let systemPrompt = AnswerPolicy.buildArchSystemPrompt(tier: tierSnapshot, enabledSkills: enabledSkills)

        let request = ChatDispatchRequest(
            mode: modeSnapshot,
            tier: tierSnapshot,
            isNue: false,
            systemPrompt: systemPrompt,
            history: historyTurns,
            localDesktopURLString: desktopURLSnapshot
        )

        archTasks[targetSessionID] = Task { [weak self] in
            guard let self else { return }
            var accumulated = ""
            var resolvedModel = tierSnapshot.displayName

            do {
                for try await delta in self.transport.streamReply(for: request) {
                    if Task.isCancelled { break }
                    if !delta.textDelta.isEmpty {
                        accumulated.append(delta.textDelta)
                        let sanitized = ResponseSanitizer.sanitize(accumulated)
                        self.updateArchMessage(
                            sessionID: targetSessionID,
                            messageID: assistantID,
                            text: sanitized,
                            modelLabel: resolvedModel,
                            isError: false
                        )
                    }
                    if let name = delta.modelName, !name.isEmpty {
                        resolvedModel = "\(tierSnapshot.displayName)"
                    }
                }
                let finalClean = ResponseSanitizer.sanitize(accumulated)
                if !finalClean.isEmpty {
                    self.updateArchMessage(
                        sessionID: targetSessionID,
                        messageID: assistantID,
                        text: finalClean,
                        modelLabel: resolvedModel,
                        isError: false
                    )
                } else if !Task.isCancelled {
                    self.updateArchMessage(
                        sessionID: targetSessionID,
                        messageID: assistantID,
                        text: ChatClientError.emptyResponse.localizedDescription,
                        modelLabel: resolvedModel,
                        isError: true
                    )
                }
            } catch {
                if !Task.isCancelled && !(error is CancellationError) {
                    let message = (error as? LocalizedError)?.errorDescription
                        ?? "Could not complete request."
                    self.logger.error("Arch stream failed: \(error.localizedDescription, privacy: .private)")
                    self.updateArchMessage(
                        sessionID: targetSessionID,
                        messageID: assistantID,
                        text: message,
                        modelLabel: resolvedModel,
                        isError: true
                    )
                }
            }

            self.streamingSessionIDs.remove(targetSessionID)
            self.archTasks[targetSessionID] = nil
            self.persistWorkspaceAsync()
        }
    }

    public func stopArchStreaming(for sessionID: UUID? = nil) {
        let target = sessionID ?? activeArchSessionID
        archTasks[target]?.cancel()
        archTasks[target] = nil
        streamingSessionIDs.remove(target)
        persistWorkspaceAsync()
    }

    public func attachImageForArchOCR(_ imageData: Data) async {
        isRunningArchOCR = true
        archBannerError = nil
        defer { isRunningArchOCR = false }
        do {
            let text = try await ocrService.recognizeText(from: imageData)
            pendingArchOCRText = text
        } catch {
            archBannerError = (error as? LocalizedError)?.errorDescription ?? "Could not read text from image."
        }
    }

    // MARK: - Nue Companion (Voice, Dictation, Vision OCR & Separate Chat)

    public func toggleNueVoiceAsk() async {
        if voiceEngine.isListening {
            let captured = voiceEngine.liveTranscript.trimmingCharacters(in: .whitespacesAndNewlines)
            voiceEngine.stopListening()
            if !captured.isEmpty {
                sendNueMessage(captured)
            } else {
                nueVisualState = .idle
            }
            return
        }

        do {
            nueVisualState = .listening
            try await voiceEngine.startListening(offlineOnly: isOfflineOnly) { [weak self] _ in
                self?.nueVisualState = .listening
            }
        } catch {
            nueVisualState = .error((error as? LocalizedError)?.errorDescription ?? "Voice input unavailable.")
        }
    }

    public func toggleNueDictation(onInsertText: @escaping @MainActor (String) -> Void) async {
        if voiceEngine.isListening {
            voiceEngine.stopListening()
            nueVisualState = .idle
            return
        }

        do {
            nueVisualState = .dictating
            try await voiceEngine.startListening(offlineOnly: isOfflineOnly) { [weak self] transcript in
                self?.nueVisualState = .dictating
                onInsertText(transcript)
            }
        } catch {
            nueVisualState = .error((error as? LocalizedError)?.errorDescription ?? "Dictation unavailable.")
        }
    }

    public func scanScreenshotForNue(_ imageData: Data) async {
        nueVisualState = .scanningOCR
        do {
            let text = try await ocrService.recognizeText(from: imageData)
            lastOCRText = text
            nueVisualState = .idle
        } catch {
            nueVisualState = .error((error as? LocalizedError)?.errorDescription ?? "No readable text detected.")
        }
    }

    public func sendNueMessage(_ rawText: String, includeLastOCR: Bool = false) {
        let trimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
        let ocrSnippet = includeLastOCR && !lastOCRText.isEmpty ? lastOCRText : nil
        guard !trimmed.isEmpty || ocrSnippet != nil else { return }

        // Barge-in: stop previous speech & previous Nue request immediately
        voiceEngine.stopSpeaking()
        nueTask?.cancel()

        let displayPrompt = trimmed.isEmpty ? "Explain the text captured from my screenshot." : trimmed
        nueMessages.append(ChatMessage(role: .user, text: displayPrompt, attachmentOCRText: ocrSnippet))

        if connectionMode == .offlineOnly {
            let reply = buildOfflineNueReply(prompt: displayPrompt, ocrText: ocrSnippet)
            nueMessages.append(ChatMessage(role: .assistant, text: reply, modelLabel: "Nue · On-Device"))
            if nueAutoSpeak {
                nueVisualState = .speaking
                voiceEngine.speak(reply)
            } else {
                nueVisualState = .idle
            }
            persistWorkspaceAsync()
            return
        }

        let assistantID = UUID()
        nueMessages.append(ChatMessage(id: assistantID, role: .assistant, text: "", modelLabel: "Nue"))
        nueVisualState = .thinking

        let historyTurns = buildTurns(from: nueMessages.dropLast())
        let request = ChatDispatchRequest(
            mode: connectionMode,
            tier: .canto,
            isNue: true,
            systemPrompt: AnswerPolicy.buildNueSystemPrompt(),
            history: historyTurns,
            localDesktopURLString: localDesktopURL
        )

        nueTask = Task { [weak self] in
            guard let self else { return }
            var accumulated = ""
            do {
                for try await delta in self.transport.streamReply(for: request) {
                    if Task.isCancelled { break }
                    if !delta.textDelta.isEmpty {
                        accumulated.append(delta.textDelta)
                        self.updateNueMessage(
                            id: assistantID,
                            text: ResponseSanitizer.sanitize(accumulated),
                            isError: false
                        )
                    }
                }
                let finalClean = ResponseSanitizer.sanitize(accumulated)
                if !finalClean.isEmpty {
                    self.updateNueMessage(id: assistantID, text: finalClean, isError: false)
                    if self.nueAutoSpeak && !Task.isCancelled {
                        self.nueVisualState = .speaking
                        self.voiceEngine.speak(finalClean)
                    } else {
                        self.nueVisualState = .idle
                    }
                } else if !Task.isCancelled {
                    self.updateNueMessage(
                        id: assistantID,
                        text: ChatClientError.emptyResponse.localizedDescription,
                        isError: true
                    )
                    self.nueVisualState = .idle
                }
            } catch {
                if !Task.isCancelled && !(error is CancellationError) {
                    let message = (error as? LocalizedError)?.errorDescription ?? "Request failed."
                    self.logger.error("Nue stream failed: \(error.localizedDescription, privacy: .private)")
                    self.updateNueMessage(id: assistantID, text: message, isError: true)
                    self.nueVisualState = .error(message)
                }
            }
            self.nueTask = nil
            self.persistWorkspaceAsync()
        }
    }

    public func stopNueActivity() {
        nueTask?.cancel()
        nueTask = nil
        voiceEngine.stopAllAudio()
        nueVisualState = .idle
    }

    public func speakNueMessage(_ text: String) {
        nueVisualState = .speaking
        voiceEngine.speak(text)
    }

    public func clearNueHistory() {
        stopNueActivity()
        nueMessages.removeAll()
        lastOCRText = ""
        persistWorkspaceAsync()
    }

    // MARK: - Keychain Credential Management

    public func saveKiloAPIKey(_ rawKey: String) {
        let trimmed = rawKey.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            keychainFeedback = "Enter a non-empty API key."
            return
        }
        do {
            try secrets.save(account: KeychainStore.kiloAPIKeyAccount, value: trimmed)
            refreshCredentialStatus()
            keychainFeedback = "API key saved securely in iOS Keychain."
        } catch {
            keychainFeedback = (error as? LocalizedError)?.errorDescription ?? "Could not save API key."
        }
    }

    public func deleteKiloAPIKey() {
        do {
            try secrets.delete(account: KeychainStore.kiloAPIKeyAccount)
            try secrets.delete(account: KeychainStore.legacyProviderAPIKeyAccount)
            refreshCredentialStatus()
            keychainFeedback = "API key removed from iOS Keychain."
        } catch {
            keychainFeedback = (error as? LocalizedError)?.errorDescription ?? "Could not delete API key."
        }
    }

    public func saveLocalDesktopToken(_ rawToken: String) {
        let trimmed = rawToken.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        do {
            try secrets.save(account: KeychainStore.localDesktopTokenAccount, value: trimmed)
            refreshCredentialStatus()
            keychainFeedback = "Desktop token saved in iOS Keychain."
        } catch {
            keychainFeedback = (error as? LocalizedError)?.errorDescription ?? "Could not save desktop token."
        }
    }

    public func deleteLocalDesktopToken() {
        do {
            try secrets.delete(account: KeychainStore.localDesktopTokenAccount)
            refreshCredentialStatus()
            keychainFeedback = "Desktop token removed from Keychain."
        } catch {
            keychainFeedback = (error as? LocalizedError)?.errorDescription ?? "Could not delete desktop token."
        }
    }

    public func refreshCredentialStatus() {
        if let store = secrets as? KeychainStore {
            hasKiloAPIKey = store.readKiloAPIKey() != nil
        } else {
            hasKiloAPIKey = secrets.exists(account: KeychainStore.kiloAPIKeyAccount)
                || secrets.exists(account: KeychainStore.legacyProviderAPIKeyAccount)
        }
        hasLocalDesktopToken = secrets.exists(account: KeychainStore.localDesktopTokenAccount)
    }

    public func checkDesktopHealth() async {
        desktopHealth = nil
        desktopHealthError = nil
        guard connectionMode != .offlineOnly else {
            desktopHealthError = GatewayValidationError.offlineModeActive.localizedDescription
            return
        }
        isCheckingDesktopHealth = true
        defer { isCheckingDesktopHealth = false }
        do {
            desktopHealth = try await transport.probeDesktopHealth(baseURLString: localDesktopURL)
        } catch {
            desktopHealthError = (error as? LocalizedError)?.errorDescription ?? "Desktop server unreachable."
        }
    }

    public func clearAllLocalData() async {
        for task in archTasks.values { task.cancel() }
        archTasks.removeAll()
        streamingSessionIDs.removeAll()
        stopNueActivity()
        let fresh = ChatSession(tier: selectedTier)
        archSessions = [fresh]
        activeArchSessionID = fresh.id
        nueMessages = []
        lastOCRText = ""
        pendingArchOCRText = nil
        await persistence.wipeAllData()
    }

    // MARK: - Private Helpers

    private func updateArchMessage(
        sessionID: UUID,
        messageID: UUID,
        text: String,
        modelLabel: String,
        isError: Bool
    ) {
        guard let sIdx = archSessions.firstIndex(where: { $0.id == sessionID }),
              let mIdx = archSessions[sIdx].messages.firstIndex(where: { $0.id == messageID }) else {
            return
        }
        archSessions[sIdx].messages[mIdx].text = text
        archSessions[sIdx].messages[mIdx].modelLabel = modelLabel
        archSessions[sIdx].messages[mIdx].isError = isError
        archSessions[sIdx].updatedAt = Date()
    }

    private func updateNueMessage(id: UUID, text: String, isError: Bool) {
        guard let idx = nueMessages.firstIndex(where: { $0.id == id }) else { return }
        nueMessages[idx].text = text
        nueMessages[idx].isError = isError
    }

    private func buildTurns<C: Collection>(from messages: C) -> [ChatTurnPayload] where C.Element == ChatMessage {
        // Cap context window to recent 24 messages for responsive mobile memory & token usage
        messages.suffix(24).map { msg in
            var combined = msg.text
            if let ocr = msg.attachmentOCRText, !ocr.isEmpty {
                combined += "\n\n[On-Device Vision OCR Text]\n\(ocr)"
            }
            return ChatTurnPayload(role: msg.role.rawValue, content: combined)
        }
    }

    private func buildOfflineArchReply(prompt: String, ocrText: String?) -> String {
        let lower = prompt.lowercased()
        if lower.contains("who are you") || lower.contains("who made you") || lower.contains("are you arch") {
            return "Yes, I'm Arch, made by Trevor Kising'u. Official site: \(AnswerPolicy.officialWebsiteURL)"
        }
        if lower.contains("website") || lower.contains("download") || lower.contains("link") {
            return "The official website for Arch Assistant and Nue is \(AnswerPolicy.officialWebsiteURL)"
        }
        if let ocrText, !ocrText.isEmpty {
            let lineCount = ocrText.split(separator: "\n").count
            return """
            Extracted \(lineCount) line(s) locally with Apple Vision OCR (zero network egress):

            \(ocrText)

            To run full reasoning on this text, switch Settings to Local Arch Desktop (Wi-Fi LAN) or Online Gateway (BYOK Keychain).
            """
        }
        return "Zero-egress Offline-Only mode is active on iOS. For full \(selectedTier.displayName) chat answers, pair with your Local Arch Desktop (:9332) over Wi-Fi or switch to Online Gateway with your Keychain API key in Settings."
    }

    private func buildOfflineNueReply(prompt: String, ocrText: String?) -> String {
        let lower = prompt.lowercased()
        if lower.contains("who are you") || lower.contains("who made you") {
            return "I'm Nue, the voice and screenshot companion for Arch by Trevor Kising'u. Visit \(AnswerPolicy.officialWebsiteURL)."
        }
        if let ocrText, !ocrText.isEmpty {
            return "Read from your screenshot on-device: \(ocrText)"
        }
        return "Nue heard: \"\(prompt)\". Switch Settings to Local Arch Desktop (Wi-Fi) or Online Gateway (Keychain BYOK) for live AI replies."
    }

    private func persistWorkspaceAsync() {
        let snapshot = PersistedWorkspace(
            archSessions: archSessions,
            nueMessages: nueMessages,
            enabledSkills: Array(enabledSkills)
        )
        Task {
            await persistence.save(snapshot)
        }
    }

    private func loadPreferences() {
        if let rawMode = defaults.string(forKey: PrefKeys.connectionMode),
           let mode = ConnectionMode(rawValue: rawMode) {
            connectionMode = mode
        }
        if let savedURL = defaults.string(forKey: PrefKeys.localDesktopURL), !savedURL.isEmpty {
            localDesktopURL = savedURL
        }
        if let rawTheme = defaults.string(forKey: PrefKeys.theme),
           let pref = AppThemePreference(rawValue: rawTheme) {
            themePreference = pref
        }
        if let rawTier = defaults.string(forKey: PrefKeys.tier),
           let tier = ModelTier(rawValue: rawTier) {
            selectedTier = tier
        }
        if defaults.object(forKey: PrefKeys.nueAutoSpeak) != nil {
            nueAutoSpeak = defaults.bool(forKey: PrefKeys.nueAutoSpeak)
        }
        let rate = defaults.double(forKey: PrefKeys.nueVoiceRate)
        if rate >= 0.7 && rate <= 1.5 {
            nueVoiceRate = rate
        }
    }

    private func persistPreferences() {
        defaults.set(connectionMode.rawValue, forKey: PrefKeys.connectionMode)
        defaults.set(localDesktopURL, forKey: PrefKeys.localDesktopURL)
        defaults.set(themePreference.rawValue, forKey: PrefKeys.theme)
        defaults.set(selectedTier.rawValue, forKey: PrefKeys.tier)
        defaults.set(nueAutoSpeak, forKey: PrefKeys.nueAutoSpeak)
        defaults.set(nueVoiceRate, forKey: PrefKeys.nueVoiceRate)
    }
}
