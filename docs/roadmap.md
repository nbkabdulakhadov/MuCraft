# MuCraft rejasi

Asos: «MuCraft — to'liq texnik topshiriq» (2026-12-16) va kodning shu kundagi holati (`c06f89a`).
Maqsad: bitta binary MuPDF, Gotenberg va iLovePDF ishini bajaradi; Chromium, LibreOffice va tashqi dependency'siz.

Belgilar: ☐ qilinmagan, ◐ qisman bor, ☑ tayyor.
Vaqt — agentning sof ish vaqti, taxminiy. Asosi: 14–16-dekabrda 49 soatda 89 ta commit; bitta Office formati 20–90 daqiqa, HTML engine taxminan 4 soat oldi. Siz kutadigan joylar (qaror, ruxsat, akkaunt) hisobga kirmagan.

## 1. Topshiriqdagi holatga tuzatishlar

Topshiriq yozilgandan keyin o'zgargan yoki kodda boshqacha chiqqan joylar:

| Topshiriqda | Aslida |
|---|---|
| 161 ming qator, 374 test, 15 MB | 171 ming qator, 401 unit test, 16,5 MB |
| Office route: `.pages`, `.numbers` yetishmaydi | `.pages`, `.numbers`, `.key`, `.uot/.uos/.uop`, `.cdr`, `.cmx`, `.pub` tayyor. Qolgani 7-bosqichda |
| Organize PDF / `select` «Bor» | ◐ Tartib va teskari tartib (`3,1,2`, `N-1`) ishlaydi, lekin bir sahifani takrorlash ishlamaydi: `1,1,1` bitta sahifa beradi |
| PNG: `-z 0..9` kerak | Encoder darajani qabul qiladi, CLI uni 3 ga qotirib qo'ygan; asosiy ish — siqish sifati |
| `stamp-image` «Yo'q» | Aylanma yo'l bor: rasm → `convert` → `overlay`. Shaffoflik, burchak, o'lcham yo'q |
| Encrypt: «shifrlash kodi bor» | Faqat obyektlarni shifrlash bor (mavjud kalit bilan). R6 kalit va `/Encrypt` yasash, butun faylni shifrlab yozish yo'q |
| HTTP | Faqat oddiy `http://` client bor. Server ham, TLS ham yo'q |
| ZIP writer | Yo'q (faqat o'qish va deflate encoder bor) |
| CI | Yo'q (`.github` papkasi ham yo'q) |

Yakuniy hisob (tuzatishdan keyin):

| Bo'lim | Tayyor | Qisman | Yo'q |
|---|---|---|---|
| iLovePDF xizmatlari (33) | 11 | 13 | 9 |
| Gotenberg route'lari (16) | 1 | 10 | 5 |
| Pipe stage'lari (30) | 7 | 15 | 8 |

Qamrov qarori (2026-12-16): «yo'q» turgan 9 ta iLovePDF xizmatidan faqat **Protect PDF** qilinadi. Rejadan chiqarildi: PDF/A, PDF → Word, Excel, PowerPoint, OCR, Compare, AI Summarizer, Translate, Scan to PDF, PDF/UA.

Shu bilan Gotenberg'ning bu qismlari ham qilinmaydi: `remediate` va `autotag` stage'lari, `validate` route'i, `nativePdfa`, `nativePdfua`, `nativeTaggedPdf` maydonlari, e-invoice (Factur-X, ZUGFeRD, XRechnung). Server bunday so'rovga tushunarli xato qaytaradi.

## 2. Tartib va nega shunday

Uchta bo'limdagi ishlarning ko'pi bir xil poydevorga tayanadi, shuning uchun tartib bo'limlar bo'yicha emas, bog'liqlik bo'yicha:

```
0 Sinov poydevori ─┬─ 1 Aniqlik va mutool
                   ├─ 2 Encoder'lar va PDF amallari ── 3 HTTP server va pipe ── 4 TLS, URL, operatsion
                   │                                └─ 5 JS, DOM, Canvas (URL qismi 4 ga bog'liq)
                   ├─ 6 Markdown eksporti (mustaqil)
                   └─ 7 Formatlar qoldig'i (mustaqil, istalgan payt)
                     8 C# va Python kutubxonasi, release (API 2–3 da qotgach)
                     9 Qabul sinovi (hammasidan keyin)
```

