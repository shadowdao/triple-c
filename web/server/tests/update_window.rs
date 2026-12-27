//! When updates are installed: which rule counts, and its turns.

use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use sqlx::PgPool;
use triple_c_web::updates::window::{last_turn, turns, which, Days, From, Row, Rule, Window, Zone};

mod common;

const MONDAY: i32 = 1;
const SATURDAY: i32 = 32;
const SUNDAY: i32 = 64;
const DAILY: i32 = 127;

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

async fn window(db: &PgPool, days: i32, starts: &str, minutes: u16, zone: &str) -> Window {
    Window {
        days: Days::new(days).unwrap(),
        starts: starts.parse::<NaiveTime>().unwrap(),
        minutes,
        zone: Zone::known(db, zone).await.unwrap().expect(zone),
    }
}

/// The turns of one window, as `start/end`.
async fn seen(db: &PgPool, window: Window, from: &str, until: &str) -> Vec<String> {
    turns(db, &[window], at(from), at(until))
        .await
        .unwrap()
        .iter()
        .map(|turn| {
            let format = "%m-%d %H:%M";
            format!(
                "{} / {}",
                turn.starts_at.format(format),
                turn.ends_at.format(format)
            )
        })
        .collect()
}

#[tokio::test]
async fn a_window_begins_once_on_the_night_the_clock_jumps() {
    let db = common::test_db().await;
    // On 28 March 2027 there is no 2:30 in Berlin: it begins at 3:30, which is 1:30 UTC.
    let berlin = window(&db, DAILY, "02:30", 120, "Europe/Berlin").await;
    assert_eq!(
        seen(
            &db,
            berlin.clone(),
            "2027-03-27T12:00:00Z",
            "2027-03-29T12:00:00Z"
        )
        .await,
        ["03-28 01:30 / 03-28 03:30", "03-29 00:30 / 03-29 02:30"]
    );
    // On 31 October 2:30 comes twice: it begins at the second one.
    assert_eq!(
        seen(&db, berlin, "2027-10-30T12:00:00Z", "2027-11-01T12:00:00Z").await,
        ["10-31 01:30 / 10-31 03:30", "11-01 01:30 / 11-01 03:30"]
    );
    // The clock may jump by half an hour, and south of the equator the other way round.
    let howe = window(&db, DAILY, "02:15", 60, "Australia/Lord_Howe").await;
    assert_eq!(
        seen(
            &db,
            howe.clone(),
            "2027-10-02T00:00:00Z",
            "2027-10-04T00:00:00Z"
        )
        .await,
        ["10-02 15:45 / 10-02 16:45", "10-03 15:15 / 10-03 16:15"]
    );
    // Samoa left out 30 December 2011: its turn and that of the next day are one.
    let apia = window(&db, DAILY, "03:00", 60, "Pacific/Apia").await;
    assert_eq!(
        seen(&db, apia, "2011-12-29T12:00:00Z", "2011-12-31T12:00:00Z").await,
        ["12-29 13:00 / 12-29 14:00", "12-30 13:00 / 12-30 14:00"]
    );
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn utc_and_half_hours_work() {
    let db = common::test_db().await;
    for (zone, first, second) in [
        // None of these changes its clock in the nights when others do.
        (
            "UTC",
            "03-28 03:00 / 03-28 05:00",
            "03-29 03:00 / 03-29 05:00",
        ),
        (
            "Asia/Kolkata",
            "03-28 21:30 / 03-28 23:30",
            "03-29 21:30 / 03-29 23:30",
        ),
        (
            "Asia/Kathmandu",
            "03-28 21:15 / 03-28 23:15",
            "03-29 21:15 / 03-29 23:15",
        ),
        (
            "America/Phoenix",
            "03-28 10:00 / 03-28 12:00",
            "03-29 10:00 / 03-29 12:00",
        ),
        (
            "Pacific/Kiritimati",
            "03-28 13:00 / 03-28 15:00",
            "03-29 13:00 / 03-29 15:00",
        ),
    ] {
        let window = window(&db, DAILY, "03:00", 120, zone).await;
        assert_eq!(
            seen(&db, window, "2027-03-28T00:00:00Z", "2027-03-30T00:00:00Z").await,
            [first, second],
            "{zone}"
        );
    }
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn a_window_across_midnight_belongs_to_the_day_it_begins() {
    let db = common::test_db().await;
    // 27 March 2027 is a Saturday, and the clock jumps while it is open: 5 hours are 5 hours.
    let saturday = window(&db, SATURDAY, "23:00", 300, "Europe/Berlin").await;
    let once = ["03-27 22:00 / 03-28 03:00"];
    let until = "2027-04-03T00:00:00Z";
    assert_eq!(
        seen(&db, saturday.clone(), "2027-03-22T00:00:00Z", until).await,
        once
    );
    // It is Sunday, and the turn is still open.
    assert_eq!(
        seen(&db, saturday.clone(), "2027-03-28T02:59:00Z", until).await,
        once
    );
    assert!(seen(&db, saturday, "2027-03-28T03:00:00Z", until)
        .await
        .is_empty());
    // In Nuuk the clock jumps from 23:00 to midnight: Saturday's turn begins on Sunday.
    let nuuk = window(&db, SATURDAY, "23:30", 60, "America/Nuuk").await;
    assert_eq!(
        seen(&db, nuuk, "2027-03-28T02:00:00Z", until).await,
        ["03-28 01:30 / 03-28 02:30"]
    );
    let sunday = window(&db, SUNDAY, "23:00", 720, "UTC").await;
    assert_eq!(
        seen(&db, sunday, "2027-03-29T10:59:00Z", "2027-03-30T00:00:00Z").await,
        ["03-28 23:00 / 03-29 11:00"]
    );
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn each_day_of_the_week_is_the_right_one() {
    let db = common::test_db().await;
    for day in 0..7 {
        let window = window(&db, MONDAY << day, "00:00", 60, "Asia/Tokyo").await;
        // 1 March 2027 is a Monday. Midnight in Tokyo is on the day before in UTC.
        let begins = at("2027-02-28T15:00:00Z") + TimeDelta::days(day);
        let found = turns(
            &db,
            &[window],
            at("2027-02-28T12:00:00Z"),
            at("2027-03-07T12:00:00Z"),
        )
        .await
        .unwrap();
        assert_eq!(
            found.iter().map(|turn| turn.starts_at).collect::<Vec<_>>(),
            [begins]
        );
    }
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn the_turns_of_several_windows_come_in_their_order() {
    let db = common::test_db().await;
    let windows = [
        window(&db, DAILY, "05:00", 60, "UTC").await,
        window(&db, DAILY, "03:00", 60, "UTC").await,
        window(&db, DAILY, "03:00", 60, "UTC").await,
        // One that begins just when the time asked for is over does not count.
        window(&db, DAILY, "06:00", 60, "UTC").await,
    ];
    let (from, until) = (at("2027-03-01T00:00:00Z"), at("2027-03-01T06:00:00Z"));
    let found = turns(&db, &windows, from, until).await.unwrap();
    assert_eq!(
        found.iter().map(|turn| turn.starts_at).collect::<Vec<_>>(),
        [at("2027-03-01T03:00:00Z"), at("2027-03-01T05:00:00Z")]
    );
    assert!(turns(&db, &[], from, until).await.unwrap().is_empty());
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn an_unknown_zone_is_refused() {
    let db = common::test_db().await;
    for zone in [
        "",
        "Europe/Atlantis",
        // The database would calculate with these: the sign is the other way round than
        // people think, and the others are not where somebody lives.
        "UTC+5",
        "Etc/GMT+5",
        "<x>5",
        "CEST",
        "posix/Europe/Berlin",
        "localtime",
        "europe/berlin",
        "Europe/Berlin ",
        "Europe/Berlin'; --",
    ] {
        assert!(Zone::known(&db, zone).await.unwrap().is_none(), "{zone:?}");
    }
    // PostgreSQL refuses this byte in any text.
    assert!(Zone::known(&db, "UTC\0").await.unwrap().is_none());
    common::drop_test_db(db).await;
}

#[test]
fn days_are_a_choice_of_seven() {
    assert!(Days::new(1).is_some() && Days::new(127).is_some());
    for none in [i32::MIN, -1, 0, 128, i32::MAX] {
        assert!(Days::new(none).is_none());
    }
}

#[tokio::test]
async fn an_enforced_one_wins() {
    let db = common::test_db().await;
    let row = async |starts: &str, enforced, at_start| Row {
        window: window(&db, DAILY, starts, 120, "UTC").await,
        enforced,
        at_start,
    };
    let own = row("13:00", false, false).await;
    for (enforced, own, starts, at_start, from) in [
        (false, None, "03:00", true, From::Everybody),
        (true, None, "03:00", true, From::Enforced),
        (false, Some(&own), "13:00", false, From::Own),
        (true, Some(&own), "03:00", true, From::Enforced),
    ] {
        let rule = which(&row("03:00", enforced, true).await, own);
        assert_eq!(rule.from, from);
        assert_eq!(rule.at_start, at_start);
        assert_eq!(rule.windows.len(), 1);
        assert_eq!(rule.windows[0].starts, starts.parse().unwrap());
    }
    common::drop_test_db(db).await;
}

/// The last turn, for somebody who has this window `now`.
async fn last(db: &PgPool, since: &str, window: &Window, now: &str) -> (String, String) {
    last_of(db, since, window, now, From::Own).await
}

async fn last_of(
    db: &PgPool,
    since: &str,
    window: &Window,
    now: &str,
    from: From,
) -> (String, String) {
    let now = at(now);
    let rule = Rule {
        windows: vec![window.clone()],
        at_start: true,
        from,
    };
    let last = last_turn(db, &rule, at(since), now, None).await.unwrap();
    assert!(last.ends_at > now);
    let format = "%m-%d %H:%M";
    (
        last.starts_at.format(format).to_string(),
        last.ends_at.format(format).to_string(),
    )
}

#[tokio::test]
async fn the_last_turn_is_within_seven_days() {
    let db = common::test_db().await;
    let nightly = window(&db, DAILY, "03:00", 120, "UTC").await;
    let weekly = window(&db, MONDAY, "03:00", 120, "UTC").await;
    for window in [&nightly, &weekly] {
        // Asked in the turn in which it is put off, later on, and in the last turn itself.
        for now in [
            "2027-03-01T03:10:00Z",
            "2027-03-04T12:00:00Z",
            "2027-03-08T04:59:00Z",
        ] {
            assert_eq!(
                last(&db, "2027-03-01T03:10:00Z", window, now).await.0,
                "03-08 03:00",
                "{now}"
            );
        }
    }
    // The next turn is just inside or just outside of 7 days.
    for (since, begins) in [
        ("2027-03-01T03:00:00Z", "03-08 03:00"),
        ("2027-03-01T02:59:59Z", "03-07 03:00"),
    ] {
        assert_eq!(
            last(&db, since, &nightly, "2027-03-01T04:59:00Z").await.0,
            begins
        );
    }
    common::drop_test_db(db).await;
}

/// Nobody was told of an earlier one.
#[tokio::test]
async fn the_last_turn_is_not_before_a_time() {
    let db = common::test_db().await;
    let nightly = window(&db, DAILY, "03:00", 120, "UTC").await;
    let weekly = window(&db, MONDAY << 3, "14:00", 120, "UTC").await;
    let since = "2027-03-01T03:10:00Z";
    for (window, from, now, not_before, begins) in [
        // It changes nothing for one that is later.
        (
            &nightly,
            From::Own,
            "2027-03-02T12:00:00Z",
            "2027-03-03T11:00:00Z",
            "03-08 03:00",
        ),
        (
            &nightly,
            From::Own,
            "2027-03-07T12:00:00Z",
            "2027-03-08T03:00:00Z",
            "03-08 03:00",
        ),
        // No turn of these seven days is left: the hour in which it was put off.
        (
            &nightly,
            From::Own,
            "2027-03-07T12:00:00Z",
            "2027-03-08T03:00:01Z",
            "03-08 03:10",
        ),
        (
            &nightly,
            From::Own,
            "2027-03-07T12:00:00Z",
            "2027-03-08T03:11:00Z",
            "03-09 03:10",
        ),
        (
            &nightly,
            From::Own,
            "2027-03-10T03:30:00Z",
            "2027-03-11T02:30:00Z",
            "03-11 03:10",
        ),
        (
            &nightly,
            From::Own,
            "2027-03-10T05:30:00Z",
            "2027-03-11T04:30:00Z",
            "03-12 03:10",
        ),
        (
            &nightly,
            From::Own,
            "2027-03-10T03:00:00Z",
            "2027-03-11T03:10:00Z",
            "03-11 03:10",
        ),
        // Or what an admin has set.
        (
            &weekly,
            From::Enforced,
            "2027-03-11T14:30:00Z",
            "2027-03-12T13:30:00Z",
            "03-18 14:00",
        ),
    ] {
        let rule = Rule {
            windows: vec![window.clone()],
            at_start: true,
            from,
        };
        let last = last_turn(&db, &rule, at(since), at(now), Some(at(not_before)));
        let last = last.await.unwrap().starts_at;
        assert_eq!(last.format("%m-%d %H:%M").to_string(), begins, "{now}");
    }
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn moving_the_window_moves_no_deadline() {
    let db = common::test_db().await;
    // Put off on Monday, 1 March, at 3:10. The latest is Monday, 8 March, at 3:10.
    let since = "2027-03-01T03:10:00Z";
    let latest = ("03-08 03:10".to_owned(), "03-08 05:10".to_owned());
    // On Sunday it is moved to the day after the 7 days, and then again and again.
    for (days, now) in [
        (MONDAY << 1, "2027-03-07T12:00:00Z"),
        (MONDAY << 2, "2027-03-08T03:09:00Z"),
        (MONDAY << 3, "2027-03-08T05:09:00Z"),
    ] {
        let moved = window(&db, days, "14:00", 120, "UTC").await;
        assert_eq!(last(&db, since, &moved, now).await, latest, "{now}");
    }
    // If that time was not used, for instance because the mirror did not answer, it is
    // the same hour of the next day, and not the window of the week after.
    let moved = window(&db, MONDAY << 3, "14:00", 120, "UTC").await;
    assert_eq!(
        last(&db, since, &moved, "2027-03-08T05:10:00Z").await.0,
        "03-09 03:10"
    );
    // To an earlier time it can be moved.
    let friday = window(&db, MONDAY << 4, "14:00", 120, "UTC").await;
    assert_eq!(
        last(&db, since, &friday, "2027-03-03T12:00:00Z").await.0,
        "03-05 14:00"
    );
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn the_turn_in_which_it_is_put_off_is_never_the_last() {
    let db = common::test_db().await;
    // The clock goes back on Sunday, so the next turn begins an hour after the 7 days.
    let weekly = window(&db, MONDAY, "03:00", 120, "Europe/Berlin").await;
    let since = "2027-10-25T01:01:00Z";
    assert_eq!(last(&db, since, &weekly, since).await.0, "11-01 01:01");
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn after_the_seven_days_it_is_the_next_time_at_that_hour() {
    let db = common::test_db().await;
    let nightly = window(&db, DAILY, "03:00", 120, "UTC").await;
    // The system was off for 10 days, and comes back between two of them or in one.
    for (now, begins) in [
        ("2027-03-11T12:00:00Z", "03-12 03:10"),
        ("2027-03-11T04:00:00Z", "03-11 03:10"),
        ("2029-03-11T04:00:00Z", "03-11 03:10"),
    ] {
        assert_eq!(
            last(&db, "2027-03-01T03:10:00Z", &nightly, now).await.0,
            begins,
            "{now}"
        );
    }
    common::drop_test_db(db).await;
}

#[tokio::test]
async fn enforced_days_are_never_left() {
    let db = common::test_db().await;
    let saturday = window(&db, SATURDAY, "14:00", 120, "UTC").await;
    // Put off on Saturday, 6 March. In the last turn, a week later, the mirror was away.
    let since = "2027-03-06T14:10:00Z";
    for (now, begins) in [
        ("2027-03-06T14:10:00Z", "03-13 14:00"),
        ("2027-03-13T15:59:00Z", "03-13 14:00"),
        ("2027-03-13T16:00:00Z", "03-20 14:00"),
        ("2027-03-20T15:59:00Z", "03-20 14:00"),
        ("2027-05-01T16:00:00Z", "05-08 14:00"),
    ] {
        let turn = last_of(&db, since, &saturday, now, From::Enforced).await;
        assert_eq!(turn.0, begins, "{now}");
    }
    // The clock goes back, so the next one begins an hour after the 7 days.
    let berlin = window(&db, MONDAY, "03:00", 120, "Europe/Berlin").await;
    let since = "2027-10-25T01:01:00Z";
    assert_eq!(
        last_of(&db, since, &berlin, since, From::Enforced).await.0,
        "11-01 02:00"
    );
    common::drop_test_db(db).await;
}
