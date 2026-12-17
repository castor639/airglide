import AppKit
import SwiftUI

struct DiagramNode: Codable, Equatable, Identifiable, Sendable {
    let id: String
    var label: String
    var parentID: String?
    var tier: Int
    var colorHex: String
    var isSummary: Bool
    var frame: CGRect
}

struct DiagramEdge: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let fromID: String
    let toID: String
    var label: String?
}

struct DiagramRevision: Codable, Equatable, Sendable {
    let revision: Int
    let addedNodes: [String]
    let updatedNodes: [String]
    let addedEdges: Int
    let viewport: CGRect
}

enum DiagramExportFormat: String, Codable, Sendable {
    case excalidraw
    case png
}

struct LiveDiagram: Codable, Equatable, Sendable {
    var title: String
    private(set) var isDrawing: Bool
    private(set) var revision: Int
    private(set) var topicOrder: [String]
    private(set) var nodes: [DiagramNode]
    private(set) var edges: [DiagramEdge]
    private(set) var viewport: CGRect

    init(title: String = "Live Discussion", isDrawing: Bool = false) {
        self.title = title
        self.isDrawing = isDrawing
        self.revision = 0
        self.topicOrder = []
        self.nodes = []
        self.edges = []
        self.viewport = CGRect(x: 0, y: 0, width: 960, height: 560)
    }

    mutating func start(title: String? = nil) {
        if let title, !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            self.title = String(title.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        }
        isDrawing = true
    }

    mutating func stop() {
        isDrawing = false
    }

    @discardableResult
    mutating func ingest(label rawLabel: String,
                         parentLabel: String? = nil,
                         colorHex: String? = nil,
                         isSummary: Bool = false) throws -> DiagramRevision {
        guard isDrawing else {
            throw UserIssue("Live diagram drawing is stopped. Start drawing again to add items.")
        }
        let cleanLabel = rawLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanLabel.isEmpty else {
            throw UserIssue("Provide a topic label to add to the diagram.")
        }

        var addedNodes: [String] = []
        var updatedNodes: [String] = []
        var addedEdges = 0

        var resolvedParentID: String?
        if let parentRaw = parentLabel?.trimmingCharacters(in: .whitespacesAndNewlines), !parentRaw.isEmpty {
            let parentID = Self.nodeID(for: parentRaw)
            if !nodes.contains(where: { $0.id == parentID }) {
                let parentNode = DiagramNode(
                    id: parentID,
                    label: parentRaw,
                    parentID: nil,
                    tier: 0,
                    colorHex: "#1E293B",
                    isSummary: false,
                    frame: .zero
                )
                nodes.append(parentNode)
                topicOrder.append(parentRaw)
                addedNodes.append(parentID)
            }
            resolvedParentID = parentID
        }

        let id = Self.nodeID(for: cleanLabel)
        let defaultColor = isSummary ? "#DC2626" : "#2563EB"
        let chosenColor = colorHex ?? defaultColor

        if let index = nodes.firstIndex(where: { $0.id == id }) {
            nodes[index].label = cleanLabel
            if let colorHex { nodes[index].colorHex = colorHex }
            if isSummary { nodes[index].isSummary = true }
            if let resolvedParentID, nodes[index].parentID == nil, resolvedParentID != id {
                nodes[index].parentID = resolvedParentID
                if let parent = nodes.first(where: { $0.id == resolvedParentID }) {
                    nodes[index].tier = parent.tier + 1
                }
                let edgeID = "\(resolvedParentID)->\(id)"
                if !edges.contains(where: { $0.id == edgeID }) {
                    edges.append(DiagramEdge(id: edgeID, fromID: resolvedParentID, toID: id, label: nil))
                    addedEdges += 1
                }
            }
            updatedNodes.append(id)
        } else {
            let tier: Int
            if isSummary {
                tier = (nodes.map(\.tier).max() ?? 0) + 1
            } else if let resolvedParentID, let parent = nodes.first(where: { $0.id == resolvedParentID }) {
                tier = parent.tier + 1
            } else {
                tier = 0
            }
            let node = DiagramNode(
                id: id,
                label: cleanLabel,
                parentID: resolvedParentID,
                tier: tier,
                colorHex: chosenColor,
                isSummary: isSummary,
                frame: .zero
            )
            nodes.append(node)
            topicOrder.append(cleanLabel)
            addedNodes.append(id)

            if let resolvedParentID, resolvedParentID != id {
                let edgeID = "\(resolvedParentID)->\(id)"
                if !edges.contains(where: { $0.id == edgeID }) {
                    edges.append(DiagramEdge(id: edgeID, fromID: resolvedParentID, toID: id, label: nil))
                    addedEdges += 1
                }
            }
        }

        revision += 1
        relayout()
        return DiagramRevision(
            revision: revision,
            addedNodes: addedNodes,
            updatedNodes: updatedNodes,
            addedEdges: addedEdges,
            viewport: viewport
        )
    }

