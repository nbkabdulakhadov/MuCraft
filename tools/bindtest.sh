#!/bin/sh
# The smoke tests of the bindings: tools/bindtest.sh [c] [python] [csharp]
#
# Each opens, draws, merges, signs and converts documents with the library
# that MUCRAFT_LIB names, or target/release has. With PACKAGES, a folder,
# Python and C# use the wheel and the NuGet package that are in it instead.
# C# is tried for each version of .NET, or for the one that FRAMEWORK names
# (net10.0). The key that they sign with is made here and gone afterwards.
set -e
cd "$(dirname "$0")/.."
case "$(uname -s)" in
    Darwin) name=libmucraft.dylib ;;
    MINGW* | MSYS*) name=mucraft.dll ;;
    *) name=libmucraft.so ;;
esac
lib=${MUCRAFT_LIB:-$PWD/target/release/$name}
if [ -n "$PACKAGES" ]; then
    unset MUCRAFT_LIB
elif [ -f "$lib" ]; then
    export MUCRAFT_LIB="$lib"
else
    echo "no $lib: cargo build --release -p mucraft-capi"
    exit 1
fi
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
        python)
            python=${PYTHON:-python3}
            [ -z "$PACKAGES" ] || {
                $python -m venv "$T/venv"
                python=$(ls "$T"/venv/bin/python "$T"/venv/Scripts/python.exe 2>/dev/null || true)
                "$python" -m pip install -q --disable-pip-version-check --no-index --find-links "$PACKAGES" mucraft
            }
            "$python" bindings/python/tests/smoke.py "$T/me.p12" secret
            ;;
        csharp)
            # Without the servers that dotnet leaves behind.
            export MSBUILDDISABLENODEREUSE=1 UseSharedCompilation=false DOTNET_CLI_TELEMETRY_OPTOUT=1
            project=bindings/csharp/Smoke
            set -- "$project" -c Release ${FRAMEWORK:+-p:TargetFrameworks=$FRAMEWORK}
            [ -z "$PACKAGES" ] || {
                # A cache of its own: the version stays the same while the package changes.
                version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
                set -- "$@" "-p:MuCraftPackage=$version" "-p:RestoreAdditionalProjectSources=$PACKAGES" "-p:RestorePackagesPath=$T/nuget" "-p:RestoreFallbackFolders=${NUGET_PACKAGES:-$HOME/.nuget/packages}"
            }
            dotnet build -v q -nologo "$@"
            # Each on its own version of .NET, or on the next one that is there.
            for f in $project/bin/Release/${FRAMEWORK:-net*}/Smoke.dll; do
                dotnet "$f" "$T/me.p12" secret
            done
            ;;
        *) echo "$what? c, python or csharp"; exit 1 ;;
    esac
done
