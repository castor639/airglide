import AppKit
import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation

// MARK: - SD-31: Shader code and live visual iteration

enum ShaderAxis: String, CaseIterable, Equatable, Codable {
    case x, y, z
}

struct ShaderPalette: Equatable, Codable {
    let name: String
    let primaryRed: Double
    let primaryGreen: Double
    let primaryBlue: Double
    let secondaryRed: Double
    let secondaryGreen: Double
    let secondaryBlue: Double

    static let monochrome = ShaderPalette(
        name: "monochrome",
        primaryRed: 0.92, primaryGreen: 0.92, primaryBlue: 0.94,
        secondaryRed: 0.32, secondaryGreen: 0.34, secondaryBlue: 0.38
    )

    static let redsAndBlues = ShaderPalette(
        name: "reds and blues",
        primaryRed: 0.92, primaryGreen: 0.22, primaryBlue: 0.28,
        secondaryRed: 0.18, secondaryGreen: 0.45, secondaryBlue: 0.96
    )

    static let warm = ShaderPalette(
        name: "warm",
        primaryRed: 0.96, primaryGreen: 0.48, primaryBlue: 0.18,
        secondaryRed: 0.92, secondaryGreen: 0.78, secondaryBlue: 0.24
    )

    static let cool = ShaderPalette(
        name: "cool",
        primaryRed: 0.18, primaryGreen: 0.72, primaryBlue: 0.88,
        secondaryRed: 0.28, secondaryGreen: 0.34, secondaryBlue: 0.92
    )
}

struct ShaderState: Equatable, Codable {
    var name: String = "StageShader"
    var palette: ShaderPalette = .monochrome
    var rotationAxes: [ShaderAxis] = [.z]
    var gridColumns: Int = 1
    var gridRows: Int = 1
    var ringCount: Int = 4
    var phase: Double = 0.35

    var expectedFormCount: Int { gridColumns * gridRows }
}

struct ShaderVerification: Equatable {
    let expectedFormCount: Int
    let renderedFormCount: Int
    let gridColumns: Int
    let gridRows: Int
    let rotationAxes: [ShaderAxis]
    let paletteName: String
    let codeMatchesState: Bool
    let isSaved: Bool
    let savedURL: URL?

    var summary: String {
        let saveLabel = isSaved ? "saved" : "unsaved"
        let axes = rotationAxes.map(\.rawValue).joined(separator: ",")
        return "Shader \(gridColumns)x\(gridRows) grid (\(renderedFormCount)/\(expectedFormCount) forms) · axes [\(axes)] · palette \(paletteName) · \(saveLabel)"
    }
}

@MainActor
final class ShaderDocument {
    private(set) var state = ShaderState()
    private var history = [ShaderState]()
    private(set) var isModified = false
    private(set) var savedURL: URL?
    private(set) var lastPreviewPNG: Data?

    var canUndo: Bool { !history.isEmpty }

    var sourceCode: String {
        let p = state.palette
        let rotX = state.rotationAxes.contains(.x) ? "cos(u_time * 0.9 + cellId.x)" : "1.0"
        let rotY = state.rotationAxes.contains(.y) ? "sin(u_time * 0.7 + cellId.y)" : "0.0"
        let rotZ = state.rotationAxes.contains(.z) ? "u_time * 0.8 + dot(cellId, vec2(0.5, 0.7))" : "0.0"
        return """
        // \(state.name) · palette: \(p.name)
        precision highp float;
        uniform vec2 u_resolution;
        uniform float u_time;

        mat2 rot2d(float a) {
            float c = cos(a), s = sin(a);
            return mat2(c, -s, s, c);
        }

        void main() {
            vec2 grid = vec2(\(state.gridColumns).0, \(state.gridRows).0);
            vec2 uv = gl_FragCoord.xy / u_resolution;
            vec2 cellId = floor(uv * grid);
            vec2 local = fract(uv * grid) * 2.0 - 1.0;
            float angleZ = \(rotZ);
            local = rot2d(angleZ) * local;
            local.x *= \(rotX);
            local.y += \(rotY) * 0.15;
            float rings = abs(sin(length(local) * \(state.ringCount).0 * 3.14159));
            vec3 primary = vec3(\(String(format: "%.2f, %.2f, %.2f", p.primaryRed, p.primaryGreen, p.primaryBlue)));
            vec3 secondary = vec3(\(String(format: "%.2f, %.2f, %.2f", p.secondaryRed, p.secondaryGreen, p.secondaryBlue)));
            vec3 color = mix(secondary, primary, smoothstep(0.25, 0.85, rings));
            gl_FragColor = vec4(color, 1.0);
        }
        """
    }

    func update(_ mutate: (inout ShaderState) -> Void) throws {
        var next = state
        mutate(&next)
        guard (1...6).contains(next.gridColumns), (1...6).contains(next.gridRows) else {
            throw UserIssue("Shader grid dimensions must be between 1 and 6.")
        }
        guard !next.rotationAxes.isEmpty else {
            throw UserIssue("Specify at least one rotation axis.")
        }
        history.append(state)
        state = next
        isModified = true
        lastPreviewPNG = try renderPreview()
    }

