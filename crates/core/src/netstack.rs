//! The TCP/IP stack behind the TUN: packets in, TCP streams out (smoltcp). Pings are answered here
//! too. UDP does not come this way (see `inbound::udp`).
//!
//! Grew out of netstack-smoltcp by cavivie (MIT OR Apache-2.0). Different here: it sleeps when there
//! is nothing to do, a stream carries the address its packets really came from, and a stream can be
//! reset, so an app hears at once that its connection failed.
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Checksum, Device, DeviceCapabilities, Medium};
use smoltcp::socket::tcp::{Socket, SocketBuffer, State};
use smoltcp::storage::RingBuffer;
use smoltcp::time::{Duration as SDuration, Instant as SInstant};
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, IpEndpoint, IpProtocol, Ipv4Address, Ipv4Packet, Ipv6Address, Ipv6Packet, TcpPacket};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc::{self, error::TryRecvError};
use tokio::sync::Notify;

/// Windows of one connection. The round trip between an app and this stack is about zero, so small
/// ones cost no speed and save memory.
const UP_WINDOW: usize = 64 * 1024;
const DOWN_WINDOW: usize = 128 * 1024;
/// Between the stack and the stream's reader/writer.
const HANDOFF: usize = 32 * 1024;
/// Packets taken in one go before the sockets are served.
const BATCH: usize = 64;
const MAX_CONNS: usize = 2048;

type Key = (SocketAddr, SocketAddr);

// ---------- device ----------

struct Dev {
    rx: VecDeque<Vec<u8>>,
    out: mpsc::Sender<Vec<u8>>,
    mtu: usize,
}
struct Rx(Vec<u8>);
struct Tx<'a>(mpsc::Permit<'a, Vec<u8>>);

impl smoltcp::phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl smoltcp::phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0u8; len];
        let r = f(&mut b);
        self.0.send(b);
        r
    }
}
impl Device for Dev {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: SInstant) -> Option<(Rx, Tx<'_>)> {
        // room for the answer first: without it the packet stays in the queue
        let permit = self.out.try_reserve().ok()?;
        Some((Rx(self.rx.pop_front()?), Tx(permit)))
    }
    fn transmit(&mut self, _: SInstant) -> Option<Tx<'_>> {
        self.out.try_reserve().ok().map(Tx)
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = self.mtu;
        // what comes in was made by this device's own kernel a moment ago
        c.checksum.ipv4 = Checksum::Tx;
        c.checksum.tcp = Checksum::Tx;
        c
    }
}

// ---------- streams ----------

struct Shared {
    /// From the app, and to it.
    up: RingBuffer<'static, u8>,
    down: RingBuffer<'static, u8>,
    reader: Option<Waker>,
    writer: Option<Waker>,
    /// The app sends no more.
    up_eof: bool,
    /// The connection is over.
    closed: bool,
    /// We send no more.
    fin: bool,
    dropped: bool,
    abort: bool,
}

impl Shared {
    fn wake(&mut self) {
        if let Some(w) = self.reader.take() {
            w.wake();
        }
        if let Some(w) = self.writer.take() {
            w.wake();
        }
    }
}

/// A TCP connection an app opened through the TUN.
pub struct TcpStream {
    shared: Arc<Mutex<Shared>>,
    notify: Arc<Notify>,
    /// The app's own address and port.
    pub src: SocketAddr,
    /// Where it wants to go.
    pub dst: SocketAddr,
}

impl TcpStream {
    /// Resets the connection: the app gets an error right away instead of a silent end.
    pub fn abort(self) {
        self.shared.lock().unwrap().abort = true;
        self.notify.notify_one();
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        self.shared.lock().unwrap().dropped = true;
        self.notify.notify_one();
    }
}

