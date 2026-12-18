namespace Airglide;

/// Who chose an action: the person's own words as the offline grammar read them, the same words only after
/// a fix for a likely mishearing, a saved rule, or a model.
enum Chooser { Person, PersonAfterFix, Rule, Model }

/// The kind of app an action lands in, as far as asking goes.
enum AppKind { Ordinary, Browser, Messaging, FileManager, Terminal, SystemTool, Credential }

/// What an action can do. Unknown is anything this policy has no row for.
enum ActionEffect { None, OwnFiles, ReadsSelection, Harmless, ChangesContent, CanLoseWork, Private, Sends, Deletes, Risky, Unknown }

/// Whether an action runs, asks first, or asks first every time and can never be allowed for longer.
enum ReviewNeed { Proceed, Ask, AskEveryTime }

/// The decision, why, and whether "Allow for this app until I quit" may be offered with it.
sealed record ReviewVerdict(ReviewNeed Need, string Reason, ActionEffect Effect, bool Grantable = false);

/// Actions with one effect, allowed in one app until Airglide quits. App is the app's identity, its
/// executable or package, never a window title. Name is what the person reads.
sealed record AppGrant(string App, string Name, ActionEffect Effect);

/// How a step was asked for, as the session knows it. Label is the control name the person said; Unique is
/// false when the control was not found by a complete search for exactly that name. ModelSteps marks a
/// request a model plans one step at a time.
sealed record StepOrigin(Chooser Chooser, bool NamedApp = false, string? Label = null, bool Unique = true,
    bool ModelSteps = false);

/// Everything the decision looks at. Kind is the action (click, type, key, scroll, bar, draft, selection,
/// canvas …) and Text the key chord or the typed text. Risk is what the review policy already read from the
/// words: a send chord, a delete chord, a send button. ActionsOff: the model in use has desktop actions switched off.
sealed record ReviewFacts(
    Chooser Chooser,
    string Kind,
    string Text = "",
    bool NamedApp = false,
    string? App = null,
    AppKind AppKind = AppKind.Ordinary,
    string? Control = null,
    string? Label = null,
    bool Password = false,
    bool Unique = true,
    ConsequenceCategory? Risk = null,
    IReadOnlyCollection<AppGrant>? Grants = null,
    bool RequestApproved = false,
    bool Automatic = false,
    bool ActionsOff = false);

