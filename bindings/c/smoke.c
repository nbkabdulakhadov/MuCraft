/* The smoke test of the library: opens, draws, merges, signs
 * and converts documents.
 *
 *   smoke CERTIFICATE.p12 PASSWORD
 */
#include <mucraft.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void fail(const char *what, int line) {
    fprintf(stderr, "smoke.c:%d: %s: %s\n", line, what, mucraft_last_error());
    exit(1);
}
#define CHECK(x) do { if (!(x)) fail(#x, __LINE__); } while (0)
#define OK(x) CHECK((x) == MU_OK)

static int32_t count_up(void *user, uint32_t done, uint32_t total) {
    uint32_t *seen = (uint32_t *)user;
    CHECK(done <= total);
    *seen += 1;
    return 0;
}

static int32_t stop(void *user, uint32_t done, uint32_t total) {
    (void)user; (void)done; (void)total;
    return 1;
}

static int32_t load(void *user, const char *name, MuBuf *file) {
    static const char css[] = "p::after { content: 'styled' }";
    (void)user;
    return strcmp(name, "css/a.css") == 0 && mucraft_buf_set(file, (const uint8_t *)css, sizeof css - 1) == MU_OK;
}

static int has(const MuBuf *b, const char *text) {
    size_t n = strlen(text), i;
    for (i = 0; i + n <= b->len; i++)
        if (memcmp(b->data + i, text, n) == 0) return 1;
    return 0;
}

