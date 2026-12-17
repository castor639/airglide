namespace Airglide;

/// The desktop as the shared session uses it, on Linux.
sealed class SessionHost : ISessionDesktop
{
    readonly Dictionary<Worker, Desktop> desktops = new();
    PermissionsCoordinator? permissions;

    public DisplayDescriptor Screen { get; set; } = Platform.Main;

    Desktop For(Worker worker)
    {
        if (!desktops.TryGetValue(worker, out var desktop)) desktops[worker] = desktop = new Desktop();
        desktop.Screen = Screen;
        return desktop;
    }

    public void Keep(IReadOnlyCollection<Worker> live)
    {
        foreach (var gone in desktops.Keys.Where(worker => !live.Contains(worker)).ToArray()) desktops.Remove(gone);
    }

    Desktop Own() => new() { Screen = Screen };

    PermissionSnapshot Permissions
    {
        get
        {
            permissions ??= new PermissionsCoordinator();
            permissions.Refresh();
            return permissions.Snapshot;
        }
    }

    public CGSize Size => new(Math.Max(1, Screen.Bounds.Width), Math.Max(1, Screen.Bounds.Height));
    public string? ActiveApp => Platform.Front is { } front && front.Pid != Environment.ProcessId ? Apps.Name(front) : null;
    public bool MovieMode => MovieFile != null;
    public string? MovieFile => CommandLine.Value("--movie");
    public bool CanControl => Permissions.CanControlDesktop;
    public bool CanCapture => Permissions.CanCaptureScreen;

    public Desktop Display(Worker worker) => For(worker);
    public Workspace Read(Desktop display) => Workspace.Read(display);
    public bool Unchanged(Desktop display) => Platform.Displays.Displays.Any(screen => screen.Bounds == display.Bounds);
    public void ReleaseBar(Worker worker) => Yield();
    // Input to other apps goes out while the bars step aside, so none of them can be in the way of it.
    public void SetBarVisible(Worker worker, bool visible) => Shell.Send("bars", visible);

    static void Yield()
    {
        Desktop.Takeover.RecordOwnActivation();
        Shell.Send("yield");
        if (!Platform.Wayland && Platform.Front?.Pid == Environment.ProcessId && new Desktop().FrontWindow is { } window) X11.Live?.Activate(window.Id);
    }

    public Task<bool> Restore(Worker worker, Workspace target, Desktop display, CancellationToken token) =>
        display.Refocus(target.Window != 0 ? target.Window : target.Windows.FirstOrDefault(window => window.Pid == target.Front)?.Id ?? 0, target.Front, token);

    public bool InFront(AppTarget target, Desktop display)
    {
        var state = Workspace.Read(display);
        return state.FrontBundle is { } front && AppIdentity.SameApp(front, target.Bundle) &&
            state.Windows.Any(window => window.Pid == state.Front && window.Bounds.Intersects(display.Bounds));
    }

    public Task<Result> Open(AppTarget target, Desktop display, CancellationToken token) => display.OpenApp(target, token);

    static XWindow Window(Desktop display, int pid) => display.FrontWindow is { } front && front.Pid == pid ? front
        : throw new UserIssue("The active app or display changed. Send a new request.");

    public async Task<IReadOnlyList<ISessionControl>> Scan(int pid, Desktop display, string? label, CancellationToken token)
    {
        var window = Window(display, pid);
        var found = await NativeControl.Scan(window, display.Bounds, label, token);
        if (found.Count > 0 || label == null || TargetQuery.ParseOrdinalLabel(label) != null) return found;
        // A window too large to search completely finds nothing. The pointing snapshot decides then, and the press is still reviewed.
        return await NativeControl.Resolve("Point to " + label, window, display.Bounds, token) is { } control
            ? new[] { control.Approximate() } : found;
    }

    public async Task<ISessionControl?> Locate(string prompt, Desktop display, int pid, CancellationToken token)
    {
        var control = await NativeControl.Resolve(prompt, Window(display, pid), display.Bounds, token);
        if (control is { Placed: false })
            throw new UserIssue($"Found “{control.Name}”, but Wayland does not tell apps where it is. Say “click {control.Name}” to press it.");
        return control;
    }