/// The line between what asks and what does not. Every review in the app is decided by Decide.
static class ReviewLine
{
    // What each kind of action can do. A new kind is one row; a kind with no row asks every time.
    static readonly Dictionary<string, (ActionEffect Effect, string? Reason)> kinds = new(StringComparer.OrdinalIgnoreCase)
    {
        ["point"] = (ActionEffect.None, null), ["highlight"] = (ActionEffect.None, null),
        ["done"] = (ActionEffect.None, null), ["answer"] = (ActionEffect.None, null),
        // Airglide's own windows, and files it writes into its own folders
        ["bar"] = (ActionEffect.OwnFiles, null), ["donut"] = (ActionEffect.OwnFiles, null), ["pie"] = (ActionEffect.OwnFiles, null),
        ["document"] = (ActionEffect.OwnFiles, null), ["summary"] = (ActionEffect.OwnFiles, null),
        ["reveal"] = (ActionEffect.OwnFiles, null),
        ["calculate"] = (ActionEffect.OwnFiles, "only a sum is worked out, in Calculator when the words name it"),
        ["draft"] = (ActionEffect.OwnFiles, null), ["canvas"] = (ActionEffect.OwnFiles, null), ["export"] = (ActionEffect.OwnFiles, null),
        ["selection"] = (ActionEffect.ReadsSelection, null),
        // input in another app
        ["scroll"] = (ActionEffect.Harmless, null), ["copy"] = (ActionEffect.Harmless, null), ["selectAll"] = (ActionEffect.Harmless, null),
        ["zoom"] = (ActionEffect.Harmless, null), ["find"] = (ActionEffect.Harmless, null), ["nextTab"] = (ActionEffect.Harmless, null),
        ["newTab"] = (ActionEffect.Harmless, null), ["minimize"] = (ActionEffect.Harmless, null),
        ["maximize"] = (ActionEffect.Harmless, null), ["restore"] = (ActionEffect.Harmless, null),
        ["open"] = (ActionEffect.Harmless, null),
        ["click"] = (ActionEffect.ChangesContent, null), ["type"] = (ActionEffect.ChangesContent, null),
        ["paste"] = (ActionEffect.ChangesContent, null), ["enter"] = (ActionEffect.ChangesContent, null),
        ["closeTab"] = (ActionEffect.CanLoseWork, null), ["closeWindow"] = (ActionEffect.CanLoseWork, null),
        ["close"] = (ActionEffect.CanLoseWork, null), ["cut"] = (ActionEffect.CanLoseWork, null),
        ["undo"] = (ActionEffect.CanLoseWork, null), ["redo"] = (ActionEffect.CanLoseWork, null),
        ["send"] = (ActionEffect.Sends, null), ["delete"] = (ActionEffect.Deletes, null),
        // Airglide tools that show, read or run something of the person's
        ["history"] = (ActionEffect.Private, "it shows your earlier tasks"),
        ["recap"] = (ActionEffect.Private, "it shows your earlier requests"),
        ["capture"] = (ActionEffect.Private, "it captures the screen"),
        ["media"] = (ActionEffect.Private, "it opens your own media files"),
        ["openFile"] = (ActionEffect.Private, "it opens a file of yours"),
        ["readAloud"] = (ActionEffect.Private, "it reads your selection aloud"),
        ["listShortcuts"] = (ActionEffect.Private, "it lists your installed shortcuts"),
        ["runShortcut"] = (ActionEffect.Risky, "it runs a shortcut"),
        ["productivity"] = (ActionEffect.Risky, "it changes your calendar, prepares an order or opens a link")
    };

    // Local tools that press keys in another app: a sum entered in Calculator.
    static readonly HashSet<string> entersApps = new(StringComparer.OrdinalIgnoreCase) { "calculate" };

