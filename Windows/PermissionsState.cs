using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Windows.Automation;
using NAudio.Wave;
using Drawing = System.Drawing;

namespace Airglide;

// The Windows half of the permission client. Every gate is read from Windows itself:
// nothing here is remembered as granted.
sealed partial class LivePermissionClient : PermissionClient
{
    const uint ShortcutModifiers = 0x4003; // Ctrl+Alt, no repeat
    const uint ShortcutKey = 0x47; // G
    const int ShortcutProbe = 0x51D;

    /// Set by the bar so the shortcut row reports its own registration. Without it the client probes Windows.
    public static Func<bool>? ShortcutRegistered { get; set; }
    /// Set by the bar so "Try Again" takes the shortcut for the bar itself.
    public static Func<bool>? RetryShortcut { get; set; }

    /// Starts programs and opens pages. Checks replace it to see what would be started.
    public Action<ProcessStartInfo> Launch { get; set; } = info => { using var started = Process.Start(info); };
    /// Ends this instance after a relaunch was handed off.
    public Action Quit { get; set; } = () => Application.Current?.Shutdown();
    /// Installs the speech files. Returns once the installer has finished or was given up on.
    public Func<CancellationToken,Task>? Installer { get; set; }
    /// How long the speech installer may run before Airglide stops waiting for it.
    public TimeSpan InstallTimeout { get; set; } = TimeSpan.FromMinutes(15);

    readonly UserDefaults defaults;
    bool microphoneFailed;
    // Shared by every client, so a new coordinator reuses what the last probe read.
    sealed record Reach(DateTime At,bool Reachable,string Elevated);
    static volatile Reach? desktop;

    public LivePermissionClient(UserDefaults? defaults = null) => this.defaults = defaults ?? UserDefaults.Standard;

    [ModuleInitializer]
    internal static void Register() => PermissionsCoordinator.LiveClient = () => new LivePermissionClient();

    public static string RuntimeFolder => Path.Combine(AppContext.BaseDirectory,"runtime");
    static string InstallerScript => Path.Combine(AppContext.BaseDirectory,"Get-Media.ps1");

    public PermissionSnapshot Snapshot(bool requestedScreen,bool requestedControl)
    {
        var readings = MicrophoneAccess.Read();
        bool device = readings.HasDevice;
        var microphone = MicrophoneAccess.Grant(MicrophoneAccess.Evaluate(readings));
        if (microphone.IsGranted && microphoneFailed) microphone = PermissionGrant.NeedsSettings;
        var (reach,elevated) = DesktopReach();
        return new PermissionSnapshot(
            ScreenRecording: CanCapture(new Drawing.Size(8,8)),
            Accessibility: reach,
            Microphone: microphone,
            SpeechRecognition: MapSpeech(HasTranscriber(),HasSpeechModel(),defaults.Bool(PermissionsCoordinator.RequestedSpeechKey)),
            RequestedScreen: requestedScreen,
            RequestedControl: requestedControl)
        {
            InputDevice = device,
            MicrophoneReadings = readings,
            Build = MicrophoneAccess.Build,
            CaptureExclusion = SupportsCaptureExclusion,
            ElevatedApps = elevated,
            Shortcut = ShortcutAvailable() ? PermissionGrant.Granted : PermissionGrant.NeedsSettings
        };
    }

    // Microphone

    /// The consent Windows holds for desktop apps, read the way the microphone privacy page writes it.
    public static PermissionGrant MicrophoneConsent(bool inputDevice) =>
        MicrophoneAccess.Grant(MicrophoneAccess.Evaluate(MicrophoneAccess.Read() with { HasDevice = inputDevice }));

    public static bool HasInputDevice() => MicrophoneAccess.Live.HasCaptureDevice();

    /// Desktop apps get no consent dialog. Asking means opening the device once, and showing the privacy page when Windows refuses.
    public async Task RequestMicrophone()
    {
        microphoneFailed = false;
        bool device = HasInputDevice();
        var consent = MicrophoneConsent(device);
        if (consent == PermissionGrant.Denied || consent == PermissionGrant.Restricted)
        {
            OpenSettings(PermissionKind.Microphone.SettingsPane);
            return;
        }
        if (!device) return;
        var open = Task.Run(() =>
        {
            using var input = new WaveInEvent { WaveFormat = new WaveFormat(16000,16,1), BufferMilliseconds = 20 };
            input.StartRecording();
            Thread.Sleep(120);
            input.StopRecording();
        });
        try
        {
            // A driver that never answers must not hold setup up.
            if (await Task.WhenAny(open,Task.Delay(3000)) != open) microphoneFailed = true;
            else await open;
        }
        catch (Exception) { microphoneFailed = true; }
        if (microphoneFailed) OpenSettings("sound");
    }

