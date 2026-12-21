namespace Airglide;

/// Opt-in Windows fast path. One completed model decision still goes through the
/// existing decoder, review, revalidation, takeover and cancellation checks.
sealed partial class Provider
{
    public bool StreamActions { get; set; }

    // Chat Completions emits content deltas and then an authoritative finish reason.
    // A closing brace alone could precede another object, a refusal or truncation.
    internal static async Task<byte[]> ReadActionStream(Stream input, CancellationToken token)
    {
        const int maxBytes = 1024 * 1024;
        var buffer = new byte[8192];
        var content = new StringBuilder();
        using var line = new MemoryStream();
        int total = 0;
        try
        {
            while (true)
            {
                int count = await input.ReadAsync(buffer.AsMemory(), token).ConfigureAwait(false);
                if (count == 0 || (total += count) > maxBytes) throw new UserIssue(Incomplete);
                for (int i = 0; i < count; i++)
                {
                    if (buffer[i] != '\n')
                    {
                        line.WriteByte(buffer[i]);
                        continue;
                    }
                    token.ThrowIfCancellationRequested();
                    string row = new UTF8Encoding(false, true).GetString(line.GetBuffer(), 0, (int)line.Length).TrimEnd('\r');
                    line.SetLength(0);
                    if (row.Length == 0 || row.StartsWith(':')) continue;
                    if (!row.StartsWith("data:", StringComparison.Ordinal)) throw new UserIssue(Incomplete);
                    var chunk = JsonNode.Parse(row[5..]);
                    if (chunk?["error"] != null || chunk?["choices"] is not JsonArray { Count: 1 } choices ||
                        choices[0] is not JsonObject choice || choice["index"]?.GetValue<int>() != 0 ||
                        choice["delta"] is not JsonObject delta || delta["refusal"] != null ||
                        delta["tool_calls"] != null || delta["function_call"] != null) throw new UserIssue(Incomplete);
                    content.Append(delta["content"]?.GetValue<string>());
                    if (choice["finish_reason"] == null) continue;
                    if (choice["finish_reason"]!.GetValue<string>() != "stop" ||
                        JsonNode.Parse(content.ToString()) is not JsonObject action) throw new UserIssue(Incomplete);
                    // Reuse the buffered path's validation and field handling.
                    return JsonSerializer.SerializeToUtf8Bytes(new
                    {
                        choices = new[] { new { finish_reason = "stop", message = new { content = action.ToJsonString() } } }
                    });
                }
            }
        }
        catch (Exception ex) when (ex is JsonException or InvalidOperationException or ArgumentException or FormatException)
        {
            throw new UserIssue(Incomplete);
        }
    }
}

/// Only sample locally during the existing post-press pause. No idle screenshots,
/// retained history, speculative model requests or parallel desktop input.
static class LiveActions
{
    // The UI Automation walk can take longer than a screenshot. Keep just the
    // newest picture while it runs. Slow capture never queues more capture jobs.
    public static async Task<(byte[] Jpeg, byte[] Pixels)> Latest(Task scan,
        Func<CancellationToken, Task<(byte[] Jpeg, byte[] Pixels)>> capture, CancellationToken token)
    {
        var frame = await capture(token);
        while (!scan.IsCompleted)
        {
            await Task.WhenAny(scan, Task.Delay(80, token));
            token.ThrowIfCancellationRequested();
            if (scan.IsCompleted) break;
            var next = await capture(token);
            if (!frame.Jpeg.AsSpan().SequenceEqual(next.Jpeg)) frame = next;
        }
        await scan;
        token.ThrowIfCancellationRequested();
        return frame;
    }

    public static async Task AfterPress(ActionPace pace, Step step, byte[] baseline,
        Func<CancellationToken, Task<(byte[] Jpeg, byte[] Pixels)>> capture,
        Func<int, CancellationToken, Task> sleep, CancellationToken token)
    {
        int budget = (int)pace.ObservationDelay(step).TotalMilliseconds;
        if (pace == ActionPace.Guided || baseline.Length == 0)
        {
            await sleep(budget, token);
            return;
        }
        var clock = Stopwatch.StartNew();
        byte[]? changed = null;
        while (clock.ElapsedMilliseconds < budget)
        {
            int remaining = budget - (int)clock.ElapsedMilliseconds;
            if (remaining <= 0) break;
            await sleep(Math.Min(60, remaining), token);
            token.ThrowIfCancellationRequested();
            if (clock.ElapsedMilliseconds >= budget) break;
            var frame = await capture(token);
            token.ThrowIfCancellationRequested();
            if (PixelDiff.Compute(baseline, frame.Pixels).Ratio < ObservationPolicy.Default.MinChangedFraction)
            {
                changed = null;
                continue;
            }
            // Do not mistake a single transitional frame for a settled desktop.
            if (changed != null && PixelDiff.Compute(changed, frame.Pixels).Ratio < 0.001) return;
            changed = frame.Pixels;
        }
        // The caller always pairs a fresh capture and control scan after leaving
        // the input lane. A frame from inside the lane could already be stale.
    }
}
