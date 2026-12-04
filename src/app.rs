//! The UI shell: owns the clock, the terminal, the socket and the disk, and
//! feeds the pure core.

use crate::ipc::{self, ConfigPatch, Incoming, Request};
use crate::notify::{self, Status};
use crate::store::Store;
use crate::term::{self, Caps, Key, RawTerm, Size};
use pom::core::{self, Command, Effect, Input, Minutes, Mode, Model, Now, Phase, Rejected, View};
use pom::render::{self, accent, Fonts, Rgb, Scene, Theme};
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub enum Msg {
    Keys(Vec<u8>),
    Ctl(Incoming),
    InputClosed,
}

static QUIT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    QUIT.store(true, Ordering::SeqCst);
}

/// Wall clock → core time. The local day comes from the system time zone.
pub fn now() -> Now {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock before 1970");
    let secs = d.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    let local = secs as i64 + tm.tm_gmtoff as i64;
    Now { ms: d.as_millis() as u64, day: local.div_euclid(86_400) }
}

const IMG_IDS: [u32; 2] = [7501, 7502];
const INTRO: Duration = Duration::from_millis(650);
const FLASH: Duration = Duration::from_millis(2800);
const CONFIRM: Duration = Duration::from_secs(3);
const BLINK_FOR: Duration = Duration::from_secs(60);

struct Flash {
    text: String,
    error: bool,
    at: Instant,
}

struct Ui {
    model: Model,
    store: Store,
    caps: Caps,
    theme: Theme,
    fonts: Fonts,
    rex_ui: Arc<AtomicBool>,

    size: Option<Size>,
    frame: Option<(Scene, u16, u16, usize, usize)>,
    slot: usize,
    rows: Vec<String>,
    status: String,
    title: String,

    intro: Option<Instant>,
    paused_at: Option<Instant>,
    flash: Option<Flash>,
    confirm: Option<(char, Instant)>,
    /// The task `d` just dropped, restorable with `u` while the notice shows.
    dropped: Option<(core::Task, Instant)>,
    editing: Option<String>,
    save_error: Option<String>,
    quit: bool,
}

pub fn run(store: Store, patch: ConfigPatch) -> Result<(), String> {
    let socket = store.socket();
    if ipc::live(&socket) {
        return Err("pom is already running in another pane (use `pom ctl status`)".into());
    }
    let fonts = Fonts::load()?;
    let t = now();
    let mut model = store.load().map_err(|e| e.to_string())?.unwrap_or_else(|| Model::new(Default::default(), t));
    if !patch.is_empty() {
        let cfg = patch.apply(*model.config());
        model = core::step(&model, Input::Command(Command::Configure(cfg)), t).map_err(|e| e.to_string())?.0;
        store.save(&model).map_err(|e| e.to_string())?;
    }

    let (tx, rx) = mpsc::channel();
    ipc::serve(&socket, tx.clone()).map_err(|e| format!("{}: {e}", socket.display()))?;
    unsafe {
        for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            libc::signal(sig, on_signal as *const () as libc::sighandler_t);
        }
    }

    let result = (|| -> Result<(), String> {
        let _raw = RawTerm::enter().map_err(|e| e.to_string())?;
        let caps = term::probe().map_err(|e| e.to_string())?;
        let theme = Theme {
            fg: caps.fg.unwrap_or(Rgb::hex(0xE6E6EA)),
            bg: caps.bg.unwrap_or(Rgb::hex(0x16161C)),
        };

        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            loop {
                let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    let _ = tx.send(Msg::InputClosed);
                    return;
                }
                if tx.send(Msg::Keys(buf[..n as usize].to_vec())).is_err() {
                    return;
                }
            }
        });

        let rex_ui = Arc::new(AtomicBool::new(false));
        detect_rex_actions(rex_ui.clone());

        let mut ui = Ui {
            model,
            store,
            caps,
            theme,
            fonts,
            rex_ui,
            size: None,
            frame: None,
            slot: 0,
            rows: Vec::new(),
            status: String::new(),
            title: String::new(),
            intro: None,
            paused_at: None,
            flash: None,
            confirm: None,
            dropped: None,
            editing: None,
            save_error: None,
            quit: false,
        };
        ui.tick();
        loop {
            ui.draw().map_err(|e| e.to_string())?;
            match rx.recv_timeout(ui.next_wake()) {
                Ok(msg) => ui.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(msg) = rx.try_recv() {
                ui.handle(msg);
            }
            if QUIT.load(Ordering::SeqCst) || ui.quit {
                break;
            }
            ui.tick();
        }
        let _ = term::write_all(format!("{}\x1b]2;\x1b\\", notify::osc7501_clear()).as_bytes());
        Ok(())
    })();
    let _ = std::fs::remove_file(&socket);
    result
}