    func undo() throws {
        guard let previous = history.popLast() else { throw UserIssue("Nothing to undo in shader.") }
        state = previous
        isModified = true
        lastPreviewPNG = try renderPreview()
    }

    func renderPreview(width: Int = 384, height: Int = 384) throws -> Data {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let ctx = CGContext(
                data: nil,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              ) else {
            throw UserIssue("Could not allocate shader preview surface.")
        }
        ctx.setFillColor(red: 0.05, green: 0.06, blue: 0.08, alpha: 1)
        ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))

        let cellW = Double(width) / Double(state.gridColumns)
        let cellH = Double(height) / Double(state.gridRows)
        let p = state.palette

        for row in 0..<state.gridRows {
            for col in 0..<state.gridColumns {
                let cx = (Double(col) + 0.5) * cellW
                let cy = (Double(row) + 0.5) * cellH
                let radius = min(cellW, cellH) * 0.36
                let index = Double(row * state.gridColumns + col)
                let tiltX = state.rotationAxes.contains(.x) ? max(0.45, abs(cos(state.phase + index * 0.45))) : 1.0
                let tiltY = state.rotationAxes.contains(.y) ? max(0.45, abs(cos(state.phase * 1.3 + index * 0.55))) : 1.0
                let angleZ = state.rotationAxes.contains(.z) ? (state.phase + index * 0.6) : 0.0

                ctx.saveGState()
                ctx.translateBy(x: cx, y: cy)
                ctx.rotate(by: angleZ)
                ctx.scaleBy(x: tiltX, y: tiltY)
                for ring in 0..<state.ringCount {
                    let frac = Double(ring + 1) / Double(state.ringCount)
                    let r = radius * frac
                    let mix = ring.isMultiple(of: 2)
                    ctx.setStrokeColor(
                        red: mix ? p.primaryRed : p.secondaryRed,
                        green: mix ? p.primaryGreen : p.secondaryGreen,
                        blue: mix ? p.primaryBlue : p.secondaryBlue,
                        alpha: 0.95
                    )
                    ctx.setLineWidth(max(2.0, radius * 0.12))
                    ctx.strokeEllipse(in: CGRect(x: -r, y: -r, width: r * 2, height: r * 2))
                }
                ctx.restoreGState()
            }
        }
        guard let cgImage = ctx.makeImage(),
              let png = NSBitmapImageRep(cgImage: cgImage).representation(using: .png, properties: [:]) else {
            throw UserIssue("Could not encode shader preview.")
        }
        lastPreviewPNG = png
        return png
    }

    func verify() throws -> ShaderVerification {
        let png = try lastPreviewPNG ?? renderPreview()
        guard let rep = NSBitmapImageRep(data: png), let cgImage = rep.cgImage else {
            throw UserIssue("Could not decode shader preview for verification.")
        }
        let width = cgImage.width
        let height = cgImage.height
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let ctx = CGContext(
                data: &pixels,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              ) else {
            throw UserIssue("Could not inspect shader preview pixels.")
        }
        ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))

        let cellW = width / state.gridColumns
        let cellH = height / state.gridRows
        var occupied = 0
        for row in 0..<state.gridRows {
            for col in 0..<state.gridColumns {
                var litPixels = 0
                let x0 = col * cellW
                let y0 = row * cellH
                for y in stride(from: y0, to: min(height, y0 + cellH), by: 2) {
                    for x in stride(from: x0, to: min(width, x0 + cellW), by: 2) {
                        let idx = (y * width + x) * 4
                        let maxChannel = max(pixels[idx], max(pixels[idx + 1], pixels[idx + 2]))
                        if maxChannel > 40 { litPixels += 1 }
                    }
                }
                if litPixels > 25 { occupied += 1 }
            }
        }

        let code = sourceCode
        let matchesGrid = code.contains("vec2(\(state.gridColumns).0, \(state.gridRows).0)")
        let matchesAxes = (!state.rotationAxes.contains(.x) || code.contains("cos(u_time")) &&
                          (!state.rotationAxes.contains(.y) || code.contains("sin(u_time"))
        return ShaderVerification(
            expectedFormCount: state.expectedFormCount,
            renderedFormCount: occupied,
            gridColumns: state.gridColumns,
            gridRows: state.gridRows,
            rotationAxes: state.rotationAxes,
            paletteName: state.palette.name,
            codeMatchesState: matchesGrid && matchesAxes,
            isSaved: !isModified && savedURL != nil,
            savedURL: savedURL
        )
    }

    func save(to directory: URL, name: String? = nil) throws -> (shaderURL: URL, previewURL: URL) {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let base = MovieEdit.sanitizeTitle(name ?? state.name)
        let safeBase = base.isEmpty ? "StageShader" : base
        let shaderURL = directory.appendingPathComponent(safeBase + ".glsl")
        let previewURL = directory.appendingPathComponent(safeBase + ".png")
        let png = try lastPreviewPNG ?? renderPreview()
        try sourceCode.write(to: shaderURL, atomically: true, encoding: .utf8)
        try png.write(to: previewURL, options: .atomic)
        savedURL = shaderURL
        isModified = false
        return (shaderURL, previewURL)
    }
}

// MARK: - SD-34 & SD-36: Vector document, analog clock and timed repeated edits

