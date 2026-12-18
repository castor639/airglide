namespace Airglide;

// Sound in and out. PulseAudio and PipeWire both answer pactl and parec, ALSA alone answers arecord, and GStreamer
// plays and decodes in a helper process of its own, so a broken codec never takes Airglide with it.

/// The live microphone as 16 kHz mono, for both listeners and the sound monitor.
sealed class LinuxMicrophone : LocalSpeechMicrophone
{
    public const int Rate = 16000;
    const int Bytes = Rate * 2 * 30 / 1000;

    static (string Name, string[] Arguments)? Recorder() => Programs.First("parec", "arecord", "pw-record") switch
    {
        "parec" => ("parec", new[] { "--raw", "--format=s16le", "--rate=16000", "--channels=1", "--latency-msec=30", "--client-name=Airglide" }),
        "arecord" => ("arecord", new[] { "-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1", "-" }),
        "pw-record" => ("pw-record", new[] { "--rate=16000", "--channels=1", "--format=s16", "-" }),
        _ => null
    };

    /// A source other than the copy of what the speakers play.
    public static bool Available()
    {
        if (Recorder() == null) return false;
        if (Programs.Read("pactl", "list", "short", "sources") is { } sources)
            return sources.Split('\n').Any(line => line.Split('\t') is { Length: > 1 } cells && !cells[1].EndsWith(".monitor", StringComparison.Ordinal));
        try { return Directory.Exists("/dev/snd") && Directory.EnumerateFiles("/dev/snd", "pcm*c").Any(); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return false; }
    }

    public bool IsAuthorized() => true;
    public bool HasMicrophone() => Available();

    public IDisposable Start(Action<float[], double> onChunk)
    {
        var context = SynchronizationContext.Current;
        return new Open((bytes, samples) =>
        {
            if (context == null) onChunk(samples, Rate);
            else context.Post(_ => onChunk(samples, Rate), null);
        }, null);
    }

    public sealed class Open : IDisposable
    {
        readonly Process process;
        volatile bool disposed;

        public Open(Action<byte[], float[]> heard, Action? lost)
        {
            var (name, arguments) = Recorder() ?? throw new UserIssue("Install PulseAudio’s command line tools or ALSA utils to use the microphone.");
            process = Process.Start(Programs.Info(name, arguments)) ?? throw new UserIssue("The microphone did not open.");
            process.StandardInput.Close();
            _ = process.StandardError.ReadToEndAsync();
            new Thread(() =>
            {
                var buffer = new byte[Bytes];
                try
                {
                    var stream = process.StandardOutput.BaseStream;
                    while (!disposed && stream.ReadAtLeast(buffer, Bytes, false) == Bytes)
                    {
                        var samples = new float[Bytes / 2];
                        for (int i = 0; i < samples.Length; i++) samples[i] = BitConverter.ToInt16(buffer, i * 2) / 32768f;
                        if (!disposed) heard(buffer[..], samples);
                    }
                }
                catch (Exception e) when (e is IOException or ObjectDisposedException or InvalidOperationException) { }
                if (!disposed) lost?.Invoke();
            }) { IsBackground = true, Name = "microphone" }.Start();
        }

        public void Dispose()
        {
            if (disposed) return;
            disposed = true;
            Programs.Kill(process);
        }
    }
}

/// Linux has no recognizer that every desktop carries, so without Whisper this only says how to add it.
sealed class NoRecognizer : SpeechBackend
{
    public const string Missing = "Voice needs the local Whisper model. Install it in Airglide → Permissions.";
    public void CheckPermissions() => throw new UserIssue(LinuxMicrophone.Available() ? Missing : "No microphone available.");
    public bool HasMicrophone() => LinuxMicrophone.Available();
    public IReadOnlySet<Locale> SupportedLocales() => new HashSet<Locale>();
    public bool SupportsOnDeviceRecognition(Locale locale) => false;
    public void StartRecognition(Locale locale, Action<SpeechRecognitionEvent> onEvent) => throw new UserIssue(Missing);
    public void CancelRecognition() { }
    public void SetAudioMuted(bool muted) { }
    public void EnsureEngineRunning(SoundMonitor sounds, Action<double> onLevel, Action onConfigurationChange) => throw new UserIssue(Missing);
    public void RestartEngine(SoundMonitor sounds, Action<double> onLevel, Action onConfigurationChange) => throw new UserIssue(Missing);
    public void StopAll() { }
}

