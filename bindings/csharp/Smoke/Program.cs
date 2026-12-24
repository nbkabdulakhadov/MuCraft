// Opens, draws, merges, signs and converts: Smoke CERTIFICATE.p12 PASSWORD

using System.Diagnostics.CodeAnalysis;
using System.Runtime.CompilerServices;
using MuCraft;

var note = "# Hello\n\nHello from *MuCraft*. Привет!\n\n- one\n- two\n"u8.ToArray();
var folder = Directory.CreateTempSubdirectory("mucraft").FullName;
try
{
    var path = Path.Combine(folder, "note.md");
    var pdf = Path.Combine(folder, "note.pdf");
    File.WriteAllBytes(path, note);
    Reading(path, pdf);
    Opening();
    Drawing(pdf);
    Changing(pdf);
    Signing(pdf, args[0], args[1]);
    Converting();
}
finally
{
    Directory.Delete(folder, true);
}
Console.WriteLine($"C# on .NET {Environment.Version}: all is well, MuCraft {Document.LibraryVersion}");

void Reading(string path, string pdf)
{
    using var doc = Document.Open(path);
    That(doc.PageCount == 1 && !doc.IsPdf && !doc.NeedsPassword);
    using var page = doc[0];
    That(page.Index == 0 && page.Width is > 594 and < 597);
    That(page.GetText().Contains("Hello from MuCraft. Привет!"));
    That(page.GetWords().Take(3).Select(w => w.Text).SequenceEqual(["Hello", "Hello", "from"]));
    That(page.GetText(TextFormat.Markdown).Contains("*MuCraft*") && page.ToSvg().Contains("<svg"));
    var found = page.Search("hello");
    That(found.Count == 2 && found[0].Bounds.Y1 <= found[1].Bounds.Y0 && found[0].Bounds is { X0: > 0, Width: > 10 });
    That(page.Search("hello", ignoreCase: false).Count == 0);
    That(doc.Bookmarks is [{ Title: "Hello", PageNumber: 1, Children.Count: 0 }]);
    Throws<ArgumentOutOfRangeException>(() => doc[1]);
    Throws<ArgumentOutOfRangeException>(() => doc[-1]);
    doc.Save(pdf);
    doc.Dispose();
    That(page.GetText().Contains("Hello"));
    Throws<ObjectDisposedException>(() => doc.PageCount);
    Throws<FileNotFoundException>(() => Document.Open(path + ".none"));
    That(Throws<MuCraftException>(() => Document.Open("%PDF-1.4 and nothing"u8)).Error == MuCraftError.Syntax);
    That(Throws<MuCraftException>(() => Document.Open(path, new() { Width = 100 })).Error == MuCraftError.Argument);
}

void Opening()
{
    // What a page names comes from a function, by its address.
    var html = "<link rel=stylesheet href='css/a.css'><style>@media print { p { display: none } }</style><p>Shown<img src='https://example.com/x.svg'>"u8.ToArray();
    var asked = new List<string>();
    byte[]? Load(string name)
    {
        lock (asked)
            asked.Add(name);
        return name.EndsWith(".css") ? "p { width: 900px; break-after: page } p::after { content: 'styled' }"u8.ToArray() : null;
    }
    using (var doc = Document.Open(html, "a.html", new() { Screen = true, Load = Load }))
        That(doc.GetText().Contains("Shown") && doc.GetText().Contains("styled"));
    That(asked.Contains("css/a.css") && asked.Contains("https://example.com/x.svg"));
    using (var doc = Document.Open(html, "a.html"))
        That(!doc.GetText().Contains("Shown"));
    That(Throws<InvalidOperationException>(() => Document.Open(html, "a.html", new() { Load = _ => throw new IOException("no") })).InnerException is IOException);
    // One that never ends is stopped.
    var endless = "<p>x<script>while (true) {}</script>"u8.ToArray();
    var clock = System.Diagnostics.Stopwatch.StartNew();
    using var late = new CancellationTokenSource(TimeSpan.FromMilliseconds(200));
    That(Throws<OperationCanceledException>(() => Document.Open(endless, "a.html", cancel: late.Token)).CancellationToken == late.Token);
    That(clock.Elapsed.TotalSeconds < 5);
    Throws<OperationCanceledException>(() => Document.Open(html, "a.html", cancel: new(true)));
}

void Drawing(string pdf)
{
    using var doc = Document.Open(pdf);
    That(doc.IsPdf && doc.Data.StartsWith("%PDF"u8));
    using var page = doc[0];
    using var pix = page.Render(dpi: 144);
    That(Math.Abs(pix.Width - 1191) <= 1 && pix.Channels == 3 && pix.Pixels.Length == pix.Stride * pix.Height);
    var dark = 0;
    foreach (var v in pix.Pixels)
        dark += v < 64 ? 1 : 0;
    That(dark > 500 && dark < pix.Pixels.Length / 10 && pix.Row(0)[0] == 255);
    using var turned = page.Render(144, rotate: 90, alpha: true);
    That(turned.Width == pix.Height && turned.Height == pix.Width && turned.Channels == 4 && turned.Pixels[3] == 0);
    That(pix.Encode().AsSpan(1).StartsWith("PNG"u8) && pix.Encode("jpeg", 80).Length > 1000);
    pix.Save(pdf + ".webp");
    That(File.ReadAllBytes(pdf + ".webp").AsSpan().StartsWith("RIFF"u8));
    turned.Dispose();
    Throws<ObjectDisposedException>(() => turned.Pixels.Length);
}

