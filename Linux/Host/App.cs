using System.Globalization;

namespace Airglide;

/// The Linux app controller: owns the shared Session, watchers, and the state behind every window.
/// The GTK shell renders what this sends over the private pipe and forwards the person's clicks and keys back.
sealed class App : IDisposable
{
    readonly MainLoop loop;
    readonly SessionHost host = new();
    readonly Preferences prefs;
    readonly SoundMonitor sounds = new();
    readonly Session session;
    readonly EscapeKeys escapeKeys = new();
    readonly Dictionary<Guid, bool> hovered = new();
    readonly HashSet<Worker> watchedWorkers = new();

    X11Watch? x11Watch;
    EmergencyEscape? escape;
    NetworkStatus? network;
    ConnectivityWatcher? connectivity;
    Timer? reviewWatch;
    Guid? watchedReviewId;

    bool visible;
    bool stateQueued;
    bool disposed;
    string offline = "";

    // Wayland leaves the bar where the desktop puts it, and Ctrl+Alt+G works only once the person adds it.
    const string WaylandHowTo = "Click the two strokes near the top of the screen, then type. For Ctrl+Alt+G, add a shortcut " +
        "that runs airglide --toggle in your keyboard settings. To talk, press Ctrl+D or the microphone button and wait for Listening.";

    // Sub-window controllers (non-null while open)
    PermissionsCoordinator? permissions;
    bool permissionsFirstRun;
    bool permissionsOpen;

    ProfileSetupModel? setup;
    bool settingsOpen;

    SpeechSettings? voiceDraft;
    string voiceKey = "";
    bool voiceRemove;
    string voiceError = "";
    IReadOnlyList<Voice.Choice> voiceChoices = Array.Empty<Voice.Choice>();
    CancellationTokenSource? voiceOp;
    bool voiceOpen;

    bool rulesOpen;

    static readonly (string Title, string Id)[] VoiceModels =
    {
        ("Flash v2.5", "eleven_flash_v2_5"),
        ("Multilingual v2", "eleven_multilingual_v2"),
        ("Turbo v2.5", "eleven_turbo_v2_5")
    };

    public App(MainLoop loop, Profile? launch = null)
    {
        this.loop = loop;
        prefs = Preferences.Load();
        session = new Session(
            host,
            new Speech(sounds, new NoRecognizer()),
            prefs,
            sounds: sounds,
            inputLane: Desktop.Lane,
            takeover: Desktop.Takeover)
        {
            LaunchSettings = launch,
            SpeechModel = LocalSpeech.Model,
            Display = Platform.Main.Desktop
        };

        // Migrate legacy voice preferences once, matching Windows/Airglide.cs.
        if (!UserDefaults.Standard.Has(SpeechSettings.StorageKey) && prefs.Voice.Enabled)
        {
            try
            {
                session.SetOutput(session.Output with
                {
                    Enabled = true,
                    VoiceID = prefs.Voice.VoiceID,
                    Model = prefs.Voice.Model
                });
            }
            catch (Exception e)
            {
                session.Status = "Voice · " + e.Message;
            }
        }

        session.UpdatePanels = SyncWorkers;
        session.ReleaseBar = () => QueueState();
        session.FocusBar = () =>
        {
            visible = true;
            QueueState();
        };
        session.PointerOver = worker => hovered.TryGetValue(worker.Id, out bool over) ? over : null;
        session.OpenSettings = OpenSettings;
        session.OpenVoice = OpenVoice;
        session.OpenRules = OpenRules;

        session.Changed += OnSessionChanged;
        session.Meter.Changed += OnMeterChanged;
        session.Annotations.Changed += SendAnnotations;
        session.ReviewGate.Changed += OnReviewChanged;
        session.Approvals.Changed += QueueState;
        session.RuleStore.Changed += OnRulesChanged;
        session.RuleStore.Memory.Changed += OnRulesChanged;
        session.RuleStore.Markers.Changed += OnRulesChanged;

        SyncWorkers();
    }

    public Session Session => session;

    public void StartWatchers()
    {
        bool x11Started = false;
        if (!Platform.Wayland && X11.Live != null)
        {
            x11Watch = new X11Watch();
            x11Watch.Shortcut += () => loop.Post(() => Toggle());
            x11Watch.FrontChanged += () => loop.Post(OnFrontChanged);
            x11Watch.Escape += down => loop.Post(() => escapeKeys.Seen(down));
            x11Watch.Person += () => loop.Post(QueueState);
            x11Started = x11Watch.Start();
        }
        LinuxPermissions.Shortcut = x11Started;
        LinuxPermissions.RetryShortcut = () =>
        {
            if (Platform.Wayland || X11.Live == null) return false;
            if (x11Watch != null) return LinuxPermissions.Shortcut;
            x11Watch = new X11Watch();
            x11Watch.Shortcut += () => loop.Post(() => Toggle());
            x11Watch.FrontChanged += () => loop.Post(OnFrontChanged);
            x11Watch.Escape += down => loop.Post(() => escapeKeys.Seen(down));
            x11Watch.Person += () => loop.Post(QueueState);
            LinuxPermissions.Shortcut = x11Watch.Start();
            return LinuxPermissions.Shortcut;
        };

        escape = new EmergencyEscape(escapeKeys);
        escape.Triggered += () => loop.Post(ResetSession);
        escape.Start();

        network = new NetworkStatus();
        connectivity = new ConnectivityWatcher(
            new ConnectionMonitor(),
            network,
            () => Environment.TickCount64 / 1000.0,
            () => session.Settings is { } model && model.Endpoint.Length > 0 ? model.Url : null);
        connectivity.Changed += feedback => loop.Post(() =>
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
            QueueState();
        });
        network.Start();
        connectivity.Start();

