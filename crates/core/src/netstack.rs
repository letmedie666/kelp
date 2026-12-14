//! The TCP/IP stack behind the TUN: packets in, TCP streams out (smoltcp). Pings are answered here
//! too. UDP does not come this way (see `inbound::udp`).
//!
//! Every connection has a socket set of its own, and packets are sorted by both addresses before
//! they get there. So a stray packet never ends up in another app's connection, and connections with
//! nothing to do cost nothing, however many there are. When all are quiet, the stack sleeps.
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Checksum, Device, DeviceCapabilities, Medium};
use smoltcp::socket::tcp::{RecvError, Socket, SocketBuffer, State};
use smoltcp::time::{Duration as SDuration, Instant as SInstant};
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, IpProtocol, Ipv4Address, Ipv4Packet, Ipv6Address, Ipv6Packet, TcpPacket};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc::{self, error::TryRecvError};
use tokio::sync::Notify;
// The clock that stands still while the phone sleeps, like tokio's timers. By the wall clock every
// idle connection would be long dead at the moment the phone wakes up.
use tokio::time::Instant;

/// Windows of one connection. The round trip between an app and this stack is about zero, so small
/// ones cost no speed and save memory.
const UP_WINDOW: usize = 64 * 1024;
const DOWN_WINDOW: usize = 128 * 1024;
/// Packets taken in one go before the connections are served.
const BATCH: usize = 64;
const MAX_CONNS: usize = 2048;
/// An idle connection is checked this often: only to find those whose app is gone without a word.
const KEEP_ALIVE: SDuration = SDuration::from_secs(300);
const DEAD: SDuration = SDuration::from_secs(1000);
/// For an app that does not close its side after we have closed ours.
const LINGER: Duration = Duration::from_secs(60);

type Key = (SocketAddr, SocketAddr);

// ---------- device ----------

struct Dev {
    rx: VecDeque<Vec<u8>>,
    out: mpsc::Sender<Vec<u8>>,
    /// Something did not fit into `out`.
    full: bool,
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
        if self.rx.is_empty() {
            return None;
        }
        // room for the answer first: without it the packet stays in the queue
        let Ok(permit) = self.out.try_reserve() else {
            self.full = true;
            return None;
        };
        Some((Rx(self.rx.pop_front()?), Tx(permit)))
    }
    fn transmit(&mut self, _: SInstant) -> Option<Tx<'_>> {
        let permit = self.out.try_reserve().ok();
        self.full |= permit.is_none();
        permit.map(Tx)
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

/// The socket of a connection. The stack feeds it packets, the stream reads and writes it directly.
struct Shared {
    set: SocketSet<'static>,
    h: SocketHandle,
    reader: Option<Waker>,
    writer: Option<Waker>,
    /// The stack is done with it; what had come in can still be read.
    over: bool,
    /// The stream is gone.
    dropped: bool,
    /// Has asked for the stack's attention already.
    rung: bool,
}

impl Shared {
    fn sock(&mut self) -> &mut Socket<'static> {
        self.set.get_mut::<Socket>(self.h)
    }
}

/// Connections whose streams did something, and what wakes the stack up for them.
#[derive(Default)]
struct Bell {
    ids: Mutex<Vec<u64>>,
    notify: Notify,
}

/// A TCP connection an app opened through the TUN.
pub struct TcpStream {
    shared: Arc<Mutex<Shared>>,
    id: u64,
    bell: Arc<Bell>,
    /// The app's own address and port.
    pub src: SocketAddr,
    /// Where it wants to go.
    pub dst: SocketAddr,
}

impl TcpStream {
    /// Resets the connection: the app gets an error right away instead of a silent end.
    pub fn abort(self) {
        let mut x = self.shared.lock().unwrap();
        x.sock().abort();
        self.ring(&mut x);
    }

    fn ring(&self, x: &mut Shared) {
        if !x.rung && !x.over {
            x.rung = true;
            self.bell.ids.lock().unwrap().push(self.id);
            self.bell.notify.notify_one();
        }
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        let mut x = self.shared.lock().unwrap();
        x.dropped = true;
        x.sock().close();
        self.ring(&mut x);
    }
}

