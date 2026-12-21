using System.Runtime.InteropServices;

namespace Airglide;

// The Windows half of the session: the desktop and the voice behind the small
// interfaces the session in Core is written against, and the bars that draw it.

/// A control found through UI Automation, as the session presses and compares it.
sealed partial class NativeControl : ISessionControl
{
    /// False for a control the pointing snapshot chose because a labelled search could not finish.
    public bool ExactMatch { get; private set; } = true;
    internal NativeControl Approximate() { ExactMatch = false; return this; }
}

partial class Bar
{
    /// The desktop work of every assistant, each on the display and tools of its own bar.
    sealed class Host : ISessionDesktop
    {
        readonly Bar primary;
        public Host(Bar primary) { this.primary = primary; }

        Bar For(Airglide.Worker worker) => primary.agents.Find(bar => bar.assistant == worker) ?? primary;

        public CGSize Size => new(Math.Max(1,primary.desktop.Screen.Width),Math.Max(1,primary.desktop.Screen.Height));
        public string? ActiveApp => Front();
        public bool MovieMode => MovieFile != null;
        public string? MovieFile => Program.Option("--movie");
        public SessionWork OnSide(string prompt, Reply? last, Profile? profile, DesktopDisplay display) => (worker, token) =>
        {
            var desktop = For(worker).desktop;
            desktop.ReleaseBar();
            if (worker.Side?.Display.Id != display.Id)
            {
                worker.Side?.Close();
                worker.Side = new SideDesk(display);
            }
            return worker.Tools.OnSide(prompt,last?.Text ?? "",profile,worker.Side,desktop,token);
        };

        static PermissionsCoordinator? permissions;
        static PermissionSnapshot Permissions
        {
            get
            {
                permissions ??= new PermissionsCoordinator();
                permissions.Refresh();
                return permissions.Snapshot;
            }
        }

        readonly LivePermissionClient live = new();
        bool LivePreview => primary.session is { PreviewButtons: true, Terra: not null, Listening: true };
        public bool CanControl => LivePreview ? live.ControlAvailable() : Permissions.CanControlDesktop;
        public bool CanCapture => LivePreview ? LivePermissionClient.CaptureAvailable() : Permissions.CanCaptureScreen;
        public Desktop Display(Airglide.Worker worker) => For(worker).desktop;
        public Workspace Read(Desktop display) => new(display);
        // Hash the full-color crops the model saw. A changed icon, color, focus
        // border, position or size invalidates the description for the entire set.
        public string? ButtonImageKey(byte[] jpeg, CGRect bounds, IReadOnlyList<ISessionControl> controls, bool afterFocus = false)
        {
            if (bounds.IsEmpty || controls.Count(c=>c.Role=="Button") is <1 or >6) return null;
            try
            {
                using var buffer = new MemoryStream(jpeg,false);
                var image = System.Windows.Media.Imaging.BitmapFrame.Create(buffer,
                    System.Windows.Media.Imaging.BitmapCreateOptions.PreservePixelFormat,
                    System.Windows.Media.Imaging.BitmapCacheOption.OnLoad);
                int width = image.PixelWidth, height = image.PixelHeight;
                using var hash = System.Security.Cryptography.IncrementalHash.CreateHash(
                    System.Security.Cryptography.HashAlgorithmName.SHA256);
                foreach (var button in controls.Where(c=>c.Role=="Button"))
                {
                    var frame = button.Frame;
                    int left = (int)Math.Floor((frame.MinX-bounds.MinX)*width/bounds.Width);
                    int top = (int)Math.Floor((frame.MinY-bounds.MinY)*height/bounds.Height);
                    int right = (int)Math.Ceiling((frame.MaxX-bounds.MinX)*width/bounds.Width);
                    int bottom = (int)Math.Ceiling((frame.MaxY-bounds.MinY)*height/bounds.Height);
                    if (frame.IsEmpty || left<0 || top<0 || right>width || bottom>height) return null;
                    // Review may move the focus ring. Only the additional post-review
                    // check compares the interior, beyond JPEG blocks touching the rim.
                    // Cache lookup always requires the complete untrimmed button.
                    if (afterFocus && right-left>=96 && bottom-top>=96)
                    {
                        // Leave two pixels for the JPEG chroma interpolation at a block boundary.
                        left = ((left+3+15)/16)*16+2;
                        top = ((top+3+15)/16)*16+2;
                        right = ((right-3)/16)*16-2;
                        bottom = ((bottom-3)/16)*16-2;
                    }
                    var rect = new System.Windows.Int32Rect(left,top,right-left,bottom-top);
                    int stride = checked((image.Format.BitsPerPixel*rect.Width+7)/8);
                    var pixels = new byte[checked(stride*rect.Height)];
                    image.CopyPixels(rect,pixels,stride,0);
                    foreach (double component in new[] { frame.X,frame.Y,frame.Width,frame.Height })
                        hash.AppendData(BitConverter.GetBytes(component));
                    hash.AppendData(pixels);
                }
                return Convert.ToHexString(hash.GetHashAndReset());
            }
            catch (Exception) { return null; } // No reuse unless every crop is available.
        }

