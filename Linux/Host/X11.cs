using System.Collections.Concurrent;
using System.Runtime.InteropServices;

namespace Airglide;

/// One X11 window of another program, front to back in the list it came from.
sealed record XWindow(nint Id, int Pid, string Title, string Class, CGRect Bounds, bool Ordinary, bool Above, bool Hidden);

/// The X server through libX11 and libXtst. Used under Wayland too, for apps that run on XWayland.
sealed class X11
{
    const string Lib = "libX11.so.6", Test = "libXtst.so.6";
    delegate int ErrorHandler(nint display, nint error);
    static readonly ErrorHandler quiet = (_, _) => 0;

    [DllImport(Lib)] static extern int XInitThreads();
    [DllImport(Lib)] static extern nint XOpenDisplay(string? name);
    [DllImport(Lib)] static extern nint XDefaultRootWindow(nint display);
    [DllImport(Lib)] static extern nint XInternAtom(nint display, string name, bool existing);
    [DllImport(Lib)] static extern nint XSetErrorHandler(ErrorHandler handler);
    [DllImport(Lib)] static extern int XGetWindowProperty(nint display, nint window, nint property, nint offset, nint length, bool delete,
        nint type, out nint actual, out int format, out nuint count, out nuint left, out nint data);
    [DllImport(Lib)] static extern int XFree(nint data);
    [DllImport(Lib)] static extern int XFlush(nint display);
    [DllImport(Lib)] static extern int XSync(nint display, bool discard);
    [DllImport(Lib)] static extern int XGetGeometry(nint display, nint window, out nint root, out int x, out int y, out uint width,
        out uint height, out uint border, out uint depth);
    [DllImport(Lib)] static extern bool XTranslateCoordinates(nint display, nint from, nint to, int x, int y, out int toX, out int toY, out nint child);
    [DllImport(Lib)] static extern bool XQueryPointer(nint display, nint window, out nint root, out nint child, out int x, out int y,
        out int wx, out int wy, out uint mask);
    [DllImport(Lib)] static extern int XSendEvent(nint display, nint window, bool propagate, nint mask, byte[] data);
    [DllImport(Lib)] static extern int XIconifyWindow(nint display, nint window, int screen);
    [DllImport(Lib)] static extern byte XKeysymToKeycode(nint display, nuint keysym);
    [DllImport(Lib)] static extern int XDisplayKeycodes(nint display, out int low, out int high);
    [DllImport(Lib)] static extern nint XGetKeyboardMapping(nint display, byte first, int count, out int per);
    [DllImport(Lib)] static extern int XChangeKeyboardMapping(nint display, int first, int per, nuint[] symbols, int count);
    [DllImport(Test)] static extern int XTestFakeKeyEvent(nint display, uint code, bool down, nuint delay);
    [DllImport(Test)] static extern int XTestFakeButtonEvent(nint display, uint button, bool down, nuint delay);
    [DllImport(Test)] static extern int XTestFakeMotionEvent(nint display, int screen, int x, int y, nuint delay);

    readonly nint display, root;
    readonly object gate = new();
    readonly Dictionary<string, nint> atoms = new();

    static X11? live;
    static bool tried;
    /// The connection, or nothing on a desktop without an X server.
    public static X11? Live
    {
        get
        {
            if (tried) return live;
            tried = true;
            if (string.IsNullOrEmpty(Environment.GetEnvironmentVariable("DISPLAY"))) return null;
            try
            {
                XInitThreads();
                nint opened = XOpenDisplay(null);
                if (opened != 0) live = new X11(opened);
                XSetErrorHandler(quiet);
            }
            catch (Exception e) when (e is DllNotFoundException or EntryPointNotFoundException) { }
            return live;
        }
    }

    X11(nint display) { this.display = display; root = XDefaultRootWindow(display); }

    nint Atom(string name) => atoms.TryGetValue(name, out nint atom) ? atom : atoms[name] = XInternAtom(display, name, false);

