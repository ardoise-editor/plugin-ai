//! The connection to a running agent: the requests made to it, answered or
//! not, and what it says and asks by itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use super::agents::AcpAgent;
use super::protocol::{About, Failure, AUTH_REQUIRED, GONE, UNKNOWN_METHOD};
use crate::process::{Heard, Process};

/// What the agent says by itself.
pub enum Said {
    /// Something of a conversation.
    Update { session: String, update: Value },
    /// A permission it asks, to be answered with this id.
    Ask { id: Value, params: Value },
    /// It asks no more.
    Cancelled(Value),
    /// It ended, with the last lines of its error output.
    Ended(String),
}

/// The requests that wait, by id (none: the agent ended).
type Waiting = Arc<Mutex<Option<HashMap<u64, Sender<Result<Value, Failure>>>>>>;

pub struct Link {
    process: Arc<Process>,
    waiting: Waiting,
    next: AtomicU64,
    /// What it said of itself, once connected.
    pub about: OnceLock<About>,
}

impl Link {
    /// Starts an agent in `folder`; `heard` is told what it says, on a thread
    /// of its own.
    pub fn start(
        agent: &AcpAgent,
        folders: &[PathBuf],
        folder: &Path,
        mut heard: impl FnMut(Said) + Send + 'static,
    ) -> Result<Link, String> {
        let mut command = agent.command(folders);
        command.current_dir(folder);
        let waiting: Waiting = Arc::new(Mutex::new(Some(HashMap::new())));
        let answered = waiting.clone();
        // To answer what it asks that the plugin doesn't do.
        let own: Arc<OnceLock<std::sync::Weak<Process>>> = Arc::default();
        let refuse = own.clone();
        let process = Process::start(command, move |said| match said {
            Heard::Ended(errors) => {
                if let Ok(mut waiting) = answered.lock() {
                    waiting.take();
                }
                heard(Said::Ended(errors));
            }
            Heard::Line(line) => {
                // Some write other things than messages there.
                let Ok(mut v) = serde_json::from_str::<Value>(&line) else {
                    return;
                };
                let id = v["id"].clone();
                let params = v["params"].take();
                match v["method"].as_str() {
                    None => {
                        let sender = id.as_u64().and_then(|id| {
                            let mut waiting = answered.lock().ok()?;
                            waiting.as_mut()?.remove(&id)
                        });
                        if let Some(sender) = sender {
                            let _ = sender.send(match v.get("error") {
                                Some(error) if !error.is_null() => Err(Failure::read(error)),
                                _ => Ok(v["result"].take()),
                            });
                        }
                    }
                    Some("session/update") => heard(Said::Update {
                        session: params["sessionId"].as_str().unwrap_or_default().into(),
                        update: params["update"].clone(),
                    }),
                    Some("session/request_permission") if !id.is_null() => {
                        heard(Said::Ask { id, params });
                    }
                    Some("$/cancel_request") => {
                        heard(Said::Cancelled(params["requestId"].clone()));
                    }
                    Some(method) if !id.is_null() => {
                        if let Some(process) = refuse.get().and_then(|p| p.upgrade()) {
                            let _ = process.send(&json!({"jsonrpc": "2.0", "id": id, "error":
                                {"code": UNKNOWN_METHOD, "message": format!("not supported: {method}")}}));
                        }
                    }
                    Some(_) => {}
                }
            }
        })?;
        let process = Arc::new(process);
        let _ = own.set(Arc::downgrade(&process));
        Ok(Link {
            process,
            waiting,
            next: AtomicU64::new(1),
            about: OnceLock::new(),
        })
    }

    /// Asks the agent something and waits for its answer (no `most`: as long
    /// as it takes). Never from the thread that hears it.
    pub fn request(
        &self,
        method: &str,
        params: Value,
        most: Option<Duration>,
    ) -> Result<Value, Failure> {
        let gone = || Failure {
            code: GONE,
            message: String::new(),
        };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, answer) = channel();
        match self.waiting.lock().ok().as_mut().and_then(|w| w.as_mut()) {
            Some(waiting) => waiting.insert(id, sender),
            None => return Err(gone()),
        };
        self.process
            .send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .map_err(|_| gone())?;
        let Some(most) = most else {
            return answer.recv().unwrap_or_else(|_| Err(gone()));
        };
        match answer.recv_timeout(most) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Disconnected) => Err(gone()),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(waiting) = self.waiting.lock().ok().as_mut().and_then(|w| w.as_mut()) {
                    waiting.remove(&id);
                }
                Err(Failure {
                    code: 0,
                    message: format!("{method}: no answer"),
                })
            }
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self
            .process
            .send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn answer(&self, id: &Value, result: Value) -> Result<(), String> {
        self.process
            .send(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// Ends the agent, whoever still waits for it.
    pub fn end(&self) {
        self.process.end();
    }
}

impl Failure {
    pub fn asks_login(&self) -> bool {
        self.code == AUTH_REQUIRED
    }
}