enum VectorObjectKind: String, Equatable, Codable {
    case circle, line, text
}

struct VectorObject: Equatable, Codable, Identifiable {
    let id: String
    var label: String
    var kind: VectorObjectKind
    var x: Double
    var y: Double
    var x2: Double?
    var y2: Double?
    var radius: Double?
    var text: String?
    var stroke: String
    var fill: String
    var strokeWidth: Double
    var rotationDegrees: Double
}

struct VectorDocumentState: Equatable, Codable {
    var title: String = "Untitled.svg"
    var width: Double = 675
    var height: Double = 1200
    var zoomPercent: Double = 100
    var panelsHidden: Bool = false
    var objects: [VectorObject] = []
    var selectedID: String?
}

struct TimedEditRecord: Equatable {
    let step: Int
    let angleDegrees: Double
    let wallTime: Date
}

struct ClockInspection: Equatable {
    let title: String
    let displayTitle: String
    let width: Double
    let height: Double
    let isSquare: Bool
    let zoomPercent: Double
    let individualObjectCount: Int
    let numeralCount: Int
    let fineTickCount: Int
    let hourAngleDegrees: Double?
    let minuteAngleDegrees: Double?
    let secondAngleDegrees: Double?
    let selectedID: String?
    let isModified: Bool
    let savedURL: URL?
}

struct ReopenedVectorVerification: Equatable {
    let url: URL
    let width: Double
    let height: Double
    let isSquare: Bool
    let objectIDs: [String]
    let numeralCount: Int
    let secondHandRotation: Double?
}

@MainActor
final class VectorDocument {
    private(set) var state = VectorDocumentState()
    private var history = [VectorDocumentState]()
    private(set) var isModified = false
    private(set) var savedURL: URL?
    private(set) var timedRecords = [TimedEditRecord]()

    var displayTitle: String { isModified ? state.title + "*" : state.title }
    var canUndo: Bool { !history.isEmpty }

    func newDocument(title: String = "Swiss Railway Clock.svg", width: Double = 675, height: Double = 1200) {
        history.append(state)
        state = VectorDocumentState(title: title, width: width, height: height, zoomPercent: 100, panelsHidden: false, objects: [], selectedID: nil)
        timedRecords.removeAll()
        isModified = true
        savedURL = nil
    }

    func makeSquare(side: Double? = nil) throws {
        let edge = side ?? min(state.width, state.height)
        guard edge > 0, edge <= 10000 else { throw UserIssue("Square dimension must be positive.") }
        history.append(state)
        state.width = edge
        state.height = edge
        state.panelsHidden = true
        state.zoomPercent = 133.33
        isModified = true
    }

    func drawAnalogClock(hour: Int? = nil, minute: Int? = nil, second: Int? = nil, now: Date = Date()) throws {
        if state.width != state.height {
            try makeSquare()
        }
        history.append(state)
        let cx = state.width / 2
        let cy = state.height / 2
        let radius = min(state.width, state.height) * 0.42
        let comps = Calendar.current.dateComponents([.hour, .minute, .second], from: now)
        let h = hour ?? comps.hour ?? 12
        let m = minute ?? comps.minute ?? 0
        let s = second ?? comps.second ?? 0

        var objects = [VectorObject]()
        objects.append(VectorObject(
            id: "clock-face",
            label: "Clock Face",
            kind: .circle,
            x: cx, y: cy, x2: nil, y2: nil, radius: radius, text: nil,
            stroke: "#111111", fill: "#FFFFFF", strokeWidth: 6, rotationDegrees: 0
        ))

        let numeralRadius = radius * 0.78
        for n in 1...12 {
            let angle = Double(n) * 30.0 * .pi / 180.0
            let nx = cx + numeralRadius * sin(angle)
            let ny = cy - numeralRadius * cos(angle)
            objects.append(VectorObject(
                id: "numeral-\(n)",
                label: "Numeral \(n)",
                kind: .text,
                x: nx, y: ny, x2: nil, y2: nil, radius: nil, text: "\(n)",
                stroke: "none", fill: "#111111", strokeWidth: 0, rotationDegrees: 0
            ))
        }

        let hourAngle = Double(h % 12) * 30.0 + Double(m) * 0.5
        let minuteAngle = Double(m) * 6.0 + Double(s) * 0.1
        let secondAngle = Double(s) * 6.0

        objects.append(makeHand(id: "hour-hand", label: "Hour Hand", cx: cx, cy: cy, length: radius * 0.52, angleDegrees: hourAngle, stroke: "#111111", width: 10))
        objects.append(makeHand(id: "minute-hand", label: "Minute Hand", cx: cx, cy: cy, length: radius * 0.72, angleDegrees: minuteAngle, stroke: "#111111", width: 7))
        objects.append(makeHand(id: "second-hand", label: "Seconds Hand", cx: cx, cy: cy, length: radius * 0.80, angleDegrees: secondAngle, stroke: "#D92323", width: 3.5))
        objects.append(VectorObject(
            id: "center-hub",
            label: "Center Hub",
            kind: .circle,
            x: cx, y: cy, x2: nil, y2: nil, radius: radius * 0.045, text: nil,
            stroke: "#D92323", fill: "#FFFFFF", strokeWidth: 3, rotationDegrees: 0
        ))

        state.objects = objects
        state.selectedID = "center-hub"
        isModified = true
    }

