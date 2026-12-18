namespace Airglide;

// The Linux half of desktop input, observation and app switching. X11 is spoken to directly. Wayland goes through
// AT-SPI and the desktop portals, because a Wayland app may not see or touch other windows itself.

static class Platform
{
    public static readonly bool Wayland =
        Environment.GetEnvironmentVariable("XDG_SESSION_TYPE") == "wayland" ||
        !string.IsNullOrEmpty(Environment.GetEnvironmentVariable("WAYLAND_DISPLAY"));
    /// Pictures and prompts that show Airglide itself, for recordings.
    public static readonly bool Recordable = Environment.GetCommandLineArgs().Contains("--recordable");

    static DisplayTopology displays = new(Array.Empty<DisplayDescriptor>());
    public static DisplayTopology Displays
    {
        get => displays;
        set
        {
            bool changed = displays.Displays.Count > 0 && !displays.Equals(value);
            displays = value;
            if (changed) DisplayTopology.NotifyScreenParametersChanged();
        }
    }

    public static DisplayDescriptor Main => displays.Displays.FirstOrDefault(d => d.IsMain) ?? displays.Displays.FirstOrDefault() ??
        new DisplayDescriptor(1, new(0, 0, 1280, 800), new(0, 0, 1280, 800), isMain: true);

    public static DisplayDescriptor At(CGPoint point) => displays.Displays.FirstOrDefault(d => d.Bounds.Contains(point)) ?? Main;

    /// Windows, front to back. Under Wayland only the app in front is known, and not where its window is.
    public static List<XWindow> Windows()
    {
        if (!Wayland) return X11.Live?.Windows().Where(window => !window.Hidden).ToList() ?? new();
        return Front is { } front ? new() { front } : new();
    }

    static (long At, XWindow? Window) seen;

    /// The window in front. Under Wayland the accessibility tree names it, and its place is the whole display.
    public static XWindow? Front
    {
        get
        {
            if (!Wayland) return X11.Live is { } x && x.Active is var id and not 0 ? x.Window(id) : null;
            if (Environment.TickCount64 - seen.At < 120) return seen.Window;
            XWindow? window = null;
            try
            {
                if (Agent.Call("front") is { } found)
                    window = new(found["id"]!.GetValue<int>(), Own.Fold(found["pid"]!.GetValue<int>()), found["title"]!.GetValue<string>(),
                        found["name"]!.GetValue<string>(), Main.Bounds, true, false, false);
            }
            catch (UserIssue) { }
            seen = (Environment.TickCount64, window);
            return window;
        }
    }

    public static void Forget() => seen = default;

    /// A window that was in front, as its app describes it now. Under Wayland its title can change while Airglide
    /// has the keyboard, and nothing says so. Nothing when it is gone.
    public static XWindow? Now(XWindow window)
    {
        if (!Wayland) return window;
        try
        {
            return Agent.Call("window", new { pid = window.Pid, id = (long)window.Id }) is { } found
                ? window with { Title = found["title"]!.GetValue<string>() } : null;
        }
        catch (UserIssue) { return window; }
    }

    /// The program a process runs.
    public static string? Executable(int pid)
    {
        if (pid <= 0) return null;
        try { return new FileInfo($"/proc/{pid}/exe").ResolveLinkTarget(false)?.FullName ?? Command(pid); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return Command(pid); }
    }

    static string? Command(int pid)
    {
        try { return File.ReadAllText($"/proc/{pid}/comm").Trim(); }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException) { return null; }
    }
}

sealed class LinuxDriver : DesktopDriver
{
    static X11 X => X11.Live ?? throw new UserIssue("Airglide could not reach the X server of this desktop.");

