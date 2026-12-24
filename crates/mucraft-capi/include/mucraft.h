/* MuCraft: reads, draws, converts, changes and signs documents.
 * MIT licence. https://github.com/portable-document-format/MuCraft
 *
 * Results. Functions that can fail return a MuStatus: MU_OK, or what went
 * wrong, which mucraft_last_error() says in words. What they make goes to
 * their last arguments, which are only written when all went well.
 *
 * Memory. Every handle has a function that frees it: mucraft_doc_free,
 * mucraft_page_free, mucraft_pixmap_free, mucraft_files_free. A MuBuf is
 * freed by mucraft_buf_free, and by nothing else. All of these take NULL and
 * empty ones, too. What the caller passes in stays the caller's; it is not
 * used any more when the function returns.
 *
 * Threads. All functions can be called from any thread. One MuDoc, MuPage or
 * MuPixmap can be used by several threads at once, so that pages can be drawn
 * in parallel; only when it is freed nobody may be using it. A page holds its
 * document: either can be freed first. mucraft_last_error() is for errors of
 * the thread that asks.
 *
 * Text is UTF-8 and ends with a zero byte where it is a `const char *`.
 *
 * Versions. Functions are added, but those that there are stay as they are
 * within the upper 16 bits of the ABI version.
 */
#ifndef MUCRAFT_H
#define MUCRAFT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MUCRAFT_ABI_VERSION 0x00010001u

/* What mucraft_abi_version() of a library that fits this header says:
 * the upper 16 bits are the same, the lower ones not less. */
uint32_t mucraft_abi_version(void);

/* The version of the library: "0.1.0". */
const char *mucraft_version(void);

typedef int32_t MuStatus;
enum {
    MU_OK = 0,
    MU_ERR_SYNTAX = 1,      /* the file is too damaged */
    MU_ERR_IO = 2,          /* reading or writing a file */
    MU_ERR_PASSWORD = 3,    /* a password is missing or wrong */
    MU_ERR_UNSUPPORTED = 4, /* a kind of file that is not known */
    MU_ERR_PAGE = 5,        /* there is no such page */
    MU_ERR_OTHER = 6,
    MU_ERR_ARGUMENT = 7,    /* the call itself is wrong */
    MU_ERR_PANIC = 8,       /* a mistake within the library */
    MU_ERR_CANCELLED = 9    /* a MuProgress asked to stop */
};

/* What the last failure on this thread was, in words; "" without one. It is
 * valid until the next call that fails on this thread. */
const char *mucraft_last_error(void);

/* Bytes that the library has allocated. */
typedef struct MuBuf {
    uint8_t *data;
    size_t len;
} MuBuf;

/* Frees a buffer and makes it empty. */
void mucraft_buf_free(MuBuf *buf);

/* Puts a copy of these bytes into a buffer, in place of what it has: for a
 * MuLoad. */
MuStatus mucraft_buf_set(MuBuf *buf, const uint8_t *data, size_t len);

/* Is told how much is done, on the thread that called the function that it
 * was given to; anything but 0 stops the work. */
typedef int32_t (*MuProgress)(void *user_data, uint32_t done, uint32_t total);

/* ---- Documents --------------------------------------------------------- */

typedef struct MuDoc MuDoc;

/* Opens a document of any kind. `options` is NULL or a JSON object:
 *   password                   what opens it
 *   width, height              paper in points, for documents without pages
 *                              of their own (HTML, EPUB, Markdown, text)
 *   margin                     in points, or [top, right, bottom, left]
 *   fontSize                   of ordinary text, in points
 *   css                        more style rules
 *   plain                      true: without the document's own style rules
 *   screen                     true: a web page looks as on a screen: its
 *                              rules for print do not count
 *   landscape, locale, comments, notes, hiddenSlides, trackedChanges
 *                              for office documents */
MuStatus mucraft_doc_open(const char *path, const char *options, MuDoc **doc);

