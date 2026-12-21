namespace Airglide;

public class TerraLoopTests
{
    static byte[] Tone()
    {
        var chunk = new byte[1920];
        chunk[1] = 128;
        return chunk;
    }

    [Fact]
    public void SilenceDoesNotCommitAndTwoUtterancesProduceTwoCommits()
    {
        var gate = new TerraGate();
        byte[] quiet = new byte[1920];
        Assert.Equal(AudioBoundary.Quiet,gate.Accept(quiet));
        for (int n=0;n<2;n++)
        {
            Assert.Equal(AudioBoundary.Begin,gate.Accept(Tone()));
            Assert.Equal(1d,gate.Peak);
            for (int j=0;j<4;j++) Assert.Equal(AudioBoundary.Continue,gate.Accept(quiet));
            Assert.Equal(AudioBoundary.Continue,gate.Accept(Tone()));
            for (int j=0;j<5;j++) Assert.Equal(AudioBoundary.Continue,gate.Accept(quiet));
            Assert.Equal(AudioBoundary.Commit,gate.Accept(quiet));
            Assert.Equal(AudioBoundary.Quiet,gate.Accept(quiet));
        }
    }

    [Fact]
    public void NoiseCannotProduceAnUnboundedRequest()
    {
        var gate = new TerraGate();
        Assert.Throws<UserIssue>(() => gate.Accept(new byte[]{1}));
        for (int j=0;j<450;j++) gate.Accept(Tone());
        Assert.Throws<UserIssue>(() => gate.Accept(Tone()));
    }

    [Theory]
    [InlineData("Click red, no, wait, blue.")]
    [InlineData("Actually press B instead.")]
    [InlineData("Don't touch that.")]
    [InlineData("Stop listening.")]
    public void CorrectionsCannotTurnIntoEarlyPresses(string phrase) => Assert.True(TerraLoop.Interrupted(phrase));

    [Fact]
    public void OnlyAllowTheExplicitOpenAIProfile()
    {
        var profile=new Profile { Model=TerraLoop.Model,ScreenContext=true };
        Assert.True(TerraLoop.Eligible(profile));
        Assert.False(TerraLoop.Eligible(profile with { Endpoint="https://example.org" }));
        Assert.False(TerraLoop.Eligible(profile with { ScreenContext=false }));
        Assert.False(TerraLoop.Eligible(profile with { Model="other" }));
        Assert.False(TerraLoop.Eligible(null));
    }

    [Fact]
    public void DetectChanges()
    {
        var a = new byte[10240];
        var b = new byte[10240];
        Assert.False(TerraLoop.Changed(a,b));
        b[0]=255;
        Assert.False(TerraLoop.Changed(a,b));
        Array.Fill(b,(byte)100,0,60);
        Assert.True(TerraLoop.Changed(a,b));
    }

    [Fact]
    public void AButtonChangingInPlaceInvalidatesThePlan()
    {
        var screen = new CGRect(100,200,1280,800);
        var button = new CGRect(100,200,80,60);
        var before = new byte[10240];
        var after = new byte[10240];
        after[^1] = 255;
        Assert.False(TerraLoop.TargetChanged(before,after,button,screen));
        Array.Fill(after,(byte)220,0,256);
        Assert.True(TerraLoop.TargetChanged(before,after,button,screen));
    }

    [Fact]
    public void SelectionScope()
    {
        Assert.True(TerraLoop.Selection("Choose the blue button."));
        Assert.False(TerraLoop.Selection("Tell me about the blue button."));
        Assert.False(TerraLoop.Interrupted("Click the narrow button."));
    }
}

public class TerraSessionTests
{
    sealed class Feed : ITerraFeed
    {
        public Action<string> Say = _ => throw new Exception("No listener");
        public Task Listen(Session s, Profile p, Action<string> final, Action<double> level, CancellationToken token)
        {
            Say = final;
            return Task.Delay(Timeout.Infinite,token);
        }
        public (byte[] Jpeg, byte[] Pixels)? Recent(Desktop display,int revision) =>
            (new byte[]{1,2,3},new byte[10240]);
    }

    sealed class Reply : HttpMessageHandler
    {
        public int Calls;
        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage req,CancellationToken token)
        {
            Calls++;
            var json=JsonNode.Parse(await req.Content!.ReadAsStringAsync(token))!;
            Assert.Equal("none",json["reasoning_effort"]!.GetValue<string>());
            Assert.True(json["stream"]!.GetValue<bool>());
            Assert.Contains("blue button",json.ToJsonString());
            var body = new {choices=new[]{new {index=0,delta=new {content="""{"action":"click","control":1}"""},finish_reason="stop"}}};
            return new HttpResponseMessage(System.Net.HttpStatusCode.OK)
            {Content=new StringContent("data: "+JsonSerializer.Serialize(body)+"\n\n", Encoding.UTF8, "text/event-stream")};
        }
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task VoiceWaitsForReviewAndRespectsCorrection(bool correct)
    {
        var desktop = new FakeDesktop {CanCapture=true,Front="Color study"};
        var button = new FakeControl {Name="Maple"};
        desktop.Controls.Add(button);
        var feed=new Feed();
        var server=new Reply();
        using var http=new HttpClient(server);
        var session=new Session(desktop,new FakeSpeech(),new Preferences(),new UserDefaults())
        {
            LaunchSettings=new Profile {Model=TerraLoop.Model,ScreenContext=true,Control=true},
            FastLoop=true,Terra=feed,
            LoadProvider=(p,_)=>Task.FromResult(new Provider(p,"",http)),
            Display=new DesktopDisplay(1,desktop.Screen.Bounds,desktop.Screen.Bounds),
            Topology=Sessions.Displays(false)
        };
        session.ToggleMic();
        try
        {
            feed.Say("Choose the blue button.");
            for(int i=0;i<200 && session.Pending==null && session.Running;i++)await Task.Delay(10);
            Assert.True(session.Pending!=null,session.Status+" "+session.Current.Error+" calls "+server.Calls);
            Assert.Equal(0,button.Presses);
            if(correct)feed.Say("No, wait.");
            else session.Approve();
            for(int i=0;i<200 && session.Running;i++)await Task.Delay(10);
            Assert.Equal(1,server.Calls);
            Assert.False(session.Running);
            Assert.Equal(correct?0:1,button.Presses);
            Assert.Null(session.Pending);
            session.StopVoice();
            feed.Say("Choose the blue button.");
            Assert.False(session.Running);
        }
        finally { session.Stop(); }
    }
}
