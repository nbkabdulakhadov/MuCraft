#!/bin/sh
# End-to-end signing test: creates a throwaway CA hierarchy (RSA root, EC
# P-384 intermediate, RSA and EC leaves), signs tests/gen/unsigned.pdf with
# MuCraft in several ways and checks the results with MuCraft, mutool,
# poppler's pdfsig and `openssl cms -verify`. Key material stays in a
# temporary directory that is deleted afterwards.
set -e
cd "$(dirname "$0")/.."
M=${MUCRAFT:-target/release/mucraft}
MUTOOL=${MUTOOL:-reference/mupdf/build/release/mutool}
T=$(mktemp -d)
O=${OUT:-/tmp/mucraft-signtest}
mkdir -p "$O"
q() { "$@" >/dev/null 2>&1; }
cat > "$T/ca.ext" <<X
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign,cRLSign
X
cat > "$T/leaf.ext" <<X
basicConstraints=CA:FALSE
keyUsage=critical,digitalSignature,nonRepudiation
X
# Root CA (RSA 3072), intermediate (EC P-384), leaves.
q openssl req -x509 -newkey rsa:3072 -nodes -keyout "$T/root.key" -out "$T/root.crt" -days 30 -subj "/CN=MuCraft Test Root/O=MuCraft" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
q openssl ecparam -name secp384r1 -genkey -noout -out "$T/int.key"
q openssl req -new -key "$T/int.key" -out "$T/int.csr" -subj "/CN=MuCraft Test Intermediate/O=MuCraft"
q openssl x509 -req -in "$T/int.csr" -CA "$T/root.crt" -CAkey "$T/root.key" -CAcreateserial -out "$T/int.crt" -days 30 -extfile "$T/ca.ext"
q openssl req -new -newkey rsa:2048 -nodes -keyout "$T/rsa.key" -out "$T/rsa.csr" -subj "/CN=Ali Valiyev/O=MuCraft"
q openssl x509 -req -in "$T/rsa.csr" -CA "$T/int.crt" -CAkey "$T/int.key" -CAcreateserial -out "$T/rsa.crt" -days 30 -extfile "$T/leaf.ext"
q openssl ecparam -name prime256v1 -genkey -noout -out "$T/ec.key"
q openssl req -new -key "$T/ec.key" -out "$T/ec.csr" -subj "/CN=Zarina Karimova/O=MuCraft"
q openssl x509 -req -in "$T/ec.csr" -CA "$T/int.crt" -CAkey "$T/int.key" -CAcreateserial -out "$T/ec.crt" -days 30 -extfile "$T/leaf.ext" -sha384
q openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-521 -nodes -keyout "$T/self.key" -out "$T/self.crt" -days 30 -subj "/CN=Self Signed P-521"
cat "$T/int.crt" "$T/root.crt" > "$T/chain.crt"
# Containers: PKCS#12 (AES), PEM PKCS#8, encrypted PKCS#8, SEC1.
q openssl pkcs12 -export -inkey "$T/rsa.key" -in "$T/rsa.crt" -certfile "$T/chain.crt" -out "$T/rsa.p12" -passout pass:secret
q openssl pkcs12 -export -inkey "$T/ec.key" -in "$T/ec.crt" -certfile "$T/chain.crt" -out "$T/ec.p12" -passout pass:secret
q openssl pkcs8 -topk8 -in "$T/rsa.key" -out "$T/rsa-enc.key" -passout pass:secret -v2 aes-256-cbc
cat "$T/ec.crt" "$T/chain.crt" > "$T/ec-full.crt"
python3 -I tools/mkpdf.py >/dev/null
U=tests/gen/unsigned.pdf
step() { printf '%-34s' "$1"; }
ok() { echo "ok"; }
step "sign: p12 RSA, existing field";  $M sign -c "$T/rsa.p12" -P secret -r "Approved" -l "Tashkent" $U "$O/rsa-p12.pdf" && ok
step "sign: p12 EC P-256, visible";     $M sign -c "$T/ec.p12" -P secret -g 1:50,180,280,235 -H sha384 $U "$O/ec-p12.pdf" && ok
step "sign: PEM cert + PKCS#8 key";     $M sign -c "$T/ec-full.crt" -k "$T/ec.key" $U "$O/ec-pem.pdf" && ok
step "sign: encrypted PKCS#8 key";      $M sign -c "$T/rsa.crt" -k "$T/rsa-enc.key" -P secret -H sha512 $U "$O/rsa-enc.pdf" && ok
step "sign: self-signed P-521";         $M sign -c "$T/self.crt" -k "$T/self.key" $U "$O/self.pdf" && ok
step "sign twice (second new field)";   $M sign -c "$T/ec.p12" -P secret -g 1:50,180,280,235 "$O/rsa-p12.pdf" "$O/twice.pdf" && ok
step "fill after signing";              $M fill "$O/twice.pdf" "$O/twice-filled.pdf" note=Hello && ok
q openssl pkcs12 -export -legacy -inkey "$T/rsa.key" -in "$T/rsa.crt" -certfile "$T/chain.crt" -out "$T/legacy.p12" -passout pass:secret || true
step "legacy p12 (3DES key, RC2 certs)"; $M sign -c "$T/legacy.p12" -P secret $U "$O/legacy.pdf" && ok
q openssl rsa -in "$T/rsa.key" -out "$T/rsa-trad.key" -des3 -traditional -passout pass:secret
step "traditional encrypted PEM (3DES)"; $M sign -c "$T/rsa.crt" -k "$T/rsa-trad.key" -P secret $U "$O/trad.pdf" && ok
q openssl pkcs8 -topk8 -in "$T/rsa.key" -out "$T/rsa-pbes1.key" -v1 PBE-SHA1-3DES -passout pass:secret
step "PKCS#8 PBES1 (SHA1-3DES)";      $M sign -c "$T/rsa.crt" -k "$T/rsa-pbes1.key" -P secret $U "$O/pbes1.pdf" && ok
q openssl pkcs8 -topk8 -in "$T/rsa.key" -out "$T/rsa-des3.key" -v2 des3 -passout pass:secret
step "PKCS#8 PBES2 (3DES)";           $M sign -c "$T/rsa.crt" -k "$T/rsa-des3.key" -P secret $U "$O/pbes2des.pdf" && ok
q openssl pkcs8 -topk8 -in "$T/rsa.key" -out "$T/rsa-rc2.key" -v1 PBE-SHA1-RC2-40 -passout pass:secret -provider legacy -provider default
step "PKCS#8 PKCS#12-PBE (RC2-40)";   $M sign -c "$T/rsa.crt" -k "$T/rsa-rc2.key" -P secret $U "$O/rc2.pdf" && ok
q openssl genpkey -algorithm ed25519 -out "$T/ed.key"
q openssl req -new -key "$T/ed.key" -out "$T/ed.csr" -subj "/CN=Ed Signer/O=MuCraft"
q openssl x509 -req -in "$T/ed.csr" -CA "$T/int.crt" -CAkey "$T/int.key" -CAcreateserial -out "$T/ed.crt" -days 30 -extfile "$T/leaf.ext"
cat "$T/ed.crt" "$T/chain.crt" > "$T/ed-full.crt"
step "sign: Ed25519";                 $M sign -c "$T/ed-full.crt" -k "$T/ed.key" $U "$O/ed25519.pdf" && ok
step "sign: RSA-PSS";                 $M sign -c "$T/rsa.p12" -P secret --pss $U "$O/pss.pdf" && ok
# Signatures made by openssl, placed into MuCraft's byte range: checks our verifier.
for kind in pss ed; do
  python3 -I - "$O/rsa-p12.pdf" "$T/range.bin" <<'PY'
