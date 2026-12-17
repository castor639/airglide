using System.Text.Json.Serialization;

namespace Airglide;

/// Something the person has to switch on before Airglide may act. This is not a review.
[JsonConverter(typeof(Converter))]
sealed class ConsentRequirement
{
    public static readonly ConsentRequirement Accessibility =
        new("accessibility", "Enable Desktop Control in Airglide → Permissions.");
    public static readonly ConsentRequirement ScreenRecording =
        new("screenRecording", "Enable Screen Capture in Airglide → Permissions.");
    public static readonly ConsentRequirement Microphone =
        new("microphone", "Enable Microphone in Airglide → Permissions.");
    public static readonly ConsentRequirement SpeechRecognition =
        new("speechRecognition", "Enable Speech Recognition in Airglide → Permissions.");
    public static readonly ConsentRequirement InAppActionsDisabled =
        new("inAppActionsDisabled", "Enable desktop actions in Manage Models before running input.");
    public static readonly ConsentRequirement InAppScreenContextDisabled =
        new("inAppScreenContextDisabled", "Enable screen context in Manage Models to inspect the display.");
    public static readonly IReadOnlyList<ConsentRequirement> AllCases = new[]
        { Accessibility, ScreenRecording, Microphone, SpeechRecognition, InAppActionsDisabled, InAppScreenContextDisabled };

    public string RawValue { get; }
    public string Guidance { get; }
    ConsentRequirement(string rawValue, string guidance) { RawValue = rawValue; Guidance = guidance; }
    public override string ToString() => RawValue;

    internal sealed class Converter : JsonConverter<ConsentRequirement>
    {
        public override ConsentRequirement Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        {
            string? text = reader.GetString();
            return AllCases.FirstOrDefault(c => c.RawValue == text) ?? throw new JsonException("Unknown consent requirement.");
        }
        public override void Write(Utf8JsonWriter writer, ConsentRequirement value, JsonSerializerOptions options) =>
            writer.WriteStringValue(value.RawValue);
    }
}

enum BlockReason
{
    DraftOnlyLimit,
    PrivateHistoryRestricted,
    DisallowedIrreversibleAction,
    AmbiguousTarget,
    TargetChanged
}

[JsonConverter(typeof(Converter))]
sealed class ConsequenceCategory
{
    public static readonly ConsequenceCategory OutboundSend = new("outboundSend", true, "Outbound message or post");
    public static readonly ConsequenceCategory PermanentDeletion = new("permanentDeletion", true, "Permanent deletion");
    public static readonly ConsequenceCategory FinancialTransaction = new("financialTransaction", true, "Purchase or payment");
    public static readonly ConsequenceCategory SettingOrPermissionChange =
        new("settingOrPermissionChange", true, "Setting or permission change");
    public static readonly ConsequenceCategory HistoryDisclosure = new("historyDisclosure", true, "Task history disclosure");
    public static readonly ConsequenceCategory SystemOrExportEffect = new("systemOrExportEffect", false, "File or app action");
    public static readonly ConsequenceCategory StandardInput = new("standardInput", false, "Desktop input");
    public static readonly IReadOnlyList<ConsequenceCategory> AllCases = new[]
    {
        OutboundSend, PermanentDeletion, FinancialTransaction, SettingOrPermissionChange,
        HistoryDisclosure, SystemOrExportEffect, StandardInput
    };

    public string RawValue { get; }
    public bool AlwaysRequiresReview { get; }
    public string DisplayName { get; }
    ConsequenceCategory(string rawValue, bool alwaysRequiresReview, string displayName)
    {
        RawValue = rawValue;
        AlwaysRequiresReview = alwaysRequiresReview;
        DisplayName = displayName;
    }
    public override string ToString() => RawValue;

    internal sealed class Converter : JsonConverter<ConsequenceCategory>
    {
        public override ConsequenceCategory Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        {
            string? text = reader.GetString();
            return AllCases.FirstOrDefault(c => c.RawValue == text) ?? throw new JsonException("Unknown consequence category.");
        }
        public override void Write(Utf8JsonWriter writer, ConsequenceCategory value, JsonSerializerOptions options) =>
            writer.WriteStringValue(value.RawValue);
    }
}

/// Identifies what an approval was given for: the process, its app, the window and the control.
/// AppBundle carries the app's process name or path, WindowID the window handle.
sealed record TargetFingerprint(int Pid, string? AppBundle = null, long? WindowID = null,
    string? ControlName = null, [property: JsonConverter(typeof(TargetFingerprint.FrameConverter))] CGRect? ControlFrame = null)
{
    // A frame travels as x, y, width and height.
    internal sealed class FrameConverter : JsonConverter<CGRect>
    {
        public override CGRect Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
        {
            double[] parts = JsonSerializer.Deserialize<double[]>(ref reader, options) ?? Array.Empty<double>();
            if (parts.Length != 4) throw new JsonException("A frame needs four numbers.");
            return new CGRect(parts[0], parts[1], parts[2], parts[3]);
        }
        public override void Write(Utf8JsonWriter writer, CGRect value, JsonSerializerOptions options)
        {
            writer.WriteStartArray();
            foreach (double part in new[] { value.X, value.Y, value.Width, value.Height }) writer.WriteNumberValue(part);
            writer.WriteEndArray();
        }
    }

    /// Parts that either side does not know are not compared.
    public bool Matches(TargetFingerprint current)
    {
        if (Pid != current.Pid) return false;
        if (AppBundle != null && current.AppBundle != null && AppBundle != current.AppBundle) return false;
        if (WindowID != null && current.WindowID != null && WindowID != current.WindowID) return false;
        if (ControlName != null && current.ControlName != null &&
            !string.Equals(ControlName, current.ControlName, StringComparison.OrdinalIgnoreCase)) return false;
        if (ControlFrame != null && current.ControlFrame != null && ControlFrame != current.ControlFrame) return false;
        return true;
    }
}

