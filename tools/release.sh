#!/bin/sh
# Makes what a release has for one platform, in dist/: tools/release.sh PLATFORM
#
#   linux-x64, linux-arm64            for glibc; build in an old system, for the
#                                     wheel is for the glibc that is found
#   linux-musl-x64, linux-musl-arm64  for Alpine, and in it
#   win-x64, win-arm64
#   osx                               for both kinds of processors
#   nuget                             the package with the libraries of all that
#                                     are in dist/ already
#
# A platform gets an archive with the program (static on Linux), the library
# and mucraft.h, a wheel for Python, and its folder for the NuGet package.
set -e
cd "$(dirname "$0")/.."
rid=$1
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
python=${PYTHON:-python3}
target=${CARGO_TARGET_DIR:-target}
mkdir -p dist
dist=$PWD/dist

if [ "$rid" = nuget ]; then
    for r in linux-x64 linux-arm64 linux-musl-x64 linux-musl-arm64 win-x64 win-arm64 osx; do
        [ -d "dist/runtimes/$r" ] || echo "without $r"
    done
    dotnet pack bindings/csharp/MuCraft -c Release -o dist "-p:Natives=$dist/runtimes"
    exit
fi

case $rid in
    *arm64) cpu=aarch64 ;;
    *) cpu=x86_64 ;;
esac

# build TARGET FLAGS PACKAGE...
build() {
    t=$1 flags=$2
    shift 2
    rustup target add "$t" 2>/dev/null || true
    RUSTFLAGS="$RUSTFLAGS $flags" cargo build --release --locked --target "$t" $(printf ' -p %s' "$@")
}

lib=libmucraft.so program=mucraft more=
case $rid in
    linux-musl-*)
        t=$cpu-unknown-linux-musl
        build $t "" mucraft-cli
        # Not every Alpine has libgcc_s, which std asks for in shared
        # libraries: what they need of it is linked in.
        gcc=$(mktemp -d)
        echo 'INPUT(-lgcc_eh)' >"$gcc/libgcc_s.so"
        CARGO_TARGET_DIR=$target/shared build $t "-C target-feature=-crt-static -L native=$gcc" mucraft-capi
        rm -r "$gcc"
        program=$target/$t/release/$program lib=$target/shared/$t/release/$lib
        tag=musllinux_1_2_$cpu
        ;;
    linux-*)
        build $cpu-unknown-linux-musl "" mucraft-cli
        build $cpu-unknown-linux-gnu "" mucraft-capi
        program=$target/$cpu-unknown-linux-musl/release/$program lib=$target/$cpu-unknown-linux-gnu/release/$lib
        glibc=$(grep -ao 'GLIBC_2\.[0-9]*' "$lib" | sed 's/.*\.//' | sort -n | tail -1)
        [ "$glibc" -ge 17 ] || glibc=17
        tag=manylinux_2_${glibc}_$cpu
        ;;
    osx)
        export MACOSX_DEPLOYMENT_TARGET=11.0
        both() { lipo -create -output "$target/$1" "$target/x86_64-apple-darwin/release/$1" "$target/aarch64-apple-darwin/release/$1"; }
        lib=libmucraft.dylib
        build x86_64-apple-darwin "" mucraft-cli mucraft-capi
        build aarch64-apple-darwin "" mucraft-cli mucraft-capi
        both $program
        both $lib
        program=$target/$program lib=$target/$lib
        tag=macosx_11_0_universal2
        ;;
    win-*)
        t=$cpu-pc-windows-msvc
        # Without the runtime of Visual C++ that not every computer has.
        build $t "-C target-feature=+crt-static" mucraft-cli mucraft-capi
        program=$target/$t/release/mucraft.exe lib=$target/$t/release/mucraft.dll more=$target/$t/release/mucraft.dll.lib
        [ $cpu = aarch64 ] && tag=win_arm64 || tag=win_amd64
        ;;
    *)
        sed -n '2,/^set/p' "$0" | sed '$d; s/^# \{0,1\}//'
        exit 1
        ;;
esac

mkdir -p "dist/runtimes/$rid/native"
cp "$lib" "dist/runtimes/$rid/native/"
MUCRAFT_LIB=$lib MUCRAFT_PLATFORM=$tag $python bindings/python/backend.py dist

name=mucraft-$version-$rid
[ ! -d "dist/$name" ] || rm -r "dist/$name"
mkdir "dist/$name"
cp "$program" "$lib" $more crates/mucraft-capi/include/mucraft.h LICENSE THIRD_PARTY.md README.md "dist/$name/"
case $rid in
    win-*) (cd dist && $python -m zipfile -c "$name.zip" "$name") ;;
    *) tar -C dist -czf "dist/$name.tar.gz" "$name" ;;
esac
rm -r "dist/$name"
ls -l dist