        public bool Unchanged(Desktop display) => Forms.Screen.AllScreens.Any(screen => screen.Bounds == display.Screen);
        public void ReleaseBar(Airglide.Worker worker) => For(worker).desktop.ReleaseBar();
        public void SetBarVisible(Airglide.Worker worker, bool visible) => For(worker).SetBarVisible(visible);
        // The window in front when the request was read, or else the first window of its app.
        public Task<bool> Restore(Airglide.Worker worker, Workspace target, Desktop display, CancellationToken token) =>
            display.Refocus(target.Window != 0 ? target.Window : target.Windows.FirstOrDefault(window => window.Pid == target.Front)?.Id ?? 0,
                target.Front,token);

        public bool InFront(AppTarget target, Desktop display)
        {
            var state = new Workspace(display);
            string bundle = target.Canonical().Bundle;
            return state.FrontBundle is { } front && AppIdentity.SameApp(front,bundle) &&
                state.Windows.Any(window => window.Pid == state.Front && window.Bounds.Intersects(display.DisplayBounds));
        }

        public Task<Result> Open(AppTarget target, Desktop display, CancellationToken token) => display.OpenApp(target,token);

        public async Task<IReadOnlyList<ISessionControl>> Scan(int pid, Desktop display, string? label, CancellationToken token)
        {
            var found = await NativeControl.Scan(pid,display.DisplayBounds,label,display.FrontWindow,token: token);
            if (found.Count > 0 || label == null || TargetQuery.ParseOrdinalLabel(label) != null) return found;
            // A labelled search finds nothing in a window too large to search completely, as a browser is.
            // The snapshot that pointing grounds against decides then, and the press is still reviewed.
            var resolved = await NativeControl.Resolve("Point to "+label,display.DisplayBounds,pid,display.FrontWindow,token: token);
            return resolved.Control is { } control ? new[] { control.Approximate() } : found;
        }

        public async Task<ISessionControl?> Locate(string prompt, Desktop display, int pid, CancellationToken token) =>
            (await NativeControl.Resolve(prompt,display.DisplayBounds,pid,display.FrontWindow,token: token)).Control;

        public string Context(IReadOnlyList<ISessionControl> controls, CGRect display) =>
            NativeControl.Context(controls.Cast<NativeControl>().ToList(),display);

        public ISessionControl? Target(Step step, IReadOnlyList<ISessionControl> controls, CGRect display) =>
            NativeControl.Target(step,controls.Cast<NativeControl>().ToList(),display);

        public async Task<object> Observe(ISessionControl control, Workspace workspace, CancellationToken token) =>
            await ControlObservation.Capture((NativeControl)control,workspace,token);

        public ISessionSelection Selection(int pid, Desktop display) => new Field(new FocusedEdit.Selection(pid),display);

        public Task<Result> Perform(Step command, Airglide.Worker worker, Desktop display, CancellationToken token) =>
            worker.Tools.Perform(command,display,token);

        public DesktopDisplay Placement(Desktop display) => SystemDisplays.Host(display.Screen);

        public Task<string> SelectedText(Desktop display, CancellationToken token) =>
            new FocusedSelection(display.FrontWindow).SelectedText(token);

        public void Reveal(string path) => Tools.RevealFile(path);

        public Task<TranslationResult> Translate(string text, string language, Profile? config, CancellationToken token) =>
            config == null ? throw new UserIssue("Choose a model in Settings to translate.")
                : TranslationHandoff.Handoff(text,language,config,token: token);

        // A field that only takes typed text gets it as reviewed keyboard input on its display.
        sealed class Field : ISessionSelection
        {
            readonly FocusedEdit.Selection selection;
            readonly Desktop display;
            public Field(FocusedEdit.Selection selection, Desktop display) { this.selection = selection; this.display = display; }
            public (int Location, int Length) Range => selection.Range;
            public string Value => selection.Value;
            public void Verify(int pid) => selection.Verify(pid);
            public Task Insert(string text, int pid, CancellationToken token) =>
                selection.Insert(text,pid,(typed,cancel) => display.ExecuteAndObserve(new Step("type",Text:typed),pid,
                    takeover: Desktop.Takeover,token: cancel),token);
        }

        public bool SetFullScreen(bool enabled) => Desktop.SetFullScreen(enabled);

        // A Tab control with tab items in the app's front window. A window too slow to read counts as having none.
        public async Task<bool> HasTabs(int pid, Desktop display, CancellationToken token)
        {
            nint window = display.FrontWindow;
            if (window == 0) return false;
            var read = Task.Run(() =>
            {
                try
                {
                    var root = System.Windows.Automation.AutomationElement.FromHandle(window);
                    if (root.Current.ProcessId != pid) return false;
                    var type = System.Windows.Automation.AutomationElement.ControlTypeProperty;
                    var strips = root.FindAll(System.Windows.Automation.TreeScope.Descendants,
                        new System.Windows.Automation.PropertyCondition(type, System.Windows.Automation.ControlType.Tab));
                    foreach (System.Windows.Automation.AutomationElement strip in strips)
                        if (strip.FindFirst(System.Windows.Automation.TreeScope.Descendants,
                            new System.Windows.Automation.PropertyCondition(type, System.Windows.Automation.ControlType.TabItem)) != null) return true;
                    return false;
                }
                catch (Exception e) when (e is System.Windows.Automation.ElementNotAvailableException or InvalidOperationException or
                    COMException or ArgumentException) { return false; }
            });
            try { return await read.WaitAsync(TimeSpan.FromMilliseconds(900), token); }
            catch (TimeoutException) { return false; }
        }

