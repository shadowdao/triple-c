use std::io::Write;
use std::path::{Path, PathBuf};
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
    let before = before.map(|(state, listed)| Before {
        state,
        listed,
        has_worked: matches!(state, State::Working | State::NeedsYou | State::Done),
    });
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
        // The hook that says how it ended was cut short.
        (
            IDLE,
            Some(("UserPromptSubmit", -5)),
            Verdict::Is(Done, None),
        ),
        // It was asked for something right after Claude Code had answered.
        (
            IDLE,
            Some(("UserPromptSubmit", -2)),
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
        ("124	", stop, Verdict::Nothing(IS_LATE)),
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
/// How long a look takes that nothing holds up.
const QUICKLY: Duration = Duration::from_millis(200);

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
            .looked(one.system, result, QUICKLY, after(at), &self.timing);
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
    // Nor does it say who works, when an update asks.
    let states = |at| {
        let reports = &world.reports;
        reports.states(system(1), Some(1), after(at), &world.timing)
    };
    assert_eq!(states(179).len(), 1);
    assert!(states(180).is_empty());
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
        .looked(system(1), Ok(look), QUICKLY, after(1), &world.timing);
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
            .looked(system(1), look(), QUICKLY, after(at), &world.timing)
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

/// Which systems there are in [`simulate`]: their owner, and how long a look at
/// them takes, by how many there were before.
struct There {
    owner: u128,
    takes: fn(usize) -> Duration,
}

fn some(owners: std::ops::Range<u128>, each: usize, takes: fn(usize) -> Duration) -> Vec<There> {
    let all = owners.flat_map(|owner| (0..each).map(move |_| There { owner, takes }));
    all.collect()
}

/// Lets the service look at them for so many seconds, by a clock of its own, while
/// each owner has a page open. Returns of each system when it was looked at, in ms.
fn simulate(there: &[There], seconds: i64) -> Vec<Vec<i64>> {
    let world = World::new();
    let ms = |at: i64| time(NOW + at);
    let all: Vec<Connected> = (0..)
        .zip(there)
        .map(|(n, one)| connected(n, Uuid::from_u128(one.owner), 1))
        .collect();
    let mut looks = vec![Vec::new(); there.len()];
    // When each ends that is on its way, and how long it took.
    let mut ends: Vec<(i64, usize, Duration)> = Vec::new();
    let mut now = 0;
    while now < seconds * 1000 {
        for one in &all {
            world.reports.page_asked(one.owner, ms(now));
        }
        ends.retain(|(end, n, took)| {
            if *end > now {
                return true;
            }
            let result = match *took >= world.timing.look {
                true => Err(AgentError::TimedOut),
                false => Ok((look::read(&format!("N\t{NOW}\n")).unwrap(), true)),
            };
            let reports = &world.reports;
            reports.looked(all[*n].system, result, *took, ms(now), &world.timing);
            false
        });
        for one in world.reports.due(&all, ms(now), &world.timing) {
            let n = one.system.0.as_u128() as usize;
            let took = (there[n].takes)(looks[n].len()).min(world.timing.look);
            looks[n].push(now);
            ends.push((now + took.as_millis() as i64, n, took));
        }
        assert!(ends.len() <= MOST_LOOKS);
        for (at, (_, n, _)) in ends.iter().enumerate() {
            let is_same = |other: &&(i64, usize, Duration)| other.1 == *n;
            assert!(!ends[at + 1..].iter().any(|other| is_same(&other)));
            let of_owner =
                |(_, other, _): &&(i64, usize, Duration)| there[*other].owner == there[*n].owner;
            assert!(ends.iter().filter(of_owner).count() <= MOST_QUICK_PER_USER);
        }
        // The next tick, or the next end.
        let tick = (now / 1000 + 1) * 1000;
        now = ends.iter().map(|(end, ..)| *end).fold(tick, i64::min);
    }
    looks
}

/// The longest that any of these systems waited from one look to the next, or for
/// the first, in seconds.
fn longest(looks: &[Vec<i64>], seconds: i64) -> i64 {
    let of = |one: &Vec<i64>| {
        let from = [0].iter().chain(one);
        let to = one.iter().chain(&[]).copied().chain([seconds * 1000]);
        from.zip(to).map(|(from, to)| to - from).max().unwrap()
    };
    (looks.iter().map(of).max().unwrap() + 999) / 1000
}

const HANGS: fn(usize) -> Duration = |_| Duration::from_secs(3600);

/// What the design promises, whatever the systems of others do.
#[test]
fn nobody_s_slow_systems_hold_up_the_looks_at_those_of_others() {
    let answers: fn(usize) -> Duration = |_| QUICKLY;
    // 25 users with 4 systems each, and nobody else.
    let honest = || some(0..25, 4, answers);
    let alone = longest(&simulate(&honest(), 300), 300);
    assert!(alone <= 13, "{alone}");
    let nearly: fn(usize) -> Duration = |_| Duration::from_millis(7900);
    // So that its owner has a good name when it begins.
    let sly: fn(usize) -> Duration = |n| match n % 2 {
        0 => QUICKLY,
        _ => Duration::from_secs(8),
    };
    for (what, owners, takes, seconds, most) in [
        ("one never answers", 1, HANGS, 300, alone + 1),
        ("one answers late", 1, nearly, 300, alone + 1),
        ("one is slow at times", 1, sly, 1500, alone + 1),
        ("ten never answer", 10, HANGS, 300, alone + 2),
        ("ten answer late", 10, nearly, 300, alone + 2),
        // Two looks of each, five at once, and that once in ten minutes.
        ("ten are slow at times", 10, sly, 1500, alone + 4 * 8),
    ] {
        let mut there = honest();
        let of_honest = there.len();
        there.extend(some(100..100 + owners, 20, takes));
        let looks = simulate(&there, seconds);
        let waited = longest(&looks[..of_honest], seconds);
        println!("{what}: {waited} s, and {alone} s without them");
        assert!(waited <= most, "{what}: {waited} s");
        // They have their turn too.
        for own in looks[of_honest..].chunks(20) {
            assert!(own.iter().map(Vec::len).sum::<usize>() > 1, "{what}");
        }
    }
}

#[test]
fn whoever_has_many_systems_keeps_others_waiting_no_longer_than_whoever_has_one() {
    // More than can be looked at every 10 s: each owner has a fair share.
    let slowish: fn(usize) -> Duration = |_| Duration::from_secs(1);
    let mut there = some(0..10, 1, slowish);
    there.extend(some(100..104, 50, slowish));
    let looks = simulate(&there, 1800);
    let few = longest(&looks[..10], 1800);
    assert!(few <= 12, "{few}");
    let many = longest(&looks[10..], 1800);
    assert!((25..60).contains(&many), "{many}");
}

#[test]
fn a_slow_system_is_asked_less_often_and_its_owner_s_others_go_on() {
    let mut there = some(0..1, 1, |_| Duration::from_secs(5));
    there.extend(some(0..1, 3, |_| QUICKLY));
    let looks = simulate(&there, 3600);
    // The usual pause, and ten times what it took.
    let slow = looks[0].len();
    assert!((3600 / 67..=3600 / 60).contains(&(slow as i64)), "{slow}");
    let others = longest(&looks[1..], 3600);
    assert!(others <= 17, "{others}");
}

#[test]
fn somebody_new_does_not_wait_for_all_who_are_slow() {
    let world = World::new();
    let slow: Vec<Connected> = (0..20)
        .map(|n| connected(n, Uuid::from_u128(n), 1))
        .collect();
    let mut at = 0;
    for _ in 0..3 {
        let due = world.reports.due(&slow, after(at), &world.timing);
        assert_eq!(due.len(), MOST_SLOW);
        at += 8;
        for one in due {
            let late = Err(AgentError::TimedOut);
            let took = Duration::from_secs(8);
            world
                .reports
                .looked(one.system, late, took, after(at), &world.timing);
        }
    }
    let mut all = slow;
    all.push(connected(99, OWNER, 1));
    // Of those who never had a turn. Among them it goes by the ID.
    let due = world.reports.due(&all, after(at), &world.timing);
    assert!(due.iter().all(|one| one.system.0.as_u128() >= 9));
    // Whoever is slow does not become new by having no system for a while.
    world.reports.tidy(|_, _| false, after(at), &world.timing);
    let kept = world.reports.lock();
    assert!(kept.owners.contains_key(&Uuid::from_u128(0)));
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
            .looked(one.system, result, QUICKLY, after(at), &world.timing);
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
        world.reports.looked(
            one.system,
            Ok((look, true)),
            QUICKLY,
            after(at),
            &world.timing,
        );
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
    // And its owner hears of it.
    let names = HashMap::from([(system(799), "box".to_owned())]);
    let owner = Uuid::from_u128(799);
    let timing = &world.timing;
    let told = world
        .reports
        .of(owner, &names, |_| Some(1), after(1400), timing);
    assert_eq!((told.all, told.left_out), (0, 20));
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
        // One within another, and what only looks like an end.
        ("````\na\n```\nsecret\n```\nb\n````\nAfter", "After"),
        ("```\na\n``` b\nsecret\n```\nAfter", "After"),
        ("```\nsecret\n`````\nAfter", "After"),
        ("```x``` is code", "\u{2026} is code"),
        ("See:\n\n    secret\n\n    more\n\nAfter", "See: After"),
        ("\tsecret\nAfter", "After"),
        // This is none.
        ("So\n    it goes on", "So it goes on"),
        ("- one\n\n    still one\n\nAfter", "one still one After"),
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
fn an_end_that_no_hook_told_of_is_done_if_it_was_seen_at_work() {
    // The hook was cut short: what it wrote at the prompt, or before that, stays.
    for hook in [
        None,
        Some(("UserPromptSubmit", -300)),
        Some(("Interrupt", -300)),
    ] {
        let world = World::new();
        world.look(0, says(0, BUSY, hook));
        world.look(10, says(10, IDLE, hook));
        let done = world.only(10);
        let expected = (State::Done, None, after(10), true);
        assert_eq!(
            (done.state, done.message.clone(), done.since, done.counts),
            expected
        );
        world.reports.seen(system(1), id(1), after(11));
        // Nor after a while without an answer, and it is not told as new then.
        for at in 12..16 {
            world.result(at, Err(AgentError::TimedOut));
        }
        assert_eq!(world.only(16).state, State::Unknown);
        world.look(20, says(20, IDLE, hook));
        let again = world.only(20);
        assert_eq!(
            (again.state, again.counts),
            (State::Done, false),
            "{hook:?}"
        );
    }
    // An interruption that is told of is none, also if the look before was late.
    let world = World::new();
    world.look(0, says(0, BUSY, None));
    world.look(10, says(10, IDLE, Some(("Interrupt", -1))));
    assert_eq!(world.only(10).state, State::Ready);
}

#[test]
fn another_question_is_new_also_if_nobody_saw_the_first_answered() {
    let asks = |at: i64, since: Option<i64>| {
        let mut text = Says {
            at,
            answers: ASKS,
            hook: None,
        }
        .text();
        if let Some(since) = since {
            let since = NOW - 3_600_000 + since * 1000;
            text += &format!("W\t[{{\"pid\":7,\"at\":{since}}}]\n");
        }
        look::read(&text).unwrap()
    };
    let world = World::new();
    world.look(0, asks(0, Some(-5)));
    let first = world.only(0);
    assert_eq!((first.state, first.since), (State::NeedsYou, after(-5)));
    // The same, also if it is not said since when.
    world.look(10, asks(10, Some(-5)));
    world.look(20, asks(20, None));
    world.look(30, asks(30, Some(-5)));
    assert_eq!(world.only(30), first);
    world.look(40, asks(40, Some(38)));
    let second = world.only(40);
    assert_eq!(second.since, after(38));
    assert!(second.change > first.change);
}

#[test]
fn attaching_after_the_service_began_does_not_count_as_seen() {
    for (attached, counts) in [(-100, false), (5, true)] {
        let world = World::new();
        // It began at 0, and the system calls after that.
        assert!(world.reports.due(&[], after(0), &world.timing).is_empty());
        let clock = |at: i64| NOW / 1000 + at;
        let text = says_text_attached(clock(attached));
        world.look(10, look::read(&text).unwrap());
        let done = world.only(10);
        assert_eq!(
            (done.state, done.counts),
            (State::Done, counts),
            "{attached}"
        );
    }
}

/// Done 200 s before [`NOW`], and looked at 10 s after it.
fn says_text_attached(attached: i64) -> String {
    let hook = json!([{ "id": id(1).0, "v": 1, "event": "Stop", "at": NOW - 200_000 }]);
    format!(
        "N\t{}\nP\t{}\t7\tthere\t1766500000\t{attached}\tx\nA\t{IDLE}\nR\t{hook}\n",
        NOW + 10_000,
        id(1).0
    )
}

#[test]
fn an_answer_takes_little_more_than_its_size() {
    let of = |answers: &str, hooks: &str| {
        let text = format!(
            "N\t{NOW}\nP\t{}\t7\tthere\t1766500000\t\tx\nA\t0\t{answers}\nR\t{hooks}\n",
            id(1).0
        );
        look::read(&text).unwrap()
    };
    // Of any JSON each entry takes at least 32 bytes, and here of 3.
    let lists = format!("[{}0]", "{},".repeat(20_000));
    assert_eq!(of(&lists, "[]").answers, Some(vec![]));
    let many = vec![json!({ "pid": 7, "status": "idle" }); 2000];
    let look = of(&json!(many).to_string(), "[]");
    let answers = look.answers.unwrap();
    assert_eq!(answers.len(), 400);
    assert!(answers.capacity() * size_of::<Answer>() < LOOK / 4);
    // Whatever is where a text or a number should be.
    let odd = json!([{ "pid": 7, "status": [[], {}, "x"], "waitingFor": { "a": [1.5] }, "more": 1 },
                     { "pid": "7" }, { "pid": 1.5 }, { "pid": u64::MAX }, {}]);
    let answers = of(&odd.to_string(), "[]").answers.unwrap();
    assert_eq!(answers.len(), 1);
    assert_eq!((&*answers[0].status, &answers[0].waits_for), ("", &None));
    let deep = format!("[{{\"pid\":{}", "[".repeat(60_000));
    assert_eq!(of(&deep, &deep).answers, None);
}

const REPORTS: &str = "/dev/shm/triple-c-reports";

/// A folder that goes with it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let path = std::env::temp_dir().join(format!("tcw-look-{}", Uuid::new_v4().simple()));
        Self::only_for_us(&path);
        Folder(path)
    }

    /// As the hooks make theirs, or neither they nor the look would use it.
    fn only_for_us(path: &Path) {
        let mut folder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.recursive(true).create(path).unwrap();
    }

    /// With this program before those of the system.
    fn program(&self, name: &str, does: &str) {
        let program = self.0.join("bin").join(name);
        std::fs::create_dir_all(self.0.join("bin")).unwrap();
        std::fs::write(&program, format!("#!/bin/sh\n{does}\n")).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(&program, mode).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The script with a `tmux` that does this, for terminals 1 and 2, of which each
/// has left a report. What it printed, and whose reports are still there.
fn look_with(tmux: &str, messages: &str) -> (Option<String>, Vec<u128>) {
    look_in(&Folder::new(), tmux, messages, "")
}

/// The socket of a terminal there.
fn socket_of(folder: &Folder, n: u128) -> std::os::unix::net::UnixListener {
    let user = Command::new("id").arg("-u").output().unwrap().stdout;
    let user = String::from_utf8(user).unwrap();
    let sockets = folder.0.join("tmp").join(format!("tmux-{}", user.trim()));
    std::fs::create_dir_all(&sockets).unwrap();
    let socket = sockets.join(format!("triple-c-{}", id(n).0));
    let _ = std::fs::remove_file(&socket);
    std::os::unix::net::UnixListener::bind(socket).unwrap()
}

/// The same in this folder, where each report says `report`.
fn look_in(
    folder: &Folder,
    tmux: &str,
    messages: &str,
    report: &str,
) -> (Option<String>, Vec<u128>) {
    look_at(folder, tmux, messages, report, &[])
}

/// The same with terminals whose tmux hung before.
fn look_at(
    folder: &Folder,
    tmux: &str,
    messages: &str,
    report: &str,
    hung: &[TerminalId],
) -> (Option<String>, Vec<u128>) {
    let path = |name: &str| folder.0.join(name);
    Folder::only_for_us(&path("reports"));
    let _sockets = [1, 2].map(|n| socket_of(folder, n));
    for n in [1, 2, 3] {
        std::fs::write(path("reports").join(id(n).0.to_string()), report).unwrap();
    }
    let said = look_only(folder, tmux, messages, hung);
    if messages == "off" {
        let made = std::fs::metadata(path("reports").join("off")).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&made.permissions());
        assert_eq!(mode & 0o777, 0o600);
    }
    let is_there = |n: &u128| path("reports").join(id(*n).0.to_string()).exists();
    (said, [1, 2, 3].into_iter().filter(is_there).collect())
}

/// Only the look, at what is there.
fn look_only(folder: &Folder, tmux: &str, messages: &str, hung: &[TerminalId]) -> Option<String> {
    let path = |name: &str| folder.0.join(name);
    folder.program("tmux", tmux);
    folder.program("claude", "echo '[]'");
    let script = include_str!("look.sh").replace(REPORTS, path("reports").to_str().unwrap());
    let paths = format!("{}:/usr/bin:/bin", path("bin").display());
    let hung: Vec<String> = hung.iter().map(|id| id.0.to_string()).collect();
    let hung = hung.join(" ");
    let done = Command::new("sh")
        .args(["-c", &script, "triple-c-look", messages, &hung])
        .env("PATH", paths)
        .env("TMUX_TMPDIR", path("tmp"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&done.stderr), "");
    let said = String::from_utf8(done.stdout).unwrap();
    done.status.success().then_some(said)
}

/// What the script itself prints and leaves: that the service would show nothing
/// of it is not enough.
#[test]
fn no_message_leaves_a_system_or_stays_there_when_they_are_off() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    // Of a hook that began before they were turned off.
    let report =
        r#"{"v":1,"event":"Stop","at":1766600000000,"kind":null,"message":"\"SECRET\" words"}"#;
    let tmux = "printf 'claude\\t1\\t1766500000\\t\\tx\\n'";
    for (messages, is_told) in [("on", true), ("off", false), ("as before", true)] {
        // On a busy machine tmux can take more than its second.
        let mut looks = (0..60).map(|_| {
            let folder = Folder::new();
            let (said, _) = look_in(&folder, tmux, messages, &format!("{report}\n"));
            (folder, said.unwrap())
        });
        let is_whole =
            |(_, said): &(Folder, String)| said.contains("\nR\t") && !said.contains("\nQ\t");
        let (folder, said) = looks.find(is_whole).unwrap();
        assert_eq!(said.contains("SECRET"), is_told, "{messages}: {said}");
        // All else is still told.
        let look = look::read(&said).unwrap();
        assert_eq!(look.hooks.len(), 2, "{messages}: {said}");
        assert!(look.hooks.values().all(|hook| hook.event == Event::Stop));
        for n in [1, 2] {
            let left = folder.0.join("reports").join(id(n).0.to_string());
            let left = std::fs::read_to_string(left).unwrap();
            assert_eq!(left.contains("SECRET"), is_told, "{messages}: {left}");
            let left: Value = serde_json::from_str(&left).unwrap();
            assert_eq!(left["at"], 1_766_600_000_000_i64);
        }
    }
}