void Changing(string pdf)
{
    using var doc = Document.Open(Pdf.Merge(pdf, new NamedFile("b.md", note), pdf));
    That(doc.PageCount == 3);
    doc.Apply(new("stamp-text") { ["text"] = "DRAFT {page}", ["position"] = "center", ["fontSize"] = 40 })
        .Apply(new("select") { ["pages"] = "3,1" })
        .Apply(new("set-metadata") { ["title"] = "Тест" });
    That(doc.GetText(pages: "1").Contains("DRAFT 3") && doc.Metadata["title"] == "Тест");
    var parts = Pdf.Run(new Operation("split") { ["every"] = 1 }, doc);
    That(parts.Select(p => p.Name).SequenceEqual(["document_0.pdf", "document_1.pdf"]));
    using var both = Document.Open(parts[0].Data.Span);
    both.Apply(new("insert") { ["at"] = 1, Files = { ["source"] = parts[1] } });
    That(both.PageCount == 2);
    That(Pdf.Operations.Any(o => (string?)o!["name"] == "merge"));
    That(Throws<MuCraftException>(() => both.Apply(new("rotate"))).Error == MuCraftError.Argument);
    Throws<MuCraftException>(() => both.Apply(new("split") { ["every"] = 1 }));

    both.Apply(new("encrypt") { ["userPassword"] = "word", ["ownerPassword"] = "other" });
    That(both.NeedsPassword && !both.Authenticate("no"));
    That(Throws<MuCraftException>(() => both[0]).Error == MuCraftError.Password);
    That(both.Authenticate("word") && both.PageCount == 2);
    var kept = both.Data.ToArray();
    That(Throws<MuCraftException>(() => Document.Open(kept, options: new() { Password = "no" })).Error == MuCraftError.Password);
    both.Apply(new("decrypt"));
    That(!both.NeedsPassword && both.PageCount == 2);
}

void Signing(string pdf, string certificate, string password)
{
    using var doc = Document.Open(pdf);
    That(!(bool)doc.Info["signed"]!);
    doc.Apply(new("sign") { ["certificatePassword"] = password, ["reason"] = "a test", Files = { ["certificate"] = certificate } });
    That((bool)doc.Info["signed"]! && (string?)doc.FormFields[0]!["type"] == "signature");
}

void Converting()
{
    var text = System.Text.Encoding.UTF8.GetBytes("# One\n\n" + string.Concat(Enumerable.Repeat("many words of text ", 9000)));
    using var doc = Document.Open(text, ".md", new() { Width = 300, Height = 400 });
    var n = doc.PageCount;
    That(n > 10);
    var seen = new Seen();
    using (var made = Document.Open(doc.ToPdf(progress: seen)))
        That(made.PageCount == n && seen.Last == (n, n));
    using (var some = Document.Open(doc.ToPdf("2-4")))
        That(some.PageCount == 3);
    using var stop = new CancellationTokenSource();
    seen.Then = stop.Cancel;
    That(Throws<OperationCanceledException>(() => doc.ToPdf(progress: seen, cancel: stop.Token)).CancellationToken == stop.Token);
    seen.Then = () => throw new FormatException();
    That(Throws<InvalidOperationException>(() => doc.ToPdf(progress: seen)).InnerException is FormatException);

    // Pages at once, and a document that is disposed while others draw it.
    byte[] Draw(int i)
    {
        using var page = doc[i];
        using var pix = page.Render();
        return pix.Pixels.ToArray();
    }
    var alone = Enumerable.Range(0, 8).Select(Draw).ToArray();
    var drawn = new byte[8][];
    Parallel.For(0, 8, i => drawn[i] = Draw(i));
    That(alone.Zip(drawn).All(p => p.First.AsSpan().SequenceEqual(p.Second)));
    var pages = doc.Pages.ToArray();
    var work = Task.Run(() => Parallel.ForEach(pages, p => p.Render().Dispose()));
    doc.Dispose();
    work.Wait();
    for (var i = 0; i < 200; i++)
        _ = pages[i % n].Render(30);
    GC.Collect();
    GC.WaitForPendingFinalizers();
    That(pages[0].GetText().StartsWith("One"));
}

static void That([DoesNotReturnIf(false)] bool ok, [CallerArgumentExpression(nameof(ok))] string? what = null, [CallerLineNumber] int line = 0)
{
    if (!ok)
        throw new InvalidOperationException($"line {line}: not {what}");
}

static T Throws<T>(Func<object?> f, [CallerArgumentExpression(nameof(f))] string? what = null) where T : Exception
{
    try
    {
        f();
    }
    catch (T e)
    {
        That(e.Message.Length > 0);
        return e;
    }
    throw new InvalidOperationException($"no {typeof(T).Name}: {what}");
}

sealed class Seen : IProgress<(int Done, int Total)>
{
    public (int, int) Last;
    public Action? Then;

    public void Report((int Done, int Total) value)
    {
        Last = value;
        Then?.Invoke();
    }
}