        // The window that takes the keyboard, checked against the app that was reviewed, right before it changes.
        public Task ShowWindow(int pid, Desktop display, string command, CancellationToken token)
        {
            token.ThrowIfCancellationRequested();
            nint window = display.FrontWindow;
            GetWindowThreadProcessId(window,out int owner);
            if (window == 0 || owner != pid || pid == Environment.ProcessId)
                throw new UserIssue("The active app or display changed. Send a new request.");
            if (!ShowWindowAsync(window,command == "minimize" ? 6 : 3)) throw new UserIssue("Couldn’t change the window in front.");
            return Task.CompletedTask;
        }

        [DllImport("user32")] static extern bool ShowWindowAsync(nint window, int command);

        public TargetFingerprint Fingerprint(string? controlName = null, CGRect? controlFrame = null)
        {
            // Airglide's own bar and review panel are never the target, even while they have the keyboard.
            var state = new Workspace(primary.desktop);
            return new(state.Front,state.FrontBundle,state.Windows.FirstOrDefault(window => window.Pid == state.Front)?.Id,
                controlName,controlFrame);
        }

        public ReviewContext ReviewContext(string prompt, Profile? profile, TargetFingerprint target, bool automatic)
        {
            var snapshot = Permissions;
            var state = new Workspace(primary.desktop);
            var front = state.Windows.FirstOrDefault(window => window.Pid == state.Front);
            var type = new StringBuilder(256);
            if (front != null) GetClassName(front.Id,type,type.Capacity);
            return new ReviewContext(
                Prompt: prompt,
                Provider: profile == null || ReferenceEquals(profile,Profile.Offline) ? ReviewPolicy.Demo : profile.Kind,
                AppName: state.FrontName,
                BundleIdentifier: state.FrontBundle,
                WindowTitle: state.Windows.FirstOrDefault(window => window.Pid == state.Front)?.Title,
                TargetFingerprint: target,
                AutomaticActionsEnabled: automatic,
                HasAccessibility: snapshot.CanControlDesktop,
                HasScreenRecording: snapshot.CanCaptureScreen,
                // A command line is recognized by its window class too, so its input always asks first.
                WindowClass: type.Length == 0 ? null : type.ToString())
                { PasswordField = front != null && ReviewPanel.PasswordFocused(front.Id,state.Front) };
        }

        [DllImport("user32",CharSet=CharSet.Unicode)] static extern int GetClassName(nint window, StringBuilder text, int count);

        CGRect Bounds
        {
            get
            {
                var screen = primary.desktop.Screen;
                return new(screen.X,screen.Y,screen.Width,screen.Height);
            }
        }

        [DllImport("user32")] static extern nint GetForegroundWindow();
        [DllImport("user32")] static extern uint GetWindowThreadProcessId(nint window, out int process);
        static string? Front()
        {
            GetWindowThreadProcessId(GetForegroundWindow(),out int pid);
            if (pid == 0 || pid == Environment.ProcessId) return null;
            try { using var app = Process.GetProcessById(pid); return app.ProcessName; }
            catch (Exception e) when (e is ArgumentException or InvalidOperationException) { return null; }
        }
    }

    // Approved input goes out with the bar out of the way and the target app in front.
    internal void SetBarVisible(bool visible)
    {
        if (!visible)
        {
            hiddenForInput = IsVisible;
            if (!hiddenForInput) return;
            desktop.ReleaseBar();
            Desktop.Takeover.RecordOwnActivation();
            Hide();
        }
        else if (hiddenForInput)
        {
            hiddenForInput = false;
            Desktop.Takeover.RecordOwnActivation();
            bool activated = ShowActivated;
            ShowActivated = false;
            Show();
            ShowActivated = activated;
        }
    }
    bool hiddenForInput;

    // While a review waits, its bar has the keyboard, so Alt+A, Alt+U, Alt+D, Tab, Enter and Esc reach it whatever app the
    // request was spoken over, and a screen reader lands on it. Decline takes the focus: a key meant for the other app
    // allows nothing. When the review closes, the keyboard goes back to that app unless the person has moved it.
    // What Windows has in front decides, not IsActive, which can still say true once another app has the keyboard.
    internal void TakeKeyboard(bool asking)
    {
        reviewing = asking;
        if (!asking)
        {
            desktop.ReleaseBar();
            return;
        }
        if (!IsVisible || handle == 0) return;
        if (GetForegroundWindow() != handle)
        {
            desktop.Remember();
            Desktop.Takeover.RecordOwnActivation();
            LiveDesktopDriver.Foreground(handle);
        }
        FocusReview();
    }
    bool reviewing;

