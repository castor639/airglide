using System;
using System.Linq;
using System.Text.Json.Nodes;
using System.Threading.Tasks;

namespace Airglide;

/// Shortcuts, window commands and the other actions that need no screenshot: the fixed list, the exact
/// commands that run without a model, how a model reply is read, and the review in front of each one.
/// Model replies here are fixtures written in each provider's response format.
[Collection("Everyday requests")]
public class DesktopActionsTests
{
    static readonly Profile Vision = new() { Kind = Profile.Chat, Model = "gpt-4o", ScreenContext = true, Control = true };

    static readonly Profile[] Providers =
    {
        Vision,
        new() { Kind = Profile.Anthropic, Endpoint = Profile.Endpoints[Profile.Anthropic], Model = "claude-sonnet-4", ScreenContext = true, Control = true },
        new() { Kind = Profile.Gemini, Endpoint = Profile.Endpoints[Profile.Gemini], Model = "gemini-2.5-pro", ScreenContext = true, Control = true },
        new() { Kind = Profile.Custom, Endpoint = Profile.Endpoints[Profile.Custom], Path = "output", ScreenContext = true, Control = true },
        new() { Kind = Profile.Chat, Model = "gpt-4o" },
        new() { Kind = Profile.Tools, Endpoint = Profile.Endpoints[Profile.Tools], Model = "qwen2.5-7b-instruct" },
        Profile.Local
    };

    [Fact]
    public void OnlyListedShortcutsArePressed()
    {
        Assert.All(Shortcut.All, item => Assert.False(item.Modifiers.HasFlag(KeyModifiers.Win)));
        Assert.All(Shortcut.All.Where(item => item.Key.Length > 0), item => Assert.NotNull(DesktopKeyCode.Code(item.Key)));
        Assert.All(Shortcut.All, item => Assert.Contains(item.Name, Shortcut.Contract));
        Assert.All(Shortcut.All, item => Assert.NotEqual(ActionRisk.Ask, item.Risk));
        Assert.Equal("close tab", Shortcut.Find("Ctrl+W")?.Name);
        Assert.Equal("reopen tab", Shortcut.Find("control + shift + t")?.Name);
        Assert.Equal("zoom in", Shortcut.Find("ctrl+plus")?.Name);
        Assert.Equal("previous tab", Shortcut.Find("Previous_Tab")?.Name);
        foreach (string chord in new[] { "win+d", "ctrl+alt+delete", "ctrl+shift+escape", "alt+tab", "ctrl+q", "win+r", "ctrl+alt+t", "shift+delete" })
            Assert.Null(Shortcut.Find(chord));
        Assert.Equal("Press Ctrl+W in Google Chrome to close this tab", Shortcut.Find("close tab")!.Review("Google Chrome"));
        Assert.Equal("Press Ctrl+W to close this tab", new Step("shortcut", Text: "close tab").Label);
        Assert.Equal("Minimize the Notepad window", Shortcut.Find("minimize window")!.Review("Notepad"));
        Assert.Equal("Scroll down 3 notches in Notepad", Shortcut.Find("scroll down")!.Review("Notepad"));
        Assert.Equal("Press Enter in Notepad", ReviewPolicy.Label(new Step("key", Text: "return"), "Notepad"));
        Assert.Equal(new Step("key", Text: "return"), Shortcut.Find("enter")!.AsStep());
    }

    [Theory]
    [InlineData("close this tab", "shortcut", "close tab")]
    [InlineData("Close this tab.", "shortcut", "close tab")]
    [InlineData("please open a new tab", "shortcut", "new tab")]
    [InlineData("open a new window", "shortcut", "new window")]
    [InlineData("Reopen closed tab", "shortcut", "reopen tab")]
    [InlineData("go back", "shortcut", "back")]
    [InlineData("refresh the page", "shortcut", "refresh")]
    [InlineData("scroll down", "shortcut", "scroll down")]
    [InlineData("scroll to the top", "shortcut", "top")]
    [InlineData("press enter", "key", "return")]
    [InlineData("Press escape!", "key", "escape")]
    [InlineData("copy that", "shortcut", "copy")]
    [InlineData("paste", "shortcut", "paste")]
    [InlineData("select all", "shortcut", "select all")]
    [InlineData("undo", "shortcut", "undo")]
    [InlineData("save", "shortcut", "save")]
    [InlineData("close this window", "shortcut", "close window")]
    [InlineData("minimize this window", "shortcut", "minimize window")]
    [InlineData("delete the last word", "shortcut", "delete word")]
    public void ExactCommandsRunWithoutAModel(string words, string action, string text)
    {
        Assert.Equal(new Step(action, Text: text) { Source = ActionSource.Words }, Shortcut.Parse(words));
    }