    @discardableResult
    mutating func reviseNode(matching query: String, newLabel: String, colorHex: String? = nil) throws -> DiagramRevision {
        guard isDrawing else {
            throw UserIssue("Live diagram drawing is stopped. Start drawing again to revise items.")
        }
        let key = Self.nodeID(for: query)
        guard let index = nodes.firstIndex(where: { $0.id == key || $0.label.localizedCaseInsensitiveCompare(query) == .orderedSame }) else {
            throw UserIssue("No diagram node named \"\(query)\" to revise.")
        }
        let clean = newLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { throw UserIssue("Updated diagram label cannot be empty.") }
        nodes[index].label = clean
        if let colorHex { nodes[index].colorHex = colorHex }
        revision += 1
        relayout()
        return DiagramRevision(
            revision: revision,
            addedNodes: [],
            updatedNodes: [nodes[index].id],
            addedEdges: 0,
            viewport: viewport
        )
    }

    /// Lays the topics out as a tree: each topic sits centred over the topics under it, and a lone child sits
    /// straight under its parent. Siblings keep the order they were added in, so a new topic only widens the
    /// rows it joins and never reorders what is already drawn. Summaries take a row of their own below the tree.
    mutating func relayout() {
        let cardWidth: CGFloat = 196
        let cardHeight: CGFloat = 64
        let hGap: CGFloat = 32
        let vGap: CGFloat = 76
        let marginX: CGFloat = 48
        let marginY: CGFloat = 64

        let all = nodes
        let index = Dictionary(uniqueKeysWithValues: all.indices.map { (all[$0].id, $0) })
        // A topic hangs under its parent unless the parent is missing or the chain of parents loops back on itself.
        func hasParent(_ node: Int) -> Bool {
            var seen: Set<Int> = [node]
            var current = node
            while let parentID = all[current].parentID, let parent = index[parentID] {
                guard seen.insert(parent).inserted else { return false }
                current = parent
            }
            return all[node].parentID.flatMap { index[$0] } != nil
        }
        let attached = Set(all.indices.filter(hasParent))
        var children: [Int: [Int]] = [:]
        for node in all.indices where attached.contains(node) {
            if let parentID = all[node].parentID, let parent = index[parentID] { children[parent, default: []].append(node) }
        }
        let loose = all.indices.filter { !attached.contains($0) }
        let roots = loose.filter { !all[$0].isSummary || children[$0] != nil }
        let summaries = loose.filter { all[$0].isSummary && children[$0] == nil }

        func rowWidth(_ row: [CGFloat]) -> CGFloat {
            row.reduce(0, +) + CGFloat(max(0, row.count - 1)) * hGap
        }
        var widths: [Int: CGFloat] = [:]
        func width(_ node: Int) -> CGFloat {
            if let known = widths[node] { return known }
            let kids = children[node] ?? []
            let total = max(cardWidth, rowWidth(kids.map(width)))
            widths[node] = total
            return total
        }

        var frames: [Int: CGRect] = [:]
        var depths: [Int: Int] = [:]
        func place(_ node: Int, from left: CGFloat, depth: Int) {
            let span = width(node)
            frames[node] = CGRect(x: left + (span - cardWidth) / 2, y: marginY + CGFloat(depth) * (cardHeight + vGap),
                                  width: cardWidth, height: cardHeight)
            depths[node] = depth
            let kids = children[node] ?? []
            var x = left + (span - rowWidth(kids.map(width))) / 2
            for kid in kids {
                place(kid, from: x, depth: depth + 1)
                x += width(kid) + hGap
            }
        }

        let forest = rowWidth(roots.map(width))
        let summaryRow = rowWidth(summaries.map { _ in cardWidth })
        let canvasWidth = max(960, max(forest, summaryRow) + 2 * marginX)
        var x = (canvasWidth - forest) / 2
        for root in roots {
            place(root, from: x, depth: 0)
            x += width(root) + hGap
        }
        let summaryDepth = (depths.values.max() ?? -1) + 1
        x = (canvasWidth - summaryRow) / 2
        for summary in summaries {
            frames[summary] = CGRect(x: x, y: marginY + CGFloat(summaryDepth) * (cardHeight + vGap),
                                     width: cardWidth, height: cardHeight)
            depths[summary] = summaryDepth
            x += cardWidth + hGap
        }

        for node in nodes.indices {
            if let frame = frames[node] { nodes[node].frame = frame }
            if let depth = depths[node] { nodes[node].tier = depth }
        }
        let rows = (depths.values.max() ?? -1) + 1
        let bottom = marginY + CGFloat(rows) * cardHeight + CGFloat(max(0, rows - 1)) * vGap + marginY
        viewport = CGRect(x: 0, y: 0, width: canvasWidth, height: max(560, bottom))
    }

