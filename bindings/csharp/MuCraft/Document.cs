using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Nodes;
using static MuCraft.Native;

namespace MuCraft;

/// <summary>How a document is opened.</summary>
public sealed record OpenOptions
{
    /// <summary>What opens an encrypted file.</summary>
    public string? Password { get; init; }
    /// <summary>The width of the paper in points, for documents without pages of their own (HTML, EPUB, Markdown, text). Goes with <see cref="Height"/>.</summary>
    public float? Width { get; init; }
    /// <summary>The height of the paper in points.</summary>
    public float? Height { get; init; }
    /// <summary>The margins in points.</summary>
    public float? Margin { get; init; }
    /// <summary>The size of ordinary text in points.</summary>
    public float? FontSize { get; init; }
    /// <summary>More style rules.</summary>
    public string? Css { get; init; }
    /// <summary>Without the style rules of the document itself.</summary>
    public bool Plain { get; init; }
    /// <summary>A web page looks as on a screen: its rules for print do not count.</summary>
    public bool Screen { get; init; }
    /// <summary>
    /// Reads the files that a web page or a Markdown text names: style sheets,
    /// pictures, fonts, scripts. It gets their address, seen from the page
    /// ("css/site.css", "https://example.com/logo.png"), and returns null for
    /// what is not there. Without it, and for what it does not have, files
    /// beside the page are read; those of a page in memory, and from the
    /// network, are not. It is called on several threads at once.
    /// </summary>
    public Func<string, byte[]?>? Load { get; init; }
    /// <summary>Office documents: the paper lies.</summary>
    public bool Landscape { get; init; }
    /// <summary>Office documents: the language of dates and numbers, such as "de-DE".</summary>
    public string? Locale { get; init; }
    /// <summary>Office documents: with comments.</summary>
    public bool Comments { get; init; }
    /// <summary>Presentations: with the notes of slides.</summary>
    public bool Notes { get; init; }
    /// <summary>Presentations: with hidden slides.</summary>
    public bool HiddenSlides { get; init; }
    /// <summary>Text documents: with tracked changes as such.</summary>
    public bool TrackedChanges { get; init; }

    internal string Json()
    {
        var o = new JsonObject();
        void Add(string name, JsonNode? v)
        {
            if (v != null)
                o[name] = v;
        }
        void Flag(string name, bool v)
        {
            if (v)
                o[name] = true;
        }
        Add("password", Password);
        Add("width", Width);
        Add("height", Height);
        Add("margin", Margin);
        Add("fontSize", FontSize);
        Add("css", Css);
        Add("locale", Locale);
        Flag("plain", Plain);
        Flag("screen", Screen);
        Flag("landscape", Landscape);
        Flag("comments", Comments);
        Flag("notes", Notes);
        Flag("hiddenSlides", HiddenSlides);
        Flag("trackedChanges", TrackedChanges);
        return o.ToJsonString();
    }
}

/// <summary>The ways to write the text of pages.</summary>
public enum TextFormat
{
    /// <summary>Plain text, with a form feed between pages.</summary>
    Text,
    /// <summary>Markdown with headings, lists and tables.</summary>
    Markdown,
    /// <summary>Pages that look like those of the document.</summary>
    Html,
    /// <summary>Paragraphs and headings without their places.</summary>
    Xhtml,
    /// <summary>Every character with its place.</summary>
    Xml,
    /// <summary>Lines and spans with their places and fonts.</summary>
    Json,
}

/// <summary>A bookmark; its page counts from 1 and is null when it leads to none.</summary>
public sealed record Bookmark(string Title, int? PageNumber, IReadOnlyList<Bookmark> Children);

/// <summary>
/// A document of any kind. What changes it makes a PDF file of it. Several
/// threads can use one at once.
/// </summary>
public sealed unsafe class Document : IDisposable
{
    private volatile DocHandle handle;
    private string? password;

