#!/bin/sh
# LumiWeb launcher of the packaged build (package.sh puts it next to lumiweb-bin).
# The libraries in lib/ need each other (and the bundled libcrypto-awslc), which the
# binary's own $ORIGIN/lib search does not cover, hence LD_LIBRARY_PATH.
# The package cannot update itself (that rebuilds from sources), so the check is off.
DIR=$(dirname "$(readlink -f "$0")")
LD_LIBRARY_PATH="$DIR/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
LUMIWEB_NO_UPDATE_CHECK=1
export LD_LIBRARY_PATH LUMIWEB_NO_UPDATE_CHECK
exec "$DIR/lumiweb-bin" "$@"
