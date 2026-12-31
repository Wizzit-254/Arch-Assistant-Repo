import SwiftUI
import PhotosUI
#if canImport(UIKit)
import UIKit
#endif

public struct ArchView: View {
    @Environment(CompanionStore.self) private var store
    @Environment(\.colorScheme) private var colorScheme

    @State private var draft: String = ""
    @State private var showingHistorySheet = false
    @State private var showingSkillsSheet = false
    @State private var showingTierPicker = false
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
                    if let banner = store.archBannerError {
                        ArchErrorBanner(message: banner, palette: palette) {
                            store.archBannerError = nil
                        }
                    }

                    if store.activeArchSession.messages.isEmpty {
                        ArchEmptyStateView(
                            palette: palette,
                            connectionMode: store.connectionMode,
                            enabledSkillCount: store.enabledSkills.count,
                            onSelectPrompt: { prompt in
                                draft = prompt
                            }
                        )
                    } else {
                        ArchMessageListView(
                            messages: store.activeArchSession.messages,
                            isStreaming: store.isCurrentArchSessionStreaming,
                            palette: palette
                        )
                    }

                    ArchComposerBar(
                        draft: $draft,
                        selectedPhoto: $selectedPhoto,
                        selectedTier: store.selectedTier,
                        isStreaming: store.isCurrentArchSessionStreaming,
                        isRunningOCR: store.isRunningArchOCR,
                        pendingOCRText: store.pendingArchOCRText,
                        enabledSkillCount: store.enabledSkills.count,
                        palette: palette,
                        onOpenTierPicker: { showingTierPicker = true },
                        onOpenSkills: { showingSkillsSheet = true },
                        onClearOCR: { store.pendingArchOCRText = nil },
                        onSend: submitDraft,
                        onStop: { store.stopArchStreaming() }
                    )
                }
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button {
                        showingHistorySheet = true
                    } label: {
                        Image(systemName: "sidebar.left")
                            .foregroundStyle(palette.textDim)
                    }
                    .accessibilityLabel("Chat history")
                    .accessibilityIdentifier("arch.historyButton")
                }

                ToolbarItem(placement: .principal) {
                    HStack(spacing: 8) {
                        ArchLogoMark(size: 20, isSpinning: false, tint: palette.text)
                        Text("Arch")
                            .font(.headline.weight(.semibold))
                            .foregroundStyle(palette.text)
                    }
                    .accessibilityElement(children: .combine)
                }

                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        store.createNewArchChat()
                    } label: {
                        Image(systemName: "square.and.pencil")
                            .foregroundStyle(palette.text)
                    }
                    .accessibilityLabel("New chat")
                    .accessibilityIdentifier("arch.newChatButton")
                }
            }
            .sheet(isPresented: $showingHistorySheet) {
                ArchHistorySheet(palette: palette)
                    .environment(store)
                    .presentationDetents([.medium, .large])
            }
            .sheet(isPresented: $showingSkillsSheet) {
                ArchSkillsSheet(palette: palette)
                    .environment(store)
                    .presentationDetents([.medium])
            }
            .sheet(isPresented: $showingTierPicker) {
                ArchTierSheet(palette: palette)
                    .environment(store)
                    .presentationDetents([.medium])
            }
            .onChange(of: selectedPhoto) { _, newItem in
                guard let newItem else { return }
                Task {
                    if let data = try? await newItem.loadTransferable(type: Data.self) {
                        await store.attachImageForArchOCR(data)
                    }
                    selectedPhoto = nil
                }
            }
        }
    }

    private func submitDraft() {
        let text = draft
        draft = ""
        #if canImport(UIKit)
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        #endif
        store.sendArchMessage(text)
    }
}

// MARK: - Narrow Subviews (SwiftUI Invalidation Boundaries)

private struct ArchEmptyStateView: View {
    let palette: ArchPalette
    let connectionMode: ConnectionMode
    let enabledSkillCount: Int
    let onSelectPrompt: (String) -> Void

    private let starterPrompts: [String] = [
        "Explain integration by parts step by step",
        "Check my Python loop for edge cases",
        "Summarize cellular respiration clearly"
    ]

