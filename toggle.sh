#!/usr/bin/env bash
# Toggle script for the Local AI Studio popup window: show, hide or start it in a terminal window.
set -u

title='Local AI Studio'
export PATH="$HOME/.local/bin:$PATH"

LAS_CFG_TERMINAL=''
if command -v ai-hub >/dev/null 2>&1 && ai-hub --help 2>/dev/null | grep -q 'config-env'; then
    _las_cfg=$(ai-hub config-env 2>/dev/null || true)
    [ -n "$_las_cfg" ] && eval "$_las_cfg"
    unset _las_cfg
fi

bin=$(command -v local-ai-studio 2>/dev/null || printf '%s\n' "$HOME/.local/bin/local-ai-studio")
if [ ! -x "$bin" ]; then
    printf 'local-ai-studio binary not found on PATH or in ~/.local/bin.\n' >&2
    exit 1
fi

has_x11_tools=0
if [ -n "${DISPLAY:-}" ] && command -v wmctrl >/dev/null 2>&1 && command -v xdotool >/dev/null 2>&1; then
    has_x11_tools=1
fi

find_window() {
    wmctrl -l | awk -v t="$title" '{ id = $1; $1 = $2 = $3 = ""; sub(/^ +/, ""); if ($0 == t) { print id; exit } }'
}

state="${XDG_STATE_HOME:-$HOME/.local/state}/local-ai-studio"
mkdir -p "$state"
runtime="${XDG_RUNTIME_DIR:-$state}"
# A second press while the window opens must not start another one.
if command -v flock >/dev/null 2>&1; then
    exec 9>"$runtime/local-ai-studio-toggle.lock"
    flock -n 9 || exit 0
fi

# Without the lock, or the open window would keep it.
launch() { setsid -f "$@" 9>&-; }

remember() {
    local win=$1
    printf '%s\n' "$win" >"$state/target-window"
    if command -v import >/dev/null 2>&1; then
        import -window "$win" "$runtime/local-ai-studio-screen.ppm" 2>/dev/null
    fi
    {
        xdotool getwindowname "$win" 2>/dev/null
        if command -v xprop >/dev/null 2>&1; then
            xprop -id "$win" WM_CLASS 2>/dev/null | sed 's/.*, "\(.*\)"/\1/'
        fi
    } >"$runtime/local-ai-studio-screen.txt"
}

active=''
if [ "$has_x11_tools" -eq 1 ]; then
    active=$(xdotool getactivewindow 2>/dev/null || true)
    id=$(find_window)
    if [ -n "$id" ]; then
        if [ -n "$active" ] && [ "$active" = "$((id))" ]; then
            xdotool windowminimize "$((id))"
        else
            [ -n "$active" ] && remember "$active"
            wmctrl -ia "$id"
        fi
        exit 0
    fi
    [ -n "$active" ] && remember "$active"
fi

geometry=104x34
size_file="$state/popup-size"
mx=0
my=0
mw=0
mh=0
fw=''
fh=''
if [ "$has_x11_tools" -eq 1 ]; then
    X=0
    Y=0
    eval "$(xdotool getmouselocation --shell 2>/dev/null || true)"
    if command -v xrandr >/dev/null 2>&1; then
        read -r mx my mw mh < <(xrandr --listactivemonitors 2>/dev/null | awk -v x="$X" -v y="$Y" 'NR > 1 {
            split($3, g, /[\/x+]/)
            if (x >= g[5] && x < g[5] + g[1] && y >= g[6] && y < g[6] + g[3]) { print g[5], g[6], g[1], g[3]; exit }
        }')
    fi
    if [ "${mw:-0}" -le 0 ] || [ "${mh:-0}" -le 0 ]; then
        read -r mw mh < <(xdotool getdisplaygeometry 2>/dev/null || printf '1920 1080\n')
        mx=0
        my=0
    fi
    if read -r fw fh 2>/dev/null <"$size_file" && [ -n "$fw" ] && [ -n "$fh" ]; then
        geometry+="+$((mx + (mw - fw) / 2))+$((my + (mh - fh) / 2))"
    fi
fi

terminal_cmd="${LAS_TERMINAL:-$LAS_CFG_TERMINAL}"
if [ -n "$terminal_cmd" ]; then
    LAS_TITLE="$title" LAS_GEOMETRY="$geometry" LAS_BIN="$bin" launch bash -c "$terminal_cmd"
elif command -v xfce4-terminal >/dev/null 2>&1; then
    launch xfce4-terminal --disable-server --title="$title" --hide-menubar --hide-toolbar --hide-scrollbar \
        --geometry="$geometry" -x "$bin"
elif command -v alacritty >/dev/null 2>&1; then
    launch alacritty --title "$title" -e "$bin"
elif command -v kitty >/dev/null 2>&1; then
    launch kitty --title "$title" "$bin"
elif command -v foot >/dev/null 2>&1; then
    launch foot --title "$title" "$bin"
elif command -v wezterm >/dev/null 2>&1; then
    launch wezterm start -- "$bin"
elif command -v gnome-terminal >/dev/null 2>&1; then
    launch gnome-terminal --title="$title" -- "$bin"
elif command -v konsole >/dev/null 2>&1; then
    launch konsole --title "$title" -e "$bin"
elif command -v xterm >/dev/null 2>&1; then
    launch xterm -T "$title" -geometry "$geometry" -e "$bin"
elif command -v x-terminal-emulator >/dev/null 2>&1; then
    launch x-terminal-emulator -e "$bin"
else
    printf 'No supported terminal emulator found. Set LAS_TERMINAL or config.json "terminal".\n' >&2
    exit 1
fi

[ "$has_x11_tools" -eq 1 ] || exit 0

id=''
for _ in $(seq 40); do
    id=$(find_window)
    [ -n "$id" ] && break
    sleep 0.05
done
[ -n "$id" ] || exit 0

read -r width height < <(xdotool getwindowgeometry --shell "$((id))" | awk -F= '$1 == "WIDTH" || $1 == "HEIGHT" { printf "%s ", $2 }')
left=0
right=0
top=0
bottom=0
if command -v xprop >/dev/null 2>&1; then
    read -r left right top bottom < <(xprop -id "$id" _NET_FRAME_EXTENTS 2>/dev/null | awk -F' = ' 'NF == 2 { gsub(/,/, "", $2); print $2 }')
fi
size="$((width + ${left:-0} + ${right:-0})) $((height + ${top:-0} + ${bottom:-0}))"
[ "$size" = "${fw:-} ${fh:-}" ] && exit 0
printf '%s\n' "$size" >"$size_file"
read -r fw fh <<<"$size"
xdotool windowmove "$((id))" "$((mx + (mw - fw) / 2))" "$((my + (mh - fh) / 2))"
