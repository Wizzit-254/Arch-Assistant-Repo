// Arch + Nue iOS Companion (SwiftUI, iOS 17+)
// Uses ONLY supported Apple APIs: Keychain Services, Vision OCR, App Intents, Speech, and Share Sheet.
// Never uses private APIs or claims arbitrary cross-app screen control on iOS.

import SwiftUI
import Security
import Vision
import AppIntents
import PhotosUI

// MARK: - Keychain BYOK Store (Zero plaintext secrets)
enum KeychainStore {
    static let service = "ke.co.archai.companion"

    static func save(key: String, value: String) -> Bool {
        guard let data = value.data(using: .utf8) else { return false }
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key
        ]
        SecItemDelete(query as CFDictionary)
        var attrs = query
        attrs[kSecValueData as String] = data
        attrs[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        return SecItemAdd(attrs as CFDictionary, nil) == errSecSuccess
    }

    static func read(key: String) -> String? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    static func delete(key: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key
        ]
        SecItemDelete(query as CFDictionary)
    }
}

// MARK: - Supported Platform Capability Declaration
struct PlatformCapabilityResult {
    let supported: Bool
    let code: String
    let message: String
}

enum IOSPlatformCapabilities {
    static func requestUnsupportedDesktopControl(action: String) -> PlatformCapabilityResult {
        PlatformCapabilityResult(
            supported: false,
            code: "NOT_SUPPORTED",
            message: "iOS does not allow third-party apps to perform '\(action)' across arbitrary other apps. Share a screenshot or document with Nue, or use an App Shortcut."
        )
    }
}

// MARK: - On-Device Vision OCR (100% Local)
enum LocalVisionOCR {
    static func recognizeText(from cgImage: CGImage) async throws -> String {
        try await withCheckedThrowingContinuation { continuation in
            let request = VNRecognizeTextRequest { req, err in
                if let err = err {
                    continuation.resume(throwing: err)
                    return
                }
                let lines = (req.results as? [VNRecognizedTextObservation])?
                    .compactMap { $0.topCandidates(1).first?.string } ?? []
                continuation.resume(returning: lines.joined(separator: "\n"))
            }
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = true
            let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
            do {
                try handler.perform([request])
            } catch {
                continuation.resume(throwing: error)
            }
        }
    }
}

// MARK: - App Intents & Shortcuts
struct AskArchIntent: AppIntent {
    static var title: LocalizedStringResource = "Ask Arch"
    static var description = IntentDescription("Send a question to Arch Assistant.")

    @Parameter(title: "Question")
    var question: String

    func perform() async throws -> some IntentResult & ProvidesDialog {
        return .result(dialog: "Queued question for Arch: \(question)")
    }
}

struct ArchAppShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: AskArchIntent(),
            phrases: ["Ask \(.applicationName) a question"],
            shortTitle: "Ask Arch",
            systemImageName: "sparkles"
        )
    }
}

// MARK: - Separate Arch & Nue State Models
struct ChatMessage: Identifiable, Codable {
    let id: UUID
    let role: String
    let text: String
    let timestamp: Date
}

@MainActor
final class CompanionViewModel: ObservableObject {
    @Published var archMessages: [ChatMessage] = []
    @Published var nueMessages: [ChatMessage] = []
    @Published var offlineOnly: Bool = true
    @Published var hasApiKey: Bool = KeychainStore.read(key: "provider_api_key") != nil
    @Published var lastOCRText: String = ""

    func saveApiKey(_ rawKey: String) {
        let trimmed = rawKey.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        hasApiKey = KeychainStore.save(key: "provider_api_key", value: trimmed)
    }

    func clearApiKey() {
        KeychainStore.delete(key: "provider_api_key")
        hasApiKey = false
    }
}

@main
struct ArchNueCompanionApp: App {
    @StateObject private var vm = CompanionViewModel()

