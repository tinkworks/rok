//! `rok lsp`: the language server (src/lsp, docs/lsp.md) on standard input and output.

use std::io;

use super::args::{Arg, Args, Kind};
use super::{Command, Exit, Run, complain};
use crate::lsp::{self, End};

pub(super) static COMMAND: Command = Command {
    name: "lsp",
    summary: "Serves an editor as a language server, over standard input and output.",
    details: "Speaks the Language Server Protocol 3.18: the errors of `rok check` while you type, quick fixes and formatting. It writes to \
              no file. An editor starts it. Exits 0 when the editor ends the session or closes the connection, 1 when it says `exit` without \
              `shutdown`, and 4 when what comes is not the protocol.",
    args: &[Arg { name: "stdio", help: "Changes nothing: some editors always say so", kind: Kind::Flag }],
    run: Run::Server(run),
};

fn run(_: &Args) -> Exit {
    match lsp::run(io::stdin(), io::stdout().lock()) {
        Ok(End::Exit | End::Gone) => Exit::Done,
        // As the protocol wants it.
        Ok(End::NoShutdown) => Exit::No,
        Err(e) => {
            complain(&format!("rok lsp: {e}"));
            Exit::Input
        }
    }
}