    public bool IsAccessibilityTrusted() => Platform.Wayland || X11.Live != null;
    public bool IsScreenCaptureAuthorized() => Platform.Wayland || X11.Live != null;
    public CGRect DisplayBounds(uint id) => Platform.Displays.Descriptor(id)?.Bounds ?? CGRect.Null;
    public int? FrontmostPID() => Platform.Front?.Pid is { } pid and not 0 ? pid : null;
    public CGPoint? CurrentPointerLocation() => Platform.Wayland ? null : X11.Live?.Pointer;

    public bool HasVisibleWindow(int pid, nint? windowID, CGRect bounds) =>
        Platform.Windows().Any(window => window.Pid == pid && (windowID == null || window.Id == windowID) && window.Bounds.Intersects(bounds));

    public void VerifyHit(CGPoint point, int pid)
    {
        // A portal does not say which window is under a point. The reviewed screenshot decides there.
        if (Platform.Wayland) return;
        if (X.PidAt(point) != pid) throw new UserIssue("Another window covers that place. Nothing was sent.");
    }

    public async Task<(byte[] Jpeg, byte[] Pixels)> CaptureScreen(uint displayID, CGRect expectedBounds, CancellationToken token)
    {
        if (DisplayBounds(displayID) != expectedBounds) throw new UserIssue("The display changed. Try again.");
        var shot = await Capture.Screen(expectedBounds, token);
        return (Convert.FromBase64String(shot["jpeg"]!.GetValue<string>()), Convert.FromBase64String(shot["sample"]!.GetValue<string>()));
    }

    static uint Number(PointerButton button) => button switch { PointerButton.Right => 3, PointerButton.Center => 2, _ => 1 };

    public void PostMouseMove(CGPoint point)
    {
        if (Platform.Wayland) Portal("move", point, 0); else X.Move(point);
    }

    public void PostMouseClick(CGPoint point, PointerButton button, int clicks, KeyModifiers modifiers)
    {
        for (int i = 0; i < clicks; i++)
        {
            PostMouseDown(point, button, modifiers);
            PostMouseUp(point, button, modifiers);
        }
    }

    public void PostMouseDown(CGPoint point, PointerButton button, KeyModifiers modifiers)
    {
        Modifiers(modifiers, true);
        if (Platform.Wayland) { Portal("down", point, Number(button)); return; }
        X.Move(point);
        X.Button(Number(button), true);
    }

    public void PostMouseDrag(CGPoint point, PointerButton button) => PostMouseMove(point);

    public void PostMouseUp(CGPoint point, PointerButton button, KeyModifiers modifiers)
    {
        if (Platform.Wayland) Portal("up", point, Number(button)); else X.Button(Number(button), false);
        Modifiers(modifiers, false);
    }

    // Holds only the modifiers, for a click with Ctrl or Shift.
    static void Modifiers(KeyModifiers modifiers, bool down)
    {
        foreach (var (flag, symbol) in new[] { (KeyModifiers.Ctrl, 0xFFE3u), (KeyModifiers.Shift, 0xFFE1u), (KeyModifiers.Alt, 0xFFE9u), (KeyModifiers.Win, 0xFFEBu) })
            if (modifiers.HasFlag(flag)) Send(symbol, KeyModifiers.None, down);
    }

    public void PostScroll(CGPoint point, int deltaY, int deltaX)
    {
        // 120 is one notch. Anything smaller still moves one notch, since a wheel has no smaller step here.
        static int Notches(int delta) => delta == 0 ? 0 : Math.Sign(delta) * Math.Max(1, (int)Math.Round(Math.Abs(delta) / 120.0));
        int up = Notches(deltaY), right = Notches(deltaX);
        if (Platform.Wayland) { Portal("scroll", point, 0, up, right); return; }
        X.Move(point);
        foreach (var (count, more, less) in new[] { (up, 4u, 5u), (right, 7u, 6u) })
            for (int i = 0; i < Math.Abs(count); i++)
            {
                X.Button(count > 0 ? more : less, true);
                X.Button(count > 0 ? more : less, false);
            }
    }

