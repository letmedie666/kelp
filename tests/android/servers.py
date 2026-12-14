"""Test servers on the CI runner: what the tunnel ends in, and the subscription Kelp loads.

198.51.100.10 does not exist: the proxy server redirects it here, so "TUNNEL" can only be read
by something whose traffic went through the VPN."""
import socket, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

links = open(sys.argv[1], "rb").read()


class Web(BaseHTTPRequestHandler):
    def do_GET(self):
        body = links if self.path.startswith("/sub") else b"TUNNEL\n"
        if self.path.startswith("/big"):
            body = b"x" * int(self.path.split("=")[1])
        self.send_response(200)
        if self.path.startswith("/sub"):
            self.send_header("profile-title", "CI")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        left = int(self.headers["Content-Length"])
        while left:
            d = self.rfile.read(min(left, 1 << 20))
            if not d:
                return
            left -= len(d)
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"got it")

    def log_message(self, *a):
        print("http", self.path, flush=True)


def udp():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 9002))
    while True:
        d, a = s.recvfrom(65535)
        s.sendto(b"TUNNEL %d\n" % len(d), a)


threading.Thread(target=udp, daemon=True).start()
ThreadingHTTPServer(("0.0.0.0", 9001), Web).serve_forever()
