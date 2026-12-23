using System.Text.Json;
using static MuCraft.Native;

namespace MuCraft;

/// <summary>A rectangle in points, y down.</summary>
public readonly record struct Rect(float X0, float Y0, float X1, float Y1)
{
    /// <summary>From left to right.</summary>
    public float Width => X1 - X0;

    /// <summary>From top to bottom.</summary>
    public float Height => Y1 - Y0;
}

/// <summary>A point, y down.</summary>
public readonly record struct Point(float X, float Y);

/// <summary>The corners of a piece of text, which may be turned.</summary>
public readonly record struct Quad(Point UpperLeft, Point UpperRight, Point LowerLeft, Point LowerRight)
{
    /// <summary>The rectangle around it.</summary>
    public Rect Bounds
    {
        get
        {
            Span<float> xs = [UpperLeft.X, UpperRight.X, LowerLeft.X, LowerRight.X], ys = [UpperLeft.Y, UpperRight.Y, LowerLeft.Y, LowerRight.Y];
            xs.Sort();
            ys.Sort();
            return new(xs[0], ys[0], xs[3], ys[3]);
        }
    }
}

/// <summary>A word with its place, and its number within the line, of that within the block, and of that within the page.</summary>
public readonly record struct Word(Rect Bounds, string Text, int Block, int Line, int Number);

/// <summary>A page of a document, as it was when it was opened.</summary>
public sealed class Page : IDisposable
{
    private readonly PageHandle handle;

    internal Page(PageHandle handle, int index)
    {
        this.handle = handle;
        Index = index;
        Check(mucraft_page_size(handle, out var w, out var h, out var turned));
        (Width, Height, Rotation) = (w, h, turned);
    }

    /// <summary>Its number, from 0.</summary>
    public int Index { get; }

    /// <summary>In points, as the page is seen.</summary>
    public float Width { get; }

    /// <summary>In points, as the page is seen.</summary>
    public float Height { get; }

    /// <summary>By how many degrees the file says that it is turned.</summary>
    public int Rotation { get; }

    /// <summary>The text of the page.</summary>
    public string GetText(TextFormat format = TextFormat.Text) => TakenText(mucraft_page_text(handle, Document.Name_(format), out var b), b);

    /// <summary>The words of the page with their places.</summary>
    public IReadOnlyList<Word> GetWords() => Taken<IReadOnlyList<Word>>(mucraft_page_text(handle, "words", out var b), b, s =>
    {
        var r = new Utf8JsonReader(s);
        using var j = JsonDocument.ParseValue(ref r);
        return j.RootElement.GetProperty("pages")[0].GetProperty("words").EnumerateArray()
            .Select(w => new Word(new(w[0].GetSingle(), w[1].GetSingle(), w[2].GetSingle(), w[3].GetSingle()), w[4].GetString()!, w[5].GetInt32(), w[6].GetInt32(), w[7].GetInt32()))
            .ToArray();
    });

    /// <summary>Where a text is on the page: one place for each line that it is on.</summary>
    public IReadOnlyList<Quad> Search(string text, bool ignoreCase = true) => Taken<IReadOnlyList<Quad>>(mucraft_page_search(handle, text, ignoreCase ? 1 : 0, out var b), b, s =>
    {
        var r = new Utf8JsonReader(s);
        using var j = JsonDocument.ParseValue(ref r);
        static Point At(JsonElement q, int i) => new(q[i].GetSingle(), q[i + 1].GetSingle());
        return j.RootElement.EnumerateArray().SelectMany(f => f.EnumerateArray()).Select(q => new Quad(At(q, 0), At(q, 2), At(q, 4), At(q, 6))).ToArray();
    });

    /// <summary>Draws the page.</summary>
    /// <param name="dpi">Pixels to an inch.</param>
    /// <param name="rotate">More degrees, 90 at a time, clockwise.</param>
    /// <param name="alpha">Without white paper behind the page.</param>
    /// <param name="annotations">With annotations.</param>
    /// <param name="overprint">Whether inks print over each other; null is as the page says.</param>
    public Pixmap Render(float dpi = 72, int rotate = 0, bool alpha = false, bool annotations = true, bool? overprint = null)
    {
        mucraft_render_options_init(out var o);
        o.Zoom = dpi / 72;
        o.Rotate = rotate;
        o.Alpha = alpha ? 1 : 0;
        o.Annotations = annotations ? 1 : 0;
        o.Overprint = overprint switch { null => -1, true => 1, false => 0 };
        Check(mucraft_page_render(handle, in o, out var h));
        return new(h);
    }

    /// <summary>The page as an SVG file.</summary>
    public string ToSvg() => TakenText(mucraft_page_svg(handle, out var b), b);

    /// <summary>Frees the page.</summary>
    public void Dispose() => handle.Dispose();
}
