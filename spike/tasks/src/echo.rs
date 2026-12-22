//! The same echo server on the prototype and on tokio: one task per connection, which holds a buffer of
//! `BUFFER` bytes while it waits. Connections go to the threads in turn, or to tokio's scheduler.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::{Builder, Handle};

use crate::net::{Error, Listener, Stream};
use crate::{Config, run, scope};

pub const BUFFER: usize = 1024;

/// Serves until the process ends. `ready` gets the addresses. With `deep`, each task once uses 40 KiB of
/// its stack, as a call into a large library does.
pub fn on_tasks(config: Config, listeners: usize, deep: bool, ready: impl FnOnce(Vec<SocketAddr>) + Send) {
    run(config, || {
        let listeners: Vec<_> = (0..listeners).map(|_| std::net::TcpListener::bind("127.0.0.1:0").expect("a port")).collect();
        ready(listeners.iter().map(|l| l.local_addr().expect("an address")).collect());
        scope(|s| {
            for listener in listeners {
                s.spawn_roomy(move || {
                    let listener = Listener::new(listener).expect("register");
                    while let Ok(connection) = listener.accept() {
                        s.spawn_anywhere(move || {
                            if deep {
                                use_40_kib();
                            }
                            // The other side reset it: nobody is left to tell.
                            _ = Stream::new(connection).and_then(|s| echo(&s));
                        });
                    }
                });
            }
        });
    });
}

#[inline(never)]
fn use_40_kib() {
    std::hint::black_box([1_u8; 40 * 1024]);
}

pub fn echo(stream: &Stream) -> Result<(), Error> {
    let mut buffer = [0; BUFFER];
    loop {
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        stream.write_all(&buffer[..n])?;
    }
}

async fn echo_async(mut stream: tokio::net::TcpStream) -> std::io::Result<()> {
    let mut buffer = [0; BUFFER];
    loop {
        let n = stream.read(&mut buffer).await?;
        if n == 0 {
            return Ok(());
        }
        stream.write_all(&buffer[..n]).await?;
    }
}

async fn bind(listeners: usize) -> (Vec<tokio::net::TcpListener>, Vec<SocketAddr>) {
    let mut all = (Vec::new(), Vec::new());
    for _ in 0..listeners {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a port");
        all.1.push(listener.local_addr().expect("an address"));
        all.0.push(listener);
    }
    all
}

/// tokio as most programs use it: tasks move between threads.
pub fn on_tokio(threads: usize, listeners: usize, ready: impl FnOnce(Vec<SocketAddr>)) {
    Builder::new_multi_thread().worker_threads(threads).enable_io().build().expect("a runtime").block_on(async {
        let (listeners, addresses) = bind(listeners).await;
        ready(addresses);
        for listener in listeners {
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        stream.set_nodelay(true)?;
                        echo_async(stream).await
                    });
                }
            });
        }
        std::future::pending::<()>().await;
    });
}

/// tokio in the prototype's shape, one runtime per thread and no task moves: what is left between the two
/// is stacks against futures.
pub fn on_tokio_per_core(threads: usize, listeners: usize, ready: impl FnOnce(Vec<SocketAddr>)) {
    let runtime = || Builder::new_current_thread().enable_io().build().expect("a runtime");
    let first = runtime();
    let mut handles: Vec<Handle> = vec![first.handle().clone()];
    for _ in 1..threads {
        let runtime = runtime();
        handles.push(runtime.handle().clone());
        std::thread::spawn(move || runtime.block_on(std::future::pending::<()>()));
    }
    let next = Arc::new((handles, AtomicUsize::new(0)));
    first.block_on(async {
        let (listeners, addresses) = bind(listeners).await;
        ready(addresses);
        for listener in listeners {
            let next = Arc::clone(&next);
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let Ok(stream) = stream.into_std() else { continue };
                    next.0[next.1.fetch_add(1, Ordering::Relaxed) % threads].spawn(async move {
                        stream.set_nodelay(true)?;
                        echo_async(tokio::net::TcpStream::from_std(stream)?).await
                    });
                }
            });
        }
        std::future::pending::<()>().await;
    });
}
