"""A first start the way a new user sees it: the free plan comes by itself, then every server of it
is tried, the call room included. Started by hand only: each run takes one free plan from the bot.

Prints names and results, never links or keys.   usage: live.py <apk> <out dir>"""
import socket, sys, time, urllib.request

sys.argv = [sys.argv[0], sys.argv[1], "-", sys.argv[2]]
from run import *
from run import results

SITE = "icanhazip.com"


def page():
    """Our address as the internet sees it, asked by an ordinary app on the phone."""
    r = as_shell(f"/data/local/tmp/probe web {socket.gethostbyname(SITE)} 80 {SITE} /", timeout=40).strip()
    return r if re.fullmatch(r"[0-9a-fA-F.:]+", r) else ""


def main():
    home = urllib.request.urlopen(f"http://ipv4.{SITE}", timeout=20).read().decode().strip()
    adb("wait-for-device"); adb("root"); time.sleep(2); adb("wait-for-device")
    adb("push", "probe", "/data/local/tmp/probe", check=True)
    sh("chmod 755 /data/local/tmp/probe")
    adb("install", "-r", "-g", APK, timeout=180, check=True)
    sh(f"appops set {PKG} ACTIVATE_VPN allow")
    sh("settings put global window_animation_scale 0; settings put global transition_animation_scale 0")
    sh("settings put global hide_error_dialogs 1; input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard; svc power stayon true")
    time.sleep(15)
    open_app()
    s = until(lambda: any(t.startswith("BOURBON-") for t, _, _ in nodes()), 60)
    report("the free plan comes by itself", s is not None, f"{s} s")
    shot("live_home")
    if not tap_text("Profiles"):
        return
    time.sleep(1)
    shot("live_profiles")
    names = [t for t, _, _ in nodes() if re.fullmatch(r"BOURBON-[A-Z]+", t)]
    print("servers:", ", ".join(names), flush=True)
    first = True
    for n in names:
        tap_text("Profiles")
        if n == "BOURBON-XHTTP":  # locked on the free plan
            continue
        if not tap_text(n):
            report(n, False, "not in the list")
            continue
        if first:
            connect()
            first = False
        t0 = time.time()
        s = until(lambda: up() and page() not in ("", home), 100)
        ok = s is not None
        if not ok:
            shot(f"live_fail_{n}")
        report(f"{n} works", ok, f"{round(time.time() - t0, 1)} s" if ok else "; ".join(t for t, _, _ in nodes() if t)[:300])
        if not up():  # it gave up: the next one needs the button again
            first = True
    tap_text("Home")
    time.sleep(2)
    shot("live_connected")
    print(f"\n{sum(results)} of {len(results)} passed", flush=True)


main()
sys.exit(0 if results and all(results) else 1)