impl AsyncRead for TcpStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let mut g = self.shared.lock().unwrap();
        let x = &mut *g;
        let over = x.over;
        let s = x.sock();
        if s.can_recv() {
            // half full or more: the app may be waiting to hear that there is room again
            let tight = s.recv_queue() * 2 >= s.recv_capacity();
            let n = s.recv_slice(buf.initialize_unfilled()).unwrap_or(0);
            buf.advance(n);
            if tight {
                self.ring(x);
            }
            return Poll::Ready(Ok(()));
        }
        if !over && matches!(s.state(), State::SynReceived | State::Established | State::FinWait1 | State::FinWait2) {
            x.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(match s.recv(|_| (0, ())) {
            Err(RecvError::Finished) => Ok(()),
            _ => Err(io::ErrorKind::ConnectionReset.into()),
        })
    }
}

impl AsyncWrite for TcpStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let mut g = self.shared.lock().unwrap();
        let x = &mut *g;
        let over = x.over;
        let s = x.sock();
        let state = s.state();
        if over || !matches!(state, State::SynReceived | State::Established | State::CloseWait) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state == State::SynReceived || !s.can_send() {
            x.writer = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let n = s.send_slice(b).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        self.ring(x);
        Poll::Ready(Ok(n))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // like shutdown(2): what is queued still goes out, then a FIN
        let mut x = self.shared.lock().unwrap();
        x.sock().close();
        self.ring(&mut x);
        Poll::Ready(Ok(()))
    }
}

// ---------- stack ----------

struct Conn {
    key: Key,
    shared: Arc<Mutex<Shared>>,
    /// Packets for it that have not been looked at.
    rx: VecDeque<Vec<u8>>,
    /// Handed to the engine.
    announced: bool,
    /// On the list to be served.
    listed: bool,
    /// When it wants to be served even if nothing happens.
    due: Option<Instant>,
    /// The stream is gone, only the app's side is open: until when that is tolerated.
    linger: Option<Instant>,
}

pub struct Stack {
    dev: Dev,
    iface: Interface,
    start: Instant,
    conns: HashMap<u64, Conn>,
    by_key: HashMap<Key, u64>,
    last_id: u64,
    /// No sockets: for pings and for packets of connections that are gone.
    none: SocketSet<'static>,
    /// To be served now.
    list: Vec<u64>,
    /// Had something to send when the device was full.
    stuck: Vec<u64>,
    due: BTreeSet<(Instant, u64)>,
    input: mpsc::Receiver<Vec<u8>>,
    accept: mpsc::UnboundedSender<TcpStream>,
    bell: Arc<Bell>,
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
    let mut dev = Dev { rx: VecDeque::new(), out: out_tx, full: false, mtu };
    let mut cfg = Config::new(HardwareAddress::Ip);
    cfg.random_seed = u64::from_le_bytes(crate::crypto::random::<8>());
    let mut iface = Interface::new(cfg, &mut dev, SInstant::ZERO);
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
        start: Instant::now(),
        conns: HashMap::new(),
        by_key: HashMap::new(),
        last_id: 0,
        none: SocketSet::new(vec![]),
        list: Vec::new(),
        stuck: Vec::new(),
        due: BTreeSet::new(),
        input: in_rx,
        accept: acc_tx,
        bell: Arc::default(),
    };
    Ok(Parts { stack, input: in_tx, output: out_rx, answers, accept: acc_rx })
}

/// Source and destination of a TCP packet, and whether it opens a connection.
fn sort(p: &[u8]) -> Option<(Key, bool)> {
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
    let key = (SocketAddr::new(src.into(), t.src_port()), SocketAddr::new(dst.into(), t.dst_port()));
    Some((key, t.syn() && !t.ack()))
}

impl Stack {
    /// smoltcp's clock.
    fn clock(&self, now: Instant) -> SInstant {
        SInstant::from_micros(now.saturating_duration_since(self.start).as_micros() as i64)
    }

    /// Takes a packet in: to its connection, a new one if it opens one.
    fn take(&mut self, p: Vec<u8>) {
        let sorted = sort(&p);
        let mut id = sorted.and_then(|(key, _)| self.by_key.get(&key).copied());
        if let Some((key, true)) = sorted {
            // A SYN. If its socket has gone past that point, the app's side is a new one that got the
            // same port; otherwise it is the same SYN once more.
            if let Some(old) = id {
                let state = self.conns.get(&old).map(|c| c.shared.lock().unwrap().sock().state());
                if !matches!(state, Some(State::Listen | State::SynReceived)) {
                    self.remove(old);
                    id = None;
                }
            }
            if id.is_none() {
                if self.conns.len() >= MAX_CONNS {
                    return;
                }
                id = self.open(key);
            }
        }
        if let Some(c) = id.and_then(|id| self.conns.get_mut(&id)) {
            c.rx.push_back(p);
            self.wants(id.unwrap_or_default());
            return;
        }
        // a ping, or a packet of a connection that is gone (it is answered with a reset)
        let now = self.clock(Instant::now());
        self.dev.rx.push_back(p);
        self.iface.poll(now, &mut self.dev, &mut self.none);
        self.dev.rx.clear();
    }

