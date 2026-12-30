import SwiftUI

extension View {
    /// 浮动面板 / 悬浮窗外层 Liquid Glass 容器（仅作用于浮层外壳，不在内部堆叠多层玻璃）。
    @ViewBuilder
    public func miGlassPanel(
        cornerRadius: CGFloat = 22,
        tint: Color? = nil
    ) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let glass = tint.map { Glass.regular.tint($0) } ?? Glass.regular
            self
                .glassEffect(glass, in: .rect(cornerRadius: cornerRadius))
                .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
        } else {
            self
                .background(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill(.regularMaterial)
                        .overlay(
                            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                                .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.75)
                        )
                )
                .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
        }
        #else
        self
            .background(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(.regularMaterial)
                    .overlay(
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.75)
                    )
            )
            .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
        #endif
    }

    /// 控件层按钮样式（macOS 26+ 使用原生 `.glass` / `.glassProminent`，低版本回退为 `.bordered`）。
    @ViewBuilder
    public func miGlassControlButton(prominent: Bool = false, tint: Color? = nil) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            if prominent {
                if let tint {
                    self.buttonStyle(.glassProminent).tint(tint)
                } else {
                    self.buttonStyle(.glassProminent)
                }
            } else {
                if let tint {
                    self.buttonStyle(.glass).tint(tint)
                } else {
                    self.buttonStyle(.glass)
                }
            }
        } else {
            fallbackBorderedButton(prominent: prominent, tint: tint)
        }
        #else
        fallbackBorderedButton(prominent: prominent, tint: tint)
        #endif
    }

    /// 内容层轻量分隔/选中底色，遵循 HIG 不在玻璃容器内部重复叠加玻璃。
    @ViewBuilder
    public func miSurfaceRow(cornerRadius: CGFloat = 10, highlighted: Bool = false) -> some View {
        self.background(
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(highlighted ? Color.accentColor.opacity(0.12) : Color.primary.opacity(0.045))
        )
    }

    @ViewBuilder
    private func fallbackBorderedButton(prominent: Bool, tint: Color?) -> some View {
        if prominent {
            if let tint {
                self.buttonStyle(.borderedProminent).tint(tint)
            } else {
                self.buttonStyle(.borderedProminent)
            }
        } else {
            if let tint {
                self.buttonStyle(.bordered).tint(tint)
            } else {
                self.buttonStyle(.bordered)
            }
        }
    }
}