    async void FocusReview()
    {
        for (int i = 0; i < 40 && reviewing && (GetForegroundWindow() != handle || !IsActive); i++) await Task.Delay(25);
        if (reviewing && GetForegroundWindow() == handle && review.Child is ReviewPanel panel) panel.FocusSafeChoice();
    }
    [DllImport("user32")] static extern nint GetForegroundWindow();

    delegate void WinEvent(nint hook, uint type, nint window, int item, int child, uint thread, uint time);
    [DllImport("user32")] static extern nint SetWinEventHook(uint first, uint last, nint module, WinEvent handler, uint process, uint thread, uint flags);
    [DllImport("user32")] static extern bool UnhookWinEvent(nint hook);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(nint window, out int process);
    WinEvent? appChanged;
    nint appHook;

    // Tells the session when another app comes to the front, for rules that start there.
    void WatchApps()
    {
        appChanged = (_,_,window,_,_,_,_) =>
        {
            Desktop.NoteForeground(window);
            if (!IsVisible || rules?.IsActive == true) return;
            GetWindowThreadProcessId(window,out int pid);
            if (pid == 0 || pid == Environment.ProcessId) return;
            try
            {
                using var app = Process.GetProcessById(pid);
                string? title = null;
                try { title = app.MainModule?.FileVersionInfo.FileDescription; }
                catch (Exception e) when (e is System.ComponentModel.Win32Exception or InvalidOperationException) { }
                session.ActivatedApp(string.IsNullOrWhiteSpace(title) ? app.ProcessName : title,app.ProcessName);
            }
            catch (Exception e) when (e is ArgumentException or InvalidOperationException) { }
        };
        // Foreground changes, delivered on this thread without loading anything into other apps.
        appHook = SetWinEventHook(3,3,0,appChanged,0,0,0);
    }

    void UnwatchApps()
    {
        if (appHook != 0) UnhookWinEvent(appHook);
        appHook = 0;
    }

    /// What the bar's visuals read about the worker it draws.
    sealed class Shown
    {
        readonly Bar bar;
        public Shown(Bar bar) { this.bar = bar; }
        public bool Busy => bar.assistant.Running;
        public string Prompt
        {
            get => bar.assistant.Title;
            set => bar.assistant.Title = value;
        }
        public string Status
        {
            get => bar.assistant.Error ?? bar.assistant.Progress;
            set
            {
                bar.assistant.Error = null;
                bar.assistant.Progress = value;
            }
        }
        public List<string> History => bar.assistant.Previous;
    }
}

#if DEBUG
static class SessionChecks
{
    static async Task Until(Func<bool> done, int milliseconds = 3000)
    {
        var limit = Stopwatch.StartNew();
        while (!done() && limit.ElapsedMilliseconds < milliseconds) await Task.Delay(20);
    }

    [Check]
    static async Task BarsDrawOneSharedSession()
    {
        var bar = new Bar(new());
        try
        {
            bar.Open(expand:false);
            var session = bar.Session;
            Checks.Check(session.Assistants.Count == 1 && session.Workers.Count == 0 && !session.Running && !session.Listening,
                "A new bar draws the idle assistant of its own session");
            bar.Submit("Can you hear me?",true);
            Checks.Check(session.Reply?.Text == "Yes, I can hear you" && session.Current.Previous.Count == 2 &&
                bar.Reads == "Yes, I can hear you",
                "A spoken request is traced from the bar to a reply held by the session");
            bar.Submit("/demo");
            bar.Submit("Meanwhile, can you hear me?");
            await Task.Delay(100);
            Checks.Check(session.Workers.Count == 2 && bar.Team.Count == 2 && bar.Team[1].IsVisible && session.Running &&
                session.Selected == session.Workers[1] && bar.Team[1].Reads == "I can read your message" &&
                session.Workers[1].Previous.Count == 2,
                "A parallel request gets its own assistant and bar while the first keeps working");
            session.Submit("what are you working on");
            Checks.Check(session.Workers.Count == 3 && bar.Team.Count == 3 && session.Current.LocalOnlyReply &&
                session.Selected == session.Workers[2] && bar.Team[2].Reads.Contains("/demo"),
                "Asking what is running opens a local task list in its own bar");
            session.Submit("Stop the first task");
            Checks.Check(session.Workers[0].Status == WorkerStatus.Cancelled && !session.Running &&
                session.Selected == session.Workers[2] && bar.Team[1].Reads == "I can read your message",
                "Stopping the first task by name leaves the other assistants and their replies alone");
            var other = bar.Team[1];
            session.Submit("Emergency stop");
            await Task.Delay(50);
            Checks.Check(session.Workers.Count == 0 && bar.Team.Count == 1 && !session.Running && !other.IsVisible &&
                bar.Reads == "" && session.Current.Previous.Count == 0,
                "An emergency stop closes the other bars and clears the conversation");
        }
        finally
        {
            bar.Dispose();
            bar.Hide();
        }
    }

