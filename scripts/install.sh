#!/usr/bin/env bash
set -euo pipefail

APP_ID="io.github.capdmarshal.TeXIDE"
BIN_NAME="texide"
ICON_SIZES=(512 256 128 64 48)

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

BIN_DIR="${BIN_DIR:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APPLICATIONS_DIR="$DATA_DIR/applications"
ICONS_DIR="$DATA_DIR/icons/hicolor"

MODE="build"
PREBUILT_BIN=""

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Options:
  --prebuilt <path>   Install a prebuilt texide binary instead of compiling with cargo
  --uninstall         Remove installed texide binary, desktop entry, and hicolor icons
  -h, --help          Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --prebuilt)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "error: --prebuilt requires a path argument" >&2
                exit 2
            fi
            MODE="prebuilt"
            PREBUILT_BIN="$2"
            shift 2
            ;;
        --uninstall)
            MODE="uninstall"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option '$1'" >&2
            usage >&2
            exit 2
            ;;
    esac
done

refresh_desktop_caches() {
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -d "$ICONS_DIR" ]]; then
        gtk-update-icon-cache -f -t "$ICONS_DIR" >/dev/null 2>&1 || true
    fi
    if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "$APPLICATIONS_DIR" ]]; then
        update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true
    fi
}

if [[ "$MODE" == "uninstall" ]]; then
    rm -f "$BIN_DIR/$BIN_NAME"
    rm -f "$APPLICATIONS_DIR/$APP_ID.desktop"
    for size in "${ICON_SIZES[@]}"; do
        rm -f "$ICONS_DIR/${size}x${size}/apps/$APP_ID.png"
    done
    refresh_desktop_caches
    echo "Uninstalled $BIN_NAME and desktop assets."
    exit 0
fi

if [[ "$MODE" == "build" ]]; then
    if ! command -v cargo >/dev/null 2>&1; then
        echo "error: cargo not found in PATH; install Rust or pass --prebuilt <binary>" >&2
        exit 1
    fi
    echo "Building $BIN_NAME (release)..."
    cargo build --release --locked --manifest-path "$REPO_ROOT/Cargo.toml"
    SRC_BIN="$REPO_ROOT/target/release/$BIN_NAME"
else
    SRC_BIN="$PREBUILT_BIN"
fi

if [[ ! -f "$SRC_BIN" ]]; then
    echo "error: binary '$SRC_BIN' does not exist" >&2
    exit 1
fi

install -Dm755 "$SRC_BIN" "$BIN_DIR/$BIN_NAME"
install -Dm644 "$REPO_ROOT/assets/$APP_ID.desktop" "$APPLICATIONS_DIR/$APP_ID.desktop"

for size in "${ICON_SIZES[@]}"; do
    install -Dm644 \
        "$REPO_ROOT/assets/icons/hicolor/${size}x${size}/apps/$APP_ID.png" \
        "$ICONS_DIR/${size}x${size}/apps/$APP_ID.png"
done

refresh_desktop_caches

echo "Installed $BIN_NAME -> $BIN_DIR/$BIN_NAME"
echo "Installed desktop entry -> $APPLICATIONS_DIR/$APP_ID.desktop"
echo "Installed hicolor icons (${ICON_SIZES[*]}) -> $ICONS_DIR"

case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
        echo "warning: '$BIN_DIR' is not in your PATH; add it to your shell profile." >&2
        ;;
esac
