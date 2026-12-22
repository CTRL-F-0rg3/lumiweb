#!/usr/bin/env bash
# Builds the archive to give LumiWeb to someone else:
#   dist/lumiweb-<version>-x86_64.tar.xz
# It holds the portable build (generic x86-64 CPU, no paths of this machine),
# stripped libraries, the bundled libcrypto-awslc (an Arch package few people
# have), a launcher, and install.sh / uninstall.sh from packaging/.
# The receiver needs glibc 2.44 or newer (current Arch family); install.sh checks.
#
#   ./package.sh             # build, assemble, pack
#   ./package.sh --no-build  # use the last ./build.sh --portable
#
# No profile, history or password of this machine goes in: only build output.
set -euo pipefail

NEXT=$(cd "$(dirname "$0")" && pwd)
PKG="$NEXT/packaging"
BUILD=1
for arg in "$@"; do
    case "$arg" in
        --no-build) BUILD=0 ;;
        *) echo "unknown option: $arg" >&2; exit 2 ;;
    esac
done

step() { printf '\n\033[1;35m==>\033[0m %s\n' "$*"; }

[ "$BUILD" = 0 ] || "$NEXT/build.sh" --portable

VERSION="$(date +%Y.%m.%d)-$(git -C "$NEXT" rev-parse --short HEAD 2>/dev/null || echo local)"
NAME="lumiweb-$VERSION-x86_64"
OUT="$NEXT/dist/$NAME"

step "Assembling $NAME"
rm -rf "$OUT"
mkdir -p "$OUT/lib"
install -m755 "$NEXT/ui/build/lumiweb-portable" "$OUT/lumiweb-bin"
install -m755 "$PKG/lumiweb.sh" "$OUT/lumiweb"
install -m755 "$PKG/install.sh" "$PKG/uninstall.sh" "$OUT/"
install -m644 "$PKG/lumiweb.desktop" "$PKG/README.txt" "$OUT/"
install -m644 "$NEXT/../share/icons/hicolor/scalable/apps/lumiweb.svg" "$OUT/lumiweb.svg"
for so in lumigfx/liblumigfx lumicore/liblumicore lumimedia/liblumimedia \
          lumiupdate/liblumiupdate engine-servo/liblumi_engine_servo; do
    install -m755 "$NEXT/native/${so%%/*}/target/portable/release/${so#*/}.so" "$OUT/lib/"
done
# Needed by the engine; libcrypto-awslc is not installed on most systems.
install -m755 "$(readlink -f /usr/lib/libcrypto-awslc.so.1)" "$OUT/lib/libcrypto-awslc.so.1"
strip --strip-unneeded "$OUT/lumiweb-bin" "$OUT"/lib/*.so*
printf '%s\nbuilt %s from %s\n' "$VERSION" "$(date -u +%Y-%m-%dT%H:%MZ)" \
    "$(git -C "$NEXT" rev-parse HEAD 2>/dev/null || echo 'a local tree')" > "$OUT/VERSION"

step "Checking"
# The binary must not search this machine's build folders...
if readelf -d "$OUT/lumiweb-bin" "$OUT"/lib/*.so* | grep -E 'R(UN)?PATH' | grep -v '\$ORIGIN'; then
    echo "error: a library search path of this machine is left in the build" >&2; exit 1
fi
# ...nor name this home folder anywhere.
if grep -rl --binary-files=text "$HOME" "$OUT" >/dev/null; then
    echo "error: $HOME appears in:" >&2; grep -rl --binary-files=text "$HOME" "$OUT" >&2; exit 1
fi
# Every library resolves (from lib/ or the system).
missing=$(LD_LIBRARY_PATH="$OUT/lib" ldd "$OUT/lumiweb-bin" "$OUT"/lib/*.so* | grep 'not found' | sort -u || true)
[ -z "$missing" ] || { echo "error: unresolved libraries:" >&2; echo "$missing" >&2; exit 1; }
echo "   ok: no local paths, every library found"

step "Packing"
tar -C "$NEXT/dist" -cf - "$NAME" | xz -T0 -6 > "$NEXT/dist/$NAME.tar.xz"
(cd "$NEXT/dist" && sha256sum "$NAME.tar.xz" > "$NAME.tar.xz.sha256")
ls -lh "$NEXT/dist/$NAME.tar.xz"
echo "   send: dist/$NAME.tar.xz  (+ .sha256 to check it arrived whole)"
