#!/bin/sh
# Creates tests/gen/signed.pdf (and a tampered copy) using a throwaway
# self-signed RSA certificate and the mutool binary as an independent signer.
set -e
cd "$(dirname "$0")/.."
MUTOOL=${MUTOOL:-reference/mupdf/build/release/mutool}
T=$(mktemp -d)
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$T/key.pem" -out "$T/cert.pem" -days 30 -subj "/CN=MuCraft Test Signer/O=MuCraft" 2>/dev/null
openssl pkcs12 -export -inkey "$T/key.pem" -in "$T/cert.pem" -out "$T/cert.p12" -passout pass:test 2>/dev/null
python3 -I tools/mkpdf.py >/dev/null
num=$("$MUTOOL" show tests/gen/unsigned.pdf trailer/Root/AcroForm/Fields | grep -o '[0-9]* 0 R' | head -1 | cut -d' ' -f1)
"$MUTOOL" sign -s "$T/cert.p12" -P test -o tests/gen/signed.pdf tests/gen/unsigned.pdf "$num"
python3 -I -c "
d=bytearray(open('tests/gen/signed.pdf','rb').read())
i=d.index(b'/MediaBox [0 0 300 300]'); d[i+21]=ord('1')
open('tests/gen/signed-tampered.pdf','wb').write(bytes(d))"
rm -rf "$T"
echo "wrote tests/gen/signed.pdf, tests/gen/signed-tampered.pdf"