    // Key chords, written with their modifiers in the order ctrl, alt, shift, win.
    static readonly Dictionary<string, ActionEffect> chords = new(StringComparer.OrdinalIgnoreCase)
    {
        ["tab"] = ActionEffect.Harmless, ["shift+tab"] = ActionEffect.Harmless, ["escape"] = ActionEffect.Harmless,
        ["left"] = ActionEffect.Harmless, ["right"] = ActionEffect.Harmless, ["up"] = ActionEffect.Harmless,
        ["down"] = ActionEffect.Harmless, ["home"] = ActionEffect.Harmless, ["end"] = ActionEffect.Harmless,
        ["pageup"] = ActionEffect.Harmless, ["pagedown"] = ActionEffect.Harmless, ["f3"] = ActionEffect.Harmless,
        ["ctrl+c"] = ActionEffect.Harmless, ["ctrl+a"] = ActionEffect.Harmless, ["ctrl+f"] = ActionEffect.Harmless,
        ["ctrl+t"] = ActionEffect.Harmless, ["ctrl+tab"] = ActionEffect.Harmless, ["ctrl+shift+tab"] = ActionEffect.Harmless,
        ["ctrl+pagedown"] = ActionEffect.Harmless, ["ctrl+pageup"] = ActionEffect.Harmless,
        ["ctrl+plus"] = ActionEffect.Harmless, ["ctrl+equal"] = ActionEffect.Harmless, ["ctrl+minus"] = ActionEffect.Harmless,
        ["ctrl+0"] = ActionEffect.Harmless, ["ctrl+n"] = ActionEffect.Harmless, ["ctrl+shift+t"] = ActionEffect.Harmless,
        ["alt+left"] = ActionEffect.Harmless, ["alt+right"] = ActionEffect.Harmless, ["f5"] = ActionEffect.Harmless,
        ["ctrl+home"] = ActionEffect.Harmless, ["ctrl+end"] = ActionEffect.Harmless,
        ["return"] = ActionEffect.ChangesContent, ["shift+return"] = ActionEffect.ChangesContent,
        ["ctrl+v"] = ActionEffect.ChangesContent, ["shift+insert"] = ActionEffect.ChangesContent, ["ctrl+s"] = ActionEffect.ChangesContent,
        ["delete"] = ActionEffect.CanLoseWork, ["backspace"] = ActionEffect.CanLoseWork,
        ["ctrl+w"] = ActionEffect.CanLoseWork, ["ctrl+f4"] = ActionEffect.CanLoseWork, ["alt+f4"] = ActionEffect.CanLoseWork,
        ["ctrl+shift+w"] = ActionEffect.CanLoseWork, ["ctrl+x"] = ActionEffect.CanLoseWork, ["ctrl+z"] = ActionEffect.CanLoseWork,
        ["ctrl+y"] = ActionEffect.CanLoseWork, ["ctrl+shift+z"] = ActionEffect.CanLoseWork,
        ["alt+s"] = ActionEffect.Sends,
        ["win+r"] = ActionEffect.Risky, ["win+x"] = ActionEffect.Risky, ["win+i"] = ActionEffect.Risky, ["win+l"] = ActionEffect.Risky,
        ["ctrl+shift+escape"] = ActionEffect.Risky, ["ctrl+alt+delete"] = ActionEffect.Risky
    };

    // Words on a control, or in the description of a step, that make it ask every time.
    static readonly (ActionEffect Effect, string[] Words)[] riskWords =
    {
        (ActionEffect.Sends, new[] { "send", "submit", "post", "publish", "tweet", "reply all", "forward", "broadcast" }),
        (ActionEffect.Deletes, new[] { "delete", "remove", "discard", "empty", "erase", "wipe", "format", "destroy", "clear all" }),
        (ActionEffect.Risky, new[]
        {
            "pay", "buy", "purchase", "order", "checkout", "check out", "subscribe", "transfer", "donate",
            "install", "uninstall", "run", "allow", "grant", "enable", "disable", "reset", "restart", "shut down",
            "sign out", "log out"
        })
    };

