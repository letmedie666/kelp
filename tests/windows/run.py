"""The real Kelp.exe on a throwaway Windows (CI): system proxy on and off, a second start, a killed
process, a busy port, a dead server, the whole-computer mode.

NEVER run it on a computer somebody uses: it changes the system proxy and the routes.
usage: run.py <folder with Kelp.exe> <sing-box.exe> <out dir>"""
import base64, json, os, socket, subprocess, sys, threading, time, winreg
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import quote

if os.environ.get("CI") != "true":
    sys.exit("only for a throwaway machine")
KELP, SB, OUT = [os.path.abspath(p) for p in sys.argv[1:4]]
EXE = os.path.join(KELP, "Kelp.exe")
APP = os.path.join(os.environ["APPDATA"], "Kelp")
FAR = "198.51.100.10"  # only the proxy server knows where this is
INET = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"
os.makedirs(OUT, exist_ok=True)
os.makedirs(APP, exist_ok=True)
results = []


def report(name, ok, got=""):
    results.append(bool(ok))
    print(("PASS  " if ok else "FAIL  ") + name + (f"   [{got}]" if got != "" else ""), flush=True)


def until(cond, limit):
    t0 = time.time()
    while time.time() - t0 < limit:
        try:
            if cond():
                return round(time.time() - t0, 1)
        except OSError:
            pass
        time.sleep(0.2)
    return None


# ---------- the far end ----------

class Web(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"TUNNEL")

    def log_message(self, *a):
        pass


LAN = socket.gethostbyname(socket.gethostname())
KEY = base64.b64encode(os.urandom(16)).decode()
threading.Thread(target=ThreadingHTTPServer(("127.0.0.1", 9001), Web).serve_forever, daemon=True).start()
json.dump({
    "log": {"level": "info"},
    "inbounds": [{"type": "shadowsocks", "listen": "0.0.0.0", "listen_port": 8388, "method": "2022-blake3-aes-128-gcm", "password": KEY}],
    "outbounds": [{"type": "direct", "tag": "direct"}],
    # in the whole-computer mode the server's own traffic must not go round in circles
    "route": {"auto_detect_interface": True, "rules": [{"ip_cidr": [FAR + "/32"], "port": [80], "action": "route", "outbound": "direct", "override_address": "127.0.0.1", "override_port": 9001}]},
}, open("sb.json", "w"))
server = None


def serve(on):
    global server
    if server:
        server.kill()
        server.wait()
        server = None
    if on:
        server = subprocess.Popen([SB, "run", "-c", "sb.json"], stdout=open("sb.log", "a"), stderr=subprocess.STDOUT)
        until(lambda: socket.create_connection((LAN, 8388), 1).close() is None, 15)


# ---------- Kelp ----------

def state(mode="Proxy", port=2080):
    link = f"ss://2022-blake3-aes-128-gcm:{quote(KEY, safe='')}@{LAN}:8388#CI-test"
    json.dump({
        "profiles": [{"id": "ci", "name": "CI", "url": "", "links": [link], "updated": 0}], "pick": {"profile": "ci", "name": "", "index": 0},
        "settings": {"ru_direct": False, "dns": "1.1.1.1", "auto_update": False, "mode": mode, "port": port, "theme": "kelp", "accent": 0}, "free_taken": True,
    }, open(os.path.join(APP, "state.json"), "w"))


def start(*args, connect=True):
    env = dict(os.environ) | ({"KELP_AUTOCONNECT": "1"} if connect else {})
    return subprocess.Popen([EXE, *args], env=env, stdout=open("kelp.log", "a"), stderr=subprocess.STDOUT)


def say(word):
    port, token = open(os.path.join(APP, "instance")).read().split()
    s = socket.create_connection(("127.0.0.1", int(port)), 2)
    s.sendall(f"{token} {word}\n".encode())
    s.recv(4)


def reg(path, name):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as k:
            return winreg.QueryValueEx(k, name)[0]
    except OSError:
        return None


def proxy():
    """The address Windows gives to browsers, or None."""
    return reg(INET, "ProxyServer") if reg(INET, "ProxyEnable") == 1 else None


def curl(*a):
    r = subprocess.run(["curl.exe", "-s", "--max-time", "8", *a], capture_output=True, text=True)
    return r.stdout


