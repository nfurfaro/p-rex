//! pom — a pomodoro timer for a Rex pane.
//!
//!   pom [--focus N] [--short N] [--long N] [--every N]
//!       [--auto-breaks | --no-auto-breaks] [--auto-focus | --no-auto-focus]
//!   pom ctl start [focus|short|long] [-m N] [-t TASK]
//!   pom ctl pause|resume|toggle|stop|skip
//!   pom ctl extend [N]
//!   pom ctl task TEXT... | pom ctl task --clear
//!   pom ctl config [--focus N] [--short N] [--long N] [--every N] [--auto-breaks BOOL] [--auto-focus BOOL]
//!   pom ctl status [--json]
//!   pom reset

mod app;
mod ipc;
mod notify;
mod store;
mod term;

use ipc::{ClientError, ConfigPatch};
use pom::core::{self, LongEvery, Minutes, Phase, Task};
use serde_json::{json, Value};
use std::process::ExitCode;
use store::Store;

const USAGE: &str = "\
pom — a pomodoro timer for a Rex pane

USAGE
  pom [options]                 run the timer in this terminal
  pom ctl [--json] <command>    control the running timer
  pom reset                     forget saved state (history is kept)

OPTIONS
  --focus N  --short N  --long N    phase lengths in minutes (25 / 5 / 15)
  --every N                         focus sessions before a long break (4)
  --auto-breaks / --no-auto-breaks  start breaks automatically
  --auto-focus  / --no-auto-focus   start focus automatically after a break

COMMANDS
  start [focus|short|long] [-m MIN] [-t TASK]
  pause   resume   toggle   stop   skip
  extend [MIN]
  task TEXT...   |   task --clear
  config [--focus N] [--short N] [--long N] [--every N] [--auto-breaks BOOL] [--auto-focus BOOL]
  status [--json]

KEYS (in the timer)
  space start/pause/resume   f focus   b break   n skip   s stop
  + one more minute   t task   d drop task (u undo)   m Rex menu   q quit

EXIT STATUS
  0 ok   1 refused or failed   2 timer not running   64 usage
";

fn usage(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("pom: {msg}\n\nRun `pom --help` for usage.");
    ExitCode::from(64)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("ctl") => ctl(&args[1..]),
        Some("status") => ctl(&args),
        Some("reset") => match Store::open().and_then(|s| s.reset()) {
            Ok(true) => {
                println!("pom: state cleared");
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("pom: nothing to clear");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("pom: {e}");
                ExitCode::FAILURE
            }
        },
        _ => run(&args),
    }
}

fn run(args: &[String]) -> ExitCode {
    let patch = match parse_config_flags(args, false) {
        Ok(p) => p,
        Err(e) => return usage(e),
    };
    let store = match Store::open() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("pom: {e}");
            return ExitCode::FAILURE;
        }
    };
    match app::run(store, patch) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("pom: {e}");
            ExitCode::FAILURE
        }
    }
}

fn need<'a>(it: &mut impl Iterator<Item = &'a String>, flag: &str) -> Result<&'a String, String> {
    it.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn minutes_arg(s: &str, flag: &str) -> Result<Minutes, String> {
    let n: i64 = s.parse().map_err(|_| format!("{flag}: {s:?} is not a number"))?;
    Minutes::new(n).map_err(|e| format!("{flag}: {e}"))
}

fn bool_arg(s: &str, flag: &str) -> Result<bool, String> {
    match s {
        "true" | "on" | "yes" | "1" => Ok(true),
        "false" | "off" | "no" | "0" => Ok(false),
        _ => Err(format!("{flag}: expected true or false, got {s:?}")),
    }
}

/// `--auto-breaks` alone means true in the UI; `ctl config` takes an explicit value.
fn parse_config_flags(args: &[String], explicit_bools: bool) -> Result<ConfigPatch, String> {
    let mut p = ConfigPatch::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--focus" => p.focus = Some(minutes_arg(need(&mut it, a)?, a)?),
            "--short" => p.short_break = Some(minutes_arg(need(&mut it, a)?, a)?),
            "--long" => p.long_break = Some(minutes_arg(need(&mut it, a)?, a)?),
            "--every" => {
                let v = need(&mut it, a)?;
                let n: i64 = v.parse().map_err(|_| format!("--every: {v:?} is not a number"))?;
                p.long_every = Some(LongEvery::new(n).map_err(|e| e.to_string())?);
            }
            "--auto-breaks" if explicit_bools => p.auto_start_breaks = Some(bool_arg(need(&mut it, a)?, a)?),
            "--auto-focus" if explicit_bools => p.auto_start_focus = Some(bool_arg(need(&mut it, a)?, a)?),
            "--auto-breaks" => p.auto_start_breaks = Some(true),
            "--no-auto-breaks" => p.auto_start_breaks = Some(false),
            "--auto-focus" => p.auto_start_focus = Some(true),
            "--no-auto-focus" => p.auto_start_focus = Some(false),
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    Ok(p)
}

