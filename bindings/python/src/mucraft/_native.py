"""The functions of mucraft.h, by way of ctypes."""

import ctypes
import os
import sys
from ctypes import POINTER, byref, c_char_p, c_float, c_int32, c_size_t, c_uint32, c_void_p

ABI = 0x00010001


class Buf(ctypes.Structure):
    _fields_ = [("data", c_void_p), ("len", c_size_t)]


class RenderOptions(ctypes.Structure):
    _fields_ = [
        ("size", c_size_t),
        ("zoom", c_float),
        ("rotate", c_int32),
        ("alpha", c_int32),
        ("annotations", c_int32),
        ("overprint", c_int32),
    ]


class PixmapInfo(ctypes.Structure):
    _fields_ = [
        ("data", c_void_p),
        ("len", c_size_t),
        ("stride", c_size_t),
        ("width", c_uint32),
        ("height", c_uint32),
        ("channels", c_uint32),
    ]


class File(ctypes.Structure):
    _fields_ = [("name", c_char_p), ("data", c_void_p), ("len", c_size_t)]


Progress = ctypes.CFUNCTYPE(c_int32, c_void_p, c_uint32, c_uint32)
Load = ctypes.CFUNCTYPE(c_int32, c_void_p, c_char_p, POINTER(Buf))


class Open(ctypes.Structure):
    _fields_ = [("size", c_size_t), ("user_data", c_void_p), ("progress", Progress), ("load", Load)]


# What the functions take; all of these return a status.
_FUNCTIONS = {
    "doc_open": (c_char_p, c_char_p, POINTER(c_void_p)),
    "doc_open_memory": (c_char_p, c_size_t, c_char_p, c_char_p, POINTER(c_void_p)),
    "doc_open_with": (c_char_p, c_char_p, c_size_t, c_char_p, POINTER(Open), POINTER(c_void_p)),
    "buf_set": (POINTER(Buf), c_char_p, c_size_t),
    "doc_needs_password": (c_void_p, POINTER(c_int32)),
    "doc_authenticate": (c_void_p, c_char_p),
    "doc_page_count": (c_void_p, POINTER(c_uint32)),
    "doc_format": (c_void_p, POINTER(c_char_p)),
    "doc_data": (c_void_p, POINTER(c_void_p), POINTER(c_size_t)),
    "doc_json": (c_void_p, c_char_p, POINTER(Buf)),
    "doc_text": (c_void_p, c_char_p, c_char_p, POINTER(Buf)),
    "doc_convert": (c_void_p, c_char_p, Progress, c_void_p, POINTER(Buf)),
    "page_open": (c_void_p, c_uint32, POINTER(c_void_p)),
    "page_size": (c_void_p, POINTER(c_float), POINTER(c_float), POINTER(c_int32)),
    "page_text": (c_void_p, c_char_p, POINTER(Buf)),
    "page_svg": (c_void_p, POINTER(Buf)),
    "page_search": (c_void_p, c_char_p, c_int32, POINTER(Buf)),
    "page_render": (c_void_p, POINTER(RenderOptions), POINTER(c_void_p)),
    "pixmap_info": (c_void_p, POINTER(PixmapInfo)),
    "pixmap_encode": (c_void_p, c_char_p, c_int32, POINTER(Buf)),
    "operations": (POINTER(Buf),),
    "run": (c_char_p, POINTER(File), c_size_t, c_char_p, Progress, c_void_p, POINTER(c_void_p)),
    "files_count": (c_void_p, POINTER(c_size_t)),
    "files_get": (c_void_p, c_size_t, POINTER(File)),
}


