namespace Airglide;

sealed class VoiceMeter
{
    double level;
    public event Action? Changed;
    public double Level
    {
        get => level;
        set { level = value; Changed?.Invoke(); }
    }
}

/// A piece of desktop work chosen for a request. It runs for one worker, reports what it
/// is doing through the worker's progress and stops at the next safe boundary when cancelled.
delegate Task<Result> SessionWork(Worker worker, CancellationToken token);

/// One control on screen, found through the platform's accessibility tree.
interface ISessionControl
{
    string Name { get; }
    string Role { get; }
    CGRect Frame { get; }
    /// A click at the middle of the control, in fractions of the display.
    Step Click(CGRect display);
    /// Uses the control through its own accessible action. Nothing moves the pointer.
    Task Press(int pid, CancellationToken token = default);
    /// False when the control was not found by a complete search for exactly the label asked for.
    bool ExactMatch => true;
}

/// The selection in the field that has the keyboard focus in one app.
interface ISessionSelection
{
    (int Location, int Length) Range { get; }
    string Value { get; }
    /// Fails when the field or its selection changed since it was read.
    void Verify(int pid);
    Task Insert(string text, int pid, CancellationToken token);
}

/// The desktop as the session uses it: what is in front, the controls and selection of
/// the front app, opening apps, the local tools and the bars. The session decides what a
/// request is, reviews it and holds the input lane; these only read and act.
interface ISessionDesktop
{
    /// The display the assistants are on, in pixels.
    CGSize Size { get; }
    /// The name of the app in front, for rules that apply to one app.
    string? ActiveApp { get; }
    /// True when the app was started to edit one movie.
    bool MovieMode { get; }
    /// The movie the app was started with, or nothing.
    string? MovieFile { get; }
    /// Airglide may send input to other apps (Desktop Control).
    bool CanControl { get; }
    /// Airglide may read the screen (Screen Capture).
    bool CanCapture { get; }
    string? ButtonImageKey(byte[] jpeg, CGRect bounds, IReadOnlyList<ISessionControl> controls, bool afterFocus = false) => null;
    /// The display a worker works on: the one its bar is on.
    Desktop Display(Worker worker);
    /// What is in front and which windows are visible on a display, read now.
    Workspace Read(Desktop display);
    /// False once the display has moved, changed size or gone away.
    bool Unchanged(Desktop display);
    /// Gives the keyboard back to the app that had it before the bar.
    void ReleaseBar(Worker worker);
    /// Hides a worker's bar while its input goes out, and shows it again.
    void SetBarVisible(Worker worker, bool visible);
    /// Gives the keyboard back to the window a request was read for when one of Airglide's own windows has it, as after
    /// a click on the review or a request typed in the bar, and waits until that window is in front with its focused
    /// control. Another app in front is left as it is for the checks that follow. False when the window can't be brought back.
    Task<bool> Restore(Worker worker, Workspace target, Desktop display, CancellationToken token) => Task.FromResult(true);
    /// True when the app already has a visible window in front on the display.
    bool InFront(AppTarget target, Desktop display);
    /// Brings an app to the front of a display, launching it when it is not running.
    Task<Result> Open(AppTarget target, Desktop display, CancellationToken token);
    /// The visible controls of an app on a display, only those named like the label when one is given.
    Task<IReadOnlyList<ISessionControl>> Scan(int pid, Desktop display, string? label, CancellationToken token);
    /// The one control a "where is …" request means, or nothing.
    Task<ISessionControl?> Locate(string prompt, Desktop display, int pid, CancellationToken token);
    /// The controls as the model reads them, numbered from one.
    string Context(IReadOnlyList<ISessionControl> controls, CGRect display);
    /// The control a proposed click or point means, by number or by position.
    ISessionControl? Target(Step step, IReadOnlyList<ISessionControl> controls, CGRect display);
    /// The state of a control and its window, compared before and after a press.
    Task<object> Observe(ISessionControl control, Workspace workspace, CancellationToken token);
    /// The selection of the focused field in an app on a display.
    ISessionSelection Selection(int pid, Desktop display);
    /// Runs one local tool command for a worker on a display.
    Task<Result> Perform(Step command, Worker worker, Desktop display, CancellationToken token);
    /// The display as the conversation tools place their windows on it.
    DesktopDisplay Placement(Desktop display);
    /// The text selected in the app in front of a display.
    Task<string> SelectedText(Desktop display, CancellationToken token);
    /// Shows a saved file in the file manager.
    void Reveal(string path);
    /// Translates one utterance with the model in use.
    Task<TranslationResult> Translate(string text, string language, Profile? config, CancellationToken token);
    SessionWork OnSide(string prompt, Reply? last, Profile? profile, DesktopDisplay display);
    /// Returns false when the front window was already in that state.
    bool SetFullScreen(bool enabled);
    /// The window in front, and a control in it, as an approval is given for them.
    TargetFingerprint Fingerprint(string? controlName = null, CGRect? controlFrame = null);
    /// The front app and what Airglide may do, for the review policy.
    ReviewContext ReviewContext(string prompt, Profile? profile, TargetFingerprint target, bool automatic);
    /// Minimizes or maximizes the window of the app in front of a display, once its review is allowed.
    Task ShowWindow(int pid, Desktop display, string command, CancellationToken token) =>
        throw new UserIssue("This window can’t be changed here.");
    /// True when the front window of an app on a display shows a tab strip, read within a short time.
    Task<bool> HasTabs(int pid, Desktop display, CancellationToken token) => Task.FromResult(false);
}

/// Owns the request pipeline and everything the assistants share: the team, the status,
/// listening, the pending review, the models, the rules and the one input lane. The bar
/// windows only draw it.
sealed partial class Session
{
    WorkerCoordinator team = new();
    Worker Standby => team.Standby;
    public Worker Current => team.Current;
    public IReadOnlyList<Worker> Assistants => team.Assistants;
    public string Draft
    {
        get => Current.Draft;
        set => Current.Draft = value;
    }
    public Reply? Reply => Selected?.Result;
    string status = "";
    public string Status
    {
        get => status;
        set { status = value; Publish(); }
    }
    HeardWords? heard;
    /// What the recognizer wrote for the last spoken request, until the next request replaces it. Typed requests have none.
    public HeardWords? LastHeard
    {
        get => heard;
        set { heard = value; Publish(); }
    }
    /// Counts requests, so a bar can tell the outcome of a new request from the last one when their words are the same.
    public int Requests { get; private set; }
    public IReadOnlyList<Worker> Workers => team.Workers;
    /// The running, finished and earlier tasks, for the task list.
    public TaskOverviewSnapshot Snapshot() => team.Snapshot();
    public Worker? Selected => team.Selected;
    public Worker? PendingWorker { get; private set; }
    readonly WorkLane inputLane;
    public WorkLane InputLane => inputLane;
    public bool Running => team.Workers.Any(worker => worker.Running);
    public bool Listening { get; private set; }
    public bool Compact { get; private set; } = true;
    public VoiceMeter Meter { get; } = new();
    public Step? Pending { get; private set; }
    readonly SpeechOutput narration;
    public SpeechOutput Narration => narration;
    public SpeechSettings Output => narration.Settings;
    public bool Speaking => narration.Speaking;
    public bool Synthesizing => narration.Synthesizing;
    public Action OpenVoice = () => { };
    public Preferences Models { get; }
    public bool FastLoop { get; init; }
    public ITerraFeed? Terra { get; init; }

    async Task ListenTerra(CancellationToken token)
    {
        try
        {
            var profile = Settings;
            if (!TerraLoop.Eligible(profile) || !Desktop.CanCapture)
                throw new UserIssue("Choose GPT-6.1 Terra at OpenAI with screen context enabled.");
            await Terra!.Listen(this, profile!, text =>
            {
                if (token.IsCancellationRequested || !Listening || Speaking) return;
                if (TerraLoop.Interrupted(text))
                {
                    Stop();
                    Status = "Stopped. Please repeat the intended action.";
                    return;
                }
                if (!Running && Pending == null) VoiceCommand(text);
                else Status = "Finish or stop the current action first.";
            }, UpdateLevel, token);
            if (!token.IsCancellationRequested) StopVoice();
        }
        catch (Exception e)
        {
            if (!token.IsCancellationRequested)
            {
                Stop();
                Status = e is UserIssue ? e.Message : "Terra live connection failed. Listening stopped.";
            }
        }
    }
    Profile? launchSettings;
    public Profile? LaunchSettings
    {
        get => launchSettings;
        set { launchSettings = value; Publish(); }
    }
    /// The model in use, or nothing for local commands only.
    public Profile? Settings => LaunchSettings ?? Models.Active;
    public string ModelTitle => Settings?.Title ?? Profile.Offline.Title;
    public Action OpenSettings = () => { };
    public Action FocusBar = () => { };
    public Action ReleaseBar = () => { };
    public Action UpdatePanels = () => { };
    public ISessionDesktop Desktop { get; }
    /// The display the bars are on. Requests for the other screen are resolved against it.
    public DesktopDisplay Display { get; set; }
    /// The displays to choose from. Tests set it; otherwise the system is asked each time.
    public DisplayTopology? Topology { get; set; }
    readonly Dictation speech;
    readonly SoundMonitor sounds;
    readonly Dictionary<Guid, EventTriggerEngine> audioTriggers = new();
    public RuleStore RuleStore { get; }
    public IReadOnlyList<Rule> Rules { get; private set; }
    public Action OpenRules = () => { };
    /// Continues a worker that paused on a usage warning. Returns false when none is waiting.
    public bool ResumeUsage(Worker worker, UsageRecoveryAction action) =>
        worker.UsageResume?.TrySetResult(action) == true;
    DateTimeOffset nextAppTrigger = DateTimeOffset.MinValue;
    readonly LocalSpeech localSpeech;
    readonly VoiceEndpoint endpoint = new();
    CancellationTokenSource? voiceTask, silence;
    Guid voiceTurn = Guid.NewGuid();
    bool freshTurn;
    /// When a pause ends an utterance and how long listening waits for the rest of a request.
    public VoiceEndpoint.Timing ListeningTiming { get => endpoint.Timings; set => endpoint.Timings = value; }
    TimeSpan VoiceNow => Now() - DateTimeOffset.UnixEpoch;
    readonly HumanTakeoverMonitor takeover;
    public HumanTakeoverMonitor Takeover => takeover;
    readonly ReviewGate reviewGate = new();
    public ReviewGate ReviewGate => reviewGate;
    /// Apps allowed until Airglide quits and requests already allowed. Switching models clears them.
    public ApprovalMemory Approvals { get; } = new();
    /// The coaching callouts and drawings the assistants put over other apps.
    public AnnotationStore Annotations { get; } = new();

    /// Raised after anything the bars show has changed.
    public event Action? Changed;
    /// The time, and the wait between the steps of the preview. Tests replace them.
    public Func<DateTimeOffset> Now = () => DateTimeOffset.Now;
    public Func<int, CancellationToken, Task> Sleep = Task.Delay;
    /// Seconds on a clock that never goes back, for telling repeated sounds apart.
    public Func<double> Uptime = () => Environment.TickCount64 / 1000.0;

    public Session(ISessionDesktop desktop, Dictation speech, Preferences? models = null, UserDefaults? ruleDefaults = null,
        SoundMonitor? sounds = null, SpeechOutput? narration = null, LocalSpeech? localSpeech = null,
        WorkLane? inputLane = null, HumanTakeoverMonitor? takeover = null)
    {
        Desktop = desktop;
        this.inputLane = inputLane ?? new WorkLane();
        this.takeover = takeover ?? new HumanTakeoverMonitor();
        this.speech = speech;
        this.sounds = sounds ?? new SoundMonitor();
        this.narration = narration ?? new SpeechOutput();
        this.localSpeech = localSpeech ?? new LocalSpeech();
        Models = models ?? Preferences.Load();
        RuleStore = new RuleStore(ruleDefaults ?? UserDefaults.Standard);
        Rules = RuleStore.Rules.ToList();
        endpoint.Recognizes = RecognizesCommand;
        this.narration.Changed += Publish;
        this.narration.OnError = message => Status = "Voice · " + message;
        this.narration.OnLevel = level => Meter.Level = level;
        this.narration.OnListeningGateChange = GateMicrophone;
    }

    void Publish() => Changed?.Invoke();

    public void SaveRule(Rule rule)
    {
        var saved = RuleStore.Save(rule);
        RefreshRules("Saved · " + saved.Summary);
    }

    public void RemoveRule(Rule rule)
    {
        RuleStore.Remove(rule.Id);
        RefreshRules("Removed · " + rule.Summary);
    }

    void RefreshRules(string message)
    {
        Rules = RuleStore.Rules.ToList();
        foreach (var id in audioTriggers.Keys.Where(id => !Rules.Any(rule => rule.Id == id && rule.Enabled)).ToArray())
            audioTriggers.Remove(id);
        foreach (var worker in Workers)
            worker.Waiting.RemoveAll(request => request.SourceRule is { } rule && !Rules.Contains(rule));
        foreach (var worker in Workers.Where(worker => worker.Running).ToArray())
            if (worker.SourceRule is { } source && !Rules.Contains(source))
            {
                CancelTask(worker, clearWaiting: false);
                TaskEnded(worker);
            }
        Status = message;
        ListenForSounds();
    }