sealed partial class LocalSpeech
{
    public LocalSpeech() : this(null, true, CommandLine.Value("--whisper-lang") is { } language ? new Locale(language) : null,
        microphone: new LinuxMicrophone()) { }

    /// Where setup-voice.sh puts the decoder and its model. That is beside the installed app, in a lowercase
    /// airglide folder, and not in AppPaths.Data, whose Airglide is another folder on Linux.
    public static string Folder => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "airglide", "voice");

    /// The Whisper model to listen with: the one named by --whisper, or the installed one once its decoder is there too.
    public static string? Model()
    {
        if (CommandLine.Value("--whisper") is { } chosen) return chosen;
        if (LocalProcess.Whisper.Executable() == null || !Directory.Exists(Folder)) return null;
        // The larger model hears commands better, so it wins where both are installed.
        return Directory.EnumerateFiles(Folder, "ggml-*.bin").OrderByDescending(file => new FileInfo(file).Length).FirstOrDefault();
    }
}

sealed partial class SoundMonitor
{
    static partial void ProbeMicrophone(ref AudioAccessStatus status) =>
        status = LinuxMicrophone.Available() ? AudioAccessStatus.Authorized : AudioAccessStatus.Denied;

    static partial void ReadMedia(string path, ref float[]? samples, ref double rate)
    {
        samples = MediaHelper.Decode(path, LinuxMicrophone.Rate);
        rate = LinuxMicrophone.Rate;
    }
}

/// One media.py process. It plays one thing and reports where it is; closing it ends the sound.
sealed class MediaHelper : IDisposable
{
    readonly Process process;
    readonly object gate = new();
    readonly TaskCompletionSource<string?> opened = new(TaskCreationOptions.RunContinuationsAsynchronously);
    readonly TaskCompletionSource<string?> ended = new(TaskCreationOptions.RunContinuationsAsynchronously);
    /// Null once playing is possible, or why it is not.
    public Task<string?> Opened => opened.Task;
    /// Null at the end of the media, or why it stopped.
    public Task<string?> Ended => ended.Task;
    public Action<double>? Level;
    double position;
    long at;
    bool playing;

    static ProcessStartInfo Info(params string[] args) => Programs.Info(Environment.GetEnvironmentVariable("AIRGLIDE_PYTHON") ?? "python3",
        args.Prepend(Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "media.py"))).Prepend("-I").ToArray());

    public MediaHelper(Uri url, bool paused, bool muted)
    {
        process = Process.Start(Info("play", url.AbsoluteUri, paused ? "paused" : "playing", muted ? "muted" : "audible"))
            ?? throw new UserIssue("The media player did not start.");
        _ = process.StandardError.ReadToEndAsync();
        _ = Task.Run(Read);
    }

    async Task Read()
    {
        string? reason = "The media player stopped.";
        try
        {
            while (await process.StandardOutput.ReadLineAsync() is { } line)
            {
                var packet = JsonNode.Parse(line)!;
                if (packet["position"]?.GetValue<double>() is { } seconds)
                    lock (gate) (position, at, playing) = (seconds, Environment.TickCount64, packet["playing"]!.GetValue<bool>());
                if (packet["level"]?.GetValue<double>() is { } level) Level?.Invoke(level);
                if (packet["ready"] != null) opened.TrySetResult(null);
                if (packet["error"]?.GetValue<string>() is { } error) { reason = error; break; }
                if (packet["ended"] != null) { reason = null; lock (gate) playing = false; opened.TrySetResult(null); ended.TrySetResult(null); }
            }
        }
        catch (Exception e) when (e is IOException or JsonException or ObjectDisposedException or InvalidOperationException) { }
        opened.TrySetResult(reason);
        ended.TrySetResult(reason);
    }

    public double Position
    {
        get { lock (gate) return playing ? position + (Environment.TickCount64 - at) / 1000.0 : position; }
    }

    public void Send(string op, object? value = null)
    {
        try
        {
            lock (gate)
            {
                process.StandardInput.WriteLine(Json.Encode(new Dictionary<string, object?> { ["op"] = op, ["value"] = value }));
                process.StandardInput.Flush();
            }
        }
        catch (Exception e) when (e is IOException or InvalidOperationException or ObjectDisposedException) { }
    }

    public void Dispose() => Programs.Kill(process);

    public static float[] Decode(string path, int rate)
    {
        using var process = Process.Start(Info("decode", path, rate.ToString(System.Globalization.CultureInfo.InvariantCulture)))
            ?? throw new UserIssue("The media player did not start.");
        process.StandardInput.Close();
        var errors = process.StandardError.ReadToEndAsync();
        using var copied = new MemoryStream();
        process.StandardOutput.BaseStream.CopyTo(copied);
        process.WaitForExit();
        if (process.ExitCode != 0 || copied.Length < 2) throw new UserIssue("Could not open audio.");
        var bytes = copied.ToArray();
        var samples = new float[bytes.Length / 2];
        for (int i = 0; i < samples.Length; i++) samples[i] = BitConverter.ToInt16(bytes, i * 2) / 32768f;
        return samples;
    }
}