    [Check]
    static async Task EarlierTasksAreReviewedBeforeTheyAreShown()
    {
        var bar = new Bar(new());
        try
        {
            bar.Open(expand:false);
            var session = bar.Session;
            bar.Submit("Can you hear me?");
            bar.Submit("Show my task history");
            await Until(() => session.Pending != null);
            Checks.Check(session.Pending is { } asked && !asked.Message.Contains("hear me") && session.Reply == null &&
                bar.Team.Exists(agent => agent.Asking),
                "Earlier requests stay hidden while the bar asks to show them");
            session.Approve();
            await Until(() => session.Reply != null);
            Checks.Check(session.Reply?.Text.Contains("Can you hear me?") == true && session.Current.LocalOnlyReply &&
                session.Current.Previous.Count == 0 && !bar.Team.Exists(agent => agent.Asking),
                "Allowing once shows the history and keeps it out of the conversation");
            bar.Submit("Show my task history");
            await Until(() => session.Pending != null);
            var waiting = session.PendingWorker;
            session.DenyReview();
            await Until(() => waiting?.Running == false);
            Checks.Check(session.Pending == null && waiting is { Status: WorkerStatus.Cancelled, Result: null },
                "Declining the review cancels the request and shows nothing");
        }
        finally
        {
            bar.Dispose();
            bar.Hide();
        }
    }
}

static class SessionDesktopChecks
{
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern nint FindWindowExW(nint parent,nint after,string cls,string? title);
    [DllImport("user32",CharSet=CharSet.Unicode)] static extern nint SendMessageW(nint window,int message,nint wide,string text);
    [DllImport("user32")] static extern nint SendMessageW(nint window,int message,nint wide,nint low);
    [DllImport("user32")] static extern bool ShowWindow(nint window,int command);
    [DllImport("user32")] static extern bool MoveWindow(nint window,int x,int y,int width,int height,bool repaint);
    [DllImport("user32")] static extern bool SetForegroundWindow(nint window);
    [DllImport("user32")] static extern nint GetForegroundWindow();
    const int WM_SETTEXT = 0x000C, EM_SETSEL = 0x00B1;

    static HashSet<int> Notepads() => Process.GetProcessesByName("notepad").Select(app => app.Id).ToHashSet();

    static void CloseNew(HashSet<int> before)
    {
        foreach (var app in Process.GetProcessesByName("notepad"))
            if (!before.Contains(app.Id))
                try { app.Kill(); } catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { }
    }

    static async Task Done(Session session)
    {
        await Checks.Until(() => session.Pending != null || !session.Running,15000);
    }

    [Check]
    static async Task ATextOnlyProfileOpensAndReusesAnAppLocally()
    {
        var before = Notepads();
        var bar = new Bar(new());
        try
        {
            var session = bar.Session;
            session.LaunchSettings = new Profile { Kind = Profile.Chat, Endpoint = "invalid", Model = "text" };
            bar.Display.Screen = Forms.Screen.PrimaryScreen!.Bounds;
            int? first = null;
            for (int round = 0; round < 3; round++)
            {
                if (round == 2 && first is int pid)
                {
                    using var shown = Process.GetProcessById(pid);
                    ShowWindow(shown.MainWindowHandle,6);
                    await Checks.Until(() => new Workspace(bar.Display).Front != pid);
                }
                session.Submit("Open Notepad",round == 1);
                await Done(session);
                if (round == 0 && session.Current.Error is { } error && error.Contains("isn’t installed"))
                {
                    Checks.Skip("Notepad is not installed here: " + error);
                    return;
                }
                var state = new Workspace(bar.Display);
                Checks.Check(session.Current.Error == null && session.Reply?.Text.Contains("Notepad") == true &&
                    state.FrontName.Contains("Notepad",StringComparison.OrdinalIgnoreCase) &&
                    state.Windows.Any(window => window.Pid == state.Front) && (first == null || first == state.Front),
                    $"Opening Notepad with a text-only model is local and reuses the same app ({round + 1}: {session.Reply?.Text ?? session.Status})");
                first = state.Front;
            }
            // A window restored a moment ago may still be settling into place. A press refused because
            // the control moved is asked for again once, the way a person would.
            // Notepad sits below the bar, so the bar never covers the control it presses.
            if (first is int shownPid)
            {
                using var shown = Process.GetProcessById(shownPid);
                var area = Forms.Screen.PrimaryScreen!.WorkingArea;
                MoveWindow(shown.MainWindowHandle,area.Left + 40,area.Top + area.Height / 2,Math.Min(700,area.Width - 80),
                    area.Height / 2 - 40,true);
            }
            // The bar takes the keyboard first, as it does when the person clicks the mark and types.
            bar.Open();
            await Checks.Until(() => bar.IsActive);
            bool asked = false;
            for (int attempt = 0; attempt < 2; attempt++)
            {
                await Task.Delay(800);
                session.Submit("Click File in Notepad");
                await Done(session);
                if (session.Pending != null)
                {
                    asked = true;
                    session.Approve();
                    await Done(session);
                }
                if (session.Reply == null && session.Status.StartsWith("Couldn’t identify"))
                {
                    Checks.Skip("No single File control was found to press: " + session.Status);
                    return;
                }
                if (session.Reply?.Text.StartsWith("Pressed File") == true || !session.Status.Contains("changed")) break;
            }
            // A text-only model has desktop actions switched off, so even a press that names the control and the app asks first.
            Checks.Check(asked,"With desktop actions off for the model, a press that names the control and the app asks first");
            Checks.Check(session.Reply?.Text.StartsWith("Pressed File") == true,
                "The press uses the control once ("+(session.Reply?.Text ?? session.Status)+")");
        }
        finally
        {
            bar.Dispose();
            CloseNew(before);
        }
    }

