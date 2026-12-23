#!/bin/sh
# The smoke tests of the bindings: tools/bindtest.sh [c] [python] [csharp]
#
# Each opens, draws, merges, signs and converts documents with the library
# that MUCRAFT_LIB names, or target/release has. The key that they sign with
# is made here and gone afterwards.
set -e
cd "$(dirname "$0")/.."
case "$(uname -s)" in
    Darwin) name=libmucraft.dylib ;;
    MINGW* | MSYS*) name=mucraft.dll ;;
    *) name=libmucraft.so ;;
esac
lib=${MUCRAFT_LIB:-$PWD/target/release/$name}
[ -f "$lib" ] || { echo "no $lib: cargo build --release -p mucraft-capi"; exit 1; }
export MUCRAFT_LIB="$lib"
T=$(mktemp -d)
trap 'rm -r "$T"' EXIT
# Programs of Windows do not know the folders of its shell.
export MSYS_NO_PATHCONV=1
command -v cygpath >/dev/null && T=$(cygpath -m "$T")
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$T/key" -out "$T/crt" -days 2 -subj "/CN=MuCraft Smoke Test" 2>/dev/null
openssl pkcs12 -export -inkey "$T/key" -in "$T/crt" -out "$T/me.p12" -passout pass:secret

[ $# -gt 0 ] || set -- c python csharp
for what; do
    case $what in
        c)
            flags="-Wall -Wextra -Werror -pedantic -Icrates/mucraft-capi/include"
            ${CC:-cc} -std=c99 $flags bindings/c/smoke.c "$lib" -o "$T/smoke"
            LD_LIBRARY_PATH=$(dirname "$lib") DYLD_LIBRARY_PATH=$(dirname "$lib") "$T/smoke" "$T/me.p12" secret
            # The header is one for C++, too.
            ${CXX:-c++} -x c++ -fsyntax-only $flags bindings/c/smoke.c
            ;;
        python) ${PYTHON:-python3} bindings/python/tests/smoke.py "$T/me.p12" secret ;;
        csharp) dotnet run --project bindings/csharp/Smoke -c Release -- "$T/me.p12" secret ;;
        *) echo "$what? c, python or csharp"; exit 1 ;;
    esac
done