    public string Context(IReadOnlyList<ISessionControl> controls, CGRect display) => NativeControl.Context(controls.Cast<NativeControl>().ToList(), display);
    public ISessionControl? Target(Step step, IReadOnlyList<ISessionControl> controls, CGRect display) =>
        NativeControl.Target(step, controls.Cast<NativeControl>().ToList(), display);
    public Task<object> Observe(ISessionControl control, Workspace workspace, CancellationToken token) => ((NativeControl)control).Observe(workspace, token);
    public ISessionSelection Selection(int pid, Desktop display) => new FieldSelection(pid, display);
    public Task<Result> Perform(Step command, Worker worker, Desktop display, CancellationToken token) => worker.Tools.Perform(command, display, token);
    public DesktopDisplay Placement(Desktop display) => (Platform.Displays.Descriptor(display.Id) ?? Platform.Main).Desktop;

    public async Task<string> SelectedText(Desktop display, CancellationToken token)
    {
        if (display.FrontWindow is not { } window) return SelectionImport.Verify("");
        return SelectionImport.Verify((await Agent.CallAsync("selection", new { pid = window.Pid }, 4000, token))?.GetValue<string>() ?? "");
    }

    public void Reveal(string path) => Tools.RevealFile(path);

    public Task<TranslationResult> Translate(string text, string language, Profile? config, CancellationToken token) =>
        config == null ? throw new UserIssue("Choose a model in Settings to translate.") : TranslationHandoff.Handoff(text, language, config, token: token);

    public SessionWork OnSide(string prompt, Reply? last, Profile? profile, DesktopDisplay display) => (worker, token) =>
    {
        if (worker.Side?.Display.Id != display.Id)
        {
            worker.Side?.Close();
            worker.Side = new SideDesk(display);
        }
        return worker.Tools.OnSide(prompt, last?.Text ?? "", profile, worker.Side, For(worker), token);
    };

    public bool SetFullScreen(bool enabled)
    {
        if (Platform.Wayland) throw new UserIssue("Wayland keeps full screen to the app itself. Try “press F11”.");
        if (Own().FrontWindow is not { } window || X11.Live is not { } x) throw new UserIssue("Bring a window to the front.");
        return x.FullScreen(window.Id, enabled);
    }

    public Task ShowWindow(int pid, Desktop display, string command, CancellationToken token)
    {
        token.ThrowIfCancellationRequested();
        var window = Window(display, pid);
        if (Platform.Wayland)
            throw new UserIssue($"Wayland does not let one app {command} another app’s window. Use the window’s own button.");
        if (command == "minimize") X11.Live!.Minimize(window.Id); else X11.Live!.Maximize(window.Id);
        return Task.CompletedTask;
    }

    public async Task<bool> HasTabs(int pid, Desktop display, CancellationToken token)
    {
        if (display.FrontWindow is not { } window || window.Pid != pid) return false;
        try { return (await Agent.CallAsync("tabs", new { pid, title = window.Title }, 900, token))?.GetValue<bool>() == true; }
        catch (UserIssue) { return false; }
    }

    public TargetFingerprint Fingerprint(string? controlName = null, CGRect? controlFrame = null)
    {
        var state = Workspace.Read(Own());
        return new(state.Front, state.FrontBundle, state.Windows.FirstOrDefault(window => window.Pid == state.Front)?.Id, controlName, controlFrame);
    }

    public ReviewContext ReviewContext(string prompt, Profile? profile, TargetFingerprint target, bool automatic)
    {
        var allowed = Permissions;
        var state = Workspace.Read(Own());
        var front = state.Windows.FirstOrDefault(window => window.Pid == state.Front);
        bool password = false;
        if (state.Front > 0)
            try { password = Agent.Call("password", new { pid = state.Front }, 1500)?.GetValue<bool>() == true; }
            catch (UserIssue) { }
        return new ReviewContext(
            Prompt: prompt,
            Provider: profile == null || ReferenceEquals(profile, Profile.Offline) ? ReviewPolicy.Demo : profile.Kind,
            AppName: state.FrontName, BundleIdentifier: state.FrontBundle, WindowTitle: front?.Title, TargetFingerprint: target,
            AutomaticActionsEnabled: automatic, HasAccessibility: allowed.CanControlDesktop, HasScreenRecording: allowed.CanCaptureScreen,
            WindowClass: Platform.Windows().Find(window => window.Id == front?.Id)?.Class) { PasswordField = password };
    }
}
