import AppKit
import SwiftUI

struct ChartData: Codable {
    let action: MacCommand.Kind
    let title: String
    let labels: [String]
    let values: [Double]

    init(_ command: MacCommand, previous: ChartData?) throws {
        // A change such as "make it a pie chart" brings no data, so it needs a chart to change.
        guard previous != nil || command.labels != nil || command.values != nil else {
            throw UserIssue("Select a table and say “chart selected table” first.")
        }
        action = command.action
        title = String((command.title ?? previous?.title ?? "Overview").prefix(70))
        labels = command.labels ?? previous?.labels ?? []
        values = command.values ?? previous?.values ?? []
        guard (2...8).contains(labels.count), values.count == labels.count,
              values.allSatisfy({ (0...1e12).contains($0) }), values.reduce(0,+) > 0
        else { throw UserIssue("Provide two to eight labeled, nonnegative values.") }
    }

    /// The name the chart is saved under, such as "Pie chart".
    var name: String {
        switch action {
        case .bar: return "Bar chart"
        case .pie: return "Pie chart"
        default: return "Donut chart"
        }
    }

    /// The reply once the chart is open in Preview. It names the kind of chart, so a wrong kind shows at once.
    var previewReply: String {
        "Opened a \(name.lowercased()) of \(title) in Preview"
    }
}

struct ChartArt: View {
    let data: ChartData
    private let colors: [Color] = [
        Color(red: 0.27, green: 0.84, blue: 0.77), Color(red: 0.55, green: 0.55, blue: 1),
        Color(red: 1, green: 0.62, blue: 0.37), Color(red: 0.96, green: 0.4, blue: 0.62),
        .blue, .yellow, .green, .purple
    ]

    private var sum: Double { data.values.reduce(0, +) }
    private var maximum: Double { data.values.max() ?? 1 }

    var body: some View {
        VStack(alignment: .leading, spacing: 40) {
            Text(data.title).font(.system(size: 44, weight: .semibold)).tracking(-1.3)
                .lineLimit(1).minimumScaleFactor(0.5)
            if data.action == .bar { bars } else { donut }
        }
        .padding(58)
        .frame(width: 1040, height: 620)
        .foregroundStyle(.white)
        .background(LinearGradient(colors: [Color(red: 0.09, green: 0.14, blue: 0.23),
                                           Color(red: 0.04, green: 0.06, blue: 0.12)],
                                   startPoint: .topLeading, endPoint: .bottomTrailing))
    }

    private var bars: some View {
        HStack(alignment: .bottom, spacing: 24) {
            ForEach(data.labels.indices, id: \.self) { index in
                VStack(spacing: 14) {
                    Text(data.values[index].formatted()).font(.system(size: 27, weight: .semibold))
                    RoundedRectangle(cornerRadius: 12).fill(colors[index].gradient)
                        .frame(maxWidth: 142).frame(height: max(1, 314 * data.values[index] / maximum))
                    Text(data.labels[index]).font(.system(size: 21, weight: .medium)).opacity(0.85)
                }
                .frame(maxWidth: .infinity).lineLimit(1).minimumScaleFactor(0.45)
            }
        }
    }

    /// The width of the ring of slices and its inset in the 316 point circle. A donut's ring is 63 points wide.
    /// A pie's ring is as wide as its own circle, so it fills the donut's outer edge to the center and leaves no hole.
    private var ring: (width: CGFloat, inset: CGFloat) {
        data.action == .pie ? (189.5, 63.25) : (63, 0)
    }

