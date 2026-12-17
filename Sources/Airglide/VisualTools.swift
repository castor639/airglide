import AppKit
import AVFoundation
import CoreVideo
import CryptoKit
import Foundation
import ScreenCaptureKit
import SwiftUI

struct CapturedRegion: Codable, Equatable, Sendable {
    let url: URL
    let normalizedRect: CGRect
    let pixelSize: CGSize
    let displayID: CGDirectDisplayID
    let sha256Hex: String
    let capturedAt: Date
}

struct RecordedClip: Codable, Equatable, Sendable {
    let url: URL
    let normalizedRect: CGRect
    let requestedDuration: TimeInterval
    let measuredDuration: TimeInterval
    let fileSizeBytes: Int
    let frameCount: Int
    let sha256Hex: String
    let isNewFile: Bool
}

struct DraftTransfer: Codable, Equatable, Sendable {
    let draftURL: URL
    let recipient: String
    let subject: String
    let body: String
    let attachmentURL: URL
    let attachmentContentType: String
    let attachmentSHA256: String
    let isNewAttachment: Bool
    let isSent: Bool
}

protocol ScreenCaptureProvider: Sendable {
    func hasPermission() -> Bool
    func captureRegion(_ normalizedRect: CGRect, on display: Desktop) async throws -> (pngData: Data, pixelSize: CGSize)
}

protocol RegionVideoRecorder: Sendable {
    func recordRegion(_ normalizedRect: CGRect,
                      duration: TimeInterval,
                      on display: Desktop,
                      destination: URL) async throws -> RecordedClip
}

enum VisualGeometry {
    static func validateNormalizedRect(_ rect: CGRect) throws -> CGRect {
        guard rect.origin.x.isFinite, rect.origin.y.isFinite,
              rect.size.width.isFinite, rect.size.height.isFinite,
              rect.origin.x >= 0, rect.origin.y >= 0,
              rect.size.width >= 0.01, rect.size.height >= 0.01,
              rect.maxX <= 1.0001, rect.maxY <= 1.0001 else {
            throw UserIssue("Capture crop region must stay within 0...1 with positive width and height.")
        }
        return CGRect(
            x: rect.origin.x,
            y: rect.origin.y,
            width: min(rect.size.width, 1.0 - rect.origin.x),
            height: min(rect.size.height, 1.0 - rect.origin.y)
        )
    }

    static func sha256Hex(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }
}

struct LiveScreenCaptureProvider: ScreenCaptureProvider {
    func hasPermission() -> Bool {
        CGPreflightScreenCaptureAccess()
    }

    func captureRegion(_ normalizedRect: CGRect, on display: Desktop) async throws -> (pngData: Data, pixelSize: CGSize) {
        try Task.checkCancellation()
        guard hasPermission() else {
            throw UserIssue("Allow Screen Recording in System Settings before capturing a screen region.")
        }
        let region = try VisualGeometry.validateNormalizedRect(normalizedRect)
        guard CGDisplayBounds(display.id) == display.bounds else {
            throw UserIssue("Display target changed before capture. Retry on the active display.")
        }
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        try Task.checkCancellation()
        guard let scDisplay = content.displays.first(where: { $0.displayID == display.id }) else {
            throw UserIssue("Target display is no longer available.")
        }
        let excludedApps = content.applications.filter { $0.processID == getpid() }
        let filter = SCContentFilter(display: scDisplay, excludingApplications: excludedApps, exceptingWindows: [])
        let config = SCStreamConfiguration()
        config.width = max(1, Int(display.bounds.width.rounded()))
        config.height = max(1, Int(display.bounds.height.rounded()))
        config.showsCursor = false

        let fullImage = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        try Task.checkCancellation()
        guard CGDisplayBounds(display.id) == display.bounds else {
            throw UserIssue("Display target changed during capture.")
        }

        let cropPixels = CGRect(
            x: (region.origin.x * CGFloat(fullImage.width)).rounded(.down),
            y: (region.origin.y * CGFloat(fullImage.height)).rounded(.down),
            width: max(1, (region.size.width * CGFloat(fullImage.width)).rounded()),
            height: max(1, (region.size.height * CGFloat(fullImage.height)).rounded())
        ).intersection(CGRect(x: 0, y: 0, width: fullImage.width, height: fullImage.height))

        guard cropPixels.width >= 1, cropPixels.height >= 1,
              let cropped = fullImage.cropping(to: cropPixels),
              let png = NSBitmapImageRep(cgImage: cropped).representation(using: .png, properties: [:]) else {
            throw UserIssue("Could not crop captured region to PNG.")
        }
        return (png, CGSize(width: cropped.width, height: cropped.height))
    }
}

struct LiveRegionVideoRecorder: RegionVideoRecorder {
    private let capture: any ScreenCaptureProvider
    private let fps: Int

    init(capture: any ScreenCaptureProvider = LiveScreenCaptureProvider(), fps: Int = 10) {
        self.capture = capture
        self.fps = max(1, min(30, fps))
    }

    func recordRegion(_ normalizedRect: CGRect,
                      duration: TimeInterval,
                      on display: Desktop,
                      destination: URL) async throws -> RecordedClip {
        try Task.checkCancellation()
        guard duration >= 0.5, duration <= 30.0 else {
            throw UserIssue("Region recording duration must be between 0.5 and 30 seconds.")
        }
        let region = try VisualGeometry.validateNormalizedRect(normalizedRect)
        guard capture.hasPermission() else {
            throw UserIssue("Allow Screen Recording in System Settings before recording a region.")
        }

        let totalFrames = max(2, Int((duration * Double(fps)).rounded()))
        let frameIntervalNs = UInt64(1_000_000_000 / fps)

        let first = try await capture.captureRegion(region, on: display)
        let width = max(2, Int(first.pixelSize.width) & ~1)
        let height = max(2, Int(first.pixelSize.height) & ~1)

        if FileManager.default.fileExists(atPath: destination.path) {
            try FileManager.default.removeItem(at: destination)
        }

        let writer = try AVAssetWriter(outputURL: destination, fileType: .mov)
        let settings: [String: Any] = [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: width,
            AVVideoHeightKey: height
        ]
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
        input.expectsMediaDataInRealTime = true
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: input,
            sourcePixelBufferAttributes: [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32ARGB,
                kCVPixelBufferWidthKey as String: width,
                kCVPixelBufferHeightKey as String: height
            ]
        )
        guard writer.canAdd(input) else { throw UserIssue("Could not configure video writer.") }
        writer.add(input)
        guard writer.startWriting() else {
            throw UserIssue(writer.error?.localizedDescription ?? "Could not start region recording.")
        }
        writer.startSession(atSourceTime: .zero)

