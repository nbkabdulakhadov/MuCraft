"""MuCraft: reads, draws, converts, changes and signs documents.

    import mucraft

    with mucraft.open("letter.docx") as doc:
        for page in doc:
            print(page.get_text())
            page.get_pixmap(dpi=150).save(f"page{page.number}.png")
        doc.save("letter.pdf")

The names are those of PyMuPDF where there is the same. Methods count pages
from 0; `pages` in the options of operations is a selection as on the command
line, from 1: "1-3,7", "2-", "odd", "last".
"""

import ctypes
import itertools
import json
import math
import os
from builtins import open as _open_file
from ctypes import byref, c_char_p, c_float, c_int32, c_size_t, c_uint32, c_void_p
from typing import Any, Callable, Dict, Iterable, Iterator, List, NamedTuple, Optional, Sequence, Tuple, Union

from . import _native
from ._native import ArgumentError, Cancelled, Error, FileDataError, PageError, PasswordError, UnsupportedError, call, copied, make, taken

__all__ = [
    "open", "run", "merge", "operations", "Document", "Page", "Pixmap", "Rect", "Quad", "Matrix", "File",
    "Error", "FileDataError", "PasswordError", "UnsupportedError", "PageError", "ArgumentError", "Cancelled",
]

__version__: str = _native.lib.mucraft_version().decode()

#: Is told how much is done; returns False to stop.
Progress = Callable[[int, int], Any]

#: Reads a file that a page names, by its address; None when there is none.
Load = Callable[[str], Optional[bytes]]


class Rect(NamedTuple):
    """A rectangle in points, y down."""

    x0: float
    y0: float
    x1: float
    y1: float

    @property
    def width(self) -> float:
        return self.x1 - self.x0

    @property
    def height(self) -> float:
        return self.y1 - self.y0


class Quad(NamedTuple):
    """The corners of a piece of text, which may be turned."""

    ul: Tuple[float, float]
    ur: Tuple[float, float]
    ll: Tuple[float, float]
    lr: Tuple[float, float]

    @property
    def rect(self) -> Rect:
        xs, ys = zip(*self)
        return Rect(min(xs), min(ys), max(xs), max(ys))


class _Matrix(NamedTuple):
    a: float = 1.0
    b: float = 0.0
    c: float = 0.0
    d: float = 1.0
    e: float = 0.0
    f: float = 0.0


class Matrix(_Matrix):
    """How a page is drawn: Matrix(2, 2) is twice as large, Matrix(90) turned."""

    __slots__ = ()

    def __new__(cls, *args: float) -> "Matrix":
        if len(args) == 1:
            return cls().prerotate(*args)
        if len(args) == 2:
            args = (args[0], 0.0, 0.0, args[1])
        return super().__new__(cls, *args)

    def prerotate(self, degrees: float) -> "Matrix":
        s, c = math.sin(math.radians(degrees)), math.cos(math.radians(degrees))
        a, b, x, y, e, f = self
        return Matrix(c * a + s * x, c * b + s * y, c * x - s * a, c * y - s * b, e, f)


class File(NamedTuple):
    """A file that an operation has made."""

    name: str
    data: bytes

    def save(self, folder: Union[str, "os.PathLike[str]"] = ".") -> str:
        """Writes it into a folder and returns its path."""
        path = os.path.join(folder, os.path.basename(self.name))
        with _open_file(path, "wb") as f:
            f.write(self.data)
        return path


def _camel(name: str) -> str:
    first, *more = name.split("_")
    return first + "".join(w[:1].upper() + w[1:] for w in more)


def _bytes(data) -> bytes:
    return data if isinstance(data, bytes) else bytes(memoryview(data))


def _text(s: Optional[str]) -> Optional[bytes]:
    return None if s is None else s.encode()


def _is_data(v) -> bool:
    return isinstance(v, (bytes, bytearray, memoryview))


def _read(path) -> bytes:
    with _open_file(path, "rb") as f:
        return f.read()