    [Theory]
    [InlineData("close the tab on the left")]
    [InlineData("close this tab and open Notepad")]
    [InlineData("explain how to close a tab")]
    [InlineData("type hello world")]
    [InlineData("click Save")]
    [InlineData("undo calendar move")]
    [InlineData("cut there")]
    [InlineData("zoom in")]
    [InlineData("save this as a note")]
    [InlineData("copy editing tips")]
    [InlineData("find hello")]
    [InlineData("go back to the first slide")]
    [InlineData("press the windows key")]
    [InlineData("press ctrl alt delete")]
    public void OtherWordsStayWithTheModel(string words) => Assert.Null(Shortcut.Parse(words));

    [Fact]
    public void RequestsForInputAreToldApartFromQuestions()
    {
        foreach (string words in new[] { "click the blue button", "close the tab with the video", "scroll the left panel down", "press ctrl+w",
                     "please open a new tab", "minimize Chrome", "copy the link", "save it", "hit the blue square" })
            Assert.True(Shortcut.NeedsDesktop(words), words);
        foreach (string words in new[] { "what is the capital of France", "summarize this page", "copy editing tips", "how do I close a tab",
                     "make a bar chart of sales", "find hello" })
            Assert.False(Shortcut.NeedsDesktop(words), words);
    }

    [Fact]
    public void EveryActionKindCarriesItsRisk()
    {
        Assert.Equal(ActionRisk.CanLoseWork, Shortcut.RiskOf(new Step("shortcut", Text: "close tab")));
        Assert.Equal(ActionRisk.CanLoseWork, Shortcut.RiskOf(new Step("shortcut", Text: "close window")));
        Assert.Equal(ActionRisk.Harmless, Shortcut.RiskOf(new Step("shortcut", Text: "reopen tab")));
        Assert.Equal(ActionRisk.ChangesContent, Shortcut.RiskOf(new Step("shortcut", Text: "paste")));
        Assert.Equal(ActionRisk.ChangesContent, Shortcut.RiskOf(new Step("key", Text: "return")));
        Assert.Equal(ActionRisk.Harmless, Shortcut.RiskOf(new Step("scroll", X: .5, Y: .5, Pixels: 120)));
        Assert.Equal(ActionRisk.ChangesContent, Shortcut.RiskOf(new Step("type", Text: "hi")));
        Assert.Equal(ActionRisk.Ask, Shortcut.RiskOf(new Step("click", Control: 1)));
        Assert.Equal(ActionRisk.Ask, Shortcut.RiskOf(new Step("unknown")));
    }

    [Fact]
    public void ShortcutsKeepTheKeyRulesOfTheReviewPolicy()
    {
        var notes = new ReviewContext("delete the last word", Profile.Chat, "Notepad", AutomaticActionsEnabled: true);
        var deletion = Assert.IsType<ReviewDecision.RequireReview>(ReviewPolicy.Evaluate(new Step("shortcut", Text: "delete word"), notes));
        Assert.Equal(ConsequenceCategory.PermanentDeletion, deletion.Request.Category);
        var terminal = new ReviewContext("copy", Profile.Chat, "WindowsTerminal", AutomaticActionsEnabled: true);
        Assert.IsType<ReviewDecision.RequireReview>(ReviewPolicy.Evaluate(new Step("shortcut", Text: "copy"), terminal));
        var asked = Assert.IsType<ReviewDecision.RequireReview>(ReviewPolicy.Evaluate(new Step("shortcut", Text: "close tab"),
            new ReviewContext("close this tab", Profile.Chat, "Google Chrome")));
        Assert.Equal("Press Ctrl+W in Google Chrome to close this tab", asked.Request.ActionLabel);
        Assert.IsType<ReviewDecision.MissingConsent>(ReviewPolicy.Evaluate(new Step("shortcut", Text: "copy"),
            new ReviewContext("copy", HasAccessibility: false)));
    }

