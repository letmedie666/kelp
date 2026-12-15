"""Drives a real Android (the emulator in CI): installs Kelp, connects it to a test server on the
runner and checks what an app inside the VPN, and an app excluded from it, can reach; then breaks
things: the network, the app's process, the server.

usage: run.py <apk> <link> <out dir>     adb must see exactly one device with root.
The server is stopped and started through the files "sb.stop" and "sb.start" (see android.yml)."""
import json, os, re, subprocess, sys, time
from xml.sax.saxutils import escape

APK, LINK, OUT = sys.argv[1:4]
PKG = "app.kelp.client"
DATA = f"/data/data/{PKG}"
FAR = "198.51.100.10"  # only the proxy server knows where this is
os.makedirs(OUT, exist_ok=True)
results = []


def adb(*a, timeout=60, check=False):
    try:
        r = subprocess.run(["adb", *a], capture_output=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return ""
    if check and r.returncode:
        raise SystemExit(f"adb {a}: {r.stdout!r} {r.stderr!r}")
    return r.stdout.decode(errors="replace").replace("\r", "").strip()


def sh(cmd, timeout=60):
    return adb("shell", cmd, timeout=timeout)


def as_shell(cmd, timeout=30):
    """As an ordinary uid (2000), not as root."""
    return adb("shell", f"su 2000 {cmd}", timeout=timeout)


def report(name, ok, got=""):
    results.append(bool(ok))
    print(("PASS  " if ok else "FAIL  ") + name + (f"   [{got}]" if got != "" else ""), flush=True)


def shot(name):
    with open(f"{OUT}/{name}.png", "wb") as f:
        f.write(subprocess.run(["adb", "exec-out", "screencap", "-p"], capture_output=True, timeout=60).stdout)


def prefs(bypass=(), links=(LINK,), **extra):
    """The app's saved state: one profile, no free plan request, the given exclusions."""
    prof = [{"id": "ci", "name": "CI", "url": "", "links": list(links), "updated": 0}]
    kv = {"profiles": json.dumps(prof), "pick_profile": "ci", "pick_name": "", "dns": "1.1.1.1", "theme": "kelp"} | {k: v for k, v in extra.items() if isinstance(v, str)}
    fl = {"free_taken": True, "ru_direct": False, "ipv6": True, "auto_update": False, "verbose": True, "asked_notifications": True} | {k: v for k, v in extra.items() if isinstance(v, bool)}
    x = "<?xml version='1.0' encoding='utf-8' standalone='yes' ?>\n<map>\n"
    x += "".join(f'<string name="{k}">{escape(v)}</string>\n' for k, v in kv.items())
    x += "".join(f'<boolean name="{k}" value="{str(v).lower()}" />\n' for k, v in fl.items())
    x += '<int name="pick_index" value="0" />\n<set name="bypass_apps">\n' + "".join(f"<string>{b}</string>\n" for b in bypass) + "</set>\n</map>\n"
    open("prefs.xml", "w", encoding="utf-8").write(x)
    adb("push", "prefs.xml", "/data/local/tmp/prefs.xml")
    owner = sh(f"stat -c %u:%g {DATA}")
    # The shade starts the app again for its button, with the old settings in memory: so in one go, and
    # whatever was started meanwhile goes as well.
    stop = f"am force-stop {PKG}; sleep 0.5; "
    sh(f"{stop}mkdir -p {DATA}/shared_prefs && cp /data/local/tmp/prefs.xml {DATA}/shared_prefs/kelp.xml && chown -R {owner} {DATA}/shared_prefs && chmod 660 {DATA}/shared_prefs/kelp.xml && restorecon -R {DATA}/shared_prefs; kill -9 $(pidof {PKG})")
    time.sleep(0.5)
    if sh(f"cat {DATA}/shared_prefs/kelp.xml").count("bypass_apps") != 1 or any(b not in sh(f"cat {DATA}/shared_prefs/kelp.xml") for b in bypass):
        raise SystemExit("the settings did not stay")


def nodes(again=False):
    """(text or description, clickable, bounds) of what is on the screen."""
    x = ""
    for _ in range(4):
        sh("rm -f /sdcard/ui.xml; uiautomator dump /sdcard/ui.xml", timeout=40)
        x = sh("cat /sdcard/ui.xml")
        if "<node" in x:
            break
        time.sleep(1)
    out = []
    for m in re.finditer(r"<node [^>]*>", x):
        n = m.group(0)
        g = lambda k: (re.search(rf' {k}="([^"]*)"', n) or [None, ""])[1]
        b = [int(v) for v in re.findall(r"\d+", g("bounds"))]
        out.append((g("text") or g("content-desc"), g("clickable") == "true", b))
    if any("isn't responding" in t or "keeps stopping" in t for t, _, _ in out) and not again:
        # a slow emulator: the system's own apps stumble, their dialog covers ours
        print("  (dialog: " + next(t for t, _, _ in out if "isn't" in t or "keeps" in t) + ")", flush=True)
        for t, c, b in out:
            if t in ("Wait", "Close app"):
                tap(b)
                break
        time.sleep(2)
        return nodes(again=True)
    return out


def tap(b):
    sh(f"input tap {(b[0] + b[2]) // 2} {(b[1] + b[3]) // 2}")


def tap_text(t):
    for txt, _, b in nodes():
        if txt == t:
            tap(b)
            time.sleep(1.2)
            return True
    print(f"  (no {t!r} on the screen: " + " | ".join(x for x, _, _ in nodes() if x)[:200] + ")", flush=True)
    return False


def open_app():
    sh(f"am start -W -n {PKG}/.MainActivity")
    time.sleep(3)


def big_button():
    """The round connect button: the largest square thing that can be tapped."""
    sq = [b for _, c, b in nodes() if c and abs((b[2] - b[0]) - (b[3] - b[1])) <= 4 and b[2] - b[0] > 250]
    return max(sq, key=lambda b: b[2] - b[0]) if sq else None


def why(words, n=25):
    """What the phone's own log says about a failure."""
    print("      " + sh(f"logcat -d -v time | grep -E '{words}' | tail -{n}").replace("\n", "\n      "), flush=True)


def up():
    # not by name: between two servers the old interface stays until the new one is there, and that is tun1
    return "172.19.0.1" in sh("ip -4 addr")


def until(cond, limit):
    """Seconds until `cond` holds (None: never)."""
    t0 = time.time()
    while time.time() - t0 < limit:
        if cond():
            return round(time.time() - t0, 1)
        time.sleep(0.4)
    return None


def connect():
    b = big_button()
    if not b:
        shot("no_button")
        print("no connect button:", nodes()[:12])
        return None
    tap(b)
    until(up, 20)
    time.sleep(1)
    return b


def probe(kind, dev="", ip=FAR, port=None, own=""):
    port = port or {"tcp": 80, "get": 80, "put": 80, "storm": 80, "udp": 9002, "udpif": 9002, "big": 9002, "dns": 53}[kind]
    return as_shell(f"/data/local/tmp/probe {kind} {ip} {port} {dev} {own}", timeout=60)


def cpu():
    """Seconds of processor time Kelp has used so far: {thread: seconds}."""
    out = {}
    for l in sh(f"cat /proc/$(pidof {PKG})/task/*/stat").splitlines():
        m = re.match(r"(\d+) \((.*)\) (.*)", l)
        if m:
            f = m[3].split()
            out[f"{m[2]} {m[1]}"] = (int(f[11]) + int(f[12])) / 100
    return out


def packets():
    """Packets that went through the VPN interface so far, both ways."""
    f = sh("grep tun0 /proc/net/dev").split(":")[-1].split()
    return int(f[1]) + int(f[9]) if len(f) > 9 else 0


def wakes():
    """How often the engine's thread woke up so far."""
    return sum(int(v) for v in re.findall(r"voluntary_ctxt_switches:\s+(\d+)", sh(f"grep -l kelp-core /proc/$(pidof {PKG})/task/*/comm | sed 's/comm$/status/' | xargs grep -h ^voluntary")))


def quiet(on):
    """Google's apps talk all the time on a fresh phone: without them it is our own appetite that is measured."""
    for a in ("com.google.android.gms", "com.android.vending", "com.google.android.googlequicksearchbox", "com.google.android.apps.messaging", "com.google.android.youtube", "com.google.android.apps.maps", "com.android.chrome"):
        sh(f"pm {'disable-user --user 0' if on else 'enable'} {a}")


def busy(a, b, sec):
    """Share of one processor between two looks, in percent, and the threads that took it."""
    d = {k: v - a.get(k, 0) for k, v in b.items() if v > a.get(k, 0)}
    top = sorted(d.items(), key=lambda x: -x[1])[:6]
    return sum(d.values()) / sec * 100, ", ".join(f"{k.rsplit(' ', 1)[0]} {v / sec * 100:.1f}" for k, v in top)


def works():
    return "TUNNEL" in probe("tcp")


def server(on):
    open("sb.start" if on else "sb.stop", "w").close()
    time.sleep(2)


def main():
    adb("wait-for-device")
    adb("root")
    time.sleep(2)
    adb("wait-for-device")
    print("android", sh("getprop ro.build.version.release"), "kernel", sh("uname -r"), flush=True)
    adb("push", "probe", "/data/local/tmp/probe", check=True)
    sh("chmod 755 /data/local/tmp/probe")
    adb("install", "-r", "-g", APK, timeout=180, check=True)
    sh(f"appops set {PKG} ACTIVATE_VPN allow")
    sh("settings put global window_animation_scale 0; settings put global transition_animation_scale 0")
    sh("settings put global hide_error_dialogs 1; input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")
    sh("svc data enable; svc power stayon true")
    time.sleep(15)  # the launcher and the rest settle
    print("without VPN:", probe("tcp"), flush=True)

    print("== every app in the VPN", flush=True)
    prefs()
    open_app()
    shot("home_off")
    b = connect()
    report("VPN is up", up())
    shot("home_on")
    r = probe("tcp"); report("TCP goes through the VPN", "TUNNEL" in r, r)
    r = probe("udp"); report("UDP goes through the VPN", "TUNNEL" in r, r)
    r = probe("dns", ip="172.19.0.2"); report("DNS is answered", "ANSWER" in r, r)
    r = probe("big"); report("UDP larger than the MTU arrives whole", "TUNNEL 12000" in r, r)
    time.sleep(2)
    r = probe("tcp"); report("the VPN survives it", up() and "TUNNEL" in r, r)
    vpn = next((l for l in sh("dumpsys connectivity").splitlines() if "VPN CONNECTED" in l or ("VPN" in l and "NOT_METERED" in l)), "")
    report("Wi-Fi under the VPN does not count as metered", "NOT_METERED" in vpn, "" if "NOT_METERED" in vpn else vpn[:300])
    direct = sh("/data/local/tmp/probe get 10.0.2.2 9001 wlan0", timeout=60).strip()  # root may go past the VPN
    down, put = probe("get"), probe("put")
    report("speed: 40 MB down and up", "Mbit" in down and "Mbit" in put, f"{down} down, {put} up; the emulator itself {direct}")
    sh("input keyevent KEYCODE_HOME; input keyevent KEYCODE_SLEEP")
    time.sleep(5)
    quiet(True)
    time.sleep(10)
    c0, p0, w0 = cpu(), packets(), wakes()
    time.sleep(30)
    used, who = busy(c0, cpu(), 30)
    pk, wk = (packets() - p0) / 30, (wakes() - w0) / 30
    report("idle with the screen off: next to no processor time", used < 0.5 + pk / 50,
           f"{used:.1f} % ({who}), {pk:.1f} packets and {wk:.1f} wake-ups a second")
    quiet(False)
    mem = re.search(r"TOTAL PSS:\s+(\d+)", sh(f"dumpsys meminfo {PKG}"))
    print(f"      memory {int(mem[1]) // 1024 if mem else '?'} MB", flush=True)
    sh("input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")

    print("== network switch (Wi-Fi off, then on)", flush=True)
    sh("svc wifi disable")
    s = until(works, 60); report("traffic is back after Wi-Fi goes away", s is not None and s < 15, f"{s} s")
    sh("svc wifi enable")
    time.sleep(8)
    s = until(works, 60); report("traffic is back after Wi-Fi returns", s is not None and s < 15, f"{s} s")

    print("== the app's process is killed", flush=True)
    sh("input keyevent KEYCODE_HOME")
    old = sh(f"pidof {PKG}")
    sh(f"kill -9 {old}")
    s = until(lambda: sh(f"pidof {PKG}") not in ("", old) and up() and works(), 60)
    report("the VPN comes back by itself", s is not None, f"{s} s")
    if s is None:
        print("      pid", old, "->", sh(f"pidof {PKG}"), "up", up(), flush=True)
        why("app.kelp.client|Background start|not allowed")
        shot("not_back")

    print("== an update over the running app", flush=True)
    adb("install", "-r", "-g", APK, timeout=180)
    s = until(lambda: up() and works(), 60); report("the VPN goes on", s is not None, f"{s} s")

    print("== the quick settings button", flush=True)
    if not up():  # what follows does not depend on the last step
        open_app()
        connect()
        sh("input keyevent KEYCODE_HOME")
    sh(f"cmd statusbar add-tile {PKG}/.KelpTile; cmd statusbar expand-notifications")
    time.sleep(3)
    shot("tile_on")
    sh(f"cmd statusbar click-tile {PKG}/.KelpTile")
    s = until(lambda: not up(), 15); report("turns the VPN off", s is not None, f"{s} s")
    time.sleep(2)
    sh(f"cmd statusbar click-tile {PKG}/.KelpTile")
    s = until(lambda: up() and works(), 20); report("turns it on", s is not None, f"{s} s")
    sh("cmd statusbar collapse")

    print("== the server dies", flush=True)
    if not up():
        open_app()
        connect()
        sh("input keyevent KEYCODE_HOME")
    server(False)
    probe("tcp")  # something has to notice
    s = until(lambda: not up(), 120); report("the VPN gives up, the phone is online again", s is not None and s > 20, f"{s} s")
    time.sleep(2)
    note = sh(f"dumpsys notification --noredact | grep -A 40 'pkg={PKG}' | grep -iE 'android.title=|android.text=' | head -6")
    report("and says so", "VPN" in note, " ".join(note.split())[:200])
    sh("cmd statusbar expand-notifications")
    time.sleep(2)
    shot("alert")
    sh("cmd statusbar collapse")
    open_app()
    shot("home_lost")
    b = big_button()
    if b:
        tap(b)
        time.sleep(4)
        report("a dead server never takes the phone offline", not up())
        shot("home_connecting")
        s = until(lambda: any("not answer" in t or "refused" in t for t, _, _ in nodes()), 40)
        report("the screen says what is wrong", s is not None)
        shot("home_failed")
    server(True)

    print("== this uid excluded from the VPN", flush=True)
    prefs(bypass=["com.android.shell"])
    open_app()
    connect()
    report("VPN is up", up())
    r = probe("tcp"); report("an excluded app goes around the VPN", "TUNNEL" not in r, r)
    for kind in ("tcp", "udp", "big"):
        r = probe(kind, "tun0"); report(f"an excluded app cannot use tun0: {kind}", "TUNNEL" not in r, r)
    r = probe("dns", "tun0", ip="172.19.0.2"); report("an excluded app cannot use tun0: dns", "ANSWER" not in r, r)
    r = probe("dns", "tun0", ip="8.8.8.8"); report("an excluded app cannot use tun0: dns 8.8.8.8", "ANSWER" not in r, r)
    r = probe("udpif", "tun0"); report("nor with IP_UNICAST_IF", "TUNNEL" not in r, r)
    # the port of an app in the VPN (its socket is an IPv6 one, so both can have it)
    held = subprocess.Popen(["adb", "shell", "/data/local/tmp/probe hold fdfe:dcba:9876::1 47123"])
    time.sleep(2)
    r = probe("udp", "tun0", own=47123); report("nor with the port of an app that may", "TUNNEL" not in r and "in use" not in r, r)
    held.kill()
    r = probe("udp", "tun0", own=5353); report("nor with the shared port of mDNS", "TUNNEL" not in r, r)
    before = sh(f"pidof {PKG}")
    r = probe("storm", "tun0")
    time.sleep(2)
    report("connections given up at once do not end the VPN", up() and sh(f"pidof {PKG}") == before, r)
    r = sh("/data/local/tmp/probe tcp 198.51.100.10 80")  # root is in the VPN
    report("the VPN still works after all that", "TUNNEL" in r, r)

    def reboot():
        # The way a person does it: "adb reboot" pulls the plug, and the system loses what it had not
        # written yet (the permission to be a VPN app among it).
        time.sleep(2)
        adb("shell", "svc power reboot", timeout=30)
        time.sleep(20)
        adb("wait-for-device", timeout=180)
        until(lambda: sh("getprop sys.boot_completed") == "1", 180)
        adb("root")
        time.sleep(3)
        adb("wait-for-device")

    print("== a reboot", flush=True)
    prefs()
    open_app()
    b = connect()
    reboot()
    s = until(lambda: up() and works(), 120); report("the VPN that was on is on again", s is not None, f"{s} s after the boot")
    if s is None:
        why("/Kelp |/Vpn |app.kelp.client/.KelpVpn|Background start|not allowed", 40)
        print("      " + sh(f"dumpsys activity services {PKG} | head -40").replace("\n", "\n      "), flush=True)

    print("== always-on VPN after a reboot", flush=True)
    sh("settings put global hide_error_dialogs 1; input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")
    open_app()
    if up():
        tap(big_button() or b)  # off, so that only the system can bring it back
        time.sleep(2)
    print("      switched off:", not up(), flush=True)
    sh(f"settings put secure always_on_vpn_app {PKG}; settings put secure always_on_vpn_lockdown 0")
    reboot()
    s = until(lambda: up() and works(), 120); report("is on by itself", s is not None, f"{s} s after the boot")
    if s is None:
        shot("always_on")
        print("      setting:", sh("settings get secure always_on_vpn_app"), flush=True)
        why(" (Vpn|VpnManagerService|kelp|AndroidRuntime) *:|KelpVpn")
    sh("settings delete secure always_on_vpn_app")
    sh("settings put global hide_error_dialogs 1; input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard")

    print("== screens", flush=True)
    for lang, tabs in (("ru-RU", ("Профили", "Настройки", "Главная")), ("en-US", ("Profiles", "Settings", "Home"))):
        sh(f"cmd locale set-app-locales {PKG} --locales {lang}")
        time.sleep(1)
        open_app()
        for t in tabs:
            if tap_text(t):
                shot(f"{lang[:2]}_{t}")
                if t in ("Настройки", "Settings"):
                    for row, back in (("DNS", 1), ("Приложения без VPN", 1)):
                        if lang == "ru-RU" and tap_text(row):
                            time.sleep(2)
                            shot(f"ru_{row}")
                            sh("input keyevent KEYCODE_BACK")
                            time.sleep(1.5)
    sh(f"am force-stop {PKG}")

    crash = [l for l in sh("logcat -d -b crash").splitlines() if "kelp" in l.lower()]
    report("no crashes", not crash, "; ".join(crash[:3]))
    open(f"{OUT}/logcat.txt", "w", encoding="utf-8").write(sh("logcat -d | grep -iE 'kelp|vpn|AndroidRuntime|ActivityManager' | tail -1500"))
    print(f"\n{sum(results)} of {len(results)} passed", flush=True)
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
