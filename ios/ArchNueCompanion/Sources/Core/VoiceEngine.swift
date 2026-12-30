import Foundation
import AVFoundation
import Speech
import Observation
import os

public enum VoiceEngineError: Error, LocalizedError, Equatable, Sendable {
    case microphonePermissionDenied
    case speechPermissionDenied
    case recognizerUnavailable
    case offlineRecognitionUnavailable
    case audioSessionFailed

    public var errorDescription: String? {
        switch self {
        case .microphonePermissionDenied:
            return "Microphone access is disabled. Enable it in iOS Settings to speak with Nue."
        case .speechPermissionDenied:
            return "Speech recognition permission is disabled. Enable it in iOS Settings for dictation."
        case .recognizerUnavailable:
            return "Speech recognizer is currently unavailable for your locale."
        case .offlineRecognitionUnavailable:
            return "On-device speech recognition is unavailable for this locale. Offline-Only mode refuses to send microphone audio to cloud servers."
        case .audioSessionFailed:
            return "Could not configure the iOS audio session."
        }
    }
}

/// Manages foreground iOS speech recognition (strictly on-device in Offline-Only mode) and
/// natural ~155 WPM `AVSpeechSynthesizer` narration with immediate barge-in interruption.
@MainActor
@Observable
public final class VoiceEngine {
    public private(set) var isListening: Bool = false
    public private(set) var isSpeaking: Bool = false
    public private(set) var liveTranscript: String = ""
    public private(set) var onDeviceAvailable: Bool = false
    public var speechRateMultiplier: Double = 1.15

    @ObservationIgnored private let audioEngine = AVAudioEngine()
    @ObservationIgnored private let synthesizer = AVSpeechSynthesizer()
    @ObservationIgnored private var recognitionRequest: SFSpeechAudioBufferRecognitionRequest?
    @ObservationIgnored private var recognitionTask: SFSpeechRecognitionTask?
    @ObservationIgnored private var speechRecognizer: SFSpeechRecognizer?
    @ObservationIgnored private var delegateProxy: SpeechDelegateProxy?
    @ObservationIgnored private var interruptionTask: Task<Void, Never>?
    @ObservationIgnored private let logger = Logger(subsystem: "ke.co.archai.companion", category: "VoiceEngine")

    public init() {
        let recognizer = SFSpeechRecognizer(locale: Locale.current) ?? SFSpeechRecognizer(locale: Locale(identifier: "en-US"))
        self.speechRecognizer = recognizer
        self.onDeviceAvailable = recognizer?.supportsOnDeviceRecognition ?? false

        let proxy = SpeechDelegateProxy { [weak self] speaking in
            Task { @MainActor [weak self] in
                self?.isSpeaking = speaking
            }
        }
        self.delegateProxy = proxy
        self.synthesizer.delegate = proxy

        #if os(iOS)
        self.interruptionTask = Self.makeInterruptionObserver { [weak self] in
            Task { @MainActor [weak self] in
                self?.stopAllAudio()
            }
        }
        #endif
    }

    deinit {
        interruptionTask?.cancel()
    }

    public func requestPermissions() async -> Result<Void, VoiceEngineError> {
        let micGranted = await AVAudioApplication.requestRecordPermission()
        guard micGranted else {
            return .failure(.microphonePermissionDenied)
        }
        let speechStatus = await withCheckedContinuation { continuation in
            SFSpeechRecognizer.requestAuthorization { status in
                continuation.resume(returning: status)
            }
        }
        guard speechStatus == .authorized else {
            return .failure(.speechPermissionDenied)
        }
        return .success(())
    }