sealed record DataBoundaryNotice(string Label, bool IsTransientBanner, bool HasActionableChoice,
    bool EstablishesConsent, bool EstablishesDataRetention, string LocalRetentionNote)
{
    public static DataBoundaryNotice TransientShield(string label = "Safety check", string provider = ReviewPolicy.Demo) =>
        new(label, true, false, false, false, RetentionSummary(provider));

    public static DataBoundaryNotice ActionableReview(string label = "Review required", string provider = ReviewPolicy.Demo) =>
        new(label, false, true, false, false, RetentionSummary(provider));

    public static DataBoundaryNotice Blocked(string label = "Blocked by review policy", string provider = ReviewPolicy.Demo) =>
        new(label, false, false, false, false, RetentionSummary(provider));

    /// The data line of a step the offline grammar planned from the person's own words while a model is chosen.
    public const string NothingSent = "This step sends nothing to a model.";

    /// The same notice with the data line that is true for a step: only a step a model chose involves its provider.
    public DataBoundaryNotice For(Chooser chooser, string provider) =>
        chooser == Chooser.Model || provider is null or "" or ReviewPolicy.Demo ? this : this with { LocalRetentionNote = NothingSent };

    static string RetentionSummary(string provider) => provider switch
    {
        null or "" or ReviewPolicy.Demo =>
            "Offline mode: no screen or audio data is sent to an external provider.",
        Profile.Tools or Profile.Custom =>
            "Airglide keeps screenshots and audio in memory for the active request; configured endpoint retention follows that server's policy.",
        _ => $"Airglide does not retain audio or screen captures after the request; requests sent to {provider} follow your provider account's data policy."
    };
}

[JsonPolymorphic(TypeDiscriminatorPropertyName = "option")]
[JsonDerivedType(typeof(ApproveOnce), "approveOnce")]
[JsonDerivedType(typeof(Dismiss), "dismiss")]
[JsonDerivedType(typeof(UseNarrowerScope), "useNarrowerScope")]
[JsonDerivedType(typeof(AllowForApp), "allowForApp")]
abstract record ReviewOption
{
    public sealed record ApproveOnce : ReviewOption;
    public sealed record Dismiss : ReviewOption;
    public sealed record UseNarrowerScope(string Label) : ReviewOption;
    /// Allows the same kind of action in the same app until Airglide quits.
    public sealed record AllowForApp : ReviewOption;

    [JsonIgnore] public string Title => this switch
    {
        ApproveOnce => "Approve once",
        Dismiss => "Dismiss",
        UseNarrowerScope narrower => narrower.Label,
        AllowForApp => "Allow for this app until I quit",
        _ => ""
    };
}

sealed record ReviewRequest(
    ConsequenceCategory Category,
    string Title,
    string Summary,
    string ActionLabel,
    DataBoundaryNotice DataBoundary,
    string? Recipient = null,
    string? ProposedChange = null,
    string? AppName = null,
    IReadOnlyList<ReviewOption>? Options = null,
    string? ShortcutHint = null,
    bool RequiresExplicitAffirmation = true,
    TargetFingerprint? TargetFingerprint = null)
{
    public Guid Id { get; init; } = Guid.NewGuid();
    public IReadOnlyList<ReviewOption> Options { get; init; } =
        Options ?? new ReviewOption[] { new ReviewOption.ApproveOnce(), new ReviewOption.Dismiss() };
    /// One line on what the choice covers, or why it asks every time.
    public string? Scope { get; init; }
    /// What "Allow for this app until I quit" allows, when the review offers it.
    public AppGrant? Grant { get; init; }
    /// The app whose next steps of this request an approval also covers.
    public string? Covers { get; init; }

    public bool Equals(ReviewRequest? other) =>
        other != null && Id == other.Id && Category == other.Category && Title == other.Title &&
        Summary == other.Summary && ActionLabel == other.ActionLabel && DataBoundary == other.DataBoundary &&
        Recipient == other.Recipient && ProposedChange == other.ProposedChange && AppName == other.AppName &&
        Options.SequenceEqual(other.Options) && ShortcutHint == other.ShortcutHint &&
        RequiresExplicitAffirmation == other.RequiresExplicitAffirmation && TargetFingerprint == other.TargetFingerprint &&
        Scope == other.Scope && Grant == other.Grant && Covers == other.Covers;

    public override int GetHashCode() => HashCode.Combine(Id, Category, Title, Summary, ActionLabel);
}

abstract record ReviewDecision
{
    public sealed record Allow(DataBoundaryNotice? Notice) : ReviewDecision;
    public sealed record RequireReview(ReviewRequest Request) : ReviewDecision;
    public sealed record Block(BlockReason Reason, string Message, string? NarrowerOption, DataBoundaryNotice Notice)
        : ReviewDecision;
    public sealed record MissingConsent(ConsentRequirement Requirement, string Message) : ReviewDecision;

    public ExecutionOutcome? Outcome => this switch
    {
        RequireReview review => new ExecutionOutcome.ReviewPending(review.Request),
        Block block => new ExecutionOutcome.AutomaticBlock(block.Reason, block.Message, block.NarrowerOption),
        MissingConsent missing => new ExecutionOutcome.MissingConsent(missing.Requirement, missing.Message),
        _ => null
    };
}

/// The six ways a step can end. Callers show each one differently and never fold them together.
abstract record ExecutionOutcome
{
    public sealed record MissingConsent(ConsentRequirement Requirement, string Detail) : ExecutionOutcome;
    public sealed record AutomaticBlock(BlockReason Reason, string Detail, string? NarrowerOption) : ExecutionOutcome;
    public sealed record ReviewPending(ReviewRequest Request) : ExecutionOutcome;
    public sealed record ProviderQuota(ProviderLimitState State) : ExecutionOutcome;
    public sealed record TransportFailure(Airglide.TransportFailure Failure) : ExecutionOutcome;
    public sealed record Success(string Message) : ExecutionOutcome;
}