    static Step Read(string text, bool tools = false) => ActionReply.Read(text, tools, Json.Options);

    [Fact]
    public void OneActionIsReadOutOfWordsAFenceOrAReasoningBlock()
    {
        Assert.Equal(new Step("shortcut", Text: "close tab"), Read("Sure! Here you go:\n```json\n{\"action\":\"shortcut\",\"text\":\"close tab\"}\n```\nAnything else?"));
        Assert.Equal(new Step("shortcut", Text: "close tab"), Read("<think>The user wants {\"a\":1} closed.</think>\n{\"action\":\"shortcut\",\"text\":\"close tab\"}"));
        Assert.Equal(new Step("shortcut", Text: "close tab"), Read("{\"action\":\"key\",\"text\":\"ctrl+w\"}"));
        Assert.Equal(new Step("shortcut", Text: "new tab"), Read("{\"action\":\"hotkey\",\"keys\":\"Ctrl+T\"}"));
        Assert.Equal(new Step("key", Text: "return"), Read("{\"action\":\"key\",\"text\":\"enter\"}"));
        Assert.Equal(new Step("key", Text: "return"), Read("{\"action\":\"shortcut\",\"text\":\"Enter\"}", true));
        Assert.Equal("Done it", Read("I pressed it. {\"action\":\"done\",\"message\":\"Done it\"}").Message);
        Assert.Equal("bar", Read("{\"action\":\"bar\",\"title\":\"Sales\",\"labels\":[\"A\",\"B\"],\"values\":[1,2]}").Action);
        Assert.Equal("Save", Read("{\"action\":\"click\",\"text\":\"Save\"}", true).Text);
        Assert.Throws<UserIssue>(() => Read("{\"action\":\"point\",\"x\":0.2,\"y\":0.3}", true));
    }

    [Fact]
    public void WordsAndUnknownActionsAreToldApart()
    {
        var prose = Assert.Throws<UserIssue>(() => Read("I can’t control your browser, but you can press Ctrl+W."));
        Assert.Equal(ActionReply.Incomplete, prose.Message);
        Assert.Equal(new ModelWords("I can’t control your browser, but you can press Ctrl+W.", true).Words,
            Assert.IsType<ModelWords>(prose.InnerException).Words);
        Assert.True(((ModelWords)prose.InnerException!).Prose);
        var unknown = Assert.Throws<UserIssue>(() => Read("{\"action\":\"close_tab\"}"));
        Assert.Equal("Invalid action from model. Try again.", unknown.Message);
        Assert.False(Assert.IsType<ModelWords>(unknown.InnerException).Prose);
        var two = Assert.Throws<UserIssue>(() => Read("{\"action\":\"shortcut\",\"text\":\"copy\"} then {\"action\":\"shortcut\",\"text\":\"paste\"}"));
        Assert.False(Assert.IsType<ModelWords>(two.InnerException).Prose);
        Assert.Null(Assert.Throws<UserIssue>(() => Read("  ")).InnerException);
    }

    [Fact]
    public void ANativeToolCallIsReadAsTheActionItNames()
    {
        var chat = new Profile { Kind = Profile.Chat, Model = "m" };
        Assert.Equal(new Step("shortcut", Text: "close tab"), Provider.Decode(chat,
            """{"choices":[{"finish_reason":"tool_calls","message":{"content":null,"tool_calls":[{"type":"function","function":{"name":"shortcut","arguments":"{\"text\":\"close tab\"}"}}]}}]}"""));
        var anthropic = new Profile { Kind = Profile.Anthropic, Endpoint = Profile.Endpoints[Profile.Anthropic], Model = "m" };
        Assert.Equal(new Step("shortcut", Text: "copy"), Provider.Decode(anthropic,
            """{"content":[{"type":"text","text":"Copying."},{"type":"tool_use","name":"shortcut","input":{"text":"copy"}}],"stop_reason":"tool_use"}"""));
        var gemini = new Profile { Kind = Profile.Gemini, Endpoint = Profile.Endpoints[Profile.Gemini], Model = "m" };
        Assert.Equal(new Step("open", Text: "Notepad"), Provider.Decode(gemini,
            """{"candidates":[{"content":{"parts":[{"functionCall":{"name":"open","args":{"text":"Notepad"}}}]},"finishReason":"STOP"}]}"""));
        var refusal = Assert.Throws<UserIssue>(() => Provider.Decode(chat, """{"choices":[{"message":{"refusal":"I can’t help with that.","content":null}}]}"""));
        Assert.Equal("I can’t help with that.", Assert.IsType<ModelWords>(refusal.InnerException).Words);
    }

