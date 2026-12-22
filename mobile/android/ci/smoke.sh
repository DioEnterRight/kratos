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
walk() { # suffix: the three screens, empty state
  screen home; shot "home$1"
  screen pc; shot "pc$1"
  screen settings; shot "settings$1"
  scroll_down; shot "settings-end$1"
}

# 1. first run: no key, no PC
walk ""
screen home; tap "Battery"; shot home-reply
tap "Ask or command"; shot home-keyboard
adb shell input keyevent KEYCODE_BACK

# 2. large text, then large text on a 360 dp wide phone
adb shell settings put system font_scale 1.3
walk "-font13"
adb shell wm density 480
walk "-360dp-font13"
screen home; tap "Battery"; shot home-reply-360dp-font13
adb shell wm density reset
adb shell settings put system font_scale 1.0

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
    tap "Pair"; shot pc-linked 8
    scroll_down; shot pc-linked-end
    adb shell input swipe 500 600 500 1900 200; adb shell input swipe 500 600 500 1900 200; sleep 1
    # from here on the window is secure: these two shots must come out black
    tap "Show the PC screen"; shot pc-screen-preview 5
    tap "Open the PC screen full size"; shot pc-screen-full 3
    adb shell input keyevent KEYCODE_BACK
    screen home; shot home-linked 6
    tap "PC"; tap "Ask your PC"; adb shell input text "open%schrome"; tap "Send"; shot home-pc-reply 6
    screen settings; shot settings-linked
    # the dialog at its longest: replacing a PC, large text, narrow phone
    adb shell settings put system font_scale 1.3; adb shell wm density 480
    screen home
    adb shell "am start -W -a android.intent.action.VIEW -d '$link' -n $PKG/.MainActivity" >/dev/null
    shot pair-replace-360dp-font13
    adb shell input keyevent KEYCODE_BACK
    adb shell wm density reset; adb shell settings put system font_scale 1.0
  fi
  kill $server 2>/dev/null || true
else
  echo "no link server: pairing screens not captured"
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