    static readonly Dictionary<string, AppKind> apps = new(StringComparer.OrdinalIgnoreCase)
    {
        // terminals, consoles and remote shells
        ["cmd"] = AppKind.Terminal, ["powershell"] = AppKind.Terminal, ["pwsh"] = AppKind.Terminal, ["conhost"] = AppKind.Terminal,
        ["openconsole"] = AppKind.Terminal, ["windowsterminal"] = AppKind.Terminal, ["wt"] = AppKind.Terminal, ["wsl"] = AppKind.Terminal,
        ["wslhost"] = AppKind.Terminal, ["bash"] = AppKind.Terminal, ["mintty"] = AppKind.Terminal, ["alacritty"] = AppKind.Terminal,
        ["wezterm-gui"] = AppKind.Terminal, ["putty"] = AppKind.Terminal, ["kitty"] = AppKind.Terminal, ["mobaxterm"] = AppKind.Terminal,
        ["ssh"] = AppKind.Terminal, ["conemu"] = AppKind.Terminal, ["conemu64"] = AppKind.Terminal, ["tabby"] = AppKind.Terminal,
        ["terminal"] = AppKind.Terminal, ["commandprompt"] = AppKind.Terminal, ["windowspowershell"] = AppKind.Terminal,
        // sign-in, elevation and password managers
        ["consent"] = AppKind.Credential, ["credentialuibroker"] = AppKind.Credential, ["logonui"] = AppKind.Credential,
        ["keepass"] = AppKind.Credential, ["keepassxc"] = AppKind.Credential, ["1password"] = AppKind.Credential,
        ["bitwarden"] = AppKind.Credential,
        // settings and system tools
        ["systemsettings"] = AppKind.SystemTool, ["settings"] = AppKind.SystemTool, ["control"] = AppKind.SystemTool,
        ["controlpanel"] = AppKind.SystemTool, ["regedit"] = AppKind.SystemTool, ["registryeditor"] = AppKind.SystemTool,
        ["taskmgr"] = AppKind.SystemTool, ["taskmanager"] = AppKind.SystemTool, ["mmc"] = AppKind.SystemTool,
        ["msconfig"] = AppKind.SystemTool, ["sechealthui"] = AppKind.SystemTool, ["msiexec"] = AppKind.SystemTool,
        ["rundll32"] = AppKind.SystemTool, ["systempropertiesadvanced"] = AppKind.SystemTool,
        ["useraccountcontrolsettings"] = AppKind.SystemTool, ["eventvwr"] = AppKind.SystemTool, ["cleanmgr"] = AppKind.SystemTool,
        ["resmon"] = AppKind.SystemTool, ["perfmon"] = AppKind.SystemTool, ["netplwiz"] = AppKind.SystemTool,
        ["optionalfeatures"] = AppKind.SystemTool,
        // browsers
        ["msedge"] = AppKind.Browser, ["microsoftedge"] = AppKind.Browser, ["chrome"] = AppKind.Browser,
        ["googlechrome"] = AppKind.Browser, ["firefox"] = AppKind.Browser, ["brave"] = AppKind.Browser,
        ["opera"] = AppKind.Browser, ["vivaldi"] = AppKind.Browser, ["iexplore"] = AppKind.Browser, ["arc"] = AppKind.Browser,
        // mail and chat
        ["outlook"] = AppKind.Messaging, ["olk"] = AppKind.Messaging, ["thunderbird"] = AppKind.Messaging,
        ["hxoutlook"] = AppKind.Messaging, ["mail"] = AppKind.Messaging, ["slack"] = AppKind.Messaging,
        ["discord"] = AppKind.Messaging, ["teams"] = AppKind.Messaging, ["ms-teams"] = AppKind.Messaging,
        ["microsoftteams"] = AppKind.Messaging, ["whatsapp"] = AppKind.Messaging, ["telegram"] = AppKind.Messaging,
        ["signal"] = AppKind.Messaging, ["zoom"] = AppKind.Messaging, ["skype"] = AppKind.Messaging,
        // file managers
        ["explorer"] = AppKind.FileManager, ["fileexplorer"] = AppKind.FileManager, ["totalcmd"] = AppKind.FileManager,
        ["totalcmd64"] = AppKind.FileManager
    };