    [Fact]
    public void AnOfflineShortcutIsReviewedThenPressedOnceInTheAppThatWasInFront() => MainActor.Run(async () =>
    {
        var (session, desktop, model) = EverydayRequests.Make(null, "Google Chrome");
        var reviews = await EverydayRequests.Drive(session, desktop, "close this tab", allow: false);
        Assert.Equal(new[] { "Press Ctrl+W in Google Chrome to close this tab" }, reviews);
        Assert.Empty(desktop.Driver.Sent);
        Assert.Equal(WorkerStatus.Cancelled, session.Current.Status);
        reviews = await EverydayRequests.Drive(session, desktop, "close this tab");
        Assert.Single(reviews);
        Assert.Equal(new[] { "keys ctrl+w" }, desktop.Driver.Sent);
        Assert.Equal("Pressed Ctrl+W in Google Chrome", session.Reply?.Text);
        await EverydayRequests.Drive(session, desktop, "scroll down");
        await EverydayRequests.Drive(session, desktop, "minimize this window");
        Assert.Equal(new[] { "keys ctrl+w", "scroll -360" }, desktop.Driver.Sent);
        Assert.Equal(new[] { "window minimize" }, desktop.Effects);
        Assert.Empty(model.Asked);
    });

    [Fact]
    public void AShortcutAllowedAfterTheWindowChangedIsNotPressed() => MainActor.Run(async () =>
    {
        var (session, desktop, _) = EverydayRequests.Make(null, "Google Chrome");
        await EverydayRequests.Drive(session, desktop, "close this tab", beforeAllowing: _ => desktop.Front = "Notepad");
        Assert.Empty(desktop.Driver.Sent);
        Assert.Equal(WorkerStatus.Failed, session.Current.Status);
        Assert.Equal("The target window or control changed after approval. Action stopped.", session.Current.Error);
    });

    [Fact]
    public void WithoutDesktopControlAShortcutAsksForThePermission() => MainActor.Run(async () =>
    {
        var (session, desktop, _) = EverydayRequests.Make(null);
        desktop.CanControl = false;
        var reviews = await EverydayRequests.Drive(session, desktop, "paste");
        Assert.Empty(reviews);
        Assert.Equal("Turn on Desktop Control in Airglide → Permissions.", session.Current.Error);
    });

    [Fact]
    public void MovieEditsRepliesAndTypingKeepTheirWords() => MainActor.Run(async () =>
    {
        var (session, desktop, _) = Sessions.Make();
        desktop.MovieMode = true;
        session.Submit("undo");
        Assert.True(session.Current.Editing);
        await session.Current.Settled(desktop.Clock);
        session.Stop();
        desktop.MovieMode = false;
        session.Submit("Can you hear me?");
        session.Submit("close it");
        Assert.Null(session.Reply);
        var (other, screen, _) = EverydayRequests.Make(null);
        var reviews = await EverydayRequests.Drive(other, screen, "type hello world");
        Assert.Equal(new[] { "Insert “hello world” in Notepad" }, reviews);
        Assert.Equal(new[] { "hello world" }, screen.Field.Inserted);
    });

    [Fact]
    public void OpenTheEditorAsksForAClipEvenWithAnEditorAppInstalled() => MainActor.Run(async () =>
    {
        var editorApp = new[] { new AppEntry("Text Editor", "org.gnome.TextEditor.desktop") };
        foreach (var installed in new[] { Array.Empty<AppEntry>(), editorApp })
            foreach (string words in new[] { "open the editor", "Please open the editor", "open movie editor", "open video editor" })
            {
                var (session, desktop, _) = Sessions.Make();
                session.Apps = () => AppCatalog.Merged(installed, Array.Empty<AppEntry>(), AppCatalog.BuiltInKnown);
                session.Submit(words);
                Assert.True(session.Current.Editing, words);
                await session.Current.Settled(desktop.Clock);
                // Without an editor window to pick a clip in, the movie editor stops here.
                Assert.Equal("No clip selected.", session.Current.Error);
                Assert.Empty(desktop.Calls);
            }
    });

