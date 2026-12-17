namespace Airglide;

// One private pipe per GTK application. No listening socket, credential file,
// shell command or model-provided filename. GTK owns every desktop permission.
record Request(string Op, string Words = "", Profile? Profile = null, string Key = "",
    byte[]? Image = null, string[]? Previous = null, Step[]? Performed = null,
    byte[]? Audio = null, string Model = "", string? Language = null);

sealed class LinuxSession
{
    readonly Tools tools = new();
    readonly VisualTools visuals = new();
    readonly EditingTools edits = new(Path.Combine(Tools.OutputFolder!, "Canvas-" + Guid.NewGuid().ToString("N")[..8]),
        headlessMovie: true);
    Reply? last;
    Step? pending;

    public async Task<object> Run(Request request)
    {
        string words = request.Words.Trim();
        var approved = pending;
        pending = null;
        switch (request.Op)
        {
            case "ping": return new { ready = true };
            case "validate":
                _ = (request.Profile ?? throw new UserIssue("Choose a model.")).Url;
                return new { ready = true };
            case "transcribe":
                if (request.Audio is not { Length: >= 3200 and <= 1920000 } raw || raw.Length % 2 != 0)
                    throw new UserIssue("Record between 0.1 and 60 seconds of audio.");
                if (!File.Exists(request.Model)) throw new UserIssue("Choose a whisper.cpp model file in Settings.");
                var samples = new float[raw.Length / 2];
                for (int i = 0; i < samples.Length; i++)
                    samples[i] = BitConverter.ToInt16(raw, 2 * i) / 32768f;
                var text = await LocalSpeech.Transcribe(samples, 16000, request.Model, request.Language);
                return new { transcript = text };
            case "approve" when approved != null:
                return Apply(approved);
            case "table":
                return Apply(ChartText.Table(words));
            case "local":
                if (words.Length is 0 or > 16000) throw new UserIssue("Enter up to 16,000 characters.");
                return await Local(words);
            case "model":
                Profile profile = request.Profile ?? throw new UserIssue("Select a model in Settings.");
                byte[] image = request.Image ?? [];
                if (image.Length != 0 && !profile.UsesScreen) throw new UserIssue("Screen sharing is off.");
                var step = await new Provider(profile, request.Key).LinuxStep(words, image,
                    request.Previous ?? [], request.Performed ?? []);
                if (step.Input && !profile.Control) throw new UserIssue("Desktop control is off. Enable it in Settings to review an action.");
                if (step.Control != null || (step.Action == "click" && step.X != null && step.Text.Length != 0))
                    throw new UserIssue("Specify either a visible label or a position in the screenshot.");
                if ((step.X != null || step.Action is "point" or "highlight" or "scroll") && image.Length == 0)
                    throw new UserIssue("Share a screen before using coordinates.");
                if (step.Action == "screen") throw new UserIssue("Enable Share screen for this request and try again.");
                if (step.Action == "document" || Tools.Charts.Contains(step.Action))
                {
                    if (step.Action == "document" && step.Text.Length > 64000)
                        throw new UserIssue("The note is too long.");
                    string summary = step.Text;
                    if (step.Action != "document")
                    {
                        var chart = tools.Chart(step);
                        summary = string.Join("\n", chart.Labels.Zip(chart.Values, (l, v) => $"{l}    {v}"));
                    }
                    pending = step;
                    return new { review = step, summary };
                }
                return Apply(step);
            default: throw new UserIssue("The request expired. Please try again.");
        }
    }

