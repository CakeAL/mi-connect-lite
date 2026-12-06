import SwiftUI

/// Liquid Glass 融合容器：在 macOS 26+ 使用原生 `GlassEffectContainer`，低版本回退为普通透传布局。
public struct MiGlassContainer<Content: View>: View {
    private let spacing: CGFloat
    private let content: Content

    public init(spacing: CGFloat = 10, @ViewBuilder content: () -> Content) {
        self.spacing = spacing
        self.content = content()
    }

    public var body: some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            GlassEffectContainer(spacing: spacing) {
                content
            }
        } else {
            content
        }
        #else
        content
        #endif
    }
}

/// Liquid Glass 胶囊分段选项卡条目。
public struct MiGlassTabItem<Tab: Hashable>: Identifiable {
    public let tab: Tab
    public let title: String
    public let symbol: String

    public var id: Tab { tab }

    public init(tab: Tab, title: String, symbol: String) {
        self.tab = tab
        self.title = title
        self.symbol = symbol
    }
}

/// 原生 Liquid Glass 胶囊分段选项卡（macOS 26+ 具备 `.glassEffectID` 液态形变过渡）。
public struct MiGlassSegmentedTabs<Tab: Hashable>: View {
    private let items: [MiGlassTabItem<Tab>]
    @Binding private var selection: Tab
    @Namespace private var glassNamespace

    public init(items: [MiGlassTabItem<Tab>], selection: Binding<Tab>) {
        self.items = items
        self._selection = selection
    }

    public var body: some View {
        MiGlassContainer(spacing: 4) {
            HStack(spacing: 4) {
                ForEach(items) { item in
                    let isSelected = selection == item.tab
                    Button {
                        withAnimation(.spring(response: 0.28, dampingFraction: 0.82)) {
                            selection = item.tab
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: item.symbol)
                                .font(.system(size: 11, weight: isSelected ? .semibold : .medium))
                            Text(item.title)
                                .font(.system(size: 12, weight: isSelected ? .semibold : .medium))
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 6)
                        .padding(.horizontal, 6)
                        .foregroundStyle(isSelected ? Color.primary : Color.secondary)
                        .contentShape(Capsule())
                        .modifier(
                            MiSelectedTabGlassModifier(
                                isSelected: isSelected,
                                namespace: glassNamespace
                            )
                        )
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(4)
            .miGlassCapsule(fillOpacity: 0.05)
        }
    }
}

private struct MiSelectedTabGlassModifier: ViewModifier {
    let isSelected: Bool
    let namespace: Namespace.ID

    func body(content: Content) -> some View {
        if !isSelected {
            content
        } else {
            #if compiler(>=6.2)
            if #available(macOS 26.0, *) {
                content
                    .glassEffect(
                        .regular.tint(Color.accentColor.opacity(0.24)).interactive(),
                        in: .capsule
                    )
                    .glassEffectID("miSelectedTab", in: namespace)
            } else {
                content
                    .background(Color.accentColor.opacity(0.18), in: Capsule())
            }
            #else
            content
                .background(Color.accentColor.opacity(0.18), in: Capsule())
            #endif
        }
    }
}

extension View {
    /// Liquid Glass 卡片表面：macOS 26+ 使用 `.glassEffect`，低版本回退为半透明材质卡片。
    @ViewBuilder
    public func miGlassCard(
        cornerRadius: CGFloat = 14,
        fillOpacity: Double = 0.04,
        tint: Color? = nil,
        interactive: Bool = false
    ) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let base = tint.map { Glass.regular.tint($0) } ?? Glass.regular
            let glass = interactive ? base.interactive() : base
            self.glassEffect(glass, in: .rect(cornerRadius: cornerRadius))
        } else {
            self.background(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(.regularMaterial)
                    .overlay(
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .fill((tint ?? Color.primary).opacity(tint == nil ? fillOpacity : 0.10))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.75)
                    )
            )
        }
        #else
        self.background(
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(.regularMaterial)
                .overlay(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill((tint ?? Color.primary).opacity(tint == nil ? fillOpacity : 0.10))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.75)
                )
        )
        #endif
    }

    /// Liquid Glass 胶囊表面：macOS 26+ 使用 `.glassEffect(..., in: .capsule)`。
    @ViewBuilder
    public func miGlassCapsule(
        fillOpacity: Double = 0.06,
        tint: Color? = nil,
        interactive: Bool = false
    ) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let base = tint.map { Glass.regular.tint($0) } ?? Glass.regular
            let glass = interactive ? base.interactive() : base
            self.glassEffect(glass, in: .capsule)
        } else {
            self.background(
                Capsule()
                    .fill(.thinMaterial)
                    .overlay(Capsule().fill((tint ?? Color.primary).opacity(tint == nil ? fillOpacity : 0.12)))
                    .overlay(Capsule().strokeBorder(Color.primary.opacity(0.10), lineWidth: 0.75))
            )
        }
        #else
        self.background(
            Capsule()
                .fill(.thinMaterial)
                .overlay(Capsule().fill((tint ?? Color.primary).opacity(tint == nil ? fillOpacity : 0.12)))
                .overlay(Capsule().strokeBorder(Color.primary.opacity(0.10), lineWidth: 0.75))
        )
        #endif
    }

    /// Liquid Glass 浮层容器：用于悬浮投递框等独立浮窗。
    @ViewBuilder
    public func miGlassPanel(
        cornerRadius: CGFloat = 20,
        tint: Color? = nil
    ) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let glass = tint.map { Glass.regular.tint($0) } ?? Glass.regular
            self.glassEffect(glass, in: .rect(cornerRadius: cornerRadius))
        } else {
            self.background(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(.ultraThinMaterial)
                    .overlay(
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.75)
                    )
            )
        }
        #else
        self.background(
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(.ultraThinMaterial)
                .overlay(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.75)
                )
        )
        #endif
    }

    /// Liquid Glass 输入框外观。
    @ViewBuilder
    public func miGlassInputField(cornerRadius: CGFloat = 10) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            self
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .glassEffect(.regular.interactive(), in: .rect(cornerRadius: cornerRadius))
        } else {
            self
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill(Color.primary.opacity(0.05))
                        .overlay(
                            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                                .strokeBorder(Color.primary.opacity(0.10), lineWidth: 0.75)
                        )
                )
        }
        #else
        self
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .fill(Color.primary.opacity(0.05))
                    .overlay(
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .strokeBorder(Color.primary.opacity(0.10), lineWidth: 0.75)
                    )
            )
        #endif
    }

    /// Liquid Glass 按钮样式：macOS 26+ 使用原生 `.glass` / `.glassProminent`。
    @ViewBuilder
    public func miGlassButtonStyle(prominent: Bool = false, tint: Color? = nil) -> some View {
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
        #else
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
        #endif
    }
}
