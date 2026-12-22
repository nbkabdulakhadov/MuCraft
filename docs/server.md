# HTTP server

```sh
mucraft serve                       # on port 3000
mucraft serve --api-port 8080 --api-timeout 2m --log-format text
```

Routes, fields and answers are those of [Gotenberg](https://gotenberg.dev) 9, so its clients work with it. `mucraft serve --help` lists the settings; each one can be given in the environment too (`API_PORT` for `--api-port`).

```sh
curl http://localhost:3000/forms/chromium/convert/html -F files=@index.html -F files=@style.css -o page.pdf
curl http://localhost:3000/forms/chromium/screenshot/html -F files=@index.html -F format=webp -o page.webp
curl http://localhost:3000/forms/libreoffice/convert -F files=@report.docx -F files=@table.xlsx -o both.zip
curl http://localhost:3000/forms/libreoffice/convert -F files=@a.docx -F files=@b.xlsx -F 'stages=[{"op":"merge"},{"op":"encrypt","userPassword":"x"}]' -o one.pdf
curl http://localhost:3000/forms/pdf/stamp-text -F files=@a.pdf -F text=DRAFT -F position=center -o draft.pdf
curl http://localhost:3000/forms/pdf/info -F files=@a.pdf
```

## Routes

| Route | Answer |
|---|---|
| `/forms/chromium/convert/html`, `…/markdown` | `index.html` with the files that it names as PDF; `{{ toHTML "a.md" }}` in it stands for a Markdown file |
| `/forms/chromium/screenshot/html`, `…/markdown` | the same as PNG, JPEG or WebP |
| `/forms/libreoffice/convert` | each document as PDF: office files and all others that MuCraft opens |
| `/forms/pdf/pipe` | PDF files after the operations in `stages` |
| `/forms/pdf/{op}` | the same with one operation, its options as fields: `mucraft OP --help` |
| `/forms/pdf/info`, `metadata`, `bookmarks`, `attachments`, `form` | JSON about each file |
| `/`, `/health`, `/version`, `/debug`, `/metrics`, `/openapi.yaml` | about the server; `/openapi.yaml` has every route with every field |

One file is answered as it is, more of them in a ZIP file. Files are taken in the order of their names, `2.pdf` before `10.pdf`. ZIP files under `archives` are unpacked. `stages` works after a conversion too.

## Answers

| Status | |
|---|---|
| 400 | a field or a file is wrong; the text says which one, what it has and what it may have |
| 404, 405 | no such route, or not with this method |
| 409 | the page or the document lacks something, and a `failOn…` field is set |
| 413 | more than `--api-body-limit` |
| 429 | the queue is full (`--…-max-queue-size`) |
| 503 | longer than `--api-timeout`, or the server is about to end |

`Gotenberg-Trace` names a request: it is in the answer and in the log. A request without it gets one. The log has a line for each request, as JSON or text; `--log-format gcp` gives fields the names that Google Cloud reads.

On SIGTERM or SIGINT the server takes no more requests and ends when those that run are answered, or after `--gotenberg-graceful-shutdown-duration`.

## Not available

- Web pages by URL, `downloadFrom`, webhooks and sign-in.
- JavaScript: `waitForExpression` and `waitForWindowStatus` answer 400.
- PDF/A, PDF/UA and tags: `nativePdfa` and `nativePdfua` answer 400, `nativeTaggedPdf` has no effect.
- Of office documents: comments of `.doc`, `.rtf`, `.xls` and `.ppt` files; protected OpenDocument files that need Argon2 or Blowfish, workbooks of Excel 95, and the pictures of protected `.ppt` files.
- `exportPlaceholders`, `exportLinksRelativeFsys`, `downscaleImagesTo` and `pagesPerExport` are taken and change nothing: links stay as they are in the document, and there is no office program whose memory has to be spared.
