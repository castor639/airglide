namespace Airglide;

// The Linux halves of the shared classes: local tools, the second display, saved keys, permissions and the network.

/// Passwords and API keys, kept by the desktop's keyring through secret-tool. Without a keyring a key lasts until
/// Airglide quits. It is never written to a file.
static class Keyring
{
    static readonly Dictionary<string, string> session = new();
    static readonly object gate = new();
    public const string Missing = "No unlocked keyring is available, so this key lasts until Airglide quits.";
    /// True once a key could only be kept for this run.
    public static bool SessionOnly { get; private set; }

    static (int Code, string Output) Tool(string? input, params string[] args)
    {
        if (Programs.Find("secret-tool") == null) return (-1, "");
        // Unlocking a keyring shows a password prompt, so this waits for the person.
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(60));
        try
        {
            var (code, output) = Task.Run(() => Programs.Run("secret-tool", input == null ? null : Encoding.UTF8.GetBytes(input), limit.Token, args))
                .GetAwaiter().GetResult();
            return (code, Encoding.UTF8.GetString(output));
        }
        catch (Exception e) when (e is OperationCanceledException or System.ComponentModel.Win32Exception) { return (-1, ""); }
    }

    static string[] Attributes(string account) => new[] { "application", "airglide", "account", account };

    public static string Read(string account)
    {
        lock (gate) if (session.TryGetValue(account, out string? kept)) return kept;
        var (code, key) = Tool(null, Attributes(account).Prepend("lookup").ToArray());
        key = key.TrimEnd('\n');
        if (code != 0 || key.Length == 0) return "";
        // Remembered for this run, so a request never waits on the keyring twice.
        lock (gate) session[account] = key;
        return key;
    }

    public static bool Has(string account)
    {
        try { return Read(account).Length > 0; }
        catch (UserIssue) { return false; }
    }

    public static void Write(string key, string account)
    {
        if (key.Length == 0)
        {
            lock (gate) session.Remove(account);
            Tool(null, Attributes(account).Prepend("clear").ToArray());
            return;
        }
        lock (gate) session[account] = key;
        var (code, _) = Tool(key, Attributes(account).Prepend("--label=Airglide key").Prepend("store").ToArray());
        if (code != 0) SessionOnly = true;
    }

    public sealed class Store : KeyStore
    {
        public string Read(string account) => Keyring.Read(account);
        public void Write(string key, string account) => Keyring.Write(key, account);
    }
}

static partial class Calculator
{
    static readonly string[] apps = { "org.gnome.Calculator", "gnome-calculator", "org.kde.kcalc", "mate-calc", "galculator", "xfce4-calculator", "speedcrunch" };

    /// Types a calculation into the calculator app of this desktop and presses Enter. False when there is none.
    public static async Task<bool> Enter(string expression, Desktop desktop, CancellationToken token)
    {
        var installed = Apps.Live.InstalledApps();
        var app = apps.Select(id => installed.FirstOrDefault(entry => AppIdentity.SameApp(entry.Bundle, id + ".desktop"))).FirstOrDefault(entry => entry != null);
        if (app == null) return false;
        var target = new AppTarget(app);
        var opened = await target.OpenWithOutcome(desktop.Bounds, Apps.Live, token: token);
        if (opened.Content is not WindowContentState.Usable) return false;
        for (int i = 0; i < 40; i++)
        {
            Platform.Forget();
            if (Platform.Front is { } front && AppIdentity.SameApp(Apps.Bundle(front), target.Bundle))
            {
                // A window that has just opened needs a moment before its field takes keys.
                await Task.Delay(opened.ReusedProcess ? 120 : 700, token);
                await desktop.Perform(new DesktopInput.Key("escape"), front.Pid, Desktop.Takeover, token);
                await desktop.Perform(new DesktopInput.Type(expression), front.Pid, Desktop.Takeover, token);
                await desktop.Perform(new DesktopInput.Key("return"), front.Pid, Desktop.Takeover, token);
                desktop.MarkWindow(front);
                return true;
            }
            await Task.Delay(50, token);
        }
        return false;
    }
}

