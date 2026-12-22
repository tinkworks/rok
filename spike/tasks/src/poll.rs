//! What a scheduler waits on: kqueue or epoll, edge-triggered, each descriptor registered once for both
//! directions, as tokio does.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::Duration;

const BATCH: usize = 256;

pub struct Event {
    /// What `add` was given. Never 0: a wake-up isn't reported.
    pub token: usize,
    pub read: bool,
    pub write: bool,
    /// The other side is done or gone: reads (or writes) never block again.
    pub read_closed: bool,
    pub write_closed: bool,
}

pub struct Poller {
    queue: Arc<OwnedFd>,
    #[cfg(target_os = "linux")]
    waker: Arc<OwnedFd>,
}

/// Ends a `wait` from another thread.
#[derive(Clone)]
pub struct Waker(Arc<OwnedFd>);

fn check(result: i32) -> io::Result<i32> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

fn owned(result: i32) -> io::Result<Arc<OwnedFd>> {
    let fd = check(result)?;
    // SAFETY: the system just made it, and nothing else holds it.
    Ok(Arc::new(unsafe { OwnedFd::from_raw_fd(fd) }))
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;

    fn change(ident: usize, filter: i16, flags: u16, fflags: u32, token: usize) -> libc::kevent {
        libc::kevent { ident, filter, flags, fflags, data: 0, udata: token as *mut _ }
    }

    fn submit(queue: &OwnedFd, changes: &[libc::kevent]) -> io::Result<()> {
        let n = i32::try_from(changes.len()).expect("a few changes");
        // SAFETY: `changes` holds `n` entries; no events are asked for.
        check(unsafe { libc::kevent(queue.as_raw_fd(), changes.as_ptr(), n, std::ptr::null_mut(), 0, std::ptr::null()) })?;
        Ok(())
    }

    impl Poller {
        pub fn new() -> io::Result<Self> {
            // SAFETY: takes nothing.
            let queue = owned(unsafe { libc::kqueue() })?;
            submit(&queue, &[change(0, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0, 0)])?;
            Ok(Self { queue })
        }

        pub fn waker(&self) -> Waker {
            Waker(Arc::clone(&self.queue))
        }

        pub fn add(&self, fd: RawFd, token: usize) -> io::Result<()> {
            let ident = usize::try_from(fd).expect("an open descriptor");
            let flags = libc::EV_ADD | libc::EV_CLEAR;
            submit(&self.queue, &[change(ident, libc::EVFILT_READ, flags, 0, token), change(ident, libc::EVFILT_WRITE, flags, 0, token)])
        }

        pub fn wait(&self, timeout: Option<Duration>, mut each: impl FnMut(Event)) -> io::Result<()> {
            let mut events = [const { std::mem::MaybeUninit::<libc::kevent>::uninit() }; BATCH];
            let time =
                timeout.map(|t| libc::timespec { tv_sec: t.as_secs().try_into().unwrap_or(i64::MAX), tv_nsec: t.subsec_nanos().into() });
            let time = time.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
            // SAFETY: `events` has room for `BATCH`, and `time` is null or lives until the call ends.
            let n = unsafe { libc::kevent(self.queue.as_raw_fd(), std::ptr::null(), 0, events.as_mut_ptr().cast(), BATCH as i32, time) };
            for event in &events[..ready(n)?] {
                // SAFETY: the system filled the first `n`.
                let event = unsafe { event.assume_init_ref() };
                if event.udata.is_null() {
                    continue;
                }
                let (read, end) = (event.filter == libc::EVFILT_READ, event.flags & libc::EV_EOF != 0);
                each(Event { token: event.udata as usize, read, write: !read, read_closed: read && end, write_closed: !read && end });
            }
            Ok(())
        }
    }

    impl Waker {
        pub fn wake(&self) {
            submit(&self.0, &[change(0, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER, 0)]).expect("wake a scheduler");
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use super::*;

    impl Poller {
        pub fn new() -> io::Result<Self> {
            // SAFETY: both take only numbers.
            let (queue, waker) = unsafe {
                (owned(libc::epoll_create1(libc::EPOLL_CLOEXEC))?, owned(libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK))?)
            };
            let poller = Self { queue, waker };
            poller.register(poller.waker.as_raw_fd(), 0, libc::EPOLLIN)?;
            Ok(poller)
        }

        pub fn waker(&self) -> Waker {
            Waker(Arc::clone(&self.waker))
        }

        fn register(&self, fd: RawFd, token: usize, events: i32) -> io::Result<()> {
            let mut event = libc::epoll_event { events: (events | libc::EPOLLET) as u32, u64: token as u64 };
            // SAFETY: `event` lives until the call ends.
            check(unsafe { libc::epoll_ctl(self.queue.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &raw mut event) })?;
            Ok(())
        }

        pub fn add(&self, fd: RawFd, token: usize) -> io::Result<()> {
            self.register(fd, token, libc::EPOLLIN | libc::EPOLLOUT | libc::EPOLLRDHUP)
        }

        pub fn wait(&self, timeout: Option<Duration>, mut each: impl FnMut(Event)) -> io::Result<()> {
            let mut events = [const { std::mem::MaybeUninit::<libc::epoll_event>::uninit() }; BATCH];
            let time = timeout.map_or(-1, |t| i32::try_from(t.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX));
            // SAFETY: `events` has room for `BATCH`.
            let n = unsafe { libc::epoll_wait(self.queue.as_raw_fd(), events.as_mut_ptr().cast(), BATCH as i32, time) };
            for event in &events[..ready(n)?] {
                // SAFETY: the system filled the first `n`.
                let event = unsafe { event.assume_init() };
                if event.u64 == 0 {
                    continue;
                }
                let has = |bits: i32| event.events & bits as u32 != 0;
                let gone = has(libc::EPOLLHUP | libc::EPOLLERR);
                each(Event {
                    token: event.u64 as usize,
                    read: has(libc::EPOLLIN | libc::EPOLLRDHUP) || gone,
                    write: has(libc::EPOLLOUT) || gone,
                    read_closed: has(libc::EPOLLRDHUP) || gone,
                    write_closed: gone,
                });
            }
            Ok(())
        }
    }

    impl Waker {
        pub fn wake(&self) {
            let one = 1_u64;
            // SAFETY: 8 bytes of a live number. It fails only when the count is full, which wakes too.
            unsafe { libc::write(self.0.as_raw_fd(), (&raw const one).cast(), 8) };
        }
    }
}

/// The number of events, 0 when a signal ended the wait.
fn ready(n: i32) -> io::Result<usize> {
    match check(n) {
        Ok(n) => Ok(usize::try_from(n).expect("not negative")),
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Ok(0),
        Err(e) => Err(e),
    }
}