/// Also if they cannot be taken out: this one is not written as the hook does it.
#[test]
fn a_message_that_stays_there_is_not_told_either() {
    let tmux = "printf 'claude\\t1\\t1766500000\\t\\tx\\n'";
    let report = "{\"v\": 1, \"event\": \"Stop\", \"at\": 5, \"message\": \"SECRET\"}\n";
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let mut looks = (0..60).map(|_| look_in(&Folder::new(), tmux, "off", report).0.unwrap());
    let said = looks.find(|said| said.contains("\nR\t")).unwrap();
    assert!(
        said.contains("\"at\":5") && !said.contains("SECRET"),
        "{said}"
    );
}

/// Nor does anything stay that a message cannot be taken out of.
#[test]
fn what_a_message_cannot_be_taken_out_of_is_deleted_when_they_are_off() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let me = std::process::id();
    // Above any process there can be.
    let gone = 1 << 30;
    for (messages, is_off) in [("on", false), ("off", true), ("as before", false)] {
        let folder = Folder::new();
        let reports = folder.0.join("reports");
        Folder::only_for_us(&reports);
        let elsewhere = folder.0.join("elsewhere");
        let report = "{\"message\":\"SECRET\"}\n";
        std::fs::write(&elsewhere, report).unwrap();
        let [link, pipe, killed, writing] = [
            id(4).0.to_string(),
            id(5).0.to_string(),
            format!(".{}.{gone}", id(1).0),
            format!(".{}.{me}", id(1).0),
        ]
        .map(|name| reports.join(name));
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        for file in [&killed, &writing] {
            std::fs::write(file, report).unwrap();
        }
        // Or they would go because their terminals are gone.
        let _sockets = [4, 5].map(|n| socket_of(&folder, n));
        let broken = "{\"v\":1,\"message\":\"SECRET\n";
        look_in(&folder, "exit 1", messages, broken);
        let is_there = |path: &Path| std::fs::symlink_metadata(path).is_ok();
        // What nobody can have written into stays.
        assert!(is_there(&pipe), "{messages}");
        for file in [&link, &killed] {
            assert_eq!(is_there(file), !is_off, "{messages}: {file:?}");
        }
        for n in [1, 2] {
            let file = reports.join(id(n).0.to_string());
            assert_eq!(is_there(&file), !is_off, "{messages}: {n}");
        }
        // Its hook will put it in its place, and has seen that they are off.
        assert!(is_there(&writing), "{messages}");
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), report);
    }
}