    [Fact]
    public void WordsInsteadOfAnActionAreAskedForOnceMoreStrictly()
    {
        foreach (var profile in Providers)
            MainActor.Run(async () =>
            {
                var (session, desktop, model) = EverydayRequests.Make(profile, "Google Chrome");
                model.Replies.Enqueue("I can’t control your browser, but you can press Ctrl+W.");
                model.Replies.Enqueue("""{"action":"shortcut","text":"close tab"}""");
                var reviews = await EverydayRequests.Drive(session, desktop, "close the tab with the video");
                Assert.Equal(new[] { "Press Ctrl+W in Google Chrome to close this tab" }, reviews);
                Assert.Equal(new[] { "keys ctrl+w" }, desktop.Driver.Sent);
                Assert.DoesNotContain("Your last reply was not one valid action.", model.Asked[0]);
                Assert.Contains("Your last reply was not one valid action. Output only one JSON object", model.Asked[1]);
            });
    }

    [Fact]
    public void WordsTwiceForADesktopRequestSayWhyNothingHappened()
    {
        foreach (var profile in Providers)
            MainActor.Run(async () =>
            {
                var (session, desktop, model) = EverydayRequests.Make(profile, "Google Chrome");
                model.Rest = "I can’t control your browser, but you can press Ctrl+W.";
                await EverydayRequests.Drive(session, desktop, "close the tab with the video");
                Assert.Empty(desktop.Changes);
                Assert.Equal(2, model.Asked.Count);
                string shown = session.Reply?.Text ?? "";
                Assert.StartsWith("Airglide did nothing on your PC. The model only answered in words: “I can’t control your browser, but you can press Ctrl+W.”", shown);
                Assert.EndsWith("Manage Models (grid button or tray).", shown);
            });
    }

    [Fact]
    public void AQuestionAnsweredInWordsIsTheAnswer()
    {
        foreach (var profile in Providers)
            MainActor.Run(async () =>
            {
                var (session, desktop, model) = EverydayRequests.Make(profile);
                model.Rest = "Paris is the capital of France.";
                await EverydayRequests.Drive(session, desktop, "what is the capital of France");
                Assert.Equal("Paris is the capital of France.", session.Reply?.Text);
                Assert.Single(model.Asked);
            });
    }

    [Fact]
    public void AnActionAirglideDoesNotKnowIsAskedForAgainThenExplained() => MainActor.Run(async () =>
    {
        var (session, desktop, model) = EverydayRequests.Make(Vision, "Google Chrome");
        model.Rest = """{"action":"close_tab"}""";
        await EverydayRequests.Drive(session, desktop, "close the tab with the video");
        Assert.Equal(2, model.Asked.Count);
        Assert.StartsWith("Airglide did nothing on your PC. The model didn’t answer with an action Airglide knows.", session.Reply?.Text);
        Assert.Empty(desktop.Changes);
    });

    [Fact]
    public void ATextOnlyProfileActsWithoutAScreenshotAndNamesTheSwitchForTheScreen() => MainActor.Run(async () =>
    {
        var profile = new Profile { Kind = Profile.Chat, Model = "gpt-4o" };
        var (session, desktop, model) = EverydayRequests.Make(profile, "Google Chrome");
        model.Replies.Enqueue("""{"action":"shortcut","text":"close tab"}""");
        var reviews = await EverydayRequests.Drive(session, desktop, "close the tab with the video");
        Assert.Equal(new[] { "Press Ctrl+W in Google Chrome to close this tab" }, reviews);
        Assert.Equal(new[] { "keys ctrl+w" }, desktop.Driver.Sent);
        Assert.Contains("You cannot see the screen.", model.Asked[0]);
        Assert.DoesNotContain("image_url", model.Asked[0]);
        model.Replies.Enqueue("""{"action":"screen"}""");
        await EverydayRequests.Drive(session, desktop, "what is in this picture");
        Assert.Equal(Session.NoScreen, session.Current.Error);
        model.Replies.Enqueue("""{"action":"click","x":0.5,"y":0.5}""");
        await EverydayRequests.Drive(session, desktop, "hit the blue square");
        Assert.Equal(Session.NoScreen, session.Current.Error);
        Assert.Single(desktop.Driver.Sent);
    });