/// Plays a file through GStreamer. Where no codec is installed, a clock keeps the seek and pause positions, so frame
/// search and markings still work, but nothing plays and Failure says why.
sealed class GstTransport : MediaTransport
{
    readonly ClockMediaTransport clock = new();
    MediaHelper? player;
    bool playing, muted, attempted;
    double duration, restingAt;
    public string? Failure { get; private set; }
    bool Rendering => player != null;

    public async Task Open(Uri url, double durationSeconds, CancellationToken token = default)
    {
        token.ThrowIfCancellationRequested();
        Close();
        await clock.Open(url, durationSeconds, token);
        (duration, restingAt, playing, Failure) = (Math.Max(0, durationSeconds), 0, false, null);
        MediaHelper? next = null;
        try
        {
            next = new MediaHelper(url, paused: true, muted);
            Failure = await next.Opened.WaitAsync(TimeSpan.FromSeconds(6), token);
        }
        catch (TimeoutException) { Failure = "The file did not open in time."; }
        catch (UserIssue issue) { Failure = issue.Message; }
        catch (OperationCanceledException) { next?.Dispose(); throw; }
        attempted = true;
        if (Failure == null) player = next; else next?.Dispose();
    }

    public void Play()
    {
        if (!Rendering || duration > 0 && restingAt >= duration) return;
        player!.Send("play");
        playing = true;
    }

    public void Pause()
    {
        if (!Rendering) { clock.Pause(); return; }
        if (playing) restingAt = Reported();
        player!.Send("pause");
        playing = false;
    }

    public async Task Seek(double seconds, CancellationToken token = default)
    {
        token.ThrowIfCancellationRequested();
        if (!Rendering) { await clock.Seek(seconds, token); return; }
        restingAt = duration > 0 ? Math.Min(Math.Max(0, seconds), duration) : Math.Max(0, seconds);
        player!.Send("seek", restingAt);
        await Task.Delay(60, token);
    }

    double Reported()
    {
        if (player!.Ended.IsCompleted) { playing = false; return restingAt = duration; }
        return duration > 0 ? Math.Min(player.Position, duration) : player.Position;
    }

    public double PositionSeconds => !Rendering ? clock.PositionSeconds : playing ? Reported() : restingAt;
    public bool IsPlaying => Rendering && playing && !player!.Ended.IsCompleted;
    public bool IsMuted
    {
        get => muted || attempted && !Rendering;
        set
        {
            muted = clock.IsMuted = value;
            player?.Send("mute", value);
        }
    }

    void Close() { player?.Dispose(); player = null; }
}

sealed partial class LocalAVMediaPlayer
{
    static partial void Platform(ref MediaTransport? transport) => transport = new GstTransport();
}

sealed partial class PlaybackTools
{
    static partial void Platform(ref Func<CancellationToken, Task<AudioAttributionReading?>>? measure) =>
        measure = token => Task.Run(() => AudioStreams.Read(), token);
}

/// Who is making sound, how loud, and whether it is muted, as the sound server lists its streams.
static class AudioStreams
{
    sealed class Stream
    {
        public int Index, Process;
        public string Name = "", Media = "", Source = "";
        public bool Muted, Corked;
    }