    func excalidrawJSON() throws -> Data {
        var elements: [[String: Any]] = []
        let now = Int(Date().timeIntervalSince1970 * 1000)

        for (index, node) in nodes.enumerated() {
            let rectID = "rect-\(node.id)"
            let textID = "text-\(node.id)"
            elements.append([
                "id": rectID,
                "type": "rectangle",
                "x": node.frame.origin.x,
                "y": node.frame.origin.y,
                "width": node.frame.size.width,
                "height": node.frame.size.height,
                "angle": 0,
                "strokeColor": node.colorHex,
                "backgroundColor": node.isSummary ? "#FEE2E2" : "#EFF6FF",
                "fillStyle": "solid",
                "strokeWidth": 2,
                "roughness": 1,
                "opacity": 100,
                "version": revision + 1,
                "versionNonce": 1000 + index,
                "isDeleted": false,
                "boundElements": [["id": textID, "type": "text"]],
                "updated": now
            ])
            elements.append([
                "id": textID,
                "type": "text",
                "x": node.frame.origin.x + 12,
                "y": node.frame.origin.y + 18,
                "width": node.frame.size.width - 24,
                "height": 28,
                "angle": 0,
                "strokeColor": node.isSummary ? "#991B1B" : "#0F172A",
                "backgroundColor": "transparent",
                "text": node.label,
                "fontSize": 18,
                "fontFamily": 1,
                "textAlign": "center",
                "verticalAlign": "middle",
                "containerId": rectID,
                "version": revision + 1,
                "versionNonce": 2000 + index,
                "isDeleted": false,
                "updated": now
            ])
        }

        let byID = Dictionary(uniqueKeysWithValues: nodes.map { ($0.id, $0) })
        for (index, edge) in edges.enumerated() {
            guard let source = byID[edge.fromID], let target = byID[edge.toID] else { continue }
            let startX = source.frame.midX
            let startY = source.frame.maxY
            let dx = target.frame.midX - startX
            let dy = target.frame.minY - startY
            elements.append([
                "id": "arrow-\(edge.id)",
                "type": "arrow",
                "x": startX,
                "y": startY,
                "width": abs(dx),
                "height": abs(dy),
                "angle": 0,
                "strokeColor": "#475569",
                "backgroundColor": "transparent",
                "strokeWidth": 2,
                "roughness": 1,
                "opacity": 100,
                "points": [[0, 0], [dx, dy]],
                "startBinding": ["elementId": "rect-\(source.id)", "focus": 0, "gap": 4],
                "endBinding": ["elementId": "rect-\(target.id)", "focus": 0, "gap": 4],
                "endArrowhead": "arrow",
                "version": revision + 1,
                "versionNonce": 3000 + index,
                "isDeleted": false,
                "updated": now
            ])
        }

        let payload: [String: Any] = [
            "type": "excalidraw",
            "version": 2,
            "source": "airglide",
            "elements": elements,
            "appState": [
                "viewBackgroundColor": "#ffffff",
                "gridSize": NSNull(),
                "airglideTitle": title,
                "airglideRevision": revision
            ],
            "files": [:]
        ]
        return try JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted, .sortedKeys])
    }

    static func nodeID(for label: String) -> String {
        let lower = label.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        let scalars = lower.unicodeScalars.map { CharacterSet.alphanumerics.contains($0) ? Character($0) : "-" }
        let collapsed = String(scalars).replacingOccurrences(of: "-+", with: "-", options: .regularExpression)
            .trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return collapsed.isEmpty ? "node" : collapsed
    }
}