    [Fact]
    public void TheWindowsToolsPlannerClicksOpensAndTypesBehindReview() => MainActor.Run(async () =>
    {
        var (session, desktop, model) = EverydayRequests.Make(Profile.Local);
        model.Replies.Enqueue("""{"action":"click","text":"Save"}""");
        Assert.Equal(new[] { "Click “Save” in Notepad" }, await EverydayRequests.Drive(session, desktop, "press the save button please"));
        model.Replies.Enqueue("""{"action":"open","text":"Calculator"}""");
        Assert.Equal(new[] { "Open Calculator" }, await EverydayRequests.Drive(session, desktop, "I need the calculator"));
        model.Replies.Enqueue("""{"action":"type","text":"Dear team"}""");
        Assert.Equal(new[] { "Insert “Dear team” in Notepad" }, await EverydayRequests.Drive(session, desktop, "write Dear team here"));
        Assert.Equal(new[] { "press Save", "text Dear team", "open Calculator" }, desktop.Changes);
        Assert.Contains("close tab, new tab, new window", model.Asked[0]);
    });

    [Fact]
    public void GuidanceNamesTheSwitchThatLetsAirglideAct() => MainActor.Run(async () =>
    {
        var guide = Vision with { Control = false };
        var (session, desktop, model) = EverydayRequests.Make(guide, "Google Chrome");
        model.Replies.Enqueue("""{"action":"click","x":0.5,"y":0.5,"message":"The square"}""");
        await EverydayRequests.Drive(session, desktop, "hit the blue square");
        Assert.Equal("Guide only · Click at the pointer · " + Session.ActionsOff, session.Reply?.Text);
        Assert.Empty(desktop.Changes);
        // A shortcut needs no position on the screen and still runs behind its review.
        model.Replies.Enqueue("""{"action":"shortcut","text":"close tab"}""");
        Assert.Single(await EverydayRequests.Drive(session, desktop, "close the tab with the video"));
        Assert.Equal(new[] { "keys ctrl+w" }, desktop.Driver.Sent);
    });

    [Fact]
    public void OpeningSomethingThatIsNoAppGoesToTheModel() => MainActor.Run(async () =>
    {
        var (offline, screen, _) = EverydayRequests.Make(null);
        offline.Submit("open the file menu");
        Assert.Equal("Couldn’t find an installed app named “file menu”.", offline.Status);
        var (session, desktop, model) = EverydayRequests.Make(Vision);
        model.Replies.Enqueue("""{"action":"click","text":"File"}""");
        var reviews = await EverydayRequests.Drive(session, desktop, "open the file menu");
        Assert.Equal(new[] { "Click “File” in Notepad" }, reviews);
        Assert.Equal(new[] { "press File" }, desktop.Changes);
    });

    [Fact]
    public void ChartsAndNotesWorkWithEveryProvider()
    {
        foreach (var profile in Providers)
            MainActor.Run(async () =>
            {
                var (session, desktop, model) = EverydayRequests.Make(profile);
                model.Replies.Enqueue("""{"action":"bar","title":"Sales","labels":["North","South"],"values":[3,5]}""");
                await EverydayRequests.Drive(session, desktop, "make a bar chart of sales: north 3, south 5");
                Assert.Equal(new[] { "tool bar" }, desktop.Effects);
                Assert.True(model.Asked[0].Contains("chart actions: bar, pie, donut") || model.Asked[0].Contains("Bar chart:"));
            });
    }

    [Fact]
    public void NoModelSaysWhatWorksWithoutOne() => MainActor.Run(() =>
    {
        var (session, _, _) = EverydayRequests.Make(null);
        session.Submit("Summarize the page I have open", true);
        Assert.Equal(Session.NeedsModel, session.Status);
        Assert.Contains("close this tab", Session.NeedsModel);
        Assert.Contains("Manage Models", Session.NeedsModel);
        return Task.CompletedTask;
    });
}