/* The same for a file in memory, which is copied. `name` is what the file is
 * called, or only ".md": its end tells kinds apart that look the same. */
MuStatus mucraft_doc_open_memory(const uint8_t *data, size_t len, const char *name, const char *options, MuDoc **doc);

/* Reads a file that a web page or a Markdown text names: a style sheet, a
 * picture, a font, a script. `name` is its address, seen from the page:
 * "css/site.css", or "https://example.com/logo.png". It puts the file into
 * `file` with mucraft_buf_set and returns 1, or returns 0 when there is none.
 * It is called on threads of the library, on several at once. */
typedef int32_t (*MuLoad)(void *user_data, const char *name, MuBuf *file);

/* What mucraft_doc_open_with asks its caller. Each may be NULL, and none is
 * called any more when the function returns. */
typedef struct MuOpen {
    size_t size; /* sizeof(MuOpen) */
    void *user_data;
    /* Is called at once and then some 20 times a second, always with 0 of 0
     * done: opening a document cannot say how far it is, but it can be
     * stopped, for which mucraft_doc_open_with returns MU_ERR_CANCELLED. */
    MuProgress progress;
    /* Without it, and for what it does not have, files beside the page are
     * read; those of a page in memory, and from the network, are not. */
    MuLoad load;
} MuOpen;

/* Opens the document at `path`, or the one in `data` when that is not NULL;
 * `path` is then only a name, as for mucraft_doc_open_memory. `how` may be
 * NULL. */
MuStatus mucraft_doc_open_with(const char *path, const uint8_t *data, size_t len, const char *options, const MuOpen *how, MuDoc **doc);

void mucraft_doc_free(MuDoc *doc);

/* 1 when an encrypted PDF needs a password before its pages can be read. */
MuStatus mucraft_doc_needs_password(const MuDoc *doc, int32_t *needed);

/* Opens an encrypted PDF; MU_ERR_PASSWORD when the password is wrong. */
MuStatus mucraft_doc_authenticate(const MuDoc *doc, const char *password);

MuStatus mucraft_doc_page_count(const MuDoc *doc, uint32_t *count);

/* "PDF", "DOCX", …: valid as long as the library is loaded. */
MuStatus mucraft_doc_format(const MuDoc *doc, const char **format);

/* The bytes of a PDF file as it was opened. They belong to the document. */
MuStatus mucraft_doc_data(const MuDoc *doc, const uint8_t **data, size_t *len);

/* Facts as JSON. `what` is
 *   "info"         pages, format; of PDF: version, encrypted, tagged, …
 *   "metadata"     title, author, subject, keywords, creationDate, …
 *   "bookmarks"    [{"title", "pageNumber", "children"}, …]
 *   "attachments"  [{"name", "mimeType"}, …] of a PDF
 *   "form"         [{"name", "type", "value", "options", …}, …] of a PDF */
MuStatus mucraft_doc_json(const MuDoc *doc, const char *what, MuBuf *json);

/* The text of pages, read on all cores. `pages` is NULL for all, or "1-3,7",
 * "2-", "odd", "last"; `format` is "text" (with a form feed between pages),
 * "markdown", "html", "xhtml", "xml" (every character with its place),
 * "json" (lines and spans) or "words" (JSON, too: each word of a page as
 * [x0, y0, x1, y1, "word", block, line, word]). */
MuStatus mucraft_doc_text(const MuDoc *doc, const char *pages, const char *format, MuBuf *text);

/* The document, or some of its pages, as a PDF file. `progress` may be NULL. */
MuStatus mucraft_doc_convert(const MuDoc *doc, const char *pages, MuProgress progress, void *user_data, MuBuf *pdf);

/* ---- Pages ------------------------------------------------------------- */

typedef struct MuPage MuPage;

/* Pages are counted from 0 here. */
MuStatus mucraft_page_open(const MuDoc *doc, uint32_t index, MuPage **page);
void mucraft_page_free(MuPage *page);

