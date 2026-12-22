#!/usr/bin/env bash
# LumiWeb updater: fetches the source from GitHub, installs what the build needs,
# compiles a new version and switches to it.
#
#   ./update.sh check       # is there a newer version on GitHub?
#   ./update.sh install     # fetch, build and switch to the newest version
#   ./update.sh rollback    # switch back to the previous installed version
#   ./update.sh status      # what is installed
#
# The browser runs this script itself (native/lumiupdate), but it works the same
# from a terminal.
#
# Layout (LUMIWEB_HOME, default ~/.local/share/lumiweb):
#   src/               git checkout the builds are made from; managed by this script,
#                      do not edit it (it is reset to GitHub's state on every update).
#                      Its cargo target/ folders stay, so later updates build only
#                      what changed (the first Servo build takes about an hour).
#   versions/<commit>/ one installed version: lumiweb, lib/*.so, update.sh, VERSION
#   current            symlink to the version in use; switched atomically, so a
#                      running browser keeps its own files and nothing is half-replaced
#   update.log         output of the last runs
# ~/.local/bin/lumiweb is a symlink to current/lumiweb (made if it does not exist).
#
# Output for the browser: lines starting with "@" on stdout (see say()).
# Everything else goes to update.log, or to the terminal when run from one.
#
# Settings (environment): LUMIWEB_REPO, LUMIWEB_BRANCH, LUMIWEB_HOME.
set -euo pipefail

REPO="${LUMIWEB_REPO:-https://github.com/CTRL-F-0rg3/lumiweb.git}"
BRANCH="${LUMIWEB_BRANCH:-main}"
HOME_DIR="${LUMIWEB_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/lumiweb}"
SRC="$HOME_DIR/src"
VERSIONS="$HOME_DIR/versions"
CURRENT="$HOME_DIR/current"
LOG="$HOME_DIR/update.log"
BIN_LINK="$HOME/.local/bin/lumiweb"
KEEP_VERSIONS=2          # the current one and one to roll back to
MIN_FREE_GB=12           # a Servo build from scratch needs about this much

# Started from the browser, PATH may lack the user's own tool folders.
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"

mkdir -p "$HOME_DIR"
if [ -t 1 ]; then
    exec 3>&1                          # terminal: show everything
else
    exec 3>&1 1>>"$LOG" 2>&1           # browser: protocol on fd 3, the rest to the log
    echo "=== $(date '+%F %T') update.sh $*"
fi

# Protocol for the browser (native/lumiupdate reads it):
#   @status <text>              what is happening now (Polish, shown to the user)
#   @available <commit> <text>  a newer version exists; text = its commit subject
#   @uptodate <commit>          the newest version is the one installed
#   @installed <commit>         a new version is installed and current
#   @error <text>               failed; details are in update.log
say() {
    local kind="$1"; shift
    if [ -t 3 ]; then printf '\033[1;35m→\033[0m %s %s\n' "$kind" "$*" >&3; else printf '@%s %s\n' "$kind" "$*" >&3; fi
}
fail() { say error "$*"; exit 1; }

installed_commit() { cat "$CURRENT/VERSION" 2>/dev/null || true; }

# --- dependencies ------------------------------------------------------------------

# Packages the build and the browser need, per package manager. Rust is checked
# separately (cargo may come from rustup), xore is the user's own compiler.
packages_for() {
    case "$1" in
        pacman) echo "git base-devel clang llvm cmake python pkgconf mpv yt-dlp gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav" ;;
        apt)    echo "git build-essential clang llvm cmake python3 pkg-config libmpv-dev yt-dlp libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav" ;;
        dnf)    echo "git gcc gcc-c++ clang llvm cmake python3 pkgconf mpv-libs-devel yt-dlp gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-bad-free-devel gstreamer1-plugins-good gstreamer1-libav" ;;
    esac
}

package_manager() {
    for pm in pacman apt dnf; do
        if command -v "$pm" >/dev/null 2>&1; then
            echo "$pm"; return
        fi
    done
}

is_installed() {    # is_installed <manager> <package>
    case "$1" in
        pacman) pacman -Qq "$2" >/dev/null 2>&1 || pacman -Qqg "$2" >/dev/null 2>&1 ;;
        apt)    dpkg -s "$2" >/dev/null 2>&1 ;;
        dnf)    rpm -q "$2" >/dev/null 2>&1 ;;
    esac
}

# Root rights: a password window (pkexec) from the browser, sudo in a terminal.
as_root() {
    if [ -t 0 ] && command -v sudo >/dev/null; then sudo "$@"
    elif command -v pkexec >/dev/null; then pkexec "$@"
    else return 1; fi
}

ensure_dependencies() {
    say status "Sprawdzam zależności"
    local pm missing=()
    pm="$(package_manager)"
    if [ -z "$pm" ]; then
        echo "no known package manager (pacman, apt, dnf): skipping system packages"
    else
        for package in $(packages_for "$pm"); do
            is_installed "$pm" "$package" || missing+=("$package")
        done
        if ! command -v cargo >/dev/null; then
            missing+=("$([ "$pm" = pacman ] && echo rustup || echo cargo)")
        fi
        if [ "${#missing[@]}" -gt 0 ]; then
            say status "Instaluję: ${missing[*]}"
            case "$pm" in
                pacman) as_root pacman -S --needed --noconfirm "${missing[@]}" ;;
                apt)    as_root apt-get install -y "${missing[@]}" ;;
                dnf)    as_root dnf install -y "${missing[@]}" ;;
            esac || fail "Nie udało się zainstalować: ${missing[*]}"
        fi
    fi
    if ! cargo --version >/dev/null 2>&1 && command -v rustup >/dev/null; then
        rustup default stable || fail "rustup nie zainstalował Rusta"
    fi
    command -v cargo >/dev/null || fail "Brak Rusta (cargo)"
    command -v xore >/dev/null || fail "Brak kompilatora xore (oczekiwany w ~/.local/bin/xore)"
}

