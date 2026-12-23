# Testing

```sh
cargo test --release                                 # unit tests, and the golden test when its files are there
tools/corpus.py fetch                                # 3348 PDF files and 300 other documents (920 MB) to out/corpus
cargo test --release --test golden                   # documents of all kinds look and read as before, also as PDF
tools/pixeldiff.py --known tools/corpus/known.tsv out/corpus/pdfjs out/corpus/pdfium \
    out/corpus/pdfium-tests out/corpus/govdocs out/corpus/commoncrawl   # pages against MuPDF and PDFium
tools/corpus.py fetch large                          # 6767 more PDF files (2.5 GB); add out/corpus/large to the line above
tools/fuzz.py -t 60                                  # every fuzz target for a minute (nightly compiler, cargo-fuzz)
tools/sdktest.py                                     # the tests of the Python and C# clients of Gotenberg against `mucraft serve`
tools/tlstest.py                                     # the TLS client against OpenSSL's server (cargo build --release --example fetch)
python3 tools/bench.py                                       # speed against mutool
tools/stress.py huge                                 # very large files, against mutool; `files FOLDER...` draws all files of a folder
tools/loadtest.py speed mucraft gotenberg=URL        # `mucraft serve` and Gotenberg under load; also burst, soak and big
```

Each of them says in its first lines what it does and which options it has. The files are not in the repository, only where they are and their checksums (`tools/corpus/`).

- **Golden test**: `crates/mucraft/tests/golden.txt` has the number of pages, a sum of the text and a rough picture of the first pages of each document. After a change that is meant to change them, look at the documents (`GOLDEN=part-of-a-name` leaves their pages in `out/golden`), then write the list anew with `GOLDEN=write`.
- **Pixel comparison**: needs `pip install numpy pillow pymupdf pypdfium2`. A page fails when it differs by more than 10 of 255 from both MuPDF and PDFium. Failed pages are left side by side in `out/pixeldiff/pages`. Pages that are known to fail are in `tools/corpus/known.tsv`.
- **Fuzzing**: `fuzz/` is a workspace of its own, so its dependency (`libfuzzer-sys`) is none of MuCraft's. What ends a target is left in `fuzz/artifacts`. With `-f -l 8192` (no address sanitizer, shorter inputs) most targets run 5 to 12 times as often in the same time. `tools/ossfuzz` has the files for an application to [OSS-Fuzz](https://google.github.io/oss-fuzz/); `primary_contact` is to be filled in before it is sent.