    // Speech runtime

    static bool OnPath(string file)
    {
        if (File.Exists(Path.Combine(RuntimeFolder,file))) return true;
        foreach (string dir in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(';',StringSplitOptions.RemoveEmptyEntries))
        {
            try
            {
                string full = Path.Combine(dir.Trim('"'),file);
                if (Path.IsPathFullyQualified(full) && File.Exists(full)) return true;
            }
            catch (ArgumentException) { }
        }
        return false;
    }

    public static bool HasTranscriber() => OnPath("whisper-cli.exe");
    public static bool HasSpeechModel() =>
        File.Exists(Program.Option("--whisper") ?? Path.Combine(RuntimeFolder,"ggml-base.en.bin"));

    /// Installs the Whisper files with the script that ships beside Airglide, or shows where they go.
    // One installer for the whole app: a second request waits for the run already going instead of starting another.
    static Task? installing;
    static readonly object installGate = new();
    /// Whether the speech files are being installed right now.
    public static bool Installing { get { lock (installGate) return installing is { IsCompleted: false }; } }

    public Task RequestRecognition()
    {
        defaults.Set(true,PermissionsCoordinator.RequestedSpeechKey);
        if (HasTranscriber() && HasSpeechModel()) return Task.CompletedTask;
        lock (installGate)
        {
            if (installing is { IsCompleted: false } running) return running;
            return installing = Install();
        }
    }

    async Task Install()
    {
        using var limit = new CancellationTokenSource(InstallTimeout);
        try
        {
            if (Installer != null) await Installer(limit.Token);
            else if (File.Exists(InstallerScript)) await RunInstaller(limit.Token);
            else OpenSettings(PermissionKind.SpeechRecognition.SettingsPane);
        }
        catch (Exception e) when (e is OperationCanceledException or Win32Exception or InvalidOperationException or IOException)
        {
            OpenSettings(PermissionKind.SpeechRecognition.SettingsPane);
        }
    }

    // The installer runs in its own console so its download progress and any failure stay visible.
    static async Task RunInstaller(CancellationToken token)
    {
        var info = new ProcessStartInfo("powershell.exe") { UseShellExecute = true, WorkingDirectory = AppContext.BaseDirectory };
        foreach (string argument in new[]{"-NoProfile","-ExecutionPolicy","Bypass","-File",InstallerScript,"-Whisper"})
            info.ArgumentList.Add(argument);
        using var process = Process.Start(info) ?? throw new InvalidOperationException("The installer did not start.");
        await process.WaitForExitAsync(token);
    }

    // Screen capture

    /// Windows 10 version 2004 and later can leave a window out of captures.
    public static bool SupportsCaptureExclusion => Environment.OSVersion.Version.Build >= 19041;

    static bool CanCapture(Drawing.Size size)
    {
        try
        {
            var origin = Forms.Screen.PrimaryScreen?.Bounds.Location ?? Drawing.Point.Empty;
            using var bitmap = new Drawing.Bitmap(size.Width,size.Height);
            using var graphics = Drawing.Graphics.FromImage(bitmap);
            graphics.CopyFromScreen(origin,Drawing.Point.Empty,size);
            return true;
        }
        catch (Exception e) when (e is Win32Exception or ArgumentException or ExternalException) { return false; }
    }

    /// Takes one full capture of the main display, the same way a request with screen context does.
    public bool RequestScreenRecording() =>
        CanCapture(Forms.Screen.PrimaryScreen?.Bounds.Size ?? new Drawing.Size(8,8));

    // A live frame needs only the capture or control gate. Use the same probes
    // as Snapshot, without reopening audio, speech and hotkey checks per frame.
    internal bool ControlAvailable() => InputDesktopOpen() && DesktopReach().reach;
    internal static bool CaptureAvailable() => InputDesktopOpen() && CanCapture(new Drawing.Size(8,8));

