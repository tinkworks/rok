//! The language server: the Language Server Protocol 3.18 on the compiler's own queries (docs/lsp.md).
//!
//! One thread reads messages and another handles them, so a client never waits to send an edit. The second
//! takes everything that has come at once, makes the edits, and only then looks for what is wrong: edits in
//! quick succession are one, and a message that comes meanwhile stops the search.

// Offsets, positions and lengths come from the client: checked math only.
#![deny(clippy::arithmetic_side_effects)]

mod actions;
mod buffer;
mod features;
mod inbox;
mod position;
mod server;
#[cfg(test)]
#[expect(clippy::arithmetic_side_effects, reason = "a test that overflows fails")]
mod tests;
mod uri;
mod wire;
mod workspace;

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use inbox::{Inbox, Incoming};
use server::Server;
use wire::Message;

/// How a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The client said `shutdown` and `exit`: the protocol's exit code 0.
    Exit,
    /// The client said `exit` alone: the protocol's exit code 1.
    NoShutdown,
    /// The client closed the connection, or broke it.
    Gone,
}

/// Serves one client until it is done. An error is input after which nothing more can be read; any other bad
/// message gets an error answer or a line in the client's log.
///
/// `input` is read on a thread of its own. If the client closes only `output`, that thread stays until
/// `input` ends or the process does.
pub fn run(input: impl Read + Send + 'static, output: impl Write) -> io::Result<End> {
    let inbox = Arc::new(Inbox::default());
    let fill = Arc::clone(&inbox);
    std::thread::Builder::new().name("lsp-input".into()).spawn(move || fill.fill(BufReader::new(input)))?;
    match serve(&inbox, &mut BufWriter::new(output)) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(End::Gone),
        end => end,
    }
}

/// How long the search for errors goes on after a message has come, once one was stopped. It doubles each time one is
/// stopped again, so that messages without a pause can't put it off for ever.
const PATIENCE: Duration = Duration::from_millis(5);

fn serve(inbox: &Inbox, output: &mut impl Write) -> io::Result<End> {
    let mut server = Server::new();
    let mut patience = Duration::ZERO;
    loop {
        for incoming in inbox.take(!server.is_busy()) {
            let message = match incoming {
                Incoming::Message(message) => message,
                Incoming::Gone => return Ok(End::Gone),
                Incoming::Failed(e) => return Err(e),
            };
            let request = if let Message::Request { id, .. } = &message { Some(id.clone()) } else { None };
            let end = server.handle(message);
            if let Some(id) = request {
                inbox.answered(&id);
            }
            send(&mut server, output)?;
            if let Some(end) = end {
                return Ok(end);
            }
        }
        let start = Instant::now();
        let done = server.work(&|| !inbox.is_waiting() || start.elapsed() < patience);
        patience = if done { Duration::ZERO } else { patience.saturating_mul(2).max(PATIENCE) };
        send(&mut server, output)?;
    }
}

fn send(server: &mut Server, output: &mut impl Write) -> io::Result<()> {
    if server.out.is_empty() {
        return Ok(());
    }
    for message in server.out.drain(..) {
        wire::write_frame(output, &message)?;
    }
    output.flush()
}
