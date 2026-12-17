using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;

namespace Airglide;

/// The line between what asks and what does not, one row per rule and per example.
public class ReviewLineTests
{
    const ReviewNeed Go = ReviewNeed.Proceed, Ask = ReviewNeed.Ask, Always = ReviewNeed.AskEveryTime;

    // The person's words, read by the offline grammar. An app given is an app the request named.
    static ReviewFacts Said(string kind, string? app = null, string? control = null, string text = "", AppKind appKind = AppKind.Ordinary) =>
        new(Chooser.Person, kind, text, app != null, app ?? "Notepad", appKind, control, control);

    // A step a model chose. An app given is an app the request named.
    static ReviewFacts Model(string kind, string? app = null, string? control = null, string text = "", AppKind appKind = AppKind.Ordinary) =>
        new(Chooser.Model, kind, text, app != null, app ?? "Notepad", appKind, control, control);

    static AppGrant[] Allowed(string app, ActionEffect effect = ActionEffect.ChangesContent) => new[] { new AppGrant(app, app, effect) };

    static readonly (string Example, ReviewFacts Facts, ReviewNeed Need, string Reason, bool Grantable)[] Table =
    {
        // A. The person named the action and the app, and the offline grammar read it without a model.
        ("click 7 in Calculator", Said("click", "Calculator", "7"), Go, "you named the action and the app", false),
        ("click seven in Calculator, where the key is named 7", Said("click", "Calculator", "7") with { Label = "seven" }, Go, "you named the action and the app", false),
        ("click New tab in Microsoft Edge", Said("click", "Microsoft Edge", "New Tab", appKind: AppKind.Browser) with { Label = "New tab" }, Go, "you named the action and the app", false),
        ("point to Edit in Notepad", Said("point", "Notepad", "Edit"), Go, "nothing changes", false),
        ("paste in Notepad", Said("paste", "Notepad"), Go, "you named the action and the app", false),
        ("type in Notepad", Said("type", "Notepad", text: "hello"), Go, "you named the action and the app", false),
        ("press Enter in Notepad", Said("key", "Notepad", text: "return"), Go, "you named the action and the app", false),
        ("copy, with no app named", Said("key", text: "ctrl+c"), Go, "nothing changes in the app", false),
        ("scroll, with no app named", Said("scroll"), Go, "nothing changes in the app", false),
        ("a control that was not found by a complete search for its name", Said("click", "Microsoft Edge", "New Tab") with { Label = "New Tab", Unique = false },
            Ask, "the control found is not exactly the one you named", false),
        ("a control found for “the first one”", Said("click", "Explorer", "Documents") with { Label = "the first one" },
            Ask, "the control found is not exactly the one you named", false),

        // E. Words heard only after a fix for a likely mishearing still ask, and cannot be allowed for longer.
        ("click 7 and Calculator, read as in Calculator", Said("click", "Calculator", "7") with { Chooser = Chooser.PersonAfterFix },
            Ask, "it was heard only after a fix", false),
        ("chart select a table, read as chart selected table", Said("selection") with { Chooser = Chooser.PersonAfterFix },
            Ask, "it was heard only after a fix", false),

        // A. Airglide's own windows, and files it saves or exports into its own folders.
        ("a chart from spoken numbers", Model("bar"), Go, "only Airglide's own windows and folders change", false),
        ("make it a pie chart", Said("donut"), Go, "only Airglide's own windows and folders change", false),
        ("a first-class pie chart", Said("pie"), Go, "only Airglide's own windows and folders change", false),
        ("a note in Notepad", Said("document"), Go, "only Airglide's own windows and folders change", false),
        ("a draft of the chart as an unsent .eml file", Said("draft"), Go, "only Airglide's own windows and folders change", false),
        ("draw a clock, set it, save it", Said("canvas"), Go, "only Airglide's own windows and folders change", false),
        ("a diagram and its PNG", Said("canvas"), Go, "only Airglide's own windows and folders change", false),
        ("a movie export", Said("export"), Go, "only Airglide's own windows and folders change", false),
        ("show my files", Said("reveal"), Go, "only Airglide's own windows and folders change", false),
        ("calculate 84 * 36", Said("calculate"), Go, "only a sum is worked out, in Calculator when the words name it", false),

        // A. A selection the person just asked to use.
        ("chart selected table", Said("selection"), Go, "it reads the selection you asked for", false),
        ("a selection a rule asked for", Said("selection") with { Chooser = Chooser.Rule }, Ask, "a rule started it", false),

        // B. Allow for this app until I quit: the same kind of action, the same app identity, and only for a named app.
        ("a model's click in Calculator", Model("click", "Calculator"), Ask, "a model chose this step", true),
        ("the same, once Calculator is allowed", Model("click", "Calculator") with { Grants = Allowed("Calculator") }, Go, "it is allowed for this app until you quit", false),
        ("a model's typing, once Calculator is allowed", Model("type", "Calculator", text: "12") with { Grants = Allowed("Calculator") }, Go, "it is allowed for this app until you quit", false),
        ("a model's scrolling, once Calculator is allowed", Model("scroll", "Calculator") with { Grants = Allowed("Calculator") }, Go, "it is allowed for this app until you quit", false),
        ("another app, with Calculator allowed", Model("click", "Notepad") with { Grants = Allowed("Calculator") }, Ask, "a model chose this step", true),
        ("Calculator not named, with Calculator allowed", Model("click") with { App = "Calculator", Grants = Allowed("Calculator") },
            Ask, "a model chose this step in an app you didn't name", false),
        ("closing a tab, with only clicks allowed", Model("closeTab", "Microsoft Edge") with { Grants = Allowed("Microsoft Edge") }, Ask, "it can lose work", true),
        ("closing a tab, once closing is allowed", Model("closeTab", "Microsoft Edge") with { Grants = Allowed("Microsoft Edge", ActionEffect.CanLoseWork) },
            Go, "it is allowed for this app until you quit", false),
        ("Send, with Outlook allowed", Model("click", "Outlook", "Send", appKind: AppKind.Messaging) with { Grants = Allowed("Outlook") },
            Always, "it can send something", false),

        // C. One approval covers the next steps of the same request in the same app.
        ("a model's next step in Notepad", Model("type", text: "Shopping list") with { RequestApproved = true }, Go, "you allowed this request", false),
        ("a model's next scroll in Notepad", Model("scroll") with { RequestApproved = true }, Go, "you allowed this request", false),
        ("a model's first step in an app no one named", Model("click"), Ask, "a model chose this step in an app you didn't name", false),
        ("Enter in Slack, in an allowed request", Model("key", text: "return", appKind: AppKind.Messaging) with { RequestApproved = true },
            Always, "it can send something", false),
        ("Ctrl+W, in an allowed request", Model("key", text: "ctrl+w") with { RequestApproved = true }, Ask, "it can lose work", false),

        // D. Sending: a Send-like control, and Enter where it sends.
        ("click Send in Mail", Said("click", "Mail", "Send", appKind: AppKind.Messaging), Always, "it can send something", false),
        ("click Submit in Edge", Said("click", "Microsoft Edge", "Submit", appKind: AppKind.Browser), Always, "it can send something", false),
        ("click Post", Said("click", "Microsoft Edge", "Post"), Always, "it can send something", false),
        ("click Publish", Said("click", "Microsoft Edge", "Publish now"), Always, "it can send something", false),
        ("click Pay", Said("click", "Microsoft Edge", "Pay"), Always, "it can run, install, pay or change settings", false),
        ("click Buy now", Said("click", "Microsoft Edge", "Buy now"), Always, "it can run, install, pay or change settings", false),
        ("click Place order", Said("click", "Microsoft Edge", "Place order"), Always, "it can run, install, pay or change settings", false),
        ("Enter in a browser", Said("key", "Microsoft Edge", text: "return", appKind: AppKind.Browser), Always, "it can send something", false),
        ("Enter in a chat", Said("key", "Slack", text: "enter", appKind: AppKind.Messaging), Always, "it can send something", false),
        ("a line break typed into a chat", Model("type", "Teams", text: "See you\nthen", appKind: AppKind.Messaging), Always, "it can send something", false),
        ("Ctrl+Enter anywhere", Model("key", "Notepad", text: "ctrl+enter"), Always, "it can send something", false),
        ("a send button the review policy already saw", Model("click", "Mail") with { Risk = ConsequenceCategory.OutboundSend }, Always, "it can send something", false),
        ("a model step described as sending", Model("click", "Notepad") with { Label = "Send the list" }, Always, "it can send something", false),

        // D. Deleting or discarding.
        ("click Delete", Said("click", "File Explorer", "Delete", appKind: AppKind.FileManager), Always, "it can delete or discard something", false),
        ("click Remove", Said("click", "Notepad", "Remove"), Always, "it can delete or discard something", false),
        ("click Discard", Said("click", "Notepad", "Discard"), Always, "it can delete or discard something", false),
        ("click Empty Recycle Bin", Said("click", "File Explorer", "Empty Recycle Bin"), Always, "it can delete or discard something", false),
        ("click Format", Said("click", "Notepad", "Format"), Always, "it can delete or discard something", false),
        ("the Delete key among files", Model("key", "File Explorer", text: "delete", appKind: AppKind.FileManager), Always, "it can delete or discard something", false),
        ("Shift+Delete", Model("key", "Notepad", text: "shift+delete"), Always, "it can delete or discard something", false),

        // D. Terminals and consoles, the Run dialog, sign-in windows and password fields.
        ("type in cmd", Said("type", "cmd", text: "dir", appKind: AppKind.Terminal), Always, "it goes into a terminal", false),
        ("Enter in PowerShell", Model("key", "powershell", text: "return", appKind: AppKind.Terminal) with { RequestApproved = true }, Always, "it goes into a terminal", false),
        ("Tab in Windows Terminal", Said("key", "Windows Terminal", text: "tab", appKind: AppKind.Terminal), Always, "it goes into a terminal", false),
        ("a click in an ssh client", Said("click", "PuTTY", "OK", appKind: AppKind.Terminal), Always, "it goes into a terminal", false),
        ("typing in a terminal that is allowed until quit", Model("type", "wsl", text: "ls", appKind: AppKind.Terminal) with { Grants = Allowed("wsl") },
            Always, "it goes into a terminal", false),
        ("type in the Run dialog", Said("type", "Run", text: "cmd", appKind: AppKind.Credential), Always, "it is a sign-in, Run or security window", false),
        ("a click in a sign-in window", Model("click", "Windows Security", "OK", appKind: AppKind.Credential), Always, "it is a sign-in, Run or security window", false),
        ("type into a password field", Said("type", "Microsoft Edge", text: "hunter2") with { Password = true }, Always, "it is a password field", false),
        ("a password field in an allowed request of an allowed app", Model("type", "Microsoft Edge", text: "x") with
            { Password = true, RequestApproved = true, Grants = Allowed("Microsoft Edge") }, Always, "it is a password field", false),

        // D. An app the person did not name, when the step changes something.
        ("click File, with no app named", Said("click", control: "File"), Ask, "you didn't name the app", false),
        ("type 42, with no app named", Said("type", text: "42"), Ask, "you didn't name the app", false),
        ("a rule that clicks", Said("click", "Calculator", "7") with { Chooser = Chooser.Rule }, Ask, "a rule started it", false),

        // D. What a model chose that the person did not say: installing, running, settings, system tools.
        ("click Install", Model("click", "Microsoft Edge", "Install"), Always, "it can run, install, pay or change settings", false),
        ("click Run", Model("click", "Visual Studio Code", "Run"), Always, "it can run, install, pay or change settings", false),
        ("click Allow on a site prompt", Model("click", "Microsoft Edge", "Allow"), Always, "it can run, install, pay or change settings", false),
        ("anything in Settings", Model("click", "Settings", "Bluetooth", appKind: AppKind.SystemTool), Always, "it is in Settings or a system tool", false),
        ("the same, spelled out", Said("click", "Settings", "Bluetooth", appKind: AppKind.SystemTool), Always, "it is in Settings or a system tool", false),
        ("keys in Registry Editor", Model("key", "regedit", text: "return", appKind: AppKind.SystemTool), Always, "it is in Settings or a system tool", false),
        ("Win+R", Model("key", "Notepad", text: "win+r"), Always, "it can run, install, pay or change settings", false),
        ("run a shortcut", Said("runShortcut"), Always, "it runs a shortcut", false),
        ("reschedule, order or open a link", Said("productivity"), Always, "it changes your calendar, prepares an order or opens a link", false),

        // Private things always ask.
        ("show my task history", Said("history"), Always, "it shows your earlier tasks", false),
        ("a recap of earlier requests", Said("recap"), Always, "it shows your earlier requests", false),
        ("take a screenshot of the chart", Said("capture"), Always, "it captures the screen", false),
        ("read the selected comments aloud", Said("readAloud"), Always, "it reads your selection aloud", false),
        ("open a clip or a photo of yours", Said("openFile"), Always, "it opens a file of yours", false),
        ("play a local media file", Said("media"), Always, "it opens your own media files", false),

        // Unknown or unclassifiable actions ask every time.
        ("a kind of action with no row", Model("drag", "Notepad"), Always, "Airglide doesn't know this action", false),
        ("a key chord with no row", Said("key", "Notepad", text: "alt+tab"), Always, "Airglide doesn't know this action", false),
        ("a tool with no kind", Said(""), Always, "Airglide doesn't know this action", false),

        // New kinds as they arrive: harmless, changes content, can lose work.
        ("Ctrl+C, Ctrl+A, Ctrl+F, Ctrl+Tab by a model in a named app", Model("key", "Microsoft Edge", text: "ctrl+tab"), Ask, "a model chose this step", true),
        ("minimise a window, spelled out", Said("minimize", "Notepad"), Go, "you named the action and the app", false),
        ("Ctrl+V with no app named", Said("key", text: "ctrl+v"), Ask, "you didn't name the app", false),
        ("close the tab in Edge, spelled out", Said("closeTab", "Microsoft Edge"), Ask, "it can lose work", true),
        ("Alt+F4", Said("key", "Notepad", text: "alt+f4"), Ask, "it can lose work", true),
        ("undo", Said("undo", "Notepad"), Ask, "it can lose work", true),
        ("cut", Said("key", "Notepad", text: "ctrl+x"), Ask, "it can lose work", true),

        // Exact offline commands are the person's words. With no app named, what changes or can lose work asks once.
        ("open a new tab", Said("shortcut", text: "new tab"), Go, "nothing changes in the app", false),
        ("scroll down", Said("shortcut", text: "scroll down"), Go, "nothing changes in the app", false),
        ("refresh the page", Said("shortcut", text: "refresh"), Go, "nothing changes in the app", false),
        ("go forward is no send button", Said("shortcut", text: "forward"), Go, "nothing changes in the app", false),
        ("copy that", Said("shortcut", text: "copy"), Go, "nothing changes in the app", false),
        ("select all", Said("shortcut", text: "select all"), Go, "nothing changes in the app", false),
        ("minimize this window", Said("shortcut", text: "minimize window"), Go, "nothing changes in the app", false),
        ("paste", Said("shortcut", text: "paste"), Ask, "you didn't name the app", false),
        ("save", Said("shortcut", text: "save"), Ask, "you didn't name the app", false),
        ("press enter in Notepad, unnamed", Said("key", text: "return"), Ask, "you didn't name the app", false),
        ("press enter in Edge, unnamed", Said("key", text: "return", appKind: AppKind.Browser), Always, "it can send something", false),
        ("close this tab", Said("shortcut", text: "close tab"), Ask, "it can lose work", false),
        ("close this window", Said("shortcut", text: "close window"), Ask, "it can lose work", false),
        ("undo", Said("shortcut", text: "undo"), Ask, "it can lose work", false),
        ("press backspace", Said("key", text: "delete"), Ask, "it can lose work", false),
        ("delete the last word", Said("shortcut", text: "delete word"), Always, "it can delete or discard something", false),
        ("copy in a terminal", Said("shortcut", "WindowsTerminal", text: "copy", appKind: AppKind.Terminal), Always, "it goes into a terminal", false),
        ("a shortcut a model chose in a named app", Model("shortcut", "Microsoft Edge", text: "close tab"), Ask, "it can lose work", true),
        ("a shortcut not on the list", Model("shortcut", "Notepad", text: "win+d"), Always, "Airglide doesn't know this action", false),

        // A model that opens an app opens one that is not in front, so it asks and is never allowed for longer.
        ("a model opens Calculator", Model("open", "Calculator"), Ask, "a model chose which app to open", false),
        ("a model opens an app in an allowed request", Model("open") with { RequestApproved = true }, Go, "you allowed this request", false),

        // A model profile with desktop actions off keeps asking for every action, spelled out or not, and never for longer.
        ("click 7 in Calculator, desktop actions off", Said("click", "Calculator", "7") with { ActionsOff = true },
            Ask, "desktop actions are off for this model", false),
        ("scroll down, desktop actions off", Said("shortcut", text: "scroll down") with { ActionsOff = true },
            Ask, "desktop actions are off for this model", false),
        ("a model's shortcut, desktop actions off", Model("shortcut", "Microsoft Edge", text: "close tab") with { ActionsOff = true },
            Ask, "desktop actions are off for this model", false),
        ("a sum entered in Calculator, desktop actions off", Said("calculate") with { ActionsOff = true },
            Ask, "desktop actions are off for this model", false),
        ("a chart, desktop actions off", Said("bar") with { ActionsOff = true }, Go, "only Airglide's own windows and folders change", false),
        ("a selection asked for, desktop actions off", Said("selection") with { ActionsOff = true }, Go, "it reads the selection you asked for", false),
        ("Send, desktop actions off", Said("click", "Mail", "Send") with { ActionsOff = true }, Always, "it can send something", false),

        // The automatic switch skips ordinary input as before, never what asks every time.
        ("a model's typing with automatic actions on", Model("type", text: "x") with { Automatic = true }, Go, "automatic actions are on", false),
        ("Send with automatic actions on", Model("click", "Mail", "Send") with { Automatic = true }, Always, "it can send something", false),
        ("words heard after a fix with automatic actions on", Said("click", "Calculator", "7") with { Chooser = Chooser.PersonAfterFix, Automatic = true },
            Ask, "it was heard only after a fix", false)
    };

