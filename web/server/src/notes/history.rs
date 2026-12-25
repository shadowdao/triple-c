//! Which of a note's old versions go once there are more than are kept. Agents write
//! often, and several can take turns, so what they wrote is thinned out: it must not
//! push out what a person wrote, nor what the note said before they began.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// What is known of a version here.
#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct Version {
    pub version: i32,
    pub by_agent: bool,
    pub terminal: Option<Uuid>,
    pub replaced_at: DateTime<Utc>,
}

/// An hour, a day and a week, in seconds.
const SPANS: [i64; 3] = [60 * 60, 24 * 60 * 60, 7 * 24 * 60 * 60];

/// The one of `versions`, which are in their order, that goes first, now that the agent
/// in `terminal` changes the note, or a person if there is none.
///
/// 1. Of the terminal that wrote the most of them, or of all that wrote as many. So one
///    or a few that write often push out only what they wrote themselves. About twenty
///    that write once each can still push out what another agent wrote.
///    And who wrote many is thinned out until it has about as many as each of the
///    others, however long ago it wrote them. Its newest stays.
///    1. Of the hour in which the most of these were replaced, the oldest but the first.
///    2. If each hour has only one, the same with days, and then with weeks.
///    3. The oldest.
/// 2. What the note said before `terminal` began, if that is of another agent.
/// 3. The oldest of a person. So if all are a person's, what an agent wrote is not kept,
///    and only the person's own changes push out their oldest.
pub(super) fn goes_first(versions: &[Version], terminal: Option<Uuid>) -> Option<i32> {
    let before = versions
        .iter()
        .rfind(|one| !one.by_agent || one.terminal != terminal);
    let before = before.map(|one| one.version);
    let of_agents = versions.iter().filter(|one| one.by_agent);
    let may_go: Vec<&Version> = of_agents
        .clone()
        .filter(|one| Some(one.version) != before)
        .collect();
    let may_go = of_busiest(may_go);
    let crowded = SPANS.iter().find_map(|span| second_of_most(&may_go, *span));
    crowded
        .or(may_go.first().copied())
        .or(of_agents.clone().next())
        .or(versions.first())
        .map(|one| one.version)
}

/// Those of the terminal that has the most, or of all that have as many.
fn of_busiest(mut versions: Vec<&Version>) -> Vec<&Version> {
    let mut counts: HashMap<Option<Uuid>, usize> = HashMap::new();
    for one in &versions {
        *counts.entry(one.terminal).or_default() += 1;
    }
    let most = counts.values().copied().max();
    versions.retain(|one| Some(counts[&one.terminal]) == most);
    versions
}

/// Of the span of time in which the most were replaced, the second. Of several such
/// spans, that of the oldest. `None` if no span has two.
fn second_of_most<'a>(versions: &[&'a Version], span: i64) -> Option<&'a Version> {
    let of = |one: &Version| one.replaced_at.timestamp().div_euclid(span);
    let mut spans: HashMap<i64, usize> = HashMap::new();
    for one in versions {
        *spans.entry(of(one)).or_default() += 1;
    }
    let most = spans.values().copied().max().filter(|most| *most > 1)?;
    let crowded = versions.iter().find(|one| spans[&of(one)] == most)?;
    let mut in_it = versions.iter().filter(|one| of(one) == of(crowded));
    in_it.nth(1).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERSON: u128 = 0;

    /// Who wrote it, and in which minute it was replaced.
    fn versions(all: &[(u128, i64)]) -> Vec<Version> {
        let one = |(at, (who, minute)): (usize, &(u128, i64))| Version {
            version: at as i32 + 1,
            by_agent: *who != PERSON,
            terminal: (*who != PERSON).then(|| Uuid::from_u128(*who)),
            replaced_at: DateTime::from_timestamp(minute * 60, 0).unwrap(),
        };
        all.iter().enumerate().map(one).collect()
    }

    fn first(all: &[(u128, i64)], who: u128) -> Option<i32> {
        let terminal = (who != PERSON).then(|| Uuid::from_u128(who));
        goes_first(&versions(all), terminal)
    }

    #[test]
    fn the_same_hour_goes_before_the_same_day_and_that_before_the_same_week() {
        const HOUR: i64 = 60;
        const DAY: i64 = 24 * HOUR;
        // Of one terminal, before a person changes it.
        let week = [(1, 0), (1, DAY), (1, 2 * DAY), (PERSON, 2 * DAY + 1)];
        assert_eq!(first(&week, 1), Some(2));
        let day = [&week[..], &[(1, 3 * DAY), (1, 3 * DAY + HOUR)]].concat();
        assert_eq!(first(&day, 1), Some(6));
        let hour = [&day[..], &[(1, 6 * DAY), (1, 6 * DAY + 1)]].concat();
        assert_eq!(first(&hour, 1), Some(8));
        // One each week.
        let weeks = [(1, 0), (1, 7 * DAY), (1, 14 * DAY), (PERSON, 15 * DAY)];
        assert_eq!(first(&weeks, 1), Some(1));
    }

    #[test]
    fn the_hour_with_the_most_is_thinned_out_and_not_an_older_one() {
        let hours = [(1, 0), (1, 1), (1, 60), (1, 61), (1, 62), (PERSON, 63)];
        assert_eq!(first(&hours, 1), Some(4));
    }

    #[test]
    fn whoever_wrote_the_most_loses_the_first() {
        let turns = [(3, 0), (1, 1), (2, 2), (1, 3), (2, 4), (1, 5), (2, 6)];
        // The last of 2 is what 1 began with, so 1 has the most.
        assert_eq!(first(&turns, 1), Some(4));
        // Two that have as many: both, by the hour.
        assert_eq!(first(&[(1, 0), (2, 1), (1, 2), (2, 3), (3, 4)], 4), Some(2));
        // Of many that wrote once each it can be anybody's.
        assert_eq!(first(&[(1, 0), (2, 1), (3, 2), (4, 3)], 4), Some(2));
    }

    #[test]
    fn what_was_there_before_the_agent_began_goes_after_all_of_its_own() {
        let mut all = vec![(1, 0), (1, 1), (2, 60), (2, 120)];
        // The second is what agent 2 began with.
        assert_eq!(first(&all, 2), Some(4));
        all.truncate(3);
        assert_eq!(first(&all, 2), Some(3));
        assert_eq!(first(&[(PERSON, 0), (1, 1), (PERSON, 2)], 2), Some(2));
    }

    #[test]
    fn a_persons_go_last_and_the_oldest_first() {
        assert_eq!(first(&[(PERSON, 0), (PERSON, 1), (1, 2)], 2), Some(3));
        assert_eq!(first(&[(PERSON, 0), (PERSON, 1)], 1), Some(1));
        assert_eq!(first(&[(PERSON, 0), (PERSON, 1)], PERSON), Some(1));
        assert_eq!(first(&[], 1), None);
    }
}