/// Names that no hook uses, and folders, which only go if they are empty.
#[test]
fn a_look_deletes_only_files_and_empty_folders() {
    for messages in ["as before", "off"] {
        let folder = Folder::new();
        let reports = folder.0.join("reports");
        let full = reports.join(id(8).0.to_string());
        Folder::only_for_us(&full);
        std::fs::write(full.join("kept"), "").unwrap();
        Folder::only_for_us(&reports.join(id(9).0.to_string()));
        std::fs::write(folder.0.join("outside"), "").unwrap();
        for name in ["-rf", "--help", "a b", "*"] {
            std::fs::write(reports.join(name), "").unwrap();
        }
        let hidden = reports.join("..x");
        Folder::only_for_us(&hidden);
        std::fs::write(hidden.join("kept"), "").unwrap();
        look_in(&folder, "exit 1", messages, "{}\n");
        assert!(full.join("kept").exists(), "{messages}");
        assert!(hidden.join("kept").exists(), "{messages}");
        assert!(folder.0.join("outside").exists(), "{messages}");
        let left = std::fs::read_dir(&reports).unwrap();
        let mut left: Vec<_> = left.map(|one| one.unwrap().file_name()).collect();
        left.retain(|name| name != "off");
        // The full ones, and the reports of the two terminals.
        assert_eq!(left.len(), 4, "{messages}: {left:?}");
    }
}

