// Sends one request the way an ordinary app would, or forced through a given interface
// (SO_BINDTODEVICE needs no permission since Linux 5.7). That is how an app the user excluded
// from the VPN can still look for the VPN server's address.
// probe tcp|udp|dns <ip> <port> [interface]   prints the answer, or "none (<reason>)"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static void none(const char *why) {
    printf("none (%s)\n", why);
    exit(0);
}

int main(int c, char **v) {
    if (c < 4) return 2;
    int tcp = !strcmp(v[1], "tcp"), dns = !strcmp(v[1], "dns");
    size_t big = !strncmp(v[1], "big", 3) ? 3000 : 0; // a datagram larger than the MTU
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(atoi(v[3]))};
    inet_pton(AF_INET, v[2], &a.sin_addr);
    int s = socket(AF_INET, tcp ? SOCK_STREAM : SOCK_DGRAM, 0);
    if (s < 0) none(strerror(errno));
    if (c > 4 && setsockopt(s, SOL_SOCKET, SO_BINDTODEVICE, v[4], strlen(v[4]) + 1)) none(strerror(errno));
    fcntl(s, F_SETFL, O_NONBLOCK);
    if (connect(s, (struct sockaddr *)&a, sizeof a) && errno != EINPROGRESS) none(strerror(errno));
    struct pollfd p = {.fd = s, .events = POLLOUT};
    if (poll(&p, 1, 6000) <= 0) none("no connection");
    int e = 0;
    socklen_t l = sizeof e;
    getsockopt(s, SOL_SOCKET, SO_ERROR, &e, &l);
    if (e) none(strerror(e));
    static char buf[4096];
    static const char q[] = "\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07" "example\x03" "com\x00\x00\x01\x00\x01";
    ssize_t n;
    if (dns) n = send(s, q, sizeof q - 1, 0);
    else if (tcp) n = send(s, "GET / HTTP/1.0\r\nHost: probe.test\r\n\r\n", 37, 0);
    else if (big) { memset(buf, 'x', big); n = send(s, buf, big, 0); }
    else n = send(s, "hello", 5, 0);
    if (n < 0) none(strerror(errno));
    p.events = POLLIN;
    if (poll(&p, 1, 6000) <= 0) none("no answer");
    n = recv(s, buf, sizeof buf - 1, 0);
    if (n < 0) none(strerror(errno));
    if (n == 0) none("closed");
    if (dns) { printf("ANSWER %zd bytes\n", n); return 0; }
    buf[n] = 0;
    // the body of the HTTP answer, or the datagram itself
    char *b = tcp ? strstr(buf, "\r\n\r\n") : NULL;
    printf("%s", b ? b + 4 : buf);
    return 0;
}
