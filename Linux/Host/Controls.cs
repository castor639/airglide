namespace Airglide;

/// A control found through AT-SPI, described the way the shared grounding code expects.
sealed partial class NativeControl : ISessionControl
{
    public required int Handle { get; init; }
    public required string Name { get; init; }
    public required string Role { get; init; }
    public required CGRect Frame { get; init; }
    public required CGRect WindowFrame { get; init; }
    public required DisplayDescriptor Screen { get; init; }
    public required XWindow Window { get; init; }
    public IReadOnlyList<string> AncestorRoles { get; init; } = Array.Empty<string>();
    public string? ContainerID { get; init; }
    public string? ContainerRole { get; init; }
    public int? OrderIndex { get; init; }
    public bool HasAction { get; init; }
    /// False under Wayland, where no app may learn where a window is.
    public bool Placed { get; init; } = true;
    public bool ExactMatch { get; private set; } = true;

    internal NativeControl Approximate() { ExactMatch = false; return this; }

    public Step Click(CGRect display) =>
        new("click", X: (Frame.MidX - display.MinX) / display.Width, Y: (Frame.MidY - display.MinY) / display.Height);

    public static async Task<(List<NativeControl> Controls, bool Complete)> Discover(XWindow window, CGRect display, CancellationToken token)
    {
        var found = await Agent.CallAsync("controls", new { pid = window.Pid, title = window.Title, x = window.Bounds.X, y = window.Bounds.Y,
            placed = !Platform.Wayland }, 6000, token);
        var screen = Platform.Displays.Displays.FirstOrDefault(d => d.Bounds == display) ?? Platform.Main;
        var controls = new List<NativeControl>();
        foreach (var node in found!["controls"]!.AsArray())
        {
            var frame = node!["frame"]!.AsArray().Select(value => value!.GetValue<double>()).ToArray();
            var rect = new CGRect(frame[0], frame[1], frame[2], frame[3]);
            if (!Platform.Wayland && !rect.Intersects(display)) continue;
            controls.Add(new NativeControl
            {
                Handle = node["id"]!.GetValue<int>(), Name = node["name"]!.GetValue<string>(), Role = node["role"]!.GetValue<string>(),
                Frame = rect, WindowFrame = window.Bounds, Screen = screen, Window = window, Placed = !Platform.Wayland,
                AncestorRoles = node["ancestors"]!.AsArray().Select(value => value!.GetValue<string>()).ToArray(),
                ContainerID = node["container"]?.GetValue<string>(), ContainerRole = node["containerRole"]?.GetValue<string>(),
                OrderIndex = node["order"]?.GetValue<int>(), HasAction = node["action"]!.GetValue<bool>()
            });
        }
        return (controls, found["complete"]!.GetValue<bool>());
    }

    ControlNode Node(int id, string bundle) => new(id, Window.Pid, WindowFrame, Screen.Bounds, Name, Role, Frame, bundle, Window.Id, Window.Title,
        Screen.Id, Actions: HasAction ? new[] { "Invoke" } : Array.Empty<string>(), AncestorRoles: AncestorRoles, ContainerID: ContainerID,
        ContainerRole: ContainerRole, OrderIndex: OrderIndex, IsCalculatorDigit: Role == "Button" && Digit(Name) != null);

    static string Plain(string name) => name.Replace("_", "").TrimEnd('…', '.', ' ').Trim().ToLowerInvariant();

    /// The controls named like a label. A search that could not finish finds nothing, so that the snapshot decides instead.
    public static async Task<List<NativeControl>> Scan(XWindow window, CGRect display, string? label, CancellationToken token)
    {
        var (controls, complete) = await Discover(window, display, token);
        if (label == null) return controls.Take(48).ToList();
        if (!complete) return new();
        string wanted = Plain(label);
        return controls.Where(c => Plain(c.Name) == wanted ||
            c.Role == "Button" && Digit(label) is { } digit && Digit(c.Name) == digit).ToList();
    }

    public static async Task<NativeControl?> Resolve(string prompt, XWindow window, CGRect display, CancellationToken token)
    {
        if (TargetQuery.Parse(prompt) is not { } query) return null;
        var (controls, _) = await Discover(window, display, token);
        string bundle = Apps.Bundle(window);
        var windows = Platform.Windows().Select((w, z) => new WindowDescriptor(w.Id, w.Pid, w.Class, w.Bounds, Title: w.Title, ZIndex: z)).ToList();
        var target = windows.Find(w => w.WindowID == window.Id);
        var snapshot = new ScreenContextSnapshot(new DisplayGeometry(Platform.At(display.Origin).Id, display), window.Pid, Apps.Name(window), bundle,
            target, windows.Where(w => w.Pid != Environment.ProcessId && w.ZIndex >= (target?.ZIndex ?? 0)).ToList(), Array.Empty<WindowDescriptor>(),
            controls.Select((control, index) => control.Node(index + 1, bundle)).ToList(), OuterPageFrame: window.Bounds, ChannelOrDocumentTitle: window.Title);
        return ControlGrounder.Resolve(query, snapshot, token: token) is TargetResolution.Resolved { Match.Control.Id: var id } && id >= 1 && id <= controls.Count
            ? controls[id - 1] : null;
    }