static partial class FileReveal
{
    /// Opens the folder of a file in the file manager with the file selected.
    public static void Select(string path)
    {
        if (!File.Exists(path)) throw new UserIssue("Create a chart or document first.");
        _ = Shell.Ask("reveal", Path.GetFullPath(path));
    }
}

sealed partial class Desktop
{
    /// Outlines the window a tool opened or brought forward. Wayland does not say where a window is, so nothing shows there.
    public void MarkWindow(XWindow? window)
    {
        if (window == null || Platform.Wayland) return;
        var b = window.Bounds;
        Shell.Send("outline", new { x = b.X, y = b.Y, width = b.Width, height = b.Height });
    }

    public async Task<Result> OpenApp(AppTarget target, CancellationToken token)
    {
        string message = "";
        await Exclusive(async () =>
        {
            var outcome = await target.OpenWithOutcome(Bounds, Apps.Live, token: token);
            if (outcome.Content is WindowContentState.ExistingTabMismatch mismatch)
                throw new UserIssue($"{target.Name} is open to “{mismatch.ActualTitle}” instead of “{mismatch.ExpectedTitle}”.");
            Platform.Forget();
            NoteForeground();
            if (outcome.Content is WindowContentState.Usable usable) MarkWindow(Platform.Windows().Find(window => window.Id == usable.Window.Id));
            message = (outcome.ReusedProcess ? "Switched to " : "Opened ") + target.Name;
        }, token);
        return new(message);
    }
}

partial class Tools
{
    string views = Guid.NewGuid().ToString("N");

    partial void Forked(Tools copy) => copy.views = Guid.NewGuid().ToString("N");

    static string Picture(LiveDrawing drawing) => Convert.ToBase64String(Renderer.Render(drawing.Scene, 1.5).Item1);

    /// Opens the last reply, document, chart, diagram or clock on the other display.
    public string ShowLast(SideDesk side, string? fallback)
    {
        if (LastDrawing is { } drawing) side.Show(new("drawing", Title: drawing.Title), Picture(drawing));
        else if (LastOutput != null) side.Show(LastOutput);
        else if (!string.IsNullOrEmpty(fallback)) side.Show(new("answer", Text: fallback));
        else throw new UserIssue("Select a reply, document or chart to open on the other screen.");
        return "Opened on the other screen";
    }

    public async Task<Result> OnSide(string prompt, string lastReply, Profile? profile, SideDesk side, Desktop desktop, CancellationToken token)
    {
        if (DisplayRequest.IsTransferCommand(prompt.ToLowerInvariant().Trim('.', '!', '?', ' '))) return new(ShowLast(side, lastReply));
        var step = DisplayRequest.Note(prompt, LastOutput) ?? Direct(prompt);
        if (step == null && profile?.Kind == Profile.Tools)
            step = await (await Provider.Load(profile, token)).Plan(prompt, Context, token);
        token.ThrowIfCancellationRequested();
        if (step == null) throw new UserIssue("Try “write a note saying Hello on the other screen” or select Airglide tools.");
        return await Perform(step, desktop, token, side);
    }

    void View(string kind, string title, string? picture, string text, int width, int height, Desktop desktop, bool activate) =>
        Shell.Send("view", new { key = views + kind, title, picture, text, width, height, activate,
            display = new { x = desktop.Bounds.X, y = desktop.Bounds.Y, width = desktop.Bounds.Width, height = desktop.Bounds.Height } });

