# Command line

```sh
mucraft info  file.pdf                      # version, metadata, encryption, page sizes
mucraft draw  -r 150 -o page%d.png file.pdf 1-3,N
mucraft draw  -w 800 -h 600 -R 90 file.pdf     # as large as fits, turned clockwise; -c gray|mono, -I inverted, -z 0..9 (PNG)
mucraft draw  -q 80 --progressive -o p%d.jpg file.pdf   # JPEG; quality 90 and one pass unless said
mucraft draw  --lossless -o p%d.webp file.pdf   # WebP; without --lossless at quality 80 (-q)
mucraft draw  -o book.cbz file.pdf           # pages as a comic book; also ppm, pgm, pbm, pam
mucraft draw  -o page%d.svg file.pdf         # vectors: text, paths, gradients, masks and groups as they are
mucraft draw  -F txt file.pdf               # text to stdout
mucraft draw  -F md -o file.md file.pdf      # Markdown: headings, paragraphs, lists, tables, code and links
mucraft draw  -F stext file.pdf              # every character with its place, font and colour, as XML; stext.json: lines
mucraft draw  -o file.html file.pdf          # pages that look like the original; xhtml: paragraphs and headings
mucraft draw  -T 8 -r 300 -o p%d.png big.pdf   # on 8 threads (default: all cores)
mucraft convert -o out.pdf letter.docx       # any document as PDF (default: letter.pdf)
mucraft convert -W 300 -H 450 -S 14 book.epub   # books, web pages, Markdown and text on this paper, in this size of text (points)
mucraft draw  -X -U my.css -o p%d.png book.epub  # without the styles of the document, with those of a file
mucraft text  -p secret encrypted.pdf
mucraft show  file.pdf trailer/Info 12 pages/1/Resources   # objects; also xref, outline, grep (one object a line)
mucraft show  -b file.pdf pages/1/Contents   # the data of a stream; -e: as it is in the file
mucraft pages file.pdf                       # boxes and rotation of the pages
mucraft draw  -F trace file.pdf 1            # everything a page draws, in order, as XML
mucraft poster -x 2 -y 3 -m 10 in.pdf out.pdf   # pages cut into 2 by 3 pieces that overlap by 10 points
mucraft run   script.js file.pdf             # JavaScript that opens, reads, draws, changes and saves documents
mucraft bench -r 150 -n 3 file.pdf          # rendering benchmark
mucraft clean -z in.pdf out.pdf 1-10        # rewrite (compressed), first 10 pages
mucraft clean in.pdf out.pdf 3,1,1,N-5      # pages in any order, also more than once
mucraft clean -s in.pdf small.pdf           # the smallest file, nothing lost; -O: much quicker, not quite as small
mucraft clean -L -z in.pdf web.pdf          # linearized (fast web view)
mucraft select in.pdf out.pdf 3,1-2          # these pages in this order; also odd, even, last, 5-, !1 (all but the first)
mucraft delete in.pdf out.pdf 2,5-7
mucraft split -n 5 -o parts/ in.pdf          # a file for every 5 pages; -e for each page, -r 1-3,4-9 for these; also -o parts.zip
mucraft insert --source b.pdf --at 1 a.pdf out.pdf   # pages of b.pdf after page 1; --source-pages 2-3
mucraft rotate --angle 90 in.pdf out.pdf 1   # how page 1 is turned; signatures stay
mucraft crop --auto --padding 10 in.pdf out.pdf      # without the empty edges; --margins 20 or 10,20,30,40; --box left,bottom,width,height
mucraft stamp-text --text "Page {page} of {pages}" --position bottom --y 20 in.pdf out.pdf '!1'   # on all pages but the first
mucraft stamp-text --text DRAFT --font-size 60 --rotation 45 --opacity 0.2 --tile --gap 80 in.pdf out.pdf
mucraft stamp-image --image logo.png --width 90 --position top-right --x -20 --y -20 in.pdf out.pdf
mucraft stamp-pdf --source seal.pdf --scale 0.3 --x 400 --y 60 in.pdf out.pdf last
mucraft compose --columns 2 --rows 2 --gap 10 -o sheets.pdf in.pdf   # four pages on each sheet; --paper-size A4
mucraft set-metadata --title "Report" --author "Finance" in.pdf out.pdf      # what is not given stays; clear-metadata takes all away
mucraft set-bookmarks --bookmarks '[{"title":"One","pageNumber":1,"children":[{"title":"Two","pageNumber":2}]}]' in.pdf out.pdf
mucraft attach --file data.xml --relationship Data in.pdf out.pdf      # detach --name data.xml takes it out
mucraft extract-attachments in.pdf files/    # all of them, or --name data.xml
mucraft encrypt --user-password open --owner-password all --permissions '{"print":false}' in.pdf out.pdf   # AES-256
mucraft decrypt --password open in.pdf out.pdf
mucraft optimize --level recommended in.pdf out.pdf   # smaller: low, recommended, extreme; or --dpi 150 --quality 75 --grayscale; without them nothing is lost
mucraft convert-colors --target cmyk in.pdf out.pdf  # rgb, gray, cmyk or output-intent
mucraft flatten-transparency --dpi 300 in.pdf out.pdf
mucraft flatten-form in.pdf out.pdf
mucraft add-field --name who --type text --x 100 --y 700 --width 200 --height 20 in.pdf out.pdf   # also checkbox, radio, combo, list, signature
mucraft annotate --type FreeText --text "Checked" --x 100 --y 600 --width 120 --height 30 --color '#cc0000' in.pdf out.pdf   # also Square, Circle, Line, Ink, Stamp, Highlight, Link …; --flatten draws it into the page
mucraft render --dpi 150 --format jpeg --quality 85 -o pages.zip in.pdf
mucraft compose --columns 1 --paper-size A4 --margin 20 -o out.pdf a.jpg b.png   # images as pages; --orientation portrait, --rows 2 for several on a page
mucraft set-form --fields '{"name":"Ali","agree":true}' in.pdf out.pdf
mucraft extract-text --pages 1-3 -o out.txt in.pdf   # as it is read; --artifacts with stamps, --invisible with hidden text
mucraft serve --api-port 3000               # an HTTP server, see server.md
mucraft pipe -s '[{"op":"merge"},{"op":"select","pages":"1-3"}]' -o out.pdf a.pdf b.pdf   # several operations in turn
mucraft clean -E secret in.pdf out.pdf         # encrypted with a password (AES-256); also with -s, -O, -z
mucraft sign -c id.p12 -P pass -g 1:100,100,250,150 --image hand.png in.pdf out.pdf   # a signature that looks like an image
mucraft merge -o all.pdf a.pdf b.pdf 2-5 c.pdf N
mucraft overlay -o out.pdf in.pdf stamp.pdf # a watermark or letterhead over all pages (-u: under them)
mucraft extract -o dir in.pdf 1-5           # images and fonts, as they are in the file
mucraft form  form.pdf                      # list fields
mucraft fill  form.pdf filled.pdf name=Ali agree=Yes city=Samarkand   # incremental update (-g: rewrite)
mucraft verify -t ca.pem signed.pdf        # check signatures and certificate trust (exit code 3 if invalid)
mucraft sign  -c me.p12 -P pass -r "Approved" in.pdf signed.pdf   # sign (or -c cert.pem -k key.pem)
mucraft sign  -c me.p12 -P pass --tsa http://tsa.example/ --ltv in.pdf ltv.pdf   # time-stamped, with validation data
mucraft verify -o signed.pdf                # also check revocation online
mucraft js    -r form.pdf                   # list (or with -r run) the document's JavaScript
mucraft js    -r in.pdf -o out.pdf          # run it and save what the scripts changed
mucraft redact -S "John Smith" -a 2:72,600,300,640 in.pdf out.pdf  # remove text, images and line art under the areas
mucraft redact -m -s SECRET in.pdf marked.pdf   # mark for review; `mucraft redact marked.pdf out.pdf` applies the marks
```

## Scripts

`mucraft run` gives a script these functions, named as those of `mutool run` where it has them:

- `print(…)`, `readFile(path)`, `writeFile(path, text)`, `scriptArgs`, `scriptPath`
- `openDocument(path, password)` (also `Document.openDocument`): `countPages()`, `isPDF()`, `getMetaData("info:Title" | "format")`, `loadPage(n)` (from 0), `saveAsPDF(path, [pages])`, `save(path, "garbage,compress,decompress,linearize")`, and `execute(code)`, which runs Acrobat JavaScript on the document (`this.deletePages(…)`, fields, annotations, bookmarks …)
- pages: `getBounds()`, `getText()`, `toSVG()`, `toStructuredText()` with `asText()`, `asJSON()`, `asHTML()`, `asXML()`, `toPixmap(matrix or scale, ColorSpace.DeviceRGB | DeviceGray, opacity)`
- pictures: `getWidth()`, `getHeight()`, `getSample(x, y, component)`, `saveAsPNG(path)`, `saveAsJPEG(path, quality)`, `saveAsWebP(path, quality)`, `saveAsPNM`, `saveAsPAM`, `saveAsPBM`, `computeMD5()`
- `Matrix.scale`, `rotate`, `translate`, `concat`, `identity`