    byte[]? Property(nint window, string name, out int format)
    {
        format = 0;
        if (XGetWindowProperty(display, window, Atom(name), 0, 65536, false, 0, out _, out format, out nuint count, out _, out nint data) != 0 || data == 0)
            return null;
        try
        {
            int size = format switch { 32 => nint.Size, 16 => 2, _ => 1 };
            var bytes = new byte[(int)count * size];
            Marshal.Copy(data, bytes, 0, bytes.Length);
            return bytes;
        }
        finally { XFree(data); }
    }

    nint[] Words(nint window, string name)
    {
        var bytes = Property(window, name, out int format);
        if (bytes == null || format != 32) return Array.Empty<nint>();
        return MemoryMarshal.Cast<byte, nint>(bytes).ToArray();
    }

    string Text(nint window, string name) => Property(window, name, out int format) is { } bytes && format == 8 ? Encoding.UTF8.GetString(bytes) : "";

    CGRect Place(nint window)
    {
        if (XGetGeometry(display, window, out _, out _, out _, out uint width, out uint height, out _, out _) == 0 ||
            !XTranslateCoordinates(display, window, root, 0, 0, out int x, out int y, out _)) return CGRect.Null;
        return new(x, y, width, height);
    }

    // A GTK window that draws its own title bar also draws a shadow around it, and says how wide that is.
    CGRect Visible(nint window)
    {
        var place = Place(window);
        if (place.IsNull || Words(window, "_GTK_FRAME_EXTENTS") is not { Length: 4 } shadow) return place;
        long left = shadow[0], right = shadow[1], top = shadow[2], bottom = shadow[3];
        double width = place.Width - left - right, height = place.Height - top - bottom;
        return left < 0 || right < 0 || top < 0 || bottom < 0 || width < 1 || height < 1
            ? place : new(place.X + left, place.Y + top, width, height);
    }

    XWindow Read(nint id)
    {
        var state = Words(id, "_NET_WM_STATE");
        var type = Words(id, "_NET_WM_WINDOW_TYPE");
        string title = Text(id, "_NET_WM_NAME");
        if (title.Length == 0) title = Text(id, "WM_NAME");
        string cls = Text(id, "WM_CLASS").TrimEnd('\0').Split('\0').LastOrDefault() ?? "";
        bool furniture = type.Contains(Atom("_NET_WM_WINDOW_TYPE_DOCK")) || type.Contains(Atom("_NET_WM_WINDOW_TYPE_DESKTOP")) ||
            type.Contains(Atom("_NET_WM_WINDOW_TYPE_NOTIFICATION")) || type.Contains(Atom("_NET_WM_WINDOW_TYPE_SPLASH"));
        int pid = (int)Words(id, "_NET_WM_PID").FirstOrDefault();
        return new(id, Own.Fold(pid), title.TrimEnd('\0'), cls, Visible(id), !furniture && pid != 0,
            state.Contains(Atom("_NET_WM_STATE_ABOVE")), state.Contains(Atom("_NET_WM_STATE_HIDDEN")));
    }

    public List<XWindow> Windows()
    {
        lock (gate)
        {
            var ids = Words(root, "_NET_CLIENT_LIST_STACKING");
            if (ids.Length == 0) ids = Words(root, "_NET_CLIENT_LIST");
            long desk = Words(root, "_NET_CURRENT_DESKTOP").FirstOrDefault();
            return ids.Reverse().Where(id => Words(id, "_NET_WM_DESKTOP") is not { Length: > 0 } on || (uint)on[0] == 0xFFFFFFFF || on[0] == desk)
                .Select(Read).Where(window => !window.Bounds.IsNull).ToList();
        }
    }

