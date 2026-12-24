# MuCraft for Python

Reads, draws, converts, changes and signs documents: PDF, Word, Excel, PowerPoint, OpenDocument, iWork, HTML, Markdown, EPUB, PostScript, CorelDRAW, Visio, images and many others. One package without dependencies, under the MIT licence.

```python
import mucraft

with mucraft.open("letter.docx") as doc:
    for page in doc:
        print(page.get_text())
        page.get_pixmap(dpi=150).save(f"page{page.number}.png")
    doc.save("letter.pdf")
```

Names are those of PyMuPDF where there is the same: `page_count`, `get_text` with `"words"`, `"blocks"`, `"dict"`, `"html"` and others, `search_for`, `get_pixmap`, `get_toc`, `set_toc`, `metadata`, `select`, `insert_pdf`, `needs_pass`, `authenticate`. Methods count pages from 0.

## Changing PDF files

Everything that the command line does to PDF files works here too, with the same names and options:

```python
doc = mucraft.open("contract.pdf")
doc.apply("stamp-text", text="Page {page} of {pages}", position="bottom", y=20)
doc.apply("sign", certificate="me.p12", certificate_password="…", reason="Agreed")
doc.save("signed.pdf")

mucraft.merge(["a.pdf", "b.docx", "c.png"])                      # bytes of one PDF file
mucraft.run("split", ["a.pdf"], every=1)                         # files with .name and .data
mucraft.run([{"op": "select", "pages": "1-3"}, {"op": "optimize"}], ["a.pdf"])
```

`mucraft.operations()` lists all of them. Selections of pages in options count from 1: `"1-3,7"`, `"2-"`, `"odd"`, `"last"`.

## Web pages

```python
doc = mucraft.open("report.html", html, load=files.get)
```

`html` is the page as bytes. `load` gets the address of each style sheet, picture, font and script as the page has it (`css/site.css`, `https://example.com/logo.png`) and returns its bytes, or `None`. Without it, a page opened by its path has the files beside it, and one in memory has none; nothing is ever read from the network. `screen=True` makes the page look as on a screen, without its rules for print.

## Pages in parallel

Work happens outside of Python's lock, so threads draw pages at the same time:

```python
from concurrent.futures import ThreadPoolExecutor

with ThreadPoolExecutor() as pool:
    pictures = list(pool.map(lambda page: page.get_pixmap(dpi=150).tobytes(), doc))
```

`pix.samples_mv` is the memory of a picture without a copy: `numpy.frombuffer(pix.samples_mv, "u1").reshape(pix.height, pix.width, pix.n)`.

Long work tells how far it is, and stops when the function returns `False`:

```python
doc.convert_to_pdf(progress=lambda done, total: print(done, "of", total))
```

`mucraft.open` takes such a function, too. It cannot say how far it is, but it stops, so work gets a time limit:

```python
end = time.monotonic() + 30
doc = mucraft.open("report.html", progress=lambda done, total: time.monotonic() < end)
```

## Errors

All are `mucraft.Error`: `PasswordError`, `FileDataError` (too damaged), `UnsupportedError`, `PageError` (also an `IndexError`), `ArgumentError` (also a `ValueError`), `Cancelled`.

## Fonts

Text of documents that bring no fonts is drawn with those of the system. Where there are none, as in small containers, the library has Liberation (with the widths of Arial, Times New Roman and Courier New) and DejaVu Sans itself; for Chinese, Japanese and Korean install one, such as `fonts-noto-cjk`.

## Building

```sh
cargo build --release -p mucraft-capi
pip wheel bindings/python          # or: python bindings/python/backend.py FOLDER
```
