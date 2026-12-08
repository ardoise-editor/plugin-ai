//! A running `claude`.

use std::path::Path;
use std::process::Command;

use super::accounts::Account;
use super::protocol;
use crate::agent::Event;
use crate::process::{Heard, Process};

pub enum Said {
    Event(Event),
    /// It ended, with the last lines of its error output.
    Ended(String),
}

/// Starts `claude` in `folder`; `heard` is told what it says, on a thread of
/// its own.
pub fn start(
    account: &Account,
    folder: &Path,
    arguments: &[String],
    mut heard: impl FnMut(Said) + Send + 'static,
) -> Result<Process, String> {
    let mut command = Command::new(account.program());
    command.args(arguments).current_dir(folder);
    account.apply(&mut command);
    Process::start(command, move |said| match said {
        Heard::Line(line) => {
            for event in protocol::parse(&line) {
                heard(Said::Event(event));
            }
        }
        Heard::Ended(errors) => heard(Said::Ended(errors)),
    })
}