    void ChangeRule(RuleDirective directive)
    {
        static string Names(IReadOnlyList<Rule> items) => string.Join(", ", items.Select(item => item.Summary));
        switch (RuleStore.Apply(directive))
        {
            case RuleDirectiveResult.Saved saved: RefreshRules("Saved · " + saved.Rule.Summary); break;
            case RuleDirectiveResult.Replaced replaced: RefreshRules("Saved · " + replaced.Rule.Summary); break;
            case RuleDirectiveResult.SavedSpeechMarker: RefreshRules("Speech marker saved"); break;
            case RuleDirectiveResult.RepositionedMarker: RefreshRules("Speech marker moved"); break;
            case RuleDirectiveResult.Paused paused: RefreshRules("Paused · " + Names(paused.Rules)); break;
            case RuleDirectiveResult.Resumed resumed: RefreshRules("Resumed · " + Names(resumed.Rules)); break;
            case RuleDirectiveResult.Deleted deleted: RefreshRules("Removed · " + Names(deleted.Rules)); break;
            case RuleDirectiveResult.StoppedMarkers: RefreshRules("Speech markers stopped"); break;
            case RuleDirectiveResult.ClearedSessionRules: RefreshRules("Session rules cleared"); break;
            case RuleDirectiveResult.MemoryUpdated memory: Status = memory.Message; break;
            default: OpenRules(); break;
        }
    }

    void ListenForSounds()
    {
        var watched = Rules.Where(rule => rule.Enabled && rule.Trigger is RuleTrigger.Sound)
            .Select(rule => AudioCueKind.From(((RuleTrigger.Sound)rule.Trigger).Cue)).Distinct().ToList();
        if (!Listening || Speaking || watched.Count == 0) { sounds.Stop(); return; }
        sounds.Start(watched, HeardEvent,
            () => Status = "Sound recognition unavailable. Restart listening to retry.");
    }

    public void HeardSound(SoundCue cue) =>
        HeardEvent(new AudioTriggerEvent(AudioCueKind.From(cue), 1, SignalCertainty.High, Uptime()));

    public void HeardEvent(AudioTriggerEvent heard)
    {
        if (!Listening || Speaking || Synthesizing || Pending != null || heard.Cue.SoundCue is not { } cue) return;
        RuleStore.FireSimultaneousTriggers(new RuleTrigger.Sound(cue), Desktop.ActiveApp, rule =>
        {
            if (!audioTriggers.TryGetValue(rule.Id, out var engine)) audioTriggers[rule.Id] = engine = new EventTriggerEngine();
            engine.Sync(new[] { rule });
            double now = Uptime();
            if (engine.Evaluate(new TriggerSignal.Audio(heard), now: now) is not TriggerDispatchDecision.Fire fire) return;
            if (fire.RequiresReview)
            {
                // Never treat a noise as authorization to start a consequential workflow.
                engine.DenyPending(heard.Id, now);
                if (Draft.Length == 0) Draft = rule.Task;
                Status = "Review the sound shortcut and submit it to continue.";
            }
            else if (NativeRuleAction.From(rule.Task) is { } action) PerformRuleAction(action);
            else RunRequest(rule.Task, true, rule);
        });
    }

    public void ActivatedApp(string name, string? bundle)
    {
        // An app launched by an automation shouldn't start a chain of switches.
        if (!Compact || Running || Pending != null || Now() < nextAppTrigger) return;
        if (Trigger(new RuleTrigger.Application(name), true)) return;
        if (bundle != null) Trigger(new RuleTrigger.Application(bundle), true);
    }

    bool Trigger(RuleTrigger trigger, bool spoken)
    {
        var matches = RuleStore.FireSimultaneousTriggers(trigger, Desktop.ActiveApp, rule =>
        {
            if (trigger is RuleTrigger.Application) nextAppTrigger = Now() + TimeSpan.FromSeconds(1);
            if (NativeRuleAction.From(rule.Task) is { } action) PerformRuleAction(action);
            else RunRequest(rule.Task, spoken, rule);
        });
        return matches.Count != 0;
    }

    void PerformRuleAction(NativeRuleAction action)
    {
        if (action == NativeRuleAction.Stop) StopVoice();
        else if (action == NativeRuleAction.Dismiss) DismissReply(Current);
        else
        {
            if (inputLane.Occupied || takeover.ExplicitHumanControl) { Status = "Desktop busy · try again"; return; }
            try
            {
                bool enter = action == NativeRuleAction.Enter;
                if (Desktop.SetFullScreen(enter))
                {
                    inputLane.DidChangeDesktop();
                    Status = "";
                }
                else Status = enter ? "Already in full screen" : "Already windowed";
            }
            catch (Exception e) { Status = e.Message; }
        }
    }

    public void SwitchModel(Profile? profile)
    {
        try
        {
            Models.Select(profile ?? Profile.Offline);
            ApplyModels();
        }
        catch (Exception e) { Status = e.Message; }
    }

    /// Starts over with the models as they were just saved, keeping what was being typed.
    public void ApplyModels()
    {
        string input = Draft;
        Approvals.Clear();
        ResetContext();
        Draft = input;
        LaunchSettings = null;
    }

    public bool Active => Running || Listening || Speaking || Synthesizing;

    public void Expand()
    {
        Compact = false;
        FocusBar();
        Publish();
    }

    public void Fold()
    {
        Compact = true;
        ReleaseBar();
        Publish();
    }

    public void Stop()
    {
        StopVoice();
        SilenceReply();
        Annotations.DismissAll();
        team.StopAll(inputLane: inputLane);
        Timing?.Stopped();
        foreach (var pending in closing.Values) pending.Cancel();
        closing.Clear();
        closeTimes.Clear();
        keptCoaching.Clear();
        team = new WorkerCoordinator();
        UpdatePanels();
        ResolveApproval(false);
        Draft = "";
        heard = null;
        Status = "";
        Fold();
    }

    public void Approve() => ResolveApproval(true);

    /// Allows the pending step, and the same kind of action in its app until Airglide quits, where the review offers it.
    public void ApproveForApp()
    {
        if (reviewGate.ActiveRequest is { } request)
            reviewGate.Resolve(request.Id, new ReviewResolutionInput.ExplicitApprove(ApprovalSource.ButtonClick, ForApp: true));
    }

    public void DenyReview()
    {
        if (PendingWorker is { } worker) CancelTask(worker);
    }

    // All requests hold the input lane until the decision and the target recheck. The review policy decides
    // on an input step, a local tool command, or else a tool step of the given kind, and on who asked for it.
    async Task Confirm(Step step, Worker worker, CancellationToken token, StepOrigin origin, string? controlName = null,
        CGRect? controlFrame = null, bool required = false, Step? command = null, string? kind = null)
    {
        token.ThrowIfCancellationRequested();
        if (takeover.ExplicitHumanControl)
            throw new UserIssue("You have control. Say “go ahead and take control” to resume.");
        bool automatic = !required && UserDefaults.Standard.Bool(AccessSetup.AutomaticKey);
        TargetFingerprint Target() => Desktop.Fingerprint(controlName, controlFrame);
        // Desktop actions are on with no model, with the Windows tools model, and where a model profile switched them on.
        bool actionsOff = Settings is { } profile && profile.Kind != Profile.Tools && !(profile.UsesScreen && profile.AllowActions);
        var context = Desktop.ReviewContext(worker.Title, Settings, Target(), automatic).From(origin) with
            { DraftOnly = worker.Plan.DraftOnly, Grants = Approvals.Grants, ActionsOff = actionsOff };
        context = context with
            { RequestApproved = Approvals.Approved(worker.Id, worker.Generation, context.BundleIdentifier ?? context.AppName) };
        var decision = step.Input ? ReviewPolicy.Evaluate(step, controlName, context)
            : command != null ? ReviewPolicy.EvaluateCommand(command, context)
            : ReviewPolicy.EvaluateKind(kind ?? "", step.Message, step.Text, context);
        ReviewRequest request;
        switch (decision)
        {
            case ReviewDecision.Allow: return;
            case ReviewDecision.MissingConsent missing: throw new UserIssue(missing.Message);
            case ReviewDecision.Block block: throw new UserIssue(block.Message);
            case ReviewDecision.RequireReview needed: request = needed.Request; break;
            default: throw new UserIssue("Review dismissed.");
        }
        worker.SetStatus(WorkerStatus.WaitingForApproval, "Needs approval");
        PendingWorker = worker;
        Pending = new Step("done", request.ActionLabel, step.X, step.Y);
        Publish();
        Timing?.Review(worker.Id);
        ApprovalResolution resolution;
        try { resolution = await reviewGate.RequestApproval(request, worker.Id, token); }
        finally
        {
            if (PendingWorker == worker)
            {
                PendingWorker = null;
                Pending = null;
            }
            Publish();
        }
        token.ThrowIfCancellationRequested();
        if (resolution is not ApprovalResolution.Approved approved) throw new UserIssue("Review dismissed.");
        reviewGate.Consume(approved.Ticket, Target());
        if (approved.Ticket.ForApp && request.Grant is { } grant) Approvals.Grant(grant);
        if (request.Covers is { } app) Approvals.Approve(worker.Id, worker.Generation, app);
        worker.SetStatus(WorkerStatus.Running, approved.Ticket.ForApp ? "Allowed until you quit" : "Approved once");
        Timing?.Approved(worker.Id);
        takeover.ResumeAssistantControl();
    }

    void ResolveApproval(bool accepted)
    {
        if (reviewGate.ActiveRequest is { } request)
            reviewGate.Resolve(request.Id, accepted ? new ReviewResolutionInput.ExplicitApprove(ApprovalSource.ButtonClick)
                : new ReviewResolutionInput.Cancel());
        Pending = null;
        PendingWorker = null;
        Publish();
    }

    /// Starts listening, or stops if it already is.
    public void ToggleMic()
    {
        if (Listening) { StopVoice(); return; }
        SilenceReply();
        status = "";
        Listening = true;
        ListenForSounds();
        Fold();
        if (Terra != null)
        {
            localModel = null;
            var stream = voiceTask = new CancellationTokenSource();
            _ = ListenTerra(stream.Token);
            return;
        }
        localModel = SpeechModel();
        Timing?.MicOn(localModel);
        if (localModel is { } model)
        {
            Status = PreparingSpeech;
            var run = voiceTask = new CancellationTokenSource();
            _ = ListenLocally(model, run.Token);
            return;
        }
        StartDictation();
    }

    /// Picks the Whisper model for a listen, or nothing for the desktop recognizer. The app passes LocalSpeech.Model,
    /// which falls back to the bundled model on a computer with no desktop recognizer.
    public Func<string?> SpeechModel { get; init; } = () => CommandLine.Value("--whisper");

    // The Whisper model the current listen uses, chosen when listening starts.
    string? localModel;

    Task? warmUp;

    public const string PreparingSpeech = "Preparing speech · loading the model";

    /// Decodes a second of silence, which loads the decoder and the model from disk. Tests replace it.
    public Func<string, Task> PrepareSpeech { get; init; } =
        model => Task.Run(() => LocalSpeech.Transcribe(new float[16000], 16000, model, CancellationToken.None));

    /// Loads the local speech model once, in the background, so the first listen does not wait for it.
    public Task WarmUpSpeech(string model)
    {
        var started = warmUp;
        if (started is { IsFaulted: false, IsCanceled: false }) return started;
        return warmUp = PrepareSpeech(model);
    }

    async Task ListenLocally(string model, CancellationToken token)
    {
        try
        {
            // The microphone opens at once. What is said while the model loads waits for it and is not lost.
            var ready = WarmUpSpeech(model);
            _ = Prepared(ready, token);
            await localSpeech.Start(model, CommandLine.Value("--voice-file"), sounds, VoiceCommand, UpdateLevel,
                VoiceError, StopVoice, token, ready);
        }
        catch (Exception e)
        {
            if (!token.IsCancellationRequested) VoiceError(e.Message);
        }
    }

    // Counts the seconds while the model loads, so the status moves, then gives way to Listening.
    async Task Prepared(Task ready, CancellationToken token)
    {
        try
        {
            for (int seconds = 1; !ready.IsCompleted; seconds++)
            {
                await Task.WhenAny(ready, Sleep(1000, token));
                token.ThrowIfCancellationRequested();
                if (!ready.IsCompleted && Status.StartsWith(PreparingSpeech, StringComparison.Ordinal))
                    Status = $"{PreparingSpeech} · {seconds} s";
            }
            await ready;
            Timing?.Listening();
            if (!token.IsCancellationRequested && Status.StartsWith(PreparingSpeech, StringComparison.Ordinal)) Status = "";
        }
        catch (Exception e)
        {
            if (!token.IsCancellationRequested) VoiceError(e.Message);
        }
    }