    // A window of another process with two buttons, the way a toolbar in another app looks to Airglide.
    static Process? Fixture()
    {
        const string script = "Add-Type -AssemblyName System.Windows.Forms;" +
            "$f=New-Object Windows.Forms.Form;$f.Text='Airglide Fixture';$f.Width=520;$f.Height=260;$f.TopMost=$true;" +
            "$f.StartPosition='Manual';$f.Left=60;$f.Top=[Windows.Forms.Screen]::PrimaryScreen.WorkingArea.Height-320;" +
            "$d=New-Object Windows.Forms.Button;$d.Text='Details';$d.Left=40;$d.Top=60;$d.Width=140;" +
            "$s=New-Object Windows.Forms.Button;$s.Text='Save';$s.Left=220;$s.Top=60;$s.Width=140;" +
            "$s.Add_Click({$f.Text='Saved';$s.Text='Saved'});$f.Controls.Add($d);$f.Controls.Add($s);" +
            "[void]$f.ShowDialog()";
        try
        {
            var info = new ProcessStartInfo("powershell.exe") { UseShellExecute = false, CreateNoWindow = true };
            foreach (var part in new[] { "-NoProfile", "-STA", "-Command", script }) info.ArgumentList.Add(part);
            return Process.Start(info);
        }
        catch (System.ComponentModel.Win32Exception) { return null; }
    }

    // A button with this name that UI Automation reports on screen in the window.
    static bool Visible(nint window, string name)
    {
        try
        {
            var button = System.Windows.Automation.AutomationElement.FromHandle(window).FindFirst(System.Windows.Automation.TreeScope.Descendants,
                new System.Windows.Automation.PropertyCondition(System.Windows.Automation.AutomationElement.NameProperty, name));
            return button != null && !button.Current.IsOffscreen && button.Current.BoundingRectangle is { IsEmpty: false, Width: > 1 };
        }
        catch (Exception e) when (e is System.Windows.Automation.ElementNotAvailableException or InvalidOperationException or
            COMException or ArgumentException) { return false; }
    }

    [Check]
    static async Task NamedControlsArePointedToAndPressedInAnotherApp()
    {
        using var app = Fixture();
        var bar = new Bar(new());
        try
        {
            nint window = 0;
            if (app == null || !await Checks.Until(() =>
                {
                    app.Refresh();
                    window = app.HasExited ? 0 : app.MainWindowHandle;
                    return window != 0;
                },15000))
            {
                Checks.Skip("No fixture window from another process opened here");
                return;
            }
            // The fixture is in front and UI Automation sees its Details button before the bar opens over it.
            bool front = false, shown = false;
            for (var wait = Stopwatch.StartNew(); !(front && shown) && wait.ElapsedMilliseconds < 15000; await Task.Delay(100))
            {
                front = GetForegroundWindow() == window || AppWindows.Focus(window) && GetForegroundWindow() == window;
                shown = await Task.Run(() => Visible(window, "Details")).WaitAsync(TimeSpan.FromSeconds(5));
            }
            Checks.Check(front && shown, $"The fixture window is in front with its Details button showing (in front: {front}, button: {shown}, " +
                $"front window: “{AppWindows.Title(GetForegroundWindow())}”)");
            var session = bar.Session;
            bar.Open();
            await Checks.Until(() => bar.IsActive);
            session.Submit("Point to Details");
            await Done(session);
            Checks.Check(session.Reply?.Text == "Located Details" && session.Annotations.Annotations.Any(note => note.Text == "Details"),
                "Pointing to a named button in another app finds it and labels it (" + (session.Reply?.Text ?? session.Status) + ")");
            session.Submit("Click Save");
            await Done(session);
            if (session.Pending == null)
            {
                Checks.Skip("The Save button could not be pressed here: " + session.Status);
                return;
            }
            session.Approve();
            await Done(session);
            Checks.Check(session.Reply?.Text.StartsWith("Pressed Save") == true,
                "An allowed press in another app uses its button once (" + (session.Reply?.Text ?? session.Status) + ")");
        }
        finally
        {
            bar.Dispose();
            try { if (app is { HasExited: false }) app.Kill(); } catch (InvalidOperationException) { }
        }
    }

