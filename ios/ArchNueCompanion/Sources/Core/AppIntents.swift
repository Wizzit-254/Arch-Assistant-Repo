import Foundation
import AppIntents

public struct AskArchIntent: AppIntent {
    public static let title: LocalizedStringResource = "Ask Arch"
    public static let description = IntentDescription("Send a study or coding question to Arch Assistant.")
    public static let openAppWhenRun: Bool = true

    @Parameter(title: "Question")
    public var question: String

    public init() {}

    public init(question: String) {
        self.question = question
    }

    public func perform() async throws -> some IntentResult & ProvidesDialog {
        let trimmed = question.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return .result(dialog: "Ask Arch anything when the app opens.")
        }
        let store = ChatPersistenceStore()
        await store.enqueueShortcutPrompt(trimmed)
        return .result(dialog: "Opening Arch with your question.")
    }
}

public struct DictateToNueIntent: AppIntent {
    public static let title: LocalizedStringResource = "Dictate to Nue"
    public static let description = IntentDescription("Open Nue for on-device voice dictation or screenshot OCR.")
    public static let openAppWhenRun: Bool = true

    public init() {}

    public func perform() async throws -> some IntentResult & ProvidesDialog {
        return .result(dialog: "Opening Nue voice companion.")
    }
}

public struct ArchAppShortcuts: AppShortcutsProvider {
    public static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: AskArchIntent(),
            phrases: [
                "Ask \(.applicationName) a question",
                "Study with \(.applicationName)"
            ],
            shortTitle: "Ask Arch",
            systemImageName: "sparkles"
        )
        AppShortcut(
            intent: DictateToNueIntent(),
            phrases: [
                "Talk to Nue in \(.applicationName)",
                "Dictate with \(.applicationName)"
            ],
            shortTitle: "Dictate to Nue",
            systemImageName: "mic.circle"
        )
    }
}