    func setClockTime(hour: Int, minute: Int, second: Int = 0) throws {
        guard (0...23).contains(hour), (0...59).contains(minute), (0...59).contains(second) else {
            throw UserIssue("Use a valid clock time.")
        }
        guard state.objects.contains(where: { $0.id == "hour-hand" }) else {
            try drawAnalogClock(hour: hour, minute: minute, second: second)
            return
        }
        history.append(state)
        let cx = state.width / 2
        let cy = state.height / 2
        let radius = min(state.width, state.height) * 0.42
        let hourAngle = Double(hour % 12) * 30.0 + Double(minute) * 0.5
        let minuteAngle = Double(minute) * 6.0 + Double(second) * 0.1
        let secondAngle = Double(second) * 6.0
        replaceHand(id: "hour-hand", cx: cx, cy: cy, length: radius * 0.52, angleDegrees: hourAngle)
        replaceHand(id: "minute-hand", cx: cx, cy: cy, length: radius * 0.72, angleDegrees: minuteAngle)
        replaceHand(id: "second-hand", cx: cx, cy: cy, length: radius * 0.80, angleDegrees: secondAngle)
        isModified = true
    }

    func addFineTicks() throws {
        guard state.objects.contains(where: { $0.id == "clock-face" }) else {
            throw UserIssue("Draw a clock first.")
        }
        history.append(state)
        state.objects.removeAll { $0.id.hasPrefix("tick-") }
        let cx = state.width / 2
        let cy = state.height / 2
        let radius = min(state.width, state.height) * 0.42
        for i in 0..<60 {
            let angle = Double(i) * 6.0 * .pi / 180.0
            let isHour = i.isMultiple(of: 5)
            let inner = radius * (isHour ? 0.87 : 0.92)
            let outer = radius * 0.96
            state.objects.append(VectorObject(
                id: "tick-\(i)",
                label: "Tick \(i)",
                kind: .line,
                x: cx + inner * sin(angle),
                y: cy - inner * cos(angle),
                x2: cx + outer * sin(angle),
                y2: cy - outer * cos(angle),
                radius: nil, text: nil,
                stroke: "#111111", fill: "none",
                strokeWidth: isHour ? 3.5 : 1.5,
                rotationDegrees: Double(i) * 6.0
            ))
        }
        isModified = true
    }

    /// Moves the seconds hand one second per step, calling `onStep` after each step so a window can show it move.
    func moveSecondsHand(steps: Int = 9, interval: Duration = .seconds(1), now: () -> Date = Date.init,
                         onStep: (() -> Void)? = nil) async throws -> [TimedEditRecord] {
        guard steps > 0, steps <= 60 else { throw UserIssue("Choose between 1 and 60 second steps.") }
        guard let initial = state.objects.first(where: { $0.id == "second-hand" }) else {
            throw UserIssue("Draw a clock with a seconds hand first.")
        }
        history.append(state)
        state.selectedID = "second-hand"
        let cx = state.width / 2
        let cy = state.height / 2
        let radius = min(state.width, state.height) * 0.42
        var currentAngle = initial.rotationDegrees
        var records = [TimedEditRecord]()

        for step in 1...steps {
            try Task.checkCancellation()
            if step > 1 && interval > .zero {
                try await Task.sleep(for: interval)
                try Task.checkCancellation()
            }
            currentAngle = (currentAngle + 6.0).truncatingRemainder(dividingBy: 360.0)
            replaceHand(id: "second-hand", cx: cx, cy: cy, length: radius * 0.80, angleDegrees: currentAngle)
            isModified = true
            let record = TimedEditRecord(step: step, angleDegrees: currentAngle, wallTime: now())
            records.append(record)
            timedRecords.append(record)
            onStep?()
        }
        return records
    }

    func undo() throws {
        guard let previous = history.popLast() else { throw UserIssue("Nothing to undo in vector document.") }
        state = previous
        isModified = true
    }

    func inspectClock() -> ClockInspection {
        let numerals = state.objects.filter { $0.id.hasPrefix("numeral-") }.count
        let ticks = state.objects.filter { $0.id.hasPrefix("tick-") }.count
        return ClockInspection(
            title: state.title,
            displayTitle: displayTitle,
            width: state.width,
            height: state.height,
            isSquare: abs(state.width - state.height) < 0.001,
            zoomPercent: state.zoomPercent,
            individualObjectCount: state.objects.count,
            numeralCount: numerals,
            fineTickCount: ticks,
            hourAngleDegrees: state.objects.first(where: { $0.id == "hour-hand" })?.rotationDegrees,
            minuteAngleDegrees: state.objects.first(where: { $0.id == "minute-hand" })?.rotationDegrees,
            secondAngleDegrees: state.objects.first(where: { $0.id == "second-hand" })?.rotationDegrees,
            selectedID: state.selectedID,
            isModified: isModified,
            savedURL: savedURL
        )
    }