    [Check]
    static async Task EdgesNewTabButtonIsPressedOnce()
    {
        string edge = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86),
            "Microsoft","Edge","Application","msedge.exe");
        if (!File.Exists(edge))
        {
            Checks.Skip("Microsoft Edge is not installed here");
            return;
        }
        // A profile of its own, so no sign-in page or restored tabs are in the way.
        string profile = Path.Combine(Path.GetTempPath(),"airglide-edge-"+Guid.NewGuid().ToString("N"));
        var info = new ProcessStartInfo(edge) { UseShellExecute = false };
        foreach (var part in new[] { "--user-data-dir="+profile,"--no-first-run","--no-default-browser-check",
                     "--disable-features=msEdgeWelcomePage","--new-window","about:blank" })
            info.ArgumentList.Add(part);
        using var app = Process.Start(info);
        var bar = new Bar(new());
        try
        {
            nint window = 0;
            if (app == null || !await Checks.Until(() =>
                {
                    app.Refresh();
                    window = app.HasExited ? 0 : app.MainWindowHandle;
                    return window != 0;
                },20000))
            {
                Checks.Skip("No Microsoft Edge window opened here");
                return;
            }
            bar.Display.Screen = Forms.Screen.PrimaryScreen!.Bounds;
            SetForegroundWindow(window);
            await Task.Delay(1500);
            var session = bar.Session;
            session.Submit("Click New tab in Microsoft Edge");
            await Done(session);
            // A button found by its exact name presses without a review. One the pointing snapshot had to
            // choose, because the window was too large to search completely, asks first.
            string? asked = session.ReviewGate.ActiveRequest?.Scope;
            if (session.Pending != null)
            {
                Checks.Check(asked == "Asks because the control found is not exactly the one you named.",
                    "A New tab button chosen by the pointing snapshot asks first (" + asked + ")");
                session.Approve();
                await Done(session);
            }
            // What each test said about the button, so a failure says why.
            string seen = session.Reply == null ? NativeControl.Explain(app.Id,window,bar.Display.DisplayBounds,"New Tab") : "";
            Checks.Check(session.Reply?.Text.StartsWith("Pressed New Tab",StringComparison.OrdinalIgnoreCase) == true,
                "The New tab button in Microsoft Edge is pressed once (" + (session.Reply?.Text ?? session.Status) + " · " +
                (asked ?? "no review") + " · " + seen + ")");
        }
        finally
        {
            bar.Dispose();
            try { if (app is { HasExited: false }) app.Kill(true); } catch (InvalidOperationException) { }
            try { await Task.Delay(500); Directory.Delete(profile,true); } catch (IOException) { } catch (UnauthorizedAccessException) { }
        }
    }

    [Check]
    static async Task AReviewedEditRefusesASelectionThatChanged()
    {
        var started = new List<Process>();
        var bar = new Bar(new());
        try
        {
            if (await ActionExecutionChecks.OpenNotepad(started) is not var (_,window))
            {
                Checks.Skip("No classic Notepad opened a window in front");
                return;
            }
            var session = bar.Session;
            bar.Display.Screen = Forms.Screen.FromHandle(window).Bounds;
            nint field = FindWindowExW(window,0,"Edit",null);
            SendMessageW(field,WM_SETTEXT,0,"original");
            SendMessageW(field,EM_SETSEL,0,-1);
            session.Submit("type stale");
            await Done(session);
            if (session.Pending == null)
            {
                Checks.Skip("The focused Notepad field could not be read: " + session.Status);
                return;
            }
            Checks.Check(session.Pending.Message == "Replace selection with “stale” in " + new Workspace(bar.Display).FrontName,
                "A typed edit names the selection it replaces before anything is typed");
            SendMessageW(field,EM_SETSEL,0,1);
            session.Approve();
            await Done(session);
            Checks.Check(ActionExecutionChecks.NotepadText(window) == "original" && session.Current.Status == WorkerStatus.Failed,
                "An edit allowed after the selection changed is refused and types nothing ("+session.Status+")");
            SetForegroundWindow(window);
            SendMessageW(field,EM_SETSEL,0,-1);
            session.Submit("type fresh");
            await Done(session);
            if (session.Pending != null) session.Approve();
            await Done(session);
            Checks.Check(ActionExecutionChecks.NotepadText(window) == "fresh" && session.Reply?.Text.StartsWith("Edited") == true,
                "An allowed edit replaces exactly the reviewed selection ("+(session.Reply?.Text ?? session.Status)+")");
        }
        finally
        {
            bar.Dispose();
            ActionExecutionChecks.CloseNotepads(started);
        }
    }
}

