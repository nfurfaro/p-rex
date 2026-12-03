use pom::core::*;
use proptest::prelude::*;

const MIN: u64 = 60_000;

fn at(ms: u64) -> Now {
    Now { ms, day: 0 }
}

/// Manual flow: nothing starts on its own, so each rule can be checked in isolation.
fn cfg() -> Config {
    Config { auto_start_breaks: false, auto_start_focus: false, ..Config::default() }
}

#[test]
fn by_default_a_finished_focus_starts_its_break() {
    let m = go(&Model::new(Config::default(), at(0)), start(), 0);
    let (m, fx) = tick(&m, 25 * MIN);
    assert_eq!(m.timer(), Timer::Running { phase: Phase::ShortBreak, total_ms: 5 * MIN, ends_at_ms: 30 * MIN });
    assert!(fx.iter().any(|e| matches!(e, Effect::Finished { auto_started: true, next: Phase::ShortBreak, .. })));
    // The break ending doesn't start focus on its own.
    let (m, _) = tick(&m, 30 * MIN);
    assert_eq!(m.timer(), Timer::Complete { phase: Phase::ShortBreak });
}

fn go(m: &Model, cmd: Command, t: u64) -> Model {
    step(m, Input::Command(cmd), at(t)).expect("accepted").0
}

fn tick(m: &Model, t: u64) -> (Model, Vec<Effect>) {
    step(m, Input::Tick, at(t)).expect("tick never rejected")
}

fn start() -> Command {
    Command::Start { phase: None, minutes: None, task: None }
}

#[test]
fn pause_and_resume_keep_the_remaining_time() {
    let m = Model::new(cfg(), at(0));
    let m = go(&m, start(), 0);
    let m = go(&m, Command::Pause, 10 * MIN);
    assert_eq!(view(&m, at(99 * MIN)).remaining_ms, 15 * MIN, "paused time doesn't drain");
    let m = go(&m, Command::Resume, 100 * MIN);
    assert_eq!(view(&m, at(105 * MIN)).remaining_ms, 10 * MIN);
}

#[test]
fn a_finished_focus_counts_and_suggests_a_break() {
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    let (m, fx) = tick(&m, 25 * MIN);
    assert_eq!(m.timer(), Timer::Complete { phase: Phase::Focus });
    assert_eq!(m.set_done(), 1);
    assert_eq!(m.today().focus_done, 1);
    assert_eq!(m.next(), Phase::ShortBreak);
    assert!(fx.iter().any(|e| matches!(e, Effect::Finished { phase: Phase::Focus, next: Phase::ShortBreak, auto_started: false, .. })));
}

#[test]
fn every_fourth_focus_earns_a_long_break_then_the_set_resets() {
    let mut m = Model::new(cfg(), at(0));
    let mut t = 0;
    for i in 1..=4 {
        m = go(&m, Command::Start { phase: Some(Phase::Focus), minutes: None, task: None }, t);
        t += 25 * MIN;
        m = tick(&m, t).0;
        assert_eq!(m.set_done(), i);
    }
    assert_eq!(m.next(), Phase::LongBreak);
    m = go(&m, start(), t);
    t += 15 * MIN;
    m = tick(&m, t).0;
    assert_eq!(m.set_done(), 0);
    assert_eq!(m.next(), Phase::Focus);
}

#[test]
fn stop_abandons_without_counting() {
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    let (m, fx) = step(&m, Input::Command(Command::Stop), at(5 * MIN)).unwrap();
    assert_eq!(m.timer(), Timer::Idle);
    assert_eq!(m.today().focus_done, 0);
    assert_eq!(m.next(), Phase::Focus, "the same phase is offered again");
    assert!(matches!(&fx[..], [Effect::Log(Entry { outcome: Outcome::Stopped, elapsed_ms, .. })] if *elapsed_ms == 5 * MIN));
}

#[test]
fn skipping_focus_offers_a_break_but_counts_nothing() {
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    let m = go(&m, Command::Skip, MIN);
    assert_eq!((m.timer(), m.next(), m.set_done()), (Timer::Idle, Phase::ShortBreak, 0));
    let m = go(&m, Command::Skip, MIN);
    assert_eq!(m.next(), Phase::Focus, "skipping while idle cycles the suggestion");
}