    // The same kinds on Linux, by program name, window class or the last part of a desktop entry's identifier.
    static readonly Dictionary<string, AppKind> linuxApps = new (AppKind Kind, string Names)[]
    {
        (AppKind.Terminal, "gnome-terminal gnome-terminal-server console kgx ptyxis konsole yakuake xterm uxterm rxvt urxvt " +
            "foot footclient xfce4-terminal mate-terminal lxterminal qterminal terminator tilix guake tilda sakura st st-256color " +
            "cool-retro-term deepin-terminal elementary-terminal pantheon-terminal terminology wezterm wezterm-gui ghostty rio warp " +
            "blackbox contour hyper wave waveterm x-terminal-emulator zutty eterm aterm xterm-256color cosmic-term remmina"),
        (AppKind.Credential, "seahorse gcr-prompter pinentry pinentry-gtk pinentry-gtk-2 pinentry-gnome3 pinentry-qt pinentry-qt5 " +
            "polkit-gnome-authentication-agent-1 polkit-kde-authentication-agent-1 polkit-mate-authentication-agent-1 lxpolkit " +
            "lxqt-policykit-agent gnome-keyring-prompt kwalletmanager kwalletmanager5 kwalletd5 kwalletd6 secrets gnome-keyring " +
            "ksshaskpass ssh-askpass gksu gksudo kdesu kdesudo enpass proton-pass"),
        (AppKind.SystemTool, "gnome-control-center systemsettings5 xfce4-settings-manager mate-control-center cinnamon-settings " +
            "lxqt-config gnome-system-monitor systemmonitor plasma-systemmonitor ksysguard gnome-disks diskutility gnome-disk-utility " +
            "gparted partitionmanager dconf-editor software gnome-software discover plasma-discover synaptic yast2 pamac-manager " +
            "gnome-tweaks tweaks firewall-config virt-manager timeshift-gtk blivet-gui gnome-initial-setup"),
        (AppKind.Browser, "firefox-esr librewolf chromium chromium-browser google-chrome google-chrome-stable brave-browser " +
            "microsoft-edge epiphany web falkon konqueror vivaldi-stable zen qutebrowser midori waterfox"),
        (AppKind.Messaging, "evolution geary kmail claws-mail telegram-desktop telegramdesktop signal-desktop fractal element " +
            "element-desktop polari hexchat dino konversation betterbird"),
        (AppKind.FileManager, "nautilus files dolphin thunar nemo caja pcmanfm pcmanfm-qt doublecmd krusader")
    }.SelectMany(row => row.Names.Split(' ').Select(name => (name, row.Kind)))
        .DistinctBy(row => row.name).ToDictionary(row => row.name, row => row.Kind, StringComparer.OrdinalIgnoreCase);

    /// The kind of a Linux app, or nothing. A command line or a password prompt wins over any other match.
    static AppKind? LinuxKind(params string?[] values)
    {
        var found = new List<AppKind>();
        foreach (string? value in values)
        {
            string key = Regex.Replace((value ?? "").Trim(), @"(?i)\.desktop$", "", RegexOptions.CultureInvariant);
            foreach (string part in new[] { key, key.Replace(" ", "-"), key.Split('.')[^1] })
                if (part.Length > 0 && (linuxApps.TryGetValue(part, out var kind) || key.Contains('.') && apps.TryGetValue(part, out kind)))
                    found.Add(kind);
        }
        return found.Count == 0 ? null : found.Contains(AppKind.Terminal) ? AppKind.Terminal :
            found.Contains(AppKind.Credential) ? AppKind.Credential : found[0];
    }

    // Parts of packaged app identities, which carry no executable name.
    static readonly (string Part, AppKind Kind)[] packages =
    {
        ("windowsterminal", AppKind.Terminal), ("immersivecontrolpanel", AppKind.SystemTool),
        ("outlookforwindows", AppKind.Messaging), ("windowscommunicationsapps", AppKind.Messaging),
        ("msteams", AppKind.Messaging), ("whatsapp", AppKind.Messaging), ("telegram", AppKind.Messaging)
    };

    static readonly HashSet<string> consoleClasses = new(StringComparer.OrdinalIgnoreCase)
        { "ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS", "PuTTY", "mintty", "VirtualConsoleClass" };

    static readonly string[] controlPanelTitles =
        { "Control Panel", "All Control Panel Items", "Programs and Features", "Network Connections", "System Properties" };

