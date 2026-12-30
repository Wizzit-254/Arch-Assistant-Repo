import SwiftUI

/// Vector 8-blade Arch swirl mark matching Desktop Arch (`Arch/index.html` & `ArchSetup.png`).
/// Spins smoothly only while actively thinking/streaming; remains still when idle.
public struct ArchSwirlShape: Shape {
    public init() {}

    public func path(in rect: CGRect) -> Path {
        var path = Path()
        let center = CGPoint(x: rect.midX, y: rect.midY)
        let radius = min(rect.width, rect.height) * 0.48
        let bladeCount = 8

        for idx in 0..<bladeCount {
            let baseAngle = Double(idx) * (2.0 * .pi / Double(bladeCount))
            let innerRadius = radius * 0.14
            let outerRadius = radius * 0.96

            let start = CGPoint(
                x: center.x + CGFloat(cos(baseAngle)) * innerRadius,
                y: center.y + CGFloat(sin(baseAngle)) * innerRadius
            )
            let tip = CGPoint(
                x: center.x + CGFloat(cos(baseAngle + 0.58)) * outerRadius,
                y: center.y + CGFloat(sin(baseAngle + 0.58)) * outerRadius
            )
            let ctrlOuter1 = CGPoint(
                x: center.x + CGFloat(cos(baseAngle + 0.08)) * (radius * 0.58),
                y: center.y + CGFloat(sin(baseAngle + 0.08)) * (radius * 0.58)
            )
            let ctrlOuter2 = CGPoint(
                x: center.x + CGFloat(cos(baseAngle + 0.34)) * (radius * 0.98),
                y: center.y + CGFloat(sin(baseAngle + 0.34)) * (radius * 0.98)
            )
            let ctrlInner1 = CGPoint(
                x: center.x + CGFloat(cos(baseAngle + 0.72)) * (radius * 0.72),
                y: center.y + CGFloat(sin(baseAngle + 0.72)) * (radius * 0.72)
            )
            let ctrlInner2 = CGPoint(
                x: center.x + CGFloat(cos(baseAngle + 0.46)) * (radius * 0.36),
                y: center.y + CGFloat(sin(baseAngle + 0.46)) * (radius * 0.36)
            )
            let innerReturn = CGPoint(
                x: center.x + CGFloat(cos(baseAngle + 0.38)) * innerRadius,
                y: center.y + CGFloat(sin(baseAngle + 0.38)) * innerRadius
            )

            path.move(to: start)
            path.addCurve(to: tip, control1: ctrlOuter1, control2: ctrlOuter2)
            path.addCurve(to: innerReturn, control1: ctrlInner1, control2: ctrlInner2)
            path.closeSubpath()
        }
        return path
    }
}

public struct ArchLogoMark: View {
    public let size: CGFloat
    public let isSpinning: Bool
    public let tint: Color

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var angle: Double = 0

    public init(size: CGFloat = 28, isSpinning: Bool = false, tint: Color = .primary) {
        self.size = size
        self.isSpinning = isSpinning
        self.tint = tint
    }

    public var body: some View {
        ArchSwirlShape()
            .fill(tint)
            .frame(width: size, height: size)
            .rotationEffect(.degrees(isSpinning && !reduceMotion ? angle : 0))
            .accessibilityHidden(true)
            .task(id: isSpinning) {
                guard isSpinning && !reduceMotion else {
                    angle = 0
                    return
                }
                withAnimation(.linear(duration: 1.25).repeatForever(autoreverses: false)) {
                    angle = 360
                }
            }
    }
}

#Preview {
    HStack(spacing: 24) {
        ArchLogoMark(size: 40, isSpinning: false, tint: ArchPalette.dark.text)
        ArchLogoMark(size: 40, isSpinning: true, tint: ArchPalette.dark.accent)
    }
    .padding()
    .background(ArchPalette.dark.background)
}