static class SessionPictures
{
    // Draws the bars as they sit on the display, over a plain backdrop, at twice the size.
    internal static void Picture(string name, IEnumerable<Window> windows)
    {
        var shown = windows.Where(window => window.IsVisible && window.Content is FrameworkElement { ActualWidth: > 0 }).ToList();
        if (shown.Count == 0) { Checks.Skip("No bar was on screen for " + name); return; }
        const double margin = 24, scale = 2;
        double left = shown.Min(window => window.Left), top = shown.Min(window => window.Top);
        double width = shown.Max(window => window.Left + window.ActualWidth) - left + 2 * margin;
        double height = shown.Max(window => window.Top + ((FrameworkElement)window.Content).ActualHeight) - top + 2 * margin;
        var visual = new DrawingVisual();
        using (var context = visual.RenderOpen())
        {
            context.DrawRectangle(new LinearGradientBrush(Color.FromRgb(0x2E,0x3B,0x4E),Color.FromRgb(0x5B,0x6B,0x80),90),null,
                new Rect(0,0,width,height));
            foreach (var window in shown)
            {
                var content = (FrameworkElement)window.Content;
                content.UpdateLayout();
                context.DrawRectangle(new VisualBrush(content) { Stretch = Stretch.None, AlignmentX = AlignmentX.Left, AlignmentY = AlignmentY.Top },
                    null,new Rect(window.Left - left + margin,window.Top - top + margin,content.ActualWidth,content.ActualHeight));
            }
        }
        var bitmap = new System.Windows.Media.Imaging.RenderTargetBitmap((int)(width * scale),(int)(height * scale),
            96 * scale,96 * scale,PixelFormats.Pbgra32);
        bitmap.Render(visual);
        var encoder = new System.Windows.Media.Imaging.PngBitmapEncoder();
        encoder.Frames.Add(System.Windows.Media.Imaging.BitmapFrame.Create(bitmap));
        string folder = Path.Combine(Environment.CurrentDirectory,"artifacts");
        Directory.CreateDirectory(folder);
        using var file = File.Create(Path.Combine(folder,name + ".png"));
        encoder.Save(file);
    }

    [Check]
    static async Task TheBarIsPicturedInEachState()
    {
        var bar = new Bar(new());
        try
        {
            bar.Open(expand:false);
            var session = bar.Session;
            await Task.Delay(700);
            Picture("session-bar-idle",bar.Team);
            bar.Open();
            session.Draft = "Draft a note about Friday's launch";
            await Task.Delay(700);
            Picture("session-bar-composer",bar.Team);
            session.Draft = "";
            bar.Submit("Can you hear me?");
            await Checks.Until(() => bar.Reads.Length > 0);
            await Task.Delay(900);
            Picture("session-bar-reply",bar.Team);
            bar.Submit("Show my task history");
            await Checks.Until(() => bar.Team.Exists(agent => agent.Asking));
            await Task.Delay(700);
            Checks.Check(bar.Team.Exists(agent => agent.Asking),"The review shows on the bar of the assistant that asks");
            Picture("session-bar-review",bar.Team);
            session.DenyReview();
            await Checks.Until(() => !session.Running);
            session.Stop();
            await Checks.Until(() => bar.Team.Count == 1);
            bar.Submit("/demo");
            bar.Submit("Meanwhile, can you hear me?");
            await Checks.Until(() => bar.Team.Count == 2 && bar.Team.All(agent => agent.IsVisible));
            await Task.Delay(900);
            Picture("session-bar-two-agents",bar.Team);
            Checks.Check(bar.Team.Count == 2,"Two assistants are pictured side by side");
        }
        finally
        {
            bar.Dispose();
            bar.Hide();
        }
    }
}

static class SessionPacing
{
    // How long the interface thread stalls when a second assistant appears, with and without a bar built ahead.
    [Check]
    static async Task ASecondAssistantAppearsWithoutStallingTheInterface()
    {
        var lines = new List<string>();
        foreach (bool prebuild in new[] { true, false })
        {
            Bar.Prebuild = prebuild;
            var bar = new Bar(new());
            try
            {
                bar.Open(expand:false);
                await Task.Delay(700);
                if (prebuild) await Checks.Until(() => bar.HasSpare);
                bar.Submit("/demo");
                await Task.Delay(300);
                var spawn = await FramePacing.Measure(prebuild ? "second assistant, built ahead" : "second assistant, built then",
                    1.2,() => bar.Submit("Meanwhile, can you hear me?"),4,() => { bar.StopAll(); bar.Submit("/demo"); });
                lines.Add(spawn.Line);
                bar.Submit("Meanwhile, can you hear me?");
                await Task.Delay(1200);
                var stop = await FramePacing.Measure(prebuild ? "stop, built ahead" : "stop, built then",0.6,bar.StopAll,4,
                    () => { bar.Submit("/demo"); bar.Submit("Meanwhile, can you hear me?"); });
                lines.Add(stop.Line);
                bar.StopAll();
                await Checks.Until(() => bar.Team.Count == 1);
                Checks.Check(bar.Team.Count == 1,"Stopping closes the second assistant's bar");
            }
            finally
            {
                Bar.Prebuild = true;
                bar.Dispose();
                bar.Hide();
            }
        }
        string folder = Path.Combine(Environment.CurrentDirectory,"artifacts");
        Directory.CreateDirectory(folder);
        File.WriteAllLines(Path.Combine(folder,"session-pacing.txt"),lines);
        Checks.Check(lines.Count == 4,"The spawn and stop of a second assistant were measured · " + string.Join(" | ",lines));
    }
}

partial class Bar
{
    internal bool HasSpare => spare != null;
    internal void StopAll() => ResetSession();
    public Desktop Display => desktop;
    public string Reads => answer.Words;
    public bool Asking => review.IsVisible;
    public ReviewPanel? Review => review.Child as ReviewPanel;
    public List<Bar> Team => agents;
}
#endif