struct DiagramArt: View {
    let diagram: LiveDiagram

    var body: some View {
        let width = max(960, diagram.viewport.width)
        let height = max(560, diagram.viewport.height)
        let byID = Dictionary(uniqueKeysWithValues: diagram.nodes.map { ($0.id, $0) })

        ZStack(alignment: .topLeading) {
            Color.white

            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text(diagram.title)
                        .font(.system(size: 24, weight: .semibold))
                        .foregroundStyle(Color(red: 0.06, green: 0.09, blue: 0.16))
                    Spacer()
                    Text(diagram.isDrawing ? "LIVE · rev \(diagram.revision)" : "STOPPED · rev \(diagram.revision)")
                        .font(.system(size: 13, weight: .bold))
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(diagram.isDrawing ? Color.green.opacity(0.18) : Color.gray.opacity(0.2), in: Capsule())
                        .foregroundStyle(diagram.isDrawing ? Color.green.opacity(0.9) : Color.secondary)
                }
                .padding(.horizontal, 28)
                .padding(.top, 18)
                Spacer()
            }

            ForEach(diagram.edges) { edge in
                if let source = byID[edge.fromID], let target = byID[edge.toID] {
                    Path { path in
                        path.move(to: CGPoint(x: source.frame.midX, y: source.frame.maxY))
                        path.addLine(to: CGPoint(x: target.frame.midX, y: target.frame.minY))
                    }
                    .stroke(Color(red: 0.35, green: 0.42, blue: 0.52), style: StrokeStyle(lineWidth: 2, lineCap: .round))
                }
            }

            ForEach(diagram.nodes) { node in
                let stroke = Color(hex: node.colorHex)
                RoundedRectangle(cornerRadius: 12)
                    .fill(node.isSummary ? Color.red.opacity(0.10) : Color.blue.opacity(0.08))
                    .overlay(RoundedRectangle(cornerRadius: 12).stroke(stroke, lineWidth: 2))
                    .overlay {
                        Text(node.label)
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(node.isSummary ? Color.red : Color(red: 0.06, green: 0.09, blue: 0.16))
                            .multilineTextAlignment(.center)
                            .lineLimit(2)
                            .minimumScaleFactor(0.6)
                            .padding(.horizontal, 10)
                    }
                    .frame(width: node.frame.width, height: node.frame.height)
                    .offset(x: node.frame.minX, y: node.frame.minY)
            }
        }
        .frame(width: width, height: height)
        // The diagram is a white page in light and dark mode alike, so its window and its PNG match.
        .environment(\.colorScheme, .light)
    }
}

// MARK: - SD-58 · Reference, Freehand Portrait & Persistent Annotations

struct PortraitRegions: Codable, Equatable, Sendable {
    let canvasSize: CGSize
    let referenceRegion: CGRect
    let drawingRegion: CGRect
    let annotationRegion: CGRect

    static let standard = PortraitRegions(
        canvasSize: CGSize(width: 1040, height: 620),
        referenceRegion: CGRect(x: 24, y: 76, width: 280, height: 500),
        drawingRegion: CGRect(x: 324, y: 76, width: 420, height: 500),
        annotationRegion: CGRect(x: 764, y: 76, width: 252, height: 500)
    )