def _selection(pages: Iterable[int], count: int) -> str:
    """Pages from 0, also from the end, as a selection from 1."""
    out = []
    for p in pages:
        if not -count <= p < count:
            raise PageError(f"there is no page {p}: the document has {count}, counted from 0")
        out.append(str(p % count + 1))
    if not out:
        raise ArgumentError("no page is left")
    return ",".join(out)


def operations() -> List[Dict[str, Any]]:
    """All operations with their options, as run() and Document.apply() take them."""
    return json.loads(taken("operations"))


_kinds: Dict[Tuple[str, str], str] = {}


def _takes_file(op: str, option: str) -> bool:
    if not _kinds:
        _kinds.update({(o["name"], p["name"]): p["type"] for o in operations() for p in o["options"]})
    return _kinds.get((op, option)) == "file"


class _Files:
    """The files of a call, each with a name of its own."""

    def __init__(self):
        self.files: List[Tuple[str, bytes]] = []

    def add(self, name: str, data) -> str:
        name = os.path.basename(name) or "file"
        taken_names, first = {n for n, _ in self.files}, name
        for i in itertools.count(2):
            if name not in taken_names:
                break
            stem, ext = os.path.splitext(first)
            name = f"{stem}-{i}{ext}"
        self.files.append((name, _bytes(data)))
        return name

    def given(self, f) -> None:
        """A file as run() takes it."""
        if isinstance(f, Document):
            self.add(f._file_name(), f._unlocked())
        elif _is_data(f):
            self.add("file", f)
        elif isinstance(f, tuple):
            self.add(os.fspath(f[0]), f[1])
        else:
            self.add(os.fspath(f), _read(f))

    def value(self, v, file: bool = False):
        """The value of an option; data and paths become files."""
        if _is_data(v):
            return self.add("option", v)
        if isinstance(v, Document):
            return self.add(v._file_name(), v._unlocked())
        if file and isinstance(v, tuple):
            return self.add(*v)
        if isinstance(v, os.PathLike) or file and isinstance(v, str) and v not in {n for n, _ in self.files}:
            return self.add(os.fspath(v), _read(v))
        if isinstance(v, dict):
            return {k: self.value(x) for k, x in v.items()}
        if isinstance(v, (list, tuple)):
            return [self.value(x) for x in v]
        return v

    def stage(self, op: str, options: Dict[str, Any]) -> Dict[str, Any]:
        op, out = op.replace("_", "-"), {}
        for k, v in options.items():
            k = _camel(k)
            if v is not None:
                out[k] = self.value(v, _takes_file(op, k))
        return {"op": op, **out}


def _run(stages: List[Dict[str, Any]], files: _Files, password: Optional[str], progress: Optional[Progress]) -> List[File]:
    n = len(files.files)
    # The pointers are to bytes that `files` holds.
    given = (_native.File * n)(*[_native.File(name.encode(), ctypes.cast(data, c_void_p), len(data)) for name, data in files.files])
    made = _native.watched(progress, lambda heard: make("files", "run", json.dumps(stages).encode(), given, n, _text(password), heard, None))
    count, out, f = c_size_t(), [], _native.File()
    call("files_count", made, byref(count))
    for i in range(count.value):
        call("files_get", made, i, byref(f))
        out.append(File(f.name.decode(), copied(f.data, f.len)))
    return out


def run(op, files: Iterable[Any], *, password: Optional[str] = None, progress: Optional[Progress] = None, **options) -> List[File]:
    """Takes files through one operation, or through several in turn.

        run("merge", ["a.pdf", "b.docx"])
        run("split", ["a.pdf"], every=1)
        run([{"op": "select", "pages": "1-3"}, {"op": "optimize"}], ["a.pdf"])

    A file is a path, a Document, bytes, or a pair of a name and bytes. Those
    that are not PDF are converted first. Options that take a file also take
    these. operations() lists all operations.
    """
    if isinstance(files, (str, os.PathLike, Document)) or _is_data(files):
        files = [files]
    all_files = _Files()
    for f in files:
        all_files.given(f)
    if isinstance(op, str):
        stages = [all_files.stage(op, options)]
    elif options:
        raise ArgumentError("options of a list of operations are in the list")
    else:
        stages = [all_files.stage(s["op"], {k: v for k, v in s.items() if k != "op"}) for s in ([op] if isinstance(op, dict) else op)]
    return _run(stages, all_files, password, progress)