/// Everybody can make a folder of that name, or a link. Neither the look nor a
/// hook uses one that is not this user's alone, and what Claude Code says is told
/// all the same.
#[test]
fn a_folder_that_somebody_else_can_use_is_left_alone() {
    let report = "{\"v\":1,\"event\":\"Stop\",\"at\":5,\"message\":\"SECRET\"}\n";
    let tmux = "printf 'claude\\t1\\t1766500000\\t\\tx\\n'";
    let open = |path: &Path, mode| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        std::fs::set_permissions(path, mode).unwrap();
    };
    for (what, is_used) in [
        ("ours", true),
        ("a link", false),
        ("somebody else's", false),
        ("for the group", false),
        ("for all", false),
    ] {
        for messages in ["on", "off", "as before"] {
            let folder = Folder::new();
            let reports = folder.0.join("reports");
            let real = match what {
                "a link" => folder.0.join("real"),
                _ => reports.clone(),
            };
            Folder::only_for_us(&real);
            match what {
                "a link" => std::os::unix::fs::symlink(&real, &reports).unwrap(),
                "somebody else's" => {
                    folder.program("stat", "echo \"$(($(/usr/bin/id -u) + 1)) 700\"");
                }
                "for the group" => open(&real, 0o720),
                "for all" => open(&real, 0o1777),
                _ => {}
            }
            let _socket = socket_of(&folder, 1);
            // One of a terminal that is gone, and one that a killed hook left.
            let there = [
                id(1).0.to_string(),
                id(3).0.to_string(),
                format!(".{}.{}", id(1).0, 1 << 30),
            ]
            .map(|name| real.join(name));
            for file in &there {
                std::fs::write(file, report).unwrap();
            }
            let has_all = || {
                let is_same = |file| std::fs::read_to_string(file).is_ok_and(|now| now == report);
                there.iter().all(is_same) && std::fs::read_dir(&real).unwrap().count() == 3
            };
            // On a busy machine tmux can take more than its second.
            let mut looks = (0..60).map(|_| look_only(&folder, tmux, messages, &[]).unwrap());
            let said = looks.find(|said| said.contains("\nP\t")).unwrap();
            assert!(said.contains("\nA\t"), "{what}, {messages}: {said}");
            assert_eq!(has_all(), !is_used, "{what}, {messages}");
            if !is_used {
                assert!(!said.contains("\nR\t"), "{what}, {messages}: {said}");
            }
        }
        // And a hook.
        if !Path::new("/usr/bin/jq").exists() {
            continue;
        }
        let folder = Folder::new();
        let reports = folder.0.join("reports");
        let real = folder.0.join("real");
        match what {
            "a link" => {
                Folder::only_for_us(&real);
                std::os::unix::fs::symlink(&real, &reports).unwrap();
            }
            "somebody else's" => {
                Folder::only_for_us(&reports);
                folder.program("stat", "echo \"$(($(/usr/bin/id -u) + 1)) 700\"");
            }
            "for the group" | "for all" => {
                Folder::only_for_us(&reports);
                open(&reports, if what == "for all" { 0o1777 } else { 0o720 });
            }
            // It makes its own.
            _ => {}
        }
        let input = json!({ "hook_event_name": "Stop", "last_assistant_message": "SECRET" });
        let bin = folder.0.join("bin");
        let mut wrote = false;
        for _ in 0..if is_used { 60 } else { 3 } {
            let ran = run_hook_with(&reports, id(1), true, &input.to_string(), Some(&bin));
            assert_eq!((&*ran.0, ran.1), ("", 0), "{what}");
            wrote = std::fs::read_dir(&reports).unwrap().count() > 0;
            if wrote {
                break;
            }
        }
        assert_eq!(wrote, is_used, "{what}");
    }
}

/// Two that hang use up the time: the others have their turn with the next look,
/// and each that hangs is asked again some time.
#[test]
fn terminals_that_hang_do_not_keep_others_from_being_asked() {
    let folder = Folder::new();
    let _sockets: Vec<_> = (3..=6).map(|n| socket_of(&folder, n)).collect();
    // The first three hang.
    let tmux =
        "case $2 in *[123]) exec sleep 30 ;; esac; printf 'claude\\t1\\t1766500000\\t\\tx\\n'";
    let world = World::new();
    let mut hung = Vec::new();
    let mut answered = HashSet::new();
    let count = |hung: &[TerminalId], n| hung.iter().filter(|one| **one == id(n)).count();
    // On a busy machine the others can take more than their second too, and then the
    // questions there are go round among more.
    for at in 0..40 {
        if (1..=3).all(|n| count(&hung, n) >= 3) && (4..=6).all(|n| answered.contains(&id(n))) {
            break;
        }
        let order = world.reports.hung(system(1));
        let (said, _) = look_at(&folder, tmux, "as before", "", &order);
        let look = look::read(&said.unwrap()).unwrap();
        assert_eq!(look.terminals.len() + look.stuck.len(), 6);
        hung.extend(look.hung.clone());
        answered.extend(look.terminals.keys().copied());
        world.look(at * 20, look);
    }
    for n in 4..=6 {
        assert!(answered.contains(&id(n)), "{n} was never asked");
    }
    for n in 1..=3 {
        let count = count(&hung, n);
        assert!(count >= 3, "{n} was asked {count} times");
    }
}

/// What a hook says at the same moment is newer than what is being cleaned.
#[test]
fn taking_messages_out_does_not_undo_what_a_hook_says_meanwhile() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let folder = Folder::new();
    let reports = folder.0.join("reports");
    let bin = folder.0.join("bin");
    std::fs::create_dir(&bin).unwrap();
    // Before the script has its first answer, a hook has put another file there.
    let hook = format!(
        "#!/bin/sh\nif [ \"$2\" = '.message = \"\"' ] && mkdir {}; then cd {}; echo '{{\"at\":2}}' > .new; \
         mv .new {}; fi\nexec /usr/bin/jq \"$@\"\n",
        folder.0.join("once").display(),
        reports.display(),
        id(1).0
    );
    std::fs::write(bin.join("jq"), hook).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(bin.join("jq"), mode).unwrap();
    look_in(&folder, "exit 1", "off", "{\"at\":1,\"message\":\"x\"}\n");
    let left = |n| std::fs::read_to_string(reports.join(id(n).0.to_string())).unwrap();
    assert_eq!(left(1), "{\"at\":2}\n");
    assert_eq!(left(2), "{\"at\":1,\"message\":\"\"}\n");
}

/// Only what tmux says clearly, and in time, is the end of a terminal: the look
/// says "Q" of one, and its report stays, if there is any doubt.
#[test]
fn a_terminal_ends_only_if_tmux_says_so() {
    let line = "printf 'claude\\t1\\t1766500000\\t\\tx\\n'";
    for (what, tmux) in [
        ("it hangs", "exec sleep 30".to_owned()),
        ("it hangs after it began", format!("{line}; exec sleep 30")),
        // Its server has the pipe too, and goes on.
        ("its server hangs", "sleep 30 & exec sleep 30".to_owned()),
        ("it is killed", "kill -9 $$".to_owned()),
        ("it breaks down", "exit 1".to_owned()),
        ("it cannot start", "exit 127".to_owned()),
        (
            "the server goes while it asks",
            "echo 'server exited unexpectedly' >&2; exit 1".to_owned(),
        ),
        (
            "it may not",
            "echo 'error connecting to /x (Permission denied)' >&2; exit 1".to_owned(),
        ),
        (
            "the end of a line is missing",
            "sleep 30 & printf 'claude\\t1'; exit 3".to_owned(),
        ),
    ] {
        let began = std::time::Instant::now();
        let (said, reports) = look_with(&tmux, "as before");
        let look = look::read(&said.unwrap()).unwrap();
        assert_eq!(look.stuck, HashSet::from([id(1), id(2)]), "{what}");
        assert!(look.terminals.is_empty(), "{what}");
        // The third has no socket any more.
        assert_eq!(reports, [1, 2], "{what}");
        assert!(began.elapsed() < Duration::from_secs(25), "{what}");
    }
    for gone in [
        "echo \"no server running on /x\" >&2; exit 1",
        "echo \"error connecting to /x (No such file or directory)\" >&2; exit 1",
    ] {
        let one = format!("case $2 in *1) {gone} ;; esac; {line}");
        // On a busy machine either can take more than its second.
        let mut looks = (0..60).map(|_| look_with(&one, "off"));
        let look = looks.find_map(|(said, reports)| {
            let look = look::read(&said?)?;
            look.stuck.is_empty().then_some((look, reports))
        });
        let (look, reports) = look.unwrap();
        assert_eq!(
            look.terminals.into_keys().collect::<Vec<_>>(),
            [id(2)],
            "{gone}"
        );
        assert_eq!(reports, [2], "{gone}");
    }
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
        assert!(!command.contains("ANSWER"));
    }
    // It must not turn off what others have set, nor turn on what they turned off.
    for name in ["disableAllHooks", "allowManagedHooksOnly"] {
        assert!(!settings.contains_key(name));
    }
}