    void StartDictation(bool afterIdle = false)
    {
        voiceTask?.Cancel();
        var turn = voiceTurn = Guid.NewGuid();
        var run = voiceTask = new CancellationTokenSource();
        _ = Dictate(turn, afterIdle, run.Token);
    }

    async Task Dictate(Guid turn, bool afterIdle, CancellationToken token)
    {
        try
        {
            if (afterIdle) await Sleep(150, token);
            token.ThrowIfCancellationRequested();
            if (!Listening || Speaking) return;
            await speech.Start((words, final) =>
            {
                if (voiceTurn == turn) Heard(words, final);
            }, level =>
            {
                if (voiceTurn == turn) UpdateLevel(level);
            }, message =>
            {
                if (voiceTurn == turn) VoiceError(message);
            }, token);
            Timing?.Listening();
            // Renew an idle recognition task without disturbing a live utterance.
            await Sleep(45000, token);
            while (endpoint.IsOpen || endpoint.HeardSound(TimeSpan.FromSeconds(1), VoiceNow)) await Sleep(1000, token);
            if (Listening && !Speaking && !token.IsCancellationRequested) StartDictation();
        }
        catch (Exception e)
        {
            if (!token.IsCancellationRequested) VoiceError(e.Message);
        }
    }

    void UpdateLevel(double input)
    {
        endpoint.HeardLevel(input, VoiceNow);
        double level = Meter.Level;
        double next = level + (input - level) * (input > level ? 0.48 : 0.16);
        if (Math.Abs(next - level) > 0.002) Meter.Level = next;
    }

    // Words keep coming in until they describe a task. A recognizer final ends its own task, not the request.
    void Heard(string words, bool final)
    {
        if (!Listening || Speaking) return;
        bool changed = endpoint.Heard(words, final, VoiceNow);
        if (TaskCompleteness.IsStopListening(words) && !narration.ShouldIgnoreHeardInput(words))
        {
            StopVoice();
            return;
        }
        if (changed && !Running && Reply == null) Status = endpoint.Text;
        if (final)
        {
            bool open = endpoint.IsOpen || endpoint.Draft.Length > 0;
            StartDictation(afterIdle: !open);
            freshTurn = true;
        }
        else if (changed) freshTurn = false;
        if (changed) WaitForEnd();
    }

    // Judges the words each time they stop changing, until they describe a task or are held as a draft.
    void WaitForEnd()
    {
        silence?.Cancel();
        var source = silence = new CancellationTokenSource();
        _ = Wait(source.Token);
    }

    async Task Wait(CancellationToken token)
    {
        try
        {
            while (endpoint.Deadline is { } due)
            {
                var wait = due - VoiceNow;
                if (wait > TimeSpan.Zero)
                {
                    await Sleep(Math.Max(1, (int)Math.Ceiling(wait.TotalMilliseconds)), token);
                    continue;
                }
                if (token.IsCancellationRequested) return;
                if (Decide(endpoint.Evaluate(VoiceNow))) return;
            }
        }
        catch (OperationCanceledException) { }
    }

    // Acts on a decision. Returns false while the words stay open.
    bool Decide(VoiceEndpoint.Decision decision)
    {
        switch (decision)
        {
            case VoiceEndpoint.Decision.Submit submit:
                bool fresh = freshTurn;
                freshTurn = false;
                Timings.Heard(Timing, Timings.Recogniser(null), ListeningTiming.Pause, VoiceCommand)(submit.Text);
                if (Listening && !fresh) StartDictation();
                return true;
            case VoiceEndpoint.Decision.Drop:
                if (!Running && Reply == null) Status = "";
                return true;
            case VoiceEndpoint.Decision.Hold hold:
                Draft = hold.Draft;
                heard = new HeardWords(hold.Draft, Now(), ++Requests);
                Status = "Finish the request by voice or typing";
                return true;
            default:
                return false;
        }
    }

    /// True when the words are a request on their own, by the same parsers a request goes through.
    bool RecognizesCommand(string words)
    {
        string text = TrimPunctuation(words.ToLowerInvariant(), true);
        if (text.Length == 0) return false;
        if (TaskCompleteness.IsStopPhrase(words) || text is "read that aloud" or "read it aloud" or "read last reply" or
            "emergency stop" or "listen in mandarin" or "listen in english" or "go ahead and take control" or
            "can you hear me" or "hey airglide, can you hear me" or "hey airglide can you hear me") return true;
        if (TaskListQuery.Parse(words) != null || Interruption.Parse(words) != null || RuleDirective.Parse(words) != null) return true;
        if (Reply is { } shown && shown.Edit(words) != null) return true;
        var request = new Assignment(words);
        string prompt = InApp(new DisplayRequest(request.Prompt).Prompt);
        if (prompt.Length == 0) return false;
        if (NamedClick.Parse(prompt) != null || TargetQuery.Parse(prompt)?.Intent == TargetQuery.IntentKind.Locate ||
            FocusedEdit.Parse(prompt) != null || Tools.Direct(prompt) != null || Edit.Parse(prompt, null) != null ||
            Shortcut.Parse(prompt) != null) return true;
        if (ConversationTool.From(prompt, Current, true) != null) return true;
        try { return AppTarget.ResolveResult(prompt, Apps?.Invoke()).Target != null; }
        catch (Exception) { return false; }
    }

    void VoiceCommand(string words)
    {
        if (narration.ShouldIgnoreHeardInput(words)) return;
        string normalized = TrimPunctuation(words.ToLowerInvariant(), false);
        if (normalized is "stop listening" or "停止监听" or "停止聆听") { StopVoice(); return; }
        if (normalized is "stop" or "disconnect" or "停止" or "取消") { Stop(); return; }
        Submit(words, true);
    }

    void VoiceError(string message)
    {
        StopVoice();
        Status = message;
    }

    public void StopVoice()
    {
        CancelPreview();
        descriptions.Clear();
        voiceTurn = Guid.NewGuid();
        sounds.Stop();
        endpoint.Reset();
        freshTurn = false;
        voiceTask?.Cancel();
        silence?.Cancel();
        speech.Stop();
        localSpeech.Stop();
        if (Listening) status = "";
        Listening = false;
        Meter.Level = 0;
        Publish();
    }

    static string TrimPunctuation(string text, bool whitespace)
    {
        bool Cut(char c) => char.IsPunctuation(c) || whitespace && char.IsWhiteSpace(c);
        int start = 0, end = text.Length;
        while (start < end && Cut(text[start])) start++;
        while (end > start && Cut(text[end - 1])) end--;
        return text[start..end];
    }

    public void Submit(string input, bool spoken = false)
    {
        if (string.IsNullOrWhiteSpace(input)) return;
        if (!spoken && Listening && Terra != null) StopVoice();
        using var timed = Timing?.Submit(input, spoken);
        // The words of a spoken request stay on the bar with its outcome. A typed request shows none.
        Requests++;
        heard = spoken ? new HeardWords(input, Now(), Requests) : null;
        if (!spoken)
        {
            if (Listening)
            {
                speech.NotifyTypedInput(input);
                localSpeech.NotifyTypedInput(input);
            }
            // A typed correction supersedes a recognition hypothesis still
            // waiting for silence. Its late final must never execute too.
            if (Listening && (endpoint.IsOpen || endpoint.Draft.Length > 0))
            {
                silence?.Cancel();
                endpoint.Cancel();
                StartDictation();
            }
            Draft = "";
            Fold();
        }
        Status = "";
        if (HandleSessionCommand(input)) return;
        if (RuleDirective.Parse(input) is { } command)
        {
            ChangeRule(command);
            return;
        }
        if (spoken && RuleStore.Markers.Rules.Count != 0)
        {
            var hits = RuleStore.Markers.Evaluate(new SpeechUtterance(input, "me", true));
            if (hits.Count != 0)
            {
                Status = string.Join(" · ", hits.Select(hit => hit.BadgeText));
                return;
            }
        }
        if (Rules.Count != 0 && Trigger(new RuleTrigger.Phrase(input), spoken)) return;
        RunRequest(input, spoken);
    }

    bool HandleSessionCommand(string input)
    {
        string text = TrimPunctuation(input.ToLowerInvariant(), true);
        if (text is "read that aloud" or "read it aloud" or "read last reply")
        {
            if (Reply is not { } reply) { Status = "Choose a reply first."; return true; }
            if (!narration.SpeakSelected(reply.Text, owner: Selected?.Id)) OpenVoice();
            return true;
        }
        if (TaskListQuery.Parse(input) is { } query)
        {
            var snapshot = team.Snapshot();
            if (query == TaskListQuery.FullHistory && snapshot.Historical.Count != 0)
            {
                // One report assistant shows the history too.
                if (ReportWorker is { } report) RunRequest("task history", false, history: snapshot, on: report);
                else RunRequest("In parallel, task history", false, history: snapshot);
                return true;
            }
            ShowTaskList(snapshot.FormattedReport(query == TaskListQuery.FullHistory));
            return true;
        }
        if (text is "stop" or "disconnect" or "emergency stop") { Stop(); return true; }
        if (text is "listen in mandarin" or "listen in english" or "用英语听" or "用中文听")
        {
            bool chinese = text.Contains("mandarin") || text.Contains("中文");
            var locale = new Locale(chinese ? "zh-CN" : "en-US");
            speech.SetLocale(locale);
            localSpeech.SetLocale(locale);
            Status = chinese ? "普通话" : "English";
            return true;
        }
        if (text == "go ahead and take control")
        {
            takeover.ResumeAssistantControl();
            Status = "Ready for your next request";
            return true;
        }
        int index = Array.FindIndex(new[] { "first", "second", "third", "fourth" }, ordinal =>
            text == "stop the " + ordinal || text == "stop the " + ordinal + " task" || text == "cancel the " + ordinal + " task");
        if (index >= 0)
        {
            if (index >= Workers.Count) { Status = "No such task."; return true; }
            CancelTask(Workers[index]);
            return true;
        }
        var interruption = Interruption.Parse(input);
        switch (interruption)
        {
            case null: return false;
            case Interruption.EndVoice:
                StopVoice();
                SilenceReply();
                break;
            case Interruption.EmergencyStop: Stop(); break;
            case Interruption.Pause or Interruption.HandBack or Interruption.StopAll:
                if (interruption is Interruption.HandBack) takeover.MarkHumanControl();
                SilenceReply();
                foreach (var worker in Workers.Where(worker => worker.Running).ToArray()) CancelTask(worker);
                Status = "Stopped desktop work. Send a new request to continue.";
                break;
            case Interruption.StopTask stop:
                if (stop.Target is { } target)
                {
                    var matches = Workers.Where(worker => worker.Running &&
                        worker.Title.Contains(target, StringComparison.CurrentCultureIgnoreCase)).ToList();
                    if (matches.Count != 1)
                    {
                        Status = "Select the task you want to stop.";
                        return true;
                    }
                    CancelTask(matches[0]);
                }
                else if (Selected is { } selected) CancelTask(selected);
                break;
            case Interruption.ContextCheck:
                var previous = Current.Previous;
                Status = previous.Count >= 2 ? "Last request · " + previous[^2]
                    : "I don’t have a prior turn here. Please restate the task.";
                break;
        }
        return true;
    }

    /// Stops one task at its next safe boundary and leaves the others alone.
    public void CancelTask(Worker worker, bool clearWaiting = true)
    {
        keptCoaching.Remove(worker.Id);
        if (clearWaiting) worker.Waiting.Clear();
        if (PendingWorker == worker) ResolveApproval(false);
        if (Selected == worker) SilenceReply();
        Annotations.DismissWorker(worker.Id);
        team.CancelWorker(worker.Id, "Stopped by user", inputLane);
        Timing?.End(worker);
        worker.Progress = "Stopped";
        Publish();
        if (clearWaiting) ScheduleClose(worker);
    }

    /// What the bar says when a request needs a model and none is chosen.
    public const string NeedsModel = "Choose a model in Manage Models to do that. Without a model, try “close this tab”, “scroll down”, “click Save” or “open Notepad”.";

    static readonly Regex correction = new(@"(?i)^(?:actually\b|no,|instead\b|wait,|correction\b|i meant\b|不要|改成)[,:\s]*");

    /// Runs a request on the selected assistant, or on the one given: a queued request on the
    /// assistant it waited for, or the task history on the report assistant.
    void RunRequest(string input, bool spoken, Rule? sourceRule = null, TaskOverviewSnapshot? history = null,
        Worker? on = null, bool fromQueue = false)
    {
        // An assistant whose task a correction stopped. When the correction starts no task on it,
        // as when it is empty or fails at once, what waits behind runs now, or the assistant may close.
        Worker? corrected = null;
        try { StartRequest(input, spoken, sourceRule, history, on, fromQueue, ref corrected); }
        finally
        {
            if (corrected is { Running: false }) TaskEnded(corrected);
        }
    }