def merge(files: Iterable[Any], *, password: Optional[str] = None, progress: Optional[Progress] = None, **options) -> bytes:
    """Documents of any kind, one after the other, as one PDF file."""
    return run("merge", files, password=password, progress=progress, **options)[0].data


class Pixmap:
    """A page as pixels: rows from the top, RGB or RGBA."""

    def __init__(self, handle):
        self._h = handle
        self._info = info = _native.PixmapInfo()
        call("pixmap_info", handle, byref(info))
        self.width: int = info.width
        self.height: int = info.height
        self.n: int = info.channels
        self.stride: int = info.stride
        self.alpha: bool = info.channels == 4

    w = property(lambda self: self.width)
    h = property(lambda self: self.height)

    @property
    def samples_mv(self) -> memoryview:
        """The pixels without a copy. Colours are multiplied by alpha."""
        array = (ctypes.c_ubyte * self._info.len).from_address(self._info.data)
        array._owner = self._h  # which lives as long as the view
        return memoryview(array).cast("B").toreadonly()

    @property
    def samples(self) -> bytes:
        return copied(self._info.data, self._info.len)

    def pixel(self, x: int, y: int) -> Tuple[int, ...]:
        if not (0 <= x < self.width and 0 <= y < self.height):
            raise IndexError("there is no such pixel")
        at = y * self.stride + x * self.n
        return tuple(self.samples_mv[at : at + self.n])

    def tobytes(self, output: str = "png", jpg_quality: int = 0) -> bytes:
        """As a file: png, jpeg, webp, ppm, pgm, pbm or pam."""
        return taken("pixmap_encode", self._h, output.encode(), jpg_quality)

    def save(self, filename, output: Optional[str] = None, jpg_quality: int = 0) -> None:
        """Writes a file, of the kind that its name says."""
        data = self.tobytes(output or os.path.splitext(os.fspath(filename))[1][1:] or "png", jpg_quality)
        with _open_file(filename, "wb") as f:
            f.write(data)

    def __repr__(self) -> str:
        return f"<Pixmap {self.width} x {self.height}, {'RGBA' if self.alpha else 'RGB'}>"


class Page:
    """A page of a document, as it was when it was loaded."""

    def __init__(self, parent: "Document", number: int):
        self.parent = parent
        self.number = number
        self._h = make("page", "page_open", parent._open(), number)
        w, h, turned = c_float(), c_float(), c_int32()
        call("page_size", self._h, byref(w), byref(h), byref(turned))
        #: As the page is seen; it starts at (0, 0).
        self.rect = Rect(0.0, 0.0, w.value, h.value)
        self.rotation: int = turned.value

    def bound(self) -> Rect:
        return self.rect

    def get_text(self, option: str = "text"):
        """The text of the page.

        "text", "markdown", "html", "xhtml", "xml" and "json" are strings.
        "words" is a list of (x0, y0, x1, y1, word, block, line, word number),
        "blocks" one of (x0, y0, x1, y1, text, block, 0), and "dict" has blocks
        of lines of spans with their fonts, as in PyMuPDF.
        """
        if option not in ("words", "blocks", "dict"):
            return taken("page_text", self._h, option.encode()).decode()
        page = json.loads(taken("page_text", self._h, b"words" if option == "words" else b"json"))["pages"][0]
        if option == "words":
            return [tuple(w) for w in page["words"]]
        if option == "blocks":
            return [(*_box(b["bbox"]), "".join(line["text"] + "\n" for line in b["lines"]), i, 0) for i, b in enumerate(page["blocks"])]
        return {"width": page["width"], "height": page["height"], "blocks": [_block(i, b) for i, b in enumerate(page["blocks"])]}

    def search_for(self, text: str, *, quads: bool = False, ignore_case: bool = True) -> List[Any]:
        """Where a text is: a Rect, or a Quad, for each line that it is on."""
        found = json.loads(taken("page_search", self._h, text.encode(), ignore_case))
        out = [Quad(*zip(q[::2], q[1::2])) for f in found for q in f]
        return out if quads else [q.rect for q in out]

    def get_pixmap(self, *, matrix: Optional[Sequence[float]] = None, dpi: Optional[float] = None, alpha: bool = False, annots: bool = True, overprint: Optional[bool] = None) -> Pixmap:
        """Draws the page, at 72 dpi unless dpi or a matrix says otherwise."""
        o = _native.RenderOptions()
        _native.lib.mucraft_render_options_init(byref(o))
        if matrix is not None:
            o.zoom, o.rotate = _zoom(*matrix[:4])
        if dpi:
            o.zoom = dpi / 72
        o.alpha, o.annotations, o.overprint = alpha, annots, -1 if overprint is None else overprint
        return Pixmap(make("pixmap", "page_render", self._h, byref(o)))

    def get_svg_image(self) -> str:
        """The page as an SVG file."""
        return taken("page_svg", self._h).decode()

    def __repr__(self) -> str:
        return f"<page {self.number} of {self.parent.name or 'a document'}>"