    public async Task<Result> Perform(Step step, Desktop desktop, CancellationToken token, SideDesk? side = null)
    {
        if (step.Action == "answer")
        {
            string reply = KeepAnswer(step);
            side?.Show(step);
            return new(reply);
        }
        if (step.Action == "summary") step = Summary();
        if (step.Action == "reveal" && side != null) throw new UserIssue("The file manager requires foreground mode.");
        string message = "";
        async Task Produce()
        {
            switch (step.Action)
            {
                case "bar": case "pie": case "donut":
                    var chart = Chart(step);
                    string said = Shown(chart);
                    byte[] png = ChartArtRenderer.RenderPNG(new ChartArt(chart)).Data;
                    KeepChart(step, chart, png);
                    if (side != null) { side.Show(LastOutput!, Convert.ToBase64String(png)); break; }
                    View("chart", chart.Title, Convert.ToBase64String(png), "", 790, 510, desktop, true);
                    message = said;
                    break;
                case "document":
                    var (title, file) = KeepDocument(step);
                    if (side != null) { side.Show(LastOutput!); break; }
                    Desktop.Takeover.RecordOwnActivation();
                    string app = (await Shell.Ask("open", file, token))?.GetValue<string>() ?? throw new UserIssue("Saved the note, but no text editor is installed to open it.");
                    message = $"Opened {title} in {app}";
                    break;
                case "reveal":
                    var saved = SavedFiles.Kind(step.Text);
                    FileReveal.Select(saved.Newest(SavedFolders()) ?? throw new UserIssue(saved.None));
                    message = saved.Shown;
                    break;
                case "calculate":
                    var (expression, result) = KeepCalculation(step);
                    if (side != null)
                    {
                        var shown = new Step("answer", Text: result, Title: "Calculator");
                        KeepAnswer(shown);
                        side.Show(shown);
                        break;
                    }
                    if (await Calculator.Enter(expression, desktop, token)) { message = $"Calculated {result}"; break; }
                    View("calculator", "Airglide Calculator", null, expression + "\n" + result[(result.IndexOf('=') + 2)..], 490, 220, desktop, true);
                    message = result;
                    break;
                default: throw new UserIssue("Unknown tool.");
            }
        }
        if (side == null) await desktop.Exclusive(Produce, token);
        else { await Produce(); message = "Opened on the other screen"; }
        return new(message);
    }

    partial void Present(LiveDrawing drawing, Desktop display)
    {
        var (width, height) = drawing.Kind == LiveDrawingKind.Clock ? (540, 580) : (790, 510);
        View(drawing.Kind.ToString(), drawing.Title, Picture(drawing), "", width, height, display, false);
    }

    /// Opens the file manager with one file selected, for drafts and exports.
    public static void RevealFile(string path) => FileReveal.Select(path);
}

sealed partial class Worker
{
    public SideDesk? Side { get; set; }

    partial void CloseSide()
    {
        Side?.Close();
        Side = null;
    }

    partial void SideOpen(ref bool open) => open = Side?.IsOpen == true;
}

sealed partial class SideDesk
{
    static readonly Dictionary<Guid, SideDesk> shown = new();

    /// The person closed the panel with its own button.
    public static void Closed(Guid id) { if (shown.TryGetValue(id, out var side)) side.Close(); }

    partial void ScreenMatches(DisplayDescriptor descriptor, ref bool matches) =>
        matches = Platform.Displays.Descriptor(descriptor.Id)?.Bounds == descriptor.Bounds;

    partial void Present(Step content, object? image, DisplayDescriptor descriptor)
    {
        shown[Id] = this;
        var frame = PanelFrame(descriptor);
        string? picture = image as string ?? (Tools.Charts.Contains(content.Action)
            ? Convert.ToBase64String(ChartArtRenderer.RenderPNG(new ChartArt(new ChartData(content, null))).Data) : null);
        Shell.Send("side", new { id = Id, title = content.Title ?? "Airglide", text = content.Text, picture,
            x = frame.X, y = frame.Y, width = frame.Width, height = frame.Height });
    }

    partial void OrderOut()
    {
        if (shown.Remove(Id)) Shell.Send("side-close", new { id = Id });
    }
}

/// What this desktop lets Airglide do, read from the desktop itself each time.
sealed class LinuxPermissions : PermissionClient
{
    /// Whether Ctrl+Alt+G is Airglide's. The app sets it once the grab has been tried.
    public static bool Shortcut;
    public static Func<bool>? RetryShortcut;
    static Task? installing;
    public static bool Installing => installing is { IsCompleted: false };
    static (long At, bool Screen, bool Control, bool Microphone) seen;