fn ctl_request(args: &[String]) -> Result<(Value, bool), String> {
    let (cmd, rest) = args.split_first().ok_or("ctl needs a command")?;
    let mut json_out = false;
    let req = match cmd.as_str() {
        "status" => {
            json_out = rest.iter().any(|a| a == "--json");
            if rest.iter().any(|a| a != "--json") {
                return Err("status takes only --json".into());
            }
            json!({ "cmd": "status" })
        }
        "pause" | "resume" | "toggle" | "stop" | "skip" if rest.is_empty() => json!({ "cmd": cmd }),
        "start" => {
            let mut req = json!({ "cmd": "start" });
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "-m" | "--minutes" => req["minutes"] = json!(minutes_arg(need(&mut it, a)?, a)?.get()),
                    "-t" | "--task" => {
                        let t = Task::new(need(&mut it, a)?).map_err(|e| e.to_string())?;
                        req["task"] = json!(t.as_str());
                    }
                    p if !p.starts_with('-') => req["phase"] = json!(Phase::parse(p).map_err(|e| e.to_string())?.id()),
                    other => return Err(format!("start: unknown option {other:?}")),
                }
            }
            req
        }
        "extend" => {
            let m = match rest {
                [] => Minutes::new(1).expect("1 is valid"),
                [n] => minutes_arg(n, "extend")?,
                _ => return Err("extend takes one number".into()),
            };
            json!({ "cmd": "extend", "minutes": m.get() })
        }
        "task" => match rest {
            [] => return Err("task needs text, or --clear".into()),
            [c] if c == "--clear" => json!({ "cmd": "task", "task": null }),
            words => {
                let t = Task::new(&words.join(" ")).map_err(|e| e.to_string())?;
                json!({ "cmd": "task", "task": t.as_str() })
            }
        },
        "config" => {
            let p = parse_config_flags(rest, true)?;
            let mut req = json!({ "cmd": "config" });
            if let Some(v) = p.focus {
                req["focus"] = json!(v.get());
            }
            if let Some(v) = p.short_break {
                req["short_break"] = json!(v.get());
            }
            if let Some(v) = p.long_break {
                req["long_break"] = json!(v.get());
            }
            if let Some(v) = p.long_every {
                req["long_every"] = json!(v.get());
            }
            if let Some(v) = p.auto_start_breaks {
                req["auto_start_breaks"] = json!(v);
            }
            if let Some(v) = p.auto_start_focus {
                req["auto_start_focus"] = json!(v);
            }
            req
        }
        other => return Err(format!("unknown command {other:?}")),
    };
    Ok((req, json_out))
}

fn ctl(args: &[String]) -> ExitCode {
    // `--json` anywhere before the command makes every reply machine-readable.
    let global_json = args.first().is_some_and(|a| a == "--json");
    let args = if global_json { &args[1..] } else { args };
    let (req, json_out) = match ctl_request(args) {
        Ok((r, j)) => (r, j || global_json),
        Err(e) => return usage(e),
    };
    let store = match Store::open() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("pom: {e}");
            return ExitCode::FAILURE;
        }
    };
    match ipc::send(&store.socket(), &req) {
        Ok(view) => {
            if json_out {
                println!("{view}");
            } else {
                println!("{}", summary(&view));
            }
            ExitCode::SUCCESS
        }
        Err(ClientError::NotRunning) => {
            if json_out {
                println!("{}", json!({ "running": false }));
            } else {
                eprintln!("pom: the timer isn't running — start it with `pom` in a pane");
            }
            ExitCode::from(2)
        }
        Err(ClientError::Rejected(e)) => {
            eprintln!("pom: {e}");
            ExitCode::FAILURE
        }
        Err(ClientError::Io(e)) => {
            eprintln!("pom: {e}");
            ExitCode::FAILURE
        }
    }
}

fn summary(v: &Value) -> String {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    let phase = Phase::parse(s("phase")).map(Phase::label).unwrap_or("?");
    let left = core::clock(v.get("remaining_ms").and_then(Value::as_u64).unwrap_or(0));
    let task = v.get("task").and_then(Value::as_str).map(|t| format!(" · {t}")).unwrap_or_default();
    match s("mode") {
        "running" => format!("{phase} · {left} left{task}"),
        "paused" => format!("Paused · {phase} · {left} left{task}"),
        "complete" => format!("{phase} done{task}"),
        _ => format!("Ready · {phase}{task}"),
    }
}