    static void Portal(string kind, CGPoint at, uint button, int up = 0, int right = 0)
    {
        var display = Platform.At(at).Bounds;
        Agent.Call("pointer", new { kind, x = at.X - display.X, y = at.Y - display.Y, width = display.Width, height = display.Height,
            button, up, right }, 130000);
    }

    static readonly Dictionary<ushort, uint> symbols = new()
    {
        [0x0D] = 0xFF0D, [0x09] = 0xFF09, [0x20] = 0x20, [0x08] = 0xFF08, [0x2E] = 0xFFFF, [0x1B] = 0xFF1B,
        [0x25] = 0xFF51, [0x26] = 0xFF52, [0x27] = 0xFF53, [0x28] = 0xFF54, [0x24] = 0xFF50, [0x23] = 0xFF57, [0x21] = 0xFF55, [0x22] = 0xFF56,
        [0xBB] = '=', [0xBD] = '-', [0xDD] = ']', [0xDB] = '[', [0xDE] = '\'', [0xBA] = ';', [0xDC] = '\\', [0xBC] = ',', [0xBF] = '/',
        [0xBE] = '.', [0xC0] = '`'
    };

    static uint Symbol(ushort code) => code switch
    {
        >= 0x41 and <= 0x5A => (uint)(code + 32),
        >= 0x30 and <= 0x39 => code,
        >= 0x70 and <= 0x7B => (uint)(0xFFBE + code - 0x70),
        _ => symbols.TryGetValue(code, out uint symbol) ? symbol : throw new UserIssue("That key is not supported.")
    };

    static void Send(uint symbol, KeyModifiers modifiers, bool down)
    {
        if (!Platform.Wayland) { X.Press(symbol, modifiers, down); return; }
        Agent.Call("key", new { symbol, modifiers = (int)modifiers, down }, 130000);
    }

    public void PostKeyDown(ushort code, KeyModifiers modifiers, char[] units)
    {
        if (units.Length == 0) { Send(Symbol(code), modifiers, true); return; }
        foreach (var rune in new string(units).EnumerateRunes())
            if (Platform.Wayland) Agent.Call("rune", new { rune = rune.Value }, 130000); else X.Type(rune.Value);
    }

    public void PostKeyUp(ushort code, KeyModifiers modifiers, char[] units)
    {
        if (units.Length == 0) Send(Symbol(code), modifiers, false);
    }

    public bool InsertAXText(string text, int pid) => Agent.Call("insert", new { pid, text })?.GetValue<bool>() == true;
}

/// Screen pictures without Airglide in them. X11 has no way to leave one window out of a picture, so the bars step aside
/// first and come back once no further picture is wanted.
static class Capture
{
    static long until;
    static bool hidden;

    static async Task Conceal(CancellationToken token)
    {
        until = Environment.TickCount64 + 500;
        if (hidden || Platform.Recordable) return;
        hidden = true;
        await Shell.Ask("conceal", true, token);
        _ = Return();
    }

    static async Task Return()
    {
        while (Environment.TickCount64 < until) await Task.Delay(60);
        hidden = false;
        await Shell.Ask("conceal", false);
    }

    public static async Task<JsonNode> Screen(CGRect bounds, CancellationToken token, bool png = false)
    {
        await Conceal(token);
        return await Agent.CallAsync("capture", new { x = bounds.X, y = bounds.Y, width = bounds.Width, height = bounds.Height, png }, 130000, token) ??
            throw new UserIssue("This desktop did not return a picture of the screen.");
    }

    public sealed class Provider : ScreenCaptureProvider
    {
        public bool HasPermission() => Platform.Wayland || X11.Live != null;

