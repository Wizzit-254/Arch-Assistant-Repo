import Foundation
import os

// MARK: - Streaming & Transport Errors

public enum ChatClientError: Error, LocalizedError, Equatable, Sendable {
    case validation(GatewayValidationError)
    case httpStatus(Int, String?)
    case emptyResponse
    case decodingFailed
    case transport(URLError.Code)
    case cancelled

    public var errorDescription: String? {
        switch self {
        case .validation(let err):
            return err.localizedDescription
        case .httpStatus(let code, let detail):
            if code == 401 || code == 403 {
                return "Authentication rejected (HTTP \(code)). Check your Keychain API key in Settings."
            }
            if code == 429 {
                return "Rate limit reached (HTTP 429). Please retry in a moment."
            }
            if let detail, !detail.isEmpty {
                return "Server returned HTTP \(code): \(detail)"
            }
            return "Server returned HTTP \(code)."
        case .emptyResponse:
            return "The model returned an empty response."
        case .decodingFailed:
            return "Could not decode the server response."
        case .transport(let code):
            switch code {
            case .notConnectedToInternet, .networkConnectionLost:
                return "No internet connection. Switch to Offline-Only or Local Arch Desktop mode."
            case .timedOut:
                return "Request timed out while waiting for a response."
            case .cannotConnectToHost, .cannotFindHost:
                return "Could not reach the server. Check your network or Local Arch Desktop address."
            default:
                return "Network error (\(code.rawValue))."
            }
        case .cancelled:
            return "Request cancelled."
        }
    }
}

public struct ChatStreamDelta: Equatable, Sendable {
    public let textDelta: String
    public let modelName: String?
    public let isDone: Bool

    public init(textDelta: String, modelName: String? = nil, isDone: Bool = false) {
        self.textDelta = textDelta
        self.modelName = modelName
        self.isDone = isDone
    }
}

public struct ChatTurnPayload: Equatable, Sendable {
    public let role: String
    public let content: String

    public init(role: String, content: String) {
        self.role = role
        self.content = content
    }
}

public struct ChatDispatchRequest: Sendable {
    public let mode: ConnectionMode
    public let tier: ModelTier
    public let isNue: Bool
    public let systemPrompt: String
    public let history: [ChatTurnPayload]
    public let localDesktopURLString: String

    public init(
        mode: ConnectionMode,
        tier: ModelTier,
        isNue: Bool,
        systemPrompt: String,
        history: [ChatTurnPayload],
        localDesktopURLString: String
    ) {
        self.mode = mode
        self.tier = tier
        self.isNue = isNue
        self.systemPrompt = systemPrompt
        self.history = history
        self.localDesktopURLString = localDesktopURLString
    }
}

// MARK: - OpenAI / Kilo SSE Line Parser (Pure & Unit-Testable)

public enum SSEParseOutcome: Equatable, Sendable {
    case ignore
    case done
    case delta(String, model: String?)
    case errorMessage(String)
}

public enum SSEParser {
    private struct ChunkEnvelope: Decodable {
        struct Choice: Decodable {
            struct Delta: Decodable {
                let content: String?
            }
            struct Message: Decodable {
                let content: String?
            }
            let delta: Delta?
            let message: Message?
        }
        struct ErrorPayload: Decodable {
            let message: String?
        }
        let model: String?
        let choices: [Choice]?
        let error: ErrorPayload?
    }

    public static func parse(line: String) -> SSEParseOutcome {
        let trimmed = line.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.hasPrefix(":") else {
            return .ignore
        }
        guard trimmed.hasPrefix("data:") else {
            return .ignore
        }
        let payload = trimmed.dropFirst(5).trimmingCharacters(in: .whitespaces)
        if payload == "[DONE]" {
            return .done
        }
        guard let data = payload.data(using: .utf8),
              let envelope = try? JSONDecoder().decode(ChunkEnvelope.self, from: data) else {
            return .ignore
        }
        if let errMsg = envelope.error?.message, !errMsg.isEmpty {
            return .errorMessage(errMsg)
        }
        let text = envelope.choices?.first?.delta?.content
            ?? envelope.choices?.first?.message?.content
            ?? ""
        guard !text.isEmpty else {
            return .ignore
        }
        return .delta(text, model: envelope.model)
    }
}

// MARK: - Transport Protocol (Enables Offline / Deterministic Unit Testing)

