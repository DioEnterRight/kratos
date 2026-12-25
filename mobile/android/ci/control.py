#!/usr/bin/env python3
"""The link and KRATOS control on a real Android, with the PC side of this checkout.

Usage: control.py <release apk> <link server binary> <out dir>

Proves what a unit test cannot: the link survives another app in front, a dark screen and doze; the
app opens others from the background once control is on; taps, typing, scrolling and stale numbers work
in Android's own Settings; a locked phone and a switched-off control refuse in plain words.
"""
import atexit
import json
import os
import re
import subprocess
import sys
import threading
import time
from xml.etree import ElementTree as ET

APK, SERVER, OUT = sys.argv[1:4]
PKG = "app.kratos.mobile"
SERVICE = f"{PKG}/{PKG}.control.ControlService"
SETTINGS = "com.android.settings"
os.makedirs(OUT, exist_ok=True)
failed = []
begun = time.time()


def say(line):
    print(f"[{time.time() - begun:6.1f}] {line}", flush=True)


def adb(*args, check=False):
    r = subprocess.run(["adb", *args], capture_output=True, text=True, timeout=120)
    if check and r.returncode:
        sys.exit(f"adb {args}: {r.stdout}{r.stderr}")
    return r.stdout.replace("\r", "")


def sh(command):
    return adb("shell", command)


def check(what, ok, detail=""):
    say(("ok    " if ok else "FAIL  ") + what + (f"  ({detail})" if detail else ""))
    if not ok:
        failed.append(what)
    return ok


def shot(name):
    with open(f"{OUT}/{name}.png", "wb") as f:
        f.write(subprocess.run(["adb", "exec-out", "screencap", "-p"], capture_output=True, timeout=60).stdout)


def middle(node):
    x1, y1, x2, y2 = map(int, re.findall(r"\d+", node.get("bounds")))
    return (x1 + x2) // 2, (y1 + y2) // 2


def press(text, scroll=True, unfold=None):
    """A finger on something by its words. uiautomator pauses KRATOS control for a moment while it looks.

    unfold: the title of a notification. A folded one shows no buttons, so its arrow is pressed first.
    """
    nodes = []
    for _ in range(4):
        sh("uiautomator dump /sdcard/ui.xml >/dev/null 2>&1")
        try:
            nodes = list(ET.fromstring(sh("cat /sdcard/ui.xml")).iter("node"))
        except ET.ParseError:
            nodes = []
        said = [(n.get("text") or n.get("content-desc") or "", n) for n in nodes]
        # the whole name first: "Pair" is the button, "Pair with ..." the title above it
        found = [n for t, n in said if t == text] or [n for t, n in said if t.startswith(text)]
        if found:
            x, y = middle(found[0])
            sh(f"input tap {x} {y}")
            return True
        title = next((middle(n) for t, n in said if t == unfold), None)
        arrows = [middle(n) for t, n in said if t == "Expand"]
        if title and arrows:
            x, y = min(arrows, key=lambda a: abs(a[1] - title[1]))
            say(f"opening the folded notification to reach {text}")
            sh(f"input tap {x} {y}")
        elif scroll:
            sh("input swipe 500 1500 500 900 300")
        time.sleep(1)
    said = [t for t in (n.get("text") or n.get("content-desc") for n in nodes) if t]
    return check(f"found on screen: {text}", False, str(said)[:600])