        // Warm up local Whisper model off the main thread when available.
        _ = Task.Run(() =>
        {
            string? model = LocalSpeech.Model();
            if (model != null && File.Exists(model))
                loop.Post(() => _ = session.WarmUpSpeech(model).ContinueWith(_ => { }, TaskScheduler.Default));
        });
    }

    public void Launch(bool demo, bool skipWelcome = false)
    {
        bool plain = demo || skipWelcome || session.LaunchSettings != null || host.MovieMode;
        if (!plain && FirstRun.AtLaunch(!AccessSetup.NeedsSetup(), false, true) == FirstRun.Launch.Welcome)
        {
            OpenPermissions(firstRun: true);
            QueueState();
            return;
        }
        Open(expand: false);
        if (demo) Submit("/demo");
    }

    void OnFrontChanged()
    {
        Platform.Forget();
        Desktop.NoteForeground();
        if (!visible || rulesOpen) return;
        if (Platform.Front is not { } front || front.Pid <= 0 || front.Pid == Environment.ProcessId) return;
        session.ActivatedApp(Apps.Name(front), Apps.Bundle(front));
    }

    void OnSessionChanged()
    {
        SyncWorkers();
        QueueState();
    }

    void SyncWorkers()
    {
        var live = session.Assistants;
        host.Keep(session.Workers);
        foreach (var worker in watchedWorkers.ToArray())
        {
            if (live.Contains(worker)) continue;
            worker.Changed -= QueueState;
            watchedWorkers.Remove(worker);
            hovered.Remove(worker.Id);
        }
        foreach (var worker in live)
        {
            if (watchedWorkers.Add(worker)) worker.Changed += QueueState;
        }
        QueueState();
    }

    void OnMeterChanged()
    {
        Shell.Send("meter", new { level = session.Meter.Level, listening = session.Listening });
    }

    void OnReviewChanged()
    {
        var active = session.ReviewGate.ActiveRequest;
        if (active == null)
        {
            StopReviewWatch();
            QueueState();
            return;
        }
        if (watchedReviewId != active.Id)
        {
            StopReviewWatch();
            watchedReviewId = active.Id;
            if (active.TargetFingerprint != null)
            {
                reviewWatch = new Timer(_ => loop.Post(() => CheckReviewTarget(active)), null, 250, 250);
            }
        }
        QueueState();
    }

    void CheckReviewTarget(ReviewRequest active)
    {
        if (session.ReviewGate.ActiveRequest?.Id != active.Id)
        {
            StopReviewWatch();
            return;
        }
        if (active.TargetFingerprint is not { } expected) return;
        try
        {
            var current = host.Fingerprint(expected.ControlName, expected.ControlFrame);
            session.ReviewGate.InvalidateIfTargetChanged(current);
        }
        catch (UserIssue) { }
    }

    void StopReviewWatch()
    {
        watchedReviewId = null;
        reviewWatch?.Dispose();
        reviewWatch = null;
    }

    void QueueState()
    {
        if (disposed || stateQueued) return;
        stateQueued = true;
        loop.Post(SendState);
    }

    void SendState()
    {
        stateQueued = false;
        if (disposed) return;

        var assistants = session.Assistants;
        var activeReview = session.ReviewGate.ActiveRequest;
        var workerPayloads = new List<object>(assistants.Count);
        for (int i = 0; i < assistants.Count; i++)
        {
            var worker = assistants[i];
            bool isPrimary = i == 0;
            bool isSelected = session.Selected == worker || (session.Selected == null && isPrimary);
            bool listeningHere = session.Listening && session.Current == worker;
            bool asking = session.PendingWorker == worker && activeReview != null;

            object? replyObj = null;
            if (worker.Result is { } reply)
            {
                var style = reply.Style;
                replyObj = new
                {
                    text = reply.Text,
                    bold = style.Bold == true,
                    italic = style.Italic == true,
                    underline = style.Underline == true,
                    size = style.Size,
                    color = $"#{style.Ink:X6}",
                    background = $"#{style.Fill:X6}"
                };
            }

            object? flightObj = null;
            if (worker.Flight is { } flight)
            {
                double w = Math.Max(1, host.Screen.Bounds.Width);
                double h = Math.Max(1, host.Screen.Bounds.Height);
                double x = Math.Clamp(flight.Target.X / w, 0, 1);
                double y = Math.Clamp(flight.Target.Y / h, 0, 1);
                object? highlight = null;
                if (flight.Highlight is { } area)
                {
                    highlight = new
                    {
                        x,
                        y,
                        width = Math.Min(1 - x, area.Width / w),
                        height = Math.Min(1 - y, area.Height / h)
                    };
                }
                flightObj = new
                {
                    x,
                    y,
                    callout = flight.Callout ?? "",
                    click = flight.Click,
                    halo = flight.Halo,
                    highlight
                };
            }

            object? reviewObj = null;
            if (asking && activeReview != null)
            {
                var targetParts = new List<string>();
                if (!string.IsNullOrEmpty(activeReview.AppName)) targetParts.Add(activeReview.AppName);
                if (!string.IsNullOrEmpty(activeReview.TargetFingerprint?.ControlName))
                    targetParts.Add($"“{activeReview.TargetFingerprint.ControlName}”");
                reviewObj = new
                {
                    id = activeReview.Id.ToString(),
                    title = activeReview.Title,
                    summary = activeReview.Summary,
                    actionLabel = activeReview.ActionLabel,
                    category = activeReview.Category.DisplayName,
                    target = targetParts.Count > 0 ? string.Join(" · ", targetParts) : null,
                    scope = activeReview.Scope,
                    recipient = activeReview.Recipient,
                    proposedChange = activeReview.ProposedChange,
                    dataNote = activeReview.DataBoundary.LocalRetentionNote,
                    allowForApp = activeReview.Grant != null,
                    appGrantName = activeReview.Grant?.Name
                };
            }

            workerPayloads.Add(new
            {
                id = worker.Id.ToString(),
                primary = isPrimary,
                selected = isSelected,
                title = worker.Title,
                draft = worker.Draft,
                busy = worker.Running,
                listening = listeningHere,
                status = worker.Error ?? worker.Progress,
                hasError = worker.Error != null,
                reply = replyObj,
                flight = flightObj,
                review = reviewObj,
                usageResume = worker.Status == WorkerStatus.Paused && worker.UsageResume != null,
                canClose = !isPrimary && !worker.Running && !asking
            });
        }

        var models = new List<object>
        {
            new
            {
                id = "offline",
                title = Profile.Offline.Title,
                kind = Profile.Offline.Kind,
                selected = session.LaunchSettings == null && session.Settings == null
            }
        };
        foreach (var profile in session.Models.Profiles)
        {
            models.Add(new
            {
                id = profile.Id.ToString(),
                title = profile.Title,
                kind = profile.Kind,
                selected = session.LaunchSettings == null && session.Settings?.Id == profile.Id
            });
        }

        var approvals = session.Approvals.Apps
            .Select(grant => new { app = grant.App, name = grant.Name })
            .ToArray();

        object? heardObj = null;
        if (session.LastHeard is { } heard)
        {
            heardObj = new { text = heard.Words };
        }

        Shell.Send("state", new
        {
            visible,
            compact = session.Compact,
            status = session.Status,
            offline,
            listening = session.Listening,
            speaking = session.Speaking,
            synthesizing = session.Synthesizing,
            running = session.Running,
            modelTitle = session.ModelTitle,
            speakEnabled = session.Output.Enabled,
            pace = ActionPace.Current.RawValue,
            paces = ActionPace.AllCases.Select(p => new { value = p.RawValue, label = p.RawValue }).ToArray(),
            models,
            approvals,
            heard = heardObj,
            assistants = workerPayloads,
            wayland = Platform.Wayland,
            shortcut = LinuxPermissions.Shortcut
        });
    }

    void SendAnnotations()
    {
        var screen = new CGSize(Math.Max(1, host.Screen.Bounds.Width), Math.Max(1, host.Screen.Bounds.Height));
        var items = session.Annotations.Annotations.Select(item => new
        {
            id = item.Id.ToString(),
            type = item.Type.ToString().ToLowerInvariant(),
            stepNumber = item.StepNumber,
            title = item.Title,
            text = item.Text,
            sourceLabel = item.SourceLabel,
            shortcut = item.Shortcut,
            language = item.Language,
            style = new
            {
                color = $"#{item.Style.Ink:X6}",
                background = $"#{item.Style.Fill:X6}",
                bold = item.Style.Bold == true,
                italic = item.Style.Italic == true,
                size = item.Style.Size
            },
            arrowColor = item.ArrowColor,
            anchor = item.Anchor is { } anchor ? new
            {
                x = anchor.Point.X,
                y = anchor.Point.Y,
                stale = anchor.Status == AnchorStatus.Stale,
                rect = anchor.TargetRect is { } r ? new { x = r.X, y = r.Y, width = r.Width, height = r.Height } : null
            } : null,
            // Where the Windows app puts the card, in display pixels: beside its control, or where the person asked for it.
            frame = item.Anchor == null && item.Style.Placement == null ? null : Box(AnnotationLayout.CalloutFrame(item, screen)),
            checklist = item.Checklist.Select(c => new
            {
                id = c.Id.ToString(),
                title = c.Title,
                status = c.State switch
                {
                    ChecklistItem.Status.Verified => "verified",
                    ChecklistItem.Status.InProgress => "inProgress",
                    ChecklistItem.Status.Failed => "failed",
                    _ => "pending"
                },
                reason = c.State.FailureReason
            }).ToArray(),
            shapes = item.Shapes.Select(SerializeShape).ToArray()
        }).ToArray();
        Shell.Send("annotations", items);
    }

    static object Box(CGRect r) => new { x = r.X, y = r.Y, width = r.Width, height = r.Height };

    static object SerializeShape(AnnotationShape shape)
    {
        object geometry = shape.Shape switch
        {
            AnnotationShape.Geometry.Circle c => new { kind = "circle", cx = c.Center.X, cy = c.Center.Y, r = c.Radius },
            AnnotationShape.Geometry.Ellipse e => new { kind = "ellipse", x = e.Rect.X, y = e.Rect.Y, width = e.Rect.Width, height = e.Rect.Height },
            AnnotationShape.Geometry.Rectangle r => new { kind = "rectangle", x = r.Rect.X, y = r.Rect.Y, width = r.Rect.Width, height = r.Rect.Height, radius = r.CornerRadius },
            AnnotationShape.Geometry.Line l => new { kind = "line", x1 = l.From.X, y1 = l.From.Y, x2 = l.To.X, y2 = l.To.Y },
            AnnotationShape.Geometry.Arrow a => new { kind = "arrow", x1 = a.From.X, y1 = a.From.Y, x2 = a.To.X, y2 = a.To.Y, curved = a.Curved },
            AnnotationShape.Geometry.Polyline p => new { kind = "polyline", closed = p.Closed, points = p.Points.Select(pt => new[] { pt.X, pt.Y }).ToArray() },
            AnnotationShape.Geometry.Label lb => new { kind = "label", x = lb.At.X, y = lb.At.Y, text = lb.Text },
            _ => new { kind = "unknown" }
        };
        return new
        {
            geometry,
            stroke = $"#{shape.StrokeRGB:X6}",
            fill = shape.FillRGB is { } fill ? $"#{fill:X6}" : null,
            lineWidth = shape.LineWidth
        };
    }

    // Main bar operations matching Windows/Airglide.cs

    void Toggle(bool forward = false)
    {
        // On Wayland other windows can cover the bars. Then they come forward, as hiding them would also stop their work.
        if (visible && forward)
        {
            // Noted before the bars come forward, while the app the person was using still has the keyboard.
            Desktop.NoteForeground();
            Shell.Send("forward");
            Open(expand: true);
        }
        else if (visible) HideSession();
        else Open(expand: true);
    }

    void ToggleCommand()
    {
        if (!visible) Open(expand: false);
        if (session.Compact) Open(expand: true);
        else session.Fold();
    }

    void Open(bool expand = true, Worker? target = null)
    {
        Desktop.NoteForeground();
        visible = true;
        if (expand)
        {
            session.Select(target ?? session.Current);
            session.Expand();
        }
        QueueState();
    }

    void HideSession()
    {
        session.Fold();
        session.Stop();
        visible = false;
        QueueState();
    }

    void ResetSession()
    {
        session.Stop();
        QueueState();
    }

    void Submit(string text, bool spoken = false, Worker? worker = null)
    {
        if (worker != null) session.Select(worker);
        session.Submit(text, spoken);
    }

    Worker? FindWorker(string? id)
    {
        if (string.IsNullOrEmpty(id) || !Guid.TryParse(id, out var guid)) return null;
        return session.Assistants.FirstOrDefault(w => w.Id == guid);
    }

    // Permissions / First-Run Window (mirrors Windows/AccessSetup.cs)

    void OpenPermissions(bool firstRun = false)
    {
        permissionsFirstRun = firstRun || AccessSetup.NeedsSetup();
        if (permissions == null)
        {
            permissions = new PermissionsCoordinator();
            permissions.Changed += SendPermissions;
        }
        permissionsOpen = true;
        LinuxPermissions.Forget();
        permissions.Refresh();
        SendPermissions();
    }

    void SendPermissions()
    {
        if (!permissionsOpen || permissions == null) return;
        var snap = permissions.Snapshot;
        var kinds = new[]
        {
            PermissionKind.Microphone,
            PermissionKind.SpeechRecognition,
            PermissionKind.ScreenRecording,
            PermissionKind.Accessibility,
            PermissionKind.Shortcut
        };
        var rows = new List<object>(kinds.Length);
        foreach (var kind in kinds)
        {
            var status = snap.Status(kind);
            string label = kind == PermissionKind.SpeechRecognition ? "Speech files"
                : kind == PermissionKind.ScreenRecording ? "Screen capture"
                : kind == PermissionKind.Accessibility ? "Desktop control"
                : kind == PermissionKind.Shortcut ? "Ctrl+Alt+G"
                : "Microphone";
            string purpose = kind == PermissionKind.Microphone ? "for voice"
                : kind == PermissionKind.SpeechRecognition ? "turn speech into text on this computer"
                : kind == PermissionKind.ScreenRecording ? "lets a model see the screen"
                : kind == PermissionKind.Accessibility ? "clicks and typing in other apps"
                : "shows or hides Airglide from any app";
            string stateText = status.Grant.IsGranted
                ? (kind == PermissionKind.SpeechRecognition ? "✓ Installed" : "✓ On")
                : kind == PermissionKind.Microphone && !snap.InputDevice ? "No microphone found"
                : kind == PermissionKind.SpeechRecognition ? (LinuxPermissions.Installing ? "Installing…" : "Not installed")
                : kind == PermissionKind.Shortcut ? (Platform.Wayland ? "Set in desktop settings" : "In use by another app")
                : "Off";
            // A Wayland desktop keeps its shortcuts to itself, so the row opens the settings where one is added.
            bool waylandShortcut = Platform.Wayland && kind == PermissionKind.Shortcut;
            string actionLabel = kind == PermissionKind.Microphone ? "Sound settings"
                : waylandShortcut ? "Keyboard settings"
                : status.Grant.IsGranted ? ""
                : kind == PermissionKind.SpeechRecognition ? (LinuxPermissions.Installing ? "Installing…" : "Install")
                : status.NeedsRelaunch ? "Relaunch"
                : "Try again";
            rows.Add(new
            {
                kind = kind.RawValue,
                label,
                purpose,
                granted = status.Grant.IsGranted,
                state = stateText,
                hint = LinuxPermissions.Hint(kind, snap),
                actionLabel,
                opensSettings = kind == PermissionKind.Microphone || waylandShortcut,
                busy = kind == PermissionKind.SpeechRecognition && LinuxPermissions.Installing
            });
        }

        string modelNote = "A model adds new charts from a description, summaries and anything that has to see the screen. " +
            "Its key stays in your desktop keyring.";
        Shell.Send("permissions", new
        {
            title = FirstRun.Title,
            heading = FirstRun.Heading,
            subheading = FirstRun.Subheading,
            howTo = Platform.Wayland ? WaylandHowTo : FirstRun.HowTo,
            examples = FirstRun.Examples.Select(FirstRun.Line).ToArray(),
            sectionHeading = Platform.Wayland ? "What your Wayland desktop allows" : "What your Linux desktop allows",
            rows,
            modelHeading = session.Models.Active == null ? FirstRun.ModelHeading : "Model",
            modelNote = session.Models.Active == null ? modelNote : $"✓ Using {session.Models.Active.Title}. {modelNote}",
            hasModel = session.Models.Active != null,
            automatic = AccessSetup.Automatic(),
            status = permissions.StatusMessage,
            firstRun = permissionsFirstRun,
            again = Platform.Wayland ? "Open this again from the mark menu → Permissions." : "Open this again from the tray or mark menu → Permissions."
        });
    }

    void ClosePermissions(bool started)
    {
        if (!permissionsOpen) return;
        permissionsOpen = false;
        UserDefaults.Standard.Set(true, AccessSetup.CompletedKey);
        Shell.Send("permissions", null);
        if (permissionsFirstRun || !visible) Open(expand: started);
    }

    // Settings / Models Window (mirrors Windows/Settings.cs)

    void OpenSettings()
    {
        if (!settingsOpen)
        {
            setup = new ProfileSetupModel(session.Models, session.LaunchSettings);
            setup.Changed += SendSettings;
            settingsOpen = true;
        }
        SendSettings();
    }

    void SendSettings()
    {
        if (!settingsOpen || setup == null) return;
        var draft = setup.Draft;
        var permissionsCoord = permissions ?? new PermissionsCoordinator();
        permissionsCoord.Refresh();
        var warnings = setup.PermissionWarnings(permissionsCoord.Snapshot);

        string discoveryKind;
        string discoveryMessage = "";
        bool discoveryRetryable = false;
        string[] discoveryGaps = Array.Empty<string>();
        object[] candidates = Array.Empty<object>();
        object? recommendation = null;

        switch (setup.Discovery)
        {
            case DiscoveryState.Discovering:
                discoveryKind = "discovering";
                discoveryMessage = "Checking available models…";
                break;
            case DiscoveryState.Loaded loaded:
                discoveryKind = "loaded";
                discoveryMessage = loaded.Catalog.Summary;
                candidates = loaded.Catalog.Candidates.Select(c => new
                {
                    id = c.Id,
                    name = c.DisplayName,
                    vision = c.Capabilities.Vision.IsSupported,
                    selected = c.Id == draft.Model
                }).ToArray();
                if (loaded.Catalog.Recommendation is { } rec)
                {
                    recommendation = new
                    {
                        modelId = rec.ModelID,
                        screen = rec.ScreenContext,
                        actions = rec.AllowActions,
                        reason = rec.Reason
                    };
                }
                break;
            case DiscoveryState.Failed failed:
                discoveryKind = "failed";
                discoveryMessage = failed.Message;
                discoveryRetryable = failed.Retryable;
                discoveryGaps = failed.Gaps.ToArray();
                break;
            case DiscoveryState.Cancelled:
                discoveryKind = "cancelled";
                discoveryMessage = "Discovery cancelled.";
                break;
            default:
                discoveryKind = "idle";
                break;
        }

        string probeKind;
        string probeMessage = "";
        switch (setup.Probe)
        {
            case ProbeRunState.Probing:
                probeKind = "probing";
                probeMessage = "Testing model…";
                break;
            case ProbeRunState.Succeeded ok:
                probeKind = "succeeded";
                probeMessage = ok.Result.Message;
                break;
            case ProbeRunState.Failed fail:
                probeKind = "failed";
                probeMessage = fail.Message;
                break;
            case ProbeRunState.Cancelled:
                probeKind = "cancelled";
                probeMessage = "Test cancelled.";
                break;
            default:
                probeKind = "idle";
                break;
        }

        string keyStatus = setup.KeyStatusLabel
            .Replace("Credential Manager", "desktop keyring", StringComparison.Ordinal)
            .Replace("this PC", "this computer", StringComparison.Ordinal);

        Shell.Send("settings", new
        {
            profiles = setup.Library.Profiles.Select(p => new
            {
                id = p.Id.ToString(),
                title = p.Title,
                kind = p.Kind,
                active = setup.Library.Selected == p.Id,
                editing = draft.Id == p.Id
            }).ToArray(),
            isNew = setup.Original == null,
            isFresh = setup.IsFreshInstall,
            kinds = Profile.Kinds.Where(k => k != Profile.Demo).ToArray(),
            draft = new
            {
                id = draft.Id.ToString(),
                name = draft.Name,
                kind = draft.Kind,
                endpoint = draft.Endpoint,
                model = draft.Model,
                usesScreen = draft.UsesScreen,
                allowActions = draft.AllowActions,
                authHeader = draft.AuthHeader,
                bearer = draft.Bearer,
                template = draft.Template,
                responsePath = draft.ResponsePath
            },
            hasKey = setup.Key.Length > 0,
            removeKey = setup.Remove,
            canRemoveKey = setup.HasStoredKey,
            keyStatus,
            keyringMissing = Keyring.SessionOnly ? Keyring.Missing : null,
            manualExpanded = setup.ManualEntryExpanded,
            error = setup.Error,
            warnings,
            discovery = new
            {
                kind = discoveryKind,
                message = discoveryMessage,
                retryable = discoveryRetryable,
                gaps = discoveryGaps,
                candidates,
                recommendation
            },
            probe = new { kind = probeKind, message = probeMessage }
        });
    }

    void CloseSettings()
    {
        if (!settingsOpen) return;
        settingsOpen = false;
        if (setup != null)
        {
            setup.Changed -= SendSettings;
            setup.CancelAsyncWork();
            setup = null;
        }
        Shell.Send("settings", null);
        if (permissionsOpen) SendPermissions();
        QueueState();
    }

    void ApplySavedLibrary(Preferences updated)
    {
        session.Models.Profiles = new List<Profile>(updated.Profiles);
        session.Models.Selected = updated.Selected;
        session.ApplyModels();
    }

    // Voice Preferences Window (mirrors Windows/VoicePreferences.cs)

    void OpenVoice()
    {
        if (!voiceOpen)
        {
            voiceDraft = session.Output;
            voiceKey = "";
            voiceRemove = false;
            voiceError = "";
            voiceChoices = Array.Empty<Voice.Choice>();
            voiceOpen = true;
        }
        SendVoice();
    }

    void SendVoice()
    {
        if (!voiceOpen || voiceDraft == null) return;
        var s = voiceDraft;
        Shell.Send("voice", new
        {
            enabled = s.Enabled,
            mode = s.Mode.ToString(),
            modes = SpeechSelectionModes.AllCases.Select(m => new { id = m.ToString(), title = SpeechSelectionModes.Title(m) }).ToArray(),
            fallback = s.FallbackToLocalSpeech,
            removeKey = voiceRemove,
            hasStoredKey = Keyring.Has(SpeechSettings.Account),
            voiceId = s.VoiceID,
            voiceName = s.VoiceName,
            voices = voiceChoices.Select(v => new { id = v.Id, name = v.Name }).ToArray(),
            model = s.Model,
            models = VoiceModels.Select(m => new { id = m.Id, title = m.Title }).ToArray(),
            busy = voiceOp != null,
            error = voiceError
        });
    }

    void CancelVoiceOp()
    {
        voiceOp?.Cancel();
        voiceOp?.Dispose();
        voiceOp = null;
        SendVoice();
    }

    Voice VoiceClient()
    {
        string entered = voiceKey.Trim();
        return new Voice(entered.Length == 0 ? Keyring.Read(SpeechSettings.Account) : entered);
    }

    void RunVoiceOp(Func<Voice, CancellationToken, Task> work)
    {
        if (voiceDraft == null) return;
        voiceError = "";
        voiceDraft = voiceDraft.Normalized();
        voiceOp?.Cancel();
        voiceOp?.Dispose();
        var cts = new CancellationTokenSource();
        voiceOp = cts;
        SendVoice();
        _ = Run();
        async Task Run()
        {
            try
            {
                await work(VoiceClient(), cts.Token);
            }
            catch (Exception e)
            {
                if (!cts.IsCancellationRequested) voiceError = e.Message;
            }
            if (voiceOp == cts)
            {
                voiceOp = null;
                cts.Dispose();
                SendVoice();
            }
        }
    }

    void SaveVoice()
    {
        if (voiceDraft == null) return;
        try
        {
            string entered = voiceKey.Trim();
            var normalized = voiceDraft.Normalized();
            bool needsElevenLabs = !voiceRemove && (entered.Length > 0 || (normalized.Enabled && !normalized.FallbackToLocalSpeech));
            if (needsElevenLabs) VoiceClient().SpeechRequest("Test", normalized).Dispose();
            if (voiceRemove || entered.Length > 0) Keyring.Write(voiceRemove ? "" : entered, SpeechSettings.Account);
            session.Narration.Stop();
            session.SetOutput(normalized);
            CloseVoice();
        }
        catch (Exception e)
        {
            voiceError = e.Message;
            SendVoice();
        }
    }

    void CloseVoice()
    {
        if (!voiceOpen) return;
        voiceOpen = false;
        voiceOp?.Cancel();
        voiceOp?.Dispose();
        voiceOp = null;
        voiceDraft = null;
        voiceKey = "";
        voiceError = "";
        Shell.Send("voice", null);
        QueueState();
    }

    // Rules & Memory Window (mirrors Windows/RulesView.cs)

    void OpenRules()
    {
        rulesOpen = true;
        SendRules();
    }

    void OnRulesChanged()
    {
        if (rulesOpen) SendRules();
        QueueState();
    }

    void SendRules()
    {
        if (!rulesOpen) return;
        var store = session.RuleStore;
        var conflicts = RuleConflictDetector.Detect(store.Rules);
        var rulesList = store.Rules.Select(rule =>
        {
            string triggerKind;
            string triggerDetail = "";
            string? soundCue = null;
            switch (rule.Trigger)
            {
                case RuleTrigger.Phrase phrase:
                    triggerKind = "phrase";
                    triggerDetail = phrase.Text;
                    break;
                case RuleTrigger.Application app:
                    triggerKind = "app";
                    triggerDetail = app.Name;
                    break;
                case RuleTrigger.Sound sound:
                    triggerKind = "sound";
                    soundCue = sound.Cue.RawValue;
                    break;
                default:
                    triggerKind = "instruction";
                    break;
            }
            int markerChoice = rule.SpeechCondition switch
            {
                SpeechMarkerCondition.FillerOrFalseStart => 1,
                SpeechMarkerCondition.FillerWords => 2,
                SpeechMarkerCondition.FalseStarts => 3,
                _ => 0
            };
            string markerAnchor = rule.MarkerPlacement switch
            {
                MarkerPlacement.AboveSpeaker above => above.Speaker,
                MarkerPlacement.AboveTile above => above.Tile,
                MarkerPlacement.Custom custom => custom.Name,
                MarkerPlacement.TopOverlay => "top",
                _ => "my head"
            };
            return new
            {
                id = rule.Id.ToString(),
                summary = rule.Summary,
                task = rule.Task,
                enabled = rule.Enabled,
                scope = rule.Scope is RuleScope.Session ? "session" : "durable",
                isSpeechMarker = rule.IsSpeechMarker,
                triggerKind,
                triggerDetail,
                soundCue,
                markerChoice,
                markerAnchor
            };
        }).ToArray();

        var memories = store.Memory.Items.Select(item => new
        {
            id = item.Id.ToString(),
            kind = item.Kind.ToString(),
            key = item.Key,
            value = item.Value,
            taskId = item.TaskID
        }).ToArray();

        var markerCounts = store.Markers.History
            .GroupBy(hit => hit.RuleLabel)
            .Select(group => new { label = group.Key, count = group.Count() })
            .ToArray();

        Shell.Send("rules", new
        {
            rules = rulesList,
            conflicts = conflicts.Select(c => c.Reason).ToArray(),
            memories,
            markerCounts,
            soundCues = SoundCue.AllCases.Select(c => new { id = c.RawValue, label = $"I {c.Name}" }).ToArray()
        });
    }

    void CloseRules()
    {
        if (!rulesOpen) return;
        rulesOpen = false;
        Shell.Send("rules", null);
    }

    // Command dispatch from GTK shell

    public void Handle(JsonObject packet)
    {
        string cmd = packet["cmd"]?.GetValue<string>() ?? "";
        var data = packet["data"] as JsonObject;
        try
        {
            Dispatch(cmd, data);
        }
        catch (Exception e)
        {
            Log.Write(e);
            if (e is UserIssue issue)
            {
                session.Status = issue.Message;
                QueueState();
            }
        }
    }

    void Dispatch(string cmd, JsonObject? data)
    {
        switch (cmd)
        {
            case "start":
                if (data?["displays"] is JsonArray initialDisplays) ApplyDisplays(initialDisplays);
                StartWatchers();
                Launch(
                    demo: data?["demo"]?.GetValue<bool>() == true,
                    skipWelcome: data?["skipWelcome"]?.GetValue<bool>() == true);
                break;

            case "displays":
                if (data?["displays"] is JsonArray list) ApplyDisplays(list);
                break;

            case "toggle": Toggle(forward: data?["forward"]?.GetValue<bool>() == true); break;
            case "toggle-command": ToggleCommand(); break;
            case "open": Open(expand: data?["expand"]?.GetValue<bool>() ?? true, target: FindWorker(Str(data, "id"))); break;
            case "hide": HideSession(); break;
            case "quit":
                Shell.Send("quit");
                Dispose();
                loop.Quit();
                break;

            case "click-mark":
            {
                var worker = FindWorker(Str(data, "id")) ?? session.Current;
                session.KeepOpen(worker);
                if (!session.Compact && session.Selected == worker) session.Fold();
                else Open(expand: true, target: worker);
                break;
            }
            case "select":
                if (FindWorker(Str(data, "id")) is { } sel) { session.Select(sel); QueueState(); }
                break;
            case "draft":
                if (FindWorker(Str(data, "id")) is { } dw) dw.Draft = Str(data, "text") ?? "";
                break;
            case "submit":
                Submit(Str(data, "text") ?? "", data?["spoken"]?.GetValue<bool>() == true, FindWorker(Str(data, "id")));
                break;
            case "fold": session.Fold(); break;
            case "stop":
            {
                var worker = FindWorker(Str(data, "id")) ?? session.Current;
                bool isPrimary = session.Assistants.Count > 0 && session.Assistants[0] == worker;
                if (worker.Running) session.CancelTask(worker);
                else if (session.Listening && session.Current == worker) session.StopVoice();
                else if (!isPrimary) session.Remove(worker);
                else
                {
                    session.DismissReply(worker);
                    worker.Error = null;
                    worker.Progress = "";
                    session.LastHeard = null;
                    session.Status = "";
                }
                QueueState();
                break;
            }
            case "stop-all": ResetSession(); break;
            case "close-worker":
                if (FindWorker(Str(data, "id")) is { } rem) session.Remove(rem);
                break;
            case "dismiss-reply":
                session.DismissReply(FindWorker(Str(data, "id")) ?? session.Current);
                break;
            case "hover":
                if (FindWorker(Str(data, "id")) is { } hw)
                {
                    bool over = data?["over"]?.GetValue<bool>() == true;
                    // Wayland says nothing when another app comes to the front. The one in front as the pointer
                    // reaches a bar is the one the person was using, before the bar takes the keyboard.
                    if (over && Platform.Wayland) Desktop.NoteForeground();
                    hovered[hw.Id] = over;
                    session.Hover(hw, over);
                }
                break;
            case "mic": session.ToggleMic(); break;
            case "toggle-voice": session.ToggleOutput(); break;
            case "switch-model":
            {
                string? id = Str(data, "id");
                if (string.IsNullOrEmpty(id) || id == "offline") session.SwitchModel(null);
                else if (Guid.TryParse(id, out var gid) && session.Models.Profiles.FirstOrDefault(p => p.Id == gid) is { } found)
                    session.SwitchModel(found);
                if (!visible) Open(expand: true);
                break;
            }
            case "pace":
                if (ActionPace.FromRawValue(Str(data, "value")) is { } pace)
                {
                    ActionPace.Current = pace;
                    QueueState();
                }
                break;
            case "revoke-app":
                if (Str(data, "app") is { Length: > 0 } app) session.Approvals.Revoke(app);
                break;
            case "demo":
                Open(expand: false);
                Submit("/demo");
                break;
            case "resume-usage":
                if (FindWorker(Str(data, "id")) is { } uw)
                {
                    bool withVoice = data?["voice"]?.GetValue<bool>() == true;
                    session.ResumeUsage(uw, withVoice ? UsageRecoveryAction.ResumeVoice : UsageRecoveryAction.ContinueWork);
                }
                break;
            case "clear-heard": session.LastHeard = null; break;
            case "note-foreground": Desktop.NoteForeground(); break;

            // Review panel
            case "review-approve": session.Approve(); break;
            case "review-approve-app": session.ApproveForApp(); break;
            case "review-decline":
                if (session.ReviewGate.ActiveRequest is { } dec)
                    session.ReviewGate.Resolve(dec.Id, new ReviewResolutionInput.Deny());
                break;
            case "review-cancel": session.DenyReview(); break;

            // Coaching overlay
            case "annotation-dismiss":
                if (Guid.TryParse(Str(data, "id"), out var aid)) session.Annotations.Dismiss(aid);
                break;
            case "annotation-clear": session.Annotations.DismissAll(); break;

            // Permissions window
            case "open-permissions": OpenPermissions(firstRun: false); break;
            case "permissions-refresh":
                LinuxPermissions.Forget();
                permissions?.Refresh();
                SendPermissions();
                break;
            case "permissions-request":
                if (permissions != null && PermissionKind.AllCases.FirstOrDefault(k => k.RawValue == Str(data, "kind")) is { } pk)
                {
                    _ = RequestPermission(pk);
                }
                break;
            case "permissions-settings":
                if (permissions != null && PermissionKind.AllCases.FirstOrDefault(k => k.RawValue == Str(data, "kind")) is { } sk)
                {
                    if (Platform.Wayland && sk == PermissionKind.Shortcut) _ = Shell.Ask("settings", "keyboard");
                    else permissions.OpenSettings(sk);
                }
                break;
            case "permissions-relaunch": permissions?.RelaunchApp(); break;
            case "permissions-automatic":
                UserDefaults.Standard.Set(data?["value"]?.GetValue<bool>() == true, AccessSetup.AutomaticKey);
                SendPermissions();
                break;
            case "permissions-finish":
                ClosePermissions(data?["started"]?.GetValue<bool>() == true);
                break;

            // Settings window
            case "open-settings": OpenSettings(); break;
            case "settings-select":
                if (setup != null && Guid.TryParse(Str(data, "id"), out var pid) &&
                    setup.Library.Profiles.FirstOrDefault(p => p.Id == pid) is { } chosen)
                    setup.SelectProfile(chosen);
                break;
            case "settings-new": setup?.BeginNewProfile(); break;
            case "settings-provider":
                if (setup != null && Str(data, "kind") is { Length: > 0 } provider)
                    setup.SelectProvider(provider);
                break;
            case "settings-edit": ApplySettingsEdit(data); break;
            case "settings-candidate":
                if (setup != null && Str(data, "id") is { } cid &&
                    setup.DiscoveredCandidates.FirstOrDefault(c => c.Id == cid) is { } cand)
                    setup.SelectCandidate(cand);
                break;
            case "settings-recommend":
                if (setup?.LoadedCatalog?.Recommendation is { } rec) setup.ApplyRecommendation(rec);
                break;
            case "settings-discover": setup?.StartDiscovery(); break;
            case "settings-probe": setup?.StartProbe(); break;
            case "settings-cancel-async": setup?.CancelAsyncWork(); break;
            case "settings-save":
                if (setup != null)
                {
                    try
                    {
                        var updated = setup.Save();
                        ApplySavedLibrary(updated);
                        CloseSettings();
                    }
                    catch (Exception e)
                    {
                        setup.Error = ProfileSetupModel.Sanitize(e.Message, setup.Key);
                        SendSettings();
                    }
                }
                break;
            case "settings-delete":
                if (setup != null)
                {
                    try
                    {
                        if (setup.Delete() is { } updated)
                        {
                            ApplySavedLibrary(updated);
                            if (updated.Active != null) setup.SelectProfile(updated.Active);
                            else setup.BeginNewProfile();
                        }
                    }
                    catch (Exception e)
                    {
                        setup.Error = e.Message;
                        SendSettings();
                    }
                }
                break;
            case "settings-close": CloseSettings(); break;

            // Voice preferences window
            case "open-voice": OpenVoice(); break;
            case "voice-edit": ApplyVoiceEdit(data); break;
            case "voice-load":
                RunVoiceOp(async (client, token) =>
                {
                    voiceChoices = await client.Voices(token);
                    if (voiceChoices.Count == 0) voiceError = "No voices found. Enter a voice ID.";
                    else if (voiceDraft != null && voiceChoices.FirstOrDefault(v => v.Id == voiceDraft.VoiceID) is { } match)
                        voiceDraft = voiceDraft with { VoiceName = match.Name };
                });
                break;
            case "voice-preview":
                RunVoiceOp(async (client, token) =>
                {
                    byte[] audio = await client.Audio("Hello, this is Airglide. I’m ready when you are.", voiceDraft!, token);
                    await new SystemAudioPlayer().Play(audio, _ => { }, token);
                });
                break;
            case "voice-cancel-op": CancelVoiceOp(); break;
            case "voice-save": SaveVoice(); break;
            case "voice-close": CloseVoice(); break;

            // Rules window
            case "open-rules": OpenRules(); break;
            case "rule-save": SaveRule(data); break;
            case "rule-toggle":
                if (Guid.TryParse(Str(data, "id"), out var rid) &&
                    session.RuleStore.Rules.FirstOrDefault(r => r.Id == rid) is { } toggleRule)
                {
                    bool enabled = data?["enabled"]?.GetValue<bool>() == true;
                    session.RuleStore.Markers.SetEnabled(enabled, toggleRule.Id);
                    session.SaveRule(toggleRule with { Enabled = enabled });
                }
                break;
            case "rule-delete":
                if (Guid.TryParse(Str(data, "id"), out var delId) &&
                    session.RuleStore.Rules.FirstOrDefault(r => r.Id == delId) is { } delRule)
                {
                    session.RuleStore.Markers.Remove(delRule.Id);
                    session.RemoveRule(delRule);
                }
                break;
            case "memory-reset":
                session.RuleStore.Memory.ResetMemory();
                session.RuleStore.Markers.ResetCounts();
                break;
            case "rules-close": CloseRules(); break;

            // Side desk & Movie desk
            case "side-closed":
                if (Guid.TryParse(Str(data, "id"), out var sid)) SideDesk.Closed(sid);
                break;
            case "movie-closed":
                if (Str(data, "id") is { } mcid) MovieDesk.Find(mcid)?.ClosedByPerson();
                break;
            case "movie-placed":
                if (Str(data, "id") is { } mpid && data?["controls"] is JsonObject ctrls)
                    MovieDesk.Find(mpid)?.Placed(ctrls);
                break;
            case "movie-edit": HandleMovieEdit(data); break;
        }
    }

    async Task RequestPermission(PermissionKind kind)
    {
        if (permissions == null) return;
        var task = permissions.Request(kind);
        SendPermissions();
        await task;
        SendPermissions();
    }

    void ApplyDisplays(JsonArray list)
    {
        var descriptors = new List<DisplayDescriptor>();
        foreach (var node in list)
        {
            if (node is not JsonObject obj) continue;
            uint id = (uint)(obj["id"]?.GetValue<int>() ?? (descriptors.Count + 1));
            var bounds = ReadRect(obj["bounds"] as JsonObject);
            var frame = obj["frame"] is JsonObject f ? ReadRect(f) : bounds;
            bool primary = obj["primary"]?.GetValue<bool>() == true;
            double scale = obj["scale"]?.GetValue<double>() ?? 1.0;
            string name = obj["name"]?.GetValue<string>() ?? $"Display {id}";
            descriptors.Add(new DisplayDescriptor(id, bounds, frame, frame, isMain: primary, name: name, scale: scale));
        }
        if (descriptors.Count == 0) return;
        Platform.Displays = new DisplayTopology(descriptors);
        var main = Platform.Main;
        host.Screen = main;
        session.Display = main.Desktop;
        foreach (var worker in session.Workers)
        {
            if (worker.Side is { } side && Platform.Displays.Descriptor(side.Display.Id)?.Bounds != side.Display.Bounds)
                side.Close();
        }
        QueueState();
    }

    static CGRect ReadRect(JsonObject? obj) =>
        obj == null ? new CGRect(0, 0, 1280, 800)
            : new CGRect(
                obj["x"]?.GetValue<double>() ?? 0,
                obj["y"]?.GetValue<double>() ?? 0,
                Math.Max(1, obj["width"]?.GetValue<double>() ?? 1280),
                Math.Max(1, obj["height"]?.GetValue<double>() ?? 800));

    void ApplySettingsEdit(JsonObject? data)
    {
        if (setup == null || data == null) return;
        var d = setup.Draft;
        bool endpointChanged = false;
        if (data.ContainsKey("name")) d = d with { Name = Str(data, "name") ?? "" };
        if (data.ContainsKey("endpoint"))
        {
            string next = Str(data, "endpoint") ?? "";
            if (next != d.Endpoint) { d = d with { Endpoint = next }; endpointChanged = true; }
        }
        if (data.ContainsKey("model")) d = d with { Model = Str(data, "model") ?? "" };
        if (data.ContainsKey("usesScreen")) d = d with { ScreenContext = data["usesScreen"]?.GetValue<bool>() == true };
        if (data.ContainsKey("allowActions")) d = d with { AllowActions = data["allowActions"]?.GetValue<bool>() == true };
        if (data.ContainsKey("authHeader")) d = d with { AuthHeader = Str(data, "authHeader") ?? "" };
        if (data.ContainsKey("bearer")) d = d with { Bearer = data["bearer"]?.GetValue<bool>() == true };
        if (data.ContainsKey("template")) d = d with { Template = Str(data, "template") ?? "" };
        if (data.ContainsKey("responsePath")) d = d with { ResponsePath = Str(data, "responsePath") ?? "" };
        setup.Draft = d;
        if (endpointChanged) setup.EndpointChanged();
        if (data.ContainsKey("key"))
        {
            setup.Key = Str(data, "key") ?? "";
            setup.CredentialsChanged();
        }
        if (data.ContainsKey("remove")) setup.Remove = data["remove"]?.GetValue<bool>() == true;
        if (data.ContainsKey("manual")) setup.ManualEntryExpanded = data["manual"]?.GetValue<bool>() == true;
    }

    void ApplyVoiceEdit(JsonObject? data)
    {
        if (voiceDraft == null || data == null) return;
        var s = voiceDraft;
        if (data.ContainsKey("enabled")) s = s with { Enabled = data["enabled"]?.GetValue<bool>() == true };
        if (data.ContainsKey("fallback"))
        {
            s = s with { FallbackToLocalSpeech = data["fallback"]?.GetValue<bool>() == true };
            if (voiceRemove && !s.FallbackToLocalSpeech) s = s with { Enabled = false };
        }
        if (data.ContainsKey("mode") && Enum.TryParse<SpeechSelectionMode>(Str(data, "mode"), out var mode))
            s = s with { Mode = mode };
        if (data.ContainsKey("key"))
        {
            voiceKey = Str(data, "key") ?? "";
            voiceChoices = Array.Empty<Voice.Choice>();
        }
        if (data.ContainsKey("remove"))
        {
            voiceRemove = data["remove"]?.GetValue<bool>() == true;
            if (voiceRemove && !s.FallbackToLocalSpeech) s = s with { Enabled = false };
        }
        if (data.ContainsKey("voiceId"))
        {
            string vid = Str(data, "voiceId") ?? "";
            string vname = voiceChoices.FirstOrDefault(v => v.Id == vid)?.Name ?? s.VoiceName;
            s = s with { VoiceID = vid, VoiceName = vname };
        }
        if (data.ContainsKey("model")) s = s with { Model = Str(data, "model") ?? s.Model };
        voiceDraft = s;
        SendVoice();
    }

    void SaveRule(JsonObject? data)
    {
        if (data == null) return;
        string triggerKind = Str(data, "triggerKind") ?? "instruction";
        string detail = Str(data, "triggerDetail") ?? "";
        RuleTrigger trigger = triggerKind switch
        {
            "phrase" => new RuleTrigger.Phrase(detail),
            "app" => new RuleTrigger.Application(detail),
            "sound" when SoundCue.FromRawValue(Str(data, "soundCue")) is { } cue => new RuleTrigger.Sound(cue),
            _ => new RuleTrigger.Instruction()
        };
        RuleScope scope = Str(data, "scope") == "session" ? new RuleScope.Session() : new RuleScope.Durable();
        string task = (Str(data, "task") ?? "").Trim();
        int markerChoice = data["markerChoice"]?.GetValue<int>() ?? 0;
        string anchor = (Str(data, "markerAnchor") ?? "my head").Trim();

        Rule? existing = Guid.TryParse(Str(data, "id"), out var gid)
            ? session.RuleStore.Rules.FirstOrDefault(r => r.Id == gid)
            : null;
        Rule rule = existing != null
            ? existing with { Trigger = trigger, Scope = scope, Task = task }
            : new Rule(trigger, task, scope: scope);

        if (trigger is RuleTrigger.Instruction && markerChoice > 0)
        {
            SpeechMarkerCondition condition = markerChoice switch
            {
                1 => new SpeechMarkerCondition.FillerOrFalseStart(),
                2 => new SpeechMarkerCondition.FillerWords(),
                _ => new SpeechMarkerCondition.FalseStarts()
            };
            MarkerPlacement placement = anchor.Length == 0
                ? new MarkerPlacement.TopOverlay()
                : anchor.Contains("tile", StringComparison.OrdinalIgnoreCase)
                    ? new MarkerPlacement.AboveTile(anchor)
                    : new MarkerPlacement.AboveSpeaker(anchor);
            rule = rule with { SpeechCondition = condition, MarkerPlacement = placement };
            if (rule.Task.Length == 0)
                rule = rule with { Task = $"Mark {condition.Label.ToLowerInvariant()} ({placement.Label})" };
            if (SpeechMarkerRule.From(rule) is { } markerRule) session.RuleStore.Markers.AddRule(markerRule);
        }
        else
        {
            rule = rule with { SpeechCondition = null, MarkerPlacement = null };
        }
        if (rule.Task.Length == 0) return;
        session.SaveRule(rule);
    }

    void HandleMovieEdit(JsonObject? data)
    {
        if (data == null || Str(data, "id") is not { } id || MovieDesk.Find(id) is not { } desk) return;
        string action = Str(data, "action") ?? "";
        var studio = desk.Studio;
        if (action == "reveal")
        {
            if (studio.Exported != null) FileReveal.Select(studio.Exported);
            return;
        }
        if (action == "cancelExport")
        {
            studio.CancelExport();
            return;
        }
        Edit? edit = action switch
        {
            "play" => Edit.Play,
            "undo" => Edit.Undo,
            "cut" => Edit.Cut,
            "open" => Edit.Open,
            "export" => new Edit("export", Title: Str(data, "title") ?? (studio.Title.Length > 0 ? studio.Title : "Sequence")),
            "seek" => new Edit("seek", Amount: data["amount"]?.GetValue<double>() ?? 0),
            "adjust" when Str(data, "control") is { } ctrl && Adjustments.Named(ctrl) is { } adj =>
                new Edit(Adjustments.RawValue(adj), Amount: data["value"]?.GetValue<double>() ?? 0, Relative: false),
            _ => null
        };
        if (edit == null) return;
        _ = RunEdit();
        async Task RunEdit()
        {
            try { await studio.Perform(edit, desk.Display); }
            catch (Exception e) { session.Status = e.Message; QueueState(); }
        }
    }

    static string? Str(JsonObject? obj, string key) => obj?[key]?.GetValue<string>();

    public void Dispose()
    {
        if (disposed) return;
        disposed = true;
        StopReviewWatch();
        voiceOp?.Cancel();
        voiceOp?.Dispose();
        setup?.CancelAsyncWork();
        session.Stop();
        escape?.Dispose();
        connectivity?.Dispose();
        network?.Dispose();
        Agent.Stop();
    }
}
