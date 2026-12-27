#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# User-level Linux installer/uninstaller for Secopy (no sudo required).

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
APP_ID="io.github.abusyafii.secopy"

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
APP_DIR="$DATA_HOME/applications"
ICON_BASE="$DATA_HOME/icons/hicolor"
AUTOSTART_DIR="$CONFIG_HOME/autostart"

INSTALL_AUTOSTART=1
SKIP_BUILD=0
UNINSTALL=0

usage() {
    cat <<EOF
Usage: ./install.sh [OPTIONS]

Builds (release) and installs Secopy for the current user (no sudo required):
  - Binary:    $BIN_DIR/secopy
  - Icons:     $ICON_BASE/{scalable,24x24,32x32,64x64,128x128,256x256}/apps/secopy.*
  - Launcher:  $APP_DIR/$APP_ID.desktop
  - Autostart: $AUTOSTART_DIR/$APP_ID.desktop (starts hidden in system tray)

Options:
  --no-autostart   Skip installing the login autostart entry
  --skip-build     Install existing target/release/secopy without rebuilding
  --uninstall      Remove installed binary, icons, launcher, and autostart entry
  -h, --help       Show this help message

Environment:
  PREFIX           Installation prefix (default: \$HOME/.local)
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-autostart)
            INSTALL_AUTOSTART=0
            shift
            ;;
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --uninstall)
            UNINSTALL=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            echo >&2
            usage >&2
            exit 1
            ;;
    esac
done

refresh_desktop_caches() {
    if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "$APP_DIR" ]]; then
        update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -d "$ICON_BASE" ]]; then
        gtk-update-icon-cache -f -t "$ICON_BASE" >/dev/null 2>&1 || true
    fi
}

if [[ "$UNINSTALL" -eq 1 ]]; then
    echo "Removing Secopy desktop installation..."
    rm -f "$BIN_DIR/secopy"
    rm -f "$APP_DIR/$APP_ID.desktop"
    rm -f "$AUTOSTART_DIR/$APP_ID.desktop"
    rm -f "$ICON_BASE/scalable/apps/secopy.svg"
    for size in 24 32 64 128 256; do
        rm -f "$ICON_BASE/${size}x${size}/apps/secopy.png"
    done
    refresh_desktop_caches
    echo "Secopy uninstalled."
    echo "Note: your clipboard history and config remain untouched in:"
    echo "  - $DATA_HOME/secopy"
    echo "  - $CONFIG_HOME/secopy"
    exit 0
fi

BINARY_PATH="$SCRIPT_DIR/target/release/secopy"

if [[ "$SKIP_BUILD" -eq 0 ]]; then
    if ! command -v cargo >/dev/null 2>&1; then
        echo "Error: cargo not found. Install Rust 1.86+ from https://rustup.rs" >&2
        exit 1
    fi
    echo "Building Secopy (release)..."
    cargo build --release --manifest-path "$SCRIPT_DIR/Cargo.toml" -p secopy-app
elif [[ ! -x "$BINARY_PATH" ]]; then
    echo "Error: --skip-build specified, but $BINARY_PATH does not exist." >&2
    echo "Run 'cargo build --release -p secopy-app' first or omit --skip-build." >&2
    exit 1
fi

echo "Installing Secopy into $PREFIX..."
mkdir -p "$BIN_DIR" "$APP_DIR" \
    "$ICON_BASE/scalable/apps" \
    "$ICON_BASE/24x24/apps" \
    "$ICON_BASE/32x32/apps" \
    "$ICON_BASE/64x64/apps" \
    "$ICON_BASE/128x128/apps" \
    "$ICON_BASE/256x256/apps"

install -Dm755 "$BINARY_PATH" "$BIN_DIR/secopy"

install -Dm644 "$SCRIPT_DIR/assets/icons/secopy.svg" "$ICON_BASE/scalable/apps/secopy.svg"
for size in 24 32 64 128 256; do
    install -Dm644 \
        "$SCRIPT_DIR/assets/icons/secopy-${size}.png" \
        "$ICON_BASE/${size}x${size}/apps/secopy.png"
done

sed "s|^Exec=secopy$|Exec=$BIN_DIR/secopy|" \
    "$SCRIPT_DIR/assets/$APP_ID.desktop" \
    > "$APP_DIR/$APP_ID.desktop"
chmod 644 "$APP_DIR/$APP_ID.desktop"

if [[ "$INSTALL_AUTOSTART" -eq 1 ]]; then
    mkdir -p "$AUTOSTART_DIR"
    {
        sed "s|^Exec=secopy$|Exec=$BIN_DIR/secopy --start-hidden|" \
            "$SCRIPT_DIR/assets/$APP_ID.desktop"
        echo "X-GNOME-Autostart-enabled=true"
    } > "$AUTOSTART_DIR/$APP_ID.desktop"
    chmod 644 "$AUTOSTART_DIR/$APP_ID.desktop"
fi

refresh_desktop_caches

echo
echo "Secopy installed successfully:"
echo "  Binary:    $BIN_DIR/secopy"
echo "  Launcher:  $APP_DIR/$APP_ID.desktop"
if [[ "$INSTALL_AUTOSTART" -eq 1 ]]; then
    echo "  Autostart: $AUTOSTART_DIR/$APP_ID.desktop"
fi

case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
        echo
        echo "Warning: $BIN_DIR is not in your PATH."
        echo "Add this line to your shell profile (~/.bashrc or ~/.zshrc):"
        echo "  export PATH=\"$BIN_DIR:\$PATH\""
        ;;
esac