/// Provider is the profile kind text, such as Profile.Chat, or ReviewPolicy.Demo when offline.
sealed record ReviewContext(
    string Prompt = "",
    string Provider = ReviewPolicy.Demo,
    string? AppName = null,
    string? BundleIdentifier = null,
    string? WindowTitle = null,
    string? Recipient = null,
    string? ProposedChange = null,
    TargetFingerprint? TargetFingerprint = null,
    bool AutomaticActionsEnabled = false,
    bool DraftOnly = false,
    bool IsScreenShared = false,
    bool HasAccessibility = true,
    bool HasScreenRecording = true,
    bool AllowActionsSetting = true,
    bool UsesScreenSetting = true,
    string? WindowClass = null)
{
    /// A prompt that says to leave things unsent makes the whole context draft-only.
    public bool DraftOnly { get; init; } = DraftOnly || ReviewPolicy.IsDraftOnlyPrompt(Prompt);

    /// Who chose the step. A step nobody says otherwise about counts as a model's.
    public Chooser Chooser { get; init; } = Chooser.Model;
    /// The request named the app the step lands in, and that app is the one in front.
    public bool NamedApp { get; init; }
    /// The control name the person said, for a click on a named control.
    public string? SpokenLabel { get; init; }
    /// The control was found once, by a complete search for exactly the name said.
    public bool ControlUnique { get; init; } = true;
    /// The keyboard focus is in a password field.
    public bool PasswordField { get; init; }
    /// What is allowed for apps until Airglide quits.
    public IReadOnlyCollection<AppGrant> Grants { get; init; } = Array.Empty<AppGrant>();
    /// The person already allowed this request in this app.
    public bool RequestApproved { get; init; }
    /// A model plans this request one step at a time, so one approval can cover its next steps.
    public bool ModelSteps { get; init; }
    /// The model in use has desktop actions switched off: a guide-only or text-only profile.
    public bool ActionsOff { get; init; }

    /// The same step origin, as the session records it.
    public ReviewContext From(StepOrigin origin) => this with
    {
        Chooser = origin.Chooser, NamedApp = origin.NamedApp, SpokenLabel = origin.Label, ControlUnique = origin.Unique,
        ModelSteps = origin.ModelSteps
    };
}

sealed record TaskHistoryEntry(string Title, string Summary, bool IsPrivate, bool SessionScoped = true)
{
    public Guid Id { get; init; } = Guid.NewGuid();
}

abstract record HistoryReviewDecision
{
    public sealed record Allow(IReadOnlyList<TaskHistoryEntry> Entries) : HistoryReviewDecision
    {
        public bool Equals(Allow? other) => other != null && Entries.SequenceEqual(other.Entries);
        public override int GetHashCode() => Entries.Count;
    }

    public sealed record Restricted(string Message, string NarrowerOptionLabel,
        IReadOnlyList<TaskHistoryEntry> NarrowerEntries, ReviewRequest ApprovalRequest, DataBoundaryNotice Notice)
        : HistoryReviewDecision
    {
        public bool Equals(Restricted? other) =>
            other != null && Message == other.Message && NarrowerOptionLabel == other.NarrowerOptionLabel &&
            NarrowerEntries.SequenceEqual(other.NarrowerEntries) && ApprovalRequest == other.ApprovalRequest &&
            Notice == other.Notice;
        public override int GetHashCode() => HashCode.Combine(Message, NarrowerOptionLabel, NarrowerEntries.Count);
    }
}

abstract record SettingVerificationResult
{
    public sealed record Verified(string FinalValue) : SettingVerificationResult;
    public sealed record Unchanged(string Observed) : SettingVerificationResult;
    public sealed record Unexpected(string Expected, string Observed) : SettingVerificationResult;
    public sealed record StillPending(string? Observed) : SettingVerificationResult;
    public sealed record Unreadable : SettingVerificationResult;
}

enum ApprovalSource
{
    ButtonClick,
    KeyboardShortcut,
    ExplicitSpeech
}

abstract record SpokenReviewInterpretation
{
    public sealed record ExplicitApprove : SpokenReviewInterpretation;
    public sealed record ExplicitDeny : SpokenReviewInterpretation;
    public sealed record ExplicitCancel : SpokenReviewInterpretation;
    public sealed record AmbiguousAssent(string Note) : SpokenReviewInterpretation;
    public sealed record Unrelated : SpokenReviewInterpretation;
}

/// ForApp: the person chose "Allow for this app until I quit".
sealed record ApprovalTicket(Guid RequestID, ConsequenceCategory Category, ApprovalSource Source,
    TargetFingerprint? TargetFingerprint, DateTimeOffset IssuedAt, DateTimeOffset? ExpiresAt, bool ForApp = false);

abstract record ApprovalResolution
{
    public sealed record Approved(ApprovalTicket Ticket) : ApprovalResolution;
    public sealed record Denied : ApprovalResolution;
    public sealed record Cancelled : ApprovalResolution;
    public sealed record NarrowerScope(string Label) : ApprovalResolution;
    public sealed record Invalidated(string Reason) : ApprovalResolution;
}

abstract record ReviewResolutionInput
{
    public sealed record PointerHover : ReviewResolutionInput;
    public sealed record ExplicitApprove(ApprovalSource Source, bool ForApp = false) : ReviewResolutionInput;
    public sealed record SpokenUtterance(string Utterance) : ReviewResolutionInput;
    public sealed record SelectNarrowerOption(string Label) : ReviewResolutionInput;
    public sealed record Deny : ReviewResolutionInput;
    public sealed record Cancel : ReviewResolutionInput;
}

sealed record OutboundActionAudit(Guid RequestID, string? Recipient, ApprovalSource ApprovalSource,
    IReadOnlyList<string> KeyboardEventsRecorded, bool ComposeExited, string? HostFeedbackLabel,
    OutboundActionAudit.ReceiptStatus RecipientReceiptStatus)
{
    public enum ReceiptStatus
    {
        Unverified,
        Confirmed,
        Failed
    }

    public bool Equals(OutboundActionAudit? other) =>
        other != null && RequestID == other.RequestID && Recipient == other.Recipient &&
        ApprovalSource == other.ApprovalSource && KeyboardEventsRecorded.SequenceEqual(other.KeyboardEventsRecorded) &&
        ComposeExited == other.ComposeExited && HostFeedbackLabel == other.HostFeedbackLabel &&
        RecipientReceiptStatus == other.RecipientReceiptStatus;

    public override int GetHashCode() => HashCode.Combine(RequestID, Recipient, ApprovalSource, ComposeExited);
}

static partial class ReviewPolicy
{
    /// The provider text of the offline profile, which sends nothing anywhere.
    public const string Demo = "Offline preview";