def _zoom(a: float, b: float, c: float, d: float) -> Tuple[float, int]:
    zoom = math.hypot(a, b)
    turned = math.degrees(math.atan2(b, a))
    if zoom == 0 or abs(a - d) + abs(b + c) > 1e-4 * zoom or abs(turned - round(turned / 90) * 90) > 1e-3:
        raise ArgumentError("a page can only be drawn at one zoom for both sides, and turned by 90 degrees at a time")
    return zoom, round(turned / 90) * 90 % 360


def _box(b: Dict[str, float]) -> Tuple[float, float, float, float]:
    return b["x"], b["y"], round(b["x"] + b["w"], 2), round(b["y"] + b["h"], 2)


def _block(i: int, b: Dict[str, Any]) -> Dict[str, Any]:
    def span(s):
        f = s["font"]
        flags = 2 * (f["style"] == "italic") + 4 * (f["family"] == "serif") + 8 * (f["family"] == "monospace") + 16 * (f["weight"] == "bold")
        return {"size": f["size"], "flags": flags, "font": f["name"], "color": int(s["color"][1:], 16), "origin": (s["x"], s["y"]), "bbox": _box(s["bbox"]), "text": s["text"]}

    lines = [{"wmode": n["wmode"], "dir": tuple(n["dir"]), "bbox": _box(n["bbox"]), "spans": [span(s) for s in n["spans"]]} for n in b["lines"]]
    return {"type": 0, "number": i, "bbox": _box(b["bbox"]), "lines": lines}


_EMPTY = b"""%PDF-1.7
1 0 obj
<</Type/Catalog/Pages 2 0 R>>
endobj
2 0 obj
<</Type/Pages/Kids[]/Count 0>>
endobj
xref
0 3
0000000000 65535 f 
0000000009 00000 n 
0000000054 00000 n 
trailer
<</Size 3/Root 1 0 R>>
startxref
100
%%EOF
"""