    public static void Forget() => seen = default;

    static (long At, bool Screen, bool Control, bool Microphone) Read()
    {
        if (seen.At != 0 && Environment.TickCount64 - seen.At < 2000) return seen;
        bool screen = false, control = false;
        try
        {
            var reach = Agent.Call("reach", null, 8000)!;
            screen = reach["screen"]!.GetValue<bool>();
            control = reach["control"]!.GetValue<bool>();
        }
        catch (UserIssue) { }
        return seen = (Environment.TickCount64, screen, control, LinuxMicrophone.Available());
    }

    public static bool HasSpeech() => LocalSpeech.Model() is { } model && File.Exists(model) && LocalProcess.Whisper.Executable() != null;

    public PermissionSnapshot Snapshot(bool requestedScreen, bool requestedControl)
    {
        var (_, screen, control, microphone) = Read();
        return new(screen, control, microphone ? PermissionGrant.Granted : PermissionGrant.NeedsSettings,
            LivePermissionClient.MapSpeech(LocalProcess.Whisper.Executable() != null, HasSpeech(), UserDefaults.Standard.Bool(PermissionsCoordinator.RequestedSpeechKey)),
            requestedScreen, requestedControl)
        {
            InputDevice = microphone, CaptureExclusion = true, Shortcut = Shortcut ? PermissionGrant.Granted : PermissionGrant.NeedsSettings
        };
    }

    /// What to do about a permission that is missing, in the words of this desktop.
    public static string? Hint(PermissionKind kind, PermissionSnapshot snapshot)
    {
        if (snapshot.Grant(kind).IsGranted)
            return Platform.Wayland && (kind == PermissionKind.ScreenRecording || kind == PermissionKind.Accessibility)
                ? "Your desktop asks you to allow this when a request first needs it." : null;
        if (kind == PermissionKind.ScreenRecording)
            return Platform.Wayland ? "Install the desktop portal for your desktop (such as xdg-desktop-portal-gnome, -kde or -wlr) and the GStreamer PipeWire plugin, then sign in again."
                : "The X server did not return a picture of the screen.";
        if (kind == PermissionKind.Accessibility)
            return Platform.Wayland ? "This desktop has no remote desktop portal, or accessibility is off. Named buttons and typing need at-spi2-core; pointing needs the portal."
                : "Accessibility is off. Install at-spi2-core and sign in again.";
        if (kind == PermissionKind.Microphone) return "No microphone is connected. Connect one and click Refresh, or use typed prompts.";
        if (kind == PermissionKind.SpeechRecognition)
            return Installing ? "Installing Whisper. This can take a few minutes." : "Voice uses Whisper on this computer. Enable downloads and builds it; that needs curl, cmake and a C++ compiler.";
        return Platform.Wayland ? "Your desktop did not give Airglide a global shortcut. Add one in its keyboard settings that runs airglide --toggle."
            : "Ctrl+Alt+G is in use by another app. Close that app and try again, or open Airglide from its menu icon.";
    }

    public Task RequestMicrophone()
    {
        Forget();
        if (!LinuxMicrophone.Available()) { OpenSettings(PermissionKind.Microphone.SettingsPane); return Task.CompletedTask; }
        return Task.CompletedTask;
    }

    public Task RequestRecognition()
    {
        UserDefaults.Standard.Set(true, PermissionsCoordinator.RequestedSpeechKey);
        if (HasSpeech()) return Task.CompletedTask;
        return Installing ? installing! : installing = Install();
    }

    static async Task Install()
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromMinutes(30));
        string script = Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "setup-voice.sh"));
        try
        {
            var (code, _) = await Programs.Run("sh", null, limit.Token, script);
            Shell.Send("notice", code == 0 ? "Voice is ready." : "Whisper could not be installed. Run setup-voice.sh in a terminal to see why.");
        }
        catch (Exception e) when (e is OperationCanceledException or System.ComponentModel.Win32Exception or UserIssue)
        {
            Shell.Send("notice", "Whisper could not be installed. Run setup-voice.sh in a terminal to see why.");
        }
    }

    public bool RequestAccessibility() { Forget(); return Read().Control; }
    public bool RequestScreenRecording() { Forget(); return Read().Screen; }
    public bool RequestShortcut() => RetryShortcut?.Invoke() ?? Shortcut;
    public void OpenSettings(string pane) => _ = Shell.Ask("settings", pane);
    public void RevealAppInExplorer() => _ = Shell.Ask("reveal", Environment.ProcessPath);
    public void RelaunchApp() => Shell.Send("relaunch");
}