    void StartRequest(string input, bool spoken, Rule? sourceRule, TaskOverviewSnapshot? history, Worker? on,
        bool fromQueue, ref Worker? corrected)
    {
        var request = new Assignment(input);
        string goal = request.Prompt;
        var owner = on ?? Selected;
        if (!request.Parallel && owner is { Running: true } interrupted && correction.Match(goal) is { Success: true } prefix)
        {
            string previousGoal = interrupted.Title;
            // The correction replaces the task in hand; what waits behind it still runs after.
            CancelTask(interrupted, clearWaiting: false);
            corrected = interrupted;
            interrupted.Previous.Add("Interrupted request: " + Prefix(previousGoal));
            goal = goal[prefix.Length..];
        }
        var placement = new DisplayRequest(goal);
        bool secondary = placement.Secondary;
        string prompt = InApp(placement.Prompt);
        if (spoken && !fromQueue && prompt != placement.Prompt && heard != null) heard = heard with { Reading = prompt };
        if (prompt.Length == 0)
        {
            if (secondary) Status = "What should I open on the other screen?";
            return;
        }
        // A queued request starting by itself leaves the status and the reply being read alone.
        if (!fromQueue)
        {
            if (!Running) SilenceReply();
            Status = "";
        }
        bool preview = prompt.ToLowerInvariant() == "/demo";
        if (!request.Parallel && owner is { Running: true, HasEditor: true } exporting &&
            Edit.Parse(prompt, exporting.Editor.Studio.State.Last) == Edit.CancelExport)
        {
            Status = exporting.Editor.Studio.CancelExport() ?? "No export in progress.";
            return;
        }

        if (!secondary && !request.Parallel && owner is { Result: { } shown } && shown.Edit(prompt) is { } edited)
        {
            Annotations.ApplyLocalEdit(prompt, workerID: owner.Id);
            if (edited.Dismiss == true) DismissReply(owner);
            else
            {
                owner.ClearCursor();
                owner.Result = shown.Styled(Drawn(edited.Style ?? new ReplyStyle()));
            }
            return;
        }
        string check = TrimPunctuation(prompt.ToLowerInvariant(), false);
        bool hearingCheck = check is "can you hear me" or "hey airglide, can you hear me" or "hey airglide can you hear me"
            || request.Parallel && check == "hear me";
        DesktopDisplay? sideDisplay = null;
        if (secondary)
        {
            try { sideDisplay = DisplayRequest.ResolveSecondary(Display, Topology, placement.Preference).Display; }
            catch (Exception e)
            {
                Status = e.Message;
                return;
            }
        }
        var config = Settings;
        bool terraClick = spoken && !fromQueue && sourceRule == null && Terra != null && Listening &&
            !secondary && TerraLoop.Eligible(config) && config!.Control && Desktop.CanControl &&
            (PreviewButtons ? ButtonPreview.Descriptor(prompt) != null : TerraLoop.Selection(prompt));
        var liveCancellation = terraClick ? voiceTask!.Token : default;
        var direct = preview ? null : Tools.Direct(prompt);
        bool local = config == null || config.Kind == Profile.Tools;
        bool nativeActions = local || config!.UsesScreen && config.AllowActions;
        var edit = secondary || preview ? null : FocusedEdit.Parse(prompt);
        // A named local press can use Desktop Control alone. A guide-only
        // profile must still review the exact control before any input.
        var click = secondary || preview ? null : NamedClick.Parse(prompt);
        // The words as heard, when “and” was read as “in”, or a label with “and” in it: either is pressed
        // when one control has exactly that label. "Click 7 and Calculator" presses a “7 and Calculator” button
        // when there is one, and "click Find and Replace" presses Find and Replace.
        var literal = secondary || preview ? null : NamedClick.Literal(click == null ? prompt : placement.Prompt) is { } words &&
            words != click ? words : null;
        var controlQuery = secondary || preview ? null : TargetQuery.Parse(prompt);
        bool locate = controlQuery?.Intent == TargetQuery.IntentKind.Locate && Desktop.CanControl;
        var conversation = request.Parallel ? Standby : owner ?? Standby;
        var tool = secondary || preview || click != null || edit != null || hearingCheck ? null
            : ConversationTool.From(prompt, conversation, spoken);
        if (history != null) tool = new ConversationTool.History(history);
        if (tool is ConversationTool.Editing && (!conversation.HasEditor || conversation.Editor.ActiveDomain == null) &&
            !prompt.Contains('/') && Edit.ParseSequence(prompt, conversation.HasEditor ? conversation.Editor.Studio.State.Last : null) is { Count: 1 } &&
            Edit.Parse(prompt, conversation.HasEditor ? conversation.Editor.Studio.State.Last : null) != null) tool = null;
        // An exact shortcut command such as "close this tab" runs without a model, reviewed like a named click.
        // "Undo" and "go back" stay movie edits while a movie is open.
        var press = secondary || preview || tool != null || click != null || edit != null || direct != null || hearingCheck ? null
            : Shortcut.Parse(prompt);
        if (press != null && (Desktop.MovieMode || conversation.HasEditor && (conversation.Editor.ActiveDomain != null ||
            conversation.Editor.Studio.IsOpen)) && Edit.Parse(prompt, null) != null) press = null;
        // Who asked: the person's own words, the same words only after a fix for how speech is often misheard, or a rule.
        bool heardFix = prompt != placement.Prompt || spoken && tool is ConversationTool.Selection && ConversationTool.Fixed(prompt);
        var origin = new StepOrigin(sourceRule != null ? Chooser.Rule : heardFix ? Chooser.PersonAfterFix : Chooser.Person);
        // An explicit app name is a local request. It needs neither a screenshot
        // nor a model's permission to synthesize keyboard input.
        AppTarget? target = null;
        try
        {
            if (!secondary && !preview && tool == null && direct == null && click == null && literal == null && edit == null && press == null)
            {
                var resolution = AppTarget.ResolveResult(prompt, Apps?.Invoke());
                target = resolution.Target;
                // "Open the file menu" names no app. With a model it is the model's request.
                if (resolution.FailureIssue is { } issue && (config == null || resolution is AppResolution.Ambiguous)) throw issue;
            }
        }
        catch (Exception e)
        {
            Status = e.Message;
            return;
        }
        bool movieMode = local && tool == null && !secondary && !preview && !hearingCheck && target == null &&
            direct == null && press == null && (Desktop.MovieMode || IsMovieEdit(prompt, owner ?? Current));
        if (config == null && !(hearingCheck || secondary || preview || movieMode || tool != null || locate ||
            direct != null || target != null || click != null || literal != null || edit != null || press != null))
        {
            Status = NeedsModel;
            if (!spoken)
            {
                Draft = prompt;
                OpenSettings();
            }
            return;
        }

        if (movieMode && !request.Parallel && owner is { Editing: true, Running: true } editor)
        {
            editor.FollowUps.Add(prompt);
            return;
        }

        // A request without a parallel cue waits for the busy assistant instead of starting another one.
        if (!request.Parallel && owner is { Running: true } busy)
        {
            if (hearingCheck && !secondary)
            {
                string answer = spoken ? "Yes, I can hear you" : "I can read your message";
                Status = answer;
                if (spoken) narration.SpeakReply(answer, busy.Id);
                return;
            }
            if (busy.Waiting.Count >= WorkerCoordinator.MaxWaiting)
            {
                Status = WorkerCoordinator.QueueFull;
                return;
            }
            busy.Waiting.Add(new WaitingRequest(input, spoken, sourceRule));
            ShowWaiting(busy);
            return;
        }
        Worker worker;
        if (!request.Parallel && owner != null) worker = owner;
        else if (ParallelAssistant() is { } opened)
        {
            worker = opened.Worker;
            if (opened.Spawned) UpdatePanels();
        }
        else
        {
            Status = WorkerCoordinator.AtCapacity;
            return;
        }
        // A queued request that starts by itself keeps the reply before it on screen until it has its own,
        // so each answer can be read. A private reply stays private: it never becomes the next request's context.
        var kept = fromQueue ? worker.Result : null;
        bool keptPrivate = worker.LocalOnlyReply;
        var last = worker.LocalOnlyReply ? null : worker.Result ?? (secondary && !Current.LocalOnlyReply ? Reply : null);
        worker.LocalOnlyReply = false;
        if (!fromQueue)
        {
            if (secondary && !Compact) Fold();
            if (!Compact && worker != Selected) Fold();
            team.Select(worker);
        }
        // A new task keeps the assistant open, and only the task history keeps it the report assistant.
        CancelClose(worker);
        if (history != null) MarkReport(worker);
        else worker.IsTaskList = false;
        // The pointer and coaching of the task before stay too, the coaching until this task has its own reply.
        if (fromQueue)
            keptCoaching[worker.Id] = Annotations.Annotations.Where(item => item.WorkerID == worker.Id).Select(item => item.Id).ToList();
        else
        {
            keptCoaching.Remove(worker.Id);
            Annotations.DismissWorker(worker.Id);
            worker.ClearCursor();
        }
        ulong generation = worker.BeginTask(prompt);
        takeover.BeginRequest();
        if (spoken && !fromQueue && heard != null) heard = heard with { Worker = worker.Id };
        Timing?.Begin(worker.Id);
        if (kept != null)
        {
            worker.Result = kept;
            worker.LocalOnlyReply = keptPrivate;
        }
        worker.SourceRule = sourceRule;
        worker.Editing = movieMode;
        if (hearingCheck && !secondary)
        {
            Finish(worker, new("done", spoken ? "Yes, I can hear you" : "I can read your message"), null);
            TaskEnded(worker);
            return;
        }

        var begin = new TaskCompletionSource();
        worker.Task = WorkerTask.Run(async token =>
        {
            await begin.Task;
            Timing?.Enter(worker.Id);
            try
            {
                var display = Desktop.Display(worker);
                Step step;
                if (sideDisplay is { } side)
                {
                    worker.Progress = "Working on other screen";
                    step = Done(await Desktop.OnSide(prompt, last, config, side)(worker, token));
                }
                else if (terraClick)
                {
                    using var live = CancellationTokenSource.CreateLinkedTokenSource(token, liveCancellation);
                    step = await RunVision(worker, config!, display, last, live.Token, true);
                }
                else if (preview) step = Done(await Preview(worker, token));
                else if (tool is ConversationTool.Translation)
                    step = await tool.Perform(prompt, worker, display, Desktop, config, token: token);
                else if (tool != null) step = await PerformTool(tool, worker, display, config, origin, token);
                else if (edit != null) step = await InsertText(edit, worker, display, origin, token);
                else if (click != null) step = (await ClickControl(click, literal, placement.Prompt, worker, display, !nativeActions, false, origin, token))!;
                // Without such a control the words are a request of their own, for the model when there is one.
                else if (literal != null && await ClickControl(literal, null, prompt, worker, display, !nativeActions, config != null, origin, token)
                    is { } pressed) step = pressed;
                else if (press != null) step = new("done", await Press(press, worker, display, !nativeActions, origin, token));
                else if (target != null) step = Done(await OpenApp(target, worker, display, token));
                else if (locate && await LocateControl(worker, display, placement.Prompt, token) is { } guidance) step = guidance;
                else if (locate && config == null)
                    throw new UserIssue("Couldn’t identify a unique visible control. Try the exact label.");
                // A sum is answered in the bar. One that asks for the Calculator by name is entered there.
                else if (!local && direct is { Action: "calculate" } sum && !SpokenSum.NamesCalculator(prompt))
                    step = new("done", Calculator.Evaluate(sum.Text));
                else if (local) step = await RunTool(worker, config, display, origin, token);
                else if (direct != null && (nativeActions || direct.Action == "calculate"))
                    step = new("done", await Execute(direct, worker, display, origin, token));
                else step = await RunVision(worker, config!, display, last, token);
                token.ThrowIfCancellationRequested();
                if (!worker.IsCurrent(generation)) return;
                if (tool is { LocalOnly: true })
                {
                    // Keep private history out of model context and synthesized speech.
                    worker.LocalOnlyReply = true;
                    DropKeptCoaching(worker);
                    worker.Complete(new Reply(step.Message) { Style = new ReplyStyle().Apply(step.Style ?? new()) }, generation, "");
                    if (step.Dismiss == true) worker.Result = null;
                    Publish();
                }
                else Finish(worker, step, last);
            }
            catch (Exception e)
            {
                if (token.IsCancellationRequested || !worker.Fail(e.Message, generation)) return;
                if (Selected == worker)
                {
                    Status = e.Message;
                    if (worker.Draft.Length == 0) worker.Draft = prompt;
                }
                Publish();
            }
            TaskEnded(worker);
        });
        begin.SetResult();
    }

    readonly Dictionary<Guid, CancellationTokenSource> closing = new();
    readonly Dictionary<Guid, DateTimeOffset> closeTimes = new();
    /// Coaching from the task before a queued request, kept on screen until that request has its own reply.
    readonly Dictionary<Guid, List<Guid>> keptCoaching = new();
    /// Whether the pointer is over an assistant's bar, or null when its bar is not on screen.
    /// The app reads the pointer; tests leave it unknown.
    public Func<Worker, bool?> PointerOver = _ => null;
    /// How long a bar stays after the pointer leaves it, and between checks while something keeps it open.
    public static readonly TimeSpan CloseGrace = TimeSpan.FromSeconds(3);

