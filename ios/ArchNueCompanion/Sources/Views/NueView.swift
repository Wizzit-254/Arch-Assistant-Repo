import SwiftUI
import PhotosUI
#if canImport(UIKit)
import UIKit
#endif

public struct NueView: View {
    @Environment(CompanionStore.self) private var store
    @Environment(\.colorScheme) private var colorScheme

    @State private var draft = ""
    @State private var selectedPhoto: PhotosPickerItem?

    public init() {}

    private var palette: ArchPalette {
        ArchPalette.resolved(for: colorScheme)
    }

    public var body: some View {
        NavigationStack {
            ZStack {
                palette.background.ignoresSafeArea()

                VStack(spacing: 0) {
                    NuePillView(
                        visualState: store.nueVisualState,
                        liveTranscript: store.voiceEngine.liveTranscript,
                        isListening: store.voiceEngine.isListening,
                        isSpeaking: store.voiceEngine.isSpeaking,
                        selectedPhoto: $selectedPhoto,
                        onTapMic: {
                            Task { await store.toggleNueVoiceAsk() }
                        },
                        onTapDictate: {
                            Task {
                                await store.toggleNueDictation { transcript in
                                    draft = transcript
                                }
                            }
                        },
                        onTapStop: {
                            store.stopNueActivity()
                        }
                    )
                    .padding(.top, 10)
                    .padding(.bottom, 8)

                    if !store.lastOCRText.isEmpty {
                        NueOCRPreviewCard(
                            ocrText: store.lastOCRText,
                            onAskAboutOCR: {
                                store.sendNueMessage(
                                    draft.isEmpty ? "Explain what is shown in this screenshot." : draft,
                                    includeLastOCR: true
                                )
                                draft = ""
                            },
                            onCopyOCR: {
                                #if canImport(UIKit)
                                UIPasteboard.general.string = store.lastOCRText
                                #endif
                            },
                            onClearOCR: {
                                store.lastOCRText = ""
                            }
                        )
                        .padding(.horizontal, 14)
                        .padding(.bottom, 8)
                    }

                    if store.nueMessages.isEmpty {
                        NueEmptyWorkspaceView(
                            onDeviceSpeechReady: store.voiceEngine.onDeviceAvailable,
                            palette: palette
                        )
                    } else {
                        NueMessageListView(
                            messages: store.nueMessages,
                            isSpeaking: store.voiceEngine.isSpeaking,
                            onSpeak: { text in
                                if store.voiceEngine.isSpeaking {
                                    store.voiceEngine.stopSpeaking()
                                } else {
                                    store.speakNueMessage(text)
                                }
                            }
                        )
                    }

                    NueComposerBar(
                        draft: $draft,
                        hasOCRContext: !store.lastOCRText.isEmpty,
                        onSend: {
                            let text = draft
                            draft = ""
                            #if canImport(UIKit)
                            UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
                            #endif
                            store.sendNueMessage(text, includeLastOCR: !store.lastOCRText.isEmpty)
                        }
                    )
                }
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    Text("Nue")
                        .font(.headline.weight(.semibold))
                        .foregroundStyle(palette.text)
                }
                ToolbarItem(placement: .topBarTrailing) {
                    if !store.nueMessages.isEmpty {
                        Button("Clear") {
                            store.clearNueHistory()
                        }
                        .font(.subheadline)
                        .foregroundStyle(palette.textDim)
                        .accessibilityIdentifier("nue.clearButton")
                    }
                }
            }
            .onChange(of: store.voiceEngine.isSpeaking) { _, speaking in
                if !speaking && store.nueVisualState == .speaking {
                    store.nueVisualState = .idle
                }
            }
            .onChange(of: selectedPhoto) { _, newItem in
                guard let newItem else { return }
                Task {
                    if let data = try? await newItem.loadTransferable(type: Data.self) {
                        await store.scanScreenshotForNue(data)
                    }
                    selectedPhoto = nil
                }
            }
        }
    }
}

// MARK: - Narrow Subviews

private struct NueOCRPreviewCard: View {
    let ocrText: String
    let onAskAboutOCR: () -> Void
    let onCopyOCR: () -> Void
    let onClearOCR: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("On-Device Vision OCR", systemImage: "doc.text.viewfinder")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(NuePalette.micActiveCoral)
                Spacer()
                Button(action: onCopyOCR) {
                    Image(systemName: "doc.on.doc")
                        .font(.caption)
                        .foregroundStyle(ArchPalette.dark.textDim)
                }
                .accessibilityLabel("Copy OCR text")

                Button(action: onClearOCR) {
                    Image(systemName: "xmark.circle.fill")
                        .font(.caption)
                        .foregroundStyle(ArchPalette.dark.textFaint)
                }
                .accessibilityLabel("Clear OCR preview")
            }

            ScrollView {
                Text(ocrText)
                    .font(.footnote)
                    .foregroundStyle(NuePalette.eyeWhite)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .textSelection(.enabled)
            }
            .frame(maxHeight: 96)

            Button(action: onAskAboutOCR) {
                Label("Ask Nue about this screenshot", systemImage: "sparkles")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.white)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 8)
                    .background(NuePalette.micActiveCoral)
                    .clipShape(.rect(cornerRadius: 10))
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("nue.askOCRButton")
        }
        .padding(12)
        .background(NuePalette.assistantCard)
        .overlay(
            RoundedRectangle(cornerRadius: 14)
                .stroke(NuePalette.cardBorder, lineWidth: 1)
        )
        .clipShape(.rect(cornerRadius: 14))
    }
}