class Document:
    """A document of any kind. What changes it makes a PDF file of it."""

    def __init__(self, filename=None, stream=None, filetype: Optional[str] = None, *, password: Optional[str] = None, load: Optional[Load] = None, progress: Optional[Progress] = None, **options):
        self.name: str = "" if filename is None else os.fspath(filename)
        self._password = password
        given = {_camel(k): v for k, v in options.items() if v is not None}
        if password is not None:
            given["password"] = password
        opts = json.dumps(given).encode()
        if stream is not None:
            data, name = _bytes(stream), "." + filetype.lstrip(".") if filetype else self.name
            self._h = _native.opened(name.encode(), data, opts, load, progress)
        elif filename is None:
            self._replace(_EMPTY)
        elif filetype:
            data = _read(filename)
            self._h = _native.opened(("." + filetype.lstrip(".")).encode(), data, opts, load, progress)
        else:
            # Says it as Python does when there is no such file.
            os.stat(filename)
            self._h = _native.opened(self.name.encode(), None, opts, load, progress)

    def _open(self):
        h = self._h
        if h is None:
            raise ValueError("the document is closed")
        return h

    def _json(self, what: str):
        return json.loads(taken("doc_json", self._open(), what.encode()))

    def _replace(self, data: bytes) -> None:
        self._h, self._password = make("doc", "doc_open_memory", data, len(data), b".pdf", None), None

    # What it is

    @property
    def page_count(self) -> int:
        n = c_uint32()
        call("doc_page_count", self._open(), byref(n))
        return n.value

    @property
    def format(self) -> str:
        """PDF, DOCX, ..."""
        f = c_char_p()
        call("doc_format", self._open(), byref(f))
        return f.value.decode()

    @property
    def is_pdf(self) -> bool:
        return self.format == "PDF"

    @property
    def is_closed(self) -> bool:
        return self._h is None

    @property
    def needs_pass(self) -> bool:
        """Whether a password is needed before pages can be read."""
        n = c_int32()
        call("doc_needs_password", self._open(), byref(n))
        return bool(n.value)

    def authenticate(self, password: str) -> bool:
        """Opens an encrypted document; False when the password is wrong."""
        try:
            call("doc_authenticate", self._open(), password.encode())
        except PasswordError:
            return False
        self._password = password
        return True

    @property
    def metadata(self) -> Dict[str, str]:
        """Title, author and the like; "" for what the document does not say."""
        info, out = self._json("info"), {"format": self.format}
        if "version" in info:
            out["format"] += " " + info["version"]
        found = self._json("metadata")
        for k in ("title", "author", "subject", "keywords", "creator", "producer", "creationDate", "modDate"):
            out[k] = found.get(k, "")
        return out

    def info(self) -> Dict[str, Any]:
        """Pages, version, whether it is encrypted, signed, tagged, ..."""
        return self._json("info")

    def get_toc(self) -> List[List[Any]]:
        """The bookmarks as [level, title, page], levels and pages from 1; -1 is no page."""
        out: List[List[Any]] = []

        def go(of, level):
            for b in of:
                out.append([level, b["title"], b.get("pageNumber", -1)])
                go(b.get("children", ()), level + 1)

        go(self._json("bookmarks"), 1)
        return out

    def attachments(self) -> List[Dict[str, Any]]:
        """The files that a PDF file has in it."""
        return self._json("attachments")

    def form_fields(self) -> List[Dict[str, Any]]:
        """The fields of the form of a PDF file with their values."""
        return self._json("form")

    # Pages

    def load_page(self, number: int) -> Page:
        n = self.page_count
        if not -n <= number < n:
            raise PageError(f"there is no page {number}: the document has {n}, counted from 0")
        return Page(self, number % n)

    def __len__(self) -> int:
        return self.page_count

    def __getitem__(self, number: int) -> Page:
        return self.load_page(number)

    def __iter__(self) -> Iterator[Page]:
        return (self.load_page(i) for i in range(self.page_count))

    def pages(self, *args: int) -> Iterator[Page]:
        """Pages as range() counts them."""
        return (self.load_page(i) for i in range(*(args or (self.page_count,))))

    def get_text(self, option: str = "text", pages: Optional[str] = None) -> str:
        """The text of all pages, or of a selection such as "2-5", read on all
        cores: "text" (with a form feed between pages), "markdown", "html",
        "xhtml", "xml", "json" or "words" (JSON, too)."""
        return taken("doc_text", self._open(), _text(pages), option.encode()).decode()

    # Changes

    def apply(self, op: str, *, progress: Optional[Progress] = None, **options) -> "Document":
        """Changes the document with an operation of the command line.

            doc.apply("stamp-text", text="DRAFT", position="center")
            doc.apply("sign", certificate="me.p12", certificate_password="...")

        Pages that were loaded before stay as they were. Returns the document.
        """
        files = _Files()
        files.add(self._file_name(), self._bytes())
        made = _run([files.stage(op, options)], files, self._password, progress)
        if len(made) != 1 or not made[0].data.startswith(b"%PDF"):
            raise ArgumentError(f"{op} does not change a document but makes others: mucraft.run() returns them")
        self._replace(made[0].data)
        return self

    def select(self, pages: Iterable[int]) -> None:
        """Keeps these pages, in this order."""
        self.apply("select", pages=_selection(pages, self.page_count))

    def delete_page(self, number: int = -1) -> None:
        self.apply("delete", pages=_selection([number], self.page_count))

    def delete_pages(self, pages: Iterable[int]) -> None:
        self.apply("delete", pages=_selection(pages, self.page_count))

    def insert_pdf(self, docsrc: "Document", from_page: int = 0, to_page: int = -1, start_at: int = -1) -> None:
        """Puts pages of another document of any kind before page start_at, or at the end."""
        n = docsrc.page_count
        first, last = (_selection([p], n) for p in (from_page, to_page))
        at = self.page_count if start_at == -1 else start_at
        self.apply("insert", source=docsrc, at=at, source_pages=f"{first}-{last}")

    def set_metadata(self, metadata: Dict[str, str]) -> None:
        """Sets title, author and the like; what is not given stays."""
        known = {k: v for k, v in metadata.items() if k not in ("format", "encryption", "trapped")}
        self.apply("set-metadata", **known)

    def set_toc(self, toc: Sequence[Sequence[Any]]) -> None:
        """Replaces the bookmarks by [level, title, page], as get_toc() returns them."""
        top: List[Dict[str, Any]] = []
        open_lists = [top]
        for level, title, page, *_ in toc:
            if not 1 <= level <= len(open_lists):
                raise ArgumentError(f'the level {level} of "{title}" does not follow from the one before')
            del open_lists[level:]
            mark: Dict[str, Any] = {"title": title, "pageNumber": page, "children": []}
            open_lists[-1].append(mark)
            open_lists.append(mark["children"])
        self.apply("set-bookmarks", bookmarks=top)

    # Files

    def _file_name(self) -> str:
        return os.path.splitext(os.path.basename(self.name) or "document")[0] + ".pdf"

    def _bytes(self) -> bytes:
        """The file as it is when it is PDF, or converted."""
        if not self.is_pdf:
            return self.convert_to_pdf()
        data, n = c_void_p(), c_size_t()
        h = self._open()
        call("doc_data", h, byref(data), byref(n))
        return copied(data.value, n.value)

    def _unlocked(self) -> bytes:
        """The same for others, who do not know its password."""
        data = self._bytes()
        if self._password is None or not data or not self.info().get("encrypted"):
            return data
        return run("decrypt", data, password=self._password)[0].data

    def tobytes(self) -> bytes:
        """The document as a PDF file: as it was opened or last changed, or
        converted when it is of another kind."""
        return self._bytes()

    def convert_to_pdf(self, pages: Optional[str] = None, *, progress: Optional[Progress] = None) -> bytes:
        """The document, or a selection of pages such as "2-5", as a new PDF file."""
        h = self._open()
        return _native.watched(progress, lambda heard: taken("doc_convert", h, _text(pages), heard, None))

    def save(self, filename) -> None:
        """Writes the document as a PDF file."""
        data = self.tobytes()
        with _open_file(filename, "wb") as f:
            f.write(data)

    def close(self) -> None:
        self._h = None

    def __enter__(self) -> "Document":
        return self

    def __exit__(self, *_) -> None:
        self.close()

    def __repr__(self) -> str:
        return f"<{'closed ' if self.is_closed else ''}Document {self.name or 'from memory'}>"


def open(filename=None, stream=None, filetype: Optional[str] = None, *, password: Optional[str] = None, load: Optional[Load] = None, progress: Optional[Progress] = None, **options) -> Document:
    """Opens a document of any kind, from a file or from bytes; without either
    it is an empty PDF file that insert_pdf() can put pages in.

    `filetype` ("md", "docx", ...) tells kinds apart that look the same.
    Options: password; width, height (points) and margin of the paper for
    documents without pages of their own; font_size, css, plain; screen for
    web pages that look as on a screen; for office documents landscape,
    locale, comments, notes, hidden_slides, tracked_changes.

    `load` reads the files that a web page names ("css/site.css",
    "https://example.com/logo.png") and returns None for what is not there;
    it is called on several threads. `progress` is called some 20 times a
    second with 0 of 0 done, and returns False to stop.
    """
    return Document(filename, stream, filetype, password=password, load=load, progress=progress, **options)