    /// How long a finished extra assistant stays open: longer for a longer reply or error,
    /// and at least 12 seconds after a failed or stopped task.
    public static TimeSpan CloseDelay(Worker worker)
    {
        string text = worker.Error ?? worker.Result?.Text ?? "";
        double seconds = Math.Clamp(5 + 0.05 * text.Length, 8, 30);
        if (worker.Error != null || worker.Status is WorkerStatus.Failed or WorkerStatus.Cancelled) seconds = Math.Max(12, seconds);
        return TimeSpan.FromSeconds(seconds);
    }

    /// The pointer entered or left an assistant's bar. Once it leaves, a finished extra assistant
    /// stays at least a few more seconds.
    public void Hover(Worker worker, bool over)
    {
        worker.Hovered = over;
        if (over || !closeTimes.TryGetValue(worker.Id, out var due)) return;
        var grace = Now() + CloseGrace;
        closeTimes[worker.Id] = due > grace ? due : grace;
        ArmClose(worker);
    }

    /// A click on an assistant's mark keeps it open until its next task ends.
    public void KeepOpen(Worker worker) => CancelClose(worker);

    /// The assistant showing the task list, while it has no other task.
    Worker? ReportWorker => Workers.FirstOrDefault(worker => worker.IsTaskList && !worker.Running);

    void MarkReport(Worker report)
    {
        foreach (var worker in Workers) worker.IsTaskList = worker == report;
    }

    /// Shows the task list in one report assistant: the one already showing it, or another opened
    /// under the same limit as parallel requests. With three assistants at work, the list shows in the status.
    void ShowTaskList(string text)
    {
        var opened = ReportWorker == null ? ParallelAssistant() : null;
        if ((ReportWorker ?? opened?.Worker) is not { } report)
        {
            Status = text;
            return;
        }
        MarkReport(report);
        keptCoaching.Remove(report.Id);
        Annotations.DismissWorker(report.Id);
        report.ClearCursor();
        report.Title = "Tasks";
        report.Progress = "";
        report.Error = null;
        // A finished report, whatever the assistant did before: it closes like a completed task.
        report.SetStatus(WorkerStatus.Idle);
        report.CorrectionTarget = null;
        report.LocalOnlyReply = true;
        report.Result = new Reply(text);
        UpdatePanels();
        Select(report);
        ScheduleClose(report);
    }

    /// An assistant for a parallel request or the task list: a new one below the limit of three, otherwise
    /// the free extra one used longest ago, never one still in use or one that shows something elsewhere.
    (Worker Worker, bool Spawned)? ParallelAssistant()
    {
        if (Workers.Count < WorkerCoordinator.MaxAssistants) return (team.SpawnWorker(select: false), true);
        var free = Workers.Skip(1).Where(worker => IsFree(worker) && !InUse(worker))
            .MinBy(worker => worker.UpdatedAt ?? DateTimeOffset.MinValue);
        if (free == null) return null;
        // A reused assistant starts like a new one.
        CancelClose(free);
        keptCoaching.Remove(free.Id);
        Annotations.DismissWorker(free.Id);
        free.StartOver(team.FocusMode);
        return (free, false);
    }

    static bool Busy(Worker worker) => worker.Running || WorkerStatusText.IsActive(worker.Status);

    /// Finished, with nothing waiting, not under the pointer, not selected with words in its field,
    /// and showing nothing outside its bar.
    bool IsFree(Worker worker) => !Busy(worker) && worker.Waiting.Count == 0 && !worker.Hovered &&
        !worker.HasLiveOutput && !(worker == Selected && worker.Draft.Length > 0);

    /// True for a finished assistant other than the first, with nothing waiting on it.
    /// The last one left is always the first, so it never closes by itself either.
    bool ClosesItself(Worker worker) =>
        Workers.Count > 0 && Workers[0] != worker && Workers.Contains(worker) && !Busy(worker) && worker.Waiting.Count == 0;

    /// True while the assistant is still in use: under the pointer, waiting for a review, reading its reply
    /// aloud, selected with the field open or words in it, or showing something outside its bar that
    /// closing it would take away: a side panel, the editor or an export, media, translation or coaching.
    bool InUse(Worker worker)
    {
        if (worker.Hovered || PointerOver(worker) == true || PendingWorker == worker) return true;
        if (narration.Reads(worker.Id) || Selected == worker && (!Compact || worker.Draft.Length > 0)) return true;
        return worker.HasLiveOutput || Annotations.Annotations.Any(item => item.WorkerID == worker.Id);
    }

    // The pointer itself decides while the bar is on screen: a bar that appears under a resting pointer
    // gets no hover start, and one that hides gets no hover end.
    bool KeepsOpen(Worker worker)
    {
        var over = PointerOver(worker);
        if (worker.Hovered || over == true)
        {
            worker.Hovered = over ?? true;
            return true;
        }
        return InUse(worker);
    }

    void ScheduleClose(Worker worker)
    {
        if (!ClosesItself(worker))
        {
            CancelClose(worker);
            return;
        }
        closeTimes[worker.Id] = Now() + CloseDelay(worker);
        ArmClose(worker);
    }

    void ArmClose(Worker worker)
    {
        if (closing.Remove(worker.Id, out var previous)) previous.Cancel();
        if (!closeTimes.TryGetValue(worker.Id, out var due)) return;
        var source = closing[worker.Id] = new CancellationTokenSource();
        _ = Wait();

        async Task Wait()
        {
            int wait = (int)Math.Ceiling((due - Now()).TotalMilliseconds);
            try
            {
                if (wait > 0) await Sleep(wait, source.Token);
                else await Task.Yield();
            }
            catch (OperationCanceledException) { return; }
            if (source.IsCancellationRequested || !closing.TryGetValue(worker.Id, out var current) || current != source) return;
            CloseIfDue(worker);
        }
    }

    void CloseIfDue(Worker worker)
    {
        closing.Remove(worker.Id);
        if (!closeTimes.TryGetValue(worker.Id, out var due) || !ClosesItself(worker))
        {
            CancelClose(worker);
            return;
        }
        var now = Now();
        if (now < due) ArmClose(worker);
        else if (KeepsOpen(worker))
        {
            // Checked again a little later, so it closes soon after the last thing that keeps it open ends.
            closeTimes[worker.Id] = now + CloseGrace;
            ArmClose(worker);
        }
        else Remove(worker, byItself: true);
    }

    void CancelClose(Worker worker)
    {
        if (closing.Remove(worker.Id, out var pending)) pending.Cancel();
        closeTimes.Remove(worker.Id);
    }

    /// Starts what waits on an assistant once its task has ended, or else lets it close by itself.
    void TaskEnded(Worker worker)
    {
        Timing?.End(worker);
        while (!worker.Running && Workers.Contains(worker) && worker.Waiting.Count > 0)
        {
            var next = worker.Waiting[0];
            worker.Waiting.RemoveAt(0);
            RunRequest(next.Input, next.Spoken, next.SourceRule, on: worker, fromQueue: true);
        }
        // The note of what waits follows the queue, and any other status stays.
        if (worker.Waiting.Count > 0 && Selected == worker && status.StartsWith("Next: ")) ShowWaiting(worker);
        else Publish();
        if (!worker.Running) ScheduleClose(worker);
    }

    /// A queued request has its own reply, so the coaching kept from the reply before it goes.
    void DropKeptCoaching(Worker worker)
    {
        if (keptCoaching.Remove(worker.Id, out var ids))
            foreach (var id in ids) Annotations.Dismiss(id);
    }

    void ShowWaiting(Worker worker)
    {
        var first = worker.Waiting[0].Input.Split(' ', StringSplitOptions.RemoveEmptyEntries);
        string words = string.Join(' ', first.Take(5)) + (first.Length > 5 ? "…" : "");
        string note = "Next: " + words + (worker.Waiting.Count > 1 ? $" · {worker.Waiting.Count} waiting" : "");
        if (Selected == worker) Status = note;
        Publish();
    }

    // Speech recognition often hears "in Calculator" as "and Calculator", "an", "inn", "on" or "and the". When the
    // words after the last of them in a click or point name an app, or the app that was in front, they are read as
    // the app. "click Save and close" stays as it is.
    string InApp(string prompt)
    {
        if (NamedClick.HeardIn(prompt) is not { } heard) return prompt;
        try
        {
            if (AppTarget.ResolveResult("open " + heard.App, Apps?.Invoke()).Target != null) return heard.Request;
        }
        catch (Exception) { }
        try
        {
            var display = Desktop.Display(Current);
            return NamesFrontApp(heard.App, Desktop.Read(display), display) ? heard.Request : prompt;
        }
        catch (Exception) { return prompt; }
    }

    static readonly Regex namesMovie = new(@"(?i)\b(movie|video|clip|film|sequence)\b");

    // A movie edit, but an export only goes to the movie when a clip is open or the words name one,
    // so "export the diagram as PNG" is never taken for a movie export.
    bool IsMovieEdit(string prompt, Worker worker)
    {
        var last = worker.HasEditor ? worker.Editor.Studio.State.Last : Adjustment.Zoom;
        if (Edit.Parse(prompt, last) is not { } edit) return false;
        if (edit.Name is not ("export" or "verifyExport" or "cancelExport")) return true;
        return Desktop.MovieMode || worker.HasEditor && worker.Editor.Studio.IsOpen || namesMovie.IsMatch(prompt);
    }

    static Step Done(Result result) => new("done", result.Message, Style: result.Style);

    // A named color is kept as the hex value the bubble draws, the way the bars compare it.
    static ReplyStyle Drawn(ReplyStyle style) => ReplyStyle.Rgb(style.Color) is uint rgb && style.Color?.StartsWith('#') != true
        ? style with { Color = $"#{rgb:X6}" } : style;

    /// Loads the model client for a request. Tests replace it.
    public Func<Profile, CancellationToken, Task<Provider>> LoadProvider = (profile, token) => Provider.Load(profile, token);
    Timings? timing = Timings.Active;
    /// Writes how long each request takes when Airglide runs with --timings. Tests give it a recorder of their own.
    public Timings? Timing { get => timing; set { timing = value; localSpeech.Timing = value; } }
    /// The apps a request can name. Tests set it; otherwise the installed and running apps are read.
    public Func<AppCatalog>? Apps { get; set; }

    // Every response this client reads first reports its limits for this worker only.
    async Task<Provider> Client(Worker worker, Profile config, CancellationToken token)
    {
        ulong generation = worker.Generation;
        var client = await LoadProvider(config, token);
        client.OnUsage = metadata =>
        {
            if (!worker.IsCurrent(generation)) throw new OperationCanceledException();
            return HandleUsage(metadata, worker, token);
        };
        bool local = ModelWait.IsLocal(config);
        client.Waiting = elapsed =>
        {
            if (worker.IsCurrent(generation)) worker.Progress = ModelWait.Waiting(local, elapsed);
        };
        return client;
    }

    /// Reads the limits a provider reported with a response. Past the warning threshold the
    /// worker pauses here, before the response is interpreted, until the person continues.
    public async Task HandleUsage(ProviderLimitMetadata metadata, Worker worker, CancellationToken token = default)
    {
        token.ThrowIfCancellationRequested();
        var tracker = worker.Allowance;
        if (metadata.HighestReportedUsage is { } usage && usage.Percent < 50 &&
            tracker.Snapshots.TryGetValue(usage.Bucket, out var previous) && previous.UsagePercent >= 50)
            tracker.RecordReset(usage.Bucket);
        // Failed requests surface the provider's retry or billing instructions through the client.
        if (metadata.StatusCode is < 200 or > 299)
        {
            if (metadata.StatusCode == 402 || metadata.IsQuotaExhaustedCode) StopVoice();
            return;
        }
        var result = tracker.Ingest(metadata, worker.Draft, Listening);
        if (result?.Kind != ProviderLimitState.StateKind.ThresholdPaused || tracker.ActivePause is not { } pause)
        {
            if (tracker.ActiveNotice is { } notice)
            {
                worker.Progress = notice.Message;
                tracker.ClearNotice();
            }
            return;
        }
        StopVoice();
        ulong generation = worker.Generation;
        var resume = new TaskCompletionSource<UsageRecoveryAction>(TaskCreationOptions.RunContinuationsAsynchronously);
        worker.UsageResume = resume;
        worker.SetStatus(WorkerStatus.Paused, $"{pause.Bucket.RawValue} at {pause.UsagePercent}% · Paused");
        Publish();
        // A worker that is stopped or redirected while it waits never resumes.
        void Watch() { if (!worker.IsCurrent(generation)) resume.TrySetCanceled(); }
        worker.Changed += Watch;
        try
        {
            // Suspend before interpreting the response. Continuing must never replay a request.
            var action = await resume.Task.WaitAsync(token);
            if (!worker.IsCurrent(generation) || tracker.Recover(action) is not UsageRecoveryOutcome.Resumed resumed)
                throw new OperationCanceledException();
            token.ThrowIfCancellationRequested();
            if (worker.Draft.Length == 0) worker.Draft = resumed.Draft;
            worker.SetStatus(WorkerStatus.Running, "Working");
            if (resumed.ResumeListening && !Listening) ToggleMic();
        }
        finally
        {
            worker.Changed -= Watch;
            worker.UsageResume = null;
            tracker.Recover(UsageRecoveryAction.ContinueWork);
            Publish();
        }
    }