/// The command as Claude Code runs it, with this on its input: what it printed,
/// its code, and what it left. `d` is a folder of its own.
fn run_hook(
    d: &Path,
    terminal: TerminalId,
    with_messages: bool,
    input: &str,
) -> (String, i32, Value) {
    run_hook_with(d, terminal, with_messages, input, None)
}

/// The same with the programs in `bin` before those of the system.
fn run_hook_with(
    d: &Path,
    terminal: TerminalId,
    with_messages: bool,
    input: &str,
    bin: Option<&Path>,
) -> (String, i32, Value) {
    let mut settings = Map::new();
    add_hooks(&mut settings, terminal, with_messages);
    let command = &settings["hooks"]["Stop"][0]["hooks"][0]["command"];
    let mut command = command.as_str().unwrap().to_owned();
    if let Some(bin) = bin {
        command = command.replace("PATH=", &format!("PATH={}:", bin.display()));
    }
    let mut hook = Command::new("/bin/sh")
        .args(["-c", &command.replace(REPORTS, d.to_str().unwrap())])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end before it has read all.
    let _ = hook.stdin.take().unwrap().write_all(input.as_bytes());
    let done = hook.wait_with_output().unwrap();
    let said = [done.stdout, done.stderr].concat();
    let left = std::fs::read(d.join(terminal.0.to_string())).unwrap_or_default();
    let left = serde_json::from_slice(&left).unwrap_or_default();
    let said = String::from_utf8(said).unwrap();
    (said, done.status.code().unwrap(), left)
}

/// Whatever happens to it: anything else would stop a prompt, be shown in the
/// terminal, or make Claude go on, which is paid for.
#[test]
fn a_hook_prints_nothing_and_always_ends_well() {
    let folder = Folder::new();
    let has_jq = Path::new("/usr/bin/jq").exists();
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
        let (said, code, _) = run_hook(&folder.0, terminal, true, input);
        assert_eq!((&*said, code), ("", 0), "{input:.40}");
    }
    // Without the program the rest is the workspace image's to have: see
    // web/e2e/reports.
    if !has_jq {
        return;
    }
    // On a busy machine it gives up after a second, and leaves nothing.
    let left = |with_messages, input: &Value| {
        let mut each =
            (0..60).map(|_| run_hook(&folder.0, terminal, with_messages, &input.to_string()).2);
        each.find(|left| !left.is_null()).unwrap()
    };
    let before = Utc::now().timestamp_millis();
    let all = left(true, &long);
    assert_eq!(
        all["message"].as_str().unwrap().chars().count(),
        MESSAGE_READ
    );
    assert_eq!((&all["v"], &all["event"]), (&json!(1), &json!("Stop")));
    let at = all["at"].as_i64().unwrap();
    assert!((before..=Utc::now().timestamp_millis()).contains(&at));
    assert_eq!(left(false, &long)["message"], "");
    let failed = left(true, &failure);
    assert_eq!(failed["kind"], "rate_limit");
    assert!(!failed.to_string().contains("SERVER"), "{failed}");
    // Turned off since the terminal was opened.
    std::fs::write(folder.0.join("off"), "").unwrap();
    assert_eq!(left(true, &long)["message"], "");
}

/// What a hook has left of the whole answer.
fn said(d: &Path, terminal: TerminalId) -> Option<String> {
    std::fs::read_to_string(d.join(format!("{}.said", terminal.0))).ok()
}

/// What Claude Code tells a hook at the end of a turn with this answer.
fn stop(answer: &str) -> String {
    json!({ "hook_event_name": "Stop", "last_assistant_message": answer }).to_string()
}

#[test]
fn the_answer_is_there_after_the_turn() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let folder = Folder::new();
    let d = &folder.0;
    let terminal = TerminalId(Uuid::new_v4());
    // As a look leaves it where answers may be read aloud.
    std::fs::write(d.join("aloud"), "").unwrap();
    // On a busy machine it gives up after a second.
    let until = |input: &str, is_so: &dyn Fn(&Value) -> bool| {
        let ran = (0..60).any(|_| is_so(&run_hook(d, terminal, true, input).2));
        assert!(ran, "{input:.60}");
    };
    let is = |event: &'static str| move |left: &Value| left["event"] == event;
    let long = format!("{{\"v\":1}}\n\"é\" \\n\u{1b}\n\n{}", "é".repeat(20_000));
    until(&stop(&long), &is("Stop"));
    let expected: String = long.chars().take(15_000).collect();
    assert_eq!(said(d, terminal), Some(expected + "\n"));
    let file = std::fs::metadata(d.join(format!("{}.said", terminal.0))).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::mode(&file.permissions());
    assert_eq!(mode & 0o777, 0o600);

    // Whoever listens goes on with it while Claude does something else.
    until(&stop("One."), &is("Stop"));
    for event in ["UserPromptSubmit", "StopFailure", "Interrupt"] {
        let input = json!({ "hook_event_name": event, "last_assistant_message": "Two." });
        until(&input.to_string(), &is(event));
        assert_eq!(said(d, terminal).as_deref(), Some("One.\n"), "{event}");
    }
    // A turn without an answer has none, and not the one before.
    until(r#"{"hook_event_name":"Stop"}"#, &is("Stop"));
    assert_eq!(said(d, terminal), None);
    until(&stop("One."), &is("Stop"));
    until("no JSON", &Value::is_null);
    assert_eq!(said(d, terminal), None);
    // Nothing else is left there.
    assert_eq!(std::fs::read_dir(d).unwrap().count(), 1);
}

/// As at a system whose owner must not have answers read, or that no look has reached yet.
#[test]
fn where_nothing_may_be_read_aloud_no_answer_is_kept() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let folder = Folder::new();
    let reports = folder.0.join("reports");
    Folder::only_for_us(&reports);
    let (terminal, mark) = (id(1), reports.join("aloud"));
    let left = |input: &str| {
        let mut each = (0..60).map(|_| run_hook(&reports, terminal, true, input).2);
        each.find(|left| !left.is_null()).unwrap()
    };
    // The overview shows how it begins all the same.
    assert_eq!(left(&stop("One."))["message"], "One.");
    assert_eq!(said(&reports, terminal), None);
    for (messages, is_kept) in [
        ("as before", false),
        ("aloud", true),
        ("as before", true),
        ("on", false),
        ("aloud", true),
        ("off", false),
    ] {
        look_in(&folder, "exit 1", messages, "{}\n");
        assert_eq!(mark.exists(), is_kept, "{messages}");
        // What was there is gone at once, and not only with the next answer.
        assert_eq!(
            said(&reports, terminal).is_some(),
            is_kept && messages != "aloud"
        );
        left(&stop("Two."));
        assert_eq!(said(&reports, terminal).is_some(), is_kept, "{messages}");
    }
    // Something else in the place of the mark.
    std::fs::remove_file(reports.join("off")).unwrap();
    let elsewhere = folder.0.join("elsewhere");
    std::fs::write(&elsewhere, "mine").unwrap();
    std::os::unix::fs::symlink(&elsewhere, &mark).unwrap();
    look_in(&folder, "exit 1", "aloud", "{}\n");
    assert!(std::fs::symlink_metadata(&mark).unwrap().is_file());
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "mine");
}

