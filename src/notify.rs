//! Telling the person: desktop notifications and OSC 7501 program status.

use base64::Engine;
use std::process::Command;

/// The chime for a finished phase. Played directly rather than through the
/// notification, because macOS mutes notification sounds (or drops the banner
/// entirely) for `osascript` under Focus modes and per-app alert settings.
const CHIME: &str = "/System/Library/Sounds/Submarine.aiff";
/// Three overlapping pings, loud enough to hear across the room.
const CHIME_REPEATS: u32 = 3;
const CHIME_GAP: std::time::Duration = std::time::Duration::from_millis(350);
const CHIME_GAIN: &str = "2.5";

/// Chime and post a desktop notification without blocking the UI. Text is
/// passed as arguments, never spliced into AppleScript source.
pub fn desktop(title: String, body: String) {
    if cfg!(target_os = "macos") {
        std::thread::spawn(|| {
            for k in 0..CHIME_REPEATS {
                if k > 0 {
                    std::thread::sleep(CHIME_GAP);
                }
                let mut ping = Command::new("afplay");
                ping.args(["-v", CHIME_GAIN, CHIME]);
                background(ping);
            }
        });
        let mut banner = Command::new("osascript");
        banner
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--",
            ])
            .arg(&title)
            .arg(&body);
        background(banner);
    } else {
        let mut banner = Command::new("notify-send");
        banner.args(["-a", "pom", &title, &body]);
        background(banner);
    }
}

/// Run `cmd` on its own thread. A failure to launch or a non-zero exit is
/// recorded in `notify-error.txt`, since the UI owns the screen.
fn background(mut cmd: Command) {
    std::thread::spawn(move || {
        let program = cmd.get_program().to_string_lossy().into_owned();
        let failure = match cmd.output() {
            Err(e) => Some(format!("{program}: {e}")),
            Ok(out) if !out.status.success() => {
                Some(format!("{program}: {}: {}", out.status, String::from_utf8_lossy(&out.stderr).trim()))
            }
            Ok(_) => None,
        };
        if let Some(msg) = failure
            && let Ok(store) = crate::store::Store::open()
        {
            let _ = std::fs::write(store.dir().join("notify-error.txt"), msg);
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working,
    Done,
}

fn b64(s: &str) -> String {
    // The protocol forbids control characters in msg/title.
    let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut t = clean.as_str();
    while t.len() > 2000 {
        let mut cut = 2000;
        while !t.is_char_boundary(cut) {
            cut -= 1;
        }
        t = &t[..cut];
    }
    base64::engine::general_purpose::STANDARD.encode(t.as_bytes())
}

/// OSC 7501 report for the pane's root record.
pub fn osc7501(state: Status, progress: Option<u8>, msg: &str) -> String {
    let st = match state {
        Status::Idle => "idle",
        Status::Working => "working",
        Status::Done => "done",
    };
    let mut s = format!("\x1b]7501;state={st}:app=pom:title={}", b64("Pomodoro"));
    if let (Status::Working, Some(p)) = (state, progress) {
        s.push_str(&format!(":progress={}", p.min(100)));
    }
    s.push_str(&format!(":msg={}\x1b\\", b64(msg)));
    s
}

pub fn osc7501_clear() -> &'static str {
    "\x1b]7501;state=clear\x1b\\"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_report_is_well_formed() {
        let s = osc7501(Status::Working, Some(42), "Focus · 12 min left");
        assert!(s.starts_with("\x1b]7501;state=working:app=pom:"));
        assert!(s.contains(":progress=42:"));
        assert!(s.ends_with("\x1b\\"));
        let body = &s[7..s.len() - 2];
        assert!(body.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-:;".contains(&b)), "{body}");
        assert!(!osc7501(Status::Idle, Some(5), "x").contains("progress"));
    }
}