def through(p):
    return curl("-x", f"http://{p}", f"http://{FAR}/") == "TUNNEL" and curl("-x", f"socks5h://{p}", f"http://{FAR}/") == "TUNNEL"


def shot(name):
    ps = ("Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds;"
          "$i=New-Object System.Drawing.Bitmap $b.Width,$b.Height; $g=[System.Drawing.Graphics]::FromImage($i);"
          f"$g.CopyFromScreen(0,0,0,0,$i.Size); $i.Save('{OUT}\\{name}.png')")
    subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True)


def main():
    serve(True)
    print("== system proxy", flush=True)
    state()
    k = start()
    s = until(lambda: proxy() is not None, 30)
    report("connects and sets the system proxy", proxy() == "127.0.0.1:2080", f"{proxy()}, {s} s")
    report("traffic goes through the server", through("127.0.0.1:2080"))
    report("a shutdown without warning is prepared for", "--restore-proxy" in (reg(r"Software\Microsoft\Windows\CurrentVersion\RunOnce", "KelpProxy") or ""))
    time.sleep(4)
    shot("connected")

    second = start(connect=False)
    try:
        second.wait(10)
        report("a second start only shows the first", k.poll() is None and proxy() == "127.0.0.1:2080")
    except subprocess.TimeoutExpired:
        second.kill()
        report("a second start only shows the first", False, "it kept running")

    k.kill()
    k.wait()
    report("a killed Kelp leaves the proxy behind (so the next step means something)", proxy() is not None)
    subprocess.run([EXE, "--restore-proxy"], timeout=20)
    report("the next logon puts it right", proxy() is None and reg(r"Software\Microsoft\Windows\CurrentVersion\RunOnce", "KelpProxy") is None, proxy() or "")

    print("== the usual port is taken", flush=True)
    busy = socket.socket()
    busy.bind(("127.0.0.1", 2080))
    busy.listen()
    k = start()
    until(lambda: proxy() is not None, 30)
    p = proxy()
    report("another one is used", p is not None and p != "127.0.0.1:2080" and through(p), p)
    say("quit")
    try:
        k.wait(15)
    except subprocess.TimeoutExpired:
        pass
    report("closing puts the proxy back", k.poll() is not None and proxy() is None, f"exit {k.poll()}, proxy {proxy()}")
    busy.close()

    print("== the server dies", flush=True)
    k = start()
    until(lambda: proxy() is not None, 30)
    serve(False)
    curl("-x", "http://127.0.0.1:2080", f"http://{FAR}/")
    s = until(lambda: proxy() is None, 120)
    report("the computer is online again by itself", s is not None, f"{s} s")
    time.sleep(1)
    shot("lost")
    say("quit")
    k.wait(15)
    serve(True)

    print("== the whole computer", flush=True)
    state(mode="Tun")
    before = curl("-o", "NUL", "-w", "%{http_code}", "https://www.gstatic.com/generate_204")
    k = start()
    s = until(lambda: curl(f"http://{FAR}/") == "TUNNEL", 60)
    report("everything goes through the server", s is not None, f"{s} s")
    r = curl("-o", "NUL", "-w", "%{http_code}", "https://www.gstatic.com/generate_204")
    report("the rest of the internet works", r == "204", f"{r}, before {before}")
    shot("tun")
    say("quit")
    try:
        k.wait(20)
    except subprocess.TimeoutExpired:
        k.kill()
    s = until(lambda: curl("-o", "NUL", "-w", "%{http_code}", "https://www.gstatic.com/generate_204") == "204", 30)
    report("the computer is online after it is switched off", s is not None and curl(f"http://{FAR}/") != "TUNNEL", f"{s} s")

    log = open("kelp.log", errors="replace").read()
    report("no panics", "panicked" not in log, log[log.find("panicked") - 100:][:400] if "panicked" in log else "")
    print(f"\n{sum(results)} of {len(results)} passed", flush=True)


try:
    main()
finally:
    subprocess.run(["taskkill", "/F", "/IM", "Kelp.exe"], capture_output=True)
    subprocess.run([EXE, "--restore-proxy"], timeout=20)
    serve(False)
    print(open("kelp.log", errors="replace").read()[-5000:] if os.path.exists("kelp.log") else "no kelp.log")
sys.exit(0 if results and all(results) else 1)