/// While the database is away nobody loses an answer, and none is kept that was not.
#[test]
fn what_is_not_known_changes_nothing() {
    for (messages, reading, expected) in [
        (Some(true), Some(true), Some(look::Kept::Answer)),
        (Some(true), Some(false), Some(look::Kept::Beginning)),
        (Some(false), Some(true), Some(look::Kept::Nothing)),
        (Some(false), None, Some(look::Kept::Nothing)),
        (Some(true), None, None),
        (None, Some(true), None),
        (None, None, None),
    ] {
        assert!(
            kept(messages, reading) == expected,
            "{messages:?} {reading:?}"
        );
    }
}

#[test]
fn off_leaves_no_answer() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let terminal = id(1);
    let folder = Folder::new();
    let reports = folder.0.join("reports");
    Folder::only_for_us(&reports);
    let file = reports.join(format!("{}.said", terminal.0));
    let prompt = r#"{"hook_event_name":"UserPromptSubmit"}"#;
    // At the next hook, whichever it is: of a terminal that was opened after that, and of
    // one from before.
    for (input, is_opened_after) in [
        (&*stop("SECRET"), true),
        (prompt, true),
        (&*stop("SECRET"), false),
        (prompt, false),
    ] {
        std::fs::write(&file, "SECRET").unwrap();
        if !is_opened_after {
            std::fs::write(reports.join("off"), "").unwrap();
        }
        run_hook(&reports, terminal, !is_opened_after, input);
        assert!(!file.exists(), "{input}: {is_opened_after}");
    }
    // And at the next look, though its terminal is there.
    for (messages, is_there) in [
        ("aloud", true),
        ("as before", true),
        ("on", false),
        ("off", false),
    ] {
        std::fs::write(&file, "SECRET").unwrap();
        let (said, _) = look_in(&folder, "exit 1", messages, "{}\n");
        assert!(!said.unwrap().contains("SECRET"), "{messages}");
        assert_eq!(file.exists(), is_there, "{messages}");
    }
}

#[test]
fn an_ended_terminal_leaves_no_answer() {
    let folder = Folder::new();
    let reports = folder.0.join("reports");
    Folder::only_for_us(&reports);
    let of = |n| reports.join(format!("{}.said", id(n).0));
    // The third has no socket any more.
    for n in [1, 3] {
        std::fs::write(of(n), "SECRET").unwrap();
    }
    look_in(&folder, "exit 1", "aloud", "{}\n");
    assert!(of(1).exists() && !of(3).exists());
    // tmux says that the first is gone too.
    look_in(
        &folder,
        "echo no server running on x; exit 1",
        "aloud",
        "{}\n",
    );
    assert!(!of(1).exists());
}

#[test]
fn a_link_is_not_followed_and_a_full_memory_does_not_harm_the_report() {
    if !Path::new("/usr/bin/jq").exists() {
        return;
    }
    let folder = Folder::new();
    let terminal = TerminalId(Uuid::new_v4());
    let elsewhere = folder.0.join("elsewhere");
    std::fs::write(&elsewhere, "mine").unwrap();
    let d = folder.0.join("reports");
    Folder::only_for_us(&d);
    std::fs::write(d.join("aloud"), "").unwrap();
    let file = d.join(format!("{}.said", terminal.0));
    let left = |input: &str, bin: Option<&Path>| {
        let mut each = (0..60).map(|_| run_hook_with(&d, terminal, true, input, bin).2);
        each.find(|left| !left.is_null()).unwrap()
    };
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert_eq!(left(&stop("One."), None)["message"], "One.");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "mine");
    assert!(!std::fs::symlink_metadata(&file).unwrap().is_symlink());
    assert_eq!(said(&d, terminal).as_deref(), Some("One.\n"));
    // `sed` writes both, and has no room for the second.
    folder.program(
        "sed",
        "[ \"$1\" = 1q ] && exec /usr/bin/sed 1q; echo half; exit 4",
    );
    let left = left(&stop("Two."), Some(&folder.0.join("bin")));
    assert_eq!(left["message"], "Two.");
    assert_eq!(said(&d, terminal), None);
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
}

/// What the service runs to get it.
#[test]
fn the_answer_is_read_only_where_it_belongs() {
    let folder = Folder::new();
    let d = folder.0.join("reports");
    Folder::only_for_us(&d);
    let script = include_str!("said.sh").replace(REPORTS, d.to_str().unwrap());
    let read = || {
        let id = id(1).0.to_string();
        let done = Command::new("sh")
            .args(["-c", &script, "triple-c-said", &id])
            .output();
        let done = done.unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stderr), "");
        (
            done.status.code().unwrap(),
            String::from_utf8(done.stdout).unwrap(),
        )
    };
    let file = d.join(format!("{}.said", id(1).0));
    let none = (4, String::new());
    assert_eq!(read(), none);
    std::fs::write(&file, "One.\n").unwrap();
    assert_eq!(read(), none);
    std::fs::write(d.join("aloud"), "").unwrap();
    assert_eq!(read(), (0, "One.\n".into()));
    std::fs::write(&file, "x".repeat(70_000)).unwrap();
    assert_eq!(read(), (0, "x".repeat(60_000)));
    std::fs::write(d.join("off"), "").unwrap();
    assert_eq!(read(), none);
    std::fs::remove_file(d.join("off")).unwrap();
    // Something else in its place, or in that of the folder.
    let elsewhere = folder.0.join("elsewhere");
    std::fs::rename(&file, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
    assert_eq!(read(), none);
    std::fs::remove_file(&file).unwrap();
    std::fs::rename(&elsewhere, &file).unwrap();
    assert_eq!(read().0, 0);
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o777);
    std::fs::set_permissions(&d, open).unwrap();
    assert_eq!(read(), none);
}

impl World {
    /// What its owner is told now, by batches.
    fn told_as(&self, at: i64, wants: (bool, bool)) -> Option<Batch> {
        let all = [connected(1, OWNER, 1)];
        let with_news = self.reports.with_news(&all, after(at), &self.timing);
        assert!(with_news.is_empty() || with_news == [OWNER]);
        let told = self
            .reports
            .tell(OWNER, wants, &all, after(at), &self.timing);
        assert!(told.is_none() || !with_news.is_empty());
        told
    }

    fn still(&self, at: i64, batch: Batch) -> Vec<Item> {
        let all = [connected(1, OWNER, 1)];
        let batches = batch.number..=batch.number;
        self.reports
            .still(OWNER, &batches, &all, after(at), &self.timing)
    }

    fn told(&self, at: i64) -> Vec<Kind> {
        let all = [connected(1, OWNER, 1)];
        // As the sender does it, which asks first who is to be told anything.
        if self
            .reports
            .with_news(&all, after(at), &self.timing)
            .is_empty()
        {
            return Vec::new();
        }
        let batch = self.told_as(at, (true, true)).unwrap();
        self.still(at, batch).iter().map(|item| item.kind).collect()
    }

    fn working() -> World {
        let world = World::new();
        world.look(0, says(0, BUSY, None));
        world
    }
}

/// One that asks since `since`.
fn asks(at: i64, since: i64) -> Look {
    let mut look = says(at, ASKS, None);
    let since = NOW - 3_600_000 + since * 1000;
    look.answers.as_mut().unwrap()[0].waits_since = Some(since);
    look
}

#[test]
fn a_question_that_holds_is_told_once() {
    let world = World::working();
    world.look(20, asks(20, 19));
    assert_eq!(world.told(20), []);
    // Time alone does not say that it holds.
    assert_eq!(world.told(35), []);
    world.look(30, asks(30, 19));
    assert_eq!(world.told(30), [Kind::NeedsYou]);
    for at in [31, 70, 300] {
        world.look(at, asks(at, 19));
        assert_eq!(world.told(at), [], "{at}");
    }
    // A look that does not say since when is no other question.
    world.look(310, says(310, ASKS, None));
    world.look(330, says(330, ASKS, None));
    assert_eq!(world.told(330), []);
    // Another one is, also if nobody saw the first answered.
    world.look(400, asks(400, 385));
    assert_eq!(world.told(400), [Kind::NeedsYou]);
}

