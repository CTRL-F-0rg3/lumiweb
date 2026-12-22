#!/usr/bin/env bash
# Builds LumiWeb (next).
#
#   ./build.sh                    # Servo engine -> ui/build/lumiweb (the browser)
#   ./build.sh --engine=stub      # fake engine -> ui/build/lumiweb-stub: draws test
#                                 # patterns instead of pages, builds in seconds, UI work only
#   ./build.sh --engine=gecko     # not available yet (see native/engine-gecko/README.md)
#   ./build.sh --run [url]        # build, then start
#
# Steps: native Rust libraries -> lib.link files for xore -> the xore program.
# Output: ui/build/lumiweb, or ui/build/lumiweb-<engine> for other engines, so building
# the stub never replaces the real browser. Binaries find their libraries via an rpath.
set -euo pipefail

NEXT="$(cd "$(dirname "$0")" && pwd)"
ENGINE="servo"
RUN=0
RUN_ARGS=()

for arg in "$@"; do
    case "$arg" in
        --engine=*) ENGINE="${arg#--engine=}" ;;
        --run) RUN=1 ;;
        -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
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
write_link() {    # write_link <xore lib dir> <directory of the .so> <library name>
    printf -- '-L%s\n-l%s\n-Wl,-rpath,%s\n' "$2" "$3" "$2" > "$1/lib.link"
}

step "lumigfx (wgpu + winit)"
(cd "$NEXT/native/lumigfx" && cargo build --release)
write_link "$NEXT/ui/lib/lumigfx" "$NEXT/native/lumigfx/target/release" lumigfx

step "lumimedia (libmpv video players)"
(cd "$NEXT/native/lumimedia" && cargo build --release)
write_link "$NEXT/ui/lib/media" "$NEXT/native/lumimedia/target/release" lumimedia

step "engine: $ENGINE"
if [ "$ENGINE" = servo ]; then
    echo "   (the first Servo build takes a long time — about an hour on 4 cores)"
fi
(cd "$NEXT/native/engine-$ENGINE" && cargo build --release)
write_link "$NEXT/ui/lib/engine" "$NEXT/native/engine-$ENGINE/target/release" "lumi_engine_$ENGINE"

if [ "$ENGINE" = servo ]; then BINARY="$NEXT/ui/build/lumiweb"; else BINARY="$NEXT/ui/build/lumiweb-$ENGINE"; fi
step "LumiWeb (xore)"
(cd "$NEXT/ui" && xore build -o "$BINARY")
echo "   built: $BINARY  (engine: $ENGINE)"

if [ "$RUN" = 1 ]; then
    exec "$BINARY" "${RUN_ARGS[@]}"
fi
