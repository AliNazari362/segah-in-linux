#!/usr/bin/env bash
# End-to-end test of the daemon: start it, drive it over its control socket
# and check that the card window really appears and disappears.
# Needs an X server and xdotool:  xvfb-run -a -s "-screen 0 1280x800x32" scripts/smoke-test.sh
set -euo pipefail

bin=${1:-target/release/segah}
tmp=$(mktemp -d)
export HOME=$tmp XDG_CONFIG_HOME=$tmp/config XDG_CACHE_HOME=$tmp/cache
export SEGAH_SOCKET=$tmp/segah.sock SEGAH_NO_TRAY=1

"$bin" >"$tmp/daemon.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; rm -rf "$tmp"' EXIT

visible() { xdotool search --onlyvisible --name '^Segah$' >/dev/null 2>&1; }

expect() { # expect visible|hidden <step>
    for _ in $(seq 50); do
        if visible; then state=visible; else state=hidden; fi
        [[ $state == "$1" ]] && { echo "ok: $2"; return; }
        sleep 0.1
    done
    echo "FAIL: $2 (window is $state)" >&2
    cat "$tmp/daemon.log" >&2
    exit 1
}

for _ in $(seq 50); do [[ -S $SEGAH_SOCKET ]] && break; sleep 0.1; done
sleep 1
expect hidden "starts hidden"
"$bin" --toggle; expect visible "toggle shows"
sleep 0.5
"$bin" --toggle; expect hidden "toggle hides"
"$bin" --show;   expect visible "show"
sleep 0.5
"$bin" --hide;   "$bin" --show; sleep 0.5; expect visible "show during the closing animation"
"$bin" --about;  expect visible "about"
sleep 0.5
"$bin" --hide;   expect hidden "hide"

start=$(date +%s)
"$bin" --exit
wait "$pid"
(($(date +%s) - start < 3)) || { echo "FAIL: exit was slow" >&2; exit 1; }
echo "ok: exit"

# Hover exists only in X11 sessions.
[[ -n ${WAYLAND_DISPLAY:-} ]] && exit 0

away() { xdotool mousemove 900 700; }
away
SEGAH_CLOCK=0,0,200,36 "$bin" >"$tmp/daemon.log" 2>&1 &
pid=$!
for _ in $(seq 50); do [[ -S $SEGAH_SOCKET ]] && "$bin" --hide && break; sleep 0.1; done
sleep 1
"$bin" --toggle; sleep 1; expect visible "toggled card stays with the pointer elsewhere"
"$bin" --toggle; expect hidden "toggle hides it"
xdotool mousemove 100 18; expect visible "hovering the clock opens"
away; expect hidden "leaving closes"
"$bin" --exit
wait "$pid"