    static string Prefix(string text) => text.Length > 800 ? text[..800] : text;

    async Task<Result> Preview(Worker worker, CancellationToken token)
    {
        await Sleep(550, token);
        worker.Fly(new("highlight", "Start menu", .005, .948, .052, .05), Desktop.Size);
        await Sleep(3200, token);
        return new("Ready when you are");
    }

    Task<Step> PerformTool(ConversationTool tool, Worker worker, Desktop display, Profile? config, StepOrigin origin,
        CancellationToken token) =>
        inputLane.Run(worker.Id, async () =>
        {
            if (takeover.ExplicitHumanControl) throw new UserIssue("You have control.");
            // The selection is read before the review and must be the same once it is allowed.
            string? selection = tool.ReadsSelection ? await Desktop.SelectedText(display, token) : null;
            if (tool.Review is { } label)
                await Confirm(new("done", label + " · " + worker.Title), worker, token, origin, required: true, kind: tool.Kind(worker));
            if (!Desktop.Unchanged(display)) throw new UserIssue("Display changed. Try again.");
            try
            {
                string text = "";
                if (selection != null)
                {
                    if (await Desktop.SelectedText(display, token) != selection)
                        throw new UserIssue("The selection changed. Check the document and try again.");
                    if (selection.Length is < 1 or > 200_000)
                        throw new UserIssue("Select between 1 and 200,000 characters in an editable document.");
                    text = selection;
                }
                Timing?.Action(worker.Id, "tool");
                return await tool.Perform(worker.Title, worker, display, Desktop, config, text, token);
            }
            finally { inputLane.DidChangeDesktop(worker.Id); }
        }, token);

    public void Select(Worker worker)
    {
        if (!Workers.Contains(worker) || Selected == worker) return;
        if (!Compact) Fold();
        team.Select(worker);
        Status = worker.Error ?? "";
    }

    /// Closes an assistant and everything it opened, as its × does. Closing the first makes the next one first.
    public void Remove(Worker worker) => Remove(worker, byItself: false);

    // An assistant that closes by itself has nothing open elsewhere and nothing of its own being read, so it
    // takes nothing else with it: another assistant's reply keeps being read, and the status stays unless it
    // shows this assistant's own error. When it was selected, the first assistant that is not busy takes the
    // selection, or else the first one.
    void Remove(Worker worker, bool byItself)
    {
        CancelClose(worker);
        keptCoaching.Remove(worker.Id);
        worker.IsTaskList = false;
        Annotations.DismissWorker(worker.Id);
        if (worker.HasEditor) worker.Editor.Close();
        bool wasSelected = Selected == worker;
        if (wasSelected)
        {
            if (!byItself)
            {
                Fold();
                SilenceReply();
                status = "";
            }
            else if (worker.Error is { } error && status == error) status = "";
        }
        if (PendingWorker == worker) ResolveApproval(false);
        team.RemoveWorker(worker.Id, inputLane: inputLane);
        Timing?.End(worker);
        if (byItself && wasSelected && (Workers.FirstOrDefault(other => !Busy(other)) ?? Workers.FirstOrDefault()) is { } next)
            team.Select(next);
        UpdatePanels();
        Publish();
    }

    void Finish(Worker worker, Step step, Reply? last)
    {
        // The task's own result replaces any private reply kept on screen while it ran, and its coaching.
        worker.LocalOnlyReply = false;
        DropKeptCoaching(worker);
        string text = step.Message.Length == 0 && step.Action != "done" ? step.Label : step.Message;
        if (step.Dismiss == true) worker.Result = null;
        else if (step.Restyle == true && last != null) worker.Result = last with { Style = last.Style.Apply(step.Style ?? new()) };
        else
        {
            var answer = new Reply(text.Length == 0 ? "Done" : text) { Style = new ReplyStyle().Apply(step.Style ?? new()) };
            worker.Result = answer;
            if (Selected == worker && !step.NeedsInput)
            {
                if (CommentReadAloudRequest.Parse(worker.Title)?.SpeakAloud == true)
                {
                    if (!narration.SpeakSelected(answer.Text, SpeechSource.CommentSummary, owner: worker.Id)) OpenVoice();
                }
                else narration.SpeakReply(answer.Text, worker.Id);
            }
        }
        worker.Complete(worker.Result, worker.Generation, "");
        string reply = worker.Result?.Text ?? "";
        worker.Previous = worker.Previous.Append(Prefix(worker.Title)).Append(Prefix(reply)).TakeLast(6).ToList();
        if (Selected == worker) status = "";
        Publish();
    }

    Task<Result> OpenApp(AppTarget target, Worker worker, Desktop display, CancellationToken token, Step? review = null,
        StepOrigin? origin = null) =>
        inputLane.Run(worker.Id, async () =>
        {
            if (takeover.ExplicitHumanControl) throw new UserIssue("You have control.");
            // An app a model chose is opened only once its review is allowed.
            if (review != null) await Confirm(review, worker, token, origin ?? new StepOrigin(Chooser.Model), required: true);
            Desktop.ReleaseBar(worker);
            if (Desktop.InFront(target, display)) return new Result($"{target.Name} is already in front");
            worker.Progress = $"Opening {target.Name}";
            token.ThrowIfCancellationRequested();
            Timing?.Action(worker.Id, "open");
            try
            {
                var opened = await Desktop.Open(target, display, token);
                token.ThrowIfCancellationRequested();
                if (!Desktop.Unchanged(display)) throw new UserIssue("The display changed. Try again on the current screen.");
                return opened;
            }
            finally { inputLane.DidChangeDesktop(); }
        }, token);

    async Task<Step> InsertText(FocusedEdit edit, Worker worker, Desktop display, StepOrigin origin, CancellationToken token)
    {
        var state = Desktop.Read(display);
        var action = new Step("type", Text: edit.Text).Validated() with
            { Source = origin.Chooser == Chooser.Model ? ActionSource.Model : ActionSource.Words };
        return await inputLane.Run(worker.Id, async () =>
        {
            // The field is read where the keyboard is, so a request typed in the bar first gives it back to the app.
            await Refocus(worker, state, display, token);
            var selection = Desktop.Selection(state.Front, display);
            await Confirm(new Step("done", edit.Review(selection.Range.Length, state.FrontName), Text: edit.Text), worker, token,
                origin, required: true, kind: "type");
            await Refocus(worker, state, display, token);
            if (!Desktop.Unchanged(display) || !state.Matches(Desktop.Read(display), action, display.Bounds))
                throw new UserIssue("The target window changed. Try again.");
            Timing?.Action(worker.Id, "edit");
            try { await selection.Insert(edit.Text, state.Front, token); }
            finally { inputLane.DidChangeDesktop(); }
            return new Step("done", $"Edited {state.FrontName}");
        }, token);
    }

    /// Presses one named control after review. A literal reading of the words as heard wins when one control
    /// has that label. An optional click gives nothing instead of failing, so the words can go on as a request.
    async Task<Step?> ClickControl(NamedClick request, NamedClick? literal, string heard, Worker worker, Desktop display,
        bool review, bool optional, StepOrigin origin, CancellationToken token)
    {
        if (!Desktop.CanControl)
            return optional ? null : throw new UserIssue("Turn on Desktop Control in Airglide → Permissions.");
        // The app the person was using gets the keyboard back from the bar before its control is found.
        Desktop.ReleaseBar(worker);
        var state = Desktop.Read(display);
        // The label names one control the same way pointing at it does: a tab, the text in a button or
        // a split button around it never competes with the button itself.
        async Task<List<ISessionControl>> Find(string label)
        {
            worker.Progress = $"Finding {label}";
            var found = ControlGrounder.OneTarget(await Desktop.Scan(state.Front, display, label, token),
                control => control.Frame, control => control.Role, control => control.Role != "Text");
            token.ThrowIfCancellationRequested();
            return found;
        }
        var matches = literal == null ? new List<ISessionControl>() : await Find(literal.Label);
        var named = request;
        if (matches.Count == 1)
        {
            // The words as heard are exactly one control's label, so they are the person's own words, unfixed.
            worker.Title = heard;
            named = literal!;
            if (origin.Chooser == Chooser.PersonAfterFix) origin = origin with { Chooser = Chooser.Person };
        }
        else
        {
            if (request.App is { } app && !NamesFrontApp(app, state, display))
                return optional ? null : throw new UserIssue($"Bring {app} to the front, then try again.");
            matches = await Find(request.Label);
            // A window still laying itself out, as a browser is just after it opens, can't always be searched
            // in time. A second look a moment later finds its control.
            if (matches.Count == 0)
            {
                await Sleep(400, token);
                matches = await Find(request.Label);
            }
        }
        if (matches.Count != 1)
            return optional ? null : throw new UserIssue($"Couldn’t identify one visible “{request.Label}” control in {state.FrontName}.",
                new MissingTarget(matches.Count));
        var control = matches[0];
        var click = control.Click(display.Bounds) with { Source = origin.Chooser == Chooser.Model ? ActionSource.Model : ActionSource.Words };
        return await inputLane.Run(worker.Id, async () =>
        {
            if (!state.Matches(Desktop.Read(display), click, display.Bounds))
                throw new UserIssue("The target window changed. Try again.");
            worker.Fly(click, display.Bounds.Size);
            // The app was checked against the one in front above; the control must be the one named, found once.
            await Confirm(click, worker, token, origin with { NamedApp = named.App != null || origin.NamedApp, Label = named.Label,
                Unique = control.ExactMatch }, control.Name, control.Frame, required: review);
            await ActionPace.Current.BeforeInput(token, (wait, cancel) => Sleep((int)wait.TotalMilliseconds, cancel));
            await Refocus(worker, state, display, token);
            if (!Desktop.Unchanged(display) || !state.Matches(Desktop.Read(display), click, display.Bounds))
                throw new UserIssue("The target window changed. Try again.");
            var before = await Desktop.Observe(control, state, token);
            try
            {
                Timing?.Action(worker.Id, "click");
                await control.Press(state.Front, token);
                worker.ExpireCursor(1.2);
                worker.Progress = $"Checking {control.Name}";
                for (int i = 0; i < 6; i++)
                {
                    await Sleep(110, token);
                    var after = await Desktop.Observe(control, Desktop.Read(display), token);
                    if (!Equals(before, after)) return new Step("done", $"Pressed {control.Name} · {state.FrontName} changed");
                }
                return new Step("done", $"Pressed {control.Name} once. Check {state.FrontName} for the result.");
            }
            finally { inputLane.DidChangeDesktop(); }
        }, token);
    }

    /// True when the app a request names is the one in front: by its identity, its name, or the
    /// " - App" ending of its window title, so "Microsoft Edge" matches msedge.
    bool NamesFrontApp(string app, Workspace state, Desktop display)
    {
        string spoken = app.Trim();
        bool Same(string? name) => name != null && string.Equals(name.Trim(), spoken, StringComparison.CurrentCultureIgnoreCase);
        if (Same(state.FrontName)) return true;
        string? title = state.Windows.FirstOrDefault(window => window.Pid == state.Front)?.Title;
        if (title != null && title.EndsWith(" - " + spoken, StringComparison.CurrentCultureIgnoreCase)) return true;
        AppTarget? named;
        try { named = AppTarget.ResolveResult("open " + spoken, Apps?.Invoke()).Target; }
        catch (Exception) { return false; }
        return named != null && (state.IsFrontmost(named.Bundle) || Desktop.InFront(named, display) ||
            string.Equals(state.FrontName, named.Name, StringComparison.CurrentCultureIgnoreCase));
    }

    /// The window a request was read for gets the keyboard back from Airglide's own windows before anything is checked
    /// again or sent: after a click on the review, while the review had the keyboard, or when the request was typed in
    /// the bar. Changing the window in front this way is Airglide's doing, never the person taking control.
    async Task Refocus(Worker worker, Workspace state, Desktop display, CancellationToken token)
    {
        takeover.RecordOwnActivation();
        if (!await Desktop.Restore(worker, state, display, token))
            throw new UserIssue($"Bring {state.FrontName} to the front, then try again.");
        token.ThrowIfCancellationRequested();
    }

