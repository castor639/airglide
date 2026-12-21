namespace Airglide;

public class LiveActionsTests
{
    static string Chunk(string? content, string? reason = null) =>
        "data: " + JsonSerializer.Serialize(new { choices = new[] {
            new { index = 0, delta = new { content }, finish_reason = reason } } }) + "\r\n\r\n";
    static MemoryStream Source(string s) => new(Encoding.UTF8.GetBytes(s));
    const string Click = """{"action":"click","control":2}""";
    readonly Provider model = new(new Profile { Model = "test" }, "");
    [Fact]
    public async Task CompletedChoiceCanBeUsedWithoutTransportTrailer()
    {
        using var stream = Source(": ping\n\n" + Chunk(Click[..6]) + Chunk(Click[6..]) + Chunk(null,"stop"));
        var step = model.Decode(await Provider.ReadActionStream(stream, default));
        Assert.Equal("click", step.Action);
        Assert.Equal(2, step.Control);
    }

    [Theory]
    [InlineData("length")]
    [InlineData("content_filter")]
    [InlineData("tool_calls")]
    [InlineData(null)]
    public async Task AClosingBraceDoesNotAuthorizeInput(string? reason)
    {
        using var stream = Source(Chunk(Click, reason) + "data: [DONE]\n\n");
        await Assert.ThrowsAsync<UserIssue>(() => Provider.ReadActionStream(stream, default));
    }

    [Theory]
    [InlineData("data: {\"error\":{}}\n")]
    [InlineData("data: {\"choices\":[{\"index\":0,\"delta\":{\"refusal\":\"no\"}}]}\n")]
    [InlineData("data: {\"choices\":[]}\n")]
    [InlineData("data: broken\n")]
    [InlineData("")]
    public async Task FailClosed(string suffix)
    {
        using var stream = Source(Chunk(Click) + suffix);
        await Assert.ThrowsAsync<UserIssue>(() => Provider.ReadActionStream(stream, default));
    }

    [Fact]
    public async Task MultipleOrOutOfRangeCommandsCannotExecute()
    {
        using var two = Source(Chunk(Click + Click,"stop"));
        await Assert.ThrowsAsync<UserIssue>(() => Provider.ReadActionStream(two, default));
        using var bad = Source(Chunk(Click.Replace("2","70"), "stop"));
        var bytes = await Provider.ReadActionStream(bad, default);
        Assert.Throws<UserIssue>(() => model.Decode(bytes));
    }

    [Fact]
    public async Task CancellationAndSizeLimit()
    {
        using var tooBig = Source(new string('x', 1024*1024+1));
        await Assert.ThrowsAsync<UserIssue>(() => Provider.ReadActionStream(tooBig, default));
        using var stream = Source(Chunk(Click, "stop"));
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => Provider.ReadActionStream(stream, new CancellationToken(true)));
    }

    [Fact]
    public async Task StreamingRequiresAnOptedInChatScreenshot()
    {
        using var regular = model.Request("test", new byte[]{1});
        model.StreamActions = true;
        using var text = model.Request("test", Array.Empty<byte>());
        using var screen = model.Request("test", new byte[]{1});
        Assert.Empty(regular.Headers.Accept);
        Assert.Empty(text.Headers.Accept);
        Assert.True(JsonNode.Parse(await screen.Content!.ReadAsStringAsync())!["stream"]!.GetValue<bool>());
        Assert.Equal("text/event-stream", screen.Headers.Accept.Single().MediaType);
    }

    [Fact]
    public async Task OnlyAStableChangeAdvancesTheLoop()
    {
        var frames = new Queue<byte>(new byte[] { 0, 90, 0, 50, 100, 100 });
        await LiveActions.AfterPress(ActionPace.Normal, new Step("click"), new byte[]{0},
            _ => Task.FromResult((Array.Empty<byte>(),new byte[]{frames.Dequeue()})), (_,_)=>Task.CompletedTask, default);
        Assert.Empty(frames);
    }

    [Fact]
    public async Task SlowScanUsesMostRecentFrameWithoutQueuing()
    {
        var scan = new TaskCompletionSource();
        byte n = 0;
        var result = await LiveActions.Latest(scan.Task, _ =>
        {
            if (++n == 3) scan.SetResult();
            return Task.FromResult((new byte[]{n},new byte[]{n}));
        }, default);
        Assert.Equal(3, result.Jpeg.Single());
    }

    [Fact]
    public async Task GuidedPaceRetainsFullPauseWithoutCapture()
    {
        int slept = 0;
        await LiveActions.AfterPress(ActionPace.Guided, new Step("click"), new byte[]{0},
            _ => throw new Exception(), (n,_)=>{ slept=n; return Task.CompletedTask; }, default);
        Assert.Equal(800, slept);
    }
}
