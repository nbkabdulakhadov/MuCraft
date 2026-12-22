# HTTP server

```sh
mucraft serve                       # on port 3000
mucraft serve --api-port 8080 --api-timeout 2m --log-format text
```

Routes, fields and answers are those of [Gotenberg](https://gotenberg.dev) 9, so its clients work with it. `mucraft serve --help` lists the settings; each one can be given in the environment too (`API_PORT` for `--api-port`).

```sh
curl http://localhost:3000/forms/chromium/convert/html -F files=@index.html -F files=@style.css -o page.pdf
curl http://localhost:3000/forms/chromium/convert/url -F url=https://example.com -F printBackground=true -o site.pdf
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
| `/forms/chromium/convert/url` | the page at `url` as PDF |
| `/forms/chromium/screenshot/html`, `…/markdown`, `…/url` | the same as PNG, JPEG or WebP |
| `/forms/libreoffice/convert` | each document as PDF: office files and all others that MuCraft opens |
| `/forms/pdf/pipe` | PDF files after the operations in `stages` |
| `/forms/pdf/{op}` | the same with one operation, its options as fields: `mucraft OP --help` |
| `/forms/pdf/info`, `metadata`, `bookmarks`, `attachments`, `form` | JSON about each file |
| `/`, `/health`, `/version`, `/debug`, `/metrics`, `/openapi.yaml` | about the server; `/openapi.yaml` has every route with every field |

One file is answered as it is, more of them in a ZIP file. Files are taken in the order of their names, `2.pdf` before `10.pdf`. ZIP files under `archives` are unpacked. `stages` works after a conversion too.

## Files from the network

Pages load their stylesheets, pictures and fonts over http and https, with `userAgent`, `cookies` and `extraHttpHeaders` of the form. A header can be for some addresses only: `{"X-Key": "1;scope=^https://example\\.com/"}`. A page from the network cannot read files of the form, and no page reads files of the machine.

`downloadFrom` loads files before the operation, as if they had been sent: `[{"url": "https://example.com/a.pdf", "extraHttpHeaders": {"X-Key": "1"}}]`.

| Setting | |
|---|---|
| `--chromium-allow-list`, `--chromium-deny-list` | regular expressions, separated by commas: only addresses that match one, and none that match one |
| `--chromium-deny-private-ips`, `--chromium-deny-public-ips` | nothing from private networks, nothing from the internet; asked again after every redirect |
| `--api-download-from-…` | the same for `downloadFrom`, and how many files, how many at a time, how often again |
| `--pdf-…` | the same for the time-stamp authorities of signatures |

An address that is not allowed answers 403.

## Answers

| Status | |
|---|---|
| 400 | a field or a file is wrong; the text says which one, what it has and what it may have |
| 403 | the address is not allowed |
| 404, 405 | no such route, or not with this method |
| 409 | the page answered with 400 or more (`failOnHttpStatusCodes`), or it or the document lacks something and a `failOn…` field is set |
| 413 | more than `--api-body-limit` |
| 429 | the queue is full (`--…-max-queue-size`) |
| 503 | longer than `--api-timeout`, or the server is about to end |

`Gotenberg-Trace` names a request: it is in the answer and in the log. A request without it gets one. The log has a line for each request, as JSON or text; `--log-format gcp` gives fields the names that Google Cloud reads.

On SIGTERM or SIGINT the server takes no more requests and ends when those that run are answered, or after `--gotenberg-graceful-shutdown-duration`.

## Not available

- Webhooks and sign-in.
- Servers that have TLS 1.2 only.
- JavaScript: `waitForExpression` and `waitForWindowStatus` answer 400.
- PDF/A, PDF/UA and tags: `nativePdfa` and `nativePdfua` answer 400, `nativeTaggedPdf` has no effect.
- Of office documents: comments of `.doc`, `.rtf`, `.xls` and `.ppt` files; protected OpenDocument files that need Argon2 or Blowfish, workbooks of Excel 95, and the pictures of protected `.ppt` files.
- `exportPlaceholders`, `exportLinksRelativeFsys`, `downscaleImagesTo` and `pagesPerExport` are taken and change nothing: links stay as they are in the document, and there is no office program whose memory has to be spared.
