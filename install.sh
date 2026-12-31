#!/usr/bin/env bash
# Build and install SuperShot for the current user (no root required).
#
#   ./install.sh              build (release) and install
#   ./install.sh --no-build   install the existing target/release/supershot
#   ./install.sh --uninstall  remove the installed binary, icon and desktop file
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${BIN_DIR:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
ICON_ROOT="$DATA_DIR/icons/hicolor"
APP_DIR="$DATA_DIR/applications"
CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/supershot"

uninstall() {
    rm -f "$BIN_DIR/supershot"
    rm -f "$APP_DIR/supershot.desktop"
    rm -f "$ICON_ROOT"/{32x32,48x48,64x64,128x128,256x256,512x512}/apps/supershot.png
    rm -f "$ICON_ROOT"/{1024x1024,scalable}/apps/supershot.png
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$ICON_ROOT" >/dev/null 2>&1 || true
    echo "SuperShot uninstalled. Your config and screenshots were left untouched."
}

if [[ "${1:-}" == "--uninstall" ]]; then
    uninstall
    exit 0
fi

NO_BUILD=0
if [[ "${1:-}" == "--no-build" ]]; then NO_BUILD=1; fi

if [[ "$NO_BUILD" -eq 0 ]]; then
    command -v cargo >/dev/null 2>&1 || { echo "error: cargo is required to build SuperShot" >&2; exit 1; }
    echo "Building SuperShot (release)..."
    (cd "$HERE" && cargo build --release)
fi

BIN="${CARGO_TARGET_DIR:-$HERE/target}/release/supershot"
[[ -x "$BIN" ]] || { echo "error: $BIN not found; run without --no-build" >&2; exit 1; }

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_ROOT"
install -m 0755 "$BIN" "$BIN_DIR/supershot"

for size in 32 48 64 128 256 512; do
    src="$HERE/assets/icons/hicolor/${size}x${size}/apps/supershot.png"
    [[ -f "$src" ]] || continue
    mkdir -p "$ICON_ROOT/${size}x${size}/apps"
    install -m 0644 "$src" "$ICON_ROOT/${size}x${size}/apps/supershot.png"
done
mkdir -p "$ICON_ROOT/1024x1024/apps"
install -m 0644 "$HERE/assets/supershot.png" "$ICON_ROOT/1024x1024/apps/supershot.png"

install -m 0644 "$HERE/supershot.desktop" "$APP_DIR/supershot.desktop"

if [[ ! -f "$CONFIG_DIR/config" ]]; then
    mkdir -p "$CONFIG_DIR"
    install -m 0644 "$HERE/config.example" "$CONFIG_DIR/config"
    echo "Wrote default config to $CONFIG_DIR/config"
fi

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$ICON_ROOT" >/dev/null 2>&1 || true

echo
echo "Installed:"
echo "  $BIN_DIR/supershot"
echo "  $APP_DIR/supershot.desktop"
echo "  $ICON_ROOT/*/apps/supershot.png"
echo

missing=()
for tool in grim wl-copy hyprctl notify-send; do
    command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
if [[ ${#missing[@]} -gt 0 ]]; then
    echo "Missing runtime tools: ${missing[*]}"
    packages="${missing[*]/wl-copy/wl-clipboard}"
    echo "  Install with: omarchy-pkg-add ${packages/notify-send/libnotify}"
    echo
fi

if ! printf '%s' ":$PATH:" | grep -q ":$BIN_DIR:"; then
    echo "Note: $BIN_DIR is not on your PATH. Add it to your shell profile, e.g.:"
    echo "  export PATH=\"\$HOME/.local/bin:\$PATH\""
    echo
fi

if ! command -v tesseract >/dev/null 2>&1; then
    echo "Optional, for Copy text: omarchy-pkg-add tesseract tesseract-data-eng tesseract-data-ara"
    echo
fi

cat <<'EOF'
Try it:
  supershot             drag an area, then use the card (Copy, Save, Annotate, Pin, drag)
  supershot window      click a window
  supershot doctor      check dependencies and configuration

To use the PRINT key, add to ~/.config/hypr/bindings.lua:
  hl.unbind("PRINT")
  o.bind("PRINT", "SuperShot area", "supershot region")

SuperShot is not listed in the app menu. Images offer it under "Open With".
EOF