#[test]
fn commands_that_make_no_sense_are_refused() {
    let idle = Model::new(cfg(), at(0));
    assert_eq!(step(&idle, Input::Command(Command::Pause), at(0)).unwrap_err(), Rejected::NotRunning);
    assert_eq!(step(&idle, Input::Command(Command::Resume), at(0)).unwrap_err(), Rejected::NotPaused);
    assert_eq!(step(&idle, Input::Command(Command::Stop), at(0)).unwrap_err(), Rejected::NothingActive);
    let running = go(&idle, start(), 0);
    assert_eq!(step(&running, Input::Command(start()), at(1)).unwrap_err(), Rejected::Busy(Phase::Focus));
    let huge = Minutes::new(240).unwrap();
    assert_eq!(step(&running, Input::Command(Command::Extend(huge)), at(1)).unwrap_err(), Rejected::TooLong);
}

#[test]
fn a_command_after_the_end_settles_the_phase_first() {
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    // Pausing a second after it ended must not revive it.
    let r = step(&m, Input::Command(Command::Pause), at(25 * MIN + 1000));
    assert_eq!(r.unwrap_err(), Rejected::NotRunning);
}

#[test]
fn extend_adds_time_to_running_and_paused() {
    let one = Minutes::new(1).unwrap();
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    let m = go(&m, Command::Extend(one), MIN);
    assert_eq!(view(&m, at(MIN)).remaining_ms, 25 * MIN);
    let m = go(&m, Command::Pause, 2 * MIN);
    let m = go(&m, Command::Extend(one), 3 * MIN);
    assert_eq!(view(&m, at(3 * MIN)).remaining_ms, 25 * MIN);
    assert_eq!(view(&m, at(3 * MIN)).total_ms, 27 * MIN);
}

#[test]
fn auto_start_chains_from_the_real_end_even_across_sleep() {
    let c = Config { auto_start_breaks: true, auto_start_focus: true, ..cfg() };
    let m = go(&Model::new(c, at(0)), start(), 0);
    // Asleep for 25 + 5 + 10 minutes: focus and break both finished; focus #2 is 10 min in.
    let (m, fx) = tick(&m, 40 * MIN);
    assert_eq!(m.timer(), Timer::Running { phase: Phase::Focus, total_ms: 25 * MIN, ends_at_ms: 55 * MIN });
    assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Finished { .. })).count(), 2);
}

#[test]
fn a_clock_that_goes_backwards_never_shows_more_than_the_phase() {
    let m = go(&Model::new(cfg(), at(0)), start(), 10 * MIN);
    assert_eq!(view(&m, at(0)).remaining_ms, 25 * MIN);
    let m = go(&m, Command::Pause, 0);
    assert!(m.clone().validate().is_ok());
}

#[test]
fn the_daily_tally_rolls_over() {
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    let m = tick(&m, 25 * MIN).0;
    assert_eq!(m.today().focus_done, 1);
    let m = step(&m, Input::Tick, Now { ms: 26 * MIN, day: 1 }).unwrap().0;
    assert_eq!(m.today(), Tally { day: 1, focus_done: 0, focus_ms: 0 });
}

#[test]
fn boundary_types_reject_bad_values() {
    assert!(Minutes::new(0).is_err() && Minutes::new(241).is_err() && Minutes::new(240).is_ok());
    assert!(Task::new("   ").is_err());
    assert!(Task::new("a\nb").is_err());
    assert!(Task::new(&"x".repeat(81)).is_err());
    assert_eq!(Task::new("  spec  ").unwrap().as_str(), "spec");
    assert!(LongEvery::new(0).is_err() && LongEvery::new(13).is_err());
    assert!(serde_json::from_str::<Minutes>("0").is_err(), "deserialising goes through the parser");
}

#[test]
fn saved_state_that_breaks_invariants_is_refused() {
    let m = go(&Model::new(cfg(), at(0)), start(), 0);
    let m = go(&m, Command::Pause, MIN);
    let mut v = serde_json::to_value(&m).unwrap();
    v["timer"]["remaining_ms"] = serde_json::json!(0);
    let bad: Model = serde_json::from_value(v).unwrap();
    assert!(bad.validate().is_err());
}

#[test]
fn clock_rounds_up() {
    assert_eq!(clock(25 * MIN), "25:00");
    assert_eq!(clock(25 * MIN - 1), "25:00");
    assert_eq!(clock(1), "00:01");
    assert_eq!(clock(0), "00:00");
}

