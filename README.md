# pom

A pomodoro timer for a [Rex](https://www.superlogical.com/rex/docs) pane. It draws the
dial with the kitty graphics protocol and uses Rex's command palette for choices.

```sh
cargo install --path .        # installs ~/.cargo/bin/pom
```

Add this to `~/.config/rex/init.lua`, then run `rex config reload`:

```lua
dofile(os.getenv("HOME") .. "/dev/pom/rex/pom.lua")
```

Open the palette and type **Pomodoro**. *Pomodoro…* is the main menu. It opens
the timer beside the focused pane if it isn't running yet.

## Keys (in the pane)

| key | does |
| --- | --- |
| space | start / pause / resume |
| f · b | start focus · start a break |
| n | skip ahead (press twice while running) |
| s | stop, which doesn't count (press twice while running) |
| + | add one minute |
| t | set the task (in the Rex palette, or inline when Rex isn't set up) |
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

Defaults: 25 / 5 / 15 minutes, a long break after every 4 focus sessions. A break
starts on its own when a focus session ends; focus waits for you.

## How it fits Rex

- **Program status (OSC 7501):** the pane reports `working` with progress while a
  phase runs, `idle` while paused, and `done` when a phase finishes. Rex shows
  these in tab headers and the session picker.
- **Palette:** `rex.ui.pick` / `rex.ui.input` power the menu, task prompt,
  custom lengths and settings.
- **Notifications:** a macOS notification with sound when a phase ends, plus a
  terminal bell.

## Layout

- `src/core.rs` is the pure state machine (`Idle | Running | Paused | Complete`)
  with typed commands, effects and rejections. It does no I/O, and time is passed in.
- `src/render.rs` is the dial renderer, a pure function from a scene to RGBA. It
  draws analytic distance fields with a gradient and glow, and uses SF Pro Rounded.
- `src/{app,term,ipc,store,notify}.rs` are the shell: terminal, socket, disk and
  notifications.
- `rex/pom.lua` holds the Rex actions.

State lives in `~/.local/state/pom/` (`state.json`, `history.jsonl`, `pom.sock`).
Override it with `$POM_HOME`, which must be a short path because of unix socket limits.

## Tests

`cargo test` runs unit tests for the transition rules and a property test. The
property test drives 2,000 random command and clock sequences, including sleeps
and config changes, and checks the invariants and the save/load round trip after
every step.

`cargo run --release --example preview -- OUT_DIR` renders sample dials to PNG.