    /// Sends one listed shortcut, key, wheel scroll or window command to the app that was in front when the
    /// request was made, after the same review and target checks as a click.
    async Task<string> Press(Step step, Worker worker, Desktop display, bool review, StepOrigin origin, CancellationToken token)
    {
        if (!Desktop.CanControl) throw new UserIssue("Turn on Desktop Control in Airglide → Permissions.");
        var shortcut = step.Action == "shortcut" ? Shortcut.Find(step.Text) ?? throw new UserIssue("Invalid action from model. Try again.")
            : Shortcut.ForKey(step.Text) ?? throw new UserIssue("Invalid action from model. Try again.");
        // While Airglide's bar has the keyboard, the app in front is read as the one the person was using.
        var state = Desktop.Read(display);
        // A tab command goes only to an app with tabs: one known to have them, or one whose window shows a tab strip.
        if (TabbedApps.Needs(shortcut) && !TabbedApps.Known(state.FrontName, state.FrontBundle) &&
            !await Desktop.HasTabs(state.Front, display, token))
            throw new UserIssue(TabbedApps.NoTabs(state.FrontName, shortcut));
        worker.Progress = "Waiting for desktop";
        return await inputLane.Run(worker.Id, async () =>
        {
            if (!state.Matches(Desktop.Read(display), step, display.Bounds))
                throw new UserIssue("The target window changed. Try again.");
            await Confirm(step, worker, token, origin, required: review);
            await ActionPace.Current.BeforeInput(token, (wait, cancel) => Sleep((int)wait.TotalMilliseconds, cancel));
            await Refocus(worker, state, display, token);
            if (!Desktop.Unchanged(display) || !state.Matches(Desktop.Read(display), step, display.Bounds))
                throw new UserIssue("The target window changed. Try again.");
            Desktop.SetBarVisible(worker, false);
            try
            {
                await Task.Yield();
                token.ThrowIfCancellationRequested();
                Timing?.Action(worker.Id, shortcut.Window.Length > 0 ? "window" : shortcut.Wheel != 0 ? "scroll" : "shortcut");
                if (shortcut.Window.Length > 0) await Desktop.ShowWindow(state.Front, display, shortcut.Window, token);
                else if (shortcut.Wheel != 0)
                    await display.Perform(new DesktopInput.Scroll(Middle(state, display.Bounds), shortcut.Wheel), state.Front, takeover, token);
                else await display.Perform(new DesktopInput.Key(shortcut.Key, shortcut.Modifiers), state.Front, takeover, token);
            }
            finally
            {
                Desktop.SetBarVisible(worker, true);
                inputLane.DidChangeDesktop(worker.Id);
            }
            return shortcut.Done(state.FrontName);
        }, token);
    }

    // The middle of the front window on the display, where a wheel scroll goes.
    static CGPoint Middle(Workspace state, CGRect bounds)
    {
        var area = state.PrimaryWindow(state.Front)?.Bounds.Intersection(bounds) ?? bounds;
        if (area.IsNull || area.Width <= 0 || area.Height <= 0) area = bounds;
        return new((area.MidX - bounds.MinX) / bounds.Width, (area.MidY - bounds.MinY) / bounds.Height);
    }

    /// Runs an action a model chose that needs no screenshot, behind its review: a shortcut or key, typing into
    /// the focused field, a click on a control by its visible name, or opening an app.
    async Task<string> Act(Step step, Worker worker, Desktop display, StepOrigin origin, CancellationToken token)
    {
        // A step a model chose is in an app the person named when the request names the app in front.
        if (origin.Chooser == Chooser.Model)
        {
            var front = Desktop.Read(display);
            origin = origin with { NamedApp = ReviewLine.NamesApp(worker.Title, front.FrontName, front.FrontBundle) };
        }
        try
        {
            switch (step.Action)
            {
                case "shortcut" or "key":
                    return await Press(step, worker, display, true, origin, token);
                case "type":
                    return (await InsertText(new FocusedEdit(step.Text), worker, display, origin, token)).Message;
                case "click":
                    return (await ClickControl(new NamedClick(step.Text, null), null, worker.Title, worker, display, true, false, origin, token))!.Message;
                case "open":
                    AppTarget? target;
                    try { target = AppTarget.ResolveOrFail("open " + step.Text, Apps?.Invoke()); }
                    catch (UserIssue issue) { throw new UserIssue(issue.Message, new MissingTarget(issue.Message.Contains("matches multiple apps") ? 2 : 0)); }
                    if (target == null) throw new UserIssue($"Couldn’t find an installed app named “{step.Text}”.", new MissingTarget(0));
                    return (await OpenApp(target, worker, display, token, step with { Text = target.Name }, origin)).Message;
                default:
                    throw new UserIssue("Invalid action from model. Try again.");
            }
        }
        // What a model chose that isn't there failed before anything was done: the person reads it as the model's choice.
        catch (UserIssue issue) when (origin.Chooser == Chooser.Model &&
            ActionReply.Missed(step, issue, Desktop.Read(display).FrontName) is { } missed)
        {
            throw new UserIssue(missed + " " + Hint(origin.ModelSteps, Settings), issue);
        }
    }

    /// Runs what a model chose without a screenshot: a local tool, an action behind review, or a reply as it is.
    async Task<Step> Carry(Step step, Worker worker, Desktop display, CancellationToken token)
    {
        var model = new StepOrigin(Chooser.Model);
        if (Tools.Actions.Contains(step.Action)) return new("done", await Execute(step, worker, display, model, token));
        if (Shortcut.Plain(step)) return new("done", await Act(step, worker, display, model, token));
        return step;
    }

    /// Asks the model, and asks once more with the contract stated strictly when the reply is words or an action
    /// Airglide doesn't know. Words that answer a question are the answer. Words twice for a desktop request say
    /// plainly why nothing happened. Returns whether it asked again.
    /// Airglide never shows a result it didn't bring about: when nothing was done yet in this request, a done message or
    /// an answer to a desktop request counts as words too, and is shown as the model's words, without its style.
    async Task<(Step Step, bool Retried)> Strictly(Func<string, Task<Step>> ask, string request, Worker worker, bool tools, bool vision,
        CancellationToken token, bool acted = false, Profile? config = null)
    {
        static string? Said(UserIssue issue) => issue.InnerException is ModelWords { Prose: true, Words.Length: > 0 } words ? words.Words : null;
        Step Answer(string text) => tools ? new("answer", Text: Characters.Prefix(text, 2000)) : new("done", Characters.Prefix(text, 2000));
        bool desktop = Shortcut.NeedsDesktop(worker.Title);
        bool unacted = desktop && !acted;
        string strict = ActionReply.Strict(tools);
        try
        {
            var step = await ask(request);
            if (!unacted || ActionReply.Spoken(step) == null) return (step, false);
            strict = ActionReply.NotDone + " " + strict;
        }
        catch (UserIssue first) when (first.InnerException is ModelWords)
        {
            if (!desktop && Said(first) is { } answer) return (Answer(answer), false);
        }
        token.ThrowIfCancellationRequested();
        worker.Progress = "Asking for one action";
        try
        {
            var step = await ask(request + "\n" + strict);
            if (!unacted || ActionReply.Spoken(step) is not { } words) return (step, true);
            return (Answer(ActionReply.Unacted(words, worker.Title, Hint(vision, config))), true);
        }
        catch (UserIssue again) when (again.InnerException is ModelWords words)
        {
            if (!desktop && Said(again) is { } answer) return (Answer(answer), true);
            return (Answer(ActionReply.Explain(words, worker.Title, Hint(vision, config))), true);
        }
    }

    // What to switch on or pick when a model answered a desktop request without an action.
    static string Hint(bool vision, Profile? config) =>
        vision && config is { AllowActions: false } ? ActionsOff : vision ? ActionReply.FollowsVision : ActionReply.Follows;

    async Task<Step?> LocateControl(Worker worker, Desktop display, string heard, CancellationToken token)
    {
        var state = Desktop.Read(display);
        // As for a click, a control with exactly the label as heard wins over the label read before “in”.
        var control = heard != worker.Title && TargetQuery.Parse(heard) is { Label: { } label } &&
            await Desktop.Locate(heard, display, state.Front, token) is { } exact &&
            string.Equals(exact.Name.Trim(), label, StringComparison.CurrentCultureIgnoreCase)
                ? exact : await Desktop.Locate(worker.Title, display, state.Front, token);
        token.ThrowIfCancellationRequested();
        if (control == null) return null;
        var click = control.Click(display.Bounds);
        if (!state.Matches(Desktop.Read(display), click, display.Bounds) || click.X is not { } x || click.Y is not { } y)
            throw new UserIssue("Target moved. Try again.");
        var anchor = new ControlAnchor(new CGPoint(x, y))
            { ControlName = control.Name, ControlRole = control.Role, AppBundleID = state.FrontBundle };
        Annotations.ShowCoaching(control.Name, state.FrontName, anchor: anchor, workerID: worker.Id);
        var point = new Step("point", $"Located {control.Name}", x, y);
        worker.Fly(point, display.Bounds.Size, 5);
        return point;
    }

    async Task<string> Execute(Step command, Worker worker, Desktop display, StepOrigin origin, CancellationToken token)
    {
        worker.Progress = Tools.Progress(command.Action);
        if (command.Action == "answer") return (await Desktop.Perform(command, worker, display, token)).Message;
        return await inputLane.Run(worker.Id, async () =>
        {
            if (takeover.ExplicitHumanControl) throw new UserIssue("You have control.");
            await Confirm(new Step("done", Tools.Progress(command.Action)), worker, token, origin, command: command);
            Timing?.Action(worker.Id, command.Action);
            try { return (await Desktop.Perform(command, worker, display, token)).Message; }
            finally { inputLane.DidChangeDesktop(); }
        }, token);
    }

    async Task<Step> RunTool(Worker worker, Profile? config, Desktop display, StepOrigin origin, CancellationToken token)
    {
        while (true)
        {
            token.ThrowIfCancellationRequested();
            string prompt = worker.Title;
            string message;
            var studio = worker.Editor.Studio;
            if (IsMovieEdit(prompt, worker) || worker.Editing)
            {
                worker.Progress = "Editing movie";
                message = await inputLane.Run(worker.Id, async () =>
                {
                    var edit = Edit.Parse(prompt, studio.State.Last) ?? throw new UserIssue("The current edit changed. Try again.");
                    if (edit.Name == "export") await Confirm(new Step("done", prompt), worker, token, origin, required: true, kind: "export");
                    var placement = Desktop.Placement(display);
                    if (Desktop.MovieFile is { } movie && !studio.IsOpen && edit != Edit.Open)
                        await studio.Open(movie, placement, token: token);
                    return await studio.Perform(edit, placement, step =>
                    {
                        if (!token.IsCancellationRequested) worker.Fly(step, display.Bounds.Size, 3);
                    }, token);
                }, token);
            }
            else
            {
                Step command;
                var chosen = origin;
                if (Tools.Direct(prompt) is { } native) command = native;
                else if (config != null)
                {
                    string request = RuleStore.ModelRequest(prompt, taskID: worker.Id.ToString());
                    var client = await Client(worker, config, token);
                    command = (await Strictly(text => client.Plan(text, worker.Tools.Context, token), request, worker, true, false, token)).Step;
                    chosen = new StepOrigin(Chooser.Model);
                }
                else throw new UserIssue("Choose a model in Settings to continue.");
                token.ThrowIfCancellationRequested();
                message = Shortcut.Plain(command) ? await Act(command, worker, display, chosen, token)
                    : await Execute(command, worker, display, chosen, token);
            }
            token.ThrowIfCancellationRequested();
            if (worker.FollowUps.Count == 0) return new Step("done", message);
            worker.Title = worker.FollowUps[0];
            worker.FollowUps.RemoveAt(0);
        }
    }

