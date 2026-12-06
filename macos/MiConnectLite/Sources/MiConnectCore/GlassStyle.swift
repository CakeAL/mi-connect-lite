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

/// 活动监视器风格的交互式滑动 Liquid Glass 分段切换栏（支持点击与左右拖拽）。
public struct MiSlidingGlassTabBar<Tab: Hashable & Identifiable>: View {
    public let tabs: [Tab]
    @Binding public var selection: Tab
    public let label: (Tab) -> String
    public var height: CGFloat

    @State private var dragOffset: CGFloat?
    @State private var dragStartOffset: CGFloat?
    @State private var isPressing = false

    public init(
        tabs: [Tab],
        selection: Binding<Tab>,
        label: @escaping (Tab) -> String,
        height: CGFloat = 32
    ) {
        self.tabs = tabs
        self._selection = selection
        self.label = label
        self.height = height
    }

    private var selectedIndex: Int {
        tabs.firstIndex(of: selection) ?? 0
    }

    public var body: some View {
        GeometryReader { geo in
            let count = max(1, tabs.count)
            let segW = geo.size.width / CGFloat(count)
            let maxOffset = max(0, geo.size.width - segW)
            let currentOffset = min(max(dragOffset ?? (CGFloat(selectedIndex) * segW), 0), maxOffset)
            let activeIndex = min(
                max(Int(((currentOffset + segW * 0.5) / max(1, segW)).rounded(.down)), 0),
                count - 1
            )
            let isInteracting = isPressing || dragOffset != nil

            ZStack(alignment: .leading) {
                Capsule()
                    .fill(Color.primary.opacity(0.06))
                    .overlay(
                        Capsule()
                            .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5)
                    )

                // 低版本回退材质放在文字下方，macOS 26+ 选中底衬保持轻柔和透亮
                #if compiler(>=6.2)
                if #available(macOS 26.0, *) {
                    Capsule()
                        .fill(Color(nsColor: .controlBackgroundColor).opacity(isInteracting ? 0.14 : 0.42))
                        .frame(width: max(0, segW - 4), height: max(0, height - 4))
                        .offset(x: currentOffset + 2)
                } else {
                    fallbackLens(width: max(0, segW - 4), height: max(0, height - 4))
                        .offset(x: currentOffset + 2)
                }
                #else
                fallbackLens(width: max(0, segW - 4), height: max(0, height - 4))
                    .offset(x: currentOffset + 2)
                #endif

                HStack(spacing: 0) {
                    ForEach(Array(tabs.enumerated()), id: \.element.id) { idx, tab in
                        Text(label(tab))
                            .font(.system(size: 13, weight: idx == activeIndex ? .semibold : .medium))
                            .foregroundStyle(idx == activeIndex ? Color.primary : Color.primary.opacity(0.78))
                            .lineLimit(1)
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }

                #if compiler(>=6.2)
                if #available(macOS 26.0, *) {
                    Color.clear
                        .frame(width: max(0, segW - 2), height: max(0, height - 2))
                        .glassEffect(.clear.interactive(), in: .capsule)
                        .scaleEffect(
                            x: isInteracting ? 1.07 : 1.0,
                            y: isInteracting ? 1.18 : 1.0
                        )
                        .shadow(
                            color: .black.opacity(isInteracting ? 0.14 : 0.06),
                            radius: isInteracting ? 8 : 3,
                            y: isInteracting ? 2 : 1
                        )
                        .offset(x: currentOffset + 1)
                        .allowsHitTesting(false)
                }
                #endif
            }
            .contentShape(Capsule())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        guard !tabs.isEmpty else { return }
                        isPressing = true
                        if dragStartOffset == nil {
                            let tappedIndex = min(
                                max(Int(value.startLocation.x / max(1, segW)), 0),
                                tabs.count - 1
                            )
                            let targetOffset = CGFloat(tappedIndex) * segW
                            dragStartOffset = targetOffset
                            if tappedIndex != selectedIndex {
                                withAnimation(.spring(response: 0.28, dampingFraction: 0.78)) {
                                    selection = tabs[tappedIndex]
                                }
                            }
                        }
                        if abs(value.translation.width) > 3 {
                            let base = dragStartOffset ?? (CGFloat(selectedIndex) * segW)
                            dragOffset = min(max(base + value.translation.width, 0), maxOffset)
                        }
                    }
                    .onEnded { value in
                        defer {
                            isPressing = false
                            dragStartOffset = nil
                        }
                        guard !tabs.isEmpty else {
                            dragOffset = nil
                            return
                        }
                        let finalOffset: CGFloat
                        if let currentDrag = dragOffset {
                            finalOffset = currentDrag
                        } else {
                            let tappedIndex = min(
                                max(Int(value.location.x / max(1, segW)), 0),
                                tabs.count - 1
                            )
                            finalOffset = CGFloat(tappedIndex) * segW
                        }
                        let finalIndex = min(
                            max(Int(((finalOffset + segW * 0.5) / max(1, segW)).rounded(.down)), 0),
                            tabs.count - 1
                        )
                        withAnimation(.spring(response: 0.28, dampingFraction: 0.76)) {
                            selection = tabs[finalIndex]
                            dragOffset = nil
                        }
                    }
            )
            .animation(.interactiveSpring(response: 0.24, dampingFraction: 0.8), value: isPressing)
        }
        .frame(height: height)
    }

    @ViewBuilder
    private func fallbackLens(width: CGFloat, height: CGFloat) -> some View {
        Capsule()
            .fill(.ultraThinMaterial)
            .overlay(
                Capsule()
                    .strokeBorder(Color.primary.opacity(0.14), lineWidth: 0.5)
            )
            .shadow(color: .black.opacity(0.08), radius: 2, y: 1)
            .frame(width: width, height: height)
    }
}
