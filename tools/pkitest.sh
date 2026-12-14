#!/bin/sh
# End-to-end test of time stamps, revocation checking, LTV and certification
# signatures against a local PKI: an openssl CA (with CRLs), an OCSP
# responder and an RFC 3161 time-stamp authority served over HTTP by a small
# Python server. Everything lives in a temporary directory.
set -e
cd "$(dirname "$0")/.."
M=$PWD/${MUCRAFT:-target/release/mucraft}
MUTOOL=$PWD/${MUTOOL:-reference/mupdf/build/release/mutool}
T=$(mktemp -d)
O=${OUT:-/tmp/mucraft-pkitest}
mkdir -p "$O"
PORT=${PORT:-18631}
URL=http://127.0.0.1:$PORT
q() { "$@" >/dev/null 2>&1; }
cd "$T"
mkdir -p root int certs
for d in root int; do : > $d/index.txt; echo 1000 > $d/serial; echo 1000 > $d/crlnumber; done
cat > ca.cnf <<X
[ ca ]
default_ca = int
[ root ]
dir = $T/root
database = \$dir/index.txt
new_certs_dir = $T/certs
certificate = $T/root.crt
private_key = $T/root.key
serial = \$dir/serial
crlnumber = \$dir/crlnumber
default_md = sha256
default_days = 30
default_crl_days = 7
policy = any
unique_subject = no
copy_extensions = none
[ int ]
dir = $T/int
database = \$dir/index.txt
new_certs_dir = $T/certs
certificate = $T/int.crt
private_key = $T/int.key
serial = \$dir/serial
crlnumber = \$dir/crlnumber
default_md = sha256
default_days = 30
default_crl_days = 7
policy = any
unique_subject = no
copy_extensions = none
[ any ]
commonName = supplied
organizationName = optional
[ v_int ]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
crlDistributionPoints = URI:$URL/root.crl
authorityInfoAccess = caIssuers;URI:$URL/root.crt
[ v_leaf ]
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature,nonRepudiation
authorityInfoAccess = OCSP;URI:$URL/ocsp,caIssuers;URI:$URL/int.crt
crlDistributionPoints = URI:$URL/int.crl
[ v_tsa ]
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,timeStamping
authorityInfoAccess = OCSP;URI:$URL/ocsp,caIssuers;URI:$URL/int.crt
crlDistributionPoints = URI:$URL/int.crl
[ v_ocsp ]
basicConstraints = CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,OCSPSigning
noCheck = ignored
[ tsa ]
default_tsa = tsa1
[ tsa1 ]
dir = $T
serial = $T/tsaserial
crypto_device = builtin
signer_cert = $T/tsa.crt
certs = $T/int.crt
signer_key = $T/tsa.key
signer_digest = sha256
default_policy = 1.2.3.4.1
digests = sha1, sha256, sha384, sha512
accuracy = secs:1
ordering = no
tsa_name = no
ess_cert_id_chain = no
ess_cert_id_alg = sha256
X
echo 01 > tsaserial
q openssl req -x509 -newkey rsa:2048 -nodes -keyout root.key -out root.crt -days 60 -subj "/CN=PKI Test Root/O=MuCraft" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
issue() { # name subject ca ext
  q openssl req -new -newkey rsa:2048 -nodes -keyout $1.key -out $1.csr -subj "$2"
  q openssl ca -batch -config ca.cnf -name $3 -extensions $4 -in $1.csr -out $1.crt -notext
}
issue int "/CN=PKI Test Intermediate/O=MuCraft" root v_int
issue alice "/CN=Alice Good/O=MuCraft" int v_leaf
issue bob "/CN=Bob Revoked/O=MuCraft" int v_leaf
issue tsa "/CN=PKI Test TSA/O=MuCraft" int v_tsa
issue ocsp "/CN=PKI Test OCSP/O=MuCraft" int v_ocsp
q openssl ca -batch -config ca.cnf -name int -revoke bob.crt -crl_reason keyCompromise
q openssl ca -batch -config ca.cnf -name int -gencrl -out int.pem.crl
q openssl ca -batch -config ca.cnf -name root -gencrl -out root.pem.crl
openssl crl -in int.pem.crl -outform DER -out int.crl
openssl crl -in root.pem.crl -outform DER -out root.crl
openssl x509 -in int.crt -outform DER -out int.der; openssl x509 -in root.crt -outform DER -out root.der
cat int.crt root.crt > chain.crt
cat > server.py <<'PY'
import http.server, subprocess, sys, os
T = sys.argv[2]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def reply(self, data, ctype):
        self.send_response(200); self.send_header('Content-Type', ctype); self.send_header('Content-Length', str(len(data))); self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        files = {'/int.crl': 'int.crl', '/root.crl': 'root.crl', '/int.crt': 'int.der', '/root.crt': 'root.der'}
        if self.path not in files: self.send_error(404); return
        self.reply(open(os.path.join(T, files[self.path]), 'rb').read(), 'application/octet-stream')
    def do_POST(self):
        body = self.rfile.read(int(self.headers['Content-Length']))
        req = os.path.join(T, 'req.bin'); out = os.path.join(T, 'resp.bin')
        open(req, 'wb').write(body)
        if self.path == '/tsa':
            subprocess.run(['openssl', 'ts', '-reply', '-config', os.path.join(T, 'ca.cnf'), '-section', 'tsa1', '-queryfile', req, '-out', out], capture_output=True)
            self.reply(open(out, 'rb').read(), 'application/timestamp-reply')
        elif self.path == '/ocsp':
            subprocess.run(['openssl', 'ocsp', '-index', os.path.join(T, 'int/index.txt'), '-CA', os.path.join(T, 'int.crt'), '-rsigner', os.path.join(T, 'ocsp.crt'), '-rkey', os.path.join(T, 'ocsp.key'), '-reqin', req, '-respout', out, '-ndays', '1'], capture_output=True)
            self.reply(open(out, 'rb').read(), 'application/ocsp-response')
        else:
            self.send_error(404)
