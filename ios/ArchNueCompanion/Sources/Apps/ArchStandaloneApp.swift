import SwiftUI

@main
struct ArchStandaloneApp: App {
    @Environment(\.scenePhase) private var scenePhase
    @State private var store: CompanionStore

    init() {
        let isUITest = ProcessInfo.processInfo.arguments.contains("-ui-test")
        _store = State(initialValue: CompanionStore(isUITestMode: isUITest))
    }

    var body: some Scene {
        WindowGroup {
            TabView {
                ArchView()
                    .tabItem { Label("Arch", systemImage: "bubble.left.and.bubble.right") }

                SettingsView()
                    .tabItem { Label("Settings", systemImage: "gearshape") }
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
