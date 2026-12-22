#!/usr/bin/env python3
"""Tests the TLS 1.3 client against OpenSSL's server: kinds of keys, ciphers
and key agreements, and certificates that must be refused.

    cargo build --release --example fetch
    tools/tlstest.py [the example program]

Needs OpenSSL 3.4 or later. Everything lives in a temporary directory."""

import concurrent.futures
import os
import socket
import subprocess
import sys
import tempfile
import time

FETCH = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "target/release/examples/fetch")
DIR = tempfile.TemporaryDirectory()
os.chdir(DIR.name)

EC, P384, P521 = (["ec", "-pkeyopt", f"ec_paramgen_curve:{c}"] for c in ("P-256", "P-384", "P-521"))
HOST = "subjectAltName=DNS:localhost"


def cert(name, by=None, key=EC, ext=(HOST,), subject=None, more=()):
    """Makes the certificate name.crt, signed by the one named `by`."""
    c = ["openssl", "req", "-x509", "-nodes", "-newkey", *key, "-keyout", name + ".key", "-out", name + ".crt", "-subj", "/CN=" + (subject or name)]
    c += [x for e in ext for x in ("-addext", e)] + list(more)
    if by:
        c += ["-CA", by + ".crt", "-CAkey", by + ".key"]
    if "-not_after" not in more:
        c += ["-days", "30"]
    subprocess.run(c, check=True, capture_output=True)


CA = ("basicConstraints=critical,CA:TRUE", "keyUsage=critical,keyCertSign")
LEAF = ("basicConstraints=critical,CA:FALSE",)
OLD = ("-not_before", "20200101000000Z", "-not_after", "20210101000000Z")

# (name, arguments of cert)
AUTHORITIES = [
    ("root", dict(ext=CA)),
    ("stranger", dict(ext=CA)),
]
MIDDLE = [
    ("inter", dict(by="root", ext=CA, key=P384)),
    ("short", dict(by="root", ext=("basicConstraints=critical,CA:TRUE,pathlen:0", CA[1]))),
    ("narrow", dict(by="root", ext=(*CA, "nameConstraints=critical,permitted;DNS:example.org"))),
    ("wide", dict(by="root", ext=(*CA, "nameConstraints=critical,permitted;DNS:localhost"))),
    ("notca", dict(by="root", ext=LEAF)),
    ("oldca", dict(by="root", ext=CA, more=OLD)),
]
LEAVES = [
    ("p256", dict(by="root")),
    ("p384", dict(by="root", key=P384)),
    ("p521", dict(by="root", key=P521)),
    ("ed25519", dict(by="root", key=["ed25519"])),
    ("rsa", dict(by="root", key=["rsa:2048"])),
    ("rsapss", dict(by="root", key=["rsa-pss", "-pkeyopt", "rsa_keygen_bits:2048"])),
    ("viainter", dict(by="inter", ext=(HOST, *LEAF, "extendedKeyUsage=serverAuth"))),
    ("vianarrow", dict(by="narrow")),
    ("viawide", dict(by="wide")),
    ("vianotca", dict(by="notca")),
    ("viaold", dict(by="oldca")),
    ("viashort", dict(by="short")),
    ("deepca", dict(by="short", ext=CA)),
    ("address", dict(by="root", ext=("subjectAltName=IP:127.0.0.1",))),
    ("other", dict(by="root", ext=("subjectAltName=DNS:example.org,DNS:*.localhost",))),
    ("expired", dict(by="root", more=OLD)),
    ("future", dict(by="root", more=("-not_before", "20990101000000Z", "-not_after", "20991231000000Z"))),
    ("strange", dict(by="stranger")),
    ("mail", dict(by="root", ext=(HOST, "extendedKeyUsage=emailProtection"))),
    ("nosign", dict(by="root", ext=(HOST, "keyUsage=critical,keyCertSign"))),
    ("weak", dict(by="root", key=["rsa:1024"])),
    ("sha1", dict(by="root", more=("-sha1",))),
    ("critical", dict(by="root", ext=(HOST, "1.2.3.4=critical,DER:0500"))),
]
LAST = [("viadeep", dict(by="deepca"))]