def _load():
    name = {"win32": "mucraft.dll", "darwin": "libmucraft.dylib"}.get(sys.platform, "libmucraft.so")
    path = os.environ.get("MUCRAFT_LIB") or os.path.join(os.path.dirname(os.path.abspath(__file__)), name)
    lib = ctypes.CDLL(path)
    lib.mucraft_abi_version.restype = c_uint32
    found = lib.mucraft_abi_version()
    if found >> 16 != ABI >> 16 or found < ABI:
        raise ImportError(f"{path} has version {found:#x} of the interface, not {ABI:#x}")
    lib.mucraft_version.restype = c_char_p
    lib.mucraft_last_error.restype = c_char_p
    for what in ("doc", "page", "pixmap", "files"):
        free = getattr(lib, f"mucraft_{what}_free")
        free.argtypes, free.restype = (c_void_p,), None
    lib.mucraft_buf_free.argtypes, lib.mucraft_buf_free.restype = (POINTER(Buf),), None
    lib.mucraft_render_options_init.argtypes, lib.mucraft_render_options_init.restype = (POINTER(RenderOptions),), None
    for name, takes in _FUNCTIONS.items():
        f = getattr(lib, "mucraft_" + name)
        f.argtypes, f.restype = takes, c_int32
    return lib


lib = _load()


class Error(Exception):
    """What went wrong, in words."""


class FileDataError(Error):
    """The file is too damaged to be read."""


class PasswordError(Error):
    """A password is needed, or the one that was given is wrong."""


class UnsupportedError(Error):
    """A kind of file that is not known, or that cannot do this."""


class PageError(Error, IndexError):
    """There is no such page."""


class ArgumentError(Error, ValueError):
    """An argument or an option is wrong."""


class Cancelled(Error):
    """The progress function asked to stop."""


_ERRORS = {1: FileDataError, 3: PasswordError, 4: UnsupportedError, 5: PageError, 7: ArgumentError, 9: Cancelled}


def call(name, *args):
    """Calls mucraft_NAME and raises what goes wrong."""
    code = getattr(lib, "mucraft_" + name)(*args)
    if code:
        text = (lib.mucraft_last_error() or b"").decode("utf-8", "replace")
        raise _ERRORS.get(code, Error)(text)


class Handle:
    """What the library has made, freed when nothing refers to it any more.

    A call holds a reference to its arguments, so another thread cannot take
    a document away from it.
    """

    __slots__ = ("_as_parameter_", "_free")

    def __init__(self, kind, pointer):
        self._as_parameter_ = pointer
        self._free = getattr(lib, f"mucraft_{kind}_free")

    def __del__(self):
        self._free(self._as_parameter_)


def make(kind, name, *args):
    """Calls a function whose last argument is a place for a handle."""
    out = c_void_p()
    call(name, *args, byref(out))
    return Handle(kind, out)


def copied(address, length):
    """Bytes of the library as those of Python."""
    if length < 1 << 31:
        return ctypes.string_at(address, length) if length else b""
    return bytes(memoryview((ctypes.c_ubyte * length).from_address(address)))


def taken(name, *args):
    """Calls a function whose last argument is a place for a buffer."""
    buf = Buf()
    call(name, *args, byref(buf))
    try:
        return copied(buf.data, buf.len)
    finally:
        lib.mucraft_buf_free(byref(buf))


def opened(name, data, options, load, progress):
    """Opens the file of this name, or data that is called so."""
    raised = []

    def asked(_, address, file):
        try:
            found = None if raised else load(address.decode())
            if found is None:
                return 0
            found = bytes(found)
            return lib.mucraft_buf_set(file, found, len(found)) == 0
        except BaseException as e:
            raised.append(e)
            return 0

    def go_on(done, total):
        return not raised and (progress is None or progress(done, total) is not False)

    def make_with(heard):
        how = Open(ctypes.sizeof(Open), None, heard, Load(asked) if load else Load())
        return make("doc", "doc_open_with", name, data, 0 if data is None else len(data), options, byref(how))

    try:
        made = watched(go_on if load or progress else None, make_with)
    except Cancelled:
        if not raised:
            raise
    if raised:
        raise raised[0]
    return made


def watched(progress, f):
    """Runs f with a C function that calls progress(done, total).

    When that returns False the work stops, and when it raises an exception
    the work stops and the exception goes on.
    """
    if progress is None:
        return f(Progress())
    raised = []

    def heard(_, done, total):
        try:
            return progress(done, total) is False
        except BaseException as e:  # also KeyboardInterrupt
            raised.append(e)
            return 1

    try:
        return f(Progress(heard))
    except Cancelled:
        if raised:
            raise raised[0] from None
        raise
