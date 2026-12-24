#!/usr/bin/env bash
# Emulator smoke: install the release APK, walk every screen and state, fail on a crash, keep screenshots.
# With a link server binary as third argument it also pairs the emulator with it and uses the PC screen.
set -u
APK="$1"; OUT="$2"; LINK_SERVER="${3:-}"; PKG=app.kratos.mobile
PORT=47815
mkdir -p "$OUT"
fail=0
adb install -r "$APK" || { echo "install failed"; exit 1; }
adb shell pm grant $PKG android.permission.POST_NOTIFICATIONS || true
adb shell pm grant $PKG android.permission.RECORD_AUDIO || true
# The emulator's own launcher sometimes hangs, and its dialog would cover every screen. A crash or a
# hang of this app is still caught below, from the log.
adb shell settings put global hide_error_dialogs 1
adb shell am force-stop com.google.android.apps.nexuslauncher
adb logcat -c

shot() { # name [seconds to settle]
  sleep "${2:-3}"
  adb exec-out screencap -p > "$OUT/$1.png"
  if [ -z "$(adb shell pidof $PKG | tr -d '\r')" ]; then echo "process died at $1"; fail=1; fi
}
hidden() { # the window is secure, so Android gives no picture of it, or a black one
  adb exec-out screencap > "$OUT/raw" 2>/dev/null
  python3 -c '
import struct, sys
raw = open(sys.argv[1], "rb").read()
if len(raw) < 16: sys.exit(0)
w, h = struct.unpack("<II", raw[:8])
px = raw[len(raw) - w * h * 4:]
# the middle of the page, without the bars of the system
page = px[h // 5 * w * 4 : h * 4 // 5 * w * 4]
sys.exit(1 if any(page[0::4]) or any(page[1::4]) or any(page[2::4]) else 0)
' "$OUT/raw"
  local r=$?; rm -f "$OUT/raw"; return $r
}
secret() { hidden || { echo "the PC screen can be captured at $1"; fail=1; }; }
screen() { # home|pc|settings
  adb shell am force-stop $PKG
  adb shell am start -W -n $PKG/.MainActivity --es kratos.screen "$1" >/dev/null
  sleep 4
}
tap() { # first node whose text or content description is exactly $1
  adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1
  adb shell cat /sdcard/ui.xml > "$OUT/ui.xml"
  local xy
  xy=$(python3 -c '
import re, sys
from xml.etree import ElementTree as ET
for n in ET.parse(sys.argv[1]).iter("node"):
    if sys.argv[2] in (n.get("text"), n.get("content-desc")):
        x1, y1, x2, y2 = map(int, re.findall(r"\d+", n.get("bounds")))
        print((x1 + x2) // 2, (y1 + y2) // 2)
        break
' "$OUT/ui.xml" "$1")
  if [ -z "$xy" ]; then echo "not found on screen: $1"; fail=1; return 1; fi
  adb shell input tap $xy
}
scroll_down() { adb shell input swipe 500 1800 500 500 300; adb shell input swipe 500 1800 500 500 300; }

# 1. first run: no key, no PC. The states themselves are shot by showcase.sh; this walks the real app.
screen home; shot home
tap "Battery"; shot home-reply
tap "New chat"; shot home-new-chat
tap "Ask anything"; shot home-keyboard
adb shell input text "volume%s40"; tap "Send"; shot home-typed-reply
screen pc; shot pc
screen settings; shot settings
scroll_down; shot settings-end

# 2. text from another app is quoted, not run: with no PC and no key the app says what would help
screen home
adb shell "am start -W -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'torch on' -n $PKG/.MainActivity" >/dev/null
shot shared
tap "Send"; shot shared-answer
adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1; adb shell cat /sdcard/ui.xml > "$OUT/ui.xml"
grep -q "To talk about shared text" "$OUT/ui.xml" || { echo "shared text was not treated as a quote"; fail=1; }

# 3. pairing and the linked PC
if [ -n "$LINK_SERVER" ] && [ -x "$LINK_SERVER" ]; then
  "$LINK_SERVER" --port $PORT --seconds 900 --host 10.0.2.2 > "$OUT/link-server.log" 2>&1 &
  server=$!
  link=""
  for _ in $(seq 1 30); do link=$(grep -m1 -o 'kratos://pair?[^ ]*' "$OUT/link-server.log" || true); [ -n "$link" ] && break; sleep 1; done
  if [ -z "$link" ]; then echo "link server printed no link"; fail=1; else
    screen home
    adb shell "am start -W -a android.intent.action.VIEW -d '$link' -n $PKG/.MainActivity" >/dev/null
    shot pair-confirm
    scroll_down; sleep 1
    tap "Pair"; shot pc-linked 8
    if hidden; then echo "the check for a hidden page does not see an open one"; fail=1; fi
    # from here on the window is secure: these two shots must come out empty or black
    tap "Show the PC screen"; shot pc-screen-preview 5; secret pc-screen-preview
    tap "Open the PC screen full size"; shot pc-screen-full 3; secret pc-screen-full
    adb shell input keyevent KEYCODE_BACK
    screen home; shot home-linked 6
    screen pc; sleep 4; tap "Ask your PC anything"; adb shell input text "open%schrome"; tap "Send to your PC"; shot pc-reply 6
    screen settings; shot settings-linked
  fi
  kill $server 2>/dev/null || true
else
  echo "no link server: pairing is not walked"
  screen home
  adb shell "am start -W -a android.intent.action.VIEW -d 'kratos://pair?v=1&i=p-0123456789abcdef&k=gYKDhIWGh4iJiouMjY6PkJGSk5SVlpeYmZqbnJ2en6A&h=192.168.1.20&n=My%20PC' -n $PKG/.MainActivity" >/dev/null
  shot pair-confirm
fi

adb logcat -d > "$OUT/logcat.txt"
# only this app's crashes count: the emulator's own services crash now and then
if grep -A1 "FATAL EXCEPTION" "$OUT/logcat.txt" | grep -q "Process: $PKG,"; then echo "the app crashed"; grep -A20 "FATAL EXCEPTION" "$OUT/logcat.txt" | head -60; fail=1; fi
if grep -q "ANR in $PKG" "$OUT/logcat.txt"; then echo "the app stopped responding"; grep -A20 "ANR in $PKG" "$OUT/logcat.txt" | head -40; fail=1; fi
rm -f "$OUT/ui.xml"
ls -l "$OUT"
exit $fail