    [Fact]
    public void EachRowOfThePolicyDecidesAsWritten()
    {
        var wrong = Table.Select(row => (row, verdict: ReviewLine.Decide(row.Facts)))
            .Where(item => item.verdict.Need != item.row.Need || item.verdict.Reason != item.row.Reason ||
                item.verdict.Grantable != item.row.Grantable)
            .Select(item => $"{item.row.Example}: {item.verdict.Need}, {item.verdict.Reason}, grantable {item.verdict.Grantable}")
            .ToList();
        Assert.Empty(wrong);
        Assert.True(Table.Length >= 120);
    }

    // Every listed shortcut and window command, with what it can do. The shortcut list's own risk is the starting point;
    // Ctrl+Backspace deletes and Backspace can lose work, as the key rules already said.
    [Fact]
    public void EveryListedShortcutHasAnEffect()
    {
        var expected = new Dictionary<string, ActionEffect>
        {
            ["close tab"] = ActionEffect.CanLoseWork, ["new tab"] = ActionEffect.Harmless, ["new window"] = ActionEffect.Harmless,
            ["reopen tab"] = ActionEffect.Harmless, ["next tab"] = ActionEffect.Harmless, ["previous tab"] = ActionEffect.Harmless,
            ["back"] = ActionEffect.Harmless, ["forward"] = ActionEffect.Harmless, ["refresh"] = ActionEffect.Harmless,
            ["copy"] = ActionEffect.Harmless, ["paste"] = ActionEffect.ChangesContent, ["cut"] = ActionEffect.CanLoseWork,
            ["select all"] = ActionEffect.Harmless, ["undo"] = ActionEffect.CanLoseWork, ["redo"] = ActionEffect.CanLoseWork,
            ["save"] = ActionEffect.ChangesContent, ["find"] = ActionEffect.Harmless, ["zoom in"] = ActionEffect.Harmless,
            ["zoom out"] = ActionEffect.Harmless, ["close window"] = ActionEffect.CanLoseWork, ["page up"] = ActionEffect.Harmless,
            ["page down"] = ActionEffect.Harmless, ["top"] = ActionEffect.Harmless, ["bottom"] = ActionEffect.Harmless,
            ["new line"] = ActionEffect.ChangesContent, ["delete word"] = ActionEffect.Deletes, ["enter"] = ActionEffect.ChangesContent,
            ["escape"] = ActionEffect.Harmless, ["tab"] = ActionEffect.Harmless, ["backspace"] = ActionEffect.CanLoseWork,
            ["scroll down"] = ActionEffect.Harmless, ["scroll up"] = ActionEffect.Harmless,
            ["minimize window"] = ActionEffect.Harmless, ["maximize window"] = ActionEffect.Harmless
        };
        Assert.Equal(expected.Keys.Order(), Shortcut.All.Select(shortcut => shortcut.Name).Order());
        var wrong = Shortcut.All.Select(shortcut => (shortcut.Name, Effect: ReviewLine.EffectOf(new ReviewFacts(Chooser.Person, "shortcut", shortcut.Name))))
            .Where(item => item.Effect != expected[item.Name]).Select(item => $"{item.Name}: {item.Effect}").ToList();
        Assert.Empty(wrong);
        // Enter and the plain keys travel as key steps, and read the same there.
        Assert.Equal(ActionEffect.ChangesContent, ReviewLine.EffectOf(new ReviewFacts(Chooser.Person, "key", "return")));
        Assert.Equal(ActionEffect.Sends, ReviewLine.EffectOf(new ReviewFacts(Chooser.Person, "shortcut", "enter", AppKind: AppKind.Messaging)));
    }