    func toSVG() -> String {
        var lines = [
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"\(format(state.width))\" height=\"\(format(state.height))\" viewBox=\"0 0 \(format(state.width)) \(format(state.height))\">"
        ]
        for obj in state.objects {
            switch obj.kind {
            case .circle:
                lines.append("  <circle id=\"\(obj.id)\" data-label=\"\(obj.label)\" data-rotation=\"\(format(obj.rotationDegrees))\" cx=\"\(format(obj.x))\" cy=\"\(format(obj.y))\" r=\"\(format(obj.radius ?? 0))\" stroke=\"\(obj.stroke)\" stroke-width=\"\(format(obj.strokeWidth))\" fill=\"\(obj.fill)\" />")
            case .line:
                lines.append("  <line id=\"\(obj.id)\" data-label=\"\(obj.label)\" data-rotation=\"\(format(obj.rotationDegrees))\" x1=\"\(format(obj.x))\" y1=\"\(format(obj.y))\" x2=\"\(format(obj.x2 ?? obj.x))\" y2=\"\(format(obj.y2 ?? obj.y))\" stroke=\"\(obj.stroke)\" stroke-width=\"\(format(obj.strokeWidth))\" stroke-linecap=\"round\" />")
            case .text:
                lines.append("  <text id=\"\(obj.id)\" data-label=\"\(obj.label)\" data-rotation=\"\(format(obj.rotationDegrees))\" x=\"\(format(obj.x))\" y=\"\(format(obj.y))\" fill=\"\(obj.fill)\" font-family=\"Helvetica\" font-size=\"36\" text-anchor=\"middle\" dominant-baseline=\"central\">\(obj.text ?? "")</text>")
            }
        }
        lines.append("</svg>")
        return lines.joined(separator: "\n")
    }

    func save(to directory: URL, name: String? = nil) throws -> URL {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let raw = name ?? state.title.replacingOccurrences(of: ".svg", with: "")
        let clean = MovieEdit.sanitizeTitle(raw)
        let fileName = (clean.isEmpty ? "Swiss Railway Clock" : clean) + ".svg"
        let url = directory.appendingPathComponent(fileName)
        try toSVG().write(to: url, atomically: true, encoding: .utf8)
        state.title = fileName
        savedURL = url
        isModified = false
        return url
    }

