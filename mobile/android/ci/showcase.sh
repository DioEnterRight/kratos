#!/usr/bin/env bash
# Every screen in every state, at default and 150 % text, on a large and a small phone.
# Usage: showcase.sh <debug apk> <out dir>. Shows made-up data (src/debug, Showcase.kt); fails on a crash.
set -u
APK="$1"; OUT="$2"; PKG=app.kratos.mobile
mkdir -p "$OUT"
fail=0
adb uninstall $PKG >/dev/null 2>&1 || true
adb install -r "$APK" || { echo "install failed"; exit 1; }
adb shell settings put global hide_error_dialogs 1
# A quiet status bar: the same time in every picture, a full battery, no icons of other apps. The demo
# mode of the system bar is not used: it is lost whenever the text or screen size changes.
adb root >/dev/null 2>&1; adb wait-for-device
adb shell settings put global auto_time 0
adb shell cmd statusbar send-disable-flag notification-icons
adb shell dumpsys battery unplug; adb shell dumpsys battery set level 100
clock() { adb shell date 010509412027.00 >/dev/null 2>&1 || true; }
clock
adb logcat -c

MAIN="idle listening thinking speaking working stopped offline link-lost approval long-name long-reply hindi violet permissions unpair viewer"
MORE="idle-pc ringing linking pc-elsewhere approval-chat offline-chat pc-note pc-loading pc-linking speaking-core halted-home approval-home problem quote quote-answer quote-sheet typing pc pc-screen pc-working pc-end pc-halted unpaired settings control-off control-on settings-unpaired appearance settings-end pair pair-again pair-replace"

shoot() { # suffix, states
  local suffix="$1"; shift
  for s in "$@"; do
    clock
    adb shell am start -W -S -n $PKG/.Showcase --es state "$s" >/dev/null
    sleep 1.4
    adb exec-out screencap -p > "$OUT/$s-$suffix.png"
    if [ -z "$(adb shell pidof $PKG | tr -d '\r')" ]; then echo "process died at $s-$suffix"; fail=1; fi
  done
}
shoot large-100 $MAIN $MORE
adb shell settings put system font_scale 1.5
shoot large-150 $MAIN
# a small phone: 360 x 640 dp
adb shell wm size 1080x1920; adb shell wm density 480
shoot small-150 $MAIN $MORE
adb shell settings put system font_scale 1.0
shoot small-100 $MAIN
adb shell wm size 1920x1080
shoot landscape-100 idle pc-elsewhere listening long-reply approval-home halted-home pc-working viewer settings
adb shell wm size reset; adb shell wm density reset

adb logcat -d > "$OUT/logcat.txt"
if grep -A1 "FATAL EXCEPTION" "$OUT/logcat.txt" | grep -q "Process: $PKG,"; then echo "the app crashed"; grep -A20 "FATAL EXCEPTION" "$OUT/logcat.txt" | head -60; fail=1; fi
ls "$OUT" | wc -l
exit $fail