#[test]
fn a_question_that_is_answered_at_once_is_not_told() {
    let world = World::working();
    world.look(20, asks(20, 19));
    world.look(28, says(28, BUSY, None));
    world.look(38, says(38, BUSY, None));
    assert_eq!(world.told(38), []);
    // Nor is what was told before if a look sees it again.
    world.look(40, asks(40, 30));
    assert_eq!(world.told(40), [Kind::NeedsYou]);
    world.look(80, says(80, BUSY, None));
    world.look(90, asks(90, 30));
    world.look(110, asks(110, 30));
    assert_eq!(world.told(110), []);
}

/// It may be answered while its notification waits to be sent.
#[test]
fn what_is_over_is_not_sent_any_more() {
    let world = World::working();
    let batch = |at: i64| {
        world.look(at, asks(at, at - 15));
        let batch = world.told_as(at, (true, true)).unwrap();
        assert_eq!(world.still(at, batch).len(), 1);
        batch
    };
    let first = batch(20);
    world.look(25, says(25, BUSY, None));
    assert_eq!(world.still(25, first), []);
    // Another question is another thing to tell.
    let second = batch(100);
    assert_eq!(world.still(100, first), []);
    // Nobody knows how it is.
    for at in [110, 120, 130] {
        world.result(at, Err(AgentError::TimedOut));
    }
    assert_eq!(world.still(130, second), []);
    let third = batch(200);
    assert_eq!(world.still(100 + 1000, third), [], "an old answer");
    // It is on another connection now, on which nobody has asked it.
    let other = [connected(1, OWNER, 2)];
    let batches = third.number..=third.number;
    let still = |all: &[Connected]| {
        world
            .reports
            .still(OWNER, &batches, all, after(201), &world.timing)
    };
    assert_eq!(still(&other), []);
    assert_eq!(still(&[]), []);
    assert_eq!(still(&[connected(1, OWNER, 1)]).len(), 1);
    // Not for anybody else.
    let all = [connected(1, OWNER, 1)];
    let other = world.reports.still(
        Uuid::from_u128(5),
        &batches,
        &all,
        after(201),
        &world.timing,
    );
    assert_eq!(other, []);
    // The terminal is gone.
    world.look(210, look::read(&format!("N\t{NOW}\n")).unwrap());
    assert_eq!(world.still(210, third), []);
    let last = batch(300);
    world.reports.closed(system(1), id(1));
    assert_eq!(world.still(300, last), []);
}

#[test]
fn an_end_is_told_whether_or_not_hooks_say_how_it_was() {
    for (event, expected) in [
        (Some("Stop"), Kind::Done),
        (Some("StopFailure"), Kind::Failed),
        (None, Kind::Done),
    ] {
        let world = World::working();
        let hook = event.map(|event| (event, 5));
        world.look(10, says(10, IDLE, hook));
        world.look(20, says(20, IDLE, hook));
        assert_eq!(world.told(20), [expected], "{event:?}");
        // The hook of a busy system comes later.
        world.look(60, says(60, IDLE, hook.or(Some(("Stop", 5)))));
        world.look(80, says(80, IDLE, hook.or(Some(("Stop", 5)))));
        assert_eq!(world.told(80), [], "{event:?}");
    }
}

/// Whoever is not needed is not told: it was interrupted, or is at work.
#[test]
fn nothing_else_is_told() {
    let world = World::working();
    for at in [10, 20, 30] {
        world.look(at, says(at, IDLE, Some(("Interrupt", 5))));
        assert_eq!(world.told(at), []);
    }
    for at in [40, 50] {
        world.look(at, says(at, BUSY, None));
        assert_eq!(world.told(at), []);
    }
}

/// The service before this one has told of it.
#[test]
fn after_a_restart_nothing_old_is_told() {
    let fresh = |first: Look, second: Look| {
        let world = World::new();
        world.look(0, first);
        world.look(20, second);
        world.told(20)
    };
    let done = |at, ended| says(at, IDLE, Some(("Stop", ended)));
    assert_eq!(fresh(done(0, -5), done(20, -5)), []);
    assert_eq!(fresh(asks(0, -5), asks(20, -5)), []);
    // Nobody knows since when.
    assert_eq!(fresh(says(0, ASKS, None), says(20, ASKS, None)), []);
    assert_eq!(fresh(done(0, -5), done(20, 6)), [Kind::Done]);
    // The first look said nothing: that does not make it new.
    let late = "124	";
    let world = World::new();
    world.look(0, says(0, late, None));
    world.look(20, asks(20, -5));
    world.look(40, asks(40, -5));
    assert_eq!(world.told(40), []);
    // It is seen for the first time, and has ended since the service began.
    let world = World::new();
    world.result(0, Err(AgentError::TimedOut));
    world.look(20, done(20, 5));
    assert_eq!(world.told(20), [Kind::Done]);
    // And that a long time ago: it may have been told before the system was away.
    let world = World::new();
    world.result(0, Err(AgentError::TimedOut));
    world.look(2000, done(2000, 5));
    world.look(2020, done(2020, 5));
    assert_eq!(world.told(2020), []);
}

#[test]
fn whoever_has_it_before_them_is_not_told() {
    let here = Front::Terminal(system(1), id(1));
    let elsewhere = [
        Front::Terminal(system(1), id(2)),
        Front::Terminal(system(2), id(1)),
    ];
    let front = |world: &World, at, front| {
        world
            .reports
            .in_front(OWNER, front, after(at), &world.timing);
    };
    for seen in [Front::Overview, here] {
        // While it was so.
        let world = World::working();
        world.look(20, asks(20, 15));
        front(&world, 22, seen);
        world.look(60, asks(60, 15));
        assert_eq!(world.told(60), [], "{seen:?}");
        // Another page of theirs does not change that.
        let world = World::working();
        front(&world, 19, seen);
        world.look(20, asks(20, 5));
        front(&world, 20, elsewhere[0]);
        // Before: they may still be there, until the page says so no more.
        assert_eq!(world.told(21), [], "{seen:?}");
        world.look(38, asks(38, 5));
        assert_eq!(world.told(38), [], "{seen:?}");
        world.look(39, asks(39, 5));
        assert_eq!(world.told(39), [Kind::NeedsYou], "{seen:?}");
        // While it waited to be sent.
        let world = World::working();
        world.look(20, asks(20, 5));
        let batch = world.told_as(20, (true, true)).unwrap();
        front(&world, 21, seen);
        assert_eq!(world.still(21, batch), []);
        // That is over with the next question.
        world.look(100, asks(100, 80));
        assert_eq!(world.told(100), [Kind::NeedsYou]);
    }
    for other in elsewhere {
        let world = World::working();
        front(&world, 19, other);
        world.look(20, asks(20, 5));
        front(&world, 20, other);
        assert_eq!(world.told(20), [Kind::NeedsYou], "{other:?}");
    }
    // Somebody else's page.
    let world = World::working();
    world.look(20, asks(20, 5));
    let other = Uuid::from_u128(5);
    world
        .reports
        .in_front(other, Front::Overview, after(20), &world.timing);
    assert_eq!(world.told(20), [Kind::NeedsYou]);
}

#[test]
fn what_is_before_somebody_is_read_strictly() {
    let (one, two) = (system(1).0, id(2).0);
    assert_eq!(Front::read("overview"), Some(Front::Overview));
    let expected = Front::Terminal(system(1), id(2));
    assert_eq!(Front::read(&format!("{one}/{two}")), Some(expected));
    for text in [
        "",
        "/",
        "Overview",
        "x/y",
        &one.to_string(),
        &format!("{one}/{two}/"),
    ] {
        assert_eq!(Front::read(text), None, "{text}");
    }
}

