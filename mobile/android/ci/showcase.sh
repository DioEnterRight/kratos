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
# a clean status bar: fixed time, full signal and battery, no notifications
adb shell settings put global sysui_demo_allowed 1
demo() { adb shell am broadcast -a com.android.systemui.demo "$@" >/dev/null; }
demo -e command enter; demo -e command clock -e hhmm 0941; demo -e command notifications -e visible false
demo -e command battery -e level 100 -e plugged false; demo -e command network -e wifi show -e level 4 -e mobile hide
adb logcat -c

MAIN="idle listening thinking speaking working stopped offline link-lost approval long-name long-reply hindi violet permissions unpair viewer"
MORE="speaking-core approval-home problem quote quote-answer quote-sheet typing pc pc-screen pc-working pc-end pc-halted unpaired settings settings-unpaired appearance settings-end pair pair-again pair-replace"

shoot() { # suffix, states
  local suffix="$1"; shift
  for s in "$@"; do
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
shoot landscape-100 idle long-reply pc
adb shell wm size reset; adb shell wm density reset
demo -e command exit

adb logcat -d > "$OUT/logcat.txt"
if grep -A1 "FATAL EXCEPTION" "$OUT/logcat.txt" | grep -q "Process: $PKG,"; then echo "the app crashed"; grep -A20 "FATAL EXCEPTION" "$OUT/logcat.txt" | head -60; fail=1; fi
ls "$OUT" | wc -l
exit $fail