    var areDisjoint: Bool {
        !referenceRegion.intersects(drawingRegion) &&
        !referenceRegion.intersects(annotationRegion) &&
        !drawingRegion.intersects(annotationRegion)
    }
}

struct ReferenceSnapshot: Codable, Equatable, Sendable {
    let id: UUID
    let subject: String
    let capturedAt: Date
    let imagePath: String
    let pixelSize: CGSize
    let countdownSeconds: Int
    let tickIntervals: [TimeInterval]
}

enum PortraitFeatureKind: String, Codable, Equatable, CaseIterable, Sendable {
    case head, hair, eyes, glasses, darkGlasses, nose, mouth, moustache, collar, custom

    var layerKey: String {
        switch self {
        case .glasses, .darkGlasses:
            return "eyewear"
        default:
            return rawValue
        }
    }
}

struct FreehandStroke: Codable, Equatable, Sendable {
    let points: [CGPoint]
    let colorHex: String
    let lineWidth: Double
}

struct PortraitFeature: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let kind: PortraitFeatureKind
    let label: String
    let strokes: [FreehandStroke]

    init(kind: PortraitFeatureKind, id: String? = nil, label: String? = nil, strokes: [FreehandStroke]) {
        self.kind = kind
        self.id = id ?? kind.layerKey
        self.label = label ?? kind.rawValue
        self.strokes = strokes
    }

    static func preset(_ kind: PortraitFeatureKind) -> PortraitFeature {
        switch kind {
        case .head:
            let points = (0...24).map { idx -> CGPoint in
                let angle = Double(idx) / 24.0 * 2.0 * .pi
                return CGPoint(x: 0.50 + 0.22 * cos(angle), y: 0.44 + 0.26 * sin(angle))
            }
            return PortraitFeature(kind: .head, label: "Head", strokes: [
                FreehandStroke(points: points, colorHex: "#111827", lineWidth: 3.0)
            ])
        case .hair:
            return PortraitFeature(kind: .hair, label: "Hair", strokes: [
                FreehandStroke(points: [
                    CGPoint(x: 0.28, y: 0.36), CGPoint(x: 0.31, y: 0.22), CGPoint(x: 0.42, y: 0.16),
                    CGPoint(x: 0.54, y: 0.15), CGPoint(x: 0.66, y: 0.20), CGPoint(x: 0.72, y: 0.35)
                ], colorHex: "#1F2937", lineWidth: 4.0)
            ])
        case .eyes:
            return PortraitFeature(kind: .eyes, label: "Eyes", strokes: [
                FreehandStroke(points: [CGPoint(x: 0.40, y: 0.42), CGPoint(x: 0.44, y: 0.42)], colorHex: "#111827", lineWidth: 4.5),
                FreehandStroke(points: [CGPoint(x: 0.56, y: 0.42), CGPoint(x: 0.60, y: 0.42)], colorHex: "#111827", lineWidth: 4.5)
            ])
        case .glasses:
            return PortraitFeature(kind: .glasses, label: "Glasses", strokes: [
                FreehandStroke(points: [
                    CGPoint(x: 0.35, y: 0.39), CGPoint(x: 0.47, y: 0.39), CGPoint(x: 0.47, y: 0.46),
                    CGPoint(x: 0.35, y: 0.46), CGPoint(x: 0.35, y: 0.39)
                ], colorHex: "#111827", lineWidth: 2.5),
                FreehandStroke(points: [CGPoint(x: 0.47, y: 0.42), CGPoint(x: 0.53, y: 0.42)], colorHex: "#111827", lineWidth: 2.5),
                FreehandStroke(points: [
                    CGPoint(x: 0.53, y: 0.39), CGPoint(x: 0.65, y: 0.39), CGPoint(x: 0.65, y: 0.46),
                    CGPoint(x: 0.53, y: 0.46), CGPoint(x: 0.53, y: 0.39)
                ], colorHex: "#111827", lineWidth: 2.5)
            ])
        case .darkGlasses:
            return PortraitFeature(kind: .darkGlasses, label: "Dark glasses", strokes: [
                FreehandStroke(points: [
                    CGPoint(x: 0.34, y: 0.38), CGPoint(x: 0.48, y: 0.38), CGPoint(x: 0.48, y: 0.47),
                    CGPoint(x: 0.34, y: 0.47), CGPoint(x: 0.34, y: 0.38)
                ], colorHex: "#000000", lineWidth: 6.5),
                FreehandStroke(points: [CGPoint(x: 0.48, y: 0.42), CGPoint(x: 0.52, y: 0.42)], colorHex: "#000000", lineWidth: 4.0),
                FreehandStroke(points: [
                    CGPoint(x: 0.52, y: 0.38), CGPoint(x: 0.66, y: 0.38), CGPoint(x: 0.66, y: 0.47),
                    CGPoint(x: 0.52, y: 0.47), CGPoint(x: 0.52, y: 0.38)
                ], colorHex: "#000000", lineWidth: 6.5)
            ])
        case .nose:
            return PortraitFeature(kind: .nose, label: "Nose", strokes: [
                FreehandStroke(points: [CGPoint(x: 0.50, y: 0.44), CGPoint(x: 0.49, y: 0.53), CGPoint(x: 0.52, y: 0.54)],
                               colorHex: "#111827", lineWidth: 2.5)
            ])
        case .mouth:
            return PortraitFeature(kind: .mouth, label: "Mouth", strokes: [
                FreehandStroke(points: [CGPoint(x: 0.42, y: 0.60), CGPoint(x: 0.50, y: 0.63), CGPoint(x: 0.58, y: 0.60)],
                               colorHex: "#111827", lineWidth: 2.8)
            ])
        case .moustache:
            return PortraitFeature(kind: .moustache, label: "Moustache", strokes: [
                FreehandStroke(points: [
                    CGPoint(x: 0.41, y: 0.58), CGPoint(x: 0.46, y: 0.55), CGPoint(x: 0.50, y: 0.57),
                    CGPoint(x: 0.54, y: 0.55), CGPoint(x: 0.59, y: 0.58)
                ], colorHex: "#111827", lineWidth: 4.5)
            ])
        case .collar:
            return PortraitFeature(kind: .collar, label: "Collar", strokes: [
                FreehandStroke(points: [
                    CGPoint(x: 0.28, y: 0.80), CGPoint(x: 0.41, y: 0.72), CGPoint(x: 0.50, y: 0.78),
                    CGPoint(x: 0.59, y: 0.72), CGPoint(x: 0.72, y: 0.80)
                ], colorHex: "#1F2937", lineWidth: 3.2)
            ])
        case .custom:
            return PortraitFeature(kind: .custom, id: "custom-\(UUID().uuidString.prefix(4))", label: "Stroke", strokes: [])
        }
    }

    static var basePortrait: [PortraitFeature] {
        [.head, .hair, .eyes, .glasses, .nose, .mouth, .collar].map(preset)
    }
}

