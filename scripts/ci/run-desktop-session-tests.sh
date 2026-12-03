#!/usr/bin/env bash
# Tier 3 (desktop-session) runner: creates an isolated headless GNOME Wayland
# session (private D-Bus + XDG_RUNTIME_DIR, PipeWire, WirePlumber, mutter with a
# virtual monitor, AT-SPI bus, xdg-desktop-portal + GNOME backend) and runs the
# tier-desktop-session tests inside it without touching any host desktop session.
#
# usage: scripts/ci/run-desktop-session-tests.sh [extra cargo test args...]
set -euo pipefail

blocked() {
    echo "BLOCKED/NOT EXECUTED: $*" >&2
    exit 78
}

cleanup_outer() {
    local rc=$?
    trap - EXIT INT TERM
    if [[ -n "${KONNEXT_SESSION_ROOT:-}" ]]; then
        fusermount3 -u -z "$KONNEXT_SESSION_ROOT/run/doc" 2>/dev/null ||
            fusermount -u -z "$KONNEXT_SESSION_ROOT/run/doc" 2>/dev/null || true
        rm -rf "$KONNEXT_SESSION_ROOT" 2>/dev/null || true
    fi
    exit "$rc"
}

if [[ "${KONNEXT_SESSION_INNER:-}" != 1 ]]; then
    for bin in dbus-run-session dbus-daemon busctl pipewire pipewire-pulse pw-cli pactl wireplumber mutter python3 cargo; do
        command -v "$bin" >/dev/null || blocked "$bin not installed"
    done
    if ! command -v Xwayland >/dev/null 2>&1 && ! command -v Xvfb >/dev/null 2>&1; then
        blocked "neither Xwayland nor Xvfb installed (apt: xwayland or xvfb)"
    fi
    python3 -c 'import gi; gi.require_version("Atspi", "2.0")' 2>/dev/null ||
        blocked "python3 Atspi bindings missing (apt: gir1.2-atspi-2.0 python3-gi; pacman: at-spi2-core python-gobject)"

    root="$(mktemp -d "${TMPDIR:-/tmp}/konnext-session.XXXXXX")"
    chmod 700 "$root"
    export KONNEXT_SESSION_ROOT="$root"
    trap cleanup_outer EXIT INT TERM
    export XDG_RUNTIME_DIR="$root/run" XDG_CONFIG_HOME="$root/config" \
        XDG_DATA_HOME="$root/data" XDG_STATE_HOME="$root/state" XDG_CACHE_HOME="$root/cache"
    mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME"
    mkdir -p "$XDG_CONFIG_HOME/pipewire/pipewire.conf.d" "$XDG_CONFIG_HOME/alsa"

    cat >"$XDG_CONFIG_HOME/pipewire/pipewire.conf.d/10-konnext-virtual-audio.conf" <<'PWEOF'
context.objects = [
    { factory = adapter
      args = {
          factory.name     = support.null-audio-sink
          node.name        = "konnext-virtual-sink"
          node.description = "Konnext Virtual Output"
          media.class      = "Audio/Sink"
          object.linger    = true
          audio.position   = [ FL FR ]
      }
    }
    { factory = adapter
      args = {
          factory.name     = support.null-audio-sink
          node.name        = "konnext-virtual-source"
          node.description = "Konnext Virtual Input"
          media.class      = "Audio/Source/Virtual"
          object.linger    = true
          audio.position   = [ FL FR ]
      }
    }
]
PWEOF

    cat >"$XDG_CONFIG_HOME/alsa/asoundrc" <<'ALSAEOF'
pcm.!default {
    type pipewire
    playback_node "-1"
    capture_node  "-1"
    hint {
        show on
        description "Konnext Isolated PipeWire Default Audio"
    }
}
ctl.!default {
    type pipewire
}
ALSAEOF

    unset DISPLAY WAYLAND_DISPLAY XAUTHORITY GNOME_SETUP_DISPLAY EGL_PLATFORM \
        XDG_SESSION_ID XDG_SEAT AT_SPI_BUS_ADDRESS PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR \
        PULSE_SERVER PULSE_RUNTIME_PATH DBUS_SESSION_BUS_ADDRESS SESSION_MANAGER
    export XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_TYPE=wayland XDG_SESSION_DESKTOP=gnome
    export GSETTINGS_BACKEND=keyfile GDK_BACKEND=wayland GTK_A11Y=atspi GSK_RENDERER=cairo
    export ATSPI_DBUS_IMPLEMENTATION=dbus-daemon
    if [[ ! -w /dev/dri/renderD128 ]]; then
        export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe
    fi
    export WAYLAND_DISPLAY=konnext-wayland-0

    KONNEXT_SESSION_INNER=1 dbus-run-session -- "$0" "$@"
    exit $?
fi

root="$KONNEXT_SESSION_ROOT"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