    [Fact]
    public void AppsAreKnownByTheirExecutableTheirPackageAndTheirWindow()
    {
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("Windows Command Processor", @"C:\Windows\System32\cmd.exe", "ConsoleWindowClass"));
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", "CASCADIA_HOSTING_WINDOW_CLASS"));
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("Windows PowerShell", @"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"));
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("PuTTY", @"C:\Tools\putty.exe", "PuTTY"));
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("wsl", null));
        Assert.Equal(AppKind.Credential, ReviewLine.AppKindOf("Windows Explorer", @"C:\Windows\explorer.exe", "#32770", "Run"));
        Assert.Equal(AppKind.Credential, ReviewLine.AppKindOf("Windows Security", @"C:\Windows\System32\CredentialUIBroker.exe"));
        Assert.Equal(AppKind.SystemTool, ReviewLine.AppKindOf("Settings", AppIdentity.Settings));
        Assert.Equal(AppKind.SystemTool, ReviewLine.AppKindOf("Registry Editor", @"C:\Windows\regedit.exe"));
        Assert.Equal(AppKind.SystemTool, ReviewLine.AppKindOf("Task Manager", @"C:\Windows\System32\Taskmgr.exe"));
        Assert.Equal(AppKind.SystemTool, ReviewLine.AppKindOf("Windows Explorer", @"C:\Windows\explorer.exe", "CabinetWClass", "Control Panel\\All Control Panel Items"));
        Assert.Equal(AppKind.FileManager, ReviewLine.AppKindOf("Windows Explorer", @"C:\Windows\explorer.exe", "CabinetWClass", "Documents"));
        Assert.Equal(AppKind.Browser, ReviewLine.AppKindOf("Microsoft Edge", @"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"));
        Assert.Equal(AppKind.Messaging, ReviewLine.AppKindOf("Outlook", "Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows"));
        Assert.Equal(AppKind.Messaging, ReviewLine.AppKindOf("Slack", @"C:\Users\Ana\AppData\Local\slack\slack.exe"));
        Assert.Equal(AppKind.Ordinary, ReviewLine.AppKindOf("Calculator", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        Assert.Equal(AppKind.Ordinary, ReviewLine.AppKindOf("Notepad", @"C:\Windows\System32\notepad.exe", "Notepad"));
    }

    [Fact]
    public void ARequestNamesAnAppByItsNameOrItsShortName()
    {
        Assert.True(ReviewLine.NamesApp("In Notepad, write Shopping list", "Notepad", @"C:\Windows\notepad.exe"));
        Assert.True(ReviewLine.NamesApp("open a new tab in Edge", "Microsoft Edge", @"C:\Edge\msedge.exe"));
        Assert.True(ReviewLine.NamesApp("in msedge open a tab", "Microsoft Edge", @"C:\Edge\msedge.exe"));
        Assert.False(ReviewLine.NamesApp("write Shopping list as a heading", "Notepad", @"C:\Windows\notepad.exe"));
        Assert.False(ReviewLine.NamesApp("open notepads", "Notepad", null));
        Assert.False(ReviewLine.NamesApp("anything", null, null));
    }

    [Fact]
    public void ApprovalsStayInMemoryAndCanBeTakenBack()
    {
        var memory = new ApprovalMemory();
        int changes = 0;
        memory.Changed += () => changes++;
        memory.Grant(new AppGrant("calc", "Calculator", ActionEffect.ChangesContent));
        memory.Grant(new AppGrant("calc", "Calculator", ActionEffect.ChangesContent));
        memory.Grant(new AppGrant("calc", "Calculator", ActionEffect.CanLoseWork));
        memory.Grant(new AppGrant("notepad", "Notepad", ActionEffect.ChangesContent));
        Assert.Equal(new[] { "Calculator", "Notepad" }, memory.Apps.Select(grant => grant.Name));
        Assert.Equal(3, changes);
        memory.Revoke("CALC");
        Assert.Equal(new[] { "Notepad" }, memory.Apps.Select(grant => grant.Name));

        var worker = Guid.NewGuid();
        memory.Approve(worker, 4, "notepad");
        Assert.True(memory.Approved(worker, 4, "Notepad"));
        Assert.False(memory.Approved(worker, 5, "notepad"));
        Assert.False(memory.Approved(worker, 4, "calc"));
        Assert.False(memory.Approved(Guid.NewGuid(), 4, "notepad"));
        memory.Clear();
        Assert.Empty(memory.Grants);
        Assert.False(memory.Approved(worker, 4, "notepad"));
    }

    [Fact]
    public async Task AllowingTheAppIsOnlyAChoiceWhereTheReviewOffersIt()
    {
        var gate = new ReviewGate();
        var context = new ReviewContext(Prompt: "In Calculator, add 12", Provider: Profile.Chat, AppName: "Calculator",
            BundleIdentifier: "calc") { NamedApp = true };
        var offered = Assert.IsType<ReviewDecision.RequireReview>(ReviewPolicy.Evaluate(new Step("click", X: .5, Y: .5), context)).Request;
        Assert.Equal(new ReviewOption[] { new ReviewOption.ApproveOnce(), new ReviewOption.AllowForApp(), new ReviewOption.Dismiss() }, offered.Options);
        Assert.Equal(new AppGrant("calc", "Calculator", ActionEffect.ChangesContent), offered.Grant);
        Assert.Equal("Allow for this app until I quit", new ReviewOption.AllowForApp().Title);
        var wait = gate.RequestApproval(offered);
        Assert.True(gate.Resolve(offered.Id, new ReviewResolutionInput.ExplicitApprove(ApprovalSource.KeyboardShortcut, ForApp: true)));
        Assert.True(Assert.IsType<ApprovalResolution.Approved>(await wait).Ticket.ForApp);

        var send = Assert.IsType<ReviewDecision.RequireReview>(ReviewPolicy.Evaluate(new Step("click", X: .5, Y: .5, Message: "Send"), context)).Request;
        Assert.Null(send.Grant);
        wait = gate.RequestApproval(send);
        Assert.False(gate.Resolve(send.Id, new ReviewResolutionInput.ExplicitApprove(ApprovalSource.ButtonClick, ForApp: true)));
        Assert.True(gate.Resolve(send.Id, new ReviewResolutionInput.ExplicitApprove(ApprovalSource.ButtonClick)));
        Assert.False(Assert.IsType<ApprovalResolution.Approved>(await wait).Ticket.ForApp);
    }

    [Fact]
    public void LinuxTerminalsAndPasswordPromptsAlwaysAsk()
    {
        if (!OperatingSystem.IsLinux()) return;
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("Terminal", "org.gnome.Terminal.desktop", "gnome-terminal-server"));
        Assert.Equal(AppKind.Terminal, ReviewLine.AppKindOf("Konsole", "org.kde.konsole.desktop", "konsole"));
        Assert.Equal(AppKind.Credential, ReviewLine.AppKindOf("Polkit", "polkit-gnome-authentication-agent-1"));
        Assert.Equal(AppKind.SystemTool, ReviewLine.AppKindOf("Settings", "org.gnome.Settings.desktop", "gnome-control-center"));
        Assert.Equal(AppKind.Browser, ReviewLine.AppKindOf("Firefox", "firefox-esr.desktop", "firefox-esr"));

        var terminalCtx = new ReviewContext(
            Prompt: "type ls",
            Provider: Profile.Chat,
            AppName: "Terminal",
            BundleIdentifier: "org.gnome.Terminal.desktop",
            WindowClass: "gnome-terminal-server",
            AutomaticActionsEnabled: true);
        var decision = ReviewPolicy.Evaluate(new Step("type", Text: "ls"), terminalCtx);
        var req = Assert.IsType<ReviewDecision.RequireReview>(decision).Request;
        Assert.Null(req.Grant);
    }
}