    /// What kind of app a window belongs to, from the app's name, its identity, the window's class and title.
    public static AppKind AppKindOf(string? name, string? identity, string? windowClass = null, string? windowTitle = null)
    {
        if (windowClass == "Credential Dialog Xaml Host" || windowClass == "#32770" && windowTitle == "Run") return AppKind.Credential;
        if (windowClass != null && consoleClasses.Contains(windowClass)) return AppKind.Terminal;
        static string Key(string? value) => Regex.Replace((value ?? "").Trim(), @"(?i)\.exe$|\s+", "", RegexOptions.CultureInvariant);
        string stem = identity == null ? "" : AppIdentity.Stem(identity);
        AppKind? found = null;
        foreach (string key in new[] { Key(stem), Key(identity), Key(name) })
            if (key.Length > 0 && apps.TryGetValue(key, out var kind)) { found = kind; break; }
        found ??= packages.FirstOrDefault(package => identity?.Contains(package.Part, StringComparison.OrdinalIgnoreCase) == true) is
            { Part: not null } match ? match.Kind : null;
        if (OperatingSystem.IsLinux() && LinuxKind(identity, name, windowClass) is { } linux &&
            (found == null || linux is AppKind.Terminal or AppKind.Credential)) found = linux;
        if (found == AppKind.FileManager && windowTitle != null &&
            controlPanelTitles.Any(title => windowTitle.StartsWith(title, StringComparison.OrdinalIgnoreCase)))
            return AppKind.SystemTool;
        return found ?? AppKind.Ordinary;
    }

    /// True when a request names the app by its name, its name without the maker, or its executable.
    public static bool NamesApp(string prompt, string? name, string? identity)
    {
        var names = new List<string>();
        if (!string.IsNullOrWhiteSpace(name))
        {
            names.Add(name.Trim());
            var shorter = Regex.Match(name.Trim(), @"^(?:Microsoft|Windows|Google|Mozilla)\s+(.{3,})$", RegexOptions.CultureInvariant);
            if (shorter.Success) names.Add(shorter.Groups[1].Value);
        }
        if (identity != null && AppIdentity.Stem(identity) is { Length: >= 3 } stem) names.Add(stem);
        return names.Any(app => Regex.IsMatch(prompt, @"(?<![\w])" + Regex.Escape(app) + @"(?![\w])",
            RegexOptions.IgnoreCase | RegexOptions.CultureInvariant));
    }

    /// What an action can do, from its kind, its chord or text, the words on its control and the app it lands in.
    public static ActionEffect EffectOf(ReviewFacts facts)
    {
        // A listed shortcut is a window command, a wheel scroll or the key chord it presses.
        if (facts.Kind == "shortcut")
            return Shortcut.Find(facts.Text) is { } shortcut
                ? EffectOf(facts with { Kind = shortcut.Window.Length > 0 ? shortcut.Window : shortcut.Wheel != 0 ? "scroll" : "key",
                    Text = shortcut.Chord ?? "" })
                : ActionEffect.Unknown;
        var effect = facts.Kind == "key" ? KeyEffect(facts.Text, facts.AppKind)
            : facts.Kind == "type" && (facts.Text.Contains('\n') || facts.Text.Contains('\r')) &&
              facts.AppKind is AppKind.Browser or AppKind.Messaging ? ActionEffect.Sends
            : kinds.TryGetValue(facts.Kind, out var row) ? row.Effect : ActionEffect.Unknown;
        if (effect is not (ActionEffect.Harmless or ActionEffect.ChangesContent or ActionEffect.CanLoseWork)) return effect;
        if (facts.Risk == ConsequenceCategory.OutboundSend) return ActionEffect.Sends;
        if (facts.Risk == ConsequenceCategory.PermanentDeletion) return ActionEffect.Deletes;
        if (facts.Risk is { AlwaysRequiresReview: true }) return ActionEffect.Risky;
        foreach (string? words in new[] { facts.Control, facts.Label })
            if (RiskOf(words) is { } risk) return risk;
        return effect;
    }

    /// The risk the words on a control carry, or nothing.
    public static ActionEffect? RiskOf(string? words)
    {
        if (string.IsNullOrWhiteSpace(words)) return null;
        string text = words.ToLowerInvariant();
        foreach (var (effect, list) in riskWords)
            if (list.Any(word => Regex.IsMatch(text, @"(?<![\w])" + Regex.Escape(word) + @"(?![\w])", RegexOptions.CultureInvariant)))
                return effect;
        return null;
    }