    private Document(DocHandle handle, string name, string? password) => (this.handle, Name, this.password) = (handle, name, password);

    /// <summary>The version of the library.</summary>
    public static string LibraryVersion => Text(mucraft_version());

    /// <summary>What the document was opened as.</summary>
    public string Name { get; }

    internal DocHandle Handle => handle;

    internal string? Password => password;

    /// <summary>Opens a file of any kind. <paramref name="cancel"/> can stop that, also after a time.</summary>
    public static Document Open(string path, OpenOptions? options = null, CancellationToken cancel = default)
    {
        if (!File.Exists(path))
            throw new FileNotFoundException($"There is no file \"{path}\".", path);
        return Open(path, null, 0, options, cancel);
    }

    /// <summary>
    /// Opens a file in memory, which is copied. The end of <paramref name="name"/>
    /// (".md") tells kinds apart that look the same.
    /// </summary>
    public static Document Open(ReadOnlySpan<byte> data, string name = "", OpenOptions? options = null, CancellationToken cancel = default)
    {
        // Nothing at all is data, too.
        fixed (byte* p = data.IsEmpty ? new byte[1] : data)
            return Open(name, p, (nuint)data.Length, options, cancel);
    }

    private static Document Open(string name, byte* data, nuint length, OpenOptions? options, CancellationToken cancel)
    {
        options ??= new();
        var watch = new Watch(null, cancel, options.Load);
        return watch.Run(user =>
        {
            Check(mucraft_doc_open_with(name, data, length, options.Json(), watch.How(user), out var h));
            return new Document(h, name, options.Password);
        });
    }

    /// <summary>How many pages there are.</summary>
    public int PageCount
    {
        get
        {
            Check(mucraft_doc_page_count(handle, out var n));
            return (int)n;
        }
    }

    /// <summary>"PDF", "DOCX" and so on.</summary>
    public string Format
    {
        get
        {
            Check(mucraft_doc_format(handle, out var f));
            return Text(f);
        }
    }

    /// <summary>Whether it is a PDF file.</summary>
    public bool IsPdf => Format == "PDF";

    /// <summary>Whether a password is needed before pages can be read.</summary>
    public bool NeedsPassword
    {
        get
        {
            Check(mucraft_doc_needs_password(handle, out var n));
            return n != 0;
        }
    }

    /// <summary>Opens an encrypted document; false when the password is wrong.</summary>
    public bool Authenticate(string password)
    {
        var status = mucraft_doc_authenticate(handle, password);
        if (status == (int)MuCraftError.Password)
            return false;
        Check(status);
        this.password = password;
        return true;
    }

    /// <summary>A page, counted from 0, as it is now. Dispose it, or leave that to the garbage collector.</summary>
    public Page this[int index]
    {
        get
        {
            ArgumentOutOfRangeException.ThrowIfNegative(index);
            Check(mucraft_page_open(handle, (uint)index, out var h));
            return new(h, index);
        }
    }

    /// <summary>All pages, one after the other.</summary>
    public IEnumerable<Page> Pages
    {
        get
        {
            var n = PageCount;
            for (var i = 0; i < n; i++)
                yield return this[i];
        }
    }

    /// <summary>
    /// The text of all pages, or of a selection that counts from 1 ("1-3,7",
    /// "2-", "odd", "last"), read on all cores.
    /// </summary>
    public string GetText(TextFormat format = TextFormat.Text, string? pages = null) => TakenText(mucraft_doc_text(handle, pages, Name_(format), out var b), b);

    internal static string Name_(TextFormat f) => f.ToString().ToLowerInvariant();

    private JsonNode Json(string what) => Taken(mucraft_doc_json(handle, what, out var b), b, s => JsonNode.Parse(s)!);

    /// <summary>Pages, format and, of PDF, version, encrypted, signed, tagged and so on.</summary>
    public JsonObject Info => Json("info").AsObject();