/// A system that changes all the time cannot make a phone ring all the time.
#[test]
fn nobody_is_told_more_often_than_every_half_minute() {
    let world = World::working();
    let mut told = Vec::new();
    for at in 10..310 {
        // Another question each second, and each since long.
        world.look(at, asks(at, at - 20));
        if !world.told(at).is_empty() {
            told.push(at);
        }
    }
    assert_eq!(told.len(), 10);
    assert!(told.windows(2).all(|two| two[1] - two[0] == 30), "{told:?}");
}

/// The one that nobody wants to hear of does not use up the half minute.
#[test]
fn only_what_a_device_wants_is_told() {
    let world = World::working();
    world.look(20, says(20, IDLE, Some(("Stop", 5))));
    assert_eq!(world.told_as(20, (true, false)), None);
    // It is not told later either, when somebody turns that on.
    assert_eq!(world.told_as(21, (true, true)), None);
    world.look(40, asks(40, 25));
    let batch = world.told_as(40, (true, false)).unwrap();
    assert_eq!((batch.needs_you, batch.ended), (true, false));
}

#[test]
fn what_is_to_be_told_is_looked_at_again_soon() {
    let world = World::working();
    let one = connected(1, OWNER, 1);
    let next = |from: i64| {
        let is_due = |at: &i64| {
            let due = world.reports.due(&[one], after(*at), &world.timing);
            !due.is_empty()
        };
        (from..from + 1000).find(is_due).unwrap()
    };
    let answer = |at, look| {
        let result = Ok((look, true));
        world
            .reports
            .looked(one.system, result, QUICKLY, after(at), &world.timing);
    };
    assert_eq!(next(0), 30);
    answer(30, asks(30, 29));
    // Once it can be told.
    assert_eq!(next(30), 40);
    answer(40, asks(40, 29));
    // While it waits, since it could be answered.
    assert_eq!(next(40), 50);
    answer(50, asks(50, 29));
    assert_eq!(world.told(50), [Kind::NeedsYou]);
    assert_eq!(next(50), 80);
}

/// The next look may not be able to say how it is, and the one after that. That is
/// no reason to ask such a system all the time.
#[test]
fn what_nobody_can_say_any_more_is_not_asked_for_all_the_time() {
    let looks = |tells: fn(i64) -> bool| {
        let world = World::working();
        let one = connected(1, OWNER, 1);
        world.look(20, asks(20, 19));
        let mut looks = Vec::new();
        for at in 21..621 {
            if world
                .reports
                .due(&[one], after(at), &world.timing)
                .is_empty()
            {
                continue;
            }
            looks.push(at);
            let mut look = asks(at, 19);
            if !tells(at) {
                look.answers = None;
            }
            let look = Ok((look, true));
            world
                .reports
                .looked(one.system, look, QUICKLY, after(at), &world.timing);
        }
        (world, looks)
    };
    let (world, never) = looks(|_| false);
    // Once more when it would have held, and then as always.
    assert_eq!(never[..2], [30, 60]);
    assert!(never.len() <= 21, "{never:?}");
    assert_eq!(world.told(620), []);
    // Once it can be said again it is told, and not much later.
    let (world, late) = looks(|at| at >= 60);
    assert_eq!(late[..2], [30, 60]);
    assert_eq!(world.told(620), [Kind::NeedsYou]);
    // It was ripe, and then nobody can say it any more, before anybody was told.
    let (world, then) = looks(|at| at < 40);
    assert!(then.len() <= 25, "{then:?}");
    assert_eq!(world.told(620), []);
}

/// After a restart of the service there is only what the system says.
#[test]
fn a_name_that_only_the_system_says_is_not_told() {
    let world = World::working();
    world.look(20, asks(20, 5));
    assert_eq!(world.only(20).name.as_deref(), Some("work"));
    let batch = world.told_as(20, (true, true)).unwrap();
    assert_eq!(world.still(20, batch)[0].name, None);
    // Nor is one of another system's terminal, whatever ID it has.
    let world = World::new();
    world.reports.opens(system(2), id(1), "other", after(0));
    world.look(0, says(0, BUSY, None));
    world.look(20, asks(20, 5));
    let batch = world.told_as(20, (true, true)).unwrap();
    assert_eq!(world.still(20, batch)[0].name, None);
}

#[test]
fn names_of_what_was_opened_are_kept_for_a_while_only() {
    let world = World::new();
    let count = || world.reports.lock().opened.len();
    for n in 0..600 {
        world.reports.opens(system(1), id(n), "x", after(0));
    }
    assert_eq!(count(), 500);
    world.reports.closed(system(1), id(1));
    assert_eq!(count(), 499);
    world.reports.tidy(|_, _| true, after(599), &world.timing);
    assert_eq!(count(), 499);
    world.reports.tidy(|_, _| true, after(600), &world.timing);
    assert_eq!(count(), 0);
}

/// The agent could name its terminal so that a locked phone shows its words.
#[test]
fn a_terminal_keeps_the_name_that_it_was_opened_with() {
    let world = World::new();
    world.reports.opens(system(1), id(1), " work;", after(0));
    let mut first = says(0, BUSY, None);
    first.terminals.get_mut(&id(1)).unwrap().name = Some("SECRET".into());
    world.look(0, first);
    let mut look = asks(20, 5);
    look.terminals.get_mut(&id(1)).unwrap().name = Some("SECRET".into());
    world.look(20, look);
    assert_eq!(world.only(20).name.as_deref(), Some("work"));
    let batch = world.told_as(20, (true, true)).unwrap();
    assert_eq!(world.still(20, batch)[0].name.as_deref(), Some("work"));
}

#[test]
fn several_at_once_are_told_together_those_first_that_need_somebody() {
    let world = World::new();
    let all = |at: i64, states: &[(&str, i64)]| {
        let clock = |at: i64| NOW + at * 1000;
        let mut text = format!("N\t{}\n", clock(at));
        let mut answers = Vec::new();
        for (n, (state, _)) in (1..).zip(states) {
            let opened = clock(-1000) / 1000;
            text += &format!("P\t{}\t{n}\tthere\t{opened}\t\tt{n}\n", id(n).0);
            answers.push(json!({ "pid": n, "status": state }));
        }
        text += &format!("A\t0\t{}\n", json!(answers));
        look::read(&text).unwrap()
    };
    world.look(0, all(0, &[("busy", 0); 4]));
    let then = [("idle", 0), ("waiting", 0), ("busy", 0), ("waiting", 0)];
    world.look(20, all(20, &then));
    world.look(30, all(30, &then));
    let batch = world.told_as(30, (true, true)).unwrap();
    assert!(batch.needs_you && batch.ended);
    let told = world.still(30, batch);
    let told: Vec<_> = told.iter().map(|one| (one.kind, one.terminal)).collect();
    let expected = [
        (Kind::NeedsYou, id(2)),
        (Kind::NeedsYou, id(4)),
        (Kind::Done, id(1)),
    ];
    assert_eq!(told, expected);
    // One more asks: the others still wait, and are said with it, but for what was
    // seen since.
    let later = [("idle", 0), ("waiting", 0), ("waiting", 0), ("busy", 0)];
    world.look(60, all(60, &later));
    world.look(70, all(70, &later));
    let batch = world.told_as(70, (true, true)).unwrap();
    let still = || -> Vec<_> {
        let told = world.still(70, batch);
        told.iter().map(|one| (one.terminal, one.is_new)).collect()
    };
    assert_eq!(still(), [(id(3), true), (id(2), false), (id(1), false)]);
    world.reports.seen(system(1), id(1), after(70));
    assert_eq!(still(), [(id(3), true), (id(2), false)]);
    let front = Front::Terminal(system(1), id(3));
    world
        .reports
        .in_front(OWNER, front, after(70), &world.timing);
    assert_eq!(still(), [], "nothing is new");
}
