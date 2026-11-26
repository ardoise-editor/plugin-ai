//! A running `claude`: what is sent on its standard input, what it says on
//! its output, and its end.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::accounts::Account;
use super::protocol::{self, Event};

pub enum Said {
    Event(Event),
    /// It ended, with the last lines of its error output.
    Ended(String),
}

pub struct Claude {
    stdin: Mutex<Option<ChildStdin>>,
    child: Arc<Mutex<Child>>,
}

impl Claude {
    /// Starts `claude` in `folder`; `heard` is told what it says, on a
    /// thread of its own.
    pub fn start(
        account: &Account,
        folder: &Path,
        arguments: &[String],
        mut heard: impl FnMut(Said) + Send + 'static,
    ) -> Result<Claude, String> {
        let program = account.program();
        let mut command = Command::new(&program);
        command
            .args(arguments)
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        account.apply(&mut command);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("{} : {e}", program.display()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no output")?;
        let stderr = child.stderr.take();
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = stderr {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            let lines: Vec<&str> = text.trim().lines().collect();
            lines[lines.len().saturating_sub(12)..].join("\n")
        });
        let child = Arc::new(Mutex::new(child));
        let waited = child.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                for event in protocol::parse(&line) {
                    heard(Said::Event(event));
                }
            }
            if let Ok(mut child) = waited.lock() {
                let _ = child.wait();
            }
            heard(Said::Ended(errors.join().unwrap_or_default()));
        });
        Ok(Claude {
            stdin: Mutex::new(stdin),
            child,
        })
    }

    pub fn send(&self, message: &Value) -> Result<(), String> {
        let mut stdin = self.stdin.lock().map_err(|_| "poisoned")?;
        let pipe = stdin.as_mut().ok_or("closed")?;
        writeln!(pipe, "{message}")
            .and_then(|()| pipe.flush())
            .map_err(|e| e.to_string())
    }
}

impl Drop for Claude {
    /// It is asked to end, then forced, with what it started.
    fn drop(&mut self) {
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
        #[cfg(unix)]
        {
            let child = self.child.clone();
            // The reader holds the lock only once the output is over.
            let running = child
                .try_lock()
                .map(|mut c| matches!(c.try_wait(), Ok(None)).then(|| c.id() as i32));
            let running = running.ok().flatten();
            if let Some(group) = running {
                // SAFETY: a signal to a process group has no memory effect.
                unsafe { libc::killpg(group, libc::SIGTERM) };
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    if let Ok(mut c) = child.try_lock() {
                        if matches!(c.try_wait(), Ok(None)) {
                            // SAFETY: as above.
                            unsafe { libc::killpg(group, libc::SIGKILL) };
                        }
                    }
                });
            }
        }
        #[cfg(not(unix))]
        if let Ok(mut child) = self.child.try_lock() {
            let _ = child.kill();
        }
    }
}