    /// <summary>What the document says of itself: title, author, subject, keywords, creator, producer, creationDate, modDate.</summary>
    public IReadOnlyDictionary<string, string> Metadata => Json("metadata").AsObject().ToDictionary(p => p.Key, p => p.Value?.ToString() ?? "");

    /// <summary>The files that a PDF file has in it, with name and mimeType.</summary>
    public JsonArray Attachments => Json("attachments").AsArray();

    /// <summary>The fields of the form of a PDF file, with name, type, value and so on.</summary>
    public JsonArray FormFields => Json("form").AsArray();

    /// <summary>The bookmarks.</summary>
    public IReadOnlyList<Bookmark> Bookmarks
    {
        get
        {
            static Bookmark[] List(JsonNode? of) => of?.AsArray().Select(b => new Bookmark((string)b!["title"]!, (int?)b["pageNumber"], List(b["children"]))).ToArray() ?? [];
            return List(Json("bookmarks"));
        }
    }

    /// <summary>
    /// The bytes of a PDF file as it was opened or last changed, without a
    /// copy: only to be used until the document is changed or disposed.
    /// </summary>
    public ReadOnlySpan<byte> Data
    {
        get
        {
            Check(mucraft_doc_data(handle, out var p, out var n));
            return new(p, checked((int)n));
        }
    }

    private T Converted<T>(string? pages, IProgress<(int Done, int Total)>? progress, CancellationToken cancel, Reader<T> use) =>
        new Watch(progress, cancel).Run(user => Taken(mucraft_doc_convert(handle, pages, Watch.Function, user, out var b), b, use));

    /// <summary>The document, or a selection of its pages, as a new PDF file.</summary>
    public byte[] ToPdf(string? pages = null, IProgress<(int Done, int Total)>? progress = null, CancellationToken cancel = default) => Converted(pages, progress, cancel, b => b.ToArray());

    /// <summary>
    /// Writes the document as a PDF file: as it was opened or last changed, or
    /// converted when it is of another kind.
    /// </summary>
    public void Save(string path, IProgress<(int Done, int Total)>? progress = null, CancellationToken cancel = default)
    {
        using var file = File.Create(path);
        Save(file, progress, cancel);
    }

    /// <summary>The same to a stream.</summary>
    public void Save(Stream stream, IProgress<(int Done, int Total)>? progress = null, CancellationToken cancel = default)
    {
        if (IsPdf)
        {
            // Held, so that no other thread takes it away meanwhile.
            var h = handle;
            var ok = false;
            h.DangerousAddRef(ref ok);
            try
            {
                Check(mucraft_doc_data(h, out var p, out var n));
                stream.Write(new ReadOnlySpan<byte>(p, checked((int)n)));
            }
            finally
            {
                h.DangerousRelease();
            }
        }
        else
        {
            Converted(null, progress, cancel, b =>
            {
                stream.Write(b);
                return true;
            });
        }
    }

    /// <summary>
    /// Changes the document with an operation. Pages that were opened before
    /// stay as they were. Returns the document.
    /// </summary>
    public Document Apply(Operation operation, IProgress<(int Done, int Total)>? progress = null, CancellationToken cancel = default)
    {
        using var made = Operation.Run([operation], [this], password, progress, cancel);
        Check(mucraft_files_count(made, out var n));
        Check(mucraft_files_get(made, 0, out var f));
        if (n != 1 || !new ReadOnlySpan<byte>(f.Data, checked((int)f.Len)).StartsWith("%PDF"u8))
            throw new MuCraftException(MuCraftError.Argument, $"{operation.Name} does not change a document but makes others: Pdf.Run returns them");
        Check(mucraft_doc_open_memory(f.Data, f.Len, ".pdf", null, out var h));
        var old = handle;
        (handle, password) = (h, null);
        old.Dispose();
        return this;
    }

    /// <summary>Frees the document. Pages that are open stay so.</summary>
    public void Dispose() => handle.Dispose();
}
