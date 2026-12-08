//! A program the plugin talks to, a line at a time: what is sent on its
//! standard input, what it says on its output, and its end.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

pub enum Heard {
    Line(String),
    /// It ended, with the last lines of its error output.
    Ended(String),
}

pub struct Process {
    stdin: Mutex<Option<ChildStdin>>,
    child: Arc<Mutex<Child>>,
}

/// The last lines of the error output kept.
const ERRORS: usize = 12;
/// How long a program has to end once asked to.
const GRACE: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(20);

/// The lines of a pipe. One that isn't UTF-8 is read as well as it can be:
/// what comes after it matters.
fn lines(pipe: impl Read) -> impl Iterator<Item = String> {
    BufReader::new(pipe)
        .split(b'\n')
        .map_while(Result::ok)
        .map(|line| {
            String::from_utf8_lossy(&line)
                .trim_end_matches('\r')
                .to_string()
        })
}

/// Whether it still runs.
fn runs(child: &Mutex<Child>) -> bool {
    child
        .lock()
        .is_ok_and(|mut child| matches!(child.try_wait(), Ok(None)))
}

fn ends_within(child: &Mutex<Child>, most: Duration) -> bool {
    let start = Instant::now();
    while runs(child) {
        if start.elapsed() > most {
            return false;
        }
        std::thread::sleep(LOOK);
    }
    true
}

/// Asks a program to end, with what it started, then forces it.
fn kill(child: &Arc<Mutex<Child>>) {
    // While the lock is held and it runs, its number is its own.
    #[cfg(unix)]
    fn signal(child: &Mutex<Child>, signal: i32) -> bool {
        let Ok(mut child) = child.lock() else {
            return false;
        };
        let running = matches!(child.try_wait(), Ok(None));
        if running {
            // SAFETY: a signal to a process group has no memory effect.
            unsafe { libc::killpg(child.id() as i32, signal) };
        }
        running
    }
    #[cfg(unix)]
    if signal(child, libc::SIGTERM) {
        let child = child.clone();
        std::thread::spawn(move || {
            if !ends_within(&child, GRACE) {
                signal(&child, libc::SIGKILL);
            }
        });
    }
    #[cfg(not(unix))]
    if let Ok(mut child) = child.lock() {
        let _ = child.kill();
    }
}

impl Process {
    /// Starts a command; `heard` is told what it says, on a thread of its
    /// own.
    pub fn start(
        mut command: Command,
        mut heard: impl FnMut(Heard) + Send + 'static,
    ) -> Result<Process, String> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("{} : {e}", command.get_program().to_string_lossy()))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("no output")?;
        let stderr = child.stderr.take();
        // Only its last lines are ever shown.
        let last: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let kept = last.clone();
        let errors = std::thread::spawn(move || {
            for line in stderr.into_iter().flat_map(lines) {
                if let Ok(mut kept) = kept.lock() {
                    if !line.trim().is_empty() || !kept.is_empty() {
                        kept.push_back(line);
                    }
                    while kept.len() > ERRORS {
                        kept.pop_front();
                    }
                }
            }
        });
        let child = Arc::new(Mutex::new(child));
        let waited = child.clone();
        std::thread::spawn(move || {
            for line in lines(stdout) {
                heard(Heard::Line(line));
            }
            // It can say nothing more: it ends, by itself or not. The lock is
            // never held while waiting: `end` needs it.
            if !ends_within(&waited, GRACE) {
                kill(&waited);
                while !ends_within(&waited, GRACE) {}
            }
            // What it started may hold its error output open.
            let start = Instant::now();
            while !errors.is_finished() && start.elapsed() < LOOK * 25 {
                std::thread::sleep(LOOK);
            }
            let last = last.lock().map(|l| l.iter().cloned().collect::<Vec<_>>());
            let last = last.unwrap_or_default().join("\n");
            heard(Heard::Ended(last.trim().to_string()));
        });
        Ok(Process {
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

    /// It is asked to end, then forced, with what it started.
    pub fn end(&self) {
        if let Ok(mut stdin) = self.stdin.lock() {
            stdin.take();
        }
        kill(&self.child);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};

    fn start(script: &str) -> (Process, Receiver<Heard>) {
        let (said, heard) = channel();
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let process = Process::start(command, move |h| {
            let _ = said.send(h);
        });
        (process.unwrap(), heard)
    }

    fn next(heard: &Receiver<Heard>) -> String {
        match heard.recv_timeout(Duration::from_secs(10)).unwrap() {
            Heard::Line(line) => format!("line {line}"),
            Heard::Ended(errors) => format!("end {errors}"),
        }
    }

    #[test]
    fn a_line_that_is_not_utf8_hides_nothing_after_it() {
        let (_process, heard) = start("printf 'caf\\351\\nnext\\n'");
        assert_eq!(next(&heard), "line caf\u{fffd}");
        assert_eq!(next(&heard), "line next");
        assert_eq!(next(&heard), "end ");
    }

    #[test]
    fn it_ends_even_when_it_says_nothing_more_or_does_not_want_to() {
        // Its output is closed and it goes on.
        let (_process, heard) = start("exec >&-; sleep 60");
        assert_eq!(next(&heard), "end ");
        // It ignores being asked.
        let (process, heard) = start("trap '' TERM; echo ready; while :; do sleep 1; done");
        assert_eq!(next(&heard), "line ready");
        process.end();
        assert_eq!(next(&heard), "end ");
    }

    #[test]
    fn the_last_lines_of_its_errors_are_told() {
        let (_process, heard) = start("seq 1 5000 >&2");
        let end = next(&heard);
        assert!(
            end.starts_with("end 4989\n") && end.ends_with("\n5000"),
            "{end}"
        );
    }
}