        var writtenFrames = 0
        do {
            for frameIndex in 0..<totalFrames {
                try Task.checkCancellation()
                let frameData: Data
                if frameIndex == 0 {
                    frameData = first.pngData
                } else {
                    try await Task.sleep(nanoseconds: frameIntervalNs)
                    try Task.checkCancellation()
                    frameData = try await capture.captureRegion(region, on: display).pngData
                }
                guard let image = NSImage(data: frameData)?.cgImage(forProposedRect: nil, context: nil, hints: nil),
                      let pixelBuffer = Self.pixelBuffer(from: image, width: width, height: height) else {
                    throw UserIssue("Could not encode video frame \(frameIndex + 1).")
                }
                while !input.isReadyForMoreMediaData {
                    try Task.checkCancellation()
                    try await Task.sleep(nanoseconds: 5_000_000)
                }
                let pts = CMTime(value: CMTimeValue(frameIndex), timescale: CMTimeScale(fps))
                if adaptor.append(pixelBuffer, withPresentationTime: pts) {
                    writtenFrames += 1
                }
            }
        } catch {
            input.markAsFinished()
            writer.cancelWriting()
            try? FileManager.default.removeItem(at: destination)
            throw error
        }

        input.markAsFinished()
        await writer.finishWriting()
        guard writer.status == .completed else {
            try? FileManager.default.removeItem(at: destination)
            throw UserIssue(writer.error?.localizedDescription ?? "Region recording did not complete.")
        }

        let asset = AVURLAsset(url: destination)
        let loadedDuration = try await asset.load(.duration)
        let measured = loadedDuration.seconds.isFinite ? loadedDuration.seconds : 0
        let fileData = try Data(contentsOf: destination)
        guard !fileData.isEmpty else {
            throw UserIssue("Recorded clip file is empty.")
        }
        return RecordedClip(
            url: destination,
            normalizedRect: region,
            requestedDuration: duration,
            measuredDuration: measured,
            fileSizeBytes: fileData.count,
            frameCount: writtenFrames,
            sha256Hex: VisualGeometry.sha256Hex(fileData),
            isNewFile: true
        )
    }

    private static func pixelBuffer(from image: CGImage, width: Int, height: Int) -> CVPixelBuffer? {
        var buffer: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault, width, height, kCVPixelFormatType_32ARGB,
            [kCVPixelBufferCGImageCompatibilityKey: true, kCVPixelBufferCGBitmapContextCompatibilityKey: true] as CFDictionary,
            &buffer
        )
        guard status == kCVReturnSuccess, let pixelBuffer = buffer else { return nil }
        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, []) }
        guard let context = CGContext(
            data: CVPixelBufferGetBaseAddress(pixelBuffer),
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: CVPixelBufferGetBytesPerRow(pixelBuffer),
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue
        ) else { return nil }
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return pixelBuffer
    }
}

enum MailDraftBuilder {
    static func writeUnsentDraft(recipient rawRecipient: String,
                                 subject rawSubject: String,
                                 body: String,
                                 attachmentURL: URL,
                                 contentType: String,
                                 inlineImage: Bool,
                                 quotedAttachmentHashes: Set<String>,
                                 draftDirectory: URL) throws -> DraftTransfer {
        let recipient = EmailAddress.lowercasingDomain(sanitizeHeader(rawRecipient))
        guard !recipient.isEmpty else {
            throw UserIssue("Specify a recipient before creating a Mail draft.")
        }
        let subject = sanitizeHeader(rawSubject.isEmpty ? "Visual attachment" : rawSubject)
        let attachmentData = try Data(contentsOf: attachmentURL)
        guard !attachmentData.isEmpty else {
            throw UserIssue("Attachment file is empty and cannot be transferred to a draft.")
        }

        let sha = VisualGeometry.sha256Hex(attachmentData)
        let isNewAttachment = !quotedAttachmentHashes.contains(sha)
        let filename = sanitizeHeader(attachmentURL.lastPathComponent)
        let boundary = "AirglideDraft-\(UUID().uuidString.prefix(12))"
        let contentID = "airglide-\(sha.prefix(12))@local"
        let base64 = attachmentData.base64EncodedString(options: [.lineLength76Characters, .endLineWithCarriageReturn])

        var lines: [String] = [
            "To: \(recipient)",
            "Subject: \(subject)",
            "MIME-Version: 1.0",
            "X-Unsent: 1",
            "X-Airglide-Review-Required: true"
        ]

        if inlineImage {
            lines.append("Content-Type: multipart/related; boundary=\"\(boundary)\"")
            lines.append("")
            lines.append("--\(boundary)")
            lines.append("Content-Type: text/html; charset=utf-8")
            lines.append("Content-Transfer-Encoding: 8bit")
            lines.append("")
            let escapedBody = body
                .replacingOccurrences(of: "&", with: "&amp;")
                .replacingOccurrences(of: "<", with: "&lt;")
                .replacingOccurrences(of: ">", with: "&gt;")
                .replacingOccurrences(of: "\n", with: "<br>")
            lines.append("<html><body><p>\(escapedBody)</p><p><img src=\"cid:\(contentID)\" alt=\"\(filename)\"/></p></body></html>")
            lines.append("")
            lines.append("--\(boundary)")
            lines.append("Content-Type: \(contentType); name=\"\(filename)\"")
            lines.append("Content-Transfer-Encoding: base64")
            lines.append("Content-ID: <\(contentID)>")
            lines.append("Content-Disposition: inline; filename=\"\(filename)\"")
            lines.append("")
            lines.append(base64)
            lines.append("--\(boundary)--")
        } else {
            lines.append("Content-Type: multipart/mixed; boundary=\"\(boundary)\"")
            lines.append("")
            lines.append("--\(boundary)")
            lines.append("Content-Type: text/plain; charset=utf-8")
            lines.append("Content-Transfer-Encoding: 8bit")
            lines.append("")
            lines.append(body)
            lines.append("")
            lines.append("--\(boundary)")
            lines.append("Content-Type: \(contentType); name=\"\(filename)\"")
            lines.append("Content-Transfer-Encoding: base64")
            lines.append("Content-Disposition: attachment; filename=\"\(filename)\"")
            lines.append("")
            lines.append(base64)
            lines.append("--\(boundary)--")
        }

        try FileManager.default.createDirectory(at: draftDirectory, withIntermediateDirectories: true)
        let draftURL = draftDirectory.appendingPathComponent("Draft-\(UUID().uuidString.prefix(8)).eml")
        let payload = Data(lines.joined(separator: "\r\n").utf8)
        try payload.write(to: draftURL, options: .atomic)

        return DraftTransfer(
            draftURL: draftURL,
            recipient: recipient,
            subject: subject,
            body: body,
            attachmentURL: attachmentURL,
            attachmentContentType: contentType,
            attachmentSHA256: sha,
            isNewAttachment: isNewAttachment,
            isSent: false
        )
    }

