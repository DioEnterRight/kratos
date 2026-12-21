#!/usr/bin/env bash
# Emulator smoke: install the release APK, open each screen, fail on a crash, keep screenshots.
set -u
APK="$1"; OUT="$2"; PKG=app.kratos.mobile
mkdir -p "$OUT"
adb install -r "$APK" || { echo "install failed"; exit 1; }
adb shell pm grant $PKG android.permission.POST_NOTIFICATIONS || true
adb shell pm grant $PKG android.permission.RECORD_AUDIO || true
adb logcat -c
fail=0
for s in home pc settings; do
  adb shell am force-stop $PKG
  adb shell am start -W -n $PKG/.MainActivity --es kratos.screen $s >/dev/null
  sleep 6
  adb exec-out screencap -p > "$OUT/$s.png"
  if [ -z "$(adb shell pidof $PKG | tr -d '\r')" ]; then echo "process died on $s"; fail=1; fi
done
adb logcat -d > "$OUT/logcat.txt"
if grep -q "FATAL EXCEPTION" "$OUT/logcat.txt"; then echo "FATAL EXCEPTION in logcat"; grep -A12 "FATAL EXCEPTION" "$OUT/logcat.txt" | head -40; fail=1; fi
ls -l "$OUT"
exit $fail