        public async Task<(byte[] PngData, CGSize PixelSize)> CaptureRegion(CGRect normalizedRect, DesktopDisplay display, CancellationToken token)
        {
            token.ThrowIfCancellationRequested();
            var region = VisualGeometry.ValidateNormalizedRect(normalizedRect);
            if (Platform.Displays.Descriptor(display.Id)?.Bounds != display.Bounds)
                throw new UserIssue("Display target changed before capture. Retry on the active display.");
            var crop = VisualGeometry.CropPixels(region, (int)display.Bounds.Width, (int)display.Bounds.Height);
            if (crop.IsNull || crop.Width < 1 || crop.Height < 1) throw new UserIssue("Could not crop captured region to PNG.");
            var shot = await Screen(crop.OffsetBy(display.Bounds.X, display.Bounds.Y), token, png: true);
            if (Platform.Displays.Descriptor(display.Id)?.Bounds != display.Bounds) throw new UserIssue("Display target changed during capture.");
            return (Convert.FromBase64String(shot["png"]!.GetValue<string>()), new(shot["width"]!.GetValue<int>(), shot["height"]!.GetValue<int>()));
        }
    }
}

sealed partial class Desktop
{
    static HumanTakeoverMonitor? takeover;
    public static HumanTakeoverMonitor Takeover => takeover ??= new();
    public static readonly WorkLane Lane = new();
    static nint lastExternal;
    static XWindow? remembered;
    nint previous;

    public DisplayDescriptor Screen
    {
        set { Id = value.Id; Bounds = value.Bounds; Frame = value.Frame; }
    }

    public Desktop Fork() => new() { Id = Id, Bounds = Bounds, Frame = Frame, previous = previous };

    /// Notes the last window of another app that was in front, seen by any bar.
    public static void NoteForeground()
    {
        if (Platform.Front is not { Ordinary: true } front || front.Pid == Environment.ProcessId) return;
        lastExternal = front.Id;
        remembered = front;
    }

    /// The window a request is about: the one in front, or the last one that was while Airglide itself has the keyboard.
    internal XWindow? FrontWindow
    {
        get
        {
            if (Platform.Front is { Ordinary: true } front && front.Pid != Environment.ProcessId)
            {
                previous = lastExternal = front.Id;
                return remembered = front;
            }
            // Wayland doesn't say which window was in front before Airglide's, so the last one seen stands for it.
            if (Platform.Wayland) return remembered = remembered is { } last ? Platform.Now(last) : null;
            var windows = Platform.Windows();
            foreach (nint recent in new[] { lastExternal, previous })
                if (windows.Find(window => window.Id == recent) is { Ordinary: true } last) return last;
            var picked = NativeControl.PickFront(null, windows.Where(window => window.Pid != Environment.ProcessId)
                .Select(window => new NativeControl.WindowCandidate(window.Id, window.Pid, window.Ordinary, window.Above)));
            return windows.Find(window => window.Id == picked.Window);
        }
    }

    public Task Exclusive(Func<Task> work, CancellationToken token) => Lane.Run(async () =>
    {
        try { await work(); }
        finally { Lane.DidChangeDesktop(); }
    }, token);

    /// Gives the keyboard back to one window of another app and waits until it has it.
    public async Task<bool> Refocus(nint window, int pid, CancellationToken token)
    {
        // Another app in front is left as it is for the checks that follow.
        if (Platform.Front is { } front && front.Pid != Environment.ProcessId) return true;
        Takeover.RecordOwnActivation();
        if (Platform.Wayland) await Shell.Ask("yield", null, token);
        else X11.Live?.Activate(window);
        for (int i = 0; i < 40; i++)
        {
            token.ThrowIfCancellationRequested();
            Platform.Forget();
            if (Platform.Front?.Pid == pid) return true;
            await Task.Delay(25, token);
        }
        return false;
    }
}