struct CanvasAnnotation: Codable, Equatable, Identifiable, Sendable {
    enum Kind: String, Codable, Equatable, Sendable {
        case note, task, transcript
    }

    let id: UUID
    let kind: Kind
    var text: String
    let createdAt: Date
    var completed: Bool

    init(id: UUID = UUID(), kind: Kind = .note, text: String, createdAt: Date = Date(), completed: Bool = false) {
        self.id = id
        self.kind = kind
        self.text = text
        self.createdAt = createdAt
        self.completed = completed
    }
}

struct PortraitCanvas: Codable, Equatable, Sendable {
    let regions: PortraitRegions
    var subject: String
    private(set) var reference: ReferenceSnapshot?
    private(set) var features: [PortraitFeature]
    private(set) var annotations: [CanvasAnnotation]
    private(set) var annotationCaptureEnabled: Bool
    private(set) var revision: Int
    private var history: [[PortraitFeature]]

    init(subject: String = "Subject", regions: PortraitRegions = .standard) {
        self.regions = regions
        self.subject = subject
        self.reference = nil
        self.features = []
        self.annotations = []
        self.annotationCaptureEnabled = true
        self.revision = 0
        self.history = []
    }

    mutating func setReference(_ snapshot: ReferenceSnapshot) {
        reference = snapshot
        subject = snapshot.subject
        revision += 1
    }

