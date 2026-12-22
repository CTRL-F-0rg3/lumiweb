#!/usr/bin/env bash
# Builds LumiWeb (next).
#
#   ./build.sh                    # Servo engine -> ui/build/lumiweb (the browser)
#   ./build.sh --engine=stub      # fake engine -> ui/build/lumiweb-stub: draws test
#                                 # patterns instead of pages, builds in seconds, UI work only
#   ./build.sh --engine=gecko     # not available yet (see native/engine-gecko/README.md)
#   ./build.sh --run [url]        # build, then start
#   ./build.sh --portable         # for other computers (package.sh): ui/build/lumiweb-portable,
#                                 # generic x86-64 CPU, libraries only from lib/ next to it
#
# Steps: native Rust libraries -> lib.link files for xore -> the xore program.
# Output: ui/build/lumiweb, or ui/build/lumiweb-<engine> for other engines, so building
# the stub never replaces the real browser. Binaries find their libraries via an rpath.
set -euo pipefail

NEXT="$(cd "$(dirname "$0")" && pwd)"
ENGINE="servo"
RUN=0
RUN_ARGS=()
PORTABLE=0

for arg in "$@"; do
    case "$arg" in
        --engine=*) ENGINE="${arg#--engine=}" ;;
        --run) RUN=1 ;;
        --portable) PORTABLE=1 ;;
        -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
        *) if [ "$RUN" = 1 ]; then RUN_ARGS+=("$arg"); else echo "unknown option: $arg" >&2; exit 1; fi ;;
    esac
done

case "$ENGINE" in
    servo|stub) ;;
    gecko) echo "The Gecko backend is not written yet: see native/engine-gecko/README.md" >&2; exit 1 ;;
    *) echo "unknown engine: $ENGINE (servo, stub, gecko)" >&2; exit 1 ;;
esac

step() { printf '\033[1;35m→\033[0m %s\n' "$*"; }

# A xore library wrapping a native one is a lib.xrh plus a lib.link with linker flags.
# The binary looks for its libraries first in lib/ next to itself (an installed
# version, see update.sh), then in the build folders (running from the source tree).
write_link() {    # write_link <xore lib dir> <directory of the .so> <library name> [portable]
    if [ "${4:-}" = portable ]; then
        # Only lib/: the binary then names no path of this machine.
        printf -- '-L%s\n-l%s\n-Wl,-rpath,$ORIGIN/lib\n' "$2" "$3" > "$1/lib.link"
    else
        printf -- '-L%s\n-l%s\n-Wl,-rpath,$ORIGIN/lib\n-Wl,-rpath,%s\n' "$2" "$3" "$2" > "$1/lib.link"
    fi
}

# A portable build goes to target/portable, so it never throws away the usual
# build's cache, and maps the source folders (this home folder) to neutral names
# in panic messages and debug info.
CARGO_OUT="target/release"
if [ "$PORTABLE" = 1 ]; then
    CARGO_OUT="target/portable/release"
    export CARGO_TARGET_DIR="target/portable"
    export RUSTFLAGS="--remap-path-prefix=$NEXT=/lumiweb --remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$HOME/.rustup=/rustup --remap-path-prefix=$HOME=/home"
fi

# Native libraries: crate folder, xore wrapper folder, library name.
LIBS=(
    "lumigfx lumigfx lumigfx"
    "lumimedia media lumimedia"
    "lumiupdate updater lumiupdate"
    "lumicore data lumicore"
    "engine-$ENGINE engine lumi_engine_$ENGINE"
)
link_all() {    # link_all <target folder inside each crate> [portable]
    local entry crate wrapper name
    for entry in "${LIBS[@]}"; do
        read -r crate wrapper name <<< "$entry"
        write_link "$NEXT/ui/lib/$wrapper" "$NEXT/native/$crate/$1" "$name" "${2:-}"
    done
}

step "lumigfx (wgpu + winit)"
(cd "$NEXT/native/lumigfx" && cargo build --release)
step "lumimedia (libmpv video players)"
(cd "$NEXT/native/lumimedia" && cargo build --release)
step "lumiupdate (runs update.sh)"
(cd "$NEXT/native/lumiupdate" && cargo build --release)
step "lumicore (history, site settings, notes, downloads; SQLite)"
(cd "$NEXT/native/lumicore" && cargo build --release)
step "engine: $ENGINE"
if [ "$ENGINE" = servo ]; then
    echo "   (the first Servo build takes a long time — about an hour on 4 cores)"
fi
(cd "$NEXT/native/engine-$ENGINE" && cargo build --release)

if [ "$ENGINE" = servo ]; then BINARY="$NEXT/ui/build/lumiweb"; else BINARY="$NEXT/ui/build/lumiweb-$ENGINE"; fi
step "LumiWeb (xore)"
if [ "$PORTABLE" = 1 ]; then
    # Generic x86-64 CPU (no AVX…): xore otherwise builds for this machine's CPU.
    BINARY="$NEXT/ui/build/lumiweb-portable"
    link_all "$CARGO_OUT" portable
    (cd "$NEXT/ui" && xore build -o "$BINARY" --proc "$NEXT/packaging/x86-64.proc.xml")
    # Back to the usual link files, so a plain `xore build` still runs from the tree.
    link_all target/release
else
    link_all "$CARGO_OUT"
    (cd "$NEXT/ui" && xore build -o "$BINARY")
fi
echo "   built: $BINARY  (engine: $ENGINE)"

if [ "$RUN" = 1 ]; then
    exec "$BINARY" "${RUN_ARGS[@]}"
fi