    // Desktop control

    /// UI Automation must answer and the input desktop must be ours. Elevated apps are listed, not counted as a refusal,
    /// because every other window still accepts input.
    /// The first answer is read at once. After that the last answer is returned while one probe at a time
    /// reads a fresh one off the interface thread, and Updated is raised there when it has.
    (bool reach,string elevated) DesktopReach()
    {
        if (desktop is not { } known) return Probe();
        if ((DateTime.UtcNow - known.At).TotalSeconds >= 2 && Interlocked.CompareExchange(ref probing,1,0) == 0)
        {
            var dispatcher = Application.Current?.Dispatcher;
            Task.Run(() =>
            {
                try { Probe(); }
                finally { Interlocked.Exchange(ref probing,0); }
                dispatcher?.BeginInvoke(() => Updated?.Invoke());
            });
        }
        return (known.Reachable,known.Elevated);
    }

    (bool reach,string elevated) Probe()
    {
        bool reach = InputDesktopOpen() && AutomationAnswers();
        string elevated = IsElevated(Environment.ProcessId) == true ? "" : ElevatedSummary(ElevatedWindows());
        desktop = new Reach(DateTime.UtcNow,reach,elevated);
        return (reach,elevated);
    }

    static int probing;
    /// Raised on the interface thread when a background probe has read desktop control afresh.
    public static event Action? Updated;

    public bool RequestAccessibility()
    {
        desktop = null;
        return DesktopReach().reach;
    }

    static bool InputDesktopOpen()
    {
        nint handle = OpenInputDesktop(0,false,1);
        if (handle == 0) return false;
        CloseDesktop(handle);
        return true;
    }

    static bool AutomationAnswers()
    {
        // UI Automation can stall on a busy desktop. A late answer counts as no answer.
        var probe = Task.Run(() =>
        {
            try { return AutomationElement.RootElement.Current.NativeWindowHandle != 0; }
            catch (Exception) { return false; }
        });
        return probe.Wait(1500) && probe.Result;
    }

    /// Whether a process runs as administrator. Nothing means Windows would not say, which only happens for protected processes.
    public static bool? IsElevated(int process)
    {
        nint handle = OpenProcess(0x1000,false,process);
        if (handle == 0) return Marshal.GetLastWin32Error() == 5 ? true : null;
        try
        {
            if (!OpenProcessToken(handle,8,out nint token)) return Marshal.GetLastWin32Error() == 5 ? true : null;
            try { return GetTokenInformation(token,20,out int elevated,4,out _) ? elevated != 0 : null; }
            finally { CloseHandle(token); }
        }
        finally { CloseHandle(handle); }
    }

    static List<string> ElevatedWindows()
    {
        var names = new List<string>();
        var seen = new HashSet<int>();
        EnumWindows((window,_) =>
        {
            if (!IsWindowVisible(window) || GetWindowTextLength(window) == 0) return true;
            GetWindowThreadProcessId(window,out int process);
            if (process == 0 || process == Environment.ProcessId || !seen.Add(process)) return true;
            if (ProcessRights.CanDrive(process)) return true;
            try
            {
                using var owner = Process.GetProcessById(process);
                names.Add(owner.ProcessName);
            }
            catch (Exception e) when (e is ArgumentException or InvalidOperationException or Win32Exception) { }
            return true;
        },0);
        return names;
    }

    // Global shortcut

    bool ShortcutAvailable()
    {
        if (ShortcutRegistered != null) return ShortcutRegistered();
        if (RegisterHotKey(0,ShortcutProbe,ShortcutModifiers,ShortcutKey))
        {
            UnregisterHotKey(0,ShortcutProbe);
            return true;
        }
        // Taken. With a bar open in this process the owner is Airglide itself.
        return Application.Current?.Windows.OfType<Bar>().Any() == true;
    }

    public bool RequestShortcut() => RetryShortcut?.Invoke() ?? ShortcutAvailable();

    // Fixes

