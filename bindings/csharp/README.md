# MuCraft for .NET

Reads, draws, converts, changes and signs documents: PDF, Word, Excel, PowerPoint, OpenDocument, iWork, HTML, Markdown, EPUB, PostScript, CorelDRAW, Visio, images and many others. One package without dependencies, under the MIT licence; for .NET 8, 9, 10 and 11, also with Native AOT.

```csharp
using MuCraft;

using var doc = Document.Open("letter.docx");
Console.WriteLine(doc.GetText());
using (var page = doc[0])
using (var picture = page.Render(dpi: 150))
    picture.Save("page.png");
doc.Save("letter.pdf");
```

## Changing PDF files

Everything that the command line does to PDF files works here too, with the same names and options:

```csharp
using var doc = Document.Open("contract.pdf");
doc.Apply(new("stamp-text") { ["text"] = "Page {page} of {pages}", ["position"] = "bottom", ["y"] = 20 })
   .Apply(new("sign") { ["certificatePassword"] = "…", Files = { ["certificate"] = "me.p12" } });
doc.Save("signed.pdf");

byte[] all = Pdf.Merge("a.pdf", "b.docx", "c.png");
foreach (var part in Pdf.Run(new Operation("split") { ["every"] = 1 }, "a.pdf"))
    part.Save("parts");
```

`Pdf.Operations` lists all of them. Selections of pages in options count from 1: `"1-3,7"`, `"2-"`, `"odd"`, `"last"`; the indexer of a document counts from 0.

## Web pages

```csharp
using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(30));
using var doc = Document.Open(html, "report.html", new()
{
    PageSize = "A4",
    Load = address => files.TryGetValue(address, out var file) ? file : null,
}, timeout.Token);
doc.Save("report.pdf");
```

`html` is the page as bytes. `Load` reads what it names: style sheets, pictures, fonts and scripts, by their address as the page has it (`css/site.css`, `https://example.com/logo.png`). Without it, a page opened by its path has the files beside it, and one in memory has none; nothing is ever read from the network. `Screen = true` makes the page look as on a screen, without its rules for print.

## Memory and threads

`Pixmap.Pixels`, `Pixmap.Row` and `Document.Data` are spans over the memory of the library, without a copy; they are valid until the object is disposed. All classes can be used from several threads at once, so `Parallel.For` draws pages in parallel.

`ToPdf`, `Save`, `Apply` and `Pdf.Run` take an `IProgress<(int Done, int Total)>` and a `CancellationToken`. `Document.Open` takes a `CancellationToken`, too: that is where a web page or an office document is laid out, so most of the time goes there.

Failures are `MuCraftException` with a kind in `Error`; cancelled work throws `OperationCanceledException`, a page that is not there `ArgumentOutOfRangeException`.

## Fonts

Text of documents that bring no fonts is drawn with those of the system. Where there are none, as in small containers, the library has Liberation (with the widths of Arial, Times New Roman and Courier New) and DejaVu Sans itself; for Chinese, Japanese and Korean install one, such as `fonts-noto-cjk`.

## Building

```sh
cargo build --release -p mucraft-capi
mkdir -p bindings/csharp/runtimes/linux-x64/native
cp target/release/libmucraft.so bindings/csharp/runtimes/linux-x64/native/
dotnet pack bindings/csharp/MuCraft -c Release -o FOLDER
```

Programs that keep the library elsewhere say where in `MUCRAFT_LIB`.

A library for Linux works with the glibc of the system that it was built in, and newer ones. One built on a new desktop does not load in the older system of a container (`version 'GLIBC_2.39' not found`); build it in an old one:

```sh
docker run --rm -v "$PWD:/src" -w /src quay.io/pypa/manylinux_2_28_x86_64 sh -ec '
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal && . ~/.cargo/env
    export PATH=/opt/python/cp312-cp312/bin:$PATH
    tools/release.sh linux-x64'
tools/release.sh nuget             # dist/MuCraft.VERSION.nupkg, for glibc 2.28 and later
```

`tools/release.sh linux-musl-x64` in `rust:1-alpine` adds the library for Alpine.
