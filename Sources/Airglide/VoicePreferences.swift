import SwiftUI

struct VoicePreferences: View {
    let session: Session
    let close: () -> Void
    @State private var settings: VoiceSettings
    @State private var key = ""
    @State private var remove = false
    @State private var error = ""
    @State private var voices: [ElevenLabs.Voice] = []
    @State private var operation: Task<Void, Never>?

    init(session: Session, close: @escaping () -> Void) {
        self.session = session
        self.close = close
        _settings = State(initialValue: session.output)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Voice").font(.title2.bold()).padding(20)
            Form {
                Section {
                    Toggle("Speak replies", isOn: $settings.enabled)
                        .toggleStyle(.switch).disabled(remove && !settings.fallbackToLocalSpeech)
                    Picker("Read aloud", selection: $settings.mode) {
                        ForEach(SpeechSelectionMode.allCases, id: \.self) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                    Toggle("Use macOS speech when ElevenLabs key is missing", isOn: $settings.fallbackToLocalSpeech)
                    Text("Speech output toggles independently from microphone listening. When set to selected content only, Airglide speaks only items you explicitly ask to read aloud.")
                        .font(.callout).foregroundStyle(.secondary)
                }
                Section("ElevenLabs") {
                    SecureField("API key", text: $key, prompt: Text("Blank keeps saved key"))
                        .disabled(remove)
                        .onChange(of: key) { voices = [] }
                    Label("Stored separately in macOS Keychain", systemImage: "lock")
                        .font(.callout).foregroundStyle(.secondary)
                    Toggle("Remove saved key", isOn: $remove)
                        .onChange(of: remove) {
                            if remove && !settings.fallbackToLocalSpeech {
                                settings.enabled = false
                            }
                        }
                }
                Section {
                    HStack {
                        TextField("Voice ID", text: $settings.voiceID)
                        Button("Load voices") {
                            perform { client in
                                voices = try await client.voices()
                                if voices.isEmpty { error = "No voices found. Enter a voice ID." }
                                else if let match = voices.first(where: { $0.id == settings.voiceID }) {
                                    settings.voiceName = match.name
                                }
                            }
                        }
                    }
                    if !voices.isEmpty {
                        Picker("Voice", selection: $settings.voiceID) {
                            if !voices.contains(where: { $0.id == settings.voiceID }) {
                                Text(settings.voiceName.isEmpty ? "Custom" : settings.voiceName).tag(settings.voiceID)
                            }
                            ForEach(voices) { voice in Text(voice.name).tag(voice.id) }
                        }
                        .onChange(of: settings.voiceID) {
                            if let match = voices.first(where: { $0.id == settings.voiceID }) {
                                settings.voiceName = match.name
                            }
                        }
                    } else if !settings.voiceName.isEmpty {
                        LabeledContent("Selected voice", value: settings.voiceName)
                    }
                    Picker("Speech model", selection: $settings.model) {
                        Text("Flash v2.5").tag("eleven_flash_v2_5")
                        Text("Multilingual v2").tag("eleven_multilingual_v2")
                        Text("Turbo v2.5").tag("eleven_turbo_v2_5")
                    }
                    Button {
                        perform { client in
                            let audio = try await client.audio("Hello, this is Airglide. I’m ready when you are.", settings: settings)
                            try await Speaker.play(audio)
                        }
                    } label: {
                        Label("Preview voice", systemImage: "play.fill")
                    }
                }.disabled(remove)
                Section("Listening") {
                    Toggle("Use Apple’s servers when speech can’t be recognized on this Mac", isOn: $settings.serverRecognition)
                    Text(VoiceSettings.serverRecognitionNote)
                        .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            .formStyle(.grouped)
            .disabled(operation != nil)
            Divider()
            HStack {
                if operation != nil {
                    ProgressView().controlSize(.small)
                    Button("Stop", action: cancel)
                }
                Text(error).foregroundStyle(.red).font(.callout).fixedSize(horizontal: false, vertical: true)
                Spacer()
                Button("Cancel", action: close).keyboardShortcut(.cancelAction)
                Button("Save Voice", action: save).keyboardShortcut(.defaultAction).disabled(operation != nil)
            }.padding()
        }
        .onDisappear(perform: cancel)
    }

    private func cancel() {
        operation?.cancel()
        operation = nil
    }

    private func client() throws -> ElevenLabs {
        let input = key.trimmingCharacters(in: .whitespacesAndNewlines)
        let stored = try input.isEmpty ? Vault.read(account: VoiceSettings.account) : input
        return try ElevenLabs(key: stored)
    }

    private func perform(_ action: @escaping @MainActor (ElevenLabs) async throws -> Void) {
        error = ""
        settings = settings.normalized()
        operation = Task {
            defer { if !Task.isCancelled { operation = nil } }
            do { try await action(client()) }
            catch { if !Task.isCancelled { self.error = error.localizedDescription } }
        }
    }

    private func save() {
        do {
            key = key.trimmingCharacters(in: .whitespacesAndNewlines)
            settings = settings.normalized()
            let needsElevenLabs = !remove && (!key.isEmpty || (settings.enabled && !settings.fallbackToLocalSpeech))
            if needsElevenLabs {
                _ = try client().speechRequest("Test", settings: settings)
            }
            if remove || !key.isEmpty {
                try Vault.write(remove ? "" : key, account: VoiceSettings.account)
            }
            try session.setOutput(settings)
            close()
        } catch { self.error = error.localizedDescription }
    }
}