/* The size in points as the page is seen, and by how many degrees the file
 * says that it is turned. */
MuStatus mucraft_page_size(const MuPage *page, float *width, float *height, int32_t *rotation);

/* The text of the page: see mucraft_doc_text. */
MuStatus mucraft_page_text(const MuPage *page, const char *format, MuBuf *text);

/* The page as an SVG file. */
MuStatus mucraft_page_svg(const MuPage *page, MuBuf *svg);

/* Where a text is on the page, as JSON: for each time that it is found a
 * list of the corners of its parts, one for each line: [[[x, y, … upper left,
 * upper right, lower left, lower right], …], …] in points, y down. */
MuStatus mucraft_page_search(const MuPage *page, const char *text, int32_t ignore_case, MuBuf *json);

typedef struct MuRenderOptions {
    size_t size;         /* sizeof(MuRenderOptions) */
    float zoom;          /* pixels to a point: 1 is 72 dpi */
    int32_t rotate;      /* more degrees, 90 at a time, clockwise */
    int32_t alpha;       /* 1: the page without white paper behind it */
    int32_t annotations; /* 0: without annotations */
    int32_t overprint;   /* 1 or 0: whether inks print over each other;
                            -1: as the page says */
} MuRenderOptions;

/* Sets everything as usual: zoom 1, with annotations. */
void mucraft_render_options_init(MuRenderOptions *options);

typedef struct MuPixmap MuPixmap;

/* Draws the page. `options` may be NULL. */
MuStatus mucraft_page_render(const MuPage *page, const MuRenderOptions *options, MuPixmap **pixmap);
void mucraft_pixmap_free(MuPixmap *pixmap);

typedef struct MuPixmapInfo {
    const uint8_t *data; /* rows from the top; belongs to the pixmap */
    size_t len;
    size_t stride;       /* bytes from one row to the next */
    uint32_t width;
    uint32_t height;
    uint32_t channels;   /* 3: RGB; 4: RGBA, colours multiplied by alpha */
} MuPixmapInfo;

MuStatus mucraft_pixmap_info(const MuPixmap *pixmap, MuPixmapInfo *info);

/* The pixmap as a file: "png", "jpeg", "webp", "ppm", "pgm", "pbm" or "pam".
 * `quality` is for JPEG and WebP, 1 to 100; 0 is as usual. */
MuStatus mucraft_pixmap_encode(const MuPixmap *pixmap, const char *format, int32_t quality, MuBuf *file);

/* ---- Operations on PDF files ------------------------------------------- */

/* A file that is passed in. */
typedef struct MuFile {
    const char *name;
    const uint8_t *data;
    size_t len;
} MuFile;

/* Files that came out. */
typedef struct MuFiles MuFiles;

/* All operations with their options:
 *   [{"name", "help", "options": [{"name", "type", "required", "help"}, …]}, …]
 * where "type" is text, number, integer, length, flag, pages, file, list or
 * object. */
MuStatus mucraft_operations(MuBuf *json);

/* Takes files through operations. `stages` is one JSON object or a list:
 *   [{"op": "merge"}, {"op": "stamp-text", "text": "DRAFT"}]
 *   {"op": "sign", "certificate": "me.p12", "certificatePassword": "…"}
 * mucraft_operations() lists the operations and their options.
 * Files that options name are among `files`; all others go through the
 * operations, those that are not PDF as PDF. `password` is NULL or what opens
 * encrypted files. */
MuStatus mucraft_run(const char *stages, const MuFile *files, size_t count, const char *password, MuProgress progress, void *user_data, MuFiles **out);

MuStatus mucraft_files_count(const MuFiles *files, size_t *count);

/* A file of them; what it points to belongs to `files`. */
MuStatus mucraft_files_get(const MuFiles *files, size_t index, MuFile *file);
void mucraft_files_free(MuFiles *files);

#ifdef __cplusplus
}
#endif

#endif
