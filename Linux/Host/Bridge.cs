using System.Collections.Concurrent;

namespace Airglide;

/// Every continuation of the session runs on this one thread, as on the interface thread of the Windows app.
sealed class MainLoop : SynchronizationContext
{
    readonly BlockingCollection<Action> queue = new();
    readonly int thread = Environment.CurrentManagedThreadId;

    public override void Post(SendOrPostCallback callback, object? state) => Post(() => callback(state));
    public override void Send(SendOrPostCallback callback, object? state)
    {
        if (Environment.CurrentManagedThreadId == thread) { callback(state); return; }
        using var done = new ManualResetEventSlim();
        Post(() => { try { callback(state); } finally { done.Set(); } });
        done.Wait();
    }
    public void Post(Action work)
    {
        try { queue.Add(work); }
        catch (InvalidOperationException) when (queue.IsAddingCompleted) { }
    }
    public void Quit() => queue.CompleteAdding();

    public void Run()
    {
        foreach (var work in queue.GetConsumingEnumerable())
            try { work(); }
            catch (Exception e) { Log.Write(e); }
    }
}

static class Log
{
    /// Failures go to standard error as a type and a place. Requests, replies and keys are never written.
    public static void Write(Exception e) =>
        Console.Error.WriteLine($"airglide-core: {e.GetType().Name} at {e.StackTrace?.Split('\n').FirstOrDefault()?.Trim()}");
}

/// The private pipe to the GTK process that started this one. Lines of JSON, no listening socket.
static class Shell
{
    static readonly object gate = new();
    static readonly Dictionary<int, TaskCompletionSource<JsonNode?>> asked = new();
    static readonly TextWriter output = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
    static int next;

    public static void Send(string name, object? data = null)
    {
        string line = Json.Encode(new Dictionary<string, object?> { ["event"] = name, ["data"] = data });
        lock (gate) output.WriteLine(line);
    }

    /// Asks the interface something only it can answer, such as which file the person picks.
    public static async Task<JsonNode?> Ask(string name, object? data = null, CancellationToken token = default)
    {
        var answer = new TaskCompletionSource<JsonNode?>(TaskCreationOptions.RunContinuationsAsynchronously);
        int id = Interlocked.Increment(ref next);
        lock (asked) asked[id] = answer;
        string line = Json.Encode(new Dictionary<string, object?> { ["ask"] = id, ["name"] = name, ["data"] = data });
        lock (gate) output.WriteLine(line);
        using var stop = token.Register(() => answer.TrySetCanceled(token));
        try { return await answer.Task; }
        finally { lock (asked) asked.Remove(id); }
    }

    public static void Answer(int id, JsonNode? value)
    {
        lock (asked) if (asked.TryGetValue(id, out var answer)) answer.TrySetResult(value);
    }
}

/// The helper that reads accessibility trees, portals and desktop files. One request at a time, each with a limit.
/// A helper that does not answer in time is replaced, so one frozen app never freezes Airglide.
static class Agent
{
    static readonly object gate = new();
    static Process? process;

    static Process Start()
    {
        string script = Path.Combine(AppContext.BaseDirectory, "..", "agent.py");
        var info = new ProcessStartInfo(Environment.GetEnvironmentVariable("AIRGLIDE_PYTHON") ?? "python3")
        {
            UseShellExecute = false, RedirectStandardInput = true, RedirectStandardOutput = true,
            StandardOutputEncoding = new UTF8Encoding(false), StandardInputEncoding = new UTF8Encoding(false)
        };
        info.ArgumentList.Add("-I");
        info.ArgumentList.Add(Path.GetFullPath(script));
        info.Environment["AIRGLIDE_OWN_PIDS"] = Own.Shell + "," + Environment.ProcessId;
        return Process.Start(info) ?? throw new UserIssue("The desktop helper did not start.");
    }

    public static int Pid { get { lock (gate) return process is { HasExited: false } p ? p.Id : 0; } }

