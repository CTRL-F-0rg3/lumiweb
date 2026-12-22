#!/usr/bin/env bash
# Installs Firefox extensions for LumiWeb.
#
#   ./extensions.sh install ublock-origin                   # name on addons.mozilla.org
#   ./extensions.sh install https://addons.mozilla.org/…/addon/ublock-origin/
#   ./extensions.sh install ~/Pobrane/something.xpi         # a downloaded .xpi
#   ./extensions.sh install ~/code/my-extension/            # an unpacked folder (copied)
#   ./extensions.sh list
#   ./extensions.sh disable|enable|remove <name>            # name as `list` shows it
#
# Extensions are unpacked into LUMIWEB_EXTENSIONS (default
# ~/.local/share/lumiweb/next-profile/extensions), one folder each; the browser
# loads them at start-up (native/webext). Installing again updates. Their stored
# data (storage.local) lives elsewhere and survives updates and removal.
set -euo pipefail

EXT_DIR="${LUMIWEB_EXTENSIONS:-$HOME/.local/share/lumiweb/next-profile/extensions}"
AMO_API="https://addons.mozilla.org/api/v5/addons/addon"

die() { echo "extensions.sh: $*" >&2; exit 1; }

# Scratch space for downloads and unpacking, removed on exit.
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
need() { command -v "$1" >/dev/null || die "$1 is needed"; }

# A folder name from any text: lower case, [a-z0-9._-].
folder_name() { printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9._-' '-' | sed 's/^-*//; s/-*$//'; }

# Reads a field from JSON on stdin; python3 is everywhere the build is. Whole-line
# // comments and /* */ blocks (allowed in manifests) are dropped first.
json_field() { python3 -I -c 'import json,re,sys
text = re.sub(r"/\*.*?\*/", "", sys.stdin.read(), flags=re.S)
data = json.loads("\n".join(l for l in text.splitlines() if not l.strip().startswith("//")))
for key in sys.argv[1].split("."):
    data = data[key] if isinstance(data, dict) else data[int(key)]
print(data if isinstance(data, str) else json.dumps(data))' "$1"; }

# Puts an unpacked extension (folder $1) in place as $2, replacing an older copy.
place() {
    local from="$1" name="$2"
    [ -f "$from/manifest.json" ] || die "no manifest.json: this is not a WebExtension"
    mkdir -p "$EXT_DIR"
    rm -rf "$EXT_DIR/$name.new"
    cp -r "$from" "$EXT_DIR/$name.new"
    # Keep the user's choice if it was disabled.
    if [ -f "$EXT_DIR/$name/disabled" ]; then touch "$EXT_DIR/$name.new/disabled"; fi
    rm -rf "$EXT_DIR/$name"
    mv "$EXT_DIR/$name.new" "$EXT_DIR/$name"
    local title
    title="$(json_field name < "$EXT_DIR/$name/manifest.json" 2>/dev/null || echo "$name")"
    echo "installed: $name ($title) — restart LumiWeb to load it"
}

install_xpi() {    # install_xpi <file> <folder name>
    need unzip
    rm -rf "$WORK/unpacked"
    unzip -q "$1" -d "$WORK/unpacked" || die "cannot unpack $1"
    place "$WORK/unpacked" "$2"
}

install_from_amo() {    # install_from_amo <slug>
    need curl
    local slug="$1" info url
    echo "asking addons.mozilla.org about $slug…"
    info="$(curl -fsSL "$AMO_API/$slug/")" || die "addons.mozilla.org does not know '$slug'"
    url="$(printf '%s' "$info" | json_field current_version.file.url)" || die "no file to download for '$slug'"
    echo "downloading $url"
    curl -fsSL -o "$WORK/download.xpi" "$url" || die "download failed"
    install_xpi "$WORK/download.xpi" "$(folder_name "$slug")"
}

cmd_install() {
    local what="${1:-}"
    [ -n "$what" ] || die "what to install? (see ./extensions.sh --help)"
    if [ -d "$what" ]; then
        place "$what" "$(folder_name "$(basename "$what")")"
    elif [ -f "$what" ]; then
        install_xpi "$what" "$(folder_name "$(basename "$what" .xpi)")"
    elif [[ "$what" =~ addons\.mozilla\.org/.*/addon/([^/?#]+) ]]; then
        install_from_amo "${BASH_REMATCH[1]}"
    elif [[ "$what" =~ ^[A-Za-z0-9._-]+$ ]]; then
        install_from_amo "$what"
    else
        die "not a file, folder, addons.mozilla.org link or add-on name: $what"
    fi
}

cmd_list() {
    [ -d "$EXT_DIR" ] || { echo "no extensions ($EXT_DIR)"; return; }
    for dir in "$EXT_DIR"/*/; do
        [ -f "$dir/manifest.json" ] || continue
        local name state
        name="$(basename "$dir")"
        state="$([ -f "$dir/disabled" ] && echo disabled || echo enabled)"
        printf '%-28s %-9s %s %s\n' "$name" "$state" \
            "$(json_field name < "$dir/manifest.json" 2>/dev/null)" "$(json_field version < "$dir/manifest.json" 2>/dev/null)"
    done
}

existing() {
    local dir="$EXT_DIR/${1:-}"
    [ -n "${1:-}" ] && [ -f "$dir/manifest.json" ] || die "no extension named '${1:-}' (see ./extensions.sh list)"
    echo "$dir"
}

case "${1:-}" in
    install) cmd_install "${2:-}" ;;
    list) cmd_list ;;
    disable) touch "$(existing "${2:-}")/disabled"; echo "disabled ${2} — restart LumiWeb" ;;
    enable) rm -f "$(existing "${2:-}")/disabled"; echo "enabled ${2} — restart LumiWeb" ;;
    remove) rm -rf "$(existing "${2:-}")"; echo "removed ${2}" ;;
    *) sed -n '2,15p' "$0"; [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ] ;;
esac