/// Is the Rex side (`rex/pom.lua`) loaded? Then `t` and `m` use the palette.
fn detect_rex_actions(flag: Arc<AtomicBool>) {
    if std::env::var_os("REX_SERVER").is_none() {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(out) = std::process::Command::new("rex").arg("actions").output()
            && out.status.success() && String::from_utf8_lossy(&out.stdout).contains("pom_menu") {
                flag.store(true, Ordering::SeqCst);
            }
    });
}

fn rex_do(action: &str) {
    if let Ok(mut child) = std::process::Command::new("rex")
        .args(["do", action])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

impl Ui {
    // ── Feeding the core ──

    fn apply(&mut self, input: Input) -> Result<(), Rejected> {
        let t = now();
        let before = self.model.timer();
        let (next, effects) = core::step(&self.model, input, t)?;
        let mut finished = None;
        for fx in effects {
            match fx {
                Effect::Log(entry) => {
                    if let Err(e) = self.store.append(&entry) {
                        self.save_error = Some(e.to_string());
                    }
                }
                Effect::Finished { phase, next, auto_started, task } => finished = Some((phase, next, auto_started, task)),
            }
        }
        if next != self.model {
            let after = next.timer();
            let started = matches!(after, core::Timer::Running { .. })
                && !matches!(before, core::Timer::Running { .. } | core::Timer::Paused { .. });
            let chained = matches!((before, after), (core::Timer::Running { phase: a, .. }, core::Timer::Running { phase: b, .. }) if a != b);
            if started || chained || matches!(after, core::Timer::Complete { .. }) && !matches!(before, core::Timer::Complete { .. }) {
                self.intro = Some(Instant::now());
            }
            self.paused_at = matches!(after, core::Timer::Paused { .. }).then(|| self.paused_at.unwrap_or_else(Instant::now));
            self.model = next;
            match self.store.save(&self.model) {
                Ok(()) => self.save_error = None,
                Err(e) => self.save_error = Some(e.to_string()),
            }
        }
        if let Some((phase, next, auto, task)) = finished {
            self.announce(phase, next, auto, task);
        }
        Ok(())
    }

    fn tick(&mut self) {
        self.apply(Input::Tick).expect("the core never rejects a tick");
    }

    fn command(&mut self, cmd: Command) {
        if let Err(e) = self.apply(Input::Command(cmd)) {
            self.say(e.to_string(), true);
        }
    }

    fn announce(&mut self, phase: Phase, next: Phase, auto: bool, task: Option<core::Task>) {
        let mins = self.model.config().minutes(next).get();
        let (title, body) = if phase == Phase::Focus {
            let lead = task.map(|t| format!("{} — ", t.as_str())).unwrap_or_default();
            let tail = if auto {
                format!("{} started · {mins} min", next.label())
            } else {
                format!("Time for a {} ({mins} min)", next.label().to_lowercase())
            };
            ("Focus complete".to_owned(), format!("{lead}{tail}"))
        } else {
            let body = if auto {
                format!("Focus started · {mins} min")
            } else {
                format!("Ready when you are — focus {mins} min")
            };
            (format!("{} over", phase.label()), body)
        };
        notify::desktop(title, body);
        let _ = term::write_all(b"\x07");
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        self.flash = Some(Flash { text: text.into(), error, at: Instant::now() });
    }

    // ── Input ──

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Keys(bytes) => {
                for k in term::decode_keys(&bytes) {
                    self.key(k);
                }
            }
            Msg::InputClosed => self.quit = true,
            Msg::Ctl(Incoming { request, reply }) => {
                let result = match request {
                    Request::Status => Ok(()),
                    Request::Do(cmd) => self.apply(Input::Command(cmd)).map_err(|e| e.to_string()),
                    Request::Configure(patch) => {
                        let cfg = patch.apply(*self.model.config());
                        self.apply(Input::Command(Command::Configure(cfg))).map_err(|e| e.to_string())
                    }
                };
                let _ = reply.send(result.map(|()| serde_json::to_value(core::view(&self.model, now())).expect("view serializes")));
            }
        }
    }

    fn confirmed(&mut self, key: char, prompt: &str) -> bool {
        if let Some((k, at)) = self.confirm
            && k == key && at.elapsed() < CONFIRM {
                self.confirm = None;
                return true;
            }
        self.confirm = Some((key, Instant::now()));
        self.say(prompt.to_owned(), false);
        false
    }

    fn key(&mut self, k: Key) {
        if let Some(buf) = self.editing.as_mut() {
            match k {
                Key::Enter => {
                    let text = self.editing.take().unwrap_or_default();
                    let task = if text.trim().is_empty() { Ok(None) } else { core::Task::new(&text).map(Some) };
                    match task {
                        Ok(t) => self.command(Command::SetTask(t)),
                        Err(e) => self.say(e.to_string(), true),
                    }
                }
                Key::Esc | Key::CtrlC => self.editing = None,
                Key::Backspace => {
                    buf.pop();
                }
                Key::CtrlU => buf.clear(),
                Key::Char(c) if !c.is_control() && buf.chars().count() < core::Task::MAX_CHARS => buf.push(c),
                _ => {}
            }
            return;
        }
        let mode = core::view(&self.model, now()).mode;
        let active = matches!(mode, Mode::Running | Mode::Paused);
        match k {
            Key::Char(' ') => self.command(Command::Toggle),
            Key::Enter if mode != Mode::Running => self.command(Command::Toggle),
            Key::Char('p') => match mode {
                Mode::Running => self.command(Command::Pause),
                Mode::Paused => self.command(Command::Resume),
                _ => self.say("nothing to pause", true),
            },
            Key::Char('s') => {
                if !active || self.confirmed('s', "press s again to stop — this one won't count") {
                    self.command(Command::Stop);
                }
            }
            Key::Char('n') => {
                if !active || self.confirmed('n', "press n again to skip ahead") {
                    self.command(Command::Skip);
                }
            }
            Key::Char('f') => self.command(Command::Start { phase: Some(Phase::Focus), minutes: None, task: None }),
            Key::Char('b') => {
                let phase = if self.model.next().is_break() { self.model.next() } else { Phase::ShortBreak };
                self.command(Command::Start { phase: Some(phase), minutes: None, task: None });
            }
            Key::Char('+') | Key::Char('=') => {
                self.command(Command::Extend(Minutes::new(1).expect("1 is valid")));
                if self.flash.is_none() {
                    self.say("+1 minute", false);
                }
            }
            Key::Char('d') => match self.model.task().cloned() {
                Some(t) => {
                    self.command(Command::SetTask(None));
                    self.say(format!("dropped “{}” · u to undo", t.as_str()), false);
                    self.dropped = Some((t, Instant::now()));
                }
                None => self.say("no task to drop", true),
            },
            Key::Char('u') => match self.dropped.take() {
                Some((t, at)) if at.elapsed() < FLASH && self.model.task().is_none() => {
                    self.say(format!("restored “{}”", t.as_str()), false);
                    self.command(Command::SetTask(Some(t)));
                }
                _ => self.say("nothing to undo", true),
            },
            Key::Char('t') if self.rex_ui.load(Ordering::SeqCst) => rex_do("pom_task"),
            Key::Char('t') | Key::Char('e') => {
                self.editing = Some(self.model.task().map(|t| t.as_str().to_owned()).unwrap_or_default())
            }
            Key::Char('m') | Key::Char(':') => {
                if self.rex_ui.load(Ordering::SeqCst) {
                    rex_do("pom_menu");
                } else {
                    self.say("menu needs rex/pom.lua loaded from Rex's init.lua", true);
                }
            }
            Key::Char('q') | Key::CtrlC => self.quit = true,
            _ => {}
        }
    }

    // ── Timing ──

    fn next_wake(&self) -> Duration {
        if self.intro.is_some_and(|t| t.elapsed() < INTRO) {
            return Duration::from_millis(33);
        }
        let v = core::view(&self.model, now());
        let mut wake = Duration::from_millis(250);
        if v.mode == Mode::Running {
            // Land just after the displayed second changes.
            let to_flip = (v.remaining_ms % 1000) as u64 + 3;
            wake = wake.min(Duration::from_millis(to_flip));
        }
        if let Some(f) = &self.flash {
            wake = wake.min(FLASH.saturating_sub(f.at.elapsed()) + Duration::from_millis(5));
        }
        wake
    }

    // ── Drawing ──

    fn scene(&self, v: &View) -> Scene {
        let intro = self.intro.map(|t| (t.elapsed().as_secs_f32() / INTRO.as_secs_f32()).min(1.0)).unwrap_or(1.0);
        let ease = 1.0 - (1.0 - intro).powi(3);
        let secs = now().ms / 1000;
        let (label, sub, arc, pulse) = match v.mode {
            Mode::Idle => (v.phase.label().to_owned(), "space to start".to_owned(), 1.0, 0.0),
            Mode::Running => (v.phase.label().to_owned(), String::new(), v.remaining_frac as f32 * ease, (secs % 4) as f32 / 4.0),
            Mode::Paused => {
                let blinking = self.paused_at.is_some_and(|t| t.elapsed() < BLINK_FOR);
                let pulse = if blinking && secs % 2 == 1 { 0.0 } else { 0.5 };
                ("Paused".to_owned(), "space to resume".to_owned(), v.remaining_frac as f32, pulse)
            }
            Mode::Complete => (
                format!("{} done", v.phase.label()),
                format!("{} next", v.next.label().to_lowercase()),
                ease,
                0.5,
            ),
        };
        Scene {
            mode: v.mode,
            phase: v.phase,
            arc,
            clock: core::clock(v.remaining_ms),
            label,
            sub,
            set_done: v.set_done,
            long_every: v.long_every,
            pulse,
        }
    }

    fn draw(&mut self) -> std::io::Result<()> {
        let size = term::size(self.caps.cell)?;
        let mut out: Vec<u8> = Vec::new();
        if self.size != Some(size) {
            self.size = Some(size);
            self.frame = None;
            self.rows.clear();
            term::kitty_delete_all(&mut out);
            out.extend_from_slice(b"\x1b[2J");
        }
        if self.flash.as_ref().is_some_and(|f| f.at.elapsed() >= FLASH) {
            self.flash = None;
        }
        if self.intro.is_some_and(|t| t.elapsed() >= INTRO) {
            self.intro = None;
        }

        let v = core::view(&self.model, now());
        let scene = self.scene(&v);
        let (cols, rows) = (size.cols as usize, size.rows as usize);
        let mut lines: Vec<String> = vec![String::new(); rows];

        // Rows below the dial: gap, task, meta. The hint bar is the last row.
        let below = 3;
        let avail = rows.saturating_sub(below + 2);
        let graphics = self.caps.graphics && avail >= 6 && cols >= 14;
        if graphics {
            let cw = size.cell_w as f32;
            let ch = size.cell_h as f32;
            let side = (cols as f32 * cw * 0.94).min(avail as f32 * ch);
            let img_rows = ((side / ch).floor() as usize).clamp(1, avail);
            let img_cols = (((img_rows as f32 * ch) / cw).round() as usize).clamp(1, cols);
            let top = (rows.saturating_sub(1 + img_rows + below)) / 2;
            let left = (cols - img_cols) / 2;
            // Terminals often report logical points; render at 2× for Retina.
            let scale = if size.cell_w < 12 { 2.0 } else { 1.0 };
            let cap = 1100.0 / (img_cols as f32 * cw * scale).max(img_rows as f32 * ch * scale);
            let k = scale * cap.min(1.0);
            let pw = (img_cols as f32 * cw * k) as usize;
            let ph = (img_rows as f32 * ch * k) as usize;
            let key = (scene.clone(), img_cols as u16, img_rows as u16, pw, ph);
            if self.frame.as_ref() != Some(&key) {
                let rgba = render::render(&scene, pw, ph, self.theme, &self.fonts);
                let png = encode_png(&rgba, pw, ph, self.intro.is_some());
                let id = IMG_IDS[self.slot];
                let old = IMG_IDS[1 - self.slot];
                let _ = write!(out, "\x1b[{};{}H", top + 1, left + 1);
                term::kitty_place(&mut out, id, &png, img_cols as u16, img_rows as u16);
                term::kitty_delete(&mut out, old);
                self.slot = 1 - self.slot;
                self.frame = Some(key);
            }
            let base = top + img_rows + 1;
            if base < rows {
                lines[base] = self.task_line(cols);
            }
            if base + 1 < rows {
                lines[base + 1] = self.meta_line(&v, cols);
            }
        } else {
            if self.frame.take().is_some() {
                term::kitty_delete_all(&mut out);
            }
            let block = self.text_dial(&v, &scene, cols);
            let total = block.len() + 3;
            let top = rows.saturating_sub(1 + total) / 2;
            for (i, l) in block.into_iter().enumerate() {
                if top + i < rows {
                    lines[top + i] = l;
                }
            }
            let base = top + total - 2;
            if base < rows {
                lines[base] = self.task_line(cols);
            }
            if base + 1 < rows {
                lines[base + 1] = self.meta_line(&v, cols);
            }
        }
        if rows >= 2 {
            lines[rows - 1] = self.hints(&v, cols);
        }

        if self.rows.len() != rows {
            self.rows = vec!["\u{0}".into(); rows];
        }
        for (i, l) in lines.into_iter().enumerate() {
            if self.rows[i] != l {
                // Rows that the image covers are left empty and never written.
                let _ = write!(out, "\x1b[{};1H\x1b[2K{}", i + 1, l);
                self.rows[i] = l;
            }
        }

        let (status, title) = status_of(&v);
        if status != self.status {
            out.extend_from_slice(status.as_bytes());
            self.status = status;
        }
        if title != self.title {
            let _ = write!(out, "\x1b]2;{title}\x1b\\");
            self.title = title;
        }
        if !out.is_empty() {
            term::write_all(&out)?;
        }
        Ok(())
    }

    fn accent_sgr(&self, phase: Phase) -> String {
        let (a, b) = accent(phase);
        let (r, g, bl) = a.lerp(b, 0.6).to_u8();
        format!("\x1b[38;2;{r};{g};{bl}m")
    }

    fn task_line(&self, cols: usize) -> String {
        if let Some(buf) = &self.editing {
            let shown = clip(buf, cols.saturating_sub(12));
            let text = format!("Task › {shown}");
            return center(&format!("\x1b[1m{text}\x1b[7m \x1b[0m"), width(&text) + 1, cols);
        }
        match self.model.task() {
            Some(t) => {
                let s = clip(t.as_str(), cols.saturating_sub(4));
                center(&format!("\x1b[1m{s}\x1b[0m"), width(&s), cols)
            }
            None => {
                let s = "no task · t to name one";
                center(&format!("\x1b[2m{s}\x1b[0m"), width(s), cols)
            }
        }
    }

    fn meta_line(&self, v: &View, cols: usize) -> String {
        if let Some(e) = &self.save_error {
            let s = clip(&format!("can't save: {e}"), cols.saturating_sub(2));
            return center(&format!("\x1b[31m{s}\x1b[0m"), width(&s), cols);
        }
        if let Some(f) = &self.flash {
            let s = clip(&f.text, cols.saturating_sub(2));
            let sgr = if f.error { "\x1b[38;2;255;110;110m".to_owned() } else { self.accent_sgr(v.phase) };
            return center(&format!("{sgr}{s}\x1b[0m"), width(&s), cols);
        }
        let mut parts = Vec::new();
        if v.today_focus_done > 0 {
            let m = v.today_focus_ms / 60_000;
            let dur = if m >= 60 { format!("{}h {:02}m", m / 60, m % 60) } else { format!("{m}m") };
            parts.push(format!("{} today · {dur}", v.today_focus_done));
        }
        let then = match v.mode {
            Mode::Running | Mode::Paused => format!("then {}", v.then.label().to_lowercase()),
            _ => format!("next {}", v.next.label().to_lowercase()),
        };
        parts.push(then);
        let s = clip(&parts.join("  ·  "), cols.saturating_sub(2));
        center(&format!("\x1b[2m{s}\x1b[0m"), width(&s), cols)
    }

    fn hints(&self, v: &View, cols: usize) -> String {
        if self.editing.is_some() {
            let s = "enter save · esc cancel · ctrl-u clear";
            return center(&format!("\x1b[2m{s}\x1b[0m"), width(s), cols);
        }
        let mut items: Vec<(&str, String)> = match v.mode {
            Mode::Idle | Mode::Complete => vec![
                ("space", format!("start {}", v.next.label().to_lowercase())),
                ("f", "focus".into()),
                ("b", "break".into()),
                ("n", "skip".into()),
            ],
            Mode::Running => vec![("space", "pause".into()), ("+", "1 min".into()), ("s", "stop".into()), ("n", "skip".into())],
            Mode::Paused => vec![("space", "resume".into()), ("s", "stop".into()), ("n", "skip".into())],
        };
        if v.mode == Mode::Complete {
            items.push(("s", "dismiss".into()));
        }
        items.push(("t", "task".into()));
        if self.model.task().is_some() {
            items.push(("d", "drop".into()));
        }
        if self.rex_ui.load(Ordering::SeqCst) {
            items.push(("m", "menu".into()));
        }
        items.push(("q", "quit".into()));
        // Drop from the end until it fits, but always keep quit.
        loop {
            let plain: Vec<String> = items.iter().map(|(k, l)| format!("{k} {l}")).collect();
            let w = width(&plain.join("   "));
            if w + 2 <= cols || items.len() <= 2 {
                let styled: Vec<String> = items.iter().map(|(k, l)| format!("\x1b[1m{k}\x1b[0m\x1b[2m {l}\x1b[0m")).collect();
                return center(&styled.join("   "), w, cols);
            }
            items.remove(items.len() - 2);
        }
    }

    /// The dial in text, for terminals without kitty graphics or tiny panes.
    fn text_dial(&self, v: &View, scene: &Scene, cols: usize) -> Vec<String> {
        let acc = self.accent_sgr(v.phase);
        let label: String = scene.label.to_uppercase().chars().flat_map(|c| [c, ' ']).collect();
        let label = label.trim_end().to_owned();
        let bar_w = cols.saturating_sub(6).clamp(4, 36);
        let filled = ((scene.arc as f64) * bar_w as f64).round() as usize;
        let bar = format!("{acc}{}\x1b[0m\x1b[2m{}\x1b[0m", "━".repeat(filled), "─".repeat(bar_w - filled));
        let pips: String = (0..v.long_every)
            .map(|k| if k < v.set_done { format!("{acc}●\x1b[0m") } else { "\x1b[2m○\x1b[0m".to_owned() })
            .collect::<Vec<_>>()
            .join(" ");
        let pip_w = (v.long_every as usize * 2).saturating_sub(1);
        let dim = if v.mode == Mode::Paused { "\x1b[2m" } else { "" };
        vec![
            center(&format!("{acc}{label}\x1b[0m"), width(&label), cols),
            String::new(),
            center(&format!("\x1b[1m{dim}{}\x1b[0m", scene.clock), scene.clock.len(), cols),
            String::new(),
            center(&bar, bar_w, cols),
            center(&pips, pip_w, cols),
        ]
    }
}