    public nint Active { get { lock (gate) return Words(root, "_NET_ACTIVE_WINDOW").FirstOrDefault(); } }
    public int Pid(nint window) { lock (gate) return window == 0 ? 0 : Own.Fold((int)Words(window, "_NET_WM_PID").FirstOrDefault()); }
    public XWindow? Window(nint id) { lock (gate) { var w = Read(id); return w.Bounds.IsNull ? null : w; } }
    public CGRect Root { get { lock (gate) return Place(root); } }

    void Message(nint window, string type, params long[] values)
    {
        // XClientMessageEvent on a 64-bit system: type, serial, send_event, display, window, message_type, format, data.l[5].
        var data = new byte[192];
        void Put(int at, long value) => BitConverter.TryWriteBytes(data.AsSpan(at), value);
        BitConverter.TryWriteBytes(data.AsSpan(0), 33);
        BitConverter.TryWriteBytes(data.AsSpan(16), 1);
        Put(24, display); Put(32, window); Put(40, Atom(type));
        BitConverter.TryWriteBytes(data.AsSpan(48), 32);
        for (int i = 0; i < values.Length; i++) Put(56 + 8 * i, values[i]);
        XSendEvent(display, root, false, (1 << 19) | (1 << 20), data);
        XFlush(display);
    }

    public void Activate(nint window) { lock (gate) Message(window, "_NET_ACTIVE_WINDOW", 2, 0, 0); }
    public void Minimize(nint window) { lock (gate) { XIconifyWindow(display, window, 0); XFlush(display); } }
    public void Maximize(nint window)
    {
        lock (gate) Message(window, "_NET_WM_STATE", 1, Atom("_NET_WM_STATE_MAXIMIZED_VERT"), Atom("_NET_WM_STATE_MAXIMIZED_HORZ"), 2);
    }
    public bool FullScreen(nint window, bool enabled)
    {
        lock (gate)
        {
            if (Words(window, "_NET_WM_STATE").Contains(Atom("_NET_WM_STATE_FULLSCREEN")) == enabled) return false;
            Message(window, "_NET_WM_STATE", enabled ? 1 : 0, Atom("_NET_WM_STATE_FULLSCREEN"), 0, 2);
            return true;
        }
    }

    public CGPoint? Pointer { get { lock (gate) return XQueryPointer(display, root, out _, out _, out int x, out int y, out _, out _, out _) ? new(x, y) : null; } }

    /// The process that a click at this place reaches. Click-through overlays have an empty input shape and are skipped by X itself.
    public int PidAt(CGPoint point)
    {
        lock (gate)
        {
            nint window = root;
            int found = 0;
            for (int depth = 0; depth < 12; depth++)
            {
                if (!XTranslateCoordinates(display, root, window, (int)point.X, (int)point.Y, out _, out _, out nint child) || child == 0) break;
                window = child;
                if (Words(window, "_NET_WM_PID").FirstOrDefault() is var pid and not 0) found = (int)pid;
            }
            return Own.Fold(found);
        }
    }

    // What this driver sent. The watcher crosses each one off, and whatever is left over came from the person.
    static readonly ConcurrentDictionary<(int Kind, uint Detail), ConcurrentQueue<long>> sent = new();
    static void Sending(int kind, uint detail) => sent.GetOrAdd((kind, detail), _ => new()).Enqueue(Environment.TickCount64);
    internal static bool WasSent(int kind, uint detail)
    {
        if (!sent.TryGetValue((kind, detail), out var times)) return false;
        while (times.TryDequeue(out long at)) if (Environment.TickCount64 - at < 1500) return true;
        return false;
    }

    public void Move(CGPoint to)
    {
        lock (gate) { Sending(6, 0); XTestFakeMotionEvent(display, -1, (int)Math.Round(to.X), (int)Math.Round(to.Y), 0); XFlush(display); }
    }

    public void Button(uint button, bool down)
    {
        lock (gate) { Sending(down ? 4 : 5, button); XTestFakeButtonEvent(display, button, down, 0); XFlush(display); }
    }

    void Key(uint code, bool down) { Sending(down ? 2 : 3, code); XTestFakeKeyEvent(display, code, down, 0); }

