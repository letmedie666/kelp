"""Every protocol Kelp speaks against the real servers: Xray, sing-box and Hysteria.

Starts them on this computer with throwaway keys, runs `kelp run` with a link to each and pushes data
through: a download and an upload compared byte by byte, TLS inside the tunnel (that is when XTLS
Vision goes over to plain TCP), UDP of several sizes, fifty connections at once, the HTTP proxy.

usage: interop.py <kelp> <xray> <sing-box> <hysteria> [only names containing this]
needs openssl in PATH"""
import base64, hashlib, http.client, json, os, re, shutil, socket, ssl, struct, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import quote

KELP, XRAY, SB, HY = [os.path.abspath(p) for p in sys.argv[1:5]]
ONLY = sys.argv[5] if len(sys.argv) > 5 else ""
DIR = tempfile.mkdtemp(prefix="kelp-interop-")
UUID = "0b3c7a4e-1111-4222-8333-444455556666"
procs = []


def run(*a):
    return subprocess.run(a, capture_output=True, text=True, cwd=DIR, timeout=60)


def start(name, *a):
    f = open(os.path.join(DIR, name + ".log"), "w")
    p = subprocess.Popen(a, stdout=f, stderr=subprocess.STDOUT, cwd=DIR)
    procs.append(p)
    return p


def log(name):
    return open(os.path.join(DIR, name + ".log"), errors="replace").read()


# ---------- what the tunnels lead to ----------

BLOB = hashlib.sha256(b"kelp").digest() * (1 << 18)  # 8 MB


