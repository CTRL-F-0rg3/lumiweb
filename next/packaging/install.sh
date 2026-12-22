#!/usr/bin/env bash
# Installs LumiWeb for the current user from this unpacked folder:
#   ~/.local/share/lumiweb/app        the browser
#   ~/.local/bin/lumiweb              command
#   menu entry and icon               in ~/.local/share
# Nothing goes outside the home folder except system packages (asked first).
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
APP="$HOME/.local/share/lumiweb/app"
BIN="$HOME/.local/bin"
APPS="$HOME/.local/share/applications"
ICONS="$HOME/.local/share/icons/hicolor/scalable/apps"
NEED_GLIBC="2.44"
PACKAGES=(mpv yt-dlp gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav
          fontconfig noto-fonts mesa vulkan-icd-loader)

say()  { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31mBłąd:\033[0m %s\n' "$*" >&2; exit 1; }

[ -f "$HERE/lumiweb-bin" ] || fail "uruchom install.sh z rozpakowanego folderu LumiWeb."
[ "$(id -u)" != 0 ] || fail "nie uruchamiaj jako root — instalacja jest dla twojego użytkownika."
[ "$(uname -m)" = x86_64 ] || fail "ta paczka jest dla 64-bitowych komputerów x86_64."

# The libraries were built against glibc $NEED_GLIBC; an older one cannot load them.
have=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{print $2}')
if [ -z "$have" ] || [ "$(printf '%s\n%s\n' "$NEED_GLIBC" "$have" | sort -V | head -n1)" != "$NEED_GLIBC" ]; then
    fail "potrzebna glibc $NEED_GLIBC lub nowsza (masz: ${have:-nieznana}).
       Zaktualizuj system (np. sudo pacman -Syu) albo użyj aktualnego Arch / CachyOS / EndeavourOS."
fi

say "Pakiety systemowe (wideo, dźwięk, czcionki, grafika)"
if command -v pacman >/dev/null; then
    missing=()
    for p in "${PACKAGES[@]}"; do pacman -Qq "$p" >/dev/null 2>&1 || missing+=("$p"); done
    if [ ${#missing[@]} -eq 0 ]; then
        echo "   wszystkie są już zainstalowane"
    else
        echo "   brakuje: ${missing[*]}"
        read -r -p "   Zainstalować je teraz przez pacman (poprosi o hasło sudo)? [T/n] " answer
        case "${answer,,}" in
            n|nie) echo "   pominięto — bez nich wideo lub dźwięk mogą nie działać" ;;
            *) sudo pacman -S --needed "${missing[@]}" ;;
        esac
    fi
else
    echo "   to nie jest Arch: zainstaluj sam odpowiedniki: ${PACKAGES[*]}"
fi

say "Kopiowanie przeglądarki do $APP"
rm -rf "$APP.new"
mkdir -p "$APP.new"
cp -a "$HERE/lumiweb" "$HERE/lumiweb-bin" "$HERE/lib" "$HERE/VERSION" "$HERE/uninstall.sh" "$APP.new/"
[ -d "$HERE/share" ] && cp -a "$HERE/share" "$APP.new/"
rm -rf "$APP"
mv "$APP.new" "$APP"

say "Polecenie, skrót w menu i ikona"
mkdir -p "$BIN" "$APPS" "$ICONS"
ln -sfn "$APP/lumiweb" "$BIN/lumiweb"
sed "s|^Exec=lumiweb|Exec=$BIN/lumiweb|" "$HERE/lumiweb.desktop" > "$APPS/lumiweb.desktop"
cp "$HERE/lumiweb.svg" "$ICONS/lumiweb.svg"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$APPS" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$HOME/.local/share/icons/hicolor" 2>/dev/null || true

say "Gotowe: LumiWeb $(cat "$APP/VERSION" | head -n1)"
echo "   Uruchom z menu aplikacji albo poleceniem: lumiweb"
case ":$PATH:" in
    *":$BIN:"*) ;;
    *) echo "   Uwaga: $BIN nie jest w PATH — dopisz do ~/.bashrc:  export PATH=\"\$HOME/.local/bin:\$PATH\"" ;;
esac
echo "   Odinstalowanie: ~/.local/share/lumiweb/app/uninstall.sh"