import re, sys
d = open(sys.argv[1], 'rb').read()
m = re.search(rb'/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]', d)
a, b, c, e = map(int, m.groups())
open(sys.argv[2], 'wb').write(d[a:a+b] + d[c:c+e])
PY
  if [ $kind = pss ]; then
    q openssl cms -sign -binary -outform DER -in "$T/range.bin" -signer "$T/rsa.crt" -inkey "$T/rsa.key" -certfile "$T/chain.crt" -md sha256 -keyopt rsa_padding_mode:pss -out "$T/ext.der"
  else
    q openssl cms -sign -binary -outform DER -in "$T/range.bin" -signer "$T/ed.crt" -inkey "$T/ed.key" -certfile "$T/chain.crt" -md sha512 -out "$T/ext.der"
  fi
  python3 -I - "$O/rsa-p12.pdf" "$T/ext.der" "$O/ext-$kind.pdf" <<'PY'
import re, sys
d = bytearray(open(sys.argv[1], 'rb').read())
m = re.search(rb'/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]', d)
a, b, c, e = map(int, m.groups())
h = open(sys.argv[2], 'rb').read().hex().upper().encode()
room = c - (a + b) - 2
assert len(h) <= room
d[a + b + 1:c - 1] = h + b'0' * (room - len(h))
open(sys.argv[3], 'wb').write(bytes(d))
PY
  step "verify openssl $kind signature"; $M verify -t "$T/root.crt" "$O/ext-$kind.pdf" | head -1
done
step "wrong p12 password rejected";     if $M sign -c "$T/rsa.p12" -P nope $U "$O/x.pdf" 2>/dev/null; then echo FAIL; else ok; fi
for f in rsa-p12 ec-p12 ec-pem rsa-enc self twice twice-filled legacy ed25519 pss; do
  echo "== $f"
  $M verify -t "$T/root.crt" "$O/$f.pdf" | grep -E "VALID|INVALID|UNCHECKED|certificate:|type:|covers" | sed 's/^/  mucraft: /'
  "$MUTOOL" sign -v "$O/$f.pdf" 2>&1 | grep -iE "valid|error|unchanged|changed" | sed 's/^\s*/  mutool:  /'
  pdfsig "$O/$f.pdf" 2>&1 | grep -E "Signature Validation|Signer full" | sed 's/^\s*-\s*/  pdfsig:  /'
done
# openssl cms over the first signature of each file.
for f in rsa-p12 ec-p12 ec-pem rsa-enc legacy trad ed25519 pss; do
  python3 -I - "$O/$f.pdf" "$T/data.bin" "$T/sig.der" <<'PY'
import re, sys
d = open(sys.argv[1], 'rb').read()
m = re.search(rb'/ByteRange\s*\[\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s*\]', d)
a, b, c, e = map(int, m.groups())
open(sys.argv[2], 'wb').write(d[a:a+b] + d[c:c+e])
hexs = d[a+b+1:c-1].decode()
open(sys.argv[3], 'wb').write(bytes.fromhex(hexs.rstrip('0') + ('0' if len(hexs.rstrip('0')) % 2 else '')))
PY
  printf '  openssl cms %-12s' "$f:"; openssl cms -verify -binary -inform DER -in "$T/sig.der" -content "$T/data.bin" -CAfile "$T/root.crt" -certfile "$T/chain.crt" -purpose any -out /dev/null 2>&1 | head -1
done
rm -rf "$T"
