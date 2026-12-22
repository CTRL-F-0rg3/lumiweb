#!/usr/bin/env bash
# Removes what install.sh put in place. The profile (bookmarks, history, saved
# passwords) stays unless --purge is given.
set -euo pipefail
DATA="$HOME/.local/share/lumiweb"

rm -f "$HOME/.local/share/applications/lumiweb.desktop" \
      "$HOME/.local/share/icons/hicolor/scalable/apps/lumiweb.svg"
# Only our own link, not some other lumiweb command.
link="$HOME/.local/bin/lumiweb"
if [ -L "$link" ] && [ "$(readlink "$link")" = "$DATA/app/lumiweb" ]; then rm -f "$link"; fi
rm -rf "$DATA/app"

if [ "${1:-}" = --purge ]; then
    read -r -p "Usunąć też profil (zakładki, historia, zapisane hasła)? Tego nie da się cofnąć. [t/N] " answer
    case "${answer,,}" in
        t|tak) rm -rf "$DATA/next-profile"; rmdir "$DATA" 2>/dev/null || true; echo "Profil usunięty." ;;
        *) echo "Profil zostawiony w $DATA/next-profile" ;;
    esac
else
    echo "LumiWeb odinstalowany. Profil został w $DATA/next-profile (usuń: uninstall.sh --purge)."
fi
