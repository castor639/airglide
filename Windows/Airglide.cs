using System.Runtime.InteropServices;
using System.Windows.Automation;
using System.Windows.Interop;
using System.Windows.Input;
using System.Windows.Threading;

namespace Airglide;

class Program
{
    static readonly string[] Args = Environment.GetCommandLineArgs();
    public static string? Option(string key)
    {
        int i = Array.IndexOf(Args,key);
        return i >= 0 && i+1 < Args.Length ? Args[i+1] : null;
    }

    [STAThread]
    public static int Main()
    {
        StartupTimer.Begin();
        var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
#if DEBUG
        if (Option("--test") is string report) return Checks.Run(app,report);
        // The selection stress check starts copies of itself as other UI Automation clients.
        if (Option("--uia-poller") is string polled) return SelectionImportChecks.Poller(polled);
#endif
        // An elevated restart waits here for the instance it replaces.
        using var instance = LivePermissionClient.SingleInstance(Args);
        if (instance == null) { MessageBox.Show("Airglide is running. Press Ctrl+Alt+G to toggle it."); return 0; }
        try
        {
            Timings.Active = Timings.Open(Args);
            // A microphone switch never set is checked by opening the microphone once, while the window is built.
            MicrophoneAccess.Prefetch();
            var launch = Args.Contains("--local") ? Profile.Local : null;
            var prefs = Preferences.Load();
            StartupTimer.Mark("profiles read");
            var bar = new Bar(prefs,launch);
            StartupTimer.Mark("bar built");
            if (Timings.Active is { } timings) bar.ContentRendered += (_,_) => timings.Visible();
            app.Exit += (_,_) => bar.Dispose();
            bar.Launch(Args.Contains("--demo"));
            StartupTimer.Mark("first window opened");
            // What only the running app watches starts once the first window is drawn, so it never delays it.
            app.Dispatcher.BeginInvoke(DispatcherPriority.Background,() =>
            {
                bar.StartWatchers();
                StartupTimer.Mark("watchers started");
            });
            StartupTimer.Watch(app,bar);
            return app.Run();
        }
        catch (Exception e) { MessageBox.Show(e.Message,"Airglide"); return 1; }
    }
}

// One bar window draws one assistant. The session behind it owns the requests,
// the team, the models and the microphone.
sealed partial class Bar : Window, IDisposable
{
    [DllImport("user32.dll")] static extern bool RegisterHotKey(nint h, int id, uint mod, uint key);
    [DllImport("user32.dll")] static extern bool UnregisterHotKey(nint h, int id);
    readonly Forms.NotifyIcon? tray;
    readonly TextBox draft = new() { FontSize = 17, Width = 320, Padding = new(6), MaxLength = 3000,
        Background = Brushes.Transparent, BorderThickness = new(0), VerticalContentAlignment = VerticalAlignment.Center };
    readonly TextBlock hint = new() { Text = "Ask Airglide", Foreground = Ink("#67717E"), FontSize = 17,
        Margin = new(8,0,0,0), VerticalAlignment = VerticalAlignment.Center, IsHitTestVisible = false };
    readonly Mark logo = new(76,outlined:true);
    readonly Button launcher = new()
    {
        Template = new ControlTemplate(typeof(Button))
        {
            VisualTree = new FrameworkElementFactory(typeof(ContentPresenter))
        },
        Cursor = Cursors.Hand, FocusVisualStyle = null, RenderTransformOrigin = new(.5,.5),
        HorizontalAlignment = HorizontalAlignment.Center
    };
    readonly ScaleTransform logoScale = new();
    readonly TranslateTransform logoSlide = new();
    bool expanded;
    readonly Bubble answer = new();
    readonly StackPanel root = new();
    readonly Button stop;
    readonly TextBlock badge = new() { FontWeight = FontWeights.SemiBold, FontSize = 14,
        Margin = new(7,0,6,0), VerticalAlignment = VerticalAlignment.Center };
    readonly Border composer, status;
    readonly Button speak;
    readonly Session session;
    // The worker this bar draws. The first bar follows the first assistant of the session.
    Airglide.Worker assistant;
    readonly Shown worker;
    readonly Preferences prefs;
    readonly Voice voice;
    readonly Desktop desktop;
    readonly Bar primary;
    readonly List<Bar> agents;
    readonly Border review, usage;
    Profile? profile => session.Settings;
    // Set while this bar is the one listening. The visuals only ask whether it is there.
    static readonly CancellationTokenSource hearing = new();
    CancellationTokenSource? shownMic;
    CancellationTokenSource? mic
    {
        get => shownMic ?? (session.Listening && session.Current == assistant ? hearing : null);
        set => shownMic = value;
    }
    string notice
    {
        get => session.Current == assistant ? session.Status : "";
        set => session.Status = value;
    }
    Reply? shownReply;
    Flight? shownFlight;
    bool syncing, released;
    Settings? settings;
    RulesView? rules;
    nint handle;
    bool registered;
    public Session Session => session;

