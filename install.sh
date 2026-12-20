#!/usr/bin/env bash
# Build and install Local AI Studio, ai-hub, and helper scripts into ${PREFIX:-$HOME/.local}/bin.
set -euo pipefail
cd "$(dirname "$0")"

prefix="${PREFIX:-$HOME/.local}"
bind_shortcut=1
shortcut="${LAS_SHORTCUT:-<Super>r}"

while [ $# -gt 0 ]; do
    case $1 in
        --prefix)
            prefix=${2:?--prefix requires a path}
            shift 2
            ;;
        --no-bind)
            bind_shortcut=0
            shift
            ;;
        -h | --help)
            printf 'Usage: ./install.sh [--prefix DIR] [--no-bind]\n'
            printf 'Env: PREFIX (default ~/.local), LAS_SHORTCUT (default <Super>r, XFCE only)\n'
            exit 0
            ;;
        *)
            printf 'Unknown option: %s\n' "$1" >&2
            exit 2
            ;;
    esac
done

bindir="$prefix/bin"
cargo build --release --locked
mkdir -p "$bindir"
install -Dm755 target/release/local-ai-studio "$bindir/local-ai-studio"
install -Dm755 target/release/ai-hub "$bindir/ai-hub"

# Preserve existing symlinks in bindir when present; otherwise install normally.
install_script() {
    local dst="$bindir/$2"
    if [ -L "$dst" ]; then
        cp "$1" "$dst"
        chmod 755 "$dst"
    else
        install -Dm755 "$1" "$dst"
    fi
}
install_script toggle.sh local-ai-studio-toggle
install_script tray.py local-ai-studio-tray
install_script scripts/ai-cli ai-cli
install_script scripts/app-text app-text

bound=0
if [ "$bind_shortcut" -eq 1 ] && command -v xfconf-query >/dev/null 2>&1; then
    if [[ ${XDG_CURRENT_DESKTOP:-} == *XFCE* ]] || xfconf-query -c xfce4-keyboard-shortcuts -l >/dev/null 2>&1; then
        key="/commands/custom/$shortcut"
        xfconf-query -c xfce4-keyboard-shortcuts -p "$key" -s "$bindir/local-ai-studio-toggle" 2>/dev/null \
            || xfconf-query -c xfce4-keyboard-shortcuts -p "$key" -n -t string -s "$bindir/local-ai-studio-toggle"
        xfconf-query -c xfce4-keyboard-shortcuts -p "$key/startup-notify" -r 2>/dev/null || true
        bound=1
    fi
fi

if [ "$bound" -eq 1 ]; then
    printf 'Installed into %s. %s opens Local AI Studio; ai-hub opens the hub.\n' "$bindir" "$shortcut"
else
    printf 'Installed into %s. Bind a desktop shortcut to %s/local-ai-studio-toggle for the popup.\n' "$bindir" "$bindir"
fi