    mutating func setPortrait(subject: String? = nil, features newFeatures: [PortraitFeature]) {
        history.append(features)
        if let subject, !subject.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            self.subject = subject.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        var deduplicated: [PortraitFeature] = []
        for feature in newFeatures {
            if let existing = deduplicated.firstIndex(where: { $0.id == feature.id }) {
                deduplicated[existing] = feature
            } else {
                deduplicated.append(feature)
            }
        }
        features = deduplicated
        revision += 1
    }

    mutating func revise(add: [PortraitFeature] = [], remove: [PortraitFeatureKind] = []) {
        history.append(features)
        let removeKeys = Set(remove.map(\.layerKey))
        features.removeAll { removeKeys.contains($0.id) || remove.contains($0.kind) }
        for feature in add {
            if let existing = features.firstIndex(where: { $0.id == feature.id }) {
                features[existing] = feature
            } else {
                features.append(feature)
            }
        }
        revision += 1
    }

    mutating func clearDrawing() {
        history.append(features)
        features = []
        revision += 1
    }

    @discardableResult
    mutating func undoDrawing() -> Bool {
        guard let previous = history.popLast() else { return false }
        features = previous
        revision += 1
        return true
    }

    @discardableResult
    mutating func addAnnotation(_ text: String, kind: CanvasAnnotation.Kind = .note) throws -> CanvasAnnotation {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw UserIssue("Annotation text cannot be empty.") }
        if kind == .transcript && !annotationCaptureEnabled {
            throw UserIssue("Transcript annotation capture is stopped. Earlier annotations remain preserved.")
        }
        let item = CanvasAnnotation(kind: kind, text: trimmed)
        annotations.append(item)
        revision += 1
        return item
    }

    mutating func setAnnotationCapture(enabled: Bool) {
        annotationCaptureEnabled = enabled
    }

    func svgData() -> Data {
        let box = regions.drawingRegion
        var lines: [String] = [
            #"<svg xmlns="http://www.w3.org/2000/svg" width="\#(Int(box.width))" height="\#(Int(box.height))" viewBox="0 0 \#(Int(box.width)) \#(Int(box.height))">"#,
            "  <rect width=\"100%\" height=\"100%\" fill=\"#FFFFFF\"/>"
        ]
        for feature in features {
            lines.append(#"  <g id="\#(feature.id)">"#)
            for stroke in feature.strokes where stroke.points.count >= 2 {
                let coords = stroke.points.map {
                    String(format: "%.1f,%.1f", $0.x * box.width, $0.y * box.height)
                }.joined(separator: " ")
                lines.append(#"    <polyline fill="none" stroke="\#(stroke.colorHex)" stroke-width="\#(stroke.lineWidth)" stroke-linecap="round" stroke-linejoin="round" points="\#(coords)"/>"#)
            }
            lines.append("  </g>")
        }
        lines.append("</svg>")
        return Data(lines.joined(separator: "\n").utf8)
    }
}

struct PortraitArt: View {
    let canvas: PortraitCanvas

    var body: some View {
        let size = canvas.regions.canvasSize
        ZStack(alignment: .topLeading) {
            Color(red: 0.96, green: 0.97, blue: 0.98)

            HStack {
                Text("Portrait Studio · \(canvas.subject)")
                    .font(.system(size: 24, weight: .semibold))
                    .foregroundStyle(Color(red: 0.08, green: 0.10, blue: 0.14))
                Spacer()
                Text("rev \(canvas.revision) · \(canvas.features.count) layers · \(canvas.annotations.count) notes")
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 24)
            .padding(.top, 22)

            // Reference region
            VStack(alignment: .leading, spacing: 10) {
                Text("REFERENCE")
                    .font(.system(size: 11, weight: .bold))
                    .foregroundStyle(.secondary)
                if let reference = canvas.reference {
                    if let nsImage = NSImage(contentsOfFile: reference.imagePath) {
                        Image(nsImage: nsImage)
                            .resizable()
                            .scaledToFit()
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                    } else {
                        RoundedRectangle(cornerRadius: 8)
                            .fill(Color.gray.opacity(0.18))
                            .overlay(Text(reference.subject).font(.headline))
                    }
                    Text("\(reference.subject) · \(Int(reference.pixelSize.width))×\(Int(reference.pixelSize.height))")
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                } else {
                    RoundedRectangle(cornerRadius: 8)
                        .strokeBorder(style: StrokeStyle(lineWidth: 1.5, dash: [6]))
                        .foregroundStyle(.secondary.opacity(0.5))
                        .overlay(Text("No reference captured").font(.system(size: 13)).foregroundStyle(.secondary))
                }
            }
            .padding(14)
            .frame(width: canvas.regions.referenceRegion.width, height: canvas.regions.referenceRegion.height, alignment: .topLeading)
            .background(.white, in: RoundedRectangle(cornerRadius: 12))
            .offset(x: canvas.regions.referenceRegion.minX, y: canvas.regions.referenceRegion.minY)

            // Freehand drawing region
            ZStack(alignment: .topLeading) {
                RoundedRectangle(cornerRadius: 12).fill(.white)
                let box = canvas.regions.drawingRegion
                ForEach(canvas.features) { feature in
                    ForEach(Array(feature.strokes.enumerated()), id: \.offset) { _, stroke in
                        Path { path in
                            for (idx, pt) in stroke.points.enumerated() {
                                let p = CGPoint(x: pt.x * box.width, y: pt.y * box.height)
                                if idx == 0 { path.move(to: p) } else { path.addLine(to: p) }
                            }
                        }
                        .stroke(Color(hex: stroke.colorHex),
                                style: StrokeStyle(lineWidth: stroke.lineWidth, lineCap: .round, lineJoin: .round))
                    }
                }
            }
            .frame(width: canvas.regions.drawingRegion.width, height: canvas.regions.drawingRegion.height)
            .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.black.opacity(0.12), lineWidth: 1))
            .offset(x: canvas.regions.drawingRegion.minX, y: canvas.regions.drawingRegion.minY)

            // Persistent annotation region
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("ANNOTATIONS")
                        .font(.system(size: 11, weight: .bold))
                        .foregroundStyle(.secondary)
                    Spacer()
                    if !canvas.annotationCaptureEnabled {
                        Text("PAUSED")
                            .font(.system(size: 10, weight: .bold))
                            .foregroundStyle(.orange)
                    }
                }
                if canvas.annotations.isEmpty {
                    Text("Persistent notes and task list stay separate from portrait revisions.")
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(canvas.annotations) { item in
                        HStack(alignment: .top, spacing: 6) {
                            Text(item.kind == .task ? (item.completed ? "[x]" : "[ ]") : "•")
                                .font(.system(size: 12, weight: .bold))
                            Text(item.text)
                                .font(.system(size: 13))
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .foregroundStyle(Color(red: 0.12, green: 0.15, blue: 0.20))
                    }
                }
                Spacer()
            }
            .padding(14)
            .frame(width: canvas.regions.annotationRegion.width, height: canvas.regions.annotationRegion.height, alignment: .topLeading)
            .background(.white, in: RoundedRectangle(cornerRadius: 12))
            .offset(x: canvas.regions.annotationRegion.minX, y: canvas.regions.annotationRegion.minY)
        }
        .frame(width: size.width, height: size.height)
    }
}

private extension Color {
    init(hex: String) {
        let cleaned = hex.trimmingCharacters(in: CharacterSet(charactersIn: "#"))
        var value: UInt64 = 0
        Scanner(string: cleaned).scanHexInt64(&value)
        let r = Double((value >> 16) & 0xFF) / 255.0
        let g = Double((value >> 8) & 0xFF) / 255.0
        let b = Double(value & 0xFF) / 255.0
        self.init(red: r, green: g, blue: b)
    }
}
