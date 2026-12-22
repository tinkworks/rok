//! What the client sent and the server hasn't handled. A thread of its own fills it, so the client never waits
//! to send an edit, and a request can be cancelled while it runs.

use std::io::{self, BufRead};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use super::wire::{self, Cancel, Message};
use crate::cli::json::Json;

pub(super) enum Incoming {
    Message(Message),
    /// The client closed its end. Nothing comes after.
    Gone,
    /// What came can't be read, nor anything after it.
    Failed(io::Error),
}

#[derive(Default)]
pub(super) struct Inbox {
    state: Mutex<State>,
    ready: Condvar,
    /// The queue isn't empty. For those who ask often: they need no lock, and may hear of it a moment late.
    waiting: AtomicBool,
}

#[derive(Default)]
struct State {
    queue: Vec<Incoming>,
    /// The requests without an answer.
    open: Vec<(Json, Cancel)>,
}

impl Inbox {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads messages until the client is gone or says `exit`.
    pub(super) fn fill(&self, mut input: impl BufRead) {
        loop {
            let incoming = match wire::read_frame(&mut input) {
                Ok(Some(body)) => Incoming::Message(wire::parse(&body)),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => Incoming::Failed(e),
                // Closed, or a pipe or socket that is broken.
                Ok(None) | Err(_) => Incoming::Gone,
            };
            let last = match &incoming {
                Incoming::Message(Message::Notification { method, .. }) => method == "exit",
                Incoming::Message(_) => false,
                Incoming::Gone | Incoming::Failed(_) => true,
            };
            self.push(incoming);
            if last {
                return;
            }
        }
    }

    fn push(&self, incoming: Incoming) {
        let mut state = self.lock();
        match &incoming {
            Incoming::Message(Message::Request { id, cancel, .. }) => state.open.push((id.clone(), cancel.clone())),
            Incoming::Message(Message::Notification { method, params }) if method == "$/cancelRequest" => {
                // One that has its answer already is nobody's mistake.
                for (_, cancel) in state.open.iter().filter(|(id, _)| Some(id) == params.get("id")) {
                    cancel.cancel();
                }
                return;
            }
            _ => {}
        }
        state.queue.push(incoming);
        self.waiting.store(true, Ordering::Relaxed);
        self.ready.notify_one();
    }

    /// Takes everything that has come. With `wait`, there is at least one.
    pub(super) fn take(&self, wait: bool) -> Vec<Incoming> {
        let state = self.lock();
        let mut state = self.ready.wait_while(state, |s| wait && s.queue.is_empty()).unwrap_or_else(PoisonError::into_inner);
        self.waiting.store(false, Ordering::Relaxed);
        std::mem::take(&mut state.queue)
    }

    /// Whether something has come that nobody took.
    pub(super) fn is_waiting(&self) -> bool {
        self.waiting.load(Ordering::Relaxed)
    }

    /// The request has its answer.
    pub(super) fn answered(&self, id: &Json) {
        let mut state = self.lock();
        if let Some(at) = state.open.iter().position(|(open, _)| open == id) {
            state.open.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_cancelled_while_it_waits_or_runs_and_no_other() {
        let inbox = Inbox::default();
        let send = |body: &str| {
            let mut frame = Vec::new();
            wire::write_frame(&mut frame, &crate::cli::json::parse(body).unwrap()).unwrap();
            inbox.fill(&*frame);
        };
        for id in ["1", "\"1\"", "2"] {
            send(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"m"}}"#));
        }
        let cancels: Vec<Cancel> = inbox
            .take(true)
            .into_iter()
            .filter_map(|m| if let Incoming::Message(Message::Request { cancel, .. }) = m { Some(cancel) } else { None })
            .collect();
        inbox.answered(&Json::from(2));
        for id in ["\"1\"", "2", "3", "null"] {
            send(&format!(r#"{{"jsonrpc":"2.0","method":"$/cancelRequest","params":{{"id":{id}}}}}"#));
        }
        assert_eq!(cancels.iter().map(Cancel::cancelled).collect::<Vec<_>>(), [false, true, false]);
        assert!(inbox.take(false).iter().all(|m| matches!(m, Incoming::Gone)));
    }
}