    static List<Stream>? List(string kind, string heading)
    {
        if (Programs.Read("pactl", "list", kind) is not { } text) return null;
        var found = new List<Stream>();
        foreach (string raw in text.Split('\n'))
        {
            string line = raw.Trim();
            if (raw.StartsWith(heading, StringComparison.Ordinal))
                found.Add(new Stream { Index = int.TryParse(raw[(raw.IndexOf('#') + 1)..].Trim(), out int index) ? index : -1 });
            else if (found.Count == 0) continue;
            else if (line.StartsWith("Mute: ", StringComparison.Ordinal)) found[^1].Muted = line.EndsWith("yes", StringComparison.Ordinal);
            else if (line.StartsWith("Corked: ", StringComparison.Ordinal)) found[^1].Corked = line.EndsWith("yes", StringComparison.Ordinal);
            else if (line.Split(" = ", 2) is { Length: 2 } pair)
            {
                string value = pair[1].Trim('"');
                if (pair[0] == "application.process.id") int.TryParse(value, out found[^1].Process);
                else if (pair[0] == "application.name") found[^1].Name = value;
                else if (pair[0] == "media.name") found[^1].Media = value;
            }
        }
        return found;
    }

    // A moment of one stream, recorded from the server's own copy of it.
    static double Peak(Stream stream)
    {
        if (stream.Corked || stream.Muted || Programs.Find("parec") == null) return 0;
        try
        {
            using var process = Process.Start(Programs.Info("parec", "--monitor-stream=" + stream.Index, "--raw", "--format=s16le",
                "--rate=8000", "--channels=1", "--latency-msec=20", "--client-name=Airglide"))!;
            process.StandardInput.Close();
            var buffer = new byte[8000 * 2 * 120 / 1000];
            var read = Task.Run(() => process.StandardOutput.BaseStream.ReadAtLeast(buffer, buffer.Length, false));
            int count = read.Wait(700) ? read.Result : 0;
            Programs.Kill(process);
            double peak = 0;
            for (int i = 0; i + 1 < count; i += 2) peak = Math.Max(peak, Math.Abs(BitConverter.ToInt16(buffer, i) / 32768.0));
            return peak;
        }
        catch (Exception e) when (e is IOException or AggregateException or InvalidOperationException or System.ComponentModel.Win32Exception) { return 0; }
    }

    static bool OwnStream(Stream stream) => stream.Name == "Airglide" || Ancestor(stream.Process);

    // Sound from a helper this process started is Airglide's own.
    static bool Ancestor(int pid)
    {
        for (int depth = 0; depth < 6 && pid > 1; depth++)
        {
            if (pid == Environment.ProcessId) return true;
            try
            {
                string stat = File.ReadAllText($"/proc/{pid}/stat");
                if (!int.TryParse(stat[(stat.LastIndexOf(')') + 1)..].Split(' ', StringSplitOptions.RemoveEmptyEntries)[1], out pid)) return false;
            }
            catch (Exception e) when (e is IOException or UnauthorizedAccessException or IndexOutOfRangeException) { return false; }
        }
        return false;
    }

    public static AudioAttributionReading? Read()
    {
        if (List("sink-inputs", "Sink Input #") is not { } streams) return null;
        var peaks = streams.Select(stream => Task.Run(() => Peak(stream))).ToArray();
        Task.WaitAll(peaks);
        var sessions = streams.Select((stream, i) => new AudioSessionSample(
            stream.Name.Length > 0 ? stream.Name : Path.GetFileName(Platform.Executable(stream.Process) ?? "Sound"),
            OwnStream(stream) ? Environment.ProcessId : stream.Process, peaks[i].Result, stream.Muted, false)).ToList();
        bool muted = Programs.Read("pactl", "get-sink-mute", "@DEFAULT_SINK@")?.Contains("yes", StringComparison.Ordinal) == true;
        bool microphone = List("source-outputs", "Source Output #")?.Any(stream => !stream.Corked && !OwnStream(stream)) == true;
        return new(sessions, muted, sessions.Count == 0 ? 0 : sessions.Max(session => session.Peak), microphone);
    }

    public static string? Title(int process) =>
        List("sink-inputs", "Sink Input #")?.Find(stream => stream.Process == process)?.Media;

    public static void Mute(int process, bool muted)
    {
        var streams = List("sink-inputs", "Sink Input #") ?? throw new UserIssue("No audio output is available to mute or unmute.");
        foreach (var stream in streams.Where(stream => stream.Process == process))
            if (Programs.Read("pactl", "set-sink-input-mute", stream.Index.ToString(System.Globalization.CultureInfo.InvariantCulture), muted ? "1" : "0") == null)
                throw new UserIssue("That player could not be muted or unmuted.");
    }
}

