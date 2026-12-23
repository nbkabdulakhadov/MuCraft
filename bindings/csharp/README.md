# MuCraft for .NET

Reads, draws, converts, changes and signs documents: PDF, Word, Excel, PowerPoint, OpenDocument, iWork, HTML, Markdown, EPUB, PostScript, CorelDRAW, Visio, images and many others. One package without dependencies, under the MIT licence; for .NET 8 and later, also with Native AOT.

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

## Memory and threads

`Pixmap.Pixels`, `Pixmap.Row` and `Document.Data` are spans over the memory of the library, without a copy; they are valid until the object is disposed. All classes can be used from several threads at once, so `Parallel.For` draws pages in parallel.

`ToPdf`, `Save`, `Apply` and `Pdf.Run` take an `IProgress<(int Done, int Total)>` and a `CancellationToken`.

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