/// Whether a network interface other than loopback is up.
sealed class NetworkStatus : IConnectivitySource, IDisposable
{
    readonly SynchronizationContext? context = SynchronizationContext.Current;
    public bool IsOnline { get; private set; } = Read();
    public event Action<bool>? Changed;

    public void Start()
    {
        System.Net.NetworkInformation.NetworkChange.NetworkAvailabilityChanged += Available;
        System.Net.NetworkInformation.NetworkChange.NetworkAddressChanged += Address;
    }

    void Available(object? sender, System.Net.NetworkInformation.NetworkAvailabilityEventArgs e) => Refresh();
    void Address(object? sender, EventArgs e) => Refresh();
    void Refresh() => context?.Post(_ =>
    {
        bool online = Read();
        if (online == IsOnline) return;
        IsOnline = online;
        Changed?.Invoke(online);
    }, null);

    static bool Read()
    {
        try { return System.Net.NetworkInformation.NetworkInterface.GetIsNetworkAvailable(); }
        catch (System.Net.NetworkInformation.NetworkInformationException) { return true; }
    }

    public void Dispose()
    {
        System.Net.NetworkInformation.NetworkChange.NetworkAvailabilityChanged -= Available;
        System.Net.NetworkInformation.NetworkChange.NetworkAddressChanged -= Address;
    }
}

/// The movie editor window. The interface draws it; this answers the studio.
sealed class MovieDesk : IMovieDesk
{
    readonly Studio studio;
    readonly string id = Guid.NewGuid().ToString("N");
    static readonly Dictionary<string, MovieDesk> open = new();
    Dictionary<string, CGRect> places = new();
    DesktopDisplay display;
    byte[]? preview, strip;

    public MovieDesk(Studio studio)
    {
        this.studio = studio;
        studio.Changed += Draw;
    }

    public static MovieDesk? Find(string id) => open.GetValueOrDefault(id);
    public Studio Studio => studio;
    public DesktopDisplay Display => display;
    public bool IsVisible { get; private set; }

    public void Present(DesktopDisplay target)
    {
        display = target.Bounds.IsEmpty ? Platform.Main.Desktop : target;
        IsVisible = true;
        open[id] = this;
        preview = strip = null;
        Draw();
    }

    public void Front() => Shell.Send("movie-front", new { id });

    public void Close()
    {
        if (!IsVisible) return;
        IsVisible = false;
        open.Remove(id);
        Shell.Send("movie-close", new { id });
    }

    public void ClosedByPerson()
    {
        IsVisible = false;
        open.Remove(id);
        studio.Close();
    }

    /// Where the controls are on screen, as the interface last laid them out.
    public void Placed(JsonObject controls) => places = controls.ToDictionary(pair => pair.Key, pair =>
    {
        var v = pair.Value!.AsArray().Select(n => n!.GetValue<double>()).ToArray();
        return new CGRect(v[0], v[1], v[2], v[3]);
    });

    public CGPoint? Locate(Edit edit)
    {
        string name = edit.Control is { } control ? Adjustments.RawValue(control) : edit.Name is "seek" or "cut" ? "timeline" : edit.Name;
        return places.TryGetValue(name, out var place) ? new(place.MidX, place.MidY) : null;
    }

    public async Task<string?> Pick(CancellationToken token) => (await Shell.Ask("pick-movie", null, token))?.GetValue<string>();

    public MoviePlayer? Play(string url)
    {
        Shell.Send("movie-play", new { id, url = new Uri(url).AbsoluteUri });
        return new MoviePlayer(url, () => Shell.Send("movie-pause", new { id }));
    }