sealed partial class Workspace
{
    /// Reads what is in front of a display now. Airglide's own windows are left out.
    public static Workspace Read(Desktop display)
    {
        var front = display.FrontWindow;
        if (front == null) return new(-1, "unknown", null, Array.Empty<AppWindowState>());
        var windows = Platform.Windows();
        if (!windows.Any(window => window.Id == front.Id)) windows.Insert(0, front);
        windows = windows.Where(window => window.Ordinary && window.Pid != Environment.ProcessId && window.Bounds.Intersects(display.Bounds)).ToList();
        var states = windows.OrderBy(window => window.Id == front.Id ? 0 : 1)
            .Select(window => new AppWindowState(window.Pid, window.Id, window.Bounds, window.Title)).ToList();
        var names = windows.GroupBy(window => window.Pid).ToDictionary(group => group.Key, group => Apps.Name(group.First()));
        string name = Apps.Name(front), bundle = Apps.Bundle(front);
        return new(front.Pid, name, bundle, states, Describe(name, bundle, states, names, display.Bounds)) { Window = front.Id };
    }
}

/// The apps in the person's menu, read from desktop entries, and the windows they belong to.
sealed class Apps : AppIndex, WorkspaceDriver
{
    sealed record Entry(string Id, string Name, string[] Aliases, string Command, string WmClass);
    public static readonly Apps Live = new();
    List<Entry>? entries;

    List<Entry> Entries => entries ??= Agent.Call("apps", null, 15000)!.AsArray().Select(app => new Entry(
        app!["id"]!.GetValue<string>(), app["name"]!.GetValue<string>(), app["aliases"]!.AsArray().Select(a => a!.GetValue<string>()).ToArray(),
        app["command"]!.GetValue<string>(), app["wmclass"]!.GetValue<string>())).ToList();

    static string Stem(string id) => id.EndsWith(".desktop", StringComparison.Ordinal) ? id[..^8] : id;

    static Entry? Known(XWindow window)
    {
        List<Entry> all;
        try { all = Live.Entries; }
        catch (UserIssue) { return null; }
        string program = Path.GetFileName(Platform.Executable(window.Pid) ?? "");
        bool Same(string a, string b) => a.Length > 0 && a.Equals(b, StringComparison.OrdinalIgnoreCase);
        return all.Find(e => Same(e.WmClass, window.Class)) ?? all.Find(e => Same(Stem(e.Id), window.Class)) ??
            all.Find(e => Same(Stem(e.Id).Split('.').Last(), window.Class)) ?? all.Find(e => Same(e.Command, program));
    }

    public static string Name(XWindow window) =>
        Known(window)?.Name ?? (window.Class.Length > 0 ? window.Class : Path.GetFileName(Platform.Executable(window.Pid) ?? "unknown"));
    /// The desktop entry of an app, or else the program it runs.
    public static string Bundle(XWindow window) =>
        Known(window)?.Id ?? Path.GetFileName(Platform.Executable(window.Pid) ?? window.Class);

    public static AppCatalog Catalog() => AppCatalog.Merged(AppCatalog.Installed(), Live.RunningApps(), Array.Empty<AppEntry>());

    static Uri Link(string id) => new("app:///" + Uri.EscapeDataString(id));
    public IReadOnlyList<AppEntry> InstalledApps() => Entries.Select(e => new AppEntry(e.Name, e.Id, Link(e.Id), e.Aliases)).ToList();

    static List<XWindow> Every() => (Platform.Wayland ? Platform.Windows() : X11.Live?.Windows() ?? new())
        .Where(window => window.Ordinary && window.Pid != Environment.ProcessId).ToList();
    static XWindow? Of(int pid) => Every().Find(window => window.Pid == pid);

    public IReadOnlyList<AppEntry> RunningApps() => Every().GroupBy(Bundle)
        .Select(group => new AppEntry(Name(group.First()), group.Key, isRunning: true, pid: group.First().Pid)).ToList();
    public void Invalidate() => entries = null;

    IReadOnlyList<RunningAppHandle> WorkspaceDriver.RunningApps(string bundle) => Every()
        .Where(window => AppIdentity.SameApp(Bundle(window), bundle))
        .GroupBy(window => window.Pid).Select(group => Handle(group.First(), group.All(window => window.Hidden))).ToList();

    static RunningAppHandle Handle(XWindow window, bool hidden) =>
        new(window.Pid, Bundle(window), Name(window), Platform.Front?.Pid == window.Pid, hidden, true);

