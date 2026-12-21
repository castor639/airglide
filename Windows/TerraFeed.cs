using System.Net.WebSockets;
using System.Threading.Channels;
using NAudio.Wave;

namespace Airglide;

// Created only with --terra-live. The session is started by Listen and owned by
// the mic cancellation token. Frames stay local until a screen request needs one.
sealed class TerraFeed : ITerraFeed
{
    sealed record Sample(Desktop Display, uint Id, CGRect Bounds, int Revision, long At, byte[] Jpeg, byte[] Pixels);
    Sample? latest;
    int run;
    bool awaitingFinal;
    internal Func<CancellationToken, IAsyncEnumerable<byte[]>> Input = Microphone;
    internal Action<string>? Trace { get; set; }
    internal Action<string>? Transcript { get; set; }

    public (byte[] Jpeg, byte[] Pixels)? Recent(Desktop display, int revision) =>
        latest is { } f && ReferenceEquals(f.Display,display) && f.Id == display.Id && f.Bounds == display.Bounds &&
        f.Revision == revision && Stopwatch.GetElapsedTime(f.At).TotalMilliseconds < 200 ? (f.Jpeg,f.Pixels) : null;

    async Task Frames(Session session, int generation, CancellationToken token)
    {
        while (true)
        {
            token.ThrowIfCancellationRequested();
            if (!session.Desktop.CanCapture) throw new UserIssue("Screen access ended.");
            var display = session.Desktop.Display(session.Current);
            int revision = session.InputLane.Revision;
            var id = display.Id;
            var bounds = display.Bounds;
            long start = Stopwatch.GetTimestamp();
            var frame = await display.Screenshot(token);
            token.ThrowIfCancellationRequested();
            if (generation != run) return;
            if (latest is { } old && old.Jpeg.AsSpan().SequenceEqual(frame.Jpeg)) frame = (old.Jpeg,old.Pixels);
            else Trace?.Invoke("changed");
            latest = new(display,id,bounds,revision,start,frame.Jpeg,frame.Pixels);
            await Task.Delay(80,token);
        }
    }

    static async IAsyncEnumerable<byte[]> Microphone([System.Runtime.CompilerServices.EnumeratorCancellation] CancellationToken token)
    {
        var queue = Channel.CreateBounded<byte[]>(12);
        using var mic = new WaveInEvent { WaveFormat = new WaveFormat(24000,16,1), BufferMilliseconds = 40 };
        mic.DataAvailable += (_,e) =>
        {
            if (!queue.Writer.TryWrite(e.Buffer.AsSpan(0,e.BytesRecorded).ToArray()))
                queue.Writer.TryComplete(new UserIssue("Audio fell behind. Restart listening."));
        };
        mic.RecordingStopped += (_,e) => queue.Writer.TryComplete(e.Exception);
        mic.StartRecording();
        try { await foreach (var data in queue.Reader.ReadAllAsync(token)) yield return data; }
        finally { mic.StopRecording(); }
    }

    static Task Send(ClientWebSocket socket, object data, CancellationToken token) =>
        socket.SendAsync(new ArraySegment<byte>(JsonSerializer.SerializeToUtf8Bytes(data)), WebSocketMessageType.Text, true, token);

    static async Task<JsonElement> Read(ClientWebSocket socket, CancellationToken token)
    {
        var data = new byte[8192];
        using var bytes = new MemoryStream();
        while (true)
        {
            var part = await socket.ReceiveAsync(new ArraySegment<byte>(data),token);
            if (part.MessageType != WebSocketMessageType.Text || bytes.Length + part.Count > 262144)
                throw new UserIssue("Transcription connection closed.");
            bytes.Write(data,0,part.Count);
            if (part.EndOfMessage) break;
        }
        var ev = JsonSerializer.Deserialize<JsonElement>(bytes.ToArray());
        var type = ev.GetProperty("type").GetString();
        if (type == "error" || type?.EndsWith(".failed",StringComparison.Ordinal) == true)
            throw new UserIssue("OpenAI declined live transcription. Check model access and audio format.");
        return ev;
    }

