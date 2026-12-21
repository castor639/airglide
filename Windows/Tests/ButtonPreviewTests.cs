namespace Airglide;

public class ButtonPreviewTests
{
    static ISessionControl[] Controls() => new ISessionControl[]
    {
        new FakeControl { Role="Edit", Name="yellow" },
        new FakeControl { Name="One" },
        new FakeControl { Name="Two" }
    };

    [Theory]
    [InlineData("Click the green button.", "green")]
    [InlineData("Please tap the search button!", "search")]
    [InlineData("Pick the next button.", null)]
    [InlineData("Choose the other button.", null)]
    [InlineData("Choose the yellow button if it is enabled.", null)]
    [InlineData("Click the delete button and save.", null)]
    [InlineData("Press the green button. No, stop.", null)]
    [InlineData("How do I choose the square button?", null)]
    public void OnlySimpleInstructionsQualify(string request, string? expected)
        => Assert.Equal(expected, ButtonPreview.Descriptor(request));

    [Fact]
    public void UniqueMatchRetainsAccessibilityIds()
    {
        var controls = Controls();
        var tags = new Dictionary<int,string> { [2]="orange search", [3]="green star" };
        Assert.Equal(2, ButtonPreview.Match("search",controls,tags));
        Assert.Equal(3, ButtonPreview.Match("green",controls,tags));
        Assert.Null(ButtonPreview.Match("yellow",controls,tags));
        Assert.Null(ButtonPreview.Match("range",controls,tags));
    }

    [Fact]
    public void IncompleteUncertainOrDuplicateMatchesFailClosed()
    {
        var controls = Controls();
        var tags = new Dictionary<int,string> { [2]="green" };
        Assert.Null(ButtonPreview.Match("green",controls,tags));
        tags[3]=" ";
        Assert.Null(ButtonPreview.Match("green",controls,tags));
        tags[3]="Green check";
        Assert.Null(ButtonPreview.Match("green",controls,tags));
        tags[3]="yellow";
        tags[1]="orange";
        Assert.Null(ButtonPreview.Match("green",controls,tags));
        tags.Remove(3);
        Assert.Null(ButtonPreview.Match("green",controls,tags));
    }

    [Fact]
    public void ShortPauseStillAllowsBriefBreaksAndResets()
    {
        var gate = new TerraGate(shortPause:true);
        var voice = new byte[1920];
        voice[1] = 100;
        var quiet = new byte[1920];
        Assert.Equal(AudioBoundary.Begin,gate.Accept(voice));
        for (int i=0;i<3;i++) Assert.Equal(AudioBoundary.Continue,gate.Accept(quiet));
        Assert.Equal(AudioBoundary.Continue,gate.Accept(voice));
        for (int i=0;i<3;i++) Assert.Equal(AudioBoundary.Continue,gate.Accept(quiet));
        Assert.Equal(AudioBoundary.Commit,gate.Accept(quiet));
        Assert.Equal(AudioBoundary.Begin,gate.Accept(voice));
    }
}

public class DescriptionReuseTests
{
    static DescriptionKey TestKey() => new(Guid.NewGuid(),1,(nint)123,1,
        new CGRect(0,0,1440,900),"button set","image one");

    [Fact]
    public void IsolatedAcrossWindowsProfilesDisplaysAndRenderedContent()
    {
        var cache = new ButtonDescriptions();
        var key = TestKey();
        long now = Stopwatch.GetTimestamp();
        var tags = new Dictionary<int,string> { [1]="yellow" };
        cache.Remember(key,tags,now);
        tags[1]="black";
        Assert.Equal("yellow",cache.Find(key,now)![1]);
        Assert.Null(cache.Find(key with {Window=(nint)124},now));
        Assert.Null(cache.Find(key with {Pid=2},now));
        Assert.Null(cache.Find(key with {Profile=Guid.NewGuid()},now));
        Assert.Null(cache.Find(key with {Display=3},now));
        Assert.Null(cache.Find(key with {Bounds=new CGRect(0,0,1450,900)},now));
        Assert.Null(cache.Find(key with {Controls="different"},now));
        Assert.Null(cache.Find(key with {Image="image two"},now));
        var result = cache.Find(key,now)!;
        result[1]="red";
        Assert.Equal("yellow",cache.Find(key,now)![1]);
        cache.Clear();
        Assert.Null(cache.Find(key,now));
    }

    [Fact]
    public void ExpirationAndCapacityLimitRetention()
    {
        var cache = new ButtonDescriptions();
        var key = TestKey();
        long now = Stopwatch.GetTimestamp();
        cache.Remember(key,new() { [1]="star" },now);
        Assert.NotNull(cache.Find(key,now+44*Stopwatch.Frequency));
        Assert.Null(cache.Find(key,now+45*Stopwatch.Frequency));
        for (int i=0;i<5;i++) cache.Remember(key with { Pid=1+i },new(){[1]="star"},now+i);
        Assert.Null(cache.Find(key,now+5));
        Assert.NotNull(cache.Find(key with {Pid=2},now+5));
    }
}