http.server.HTTPServer(('127.0.0.1', int(sys.argv[1])), H).serve_forever()
PY
python3 -I server.py $PORT "$T" &
SERVER=$!
trap 'kill $SERVER 2>/dev/null; rm -rf "$T"' EXIT
sleep 1
cd - >/dev/null
U=tests/gen/unsigned.pdf
python3 -I tools/mkpdf.py >/dev/null
cat "$T/alice.crt" "$T/chain.crt" > "$T/alice-full.crt"
cat "$T/bob.crt" "$T/chain.crt" > "$T/bob-full.crt"
step() { printf '%-40s' "$1"; }
V() { $M verify -t "$T/root.crt" "$@"; }
step "sign with signature time stamp";  $M sign -c "$T/alice-full.crt" -k "$T/alice.key" --tsa $URL/tsa $U "$O/tsa.pdf" && echo ok
V "$O/tsa.pdf" | grep -E "VALID|time stamp:|certificate:" | sed 's/^/    /'
step "document time stamp";             $M timestamp --tsa $URL/tsa "$O/tsa.pdf" "$O/doc-ts.pdf" && echo ok
V "$O/doc-ts.pdf" | grep -E "^\S.*\[|certificate:|later updates" | sed 's/^/    /'
step "online revocation (good)";        echo; V -o "$O/tsa.pdf" | grep -E "revocation" | sed 's/^/    /'
step "revoked signer";                  $M sign -c "$T/bob-full.crt" -k "$T/bob.key" $U "$O/revoked.pdf" && echo signed
set +e; V -o "$O/revoked.pdf" | grep -E "revocation" | sed 's/^/    /'; V -o "$O/revoked.pdf" >/dev/null; echo "    exit status $?"; set -e
step "LTV: sign --tsa --ltv";           $M sign -c "$T/alice-full.crt" -k "$T/alice.key" --tsa $URL/tsa --ltv $U "$O/ltv.pdf" && echo ok
kill $SERVER; sleep 0.3
step "LTV verified offline (server down)"; echo; V "$O/ltv.pdf" | grep -E "VALID|revocation|later updates" | sed 's/^/    /'
step "certify P=2, then fill";          $M sign -c "$T/alice-full.crt" -k "$T/alice.key" --certify 2 $U "$O/cert2.pdf" && $M fill "$O/cert2.pdf" "$O/cert2-filled.pdf" note=ok && echo ok
V "$O/cert2-filled.pdf" | grep -E "certification" | sed 's/^/    /'
step "certify P=1, then fill";          $M sign -c "$T/alice-full.crt" -k "$T/alice.key" --certify 1 $U "$O/cert1.pdf" && $M fill "$O/cert1.pdf" "$O/cert1-filled.pdf" note=no && echo ok
set +e; V "$O/cert1-filled.pdf" | grep -E "certification" | sed 's/^/    /'; set -e
for f in tsa doc-ts ltv cert2; do
  echo "== external checks: $f"
  "$MUTOOL" sign -v "$O/$f.pdf" 2>&1 | grep -iE "valid|error|unchanged|changed" | sed 's/^\s*/    mutool: /'
  pdfsig "$O/$f.pdf" 2>&1 | grep -E "Signature Validation|Signature Type|Timestamp" | sed 's/^\s*-\s*/    pdfsig: /'
done