    public Bar(Preferences prefs, Profile? launch = null) : this(null,null,prefs,launch) { }

    Bar(Bar? source, Airglide.Worker? forked, Preferences prefs, Profile? launch = null, bool reserve = false)
    {
        this.prefs = prefs;
        primary = source?.primary ?? this;
        agents = source?.agents ?? new();
        voice = source?.voice ?? new();
        desktop = source?.desktop.Fork() ?? new();
        if (source != null) session = source.session;
        else
        {
            var sounds = new SoundMonitor();
            session = new Session(new Host(this),new Speech(sounds,new WindowsSpeechBackend(Recording)),prefs,sounds: sounds,
                inputLane: Desktop.Lane,takeover: Desktop.Takeover) { FastLoop = Environment.GetCommandLineArgs().Any(a => a is "--fast-loop" or "--terra-live"),
                    PreviewButtons = Environment.GetCommandLineArgs().Contains("--terra-preview"),
                    ReuseDescriptions = Environment.GetCommandLineArgs().Contains("--terra-reuse"),
                    Terra = Environment.GetCommandLineArgs().Contains("--terra-live") ? new TerraFeed() : null,
                    LaunchSettings = launch, SpeechModel = Recording == null ? LocalSpeech.Model : () => null };
            StartupTimer.Mark("session built");
        }
        assistant = forked ?? session.Current;
        worker = new(this);
        ShowActivated = source == null;
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        AllowsTransparency = true;
        Background = Brushes.Transparent;
        Topmost = true;
        Title = "Airglide";
        SizeToContent = SizeToContent.Height;
        FontFamily = new("Segoe UI");
        Content = new ScrollViewer { Content = AgentSurface(), VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled };
        var field = new Grid();
        field.Children.Add(draft);
        field.Children.Add(hint);
        AutomationProperties.SetName(draft,"Ask Airglide");
        draft.TextChanged += (_,_) =>
        {
            hint.Visibility = draft.Text.Length == 0 ? Visibility.Visible : Visibility.Hidden;
            if (!syncing) assistant.Draft = draft.Text;
        };
        speak = Glyph("\uE767",ToggleVoice,"Toggle spoken replies");
        var models = Glyph("\uE8A9",Menu,"Switch models and settings");
        composer = Pill(Row(new Border { Width=32 },field,Glyph("\uE720",Listen,"Listen · Ctrl+D"),speak,models,
            Glyph("\uE898",() => Submit(draft.Text),"Send")),"#EEFAFCFF",12);
        composer.VerticalAlignment = VerticalAlignment.Center;
        composer.Visibility = Visibility.Hidden;
        composer.Opacity = 0;
        // A near-transparent hit surface covers the space between the two strokes
        // on a layered Windows desktop, including the exact center of the mark.
        launcher.Content = new Border { Child=logo, Background=Ink("#01000000") };
        launcher.IsKeyboardFocusedChanged += (_,_) => logo.ShowFocus(launcher.IsKeyboardFocused);
        launcher.RenderTransform = new TransformGroup { Children = { logoScale, logoSlide } };
        launcher.Click += (_,_) =>
        {
            session.KeepOpen(assistant);
            if (expanded) { session.Fold(); return; }
            session.Select(assistant);
            session.Expand();
            SetExpanded(true);
        };
        AutomationProperties.SetName(launcher,"Open Airglide composer");
        if (source == null) AutomationProperties.SetAcceleratorKey(launcher,"Ctrl+Alt+G");
        var header = new Grid();
        header.Children.Add(composer);
        header.Children.Add(launcher);
        stop = Glyph("\uE71A",StopSelected,"Stop");
        status = Pill(Row(StatusLines(),stop));
        status.Padding = new(7,0,4,0);
        status.Margin = new(0,4,0,0);
        root.Children.Add(header);
        root.Children.Add(status);
        root.Children.Add(answer);
        // Closing the bubble dismisses the reply itself: its voice, its notes and its place in the conversation.
        answer.Dismissed += () => session.DismissReply(assistant);
        // Every bar can show the one open review. Only the bar of the worker that asked does.
        review = new Border { Child = new ReviewPanel(session.ReviewGate), Visibility = Visibility.Collapsed };
        root.Children.Add(review);
        AnimateReview();
        usage = Pill(Row(
            Btn("Continue",() => session.ResumeUsage(assistant,UsageRecoveryAction.ContinueWork)),
            Btn("Continue with voice",() => session.ResumeUsage(assistant,UsageRecoveryAction.ResumeVoice))));
        usage.Margin = new(0,4,0,0);
        usage.Visibility = Visibility.Collapsed;
        root.Children.Add(usage);
        root.Children.Add(microphone = MicrophoneHint());
        // Tooltips show on hover only. Keyboard focus on the mark would otherwise keep one over the status and reply.
        ToolTipService.SetShowsToolTipOnKeyboardFocus(this,false);
        ToolTipService.SetShowsToolTipOnKeyboardFocus(launcher,false);
        // A finished assistant does not close itself while the pointer is over its bar.
        MouseEnter += (_,_) => session.Hover(assistant,true);
        MouseLeave += (_,_) => session.Hover(assistant,false);
        PreviewKeyDown += (_,e) =>
        {
            if (e.Key == Key.Enter && draft.IsKeyboardFocused) Submit(draft.Text);
            else if (e.Key == Key.D && Keyboard.Modifiers == ModifierKeys.Control) Listen();
            else if (e.Key == Key.Escape)
            {
                if (expanded) session.Fold();
                else if (worker.Busy || mic != null) StopSelected();
                else if (this != primary) Close();
                else if (answer.Words.Length > 0 || badge.Text.Length > 0) StopSelected();
                else if (agents.Count==1) Toggle();
            }
            else return;
            e.Handled = true;
        };
        SourceInitialized += (_,_) =>
        {
            handle = new WindowInteropHelper(this).Handle;
            HwndSource.FromHwnd(handle).AddHook(Hook);
            if (tray != null)
            {
                registered = RegisterHotKey(handle,1,0x4003,0x47);
                if (!registered) tray.Text = "Airglide · Ctrl+Alt+G in use. Double-click to toggle.";
            }
            Desktop.Exclude(handle);
        };
        if (!reserve)
        {
            agents.Add(this);
            assistant.Changed += Redraw;
        }
        if (source != null)
        {
            Closed += (_,_) =>
            {
                agents.Remove(this);
                assistant.Changed -= Redraw;
                desktop.Clear();
                if (released) return;
                if (session.Workers.Contains(assistant)) session.Remove(assistant);
                primary.ArrangeAgents();
            };
            return;
        }
        WatchApps();
        session.Display = SystemDisplays.Display(Forms.Screen.PrimaryScreen!);
        session.UpdatePanels = LayoutPanels;
        session.ReleaseBar = () => { foreach (var agent in agents.ToArray()) agent.SetExpanded(false); };
        session.FocusBar = () => agents.Find(agent => agent.assistant == session.Current)?.SetExpanded(true);
        // Whether the pointer rests on an assistant's bar, read at its close deadline. A bar that appeared
        // under a still pointer has had no MouseEnter, and one that moved away no MouseLeave.
        session.PointerOver = worker => agents.Find(agent => agent.assistant == worker) is { IsVisible: true } bar
            ? bar.IsMouseOver : null;
        session.OpenSettings = () => Configure();
        session.OpenVoice = ConfigureVoice;
        // Voice settings once lived with the models. They move to the speech output the first time.
        if (!UserDefaults.Standard.Has(SpeechSettings.StorageKey) && prefs.Voice.Enabled)
            try { session.SetOutput(session.Output with { Enabled = true, VoiceID = prefs.Voice.VoiceID, Model = prefs.Voice.Model }); }
            catch (Exception e) { session.Status = "Voice · " + e.Message; }
        session.OpenRules = ShowRules;
        coaching = new CoachingOverlayView(session.Annotations,() => desktop.Screen,
            id => session.Annotations.Dismiss(id));
        // A callout on a control follows it as its window moves, in the app the person works in.
        coaching.FollowControls(() => desktop.FrontWindow);
        session.Changed += () =>
        {
            foreach (var agent in agents.ToArray()) agent.Redraw();
        };
        session.Meter.Changed += () =>
        {
            foreach (var agent in agents) agent.logo.Level = agent.mic != null ? session.Meter.Level : 0;
        };
        tray = new Forms.NotifyIcon { Icon = System.Drawing.Icon.ExtractAssociatedIcon(Environment.ProcessPath!),
            Text = "Airglide · Ctrl+Alt+G", Visible = true };
        StartupTimer.Mark("tray icon");
        Closing += (_,e) => { if (tray?.Visible == true) { e.Cancel = true; HideSession(); } };
        tray.DoubleClick += (_,_) => Toggle();
        tray.ContextMenuStrip = new Forms.ContextMenuStrip();
        tray.ContextMenuStrip.Opening += (_,_) =>
        {
            var items = tray.ContextMenuStrip.Items;
            items.Clear();
            items.Add("Show or Hide Airglide    Ctrl+Alt+G",null,(_,_)=>Toggle());
            items.Add("Toggle Command Field",null,(_,_)=>ToggleCommand());
            items.Add("Stop All",null,(_,_)=>ResetSession());
            // What "Allow for this app until I quit" allowed, each app taken back with one click.
            if (session.Approvals.Apps is { Count: > 0 } allowed)
            {
                var apps = new Forms.ToolStripMenuItem("Apps allowed until you quit");
                foreach (var grant in allowed)
                    apps.DropDownItems.Add(new Forms.ToolStripMenuItem(grant.Name+"  ×",null,(_,_)=>session.Approvals.Revoke(grant.App))
                        { AccessibleName = "Stop allowing "+grant.Name, ToolTipText = "Ask again before actions in "+grant.Name });
                items.Add(apps);
            }
            foreach (var p in prefs.Profiles.Prepend(Profile.Offline))
                items.Add(new Forms.ToolStripMenuItem(p.Title,null,(_,_)=>Switch(p))
                    { Checked = session.LaunchSettings == null && (p == profile || profile == null && p == Profile.Offline) });
            items.Add(Desktop.PaceMenu());
            items.Add("Play Offline Preview",null,(_,_)=>{ Open(); Submit("/demo"); });
            items.Add(new Forms.ToolStripSeparator());
            items.Add(new Forms.ToolStripMenuItem("Speak Replies",null,(_,_)=>ToggleVoice()) { Checked = session.Output.Enabled });
            items.Add("Rules…",null,(_,_)=>ShowRules());
            items.Add("Permissions…",null,(_,_)=>Permissions());
            items.Add("Settings…",null,(_,_)=>Configure());
            items.Add("Copy Last Status",null,(_,_)=>CopyStatus());
            items.Add(new Forms.ToolStripSeparator());
            items.Add("Quit Airglide",null,(_,_)=>{ tray.Visible = false; Application.Current.Shutdown(); });
        };
        voice.Failure = msg => notice = msg;
        if (Application.Current is { } app)
        {
            EventHandler returned = (_,_) => _ = RecheckMicrophone();
            app.Activated += returned;
            Closed += (_,_) => app.Activated -= returned;
        }
    }