    async Task<object> Local(string words)
    {
        if (last?.Edit(words) is { } edit) return Apply(edit);
        if (Tools.Direct(words) is { } direct) return Apply(direct);
        if (Shortcut.Parse(words) is { } keys) return Apply(keys);
        if (Regex.IsMatch(words, @"(?i)^summari[sz]e (the |this )?chart$")) return Apply(tools.Summary());
        if (Regex.Match(words, @"(?i)^(?:draft|email|mail)(?: an? email with)? (?:the |this )?chart to (\S+@\S+)$") is { Success: true } match)
        {
            var draft = tools.DraftChart(match.Groups[1].Value);
            return Answer($"Saved an unsent draft for {draft.Recipient}.", draft.DraftURL);
        }
        if (VisualIntent.Parse(words) is { } intent &&
            intent is not (VisualIntent.CountdownReference or VisualIntent.RecordRegionVideo or
                VisualIntent.CaptureRegion or VisualIntent.TransferLastCaptureToMail))
        {
            var before = visuals.LastArtifactURL;
            string result = await visuals.Perform(words, default);
            byte[]? preview = intent is VisualIntent.AddDiagramTopic or VisualIntent.ReviseDiagramTopic
                ? ChartArtRenderer.RenderPNG(new DiagramArt(visuals.Diagram)).Data : null;
            return Answer(result, before != visuals.LastArtifactURL ? visuals.LastArtifactURL : null, preview);
        }
        if (edits.ReviewKind(words) == "canvas" && !Regex.IsMatch(words, "(?i)shortcut|rss"))
        {
            string result = await edits.Perform(words, default);
            return edits.ActiveDomain switch
            {
                EditingDomain.Vector => Answer(result, edits.Vector.IsModified ? null : edits.Vector.SavedURL,
                    Encoding.UTF8.GetBytes(edits.Vector.ToSVG())),
                EditingDomain.Shader => Answer(result, edits.Shader.IsModified ? null : edits.Shader.SavedURL,
                    edits.Shader.LastPreviewPNG),
                _ => Answer(result)
            };
        }
        if (Regex.Match(words, @"(?i)^(open|click|type) (.+)$") is { Success: true } input)
        {
            var step = new Step(input.Groups[1].Value.ToLowerInvariant(), Text: input.Groups[2].Value);
            if (Shortcut.Plain(step)) return Apply(step);
        }
        if (words.Equals("help", StringComparison.OrdinalIgnoreCase))
            return Answer("Try “calculate 24*7”, “draw a clock”, “write a note saying Hello”, “bar chart with May 10, June 14” or “open Firefox”. Choose a model in Settings for conversation.");
        return new { needsModel = true };
    }

    object Apply(Step step)
    {
        if (step.Input)
        {
            var key = step.Action == "shortcut" ? Shortcut.Find(step.Text) : null;
            return new { input = step, chord = key?.Chord, wheel = key?.Wheel, window = key?.Window };
        }
        switch (step.Action)
        {
            case "point": case "highlight": return new { mark = step };
            case "done":
                if (step.Dismiss == true) { last = null; return new { dismiss = true }; }
                if (step.Restyle == true && last != null)
                    return Answer(last.Text, style: last.Style.Apply(step.Style ?? new()), replace: true);
                return Answer(step.Message, style: step.Style);
            case "answer": return Answer(tools.KeepAnswer(step));
            case "calculate": return Answer(tools.KeepCalculation(step).Result);
            case "document":
                var note = tools.KeepDocument(step);
                return Answer($"Saved {note.Title}.", note.Url);
            case "reveal": return new { reveal = Tools.AirglideOutputFolder() };
            case "bar": case "pie": case "donut":
                var chart = tools.Chart(step);
                if (chart.Labels.Any(label => label == null || label.Length > 160))
                    throw new UserIssue("Use shorter chart labels.");
                var png = ChartArtRenderer.RenderPNG(new ChartArt(chart)).Data;
                return Answer(tools.Shown(chart), tools.KeepChart(step, chart, png));
            default: throw new UserIssue("Unsupported action.");
        }
    }

    object Answer(string message, string? file = null, byte[]? preview = null, ReplyStyle? style = null, bool replace = false)
    {
        last = new Reply(message) { Style = new ReplyStyle().Apply(style ?? new()) };
        var s = last.Style;
        return new { message, file, preview, replace, style = new { s.Bold, s.Italic, s.Underline, s.Size,
            color = $"#{s.Ink:X6}", background = $"#{s.Fill:X6}" } };
    }
}

static class Program
{
    static async Task Main()
    {
        Tools.OutputFolder = Environment.GetEnvironmentVariable("AIRGLIDE_OUTPUT") ?? Path.Combine(Tools.Downloads, "Airglide");
        ChartArtRenderer.Platform = Renderer.Render;
        var session = new LinuxSession();
        while (await Console.In.ReadLineAsync() is { } line)
        {
            try
            {
                var request = Json.Decode<Request>(line) ?? throw new UserIssue("Invalid request.");
                Console.WriteLine(Json.Encode(await session.Run(request)));
            }
            catch (Exception error)
            {
                string message = error switch
                {
                    UserIssue issue => issue.Message,
                    HttpRequestException => "Could not reach the model. Check the endpoint and connection.",
                    IOException or UnauthorizedAccessException => "Check the file location and permissions.",
                    DllNotFoundException => "Install librsvg and GdkPixbuf for graphics support.",
                    _ => "Could not process this request."
                };
                Console.WriteLine(Json.Encode(new { error = message }));
            }
        }
    }
}