int main(int argc, char **argv) {
    static const char note[] = "# Smoke\n\nHello from MuCraft.\n";
    static const char html[] = "<link rel=stylesheet href='css/a.css'><style>@media print { p { display: none } }</style><p>Shown";
    static const char endless[] = "<script>while (true) {}</script>";
    MuOpen how;
    MuDoc *doc = NULL;
    MuPage *page = NULL;
    MuPixmap *pix = NULL;
    MuPixmapInfo info;
    MuRenderOptions options;
    MuBuf pdf = {NULL, 0}, buf = {NULL, 0};
    MuFiles *made = NULL;
    MuFile in[2], out;
    const char *format;
    uint32_t pages, seen = 0;
    float w, h;
    int32_t needed;
    size_t n, i, dark = 0;
    FILE *f;
    char *cert, *stages;
    size_t room;
    long len = 0;

    CHECK(argc == 3);
    CHECK((mucraft_abi_version() >> 16) == (MUCRAFT_ABI_VERSION >> 16) && mucraft_abi_version() >= MUCRAFT_ABI_VERSION);

    /* Convert. */
    OK(mucraft_doc_open_memory((const uint8_t *)note, sizeof note - 1, "note.md", NULL, &doc));
    CHECK(mucraft_doc_convert(doc, NULL, stop, NULL, &pdf) == MU_ERR_CANCELLED && pdf.data == NULL);
    OK(mucraft_doc_convert(doc, NULL, count_up, &seen, &pdf));
    CHECK(seen >= 2 && pdf.len > 500 && memcmp(pdf.data, "%PDF-", 5) == 0);
    mucraft_doc_free(doc);

    /* A page that names a file, and one that never ends. */
    memset(&how, 0, sizeof how);
    how.size = sizeof how;
    how.load = load;
    OK(mucraft_doc_open_with("a.html", (const uint8_t *)html, sizeof html - 1, "{\"screen\": true}", &how, &doc));
    OK(mucraft_doc_text(doc, NULL, "text", &buf));
    CHECK(has(&buf, "Shown") && has(&buf, "styled"));
    mucraft_buf_free(&buf);
    mucraft_doc_free(doc);
    how.progress = stop;
    CHECK(mucraft_doc_open_with("a.html", (const uint8_t *)endless, sizeof endless - 1, NULL, &how, &doc) == MU_ERR_CANCELLED);

    /* Open and draw. */
    OK(mucraft_doc_open_memory(pdf.data, pdf.len, "note.pdf", NULL, &doc));
    OK(mucraft_doc_format(doc, &format));
    CHECK(strcmp(format, "PDF") == 0);
    OK(mucraft_doc_page_count(doc, &pages));
    CHECK(pages == 1);
    OK(mucraft_page_open(doc, 0, &page));
    OK(mucraft_page_size(page, &w, &h, NULL));
    CHECK(w > 594 && w < 597 && h > 840 && h < 843);
    mucraft_render_options_init(&options);
    options.zoom = 2;
    OK(mucraft_page_render(page, &options, &pix));
    OK(mucraft_pixmap_info(pix, &info));
    CHECK(info.width / 2 == (uint32_t)w && info.channels == 3 && info.stride * info.height == info.len);
    for (i = 0; i < info.len; i++) dark += info.data[i] < 64;
    CHECK(dark > 500 && dark < info.len / 10);
    OK(mucraft_pixmap_encode(pix, "png", 0, &buf));
    CHECK(memcmp(buf.data, "\x89PNG", 4) == 0);
    mucraft_buf_free(&buf);
    mucraft_pixmap_free(pix);
    OK(mucraft_page_text(page, "text", &buf));
    CHECK(has(&buf, "Hello from MuCraft."));
    mucraft_buf_free(&buf);
    OK(mucraft_page_text(page, "words", &buf));
    CHECK(has(&buf, "\"MuCraft.\","));
    mucraft_buf_free(&buf);
    OK(mucraft_page_search(page, "hello", 1, &buf));
    CHECK(has(&buf, "[[["));
    mucraft_buf_free(&buf);
    mucraft_doc_free(doc);
    mucraft_page_free(page);

    /* Merge. */
    OK(mucraft_operations(&buf));
    CHECK(has(&buf, "{\"name\":\"merge\","));
    mucraft_buf_free(&buf);
    in[0].name = "a.pdf"; in[0].data = pdf.data; in[0].len = pdf.len;
    in[1].name = "b.md"; in[1].data = (const uint8_t *)note; in[1].len = sizeof note - 1;
    OK(mucraft_run("{\"op\": \"merge\"}", in, 2, NULL, NULL, NULL, &made));
    OK(mucraft_files_count(made, &n));
    OK(mucraft_files_get(made, 0, &out));
    CHECK(n == 1);
    OK(mucraft_doc_open_memory(out.data, out.len, out.name, NULL, &doc));
    mucraft_files_free(made);
    OK(mucraft_doc_page_count(doc, &pages));
    CHECK(pages == 2);
    mucraft_doc_free(doc);

    /* Sign. */
    CHECK((f = fopen(argv[1], "rb")) != NULL && fseek(f, 0, SEEK_END) == 0 && (len = ftell(f)) > 0);
    rewind(f);
    CHECK((cert = (char *)malloc((size_t)len)) != NULL && fread(cert, 1, (size_t)len, f) == (size_t)len);
    fclose(f);
    room = 200 + strlen(argv[2]);
    CHECK((stages = (char *)malloc(room)) != NULL);
    snprintf(stages, room, "{\"op\": \"sign\", \"certificate\": \"me.p12\", \"certificatePassword\": \"%s\"}", argv[2]);
    in[1].name = "me.p12"; in[1].data = (const uint8_t *)cert; in[1].len = (size_t)len;
    OK(mucraft_run(stages, in, 2, NULL, NULL, NULL, &made));
    OK(mucraft_files_get(made, 0, &out));
    OK(mucraft_doc_open_memory(out.data, out.len, "", NULL, &doc));
    OK(mucraft_doc_json(doc, "info", &buf));
    CHECK(has(&buf, "\"signed\":true"));
    mucraft_buf_free(&buf);
    mucraft_doc_free(doc);
    mucraft_files_free(made);

    /* Passwords. */
    OK(mucraft_run("{\"op\": \"encrypt\", \"userPassword\": \"word\"}", in, 1, NULL, NULL, NULL, &made));
    OK(mucraft_files_get(made, 0, &out));
    OK(mucraft_doc_open_memory(out.data, out.len, "", NULL, &doc));
    OK(mucraft_doc_needs_password(doc, &needed));
    CHECK(needed == 1 && mucraft_page_open(doc, 0, &page) == MU_ERR_PASSWORD);
    CHECK(mucraft_doc_authenticate(doc, "other") == MU_ERR_PASSWORD);
    OK(mucraft_doc_authenticate(doc, "word"));
    OK(mucraft_doc_needs_password(doc, &needed));
    CHECK(needed == 0);
    mucraft_doc_free(doc);
    mucraft_files_free(made);

    mucraft_buf_free(&pdf);
    free(cert);
    free(stages);
    printf("C: all is well, MuCraft %s\n", mucraft_version());
    return 0;
}