    public func startListening(
        offlineOnly: Bool,
        onTranscriptUpdate: @escaping @MainActor (String) -> Void
    ) async throws {
        // Immediate barge-in: silence any ongoing TTS narration the moment the user starts speaking.
        stopSpeaking()
        stopListening()

        let permissionResult = await requestPermissions()
        if case .failure(let error) = permissionResult {
            throw error
        }

        guard let recognizer = speechRecognizer, recognizer.isAvailable else {
            throw VoiceEngineError.recognizerUnavailable
        }

        // Strict zero-egress guarantee: NEVER configure audio or allow cloud speech fallback in Offline-Only mode.
        if offlineOnly && !recognizer.supportsOnDeviceRecognition {
            throw VoiceEngineError.offlineRecognitionUnavailable
        }

        #if os(iOS)
        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.playAndRecord, mode: .measurement, options: [.duckOthers, .defaultToSpeaker])
            try session.setActive(true, options: .notifyOthersOnDeactivation)
        } catch {
            logger.error("Failed to configure recording audio session: \(error.localizedDescription, privacy: .private)")
            throw VoiceEngineError.audioSessionFailed
        }
        #endif

        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.requiresOnDeviceRecognition = offlineOnly || recognizer.supportsOnDeviceRecognition
        self.recognitionRequest = request
        self.liveTranscript = ""

        let inputNode = audioEngine.inputNode
        let format = inputNode.outputFormat(forBus: 0)
        Self.installAudioTap(on: inputNode, format: format, request: request)

        audioEngine.prepare()
        do {
            try audioEngine.start()
        } catch {
            inputNode.removeTap(onBus: 0)
            self.recognitionRequest = nil
            logger.error("AVAudioEngine failed to start: \(error.localizedDescription, privacy: .private)")
            throw VoiceEngineError.audioSessionFailed
        }

        isListening = true
        recognitionTask = Self.startRecognitionTask(recognizer: recognizer, request: request) { [weak self] text, isFinal, hasError in
            Task { @MainActor [weak self] in
                guard let self else { return }
                if let text, !text.isEmpty {
                    self.liveTranscript = text
                    onTranscriptUpdate(text)
                }
                if isFinal || hasError {
                    self.stopListening()
                }
            }
        }
    }

    public func stopListening() {
        if audioEngine.isRunning {
            audioEngine.stop()
            audioEngine.inputNode.removeTap(onBus: 0)
        }
        recognitionRequest?.endAudio()
        recognitionRequest = nil
        recognitionTask?.cancel()
        recognitionTask = nil
        isListening = false
    }

    public func speak(_ text: String) {
        let cleaned = ResponseSanitizer.sanitize(text)
        guard !cleaned.isEmpty else { return }

        stopSpeaking()
        #if os(iOS)
        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.playback, mode: .spokenAudio, options: [.duckOthers])
            try session.setActive(true)
        } catch {
            logger.error("Failed to configure playback audio session: \(error.localizedDescription, privacy: .private)")
        }
        #endif

        let utterance = AVSpeechUtterance(string: cleaned)
        let baseRate = Float(AVSpeechUtteranceDefaultSpeechRate) * Float(speechRateMultiplier)
        utterance.rate = min(max(baseRate, AVSpeechUtteranceMinimumSpeechRate), AVSpeechUtteranceMaximumSpeechRate)
        utterance.pitchMultiplier = 1.0
        utterance.postUtteranceDelay = 0.05
        utterance.voice = preferredVoice()
        isSpeaking = true
        synthesizer.speak(utterance)
    }

    public func stopSpeaking() {
        if synthesizer.isSpeaking {
            synthesizer.stopSpeaking(at: .immediate)
        }
        isSpeaking = false
    }

    public func stopAllAudio() {
        stopListening()
        stopSpeaking()
        #if os(iOS)
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        #endif
    }

    private func preferredVoice() -> AVSpeechSynthesisVoice? {
        let language = Locale.current.language.languageCode?.identifier ?? "en"
        let voices = AVSpeechSynthesisVoice.speechVoices()
        if let enhanced = voices.first(where: { $0.language.hasPrefix(language) && $0.quality == .enhanced }) {
            return enhanced
        }
        return AVSpeechSynthesisVoice(language: Locale.current.identifier)
            ?? AVSpeechSynthesisVoice(language: "en-US")
    }

    // MARK: - Nonisolated Audio & Speech Callback Bridges (Swift 6 / Xcode 16 Safe)

    /// Installs the CoreAudio tap outside `@MainActor` so the realtime audio render thread
    /// never triggers `_dispatch_assert_queue_fail` (`SIGTRAP`) under complete concurrency.
    nonisolated private static func installAudioTap(
        on inputNode: AVAudioInputNode,
        format: AVAudioFormat,
        request: SFSpeechAudioBufferRecognitionRequest
    ) {
        inputNode.removeTap(onBus: 0)
        inputNode.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in
            request.append(buffer)
        }
    }

    /// Starts the `SFSpeechRecognizer` callback outside `@MainActor` and forwards only `Sendable` primitives.
    nonisolated private static func startRecognitionTask(
        recognizer: SFSpeechRecognizer,
        request: SFSpeechAudioBufferRecognitionRequest,
        onEvent: @escaping @Sendable (String?, Bool, Bool) -> Void
    ) -> SFSpeechRecognitionTask {
        recognizer.recognitionTask(with: request) { result, error in
            let text = result?.bestTranscription.formattedString
            let isFinal = result?.isFinal ?? false
            let hasError = error != nil
            onEvent(text, isFinal, hasError)
        }
    }

    #if os(iOS)
    /// Observes `AVAudioSession.interruptionNotification` off `@MainActor` so non-`Sendable`
    /// `Notification` values never cross actor isolation boundaries.
    nonisolated private static func makeInterruptionObserver(
        onInterruptionBegan: @escaping @Sendable () -> Void
    ) -> Task<Void, Never> {
        Task {
            for await notification in NotificationCenter.default.notifications(
                named: AVAudioSession.interruptionNotification
            ) {
                if Task.isCancelled { break }
                guard let typeValue = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
                      let type = AVAudioSession.InterruptionType(rawValue: typeValue),
                      type == .began else {
                    continue
                }
                onInterruptionBegan()
            }
        }
    }
    #endif
}

/// Bridges `AVSpeechSynthesizerDelegate` callbacks safely with strict Sendable closure forwarding.
private final class SpeechDelegateProxy: NSObject, AVSpeechSynthesizerDelegate {
    private let onSpeakingChanged: @Sendable (Bool) -> Void

    init(onSpeakingChanged: @escaping @Sendable (Bool) -> Void) {
        self.onSpeakingChanged = onSpeakingChanged
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didStart utterance: AVSpeechUtterance) {
        onSpeakingChanged(true)
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        onSpeakingChanged(false)
    }

    func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        onSpeakingChanged(false)
    }
}