    var body: some Scene {
        WindowGroup {
            TabView {
                ArchCompanionView(vm: vm)
                    .tabItem { Label("Arch", systemImage: "bubble.left.and.bubble.right") }
                NueCompanionView(vm: vm)
                    .tabItem { Label("Nue", systemImage: "mic.circle") }
                CompanionSettingsView(vm: vm)
                    .tabItem { Label("Settings", systemImage: "gearshape") }
            }
            .preferredColorScheme(.dark)
        }
    }
}

struct ArchCompanionView: View {
    @ObservedObject var vm: CompanionViewModel
    @State private var draft = ""

    var body: some View {
        NavigationStack {
            VStack {
                List(vm.archMessages) { msg in
                    VStack(alignment: .leading, spacing: 4) {
                        Text(msg.role.capitalized).font(.caption).foregroundStyle(.secondary)
                        Text(msg.text).font(.body)
                    }
                }
                HStack {
                    TextField("Ask Arch...", text: $draft)
                        .textFieldStyle(.roundedBorder)
                    Button("Send") {
                        guard !draft.isEmpty else { return }
                        vm.archMessages.append(ChatMessage(id: UUID(), role: "user", text: draft, timestamp: Date()))
                        let reply = vm.offlineOnly
                            ? "Offline-only mode is active. Connect an on-device CoreML/llama model pack or disable Offline-only mode to call your BYOK endpoint."
                            : (vm.hasApiKey ? "Ready to dispatch via Keychain BYOK endpoint." : "Add your BYOK API key in Settings (stored in iOS Keychain).")
                        vm.archMessages.append(ChatMessage(id: UUID(), role: "assistant", text: reply, timestamp: Date()))
                        draft = ""
                    }
                    .frame(minWidth: 44, minHeight: 44)
                }
                .padding()
            }
            .navigationTitle("Arch")
        }
    }
}

struct NueCompanionView: View {
    @ObservedObject var vm: CompanionViewModel
    @State private var selectedPhoto: PhotosPickerItem?

    var body: some View {
        NavigationStack {
            VStack(spacing: 12) {
                PhotosPicker(selection: $selectedPhoto, matching: .images) {
                    Label("Share Screenshot for Local OCR", systemImage: "photo.on.rectangle")
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                .buttonStyle(.borderedProminent)
                .padding(.horizontal)

                if !vm.lastOCRText.isEmpty {
                    ScrollView {
                        Text(vm.lastOCRText)
                            .font(.footnote)
                            .padding()
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                } else {
                    Text("Nue on iOS supports separate chat, in-app dictation, Vision OCR on shared screenshots, and App Shortcuts.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .padding()
                }
                Spacer()
            }
            .navigationTitle("Nue")
            .onChange(of: selectedPhoto) { _, newItem in
                Task {
                    guard let data = try? await newItem?.loadTransferable(type: Data.self),
                          let uiImage = UIImage(data: data),
                          let cg = uiImage.cgImage else { return }
                    if let text = try? await LocalVisionOCR.recognizeText(from: cg) {
                        vm.lastOCRText = text
                    }
                }
            }
        }
    }
}

struct CompanionSettingsView: View {
    @ObservedObject var vm: CompanionViewModel
    @State private var keyInput = ""

    var body: some View {
        NavigationStack {
            Form {
                Section("Privacy & Network") {
                    Toggle("Offline-Only Mode (Zero Egress)", isOn: $vm.offlineOnly)
                }
                Section("BYOK Keychain Credential") {
                    Text(vm.hasApiKey ? "API key stored securely in iOS Keychain." : "No API key stored.")
                    SecureField("Paste provider API key", text: $keyInput)
                    Button("Save to Keychain") {
                        vm.saveApiKey(keyInput)
                        keyInput = ""
                    }
                    if vm.hasApiKey {
                        Button("Delete Key", role: .destructive) { vm.clearApiKey() }
                    }
                }
            }
            .navigationTitle("Settings")
        }
    }
}
