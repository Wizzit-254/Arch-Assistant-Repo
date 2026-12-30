import XCTest
import os
@testable import ArchNueCompanion

// MARK: - Deterministic Test Doubles

private final class InMemorySecretStore: SecretStoring {
    private let storage = OSAllocatedUnfairLock(initialState: [String: String]())

    func save(account: String, value: String) throws {
        storage.withLock { $0[account] = value }
    }

    func read(account: String) -> String? {
        storage.withLock { $0[account] }
    }

    func delete(account: String) throws {
        storage.withLock { _ = $0.removeValue(forKey: account) }
    }
}

private struct MockChatTransport: ChatTransporting {
    let chunks: [String]
    let delayNanoseconds: UInt64

    init(chunks: [String], delayNanoseconds: UInt64 = 0) {
        self.chunks = chunks
        self.delayNanoseconds = delayNanoseconds
    }

    func streamReply(for request: ChatDispatchRequest) -> AsyncThrowingStream<ChatStreamDelta, Error> {
        let chunksCopy = chunks
        let delay = delayNanoseconds
        return AsyncThrowingStream { continuation in
            let task = Task {
                for chunk in chunksCopy {
                    if Task.isCancelled { break }
                    if delay > 0 {
                        try? await Task.sleep(nanoseconds: delay)
                    }
                    continuation.yield(ChatStreamDelta(textDelta: chunk, modelName: request.tier.displayName))
                }
                continuation.yield(ChatStreamDelta(textDelta: "", modelName: request.tier.displayName, isDone: true))
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    func probeDesktopHealth(baseURLString: String) async throws -> DesktopHealthStatus {
        let url = try GatewayConfig.validatedLocalDesktopBaseURL(from: baseURLString)
        return DesktopHealthStatus(reachable: true, platform: "windows", endpointDescription: url.absoluteString)
    }
}

// MARK: - Core Unit Tests

final class ArchNueCompanionTests: XCTestCase {

    func testResponseSanitizerStripsThinkTagsAndUnmatchedClosingTag() {
        let closed = "<think>internal scratchpad</think>\nThe derivative of x^2 is 2x."
        XCTAssertEqual(ResponseSanitizer.sanitize(closed), "The derivative of x^2 is 2x.")

        let unmatched = "scratchpad reasoning line\n</think>\nFinal clean answer."
        XCTAssertEqual(ResponseSanitizer.sanitize(unmatched), "Final clean answer.")

        let unclosedStreaming = "Clean start <think>hidden tail"
        XCTAssertEqual(ResponseSanitizer.sanitize(unclosedStreaming), "Clean start")
    }

    func testResponseSanitizerUnwrapsProseBoxedLatexPreservesMathBox() {
        let proseBox = "\\boxed{Energy is conserved in an isolated mechanical system.}"
        XCTAssertEqual(
            ResponseSanitizer.sanitize(proseBox),
            "Energy is conserved in an isolated mechanical system."
        )

        let mathBox = "Therefore, \\boxed{x = 42}."
        XCTAssertEqual(ResponseSanitizer.sanitize(mathBox), "Therefore, \\boxed{x = 42}.")
    }

    func testResponseSanitizerStripsMarkdownProsePreservesCodeFence() {
        let input = """
        ### Summary
        Use **binary search** for *sorted* arrays.
        * First step
        ```python
        x = 2 ** 3  # keep asterisks inside code
        ```
        """
        let cleaned = ResponseSanitizer.sanitize(input)
        XCTAssertFalse(cleaned.contains("### Summary"))
        XCTAssertTrue(cleaned.contains("Summary"))
        XCTAssertTrue(cleaned.contains("Use binary search for sorted arrays."))
        XCTAssertTrue(cleaned.contains("- First step"))
        XCTAssertTrue(cleaned.contains("x = 2 ** 3  # keep asterisks inside code"))
    }

    func testAnswerPolicyIdentityAndOfficialURL() {
        let prompt = AnswerPolicy.buildArchSystemPrompt(tier: .lithos, enabledSkills: [.socraticTutor])
        XCTAssertTrue(prompt.contains("Trevor Kising'u"))
        XCTAssertTrue(prompt.contains("https://arch-ai.co.ke"))
        XCTAssertTrue(prompt.contains("Lithos"))
        XCTAssertTrue(prompt.contains("SOCRATIC TUTOR MODE"))
    }

    func testGatewayConfigValidatesHTTPSAndPrivateLANHostsOnly() throws {
        let kiloURL = try GatewayConfig.validatedKiloEndpointURL()
        XCTAssertEqual(kiloURL.scheme, "https")
        XCTAssertEqual(kiloURL.host, "ai-gateway.kilo.ai")

        let validLAN = try GatewayConfig.validatedLocalDesktopBaseURL(from: "192.168.1.44")
        XCTAssertEqual(validLAN.absoluteString, "http://192.168.1.44:9332")

        let validBonjour = try GatewayConfig.validatedLocalDesktopBaseURL(from: "http://arch-desktop.local:9332/extra")
        XCTAssertEqual(validBonjour.absoluteString, "http://arch-desktop.local:9332")

        // Reject public hosts, cloud metadata IPs, and non-HTTP schemes (SSRF protection)
        XCTAssertThrowsError(try GatewayConfig.validatedLocalDesktopBaseURL(from: "http://example.com:9332"))
        XCTAssertThrowsError(try GatewayConfig.validatedLocalDesktopBaseURL(from: "http://8.8.8.8:9332"))
        XCTAssertThrowsError(try GatewayConfig.validatedLocalDesktopBaseURL(from: "http://169.254.169.254/latest/meta-data"))
        XCTAssertThrowsError(try GatewayConfig.validatedLocalDesktopBaseURL(from: "ftp://192.168.1.10:21"))
    }

    func testFreeModelChainsDefinedForAllTiersAndNue() {
        for tier in ModelTier.allCases {
            let models = GatewayConfig.kiloModels(for: tier, isNue: false)
            XCTAssertFalse(models.isEmpty, "Expected fallback models for \(tier.displayName)")
        }
        XCTAssertFalse(GatewayConfig.kiloModels(for: .canto, isNue: true).isEmpty)
    }

    func testSSEParserHandlesDeltasCommentsAndDone() {
        XCTAssertEqual(SSEParser.parse(line: ""), .ignore)
        XCTAssertEqual(SSEParser.parse(line: ": keep-alive"), .ignore)
        XCTAssertEqual(SSEParser.parse(line: "data: [DONE]"), .done)

        let chunkLine = #"data: {"model":"reflection/beam-contributor","choices":[{"delta":{"content":"Hello"}}]}"#
        XCTAssertEqual(
            SSEParser.parse(line: chunkLine),
            .delta("Hello", model: "reflection/beam-contributor")
        )
    }

    func testOfflineOnlyModeEnforcesZeroEgress() async {
        let client = StreamingChatClient(secrets: InMemorySecretStore())
        let req = ChatDispatchRequest(
            mode: .offlineOnly,
            tier: .canto,
            isNue: false,
            systemPrompt: "Test",
            history: [ChatTurnPayload(role: "user", content: "Hi")],
            localDesktopURLString: "http://192.168.1.10:9332"
        )

        do {
            for try await _ in client.streamReply(for: req) {
                XCTFail("Offline-Only mode must never yield remote stream chunks")
            }
            XCTFail("Expected offlineModeActive error")
        } catch let error as ChatClientError {
            XCTAssertEqual(error, .validation(.offlineModeActive))
        } catch {
            XCTFail("Unexpected error: \(error)")
        }
    }

    @MainActor
    func testCompanionStoreKeychainAndCleanStart() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appending(path: "arch-test-\(UUID().uuidString).json")
        let suiteName = "ke.co.archai.tests.\(UUID().uuidString)"
        let testDefaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer {
            try? FileManager.default.removeItem(at: tempFile)
            testDefaults.removePersistentDomain(forName: suiteName)
        }

        let secrets = InMemorySecretStore()
        let store = CompanionStore(
            transport: MockChatTransport(chunks: ["Hi"]),
            secrets: secrets,
            persistence: ChatPersistenceStore(fileURL: tempFile),
            defaults: testDefaults,
            isUITestMode: true
        )

        XCTAssertFalse(store.hasKiloAPIKey)
        XCTAssertTrue(store.activeArchSession.messages.isEmpty)
        XCTAssertTrue(store.nueMessages.isEmpty)

        store.saveKiloAPIKey("test-token-value")
        XCTAssertTrue(store.hasKiloAPIKey)
        XCTAssertEqual(secrets.read(account: KeychainStore.kiloAPIKeyAccount), "test-token-value")

        store.deleteKiloAPIKey()
        XCTAssertFalse(store.hasKiloAPIKey)
        XCTAssertNil(secrets.read(account: KeychainStore.kiloAPIKeyAccount))
    }

    @MainActor
    func testArchBackgroundStreamingContinuesAcrossChatSwitch() async throws {
        let tempFile = FileManager.default.temporaryDirectory
            .appending(path: "arch-stream-test-\(UUID().uuidString).json")
        let suiteName = "ke.co.archai.tests.\(UUID().uuidString)"
        let testDefaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer {
            try? FileManager.default.removeItem(at: tempFile)
            testDefaults.removePersistentDomain(forName: suiteName)
        }

        let secrets = InMemorySecretStore()
        try secrets.save(account: KeychainStore.kiloAPIKeyAccount, value: "dummy-key")
        let transport = MockChatTransport(chunks: ["Part 1 ", "Part 2"], delayNanoseconds: 40_000_000)

        let store = CompanionStore(
            transport: transport,
            secrets: secrets,
            persistence: ChatPersistenceStore(fileURL: tempFile),
            defaults: testDefaults,
            isUITestMode: true
        )
        store.connectionMode = .kiloOnline

        let firstSessionID = store.activeArchSessionID
        store.sendArchMessage("Explain Newton's second law")

        // Immediately switch to a brand-new chat while first chat is still streaming
        store.createNewArchChat()
        XCTAssertNotEqual(store.activeArchSessionID, firstSessionID)

        // Allow mocked stream to finish in background
        try await Task.sleep(nanoseconds: 250_000_000)

        let firstSession = try XCTUnwrap(store.archSessions.first(where: { $0.id == firstSessionID }))
        let assistantReply = try XCTUnwrap(firstSession.messages.last(where: { $0.role == .assistant }))
        XCTAssertEqual(assistantReply.text, "Part 1 Part 2")
        XCTAssertFalse(store.streamingSessionIDs.contains(firstSessionID))
    }

    func testVoiceEngineOfflineErrorDescribesZeroEgressGuarantee() {
        let msg = VoiceEngineError.offlineRecognitionUnavailable.localizedDescription
        XCTAssertTrue(msg.contains("Offline-Only"))
    }

    func testChatPersistenceRoundTripAndShortcutQueue() async {
        let tempFile = FileManager.default.temporaryDirectory
            .appending(path: "arch-persist-\(UUID().uuidString).json")
        defer { try? FileManager.default.removeItem(at: tempFile) }

        let persistence = ChatPersistenceStore(fileURL: tempFile)
        var session = ChatSession(title: "Calculus", tier: .lithos)
        session.messages.append(ChatMessage(role: .user, text: "Integrate sin(x)"))

        await persistence.save(PersistedWorkspace(archSessions: [session], enabledSkills: [.socraticTutor]))
        await persistence.enqueueShortcutPrompt("Define entropy")

        let loaded = await persistence.load()
        XCTAssertEqual(loaded.archSessions.count, 1)
        XCTAssertEqual(loaded.archSessions.first?.title, "Calculus")
        XCTAssertEqual(loaded.enabledSkills, [.socraticTutor])

        let consumed = await persistence.consumeShortcutPrompt()
        XCTAssertEqual(consumed, "Define entropy")
        let secondConsume = await persistence.consumeShortcutPrompt()
        XCTAssertNil(secondConsume)
    }
}
