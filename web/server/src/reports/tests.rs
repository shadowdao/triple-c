use std::io::Write;
use std::process::{Command, Stdio};

use super::*;

const NOW: i64 = 1_766_600_000_000;

fn id(n: u128) -> TerminalId {
    TerminalId(Uuid::from_u128(n))
}

fn system(n: u128) -> SystemId {
    SystemId(Uuid::from_u128(n))
}

fn time(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap()
}

fn after(seconds: i64) -> DateTime<Utc> {
    time(NOW + seconds * 1000)
}

/// What the script prints for one terminal, which was opened 1000 s ago by a clock
/// that is an hour late, `at` seconds after [`NOW`].
struct Says {
    at: i64,
    answers: &'static str,
    /// The event, and how many seconds after [`NOW`] it was.
    hook: Option<(&'static str, i64)>,
}

fn says(at: i64, answers: &'static str, hook: Option<(&'static str, i64)>) -> Look {
    let says = Says { at, answers, hook };
    look::read(&says.text()).unwrap()
}

impl Says {
    fn text(&self) -> String {
        let clock = |at: i64| NOW - 3_600_000 + at * 1000;
        let opened = clock(-1000) / 1000;
        let at = clock(self.at);
        let answers = self.answers;
        let mut text = format!(
            "N\t{at}\nP\t{}\t7\tthere\t{opened}\t\twork\nA\t{answers}\n",
            id(1).0
        );
        if let Some((event, at)) = self.hook {
            let hook = json!([{ "id": id(1).0, "v": 1, "event": event, "at": clock(at),
                                "kind": "rate_limit", "message": "All links checked." }]);
            text += &format!("R\t{hook}\n");
        }
        text
    }
}

const IDLE: &str = r#"0	[{"pid":7,"status":"idle"}]"#;
const BUSY: &str = r#"0	[{"pid":7,"status":"busy"}]"#;
const ASKS: &str = r#"0	[{"pid":7,"status":"waiting","waitingFor":"permission prompt"}]"#;

fn state_of(look: &Look, before: Option<(State, Option<i64>)>) -> Verdict {
    judge(look, id(1), before, TimeDelta::seconds(180))
}

