import SwiftUI

private struct Glass: ViewModifier {
    let active: Bool
    let radius: Double

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            .background {
                shape.fill(.ultraThinMaterial)
                shape.fill(LinearGradient(colors: [.white.opacity(0.60), .white.opacity(0.27)],
                                          startPoint: .topLeading, endPoint: .bottomTrailing))
            }
            .overlay {
                shape.stroke(LinearGradient(colors: [.white.opacity(0.68), .white.opacity(0.1), .white.opacity(0.5)],
                                           startPoint: .top, endPoint: .bottom), lineWidth: 1)
                shape.strokeBorder(active ? Color.white.opacity(0.78) : Color.white.opacity(0.28), lineWidth: 2)
                    .blur(radius: 2).clipShape(shape)
            }
            .shadow(color: .black.opacity(0.14), radius: 7, y: 3)
    }
}

private struct StopButton: View {
    var size: Double = 25
    var action: () -> Void
    var body: some View {
        Button(action: action) {
            Circle().fill(.black.opacity(0.87)).frame(width: size, height: size)
                .overlay(RoundedRectangle(cornerRadius: size * 0.08).fill(.white)
                    .frame(width: size * 0.4, height: size * 0.4))
        }
        .help("Stop").accessibilityLabel("Stop")
    }
}

struct Controls: View {
    @ObservedObject var session: Session
    @ObservedObject var worker: Worker
    let actions: ControlActions
    let fit: (CGSize) -> Void
    @FocusState private var focused: Bool
    @Environment(\.accessibilityReduceMotion) private var reduce
    @State private var visible = false
    @State private var hoveringMark = false
    @State private var isDragging = false

    init(session: Session, worker: Worker, actions: ControlActions = ControlActions(), fit: @escaping (CGSize) -> Void) {
        self.session = session
        self.worker = worker
        self.actions = actions
        self.fit = fit
    }

    private var selected: Bool { worker === session.current }
    private var team: Bool { session.workers.count > 1 }
    private var folded: Bool { !selected || session.compact }
    private var pending: Action? { session.pendingWorker === worker ? session.pending : nil }
    private var busy: Bool { worker.running || (selected && (session.previewing || session.synthesizing)) }
    private var active: Bool { busy || (selected && (session.listening || session.speaking)) }

    private var presentation: StatusPresentation {
        StatusPresentation.resolve(
            workerTitle: worker.title,
            workerProgress: worker.progress,
            workerRunning: worker.running,
            workerCancelled: worker.status == .cancelled,
            workerError: worker.error,
            workerQueue: worker.queueCaption,
            sessionStatus: session.status,
            selected: selected,
            team: team,
            folded: folded,
            pending: pending,
            listening: session.listening,
            speaking: session.speaking,
            synthesizing: session.synthesizing,
            previewing: session.previewing,
            heard: session.lastHeard
        )
    }

    private var hasStatus: Bool { presentation.showBadge }
    private var caption: String { presentation.caption }

    private func stop() {
        if team { session.remove(worker) } else { session.stop() }
    }

    private func denyReview() {
        if let deny = actions.onDenyReview { deny() } else { stop() }
    }

    private func minimize() {
        if team && !worker.running && pending == nil {
            session.remove(worker)
        } else if !folded {
            session.fold()
        } else if let onMinimize = actions.onMinimize {
            onMinimize()
        } else {
            session.fold()
        }
    }

    private func quit() {
        if let onQuit = actions.onQuit { onQuit() } else { NSApp.terminate(nil) }
    }

    private func send() {
        guard selected, !folded else { return }
        session.submit(worker.draft)
    }

    private var motion: Animation { reduce ? .linear(duration: 0.1) : .spring(duration: 0.30, bounce: 0.06) }

    static let markSize: CGFloat = 62
    static let closeOffset: CGFloat = -17
    static let markRowWidth: CGFloat = 110

    private var showCloseAffordance: Bool {
        if team { return !worker.running && pending == nil }
        return hoveringMark && !isDragging
    }