    static ActionEffect KeyEffect(string text, AppKind app)
    {
        var parts = text.ToLowerInvariant().Split('+', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        if (parts.Length == 0) return ActionEffect.Unknown;
        string key = parts[^1] switch { "enter" => "return", "esc" => "escape", "del" => "delete", "+" => "plus", var other => other };
        var modifiers = parts[..^1].Select(part => part switch
        {
            "control" or "ctl" => "ctrl", "option" => "alt", "cmd" or "command" or "meta" or "windows" or "super" => "win", _ => part
        }).Distinct().OrderBy(part => Array.IndexOf(new[] { "ctrl", "alt", "shift", "win" }, part)).ToList();
        bool strong = modifiers.Any(part => part is "ctrl" or "alt" or "win");
        // Enter sends in mail, chat and web forms, and with a modifier in many more apps.
        if (key == "return" && (strong || modifiers.Count == 0 && app is AppKind.Browser or AppKind.Messaging)) return ActionEffect.Sends;
        // So does Delete with any modifier, and Delete or Backspace among files.
        if (key is "delete" or "backspace" && (modifiers.Count > 0 || app == AppKind.FileManager)) return ActionEffect.Deletes;
        return chords.TryGetValue(string.Join("+", modifiers.Append(key)), out var effect) ? effect : ActionEffect.Unknown;
    }

    static bool Same(string? spoken, string? control)
    {
        if (spoken == null || control == null) return false;
        string a = spoken.Trim(), b = control.Trim();
        if (string.Equals(a, b, StringComparison.CurrentCultureIgnoreCase)) return true;
        return NativeControl.Digit(a) is { } digit && digit == NativeControl.Digit(b);
    }

    static bool Granted(ReviewFacts facts, ActionEffect effect) =>
        facts.App != null && (facts.Grants ?? Array.Empty<AppGrant>()).Any(grant =>
            string.Equals(grant.App, facts.App, StringComparison.OrdinalIgnoreCase) &&
            (grant.Effect == effect || effect == ActionEffect.Harmless));

    /// Decides whether an action runs, asks, or asks every time, and why. The first rule that fits wins.
    public static ReviewVerdict Decide(ReviewFacts facts)
    {
        var effect = EffectOf(facts);
        ReviewVerdict Go(string reason) => new(ReviewNeed.Proceed, reason, effect);
        ReviewVerdict Ask(string reason, bool grantable = false) => new(ReviewNeed.Ask, reason, effect, grantable);
        ReviewVerdict Always(string reason) => new(ReviewNeed.AskEveryTime, reason, effect);
        string? Override() => kinds.TryGetValue(facts.Kind, out var row) ? row.Reason : null;

        // Nothing changes, or only Airglide's own windows and folders do.
        if (effect == ActionEffect.None) return Go("nothing changes");
        if (effect == ActionEffect.OwnFiles)
            return facts.ActionsOff && entersApps.Contains(facts.Kind) ? Ask("desktop actions are off for this model")
                : Go(Override() ?? "only Airglide's own windows and folders change");
        if (effect == ActionEffect.Unknown) return Always("Airglide doesn't know this action");

        // Where input could do harm, it asks every time.
        bool input = effect is ActionEffect.Harmless or ActionEffect.ChangesContent or ActionEffect.CanLoseWork or
            ActionEffect.Sends or ActionEffect.Deletes or ActionEffect.Risky;
        // Scrolling only moves the view, even in a terminal or in Settings.
        bool keys = input && facts.Kind != "scroll";
        if (input && facts.Password) return Always("it is a password field");
        if (input && facts.AppKind == AppKind.Credential) return Always("it is a sign-in, Run or security window");
        if (keys && facts.AppKind == AppKind.Terminal) return Always("it goes into a terminal");
        if (keys && facts.AppKind == AppKind.SystemTool) return Always("it is in Settings or a system tool");
        switch (effect)
        {
            case ActionEffect.Sends: return Always("it can send something");
            case ActionEffect.Deletes: return Always("it can delete or discard something");
            case ActionEffect.Risky: return Always(Override() ?? "it can run, install, pay or change settings");
            case ActionEffect.Private: return Always(Override() ?? "it shows or reads something private");
        }

        // A selection the person just asked to use is read without asking, when the words were heard as said.
        if (effect == ActionEffect.ReadsSelection)
            return facts.Chooser == Chooser.Person ? Go("it reads the selection you asked for")
                : Ask(facts.Chooser == Chooser.Rule ? "a rule started it" : "it was heard only after a fix");
        // A model profile with desktop actions switched off asks before every action, whoever chose it.
        if (facts.ActionsOff) return Ask("desktop actions are off for this model");
        if (facts.Chooser == Chooser.PersonAfterFix) return Ask("it was heard only after a fix");
        if (facts.Chooser == Chooser.Rule && !facts.Automatic) return Ask("a rule started it");
        if (facts.Automatic) return Go("automatic actions are on");

        bool granted = facts.NamedApp && Granted(facts, effect);
        if (effect == ActionEffect.CanLoseWork)
            return granted ? Go("it is allowed for this app until you quit") : Ask("it can lose work", facts.NamedApp);

        // The person named the action and the app, and the grammar read it without a model.
        if (facts.Chooser == Chooser.Person)
        {
            if (facts.NamedApp && facts.Kind == "click" && !(facts.Unique && Same(facts.Label, facts.Control)))
                return Ask("the control found is not exactly the one you named");
            if (facts.NamedApp) return Go("you named the action and the app");
            return effect == ActionEffect.Harmless ? Go("nothing changes in the app") : Ask("you didn't name the app");
        }

        // A model chose the step. The app a model opens is not the app in front, so it is never allowed for longer.
        if (facts.RequestApproved) return Go("you allowed this request");
        if (facts.Kind == "open") return Ask("a model chose which app to open");
        if (granted) return Go("it is allowed for this app until you quit");
        return facts.NamedApp ? Ask("a model chose this step", true) : Ask("a model chose this step in an app you didn't name");
    }
}

/// What the person allowed beyond one step: apps allowed until Airglide quits, and the request a step-by-step
/// plan was allowed for. Held in memory only and never written anywhere. Used from the interface thread.
sealed class ApprovalMemory
{
    readonly List<AppGrant> grants = new();
    readonly Dictionary<Guid, (ulong Task, string App)> requests = new();