    static func reopenAndVerify(from url: URL) throws -> ReopenedVectorVerification {
        guard FileManager.default.isReadableFile(atPath: url.path) else {
            throw UserIssue("Could not reopen vector file \(url.lastPathComponent).")
        }
        let xml = try String(contentsOf: url, encoding: .utf8)
        let width = extractDouble(from: xml, pattern: #"<svg[^>]*\bwidth="([0-9.]+)""#) ?? 0
        let height = extractDouble(from: xml, pattern: #"<svg[^>]*\bheight="([0-9.]+)""#) ?? 0
        guard width > 0, height > 0 else { throw UserIssue("Vector file \(url.lastPathComponent) is malformed.") }
        let ids = extractMatches(from: xml, pattern: #"\bid="([^"]+)""#)
        let secondRot = extractDouble(from: xml, pattern: #"id="second-hand"[^>]*data-rotation="([0-9.\-]+)""#)
        return ReopenedVectorVerification(
            url: url,
            width: width,
            height: height,
            isSquare: abs(width - height) < 0.001,
            objectIDs: ids,
            numeralCount: ids.filter { $0.hasPrefix("numeral-") }.count,
            secondHandRotation: secondRot
        )
    }

    private func makeHand(id: String, label: String, cx: Double, cy: Double, length: Double, angleDegrees: Double, stroke: String, width: Double) -> VectorObject {
        let rad = angleDegrees * .pi / 180.0
        return VectorObject(
            id: id,
            label: label,
            kind: .line,
            x: cx, y: cy,
            x2: cx + length * sin(rad),
            y2: cy - length * cos(rad),
            radius: nil, text: nil,
            stroke: stroke, fill: "none", strokeWidth: width,
            rotationDegrees: angleDegrees
        )
    }

    private func replaceHand(id: String, cx: Double, cy: Double, length: Double, angleDegrees: Double) {
        guard let idx = state.objects.firstIndex(where: { $0.id == id }) else { return }
        let rad = angleDegrees * .pi / 180.0
        state.objects[idx].x = cx
        state.objects[idx].y = cy
        state.objects[idx].x2 = cx + length * sin(rad)
        state.objects[idx].y2 = cy - length * cos(rad)
        state.objects[idx].rotationDegrees = angleDegrees
    }

    private func format(_ v: Double) -> String { String(format: "%.2f", v) }

    private static func extractDouble(from text: String, pattern: String) -> Double? {
        extractMatches(from: text, pattern: pattern).first.flatMap(Double.init)
    }

    private static func extractMatches(from text: String, pattern: String) -> [String] {
        guard let regex = try? NSRegularExpression(pattern: pattern) else { return [] }
        let range = NSRange(text.startIndex..., in: text)
        return regex.matches(in: text, range: range).compactMap { match in
            guard match.numberOfRanges > 1, let r = Range(match.range(at: 1), in: text) else { return nil }
            return String(text[r])
        }
    }
}

// MARK: - SD-52: Building a Shortcuts workflow

struct ShortcutAction: Equatable, Codable {
    let identifier: String
    let title: String
    let parameters: [String: String]
}

enum ShortcutRunOutcome: Equatable {
    case permissionRequired(prompt: String)
    case denied(reason: String)
    case completed(items: [String], rawOutput: String)
    case unavailable(reason: String)
}

protocol ShortcutHostAdapter {
    func listInstalledShortcuts() async throws -> [String]
    func runShortcut(named name: String) async throws -> ShortcutRunOutcome
}

struct MacShortcutsAdapter: ShortcutHostAdapter {
    private let executablePath = "/usr/bin/shortcuts"

    func listInstalledShortcuts() async throws -> [String] {
        guard FileManager.default.isExecutableFile(atPath: executablePath) else {
            throw UserIssue("macOS Shortcuts CLI is unavailable on this machine.")
        }
        let data = try await runProcess(["list"])
        let text = String(data: data, encoding: .utf8) ?? ""
        return text.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    func runShortcut(named name: String) async throws -> ShortcutRunOutcome {
        guard FileManager.default.isExecutableFile(atPath: executablePath) else {
            return .unavailable(reason: "macOS Shortcuts CLI is unavailable.")
        }
        let installed = (try? await listInstalledShortcuts()) ?? []
        guard installed.contains(name) else {
            return .permissionRequired(prompt: "Import \"\(name)\" into Apple Shortcuts and approve its system prompt before running.")
        }
        do {
            let data = try await runProcess(["run", name])
            let raw = (String(data: data, encoding: .utf8) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let items = raw.split(separator: "\n").map(String.init).filter { !$0.isEmpty }
            return .completed(items: items, rawOutput: raw)
        } catch let issue as UserIssue {
            let msg = issue.localizedDescription
            if msg.lowercased().contains("permission") || msg.lowercased().contains("allow") || msg.lowercased().contains("privacy") {
                return .permissionRequired(prompt: msg)
            }
            if msg.lowercased().contains("denied") || msg.lowercased().contains("not permitted") {
                return .denied(reason: msg)
            }
            throw issue
        }
    }

    private func runProcess(_ arguments: [String]) async throws -> Data {
        try Task.checkCancellation()
        let task = Process()
        task.executableURL = URL(fileURLWithPath: executablePath)
        task.arguments = arguments
        let out = Pipe()
        let err = Pipe()
        task.standardOutput = out
        task.standardError = err
        task.standardInput = FileHandle.nullDevice
        let (stream, continuation) = AsyncStream<Int32>.makeStream()
        task.terminationHandler = { proc in
            continuation.yield(proc.terminationStatus)
            continuation.finish()
        }
        try task.run()
        return try await withTaskCancellationHandler {
            let stdoutData = try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Data, Error>) in
                DispatchQueue.global(qos: .userInitiated).async {
                    cont.resume(with: Result { try out.fileHandleForReading.readToEnd() ?? Data() })
                }
            }
            let stderrData = (try? err.fileHandleForReading.readToEnd()) ?? Data()
            var it = stream.makeAsyncIterator()
            let code = await it.next() ?? -1
            try Task.checkCancellation()
            guard code == 0 else {
                let errText = String(data: stderrData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                throw UserIssue(errText.isEmpty ? "Shortcuts exited with status \(code)." : errText)
            }
            return stdoutData
        } onCancel: {
            if task.isRunning { task.terminate() }
        }
    }
}

struct ShortcutWorkflow: Equatable {
    let name: String
    let feedURL: URL?
    let actions: [ShortcutAction]
    var savedURL: URL?

    static func rssReader(name: String, feedURL: URL, limit: Int = 5) throws -> ShortcutWorkflow {
        guard let scheme = feedURL.scheme?.lowercased(), scheme == "https" || scheme == "http" else {
            throw UserIssue("RSS feed URL must use http or https.")
        }
        let clampedLimit = max(1, min(50, limit))
        let actions = [
            ShortcutAction(
                identifier: "is.workflow.actions.downloadurl",
                title: "Get Contents of URL",
                parameters: ["WFURL": feedURL.absoluteString]
            ),
            ShortcutAction(
                identifier: "is.workflow.actions.rss",
                title: "Get Items from RSS Feed",
                parameters: ["WFRSSItemQuantity": "\(clampedLimit)", "WFRSSFeedURL": feedURL.absoluteString]
            ),
            ShortcutAction(
                identifier: "is.workflow.actions.showresult",
                title: "Show Result",
                parameters: ["Text": "Latest \(clampedLimit) items from \(name)"]
            )
        ]
        return ShortcutWorkflow(name: name, feedURL: feedURL, actions: actions, savedURL: nil)
    }

    func exportPlist(to directory: URL) throws -> URL {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let safe = MovieEdit.sanitizeTitle(name)
        let fileName = (safe.isEmpty ? "RSS Shortcut" : safe) + ".shortcut"
        let url = directory.appendingPathComponent(fileName)
        let plist: [String: Any] = [
            "WFWorkflowName": name,
            "WFWorkflowClientVersion": "2605.0.5",
            "WFWorkflowMinimumClientVersion": 900,
            "WFWorkflowActions": actions.map { action -> [String: Any] in
                [
                    "WFWorkflowActionIdentifier": action.identifier,
                    "WFWorkflowActionParameters": action.parameters
                ]
            }
        ]
        let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
        try data.write(to: url, options: .atomic)
        return url
    }

    static func verifyExportedPlist(at url: URL) throws -> (name: String, actionIdentifiers: [String], feedURL: String?) {
        guard FileManager.default.isReadableFile(atPath: url.path) else {
            throw UserIssue("Shortcut file \(url.lastPathComponent) not found.")
        }
        let data = try Data(contentsOf: url)
        let raw = try PropertyListSerialization.propertyList(from: data, options: [], format: nil)
        guard let dict = raw as? [String: Any],
              let name = dict["WFWorkflowName"] as? String,
              let actions = dict["WFWorkflowActions"] as? [[String: Any]] else {
            throw UserIssue("Shortcut file \(url.lastPathComponent) is not a valid workflow plist.")
        }
        let ids = actions.compactMap { $0["WFWorkflowActionIdentifier"] as? String }
        let feedURL = actions.compactMap { ($0["WFWorkflowActionParameters"] as? [String: Any])?["WFRSSFeedURL"] as? String }.first
        return (name, ids, feedURL)
    }
}

// MARK: - SD-64: Non-destructive photo editing and curve adjustments

struct ToneCurve: Equatable, Codable {
    let p0: Double
    let p1: Double
    let p2: Double
    let p3: Double
    let p4: Double

    static let neutral = ToneCurve(p0: 0.0, p1: 0.25, p2: 0.50, p3: 0.75, p4: 1.0)
    static let brightenUnderexposed = ToneCurve(p0: 0.04, p1: 0.38, p2: 0.66, p3: 0.85, p4: 0.98)
    static let reduceOverexposure = ToneCurve(p0: 0.0, p1: 0.18, p2: 0.42, p3: 0.68, p4: 0.92)
}

enum AdjustmentLayerKind: Equatable, Codable {
    case curves(ToneCurve)
    case exposure(Double)
    case saturation(Double)
    case contrast(Double)
}

struct AdjustmentLayer: Equatable, Codable, Identifiable {
    let id: UUID
    var name: String
    var kind: AdjustmentLayerKind
    var visible: Bool
    var opacity: Double
    var hasMask: Bool

    init(id: UUID = UUID(), name: String, kind: AdjustmentLayerKind, visible: Bool = true, opacity: Double = 1.0, hasMask: Bool = true) {
        self.id = id
        self.name = name
        self.kind = kind
        self.visible = visible
        self.opacity = max(0, min(1, opacity))
        self.hasMask = hasMask
    }
}

struct PhotoInspection: Equatable {
    let sourceURL: URL
    let width: Int
    let height: Int
    let originalMeanLuminance: Double
    let editedMeanLuminance: Double
    let clippedHighlightRatio: Double
    let isOverexposed: Bool
    let visibleLayerCount: Int
    let totalLayerCount: Int
    let isModified: Bool
    let savedURL: URL?

    var summary: String {
        let saveText = isModified ? "unsaved" : (savedURL != nil ? "saved" : "unchanged")
        let exposureNote = isOverexposed ? "overexposed warning" : "balanced exposure"
        return String(
            format: "Photo %dx%d · layers %d/%d visible · luminance %.2f -> %.2f (%@) · %@",
            width, height, visibleLayerCount, totalLayerCount,
            originalMeanLuminance, editedMeanLuminance, exposureNote, saveText
        )
    }
}

@MainActor
final class PhotoDocument {
    let sourceURL: URL
    private let originalImage: CIImage
    private let originalLuminance: Double
    private let context = CIContext(options: [.useSoftwareRenderer: false])
    private(set) var layers = [AdjustmentLayer]()
    private var history = [[AdjustmentLayer]]()
    private(set) var isModified = false
    private(set) var savedURL: URL?
    private(set) var approvedWebEditorURL: URL?

    var canUndo: Bool { !history.isEmpty }

    init(sourceURL: URL) throws {
        guard FileManager.default.isReadableFile(atPath: sourceURL.path) else {
            throw UserIssue("Could not read image at \(sourceURL.lastPathComponent).")
        }
        guard let image = CIImage(contentsOf: sourceURL), image.extent.width > 0, image.extent.height > 0 else {
            throw UserIssue("Select a valid image file.")
        }
        self.sourceURL = sourceURL
        self.originalImage = image
        let stats = try Self.measureLuminance(image: image, context: context)
        self.originalLuminance = stats.mean
    }

    func setApprovedWebEditor(_ url: URL) throws {
        guard let host = url.host?.lowercased(), !host.isEmpty, url.scheme?.lowercased() == "https" else {
            throw UserIssue("Online editor must be an approved HTTPS URL.")
        }
        approvedWebEditorURL = url
    }

    func addLayer(_ layer: AdjustmentLayer) {
        history.append(layers)
        layers.append(layer)
        isModified = true
    }

    func setLayerVisibility(named name: String, visible: Bool) throws {
        let needle = name.lowercased()
        guard let idx = layers.firstIndex(where: { $0.name.lowercased().contains(needle) }) else {
            throw UserIssue("No adjustment layer matching \"\(name)\".")
        }
        history.append(layers)
        layers[idx].visible = visible
        isModified = true
    }

    func refineOverexposure() {
        history.append(layers)
        layers.append(AdjustmentLayer(name: "Highlight Recovery", kind: .curves(.reduceOverexposure)))
        layers.append(AdjustmentLayer(name: "Exposure Trim", kind: .exposure(-0.45)))
        isModified = true
    }

    func undo() throws {
        guard let previous = history.popLast() else { throw UserIssue("Nothing to undo in photo editor.") }
        layers = previous
        isModified = true
    }

    func render() throws -> (cgImage: CGImage, inspection: PhotoInspection) {
        var current = originalImage
        for layer in layers where layer.visible && layer.opacity > 0 {
            switch layer.kind {
            case .curves(let curve):
                let filter = CIFilter.toneCurve()
                filter.inputImage = current
                filter.point0 = CGPoint(x: 0.0, y: curve.p0)
                filter.point1 = CGPoint(x: 0.25, y: curve.p1)
                filter.point2 = CGPoint(x: 0.50, y: curve.p2)
                filter.point3 = CGPoint(x: 0.75, y: curve.p3)
                filter.point4 = CGPoint(x: 1.0, y: curve.p4)
                if let out = filter.outputImage { current = out }
            case .exposure(let ev):
                let filter = CIFilter.exposureAdjust()
                filter.inputImage = current
                filter.ev = Float(ev * layer.opacity)
                if let out = filter.outputImage { current = out }
            case .saturation(let sat):
                let filter = CIFilter.colorControls()
                filter.inputImage = current
                filter.saturation = Float(sat)
                if let out = filter.outputImage { current = out }
            case .contrast(let contrast):
                let filter = CIFilter.colorControls()
                filter.inputImage = current
                filter.contrast = Float(contrast)
                if let out = filter.outputImage { current = out }
            }
        }
        let extent = originalImage.extent
        guard let cg = context.createCGImage(current, from: extent) else {
            throw UserIssue("Could not render edited photo.")
        }
        let stats = try Self.measureLuminance(cgImage: cg)
        let inspection = PhotoInspection(
            sourceURL: sourceURL,
            width: cg.width,
            height: cg.height,
            originalMeanLuminance: originalLuminance,
            editedMeanLuminance: stats.mean,
            clippedHighlightRatio: stats.clippedRatio,
            isOverexposed: stats.clippedRatio > 0.15 || stats.mean > 0.85,
            visibleLayerCount: layers.filter(\.visible).count,
            totalLayerCount: layers.count,
            isModified: isModified,
            savedURL: savedURL
        )
        return (cg, inspection)
    }

    func save(to directory: URL, name: String? = nil) throws -> URL {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let (cg, _) = try render()
        guard let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]) else {
            throw UserIssue("Could not encode edited photo.")
        }
        let rawBase = name ?? (sourceURL.deletingPathExtension().lastPathComponent + " Edited")
        let clean = MovieEdit.sanitizeTitle(rawBase)
        let url = directory.appendingPathComponent((clean.isEmpty ? "Edited Photo" : clean) + ".png")
        try png.write(to: url, options: .atomic)
        savedURL = url
        isModified = false
        return url
    }

    static func reopenAndVerify(from url: URL) throws -> PhotoInspection {
        let doc = try PhotoDocument(sourceURL: url)
        let (_, inspection) = try doc.render()
        return PhotoInspection(
            sourceURL: url,
            width: inspection.width,
            height: inspection.height,
            originalMeanLuminance: inspection.originalMeanLuminance,
            editedMeanLuminance: inspection.editedMeanLuminance,
            clippedHighlightRatio: inspection.clippedHighlightRatio,
            isOverexposed: inspection.isOverexposed,
            visibleLayerCount: 0,
            totalLayerCount: 0,
            isModified: false,
            savedURL: url
        )
    }

    private static func measureLuminance(image: CIImage, context: CIContext) throws -> (mean: Double, clippedRatio: Double) {
        guard let cg = context.createCGImage(image, from: image.extent) else {
            throw UserIssue("Could not sample image luminance.")
        }
        return try measureLuminance(cgImage: cg)
    }

    private static func measureLuminance(cgImage: CGImage) throws -> (mean: Double, clippedRatio: Double) {
        let w = min(cgImage.width, 128)
        let h = min(cgImage.height, 128)
        var bytes = [UInt8](repeating: 0, count: w * h * 4)
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let ctx = CGContext(
                data: &bytes,
                width: w,
                height: h,
                bitsPerComponent: 8,
                bytesPerRow: w * 4,
                space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              ) else {
            throw UserIssue("Could not inspect image pixels.")
        }
        ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: w, height: h))
        var sum = 0.0
        var clipped = 0
        let total = w * h
        for i in 0..<total {
            let r = Double(bytes[i * 4]) / 255.0
            let g = Double(bytes[i * 4 + 1]) / 255.0
            let b = Double(bytes[i * 4 + 2]) / 255.0
            let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b
            sum += lum
            if lum >= 0.96 { clipped += 1 }
        }
        return (sum / Double(max(1, total)), Double(clipped) / Double(max(1, total)))
    }
}