# (what is tried, certificate, chain, arguments of the server, words the
# client must print, or None when the page must come)
CASES = [(k, k, None, [], None) for k in ("p256", "p384", "p521", "ed25519", "rsa", "rsapss")]
CASES += [(s, "p256", None, ["-ciphersuites", s], None) for s in ("TLS_AES_128_GCM_SHA256", "TLS_AES_256_GCM_SHA384", "TLS_CHACHA20_POLY1305_SHA256")]
CASES += [
    ("only P-256", "p256", None, ["-groups", "P-256"], None),
    ("only P-256, SHA-384", "rsa", None, ["-groups", "P-256", "-ciphersuites", "TLS_AES_256_GCM_SHA384"], None),
    ("only P-384", "p256", None, ["-groups", "P-384"], "no common settings"),
    ("cookie", "p256", None, ["-stateless"], None),
    ("client certificate offered", "p256", None, ["-verify", "1"], None),
    ("client certificate needed", "p256", None, ["-Verify", "1"], "client certificate"),
    ("padded records", "p256", None, ["-record_padding", "4096"], None),
    ("small records", "p256", None, ["-max_send_frag", "512"], None),
    ("TLS 1.2", "p256", None, ["-tls1_2"], "TLS 1.3"),
    ("chain", "viainter", "inter", [], None),
    ("chain missing", "viainter", None, [], "not trusted"),
    ("constraints kept", "viawide", "wide", [], None),
    ("constraints broken", "vianarrow", "narrow", [], "not trusted"),
    ("issuer is no CA", "vianotca", "notca", [], "not trusted"),
    ("issuer expired", "viaold", "oldca", [], "expired"),
    ("path length kept", "viashort", "short", [], None),
    ("path too long", "viadeep", "deepca short", [], "not trusted"),
    ("address", "address", None, [], None),
    ("other name", "other", None, [], "not for localhost but for example.org"),
    ("expired", "expired", None, [], "expired"),
    ("not yet valid", "future", None, [], "valid only from"),
    ("unknown authority", "strange", "stranger", [], "not trusted"),
    ("mail certificate", "mail", None, [], "not for TLS servers"),
    ("key not for signing", "nosign", None, [], "not for TLS servers"),
    ("weak key", "weak", None, ["-cipher", "DEFAULT@SECLEVEL=0"], "weak"),
    ("SHA-1", "sha1", None, ["-cipher", "DEFAULT@SECLEVEL=0"], "weak"),
    ("critical extension", "critical", None, [], "critical"),
]


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def server(name, chain, args):
    port = free_port()
    c = ["openssl", "s_server", "-accept", f"127.0.0.1:{port}", "-cert", name + ".crt", "-key", name + ".key", *args]
    if chain:
        with open(f"{name}.chain", "w") as f:
            f.write("".join(open(n + ".crt").read() for n in chain.split()))
        c += ["-cert_chain", f"{name}.chain"]
    p = subprocess.Popen(c, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    while b"ACCEPT" not in (line := p.stdout.readline()):
        if not line:
            raise SystemExit(f"openssl s_server {name} did not start")
    return p, port


def fetch(url):
    env = {**os.environ, "SSL_CERT_FILE": os.path.abspath("root.crt")}
    r = subprocess.run([FETCH, url], capture_output=True, env=env, timeout=20)
    return r.returncode, r.stdout, r.stderr.decode()


def case(c):
    what, name, chain, args, words = c
    p, port = server(name, chain, ["-HTTP", *args])
    try:
        code, out, err = fetch(f"https://{'127.0.0.1' if name == 'address' else 'localhost'}:{port}/page")
    finally:
        p.kill()
    good = code == 0 and out == PAGE if words is None else code != 0 and words in err
    return good, f"{what}: {err.strip() or f'{len(out)} bytes'}"


def key_update():
    """The server changes its keys within an answer and asks for new ones."""
    p, port = server("p256", None, ["-crlf"])
    with concurrent.futures.ThreadPoolExecutor(1) as t:
        f = t.submit(fetch, f"https://localhost:{port}/")
        while b"GET / HTTP/1.1" not in p.stdout.readline():
            pass
        for part in (b"HTTP/1.1 200 OK\nContent-Length: 14\n\n", b"k\n", b"first\n", b"K\n", b"other\n", b"q\n"):
            p.stdin.write(part)
            p.stdin.flush()
            time.sleep(0.1)
        code, out, err = f.result()
    p.kill()
    return code == 0 and out == b"first\r\nother\r\n", f"key update: {err.strip() or out}"


PAGE = os.urandom(3_000_000)
with open("page", "wb") as f:
    f.write(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(PAGE) + PAGE)
with concurrent.futures.ThreadPoolExecutor(8) as pool:
    for step in (AUTHORITIES, MIDDLE, LEAVES, LAST):
        list(pool.map(lambda c: cert(c[0], **c[1]), step))
    results = list(pool.map(case, CASES)) + [key_update()]
for good, text in results:
    if not good or "-v" in sys.argv:
        print("ok  " if good else "BAD ", text)
print(f"{sum(g for g, _ in results)} of {len(results)} good")
sys.exit(not all(g for g, _ in results))