fn status_of(v: &View) -> (String, String) {
    let left_min = v.remaining_ms.div_ceil(60_000);
    let elapsed = v.total_ms.saturating_sub(v.remaining_ms);
    let pct = if v.total_ms == 0 { 0 } else { (elapsed * 100 / v.total_ms) as u8 };
    let task = v.task.as_deref().map(|t| format!(" · {t}")).unwrap_or_default();
    let (st, progress, msg, title) = match v.mode {
        Mode::Running => (
            Status::Working,
            Some(pct),
            format!("{} · {left_min} min left{task}", v.phase.label()),
            format!("{} {left_min}m", v.phase.label()),
        ),
        Mode::Paused => (
            Status::Idle,
            None,
            format!("Paused · {} · {} left{task}", v.phase.label(), core::clock(v.remaining_ms)),
            "Paused".to_owned(),
        ),
        Mode::Complete => (
            Status::Done,
            None,
            format!("{} done · {} next", v.phase.label(), v.next.label().to_lowercase()),
            format!("{} done", v.phase.label()),
        ),
        Mode::Idle => (
            Status::Idle,
            None,
            format!("Ready · {} {} min", v.next.label().to_lowercase(), left_min),
            "Pomodoro".to_owned(),
        ),
    };
    (notify::osc7501(st, progress, &msg), title)
}

fn encode_png(rgba: &[u8], w: usize, h: usize, fast: bool) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut e = png::Encoder::new(&mut buf, w as u32, h as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_compression(if fast { png::Compression::Fast } else { png::Compression::Balanced });
    e.set_filter(png::Filter::Adaptive);
    e.write_header().and_then(|mut wr| wr.write_image_data(rgba)).expect("in-memory PNG encode");
    buf
}

fn char_width(c: char) -> usize {
    let u = c as u32;
    let wide = matches!(u,
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

fn width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

fn clip(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if w + cw + 1 > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

fn center(styled: &str, visible: usize, cols: usize) -> String {
    let pad = cols.saturating_sub(visible) / 2;
    format!("{}{styled}", " ".repeat(pad))
}