    public static JsonNode? Call(string op, object? args = null, int limit = 4000)
    {
        lock (gate)
        {
            try
            {
                if (process is not { HasExited: false }) process = Start();
                process.StandardInput.WriteLine(Json.Encode(new Dictionary<string, object?> { ["op"] = op, ["args"] = args ?? new { } }));
                process.StandardInput.Flush();
                var read = process.StandardOutput.ReadLineAsync();
                if (!read.Wait(limit)) { Drop(); throw new UserIssue("The app in front did not answer in time. Try again."); }
                if (read.Result is not { } line) { Drop(); throw new UserIssue("The desktop helper stopped. Try again."); }
                var packet = JsonNode.Parse(line)!;
                if (packet["error"]?.GetValue<string>() is { } error) throw new UserIssue(error);
                return packet["result"];
            }
            catch (Exception e) when (e is IOException or JsonException or System.ComponentModel.Win32Exception or AggregateException)
            {
                Drop();
                throw new UserIssue("The desktop helper stopped. Try again.", e);
            }
        }
    }

    public static Task<JsonNode?> CallAsync(string op, object? args = null, int limit = 4000, CancellationToken token = default) =>
        Task.Run(() => Call(op, args, limit)).WaitAsync(token);

    static void Drop()
    {
        try { process?.Kill(true); } catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { }
        process?.Dispose();
        process = null;
    }

    public static void Stop() { lock (gate) Drop(); }
}

/// Airglide is three processes here. All of them count as Airglide when something asks whose window is in front.
static class Own
{
    public static readonly int Shell = int.TryParse(Environment.GetEnvironmentVariable("AIRGLIDE_SHELL_PID"), out int pid) ? pid : 0;
    public static int Fold(int pid) => pid != 0 && (pid == Shell || pid == Agent.Pid) ? Environment.ProcessId : pid;
}

/// Finds and runs the small programs a Linux desktop supplies. Arguments are passed as a list, never as a command line.
static class Programs
{
    public static string? Find(string name) =>
        LocalProcess.Directories().Select(folder => Path.Combine(folder, name)).FirstOrDefault(File.Exists);

    public static string? First(params string[] names) => names.FirstOrDefault(name => Find(name) != null);

    public static ProcessStartInfo Info(string name, params string[] args)
    {
        var info = new ProcessStartInfo(Find(name) ?? throw new UserIssue($"Install {name} to use this feature."))
            { UseShellExecute = false, RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (string arg in args) info.ArgumentList.Add(arg);
        return info;
    }

    public static async Task<(int Code, byte[] Output)> Run(string name, byte[]? input, CancellationToken token, params string[] args)
    {
        using var process = Process.Start(Info(name, args)) ?? throw new UserIssue($"{name} did not start.");
        using var stop = token.Register(() => Kill(process));
        var errors = process.StandardError.ReadToEndAsync();
        var copied = new MemoryStream();
        var read = process.StandardOutput.BaseStream.CopyToAsync(copied);
        try
        {
            if (input != null) await process.StandardInput.BaseStream.WriteAsync(input, token);
            process.StandardInput.Close();
        }
        catch (IOException) { }
        await read;
        await errors;
        await process.WaitForExitAsync();
        token.ThrowIfCancellationRequested();
        return (process.ExitCode, copied.ToArray());
    }

    public static string? Read(string name, params string[] args)
    {
        if (Find(name) == null) return null;
        try
        {
            using var limit = new CancellationTokenSource(4000);
            var (code, output) = Task.Run(() => Run(name, null, limit.Token, args)).GetAwaiter().GetResult();
            return code == 0 ? Encoding.UTF8.GetString(output) : null;
        }
        catch (Exception e) when (e is OperationCanceledException or UserIssue or System.ComponentModel.Win32Exception) { return null; }
    }

    public static void Kill(Process process)
    {
        try { if (!process.HasExited) process.Kill(true); }
        catch (Exception e) when (e is InvalidOperationException or System.ComponentModel.Win32Exception) { }
    }
}