    async Task<Step> RunVision(Worker worker, Profile config, Desktop display, Reply? last, CancellationToken token, bool terraClick = false)
    {
        var capabilities = PlannerCapabilities.From(config, Desktop.CanCapture, Desktop.CanControl);
        var decision = IntentPlanner.Plan(worker.Title, worker.Plan, capabilities, lastReply: last?.Text);
        string prompt = worker.Title;
        switch (decision)
        {
            case PlanDecision.Clarify clarify: return new Step("done", clarify.Request.Question);
            case PlanDecision.Guide: prompt = "Explain or point only. " + prompt; break;
            case PlanDecision.RecoverMishearing recovery: prompt = recovery.Recovery.Acknowledgement + " " + recovery.Recovery.Query; break;
            case PlanDecision.HoldForReview hold: prompt += "\nKeep as an unsent draft. " + hold.Reason; break;
            case PlanDecision.Revise revise: prompt = revise.Revision.Prompt; break;
            case PlanDecision.RedirectAroundWait redirect: prompt = redirect.Redirect.AlternateGoal; break;
            case PlanDecision.DeferCancellation: throw new UserIssue("Stopped.");
        }
        if (terraClick && (!capabilities.CanExecuteDesktopActions || !Desktop.CanCapture || Provider.TakesNoPictures(config) ||
            worker.Plan.Mode == ExecutionMode.Guidance || worker.Plan.ReadOnlySourceLookup))
            throw new UserIssue("Desktop actions are unavailable for this request.");
        string request = RuleStore.ModelRequest(prompt, Desktop.ActiveApp, worker.Id.ToString());
        if (!config.UsesScreen || !Desktop.CanCapture || Provider.TakesNoPictures(config))
            return await Unseen(worker, config, display, last, request, token);
        var effective = config with { Control = config.AllowActions && Desktop.CanControl };
        var vision = await Client(worker, effective, token);
        vision.StreamActions = FastLoop && config.Kind == Profile.Chat;
        vision.TerraSelection = terraClick;
        var steps = new List<Step>();
        var guardrail = new PlanLoopGuard();
        bool allowInput = effective.AllowActions;
        for (int i = 0; i < 10; i++)
        {
            token.ThrowIfCancellationRequested();
            int revision = inputLane.Revision;
            var state = Desktop.Read(display);
            var scan = allowInput ? Desktop.Scan(state.Front, display, null, token)
                : Task.FromResult<IReadOnlyList<ISessionControl>>(Array.Empty<ISessionControl>());
            async Task<(byte[] Jpeg, byte[] Pixels)> Frame()
            {
                if (!terraClick) return FastLoop ? await LiveActions.Latest(scan, display.Screenshot, token) : await display.Screenshot(token);
                var found = await scan;
                token.ThrowIfCancellationRequested();
                if (PreviewButtons)
                {
                    // Accessibility may report a control before the compositor has painted
                    // its siblings. Poll locally until a button exists, then sample after paint.
                    if (!found.Any(c => c.Role == "Button"))
                    {
                        var waiting = Stopwatch.StartNew();
                        do
                        {
                            await Sleep(65, token);
                            if (waiting.ElapsedMilliseconds >= 2500) throw new UserIssue("No matching button appeared.");
                            if (inputLane.Revision != revision || !Desktop.CanCapture || !Desktop.CanControl)
                                throw new UserIssue("Desktop access changed.");
                            scan = Desktop.Scan(state.Front, display, null, token);
                            found = await scan;
                        } while (!found.Any(c => c.Role == "Button"));
                        await Sleep(65, token);
                        scan = Desktop.Scan(state.Front, display, null, token);
                        await scan;
                    }
                    // Never pair a new accessibility tree with an older frame.
                    return await display.Screenshot(token);
                }
                return Terra!.Recent(display, revision) ?? await display.Screenshot(token);
            }
            var image = await Frame();
            var controls = await scan;
            token.ThrowIfCancellationRequested();
            if (revision != inputLane.Revision) continue;
            string context = state.Summary + Desktop.Context(controls, display.Bounds);
            Step proposed;
            string? checkedButtons = null;
            bool retried;
            try
            {
                if (terraClick)
                {
                    if (i >= 3) throw new UserIssue("No matching button appeared.");
                    proposed = PreviewButtons && !controls.Any(c=>c.Role=="Button")
                        ? new Step("done","wait")
                        : await ResolvePreview(vision,request,state,display,revision,controls,image.Jpeg,image.Pixels,token)
                            ?? await vision.Choose(request, context, image.Jpeg, token);
                    if (PreviewButtons && ReuseDescriptions && proposed.Action == "click")
                        checkedButtons = Desktop.ButtonImageKey(image.Jpeg,display.Bounds,controls,afterFocus:true);
                    retried = false;
                    if (proposed is { Action: "done", Message: "wait" })
                    {
                        var watch = Stopwatch.StartNew();
                        while (watch.ElapsedMilliseconds < 2500)
                        {
                            token.ThrowIfCancellationRequested();
                            if (Terra!.Recent(display, revision) is { } latest && TerraLoop.Changed(image.Pixels, latest.Pixels)) break;
                            await Sleep(40, token);
                        }
                        if (watch.ElapsedMilliseconds >= 2500) throw new UserIssue("No matching button appeared.");
                        continue;
                    }
                }
                else (proposed, retried) = await Strictly(text => vision.Next(text, image.Jpeg, worker.Previous, steps, last, context, token),
                    request, worker, false, true, token, steps.Count > 0, config);
            }
            catch (UserIssue refused) when (!terraClick && refused.InnerException is PicturesRefused)
            {
                // A model that takes no pictures is asked once more without one, and the person is told once.
                try
                {
                    var unseen = await Unseen(worker, config, display, last, request, token);
                    return unseen.Dismiss == true || unseen.Restyle == true ? unseen : unseen with { Message = Joined(unseen.Message, NoPictures) };
                }
                catch (UserIssue failed) when (failed.Message != NoVision) { throw new UserIssue(Joined(failed.Message, NoPictures), failed); }
            }
            // Asking again counts toward the ten steps of a turn.
            if (retried) i++;
            token.ThrowIfCancellationRequested();
            if (revision != inputLane.Revision) continue;
            // A local tool ends the turn. A shortcut, an app or a control named by its label needs no position on the
            // screenshot: it runs behind its own review, and the model sees the screen again afterwards.
            if (Tools.Actions.Contains(proposed.Action))
                return new Step("done", await Execute(proposed, worker, display, new StepOrigin(Chooser.Model), token));
            if (proposed.Action is "shortcut" or "open" || proposed.Action == "click" && Shortcut.Plain(proposed))
            {
                if (worker.Plan.Mode == ExecutionMode.Guidance || worker.Plan.ReadOnlySourceLookup)
                    return new Step("done", "Guide only · " + proposed.Label);
                await Act(proposed, worker, display, new StepOrigin(Chooser.Model, ModelSteps: true), token);
                steps.Add(proposed);
                continue;
            }
            var control = Desktop.Target(proposed, controls, display.Bounds);
            if (terraClick && proposed.Action == "click" && control?.Role != "Button")
                throw new UserIssue("The selected element is not a live button.");
            var snapshot = new WorkspaceSnapshot(state.Front, state.FrontName, state.FrontBundle, pixels: image.Pixels);
            // Input the settings don't allow is shown as guidance, with the switch that allows it.
            bool held = proposed.Input && worker.Plan.Mode != ExecutionMode.Guidance && !capabilities.CanExecuteDesktopActions;
            string allow = Desktop.CanControl ? ActionsOff : ConsentRequirement.Accessibility.Guidance;
            Step step;
            switch (guardrail.Evaluate(control?.Click(display.Bounds) ?? proposed, snapshot, worker.Plan, capabilities))
            {
                case LoopGuardVerdict.Allow allowed: step = allowed.Step; break;
                case LoopGuardVerdict.DowngradeToGuidance guide: step = held ? guide.Step with { Message = guide.Step.Message + " · " + allow } : guide.Step; break;
                case LoopGuardVerdict.Retry retry:
                    request += "\n" + retry.PromptHint;
                    continue;
                case LoopGuardVerdict.BlockUnrelatedEdit block: throw new UserIssue(block.Reason);
                case LoopGuardVerdict.Pause pause: throw new UserIssue(held ? pause.Reason + " " + allow : pause.Reason);
                default: throw new UserIssue("Paused. Send a new request to continue.");
            }
            if (!step.NeedsInput)
            {
                if (step.Action is "point" or "highlight") worker.Fly(step, display.Bounds.Size, 5);
                return step;
            }
            if (!effective.AllowActions || !Desktop.CanControl)
            {
                if (step.X != null) worker.Fly(step, display.Bounds.Size, 5);
                return step with { Message = "Guide only · " + step.Label + " · " + allow };
            }
            worker.Progress = "Waiting for desktop";
            await inputLane.Run(worker.Id, async () =>
            {
                // Another worker changed the display after capture. Plan again on a fresh image.
                if (inputLane.Revision != revision)
                {
                    worker.Progress = "Reading updated screen";
                    return;
                }
                if (!state.Matches(Desktop.Read(display), step, display.Bounds))
                    throw new UserIssue($"Couldn’t verify the target in {state.FrontName}. Bring the intended window forward.");
                // Drawing a pointer over the label before verification can obscure it.
                bool deferPointer = terraClick && PreviewButtons && control != null;
                if (step.X != null && !deferPointer) worker.Fly(step, display.Bounds.Size);
                await Confirm(step, worker, token, new StepOrigin(Chooser.Model, ReviewLine.NamesApp(worker.Title, state.FrontName,
                    state.FrontBundle), ModelSteps: true), control?.Name, control?.Frame, required: control == null && step.Action != "scroll");
                var pace = ActionPace.Current;
                await pace.BeforeInput(token, (wait, cancel) => Sleep((int)wait.TotalMilliseconds, cancel));
                await Refocus(worker, state, display, token);
                Desktop.SetBarVisible(worker, false);
                try
                {
                    await Task.Yield();
                    token.ThrowIfCancellationRequested();
                    if (!Desktop.Unchanged(display) || !state.Matches(Desktop.Read(display), step, display.Bounds))
                    {
                        worker.ClearCursor();
                        throw new UserIssue("The target window changed. Try again.");
                    }
                    if (terraClick && control != null)
                    {
                        var current = PreviewButtons ? await display.Screenshot(token)
                            : Terra!.Recent(display, revision) ?? await display.Screenshot(token);
                        token.ThrowIfCancellationRequested();
                        if (TerraLoop.TargetChanged(image.Pixels, current.Pixels, control.Frame, display.Bounds) ||
                            checkedButtons != null && checkedButtons != Desktop.ButtonImageKey(current.Jpeg,display.Bounds,controls,afterFocus:true))
                            throw new UserIssue("The button changed. Please repeat the request.");
                    }
                    Timing?.Action(worker.Id, step.Action);
                    if (control != null) await control.Press(state.Front, token);
                    else
                    {
                        try
                        {
                            var result = await display.ExecuteAndObserve(step, state.Front, image.Pixels, takeover: takeover, token: token);
                            if (result.Observation.Outcome == ObservationOutcome.HumanTakeover) throw new UserIssue("You have control.");
                            if (result.Observation.Outcome == ObservationOutcome.Stalled)
                                throw new UserIssue("Input attempted once. Check the window before retrying.");
                        }
                        finally { inputLane.DidChangeDesktop(worker.Id); }
                    }
                }
                finally { Desktop.SetBarVisible(worker, true); }
                if (control != null) inputLane.DidChangeDesktop(worker.Id);
                if (step.X != null && deferPointer) worker.Fly(step, display.Bounds.Size);
                steps.Add(step);
                if (step.X != null) worker.ExpireCursor(0.8);
                worker.Progress = "Checking result";
                if (control != null && !terraClick)
                {
                    if (FastLoop) await LiveActions.AfterPress(pace, step, image.Pixels, display.Screenshot, Sleep, token);
                    else await Sleep((int)pace.ObservationDelay(step).TotalMilliseconds, token);
                }
            }, token);
            if (terraClick && steps.Count > 0) return new Step("done", "Pressed " + control!.Name);
        }
        throw new UserIssue("Paused after ten actions. Send a new request to continue.");
    }

    // Without a screenshot the model can still answer, run a local tool or choose an action that needs none.
    async Task<Step> Unseen(Worker worker, Profile config, Desktop display, Reply? last, string request, CancellationToken token)
    {
        var client = await Client(worker, config, token);
        var (answer, _) = await Strictly(text => client.Next(text, Array.Empty<byte>(), worker.Previous, Array.Empty<Step>(), last, token: token, act: true),
            request, worker, false, false, token);
        if (answer.Action == "done") return answer;
        if (answer.Action == "screen" || !Tools.Actions.Contains(answer.Action) && !Shortcut.Plain(answer))
            throw new UserIssue(Provider.TakesNoPictures(config) ? NoVision : config.UsesScreen ? NoCapture : NoScreen);
        return await Carry(answer, worker, display, token);
    }

    static string Joined(string message, string notice) => message.Length == 0 ? notice : message + "\n" + notice;

    /// What the bar says once, with the reply, after a model refused the screenshot and was asked without it.
    public const string NoPictures = "This model can't read pictures, so Airglide asked it without the screen. Turn off Use screen context for this profile in Manage Models (grid button or tray), or pick a vision model.";
    /// What the bar says when a request needs the screen and the profile's model takes no pictures.
    public const string NoVision = "This needs the screen, and this model can't read pictures. Pick a vision model in Manage Models (grid button or tray).";
    /// What the bar says when a request needs the screen and the profile doesn't use it.
    public const string NoScreen = "This needs the screen. Turn on Use screen context in Manage Models (grid button or tray); each step then sends a screenshot to this model.";
    public const string NoCapture = "This needs the screen. Turn on Screen Capture in Airglide → Permissions.";
    /// The switch that lets a model click and type at places on the screenshot.
    public const string ActionsOff = "To let Airglide click and type there, turn on Allow desktop actions with individual approval in Manage Models (grid button or tray).";

    public void DismissReply(Worker worker)
    {
        Annotations.DismissWorker(worker.Id);
        if (worker == Selected) SilenceReply();
        worker.ClearCursor();
        worker.Result = null;
    }

    public void ToggleOutput()
    {
        try { narration.ToggleOutput(openVoice: OpenVoice); }
        catch (Exception e) { Status = e.Message; }
    }

    public void SetOutput(SpeechSettings settings)
    {
        narration.Stop();
        narration.SetSettings(settings);
    }

    void SilenceReply() => narration.Stop();

    void GateMicrophone(bool gated)
    {
        if (!Listening) return;
        if (Terra != null) { if (gated) StopVoice(); return; }
        bool local = localModel != null;
        if (gated)
        {
            sounds.Stop();
            silence?.Cancel();
            endpoint.Cancel();
            if (local) localSpeech.MuteMicrophone(true);
            else
            {
                voiceTurn = Guid.NewGuid();
                voiceTask?.Cancel();
                speech.Stop();
            }
        }
        else
        {
            ListenForSounds();
            if (local) localSpeech.MuteMicrophone(false);
            else StartDictation();
        }
    }

    public void ResetContext() => Stop();
}