#[test]
fn the_state_follows_from_what_claude_code_says_and_not_from_the_hooks_alone() {
    use State::*;
    let stop = Some(("Stop", -5));
    for (answers, hook, expected) in [
        (BUSY, stop, Verdict::Is(Working, None)),
        // The end of the main turn, after a subagent has asked for something.
        (ASKS, stop, Verdict::Is(NeedsYou, Some(PERMISSION))),
        (IDLE, stop, Verdict::Is(Done, None)),
        (IDLE, None, Verdict::Is(Ready, None)),
        (IDLE, Some(("Interrupt", -5)), Verdict::Is(Ready, None)),
        (
            IDLE,
            Some(("UserPromptSubmit", -5)),
            Verdict::Is(Ready, None),
        ),
        // It was asked for something right after Claude Code had answered.
        (
            IDLE,
            Some(("UserPromptSubmit", 0)),
            Verdict::Is(Working, None),
        ),
        (
            IDLE,
            Some(("StopFailure", -5)),
            Verdict::Is(Failed, Some("usage limit reached")),
        ),
        (
            r#"0	[{"pid":7,"status":"waiting","waitingFor":"input needed"}]"#,
            stop,
            Verdict::Is(NeedsYou, Some(QUESTION)),
        ),
        // What a later version may wait for.
        (
            r#"0	[{"pid":7,"status":"waiting","waitingFor":"something new"}]"#,
            stop,
            Verdict::Is(NeedsYou, Some(WAITS)),
        ),
        (
            r#"0	[{"pid":7,"status":"waiting"}]"#,
            stop,
            Verdict::Is(NeedsYou, Some(WAITS)),
        ),
        // The person opened it.
        (
            r#"0	[{"pid":7,"status":"waiting","waitingFor":"dialog open"}]"#,
            stop,
            Verdict::Is(Done, None),
        ),
        // Of another process, such as one in the background.
        (
            r#"0	[{"pid":8,"status":"waiting"}]"#,
            stop,
            Verdict::Is(Starting, Some(NOT_STARTED)),
        ),
        (r#"0	[{"pid":7}]"#, stop, Verdict::Nothing(DOES_NOT_TELL)),
        (
            r#"0	[{"pid":7,"status":"new"}]"#,
            stop,
            Verdict::Nothing(DOES_NOT_TELL),
        ),
        ("1	", stop, Verdict::Nothing(DOES_NOT_TELL)),
        ("0	nonsense", stop, Verdict::Nothing(DOES_NOT_TELL)),
    ] {
        assert_eq!(
            state_of(&says(0, answers, hook), None),
            expected,
            "{answers} {hook:?}"
        );
    }
}

#[test]
fn without_hooks_the_end_of_work_still_counts_as_done() {
    let look = says(0, IDLE, None);
    for before in [State::Working, State::NeedsYou, State::Done] {
        let done = Verdict::Is(State::Done, None);
        assert_eq!(state_of(&look, Some((before, Some(7)))), done);
    }
    let ready = Verdict::Is(State::Ready, None);
    assert_eq!(state_of(&look, Some((State::Ready, Some(7)))), ready);
}

#[test]
fn a_question_of_any_claude_in_a_terminal_comes_before_everything_else() {
    let text = format!(
        "N\t{NOW}\nP\t{0}\t7\tthere\t1766500000\t\tx\nP\t{0}\t8\tthere\t1766500000\t\tx\n\
         A\t0\t[{{\"pid\":7,\"status\":\"busy\"}},{{\"pid\":8,\"status\":\"waiting\"}}]\n",
        id(1).0
    );
    let look = look::read(&text).unwrap();
    let expected = Verdict::Is(State::NeedsYou, Some(WAITS));
    assert_eq!(state_of(&look, None), expected);
}

#[test]
fn what_is_not_listed_is_starting_or_ended_or_does_not_tell() {
    let of = |how: &str, opened: i64, answers: &str| {
        let opened = NOW / 1000 - opened;
        let text = format!(
            "N\t{NOW}\nP\t{}\t7\t{how}\t{opened}\t\tx\nA\t{answers}\n",
            id(1).0
        );
        look::read(&text).unwrap()
    };
    use Verdict::{Is, Nothing};
    let listed = Some((State::Working, Some(7)));
    let starting = Some((State::Starting, None));
    for (how, opened, answers, before, expected) in [
        ("there", 10, "0\t[]", None, Is(State::Starting, None)),
        (
            "there",
            200,
            "0\t[]",
            starting,
            Is(State::Starting, Some(NOT_STARTED)),
        ),
        // Claude Code is just being updated.
        ("there", 10, "1\t", starting, Is(State::Starting, None)),
        ("there", 200, "1\t", starting, Nothing(DOES_NOT_TELL)),
        ("there", 10, "1\t", listed, Nothing(DOES_NOT_TELL)),
        ("there", 10, "0\t[]", listed, Nothing(DOES_NOT_TELL)),
        ("gone", 10, "0\t[]", listed, Is(State::Ended, None)),
        ("gone", 10, "0\t[]", None, Is(State::Ended, None)),
        // Another process is there instead.
        (
            "there",
            10,
            "0\t[]",
            Some((State::Done, Some(6))),
            Is(State::Ended, None),
        ),
        // It never counts as ended only because nobody finds it.
        ("elsewhere", 200, "0\t[]", listed, Nothing(ELSEWHERE)),
        ("elsewhere", 10, "0\t[]", None, Nothing(ELSEWHERE)),
    ] {
        let look = of(how, opened, answers);
        assert_eq!(
            state_of(&look, before),
            expected,
            "{how} {opened} {answers}"
        );
    }
    let nobody = look::read(&format!("N\t{NOW}\nQ\t{}\n", id(1).0)).unwrap();
    assert_eq!(state_of(&nobody, listed), Nothing(NO_ANSWER));
    let gone = look::read(&format!("N\t{NOW}\n")).unwrap();
    assert_eq!(state_of(&gone, listed), Is(State::Ended, None));
}

#[test]
fn what_a_system_makes_up_is_left_out_or_cut() {
    assert!(look::read("").is_none());
    assert!(look::read("sh: not found").is_none());
    for at in ["-1", "x", "99999999999999999", "9223372036854775807"] {
        assert!(look::read(&format!("N\t{at}\n")).is_none(), "{at}");
    }
    let known = id(1).0;
    let mut text = format!("N\t{NOW}\nP\t{known}\t7\tthere\t1766500000\t\ta\u{202e}b\u{200b}\n");
    // No ID, one in capitals, no process, a time from nowhere, too little.
    let capitals = "ABCDEF00-0000-4000-8000-000000000001";
    for line in [
        "P\t../x\t7\tthere\t1766500000\t\tx".to_owned(),
        format!("P\t{capitals}\t7\tthere\t1766500000\t\tx"),
        format!("P\t{}\tseven\tthere\t1766500000\t\tx", id(2).0),
        format!("P\t{}\t7\tthere\t-5\t\tx", id(2).0),
        format!("P\t{}\t7\tthere\t99999999999\t\tx", id(2).0),
        format!("P\t{}\t7", id(2).0),
        "\u{0}\u{0}".to_owned(),
    ] {
        text += &format!("{line}\n");
    }
    let hook = |id: Uuid, more: Value| {
        let mut hook = json!({ "id": id, "v": 1, "event": "Stop", "at": NOW });
        hook.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        hook
    };
    // Of a terminal that is not there, of another version, an event and times
    // that there are not.
    let hooks = json!([
        hook(id(9).0, json!({})),
        hook(known, json!({ "v": 2 })),
        5,
        null,
        hook(known, json!({ "event": "Start" })),
        hook(known, json!({ "at": "soon" })),
        hook(known, json!({ "at": -1 })),
        hook(known, json!({ "at": i64::MAX }))
    ]);
    text += &format!("R\t{hooks}\n");
    let read = look::read(&text).unwrap();
    assert_eq!(read.terminals.len(), 1);
    assert_eq!(read.terminals[&id(1)].name.as_deref(), Some("ab"));
    assert!(read.hooks.is_empty());
    // A message that is no text is none.
    let hooks = json!([hook(
        known,
        json!({ "message": { "a": 1 }, "kind": 5, "new": 1 })
    )]);
    let read = look::read(&format!("{text}R\t{hooks}\n")).unwrap();
    assert_eq!(read.hooks[&id(1)].message, None);

    let mut text = format!("N\t{NOW}\n");
    for n in 0..1000 {
        text += &format!(
            "P\t{}\t{n}\tthere\t1766500000\t\t{}\n",
            id(n).0,
            "é".repeat(500)
        );
        text += &format!(
            "P\t{}\t{n}\tthere\t1766500000\t\tx\nQ\t{}\n",
            id(0).0,
            id(n).0
        );
    }
    let read = look::read(&text).unwrap();
    assert_eq!((read.terminals.len(), read.stuck.len()), (20, 20));
    assert_eq!(read.terminals[&id(0)].processes.len(), 20);
    assert_eq!(
        read.terminals[&id(1)]
            .name
            .as_ref()
            .unwrap()
            .chars()
            .count(),
        80
    );
}

/// The memory of one system, with one connection.
struct World {
    reports: Reports,
    timing: ReportTiming,
}

const OWNER: Uuid = Uuid::from_u128(77);

impl World {
    fn new() -> World {
        World {
            reports: Reports::default(),
            timing: ReportTiming::default(),
        }
    }

    fn look(&self, at: i64, look: Look) {
        self.result(at, Ok((look, true)));
    }

    fn result(&self, at: i64, result: Result<(Look, bool), AgentError>) {
        let one = connected(1, OWNER, 1);
        // Whatever its turn is.
        if let Some(system) = self.reports.lock().systems.get_mut(&one.system) {
            system.looked = DateTime::<Utc>::MIN_UTC;
        }
        let due = self.reports.due(&[one], after(at), &self.timing);
        assert_eq!(due.len(), 1);
        self.reports
            .looked(one.system, result, after(at), &self.timing);
    }

    fn overview(&self, at: i64) -> Overview {
        let names = HashMap::from([(system(1), "box".to_owned())]);
        self.reports
            .of(OWNER, &names, |_| Some(1), after(at), &self.timing)
    }

    fn only(&self, at: i64) -> Report {
        let mut agents = self.overview(at).agents;
        assert_eq!(agents.len(), 1);
        agents.remove(0)
    }
}

fn connected(n: u128, owner: Uuid, connection: u64) -> Connected {
    Connected {
        owner,
        system: system(n),
        connection,
    }
}

#[test]
fn done_counts_until_its_owner_opens_it_and_each_change_has_a_higher_number() {
    let world = World::new();
    world.look(0, says(0, BUSY, Some(("UserPromptSubmit", -30))));
    let working = world.only(0);
    assert_eq!((working.state, working.counts), (State::Working, false));
    assert_eq!(working.message, None);

    world.look(10, says(10, IDLE, Some(("Stop", 5))));
    let done = world.only(10);
    assert_eq!((done.state, done.counts), (State::Done, true));
    assert_eq!(done.message.as_deref(), Some("All links checked."));
    // By our clock, though the system's is an hour late.
    assert_eq!(done.since, after(5));
    assert!(done.change > working.change);

    world.look(20, says(20, IDLE, Some(("Stop", 5))));
    assert_eq!(world.only(20), done);
    world.reports.seen(system(1), id(1), after(21));
    world.look(30, says(30, IDLE, Some(("Stop", 5))));
    let seen = world.only(30);
    assert_eq!((seen.counts, seen.change), (false, done.change));

    // Done again, and nobody has seen it at work in between.
    world.look(40, says(40, IDLE, Some(("Stop", 35))));
    let again = world.only(40);
    assert!(again.counts && again.change > done.change);
    assert_eq!(again.since, after(35));
    // Also if the clock goes back.
    world.look(39, says(39, IDLE, Some(("Stop", 38))));
    assert!(world.only(39).change > again.change);

    // It ended while they were there, which is only found later.
    world.reports.seen(system(1), id(1), after(48));
    world.look(50, says(50, IDLE, Some(("Stop", 45))));
    assert!(!world.only(50).counts);
}

#[test]
fn work_in_the_background_ends_when_it_does_and_not_with_the_turn() {
    let world = World::new();
    world.look(0, says(0, BUSY, Some(("Stop", -30))));
    world.reports.seen(system(1), id(1), after(-10));
    world.look(10, says(10, IDLE, Some(("Stop", -30))));
    let done = world.only(10);
    assert_eq!((done.since, done.counts), (after(0), true));
}

#[test]
fn what_needs_somebody_counts_also_after_it_was_opened() {
    let world = World::new();
    world.look(0, says(0, ASKS, None));
    world.reports.seen(system(1), id(1), after(1));
    world.look(60, says(60, ASKS, None));
    let report = world.only(60);
    assert_eq!((report.state, report.counts), (State::NeedsYou, true));
    assert_eq!((report.reason, report.since), (Some(PERMISSION), after(0)));
}

#[test]
fn no_time_is_in_the_future_or_before_the_terminal() {
    for (at, expected) in [(500, 0), (-100_000, -1000)] {
        let world = World::new();
        world.look(0, says(0, IDLE, Some(("Stop", at))));
        assert_eq!(world.only(0).since, after(expected), "{at}");
    }
}

#[test]
fn a_few_looks_without_an_answer_change_nothing_and_more_do() {
    for miss in [
        || Err(AgentError::TimedOut),
        || Ok((says(5, "1\t", Some(("Stop", -5))), true)),
        || {
            Ok((
                look::read(&format!("N\t{NOW}\nQ\t{}\n", id(1).0)).unwrap(),
                true,
            ))
        },
    ] {
        let world = World::new();
        world.look(0, says(0, ASKS, None));
        world.result(1, miss());
        world.result(2, miss());
        assert_eq!(world.only(2).state, State::NeedsYou);
        world.result(3, miss());
        let unknown = world.only(3);
        assert_eq!((unknown.state, unknown.counts), (State::Unknown, false));
        assert!(unknown.reason.is_some() && unknown.message.is_none());
        world.look(4, says(4, ASKS, None));
        assert_eq!(world.only(4).state, State::NeedsYou);
        // The count begins again.
        world.result(5, miss());
        assert_eq!(world.only(5).state, State::NeedsYou);
    }
}

#[test]
fn a_full_service_is_no_failure_but_an_old_answer_is_not_told_as_new() {
    let world = World::new();
    world.look(0, says(0, BUSY, None));
    for at in 1..10 {
        world.result(at, Err(AgentError::Full));
    }
    assert_eq!(world.only(10).state, State::Working);
    assert_eq!(world.only(179).state, State::Working);
    let stale = world.only(180);
    assert_eq!(
        (stale.state, stale.reason),
        (State::Unknown, Some(NO_ANSWER))
    );
}

#[test]
fn a_system_that_is_away_is_not_connected_at_once_and_until_it_has_answered() {
    let world = World::new();
    world.look(0, says(0, ASKS, None));
    let names = HashMap::from([(system(1), "box".to_owned())]);
    let state = |connection: Option<u64>, at| {
        let reports = &world.reports;
        let overview = reports.of(OWNER, &names, |_| connection, after(at), &world.timing);
        (overview.agents[0].state, overview.count)
    };
    assert_eq!(state(Some(1), 1), (State::NeedsYou, 1));
    assert_eq!(state(None, 1), (State::NotConnected, 0));
    // Another connection: whatever was known may be over.
    assert_eq!(state(Some(2), 1), (State::NotConnected, 0));
    let two = connected(1, OWNER, 2);
    assert_eq!(world.reports.due(&[two], after(1), &world.timing).len(), 1);
    assert_eq!(state(Some(2), 1), (State::NotConnected, 0));
    let look = (says(1, ASKS, None), true);
    world
        .reports
        .looked(system(1), Ok(look), after(1), &world.timing);
    assert_eq!(state(Some(2), 1), (State::NeedsYou, 1));
}

#[test]
fn a_terminal_that_is_gone_has_ended_and_is_forgotten_later() {
    let world = World::new();
    world.look(0, says(0, IDLE, Some(("Stop", -5))));
    world.look(10, look::read(&format!("N\t{NOW}\n")).unwrap());
    let ended = world.only(10);
    assert_eq!(
        (ended.state, ended.message, ended.counts),
        (State::Ended, None, false)
    );
    assert!(world.overview(10 + 3600).agents.is_empty());
    world
        .reports
        .tidy(|_, _| true, after(10 + 3600), &world.timing);
    assert_eq!(world.reports.lock().count(), 0);
}

#[test]
fn a_terminal_that_was_closed_does_not_come_back_with_a_look_that_began_before() {
    let world = World::new();
    world.look(0, says(0, IDLE, None));
    let one = connected(1, OWNER, 1);
    let begin = |at| world.reports.due(&[one], after(at), &world.timing).len();
    assert_eq!(begin(40), 1);
    world.reports.closed(system(1), id(1));
    assert!(world.overview(40).agents.is_empty());
    let look = || Ok((says(40, IDLE, None), true));
    let looked = |at| {
        world
            .reports
            .looked(system(1), look(), after(at), &world.timing)
    };
    looked(41);
    assert!(world.overview(41).agents.is_empty());
    // If it is there all the same, it is not hidden for ever.
    assert_eq!(begin(80), 1);
    looked(81);
    assert_eq!(world.overview(81).agents.len(), 1);
}

#[test]
fn messages_go_when_they_are_turned_off_and_with_their_system() {
    let world = World::new();
    let look = || says(0, IDLE, Some(("Stop", -5)));
    world.result(0, Ok((look(), false)));
    assert_eq!(world.only(0).message, None);
    world.look(1, look());
    assert_eq!(world.reports.with_messages(OWNER), [system(1)]);
    world.reports.drop_messages(system(1));
    assert_eq!(
        (world.only(1).message, world.only(1).state),
        (None, State::Done)
    );
    assert!(world.reports.with_messages(OWNER).is_empty());

    world.look(2, look());
    world.reports.tidy(|_, _| false, after(3), &world.timing);
    assert!(world.reports.lock().systems.is_empty());
    world.look(4, look());
    let day = 24 * 3600;
    world
        .reports
        .tidy(|_, _| true, after(3 + day), &world.timing);
    assert_eq!(world.reports.lock().systems.len(), 1);
    world
        .reports
        .tidy(|_, _| true, after(4 + day), &world.timing);
    assert!(world.reports.lock().systems.is_empty());
}

#[test]
fn nobody_is_told_of_the_systems_of_others() {
    let world = World::new();
    world.look(0, says(0, ASKS, None));
    let names = HashMap::from([(system(1), "box".to_owned())]);
    let of = |owner, names| {
        let reports = &world.reports;
        reports
            .of(owner, names, |_| Some(1), after(0), &world.timing)
            .all
    };
    assert_eq!(of(OWNER, &names), 1);
    // Also if one of the two is wrong.
    assert_eq!(of(Uuid::from_u128(78), &names), 0);
    assert_eq!(of(OWNER, &HashMap::new()), 0);
}

#[test]
fn looks_are_few_at_once_and_none_is_forgotten() {
    let world = World::new();
    let all: Vec<Connected> = (0..30)
        .map(|n| connected(n, Uuid::from_u128(n / 3), 1))
        .collect();
    let mut seen = HashSet::new();
    for _ in 0..10 {
        let due = world.reports.due(&all, after(0), &world.timing);
        assert!(due.len() <= MOST_LOOKS);
        for owner in 0..10 {
            let of_owner = due.iter().filter(|one| one.owner == Uuid::from_u128(owner));
            assert!(of_owner.count() <= MOST_LOOKS_PER_USER);
        }
        // None begins a second time, or beside these.
        if due.len() == MOST_LOOKS {
            assert!(world.reports.due(&all, after(0), &world.timing).is_empty());
        }
        for one in due {
            assert!(seen.insert(one.system));
            let look = look::read(&format!("N\t{NOW}\n")).unwrap();
            world
                .reports
                .looked(one.system, Ok((look, true)), after(0), &world.timing);
        }
    }
    assert_eq!(seen.len(), 30);
}

#[test]
fn a_system_that_takes_long_is_not_looked_at_twice_at_once() {
    let world = World::new();
    let due = |connection, at| {
        let one = connected(1, OWNER, connection);
        world.reports.due(&[one], after(at), &world.timing).len()
    };
    assert_eq!(due(1, 0), 1);
    assert_eq!(due(1, 5000), 0);
    // Also not if it has connected again.
    assert_eq!(due(2, 5001), 0);
}

#[test]
fn a_system_is_looked_at_more_often_while_a_page_is_open_and_less_if_it_is_silent() {
    let world = World::new();
    // Whose turn does not come sooner than others'.
    let one = connected(125, OWNER, 1);
    let next = |from: i64, is_open: bool| {
        let first = (from..from + 1000).find(|at| {
            if is_open {
                world.reports.page_asked(OWNER, after(*at));
            }
            !world
                .reports
                .due(&[one], after(*at), &world.timing)
                .is_empty()
        });
        first.unwrap()
    };
    let answer = |at, result| {
        world
            .reports
            .looked(one.system, result, after(at), &world.timing);
        at
    };
    let good = || Ok((look::read(&format!("N\t{NOW}\n")).unwrap(), true));
    assert_eq!(next(0, false), 0);
    answer(0, good());
    assert_eq!(next(0, false), 30);
    answer(30, good());
    assert_eq!(next(30, true), 40);
    // The page was closed.
    answer(100, good());
    assert_eq!(next(100, false), 130);
    let mut at = answer(130, Err(AgentError::TimedOut));
    for wait in [60, 120, 120] {
        assert_eq!(next(at, false) - at, wait);
        at = answer(at + wait, Err(AgentError::TimedOut));
    }
    // One that calls again is looked at now.
    let again = connected(125, OWNER, 2);
    assert_eq!(
        world
            .reports
            .due(&[again], after(at + 1), &world.timing)
            .len(),
        1
    );
}

#[test]
fn the_memory_has_an_end_and_the_silent_go_first() {
    let world = World::new();
    let flood = |from: u128| {
        let mut text = format!("N\t{NOW}\n");
        for n in 0..20 {
            text += &format!("P\t{}\t7\tthere\t1766500000\t\tx\n", id(from + n).0);
        }
        look::read(&text).unwrap()
    };
    let look = |n: u128, at: i64, look: Look| {
        let one = connected(n, Uuid::from_u128(n), 1);
        assert_eq!(world.reports.due(&[one], after(at), &world.timing).len(), 1);
        world
            .reports
            .looked(one.system, Ok((look, true)), after(at), &world.timing);
    };
    // Always other terminals: those of before have ended.
    for round in 0..10 {
        look(0, round * 100, flood(round as u128 * 20));
    }
    {
        let kept = world.reports.lock();
        let terminals = &kept.systems[&system(0)].terminals;
        assert_eq!(terminals.len(), MOST_OF_SYSTEM);
        let there = terminals.values().filter(|t| t.state != State::Ended);
        assert_eq!(there.count(), 20);
    }
    for n in 1..400 {
        look(n, 1000 + n as i64, flood(n * 1000));
    }
    // If none is silent, what is there stays.
    for n in 400..800 {
        look(n, 1400, flood(n * 1000));
    }
    let kept = world.reports.lock();
    assert!(kept.count() <= MOST_KEPT);
    assert!(kept.systems[&system(799)].terminals.is_empty());
    assert!(!kept.systems.contains_key(&system(0)));
    assert!(kept.systems.contains_key(&system(399)));
}

#[test]
fn those_that_need_somebody_come_first_and_all_are_counted() {
    let world = World::new();
    let mut text = format!("N\t{NOW}\n");
    let mut answers = Vec::new();
    let mut hooks = Vec::new();
    for (n, (status, event, ago)) in [
        ("busy", None, 0),
        ("idle", Some("Stop"), 60),
        ("idle", None, 0),
        ("waiting", None, 0),
        ("idle", Some("StopFailure"), 90),
        ("idle", Some("Stop"), 30),
    ]
    .into_iter()
    .enumerate()
    {
        let terminal = id(n as u128).0;
        text += &format!("P\t{terminal}\t{n}\tthere\t1766500000\t\t{n}\n");
        answers.push(json!({ "pid": n, "status": status }));
        if let Some(event) = event {
            let at = NOW - ago * 1000;
            hooks.push(json!({ "id": terminal, "v": 1, "event": event, "at": at }));
        }
    }
    text += &format!("A\t0\t{}\nR\t{}\n", json!(answers), json!(hooks));
    world.look(0, look::read(&text).unwrap());
    let overview = world.overview(0);
    let names = overview.agents.iter().map(|a| a.name.as_deref().unwrap());
    assert_eq!(names.collect::<String>(), "345102");
    assert_eq!((overview.all, overview.count), (6, 4));
}

#[test]
fn a_message_is_one_line_of_words() {
    let of = |text: &str| excerpt::of(text);
    for (text, expected) in [
        ("All links checked, 3 fixed.", "All links checked, 3 fixed."),
        (
            "# Done\n\n```sh\nexport TOKEN=x\n```\nAll **good**.",
            "Done All good.",
        ),
        ("Before\n```\nnever closed", "Before"),
        ("~~~\n```\nx\n~~~\nAfter", "After"),
        (
            "See:\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nThat is it.",
            "See: That is it.",
        ),
        (
            "See:\n\na | b\n--|--\n1 | 2\n\nThat is it.",
            "See: That is it.",
        ),
        ("Use a | b", "Use a | b"),
        (
            "Read [the page](https://e.example/?key=1) now",
            "Read the page now",
        ),
        ("![a cat](cat.png) here", "a cat here"),
        (
            "It is at https://ann:pw@e.example/x now",
            "It is at \u{2026} now",
        ),
        ("[cut](https://e.exam", "cut"),
        ("I ran `rm -rf /` twice", "I ran \u{2026} twice"),
        (
            "I ran ``rm `x` `` and `it is cut",
            "I ran \u{2026} and \u{2026}",
        ),
        ("- one\n* two\n> three\n  4. four", "one two three 4. four"),
        (
            "a\u{1b}[31mred\u{7}\u{202e}gnp\u{200b}.exe",
            "a[31mredgnp.exe",
        ),
        (
            "<img src=x onerror=alert(1)>",
            "<img src=x onerror=alert(1)>",
        ),
        ("すべて完了しました", "すべて完了しました"),
        ("snake_case and 2*3", "snake_case and 2*3"),
    ] {
        assert_eq!(of(text).as_deref(), Some(expected), "{text:?}");
    }
    for nothing in [
        "",
        " \n",
        "```\ncode\n```",
        "---",
        "| a |\n|---|",
        "`x`",
        "\u{200b}",
        "**",
    ] {
        assert_eq!(of(nothing), None, "{nothing:?}");
    }
    let exact = "é".repeat(200);
    assert_eq!(of(&exact), Some(exact));
    let long = of(&"é".repeat(201)).unwrap();
    assert_eq!(long.chars().count(), 200);
    assert!(long.ends_with('\u{2026}'));
}

#[test]
fn hooks_come_beside_those_that_are_there() {
    let mut settings = Map::new();
    let other = json!([{ "hooks": [{ "type": "command", "command": "mine" }] }]);
    settings.insert(
        "hooks".into(),
        json!({ "Stop": other, "PreToolUse": other }),
    );
    settings.insert("tui".into(), "fullscreen".into());
    add_hooks(&mut settings, id(5), true);
    assert_eq!(settings["tui"], "fullscreen");
    let hooks = &settings["hooks"];
    assert_eq!(hooks["PreToolUse"], other);
    assert_eq!(hooks["Stop"][0], other[0]);
    for event in ["UserPromptSubmit", "Stop", "StopFailure", "Interrupt"] {
        let last = hooks[event].as_array().unwrap().last().unwrap();
        assert_eq!(last["hooks"][0]["timeout"], 2);
        let command = last["hooks"][0]["command"].as_str().unwrap();
        assert!(command.contains(&id(5).0.to_string()));
        assert!(command.ends_with("exit 0"));
        assert!(!command.contains("TERMINAL") && !command.contains("LENGTH"));
    }
    // It must not turn off what others have set, nor turn on what they turned off.
    for name in ["disableAllHooks", "allowManagedHooksOnly"] {
        assert!(!settings.contains_key(name));
    }
}

/// The command as Claude Code runs it, with this on its input: what it printed,
/// its code, and what it left.
fn run_hook(terminal: TerminalId, with_messages: bool, input: &str) -> (String, i32, Value) {
    let mut settings = Map::new();
    add_hooks(&mut settings, terminal, with_messages);
    let command = &settings["hooks"]["Stop"][0]["hooks"][0]["command"];
    let mut hook = Command::new("/bin/sh")
        .args(["-c", command.as_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end before it has read all.
    let _ = hook.stdin.take().unwrap().write_all(input.as_bytes());
    let done = hook.wait_with_output().unwrap();
    let said = [done.stdout, done.stderr].concat();
    let file = format!("/dev/shm/triple-c-reports/{}", terminal.0);
    let left = std::fs::read(&file).unwrap_or_default();
    let _ = std::fs::remove_file(file);
    let left = serde_json::from_slice(&left).unwrap_or_default();
    let said = String::from_utf8(said).unwrap();
    (said, done.status.code().unwrap(), left)
}

/// Whatever happens to it: anything else would stop a prompt, be shown in the
/// terminal, or make Claude go on, which is paid for.
#[test]
fn a_hook_prints_nothing_and_always_ends_well() {
    let has_jq = std::path::Path::new("/usr/bin/jq").exists();
    let terminal = TerminalId(Uuid::new_v4());
    let long = json!({ "hook_event_name": "Stop", "last_assistant_message": "é".repeat(150_000) });
    let failure = json!({ "hook_event_name": "StopFailure", "error": "rate_limit",
                          "last_assistant_message": "SERVER", "error_details": "SERVER" });
    for input in [
        "",
        "no JSON",
        "[]",
        "{\"hook_event_name\":5}",
        &long.to_string(),
    ] {
        let (said, code, _) = run_hook(terminal, true, input);
        assert_eq!((&*said, code), ("", 0), "{input:.40}");
    }
    // Without the program the rest is the workspace image's to have: see
    // web/e2e/reports.
    if !has_jq {
        return;
    }
    let (.., left) = run_hook(terminal, true, &long.to_string());
    assert_eq!(
        left["message"].as_str().unwrap().chars().count(),
        MESSAGE_READ
    );
    assert_eq!((&left["v"], &left["event"]), (&json!(1), &json!("Stop")));
    let ago = Utc::now().timestamp_millis() - left["at"].as_i64().unwrap();
    assert!((0..60_000).contains(&ago), "{ago}");
    let (.., left) = run_hook(terminal, false, &long.to_string());
    assert_eq!(left["message"], "");
    let (.., left) = run_hook(terminal, true, &failure.to_string());
    assert_eq!(left["kind"], "rate_limit");
    assert!(!left.to_string().contains("SERVER"), "{left}");
}