    private static func sanitizeHeader(_ value: String) -> String {
        value.replacingOccurrences(of: "[\r\n]+", with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

enum VisualIntent: Equatable, Sendable {
    case applyRouteOverlay(summary: String)
    case clearRouteOverlay
    case validateRouteOverlay
    case captureRegion(rect: CGRect, recipient: String?, body: String?)
    case transferLastCaptureToMail(recipient: String, body: String?)
    case recordRegionVideo(rect: CGRect, duration: TimeInterval, recipient: String?)
    case startLiveDiagram(title: String?)
    case stopLiveDiagram
    case addDiagramTopic(label: String, parent: String?, isSummary: Bool)
    case reviseDiagramTopic(from: String, to: String)
    case exportDiagram(format: DiagramExportFormat)
    case countdownReference(subject: String, seconds: Int, region: CGRect)
    case drawPortrait(subject: String?)
    case revisePortrait(add: [PortraitFeatureKind], remove: [PortraitFeatureKind])
    case undoPortrait
    case addAnnotation(text: String, kind: CanvasAnnotation.Kind)
    case stopAnnotationCapture

    /// - Parameter diagramActive: true while a live diagram is drawing. Then "add speech under voice control" adds a
    ///   topic without the "add to diagram" lead-in.
    static func parse(_ raw: String, diagramActive: Bool = false) -> VisualIntent? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let lower = trimmed.lowercased()
        let cleaned = CommandPhrase.normalized(trimmed)

        // SD-32: Stop drawing must be checked first and strictly scoped.
        if cleaned == "stop drawing" ||
           cleaned == "stop drawing in excalidraw" ||
           cleaned == "stop live diagram" ||
           cleaned == "stop diagramming" {
            return .stopLiveDiagram
        }

        if cleaned == "stop portrait transcription" ||
           cleaned == "stop canvas annotations" ||
           cleaned == "stop transcribing annotations" {
            return .stopAnnotationCapture
        }

        // SD-29: Route / elevation overlay
        if cleaned == "clear elevation overlay" || cleaned == "clear route overlay" || cleaned == "remove elevation overlay" {
            return .clearRouteOverlay
        }
        if cleaned == "validate elevation overlay" || cleaned == "check elevation overlay" || cleaned == "check route overlay" {
            return .validateRouteOverlay
        }
        if (lower.contains("overlay") && (lower.contains("elevation") || lower.contains("route profile") || lower.contains("terrain"))) ||
           lower.hasPrefix("route overlay") {
            return .applyRouteOverlay(summary: trimmed)
        }

        // SD-30: Region video recording
        if let recordMatch = parseRecordIntent(trimmed, lower: lower) {
            return recordMatch
        }

        // SD-30: Region capture & Mail draft transfer
        if lower.hasPrefix("transfer screenshot to mail") || lower.hasPrefix("attach screenshot to mail") {
            let recipient = extractRecipient(from: trimmed) ?? "Draft"
            let body = extractBody(from: trimmed)
            return .transferLastCaptureToMail(recipient: recipient, body: body)
        }
        if lower.contains("take a screenshot of") ||
           lower.hasPrefix("screenshot this chart") ||
           lower.hasPrefix("capture region") ||
           lower.hasPrefix("capture screenshot of") {
            let rect = extractNormalizedRect(from: trimmed) ?? CGRect(x: 0.05, y: 0.10, width: 0.90, height: 0.78)
            let recipient = extractRecipient(from: trimmed)
            let body = extractBody(from: trimmed)
            return .captureRegion(rect: rect, recipient: recipient, body: body)
        }

        // SD-32: Live diagramming. People say "start a live diagram" as often as "start live diagram".
        if lower.contains("draw what we talk about") ||
           lower.range(of: #"^(?:(?:please|can you|could you)\s+)?(?:start|open)\s+(?:(?:a|the)\s+)?live\s+diagram"#,
                       options: .regularExpression) != nil ||
           lower.hasPrefix("start diagram in excalidraw") {
            let title = extractLiveDiagramTitle(trimmed)
            return .startLiveDiagram(title: title)
        }
        if let topic = diagramTopic(trimmed) {
            return topic
        }
        if diagramActive, let topic = bareDiagramTopic(trimmed) {
            return topic
        }
        if let regex = try? NSRegularExpression(pattern: #"(?i)^(?:revise|update) diagram(?: node)?\s+(.+?)\s+to\s+(.+)$"#),
           let match = regex.firstMatch(in: trimmed, range: NSRange(trimmed.startIndex..., in: trimmed)),
           let fromRange = Range(match.range(at: 1), in: trimmed),
           let toRange = Range(match.range(at: 2), in: trimmed) {
            let from = String(trimmed[fromRange]).trimmingCharacters(in: .whitespacesAndNewlines)
            let to = String(trimmed[toRange]).trimmingCharacters(in: .whitespacesAndNewlines)
            if !from.isEmpty && !to.isEmpty {
                return .reviseDiagramTopic(from: from, to: to)
            }
        }
        if cleaned == "export diagram" || cleaned == "export the diagram" || cleaned == "export excalidraw" || cleaned == "save excalidraw" {
            return .exportDiagram(format: .excalidraw)
        }
        // Whisper writes "PNG" as "ping", "pinge" or "p.n.g.", and people say "image" or "picture" too. Any run of
        // spaces counts as one, as in the exact phrases.
        let spaced = trimmed.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if spaced.range(of: #"(?i)^(?:(?:please|can you|could you) )?(?:export|save) (?:the )?diagram (?:as|to) (?:an? )?(?:p\s*\.?\s*n\s*\.?\s*g|pinge?|image|picture)(?: file)?[\s.,!?;:]*$"#,
                        options: .regularExpression) != nil {
            return .exportDiagram(format: .png)
        }

        // SD-58: Countdown reference, freehand portrait, live revision, annotations
        if let regex = try? NSRegularExpression(pattern: #"(?i)^(?:give\s+([a-z0-9 _'-]+?)\s+a\s+countdown(?:\s+of\s+(\d+))?|countdown(?:\s+(\d+))?\s+(?:for\s+)?([a-z0-9 _'-]+)|(?:capture|replace)\s+reference(?:\s+for\s+([a-z0-9 _'-]+))?)"#),
           let match = regex.firstMatch(in: trimmed, range: NSRange(trimmed.startIndex..., in: trimmed)) {
            let subject: String
            let seconds: Int
            if let r = Range(match.range(at: 1), in: trimmed) {
                subject = String(trimmed[r]).trimmingCharacters(in: .whitespacesAndNewlines)
                seconds = Range(match.range(at: 2), in: trimmed).flatMap { Int(trimmed[$0]) } ?? 3
            } else if let r = Range(match.range(at: 4), in: trimmed) {
                subject = String(trimmed[r]).trimmingCharacters(in: .whitespacesAndNewlines)
                seconds = Range(match.range(at: 3), in: trimmed).flatMap { Int(trimmed[$0]) } ?? 3
            } else if let r = Range(match.range(at: 5), in: trimmed) {
                subject = String(trimmed[r]).trimmingCharacters(in: .whitespacesAndNewlines)
                seconds = 0
            } else {
                subject = "Subject"
                seconds = 0
            }
            let region = extractNormalizedRect(from: trimmed) ?? CGRect(x: 0.04, y: 0.12, width: 0.34, height: 0.48)
            return .countdownReference(subject: subject, seconds: max(0, min(10, seconds)), region: region)
        }

        if cleaned == "undo portrait" || cleaned == "undo portrait revision" {
            return .undoPortrait
        }

        if lower.contains("freehand portrait") || lower.hasPrefix("draw a portrait") || lower.hasPrefix("draw portrait") {
            let subject = extractPortraitSubject(from: trimmed)
            return .drawPortrait(subject: subject)
        }

        if lower.contains("portrait") && (lower.contains("add ") || lower.contains("give ") || lower.contains("remove ") || lower.contains("revise ")) {
            let (added, removed) = extractPortraitRevisions(from: lower)
            if !added.isEmpty || !removed.isEmpty {
                return .revisePortrait(add: added, remove: removed)
            }
        }

        if let prefix = trimmed.range(of: #"(?i)^add canvas (note|task)(?:\s*[:,]\s*|\s+)"#, options: .regularExpression) {
            let header = String(trimmed[prefix]).lowercased()
            let text = String(trimmed[prefix.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty {
                return .addAnnotation(text: text, kind: header.contains("task") ? .task : .note)
            }
        }
        if let prefix = trimmed.range(of: #"(?i)^transcribe to canvas(?:\s*[:,]\s*|\s+)"#, options: .regularExpression) {
            let text = String(trimmed[prefix.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty {
                return .addAnnotation(text: text, kind: .transcript)
            }
        }

        return nil
    }

    private static func parseRecordIntent(_ trimmed: String, lower: String) -> VisualIntent? {
        guard lower.contains("record ") && (lower.contains("region") || lower.contains("video") || lower.contains("animation") || lower.contains("second")) else {
            return nil
        }
        let duration: TimeInterval
        if let regex = try? NSRegularExpression(pattern: #"(?i)(\d+(?:\.\d+)?)\s*[-]?\s*(?:second|sec|s\b)"#),
           let match = regex.firstMatch(in: trimmed, range: NSRange(trimmed.startIndex..., in: trimmed)),
           let range = Range(match.range(at: 1), in: trimmed),
           let parsed = Double(trimmed[range]) {
            duration = parsed
        } else {
            duration = 3.0
        }
        let rect = extractNormalizedRect(from: trimmed) ?? CGRect(x: 0.05, y: 0.10, width: 0.90, height: 0.78)
        let recipient = extractRecipient(from: trimmed)
        return .recordRegionVideo(rect: rect, duration: duration, recipient: recipient)
    }

    private static func extractNormalizedRect(from text: String) -> CGRect? {
        guard let regex = try? NSRegularExpression(pattern: #"(?<!\d)(0?\.\d+|1(?:\.0+)?|0)\s*,\s*(0?\.\d+|1(?:\.0+)?|0)\s*,\s*(0?\.\d+|1(?:\.0+)?)\s*,\s*(0?\.\d+|1(?:\.0+)?)"#),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              let r1 = Range(match.range(at: 1), in: text),
              let r2 = Range(match.range(at: 2), in: text),
              let r3 = Range(match.range(at: 3), in: text),
              let r4 = Range(match.range(at: 4), in: text),
              let x = Double(text[r1]), let y = Double(text[r2]),
              let w = Double(text[r3]), let h = Double(text[r4]) else { return nil }
        return CGRect(x: x, y: y, width: w, height: h)
    }

    private static func extractRecipient(from text: String) -> String? {
        let patterns = [
            #"(?i)(?:reply to|email to|mail to|for)\s+([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})"#,
            #"(?i)(?:reply to|email to|mail to|for)\s+([A-Z][A-Za-z0-9' -]{1,32}?)(?=\s+(?:saying|with|about)\b|[.!?]|$)"#
        ]
        for pattern in patterns {
            if let regex = try? NSRegularExpression(pattern: pattern),
               let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
               let range = Range(match.range(at: 1), in: text) {
                let candidate = String(text[range]).trimmingCharacters(in: .whitespacesAndNewlines)
                if !candidate.isEmpty { return candidate }
            }
        }
        return nil
    }

    private static func extractBody(from text: String) -> String? {
        guard let regex = try? NSRegularExpression(pattern: #"(?i)\bsaying\s+(.+)$"#),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              let range = Range(match.range(at: 1), in: text) else { return nil }
        let body = String(text[range]).trimmingCharacters(in: .whitespacesAndNewlines)
        return body.isEmpty ? nil : body
    }

    /// A lead-in before a diagram topic. Speech recognizers rarely write the colon after it, so a comma, a period or
    /// a space counts too, and Whisper writes "add to diagram" as "add to the diagram" or "diagram topics". Every
    /// lead-in says "to diagram" or "diagram topic": "add a diagram" and "add the diagram" begin ordinary requests,
    /// such as "Add a diagram of the release flow" or "Add the diagram, then export it", so they lead to no topic.
    private struct DiagramLead: Sendable {
        let pattern: String
        let summary: Bool
    }

    private static let diagramLeads = [
        DiagramLead(pattern: #"add\s+(?:red\s+)?summary\s+to\s+(?:the\s+)?diagram"#, summary: true),
        DiagramLead(pattern: #"(?:add\s+to\s+(?:the\s+)?diagram|diagram\s+topics?)"#, summary: false)
    ]

    /// The topic spoken after a diagram lead-in, or nil when the words add no topic.
    private static func diagramTopic(_ text: String) -> VisualIntent? {
        for lead in diagramLeads {
            guard let regex = try? NSRegularExpression(pattern: "(?i)^" + lead.pattern + #"(\s*[:,.]\s*|\s+)"#),
                  let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
                  let whole = Range(match.range, in: text),
                  let mark = Range(match.range(at: 1), in: text) else { continue }
            let rest = String(text[whole.upperBound...])
            // A colon is typed on purpose. After anything else, words that carry on a request are no topic.
            if !text[mark].contains(":") && continuesRequest(rest) { continue }
            if !lead.summary, let under = rest.range(of: #"(?i)\s+under\s+"#, options: .regularExpression) {
                let label = topicLabel(String(rest[..<under.lowerBound]))
                let parent = topicLabel(String(rest[under.upperBound...]))
                if !label.isEmpty { return .addDiagramTopic(label: label, parent: parent.isEmpty ? nil : parent, isSummary: false) }
            } else {
                let label = topicLabel(rest)
                if !label.isEmpty { return .addDiagramTopic(label: label, parent: nil, isSummary: lead.summary) }
            }
        }
        return nil
    }

    /// A topic said without a lead-in, as "add speech under voice control" or "add audio", read only while a live diagram
    /// is drawing. Words that begin an ordinary request are no topic: an article, as in "add a reminder", or words such
    /// as "to", "and" or "it", as in "add this to the email" or "add 2 and 2".
    private static func bareDiagramTopic(_ text: String) -> VisualIntent? {
        // "Add 2 plus 2" is a sum even while a diagram draws.
        if SpokenSum.command(text) != nil { return nil }
        let request = CommandPhrase.droppingClosers(text)
        guard let regex = try? NSRegularExpression(pattern: #"(?i)^(?:(?:please|can you|could you) +)?add +(.+?)(?: +under +(.+?))?[.!?]*$"#),
              let match = regex.firstMatch(in: request, range: NSRange(request.startIndex..., in: request)),
              let labelRange = Range(match.range(at: 1), in: request) else { return nil }
        let label = topicLabel(String(request[labelRange]))
        var parent = Range(match.range(at: 2), in: request).map { topicLabel(String(request[$0])) }
        if let given = parent, given.lowercased().hasPrefix("the ") { parent = String(given.dropFirst(4)) }
        let stops: Set<String> = ["a", "an", "the", "to", "into", "onto", "from", "with", "and", "then", "it", "this", "that",
                                  "these", "those", "me", "my", "of", "for", "in", "on", "under", "diagram", "chart", "tab", "window",
                                  "page", "file", "note", "email", "document", "folder"]
        func plain(_ words: String) -> Bool {
            let list = words.lowercased().split(separator: " ").map(String.init)
            return !list.isEmpty && list.count <= 4 && !list.contains(where: stops.contains)
        }
        guard plain(label), parent.map(plain) ?? true else { return nil }
        return .addDiagramTopic(label: label, parent: parent, isSummary: false)
    }

    /// True when the words after a lead-in carry on a request instead of naming a topic: "of the login flow",
    /// "to the email", "showing the steps", or only "please".
    private static func continuesRequest(_ text: String) -> Bool {
        let words = CommandPhrase.normalized(text)
        if ["please", "thanks", "thank you", "now", "too", "also", "as well"].contains(words) { return true }
        return words.range(of: #"^(?:to|into|onto|of|for|from|about|with|showing|that|which)(?![\w'-])"#,
                           options: .regularExpression) != nil
    }

    /// A diagram topic as spoken, without the sentence punctuation a speech recognizer ends it with.
    private static func topicLabel(_ text: String) -> String {
        text.trimmingCharacters(in: CharacterSet(charactersIn: ".,!?;:").union(.whitespacesAndNewlines))
    }

    private static func extractAfterColon(_ text: String) -> String? {
        guard let idx = text.firstIndex(of: ":") else { return nil }
        let tail = String(text[text.index(after: idx)...]).trimmingCharacters(in: .whitespacesAndNewlines)
        return tail.isEmpty ? nil : tail
    }

    // A title follows the colon, or the comma a speech recognizer writes in its place right after
    // the lead-in: "Start live diagram, Roadmap". Other commas stay part of the request, so
    // "draw what we talk about in a graphical way, live" keeps the default title.
    private static func extractLiveDiagramTitle(_ text: String) -> String? {
        if text.contains(":") { return extractAfterColon(text) }
        guard let lead = text.range(of: #"(?i)^(?:(?:please|can you|could you)\s+)?(?:(?:start|open)\s+(?:(?:a|the)\s+)?live\s+diagram|start diagram in excalidraw)\s*,"#,
                                    options: .regularExpression) else { return nil }
        let tail = String(text[lead.upperBound...]).trimmingCharacters(in: .whitespacesAndNewlines)
        return tail.isEmpty ? nil : tail
    }

    private static func extractPortraitSubject(from text: String) -> String? {
        guard let regex = try? NSRegularExpression(pattern: #"(?i)portrait\s+of\s+([A-Za-z0-9 _'-]{1,32})"#),
              let match = regex.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              let range = Range(match.range(at: 1), in: text) else { return nil }
        let subject = String(text[range]).trimmingCharacters(in: .whitespacesAndNewlines)
        return subject.isEmpty ? nil : subject
    }

    private static func extractPortraitRevisions(from lower: String) -> (add: [PortraitFeatureKind], remove: [PortraitFeatureKind]) {
        let isRemove = lower.contains("remove ") || lower.contains("without ")
        var kinds: [PortraitFeatureKind] = []
        if lower.contains("moustache") || lower.contains("mustache") { kinds.append(.moustache) }
        if lower.contains("dark glasses") || lower.contains("sunglasses") {
            kinds.append(.darkGlasses)
        } else if lower.contains("glasses") {
            kinds.append(.glasses)
        }
        if lower.contains("collar") { kinds.append(.collar) }
        if lower.contains("hair") { kinds.append(.hair) }
        return isRemove ? ([], kinds) : (kinds, [])
    }
}

@MainActor
final class VisualTools {
    private let captureProvider: any ScreenCaptureProvider
    private let videoRecorder: any RegionVideoRecorder
    private let customOutputDirectory: URL?
    private let sleep: @Sendable (Duration) async throws -> Void
    private var sessionFolder: URL?

    private(set) var routeOverlay: RouteOverlayData?
    private(set) var lastValidation: OverlayValidation?
    private(set) var diagram = LiveDiagram()
    private(set) var portrait = PortraitCanvas()
    private(set) var lastCapture: CapturedRegion?
    private(set) var lastClip: RecordedClip?
    private(set) var lastDraft: DraftTransfer?
    private(set) var lastArtifactURL: URL?
    private(set) var quotedAttachmentHashes: Set<String> = []

    init() {
        let liveCapture = LiveScreenCaptureProvider()
        self.captureProvider = liveCapture
        self.videoRecorder = LiveRegionVideoRecorder(capture: liveCapture)
        self.customOutputDirectory = nil
        self.sleep = { try await Task.sleep(for: $0) }
    }

    init(capture: any ScreenCaptureProvider,
         recorder: any RegionVideoRecorder,
         outputDirectory: URL? = nil,
         sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }) {
        self.captureProvider = capture
        self.videoRecorder = recorder
        self.customOutputDirectory = outputDirectory
        self.sleep = sleep
    }

    func fork() -> VisualTools {
        let copy = VisualTools(
            capture: captureProvider,
            recorder: videoRecorder,
            outputDirectory: customOutputDirectory,
            sleep: sleep
        )
        copy.sessionFolder = sessionFolder
        copy.routeOverlay = routeOverlay
        copy.lastValidation = lastValidation
        copy.diagram = diagram
        copy.portrait = portrait
        copy.lastCapture = lastCapture
        copy.lastClip = lastClip
        copy.lastDraft = lastDraft
        copy.lastArtifactURL = lastArtifactURL
        copy.quotedAttachmentHashes = quotedAttachmentHashes
        return copy
    }

    static func accepts(_ input: String) -> Bool {
        VisualIntent.parse(input) != nil
    }

    func registerQuotedAttachmentHash(_ sha256Hex: String) {
        quotedAttachmentHashes.insert(sha256Hex)
    }

    /// Runs a visual request. A request that starts or changes the live diagram shows the new diagram in its
    /// window on the desk as soon as the change is made, before the reply.
    func perform(_ input: String, display: Desktop, drawings: DrawingDesk? = nil) async throws -> String {
        try Task.checkCancellation()
        guard let intent = VisualIntent.parse(input, diagramActive: diagram.isDrawing) else {
            throw UserIssue("VisualTools did not recognize an actionable visual command.")
        }

        switch intent {
        case .clearRouteOverlay:
            return clearRouteOverlay()

        case .validateRouteOverlay:
            guard let routeOverlay else {
                throw UserIssue("No active route overlay to validate.")
            }
            let validation = routeOverlay.validate()
            lastValidation = validation
            return validation.summary

        case .applyRouteOverlay:
            guard let routeOverlay else {
                throw UserIssue("Provide elevation profile points and itinerary bands before rendering the route overlay.")
            }
            let result = try applyRouteOverlay(routeOverlay)
            return "Rendered \(routeOverlay.title) to \(result.url.lastPathComponent). \(result.validation.summary)"

        case .captureRegion(let rect, let recipient, let body):
            let captured = try await captureRegion(rect, display: display, retries: 1)
            if let recipient {
                let draft = try transferCaptureToDraft(
                    captured,
                    recipient: recipient,
                    subject: routeOverlay?.title ?? "Captured chart",
                    body: body ?? "Attached captured region for review."
                )
                return "Captured \(Int(captured.pixelSize.width))×\(Int(captured.pixelSize.height)) region and saved unsent draft for \(draft.recipient) at \(draft.draftURL.lastPathComponent)."
            }
            return "Captured \(Int(captured.pixelSize.width))×\(Int(captured.pixelSize.height)) region to \(captured.url.lastPathComponent)."

        case .transferLastCaptureToMail(let recipient, let body):
            guard let lastCapture else {
                throw UserIssue("Capture a screen region before transferring it to a Mail draft.")
            }
            let draft = try transferCaptureToDraft(
                lastCapture,
                recipient: recipient,
                subject: routeOverlay?.title ?? "Captured chart",
                body: body ?? "Attached captured region for review."
            )
            return "Saved unsent draft for \(draft.recipient) at \(draft.draftURL.lastPathComponent) (inline image verified, not sent)."

        case .recordRegionVideo(let rect, let duration, let recipient):
            let result = try await recordRegionVideo(rect, duration: duration, display: display, recipient: recipient, subject: "Region recording")
            let measured = String(format: "%.2f", result.clip.measuredDuration)
            if let draft = result.draft {
                return "Recorded \(measured)s clip (\(CountPhrase.of(result.clip.fileSizeBytes, "byte"))) and saved unsent draft for \(draft.recipient) at \(draft.draftURL.lastPathComponent)."
            }
            return "Recorded \(measured)s clip (\(CountPhrase.of(result.clip.fileSizeBytes, "byte"))) to \(result.clip.url.lastPathComponent)."

        case .startLiveDiagram(let title):
            let reply = startLiveDiagram(title: title)
            drawings?.show(.diagram(diagram), on: display)
            return reply

        case .stopLiveDiagram:
            let reply = stopLiveDiagram()
            // Stopping marks an open window as stopped, but opens no window of its own.
            if drawings?.isShowing(.diagram) == true { drawings?.show(.diagram(diagram), on: display) }
            return reply

        case .addDiagramTopic(let label, let parent, let isSummary):
            let rev = try ingestDiscussionTopic(label, parent: parent, isSummary: isSummary)
            drawings?.show(.diagram(diagram), on: display)
            return topicReply(rev, label: label, parent: parent, isSummary: isSummary)

        case .reviseDiagramTopic(let from, let to):
            let rev = try diagram.reviseNode(matching: from, newLabel: to)
            drawings?.show(.diagram(diagram), on: display)
            let renamed = diagram.nodes.first { rev.updatedNodes.contains($0.id) }?.label ?? to
            return "Renamed \(from) to \(renamed)."

        case .exportDiagram(let format):
            let url = try exportDiagram(format: format)
            return "Saved the diagram with \(CountPhrase.of(diagram.nodes.count, "topic")) as \(url.lastPathComponent)."

        case .countdownReference(let subject, let seconds, let region):
            let snapshot = try await runCountdownAndCaptureReference(subject: subject, seconds: seconds, region: region, display: display)
            return "Captured reference for \(snapshot.subject) (\(Int(snapshot.pixelSize.width))×\(Int(snapshot.pixelSize.height))) after \(snapshot.countdownSeconds)s countdown."

        case .drawPortrait(let subject):
            let url = try drawPortrait(subject: subject, features: PortraitFeature.basePortrait)
            return "Drew freehand portrait of \(portrait.subject) (\(CountPhrase.of(portrait.features.count, "layer"))) at \(url.lastPathComponent)."

        case .revisePortrait(let addKinds, let removeKinds):
            let addedFeatures = addKinds.map(PortraitFeature.preset)
            let url = try revisePortrait(add: addedFeatures, remove: removeKinds)
            return "Revised portrait of \(portrait.subject) (rev \(portrait.revision), \(CountPhrase.of(portrait.features.count, "layer")), \(CountPhrase.of(portrait.annotations.count, "persistent note"))) at \(url.lastPathComponent)."

        case .undoPortrait:
            guard portrait.undoDrawing() else {
                throw UserIssue("No earlier portrait revision to undo.")
            }
            let url = try renderPortraitArtifacts()
            return "Undid last portrait revision (rev \(portrait.revision)) at \(url.lastPathComponent)."

        case .addAnnotation(let text, let kind):
            let item = try addAnnotation(text, kind: kind)
            return "Saved \(item.kind.rawValue) annotation (\(portrait.annotations.count) total)."

        case .stopAnnotationCapture:
            return setAnnotationCapture(enabled: false)
        }
    }

    // MARK: - SD-29 · Route & Elevation Overlay API

    func applyRouteOverlay(_ overlay: RouteOverlayData) throws -> (url: URL, validation: OverlayValidation) {
        try Task.checkCancellation()
        let validation = overlay.validate()
        let rendered = try ChartArtRenderer.renderPNG(RouteOverlayArt(data: overlay))
        let url = try writeArtifact(rendered.data, prefix: "Route-Overlay", ext: "png")
        // Replace previous overlay cleanly (revision without accumulation).
        routeOverlay = overlay
        lastValidation = validation
        lastArtifactURL = url
        return (url, validation)
    }

    func clearRouteOverlay() -> String {
        routeOverlay = nil
        lastValidation = nil
        return "Cleared route overlay."
    }

    // MARK: - SD-30 · Region Capture, Recording & Controlled Draft Transfer API

    func captureRegion(_ normalizedRect: CGRect,
                       display: Desktop,
                       retries: Int = 1) async throws -> CapturedRegion {
        try Task.checkCancellation()
        let region = try VisualGeometry.validateNormalizedRect(normalizedRect)
        guard captureProvider.hasPermission() else {
            throw UserIssue("Allow Screen Recording in System Settings before capturing a screen region.")
        }

        let maxAttempts = max(1, retries + 1)
        var lastError: Error?
        for attempt in 0..<maxAttempts {
            try Task.checkCancellation()
            do {
                let result = try await captureProvider.captureRegion(region, on: display)
                guard !result.pngData.isEmpty, result.pixelSize.width >= 1, result.pixelSize.height >= 1 else {
                    throw UserIssue("Captured region returned empty image data.")
                }
                let url = try writeArtifact(result.pngData, prefix: "Region-Capture", ext: "png")
                let captured = CapturedRegion(
                    url: url,
                    normalizedRect: region,
                    pixelSize: result.pixelSize,
                    displayID: display.id,
                    sha256Hex: VisualGeometry.sha256Hex(result.pngData),
                    capturedAt: Date()
                )
                lastCapture = captured
                lastArtifactURL = url
                return captured
            } catch is CancellationError {
                throw CancellationError()
            } catch {
                lastError = error
                let message = error.localizedDescription.lowercased()
                // Never retry permission denials, invalid crops, or changed display targets.
                if message.contains("permission") || message.contains("screen recording") ||
                   message.contains("display") || message.contains("crop") || attempt == maxAttempts - 1 {
                    throw error
                }
                try await sleep(.milliseconds(50))
            }
        }
        throw lastError ?? UserIssue("Region capture failed.")
    }

    func transferCaptureToDraft(_ capture: CapturedRegion,
                                recipient: String,
                                subject: String,
                                body: String) throws -> DraftTransfer {
        try Task.checkCancellation()
        let draftDir = try ensureOutputFolder().appendingPathComponent("Drafts", isDirectory: true)
        let draft = try MailDraftBuilder.writeUnsentDraft(
            recipient: recipient,
            subject: subject,
            body: body,
            attachmentURL: capture.url,
            contentType: "image/png",
            inlineImage: true,
            quotedAttachmentHashes: quotedAttachmentHashes,
            draftDirectory: draftDir
        )
        lastDraft = draft
        lastArtifactURL = draft.draftURL
        return draft
    }

    func recordRegionVideo(_ normalizedRect: CGRect,
                           duration: TimeInterval,
                           display: Desktop,
                           recipient: String? = nil,
                           subject: String? = nil) async throws -> (clip: RecordedClip, draft: DraftTransfer?) {
        try Task.checkCancellation()
        let region = try VisualGeometry.validateNormalizedRect(normalizedRect)
        guard captureProvider.hasPermission() else {
            throw UserIssue("Allow Screen Recording in System Settings before recording a region.")
        }
        let folder = try ensureOutputFolder()
        let destination = folder.appendingPathComponent("Region-Clip-\(UUID().uuidString.prefix(6)).mov")
        let clip = try await videoRecorder.recordRegion(region, duration: duration, on: display, destination: destination)
        guard FileManager.default.fileExists(atPath: clip.url.path), clip.fileSizeBytes > 0, clip.measuredDuration > 0 else {
            throw UserIssue("Recorded clip could not be verified on disk.")
        }
        lastClip = clip
        lastArtifactURL = clip.url

        var draft: DraftTransfer?
        if let recipient {
            let draftDir = folder.appendingPathComponent("Drafts", isDirectory: true)
            let created = try MailDraftBuilder.writeUnsentDraft(
                recipient: recipient,
                subject: subject ?? "Region recording",
                body: String(format: "Attached %.2fs screen recording for review.", clip.measuredDuration),
                attachmentURL: clip.url,
                contentType: "video/quicktime",
                inlineImage: false,
                quotedAttachmentHashes: quotedAttachmentHashes,
                draftDirectory: draftDir
            )
            lastDraft = created
            draft = created
        }
        return (clip, draft)
    }

    // MARK: - SD-32 · Live Discussion Diagram API

    func startLiveDiagram(title: String? = nil) -> String {
        diagram.start(title: title)
        return "Started the live diagram \(diagram.title). Add topics with “add to diagram”."
    }

    func stopLiveDiagram() -> String {
        diagram.stop()
        return "Stopped the live diagram with \(CountPhrase.of(diagram.nodes.count, "topic"))."
    }

    /// What adding a topic changed, in a sentence that reads well aloud. A parent that was not in the diagram
    /// yet is named as added too, so a misheard parent shows up as a new topic instead of passing unnoticed.
    private func topicReply(_ change: DiagramRevision, label: String, parent: String?, isSummary: Bool) -> String {
        let id = LiveDiagram.nodeID(for: label)
        let name = diagram.nodes.first { $0.id == id }?.label ?? label
        let parentNode = parent.map(LiveDiagram.nodeID(for:)).flatMap { parentID in
            parentID == id ? nil : diagram.nodes.first { $0.id == parentID }
        }
        let newParent = parentNode.map { change.addedNodes.contains($0.id) } ?? false
        if change.addedNodes.contains(id) {
            if isSummary { return "Added the summary \(name)." }
            guard let parentNode else { return "Added \(name)." }
            return newParent ? "Added \(parentNode.label), with \(name) under it." : "Added \(name) under \(parentNode.label)."
        }
        if change.addedEdges > 0, let parentNode {
            return newParent ? "Added \(parentNode.label), with \(name) under it." : "Put \(name) under \(parentNode.label)."
        }
        return isSummary ? "Marked \(name) as a summary." : "Already in the diagram: \(name)."
    }

    func ingestDiscussionTopic(_ label: String,
                               parent: String? = nil,
                               colorHex: String? = nil,
                               isSummary: Bool = false) throws -> DiagramRevision {
        try Task.checkCancellation()
        return try diagram.ingest(label: label, parentLabel: parent, colorHex: colorHex, isSummary: isSummary)
    }

    func exportDiagram(format: DiagramExportFormat) throws -> URL {
        try Task.checkCancellation()
        switch format {
        case .excalidraw:
            let data = try diagram.excalidrawJSON()
            let url = try writeArtifact(data, prefix: "Live-Diagram", ext: "excalidraw")
            lastArtifactURL = url
            return url
        case .png:
            let rendered = try ChartArtRenderer.renderPNG(DiagramArt(diagram: diagram))
            let url = try writeArtifact(rendered.data, prefix: "Live-Diagram", ext: "png")
            lastArtifactURL = url
            return url
        }
    }

    // MARK: - SD-58 · Countdown Reference, Portrait & Persistent Annotations API

    func runCountdownAndCaptureReference(subject: String,
                                         seconds: Int,
                                         region: CGRect,
                                         display: Desktop,
                                         onTick: ((Int) -> Void)? = nil) async throws -> ReferenceSnapshot {
        try Task.checkCancellation()
        let count = max(0, min(10, seconds))
        var intervals: [TimeInterval] = []
        var previous = ContinuousClock.now
        if count > 0 {
            for remaining in stride(from: count, through: 1, by: -1) {
                try Task.checkCancellation()
                onTick?(remaining)
                try await sleep(.seconds(1))
                let now = ContinuousClock.now
                let elapsed = previous.duration(to: now)
                let secs = Double(elapsed.components.seconds) + Double(elapsed.components.attoseconds) / 1e18
                intervals.append(secs)
                previous = now
            }
        }
        let captured = try await captureRegion(region, display: display, retries: 0)
        let snapshot = ReferenceSnapshot(
            id: UUID(),
            subject: subject.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "Subject" : subject,
            capturedAt: captured.capturedAt,
            imagePath: captured.url.path,
            pixelSize: captured.pixelSize,
            countdownSeconds: count,
            tickIntervals: intervals
        )
        portrait.setReference(snapshot)
        return snapshot
    }

    func drawPortrait(subject: String? = nil, features: [PortraitFeature] = PortraitFeature.basePortrait) throws -> URL {
        try Task.checkCancellation()
        portrait.setPortrait(subject: subject, features: features)
        return try renderPortraitArtifacts()
    }

    func revisePortrait(add: [PortraitFeature] = [], remove: [PortraitFeatureKind] = []) throws -> URL {
        try Task.checkCancellation()
        portrait.revise(add: add, remove: remove)
        return try renderPortraitArtifacts()
    }

    func addAnnotation(_ text: String, kind: CanvasAnnotation.Kind = .note) throws -> CanvasAnnotation {
        try Task.checkCancellation()
        return try portrait.addAnnotation(text, kind: kind)
    }

    func setAnnotationCapture(enabled: Bool) -> String {
        portrait.setAnnotationCapture(enabled: enabled)
        return enabled
            ? "Resumed canvas transcript annotation capture."
            : "Stopped new transcript annotations. \(CountPhrase.of(portrait.annotations.count, "existing annotation")) \(portrait.annotations.count == 1 ? "stays" : "stay") preserved."
    }

    func exportPortraitSVG() throws -> URL {
        let data = portrait.svgData()
        let url = try writeArtifact(data, prefix: "Portrait-Vector", ext: "svg")
        lastArtifactURL = url
        return url
    }

    // MARK: - Helpers

    private func renderPortraitArtifacts() throws -> URL {
        let rendered = try ChartArtRenderer.renderPNG(PortraitArt(canvas: portrait))
        let url = try writeArtifact(rendered.data, prefix: "Portrait-Canvas", ext: "png")
        lastArtifactURL = url
        return url
    }

    private func ensureOutputFolder() throws -> URL {
        if let customOutputDirectory {
            try FileManager.default.createDirectory(at: customOutputDirectory, withIntermediateDirectories: true)
            return customOutputDirectory
        }
        if let sessionFolder { return sessionFolder }
        let directory = try FileManager.default.airglideOutputFolder()
            .appendingPathComponent("Visual-\(UUID().uuidString.prefix(6))", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        sessionFolder = directory
        return directory
    }

    private func writeArtifact(_ data: Data, prefix: String, ext: String) throws -> URL {
        let folder = try ensureOutputFolder()
        let url = folder.appendingPathComponent("\(prefix)-\(UUID().uuidString.prefix(6)).\(ext)")
        try data.write(to: url, options: .atomic)
        return url
    }
}
