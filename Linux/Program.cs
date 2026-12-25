namespace Airglide;

static class Program
{
    static void InstallHooks()
    {
        Tools.OutputFolder = Environment.GetEnvironmentVariable("AIRGLIDE_OUTPUT") ?? Path.Combine(Tools.Downloads, "Airglide");
        Desktop.LiveDriver = () => new LinuxDriver();
        AppCatalog.Index = Apps.Live;
        ChartArtRenderer.Platform = Renderer.Render;
        VisualTools.LiveCapture = () => new Capture.Provider();
        DisplayTopology.System = () => Platform.Displays;
        SystemPrimaryFocusProbe.Live = () => Platform.Front is { } front
            ? new PrimaryFocusSnapshot(front.Pid, Apps.Bundle(front), Apps.Name(front))
            : default;
        PhotoDocument.Decoder = Renderer.Decode;
        HumanTakeoverMonitor.LiveProbe = () => new PersonProbe();
        PermissionsCoordinator.LiveClient = () => new LinuxPermissions();
        ProductivityTools.DefaultHost = () => new LinuxProductivityHost();
        Provider.ReadKey = Keyring.Read;
        ProfileSetupModel.DefaultKeyStore = () => new Keyring.Store();
        Studio.Desk = studio => new MovieDesk(studio);
    }

    static int Main(string[] args)
    {
        InstallHooks();
        var loop = new MainLoop();
        SynchronizationContext.SetSynchronizationContext(loop);
        var launch = args.Contains("--local") ? Profile.Local : null;
        using var app = new App(loop, launch);

        var reader = new Thread(() =>
        {
            try
            {
                using var input = new StreamReader(Console.OpenStandardInput(), new UTF8Encoding(false));
                while (input.ReadLine() is { } line)
                {
                    if (string.IsNullOrWhiteSpace(line)) continue;
                    try
                    {
                        if (JsonNode.Parse(line) is not JsonObject packet) continue;
                        // Answers to Shell.Ask resolve off the main loop so awaiting Ask never blocks itself.
                        if (packet["reply"]?.GetValue<int>() is { } id)
                        {
                            Shell.Answer(id, packet["value"]);
                            continue;
                        }
                        loop.Post(() => app.Handle(packet));
                    }
                    catch (JsonException e)
                    {
                        Log.Write(e);
                    }
                }
            }
            catch (IOException) { }
            finally
            {
                loop.Post(() =>
                {
                    app.Dispose();
                    loop.Quit();
                });
            }
        })
        {
            IsBackground = true,
            Name = "shell-stdin"
        };

        reader.Start();
        Shell.Send("ready", new { wayland = Platform.Wayland, pid = Environment.ProcessId });
        loop.Run();
        return 0;
    }
}
