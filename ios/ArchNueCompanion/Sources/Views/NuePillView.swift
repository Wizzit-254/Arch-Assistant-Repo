import SwiftUI
import PhotosUI

/// Faithful iOS recreation of Nue's iconic black Dynamic Island floating pill
/// with expressive white eyes and circular Mic / Dictate / OCR / Stop controls.
public struct NuePillView: View {
    public let visualState: NueVisualState
    public let liveTranscript: String
    public let isListening: Bool
    public let isSpeaking: Bool
    @Binding public var selectedPhoto: PhotosPickerItem?
    public let onTapMic: () -> Void
    public let onTapDictate: () -> Void
    public let onTapStop: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isBlinking = false
    @State private var pulseActive = false

    public init(
        visualState: NueVisualState,
        liveTranscript: String,
        isListening: Bool,
        isSpeaking: Bool,
        selectedPhoto: Binding<PhotosPickerItem?>,
        onTapMic: @escaping () -> Void,
        onTapDictate: @escaping () -> Void,
        onTapStop: @escaping () -> Void
    ) {
        self.visualState = visualState
        self.liveTranscript = liveTranscript
        self.isListening = isListening
        self.isSpeaking = isSpeaking
        self._selectedPhoto = selectedPhoto
        self.onTapMic = onTapMic
        self.onTapDictate = onTapDictate
        self.onTapStop = onTapStop
    }

    private var rimColor: Color {
        switch visualState {
        case .listening: return NuePalette.micActiveCoral
        case .dictating: return NuePalette.dictateActiveTeal
        case .speaking: return NuePalette.micActiveCoral.opacity(0.85)
        case .error: return NuePalette.stopRed
        default: return NuePalette.pillBorder
        }
    }

    public var body: some View {
        VStack(spacing: 10) {
            HStack(spacing: 14) {
                NueMascotEyesView(
                    visualState: visualState,
                    isBlinking: isBlinking,
                    pulseActive: pulseActive
                )
                .frame(width: 68, height: 34)
                .accessibilityHidden(true)

                HStack(spacing: 8) {
                    Button(action: onTapMic) {
                        Image(systemName: visualState == .listening ? "waveform" : "mic.fill")
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.white)
                            .frame(width: 34, height: 34)
                            .background(visualState == .listening ? NuePalette.micActiveCoral : NuePalette.iconButtonFill)
                            .overlay(Circle().stroke(NuePalette.pillBorder, lineWidth: 1))
                            .clipShape(Circle())
                    }
                    .accessibilityLabel(visualState == .listening ? "Finish voice question" : "Ask Nue by voice")
                    .accessibilityIdentifier("nue.micButton")

                    Button(action: onTapDictate) {
                        Image(systemName: "text.bubble.fill")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.white)
                            .frame(width: 34, height: 34)
                            .background(visualState == .dictating ? NuePalette.dictateActiveTeal : NuePalette.iconButtonFill)
                            .overlay(Circle().stroke(NuePalette.pillBorder, lineWidth: 1))
                            .clipShape(Circle())
                    }
                    .accessibilityLabel(visualState == .dictating ? "Stop dictation" : "Dictate text on-device")
                    .accessibilityIdentifier("nue.dictateButton")

                    PhotosPicker(selection: $selectedPhoto, matching: .images) {
                        Image(systemName: "viewfinder")
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.white)
                            .frame(width: 34, height: 34)
                            .background(NuePalette.iconButtonFill)
                            .overlay(Circle().stroke(NuePalette.pillBorder, lineWidth: 1))
                            .clipShape(Circle())
                    }
                    .accessibilityLabel("Share screenshot for local Vision OCR")
                    .accessibilityIdentifier("nue.ocrPhotoButton")

                    if visualState.isBusy || isListening || isSpeaking {
                        Button(action: onTapStop) {
                            Text("Stop")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 12)
                                .frame(height: 34)
                                .background(NuePalette.stopRed)
                                .clipShape(Capsule())
                        }
                        .accessibilityLabel("Stop Nue audio or request")
                        .accessibilityIdentifier("nue.stopButton")
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(NuePalette.pillBackground)
            .overlay(
                Capsule()
                    .stroke(rimColor, lineWidth: visualState.isBusy ? 1.5 : 1)
            )
            .clipShape(Capsule())
            .shadow(color: Color.black.opacity(0.45), radius: 14, y: 6)
            .accessibilityIdentifier("nue.floatingPill")

            Text(liveTranscript.isEmpty ? visualState.statusText : "\"\(liveTranscript)\"")
                .font(.caption)
                .foregroundStyle(
                    visualState == .listening || visualState == .dictating
                        ? NuePalette.eyeWhite
                        : ArchPalette.dark.textDim
                )
                .lineLimit(2)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 20)
                .accessibilityIdentifier("nue.statusLabel")
        }
        .task {
            guard !reduceMotion else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(4.2))
                guard !Task.isCancelled else { break }
                withAnimation(.easeInOut(duration: 0.08)) { isBlinking = true }
                try? await Task.sleep(for: .milliseconds(110))
                withAnimation(.easeInOut(duration: 0.10)) { isBlinking = false }
            }
        }
        .task(id: visualState) {
            guard !reduceMotion, visualState.isBusy else {
                pulseActive = false
                return
            }
            while !Task.isCancelled {
                withAnimation(.easeInOut(duration: 0.55)) { pulseActive.toggle() }
                try? await Task.sleep(for: .milliseconds(550))
            }
        }
    }
}

private struct NueMascotEyesView: View {
    let visualState: NueVisualState
    let isBlinking: Bool
    let pulseActive: Bool

    private var eyeHeight: CGFloat {
        if isBlinking { return 2.5 }
        switch visualState {
        case .listening, .dictating:
            return pulseActive ? 19 : 15
        case .speaking:
            return pulseActive ? 18 : 13
        case .thinking, .scanningOCR:
            return 14
        case .idle, .error:
            return 17
        }
    }

    private var eyeOffsetX: CGFloat {
        switch visualState {
        case .thinking, .scanningOCR:
            return pulseActive ? 3.5 : -3.5
        default:
            return 0
        }
    }

    private var eyeColor: Color {
        switch visualState {
        case .dictating:
            return Color(red: 196 / 255, green: 245 / 255, blue: 238 / 255)
        default:
            return NuePalette.eyeWhite
        }
    }

    var body: some View {
        HStack(spacing: 11) {
            Capsule()
                .fill(eyeColor)
                .frame(width: 9, height: eyeHeight)
            Capsule()
                .fill(eyeColor)
                .frame(width: 9, height: eyeHeight)
        }
        .offset(x: eyeOffsetX)
        .animation(.easeInOut(duration: 0.2), value: eyeHeight)
        .animation(.easeInOut(duration: 0.4), value: eyeOffsetX)
    }
}

private struct NuePillPreviewHost: View {
    @State private var photo: PhotosPickerItem?

    var body: some View {
        VStack(spacing: 24) {
            NuePillView(
                visualState: .idle,
                liveTranscript: "",
                isListening: false,
                isSpeaking: false,
                selectedPhoto: $photo,
                onTapMic: {},
                onTapDictate: {},
                onTapStop: {}
            )
            NuePillView(
                visualState: .listening,
                liveTranscript: "What does this Python error mean?",
                isListening: true,
                isSpeaking: false,
                selectedPhoto: $photo,
                onTapMic: {},
                onTapDictate: {},
                onTapStop: {}
            )
        }
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ArchPalette.dark.background)
    }
}

#Preview {
    NuePillPreviewHost()
}
