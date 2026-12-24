"""Opens, draws, merges, signs and converts: smoke.py CERTIFICATE.p12 PASSWORD

Uses the package beside it with the library that MUCRAFT_LIB names, or without
that the installed one."""

import os
import pathlib
import sys
import tempfile
import threading
import time

if os.environ.get("MUCRAFT_LIB"):
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "src"))

import mucraft

NOTE = "# Hello\n\nHello from *MuCraft*. Привет!\n\n- one\n- two\n".encode()


def raises(kind, f, *args, **named):
    try:
        f(*args, **named)
    except kind as e:
        assert str(e), "an error without a text"
        return e
    raise AssertionError(f"no {kind.__name__}")


def reading(folder):
    path = folder / "note.md"
    path.write_bytes(NOTE)
    with mucraft.open(path) as doc:
        assert len(doc) == doc.page_count == 1 and not doc.is_pdf and not doc.needs_pass
        page = doc[-1]
        assert page.number == 0 and 594 < page.rect.width < 597
        assert "Hello from MuCraft. Привет!" in page.get_text()
        assert [w[4] for w in page.get_text("words")][:3] == ["Hello", "Hello", "from"]
        x0, y0, x1, y1, text, number, kind = page.get_text("blocks")[0]
        assert 0 < x0 < x1 < 600 and 0 < y0 < y1 < 200 and text.startswith("Hello\n") and (number, kind) == (0, 0)
        spans = [s for b in page.get_text("dict")["blocks"] for n in b["lines"] for s in n["spans"]]
        assert any(s["text"].strip() == "MuCraft" and s["flags"] & 2 for s in spans)
        assert "*MuCraft*" in page.get_text("markdown") and "<svg" in page.get_svg_image()
        found = page.search_for("hello")
        assert len(found) == 2 and found[0].y1 <= found[1].y0 and found == [q.rect for q in page.search_for("hello", quads=True)]
        assert doc.get_toc() == [[1, "Hello", 1]]
        raises(IndexError, doc.load_page, 1)
        doc.save(folder / "note.pdf")
    raises(ValueError, len, doc)
    raises(FileNotFoundError, mucraft.open, folder / "none.pdf")
    raises(mucraft.FileDataError, mucraft.open, stream=b"%PDF-1.4 and nothing", filetype="pdf")
    raises(mucraft.ArgumentError, mucraft.open, path, colour=1)
    return folder / "note.pdf"


def opening():
    # What a page names comes from a function, by its address.
    html = b"<link rel=stylesheet href='css/a.css'><style>@media print { p { display: none } }</style><p>Shown<img src='https://example.com/x.svg'>"
    asked = []

    def load(name):
        asked.append(name)
        return b"p::after { content: 'styled' }" if name.endswith(".css") else None

    text = mucraft.open(stream=html, filetype="html", screen=True, load=load)[0].get_text()
    assert "Shown" in text and "styled" in text and {"css/a.css", "https://example.com/x.svg"} <= set(asked), (text, asked)
    assert "Shown" not in mucraft.open(stream=html, filetype="html")[0].get_text()
    raises(ZeroDivisionError, mucraft.open, stream=html, filetype="html", load=lambda _: 1 / 0)
    # One that never ends is stopped.
    end = time.monotonic() + 0.2
    raises(mucraft.Cancelled, mucraft.open, stream=b"<p>x<script>while (true) {}</script>", filetype="html", progress=lambda *_: time.monotonic() < end)
    assert time.monotonic() < end + 5


def drawing(pdf, folder):
    doc = mucraft.open(pdf)
    assert doc.is_pdf and doc.metadata["format"].startswith("PDF ")
    pix = doc[0].get_pixmap(dpi=144)
    assert abs(pix.width - 1191) <= 1 and pix.n == 3 and len(pix.samples) == pix.stride * pix.height
    view = pix.samples_mv
    dark = sum(v < 64 for v in view)
    assert 500 < dark < len(view) / 10 and pix.pixel(0, 0) == (255, 255, 255)
    turned = doc[0].get_pixmap(matrix=mucraft.Matrix(2, 2).prerotate(90))
    assert (turned.width, turned.height) == (pix.height, pix.width)
    assert doc[0].get_pixmap(alpha=True).pixel(0, 0) == (0, 0, 0, 0)
    for name, start in (("a.png", b"\x89PNG"), ("a.jpg", b"\xff\xd8"), ("a.webp", b"RIFF")):
        pix.save(folder / name)
        assert (folder / name).read_bytes().startswith(start)
    del pix, doc
    assert sum(v < 64 for v in view) == dark, "the pixels are gone while they are used"


