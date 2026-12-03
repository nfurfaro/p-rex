//! Pure pomodoro core: domain types and the state machine.
//!
//! No I/O, no clock, no randomness. Time arrives as [`Now`]; everything the
//! outside world must do comes back as [`Effect`]s. The shell (`main.rs`) owns
//! the clock, the terminal, the socket and the disk.

use serde::{Deserialize, Serialize};
use std::fmt;

// ── Domain values (parsed once at the boundary) ──────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Focus,
    ShortBreak,
    LongBreak,
}

impl Phase {
    pub const ALL: [Phase; 3] = [Phase::Focus, Phase::ShortBreak, Phase::LongBreak];

    pub fn is_break(self) -> bool {
        !matches!(self, Phase::Focus)
    }

    pub fn label(self) -> &'static str {
        match self {
            Phase::Focus => "Focus",
            Phase::ShortBreak => "Short break",
            Phase::LongBreak => "Long break",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Phase::Focus => "focus",
            Phase::ShortBreak => "short_break",
            Phase::LongBreak => "long_break",
        }
    }

    pub fn parse(s: &str) -> Result<Phase, ParseError> {
        match s {
            "focus" | "f" | "pom" => Ok(Phase::Focus),
            "short_break" | "short" | "break" | "b" => Ok(Phase::ShortBreak),
            "long_break" | "long" | "l" => Ok(Phase::LongBreak),
            _ => Err(ParseError::Phase(s.to_owned())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    Minutes(i64),
    Task(&'static str),
    Phase(String),
    LongEvery(i64),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Minutes(n) => write!(f, "minutes must be 1–{}, got {n}", Minutes::MAX),
            ParseError::Task(why) => write!(f, "task {why}"),
            ParseError::Phase(s) => write!(f, "unknown phase {s:?} (focus, short_break, long_break)"),
            ParseError::LongEvery(n) => write!(f, "long break interval must be 1–12, got {n}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Whole minutes, 1..=240.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct Minutes(u16);

impl Minutes {
    pub const MAX: u16 = 240;

    pub fn new(n: i64) -> Result<Minutes, ParseError> {
        if (1..=Self::MAX as i64).contains(&n) {
            Ok(Minutes(n as u16))
        } else {
            Err(ParseError::Minutes(n))
        }
    }

    pub fn get(self) -> u16 {
        self.0
    }

    pub fn ms(self) -> u64 {
        self.0 as u64 * 60_000
    }
}

impl TryFrom<i64> for Minutes {
    type Error = ParseError;
    fn try_from(n: i64) -> Result<Self, ParseError> {
        Minutes::new(n)
    }
}

impl From<Minutes> for i64 {
    fn from(m: Minutes) -> i64 {
        m.0 as i64
    }
}

/// A task label: trimmed, 1..=80 characters, no control characters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Task(String);

impl Task {
    pub const MAX_CHARS: usize = 80;

    pub fn new(s: &str) -> Result<Task, ParseError> {
        let t = s.trim();
        if t.is_empty() {
            return Err(ParseError::Task("is empty"));
        }
        if t.chars().count() > Self::MAX_CHARS {
            return Err(ParseError::Task("is longer than 80 characters"));
        }
        if t.chars().any(char::is_control) {
            return Err(ParseError::Task("contains control characters"));
        }
        Ok(Task(t.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Task {
    type Error = ParseError;
    fn try_from(s: String) -> Result<Self, ParseError> {
        Task::new(&s)
    }
}

impl From<Task> for String {
    fn from(t: Task) -> String {
        t.0
    }
}

/// How many focus sessions make a set before a long break, 1..=12.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct LongEvery(u8);

impl LongEvery {
    pub fn new(n: i64) -> Result<LongEvery, ParseError> {
        if (1..=12).contains(&n) {
            Ok(LongEvery(n as u8))
        } else {
            Err(ParseError::LongEvery(n))
        }
    }
    pub fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<i64> for LongEvery {
    type Error = ParseError;
    fn try_from(n: i64) -> Result<Self, ParseError> {
        LongEvery::new(n)
    }
}

impl From<LongEvery> for i64 {
    fn from(n: LongEvery) -> i64 {
        n.0 as i64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub focus: Minutes,
    pub short_break: Minutes,
    pub long_break: Minutes,
    pub long_every: LongEvery,
    /// Start the break as soon as a focus session ends.
    pub auto_start_breaks: bool,
    /// Start the next focus session as soon as a break ends.
    pub auto_start_focus: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            focus: Minutes(25),
            short_break: Minutes(5),
            long_break: Minutes(15),
            long_every: LongEvery(4),
            auto_start_breaks: true,
            auto_start_focus: false,
        }
    }
}

impl Config {
    pub fn minutes(&self, phase: Phase) -> Minutes {
        match phase {
            Phase::Focus => self.focus,
            Phase::ShortBreak => self.short_break,
            Phase::LongBreak => self.long_break,
        }
    }

    fn auto_start(&self, phase: Phase) -> bool {
        if phase.is_break() {
            self.auto_start_breaks
        } else {
            self.auto_start_focus
        }
    }
}

/// The current instant, supplied by the shell. `day` is the local calendar day
/// number; the core uses it only to roll the daily tally over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub ms: u64,
    pub day: i64,
}

// ── State ────────────────────────────────────────────────────────────────────

/// The timer. Invariants (checked by [`Model::validate`]):
/// - `Running`: `total_ms > 0`.
/// - `Paused`: `0 < remaining_ms <= total_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Timer {
    /// Nothing running. `Model::next` says what a plain start begins.
    Idle,
    /// Counting down against the wall clock, so sleep and restarts are honest.
    Running { phase: Phase, total_ms: u64, ends_at_ms: u64 },
    Paused { phase: Phase, total_ms: u64, remaining_ms: u64 },
    /// A phase ran to the end and the user hasn't moved on yet.
    Complete { phase: Phase },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub day: i64,
    pub focus_done: u32,
    pub focus_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    config: Config,
    timer: Timer,
    /// What a start without an explicit phase begins.
    next: Phase,
    task: Option<Task>,
    /// Focus sessions completed in the current set, `0..=long_every`.
    set_done: u8,
    today: Tally,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorruptState(pub String);

impl fmt::Display for CorruptState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "saved state violates an invariant: {}", self.0)
    }
}

impl std::error::Error for CorruptState {}

impl Model {
    pub fn new(config: Config, now: Now) -> Model {
        Model {
            config,
            timer: Timer::Idle,
            next: Phase::Focus,
            task: None,
            set_done: 0,
            today: Tally { day: now.day, focus_done: 0, focus_ms: 0 },
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn timer(&self) -> Timer {
        self.timer
    }
    pub fn next(&self) -> Phase {
        self.next
    }
    pub fn task(&self) -> Option<&Task> {
        self.task.as_ref()
    }
    pub fn set_done(&self) -> u8 {
        self.set_done
    }
    pub fn today(&self) -> Tally {
        self.today
    }

    /// Re-check the invariants of a model that came from outside (disk).
    pub fn validate(self) -> Result<Model, CorruptState> {
        match self.timer {
            Timer::Running { total_ms: 0, .. } => {
                return Err(CorruptState("running timer with zero length".into()))
            }
            Timer::Paused { total_ms, remaining_ms, .. }
                if remaining_ms == 0 || remaining_ms > total_ms =>
            {
                return Err(CorruptState(format!(
                    "paused with {remaining_ms} ms left of {total_ms} ms"
                )))
            }
            _ => {}
        }
        if self.set_done > self.config.long_every.get() {
            return Err(CorruptState(format!(
                "{} focus sessions done in a set of {}",
                self.set_done,
                self.config.long_every.get()
            )));
        }
        Ok(self)
    }

    /// What follows the active phase if it runs to the end; when nothing is
    /// active, the phase a plain start would begin.
    pub fn upcoming(&self) -> Phase {
        match self.timer {
            Timer::Running { phase, .. } | Timer::Paused { phase, .. } => {
                let done = if phase == Phase::Focus {
                    (self.set_done + 1).min(self.config.long_every.get())
                } else {
                    self.set_done
                };
                self.following(phase, done)
            }
            Timer::Idle | Timer::Complete { .. } => self.next,
        }
    }

    /// The phase after `phase` completes, given the set count *after* it.
    fn following(&self, phase: Phase, set_done: u8) -> Phase {
        match phase {
            Phase::Focus if set_done >= self.config.long_every.get() => Phase::LongBreak,
            Phase::Focus => Phase::ShortBreak,
            Phase::ShortBreak | Phase::LongBreak => Phase::Focus,
        }
    }
}

// ── Inputs, outputs ──────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start a phase. `None` means the suggested next phase / its configured length.
    Start { phase: Option<Phase>, minutes: Option<Minutes>, task: Option<Task> },
    Pause,
    Resume,
    /// Space bar: pause, resume, or start the suggested phase.
    Toggle,
    /// Abandon the running or paused phase (not counted), or dismiss a finished one.
    Stop,
    /// End the current phase early without counting it and move on; when
    /// nothing is running, cycle the suggested next phase.
    Skip,
    /// Add time to the running or paused phase.
    Extend(Minutes),
    SetTask(Option<Task>),
    Configure(Config),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Command(Command),
    /// The clock moved. Never rejected.
    Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Skipped,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub phase: Phase,
    pub outcome: Outcome,
    pub task: Option<Task>,
    pub planned_ms: u64,
    pub elapsed_ms: u64,
    pub ended_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A phase ran to the end. Tell the person.
    Finished { phase: Phase, next: Phase, auto_started: bool, task: Option<Task> },
    /// Append to history.
    Log(Entry),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    Busy(Phase),
    NotRunning,
    NotPaused,
    NothingActive,
    TooLong,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rejected::Busy(p) => write!(f, "{} is already in progress — stop it first", p.label()),
            Rejected::NotRunning => f.write_str("nothing is running"),
            Rejected::NotPaused => f.write_str("nothing is paused"),
            Rejected::NothingActive => f.write_str("nothing to stop"),
            Rejected::TooLong => write!(f, "a phase can't be longer than {} minutes", Minutes::MAX),
        }
    }
}

impl std::error::Error for Rejected {}

pub type Stepped = (Model, Vec<Effect>);

// ── Transition function ──────────────────────────────────────────────────────

pub fn step(model: &Model, input: Input, now: Now) -> Result<Stepped, Rejected> {
    let mut m = model.clone();
    if m.today.day != now.day {
        m.today = Tally { day: now.day, focus_done: 0, focus_ms: 0 };
    }
    let mut fx = Vec::new();

    match input {
        Input::Tick => tick(&mut m, now, &mut fx),
        Input::Command(cmd) => {
            // A phase that already ran out is settled before the command applies,
            // so "pause" a second after the end can't resurrect it.
            tick(&mut m, now, &mut fx);
            command(&mut m, cmd, now, &mut fx)?;
        }
    }
    Ok((m, fx))
}

/// Settle every phase that has run out by `now`. With auto-start on, a long
/// sleep can finish several phases in a row; each one is settled in order.
fn tick(m: &mut Model, now: Now, fx: &mut Vec<Effect>) {
    while let Timer::Running { phase, total_ms, ends_at_ms } = m.timer {
        if now.ms < ends_at_ms {
            return;
        }
        finish(m, phase, total_ms, ends_at_ms, fx);
    }
}

fn finish(m: &mut Model, phase: Phase, total_ms: u64, ends_at_ms: u64, fx: &mut Vec<Effect>) {
    if phase == Phase::Focus {
        m.set_done = (m.set_done + 1).min(m.config.long_every.get());
        m.today.focus_done += 1;
        m.today.focus_ms += total_ms;
    } else if phase == Phase::LongBreak {
        m.set_done = 0;
    }
    let next = m.following(phase, m.set_done);
    if phase == Phase::ShortBreak && m.set_done >= m.config.long_every.get() {
        // A short break was chosen in place of the long one; the set is over.
        m.set_done = 0;
    }
    fx.push(Effect::Log(Entry {
        phase,
        outcome: Outcome::Completed,
        task: m.task.clone(),
        planned_ms: total_ms,
        elapsed_ms: total_ms,
        ended_at_ms: ends_at_ms,
    }));
    let auto = m.config.auto_start(next);
    fx.push(Effect::Finished { phase, next, auto_started: auto, task: m.task.clone() });
    m.next = next;
    if auto {
        // Chain from when the phase actually ended, not from when we noticed,
        // so a late tick (sleep) doesn't stretch the cycle.
        let total = m.config.minutes(next).ms();
        m.timer = Timer::Running { phase: next, total_ms: total, ends_at_ms: ends_at_ms + total };
    } else {
        m.timer = Timer::Complete { phase };
    }
}

fn command(m: &mut Model, cmd: Command, now: Now, fx: &mut Vec<Effect>) -> Result<(), Rejected> {
    match cmd {
        Command::Start { phase, minutes, task } => {
            if let Timer::Running { phase: p, .. } | Timer::Paused { phase: p, .. } = m.timer {
                return Err(Rejected::Busy(p));
            }
            let phase = phase.unwrap_or(m.next);
            let total = minutes.unwrap_or_else(|| m.config.minutes(phase)).ms();
            if task.is_some() {
                m.task = task;
            }
            m.next = phase;
            m.timer = Timer::Running { phase, total_ms: total, ends_at_ms: now.ms + total };
        }
        Command::Pause => {
            let Timer::Running { phase, total_ms, ends_at_ms } = m.timer else {
                return Err(Rejected::NotRunning);
            };
            m.timer = Timer::Paused { phase, total_ms, remaining_ms: remaining(total_ms, ends_at_ms, now) };
        }
        Command::Resume => {
            let Timer::Paused { phase, total_ms, remaining_ms } = m.timer else {
                return Err(Rejected::NotPaused);
            };
            m.timer = Timer::Running { phase, total_ms, ends_at_ms: now.ms + remaining_ms };
        }
        Command::Toggle => {
            let next = match m.timer {
                Timer::Running { .. } => Command::Pause,
                Timer::Paused { .. } => Command::Resume,
                Timer::Idle | Timer::Complete { .. } => Command::Start { phase: None, minutes: None, task: None },
            };
            command(m, next, now, fx)?;
        }
        Command::Stop => match m.timer {
            Timer::Running { phase, total_ms, ends_at_ms } => {
                let left = remaining(total_ms, ends_at_ms, now);
                fx.push(abandoned(m, phase, Outcome::Stopped, total_ms, left, now));
                m.timer = Timer::Idle;
            }
            Timer::Paused { phase, total_ms, remaining_ms } => {
                fx.push(abandoned(m, phase, Outcome::Stopped, total_ms, remaining_ms, now));
                m.timer = Timer::Idle;
            }
            Timer::Complete { .. } => m.timer = Timer::Idle,
            Timer::Idle => return Err(Rejected::NothingActive),
        },
        Command::Skip => match m.timer {
            Timer::Running { phase, total_ms, ends_at_ms } => {
                let left = remaining(total_ms, ends_at_ms, now);
                fx.push(abandoned(m, phase, Outcome::Skipped, total_ms, left, now));
                skip_past(m, phase);
            }
            Timer::Paused { phase, total_ms, remaining_ms } => {
                fx.push(abandoned(m, phase, Outcome::Skipped, total_ms, remaining_ms, now));
                skip_past(m, phase);
            }
            Timer::Idle | Timer::Complete { .. } => {
                let next = m.next;
                skip_past(m, next);
            }
        },
        Command::Extend(by) => {
            let add = by.ms();
            let limit = Minutes::MAX as u64 * 60_000;
            match m.timer {
                Timer::Running { phase, total_ms, ends_at_ms } => {
                    if total_ms + add > limit {
                        return Err(Rejected::TooLong);
                    }
                    m.timer = Timer::Running { phase, total_ms: total_ms + add, ends_at_ms: ends_at_ms + add };
                }
                Timer::Paused { phase, total_ms, remaining_ms } => {
                    if total_ms + add > limit {
                        return Err(Rejected::TooLong);
                    }
                    m.timer = Timer::Paused { phase, total_ms: total_ms + add, remaining_ms: remaining_ms + add };
                }
                Timer::Idle | Timer::Complete { .. } => return Err(Rejected::NotRunning),
            }
        }
        Command::SetTask(task) => m.task = task,
        Command::Configure(config) => {
            m.config = config;
            m.set_done = m.set_done.min(config.long_every.get());
            if let Timer::Idle | Timer::Complete { .. } = m.timer
                && m.next.is_break() {
                    m.next = m.following(Phase::Focus, m.set_done);
                }
        }
    }
    Ok(())
}

/// Not counted; the set and tally are unchanged. Moves the suggestion past `phase`.
fn skip_past(m: &mut Model, phase: Phase) {
    m.timer = Timer::Idle;
    m.next = match phase {
        // Skipping focus still leads to a break: you probably need one.
        Phase::Focus => m.following(Phase::Focus, m.set_done),
        Phase::LongBreak => {
            m.set_done = 0;
            Phase::Focus
        }
        Phase::ShortBreak => {
            if m.set_done >= m.config.long_every.get() {
                m.set_done = 0;
            }
            Phase::Focus
        }
    };
}

fn abandoned(m: &Model, phase: Phase, outcome: Outcome, total_ms: u64, left_ms: u64, now: Now) -> Effect {
    Effect::Log(Entry {
        phase,
        outcome,
        task: m.task.clone(),
        planned_ms: total_ms,
        elapsed_ms: total_ms - left_ms,
        ended_at_ms: now.ms,
    })
}

/// Time left on a running timer. If the wall clock moved backwards the result
/// is capped at the phase length rather than growing past it.
fn remaining(total_ms: u64, ends_at_ms: u64, now: Now) -> u64 {
    ends_at_ms.saturating_sub(now.ms).min(total_ms)
}

// ── Read-only projection for the UI, the socket and OSC status ───────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Idle,
    Running,
    Paused,
    Complete,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct View {
    pub mode: Mode,
    /// The phase shown on the dial: the active one, the one that just finished,
    /// or (when idle) the one a start would begin.
    pub phase: Phase,
    pub next: Phase,
    /// What follows the active phase (equals `next` when nothing is active).
    pub then: Phase,
    pub remaining_ms: u64,
    pub total_ms: u64,
    /// Fraction of the phase still to go, 0..=1.
    pub remaining_frac: f64,
    pub task: Option<String>,
    pub set_done: u8,
    pub long_every: u8,
    pub today_focus_done: u32,
    pub today_focus_ms: u64,
    pub config: Config,
}

pub fn view(m: &Model, now: Now) -> View {
    let (mode, phase, remaining_ms, total_ms) = match m.timer {
        Timer::Idle => {
            let t = m.config.minutes(m.next).ms();
            (Mode::Idle, m.next, t, t)
        }
        Timer::Running { phase, total_ms, ends_at_ms } => {
            (Mode::Running, phase, remaining(total_ms, ends_at_ms, now), total_ms)
        }
        Timer::Paused { phase, total_ms, remaining_ms } => (Mode::Paused, phase, remaining_ms, total_ms),
        Timer::Complete { phase } => (Mode::Complete, phase, 0, m.config.minutes(phase).ms()),
    };
    let today = if m.today.day == now.day { m.today } else { Tally { day: now.day, focus_done: 0, focus_ms: 0 } };
    View {
        mode,
        phase,
        next: m.next,
        then: m.upcoming(),
        remaining_ms,
        total_ms,
        remaining_frac: if total_ms == 0 { 0.0 } else { remaining_ms as f64 / total_ms as f64 },
        task: m.task.as_ref().map(|t| t.as_str().to_owned()),
        set_done: m.set_done,
        long_every: m.config.long_every.get(),
        today_focus_done: today.focus_done,
        today_focus_ms: today.focus_ms,
        config: m.config,
    }
}

/// `mm:ss`, rounding up so the display reads 25:00 at the start and only shows
/// 00:00 once the time is really up.
pub fn clock(ms: u64) -> String {
    let s = ms.div_ceil(1000);
    format!("{:02}:{:02}", s / 60, s % 60)
}
