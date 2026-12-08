#!/bin/sh
# Install Mojipad for the current user (no root): binary in ~/.local/bin,
# menu entry and icon, registered for text files.
# Uninstall: ./install.sh --uninstall
set -e
cd "$(dirname "$0")"
BIN="$HOME/.local/bin"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/512x512/apps"
if [ "$1" = "--uninstall" ]; then
  rm -f "$BIN/mojipad" "$APPS/mojipad.desktop" "$ICONS/mojipad.png"
  echo "Mojipad removed."
  exit 0
fi
mkdir -p "$BIN" "$APPS" "$ICONS"
install -m 755 mojipad "$BIN/mojipad"
install -m 644 mojipad.png "$ICONS/mojipad.png"
install -m 644 mojipad.desktop "$APPS/mojipad.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$APPS" || true
echo "Installed. Make Mojipad the default for plain text with:"
echo "  xdg-mime default mojipad.desktop text/plain"
