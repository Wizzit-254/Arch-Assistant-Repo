import SwiftUI

public enum CompanionTab: String, Hashable {
    case arch
    case nue
    case settings
}

@main
struct ArchNueCompanionApp: App {
    @Environment(\.scenePhase) private var scenePhase
    @State private var store: CompanionStore
    @State private var selectedTab: CompanionTab

    init() {
        let args = ProcessInfo.processInfo.arguments
        let isUITest = args.contains("-ui-test")
        _store = State(initialValue: CompanionStore(isUITestMode: isUITest))

        var initialTab: CompanionTab = .arch
        if let tabFlagIndex = args.firstIndex(of: "-tab"),
           tabFlagIndex + 1 < args.count,
           let parsed = CompanionTab(rawValue: args[tabFlagIndex + 1].lowercased()) {
            initialTab = parsed
        }
        _selectedTab = State(initialValue: initialTab)
    }

    var body: some Scene {
        WindowGroup {
            TabView(selection: $selectedTab) {
                ArchView()
                    .tabItem { Label("Arch", systemImage: "bubble.left.and.bubble.right") }
                    .tag(CompanionTab.arch)

                NueView()
                    .tabItem { Label("Nue", systemImage: "mic.circle") }
                    .tag(CompanionTab.nue)

                SettingsView()
                    .tabItem { Label("Settings", systemImage: "gearshape") }
                    .tag(CompanionTab.settings)
            }
            .environment(store)
            .preferredColorScheme(store.themePreference.preferredSwiftUIScheme)
            .tint(ArchPalette.dark.accent)
            .task {
                if !ProcessInfo.processInfo.arguments.contains("-ui-test") {
                    await store.hydrate()
                }
            }
            .onChange(of: scenePhase) { _, newPhase in
                switch newPhase {
                case .active:
                    Task { await store.consumePendingShortcutIfNeeded() }
                case .background:
                    store.handleBackgroundTransition()
                default:
                    break
                }
            }
        }
    }
}