sealed partial class SystemMediaPlayer
{
    /// The app that is playing on this computer, through the player interface desktops share (MPRIS), or the media keys.
    public static SystemMediaPlayer Connect() => new(
        token => Task.Run(() => AudioStreams.Read(), token),
        key =>
        {
            if (Agent.Call("media", new { key = key.ToString() })?.GetValue<bool>() == true) return;
            if (Platform.Wayland || X11.Live is not { } x) throw new UserIssue("No media player is running.");
            uint symbol = key switch { MediaKey.Stop => 0x1008FF15, MediaKey.NextTrack => 0x1008FF17, MediaKey.PreviousTrack => 0x1008FF16, _ => 0x1008FF14 };
            x.Press(symbol, KeyModifiers.None, true);
            x.Press(symbol, KeyModifiers.None, false);
        },
        Environment.ProcessId, AudioStreams.Title, AudioStreams.Mute);
}

/// Plays a clip on the default output and reports how loud it is while it sounds.
static class Speaker
{
    public static async Task Play(byte[] data, Action<double> onLevel, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        string folder = Environment.GetEnvironmentVariable("XDG_RUNTIME_DIR") is { Length: > 0 } run && Directory.Exists(run) ? run : Path.GetTempPath();
        string file = Path.Combine(folder, "airglide-" + Guid.NewGuid().ToString("N"));
        var options = new FileStreamOptions { Mode = FileMode.CreateNew, Access = FileAccess.Write };
        if (OperatingSystem.IsLinux()) options.UnixCreateMode = UnixFileMode.UserRead | UnixFileMode.UserWrite;
        using (var stream = new FileStream(file, options))
            stream.Write(data);
        try
        {
            var context = SynchronizationContext.Current;
            using var player = new MediaHelper(new Uri(file), paused: false, muted: false);
            player.Level = level => { if (context == null) onLevel(level); else context.Post(_ => onLevel(level), null); };
            if (await player.Ended.WaitAsync(token) is { } reason) throw new UserIssue(reason);
        }
        finally
        {
            try { File.Delete(file); } catch (IOException) { }
            onLevel(0);
        }
    }
}

sealed class SystemAudioPlayer : AudioPlaying
{
    public Task Play(byte[] data, Action<double> onLevel, CancellationToken token = default) => Speaker.Play(data, onLevel, token);
}

/// Speaks with eSpeak NG, the voice every distribution packages.
sealed class SystemLocalSpeech : LocalSpeechPlaying
{
    public const string NoVoice = "Install espeak-ng to hear replies without ElevenLabs.";
    CancellationTokenSource? active;

    public async Task Speak(string text, Action<double> onLevel, CancellationToken token = default)
    {
        string trimmed = (text ?? "").Trim();
        if (trimmed.Length == 0) throw new UserIssue("There is no text selected to speak.");
        token.ThrowIfCancellationRequested();
        Stop();
        using var linked = CancellationTokenSource.CreateLinkedTokenSource(token);
        active = linked;
        try
        {
            string name = Programs.First("espeak-ng", "espeak") ?? throw new UserIssue(NoVoice);
            var (code, clip) = await Programs.Run(name, Encoding.UTF8.GetBytes(trimmed), linked.Token, "--stdout", "--stdin");
            if (code != 0 || clip.Length < 100) throw new UserIssue(NoVoice);
            await Speaker.Play(clip, onLevel, linked.Token);
        }
        finally { if (active == linked) active = null; }
    }

    public void Stop()
    {
        var running = active;
        active = null;
        try { running?.Cancel(); }
        catch (ObjectDisposedException) { }
    }
}

sealed partial class SpeechOutput
{
    static partial void Platform(ref SynthesizerLoader? synthesizerLoader, ref AudioPlaying? audioPlayer, ref LocalSpeechPlaying? localSpeech)
    {
        synthesizerLoader ??= async () => await Voice.Load();
        audioPlayer ??= new SystemAudioPlayer();
        localSpeech ??= new SystemLocalSpeech();
    }

    static partial void StoredKey(ref bool stored) => stored = Keyring.Has(SpeechSettings.Account);
}

sealed partial class Voice
{
    public static Task<Voice> Load() => Task.Run(() => new Voice(Keyring.Read(SpeechSettings.Account)));
}
