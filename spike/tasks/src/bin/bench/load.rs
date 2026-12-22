//! The clients: the same for every server, and with neither runtime in them.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use rok_task_spike::poll::Poller;

const MESSAGE: usize = 64;

/// Local ports below the ones the system hands out, so that other programs don't run out of them. Each is
/// used once for each of the server's ports.
const PORTS: std::ops::Range<u16> = 20_000..45_000;

/// Connections that each got one answer. They are reset when dropped, so none waits in `TIME_WAIT`.
pub fn connect(ports: &[u16], count: usize) -> Vec<TcpStream> {
    let mut pairs = PORTS.flat_map(|local| ports.iter().map(move |&port| (local, port)));
    let mut streams = Vec::with_capacity(count);
    while streams.len() < count {
        // Few enough that the listeners' queues of 128 hold them.
        let new = streams.len();
        while streams.len() < count.min(new + 256) {
            let (local, port) = pairs.next().expect("enough free ports");
            match connect_from(local, port) {
                Ok(stream) => streams.push(stream),
                // Another program has it, or an earlier call. Linux says the second in its own way.
                Err(e) if matches!(e.kind(), io::ErrorKind::AddrInUse | io::ErrorKind::AddrNotAvailable) => {}
                Err(e) => panic!("connection {}: {e}", streams.len()),
            }
        }
        for stream in &mut streams[new..] {
            stream.write_all(&[7; MESSAGE]).expect("send");
        }
        for stream in &mut streams[new..] {
            stream.read_exact(&mut [0; MESSAGE]).expect("an answer");
        }
    }
    streams
}

fn address(port: u16) -> libc::sockaddr_in {
    // SAFETY: zeros are valid for every field.
    let mut address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    address.sin_family = libc::sa_family_t::try_from(libc::AF_INET).expect("small");
    address.sin_port = port.to_be();
    address.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
    address
}

fn connect_from(local: u16, port: u16) -> io::Result<TcpStream> {
    let check = |result: i32| if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) };
    let size = |n: usize| libc::socklen_t::try_from(n).expect("small");
    let (on, linger) = (1_i32, libc::linger { l_onoff: 1, l_linger: 0 });
    let (from, to) = (address(local), address(port));
    // SAFETY: each pointer is to a live value of the size that is given with it.
    unsafe {
        let socket = OwnedFd::from_raw_fd(check(libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0))?);
        let fd = socket.as_raw_fd();
        // Several connections share a local port, each to another port of the server.
        check(libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_REUSEPORT, (&raw const on).cast(), size(4)))?;
        check(libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_LINGER, (&raw const linger).cast(), size(size_of_val(&linger))))?;
        check(libc::setsockopt(fd, libc::IPPROTO_TCP, libc::TCP_NODELAY, (&raw const on).cast(), size(4)))?;
        check(libc::bind(fd, (&raw const from).cast(), size(size_of_val(&from))))?;
        check(libc::connect(fd, (&raw const to).cast(), size(size_of_val(&to))))?;
        Ok(TcpStream::from(socket))
    }
}

struct Client {
    stream: TcpStream,
    got: usize,
    /// When the request that is under way should have been sent.
    due: Option<Instant>,
    late: VecDeque<Instant>,
}

impl Client {
    fn send(&mut self, due: Instant) {
        self.due = Some(due);
        self.stream.write_all(&[7; MESSAGE]).expect("64 bytes fit");
    }
}

/// Every latency in the `time` after `warm_up`, in nanoseconds, sorted. `watch` runs meanwhile.
///
/// With a `rate`, requests are due at fixed times, on one connection after the other, and a latency counts
/// from when the request was due: a server that stalls pays for all that it held up. Its threads never sleep.
pub fn run(streams: Vec<TcpStream>, threads: usize, rate: u64, warm_up: Duration, time: Duration, watch: impl FnOnce()) -> Vec<u32> {
    let mut parts: Vec<Vec<TcpStream>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, stream) in streams.into_iter().enumerate() {
        parts[i % threads].push(stream);
    }
    let start = Instant::now();
    let window = start + warm_up..start + warm_up + time;
    let gap = (rate > 0).then(|| Duration::from_nanos(1_000_000_000 * threads as u64 / rate));
    std::thread::scope(|scope| {
        let window = &window;
        let workers: Vec<_> = parts.into_iter().map(|part| scope.spawn(move || work(part, gap, start, window))).collect();
        watch();
        let mut all: Vec<u32> = workers.into_iter().flat_map(|w| w.join().expect("a load thread")).collect();
        all.sort_unstable();
        assert!(!all.is_empty(), "no answer in the window");
        all
    })
}

fn work(streams: Vec<TcpStream>, gap: Option<Duration>, start: Instant, window: &std::ops::Range<Instant>) -> Vec<u32> {
    let poller = Poller::new().expect("a poller");
    let mut latencies = Vec::with_capacity(1 << 20);
    let mut clients: Vec<_> = streams.into_iter().map(|stream| Client { stream, got: 0, due: None, late: VecDeque::new() }).collect();
    for (i, client) in clients.iter_mut().enumerate() {
        client.stream.set_nonblocking(true).expect("a socket");
        poller.add(client.stream.as_raw_fd(), i + 1).expect("register");
        if gap.is_none() {
            client.send(Instant::now());
        }
    }
    let (mut next, mut turn) = (start, 0);
    loop {
        let mut now = Instant::now();
        if now >= window.end {
            return latencies;
        }
        if let Some(gap) = gap {
            while next <= now {
                let client = &mut clients[turn];
                if client.due.is_some() {
                    client.late.push_back(next)
                } else {
                    client.send(next)
                }
                next += gap;
                turn = (turn + 1) % clients.len();
            }
        }
        let timeout = if gap.is_some() { Duration::ZERO } else { Duration::from_millis(1) };
        poller
            .wait(Some(timeout), |event| {
                let client = &mut clients[event.token - 1];
                if !event.read {
                    return;
                }
                match client.stream.read(&mut [0; MESSAGE]) {
                    Ok(0) => panic!("the server closed a connection"),
                    Ok(n) => client.got += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                    Err(e) => panic!("{e}"),
                }
                if client.got < MESSAGE {
                    return;
                }
                client.got = 0;
                now = Instant::now();
                let due = client.due.take().expect("an answer to a request");
                if window.contains(&now) {
                    latencies.push(u32::try_from((now - due).as_nanos()).unwrap_or(u32::MAX));
                }
                if gap.is_none() {
                    client.send(now);
                } else if let Some(due) = client.late.pop_front() {
                    client.send(due);
                }
            })
            .expect("the poller works");
    }
}