    /// A donut, or a pie when the chart is one: the same slices, colors and legend, without the hole and its total.
    private var donut: some View {
        HStack(spacing: 82) {
            ZStack {
                ForEach(data.labels.indices, id: \.self) { index in
                    let start = data.values.prefix(index).reduce(0,+) / sum
                    let end = start + data.values[index] / sum
                    Circle().trim(from: start, to: max(start, end - 0.004))
                        .stroke(colors[index], lineWidth: ring.width).rotationEffect(.degrees(-90))
                        .padding(ring.inset)
                }
                if data.action != .pie {
                    VStack {
                        Text("Total").font(.title2).opacity(0.7)
                        Text(sum.formatted()).font(.system(size: 43, weight: .semibold))
                            .lineLimit(1).minimumScaleFactor(0.4).frame(width: 224)
                    }
                }
            }.frame(width: 316, height: 316).padding(32)
            VStack(spacing: 17) {
                ForEach(data.labels.indices, id: \.self) { index in
                    HStack(spacing: 16) {
                        Circle().fill(colors[index]).frame(width: 15)
                        Text(data.labels[index])
                        Spacer()
                        Text(data.values[index].formatted()).bold()
                        Text((data.values[index] / sum).formatted(.percent.precision(.fractionLength(1))))
                            .opacity(0.72).frame(width: 95, alignment: .trailing)
                    }
                }
            }.font(.system(size: 22)).lineLimit(1).minimumScaleFactor(0.5)
        }
    }
}

enum RouteUnit: String, Codable, Equatable, Sendable {
    case miles, kilometers, feet, meters

    var symbol: String {
        switch self {
        case .miles: return "mi"
        case .kilometers: return "km"
        case .feet: return "ft"
        case .meters: return "m"
        }
    }

    var isDistance: Bool { self == .miles || self == .kilometers }
    var isElevation: Bool { self == .feet || self == .meters }

    func convert(_ value: Double, to target: RouteUnit) -> Double? {
        if self == target { return value }
        switch (self, target) {
        case (.miles, .kilometers): return value * 1.609344
        case (.kilometers, .miles): return value / 1.609344
        case (.feet, .meters): return value * 0.3048
        case (.meters, .feet): return value / 0.3048
        default: return nil
        }
    }
}

struct ElevationPoint: Codable, Equatable, Sendable {
    let distance: Double
    let elevation: Double
}

struct OverlayBand: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let label: String
    let detail: String?
    let start: Double
    let end: Double
    let unit: RouteUnit?

    init(id: String? = nil, label: String, detail: String? = nil, start: Double, end: Double, unit: RouteUnit? = nil) {
        self.id = id ?? label.lowercased().replacingOccurrences(of: " ", with: "-")
        self.label = label
        self.detail = detail
        self.start = start
        self.end = end
        self.unit = unit
    }
}

struct OverlayValidation: Codable, Equatable, Sendable {
    let isConsistent: Bool
    let bandCount: Int
    let profileDistance: Double
    let profileHighPoint: Double
    let distanceUnit: RouteUnit
    let elevationUnit: RouteUnit
    let mileageMismatch: Double?
    let highPointMismatch: Double?
    let coverageRatio: Double
    let warnings: [String]

    var summary: String {
        let base = "\(bandCount) bands over \(String(format: "%.1f", profileDistance)) \(distanceUnit.symbol) (peak \(Int(profileHighPoint.rounded())) \(elevationUnit.symbol))"
        if warnings.isEmpty {
            return "\(base) — verified consistent."
        }
        return "\(base) — \(warnings.count) warning(s): " + warnings.joined(separator: " ")
    }
}

struct RouteOverlayData: Codable, Equatable, Sendable {
    let title: String
    let distanceUnit: RouteUnit
    let elevationUnit: RouteUnit
    let declaredTotalDistance: Double?
    let declaredHighPoint: Double?
    let profile: [ElevationPoint]
    let bands: [OverlayBand]