pids=()
cleanup() {
    local rc=$?
    trap - EXIT INT TERM
    for ((i = ${#pids[@]} - 1; i >= 0; i--)); do kill "${pids[i]}" 2>/dev/null || true; done
    sleep 1
    for pid in "${pids[@]}"; do kill -9 "$pid" 2>/dev/null || true; done
    if ((rc != 0)); then
        for log in "$root"/*.log; do
            [[ -f "$log" ]] && { echo "--- $(basename "$log") (tail) ---" >&2; tail -n 30 "$log" >&2; }
        done
    fi
    exit "$rc"
}
trap cleanup EXIT INT TERM

start() {
    local name="$1"
    shift
    "$@" >"$root/$name.log" 2>&1 &
    pids+=("$!")
}

wait_for() {
    local what="$1" limit="$2"
    shift 2
    for ((n = 0; n < limit * 4; n++)); do
        "$@" >/dev/null 2>&1 && return 0
        sleep 0.25
    done
    blocked "$what did not become ready within ${limit}s"
}

owned() { busctl --user status "$1"; }

find_libexec() {
    local bin="$1"
    for dir in /usr/libexec /usr/lib /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu; do
        if [[ -x "$dir/$bin" ]]; then
            printf '%s\n' "$dir/$bin"
            return 0
        fi
    done
    command -v "$bin" 2>/dev/null || return 1
}

a11y_launcher="$(find_libexec at-spi-bus-launcher)" || blocked "at-spi-bus-launcher not installed"
xdp_main="$(find_libexec xdg-desktop-portal)" || blocked "xdg-desktop-portal not installed"
xdp_gnome="$(find_libexec xdg-desktop-portal-gnome)" || blocked "xdg-desktop-portal-gnome not installed"
xdp_gtk="$(find_libexec xdg-desktop-portal-gtk || true)"

start pipewire pipewire
wait_for "PipeWire socket" 30 test -S "$XDG_RUNTIME_DIR/pipewire-0"
start wireplumber wireplumber
start pipewire-pulse pipewire-pulse
wait_for "PipeWire-Pulse socket" 30 test -S "$XDG_RUNTIME_DIR/pulse/native"
wait_for "konnext-virtual-sink in PipeWire" 20 bash -c 'pactl list short sinks | grep -q konnext-virtual-sink'
wait_for "konnext-virtual-source in PipeWire" 20 bash -c 'pactl list short sources | grep -q konnext-virtual-source'
pactl set-default-sink konnext-virtual-sink || blocked "failed to set konnext-virtual-sink as default sink"
pactl set-default-source konnext-virtual-source || blocked "failed to set konnext-virtual-source as default source"

start atspi "$a11y_launcher" --launch-immediately
wait_for "org.a11y.Bus on the session bus" 20 owned org.a11y.Bus
busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true || true

start mutter mutter --headless --wayland --no-x11 --wayland-display "$WAYLAND_DISPLAY" \
    --virtual-monitor 1920x1080
wait_for "mutter Wayland socket" 60 test -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
wait_for "org.gnome.Mutter.DisplayConfig on the session bus" 30 owned org.gnome.Mutter.DisplayConfig
wait_for "org.gnome.Mutter.InputCapture on the session bus" 30 owned org.gnome.Mutter.InputCapture
wait_for "org.gnome.Mutter.ScreenCast on the session bus" 30 owned org.gnome.Mutter.ScreenCast
wait_for "org.gnome.Mutter.RemoteDesktop on the session bus" 30 owned org.gnome.Mutter.RemoteDesktop

if command -v dbus-update-activation-environment >/dev/null 2>&1; then
    dbus-update-activation-environment --all >/dev/null 2>&1 || true
fi

if [[ -n "$xdp_gtk" ]]; then
    start xdp-gtk "$xdp_gtk" --replace
    wait_for "org.freedesktop.impl.portal.desktop.gtk on the session bus" 20 owned org.freedesktop.impl.portal.desktop.gtk
fi
start xdp-gnome "$xdp_gnome" --replace
wait_for "org.freedesktop.impl.portal.desktop.gnome on the session bus" 30 owned org.freedesktop.impl.portal.desktop.gnome
start xdp "$xdp_main" --replace
wait_for "org.freedesktop.portal.Desktop on the session bus" 30 owned org.freedesktop.portal.Desktop

start consent python3 "$here/answer-portal-consent.py"
sleep 0.5

# Start an isolated X11 + RandR 1.5 server AFTER mutter + portals are up so
# mutter/xdp-gnome remain pure Wayland (DISPLAY stays unset for session daemons
# and is passed only to cargo test).
x11_display_file="$root/x11.display"
start_x11() {
    "$@" >"$root/x11.log" 2>&1 3>"$x11_display_file" &
    pids+=("$!")
}
if command -v Xwayland >/dev/null 2>&1; then
    start_x11 Xwayland -geometry 1920x1080 -noreset -displayfd 3
else
    start_x11 Xvfb -screen 0 1920x1080x24 -nolisten tcp -noreset -displayfd 3
fi
wait_for "isolated X11 server (-displayfd)" 30 test -s "$x11_display_file"
x11_num="$(tr -d '[:space:]' <"$x11_display_file")"
[[ "$x11_num" =~ ^[0-9]+$ ]] || blocked "invalid X11 display number '$x11_num'"
wait_for "X11 socket /tmp/.X11-unix/X$x11_num" 15 test -S "/tmp/.X11-unix/X$x11_num"
python3 -c 'import socket, sys; s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1]); s.close()' \
    "/tmp/.X11-unix/X$x11_num" || blocked "X11 socket /tmp/.X11-unix/X$x11_num refused connection"

echo "== session ready: $WAYLAND_DISPLAY + DISPLAY=:$x11_num in $XDG_RUNTIME_DIR =="
if (($# > 0)); then
    DISPLAY=":$x11_num" cargo test --features konnext-platform/tier-desktop-session "$@"
else
    DISPLAY=":$x11_num" cargo test --workspace --features konnext-platform/tier-desktop-session
fi