impl AsyncRead for TcpStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let mut s = self.shared.lock().unwrap();
        if s.up.is_empty() {
            if s.up_eof || s.closed {
                return Poll::Ready(Ok(()));
            }
            s.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        // only a full hand-off can have more waiting behind it
        let full = s.up.is_full();
        let n = s.up.dequeue_slice(buf.initialize_unfilled());
        buf.advance(n);
        if full {
            self.notify.notify_one();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for TcpStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let mut s = self.shared.lock().unwrap();
        if s.closed || s.fin {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if s.down.is_full() {
            s.writer = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let idle = s.down.is_empty();
        let n = s.down.enqueue_slice(b);
        if idle && n > 0 {
            self.notify.notify_one();
        }
        Poll::Ready(Ok(n))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // like shutdown(2): what is queued still goes out, then a FIN
        self.shared.lock().unwrap().fin = true;
        self.notify.notify_one();
        Poll::Ready(Ok(()))
    }
}

// ---------- stack ----------

struct Conn {
    key: Key,
    shared: Arc<Mutex<Shared>>,
    born: Instant,
    /// Handed to the engine.
    announced: bool,
    reset: bool,
    fin_at: Option<Instant>,
}

pub struct Stack {
    dev: Dev,
    iface: Interface,
    set: SocketSet<'static>,
    conns: HashMap<SocketHandle, Conn>,
    by_key: HashMap<Key, SocketHandle>,
    input: mpsc::Receiver<Vec<u8>>,
    accept: mpsc::UnboundedSender<TcpStream>,
    notify: Arc<Notify>,
}

/// The stack (call `run`), where its packets go in, where they come out, and the new connections.
pub struct Parts {
    pub stack: Stack,
    pub input: mpsc::Sender<Vec<u8>>,
    pub output: mpsc::Receiver<Vec<u8>>,
    /// Ready packets that only share the way out (UDP).
    pub answers: mpsc::Sender<Vec<u8>>,
    pub accept: mpsc::UnboundedReceiver<TcpStream>,
}

pub fn new(mtu: usize) -> io::Result<Parts> {
    let (in_tx, in_rx) = mpsc::channel(512);
    let (out_tx, out_rx) = mpsc::channel(1024);
    let (acc_tx, acc_rx) = mpsc::unbounded_channel();
    let answers = out_tx.clone();
    let mut dev = Dev { rx: VecDeque::new(), out: out_tx, mtu };
    let mut cfg = Config::new(HardwareAddress::Ip);
    cfg.random_seed = u64::from_le_bytes(crate::crypto::random::<8>());
    let mut iface = Interface::new(cfg, &mut dev, SInstant::now());
    iface.update_ip_addrs(|a| {
        let _ = a.push(IpCidr::new(IpAddress::v4(0, 0, 0, 1), 0));
        let _ = a.push(IpCidr::new(IpAddress::v6(0, 0, 0, 0, 0, 0, 0, 1), 0));
    });
    iface.routes_mut().add_default_ipv4_route(Ipv4Address::new(0, 0, 0, 1)).map_err(crate::util::other)?;
    iface.routes_mut().add_default_ipv6_route(Ipv6Address::new(0, 0, 0, 0, 0, 0, 0, 1)).map_err(crate::util::other)?;
    // every address is ours: whoever the app wants to reach, the connection ends here
    iface.set_any_ip(true);
    let stack = Stack {
        dev,
        iface,
        set: SocketSet::new(vec![]),
        conns: HashMap::new(),
        by_key: HashMap::new(),
        input: in_rx,
        accept: acc_tx,
        notify: Arc::new(Notify::new()),
    };
    Ok(Parts { stack, input: in_tx, output: out_rx, answers, accept: acc_rx })
}

/// Source and destination of a packet that opens a TCP connection.
fn opens(p: &[u8]) -> Option<Key> {
    let (src, dst, proto, payload) = match p.first()? >> 4 {
        4 => {
            let ip = Ipv4Packet::new_checked(p).ok()?;
            (IpAddress::from(ip.src_addr()), IpAddress::from(ip.dst_addr()), ip.next_header(), ip.payload())
        }
        6 => {
            let ip = Ipv6Packet::new_checked(p).ok()?;
            (IpAddress::from(ip.src_addr()), IpAddress::from(ip.dst_addr()), ip.next_header(), ip.payload())
        }
        _ => return None,
    };
    if proto != IpProtocol::Tcp {
        return None;
    }
    let t = TcpPacket::new_checked(payload).ok()?;
    (t.syn() && !t.ack()).then(|| (SocketAddr::new(src.into(), t.src_port()), SocketAddr::new(dst.into(), t.dst_port())))
}

fn socket_addr(e: IpEndpoint) -> SocketAddr {
    SocketAddr::new(e.addr.into(), e.port)
}

impl Stack {
    /// Takes a packet in; one that opens a connection gets a socket first.
    fn take(&mut self, p: Vec<u8>) {
        if let Some(key) = opens(&p) {
            if let Some(h) = self.by_key.get(&key).copied() {
                let st = self.set.get::<Socket>(h).state();
                if matches!(st, State::TimeWait | State::Closed) {
                    // the app reuses the port of a finished connection
                    self.remove(h);
                    self.open(key);
                } // else a repeated SYN: its socket is there already
            } else if self.conns.len() < MAX_CONNS {
                self.open(key);
            } else {
                return;
            }
        }
        self.dev.rx.push_back(p);
    }

    fn open(&mut self, key: Key) {
        let mut s = Socket::new(SocketBuffer::new(vec![0u8; UP_WINDOW]), SocketBuffer::new(vec![0u8; DOWN_WINDOW]));
        // Only finds connections whose app is gone without a word, so it need not be often:
        // every probe wakes the phone's processor.
        s.set_keep_alive(Some(SDuration::from_secs(120)));
        s.set_timeout(Some(SDuration::from_secs(400)));
        s.set_nagle_enabled(false);
        if s.listen((IpAddress::from(key.1.ip()), key.1.port())).is_err() {
            return;
        }
        let shared = Arc::new(Mutex::new(Shared {
            up: RingBuffer::new(vec![0u8; HANDOFF]),
            down: RingBuffer::new(vec![0u8; HANDOFF]),
            reader: None,
            writer: None,
            up_eof: false,
            closed: false,
            fin: false,
            dropped: false,
            abort: false,
        }));
        let h = self.set.add(s);
        self.by_key.insert(key, h);
        self.conns.insert(h, Conn { key, shared, born: Instant::now(), announced: false, reset: false, fin_at: None });
    }

    fn remove(&mut self, h: SocketHandle) {
        if let Some(c) = self.conns.remove(&h) {
            if self.by_key.get(&c.key) == Some(&h) {
                self.by_key.remove(&c.key);
            }
            let mut x = c.shared.lock().unwrap();
            x.up_eof = true;
            x.closed = true;
            x.wake();
        }
        self.set.remove(h);
    }

    /// Moves bytes between the sockets and the streams, follows closes both ways.
    fn serve(&mut self) {
        let now = Instant::now();
        let mut gone = Vec::new();
        let mut moved = Vec::new();
        for (&h, c) in self.conns.iter_mut() {
            let s = self.set.get_mut::<Socket>(h);
            let state = s.state();
            if state == State::Listen {
                if now.duration_since(c.born) > Duration::from_secs(10) {
                    gone.push(h);
                }
                continue;
            }
            if !c.announced {
                // Two apps dialling one address at the same moment may get each other's socket:
                // what counts is the address the socket really talks to.
                if let (Some(src), Some(dst)) = (s.remote_endpoint(), s.local_endpoint()) {
                    let key = (socket_addr(src), socket_addr(dst));
                    if key != c.key {
                        moved.push((key, h));
                        c.key = key;
                    }
                    c.announced = true;
                    let _ = self.accept.send(TcpStream { shared: c.shared.clone(), notify: self.notify.clone(), src: key.0, dst: key.1 });
                }
            }
            let mut x = c.shared.lock().unwrap();
            let x = &mut *x;
            if x.abort && !c.reset {
                s.abort();
                c.reset = true;
            }
            while s.can_recv() && !x.up.is_full() && !c.reset {
                if x.dropped {
                    // nobody reads any more: the app must hear about it
                    s.abort();
                    c.reset = true;
                    break;
                }
                let up = &mut x.up;
                if s.recv(|b| (up.enqueue_slice(b), ())).is_err() {
                    s.abort();
                    c.reset = true;
                    break;
                }
                if let Some(w) = x.reader.take() {
                    w.wake();
                }
            }
            while s.can_send() && !x.down.is_empty() {
                let down = &mut x.down;
                if s.send(|b| (down.dequeue_slice(b), ())).is_err() {
                    s.abort();
                    c.reset = true;
                    break;
                }
                if let Some(w) = x.writer.take() {
                    w.wake();
                }
            }
            if (x.fin || x.dropped) && x.down.is_empty() && c.fin_at.is_none() {
                s.close();
                c.fin_at = Some(now);
            }
            // we are done, the app never closes its side: do not keep the socket for ever
            if x.dropped && !c.reset && c.fin_at.is_some_and(|t| now.duration_since(t) > Duration::from_secs(60)) {
                s.abort();
                c.reset = true;
            }
            let state = s.state();
            if !x.up_eof && !s.can_recv() && matches!(state, State::CloseWait | State::LastAck | State::Closing | State::TimeWait | State::Closed) {
                x.up_eof = true;
                if let Some(w) = x.reader.take() {
                    w.wake();
                }
            }
            if state == State::Closed {
                x.closed = true;
                x.wake();
                // an aborted socket still has its RST to send
                if s.remote_endpoint().is_none() {
                    gone.push(h);
                }
            }
        }
        for (key, h) in moved {
            self.by_key.insert(key, h);
        }
        for h in gone {
            self.remove(h);
        }
    }

    /// Serves until the input ends.
    pub async fn run(mut self) -> io::Result<()> {
        loop {
            for _ in 0..BATCH {
                match self.input.try_recv() {
                    Ok(p) => self.take(p),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            self.iface.poll(SInstant::now(), &mut self.dev, &mut self.set);
            self.serve();
            let delay = if self.dev.rx.is_empty() { self.iface.poll_delay(SInstant::now(), &self.set) } else { Some(SDuration::ZERO) };
            if delay == Some(SDuration::ZERO) {
                tokio::task::yield_now().await;
                continue;
            }
            // Nothing to send now: sleep until a packet, a stream or a timer of some connection.
            let delay = delay.map(|d| Duration::from_micros(d.total_micros())).unwrap_or(Duration::from_secs(3600));
            tokio::select! {
                p = self.input.recv() => match p {
                    Some(p) => self.take(p),
                    None => return Ok(()),
                },
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// An "app" side: a second smoltcp stack wired to the one under test.
    struct App {
        dev: Dev,
        back: mpsc::Receiver<Vec<u8>>,
        iface: Interface,
        set: SocketSet<'static>,
    }

    impl App {
        fn new() -> App {
            let (out, back) = mpsc::channel(4096);
            let mut dev = Dev { rx: VecDeque::new(), out, mtu: 1500 };
            let mut iface = Interface::new(Config::new(HardwareAddress::Ip), &mut dev, SInstant::now());
            iface.update_ip_addrs(|a| {
                let _ = a.push(IpCidr::new(IpAddress::v4(172, 19, 0, 1), 30));
            });
            iface.routes_mut().add_default_ipv4_route(Ipv4Address::new(172, 19, 0, 2)).unwrap();
            App { dev, back, iface, set: SocketSet::new(vec![]) }
        }
        fn dial(&mut self, port: u16) -> SocketHandle {
            let mut s = Socket::new(SocketBuffer::new(vec![0; 65536]), SocketBuffer::new(vec![0; 65536]));
            s.connect(self.iface.context(), (IpAddress::v4(93, 184, 215, 14), 443), port).unwrap();
            self.set.add(s)
        }
        fn s(&mut self, h: SocketHandle) -> &mut Socket<'static> {
            self.set.get_mut::<Socket>(h)
        }
        /// One exchange of packets with the stack.
        async fn step(&mut self, p: &mut (mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>)) {
            self.iface.poll(SInstant::now(), &mut self.dev, &mut self.set);
            while let Ok(b) = self.back.try_recv() {
                p.0.send(b).await.unwrap();
            }
            tokio::task::yield_now().await;
            while let Ok(b) = p.1.try_recv() {
                self.dev.rx.push_back(b);
            }
            self.iface.poll(SInstant::now(), &mut self.dev, &mut self.set);
        }
    }

    fn start() -> (App, (mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>), mpsc::UnboundedReceiver<TcpStream>) {
        let p = new(1500).unwrap();
        tokio::spawn(p.stack.run());
        (App::new(), (p.input, p.output), p.accept)
    }

    #[tokio::test]
    async fn carries_bytes_both_ways_and_closes() {
        let (mut app, mut io, mut accept) = start();
        let h = app.dial(40001);
        let mut st = loop {
            app.step(&mut io).await;
            if let Ok(s) = accept.try_recv() {
                break s;
            }
        };
        assert_eq!((st.src.port(), st.dst.to_string().as_str()), (40001, "93.184.215.14:443"));
        // echo everything, then close
        tokio::spawn(async move {
            let mut b = vec![0u8; 9000];
            loop {
                let n = st.read(&mut b).await.unwrap();
                if n == 0 {
                    break;
                }
                st.write_all(&b[..n]).await.unwrap();
            }
            st.shutdown().await.unwrap();
        });
        let data: Vec<u8> = (0..700_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let (mut sent, mut got) = (0, Vec::new());
        for _ in 0..200_000 {
            app.step(&mut io).await;
            let s = app.s(h);
            if sent < data.len() && s.can_send() {
                sent += s.send_slice(&data[sent..]).unwrap();
                if sent == data.len() {
                    s.close();
                }
            }
            while s.can_recv() {
                s.recv(|b| {
                    got.extend_from_slice(b);
                    (b.len(), ())
                })
                .unwrap();
            }
            if got.len() == data.len() && !app.s(h).may_recv() {
                break;
            }
        }
        assert!(got == data, "{} of {} bytes came back", got.len(), data.len());
    }

    #[tokio::test]
    async fn a_failed_connection_is_reset() {
        let (mut app, mut io, mut accept) = start();
        let h = app.dial(40002);
        loop {
            app.step(&mut io).await;
            if let Ok(s) = accept.try_recv() {
                s.abort();
                break;
            }
        }
        for _ in 0..50 {
            app.step(&mut io).await;
        }
        assert_eq!(app.s(h).state(), State::Closed);
    }

    /// Streams must carry the port their packets came from, whatever socket smoltcp gave them:
    /// the owner of a connection is looked up by it.
    #[tokio::test]
    async fn streams_know_their_real_source() {
        let (mut app, mut io, mut accept) = start();
        let mut open = HashMap::new();
        for round in 0..6u16 {
            for i in 0..20u16 {
                let port = 41000 + round * 100 + i;
                let h = app.dial(port);
                open.insert(port, h);
            }
            let mut seen = Vec::new();
            for _ in 0..200 {
                app.step(&mut io).await;
                while let Ok(mut s) = accept.try_recv() {
                    s.write_all(&s.src.port().to_be_bytes()).await.unwrap();
                    seen.push(s);
                }
            }
            assert_eq!(seen.len(), 20);
            for i in 0..20u16 {
                let port = 41000 + round * 100 + i;
                let h = open[&port];
                let mut b = [0u8; 2];
                assert_eq!(app.s(h).recv_slice(&mut b).unwrap(), 2);
                assert_eq!(u16::from_be_bytes(b), port, "a stream with another app's port");
                // free every other one, so later sockets take old slots
                if i % 2 == 0 {
                    app.s(h).abort();
                }
            }
            seen.retain(|s| s.src.port() % 2 == 1);
            for _ in 0..50 {
                app.step(&mut io).await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sleeps_when_idle() {
        let p = new(1500).unwrap();
        let (_io, _out, _acc) = (p.input, p.output, p.accept);
        let polls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (p2, mut f) = (polls.clone(), Box::pin(p.stack.run()));
        let counted = std::future::poll_fn(move |cx| {
            p2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            f.as_mut().poll(cx)
        });
        let _ = tokio::time::timeout(Duration::from_secs(600), counted).await;
        let n = polls.load(std::sync::atomic::Ordering::Relaxed);
        assert!(n < 20, "woke up {n} times in ten idle minutes");
    }
    use std::future::Future;
}