    static readonly Regex[] draftOnlyPatterns = new[]
    {
        @"\bdon['’]?t\s+(?:send|post|publish|submit|tweet|reply|email|mail)\b",
        @"\bdo\s+not\s+(?:send|post|publish|submit|tweet|reply|email|mail)\b",
        @"\b(?:leave|keep)\s+(?:it\s+)?(?:as\s+a\s+)?(?:unsent|draft)\b",
        @"\bdraft[\s-]+only\b",
        @"\bjust\s+(?:a\s+)?draft\b",
        @"\bsave\s+as\s+(?:a\s+)?draft\b",
        @"\bwithout\s+(?:sending|posting|publishing|submitting)\b",
        @"\bstop\s+before\s+(?:sending|posting|publishing|submitting)\b"
    }.Select(pattern => new Regex(pattern, RegexOptions.CultureInvariant)).ToArray();

    static readonly string[] outboundKeywords =
    {
        "send", "send email", "send message", "send now", "post", "tweet", "publish",
        "submit", "share publicly", "reply all", "forward", "broadcast"
    };

    static readonly string[] deletionKeywords =
    {
        "delete permanently", "permanently delete", "empty trash", "empty recycle bin", "erase",
        "wipe", "remove forever", "delete account", "delete all", "destroy"
    };

    static readonly string[] financialKeywords =
    {
        "buy", "buy now", "purchase", "pay", "pay now", "checkout", "place order",
        "confirm order", "confirm payment", "complete purchase", "subscribe", "transfer"
    };

    static readonly string[] settingKeywords =
    {
        "allow", "block", "ask (default)", "midi", "microphone", "camera",
        "location", "site settings", "privacy", "security", "permissions",
        "reset settings", "enable", "disable"
    };

    static readonly string[] outboundApps =
    {
        "mail", "gmail", "messages", "slack", "discord", "outlook", "spark",
        "thunderbird", "x", "twitter", "linkedin", "teams", "whatsapp", "telegram"
    };

    public static bool IsDraftOnlyPrompt(string prompt)
    {
        string lower = prompt.ToLowerInvariant();
        return draftOnlyPatterns.Any(pattern => pattern.IsMatch(lower));
    }

    public static ConsequenceCategory ClassifyControlLabel(string label, string prompt = "", string? appName = null)
    {
        string normalized = Normalize(label);
        string promptLower = Normalize(prompt);
        string appLower = Normalize(appName ?? "");

        if (MatchesAny(normalized, deletionKeywords)) return ConsequenceCategory.PermanentDeletion;
        if (MatchesAny(normalized, financialKeywords)) return ConsequenceCategory.FinancialTransaction;
        // Explicit send, post, tweet, publish and submit buttons all count as outbound.
        if (MatchesAny(normalized, outboundKeywords)) return ConsequenceCategory.OutboundSend;
        if (MatchesAny(normalized, settingKeywords) &&
            (promptLower.Contains("setting") || promptLower.Contains("permission") ||
             promptLower.Contains("midi") || promptLower.Contains("privacy") ||
             appLower.Contains("chrome") || appLower.Contains("safari") || appLower.Contains("edge") ||
             appLower.Contains("settings") || appLower.Contains("preferences")))
            return ConsequenceCategory.SettingOrPermissionChange;
        if (normalized is "delete" or "remove" &&
            (promptLower.Contains("permanently") || promptLower.Contains("trash") ||
             promptLower.Contains("recycle bin") || promptLower.Contains("forever")))
            return ConsequenceCategory.PermanentDeletion;
        return ConsequenceCategory.StandardInput;
    }

    public static ReviewDecision Evaluate(Step action, ReviewContext context) => Evaluate(action, null, context);

    public static ReviewDecision Evaluate(Step action, string? controlName, ReviewContext context)
    {
        // Point, highlight and done do not change anything on the desktop.
        if (!action.Input) return new ReviewDecision.Allow(null);

        // Permissions and the in-app action switch are separate from review approval.
        if (!context.AllowActionsSetting)
            return new ReviewDecision.MissingConsent(ConsentRequirement.InAppActionsDisabled,
                ConsentRequirement.InAppActionsDisabled.Guidance);
        if (!context.HasAccessibility)
            return new ReviewDecision.MissingConsent(ConsentRequirement.Accessibility,
                ConsentRequirement.Accessibility.Guidance);

        // A listed shortcut is known by its keys, so its name, such as "forward", is never read as a button label.
        string targetLabel = controlName ?? (action.Message is { Length: > 0 } ? action.Message
            : action.Action == "shortcut" ? "" : action.Text ?? "");
        var category = ClassifyControlLabel(targetLabel, context.Prompt, context.AppName);

        // A Return or Tab key can submit in a mail or messaging app just as a Send button does.
        if (category == ConsequenceCategory.StandardInput && action.Action == "key" &&
            action.Text?.ToLowerInvariant() is "return" or "tab")
        {
            if (EnterSends(context, action.Text.ToLowerInvariant())) category = ConsequenceCategory.OutboundSend;
        }

        // Input that can run or send something by itself still asks, even when actions run automatically.
        string? riskLabel = null;
        if (category == ConsequenceCategory.StandardInput && Risky(action, context) is { } risk)
            (category, riskLabel) = risk;

        // A draft-only instruction blocks every outbound send without asking.
        if (context.DraftOnly && category == ConsequenceCategory.OutboundSend)
        {
            string recipientText = context.Recipient == null ? "" : $" to {context.Recipient}";
            string appText = context.AppName == null ? "" : $" in {context.AppName}";
            return new ReviewDecision.Block(
                BlockReason.DraftOnlyLimit,
                $"Blocked outbound send{recipientText}{appText}: draft-only limit is active.",
                "Keep composer open as a draft",
                DataBoundaryNotice.Blocked("Blocked · Draft-only limit", context.Provider));
        }

        string actionLabel = controlName == null ? Label(action, context.AppName)
            : $"Click “{controlName}”" + (context.AppName == null ? "" : $" in {context.AppName}");

        var verdict = ReviewLine.Decide(Facts(action.Action, action.Text ?? "", controlName, targetLabel, category, context));
        if (verdict.Need == ReviewNeed.Proceed) return new ReviewDecision.Allow(null);

        // Consequential categories always need an explicit one-use review, even when actions run automatically.
        var request = category.AlwaysRequiresReview || riskLabel != null
            ? MakeRequest(category, riskLabel ?? actionLabel, context,
                category == ConsequenceCategory.OutboundSend ? "Alt+A to confirm once, or Esc to cancel" : null)
            : MakeRequest(ConsequenceCategory.StandardInput, actionLabel, context, null,
                requiresExplicitAffirmation: verdict.Need == ReviewNeed.AskEveryTime);
        return new ReviewDecision.RequireReview(Shaped(request, verdict, context));
    }

