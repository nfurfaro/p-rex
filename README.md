# p-rex

**A pomodoro timer that lives in a [Rex](https://www.superlogical.com/rex/docs) pane.**

<p align="center">
  <img src="docs/img/running_focus.png" width="32%" alt="Focus session, 15:31 left, two of four sessions done">
  <img src="docs/img/running_short.png" width="32%" alt="Short break, 01:41 left">
  <img src="docs/img/running_long.png" width="32%" alt="Long break, 12:44 left, a full set done">
</p>

`pom` draws a glowing analogue dial with the kitty graphics protocol, follows
your terminal's light or dark theme, and plugs into Rex: it reports progress
in tab headers, takes commands from the command palette, and notifies you when
a phase ends.

- **Focus, short break and long break** with their own colours: amber → rose,
  mint → sky, lavender → orchid.
- **Honest time.** The countdown runs against the wall clock, so sleep, restarts
  and quitting don't lose or invent minutes.
- **Set tracking.** The pips under the clock fill as you finish focus sessions;
  every fourth earns a long break.
- **Scriptable.** `pom ctl` drives the running timer from any shell, with JSON
  output for scripts.
- **Falls back gracefully** to a text dial in terminals without kitty graphics,
  or in tiny panes.

<p align="center">
  <img src="docs/img/running_focus_light.png" width="32%" alt="Focus session on a light theme">
</p>

## Install

Requires Rust (1.88 or newer). Built and tested on macOS.

```sh
git clone https://github.com/nfurfaro/p-rex.git
cd p-rex
cargo install --path .        # installs the `pom` command (~/.cargo/bin/pom)
```

Then add the Rex actions to `~/.config/rex/init.lua` and run `rex config reload`:

```lua
dofile("/path/to/p-rex/rex/pom.lua")
```

Open the palette and type **Pomodoro**. *Pomodoro…* is the main menu; it opens
the timer beside the focused pane if it isn't running yet. To bind it to a key:

```lua
rex.bind("alt+cmd+p", "pom_menu")
```

You can also just run `pom` in any pane.

## Keys (in the pane)

| key | does |
| --- | --- |
| space | start / pause / resume |
| f · b | start focus · start a break |
| n | skip ahead (press twice while running) |
| s | stop, which doesn't count (press twice while running) |
| + | add one minute |
| t | set the task (in the Rex palette, or inline when Rex isn't set up) |
| d | drop the current task; u within a few seconds brings it back |
| m | the Rex menu |
| q | quit. State is saved: a paused timer stays paused, a running one keeps time |

## Control from anywhere

```sh
pom ctl start [focus|short|long] [-m MIN] [-t TASK]
pom ctl pause | resume | toggle | stop | skip | extend [MIN]
pom ctl task TEXT…  |  pom ctl task --clear
pom ctl config --focus 50 --short 10 --auto-breaks true
pom ctl [--json] status
```

Exit status: `0` ok, `1` refused or failed, `2` timer not running, `64` usage.

Defaults: 25 / 5 / 15 minutes, a long break after every 4 focus sessions. A break
starts on its own when a focus session ends; focus waits for you. Change these
with `pom ctl config`, the palette's *Settings…*, or flags when launching
(`pom --focus 50 --no-auto-breaks`; see `pom --help`).

## How it fits Rex

- **Program status (OSC 7501):** the pane reports `working` with progress while a
  phase runs, `idle` while paused, and `done` when a phase finishes. Rex shows
  these in tab headers and the session picker.
- **Palette:** `rex.ui.pick` / `rex.ui.input` power the menu, task prompt,
  custom lengths and settings.
- **Notifications:** when a phase ends, a triple sonar ping (played directly, so
  Focus modes and notification settings can't mute it), a macOS notification
  banner and a terminal bell.

## Data

State lives in `~/.local/state/pom/` (or `$XDG_STATE_HOME/pom`): `state.json`,
`history.jsonl` (one line per finished, skipped or stopped phase) and the control
socket `pom.sock`. The directory is private to your user. Override it with
`$POM_HOME`, which must be a short path because of unix socket limits.
`pom reset` forgets the current state and keeps the history.

Nothing leaves your machine.

## Design

- `src/core.rs` is the pure state machine (`Idle | Running | Paused | Complete`)
  with typed commands, effects and rejections. It does no I/O, and time is passed in.
- `src/render.rs` is the dial renderer, a pure function from a scene to RGBA. It
  draws analytic distance fields with a gradient and glow, and uses SF Pro Rounded
  from the system (DejaVu Sans as a fallback).
- `src/{app,term,ipc,store,notify}.rs` are the shell: terminal, socket, disk and
  notifications.
- `rex/pom.lua` holds the Rex actions.

## Development

```sh
cargo test
```

runs unit tests for the transition rules and a property test. The property test
drives 2,000 random command and clock sequences, including sleeps and config
changes, and checks the invariants and the save/load round trip after every step.

```sh
cargo run --release --example preview -- out
```

renders sample dials (every phase, light and dark) to PNG; the images above come
from it.

## License

[MIT](LICENSE)