    fn open(&mut self, key: Key) -> Option<u64> {
        let mut s = Socket::new(SocketBuffer::new(vec![0u8; UP_WINDOW]), SocketBuffer::new(vec![0u8; DOWN_WINDOW]));
        s.set_keep_alive(Some(KEEP_ALIVE));
        s.set_timeout(Some(DEAD));
        s.set_nagle_enabled(false);
        // it is asked to send once per batch of packets anyway: no need for a timer
        s.set_ack_delay(None);
        s.listen((IpAddress::from(key.1.ip()), key.1.port())).ok()?;
        let mut set = SocketSet::new(Vec::with_capacity(1));
        let h = set.add(s);
        let shared = Arc::new(Mutex::new(Shared { set, h, reader: None, writer: None, over: false, dropped: false, rung: false }));
        self.last_id += 1;
        self.by_key.insert(key, self.last_id);
        self.conns.insert(self.last_id, Conn { key, shared, rx: VecDeque::new(), announced: false, listed: false, due: None, linger: None });
        Some(self.last_id)
    }

    fn remove(&mut self, id: u64) {
        let Some(c) = self.conns.remove(&id) else { return };
        if self.by_key.get(&c.key) == Some(&id) {
            self.by_key.remove(&c.key);
        }
        if let Some(t) = c.due {
            self.due.remove(&(t, id));
        }
        let wake = {
            let mut x = c.shared.lock().unwrap();
            x.over = true;
            [x.reader.take(), x.writer.take()]
        };
        wake.into_iter().flatten().for_each(Waker::wake);
    }

    fn wants(&mut self, id: u64) {
        if let Some(c) = self.conns.get_mut(&id) {
            if !std::mem::replace(&mut c.listed, true) {
                self.list.push(id);
            }
        }
    }