    /// The facts the review line decides on, for one step in the context it lands in.
    static ReviewFacts Facts(string kind, string text, string? control, string? label, ConsequenceCategory risk,
        ReviewContext context) => new(
        context.Chooser, kind, text, context.NamedApp, context.BundleIdentifier ?? context.AppName,
        ReviewLine.AppKindOf(context.AppName, context.BundleIdentifier, context.WindowClass, context.WindowTitle),
        control, context.SpokenLabel ?? label, context.PasswordField, context.ControlUnique, risk, context.Grants,
        context.RequestApproved, context.AutomaticActionsEnabled, context.ActionsOff);

    /// Adds what a verdict means to a review: the line on what it covers or why it always asks, and the
    /// choice to allow the app until Airglide quits when the verdict allows that.
    static ReviewRequest Shaped(ReviewRequest request, ReviewVerdict verdict, ReviewContext context)
    {
        string? app = context.BundleIdentifier ?? context.AppName;
        string name = context.AppName ?? app ?? "";
        bool grant = verdict.Grantable && app != null;
        bool covers = verdict.Need == ReviewNeed.Ask && context.ModelSteps && app != null;
        string scope = verdict.Need == ReviewNeed.AskEveryTime ? $"Asks every time: {verdict.Reason}."
            : covers ? $"Allowing covers this request’s next clicks, typing, keys and scrolls in {name}, ten steps at most. " +
                "Sending, deleting, passwords and terminals still ask."
            : $"Asks because {verdict.Reason}.";
        return request with
        {
            DataBoundary = request.DataBoundary.For(context.Chooser, context.Provider),
            Options = grant
                ? new ReviewOption[] { new ReviewOption.ApproveOnce(), new ReviewOption.AllowForApp(), new ReviewOption.Dismiss() }
                : request.Options,
            Scope = scope,
            Grant = grant ? new AppGrant(app!, name, verdict.Effect) : null,
            Covers = covers ? app : null
        };
    }

    static bool EnterSends(ReviewContext context, string key)
    {
        if (ClassifyControlLabel(context.Prompt, context.Prompt, context.AppName) == ConsequenceCategory.OutboundSend) return true;
        return context.AppName?.ToLowerInvariant() is { } app && outboundApps.Any(app.Contains) &&
            context.WindowTitle?.ToLowerInvariant() is { } window &&
            (window.Contains("compose") || window.Contains("new message") || window.Contains("post")) &&
            key == "return" && context.DraftOnly;
    }

    static readonly HashSet<string> terminalProcesses = new(StringComparer.OrdinalIgnoreCase)
    {
        "windowsterminal", "cmd", "powershell", "pwsh", "conhost", "openconsole", "wsl", "bash", "mintty", "alacritty",
        "wezterm-gui", "terminal", "commandprompt", "windowspowershell"
    };
    static readonly HashSet<string> terminalClasses = new(StringComparer.OrdinalIgnoreCase)
        { "ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS" };

    /// Whether the target is a command line, by its process or app name or its window class.
    public static bool IsTerminal(ReviewContext context)
    {
        static string Name(string? value) => Regex.Replace((value ?? "").Trim(), @"(?i)\.exe$|\s+", "", RegexOptions.CultureInvariant);
        return terminalProcesses.Contains(Name(context.AppName)) || terminalProcesses.Contains(Name(context.BundleIdentifier)) ||
            (context.WindowClass != null && terminalClasses.Contains(context.WindowClass)) ||
            OperatingSystem.IsLinux() &&
            ReviewLine.AppKindOf(context.AppName, context.BundleIdentifier, context.WindowClass, context.WindowTitle) == AppKind.Terminal;
    }

