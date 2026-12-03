//! Control socket: one JSON request per connection, one JSON reply.
//!
//! Requests are parsed here, at the boundary, into domain commands; the core
//! never sees raw JSON.
//!
//!   {"cmd":"start","phase":"focus","minutes":25,"task":"Write spec"}
//!   {"cmd":"pause"} {"cmd":"resume"} {"cmd":"toggle"} {"cmd":"stop"} {"cmd":"skip"}
//!   {"cmd":"extend","minutes":5}
//!   {"cmd":"task","task":"Write spec"}   {"cmd":"task","task":null}
//!   {"cmd":"config","focus":50,"short_break":10,"long_break":20,"long_every":4,
//!    "auto_start_breaks":true,"auto_start_focus":false}
//!   {"cmd":"status"}
//!
//! Reply: {"ok":true,"view":{...}} or {"ok":false,"error":"..."}.

use pom::core::{Command, LongEvery, Minutes, Phase, Task};
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigPatch {
    pub focus: Option<Minutes>,
    pub short_break: Option<Minutes>,
    pub long_break: Option<Minutes>,
    pub long_every: Option<LongEvery>,
    pub auto_start_breaks: Option<bool>,
    pub auto_start_focus: Option<bool>,
}

impl ConfigPatch {
    pub fn is_empty(&self) -> bool {
        *self == ConfigPatch::default()
    }

    pub fn apply(&self, mut c: pom::core::Config) -> pom::core::Config {
        if let Some(v) = self.focus {
            c.focus = v;
        }
        if let Some(v) = self.short_break {
            c.short_break = v;
        }
        if let Some(v) = self.long_break {
            c.long_break = v;
        }
        if let Some(v) = self.long_every {
            c.long_every = v;
        }
        if let Some(v) = self.auto_start_breaks {
            c.auto_start_breaks = v;
        }
        if let Some(v) = self.auto_start_focus {
            c.auto_start_focus = v;
        }
        c
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Do(Command),
    Configure(ConfigPatch),
    Status,
}

fn field<'a>(o: &'a Map<String, Value>, k: &str) -> Option<&'a Value> {
    o.get(k).filter(|v| !v.is_null())
}

fn int(o: &Map<String, Value>, k: &str) -> Result<Option<i64>, String> {
    match field(o, k) {
        None => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| format!("{k} must be an integer")),
    }
}

fn boolean(o: &Map<String, Value>, k: &str) -> Result<Option<bool>, String> {
    match field(o, k) {
        None => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| format!("{k} must be true or false")),
    }
}

fn minutes(o: &Map<String, Value>, k: &str) -> Result<Option<Minutes>, String> {
    int(o, k)?.map(Minutes::new).transpose().map_err(|e| format!("{k}: {e}"))
}

fn task(o: &Map<String, Value>) -> Result<Option<Task>, String> {
    match field(o, "task") {
        None => Ok(None),
        Some(Value::String(s)) => Task::new(s).map(Some).map_err(|e| e.to_string()),
        Some(_) => Err("task must be a string".into()),
    }
}

pub fn parse_request(line: &str) -> Result<Request, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("bad JSON: {e}"))?;
    let o = v.as_object().ok_or("request must be a JSON object")?;
    let cmd = o.get("cmd").and_then(Value::as_str).ok_or("missing \"cmd\"")?;
    let req = match cmd {
        "status" => Request::Status,
        "start" => {
            let phase = match field(o, "phase") {
                None => None,
                Some(Value::String(s)) => Some(Phase::parse(s).map_err(|e| e.to_string())?),
                Some(_) => return Err("phase must be a string".into()),
            };
            Request::Do(Command::Start { phase, minutes: minutes(o, "minutes")?, task: task(o)? })
        }
        "pause" => Request::Do(Command::Pause),
        "resume" => Request::Do(Command::Resume),
        "toggle" => Request::Do(Command::Toggle),
        "stop" => Request::Do(Command::Stop),
        "skip" => Request::Do(Command::Skip),
        "extend" => Request::Do(Command::Extend(minutes(o, "minutes")?.unwrap_or(Minutes::new(1).expect("1 is valid")))),
        "task" => {
            if o.contains_key("task") {
                Request::Do(Command::SetTask(task(o)?))
            } else {
                return Err("task needs a \"task\" field (string or null)".into());
            }
        }
        "config" => {
            let patch = ConfigPatch {
                focus: minutes(o, "focus")?,
                short_break: minutes(o, "short_break")?,
                long_break: minutes(o, "long_break")?,
                long_every: int(o, "long_every")?.map(LongEvery::new).transpose().map_err(|e| e.to_string())?,
                auto_start_breaks: boolean(o, "auto_start_breaks")?,
                auto_start_focus: boolean(o, "auto_start_focus")?,
            };
            Request::Configure(patch)
        }
        other => return Err(format!("unknown cmd {other:?}")),
    };
    Ok(req)
}

