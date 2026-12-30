import SwiftUI

/// Exact visual palette matching Desktop Arch (`Arch/index.html`) and Desktop Nue (`src/nue_app/ui.py`).
public struct ArchPalette: Equatable, Sendable {
    public let background: Color
    public let panel: Color
    public let panel2: Color
    public let panel3: Color
    public let border: Color
    public let borderSoft: Color
    public let text: Color
    public let textDim: Color
    public let textFaint: Color
    public let accent: Color
    public let danger: Color

    public static let dark = ArchPalette(
        background: Color(red: 10 / 255, green: 10 / 255, blue: 12 / 255),      // #0a0a0c
        panel: Color(red: 19 / 255, green: 19 / 255, blue: 22 / 255),           // #131316
        panel2: Color(red: 26 / 255, green: 26 / 255, blue: 30 / 255),          // #1a1a1e
        panel3: Color(red: 32 / 255, green: 32 / 255, blue: 36 / 255),          // #202024
        border: Color(red: 35 / 255, green: 35 / 255, blue: 40 / 255),          // #232328
        borderSoft: Color(red: 28 / 255, green: 28 / 255, blue: 32 / 255),      // #1c1c20
        text: Color(red: 242 / 255, green: 241 / 255, blue: 238 / 255),         // #f2f1ee
        textDim: Color(red: 141 / 255, green: 141 / 255, blue: 150 / 255),      // #8d8d96
        textFaint: Color(red: 87 / 255, green: 87 / 255, blue: 95 / 255),       // #57575f
        accent: Color(red: 142 / 255, green: 162 / 255, blue: 255 / 255),       // #8ea2ff
        danger: Color(red: 224 / 255, green: 113 / 255, blue: 95 / 255)         // #e0715f
    )

    public static let light = ArchPalette(
        background: Color(red: 247 / 255, green: 246 / 255, blue: 243 / 255),   // #f7f6f3
        panel: Color.white,                                                      // #ffffff
        panel2: Color(red: 240 / 255, green: 239 / 255, blue: 233 / 255),       // #f0efe9
        panel3: Color(red: 232 / 255, green: 230 / 255, blue: 222 / 255),       // #e8e6de
        border: Color(red: 228 / 255, green: 226 / 255, blue: 218 / 255),       // #e4e2da
        borderSoft: Color(red: 235 / 255, green: 233 / 255, blue: 226 / 255),   // #ebe9e2
        text: Color(red: 35 / 255, green: 35 / 255, blue: 32 / 255),            // #232320
        textDim: Color(red: 107 / 255, green: 106 / 255, blue: 99 / 255),       // #6b6a63
        textFaint: Color(red: 163 / 255, green: 161 / 255, blue: 153 / 255),    // #a3a199
        accent: Color(red: 91 / 255, green: 110 / 255, blue: 232 / 255),        // #5b6ee8
        danger: Color(red: 200 / 255, green: 90 / 255, blue: 72 / 255)          // #c85a48
    )

    public static func resolved(for colorScheme: ColorScheme) -> ArchPalette {
        colorScheme == .light ? .light : .dark
    }
}

/// Exact visual palette matching Desktop Nue's floating Dynamic Island pill (`src/nue_app/ui.py`).
public enum NuePalette {
    public static let pillBackground = Color.black                                              // #000000
    public static let pillBorder = Color(red: 38 / 255, green: 38 / 255, blue: 46 / 255)        // #26262E
    public static let eyeWhite = Color(red: 244 / 255, green: 241 / 255, blue: 236 / 255)       // #F4F1EC
    public static let micActiveCoral = Color(red: 224 / 255, green: 122 / 255, blue: 95 / 255)  // #E07A5F
    public static let dictateActiveTeal = Color(red: 42 / 255, green: 157 / 255, blue: 143 / 255) // #2A9D8F
    public static let stopRed = Color(red: 217 / 255, green: 72 / 255, blue: 72 / 255)          // #D94848
    public static let userCard = Color(red: 24 / 255, green: 24 / 255, blue: 29 / 255)          // #18181D
    public static let assistantCard = Color(red: 18 / 255, green: 18 / 255, blue: 22 / 255)     // #121216
    public static let cardBorder = Color(red: 34 / 255, green: 34 / 255, blue: 41 / 255)        // #222229
    public static let iconButtonFill = Color(red: 22 / 255, green: 22 / 255, blue: 26 / 255)    // #16161A
}

public extension AppThemePreference {
    var preferredSwiftUIScheme: ColorScheme? {
        switch self {
        case .dark: return .dark
        case .light: return .light
        case .system: return nil
        }
    }
}