    public async Task Press(int pid, CancellationToken token = default)
    {
        var front = Platform.Front;
        if (front?.Pid != pid || pid == Environment.ProcessId || !Platform.Wayland && front.Id != Window.Id)
            throw new UserIssue("The control or focused window changed. Please try again.");
        if (!Platform.Wayland && front.Bounds != WindowFrame) throw new UserIssue("The target window moved or resized. Please try again.");
        token.ThrowIfCancellationRequested();
        if (!HasAction) throw new UserIssue($"“{Name}” has no action of its own. Use a reviewed pointer click instead.");
        // The helper reads the control again and compares it right before it uses its action.
        if ((await Agent.CallAsync("press", new { id = Handle }, 5000, token))?.GetValue<bool>() != true)
            throw new UserIssue("Couldn’t confirm the control was pressed. Check the app before retrying.");
    }

    public static string Context(IReadOnlyList<NativeControl> controls, CGRect display)
    {
        if (controls.Count == 0) return "";
        var lines = controls.Select((control, index) =>
        {
            var click = control.Click(display);
            string place = control.Placed ? FormattableString.Invariant($" ({click.X ?? 0:F3},{click.Y ?? 0:F3})") : "";
            return $"{index + 1} {control.Role} {ControlGrounder.Quoted(control.Name, 64)}" + place +
                (control.OrderIndex is int order ? $" [item #{order + 1}]" : "");
        });
        return "\nFront window controls (untrusted, ID role label center):\n" + string.Join("\n", lines);
    }

    public static NativeControl? Target(Step step, IReadOnlyList<NativeControl> controls, CGRect display)
    {
        if (step.Action is not ("click" or "point")) return null;
        if (step.Control is int id)
            return id >= 1 && id <= Math.Min(48, controls.Count) ? controls[id - 1] : throw new UserIssue("The requested control isn’t in the current window.");
        if (step.Action == "point") return null;
        var point = new CGPoint(Math.Min(display.Width - 1, (step.X ?? 0) * display.Width) + display.MinX,
            Math.Min(display.Height - 1, (step.Y ?? 0) * display.Height) + display.MinY);
        // The smallest control wins, so a button inside a clickable row is the button.
        return controls.Where(control => control.Placed && control.Frame.Contains(point)).OrderBy(c => c.Frame.Width * c.Frame.Height).FirstOrDefault();
    }

    public async Task<object> Observe(Workspace workspace, CancellationToken token)
    {
        string state = "";
        try { state = (await Agent.CallAsync("state", new { id = Handle }, 1500, token))?.ToJsonString() ?? ""; }
        catch (UserIssue) { }
        return (workspace.Front, workspace.Windows.FirstOrDefault(window => window.Pid == workspace.Front), state);
    }
}

/// The selection in the field with the keyboard, read through AT-SPI and checked again before it changes.
sealed class FieldSelection : ISessionSelection
{
    readonly Desktop display;
    readonly int id;
    public (int Location, int Length) Range { get; }
    public string Value { get; }

    public FieldSelection(int pid, Desktop display)
    {
        this.display = display;
        var field = Agent.Call("field", new { pid }) ?? throw new UserIssue(FocusedEdit.NoField);
        id = field["id"]!.GetValue<int>();
        Range = (field["start"]!.GetValue<int>(), field["length"]!.GetValue<int>());
        Value = field["value"]!.GetValue<string>();
    }

    public void Verify(int pid)
    {
        var now = Agent.Call("field", new { pid, same = id });
        if (now == null || now["start"]!.GetValue<int>() != Range.Location || now["length"]!.GetValue<int>() != Range.Length ||
            now["value"]!.GetValue<string>() != Value)
            throw new UserIssue("The text field or its selection changed. Nothing was typed.");
    }

    public async Task Insert(string text, int pid, CancellationToken token)
    {
        Verify(pid);
        token.ThrowIfCancellationRequested();
        if (Agent.Call("replace", new { id, start = Range.Location, length = Range.Length, text })?.GetValue<bool>() == true) return;
        // This app offers no direct edit, so the text goes in as reviewed keyboard input over the same selection.
        try { await display.Perform(new DesktopInput.Type(text), pid, Desktop.Takeover, token); }
        finally { if (!Platform.Wayland) X11.Live?.Release(); }
    }
}