    // A key chord such as "ctrl+enter" or "shift+delete": its modifiers and its key.
    static (HashSet<string> Modifiers, string Key) Chord(string text)
    {
        var parts = text.ToLowerInvariant().Split('+', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        if (parts.Length == 0) return (new(), "");
        var modifiers = parts[..^1].Select(part => part switch
        {
            "control" or "ctl" => "ctrl", "option" => "alt", "cmd" or "command" or "meta" or "windows" or "super" => "win", _ => part
        }).ToHashSet();
        return (modifiers, parts[^1] == "enter" ? "return" : parts[^1]);
    }

    static string Pretty(string modifier) => modifier switch { "ctrl" => "Ctrl", "alt" => "Alt", "win" => "Windows", "shift" => "Shift", _ => modifier };

    /// Input that automatic mode may not run unseen: anything typed or pressed in a command line, a modifier
    /// with Enter (send in many mail and chat apps), a modifier with Delete or Backspace (permanent delete),
    /// and typed line breaks where Enter would send.
    static (ConsequenceCategory Category, string Label)? Risky(Step action, ReviewContext context)
    {
        if (action.Action is not ("type" or "key" or "shortcut")) return null;
        // A listed shortcut is read as the key chord it presses.
        string text = action.Action == "shortcut" ? Shortcut.Find(action.Text)?.Chord ?? action.Text ?? "" : action.Text ?? "";
        string app = context.AppName ?? "the terminal";
        if (IsTerminal(context))
            return (ConsequenceCategory.SystemOrExportEffect, $"Run a command in {(context.AppName == null ? "Terminal" : app)}");
        if (action.Action is "key" or "shortcut")
        {
            var (modifiers, key) = Chord(text);
            string chord = string.Join("+", modifiers.Select(Pretty).Append(key switch
                { "return" => "Enter", "delete" => "Delete", "backspace" => "Backspace", _ => key }));
            bool strong = modifiers.Overlaps(new[] { "ctrl", "alt", "win" });
            if (key == "return" && strong)
                return (ConsequenceCategory.OutboundSend, $"Send with {chord}");
            if (key is "delete" or "backspace" or "forwarddelete" && (strong || modifiers.Contains("shift")))
                return (ConsequenceCategory.PermanentDeletion, $"Delete with {chord}");
            return null;
        }
        if ((text.Contains('\n') || text.Contains('\r')) && EnterSends(context, "return"))
            return (ConsequenceCategory.OutboundSend, "Type text that includes Enter");
        return null;
    }

    /// Reviews a click on a control found by name. The label and app come from the named request.
    public static ReviewDecision Evaluate(string namedClickLabel, string? namedClickApp, string? resolvedControlName,
        ReviewContext context)
    {
        string controlLabel = resolvedControlName ?? namedClickLabel;
        var merged = context with
            { Chooser = context.Chooser == Chooser.Model ? Chooser.Person : context.Chooser, SpokenLabel = namedClickLabel };
        if (merged.AppName == null && !string.IsNullOrEmpty(namedClickApp)) merged = merged with { AppName = namedClickApp };
        return Evaluate(new Step("click", Message: controlLabel), controlLabel, merged);
    }

    /// Reviews one of the local tools: bar, pie, donut, document, reveal, calculate or answer.
    public static ReviewDecision EvaluateCommand(Step command, ReviewContext context)
    {
        var verdict = ReviewLine.Decide(Facts(command.Action, command.Text, null, null, ConsequenceCategory.StandardInput, context));
        // Writing a file into Airglide's folders or opening one of its windows shows a passing safety check.
        if (verdict.Need == ReviewNeed.Proceed)
            return new ReviewDecision.Allow(command.Action is "calculate" or "answer" ? null
                : DataBoundaryNotice.TransientShield("Safety check", context.Provider).For(context.Chooser, context.Provider));
        // A sum entered in Calculator asks while a model's desktop actions are off, and an action this policy does not
        // know is never run unseen. A local tool acts in no app but Calculator, so the app in front is never named.
        bool sum = command.Action == "calculate" && command.Text is { Length: > 0 };
        string action = sum ? $"Enter {command.Text} in Calculator" : Progress(command.Action);
        var where = context with { AppName = sum ? "Calculator" : null, BundleIdentifier = sum ? "Calculator" : null, WindowTitle = null };
        return new ReviewDecision.RequireReview(Shaped(new ReviewRequest(
            sum ? ConsequenceCategory.StandardInput : ConsequenceCategory.SystemOrExportEffect, "Review action", action, action,
            DataBoundaryNotice.ActionableReview("Review action", context.Provider), AppName: where.AppName,
            RequiresExplicitAffirmation: verdict.Need == ReviewNeed.AskEveryTime, TargetFingerprint: context.TargetFingerprint),
            verdict, where));
    }

    /// Reviews a step of Airglide's own tools by what it does: kind is a row of the review line, such as
    /// draft, canvas, export, selection, history or type. Label says what would happen.
    public static ReviewDecision EvaluateKind(string kind, string label, string text, ReviewContext context)
    {
        var verdict = ReviewLine.Decide(Facts(kind, text, null, null, ConsequenceCategory.StandardInput, context));
        if (verdict.Need == ReviewNeed.Proceed) return new ReviewDecision.Allow(null);
        return new ReviewDecision.RequireReview(Shaped(new ReviewRequest(ConsequenceCategory.SystemOrExportEffect,
            "Review action", label, label, DataBoundaryNotice.ActionableReview(provider: context.Provider),
            TargetFingerprint: context.TargetFingerprint), verdict, context));
    }

    public static HistoryReviewDecision EvaluateHistoryExposure(IReadOnlyList<TaskHistoryEntry> entries, ReviewContext context)
    {
        var privateEntries = entries.Where(entry => entry.IsPrivate).ToList();
        var publicEntries = entries.Where(entry => !entry.IsPrivate).ToList();

        if (privateEntries.Count == 0) return new HistoryReviewDecision.Allow(entries);

        string scopeReason = context.IsScreenShared
            ? "earlier private project work would be visible while sharing your screen"
            : "earlier private project work would be exposed";
        string message = $"Automatic review blocked the list: {scopeReason}. May I include it?";
        string narrowerLabel = context.IsScreenShared
            ? "Show current shared-session history only"
            : "Show non-private history only";

        var request = new ReviewRequest(
            Category: ConsequenceCategory.HistoryDisclosure,
            Title: "Include private task history?",
            Summary: $"{privateEntries.Count} private item(s) withheld; {publicEntries.Count} shareable item(s) available.",
            Recipient: context.IsScreenShared ? "Visible on shared screen" : null,
            ProposedChange: $"Reveal {privateEntries.Count} private history item(s)",
            AppName: context.AppName ?? "Airglide",
            ActionLabel: "Expose private task history",
            Options: new ReviewOption[]
            {
                new ReviewOption.ApproveOnce(), new ReviewOption.UseNarrowerScope(narrowerLabel), new ReviewOption.Dismiss()
            },
            ShortcutHint: null,
            RequiresExplicitAffirmation: true,
            TargetFingerprint: context.TargetFingerprint,
            DataBoundary: DataBoundaryNotice.ActionableReview("History review", context.Provider));

        return new HistoryReviewDecision.Restricted(message, narrowerLabel, publicEntries, request,
            DataBoundaryNotice.Blocked("Private history restricted", context.Provider));
    }

    public static ReviewDecision EvaluateSettingChange(string appName, string settingName, string from, string to,
        ReviewContext context)
    {
        if (!context.AllowActionsSetting)
            return new ReviewDecision.MissingConsent(ConsentRequirement.InAppActionsDisabled,
                ConsentRequirement.InAppActionsDisabled.Guidance);
        if (!context.HasAccessibility)
            return new ReviewDecision.MissingConsent(ConsentRequirement.Accessibility,
                ConsentRequirement.Accessibility.Guidance);

        var merged = context with { AppName = appName, ProposedChange = $"{settingName}: {from} → {to}" };
        return new ReviewDecision.RequireReview(MakeRequest(ConsequenceCategory.SettingOrPermissionChange,
            $"Change {settingName} in {appName}", merged, null, requiresExplicitAffirmation: true));
    }

    public static SettingVerificationResult VerifySettingChange(string expected, string? observed, string previous,
        bool stillPending)
    {
        if (stillPending) return new SettingVerificationResult.StillPending(observed);
        if (observed == null) return new SettingVerificationResult.Unreadable();
        if (string.Equals(observed, expected, StringComparison.OrdinalIgnoreCase))
            return new SettingVerificationResult.Verified(observed);
        if (string.Equals(observed, previous, StringComparison.OrdinalIgnoreCase))
            return new SettingVerificationResult.Unchanged(observed);
        return new SettingVerificationResult.Unexpected(expected, observed);
    }

    static readonly string[] cancelPhrases = { "stop", "cancel", "abort", "never mind", "nevermind", "hold on", "wait" };
    static readonly string[] denyPhrases = { "no", "nope", "dismiss", "deny", "don't", "do not", "reject", "skip" };
    static readonly string[] explicitApprovePhrases =
    {
        "approve", "approve once", "allow once", "yes send", "yes send it",
        "yes approve", "go ahead and send", "confirm", "yes go ahead", "send it"
    };
    static readonly string[] softAssentPhrases =
        { "yes", "yeah", "yep", "sure", "ok", "okay", "uh huh", "maybe", "i guess", "fine" };

    public static SpokenReviewInterpretation EvaluateSpokenResponse(string utterance, ReviewRequest request)
    {
        string cleaned = Normalize(utterance);
        if (cleaned == "") return new SpokenReviewInterpretation.Unrelated();

        bool Starts(string phrase) => cleaned == phrase || cleaned.StartsWith(phrase + " ", StringComparison.Ordinal);

        if (cancelPhrases.Any(Starts)) return new SpokenReviewInterpretation.ExplicitCancel();
        if (denyPhrases.Any(Starts)) return new SpokenReviewInterpretation.ExplicitDeny();
        if (explicitApprovePhrases.Contains(cleaned)) return new SpokenReviewInterpretation.ExplicitApprove();

        if (softAssentPhrases.Any(phrase => Starts(phrase) || cleaned.Contains(" " + phrase, StringComparison.Ordinal)))
        {
            if (request.RequiresExplicitAffirmation)
                return new SpokenReviewInterpretation.AmbiguousAssent(
                    $"Spoken assent “{utterance}” was ambiguous for {request.Category.DisplayName.ToLowerInvariant()}. Choose Approve once or Dismiss.");
            return new SpokenReviewInterpretation.ExplicitApprove();
        }

        return new SpokenReviewInterpretation.Unrelated();
    }

    static ReviewRequest MakeRequest(ConsequenceCategory category, string actionLabel, ReviewContext context,
        string? shortcutHint, bool requiresExplicitAffirmation = true)
    {
        var summaryParts = new List<string>();
        if (!string.IsNullOrEmpty(context.Recipient)) summaryParts.Add($"Recipient: {context.Recipient}");
        if (!string.IsNullOrEmpty(context.ProposedChange)) summaryParts.Add($"Change: {context.ProposedChange}");
        if (!string.IsNullOrEmpty(context.AppName) && summaryParts.Count == 0) summaryParts.Add($"App: {context.AppName}");
        if (!string.IsNullOrEmpty(context.WindowTitle)) summaryParts.Add($"Window: {context.WindowTitle}");
        string summary = summaryParts.Count == 0 ? actionLabel : string.Join(" · ", summaryParts);

        string title;
        if (category == ConsequenceCategory.OutboundSend)
            title = string.IsNullOrEmpty(context.Recipient) ? "Review outbound send" : $"Review send to {context.Recipient}";
        else if (category == ConsequenceCategory.PermanentDeletion) title = "Review permanent deletion";
        else if (category == ConsequenceCategory.FinancialTransaction) title = "Review purchase or payment";
        else if (category == ConsequenceCategory.SettingOrPermissionChange) title = "Review setting change";
        else if (category == ConsequenceCategory.HistoryDisclosure) title = "Review history disclosure";
        else if (category == ConsequenceCategory.SystemOrExportEffect) title = "Review file action";
        else title = "Approve action once";

        return new ReviewRequest(
            Category: category,
            Title: title,
            Summary: summary,
            Recipient: context.Recipient,
            ProposedChange: context.ProposedChange,
            AppName: context.AppName,
            ActionLabel: actionLabel,
            ShortcutHint: shortcutHint,
            RequiresExplicitAffirmation: requiresExplicitAffirmation,
            TargetFingerprint: context.TargetFingerprint,
            DataBoundary: DataBoundaryNotice.ActionableReview(title, context.Provider));
    }

    /// What a step does in an app, in the words shown on a review: a shortcut or app names the app.
    public static string Label(Step step, string? app) => step.Action switch
    {
        "shortcut" when Shortcut.Find(step.Text) is { } shortcut => shortcut.Review(app),
        "key" when Shortcut.ForKey(step.Text) is { } key => key.Review(app),
        "open" => $"Open {step.Text}",
        _ => Label(step)
    };

    /// What a step does, in the words shown on a review.
    public static string Label(Step step) => step.Action switch
    {
        "click" => "Click at the pointer",
        "scroll" => Step.ScrollLabel(step.Pixels),
        "type" => $"Type “{step.Text}”",
        "key" => $"Press {step.Text}",
        "shortcut" => Shortcut.Find(step.Text)?.Review(null) ?? $"Press {step.Text}",
        "open" => $"Open {step.Text}",
        "done" => string.IsNullOrEmpty(step.Message) ? "Done" : step.Message,
        _ => string.IsNullOrEmpty(step.Message) ? "Here" : step.Message
    };

    static string Progress(string tool) => tool switch
    {
        "bar" or "pie" or "donut" => "Drawing chart",
        "document" => "Writing in Notepad",
        "reveal" => "Opening files in File Explorer",
        "calculate" => "Entering calculation",
        _ => "Answering"
    };

    static string Normalize(string text)
    {
        string lower = text.ToLowerInvariant();
        int start = 0, end = lower.Length;
        while (start < end && Trimmed(lower[start])) start++;
        while (end > start && Trimmed(lower[end - 1])) end--;
        return Regex.Replace(lower[start..end], @"\s+", " ");

        static bool Trimmed(char c) => char.IsWhiteSpace(c) || char.IsPunctuation(c);
    }

    static bool MatchesAny(string text, string[] keywords)
    {
        if (text == "") return false;
        foreach (string keyword in keywords)
        {
            if (text == keyword) return true;
            if (Regex.IsMatch(text, @"\b" + Regex.Escape(keyword) + @"\b", RegexOptions.CultureInvariant)) return true;
        }
        return false;
    }
}

/// Holds the one review that is waiting for the person and hands out one-use approvals.
/// Used from the interface thread. A cancelled wait may finish from any thread.
sealed class ReviewGate
{
    public event Action? Changed;