    init(title: String,
         distanceUnit: RouteUnit = .miles,
         elevationUnit: RouteUnit = .feet,
         declaredTotalDistance: Double? = nil,
         declaredHighPoint: Double? = nil,
         profile: [ElevationPoint],
         bands: [OverlayBand]) throws {
        let trimmed = String(title.trimmingCharacters(in: .whitespacesAndNewlines).prefix(80))
        guard !trimmed.isEmpty else { throw UserIssue("Route overlay requires a title.") }
        guard distanceUnit.isDistance else { throw UserIssue("Distance unit must be miles or kilometers.") }
        guard elevationUnit.isElevation else { throw UserIssue("Elevation unit must be feet or meters.") }
        guard profile.count >= 2 else { throw UserIssue("Elevation profile requires at least two points.") }
        guard profile.allSatisfy({ $0.distance.isFinite && $0.distance >= 0 && $0.elevation.isFinite }) else {
            throw UserIssue("Elevation points must contain finite values and nonnegative distances.")
        }
        let sorted = profile.sorted { $0.distance < $1.distance }
        guard (sorted.last?.distance ?? 0) > (sorted.first?.distance ?? 0) else {
            throw UserIssue("Elevation profile must span a positive distance.")
        }
        guard !bands.isEmpty, bands.count <= 12 else {
            throw UserIssue("Provide between one and twelve overlay bands.")
        }
        guard bands.allSatisfy({ !$0.label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && $0.start.isFinite && $0.end.isFinite && $0.end > $0.start }) else {
            throw UserIssue("Each overlay band needs a label and a positive start-to-end span.")
        }
        self.title = trimmed
        self.distanceUnit = distanceUnit
        self.elevationUnit = elevationUnit
        self.declaredTotalDistance = declaredTotalDistance
        self.declaredHighPoint = declaredHighPoint
        self.profile = sorted
        self.bands = bands.sorted { $0.start < $1.start }
    }

    func validate() -> OverlayValidation {
        let minDistance = profile.first?.distance ?? 0
        let maxDistance = profile.last?.distance ?? 0
        let profileDistance = max(0, maxDistance - minDistance)
        let profileHighPoint = profile.map(\.elevation).max() ?? 0
        var warnings: [String] = []

        var mileageMismatch: Double?
        if let declaredTotalDistance {
            let delta = abs(declaredTotalDistance - profileDistance)
            if delta > 0.1 {
                mileageMismatch = delta
                warnings.append(
                    String(format: "Route overview (%.1f %@) differs from elevation profile (%.1f %@) by %.1f %@.",
                           declaredTotalDistance, distanceUnit.symbol,
                           profileDistance, distanceUnit.symbol,
                           delta, distanceUnit.symbol)
                )
            }
        }

        var highPointMismatch: Double?
        if let declaredHighPoint {
            let delta = abs(declaredHighPoint - profileHighPoint)
            if delta > 1.0 {
                highPointMismatch = delta
                warnings.append(
                    String(format: "Declared high point (%.0f %@) differs from profile peak (%.0f %@).",
                           declaredHighPoint, elevationUnit.symbol,
                           profileHighPoint, elevationUnit.symbol)
                )
            }
        }

        for band in bands {
            if let bandUnit = band.unit, bandUnit != distanceUnit {
                warnings.append("Band \"\(band.label)\" uses \(bandUnit.symbol) instead of \(distanceUnit.symbol).")
            }
        }

        for index in 1..<bands.count {
            let previous = bands[index - 1]
            let current = bands[index]
            if current.start < previous.end - 0.01 {
                warnings.append("Band \"\(current.label)\" overlaps \"\(previous.label)\".")
            } else if current.start > previous.end + 0.05 {
                warnings.append(
                    String(format: "Gap of %.1f %@ between \"%@\" and \"%@\".",
                           current.start - previous.end, distanceUnit.symbol, previous.label, current.label)
                )
            }
        }

        let bandMin = bands.first?.start ?? minDistance
        let bandMax = bands.last?.end ?? minDistance
        if bandMin > minDistance + 0.1 {
            warnings.append(String(format: "Overlay starts at %.1f %@ after profile start (%.1f %@).",
                                   bandMin, distanceUnit.symbol, minDistance, distanceUnit.symbol))
        }
        if bandMax < maxDistance - 0.1 {
            warnings.append(String(format: "Itinerary ends early at %.1f %@ (profile reaches %.1f %@).",
                                   bandMax, distanceUnit.symbol, maxDistance, distanceUnit.symbol))
        } else if bandMax > maxDistance + 0.1 {
            warnings.append(String(format: "Overlay extends to %.1f %@ past profile end (%.1f %@).",
                                   bandMax, distanceUnit.symbol, maxDistance, distanceUnit.symbol))
        }

        let covered = max(0, min(bandMax, maxDistance) - max(bandMin, minDistance))
        let coverageRatio = profileDistance > 0 ? covered / profileDistance : 0

        return OverlayValidation(
            isConsistent: warnings.isEmpty,
            bandCount: bands.count,
            profileDistance: profileDistance,
            profileHighPoint: profileHighPoint,
            distanceUnit: distanceUnit,
            elevationUnit: elevationUnit,
            mileageMismatch: mileageMismatch,
            highPointMismatch: highPointMismatch,
            coverageRatio: coverageRatio,
            warnings: warnings
        )
    }
}