def changing(pdf):
    out = mucraft.open(stream=mucraft.merge([pdf, ("b.md", NOTE), pdf.read_bytes()]))
    assert len(out) == 3
    out.apply("stamp-text", text="DRAFT {page}", position="center", font_size=40)
    assert "DRAFT 3" in out[2].get_text()
    out.select([2, 0])
    out.insert_pdf(out, from_page=1, start_at=0)
    out.delete_page()
    assert ["DRAFT 1" in p.get_text() for p in out] == [True, False]
    out.set_metadata({"title": "Тест", "author": "me"})
    assert out.metadata["title"] == "Тест" and out.metadata["author"] == "me"
    toc = [[1, "One", 1], [2, "Two", 2], [1, "Three", 2]]
    out.set_toc(toc)
    assert out.get_toc() == toc
    parts = mucraft.run("split", out, every=1)
    assert [f.name for f in parts] == ["document_0.pdf", "document_1.pdf"] and all(f.data.startswith(b"%PDF") for f in parts)
    both = mucraft.open()
    for f in parts:
        both.insert_pdf(mucraft.open(stream=f.data))
    assert len(both) == 2
    assert {"merge", "sign"} <= {o["name"] for o in mucraft.operations()}
    raises(mucraft.ArgumentError, out.apply, "rotate")

    out.apply("encrypt", user_password="word", owner_password="other")
    assert out.needs_pass and not out.authenticate("no")
    raises(mucraft.PasswordError, out.load_page, 0)
    assert out.authenticate("word") and len(out) == 2
    raises(mucraft.PasswordError, mucraft.open, stream=out.tobytes(), password="no")


def signing(pdf, certificate, password):
    doc = mucraft.open(pdf)
    assert not doc.info()["signed"]
    doc.apply("sign", certificate=certificate, certificate_password=password, reason="a test")
    assert doc.info()["signed"] and doc.form_fields()[0]["type"] == "signature"


def converting():
    doc = mucraft.open(stream=b"# One\n\n" + b"many words of text " * 9000, filetype="md", width=300, height=400)
    n, seen = len(doc), []
    assert n > 10 and doc[0].rect[2:] == (300, 400)
    pdf = doc.convert_to_pdf(progress=lambda done, total: seen.append((done, total)))
    assert seen[-1] == (n, n) and len(mucraft.open(stream=pdf)) == n
    assert len(mucraft.open(stream=doc.convert_to_pdf("2-4"))) == 3
    raises(mucraft.Cancelled, doc.convert_to_pdf, progress=lambda done, total: False)
    raises(ZeroDivisionError, doc.convert_to_pdf, progress=lambda done, total: 1 // 0)

    # Pages at once, and a document that is closed while others draw it.
    alone = [doc[i].get_pixmap().samples for i in range(8)]
    drawn = [None] * 8

    def draw(i):
        drawn[i] = doc[i].get_pixmap().samples

    threads = [threading.Thread(target=draw, args=(i,)) for i in range(8)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert drawn == alone
    pages = list(doc)
    threads = [threading.Thread(target=p.get_pixmap) for p in pages]
    for t in threads:
        t.start()
    doc.close()
    for t in threads:
        t.join()
    assert pages[0].get_text().startswith("One")

    if hasattr(os, "fork"):
        import warnings

        with warnings.catch_warnings():
            warnings.simplefilter("ignore", DeprecationWarning)
            child = os.fork()
        if child == 0:
            os._exit(0 if pages[1].get_pixmap().samples == alone[1] else 1)
        assert os.waitpid(child, 0)[1] == 0, "drawing after a fork"


def main(certificate, password):
    with tempfile.TemporaryDirectory() as folder:
        folder = pathlib.Path(folder)
        pdf = reading(folder)
        opening()
        drawing(pdf, folder)
        changing(pdf)
        signing(pdf, certificate, password)
        converting()
    print(f"Python {sys.version.split()[0]}: all is well, MuCraft {mucraft.__version__}")


main(*sys.argv[1:])