    /// Lets one connection work: its packets in, its answers out, its stream told.
    fn serve(&mut self, id: u64) {
        let now = Instant::now();
        let clock = self.clock(now);
        let Some(c) = self.conns.get_mut(&id) else { return };
        c.listed = false;
        let mut guard = c.shared.lock().unwrap();
        let x = &mut *guard;
        x.rung = false;
        self.dev.full = false;
        std::mem::swap(&mut self.dev.rx, &mut c.rx);
        self.iface.poll(clock, &mut self.dev, &mut x.set);
        let state = x.sock().state();
        if x.dropped && state != State::Closed {
            // Nobody reads any more: an app that still sends must hear about it. And one that never
            // closes its side does not keep the socket for ever.
            let waited = state == State::FinWait2 && now >= *c.linger.get_or_insert(now + LINGER);
            if waited || x.sock().recv_queue() > 0 {
                x.sock().abort();
                self.iface.poll(clock, &mut self.dev, &mut x.set);
            }
        }
        std::mem::swap(&mut self.dev.rx, &mut c.rx);

        let full = self.dev.full;
        let s = x.sock();
        let state = s.state();
        let gone = match state {
            // a SYN that was taken back, or that the socket did not like
            State::Listen => !full,
            // an aborted socket still has its reset to send
            State::Closed => s.remote_endpoint().is_none(),
            // The usual ten seconds in this state are for a last ACK lost on the way; here there is no way.
            State::TimeWait => !full,
            _ => false,
        };
        let open = matches!(state, State::SynReceived | State::Established | State::FinWait1 | State::FinWait2);
        let readable = s.can_recv() || !open;
        let writable = match state {
            State::SynReceived => false,
            // not for every few bytes: a quarter of the buffer at a time
            State::Established | State::CloseWait => (s.send_capacity() - s.send_queue()) * 4 >= s.send_capacity(),
            _ => true,
        };
        let wake = [if readable { x.reader.take() } else { None }, if writable { x.writer.take() } else { None }];

        let mut due = None;
        if full {
            if !std::mem::replace(&mut c.listed, true) {
                self.stuck.push(id);
            }
        } else if !gone {
            due = self.iface.poll_delay(clock, &x.set).map(|d| {
                let d = Duration::from_micros(d.total_micros()).max(Duration::from_millis(1));
                if d < Duration::from_secs(30) {
                    return now + d;
                }
                // far away it is not about seconds: let them all come at one moment, once a minute
                let t = (now + d).saturating_duration_since(self.start).as_secs();
                self.start + Duration::from_secs((t / 60 + 1) * 60)
            });
            if let Some(l) = c.linger.filter(|_| state == State::FinWait2) {
                due = Some(due.map_or(l, |d| d.min(l)));
            }
        }
        if due != c.due {
            if let Some(t) = c.due {
                self.due.remove(&(t, id));
            }
            if let Some(t) = due {
                self.due.insert((t, id));
            }
            c.due = due;
        }
        drop(guard);
        let hello = (state != State::Listen && !std::mem::replace(&mut c.announced, true))
            .then(|| TcpStream { shared: c.shared.clone(), id, bell: self.bell.clone(), src: c.key.0, dst: c.key.1 });
        wake.into_iter().flatten().for_each(Waker::wake);
        if let Some(h) = hello {
            let _ = self.accept.send(h);
        }
        if gone {
            self.remove(id);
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
            let rung = std::mem::take(&mut *self.bell.ids.lock().unwrap());
            rung.into_iter().for_each(|id| self.wants(id));
            let now = Instant::now();
            while let Some(&(t, id)) = self.due.first().filter(|d| d.0 <= now) {
                self.due.remove(&(t, id));
                if let Some(c) = self.conns.get_mut(&id) {
                    c.due = None;
                }
                self.wants(id);
            }
            if !self.stuck.is_empty() && self.dev.out.capacity() > 0 {
                self.list.append(&mut self.stuck);
            }
            if !self.list.is_empty() {
                for id in std::mem::take(&mut self.list) {
                    self.serve(id);
                }
                // the streams and the device have their turn
                tokio::task::yield_now().await;
                continue;
            }
            if self.dev.out.is_closed() {
                return Ok(());
            }
            let next = self.due.first().map(|d| d.0);
            let packet = tokio::select! {
                p = self.input.recv() => Some(p),
                _ = self.bell.notify.notified() => None,
                _ = self.dev.out.reserve(), if !self.stuck.is_empty() => None,
                _ = async { tokio::time::sleep_until(next.unwrap_or_else(Instant::now)).await }, if next.is_some() => None,
            };
            match packet {
                Some(Some(p)) => self.take(p),
                Some(None) => return Ok(()),
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    type Wires = (mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>);

    /// An "app" side: a second smoltcp stack wired to the one under test.
    struct App {
        dev: Dev,
        back: mpsc::Receiver<Vec<u8>>,
        iface: Interface,
        set: SocketSet<'static>,
    }

    impl App {
        fn new(mtu: usize) -> App {
            let (out, back) = mpsc::channel(4096);
            let mut dev = Dev { rx: VecDeque::new(), out, full: false, mtu };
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
        /// connect() and close() at once: the SYN is out, the answer meets no socket, the kernel resets it.
        async fn give_up(&mut self, port: u16, p: &mut Wires) {
            let h = self.dial(port);
            self.iface.poll(SInstant::now(), &mut self.dev, &mut self.set);
            self.set.remove(h);
            self.steps(20, p).await;
        }
        async fn steps(&mut self, n: usize, p: &mut Wires) {
            for _ in 0..n {
                self.step(p).await;
            }
        }
        fn s(&mut self, h: SocketHandle) -> &mut Socket<'static> {
            self.set.get_mut::<Socket>(h)
        }
        /// One exchange of packets with the stack.
        async fn step(&mut self, p: &mut Wires) {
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

    fn start() -> (App, Wires, mpsc::UnboundedReceiver<TcpStream>) {
        let p = new(1500).unwrap();
        tokio::spawn(p.stack.run());
        (App::new(1500), (p.input, p.output), p.accept)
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
            app.steps(50, &mut io).await;
            while let Ok(mut s) = accept.try_recv() {
                s.write_all(&s.src.port().to_be_bytes()).await.unwrap();
                seen.push(s);
            }
            app.steps(50, &mut io).await;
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

    /// connect() and close() at once, again and again, must not touch anybody else's connection
    /// (it used to end the whole program: any app could switch the VPN off this way).
    #[tokio::test]
    async fn connections_given_up_harm_nobody() {
        let (mut app, mut io, mut accept) = start();
        for round in 0..30u16 {
            app.give_up(50001, &mut io).await;
            if let Ok(mut s) = accept.try_recv() {
                assert_eq!(s.src.port(), 50001);
                let e = s.read(&mut [0u8; 8]).await.unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
            }
            // another app, the same address
            let port = 50100 + round;
            let h = app.dial(port);
            app.steps(20, &mut io).await;
            assert_eq!(app.s(h).state(), State::Established);
            let mut s = accept.try_recv().expect("announced");
            assert_eq!(s.src.port(), port);
            app.s(h).send_slice(b"mine").unwrap();
            app.steps(10, &mut io).await;
            let mut b = [0u8; 8];
            assert_eq!(s.read(&mut b).await.unwrap(), 4);
            assert!(accept.try_recv().is_err(), "a stream nobody opened");
            if round % 3 == 0 {
                app.s(h).abort(); // ports and sockets are used again in every order
            }
            app.steps(10, &mut io).await;
        }
    }

    /// The app sends everything and closes; the server ends its side before all of it was read.
    #[tokio::test]
    async fn what_the_app_sent_before_closing_arrives() {
        let (mut app, mut io, mut accept) = start();
        let h = app.dial(50300);
        app.steps(20, &mut io).await;
        let mut st = accept.try_recv().unwrap();
        st.write_all(b"bye").await.unwrap();
        st.shutdown().await.unwrap();
        let data: Vec<u8> = (0..60_000u32).map(|i| (i % 253) as u8).collect();
        let mut sent = 0;
        while sent < data.len() {
            sent += app.s(h).send_slice(&data[sent..]).unwrap();
            app.step(&mut io).await;
        }
        app.s(h).close();
        app.steps(100, &mut io).await;
        let mut got = Vec::new();
        st.read_to_end(&mut got).await.unwrap();
        assert!(got == data, "{} of {} bytes", got.len(), data.len());
    }

    /// A slow reader must get everything, however long after the other side has finished.
    #[tokio::test(start_paused = true)]
    async fn a_slow_app_gets_the_rest() {
        let (mut app, mut io, mut accept) = start();
        let h = app.dial(50400);
        app.steps(20, &mut io).await;
        let mut st = accept.try_recv().unwrap();
        let data = vec![7u8; 120_000];
        st.write_all(&data).await.unwrap();
        drop(st); // the server is done
        app.steps(50, &mut io).await;
        tokio::time::sleep(Duration::from_secs(200)).await; // the app is paused
        let mut got = 0;
        for _ in 0..3000 {
            app.step(&mut io).await;
            while app.s(h).can_recv() {
                got += app.s(h).recv(|b| (b.len(), b.len())).unwrap();
            }
        }
        assert_eq!(got, data.len());
    }

    /// Speed of the stack alone, and with many idle connections beside: `cargo test --release -p kelp-core stack_speed -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn stack_speed() {
        for idle in [0u16, 300] {
            for down in [false, true] {
                let p = new(9000).unwrap();
                tokio::spawn(p.stack.run());
                let (mut app, mut io, mut accept) = (App::new(9000), (p.input, p.output), p.accept);
                let mut others = Vec::new();
                for i in 0..idle {
                    app.dial(30000 + i);
                    if i % 20 == 19 {
                        app.steps(10, &mut io).await;
                    }
                }
                app.steps(20, &mut io).await;
                while let Ok(s) = accept.try_recv() {
                    others.push(s);
                }
                // the idle ones live in a set nobody polls: only the stack under test carries them
                let idle_set = std::mem::replace(&mut app.set, SocketSet::new(vec![]));
                let h = app.dial(29999);
                app.steps(20, &mut io).await;
                let mut st = accept.try_recv().unwrap();
                let total = 400_000_000usize;
                let t = tokio::spawn(async move {
                    let mut b = vec![0u8; 32 * 1024];
                    let mut n = 0;
                    while n < total {
                        n += if down { st.write(&b).await.unwrap() } else { st.read(&mut b).await.unwrap() };
                    }
                    st
                });
                let t0 = std::time::Instant::now();
                let junk = vec![1u8; 65536];
                let mut moved = 0usize;
                while moved < total {
                    app.step(&mut io).await;
                    let s = app.s(h);
                    if down {
                        while s.can_recv() {
                            moved += s.recv(|b| (b.len(), b.len())).unwrap();
                        }
                    } else if s.can_send() {
                        moved += s.send_slice(&junk).unwrap();
                    }
                }
                let sec = t0.elapsed().as_secs_f64();
                println!("{idle} idle beside, {}: {:.0} Mbit/s", if down { "down" } else { "up" }, total as f64 * 8.0 / sec / 1e6);
                t.abort();
                drop((others, idle_set));
            }
        }
    }
}