    var body: some View {
        ScrollView {
            VStack(spacing: 18) {
                Spacer(minLength: 44)

                ArchLogoMark(size: 46, isSpinning: false, tint: palette.textDim.opacity(0.65))

                Text("What are we studying today?")
                    .font(.title2.weight(.semibold))
                    .foregroundStyle(palette.text)
                    .multilineTextAlignment(.center)
                    .accessibilityIdentifier("arch.emptyHeadline")

                HStack(spacing: 8) {
                    Label(connectionMode.shortLabel, systemImage: connectionMode == .offlineOnly ? "lock.shield" : "network")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(palette.textDim)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(palette.panel2)
                        .clipShape(Capsule())

                    if enabledSkillCount > 0 {
                        Label("\(enabledSkillCount) Skill\(enabledSkillCount == 1 ? "" : "s")", systemImage: "brain")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(palette.accent)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(palette.panel2)
                            .clipShape(Capsule())
                    }
                }

                VStack(spacing: 8) {
                    ForEach(starterPrompts, id: \.self) { prompt in
                        Button {
                            onSelectPrompt(prompt)
                        } label: {
                            HStack {
                                Text(prompt)
                                    .font(.subheadline)
                                    .foregroundStyle(palette.textDim)
                                    .multilineTextAlignment(.leading)
                                Spacer()
                                Image(systemName: "arrow.up.right")
                                    .font(.caption)
                                    .foregroundStyle(palette.textFaint)
                            }
                            .padding(.horizontal, 14)
                            .padding(.vertical, 11)
                            .background(palette.panel)
                            .overlay(
                                RoundedRectangle(cornerRadius: 12)
                                    .stroke(palette.border, lineWidth: 1)
                            )
                            .clipShape(.rect(cornerRadius: 12))
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.top, 8)
                .padding(.horizontal, 20)

                Spacer(minLength: 24)
            }
            .frame(maxWidth: .infinity)
        }
    }
}

private struct ArchMessageListView: View {
    let messages: [ChatMessage]
    let isStreaming: Bool
    let palette: ArchPalette

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    ForEach(messages) { message in
                        ArchMessageRow(
                            message: message,
                            isActiveThinking: isStreaming && message.id == messages.last?.id && message.role == .assistant,
                            palette: palette
                        )
                        .id(message.id)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: messages.last?.text) { _, _ in
                if let lastID = messages.last?.id {
                    withAnimation(.easeOut(duration: 0.18)) {
                        proxy.scrollTo(lastID, anchor: .bottom)
                    }
                }
            }
        }
    }
}

private struct ArchMessageRow: View {
    let message: ChatMessage
    let isActiveThinking: Bool
    let palette: ArchPalette

