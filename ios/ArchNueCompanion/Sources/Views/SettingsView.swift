import SwiftUI

public struct SettingsView: View {
    @Environment(CompanionStore.self) private var store

    @State private var kiloKeyInput = ""
    @State private var desktopTokenInput = ""
    @State private var showingClearConfirmation = false

    public init() {}

    public var body: some View {
        @Bindable var bindableStore = store

        NavigationStack {
            Form {
                Section {
                    Picker("Connection Mode", selection: $bindableStore.connectionMode) {
                        ForEach(ConnectionMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                    .accessibilityIdentifier("settings.connectionModePicker")

                    Text(store.connectionMode.summary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } header: {
                    Text("Privacy & Network")
                }

                Section {
                    HStack {
                        Label(
                            store.hasKiloAPIKey ? "API key stored in Keychain" : "No API key stored",
                            systemImage: store.hasKiloAPIKey ? "checkmark.shield.fill" : "key"
                        )
                        .foregroundStyle(store.hasKiloAPIKey ? .green : .secondary)
                        .accessibilityIdentifier("settings.keychainStatusLabel")
                    }

                    SecureField("Paste Kilo Gateway API key", text: $kiloKeyInput)
                        .textContentType(.password)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                        .accessibilityIdentifier("settings.apiKeyField")

                    Button("Save API Key to Keychain") {
                        store.saveKiloAPIKey(kiloKeyInput)
                        kiloKeyInput = ""
                    }
                    .disabled(kiloKeyInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .accessibilityIdentifier("settings.saveKeyButton")

                    if store.hasKiloAPIKey {
                        Button("Delete Stored API Key", role: .destructive) {
                            store.deleteKiloAPIKey()
                        }
                        .accessibilityIdentifier("settings.deleteKeyButton")
                    }

                    if let feedback = store.keychainFeedback {
                        Text(feedback)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                } header: {
                    Text("Online Gateway (Keychain BYOK)")
                } footer: {
                    Text("Stored with kSecAttrAccessibleWhenUnlockedThisDeviceOnly. Never written to UserDefaults, backups, or logs.")
                }

                Section {
                    TextField("http://192.168.1.10:9332", text: $bindableStore.localDesktopURL)
                        .keyboardType(.URL)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                        .accessibilityIdentifier("settings.desktopURLField")

                    SecureField("Optional desktop bearer token", text: $desktopTokenInput)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)

                    HStack {
                        Button("Save Desktop Token") {
                            store.saveLocalDesktopToken(desktopTokenInput)
                            desktopTokenInput = ""
                        }
                        .disabled(desktopTokenInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)

                        if store.hasLocalDesktopToken {
                            Spacer()
                            Button("Clear Token", role: .destructive) {
                                store.deleteLocalDesktopToken()
                            }
                        }
                    }

                    Button {
                        Task { await store.checkDesktopHealth() }
                    } label: {
                        HStack {
                            Text("Test Local Arch Desktop Connection")
                            Spacer()
                            if store.isCheckingDesktopHealth {
                                ProgressView().controlSize(.small)
                            }
                        }
                    }
                    .disabled(store.isOfflineOnly || store.isCheckingDesktopHealth)
                    .accessibilityIdentifier("settings.testDesktopButton")

                    Button {
                        if store.discovery.isScanning {
                            store.discovery.stopScanning()
                        } else {
                            store.discovery.startScanning(offlineOnly: store.isOfflineOnly)
                        }
                    } label: {
                        Label(
                            store.discovery.isScanning ? "Stop Wi-Fi Discovery" : "Scan Wi-Fi for Arch Desktop",
                            systemImage: "bonjour"
                        )
                    }
                    .disabled(store.isOfflineOnly)

                    ForEach(store.discovery.hosts) { host in
                        Button {
                            store.localDesktopURL = host.suggestedURL
                        } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(host.displayName).font(.subheadline)
                                Text(host.suggestedURL).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                    }

                    if let health = store.desktopHealth {
                        Label("Connected to \(health.platform)", systemImage: "checkmark.circle.fill")
                            .font(.caption)
                            .foregroundStyle(.green)
                    } else if let error = store.desktopHealthError {
                        Text(error)
                            .font(.caption)
                            .foregroundStyle(.red)
                    }
                } header: {
                    Text("Local Arch Desktop (Wi-Fi LAN)")
                } footer: {
                    Text("Restricted strictly to private Wi-Fi IPs, .local Bonjour names, or loopback. Public HTTP addresses are rejected.")
                }

                Section("Appearance & Nue Voice") {
                    Picker("Theme", selection: $bindableStore.themePreference) {
                        ForEach(AppThemePreference.allCases) { pref in
                            Text(pref.title).tag(pref)
                        }
                    }

                    Toggle("Auto-Narrate Nue Replies", isOn: $bindableStore.nueAutoSpeak)

                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            Text("Nue Narration Speed")
                            Spacer()
                            Text("\(store.nueVoiceRate.formatted(.number.precision(.fractionLength(2))))x")
                                .foregroundStyle(.secondary)
                        }
                        Slider(value: $bindableStore.nueVoiceRate, in: 0.85...1.35, step: 0.05)
                    }
                }

                Section("iOS Platform Capabilities") {
                    ForEach(IOSPlatformCapabilities.supportedCapabilities, id: \.self) { capability in
                        Label(capability, systemImage: "checkmark.circle")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    Text(IOSPlatformCapabilities.requestUnsupportedDesktopControl(action: "cross-app screen control").message)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }

                Section("Data & About") {
                    if let url = URL(string: AnswerPolicy.officialWebsiteURL) {
                        Link(destination: url) {
                            Label("Official Website (arch-ai.co.ke)", systemImage: "safari")
                        }
                    }

                    Button("Clear Local Chat History", role: .destructive) {
                        showingClearConfirmation = true
                    }
                    .accessibilityIdentifier("settings.clearHistoryButton")
                }
            }
            .navigationTitle("Settings")
            .confirmationDialog(
                "Clear all local Arch and Nue chats?",
                isPresented: $showingClearConfirmation,
                titleVisibility: .visible
            ) {
                Button("Clear All Chats", role: .destructive) {
                    Task { await store.clearAllLocalData() }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("This deletes local conversation history on this device. Your Keychain API key is preserved.")
            }
        }
    }
}

#Preview {
    SettingsView()
        .environment(CompanionStore(isUITestMode: true))
        .preferredColorScheme(.dark)
}