// ── Property: any sequence of commands and clock moves keeps every invariant ──

fn arb_phase() -> impl Strategy<Value = Option<Phase>> {
    prop_oneof![Just(None), Just(Some(Phase::Focus)), Just(Some(Phase::ShortBreak)), Just(Some(Phase::LongBreak))]
}

fn arb_cmd() -> impl Strategy<Value = Command> {
    prop_oneof![
        3 => (arb_phase(), proptest::option::of(1i64..=50)).prop_map(|(phase, m)| Command::Start {
            phase,
            minutes: m.map(|m| Minutes::new(m).unwrap()),
            task: None
        }),
        2 => Just(Command::Pause),
        2 => Just(Command::Resume),
        3 => Just(Command::Toggle),
        1 => Just(Command::Stop),
        1 => Just(Command::Skip),
        1 => (1i64..=30).prop_map(|m| Command::Extend(Minutes::new(m).unwrap())),
        1 => proptest::option::of("[a-z ]{1,20}").prop_map(|t| Command::SetTask(t.and_then(|t| Task::new(&t).ok()))),
        1 => (1i64..=60, 1i64..=20, 1i64..=40, 1i64..=8, any::<bool>(), any::<bool>()).prop_map(|(f, s, l, e, ab, af)| {
            Command::Configure(Config {
                focus: Minutes::new(f).unwrap(),
                short_break: Minutes::new(s).unwrap(),
                long_break: Minutes::new(l).unwrap(),
                long_every: LongEvery::new(e).unwrap(),
                auto_start_breaks: ab,
                auto_start_focus: af,
            })
        }),
    ]
}

fn arb_step() -> impl Strategy<Value = (Option<Command>, u64)> {
    // Time moves forward by 0..90 minutes between inputs (with jumps for sleep).
    (proptest::option::weighted(0.7, arb_cmd()), prop_oneof![0u64..2 * MIN, 0u64..90 * MIN])
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, ..ProptestConfig::default() })]

    #[test]
    fn invariants_hold_under_any_sequence(steps in proptest::collection::vec(arb_step(), 1..80)) {
        let mut t = 1_000_000u64;
        let mut m = Model::new(Config::default(), at(t));
        for (cmd, dt) in steps {
            t += dt;
            let before = m.clone();
            let input = cmd.map(Input::Command).unwrap_or(Input::Tick);
            match step(&m, input.clone(), at(t)) {
                Ok((next, fx)) => {
                    // Completions are logged and announced one-for-one.
                    let done = fx.iter().filter(|e| matches!(e, Effect::Log(Entry { outcome: Outcome::Completed, .. }))).count();
                    let told = fx.iter().filter(|e| matches!(e, Effect::Finished { .. })).count();
                    prop_assert_eq!(done, told);
                    // The tally only grows within a day.
                    prop_assert!(next.today().focus_done >= before.today().focus_done);
                    m = next;
                }
                Err(_) => {
                    prop_assert!(input != Input::Tick, "ticks are never rejected");
                    // A refused command changes nothing; the shell then ticks as usual.
                    m = step(&m, Input::Tick, at(t)).unwrap().0;
                }
            }
            // Every reachable model passes its own validation and survives a save/load.
            prop_assert!(m.clone().validate().is_ok(), "{:?}", m);
            let back: Model = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
            prop_assert_eq!(&back, &m);
            let v = view(&m, at(t));
            prop_assert!(v.remaining_ms <= v.total_ms);
            prop_assert!((0.0..=1.0).contains(&v.remaining_frac));
            prop_assert!(v.set_done <= v.long_every);
            // A running timer is never already past its end after a step.
            if let Timer::Running { ends_at_ms, .. } = m.timer() {
                prop_assert!(ends_at_ms > t);
            }
        }
    }

    #[test]
    fn pause_resume_is_lossless(work in 0u64..25 * MIN, away in 0u64..1000 * MIN) {
        let m = go(&Model::new(Config::default(), at(0)), start(), 0);
        let m = go(&m, Command::Pause, work);
        let left = view(&m, at(work)).remaining_ms;
        prop_assume!(left > 0);
        let m = go(&m, Command::Resume, work + away);
        prop_assert_eq!(view(&m, at(work + away)).remaining_ms, left);
    }
}