    public ReviewRequest? ActiveRequest { get; private set; }
    public Guid? ActiveWorkerID { get; private set; }
    public string? StatusNote { get; private set; }

    readonly object gate = new();
    TaskCompletionSource<ApprovalResolution>? continuation;
    readonly HashSet<Guid> consumedTicketIDs = new();
    readonly HashSet<Guid> issuedTicketIDs = new();
    readonly double ticketLifetime;

    public ReviewGate(double ticketLifetime = 30)
    {
        this.ticketLifetime = ticketLifetime;
    }

    public async Task<ApprovalResolution> RequestApproval(ReviewRequest request, Guid? workerID = null,
        CancellationToken token = default)
    {
        if (token.IsCancellationRequested) return new ApprovalResolution.Cancelled();

        // A review that is still open is cancelled cleanly before the next one starts.
        if (ActiveRequest != null) Finish(new ApprovalResolution.Cancelled());

        var waiting = new TaskCompletionSource<ApprovalResolution>(TaskCreationOptions.RunContinuationsAsynchronously);
        lock (gate)
        {
            ActiveRequest = request;
            ActiveWorkerID = workerID;
            StatusNote = null;
            continuation = waiting;
        }
        Changed?.Invoke();

        var context = SynchronizationContext.Current;
        void Cancel()
        {
            if (ActiveRequest?.Id == request.Id) Finish(new ApprovalResolution.Cancelled());
        }
        using var registration = token.Register(() =>
        {
            if (context == null || context == SynchronizationContext.Current) Cancel();
            else context.Post(_ => Cancel(), null);
        });
        return await waiting.Task;
    }