    var body: some View {
        VStack(alignment: message.role == .user ? .trailing : .leading, spacing: 6) {
            if message.role == .user {
                HStack {
                    Spacer(minLength: 36)
                    VStack(alignment: .leading, spacing: 6) {
                        if let ocr = message.attachmentOCRText, !ocr.isEmpty {
                            Label("Attached Vision OCR (\(ocr.count) chars)", systemImage: "doc.text.viewfinder")
                                .font(.caption2.weight(.medium))
                                .foregroundStyle(palette.accent)
                        }
                        Text(message.text)
                            .font(.body)
                            .foregroundStyle(palette.text)
                            .textSelection(.enabled)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .background(palette.panel2)
                    .overlay(
                        RoundedRectangle(cornerRadius: 16)
                            .stroke(palette.border, lineWidth: 1)
                    )
                    .clipShape(.rect(cornerRadius: 16))
                }
            } else {
                VStack(alignment: .leading, spacing: 8) {
                    // Per Arch desktop rule: show spinning orb + "Arch" label ONLY while thinking;
                    // hide them once the reply completes!
                    if isActiveThinking {
                        HStack(spacing: 8) {
                            ArchLogoMark(size: 18, isSpinning: true, tint: palette.accent)
                            Text("Arch")
                                .font(.caption.weight(.semibold))
                                .foregroundStyle(palette.textDim)
                        }
                    }

                    if !message.text.isEmpty {
                        Text(message.text)
                            .font(.body)
                            .foregroundStyle(message.isError ? palette.danger : palette.text)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }

                    if !isActiveThinking && !message.text.isEmpty {
                        HStack(spacing: 12) {
                            if let modelLabel = message.modelLabel {
                                Text(modelLabel)
                                    .font(.caption2)
                                    .foregroundStyle(palette.textFaint)
                            }
                            Spacer()
                            Button {
                                #if canImport(UIKit)
                                UIPasteboard.general.string = message.text
                                #endif
                            } label: {
                                Label("Copy", systemImage: "doc.on.doc")
                                    .font(.caption2)
                                    .foregroundStyle(palette.textDim)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("Copy reply")
                        }
                        .padding(.top, 2)
                    }
                }
                .padding(.vertical, 4)
            }
        }
        .frame(maxWidth: .infinity, alignment: message.role == .user ? .trailing : .leading)
    }
}

private struct ArchComposerBar: View {
    @Binding var draft: String
    @Binding var selectedPhoto: PhotosPickerItem?
    let selectedTier: ModelTier
    let isStreaming: Bool
    let isRunningOCR: Bool
    let pendingOCRText: String?
    let enabledSkillCount: Int
    let palette: ArchPalette
    let onOpenTierPicker: () -> Void
    let onOpenSkills: () -> Void
    let onClearOCR: () -> Void
    let onSend: () -> Void
    let onStop: () -> Void

    private var canSend: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || pendingOCRText != nil
    }

    var body: some View {
        VStack(spacing: 8) {
            if let ocr = pendingOCRText {
                HStack(spacing: 8) {
                    Image(systemName: "doc.text.viewfinder")
                        .foregroundStyle(palette.accent)
                    Text("Vision OCR attached (\(ocr.count) chars)")
                        .font(.caption)
                        .foregroundStyle(palette.textDim)
                        .lineLimit(1)
                    Spacer()
                    Button(action: onClearOCR) {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(palette.textFaint)
                    }
                    .accessibilityLabel("Remove attached image text")
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(palette.panel2)
                .clipShape(.rect(cornerRadius: 10))
            }

            VStack(spacing: 10) {
                TextField("Ask Arch anything...", text: $draft, axis: .vertical)
                    .lineLimit(1...5)
                    .font(.body)
                    .foregroundStyle(palette.text)
                    .tint(palette.accent)
                    .accessibilityIdentifier("arch.composerField")

                HStack(spacing: 10) {
                    PhotosPicker(selection: $selectedPhoto, matching: .images) {
                        Group {
                            if isRunningOCR {
                                ProgressView()
                                    .controlSize(.small)
                            } else {
                                Image(systemName: "plus")
                                    .font(.subheadline.weight(.medium))
                            }
                        }
                        .foregroundStyle(palette.textDim)
                        .frame(width: 32, height: 32)
                        .background(palette.panel2)
                        .clipShape(Circle())
                    }
                    .accessibilityLabel("Attach screenshot for on-device OCR")
                    .accessibilityIdentifier("arch.attachPhotoButton")

                    Button(action: onOpenTierPicker) {
                        HStack(spacing: 5) {
                            Text(selectedTier.displayName)
                                .font(.caption.weight(.semibold))
                            Image(systemName: "chevron.down")
                                .font(.caption2.weight(.semibold))
                        }
                        .foregroundStyle(palette.text)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(palette.panel2)
                        .overlay(Capsule().stroke(palette.border, lineWidth: 1))
                        .clipShape(Capsule())
                    }
                    .accessibilityLabel("Select model tier \(selectedTier.displayName)")
                    .accessibilityIdentifier("arch.tierPickerButton")

                    Button(action: onOpenSkills) {
                        HStack(spacing: 4) {
                            Image(systemName: "brain")
                                .font(.caption)
                            if enabledSkillCount > 0 {
                                Text("\(enabledSkillCount)")
                                    .font(.caption2.weight(.bold))
                            }
                        }
                        .foregroundStyle(enabledSkillCount > 0 ? palette.accent : palette.textDim)
                        .frame(minWidth: 32, minHeight: 32)
                        .padding(.horizontal, enabledSkillCount > 0 ? 8 : 0)
                        .background(palette.panel2)
                        .clipShape(Capsule())
                    }
                    .accessibilityLabel("Learning skills")
                    .accessibilityIdentifier("arch.skillsButton")

                    Spacer()

                    if isStreaming {
                        Button(action: onStop) {
                            Image(systemName: "stop.fill")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(.white)
                                .frame(width: 34, height: 34)
                                .background(palette.danger)
                                .clipShape(Circle())
                        }
                        .accessibilityLabel("Stop generating")
                        .accessibilityIdentifier("arch.stopButton")
                    } else {
                        Button(action: onSend) {
                            Image(systemName: "arrow.up")
                                .font(.subheadline.weight(.bold))
                                .foregroundStyle(canSend ? palette.background : palette.textFaint)
                                .frame(width: 34, height: 34)
                                .background(canSend ? palette.text : palette.panel3)
                                .clipShape(Circle())
                        }
                        .disabled(!canSend)
                        .accessibilityLabel("Send message")
                        .accessibilityIdentifier("arch.sendButton")
                    }
                }
            }
            .padding(12)
            .background(palette.panel)
            .overlay(
                RoundedRectangle(cornerRadius: 20)
                    .stroke(palette.border, lineWidth: 1)
            )
            .clipShape(.rect(cornerRadius: 20))
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 10)
        .padding(.top, 6)
    }
}

private struct ArchErrorBanner: View {
    let message: String
    let palette: ArchPalette
    let onDismiss: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(palette.danger)
            Text(message)
                .font(.caption)
                .foregroundStyle(palette.text)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button(action: onDismiss) {
                Image(systemName: "xmark")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(palette.textDim)
            }
            .accessibilityLabel("Dismiss notice")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(palette.panel2)
        .overlay(Divider(), alignment: .bottom)
    }
}

// MARK: - Model Tier, Learning Skills & History Sheets

private struct ArchTierSheet: View {
    @Environment(CompanionStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let palette: ArchPalette

    var body: some View {
        NavigationStack {
            List {
                ForEach(ModelTier.allCases) { tier in
                    Button {
                        store.selectedTier = tier
                        dismiss()
                    } label: {
                        HStack(alignment: .top, spacing: 12) {
                            VStack(alignment: .leading, spacing: 4) {
                                HStack(spacing: 8) {
                                    Text(tier.displayName)
                                        .font(.headline)
                                        .foregroundStyle(palette.text)
                                    Text(tier.badgeText)
                                        .font(.caption2.weight(.semibold))
                                        .foregroundStyle(palette.textDim)
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(palette.panel3)
                                        .clipShape(.rect(cornerRadius: 4))
                                }
                                Text(tier.subtitle)
                                    .font(.caption)
                                    .foregroundStyle(palette.textDim)
                            }
                            Spacer()
                            if store.selectedTier == tier {
                                Image(systemName: "checkmark")
                                    .font(.subheadline.weight(.semibold))
                                    .foregroundStyle(palette.accent)
                            }
                        }
                        .padding(.vertical, 4)
                    }
                    .accessibilityIdentifier("arch.tier.\(tier.rawValue)")
                }
            }
            .navigationTitle("Model Tier")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

private struct ArchSkillsSheet: View {
    @Environment(CompanionStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let palette: ArchPalette

    var body: some View {
        NavigationStack {
            List {
                Section("Learning & Pedagogy Skills") {
                    ForEach(LearningSkill.allCases) { skill in
                        Toggle(
                            isOn: Binding(
                                get: { store.enabledSkills.contains(skill) },
                                set: { _ in store.toggleSkill(skill) }
                            )
                        ) {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(skill.name)
                                    .font(.subheadline.weight(.semibold))
                                Text(skill.shortDescription)
                                    .font(.caption)
                                    .foregroundStyle(palette.textDim)
                            }
                        }
                        .tint(palette.accent)
                    }
                }
            }
            .navigationTitle("Learning Skills")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

private struct ArchHistorySheet: View {
    @Environment(CompanionStore.self) private var store
    @Environment(\.dismiss) private var dismiss
    let palette: ArchPalette

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Button {
                        store.createNewArchChat()
                        dismiss()
                    } label: {
                        Label("New chat", systemImage: "plus")
                            .font(.subheadline.weight(.semibold))
                    }
                }

                Section("History") {
                    ForEach(store.activeArchSessions) { session in
                        Button {
                            store.selectArchSession(session.id)
                            dismiss()
                        } label: {
                            HStack {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(session.title)
                                        .font(.subheadline.weight(session.id == store.activeArchSessionID ? .semibold : .regular))
                                        .lineLimit(1)
                                    Text("\(session.tier.displayName) · \(session.messages.count) messages")
                                        .font(.caption2)
                                        .foregroundStyle(palette.textDim)
                                }
                                Spacer()
                                if store.streamingSessionIDs.contains(session.id) {
                                    ProgressView().controlSize(.small)
                                }
                            }
                        }
                        .swipeActions(edge: .trailing) {
                            Button("Delete", role: .destructive) {
                                store.deleteArchSession(session.id)
                            }
                            Button("Archive") {
                                store.archiveArchSession(session.id)
                            }
                            .tint(.gray)
                        }
                    }
                }

                if !store.archivedArchSessions.isEmpty {
                    Section("Archived") {
                        ForEach(store.archivedArchSessions) { session in
                            HStack {
                                Text(session.title)
                                    .font(.subheadline)
                                    .foregroundStyle(palette.textDim)
                                    .lineLimit(1)
                                Spacer()
                                Button("Restore") {
                                    store.restoreArchSession(session.id)
                                    dismiss()
                                }
                                .font(.caption)
                            }
                        }
                    }
                }
            }
            .navigationTitle("Arch Chats")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

#Preview {
    ArchView()
        .environment(CompanionStore(isUITestMode: true))
        .preferredColorScheme(.dark)
}
