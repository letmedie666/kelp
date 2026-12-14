// Sends one request the way an ordinary app would, or forced through a given interface
// (SO_BINDTODEVICE needs no permission since Linux 5.7). That is how an app the user excluded
// from the VPN can still look for the VPN server's address.
// probe tcp|udp|dns <ip> <port> [interface] [own port]   prints the answer, or "none (<reason>)"
// probe udpif <ip> <port> <interface>          the same with IP_UNICAST_IF, which never needed permission
// probe storm <ip> <port> <interface>          connections given up at once, from a few ports again and again
// probe hold <ipv6 of ours> <port>             keeps a UDP socket there for 40 seconds
// probe get|put <ip> <port>                   moves 40 MB, prints Mbit/s
// probe web <ip> <port> <host> <path>          a page of a real site
#include <arpa/inet.h>
#include <errno.h>
#include <net/if.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define LOAD 40000000L

static void none(const char *why) {
    printf("none (%s)\n", why);
    exit(0);
}

static int speed(int s, int put) {
    static char b[65536];
    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    fcntl(s, F_SETFL, 0);
    int n = snprintf(b, sizeof b, put ? "POST / HTTP/1.0\r\nContent-Length: %ld\r\n\r\n" : "GET /big=%ld HTTP/1.0\r\n\r\n", LOAD);
    if (write(s, b, n) != n) none(strerror(errno));
    long left = put ? LOAD : 0, got = 0;
    memset(b, 'x', sizeof b);
    while (left > 0) {
        ssize_t w = write(s, b, left < (long)sizeof b ? left : (long)sizeof b);
        if (w <= 0) none(strerror(errno));
        left -= w;
    }
    ssize_t r;
    while ((r = read(s, b, sizeof b)) > 0) got += r;
    clock_gettime(CLOCK_MONOTONIC, &t1);
    if (got < (put ? 1 : LOAD)) none("cut short");
    double sec = t1.tv_sec - t0.tv_sec + (t1.tv_nsec - t0.tv_nsec) / 1e9;
    printf("%.0f Mbit/s\n", LOAD * 8 / sec / 1e6);
    return 0;
}

static int storm(struct sockaddr_in *a, const char *dev) {
    int sent = 0;
    for (int i = 0; i < 600; i++) {
        int s = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0), on = 1;
        struct sockaddr_in me = {.sin_family = AF_INET, .sin_port = htons(45000 + i * 7 % 16)};
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on);
        setsockopt(s, SOL_SOCKET, SO_BINDTODEVICE, dev, strlen(dev) + 1);
        if (!bind(s, (struct sockaddr *)&me, sizeof me) && connect(s, (struct sockaddr *)a, sizeof *a) && errno == EINPROGRESS) sent++;
        close(s);
        usleep(i % 3 * 700);
    }
    printf("%d given up\n", sent);
    return 0;
}

static int hold(const char *ip, int port) {
    struct sockaddr_in6 me = {.sin6_family = AF_INET6, .sin6_port = htons(port)};
    inet_pton(AF_INET6, ip, &me.sin6_addr);
    int s = socket(AF_INET6, SOCK_DGRAM, 0);
    if (bind(s, (struct sockaddr *)&me, sizeof me)) none(strerror(errno));
    sleep(40);
    return 0;
}

int main(int c, char **v) {
    if (c < 4) return 2;
    if (!strcmp(v[1], "hold")) return hold(v[2], atoi(v[3]));
    int put = !strcmp(v[1], "put"), load = put || !strcmp(v[1], "get"), web = !strcmp(v[1], "web") && c > 5;
    int tcp = load || web || !strcmp(v[1], "tcp"), dns = !strcmp(v[1], "dns");
    size_t big = !strcmp(v[1], "big") ? 12000 : 0; // a datagram larger than the MTU
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(atoi(v[3]))};
    inet_pton(AF_INET, v[2], &a.sin_addr);
    if (!strcmp(v[1], "storm") && c > 4) return storm(&a, v[4]);
    int quietly = !strcmp(v[1], "udpif");
    int s = socket(AF_INET, tcp ? SOCK_STREAM : SOCK_DGRAM, 0);
    if (s < 0) none(strerror(errno));
    if (quietly && c > 4) {
        int dev = htonl(if_nametoindex(v[4]));
        if (setsockopt(s, IPPROTO_IP, 50 /* IP_UNICAST_IF */, &dev, sizeof dev)) none(strerror(errno));
    } else if (c > 4 && !web && setsockopt(s, SOL_SOCKET, SO_BINDTODEVICE, v[4], strlen(v[4]) + 1)) none(strerror(errno));
    if (c > 5 && !web) {
        struct sockaddr_in me = {.sin_family = AF_INET, .sin_port = htons(atoi(v[5]))};
        int on = 1;
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on);
        if (bind(s, (struct sockaddr *)&me, sizeof me)) none(strerror(errno));
    }
    fcntl(s, F_SETFL, O_NONBLOCK);
    if (connect(s, (struct sockaddr *)&a, sizeof a) && errno != EINPROGRESS) none(strerror(errno));
    struct pollfd p = {.fd = s, .events = POLLOUT};
    if (poll(&p, 1, 6000) <= 0) none("no connection");
    int e = 0;
    socklen_t l = sizeof e;
    getsockopt(s, SOL_SOCKET, SO_ERROR, &e, &l);
    if (e) none(strerror(e));
    if (load) return speed(s, put);
    static char buf[32768];
    static const char q[] = "\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07" "example\x03" "com\x00\x00\x01\x00\x01";
    ssize_t n;
    if (dns) n = send(s, q, sizeof q - 1, 0);
    else if (web) n = send(s, buf, snprintf(buf, sizeof buf, "GET %s HTTP/1.1\r\nHost: %s\r\nUser-Agent: curl/8\r\nConnection: close\r\n\r\n", v[5], v[4]), 0);
    else if (tcp) n = send(s, "GET / HTTP/1.0\r\n\r\n", 18, 0);
    else if (big) { memset(buf, 'x', big); n = send(s, buf, big, 0); }
    else n = send(s, "hello", 5, 0);
    if (n < 0) none(strerror(errno));
    p.events = POLLIN;
    if (poll(&p, 1, web ? 15000 : 6000) <= 0) none("no answer");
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