    public async Task Listen(Session session, Profile profile, Action<string> final, Action<double> level, CancellationToken token)
    {
        int generation = ++run;
        latest = null;
        awaitingFinal = false;
        session.Status = "Connecting to OpenAI · live audio and screen";
        string key = await Task.Run(() => Provider.ReadKey(profile.Account).Trim(),token);
        if (key.Length == 0) throw new UserIssue("Set an OpenAI key on the Terra profile first.");
        using var socket = new ClientWebSocket();
        socket.Options.SetRequestHeader("Authorization","Bearer "+key);
        using var stop = CancellationTokenSource.CreateLinkedTokenSource(token);
        stop.CancelAfter(TimeSpan.FromSeconds(15));
        await socket.ConnectAsync(new Uri("wss://api.openai.com/v1/realtime?intent=transcription"),stop.Token);
        await Send(socket,new { type="session.update",session=new { type="transcription",audio=new { input=new {
            format=new { type="audio/pcm",rate=24000 },transcription=new { model="gpt-live-transcribe",delay="minimal" },
            turn_detection=(object?)null } } } },stop.Token);
        while ((await Read(socket,stop.Token)).GetProperty("type").GetString() != "session.updated") { }
        stop.CancelAfter(Timeout.Infinite);
        token.ThrowIfCancellationRequested();
        session.Status = "Listening · OpenAI live audio and screen";
        Trace?.Invoke("ready");
        var jobs = new[] { Frames(session,generation,stop.Token), Receive(socket,session,final,stop.Token),
            Pump(socket,session,level,stop.Token) };
        try { await await Task.WhenAny(jobs); }
        finally
        {
            stop.Cancel();
            socket.Abort();
            if (generation == run) latest = null;
            try { await Task.WhenAll(jobs); } catch { /* First error propagated above. */ }
        }
    }

    async Task Pump(ClientWebSocket socket, Session session, Action<double> level, CancellationToken token)
    {
        var gate = new TerraGate(shortPause: session.PreviewButtons);
        var pre = new Queue<byte[]>();
        await foreach (var data in Input(token))
        {
            token.ThrowIfCancellationRequested();
            var signal = gate.Accept(data);
            level(gate.Peak);
            if (signal == AudioBoundary.Quiet)
            {
                pre.Enqueue(data);
                while (pre.Count > 5) pre.Dequeue();
                continue;
            }
            async Task Append(byte[] pcm) => await Send(socket,new { type="input_audio_buffer.append",
                audio=Convert.ToBase64String(pcm) },token);
            if (signal == AudioBoundary.Begin)
            {
                Trace?.Invoke("onset");
                // Never act on a first clause when more speech has already started.
                if (awaitingFinal || session.PreviewButtons && session.Running && !session.Speaking)
                    throw new UserIssue("More speech detected. Stopped. Please repeat.");
                session.SpeechBegan(token);
            }
            while (pre.Count > 0) await Append(pre.Dequeue());
            await Append(data);
            if (signal == AudioBoundary.Commit)
            {
                awaitingFinal = true;
                Trace?.Invoke("commit");
                await Send(socket,new { type="input_audio_buffer.commit" },token);
            }
        }
    }

    async Task Receive(ClientWebSocket socket, Session session, Action<string> final, CancellationToken token)
    {
        var pending = new HashSet<string>();
        var partials = new Dictionary<string,string>();
        while (true)
        {
            var ev = await Read(socket,token);
            token.ThrowIfCancellationRequested();
            if (!ev.TryGetProperty("item_id",out var item) || item.GetString() is not string id) continue;
            switch (ev.GetProperty("type").GetString())
            {
                case "input_audio_buffer.committed":
                    if (pending.Count != 0) throw new UserIssue("Overlapping commands. Please repeat.");
                    pending.Add(id);
                    break;
                case "conversation.item.input_audio_transcription.delta":
                    string words = partials.GetValueOrDefault(id,"")+ev.GetProperty("delta").GetString();
                    partials[id] = words;
                    Trace?.Invoke("partial");
                    if (TerraLoop.Interrupted(words)) { final(words); return; }
                    if (!session.Running) session.Status = "OpenAI · "+words;
                    break;
                case "conversation.item.input_audio_transcription.completed":
                    if (!pending.Remove(id)) throw new UserIssue("Unmatched audio turn. Please repeat.");
                    awaitingFinal = false;
                    partials.Remove(id);
                    string text = ev.GetProperty("transcript").GetString()?.Trim() ?? "";
                    Trace?.Invoke("final");
                    Transcript?.Invoke(text);
                    if (text.Length != 0) final(text);
                    break;
            }
        }
    }
}