    nint Hook(nint hwnd, int msg, nint wParam,nint lParam, ref bool handled)
    {
        // WM_MOUSEACTIVATE arrives before Windows clears the other app's keyboard focus.
        if (msg == 0x21) desktop.Remember();
        if (msg == 6 && (wParam & 65535) != 0) desktop.Remember(lParam);
        if (msg == 0x312 && wParam == 1) { Toggle(); handled = true; }
        // WM_DISPLAYCHANGE: a display was added, removed or resized.
        if (msg == 0x7E) Dispatcher.BeginInvoke(ScreenChanged);
        return 0;
    }
    void Toggle() { if (IsVisible) HideSession(); else Open(); }

    void ToggleCommand()
    {
        if (!IsVisible) Open(expand:false);
        if (session.Compact) Open(); else session.Fold();
    }

    /// Opens the first-run window. A model is offered there, never asked for.
    public AccessSetup Permissions(UserDefaults? defaults = null, PermissionsCoordinator? coordinator = null) =>
        AccessSetup.Present(prefs,() => Configure(),defaults,coordinator);

    /// What a launch shows first: the first-run window on a fresh profile, else the mark, with a note in the bar
    /// while Windows keeps the microphone switched off. The mark appears once the window closes.
    public void Launch(bool preview, UserDefaults? defaults = null, PermissionsCoordinator? coordinator = null)
    {
        var store = defaults ?? UserDefaults.Standard;
        bool plain = preview || session.LaunchSettings != null;
        if (!plain && FirstRun.AtLaunch(!AccessSetup.NeedsSetup(store),false,true) == FirstRun.Launch.Welcome)
        {
            new WindowInteropHelper(this).EnsureHandle();
            var welcome = Permissions(store,coordinator);
            welcome.Closed += (_,_) => Open(expand:welcome.Started);
            return;
        }
        Open(expand:false);
        // The microphone is read once the mark is on screen, so the launch never waits for the audio devices.
        if (!plain) Dispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle,async () =>
        {
            var readings = await Task.Run(() => MicrophoneAccess.Read());
            if (FirstRun.AtLaunch(true,MicrophoneAccess.SwitchedOff(MicrophoneAccess.Evaluate(readings)),
                    store.Bool(FirstRun.RemindersOffKey)) == FirstRun.Launch.Microphone)
                ShowMicrophone(readings,store);
        });
        if (preview) Submit("/demo");
    }

    // A display that moved or went away takes the bars on it and the other-screen panels with it.
    void ScreenChanged()
    {
        foreach (var assistant in session.Workers)
            if (assistant.Side is { } side && !Forms.Screen.AllScreens.Any(screen =>
                    SystemDisplays.Display(screen).Id == side.Display.Id && SystemDisplays.Display(screen).Bounds == side.Display.Bounds))
                side.Close();
        if (!IsVisible) return;
        if (!Forms.Screen.AllScreens.Any(screen => screen.Bounds == desktop.Screen)) { HideSession(); return; }
        ArrangeAgents();
    }
    void HideSession()
    {
        SetExpanded(false);
        ResetSession();
        Hide();
    }
    public void Open(bool expand = true)
    {
        desktop.Remember();
        if (!IsVisible)
        {
            desktop.Screen = Forms.Screen.FromPoint(Forms.Cursor.Position).Bounds;
            RestorePlace();
        }
        if (this == primary) session.Display = SystemDisplays.Display(Forms.Screen.FromRectangle(desktop.Screen));
        ArrangeAgents();
        Show();
        if (this == primary) Dispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle,Reserve);
        Refresh();
        Activate();
        if (expand)
        {
            session.Select(assistant);
            session.Expand();
            SetExpanded(true);
            draft.Focus();
        }
        else launcher.Focus();
    }

    void Menu()
    {
        var menu = new ContextMenu();
        foreach (var p in prefs.Profiles.Prepend(Profile.Offline))
        {
            var item = new MenuItem { Header = p.Title, IsChecked = profile == p || profile == null && p == Profile.Offline };
            item.Click += (_,_)=>Switch(p);
            menu.Items.Add(item);
        }
        menu.Items.Add(new Separator());
        var edit = new MenuItem { Header = "Manage models and voice…" };
        edit.Click += (_,_)=>Configure();
        menu.Items.Add(edit);
        menu.IsOpen = true;
    }

    void Configure()
    {
        if (primary != this) { primary.Configure(); return; }
        if (settings != null) { settings.Activate(); return; }
        settings = new Settings(prefs,voice,false) { OpenVoice = ConfigureVoice };
        settings.Closed += (_,_) =>
        {
            if (settings.ModelChanged)
            {
                session.ApplyModels();
                if (IsVisible) ArrangeAgents();
            }
            settings = null;
            foreach (var agent in agents.ToArray()) agent.Refresh();
        };
        settings.Show();
    }

    void ShowRules()
    {
        if (rules != null) { rules.Activate(); return; }
        rules = new RulesView(session.RuleStore,saveRule: session.SaveRule,removeRule: session.RemoveRule);
        rules.Closed += (_,_) => rules = null;
        rules.Show();
        rules.Activate();
    }

    Window? voicePage;
    EmergencyEscape? escape;
    IDisposable? takeoverWatch;
    NetworkStatus? network;
    ConnectivityWatcher? connectivity;
    string offline = "";

    /// Starts what only the running app watches: double Escape for an emergency stop and the network.
    public void StartWatchers()
    {
        // The person's own mouse and keyboard, so desktop work yields the moment they take over.
        // Airglide's input carries its own tag and is not counted.
        takeoverWatch = HumanInput.Attach(Desktop.Takeover,_ => Dispatcher.BeginInvoke(Refresh));
        // The local speech model loads once Airglide is on screen and idle, while nobody waits for it, so the
        // first press of the microphone button does not wait for the decoder and the model to come off the disk.
        Dispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle,async () =>
        {
            string? model = await Task.Run(LocalSpeech.Model);
            if (model != null && File.Exists(model)) _ = session.WarmUpSpeech(model).ContinueWith(_ => { },TaskScheduler.Default);
        });
        escape = new EmergencyEscape(new EscapeKeyMonitor());
        escape.Triggered += () => Dispatcher.BeginInvoke(ResetSession);
        escape.Start();
        network = new NetworkStatus();
        connectivity = new ConnectivityWatcher(new ConnectionMonitor(),network,() => EscapeKeyMonitor.Now,
            () => session.Settings is { } model && model.Endpoint.Length > 0 ? model.Url : null);
        connectivity.Changed += feedback => Dispatcher.BeginInvoke(() =>
        {
            if (feedback.State is ConnectionState.Offline)
            {
                offline = feedback.PrimaryLabel;
                if (!session.Running) session.Status = offline;
            }
            else if (offline.Length > 0)
            {
                if (session.Status == offline) session.Status = "";
                offline = "";
            }
        });
        network.Start();
        connectivity.Start();
    }

    // Voice output has its own page: the voice, the key and when replies are read aloud.
    void ConfigureVoice()
    {
        if (primary != this) { primary.ConfigureVoice(); return; }
        if (voicePage != null) { voicePage.Activate(); return; }
        Window? window = null;
        var page = new VoicePreferences(session.Narration,() => window?.Close());
        window = new Window { Title = "Airglide Voice", Content = new ScrollViewer { Content = page, Padding = new(26,18,26,18) },
            Width = 640, Height = 640, Background = Brushes.White, FontSize = 14,
            WindowStartupLocation = WindowStartupLocation.CenterScreen };
        window.Closed += (_,_) => voicePage = null;
        voicePage = window;
        window.Show();
        window.Activate();
    }

    void Switch(Profile p)
    {
        session.SwitchModel(p == Profile.Offline ? null : p);
        if (!primary.IsVisible) primary.Open();
        Refresh();
    }

    void ToggleVoice() => session.ToggleOutput();

    void Listen() => ListenWhenAllowed();

    // Stops this bar's task. When it is idle, stops listening, and when it is not
    // listening either, dismisses its reply or closes its bar.
    void StopSelected()
    {
        if (assistant.Running) session.CancelTask(assistant);
        else if (mic != null) session.StopVoice();
        else if (this != primary) Close();
        else
        {
            session.DismissReply(assistant);
            assistant.Error = null;
            assistant.Progress = "";
            if (heardLine.Visibility == Visibility.Visible) session.LastHeard = null;
            session.Status = "";
            desktop.Clear();
        }
    }

    void Reset()
    {
        if (this == primary) session.Stop();
        else Close();
    }

    void ResetSession()
    {
        session.Stop();
        if (IsVisible) ArrangeAgents();
    }

    public static (bool parallel,string text) Assignment(string request)
    {
        var assignment = new Assignment(request);
        return (assignment.Parallel,assignment.Prompt);
    }

    public void Submit(string input, bool spoken = false)
    {
        session.Select(assistant);
        session.Submit(input,spoken);
    }

    // Keeps one bar per assistant: the first bar follows the first assistant and every
    // other assistant gets a bar of its own for as long as it lives.
    void LayoutPanels()
    {
        var live = session.Assistants;
        bool changed = false;
        foreach (var clone in agents.Skip(1).ToArray())
        {
            if (live.Skip(1).Contains(clone.assistant)) continue;
            Retire(clone);
            changed = true;
        }
        if (assistant != live[0]) Bind(live[0]);
        var added = new List<Bar>();
        foreach (var next in live.Skip(1))
            if (!agents.Exists(agent => agent.assistant == next))
                added.Add(Clone(agents.Find(agent => agent.assistant == session.Selected) ?? this,next));
        if (added.Count == 0 && !changed) return;
        ArrangeAgents();
        foreach (var clone in added)
        {
            clone.reserved = false;
            clone.Show();
            clone.Appear();
        }
    }

    // One bar is built ahead, while the interface is idle, so a second assistant appears without
    // building a window then.
    Bar? spare;

    internal static bool Prebuild = true;

    void Reserve()
    {
        if (!Prebuild || spare != null || released || !IsVisible) return;
        // Shown far off the display, so its window and first frame already exist.
        spare = new Bar(this,session.Current,prefs,reserve: true)
            { reserved = true, Left = -32000, Top = -32000, Width = 410 };
        spare.Show();
    }
    // Set while a bar waits off the display to become the next assistant's.
    bool reserved;

    // A bar whose assistant is gone is hidden and kept as the spare, which costs less than closing it now.
    void Retire(Bar clone)
    {
        if (!Prebuild || spare != null || released)
        {
            clone.released = true;
            clone.Close();
            return;
        }
        agents.Remove(clone);
        clone.assistant.Changed -= clone.Redraw;
        clone.desktop.Clear();
        clone.answer.Write("");
        clone.shownReply = null;
        clone.shownFlight = null;
        clone.SetExpanded(false);
        clone.Hide();
        clone.reserved = true;
        spare = clone;
    }

    Bar Clone(Bar source, Airglide.Worker next)
    {
        var clone = spare;
        spare = null;
        Dispatcher.BeginInvoke(DispatcherPriority.ApplicationIdle,Reserve);
        if (clone == null) return new Bar(source,next,prefs);
        clone.desktop.Screen = source.desktop.Screen;
        clone.assistant = next;
        agents.Add(clone);
        next.Changed += clone.Redraw;
        clone.Redraw();
        return clone;
    }

    void Bind(Airglide.Worker next)
    {
        assistant.Changed -= Redraw;
        assistant = next;
        assistant.Changed += Redraw;
        Redraw();
    }

    // Draws whatever changed in this bar's worker or in the session.
    void Redraw()
    {
        if (!ReferenceEquals(shownReply,assistant.Result))
        {
            shownReply = assistant.Result;
            answer.Write(shownReply?.Text ?? "",shownReply?.Style);
        }
        if (!ReferenceEquals(shownFlight,assistant.Flight))
        {
            shownFlight = assistant.Flight;
            if (shownFlight == null) desktop.Clear();
            else desktop.Show(Guide(shownFlight));
        }
        if (draft.Text != assistant.Draft)
        {
            syncing = true;
            draft.Text = assistant.Draft;
            // A restored draft continues where it ends, so the next words are added, not prepended.
            draft.CaretIndex = draft.Text.Length;
            syncing = false;
        }
        bool asking = session.PendingWorker == assistant && session.Pending != null;
        review.Visibility = asking ? Visibility.Visible : Visibility.Collapsed;
        if (asking != reviewing) TakeKeyboard(asking);
        usage.Visibility = assistant.Status == WorkerStatus.Paused && assistant.UsageResume != null
            ? Visibility.Visible : Visibility.Collapsed;
        Refresh();
    }

    // A worker's pointer in the fractions of the display the overlay draws with.
    Step Guide(Flight flight)
    {
        double width = Math.Max(1,desktop.Screen.Width), height = Math.Max(1,desktop.Screen.Height);
        double x = Math.Clamp(flight.Target.X/width,0,1), y = Math.Clamp(flight.Target.Y/height,0,1);
        if (flight.Highlight is { } area)
            return new("highlight",flight.Callout ?? "",x,y,Math.Min(1-x,area.Width/width),Math.Min(1-y,area.Height/height));
        return new("point",flight.Callout ?? "",x,y);
    }

    public void Dispose()
    {
        if (this != primary) { Close(); return; }
        if (spare != null)
        {
            spare.reserved = false;
            spare.released = true;
            spare.Close();
            spare = null;
        }
        ResetSession();
        UnwatchApps();
        rules?.Close();
        if (registered) UnregisterHotKey(handle,1);
        tray?.Dispose();
        coaching?.Dispose();
        escape?.Dispose();
        takeoverWatch?.Dispose();
        HumanInput.StopAll();
        connectivity?.Dispose();
        network?.Dispose();
    }
    CoachingOverlayView? coaching;
}
