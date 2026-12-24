#!/bin/sh
# The smoke test of the library for C: opens, draws, merges, signs and
# converts documents with the library that MUCRAFT_LIB names, or
# target/release has. The key that it signs with is made here and gone
# afterwards.
set -e
cd "$(dirname "$0")/.."
name=libmucraft.so
[ "$(uname -s)" != Darwin ] || name=libmucraft.dylib
lib=${MUCRAFT_LIB:-$PWD/target/release/$name}
[ -f "$lib" ] || { echo "no $lib: cargo build --release -p mucraft-capi"; exit 1; }
T=$(mktemp -d)
trap 'rm -r "$T"' EXIT
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$T/key" -out "$T/crt" -days 2 -subj "/CN=MuCraft Smoke Test" 2>/dev/null
openssl pkcs12 -export -inkey "$T/key" -in "$T/crt" -out "$T/me.p12" -passout pass:secret
flags="-Wall -Wextra -Werror -pedantic -Icrates/mucraft-capi/include"
${CC:-cc} -std=c99 $flags bindings/c/smoke.c "$lib" -o "$T/smoke"
LD_LIBRARY_PATH=$(dirname "$lib") DYLD_LIBRARY_PATH=$(dirname "$lib") "$T/smoke" "$T/me.p12" secret
# The header is one for C++, too.
echo '#include "mucraft.h"' >"$T/header.cpp"
${CXX:-c++} -fsyntax-only $flags "$T/header.cpp"
