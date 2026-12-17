import SwiftUI

/// A drawing at its own size, the way its file has it: the diagram as its PNG export draws it, and the vector
/// document object by object as its SVG file lists them.
struct DrawingArt: View {
    let drawing: LiveDrawing

    var body: some View {
        switch drawing {
        case .diagram(let diagram):
            DiagramArt(diagram: diagram)
        case .vector(_, let state):
            VectorArt(state: state)
        }
    }
}

/// A drawing scaled to fit the space it has, keeping its proportions, with what it shows in words for VoiceOver.
struct DrawingCanvas: View {
    let drawing: LiveDrawing

    var body: some View {
        GeometryReader { proxy in
            let size = drawing.canvasSize
            let scale = max(0.01, min(proxy.size.width / size.width, proxy.size.height / size.height))
            DrawingArt(drawing: drawing)
                .frame(width: size.width, height: size.height)
                .scaleEffect(scale, anchor: .topLeading)
                .frame(width: size.width * scale, height: size.height * scale, alignment: .topLeading)
                .frame(width: proxy.size.width, height: proxy.size.height)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(drawing.accessibilityLabel)
        .accessibilityValue(drawing.accessibilityValue)
        .accessibilityAddTraits(.isImage)
    }
}

/// A vector document drawn from the same objects its SVG file is written from, with the file's geometry:
/// circles stroked on their radius, lines with round caps and text in 36 point Helvetica centred on its point.
/// The page is white, the way an SVG viewer shows the file.
struct VectorArt: View {
    let state: VectorDocumentState

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.white
            ForEach(state.objects) { object in
                VectorShape(object: object)
            }
        }
        .frame(width: state.width, height: state.height)
        .environment(\.colorScheme, .light)
    }
}

private struct VectorShape: View {
    let object: VectorObject

    var body: some View {
        switch object.kind {
        case .circle:
            let radius = object.radius ?? 0
            let outline = Path(ellipseIn: CGRect(x: object.x - radius, y: object.y - radius, width: radius * 2, height: radius * 2))
            ZStack {
                if let fill = SVGPaint.color(object.fill) {
                    outline.fill(fill)
                }
                if let stroke = SVGPaint.color(object.stroke), object.strokeWidth > 0 {
                    outline.stroke(stroke, lineWidth: object.strokeWidth)
                }
            }
        case .line:
            if let stroke = SVGPaint.color(object.stroke), object.strokeWidth > 0 {
                Path { path in
                    path.move(to: CGPoint(x: object.x, y: object.y))
                    path.addLine(to: CGPoint(x: object.x2 ?? object.x, y: object.y2 ?? object.y))
                }
                .stroke(stroke, style: StrokeStyle(lineWidth: object.strokeWidth, lineCap: .round))
            }
        case .text:
            Text(object.text ?? "")
                .font(.custom("Helvetica", size: 36))
                .foregroundStyle(SVGPaint.color(object.fill) ?? .black)
                .fixedSize()
                .position(x: object.x, y: object.y)
        }
    }
}

/// Colours as an SVG file names them.
enum SVGPaint {
    /// The colour of a "#RRGGBB" paint value, or nil for "none" and anything else that is no such colour.
    static func color(_ value: String) -> Color? {
        let hex = value.trimmingCharacters(in: .whitespaces)
        guard hex.count == 7, hex.hasPrefix("#"), let rgb = UInt32(hex.dropFirst(), radix: 16) else { return nil }
        return Color(red: Double((rgb >> 16) & 0xFF) / 255, green: Double((rgb >> 8) & 0xFF) / 255,
                     blue: Double(rgb & 0xFF) / 255)
    }
}
