import SwiftUI

extension View {
    @ViewBuilder
    public func miGlassCard(cornerRadius: CGFloat = 10, fillOpacity: Double = 0.04) -> some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            self.glassEffect(.regular, in: shape)
        } else {
            self.background(Color.primary.opacity(fillOpacity), in: shape)
        }
        #else
        self.background(Color.primary.opacity(fillOpacity), in: shape)
        #endif
    }

    @ViewBuilder
    public func miGlassCapsule(fillOpacity: Double = 0.06) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            self.glassEffect(.regular, in: Capsule())
        } else {
            self.background(Color.primary.opacity(fillOpacity), in: Capsule())
        }
        #else
        self.background(Color.primary.opacity(fillOpacity), in: Capsule())
        #endif
    }

    @ViewBuilder
    public func miGlassPanel(cornerRadius: CGFloat = 16) -> some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            self.glassEffect(.regular, in: shape)
        } else {
            self
                .background(.ultraThinMaterial, in: shape)
                .overlay(shape.stroke(Color.primary.opacity(0.12), lineWidth: 1))
        }
        #else
        self
            .background(.ultraThinMaterial, in: shape)
            .overlay(shape.stroke(Color.primary.opacity(0.12), lineWidth: 1))
        #endif
    }
}