    void Draw()
    {
        if (!IsVisible) return;
        bool newPreview = !ReferenceEquals(preview, studio.Preview), newStrip = !ReferenceEquals(strip, studio.Strip);
        (preview, strip) = (studio.Preview, studio.Strip);
        var state = studio.State;
        Shell.Send("movie", new
        {
            id, title = studio.Title, duration = studio.Duration, position = state.Position, start = state.Start, undo = studio.CanUndo,
            controls = Adjustments.AllCases.Select(key => new { name = Adjustments.RawValue(key), value = state[key],
                min = Adjustments.Range(key).LowerBound, max = Adjustments.Range(key).UpperBound, unit = Adjustments.Unit(key) }),
            preview = newPreview && preview != null ? Convert.ToBase64String(preview) : null,
            strip = newStrip && strip != null ? Convert.ToBase64String(strip) : null,
            exported = studio.Exported, exporting = studio.ExportStatus is ExportJobStatus.Exporting,
            status = studio.ExportStatus switch
            {
                ExportJobStatus.Exporting job => $"Exporting “{job.Title}”…", ExportJobStatus.Canceled job => $"Canceled “{job.Title}”",
                ExportJobStatus.Completed done => done.Report.Summary, _ => ""
            },
            display = new { x = display.Bounds.X, y = display.Bounds.Y, width = display.Bounds.Width, height = display.Bounds.Height }
        });
    }
}

/// The Linux half of the productivity tasks: verifies the display and target app, shows drafts in Airglide's own
/// viewer window and opens other files or links through the desktop's default handler.
sealed class LinuxProductivityHost : LocalProductivityHost
{
    public override void VerifyTarget(string? expectedApp, DesktopDisplay display)
    {
        if (!display.Bounds.IsEmpty && Platform.Displays.Descriptor(display.Id)?.Bounds != display.Bounds)
            throw new UserIssue("The active display changed. Retry your request.");
        if (string.IsNullOrEmpty(expectedApp)) return;
        if (Platform.Front is not { } front || front.Pid <= 0 || front.Pid == Environment.ProcessId) return;
        string frontName = Apps.Name(front);
        string expected = Regex.Replace(expectedApp, @"(?i)\.desktop$|\.exe$", "", RegexOptions.CultureInvariant);
        if (!string.Equals(frontName, expected, StringComparison.OrdinalIgnoreCase) &&
            !string.Equals(Apps.Bundle(front), expectedApp, StringComparison.OrdinalIgnoreCase))
            throw new UserIssue($"Target app changed from {expectedApp} to {frontName}. Draft preserved; retry when ready.");
    }

    protected override async Task<string> Show(string path, string? preferredApp, DesktopDisplay display, CancellationToken token)
    {
        string name = Path.GetFileName(path);
        string full = Path.GetFullPath(path);
        if (preferredApp == DocumentViewer && Path.GetExtension(full).ToLowerInvariant() is ".rtf" or ".txt")
        {
            string text = await File.ReadAllTextAsync(full, token);
            var area = display.Bounds.IsEmpty ? Platform.Main.Bounds : display.Bounds;
            Shell.Send("view", new
            {
                key = "doc:" + full,
                title = name,
                picture = (string?)null,
                text,
                width = 640,
                height = 460,
                activate = false,
                display = new { x = area.X, y = area.Y, width = area.Width, height = area.Height }
            });
            return $"Opened {name} in Airglide";
        }
        Desktop.Takeover.RecordOwnActivation();
        string? app = (await Shell.Ask("open", full, token))?.GetValue<string>();
        if (string.IsNullOrEmpty(app))
        {
            FileReveal.Select(full);
            return $"Saved {name}";
        }
        return $"Opened {name} in {app}";
    }

    protected override async Task Browse(Uri url, DesktopDisplay display, CancellationToken token)
    {
        Desktop.Takeover.RecordOwnActivation();
        await Shell.Ask("open", url.IsFile ? Path.GetFullPath(url.LocalPath) : url.AbsoluteUri, token);
    }
}