private struct NueEmptyWorkspaceView: View {
    let onDeviceSpeechReady: Bool
    let palette: ArchPalette

    var body: some View {
        ScrollView {
            VStack(spacing: 12) {
                Spacer(minLength: 20)

                Text("Voice, dictation & local Vision OCR")
                    .font(.headline)
                    .foregroundStyle(palette.text)

                Text("Tap the microphone to speak, use Dictate for on-device text entry, or share a screenshot for private Apple Vision OCR.")
                    .font(.footnote)
                    .foregroundStyle(palette.textDim)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 24)

                HStack(spacing: 8) {
                    Label("Vision OCR · Local", systemImage: "eye")
                    Label(
                        onDeviceSpeechReady ? "Speech · On-Device" : "Speech · iOS",
                        systemImage: "waveform"
                    )
                }
                .font(.caption2.weight(.medium))
                .foregroundStyle(palette.textDim)
                .padding(.top, 4)

                Spacer(minLength: 20)
            }
            .frame(maxWidth: .infinity)
        }
    }
}

private struct NueMessageListView: View {
    let messages: [ChatMessage]
    let isSpeaking: Bool
    let onSpeak: (String) -> Void

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 10) {
                    ForEach(messages) { message in
                        NueMessageCard(
                            message: message,
                            isSpeaking: isSpeaking,
                            onSpeak: { onSpeak(message.text) }
                        )
                        .id(message.id)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: messages.last?.text) { _, _ in
                if let lastID = messages.last?.id {
                    withAnimation(.easeOut(duration: 0.16)) {
                        proxy.scrollTo(lastID, anchor: .bottom)
                    }
                }
            }
        }
    }
}

private struct NueMessageCard: View {
    let message: ChatMessage
    let isSpeaking: Bool
    let onSpeak: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(message.role == .user ? "You" : "Nue")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(message.role == .user ? ArchPalette.dark.textDim : NuePalette.micActiveCoral)
                Spacer()
                if message.role == .assistant && !message.text.isEmpty {
                    Button(action: onSpeak) {
                        Label(isSpeaking ? "Stop" : "Narrate", systemImage: isSpeaking ? "speaker.slash.fill" : "speaker.wave.2.fill")
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(NuePalette.eyeWhite)
                    }
                    .buttonStyle(.plain)

                    Button {
                        #if canImport(UIKit)
                        UIPasteboard.general.string = message.text
                        #endif
                    } label: {
                        Image(systemName: "doc.on.doc")
                            .font(.caption2)
                            .foregroundStyle(ArchPalette.dark.textDim)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Copy Nue reply")
                }
            }

            if let ocr = message.attachmentOCRText, !ocr.isEmpty {
                Label("Includes screenshot OCR (\(ocr.count) chars)", systemImage: "doc.text.viewfinder")
                    .font(.caption2)
                    .foregroundStyle(NuePalette.dictateActiveTeal)
            }

            Text(message.text.isEmpty ? "..." : message.text)
                .font(.subheadline)
                .foregroundStyle(message.isError ? NuePalette.stopRed : NuePalette.eyeWhite)
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(12)
        .background(message.role == .user ? NuePalette.userCard : NuePalette.assistantCard)
        .overlay(
            RoundedRectangle(cornerRadius: 13)
                .stroke(NuePalette.cardBorder, lineWidth: 1)
        )
        .clipShape(.rect(cornerRadius: 13))
    }
}

private struct NueComposerBar: View {
    @Binding var draft: String
    let hasOCRContext: Bool
    let onSend: () -> Void

    private var canSend: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || hasOCRContext
    }

    var body: some View {
        HStack(spacing: 10) {
            TextField("Message or dictate to Nue...", text: $draft)
                .font(.subheadline)
                .foregroundStyle(NuePalette.eyeWhite)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(NuePalette.userCard)
                .overlay(
                    Capsule().stroke(NuePalette.cardBorder, lineWidth: 1)
                )
                .clipShape(Capsule())
                .submitLabel(.send)
                .onSubmit {
                    if canSend { onSend() }
                }
                .accessibilityIdentifier("nue.composerField")

            Button(action: onSend) {
                Image(systemName: "arrow.up")
                    .font(.subheadline.weight(.bold))
                    .foregroundStyle(.black)
                    .frame(width: 34, height: 34)
                    .background(canSend ? NuePalette.eyeWhite : ArchPalette.dark.panel3)
                    .clipShape(Circle())
            }
            .disabled(!canSend)
            .accessibilityLabel("Send to Nue")
            .accessibilityIdentifier("nue.sendButton")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }
}

#Preview {
    NueView()
        .environment(CompanionStore(isUITestMode: true))
        .preferredColorScheme(.dark)
}