public protocol ChatTransporting: Sendable {
    func streamReply(for request: ChatDispatchRequest) -> AsyncThrowingStream<ChatStreamDelta, Error>
    func probeDesktopHealth(baseURLString: String) async throws -> DesktopHealthStatus
}

public struct DesktopHealthStatus: Equatable, Sendable {
    public let reachable: Bool
    public let platform: String
    public let endpointDescription: String

    public init(reachable: Bool, platform: String, endpointDescription: String) {
        self.reachable = reachable
        self.platform = platform
        self.endpointDescription = endpointDescription
    }
}

// MARK: - Production Streaming Chat Client

public actor StreamingChatClient: ChatTransporting {
    private let session: URLSession
    private let secrets: SecretStoring
    private static let logger = Logger(subsystem: "ke.co.archai.companion", category: "ChatClient")

    public init(
        session: URLSession? = nil,
        secrets: SecretStoring = KeychainStore()
    ) {
        if let session {
            self.session = session
        } else {
            let config = URLSessionConfiguration.ephemeral
            config.timeoutIntervalForRequest = 60
            config.timeoutIntervalForResource = 180
            config.waitsForConnectivity = false
            config.httpShouldSetCookies = false
            config.urlCache = nil
            self.session = URLSession(configuration: config)
        }
        self.secrets = secrets
    }

    public nonisolated func streamReply(for request: ChatDispatchRequest) -> AsyncThrowingStream<ChatStreamDelta, Error> {
        AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    try await self.executeStream(request: request, continuation: continuation)
                    continuation.finish()
                } catch is CancellationError {
                    continuation.finish()
                } catch let urlErr as URLError where urlErr.code == .cancelled {
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in
                task.cancel()
            }
        }
    }

    private func executeStream(
        request: ChatDispatchRequest,
        continuation: AsyncThrowingStream<ChatStreamDelta, Error>.Continuation
    ) async throws {
        // Hard offline gate: zero URLRequests may ever be constructed in Offline-Only mode.
        switch request.mode {
        case .offlineOnly:
            throw ChatClientError.validation(.offlineModeActive)
        case .kiloOnline:
            try await streamKiloOnline(request: request, continuation: continuation)
        case .localDesktopLAN:
            try await streamLocalDesktop(request: request, continuation: continuation)
        }
    }

    private func readKiloKey() -> String? {
        if let store = secrets as? KeychainStore {
            return store.readKiloAPIKey()
        }
        return secrets.read(account: KeychainStore.kiloAPIKeyAccount)
            ?? secrets.read(account: KeychainStore.legacyProviderAPIKeyAccount)
    }

    private func streamKiloOnline(
        request: ChatDispatchRequest,
        continuation: AsyncThrowingStream<ChatStreamDelta, Error>.Continuation
    ) async throws {
        let endpointURL: URL
        do {
            endpointURL = try GatewayConfig.validatedKiloEndpointURL()
        } catch let err as GatewayValidationError {
            throw ChatClientError.validation(err)
        }

        guard let apiKey = readKiloKey(), !apiKey.isEmpty else {
            throw ChatClientError.validation(.missingAPIKey)
        }

        let candidates = GatewayConfig.kiloModels(for: request.tier, isNue: request.isNue)
        var lastError: Error = ChatClientError.emptyResponse

        for (index, modelID) in candidates.enumerated() {
            try Task.checkCancellation()
            var yieldedAny = false
            do {
                yieldedAny = try await performOpenAISSE(
                    url: endpointURL,
                    bearerToken: apiKey,
                    modelID: modelID,
                    systemPrompt: request.systemPrompt,
                    history: request.history,
                    maxTokens: request.tier == .lithos ? 8192 : 4096,
                    continuation: continuation
                )
                if yieldedAny {
                    continuation.yield(ChatStreamDelta(textDelta: "", modelName: modelID, isDone: true))
                    return
                }
            } catch let clientErr as ChatClientError {
                lastError = clientErr
                let shouldFallback: Bool
                switch clientErr {
                case .httpStatus(let code, _):
                    shouldFallback = !yieldedAny && (code == 404 || code == 429 || code == 502 || code == 503 || code == 504)
                case .emptyResponse:
                    shouldFallback = !yieldedAny
                default:
                    shouldFallback = false
                }
                if shouldFallback && index + 1 < candidates.count {
                    Self.logger.info("Kilo model \(modelID, privacy: .public) unavailable; trying next $0.00 fallback.")
                    continue
                }
                throw clientErr
            } catch {
                throw mapTransportError(error)
            }
        }
        throw lastError
    }

    private func streamLocalDesktop(
        request: ChatDispatchRequest,
        continuation: AsyncThrowingStream<ChatStreamDelta, Error>.Continuation
    ) async throws {
        let baseURL: URL
        do {
            baseURL = try GatewayConfig.validatedLocalDesktopBaseURL(from: request.localDesktopURLString)
        } catch let err as GatewayValidationError {
            throw ChatClientError.validation(err)
        }

        let token = secrets.read(account: KeychainStore.localDesktopTokenAccount)
        let openAIURL = baseURL.appending(path: "api/openai/v1/chat/completions")

        do {
            let yielded = try await performOpenAISSE(
                url: openAIURL,
                bearerToken: token,
                modelID: request.tier.desktopModelIdentifier,
                systemPrompt: request.systemPrompt,
                history: request.history,
                maxTokens: 4096,
                continuation: continuation
            )
            if yielded {
                continuation.yield(ChatStreamDelta(textDelta: "", modelName: request.tier.displayName, isDone: true))
                return
            }
        } catch let clientErr as ChatClientError {
            // Fall back to /api/chat JSON facade if the desktop server (e.g. macOS helper) does not expose SSE
            if case .httpStatus(let code, _) = clientErr, code == 404 || code == 405 {
                try await performLocalJSONFallback(
                    baseURL: baseURL,
                    bearerToken: token,
                    request: request,
                    continuation: continuation
                )
                return
            }
            throw clientErr
        } catch {
            throw mapTransportError(error)
        }
    }

    private struct OpenAIPayload: Encodable {
        struct Message: Encodable {
            let role: String
            let content: String
        }
        let model: String
        let messages: [Message]
        let stream: Bool
        let max_tokens: Int
    }

    private func performOpenAISSE(
        url: URL,
        bearerToken: String?,
        modelID: String,
        systemPrompt: String,
        history: [ChatTurnPayload],
        maxTokens: Int,
        continuation: AsyncThrowingStream<ChatStreamDelta, Error>.Continuation
    ) async throws -> Bool {
        var messages: [OpenAIPayload.Message] = [
            OpenAIPayload.Message(role: "system", content: systemPrompt)
        ]
        for turn in history {
            messages.append(OpenAIPayload.Message(role: turn.role, content: turn.content))
        }

        let payload = OpenAIPayload(
            model: modelID,
            messages: messages,
            stream: true,
            max_tokens: maxTokens
        )
        let bodyData = try JSONEncoder().encode(payload)

        var urlRequest = URLRequest(url: url)
        urlRequest.httpMethod = "POST"
        urlRequest.httpBody = bodyData
        urlRequest.setValue("application/json", forHTTPHeaderField: "Content-Type")
        urlRequest.setValue("text/event-stream, application/json", forHTTPHeaderField: "Accept")
        urlRequest.setValue("Arch-Nue-iOS/3.5.0", forHTTPHeaderField: "User-Agent")
        if let bearerToken, !bearerToken.isEmpty {
            urlRequest.setValue("Bearer \(bearerToken)", forHTTPHeaderField: "Authorization")
        }

        let (bytes, response): (URLSession.AsyncBytes, URLResponse)
        do {
            (bytes, response) = try await session.bytes(for: urlRequest)
        } catch {
            throw mapTransportError(error)
        }

        guard let http = response as? HTTPURLResponse else {
            throw ChatClientError.decodingFailed
        }

        guard (200..<300).contains(http.statusCode) else {
            var collected = ""
            for try await line in bytes.lines {
                collected.append(line)
                if collected.count > 240 { break }
            }
            Self.logger.error("HTTP \(http.statusCode) from chat endpoint: \(collected, privacy: .private)")
            throw ChatClientError.httpStatus(http.statusCode, nil)
        }

        let contentType = (http.value(forHTTPHeaderField: "Content-Type") ?? "").lowercased()
        if contentType.contains("application/json") && !contentType.contains("text/event-stream") {
            var rawBody = Data()
            for try await byte in bytes {
                try Task.checkCancellation()
                rawBody.append(byte)
                if rawBody.count > 2_000_000 { break }
            }
            if let text = extractNonStreamingContent(from: rawBody), !text.isEmpty {
                continuation.yield(ChatStreamDelta(textDelta: text, modelName: modelID, isDone: false))
                return true
            }
            throw ChatClientError.emptyResponse
        }

        var yielded = false
        for try await line in bytes.lines {
            try Task.checkCancellation()
            switch SSEParser.parse(line: line) {
            case .ignore:
                continue
            case .done:
                return yielded
            case .delta(let chunk, let model):
                yielded = true
                continuation.yield(ChatStreamDelta(textDelta: chunk, modelName: model ?? modelID, isDone: false))
            case .errorMessage(let msg):
                Self.logger.error("Gateway stream error: \(msg, privacy: .private)")
                throw ChatClientError.httpStatus(502, "Upstream provider stream interrupted.")
            }
        }
        return yielded
    }

    private func performLocalJSONFallback(
        baseURL: URL,
        bearerToken: String?,
        request: ChatDispatchRequest,
        continuation: AsyncThrowingStream<ChatStreamDelta, Error>.Continuation
    ) async throws {
        struct LocalRequest: Encodable {
            let message: String
            let model: String
        }
        struct LocalReply: Decodable {
            let reply: String?
            let response: String?
            let error: String?
        }

        let lastPrompt = request.history.last(where: { $0.role == "user" })?.content ?? ""
        let chatURL = baseURL.appending(path: "api/chat")
        var urlRequest = URLRequest(url: chatURL)
        urlRequest.httpMethod = "POST"
        urlRequest.httpBody = try JSONEncoder().encode(
            LocalRequest(message: lastPrompt, model: request.tier.desktopModelIdentifier)
        )
        urlRequest.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if let bearerToken, !bearerToken.isEmpty {
            urlRequest.setValue("Bearer \(bearerToken)", forHTTPHeaderField: "Authorization")
        }

        let (data, response): (Data, URLResponse)
        do {
            (data, response) = try await session.data(for: urlRequest)
        } catch {
            throw mapTransportError(error)
        }

        guard let http = response as? HTTPURLResponse else {
            throw ChatClientError.decodingFailed
        }
        guard (200..<300).contains(http.statusCode) else {
            throw ChatClientError.httpStatus(http.statusCode, nil)
        }
        guard let decoded = try? JSONDecoder().decode(LocalReply.self, from: data) else {
            throw ChatClientError.decodingFailed
        }
        let text = decoded.reply ?? decoded.response ?? ""
        guard !text.isEmpty else {
            throw ChatClientError.emptyResponse
        }
        continuation.yield(ChatStreamDelta(textDelta: text, modelName: request.tier.displayName, isDone: true))
    }

    private func extractNonStreamingContent(from data: Data) -> String? {
        struct Envelope: Decodable {
            struct Choice: Decodable {
                struct Message: Decodable { let content: String? }
                let message: Message?
            }
            let choices: [Choice]?
        }
        return (try? JSONDecoder().decode(Envelope.self, from: data))?.choices?.first?.message?.content
    }

    public func probeDesktopHealth(baseURLString: String) async throws -> DesktopHealthStatus {
        let baseURL: URL
        do {
            baseURL = try GatewayConfig.validatedLocalDesktopBaseURL(from: baseURLString)
        } catch let err as GatewayValidationError {
            throw ChatClientError.validation(err)
        }

        let healthURL = baseURL.appending(path: "health")
        var req = URLRequest(url: healthURL)
        req.httpMethod = "GET"
        req.timeoutInterval = 4.0
        if let token = secrets.read(account: KeychainStore.localDesktopTokenAccount), !token.isEmpty {
            req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }

        do {
            let (data, response) = try await session.data(for: req)
            guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
                let status = (response as? HTTPURLResponse)?.statusCode ?? -1
                throw ChatClientError.httpStatus(status, nil)
            }
            struct HealthDoc: Decodable {
                let platform: String?
            }
            let doc = try? JSONDecoder().decode(HealthDoc.self, from: data)
            return DesktopHealthStatus(
                reachable: true,
                platform: doc?.platform ?? "Arch Desktop",
                endpointDescription: baseURL.absoluteString
            )
        } catch let clientErr as ChatClientError {
            throw clientErr
        } catch {
            throw mapTransportError(error)
        }
    }

    private func mapTransportError(_ error: Error) -> ChatClientError {
        if error is CancellationError {
            return .cancelled
        }
        if let urlErr = error as? URLError {
            if urlErr.code == .cancelled { return .cancelled }
            return .transport(urlErr.code)
        }
        if let clientErr = error as? ChatClientError {
            return clientErr
        }
        Self.logger.error("Unexpected transport error: \(error.localizedDescription, privacy: .private)")
        return .transport(.unknown)
    }
}
