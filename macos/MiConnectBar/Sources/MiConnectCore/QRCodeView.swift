import AppKit
import CoreImage.CIFilterBuiltins
import SwiftUI

public struct QRCodeView: View {
    public let content: String
    public let size: CGFloat

    public init(content: String, size: CGFloat = 176) {
        self.content = content
        self.size = size
    }

    public var body: some View {
        Group {
            if let image = Self.generateQRImage(from: content) {
                Image(nsImage: image)
                    .interpolation(.none)
                    .resizable()
                    .scaledToFit()
                    .frame(width: size, height: size)
                    .padding(10)
                    .background(Color.white)
                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .stroke(Color.black.opacity(0.08), lineWidth: 1)
                    )
            } else {
                ProgressView()
                    .frame(width: size, height: size)
            }
        }
    }

    private static func generateQRImage(from text: String) -> NSImage? {
        let context = CIContext()
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        let scaled = output.transformed(by: CGAffineTransform(scaleX: 10, y: 10))
        guard let cgImage = context.createCGImage(scaled, from: scaled.extent) else {
            return nil
        }
        return NSImage(cgImage: cgImage, size: NSSize(width: 240, height: 240))
    }
}
