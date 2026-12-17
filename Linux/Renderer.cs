using System.Runtime.InteropServices;

namespace Airglide;

// Render Core's SVG with Linux fonts, including chart and diagram labels.
static class Renderer
{
    [DllImport("librsvg-2.so.2")]
    static extern nint rsvg_handle_new_from_data(byte[] data, nuint length, nint error);
    [DllImport("librsvg-2.so.2")]
    static extern nint rsvg_handle_get_pixbuf(nint handle);
    [DllImport("libgdk_pixbuf-2.0.so.0")]
    static extern int gdk_pixbuf_save_to_bufferv(nint pixbuf, out nint buffer, out nuint size,
        string format, nint keys, nint values, nint error);
    [DllImport("libgobject-2.0.so.0")]
    static extern void g_object_unref(nint handle);
    [DllImport("libglib-2.0.so.0")]
    static extern void g_free(nint buffer);

    public static (byte[], CGSize) Render(VisualScene scene, double scale)
    {
        int width = (int)Math.Ceiling(scene.Size.Width * scale);
        int height = (int)Math.Ceiling(scene.Size.Height * scale);
        if (width is < 1 or > 8192 || height is < 1 or > 8192)
            throw new UserIssue("The drawing is too large to render.");
        string svg = Regex.Replace(scene.Svg(), @"\A<svg [^>]+?viewBox=",
            $"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=");
        byte[] data = Encoding.UTF8.GetBytes(svg);
        nint handle = rsvg_handle_new_from_data(data, (nuint)data.Length, 0);
        if (handle == 0) throw new UserIssue("Could not load the drawing.");
        nint image = 0, buffer = 0;
        try
        {
            image = rsvg_handle_get_pixbuf(handle);
            if (image == 0 || gdk_pixbuf_save_to_bufferv(image, out buffer, out var size, "png", 0, 0, 0) == 0)
                throw new UserIssue("Could not render the drawing.");
            byte[] png = new byte[checked((int)size)];
            Marshal.Copy(buffer, png, 0, png.Length);
            return (png, new(width, height));
        }
        finally
        {
            g_free(buffer);
            if (image != 0) g_object_unref(image);
            g_object_unref(handle);
        }
    }
}
