import SwiftUI

@main
struct NueStandaloneApp: App {
    @Environment(\.scenePhase) private var scenePhase
    @State private var store: CompanionStore

    init() {
        let isUITest = ProcessInfo.processInfo.arguments.contains("-ui-test")
        _store = State(initialValue: CompanionStore(isUITestMode: isUITest))
    }

    var body: some Scene {
        WindowGroup {
            TabView {
                NueView()
                    .tabItem { Label("Nue", systemImage: "mic.circle") }

                SettingsView()
                    .tabItem { Label("Settings", systemImage: "gearshape") }
            }
            .environment(store)
            .preferredColorScheme(store.themePreference.preferredSwiftUIScheme)
            .tint(NuePalette.micActiveCoral)
            .task {
                if !ProcessInfo.processInfo.arguments.contains("-ui-test") {
                    await store.hydrate()
                }
            }
            .onChange(of: scenePhase) { _, newPhase in
                if newPhase == .background {
                    store.handleBackgroundTransition()
                }
            }
        }
    }
}
