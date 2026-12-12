#!/bin/sh
# Instala o VoxFox só para o seu usuário (não precisa de senha).
set -e
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="$HOME/.local/bin"
APPS="$HOME/.local/share/applications"
ICONS="$HOME/.local/share/icons/hicolor/256x256/apps"
mkdir -p "$BIN" "$APPS" "$ICONS"
cp "$HERE/voxfox" "$BIN/voxfox"
chmod +x "$BIN/voxfox"
"$BIN/voxfox" --icon "$ICONS/voxfox.png" || true
cat > "$APPS/voxfox.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VoxFox
Comment=Ditado por voz gratuito, direto no computador
Exec=$BIN/voxfox
Icon=voxfox
Terminal=false
Categories=Utility;AudioVideo;
StartupWMClass=voxfox
DESKTOP
update-desktop-database "$APPS" 2>/dev/null || true
echo "VoxFox instalado. Procure por \"VoxFox\" no menu de aplicativos."