    public event Action? Changed;

    public IReadOnlyList<AppGrant> Grants => grants.ToList();

    /// The apps allowed until Airglide quits, once each, as the tray lists them.
    public IReadOnlyList<AppGrant> Apps => grants.GroupBy(grant => grant.App, StringComparer.OrdinalIgnoreCase)
        .Select(group => group.First()).ToList();

    public void Grant(AppGrant grant)
    {
        if (grants.Contains(grant)) return;
        grants.Add(grant);
        Changed?.Invoke();
    }

    /// Takes back everything allowed for one app.
    public void Revoke(string app)
    {
        if (grants.RemoveAll(grant => string.Equals(grant.App, app, StringComparison.OrdinalIgnoreCase)) > 0) Changed?.Invoke();
    }

    public void Clear()
    {
        requests.Clear();
        if (grants.Count == 0) return;
        grants.Clear();
        Changed?.Invoke();
    }

    /// Marks one task of a worker as allowed in one app. A later task of the worker starts over.
    public void Approve(Guid worker, ulong task, string app) => requests[worker] = (task, app);

    public bool Approved(Guid worker, ulong task, string? app) =>
        app != null && requests.TryGetValue(worker, out var approved) && approved.Task == task &&
        string.Equals(approved.App, app, StringComparison.OrdinalIgnoreCase);
}