    public bool Unhide(int pid) => RestoreMinimized(pid).Restored;
    public (bool Restored, bool AccessibilityAvailable) RestoreMinimized(int pid)
    {
        if (Of(pid) is not { Hidden: true } window) return (false, true);
        X11.Live?.Activate(window.Id);
        return (true, true);
    }

    public bool Activate(int pid)
    {
        Desktop.Takeover.RecordOwnActivation();
        Platform.Forget();
        if (Platform.Front?.Pid == pid) return true;
        if (Platform.Wayland || Of(pid) is not { } window) return false;
        X11.Live?.Activate(window.Id);
        return true;
    }

    public Uri? ApplicationURL(string bundle, Uri? preferredURL) =>
        Entries.Find(e => AppIdentity.SameApp(e.Id, bundle)) is { } entry ? Link(entry.Id) : preferredURL;

    public async Task<RunningAppHandle> OpenApplication(Uri url, CancellationToken token)
    {
        if (url.Scheme != "app") throw new UserIssue("That app is not in your application menu.");
        string id = Uri.UnescapeDataString(url.AbsolutePath.TrimStart('/'));
        var before = Every().Select(window => window.Id).ToHashSet();
        Desktop.Takeover.RecordOwnActivation();
        // The interface launches it with a start notification, so the desktop gives the new window the keyboard.
        if ((await Shell.Ask("launch", id, token))?.GetValue<bool>() != true) throw new UserIssue("The app could not be started.");
        for (var wait = Stopwatch.StartNew(); wait.Elapsed < TimeSpan.FromSeconds(25); await Task.Delay(80, token))
        {
            Platform.Forget();
            var windows = Every();
            if ((windows.Find(w => AppIdentity.SameApp(Bundle(w), id)) ?? windows.Find(w => !before.Contains(w.Id))) is { } window)
                return Handle(window, false);
        }
        throw new UserIssue("The app started but no window opened in time.");
    }

    Workspace WorkspaceDriver.Snapshot(CGRect bounds) => Workspace.Read(new Desktop(Platform.At(bounds.Origin).Id, bounds));

    public WindowContentState InspectContent(AppTarget target, RunningAppHandle handle, Workspace workspace, double minimumWindowSize, string? expectedTitle)
    {
        if (workspace.Front > 0 && workspace.Front != handle.Pid && (workspace.FrontBundle == null || !AppIdentity.SameApp(workspace.FrontBundle, target.Bundle)))
            return new WindowContentState.WrongApp(workspace.FrontName, workspace.FrontBundle, workspace.PrimaryWindow(workspace.Front)?.Title);
        if (workspace.VisibleWindows(workspace.Front, minimumWindowSize).FirstOrDefault() is not { } window) return new WindowContentState.NoVisibleWindow();
        if (expectedTitle != null && !window.Title.Contains(expectedTitle, StringComparison.OrdinalIgnoreCase))
            return new WindowContentState.ExistingTabMismatch(window.Title, expectedTitle);
        return new WindowContentState.Usable(window, window.Title, 0, true);
    }

    public Task Sleep(TimeSpan duration, CancellationToken token) => Task.Delay(duration, token);
    public TimeSpan Now() => Stopwatch.GetElapsedTime(0);
}

sealed class PersonProbe : HumanInputProbe
{
    public CGPoint? CurrentPointerLocation() => Platform.Wayland ? null : X11.Live?.Pointer;
    public double? SecondsSinceLastHardwareInput() =>
        Volatile.Read(ref X11Watch.LastPerson) is var at and not 0 ? (Environment.TickCount64 - at) / 1000.0 : null;
}

sealed class EscapeKeys : IEscapeKeySource
{
    public event Action<EscapeKeyEvent>? Key;
    public void Seen(bool down) => Key?.Invoke(new(Environment.TickCount64 / 1000.0, down));
}