# --- steps -------------------------------------------------------------------------

fetch_source() {
    say status "Pobieram kod z GitHuba"
    if [ -d "$SRC/.git" ]; then
        git -C "$SRC" remote set-url origin "$REPO"
        git -C "$SRC" fetch --depth=1 origin "$BRANCH"
        git -C "$SRC" reset --hard FETCH_HEAD
        git -C "$SRC" clean -fdq -e target/     # keep build caches
    else
        rm -rf "$SRC"
        git clone --depth=1 --branch "$BRANCH" "$REPO" "$SRC"
    fi
    [ -x "$SRC/next/build.sh" ] || fail "W repozytorium nie ma next/build.sh"
}

check_free_space() {
    local free_gb
    free_gb=$(df -Pk "$HOME_DIR" | awk 'NR==2 { print int($4 / 1048576) }')
    if [ "$free_gb" -lt "$MIN_FREE_GB" ] && [ ! -d "$SRC/next/native/engine-servo/target" ]; then
        fail "Za mało miejsca na dysku: ${free_gb} GB wolne, potrzeba ok. ${MIN_FREE_GB} GB"
    fi
}

build() {
    say status "Kompiluję nową wersję (pierwszy raz nawet godzinę)"
    "$SRC/next/build.sh" || fail "Kompilacja się nie udała (szczegóły: $LOG)"
}

# Copies the build into versions/<commit> and makes it current.
install_version() {
    local commit="$1" next="$SRC/next" dir="$VERSIONS/$1"
    say status "Instaluję"
    rm -rf "$dir.tmp"
    mkdir -p "$dir.tmp/lib"
    cp "$next/ui/build/lumiweb" "$dir.tmp/"
    # The libraries the binary links (build.sh's write_link calls).
    cp "$next/native/lumigfx/target/release/liblumigfx.so" \
       "$next/native/lumimedia/target/release/liblumimedia.so" \
       "$next/native/lumiupdate/target/release/liblumiupdate.so" \
       "$next/native/lumicore/target/release/liblumicore.so" \
       "$next/native/engine-servo/target/release/liblumi_engine_servo.so" "$dir.tmp/lib/"
    cp "$next/update.sh" "$dir.tmp/"
    echo "$commit" > "$dir.tmp/VERSION"
    rm -rf "$dir"
    mv "$dir.tmp" "$dir"
    switch_to "$commit"
}

switch_to() {
    ln -sfn "versions/$1" "$HOME_DIR/current.new"
    mv -T "$HOME_DIR/current.new" "$CURRENT"
    mkdir -p "$(dirname "$BIN_LINK")"
    if [ ! -e "$BIN_LINK" ] && [ ! -L "$BIN_LINK" ]; then
        ln -s "$CURRENT/lumiweb" "$BIN_LINK"
    fi
}

prune_versions() {
    local current keep=0
    current="$(installed_commit)"
    for dir in $(ls -1dt "$VERSIONS"/*/ 2>/dev/null); do
        dir="${dir%/}"
        if [ "$(basename "$dir")" = "$current" ]; then continue; fi
        keep=$((keep + 1))
        if [ "$keep" -ge "$KEEP_VERSIONS" ]; then rm -rf "$dir"; fi
    done
}

# --- commands ----------------------------------------------------------------------

cmd_check() {
    say status "Sprawdzam aktualizacje"
    local remote
    remote="$(git ls-remote "$REPO" "refs/heads/$BRANCH" | cut -f1)" || fail "Brak połączenia z GitHubem"
    [ -n "$remote" ] || fail "Na GitHubie nie ma gałęzi $BRANCH"
    if [ "$remote" = "$(installed_commit)" ]; then
        say uptodate "$remote"
    else
        say available "$remote" "nowa wersja z gałęzi $BRANCH"
    fi
}

cmd_install() {
    exec 9>"$HOME_DIR/update.lock"
    flock -n 9 || fail "Aktualizacja już trwa"
    ensure_dependencies
    fetch_source
    local commit
    commit="$(git -C "$SRC" rev-parse HEAD)"
    if [ "$commit" = "$(installed_commit)" ] && [ -x "$CURRENT/lumiweb" ]; then
        say uptodate "$commit"
        return
    fi
    check_free_space
    build
    install_version "$commit"
    prune_versions
    say installed "$commit"
}

cmd_rollback() {
    local current previous=""
    current="$(installed_commit)"
    for dir in $(ls -1dt "$VERSIONS"/*/ 2>/dev/null); do
        dir="$(basename "$dir")"
        if [ "$dir" != "$current" ] && [ -f "$VERSIONS/$dir/VERSION" ]; then previous="$dir"; break; fi
    done
    [ -n "$previous" ] || fail "Nie ma poprzedniej wersji"
    switch_to "$previous"
    say installed "$previous"
}

cmd_status() {
    local current
    current="$(installed_commit)"
    if [ -n "$current" ]; then
        say status "Zainstalowana wersja: $current ($CURRENT)"
    else
        say status "Nic nie jest zainstalowane w $HOME_DIR"
    fi
}

case "${1:-}" in
    check) cmd_check ;;
    install) cmd_install ;;
    rollback) cmd_rollback ;;
    status) cmd_status ;;
    *) sed -n '2,9p' "$0" >&3; exit 1 ;;
esac
