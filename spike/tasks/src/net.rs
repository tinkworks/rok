//! TCP for tasks: calls that look blocking, and park only the task.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;

use crate::poll::Event;
use crate::sched::{self, Cancelled, TaskPtr};

#[derive(Debug)]
pub enum Error {
    /// The task's scope was cancelled. Return, and drop what you hold on the way.
    Cancelled,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<Cancelled> for Error {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

#[derive(Default)]
struct Direction {
    ready: Cell<bool>,
    closed: Cell<bool>,
    waiting: Cell<Option<TaskPtr>>,
}

impl Direction {
    fn wait(&self) -> Result<(), Cancelled> {
        while !self.ready.get() && !self.closed.get() {
            self.waiting.set(Some(sched::current()));
            let result = sched::park();
            self.waiting.set(None);
            result?;
        }
        sched::spend()
    }

    fn open(&self, closed: bool) {
        self.ready.set(true);
        if closed {
            self.closed.set(true);
        }
        if let Some(task) = self.waiting.get() {
            sched::wake_local(task);
        }
    }
}

/// What the poller's token points to. Boxed, so a socket can move while it is registered.
#[derive(Default)]
pub(crate) struct Source {
    read: Direction,
    write: Direction,
}

impl Source {
    pub(crate) fn on(&self, event: &Event) {
        if event.read {
            self.read.open(event.read_closed);
        }
        if event.write {
            self.write.open(event.write_closed);
        }
    }

    fn register(fd: &impl AsRawFd) -> io::Result<Box<Self>> {
        let source = Box::<Self>::default();
        sched::with(|s| s.poller.add(fd.as_raw_fd(), std::ptr::from_ref(&*source) as usize))?;
        Ok(source)
    }
}

/// Belongs to the scheduler it was made on: `Source` isn't `Sync`, and the box makes it not `Send`.
pub struct Stream {
    // Closed first: that is what takes `source`'s address out of the poller.
    inner: TcpStream,
    source: Box<Source>,
    _here: std::marker::PhantomData<*const ()>,
}

pub struct Listener {
    inner: TcpListener,
    source: Box<Source>,
    _here: std::marker::PhantomData<*const ()>,
}

impl Listener {
    pub fn bind(address: impl ToSocketAddrs) -> Result<Self, Error> {
        Self::new(TcpListener::bind(address)?)
    }

    /// Registers the listener with this scheduler.
    pub fn new(inner: TcpListener) -> Result<Self, Error> {
        inner.set_nonblocking(true)?;
        Ok(Self { source: Source::register(&inner)?, inner, _here: std::marker::PhantomData })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    /// The next connection, not yet registered anywhere, so it can go to a task on another scheduler.
    pub fn accept(&self) -> Result<TcpStream, Error> {
        loop {
            self.source.read.wait()?;
            match self.inner.accept() {
                Ok((stream, _)) => return Ok(stream),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.source.read.ready.set(false),
                Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Stream {
    /// Registers the connection with this scheduler.
    pub fn new(inner: TcpStream) -> Result<Self, Error> {
        inner.set_nonblocking(true)?;
        inner.set_nodelay(true)?;
        Ok(Self { source: Source::register(&inner)?, inner, _here: std::marker::PhantomData })
    }

    /// Reads what there is, at least one byte. 0 when the other side is done.
    pub fn read(&self, buffer: &mut [u8]) -> Result<usize, Error> {
        loop {
            self.source.read.wait()?;
            match (&self.inner).read(buffer) {
                Ok(n) => {
                    // Fewer bytes than asked for: the socket is empty, and new bytes are a new event.
                    if n < buffer.len() {
                        self.source.read.ready.set(false);
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.source.read.ready.set(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub fn write_all(&self, mut bytes: &[u8]) -> Result<(), Error> {
        while !bytes.is_empty() {
            self.source.write.wait()?;
            match (&self.inner).write(bytes) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.source.write.ready.set(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}