    byte Code(uint keysym)
    {
        byte code = XKeysymToKeycode(display, keysym);
        return code != 0 ? code : throw new UserIssue("Your keyboard layout has no key for this action.");
    }

    public void Press(uint keysym, KeyModifiers modifiers, bool down)
    {
        lock (gate)
        {
            var held = new List<uint>();
            if (modifiers.HasFlag(KeyModifiers.Ctrl)) held.Add(0xFFE3);
            if (modifiers.HasFlag(KeyModifiers.Shift)) held.Add(0xFFE1);
            if (modifiers.HasFlag(KeyModifiers.Alt)) held.Add(0xFFE9);
            if (modifiers.HasFlag(KeyModifiers.Win)) held.Add(0xFFEB);
            byte code = Code(keysym);
            if (down) { foreach (uint key in held) Key(Code(key), true); Key(code, true); }
            else { Key(code, false); foreach (uint key in Enumerable.Reverse(held)) Key(Code(key), false); }
            XFlush(display);
        }
    }

    int spare;
    nuint bound;

    /// Types one character whatever the keyboard layout. One the layout lacks is bound to an unused key while it is typed.
    public void Type(int rune)
    {
        lock (gate)
        {
            nuint symbol = rune switch { '\n' or '\r' => 0xFF0D, '\t' => 0xFF09, < 0x100 => (nuint)rune, _ => (nuint)(0x01000000 + rune) };
            XDisplayKeycodes(display, out int low, out int high);
            nint map = XGetKeyboardMapping(display, (byte)low, high - low + 1, out int per);
            var all = new long[(high - low + 1) * per];
            Marshal.Copy(map, all, 0, all.Length);
            XFree(map);
            for (int code = low; code <= high; code++)
                for (int level = 0; level < Math.Min(2, per); level++)
                    if ((nuint)all[(code - low) * per + level] == symbol && code != spare)
                    {
                        byte shift = Code(0xFFE1);
                        if (level == 1) Key(shift, true);
                        Key((uint)code, true); Key((uint)code, false);
                        if (level == 1) Key(shift, false);
                        XFlush(display);
                        return;
                    }
            if (spare == 0)
                for (int code = high; code >= low && spare == 0; code--)
                    if (Enumerable.Range(0, per).All(level => all[(code - low) * per + level] == 0)) spare = code;
            if (spare == 0) throw new UserIssue("Your keyboard layout has no free key for this character.");
            if (bound != symbol)
            {
                XChangeKeyboardMapping(display, spare, 2, new[] { symbol, symbol }, 1);
                XSync(display, false);
                // Apps read the new layout from an event. Typing sooner would enter the previous character.
                Thread.Sleep(60);
                bound = symbol;
            }
            Key((uint)spare, true); Key((uint)spare, false);
            XSync(display, false);
            Thread.Sleep(25);
        }
    }

    /// Gives the borrowed key back once the text is typed.
    public void Release()
    {
        lock (gate)
        {
            if (bound == 0) return;
            Thread.Sleep(60);
            XChangeKeyboardMapping(display, spare, 2, new nuint[] { 0, 0 }, 1);
            XFlush(display);
            bound = 0;
        }
    }
}