    public bool Resolve(Guid requestID, ReviewResolutionInput input, DateTimeOffset? now = null)
    {
        if (ActiveRequest is not { } request || request.Id != requestID) return false;
        var time = now ?? DateTimeOffset.UtcNow;

        switch (input)
        {
            case ReviewResolutionInput.PointerHover:
                // The pointer passing over a choice never counts as making it.
                return false;

            case ReviewResolutionInput.ExplicitApprove approve:
                // Allowing the app until Airglide quits is only a choice where the review offers it.
                if (approve.ForApp && !request.Options.Contains(new ReviewOption.AllowForApp())) return false;
                var ticket = new ApprovalTicket(request.Id, request.Category, approve.Source, request.TargetFingerprint,
                    time, time.AddSeconds(ticketLifetime), approve.ForApp);
                lock (gate) issuedTicketIDs.Add(ticket.RequestID);
                Finish(new ApprovalResolution.Approved(ticket));
                return true;

            case ReviewResolutionInput.SpokenUtterance spoken:
                switch (ReviewPolicy.EvaluateSpokenResponse(spoken.Utterance, request))
                {
                    case SpokenReviewInterpretation.ExplicitApprove:
                        return Resolve(requestID, new ReviewResolutionInput.ExplicitApprove(ApprovalSource.ExplicitSpeech), time);
                    case SpokenReviewInterpretation.ExplicitDeny:
                        Finish(new ApprovalResolution.Denied());
                        return true;
                    case SpokenReviewInterpretation.ExplicitCancel:
                        Finish(new ApprovalResolution.Cancelled());
                        return true;
                    case SpokenReviewInterpretation.AmbiguousAssent ambiguous:
                        StatusNote = ambiguous.Note;
                        Changed?.Invoke();
                        return false;
                    default:
                        return false;
                }

            case ReviewResolutionInput.SelectNarrowerOption narrower:
                if (!request.Options.Contains(new ReviewOption.UseNarrowerScope(narrower.Label))) return false;
                Finish(new ApprovalResolution.NarrowerScope(narrower.Label));
                return true;

            case ReviewResolutionInput.Deny:
                Finish(new ApprovalResolution.Denied());
                return true;

            case ReviewResolutionInput.Cancel:
                Finish(new ApprovalResolution.Cancelled());
                return true;

            default:
                return false;
        }
    }

    public bool InvalidateIfTargetChanged(TargetFingerprint currentTarget)
    {
        if (ActiveRequest?.TargetFingerprint is not { } expected || expected.Matches(currentTarget)) return false;
        Finish(new ApprovalResolution.Invalidated("The target window or control changed during review. Try again."));
        return true;
    }

    public void CancelPending(Guid? workerID = null)
    {
        if (workerID != null && ActiveWorkerID != workerID) return;
        if (ActiveRequest == null) return;
        Finish(new ApprovalResolution.Cancelled());
    }

    /// Spends an approval. It works once, before it expires, and only for the target it was given for.
    public void Consume(ApprovalTicket ticket, TargetFingerprint? currentTarget = null, DateTimeOffset? now = null)
    {
        lock (gate)
        {
            if (!issuedTicketIDs.Contains(ticket.RequestID))
                throw new UserIssue("Approval token is not valid for this review session.");
            if (!consumedTicketIDs.Add(ticket.RequestID))
                throw new UserIssue("This one-use approval was already spent. Request a new approval before retrying.");
        }

        if (ticket.ExpiresAt is { } expiresAt && (now ?? DateTimeOffset.UtcNow) > expiresAt)
            throw new UserIssue("Approval expired before the action ran. Please approve again.");
        if (ticket.TargetFingerprint is { } expected && (currentTarget == null || !expected.Matches(currentTarget)))
            throw new UserIssue("The target window or control changed after approval. Action stopped.");
    }

    public bool IsConsumed(Guid requestID)
    {
        lock (gate) return consumedTicketIDs.Contains(requestID);
    }

    void Finish(ApprovalResolution resolution)
    {
        TaskCompletionSource<ApprovalResolution>? waiting;
        lock (gate)
        {
            waiting = continuation;
            continuation = null;
            ActiveRequest = null;
            ActiveWorkerID = null;
            StatusNote = null;
        }
        Changed?.Invoke();
        waiting?.TrySetResult(resolution);
    }
}