class Pc:
    """The example link server, its commands and what it says."""

    def __init__(self):
        self.p = subprocess.Popen(
            [SERVER, "--port", "47815", "--seconds", "1500", "--host", "10.0.2.2", "--stdin"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
        )
        # a server that outlives this script would keep the CI step open until its time is up
        atexit.register(self.p.kill)
        self.lines = []
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.p.stdout:
            self.lines.append((time.time(), line.strip()))
            if not line.startswith(("kratos://", "answer ")):
                say("pc: " + line.strip()[:160])

    def wait(self, start, since=0.0, seconds=30.0):
        until = time.time() + seconds
        while time.time() < until:
            for at, line in list(self.lines):
                if at >= since and line.startswith(start):
                    return at, line
            time.sleep(0.05)
        return None

    def ask(self, op, wait_ms=10000, **args):
        since = time.time()
        self.p.stdin.write(json.dumps({"op": op, "args": args, "wait_ms": wait_ms}) + "\n")
        self.p.stdin.flush()
        got = self.wait("answer ", since, 15)
        a = json.loads(got[1][7:]) if got else {"error": "no answer"}
        a["took"] = round(time.time() - since, 2)
        a.setdefault("ok", False)
        a["screen"] = (a.get("data") or {}).get("screen") or {}
        a["why"] = (a.get("data") or {}).get("why", "")
        changed = (a.get("data") or {}).get("changed")
        say(f"pc: {op} ok={a['ok']} why={a['why']} changed={changed} app={a['screen'].get('package')} {a['took']} s {a.get('error', '')}")
        return a


def names(a):
    return [i["text"] for i in a["screen"].get("items", [])]


def item(a, part, role=None):
    return next((i for i in a["screen"].get("items", []) if part.lower() in i["text"].lower() and role in (None, i["role"])), None)


def alive(pc, what, since):
    a = pc.ask("battery")
    lost = [line for at, line in pc.lines if at >= since and line.startswith("offline")]
    check(what, a["ok"] and not lost, f"battery answered in {a['took']} s, {len(lost)} drops, {a.get('error', '')}")


adb("install", "-r", APK, check=True)
sh(f"pm grant {PKG} android.permission.POST_NOTIFICATIONS")
sh("settings put global hide_error_dialogs 1")
sdk = sh("getprop ro.build.version.sdk").strip()
say(f"Android API {sdk}")
adb("logcat", "-c")

pc = Pc()
link = pc.wait("kratos://", seconds=30)
if not link:
    sys.exit("the link server printed no link")
sh(f"am start -W -a android.intent.action.VIEW -d '{link[1]}' -n {PKG}/.MainActivity")
time.sleep(3)
sh("input swipe 500 1800 500 500 300")
time.sleep(1)
press("Pair")
if not check("paired and linked", pc.wait("online", seconds=30) is not None):
    shot("not-paired")
    sys.exit(1)

# ---- what it was like: without the background service, another app in front ends the link
def service_runs():
    return "isForeground=true" in sh(f"dumpsys activity services {PKG}/.svc.LinkService")


# the app is already open, so it is taken to its settings the way a person goes there
press("Settings")
time.sleep(2)
shot("settings")
press("Stay linked in the background")
time.sleep(2)
check("the background service is off for the measuring", not service_runs())
left = time.time()
sh(f"am start -W -n {SETTINGS}/.Settings")
# the PC gives a silent phone 90 s; after 120 s the app hangs up by itself, which would prove nothing
drop = pc.wait("offline", left, 115)
say(f"MEASURED without the service the link {'dropped %.1f s after' % (drop[0] - left) if drop else 'stayed up 115 s with'} another app in front")
back = time.time()
sh(f"am start -W -n {PKG}/.MainActivity")
if drop:
    check("linked again in the app", pc.wait("online", back, 30) is not None)
time.sleep(2)
press("Stay linked in the background")
time.sleep(2)
check("the background service runs", service_runs())

# ---- A. the link stays
since = time.time()
sh(f"am start -W -n {SETTINGS}/.Settings")
time.sleep(60)
alive(pc, "linked after 60 s with another app in front", since)
sh("dumpsys battery unplug; input keyevent KEYCODE_SLEEP")
time.sleep(100)
alive(pc, "linked after 100 s with a dark screen", since)
sh("dumpsys deviceidle force-idle deep")
time.sleep(60)
say("doze: " + sh("dumpsys deviceidle get deep").strip())
alive(pc, "linked after 60 s in doze", since)
a = pc.ask("screen")
check("a dark phone refuses", not a["ok"] and a["why"] == "locked", a.get("text", ""))
sh("dumpsys deviceidle unforce; dumpsys battery reset")

sh("input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")
time.sleep(2)

# ---- B. control off, then on
sh("input keyevent KEYCODE_HOME")
time.sleep(1)
a = pc.ask("screen")
check("control off says so", not a["ok"] and a["why"] == "control_off" and "KRATOS control" in a.get("text", ""), a.get("text", ""))
time.sleep(1)
offer = f"|{PKG}|80|"
offered = "Let your PC use this phone?" in sh("dumpsys notification --noredact")
check("and the phone offers the switch", offered and offer in sh("cmd notification list"))
sh(f"settings put secure enabled_accessibility_services {SERVICE}")
sh("settings put secure accessibility_enabled 1")
time.sleep(4)
check("the offer goes once control is on", offer not in sh("cmd notification list"))

# ---- D. locked
pin = sh("locksettings set-disabled false; locksettings set-pin 1234").strip()
check("a PIN is set", "Pin set" in pin, pin)
sh("input keyevent KEYCODE_SLEEP")
time.sleep(6)
sh("input keyevent KEYCODE_WAKEUP")
time.sleep(3)
say("lock: " + " ".join(re.findall(r"(?:mShowing|showing|mKeyguardShowing|isKeyguardShowing|mDreamingLockscreen|mInputRestricted)=\w+", sh("dumpsys window policy; dumpsys window"))[:8]))
shot("locked")
for op, args in (("screen", {}), ("tap", {"x": 500, "y": 500}), ("home", {})):
    a = pc.ask(op, **args)
    check(f"a locked phone refuses {op}", not a["ok"] and a["why"] == "locked", a.get("text", ""))
sh("locksettings clear --old 1234")
sh("input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")
time.sleep(3)

a = pc.ask("open_app", name="Settings")
check("opens an app from the background", a["ok"] and a["screen"].get("package") == SETTINGS, f"{a.get('text')} {a['screen'].get('package')} {a['took']} s")
a = pc.ask("screen")
check("reads its screen", a["ok"] and len(names(a)) > 5, f"{len(names(a))} things in {a['took']} s: {names(a)[:6]}")
json.dump(a, open(f"{OUT}/screen.json", "w"), indent=1)
shot("control-settings")
check("the phone shows that it is used", "KRATOS is using the phone" in sh("dumpsys notification --noredact"))

row = item(a, "internet") or item(a, "connected devices")
if check("found a row to tap", row is not None):
    t = pc.ask("tap", item=row, app=SETTINGS)
    check("a tap by number opens the page", t["ok"] and t["data"].get("changed") is True and names(t) != names(a), f"{t.get('text')} {t['took']} s: {names(t)[:5]}")
    shot("control-tapped")
    t = pc.ask("tap", item=row, app=SETTINGS)
    check("the same number does not fit the new page", not t["ok"] and t["why"] == "stale" and len(names(t)) > 0, t.get("text", ""))
    t = pc.ask("tap", item=row, app="")
    check("no app never means any app", not t["ok"] and t["why"] == "stale")
    b = pc.ask("back")
    check("back", b["ok"] and b["data"].get("changed") is True, f"{b['took']} s: {names(b)[:4]}")
    before = pc.ask("screen")
    x, y = (row["at"][0] + row["at"][2]) // 2, (row["at"][1] + row["at"][3]) // 2
    late = pc.ask("tap", wait_ms=1, item=row, app=SETTINGS)
    time.sleep(2)
    check("a step nobody waits for any more is not done", "in time" in late.get("error", "") and names(pc.ask("screen")) == names(before), late.get("error", ""))
    t = pc.ask("tap", x=x, y=y, over="Something else", app=SETTINGS)
    check("a point where something else was seen is refused", not t["ok"] and t["why"] == "stale")
    t = pc.ask("tap", x=x, y=y, over=row["text"], app=SETTINGS, held=True)
    check("a step from a card names its page", not t["ok"] and t["why"] == "stale")
    t = pc.ask("tap", x=x, y=y, over=row["text"], app=SETTINGS, held=True, mark=before["screen"]["mark"])
    check("a finger on a point opens the same page", t["ok"] and t["data"].get("changed") is True and names(t) != names(before), f"{t['why']} {names(t)[:4]}")
    pc.ask("back")
    s = pc.ask("scroll", direction="left", app=SETTINGS)
    check("sideways only where the app scrolls", not s["ok"] and s["why"] == "no_scroll", s["why"])
    s = pc.ask("scroll", direction="down", app=SETTINGS)
    check("scroll down", s["ok"] and s["data"].get("changed") is True, f"{s['took']} s: {names(s)[:4]}")
    s = pc.ask("scroll", direction="up", app=SETTINGS)
    check("scroll up", s["ok"] and s["data"].get("changed") is True)

a = pc.ask("screen")
search = item(a, "search")
if search:
    pc.ask("tap", item=search, app=a["screen"]["package"])
    # the search is an app of its own and may take longer to appear than the tap's answer waits:
    # the field and the app named with it have to come from one and the same look
    for _ in range(10):
        time.sleep(1)
        a = pc.ask("screen")
        field = item(a, "", "field")
        if field:
            break
    a = pc.ask("type", text="battery", item=field, app=a["screen"]["package"])
    field = next((i for i in a["screen"].get("items", []) if i["role"] == "field"), None)
    check("typing into a field", a["ok"] and field is not None and field.get("value") == "battery", f"{a.get('text')} {field}")
    shot("control-typed")
else:
    check("found the search", False, str(names(a)[:8]))
h = pc.ask("home")
check("home", h["ok"] and h["screen"].get("package") not in (SETTINGS, None), f"{h['screen'].get('package')}")
r = pc.ask("recents")
check("recents", r["ok"], f"{r['screen'].get('package')}")
pc.ask("home")

sh(f"am start -W -n {PKG}/.MainActivity --es kratos.screen settings")
time.sleep(2)
shot("settings-on")
a = pc.ask("screen")
check("its own screens stay shut", a["ok"] and a["screen"].get("hidden") == "own" and not names(a))
a = pc.ask("tap", x=500, y=500)
check("and are not tapped", not a["ok"] and a["why"] == "own", a.get("text", ""))

# ---- Stop on the phone
a = pc.ask("open_app", name="Settings")
since = time.time()
sh("cmd statusbar expand-notifications")
time.sleep(1)
shot("control-notification")
t = pc.ask("tap", x=500, y=500, over="", app=SETTINGS)
check("a page under the notifications is not touched", not t["ok"] and t["why"] in ("stale", "covered"), t["why"])
if press("Stop", scroll=False, unfold="KRATOS is using the phone"):
    check("Stop reaches the PC", pc.wait("cancel", since, 5) is not None)
    time.sleep(3)
    a = pc.ask("screen")
    check("and the phone is left alone", not a["ok"] and a["why"] == "stopped", a.get("text", ""))
sh("cmd statusbar collapse")

# ---- Disconnect
since = time.time()
sh("cmd statusbar expand-notifications")
time.sleep(1)
shot("link-notification")
sh("cmd statusbar collapse")
sh(f"am start -W -n {SETTINGS}/.Settings")
time.sleep(1)
sh("svc wifi disable; svc data disable")
time.sleep(5)
sh("svc wifi enable; svc data enable")
check("back by itself after the network was gone", pc.wait("online", since, 60) is not None)

log = adb("logcat", "-d")
open(f"{OUT}/logcat.txt", "w").write(log)
crash = re.search(rf"FATAL EXCEPTION.*\n.*Process: {re.escape(PKG)},[\s\S]{{0,3000}}", log)
check("no crash", crash is None, crash.group(0) if crash else "")
check("no hang", f"ANR in {PKG}" not in log)
pc.p.kill()
say(f"{len(failed)} failed: {failed}" if failed else "all good")
sys.exit(1 if failed else 0)