class Web(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def answer(self, body):
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.answer(BLOB[: int(self.path.split("=")[1])] if "=" in self.path else self.headers["Host"].encode())

    def do_POST(self):
        h, left = hashlib.sha256(), int(self.headers["Content-Length"])
        while left:
            b = self.rfile.read(min(left, 65536))
            h.update(b)
            left -= len(b)
        self.answer(h.hexdigest().encode())

    def log_message(self, *a):
        pass


class Server(ThreadingHTTPServer):
    request_queue_size = 128
    daemon_threads = True

    def handle_error(self, *a):
        pass  # a download given up on purpose


def serve():
    run("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", "key.pem",
        "-out", "cert.pem", "-days", "30", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost")
    web, tls = Server(("127.0.0.1", 0), Web), Server(("127.0.0.1", 0), Web)
    c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    c.minimum_version = ssl.TLSVersion.TLSv1_3
    c.load_cert_chain(f"{DIR}/cert.pem", f"{DIR}/key.pem")
    tls.socket = c.wrap_socket(tls.socket, server_side=True, do_handshake_on_connect=False)
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    u.bind(("127.0.0.1", 0))

    def echo():
        while True:
            try:
                d, a = u.recvfrom(65535)
                u.sendto(d[::-1], a)
            except OSError:
                pass

    for f in (web.serve_forever, tls.serve_forever, echo):
        threading.Thread(target=f, daemon=True).start()
    return web.server_port, tls.server_port, u.getsockname()[1]


def hop_relay(lo, n, to):
    """What iptables does on a Hysteria server: n ports lead to one. Returns the ports used."""
    used = set()

    def one(port):
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.bind(("127.0.0.1", port))
        back = {}

        def answers(up, a):
            while True:
                try:
                    s.sendto(up.recv(65535), a)
                except OSError:
                    return

        while True:
            try:
                d, a = s.recvfrom(65535)
            except OSError:
                continue
            used.add(port)
            if a not in back:
                back[a] = up = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                up.connect(("127.0.0.1", to))
                threading.Thread(target=answers, args=(up, a), daemon=True).start()
            back[a].send(d)

    for p in range(lo, lo + n):
        threading.Thread(target=one, args=(p,), daemon=True).start()
    return used


# ---------- through Kelp ----------

def rx(s, n):
    b = b""
    while len(b) < n:
        d = s.recv(n - len(b))
        if not d:
            raise OSError("closed")
        b += d
    return b


def socks(port, host, dport):
    s = socket.create_connection(("127.0.0.1", port), 10)
    s.settimeout(30)
    s.sendall(b"\x05\x01\x00")
    assert rx(s, 2) == b"\x05\x00"
    h = host.encode()
    s.sendall(b"\x05\x01\x00\x03" + bytes([len(h)]) + h + struct.pack(">H", dport))
    assert rx(s, 10)[1] == 0
    return s


def http_over(s, method, path, body=None):
    c = http.client.HTTPConnection("127.0.0.1")
    c.sock = s
    c.request(method, path, body)
    d = c.getresponse().read()
    c.close()
    return d


def udp_echo(port, host, dport, sizes):
    c = socket.create_connection(("127.0.0.1", port), 10)
    c.settimeout(10)
    c.sendall(b"\x05\x01\x00")
    rx(c, 2)
    c.sendall(b"\x05\x03\x00\x01\x00\x00\x00\x00\x00\x00")
    r = rx(c, 10)
    to = ("127.0.0.1", struct.unpack(">H", r[8:])[0])
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    u.settimeout(5)
    head = b"\x00\x00\x00\x01" + socket.inet_aton(host) + struct.pack(">H", dport)
    for n in sizes:
        data = os.urandom(n)
        for attempt in range(3):  # datagrams may be lost
            u.sendto(head + data, to)
            try:
                d, _ = u.recvfrom(65535)
                break
            except socket.timeout:
                if attempt == 2:
                    raise OSError(f"no answer to {n} bytes")
        assert d[10:] == data[::-1], f"{n} bytes came back wrong"
    u.close()
    c.close()


class Case:
    """`hosts`: what the test servers are called inside this tunnel."""

    def __init__(self, name, link, udp=True, sizes=(1, 1200, 4000), hosts=("127.0.0.1", "localhost")):
        self.name, self.link, self.udp, self.sizes, self.hosts = name, link, udp, sizes, hosts


def check(case, port, web, tls, udp):
    """Returns (what failed, seconds for the download)."""
    cfg = {"log_level": "debug", "inbounds": [{"type": "mixed", "listen": f"127.0.0.1:{port}"}], "outbounds": [{"tag": "proxy", "link": case.link}], "route": {"presets": []}}
    f = os.path.join(DIR, f"{case.name}.json".replace(" ", "_"))
    json.dump(cfg, open(f, "w"))
    p = start(case.name.replace(" ", "_"), KELP, "run", "-c", f)
    for _ in range(50):
        try:
            socket.create_connection(("127.0.0.1", port), 1).close()
            break
        except OSError:
            if p.poll() is not None:
                return ["kelp did not start: " + log(case.name.replace(" ", "_"))[-300:]], 0
            time.sleep(0.1)
    bad, t = [], 0.0
    host = case.hosts[0]

    def step(what, f):
        try:
            f()
        except Exception as e:
            bad.append(f"{what}: {type(e).__name__} {e}")

    def download():
        nonlocal t
        t0 = time.time()
        assert http_over(socks(port, host, web), "GET", f"/?n={len(BLOB)}") == BLOB, "bytes differ"
        t = time.time() - t0

    def upload():
        assert http_over(socks(port, host, web), "POST", "/", BLOB).decode() == hashlib.sha256(BLOB).hexdigest(), "bytes differ"

    def inner_tls():
        c = ssl.create_default_context()
        c.check_hostname, c.verify_mode = False, ssl.CERT_NONE
        s = c.wrap_socket(socks(port, host, tls), server_hostname="localhost")
        assert s.version() == "TLSv1.3"
        conn = http.client.HTTPConnection("127.0.0.1")
        conn.sock = s
        for n in (10, 3_000_000, 77, len(BLOB)):  # back and forth, small after large
            try:
                conn.request("GET", f"/?n={n}")
                assert conn.getresponse().read() == BLOB[:n], "bytes differ"
            except Exception as e:
                raise OSError(f"get {n}: {type(e).__name__} {e}")
            try:
                conn.request("POST", "/", BLOB[:n])
                assert conn.getresponse().read().decode() == hashlib.sha256(BLOB[:n]).hexdigest(), "differs"
            except Exception as e:
                raise OSError(f"post {n}: {type(e).__name__} {e}")
        conn.close()

    def crowd():
        def one(i):
            return http_over(socks(port, case.hosts[i % len(case.hosts)], web), "GET", f"/?n={i * 997}") == BLOB[: i * 997]
        with ThreadPoolExecutor(50) as ex:
            ok = list(ex.map(one, range(50)))
        assert all(ok), f"{ok.count(False)} of 50 wrong"

    def paused():
        # videos on pause and stopped downloads must not hold up the rest; and they go on afterwards
        asleep = []
        for _ in range(8):
            s = socket.socket()
            s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8192)
            s.settimeout(30)
            s.connect(("127.0.0.1", port))
            s.sendall(b"\x05\x01\x00")
            rx(s, 2)
            h = host.encode()
            s.sendall(b"\x05\x01\x00\x03" + bytes([len(h)]) + h + struct.pack(">H", web))
            rx(s, 10)
            s.sendall(f"GET /?n={len(BLOB)} HTTP/1.1\r\nHost: x\r\n\r\n".encode())
            asleep.append(s)
        time.sleep(2.5)
        for _ in range(3):
            s = socks(port, host, web)
            s.settimeout(5)
            assert http_over(s, "GET", "/?n=300000") == BLOB[:300000], "bytes differ"
        for s in asleep[:2]:
            r = http.client.HTTPResponse(s)
            r.begin()
            assert r.read() == BLOB, "a paused download came back wrong"
        for s in asleep:
            s.close()

    def proxy():
        # two sites over one browser connection: the second must not land on the first
        for host in case.hosts:
            s = socket.create_connection(("127.0.0.1", port), 10)
            s.settimeout(20)
            s.sendall(f"GET http://{host}:{web}/ HTTP/1.1\r\nHost: {host}:{web}\r\nProxy-Connection: keep-alive\r\nConnection: keep-alive\r\n\r\n".encode())
            d = b""
            while b := s.recv(4096):
                d += b
            assert d.endswith(f"{host}:{web}".encode()), d[-80:]

    step("download", download)
    step("upload", upload)
    step("tls inside", inner_tls)
    if "hopping" in case.name:
        for _ in range(8):  # longer than one hop
            time.sleep(1.5)
            step("while hopping", lambda: http_over(socks(port, host, web), "GET", "/?n=100000") == BLOB[:100000] or 1 / 0)
    step("50 at once", crowd)
    step("others on pause", paused)
    step("http proxy", proxy)
    if case.udp:
        step("udp", lambda: udp_echo(port, host, udp, case.sizes))
    if p.poll() is not None:
        bad.append(f"kelp died ({p.returncode}): " + log(case.name.replace(" ", "_"))[-400:])
    p.kill()
    return bad, t


def main():
    web, tls, udp = serve()
    key = lambda n: base64.b64encode(os.urandom(n)).decode()
    pair = re.findall(r"[A-Za-z0-9_-]{43}", run(XRAY, "x25519").stdout)
    wg1, wg2 = [re.findall(r"[A-Za-z0-9+/]{43}=", run(XRAY, "wg").stdout) for _ in range(2)]
    k16, k32, server16, user16, other16 = key(16), key(32), key(16), key(16), key(16)
    certs = {"certificates": [{"certificateFile": f"{DIR}/cert.pem", "keyFile": f"{DIR}/key.pem"}]}
    TLS = {"security": "tls", "tlsSettings": certs | {"alpn": ["h2", "http/1.1"]}}
    REAL = {"security": "reality", "realitySettings": {"dest": "127.0.0.1:21000", "serverNames": ["localhost"], "privateKey": pair[0], "shortIds": ["ab12"]}}
    ports = iter(range(21001, 21100))
    ins, cases = [{"listen": "127.0.0.1", "port": 21000, "protocol": "trojan", "settings": {"clients": [{"password": "site"}]}, "streamSettings": {"network": "tcp"} | TLS}], []

    def vless(name, net, sec, q, flow="", **kw):
        p = next(ports)
        st = {"network": net} | {"tls": TLS, "reality": REAL, "none": {}}[sec] | kw
        ins.append({"listen": "127.0.0.1", "port": p, "protocol": "vless", "settings": {"clients": [{"id": UUID, "flow": flow}], "decryption": "none"}, "streamSettings": st})
        s = {"tls": "&security=tls&sni=localhost&allowInsecure=1", "reality": f"&security=reality&sni=localhost&pbk={pair[1]}&sid=ab12&fp=chrome", "none": ""}[sec]
        cases.append(Case(name, f"vless://{UUID}@127.0.0.1:{p}?type={net}{s}{q}" + (f"&flow={flow}" if flow else "") + "#t"))

    vless("vless tcp", "tcp", "none", "")
    vless("vless tcp tls", "tcp", "tls", "")
    vless("vless tcp reality", "tcp", "reality", "")
    vless("vless vision reality", "tcp", "reality", "", flow="xtls-rprx-vision")
    vless("vless vision tls", "tcp", "tls", "", flow="xtls-rprx-vision")
    for sec in ("none", "tls"):
        vless(f"vless ws {sec}", "ws", sec, "&path=%2Fw%3Fed%3D2048&host=localhost", wsSettings={"path": "/w"})
        vless(f"vless httpupgrade {sec}", "httpupgrade", sec, "&path=%2Fu&host=localhost", httpupgradeSettings={"path": "/u"})
    for sec in ("none", "tls", "reality"):
        vless(f"vless grpc {sec}", "grpc", sec, "&serviceName=a%20b", grpcSettings={"serviceName": "a b"})
        vless(f"vless xhttp auto {sec}", "xhttp", sec, "&path=%2Fx&host=localhost", xhttpSettings={"path": "/x"})
        vless(f"vless xhttp stream-up {sec}", "xhttp", sec, "&path=%2Fx&host=localhost&mode=stream-up", xhttpSettings={"path": "/x"})
        vless(f"vless xhttp packet-up {sec}", "xhttp", sec, "&path=%2Fx&host=localhost&mode=packet-up", xhttpSettings={"path": "/x"})
    for net, q, kw in (("tcp", "", {}), ("ws", "&path=%2Ft", {"wsSettings": {"path": "/t"}}), ("grpc", "&serviceName=tr", {"grpcSettings": {"serviceName": "tr"}})):
        p = next(ports)
        ins.append({"listen": "127.0.0.1", "port": p, "protocol": "trojan", "settings": {"clients": [{"password": "p/a ss"}]}, "streamSettings": {"network": net} | TLS | kw})
        cases.append(Case(f"trojan {net}", f"trojan://p%2Fa%20ss@127.0.0.1:{p}?type={net}&sni=localhost&allowInsecure=1{q}#t"))
    for m in ("aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305"):
        p = next(ports)
        ins.append({"listen": "127.0.0.1", "port": p, "protocol": "shadowsocks", "settings": {"method": m, "password": "pw", "network": "tcp,udp"}})
        cases.append(Case(f"ss {m}", f"ss://{base64.urlsafe_b64encode(f'{m}:pw'.encode()).decode().rstrip('=')}@127.0.0.1:{p}#t"))
    p = next(ports)
    # inside a WireGuard tunnel 127.0.0.1 is nobody: the servers get an address of their own
    ins.append({"listen": "127.0.0.1", "port": p, "tag": "wg", "protocol": "wireguard", "settings": {"secretKey": wg1[0], "peers": [{"publicKey": wg2[1], "allowedIPs": ["10.7.0.2/32"]}], "noKernelTun": True, "mtu": 1420}})
    cases.append(Case("wireguard", f"wireguard://{quote(wg2[0], safe='')}@127.0.0.1:{p}?publickey={quote(wg1[1], safe='')}&address=10.7.0.2/32&mtu=1420#t", sizes=(1, 1200), hosts=("198.51.100.10",)))
    allow = {"protocol": "freedom", "settings": {"finalRules": [{"action": "allow"}]}}
    here = {"tag": "here", "protocol": "freedom", "settings": {"redirect": "127.0.0.1:0"} | allow["settings"]}
    rules = [{"type": "field", "inboundTag": ["wg"], "outboundTag": "here"}]
    json.dump({"log": {"loglevel": "warning"}, "inbounds": ins, "outbounds": [allow, here], "routing": {"rules": rules}}, open(f"{DIR}/xray.json", "w"))
    start("xray", XRAY, "run", "-c", f"{DIR}/xray.json")

    # sing-box: Shadowsocks 2022, one user and several on one port
    sb = []
    for name, m, k, users in (("ss2022 aes-128", "2022-blake3-aes-128-gcm", k16, None), ("ss2022 aes-256", "2022-blake3-aes-256-gcm", k32, None),
                              ("ss2022 chacha", "2022-blake3-chacha20-poly1305", k32, None), ("ss2022 many users", "2022-blake3-aes-128-gcm", server16, [other16, user16])):
        p = next(ports)
        i = {"type": "shadowsocks", "listen": "127.0.0.1", "listen_port": p, "method": m, "password": k}
        if users:
            i["users"] = [{"name": f"u{n}", "password": u} for n, u in enumerate(users)]
            k = f"{k}:{user16}"
        sb.append(i)
        cases.append(Case(name, f"ss://{m}:{quote(k, safe='')}@127.0.0.1:{p}#t"))
    p = next(ports)
    wg3 = re.findall(r"[A-Za-z0-9+/]{43}=", run(XRAY, "wg").stdout)
    peer = {"type": "wireguard", "tag": "wg", "system": False, "mtu": 1420, "address": ["10.7.0.1/24"], "private_key": wg3[0], "listen_port": p,
            "peers": [{"public_key": wg2[1], "allowed_ips": ["10.7.0.2/32"]}]}
    cases.append(Case("wireguard sing-box", f"wireguard://{quote(wg2[0], safe='')}@127.0.0.1:{p}?publickey={quote(wg3[1], safe='')}&address=10.7.0.2/32&mtu=1420#t", sizes=(1, 1200), hosts=("198.51.100.10",)))
    here = [{"ip_cidr": ["198.51.100.10/32"], "action": "route", "outbound": "direct", "override_address": "127.0.0.1"}]
    json.dump({"log": {"level": "warn"}, "endpoints": [peer], "inbounds": sb, "outbounds": [{"type": "direct", "tag": "direct"}], "route": {"rules": here}}, open(f"{DIR}/sb.json", "w"))
    start("sing-box", SB, "run", "-c", f"{DIR}/sb.json")

    # Hysteria's own server
    for name, obfs in (("hy2", None), ("hy2 salamander", "salty")):
        p = next(ports)
        c = {"listen": f"127.0.0.1:{p}", "tls": {"cert": f"{DIR}/cert.pem", "key": f"{DIR}/key.pem"}, "auth": {"type": "password", "password": "u:p"}}
        if obfs:
            c["obfs"] = {"type": "salamander", "salamander": {"password": obfs}}
        json.dump(c, open(f"{DIR}/{name.replace(' ', '_')}-srv.yaml", "w"))
        start(name + " server", HY, "server", "-c", f"{DIR}/{name.replace(' ', '_')}-srv.yaml", "--disable-update-check")
        q = "?sni=localhost&insecure=1" + (f"&obfs=salamander&obfs-password={obfs}" if obfs else "")
        cases.append(Case(name, f"hy2://u:p@127.0.0.1:{p}{q}#t"))
        if not obfs:
            hops = hop_relay(22000, 20, p)
            cases.append(Case("hy2 port hopping", f"hy2://u:p@127.0.0.1:{p}{q}&mport=22000-22019&hopInterval=5#t"))
    time.sleep(3)

    todo = [c for c in cases if ONLY in c.name]
    failed = 0
    for n, c in enumerate(todo):
        bad, t = check(c, 23000 + n, web, tls, udp)
        failed += bool(bad)
        print(("FAIL  " if bad else "ok    ") + f"{c.name:28}" + (f"{len(BLOB) * 8 / t / 1e6:7.0f} Mbit/s" if t else ""), flush=True)
        for b in bad:
            print("        " + b[:400])
        if c.name == "hy2 port hopping" and len(hops) < 2:
            failed += 1
            print(f"        only ports {sorted(hops)} were used")
    if failed:
        for n in ("xray", "sing-box"):
            print(f"--- {n}\n" + log(n)[-1500:])
    print(f"\n{len(todo) - failed} of {len(todo)} protocols work")
    return failed


try:
    code = main()
finally:
    for p in procs:
        p.kill()
    time.sleep(0.5)
    if "KEEP" not in os.environ:
        shutil.rmtree(DIR, ignore_errors=True)
    else:
        print(DIR)
sys.exit(1 if code else 0)