pub type Reply = Result<Value, String>;

pub struct Incoming {
    pub request: Request,
    pub reply: Sender<Reply>,
}

/// Is a pom UI already serving this socket?
pub fn live(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

/// Accept connections on a background thread, forwarding parsed requests.
pub fn serve(path: &Path, tx: Sender<crate::app::Msg>) -> std::io::Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?; // stale: `live` said nobody answers
    }
    let listener = UnixListener::bind(path)?;
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || handle(conn, tx));
        }
    });
    Ok(())
}

fn handle(conn: UnixStream, tx: Sender<crate::app::Msg>) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    let mut reader = BufReader::new(&conn);
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let reply = match parse_request(line.trim()) {
        Err(e) => Err(e),
        Ok(request) => {
            let (rtx, rrx) = mpsc::channel();
            if tx.send(crate::app::Msg::Ctl(Incoming { request, reply: rtx })).is_err() {
                return;
            }
            rrx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| Err("timer did not answer".into()))
        }
    };
    let body = match reply {
        Ok(view) => json!({ "ok": true, "view": view }),
        Err(e) => json!({ "ok": false, "error": e }),
    };
    let mut w = &conn;
    let _ = writeln!(w, "{body}");
}

#[derive(Debug)]
pub enum ClientError {
    NotRunning,
    Io(std::io::Error),
    Rejected(String),
}

pub fn send(path: &Path, req: &Value) -> Result<Value, ClientError> {
    let mut s = UnixStream::connect(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => ClientError::NotRunning,
        _ => ClientError::Io(e),
    })?;
    s.set_read_timeout(Some(Duration::from_secs(10))).map_err(ClientError::Io)?;
    writeln!(s, "{req}").map_err(ClientError::Io)?;
    let mut line = String::new();
    BufReader::new(&s).read_line(&mut line).map_err(ClientError::Io)?;
    let v: Value = serde_json::from_str(&line).map_err(|e| ClientError::Io(std::io::Error::other(e)))?;
    if v.get("ok") == Some(&Value::Bool(true)) {
        Ok(v.get("view").cloned().unwrap_or(Value::Null))
    } else {
        Err(ClientError::Rejected(v.get("error").and_then(Value::as_str).unwrap_or("unknown error").to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert_eq!(parse_request(r#"{"cmd":"pause"}"#), Ok(Request::Do(Command::Pause)));
        let r = parse_request(r#"{"cmd":"start","phase":"short","minutes":7,"task":"  spec  "}"#).unwrap();
        assert_eq!(
            r,
            Request::Do(Command::Start {
                phase: Some(Phase::ShortBreak),
                minutes: Some(Minutes::new(7).unwrap()),
                task: Some(Task::new("spec").unwrap()),
            })
        );
        assert_eq!(parse_request(r#"{"cmd":"task","task":null}"#), Ok(Request::Do(Command::SetTask(None))));
    }

    #[test]
    fn rejects_bad_input_at_the_boundary() {
        assert!(parse_request(r#"{"cmd":"start","minutes":0}"#).is_err());
        assert!(parse_request(r#"{"cmd":"start","minutes":"5"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"start","phase":"nap"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"task","task":"a\u0007b"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"task"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"config","long_every":0}"#).is_err());
        assert!(parse_request(r#"{"cmd":"explode"}"#).is_err());
        assert!(parse_request("[]").is_err());
    }
}
