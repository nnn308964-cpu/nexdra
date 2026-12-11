//! Nexdra interface client for Rust (serve protocol v2). Standard library plus the kernel's JSON reader only.
//!
//! Contract: protocols/serve-protocol.v2.md
//!
//! ```no_run
//! use nexdra_client::Client;
//! let mut nx = Client::connect("nexdra-host", "/path/to/state", &[]).unwrap();
//! let run = nx.send("Explain this project", "/path/to/project").unwrap();
//! for m in run.messages() {
//!     if m.get("type").and_then(|t| t.as_str()) == Some("delta") {
//!         print!("{}", m.get("text").and_then(|t| t.as_str()).unwrap_or(""));
//!     }
//! }
//! ```
//!
//! The client has no model, tool, memory or permission logic. It relays the PERSON's answers to approval and question requests
//! ([`Run::approve`], [`Run::answer`]); the host enforces them and a client cannot grant itself anything.

use nexdra_kernel::json::{self, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub const CONTRACT_VERSION: u32 = 2;

type Routes = Arc<Mutex<HashMap<String, Sender<Value>>>>;

/// A connection to one `nexdra-host serve` process. Several requests can be in flight at once.
pub struct Client {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    routes: Routes,
    next: u64,
}

/// One request in flight: its messages (until `request_done`), and the ways to answer or stop it.
pub struct Run {
    pub id: String,
    rx: Receiver<Value>,
    stdin: Arc<Mutex<ChildStdin>>,
}

fn line(v: &Value) -> String {
    let mut s = json::to_string(v);
    s.push('\n');
    s
}

impl Client {
    /// Starts `host_path serve --state STATE_DIR [host_args...]`.
    pub fn connect(host_path: &str, state_dir: &str, host_args: &[&str]) -> Result<Client, String> {
        let mut child = Command::new(host_path)
            .arg("serve")
            .arg("--state")
            .arg(state_dir)
            .args(host_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {}: {}", host_path, e))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("no stdin")?));
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let routes: Routes = Arc::new(Mutex::new(HashMap::new()));
        let r = routes.clone();
        std::thread::spawn(move || {
            for raw in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(m) = json::parse(&raw) else { continue };
                let (Some(t), Some(rid)) = (m.get("type").and_then(|x| x.as_str()).map(String::from), m.get("request_id").and_then(|x| x.as_str()).map(String::from)) else { continue };
                let tx = r.lock().ok().and_then(|g| g.get(&rid).cloned());
                if let Some(tx) = tx {
                    let _ = tx.send(m);
                    if t == "request_done" {
                        if let Ok(mut g) = r.lock() {
                            g.remove(&rid);
                        }
                    }
                }
            }
            // The host stopped: every open request ends with the real reason instead of hanging.
            if let Ok(mut g) = r.lock() {
                for (_, tx) in g.drain() {
                    let _ = tx.send(Value::obj().with("type", Value::str("error")).with("message", Value::str("the nexdra host stopped")));
                    let _ = tx.send(Value::obj().with("type", Value::str("request_done")));
                }
            }
        });
        Ok(Client { child, stdin, routes, next: 1 })
    }

    /// Starts a request with raw `nexdra-host run` arguments.
    pub fn request(&mut self, args: &[String]) -> Result<Run, String> {
        let id = format!("ureq_{:x}_{:x}", std::process::id(), self.next);
        self.next += 1;
        let (tx, rx) = channel();
        self.routes.lock().map_err(|_| "poisoned")?.insert(id.clone(), tx);
        let m = Value::obj()
            .with("v", Value::Num(CONTRACT_VERSION as f64))
            .with("type", Value::str("request"))
            .with("id", Value::str(&id))
            .with("args", Value::Arr(args.iter().map(|a| Value::str(a)).collect()));
        self.stdin.lock().map_err(|_| "poisoned")?.write_all(line(&m).as_bytes()).map_err(|e| format!("the host is not running: {}", e))?;
        Ok(Run { id, rx, stdin: self.stdin.clone() })
    }

    /// Starts a request from a prompt and a workspace (`"auto"` gives the conversation its own project folder).
    pub fn send(&mut self, prompt: &str, workspace: &str) -> Result<Run, String> {
        self.request(&["--prompt".into(), prompt.into(), "--workspace".into(), workspace.into()])
    }

    /// Asks the host to finish and waits (up to 5 seconds) for it to exit.
    pub fn close(mut self) {
        let m = Value::obj().with("v", Value::Num(CONTRACT_VERSION as f64)).with("type", Value::str("shutdown"));
        if let Ok(mut s) = self.stdin.lock() {
            let _ = s.write_all(line(&m).as_bytes());
        }
        // The host finishes what is in flight and exits; a host that does not exit within 5 seconds is stopped (it keeps no state in memory
        // that is not already saved).
        for _ in 0..100 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Run {
    /// Every message of the request, in order, ending after `request_done`.
    pub fn messages(&self) -> impl Iterator<Item = Value> + '_ {
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let m = self.rx.recv().ok()?;
            done = m.get("type").and_then(|t| t.as_str()) == Some("request_done");
            Some(m)
        })
    }

    /// Reads to the end and returns the `result` message, or the host's real error message.
    pub fn result(&self) -> Result<Value, String> {
        let (mut result, mut err) = (None, None);
        for m in self.messages() {
            match m.get("type").and_then(|t| t.as_str()) {
                Some("result") => result = Some(m),
                Some("error") if err.is_none() => err = m.get("message").and_then(|x| x.as_str()).map(String::from),
                Some("rejected") if err.is_none() => err = Some(format!("the host rejected the request: {}", m.get("reason").and_then(|x| x.as_str()).unwrap_or("unknown"))),
                _ => {}
            }
        }
        result.ok_or_else(|| err.unwrap_or_else(|| "the request ended without a result".into()))
    }

    fn write(&self, m: Value) {
        if let Ok(mut s) = self.stdin.lock() {
            let _ = s.write_all(line(&m).as_bytes());
        }
    }

    pub fn cancel(&self) {
        self.write(Value::obj().with("v", Value::Num(2.0)).with("type", Value::str("cancel")).with("target_id", Value::str(&self.id)));
    }

    /// Relays the person's answer to an `approval_request` (`session_scope` only when the host offered it).
    pub fn approve(&self, approval_id: f64, approve: bool, session_scope: bool) {
        let mut m = Value::obj()
            .with("v", Value::Num(2.0))
            .with("type", Value::str("approval_response"))
            .with("request_id", Value::str(&self.id))
            .with("id", Value::Num(approval_id))
            .with("approve", Value::Bool(approve));
        if session_scope {
            m = m.with("scope", Value::str("session"));
        }
        self.write(m);
    }

    /// Relays the person's answers to a `question_request`.
    pub fn answer(&self, question_id: f64, answers: &[&str]) {
        self.write(
            Value::obj()
                .with("v", Value::Num(2.0))
                .with("type", Value::str("question_response"))
                .with("request_id", Value::str(&self.id))
                .with("id", Value::Num(question_id))
                .with("answers", Value::Arr(answers.iter().map(|a| Value::str(a)).collect())),
        );
    }
}