    var body: some View {
        VStack(spacing: 4) {
            Button {
                guard !isDragging else { return }
                session.keepOpen(worker)
                if folded {
                    session.select(worker)
                    session.expand()
                } else {
                    session.fold()
                }
            } label: {
                AnimatedMark(meter: session.meter, state: presentation.state, phaseOffset: worker.phase, listening: selected && session.listening)
                    .frame(width: Self.markSize, height: Self.markSize)
                    .scaleEffect(folded || reduce ? 1 : 0.76, anchor: .top)
                    .scaleEffect(hoveringMark && !isDragging && !reduce ? 1.04 : 1.0)
                    .contentShape(Rectangle())
            }
            .accessibilityLabel(folded ? "Open Airglide" : "Collapse Airglide")
            .simultaneousGesture(
                DragGesture(minimumDistance: 6, coordinateSpace: .global)
                    .onChanged { value in
                        isDragging = true
                        actions.onDrag?(value.translation, false)
                    }
                    .onEnded { value in
                        actions.onDrag?(value.translation, true)
                        isDragging = false
                    }
            )
            .overlay(alignment: .trailing) {
                if team && worker.flight == nil {
                    RestingCursor(phase: worker.phase, running: worker.running)
                        .offset(x: 12, y: 13).allowsHitTesting(false)
                }
            }
            .overlay(alignment: .leading) {
                if showCloseAffordance {
                    Button(action: minimize) {
                        Image(systemName: "xmark.circle.fill").symbolRenderingMode(.palette)
                            .foregroundStyle(.white, .black).font(.system(size: 16))
                            .frame(width: 24, height: 24)
                    }
                    .offset(x: Self.closeOffset, y: 13)
                    .help(team ? "Close \(worker.title)" : (folded ? "Minimize Airglide" : "Collapse Airglide"))
                    .accessibilityLabel(team ? "Close " + worker.title : (folded ? "Minimize Airglide" : "Collapse Airglide"))
                    .transition(reduce ? .opacity : .scale(scale: 0.7).combined(with: .opacity))
                }
            }
            // The row keeps one width whether or not the close affordance shows, so hovering
            // never resizes or moves the panel under the pointer.
            .frame(width: Self.markRowWidth)
            .onHover { hovering in
                withAnimation(reduce ? nil : .easeOut(duration: 0.14)) {
                    hoveringMark = hovering
                }
            }
            .help(worker.title.isEmpty ? "Airglide" : worker.title)
            .contextMenu {
                if team { Button("Stop All", action: session.stop) }
                Button(session.listening ? "Stop Listening" : "Start Listening", action: session.toggleMic)
                if !folded { Button("Fold Command Field", action: session.fold) }
                if let onMinimize = actions.onMinimize {
                    Button("Minimize", action: onMinimize)
                }
                if let onReset = actions.onResetPosition {
                    Button("Reset Position", action: onReset)
                }
                Divider()
                Button("Rules…", action: session.openRules)
                Button("Manage Models…", action: session.openSettings)
                Button("Voice Settings…", action: session.openVoice)
                if let onSendFeedback = actions.onSendFeedback {
                    Button("Send Feedback…", action: onSendFeedback)
                }
                Divider()
                Button("Quit Airglide", action: quit)
            }
            .zIndex(1)

            Color.clear.frame(width: 0, height: folded ? 0 : (reduce ? 48 : 34))
                .padding(.top, folded ? -4 : 0)
            if hasStatus {
                badge.transition(reduce ? .opacity : .scale(scale: 0.65, anchor: .top).combined(with: .opacity))
            }
            if worker.status == .paused, let resume = worker.usageResume {
                HStack(spacing: 12) {
                    Button("Continue") { resume.yield(.continueWork) }
                    Button("Continue with voice") { resume.yield(.resumeVoice) }
                }
                .font(.system(size: 13, weight: .medium))
                .padding(.horizontal, 12).padding(.vertical, 8)
                .modifier(Glass(active: true, radius: 16))
            }
            if selected && session.listening && !session.speaking {
                let enabled = session.rules.filter(\.enabled)
                ForEach(enabled.prefix(2)) { rule in
                    HStack(spacing: 8) {
                        Button(action: session.openRules) {
                            Text(rule.summary).lineLimit(1).frame(maxWidth: 274)
                        }.help(rule.summary)
                        Button { session.removeRule(rule) } label: {
                            Image(systemName: "xmark").font(.caption.bold())
                        }.accessibilityLabel("Forget \(rule.summary)")
                    }
                    .font(.system(size: 13, weight: .medium))
                    .padding(.horizontal, 12).padding(.vertical, 6)
                    .modifier(Glass(active: false, radius: 16))
                    .transition(reduce ? .opacity : .opacity.combined(with: .scale(scale: 0.88, anchor: .top)))
                }
                if enabled.count > 2 {
                    Button("+\(enabled.count - 2) more rules", action: session.openRules)
                        .font(.caption).padding(6).modifier(Glass(active: false, radius: 12))
                }
            }
            if let reply = worker.result, worker.flight?.callout == nil {
                ReplyBubble(reply: reply, screen: worker.availableSize) { session.dismissReply(worker) }
                    .id(reply.reveal)
                    .transition(.asymmetric(insertion: .identity, removal: .opacity.combined(with: .scale(scale: 0.92))))
            }
        }
        .fixedSize()
        .padding(14)
        .foregroundStyle(Color(red: 0.055, green: 0.09, blue: 0.16))
        .buttonStyle(.plain)
        .environment(\.colorScheme, .light)
        .scaleEffect(visible || reduce ? 1 : 0.35, anchor: .top)
        .opacity(visible ? 1 : 0)
        .animation(motion, value: folded)
        .animation(motion, value: active)
        .animation(motion, value: hasStatus)
        .animation(motion, value: session.rules)
        .animation(motion, value: session.workers.count)
        .onAppear {
            withAnimation(motion) { visible = true }
        }
        .onReceive(NotificationCenter.default.publisher(for: .releaseCommand)) { _ in focused = false }
        .onGeometryChange(for: CGSize.self) { proxy in
            CGSize(width: max(ceil(proxy.size.width), folded ? 0 : 374), height: ceil(proxy.size.height))
        } action: { size in
            DispatchQueue.main.async { fit(size) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        // The panel keeps its physical center while status and reply widths change.
        // Anchor the field to that center, outside the stack's animated layout.
        .overlay(alignment: .top) {
            ZStack {
                if !folded {
                    field
                        .frame(width: 346, height: 48)
                        .modifier(Glass(active: active || focused, radius: 24))
                        .transition(reduce ? .opacity : .scale(scale: 0.35, anchor: .top).combined(with: .opacity))
                }
            }
            .frame(width: 346, height: 48)
            .padding(.top, reduce ? 80 : 66)
            .foregroundStyle(Color(red: 0.055, green: 0.09, blue: 0.16))
            .buttonStyle(.plain)
            .environment(\.colorScheme, .light)
            .allowsHitTesting(!folded)
            .animation(reduce ? .linear(duration: 0.1) : .smooth(duration: 0.19), value: folded)
        }
        // A finished extra assistant never closes by itself under the pointer.
        .onHover { hovering in session.hover(worker, hovering) }
    }

    private var field: some View {
        HStack(spacing: 12) {
            if session.settings.provider == .demo && !active {
                Button(action: session.demo) { Image(systemName: "play.circle.fill").font(.system(size: 18)) }
                    .help("Play offline preview").accessibilityLabel("Play offline preview")
            }
            TextField("", text: $worker.draft, prompt: Text(session.voice ? "Talk or type" : "Ask Airglide").foregroundColor(.black.opacity(0.58)))
                .font(.system(size: 16, weight: .medium))
                .textFieldStyle(.plain)
                .focused($focused)
                .task {
                    // The logo action runs before AppKit has mounted the field.
                    await Task.yield()
                    guard !Task.isCancelled, !folded else { return }
                    focused = true
                }
                .onSubmit { send() }
                .accessibilityLabel("Command")
            if !worker.draft.isEmpty {
                Button { send() } label: {
                    Image(systemName: "arrow.up.circle.fill").font(.system(size: 24))
                }
                .help("Send").accessibilityLabel("Send")
            } else {
                Button(action: session.toggleMic) {
                    if session.listening {
                        Image(systemName: "waveform").font(.system(size: 18))
                    } else {
                        Image(systemName: "mic").font(.system(size: 18))
                    }
                }
                .help("Toggle microphone").accessibilityLabel("Toggle microphone")
            }
            Button(action: session.toggleOutput) {
                Image(systemName: session.output.enabled ? "speaker.wave.2.fill" : "speaker.slash")
                    .font(.system(size: 15))
                    .foregroundStyle(session.output.enabled ? Color.black : Color.secondary)
            }
            .help(session.output.enabled ? "Mute spoken replies" : "Enable spoken replies")
            .accessibilityLabel(session.output.enabled ? "Mute spoken replies" : "Enable spoken replies")
            if active {
                StopButton(action: stop)
            } else {
                modelMenu
            }
        }
        .padding(.leading, 18).padding(.trailing, active ? 11 : 17)
        .transaction { $0.animation = nil }
    }

    private var modelMenu: some View {
        Menu {
            ForEach(session.models.profiles) { profile in
                Button {
                    session.switchModel(profile)
                    session.expand()
                } label: {
                    if session.launchSettings == nil && session.models.selected == profile.id {
                        Label(profile.title, systemImage: "checkmark")
                    } else {
                        Text(profile.title)
                    }
                }
            }
            Button(Provider.demo.rawValue) {
                session.switchModel(nil)
                session.expand()
            }
            Divider()
            Button("Manage Models…", action: session.openSettings)
        } label: {
            Image(systemName: "square.stack.3d.up").font(.system(size: 15, weight: .medium))
                .frame(width: 22, height: 26)
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .help("Switch model · \(session.modelTitle)").accessibilityLabel("Switch model · \(session.modelTitle)")
    }

    private var captionWidth: CGFloat {
        func width(_ text: String, size: CGFloat) -> CGFloat {
            let attributes = [NSAttributedString.Key.font: NSFont.systemFont(ofSize: size, weight: .medium)]
            return ceil((text as NSString).size(withAttributes: attributes).width)
        }
        let queue = presentation.queue.map { width($0, size: StatusPresentation.queueFontSize) } ?? 0
        let heard = presentation.heard.map { width($0, size: StatusPresentation.queueFontSize) } ?? 0
        return min(340, max(120, worker.availableSize.width - 100), max(width(caption, size: 14), queue, heard) + 5)
    }

    @ViewBuilder
    private var answer: some View {
        let width = captionWidth
        let text = Text(caption).textSelection(.enabled)
            .frame(width: width, alignment: .leading).fixedSize(horizontal: false, vertical: true)
        VStack(alignment: .leading, spacing: 2) {
            if !folded && (caption.count > 240 || caption.filter({ $0 == "\n" }).count >= 6) {
                ScrollView { text }.frame(width: width + 10, height: 140)
            } else {
                text.lineLimit(folded ? 2 : nil)
            }
            // Requests waiting their turn keep a line of their own, so a caption cut at two lines never hides them.
            if let queue = presentation.queue {
                Text(queue).font(.system(size: StatusPresentation.queueFontSize, weight: .medium))
                    .lineLimit(1).truncationMode(.middle)
                    .frame(width: width, alignment: .leading)
            }
        }
    }

    private var badge: some View {
        HStack(spacing: 9) {
            if presentation.showReview {
                Image(systemName: "shield.lefthalf.filled")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(.black.opacity(0.82))
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 4) {
                    if session.workers.count > 1, let worker = session.pendingWorker {
                        Text(worker.title).font(.caption).lineLimit(1)
                    }
                    Text(presentation.reviewHeading ?? caption).fontWeight(.semibold)
                    if let target = presentation.reviewTarget {
                        Text(target).font(.caption)
                    }
                    // A hearing check answered meanwhile, and what waits its turn, stay visible during the review.
                    if selected && !session.status.isEmpty {
                        Text(session.status).font(.caption).lineLimit(2)
                    }
                    if let queue = self.worker.queueCaption {
                        Text(queue).font(.caption).lineLimit(1).truncationMode(.middle)
                    }
                }.frame(width: min(260, max(140, worker.availableSize.width - 234)), alignment: .leading).fixedSize(horizontal: false, vertical: true)
                Button("Allow once", action: session.approve)
                    .fontWeight(.semibold).padding(.horizontal, 10).padding(.vertical, 6)
                    .foregroundStyle(.black).background(.white, in: Capsule())
                    .accessibilityLabel("Allow once")
                StopButton(size: 19, action: denyReview)
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    answer
                        .contentTransition(.identity)
                        .id(session.listening && !session.status.isEmpty ? "transcript" : caption)
                        .transition(.asymmetric(insertion: .opacity.animation(.easeOut(duration: 0.08).delay(0.11)),
                                                removal: .identity))
                    // What was heard stays readable under every caption that follows it, outside the caption's fade.
                    if let heard = presentation.heard {
                        Text(heard).font(.system(size: StatusPresentation.queueFontSize, weight: .medium))
                            .lineLimit(2).truncationMode(.tail)
                            .frame(width: captionWidth, alignment: .leading).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if presentation.showStop {
                    StopButton(size: 19, action: stop)
                        .transition(.identity)
                } else if presentation.showDismiss {
                    Button {
                        if selected {
                            session.status = ""
                            session.lastHeard = ""
                        }
                        if worker.status == .cancelled { worker.progress = "" }
                        worker.error = nil
                        worker.clearCursor()
                    } label: {
                        Image(systemName: "xmark").font(.caption.bold())
                    }.accessibilityLabel("Dismiss").transition(.identity)
                }
            }
        }
        .font(.system(size: 14, weight: .medium))
        .padding(.leading, 13).padding(.trailing, 9).padding(.vertical, 8)
        .fixedSize()
        .modifier(Glass(active: presentation.showReview, radius: 18))
        .animation(reduce ? nil : .smooth(duration: 0.19), value: caption)
    }

}

private final class MarkClockBox {
    var clock: MarkClock

    init(initialPhase: Double) {
        clock = MarkClock(initialPhase: initialPhase)
    }
}

// Keep the audio and display clocks local to the mark, independent of panel layout.
private struct AnimatedMark: View {
    @ObservedObject var meter: VoiceMeter
    let state: MarkState
    let phaseOffset: Double
    let listening: Bool
    @Environment(\.accessibilityReduceMotion) private var reduce
    @State private var box: MarkClockBox

    init(meter: VoiceMeter, state: MarkState, phaseOffset: Double, listening: Bool) {
        self.meter = meter
        self.state = state
        self.phaseOffset = phaseOffset
        self.listening = listening
        _box = State(initialValue: MarkClockBox(initialPhase: phaseOffset))
    }

    var body: some View {
        TimelineView(.animation(paused: reduce)) { timeline in
            let _ = box.clock.advance(
                to: timeline.date,
                state: state,
                rawLevel: listening ? meter.level : 0,
                reduceMotion: reduce
            )
            GlideMark(
                time: reduce ? 0 : box.clock.phase,
                level: box.clock.smoothedLevel,
                activity: box.clock.smoothedActivity,
                state: state
            )
            .shadow(color: .black.opacity(0.19), radius: 3, y: 2)
        }
    }
}

private struct RestingCursor: View {
    let phase: Double
    let running: Bool
    @Environment(\.accessibilityReduceMotion) private var reduce

    var body: some View {
        TimelineView(.animation(paused: reduce || !running)) { tick in
            let t = tick.date.timeIntervalSinceReferenceDate * 3.2 + phase
            let radius: CGFloat = running && !reduce ? 4 : 0
            Pointer().fill(.black).overlay(Pointer().stroke(.white, lineWidth: 1.6))
                .frame(width: 19, height: 19)
                .shadow(radius: 2, y: 1)
                .offset(x: radius * cos(t), y: radius * sin(t))
        }
        .allowsHitTesting(false)
    }
}