/// Listens on its own connection to the person's input, the shortcut and the window in front. It never holds any input back.
sealed class X11Watch
{
    const string Lib = "libX11.so.6", Xi = "libXi.so.6";
    [StructLayout(LayoutKind.Sequential)] struct EventMask { public int Device, Length; public nint Mask; }
    [DllImport(Lib)] static extern nint XOpenDisplay(string? name);
    [DllImport(Lib)] static extern nint XDefaultRootWindow(nint display);
    [DllImport(Lib)] static extern nint XInternAtom(nint display, string name, bool existing);
    [DllImport(Lib)] static extern int XNextEvent(nint display, nint data);
    [DllImport(Lib)] static extern int XSelectInput(nint display, nint window, nint mask);
    [DllImport(Lib)] static extern int XGrabKey(nint display, int code, uint modifiers, nint window, bool owner, int pointer, int keyboard);
    [DllImport(Lib)] static extern byte XKeysymToKeycode(nint display, nuint keysym);
    [DllImport(Lib)] static extern bool XQueryExtension(nint display, string name, out int opcode, out int first, out int error);
    [DllImport(Lib)] static extern bool XGetEventData(nint display, nint cookie);
    [DllImport(Lib)] static extern void XFreeEventData(nint display, nint cookie);
    [DllImport(Lib)] static extern bool XQueryKeymap(nint display, byte[] keys);
    [DllImport(Lib)] static extern int XFlush(nint display);
    [DllImport(Xi)] static extern int XISelectEvents(nint display, nint window, ref EventMask mask, int count);
    [DllImport(Xi)] static extern int XIQueryVersion(nint display, ref int major, ref int minor);

    public event Action? Shortcut;
    public event Action? FrontChanged;
    public event Action<bool>? Escape;
    /// Raised for every key, click or move that Airglide did not send.
    public event Action? Person;
    public static long LastPerson;

    public bool Start()
    {
        nint display;
        try { display = XOpenDisplay(null); }
        catch (DllNotFoundException) { return false; }
        if (display == 0) return false;
        nint root = XDefaultRootWindow(display);
        XSelectInput(display, root, 1 << 22);
        int letter = XKeysymToKeycode(display, 0x67), escape = XKeysymToKeycode(display, 0xFF1B);
        // Ctrl+Alt+G, also with Caps Lock or Num Lock on.
        foreach (uint locks in new uint[] { 0, 2, 16, 18 }) XGrabKey(display, letter, 4 | 8 | locks, root, false, 1, 1);
        int opcode = 0;
        try
        {
            if (XQueryExtension(display, "XInputExtension", out opcode, out _, out _))
            {
                int major = 2, minor = 2;
                XIQueryVersion(display, ref major, ref minor);
                int bits = (1 << 13) | (1 << 14) | (1 << 15) | (1 << 17);
                nint mask = Marshal.AllocHGlobal(4);
                Marshal.WriteInt32(mask, bits);
                var select = new EventMask { Device = 1, Length = 4, Mask = mask };
                XISelectEvents(display, root, ref select, 1);
            }
        }
        catch (DllNotFoundException) { opcode = -1; }
        XFlush(display);
        nint active = XInternAtom(display, "_NET_ACTIVE_WINDOW", false);
        new Thread(() => Loop(display, opcode, active, escape)) { IsBackground = true, Name = "x11-watch" }.Start();
        return true;
    }

    void Loop(nint display, int opcode, nint active, int escape)
    {
        nint data = Marshal.AllocHGlobal(256);
        while (true)
        {
            XNextEvent(display, data);
            switch (Marshal.ReadInt32(data))
            {
                case 2: Shortcut?.Invoke(); break;
                case 28: if (Marshal.ReadIntPtr(data, 40) == active) FrontChanged?.Invoke(); break;
                case 35 when Marshal.ReadInt32(data, 32) == opcode && XGetEventData(display, data):
                    // XGenericEventCookie: evtype at 36, data at 48. XIRawEvent: detail at 56.
                    int type = Marshal.ReadInt32(data, 36);
                    uint detail = (uint)Marshal.ReadInt32(Marshal.ReadIntPtr(data, 48), 56);
                    XFreeEventData(display, data);
                    bool own = X11.WasSent(type switch { 13 => 2, 14 => 3, 15 => 4, _ => 6 }, type == 17 ? 0 : detail);
                    if (own) break;
                    if (type is 13 or 14 && detail == escape) Escape?.Invoke(type == 13);
                    if (type == 14) break;
                    Volatile.Write(ref LastPerson, Environment.TickCount64);
                    Person?.Invoke();
                    break;
            }
        }
    }
}