struct RouteOverlayArt: View {
    let data: RouteOverlayData
    let validation: OverlayValidation

    private let bandColors: [Color] = [
        Color(red: 0.27, green: 0.84, blue: 0.77),
        Color(red: 0.55, green: 0.55, blue: 1.0),
        Color(red: 1.0, green: 0.62, blue: 0.37),
        Color(red: 0.96, green: 0.40, blue: 0.62),
        Color(red: 0.45, green: 0.82, blue: 0.48),
        Color(red: 0.95, green: 0.82, blue: 0.35)
    ]

    init(data: RouteOverlayData) {
        self.data = data
        self.validation = data.validate()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack(alignment: .firstTextBaseline) {
                Text(data.title)
                    .font(.system(size: 36, weight: .semibold))
                    .tracking(-0.8)
                    .lineLimit(1)
                    .minimumScaleFactor(0.5)
                Spacer()
                Text(String(format: "%.1f %@ · Peak %.0f %@",
                            validation.profileDistance, data.distanceUnit.symbol,
                            validation.profileHighPoint, data.elevationUnit.symbol))
                    .font(.system(size: 18, weight: .medium))
                    .opacity(0.8)
            }

            GeometryReader { geometry in
                let plot = CGRect(x: 56, y: 44, width: max(1, geometry.size.width - 76), height: max(1, geometry.size.height - 92))
                let minD = data.profile.first?.distance ?? 0
                let maxD = max(minD + 0.001, data.profile.last?.distance ?? 1)
                let minE = min(0, data.profile.map(\.elevation).min() ?? 0)
                let maxE = max(minE + 1, data.profile.map(\.elevation).max() ?? 1)

                ZStack(alignment: .topLeading) {
                    ForEach(Array(data.bands.enumerated()), id: \.element.id) { index, band in
                        let startFrac = max(0, min(1, (band.start - minD) / (maxD - minD)))
                        let endFrac = max(startFrac, min(1, (band.end - minD) / (maxD - minD)))
                        let x = plot.minX + startFrac * plot.width
                        let w = max(2, (endFrac - startFrac) * plot.width)
                        let color = bandColors[index % bandColors.count]

                        Rectangle()
                            .fill(color.opacity(0.22))
                            .overlay(alignment: .leading) {
                                Rectangle().fill(color.opacity(0.65)).frame(width: 1.5)
                            }
                            .frame(width: w, height: plot.height)
                            .offset(x: x, y: plot.minY)

                        VStack(spacing: 2) {
                            Text(band.label)
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundStyle(color)
                            if let detail = band.detail {
                                Text(detail)
                                    .font(.system(size: 12, weight: .medium))
                                    .foregroundStyle(.white.opacity(0.8))
                            }
                        }
                        .lineLimit(1)
                        .minimumScaleFactor(0.5)
                        .frame(width: max(40, w - 6))
                        .offset(x: x + 3, y: 4)
                    }

                    Path { path in
                        guard let first = data.profile.first else { return }
                        let x0 = plot.minX + ((first.distance - minD) / (maxD - minD)) * plot.width
                        let y0 = plot.maxY - ((first.elevation - minE) / (maxE - minE)) * plot.height
                        path.move(to: CGPoint(x: x0, y: plot.maxY))
                        path.addLine(to: CGPoint(x: x0, y: y0))
                        for point in data.profile.dropFirst() {
                            let x = plot.minX + ((point.distance - minD) / (maxD - minD)) * plot.width
                            let y = plot.maxY - ((point.elevation - minE) / (maxE - minE)) * plot.height
                            path.addLine(to: CGPoint(x: x, y: y))
                        }
                        if let last = data.profile.last {
                            let xl = plot.minX + ((last.distance - minD) / (maxD - minD)) * plot.width
                            path.addLine(to: CGPoint(x: xl, y: plot.maxY))
                        }
                        path.closeSubpath()
                    }
                    .fill(LinearGradient(colors: [.white.opacity(0.28), .white.opacity(0.04)],
                                         startPoint: .top, endPoint: .bottom))

                    Path { path in
                        for (idx, point) in data.profile.enumerated() {
                            let x = plot.minX + ((point.distance - minD) / (maxD - minD)) * plot.width
                            let y = plot.maxY - ((point.elevation - minE) / (maxE - minE)) * plot.height
                            if idx == 0 { path.move(to: CGPoint(x: x, y: y)) }
                            else { path.addLine(to: CGPoint(x: x, y: y)) }
                        }
                    }
                    .stroke(.white, style: StrokeStyle(lineWidth: 3, lineCap: .round, lineJoin: .round))

                    Text(String(format: "%.0f %@", maxE, data.elevationUnit.symbol))
                        .font(.system(size: 13))
                        .opacity(0.7)
                        .offset(x: 0, y: plot.minY - 8)
                    Text(String(format: "%.0f %@", minE, data.elevationUnit.symbol))
                        .font(.system(size: 13))
                        .opacity(0.7)
                        .offset(x: 0, y: plot.maxY - 8)

                    Text(String(format: "%.1f %@", minD, data.distanceUnit.symbol))
                        .font(.system(size: 13))
                        .opacity(0.75)
                        .offset(x: plot.minX, y: plot.maxY + 12)
                    Text(String(format: "%.1f %@", maxD, data.distanceUnit.symbol))
                        .font(.system(size: 13))
                        .opacity(0.75)
                        .offset(x: plot.maxX - 58, y: plot.maxY + 12)
                }
            }

            if !validation.isConsistent, let firstWarning = validation.warnings.first {
                HStack(spacing: 10) {
                    Text("CHECK")
                        .font(.system(size: 12, weight: .bold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(Color.orange.opacity(0.9), in: Capsule())
                        .foregroundStyle(.black)
                    Text(firstWarning)
                        .font(.system(size: 14, weight: .medium))
                        .lineLimit(1)
                        .minimumScaleFactor(0.6)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(Color.orange.opacity(0.16), in: RoundedRectangle(cornerRadius: 10))
            }
        }
        .padding(44)
        .frame(width: 1040, height: 620)
        .foregroundStyle(.white)
        .background(LinearGradient(colors: [Color(red: 0.09, green: 0.14, blue: 0.23),
                                            Color(red: 0.04, green: 0.06, blue: 0.12)],
                                   startPoint: .topLeading, endPoint: .bottomTrailing))
    }
}

enum ChartArtRenderer {
    @MainActor
    static func renderPNG<V: View>(_ view: V, scale: CGFloat = 1.5) throws -> (data: Data, size: CGSize) {
        let renderer = ImageRenderer(content: view)
        renderer.scale = scale
        guard let bitmap = renderer.cgImage,
              let data = NSBitmapImageRep(cgImage: bitmap).representation(using: .png, properties: [:]) else {
            throw UserIssue("Could not render visual to PNG.")
        }
        return (data, CGSize(width: bitmap.width, height: bitmap.height))
    }
}