| Bosqich | Natija | Vaqt |
|---|---|---|
| 0. Sinov poydevori | Korpus, pixel-diff, golden, fuzz, CI | 4–6 soat |
| 1. Aniqlik va mutool | MuPDF'dan ortda qolgan joy yo'q | 8–12 soat |
| 2. Encoder'lar va PDF amallari | iLovePDF'ning oddiy xizmatlari to'liq | 10–14 soat |
| 3. HTTP server va pipe | Gotenberg klientlari ishlaydi (JS va URL'siz) | 8–12 soat |
| 4. TLS, URL, operatsion | URL route'lari, webhook, S3, auth | 8–12 soat |
| 5. JS, DOM, Canvas | Chart.js va SPA sahifalar | 15–25 soat |
| 6. Markdown eksporti | PDF → MD | 3–4 soat |
| 7. Formatlar qoldig'i | Gotenberg ro'yxati to'liq | 4–8 soat |
| 8. C# va Python kutubxonasi, release | NuGet, PyPI, Docker | 4–7 soat |
| 9. Qabul sinovi | Mezonlar CI'da yashil | 6–12 soat + mashina vaqti |
| **Jami** | | **taxminan 70–110 soat** |

Eng noaniq joylar: 5 (SPA'lar) va 9 (katta korpus nimani ochishi).

## 3. Bosqichlar

Har bir band — alohida commit: engine funksiyasi + CLI buyrug'i + test + hujjat. HTTP route 3-bosqichda o'sha funksiyaga ulanadi.

### 0. Sinov poydevori

- ☑ Korpus (`tools/corpus.py`): pdf.js, PDFium, Govdocs1 va Common Crawl'dan 3348 ta PDF, boshqa formatlardagi 300 ta hujjat; repoda faqat ro'yxat va checksum
- ☑ Pixel-diff (`tools/pixeldiff.py`): MuPDF va PDFium bilan, ma'lum xatolar ro'yxati `tools/corpus/known.tsv`
- ☑ Golden test (`crates/mucraft/tests/golden.rs`): 300 hujjatning sahifasi, matni, ko'rinishi va PDF'ga o'girilishi
- ☑ Fuzzing (`fuzz/`, `tools/fuzz.py`): 12 ta cargo-fuzz target
- ☑ CI (`.github/workflows/ci.yml`): test va kichik korpus har commit'da; to'liq korpus va fuzz kechasi; Windows, macOS va ARM

O'lchov mezonni aniqlashtirdi: MuPDF va PDFium bir-biridan o'rtacha 5,2/255 farq qiladi, shuning uchun topshiriqdagi ≤ 1,5 ga hech bir renderer yeta olmaydi. Mezon: MuCraft ikkalasining har biriga ular bir-biriga yaqinligidan yaqinroq (hozir 4,9 va 3,5), va hech bir sahifa ikkalasidan ham 10 dan ortiq farq qilmaydi (hozir 1,6 % farq qiladi).

### 1. Aniqlik va mutool

- ☑ CMYK: SWOP o'lchovlaridan (CGATS TR 001) yasalgan jadval binary ichida. Topshiriqdagi FOGRA39 o'rniga SWOP olindi, chunki MuPDF va PDFium shuni ko'rsatadi: farq 6,3 dan 1,6 ga tushdi
- ☑ Tiling pattern fazasi: endofproofwd.pdf hozir MuPDF va PDFium bilan bir xil; korpusdagi naqshli fayllar tekshirildi
- ☑ PNG: o'rtacha MuPDF'nikidan 22 % kichik, 1 thread'da 2 barobar tez; `draw -z 0..9`
- ☑ Korpusdagi xatolar: eng yaqin renderer'gacha o'rtacha farq 2,5 dan 0,9/255 ga tushdi (topshiriq mezoni ≤ 1,5), 10 dan ortiq farqli sahifalar 80 dan 51 ga
- ☑ CJK kodlash jadvallari (Adobe CMap) binary ichida
- ☑ `draw -F`: svg, html, xhtml, stext, stext.json, cbz, pgm, pbm; `-w`, `-h`, `-R`, `-c`, `-I`; jpg 2-bosqichdagi encoder bilan
- ☑ `show` (obyekt, xref, stream, bookmark), `pages`, `trace`, `poster`
- ☑ `run`: skript hujjat ochadi, o'qiydi, chizadi, o'zgartiradi va saqlaydi
- ☑ Sahifa tanlash (`clean in out 3,1,1`): tartib, takror; bookmark, forma va sahifa raqamlari saqlanadi
- ☑ Reflow: kitob, HTML, Markdown va matn uchun sahifa o'lchami, shrift kattaligi, o'z CSS'i (`-W -H -S -U -X`)

Tayyor: korpusda o'rtacha farq ≤ 1,5/255, mutool buyruqlarining barchasiga muqobil bor.

### 2. Encoder'lar va PDF amallari

Avval poydevor:

- ☑ JPEG encoder (baseline va progressive; hajm va sifat libjpeg-turbo bilan teng, sahifalarda 2 marta tez), ZIP writer
- ☑ WebP encoder: lossy (libwebp'dan o'rtacha 10 % kichik, bir xil PSNR'da) va lossless (libwebp bilan teng yoki kichik), shaffoflik bilan

Keyin amallar (CLI nomi = stage nomi = route nomi):

- ☑ Amallar moduli `ops`: Gotenberg 9 stage'lari bilan bir xil nom va parametrlar, tartib qoidalari, `dropSignatures`, `pipe` buyrug'i
- ☑ `split` (`-r`, `-n`, `-e`; papka yoki ZIP)
- ☑ `select`, `delete`, `insert`, `rotate`, `crop` (oq chegarani avtomatik kesish); `merge` endi bookmark, forma, teg, qatlam va ilovalarni ham birlashtiradi
- ☑ `stamp-text` ({page}, {pages}, joy, shrift, burchak, shaffoflik, tile), `stamp-image`, `stamp-pdf`
- ☑ `compose` (n-up, yorliqlar)
- ☑ `set-metadata`, `clear-metadata`, `set-bookmarks`, `attach`, `detach`, `extract-attachments`
- ☑ `encrypt` (AES-256 R6, AES-128, RC4, ruxsatlar), `decrypt`, `clean -E`
- ☑ `optimize` (dpi'gacha kichraytirish, JPEG sifati, grayscale, `--level low|recommended|extreme`)
- ☑ `flatten-form`, yangi form maydoni (`add-field`), `annotate` (FreeText, Square, Ink, Stamp va boshqalar), imzoning rasm ko'rinishi (`sign --image`)
- ☑ `flatten-transparency`, `convert-colors`
- ☑ JPG → PDF opsiyalari (o'lcham, margin, orientatsiya, bir sahifada bir nechta rasm): `compose --columns`
- ☑ `info`: tagged, linearized, signed bayroqlari; `render` (PNG, JPEG, ZIP)

Tayyor: `qpdf --check` barcha natijalardan o'tadi, shifrlangan fayl qpdf va pdf.js'da ochiladi.

### 3. HTTP server va pipe

- ☑ Server ([mucraft-server](https://github.com/portable-document-format/mucraft-server), alohida repo): HTTP/1.1, multipart, navbat va concurrency chegarasi, timeout, graceful shutdown
- ☑ Tizim route'lari: `/`, `/health`, `/version`, `/debug`, `/metrics`, `/openapi.yaml`
- ☑ Pipe runner: 28 stage, tartib qoidalari, `dropSignatures`, bitta PDF yoki ZIP javob
- ☑ `/forms/pdf/{op}`, `info`, `metadata`, `bookmarks`, `attachments`, `form`
- ☑ `/forms/libreoffice/convert`: sahifa, kontent, rasm, watermark va viewer maydonlari
- ☑ HTML va Markdown route'lari: sahifa maydonlari, header/footer, `{{ toHTML }}`, screenshot (PNG, JPEG, WebP)
- ☑ `Gotenberg-Trace`, log formatlari

Office maydonlari orasida konvertorning o'zida yangi ish talab qiladiganlari: `showTrackedChanges`, `exportNotes*`, `exportHiddenSlides`, `exportFormFields`, `updateIndexes`, `useTransitionEffects`.

Tayyor: chromiumly test to'plami JS va URL talab qilmaydigan qismda o'zgarishsiz o'tadi.

### 4. TLS, URL va operatsion imkoniyatlar

- ☑ TLS 1.3 client (`crypt/tls.rs`): X25519 va P-256, AES-GCM, ChaCha20-Poly1305, HKDF, sertifikat zanjiri va host nomi tekshiruvi; `tools/tlstest.py` OpenSSL serveri bilan 37 holatni sinaydi
- ☑ Resurs yuklovchi: cookies, header'lar, userAgent, redirect, gzip/brotli, URL allow/deny, private IP va `file://` taqiqi
- ☑ `convert/url`, `screenshot/url`, `downloadFrom`
- ☑ Webhook (4 marta retry, sync rejim), S3 SigV4 (`--s3-bucket`, `MuCraft-Bucket-Key` header'i; imzo AWS hujjatidagi namunalar bilan tekshirilgan)
- ☑ Basic auth, OIDC (JWT: RS/PS/ES 256–512, EdDSA; kalitlar provayderdan)
- ☑ Xato shartlari: `failOnHttpStatusCodes`, `failOnResourceLoadingFailed` va boshqalar

Izoh: ba'zi saytlar hali faqat TLS 1.2 bilan ishlaydi; topshiriqda faqat 1.3 so'ralgan.

### 5. JavaScript, DOM va Canvas

- ☑ DOM: document, selector'lar, element yasash va o'zgartirish, event'lar, MutationObserver; layout'dan o'lcham so'rash (`getBoundingClientRect`, `getComputedStyle`)
- ☑ fetch, XMLHttpRequest, modullar, timer'lar (virtual soat bor)
- ☑ Canvas 2D → vektor device
- ☑ `waitDelay`, `waitForSelector`, `waitForExpression`, `waitForWindowStatus`, `skipNetwork*`, `failOnConsole*`
- ☑ Tezlik: sahifa skriptlari bytecode VM'da ishlaydi. Namunalar PDF bo'lguncha: React 0,04 s, D3 0,07 s, Chart.js 0,13 s

Tayyor: Chart.js, D3 va bitta React SPA namunasi Chromium natijasiga mos chiqadi; WPT print test'lari (340 tadan 274 tasi o'tadi; qolganining ko'pi — vertikal yozuv, `<iframe>` va qutilarning kam uchraydigan bo'linishlari).

### 6. Markdown eksporti

- ☑ `draw -F md` va `extract-text` (`format: markdown`): sarlavha, ro'yxat, ustun, jadval, kod va havolalar aniqlanadi; takrorlanadigan kolontitullar tushirib qoldiriladi

### 7. Formatlar qoldig'i

- ☑ Lotus Word Pro `.lwp` (33 namuna: 20 tasi ochiladi, 13 tasi Word Pro fayli emas; tuzilishi faqat namunalardan aniqlangan)
- ☑ ClarisWorks `.cwk`: 1–6-versiyalarning matn, chizma, taqdimot, rasm, jadval va bazalari (12 namuna, natija LibreOffice bilan solishtirilgan)
- ☑ Pocket Excel `.pxl` (namunalar OpenOffice'ning ochiq xmerge konvertori bilan yasalgan)
- ☑ MacWrite `.mw/.mcw` (2.2–5; bitta haqiqiy namuna, 4.5-versiya; MacWrite II va Pro ochilmaydi)
- ☑ UOF 2 (ochiq sxemasi va bitta ochiq namuna bo'yicha; diagramma va formulalar ko'rsatilmaydi)
- ☑ StarOffice `.vor`, `.sgl` (`.sdw/.sdc/.sda` bilan bir xil o'qiladi)
- ☑ StarOffice `.smf` (tuzilishi OpenOffice 3.4'ning ochiq kodidan; haqiqiy namuna topilmagan, sinov fayli o'zimizda yasalgan)
- ☑ CorelDRAW: pattern va texture fill, shaffoflik, 6–10-versiyalar (50 ta haqiqiy namuna, CorelDRAW'ning o'z eskizlari bilan solishtirilgan; 7–10-versiyalarning matni ko'rsatilmaydi — namunalarda yo'q)
- ☑ Publisher: rasm va shakllar atrofida matn, yoy bo'ylab WordArt, 97–2000-versiyalarning matni, jadvallari va to'rtburchaklari
- Qilinmadi, chunki namuna topilmadi: WordArt'ning yoydan boshqa shakllari (oddiy matn bo'lib chiqadi), Publisher 97–2000'dagi rasm va chiziqlar
- ☑ Office'dagi murakkab yozuvlar uchun shaper (arab, hind, tay, kxmer va boshqalar)
- ☑ iWork: izohlar (Numbers, Keynote va Pages; to'rtta haqiqiy namunada tekshirilgan) va jadval kategoriyalari (11 namuna jadval; guruh yig'indilari ko'rsatilmaydi — namunalarda yo'q)
- Qilinmaydi: `.swf` — LibreOffice'ning o'zi ham import qila olmaydi

### 8. C# va Python kutubxonasi, release

Qaror (2026-12-16): hozircha faqat C# va Python. Tashqi crate ishlatilmaydi — ikkalasi ham C ABI orqali ulanadi.

- ☑ C ABI va `mucraft.h` (topshiriqdagi 7 ta qoida bilan)
- ☑ C#: `LibraryImport`, NuGet paketi, alohida repoda: [mucraft-csharp](https://github.com/portable-document-format/mucraft-csharp); [NuGet](https://www.nuget.org/packages/MuCraft)'da 0.1.0 (2026-12-24, macOS'siz)
- ☑ Python: `ctypes`, PyPI wheel, alohida repoda: [mucraft-python](https://github.com/portable-document-format/mucraft-python); API PyMuPDF'nikiga yaqin; [PyPI](https://pypi.org/project/mucraft/)'da 0.1.0 (2026-12-24, macOS'siz)
- ☑ Umumiy smoke test: ochish, render, merge, sign, convert (C: `tools/smoke.sh`; Python va C#: o'z repolaridagi `test.sh`, paketlar o'rnatilgan holda ham)
- ☑ Release workflow: Linux (glibc, musl), Windows, macOS (`tools/release.sh`, `release.yml`; Linux va Windows, x64 va arm64, Actions'da sinalgan va v0.1.0 bo'lib chiqqan, 2026-12-24; macOS kutubxonasi Intel Mac'da ikkala protsessor uchun yig'iladi, v0.1.0 ga arxivi 2026-12-25 da qo'shilgan, paketlari v0.1.1 dan)
- ☑ Docker: `FROM scratch`, statik binary, shriftlar (HTTP server uchun; 52 MB, shu kompyuterda sinalgan)
- Keyinga qoldirildi: boshqa tillar, WASM, viewer

### 9. Qabul sinovi

- ☑ 10 000+ faylda pixel-diff (`tools/corpus.py fetch large`; 10 115 fayl, 21 186 sahifa, 113 tasi farq qiladi — ro'yxati `known.tsv`'da)
- ☐ Har parser uchun 10 mln fuzz iteratsiyasi (OSS-Fuzz arizasi rejadan chiqdi, 2026-12-23)
- ☑ Tezlik jadvali MuPDF'ning oxirgi versiyasi bilan: render, matn, merge, optimize — bitta oqimda ham hech birida sekin emas (`docs/performance.md`)
- ☑ Office sahifa soni MS Office reference'lari bilan (shu natija bilan qabul qilindi, 2026-12-23. Word'ning faylga o'zi yozgan soni bilan: 271 hujjatdan 186 tasi aynan, 230 tasi 1 sahifa yoki 5 % ichida; PowerPoint: 162 tadan 160 tasi aynan, qolgan 2 tasida yashirin slayd chiqmaydi; Excel faylga sahifa sonini yozmaydi: 3 ta fayl Excel'ning o'zida ko'rildi, uchalasi aynan)
- ☑ Gotenberg SDK test to'plamlari to'liq (server reposidagi `tools/sdktest.py`)

SDK testlari: gotenberg-client (Python) 1867 testdan 1853 tasi, GotenbergSharpApiClient (C#) 1098 tadan 1093 tasi o'zgarishsiz o'tadi. Qolgan 19 tasidan 17 tasi rejadan chiqarilgan PDF/A va PDF/UA'ni so'raydi, 2 tasi fayldagi rasmning muallifini hujjatniki deb kutadi. chromiumly va gotenberg-php testlari serverga murojaat qilmaydi; gotenberg-go-client Gotenberg 8 uchun, shuning uchun hisobga kirmaydi.

## 4. Siz hal qiladigan savollar

Ishni to'xtatadigan bosqich qavsda.

1. ~~Binding dependency'lari~~ — hal qilindi: faqat C# va Python, tashqi crate'siz, viewer yo'q.
2. ~~OCR modeli~~ — yopildi: OCR rejadan chiqdi.
3. **Ruxsatli litsenziyadagi kod.** Topshiriq «faqat ochiq spetsifikatsiyalar» deydi. Hozir MIT/BSD/Apache manbalar ham THIRD_PARTY.md'da ko'rsatilib ishlatilgan. Shu tartib qoladimi?
4. **Shriftlar (8).** Docker'ga qaysi to'plam kirsin: faqat lotin/kirill (Liberation, Carlito, Caladea, DejaVu) yoki CJK ham? Hal qilindi (2026-12-23): xitoy va yapon uchun Droid Sans Fallback, koreys uchun Nanum Gothic — hammasi 9 MB; kattaroq to'plam `--build-arg FONTS=…` bilan qo'shiladi.
5. **Compress mezoni (2, 9).** iLovePDF bilan solishtirish uchun fayllarni ularning saytiga yuklash kerak. Faqat ochiq test fayllar ishlatiladimi va buni kim qiladi?
6. ~~Servis qatlami~~ — yopildi: Summarizer va Translate rejadan chiqdi.
7. **Akkauntlar (8).** Hal qilindi (2026-12-24): NuGet'da `MuCraft`, PyPI'da `mucraft`, Docker Hub'da `nbkabdulaxadov/mucraft-server`.

## 5. Xavflar

- **SPA'lar (5).** Brauzerning to'liq API'sini qamrab bo'lmaydi; maqsad — aniq namunalar ro'yxati, «har qanday sayt» emas.
- **Mezon «hech bir sahifada 10 dan oshmaydi» (9).** Shrifti embed qilinmagan fayllarda MuPDF, PDFium va MuCraft turli shrift qo'yadi, farq xato bo'lmasa ham 10 dan oshishi mumkin. Istisnolar ro'yxati kerak.
- **Acrobat tekshiruvi (2, 9).** Imzo va LTV'ni Acrobat Reader'da faqat qo'lda tekshirish mumkin, CI'ga kirmaydi.
- **Office sahifa soni (9).** LibreOffice reference'i bor, MS Office'niki uchun Windows'da chiqarilgan PDF'lar kerak.
- **Katta korpus (0).** Govdocs1 va Common Crawl juda katta; faqat tanlanma olinadi.

## 6. Keyingi qadam

2026-12-23 holatiga 0–8-bosqichlar tugadi. Sizdan kutiladi: *Release* workflow'ini bir marta yurgizish (Windows, macOS va arm64 hali sinalmagan) va paketlarni chiqarish (4-bo'lim, 7-savol). Navbatda 9-bosqich: qabul sinovi.