    public void OpenSettings(string pane)
    {
        try
        {
            if (pane == "runtime")
            {
                Directory.CreateDirectory(RuntimeFolder);
                Launch(new ProcessStartInfo("explorer.exe") { ArgumentList = { RuntimeFolder } });
            }
            else Launch(new ProcessStartInfo("ms-settings:"+pane) { UseShellExecute = true });
        }
        catch (Exception e) when (e is Win32Exception or InvalidOperationException or IOException or UnauthorizedAccessException) { }
    }

    public void RevealAppInExplorer()
    {
        try { Launch(new ProcessStartInfo("explorer.exe",$"/select,\"{Environment.ProcessPath}\"")); }
        catch (Exception e) when (e is Win32Exception or InvalidOperationException) { }
    }

    /// This instance's arguments without an earlier --after and its value, then --after with this process.
    internal static IEnumerable<string> RelaunchArguments(IEnumerable<string> arguments, int process)
    {
        var kept = new List<string>();
        var list = arguments.ToList();
        for (int index = 0; index < list.Count; index++)
        {
            if (list[index] == "--after") { index++; continue; }
            kept.Add(list[index]);
        }
        return kept.Append("--after").Append(process.ToString(System.Globalization.CultureInfo.InvariantCulture));
    }

    static IEnumerable<string> RelaunchArguments() => RelaunchArguments(Environment.GetCommandLineArgs().Skip(1), Environment.ProcessId);

    /// Only one Airglide runs at a time. The new one is started directly and told which process to wait for.
    public void RelaunchApp()
    {
        var info = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false };
        foreach (string argument in RelaunchArguments()) info.ArgumentList.Add(argument);
        try { Launch(info); }
        catch (Exception e) when (e is Win32Exception or InvalidOperationException) { return; }
        Quit();
    }

    public const string InstanceName = "Local\\Airglide.Desktop";

    /// The single-instance lock, or null when another Airglide holds it. A relaunched Airglide is told the old
    /// process with --after; it waits up to 20 seconds for that one to leave, then keeps trying for the lock.
    public static Mutex? SingleInstance(IReadOnlyList<string> arguments)
    {
        int at = arguments.ToList().IndexOf("--after");
        bool relaunched = at >= 0 && at + 1 < arguments.Count && int.TryParse(arguments[at + 1], out int previous) && previous > 0
            && Wait(previous);
        for (int attempt = 0; ; attempt++)
        {
            try
            {
                var instance = new Mutex(true, InstanceName, out bool first);
                if (first) return instance;
                instance.Dispose();
            }
            catch (UnauthorizedAccessException) { }
            if (!relaunched || attempt >= 20) return null;
            Thread.Sleep(250);
        }

        static bool Wait(int process)
        {
            try
            {
                using var old = Process.GetProcessById(process);
                old.WaitForExit(20000);
            }
            catch (Exception e) when (e is ArgumentException or InvalidOperationException or Win32Exception) { }
            return true;
        }
    }

    /// Asks Windows to start Airglide as administrator. Declining the consent prompt leaves this instance running.
    public void RelaunchElevated()
    {
        var info = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = true, Verb = "runas" };
        foreach (string argument in RelaunchArguments()) info.ArgumentList.Add(argument);
        try { Launch(info); }
        catch (Exception e) when (e is Win32Exception or InvalidOperationException) { return; }
        Quit();
    }

    delegate bool WindowVisitor(nint window,nint state);
    [DllImport("user32.dll",SetLastError=true)] static extern bool RegisterHotKey(nint window,int id,uint modifiers,uint key);
    [DllImport("user32.dll")] static extern bool UnregisterHotKey(nint window,int id);
    [DllImport("user32.dll")] static extern nint OpenInputDesktop(uint flags,bool inherit,uint access);
    [DllImport("user32.dll")] static extern bool CloseDesktop(nint desktop);
    [DllImport("user32.dll")] static extern bool EnumWindows(WindowVisitor visitor,nint state);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(nint window);
    [DllImport("user32.dll")] static extern int GetWindowTextLength(nint window);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(nint window,out int process);
    [DllImport("kernel32.dll",SetLastError=true)] static extern nint OpenProcess(uint access,bool inherit,int process);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(nint handle);
    [DllImport("advapi32.dll",SetLastError=true)] static extern bool OpenProcessToken(nint process,uint access,out nint token);
    [DllImport("advapi32.dll",SetLastError=true)]
    static extern bool GetTokenInformation(nint token,int kind,out int value,int size,out int needed);
}
